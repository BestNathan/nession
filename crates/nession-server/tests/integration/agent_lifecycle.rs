//! #5660 source-aligned integration tests: Agent lifecycle management,
//! non-cascading CAS removal, blocker enforcement, fail-closed legacy delete,
//! durable tombstones surviving restart, idempotency, explicit re-enrollment,
//! and secret-free audit evidence.

use std::sync::Arc;

use chrono::Utc;
use nession_protocol::contracts::agent::v1::AgentMetadata;
use nession_runtime::frame::WsFrame;
use nession_server::db::Database;
use nession_server::env::EnvService;
use nession_server::registry::agent::{AgentInfo, AgentRegistry, AgentStatus};
use nession_server::registry::session::{SessionInfo, SessionRegistry, SessionStatus};
use nession_server::server::client_registry::ClientRegistry;
use nession_server::server::command_broker::CommandBroker;
use nession_server::server::{
    ConnectionHandler, ConnectionHandlerConfig, ConnectionHandlerDeps, HandlerAction,
    WebClientRegistry,
};
use sea_orm::{ConnectionTrait, Statement};
use serde_json::{json, Value};

const AGENT_ID: &str = "lifecycle-agent-1";

struct Fixture {
    db_dir: tempfile::TempDir,
    db: Arc<Database>,
    agents: Arc<AgentRegistry>,
    sessions: Arc<SessionRegistry>,
    env: Arc<EnvService>,
    web: Arc<WebClientRegistry>,
    broker: Arc<CommandBroker>,
}

fn config() -> ConnectionHandlerConfig {
    ConnectionHandlerConfig {
        server_auth: nession_protocol::TokenVerifier::new("secret"),
        heartbeat_interval_secs: 30,
        terminal_cols: nession_common::config::DEFAULT_TERMINAL_COLS,
        terminal_web_font_size: nession_common::config::DEFAULT_TERMINAL_WEB_FONT_SIZE,
        mcp_enabled: false,
        mcp_path: "/mcp".to_string(),
    }
}

impl Fixture {
    async fn new() -> anyhow::Result<Self> {
        let db_dir = tempfile::tempdir()?;
        let db_path = db_dir
            .path()
            .join("server.db")
            .to_string_lossy()
            .into_owned();
        let db = Arc::new(Database::new(&db_path).await?);
        Ok(Self {
            db_dir,
            agents: Arc::new(AgentRegistry::new(1, Arc::clone(&db))),
            sessions: Arc::new(SessionRegistry::new(Arc::clone(&db))),
            env: EnvService::new(Arc::clone(&db)),
            web: Arc::new(WebClientRegistry::new()),
            broker: Arc::new(CommandBroker::new()),
            db,
        })
    }

    fn deps(&self) -> anyhow::Result<ConnectionHandlerDeps> {
        Ok(ConnectionHandlerDeps {
            agent_registry: Arc::clone(&self.agents),
            session_registry: Arc::clone(&self.sessions),
            command_broker: Arc::clone(&self.broker),
            client_registry: Arc::new(ClientRegistry::new()),
            web_client_registry: Arc::clone(&self.web),
            env_service: Arc::clone(&self.env),
            image_manager: Arc::new(nession_server::image::ImageManager::unavailable(
                Arc::clone(&self.db),
                self.db_dir.path().join("images"),
            )?),
            db: Arc::clone(&self.db),
            extension_tools: None,
            sandbox_policies: Arc::new(
                nession_server::sandbox_policy::SandboxPolicyCatalog::empty(),
            ),
            agy_accounts: Arc::new(nession_server::agy_accounts::AgyAccountService::new(
                Arc::clone(&self.db),
                Arc::new(
                    nession_server::agy_accounts::AgyMasterKey::from_bytes_for_test([0x42; 32]),
                ),
            )),
        })
    }

    fn raw_client(&self) -> anyhow::Result<ConnectionHandler> {
        Ok(ConnectionHandler::new(self.deps()?, config()))
    }

