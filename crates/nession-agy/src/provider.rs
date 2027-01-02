//! Common Coding Agent [`Provider`] implementation for Antigravity CLI (`agy`)
//! (#5416, #5620, #5754).
//!
//! ## Ownership & control policy
//!
//! - Registers statically as `provider_id = "agy"`, `display_name = "Antigravity CLI"`
//!   with no version gate, `--help`/`--version` probe, or startup availability check.
//! - Programmatic Coding Agent `enter` (`new` / `resume`) defaults to
//!   Nession-managed interactive PTY (`managed_pty`) launching an isolated owned
//!   `agy --no-server --settings '{"altScreenMode":"never"}'` TUI inside the
//!   Session via `AgyPtyDriver` and canonical `ControlLease` arbitration
//!   without auto-trusting workspaces or skipping approvals.
//! - Explicit `control_transport = Some(NativeAcp)` launches a headless
//!   Nession-managed ACP child (`agy acp --stdio --process-per-session`) over
//!   bounded stdio JSON-RPC with stdout/stderr separation.
//! - Unsupported explicit transports refuse with `Refusal::Unsupported` and
//!   never fall back.
//! - Legacy `NESSION_AGY_CONTROL_MODE` is deprecated and ignored; it can never
//!   select a runtime launch transport.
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
    ObservationSource, ProcessPresence, Provider, ProviderDescriptor, ProviderReadiness,
    ProviderReadinessState, PtyScreenState, PtyTransport, RecoveryHint, Refusal, RefusalDetail,
    RuntimeActivity, RuntimeControlMode, RuntimeControlOperation, RuntimeControlTransport,
    RuntimeObservation, RuntimeRef, SessionRef, SubmitOutcome,
};
use nession_protocol::contracts::coding_agent::{PermissionChoice, PermissionDecisionKind};
use nession_protocol::contracts::session::v1::{SessionInputAction, SessionInputDelivery};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::sync::{oneshot, Mutex, Notify, OwnedSemaphorePermit, Semaphore};

use crate::acp_client::{
    AcpClient, AcpEventObserver, AcpHandshakeError, AcpLaunchSpec, AcpTurnEvent,
    PendingPermissionRequest, PermissionDecision,
};
use crate::binding::{resolve_binding_and_activity_with_context, AgyBindingState, AgyHookEvidence};
use crate::compat::{
    looks_like_auth_failed, looks_like_auth_required, looks_like_permission_denied,
    looks_like_workspace_trust_refused, probe_failure_diagnostics, CompatibilityReport,
    PROBE_SCOPE_SESSION_REQUIRED,
};
use crate::conversations::ParsedConversationList;
use crate::history;
use crate::process::{AgyActivityState, ObservedAgyProcess};
use crate::pty::{AgyPtyDriver, AgyPtyLaunchSpec, AgyTranscriptReadbackVerifier};
use crate::restart_state::{AgyManagedRestartRecord, AgyManagedTransport};
use crate::security::{is_full_conversation_id, sanitize_error_message};
use crate::shared_control::{SharedControlAdvertisedCapabilities, SharedControlCapabilityGate};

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
pub const AGY_PROVIDER_ID: &str =
    nession_protocol::contracts::coding_agent::CodingAgentProviderId::Agy.as_str();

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
    /// Bounded wait for a newly launched managed PTY to render a recognizable screen.
    pub pty_boot_wait: Duration,
    /// Poll interval while waiting for managed PTY boot screen settlement.
    pub pty_boot_poll_interval: Duration,
}

impl Default for AgyHandshakeTimeouts {
    fn default() -> Self {
        Self {
            enter_inline_wait: Duration::from_secs(5),
            init_timeout: Duration::from_secs(30),
            session_timeout: Duration::from_secs(30),
            total_handshake_timeout: Duration::from_secs(45),
            failure_retention: Duration::from_secs(300),
            pty_boot_wait: Duration::from_secs(3),
            pty_boot_poll_interval: Duration::from_millis(150),
        }
    }
}

/// Exact durable process/pane identity fencing an owned AGY managed PTY.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgyOwnedPtyIdentity {
    pub window_id: String,
    pub pane_id: String,
    pub pid: u32,
    pub start: (u64, u64),
}

impl AgyOwnedPtyIdentity {
    pub fn start_time_ms(&self) -> u64 {
        self.start
            .0
            .saturating_mul(1_000)
            .saturating_add(self.start.1 / 1_000_000)
    }
}

/// Spawn outcome for a Nession-managed interactive AGY PTY window.
#[derive(Debug, Clone)]
pub struct AgySpawnedPty {
    pub owned: AgyOwnedPtyIdentity,
    pub runtime_ref: RuntimeRef,
    pub hook_log_path: Option<PathBuf>,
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
    /// Variant of [`Self::launch_context`] returning structured [`RefusalDetail`] diagnostics (`#5899`).
    async fn launch_context_detailed(
        &self,
        target: &EnterTarget,
    ) -> Result<AgyLaunchContext, RefusalDetail> {
        self.launch_context(target)
            .await
            .map_err(RefusalDetail::from)
    }
    /// Bounded, non-mutating readiness probe strictly inside `session`'s tmux inherited environment (`#5899`).
    async fn probe_session_readiness(&self, _session: &SessionRef) -> Option<ProviderReadiness> {
        None
    }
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

    /// Variant of [`Self::has_competing_tui`] that excludes one exact verified
    /// owned managed PTY `(pane_id, pid, start)` inside `target_session` so an
    /// active owned PTY does not conflict with itself.
    async fn has_competing_tui_excluding(
        &self,
        target_session: &SessionRef,
        scope: &HistoryScope,
        target_conversation_id: Option<&str>,
        strict_unbound_fence: bool,
        _exclude_owned: Option<&AgyOwnedPtyIdentity>,
    ) -> Result<bool, Refusal> {
        self.has_competing_tui(
            target_session,
            scope,
            target_conversation_id,
            strict_unbound_fence,
        )
        .await
    }

    /// Spawn one Nession-owned AGY interactive PTY window inside the Session.
    async fn spawn_pty_window(
        &self,
        _ctx: &AgyLaunchContext,
        _args: Vec<String>,
    ) -> Result<AgySpawnedPty, Refusal> {
        Err(Refusal::Unsupported)
    }

    /// Variant of [`Self::spawn_pty_window`] returning structured [`RefusalDetail`] diagnostics (`#5899`).
    async fn spawn_pty_window_detailed(
        &self,
        ctx: &AgyLaunchContext,
        args: Vec<String>,
    ) -> Result<AgySpawnedPty, RefusalDetail> {
        self.spawn_pty_window(ctx, args).await.map_err(|r| {
            if r == Refusal::Unavailable {
                RefusalDetail::new(
                    Refusal::Unavailable,
                    "pty_spawn_failed",
                    true,
                    "Failed to spawn the managed AGY PTY window in the Session tmux server; verify Session health and retry (or try `control_transport = \"native_acp\"`).",
                )
                .with_message("failed to spawn managed AGY PTY window")
            } else {
                RefusalDetail::from(r)
            }
        })
    }

    /// Verify that `owned` still matches this Session's durable ownership marker
    /// and live OS process identity.
    async fn verify_pty_owner(
        &self,
        _session: &SessionRef,
        _session_instance_id: &str,
        _owned: &AgyOwnedPtyIdentity,
    ) -> Result<bool, Refusal> {
        Ok(false)
    }

    /// Safely close ONLY the verified owned PTY window while preserving the
    /// Session's shell window.
    async fn close_owned_pty_window(
        &self,
        _session: &SessionRef,
        _session_instance_id: &str,
        _owned: &AgyOwnedPtyIdentity,
    ) -> Result<bool, Refusal> {
        Err(Refusal::Unsupported)
    }

    /// Clear the Session's durable PTY ownership marker if it still names `expected_window_id`.
    async fn clear_pty_owner_marker(
        &self,
        _session: &SessionRef,
        _session_instance_id: &str,
        _expected_window_id: &str,
    ) {
    }

    /// Capture bounded pane content from the exact verified owned PTY pane.
    async fn capture_pty_pane(
        &self,
        _session: &SessionRef,
        _session_instance_id: &str,
        _owned: &AgyOwnedPtyIdentity,
        _lines: u32,
    ) -> Result<Vec<u8>, Refusal> {
        Err(Refusal::Unsupported)
    }

    /// Write validated `SessionInputAction`s to the exact owned PTY pane under
    /// canonical `ControlLease` arbitration (zero raw `tmux send-keys`).
    async fn write_pty_actions(
        &self,
        _target: &GuardedRuntime,
        _owned: &AgyOwnedPtyIdentity,
        _actions: Vec<SessionInputAction>,
        _take_control: bool,
    ) -> SessionInputDelivery {
        SessionInputDelivery::Refused
    }

