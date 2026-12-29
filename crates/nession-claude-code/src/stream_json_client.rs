//! Bidirectional NDJSON stdio client for Claude Code's native `stream-json`
//! control protocol (#5693).
//!
//! Launches:
//! `claude -p --input-format stream-json --output-format stream-json --verbose
//!  --replay-user-messages --permission-prompts host [--session-id <id> | --resume <id>]`
//!
//! Safety invariants:
//! - Zero tmux `send-keys` or PTY scraping.
//! - Permission prompts (`control_request` / `subtype: "can_use_tool"`) are
//!   NEVER auto-approved; they transition the runtime to `WaitingPermission`
//!   and emit an observer notification so an operator resolves them explicitly.
//! - Bounded stdout line reading and bounded stderr ring buffer.
//! - Clean EOF shutdown with bounded grace period and child reaping on drop.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use nession_coding_agent::{
    CancelOutcome, ConversationRef, NativePermissionResponseOutcome, Refusal, SubmitOutcome,
};
use nession_protocol::contracts::coding_agent::{SafeParameterEntry, SafeValueKind};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{oneshot, Mutex};
use tokio::task::JoinHandle;

/// Hard ceiling for one stdout NDJSON frame from Claude Code (4 MiB).
const MAX_LINE_BYTES: usize = 4 * 1024 * 1024;
/// Bounded stderr ring buffer retained for refusal classification (16 KiB).
const MAX_STDERR_BYTES: usize = 16 * 1024;
/// Maximum summary length stored for a pending permission prompt.
const MAX_PERMISSION_SUMMARY_CHARS: usize = 180;
/// Grace period after closing stdin before escalating to SIGKILL on `close()`.
const CLOSE_GRACE_TIMEOUT: Duration = Duration::from_secs(3);

/// Mode used when spawning a managed Claude Code `stream-json` child.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClaudeLaunchMode {
    New { session_id: String },
    Resume { session_id: String },
}

/// Complete sanitized launch specification produced by the Agent host.
#[derive(Debug, Clone)]
pub struct ClaudeLaunchSpec {
    pub binary: PathBuf,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
    pub mode: ClaudeLaunchMode,
    pub submit_ack_timeout: Duration,
}

impl ClaudeLaunchSpec {
    pub fn session_id(&self) -> &str {
        match &self.mode {
            ClaudeLaunchMode::New { session_id } | ClaudeLaunchMode::Resume { session_id } => {
                session_id
            }
        }
    }
}

/// Error returned while spawning or initializing the `stream-json` child.
#[derive(Debug, Clone)]
pub struct ClaudeHandshakeError {
    pub refusal: Refusal,
    pub detail: String,
}

impl ClaudeHandshakeError {
    pub fn new(refusal: Refusal, detail: impl Into<String>) -> Self {
        Self {
            refusal,
            detail: detail.into(),
        }
    }
}

/// Live pending tool-permission request reported by Claude Code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingPermission {
    pub request_id: String,
    pub tool_name: String,
    pub summary: String,
    pub parameters: Vec<SafeParameterEntry>,
    pub raw_input: Option<Value>,
    pub created_at_ms: i64,
}

/// Live state machine snapshot for one managed `stream-json` child.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamJsonState {
    Idle,
    Busy { turn_ref: Option<String> },
    WaitingPermission(PendingPermission),
    Exited,
}

/// Real-time structured lifecycle transitions emitted by the stdout reader.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClaudeStreamEvent {
    TurnStarted {
        turn_ref: Option<String>,
    },
    TurnCompleted {
        turn_ref: Option<String>,
    },
    TurnInterrupted {
        turn_ref: Option<String>,
    },
    TurnFailed {
        turn_ref: Option<String>,
        summary: String,
    },
    PermissionRequired(PendingPermission),
    PermissionCleared,
    ProcessExited,
}

/// Observer callback invoked outside internal client locks on stream transitions.
pub trait ClaudeStreamObserver: Send + Sync {
    fn on_event(&self, event: ClaudeStreamEvent);
}

struct SubmitWaiter {
    tx: oneshot::Sender<Option<String>>,
}

struct ClientInner {
    state: StreamJsonState,
    pending_controls: HashMap<String, oneshot::Sender<Result<Value, String>>>,
    submit_waiter: Option<SubmitWaiter>,
    interrupt_requested: bool,
    active_turn_ref: Option<String>,
    reported_session_id: Option<String>,
}

