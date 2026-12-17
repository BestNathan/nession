//! Owned browser process and its private DevTools pipe.

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream as StdUnixStream;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::process::{Child, Command};
use tokio::time::timeout;

use crate::model::ChromeMode;

const HANDSHAKE: Duration = Duration::from_secs(10);
const CLOSE: Duration = Duration::from_secs(4);
const MESSAGE_LIMIT: usize = 64 * 1024;

struct Pipe {
    input: UnixStream,
    output: BufReader<UnixStream>,
    next_id: u64,
}

pub(crate) struct Process {
    child: Child,
    pipe: Pipe,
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
        Ok(Self {
            child,
            pipe: Pipe {
                input,
                output: BufReader::new(output),
                next_id: 1,
            },
        })
    }

    pub(crate) fn pid(&self) -> Option<u32> {
        self.child.id()
    }

    pub(crate) fn exited(&mut self) -> io::Result<bool> {
        self.child.try_wait().map(|status| status.is_some())
    }

    pub(crate) async fn ready(&mut self) -> io::Result<()> {
        let response =
            timeout(HANDSHAKE, self.pipe.call("Browser.getVersion", json!({}))).await??;
        if response.get("product").and_then(Value::as_str).is_none() || self.exited()? {
            return Err(invalid());
        }
        Ok(())
    }

    pub(crate) async fn stop(&mut self) -> io::Result<()> {
        if self.exited()? {
            return Ok(());
        }
        let _ = timeout(CLOSE, async {
            self.pipe.send("Browser.close", json!({})).await?;
            self.child.wait().await.map(|_| ())
        })
        .await;
        if self.exited()? {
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
        Ok(())
    }

    #[cfg(test)]
    pub(crate) async fn test_request(&mut self, method: &str, params: Value) -> io::Result<Value> {
        timeout(HANDSHAKE, self.pipe.call(method, params)).await?
    }
}

impl Pipe {
    async fn send(&mut self, method: &str, params: Value) -> io::Result<u64> {
        let id = self.next_id;
        self.next_id = id.checked_add(1).ok_or_else(invalid)?;
        let mut bytes = serde_json::to_vec(&json!({"id": id, "method": method, "params": params}))
            .map_err(io::Error::other)?;
        bytes.push(0);
        self.input.write_all(&bytes).await?;
        Ok(id)
    }

    async fn call(&mut self, method: &str, params: Value) -> io::Result<Value> {
        let id = self.send(method, params).await?;
        loop {
            let message: Value =
                serde_json::from_slice(&self.frame().await?).map_err(|_| invalid())?;
            if message.get("id").is_none() {
                continue;
            }
            if message.get("id").and_then(Value::as_u64) != Some(id) {
                return Err(invalid());
            }
            return message.get("result").cloned().ok_or_else(invalid);
        }
    }

    async fn frame(&mut self) -> io::Result<Vec<u8>> {
        let mut frame = Vec::new();
        loop {
            let bytes = self.output.fill_buf().await?;
            if bytes.is_empty() {
                return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
            }
            let delimiter = bytes.iter().position(|byte| *byte == 0);
            let count = delimiter.unwrap_or(bytes.len());
            if frame.len() + count > MESSAGE_LIMIT {
                return Err(invalid());
            }
            frame.extend_from_slice(bytes.get(..count).ok_or_else(invalid)?);
            self.output
                .consume(count + usize::from(delimiter.is_some()));
            if delimiter.is_some() {
                return Ok(frame);
            }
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
