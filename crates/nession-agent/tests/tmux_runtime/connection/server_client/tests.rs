use futures_util::{SinkExt, StreamExt};
use nession_agent::connection::ServerClient;
use nession_common::SecretString;
use nession_protocol::contracts::agent::v1::AgentMetadata;
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_tungstenite::accept_async;
use tokio_tungstenite::tungstenite::Message as WsMessage;
/// Mock server that sends a session create command after registration.
async fn start_mock_server_with_session_create(
    session_name: String,
    working_dir: String,
) -> (
    std::net::SocketAddr,
    tokio::task::JoinHandle<()>,
    mpsc::Receiver<String>,
) {
    let (msg_tx, msg_rx) = mpsc::channel(100);
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("failed to bind mock server");
    let addr = listener.local_addr().expect("mock server local_addr");

    let handle = tokio::spawn(async move {
        if let Ok((stream, _)) = listener.accept().await {
            let ws = accept_async(stream).await.expect("failed to accept ws");
            let (mut sink, mut stream) = ws.split();

            // Send registration response.
            let response = serde_json::json!({
                "msg_type": "server.agent.register",
                "id": "test-id",
                "timestamp": 1234567890,
                "payload": {
                    "status": "accepted",
                    "message": "ok"
                }
            });
            let _ = sink.send(WsMessage::Text(response.to_string())).await;

            // Skip registration message from client.
            let _ = stream.next().await;

            // Send session create command.
            let create_cmd = serde_json::json!({
                "msg_type": "agent.session.create",
                "id": "cmd-1",
                "timestamp": 1234567891,
                "payload": {
                    "request_id": "ca241010-4d15-470c-b3fc-a3a772d2ec85",
                    "persist_receipt": true,
                    "name": session_name,
                    "width": 100,
                    "height": 30,
                    "working_dir": working_dir
                }
            });
            let _ = sink.send(WsMessage::Text(create_cmd.to_string())).await;

            // Collect response.
            while let Some(Ok(msg)) = stream.next().await {
                if let WsMessage::Text(text) = msg {
                    let frame: serde_json::Value = serde_json::from_str(&text).unwrap();
                    if frame["payload"]["command"] == "session.create"
                        && frame["payload"]["success"] == true
                    {
                        let receipt = serde_json::json!({
                            "msg_type":"agent.session.create-receipt", "id":"reconnected-read", "timestamp":1234567892,
                            "payload":{"request_id":"read-1","command_id":frame["payload"]["request_id"],
                                "name":session_name, "instance_id":frame["payload"]["instance_id"]}
                        });
                        sink.send(WsMessage::Text(receipt.to_string()))
                            .await
                            .unwrap();
                    }
                    let _ = msg_tx.send(text.clone()).await;
                }
            }
        }
    });

    (addr, handle, msg_rx)
}
/// Mock server that sends a Managed create command after registration.
async fn start_mock_server_with_managed_create(
    session_name: String,
) -> (
    std::net::SocketAddr,
    tokio::task::JoinHandle<()>,
    mpsc::Receiver<String>,
) {
    let (msg_tx, msg_rx) = mpsc::channel(100);
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("failed to bind mock server");
    let addr = listener.local_addr().expect("mock server local_addr");

    let handle = tokio::spawn(async move {
        if let Ok((stream, _)) = listener.accept().await {
            let ws = accept_async(stream).await.expect("failed to accept ws");
            let (mut sink, mut stream) = ws.split();

            let response = serde_json::json!({
                "msg_type": "server.agent.register",
                "id": "test-id",
                "timestamp": 1234567890,
                "payload": {
                    "status": "accepted",
                    "message": "ok"
                }
            });
            let _ = sink.send(WsMessage::Text(response.to_string())).await;
            let _ = stream.next().await;

            let create_cmd = serde_json::json!({
                "msg_type": "agent.session.create",
                "id": "cmd-managed",
                "timestamp": 1234567891,
                "payload": {
                    "request_id": "req-managed",
                    "name": session_name,
                    "width": 100,
                    "height": 30,
                    "managed": {
                        "images": [{
                            "role": "base",
                            "digest": format!("sha256:{}", "a".repeat(64)),
                            "path": "/images/blobs/aaa"
                        }]
                    }
                }
            });
            let _ = sink.send(WsMessage::Text(create_cmd.to_string())).await;

            while let Some(Ok(msg)) = stream.next().await {
                if let WsMessage::Text(text) = msg {
                    let _ = msg_tx.send(text.clone()).await;
                }
            }
        }
    });

    (addr, handle, msg_rx)
}
/// Mock server that sends a session kill command after registration.
async fn start_mock_server_with_session_kill(
    session_name: String,
) -> (
    std::net::SocketAddr,
    tokio::task::JoinHandle<()>,
    mpsc::Receiver<String>,
) {
    let (msg_tx, msg_rx) = mpsc::channel(100);
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("failed to bind mock server");
    let addr = listener.local_addr().expect("mock server local_addr");

    let handle = tokio::spawn(async move {
        if let Ok((stream, _)) = listener.accept().await {
            let ws = accept_async(stream).await.expect("failed to accept ws");
            let (mut sink, mut stream) = ws.split();

            // Send registration response.
            let response = serde_json::json!({
                "msg_type": "server.agent.register",
                "id": "test-id",
                "timestamp": 1234567890,
                "payload": {
                    "status": "accepted",
                    "message": "ok"
                }
            });
            let _ = sink.send(WsMessage::Text(response.to_string())).await;

            // Skip registration message from client.
            let _ = stream.next().await;

            // First create a session to kill.
            let tmux = SessionManager::new();
            let _ = tmux
                .create_session(&session_name, 80, 24, "/tmp", &[])
                .await;

            // Send session kill command.
            let kill_cmd = serde_json::json!({
                "msg_type": "agent.session.kill",
                "id": "cmd-2",
                "timestamp": 1234567892,
                "payload": {
                    "request_id": "req-456",
                    "name": session_name,
                }
            });
            let _ = sink.send(WsMessage::Text(kill_cmd.to_string())).await;

            // Collect response.
            while let Some(Ok(msg)) = stream.next().await {
                if let WsMessage::Text(text) = msg {
                    let _ = msg_tx.send(text.clone()).await;
                }
            }
        }
    });

    (addr, handle, msg_rx)
}
/// Mock server that sends sessions.list command after registration.
async fn start_mock_server_sessions_list() -> (
    std::net::SocketAddr,
    tokio::task::JoinHandle<()>,
    mpsc::Receiver<String>,
) {
    let (msg_tx, msg_rx) = mpsc::channel(100);
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("failed to bind mock server");
    let addr = listener.local_addr().expect("mock server local_addr");

    let handle = tokio::spawn(async move {
        if let Ok((stream, _)) = listener.accept().await {
            let ws = accept_async(stream).await.expect("failed to accept ws");
            let (mut sink, mut stream) = ws.split();

            let response = serde_json::json!({
                "msg_type": "server.agent.register",
                "id": "test-id",
                "timestamp": 1234567890,
                "payload": { "status": "accepted", "message": "ok" }
            });
            let _ = sink.send(WsMessage::Text(response.to_string())).await;
            let _ = stream.next().await;

            let cmd = serde_json::json!({
                "msg_type": "agent.session.report",
                "id": "cmd-sessions-list",
                "timestamp": 1234567891,
                "payload": { "request_id": "req-sessions-list-1" }
            });
            let _ = sink.send(WsMessage::Text(cmd.to_string())).await;

            while let Some(Ok(msg)) = stream.next().await {
                if let WsMessage::Text(text) = msg {
                    let _ = msg_tx.send(text.clone()).await;
                }
            }
        }
    });

    (addr, handle, msg_rx)
}
/// Mock server that sends a whole-binding replacement command.
async fn start_mock_server_env_binding_set(
    session_name: String,
) -> (
    std::net::SocketAddr,
    tokio::task::JoinHandle<()>,
    mpsc::Receiver<String>,
) {
    let (msg_tx, msg_rx) = mpsc::channel(100);
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("failed to bind mock server");
    let addr = listener.local_addr().expect("mock server local_addr");

    let handle = tokio::spawn(async move {
        if let Ok((stream, _)) = listener.accept().await {
            let ws = accept_async(stream).await.expect("failed to accept ws");
            let (mut sink, mut stream) = ws.split();

            let response = serde_json::json!({
                "msg_type": "server.agent.register",
                "id": "test-id",
                "timestamp": 1234567890,
                "payload": { "status": "accepted", "message": "ok" }
            });
            let _ = sink.send(WsMessage::Text(response.to_string())).await;
            let _ = stream.next().await;

            // First create a session to apply the binding to.
            let tmux = SessionManager::new();
            let _ = tmux
                .create_session(&session_name, 80, 24, "/tmp", &[])
                .await;

            let cmd = serde_json::json!({
                "msg_type": "agent.session.env.binding.set",
                "id": "cmd-env-binding-set",
                "timestamp": 1234567891,
                "payload": {
                    "request_id": "req-env-binding-set-1",
                    "name": session_name,
                    "revision": 1,
                    "profiles": [{
                        "profile": { "name": "bound.env", "source": "server" },
                        "phase": "attach"
                    }],
                    "snapshots": [{
                        "name": "bound.env",
                        "source": "server",
                        "vars": [["FOO", "bar"]],
                        "warnings": []
                    }]
                }
            });
            let _ = sink.send(WsMessage::Text(cmd.to_string())).await;

            while let Some(Ok(msg)) = stream.next().await {
                if let WsMessage::Text(text) = msg {
                    let _ = msg_tx.send(text.clone()).await;
                }
            }
        }
    });

    (addr, handle, msg_rx)
}
/// The next `server.agent.command-response`, skipping any other frame —
/// the registration-time Environment Binding report is a one-way message on
/// the same socket.
async fn next_command_response(
    msg_rx: &mut mpsc::Receiver<String>,
    within: Duration,
) -> serde_json::Value {
    let deadline = std::time::Instant::now() + within;
    loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        assert!(!remaining.is_zero(), "no command response arrived");
        let Ok(Some(text)) = tokio::time::timeout(remaining, msg_rx.recv()).await else {
            panic!("no command response arrived");
        };
        let parsed: serde_json::Value = serde_json::from_str(&text).expect("the agent sends JSON");
        if parsed["payload"]["command"].is_string() {
            return parsed;
        }
    }
}

