//! Bounded Nession-managed ACP (`agy acp --stdio`) JSON-RPC 2.0 client (#5416).
//!
//! ## Safety & protocol invariants
//!
//! - Strictly separates stdout JSON-RPC 2.0 frames from stderr diagnostics
//!   (stderr is drained in a bounded redacted buffer).
//! - Enforces bounded line sizes (4 MiB), bounded pending requests (32), and
//!   bounded startup/shutdown timeouts.
//! - Never auto-approves server-initiated permission requests (e.g.
//!   `session/request_permission`); any permission request transitions the
//!   runtime to [`RuntimeActivity::Waiting`] with `waiting_reason = Some("permission_required")`.
//! - Distinguishes `Accepted` (native `session/update` or completion evidence)
//!   from `InputDispatched` (proven write, pending RPC) and `Indeterminate`
//!   (uncertain send/disconnect).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use nession_coding_agent::{
    CancelOutcome, ConversationRef, NativePermissionResponseOutcome, Refusal, RuntimeActivity,
    SubmitOutcome,
};
use nession_protocol::contracts::coding_agent::{SafeParameterEntry, SafeValueKind};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{oneshot, Mutex, Notify};

use crate::acp::{parse_acp_initialize_response, AcpNegotiatedCapabilities};
use crate::security::{is_full_conversation_id, redact_secrets};

const MAX_JSONRPC_LINE_BYTES: usize = 4 * 1024 * 1024;
const MAX_PENDING_REQUESTS: usize = 32;
const MAX_STDERR_BYTES: usize = 16 * 1024;
const RPC_INIT_TIMEOUT: Duration = Duration::from_secs(15);
const RPC_SESSION_TIMEOUT: Duration = Duration::from_secs(15);
const RPC_CLOSE_TIMEOUT: Duration = Duration::from_secs(3);
const ABORT_GRACE_TIMEOUT: Duration = Duration::from_millis(250);
const STDERR_DRAIN_WAIT: Duration = Duration::from_millis(100);
const PROMPT_ACK_WAIT: Duration = Duration::from_millis(250);

/// Explicit classification of ACP handshake RPC failures so callers can
/// distinguish handshake timeouts from auth (`Forbidden`) or provider
/// unavailability (`Unavailable`) without losing diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcpHandshakeError {
    TimedOut,
    Refusal(Refusal),
}

impl AcpHandshakeError {
    pub fn into_refusal(self) -> Refusal {
        match self {
            Self::TimedOut => Refusal::Unavailable,
            Self::Refusal(refusal) => refusal,
        }
    }
}

/// Environment specification for spawning a managed ACP child in the exact
/// authorized Session execution context.
#[derive(Debug, Clone)]
pub struct AcpLaunchSpec {
    pub binary: PathBuf,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
    pub extra_args: Vec<String>,
    /// Launch `agy acp --process-per-session` so each session runs in an
    /// isolated ACP worker process.
    pub process_per_session: bool,
}

/// One advertised option on a server-initiated permission request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionOption {
    pub option_id: String,
    pub name: Option<String>,
    pub kind: Option<String>,
}

/// Persisted metadata for an unanswered server-initiated request (such as
/// `session/request_permission`). Never auto-approved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingPermissionRequest {
    pub rpc_id: Value,
    pub method: String,
    pub action_kind: String,
    pub summary: Option<String>,
    pub parameters: Vec<SafeParameterEntry>,
    pub options: Vec<PermissionOption>,
    pub created_at_ms: i64,
}

/// Explicit operator decision for a pending server-initiated permission request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PermissionDecision {
    AllowOnce {
        option_id: Option<String>,
    },
    Deny {
        option_id: Option<String>,
        reason: Option<String>,
    },
}

/// Snapshot of a managed ACP child's live state.
#[derive(Debug, Clone)]
pub struct AcpLiveState {
    pub alive: bool,
    pub activity: RuntimeActivity,
    pub waiting_reason: Option<String>,
    pub native_turn_ref: Option<String>,
    pub last_output_preview: Option<String>,
    pub pending_permission: Option<PendingPermissionRequest>,
}

#[derive(Debug)]
struct TurnState {
    activity: RuntimeActivity,
    waiting_reason: Option<String>,
    native_turn_ref: Option<String>,
    prompt_rpc_id: Option<u64>,
    native_accepted: bool,
    last_stop_reason: Option<String>,
    last_output_preview: Option<String>,
    pending_permission: Option<PendingPermissionRequest>,
}

impl Default for TurnState {
    fn default() -> Self {
        Self {
            activity: RuntimeActivity::Idle,
            waiting_reason: None,
            native_turn_ref: None,
            prompt_rpc_id: None,
            native_accepted: false,
            last_stop_reason: None,
            last_output_preview: None,
            pending_permission: None,
        }
    }
}

/// Structured turn/permission lifecycle events emitted by [`AcpClient`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AcpTurnEvent {
    Completed {
        turn_ref: Option<String>,
    },
    Interrupted {
        turn_ref: Option<String>,
    },
    Failed {
        turn_ref: Option<String>,
        summary: String,
    },
    PermissionRequired(PendingPermissionRequest),
    PermissionResolved,
    ProcessExited,
}

/// Optional observer notified on [`AcpClient`] turn/permission transitions.
pub trait AcpEventObserver: Send + Sync {
    fn on_event(&self, event: AcpTurnEvent);
}

/// Owned, bounded stdio JSON-RPC handle to one `agy acp --stdio` child process.
pub struct AcpClient {
    pid: u32,
    caps: std::sync::Mutex<AcpNegotiatedCapabilities>,
    stdin: Arc<Mutex<Option<ChildStdin>>>,
    pending: Arc<Mutex<HashMap<u64, oneshot::Sender<Value>>>>,
    turn: Arc<Mutex<TurnState>>,
    turn_notify: Arc<Notify>,
    observer: Arc<std::sync::RwLock<Option<Arc<dyn AcpEventObserver>>>>,
    alive: Arc<AtomicBool>,
    next_id: AtomicU64,
    child: Mutex<Child>,
    stderr_buf: Arc<Mutex<String>>,
    stderr_done: Arc<AtomicBool>,
    stderr_notify: Arc<Notify>,
}

