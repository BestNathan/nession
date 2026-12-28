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
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::Utc;
use nession_coding_agent::{
    Binding, CancelOutcome, CancelTarget, ConversationRef, DeliveryGuarantee, Discovery, EnterMode,
    EnterOutcome, EnterTarget, ExitOutcome, Freshness, GuardedRuntime, HistoryScope,
    HistorySnapshot, MessageSnapshot, NativePermissionResponseOutcome, NativePermissionSnapshot,
    ObservationSource, ProcessPresence, Provider, ProviderDescriptor, RecoveryHint, Refusal,
    RuntimeActivity, RuntimeControlMode, RuntimeControlOperation, RuntimeControlTransport,
    RuntimeObservation, RuntimeRef, SessionRef, SubmitOutcome,
};
use nession_protocol::contracts::coding_agent::{PermissionChoice, PermissionDecisionKind};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::sync::{oneshot, Mutex, Notify, OwnedSemaphorePermit, Semaphore};

use crate::acp_client::{
    AcpClient, AcpEventObserver, AcpHandshakeError, AcpLaunchSpec, AcpTurnEvent,
    PendingPermissionRequest, PermissionDecision,
};
use crate::binding::{resolve_binding_and_activity_with_context, AgyBindingState, AgyHookEvidence};
use crate::conversations::ParsedConversationList;
use crate::history;
use crate::process::{AgyActivityState, ObservedAgyProcess};
use crate::restart_state::AgyManagedRestartRecord;
use crate::security::is_full_conversation_id;

/// Structured lifecycle events forwarded to the Agent's `#5581` `SessionEventProducer`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgyLifecycleEvent {
    BindingEstablished {
        conversation_id: String,
        reason: &'static str,
    },
    BindingRestored {
        conversation_id: String,
        reason: &'static str,
    },
    BindingInvalidated {
        conversation_id: Option<String>,
        reason: &'static str,
    },
    ExecutionCompleted {
        execution_ref: String,
    },
    ExecutionInterrupted {
        execution_ref: String,
        reason: &'static str,
    },
    ExecutionFailed {
        execution_ref: String,
        summary: String,
    },
    AttentionRequired {
        request_id: String,
        summary: String,
    },
    AttentionResolved,
}

struct AcpEventBridge {
    host: Arc<dyn AgyHost>,
    session: SessionRef,
    instance_id: String,
    conversation_id: String,
}

impl AcpEventObserver for AcpEventBridge {
    fn on_event(&self, event: AcpTurnEvent) {
        let mapped = match event {
            AcpTurnEvent::Completed { turn_ref } => AgyLifecycleEvent::ExecutionCompleted {
                execution_ref: turn_ref.unwrap_or_else(|| self.conversation_id.clone()),
            },
            AcpTurnEvent::Interrupted { turn_ref } => AgyLifecycleEvent::ExecutionInterrupted {
                execution_ref: turn_ref.unwrap_or_else(|| self.conversation_id.clone()),
                reason: "acp_cancelled",
            },
            AcpTurnEvent::Failed { turn_ref, summary } => AgyLifecycleEvent::ExecutionFailed {
                execution_ref: turn_ref.unwrap_or_else(|| self.conversation_id.clone()),
                summary,
            },
            AcpTurnEvent::PermissionRequired(perm) => AgyLifecycleEvent::AttentionRequired {
                request_id: perm.rpc_id.to_string(),
                summary: perm
                    .summary
                    .unwrap_or_else(|| format!("AGY permission required ({})", perm.method)),
            },
            AcpTurnEvent::PermissionResolved => AgyLifecycleEvent::AttentionResolved,
            AcpTurnEvent::ProcessExited => AgyLifecycleEvent::BindingInvalidated {
                conversation_id: Some(self.conversation_id.clone()),
                reason: "acp_exited",
            },
        };
        self.host
            .on_lifecycle_event(&self.session, &self.instance_id, mapped);
    }
}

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

/// Bounded timing budget for managed ACP `enter` handshakes (#5663).
///
/// `enter_inline_wait` stays well below MCP's 15s `server.mcp.tool.call`
/// deadline so slow cold starts hand off via `EnterOutcome::Pending` instead
/// of timing out the RPC or dropping the runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgyHandshakeTimeouts {
    /// Maximum time `enter()` waits inline before returning `EnterOutcome::Pending`.
    pub enter_inline_wait: Duration,
    /// Timeout for ACP `initialize` inside the detached handshake task.
    pub init_timeout: Duration,
    /// Timeout for ACP `session/new` or `session/load` inside the detached handshake task.
    pub session_timeout: Duration,
    /// Hard upper bound for the entire detached handshake before reaping.
    pub total_handshake_timeout: Duration,
    /// Retention window for terminal async handshake failure diagnostics in `status()`.
    pub failure_retention: Duration,
}

impl Default for AgyHandshakeTimeouts {
    fn default() -> Self {
        Self {
            enter_inline_wait: Duration::from_secs(5),
            init_timeout: Duration::from_secs(30),
            session_timeout: Duration::from_secs(30),
            total_handshake_timeout: Duration::from_secs(45),
            failure_retention: Duration::from_secs(300),
        }
    }
}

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
    /// Live shared `agy server` PID detected in `authorized_app_data_root`, if any.
    pub shared_server_pid: Option<u32>,
    /// Whether `NESSION_AGY_BINDING_HISTORY` is present in the Session's tmux env.
    /// Defaults to `true` for older host adapters / test fixtures.
    pub hook_env_present: bool,
    /// Whether the Nession AGY observation plugin bundle is installed/ready.
    pub plugin_installed: bool,
    /// Optional map from observed `agy` PID to descendant PIDs for hook lineage matching.
    pub process_descendants: std::collections::BTreeMap<u32, Vec<u32>>,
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

    /// Returns `Ok(true)` if a live `agy` TUI conflicts with launching/mutating
    /// `target_session` / `target_conversation_id` inside `scope`, OR if process
    /// inventory cannot be verified (fail closed).
    ///
    /// - A live `agy` process in `target_session` itself always conflicts.
    /// - For other Sessions sharing `scope`'s resolved storage root:
    ///   - `target_conversation_id = None` (`EnterMode::New`) is allowed.
    ///   - `Bound` to a different conversation is allowed.
    ///   - `Bound` to the exact `target_conversation_id` or `Ambiguous` always conflicts.
    ///   - `Unbound`/`Stale`/`Unsupported` conflicts iff `strict_unbound_fence` is true.
    async fn has_competing_tui(
        &self,
        target_session: &SessionRef,
        scope: &HistoryScope,
        target_conversation_id: Option<&str>,
        strict_unbound_fence: bool,
    ) -> Result<bool, Refusal>;

    /// Load persisted restart metadata for a managed ACP runtime belonging to
    /// `(session, session_instance_id)`.
    async fn load_restart_record(
        &self,
        _session: &SessionRef,
        _session_instance_id: &str,
    ) -> Option<AgyManagedRestartRecord> {
        None
    }

    /// Persist minimal restart metadata for a managed ACP runtime.
    async fn save_restart_record(&self, _record: &AgyManagedRestartRecord) {}

    /// Clear persisted restart metadata on clean exit.
    async fn clear_restart_record(&self, _session: &SessionRef, _session_instance_id: &str) {}

    /// Optional OS start identity `(secs, nanos)` for `pid`, used to replace
    /// synthetic `(now_ms, pid)` runtime references on managed ACP launches.
    fn process_start_identity(&self, _pid: u32) -> Option<(u64, u64)> {
        None
    }

    /// Optional bounded `agy conversations list` in the authorized scope
    /// context (returns `None` when offline or binary absent).
    async fn cli_list_conversations(&self, scope: &HistoryScope) -> Option<ParsedConversationList>;

    /// Optional lifecycle event hook forwarding structured runtime transitions
    /// to the Agent's `#5581` `SessionEventProducer`.
    fn on_lifecycle_event(
        &self,
        _session: &SessionRef,
        _session_instance_id: &str,
        _event: AgyLifecycleEvent,
    ) {
    }
}

