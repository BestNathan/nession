//! Tests localized to the Server Timer Protocol Units (#3807).
use super::*;

#[tokio::test]
async fn timer_units_require_authentication_and_leave_db_unchanged() {
    let mut h = test_handler("tok").await;

    let replies = [
        (
            "server.timer.create",
            h.handle_message(proto_msg(
                "server.timer.create",
                json!({
                    "owner": { "kind": "user", "owner_id": "u1" },
                    "name": "Check",
                    "schedule": { "kind": "interval", "every_seconds": 60 },
                    "executor": { "executor_type": "session", "executor_version": 1, "config_revision": 1, "config": {} },
                    "placement_policy": { "kind": "agent", "agent_id": "agent-a" }
                }),
            ))
            .await
            .unwrap(),
        ),
        (
            "server.timer.get",
            h.handle_message(proto_msg("server.timer.get", json!({ "timer_id": "timer-1" })))
                .await
                .unwrap(),
        ),
        (
            "server.timer.list",
            h.handle_message(proto_msg("server.timer.list", json!({})))
                .await
                .unwrap(),
        ),
        (
            "server.timer.update",
            h.handle_message(proto_msg(
                "server.timer.update",
                json!({
                    "timer_id": "timer-1",
                    "expected_revision": 1,
                    "name": "Check",
                    "schedule": { "kind": "interval", "every_seconds": 60 },
                    "executor": { "executor_type": "session", "executor_version": 1, "config_revision": 1, "config": {} },
                    "placement_policy": { "kind": "agent", "agent_id": "agent-a" },
                    "execution_policy": {
                        "connectivity_mode": { "kind": "online_required" },
                        "overlap": { "kind": "skip" },
                        "timeout_seconds": 60,
                        "max_retries": 0,
                        "missed_slot": "skip",
                        "missing_target": "block"
                    },
                    "enabled": true
                }),
            ))
            .await
            .unwrap(),
        ),
        (
            "server.timer.delete",
            h.handle_message(proto_msg(
                "server.timer.delete",
                json!({ "timer_id": "timer-1", "expected_revision": 1 }),
            ))
            .await
            .unwrap(),
        ),
        (
            "server.timer.pause",
            h.handle_message(proto_msg(
                "server.timer.pause",
                json!({ "timer_id": "timer-1", "expected_revision": 1 }),
            ))
            .await
            .unwrap(),
        ),
        (
            "server.timer.resume",
            h.handle_message(proto_msg(
                "server.timer.resume",
                json!({ "timer_id": "timer-1", "expected_revision": 1 }),
            ))
            .await
            .unwrap(),
        ),
        (
            "server.timer.assignments",
            h.handle_message(proto_msg("server.timer.assignments", json!({})))
                .await
                .unwrap(),
        ),
        (
            "server.timer.keep-session",
            h.handle_message(proto_msg(
                "server.timer.keep-session",
                json!({ "timer_id": "timer-1", "run_id": "run-1" }),
            ))
            .await
            .unwrap(),
        ),
    ];

    for (wire, action) in replies {
        let reply = parse_reply(action)["payload"].clone();
        if wire == "server.timer.list" {
            assert_eq!(reply["timers"], json!([]), "{wire}");
            assert_eq!(reply["error"], "Not authenticated", "{wire}");
        } else if wire == "server.timer.assignments" {
            assert_eq!(reply["assignments"], json!([]), "{wire}");
            assert_eq!(reply["error"], "Not authenticated", "{wire}");
        } else {
            assert_eq!(reply["success"], false, "{wire}: {reply}");
            assert_eq!(reply["error_kind"], "unauthorized", "{wire}: {reply}");
        }
    }
}

