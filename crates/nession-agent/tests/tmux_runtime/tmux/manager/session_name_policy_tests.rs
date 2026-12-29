use crate::test_support::TestSession;
use nession_agent::tmux::cmd;
use nession_agent::tmux::manager::*;
use std::sync::Arc;

async fn tmux_available() -> bool {
    cmd::global()
        .tokio()
        .arg("-V")
        .stdout(std::process::Stdio::null())
        .status()
        .await
        .is_ok()
}
fn manager() -> Arc<SessionManager> {
    let state = tempfile::tempdir().unwrap();
    Arc::new(
        SessionManager::new().with_env_state_dir(Box::leak(Box::new(state)).path().to_path_buf()),
    )
}
async fn live(mgr: &SessionManager, name: &str) -> bool {
    mgr.list_sessions()
        .await
        .expect("tmux answers")
        .iter()
        .any(|s| s.name == name)
}

/// A legacy mixed-case Session stays addressable, while a new name that
/// only case-folds to it cannot be created.
#[tokio::test]
async fn a_case_variant_of_a_live_session_is_refused() {
    if !tmux_available().await {
        eprintln!("tmux not available, skipping");
        return;
    }
    let mgr = manager();
    let legacy = TestSession::new("Legacy-Session");
    let upper = legacy.name().to_string();
    let lower = upper.to_ascii_lowercase();
    assert_ne!(upper, lower, "the fixture must differ by case");

    mgr.tmux_dep()
        .ops()
        .new_session(&nession_tmux::ops::NewSession {
            name: upper.clone(),
            working_dir: "/tmp".to_string(),
            width: 80,
            height: 24,
            env: Vec::new(),
            command: Vec::new(),
        })
        .await
        .expect("the legacy Session is created through tmux directly");

    let error = mgr
        .create_session(&lower, SESSION_WIDTH, SESSION_HEIGHT, "/tmp", &[])
        .await
        .expect_err("the case variant is refused");
    let message = format!("{error:#}");
    assert!(message.contains("case-insensitive"), "{message}");
    assert!(live(&mgr, &upper).await, "the legacy Session survives");
    assert!(!live(&mgr, &lower).await, "no new Session was created");

    mgr.kill_session(&upper)
        .await
        .expect("a legacy mixed-case Session remains killable");
}

/// A valid lowercase name still creates.
#[tokio::test]
async fn a_lowercase_slug_still_creates() {
    if !tmux_available().await {
        eprintln!("tmux not available, skipping");
        return;
    }
    let mgr = manager();
    let session = TestSession::new("lowercase-policy");
    mgr.create_session(session.name(), SESSION_WIDTH, SESSION_HEIGHT, "/tmp", &[])
        .await
        .expect("a lowercase slug is created");
    assert!(live(&mgr, session.name()).await);
    mgr.kill_session(session.name()).await.ok();
}
