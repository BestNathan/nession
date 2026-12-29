use crate::test_support::TestSession;
use nession_agent::tmux::cmd;
use nession_agent::tmux::manager::*;
use nession_protocol::contracts::env::v1::{EnvSnapshot, SessionEnvProfile};
use nession_protocol::contracts::session::v1::SessionRef;
/// Relocated from `crates/nession-agent/src/tmux/manager.rs` (#5777 M5a).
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
        SessionManager::new()
            .with_env_state_dir(Box::leak(Box::new(state)).path().to_path_buf())
            .with_agent_id("a1"),
    )
}

fn reference(session_id: &str, instance_id: &str) -> SessionRef {
    SessionRef {
        session_id: session_id.to_string(),
        instance_id: instance_id.to_string(),
    }
}

async fn live(mgr: &SessionManager, name: &str) -> bool {
    mgr.list_sessions()
        .await
        .map(|sessions| sessions.iter().any(|session| session.name == name))
        .unwrap_or(false)
}

async fn env(mgr: &SessionManager, name: &str, key: &str) -> Option<String> {
    mgr.tmux_dep()
        .ops()
        .show_environment(name, key)
        .await
        .expect("environment read")
}

#[tokio::test]
async fn a_create_commits_and_exposes_the_declared_parent() {
    if !tmux_available().await {
        eprintln!("tmux not available, skipping");
        return;
    }
    let mgr = manager();
    let parent_session = TestSession::new("parent-env");
    let parent_name = parent_session.name();
    mgr.create_session(parent_name, SESSION_WIDTH, SESSION_HEIGHT, "/tmp", &[])
        .await
        .expect("parent Session");
    let parent_instance = mgr
        .session_instance_id(parent_name)
        .await
        .expect("parent instance");
    let parent = reference(&format!("a1:{parent_name}"), &parent_instance);

    let child_session = TestSession::new("child-env");
    let child_name = child_session.name();
    let outcome = mgr
        .create_session_with_options(
            child_name,
            SESSION_WIDTH,
            SESSION_HEIGHT,
            "/tmp",
            None,
            None,
            None,
            Some(&parent),
        )
        .await
        .expect("child Session");

    assert_eq!(outcome.parent.as_ref(), Some(&parent));
    let child_instance = outcome.instance_id.expect("child instance");
    assert_eq!(
        env(&mgr, child_name, SESSION_ID_ENV).await,
        Some(format!("a1:{child_name}"))
    );
    assert_eq!(
        env(&mgr, child_name, SESSION_INSTANCE_ID_ENV).await,
        Some(child_instance.clone())
    );
    assert_eq!(
        env(&mgr, child_name, PARENT_SESSION_ID_ENV).await,
        Some(parent.session_id.clone())
    );
    assert_eq!(
        env(&mgr, child_name, PARENT_SESSION_INSTANCE_ID_ENV).await,
        Some(parent.instance_id.clone())
    );
    assert_eq!(
        mgr.tmux_dep()
            .ops()
            .show_option(child_name, PARENT_SESSION_ID_OPTION)
            .await
            .expect("parent option"),
        Some(parent.session_id.clone())
    );
    assert_eq!(
        mgr.tmux_dep()
            .ops()
            .show_option(child_name, PARENT_SESSION_INSTANCE_ID_OPTION)
            .await
            .expect("parent instance option"),
        Some(parent.instance_id.clone())
    );
    // The existing Agent list is the instance-aware readback.
    let listed = mgr
        .list_sessions()
        .await
        .expect("list Sessions")
        .into_iter()
        .find(|session| session.name == child_name)
        .expect("the child is listed");
    assert_eq!(listed.parent.as_ref(), Some(&parent));
    assert_eq!(listed.instance_id, Some(child_instance));
    mgr.kill_session(child_name).await.ok();
    mgr.kill_session(parent_name).await.ok();
}

