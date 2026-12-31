//! Tests localized to the server_session_create_v1 handler (Issue #1258).
use super::*;

/// Regression #743: the agent WebSocket loop claims the agent for its
/// connection on **every** inbound agent message (`server/websocket.rs`),
/// so that can happen while a command is in flight. It is a transport
/// update and must not cancel the command — otherwise the client is told
/// "Agent disconnected" for a session the agent actually created, and the
/// real response is discarded when it arrives.
#[tokio::test]
async fn session_create_survives_an_intervening_agent_message() {
    let mut h = handler_with_online_agent().await;

    let (sender, mut rx) = WsMessageSender::new();
    let generation = h.command_broker.new_connection_generation();
    h.command_broker.claim_agent("a1", generation, sender).await;

    let broker = Arc::clone(&h.command_broker);
    let create_fut = h.handle_message(proto_msg(
        "server.session.create",
        json!({ "agent_id": "a1", "name": "regression-743" }),
    ));
    let agent_fut = async move {
        let text = rx
            .recv()
            .await
            .expect("agent should receive session.create")
            .message
            .to_text()
            .unwrap()
            .to_string();
        let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
        let request_id = parsed["payload"]["request_id"]
            .as_str()
            .unwrap()
            .to_string();

        // An unrelated inbound message from the same agent arrives first;
        // the loop claims the agent for the connection that sent it — a
        // newer one here, standing in for a reconnect.
        let (sender_again, _keepalive) = WsMessageSender::new();
        let generation = broker.new_connection_generation();
        broker.claim_agent("a1", generation, sender_again).await;

        broker
            .resolve_command("a1", &request_id, json!({ "success": true }))
            .await;
    };
    let (action, ()) = tokio::join!(create_fut, agent_fut);
    let reply = parse_reply(action.unwrap());

    assert_eq!(
        reply["payload"]["success"],
        json!(true),
        "an intervening agent message must not turn a completed create into a reported failure"
    );
    assert_eq!(reply["payload"]["session_id"], json!("a1:regression-743"));
}

/// The agent can report its new tmux pane while the create request is still
/// waiting for its command response. The eventual success ACK must not erase
/// the authoritative foreground command and turn the UI back to "unknown".
#[tokio::test]
async fn session_create_success_preserves_agent_report_that_arrived_first() {
    use crate::registry::session::{SessionInfo, SessionStatus};
    let mut h = handler_with_online_agent().await;
    let registry = Arc::clone(&h.session_registry);
    let (sender, mut rx) = WsMessageSender::new();
    let generation = h.command_broker.new_connection_generation();
    h.command_broker.claim_agent("a1", generation, sender).await;

    let broker = Arc::clone(&h.command_broker);
    let create = h.handle_message(proto_msg(
        "server.session.create",
        json!({ "agent_id": "a1", "name": "fast-reported" }),
    ));
    let report_then_ack = async move {
        let wire = rx.recv().await.expect("Agent received create request");
        let request: serde_json::Value =
            serde_json::from_str(wire.message.to_text().unwrap()).unwrap();
        let request_id = request["payload"]["request_id"].as_str().unwrap();

        let now = chrono::Utc::now();
        registry
            .update_session(SessionInfo {
                session_id: "a1:fast-reported".to_string(),
                agent_id: "a1".to_string(),
                session_name: "fast-reported".to_string(),
                status: SessionStatus::Active,
                window_count: 1,
                attached_clients: 0,
                foreground_command: Some("bash".to_string()),
                working_dir: Some("/srv".to_string()),
                instance_id: None,
                server_instance_id: None,
                native_session_id: None,
                metadata: None,
                activity: None,
                activity_epoch: None,
                activity_generation: 0,
                created_at: now,
                last_activity: now,
                parent: None,
            })
            .await;
        broker
            .resolve_command("a1", request_id, json!({ "success": true }))
            .await;
    };
    let (action, ()) = tokio::join!(create, report_then_ack);
    let response = parse_reply(action.unwrap());
    assert_eq!(response["payload"]["success"], true);
    assert_eq!(response["payload"]["session_id"], "a1:fast-reported");

    let persisted = h.session_registry.get("a1:fast-reported").await.unwrap();
    assert_eq!(persisted.foreground_command.as_deref(), Some("bash"));
    assert_eq!(persisted.working_dir.as_deref(), Some("/srv"));
    assert_eq!(persisted.status, SessionStatus::Active);
}

#[tokio::test]
async fn session_create_missing_fields() {
    let mut h = test_handler("").await;
    h.authenticated_client = true;
    let action = h
        .handle_message(proto_msg(
            "server.session.create",
            json!({ "agent_id": "", "name": "" }),
        ))
        .await
        .unwrap();
    let reply = parse_reply(action);
    assert_eq!(reply["payload"]["success"], false);
    assert!(reply["payload"]["error"]
        .as_str()
        .unwrap()
        .contains("required"));
}

#[tokio::test]
async fn session_create_refuses_a_name_outside_the_lowercase_slug_policy() {
    let mut h = handler_with_online_agent().await;
    h.authenticated_client = true;
    let action = h
        .handle_message(proto_msg(
            "server.session.create",
            json!({ "agent_id": "a1", "name": "Test" }),
        ))
        .await
        .unwrap();
    let reply = parse_reply(action);
    assert_eq!(reply["payload"]["success"], false);
    let error = reply["payload"]["error"].as_str().unwrap();
    assert!(error.contains("lowercase"), "unexpected error: {error}");
    assert!(
        !error.contains("not connected"),
        "the name must be refused before any Agent request: {error}"
    );
}

#[tokio::test]
async fn session_create_agent_not_found() {
    let mut h = test_handler("").await;
    h.authenticated_client = true;
    let action = h
        .handle_message(proto_msg(
            "server.session.create",
            json!({ "agent_id": "nonexistent", "name": "dev" }),
        ))
        .await
        .unwrap();
    let reply = parse_reply(action);
    assert_eq!(reply["payload"]["success"], false);
    assert!(reply["payload"]["error"]
        .as_str()
        .unwrap()
        .contains("not found"));
}

/// SC-01: an offline Agent is an explicit refusal. The Project declaration is
/// preserved and no create reaches the Agent.
#[tokio::test]
async fn project_session_create_reports_an_offline_agent_without_creating() {
    let mut h = handler_with_online_agent().await;
    h.agent_registry
        .register(AgentInfo {
            agent_id: "offline".to_string(),
            hostname: "h".to_string(),
            ip_address: "10.0.0.2".to_string(),
            port: 8080,
            display_name: None,
            connect_url: None,
            addresses: vec![],
            registered_at: chrono::Utc::now(),
            last_heartbeat: chrono::Utc::now(),
            status: AgentStatus::Offline,
            metadata: AgentMetadata {
                tmux_version: "3.3".to_string(),
                os_version: "Linux".to_string(),
                nession_version: "0.1.0".to_string(),
                image_tag: "test".to_string(),
                architecture: String::new(),
                os: String::new(),
                variant: None,
            },
            session_count: 0,
            active_sessions: 0,
            protocol_manifest: None,
            agent_token: None,
            probe_generation: 0,
            offline_generation: 1,
            registry_revision: 1,
            connectivity_generation: 0,
        })
        .await;
    seed_project(&h, PROJECT_ID, vec![location("offline", "/srv/project")]).await;

    let reply = create_reply(
        &mut h,
        json!({
            "agent_id": "offline",
            "name": "blocked",
            "working_dir": "/srv/project",
            "project_id": PROJECT_ID,
        }),
    )
    .await;

    assert_eq!(reply["payload"]["success"], false);
    assert!(
        reply["payload"]["error"]
            .as_str()
            .unwrap()
            .contains("offline"),
        "{reply}"
    );
    assert!(
        h.db.get_project(PROJECT_ID).await.unwrap().is_some(),
        "the Project declaration must survive a refused create"
    );
}

fn env_file(name: &str) -> EnvFileRef {
    EnvFileRef {
        name: name.to_string(),
        source: EnvSource::Server,
        agent_id: None,
    }
}

/// Run one `server.session.create` and answer it as the Agent would.
async fn answer_create(
    h: &mut ConnectionHandler,
    name: &str,
    env_files: serde_json::Value,
    response: serde_json::Value,
) -> serde_json::Value {
    let (sender, mut rx) = WsMessageSender::new();
    let generation = h.command_broker.new_connection_generation();
    h.command_broker.claim_agent("a1", generation, sender).await;
    let broker = Arc::clone(&h.command_broker);

    let create = h.handle_message(proto_msg(
        "server.session.create",
        json!({ "agent_id": "a1", "name": name, "env_files": env_files }),
    ));
    let agent = async move {
        let text = rx
            .recv()
            .await
            .expect("Agent receives session.create")
            .message
            .to_text()
            .unwrap()
            .to_string();
        let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
        let request_id = parsed["payload"]["request_id"].as_str().unwrap();
        broker.resolve_command("a1", request_id, response).await;
    };
    let (action, ()) = tokio::join!(create, agent);
    parse_reply(action.unwrap())
}

/// #2999 SC-01: a duplicate-name create that selected a profile is refused and
/// must leave the live Session's desired binding untouched.
#[tokio::test]
async fn duplicate_create_with_profiles_preserves_the_existing_binding() {
    let mut h = handler_with_online_agent().await;
    h.env_service
        .store
        .write("a.env", "A=1", false)
        .await
        .unwrap();
    h.env_service
        .store
        .write("b.env", "B=2", false)
        .await
        .unwrap();
    bind_for_test(&h, "a1:dev", &[env_file("a.env")]).await;

    let reply = answer_create(
        &mut h,
        "dev",
        json!([env_file("b.env")]),
        json!({ "success": false, "error": "session 'dev' already exists" }),
    )
    .await;

    assert_eq!(reply["payload"]["success"], false);
    let stored = h
        .env_service
        .bindings
        .get("a1:dev")
        .await
        .unwrap()
        .expect("the existing Session's desired binding must survive the refusal");
    assert_eq!(stored.desired_revision, 1);
    assert_eq!(stored.profiles.len(), 1);
    assert_eq!(stored.profiles[0].profile.name, "a.env");
}

/// #2999 SC-01: the no-profile duplicate used to clear the live binding before
/// sending; a refusal must not clear it either.
#[tokio::test]
async fn duplicate_create_without_profiles_preserves_the_existing_binding() {
    let mut h = handler_with_online_agent().await;
    h.env_service
        .store
        .write("a.env", "A=1", false)
        .await
        .unwrap();
    bind_for_test(&h, "a1:dev", &[env_file("a.env")]).await;

    let reply = answer_create(
        &mut h,
        "dev",
        json!([]),
        json!({ "success": false, "error": "session 'dev' already exists" }),
    )
    .await;

    assert_eq!(reply["payload"]["success"], false);
    let stored = h
        .env_service
        .bindings
        .get("a1:dev")
        .await
        .unwrap()
        .expect("an empty duplicate create must not clear the live binding");
    assert_eq!(stored.profiles[0].profile.name, "a.env");
}

/// #2999: a successful new Session replaces a stale same-named row with its own
/// requested selection, and the Session is registered.
#[tokio::test]
async fn successful_create_applies_the_staged_binding_after_the_agent_confirms() {
    let mut h = handler_with_online_agent().await;
    h.env_service
        .store
        .write("stale.env", "OLD=1", false)
        .await
        .unwrap();
    h.env_service
        .store
        .write("b.env", "B=2", false)
        .await
        .unwrap();
    let stale_profiles =
        crate::env::binding::materialized_profiles(&[], &[env_file("stale.env")], "create");
    h.env_service
        .bindings
        .put(&crate::env::BindingRecord {
            session_id: "a1:new".to_string(),
            agent_id: "a1".to_string(),
            desired_revision: 1,
            profiles: stale_profiles,
            updated_at: 0,
        })
        .await
        .unwrap();

    let reply = answer_create(
        &mut h,
        "new",
        json!([env_file("b.env")]),
        json!({ "success": true }),
    )
    .await;

    assert_eq!(reply["payload"]["success"], true);
    let stored = h
        .env_service
        .bindings
        .get("a1:new")
        .await
        .unwrap()
        .expect("the new Session's binding is durable");
    assert_eq!(stored.desired_revision, 1);
    assert_eq!(stored.profiles.len(), 1);
    assert_eq!(stored.profiles[0].profile.name, "b.env");
    assert!(h.session_registry.get("a1:new").await.is_some());
}