fn emit_acp_event(
    observer: &Arc<std::sync::RwLock<Option<Arc<dyn AcpEventObserver>>>>,
    event: AcpTurnEvent,
) {
    let obs = observer.read().ok().and_then(|guard| guard.clone());
    if let Some(obs) = obs {
        obs.on_event(event);
    }
}

impl AcpClient {
    /// Spawn `agy acp --stdio` in the exact authorized context without running
    /// the `initialize` RPC yet. Fails fast with `Refusal::Unavailable` if the
    /// binary cannot be spawned.
    pub fn spawn(spec: &AcpLaunchSpec) -> Result<Self, Refusal> {
        let mut cmd = Command::new(&spec.binary);
        cmd.arg("acp").arg("--stdio");
        if spec.process_per_session {
            cmd.arg("--process-per-session");
        }
        for arg in &spec.extra_args {
            cmd.arg(arg);
        }
        cmd.current_dir(&spec.cwd)
            .env_clear()
            .envs(spec.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let mut child = cmd.spawn().map_err(|_| Refusal::Unavailable)?;
        let pid = child.id().ok_or(Refusal::Unavailable)?;
        let stdin = child.stdin.take().ok_or(Refusal::BackendError)?;
        let stdout = child.stdout.take().ok_or(Refusal::BackendError)?;
        let stderr = child.stderr.take().ok_or(Refusal::BackendError)?;

        let pending: Arc<Mutex<HashMap<u64, oneshot::Sender<Value>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let turn = Arc::new(Mutex::new(TurnState::default()));
        let turn_notify = Arc::new(Notify::new());
        let observer: Arc<std::sync::RwLock<Option<Arc<dyn AcpEventObserver>>>> =
            Arc::new(std::sync::RwLock::new(None));
        let alive = Arc::new(AtomicBool::new(true));
        let stderr_buf = Arc::new(Mutex::new(String::new()));
        let stderr_done = Arc::new(AtomicBool::new(false));
        let stderr_notify = Arc::new(Notify::new());

        // Drain stderr in a bounded, redacted background task so pipe never blocks.
        {
            let stderr_buf = Arc::clone(&stderr_buf);
            let stderr_done = Arc::clone(&stderr_done);
            let stderr_notify = Arc::clone(&stderr_notify);
            tokio::spawn(async move {
                let mut reader = stderr.take(MAX_STDERR_BYTES as u64);
                let mut buf = Vec::new();
                let _ = reader.read_to_end(&mut buf).await;
                let text = redact_secrets(&String::from_utf8_lossy(&buf));
                *stderr_buf.lock().await = text;
                stderr_done.store(true, Ordering::SeqCst);
                stderr_notify.notify_waiters();
            });
        }

        // Background stdout JSON-RPC dispatcher.
        {
            let pending = Arc::clone(&pending);
            let turn = Arc::clone(&turn);
            let turn_notify = Arc::clone(&turn_notify);
            let observer = Arc::clone(&observer);
            let alive = Arc::clone(&alive);
            tokio::spawn(async move {
                let mut reader = BufReader::new(stdout);
                let mut line_buf = Vec::new();
                loop {
                    line_buf.clear();
                    let read_res = read_bounded_line(&mut reader, &mut line_buf).await;
                    let Ok(n) = read_res else {
                        break;
                    };
                    if n == 0 {
                        break;
                    }
                    let Ok(line_str) = std::str::from_utf8(&line_buf) else {
                        continue;
                    };
                    let trimmed = line_str.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
                        continue;
                    };
                    handle_incoming_message(val, &pending, &turn, &turn_notify, &observer).await;
                }
                alive.store(false, Ordering::SeqCst);
                let mut waiters = pending.lock().await;
                waiters.clear();
                let mut t = turn.lock().await;
                if t.activity == RuntimeActivity::Busy || t.activity == RuntimeActivity::Waiting {
                    t.activity = RuntimeActivity::Unknown;
                    t.prompt_rpc_id = None;
                    t.pending_permission = None;
                }
                drop(t);
                emit_acp_event(&observer, AcpTurnEvent::ProcessExited);
                turn_notify.notify_waiters();
            });
        }

        Ok(Self {
            pid,
            caps: std::sync::Mutex::new(AcpNegotiatedCapabilities {
                protocol_version: 0,
                server_name: None,
                server_version: None,
                load_session: false,
                session_list: false,
                session_load: false,
                session_resume: false,
                session_close: false,
                prompt_image: false,
                prompt_audio: false,
                prompt_embedded_context: false,
            }),
            stdin: Arc::new(Mutex::new(Some(stdin))),
            pending,
            turn,
            turn_notify,
            observer,
            alive,
            next_id: AtomicU64::new(1),
            child: Mutex::new(child),
            stderr_buf,
            stderr_done,
            stderr_notify,
        })
    }

    /// Run the ACP `initialize` handshake on an already-spawned child with a
    /// caller-supplied timeout.
    pub async fn initialize_with_timeout(
        &self,
        timeout: Duration,
    ) -> Result<(), AcpHandshakeError> {
        let init_resp = self
            .call_rpc_detailed(
                "initialize",
                json!({
                    "protocolVersion": 1,
                    "clientCapabilities": {},
                    "clientInfo": {
                        "name": "nession-agy",
                        "version": env!("CARGO_PKG_VERSION"),
                    }
                }),
                timeout,
            )
            .await?;

        if let Some(err) = init_resp.get("error") {
            return Err(AcpHandshakeError::Refusal(map_jsonrpc_error(err)));
        }

        let raw_line = serde_json::to_string(&init_resp)
            .map_err(|_| AcpHandshakeError::Refusal(Refusal::BackendError))?;
        let caps = parse_acp_initialize_response(&raw_line)
            .map_err(|_| AcpHandshakeError::Refusal(Refusal::BackendError))?;

        let mut guard = self
            .caps
            .lock()
            .map_err(|_| AcpHandshakeError::Refusal(Refusal::BackendError))?;
        *guard = caps;
        Ok(())
    }

