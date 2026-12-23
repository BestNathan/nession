//! Common Coding Agent [`Provider`] implementation for Antigravity CLI (`agy`)
//! (#5416, #5620).
//!
//! ## Ownership & control policy
//!
//! - Registers statically as `provider_id = "agy"`, `display_name = "Antigravity CLI"`
//!   with no version gate, `--help`/`--version` probe, or startup availability check.
//! - Programmatic Coding Agent `enter` (`new` / `resume`) exclusively launches
//!   Nession-managed ACP (`agy acp --stdio`) over bounded stdio JSON-RPC using
//!   the Session's authorized account/storage scope, enforcing a single-writer
//!   fence across all live TUI and ACP candidates sharing that scope.
//! - Legacy `NESSION_AGY_CONTROL_MODE` is deprecated and ignored; it can never
//!   select a native TUI launch branch.
//! - Manually launched `agy` TUI processes remain observation-only for Coding
//!   Agent APIs (`status`, `conversations`, `messages`); native `submit`,
//!   `cancel`, and `exit` refuse with `Refusal::Unsupported` (never PTY
//!   `send-keys` fallback and never killing unowned TUI processes).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use nession_coding_agent::{
    Binding, CancelOutcome, CancelTarget, ConversationRef, Discovery, EnterMode, EnterOutcome,
    EnterTarget, ExitOutcome, Freshness, GuardedRuntime, HistoryScope, HistorySnapshot,
    MessageSnapshot, ObservationSource, ProcessPresence, Provider, ProviderDescriptor, Refusal,
    RuntimeActivity, RuntimeControlOperation, RuntimeObservation, RuntimeRef, SessionRef,
    SubmitOutcome,
};
use sha2::{Digest, Sha256};
use tokio::sync::{oneshot, Mutex, OwnedSemaphorePermit, Semaphore};

use crate::acp_client::{AcpClient, AcpLaunchSpec};
use crate::binding::{resolve_binding_and_activity, AgyBindingState, AgyHookEvidence};
use crate::conversations::ParsedConversationList;
use crate::history;
use crate::process::{AgyActivityState, ObservedAgyProcess};
use crate::security::is_full_conversation_id;

/// Canonical static provider ID.
pub const AGY_PROVIDER_ID: &str = "agy";

/// Canonical static provider display name.
pub const AGY_PROVIDER_DISPLAY_NAME: &str = "Antigravity CLI";

/// Deprecated legacy Session ENV key. Retained only so the Agent host can
/// emit a non-leaking deprecation notice; native `enter` always uses managed
/// ACP and never selects TUI.
pub const AGY_CONTROL_MODE_ENV_KEY: &str = "NESSION_AGY_CONTROL_MODE";

const MAX_MANAGED_RUNTIMES: usize = 64;
const MAX_CONCURRENT_HISTORY_READS: usize = 8;
/// Maximum time `enter()` waits inline for ACP `initialize` + `session/new`
/// before returning `EnterOutcome::Pending` and letting the detached startup
/// task finish in the background. Kept well below the 15s MCP tool-call RPC
/// deadline (#5663).
const DEFAULT_ENTER_INLINE_WAIT: Duration = Duration::from_secs(8);

/// One live `agy` process observed in a Session Pane with real OS identity.
#[derive(Debug, Clone)]
pub struct AgyObservedProcess {
    pub process: ObservedAgyProcess,
    pub pane_id: String,
    pub window_id: String,
    pub start: (u64, u64),
    pub runtime_ref: RuntimeRef,
}

/// Point-in-time host observation of one Session for `AgyProvider::status`.
#[derive(Debug, Clone)]
pub struct AgyObservedSession {
    pub session_instance_id: String,
    /// False when OS process inventory is partial/unavailable -> `Discovery::Unknown`.
    pub inventory_complete: bool,
    pub processes: Vec<AgyObservedProcess>,
    pub hook_events: Vec<AgyHookEvidence>,
    pub authorized_app_data_root: Option<PathBuf>,
    pub scope: Option<HistoryScope>,
}

/// Verified execution context prepared by the Agent host for `enter`.
#[derive(Debug, Clone)]
pub struct AgyLaunchContext {
    pub session: SessionRef,
    pub instance_id: String,
    pub native_session_id: String,
    pub cwd: PathBuf,
    pub binary: PathBuf,
    pub app_data_root: PathBuf,
    pub scope: HistoryScope,
    /// Exact sanitized environment variables inherited by the launched process.
    pub env: Vec<(String, String)>,
    /// Optional explicit ACP flags (e.g. `--gemini-dir` / `--app-data-dir`) when
    /// running against an isolated storage root.
    pub acp_extra_args: Vec<String>,
}