use crate::test_support::TestSession;
use nession_agent::tmux::manager::SessionManager;
use std::sync::Arc;
use std::time::Duration;

#[tokio::test]
async fn test_server_session_create_command() {
    let session = TestSession::new("server-create");
    let session_name = session.name().to_string();
    let working_dir = tempfile::tempdir().expect("working dir");
    let working_path = working_dir.path().to_string_lossy().to_string();

    let (addr, server_handle, mut msg_rx) =
        start_mock_server_with_session_create(session_name.clone(), working_path.clone()).await;
    tokio::time::sleep(Duration::from_millis(100)).await;

    let metadata = AgentMetadata {
        tmux_version: "3.3".to_string(),
        os_version: "Linux".to_string(),
        nession_version: "0.1.0".to_string(),
        image_tag: "test".to_string(),
        architecture: String::new(),
        os: String::new(),
        variant: None,
    };

    let client = ServerClient::new(
        format!("ws://{addr}"),
        "test-token",
        "test-agent-create",
        "test-host",
        "127.0.0.1",
        8080,
        None,
        vec![], // addresses
        None,   // display_name
        metadata,
        Arc::new(SessionManager::new()),
        "/tmp".to_string(),
        None,
        SecretString::new("test-agent-token-000000"),
        nession_agent::execution::mutation_scheduler(),
    );

    let (handle, _interval) = client.connect_and_run().await.expect("connect failed");

    // Wait for the command response (create now publishes a session-update first).
    let parsed = tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(msg) = msg_rx.recv().await {
            let parsed: serde_json::Value = serde_json::from_str(&msg).unwrap();
            if parsed["msg_type"] == "server.agent.command-response" {
                return parsed;
            }
        }
        panic!("channel closed before command response")
    })
    .await
    .expect("timeout waiting for command response");
    assert_eq!(
        parsed["payload"]["request_id"],
        "ca241010-4d15-470c-b3fc-a3a772d2ec85"
    );
    assert_eq!(parsed["payload"]["command"], "session.create");
    assert_eq!(parsed["payload"]["success"], true);
    assert_eq!(parsed["payload"]["session_name"], session_name.as_str());

    // This exercises the real private tmux incarnation lookup, the durable
    // receipt and the Server-only command handler together.
    let receipt = tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(text) = msg_rx.recv().await {
            let frame: serde_json::Value = serde_json::from_str(&text).unwrap();
            if frame["payload"]["command"] == "session.create-receipt" {
                return frame["payload"].clone();
            }
        }
        panic!("receipt response channel closed");
    })
    .await
    .expect("Agent receipt query timed out");
    assert_eq!(receipt["success"], true, "{receipt}");
    assert_eq!(receipt["receipt"], parsed["payload"]);

    // The contract's `working_dir` must be honoured on the relayed path,
    // not silently replaced by the Agent default (/tmp here) — #845's
    // acceptance Cases create real repositories outside the default dir.
    let cwd = SessionManager::new()
        .get_session_cwd(&session_name)
        .await
        .expect("session cwd");
    let expected = std::fs::canonicalize(&working_path).expect("canonical working dir");
    let actual = std::fs::canonicalize(cwd.trim())
        .unwrap_or_else(|error| panic!("canonical session cwd {cwd:?}: {error}"));
    assert_eq!(
        actual, expected,
        "relayed create must use the requested working_dir"
    );

    // Clean up the created session.
    let tmux = SessionManager::new();
    let _ = tmux.kill_session(&session_name).await;

    handle.shutdown().await.ok();
    server_handle.abort();
}

