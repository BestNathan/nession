use std::sync::Arc;

use chrono::Utc;
use nession_server::db::Database;
use nession_server::registry::session::{SessionInfo, SessionRegistry, SessionStatus};

async fn make_registry() -> anyhow::Result<SessionRegistry> {
    let db = Database::new(":memory:").await?;
    Ok(SessionRegistry::new(Arc::new(db)))
}

fn make_session(id: &str, agent: &str, name: &str, status: SessionStatus) -> SessionInfo {
    SessionInfo {
        session_id: id.to_string(),
        agent_id: agent.to_string(),
        session_name: name.to_string(),
        status,
        window_count: 1,
        attached_clients: 0,
        foreground_command: None,
        working_dir: None,
        instance_id: None,
        server_instance_id: None,
        native_session_id: None,
        metadata: None,
        activity: None,
        activity_epoch: None,
        activity_generation: 0,
        created_at: Utc::now(),
        last_activity: Utc::now(),
        parent: None,
    }
}

#[tokio::test]
async fn test_session_update() {
    let registry = make_registry().await.unwrap();

    let session = make_session(
        "agent_123:dev-work",
        "agent_123",
        "dev-work",
        SessionStatus::Active,
    );

    registry.update_session(session.clone()).await;

    let retrieved = registry.get("agent_123:dev-work").await;
    assert!(retrieved.is_some());
    assert_eq!(retrieved.unwrap().session_name, "dev-work");
}

/// A later authoritative report for the same session id replaces the durable
/// instance identity, so the Server never keeps serving the previous
/// incarnation once the Agent reports the replacement (#3399).
///
/// This is the Server half of the seam: the watcher's regression test asserts
/// the Agent emits the replacement on the `instance_id` payload field this
/// handler consumes; this test asserts the registry adopts it rather than
/// keeping A.
#[tokio::test]
async fn test_session_update_replaces_instance_identity() {
    let registry = make_registry().await.unwrap();

    let mut first = make_session("agent_123:dev", "agent_123", "dev", SessionStatus::Detached);
    first.instance_id = Some("instance-a".to_string());
    registry.update_session(first).await;

    let mut replacement =
        make_session("agent_123:dev", "agent_123", "dev", SessionStatus::Detached);
    replacement.instance_id = Some("instance-b".to_string());
    registry.update_session(replacement).await;

    let stored = registry
        .get("agent_123:dev")
        .await
        .expect("session present");
    assert_eq!(
        stored.instance_id.as_deref(),
        Some("instance-b"),
        "an authoritative update must replace the previous incarnation"
    );
}

#[tokio::test]
async fn test_list_sessions_by_agent() {
    let registry = make_registry().await.unwrap();

    let session1 = make_session(
        "agent_123:session1",
        "agent_123",
        "session1",
        SessionStatus::Active,
    );
    let session2 = make_session(
        "agent_456:session2",
        "agent_456",
        "session2",
        SessionStatus::Active,
    );

    registry.update_session(session1).await;
    registry.update_session(session2).await;

    let agent1_sessions = registry.list_by_agent("agent_123").await;
    assert_eq!(agent1_sessions.len(), 1);
    assert_eq!(agent1_sessions[0].session_name, "session1");
}

#[tokio::test]
async fn test_session_remove() {
    let registry = make_registry().await.unwrap();
    let session = make_session("agent_1:sess", "agent_1", "sess", SessionStatus::Active);
    registry.update_session(session).await;
    assert!(registry.get("agent_1:sess").await.is_some());

    registry.remove("agent_1:sess").await;
    assert!(registry.get("agent_1:sess").await.is_none());
}

#[tokio::test]
async fn test_session_remove_by_agent() {
    let registry = make_registry().await.unwrap();
    for (name, window_count) in ["s1", "s2", "s3"].iter().zip(1u32..) {
        let mut session = make_session(
            &format!("agent_x:{name}"),
            "agent_x",
            name,
            SessionStatus::Detached,
        );
        session.window_count = window_count;
        registry.update_session(session).await;
    }
    // Also add a session for another agent
    registry
        .update_session(make_session(
            "agent_y:s1",
            "agent_y",
            "s1",
            SessionStatus::Active,
        ))
        .await;

    assert_eq!(registry.list().await.len(), 4);

    registry.remove_by_agent("agent_x").await;

    let remaining = registry.list().await;
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].agent_id, "agent_y");
}

