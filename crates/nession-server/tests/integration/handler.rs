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
use std::sync::Arc;

async fn make_handler() -> anyhow::Result<ConnectionHandler> {
    let db = Arc::new(Database::new(":memory:").await?);
    let agent_registry = Arc::new(AgentRegistry::new(30, Arc::clone(&db))); // 30 second heartbeat timeout
    let session_registry = Arc::new(SessionRegistry::new(Arc::clone(&db)));
    let command_broker = Arc::new(CommandBroker::new());
    let client_registry = Arc::new(ClientRegistry::new());
    let web_client_registry = Arc::new(WebClientRegistry::new());
    let env_service = EnvService::new(Arc::clone(&db));
    let image_manager = Arc::new(nession_server::image::ImageManager::unavailable(
        Arc::clone(&db),
        std::env::temp_dir().join(format!("nession-image-test-{}", uuid::Uuid::new_v4())),
    )?);
    Ok(ConnectionHandler::new(
        ConnectionHandlerDeps {
            agent_registry,
            session_registry,
            command_broker,
            client_registry,
            web_client_registry,
            env_service,
            image_manager,
            agy_accounts: Arc::new(nession_server::agy_accounts::AgyAccountService::new(
                Arc::clone(&db),
                Arc::new(
                    nession_server::agy_accounts::AgyMasterKey::from_bytes_for_test([0x42; 32]),
                ),
            )),
            db,
            extension_tools: None,
            sandbox_policies: Arc::new(
                nession_server::sandbox_policy::SandboxPolicyCatalog::empty(),
            ),
        },
        ConnectionHandlerConfig {
            server_auth: nession_protocol::TokenVerifier::new("test_token"),
            heartbeat_interval_secs: 30,
            terminal_cols: nession_common::config::DEFAULT_TERMINAL_COLS,
            terminal_web_font_size: nession_common::config::DEFAULT_TERMINAL_WEB_FONT_SIZE,
            mcp_enabled: false,
            mcp_path: "/mcp".to_string(),
        },
    ))
}

fn make_text_message(msg_type: &str, payload: serde_json::Value) -> WsFrame {
    let msg = serde_json::json!({
        "msg_type": msg_type,
        "id": "test-123",
        "timestamp": 1234567890,
        "payload": payload
    });
    WsFrame::Text(msg.to_string())
}

#[tokio::test]
async fn test_agent_command_response_without_registration() {
    let mut handler = make_handler().await.unwrap();

    // Send command response without registering first
    let msg = make_text_message(
        "server.agent.command-response",
        serde_json::json!({
            "request_id": "req-123",
            "command": "session.create",
            "success": true
        }),
    );

    let result = handler.handle_message(msg).await.unwrap();
    match result {
        HandlerAction::Reply(None) => {} // Expected - no response sent
        _ => panic!("Expected HandlerAction::Reply(None)"),
    }
}

#[tokio::test]
async fn test_agent_command_response_missing_request_id() {
    let mut handler = make_handler().await.unwrap();

    // First register as an agent
    let register_msg = make_text_message(
        "server.agent.register",
        serde_json::json!({
            "agent_id": "test-agent",
            "hostname": "test-host",
            "ip_address": "127.0.0.1",
            "port": 8080,
            "auth_token": "test_token",
            "protocol_manifest": {"provider": "test-agent", "protocols": {"git.status": {"versions": [1], "wire": ["git.status"]}}},
            "metadata": {
                "tmux_version": "3.3a",
                "os_version": "linux",
                "nession_version": "0.1.0"
            }
        }),
    );
    let _ = handler.handle_message(register_msg).await.unwrap();

    // Send command response without request_id
    let msg = make_text_message(
        "server.agent.command-response",
        serde_json::json!({
            "command": "session.create",
            "success": true
        }),
    );

    let result = handler.handle_message(msg).await.unwrap();
    match result {
        HandlerAction::Reply(None) => {} // Expected - no response sent
        _ => panic!("Expected HandlerAction::Reply(None)"),
    }
}