/// #2999: a new Session that selects no profiles clears a stale same-named row
/// only after the Agent confirms the create.
#[tokio::test]
async fn successful_create_without_profiles_clears_a_stale_row() {
    let mut h = handler_with_online_agent().await;
    h.env_service
        .store
        .write("stale.env", "OLD=1", false)
        .await
        .unwrap();
    let stale_profiles =
        crate::env::binding::materialized_profiles(&[], &[env_file("stale.env")], "create");
    h.env_service
        .bindings
        .put(&crate::env::BindingRecord {
            session_id: "a1:empty".to_string(),
            agent_id: "a1".to_string(),
            desired_revision: 1,
            profiles: stale_profiles,
            updated_at: 0,
        })
        .await
        .unwrap();

    let reply = answer_create(&mut h, "empty", json!([]), json!({ "success": true })).await;

    assert_eq!(reply["payload"]["success"], true);
    assert!(
        h.env_service
            .bindings
            .get("a1:empty")
            .await
            .unwrap()
            .is_none(),
        "a successful empty create starts a new Session without the stale row"
    );
}

/// #2999 SC-02: two coordinated same-name creates share the real handler,
/// broker and durable store. Exactly one is accepted; the rejected attempt's
/// candidate must not erase or replace the accepted binding, regardless of
/// which response settles first.
#[tokio::test]
async fn concurrent_same_name_creates_keep_the_accepted_binding() {
    for refuse_first in [false, true] {
        let deps = TestDeps::new().await;
        let mut h1 = deps.handler("");
        h1.authenticated_client = true;
        register_online_agent(&mut h1).await;
        let mut h2 = deps.handler("");
        h2.authenticated_client = true;

        deps.env_service
            .store
            .write("a.env", "A=1", false)
            .await
            .unwrap();
        deps.env_service
            .store
            .write("b.env", "B=2", false)
            .await
            .unwrap();

        let (sender, mut rx) = WsMessageSender::new();
        let generation = h1.command_broker.new_connection_generation();
        h1.command_broker
            .claim_agent("a1", generation, sender)
            .await;
        let broker = Arc::clone(&h1.command_broker);

        let create_a = h1.handle_message(proto_msg(
            "server.session.create",
            json!({ "agent_id": "a1", "name": "race", "env_files": [env_file("a.env")] }),
        ));
        let create_b = h2.handle_message(proto_msg(
            "server.session.create",
            json!({ "agent_id": "a1", "name": "race", "env_files": [env_file("b.env")] }),
        ));
        let agent = async move {
            let mut accepted = None;
            let mut rejected = None;
            for _ in 0..2 {
                let text = rx
                    .recv()
                    .await
                    .expect("Agent receives both creates")
                    .message
                    .to_text()
                    .unwrap()
                    .to_string();
                let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
                let request_id = parsed["payload"]["request_id"]
                    .as_str()
                    .unwrap()
                    .to_string();
                let profile = parsed["payload"]["binding_profiles"][0]["profile"]["name"]
                    .as_str()
                    .unwrap()
                    .to_string();
                if profile == "a.env" {
                    accepted = Some(request_id);
                } else {
                    rejected = Some(request_id);
                }
            }
            let accepted = accepted.expect("the a.env create reached the Agent");
            let rejected = rejected.expect("the b.env create reached the Agent");
            if refuse_first {
                broker
                    .resolve_command(
                        "a1",
                        &rejected,
                        json!({ "success": false, "error": "duplicate" }),
                    )
                    .await;
                broker
                    .resolve_command("a1", &accepted, json!({ "success": true }))
                    .await;
            } else {
                broker
                    .resolve_command("a1", &accepted, json!({ "success": true }))
                    .await;
                broker
                    .resolve_command(
                        "a1",
                        &rejected,
                        json!({ "success": false, "error": "duplicate" }),
                    )
                    .await;
            }
        };

        let (action_a, action_b, ()) = tokio::join!(create_a, create_b, agent);
        let reply_a = parse_reply(action_a.unwrap());
        let reply_b = parse_reply(action_b.unwrap());
        assert_eq!(reply_a["payload"]["success"], true);
        assert_eq!(reply_b["payload"]["success"], false);

        let stored = deps
            .env_service
            .bindings
            .get("a1:race")
            .await
            .unwrap()
            .expect("the accepted attempt's binding must survive");
        assert_eq!(stored.desired_revision, 1);
        assert_eq!(stored.profiles.len(), 1);
        assert_eq!(stored.profiles[0].profile.name, "a.env");
        assert!(deps.session_registry.get("a1:race").await.is_some());
    }
}

/// Drop the Agent connection while a create is in flight. The broker clears
/// its pending commands, so the handler takes its ambiguous `Ok(Err(_))` branch.
async fn answer_create_with_disconnect(
    h: &mut ConnectionHandler,
    name: &str,
    env_files: serde_json::Value,
) -> serde_json::Value {
    let (sender, mut rx) = WsMessageSender::new();
    let generation = h.command_broker.new_connection_generation();
    h.command_broker.claim_agent("a1", generation, sender).await;
    let broker = Arc::clone(&h.command_broker);
    let create = h.handle_message(proto_msg(
        "server.session.create",
        json!({ "agent_id": "a1", "name": name, "env_files": env_files }),
    ));
    let agent = async move {
        let _request = rx.recv().await.expect("Agent receives session.create");
        broker.release_agent("a1", generation).await;
    };
    let (action, ()) = tokio::join!(create, agent);
    parse_reply(action.unwrap())
}

/// Hold the Agent reply until the create deadline elapses under paused Tokio
/// time. No wall-clock sleep is involved.
async fn create_then_timeout(
    h: &mut ConnectionHandler,
    name: &str,
    env_files: serde_json::Value,
) -> serde_json::Value {
    let (sender, mut rx) = WsMessageSender::new();
    let generation = h.command_broker.new_connection_generation();
    h.command_broker.claim_agent("a1", generation, sender).await;
    let action = tokio::select! {
        action = h.handle_message(proto_msg(
            "server.session.create",
            json!({ "agent_id": "a1", "name": name, "env_files": env_files }),
        )) => action.unwrap(),
        _ = async move {
            let _request = rx.recv().await.expect("Agent receives session.create");
            std::future::pending::<()>().await;
        } => unreachable!("the holding branch never resolves"),
    };
    parse_reply(action)
}

fn assert_live_binding(stored: Option<crate::env::BindingRecord>, profile: &str, revision: u64) {
    let stored = stored.expect("the live Session's desired binding must survive");
    assert_eq!(stored.desired_revision, revision);
    assert_eq!(stored.profiles.len(), 1);
    assert_eq!(stored.profiles[0].profile.name, profile);
}

/// #3344 SC-01: a duplicate create whose reply channel closes is ambiguous, but
/// the target was already a live Session. Its speculative Profile B candidate
/// must not replace the live Session's Profile A binding or revision.
#[tokio::test]
async fn ambiguous_duplicate_disconnect_preserves_the_existing_binding() {
    let mut h = handler_with_online_agent().await;
    h.env_service
        .store
        .write("a.env", "A=1", false)
        .await
        .unwrap();
    h.env_service
        .store
        .write("b.env", "B=2", false)
        .await
        .unwrap();
    bind_for_test(&h, "a1:dev", &[env_file("a.env")]).await;

    let reply = answer_create_with_disconnect(&mut h, "dev", json!([env_file("b.env")])).await;

    assert_eq!(reply["payload"]["success"], false);
    assert!(reply["payload"]["error"]
        .as_str()
        .unwrap()
        .contains("disconnected"));
    assert_live_binding(
        h.env_service.bindings.get("a1:dev").await.unwrap(),
        "a.env",
        1,
    );
    assert!(
        h.session_registry.get("a1:dev").await.is_some(),
        "the existing Session instance must survive the ambiguous duplicate"
    );
}

/// #3344 SC-01: an empty-profile duplicate has no candidate to write, but it
/// must not clear the live Session's binding either.
#[tokio::test]
async fn ambiguous_duplicate_disconnect_without_profiles_preserves_the_existing_binding() {
    let mut h = handler_with_online_agent().await;
    h.env_service
        .store
        .write("a.env", "A=1", false)
        .await
        .unwrap();
    bind_for_test(&h, "a1:dev", &[env_file("a.env")]).await;

    let reply = answer_create_with_disconnect(&mut h, "dev", json!([])).await;

    assert_eq!(reply["payload"]["success"], false);
    assert_live_binding(
        h.env_service.bindings.get("a1:dev").await.unwrap(),
        "a.env",
        1,
    );
}

/// #3344 SC-01: the 30s deadline is the other ambiguous outcome. It uses the
/// same ownership fence and must preserve the live Session's binding.
#[tokio::test]
async fn ambiguous_duplicate_timeout_preserves_the_existing_binding() {
    let mut h = handler_with_online_agent().await;
    h.env_service
        .store
        .write("a.env", "A=1", false)
        .await
        .unwrap();
    h.env_service
        .store
        .write("b.env", "B=2", false)
        .await
        .unwrap();
    bind_for_test(&h, "a1:dev", &[env_file("a.env")]).await;

    let reply = create_then_timeout(&mut h, "dev", json!([env_file("b.env")])).await;

    assert_eq!(reply["payload"]["success"], false);
    assert!(reply["payload"]["error"]
        .as_str()
        .unwrap()
        .contains("Timeout"));
    assert_live_binding(
        h.env_service.bindings.get("a1:dev").await.unwrap(),
        "a.env",
        1,
    );
}

/// #3344 SC-01: an empty-profile duplicate timeout must not clear the live
/// Session's binding.
#[tokio::test]
async fn ambiguous_duplicate_timeout_without_profiles_preserves_the_existing_binding() {
    let mut h = handler_with_online_agent().await;
    h.env_service
        .store
        .write("a.env", "A=1", false)
        .await
        .unwrap();
    bind_for_test(&h, "a1:dev", &[env_file("a.env")]).await;

    let reply = create_then_timeout(&mut h, "dev", json!([])).await;

    assert_eq!(reply["payload"]["success"], false);
    assert_live_binding(
        h.env_service.bindings.get("a1:dev").await.unwrap(),
        "a.env",
        1,
    );
}

/// #3344 SC-02: a genuinely new Session whose create reply is lost is still
/// reconciled with the staged binding, preserving the pre-existing recovery
/// semantics for an Agent that may have created it.
#[tokio::test]
async fn ambiguous_new_create_disconnect_applies_the_staged_binding() {
    let mut h = handler_with_online_agent().await;
    h.env_service
        .store
        .write("b.env", "B=2", false)
        .await
        .unwrap();

    let reply = answer_create_with_disconnect(&mut h, "fresh", json!([env_file("b.env")])).await;

    assert_eq!(reply["payload"]["success"], false);
    assert_live_binding(
        h.env_service.bindings.get("a1:fresh").await.unwrap(),
        "b.env",
        1,
    );
}

/// #3344 SC-02: the same recovery applies under the create deadline.
#[tokio::test]
async fn ambiguous_new_create_timeout_applies_the_staged_binding() {
    let mut h = handler_with_online_agent().await;
    h.env_service
        .store
        .write("b.env", "B=2", false)
        .await
        .unwrap();

    let reply = create_then_timeout(&mut h, "fresh", json!([env_file("b.env")])).await;

    assert_eq!(reply["payload"]["success"], false);
    assert_live_binding(
        h.env_service.bindings.get("a1:fresh").await.unwrap(),
        "b.env",
        1,
    );
}

