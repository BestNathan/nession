//! Relocated from `crates/nession-agent/src/tmux/manager.rs` (#5777 M5a).

use crate::test_support::TestSession;
use anyhow::Result;
use nession_agent::tmux::cmd;
use nession_agent::tmux::manager::*;
use nession_agent::tmux::HISTORY_LIMIT_LINES;

/// The **window's own** history-limit — not the server default, and not the
/// value the option happens to hold right now.
///
/// That distinction is the whole test, and it was measured rather than
/// assumed (tmux 3.6b): with the global set to 10000, a window created
/// under it reports `#{history_limit}` 10000; after the global moves to
/// 5000 a window created then reports 5000 and the first still reports
/// 10000. So the number tracks the value **at window creation**, which is
/// exactly the property `set_history_limit_args` exists for.
///
/// `show-option -t <session> -v history-limit` cannot be used: it reports
/// the *window-local* setting, which is empty for an option that was only
/// ever set globally — measured, and the reason this reads a format
/// instead. `#{history_limit}` is the effective value.
async fn read_window_history_limit(session: &str) -> Result<String> {
    let out = cmd::global()
        .tokio()
        .args([
            "display-message",
            "-p",
            "-t",
            &format!("={session}:"),
            "#{history_limit}",
        ])
        .output()
        .await?;
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

#[tokio::test]
async fn create_session_sets_history_limit_before_the_window_exists() {
    // Skip on machines without tmux (CI covers it).
    if cmd::global().tokio().arg("-V").status().await.is_err() {
        eprintln!("tmux not available, skipping");
        return;
    }

    // `configure` is what writes the server configuration beside the
    // socket, so this test has to run it — the depth arrives through `-f`
    // on an invocation that starts a server, and a socket directory with
    // no config file is the state every other test runs in (harmlessly:
    // tmux tolerates a `-f` naming nothing).
    //
    // It is idempotent and resolves to the same socket `global()` already
    // uses, so running it here does not disturb the tests sharing this
    // process. Reddens without it, which is the point: it is the step that
    // installs the value.
    nession_agent::tmux::cmd::configure(None).expect("configure the tmux addressing");

    let mgr = SessionManager::new();
    let session = TestSession::new("history-limit");
    let name = session.name();
    let cwd = std::env::temp_dir().to_string_lossy().into_owned();

    mgr.create_session(name, 200, 60, &cwd, &[])
        .await
        .expect("create");

    let value = read_window_history_limit(name)
        .await
        .expect("show-option history-limit");
    assert_eq!(
        value,
        HISTORY_LIMIT_LINES.to_string(),
        "the window must be created with nession's depth. This reads the \
         value the window was created under, so tmux's own default here \
         means the call moved after `new-session` — where tmux documents it \
         as a no-op (#321)."
    );
    // `session` kills the tmux session on drop, panic or not.
}