/// Live handle to one managed Claude Code `stream-json` child process.
pub struct StreamJsonClient {
    pid: u32,
    expected_session_id: String,
    submit_ack_timeout: Duration,
    stdin: Mutex<Option<ChildStdin>>,
    child: Mutex<Option<Child>>,
    inner: Arc<Mutex<ClientInner>>,
    stderr_buf: Arc<Mutex<VecDeque<u8>>>,
    next_id: AtomicU64,
    closed: AtomicBool,
    stdout_task: Mutex<Option<JoinHandle<()>>>,
    stderr_task: Mutex<Option<JoinHandle<()>>>,
}

impl StreamJsonClient {
    /// Spawn the Claude Code child process and complete the `initialize`
    /// control handshake within `init_timeout`.
    pub async fn spawn(
        spec: &ClaudeLaunchSpec,
        init_timeout: Duration,
        observer: Option<Arc<dyn ClaudeStreamObserver>>,
    ) -> Result<Self, ClaudeHandshakeError> {
        // not-tmux: spawns resolved Claude Code CLI directly over stdio stream-json
        let mut cmd = Command::new(&spec.binary);
        cmd.arg("-p")
            .arg("--input-format")
            .arg("stream-json")
            .arg("--output-format")
            .arg("stream-json")
            .arg("--verbose")
            .arg("--replay-user-messages")
            .arg("--permission-prompts")
            .arg("host");
        match &spec.mode {
            ClaudeLaunchMode::New { session_id } => {
                cmd.arg("--session-id").arg(session_id);
            }
            ClaudeLaunchMode::Resume { session_id } => {
                cmd.arg("--resume").arg(session_id);
            }
        }
        cmd.env_clear()
            .envs(spec.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .current_dir(&spec.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let mut child = cmd.spawn().map_err(|err| {
            ClaudeHandshakeError::new(
                Refusal::Unavailable,
                format!("spawn claude stream-json: {err}"),
            )
        })?;

        let pid = child.id().unwrap_or(0);
        let stdin = child.stdin.take().ok_or_else(|| {
            ClaudeHandshakeError::new(Refusal::BackendError, "missing child stdin pipe")
        })?;
        let stdout = child.stdout.take().ok_or_else(|| {
            ClaudeHandshakeError::new(Refusal::BackendError, "missing child stdout pipe")
        })?;
        let stderr = child.stderr.take().ok_or_else(|| {
            ClaudeHandshakeError::new(Refusal::BackendError, "missing child stderr pipe")
        })?;

        let inner = Arc::new(Mutex::new(ClientInner {
            state: StreamJsonState::Idle,
            pending_controls: HashMap::new(),
            submit_waiter: None,
            interrupt_requested: false,
            active_turn_ref: None,
            reported_session_id: None,
        }));
        let stderr_buf = Arc::new(Mutex::new(VecDeque::new()));

        let stderr_task = tokio::spawn(read_stderr_bounded(stderr, Arc::clone(&stderr_buf)));
        let stdout_task = tokio::spawn(read_stdout_loop(stdout, Arc::clone(&inner), observer));

        let client = Self {
            pid,
            expected_session_id: spec.session_id().to_string(),
            submit_ack_timeout: spec.submit_ack_timeout,
            stdin: Mutex::new(Some(stdin)),
            child: Mutex::new(Some(child)),
            inner,
            stderr_buf,
            next_id: AtomicU64::new(1),
            closed: AtomicBool::new(false),
            stdout_task: Mutex::new(Some(stdout_task)),
            stderr_task: Mutex::new(Some(stderr_task)),
        };

        if let Err(err) = client.initialize(init_timeout).await {
            let _ = client.close().await;
            return Err(err);
        }
        Ok(client)
    }

    async fn initialize(&self, timeout: Duration) -> Result<(), ClaudeHandshakeError> {
        match self.send_control_request("initialize", timeout).await {
            Ok(resp) => {
                // Capture reported session_id if present in response payload.
                if let Some(sid) = resp.get("session_id").and_then(Value::as_str) {
                    let mut guard = self.inner.lock().await;
                    guard.reported_session_id = Some(sid.to_string());
                }
                Ok(())
            }
            Err(ControlError::Timeout) => Err(ClaudeHandshakeError::new(
                Refusal::Unavailable,
                "claude stream-json initialize timed out",
            )),
            Err(ControlError::Io(msg)) | Err(ControlError::Exited(msg)) => {
                let stderr = self.stderr_snapshot().await;
                let combined = if stderr.is_empty() {
                    msg
                } else {
                    format!("{msg}: {stderr}")
                };
                Err(ClaudeHandshakeError::new(
                    classify_handshake_refusal(&combined),
                    combined,
                ))
            }
            Err(ControlError::Rejected(msg)) => {
                let stderr = self.stderr_snapshot().await;
                let combined = if stderr.is_empty() {
                    msg
                } else {
                    format!("{msg}: {stderr}")
                };
                Err(ClaudeHandshakeError::new(
                    classify_handshake_refusal(&combined),
                    combined,
                ))
            }
        }
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn session_id(&self) -> &str {
        &self.expected_session_id
    }

    pub async fn state(&self) -> StreamJsonState {
        self.inner.lock().await.state.clone()
    }

    pub async fn is_alive(&self) -> bool {
        if self.closed.load(Ordering::Acquire) {
            return false;
        }
        !matches!(self.inner.lock().await.state, StreamJsonState::Exited)
    }

    pub async fn reported_session_id(&self) -> Option<String> {
        self.inner.lock().await.reported_session_id.clone()
    }

    pub async fn pending_permission(&self) -> Option<PendingPermission> {
        match &self.inner.lock().await.state {
            StreamJsonState::WaitingPermission(p) => Some(p.clone()),
            _ => None,
        }
    }

    /// Deliver an explicit `allow_once` or `deny` decision to a pending
    /// Claude `can_use_tool` control request and verify stream health (#5755).
    pub async fn respond_permission(
        &self,
        expected_request_id: &str,
        choice_id: &str,
    ) -> Result<NativePermissionResponseOutcome, Refusal> {
        if !self.is_alive().await {
            return Err(Refusal::Unavailable);
        }
        let pending = {
            let guard = self.inner.lock().await;
            match &guard.state {
                StreamJsonState::WaitingPermission(p) => {
                    if p.request_id != expected_request_id {
                        return Err(Refusal::Conflict);
                    }
                    p.clone()
                }
                StreamJsonState::Exited => return Err(Refusal::Unavailable),
                _ => return Ok(NativePermissionResponseOutcome::AlreadyResolved),
            }
        };
        let decision_body = match choice_id {
            "allow_once" => json!({
                "behavior": "allow",
                "updatedInput": pending.raw_input.clone().unwrap_or_else(|| json!({})),
            }),
            "deny" => json!({
                "behavior": "deny",
                "message": "Denied by operator",
            }),
            _ => return Err(Refusal::InvalidArgument),
        };
        let payload = json!({
            "type": "control_response",
            "response": {
                "subtype": "success",
                "request_id": pending.request_id,
                "response": decision_body,
            }
        });
        if self.write_ndjson(&payload).await.is_err() {
            return Ok(NativePermissionResponseOutcome::Unknown {
                detail:
                    "Claude stream-json permission reply write failed; reconcile before retrying"
                        .to_string(),
            });
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        if !self.is_alive().await {
            return Ok(NativePermissionResponseOutcome::Unknown {
                detail: "Claude stream-json connection closed before confirming permission reply"
                    .to_string(),
            });
        }
        {
            let mut guard = self.inner.lock().await;
            if matches!(
                &guard.state,
                StreamJsonState::WaitingPermission(p) if p.request_id == expected_request_id
            ) {
                let turn_ref = guard.active_turn_ref.clone();
                guard.state = StreamJsonState::Busy { turn_ref };
            }
        }
        Ok(NativePermissionResponseOutcome::Confirmed {
            resolved_choice_id: choice_id.to_string(),
        })
    }

    async fn stderr_snapshot(&self) -> String {
        let guard = self.stderr_buf.lock().await;
        let bytes: Vec<u8> = guard.iter().copied().collect();
        String::from_utf8_lossy(&bytes).trim().to_string()
    }

    async fn write_ndjson(&self, payload: &Value) -> std::io::Result<()> {
        let mut line = serde_json::to_vec(payload)
            .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
        line.push(b'\n');
        let mut stdin_guard = self.stdin.lock().await;
        let Some(stdin) = stdin_guard.as_mut() else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "claude stream-json stdin closed",
            ));
        };
        stdin.write_all(&line).await?;
        stdin.flush().await
    }

    async fn send_control_request(
        &self,
        subtype: &str,
        timeout: Duration,
    ) -> Result<Value, ControlError> {
        let seq = self.next_id.fetch_add(1, Ordering::Relaxed);
        let request_id = format!("{subtype}-{seq}");
        let (tx, rx) = oneshot::channel();
        {
            let mut guard = self.inner.lock().await;
            if matches!(guard.state, StreamJsonState::Exited) {
                return Err(ControlError::Exited("process already exited".into()));
            }
            guard.pending_controls.insert(request_id.clone(), tx);
        }
        let payload = json!({
            "type": "control_request",
            "request_id": request_id,
            "request": {
                "subtype": subtype,
            }
        });
        if let Err(err) = self.write_ndjson(&payload).await {
            let mut guard = self.inner.lock().await;
            guard.pending_controls.remove(&request_id);
            return Err(ControlError::Io(err.to_string()));
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(Ok(value))) => Ok(value),
            Ok(Ok(Err(msg))) => Err(ControlError::Rejected(msg)),
            Ok(Err(_)) => Err(ControlError::Exited("control channel closed".into())),
            Err(_) => {
                let mut guard = self.inner.lock().await;
                guard.pending_controls.remove(&request_id);
                Err(ControlError::Timeout)
            }
        }
    }

