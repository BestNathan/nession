//! Server incarnation, manifest routing, and leaf-handler tests for AI Resources (`#3251` SC-02).
use super::*;
use crate::registry::session::{SessionInfo, SessionStatus};
use nession_protocol::contracts::mcp_config::v1::*;
use nession_protocol::contracts::skills::v1::*;
use nession_protocol::{ContractDescriptor, ContractVersion, ProtocolDescriptor};

const ALL_SKILLS_WIRES: &[(&str, &str)] = &[
    (WIRE_SERVER_SKILLS_ADAPTERS, WIRE_AGENT_SKILLS_ADAPTERS),
    (WIRE_SERVER_SKILLS_LIST, WIRE_AGENT_SKILLS_LIST),
    (WIRE_SERVER_SKILLS_GET, WIRE_AGENT_SKILLS_GET),
    (WIRE_SERVER_SKILLS_INSTALL, WIRE_AGENT_SKILLS_INSTALL),
    (WIRE_SERVER_SKILLS_UPDATE, WIRE_AGENT_SKILLS_UPDATE),
    (WIRE_SERVER_SKILLS_REMOVE, WIRE_AGENT_SKILLS_REMOVE),
    (WIRE_SERVER_SKILLS_FILES_LIST, WIRE_AGENT_SKILLS_FILES_LIST),
    (WIRE_SERVER_SKILLS_FILE_READ, WIRE_AGENT_SKILLS_FILE_READ),
    (
        WIRE_SERVER_SKILLS_SHARE_PREVIEW,
        WIRE_AGENT_SKILLS_SHARE_PREVIEW,
    ),
    (
        WIRE_SERVER_SKILLS_SHARE_APPLY,
        WIRE_AGENT_SKILLS_SHARE_APPLY,
    ),
    (
        WIRE_SERVER_SKILLS_SHARE_REMOVE,
        WIRE_AGENT_SKILLS_SHARE_REMOVE,
    ),
    (
        WIRE_SERVER_SKILLS_SHARE_RESYNC,
        WIRE_AGENT_SKILLS_SHARE_RESYNC,
    ),
];

const ALL_MCP_WIRES: &[(&str, &str)] = &[
    (
        WIRE_SERVER_MCP_CONFIG_ADAPTERS,
        WIRE_AGENT_MCP_CONFIG_ADAPTERS,
    ),
    (WIRE_SERVER_MCP_CONFIG_LIST, WIRE_AGENT_MCP_CONFIG_LIST),
    (WIRE_SERVER_MCP_CONFIG_GET, WIRE_AGENT_MCP_CONFIG_GET),
    (WIRE_SERVER_MCP_CONFIG_CREATE, WIRE_AGENT_MCP_CONFIG_CREATE),
    (WIRE_SERVER_MCP_CONFIG_UPDATE, WIRE_AGENT_MCP_CONFIG_UPDATE),
    (WIRE_SERVER_MCP_CONFIG_REMOVE, WIRE_AGENT_MCP_CONFIG_REMOVE),
    (
        WIRE_SERVER_MCP_CONFIG_SHARE_PREVIEW,
        WIRE_AGENT_MCP_CONFIG_SHARE_PREVIEW,
    ),
    (
        WIRE_SERVER_MCP_CONFIG_SHARE_APPLY,
        WIRE_AGENT_MCP_CONFIG_SHARE_APPLY,
    ),
    (
        WIRE_SERVER_MCP_CONFIG_SHARE_REMOVE,
        WIRE_AGENT_MCP_CONFIG_SHARE_REMOVE,
    ),
    (
        WIRE_SERVER_MCP_CONFIG_SHARE_RESYNC,
        WIRE_AGENT_MCP_CONFIG_SHARE_RESYNC,
    ),
];