struct ManagedAcpRuntime {
    context: AgyLaunchContext,
    runtime_ref: RuntimeRef,
    conversation_ref: ConversationRef,
    created_new: bool,
    client: Arc<AcpClient>,
    _permit: OwnedSemaphorePermit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PendingPhase {
    Initializing,
    StartingSession,
}

impl PendingPhase {
    fn waiting_reason(self) -> &'static str {
        match self {
            Self::Initializing => "acp_initializing",
            Self::StartingSession => "acp_session_starting",
        }
    }
}

struct PendingAcpLaunch {
    context: AgyLaunchContext,
    mode: EnterMode,
    runtime_ref: RuntimeRef,
    client: Arc<AcpClient>,
    phase: std::sync::Mutex<PendingPhase>,
    cancelled: AtomicBool,
    cancel_notify: Notify,
    handed_off_pending: AtomicBool,
}

impl PendingAcpLaunch {
    fn current_phase(&self) -> PendingPhase {
        self.phase
            .lock()
            .map(|g| *g)
            .unwrap_or(PendingPhase::Initializing)
    }

    fn set_phase(&self, phase: PendingPhase) {
        if let Ok(mut guard) = self.phase.lock() {
            *guard = phase;
        }
    }

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.cancel_notify.notify_waiters();
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

#[derive(Debug, Clone)]
struct FailedAcpLaunch {
    session: SessionRef,
    instance_id: String,
    runtime_ref: RuntimeRef,
    diagnostic_reason: &'static str,
    failed_at: Instant,
}

enum SessionAcpSlot {
    Pending(Arc<PendingAcpLaunch>),
    Ready(Arc<ManagedAcpRuntime>),
    Failed(Box<FailedAcpLaunch>),
}

enum HandshakeFailure {
    Cancelled,
    InstanceChanged,
    TimedOut,
    Refusal(Refusal),
}

impl HandshakeFailure {
    fn to_refusal(&self) -> Refusal {
        match self {
            Self::Cancelled | Self::InstanceChanged => Refusal::Conflict,
            Self::TimedOut => Refusal::Unavailable,
            Self::Refusal(r) => *r,
        }
    }

    fn diagnostic_reason(&self) -> &'static str {
        match self {
            Self::TimedOut => "acp_handshake_timeout",
            Self::Refusal(Refusal::Forbidden) => "acp_auth_failed",
            Self::Refusal(Refusal::Unavailable) => "acp_provider_unavailable",
            Self::Refusal(Refusal::NotFound) => "acp_conversation_not_found",
            Self::Refusal(Refusal::Conflict) => "acp_handshake_conflict",
            Self::Refusal(Refusal::Unsupported) => "acp_unsupported",
            Self::Cancelled | Self::InstanceChanged | Self::Refusal(_) => "acp_handshake_failed",
        }
    }
}

/// Common Coding Agent [`Provider`] for Antigravity CLI (`agy`).
pub struct AgyProvider {
    host: Arc<dyn AgyHost>,
    slots: Arc<Mutex<HashMap<String, SessionAcpSlot>>>,
    capacity: Arc<Semaphore>,
    history_capacity: Arc<Semaphore>,
    admission_lock: Mutex<()>,
    timeouts: AgyHandshakeTimeouts,
}

impl Drop for AgyProvider {
    fn drop(&mut self) {
        if let Ok(guard) = self.slots.try_lock() {
            for slot in guard.values() {
                if let SessionAcpSlot::Pending(pending) = slot {
                    pending.cancel();
                }
            }
        }
    }
}

impl AgyProvider {
    pub fn new(host: Arc<dyn AgyHost>) -> Self {
        Self::with_timeouts(host, AgyHandshakeTimeouts::default())
    }

    pub fn with_timeouts(host: Arc<dyn AgyHost>, timeouts: AgyHandshakeTimeouts) -> Self {
        Self {
            host,
            slots: Arc::new(Mutex::new(HashMap::new())),
            capacity: Arc::new(Semaphore::new(MAX_MANAGED_RUNTIMES)),
            history_capacity: Arc::new(Semaphore::new(MAX_CONCURRENT_HISTORY_READS)),
            admission_lock: Mutex::new(()),
            timeouts,
        }
    }

    async fn reap_stale_slots(&self) {
        let now = Instant::now();
        let retention = self.timeouts.failure_retention;
        let mut guard = self.slots.lock().await;
        guard.retain(|_, slot| match slot {
            SessionAcpSlot::Ready(rt) => rt.client.is_alive(),
            SessionAcpSlot::Pending(p) => !p.is_cancelled(),
            SessionAcpSlot::Failed(f) => now.saturating_duration_since(f.failed_at) < retention,
        });
    }

    async fn acquire_runtime_permit(&self) -> Result<OwnedSemaphorePermit, Refusal> {
        match Arc::clone(&self.capacity).try_acquire_owned() {
            Ok(permit) => Ok(permit),
            Err(_) => {
                self.reap_stale_slots().await;
                Arc::clone(&self.capacity)
                    .try_acquire_owned()
                    .map_err(|_| Refusal::Unavailable)
            }
        }
    }