/// Build an opaque, non-reusable `RuntimeRef` fenced by Session incarnation,
/// pane/transport identity, PID, and native OS start identity.
pub fn agy_runtime_reference(
    session: &SessionRef,
    session_instance_id: &str,
    slot: &str,
    pid: u32,
    start: (u64, u64),
) -> RuntimeRef {
    let mut digest = Sha256::new();
    digest.update(b"nession-agy-runtime-v1\0");
    digest.update(session.agent_id.as_bytes());
    digest.update(b"\0");
    digest.update(session.session.as_bytes());
    digest.update(b"\0");
    digest.update(session_instance_id.as_bytes());
    digest.update(b"\0");
    digest.update(slot.as_bytes());
    digest.update(b"\0");
    digest.update(pid.to_le_bytes());
    digest.update(start.0.to_le_bytes());
    digest.update(start.1.to_le_bytes());
    RuntimeRef {
        target: session.clone(),
        session_instance_id: session_instance_id.to_string(),
        runtime_instance_id: format!("{:x}", digest.finalize()),
        provider_id: AGY_PROVIDER_ID.to_string(),
    }
}

/// Agent-host boundary injected into [`AgyProvider`].
///
/// `nession-agy` owns AGY native protocol, Hook interpretation, and history
/// parsing; `nession-agent` owns Session/Pane/OS process inventory, tmux window
/// lifecycle, Sandbox fail-closed checks, and storage scope sealing.
#[async_trait]
pub trait AgyHost: Send + Sync {
    async fn discover(&self, session: &SessionRef) -> Result<AgyObservedSession, Refusal>;
    async fn launch_context(&self, target: &EnterTarget) -> Result<AgyLaunchContext, Refusal>;
    async fn history_root(&self, scope: &HistoryScope) -> Result<PathBuf, Refusal>;

    /// Returns `Ok(true)` if any live `agy` TUI process is observed across any
    /// Session sharing `scope`, OR if process inventory cannot be verified
    /// (fail closed).
    async fn has_competing_tui_in_scope(&self, scope: &HistoryScope) -> Result<bool, Refusal>;

    /// Optional bounded `agy conversations list` in the authorized scope
    /// context (returns `None` when offline or binary absent).
    async fn cli_list_conversations(&self, scope: &HistoryScope) -> Option<ParsedConversationList>;
}

struct ManagedAcpRuntime {
    context: AgyLaunchContext,
    runtime_ref: RuntimeRef,
    conversation_ref: ConversationRef,
    client: Arc<AcpClient>,
    _permit: OwnedSemaphorePermit,
}

#[derive(Clone)]
struct StartingAcpRuntime {
    session: SessionRef,
    instance_id: String,
    resume_conversation: Option<ConversationRef>,
    runtime_ref: RuntimeRef,
}

struct StartingEntryGuard {
    starting_runtimes: Arc<Mutex<HashMap<String, StartingAcpRuntime>>>,
    session_key: String,
    armed: bool,
}

impl StartingEntryGuard {
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for StartingEntryGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if let Ok(mut guard) = self.starting_runtimes.try_lock() {
            guard.remove(&self.session_key);
        } else {
            let starting_runtimes = Arc::clone(&self.starting_runtimes);
            let session_key = self.session_key.clone();
            tokio::spawn(async move {
                starting_runtimes.lock().await.remove(&session_key);
            });
        }
    }
}

/// Common Coding Agent [`Provider`] for Antigravity CLI (`agy`).
pub struct AgyProvider {
    host: Arc<dyn AgyHost>,
    acp_runtimes: Arc<Mutex<HashMap<String, Arc<ManagedAcpRuntime>>>>,
    starting_runtimes: Arc<Mutex<HashMap<String, StartingAcpRuntime>>>,
    capacity: Arc<Semaphore>,
    history_capacity: Arc<Semaphore>,
    admission_lock: Arc<Mutex<()>>,
    enter_inline_wait: Duration,
    startup_seq: AtomicU64,
}

