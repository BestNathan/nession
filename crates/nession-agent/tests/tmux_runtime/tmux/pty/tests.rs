use std::time::Instant;
const HARNESS_SOCKET_ENV: &str = "NESSION_TMUX_SOCKET";
fn harness_socket() -> Option<String> {
    std::env::var(HARNESS_SOCKET_ENV).ok()
}

use nession_agent::tmux::cmd;
use nession_agent::tmux::ops::TmuxDep;
use nession_agent::tmux::pty::*;
use std::time::Duration;

fn tmux_available() -> bool {
    cmd::global()
        .std()
        .arg("-V")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Closing an observing backend must not heal (unlink) a dead foreign
/// socket. The server is SIGKILLed so its socket file survives; the
/// ordinary teardown would run the healing detach and remove it.
#[tokio::test]
async fn observing_close_leaves_a_dead_foreign_socket() {
    use nession_agent::tmux::session::TmuxSession;
    if !tmux_available() {
        return;
    }
    let dir = tempfile::tempdir().expect("tempdir");
    let socket = dir.path().join("tmux.sock");
    let start = nession_tmux::TmuxCommand::new("tmux", &socket)
        .output_blocking(&["new-session", "-d", "-s", "foreign", "sleep", "30"])
        .expect("start fixture");
    assert!(start.status.success());
    let pid = nession_tmux::TmuxCommand::new("tmux", &socket)
        .output_blocking(&["display-message", "-p", "#{pid}"])
        .expect("fixture pid");
    let pid: u32 = String::from_utf8_lossy(&pid.stdout)
        .trim()
        .parse()
        .expect("server pid");
    let dep = TmuxDep::injected(cmd::TmuxCmd::bare("tmux", &socket));
    let (mut session, _rx) =
        PtySession::attach_observing(&dep, "foreign", 80, 24).expect("observing attach");

    // No cleanup handler runs on SIGKILL, so the socket file remains.
    unsafe { libc::kill(pid as i32, libc::SIGKILL) };
    let deadline = Instant::now() + Duration::from_secs(5);
    while nession_tmux::discover::process_identity(pid).is_some() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    session.close().await.expect("close");
    assert!(
        std::fs::symlink_metadata(&socket).is_ok(),
        "an observing teardown must not unlink a dead foreign socket"
    );
}

#[test]
fn attach_survives_when_the_agent_env_has_no_term() {
    // Regression for #633: `PtySession::attach` spawns the tmux client as
    // a child of the agent, and an agent started with an unusable $TERM
    // (CI runners export TERM=dumb or nothing; docker/systemd usually
    // have none) used to make tmux fail with "terminal does not support
    // clear" — the client died instantly and the session showed no
    // output. The pty command pins TERM=xterm-256color (cmd.rs), so
    // attach must survive even when this test process itself carries a
    // broken TERM. Locally, run it with `TERM=dumb` to exercise the CI
    // shape; CI itself runs without a usable TERM.
    let Some(_socket) = harness_socket() else {
        eprintln!("skipped: {HARNESS_SOCKET_ENV} not set (test-harness run only)");
        return;
    };
    if !tmux_available() {
        eprintln!("skipped: tmux not on PATH");
        return;
    }

    // Unique session on the harness socket — never the default one.
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let name = format!("nession_pty_noterm_{nanos:016x}");

    let created = cmd::global()
        .std()
        .args(["new-session", "-d", "-s", &name, "-x", "80", "-y", "24"])
        .status();
    assert!(
        created.is_ok_and(|s| s.success()),
        "failed to create tmux session {name} on the harness socket"
    );

    let (session, mut rx) = match PtySession::attach(&TmuxDep::global(), &name, 80, 24) {
        Ok(pair) => pair,
        Err(e) => {
            let _ = cmd::global()
                .std()
                .args(["kill-session", "-t", &format!("={name}")])
                .status();
            panic!("attach failed for session {name}: {e:#}");
        }
    };

    // A usable tmux client stays attached and error-free: with a broken
    // TERM (CI runners export TERM=dumb or nothing) the client dies right
    // after printing "terminal does not support clear", the PTY read
    // hits EOF and the channel disconnects. Collect for a grace period,
    // then require the client to still be connected.
    let deadline = Instant::now() + Duration::from_secs(1);
    let mut error_signature = false;
    let mut alive = true;
    while Instant::now() < deadline {
        match rx.try_recv() {
            Ok(chunk) => {
                let text = String::from_utf8_lossy(&chunk);
                error_signature |= text.contains("terminal does not support clear")
                    || text.contains("open terminal failed");
            }
            Err(tokio::sync::mpsc::error::TryRecvError::Empty) => {}
            Err(tokio::sync::mpsc::error::TryRecvError::Disconnected) => {
                alive = false;
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        alive,
        "tmux attach client disconnected within 1s — the child likely died \
         from an unusable TERM (see #633)"
    );
    assert!(
        !error_signature,
        "tmux attach reported a terminal error — TERM must be pinned \
         to xterm-256color (see #633)"
    );

    drop(session); // detaches the client and reaps the child
    let killed = cmd::global()
        .std()
        .args(["kill-session", "-t", &format!("={name}")])
        .status();
    assert!(
        killed.is_ok_and(|s| s.success()),
        "failed to clean up session {name}"
    );
}