/// #4434 SC-03: the create deadline is a settlement trigger. The pending
/// entry is removed when the caller is answered, so a late reply is counted
/// `late` instead of being delivered to a request nobody waits on.
#[tokio::test]
async fn a_create_timeout_settles_its_pending_entry() {
    let mut h = handler_with_online_agent().await;
    let (sender, mut rx) = WsMessageSender::new();
    let generation = h.command_broker.new_connection_generation();
    h.command_broker.claim_agent("a1", generation, sender).await;
    let broker = Arc::clone(&h.command_broker);

    let create = h.handle_message(proto_msg(
        "server.session.create",
        json!({ "agent_id": "a1", "name": "timeout-entry", "env_files": json!([]) }),
    ));
    let agent = async move {
        let text = rx
            .recv()
            .await
            .expect("agent should receive session.create")
            .message
            .to_text()
            .unwrap()
            .to_string();
        let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
        let request_id = parsed["payload"]["request_id"]
            .as_str()
            .unwrap()
            .to_string();
        // Stay silent past the caller's deadline.
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        request_id
    };
    let (action, request_id) = tokio::join!(create, agent);
    let reply = parse_reply(action.unwrap());
    assert_eq!(reply["payload"]["success"], false);

    let (pending, counters) = broker.pending_snapshot("a1").await;
    assert_eq!(pending, 0, "the timed-out create kept its pending entry");
    assert_eq!(counters.timed_out, 1);

    assert!(
        !broker
            .resolve_command("a1", &request_id, json!({ "success": true }))
            .await,
        "a late create reply revived a settled request"
    );
    assert_eq!(broker.pending_snapshot("a1").await.1.late, 1);
}

/// #3344 SC-02: an empty-profile ambiguous new create starts a genuinely new
/// Session empty, so a stale same-named row is cleared as before.
#[tokio::test]
async fn ambiguous_new_create_disconnect_without_profiles_clears_a_stale_row() {
    let mut h = handler_with_online_agent().await;
    h.env_service
        .store
        .write("stale.env", "OLD=1", false)
        .await
        .unwrap();
    let stale_profiles =
        crate::env::binding::materialized_profiles(&[], &[env_file("stale.env")], "create");
    h.env_service
        .bindings
        .put(&crate::env::BindingRecord {
            session_id: "a1:fresh".to_string(),
            agent_id: "a1".to_string(),
            desired_revision: 1,
            profiles: stale_profiles,
            updated_at: 0,
        })
        .await
        .unwrap();

    let reply = answer_create_with_disconnect(&mut h, "fresh", json!([])).await;

    assert_eq!(reply["payload"]["success"], false);
    assert!(
        h.env_service
            .bindings
            .get("a1:fresh")
            .await
            .unwrap()
            .is_none(),
        "an ambiguous new empty create must not inherit a stale row"
    );
}

/// #3344 SC-02: after an ambiguous new create reconciled its binding, a later
/// authoritative duplicate refusal must not replace it.
#[tokio::test]
async fn authoritative_refusal_preserves_the_ambiguous_new_create_binding() {
    let mut h = handler_with_online_agent().await;
    h.env_service
        .store
        .write("b.env", "B=2", false)
        .await
        .unwrap();
    h.env_service
        .store
        .write("c.env", "C=3", false)
        .await
        .unwrap();
    let first = answer_create_with_disconnect(&mut h, "dev", json!([env_file("b.env")])).await;
    assert_eq!(first["payload"]["success"], false);

    // The Agent has confirmed the Session it created for the ambiguous
    // attempt; it is now a live Session under the same name.
    let now = chrono::Utc::now();
    h.session_registry
        .insert_session_if_absent(crate::registry::session::SessionInfo {
            session_id: "a1:dev".to_string(),
            agent_id: "a1".to_string(),
            session_name: "dev".to_string(),
            status: crate::registry::session::SessionStatus::Detached,
            window_count: 1,
            attached_clients: 0,
            foreground_command: None,
            working_dir: None,
            instance_id: None,
            server_instance_id: None,
            native_session_id: None,
            parent: None,
            metadata: None,
            activity: None,
            activity_epoch: None,
            activity_generation: 0,
            created_at: now,
            last_activity: now,
        })
        .await;

    let second = answer_create(
        &mut h,
        "dev",
        json!([env_file("c.env")]),
        json!({ "success": false, "error": "session 'dev' already exists" }),
    )
    .await;

    assert_eq!(second["payload"]["success"], false);
    assert_live_binding(
        h.env_service.bindings.get("a1:dev").await.unwrap(),
        "b.env",
        1,
    );
}

// ── Project-aware create (#3025) ────────────────────────────────────────

use nession_protocol::contracts::project::v1::{ProjectLocation, ProjectSessionDefaults};

const PROJECT_ID: &str = "project-123e4567-e89b-42d3-a456-426614174000";

async fn seed_project(h: &ConnectionHandler, project_id: &str, locations: Vec<ProjectLocation>) {
    seed_project_with_defaults(h, project_id, locations, None).await;
}

async fn seed_project_with_defaults(
    h: &ConnectionHandler,
    project_id: &str,
    locations: Vec<ProjectLocation>,
    session_defaults: Option<ProjectSessionDefaults>,
) {
    h.db.insert_project(&crate::db::ProjectRow {
        project_id: project_id.to_string(),
        revision: 1,
        name: "Fixtures".to_string(),
        description: None,
        source: None,
        locations,
        session_defaults,
        image_digest: None,
        created_at: 1,
        updated_at: 1,
    })
    .await
    .unwrap();
}

fn location(agent_id: &str, path: &str) -> ProjectLocation {
    ProjectLocation::from_legacy(PROJECT_ID, agent_id, path, false, 1, 1)
}

/// A Project-aware create validates the declared Existing Location, then sends
/// that directory as the Agent's initial cwd. The Project itself never reaches
/// the Agent: the Session owns the realized environment.
#[tokio::test]
async fn project_session_create_uses_the_declared_existing_location() {
    let mut h = handler_with_online_agent().await;
    seed_project(&h, PROJECT_ID, vec![location("a1", "/srv/project")]).await;

    let (sender, mut rx) = WsMessageSender::new();
    let generation = h.command_broker.new_connection_generation();
    h.command_broker.claim_agent("a1", generation, sender).await;
    let broker = Arc::clone(&h.command_broker);

    let create = h.handle_message(proto_msg(
        "server.session.create",
        json!({
            "agent_id": "a1",
            "name": "from-project",
            "working_dir": "/srv/project",
            "project_id": PROJECT_ID,
        }),
    ));
    let agent = async move {
        let text = rx
            .recv()
            .await
            .expect("Agent receives session.create")
            .message
            .to_text()
            .unwrap()
            .to_string();
        let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed["payload"]["working_dir"], "/srv/project");
        assert_eq!(parsed["payload"]["name"], "from-project");
        assert!(
            parsed["payload"].get("project_id").is_none(),
            "the Project declaration must not leak into the Agent payload: {parsed}"
        );
        assert!(
            parsed["payload"]["initial_metadata"].is_null(),
            "an omitted metadata object stays null on the relayed wire: {parsed}"
        );
        let request_id = parsed["payload"]["request_id"].as_str().unwrap();
        broker
            .resolve_command(
                "a1",
                request_id,
                json!({ "success": true, "instance_id": "6b17346f-89da-467d-97a2-cc89b5125f20" }),
            )
            .await;
    };
    let (action, ()) = tokio::join!(create, agent);
    let reply = parse_reply(action.unwrap());
    assert_eq!(reply["payload"]["success"], true);
    assert_eq!(reply["payload"]["session_id"], "a1:from-project");
    assert_eq!(
        reply["payload"]["project_id"], PROJECT_ID,
        "the create reply carries the committed Project membership"
    );
    let binding =
        h.db.get_session_project_binding("a1:from-project")
            .await
            .unwrap()
            .expect("the membership commits with the Session");
    assert_eq!(binding.project_id, PROJECT_ID);
    assert_eq!(
        binding.incarnation_id, "6b17346f-89da-467d-97a2-cc89b5125f20",
        "a current Agent's ACK pins the durable membership to the created incarnation"
    );

    let listed = parse_reply(
        h.handle_message(proto_msg("server.session.list", json!({"agent_id": "a1"})))
            .await
            .unwrap(),
    );
    let sessions = listed["payload"]["sessions"].as_array().unwrap();
    assert!(sessions.iter().any(|session| {
        session["session_id"] == "a1:from-project"
            && session["project_id"] == PROJECT_ID
            && session["instance_id"] == binding.incarnation_id
    }));
}

#[tokio::test]
async fn project_session_create_refuses_success_when_the_registered_incarnation_differs() {
    let mut h = handler_with_online_agent().await;
    seed_project(&h, PROJECT_ID, vec![location("a1", "/srv/project")]).await;
    let registry = Arc::clone(&h.session_registry);
    let (sender, mut rx) = WsMessageSender::new();
    let generation = h.command_broker.new_connection_generation();
    h.command_broker.claim_agent("a1", generation, sender).await;
    let broker = Arc::clone(&h.command_broker);

    let create = h.handle_message(proto_msg(
        "server.session.create",
        json!({
            "agent_id": "a1", "name": "reused-project",
            "working_dir": "/srv/project", "project_id": PROJECT_ID,
        }),
    ));
    let agent = async move {
        let command = command_request(&mut rx).await;
        let replacement = crate::server::handler::parse_agent_sessions(
            "a1",
            &json!({"sessions": [{
                "name": "reused-project", "created_at": chrono::Utc::now().timestamp(),
                "instance_id": "d0141c19-b320-4880-8b19-3a39906f968c"
            }]}),
        )
        .pop()
        .expect("the Agent reports the Session occupying the name");
        registry.update_session(replacement).await;
        broker
            .resolve_command(
                "a1",
                command["payload"]["request_id"].as_str().unwrap(),
                json!({"success": true, "instance_id": "6b17346f-89da-467d-97a2-cc89b5125f20"}),
            )
            .await;
    };
    let (action, ()) = tokio::join!(create, agent);
    let reply = parse_reply(action.unwrap());
    assert_eq!(reply["payload"]["success"], false);
    assert_eq!(reply["payload"]["session_id"], "a1:reused-project");
    assert!(reply["payload"]["project_id"].is_null());
    assert!(reply["payload"]["error"]
        .as_str()
        .unwrap()
        .contains("Project membership could not be confirmed"));
    assert!(h
        .db
        .get_session_project_binding("a1:reused-project")
        .await
        .unwrap()
        .is_none());
}

/// #4761: a Project-aware Existing create forwards the normalized initial
/// metadata and reports the Agent's committed record and durable instance.
#[tokio::test]
async fn project_session_create_forwards_and_confirms_initial_metadata() {
    let mut h = handler_with_online_agent().await;
    seed_project(&h, PROJECT_ID, vec![location("a1", "/srv/project")]).await;

    let (sender, mut rx) = WsMessageSender::new();
    let generation = h.command_broker.new_connection_generation();
    h.command_broker.claim_agent("a1", generation, sender).await;
    let broker = Arc::clone(&h.command_broker);

    let create = h.handle_message(proto_msg(
        "server.session.create",
        json!({
            "agent_id": "a1",
            "name": "project-metadata",
            "working_dir": "/srv/project",
            "project_id": PROJECT_ID,
            "initial_metadata": {
                "title": "  Fix #4760  ",
                "description": "  Repair probe routing  ",
                "tags": ["bug", " probe "]
            }
        }),
    ));
    let agent = async move {
        let text = rx
            .recv()
            .await
            .expect("Agent receives session.create")
            .message
            .to_text()
            .unwrap()
            .to_string();
        let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed["payload"]["initial_metadata"]["title"], "Fix #4760");
        assert_eq!(
            parsed["payload"]["initial_metadata"]["description"],
            "Repair probe routing"
        );
        assert_eq!(
            parsed["payload"]["initial_metadata"]["tags"],
            json!(["bug", "probe"])
        );
        let request_id = parsed["payload"]["request_id"].as_str().unwrap();
        broker
            .resolve_command(
                "a1",
                request_id,
                json!({
                    "success": true,
                    "session_name": "project-metadata",
                    "instance_id": "instance-project",
                    "metadata": {
                        "revision": 1,
                        "title": "Fix #4760",
                        "description": "Repair probe routing",
                        "tags": ["bug", "probe"],
                        "created_at": 1,
                        "updated_at": 1
                    }
                }),
            )
            .await;
    };
    let (action, ()) = tokio::join!(create, agent);
    let reply = parse_reply(action.unwrap());
    assert_eq!(reply["payload"]["success"], true);
    assert_eq!(reply["payload"]["project_id"], PROJECT_ID);
    assert_eq!(
        reply["payload"]["instance_id"],
        json!("instance-project"),
        "the Server reports the Agent's authoritative instance"
    );
    assert_eq!(reply["payload"]["metadata"]["revision"], json!(1));
    assert_eq!(reply["payload"]["metadata"]["title"], json!("Fix #4760"));
    assert_eq!(
        reply["payload"]["metadata"]["tags"],
        json!(["bug", "probe"]),
        "the committed record is projected, not the request echo"
    );
}

