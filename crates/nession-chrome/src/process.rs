//! Owned browser process and its private DevTools pipe (#5307, #5309).

use std::collections::HashMap;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream as StdUnixStream;
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::process::{Child, Command};
use tokio::sync::{broadcast, oneshot, Mutex};
use tokio::task::JoinHandle;
use tokio::time::timeout;

use crate::model::ChromeMode;

const HANDSHAKE: Duration = Duration::from_secs(10);
const CALL_TIMEOUT: Duration = Duration::from_secs(15);
const CLOSE: Duration = Duration::from_secs(4);
/// Bounded DevTools pipe frame limit (8 MiB, sufficient for PNG screenshots and AX trees).
const MESSAGE_LIMIT: usize = 8 * 1024 * 1024;
/// Bounded broadcast buffer for CDP events; slow consumers lag rather than blocking control.
const EVENT_CAPACITY: usize = 64;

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
            .stderr(Stdio::null())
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
        let child = command.spawn()?;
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
        })
    }

    pub(crate) fn cdp(&self) -> CdpHandle {
        self.handle.clone()
    }

    pub(crate) fn pid(&self) -> Option<u32> {
        self.child.id()
    }

    pub(crate) fn exited(&mut self) -> io::Result<bool> {
        self.child.try_wait().map(|status| status.is_some())
    }

    pub(crate) async fn ready(&mut self) -> io::Result<()> {
        let response = timeout(
            HANDSHAKE,
            self.handle.call("Browser.getVersion", json!({}), None),
        )
        .await??;
        if response.get("product").and_then(Value::as_str).is_none() || self.exited()? {
            return Err(invalid());
        }
        Ok(())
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
            self.child.wait().await.map(|_| ())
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
            timeout(CLOSE, self.child.wait()).await??;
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