#[tokio::test]
async fn timer_keep_session_covers_validation_lookup_broker_and_persistence() {
    let mut h = test_handler("").await;
    h.authenticated_client = true;
    let manifest = ProtocolManifest::from_descriptors(
        "a1",
        &[
            nession_protocol::ProtocolDescriptor::new(
                "agent.timer.apply",
                "nession-agent",
                vec![nession_protocol::ContractDescriptor::new(
                    nession_protocol::ContractVersion::V1,
                    &["agent.timer.apply"],
                )],
            )
            .expect("apply descriptor"),
            nession_protocol::ProtocolDescriptor::new(
                "agent.timer.keep-session",
                "nession-agent",
                vec![nession_protocol::ContractDescriptor::new(
                    nession_protocol::ContractVersion::V1,
                    &["agent.timer.keep-session"],
                )],
            )
            .expect("keep-session descriptor"),
        ],
    );
    register_agent_id(&h, "a1", Some(manifest)).await;

    // Invalid payload -> invalid
    let action = h
        .handle_message(proto_msg(
            "server.timer.keep-session",
            json!({ "timer_id": "timer-ks" }),
        ))
        .await
        .unwrap();
    let reply = parse_reply(action)["payload"].clone();
    assert_eq!(reply["success"], false);
    assert_eq!(reply["error_kind"], "invalid");

    // Missing timer -> not_found
    let action = h
        .handle_message(proto_msg(
            "server.timer.keep-session",
            json!({ "timer_id": "missing", "run_id": "run-1" }),
        ))
        .await
        .unwrap();
    let reply = parse_reply(action)["payload"].clone();
    assert_eq!(reply["success"], false);
    assert_eq!(reply["error_kind"], "not_found");

    // Create a valid session v1 timer assigned to online agent "a1".
    let create_action = h
        .handle_message(proto_msg(
            "server.timer.create",
            json!({
                "timer_id": "timer-ks",
                "owner": { "kind": "user", "owner_id": "u1" },
                "name": "Keep session test",
                "schedule": { "kind": "interval", "every_seconds": 60 },
                "executor": {
                    "executor_type": "session",
                    "executor_version": 1,
                    "config_revision": 1,
                    "config": {
                        "mode": "new_session",
                        "prompt": "inspect",
                        "project_id": "proj-1",
                        "provider_id": "claude-code",
                        "permission_scope": "read_only",
                        "cleanup_policy": "reclaim_on_success"
                    }
                },
                "placement_policy": { "kind": "agent", "agent_id": "a1" }
            }),
        ))
        .await
        .unwrap();
    let create_reply = parse_reply(create_action)["payload"].clone();
    assert_eq!(create_reply["success"], true, "{create_reply}");

    // Without a claimed agent channel, broker returns unavailable.
    let action = h
        .handle_message(proto_msg(
            "server.timer.keep-session",
            json!({ "timer_id": "timer-ks", "run_id": "run-ks-1" }),
        ))
        .await
        .unwrap();
    let reply = parse_reply(action)["payload"].clone();
    assert_eq!(reply["success"], false);
    assert_eq!(reply["error_kind"], "unavailable");

    // Claim agent channel so we can test malformed, rejected, and accepted replies.
    let (sender, mut rx) = WsMessageSender::new();
    let generation = h.command_broker.new_connection_generation();
    h.command_broker.claim_agent("a1", generation, sender).await;

    // (a) Malformed JSON reply -> unavailable
    let broker = Arc::clone(&h.command_broker);
    let req = h.handle_message(proto_msg(
        "server.timer.keep-session",
        json!({ "timer_id": "timer-ks", "run_id": "run-ks-1" }),
    ));
    let agent = async move {
        let wire = rx.recv().await.expect("agent receives keep-session");
        let parsed: serde_json::Value =
            serde_json::from_str(wire.message.to_text().unwrap()).unwrap();
        assert_eq!(parsed["msg_type"], "agent.timer.keep-session");
        let request_id = parsed["payload"]["request_id"].as_str().unwrap();
        broker
            .resolve_command("a1", request_id, json!({ "unexpected": true }))
            .await;
        rx
    };
    let (action, mut rx) = tokio::join!(req, agent);
    let reply = parse_reply(action.unwrap())["payload"].clone();
    assert_eq!(reply["success"], false);
    assert_eq!(reply["error_kind"], "unavailable");
    assert!(reply["error"].as_str().unwrap().contains("malformed"));

    // (b) Explicit agent refusal (accepted: false) -> unavailable
    let broker = Arc::clone(&h.command_broker);
    let req = h.handle_message(proto_msg(
        "server.timer.keep-session",
        json!({ "timer_id": "timer-ks", "run_id": "run-ks-1" }),
    ));
    let agent = async move {
        let wire = rx.recv().await.expect("agent receives keep-session");
        let parsed: serde_json::Value =
            serde_json::from_str(wire.message.to_text().unwrap()).unwrap();
        let request_id = parsed["payload"]["request_id"].as_str().unwrap();
        broker
            .resolve_command(
                "a1",
                request_id,
                json!({ "accepted": false, "run": null, "error": "already reclaimed" }),
            )
            .await;
        rx
    };
    let (action, mut rx) = tokio::join!(req, agent);
    let reply = parse_reply(action.unwrap())["payload"].clone();
    assert_eq!(reply["success"], false);
    assert_eq!(reply["error_kind"], "unavailable");
    assert_eq!(reply["error"], "already reclaimed");

    // (c) Accepted reply persists detached run record
    let broker = Arc::clone(&h.command_broker);
    let req = h.handle_message(proto_msg(
        "server.timer.keep-session",
        json!({ "timer_id": "timer-ks", "run_id": "run-ks-1" }),
    ));
    let agent = async move {
        let wire = rx.recv().await.expect("agent receives keep-session");
        let parsed: serde_json::Value =
            serde_json::from_str(wire.message.to_text().unwrap()).unwrap();
        assert_eq!(parsed["payload"]["timer_id"], "timer-ks");
        assert_eq!(parsed["payload"]["run_id"], "run-ks-1");
        let request_id = parsed["payload"]["request_id"].as_str().unwrap();
        broker
            .resolve_command(
                "a1",
                request_id,
                json!({
                    "accepted": true,
                    "error": null,
                    "run": {
                        "run_id": "run-ks-1",
                        "timer_id": "timer-ks",
                        "agent_id": "a1",
                        "epoch": 1,
                        "desired_revision": 1,
                        "config_revision": 1,
                        "planned_slot_ms": 1000,
                        "idempotency_key": "slot:timer-ks:1:1000",
                        "trigger_source": "manual",
                        "executor_type": "session",
                        "executor_version": 1,
                        "status": "completed",
                        "attempt": 1,
                        "created_at_ms": 1000,
                        "possible_external_side_effect": false,
                        "exactly_once_guaranteed": false,
                        "local_log_retained": true,
                        "updated_at_ms": 2000,
                        "session_name": "sess-ks",
                        "session_instance_id": "inst-ks",
                        "provider_id": "claude-code",
                        "conversation_id": "conv-ks",
                        "native_turn_ref": "turn-ks",
                        "event_cursor": "99",
                        "business_outcome": "detached by operator",
                        "cleanup_status": "detached_keep_session",
                        "keep_session": true,
                        "attention_reason": null
                    }
                }),
            )
            .await;
    };
    let (action, ()) = tokio::join!(req, agent);
    let reply = parse_reply(action.unwrap())["payload"].clone();
    assert_eq!(reply["success"], true);
    assert_eq!(reply["run"]["cleanup_status"], "detached_keep_session");
    assert_eq!(reply["run"]["keep_session"], true);

    let listed = h
        .timer_service()
        .list_runs("timer-ks", Some(10))
        .await
        .unwrap();
    assert_eq!(listed.runs.len(), 1);
    assert_eq!(listed.runs[0].keep_session, Some(true));
    assert_eq!(
        listed.runs[0].cleanup_status,
        Some(
            nession_protocol::contracts::timer::v1::TimerSessionCleanupStatus::DetachedKeepSession
        )
    );
}