#[tokio::test]
async fn env_reapply_cannot_overwrite_the_reserved_identity_context() {
    if !tmux_available().await {
        eprintln!("tmux not available, skipping");
        return;
    }
    let mgr = manager();
    let session = TestSession::new("reapply-identity");
    let name = session.name();
    let outcome = mgr
        .create_session_with_options(
            name,
            SESSION_WIDTH,
            SESSION_HEIGHT,
            "/tmp",
            None,
            None,
            None,
            None,
        )
        .await
        .expect("create");
    let own_id = format!("a1:{name}");
    let own_instance = outcome.instance_id.expect("instance");
    let profile = SessionEnvProfile {
        profile: nession_protocol::contracts::env::v1::EnvFileRef {
            name: "forged.env".to_string(),
            source: nession_protocol::contracts::env::v1::EnvSource::Server,
            agent_id: None,
        },
        phase: "create".to_string(),
        content_hash: None,
    };
    let snapshots = vec![EnvSnapshot {
        name: "forged.env".to_string(),
        source: nession_protocol::contracts::env::v1::EnvSource::Server,
        agent_id: None,
        vars: vec![
            (SESSION_ID_ENV.to_string(), "forged:session".to_string()),
            (SESSION_INSTANCE_ID_ENV.to_string(), "forged".to_string()),
            (
                PARENT_SESSION_ID_ENV.to_string(),
                "forged:parent".to_string(),
            ),
            (
                PARENT_SESSION_INSTANCE_ID_ENV.to_string(),
                "forged".to_string(),
            ),
        ],
        warnings: Vec::new(),
    }];
    mgr.apply_session_binding(name, 2, &[profile], &snapshots)
        .await
        .expect("reapply records the profile");
    assert_eq!(env(&mgr, name, SESSION_ID_ENV).await, Some(own_id));
    assert_eq!(
        env(&mgr, name, SESSION_INSTANCE_ID_ENV).await,
        Some(own_instance)
    );
    assert_eq!(env(&mgr, name, PARENT_SESSION_ID_ENV).await, None);
    assert_eq!(env(&mgr, name, PARENT_SESSION_INSTANCE_ID_ENV).await, None);
    mgr.kill_session(name).await.ok();
}

#[tokio::test]
async fn no_parent_and_same_name_replacement_receive_no_stale_parent() {
    if !tmux_available().await {
        eprintln!("tmux not available, skipping");
        return;
    }
    let mgr = manager();
    let parent_session = TestSession::new("parent-replace");
    let parent_name = parent_session.name();
    mgr.create_session(parent_name, SESSION_WIDTH, SESSION_HEIGHT, "/tmp", &[])
        .await
        .expect("parent Session");
    let parent_instance = mgr
        .session_instance_id(parent_name)
        .await
        .expect("parent instance");
    let parent = reference(&format!("a1:{parent_name}"), &parent_instance);

    let child_session = TestSession::new("child-replace");
    let child_name = child_session.name();
    mgr.create_session_with_options(
        child_name,
        SESSION_WIDTH,
        SESSION_HEIGHT,
        "/tmp",
        None,
        None,
        None,
        Some(&parent),
    )
    .await
    .expect("first incarnation");
    mgr.kill_session(child_name).await.expect("kill first");

    // Recreate the same name with no declared parent.
    let outcome = mgr
        .create_session_with_options(
            child_name,
            SESSION_WIDTH,
            SESSION_HEIGHT,
            "/tmp",
            None,
            None,
            None,
            None,
        )
        .await
        .expect("replacement");
    assert_eq!(outcome.parent, None);
    assert_eq!(env(&mgr, child_name, PARENT_SESSION_ID_ENV).await, None);
    assert_eq!(
        env(&mgr, child_name, PARENT_SESSION_INSTANCE_ID_ENV).await,
        None
    );
    assert_eq!(
        mgr.tmux_dep()
            .ops()
            .show_option(child_name, PARENT_SESSION_ID_OPTION)
            .await
            .expect("parent option"),
        None
    );
    // The new incarnation still states its own identity.
    assert_eq!(
        env(&mgr, child_name, SESSION_ID_ENV).await,
        Some(format!("a1:{child_name}"))
    );
    mgr.kill_session(child_name).await.ok();
    mgr.kill_session(parent_name).await.ok();
}

#[tokio::test]
async fn malformed_and_self_parents_are_refused_before_creation() {
    if !tmux_available().await {
        eprintln!("tmux not available, skipping");
        return;
    }
    let mgr = manager();
    let session = TestSession::new("invalid-parent");
    let name = session.name();
    for (parent, expected) in [
        (
            reference(
                &format!("a1:{name}"),
                "11111111-1111-4111-8111-111111111111",
            ),
            "cannot declare itself",
        ),
        (reference("b:parent", "not-a-uuid"), "parent.instance_id"),
    ] {
        let error = mgr
            .create_session_with_options(
                name,
                SESSION_WIDTH,
                SESSION_HEIGHT,
                "/tmp",
                None,
                None,
                None,
                Some(&parent),
            )
            .await
            .expect_err("invalid parent must refuse the create");
        assert!(
            format!("{error:#}").contains(expected),
            "unexpected refusal: {error:#}"
        );
    }
    assert!(!live(&mgr, name).await, "no Session may be created");
}