    /// Spawn `agy acp --stdio` in the exact authorized context and complete
    /// the ACP `initialize` handshake.
    pub async fn spawn_and_initialize(spec: &AcpLaunchSpec) -> Result<Self, Refusal> {
        let client = Self::spawn(spec)?;
        if let Err(err) = client.initialize_with_timeout(RPC_INIT_TIMEOUT).await {
            client.abort_and_reap().await;
            return Err(err.into_refusal());
        }
        Ok(client)
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn capabilities(&self) -> AcpNegotiatedCapabilities {
        self.caps
            .lock()
            .map(|c| c.clone())
            .unwrap_or(AcpNegotiatedCapabilities {
                protocol_version: 0,
                server_name: None,
                server_version: None,
                load_session: false,
                session_list: false,
                session_load: false,
                session_resume: false,
                session_close: false,
                prompt_image: false,
                prompt_audio: false,
                prompt_embedded_context: false,
            })
    }

    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    /// Attach or replace the lifecycle event observer for this ACP child.
    pub fn set_observer(&self, observer: Arc<dyn AcpEventObserver>) {
        if let Ok(mut guard) = self.observer.write() {
            *guard = Some(observer);
        }
    }

    /// Snapshot current live activity/turn state.
    pub async fn live_state(&self) -> AcpLiveState {
        let alive = self.is_alive();
        let t = self.turn.lock().await;
        AcpLiveState {
            alive,
            activity: if alive {
                t.activity
            } else {
                RuntimeActivity::Unknown
            },
            waiting_reason: t.waiting_reason.clone(),
            native_turn_ref: t.native_turn_ref.clone(),
            last_output_preview: t.last_output_preview.clone(),
            pending_permission: t.pending_permission.clone(),
        }
    }

    /// Return the currently pending server-initiated permission request, if any.
    pub async fn pending_permission(&self) -> Option<PendingPermissionRequest> {
        let t = self.turn.lock().await;
        t.pending_permission.clone()
    }

    /// Send an explicit operator decision for a pending server-initiated
    /// permission request. Fails closed with `Refusal::Conflict` when the
    /// expected RPC ID does not match the active pending request.
    pub async fn respond_permission(
        &self,
        expected_rpc_id: &Value,
        decision: PermissionDecision,
    ) -> Result<(), Refusal> {
        if !self.is_alive() {
            return Err(Refusal::Unavailable);
        }
        let pending = {
            let t = self.turn.lock().await;
            let Some(pending) = t.pending_permission.clone() else {
                return Err(Refusal::Conflict);
            };
            if pending.rpc_id != *expected_rpc_id {
                return Err(Refusal::Conflict);
            }
            pending
        };

        let outcome = match decision {
            PermissionDecision::AllowOnce { option_id } => {
                let selected = option_id.or_else(|| {
                    pending
                        .options
                        .iter()
                        .find(|o| {
                            o.kind
                                .as_deref()
                                .is_some_and(|k| k.contains("allow_once") || k.contains("allow"))
                        })
                        .map(|o| o.option_id.clone())
                });
                match selected {
                    Some(opt) => json!({ "outcome": "selected", "optionId": opt }),
                    None => return Err(Refusal::InvalidArgument),
                }
            }
            PermissionDecision::Deny { option_id, reason } => {
                let selected = option_id.or_else(|| {
                    pending
                        .options
                        .iter()
                        .find(|o| {
                            o.kind
                                .as_deref()
                                .is_some_and(|k| k.contains("reject") || k.contains("deny"))
                        })
                        .map(|o| o.option_id.clone())
                });
                match selected {
                    Some(opt) => json!({ "outcome": "selected", "optionId": opt }),
                    None => {
                        if let Some(reason) = reason {
                            json!({ "outcome": "cancelled", "reason": redact_secrets(&reason) })
                        } else {
                            json!({ "outcome": "cancelled" })
                        }
                    }
                }
            }
        };

        let reply = json!({
            "jsonrpc": "2.0",
            "id": pending.rpc_id,
            "result": {
                "outcome": outcome,
            }
        });
        match self.write_frame(&reply).await {
            Ok(()) => {}
            Err(_) => return Err(Refusal::Unavailable),
        }

        let mut resolved = false;
        {
            let mut t = self.turn.lock().await;
            if t.pending_permission
                .as_ref()
                .is_some_and(|p| p.rpc_id == *expected_rpc_id)
            {
                t.pending_permission = None;
                t.waiting_reason = None;
                if t.activity == RuntimeActivity::Waiting {
                    t.activity = RuntimeActivity::Busy;
                }
                resolved = true;
            }
        }
        if resolved {
            emit_acp_event(&self.observer, AcpTurnEvent::PermissionResolved);
        }
        self.turn_notify.notify_waiters();
        Ok(())
    }

    /// Deliver an exact provider-advertised `choice_id` to a pending
    /// `session/request_permission` request and verify readback (#5755).
    ///
    /// - Refuses unknown `choice_id` values with `Refusal::InvalidArgument`.
    /// - Returns `Err(Refusal::Unavailable)` only when the frame could not be
    ///   written at all (safe to retry before send).
    /// - Returns `Ok(NativePermissionResponseOutcome::Unknown)` on partial
    ///   write or EOF/disconnect before confirming provider health, so callers
    ///   reconcile instead of faking success or auto-repeating.
    pub async fn respond_permission_choice(
        &self,
        expected_rpc_id: &Value,
        choice_id: &str,
    ) -> Result<NativePermissionResponseOutcome, Refusal> {
        if !self.is_alive() {
            return Err(Refusal::Unavailable);
        }
        let pending = {
            let t = self.turn.lock().await;
            let Some(pending) = t.pending_permission.clone() else {
                return Ok(NativePermissionResponseOutcome::AlreadyResolved);
            };
            if pending.rpc_id != *expected_rpc_id {
                return Err(Refusal::Conflict);
            }
            pending
        };
        if !pending.options.iter().any(|o| o.option_id == choice_id) {
            return Err(Refusal::InvalidArgument);
        }

        let reply = json!({
            "jsonrpc": "2.0",
            "id": pending.rpc_id,
            "result": {
                "outcome": {
                    "outcome": "selected",
                    "optionId": choice_id,
                }
            }
        });
        if let Err(wrote_partial) = self.write_frame(&reply).await {
            return if wrote_partial {
                Ok(NativePermissionResponseOutcome::Unknown {
                    detail:
                        "partial ACP permission reply write; outcome unknown pending reconciliation"
                            .to_string(),
                })
            } else {
                Err(Refusal::Unavailable)
            };
        }

        // Bounded readback verification: wait briefly for provider reaction or
        // EOF so a lost ACK / crash right after write reports `Unknown`.
        let deadline = tokio::time::Instant::now() + Duration::from_millis(250);
        while tokio::time::Instant::now() < deadline {
            if !self.is_alive() {
                return Ok(NativePermissionResponseOutcome::Unknown {
                    detail: "ACP connection closed before confirming permission response"
                        .to_string(),
                });
            }
            let notified = self.turn_notify.notified();
            {
                let t = self.turn.lock().await;
                if t.activity == RuntimeActivity::Unknown {
                    return Ok(NativePermissionResponseOutcome::Unknown {
                        detail: "ACP runtime transitioned to unknown before confirming permission response"
                            .to_string(),
                    });
                }
                if t.pending_permission
                    .as_ref()
                    .is_none_or(|p| p.rpc_id != *expected_rpc_id)
                {
                    break;
                }
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if tokio::time::timeout(remaining.min(Duration::from_millis(50)), notified)
                .await
                .is_ok()
            {
                if !self.is_alive() {
                    return Ok(NativePermissionResponseOutcome::Unknown {
                        detail: "ACP connection closed before confirming permission response"
                            .to_string(),
                    });
                }
                break;
            }
        }

        if !self.is_alive() {
            return Ok(NativePermissionResponseOutcome::Unknown {
                detail: "ACP connection closed before confirming permission response".to_string(),
            });
        }

        let mut resolved = false;
        {
            let mut t = self.turn.lock().await;
            if t.pending_permission
                .as_ref()
                .is_some_and(|p| p.rpc_id == *expected_rpc_id)
            {
                t.pending_permission = None;
                t.waiting_reason = None;
                if t.activity == RuntimeActivity::Waiting {
                    t.activity = RuntimeActivity::Busy;
                }
                resolved = true;
            }
        }
        if resolved {
            emit_acp_event(&self.observer, AcpTurnEvent::PermissionResolved);
        }
        self.turn_notify.notify_waiters();
        Ok(NativePermissionResponseOutcome::Confirmed {
            resolved_choice_id: choice_id.to_string(),
        })
    }

    /// Create a new native ACP conversation via `session/new`.
    pub async fn session_new(&self, cwd: &Path) -> Result<String, Refusal> {
        self.session_new_with_timeout(cwd, RPC_SESSION_TIMEOUT)
            .await
            .map_err(AcpHandshakeError::into_refusal)
    }

    /// Create a new native ACP conversation via `session/new` with an explicit
    /// timeout and detailed handshake error classification.
    pub async fn session_new_with_timeout(
        &self,
        cwd: &Path,
        timeout: Duration,
    ) -> Result<String, AcpHandshakeError> {
        let resp = self
            .call_rpc_detailed(
                "session/new",
                json!({
                    "cwd": cwd.to_string_lossy(),
                    "mcpServers": [],
                }),
                timeout,
            )
            .await?;
        extract_session_id(&resp).map_err(AcpHandshakeError::Refusal)
    }

    /// Restore an exact existing conversation via `session/load` (or
    /// `session/resume` if `session/load` is not advertised). Fails closed on
    /// error and NEVER creates a new conversation.
    pub async fn session_restore(
        &self,
        conversation_id: &str,
        cwd: &Path,
    ) -> Result<String, Refusal> {
        self.session_restore_with_timeout(conversation_id, cwd, RPC_SESSION_TIMEOUT)
            .await
            .map_err(AcpHandshakeError::into_refusal)
    }

    /// Restore an exact existing conversation with an explicit timeout and
    /// detailed handshake error classification.
    pub async fn session_restore_with_timeout(
        &self,
        conversation_id: &str,
        cwd: &Path,
        timeout: Duration,
    ) -> Result<String, AcpHandshakeError> {
        if !is_full_conversation_id(conversation_id) {
            return Err(AcpHandshakeError::Refusal(Refusal::InvalidArgument));
        }
        let caps = self.capabilities();
        let method = if caps.session_load || caps.load_session {
            "session/load"
        } else if caps.session_resume {
            "session/resume"
        } else {
            return Err(AcpHandshakeError::Refusal(Refusal::Unsupported));
        };

        let resp = self
            .call_rpc_detailed(
                method,
                json!({
                    "sessionId": conversation_id,
                    "cwd": cwd.to_string_lossy(),
                    "mcpServers": [],
                }),
                timeout,
            )
            .await?;

        if let Some(err) = resp.get("error") {
            return Err(AcpHandshakeError::Refusal(map_jsonrpc_error(err)));
        }

        // `session/load` may return `{}` or `{ "sessionId": "..." }`.
        // If a sessionId is returned, it MUST exactly match conversation_id.
        if let Some(returned_id) = resp
            .get("result")
            .and_then(|r| r.get("sessionId"))
            .and_then(Value::as_str)
        {
            if returned_id != conversation_id {
                return Err(AcpHandshakeError::Refusal(Refusal::Conflict));
            }
        }
        Ok(conversation_id.to_string())
    }

    /// Dispatch a structured prompt over ACP `session/prompt`.
    ///
    /// Returns:
    /// - `RefusedBeforeSend` if not idle, dead, or rejected before starting
    /// - `Accepted` only when native ACP evidence (`session/update` or prompt
    ///   completion result) confirms acceptance
    /// - `InputDispatched` when the JSON-RPC write succeeded cleanly and the
    ///   prompt is in-flight without native update evidence yet
    /// - `Indeterminate` on uncertain write or transport drop mid-send
    pub async fn submit_prompt(
        &self,
        conversation_ref: &ConversationRef,
        prompt: &str,
    ) -> SubmitOutcome {
        if !self.is_alive() {
            return SubmitOutcome::RefusedBeforeSend {
                reason: Refusal::Unavailable,
            };
        }

        let rpc_id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let turn_ref = format!("acp-turn-{rpc_id}");

        // Reserve the turn atomically before writing to stdin.
        {
            let mut t = self.turn.lock().await;
            if t.activity != RuntimeActivity::Idle {
                return SubmitOutcome::RefusedBeforeSend {
                    reason: Refusal::Conflict,
                };
            }
            t.activity = RuntimeActivity::Busy;
            t.waiting_reason = None;
            t.native_turn_ref = Some(turn_ref.clone());
            t.prompt_rpc_id = Some(rpc_id);
            t.native_accepted = false;
            t.last_stop_reason = None;
        }

        let (tx, mut rx) = oneshot::channel();
        {
            let mut pending = self.pending.lock().await;
            if pending.len() >= MAX_PENDING_REQUESTS {
                self.reset_idle_if_id(rpc_id).await;
                return SubmitOutcome::RefusedBeforeSend {
                    reason: Refusal::Unavailable,
                };
            }
            pending.insert(rpc_id, tx);
        }

        let payload = json!({
            "jsonrpc": "2.0",
            "id": rpc_id,
            "method": "session/prompt",
            "params": {
                "sessionId": conversation_ref.provider_conversation_id,
                "prompt": [
                    {
                        "type": "text",
                        "text": prompt,
                    }
                ],
            }
        });

        if let Err(wrote_partial) = self.write_frame(&payload).await {
            self.pending.lock().await.remove(&rpc_id);
            self.reset_idle_if_id(rpc_id).await;
            return if wrote_partial {
                SubmitOutcome::Indeterminate
            } else {
                SubmitOutcome::RefusedBeforeSend {
                    reason: Refusal::Unavailable,
                }
            };
        }

        // Wait bounded window for immediate rejection, native `session/update`
        // acceptance, or fast completion. Never block indefinitely on long turns.
        let deadline = tokio::time::Instant::now() + PROMPT_ACK_WAIT;
        loop {
            let notified = self.turn_notify.notified();
            // Check if already accepted or completed.
            {
                let t = self.turn.lock().await;
                if t.prompt_rpc_id == Some(rpc_id) && t.native_accepted {
                    let turn_clone = Arc::clone(&self.turn);
                    let notify_clone = Arc::clone(&self.turn_notify);
                    let observer_clone = Arc::clone(&self.observer);
                    tokio::spawn(async move {
                        if let Ok(resp) = rx.await {
                            finalize_prompt_response(
                                rpc_id,
                                &resp,
                                &turn_clone,
                                &notify_clone,
                                &observer_clone,
                            )
                            .await;
                        }
                    });
                    return SubmitOutcome::Accepted {
                        conversation_ref: conversation_ref.clone(),
                        native_turn_ref: Some(turn_ref),
                    };
                }
            }

            let now = tokio::time::Instant::now();
            if now >= deadline {
                // Proven write to live ACP child, turn still in-flight without
                // native update yet -> InputDispatched (NOT fake Accepted).
                let turn_clone = Arc::clone(&self.turn);
                let notify_clone = Arc::clone(&self.turn_notify);
                let observer_clone = Arc::clone(&self.observer);
                tokio::spawn(async move {
                    if let Ok(resp) = rx.await {
                        finalize_prompt_response(
                            rpc_id,
                            &resp,
                            &turn_clone,
                            &notify_clone,
                            &observer_clone,
                        )
                        .await;
                    }
                });
                return SubmitOutcome::InputDispatched;
            }

            tokio::select! {
                res = &mut rx => {
                    match res {
                        Ok(resp) => {
                            finalize_prompt_response(
                                rpc_id,
                                &resp,
                                &self.turn,
                                &self.turn_notify,
                                &self.observer,
                            )
                            .await;
                            if let Some(err) = resp.get("error") {
                                return SubmitOutcome::RefusedBeforeSend {
                                    reason: map_jsonrpc_error(err),
                                };
                            }
                            return SubmitOutcome::Accepted {
                                conversation_ref: conversation_ref.clone(),
                                native_turn_ref: Some(turn_ref),
                            };
                        }
                        Err(_) => {
                            self.reset_idle_if_id(rpc_id).await;
                            return SubmitOutcome::Indeterminate;
                        }
                    }
                }
                _ = notified => {
                    // Loop and re-check native_accepted.
                }
                _ = tokio::time::sleep_until(deadline) => {
                    let turn_clone = Arc::clone(&self.turn);
                    let notify_clone = Arc::clone(&self.turn_notify);
                    let observer_clone = Arc::clone(&self.observer);
                    tokio::spawn(async move {
                        if let Ok(resp) = rx.await {
                            finalize_prompt_response(
                                rpc_id,
                                &resp,
                                &turn_clone,
                                &notify_clone,
                                &observer_clone,
                            )
                            .await;
                        }
                    });
                    return SubmitOutcome::InputDispatched;
                }
            }
        }
    }

    /// Send native `session/cancel` for an active turn.
    pub async fn cancel_turn(
        &self,
        conversation_id: &str,
        expected_native_turn_ref: Option<&str>,
    ) -> Result<CancelOutcome, Refusal> {
        if !self.is_alive() {
            return Err(Refusal::Unavailable);
        }

        {
            let t = self.turn.lock().await;
            if t.activity != RuntimeActivity::Busy && t.activity != RuntimeActivity::Waiting {
                return Err(Refusal::Conflict);
            }
            if let Some(expected) = expected_native_turn_ref {
                if t.native_turn_ref.as_deref() != Some(expected) {
                    return Err(Refusal::Conflict);
                }
            }
        }

        let notification = json!({
            "jsonrpc": "2.0",
            "method": "session/cancel",
            "params": {
                "sessionId": conversation_id,
            }
        });
        if self.write_frame(&notification).await.is_err() {
            return Ok(CancelOutcome::Indeterminate);
        }

        // Wait briefly to see if the server confirms cancellation immediately.
        let _ = tokio::time::timeout(Duration::from_millis(200), self.turn_notify.notified()).await;
        let mut t = self.turn.lock().await;
        if t.activity == RuntimeActivity::Idle
            && t.last_stop_reason.as_deref().is_some_and(|r| {
                r.eq_ignore_ascii_case("cancelled") || r.eq_ignore_ascii_case("canceled")
            })
        {
            t.pending_permission = None;
            Ok(CancelOutcome::Confirmed)
        } else {
            Ok(CancelOutcome::Requested)
        }
    }

    /// Cleanly close the ACP session (when idle) and reap the child process.
    pub async fn close_and_shutdown(&self, conversation_id: Option<&str>) -> Result<(), Refusal> {
        {
            let t = self.turn.lock().await;
            if self.is_alive()
                && (t.activity == RuntimeActivity::Busy || t.activity == RuntimeActivity::Waiting)
            {
                return Err(Refusal::Conflict);
            }
        }

        if self.is_alive() && self.capabilities().session_close {
            if let Some(conv_id) = conversation_id {
                let _ = self
                    .call_rpc(
                        "session/close",
                        json!({ "sessionId": conv_id }),
                        RPC_CLOSE_TIMEOUT,
                    )
                    .await;
            }
        }

        // Drop stdin so `agy acp --stdio` exits cleanly.
        {
            let mut guard = self.stdin.lock().await;
            let _ = guard.take();
        }

        let mut child = self.child.lock().await;
        if tokio::time::timeout(RPC_CLOSE_TIMEOUT, child.wait())
            .await
            .is_err()
        {
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
        self.alive.store(false, Ordering::SeqCst);
        Ok(())
    }

    /// Unconditionally terminate and reap an in-flight or failed ACP child
    /// process (used during handshake cancellation, timeout, or startup failure).
    pub async fn abort_and_reap(&self) {
        self.alive.store(false, Ordering::SeqCst);
        {
            let mut guard = self.stdin.lock().await;
            let _ = guard.take();
        }
        {
            let mut waiters = self.pending.lock().await;
            waiters.clear();
        }
        let mut child = self.child.lock().await;
        if tokio::time::timeout(ABORT_GRACE_TIMEOUT, child.wait())
            .await
            .is_err()
        {
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
    }

    async fn classify_eof_failure(&self) -> Refusal {
        if !self.stderr_done.load(Ordering::SeqCst) {
            let _ = tokio::time::timeout(STDERR_DRAIN_WAIT, self.stderr_notify.notified()).await;
        }
        let stderr_text = self.stderr_buf.lock().await.to_ascii_lowercase();
        if looks_like_auth_failure(&stderr_text) {
            Refusal::Forbidden
        } else {
            Refusal::Unavailable
        }
    }

    async fn reset_idle_if_id(&self, rpc_id: u64) {
        let mut t = self.turn.lock().await;
        if t.prompt_rpc_id == Some(rpc_id) {
            t.activity = RuntimeActivity::Idle;
            t.waiting_reason = None;
            t.prompt_rpc_id = None;
            t.native_accepted = false;
        }
    }

    async fn call_rpc(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, Refusal> {
        self.call_rpc_detailed(method, params, timeout)
            .await
            .map_err(AcpHandshakeError::into_refusal)
    }

    async fn call_rpc_detailed(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, AcpHandshakeError> {
        if !self.is_alive() {
            return Err(AcpHandshakeError::Refusal(
                self.classify_eof_failure().await,
            ));
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        {
            let mut pending = self.pending.lock().await;
            if pending.len() >= MAX_PENDING_REQUESTS {
                return Err(AcpHandshakeError::Refusal(Refusal::Unavailable));
            }
            pending.insert(id, tx);
        }

        let payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });

        if self.write_frame(&payload).await.is_err() {
            self.pending.lock().await.remove(&id);
            return Err(AcpHandshakeError::Refusal(
                self.classify_eof_failure().await,
            ));
        }

        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(val)) => Ok(val),
            Ok(Err(_)) => Err(AcpHandshakeError::Refusal(
                self.classify_eof_failure().await,
            )),
            Err(_) => {
                self.pending.lock().await.remove(&id);
                Err(AcpHandshakeError::TimedOut)
            }
        }
    }

    /// Write one JSON-RPC line. `Err(false)` = failed before writing bytes;
    /// `Err(true)` = failed during/after writing bytes (indeterminate).
    async fn write_frame(&self, payload: &Value) -> Result<(), bool> {
        let mut line = serde_json::to_string(payload).map_err(|_| false)?;
        line.push('\n');
        let mut guard = self.stdin.lock().await;
        let Some(stdin) = guard.as_mut() else {
            return Err(false);
        };
        if stdin.write_all(line.as_bytes()).await.is_err() {
            return Err(true);
        }
        if stdin.flush().await.is_err() {
            return Err(true);
        }
        Ok(())
    }
}

async fn read_bounded_line<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    buf: &mut Vec<u8>,
) -> std::io::Result<usize> {
    let mut total = 0usize;
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return Ok(total);
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            if total + take <= MAX_JSONRPC_LINE_BYTES {
                if let Some(slice) = available.get(..take) {
                    buf.extend_from_slice(slice);
                }
            }
            reader.consume(take);
            return Ok(total + take);
        }
        let len = available.len();
        if total + len <= MAX_JSONRPC_LINE_BYTES {
            buf.extend_from_slice(available);
        }
        reader.consume(len);
        total += len;
        if total > MAX_JSONRPC_LINE_BYTES {
            // Drain until newline to avoid desyncing framing, then return empty.
            buf.clear();
        }
    }
}

