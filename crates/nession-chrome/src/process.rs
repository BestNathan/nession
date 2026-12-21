//! Owned browser process and its private DevTools pipe (#5307, #5309).

use std::collections::{HashMap, VecDeque};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream as StdUnixStream;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::process::{Child, Command};
use tokio::sync::{broadcast, oneshot, Mutex};
use tokio::task::JoinHandle;
use tokio::time::timeout;

use crate::model::ChromeMode;

/// Bounded DevTools handshake deadline (#5563).
///
/// Empirically validated across 10 isolated ephemeral cold starts on macOS
/// Chrome 159 (5 Headless: 460ms–2051ms, median 650ms; 5 Headful: 411ms–684ms,
/// median 597ms), providing >4.8x headroom without blindly inflating timeouts.
pub(crate) const HANDSHAKE: Duration = Duration::from_secs(10);
const CALL_TIMEOUT: Duration = Duration::from_secs(15);
const CLOSE: Duration = Duration::from_secs(4);
/// Brief window to distinguish an early child exit from an alive-process pipe EOF.
const EARLY_EXIT_SETTLE: Duration = Duration::from_millis(50);
/// Brief window to finish draining buffered stderr lines after child exit/kill.
const STDERR_DRAIN_SETTLE: Duration = Duration::from_millis(100);
/// Maximum raw stderr bytes retained in the rolling ring buffer per process.
const STDERR_RAW_CAP: usize = 8 * 1024;
/// Maximum redacted stderr bytes surfaced in diagnostics/logs.
const STDERR_TAIL_MAX_BYTES: usize = 1024;
/// Maximum redacted stderr lines surfaced in diagnostics/logs.
const STDERR_TAIL_MAX_LINES: usize = 16;
/// Bounded DevTools pipe frame limit (8 MiB, sufficient for PNG screenshots and AX trees).
const MESSAGE_LIMIT: usize = 8 * 1024 * 1024;
/// Bounded broadcast buffer for CDP events; slow consumers lag rather than blocking control.
const EVENT_CAPACITY: usize = 64;

/// Observed exit code or terminating signal of a managed Chrome child process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ExitSummary {
    pub code: Option<i32>,
    pub signal: Option<i32>,
}

impl From<ExitStatus> for ExitSummary {
    fn from(status: ExitStatus) -> Self {
        Self {
            code: status.code(),
            signal: status.signal(),
        }
    }
}

/// Distinct failure classifications during the initial CDP readiness handshake.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HandshakeFailure {
    PipeEof,
    EarlyExit(ExitSummary),
    Timeout,
    InvalidResponse,
}

/// A CDP event observed on the private DevTools pipe.
#[derive(Debug, Clone)]
pub(crate) struct CdpEvent {
    pub method: String,
    pub session_id: Option<String>,
    pub params: Value,
}

type PendingMap = Arc<Mutex<HashMap<u64, oneshot::Sender<io::Result<Value>>>>>;

/// Cloneable async handle to a managed Chrome instance's private DevTools pipe.
#[derive(Clone)]
pub(crate) struct CdpHandle {
    writer: Arc<Mutex<UnixStream>>,
    pending: PendingMap,
    next_id: Arc<AtomicU64>,
    events: broadcast::Sender<CdpEvent>,
}

pub(crate) struct Process {
    child: Child,
    handle: CdpHandle,
    reader_task: JoinHandle<()>,
    stderr_buffer: Arc<Mutex<VecDeque<u8>>>,
    stderr_task: Option<JoinHandle<()>>,
    last_exit: Option<ExitSummary>,
}

async fn drain_stderr<R: AsyncRead + Unpin>(mut reader: R, buffer: Arc<Mutex<VecDeque<u8>>>) {
    let mut chunk = [0u8; 1024];
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let Some(slice) = chunk.get(..n) else {
                    break;
                };
                let mut guard = buffer.lock().await;
                let overflow = (guard.len() + slice.len()).saturating_sub(STDERR_RAW_CAP);
                if overflow > 0 {
                    let drop_count = overflow.min(guard.len());
                    guard.drain(..drop_count);
                }
                let start = slice.len().saturating_sub(STDERR_RAW_CAP);
                if let Some(tail) = slice.get(start..) {
                    guard.extend(tail);
                }
            }
        }
    }
}