#[tokio::test]
async fn test_session_list_empty() {
    let registry = make_registry().await.unwrap();
    assert!(registry.list().await.is_empty());
}

#[tokio::test]
async fn test_session_list_by_agent_empty() {
    let registry = make_registry().await.unwrap();
    assert!(registry.list_by_agent("nobody").await.is_empty());
}

#[tokio::test]
async fn test_session_update_overwrites() {
    let registry = make_registry().await.unwrap();
    registry
        .update_session(make_session("a:s", "a", "s", SessionStatus::Detached))
        .await;

    registry
        .update_session(SessionInfo {
            status: SessionStatus::Active,
            window_count: 3,
            attached_clients: 2,
            ..make_session("a:s", "a", "s", SessionStatus::Active)
        })
        .await;

    let updated = registry.get("a:s").await.unwrap();
    assert_eq!(updated.status, SessionStatus::Active);
    assert_eq!(updated.window_count, 3);
    assert_eq!(updated.attached_clients, 2);
}

#[tokio::test]
async fn test_remove_nonexistent_session_is_noop() {
    let registry = make_registry().await.unwrap();
    registry.remove("ghost:session").await;
    // Should not panic
}

#[tokio::test]
async fn test_session_recovery_empty_db() {
    let registry = make_registry().await.unwrap();
    registry.load_from_db().await.unwrap();
    assert!(registry.list().await.is_empty());
}

#[tokio::test]
async fn test_load_from_db_with_populated_data() {
    // Create a DB with pre-populated sessions
    let db = Database::new(":memory:").await.unwrap();
    let db = Arc::new(db);

    // Insert sessions with different statuses
    let s1 = make_session("a1:s1", "a1", "s1", SessionStatus::Active);
    let s2 = make_session("a1:s2", "a1", "s2", SessionStatus::Detached);
    db.insert_session(&s1, "active").await.unwrap();
    db.insert_session(&s2, "detached").await.unwrap();

    // Create registry and load from DB
    let registry = SessionRegistry::new(db);
    registry.load_from_db().await.unwrap();

    // Verify sessions were loaded
    let sessions = registry.list().await;
    assert_eq!(sessions.len(), 2);

    // Verify status mapping
    let loaded_s1 = registry.get("a1:s1").await.unwrap();
    assert_eq!(loaded_s1.status, SessionStatus::Active);
    assert_eq!(loaded_s1.session_name, "s1");

    let loaded_s2 = registry.get("a1:s2").await.unwrap();
    assert_eq!(loaded_s2.status, SessionStatus::Detached);
    assert_eq!(loaded_s2.session_name, "s2");
}

#[tokio::test]
async fn test_load_from_db_status_mapping() {
    let db = Database::new(":memory:").await.unwrap();
    let db = Arc::new(db);

    // Insert sessions with various status strings
    let base = make_session("a:s", "a", "s", SessionStatus::Active);
    db.insert_session(&base, "active").await.unwrap();

    let base = make_session("a:d", "a", "d", SessionStatus::Detached);
    db.insert_session(&base, "detached").await.unwrap();

    let base = make_session("a:z", "a", "z", SessionStatus::Zombie);
    db.insert_session(&base, "zombie").await.unwrap();

    // Unknown status should map to Recovering
    let base = make_session("a:u", "a", "u", SessionStatus::Recovering);
    db.insert_session(&base, "unknown_status").await.unwrap();

    // Also test "recovering" status
    let base = make_session("a:r", "a", "r", SessionStatus::Recovering);
    db.insert_session(&base, "recovering").await.unwrap();

    let registry = SessionRegistry::new(db);
    registry.load_from_db().await.unwrap();

    assert_eq!(
        registry.get("a:s").await.unwrap().status,
        SessionStatus::Active
    );
    assert_eq!(
        registry.get("a:d").await.unwrap().status,
        SessionStatus::Detached
    );
    assert_eq!(
        registry.get("a:z").await.unwrap().status,
        SessionStatus::Zombie
    );
    assert_eq!(
        registry.get("a:u").await.unwrap().status,
        SessionStatus::Recovering
    );
    assert_eq!(
        registry.get("a:r").await.unwrap().status,
        SessionStatus::Recovering
    );
}