#[tokio::test]
async fn project_session_create_refuses_invalid_initial_metadata_before_the_agent() {
    let mut h = handler_with_online_agent().await;
    seed_project(&h, PROJECT_ID, vec![location("a1", "/srv/project")]).await;

    let reply = create_reply(
        &mut h,
        json!({
            "agent_id": "a1",
            "name": "invalid-metadata",
            "working_dir": "/srv/project",
            "project_id": PROJECT_ID,
            "initial_metadata": { "title": "x".repeat(121) }
        }),
    )
    .await;

    assert_eq!(reply["payload"]["success"], false);
    let error = reply["payload"]["error"].as_str().unwrap();
    assert!(error.contains("invalid"), "{error}");
    assert!(error.contains("title"), "{error}");
    assert!(
        h.session_registry
            .get("a1:invalid-metadata")
            .await
            .is_none(),
        "no Session row exists for a refused create"
    );

    // Owner-written fields name themselves instead of collapsing into the
    // generic identity refusal (#4761).
    let reply = create_reply(
        &mut h,
        json!({
            "agent_id": "a1",
            "name": "owner-written-metadata",
            "working_dir": "/srv/project",
            "project_id": PROJECT_ID,
            "initial_metadata": { "revision": 3 }
        }),
    )
    .await;
    assert_eq!(reply["payload"]["success"], false);
    let error = reply["payload"]["error"].as_str().unwrap();
    assert!(error.contains("initial_metadata"), "{error}");
    assert!(error.contains("revision"), "{error}");
    assert!(h
        .session_registry
        .get("a1:owner-written-metadata")
        .await
        .is_none());
}

#[tokio::test]
async fn project_session_create_with_unconfirmed_metadata_is_a_partial_outcome() {
    let mut h = handler_with_online_agent().await;
    seed_project(&h, PROJECT_ID, vec![location("a1", "/srv/project")]).await;

    let (sender, mut rx) = WsMessageSender::new();
    let generation = h.command_broker.new_connection_generation();
    h.command_broker.claim_agent("a1", generation, sender).await;
    let broker = Arc::clone(&h.command_broker);
    let create = h.handle_message(proto_msg(
        "server.session.create",
        json!({
            "agent_id": "a1",
            "name": "partial-metadata",
            "working_dir": "/srv/project",
            "project_id": PROJECT_ID,
            "initial_metadata": { "title": "Fix #4760" }
        }),
    ));
    let agent = async move {
        let text = rx
            .recv()
            .await
            .expect("Agent receives session.create")
            .message
            .to_text()
            .unwrap()
            .to_string();
        let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
        let request_id = parsed["payload"]["request_id"].as_str().unwrap();
        broker
            .resolve_command(
                "a1",
                request_id,
                json!({
                    "success": true,
                    "session_name": "partial-metadata",
                    "instance_id": "instance-partial"
                }),
            )
            .await;
    };
    let (action, ()) = tokio::join!(create, agent);
    let reply = parse_reply(action.unwrap());
    assert_eq!(reply["payload"]["success"], false);
    assert_eq!(
        reply["payload"]["session_id"],
        json!("a1:partial-metadata"),
        "the partial outcome names the Session the Agent created"
    );
    assert_eq!(
        reply["payload"]["project_id"],
        json!(PROJECT_ID),
        "the confirmed Project membership remains truthful"
    );
    let error = reply["payload"]["error"].as_str().unwrap();
    assert!(error.contains("could not be confirmed"), "{error}");
    assert!(error.contains("do not create the Session again"), "{error}");
    assert!(
        h.session_registry
            .get("a1:partial-metadata")
            .await
            .is_some(),
        "the Session exists and is not rolled back by the Server"
    );
}

#[tokio::test]
async fn project_session_create_rejects_an_unknown_project() {
    let mut h = handler_with_online_agent().await;
    let reply = create_reply(
        &mut h,
        json!({
            "agent_id": "a1",
            "name": "unknown-project",
            "working_dir": "/srv/project",
            "project_id": PROJECT_ID,
        }),
    )
    .await;

    assert_eq!(reply["payload"]["success"], false);
    assert_eq!(
        reply["payload"]["context_error"],
        "PROJECT_CONTEXT_REQUIRED"
    );
    assert!(reply["payload"]["error"]
        .as_str()
        .unwrap()
        .contains("not found"));
    assert!(h.session_registry.get("a1:unknown-project").await.is_none());
}

#[tokio::test]
async fn project_session_create_rejects_a_directory_outside_the_project() {
    let mut h = handler_with_online_agent().await;
    seed_project(&h, PROJECT_ID, vec![location("a1", "/srv/project")]).await;

    let reply = create_reply(
        &mut h,
        json!({
            "agent_id": "a1",
            "name": "wrong-directory",
            "working_dir": "/srv/other",
            "project_id": PROJECT_ID,
        }),
    )
    .await;

    assert_eq!(reply["payload"]["success"], false);
    assert!(reply["payload"]["error"]
        .as_str()
        .unwrap()
        .contains("not an Existing Location"));
}

#[tokio::test]
async fn project_session_create_requires_a_directory() {
    let mut h = handler_with_online_agent().await;
    // Two non-default locations on the same Agent make omitting location_id/working_dir ambiguous.
    seed_project(
        &h,
        PROJECT_ID,
        vec![
            location("a1", "/srv/project"),
            location("a1", "/srv/project-b"),
        ],
    )
    .await;

    let reply = create_reply(
        &mut h,
        json!({
            "agent_id": "a1",
            "name": "missing-directory",
            "project_id": PROJECT_ID,
        }),
    )
    .await;

    assert_eq!(reply["payload"]["success"], false);
    assert!(reply["payload"]["error"]
        .as_str()
        .unwrap()
        .contains("requires a location_id or default Existing Location"));
}

/// The pre-Project create path is unchanged even when Projects exist.
#[tokio::test]
async fn legacy_session_create_without_a_project_is_unchanged() {
    let mut h = handler_with_online_agent().await;
    seed_project(&h, PROJECT_ID, vec![location("a1", "/srv/project")]).await;

    let reply = answer_create(
        &mut h,
        "legacy-create",
        json!([]),
        json!({ "success": true }),
    )
    .await;

    assert_eq!(reply["payload"]["success"], true);
    assert_eq!(reply["payload"]["session_id"], "a1:legacy-create");
}

/// Run one create and answer it as the Agent would, returning both the reply
/// and the command payload the Server sent.
async fn create_and_capture(
    h: &mut ConnectionHandler,
    payload: serde_json::Value,
) -> (serde_json::Value, serde_json::Value) {
    let (sender, mut rx) = WsMessageSender::new();
    let generation = h.command_broker.new_connection_generation();
    h.command_broker.claim_agent("a1", generation, sender).await;
    let broker = Arc::clone(&h.command_broker);

    let create = h.handle_message(proto_msg("server.session.create", payload));
    let agent = async move {
        let text = rx
            .recv()
            .await
            .expect("Agent receives session.create")
            .message
            .to_text()
            .unwrap()
            .to_string();
        let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
        let request_id = parsed["payload"]["request_id"].as_str().unwrap();
        broker
            .resolve_command("a1", request_id, json!({ "success": true }))
            .await;
        parsed
    };
    let (action, parsed) = tokio::join!(create, agent);
    (parse_reply(action.unwrap()), parsed)
}

fn env_defaults(ids: &[&str]) -> Option<ProjectSessionDefaults> {
    Some(ProjectSessionDefaults {
        shell: None,
        env_profile_ids: ids.iter().map(|id| (*id).to_string()).collect(),
        sandbox_policy_ref: None,
    })
}

#[tokio::test]
async fn scoped_project_with_an_unresolved_sandbox_default_refuses_before_agent_creation() {
    let mut handler = handler_with_online_agent().await;
    seed_project_with_defaults(
        &handler,
        PROJECT_ID,
        vec![location("a1", "/srv/project")],
        Some(ProjectSessionDefaults {
            shell: None,
            env_profile_ids: vec![],
            sandbox_policy_ref: Some("sandbox/default".into()),
        }),
    )
    .await;
    let (sender, mut commands) = WsMessageSender::new();
    let generation = handler.command_broker.new_connection_generation();
    handler
        .command_broker
        .claim_agent("a1", generation, sender)
        .await;
    for target in [
        json!({"working_dir":"/srv/project"}),
        json!({"managed":{"base_digest":format!("sha256:{}", "a".repeat(64)), "toolchains":[]}}),
    ] {
        let mut request = json!({"contract_version":2, "scope":{"kind":"project","project_id":PROJECT_ID},
            "attempt_id":uuid::Uuid::new_v4().to_string(), "agent_id":"a1", "name":"sandbox-policy"});
        request
            .as_object_mut()
            .unwrap()
            .extend(target.as_object().unwrap().clone());
        let reply = create_reply(&mut handler, request).await;
        assert_eq!(reply["payload"]["success"], false);
        assert!(
            reply["payload"]["error"]
                .as_str()
                .unwrap()
                .contains("sandbox_policy_ref"),
            "{reply}"
        );
        assert!(commands.try_recv().is_err());
        assert!(handler
            .session_registry
            .get("a1:sandbox-policy")
            .await
            .is_none());
        assert!(handler
            .db
            .get_session_project_binding("a1:sandbox-policy")
            .await
            .unwrap()
            .is_none());
    }
}

fn test_sandbox_catalog(toml_doc: &str) -> crate::sandbox_policy::SandboxPolicyCatalog {
    crate::sandbox_policy::SandboxPolicyCatalog::from_toml_str(toml_doc)
        .expect("valid test sandbox catalog")
}

fn receipt_manifest() -> ProtocolManifest {
    serde_json::from_value(json!({
        "provider": "test-agent",
        "protocols": {
            "agent.session.create-receipt": {
                "versions": [1],
                "wire": ["agent.session.create-receipt"]
            }
        }
    }))
    .unwrap()
}

async fn handler_with_sandbox_catalog(
    catalog: crate::sandbox_policy::SandboxPolicyCatalog,
) -> (
    ConnectionHandler,
    nession_runtime::outbound::OutboundReceiver,
) {
    let deps = TestDeps::new().await.with_sandbox_policies(catalog);
    let mut handler = deps.handler("secret");
    handler.authenticated_client = true;
    register_agent_id(&handler, "a1", Some(receipt_manifest())).await;
    let (sender, commands) = WsMessageSender::new();
    let generation = handler.command_broker.new_connection_generation();
    handler
        .command_broker
        .claim_agent("a1", generation, sender)
        .await;
    (handler, commands)
}