/// #4761 forwarding-chain review: a Managed create that this Agent cannot
/// honour is refused before any tmux Session exists. It used to ignore the
/// `managed` field and create a Native Session, which the Server then
/// recorded as a ready Managed context.
#[tokio::test]
async fn a_managed_create_without_a_sandbox_runtime_is_refused_not_created_native() {
    let session = TestSession::new("server-managed");
    let session_name = session.name().to_string();

    let (addr, server_handle, mut msg_rx) =
        start_mock_server_with_managed_create(session_name.clone()).await;
    tokio::time::sleep(Duration::from_millis(100)).await;

    let metadata = AgentMetadata {
        tmux_version: "3.3".to_string(),
        os_version: "Linux".to_string(),
        nession_version: "0.1.0".to_string(),
        image_tag: "test".to_string(),
        architecture: String::new(),
        os: String::new(),
        variant: None,
    };
    let client = ServerClient::new(
        format!("ws://{addr}"),
        "test-token",
        "test-agent-managed",
        "test-host",
        "127.0.0.1",
        8080,
        None,
        vec![],
        None,
        metadata,
        Arc::new(SessionManager::new()),
        "/tmp".to_string(),
        None,
        SecretString::new("test-agent-token-000000"),
        nession_agent::execution::mutation_scheduler(),
    );
    let (handle, _interval) = client.connect_and_run().await.expect("connect failed");

    let parsed = tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(msg) = msg_rx.recv().await {
            let parsed: serde_json::Value = serde_json::from_str(&msg).unwrap();
            if parsed["msg_type"] == "server.agent.command-response" {
                return parsed;
            }
        }
        panic!("channel closed before command response")
    })
    .await
    .expect("timeout waiting for command response");

    assert_eq!(parsed["payload"]["request_id"], "req-managed");
    assert_eq!(parsed["payload"]["success"], false);
    assert!(
        parsed["payload"]["error"]
            .as_str()
            .unwrap()
            .contains("no Sandbox runtime configured"),
        "{parsed}"
    );
    assert!(
        !SessionManager::new()
            .list_sessions()
            .await
            .expect("tmux list")
            .iter()
            .any(|live| live.name == session_name),
        "a refused Managed create must not leave a Native Session"
    );

    handle.shutdown().await.ok();
    server_handle.abort();
}