#[tokio::test]
async fn test_agent_command_response_with_valid_request() {
    let mut handler = make_handler().await.unwrap();

    // First register as an agent
    let register_msg = make_text_message(
        "server.agent.register",
        serde_json::json!({
            "agent_id": "test-agent",
            "hostname": "test-host",
            "ip_address": "127.0.0.1",
            "port": 8080,
            "auth_token": "test_token",
            "protocol_manifest": {"provider": "test-agent", "protocols": {"git.status": {"versions": [1], "wire": ["git.status"]}}},
            "metadata": {
                "tmux_version": "3.3a",
                "os_version": "linux",
                "nession_version": "0.1.0"
            }
        }),
    );
    let _ = handler.handle_message(register_msg).await.unwrap();

    // Send valid command response
    let msg = make_text_message(
        "server.agent.command-response",
        serde_json::json!({
            "request_id": "req-123",
            "command": "session.create",
            "success": true,
            "session_id": "test-agent:session1"
        }),
    );

    let result = handler.handle_message(msg).await.unwrap();
    match result {
        HandlerAction::Reply(None) => {} // Expected - no response sent
        _ => panic!("Expected HandlerAction::Reply(None)"),
    }
}

#[tokio::test]
async fn test_unknown_message_type() {
    let mut handler = make_handler().await.unwrap();

    let msg = make_text_message("unknown.message.type", serde_json::json!({}));

    let result = handler.handle_message(msg).await.unwrap();
    match result {
        HandlerAction::Reply(None) => {} // Expected - unknown types are ignored
        _ => panic!("Expected HandlerAction::Reply(None)"),
    }
}

#[tokio::test]
async fn test_agent_session_update_unknown_status() {
    let mut handler = make_handler().await.unwrap();

    // First register as an agent
    let register_msg = make_text_message(
        "server.agent.register",
        serde_json::json!({
            "agent_id": "test-agent",
            "hostname": "test-host",
            "ip_address": "127.0.0.1",
            "port": 8080,
            "auth_token": "test_token",
            "protocol_manifest": {"provider": "test-agent", "protocols": {"git.status": {"versions": [1], "wire": ["git.status"]}}},
            "metadata": {
                "tmux_version": "3.3a",
                "os_version": "linux",
                "nession_version": "0.1.0"
            }
        }),
    );
    let _ = handler.handle_message(register_msg).await.unwrap();

    // Send session update with unknown status
    let msg = make_text_message(
        "server.agent.session-update",
        serde_json::json!({
            "agent_id": "test-agent",
            "session_name": "session1",
            "status": "invalid_status",
            "window_count": 1,
            "attached_clients": 0
        }),
    );

    let result = handler.handle_message(msg).await.unwrap();
    match result {
        HandlerAction::Reply(None) => {} // Expected - session ignored but no error
        _ => panic!("Expected HandlerAction::Reply(None)"),
    }
}