    /// Deliver a validated multiline/tab-containing prompt atomically via
    /// bracketed paste + explicit submit keys to the exact owned PTY pane
    /// under canonical `ControlLease` arbitration (`#5898`).
    async fn write_pty_bracketed_paste_and_keys(
        &self,
        _target: &GuardedRuntime,
        _owned: &AgyOwnedPtyIdentity,
        _normalized_text: String,
        _submit_keys: Vec<nession_protocol::contracts::session::v1::SessionInputKey>,
        _take_control: bool,
    ) -> SessionInputDelivery {
        SessionInputDelivery::Refused
    }

    /// Verify that the owning Session shell survived after closing `owned_window_id`.
    async fn pty_shell_retained(&self, _target: &GuardedRuntime, _owned_window_id: &str) -> bool {
        false
    }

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

    /// Optional lookup of this Session incarnation's instance-fenced AGY hook
    /// history log path, used when reattaching a surviving managed PTY after
    /// an Agent restart.
    async fn session_hook_log_path(
        &self,
        _session: &SessionRef,
        _session_instance_id: &str,
    ) -> Option<PathBuf> {
        None
    }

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

struct ManagedPtyRuntime {
    session: SessionRef,
    instance_id: String,
    cwd: PathBuf,
    app_data_root: PathBuf,
    scope: HistoryScope,
    owned: AgyOwnedPtyIdentity,
    runtime_ref: RuntimeRef,
    hook_log_path: Option<PathBuf>,
    expected_resume_conv: Option<ConversationRef>,
    confirmed_conv: Mutex<Option<ConversationRef>>,
    _permit: OwnedSemaphorePermit,
}

impl ManagedPtyRuntime {
    async fn current_conv(&self) -> Option<ConversationRef> {
        self.confirmed_conv
            .lock()
            .await
            .clone()
            .or_else(|| self.expected_resume_conv.clone())
    }

    async fn claims_conversation(&self, conversation: &ConversationRef) -> bool {
        let confirmed = self.confirmed_conv.lock().await;
        confirmed.as_ref() == Some(conversation)
            || self.expected_resume_conv.as_ref() == Some(conversation)
    }
}

struct BoundAgyPtyTransport {
    host: Arc<dyn AgyHost>,
    session: SessionRef,
    instance_id: String,
    owned: AgyOwnedPtyIdentity,
}

#[async_trait]
impl PtyTransport for BoundAgyPtyTransport {
    async fn capture_screen(
        &self,
        _target: &GuardedRuntime,
        lines: u32,
    ) -> Result<Vec<u8>, Refusal> {
        self.host
            .capture_pty_pane(&self.session, &self.instance_id, &self.owned, lines)
            .await
    }

    async fn write_actions(
        &self,
        target: &GuardedRuntime,
        actions: Vec<SessionInputAction>,
        take_control: bool,
    ) -> SessionInputDelivery {
        self.host
            .write_pty_actions(target, &self.owned, actions, take_control)
            .await
    }

    async fn write_bracketed_paste_and_keys(
        &self,
        target: &GuardedRuntime,
        normalized_text: String,
        submit_keys: Vec<nession_protocol::contracts::session::v1::SessionInputKey>,
        take_control: bool,
    ) -> SessionInputDelivery {
        self.host
            .write_pty_bracketed_paste_and_keys(
                target,
                &self.owned,
                normalized_text,
                submit_keys,
                take_control,
            )
            .await
    }

