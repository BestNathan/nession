use crate::test_support::TestSession;
use anyhow::Result;
use nession_agent::tmux::cmd;
use nession_agent::tmux::manager::*;
use std::path::PathBuf;

async fn read_window_size_option(session: &str) -> Result<String> {
    let out = cmd::global()
        .tokio()
        .args([
            "show-option",
            "-t",
            &format!("={session}:"),
            "-v",
            "window-size",
        ])
        .output()
        .await?;
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

#[tokio::test]
async fn create_session_does_not_lock_window_size() {
    // Skip on machines without tmux (CI covers it).
    if cmd::global().tokio().arg("-V").status().await.is_err() {
        eprintln!("tmux not available, skipping");
        return;
    }

    let mgr = SessionManager::new();
    let session = TestSession::new("pinned-size");
    let name = session.name();
    let cwd = std::env::temp_dir().to_string_lossy().into_owned();

    mgr.create_session(name, 200, 60, &cwd, &[])
        .await
        .expect("create");

    // window-size stays at tmux's default so the active client can drive
    // rows through the authorized resize path; the *created* size is what
    // must survive an unrelated client, which #2520 applies explicitly.
    let val = read_window_size_option(name).await.expect("show-option");
    assert!(
        val.is_empty() || val == "latest",
        "expected the dynamic window-size policy, got {val:?}"
    );
    let size = mgr
        .tmux_dep()
        .ops()
        .window_size(name)
        .await
        .expect("created window");
    assert_eq!(size, (200, 60), "the requested size must be applied");
    // `session` kills the tmux session on drop, panic or not.
}

/// #2520: a client attached to one Session must not size a new Session.
///
/// Reproduced on tmux 3.4 (Ubuntu 24.04): with the default
/// `window-size latest`, the new Session was created at the attached
/// client's 80x24 and discarded `-x 96 -y 24`. Nession's server config and
/// the explicit post-create resize are the fix; this test is the witness.
#[tokio::test]
async fn a_client_attached_elsewhere_cannot_size_a_new_session() {
    if cmd::global().tokio().arg("-V").status().await.is_err() {
        eprintln!("tmux not available, skipping");
        return;
    }

    let mgr = SessionManager::new();
    let cwd = std::env::temp_dir().to_string_lossy().into_owned();
    let anchor = TestSession::new("client-size-anchor");
    mgr.create_session(anchor.name(), 80, 24, &cwd, &[])
        .await
        .expect("create the anchor");
    // Hold a real 80x24 client on the anchor while the target is created.
    let (_client, _output) =
        nession_agent::tmux::pty::PtySession::attach(&mgr.tmux_dep(), anchor.name(), 80, 24)
            .expect("attach the anchor client");

    let target = TestSession::new("client-size-target");
    mgr.create_session(target.name(), 96, 24, &cwd, &[])
        .await
        .expect("create the target");
    let size = mgr
        .tmux_dep()
        .ops()
        .window_size(target.name())
        .await
        .expect("target window");
    assert_eq!(
        size,
        (96, 24),
        "a client attached to another Session sized the new Session"
    );
}

#[tokio::test]
async fn get_session_cwd_returns_path() {
    if cmd::global().tokio().arg("-V").status().await.is_err() {
        eprintln!("tmux not available, skipping");
        return;
    }

    let mgr = SessionManager::new();
    let session = TestSession::new("cwd");
    let name = session.name();
    let cwd = std::env::temp_dir().to_string_lossy().into_owned();

    mgr.create_session(name, 200, 60, &cwd, &[])
        .await
        .expect("create");

    let result = mgr.get_session_cwd(name).await.expect("get_session_cwd");
    // Canonicalize both paths: macOS /var is a symlink to /private/var,
    // and tmux may resolve symlinks differently from std::env::temp_dir().
    let expected = std::fs::canonicalize(&cwd).unwrap_or_else(|_| PathBuf::from(&cwd));
    let actual = std::fs::canonicalize(&result).unwrap_or_else(|_| PathBuf::from(&result));
    assert_eq!(
        actual, expected,
        "CWD should match the session's working directory"
    );
    // `session` kills the tmux session on drop, panic or not.
}
