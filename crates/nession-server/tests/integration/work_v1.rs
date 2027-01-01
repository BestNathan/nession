use nession_runtime::frame::WsFrame;
use nession_server::db::Database;
use nession_server::env::EnvService;
use nession_server::registry::{AgentRegistry, SessionRegistry};
use nession_server::server::client_registry::ClientRegistry;
use nession_server::server::command_broker::CommandBroker;
use nession_server::server::web_client_registry::WebClientRegistry;
use nession_server::server::{
    ConnectionHandler, ConnectionHandlerConfig, ConnectionHandlerDeps, HandlerAction,
};
use serde_json::{json, Value};
use std::sync::Arc;

async fn make_handler() -> anyhow::Result<(ConnectionHandler, Arc<Database>)> {
    let db = Arc::new(Database::new(":memory:").await?);
    let agent_registry = Arc::new(AgentRegistry::new(30, Arc::clone(&db)));
    let session_registry = Arc::new(SessionRegistry::new(Arc::clone(&db)));
    let command_broker = Arc::new(CommandBroker::new());
    let client_registry = Arc::new(ClientRegistry::new());
    let web_client_registry = Arc::new(WebClientRegistry::new());
    let env_service = EnvService::new(Arc::clone(&db));
    let image_manager = Arc::new(nession_server::image::ImageManager::unavailable(
        Arc::clone(&db),
        std::env::temp_dir().join(format!("nession-image-test-{}", uuid::Uuid::new_v4())),
    )?);
    let handler = ConnectionHandler::new(
        ConnectionHandlerDeps {
            agent_registry,
            session_registry,
            command_broker,
            client_registry,
            web_client_registry,
            env_service,
            image_manager,
            db: Arc::clone(&db),
            extension_tools: None,
            sandbox_policies: Arc::new(
                nession_server::sandbox_policy::SandboxPolicyCatalog::empty(),
            ),
            agy_accounts: Arc::new(nession_server::agy_accounts::AgyAccountService::new(
                Arc::clone(&db),
                Arc::new(
                    nession_server::agy_accounts::AgyMasterKey::from_bytes_for_test([0x42; 32]),
                ),
            )),
        },
        ConnectionHandlerConfig {
            server_auth: nession_protocol::TokenVerifier::new("test_token"),
            heartbeat_interval_secs: 30,
            terminal_cols: nession_common::config::DEFAULT_TERMINAL_COLS,
            terminal_web_font_size: nession_common::config::DEFAULT_TERMINAL_WEB_FONT_SIZE,
            mcp_enabled: false,
            mcp_path: "/mcp".to_string(),
        },
    );
    Ok((handler, db))
}

async fn call_handler(
    handler: &mut ConnectionHandler,
    msg_type: &str,
    payload: Value,
) -> anyhow::Result<Value> {
    let frame = WsFrame::Text(
        json!({
            "msg_type": msg_type,
            "id": uuid::Uuid::new_v4().to_string(),
            "timestamp": 1_767_000_000,
            "payload": payload,
        })
        .to_string(),
    );
    let action = handler.handle_message(frame).await?;
    match action {
        HandlerAction::Reply(Some(WsFrame::Text(text))) => {
            let envelope: Value = serde_json::from_str(&text)?;
            let got_type = envelope.get("msg_type").and_then(Value::as_str);
            anyhow::ensure!(
                got_type == Some(msg_type),
                "expected msg_type {msg_type}, got {got_type:?}"
            );
            Ok(envelope.get("payload").cloned().unwrap_or(Value::Null))
        }
        _ => anyhow::bail!("expected text reply for {msg_type}"),
    }
}

async fn authenticate(handler: &mut ConnectionHandler) -> anyhow::Result<()> {
    let auth = call_handler(
        handler,
        "server.auth",
        json!({ "auth_token": "test_token", "client_id": "test-client" }),
    )
    .await?;
    let status = auth.get("status").and_then(Value::as_str);
    anyhow::ensure!(status == Some("success"), "auth failed: {auth}");
    Ok(())
}