fn valid_payload(server_wire: &str, session_id: &str, instance_id: &str) -> Value {
    match server_wire {
        WIRE_SERVER_SKILLS_ADAPTERS
        | WIRE_SERVER_SKILLS_LIST
        | WIRE_SERVER_MCP_CONFIG_ADAPTERS
        | WIRE_SERVER_MCP_CONFIG_LIST => json!({
            "session_id": session_id,
            "expected_instance_id": instance_id
        }),
        WIRE_SERVER_SKILLS_GET | WIRE_SERVER_SKILLS_FILES_LIST => json!({
            "session_id": session_id,
            "expected_instance_id": instance_id,
            "skill_instance_id": "sk-1"
        }),
        WIRE_SERVER_SKILLS_FILE_READ => json!({
            "session_id": session_id,
            "expected_instance_id": instance_id,
            "skill_instance_id": "sk-1",
            "relative_path": "SKILL.md"
        }),
        WIRE_SERVER_SKILLS_INSTALL => json!({
            "session_id": session_id,
            "expected_instance_id": instance_id,
            "adapter": "global",
            "source": {
                "kind": "inline",
                "name": "s1",
                "description": "d",
                "skill_md": "# s1"
            }
        }),
        WIRE_SERVER_SKILLS_UPDATE => json!({
            "session_id": session_id,
            "expected_instance_id": instance_id,
            "skill_instance_id": "sk-1",
            "expected_revision": "r1",
            "skill_md": "# updated",
            "confirm_external": true
        }),
        WIRE_SERVER_SKILLS_REMOVE => json!({
            "session_id": session_id,
            "expected_instance_id": instance_id,
            "skill_instance_id": "sk-1",
            "expected_revision": "r1",
            "confirm_external": true
        }),
        WIRE_SERVER_SKILLS_SHARE_PREVIEW => json!({
            "session_id": session_id,
            "expected_instance_id": instance_id,
            "source_instance_id": "sk-1",
            "target_adapter": "agy",
            "requested_mode": "auto"
        }),
        WIRE_SERVER_SKILLS_SHARE_APPLY => json!({
            "session_id": session_id,
            "expected_instance_id": instance_id,
            "preview_token": "pt-1",
            "idempotency_key": "ik-1"
        }),
        WIRE_SERVER_SKILLS_SHARE_REMOVE | WIRE_SERVER_SKILLS_SHARE_RESYNC => json!({
            "session_id": session_id,
            "expected_instance_id": instance_id,
            "skill_instance_id": "sk-1",
            "expected_revision": "r1"
        }),
        WIRE_SERVER_MCP_CONFIG_GET => json!({
            "session_id": session_id,
            "expected_instance_id": instance_id,
            "config_instance_id": "mc-1"
        }),
        WIRE_SERVER_MCP_CONFIG_CREATE => json!({
            "session_id": session_id,
            "expected_instance_id": instance_id,
            "adapter": "global",
            "definition": {
                "name": "docs",
                "transport": "http",
                "url": "https://docs.example.invalid/mcp",
                "args": [],
                "env_mutations": [],
                "header_mutations": []
            }
        }),
        WIRE_SERVER_MCP_CONFIG_UPDATE => json!({
            "session_id": session_id,
            "expected_instance_id": instance_id,
            "config_instance_id": "mc-1",
            "expected_revision": "r1",
            "definition": {
                "name": "docs",
                "transport": "http",
                "url": "https://docs.example.invalid/mcp",
                "args": [],
                "env_mutations": [],
                "header_mutations": []
            },
            "confirm_external": true
        }),
        WIRE_SERVER_MCP_CONFIG_REMOVE => json!({
            "session_id": session_id,
            "expected_instance_id": instance_id,
            "config_instance_id": "mc-1",
            "expected_revision": "r1",
            "confirm_external": true
        }),
        WIRE_SERVER_MCP_CONFIG_SHARE_PREVIEW => json!({
            "session_id": session_id,
            "expected_instance_id": instance_id,
            "source_instance_id": "mc-1",
            "target_adapter": "codex"
        }),
        WIRE_SERVER_MCP_CONFIG_SHARE_APPLY => json!({
            "session_id": session_id,
            "expected_instance_id": instance_id,
            "preview_token": "pt-1",
            "idempotency_key": "ik-1",
            "explicit_credentials": []
        }),
        WIRE_SERVER_MCP_CONFIG_SHARE_REMOVE | WIRE_SERVER_MCP_CONFIG_SHARE_RESYNC => json!({
            "session_id": session_id,
            "expected_instance_id": instance_id,
            "config_instance_id": "mc-1",
            "expected_revision": "r1"
        }),
        other => panic!("unexpected wire: {other}"),
    }
}

