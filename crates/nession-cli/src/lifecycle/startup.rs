//! The parent half of the daemon readiness handshake (#1016).
//!
//! `nession agent start` and `nession server start` both run in the background
//! by re-executing themselves with `--foreground` and returning. What they
//! return *is* the answer the operator reads, so the parent has to know the
//! child reached the point of serving — not merely that `spawn` succeeded.
//!
//! It used to sleep a fixed interval and report success regardless, so a child
//! that had already died on a bad config, a taken port or an unreadable TLS
//! certificate was reported as a successful start.
//!
//! Two halves make the handshake, and they live in different crates: the child
//! announces through [`nession_common::readiness`], the parent waits here. Both
//! are shared by the agent and server paths on purpose — a second copy of this
//! wait is a second place for it to be subtly wrong about the same child.

use anyhow::Result;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

/// How long a background start waits for the child to serve.
///
/// Deliberately generous: the child opens a database, binds a socket and, for
/// an agent, composes its providers. What it must not be is *unbounded*, and
/// what it must not become is the old fixed sleep — a deadline reported as a
/// failure is a better answer than a success nobody checked.
pub const STARTUP_TIMEOUT: Duration = Duration::from_secs(30);

/// How a background start ended.
#[derive(Debug)]
pub enum Startup {
    /// The child announced it is serving.
    Serving,
    /// The child exited first — its status is the reason.
    Exited(std::process::ExitStatus),
    /// Neither happened before the deadline.
    TimedOut,
}

/// The marker this parent is watching for, and the path it names to the child.
///
/// The path carries the parent's pid, so a marker left behind by an earlier
/// start — or by a pid the OS has since recycled — cannot be mistaken for this
/// child's announcement. It is removed when the wait ends, on every path.
#[derive(Debug)]
pub struct ReadyMarker {
    path: String,
    attempt: uuid::Uuid,
}

impl ReadyMarker {
    /// A marker beside the state file, unique to this parent.
    pub fn beside_state_file(pid_file: &str) -> Self {
        let attempt = uuid::Uuid::new_v4();
        Self {
            path: format!("{pid_file}.ready.{attempt}"),
            attempt,
        }
    }

    pub(crate) fn attempt(&self) -> uuid::Uuid {
        self.attempt
    }

    /// Point `cmd` at this marker, and clear anything already at the path.
    ///
    /// Setting the variable and clearing the path belong together: a marker
    /// that already exists would be read as this child's announcement the
    /// instant the wait began, before the child had done anything at all.
    pub fn arm(&self, cmd: &mut Command) {
        let _ = fs::remove_file(&self.path);
        cmd.env("NESSION_START_ATTEMPT", self.attempt.to_string());
        cmd.env(
            nession_common::readiness::NESSION_READY_FILE_ENV,
            &self.path,
        );
    }

    pub fn startup_identity(
        &self,
        path: &str,
        pid: u32,
    ) -> Result<super::pid_file::ProcessIdentity> {
        let identity = super::pid_file::read_identity(path)?;
        anyhow::ensure!(
            identity.pid == pid && identity.attempt == Some(self.attempt),
            "readiness record does not belong to the child startup attempt"
        );
        Ok(identity)
    }

    pub fn cleanup(&self, path: &str, pid: u32) {
        if let Ok(identity) = self.startup_identity(path, pid) {
            super::pid_file::remove_start(path, &identity);
        }
    }

    /// Whether the child has announced.
    fn is_announced(&self) -> bool {
        Path::new(&self.path).exists()
    }
}

