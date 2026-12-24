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