#[tokio::test]
async fn test_client_session_attach_agent_offline() {
    let mut handler = make_handler().await.unwrap();

    // Authenticate as client
    let auth_msg = make_text_message(
        "server.auth",
        serde_json::json!({
            "auth_token": "test_token"
        }),
    );
    let _ = handler.handle_message(auth_msg).await.unwrap();

    // Try to attach to a session on an offline agent
    let msg = make_text_message(
        "server.session.attach",
        serde_json::json!({
            "session_id": "offline-agent:session1",
            "mode": "p2p"
        }),
    );

    let result = handler.handle_message(msg).await.unwrap();
    match result {
        HandlerAction::Reply(Some(reply)) => {
            let reply_str = reply.to_text().expect("the reply is a text frame");
            assert!(reply_str.contains("not found") || reply_str.contains("offline"));
        }
        _ => panic!("Expected error response"),
    }
}
#[tokio::test]
async fn test_client_session_create_agent_offline() {
    let mut handler = make_handler().await.unwrap();

    // Authenticate as client
    let auth_msg = make_text_message(
        "server.auth",
        serde_json::json!({
            "auth_token": "test_token"
        }),
    );
    let _ = handler.handle_message(auth_msg).await.unwrap();

    // Try to create a session on an offline agent
    let msg = make_text_message(
        "server.session.create",
        serde_json::json!({
            "agent_id": "offline-agent",
            "name": "new-session"
        }),
    );

    let result = handler.handle_message(msg).await.unwrap();
    match result {
        HandlerAction::Reply(Some(reply)) => {
            let reply_str = reply.to_text().expect("the reply is a text frame");
            assert!(reply_str.contains("not found") || reply_str.contains("offline"));
        }
        _ => panic!("Expected error response"),
    }
}
#[tokio::test]
async fn test_client_session_kill_agent_offline() {
    let mut handler = make_handler().await.unwrap();

    // Authenticate as client
    let auth_msg = make_text_message(
        "server.auth",
        serde_json::json!({
            "auth_token": "test_token"
        }),
    );
    let _ = handler.handle_message(auth_msg).await.unwrap();

    // Try to kill a session on an offline agent
    let msg = make_text_message(
        "server.session.kill",
        serde_json::json!({
            "session_id": "offline-agent:session1"
        }),
    );

    let result = handler.handle_message(msg).await.unwrap();
    match result {
        HandlerAction::Reply(Some(reply)) => {
            let reply_str = reply.to_text().expect("the reply is a text frame");
            assert!(reply_str.contains("not found") || reply_str.contains("offline"));
        }
        _ => panic!("Expected error response"),
    }
}

#[tokio::test]
async fn test_agent_image_mount_handlers_auth_validation_and_offline_agent() {
    let mut handler = make_handler().await.unwrap();
    let digest = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    // 1. Unauthenticated requests are refused across all 4 Agent mount pool units.
    for (msg_type, payload) in [
        (
            "server.agent.image.mount",
            serde_json::json!({
                "agent_id": "a1",
                "request_id": "req-1",
                "image_digest": digest,
                "alias": "demo"
            }),
        ),
        (
            "server.agent.image.unmount",
            serde_json::json!({
                "agent_id": "a1",
                "binding_id": "b-1"
            }),
        ),
        (
            "server.agent.image.mounts",
            serde_json::json!({ "agent_id": "a1" }),
        ),
        (
            "server.agent.image.operation",
            serde_json::json!({ "agent_id": "a1", "operation_id": "op-1" }),
        ),
    ] {
        let reply = match handler
            .handle_message(make_text_message(msg_type, payload))
            .await
            .unwrap()
        {
            HandlerAction::Reply(Some(frame)) => frame.to_text().unwrap().to_string(),
            _ => panic!("{msg_type}: expected Reply(Some)"),
        };
        assert!(
            reply.contains("Not authenticated"),
            "{msg_type} unauthenticated reply: {reply}"
        );
    }

    // 2. Authenticate as client.
    let auth_msg = make_text_message(
        "server.auth",
        serde_json::json!({ "auth_token": "test_token" }),
    );
    let _ = handler.handle_message(auth_msg).await.unwrap();

    // 3. Malformed payloads and invalid fields are refused cleanly.
    for (msg_type, payload) in [
        ("server.agent.image.mount", serde_json::json!({})),
        (
            "server.agent.image.mount",
            serde_json::json!({
                "agent_id": " ",
                "request_id": "req-1",
                "image_digest": digest,
                "alias": "demo"
            }),
        ),
        (
            "server.agent.image.mount",
            serde_json::json!({
                "agent_id": "a1",
                "request_id": "req-1",
                "image_digest": "not-a-digest",
                "alias": "demo"
            }),
        ),
        ("server.agent.image.unmount", serde_json::json!({})),
        (
            "server.agent.image.unmount",
            serde_json::json!({ "agent_id": " ", "binding_id": "b-1" }),
        ),
        ("server.agent.image.mounts", serde_json::json!({})),
        (
            "server.agent.image.mounts",
            serde_json::json!({ "agent_id": " " }),
        ),
        ("server.agent.image.operation", serde_json::json!({})),
        (
            "server.agent.image.operation",
            serde_json::json!({ "agent_id": "a1", "operation_id": " " }),
        ),
    ] {
        let reply = match handler
            .handle_message(make_text_message(msg_type, payload))
            .await
            .unwrap()
        {
            HandlerAction::Reply(Some(frame)) => frame.to_text().unwrap().to_string(),
            _ => panic!("{msg_type}: expected Reply(Some)"),
        };
        assert!(
            reply.contains("\"success\":false"),
            "{msg_type} validation reply: {reply}"
        );
    }

    // 4. Offline/unknown Agent is refused with unavailable error across all 4 handlers.
    for (msg_type, payload) in [
        (
            "server.agent.image.mount",
            serde_json::json!({
                "agent_id": "offline-agent",
                "request_id": "req-1",
                "image_digest": digest,
                "alias": "demo"
            }),
        ),
        (
            "server.agent.image.unmount",
            serde_json::json!({
                "agent_id": "offline-agent",
                "binding_id": "b-1"
            }),
        ),
        (
            "server.agent.image.mounts",
            serde_json::json!({ "agent_id": "offline-agent" }),
        ),
        (
            "server.agent.image.operation",
            serde_json::json!({
                "agent_id": "offline-agent",
                "operation_id": "op-1"
            }),
        ),
    ] {
        let reply = match handler
            .handle_message(make_text_message(msg_type, payload))
            .await
            .unwrap()
        {
            HandlerAction::Reply(Some(frame)) => frame.to_text().unwrap().to_string(),
            _ => panic!("{msg_type}: expected Reply(Some)"),
        };
        assert!(
            reply.contains("offline") || reply.contains("unknown"),
            "{msg_type} offline reply: {reply}"
        );
    }
}

