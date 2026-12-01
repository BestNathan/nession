//! Native discovery evidence against real, disposable tmux servers.
//!
//! Every fixture is created inside a `tempfile::tempdir()` owned by this test
//! process. The tests never address the developer's tmux server, never use a
//! standard socket directory and never touch a socket they did not create.
//! Cleanup asks the server to report its own socket path before killing it,
//! and a fixture that does not confirm is left for its tempdir to remove.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use nession_tmux::discover::{
    enumerate_socket_directory, probe, CandidateOrigin, DiscoveryBounds, ProbeResult, ProbeState,
    SocketCandidate,
};
use nession_tmux::TmuxCommand;

struct ServerFixture {
    dir: tempfile::TempDir,
    socket: PathBuf,
}

impl ServerFixture {
    fn start(name: &str) -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let socket = dir.path().join("tmux.sock");
        let output = TmuxCommand::new("tmux", &socket)
            .output_blocking(&["new-session", "-d", "-s", name, "sleep 30"])
            .expect("spawn tmux fixture");
        assert!(
            output.status.success(),
            "fixture server failed to start: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        Self { dir, socket }
    }

    fn server_pid(&self) -> u32 {
        let output = TmuxCommand::new("tmux", &self.socket)
            .output_blocking(&["display-message", "-p", "#{pid}"])
            .expect("spawn tmux query");
        String::from_utf8_lossy(&output.stdout)
            .trim()
            .parse()
            .unwrap()
    }
}

impl Drop for ServerFixture {
    fn drop(&mut self) {
        // Kill only the server that reports this fixture's own socket. A
        // mismatch means the path was reused by something else, which is not
        // ours to kill.
        let Ok(output) = TmuxCommand::new("tmux", &self.socket).output_blocking(&[
            "display-message",
            "-p",
            "#{socket_path}",
        ]) else {
            return;
        };
        if String::from_utf8_lossy(&output.stdout).trim() == self.socket.to_string_lossy() {
            let _ = TmuxCommand::new("tmux", &self.socket).output_blocking(&["kill-server"]);
        }
    }
}

fn bounds() -> DiscoveryBounds {
    DiscoveryBounds {
        max_candidates: 16,
        max_concurrent_probes: 2,
        probe_timeout: Duration::from_secs(2),
        scan_budget: Duration::from_secs(5),
    }
}