    fn slot_claims_conversation(slot: &SessionAcpSlot, conversation: &ConversationRef) -> bool {
        match slot {
            SessionAcpSlot::Ready(rt) => {
                rt.client.is_alive() && rt.conversation_ref == *conversation
            }
            SessionAcpSlot::Pending(p) => {
                !p.is_cancelled()
                    && matches!(
                        &p.mode,
                        EnterMode::Resume { conversation_ref } if conversation_ref == conversation
                    )
            }
            SessionAcpSlot::Failed(_) => false,
        }
    }

    async fn has_other_acp_claiming_conversation(
        &self,
        conversation: &ConversationRef,
        exclude_session: Option<&str>,
    ) -> bool {
        let guard = self.slots.lock().await;
        guard.iter().any(|(sess, slot)| {
            exclude_session != Some(sess.as_str())
                && Self::slot_claims_conversation(slot, conversation)
        })
    }

    fn map_hook_activity(activity: AgyActivityState) -> RuntimeActivity {
        match activity {
            AgyActivityState::Busy => RuntimeActivity::Busy,
            AgyActivityState::Idle => RuntimeActivity::Idle,
            AgyActivityState::Waiting => RuntimeActivity::Waiting,
            AgyActivityState::Unknown => RuntimeActivity::Unknown,
        }
    }

    /// Inspect any pending server-initiated permission request on a live
    /// managed ACP runtime for `session`.
    pub async fn pending_permission(
        &self,
        session: &SessionRef,
    ) -> Option<PendingPermissionRequest> {
        let client = {
            let guard = self.slots.lock().await;
            match guard.get(&session.session) {
                Some(SessionAcpSlot::Ready(rt))
                    if rt.context.session == *session && rt.client.is_alive() =>
                {
                    Arc::clone(&rt.client)
                }
                _ => return None,
            }
        };
        client.pending_permission().await
    }

    /// Deliver an explicit operator decision to a live managed ACP runtime's
    /// pending `session/request_permission` request. Never auto-approves.
    pub async fn respond_permission(
        &self,
        target: &GuardedRuntime,
        expected_rpc_id: &Value,
        decision: PermissionDecision,
    ) -> Result<(), Refusal> {
        if target.runtime_ref.provider_id != AGY_PROVIDER_ID {
            return Err(Refusal::InvalidArgument);
        }
        let session = &target.runtime_ref.target;
        let runtime = {
            let guard = self.slots.lock().await;
            match guard.get(&session.session) {
                Some(SessionAcpSlot::Ready(rt)) => Arc::clone(rt),
                _ => return Err(Refusal::Unsupported),
            }
        };
        if runtime.runtime_ref != target.runtime_ref {
            return Err(Refusal::Conflict);
        }
        if target.expected_conversation_ref.as_ref() != Some(&runtime.conversation_ref) {
            return Err(Refusal::Conflict);
        }
        runtime
            .client
            .respond_permission(expected_rpc_id, decision)
            .await
    }

    async fn live_managed_conversation_cwd(
        &self,
        conversation: &ConversationRef,
    ) -> Option<PathBuf> {
        let guard = self.slots.lock().await;
        guard.values().find_map(|slot| match slot {
            SessionAcpSlot::Ready(rt)
                if rt.client.is_alive() && rt.conversation_ref == *conversation =>
            {
                Some(rt.context.cwd.clone())
            }
            _ => None,
        })
    }
}