impl Drop for ReadyMarker {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Wait for the child to announce readiness, or to exit, or for the deadline.
///
/// Watching the child as well as the marker is the point: a start that only
/// waited for the marker would sit out the whole timeout on a child that died
/// immediately, and then report the timeout instead of the child's own failure.
pub async fn wait_for_ready(
    child: &mut std::process::Child,
    marker: &ReadyMarker,
    timeout: Duration,
) -> Startup {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            return Startup::Exited(status);
        }
        if marker.is_announced() {
            return Startup::Serving;
        }
        if std::time::Instant::now() >= deadline {
            return Startup::TimedOut;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// How much of a background child's stderr is kept for its failure sentence.
///
/// The reader drains the pipe continuously — a child that writes more than the
/// pipe buffer must never block the readiness wait — while only this prefix is
/// retained (#4600 SC-05).
pub const CHILD_STDERR_LIMIT: usize = 64 * 1024;

/// A background child's stderr, drained from spawn.
///
/// `stderr` must be piped. The reader starts immediately, so neither a chatty
/// child nor a child that fails after writing a lot can deadlock the parent.
pub struct ChildStderr {
    shared: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
    done: std::sync::mpsc::Receiver<Vec<u8>>,
}

/// Start draining a background child's stderr.
pub fn capture_child_stderr(child: &mut std::process::Child) -> ChildStderr {
    use std::io::Read;
    let shared = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let (sender, done) = std::sync::mpsc::channel();
    let Some(mut stderr) = child.stderr.take() else {
        let _ = sender.send(Vec::new());
        return ChildStderr { shared, done };
    };
    let sink = std::sync::Arc::clone(&shared);
    std::thread::spawn(move || {
        let mut buffer = [0u8; 8192];
        loop {
            match stderr.read(&mut buffer) {
                Ok(0) => break,
                Ok(read) => {
                    let mut sink = sink
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    let remaining = CHILD_STDERR_LIMIT.saturating_sub(sink.len());
                    let take = remaining.min(read);
                    sink.extend_from_slice(buffer.get(..take).unwrap_or_default());
                    // The rest is drained and discarded so the pipe never fills.
                }
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        let captured = sink
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let _ = sender.send(captured);
    });
    ChildStderr { shared, done }
}

impl ChildStderr {
    /// The retained stderr after the child (or its inherited pipe) closed.
    ///
    /// Bounded wait: a helper that inherited the write end can keep the pipe
    /// open after the child itself exited; a snapshot is a better answer than
    /// a stuck start.
    pub fn finish(self) -> String {
        match self
            .done
            .recv_timeout(std::time::Duration::from_millis(500))
        {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(_) => {
                let bytes = self
                    .shared
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone();
                String::from_utf8_lossy(&bytes).into_owned()
            }
        }
    }
}

/// Read a background child's captured stderr after it exited.
///
/// Background children write no terminal of their own; their failure sentence
/// is the most useful part of the parent's report, so the pipe is drained once
/// the child is known to have exited (#2869).
///
/// Bounded on purpose: a child that spawned a helper which inherited the pipe
/// could otherwise keep the read end open after the child itself is gone, and
/// the parent would hang reporting a failure. A missing detail is better than
/// a stuck start.
pub fn child_stderr(child: &mut std::process::Child) -> String {
    use std::io::Read;
    let Some(mut stderr) = child.stderr.take() else {
        return String::new();
    };
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buffer = String::new();
        let _ = stderr.read_to_string(&mut buffer);
        let _ = sender.send(buffer);
    });
    receiver
        .recv_timeout(std::time::Duration::from_millis(500))
        .unwrap_or_default()
        .trim()
        .to_string()
}

/// Kill and reap a child that missed its readiness deadline.
///
/// The parent's deadline is not permission to leave a process behind: a child
/// that never announced is not serving, and its state file must not survive as
/// a phantom daemon.
pub fn terminate(child: &mut std::process::Child) {
    let _ = child.kill();
    let _ = child.wait();
}

pub fn identity_readiness(
    path: String,
    identity: super::pid_file::ProcessIdentity,
    inherited: bool,
) -> nession_common::readiness::Readiness {
    use nession_common::readiness::Readiness;
    let marker = if inherited {
        Readiness::from_env()
    } else {
        Readiness::Unwatched
    };
    Readiness::Callback(std::sync::Arc::new(
        move || match super::pid_file::mark_serving(&path, &identity) {
            Ok(()) => marker.announce(),
            Err(error) => tracing::warn!(%error, "could not promote daemon readiness"),
        },
    ))
}

pub fn attempt_id(lock: &super::lock::LifecycleLock) -> Result<uuid::Uuid> {
    if let Some(attempt) = lock.manager_attempt() {
        Ok(attempt)
    } else if lock.inherited() {
        Ok(uuid::Uuid::parse_str(&std::env::var(
            "NESSION_START_ATTEMPT",
        )?)?)
    } else {
        Ok(uuid::Uuid::new_v4())
    }
}

#[cfg(test)]
fn announced_pid(state_file: &str) -> Result<u32> {
    Ok(super::pid_file::read_identity(state_file)?.pid)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A child that stays alive, so only the marker can end the wait.
    fn spawn_sleeper() -> std::process::Child {
        std::process::Command::new("sleep")
            .arg("30")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn sleep")
    }

    fn marker_at(path: &Path) -> ReadyMarker {
        ReadyMarker {
            attempt: uuid::Uuid::new_v4(),
            path: path.to_str().expect("utf-8 path").to_string(),
        }
    }

    #[tokio::test]
    async fn a_child_that_announces_is_serving() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("ready");
        std::fs::write(&path, "ready pid=1\n").expect("write marker");
        let marker = marker_at(&path);
        let mut child = spawn_sleeper();

        let outcome = wait_for_ready(&mut child, &marker, Duration::from_secs(5)).await;

        let _ = child.kill();
        assert!(matches!(outcome, Startup::Serving), "{outcome:?}");
    }

    /// The defect this replaces: a child that died was reported as a start.
    ///
    /// The deadline here is far longer than the child takes to die, so a
    /// `TimedOut` would mean the wait was watching the clock instead of the
    /// child — and the caller would print "check logs for status" and return
    /// success for a process that had already exited.
    #[tokio::test]
    async fn a_child_that_exits_without_announcing_reports_its_own_exit() {
        let dir = tempfile::tempdir().expect("tempdir");
        let marker = marker_at(&dir.path().join("ready"));
        let mut child = std::process::Command::new("false")
            .spawn()
            .expect("spawn false");

        let outcome = wait_for_ready(&mut child, &marker, Duration::from_secs(30)).await;

        match outcome {
            Startup::Exited(status) => assert!(
                !status.success(),
                "the child's own status must travel, not a synthesised success"
            ),
            other => panic!("expected the child's exit, not {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_child_that_never_announces_times_out() {
        let dir = tempfile::tempdir().expect("tempdir");
        let marker = marker_at(&dir.path().join("ready"));
        let mut child = spawn_sleeper();

        let outcome = wait_for_ready(&mut child, &marker, Duration::from_millis(200)).await;

        let _ = child.kill();
        assert!(matches!(outcome, Startup::TimedOut), "{outcome:?}");
    }

    /// The marker does not outlive the wait, on any outcome.
    ///
    /// It is left behind for nothing to read: the parent is the only reader, and
    /// it has stopped waiting. Leaving it would also mean a later start whose
    /// parent happened to reuse this pid would begin with the announcement
    /// already made — and `arm` clears the path for that same reason.
    #[test]
    fn the_marker_is_removed_when_the_wait_ends() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("ready");
        let marker = marker_at(&path);
        std::fs::write(&path, "ready pid=1\n").expect("write marker");

        drop(marker);

        assert!(
            !path.exists(),
            "the marker outlived the wait that watched it"
        );
    }

    /// `arm` must not leave an earlier announcement in place: a marker that
    /// already exists would read as this child's before it had done anything.
    #[test]
    fn arming_clears_a_marker_that_is_already_there() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("ready");
        let marker = marker_at(&path);
        std::fs::write(&path, "ready pid=1\n").expect("write stale marker");

        marker.arm(&mut std::process::Command::new("true"));

        assert!(
            !path.exists(),
            "a stale announcement would be read as the new child's"
        );
    }

    /// What the operator is told is the pid `stop` and `status` will act on.
    #[test]
    fn the_reported_pid_is_the_recorded_identity() {
        let dir = tempfile::tempdir().expect("tempdir");
        let state_file = dir.path().join("server.pid");
        let state_file = state_file.to_str().expect("utf-8 path");

        let written = crate::lifecycle::pid_file::write_identity(
            state_file,
            crate::lifecycle::pid_file::Component::Server,
            crate::lifecycle::pid_file::ConfigRecord::Unknown,
        )
        .expect("write identity");

        assert_eq!(
            announced_pid(state_file).expect("a recorded pid"),
            written.pid
        );
    }

    /// #4600 SC-05: a child that floods stderr must not deadlock the parent's
    /// readiness wait, and only a bounded prefix is retained.
    #[test]
    fn a_stderr_flood_is_drained_and_bounded() {
        let mut child = std::process::Command::new("sh")
            .arg("-c")
            .arg("i=0; while [ $i -lt 4000 ]; do printf 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\\n' >&2; i=$((i+1)); done")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("spawn flood");
        let stderr = capture_child_stderr(&mut child);
        let status = child.wait().expect("wait for flood");
        assert!(status.success());

        let captured = stderr.finish();
        assert!(!captured.is_empty());
        assert!(
            captured.len() <= CHILD_STDERR_LIMIT,
            "retained stderr must be bounded: {}",
            captured.len()
        );
    }

    #[test]
    fn a_child_failure_sentence_is_retained() {
        let mut child = std::process::Command::new("sh")
            .arg("-c")
            .arg("echo 'the failure sentence' >&2; exit 3")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("spawn failing child");
        let stderr = capture_child_stderr(&mut child);
        let _ = child.wait();

        assert!(stderr.finish().contains("the failure sentence"));
    }

    /// A child that announced but recorded nothing is a disagreement about which
    /// file to use, not a start to report.
    #[test]
    fn announcing_without_a_recorded_identity_is_an_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let state_file = dir.path().join("server.pid");
        let state_file = state_file.to_str().expect("utf-8 path");
        std::fs::write(state_file, "not an identity\n").expect("write junk");

        assert!(
            announced_pid(state_file).is_err(),
            "an announced start with no identity must not report a pid"
        );
    }
}