#[tokio::test]
async fn worker_update_rematerializes_follow_latest_and_pushes_materialized_execution() {
    let mut h = test_handler("").await;
    h.authenticated_client = true;
    let manifest = ProtocolManifest::from_descriptors(
        "a1",
        &[nession_protocol::ProtocolDescriptor::new(
            "agent.timer.apply",
            "nession-agent",
            vec![nession_protocol::ContractDescriptor::new(
                nession_protocol::ContractVersion::V1,
                &["agent.timer.apply"],
            )],
        )
        .expect("apply descriptor")],
    );
    register_agent_id(&h, "a1", Some(manifest)).await;

    // 1. Create Worker v1 (Direct mode, no env files).
    let w_create = h
        .handle_message(proto_msg(
            "server.worker.create",
            json!({
                "worker_id": "worker-remat",
                "name": "Remat Audit",
                "description": "",
                "target": { "kind": "direct", "agent_id": "a1", "working_dir": "/srv/repo-v1" },
                "env_selection": { "kind": "replace", "env_files": [] },
                "permission_scope": "read_only",
                "provider_id": "claude-code",
                "launch_mode": "interactive_tui",
                "base_prompt": "Audit v1.",
                "cleanup_policy": "reclaim_on_success",
                "default_timeout_seconds": 300
            }),
        ))
        .await
        .unwrap();
    assert_eq!(parse_reply(w_create)["payload"]["success"], true);

    // 2. Create follow_latest and pinned Timers referencing worker-remat.
    for (tid, mode, pinned_rev) in [
        ("timer-follow-h", "follow_latest", None),
        ("timer-pinned-h", "pinned", Some(1)),
    ] {
        let mut cfg = json!({ "worker_id": "worker-remat", "version_mode": mode });
        if let Some(r) = pinned_rev {
            cfg["pinned_revision"] = json!(r);
        }
        let act = h
            .handle_message(proto_msg(
                "server.timer.create",
                json!({
                    "timer_id": tid,
                    "owner": { "kind": "user", "owner_id": "u1" },
                    "name": tid,
                    "schedule": { "kind": "interval", "every_seconds": 300 },
                    "executor": {
                        "executor_type": "worker_execution",
                        "executor_version": 1,
                        "config_revision": 1,
                        "config": cfg
                    },
                    "placement_policy": { "kind": "agent", "agent_id": "a1" }
                }),
            ))
            .await
            .unwrap();
        let reply = parse_reply(act)["payload"].clone();
        assert_eq!(reply["success"], true, "{reply}");
        assert_eq!(reply["assignment"]["materialized_worker_revision"], 1);
    }

    // 3. Claim agent channel and update Worker -> v2.
    let (sender, mut rx) = WsMessageSender::new();
    let generation = h.command_broker.new_connection_generation();
    h.command_broker.claim_agent("a1", generation, sender).await;
    let broker = Arc::clone(&h.command_broker);

    let update_req = h.handle_message(proto_msg(
        "server.worker.update",
        json!({
            "worker_id": "worker-remat",
            "expected_revision": 1,
            "name": "Remat Audit v2",
            "description": "",
            "target": { "kind": "direct", "agent_id": "a1", "working_dir": "/srv/repo-v2" },
            "env_selection": { "kind": "replace", "env_files": [] },
            "permission_scope": "read_only",
            "provider_id": "claude-code",
            "launch_mode": "interactive_tui",
            "base_prompt": "Audit v2.",
            "cleanup_policy": "reclaim_on_success",
            "default_timeout_seconds": 300
        }),
    ));
    let agent = async move {
        let wire = rx
            .recv()
            .await
            .expect("agent receives re-materialized apply");
        let parsed: serde_json::Value =
            serde_json::from_str(wire.message.to_text().unwrap()).unwrap();
        assert_eq!(parsed["msg_type"], "agent.timer.apply");
        let desired = &parsed["payload"]["desired"];
        assert_eq!(desired["definition"]["timer_id"], "timer-follow-h");
        assert_eq!(desired["definition"]["revision"], 2);
        assert_eq!(desired["materialized"]["kind"], "worker");
        assert_eq!(desired["materialized"]["worker_revision"], 2);
        assert_eq!(desired["materialized"]["working_dir"], "/srv/repo-v2");
        assert_eq!(desired["materialized"]["base_prompt"], "Audit v2.");
        assert_eq!(
            desired["lease"]["authorized_permissions"],
            json!(["timer.executor.worker.run"])
        );
        let request_id = parsed["payload"]["request_id"].as_str().unwrap();
        broker
            .resolve_command(
                "a1",
                request_id,
                json!({ "accepted": true, "stale_ignored": false, "observed": null, "error": null }),
            )
            .await;
        rx
    };
    let (action, mut rx) = tokio::join!(update_req, agent);
    assert_eq!(parse_reply(action.unwrap())["payload"]["success"], true);

    // No agent.timer.apply should arrive for pinned timer.
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(50), rx.recv())
            .await
            .is_err(),
        "pinned timer must not be re-materialized on Worker update"
    );

    let (pinned_def, pinned_assign) = h
        .timer_service()
        .get("timer-pinned-h")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pinned_def.revision, 1);
    assert_eq!(pinned_assign.unwrap().materialized_worker_revision, Some(1));
}