    /// Submit one user prompt over native `stream-json` NDJSON stdin.
    ///
    /// Never falls back to tmux `send-keys`. Returns:
    /// - `RefusedBeforeSend(Conflict)` if `Busy` or `WaitingPermission`.
    /// - `RefusedBeforeSend(Unavailable)` if the child has exited.
    /// - `Accepted` when replay echo / assistant / stream / result is observed
    ///   within `submit_ack_timeout`.
    /// - `InputDispatched` if the write flushed cleanly and the child stays alive
    ///   beyond `submit_ack_timeout`.
    /// - `Indeterminate` if writing fails across the boundary.
    pub async fn submit(&self, prompt: &str, conversation_ref: &ConversationRef) -> SubmitOutcome {
        let (tx, rx) = oneshot::channel();
        {
            let mut guard = self.inner.lock().await;
            match guard.state {
                StreamJsonState::Idle => {
                    guard.state = StreamJsonState::Busy { turn_ref: None };
                    guard.interrupt_requested = false;
                    guard.active_turn_ref = None;
                    guard.submit_waiter = Some(SubmitWaiter { tx });
                }
                StreamJsonState::Busy { .. } | StreamJsonState::WaitingPermission(_) => {
                    return SubmitOutcome::RefusedBeforeSend {
                        reason: Refusal::Conflict,
                    };
                }
                StreamJsonState::Exited => {
                    return SubmitOutcome::RefusedBeforeSend {
                        reason: Refusal::Unavailable,
                    };
                }
            }
        }

        let payload = json!({
            "type": "user",
            "message": {
                "role": "user",
                "content": prompt,
            },
            "session_id": self.expected_session_id,
            "parent_tool_use_id": Value::Null,
        });

        if self.write_ndjson(&payload).await.is_err() {
            let mut guard = self.inner.lock().await;
            guard.submit_waiter = None;
            return SubmitOutcome::Indeterminate;
        }

        match tokio::time::timeout(self.submit_ack_timeout, rx).await {
            Ok(Ok(native_turn_ref)) => SubmitOutcome::Accepted {
                conversation_ref: conversation_ref.clone(),
                native_turn_ref,
            },
            Ok(Err(_)) => SubmitOutcome::Indeterminate,
            Err(_) => {
                let mut guard = self.inner.lock().await;
                guard.submit_waiter = None;
                if matches!(guard.state, StreamJsonState::Exited) {
                    SubmitOutcome::Indeterminate
                } else {
                    SubmitOutcome::InputDispatched
                }
            }
        }
    }

