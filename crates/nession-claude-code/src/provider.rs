//! Common Coding Agent [`Provider`] implementation for Claude Code (`claude`)
//! (#5693).
//!
//! ## Ownership & control policy
//!
//! - Registers statically as `provider_id = "claude"`, `display_name = "Claude Code"`.
//! - Programmatic Coding Agent `enter` (`new` / `resume`) exclusively launches
//!   a Nession-managed headless bidirectional `stream-json` child process (zero
//!   tmux `send-keys`, never silent PTY fallback).
//! - Manually launched Claude TUIs observed via `claude agents --json` and
//!   `claude_binding.rs` hooks project as `control_mode: observation_only` and
//!   deterministically refuse `submit`/`cancel`/`exit` with `Refusal::Unsupported`
//!   (before idle checks).
//! - Permission prompts (`can_use_tool`) surface `Waiting(permission_required)`
//!   with `recovery_hint: resolve_permission` and are never auto-approved.
//! - Agent restart drops stdio-bound children; persisted `0600` metadata reports
//!   honest `orphaned_on_restart` / `resume_after_restart`.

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
    ObservationSource, ProcessPresence, Provider, ProviderDescriptor, PtyScreenState, RecoveryHint,
    Refusal, RuntimeActivity, RuntimeControlMode, RuntimeControlOperation, RuntimeControlTransport,
    RuntimeObservation, RuntimeRef, SessionRef, SubmitOutcome,
};
use nession_protocol::contracts::coding_agent::{PermissionChoice, PermissionDecisionKind};
use sha2::{Digest, Sha256};
use tokio::sync::{oneshot, Mutex, Notify, OwnedSemaphorePermit, Semaphore};
use uuid::Uuid;

use crate::conversation_resource;
use crate::history;
use crate::pty::ClaudePtyDriver;
use crate::restart_state::ClaudeManagedRestartRecord;
use crate::stream_json_client::{
    ClaudeLaunchMode, ClaudeLaunchSpec, ClaudeStreamEvent, ClaudeStreamObserver, StreamJsonClient,
    StreamJsonState,
};

/// Canonical static provider ID.
pub const CLAUDE_PROVIDER_ID: &str =
    nession_protocol::contracts::coding_agent::CodingAgentProviderId::Claude.as_str();

/// Canonical static provider display name.
pub const CLAUDE_PROVIDER_DISPLAY_NAME: &str = "Claude Code";

const MAX_MANAGED_RUNTIMES: usize = 64;
const MAX_CONCURRENT_HISTORY_READS: usize = 8;

/// Bounded timing budget for managed `stream-json` `enter` handshakes (#5663 pattern).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClaudeHandshakeTimeouts {
    pub enter_inline_wait: Duration,
    pub init_timeout: Duration,
    pub total_handshake_timeout: Duration,
    pub submit_ack_timeout: Duration,
    pub control_timeout: Duration,
    pub failure_retention: Duration,
}

impl Default for ClaudeHandshakeTimeouts {
    fn default() -> Self {
        Self {
            enter_inline_wait: Duration::from_secs(5),
            init_timeout: Duration::from_secs(30),
            total_handshake_timeout: Duration::from_secs(45),
            submit_ack_timeout: Duration::from_secs(2),
            control_timeout: Duration::from_secs(10),
            failure_retention: Duration::from_secs(300),
        }
    }
}

/// Structured lifecycle events forwarded to the Agent's `#5581` `SessionEventProducer`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClaudeLifecycleEvent {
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
    ExecutionSubmitted {
        execution_ref: String,
    },
    ExecutionStarted {
        execution_ref: String,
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
        tool_name: String,
        summary: String,
    },
    AttentionResolved,
}

/// One live manual Claude process observed in a Session Pane with real OS identity.
#[derive(Debug, Clone)]
pub struct ClaudeObservedProcess {
    pub pid: u32,
    pub pane_id: String,
    pub window_id: String,
    pub start: (u64, u64),
    pub runtime_ref: RuntimeRef,
    pub activity: RuntimeActivity,
    pub waiting_reason: Option<String>,
    /// Verified conversation ID reported by `claude agents --json` or `claude_binding.rs`.
    pub conversation_id: Option<String>,
    /// True when activity/identity came from `claude agents --json` or hooks.
    pub provider_verified: bool,
    /// Optional diagnostic explaining why `conversation_id` is absent or unbound.
    pub binding_reason: Option<String>,
}

/// Point-in-time host observation of one Session for `ClaudeProvider::status`.
#[derive(Debug, Clone)]
pub struct ClaudeObservedSession {
    pub session_instance_id: String,
    pub inventory_complete: bool,
    pub processes: Vec<ClaudeObservedProcess>,
    pub authorized_config_dir: Option<PathBuf>,
    pub scope: Option<HistoryScope>,
}

/// Verified execution context prepared by the Agent host for managed `enter`.
#[derive(Debug, Clone)]
pub struct ClaudeLaunchContext {
    pub session: SessionRef,
    pub instance_id: String,
    pub cwd: PathBuf,
    pub binary: PathBuf,
    pub config_dir: PathBuf,
    pub scope: HistoryScope,
    pub env: Vec<(String, String)>,
}

/// Build an opaque, non-reusable `RuntimeRef` fenced by Session incarnation,
/// pane/transport identity, PID, and native OS start identity.
pub fn claude_runtime_reference(
    session: &SessionRef,
    session_instance_id: &str,
    slot: &str,
    pid: u32,
    start: (u64, u64),
) -> RuntimeRef {
    let mut digest = Sha256::new();
    digest.update(b"nession-claude-runtime-v1\0");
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
        provider_id: CLAUDE_PROVIDER_ID.to_string(),
    }
}

/// Agent-host boundary injected into [`ClaudeProvider`].
#[async_trait]
pub trait ClaudeHost: Send + Sync {
    async fn discover(&self, session: &SessionRef) -> Result<ClaudeObservedSession, Refusal>;
    async fn launch_context(&self, target: &EnterTarget) -> Result<ClaudeLaunchContext, Refusal>;
    async fn history_root(&self, scope: &HistoryScope) -> Result<PathBuf, Refusal>;