#[tokio::test]
async fn test_load_from_db_preserves_window_count_and_clients() {
    let db = Database::new(":memory:").await.unwrap();
    let db = Arc::new(db);

    let mut session = make_session("a:s", "a", "s", SessionStatus::Active);
    session.window_count = 5;
    session.attached_clients = 3;
    db.insert_session(&session, "active").await.unwrap();

    let registry = SessionRegistry::new(db);
    registry.load_from_db().await.unwrap();

    let loaded = registry.get("a:s").await.unwrap();
    assert_eq!(loaded.window_count, 5);
    assert_eq!(loaded.attached_clients, 3);
}

// ── Scoped Session identity and Activity fencing (#4601) ────────────────────

fn scoped_session(
    name: &str,
    instance: &str,
    server: Option<&str>,
    native: Option<&str>,
) -> SessionInfo {
    let mut session = make_session(&format!("a1:{name}"), "a1", name, SessionStatus::Detached);
    session.instance_id = Some(instance.to_string());
    session.server_instance_id = server.map(str::to_string);
    session.native_session_id = native.map(str::to_string);
    session
}

fn activity(state: &str) -> nession_protocol::contracts::session::v1::SessionActivityView {
    nession_protocol::contracts::session::v1::SessionActivityView {
        state: state.to_string(),
        attention: None,
        capability_id: Some("shell".to_string()),
        observed_at_ms: 1_700_000_000_000,
    }
}

#[tokio::test]
async fn a_known_scope_survives_an_inventory_frame_that_omits_it() {
    let registry = make_registry().await.unwrap();
    let scoped = scoped_session(
        "dev",
        "inc-1",
        Some("srv_0123456789abcdef0123456789abcdef"),
        Some("$42"),
    );
    registry.update_session(scoped.clone()).await;

    // A later frame for the same incarnation (a legacy/primary-only writer)
    // must not erase the verified scope.
    let mut bare = scoped.clone();
    bare.server_instance_id = None;
    bare.native_session_id = None;
    registry.update_session(bare).await;
    let stored = registry.get("a1:dev").await.expect("session");
    assert_eq!(
        stored.server_instance_id.as_deref(),
        Some("srv_0123456789abcdef0123456789abcdef")
    );
    assert_eq!(stored.native_session_id.as_deref(), Some("$42"));

    // A replacement incarnation inherits nothing.
    let mut replacement = scoped_session("dev", "inc-2", None, None);
    replacement.session_id = "a1:dev".to_string();
    registry.update_session(replacement).await;
    let stored = registry.get("a1:dev").await.expect("session");
    assert!(stored.server_instance_id.is_none());
    assert!(stored.native_session_id.is_none());
}

#[tokio::test]
async fn an_activity_level_for_another_server_scope_is_refused() {
    let registry = make_registry().await.unwrap();
    let scoped = scoped_session(
        "dev",
        "inc-1",
        Some("srv_0123456789abcdef0123456789abcdef"),
        Some("$42"),
    );
    registry.update_session(scoped).await;

    assert!(
        !registry
            .update_activity(
                "a1",
                "dev",
                nession_server::registry::session::ActivityFence {
                    instance_id: "inc-1",
                    server_instance_id: Some("srv_ffffffffffffffffffffffffffffffff"),
                },
                "epoch-1",
                1,
                activity("working"),
            )
            .await
    );
    assert!(
        registry
            .update_activity(
                "a1",
                "dev",
                nession_server::registry::session::ActivityFence {
                    instance_id: "inc-1",
                    server_instance_id: Some("srv_0123456789abcdef0123456789abcdef"),
                },
                "epoch-1",
                1,
                activity("working"),
            )
            .await
    );
    let stored = registry.get("a1:dev").await.expect("session");
    assert_eq!(stored.activity.expect("activity").state, "working");
}

#[tokio::test]
async fn a_held_activity_level_applies_only_to_its_named_server_scope() {
    let registry = make_registry().await.unwrap();
    let scope_a = "srv_0123456789abcdef0123456789abcdef";
    let scope_b = "srv_ffffffffffffffffffffffffffffffff";

    // The level arrives before the inventory row, naming scope A.
    assert!(
        !registry
            .update_activity(
                "a1",
                "dev",
                nession_server::registry::session::ActivityFence {
                    instance_id: "inc-1",
                    server_instance_id: Some(scope_a),
                },
                "epoch-1",
                1,
                activity("working"),
            )
            .await
    );

    // A row for the same name/incarnation on another server must not inherit
    // the held level.
    let other_scope = scoped_session("dev", "inc-1", Some(scope_b), Some("$7"));
    registry.update_session(other_scope).await;
    assert!(registry
        .get("a1:dev")
        .await
        .expect("session")
        .activity
        .is_none());

    // A level naming the admitted scope applies normally.
    assert!(
        registry
            .update_activity(
                "a1",
                "dev",
                nession_server::registry::session::ActivityFence {
                    instance_id: "inc-1",
                    server_instance_id: Some(scope_b),
                },
                "epoch-2",
                1,
                activity("idle"),
            )
            .await
    );
    let stored = registry.get("a1:dev").await.expect("session");
    assert_eq!(stored.activity.expect("activity").state, "idle");
}