    /// Programmatically interrupt the current turn via `control_request` `interrupt`.
    pub async fn interrupt(&self, timeout: Duration) -> Result<CancelOutcome, Refusal> {
        let was_idle = {
            let mut guard = self.inner.lock().await;
            match guard.state {
                StreamJsonState::Exited => return Err(Refusal::Conflict),
                StreamJsonState::Idle => true,
                StreamJsonState::Busy { .. } | StreamJsonState::WaitingPermission(_) => {
                    guard.interrupt_requested = true;
                    false
                }
            }
        };
        match self.send_control_request("interrupt", timeout).await {
            Ok(_) => {
                if was_idle {
                    Ok(CancelOutcome::Confirmed)
                } else {
                    Ok(CancelOutcome::Requested)
                }
            }
            Err(ControlError::Timeout) => Err(Refusal::Unavailable),
            Err(ControlError::Exited(_)) => Err(Refusal::Conflict),
            Err(ControlError::Io(_)) | Err(ControlError::Rejected(_)) => Err(Refusal::BackendError),
        }
    }

    /// Gracefully close stdin so Claude exits cleanly, escalating to kill only
    /// if the child does not terminate within `CLOSE_GRACE_TIMEOUT`.
    pub async fn close(&self) -> Result<(), Refusal> {
        if self.closed.swap(true, Ordering::AcqRel) {
            return Ok(());
        }
        // Drop stdin to signal EOF.
        {
            let mut stdin = self.stdin.lock().await;
            stdin.take();
        }
        let mut child_guard = self.child.lock().await;
        if let Some(mut child) = child_guard.take() {
            match tokio::time::timeout(CLOSE_GRACE_TIMEOUT, child.wait()).await {
                Ok(_) => {}
                Err(_) => {
                    let _ = child.kill().await;
                    let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
                }
            }
        }
        drop(child_guard);
        if let Some(task) = self.stdout_task.lock().await.take() {
            task.abort();
        }
        if let Some(task) = self.stderr_task.lock().await.take() {
            task.abort();
        }
        let mut guard = self.inner.lock().await;
        guard.state = StreamJsonState::Exited;
        guard.submit_waiter.take();
        for (_, tx) in guard.pending_controls.drain() {
            let _ = tx.send(Err("closed".into()));
        }
        Ok(())
    }
}