impl AgyProvider {
    pub fn new(host: Arc<dyn AgyHost>) -> Self {
        Self {
            host,
            acp_runtimes: Arc::new(Mutex::new(HashMap::new())),
            starting_runtimes: Arc::new(Mutex::new(HashMap::new())),
            capacity: Arc::new(Semaphore::new(MAX_MANAGED_RUNTIMES)),
            history_capacity: Arc::new(Semaphore::new(MAX_CONCURRENT_HISTORY_READS)),
            admission_lock: Arc::new(Mutex::new(())),
            enter_inline_wait: DEFAULT_ENTER_INLINE_WAIT,
            startup_seq: AtomicU64::new(0),
        }
    }

    /// Override the inline wait budget before `enter()` yields
    /// `EnterOutcome::Pending` while detached ACP startup continues.
    pub fn with_enter_inline_wait(mut self, wait: Duration) -> Self {
        self.enter_inline_wait = wait;
        self
    }

    async fn live_acp_in_map(
        acp_runtimes: &Mutex<HashMap<String, Arc<ManagedAcpRuntime>>>,
        session: &SessionRef,
        expected_instance: &str,
    ) -> Option<Arc<ManagedAcpRuntime>> {
        let mut guard = acp_runtimes.lock().await;
        let runtime = guard.get(&session.session).cloned()?;
        if runtime.context.session == *session
            && runtime.context.instance_id == expected_instance
            && runtime.client.is_alive()
        {
            Some(runtime)
        } else {
            if !runtime.client.is_alive() || runtime.context.instance_id != expected_instance {
                guard.remove(&session.session);
            }
            None
        }
    }

    async fn live_acp_for_session(
        &self,
        session: &SessionRef,
        expected_instance: &str,
    ) -> Option<Arc<ManagedAcpRuntime>> {
        Self::live_acp_in_map(&self.acp_runtimes, session, expected_instance).await
    }

    async fn starting_acp_for_session(
        &self,
        session: &SessionRef,
        expected_instance: &str,
    ) -> Option<StartingAcpRuntime> {
        let guard = self.starting_runtimes.lock().await;
        let starting = guard.get(&session.session)?;
        if starting.session == *session && starting.instance_id == expected_instance {
            Some(starting.clone())
        } else {
            None
        }
    }

    async fn reap_dead_runtimes(&self) {
        let mut guard = self.acp_runtimes.lock().await;
        guard.retain(|_, rt| rt.client.is_alive());
    }

    async fn acquire_runtime_permit(&self) -> Result<OwnedSemaphorePermit, Refusal> {
        match Arc::clone(&self.capacity).try_acquire_owned() {
            Ok(permit) => Ok(permit),
            Err(_) => {
                self.reap_dead_runtimes().await;
                Arc::clone(&self.capacity)
                    .try_acquire_owned()
                    .map_err(|_| Refusal::Unavailable)
            }
        }
    }

    async fn has_other_acp_claiming_in_maps(
        acp_runtimes: &Mutex<HashMap<String, Arc<ManagedAcpRuntime>>>,
        starting_runtimes: &Mutex<HashMap<String, StartingAcpRuntime>>,
        conversation: &ConversationRef,
        exclude_session: Option<&str>,
    ) -> bool {
        let acp_claimed = {
            let guard = acp_runtimes.lock().await;
            guard.iter().any(|(sess, rt)| {
                exclude_session != Some(sess.as_str())
                    && rt.client.is_alive()
                    && rt.conversation_ref == *conversation
            })
        };
        if acp_claimed {
            return true;
        }
        let starting_guard = starting_runtimes.lock().await;
        starting_guard.iter().any(|(sess, rt)| {
            exclude_session != Some(sess.as_str())
                && rt.resume_conversation.as_ref() == Some(conversation)
        })
    }

    async fn has_other_acp_claiming_conversation(
        &self,
        conversation: &ConversationRef,
        exclude_session: Option<&str>,
    ) -> bool {
        Self::has_other_acp_claiming_in_maps(
            &self.acp_runtimes,
            &self.starting_runtimes,
            conversation,
            exclude_session,
        )
        .await
    }

    fn map_hook_activity(activity: AgyActivityState) -> RuntimeActivity {
        match activity {
            AgyActivityState::Busy => RuntimeActivity::Busy,
            AgyActivityState::Idle => RuntimeActivity::Idle,
            AgyActivityState::Waiting => RuntimeActivity::Waiting,
            AgyActivityState::Unknown => RuntimeActivity::Unknown,
        }
    }
}

