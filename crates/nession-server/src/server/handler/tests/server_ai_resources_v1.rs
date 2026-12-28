//! Server incarnation & manifest routing tests for AI Resources (`#3251` SC-02).
use super::*;
use crate::registry::session::{SessionInfo, SessionStatus};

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
            "server.skills.list",
            json!({ "session_id": "agent-a:s1", "expected_instance_id": "inst-1" }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(s_unauth.get("ok").and_then(Value::as_bool), Some(false));
    assert_eq!(
        s_unauth.pointer("/error/kind").and_then(Value::as_str),
        Some("context_unavailable")
    );

    let m_unauth = reply_payload(
        h.handle_message(proto_msg(
            "server.mcp-config.list",
            json!({ "session_id": "agent-a:s1", "expected_instance_id": "inst-1" }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(m_unauth.get("ok").and_then(Value::as_bool), Some(false));
    assert_eq!(
        m_unauth.pointer("/error/kind").and_then(Value::as_str),
        Some("context_unavailable")
    );

    h.authenticated_client = true;

    // 2. Unknown session rejected as session_not_found
    let s_missing = reply_payload(
        h.handle_message(proto_msg(
            "server.skills.list",
            json!({ "session_id": "agent-a:missing", "expected_instance_id": "inst-1" }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(
        s_missing.pointer("/error/kind").and_then(Value::as_str),
        Some("session_not_found")
    );

    // 3. Incarnation mismatch rejected before any Agent call
    let empty_manifest = ProtocolManifest::from_descriptors("agent-a", &[]);
    register_agent_id(&h, "agent-a", Some(empty_manifest)).await;
    insert_session(&h, "agent-a", "s1", "inst-real").await;

    let s_stale = reply_payload(
        h.handle_message(proto_msg(
            "server.skills.list",
            json!({ "session_id": "agent-a:s1", "expected_instance_id": "inst-old" }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(
        s_stale.pointer("/error/kind").and_then(Value::as_str),
        Some("incarnation_mismatch")
    );
    let m_stale = reply_payload(
        h.handle_message(proto_msg(
            "server.mcp-config.list",
            json!({ "session_id": "agent-a:s1", "expected_instance_id": "inst-old" }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(
        m_stale.pointer("/error/kind").and_then(Value::as_str),
        Some("incarnation_mismatch")
    );

    // 4. Online agent missing unit in protocol_manifest -> adapter_unsupported
    let s_unsup = reply_payload(
        h.handle_message(proto_msg(
            "server.skills.list",
            json!({ "session_id": "agent-a:s1", "expected_instance_id": "inst-real" }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(
        s_unsup.pointer("/error/kind").and_then(Value::as_str),
        Some("adapter_unsupported")
    );
    let m_unsup = reply_payload(
        h.handle_message(proto_msg(
            "server.mcp-config.list",
            json!({ "session_id": "agent-a:s1", "expected_instance_id": "inst-real" }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(
        m_unsup.pointer("/error/kind").and_then(Value::as_str),
        Some("adapter_unsupported")
    );

    // 5. Missing/offline agent -> agent_offline (distinct from unsupported and empty)
    insert_session(&h, "agent-off", "s-off", "inst-off").await;
    let s_off = reply_payload(
        h.handle_message(proto_msg(
            "server.skills.list",
            json!({ "session_id": "agent-off:s-off", "expected_instance_id": "inst-off" }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(
        s_off.pointer("/error/kind").and_then(Value::as_str),
        Some("agent_offline")
    );
    let m_off = reply_payload(
        h.handle_message(proto_msg(
            "server.mcp-config.list",
            json!({ "session_id": "agent-off:s-off", "expected_instance_id": "inst-off" }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(
        m_off.pointer("/error/kind").and_then(Value::as_str),
        Some("agent_offline")
    );
}