impl Drop for StreamJsonClient {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Release);
        if let Ok(mut task) = self.stdout_task.try_lock() {
            if let Some(handle) = task.take() {
                handle.abort();
            }
        }
        if let Ok(mut task) = self.stderr_task.try_lock() {
            if let Some(handle) = task.take() {
                handle.abort();
            }
        }
    }
}

enum ControlError {
    Timeout,
    Io(String),
    Exited(String),
    Rejected(String),
}

fn classify_handshake_refusal(message: &str) -> Refusal {
    let lower = message.to_ascii_lowercase();
    if lower.contains("unknown option")
        || lower.contains("unrecognized option")
        || lower.contains("invalid option")
        || lower.contains("unsupported")
    {
        Refusal::Unsupported
    } else if lower.contains("not logged in")
        || lower.contains("unauthorized")
        || lower.contains("authentication")
        || lower.contains("invalid api key")
        || lower.contains("auth")
        || lower.contains("please run /login")
    {
        Refusal::Forbidden
    } else if lower.contains("not found") || lower.contains("no conversation found") {
        Refusal::NotFound
    } else {
        Refusal::Unavailable
    }
}

fn extract_claude_permission_parameters(input: Option<&Value>) -> Vec<SafeParameterEntry> {
    let mut out = Vec::new();
    let Some(Value::Object(map)) = input else {
        return out;
    };
    for (key, value) in map.iter().take(10) {
        let lower_key = key.to_ascii_lowercase();
        let kind = if lower_key.contains("path") || lower_key.contains("file") {
            SafeValueKind::Path
        } else if lower_key.contains("command") || lower_key.contains("cmd") {
            SafeValueKind::Command
        } else {
            match value {
                Value::Bool(_) => SafeValueKind::Boolean,
                Value::Number(_) => SafeValueKind::Number,
                Value::String(_) => SafeValueKind::String,
                _ => SafeValueKind::Redacted,
            }
        };
        let is_secret_key = lower_key.contains("token")
            || lower_key.contains("secret")
            || lower_key.contains("password")
            || lower_key.contains("key")
            || lower_key.contains("auth");
        if is_secret_key || kind == SafeValueKind::Redacted {
            out.push(SafeParameterEntry {
                key: key.chars().take(48).collect(),
                value_preview: "[redacted]".to_string(),
                value_kind: SafeValueKind::Redacted,
                truncated: false,
                redacted: true,
            });
            continue;
        }
        let raw = match value {
            Value::String(s) => s.clone(),
            Value::Bool(b) => b.to_string(),
            Value::Number(n) => n.to_string(),
            _ => "[omitted]".to_string(),
        };
        let truncated = raw.chars().count() > 256;
        out.push(SafeParameterEntry {
            key: key.chars().take(48).collect(),
            value_preview: raw.chars().take(256).collect(),
            value_kind: kind,
            truncated,
            redacted: false,
        });
    }
    out
}