async fn handle_incoming_message(
    val: Value,
    pending: &Arc<Mutex<HashMap<u64, oneshot::Sender<Value>>>>,
    turn: &Arc<Mutex<TurnState>>,
    turn_notify: &Arc<Notify>,
    observer: &Arc<std::sync::RwLock<Option<Arc<dyn AcpEventObserver>>>>,
) {
    let has_method = val.get("method").and_then(Value::as_str);
    let has_id = val.get("id").and_then(Value::as_u64);

    // 1. Response to a client-initiated RPC request.
    if has_method.is_none() {
        if let Some(id) = has_id {
            let waiter = pending.lock().await.remove(&id);
            if let Some(tx) = waiter {
                if let Err(returned_val) = tx.send(val) {
                    finalize_prompt_response(id, &returned_val, turn, turn_notify, observer).await;
                }
            } else {
                // Late response to an async prompt that already returned InputDispatched.
                finalize_prompt_response(id, &val, turn, turn_notify, observer).await;
            }
        }
        return;
    }

    let method = has_method.unwrap_or_default();

    // 2. Server-to-client request (has both `method` and `id`): e.g.
    //    `session/request_permission`. Persist the RPC ID for explicit operator
    //    resolution — NEVER auto-approve!
    if let Some(rpc_id_val) = val.get("id").filter(|id| !id.is_null()) {
        let mut t = turn.lock().await;
        t.activity = RuntimeActivity::Waiting;
        let reason = if method.contains("permission") {
            "permission_required".to_string()
        } else {
            format!("server_request:{}", redact_secrets(method))
        };
        let options = val
            .get("params")
            .and_then(|p| p.get("options"))
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|opt| {
                        let option_id = opt
                            .get("optionId")
                            .or_else(|| opt.get("id"))
                            .and_then(Value::as_str)?
                            .to_string();
                        Some(PermissionOption {
                            option_id,
                            name: opt.get("name").and_then(Value::as_str).map(redact_secrets),
                            kind: opt.get("kind").and_then(Value::as_str).map(str::to_string),
                        })
                    })
                    .take(16)
                    .collect()
            })
            .unwrap_or_default();
        let summary = val
            .get("params")
            .and_then(|p| {
                p.get("toolCall")
                    .and_then(|tc| tc.get("title").or_else(|| tc.get("name")))
                    .or_else(|| p.get("title"))
                    .or_else(|| p.get("message"))
            })
            .and_then(Value::as_str)
            .map(|s| redact_secrets(s).chars().take(256).collect());
        let action_kind = val
            .get("params")
            .and_then(|p| {
                p.get("toolCall")
                    .and_then(|tc| tc.get("kind").or_else(|| tc.get("name")))
                    .or_else(|| p.get("kind"))
            })
            .and_then(Value::as_str)
            .map(|s| redact_secrets(s).chars().take(64).collect::<String>())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| redact_secrets(method).chars().take(64).collect());
        let parameters = extract_safe_permission_parameters(val.get("params"));
        let perm_req = PendingPermissionRequest {
            rpc_id: rpc_id_val.clone(),
            method: redact_secrets(method),
            action_kind,
            summary,
            parameters,
            options,
            created_at_ms: chrono::Utc::now().timestamp_millis(),
        };
        t.waiting_reason = Some(reason);
        t.pending_permission = Some(perm_req.clone());
        t.native_accepted = true;
        drop(t);
        emit_acp_event(observer, AcpTurnEvent::PermissionRequired(perm_req));
        turn_notify.notify_waiters();
        return;
    }

    // 3. Server-to-client notification (e.g. `session/update`).
    if method == "session/update" {
        let mut t = turn.lock().await;
        t.native_accepted = true;
        if let Some(preview) = extract_update_preview(&val) {
            t.last_output_preview = Some(redact_secrets(&preview));
        }
        turn_notify.notify_waiters();
    }
}