    async fn client(&self) -> anyhow::Result<ConnectionHandler> {
        let mut h = self.raw_client()?;
        let reply = parse_reply(
            h.handle_message(msg(
                "server.auth",
                json!({ "auth_token": "secret", "client_id": "owner-browser" }),
            ))
            .await?,
        )?;
        assert_eq!(
            reply
                .get("payload")
                .and_then(|p| p.get("status"))
                .and_then(Value::as_str),
            Some("success")
        );
        Ok(h)
    }

    fn agent_conn(&self) -> anyhow::Result<ConnectionHandler> {
        self.raw_client()
    }

    async fn register_and_go_offline(&self, agent_id: &str) -> anyhow::Result<(u64, u64)> {
        let mut agent = self.agent_conn()?;
        let reply = parse_reply(
            agent
                .handle_message(msg("server.agent.register", register_payload(agent_id)))
                .await?,
        )?;
        assert_eq!(
            reply
                .get("payload")
                .and_then(|p| p.get("status"))
                .and_then(Value::as_str),
            Some("accepted"),
            "{reply}"
        );
        let mut aged = self
            .agents
            .get(agent_id)
            .await
            .ok_or_else(|| anyhow::anyhow!("agent {agent_id} missing after register"))?;
        aged.last_heartbeat = Utc::now() - chrono::Duration::seconds(60);
        let rev = aged.registry_revision;
        let gen = aged.connectivity_generation;
        self.agents.register(aged).await;
        let _ = self.agents.check_offline_agents().await;
        assert_eq!(
            self.agents.get(agent_id).await.map(|a| a.status),
            Some(AgentStatus::Offline)
        );
        Ok((rev, gen))
    }
}

fn msg(msg_type: &str, payload: Value) -> WsFrame {
    WsFrame::Text(
        json!({
            "msg_type": msg_type,
            "id": format!("req-{}", uuid::Uuid::new_v4()),
            "timestamp": 1_700_000_000u64,
            "payload": payload,
        })
        .to_string(),
    )
}

fn parse_reply(action: HandlerAction) -> anyhow::Result<Value> {
    match action {
        HandlerAction::Reply(Some(WsFrame::Text(text))) => Ok(serde_json::from_str(&text)?),
        _ => anyhow::bail!("expected text reply"),
    }
}

fn register_payload(agent_id: &str) -> Value {
    json!({
        "agent_id": agent_id,
        "hostname": format!("{agent_id}.internal"),
        "ip_address": "10.0.0.10",
        "port": 19091,
        "auth_token": "secret",
        "agent_token": "inbound-secret-token-never-audited",
        "metadata": {
            "tmux_version": "3.5a",
            "os_version": "Linux",
            "nession_version": "1.6.0",
            "image_tag": "test"
        },
        "protocol_manifest": {
            "provider": agent_id,
            "protocols": {
                "agent.session.list": { "versions": [1], "wire": ["agent.session.list"] }
            }
        }
    })
}

fn dummy_agent_info(agent_id: &str) -> AgentInfo {
    let now = Utc::now();
    AgentInfo {
        agent_id: agent_id.to_string(),
        hostname: format!("{agent_id}.internal"),
        ip_address: "10.0.0.1".to_string(),
        port: 19091,
        display_name: Some("Retired Box".to_string()),
        connect_url: None,
        addresses: vec![],
        registered_at: now,
        last_heartbeat: now,
        status: AgentStatus::Offline,
        metadata: AgentMetadata {
            tmux_version: "3.5a".to_string(),
            os_version: "Linux".to_string(),
            nession_version: "1.6.0".to_string(),
            image_tag: "test".to_string(),
            architecture: "x86_64".to_string(),
            os: "linux".to_string(),
            variant: None,
        },
        session_count: 0,
        active_sessions: 0,
        protocol_manifest: None,
        agent_token: None,
        probe_generation: 0,
        offline_generation: 0,
        registry_revision: 0,
        connectivity_generation: 0,
    }
}