fn summarize_permission(tool_name: &str, input: Option<&Value>) -> String {
    let base = match input {
        Some(Value::Object(map)) if !map.is_empty() => {
            let keys: Vec<&str> = map.keys().map(String::as_str).take(4).collect();
            format!("Approval required for {tool_name} ({})", keys.join(", "))
        }
        _ => format!("Approval required for {tool_name}"),
    };
    base.chars().take(MAX_PERMISSION_SUMMARY_CHARS).collect()
}

async fn read_stderr_bounded<R: AsyncRead + Unpin>(reader: R, buf: Arc<Mutex<VecDeque<u8>>>) {
    let mut reader = BufReader::new(reader);
    let mut chunk = [0u8; 1024];
    loop {
        match tokio::io::AsyncReadExt::read(&mut reader, &mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let mut guard = buf.lock().await;
                for &byte in chunk.get(..n).unwrap_or(&[]) {
                    if guard.len() >= MAX_STDERR_BYTES {
                        guard.pop_front();
                    }
                    guard.push_back(byte);
                }
            }
        }
    }
}

async fn read_stdout_loop<R: AsyncRead + Unpin>(
    reader: R,
    inner: Arc<Mutex<ClientInner>>,
    observer: Option<Arc<dyn ClaudeStreamObserver>>,
) {
    let mut reader = BufReader::new(reader);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        let bytes_read = match read_line_bounded(&mut reader, &mut buf, MAX_LINE_BYTES).await {
            Ok(Some(n)) => n,
            Ok(None) | Err(_) => break,
        };
        if bytes_read == 0 {
            continue;
        }
        let Ok(value) = serde_json::from_slice::<Value>(&buf) else {
            continue;
        };
        let events = process_frame(&inner, &value).await;
        if let Some(obs) = observer.as_ref() {
            for event in events {
                obs.on_event(event);
            }
        }
    }

    // EOF or fatal read error: transition to Exited and release all waiters.
    {
        let mut guard = inner.lock().await;
        guard.state = StreamJsonState::Exited;
        guard.submit_waiter.take();
        for (_, tx) in guard.pending_controls.drain() {
            let _ = tx.send(Err("stdout closed".into()));
        }
    }
    if let Some(obs) = observer.as_ref() {
        obs.on_event(ClaudeStreamEvent::ProcessExited);
    }
}

async fn read_line_bounded<R: AsyncBufReadExt + Unpin>(
    reader: &mut R,
    out: &mut Vec<u8>,
    max_bytes: usize,
) -> std::io::Result<Option<usize>> {
    let mut total = 0usize;
    let mut overflow = false;
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            if total == 0 {
                return Ok(None);
            }
            return Ok(Some(if overflow { 0 } else { total }));
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            let chunk = available.get(..pos).unwrap_or(&[]);
            if !overflow && out.len() + chunk.len() <= max_bytes {
                out.extend_from_slice(chunk);
                total += chunk.len();
            } else {
                overflow = true;
            }
            reader.consume(pos + 1);
            return Ok(Some(if overflow { 0 } else { total }));
        }
        let len = available.len();
        if !overflow && out.len() + len <= max_bytes {
            out.extend_from_slice(available);
            total += len;
        } else {
            overflow = true;
        }
        reader.consume(len);
    }
}