#[tokio::test]
async fn legacy_v1_project_create_with_unresolved_sandbox_default_refuses_before_agent_dispatch() {
    let mut handler = handler_with_online_agent().await;
    seed_project_with_defaults(
        &handler,
        PROJECT_ID,
        vec![location("a1", "/srv/project")],
        Some(ProjectSessionDefaults {
            shell: None,
            env_profile_ids: vec![],
            sandbox_policy_ref: Some("sandbox/default".into()),
        }),
    )
    .await;
    let (sender, mut commands) = WsMessageSender::new();
    let generation = handler.command_broker.new_connection_generation();
    handler
        .command_broker
        .claim_agent("a1", generation, sender)
        .await;

    let reply = create_reply(
        &mut handler,
        json!({
            "agent_id": "a1",
            "name": "legacy-sandbox-ref",
            "project_id": PROJECT_ID,
            "working_dir": "/srv/project"
        }),
    )
    .await;
    assert_eq!(reply["payload"]["success"], false);
    assert!(
        reply["payload"]["error"]
            .as_str()
            .unwrap()
            .contains("sandbox_policy_ref"),
        "{reply}"
    );
    assert!(commands.try_recv().is_err());
    assert!(handler
        .session_registry
        .get("a1:legacy-sandbox-ref")
        .await
        .is_none());
    assert!(handler
        .db
        .get_session_project_binding("a1:legacy-sandbox-ref")
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn project_sandbox_default_resolves_for_v2_and_v1_and_confirms_digest() {
    let catalog = test_sandbox_catalog(&format!(
        r#"
version = 1

[policies."sandbox/default"]
allowed_projects = ["{PROJECT_ID}"]
allowed_agents = ["a1"]

[policies."sandbox/default".policy]
version = 1
enabled = true
enforcement = "required"

[policies."sandbox/default".policy.network]
mode = "deny"
"#
    ));
    let expected = catalog
        .resolve("sandbox/default", PROJECT_ID, "a1")
        .expect("policy resolves");

    let (mut handler, mut commands) = handler_with_sandbox_catalog(catalog).await;
    seed_project_with_defaults(
        &handler,
        PROJECT_ID,
        vec![location("a1", "/srv/project")],
        Some(ProjectSessionDefaults {
            shell: None,
            env_profile_ids: vec![],
            sandbox_policy_ref: Some("sandbox/default".into()),
        }),
    )
    .await;

    for (name, request) in [
        (
            "scoped-sb",
            json!({
                "contract_version": 2,
                "scope": { "kind": "project", "project_id": PROJECT_ID },
                "attempt_id": uuid::Uuid::new_v4().to_string(),
                "agent_id": "a1",
                "name": "scoped-sb",
                "working_dir": "/srv/project"
            }),
        ),
        (
            "legacy-sb",
            json!({
                "agent_id": "a1",
                "name": "legacy-sb",
                "project_id": PROJECT_ID,
                "working_dir": "/srv/project"
            }),
        ),
    ] {
        let broker = Arc::clone(&handler.command_broker);
        let expected_policy = expected.policy.clone();
        let expected_digest = expected.digest.clone();
        let create = create_reply(&mut handler, request);
        let agent = async move {
            let item = commands.recv().await.expect("agent received create");
            let parsed: serde_json::Value =
                serde_json::from_str(item.message.to_text().unwrap()).unwrap();
            let request_id = parsed["payload"]["request_id"]
                .as_str()
                .unwrap()
                .to_string();
            let dispatched_policy: nession_protocol::contracts::sandbox::v1::SandboxPolicy =
                serde_json::from_value(parsed["payload"]["sandbox"].clone()).unwrap();
            assert_eq!(dispatched_policy, expected_policy);
            broker
                .resolve_command(
                    "a1",
                    &request_id,
                    json!({
                        "success": true,
                        "session_name": name,
                        "instance_id": format!("inst-{name}"),
                        "sandbox": {
                            "execution_id": format!("exec-{name}"),
                            "backend": "linux-bwrap",
                            "policy_digest": expected_digest,
                            "mechanisms": ["network.deny"],
                            "warnings": []
                        }
                    }),
                )
                .await;
            commands
        };
        let (reply, returned_commands) = tokio::join!(create, agent);
        commands = returned_commands;
        assert_eq!(reply["payload"]["success"], true, "{reply}");
        assert_eq!(reply["payload"]["project_id"], PROJECT_ID);
        assert_eq!(reply["payload"]["instance_id"], format!("inst-{name}"));
        assert_eq!(
            reply["payload"]["sandbox"]["policy_digest"],
            expected.digest
        );
        let binding = handler
            .db
            .get_session_project_binding(&format!("a1:{name}"))
            .await
            .unwrap()
            .expect("project binding committed");
        assert_eq!(binding.project_id, PROJECT_ID);
        assert_eq!(binding.incarnation_id, format!("inst-{name}"));
    }
}

#[tokio::test]
async fn project_sandbox_default_refuses_unauthorized_override_and_managed_conflicts() {
    let other_project = "project-99999999-9999-4999-8999-999999999999";
    let catalog = test_sandbox_catalog(&format!(
        r#"
version = 1

[policies."sandbox/restricted-proj"]
allowed_projects = ["{other_project}"]
[policies."sandbox/restricted-proj".policy]
version = 1
enabled = true
[policies."sandbox/restricted-proj".policy.network]
mode = "deny"

[policies."sandbox/restricted-agent"]
allowed_agents = ["a2"]
[policies."sandbox/restricted-agent".policy]
version = 1
enabled = true
[policies."sandbox/restricted-agent".policy.network]
mode = "deny"

[policies."sandbox/default"]
allowed_projects = ["{PROJECT_ID}"]
allowed_agents = ["a1"]
[policies."sandbox/default".policy]
version = 1
enabled = true
[policies."sandbox/default".policy.network]
mode = "deny"
"#
    ));
    let (mut handler, mut commands) = handler_with_sandbox_catalog(catalog).await;

    for (policy_ref, extra, expected_substring) in [
        ("sandbox/restricted-proj", json!({}), "not authorized"),
        ("sandbox/restricted-agent", json!({}), "not authorized"),
        (
            "sandbox/default",
            json!({ "sandbox": { "version": 1, "enabled": false } }),
            "override",
        ),
        (
            "sandbox/default",
            json!({ "sandbox": { "version": 1, "enabled": true, "network": { "mode": "allow" } } }),
            "override",
        ),
        (
            "sandbox/default",
            json!({ "managed": { "base_digest": format!("sha256:{}", "a".repeat(64)), "toolchains": [] } }),
            "Managed",
        ),
    ] {
        // Re-seed project with this policy_ref.
        let mut row = crate::db::ProjectRow {
            project_id: PROJECT_ID.to_string(),
            revision: 1,
            name: "Project".to_string(),
            description: None,
            source: None,
            locations: vec![location("a1", "/srv/project")],
            session_defaults: Some(ProjectSessionDefaults {
                shell: None,
                env_profile_ids: vec![],
                sandbox_policy_ref: Some(policy_ref.to_string()),
            }),
            image_digest: None,
            created_at: 1,
            updated_at: 2,
        };
        if handler.db.get_project(PROJECT_ID).await.unwrap().is_none() {
            handler.db.insert_project(&row).await.unwrap();
        } else {
            row.updated_at += 1;
            handler.db.update_project(&row).await.unwrap();
        }

        let mut request = json!({
            "contract_version": 2,
            "scope": { "kind": "project", "project_id": PROJECT_ID },
            "attempt_id": uuid::Uuid::new_v4().to_string(),
            "agent_id": "a1",
            "name": "refused-sb",
            "working_dir": "/srv/project"
        });
        request
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let reply = create_reply(&mut handler, request).await;
        assert_eq!(reply["payload"]["success"], false, "{policy_ref}: {reply}");
        assert!(
            reply["payload"]["error"]
                .as_str()
                .unwrap()
                .contains(expected_substring),
            "expected '{expected_substring}' in {reply}"
        );
        assert!(commands.try_recv().is_err());
        assert!(handler
            .session_registry
            .get("a1:refused-sb")
            .await
            .is_none());
        assert!(handler
            .db
            .get_session_project_binding("a1:refused-sb")
            .await
            .unwrap()
            .is_none());
    }
}

#[tokio::test]
async fn unconfirmed_or_mismatched_sandbox_ack_fails_closed_without_committing_bindings() {
    let catalog = test_sandbox_catalog(&format!(
        r#"
version = 1

[policies."sandbox/default"]
allowed_projects = ["{PROJECT_ID}"]
allowed_agents = ["a1"]
[policies."sandbox/default".policy]
version = 1
enabled = true
[policies."sandbox/default".policy.network]
mode = "deny"
"#
    ));
    let (mut handler, mut commands) = handler_with_sandbox_catalog(catalog).await;
    seed_project_with_defaults(
        &handler,
        PROJECT_ID,
        vec![location("a1", "/srv/project")],
        Some(ProjectSessionDefaults {
            shell: None,
            env_profile_ids: vec![],
            sandbox_policy_ref: Some("sandbox/default".into()),
        }),
    )
    .await;

    for (name, ack_sandbox) in [
        ("missing-ack", serde_json::Value::Null),
        (
            "wrong-digest",
            json!({
                "execution_id": "exec-wrong",
                "backend": "linux-bwrap",
                "policy_digest": "0".repeat(64),
                "mechanisms": ["network.deny"],
                "warnings": []
            }),
        ),
    ] {
        let request = json!({
            "contract_version": 2,
            "scope": { "kind": "project", "project_id": PROJECT_ID },
            "attempt_id": uuid::Uuid::new_v4().to_string(),
            "agent_id": "a1",
            "name": name,
            "working_dir": "/srv/project"
        });
        let broker = Arc::clone(&handler.command_broker);
        let create = create_reply(&mut handler, request);
        let agent = async move {
            let item = commands.recv().await.expect("agent received create");
            let parsed: serde_json::Value =
                serde_json::from_str(item.message.to_text().unwrap()).unwrap();
            let request_id = parsed["payload"]["request_id"]
                .as_str()
                .unwrap()
                .to_string();
            broker
                .resolve_command(
                    "a1",
                    &request_id,
                    json!({
                        "success": true,
                        "session_name": name,
                        "instance_id": format!("inst-{name}"),
                        "sandbox": ack_sandbox
                    }),
                )
                .await;
            commands
        };
        let (reply, returned_commands) = tokio::join!(create, agent);
        commands = returned_commands;
        assert_eq!(reply["payload"]["success"], false, "{name}: {reply}");
        assert!(reply["payload"]["project_id"].is_null(), "{reply}");
        assert!(reply["payload"]["sandbox"].is_null(), "{reply}");
        assert!(
            reply["payload"]["error"]
                .as_str()
                .unwrap()
                .contains("Sandbox policy"),
            "{reply}"
        );
        assert!(handler
            .session_registry
            .get(&format!("a1:{name}"))
            .await
            .is_none());
        assert!(handler
            .db
            .get_session_project_binding(&format!("a1:{name}"))
            .await
            .unwrap()
            .is_none());
    }
}

#[tokio::test]
async fn retry_with_changed_catalog_policy_conflicts_on_effective_hash() {
    let catalog_v1 = test_sandbox_catalog(
        r#"
version = 1
[policies."sandbox/default".policy]
version = 1
enabled = true
[policies."sandbox/default".policy.network]
mode = "deny"
"#,
    );
    let catalog_v2 = test_sandbox_catalog(
        r#"
version = 1
[policies."sandbox/default".policy]
version = 1
enabled = true
[policies."sandbox/default".policy.network]
mode = "allow"
"#,
    );

    let deps = TestDeps::new().await.with_sandbox_policies(catalog_v1);
    let mut handler_v1 = deps.handler("secret");
    handler_v1.authenticated_client = true;
    register_agent_id(&handler_v1, "a1", Some(receipt_manifest())).await;
    let (sender, mut commands) = WsMessageSender::new();
    let generation = handler_v1.command_broker.new_connection_generation();
    handler_v1
        .command_broker
        .claim_agent("a1", generation, sender)
        .await;
    seed_project_with_defaults(
        &handler_v1,
        PROJECT_ID,
        vec![location("a1", "/srv/project")],
        Some(ProjectSessionDefaults {
            shell: None,
            env_profile_ids: vec![],
            sandbox_policy_ref: Some("sandbox/default".into()),
        }),
    )
    .await;

    let attempt_id = uuid::Uuid::new_v4().to_string();
    let request = json!({
        "contract_version": 2,
        "scope": { "kind": "project", "project_id": PROJECT_ID },
        "attempt_id": attempt_id,
        "agent_id": "a1",
        "name": "retry-hash",
        "working_dir": "/srv/project"
    });
    // First attempt times out/disconnects after reserving Pending.
    let broker = Arc::clone(&handler_v1.command_broker);
    let first = create_reply(&mut handler_v1, request.clone());
    let drop_agent = async move {
        let item = commands.recv().await.expect("agent received create");
        let parsed: serde_json::Value =
            serde_json::from_str(item.message.to_text().unwrap()).unwrap();
        let request_id = parsed["payload"]["request_id"]
            .as_str()
            .unwrap()
            .to_string();
        drop(broker);
        request_id
    };
    let (first_reply, _req_id) = tokio::join!(first, drop_agent);
    assert_eq!(first_reply["payload"]["success"], false, "{first_reply}");

    // Second handler simulating Server restart with a modified catalog entry.
    let mut handler_v2 = ConnectionHandler::new(
        ConnectionHandlerDeps {
            agent_registry: Arc::clone(&deps.agent_registry),
            session_registry: Arc::clone(&deps.session_registry),
            command_broker: Arc::clone(&deps.command_broker),
            client_registry: Arc::clone(&deps.client_registry),
            web_client_registry: Arc::clone(&deps.web_client_registry),
            env_service: Arc::clone(&deps.env_service),
            image_manager: Arc::clone(&deps.image_manager),
            db: Arc::clone(&deps.db),
            extension_tools: None,
            sandbox_policies: Arc::new(catalog_v2),
            agy_accounts: Arc::clone(&deps.agy_accounts),
        },
        ConnectionHandlerConfig {
            server_auth: nession_protocol::TokenVerifier::new("secret"),
            heartbeat_interval_secs: 30,
            terminal_cols: nession_common::config::DEFAULT_TERMINAL_COLS,
            terminal_web_font_size: nession_common::config::DEFAULT_TERMINAL_WEB_FONT_SIZE,
            mcp_enabled: true,
            mcp_path: "/mcp".to_string(),
        },
    );
    handler_v2.authenticated_client = true;
    let second_reply = create_reply(&mut handler_v2, request).await;
    assert_eq!(second_reply["payload"]["success"], false);
    assert_eq!(
        second_reply["payload"]["context_error"], "PROJECT_CONTEXT_CONFLICT",
        "{second_reply}"
    );
}

/// SC-03: with no explicit request selection, the Project's declared ENV
/// profiles apply and become the Session's own binding.
#[tokio::test]
async fn project_session_create_applies_project_env_defaults() {
    let mut h = handler_with_online_agent().await;
    h.env_service
        .store
        .write("shared.env", "SHARED=1", false)
        .await
        .unwrap();
    seed_project_with_defaults(
        &h,
        PROJECT_ID,
        vec![location("a1", "/srv/project")],
        env_defaults(&["shared.env"]),
    )
    .await;

    let (reply, command) = create_and_capture(
        &mut h,
        json!({
            "agent_id": "a1",
            "name": "from-defaults",
            "working_dir": "/srv/project",
            "project_id": PROJECT_ID,
        }),
    )
    .await;

    assert_eq!(reply["payload"]["success"], true);
    let snapshots = command["payload"]["env_snapshots"].as_array().unwrap();
    assert_eq!(snapshots.len(), 1);
    assert_eq!(snapshots[0]["name"], "shared.env");
    let stored = h
        .env_service
        .bindings
        .get("a1:from-defaults")
        .await
        .unwrap()
        .expect("the create-time binding is Session-owned");
    assert_eq!(stored.desired_revision, 1);
    assert_eq!(stored.profiles[0].profile.name, "shared.env");
}

/// SC-03 precedence: an explicit request selection outranks Project defaults.
#[tokio::test]
async fn project_session_create_explicit_env_selection_wins() {
    let mut h = handler_with_online_agent().await;
    h.env_service
        .store
        .write("shared.env", "SHARED=1", false)
        .await
        .unwrap();
    h.env_service
        .store
        .write("explicit.env", "EXPLICIT=1", false)
        .await
        .unwrap();
    seed_project_with_defaults(
        &h,
        PROJECT_ID,
        vec![location("a1", "/srv/project")],
        env_defaults(&["shared.env"]),
    )
    .await;

    let (reply, command) = create_and_capture(
        &mut h,
        json!({
            "agent_id": "a1",
            "name": "explicit",
            "working_dir": "/srv/project",
            "project_id": PROJECT_ID,
            "env_files": [{ "name": "explicit.env", "source": "server" }],
        }),
    )
    .await;

    assert_eq!(reply["payload"]["success"], true);
    let snapshots = command["payload"]["env_snapshots"].as_array().unwrap();
    assert_eq!(snapshots.len(), 1);
    assert_eq!(snapshots[0]["name"], "explicit.env");
    let stored = h
        .env_service
        .bindings
        .get("a1:explicit")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.profiles[0].profile.name, "explicit.env");
}

/// #3649: `inherit` states the Project-defaults intent explicitly and applies
/// the same ordered Server references the legacy empty-selection path uses.
#[tokio::test]
async fn explicit_inherit_mode_applies_project_defaults() {
    let mut h = handler_with_online_agent().await;
    h.env_service
        .store
        .write("shared.env", "SHARED=1", false)
        .await
        .unwrap();
    seed_project_with_defaults(
        &h,
        PROJECT_ID,
        vec![location("a1", "/srv/project")],
        env_defaults(&["shared.env"]),
    )
    .await;

    let (reply, command) = create_and_capture(
        &mut h,
        json!({
            "agent_id": "a1",
            "name": "explicit-inherit",
            "working_dir": "/srv/project",
            "project_id": PROJECT_ID,
            "env_selection_mode": "inherit",
        }),
    )
    .await;

    assert_eq!(reply["payload"]["success"], true);
    let snapshots = command["payload"]["env_snapshots"].as_array().unwrap();
    assert_eq!(snapshots.len(), 1);
    assert_eq!(snapshots[0]["name"], "shared.env");
    let stored = h
        .env_service
        .bindings
        .get("a1:explicit-inherit")
        .await
        .unwrap()
        .expect("inherit materializes the Session-owned binding");
    assert_eq!(stored.profiles[0].profile.name, "shared.env");
}

/// `inherit` and an explicit selection are contradictory intents; the request
/// is refused instead of silently preferring one of them.
#[tokio::test]
async fn explicit_inherit_mode_rejects_an_explicit_selection() {
    let mut h = handler_with_online_agent().await;
    seed_project_with_defaults(
        &h,
        PROJECT_ID,
        vec![location("a1", "/srv/project")],
        env_defaults(&["shared.env"]),
    )
    .await;

    let reply = create_reply(
        &mut h,
        json!({
            "agent_id": "a1",
            "name": "contradictory",
            "working_dir": "/srv/project",
            "project_id": PROJECT_ID,
            "env_selection_mode": "inherit",
            "env_files": [{ "name": "explicit.env", "source": "server" }],
        }),
    )
    .await;

    assert_eq!(reply["payload"]["success"], false);
    assert!(
        reply["payload"]["error"]
            .as_str()
            .unwrap()
            .contains("cannot be combined with env_files"),
        "{reply}"
    );
    assert!(h.session_registry.get("a1:contradictory").await.is_none());
}

/// Inheriting is meaningless without a Project to inherit from.
#[tokio::test]
async fn explicit_inherit_mode_requires_a_project() {
    let mut h = handler_with_online_agent().await;

    let reply = create_reply(
        &mut h,
        json!({
            "agent_id": "a1",
            "name": "no-project",
            "env_selection_mode": "inherit",
        }),
    )
    .await;

    assert_eq!(reply["payload"]["success"], false);
    assert!(
        reply["payload"]["error"]
            .as_str()
            .unwrap()
            .contains("requires a Project"),
        "{reply}"
    );
}

/// `replace` is the complete ordered selection, including the explicit empty
/// list that binds no environment even when the Project declares defaults.
#[tokio::test]
async fn explicit_replace_mode_uses_the_request_exactly() {
    let mut h = handler_with_online_agent().await;
    h.env_service
        .store
        .write("shared.env", "SHARED=1", false)
        .await
        .unwrap();
    h.env_service
        .store
        .write("explicit.env", "EXPLICIT=1", false)
        .await
        .unwrap();
    seed_project_with_defaults(
        &h,
        PROJECT_ID,
        vec![location("a1", "/srv/project")],
        env_defaults(&["shared.env"]),
    )
    .await;

    let (reply, command) = create_and_capture(
        &mut h,
        json!({
            "agent_id": "a1",
            "name": "explicit-replace",
            "working_dir": "/srv/project",
            "project_id": PROJECT_ID,
            "env_selection_mode": "replace",
            "env_files": [{ "name": "explicit.env", "source": "server" }],
        }),
    )
    .await;
    assert_eq!(reply["payload"]["success"], true);
    let snapshots = command["payload"]["env_snapshots"].as_array().unwrap();
    assert_eq!(snapshots.len(), 1);
    assert_eq!(snapshots[0]["name"], "explicit.env");

    let (reply, command) = create_and_capture(
        &mut h,
        json!({
            "agent_id": "a1",
            "name": "explicit-empty",
            "working_dir": "/srv/project",
            "project_id": PROJECT_ID,
            "env_selection_mode": "replace",
            "env_files": [],
        }),
    )
    .await;
    assert_eq!(reply["payload"]["success"], true);
    assert_eq!(command["payload"]["env_snapshots"], json!([]));
    assert!(
        h.env_service
            .bindings
            .get("a1:explicit-empty")
            .await
            .unwrap()
            .is_none(),
        "an explicit empty replacement starts from no binding"
    );
}

/// An unsupported mode is its own deterministic refusal, not the generic
/// malformed-payload error.
#[tokio::test]
async fn unsupported_env_selection_mode_is_refused_deterministically() {
    let mut h = handler_with_online_agent().await;

    let reply = create_reply(
        &mut h,
        json!({
            "agent_id": "a1",
            "name": "bad-mode",
            "env_selection_mode": "append",
        }),
    )
    .await;

    assert_eq!(reply["payload"]["success"], false);
    assert!(
        reply["payload"]["error"]
            .as_str()
            .unwrap()
            .contains("env_selection_mode must be 'inherit' or 'replace'"),
        "{reply}"
    );
}

/// A missing inherited reference fails the create visibly; it never falls back
/// to an empty or different environment.
#[tokio::test]
async fn inherit_mode_fails_visibly_when_a_default_is_missing() {
    let mut h = handler_with_online_agent().await;
    seed_project_with_defaults(
        &h,
        PROJECT_ID,
        vec![location("a1", "/srv/project")],
        env_defaults(&["missing.env"]),
    )
    .await;

    let reply = create_reply(
        &mut h,
        json!({
            "agent_id": "a1",
            "name": "missing-default",
            "working_dir": "/srv/project",
            "project_id": PROJECT_ID,
            "env_selection_mode": "inherit",
        }),
    )
    .await;

    assert_eq!(reply["payload"]["success"], false);
    assert!(
        reply["payload"]["error"]
            .as_str()
            .unwrap()
            .contains("Env file not found"),
        "{reply}"
    );
    assert!(h.session_registry.get("a1:missing-default").await.is_none());
}

/// SC-03 immutability: a later Project defaults edit does not touch an
/// existing Session's realized binding.
#[tokio::test]
async fn project_defaults_edit_does_not_change_an_existing_session() {
    let mut h = handler_with_online_agent().await;
    h.env_service
        .store
        .write("shared.env", "SHARED=1", false)
        .await
        .unwrap();
    h.env_service
        .store
        .write("other.env", "OTHER=1", false)
        .await
        .unwrap();
    seed_project_with_defaults(
        &h,
        PROJECT_ID,
        vec![location("a1", "/srv/project")],
        env_defaults(&["shared.env"]),
    )
    .await;
    let (reply, _) = create_and_capture(
        &mut h,
        json!({
            "agent_id": "a1",
            "name": "stable",
            "working_dir": "/srv/project",
            "project_id": PROJECT_ID,
        }),
    )
    .await;
    assert_eq!(reply["payload"]["success"], true);

    let mut updated = crate::db::ProjectRow {
        project_id: PROJECT_ID.to_string(),
        revision: 1,
        name: "Fixtures".to_string(),
        description: None,
        source: None,
        locations: vec![location("a1", "/srv/project")],
        session_defaults: env_defaults(&["other.env"]),
        image_digest: None,
        created_at: 1,
        updated_at: 2,
    };
    updated.updated_at = 3;
    h.db.update_project(&updated).await.unwrap().unwrap();

    let stored = h
        .env_service
        .bindings
        .get("a1:stable")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.profiles[0].profile.name, "shared.env");
}