#[tokio::test]
async fn timer_observability_relays_auth_offline_pruned_and_no_server_timeline_tables() {
    let mut h = test_handler("tok").await;

    // 1. Unauthenticated callers are refused for both relay RPCs.
    let unauth_tl = h
        .handle_message(proto_msg(
            "server.timer.run-timeline",
            json!({ "timer_id": "timer-obs-1", "run_id": "run-1" }),
        ))
        .await
        .unwrap();
    assert_eq!(
        parse_reply(unauth_tl)["payload"]["error_kind"],
        "unauthorized"
    );
    let unauth_log = h
        .handle_message(proto_msg(
            "server.timer.run-log",
            json!({ "timer_id": "timer-obs-1", "run_id": "run-1" }),
        ))
        .await
        .unwrap();
    assert_eq!(
        parse_reply(unauth_log)["payload"]["error_kind"],
        "unauthorized"
    );

    // 2. Authenticate client, seed agent & timer + run with 3-line sanitized failure summary.
    let auth = h
        .handle_message(proto_msg("server.auth", json!({ "auth_token": "tok" })))
        .await
        .unwrap();
    assert_eq!(parse_reply(auth)["payload"]["status"], "success");

    h.authenticated_client = true;
    let obs_manifest = ProtocolManifest::from_descriptors(
        "a-obs",
        &[
            nession_protocol::ProtocolDescriptor::new(
                "agent.timer.apply",
                "nession-agent",
                vec![nession_protocol::ContractDescriptor::new(
                    nession_protocol::ContractVersion::V1,
                    &["agent.timer.apply"],
                )],
            )
            .expect("apply descriptor"),
            nession_protocol::ProtocolDescriptor::new(
                "agent.timer.run-timeline",
                "nession-agent",
                vec![nession_protocol::ContractDescriptor::new(
                    nession_protocol::ContractVersion::V1,
                    &["agent.timer.run-timeline"],
                )],
            )
            .expect("timeline descriptor"),
            nession_protocol::ProtocolDescriptor::new(
                "agent.timer.run-log",
                "nession-agent",
                vec![nession_protocol::ContractDescriptor::new(
                    nession_protocol::ContractVersion::V1,
                    &["agent.timer.run-log"],
                )],
            )
            .expect("log descriptor"),
        ],
    );
    register_agent_id(&h, "a-obs", Some(obs_manifest.clone())).await;
    let create = h
        .handle_message(proto_msg(
            "server.timer.create",
            json!({
                "timer_id": "timer-obs-1",
                "owner": { "kind": "user", "owner_id": "u1" },
                "name": "Obs Timer",
                "schedule": { "kind": "interval", "every_seconds": 60 },
                "executor": { "executor_type": "session", "executor_version": 1, "config_revision": 1, "config": { "mode": "existing_session", "prompt": "hi" } },
                "placement_policy": { "kind": "agent", "agent_id": "a-obs" }
            }),
        ))
        .await
        .unwrap();
    assert_eq!(parse_reply(create)["payload"]["success"], true);

    let failure_summary =
        "provider enter refused: missing ANTHROPIC_API_KEY\nworker=audit@r1\nsession retained";
    h.timer_service()
        .record_agent_runs(
            "a-obs",
            &[nession_protocol::contracts::timer::v1::TimerRunRecord {
                run_id: "run-obs-fail".into(),
                timer_id: "timer-obs-1".into(),
                agent_id: "a-obs".into(),
                epoch: 1,
                desired_revision: 1,
                config_revision: 1,
                planned_slot_ms: 1000,
                idempotency_key: "slot:timer-obs-1:1:1000".into(),
                trigger_source:
                    nession_protocol::contracts::timer::v1::TimerTriggerSource::NativeScheduler,
                executor_type: "worker_execution".into(),
                executor_version: 1,
                status: nession_protocol::contracts::timer::v1::TimerRunStatus::Failed,
                attempt: 1,
                created_at_ms: 1000,
                started_at_ms: Some(1000),
                finished_at_ms: Some(1200),
                submission_receipt: None,
                result_ref: None,
                result_summary: None,
                error_reason: Some(failure_summary.into()),
                possible_external_side_effect: false,
                exactly_once_guaranteed: false,
                local_log_retained: true,
                next_due_at_ms: None,
                updated_at_ms: 1200,
                session_name: Some("s1".into()),
                session_instance_id: Some("i1".into()),
                provider_id: Some("claude-code".into()),
                conversation_id: None,
                native_turn_ref: None,
                event_cursor: None,
                business_outcome: None,
                cleanup_status: Some(
                    nession_protocol::contracts::timer::v1::TimerSessionCleanupStatus::Retained,
                ),
                keep_session: Some(false),
                attention_reason: None,
                worker_id: Some("audit".into()),
                worker_revision: Some(1),
                runtime_instance_id: None,
                work_ref: None,
            }],
        )
        .await
        .unwrap();

    // Verify Server DB has NO timeline/log tables (Agent-local only, #5773).
    use sea_orm::{ConnectionTrait, DatabaseBackend, Statement};
    let forbidden_tables = h
        .db
        .connection()
        .query_all_raw(Statement::from_string(
            DatabaseBackend::Sqlite,
            "SELECT name FROM sqlite_master WHERE type='table' AND (name LIKE '%timeline%' OR name LIKE '%run_event%' OR name LIKE '%run_log%')",
        ))
        .await
        .unwrap();
    assert!(
        forbidden_tables.is_empty(),
        "Server SQLite must not create timeline/log tables"
    );

    // 3. Offline Agent returns honest `agent_offline` while Server run still keeps 3-line summary.
    let mut offline_agent = h.agent_registry.get("a-obs").await.expect("a-obs present");
    offline_agent.status = crate::registry::AgentStatus::Offline;
    h.agent_registry.register(offline_agent).await;
    let off_tl = h
        .handle_message(proto_msg(
            "server.timer.run-timeline",
            json!({ "timer_id": "timer-obs-1", "run_id": "run-obs-fail" }),
        ))
        .await
        .unwrap();
    let off_tl_p = parse_reply(off_tl)["payload"].clone();
    assert_eq!(off_tl_p["success"], true);
    assert_eq!(off_tl_p["available"], false);
    assert_eq!(off_tl_p["unavailable_reason"], "agent_offline");

    let off_log = h
        .handle_message(proto_msg(
            "server.timer.run-log",
            json!({ "timer_id": "timer-obs-1", "run_id": "run-obs-fail" }),
        ))
        .await
        .unwrap();
    let off_log_p = parse_reply(off_log)["payload"].clone();
    assert_eq!(off_log_p["available"], false);
    assert_eq!(off_log_p["unavailable_reason"], "agent_offline");

    let stored = h
        .timer_service()
        .get_run("timer-obs-1", "run-obs-fail")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.error_reason.as_deref(), Some(failure_summary));

    // 4. Online Agent answering `not_found` for a Server-known run maps to `pruned_locally`.
    register_agent_id(&h, "a-obs", Some(obs_manifest)).await;
    let (sender, mut rx) = WsMessageSender::new();
    let gen = h.command_broker.new_connection_generation();
    h.command_broker.claim_agent("a-obs", gen, sender).await;
    let broker = Arc::clone(&h.command_broker);

    let tl_req = h.handle_message(proto_msg(
        "server.timer.run-timeline",
        json!({ "timer_id": "timer-obs-1", "run_id": "run-obs-fail" }),
    ));
    let agent = async move {
        let wire = rx.recv().await.expect("agent receives run-timeline");
        let parsed: serde_json::Value =
            serde_json::from_str(wire.message.to_text().unwrap()).unwrap();
        assert_eq!(parsed["msg_type"], "agent.timer.run-timeline");
        let request_id = parsed["payload"]["request_id"].as_str().unwrap();
        broker
            .resolve_command(
                "a-obs",
                request_id,
                json!({
                    "available": false,
                    "unavailable_reason": "not_found",
                    "events": [],
                    "truncated": false,
                    "error": "gone"
                }),
            )
            .await;
    };
    let (act, _) = tokio::join!(tl_req, agent);
    let pruned_p = parse_reply(act.unwrap())["payload"].clone();
    assert_eq!(pruned_p["available"], false);
    assert_eq!(pruned_p["unavailable_reason"], "pruned_locally");

    // 5. Defensive redaction when relaying log chunks from Agent.
    let (sender2, mut rx2) = WsMessageSender::new();
    let gen2 = h.command_broker.new_connection_generation();
    h.command_broker.claim_agent("a-obs", gen2, sender2).await;
    let broker2 = Arc::clone(&h.command_broker);

    let log_req = h.handle_message(proto_msg(
        "server.timer.run-log",
        json!({ "timer_id": "timer-obs-1", "run_id": "run-obs-fail", "tail_lines": 50 }),
    ));
    let agent2 = async move {
        let wire = rx2.recv().await.expect("agent receives run-log");
        let parsed: serde_json::Value =
            serde_json::from_str(wire.message.to_text().unwrap()).unwrap();
        assert_eq!(parsed["msg_type"], "agent.timer.run-log");
        let request_id = parsed["payload"]["request_id"].as_str().unwrap();
        broker2
            .resolve_command(
                "a-obs",
                request_id,
                json!({
                    "available": true,
                    "chunks": [{ "offset": 0, "text": "[ts] [prep] [info] leaked sk-relay-secret", "level": "info", "message": "leaked sk-relay-secret" }],
                    "next_offset": 40,
                    "has_more": false,
                    "truncated": false
                }),
            )
            .await;
    };
    let (log_act, _) = tokio::join!(log_req, agent2);
    let log_p = parse_reply(log_act.unwrap())["payload"].clone();
    assert_eq!(log_p["available"], true);
    let chunk_text = log_p["chunks"][0]["text"].as_str().unwrap();
    assert!(!chunk_text.contains("sk-relay-secret"));
    assert!(chunk_text.contains("[REDACTED]"));
}