#[tokio::test]
async fn a_half_scope_is_normalized_and_never_recombined() {
    let scope = "srv_0123456789abcdef0123456789abcdef";
    let registry = make_registry().await.unwrap();
    let mut half = scoped_session("dev", "inc-1", Some(scope), None);
    registry.update_session(half.clone()).await;
    let stored = registry.get("a1:dev").await.expect("session");
    assert!(stored.server_instance_id.is_none());
    assert!(stored.native_session_id.is_none());

    // A later full scope for the same incarnation is preserved normally...
    registry
        .update_session(scoped_session("dev", "inc-1", Some(scope), Some("$42")))
        .await;
    // ...and a later half-scope frame cannot combine with the known half.
    half.instance_id = Some("inc-1".to_string());
    half.server_instance_id = None;
    half.native_session_id = Some("$99".to_string());
    registry.update_session(half).await;
    let stored = registry.get("a1:dev").await.expect("session");
    assert_eq!(stored.server_instance_id.as_deref(), Some(scope));
    assert_eq!(
        stored.native_session_id.as_deref(),
        Some("$42"),
        "a half frame must not supply the other half"
    );
}

#[tokio::test]
async fn held_levels_are_keyed_by_scope() {
    let scope_a = "srv_0123456789abcdef0123456789abcdef";
    let scope_b = "srv_ffffffffffffffffffffffffffffffff";
    let registry = make_registry().await.unwrap();

    // Two held levels for the same incarnation but different scopes coexist;
    // admitting scope A applies A's level, not B's newer arrival.
    assert!(
        !registry
            .update_activity(
                "a1",
                "dev",
                nession_server::registry::session::ActivityFence {
                    instance_id: "inc-1",
                    server_instance_id: Some(scope_a),
                },
                "epoch-1",
                1,
                activity("working"),
            )
            .await
    );
    assert!(
        !registry
            .update_activity(
                "a1",
                "dev",
                nession_server::registry::session::ActivityFence {
                    instance_id: "inc-1",
                    server_instance_id: Some(scope_b),
                },
                "epoch-1",
                2,
                activity("idle"),
            )
            .await
    );
    registry
        .update_session(scoped_session("dev", "inc-1", Some(scope_a), Some("$42")))
        .await;
    let stored = registry.get("a1:dev").await.expect("session");
    assert_eq!(stored.activity.expect("activity").state, "working");
}

#[tokio::test]
async fn a_held_legacy_level_applies_to_a_scoped_row_but_not_the_reverse() {
    let scope = "srv_0123456789abcdef0123456789abcdef";
    let registry = make_registry().await.unwrap();

    // Legacy (no scope) held → scoped admission keeps the incarnation-only rule.
    assert!(
        !registry
            .update_activity(
                "a1",
                "dev",
                nession_server::registry::session::ActivityFence {
                    instance_id: "inc-legacy",
                    server_instance_id: None,
                },
                "epoch-1",
                1,
                activity("working"),
            )
            .await
    );
    registry
        .update_session(scoped_session(
            "dev",
            "inc-legacy",
            Some(scope),
            Some("$42"),
        ))
        .await;
    let stored = registry.get("a1:dev").await.expect("session");
    assert_eq!(stored.activity.expect("activity").state, "working");

    // Scoped held → legacy admission must not inherit it.
    let registry = make_registry().await.unwrap();
    assert!(
        !registry
            .update_activity(
                "a1",
                "dev2",
                nession_server::registry::session::ActivityFence {
                    instance_id: "inc-scoped",
                    server_instance_id: Some(scope),
                },
                "epoch-1",
                1,
                activity("idle"),
            )
            .await
    );
    let mut legacy = scoped_session("dev2", "inc-scoped", None, None);
    legacy.session_id = "a1:dev2".to_string();
    registry.update_session(legacy).await;
    let stored = registry.get("a1:dev2").await.expect("session");
    assert!(stored.activity.is_none());
}