/// A create that is refused before any Agent command is sent.
async fn create_reply(h: &mut ConnectionHandler, payload: serde_json::Value) -> serde_json::Value {
    parse_reply(
        h.handle_message(proto_msg("server.session.create", payload))
            .await
            .unwrap(),
    )
}

// ---- #4729: explicit Session parent association ----

const PARENT_REF: (&str, &str) = ("b:parent", "11111111-1111-4111-8111-111111111111");

fn parent_json() -> serde_json::Value {
    json!({ "session_id": PARENT_REF.0, "instance_id": PARENT_REF.1 })
}

async fn command_request(rx: &mut crate::server::outbound::OutboundReceiver) -> serde_json::Value {
    let wire = rx.recv().await.expect("Agent received the create command");
    let parsed: serde_json::Value =
        serde_json::from_str(wire.message.to_text().unwrap()).expect("command JSON");
    parsed
}

#[tokio::test]
async fn session_create_forwards_and_confirms_a_declared_parent() {
    let mut h = handler_with_online_agent().await;
    let (sender, mut rx) = WsMessageSender::new();
    let generation = h.command_broker.new_connection_generation();
    h.command_broker.claim_agent("a1", generation, sender).await;

    let broker = Arc::clone(&h.command_broker);
    let request = parent_json();
    let create = h.handle_message(proto_msg(
        "server.session.create",
        json!({ "agent_id": "a1", "name": "child", "parent": request }),
    ));
    let agent = async move {
        let command = command_request(&mut rx).await;
        assert_eq!(command["payload"]["parent"], parent_json());
        let request_id = command["payload"]["request_id"].as_str().unwrap();
        broker
            .resolve_command(
                "a1",
                request_id,
                json!({
                    "success": true,
                    "session_name": "child",
                    "instance_id": "22222222-2222-4222-8222-222222222222",
                    "parent": parent_json(),
                }),
            )
            .await;
    };
    let (action, ()) = tokio::join!(create, agent);
    let reply = parse_reply(action.unwrap());
    assert_eq!(reply["payload"]["success"], true);
    assert_eq!(reply["payload"]["parent"], parent_json());
    assert_eq!(reply["payload"]["session_id"], "a1:child");

    // The committed association is visible in the existing list projection.
    let listed = h.session_registry.get("a1:child").await.expect("row");
    assert_eq!(
        listed
            .parent
            .as_ref()
            .map(|parent| parent.session_id.as_str()),
        Some(PARENT_REF.0)
    );
}