/// Produce a bounded, credential-redacted stderr tail safe for structured logs
/// and startup diagnostics (#5563).
pub(crate) fn redact_stderr_tail(raw: &str) -> Option<String> {
    if raw.trim().is_empty() {
        return None;
    }
    let cleaned_lines: Vec<String> = raw
        .lines()
        .map(sanitize_and_redact_line)
        .filter(|line| !line.trim().is_empty())
        .collect();
    if cleaned_lines.is_empty() {
        return None;
    }
    let start_line = cleaned_lines.len().saturating_sub(STDERR_TAIL_MAX_LINES);
    let mut joined = cleaned_lines
        .get(start_line..)
        .unwrap_or_default()
        .join("\n");
    if joined.len() > STDERR_TAIL_MAX_BYTES {
        let mut cut = joined.len() - STDERR_TAIL_MAX_BYTES;
        while cut < joined.len() && !joined.is_char_boundary(cut) {
            cut += 1;
        }
        let suffix = joined.get(cut..).unwrap_or_default();
        joined = format!("...[truncated]{suffix}");
    }
    Some(joined)
}

fn sanitize_and_redact_line(line: &str) -> String {
    // Strip ANSI escape sequences and non-tab control characters to prevent log forging.
    let mut plain = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for esc in chars.by_ref() {
                    if ('@'..='~').contains(&esc) {
                        break;
                    }
                }
            }
            continue;
        }
        if ch == '\t' || !ch.is_control() {
            plain.push(ch);
        } else {
            plain.push(' ');
        }
    }

    // Redact header-style Authorization / Cookie lines outright after the header name.
    let lower = plain.to_ascii_lowercase();
    for header in [
        "authorization:",
        "proxy-authorization:",
        "cookie:",
        "set-cookie:",
    ] {
        if let Some(pos) = lower.find(header) {
            let end = pos + header.len();
            plain.replace_range(end.., " [REDACTED]");
            return plain;
        }
    }

    let mut out = Vec::new();
    let mut redact_next = false;
    for token in plain.split_whitespace() {
        if redact_next {
            out.push("[REDACTED]".to_owned());
            redact_next = false;
            continue;
        }
        let lower_tok = token.to_ascii_lowercase();
        if matches!(lower_tok.as_str(), "bearer" | "basic" | "token") {
            out.push(token.to_owned());
            redact_next = true;
            continue;
        }
        out.push(redact_token(token));
    }
    out.join(" ")
}

fn redact_token(token: &str) -> String {
    // 1. URLs: strip userinfo (user:pass@) and query/fragment parameters.
    if let Some((scheme, rest)) = token.split_once("://") {
        let mut rebuilt = format!("{scheme}://");
        let path_start = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let authority = rest.get(..path_start).unwrap_or_default();
        let tail = rest.get(path_start..).unwrap_or_default();
        if let Some((_, host)) = authority.rsplit_once('@') {
            rebuilt.push_str("[REDACTED]@");
            rebuilt.push_str(host);
        } else {
            rebuilt.push_str(authority);
        }
        if let Some(q_idx) = tail.find(['?', '#']) {
            rebuilt.push_str(tail.get(..q_idx).unwrap_or_default());
            rebuilt.push_str("?[REDACTED]");
        } else {
            rebuilt.push_str(tail);
        }
        return rebuilt;
    }

    // 2. Known secret/token prefixes and JWTs.
    let trimmed =
        token.trim_matches(|c: char| matches!(c, '"' | '\'' | ',' | ';' | '(' | ')' | '[' | ']'));
    if looks_like_secret_value(trimmed) {
        return "[REDACTED]".to_owned();
    }

    // 3. Key=value or key:value pairs where key names a secret/credential field.
    for sep in ['=', ':'] {
        if let Some((key, val)) = token.split_once(sep) {
            if !val.is_empty()
                && (is_sensitive_key(key)
                    || looks_like_secret_value(
                        val.trim_matches(|c: char| matches!(c, '"' | '\'' | ',' | ';')),
                    ))
            {
                return format!("{key}{sep}[REDACTED]");
            }
        }
    }

    token.to_owned()
}

fn is_sensitive_key(key: &str) -> bool {
    let k = key
        .trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-')
        .to_ascii_lowercase();
    const SENSITIVE_SUBSTRINGS: &[&str] = &[
        "token",
        "secret",
        "password",
        "passwd",
        "pwd",
        "apikey",
        "api_key",
        "api-key",
        "cookie",
        "auth",
        "credential",
        "session_id",
        "sessionid",
        "private_key",
        "access_key",
    ];
    SENSITIVE_SUBSTRINGS.iter().any(|s| k.contains(s))
}

