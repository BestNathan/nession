//! Relocated from `crates/nession-agent/src/tmux/manager.rs` (#5777 M5a).

use crate::test_support::TestSession;
use nession_agent::tmux::cmd;
use nession_agent::tmux::manager::*;
use nession_protocol::contracts::env::v1::EnvSnapshot;
use nession_protocol::contracts::env::v1::EnvSource;
use nession_protocol::contracts::env::v1::SessionEnvProfile;
use std::time::Duration;

fn profile(name: &str) -> SessionEnvProfile {
    SessionEnvProfile {
        profile: nession_protocol::contracts::env::v1::EnvFileRef {
            name: name.to_string(),
            source: EnvSource::Server,
            agent_id: None,
        },
        phase: "create".to_string(),
        content_hash: None,
    }
}

/// The initial shell — not only tmux's future-pane environment — receives
/// the binding (#170 Layer A).
///
/// The test drives the shell with `send-keys` deliberately: that is the
/// *test's* instrument for asking the process what it sees, never the
/// Agent's mechanism for changing the binding. The implementation touched
/// no terminal input to get here.
#[tokio::test]
async fn create_with_binding_applies_the_environment_to_the_initial_shell() {
    // Skip on machines without tmux; the Rust gates run where it exists.
    if cmd::global().tokio().arg("-V").status().await.is_err() {
        eprintln!("tmux not available, skipping");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mgr = SessionManager::new()
        .with_env_state_dir(dir.path().join("state"))
        .with_inherited_shell_environment(Default::default());
    let session = TestSession::new("binding-create");
    let name = session.name();
    let cwd = std::env::temp_dir().to_string_lossy().into_owned();
    let snapshots = vec![EnvSnapshot {
        name: "create.env".to_string(),
        source: EnvSource::Server,
        agent_id: None,
        vars: vec![("NS_CREATE_TEST".to_string(), "v".to_string())],
        warnings: Vec::new(),
    }];

    let outcome = mgr
        .create_session_with_binding(
            name,
            SESSION_WIDTH,
            SESSION_HEIGHT,
            &cwd,
            SessionBindingInput {
                revision: 1,
                profiles: &[profile("create.env")],
                snapshots: &snapshots,
            },
        )
        .await
        .expect("the binding is materialized at creation");
    assert!(outcome.warnings.is_empty());

    // Layer B: tmux's Session environment, which future panes inherit.
    let layer_b = mgr
        .tmux_dep()
        .ops()
        .show_environment(name, "NS_CREATE_TEST")
        .await
        .expect("tmux answers the query");
    assert_eq!(layer_b.as_deref(), Some("v"));

    // Layer A: the already-started initial shell. The shell executes the
    // line asynchronously; poll the pane until it has answered rather than
    // asserting against a fixed sleep (the shell's prompt is the event, and
    // a coverage-instrumented run makes any fixed delay a guess).
    mgr.tmux_dep()
        .ops()
        .send_keys(name, "echo \"INITIAL:$NS_CREATE_TEST\"")
        .await
        .expect("the test can ask the shell");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let mut last_text = String::new();
    loop {
        if let Ok(Some((captured, _, _))) =
            nession_agent::tmux::util::capture_scrollback(&mgr.tmux_dep(), name, 200).await
        {
            last_text = String::from_utf8_lossy(&captured).into_owned();
            if last_text.contains("INITIAL:v") {
                break;
            }
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the initial shell must have the binding, not only future panes: {last_text}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}