    async fn load_restart_record(
        &self,
        _session: &SessionRef,
        _session_instance_id: &str,
    ) -> Option<ClaudeManagedRestartRecord> {
        None
    }

    async fn save_restart_record(&self, _record: &ClaudeManagedRestartRecord) {}

    async fn clear_restart_record(&self, _session: &SessionRef, _session_instance_id: &str) {}

    fn on_lifecycle_event(
        &self,
        _session: &SessionRef,
        _session_instance_id: &str,
        _event: ClaudeLifecycleEvent,
    ) {
    }
}

struct ManagedClaudeRuntime {
    context: ClaudeLaunchContext,
    runtime_ref: RuntimeRef,
    conversation_ref: ConversationRef,
    client: Arc<StreamJsonClient>,
    _permit: OwnedSemaphorePermit,
}

struct PendingClaudeLaunch {
    session: SessionRef,
    session_instance_id: String,
    runtime_ref: RuntimeRef,
    conversation_ref: ConversationRef,
    cancelled: AtomicBool,
    cancel_notify: Notify,
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

struct FailedClaudeLaunch {
    session_instance_id: String,
    runtime_ref: RuntimeRef,
    diagnostic_reason: &'static str,
    expires_at: Instant,
}

enum SessionSlot {
    Pending(Arc<PendingClaudeLaunch>),
    Ready(Arc<ManagedClaudeRuntime>),
    Failed(FailedClaudeLaunch),
}

struct StreamEventBridge {
    host: Arc<dyn ClaudeHost>,
    session: SessionRef,
    instance_id: String,
    conversation_id: String,
}

impl ClaudeStreamObserver for StreamEventBridge {
    fn on_event(&self, event: ClaudeStreamEvent) {
        let mapped = match event {
            ClaudeStreamEvent::TurnStarted { .. } => return,
            ClaudeStreamEvent::TurnCompleted { turn_ref } => {
                ClaudeLifecycleEvent::ExecutionCompleted {
                    execution_ref: turn_ref.unwrap_or_else(|| self.conversation_id.clone()),
                }
            }
            ClaudeStreamEvent::TurnInterrupted { turn_ref } => {
                ClaudeLifecycleEvent::ExecutionInterrupted {
                    execution_ref: turn_ref.unwrap_or_else(|| self.conversation_id.clone()),
                    reason: "stream_json_interrupted",
                }
            }
            ClaudeStreamEvent::TurnFailed { turn_ref, summary } => {
                ClaudeLifecycleEvent::ExecutionFailed {
                    execution_ref: turn_ref.unwrap_or_else(|| self.conversation_id.clone()),
                    summary,
                }
            }
            ClaudeStreamEvent::PermissionRequired(perm) => {
                ClaudeLifecycleEvent::AttentionRequired {
                    request_id: perm.request_id,
                    tool_name: perm.tool_name,
                    summary: perm.summary,
                }
            }
            ClaudeStreamEvent::PermissionCleared => ClaudeLifecycleEvent::AttentionResolved,
            ClaudeStreamEvent::ProcessExited => ClaudeLifecycleEvent::BindingInvalidated {
                conversation_id: Some(self.conversation_id.clone()),
                reason: "stream_json_exited",
            },
        };
        self.host
            .on_lifecycle_event(&self.session, &self.instance_id, mapped);
    }
}

/// Common Coding Agent [`Provider`] for Claude Code (`claude`).
///
/// Composes dual drivers cleanly without duplicate state engines:
/// - Primary structured driver: managed headless bidirectional `stream-json`
///   child process (`Provider::enter`/`submit`/`cancel`/`exit`).
/// - Optional explicit opt-in first-class PTY driver: [`ClaudePtyDriver`]
///   (`pty_*` methods) sharing the canonical `ClaudeConversationReader` and
///   forwarding uniform `#5581` lifecycle events through [`ClaudeHost`].
///
/// **Invariant:** attaching a [`ClaudePtyDriver`] NEVER enables silent
/// RPC-to-PTY fallback on `Provider::submit`/`cancel`/`exit`. Manual Claude
/// TUIs remain strictly `control_mode: observation_only` and refuse native
/// mutations with `Refusal::Unsupported`.
pub struct ClaudeProvider {
    host: Arc<dyn ClaudeHost>,
    slots: Arc<Mutex<HashMap<String, SessionSlot>>>,
    capacity: Arc<Semaphore>,
    history_capacity: Arc<Semaphore>,
    admission_lock: Mutex<()>,
    timeouts: ClaudeHandshakeTimeouts,
    pty_driver: std::sync::OnceLock<Arc<ClaudePtyDriver>>,
}

impl ClaudeProvider {
    pub fn new(host: Arc<dyn ClaudeHost>) -> Self {
        Self::with_timeouts(host, ClaudeHandshakeTimeouts::default())
    }

    pub fn with_timeouts(host: Arc<dyn ClaudeHost>, timeouts: ClaudeHandshakeTimeouts) -> Self {
        Self {
            host,
            slots: Arc::new(Mutex::new(HashMap::new())),
            capacity: Arc::new(Semaphore::new(MAX_MANAGED_RUNTIMES)),
            history_capacity: Arc::new(Semaphore::new(MAX_CONCURRENT_HISTORY_READS)),
            admission_lock: Mutex::new(()),
            timeouts,
            pty_driver: std::sync::OnceLock::new(),
        }
    }

    /// Attach an explicit opt-in [`ClaudePtyDriver`] at construction time.
    pub fn with_pty_driver(self, driver: Arc<ClaudePtyDriver>) -> Self {
        let _ = self.pty_driver.set(driver);
        self
    }

    /// Attach an explicit opt-in [`ClaudePtyDriver`] after construction
    /// (for Agent runtimes that initialize `SessionRegistry`/`SessionService`
    /// after registering providers with `CodingAgentService`).
    pub fn attach_pty_driver(&self, driver: Arc<ClaudePtyDriver>) -> bool {
        self.pty_driver.set(driver).is_ok()
    }