    async fn shell_retained_after_exit(&self, target: &GuardedRuntime) -> bool {
        self.host
            .pty_shell_retained(target, &self.owned.window_id)
            .await
    }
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

enum SessionRuntimeSlot {
    PendingAcp(Arc<PendingAcpLaunch>),
    ReadyAcp(Arc<ManagedAcpRuntime>),
    FailedAcp(Box<FailedAcpLaunch>),
    ManagedPty(Arc<ManagedPtyRuntime>),
}

enum HandshakeFailure {
    Cancelled,
    InstanceChanged,
    TimedOut,
    Refusal(Refusal),
    Detailed(RefusalDetail),
}

impl HandshakeFailure {
    fn to_refusal_detail(&self) -> RefusalDetail {
        match self {
            Self::Cancelled => RefusalDetail::new(
                Refusal::Conflict,
                "acp_handshake_failed",
                true,
                "The ACP handshake was cancelled before completion; re-read `nession_coding_agent_status` before retrying.",
            )
            .with_message("ACP handshake cancelled"),
            Self::InstanceChanged => RefusalDetail::new(
                Refusal::Conflict,
                "acp_handshake_failed",
                true,
                "The target Session incarnation changed during ACP handshake; re-read Session list and status before retrying.",
            )
            .with_message("Session incarnation changed during ACP handshake"),
            Self::TimedOut => AcpHandshakeError::TimedOut.into_refusal_detail(),
            Self::Refusal(r) => RefusalDetail::from(*r),
            Self::Detailed(d) => d.clone(),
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
            Self::Detailed(d) => match d.reason.as_str() {
                "acp_handshake_timeout" => "acp_handshake_timeout",
                "auth_required" | "auth_failed" => "acp_auth_failed",
                "acp_subcommand_unsupported" | "version_unsupported" => "acp_unsupported",
                "acp_conversation_not_found" => "acp_conversation_not_found",
                "permission_denied" => "permission_denied",
                "workspace_trust_refused" => "workspace_trust_refused",
                "acp_handshake_failed" => "acp_provider_unavailable",
                _ => "acp_handshake_failed",
            },
            Self::Cancelled | Self::InstanceChanged | Self::Refusal(_) => "acp_handshake_failed",
        }
    }
}

/// Common Coding Agent [`Provider`] for Antigravity CLI (`agy`).
pub struct AgyProvider {
    host: Arc<dyn AgyHost>,
    slots: Arc<Mutex<HashMap<String, SessionRuntimeSlot>>>,
    capacity: Arc<Semaphore>,
    history_capacity: Arc<Semaphore>,
    admission_lock: Mutex<()>,
    timeouts: AgyHandshakeTimeouts,
}

impl Drop for AgyProvider {
    fn drop(&mut self) {
        if let Ok(guard) = self.slots.try_lock() {
            for slot in guard.values() {
                if let SessionRuntimeSlot::PendingAcp(pending) = slot {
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
            SessionRuntimeSlot::ReadyAcp(rt) => rt.client.is_alive(),
            SessionRuntimeSlot::PendingAcp(p) => !p.is_cancelled(),
            SessionRuntimeSlot::FailedAcp(f) => {
                now.saturating_duration_since(f.failed_at) < retention
            }
            SessionRuntimeSlot::ManagedPty(_) => true,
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

    fn build_pty_driver(
        &self,
        rt: &ManagedPtyRuntime,
        include_readback: bool,
    ) -> Result<AgyPtyDriver, Refusal> {
        let transport = Arc::new(BoundAgyPtyTransport {
            host: Arc::clone(&self.host),
            session: rt.session.clone(),
            instance_id: rt.instance_id.clone(),
            owned: rt.owned.clone(),
        });
        let readback = include_readback.then(|| {
            Arc::new(
                AgyTranscriptReadbackVerifier::new(
                    rt.app_data_root.clone(),
                    rt.hook_log_path.clone(),
                )
                .with_scope(rt.scope.clone())
                .with_owned_process(rt.owned.pid, Some(rt.owned.start_time_ms())),
            )
        });
        AgyPtyDriver::new(transport, readback, RuntimeControlTransport::ManagedPty)
    }

    fn slot_claims_conversation_sync(
        slot: &SessionRuntimeSlot,
        conversation: &ConversationRef,
    ) -> bool {
        match slot {
            SessionRuntimeSlot::ReadyAcp(rt) => {
                rt.client.is_alive() && rt.conversation_ref == *conversation
            }
            SessionRuntimeSlot::PendingAcp(p) => {
                !p.is_cancelled()
                    && matches!(
                        &p.mode,
                        EnterMode::Resume { conversation_ref } if conversation_ref == conversation
                    )
            }
            SessionRuntimeSlot::ManagedPty(rt) => {
                rt.expected_resume_conv.as_ref() == Some(conversation)
                    || rt
                        .confirmed_conv
                        .try_lock()
                        .ok()
                        .is_some_and(|c| c.as_ref() == Some(conversation))
            }
            SessionRuntimeSlot::FailedAcp(_) => false,
        }
    }

    async fn has_other_runtime_claiming_conversation(
        &self,
        conversation: &ConversationRef,
        exclude_session: Option<&str>,
    ) -> bool {
        let pty_candidates: Vec<Arc<ManagedPtyRuntime>> = {
            let guard = self.slots.lock().await;
            let mut ptys = Vec::new();
            for (sess, slot) in guard.iter() {
                if exclude_session == Some(sess.as_str()) {
                    continue;
                }
                match slot {
                    SessionRuntimeSlot::ManagedPty(rt) => ptys.push(Arc::clone(rt)),
                    other => {
                        if Self::slot_claims_conversation_sync(other, conversation) {
                            return true;
                        }
                    }
                }
            }
            ptys
        };
        for rt in pty_candidates {
            if rt.claims_conversation(conversation).await {
                return true;
            }
        }
        false
    }

    fn map_hook_activity(activity: AgyActivityState) -> RuntimeActivity {
        match activity {
            AgyActivityState::Busy => RuntimeActivity::Busy,
            AgyActivityState::Idle => RuntimeActivity::Idle,
            AgyActivityState::Waiting => RuntimeActivity::Waiting,
            AgyActivityState::Unknown => RuntimeActivity::Unknown,
        }
    }

    /// Evaluate and gate a request for real-time bidirectional shared control
    /// (#5862 SC-01). Consumes the canonical [`SharedControlCapabilityGate`]
    /// and fails closed with [`Refusal::Unsupported`] without falling back to
    /// `managed_pty`, `native_acp`, or raw PTY `send-keys`.
    pub fn request_shared_bidirectional_control(
        &self,
        report: &CompatibilityReport,
        advertised: &SharedControlAdvertisedCapabilities,
    ) -> Result<(), Refusal> {
        SharedControlCapabilityGate::evaluate_report(report, advertised).into_result()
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
                Some(SessionRuntimeSlot::ReadyAcp(rt))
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
                Some(SessionRuntimeSlot::ReadyAcp(rt)) => Arc::clone(rt),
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
        let (acp_cwd, pty_candidates) = {
            let guard = self.slots.lock().await;
            let mut ptys = Vec::new();
            let mut found = None;
            for slot in guard.values() {
                match slot {
                    SessionRuntimeSlot::ReadyAcp(rt)
                        if rt.client.is_alive() && rt.conversation_ref == *conversation =>
                    {
                        found = Some(rt.context.cwd.clone());
                        break;
                    }
                    SessionRuntimeSlot::ManagedPty(rt) => ptys.push(Arc::clone(rt)),
                    _ => {}
                }
            }
            (found, ptys)
        };
        if acp_cwd.is_some() {
            return acp_cwd;
        }
        for rt in pty_candidates {
            if rt.claims_conversation(conversation).await {
                return Some(rt.cwd.clone());
            }
        }
        None
    }
}

async fn run_pending_handshake(
    host: Arc<dyn AgyHost>,
    slots: Arc<Mutex<HashMap<String, SessionRuntimeSlot>>>,
    pending: Arc<PendingAcpLaunch>,
    permit: OwnedSemaphorePermit,
    timeouts: AgyHandshakeTimeouts,
    outcome_tx: oneshot::Sender<Result<EnterOutcome, RefusalDetail>>,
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
                    AcpHandshakeError::Detailed(d) => HandshakeFailure::Detailed(d),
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
                        AcpHandshakeError::Detailed(d) => HandshakeFailure::Detailed(d),
                    })?,
                EnterMode::New => pending
                    .client
                    .session_new_with_timeout(&pending.context.cwd, timeouts.session_timeout)
                    .await
                    .map_err(|e| match e {
                        AcpHandshakeError::TimedOut => HandshakeFailure::TimedOut,
                        AcpHandshakeError::Refusal(r) => HandshakeFailure::Refusal(r),
                        AcpHandshakeError::Detailed(d) => HandshakeFailure::Detailed(d),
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
                    Some(SessionRuntimeSlot::PendingAcp(active))
                        if active.runtime_ref == pending.runtime_ref && !active.is_cancelled()
                );
                let conversation_claimed_elsewhere = guard.iter().any(|(sess, slot)| {
                    sess != &session_key
                        && AgyProvider::slot_claims_conversation_sync(slot, &conversation_ref)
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
                    guard.insert(session_key.clone(), SessionRuntimeSlot::ReadyAcp(rt));
                    Ok((
                        EnterOutcome::Entered {
                            runtime_ref: Box::new(pending.runtime_ref.clone()),
                            conversation_ref: Some(conversation_ref.clone()),
                        },
                        AgyManagedRestartRecord {
                            session: pending.context.session.clone(),
                            session_instance_id: pending.context.instance_id.clone(),
                            runtime_instance_id: pending.runtime_ref.runtime_instance_id.clone(),
                            transport: AgyManagedTransport::NativeAcp,
                            conversation_ref: Some(conversation_ref),
                            scope: Some(pending.context.scope.clone()),
                            window_id: None,
                            pane_id: None,
                            pid: None,
                            process_start: None,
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
                        .as_ref()
                        .map(|c| c.provider_conversation_id.clone())
                        .unwrap_or_default();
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
                    let _ = outcome_tx.send(Err(failure.to_refusal_detail()));
                }
            }
        }
        Err(failure) => {
            pending.client.abort_and_reap().await;
            drop(permit);
            // Refine generic handshake failures using a bounded failure-path probe
            // strictly inside the Session's env (never called on the happy path).
            let refined_failure = match &failure {
                HandshakeFailure::Detailed(d) if d.reason == "acp_handshake_failed" => {
                    if let Some(diag) = probe_failure_diagnostics(
                        &pending.context.binary,
                        &pending.context.env,
                        &pending.context.cwd,
                        true,
                        Duration::from_secs(2),
                    )
                    .await
                    {
                        HandshakeFailure::Detailed(diag)
                    } else {
                        failure
                    }
                }
                _ => failure,
            };
            record_or_clear_failed_slot(&slots, &session_key, &pending, &refined_failure).await;
            let _ = outcome_tx.send(Err(refined_failure.to_refusal_detail()));
        }
    }
}

async fn record_or_clear_failed_slot(
    slots: &Arc<Mutex<HashMap<String, SessionRuntimeSlot>>>,
    session_key: &str,
    pending: &PendingAcpLaunch,
    failure: &HandshakeFailure,
) {
    let mut guard = slots.lock().await;
    let still_owns_slot = matches!(
        guard.get(session_key),
        Some(SessionRuntimeSlot::PendingAcp(active)) if active.runtime_ref == pending.runtime_ref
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
            SessionRuntimeSlot::FailedAcp(Box::new(FailedAcpLaunch {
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

impl AgyProvider {
    async fn enter_managed_pty(
        &self,
        target: &EnterTarget,
        ctx: AgyLaunchContext,
        resume_conv: Option<ConversationRef>,
    ) -> Result<EnterOutcome, RefusalDetail> {
        let session_key = target.session.session.clone();

        let rt = {
            let _admission = self.admission_lock.lock().await;

            // Never silently switch an in-flight runtime or replace a live slot.
            let stale_client = {
                let mut guard = self.slots.lock().await;
                match guard.get(&session_key) {
                    Some(SessionRuntimeSlot::PendingAcp(existing)) => {
                        if existing.context.instance_id == ctx.instance_id
                            && !existing.is_cancelled()
                        {
                            return Err(Refusal::Conflict.into());
                        }
                        if let Some(SessionRuntimeSlot::PendingAcp(stale)) =
                            guard.remove(&session_key)
                        {
                            stale.cancel();
                            Some(stale.client.clone())
                        } else {
                            None
                        }
                    }
                    Some(SessionRuntimeSlot::ReadyAcp(rt)) => {
                        if rt.context.instance_id == ctx.instance_id && rt.client.is_alive() {
                            return Err(Refusal::Conflict.into());
                        }
                        if let Some(SessionRuntimeSlot::ReadyAcp(stale)) =
                            guard.remove(&session_key)
                        {
                            Some(stale.client.clone())
                        } else {
                            None
                        }
                    }
                    Some(SessionRuntimeSlot::ManagedPty(existing)) => {
                        if existing.instance_id == ctx.instance_id {
                            return Err(Refusal::Conflict.into());
                        }
                        guard.remove(&session_key);
                        None
                    }
                    Some(SessionRuntimeSlot::FailedAcp(_)) => {
                        guard.remove(&session_key);
                        None
                    }
                    None => None,
                }
            };
            if let Some(client) = stale_client {
                client.abort_and_reap().await;
            }

            let (target_conv_id, strict_unbound_fence) = match &resume_conv {
                Some(conv) => (Some(conv.provider_conversation_id.as_str()), true),
                None => (None, false),
            };
            if self
                .host
                .has_competing_tui_excluding(
                    &ctx.session,
                    &ctx.scope,
                    target_conv_id,
                    strict_unbound_fence,
                    None,
                )
                .await?
            {
                return Err(Refusal::Conflict.into());
            }
            if let Some(conv) = &resume_conv {
                if self
                    .has_other_runtime_claiming_conversation(conv, None)
                    .await
                {
                    return Err(Refusal::Conflict.into());
                }
            }

            let permit = self.acquire_runtime_permit().await?;
            let args = AgyPtyLaunchSpec::build_args(
                &ctx.cwd,
                resume_conv
                    .as_ref()
                    .map(|c| c.provider_conversation_id.as_str()),
            )?;
            let spawned = self.host.spawn_pty_window_detailed(&ctx, args).await?;

            let rt = Arc::new(ManagedPtyRuntime {
                session: ctx.session.clone(),
                instance_id: ctx.instance_id.clone(),
                cwd: ctx.cwd.clone(),
                app_data_root: ctx.app_data_root.clone(),
                scope: ctx.scope.clone(),
                owned: spawned.owned.clone(),
                runtime_ref: spawned.runtime_ref.clone(),
                hook_log_path: spawned.hook_log_path.clone(),
                expected_resume_conv: resume_conv.clone(),
                confirmed_conv: Mutex::new(None),
                _permit: permit,
            });

            self.host
                .save_restart_record(&AgyManagedRestartRecord {
                    session: rt.session.clone(),
                    session_instance_id: rt.instance_id.clone(),
                    runtime_instance_id: rt.runtime_ref.runtime_instance_id.clone(),
                    transport: AgyManagedTransport::ManagedPty,
                    conversation_ref: resume_conv.clone(),
                    scope: Some(rt.scope.clone()),
                    window_id: Some(rt.owned.window_id.clone()),
                    pane_id: Some(rt.owned.pane_id.clone()),
                    pid: Some(rt.owned.pid),
                    process_start: Some(rt.owned.start),
                    last_known_turn_ref: None,
                    recorded_at_ms: history::now_epoch_ms(),
                })
                .await;

            self.slots.lock().await.insert(
                session_key.clone(),
                SessionRuntimeSlot::ManagedPty(Arc::clone(&rt)),
            );
            rt
        };

        // Bounded boot settle loop: never auto-trust, never claim verified prematurely.
        let driver = self.build_pty_driver(&rt, false)?;
        let dummy_target = GuardedRuntime {
            runtime_ref: rt.runtime_ref.clone(),
            expected_conversation_ref: resume_conv.clone(),
        };
        let deadline = Instant::now() + self.timeouts.pty_boot_wait;
        loop {
            let observed = self.host.discover(&rt.session).await?;
            let alive = observed.processes.iter().any(|p| {
                p.pane_id == rt.owned.pane_id
                    && p.process.pid == rt.owned.pid
                    && p.start == rt.owned.start
            });
            if !alive && Instant::now() >= deadline {
                let captured = self
                    .host
                    .capture_pty_pane(&rt.session, &rt.instance_id, &rt.owned, 40)
                    .await
                    .ok();
                let mut guard = self.slots.lock().await;
                if matches!(
                    guard.get(&session_key),
                    Some(SessionRuntimeSlot::ManagedPty(cur))
                        if cur.runtime_ref == rt.runtime_ref
                ) {
                    guard.remove(&session_key);
                }
                drop(guard);
                let _ = self
                    .host
                    .close_owned_pty_window(&rt.session, &rt.instance_id, &rt.owned)
                    .await;
                self.host
                    .clear_restart_record(&rt.session, &rt.instance_id)
                    .await;
                if let Some(bytes) = captured {
                    let sanitized = sanitize_error_message(&String::from_utf8_lossy(&bytes));
                    let lower = sanitized.to_ascii_lowercase();
                    if looks_like_auth_required(&lower) {
                        return Err(RefusalDetail::new(
                            Refusal::Forbidden,
                            "auth_required",
                            false,
                            "AGY is not signed in for this Session environment; run `agy login` natively (or activate a managed account) before calling enter.",
                        )
                        .with_message(sanitized));
                    }
                    if looks_like_auth_failed(&lower) {
                        return Err(RefusalDetail::new(
                            Refusal::Forbidden,
                            "auth_failed",
                            false,
                            "AGY authentication failed or expired; refresh native sign-in via `agy login` before retrying enter.",
                        )
                        .with_message(sanitized));
                    }
                    if looks_like_workspace_trust_refused(&lower) {
                        return Err(RefusalDetail::new(
                            Refusal::Forbidden,
                            "workspace_trust_refused",
                            false,
                            "AGY refused the Session working directory due to workspace trust; review and explicitly trust the workspace before retrying enter.",
                        )
                        .with_message(sanitized));
                    }
                    if looks_like_permission_denied(&lower) {
                        return Err(RefusalDetail::new(
                            Refusal::Forbidden,
                            "permission_denied",
                            false,
                            "Permission was denied launching AGY in this Session; verify executable mode, OS user ownership, and directory permissions.",
                        )
                        .with_message(sanitized));
                    }
                }
                if let Some(diag) = probe_failure_diagnostics(
                    &ctx.binary,
                    &ctx.env,
                    &ctx.cwd,
                    false,
                    Duration::from_secs(2),
                )
                .await
                {
                    return Err(diag);
                }
                return Err(RefusalDetail::new(
                    Refusal::Unavailable,
                    "boot_timeout",
                    true,
                    "Managed AGY PTY exited or failed to boot within the startup deadline; inspect `nession_coding_agent_status` readiness diagnostics and retry (or try `control_transport = \"native_acp\"`).",
                )
                .with_message("managed AGY PTY failed to boot within deadline"));
            }

            if alive {
                let raw_procs: Vec<ObservedAgyProcess> = observed
                    .processes
                    .iter()
                    .filter(|p| {
                        p.pane_id == rt.owned.pane_id
                            && p.process.pid == rt.owned.pid
                            && p.start == rt.owned.start
                    })
                    .map(|p| p.process.clone())
                    .collect();
                let descendants_opt = (!observed.process_descendants.is_empty())
                    .then_some(&observed.process_descendants);
                let (binding_state, _) = resolve_binding_and_activity_with_context(
                    &observed.session_instance_id,
                    &raw_procs,
                    &observed.hook_events,
                    observed.authorized_app_data_root.as_deref(),
                    observed.shared_server_pid,
                    descendants_opt,
                );
                if let AgyBindingState::Bound { binding } = &binding_state {
                    let bound_conv = ConversationRef {
                        scope: rt.scope.clone(),
                        provider_conversation_id: binding.conversation_id.clone(),
                    };
                    *rt.confirmed_conv.lock().await = Some(bound_conv.clone());
                    self.host
                        .save_restart_record(&AgyManagedRestartRecord {
                            session: rt.session.clone(),
                            session_instance_id: rt.instance_id.clone(),
                            runtime_instance_id: rt.runtime_ref.runtime_instance_id.clone(),
                            transport: AgyManagedTransport::ManagedPty,
                            conversation_ref: Some(bound_conv.clone()),
                            scope: Some(rt.scope.clone()),
                            window_id: Some(rt.owned.window_id.clone()),
                            pane_id: Some(rt.owned.pane_id.clone()),
                            pid: Some(rt.owned.pid),
                            process_start: Some(rt.owned.start),
                            last_known_turn_ref: None,
                            recorded_at_ms: history::now_epoch_ms(),
                        })
                        .await;
                    if let Some(expected) = resume_conv.as_ref() {
                        if expected == &bound_conv {
                            self.host.on_lifecycle_event(
                                &rt.session,
                                &rt.instance_id,
                                AgyLifecycleEvent::BindingRestored {
                                    conversation_id: bound_conv.provider_conversation_id.clone(),
                                    reason: "managed_pty_resume_verified",
                                },
                            );
                            return Ok(EnterOutcome::Entered {
                                runtime_ref: Box::new(rt.runtime_ref.clone()),
                                conversation_ref: Some(bound_conv),
                            });
                        }
                    } else {
                        return Ok(EnterOutcome::Entered {
                            runtime_ref: Box::new(rt.runtime_ref.clone()),
                            conversation_ref: Some(bound_conv),
                        });
                    }
                }

                let screen = driver.observe_screen(&dummy_target).await.ok();
                match screen {
                    Some(PtyScreenState::Ready) | Some(PtyScreenState::Waiting { .. }) => {
                        if resume_conv.is_none() {
                            return Ok(EnterOutcome::Entered {
                                runtime_ref: Box::new(rt.runtime_ref.clone()),
                                conversation_ref: None,
                            });
                        }
                        if matches!(screen, Some(PtyScreenState::Waiting { .. })) {
                            return Ok(EnterOutcome::Pending);
                        }
                    }
                    _ => {}
                }
            }

            if Instant::now() >= deadline {
                return Ok(EnterOutcome::Pending);
            }
            tokio::time::sleep(self.timeouts.pty_boot_poll_interval).await;
        }
    }

    async fn verify_managed_pty_live(
        &self,
        rt: &ManagedPtyRuntime,
    ) -> Result<(AgyObservedSession, AgyObservedProcess), Refusal> {
        let observed = self.host.discover(&rt.session).await?;
        if observed.session_instance_id != rt.instance_id {
            return Err(Refusal::Conflict);
        }
        let proc_entry = observed
            .processes
            .iter()
            .find(|p| {
                p.pane_id == rt.owned.pane_id
                    && p.process.pid == rt.owned.pid
                    && p.start == rt.owned.start
            })
            .cloned()
            .ok_or(Refusal::Unavailable)?;
        Ok((observed, proc_entry))
    }

    async fn try_reattach_managed_pty(
        &self,
        session: &SessionRef,
        observed: &AgyObservedSession,
        record: &AgyManagedRestartRecord,
    ) -> Option<Arc<ManagedPtyRuntime>> {
        if record.transport != AgyManagedTransport::ManagedPty {
            return None;
        }
        let (window_id, pane_id, pid, start) = (
            record.window_id.clone()?,
            record.pane_id.clone()?,
            record.pid?,
            record.process_start?,
        );
        let rec_scope = record.scope.clone()?;
        if observed.scope.as_ref() != Some(&rec_scope) {
            return None;
        }
        let app_data_root = observed.authorized_app_data_root.clone()?;
        let proc_entry = observed
            .processes
            .iter()
            .find(|p| p.pane_id == pane_id && p.process.pid == pid && p.start == start)?;
        let owned = AgyOwnedPtyIdentity {
            window_id,
            pane_id,
            pid,
            start,
        };
        if !self
            .host
            .verify_pty_owner(session, &observed.session_instance_id, &owned)
            .await
            .ok()
            .unwrap_or(false)
        {
            return None;
        }
        let hook_log_path = self
            .host
            .session_hook_log_path(session, &observed.session_instance_id)
            .await;
        let permit = self.acquire_runtime_permit().await.ok()?;
        let rt = Arc::new(ManagedPtyRuntime {
            session: session.clone(),
            instance_id: observed.session_instance_id.clone(),
            cwd: PathBuf::from("/"),
            app_data_root,
            scope: rec_scope,
            owned,
            runtime_ref: proc_entry.runtime_ref.clone(),
            hook_log_path,
            expected_resume_conv: record.conversation_ref.clone(),
            confirmed_conv: Mutex::new(record.conversation_ref.clone()),
            _permit: permit,
        });
        let mut guard = self.slots.lock().await;
        if !guard.contains_key(&session.session) {
            guard.insert(
                session.session.clone(),
                SessionRuntimeSlot::ManagedPty(Arc::clone(&rt)),
            );
            Some(rt)
        } else {
            None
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
        let now_instant = Instant::now();
        let retention = self.timeouts.failure_retention;

        enum ObservedSlot {
            None,
            ReadyAcp(Arc<ManagedAcpRuntime>),
            PendingAcp(Arc<PendingAcpLaunch>),
            FailedAcp(Box<FailedAcpLaunch>),
            ManagedPty(Arc<ManagedPtyRuntime>),
        }

        let (slot_obs, stale_client_to_reap) = {
            let mut guard = self.slots.lock().await;
            match guard.get(&session.session) {
                None => (ObservedSlot::None, None),
                Some(SessionRuntimeSlot::ReadyAcp(rt)) => {
                    if rt.context.session == *session
                        && rt.context.instance_id == observed.session_instance_id
                        && rt.client.is_alive()
                    {
                        (ObservedSlot::ReadyAcp(Arc::clone(rt)), None)
                    } else {
                        let client = match guard.remove(&session.session) {
                            Some(SessionRuntimeSlot::ReadyAcp(stale)) => Some(stale.client.clone()),
                            _ => None,
                        };
                        (ObservedSlot::None, client)
                    }
                }
                Some(SessionRuntimeSlot::PendingAcp(pending)) => {
                    if pending.context.session == *session
                        && pending.context.instance_id == observed.session_instance_id
                        && !pending.is_cancelled()
                    {
                        (ObservedSlot::PendingAcp(Arc::clone(pending)), None)
                    } else {
                        let client = match guard.remove(&session.session) {
                            Some(SessionRuntimeSlot::PendingAcp(stale)) => {
                                stale.cancel();
                                Some(stale.client.clone())
                            }
                            _ => None,
                        };
                        (ObservedSlot::None, client)
                    }
                }
                Some(SessionRuntimeSlot::FailedAcp(failed)) => {
                    if failed.session == *session
                        && failed.instance_id == observed.session_instance_id
                        && now_instant.saturating_duration_since(failed.failed_at) < retention
                    {
                        (ObservedSlot::FailedAcp(failed.clone()), None)
                    } else {
                        guard.remove(&session.session);
                        (ObservedSlot::None, None)
                    }
                }
                Some(SessionRuntimeSlot::ManagedPty(rt)) => {
                    if rt.session == *session && rt.instance_id == observed.session_instance_id {
                        (ObservedSlot::ManagedPty(Arc::clone(rt)), None)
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
        let mut owned_pty_identity: Option<AgyOwnedPtyIdentity> = None;
        let now = Utc::now();

        // 1. Live managed ACP runtime, managed PTY runtime, in-flight pending
        //    handshake, or restart recovery / reattach.
        let effective_slot = match slot_obs {
            ObservedSlot::None => {
                if let Some(record) = self
                    .host
                    .load_restart_record(session, &observed.session_instance_id)
                    .await
                {
                    if record.transport == AgyManagedTransport::ManagedPty {
                        if let Some(reattached) = self
                            .try_reattach_managed_pty(session, &observed, &record)
                            .await
                        {
                            ObservedSlot::ManagedPty(reattached)
                        } else {
                            ObservedSlot::None
                        }
                    } else {
                        ObservedSlot::None
                    }
                } else {
                    ObservedSlot::None
                }
            }
            other => other,
        };

        match effective_slot {
            ObservedSlot::ReadyAcp(rt) => {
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
            ObservedSlot::ManagedPty(rt) => {
                let matching_proc = observed.processes.iter().find(|p| {
                    p.pane_id == rt.owned.pane_id
                        && p.process.pid == rt.owned.pid
                        && p.start == rt.owned.start
                });
                if let Some(proc_entry) = matching_proc {
                    owned_pty_identity = Some(rt.owned.clone());
                    let descendants_opt = (!observed.process_descendants.is_empty())
                        .then_some(&observed.process_descendants);
                    let (binding_state, hook_activity) = resolve_binding_and_activity_with_context(
                        &observed.session_instance_id,
                        std::slice::from_ref(&proc_entry.process),
                        &observed.hook_events,
                        observed.authorized_app_data_root.as_deref(),
                        observed.shared_server_pid,
                        descendants_opt,
                    );
                    let (binding, binding_reason, hook_act) = match &binding_state {
                        AgyBindingState::Bound { binding } => match &observed.scope {
                            Some(scope) => {
                                let conv = ConversationRef {
                                    scope: scope.clone(),
                                    provider_conversation_id: binding.conversation_id.clone(),
                                };
                                *rt.confirmed_conv.lock().await = Some(conv.clone());
                                (
                                    Binding::Verified {
                                        conversation_ref: conv,
                                    },
                                    None,
                                    Self::map_hook_activity(hook_activity),
                                )
                            }
                            None => (
                                Binding::Unbound,
                                Some("storage_scope_unavailable".to_string()),
                                RuntimeActivity::Unknown,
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
                            (Binding::Unbound, Some(diagnosed), RuntimeActivity::Unknown)
                        }
                        AgyBindingState::Stale { reason } => (
                            Binding::Stale,
                            Some(reason.clone()),
                            RuntimeActivity::Unknown,
                        ),
                        AgyBindingState::Ambiguous { reason, .. } => (
                            Binding::Ambiguous,
                            Some(reason.clone()),
                            RuntimeActivity::Unknown,
                        ),
                        AgyBindingState::Unsupported { reason } => (
                            Binding::Unsupported,
                            Some(reason.clone()),
                            RuntimeActivity::Unknown,
                        ),
                    };

                    let last_verified = rt.current_conv().await;
                    let dummy_target = GuardedRuntime {
                        runtime_ref: rt.runtime_ref.clone(),
                        expected_conversation_ref: match &binding {
                            Binding::Verified { conversation_ref } => {
                                Some(conversation_ref.clone())
                            }
                            _ => None,
                        },
                    };
                    let screen = self.build_pty_driver(&rt, false).ok();
                    let screen_state = match screen {
                        Some(driver) => driver
                            .observe_screen(&dummy_target)
                            .await
                            .unwrap_or(PtyScreenState::NotRecognized),
                        None => PtyScreenState::NotRecognized,
                    };
                    let (activity, waiting_reason, recovery_hint) = match screen_state {
                        PtyScreenState::Waiting {
                            reason,
                            recovery_hint,
                        } => (RuntimeActivity::Waiting, Some(reason), recovery_hint),
                        PtyScreenState::Dirty { .. } => (
                            RuntimeActivity::Waiting,
                            Some("dirty_composer".to_string()),
                            RecoveryHint::None,
                        ),
                        PtyScreenState::Busy => (RuntimeActivity::Busy, None, RecoveryHint::None),
                        PtyScreenState::NotRecognized => {
                            (RuntimeActivity::Unknown, None, RecoveryHint::None)
                        }
                        PtyScreenState::Ready => {
                            if hook_act == RuntimeActivity::Busy {
                                (RuntimeActivity::Busy, None, RecoveryHint::None)
                            } else {
                                (RuntimeActivity::Idle, None, RecoveryHint::None)
                            }
                        }
                    };

                    observations.push(RuntimeObservation {
                        runtime_ref: rt.runtime_ref.clone(),
                        process: ProcessPresence::Running,
                        activity,
                        waiting_reason,
                        native_turn_ref: None,
                        binding,
                        observed_at: now,
                        source: ObservationSource::Provider,
                        freshness: Freshness::Current,
                        control_mode: Some(RuntimeControlMode::NativeManaged),
                        recovery_hint: Some(recovery_hint),
                        control_transport: Some(RuntimeControlTransport::ManagedPty),
                        delivery_guarantee: Some(DeliveryGuarantee::HookAndTranscriptReadback),
                        binding_reason,
                        last_verified_conversation_ref: last_verified,
                    });
                } else {
                    // Owned managed PTY exited or disappeared; release slot and marker.
                    let mut guard = self.slots.lock().await;
                    if matches!(
                        guard.get(&session.session),
                        Some(SessionRuntimeSlot::ManagedPty(cur))
                            if cur.runtime_ref == rt.runtime_ref
                    ) {
                        guard.remove(&session.session);
                    }
                    drop(guard);
                    self.host
                        .clear_pty_owner_marker(session, &rt.instance_id, &rt.owned.window_id)
                        .await;
                    self.host
                        .clear_restart_record(session, &rt.instance_id)
                        .await;
                }
            }
            ObservedSlot::PendingAcp(pending) => {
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
            ObservedSlot::FailedAcp(failed) => {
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
                // After an Agent restart, stdio-bound ACP children cannot survive,
                // and dead managed PTY records with a confirmed conversation surface
                // honest orphaned metadata so callers can explicitly invoke enter(resume).
                if observed.processes.is_empty() {
                    if let Some(record) = self
                        .host
                        .load_restart_record(session, &observed.session_instance_id)
                        .await
                    {
                        if let Some(conv_ref) = record.conversation_ref {
                            let last_verified = conv_ref.clone();
                            let binding =
                                match (&observed.scope, &observed.authorized_app_data_root) {
                                    (Some(scope), Some(root))
                                        if *scope == conv_ref.scope
                                            && history::conversation_exists_in_root(
                                                root,
                                                &conv_ref.provider_conversation_id,
                                            )
                                            .unwrap_or(false) =>
                                    {
                                        Binding::Verified {
                                            conversation_ref: conv_ref,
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
        }

        // 2. Remaining unowned/manual native `agy` TUI processes discovered in Session Panes.
        let unowned_processes: Vec<&AgyObservedProcess> = observed
            .processes
            .iter()
            .filter(|p| {
                !owned_pty_identity.as_ref().is_some_and(|owned| {
                    p.pane_id == owned.pane_id
                        && p.process.pid == owned.pid
                        && p.start == owned.start
                })
            })
            .collect();
        if !unowned_processes.is_empty() {
            let raw_procs: Vec<ObservedAgyProcess> = unowned_processes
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

            for proc_entry in &unowned_processes {
                let (binding, activity, binding_reason) = if unowned_processes.len() == 1 {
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

    async fn probe_readiness(&self, session: Option<&SessionRef>) -> Option<ProviderReadiness> {
        match session {
            None => Some(ProviderReadiness {
                state: ProviderReadinessState::Unobservable,
                probe_scope: PROBE_SCOPE_SESSION_REQUIRED.to_string(),
                version: None,
                reason: Some("session_required_for_probe".to_string()),
                retryable: Some(false),
                remediation: Some(
                    "Pass `session` to `nession_coding_agent_list_providers` (or call `nession_coding_agent_status`) to probe AGY strictly inside that Session's tmux inherited environment. Nession never falls back to Agent daemon PATH/HOME."
                        .to_string(),
                ),
                capabilities: None,
                limitations: vec![
                    "readiness cannot be probed without a target Session tmux environment (#4873)"
                        .to_string(),
                ],
            }),
            Some(target) => self.host.probe_session_readiness(target).await,
        }
    }

    async fn enter(&self, target: &EnterTarget) -> Result<EnterOutcome, Refusal> {
        self.enter_detailed(target)
            .await
            .map_err(|detail| detail.refusal)
    }

    async fn enter_detailed(&self, target: &EnterTarget) -> Result<EnterOutcome, RefusalDetail> {
        if target.provider_id != AGY_PROVIDER_ID {
            return Err(Refusal::InvalidArgument.into());
        }

        let requested_transport = target
            .control_transport
            .unwrap_or(RuntimeControlTransport::ManagedPty);
        if !matches!(
            requested_transport,
            RuntimeControlTransport::ManagedPty | RuntimeControlTransport::NativeAcp
        ) {
            return Err(RefusalDetail::new(
                Refusal::Unsupported,
                "unsupported_transport",
                false,
                "Supported AGY `control_transport` values are `managed_pty` (default) and `native_acp`.",
            ));
        }

        let ctx = self.host.launch_context_detailed(target).await?;

        // Validate Resume target strictly before launching anything.
        let resume_conv = match &target.mode {
            EnterMode::New => None,
            EnterMode::Resume { conversation_ref } => {
                if conversation_ref.scope != ctx.scope {
                    return Err(Refusal::Forbidden.into());
                }
                if !is_full_conversation_id(&conversation_ref.provider_conversation_id) {
                    return Err(Refusal::InvalidArgument.into());
                }
                let exists = history::conversation_exists_in_root(
                    &ctx.app_data_root,
                    &conversation_ref.provider_conversation_id,
                )?;
                if !exists {
                    return Err(Refusal::NotFound.into());
                }
                Some(conversation_ref.clone())
            }
        };

        // Prevent launching a second runtime into a Session that already has
        // an observed live AGY process or managed runtime.
        let observed = self.host.discover(&ctx.session).await?;
        if !observed.inventory_complete {
            return Err(RefusalDetail::new(
                Refusal::Unavailable,
                "session_env_unobservable",
                true,
                "OS process inventory for this Session is incomplete; verify host health and retry enter.",
            ));
        }
        if observed.session_instance_id != ctx.instance_id {
            return Err(Refusal::Conflict.into());
        }
        if !observed.processes.is_empty() {
            return Err(Refusal::Conflict.into());
        }

        if requested_transport == RuntimeControlTransport::ManagedPty {
            return self.enter_managed_pty(target, ctx, resume_conv).await;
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
                    Some(SessionRuntimeSlot::PendingAcp(existing)) => {
                        if existing.context.instance_id == ctx.instance_id
                            && !existing.is_cancelled()
                        {
                            if existing.mode == target.mode && existing.context.scope == ctx.scope {
                                existing.handed_off_pending.store(true, Ordering::SeqCst);
                                return Ok(EnterOutcome::Pending);
                            }
                            return Err(Refusal::Conflict.into());
                        }
                        if let Some(SessionRuntimeSlot::PendingAcp(stale)) =
                            guard.remove(&session_key)
                        {
                            stale.cancel();
                            Some(stale.client.clone())
                        } else {
                            None
                        }
                    }
                    Some(SessionRuntimeSlot::ReadyAcp(rt)) => {
                        if rt.context.instance_id == ctx.instance_id && rt.client.is_alive() {
                            return Err(Refusal::Conflict.into());
                        }
                        if let Some(SessionRuntimeSlot::ReadyAcp(stale)) =
                            guard.remove(&session_key)
                        {
                            Some(stale.client.clone())
                        } else {
                            None
                        }
                    }
                    Some(SessionRuntimeSlot::ManagedPty(existing)) => {
                        if existing.instance_id == ctx.instance_id {
                            return Err(Refusal::Conflict.into());
                        }
                        guard.remove(&session_key);
                        None
                    }
                    Some(SessionRuntimeSlot::FailedAcp(_)) => {
                        guard.remove(&session_key);
                        None
                    }
                    None => None,
                }
            };
            if let Some(client) = stale_client {
                client.abort_and_reap().await;
            }

            // Fail closed on scoped competing live TUI or another managed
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
                return Err(Refusal::Conflict.into());
            }
            if let Some(conv) = &resume_conv {
                if self
                    .has_other_runtime_claiming_conversation(conv, None)
                    .await
                {
                    return Err(Refusal::Conflict.into());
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
            let client = Arc::new(AcpClient::spawn_detailed(&spec)?);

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
                SessionRuntimeSlot::PendingAcp(Arc::clone(&pending)),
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
                Err(_) => Err(RefusalDetail::new(
                    Refusal::Unavailable,
                    "acp_handshake_failed",
                    true,
                    "The ACP handshake task terminated before returning an outcome; inspect `nession_coding_agent_status` and retry.",
                )),
            },
            _ = tokio::time::sleep(self.timeouts.enter_inline_wait) => {
                if let Ok(outcome) = outcome_rx.try_recv() {
                    return outcome;
                }
                let guard = self.slots.lock().await;
                if let Some(SessionRuntimeSlot::PendingAcp(active)) = guard.get(&session_key) {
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
            Some(SessionRuntimeSlot::ReadyAcp(rt)) if rt.runtime_ref == observation.runtime_ref => {
                Ok(())
            }
            Some(SessionRuntimeSlot::ManagedPty(rt))
                if rt.runtime_ref == observation.runtime_ref =>
            {
                Ok(())
            }
            Some(SessionRuntimeSlot::PendingAcp(pending))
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
        enum SubmitSlot {
            Acp(Arc<ManagedAcpRuntime>),
            Pty(Arc<ManagedPtyRuntime>),
        }

        let slot = {
            let guard = self.slots.lock().await;
            match guard.get(&session.session) {
                Some(SessionRuntimeSlot::ReadyAcp(rt)) => Ok(SubmitSlot::Acp(Arc::clone(rt))),
                Some(SessionRuntimeSlot::ManagedPty(rt)) => Ok(SubmitSlot::Pty(Arc::clone(rt))),
                Some(SessionRuntimeSlot::PendingAcp(pending))
                    if pending.runtime_ref == target.runtime_ref =>
                {
                    Err(Refusal::Conflict)
                }
                _ => Err(Refusal::Unsupported),
            }
        };

        let slot = match slot {
            Ok(s) => s,
            Err(reason) => {
                // Manual TUI or unowned runtime has no verified owned endpoint.
                // Never fall back to raw PTY send-keys!
                return SubmitOutcome::RefusedBeforeSend { reason };
            }
        };

        let runtime = match slot {
            SubmitSlot::Acp(rt) => rt,
            SubmitSlot::Pty(rt) => {
                if rt.runtime_ref != target.runtime_ref {
                    return SubmitOutcome::RefusedBeforeSend {
                        reason: Refusal::Conflict,
                    };
                }
                // Re-authorize scope on every submit (fails closed on revocation).
                if let Err(reason) = self.host.history_root(&rt.scope).await {
                    return SubmitOutcome::RefusedBeforeSend { reason };
                }
                if let Err(reason) = self.verify_managed_pty_live(&rt).await {
                    return SubmitOutcome::RefusedBeforeSend { reason };
                }
                let expected_bound = rt.confirmed_conv.lock().await.clone();
                if expected_bound.is_some()
                    && target.expected_conversation_ref.as_ref() != expected_bound.as_ref()
                {
                    return SubmitOutcome::RefusedBeforeSend {
                        reason: Refusal::Conflict,
                    };
                }
                if expected_bound.is_none() && target.expected_conversation_ref.is_some() {
                    return SubmitOutcome::RefusedBeforeSend {
                        reason: Refusal::Conflict,
                    };
                }
                let check_conv_id = expected_bound
                    .as_ref()
                    .or(rt.expected_resume_conv.as_ref())
                    .map(|c| c.provider_conversation_id.as_str());
                let strict_unbound = rt.expected_resume_conv.is_some();
                match self
                    .host
                    .has_competing_tui_excluding(
                        &rt.session,
                        &rt.scope,
                        check_conv_id,
                        strict_unbound,
                        Some(&rt.owned),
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
                if let Some(conv) = expected_bound.as_ref().or(rt.expected_resume_conv.as_ref()) {
                    if self
                        .has_other_runtime_claiming_conversation(conv, Some(&session.session))
                        .await
                    {
                        return SubmitOutcome::RefusedBeforeSend {
                            reason: Refusal::Conflict,
                        };
                    }
                }

                let driver = match self.build_pty_driver(&rt, true) {
                    Ok(d) => d,
                    Err(reason) => return SubmitOutcome::RefusedBeforeSend { reason },
                };
                // take_control=false ensures held human ControlLease refuses with zero writes.
                let outcome = driver.submit(target, prompt, false).await;
                if let SubmitOutcome::Accepted {
                    ref conversation_ref,
                    ref native_turn_ref,
                } = outcome
                {
                    let was_unbound = rt.confirmed_conv.lock().await.is_none();
                    *rt.confirmed_conv.lock().await = Some(conversation_ref.clone());
                    self.host
                        .save_restart_record(&AgyManagedRestartRecord {
                            session: rt.session.clone(),
                            session_instance_id: rt.instance_id.clone(),
                            runtime_instance_id: rt.runtime_ref.runtime_instance_id.clone(),
                            transport: AgyManagedTransport::ManagedPty,
                            conversation_ref: Some(conversation_ref.clone()),
                            scope: Some(rt.scope.clone()),
                            window_id: Some(rt.owned.window_id.clone()),
                            pane_id: Some(rt.owned.pane_id.clone()),
                            pid: Some(rt.owned.pid),
                            process_start: Some(rt.owned.start),
                            last_known_turn_ref: native_turn_ref.clone(),
                            recorded_at_ms: history::now_epoch_ms(),
                        })
                        .await;
                    if was_unbound {
                        self.host.on_lifecycle_event(
                            &rt.session,
                            &rt.instance_id,
                            AgyLifecycleEvent::BindingEstablished {
                                conversation_id: conversation_ref.provider_conversation_id.clone(),
                                reason: "managed_pty_first_turn_hook",
                            },
                        );
                    }
                }
                return outcome;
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
        // live TUI or other managed runtime may share this conversation.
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
            .has_other_runtime_claiming_conversation(
                &runtime.conversation_ref,
                Some(&session.session),
            )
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
                    transport: AgyManagedTransport::NativeAcp,
                    conversation_ref: Some(conversation_ref.clone()),
                    scope: Some(runtime.context.scope.clone()),
                    window_id: None,
                    pane_id: None,
                    pid: None,
                    process_start: None,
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
        enum CancelSlot {
            Acp(Arc<ManagedAcpRuntime>),
            Pty(Arc<ManagedPtyRuntime>),
        }

        let slot = {
            let guard = self.slots.lock().await;
            match guard.get(&session.session) {
                Some(SessionRuntimeSlot::ReadyAcp(rt)) => Ok(CancelSlot::Acp(Arc::clone(rt))),
                Some(SessionRuntimeSlot::ManagedPty(rt)) => Ok(CancelSlot::Pty(Arc::clone(rt))),
                Some(SessionRuntimeSlot::PendingAcp(pending))
                    if pending.runtime_ref == target.target.runtime_ref =>
                {
                    Err(Refusal::Conflict)
                }
                _ => Err(Refusal::Unsupported),
            }
        }?;

        let runtime = match slot {
            CancelSlot::Acp(rt) => rt,
            CancelSlot::Pty(rt) => {
                if rt.runtime_ref != target.target.runtime_ref {
                    return Err(Refusal::Conflict);
                }
                self.verify_managed_pty_live(&rt).await?;
                let expected_bound = rt.confirmed_conv.lock().await.clone();
                if expected_bound.is_some()
                    && target.target.expected_conversation_ref.as_ref() != expected_bound.as_ref()
                {
                    return Err(Refusal::Conflict);
                }
                let driver = self.build_pty_driver(&rt, false)?;
                let screen = driver.observe_screen(&target.target).await?;
                if !matches!(
                    screen,
                    PtyScreenState::Busy | PtyScreenState::Waiting { .. }
                ) {
                    return Err(Refusal::Conflict);
                }
                return driver.cancel(&target.target, false).await;
            }
        };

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

        // Only owned managed runtimes (ready ACP, pending ACP, or managed PTY)
        // may be terminated through native exit; unowned manual TUI processes
        // are never killed.
        enum ExitAction {
            ReadyAcp(Arc<ManagedAcpRuntime>),
            PendingAcp(Arc<PendingAcpLaunch>),
            ManagedPty(Arc<ManagedPtyRuntime>),
        }

        let action = {
            let mut guard = self.slots.lock().await;
            match guard.get(&session.session) {
                Some(SessionRuntimeSlot::ReadyAcp(rt)) => {
                    if rt.runtime_ref != target.runtime_ref {
                        return Err(Refusal::Conflict);
                    }
                    if target.expected_conversation_ref.as_ref() != Some(&rt.conversation_ref) {
                        return Err(Refusal::Conflict);
                    }
                    ExitAction::ReadyAcp(Arc::clone(rt))
                }
                Some(SessionRuntimeSlot::PendingAcp(pending)) => {
                    if pending.runtime_ref != target.runtime_ref {
                        return Err(Refusal::Conflict);
                    }
                    if target.expected_conversation_ref.is_some() {
                        return Err(Refusal::Conflict);
                    }
                    pending.cancel();
                    let Some(SessionRuntimeSlot::PendingAcp(removed)) =
                        guard.remove(&session.session)
                    else {
                        return Err(Refusal::Conflict);
                    };
                    ExitAction::PendingAcp(removed)
                }
                Some(SessionRuntimeSlot::ManagedPty(rt)) => {
                    if rt.runtime_ref != target.runtime_ref {
                        return Err(Refusal::Conflict);
                    }
                    let expected_bound = rt.confirmed_conv.lock().await.clone();
                    if expected_bound.is_some()
                        && target.expected_conversation_ref.as_ref() != expected_bound.as_ref()
                    {
                        return Err(Refusal::Conflict);
                    }
                    ExitAction::ManagedPty(Arc::clone(rt))
                }
                _ => return Err(Refusal::Unsupported),
            }
        };

        match action {
            ExitAction::ReadyAcp(rt) => {
                rt.client
                    .close_and_shutdown(Some(&rt.conversation_ref.provider_conversation_id))
                    .await?;
                let mut guard = self.slots.lock().await;
                if matches!(
                    guard.get(&session.session),
                    Some(SessionRuntimeSlot::ReadyAcp(current)) if current.runtime_ref == rt.runtime_ref
                ) {
                    guard.remove(&session.session);
                }
                drop(guard);
                self.host
                    .clear_restart_record(session, &rt.context.instance_id)
                    .await;
                Ok(ExitOutcome::Exited)
            }
            ExitAction::PendingAcp(pending) => {
                pending.client.abort_and_reap().await;
                self.host
                    .clear_restart_record(session, &pending.context.instance_id)
                    .await;
                Ok(ExitOutcome::Exited)
            }
            ExitAction::ManagedPty(rt) => {
                let alive = self.verify_managed_pty_live(&rt).await.is_ok();
                if alive {
                    let driver = self.build_pty_driver(&rt, false)?;
                    let screen = driver.observe_screen(target).await?;
                    match screen {
                        PtyScreenState::Busy => return Err(Refusal::Conflict),
                        PtyScreenState::Ready => match driver.exit(target, false).await {
                            Ok(ExitOutcome::Exited) => {}
                            Ok(ExitOutcome::Pending) => {
                                let closed = self
                                    .host
                                    .close_owned_pty_window(&rt.session, &rt.instance_id, &rt.owned)
                                    .await?;
                                if !closed {
                                    return Ok(ExitOutcome::Pending);
                                }
                            }
                            Ok(ExitOutcome::Indeterminate) => {
                                return Ok(ExitOutcome::Indeterminate);
                            }
                            Err(err) => return Err(err),
                        },
                        PtyScreenState::Waiting { .. }
                        | PtyScreenState::Dirty { .. }
                        | PtyScreenState::NotRecognized => {
                            let closed = self
                                .host
                                .close_owned_pty_window(&rt.session, &rt.instance_id, &rt.owned)
                                .await?;
                            if !closed {
                                return Ok(ExitOutcome::Pending);
                            }
                        }
                    }
                }
                let conv_id = rt
                    .confirmed_conv
                    .lock()
                    .await
                    .as_ref()
                    .map(|c| c.provider_conversation_id.clone());
                let mut guard = self.slots.lock().await;
                if matches!(
                    guard.get(&session.session),
                    Some(SessionRuntimeSlot::ManagedPty(current))
                        if current.runtime_ref == rt.runtime_ref
                ) {
                    guard.remove(&session.session);
                }
                drop(guard);
                self.host
                    .clear_pty_owner_marker(session, &rt.instance_id, &rt.owned.window_id)
                    .await;
                self.host
                    .clear_restart_record(session, &rt.instance_id)
                    .await;
                self.host.on_lifecycle_event(
                    session,
                    &rt.instance_id,
                    AgyLifecycleEvent::BindingInvalidated {
                        conversation_id: conv_id,
                        reason: "managed_pty_exited",
                    },
                );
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
        enum PermissionSlot {
            Acp(Arc<ManagedAcpRuntime>),
            Pty(Arc<ManagedPtyRuntime>),
        }

        let slot = {
            let guard = self.slots.lock().await;
            match guard.get(&session.session) {
                Some(SessionRuntimeSlot::ReadyAcp(rt))
                    if rt.context.session == *session && rt.client.is_alive() =>
                {
                    PermissionSlot::Acp(Arc::clone(rt))
                }
                Some(SessionRuntimeSlot::ManagedPty(rt)) if rt.session == *session => {
                    PermissionSlot::Pty(Arc::clone(rt))
                }
                _ => return Ok(Vec::new()),
            }
        };

        let runtime = match slot {
            PermissionSlot::Acp(rt) => rt,
            PermissionSlot::Pty(rt) => {
                if self.verify_managed_pty_live(&rt).await.is_err() {
                    return Ok(Vec::new());
                }
                let target = GuardedRuntime {
                    runtime_ref: rt.runtime_ref.clone(),
                    expected_conversation_ref: rt.current_conv().await,
                };
                let driver = self.build_pty_driver(&rt, false)?;
                let snap = driver
                    .observe_permission_snapshot(&target, &rt.owned.pane_id, None)
                    .await?;
                return Ok(snap.into_iter().collect());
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
        if let Some(raw_rpc_id) = native_key.strip_prefix("acp:") {
            let expected_rpc_id: Value =
                serde_json::from_str(raw_rpc_id).map_err(|_| Refusal::InvalidArgument)?;
            let session = &target.runtime_ref.target;
            let runtime = {
                let guard = self.slots.lock().await;
                match guard.get(&session.session) {
                    Some(SessionRuntimeSlot::ReadyAcp(rt)) => Arc::clone(rt),
                    _ => return Err(Refusal::Unsupported),
                }
            };
            if runtime.runtime_ref != target.runtime_ref {
                return Err(Refusal::Conflict);
            }
            if target.expected_conversation_ref.as_ref() != Some(&runtime.conversation_ref) {
                return Err(Refusal::Conflict);
            }
            return runtime
                .client
                .respond_permission_choice(&expected_rpc_id, choice_id)
                .await;
        }
        if let Some(rest) = native_key.strip_prefix("pty:") {
            let Some((pane_id, expected_fp)) = rest.split_once(':') else {
                return Err(Refusal::InvalidArgument);
            };
            if pane_id.is_empty() || expected_fp.is_empty() {
                return Err(Refusal::InvalidArgument);
            }
            let session = &target.runtime_ref.target;
            let rt = {
                let guard = self.slots.lock().await;
                match guard.get(&session.session) {
                    Some(SessionRuntimeSlot::ManagedPty(rt)) => Arc::clone(rt),
                    _ => return Err(Refusal::Unsupported),
                }
            };
            if rt.runtime_ref != target.runtime_ref || rt.owned.pane_id != pane_id {
                return Err(Refusal::Conflict);
            }
            // Re-authorize scope and verify owned PTY identity before any write.
            let _ = self.host.history_root(&rt.scope).await?;
            let _ = self.verify_managed_pty_live(&rt).await?;
            let expected_bound = rt.confirmed_conv.lock().await.clone();
            if expected_bound.is_some()
                && target.expected_conversation_ref.as_ref() != expected_bound.as_ref()
            {
                return Err(Refusal::Conflict);
            }
            if expected_bound.is_none() && target.expected_conversation_ref.is_some() {
                return Err(Refusal::Conflict);
            }
            let driver = self.build_pty_driver(&rt, false)?;
            return driver
                .respond_permission_under_lease(target, pane_id, expected_fp, choice_id, None)
                .await;
        }
        Err(Refusal::InvalidArgument)
    }
}