#[tokio::test]
async fn sc03_unreferenced_offline_agent_removed_durably_history_preserved_and_idempotent(
) -> anyhow::Result<()> {
    let f = Fixture::new().await?;
    let (rev, gen) = f.register_and_go_offline(AGENT_ID).await?;

    // Historical event record under this agent_id must survive removal.
    f.db.connection()
        .execute_raw(Statement::from_sql_and_values(
            f.db.connection().get_database_backend(),
            "INSERT INTO session_events \
             (offset, event_id, content_hash, agent_id, session_id, instance_id, event_type, source_json, \
              occurred_at_ms, recorded_at_ms, detail_json) \
             VALUES (1, 'evt-1', 'hash-1', ?1, 's1', 'inst-1', 'note', '{}', 1000, 1000, '{}')",
            vec![sea_orm::Value::from(AGENT_ID.to_string())],
        ))
        .await?;

    let mut client = f.client().await?;
    let preview = parse_reply(
        client
            .handle_message(msg(
                "server.agent.remove.preview",
                json!({ "agent_id": AGENT_ID }),
            ))
            .await?,
    )?;
    assert_eq!(preview["payload"]["permitted"], true, "{preview}");
    assert_eq!(preview["payload"]["registry_revision"], rev);
    assert_eq!(preview["payload"]["connectivity_generation"], gen);

    let key = "idem-remove-001";
    let removed = parse_reply(
        client
            .handle_message(msg(
                "server.agent.remove",
                json!({
                    "agent_id": AGENT_ID,
                    "expected_revision": rev,
                    "expected_connectivity_generation": gen,
                    "idempotency_key": key,
                }),
            ))
            .await?,
    )?;
    assert_eq!(removed["payload"]["success"], true, "{removed}");
    assert_eq!(removed["payload"]["replayed"], false);
    assert_eq!(removed["payload"]["committed_revision"], rev + 1);
    assert!(f.agents.get(AGENT_ID).await.is_none());

    // Idempotent replay returns exact same outcome with replayed=true.
    let replayed = parse_reply(
        client
            .handle_message(msg(
                "server.agent.remove",
                json!({
                    "agent_id": AGENT_ID,
                    "expected_revision": rev,
                    "expected_connectivity_generation": gen,
                    "idempotency_key": key,
                }),
            ))
            .await?,
    )?;
    assert_eq!(replayed["payload"]["success"], true, "{replayed}");
    assert_eq!(replayed["payload"]["replayed"], true);
    assert_eq!(replayed["payload"]["committed_revision"], rev + 1);

    // Historical event row preserved.
    let evt_count: i64 =
        f.db.connection()
            .query_one_raw(Statement::from_sql_and_values(
                f.db.connection().get_database_backend(),
                "SELECT COUNT(*) AS cnt FROM session_events WHERE agent_id = ?1",
                vec![sea_orm::Value::from(AGENT_ID.to_string())],
            ))
            .await?
            .unwrap()
            .try_get("", "cnt")?;
    assert_eq!(evt_count, 1, "historical session_events must be preserved");

    // Audit log records actor/outcome with zero secrets.
    let audits = f.db.list_agent_lifecycle_audit(AGENT_ID).await?;
    assert!(audits
        .iter()
        .any(|a| a.outcome == "committed" && a.actor == "owner-browser"));
    assert!(audits.iter().any(|a| a.outcome == "idempotent_replay"));
    for a in &audits {
        assert!(!a.detail.contains("inbound-secret-token-never-audited"));
        assert!(!a.detail.contains("secret"));
    }

    Ok(())
}