/// Probe until the live server answers, bounded.
///
/// A tmux CLI spawn can exceed one probe deadline under coverage/CI load. The
/// product's answer to a transient non-Live state is a truthful observation
/// and a later retry; the test asserts the fixture is *eventually* verified,
/// without redefining what `Live` proves (#4810).
async fn probe_until_live(candidate: &SocketCandidate) -> ProbeResult {
    let started = std::time::Instant::now();
    loop {
        let result = probe(candidate, &bounds()).await;
        if result.state == ProbeState::Live || started.elapsed() >= Duration::from_secs(10) {
            return result;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test]
async fn a_real_isolated_server_is_discovered_with_verified_identity() {
    let fixture = ServerFixture::start("discovery-probe");
    let candidate = SocketCandidate::new(fixture.socket.clone(), CandidateOrigin::Explicit);

    let result = probe_until_live(&candidate).await;
    assert_eq!(
        result.state,
        ProbeState::Live,
        "reason: {:?}",
        result.reason
    );
    let server = result.server.expect("a live probe carries an identity");
    assert_eq!(server.pid, fixture.server_pid());
    assert_eq!(server.uid, unsafe { libc::geteuid() });
    assert!(
        server.canonical_socket.ends_with("tmux.sock"),
        "canonical socket: {}",
        server.canonical_socket.display()
    );
    assert_eq!(server.reported_socket, fixture.socket);
    assert!(
        server
            .tmux_version
            .as_deref()
            .is_some_and(|v| v.starts_with("tmux") || v.starts_with('3')),
        "version: {:?}",
        server.tmux_version
    );
    assert!(server.executable.ends_with("tmux"));
    assert!(server.instance_id.as_str().starts_with("srv_"));
    assert!(result.elapsed < Duration::from_secs(5));
}

#[tokio::test]
async fn identity_is_stable_across_probes_and_aliases() {
    let fixture = ServerFixture::start("discovery-alias");
    let direct = SocketCandidate::new(fixture.socket.clone(), CandidateOrigin::Explicit);
    let first = probe_until_live(&direct).await;
    let second = probe_until_live(&direct).await;
    assert_eq!(first.state, ProbeState::Live);
    assert_eq!(second.state, ProbeState::Live);
    let first = first.server.expect("first identity");
    let second = second.server.expect("second identity");
    assert_eq!(first.instance_id, second.instance_id);

    // A parent-directory alias resolves to the same canonical socket and the
    // same server identity. The final component is not a symlink.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let alias_dir = fixture.dir.path().join("alias");
        symlink(fixture.dir.path(), &alias_dir).expect("symlink parent");
        let alias = SocketCandidate::new(alias_dir.join("tmux.sock"), CandidateOrigin::Explicit);
        let aliased = probe_until_live(&alias).await;
        assert_eq!(
            aliased.state,
            ProbeState::Live,
            "reason: {:?}",
            aliased.reason
        );
        assert_eq!(
            aliased.server.expect("alias identity").instance_id,
            first.instance_id
        );
    }
}

#[tokio::test]
async fn a_stale_socket_is_reported_absent_and_left_untouched() {
    let dir = tempfile::tempdir().expect("tempdir");
    let socket = dir.path().join("tmux.sock");
    // Bind then drop: the file remains and answers ECONNREFUSED, the shape a
    // SIGKILLed server leaves behind.
    drop(std::os::unix::net::UnixListener::bind(&socket).expect("bind"));
    let candidate = SocketCandidate::new(socket.clone(), CandidateOrigin::Explicit);

    let result = probe(&candidate, &bounds()).await;
    assert_eq!(
        result.state,
        ProbeState::NotListening,
        "reason: {:?}",
        result.reason
    );
    assert!(result.is_confirmed_absent());
    assert!(
        std::fs::symlink_metadata(&socket).is_ok(),
        "observation must not unlink a stale socket it does not own"
    );
}

#[tokio::test]
async fn a_missing_candidate_is_absent_and_nothing_is_created() {
    let dir = tempfile::tempdir().expect("tempdir");
    let nested = dir.path().join("not-created");
    let socket = nested.join("tmux.sock");
    let candidate = SocketCandidate::new(socket.clone(), CandidateOrigin::Explicit);

    let result = probe(&candidate, &bounds()).await;
    assert_eq!(
        result.state,
        ProbeState::NotListening,
        "reason: {:?}",
        result.reason
    );
    assert!(
        !nested.exists(),
        "observation must not create a socket directory"
    );
    assert!(!socket.exists(), "observation must not start a server");
    assert_eq!(
        std::fs::read_dir(dir.path()).expect("read_dir").count(),
        0,
        "observation must not write a server configuration"
    );
}

#[tokio::test]
async fn a_relative_or_symlinked_candidate_is_rejected_before_probing() {
    let relative = SocketCandidate::new("relative/tmux.sock", CandidateOrigin::Explicit);
    assert_eq!(
        probe(&relative, &bounds()).await.state,
        ProbeState::Rejected
    );

    let dir = tempfile::tempdir().expect("tempdir");
    let real = dir.path().join("real.sock");
    let _listener = std::os::unix::net::UnixListener::bind(&real).expect("bind");
    let link = dir.path().join("alias.sock");
    std::os::unix::fs::symlink(&real, &link).expect("symlink");
    let candidate = SocketCandidate::new(link, CandidateOrigin::Explicit);
    assert_eq!(
        probe(&candidate, &bounds()).await.state,
        ProbeState::Rejected
    );
}

#[tokio::test]
async fn socket_directories_are_enumerated_without_recursion() {
    let fixture = ServerFixture::start("discovery-enumerate");
    let sockets = enumerate_socket_directory(fixture.dir.path(), 8).expect("enumerate");
    assert_eq!(sockets, vec![fixture.socket.clone()]);
    // The server configuration is not a socket and a nested directory is not
    // descended into.
    std::fs::create_dir(fixture.dir.path().join("nested")).expect("mkdir");
    let nested_socket = fixture.dir.path().join("nested").join("tmux.sock");
    let _listener = std::os::unix::net::UnixListener::bind(&nested_socket).expect("bind");
    let sockets = enumerate_socket_directory(fixture.dir.path(), 8).expect("enumerate");
    assert_eq!(sockets, vec![fixture.socket.clone()]);
}

/// Observation-mode operations never heal or unlink a stale socket.
///
/// An external attach uses these forms for capture, size and the pre-attach
/// resize; a failed query must stay a failure, not removal of someone else's
/// socket (#4601).
#[tokio::test]
async fn observing_operations_leave_a_stale_socket_untouched() {
    let dir = tempfile::tempdir().expect("tempdir");
    let socket = dir.path().join("tmux.sock");
    drop(std::os::unix::net::UnixListener::bind(&socket).expect("bind"));
    let ops = nession_tmux::TmuxOps::new(TmuxCommand::new("tmux", &socket)).with_timeouts(
        Duration::from_secs(2),
        Duration::from_secs(2),
        Duration::from_secs(2),
    );

    assert!(ops.capture_pane_observing("$0", 10).await.is_err());
    assert!(ops.window_size_observing("$0").await.is_err());
    assert!(ops.resize_window_observing("$0", 80, 24).await.is_err());
    assert!(
        ops.detach_client_by_pid_observing(1).await.is_err(),
        "no client answers on a stale socket"
    );
    assert!(
        ops.detach_client_by_pid_blocking_observing(1).is_err(),
        "the blocking observing detach reports the same failure"
    );
    assert!(
        std::fs::symlink_metadata(&socket).is_ok(),
        "an observing operation must not unlink a socket it does not own"
    );
}

#[tokio::test]
async fn a_probe_never_heals_a_stale_socket_by_spawning_a_server() {
    // A path that once held a server but has no listener must stay absent:
    // the probe must not start a server and must not create the directory.
    let dir = tempfile::tempdir().expect("tempdir");
    let socket = dir.path().join("tmux.sock");
    drop(std::os::unix::net::UnixListener::bind(&socket).expect("bind"));
    let before = std::fs::symlink_metadata(&socket).expect("metadata").ino();
    let candidate = SocketCandidate::new(socket.clone(), CandidateOrigin::Explicit);
    let result = probe(&candidate, &bounds()).await;
    assert_eq!(result.state, ProbeState::NotListening);
    let after = std::fs::symlink_metadata(&socket).expect("metadata").ino();
    assert_eq!(before, after, "the stale socket inode must be unchanged");
}

#[cfg(unix)]
use std::os::unix::fs::MetadataExt;

#[test]
fn a_bounded_pass_does_not_lose_an_unprobed_candidate() {
    // The bounds type itself only validates; the Agent applies coverage. This
    // test pins the contract that a zero budget is refused rather than
    // silently treating every candidate as absent.
    let mut invalid_timeout = bounds();
    invalid_timeout.probe_timeout = Duration::ZERO;
    assert!(invalid_timeout.validate().is_err());
    let mut invalid_budget = bounds();
    invalid_budget.scan_budget = Duration::ZERO;
    assert!(invalid_budget.validate().is_err());
}

#[test]
fn a_path_that_is_not_a_socket_is_not_enumerated() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("nession.conf"), b"x").expect("write");
    assert!(enumerate_socket_directory(dir.path(), 8)
        .expect("enum")
        .is_empty());
}

fn _assert_path(_: &Path) {}