#[async_trait]
impl Provider for AgyProvider {
    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            provider_id: AGY_PROVIDER_ID.to_string(),
            display_name: AGY_PROVIDER_DISPLAY_NAME.to_string(),
        }
    }

    async fn status(&self, session: &SessionRef) -> Result<Discovery, Refusal> {
        let observed = self.host.discover(session).await?;
        let acp_runtime = self
            .live_acp_for_session(session, &observed.session_instance_id)
            .await;

        let mut observations: Vec<RuntimeObservation> = Vec::new();
        let now = Utc::now();

        // 1. Live managed ACP runtime (if present for this exact Session incarnation),
        // or in-flight managed ACP startup so callers observing `EnterOutcome::Pending`
        // see truthful `Waiting(starting_acp)` instead of `Absent`.
        if let Some(rt) = acp_runtime {
            let live = rt.client.live_state().await;
            if live.alive {
                observations.push(RuntimeObservation {
                    runtime_ref: rt.runtime_ref.clone(),
                    process: ProcessPresence::Running,
                    activity: live.activity,
                    waiting_reason: live.waiting_reason,
                    native_turn_ref: live.native_turn_ref,
                    binding: Binding::Verified {
                        conversation_ref: rt.conversation_ref.clone(),
                    },
                    observed_at: now,
                    source: ObservationSource::Provider,
                    freshness: Freshness::Current,
                });
            }
        } else if let Some(starting) = self
            .starting_acp_for_session(session, &observed.session_instance_id)
            .await
        {
            observations.push(RuntimeObservation {
                runtime_ref: starting.runtime_ref,
                process: ProcessPresence::Running,
                activity: RuntimeActivity::Waiting,
                waiting_reason: Some("starting_acp".to_string()),
                native_turn_ref: None,
                binding: Binding::Unbound,
                observed_at: now,
                source: ObservationSource::Provider,
                freshness: Freshness::Current,
            });
        }

        // 2. Live native `agy` TUI processes discovered in Session Panes.
        if !observed.processes.is_empty() {
            let raw_procs: Vec<ObservedAgyProcess> = observed
                .processes
                .iter()
                .map(|p| p.process.clone())
                .collect();
            let (binding_state, hook_activity) = resolve_binding_and_activity(
                &observed.session_instance_id,
                &raw_procs,
                &observed.hook_events,
                observed.authorized_app_data_root.as_deref(),
            );

            for proc_entry in &observed.processes {
                let (binding, activity) = if observed.processes.len() == 1 {
                    let b = match &binding_state {
                        AgyBindingState::Bound { binding } => match &observed.scope {
                            Some(scope) => Binding::Verified {
                                conversation_ref: ConversationRef {
                                    scope: scope.clone(),
                                    provider_conversation_id: binding.conversation_id.clone(),
                                },
                            },
                            None => Binding::Unbound,
                        },
                        AgyBindingState::Unbound { .. } => Binding::Unbound,
                        AgyBindingState::Stale { .. } => Binding::Stale,
                        AgyBindingState::Ambiguous { .. } => Binding::Ambiguous,
                        AgyBindingState::Unsupported { .. } => Binding::Unsupported,
                    };
                    let act = match &binding_state {
                        AgyBindingState::Bound { .. } => Self::map_hook_activity(hook_activity),
                        _ => RuntimeActivity::Unknown,
                    };
                    (b, act)
                } else {
                    (Binding::Ambiguous, RuntimeActivity::Unknown)
                };

                observations.push(RuntimeObservation {
                    runtime_ref: proc_entry.runtime_ref.clone(),
                    process: ProcessPresence::Running,
                    activity,
                    waiting_reason: None,
                    native_turn_ref: None,
                    binding,
                    observed_at: now,
                    source: ObservationSource::ProcessProbe,
                    freshness: Freshness::Current,
                });
            }
        }

        match observations.len() {
            0 => {
                if observed.inventory_complete {
                    Ok(Discovery::Absent)
                } else {
                    Ok(Discovery::Unknown)
                }
            }
            1 => {
                let Some(obs) = observations.into_iter().next() else {
                    return Ok(Discovery::Absent);
                };
                Ok(Discovery::Present {
                    observation: Box::new(obs),
                })
            }
            _ => Ok(Discovery::Ambiguous { observations }),
        }
    }

    async fn enter(&self, target: &EnterTarget) -> Result<EnterOutcome, Refusal> {
        if target.provider_id != AGY_PROVIDER_ID {
            return Err(Refusal::InvalidArgument);
        }

        // Prevent duplicate concurrent launches for the same Session and
        // surface truthful `Pending` while managed ACP startup is in progress.
        if self
            .starting_runtimes
            .lock()
            .await
            .contains_key(&target.session.session)
        {
            return Ok(EnterOutcome::Pending);
        }

        let ctx = self.host.launch_context(target).await?;

        // Validate Resume target strictly before launching anything.
        let resume_conv = match &target.mode {
            EnterMode::New => None,
            EnterMode::Resume { conversation_ref } => {
                if conversation_ref.scope != ctx.scope {
                    return Err(Refusal::Forbidden);
                }
                if !is_full_conversation_id(&conversation_ref.provider_conversation_id) {
                    return Err(Refusal::InvalidArgument);
                }
                let exists = history::conversation_exists_in_root(
                    &ctx.app_data_root,
                    &conversation_ref.provider_conversation_id,
                )?;
                if !exists {
                    return Err(Refusal::NotFound);
                }
                Some(conversation_ref.clone())
            }
        };

        // Prevent launching a second runtime into a Session that already has
        // an observed live AGY process or managed ACP runtime.
        let observed = self.host.discover(&ctx.session).await?;
        if !observed.inventory_complete {
            return Err(Refusal::Unavailable);
        }
        if !observed.processes.is_empty()
            || self
                .live_acp_for_session(&ctx.session, &ctx.instance_id)
                .await
                .is_some()
        {
            return Err(Refusal::Conflict);
        }

        // Fail closed if any live TUI exists in the same authorized scope or
        // another managed ACP runtime already claims the resumed conversation.
        if self.host.has_competing_tui_in_scope(&ctx.scope).await? {
            return Err(Refusal::Conflict);
        }
        if let Some(conv) = &resume_conv {
            if self.has_other_acp_claiming_conversation(conv, None).await {
                return Err(Refusal::Conflict);
            }
        }

        let permit = self.acquire_runtime_permit().await?;

        // Atomically claim the in-flight startup slot before spawning so two
        // racing `enter` calls can never launch duplicate ACP children.
        let session_key = target.session.session.clone();
        let seq = self.startup_seq.fetch_add(1, Ordering::Relaxed) + 1;
        let starting_ref = agy_runtime_reference(
            &ctx.session,
            &ctx.instance_id,
            "managed-acp-starting",
            0,
            (history::now_epoch_ms(), seq),
        );
        {
            let mut starting = self.starting_runtimes.lock().await;
            if starting.contains_key(&session_key) {
                return Ok(EnterOutcome::Pending);
            }
            starting.insert(
                session_key.clone(),
                StartingAcpRuntime {
                    session: ctx.session.clone(),
                    instance_id: ctx.instance_id.clone(),
                    resume_conversation: resume_conv.clone(),
                    runtime_ref: starting_ref,
                },
            );
        }

        // Spawn ACP initialize + session/new(restore) on a detached task so
        // slow cold handshakes never lose runtime tracking or leak child
        // processes when `enter()` returns `Pending` before the MCP 15s limit.
        let (tx, rx) = oneshot::channel::<Result<EnterOutcome, Refusal>>();
        let host = Arc::clone(&self.host);
        let acp_runtimes = Arc::clone(&self.acp_runtimes);
        let starting_runtimes = Arc::clone(&self.starting_runtimes);
        let admission_lock = Arc::clone(&self.admission_lock);

        tokio::spawn(async move {
            let mut starting_guard = StartingEntryGuard {
                starting_runtimes: Arc::clone(&starting_runtimes),
                session_key: session_key.clone(),
                armed: true,
            };

            let outcome: Result<EnterOutcome, Refusal> = async {
                let spec = AcpLaunchSpec {
                    binary: ctx.binary.clone(),
                    cwd: ctx.cwd.clone(),
                    env: ctx.env.clone(),
                    extra_args: ctx.acp_extra_args.clone(),
                };
                let client = Arc::new(AcpClient::spawn_and_initialize(&spec).await?);

                let conv_id = match &resume_conv {
                    Some(conv) => {
                        match client
                            .session_restore(&conv.provider_conversation_id, &ctx.cwd)
                            .await
                        {
                            Ok(id) => id,
                            Err(err) => {
                                let _ = client.close_and_shutdown(None).await;
                                return Err(err);
                            }
                        }
                    }
                    None => match client.session_new(&ctx.cwd).await {
                        Ok(id) => id,
                        Err(err) => {
                            let _ = client.close_and_shutdown(None).await;
                            return Err(err);
                        }
                    },
                };

                // Return `Entered` only with a verified conversation and an
                // authoritative ready (alive + idle) managed ACP runtime.
                let live = client.live_state().await;
                if !live.alive || live.activity != RuntimeActivity::Idle {
                    let _ = client.close_and_shutdown(Some(&conv_id)).await;
                    return Err(Refusal::Unavailable);
                }

                let conversation_ref = ConversationRef {
                    scope: ctx.scope.clone(),
                    provider_conversation_id: conv_id,
                };

                let _admission = admission_lock.lock().await;
                let has_competing_tui = match host.has_competing_tui_in_scope(&ctx.scope).await {
                    Ok(flag) => flag,
                    Err(err) => {
                        let _ = client
                            .close_and_shutdown(Some(&conversation_ref.provider_conversation_id))
                            .await;
                        return Err(err);
                    }
                };
                if has_competing_tui
                    || Self::has_other_acp_claiming_in_maps(
                        &acp_runtimes,
                        &starting_runtimes,
                        &conversation_ref,
                        Some(&session_key),
                    )
                    .await
                    || Self::live_acp_in_map(&acp_runtimes, &ctx.session, &ctx.instance_id)
                        .await
                        .is_some()
                {
                    let _ = client
                        .close_and_shutdown(Some(&conversation_ref.provider_conversation_id))
                        .await;
                    return Err(Refusal::Conflict);
                }

                let now_ms = history::now_epoch_ms();
                let runtime_ref = agy_runtime_reference(
                    &ctx.session,
                    &ctx.instance_id,
                    "managed-acp",
                    client.pid(),
                    (now_ms, u64::from(client.pid())),
                );

                let rt = Arc::new(ManagedAcpRuntime {
                    context: ctx,
                    runtime_ref: runtime_ref.clone(),
                    conversation_ref: conversation_ref.clone(),
                    client,
                    _permit: permit,
                });

                // Register live runtime before removing starting entry so
                // `status()` never observes a transient `Absent` gap.
                acp_runtimes.lock().await.insert(session_key.clone(), rt);
                starting_runtimes.lock().await.remove(&session_key);
                starting_guard.disarm();

                Ok(EnterOutcome::Entered {
                    runtime_ref: Box::new(runtime_ref),
                    conversation_ref: Some(conversation_ref),
                })
            }
            .await;

            if outcome.is_err() {
                starting_runtimes.lock().await.remove(&session_key);
                starting_guard.disarm();
            }
            let _ = tx.send(outcome);
        });

        match tokio::time::timeout(self.enter_inline_wait, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(Refusal::BackendError),
            Err(_) => Ok(EnterOutcome::Pending),
        }
    }

    async fn control_capability(
        &self,
        observation: &RuntimeObservation,
        _operation: RuntimeControlOperation,
    ) -> Result<(), Refusal> {
        let session = &observation.runtime_ref.target;
        let guard = self.acp_runtimes.lock().await;
        let Some(rt) = guard.get(&session.session) else {
            return Err(Refusal::Unsupported);
        };
        if rt.runtime_ref != observation.runtime_ref {
            return Err(Refusal::Unsupported);
        }
        Ok(())
    }

    async fn submit(&self, target: &GuardedRuntime, prompt: &str) -> SubmitOutcome {
        if target.runtime_ref.provider_id != AGY_PROVIDER_ID {
            return SubmitOutcome::RefusedBeforeSend {
                reason: Refusal::InvalidArgument,
            };
        }

        let session = &target.runtime_ref.target;
        let runtime = {
            let guard = self.acp_runtimes.lock().await;
            guard.get(&session.session).cloned()
        };

        let Some(runtime) = runtime else {
            // Manual TUI or unowned runtime has no verified shared RPC endpoint.
            // Never fall back to PTY send-keys!
            return SubmitOutcome::RefusedBeforeSend {
                reason: Refusal::Unsupported,
            };
        };

        if runtime.runtime_ref != target.runtime_ref {
            return SubmitOutcome::RefusedBeforeSend {
                reason: Refusal::Conflict,
            };
        }
        if !runtime.client.is_alive() {
            return SubmitOutcome::RefusedBeforeSend {
                reason: Refusal::Unavailable,
            };
        }
        if target.expected_conversation_ref.as_ref() != Some(&runtime.conversation_ref) {
            return SubmitOutcome::RefusedBeforeSend {
                reason: Refusal::Conflict,
            };
        }

        // Recheck single-writer fence at actual send boundary: no competing
        // live TUI or other ACP runtime may share this scope/conversation.
        match self
            .host
            .has_competing_tui_in_scope(&runtime.context.scope)
            .await
        {
            Ok(false) => {}
            Ok(true) => {
                return SubmitOutcome::RefusedBeforeSend {
                    reason: Refusal::Conflict,
                };
            }
            Err(reason) => {
                return SubmitOutcome::RefusedBeforeSend { reason };
            }
        }
        if self
            .has_other_acp_claiming_conversation(&runtime.conversation_ref, Some(&session.session))
            .await
        {
            return SubmitOutcome::RefusedBeforeSend {
                reason: Refusal::Conflict,
            };
        }

        runtime
            .client
            .submit_prompt(&runtime.conversation_ref, prompt)
            .await
    }

    async fn cancel(&self, target: &CancelTarget) -> Result<CancelOutcome, Refusal> {
        if target.target.runtime_ref.provider_id != AGY_PROVIDER_ID {
            return Err(Refusal::InvalidArgument);
        }
        let session = &target.target.runtime_ref.target;
        let runtime = {
            let guard = self.acp_runtimes.lock().await;
            guard.get(&session.session).cloned()
        }
        .ok_or(Refusal::Unsupported)?;

        if runtime.runtime_ref != target.target.runtime_ref {
            return Err(Refusal::Conflict);
        }
        if !runtime.client.is_alive() {
            return Err(Refusal::Unavailable);
        }
        if target.target.expected_conversation_ref.as_ref() != Some(&runtime.conversation_ref) {
            return Err(Refusal::Conflict);
        }

        runtime
            .client
            .cancel_turn(
                &runtime.conversation_ref.provider_conversation_id,
                target.expected_native_turn_ref.as_deref(),
            )
            .await
    }

    async fn exit(&self, target: &GuardedRuntime) -> Result<ExitOutcome, Refusal> {
        if target.runtime_ref.provider_id != AGY_PROVIDER_ID {
            return Err(Refusal::InvalidArgument);
        }
        let session = &target.runtime_ref.target;

        // Only owned managed ACP runtimes may be terminated through native
        // exit; unowned manual TUI processes are never killed.
        let acp_runtime = {
            let guard = self.acp_runtimes.lock().await;
            guard.get(&session.session).cloned()
        };
        let Some(rt) = acp_runtime else {
            return Err(Refusal::Unsupported);
        };
        if rt.runtime_ref != target.runtime_ref {
            return Err(Refusal::Conflict);
        }
        if target.expected_conversation_ref.as_ref() != Some(&rt.conversation_ref) {
            return Err(Refusal::Conflict);
        }
        rt.client
            .close_and_shutdown(Some(&rt.conversation_ref.provider_conversation_id))
            .await?;
        self.acp_runtimes.lock().await.remove(&session.session);
        Ok(ExitOutcome::Exited)
    }

    async fn conversations(&self, scope: &HistoryScope) -> Result<HistorySnapshot, Refusal> {
        if scope.provider_id != AGY_PROVIDER_ID {
            return Err(Refusal::InvalidArgument);
        }
        let _permit = self
            .history_capacity
            .try_acquire()
            .map_err(|_| Refusal::Unavailable)?;
        let root = self.host.history_root(scope).await?;
        let cli_list = self.host.cli_list_conversations(scope).await;
        let scope_owned = scope.clone();
        tokio::task::spawn_blocking(move || {
            history::list_conversations_in_root(&scope_owned, &root, cli_list.as_ref())
        })
        .await
        .map_err(|_| Refusal::BackendError)?
    }

    async fn messages(&self, conversation: &ConversationRef) -> Result<MessageSnapshot, Refusal> {
        if conversation.scope.provider_id != AGY_PROVIDER_ID {
            return Err(Refusal::InvalidArgument);
        }
        let _permit = self
            .history_capacity
            .try_acquire()
            .map_err(|_| Refusal::Unavailable)?;
        let root = self.host.history_root(&conversation.scope).await?;
        let conv_owned = conversation.clone();
        tokio::task::spawn_blocking(move || history::read_messages_in_root(&conv_owned, &root))
            .await
            .map_err(|_| Refusal::BackendError)?
    }
}