async fn run_pending_handshake(
    host: Arc<dyn AgyHost>,
    slots: Arc<Mutex<HashMap<String, SessionAcpSlot>>>,
    pending: Arc<PendingAcpLaunch>,
    permit: OwnedSemaphorePermit,
    timeouts: AgyHandshakeTimeouts,
    outcome_tx: oneshot::Sender<Result<EnterOutcome, Refusal>>,
) {
    let session_key = pending.context.session.session.clone();

    let handshake_result: Result<ConversationRef, HandshakeFailure> = tokio::select! {
        biased;
        _ = pending.cancel_notify.notified() => Err(HandshakeFailure::Cancelled),
        res = tokio::time::timeout(timeouts.total_handshake_timeout, async {
            if pending.is_cancelled() {
                return Err(HandshakeFailure::Cancelled);
            }

            pending
                .client
                .initialize_with_timeout(timeouts.init_timeout)
                .await
                .map_err(|e| match e {
                    AcpHandshakeError::TimedOut => HandshakeFailure::TimedOut,
                    AcpHandshakeError::Refusal(r) => HandshakeFailure::Refusal(r),
                })?;

            if pending.is_cancelled() {
                return Err(HandshakeFailure::Cancelled);
            }

            pending.set_phase(PendingPhase::StartingSession);
            let conv_id = match &pending.mode {
                EnterMode::Resume { conversation_ref } => pending
                    .client
                    .session_restore_with_timeout(
                        &conversation_ref.provider_conversation_id,
                        &pending.context.cwd,
                        timeouts.session_timeout,
                    )
                    .await
                    .map_err(|e| match e {
                        AcpHandshakeError::TimedOut => HandshakeFailure::TimedOut,
                        AcpHandshakeError::Refusal(r) => HandshakeFailure::Refusal(r),
                    })?,
                EnterMode::New => pending
                    .client
                    .session_new_with_timeout(&pending.context.cwd, timeouts.session_timeout)
                    .await
                    .map_err(|e| match e {
                        AcpHandshakeError::TimedOut => HandshakeFailure::TimedOut,
                        AcpHandshakeError::Refusal(r) => HandshakeFailure::Refusal(r),
                    })?,
            };

            if pending.is_cancelled() {
                return Err(HandshakeFailure::Cancelled);
            }

            let live = pending.client.live_state().await;
            if !live.alive || live.activity != RuntimeActivity::Idle {
                return Err(HandshakeFailure::Refusal(Refusal::Unavailable));
            }

            // Re-verify Session incarnation and single-writer fence before promotion.
            let observed = host
                .discover(&pending.context.session)
                .await
                .map_err(HandshakeFailure::Refusal)?;
            if observed.session_instance_id != pending.context.instance_id {
                return Err(HandshakeFailure::InstanceChanged);
            }
            if !observed.inventory_complete {
                return Err(HandshakeFailure::Refusal(Refusal::Unavailable));
            }
            if !observed.processes.is_empty() {
                return Err(HandshakeFailure::Refusal(Refusal::Conflict));
            }

            let strict_unbound_fence = matches!(pending.mode, EnterMode::Resume { .. });
            let has_competing_tui = host
                .has_competing_tui(
                    &pending.context.session,
                    &pending.context.scope,
                    Some(&conv_id),
                    strict_unbound_fence,
                )
                .await
                .map_err(HandshakeFailure::Refusal)?;
            if has_competing_tui {
                return Err(HandshakeFailure::Refusal(Refusal::Conflict));
            }

            Ok(ConversationRef {
                scope: pending.context.scope.clone(),
                provider_conversation_id: conv_id,
            })
        }) => match res {
            Ok(inner) => inner,
            Err(_) => Err(HandshakeFailure::TimedOut),
        }
    };

    match handshake_result {
        Ok(conversation_ref) => {
            let promoted = {
                let mut guard = slots.lock().await;
                let still_owns_slot = matches!(
                    guard.get(&session_key),
                    Some(SessionAcpSlot::Pending(active))
                        if active.runtime_ref == pending.runtime_ref && !active.is_cancelled()
                );
                let conversation_claimed_elsewhere = guard.iter().any(|(sess, slot)| {
                    sess != &session_key
                        && AgyProvider::slot_claims_conversation(slot, &conversation_ref)
                });
                if !still_owns_slot {
                    Err(HandshakeFailure::Cancelled)
                } else if conversation_claimed_elsewhere {
                    guard.remove(&session_key);
                    Err(HandshakeFailure::Refusal(Refusal::Conflict))
                } else {
                    let created_new = matches!(pending.mode, EnterMode::New);
                    pending.client.set_observer(Arc::new(AcpEventBridge {
                        host: Arc::clone(&host),
                        session: pending.context.session.clone(),
                        instance_id: pending.context.instance_id.clone(),
                        conversation_id: conversation_ref.provider_conversation_id.clone(),
                    }));
                    let rt = Arc::new(ManagedAcpRuntime {
                        context: pending.context.clone(),
                        runtime_ref: pending.runtime_ref.clone(),
                        conversation_ref: conversation_ref.clone(),
                        created_new,
                        client: Arc::clone(&pending.client),
                        _permit: permit,
                    });
                    guard.insert(session_key.clone(), SessionAcpSlot::Ready(rt));
                    Ok((
                        EnterOutcome::Entered {
                            runtime_ref: Box::new(pending.runtime_ref.clone()),
                            conversation_ref: Some(conversation_ref.clone()),
                        },
                        AgyManagedRestartRecord {
                            session: pending.context.session.clone(),
                            session_instance_id: pending.context.instance_id.clone(),
                            runtime_instance_id: pending.runtime_ref.runtime_instance_id.clone(),
                            conversation_ref,
                            last_known_turn_ref: None,
                            recorded_at_ms: history::now_epoch_ms(),
                        },
                    ))
                }
            };

            match promoted {
                Ok((entered, restart_record)) => {
                    host.save_restart_record(&restart_record).await;
                    let conv_id = restart_record
                        .conversation_ref
                        .provider_conversation_id
                        .clone();
                    let is_resume = matches!(pending.mode, EnterMode::Resume { .. });
                    if outcome_tx.send(Ok(entered)).is_err() {
                        let event = if is_resume {
                            AgyLifecycleEvent::BindingRestored {
                                conversation_id: conv_id,
                                reason: "enter_resume_ready",
                            }
                        } else {
                            AgyLifecycleEvent::BindingEstablished {
                                conversation_id: conv_id,
                                reason: "enter_new_ready",
                            }
                        };
                        host.on_lifecycle_event(
                            &pending.context.session,
                            &pending.context.instance_id,
                            event,
                        );
                    }
                }
                Err(failure) => {
                    pending.client.abort_and_reap().await;
                    record_or_clear_failed_slot(&slots, &session_key, &pending, &failure).await;
                    let _ = outcome_tx.send(Err(failure.to_refusal()));
                }
            }
        }
        Err(failure) => {
            pending.client.abort_and_reap().await;
            drop(permit);
            record_or_clear_failed_slot(&slots, &session_key, &pending, &failure).await;
            let _ = outcome_tx.send(Err(failure.to_refusal()));
        }
    }
}