#[tokio::test]
async fn test_server_session_kill_command() {
    let session = TestSession::new("server-kill");
    let session_name = session.name().to_string();
    let (addr, server_handle, mut msg_rx) =
        start_mock_server_with_session_kill(session_name.clone()).await;
    tokio::time::sleep(Duration::from_millis(100)).await;

    let metadata = AgentMetadata {
        tmux_version: "3.3".to_string(),
        os_version: "Linux".to_string(),
        nession_version: "0.1.0".to_string(),
        image_tag: "test".to_string(),
        architecture: String::new(),
        os: String::new(),
        variant: None,
    };

    let client = ServerClient::new(
        format!("ws://{addr}"),
        "test-token",
        "test-agent-kill",
        "test-host",
        "127.0.0.1",
        8080,
        None,
        vec![], // addresses
        None,   // display_name
        metadata,
        Arc::new(SessionManager::new()),
        "/tmp".to_string(),
        None,
        SecretString::new("test-agent-token-000000"),
        nession_agent::execution::mutation_scheduler(),
    );

    let (handle, _interval) = client.connect_and_run().await.expect("connect failed");

    // Wait for the command response.
    let msg = tokio::time::timeout(Duration::from_secs(5), msg_rx.recv())
        .await
        .expect("timeout waiting for command response")
        .expect("no message received");

    let parsed: serde_json::Value = serde_json::from_str(&msg).unwrap();
    assert_eq!(parsed["msg_type"], "server.agent.command-response");
    assert_eq!(parsed["payload"]["request_id"], "req-456");
    assert_eq!(parsed["payload"]["command"], "session.kill");
    assert_eq!(parsed["payload"]["success"], true);

    handle.shutdown().await.ok();
    server_handle.abort();
}