fn looks_like_secret_value(val: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "sk-",
        "xoxb-",
        "xoxp-",
        "xoxa-",
        "AIza",
        "AKIA",
        "ASIA",
    ];
    if PREFIXES.iter().any(|p| val.starts_with(p)) {
        return true;
    }
    // JWT shape: eyJ... . eyJ... . ...
    val.starts_with("eyJ") && val.matches('.').count() >= 2 && val.len() >= 24
}

fn invalid() -> io::Error {
    io::Error::from(io::ErrorKind::InvalidData)
}

fn pipe_side() -> io::Result<(UnixStream, OwnedFd)> {
    let (parent, child) = StdUnixStream::pair()?;
    parent.set_nonblocking(true)?;
    // Avoid aliasing 3 and 4 when installing the two ends in the child.
    // SAFETY: the source fd is live; fcntl returns a newly owned fd.
    let fd = unsafe { libc::fcntl(child.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 5) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fd is the newly allocated handle returned above.
    Ok((UnixStream::from_std(parent)?, unsafe {
        OwnedFd::from_raw_fd(fd)
    }))
}

async fn read_frame(output: &mut BufReader<UnixStream>) -> io::Result<Vec<u8>> {
    let mut frame = Vec::new();
    loop {
        let bytes = output.fill_buf().await?;
        if bytes.is_empty() {
            return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
        }
        let delimiter = bytes.iter().position(|byte| *byte == 0);
        let count = delimiter.unwrap_or(bytes.len());
        if frame.len() + count > MESSAGE_LIMIT {
            return Err(invalid());
        }
        frame.extend_from_slice(bytes.get(..count).ok_or_else(invalid)?);
        output.consume(count + usize::from(delimiter.is_some()));
        if delimiter.is_some() {
            return Ok(frame);
        }
    }
}

async fn reader_loop(
    mut output: BufReader<UnixStream>,
    pending: PendingMap,
    events: broadcast::Sender<CdpEvent>,
) {
    loop {
        let frame = match read_frame(&mut output).await {
            Ok(bytes) => bytes,
            Err(_) => break,
        };
        let Ok(message) = serde_json::from_slice::<Value>(&frame) else {
            continue;
        };
        if let Some(id) = message.get("id").and_then(Value::as_u64) {
            if let Some(tx) = pending.lock().await.remove(&id) {
                let result = if let Some(res) = message.get("result") {
                    Ok(res.clone())
                } else {
                    let msg = message
                        .get("error")
                        .and_then(|e| e.get("message"))
                        .and_then(Value::as_str)
                        .unwrap_or("cdp_command_failed");
                    Err(io::Error::other(msg.to_owned()))
                };
                let _ = tx.send(result);
            }
        } else if let Some(method) = message.get("method").and_then(Value::as_str) {
            let session_id = message
                .get("sessionId")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let params = message.get("params").cloned().unwrap_or(Value::Null);
            let _ = events.send(CdpEvent {
                method: method.to_owned(),
                session_id,
                params,
            });
        }
    }
    let mut map = pending.lock().await;
    for (_, tx) in map.drain() {
        let _ = tx.send(Err(io::Error::from(io::ErrorKind::BrokenPipe)));
    }
}

impl CdpHandle {
    pub(crate) async fn send_only(
        &self,
        method: &str,
        params: Value,
        session_id: Option<&str>,
    ) -> io::Result<u64> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut payload = serde_json::Map::new();
        payload.insert("id".into(), json!(id));
        payload.insert("method".into(), json!(method));
        payload.insert("params".into(), params);
        if let Some(sid) = session_id {
            payload.insert("sessionId".into(), Value::String(sid.to_owned()));
        }
        let mut bytes = serde_json::to_vec(&Value::Object(payload)).map_err(io::Error::other)?;
        bytes.push(0);
        let mut writer = self.writer.lock().await;
        writer.write_all(&bytes).await?;
        Ok(id)
    }

    pub(crate) async fn call(
        &self,
        method: &str,
        params: Value,
        session_id: Option<&str>,
    ) -> io::Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(id, tx);
        let mut payload = serde_json::Map::new();
        payload.insert("id".into(), json!(id));
        payload.insert("method".into(), json!(method));
        payload.insert("params".into(), params);
        if let Some(sid) = session_id {
            payload.insert("sessionId".into(), Value::String(sid.to_owned()));
        }
        let write_result = async {
            let mut bytes =
                serde_json::to_vec(&Value::Object(payload)).map_err(io::Error::other)?;
            bytes.push(0);
            let mut writer = self.writer.lock().await;
            writer.write_all(&bytes).await
        }
        .await;
        if let Err(err) = write_result {
            self.pending.lock().await.remove(&id);
            return Err(err);
        }
        match timeout(CALL_TIMEOUT, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(io::Error::from(io::ErrorKind::BrokenPipe)),
            Err(_) => {
                self.pending.lock().await.remove(&id);
                Err(io::Error::from(io::ErrorKind::TimedOut))
            }
        }
    }

    pub(crate) fn subscribe_events(&self) -> broadcast::Receiver<CdpEvent> {
        self.events.subscribe()
    }
}