#[tokio::test]
async fn test_agent_image_mount_handlers_registered_agent_paths() {
    let mut handler = make_handler().await.unwrap();
    let digest = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    // Register an agent in the registry, then authenticate as client.
    let register_msg = make_text_message(
        "server.agent.register",
        serde_json::json!({
            "agent_id": "reg-agent",
            "hostname": "test-host",
            "ip_address": "127.0.0.1",
            "port": 8080,
            "auth_token": "test_token",
            "protocol_manifest": {"provider": "reg-agent", "protocols": {"git.status": {"versions": [1], "wire": ["git.status"]}}},
            "metadata": {
                "tmux_version": "3.3a",
                "os_version": "linux",
                "nession_version": "0.1.0"
            }
        }),
    );
    let _ = handler.handle_message(register_msg).await.unwrap();

    let auth_msg = make_text_message(
        "server.auth",
        serde_json::json!({ "auth_token": "test_token" }),
    );
    let _ = handler.handle_message(auth_msg).await.unwrap();

    for (msg_type, payload) in [
        (
            "server.agent.image.mount",
            serde_json::json!({
                "agent_id": "reg-agent",
                "request_id": "req-reg-1",
                "image_digest": digest,
                "alias": "demo"
            }),
        ),
        (
            "server.agent.image.unmount",
            serde_json::json!({
                "agent_id": "reg-agent",
                "binding_id": "b-1",
                "request_id": "req-reg-2"
            }),
        ),
        (
            "server.agent.image.mounts",
            serde_json::json!({ "agent_id": "reg-agent" }),
        ),
        (
            "server.agent.image.operation",
            serde_json::json!({
                "agent_id": "reg-agent",
                "operation_id": "op-1"
            }),
        ),
    ] {
        let reply = match handler
            .handle_message(make_text_message(msg_type, payload))
            .await
            .unwrap()
        {
            HandlerAction::Reply(Some(frame)) => frame.to_text().unwrap().to_string(),
            _ => panic!("{msg_type}: expected Reply(Some)"),
        };
        assert!(
            reply.contains("\"success\":false"),
            "{msg_type} registered-agent reply: {reply}"
        );
    }
}