    /// Return the attached opt-in [`ClaudePtyDriver`], if any.
    pub fn pty_driver(&self) -> Option<&Arc<ClaudePtyDriver>> {
        self.pty_driver.get()
    }

    /// Explicitly observe an interactive Claude TUI screen via the attached
    /// [`ClaudePtyDriver`] (never invoked implicitly by `Provider` methods).
    pub async fn pty_observe_screen(
        &self,
        target: &GuardedRuntime,
    ) -> Result<PtyScreenState, Refusal> {
        let driver = self.pty_driver().ok_or(Refusal::Unsupported)?;
        driver.observe_screen(target).await
    }

    /// Explicitly submit a prompt through the attached opt-in
    /// [`ClaudePtyDriver`] and emit uniform `#5581` lifecycle events.
    pub async fn pty_submit(
        &self,
        target: &GuardedRuntime,
        prompt: &str,
        take_control: bool,
    ) -> SubmitOutcome {
        let Some(driver) = self.pty_driver() else {
            return SubmitOutcome::RefusedBeforeSend {
                reason: Refusal::Unsupported,
            };
        };
        let outcome = driver.submit(target, prompt, take_control).await;
        match &outcome {
            SubmitOutcome::Accepted {
                conversation_ref,
                native_turn_ref,
            } => {
                let exec_ref = native_turn_ref
                    .clone()
                    .unwrap_or_else(|| conversation_ref.provider_conversation_id.clone());
                self.host.on_lifecycle_event(
                    &target.runtime_ref.target,
                    &target.runtime_ref.session_instance_id,
                    ClaudeLifecycleEvent::ExecutionSubmitted {
                        execution_ref: exec_ref.clone(),
                    },
                );
                self.host.on_lifecycle_event(
                    &target.runtime_ref.target,
                    &target.runtime_ref.session_instance_id,
                    ClaudeLifecycleEvent::ExecutionStarted {
                        execution_ref: exec_ref,
                    },
                );
            }
            SubmitOutcome::InputDispatched => {
                let exec_ref = target
                    .expected_conversation_ref
                    .as_ref()
                    .map(|c| c.provider_conversation_id.clone())
                    .unwrap_or_else(|| target.runtime_ref.runtime_instance_id.clone());
                self.host.on_lifecycle_event(
                    &target.runtime_ref.target,
                    &target.runtime_ref.session_instance_id,
                    ClaudeLifecycleEvent::ExecutionSubmitted {
                        execution_ref: exec_ref,
                    },
                );
            }
            SubmitOutcome::RefusedBeforeSend { .. } | SubmitOutcome::Indeterminate => {}
        }
        outcome
    }

    /// Explicitly interrupt an interactive Claude TUI turn via the attached
    /// opt-in [`ClaudePtyDriver`] and emit uniform `#5581` lifecycle events.
    pub async fn pty_cancel(
        &self,
        target: &GuardedRuntime,
        take_control: bool,
    ) -> Result<CancelOutcome, Refusal> {
        let driver = self.pty_driver().ok_or(Refusal::Unsupported)?;
        let outcome = driver.cancel(target, take_control).await?;
        if matches!(outcome, CancelOutcome::Requested | CancelOutcome::Confirmed) {
            let exec_ref = target
                .expected_conversation_ref
                .as_ref()
                .map(|c| c.provider_conversation_id.clone())
                .unwrap_or_else(|| target.runtime_ref.runtime_instance_id.clone());
            self.host.on_lifecycle_event(
                &target.runtime_ref.target,
                &target.runtime_ref.session_instance_id,
                ClaudeLifecycleEvent::ExecutionInterrupted {
                    execution_ref: exec_ref,
                    reason: "pty_cancel",
                },
            );
        }
        Ok(outcome)
    }

    /// Explicitly exit an interactive Claude TUI via the attached opt-in
    /// [`ClaudePtyDriver`] (verifying shell retention) and emit uniform
    /// `#5581` lifecycle events.
    pub async fn pty_exit(
        &self,
        target: &GuardedRuntime,
        take_control: bool,
    ) -> Result<ExitOutcome, Refusal> {
        let driver = self.pty_driver().ok_or(Refusal::Unsupported)?;
        let outcome = driver.exit(target, take_control).await?;
        if matches!(outcome, ExitOutcome::Exited) {
            let conversation_id = target
                .expected_conversation_ref
                .as_ref()
                .map(|c| c.provider_conversation_id.clone());
            self.host.on_lifecycle_event(
                &target.runtime_ref.target,
                &target.runtime_ref.session_instance_id,
                ClaudeLifecycleEvent::BindingInvalidated {
                    conversation_id,
                    reason: "pty_exit",
                },
            );
        }
        Ok(outcome)
    }

    /// Explicitly switch or clear an interactive Claude TUI conversation via
    /// the attached opt-in [`ClaudePtyDriver`] and emit uniform `#5581`
    /// lifecycle events.
    pub async fn pty_switch_conversation(
        &self,
        target: &GuardedRuntime,
        resume_conversation_id: Option<&str>,
        take_control: bool,
    ) -> Result<EnterOutcome, Refusal> {
        let driver = self.pty_driver().ok_or(Refusal::Unsupported)?;
        let outcome = driver
            .switch_conversation(target, resume_conversation_id, take_control)
            .await?;
        match &outcome {
            EnterOutcome::Entered {
                conversation_ref, ..
            } => {
                let previous_id = target
                    .expected_conversation_ref
                    .as_ref()
                    .map(|c| c.provider_conversation_id.clone());
                self.host.on_lifecycle_event(
                    &target.runtime_ref.target,
                    &target.runtime_ref.session_instance_id,
                    ClaudeLifecycleEvent::BindingInvalidated {
                        conversation_id: previous_id,
                        reason: "pty_switch",
                    },
                );
                if let Some(next_id) = conversation_ref
                    .as_ref()
                    .map(|c| c.provider_conversation_id.clone())
                    .or_else(|| resume_conversation_id.map(|id| id.trim().to_string()))
                {
                    let event = if resume_conversation_id.is_some() {
                        ClaudeLifecycleEvent::BindingRestored {
                            conversation_id: next_id,
                            reason: "pty_switch_resume",
                        }
                    } else {
                        ClaudeLifecycleEvent::BindingEstablished {
                            conversation_id: next_id,
                            reason: "pty_switch_clear",
                        }
                    };
                    self.host.on_lifecycle_event(
                        &target.runtime_ref.target,
                        &target.runtime_ref.session_instance_id,
                        event,
                    );
                }
            }
            EnterOutcome::Pending => {
                // Switch slash command was dispatched; invalidate the prior
                // binding honestly without claiming the new binding before
                // hooks/readback confirm it.
                let previous_id = target
                    .expected_conversation_ref
                    .as_ref()
                    .map(|c| c.provider_conversation_id.clone());
                self.host.on_lifecycle_event(
                    &target.runtime_ref.target,
                    &target.runtime_ref.session_instance_id,
                    ClaudeLifecycleEvent::BindingInvalidated {
                        conversation_id: previous_id,
                        reason: "pty_switch_requested",
                    },
                );
            }
            EnterOutcome::Indeterminate => {}
        }
        Ok(outcome)
    }

