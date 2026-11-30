use chrono::Utc;
use nession_server::db::Database;
use nession_server::registry::session::{SessionInfo, SessionStatus};
use tempfile::NamedTempFile;

#[tokio::test]
async fn test_database_initialization() {
    let temp_file = NamedTempFile::new().unwrap();
    let db_path = temp_file.path().to_str().unwrap();

    let db = Database::new(db_path).await.unwrap();

    // Verify tables exist
    let agents = db.list_agents().await.unwrap();
    assert_eq!(agents.len(), 0);
}

#[tokio::test]
async fn test_agent_persistence() {
    let temp_file = NamedTempFile::new().unwrap();
    let db_path = temp_file.path().to_str().unwrap();

    let db = Database::new(db_path).await.unwrap();

    // Insert agent
    db.insert_agent(nession_server::db::AgentInsert {
        agent_id: "agent_123",
        hostname: "dev-server",
        ip_address: "192.168.1.10",
        port: 8080,
        auth_token_hash: "hashed_token",
        metadata: r#"{"tmux_version": "3.3a"}"#,
        display_name: None,
        connect_url: Some("wss://agent.example.com/ws"),
        addresses: r#"[{"url":"wss://agent.example.com/ws","network_type":"tunnel","priority":30}]"#,
    })
    .await
    .unwrap();

    // Retrieve agent
    let agents = db.list_agents().await.unwrap();
    assert_eq!(agents.len(), 1);
    assert_eq!(agents[0].agent_id, "agent_123");
    assert_eq!(
        agents[0].connect_url.as_deref(),
        Some("wss://agent.example.com/ws")
    );
    assert!(agents[0].addresses.contains("tunnel"));
}

fn make_session_info(id: &str, agent: &str, name: &str) -> SessionInfo {
    SessionInfo {
        session_id: id.to_string(),
        agent_id: agent.to_string(),
        session_name: name.to_string(),
        status: SessionStatus::Active,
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
async fn test_insert_session() {
    let db = Database::new(":memory:").await.unwrap();
    let session = make_session_info("agent1:dev", "agent1", "dev");

    db.insert_session(&session, "active").await.unwrap();

    let sessions = db.list_all_sessions().await.unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].session_id, "agent1:dev");
    assert_eq!(sessions[0].agent_id, "agent1");
    assert_eq!(sessions[0].session_name, "dev");
    assert_eq!(sessions[0].status, "active");
}

#[tokio::test]
async fn test_update_session_status() {
    let db = Database::new(":memory:").await.unwrap();
    let session = make_session_info("agent1:dev", "agent1", "dev");
    db.insert_session(&session, "active").await.unwrap();

    db.update_session_status("agent1:dev", "detached")
        .await
        .unwrap();

    let sessions = db.list_all_sessions().await.unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].status, "detached");
}

#[tokio::test]
async fn test_delete_session() {
    let db = Database::new(":memory:").await.unwrap();
    let session = make_session_info("agent1:dev", "agent1", "dev");
    db.insert_session(&session, "active").await.unwrap();
    assert_eq!(db.list_all_sessions().await.unwrap().len(), 1);

    db.delete_session("agent1:dev").await.unwrap();
    assert_eq!(db.list_all_sessions().await.unwrap().len(), 0);
}

#[tokio::test]
async fn test_delete_sessions_by_agent() {
    let db = Database::new(":memory:").await.unwrap();
    db.insert_session(&make_session_info("a1:s1", "a1", "s1"), "active")
        .await
        .unwrap();
    db.insert_session(&make_session_info("a1:s2", "a1", "s2"), "active")
        .await
        .unwrap();
    db.insert_session(&make_session_info("a2:s1", "a2", "s1"), "active")
        .await
        .unwrap();
    assert_eq!(db.list_all_sessions().await.unwrap().len(), 3);

    db.delete_sessions_by_agent("a1").await.unwrap();

    let sessions = db.list_all_sessions().await.unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].agent_id, "a2");
}

#[tokio::test]
async fn test_list_all_sessions_empty() {
    let db = Database::new(":memory:").await.unwrap();
    let sessions = db.list_all_sessions().await.unwrap();
    assert_eq!(sessions.len(), 0);
}

#[tokio::test]
async fn test_list_sessions_older_than() {
    let db = Database::new(":memory:").await.unwrap();

    // Insert sessions (insert_session sets last_activity to now())
    let old_session = make_session_info("old:s1", "a1", "s1");
    db.insert_session(&old_session, "recovering").await.unwrap();
    let recent_session = make_session_info("new:s1", "a1", "s2");
    db.insert_session(&recent_session, "recovering")
        .await
        .unwrap();

    // Activity is stored in whole UTC seconds: a zero-second cutoff can
    // cross a second boundary and classify a freshly inserted row as old.
    // Use a positive age threshold well beyond this test's execution time.
    let old_sessions = db.list_sessions_older_than(3600).await.unwrap();
    assert_eq!(old_sessions.len(), 0);

    // Query with negative duration (future cutoff) - should return both
    let all_old = db.list_sessions_older_than(-3600).await.unwrap();
    assert_eq!(all_old.len(), 2);
}

