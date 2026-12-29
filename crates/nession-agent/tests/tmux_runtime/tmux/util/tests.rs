use crate::test_support::TestSession;
use nession_agent::tmux::manager::SessionManager;
use nession_agent::tmux::ops::TmuxDep;
use nession_agent::tmux::util::*;

#[tokio::test]
async fn capture_scrollback_fresh_session_returns_ok() {
    // A brand-new tmux session still has *some* content (shell prompt /
    // status bar), so the result is Ok(Some(…)), not Ok(None). This test
    // pins the 3-state contract: tmux success → Ok(_).
    if !check_tmux_available().await.unwrap_or(false) {
        return;
    }
    let ts = TestSession::new("preview-fresh");
    let mgr = SessionManager::new();
    mgr.create_session(ts.name(), 80, 24, "/tmp", &[])
        .await
        .expect("create session");
    let result = capture_scrollback(&TmuxDep::global(), ts.name(), 100).await;
    assert!(
        result.is_ok(),
        "expected Ok(_) for fresh session, got {result:?}"
    );
}

#[tokio::test]
async fn capture_scrollback_with_output_returns_some() {
    if !check_tmux_available().await.unwrap_or(false) {
        return;
    }
    let ts = TestSession::new("preview-output");
    let mgr = SessionManager::new();
    mgr.create_session(ts.name(), 80, 24, "/tmp", &[])
        .await
        .expect("create session");
    nession_agent::tmux::ops::TmuxDep::global()
        .ops()
        .send_keys(ts.name(), "echo hello")
        .await
        .expect("send keys");
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let result = capture_scrollback(&TmuxDep::global(), ts.name(), 100).await;
    assert!(
        matches!(result, Ok(Some(_))),
        "expected Ok(Some(_)) after output, got {result:?}"
    );
}