async fn process_frame(inner: &Arc<Mutex<ClientInner>>, value: &Value) -> Vec<ClaudeStreamEvent> {
    let msg_type = value.get("type").and_then(Value::as_str).unwrap_or("");
    let mut events = Vec::new();
    let mut guard = inner.lock().await;

    if let Some(sid) = value.get("session_id").and_then(Value::as_str) {
        if !sid.is_empty() {
            guard.reported_session_id = Some(sid.to_string());
        }
    }

    match msg_type {
        "control_response" => {
            if let Some(response) = value.get("response") {
                let req_id = response
                    .get("request_id")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if let Some(tx) = guard.pending_controls.remove(req_id) {
                    let subtype = response
                        .get("subtype")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if subtype == "success" {
                        let body = response.get("response").cloned().unwrap_or(Value::Null);
                        let _ = tx.send(Ok(body));
                    } else {
                        let err = response
                            .get("error")
                            .and_then(Value::as_str)
                            .unwrap_or("control request rejected")
                            .to_string();
                        let _ = tx.send(Err(err));
                    }
                }
            }
        }
        "control_request" => {
            if let Some(req) = value.get("request") {
                let subtype = req.get("subtype").and_then(Value::as_str).unwrap_or("");
                if subtype == "can_use_tool" {
                    // NEVER auto-approve permission requests. Surface WaitingPermission
                    // so the operator decides explicitly.
                    let request_id = value
                        .get("request_id")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown")
                        .to_string();
                    let tool_name = req
                        .get("tool_name")
                        .and_then(Value::as_str)
                        .unwrap_or("tool")
                        .to_string();
                    let summary = summarize_permission(&tool_name, req.get("input"));
                    let parameters = extract_claude_permission_parameters(req.get("input"));
                    let pending = PendingPermission {
                        request_id,
                        tool_name,
                        summary,
                        parameters,
                        raw_input: req.get("input").cloned(),
                        created_at_ms: chrono::Utc::now().timestamp_millis(),
                    };
                    if let Some(waiter) = guard.submit_waiter.take() {
                        let _ = waiter.tx.send(guard.active_turn_ref.clone());
                    }
                    guard.state = StreamJsonState::WaitingPermission(pending.clone());
                    events.push(ClaudeStreamEvent::PermissionRequired(pending));
                }
            }
        }
        "user" | "assistant" | "stream_event" | "system" => {
            let turn_ref = value
                .get("uuid")
                .or_else(|| value.get("message").and_then(|m| m.get("id")))
                .and_then(Value::as_str)
                .map(str::to_string);
            if let Some(ref r) = turn_ref {
                if guard.active_turn_ref.is_none() {
                    guard.active_turn_ref = Some(r.clone());
                }
            }
            if msg_type != "system" {
                let was_permission = matches!(guard.state, StreamJsonState::WaitingPermission(_));
                if was_permission {
                    events.push(ClaudeStreamEvent::PermissionCleared);
                }
                let was_idle = matches!(guard.state, StreamJsonState::Idle);
                guard.state = StreamJsonState::Busy {
                    turn_ref: guard.active_turn_ref.clone(),
                };
                if let Some(waiter) = guard.submit_waiter.take() {
                    let _ = waiter.tx.send(guard.active_turn_ref.clone());
                }
                if was_idle {
                    events.push(ClaudeStreamEvent::TurnStarted {
                        turn_ref: guard.active_turn_ref.clone(),
                    });
                }
            }
        }
        "result" => {
            let turn_ref = guard.active_turn_ref.take();
            if let Some(waiter) = guard.submit_waiter.take() {
                let _ = waiter.tx.send(turn_ref.clone());
            }
            if matches!(guard.state, StreamJsonState::WaitingPermission(_)) {
                events.push(ClaudeStreamEvent::PermissionCleared);
            }
            let interrupted = guard.interrupt_requested;
            guard.interrupt_requested = false;
            guard.state = StreamJsonState::Idle;

            let subtype = value.get("subtype").and_then(Value::as_str).unwrap_or("");
            if interrupted || subtype.contains("interrupt") {
                events.push(ClaudeStreamEvent::TurnInterrupted { turn_ref });
            } else if subtype == "success" {
                events.push(ClaudeStreamEvent::TurnCompleted { turn_ref });
            } else {
                let summary = value
                    .get("result")
                    .or_else(|| value.get("error"))
                    .and_then(Value::as_str)
                    .unwrap_or("Claude turn failed")
                    .chars()
                    .take(MAX_PERMISSION_SUMMARY_CHARS)
                    .collect();
                events.push(ClaudeStreamEvent::TurnFailed { turn_ref, summary });
            }
        }
        _ => {}
    }

    events
}
