//! Tests for the Agent-owned managed Workspace units (#3407).

use super::*;
use crate::registry::session::{SessionInfo, SessionStatus};
use crate::server::outbound::WsMessageSender;

async fn register_session(h: &ConnectionHandler, session_id: &str) {
    let (agent_id, session_name) = session_id.split_once(':').expect("agent:name");
    let now = chrono::Utc::now();
    h.session_registry
        .insert_session_if_absent(SessionInfo {
            session_id: session_id.to_string(),
            agent_id: agent_id.to_string(),
            session_name: session_name.to_string(),
            status: SessionStatus::Detached,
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
            created_at: now,
            last_activity: now,
            parent: None,
        })
        .await;
}

async fn answer_agent_frame(
    rx: &mut crate::server::outbound::OutboundReceiver,
    broker: &Arc<crate::server::command_broker::CommandBroker>,
    expected_wire: &str,
    response: serde_json::Value,
) -> serde_json::Value {
    let text = rx
        .recv()
        .await
        .expect("Agent receives the capability command")
        .message
        .to_text()
        .unwrap()
        .to_string();
    let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(parsed["msg_type"], expected_wire);
    let request_id = parsed["payload"]["request_id"].as_str().unwrap();
    broker.resolve_command("a1", request_id, response).await;
    parsed
}

async fn claim_agent(
    h: &ConnectionHandler,
) -> (
    Arc<crate::server::command_broker::CommandBroker>,
    crate::server::outbound::OutboundReceiver,
) {
    let (sender, rx) = WsMessageSender::new();
    let generation = h.command_broker.new_connection_generation();
    h.command_broker.claim_agent("a1", generation, sender).await;
    (Arc::clone(&h.command_broker), rx)
}

fn descriptor() -> serde_json::Value {
    json!({
        "workspace_id": "ws_123e4567-e89b-42d3-a456-426614174000",
        "name": "fix-terminal",
        "namespace": "default",
        "kind": "managed",
        "status": "available",
        "auto_created": true,
        "created_at": 1,
        "last_used_at": 2,
    })
}