async fn finalize_prompt_response(
    rpc_id: u64,
    resp: &Value,
    turn: &Arc<Mutex<TurnState>>,
    turn_notify: &Arc<Notify>,
    observer: &Arc<std::sync::RwLock<Option<Arc<dyn AcpEventObserver>>>>,
) {
    let emitted = {
        let mut t = turn.lock().await;
        if t.prompt_rpc_id != Some(rpc_id) {
            return;
        }
        let turn_ref = t.native_turn_ref.clone();
        t.prompt_rpc_id = None;
        t.waiting_reason = None;
        t.pending_permission = None;
        if let Some(err) = resp.get("error") {
            t.activity = RuntimeActivity::Idle;
            t.last_stop_reason = Some("error".to_string());
            let summary = err
                .get("message")
                .and_then(Value::as_str)
                .map(redact_secrets)
                .unwrap_or_else(|| "acp prompt failed".to_string());
            AcpTurnEvent::Failed { turn_ref, summary }
        } else {
            t.native_accepted = true;
            t.activity = RuntimeActivity::Idle;
            let stop_reason = resp
                .get("result")
                .and_then(|r| r.get("stopReason").or_else(|| r.get("stop_reason")))
                .and_then(Value::as_str)
                .map(str::to_string);
            let is_cancelled = stop_reason
                .as_deref()
                .is_some_and(|r| r.eq_ignore_ascii_case("cancelled"));
            t.last_stop_reason = stop_reason;
            if is_cancelled {
                AcpTurnEvent::Interrupted { turn_ref }
            } else {
                AcpTurnEvent::Completed { turn_ref }
            }
        }
    };
    emit_acp_event(observer, emitted);
    turn_notify.notify_waiters();
}