#[tokio::test]
async fn sc04_sessions_attention_projects_timers_and_dispatches_block_without_cascade(
) -> anyhow::Result<()> {
    let f = Fixture::new().await?;
    let (rev, gen) = f.register_and_go_offline(AGENT_ID).await?;
    let backend = f.db.connection().get_database_backend();

    // Active/unknown Session in registry
    f.sessions
        .update_session(SessionInfo {
            session_id: format!("{AGENT_ID}:work"),
            agent_id: AGENT_ID.to_string(),
            session_name: "work".to_string(),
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
        })
        .await;
    // Unresolved attention request (Decision #4)
    f.db.connection()
        .execute_raw(Statement::from_sql_and_values(
            backend,
            "INSERT INTO session_attention_requests \
             (instance_id, attention_ref, agent_id, session_id, source_json, reason, severity, title, summary, revision, created_at_ms, updated_at_ms, status) \
             VALUES ('inst-1', 'att-1', ?1, 's1', '{}', 'input_required', 'urgent', 'Approve', 'Waiting', 1, 1, 1, 'pending')",
            vec![sea_orm::Value::from(AGENT_ID.to_string())],
        ))
        .await?;
    // Project Location reference
    f.db.connection()
        .execute_raw(Statement::from_sql_and_values(
            backend,
            "INSERT INTO projects (project_id, name, locations_json, created_at, updated_at) \
             VALUES ('p1', 'core', ?1, 1, 1)",
            vec![sea_orm::Value::from(format!(
                "[{{\"agent_id\":\"{AGENT_ID}\",\"path\":\"/srv/core\"}}]"
            ))],
        ))
        .await?;
    f.db.connection()
        .execute_raw(Statement::from_sql_and_values(
            backend,
            "INSERT INTO project_locations \
             (location_id, project_id, name, is_default, kind, agent_id, path, workspace_id, managed_config_json, checkout_policy_json, created_at, updated_at) \
             VALUES ('loc-00000000-0000-4000-8000-000000000001', 'p1', 'core', 1, 'existing', ?1, '/srv/core', NULL, NULL, '{}', 1, 1)",
            vec![sea_orm::Value::from(AGENT_ID.to_string())],
        ))
        .await?;
    // Timer assignment
    f.db.connection()
        .execute_raw(Statement::from_sql_and_values(
            backend,
            "INSERT INTO timer_assignments \
             (timer_id, agent_id, epoch, desired_revision, deployment_status, updated_at_ms) \
             VALUES ('timer-1', ?1, 1, 1, 'pending', 1)",
            vec![sea_orm::Value::from(AGENT_ID.to_string())],
        ))
        .await?;
    // Pending create dispatch
    f.db.connection()
        .execute_raw(Statement::from_sql_and_values(
            backend,
            "INSERT INTO session_create_attempts \
             (attempt_id, intent_hash, agent_id, command_id, effective_hash, binding_baseline, bindings_committed, outcome) \
             VALUES ('attempt-1', 'ih', ?1, 'cmd-1', 'eh', '{}', 0, NULL)",
            vec![sea_orm::Value::from(AGENT_ID.to_string())],
        ))
        .await?;

    let mut client = f.client().await?;
    let preview = parse_reply(
        client
            .handle_message(msg(
                "server.agent.remove.preview",
                json!({ "agent_id": AGENT_ID }),
            ))
            .await?,
    )?;
    assert_eq!(preview["payload"]["permitted"], false, "{preview}");
    let kinds: Vec<&str> = preview["payload"]["blockers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["kind"].as_str().unwrap())
        .collect();
    assert!(kinds.contains(&"session"), "{kinds:?}");
    assert!(kinds.contains(&"attention"), "{kinds:?}");
    assert!(kinds.contains(&"project_location"), "{kinds:?}");
    assert!(kinds.contains(&"timer"), "{kinds:?}");
    assert!(kinds.contains(&"pending_dispatch"), "{kinds:?}");

    let removed = parse_reply(
        client
            .handle_message(msg(
                "server.agent.remove",
                json!({
                    "agent_id": AGENT_ID,
                    "expected_revision": rev,
                    "expected_connectivity_generation": gen,
                    "idempotency_key": "blocked-attempt",
                }),
            ))
            .await?,
    )?;
    assert_eq!(removed["payload"]["success"], false);
    assert_eq!(removed["payload"]["code"], "blockers_present");
    // No cascade: Agent and Session remain intact.
    assert!(f.agents.get(AGENT_ID).await.is_some());
    assert!(f.sessions.get(&format!("{AGENT_ID}:work")).await.is_some());
    Ok(())
}

#[tokio::test]
async fn sc05_legacy_delete_fails_closed_stale_cas_tombstone_survives_restart_and_explicit_reenroll(
) -> anyhow::Result<()> {
    let f = Fixture::new().await?;
    let (rev, gen) = f.register_and_go_offline(AGENT_ID).await?;

    // Unauthenticated rejected
    let mut unauth = f.raw_client()?;
    let unauth_reply = parse_reply(
        unauth
            .handle_message(msg("server.agent.get", json!({ "agent_id": AGENT_ID })))
            .await?,
    )?;
    assert_eq!(unauth_reply["payload"]["code"], "not_authenticated");

    let mut client = f.client().await?;
    // Legacy server.agent.delete fails closed (Decision #1)
    let legacy = parse_reply(
        client
            .handle_message(msg("server.agent.delete", json!({ "agent_id": AGENT_ID })))
            .await?,
    )?;
    assert_eq!(legacy["payload"]["success"], false, "{legacy}");
    assert_eq!(legacy["payload"]["code"], "legacy_delete_disabled");
    assert!(f.agents.get(AGENT_ID).await.is_some());

    // Stale revision rejected
    let stale_rev = parse_reply(
        client
            .handle_message(msg(
                "server.agent.remove",
                json!({
                    "agent_id": AGENT_ID,
                    "expected_revision": rev + 99,
                    "expected_connectivity_generation": gen,
                    "idempotency_key": "stale-rev-key",
                }),
            ))
            .await?,
    )?;
    assert_eq!(stale_rev["payload"]["code"], "stale_revision");

    // Stale connectivity generation rejected
    let stale_gen = parse_reply(
        client
            .handle_message(msg(
                "server.agent.remove",
                json!({
                    "agent_id": AGENT_ID,
                    "expected_revision": rev,
                    "expected_connectivity_generation": gen + 99,
                    "idempotency_key": "stale-gen-key",
                }),
            ))
            .await?,
    )?;
    assert_eq!(
        stale_gen["payload"]["code"],
        "stale_connectivity_generation"
    );

    // Commit removal -> durable tombstone
    let removed = parse_reply(
        client
            .handle_message(msg(
                "server.agent.remove",
                json!({
                    "agent_id": AGENT_ID,
                    "expected_revision": rev,
                    "expected_connectivity_generation": gen,
                    "idempotency_key": "commit-key",
                }),
            ))
            .await?,
    )?;
    assert_eq!(removed["payload"]["success"], true, "{removed}");

    // Simulate Server restart against the SAME SQLite file.
    let db_path = f
        .db_dir
        .path()
        .join("server.db")
        .to_string_lossy()
        .into_owned();
    let restarted_db = Arc::new(Database::new(&db_path).await?);
    let restarted_agents = Arc::new(AgentRegistry::new(1, Arc::clone(&restarted_db)));
    restarted_agents.load_from_db().await?;
    assert!(restarted_agents.get(AGENT_ID).await.is_none());

    let mut restarted_client = ConnectionHandler::new(
        ConnectionHandlerDeps {
            agent_registry: Arc::clone(&restarted_agents),
            session_registry: Arc::new(SessionRegistry::new(Arc::clone(&restarted_db))),
            command_broker: Arc::new(CommandBroker::new()),
            client_registry: Arc::new(ClientRegistry::new()),
            web_client_registry: Arc::new(WebClientRegistry::new()),
            env_service: EnvService::new(Arc::clone(&restarted_db)),
            image_manager: Arc::new(nession_server::image::ImageManager::unavailable(
                Arc::clone(&restarted_db),
                f.db_dir.path().join("images2"),
            )?),
            db: Arc::clone(&restarted_db),
            extension_tools: None,
            sandbox_policies: Arc::new(
                nession_server::sandbox_policy::SandboxPolicyCatalog::empty(),
            ),
            agy_accounts: Arc::new(nession_server::agy_accounts::AgyAccountService::new(
                Arc::clone(&restarted_db),
                Arc::new(
                    nession_server::agy_accounts::AgyMasterKey::from_bytes_for_test([0x42; 32]),
                ),
            )),
        },
        config(),
    );
    let _ = restarted_client
        .handle_message(msg(
            "server.auth",
            json!({ "auth_token": "secret", "client_id": "owner-restarted" }),
        ))
        .await?;

    // Tombstone survives restart and is readable via server.agent.get.
    let got = parse_reply(
        restarted_client
            .handle_message(msg("server.agent.get", json!({ "agent_id": AGENT_ID })))
            .await?,
    )?;
    assert!(got["payload"]["agent"].is_null());
    assert_eq!(got["payload"]["tombstone"]["agent_id"], AGENT_ID);

    // Passive reconnect rejected without explicit re-enrollment (Decision #2).
    let mut passive_agent = ConnectionHandler::new(
        ConnectionHandlerDeps {
            agent_registry: Arc::clone(&restarted_agents),
            session_registry: Arc::new(SessionRegistry::new(Arc::clone(&restarted_db))),
            command_broker: Arc::new(CommandBroker::new()),
            client_registry: Arc::new(ClientRegistry::new()),
            web_client_registry: Arc::new(WebClientRegistry::new()),
            env_service: EnvService::new(Arc::clone(&restarted_db)),
            image_manager: Arc::new(nession_server::image::ImageManager::unavailable(
                Arc::clone(&restarted_db),
                f.db_dir.path().join("images3"),
            )?),
            db: Arc::clone(&restarted_db),
            extension_tools: None,
            sandbox_policies: Arc::new(
                nession_server::sandbox_policy::SandboxPolicyCatalog::empty(),
            ),
            agy_accounts: Arc::new(nession_server::agy_accounts::AgyAccountService::new(
                Arc::clone(&restarted_db),
                Arc::new(
                    nession_server::agy_accounts::AgyMasterKey::from_bytes_for_test([0x42; 32]),
                ),
            )),
        },
        config(),
    );
    let rejected = parse_reply(
        passive_agent
            .handle_message(msg("server.agent.register", register_payload(AGENT_ID)))
            .await?,
    )?;
    assert_eq!(rejected["payload"]["status"], "rejected", "{rejected}");
    assert_eq!(
        rejected["payload"]["code"],
        "agent_removed_requires_reenrollment"
    );
    assert!(restarted_agents.get(AGENT_ID).await.is_none());

    // Explicit authenticated re-enrollment lifts tombstone with higher generation.
    let auth_reenroll = parse_reply(
        restarted_client
            .handle_message(msg(
                "server.agent.reenroll",
                json!({ "agent_id": AGENT_ID }),
            ))
            .await?,
    )?;
    assert_eq!(auth_reenroll["payload"]["success"], true, "{auth_reenroll}");
    let min_gen = auth_reenroll["payload"]["min_connectivity_generation"]
        .as_u64()
        .unwrap();
    assert!(min_gen > gen);

    let accepted = parse_reply(
        passive_agent
            .handle_message(msg("server.agent.register", register_payload(AGENT_ID)))
            .await?,
    )?;
    assert_eq!(accepted["payload"]["status"], "accepted", "{accepted}");
    let reborn = restarted_agents.get(AGENT_ID).await.unwrap();
    assert!(reborn.connectivity_generation > gen);

    // Ensure helper doesn't warn unused in some configurations
    let _ = dummy_agent_info;
    Ok(())
}

#[tokio::test]
async fn handler_auth_validation_and_refusal_paths() -> anyhow::Result<()> {
    let f = Fixture::new().await?;
    let mut unauth = f.raw_client()?;

    for (wire, payload) in [
        ("server.agent.get", json!({ "agent_id": "a1" })),
        ("server.agent.remove.preview", json!({ "agent_id": "a1" })),
        (
            "server.agent.remove",
            json!({
                "agent_id": "a1",
                "expected_revision": 1,
                "expected_connectivity_generation": 0,
                "idempotency_key": "k1"
            }),
        ),
        ("server.agent.reenroll", json!({ "agent_id": "a1" })),
    ] {
        let reply = parse_reply(unauth.handle_message(msg(wire, payload)).await?)?;
        assert_eq!(
            reply["payload"]["code"], "not_authenticated",
            "{wire}: {reply}"
        );
    }

    let mut client = f.client().await?;
    for (wire, payload) in [
        ("server.agent.get", json!({ "agent_id": "   " })),
        ("server.agent.remove.preview", json!({ "agent_id": "" })),
        (
            "server.agent.remove",
            json!({
                "agent_id": "",
                "expected_revision": 1,
                "expected_connectivity_generation": 0,
                "idempotency_key": "k1"
            }),
        ),
        (
            "server.agent.remove",
            json!({
                "agent_id": "a1",
                "expected_revision": 1,
                "expected_connectivity_generation": 0,
                "idempotency_key": "  "
            }),
        ),
        ("server.agent.reenroll", json!({ "agent_id": "" })),
    ] {
        let reply = parse_reply(client.handle_message(msg(wire, payload)).await?)?;
        assert_eq!(
            reply["payload"]["code"], "invalid_request",
            "{wire}: {reply}"
        );
    }

    for (wire, payload) in [
        ("server.agent.get", json!({ "agent_id": "nope" })),
        ("server.agent.remove.preview", json!({ "agent_id": "nope" })),
        (
            "server.agent.remove",
            json!({
                "agent_id": "nope",
                "expected_revision": 1,
                "expected_connectivity_generation": 0,
                "idempotency_key": "k-nope"
            }),
        ),
        ("server.agent.reenroll", json!({ "agent_id": "nope" })),
    ] {
        let reply = parse_reply(client.handle_message(msg(wire, payload)).await?)?;
        assert_eq!(reply["payload"]["code"], "not_found", "{wire}: {reply}");
    }

    // Register an online agent and verify online remove + live reenroll refusals.
    let mut agent_conn = f.agent_conn()?;
    let reg = parse_reply(
        agent_conn
            .handle_message(msg("server.agent.register", register_payload("live-box")))
            .await?,
    )?;
    assert_eq!(reg["payload"]["status"], "accepted", "{reg}");

    let preview = parse_reply(
        client
            .handle_message(msg(
                "server.agent.remove.preview",
                json!({ "agent_id": "live-box" }),
            ))
            .await?,
    )?;
    assert_eq!(preview["payload"]["permitted"], false, "{preview}");
    let rev = preview["payload"]["registry_revision"].as_u64().unwrap();
    let gen = preview["payload"]["connectivity_generation"]
        .as_u64()
        .unwrap();

    let remove_online = parse_reply(
        client
            .handle_message(msg(
                "server.agent.remove",
                json!({
                    "agent_id": "live-box",
                    "expected_revision": rev,
                    "expected_connectivity_generation": gen,
                    "idempotency_key": "k-live"
                }),
            ))
            .await?,
    )?;
    assert_eq!(remove_online["payload"]["code"], "agent_not_offline");

    let reenroll_live = parse_reply(
        client
            .handle_message(msg(
                "server.agent.reenroll",
                json!({ "agent_id": "live-box" }),
            ))
            .await?,
    )?;
    assert_eq!(reenroll_live["payload"]["success"], true, "{reenroll_live}");
    assert_eq!(reenroll_live["payload"]["registry_revision"], rev + 1);
    Ok(())
}