#[tokio::test]
async fn test_list_sessions_older_than_excludes_non_recovering() {
    let db = Database::new(":memory:").await.unwrap();

    // Insert an old session with "active" status (should be excluded)
    let mut old_session = make_session_info("old:s1", "a1", "s1");
    old_session.last_activity = Utc::now() - chrono::Duration::hours(2);
    db.insert_session(&old_session, "active").await.unwrap();

    // Query sessions older than 1 hour
    let old_sessions = db.list_sessions_older_than(3600).await.unwrap();
    assert_eq!(old_sessions.len(), 0); // active sessions not included
}

#[tokio::test]
async fn test_insert_session_replaces_existing() {
    let db = Database::new(":memory:").await.unwrap();
    let session = make_session_info("a1:s1", "a1", "s1");
    db.insert_session(&session, "active").await.unwrap();

    // Insert again with different status
    db.insert_session(&session, "detached").await.unwrap();

    let sessions = db.list_all_sessions().await.unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].status, "detached");
}

#[tokio::test]
async fn test_update_nonexistent_session_is_noop() {
    let db = Database::new(":memory:").await.unwrap();
    // Should not error
    db.update_session_status("nonexistent", "detached")
        .await
        .unwrap();
}

#[tokio::test]
async fn test_delete_nonexistent_session_is_noop() {
    let db = Database::new(":memory:").await.unwrap();
    // Should not error
    db.delete_session("nonexistent").await.unwrap();
}

// ── Scoped Session identity (#4601) ─────────────────────────────────────────

#[tokio::test]
async fn scoped_session_identity_round_trips_and_legacy_stays_null() {
    let db = Database::new(":memory:").await.unwrap();

    let mut scoped = make_session_info("agent1:a:work:logs", "agent1", "work:logs");
    scoped.instance_id = Some("0f14a5f7-6f2e-4f4b-9a4c-2d3f6c1b8e90".to_string());
    scoped.server_instance_id = Some("srv_0123456789abcdef0123456789abcdef".to_string());
    scoped.native_session_id = Some("$42".to_string());
    db.insert_session(&scoped, "active").await.unwrap();

    let stored = db
        .get_session("agent1:a:work:logs")
        .await
        .unwrap()
        .expect("scoped session row");
    assert_eq!(stored.session_name, "work:logs");
    assert_eq!(
        stored.server_instance_id.as_deref(),
        Some("srv_0123456789abcdef0123456789abcdef")
    );
    assert_eq!(stored.native_session_id.as_deref(), Some("$42"));
    assert_eq!(
        stored.instance_id.as_deref(),
        Some("0f14a5f7-6f2e-4f4b-9a4c-2d3f6c1b8e90")
    );

    let legacy = make_session_info("agent1:legacy", "agent1", "legacy");
    db.insert_session(&legacy, "detached").await.unwrap();
    let stored = db
        .get_session("agent1:legacy")
        .await
        .unwrap()
        .expect("legacy session row");
    assert!(stored.server_instance_id.is_none());
    assert!(stored.native_session_id.is_none());

    // Reinserting the same legacy row cannot invent a scope.
    db.insert_session(&legacy, "active").await.unwrap();
    let stored = db.get_session("agent1:legacy").await.unwrap().unwrap();
    assert!(stored.server_instance_id.is_none());
    assert!(stored.native_session_id.is_none());
}

#[tokio::test]
async fn reopening_a_migrated_database_keeps_the_scope_columns() {
    let temp_file = NamedTempFile::new().unwrap();
    let db_path = temp_file.path().to_str().unwrap().to_string();

    {
        let db = Database::new(&db_path).await.unwrap();
        let mut session = make_session_info("agent1:dev", "agent1", "dev");
        session.server_instance_id = Some("srv_ffffffffffffffffffffffffffffffff".to_string());
        session.native_session_id = Some("$7".to_string());
        db.insert_session(&session, "active").await.unwrap();
    }

    // A second open re-runs the migrator against the same file. It must be a
    // no-op and the additive columns must survive.
    let db = Database::new(&db_path).await.unwrap();
    let stored = db.get_session("agent1:dev").await.unwrap().unwrap();
    assert_eq!(
        stored.server_instance_id.as_deref(),
        Some("srv_ffffffffffffffffffffffffffffffff")
    );
    assert_eq!(stored.native_session_id.as_deref(), Some("$7"));
}

#[tokio::test]
async fn the_identity_migration_is_explicitly_idempotent() {
    use nession_server::db::migration::Migrator;
    use sea_orm_migration::MigratorTrait;

    let db = Database::new(":memory:").await.unwrap();
    // `Database::new` already ran every pending migration. Running the
    // migrator again (as a second process/open would) must be a no-op and the
    // additive columns must still be present and usable.
    Migrator::up(db.connection(), None)
        .await
        .expect("first explicit up");
    Migrator::up(db.connection(), None)
        .await
        .expect("second explicit up");

    let mut session = make_session_info("agent1:idempotent", "agent1", "idempotent");
    session.server_instance_id = Some("srv_0123456789abcdef0123456789abcdef".to_string());
    session.native_session_id = Some("$1".to_string());
    db.insert_session(&session, "active").await.unwrap();
    let stored = db
        .get_session("agent1:idempotent")
        .await
        .unwrap()
        .expect("row survives");
    assert_eq!(
        stored.server_instance_id.as_deref(),
        Some("srv_0123456789abcdef0123456789abcdef")
    );
    assert_eq!(stored.native_session_id.as_deref(), Some("$1"));
}