async fn seed_smart_session(
    db: &Database,
    agent_id: &str,
    session_id: &str,
    instance_id: &str,
    provider_id: &str,
    binding_state: &str,
    lifecycle: &str,
) -> anyhow::Result<()> {
    use sea_orm::{ConnectionTrait, DbBackend, Statement, Value as SeaValue};

    db.connection()
        .execute_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "INSERT OR REPLACE INTO session_execution_projections \
             (instance_id, agent_id, session_id, project_id, lifecycle, execution, execution_ref, \
              provider_id, provenance, updated_at_ms, last_meaningful_at_ms, \
              binding_provider_id, binding_state, binding_activity, binding_freshness, binding_updated_at_ms) \
             VALUES (?1, ?2, ?3, NULL, ?4, 'idle', NULL, \
              ?5, 'observed', 1000, 1000, \
              ?5, ?6, 'idle', 'current', 1000)",
            [
                SeaValue::from(instance_id.to_string()),
                SeaValue::from(agent_id.to_string()),
                SeaValue::from(session_id.to_string()),
                SeaValue::from(lifecycle.to_string()),
                SeaValue::from(provider_id.to_string()),
                SeaValue::from(binding_state.to_string()),
            ],
        ))
        .await?;
    Ok(())
}

#[tokio::test]
async fn work_units_reject_unauthenticated_clients() {
    let (mut handler, _db) = make_handler().await.unwrap();
    let list = call_handler(&mut handler, "server.work.list", json!({}))
        .await
        .unwrap();
    assert_eq!(list["error"], "Not authenticated");
    assert_eq!(list["works"].as_array().unwrap().len(), 0);

    let create = call_handler(
        &mut handler,
        "server.work.create",
        json!({ "title": "Unauthorized" }),
    )
    .await
    .unwrap();
    assert_eq!(create["success"], false);
    assert_eq!(create["error_kind"], "unauthorized");

    let bind = call_handler(
        &mut handler,
        "server.work.binding.create",
        json!({
            "work_ref_kind": "github_issue",
            "work_ref_key": "github.com/org/repo#1",
            "agent_id": "a1",
            "session_id": "a1:s1",
            "instance_id": "inst-1"
        }),
    )
    .await
    .unwrap();
    assert_eq!(bind["success"], false);
    assert_eq!(bind["error_kind"], "unauthorized");
}