    async fn reap_stale_slots(&self) {
        let now = Instant::now();
        let mut stale = Vec::new();
        {
            let slots = self.slots.lock().await;
            for (key, slot) in slots.iter() {
                match slot {
                    SessionSlot::Ready(rt) => {
                        if !rt.client.is_alive().await {
                            stale.push(key.clone());
                        }
                    }
                    SessionSlot::Failed(f) => {
                        if now >= f.expires_at {
                            stale.push(key.clone());
                        }
                    }
                    SessionSlot::Pending(_) => {}
                }
            }
        }
        if stale.is_empty() {
            return;
        }
        let mut removed_clients = Vec::new();
        {
            let mut slots = self.slots.lock().await;
            for key in stale {
                let should_remove = match slots.get(&key) {
                    Some(SessionSlot::Ready(rt)) => !rt.client.is_alive().await,
                    Some(SessionSlot::Failed(f)) => now >= f.expires_at,
                    _ => false,
                };
                if should_remove {
                    if let Some(SessionSlot::Ready(rt)) = slots.remove(&key) {
                        removed_clients.push(rt);
                    }
                }
            }
        }
        for rt in removed_clients {
            let _ = rt.client.close().await;
        }
    }

    async fn has_other_slot_claiming_conversation(
        &self,
        session_key: &str,
        conversation_id: &str,
    ) -> bool {
        let slots = self.slots.lock().await;
        for (key, slot) in slots.iter() {
            if key == session_key {
                continue;
            }
            let claimed = match slot {
                SessionSlot::Ready(rt) => {
                    Some(rt.conversation_ref.provider_conversation_id.as_str())
                }
                SessionSlot::Pending(p) => {
                    Some(p.conversation_ref.provider_conversation_id.as_str())
                }
                SessionSlot::Failed(_) => None,
            };
            if claimed == Some(conversation_id) {
                return true;
            }
        }
        false
    }

    async fn live_managed_conversation_cwd(
        &self,
        conversation: &ConversationRef,
    ) -> Option<String> {
        let slots = self.slots.lock().await;
        for slot in slots.values() {
            match slot {
                SessionSlot::Ready(rt) if rt.conversation_ref == *conversation => {
                    return Some(rt.context.cwd.to_string_lossy().to_string());
                }
                SessionSlot::Pending(p) if p.conversation_ref == *conversation => {
                    return None;
                }
                _ => {}
            }
        }
        None
    }

    async fn ready_slot_for_target(
        &self,
        target: &GuardedRuntime,
    ) -> Result<Arc<ManagedClaudeRuntime>, Refusal> {
        let slot_key = target.runtime_ref.target.session.clone();
        let rt = {
            let slots = self.slots.lock().await;
            match slots.get(&slot_key) {
                Some(SessionSlot::Ready(rt)) => Arc::clone(rt),
                Some(SessionSlot::Pending(_)) => return Err(Refusal::Conflict),
                _ => return Err(Refusal::Unsupported),
            }
        };
        if rt.runtime_ref != target.runtime_ref {
            return Err(Refusal::Conflict);
        }
        if let Some(expected) = target.expected_conversation_ref.as_ref() {
            if expected != &rt.conversation_ref {
                return Err(Refusal::Conflict);
            }
        }
        if !rt.client.is_alive().await {
            return Err(Refusal::Unavailable);
        }
        Ok(rt)
    }

    async fn record_failure(
        &self,
        session_key: &str,
        pending: &Arc<PendingClaudeLaunch>,
        reason: &'static str,
    ) {
        let mut slots = self.slots.lock().await;
        let matches = matches!(
            slots.get(session_key),
            Some(SessionSlot::Pending(existing)) if Arc::ptr_eq(existing, pending)
        );
        if matches {
            slots.insert(
                session_key.to_string(),
                SessionSlot::Failed(FailedClaudeLaunch {
                    session_instance_id: pending.session_instance_id.clone(),
                    runtime_ref: pending.runtime_ref.clone(),
                    diagnostic_reason: reason,
                    expires_at: Instant::now() + self.timeouts.failure_retention,
                }),
            );
        }
    }
}

fn handshake_diagnostic_reason(refusal: Refusal) -> &'static str {
    match refusal {
        Refusal::Forbidden => "stream_json_auth_failed",
        Refusal::Unsupported => "stream_json_unsupported",
        Refusal::NotFound => "stream_json_conversation_not_found",
        Refusal::Conflict => "stream_json_conflict",
        Refusal::Unavailable => "stream_json_unavailable",
        _ => "stream_json_handshake_failed",
    }
}

fn persist_restart_record_fields(rt: &ManagedClaudeRuntime) -> ClaudeManagedRestartRecord {
    ClaudeManagedRestartRecord {
        session: rt.context.session.clone(),
        session_instance_id: rt.context.instance_id.clone(),
        runtime_instance_id: rt.runtime_ref.runtime_instance_id.clone(),
        conversation_ref: rt.conversation_ref.clone(),
        last_known_turn_ref: None,
        recorded_at_ms: u64::try_from(Utc::now().timestamp_millis()).unwrap_or(0),
    }
}