#[tokio::test]
async fn workspace_units_refuse_an_unauthenticated_client() {
    let mut h = test_handler("").await;
    let list = parse_reply(
        h.handle_message(proto_msg(
            "server.workspace.list",
            json!({ "session_id": "a1:s1" }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(list["payload"]["success"], false);
    assert_eq!(list["payload"]["error"], "Not authenticated");

    let create = parse_reply(
        h.handle_message(proto_msg(
            "server.workspace.create",
            json!({ "session_id": "a1:s1", "name": "fix-terminal" }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(create["payload"]["success"], false);
    assert_eq!(create["payload"]["error"], "Not authenticated");

    let delete = parse_reply(
        h.handle_message(proto_msg(
            "server.workspace.delete",
            json!({
                "session_id": "a1:s1",
                "workspace_id": "ws_123e4567-e89b-42d3-a456-426614174000",
            }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(delete["payload"]["success"], false);
    assert_eq!(delete["payload"]["error"], "Not authenticated");
}

#[tokio::test]
async fn workspace_list_relays_the_agent_inventory() {
    let mut h = handler_with_online_agent().await;
    register_session(&h, "a1:s1").await;
    let (broker, mut rx) = claim_agent(&h).await;

    let handled = h.handle_message(proto_msg(
        "server.workspace.list",
        json!({ "session_id": "a1:s1", "namespace": "project:project-1" }),
    ));
    let agent = async move {
        answer_agent_frame(
            &mut rx,
            &broker,
            "agent.workspace.list",
            json!({
                "success": true,
                "workspaces": [descriptor()],
            }),
        )
        .await
    };
    let (action, sent) = tokio::join!(handled, agent);
    let reply = parse_reply(action.unwrap());
    assert_eq!(sent["payload"]["namespace"], "project:project-1");
    assert_eq!(reply["payload"]["success"], true);
    assert_eq!(
        reply["payload"]["workspaces"][0]["workspace_id"],
        "ws_123e4567-e89b-42d3-a456-426614174000"
    );
    assert_eq!(reply["payload"]["workspaces"][0]["status"], "available");
}

#[tokio::test]
async fn workspace_list_names_the_sessions_project_location_as_unobserved() {
    let mut h = handler_with_online_agent().await;
    register_session(&h, "a1:s1").await;
    h.db.insert_project(&crate::db::ProjectRow {
        project_id: "project-1".to_string(),
        revision: 1,
        name: "Fixtures".to_string(),
        description: None,
        source: None,
        locations: vec![
            nession_protocol::contracts::project::v1::ProjectLocation::from_legacy(
                "project-1",
                "a1",
                "/srv/nession",
                true,
                10,
                20,
            ),
        ],
        session_defaults: None,
        image_digest: None,
        created_at: 10,
        updated_at: 20,
    })
    .await
    .unwrap();
    h.db.upsert_session_project_binding(&crate::db::SessionProjectBindingRow {
        session_id: "a1:s1".to_string(),
        agent_id: "a1".to_string(),
        project_id: "project-1".to_string(),
        incarnation_id: String::new(),
        agent_created_at: 0,
        revision: 1,
        updated_at: 1,
        location_id: None,
        checkout_mode: None,
        effective_working_dir: None,
        worktree: None,
    })
    .await
    .unwrap();
    let (broker, mut rx) = claim_agent(&h).await;

    let handled = h.handle_message(proto_msg(
        "server.workspace.list",
        json!({ "session_id": "a1:s1" }),
    ));
    let agent = async move {
        answer_agent_frame(
            &mut rx,
            &broker,
            "agent.workspace.list",
            json!({ "success": true, "workspaces": [descriptor()] }),
        )
        .await
    };
    let (action, _sent) = tokio::join!(handled, agent);
    let reply = parse_reply(action.unwrap());
    assert_eq!(reply["payload"]["success"], true);
    let workspaces = reply["payload"]["workspaces"].as_array().unwrap();
    assert_eq!(workspaces.len(), 2);
    let location = workspaces
        .iter()
        .find(|workspace| workspace["kind"] == "project_location")
        .expect("the Project Existing Location is named");
    let loc_id = location["workspace_id"].as_str().unwrap();
    assert!(
        nession_protocol::contracts::project::v1::is_valid_location_id(loc_id),
        "expected loc-<uuid>, got {loc_id}"
    );
    assert!(!loc_id.starts_with("project_location:"));
    assert_eq!(location["status"], "unobserved");
    assert_eq!(location["path"], "/srv/nession");
    assert_eq!(location["namespace"], "project:project-1");
    assert_eq!(location["name"], "nession");
    assert_eq!(location["updated_at"], 20);
    assert!(location.get("lower_digests").is_none());
    assert!(location.get("consumers").is_none());
}

#[tokio::test]
async fn workspace_list_refuses_an_invalid_descriptor() {
    let mut h = handler_with_online_agent().await;
    register_session(&h, "a1:s1").await;
    let (broker, mut rx) = claim_agent(&h).await;
    let mut leaked = descriptor();
    leaked["path"] = json!("/var/lib/nession/workspaces/secret");

    let handled = h.handle_message(proto_msg(
        "server.workspace.list",
        json!({ "session_id": "a1:s1" }),
    ));
    let agent = async move {
        answer_agent_frame(
            &mut rx,
            &broker,
            "agent.workspace.list",
            json!({ "success": true, "workspaces": [leaked] }),
        )
        .await
    };
    let (action, _sent) = tokio::join!(handled, agent);
    let reply = parse_reply(action.unwrap());
    assert_eq!(reply["payload"]["success"], false);
    assert_eq!(
        reply["payload"]["error"],
        "Agent returned an invalid Workspace descriptor"
    );
}

#[tokio::test]
async fn workspace_create_relays_get_or_create() {
    let mut h = handler_with_online_agent().await;
    register_session(&h, "a1:s1").await;
    let (broker, mut rx) = claim_agent(&h).await;

    let handled = h.handle_message(proto_msg(
        "server.workspace.create",
        json!({ "session_id": "a1:s1", "name": "fix-terminal", "auto_created": true }),
    ));
    let agent = async move {
        answer_agent_frame(
            &mut rx,
            &broker,
            "agent.workspace.create",
            json!({ "success": true, "workspace": descriptor() }),
        )
        .await
    };
    let (action, sent) = tokio::join!(handled, agent);
    let reply = parse_reply(action.unwrap());
    assert_eq!(sent["payload"]["name"], "fix-terminal");
    assert_eq!(sent["payload"]["auto_created"], true);
    assert_eq!(reply["payload"]["success"], true);
    assert_eq!(reply["payload"]["workspace"]["name"], "fix-terminal");
}

#[tokio::test]
async fn workspace_delete_refuses_an_invalid_id_before_routing() {
    let mut h = handler_with_online_agent().await;
    register_session(&h, "a1:s1").await;
    let reply = parse_reply(
        h.handle_message(proto_msg(
            "server.workspace.delete",
            json!({ "session_id": "a1:s1", "workspace_id": "ws_not-a-uuid" }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(reply["payload"]["success"], false);
    assert!(reply["payload"]["error"]
        .as_str()
        .unwrap_or_default()
        .contains("valid managed Workspace identity"));
}

#[tokio::test]
async fn workspace_delete_relays_the_agent_refusal() {
    let mut h = handler_with_online_agent().await;
    register_session(&h, "a1:s1").await;
    let (broker, mut rx) = claim_agent(&h).await;

    let handled = h.handle_message(proto_msg(
        "server.workspace.delete",
        json!({
            "session_id": "a1:s1",
            "workspace_id": "ws_123e4567-e89b-42d3-a456-426614174000",
        }),
    ));
    let agent = async move {
        answer_agent_frame(
            &mut rx,
            &broker,
            "agent.workspace.delete",
            json!({ "success": false, "error": "workspace is in use" }),
        )
        .await
    };
    let (action, sent) = tokio::join!(handled, agent);
    let reply = parse_reply(action.unwrap());
    assert_eq!(
        sent["payload"]["workspace_id"],
        "ws_123e4567-e89b-42d3-a456-426614174000"
    );
    assert_eq!(reply["payload"]["success"], false);
    assert_eq!(reply["payload"]["error"], "workspace is in use");
}

#[tokio::test]
async fn workspace_list_refuses_an_invalid_namespace() {
    let mut h = handler_with_online_agent().await;
    register_session(&h, "a1:s1").await;
    let reply = parse_reply(
        h.handle_message(proto_msg(
            "server.workspace.list",
            json!({ "session_id": "a1:s1", "namespace": "bad namespace" }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(reply["payload"]["success"], false);
    assert!(reply["payload"]["error"]
        .as_str()
        .unwrap_or_default()
        .contains("forbidden character"));
}