#[tokio::test]
async fn native_work_crud_and_delete_preserve_sessions_and_external_bindings() {
    use sea_orm::{ConnectionTrait, Statement};

    let (mut handler, db) = make_handler().await.unwrap();
    authenticate(&mut handler).await.unwrap();

    db.connection()
        .execute_unprepared(
            "INSERT INTO agents (agent_id, hostname, ip_address, port, registered_at, last_heartbeat, status, auth_token_hash, metadata)
             VALUES ('agent-1', 'host-1', '127.0.0.1', 8080, 1, 1, 'online', 'hash', '{}');
             INSERT INTO sessions (session_id, agent_id, session_name, status, window_count, attached_clients, created_at, last_activity, instance_id)
             VALUES ('agent-1:dev', 'agent-1', 'dev', 'active', 1, 0, 1, 1, 'inst-1');",
        )
        .await
        .unwrap();
    seed_smart_session(
        &db,
        "agent-1",
        "agent-1:dev",
        "inst-1",
        "agy",
        "verified",
        "active",
    )
    .await
    .unwrap();

    // Create
    let created = call_handler(
        &mut handler,
        "server.work.create",
        json!({
            "title": "Initial Work",
            "description": "Line 1\nLine 2",
            "status": "open"
        }),
    )
    .await
    .unwrap();
    assert_eq!(created["success"], true, "{created}");
    let work_id = created["work"]["work_id"].as_str().unwrap().to_string();
    assert!(work_id.starts_with("work-"));

    // Update
    let updated = call_handler(
        &mut handler,
        "server.work.update",
        json!({
            "work_id": work_id,
            "title": "Updated Work",
            "description": "Revised",
            "status": "in_progress"
        }),
    )
    .await
    .unwrap();
    assert_eq!(updated["success"], true, "{updated}");
    assert_eq!(updated["work"]["title"], "Updated Work");
    assert_eq!(updated["work"]["status"], "in_progress");

    // Get + List
    let fetched = call_handler(
        &mut handler,
        "server.work.get",
        json!({ "work_id": work_id }),
    )
    .await
    .unwrap();
    assert_eq!(fetched["success"], true);
    assert_eq!(fetched["work"]["title"], "Updated Work");

    let listed = call_handler(
        &mut handler,
        "server.work.list",
        json!({ "status": "in_progress" }),
    )
    .await
    .unwrap();
    assert_eq!(listed["works"].as_array().unwrap().len(), 1);

    // Bind both native work and external GitHub issue to the same Session.
    let nb = call_handler(
        &mut handler,
        "server.work.binding.create",
        json!({
            "work_ref_kind": "native",
            "work_ref_key": work_id,
            "agent_id": "agent-1",
            "session_id": "agent-1:dev",
            "instance_id": "inst-1",
            "relation_state": "active"
        }),
    )
    .await
    .unwrap();
    assert_eq!(nb["success"], true, "{nb}");

    let gb = call_handler(
        &mut handler,
        "server.work.binding.create",
        json!({
            "work_ref_kind": "github_issue",
            "work_ref_key": "GitHub.com/Org/Repo#2541",
            "agent_id": "agent-1",
            "session_id": "agent-1:dev",
            "instance_id": "inst-1",
            "relation_state": "queued"
        }),
    )
    .await
    .unwrap();
    assert_eq!(gb["success"], true, "{gb}");
    assert_eq!(gb["binding"]["work_ref_key"], "github.com/org/repo#2541");

    // Delete native work clears only its native binding and keeps session + GitHub binding.
    let deleted = call_handler(
        &mut handler,
        "server.work.delete",
        json!({ "work_id": work_id }),
    )
    .await
    .unwrap();
    assert_eq!(deleted["success"], true, "{deleted}");
    assert_eq!(deleted["deleted_bindings_count"], 1);

    let sessions_left = db
        .connection()
        .query_one_raw(Statement::from_string(
            sea_orm::DatabaseBackend::Sqlite,
            "SELECT COUNT(*) AS cnt FROM sessions WHERE session_id = 'agent-1:dev'",
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get::<i64>("", "cnt")
        .unwrap();
    assert_eq!(sessions_left, 1);

    let remaining_bindings = call_handler(&mut handler, "server.work.binding.list", json!({}))
        .await
        .unwrap();
    let arr = remaining_bindings["bindings"].as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["work_ref_kind"], "github_issue");
}

#[tokio::test]
async fn work_bindings_validate_refs_enforce_uniqueness_and_store_dispatch_meta() {
    let (mut handler, db) = make_handler().await.unwrap();
    authenticate(&mut handler).await.unwrap();

    seed_smart_session(
        &db,
        "agent-1",
        "agent-1:dev",
        "inst-1",
        "claude-code",
        "verified",
        "active",
    )
    .await
    .unwrap();
    seed_smart_session(
        &db,
        "agent-1",
        "agent-1:dev",
        "inst-2",
        "codex",
        "verified",
        "active",
    )
    .await
    .unwrap();

    // Raw URL rejected.
    let raw_url = call_handler(
        &mut handler,
        "server.work.binding.create",
        json!({
            "work_ref_kind": "github_issue",
            "work_ref_key": "https://github.com/Org/Repo/issues/2541",
            "agent_id": "agent-1",
            "session_id": "agent-1:dev",
            "instance_id": "inst-1"
        }),
    )
    .await
    .unwrap();
    assert_eq!(raw_url["success"], false);
    assert_eq!(raw_url["error_kind"], "invalid");

    // Non-existent native work rejected.
    let missing_native = call_handler(
        &mut handler,
        "server.work.binding.create",
        json!({
            "work_ref_kind": "native",
            "work_ref_key": "work-99999999-9999-4999-8999-999999999999",
            "agent_id": "agent-1",
            "session_id": "agent-1:dev",
            "instance_id": "inst-1"
        }),
    )
    .await
    .unwrap();
    assert_eq!(missing_native["success"], false);
    assert_eq!(missing_native["error_kind"], "not_found");

    // First valid binding succeeds and normalizes key.
    let first = call_handler(
        &mut handler,
        "server.work.binding.create",
        json!({
            "work_ref_kind": "github_issue",
            "work_ref_key": "GitHub.COM/Example/Nession#2541",
            "agent_id": "agent-1",
            "session_id": "agent-1:dev",
            "instance_id": "inst-1",
            "relation_state": "queued"
        }),
    )
    .await
    .unwrap();
    assert_eq!(first["success"], true, "{first}");
    let binding_id = first["binding"]["binding_id"].as_str().unwrap().to_string();
    assert_eq!(
        first["binding"]["work_ref_key"],
        "github.com/example/nession#2541"
    );

    // Duplicate incarnation pair rejected as conflict.
    let duplicate = call_handler(
        &mut handler,
        "server.work.binding.create",
        json!({
            "work_ref_kind": "github_issue",
            "work_ref_key": "github.com/example/nession#2541",
            "agent_id": "agent-1",
            "session_id": "agent-1:dev",
            "instance_id": "inst-1"
        }),
    )
    .await
    .unwrap();
    assert_eq!(duplicate["success"], false);
    assert_eq!(duplicate["error_kind"], "conflict");

    // Different instance_id succeeds.
    let second = call_handler(
        &mut handler,
        "server.work.binding.create",
        json!({
            "work_ref_kind": "github_issue",
            "work_ref_key": "github.com/example/nession#2541",
            "agent_id": "agent-1",
            "session_id": "agent-1:dev",
            "instance_id": "inst-2",
            "relation_state": "active"
        }),
    )
    .await
    .unwrap();
    assert_eq!(second["success"], true, "{second}");

    // Update relation_state + dispatch_meta.
    let updated = call_handler(
        &mut handler,
        "server.work.binding.update",
        json!({
            "binding_id": binding_id,
            "relation_state": "active",
            "dispatch_meta": {
                "provider_id": "claude-code",
                "operation_request_id": "req_001",
                "dispatched_at": 1_767_000_123
            }
        }),
    )
    .await
    .unwrap();
    assert_eq!(updated["success"], true, "{updated}");
    assert_eq!(updated["binding"]["relation_state"], "active");
    assert_eq!(
        updated["binding"]["dispatch_meta"]["provider_id"],
        "claude-code"
    );

    // Filter by Session incarnation returns exact binding.
    let by_session = call_handler(
        &mut handler,
        "server.work.binding.list",
        json!({
            "agent_id": "agent-1",
            "session_id": "agent-1:dev",
            "instance_id": "inst-1"
        }),
    )
    .await
    .unwrap();
    let items = by_session["bindings"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["binding_id"], binding_id);

    // Delete binding.
    let deleted = call_handler(
        &mut handler,
        "server.work.binding.delete",
        json!({ "binding_id": binding_id }),
    )
    .await
    .unwrap();
    assert_eq!(deleted["success"], true);
}

#[tokio::test]
async fn work_binding_create_enforces_smart_session_invariant_and_preserves_history() {
    use sea_orm::ConnectionTrait;

    const EXPECTED_MSG: &str = "Work bindings require a Smart Session running a Coding Agent";

    let (mut handler, db) = make_handler().await.unwrap();
    authenticate(&mut handler).await.unwrap();

    db.connection()
        .execute_unprepared(
            "INSERT INTO agents (agent_id, hostname, ip_address, port, registered_at, last_heartbeat, status, auth_token_hash, metadata)
             VALUES ('agent-1', 'host-1', '127.0.0.1', 8080, 1, 1, 'online', 'hash', '{}');
             INSERT INTO sessions (session_id, agent_id, session_name, status, window_count, attached_clients, created_at, last_activity, instance_id)
             VALUES
               ('agent-1:bare', 'agent-1', 'bare', 'active', 1, 0, 1, 1, 'inst-bare'),
               ('agent-1:worker', 'agent-1', 'worker', 'active', 1, 0, 1, 1, 'inst-worker');",
        )
        .await
        .unwrap();

    // 1. Bare shell Session (no coding_agent_binding) refused fail-closed.
    let bare = call_handler(
        &mut handler,
        "server.work.binding.create",
        json!({
            "work_ref_kind": "github_issue",
            "work_ref_key": "github.com/org/repo#5879",
            "agent_id": "agent-1",
            "session_id": "agent-1:bare",
            "instance_id": "inst-bare"
        }),
    )
    .await
    .unwrap();
    assert_eq!(bare["success"], false, "{bare}");
    assert_eq!(bare["error_kind"], "invalid");
    assert_eq!(bare["error"], EXPECTED_MSG);

    // 2. Unbound, shell-provider, and terminated projections refused fail-closed.
    for (sid, inst, provider, state, lifecycle) in [
        (
            "agent-1:unbound",
            "inst-unbound",
            "claude-code",
            "unbound",
            "active",
        ),
        (
            "agent-1:unsupported",
            "inst-unsup",
            "claude-code",
            "unsupported",
            "active",
        ),
        ("agent-1:shell", "inst-shell", "shell", "verified", "active"),
        ("agent-1:dead", "inst-dead", "agy", "verified", "terminated"),
    ] {
        seed_smart_session(&db, "agent-1", sid, inst, provider, state, lifecycle)
            .await
            .unwrap();
        let reply = call_handler(
            &mut handler,
            "server.work.binding.create",
            json!({
                "work_ref_kind": "github_issue",
                "work_ref_key": "github.com/org/repo#5879",
                "agent_id": "agent-1",
                "session_id": sid,
                "instance_id": inst
            }),
        )
        .await
        .unwrap();
        assert_eq!(reply["success"], false, "{sid}: {reply}");
        assert_eq!(reply["error_kind"], "invalid", "{sid}");
        assert_eq!(reply["error"], EXPECTED_MSG, "{sid}");
    }

    // 3. Active Smart Session succeeds.
    seed_smart_session(
        &db,
        "agent-1",
        "agent-1:smart",
        "inst-smart",
        "agy",
        "verified",
        "active",
    )
    .await
    .unwrap();
    let smart = call_handler(
        &mut handler,
        "server.work.binding.create",
        json!({
            "work_ref_kind": "github_issue",
            "work_ref_key": "github.com/org/repo#5879",
            "agent_id": "agent-1",
            "session_id": "agent-1:smart",
            "instance_id": "inst-smart",
            "relation_state": "active"
        }),
    )
    .await
    .unwrap();
    assert_eq!(smart["success"], true, "{smart}");
    let smart_binding_id = smart["binding"]["binding_id"].as_str().unwrap().to_string();

    // 4. Atomic WorkerLauncher path succeeds even before a binding projection lands.
    let work_ref = nession_protocol::contracts::worker::v1::WorkerWorkRef {
        kind: nession_protocol::contracts::worker::v1::WorkerWorkRefKind::GithubIssue,
        ref_key: "github.com/org/repo#5880".to_string(),
    };
    let (_prov, receipt) =
        nession_server::worker::WorkerLauncher::record_session_provenance_and_work_binding(
            &db,
            "agent-1:worker",
            "agent-1",
            "inst-worker",
            "worker",
            "worker-1",
            1,
            Some(&work_ref),
            1_767_000_000_000,
        )
        .await
        .unwrap();
    assert!(receipt.is_some());

    // Binding via server.work.binding.create also recognizes Worker-launched Session.
    let worker_bind = call_handler(
        &mut handler,
        "server.work.binding.create",
        json!({
            "work_ref_kind": "github_issue",
            "work_ref_key": "github.com/org/repo#5879",
            "agent_id": "agent-1",
            "session_id": "agent-1:worker",
            "instance_id": "inst-worker"
        }),
    )
    .await
    .unwrap();
    assert_eq!(worker_bind["success"], true, "{worker_bind}");

    // 5. Historical binding remains readable, updatable, and unbindable after Session exits.
    db.connection()
        .execute_unprepared(
            "UPDATE session_execution_projections SET lifecycle = 'terminated' WHERE instance_id = 'inst-smart';",
        )
        .await
        .unwrap();
    let listed = call_handler(
        &mut handler,
        "server.work.binding.list",
        json!({ "session_id": "agent-1:smart", "instance_id": "inst-smart" }),
    )
    .await
    .unwrap();
    assert_eq!(listed["bindings"].as_array().unwrap().len(), 1);

    let updated = call_handler(
        &mut handler,
        "server.work.binding.update",
        json!({ "binding_id": smart_binding_id, "relation_state": "done" }),
    )
    .await
    .unwrap();
    assert_eq!(updated["success"], true, "{updated}");
    assert_eq!(updated["binding"]["relation_state"], "done");

    let deleted = call_handler(
        &mut handler,
        "server.work.binding.delete",
        json!({ "binding_id": smart_binding_id }),
    )
    .await
    .unwrap();
    assert_eq!(deleted["success"], true, "{deleted}");
}