fn extract_safe_permission_parameters(params: Option<&Value>) -> Vec<SafeParameterEntry> {
    let mut out = Vec::new();
    let Some(params) = params else {
        return out;
    };
    let push_entry =
        |out: &mut Vec<SafeParameterEntry>, key: &str, raw: &str, kind: SafeValueKind| {
            if out.len() >= 12 {
                return;
            }
            let redacted = redact_secrets(raw);
            let was_redacted = redacted != raw;
            let max_len = 256usize;
            let truncated = redacted.chars().count() > max_len;
            let value_preview: String = redacted.chars().take(max_len).collect();
            out.push(SafeParameterEntry {
                key: redact_secrets(key).chars().take(48).collect(),
                value_preview,
                value_kind: kind,
                truncated,
                redacted: was_redacted,
            });
        };

    if let Some(tc) = params.get("toolCall") {
        if let Some(name) = tc.get("name").and_then(Value::as_str) {
            push_entry(&mut out, "tool", name, SafeValueKind::String);
        }
        if let Some(locations) = tc.get("locations").and_then(Value::as_array) {
            for loc in locations.iter().take(4) {
                if let Some(path) = loc.get("path").and_then(Value::as_str) {
                    push_entry(&mut out, "path", path, SafeValueKind::Path);
                }
            }
        }
        if let Some(raw_input) = tc.get("rawInput").and_then(Value::as_object) {
            for (k, v) in raw_input.iter().take(8) {
                let kind = if k.to_ascii_lowercase().contains("path")
                    || k.to_ascii_lowercase().contains("file")
                {
                    SafeValueKind::Path
                } else if k.to_ascii_lowercase().contains("command")
                    || k.to_ascii_lowercase().contains("cmd")
                {
                    SafeValueKind::Command
                } else {
                    match v {
                        Value::Bool(_) => SafeValueKind::Boolean,
                        Value::Number(_) => SafeValueKind::Number,
                        Value::String(_) => SafeValueKind::String,
                        _ => SafeValueKind::Redacted,
                    }
                };
                let preview = match v {
                    Value::String(s) => s.clone(),
                    Value::Bool(b) => b.to_string(),
                    Value::Number(n) => n.to_string(),
                    _ => "[omitted]".to_string(),
                };
                if kind == SafeValueKind::Redacted {
                    out.push(SafeParameterEntry {
                        key: redact_secrets(k).chars().take(48).collect(),
                        value_preview: "[redacted]".to_string(),
                        value_kind: SafeValueKind::Redacted,
                        truncated: false,
                        redacted: true,
                    });
                } else {
                    push_entry(&mut out, k, &preview, kind);
                }
            }
        }
    }
    if let Some(path) = params.get("path").and_then(Value::as_str) {
        push_entry(&mut out, "path", path, SafeValueKind::Path);
    }
    out
}