#[tokio::test]
async fn project_create_commits_the_parent_and_the_existing_list_projects_it() {
    let mut h = handler_with_online_agent().await;
    seed_project(&h, PROJECT_ID, vec![location("a1", "/srv/project")]).await;
    let (sender, mut rx) = WsMessageSender::new();
    let generation = h.command_broker.new_connection_generation();
    h.command_broker.claim_agent("a1", generation, sender).await;

    let broker = Arc::clone(&h.command_broker);
    let create = h.handle_message(proto_msg(
        "server.session.create",
        json!({
            "agent_id": "a1",
            "name": "project-child",
            "working_dir": "/srv/project",
            "project_id": PROJECT_ID,
            "parent": parent_json(),
        }),
    ));
    let agent = async move {
        let command = command_request(&mut rx).await;
        assert_eq!(command["payload"]["parent"], parent_json());
        let request_id = command["payload"]["request_id"].as_str().unwrap();
        broker
            .resolve_command(
                "a1",
                request_id,
                json!({
                    "success": true,
                    "session_name": "project-child",
                    "instance_id": "22222222-2222-4222-8222-222222222222",
                    "parent": parent_json(),
                }),
            )
            .await;
    };
    let (action, ()) = tokio::join!(create, agent);
    let reply = parse_reply(action.unwrap());
    assert_eq!(reply["payload"]["success"], true);
    assert_eq!(reply["payload"]["project_id"], PROJECT_ID);
    assert_eq!(reply["payload"]["parent"], parent_json());

    // The existing Server list is the readback: same incarnation, same
    // declared association, same Project membership.
    let listed = parse_reply(
        h.handle_message(proto_msg("server.session.list", json!({})))
            .await
            .unwrap(),
    );
    let child = listed["payload"]["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|session| session["session_id"] == "a1:project-child")
        .expect("created Session is listed");
    assert_eq!(child["parent"], parent_json());
    assert_eq!(child["project_id"], PROJECT_ID);
    assert_eq!(child["instance_id"], "22222222-2222-4222-8222-222222222222");
}

#[tokio::test]
async fn a_requested_parent_the_agent_does_not_confirm_is_a_partial_failure() {
    let mut h = handler_with_online_agent().await;
    let (sender, mut rx) = WsMessageSender::new();
    let generation = h.command_broker.new_connection_generation();
    h.command_broker.claim_agent("a1", generation, sender).await;

    let broker = Arc::clone(&h.command_broker);
    let create = h.handle_message(proto_msg(
        "server.session.create",
        json!({ "agent_id": "a1", "name": "child", "parent": parent_json() }),
    ));
    // A legacy Agent ignores the field and reports success for the Session.
    let agent = async move {
        let command = command_request(&mut rx).await;
        let request_id = command["payload"]["request_id"].as_str().unwrap();
        broker
            .resolve_command(
                "a1",
                request_id,
                json!({ "success": true, "session_name": "child" }),
            )
            .await;
    };
    let (action, ()) = tokio::join!(create, agent);
    let reply = parse_reply(action.unwrap());
    assert_eq!(reply["payload"]["success"], false);
    assert_eq!(reply["payload"]["session_id"], "a1:child");
    assert!(
        reply["payload"]["error"]
            .as_str()
            .unwrap()
            .contains("parent association could not be confirmed"),
        "{}",
        reply["payload"]["error"]
    );
    assert!(reply["payload"]["parent"].is_null());
}

#[tokio::test]
async fn session_create_refuses_malformed_and_self_parents_before_side_effects() {
    let mut h = handler_with_online_agent().await;
    for (payload, expected) in [
        (
            json!({ "session_id": "b:parent", "instance_id": "not-a-uuid" }),
            "invalid parent",
        ),
        (
            json!({ "session_id": "b:parent", "instance_id": PARENT_REF.1, "kind": "x" }),
            "invalid parent",
        ),
        (
            json!({ "session_id": "a1:child", "instance_id": PARENT_REF.1 }),
            "cannot declare itself",
        ),
    ] {
        let action = h
            .handle_message(proto_msg(
                "server.session.create",
                json!({ "agent_id": "a1", "name": "child", "parent": payload }),
            ))
            .await
            .unwrap();
        let reply = parse_reply(action);
        assert_eq!(reply["payload"]["success"], false);
        assert!(
            reply["payload"]["error"]
                .as_str()
                .unwrap()
                .contains(expected),
            "{}",
            reply["payload"]["error"]
        );
    }
}

async fn seed_project_parent(h: &ConnectionHandler) {
    seed_project(h, PROJECT_ID, vec![location("a1", "/srv/project")]).await;
    let (agent_id, session_name) = PARENT_REF.0.split_once(':').unwrap();
    let parent = crate::server::handler::parse_agent_sessions(
        agent_id,
        &json!({"sessions": [{
            "name": session_name,
            "instance_id": PARENT_REF.1,
        }]}),
    )
    .pop()
    .unwrap();
    let mutation = crate::db::SessionProjectBindingSet {
        session_id: parent.session_id.clone(),
        agent_id: parent.agent_id.clone(),
        project_id: PROJECT_ID.to_string(),
        incarnation_id: PARENT_REF.1.to_string(),
        agent_created_at: parent.created_at.timestamp(),
        updated_at: parent.created_at.timestamp(),
    };
    h.session_registry.update_session(parent).await;
    assert!(matches!(
        h.db.set_session_project_binding_if_revision(&mutation, Some(0))
            .await
            .unwrap(),
        crate::db::SessionProjectBindingSetOutcome::Applied(_)
    ));
}

#[tokio::test]
async fn project_session_create_inherits_persisted_membership_from_the_exact_parent() {
    let mut h = handler_with_online_agent().await;
    seed_project_parent(&h).await;
    let (sender, mut sink) = WsMessageSender::new();
    let generation = h.command_broker.new_connection_generation();
    h.command_broker.claim_agent("a1", generation, sender).await;
    let broker = Arc::clone(&h.command_broker);
    let create = h.handle_message(proto_msg(
        "server.session.create",
        json!({
            "agent_id": "a1", "name": "inherited-project",
            "working_dir": "/srv/project", "parent": parent_json(),
        }),
    ));
    let agent = async move {
        let command = command_request(&mut sink).await;
        assert_eq!(command["payload"]["parent"], parent_json());
        broker
            .resolve_command(
                "a1",
                command["payload"]["request_id"].as_str().unwrap(),
                json!({
                    "success": true, "instance_id": "6b17346f-89da-467d-97a2-cc89b5125f20",
                    "parent": parent_json(),
                }),
            )
            .await;
    };
    let (action, ()) = tokio::join!(create, agent);
    let reply = parse_reply(action.unwrap());
    assert_eq!(reply["payload"]["success"], true);
    assert_eq!(reply["payload"]["project_id"], PROJECT_ID);
}

#[tokio::test]
async fn project_session_create_rejects_a_project_conflicting_with_the_parent() {
    let mut h = handler_with_online_agent().await;
    seed_project_parent(&h).await;
    let other_project = "project-f8ca064c-9e67-4acb-848e-d0a7b1991aaa";
    seed_project(
        &h,
        other_project,
        vec![ProjectLocation::from_legacy(
            other_project,
            "a1",
            "/srv/project",
            false,
            1,
            1,
        )],
    )
    .await;
    let (sender, mut sink) = WsMessageSender::new();
    let generation = h.command_broker.new_connection_generation();
    h.command_broker.claim_agent("a1", generation, sender).await;
    let action = h
        .handle_message(proto_msg(
            "server.session.create",
            json!({
                "agent_id": "a1", "name": "conflicting-project",
                "working_dir": "/srv/project", "parent": parent_json(),
                "project_id": other_project,
            }),
        ))
        .await
        .unwrap();
    let reply = parse_reply(action);
    assert_eq!(reply["payload"]["success"], false);
    assert_eq!(
        reply["payload"]["context_error"],
        "PROJECT_CONTEXT_CONFLICT"
    );
    assert!(
        sink.try_recv().is_err(),
        "the refusal must precede an Agent command"
    );
    assert!(h
        .session_registry
        .get("a1:conflicting-project")
        .await
        .is_none());
}

#[tokio::test]
async fn session_create_refuses_a_known_parent_incarnation_mismatch() {
    use crate::registry::session::{SessionInfo, SessionStatus};
    let mut h = handler_with_online_agent().await;
    let now = chrono::Utc::now();
    h.session_registry
        .update_session(SessionInfo {
            session_id: PARENT_REF.0.to_string(),
            agent_id: "b".to_string(),
            session_name: "parent".to_string(),
            status: SessionStatus::Detached,
            window_count: 1,
            attached_clients: 0,
            foreground_command: None,
            working_dir: None,
            instance_id: Some("33333333-3333-4333-8333-333333333333".to_string()),
            server_instance_id: None,
            native_session_id: None,
            parent: None,
            metadata: None,
            activity: None,
            activity_epoch: None,
            activity_generation: 0,
            created_at: now,
            last_activity: now,
        })
        .await;

    let action = h
        .handle_message(proto_msg(
            "server.session.create",
            json!({ "agent_id": "a1", "name": "child", "parent": parent_json() }),
        ))
        .await
        .unwrap();
    let reply = parse_reply(action);
    assert_eq!(reply["payload"]["success"], false);
    assert!(
        reply["payload"]["error"]
            .as_str()
            .unwrap()
            .contains("same-name replacement is never substituted"),
        "{}",
        reply["payload"]["error"]
    );
}

#[tokio::test]
async fn standalone_create_returns_all_observed_location_and_worktree_candidates() {
    let mut h = handler_with_online_agent().await;
    let linked_project = "project-f8ca064c-9e67-4acb-848e-d0a7b1991aaa";
    seed_project(&h, PROJECT_ID, vec![location("a1", "/declared/link")]).await;
    seed_project(&h, linked_project, vec![location("a1", "/repo/sub")]).await;
    let (sender, mut sink) = WsMessageSender::new();
    let generation = h.command_broker.new_connection_generation();
    h.command_broker.claim_agent("a1", generation, sender).await;
    let broker = Arc::clone(&h.command_broker);
    let create = h.handle_message(proto_msg(
        "server.session.create",
        json!({
            "agent_id":"a1", "name":"standalone-candidates", "working_dir":"/checkout/sub/nested",
            "scope":{"kind":"standalone","reason":"investigation"}
        }),
    ));
    let observed = async {
        for (path, canonical, root) in [
            ("/checkout/sub/nested", "/checkout/sub/nested", "/checkout"),
            ("/declared/link", "/checkout", "/checkout"),
            ("/repo/sub", "/repo/sub", "/repo"),
        ] {
            let cmd = command_request(&mut sink).await;
            assert_eq!(cmd["msg_type"], "agent.directory.list");
            assert_eq!(cmd["payload"]["path"], path);
            assert_eq!(cmd["payload"]["observe_repository"], true);
            broker.resolve_command("a1", cmd["payload"]["request_id"].as_str().unwrap(),
                json!({"success":true,"path":canonical,"repository":{"kind":"worktree","root":root,"common_dir":"/repo/.git"}})).await;
        }
    };
    let (reply, ()) = tokio::join!(create, observed);
    let reply = parse_reply(reply.unwrap());
    let mut expected = vec![PROJECT_ID, linked_project];
    expected.sort_unstable();
    assert_eq!(
        reply["payload"]["context_error"],
        "PROJECT_CONTEXT_REQUIRED"
    );
    assert_eq!(reply["payload"]["candidate_project_ids"], json!(expected));
    assert!(sink.try_recv().is_err());
}

#[tokio::test]
async fn authenticated_harness_project_refuses_conflicting_scope_before_agent_dispatch() {
    let mut h = handler_with_online_agent().await;
    seed_project(&h, PROJECT_ID, vec![location("a1", "/repo")]).await;
    let project = h.db.get_project(PROJECT_ID).await.unwrap().unwrap();
    let (sender, mut sink) = WsMessageSender::new();
    let generation = h.command_broker.new_connection_generation();
    h.command_broker.claim_agent("a1", generation, sender).await;
    let request = ProtocolMessage::new(
        "server.session.create",
        "internal",
        0,
        json!({
            "agent_id":"a1", "name":"harness-child","working_dir":"/repo",
            "scope":{"kind":"standalone","reason":"independent"}
        }),
    );
    let reply = parse_reply(
        h.create_with_project_context(request, Some(&project))
            .await
            .unwrap(),
    );
    assert_eq!(
        reply["payload"]["context_error"],
        "PROJECT_CONTEXT_CONFLICT"
    );
    assert_eq!(
        reply["payload"]["candidate_project_ids"],
        json!([PROJECT_ID])
    );
    assert!(sink.try_recv().is_err());
}

#[tokio::test]
async fn authenticated_harness_project_reaches_persisted_membership_without_a_wire_project() {
    let mut h = handler_with_online_agent().await;
    seed_project(&h, PROJECT_ID, vec![location("a1", "/repo")]).await;
    let project = h.db.get_project(PROJECT_ID).await.unwrap().unwrap();
    let (sender, mut sink) = WsMessageSender::new();
    let generation = h.command_broker.new_connection_generation();
    h.command_broker.claim_agent("a1", generation, sender).await;
    let broker = Arc::clone(&h.command_broker);
    let request = ProtocolMessage::new(
        "server.session.create",
        "internal",
        0,
        json!({
            "agent_id":"a1", "name":"harness-child", "working_dir":"/repo"
        }),
    );
    let create = h.create_with_project_context(request, Some(&project));
    let ack = async {
        let cmd = command_request(&mut sink).await;
        broker
            .resolve_command(
                "a1",
                cmd["payload"]["request_id"].as_str().unwrap(),
                json!({"success":true, "instance_id":"6b17346f-89da-467d-97a2-cc89b5125f20"}),
            )
            .await;
    };
    let (reply, ()) = tokio::join!(create, ack);
    let reply = parse_reply(reply.unwrap());
    assert_eq!(reply["payload"]["success"], true);
    assert_eq!(reply["payload"]["project_id"], PROJECT_ID);
    let binding =
        h.db.get_session_project_binding("a1:harness-child")
            .await
            .unwrap()
            .unwrap();
    assert_eq!(binding.project_id, PROJECT_ID);
}

async fn advertise_create_receipts(handler: &ConnectionHandler) {
    let mut agent = handler.agent_registry.get("a1").await.unwrap();
    agent.protocol_manifest = Some(serde_json::from_value(json!({
        "provider":"test-agent","protocols":{"agent.session.create-receipt":{"versions":[1],"wire":["agent.session.create-receipt"]}}
    })).unwrap());
    handler.agent_registry.register(agent).await;
}

#[tokio::test]
async fn scoped_create_reconciles_a_late_receipt_without_sending_a_second_command() {
    let mut handler = handler_with_online_agent().await;
    advertise_create_receipts(&handler).await;
    seed_project(&handler, PROJECT_ID, vec![location("a1", "/srv/project")]).await;
    let (sender, mut commands) = WsMessageSender::new();
    let generation = handler.command_broker.new_connection_generation();
    handler
        .command_broker
        .claim_agent("a1", generation, sender)
        .await;
    let payload = json!({
        "agent_id": "a1", "name": "delayed", "working_dir": "/srv/project",
        "scope": {"kind": "project", "project_id": PROJECT_ID},
        "attempt_id": "fe9c718a-29ca-4298-82e4-be68ec77a64d",
    });
    let (first, command) = tokio::join!(
        create_reply(&mut handler, payload.clone()),
        command_request(&mut commands)
    );
    assert_eq!(first["payload"]["success"], false);
    let command_id = command["payload"]["request_id"].as_str().unwrap();
    let instance = "86dd8c38-b2b5-4a05-9665-c46e16154091";
    let ack = json!({"success":true, "session_name":"delayed", "instance_id":instance});
    handler
        .db
        .observe_create_receipt("another-agent", command_id, &ack)
        .await
        .unwrap();
    let unresolved = create_reply(&mut handler, payload.clone()).await;
    assert_eq!(unresolved["payload"]["success"], false);
    assert!(handler
        .db
        .get_session_project_binding("a1:delayed")
        .await
        .unwrap()
        .is_none());
    let observed = crate::server::handler::parse_agent_sessions("a1", &json!({
        "sessions":[{"name":"delayed", "created_at":chrono::Utc::now().timestamp(), "instance_id":instance}]
    })).pop().unwrap();
    handler.session_registry.update_session(observed).await;
    handler
        .db
        .observe_create_receipt("a1", command_id, &ack)
        .await
        .unwrap();
    for _ in 0..2 {
        let reply = create_reply(&mut handler, payload.clone()).await;
        assert_eq!(reply["payload"]["success"], true, "{reply}");
        assert_eq!(reply["payload"]["instance_id"], instance);
        assert_eq!(reply["payload"]["project_id"], PROJECT_ID);
    }
    let mut changed = payload;
    changed["name"] = json!("different");
    let conflict = create_reply(&mut handler, changed).await;
    assert_eq!(
        conflict["payload"]["context_error"],
        "PROJECT_CONTEXT_CONFLICT"
    );
    assert!(commands.try_recv().is_err());
}

#[tokio::test]
async fn scoped_create_requires_an_observed_parent_even_for_standalone() {
    let mut h = handler_with_online_agent().await;
    let (sender, mut sink) = WsMessageSender::new();
    let generation = h.command_broker.new_connection_generation();
    h.command_broker.claim_agent("a1", generation, sender).await;
    let reply = parse_reply(
        h.handle_message(proto_msg(
            "server.session.create",
            json!({
                "agent_id":"a1", "name":"unobserved-parent", "parent":parent_json(),
                "scope":{"kind":"standalone", "reason":"investigation"}
            }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(
        reply["payload"]["context_error"],
        "PROJECT_CONTEXT_CONFLICT"
    );
    assert!(sink.try_recv().is_err());
}

#[tokio::test]
async fn pending_attempt_recovers_lost_ack_using_only_a_read_on_the_reconnected_agent() {
    let mut h = handler_with_online_agent().await;
    seed_project(&h, PROJECT_ID, vec![location("a1", "/srv/project")]).await;
    advertise_create_receipts(&h).await;
    let (sender, mut commands) = WsMessageSender::new();
    let generation = h.command_broker.new_connection_generation();
    h.command_broker.claim_agent("a1", generation, sender).await;
    let payload = json!({
        "agent_id":"a1","name":"lost-ack","working_dir":"/srv/project",
        "scope":{"kind":"project","project_id":PROJECT_ID},"attempt_id":uuid::Uuid::new_v4().to_string()
    });
    let (first, command) = tokio::join!(
        create_reply(&mut h, payload.clone()),
        command_request(&mut commands)
    );
    assert_eq!(first["payload"]["success"], false);
    assert_eq!(command["payload"]["persist_receipt"], true);
    let original_id = command["payload"]["request_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let instance = "df683ad0-4190-463e-8ced-6a92737f8424";
    let observed = crate::server::handler::parse_agent_sessions("a1", &json!({
        "sessions":[{"name":"lost-ack","instance_id":instance,"created_at":chrono::Utc::now().timestamp()}]
    })).pop().unwrap();
    h.session_registry.update_session(observed).await;
    let (sender, mut commands) = WsMessageSender::new();
    let generation = h.command_broker.new_connection_generation();
    h.command_broker.claim_agent("a1", generation, sender).await;
    for (command_id, receipt_instance, expected) in [
        ("other", instance, false),
        (&original_id, "other", false),
        (&original_id, instance, true),
    ] {
        let broker = Arc::clone(&h.command_broker);
        let read = async {
            let query = command_request(&mut commands).await;
            assert_eq!(query["msg_type"], "agent.session.create-receipt");
            assert_eq!(query["payload"]["command_id"], original_id);
            assert_eq!(query["payload"]["instance_id"], instance);
            broker.resolve_command("a1",query["payload"]["request_id"].as_str().unwrap(),
                json!({"success":true,"receipt":{"command":"session.create","request_id":command_id,
                    "success":true,"session_name":"lost-ack","instance_id":receipt_instance}})).await;
        };
        let (reply, ()) = tokio::join!(create_reply(&mut h, payload.clone()), read);
        assert_eq!(reply["payload"]["success"], expected, "{reply}");
        if expected {
            assert_eq!(reply["payload"]["project_id"], PROJECT_ID);
        }
    }
    assert!(commands.try_recv().is_err());
}

#[tokio::test]
async fn legacy_agent_refuses_scoped_creation_before_reserving_the_attempt() {
    use crate::db::entities::session_create_attempts;
    use sea_orm::EntityTrait;
    let mut h = handler_with_online_agent().await;
    let (sender, mut sink) = WsMessageSender::new();
    let generation = h.command_broker.new_connection_generation();
    h.command_broker.claim_agent("a1", generation, sender).await;
    let attempt = uuid::Uuid::new_v4().to_string();
    let reply = create_reply(
        &mut h,
        json!({
            "agent_id":"a1","name":"legacy","scope":{"kind":"standalone","reason":"isolated test"},
            "attempt_id":attempt
        }),
    )
    .await;
    assert_eq!(reply["payload"]["success"], false);
    assert!(reply["payload"]["error"]
        .as_str()
        .unwrap()
        .contains("receipt readback v1"));
    assert!(sink.try_recv().is_err());
    assert!(session_create_attempts::Entity::find_by_id(attempt)
        .one(h.db.connection())
        .await
        .unwrap()
        .is_none());
}