fn ai_frame(msg_type: &str, payload: Value) -> WsFrame {
    WsFrame::Text(
        json!({
            "msg_type": msg_type,
            "id": "test-1",
            "timestamp": 0,
            "payload": payload,
        })
        .to_string(),
    )
}

fn reply_payload(action: HandlerAction) -> Value {
    match action {
        HandlerAction::Reply(Some(WsFrame::Text(text))) => serde_json::from_str::<Value>(&text)
            .expect("json reply")
            .get("payload")
            .cloned()
            .expect("payload"),
        _ => panic!("expected text reply"),
    }
}

fn manifest_with_all_ai_units() -> ProtocolManifest {
    let mut descs = Vec::new();
    for &(_, agent_wire) in ALL_SKILLS_WIRES.iter().chain(ALL_MCP_WIRES.iter()) {
        descs.push(
            ProtocolDescriptor::new(
                agent_wire,
                "nession-agent",
                vec![ContractDescriptor::new(ContractVersion::V1, &[agent_wire])],
            )
            .expect("descriptor"),
        );
    }
    ProtocolManifest::from_descriptors("agent-a", &descs)
}

async fn insert_session(
    h: &ConnectionHandler,
    agent_id: &str,
    session_name: &str,
    instance_id: &str,
) {
    let now = chrono::Utc::now();
    h.session_registry
        .insert_session_if_absent(SessionInfo {
            session_id: format!("{agent_id}:{session_name}"),
            agent_id: agent_id.to_string(),
            session_name: session_name.to_string(),
            status: SessionStatus::Detached,
            window_count: 1,
            attached_clients: 0,
            foreground_command: None,
            working_dir: None,
            instance_id: Some(instance_id.to_string()),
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
}

#[tokio::test]
async fn server_ai_resources_v1_enforces_auth_incarnation_online_and_manifest() {
    let mut h = test_handler("tok").await;

    // 1. Unauthenticated client rejected for both domains
    let s_unauth = reply_payload(
        h.handle_message(proto_msg(
            WIRE_SERVER_SKILLS_LIST,
            json!({ "session_id": "agent-a:s1", "expected_instance_id": "inst-1" }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(
        s_unauth.pointer("/error/kind").and_then(Value::as_str),
        Some("context_unavailable")
    );
    let m_unauth = reply_payload(
        h.handle_message(proto_msg(
            WIRE_SERVER_MCP_CONFIG_LIST,
            json!({ "session_id": "agent-a:s1", "expected_instance_id": "inst-1" }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(
        m_unauth.pointer("/error/kind").and_then(Value::as_str),
        Some("context_unavailable")
    );

    h.authenticated_client = true;
    let empty_manifest = ProtocolManifest::from_descriptors("agent-a", &[]);
    register_agent_id(&h, "agent-a", Some(empty_manifest)).await;
    insert_session(&h, "agent-a", "s1", "inst-real").await;
    insert_session(&h, "agent-off", "s-off", "inst-off").await;

    // Exercise invalid JSON + every authorization refusal branch on all 22 leaf handlers
    for &(server_wire, _) in ALL_SKILLS_WIRES.iter().chain(ALL_MCP_WIRES.iter()) {
        let bad = reply_payload(
            h.handle_message(ai_frame(server_wire, json!({ "unexpected": 1 })))
                .await
                .unwrap(),
        );
        assert_eq!(
            bad.pointer("/error/kind").and_then(Value::as_str),
            Some("invalid_request"),
            "{server_wire} invalid payload"
        );

        let missing = reply_payload(
            h.handle_message(ai_frame(
                server_wire,
                valid_payload(server_wire, "agent-a:missing", "inst-1"),
            ))
            .await
            .unwrap(),
        );
        assert_eq!(
            missing.pointer("/error/kind").and_then(Value::as_str),
            Some("session_not_found"),
            "{server_wire} missing session"
        );

        let stale = reply_payload(
            h.handle_message(ai_frame(
                server_wire,
                valid_payload(server_wire, "agent-a:s1", "inst-old"),
            ))
            .await
            .unwrap(),
        );
        assert_eq!(
            stale.pointer("/error/kind").and_then(Value::as_str),
            Some("incarnation_mismatch"),
            "{server_wire} stale incarnation"
        );

        let unsup = reply_payload(
            h.handle_message(ai_frame(
                server_wire,
                valid_payload(server_wire, "agent-a:s1", "inst-real"),
            ))
            .await
            .unwrap(),
        );
        assert_eq!(
            unsup.pointer("/error/kind").and_then(Value::as_str),
            Some("adapter_unsupported"),
            "{server_wire} missing manifest"
        );

        let off = reply_payload(
            h.handle_message(ai_frame(
                server_wire,
                valid_payload(server_wire, "agent-off:s-off", "inst-off"),
            ))
            .await
            .unwrap(),
        );
        assert_eq!(
            off.pointer("/error/kind").and_then(Value::as_str),
            Some("agent_offline"),
            "{server_wire} offline agent"
        );
    }
}

#[tokio::test]
async fn server_ai_resources_v1_forwards_and_maps_channel_errors_for_all_22_handlers() {
    let mut h = test_handler("tok").await;
    h.authenticated_client = true;
    register_agent_id(&h, "agent-a", Some(manifest_with_all_ai_units())).await;
    insert_session(&h, "agent-a", "s1", "inst-real").await;

    let (sender, mut rx) = crate::server::outbound::WsMessageSender::new();
    let gen = h.command_broker.new_connection_generation();
    let broker = Arc::clone(&h.command_broker);
    broker.claim_agent("agent-a", gen, sender).await;

    // Success relay path across all 22 leaf handlers
    for &(server_wire, agent_wire) in ALL_SKILLS_WIRES.iter().chain(ALL_MCP_WIRES.iter()) {
        let payload = valid_payload(server_wire, "agent-a:s1", "inst-real");
        let mut task = std::pin::pin!(h.handle_message(ai_frame(server_wire, payload)));
        let queued = tokio::select! {
            _ = &mut task => panic!("handler returned before agent reply for {server_wire}"),
            msg = rx.recv() => msg.expect("relayed frame"),
        };
        let WsFrame::Text(raw) = queued.message else {
            panic!("expected text frame for {server_wire}");
        };
        let parsed: Value = serde_json::from_str(&raw).expect("relayed json");
        assert_eq!(parsed["msg_type"].as_str(), Some(agent_wire));
        let req_id = parsed["payload"]["request_id"]
            .as_str()
            .expect("request_id");
        assert!(
            broker
                .resolve_command(
                    "agent-a",
                    req_id,
                    json!({ "ok": true, "session_id": "agent-a:s1", "instance_id": "inst-real" })
                )
                .await
        );
        let reply = reply_payload(task.await.unwrap());
        assert_eq!(reply.get("ok").and_then(Value::as_bool), Some(true));
    }

    // Evicted agent channel triggers error -> timeout mapping on all 22 leaf handlers
    broker.evict_agent("agent-a").await;
    for &(server_wire, _) in ALL_SKILLS_WIRES.iter().chain(ALL_MCP_WIRES.iter()) {
        let payload = valid_payload(server_wire, "agent-a:s1", "inst-real");
        let reply = reply_payload(
            h.handle_message(ai_frame(server_wire, payload))
                .await
                .unwrap(),
        );
        assert_eq!(reply.get("ok").and_then(Value::as_bool), Some(false));
        assert_eq!(
            reply.pointer("/error/kind").and_then(Value::as_str),
            Some("timeout"),
            "{server_wire} evicted channel"
        );
    }
}