async fn record_or_clear_failed_slot(
    slots: &Arc<Mutex<HashMap<String, SessionAcpSlot>>>,
    session_key: &str,
    pending: &PendingAcpLaunch,
    failure: &HandshakeFailure,
) {
    let mut guard = slots.lock().await;
    let still_owns_slot = matches!(
        guard.get(session_key),
        Some(SessionAcpSlot::Pending(active)) if active.runtime_ref == pending.runtime_ref
    );
    if !still_owns_slot {
        return;
    }

    let retain_diagnostic = !matches!(
        failure,
        HandshakeFailure::Cancelled | HandshakeFailure::InstanceChanged
    ) && !pending.is_cancelled()
        && pending.handed_off_pending.load(Ordering::SeqCst);

    if retain_diagnostic {
        guard.insert(
            session_key.to_string(),
            SessionAcpSlot::Failed(Box::new(FailedAcpLaunch {
                session: pending.context.session.clone(),
                instance_id: pending.context.instance_id.clone(),
                runtime_ref: pending.runtime_ref.clone(),
                diagnostic_reason: failure.diagnostic_reason(),
                failed_at: Instant::now(),
            })),
        );
    } else {
        guard.remove(session_key);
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
        let now_instant = Instant::now();
        let retention = self.timeouts.failure_retention;

        enum ObservedSlot {
            None,
            Ready(Arc<ManagedAcpRuntime>),
            Pending(Arc<PendingAcpLaunch>),
            Failed(Box<FailedAcpLaunch>),
        }

        let (slot_obs, stale_client_to_reap) = {
            let mut guard = self.slots.lock().await;
            match guard.get(&session.session) {
                None => (ObservedSlot::None, None),
                Some(SessionAcpSlot::Ready(rt)) => {
                    if rt.context.session == *session
                        && rt.context.instance_id == observed.session_instance_id
                        && rt.client.is_alive()
                    {
                        (ObservedSlot::Ready(Arc::clone(rt)), None)
                    } else {
                        let client = match guard.remove(&session.session) {
                            Some(SessionAcpSlot::Ready(stale)) => Some(stale.client.clone()),
                            _ => None,
                        };
                        (ObservedSlot::None, client)
                    }
                }
                Some(SessionAcpSlot::Pending(pending)) => {
                    if pending.context.session == *session
                        && pending.context.instance_id == observed.session_instance_id
                        && !pending.is_cancelled()
                    {
                        (ObservedSlot::Pending(Arc::clone(pending)), None)
                    } else {
                        let client = match guard.remove(&session.session) {
                            Some(SessionAcpSlot::Pending(stale)) => {
                                stale.cancel();
                                Some(stale.client.clone())
                            }
                            _ => None,
                        };
                        (ObservedSlot::None, client)
                    }
                }
                Some(SessionAcpSlot::Failed(failed)) => {
                    if failed.session == *session
                        && failed.instance_id == observed.session_instance_id
                        && now_instant.saturating_duration_since(failed.failed_at) < retention
                    {
                        (ObservedSlot::Failed(failed.clone()), None)
                    } else {
                        guard.remove(&session.session);
                        (ObservedSlot::None, None)
                    }
                }
            }
        };
        if let Some(client) = stale_client_to_reap {
            client.abort_and_reap().await;
        }

        let mut observations: Vec<RuntimeObservation> = Vec::new();
        let now = Utc::now();

        // 1. Live managed ACP runtime, in-flight pending handshake, or retained
        //    post-Pending failure diagnostic for this exact Session incarnation.
        match slot_obs {
            ObservedSlot::Ready(rt) => {
                let live = rt.client.live_state().await;
                if live.alive {
                    let recovery_hint =
                        if live.waiting_reason.as_deref() == Some("permission_required") {
                            RecoveryHint::ResolvePermission
                        } else {
                            RecoveryHint::None
                        };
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
                        control_mode: Some(RuntimeControlMode::NativeManaged),
                        recovery_hint: Some(recovery_hint),
                        control_transport: Some(RuntimeControlTransport::NativeAcp),
                        delivery_guarantee: Some(DeliveryGuarantee::NativeRpcAck),
                        binding_reason: None,
                        last_verified_conversation_ref: Some(rt.conversation_ref.clone()),
                    });
                }
            }
            ObservedSlot::Pending(pending) => {
                if pending.client.is_alive() && !pending.is_cancelled() {
                    observations.push(RuntimeObservation {
                        runtime_ref: pending.runtime_ref.clone(),
                        process: ProcessPresence::Running,
                        activity: RuntimeActivity::Waiting,
                        waiting_reason: Some(pending.current_phase().waiting_reason().to_string()),
                        native_turn_ref: None,
                        binding: Binding::Unbound,
                        observed_at: now,
                        source: ObservationSource::Provider,
                        freshness: Freshness::Current,
                        control_mode: Some(RuntimeControlMode::NativeManaged),
                        recovery_hint: Some(RecoveryHint::None),
                        control_transport: Some(RuntimeControlTransport::NativeAcp),
                        delivery_guarantee: Some(DeliveryGuarantee::NativeRpcAck),
                        binding_reason: Some("pending_handshake".to_string()),
                        last_verified_conversation_ref: None,
                    });
                }
            }
            ObservedSlot::Failed(failed) => {
                // Only surface terminal post-Pending failure diagnostics when
                // no live manual TUI has taken over the Session.
                if observed.processes.is_empty() {
                    observations.push(RuntimeObservation {
                        runtime_ref: failed.runtime_ref,
                        process: ProcessPresence::NotRunning,
                        activity: RuntimeActivity::Unknown,
                        waiting_reason: Some(failed.diagnostic_reason.to_string()),
                        native_turn_ref: None,
                        binding: Binding::Unbound,
                        observed_at: now,
                        source: ObservationSource::Provider,
                        freshness: Freshness::Current,
                        control_mode: Some(RuntimeControlMode::ObservationOnly),
                        recovery_hint: Some(RecoveryHint::None),
                        control_transport: Some(RuntimeControlTransport::ObservationOnly),
                        delivery_guarantee: Some(DeliveryGuarantee::None),
                        binding_reason: Some(failed.diagnostic_reason.to_string()),
                        last_verified_conversation_ref: None,
                    });
                }
            }
            ObservedSlot::None => {
                // After an Agent restart, stdio-bound ACP children cannot survive.
                // Surface honest orphaned metadata so callers invoke `enter(resume)`.
                if observed.processes.is_empty() {
                    if let Some(record) = self
                        .host
                        .load_restart_record(session, &observed.session_instance_id)
                        .await
                    {
                        let last_verified = record.conversation_ref.clone();
                        let binding = match (&observed.scope, &observed.authorized_app_data_root) {
                            (Some(scope), Some(root))
                                if *scope == record.conversation_ref.scope
                                    && history::conversation_exists_in_root(
                                        root,
                                        &record.conversation_ref.provider_conversation_id,
                                    )
                                    .unwrap_or(false) =>
                            {
                                Binding::Verified {
                                    conversation_ref: record.conversation_ref,
                                }
                            }
                            _ => Binding::Stale,
                        };
                        observations.push(RuntimeObservation {
                            runtime_ref: RuntimeRef {
                                target: session.clone(),
                                session_instance_id: record.session_instance_id,
                                runtime_instance_id: record.runtime_instance_id,
                                provider_id: AGY_PROVIDER_ID.to_string(),
                            },
                            process: ProcessPresence::NotRunning,
                            activity: RuntimeActivity::Unknown,
                            waiting_reason: Some("orphaned_on_restart".to_string()),
                            native_turn_ref: record.last_known_turn_ref,
                            binding,
                            observed_at: now,
                            source: ObservationSource::Provider,
                            freshness: Freshness::Stale,
                            control_mode: Some(RuntimeControlMode::ObservationOnly),
                            recovery_hint: Some(RecoveryHint::ResumeAfterRestart),
                            control_transport: Some(RuntimeControlTransport::ObservationOnly),
                            delivery_guarantee: Some(DeliveryGuarantee::None),
                            binding_reason: Some("orphaned_on_restart".to_string()),
                            last_verified_conversation_ref: Some(last_verified),
                        });
                    }
                }
            }
        }

        // 2. Live native `agy` TUI processes discovered in Session Panes.
        if !observed.processes.is_empty() {
            let raw_procs: Vec<ObservedAgyProcess> = observed
                .processes
                .iter()
                .map(|p| p.process.clone())
                .collect();
            let descendants_opt =
                (!observed.process_descendants.is_empty()).then_some(&observed.process_descendants);
            let (binding_state, hook_activity) = resolve_binding_and_activity_with_context(
                &observed.session_instance_id,
                &raw_procs,
                &observed.hook_events,
                observed.authorized_app_data_root.as_deref(),
                observed.shared_server_pid,
                descendants_opt,
            );

            for proc_entry in &observed.processes {
                let (binding, activity, binding_reason) = if observed.processes.len() == 1 {
                    let (b, reason) = match &binding_state {
                        AgyBindingState::Bound { binding } => match &observed.scope {
                            Some(scope) => (
                                Binding::Verified {
                                    conversation_ref: ConversationRef {
                                        scope: scope.clone(),
                                        provider_conversation_id: binding.conversation_id.clone(),
                                    },
                                },
                                None,
                            ),
                            None => (
                                Binding::Unbound,
                                Some("storage_scope_unavailable".to_string()),
                            ),
                        },
                        AgyBindingState::Unbound { reason } => {
                            let diagnosed = if reason == "shared_server_hook_crosstalk_fenced" {
                                reason.clone()
                            } else if !observed.hook_env_present {
                                "missing_hook_env".to_string()
                            } else if !observed.plugin_installed {
                                "missing_hook_plugin".to_string()
                            } else if reason == "no_authoritative_hook_evidence" {
                                "pre_first_turn".to_string()
                            } else {
                                reason.clone()
                            };
                            (Binding::Unbound, Some(diagnosed))
                        }
                        AgyBindingState::Stale { reason } => (Binding::Stale, Some(reason.clone())),
                        AgyBindingState::Ambiguous { reason, .. } => {
                            (Binding::Ambiguous, Some(reason.clone()))
                        }
                        AgyBindingState::Unsupported { reason } => {
                            (Binding::Unsupported, Some(reason.clone()))
                        }
                    };
                    let act = match &binding_state {
                        AgyBindingState::Bound { .. } => Self::map_hook_activity(hook_activity),
                        _ => RuntimeActivity::Unknown,
                    };
                    (b, act, reason)
                } else {
                    (
                        Binding::Ambiguous,
                        RuntimeActivity::Unknown,
                        Some("multiple_candidates".to_string()),
                    )
                };
                let last_verified = match &binding {
                    Binding::Verified { conversation_ref } => Some(conversation_ref.clone()),
                    _ => None,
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
                    control_mode: Some(RuntimeControlMode::ObservationOnly),
                    recovery_hint: Some(RecoveryHint::None),
                    control_transport: Some(RuntimeControlTransport::ObservationOnly),
                    delivery_guarantee: Some(DeliveryGuarantee::None),
                    binding_reason,
                    last_verified_conversation_ref: last_verified,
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
        if observed.session_instance_id != ctx.instance_id {
            return Err(Refusal::Conflict);
        }
        if !observed.processes.is_empty() {
            return Err(Refusal::Conflict);
        }

        let session_key = target.session.session.clone();

        // Serialize admission & slot registration without holding `admission_lock`
        // across the slow ACP initialize/session handshake.
        let (pending, mut outcome_rx) = {
            let _admission = self.admission_lock.lock().await;

            // Reconcile any existing slot for this Session name.
            let stale_client = {
                let mut guard = self.slots.lock().await;
                match guard.get(&session_key) {
                    Some(SessionAcpSlot::Pending(existing)) => {
                        if existing.context.instance_id == ctx.instance_id
                            && !existing.is_cancelled()
                        {
                            if existing.mode == target.mode && existing.context.scope == ctx.scope {
                                existing.handed_off_pending.store(true, Ordering::SeqCst);
                                return Ok(EnterOutcome::Pending);
                            }
                            return Err(Refusal::Conflict);
                        }
                        if let Some(SessionAcpSlot::Pending(stale)) = guard.remove(&session_key) {
                            stale.cancel();
                            Some(stale.client.clone())
                        } else {
                            None
                        }
                    }
                    Some(SessionAcpSlot::Ready(rt)) => {
                        if rt.context.instance_id == ctx.instance_id && rt.client.is_alive() {
                            return Err(Refusal::Conflict);
                        }
                        if let Some(SessionAcpSlot::Ready(stale)) = guard.remove(&session_key) {
                            Some(stale.client.clone())
                        } else {
                            None
                        }
                    }
                    Some(SessionAcpSlot::Failed(_)) => {
                        guard.remove(&session_key);
                        None
                    }
                    None => None,
                }
            };
            if let Some(client) = stale_client {
                client.abort_and_reap().await;
            }

            // Fail closed on scoped competing live TUI or another managed ACP
            // runtime/pending launch claiming the resumed conversation.
            let (target_conv_id, strict_unbound_fence) = match &resume_conv {
                Some(conv) => (Some(conv.provider_conversation_id.as_str()), true),
                None => (None, false),
            };
            if self
                .host
                .has_competing_tui(
                    &ctx.session,
                    &ctx.scope,
                    target_conv_id,
                    strict_unbound_fence,
                )
                .await?
            {
                return Err(Refusal::Conflict);
            }
            if let Some(conv) = &resume_conv {
                if self.has_other_acp_claiming_conversation(conv, None).await {
                    return Err(Refusal::Conflict);
                }
            }

            let permit = self.acquire_runtime_permit().await?;

            let spec = AcpLaunchSpec {
                binary: ctx.binary.clone(),
                cwd: ctx.cwd.clone(),
                env: ctx.env.clone(),
                extra_args: ctx.acp_extra_args.clone(),
                process_per_session: true,
            };
            let client = Arc::new(AcpClient::spawn(&spec)?);

            let now_ms = history::now_epoch_ms();
            let start = self
                .host
                .process_start_identity(client.pid())
                .unwrap_or((now_ms, u64::from(client.pid())));
            let runtime_ref = agy_runtime_reference(
                &ctx.session,
                &ctx.instance_id,
                "managed-acp",
                client.pid(),
                start,
            );

            let pending = Arc::new(PendingAcpLaunch {
                context: ctx,
                mode: target.mode.clone(),
                runtime_ref,
                client,
                phase: std::sync::Mutex::new(PendingPhase::Initializing),
                cancelled: AtomicBool::new(false),
                cancel_notify: Notify::new(),
                handed_off_pending: AtomicBool::new(false),
            });

            self.slots.lock().await.insert(
                session_key.clone(),
                SessionAcpSlot::Pending(Arc::clone(&pending)),
            );

            let (outcome_tx, outcome_rx) = oneshot::channel();
            tokio::spawn(run_pending_handshake(
                Arc::clone(&self.host),
                Arc::clone(&self.slots),
                Arc::clone(&pending),
                permit,
                self.timeouts,
                outcome_tx,
            ));

            (pending, outcome_rx)
        };

        // Wait up to `enter_inline_wait` (well below MCP's 15s deadline).
        // Fast warm handshakes converge inline to `Entered` (or immediate error);
        // slow cold starts hand off to `EnterOutcome::Pending` while the
        // detached task continues with bounded timeout and full cleanup.
        tokio::select! {
            biased;
            res = &mut outcome_rx => match res {
                Ok(outcome) => outcome,
                Err(_) => Err(Refusal::Unavailable),
            },
            _ = tokio::time::sleep(self.timeouts.enter_inline_wait) => {
                if let Ok(outcome) = outcome_rx.try_recv() {
                    return outcome;
                }
                let guard = self.slots.lock().await;
                if let Some(SessionAcpSlot::Pending(active)) = guard.get(&session_key) {
                    if active.runtime_ref == pending.runtime_ref && !active.is_cancelled() {
                        active.handed_off_pending.store(true, Ordering::SeqCst);
                        return Ok(EnterOutcome::Pending);
                    }
                }
                drop(guard);
                match outcome_rx.try_recv() {
                    Ok(outcome) => outcome,
                    Err(_) => Ok(EnterOutcome::Pending),
                }
            }
        }
    }

    async fn control_capability(
        &self,
        observation: &RuntimeObservation,
        operation: RuntimeControlOperation,
    ) -> Result<(), Refusal> {
        let session = &observation.runtime_ref.target;
        let guard = self.slots.lock().await;
        match guard.get(&session.session) {
            Some(SessionAcpSlot::Ready(rt)) if rt.runtime_ref == observation.runtime_ref => Ok(()),
            Some(SessionAcpSlot::Pending(pending))
                if pending.runtime_ref == observation.runtime_ref && !pending.is_cancelled() =>
            {
                match operation {
                    RuntimeControlOperation::Exit => Ok(()),
                    RuntimeControlOperation::Submit | RuntimeControlOperation::Cancel => {
                        Err(Refusal::Conflict)
                    }
                }
            }
            _ => Err(Refusal::Unsupported),
        }
    }

    async fn submit(&self, target: &GuardedRuntime, prompt: &str) -> SubmitOutcome {
        if target.runtime_ref.provider_id != AGY_PROVIDER_ID {
            return SubmitOutcome::RefusedBeforeSend {
                reason: Refusal::InvalidArgument,
            };
        }

        let session = &target.runtime_ref.target;
        let runtime = {
            let guard = self.slots.lock().await;
            match guard.get(&session.session) {
                Some(SessionAcpSlot::Ready(rt)) => Ok(Arc::clone(rt)),
                Some(SessionAcpSlot::Pending(pending))
                    if pending.runtime_ref == target.runtime_ref =>
                {
                    Err(Refusal::Conflict)
                }
                _ => Err(Refusal::Unsupported),
            }
        };

        let runtime = match runtime {
            Ok(rt) => rt,
            Err(reason) => {
                // Manual TUI or unowned runtime has no verified shared RPC endpoint.
                // Never fall back to PTY send-keys!
                return SubmitOutcome::RefusedBeforeSend { reason };
            }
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
        // live TUI or other ACP runtime may share this conversation.
        match self
            .host
            .has_competing_tui(
                &runtime.context.session,
                &runtime.context.scope,
                Some(&runtime.conversation_ref.provider_conversation_id),
                !runtime.created_new,
            )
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

        let outcome = runtime
            .client
            .submit_prompt(&runtime.conversation_ref, prompt)
            .await;
        if let SubmitOutcome::Accepted {
            ref conversation_ref,
            ref native_turn_ref,
        } = outcome
        {
            self.host
                .save_restart_record(&AgyManagedRestartRecord {
                    session: runtime.context.session.clone(),
                    session_instance_id: runtime.context.instance_id.clone(),
                    runtime_instance_id: runtime.runtime_ref.runtime_instance_id.clone(),
                    conversation_ref: conversation_ref.clone(),
                    last_known_turn_ref: native_turn_ref.clone(),
                    recorded_at_ms: history::now_epoch_ms(),
                })
                .await;
        }
        outcome
    }

    async fn cancel(&self, target: &CancelTarget) -> Result<CancelOutcome, Refusal> {
        if target.target.runtime_ref.provider_id != AGY_PROVIDER_ID {
            return Err(Refusal::InvalidArgument);
        }
        let session = &target.target.runtime_ref.target;
        let runtime = {
            let guard = self.slots.lock().await;
            match guard.get(&session.session) {
                Some(SessionAcpSlot::Ready(rt)) => Ok(Arc::clone(rt)),
                Some(SessionAcpSlot::Pending(pending))
                    if pending.runtime_ref == target.target.runtime_ref =>
                {
                    Err(Refusal::Conflict)
                }
                _ => Err(Refusal::Unsupported),
            }
        }?;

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

        // Only owned managed ACP runtimes (ready or pending handshake) may be
        // terminated through native exit; unowned manual TUI processes are
        // never killed.
        enum ExitAction {
            Ready(Arc<ManagedAcpRuntime>),
            Pending(Arc<PendingAcpLaunch>),
        }

        let action = {
            let mut guard = self.slots.lock().await;
            match guard.get(&session.session) {
                Some(SessionAcpSlot::Ready(rt)) => {
                    if rt.runtime_ref != target.runtime_ref {
                        return Err(Refusal::Conflict);
                    }
                    if target.expected_conversation_ref.as_ref() != Some(&rt.conversation_ref) {
                        return Err(Refusal::Conflict);
                    }
                    ExitAction::Ready(Arc::clone(rt))
                }
                Some(SessionAcpSlot::Pending(pending)) => {
                    if pending.runtime_ref != target.runtime_ref {
                        return Err(Refusal::Conflict);
                    }
                    if target.expected_conversation_ref.is_some() {
                        return Err(Refusal::Conflict);
                    }
                    pending.cancel();
                    let Some(SessionAcpSlot::Pending(removed)) = guard.remove(&session.session)
                    else {
                        return Err(Refusal::Conflict);
                    };
                    ExitAction::Pending(removed)
                }
                _ => return Err(Refusal::Unsupported),
            }
        };

        match action {
            ExitAction::Ready(rt) => {
                rt.client
                    .close_and_shutdown(Some(&rt.conversation_ref.provider_conversation_id))
                    .await?;
                let mut guard = self.slots.lock().await;
                if matches!(
                    guard.get(&session.session),
                    Some(SessionAcpSlot::Ready(current)) if current.runtime_ref == rt.runtime_ref
                ) {
                    guard.remove(&session.session);
                }
                drop(guard);
                self.host
                    .clear_restart_record(session, &rt.context.instance_id)
                    .await;
                Ok(ExitOutcome::Exited)
            }
            ExitAction::Pending(pending) => {
                pending.client.abort_and_reap().await;
                self.host
                    .clear_restart_record(session, &pending.context.instance_id)
                    .await;
                Ok(ExitOutcome::Exited)
            }
        }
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
        let disk_result =
            tokio::task::spawn_blocking(move || history::read_messages_in_root(&conv_owned, &root))
                .await
                .map_err(|_| Refusal::BackendError)?;
        match disk_result {
            Ok(snapshot) => Ok(snapshot),
            Err(Refusal::NotFound) => {
                if let Some(cwd) = self.live_managed_conversation_cwd(conversation).await {
                    Ok(history::empty_live_messages(
                        conversation,
                        Some(cwd.to_string_lossy().to_string()),
                    ))
                } else {
                    Err(Refusal::NotFound)
                }
            }
            Err(other) => Err(other),
        }
    }

    async fn canonical_conversations(
        &self,
        scope: &HistoryScope,
    ) -> Result<nession_coding_agent::read_pagination::CanonicalHistorySnapshot, Refusal> {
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
            history::list_canonical_conversations_in_root(&scope_owned, &root, cli_list.as_ref())
        })
        .await
        .map_err(|_| Refusal::BackendError)?
    }

    async fn canonical_messages(
        &self,
        conversation: &ConversationRef,
    ) -> Result<nession_coding_agent::read_pagination::CanonicalMessageSnapshot, Refusal> {
        if conversation.scope.provider_id != AGY_PROVIDER_ID {
            return Err(Refusal::InvalidArgument);
        }
        let _permit = self
            .history_capacity
            .try_acquire()
            .map_err(|_| Refusal::Unavailable)?;
        let root = self.host.history_root(&conversation.scope).await?;
        let conv_owned = conversation.clone();
        let disk_result = tokio::task::spawn_blocking(move || {
            history::read_canonical_messages_in_root(&conv_owned, &root)
        })
        .await
        .map_err(|_| Refusal::BackendError)?;
        match disk_result {
            Ok(snapshot) => Ok(snapshot),
            Err(Refusal::NotFound) => {
                if let Some(cwd) = self.live_managed_conversation_cwd(conversation).await {
                    Ok(history::empty_live_canonical_messages(
                        conversation,
                        Some(cwd.to_string_lossy().to_string()),
                    ))
                } else {
                    Err(Refusal::NotFound)
                }
            }
            Err(other) => Err(other),
        }
    }

    async fn pending_permissions(
        &self,
        session: &SessionRef,
    ) -> Result<Vec<NativePermissionSnapshot>, Refusal> {
        let runtime = {
            let guard = self.slots.lock().await;
            match guard.get(&session.session) {
                Some(SessionAcpSlot::Ready(rt))
                    if rt.context.session == *session && rt.client.is_alive() =>
                {
                    Arc::clone(rt)
                }
                _ => return Ok(Vec::new()),
            }
        };
        let live = runtime.client.live_state().await;
        let Some(pending) = live.pending_permission else {
            return Ok(Vec::new());
        };
        let rpc_id_json =
            serde_json::to_string(&pending.rpc_id).map_err(|_| Refusal::BackendError)?;
        let choices: Vec<PermissionChoice> = pending
            .options
            .iter()
            .map(|opt| {
                let kind_lower = opt.kind.as_deref().unwrap_or("").to_ascii_lowercase();
                let id_lower = opt.option_id.to_ascii_lowercase();
                let decision_kind = if kind_lower.contains("allow_always")
                    || id_lower.contains("allow_always")
                {
                    PermissionDecisionKind::AllowAlways
                } else if kind_lower.contains("allow_session") || id_lower.contains("allow_session")
                {
                    PermissionDecisionKind::AllowSession
                } else if kind_lower.contains("allow") || id_lower.contains("allow") {
                    PermissionDecisionKind::AllowOnce
                } else if kind_lower.contains("abort") || id_lower.contains("abort") {
                    PermissionDecisionKind::Abort
                } else if kind_lower.contains("reject")
                    || kind_lower.contains("deny")
                    || id_lower.contains("reject")
                    || id_lower.contains("deny")
                {
                    PermissionDecisionKind::Deny
                } else {
                    PermissionDecisionKind::Other
                };
                PermissionChoice {
                    choice_id: opt.option_id.clone(),
                    label: opt.name.clone().unwrap_or_else(|| opt.option_id.clone()),
                    decision_kind,
                    is_destructive: decision_kind == PermissionDecisionKind::AllowAlways,
                }
            })
            .collect();
        let has_choices = !choices.is_empty();
        Ok(vec![NativePermissionSnapshot {
            native_key: format!("acp:{rpc_id_json}"),
            runtime_instance_id: runtime.runtime_ref.runtime_instance_id.clone(),
            conversation_ref: Some(runtime.conversation_ref.clone()),
            turn_ref: live.native_turn_ref,
            action_kind: if has_choices {
                pending.action_kind
            } else {
                "headless_permission_unavailable".to_string()
            },
            action_description: pending
                .summary
                .clone()
                .unwrap_or_else(|| "AGY ACP permission required".to_string()),
            parameters: pending.parameters,
            choices,
            created_at_ms: pending.created_at_ms,
            expires_at_ms: None,
            read_only_fallback: !has_choices,
            native_detail_summary: if has_choices {
                None
            } else {
                Some(
                    "ACP permission request offered no structured choices and has no interactive terminal; cancel or recover."
                        .to_string(),
                )
            },
            has_interactive_terminal: false,
        }])
    }

    async fn respond_permission(
        &self,
        target: &GuardedRuntime,
        native_key: &str,
        choice_id: &str,
    ) -> Result<NativePermissionResponseOutcome, Refusal> {
        if target.runtime_ref.provider_id != AGY_PROVIDER_ID {
            return Err(Refusal::InvalidArgument);
        }
        let Some(raw_rpc_id) = native_key.strip_prefix("acp:") else {
            return Err(Refusal::InvalidArgument);
        };
        let expected_rpc_id: Value =
            serde_json::from_str(raw_rpc_id).map_err(|_| Refusal::InvalidArgument)?;
        let session = &target.runtime_ref.target;
        let runtime = {
            let guard = self.slots.lock().await;
            match guard.get(&session.session) {
                Some(SessionAcpSlot::Ready(rt)) => Arc::clone(rt),
                _ => return Err(Refusal::Unsupported),
            }
        };
        if runtime.runtime_ref != target.runtime_ref {
            return Err(Refusal::Conflict);
        }
        if target.expected_conversation_ref.as_ref() != Some(&runtime.conversation_ref) {
            return Err(Refusal::Conflict);
        }
        runtime
            .client
            .respond_permission_choice(&expected_rpc_id, choice_id)
            .await
    }
}