#[async_trait]
impl Provider for ClaudeProvider {
    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            provider_id: CLAUDE_PROVIDER_ID.into(),
            display_name: CLAUDE_PROVIDER_DISPLAY_NAME.into(),
        }
    }

    async fn status(&self, session: &SessionRef) -> Result<Discovery, Refusal> {
        self.reap_stale_slots().await;
        let observed = match self.host.discover(session).await {
            Ok(obs) => obs,
            Err(Refusal::NotFound) => return Ok(Discovery::Absent),
            Err(_) => return Ok(Discovery::Unknown),
        };
        if !observed.inventory_complete {
            return Ok(Discovery::Unknown);
        }

        let now = Utc::now();
        let mut observations = Vec::new();

        enum SlotSnapshot {
            None,
            Pending(Arc<PendingClaudeLaunch>),
            Ready(Arc<ManagedClaudeRuntime>),
            Failed(RuntimeRef, &'static str),
        }

        let slot_snapshot = {
            let slots = self.slots.lock().await;
            match slots.get(&session.session) {
                Some(SessionSlot::Pending(p))
                    if p.session_instance_id == observed.session_instance_id =>
                {
                    SlotSnapshot::Pending(Arc::clone(p))
                }
                Some(SessionSlot::Ready(rt))
                    if rt.context.instance_id == observed.session_instance_id =>
                {
                    SlotSnapshot::Ready(Arc::clone(rt))
                }
                Some(SessionSlot::Failed(f))
                    if f.session_instance_id == observed.session_instance_id =>
                {
                    SlotSnapshot::Failed(f.runtime_ref.clone(), f.diagnostic_reason)
                }
                _ => SlotSnapshot::None,
            }
        };

        match slot_snapshot {
            SlotSnapshot::Pending(p) => {
                observations.push(RuntimeObservation {
                    runtime_ref: p.runtime_ref.clone(),
                    process: ProcessPresence::Running,
                    activity: RuntimeActivity::Waiting,
                    waiting_reason: Some("stream_json_initializing".to_string()),
                    native_turn_ref: None,
                    binding: Binding::Unbound,
                    observed_at: now,
                    source: ObservationSource::Provider,
                    freshness: Freshness::Current,
                    control_mode: Some(RuntimeControlMode::NativeManaged),
                    recovery_hint: Some(RecoveryHint::None),
                    control_transport: Some(RuntimeControlTransport::NativeStreamJson),
                    delivery_guarantee: Some(DeliveryGuarantee::NativeRpcAck),
                    binding_reason: Some("pending_handshake".to_string()),
                    last_verified_conversation_ref: None,
                });
            }
            SlotSnapshot::Ready(rt) => {
                let state = rt.client.state().await;
                let (
                    process,
                    activity,
                    waiting_reason,
                    native_turn_ref,
                    recovery_hint,
                    freshness,
                    binding_reason,
                ) = match state {
                    StreamJsonState::Idle => (
                        ProcessPresence::Running,
                        RuntimeActivity::Idle,
                        None,
                        None,
                        RecoveryHint::None,
                        Freshness::Current,
                        None,
                    ),
                    StreamJsonState::Busy { turn_ref } => (
                        ProcessPresence::Running,
                        RuntimeActivity::Busy,
                        None,
                        turn_ref,
                        RecoveryHint::None,
                        Freshness::Current,
                        None,
                    ),
                    StreamJsonState::WaitingPermission(_) => (
                        ProcessPresence::Running,
                        RuntimeActivity::Waiting,
                        Some("permission_required".to_string()),
                        None,
                        RecoveryHint::ResolvePermission,
                        Freshness::Current,
                        None,
                    ),
                    StreamJsonState::Exited => (
                        ProcessPresence::NotRunning,
                        RuntimeActivity::Unknown,
                        Some("stream_json_exited".to_string()),
                        None,
                        RecoveryHint::ResumeAfterRestart,
                        Freshness::Stale,
                        Some("stream_json_exited".to_string()),
                    ),
                };
                observations.push(RuntimeObservation {
                    runtime_ref: rt.runtime_ref.clone(),
                    process,
                    activity,
                    waiting_reason,
                    native_turn_ref,
                    binding: Binding::Verified {
                        conversation_ref: rt.conversation_ref.clone(),
                    },
                    observed_at: now,
                    source: ObservationSource::Provider,
                    freshness,
                    control_mode: Some(RuntimeControlMode::NativeManaged),
                    recovery_hint: Some(recovery_hint),
                    control_transport: Some(RuntimeControlTransport::NativeStreamJson),
                    delivery_guarantee: Some(DeliveryGuarantee::NativeRpcAck),
                    binding_reason,
                    last_verified_conversation_ref: Some(rt.conversation_ref.clone()),
                });
            }
            SlotSnapshot::Failed(runtime_ref, reason) => {
                if observed.processes.is_empty() {
                    observations.push(RuntimeObservation {
                        runtime_ref,
                        process: ProcessPresence::NotRunning,
                        activity: RuntimeActivity::Unknown,
                        waiting_reason: Some(reason.to_string()),
                        native_turn_ref: None,
                        binding: Binding::Unbound,
                        observed_at: now,
                        source: ObservationSource::Provider,
                        freshness: Freshness::Current,
                        control_mode: Some(RuntimeControlMode::ObservationOnly),
                        recovery_hint: Some(RecoveryHint::None),
                        control_transport: Some(RuntimeControlTransport::ObservationOnly),
                        delivery_guarantee: Some(DeliveryGuarantee::None),
                        binding_reason: Some(reason.to_string()),
                        last_verified_conversation_ref: None,
                    });
                }
            }
            SlotSnapshot::None => {
                if observed.processes.is_empty() {
                    if let Some(record) = self
                        .host
                        .load_restart_record(session, &observed.session_instance_id)
                        .await
                    {
                        let last_verified = record.conversation_ref.clone();
                        let binding = match (&observed.scope, &observed.authorized_config_dir) {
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
                                provider_id: CLAUDE_PROVIDER_ID.to_string(),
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

        // Manual Claude TUIs remain strictly observation-only.
        for proc_entry in observed.processes {
            let (binding, binding_reason) = match (&proc_entry.conversation_id, &observed.scope) {
                (Some(conv_id), Some(scope)) if conversation_resource::valid_identity(conv_id) => (
                    Binding::Verified {
                        conversation_ref: ConversationRef {
                            scope: scope.clone(),
                            provider_conversation_id: conv_id.clone(),
                        },
                    },
                    None,
                ),
                (Some(_), None) => (
                    Binding::Unbound,
                    Some("storage_scope_unavailable".to_string()),
                ),
                _ => (
                    Binding::Unbound,
                    proc_entry
                        .binding_reason
                        .or_else(|| Some("pre_first_turn".to_string())),
                ),
            };
            let source = if proc_entry.provider_verified {
                ObservationSource::Provider
            } else {
                ObservationSource::ProcessProbe
            };
            let recovery_hint = if proc_entry
                .waiting_reason
                .as_deref()
                .is_some_and(|r| r.contains("permission") || r.contains("approval"))
            {
                RecoveryHint::ResolvePermission
            } else {
                RecoveryHint::None
            };
            let last_verified = match &binding {
                Binding::Verified { conversation_ref } => Some(conversation_ref.clone()),
                _ => None,
            };
            observations.push(RuntimeObservation {
                runtime_ref: proc_entry.runtime_ref,
                process: ProcessPresence::Running,
                activity: proc_entry.activity,
                waiting_reason: proc_entry.waiting_reason,
                native_turn_ref: None,
                binding,
                observed_at: now,
                source,
                freshness: Freshness::Current,
                control_mode: Some(RuntimeControlMode::ObservationOnly),
                recovery_hint: Some(recovery_hint),
                control_transport: Some(RuntimeControlTransport::ObservationOnly),
                delivery_guarantee: Some(DeliveryGuarantee::None),
                binding_reason,
                last_verified_conversation_ref: last_verified,
            });
        }

        match observations.len() {
            0 => Ok(Discovery::Absent),
            1 => match observations.pop() {
                Some(observation) => Ok(Discovery::Present {
                    observation: Box::new(observation),
                }),
                None => Ok(Discovery::Absent),
            },
            _ => Ok(Discovery::Ambiguous { observations }),
        }
    }

    async fn control_capability(
        &self,
        observation: &RuntimeObservation,
        _operation: RuntimeControlOperation,
    ) -> Result<(), Refusal> {
        if observation.control_mode != Some(RuntimeControlMode::NativeManaged) {
            return Err(Refusal::Unsupported);
        }
        let slots = self.slots.lock().await;
        match slots.get(&observation.runtime_ref.target.session) {
            Some(SessionSlot::Ready(rt)) if rt.runtime_ref == observation.runtime_ref => Ok(()),
            Some(SessionSlot::Pending(p)) if p.runtime_ref == observation.runtime_ref => Ok(()),
            _ => Err(Refusal::Unsupported),
        }
    }

    async fn enter(&self, target: &EnterTarget) -> Result<EnterOutcome, Refusal> {
        if target
            .control_transport
            .is_some_and(|t| t != RuntimeControlTransport::NativeStreamJson)
        {
            return Err(Refusal::Unsupported);
        }
        let _admission = self.admission_lock.lock().await;
        self.reap_stale_slots().await;

        let ctx = self.host.launch_context(target).await?;
        if ctx.session != target.session || ctx.instance_id != target.expected_session_instance_id {
            return Err(Refusal::Conflict);
        }

        let (conversation_id, launch_mode, is_resume) = match &target.mode {
            EnterMode::New => {
                let id = Uuid::new_v4().to_string();
                (id.clone(), ClaudeLaunchMode::New { session_id: id }, false)
            }
            EnterMode::Resume { conversation_ref } => {
                if conversation_ref.scope != ctx.scope {
                    return Err(Refusal::Forbidden);
                }
                if !conversation_resource::valid_identity(
                    &conversation_ref.provider_conversation_id,
                ) {
                    return Err(Refusal::InvalidArgument);
                }
                let exists = history::conversation_exists_in_root(
                    &ctx.config_dir,
                    &conversation_ref.provider_conversation_id,
                )?;
                if !exists {
                    return Err(Refusal::NotFound);
                }
                let id = conversation_ref.provider_conversation_id.clone();
                (
                    id.clone(),
                    ClaudeLaunchMode::Resume { session_id: id },
                    true,
                )
            }
        };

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

        let slot_key = ctx.session.session.clone();
        {
            let slots = self.slots.lock().await;
            if matches!(
                slots.get(&slot_key),
                Some(SessionSlot::Ready(_) | SessionSlot::Pending(_))
            ) {
                return Err(Refusal::Conflict);
            }
        }
        if self
            .has_other_slot_claiming_conversation(&slot_key, &conversation_id)
            .await
        {
            return Err(Refusal::Conflict);
        }

        let permit = self
            .capacity
            .clone()
            .try_acquire_owned()
            .map_err(|_| Refusal::Unavailable)?;

        let runtime_ref = claude_runtime_reference(
            &ctx.session,
            &ctx.instance_id,
            &format!("stream-json:{conversation_id}"),
            0,
            (0, 0),
        );
        let conversation_ref = ConversationRef {
            scope: ctx.scope.clone(),
            provider_conversation_id: conversation_id.clone(),
        };

        let pending = Arc::new(PendingClaudeLaunch {
            session: ctx.session.clone(),
            session_instance_id: ctx.instance_id.clone(),
            runtime_ref: runtime_ref.clone(),
            conversation_ref: conversation_ref.clone(),
            cancelled: AtomicBool::new(false),
            cancel_notify: Notify::new(),
            task: Mutex::new(None),
        });

        {
            let mut slots = self.slots.lock().await;
            slots.insert(slot_key.clone(), SessionSlot::Pending(Arc::clone(&pending)));
        }

        let (inline_tx, inline_rx) = oneshot::channel::<Result<EnterOutcome, Refusal>>();
        let host = Arc::clone(&self.host);
        let slots_arc = Arc::clone(&self.slots);
        let pending_bg = Arc::clone(&pending);
        let timeouts = self.timeouts;
        let slot_key_bg = slot_key.clone();
        let conv_id_bg = conversation_id.clone();

        let spec = ClaudeLaunchSpec {
            binary: ctx.binary.clone(),
            cwd: ctx.cwd.clone(),
            env: ctx.env.clone(),
            mode: launch_mode,
            submit_ack_timeout: timeouts.submit_ack_timeout,
        };

        let observer: Arc<dyn ClaudeStreamObserver> = Arc::new(StreamEventBridge {
            host: Arc::clone(&self.host),
            session: ctx.session.clone(),
            instance_id: ctx.instance_id.clone(),
            conversation_id: conversation_id.clone(),
        });

        let handle = tokio::spawn(async move {
            let spawn_fut = tokio::time::timeout(
                timeouts.total_handshake_timeout,
                StreamJsonClient::spawn(&spec, timeouts.init_timeout, Some(observer)),
            );
            let result = tokio::select! {
                _ = pending_bg.cancel_notify.notified() => {
                    let _ = inline_tx.send(Err(Refusal::Conflict));
                    return;
                }
                res = spawn_fut => res,
            };

            if pending_bg.cancelled.load(Ordering::Acquire) {
                if let Ok(Ok(client)) = result {
                    let _ = client.close().await;
                }
                let _ = inline_tx.send(Err(Refusal::Conflict));
                return;
            }

            let client = match result {
                Ok(Ok(client)) => Arc::new(client),
                Ok(Err(err)) => {
                    let mut slots = slots_arc.lock().await;
                    let is_ours = matches!(
                        slots.get(&slot_key_bg),
                        Some(SessionSlot::Pending(existing)) if Arc::ptr_eq(existing, &pending_bg)
                    );
                    if is_ours {
                        slots.insert(
                            slot_key_bg,
                            SessionSlot::Failed(FailedClaudeLaunch {
                                session_instance_id: pending_bg.session_instance_id.clone(),
                                runtime_ref: pending_bg.runtime_ref.clone(),
                                diagnostic_reason: handshake_diagnostic_reason(err.refusal),
                                expires_at: Instant::now() + timeouts.failure_retention,
                            }),
                        );
                    }
                    let _ = inline_tx.send(Err(err.refusal));
                    return;
                }
                Err(_) => {
                    let mut slots = slots_arc.lock().await;
                    let is_ours = matches!(
                        slots.get(&slot_key_bg),
                        Some(SessionSlot::Pending(existing)) if Arc::ptr_eq(existing, &pending_bg)
                    );
                    if is_ours {
                        slots.insert(
                            slot_key_bg,
                            SessionSlot::Failed(FailedClaudeLaunch {
                                session_instance_id: pending_bg.session_instance_id.clone(),
                                runtime_ref: pending_bg.runtime_ref.clone(),
                                diagnostic_reason: "stream_json_handshake_timeout",
                                expires_at: Instant::now() + timeouts.failure_retention,
                            }),
                        );
                    }
                    let _ = inline_tx.send(Err(Refusal::Unavailable));
                    return;
                }
            };

            let ready = Arc::new(ManagedClaudeRuntime {
                context: ctx,
                runtime_ref: pending_bg.runtime_ref.clone(),
                conversation_ref: pending_bg.conversation_ref.clone(),
                client,
                _permit: permit,
            });

            let committed = {
                let mut slots = slots_arc.lock().await;
                let is_ours = matches!(
                    slots.get(&slot_key_bg),
                    Some(SessionSlot::Pending(existing)) if Arc::ptr_eq(existing, &pending_bg)
                );
                if is_ours && !pending_bg.cancelled.load(Ordering::Acquire) {
                    slots.insert(slot_key_bg, SessionSlot::Ready(Arc::clone(&ready)));
                    true
                } else {
                    false
                }
            };

            if !committed {
                let _ = ready.client.close().await;
                let _ = inline_tx.send(Err(Refusal::Conflict));
                return;
            }

            host.save_restart_record(&persist_restart_record_fields(&ready))
                .await;

            let outcome = EnterOutcome::Entered {
                runtime_ref: Box::new(ready.runtime_ref.clone()),
                conversation_ref: Some(ready.conversation_ref.clone()),
            };
            // If inline waiter already timed out (caller received Pending),
            // emit binding event asynchronously so #5581 subscribers observe readiness.
            if inline_tx.send(Ok(outcome)).is_err() {
                let event = if is_resume {
                    ClaudeLifecycleEvent::BindingRestored {
                        conversation_id: conv_id_bg,
                        reason: "enter_resume_ready",
                    }
                } else {
                    ClaudeLifecycleEvent::BindingEstablished {
                        conversation_id: conv_id_bg,
                        reason: "enter_new_ready",
                    }
                };
                host.on_lifecycle_event(&ready.context.session, &ready.context.instance_id, event);
            }
        });

        *pending.task.lock().await = Some(handle);

        match tokio::time::timeout(self.timeouts.enter_inline_wait, inline_rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => {
                self.record_failure(&slot_key, &pending, "stream_json_handshake_failed")
                    .await;
                Err(Refusal::BackendError)
            }
            Err(_) => Ok(EnterOutcome::Pending),
        }
    }

    async fn submit(&self, target: &GuardedRuntime, prompt: &str) -> SubmitOutcome {
        let rt = match self.ready_slot_for_target(target).await {
            Ok(rt) => rt,
            Err(reason) => return SubmitOutcome::RefusedBeforeSend { reason },
        };
        rt.client.submit(prompt, &rt.conversation_ref).await
    }

    async fn cancel(&self, target: &CancelTarget) -> Result<CancelOutcome, Refusal> {
        let rt = self.ready_slot_for_target(&target.target).await?;
        rt.client.interrupt(self.timeouts.control_timeout).await
    }

    async fn exit(&self, target: &GuardedRuntime) -> Result<ExitOutcome, Refusal> {
        enum ExitAction {
            Pending(Arc<PendingClaudeLaunch>),
            Ready(Arc<ManagedClaudeRuntime>),
        }

        let slot_key = target.runtime_ref.target.session.clone();
        let action = {
            let mut slots = self.slots.lock().await;
            match slots.get(&slot_key) {
                Some(SessionSlot::Pending(p)) => {
                    if p.runtime_ref != target.runtime_ref {
                        return Err(Refusal::Conflict);
                    }
                    let Some(SessionSlot::Pending(p)) = slots.remove(&slot_key) else {
                        unreachable!();
                    };
                    ExitAction::Pending(p)
                }
                Some(SessionSlot::Ready(rt)) => {
                    if rt.runtime_ref != target.runtime_ref {
                        return Err(Refusal::Conflict);
                    }
                    if let Some(expected) = target.expected_conversation_ref.as_ref() {
                        if expected != &rt.conversation_ref {
                            return Err(Refusal::Conflict);
                        }
                    }
                    let state = rt.client.state().await;
                    if !matches!(state, StreamJsonState::Idle | StreamJsonState::Exited) {
                        return Err(Refusal::Conflict);
                    }
                    let Some(SessionSlot::Ready(rt)) = slots.remove(&slot_key) else {
                        unreachable!();
                    };
                    ExitAction::Ready(rt)
                }
                _ => return Err(Refusal::Unsupported),
            }
        };

        match action {
            ExitAction::Pending(p) => {
                p.cancelled.store(true, Ordering::Release);
                p.cancel_notify.notify_waiters();
                if let Some(handle) = p.task.lock().await.take() {
                    handle.abort();
                }
                self.host
                    .clear_restart_record(&p.session, &p.session_instance_id)
                    .await;
                Ok(ExitOutcome::Exited)
            }
            ExitAction::Ready(rt) => {
                let _ = rt.client.close().await;
                self.host
                    .clear_restart_record(&rt.context.session, &rt.context.instance_id)
                    .await;
                Ok(ExitOutcome::Exited)
            }
        }
    }

    async fn conversations(&self, scope: &HistoryScope) -> Result<HistorySnapshot, Refusal> {
        if scope.provider_id != CLAUDE_PROVIDER_ID {
            return Err(Refusal::InvalidArgument);
        }
        let _permit = self
            .history_capacity
            .try_acquire()
            .map_err(|_| Refusal::Unavailable)?;
        let root = self.host.history_root(scope).await?;
        let scope_owned = scope.clone();
        tokio::task::spawn_blocking(move || {
            history::list_conversations_in_root(&scope_owned, &root)
        })
        .await
        .map_err(|_| Refusal::BackendError)?
    }

    async fn messages(&self, conversation: &ConversationRef) -> Result<MessageSnapshot, Refusal> {
        if conversation.scope.provider_id != CLAUDE_PROVIDER_ID {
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
                    history::empty_live_messages(conversation, Some(cwd))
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
        if scope.provider_id != CLAUDE_PROVIDER_ID {
            return Err(Refusal::InvalidArgument);
        }
        let _permit = self
            .history_capacity
            .try_acquire()
            .map_err(|_| Refusal::Unavailable)?;
        let root = self.host.history_root(scope).await?;
        let scope_owned = scope.clone();
        tokio::task::spawn_blocking(move || {
            history::list_canonical_conversations_in_root(&scope_owned, &root)
        })
        .await
        .map_err(|_| Refusal::BackendError)?
    }

    async fn canonical_messages(
        &self,
        conversation: &ConversationRef,
    ) -> Result<nession_coding_agent::read_pagination::CanonicalMessageSnapshot, Refusal> {
        if conversation.scope.provider_id != CLAUDE_PROVIDER_ID {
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
                    history::empty_live_canonical_messages(conversation, Some(cwd))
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
            let slots = self.slots.lock().await;
            match slots.get(&session.session) {
                Some(SessionSlot::Ready(rt)) if rt.runtime_ref.target == *session => Arc::clone(rt),
                _ => return Ok(Vec::new()),
            }
        };
        if !runtime.client.is_alive().await {
            return Ok(Vec::new());
        }
        let Some(pending) = runtime.client.pending_permission().await else {
            return Ok(Vec::new());
        };
        Ok(vec![NativePermissionSnapshot {
            native_key: format!("claude:{}", pending.request_id),
            runtime_instance_id: runtime.runtime_ref.runtime_instance_id.clone(),
            conversation_ref: Some(runtime.conversation_ref.clone()),
            turn_ref: None,
            action_kind: pending.tool_name,
            action_description: pending.summary,
            parameters: pending.parameters,
            choices: vec![
                PermissionChoice {
                    choice_id: "allow_once".to_string(),
                    label: "Allow once".to_string(),
                    decision_kind: PermissionDecisionKind::AllowOnce,
                    is_destructive: false,
                },
                PermissionChoice {
                    choice_id: "deny".to_string(),
                    label: "Deny".to_string(),
                    decision_kind: PermissionDecisionKind::Deny,
                    is_destructive: false,
                },
            ],
            created_at_ms: pending.created_at_ms,
            expires_at_ms: None,
            read_only_fallback: false,
            native_detail_summary: None,
            has_interactive_terminal: false,
        }])
    }

    async fn respond_permission(
        &self,
        target: &GuardedRuntime,
        native_key: &str,
        choice_id: &str,
    ) -> Result<NativePermissionResponseOutcome, Refusal> {
        if target.runtime_ref.provider_id != CLAUDE_PROVIDER_ID {
            return Err(Refusal::InvalidArgument);
        }
        let Some(request_id) = native_key.strip_prefix("claude:") else {
            return Err(Refusal::InvalidArgument);
        };
        let runtime = {
            let slots = self.slots.lock().await;
            match slots.get(&target.runtime_ref.target.session) {
                Some(SessionSlot::Ready(rt)) => Arc::clone(rt),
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
            .respond_permission(request_id, choice_id)
            .await
    }
}