/// The agent answers `server.sessions.list` with its live tmux sessions.
/// An empty list is a success, not an error — so this test passes whether
/// or not tmux is available on the machine running it.
#[tokio::test]
async fn test_server_sessions_list_command() {
    let (addr, server_handle, mut msg_rx) = start_mock_server_sessions_list().await;
    tokio::time::sleep(Duration::from_millis(100)).await;

    let metadata = AgentMetadata {
        tmux_version: "3.3".to_string(),
        os_version: "Linux".to_string(),
        nession_version: "0.1.0".to_string(),
        image_tag: "test".to_string(),
        architecture: String::new(),
        os: String::new(),
        variant: None,
    };

    let client = ServerClient::new(
        format!("ws://{addr}"),
        "test-token",
        "test-agent-sessions-list",
        "test-host",
        "127.0.0.1",
        8080,
        None,
        vec![],
        None, // display_name
        metadata,
        Arc::new(SessionManager::new()),
        "/tmp".to_string(),
        None,
        SecretString::new("test-agent-token-000000"),
        nession_agent::execution::mutation_scheduler(),
    );

    let (handle, _interval) = client.connect_and_run().await.expect("connect failed");

    let msg = tokio::time::timeout(Duration::from_secs(5), msg_rx.recv())
        .await
        .expect("timeout waiting for sessions.list response")
        .expect("no message received");

    let parsed: serde_json::Value = serde_json::from_str(&msg).unwrap();
    assert_eq!(parsed["msg_type"], "server.agent.command-response");
    assert_eq!(parsed["payload"]["request_id"], "req-sessions-list-1");
    assert_eq!(parsed["payload"]["command"], "sessions.list");
    assert_eq!(parsed["payload"]["success"], true);
    assert!(parsed["payload"]["sessions"].is_array());

    handle.shutdown().await.ok();
    server_handle.abort();
}

#[tokio::test]
async fn test_server_session_env_binding_set_command() {
    let session = TestSession::new("env-binding-set");
    let session_name = session.name().to_string();
    let (addr, server_handle, mut msg_rx) =
        start_mock_server_env_binding_set(session_name.clone()).await;
    tokio::time::sleep(Duration::from_millis(100)).await;

    let metadata = AgentMetadata {
        tmux_version: "3.3".to_string(),
        os_version: "Linux".to_string(),
        nession_version: "0.1.0".to_string(),
        image_tag: "test".to_string(),
        architecture: String::new(),
        os: String::new(),
        variant: None,
    };

    let client = ServerClient::new(
        format!("ws://{addr}"),
        "test-token",
        "test-agent-env-binding-set",
        "test-host",
        "127.0.0.1",
        8080,
        None,
        vec![],
        None, // display_name
        metadata,
        Arc::new(SessionManager::new()),
        "/tmp".to_string(),
        None,
        SecretString::new("test-agent-token-000000"),
        nession_agent::execution::mutation_scheduler(),
    );

    let (handle, _interval) = client.connect_and_run().await.expect("connect failed");

    let parsed = next_command_response(&mut msg_rx, Duration::from_secs(5)).await;
    assert_eq!(parsed["payload"]["command"], "session.env.binding.set");
    assert_eq!(parsed["payload"]["request_id"], "req-env-binding-set-1");
    assert_eq!(parsed["payload"]["success"], true);
    assert_eq!(parsed["payload"]["observed"]["applied_revision"], 1);
    assert_eq!(
        parsed["payload"]["observed"]["managed_keys"],
        serde_json::json!(["FOO"])
    );

    // Clean up
    let tmux = SessionManager::new();
    let _ = tmux.kill_session(&session_name).await;

    handle.shutdown().await.ok();
    server_handle.abort();
}