fn extract_session_id(resp: &Value) -> Result<String, Refusal> {
    if let Some(err) = resp.get("error") {
        return Err(map_jsonrpc_error(err));
    }
    let id = resp
        .get("result")
        .and_then(|r| r.get("sessionId").or_else(|| r.get("session_id")))
        .and_then(Value::as_str)
        .ok_or(Refusal::BackendError)?;
    if !is_full_conversation_id(id) {
        return Err(Refusal::BackendError);
    }
    Ok(id.to_string())
}

fn extract_update_preview(val: &Value) -> Option<String> {
    let params = val.get("params")?;
    let update = params.get("update").unwrap_or(params);
    update
        .get("content")
        .and_then(|c| c.get("text").or(Some(c)))
        .and_then(Value::as_str)
        .or_else(|| update.get("text").and_then(Value::as_str))
        .map(|s| s.chars().take(256).collect())
}

fn looks_like_auth_failure(text: &str) -> bool {
    text.contains("authentication required")
        || text.contains("unauthorized")
        || text.contains("unauthenticated")
        || text.contains("not authenticated")
        || text.contains("login required")
        || text.contains("invalid credentials")
        || text.contains("auth required")
        || text.contains("please login")
        || text.contains("sign in required")
}

fn map_jsonrpc_error(err: &Value) -> Refusal {
    let code = err.get("code").and_then(Value::as_i64).unwrap_or(0);
    let msg = err
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_ascii_lowercase();
    let data_text = err
        .get("data")
        .map(|d| d.to_string().to_ascii_lowercase())
        .unwrap_or_default();
    if looks_like_auth_failure(&msg) || looks_like_auth_failure(&data_text) {
        return Refusal::Forbidden;
    }
    if msg.contains("not found") {
        return Refusal::NotFound;
    }
    if msg.contains("unavailable") || msg.contains("timed out") || msg.contains("timeout") {
        return Refusal::Unavailable;
    }
    match code {
        -32601 => Refusal::Unsupported,
        -32602 => Refusal::InvalidArgument,
        _ => Refusal::BackendError,
    }
}