impl Process {
    pub(crate) fn spawn(executable: &Path, profile: &Path, mode: ChromeMode) -> io::Result<Self> {
        let (input, child_input) = pipe_side()?;
        let (output, child_output) = pipe_side()?;
        let mut command = Command::new(executable);
        crate::probe::environment(&mut command);
        let mut profile_flag = std::ffi::OsString::from("--user-data-dir=");
        profile_flag.push(profile);
        command.arg(profile_flag).args([
            "--remote-debugging-pipe",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-sync",
            "--disable-background-networking",
        ]);
        if mode == ChromeMode::Headless {
            command.arg("--headless=new");
        }
        command
            .arg("about:blank")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        // SAFETY: after fork the callback only duplicates the two pre-opened
        // descriptors using async-signal-safe syscalls. Both originals are
        // CLOEXEC, and the dup2 destinations survive exec as Chrome's pipe.
        unsafe {
            command.pre_exec(move || {
                if libc::dup2(child_input.as_raw_fd(), 3) < 0
                    || libc::dup2(child_output.as_raw_fd(), 4) < 0
                {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = command.spawn()?;
        let stderr_buffer = Arc::new(Mutex::new(VecDeque::new()));
        let stderr_task = child
            .stderr
            .take()
            .map(|stderr| tokio::spawn(drain_stderr(stderr, Arc::clone(&stderr_buffer))));
        let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));
        let (events, _) = broadcast::channel(EVENT_CAPACITY);
        let handle = CdpHandle {
            writer: Arc::new(Mutex::new(input)),
            pending: Arc::clone(&pending),
            next_id: Arc::new(AtomicU64::new(1)),
            events: events.clone(),
        };
        let reader_task = tokio::spawn(reader_loop(BufReader::new(output), pending, events));
        Ok(Self {
            child,
            handle,
            reader_task,
            stderr_buffer,
            stderr_task,
            last_exit: None,
        })
    }

    pub(crate) fn cdp(&self) -> CdpHandle {
        self.handle.clone()
    }

    pub(crate) fn pid(&self) -> Option<u32> {
        self.child.id()
    }

    pub(crate) fn exited(&mut self) -> io::Result<bool> {
        if self.last_exit.is_some() {
            return Ok(true);
        }
        if let Some(status) = self.child.try_wait()? {
            self.last_exit = Some(ExitSummary::from(status));
            return Ok(true);
        }
        Ok(false)
    }

    pub(crate) fn exit_summary(&mut self) -> Option<ExitSummary> {
        if self.last_exit.is_none() {
            if let Ok(Some(status)) = self.child.try_wait() {
                self.last_exit = Some(ExitSummary::from(status));
            }
        }
        self.last_exit
    }

    pub(crate) async fn finish_stderr(&mut self) -> Option<String> {
        if let Some(task) = self.stderr_task.take() {
            let mut task = task;
            if timeout(STDERR_DRAIN_SETTLE, &mut task).await.is_err() {
                task.abort();
            }
        }
        let bytes: Vec<u8> = {
            let guard = self.stderr_buffer.lock().await;
            guard.iter().copied().collect()
        };
        let raw = String::from_utf8_lossy(&bytes);
        redact_stderr_tail(&raw)
    }

    pub(crate) async fn ready_with_deadline(
        &mut self,
        deadline: Duration,
    ) -> Result<(), HandshakeFailure> {
        match timeout(
            deadline,
            self.handle.call("Browser.getVersion", json!({}), None),
        )
        .await
        {
            Ok(Ok(response)) => {
                if let Some(summary) = self.exit_summary() {
                    return Err(HandshakeFailure::EarlyExit(summary));
                }
                if response.get("product").and_then(Value::as_str).is_none() {
                    return Err(HandshakeFailure::InvalidResponse);
                }
                Ok(())
            }
            Ok(Err(_)) => {
                if let Some(summary) = self.exit_summary() {
                    return Err(HandshakeFailure::EarlyExit(summary));
                }
                if let Ok(Ok(status)) = timeout(EARLY_EXIT_SETTLE, self.child.wait()).await {
                    let summary = ExitSummary::from(status);
                    self.last_exit = Some(summary);
                    return Err(HandshakeFailure::EarlyExit(summary));
                }
                Err(HandshakeFailure::PipeEof)
            }
            Err(_) => {
                if let Some(summary) = self.exit_summary() {
                    return Err(HandshakeFailure::EarlyExit(summary));
                }
                Err(HandshakeFailure::Timeout)
            }
        }
    }

    pub(crate) async fn stop(&mut self) -> io::Result<()> {
        if self.exited()? {
            self.reader_task.abort();
            return Ok(());
        }
        let _ = timeout(CLOSE, async {
            self.handle
                .send_only("Browser.close", json!({}), None)
                .await?;
            let status = self.child.wait().await?;
            self.last_exit = Some(ExitSummary::from(status));
            Ok::<(), io::Error>(())
        })
        .await;
        if self.exited()? {
            self.reader_task.abort();
            return Ok(());
        }
        self.kill().await
    }

    pub(crate) async fn kill(&mut self) -> io::Result<()> {
        // The Child is the only signal authority. Never kill a recovered PID.
        if !self.exited()? {
            self.child.start_kill()?;
            let status = timeout(CLOSE, self.child.wait()).await??;
            self.last_exit = Some(ExitSummary::from(status));
        }
        self.reader_task.abort();
        Ok(())
    }

    #[cfg(test)]
    pub(crate) async fn test_request(&mut self, method: &str, params: Value) -> io::Result<Value> {
        timeout(HANDSHAKE, self.handle.call(method, params, None)).await?
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.reader_task.abort();
        if let Some(task) = self.stderr_task.take() {
            task.abort();
        }
    }
}

pub(crate) fn pid_absent(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    // SAFETY: signal 0 probes existence; positive PID avoids process groups.
    pid > 0
        && unsafe { libc::kill(pid, 0) } < 0
        && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redact_stderr_tail_scrubs_credentials_tokens_cookies_urls_and_ansi() {
        let raw = "\
\x1b[31m[ERROR] launch failed\x1b[0m
Authorization: Bearer secret-bearer-value-123
Cookie: session=topsecretcookie; other=val
Set-Cookie: sid=anothersecret; HttpOnly
Proxy-Authorization: Basic dXNlcjpwYXNz
url https://alice:superpass@example.com/path?access_token=abc&foo=bar#frag
kv password=my-secret-pw api_key=sk-live-987654321 token:ghp_1234567890abcdef
jwt eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.signaturevalue
aws AKIAIOSFODNN7EXAMPLE
plain diagnostic: GPU process exited unexpectedly
";
        let redacted = redact_stderr_tail(raw).expect("non-empty redacted tail");
        for forbidden in [
            "secret-bearer-value-123",
            "topsecretcookie",
            "anothersecret",
            "dXNlcjpwYXNz",
            "alice:superpass",
            "access_token=abc",
            "my-secret-pw",
            "sk-live-987654321",
            "ghp_1234567890abcdef",
            "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9",
            "AKIAIOSFODNN7EXAMPLE",
            "\x1b[31m",
        ] {
            assert!(
                !redacted.contains(forbidden),
                "redacted stderr leaked forbidden secret {forbidden:?}: {redacted}"
            );
        }
        assert!(redacted.contains("[ERROR] launch failed"));
        assert!(redacted.contains("https://[REDACTED]@example.com/path?[REDACTED]"));
        assert!(redacted.contains("plain diagnostic: GPU process exited unexpectedly"));
    }

    #[test]
    fn redact_stderr_tail_bounds_lines_and_bytes() {
        let mut raw = String::new();
        for idx in 0..40 {
            raw.push_str(&format!("line-{idx:02}: {}\n", "x".repeat(120)));
        }
        let redacted = redact_stderr_tail(&raw).expect("non-empty tail");
        assert!(redacted.contains("line-39"));
        assert!(!redacted.contains("line-00"));
        assert!(redacted.len() <= STDERR_TAIL_MAX_BYTES + "...[truncated]".len());
        assert!(redact_stderr_tail("   \n\t\n").is_none());
    }
}
