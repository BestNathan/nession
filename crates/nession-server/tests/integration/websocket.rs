use futures_util::{SinkExt, StreamExt};
use nession_server::db::Database;
use nession_server::server::WebSocketServer;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::handshake::client::Request as WsRequest;

use super::current_timestamp;

/// A database path inside a fresh temp dir, unique per call.
///
/// The caller keeps the returned `TempDir` alive; dropping it removes the file
/// and its WAL/SHM sidecars, so no test needs an explicit `remove_file` — which
/// only ran on the happy path anyway. A fixed `temp_dir()/<name>` was shared by
/// every concurrent test run on the machine.
fn test_db(name: &str) -> anyhow::Result<(tempfile::TempDir, String)> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join(name).to_string_lossy().into_owned();
    Ok((dir, path))
}

async fn start_test_server(
    config: nession_common::config::ServerConfig,
) -> anyhow::Result<(std::net::SocketAddr, tokio::task::JoinHandle<()>)> {
    let db = Database::new(&config.db_path).await?;
    let mut server = WebSocketServer::new(config, Arc::new(db)).await?;
    let addr = server.local_addr()?;
    let handle = tokio::spawn(async move {
        server
            .run(nession_common::readiness::Readiness::Unwatched)
            .await
            .unwrap_or_else(|e| panic!("test server run failed: {e}"));
    });
    tokio::time::sleep(tokio::time::Duration::from_millis(100)).await;
    Ok((addr, handle))
}

#[tokio::test]
async fn test_server_accepts_connection() {
    let (_db_dir, db_path) = test_db("test_ws_accept.db").unwrap();
    let config = nession_common::config::ServerConfig {
        listen_address: "127.0.0.1:0".to_string(),
        tls_cert_path: String::new(),
        tls_key_path: String::new(),
        auth_token: "test_token".to_string(),
        heartbeat_interval_secs: 10,
        heartbeat_timeout_secs: 30,
        image_blob_dir: format!("{db_path}.images/blobs"),
        image_build_dir: format!("{db_path}.images/build"),
        db_path,
        ..Default::default()
    };

    let (addr, _handle) = start_test_server(config).await.unwrap();

    let url = format!("ws://{addr}");
    let result = connect_async(&url).await;

    assert!(result.is_ok(), "Server should accept WebSocket connection");
}

#[tokio::test]
async fn test_agent_registration() {
    let (_db_dir, db_path) = test_db("test_ws_register.db").unwrap();
    let config = nession_common::config::ServerConfig {
        listen_address: "127.0.0.1:0".to_string(),
        tls_cert_path: String::new(),
        tls_key_path: String::new(),
        auth_token: "test_token".to_string(),
        heartbeat_interval_secs: 10,
        heartbeat_timeout_secs: 30,
        image_blob_dir: format!("{db_path}.images/blobs"),
        image_build_dir: format!("{db_path}.images/build"),
        db_path,
        ..Default::default()
    };

    let (addr, _handle) = start_test_server(config).await.unwrap();

    let url = format!("ws://{addr}");
    let (mut ws_stream, _) = connect_async(&url).await.unwrap();

    let register_msg = serde_json::json!({
        "msg_type": "server.agent.register",
        "id": "msg_1",
        "timestamp": current_timestamp(),
        "payload": {
            "agent_id": "test_agent",
            "hostname": "test_host",
            "ip_address": "127.0.0.1",
            "port": 8080,
            "auth_token": "test_token",
            "protocol_manifest": {"provider": "test-agent", "protocols": {"git.status": {"versions": [1], "wire": ["git.status"]}}},
            "metadata": {
                "tmux_version": "3.3a",
                "os_version": "Linux",
                "nession_version": "0.1.0"
            },
        }
    });

    ws_stream
        .send(tokio_tungstenite::tungstenite::Message::Text(
            register_msg.to_string(),
        ))
        .await
        .unwrap();

    let response = ws_stream.next().await.unwrap().unwrap();
    let response_text = match response {
        tokio_tungstenite::tungstenite::Message::Text(text) => text,
        _ => panic!("Expected text response"),
    };

    let response_msg: serde_json::Value = serde_json::from_str(&response_text).unwrap();
    assert_eq!(response_msg["msg_type"], "server.agent.register");
    assert_eq!(response_msg["payload"]["status"], "accepted");
}

#[tokio::test]
async fn test_invalid_auth_token() {
    let (_db_dir, db_path) = test_db("test_ws_auth.db").unwrap();
    let config = nession_common::config::ServerConfig {
        listen_address: "127.0.0.1:0".to_string(),
        tls_cert_path: String::new(),
        tls_key_path: String::new(),
        auth_token: "correct_token".to_string(),
        heartbeat_interval_secs: 10,
        heartbeat_timeout_secs: 30,
        image_blob_dir: format!("{db_path}.images/blobs"),
        image_build_dir: format!("{db_path}.images/build"),
        db_path,
        ..Default::default()
    };

    let (addr, _handle) = start_test_server(config).await.unwrap();

    let url = format!("ws://{addr}");
    let (mut ws_stream, _) = connect_async(&url).await.unwrap();

    let auth_msg = serde_json::json!({
        "msg_type": "server.auth",
        "id": "msg_1",
        "timestamp": current_timestamp(),
        "payload": {
            "auth_token": "wrong_token"
        }
    });

    ws_stream
        .send(tokio_tungstenite::tungstenite::Message::Text(
            auth_msg.to_string(),
        ))
        .await
        .unwrap();

    let response = ws_stream.next().await.unwrap().unwrap();
    let response_text = match response {
        tokio_tungstenite::tungstenite::Message::Text(text) => text,
        tokio_tungstenite::tungstenite::Message::Close(_) => {
            panic!("Connection closed instead of sending error response");
        }
        _ => panic!("Expected text response"),
    };

    let response_msg: serde_json::Value = serde_json::from_str(&response_text).unwrap();
    assert_eq!(response_msg["msg_type"], "server.auth");
    assert_eq!(response_msg["payload"]["status"], "failed");
}

#[tokio::test]
async fn test_heartbeat_without_registration() {
    let (_db_dir, db_path) = test_db("test_ws_heartbeat.db").unwrap();
    let config = nession_common::config::ServerConfig {
        listen_address: "127.0.0.1:0".to_string(),
        tls_cert_path: String::new(),
        tls_key_path: String::new(),
        auth_token: "test_token".to_string(),
        heartbeat_interval_secs: 10,
        heartbeat_timeout_secs: 30,
        image_blob_dir: format!("{db_path}.images/blobs"),
        image_build_dir: format!("{db_path}.images/build"),
        db_path,
        ..Default::default()
    };

    let (addr, _handle) = start_test_server(config).await.unwrap();

    let url = format!("ws://{addr}");
    let (mut ws_stream, _) = connect_async(&url).await.unwrap();

    let heartbeat_msg = serde_json::json!({
        "msg_type": "control.heartbeat",
        "id": "msg_1",
        "timestamp": current_timestamp(),
        "payload": {
            "agent_id": "unregistered_agent",
            "status": "online",
            "session_count": 0,
            "active_sessions": 0,
            "metadata": {
                "uptime_seconds": 100,
                "load_average": [0.5, 0.3, 0.2]
            }
        }
    });

    ws_stream
        .send(tokio_tungstenite::tungstenite::Message::Text(
            heartbeat_msg.to_string(),
        ))
        .await
        .unwrap();

    let result =
        tokio::time::timeout(tokio::time::Duration::from_millis(500), ws_stream.next()).await;

    assert!(
        result.is_err(),
        "Server should not respond to heartbeat from unregistered agent"
    );
}

#[tokio::test]
async fn test_client_agents_list_unauthenticated() {
    let (_db_dir, db_path) = test_db("test_ws_alist.db").unwrap();
    let config = nession_common::config::ServerConfig {
        listen_address: "127.0.0.1:0".to_string(),
        tls_cert_path: String::new(),
        tls_key_path: String::new(),
        auth_token: "test_token".to_string(),
        heartbeat_interval_secs: 10,
        heartbeat_timeout_secs: 30,
        image_blob_dir: format!("{db_path}.images/blobs"),
        image_build_dir: format!("{db_path}.images/build"),
        db_path,
        ..Default::default()
    };

    let (addr, _handle) = start_test_server(config).await.unwrap();

    let url = format!("ws://{addr}");
    let (mut ws, _) = connect_async(&url).await.unwrap();

    let msg = serde_json::json!({
        "msg_type": "server.agent.list",
        "id": "al1", "timestamp": current_timestamp(),
        "payload": {}
    });
    ws.send(tokio_tungstenite::tungstenite::Message::Text(
        msg.to_string(),
    ))
    .await
    .unwrap();

    let resp = ws.next().await.unwrap().unwrap();
    let text = match resp {
        tokio_tungstenite::tungstenite::Message::Text(t) => t,
        _ => panic!("Expected text response"),
    };
    let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(parsed["payload"]["message"], "Not authenticated");
}

#[tokio::test]
async fn test_close_frame_triggers_disconnect() {
    let (_db_dir, db_path) = test_db("test_ws_close.db").unwrap();
    let config = nession_common::config::ServerConfig {
        listen_address: "127.0.0.1:0".to_string(),
        tls_cert_path: String::new(),
        tls_key_path: String::new(),
        auth_token: "test_token".to_string(),
        heartbeat_interval_secs: 10,
        heartbeat_timeout_secs: 30,
        image_blob_dir: format!("{db_path}.images/blobs"),
        image_build_dir: format!("{db_path}.images/build"),
        db_path,
        ..Default::default()
    };

    let (addr, _handle) = start_test_server(config).await.unwrap();

    let url = format!("ws://{addr}");
    let (mut ws, _) = connect_async(&url).await.unwrap();

    // Send a close frame.
    ws.send(tokio_tungstenite::tungstenite::Message::Close(None))
        .await
        .unwrap();

    // The server should handle the close gracefully.
    tokio::time::sleep(tokio::time::Duration::from_millis(200)).await;

    // Verify server is still running by connecting again.
    let (_ws2, _) = connect_async(&url).await.unwrap();
}

/// #3439 W2: an upgraded Server socket that never authenticates closes at its
/// absolute deadline, even while it keeps sending control frames. The pre-fix
/// loop had no first-authentication deadline at all.
#[tokio::test]
async fn a_server_socket_that_never_authenticates_closes_at_the_absolute_auth_deadline(
) -> anyhow::Result<()> {
    let (_db_dir, addr, _handle) =
        start_ownership_server_with_auth_policy("test_ws_auth_deadline.db", 64, 1).await?;
    let (ws, _) = connect_async(format!("ws://{addr}")).await?;
    let (mut sink, mut stream) = ws.split();

    let closed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let reader_closed = std::sync::Arc::clone(&closed);
    let reader = tokio::spawn(async move {
        while let Some(frame) = stream.next().await {
            if !matches!(frame, Ok(tokio_tungstenite::tungstenite::Message::Pong(_))) {
                reader_closed.store(true, Ordering::SeqCst);
                return;
            }
        }
        reader_closed.store(true, Ordering::SeqCst);
    });

    let started = tokio::time::Instant::now();
    let mut writer_saw_close = false;
    while started.elapsed() < std::time::Duration::from_secs(3) {
        if closed.load(Ordering::SeqCst) {
            break;
        }
        if sink
            .send(tokio_tungstenite::tungstenite::Message::Ping(vec![1]))
            .await
            .is_err()
        {
            writer_saw_close = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    let saw_close = writer_saw_close || closed.load(Ordering::SeqCst);
    reader.abort();
    assert!(
        saw_close,
        "an unauthenticated Server socket must close at its absolute auth deadline despite frames"
    );
    Ok(())
}

/// #3439 W2: the upgraded-pending-auth budget is separate from the pre-upgrade
/// handshake budget. While one unauthenticated upgrade holds the only slot, the
/// next upgrade is refused `503`; a successful `server.auth` returns the slot
/// while the connection stays open.
#[tokio::test]
async fn the_server_pending_auth_budget_refuses_an_upgrade_and_authentication_returns_it(
) -> anyhow::Result<()> {
    let (_db_dir, addr, _handle) =
        start_ownership_server_with_auth_policy("test_ws_auth_budget.db", 1, 30).await?;

    let (mut first, _) = connect_async(format!("ws://{addr}")).await?;
    match connect_async(format!("ws://{addr}")).await {
        Err(tokio_tungstenite::tungstenite::Error::Http(response)) => {
            assert_eq!(
                response.status(),
                503,
                "an upgrade beyond the pending-auth budget is refused before it is answered"
            );
        }
        other => panic!("expected a 503 for an exhausted pending-auth budget, got {other:?}"),
    }

    send_json(&mut first, auth_request("auth-budget")).await?;
    let reply = next_reply(
        &mut first,
        &["auth-budget"],
        std::time::Duration::from_secs(30),
    )
    .await?;
    assert_eq!(
        payload_of(&reply, "server.auth")?["status"],
        "success",
        "the first connection authenticates"
    );

    let mut admitted = false;
    for _ in 0..40 {
        match connect_async(format!("ws://{addr}")).await {
            Ok((mut ws, _)) => {
                send_json(&mut ws, auth_request("auth-admitted")).await?;
                let reply = next_reply(
                    &mut ws,
                    &["auth-admitted"],
                    std::time::Duration::from_secs(30),
                )
                .await?;
                assert_eq!(payload_of(&reply, "server.auth")?["status"], "success");
                admitted = true;
                break;
            }
            Err(_) => tokio::time::sleep(std::time::Duration::from_millis(25)).await,
        }
    }
    assert!(
        admitted,
        "a successful authentication must return the pending-auth slot without closing"
    );
    Ok(())
}

#[tokio::test]
async fn test_agent_registration_with_connect_url() {
    let (_db_dir, db_path) = test_db("test_ws_connect_url.db").unwrap();
    let config = nession_common::config::ServerConfig {
        listen_address: "127.0.0.1:0".to_string(),
        tls_cert_path: String::new(),
        tls_key_path: String::new(),
        auth_token: "test_token".to_string(),
        heartbeat_interval_secs: 10,
        heartbeat_timeout_secs: 30,
        image_blob_dir: format!("{db_path}.images/blobs"),
        image_build_dir: format!("{db_path}.images/build"),
        db_path,
        ..Default::default()
    };

    let (addr, _handle) = start_test_server(config).await.unwrap();

    let url = format!("ws://{addr}");
    let (mut ws, _) = connect_async(&url).await.unwrap();

    let msg = serde_json::json!({
        "msg_type": "server.agent.register",
        "id": "cu1", "timestamp": current_timestamp(),
        "payload": {
            "agent_id": "cu-agent", "hostname": "h", "ip_address": "10.0.0.1",
            "port": 9090, "auth_token": "test_token",
            "protocol_manifest": {"provider": "test-agent", "protocols": {"git.status": {"versions": [1], "wire": ["git.status"]}}},
            "connect_url": "wss://custom.example.com/ws",
            "metadata": {
                "tmux_version": "3.3", "os_version": "Linux", "nession_version": "0.1"
            },
        }
    });
    ws.send(tokio_tungstenite::tungstenite::Message::Text(
        msg.to_string(),
    ))
    .await
    .unwrap();

    let resp = ws.next().await.unwrap().unwrap();
    let text = match resp {
        tokio_tungstenite::tungstenite::Message::Text(t) => t,
        _ => panic!("Expected text"),
    };
    let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(parsed["payload"]["status"], "accepted");
}

#[tokio::test]
async fn test_server_local_addr() {
    let (_db_dir, db_path) = test_db("test_ws_local_addr.db").unwrap();
    let config = nession_common::config::ServerConfig {
        listen_address: "127.0.0.1:0".to_string(),
        tls_cert_path: String::new(),
        tls_key_path: String::new(),
        auth_token: "test_token".to_string(),
        heartbeat_interval_secs: 10,
        heartbeat_timeout_secs: 30,
        image_blob_dir: format!("{db_path}.images/blobs"),
        image_build_dir: format!("{db_path}.images/build"),
        db_path,
        ..Default::default()
    };

    let db = Database::new(&config.db_path).await.unwrap();
    let server = WebSocketServer::new(config, Arc::new(db)).await.unwrap();
    let addr = server.local_addr().unwrap();

    assert_eq!(addr.ip().to_string(), "127.0.0.1");
    assert!(addr.port() > 0);
}

#[tokio::test]
async fn test_client_sessions_list_authenticated() {
    let (_db_dir, db_path) = test_db("test_ws_sessions_list.db").unwrap();
    let config = nession_common::config::ServerConfig {
        listen_address: "127.0.0.1:0".to_string(),
        tls_cert_path: String::new(),
        tls_key_path: String::new(),
        auth_token: "test_token".to_string(),
        heartbeat_interval_secs: 10,
        heartbeat_timeout_secs: 30,
        image_blob_dir: format!("{db_path}.images/blobs"),
        image_build_dir: format!("{db_path}.images/build"),
        db_path,
        ..Default::default()
    };

    let (addr, _handle) = start_test_server(config).await.unwrap();

    let url = format!("ws://{addr}");
    let (mut ws_stream, _) = connect_async(&url).await.unwrap();

    // Authenticate
    let auth_msg = serde_json::json!({
        "msg_type": "server.auth",
        "id": "msg_auth",
        "timestamp": current_timestamp(),
        "payload": {
            "auth_token": "test_token"
        }
    });

    ws_stream
        .send(tokio_tungstenite::tungstenite::Message::Text(
            auth_msg.to_string(),
        ))
        .await
        .unwrap();

    let response = ws_stream.next().await.unwrap().unwrap();
    let response_text = match response {
        tokio_tungstenite::tungstenite::Message::Text(text) => text,
        _ => panic!("Expected text response"),
    };

    let response_msg: serde_json::Value = serde_json::from_str(&response_text).unwrap();
    assert_eq!(response_msg["payload"]["status"], "success");

    // Request sessions list
    let sessions_msg = serde_json::json!({
        "msg_type": "server.session.list",
        "id": "msg_sessions",
        "timestamp": current_timestamp(),
        "payload": {}
    });

    ws_stream
        .send(tokio_tungstenite::tungstenite::Message::Text(
            sessions_msg.to_string(),
        ))
        .await
        .unwrap();

    let response = ws_stream.next().await.unwrap().unwrap();
    let response_text = match response {
        tokio_tungstenite::tungstenite::Message::Text(text) => text,
        _ => panic!("Expected text response"),
    };

    let response_msg: serde_json::Value = serde_json::from_str(&response_text).unwrap();
    assert_eq!(response_msg["msg_type"], "server.session.list");
    assert!(response_msg["payload"]["sessions"].is_array());
}

// ── Agent control ownership across a reconnect (#960) ────────────────────────
//
// These drive the real server over real sockets, because the bug they pin is
// about *which* connection the server serves an agent from. The reproduction is
// the one in the issue: register on `c1`, register the same agent on `c2`, then
// have `c1` do what a half-closed connection does — keep talking, or finally
// close — and check that the agent is still served from `c2`.

/// A WebSocket held by a test, on either side of the connection.
type TestWs =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// A running server, plus the temp dir holding its database — which the caller
/// must keep alive for the test's duration.
type OwnershipServer = (
    tempfile::TempDir,
    std::net::SocketAddr,
    tokio::task::JoinHandle<()>,
);

/// A server for these tests: no TLS, a known token, default heartbeat cadence,
/// the production terminal stall grace.
async fn start_ownership_server(db_name: &str) -> anyhow::Result<OwnershipServer> {
    start_ownership_server_with_grace(
        db_name,
        nession_common::config::DEFAULT_TERMINAL_STALL_GRACE_SECS,
    )
    .await
}

/// The same, with `#961-B`'s terminal stall grace shortened.
///
/// The grace is a production policy number (8 MiB held for 15 s), and a test
/// that waited it out would be testing the calendar. Shortening it here changes
/// only *when* the verdict comes, never what it is: the queue's bound still has
/// to be reached first, which is what the test arranges.
async fn start_ownership_server_with_grace(
    db_name: &str,
    stall_grace_secs: u64,
) -> anyhow::Result<OwnershipServer> {
    let (db_dir, db_path) = test_db(db_name)?;
    let mut config = ownership_server_config(db_path);
    config.terminal_stall_grace_secs = stall_grace_secs;
    let (addr, handle) = start_test_server(config).await?;
    Ok((db_dir, addr, handle))
}

/// The same, with `#961-C`'s query lane bound set by the test.
///
/// The production default is a policy number (see
/// `DEFAULT_QUERY_CONCURRENCY_PER_CONNECTION`); a test that is *about* the bound
/// wants one it can count on one hand, and setting it here changes nothing else
/// about the connection.
async fn start_ownership_server_with_queries(
    db_name: &str,
    query_concurrency: usize,
) -> anyhow::Result<OwnershipServer> {
    let (db_dir, db_path) = test_db(db_name)?;
    let mut config = ownership_server_config(db_path);
    config.query_concurrency_per_connection = query_concurrency;
    let (addr, handle) = start_test_server(config).await?;
    Ok((db_dir, addr, handle))
}

/// A server with the upgraded-WebSocket pending-auth policy set by the test
/// (`#3439` W2).
async fn start_ownership_server_with_auth_policy(
    db_name: &str,
    max_pending_ws_auth: usize,
    ws_auth_timeout_secs: u64,
) -> anyhow::Result<OwnershipServer> {
    let (db_dir, db_path) = test_db(db_name)?;
    let mut config = ownership_server_config(db_path);
    config.max_pending_ws_auth = max_pending_ws_auth;
    config.ws_auth_timeout_secs = ws_auth_timeout_secs;
    let (addr, handle) = start_test_server(config).await?;
    Ok((db_dir, addr, handle))
}

/// What these tests run their server with: no TLS, a known token, the default
/// heartbeat cadence, and the production policy numbers unless a test says
/// otherwise.
fn ownership_server_config(db_path: String) -> nession_common::config::ServerConfig {
    nession_common::config::ServerConfig {
        listen_address: "127.0.0.1:0".to_string(),
        tls_cert_path: String::new(),
        tls_key_path: String::new(),
        auth_token: "test_token".to_string(),
        heartbeat_interval_secs: 10,
        heartbeat_timeout_secs: 30,
        image_blob_dir: format!("{db_path}.images/blobs"),
        image_build_dir: format!("{db_path}.images/build"),
        db_path,
        ..Default::default()
    }
}

/// The next frame as JSON. `Err` for anything else: these tests assert on
/// protocol messages, so a close or a binary frame where one is expected is the
/// answer, not a frame to skip past.
async fn next_json(ws: &mut TestWs) -> anyhow::Result<serde_json::Value> {
    loop {
        match ws.next().await {
            Some(Ok(tokio_tungstenite::tungstenite::Message::Text(text))) => {
                return Ok(serde_json::from_str(&text)?)
            }
            // Keepalive control is transport, not protocol: a Ping/Pong may
            // interleave with any reply, and failing on it made these tests
            // load-dependent.
            Some(Ok(
                tokio_tungstenite::tungstenite::Message::Ping(_)
                | tokio_tungstenite::tungstenite::Message::Pong(_),
            )) => continue,
            other => anyhow::bail!("expected a JSON text frame, got {other:?}"),
        }
    }
}

/// Send one frame, failing the test if it cannot be written.
async fn send_frame(
    ws: &mut TestWs,
    frame: tokio_tungstenite::tungstenite::Message,
) -> anyhow::Result<()> {
    ws.send(frame).await?;
    Ok(())
}

/// Send a protocol message, i.e. the message as JSON text.
async fn send_json(ws: &mut TestWs, value: serde_json::Value) -> anyhow::Result<()> {
    send_frame(
        ws,
        tokio_tungstenite::tungstenite::Message::Text(value.to_string()),
    )
    .await
}

/// The payload of a reply of the expected type.
fn payload_of(reply: &serde_json::Value, msg_type: &str) -> anyhow::Result<serde_json::Value> {
    anyhow::ensure!(
        reply.get("msg_type").and_then(serde_json::Value::as_str) == Some(msg_type),
        "expected a {msg_type} reply, got {reply}"
    );
    reply
        .get("payload")
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("reply has no payload: {reply}"))
}

/// What an agent sends to register — used by `connect_agent`, and by the test
/// that has an already-registered connection register again.
fn register_payload(agent_id: &str) -> serde_json::Value {
    register_payload_on_port(agent_id, 8080)
}

/// The same registration, advertising a specific P2P port.
///
/// The port is not decoration: the relay dials `ws://<ip>:<port>/ws` when the
/// agent advertised no address list, so a test that wants the Server to dial
/// *its* endpoint has to say so here.
fn register_payload_on_port(agent_id: &str, port: u16) -> serde_json::Value {
    serde_json::json!({
        "agent_id": agent_id,
        "hostname": "test_host",
        "ip_address": "127.0.0.1",
        "port": port,
        "auth_token": "test_token",
        // The durable Agent Token this Agent's own listener would verify
        // (#3440). The Server caches it and presents it as the relay's first
        // `client.auth`.
        "agent_token": agent_token_for(agent_id),
        "protocol_manifest": {"provider": "test-agent", "protocols": {"git.status": {"versions": [1], "wire": ["git.status"]}}},
        "metadata": {"tmux_version": "3.3a", "os_version": "Linux", "nession_version": "0.1.0"},
    })
}

/// The Agent Token the test Agent registers and therefore the one the relay
/// must present on its dial.
fn agent_token_for(agent_id: &str) -> String {
    format!("agent-token-{agent_id}")
}

/// Connect as an agent and register `agent_id` on the connection, returning it
/// once the server has accepted — a live agent control connection.
async fn connect_agent(addr: std::net::SocketAddr, agent_id: &str) -> anyhow::Result<TestWs> {
    connect_agent_on_port(addr, agent_id, 8080).await
}

/// The same, advertising a specific P2P port — which is the address the relay
/// will dial, so a test that wants the Server to call *its* endpoint says so
/// here.
async fn connect_agent_on_port(
    addr: std::net::SocketAddr,
    agent_id: &str,
    port: u16,
) -> anyhow::Result<TestWs> {
    let (mut ws, _) = connect_async(format!("ws://{addr}")).await?;
    send_json(
        &mut ws,
        serde_json::json!({
            "msg_type": "server.agent.register",
            "id": format!("register-{agent_id}"),
            "timestamp": current_timestamp(),
            "payload": register_payload_on_port(agent_id, port),
        }),
    )
    .await?;

    let reply = next_json(&mut ws).await?;
    let payload = payload_of(&reply, "server.agent.register")?;
    anyhow::ensure!(
        payload.get("status").and_then(serde_json::Value::as_str) == Some("accepted"),
        "agent registration must be accepted: {reply}"
    );
    Ok(ws)
}

/// Connect as a browser client and authenticate.
async fn connect_client(addr: std::net::SocketAddr) -> anyhow::Result<TestWs> {
    let (mut ws, _) = connect_async(format!("ws://{addr}")).await?;
    send_json(
        &mut ws,
        serde_json::json!({
            "msg_type": "server.auth",
            "id": "auth-1",
            "timestamp": current_timestamp(),
            "payload": { "auth_token": "test_token" },
        }),
    )
    .await?;
    // The Server pushes a `server.sessions.changed` snapshot (id "") once a
    // client authenticates; under CI load that push can reach the socket
    // before the correlated `server.auth` reply. Select the reply by its
    // request id instead of assuming it is the first protocol frame (#4476).
    let reply = next_reply(&mut ws, &["auth-1"], std::time::Duration::from_secs(15)).await?;
    let payload = payload_of(&reply, "server.auth")?;
    anyhow::ensure!(
        payload.get("status").and_then(serde_json::Value::as_str) == Some("success"),
        "client authentication must succeed: {reply}"
    );
    Ok(ws)
}

/// One client → server → agent → server → client command round trip, and the
/// answer to "which connection is the agent served from?".
///
/// The command is a brokered one (`capture-preview`): the server hands it to
/// whichever connection owns the agent, waits for that connection's
/// `server.agent.command-response`, and relays the answer back. So a reply
/// proves *who* the server thinks the agent is — a command delivered elsewhere
/// never comes back, and the client is told the agent disconnected instead.
///
/// `other`, when given, must receive nothing: the negative half of the claim.
async fn command_round_trip(
    client: &mut TestWs,
    owner: &mut TestWs,
    other: Option<&mut TestWs>,
    session_id: &str,
) -> anyhow::Result<serde_json::Value> {
    send_json(
        client,
        serde_json::json!({
            "msg_type": "server.session.capture-preview",
            "id": "preview-1",
            "timestamp": current_timestamp(),
            "payload": { "session_id": session_id, "lines": 10 },
        }),
    )
    .await?;

    // The owner is the only connection that can answer, so this wait is the
    // assertion: a command delivered to the other connection never arrives.
    let command = tokio::time::timeout(tokio::time::Duration::from_secs(5), next_json(owner))
        .await
        .map_err(|_| {
            anyhow::anyhow!("the server never delivered the command to the agent's owner")
        })??;
    let request_id = payload_of(&command, "agent.session.capture-preview")?
        .get("request_id")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("the command carries no request id: {command}"))?
        .to_string();

    if let Some(other) = other {
        anyhow::ensure!(
            tokio::time::timeout(tokio::time::Duration::from_millis(200), other.next())
                .await
                .is_err(),
            "a superseded connection must not be sent the agent's commands"
        );
    }

    send_json(
        owner,
        serde_json::json!({
            "msg_type": "server.agent.command-response",
            "id": "response-1",
            "timestamp": current_timestamp(),
            "payload": {
                "request_id": request_id,
                "success": true,
                "echo": "the-owner-answered",
            },
        }),
    )
    .await?;

    let reply = tokio::time::timeout(tokio::time::Duration::from_secs(5), next_json(client))
        .await
        .map_err(|_| {
            anyhow::anyhow!("the client got no answer to a command the owner answered")
        })??;
    payload_of(&reply, "server.session.capture-preview")
}

/// A message from the connection that used to serve the agent must not take it
/// back — and it keeps sending, because a half-closed socket delivers for a
/// while.
///
/// The late message here is a heartbeat, which is what such a connection really
/// sends; the re-registration after it is the barrier that makes this
/// deterministic rather than merely likely. Registering is answered, so waiting
/// Proves that a late `control.heartbeat` from a superseded connection does not
/// take the agent back from its successor (`#960`) and cleanly closes the
/// obsolete socket (`#5535`) so a surviving Agent can reconnect instead of
/// staying stuck offline.
#[tokio::test]
async fn old_connection_late_message_does_not_take_the_agent_back() -> anyhow::Result<()> {
    let (_db_dir, addr, _handle) =
        start_ownership_server("test_ws_agent_generation_late.db").await?;

    let mut old = connect_agent(addr, "a1").await?;
    let mut new = connect_agent(addr, "a1").await?;

    send_json(
        &mut old,
        serde_json::json!({
            "msg_type": "control.heartbeat",
            "id": "late-heartbeat",
            "timestamp": current_timestamp(),
            "payload": { "agent_id": "a1", "session_count": 7, "active_sessions": 2 },
        }),
    )
    .await?;
    // Waiting for the Server's 4001 agent-superseded close frame proves the
    // late heartbeat was processed and the obsolete socket was terminated
    // before the probe runs.
    let close_frame = tokio::time::timeout(tokio::time::Duration::from_secs(5), old.next())
        .await?
        .expect("superseded connection should yield close frame")?;
    match close_frame {
        tokio_tungstenite::tungstenite::Message::Close(Some(frame)) => {
            assert_eq!(u16::from(frame.code), 4001);
            assert_eq!(&*frame.reason, "agent-superseded");
        }
        other => anyhow::bail!("expected Close(4001, agent-superseded), got {other:?}"),
    }

    let mut client = connect_client(addr).await?;
    let reply = command_round_trip(&mut client, &mut new, None, "a1:dev").await?;

    assert_eq!(
        reply["echo"],
        serde_json::json!("the-owner-answered"),
        "the agent must still be answering on the connection that registered last"
    );
    Ok(())
}

/// The disconnect half: the old connection closing must not unregister the
/// agent its replacement is serving. Releasing is owner-checked, so a
/// superseded connection's cleanup finds nothing of its own to release.
#[tokio::test]
async fn old_connection_disconnect_does_not_unregister_the_new_one() -> anyhow::Result<()> {
    let (_db_dir, addr, _handle) =
        start_ownership_server("test_ws_agent_generation_close.db").await?;

    let mut old = connect_agent(addr, "a1").await?;
    let mut new = connect_agent(addr, "a1").await?;

    // Close it, and wait for the server to hang up on its side: the cleanup
    // runs before the socket goes away, so an observable EOF means the release
    // has been attempted. Then the probe must still find the agent — it is
    // served from `new` now, and only the old connection was closed.
    send_frame(
        &mut old,
        tokio_tungstenite::tungstenite::Message::Close(None),
    )
    .await?;
    let _ = tokio::time::timeout(tokio::time::Duration::from_secs(5), old.next()).await;

    let mut client = connect_client(addr).await?;
    let reply = command_round_trip(&mut client, &mut new, None, "a1:dev").await?;

    assert_eq!(
        reply["echo"],
        serde_json::json!("the-owner-answered"),
        "closing the superseded connection must not unregister the agent"
    );
    Ok(())
}

/// What a connection says *about* the agent, end to end through the real loop.
///
/// The broker tests above prove where a command goes; this proves whose report
/// the Server believes. Registering again clears the sessions the previous
/// agent instance left behind (`handler::handle_agent_register`), and a late
/// `session-update` from the connection it superseded must not put them back —
/// which takes the whole path to show: the loop's claim after every frame, the
/// generation check inside the handler, and the registry write.
#[tokio::test]
async fn a_superseded_connection_cannot_restore_a_session() -> anyhow::Result<()> {
    let (_db_dir, addr, _handle) =
        start_ownership_server("test_ws_agent_generation_session.db").await?;

    let mut old = connect_agent(addr, "a1").await?;
    let mut client = connect_client(addr).await?;

    // `old` is the only connection, so its report is placed. The barrier is
    // what makes the next assertion deterministic: one connection's frames are
    // handled in order, so an answered frame proves the report before it was
    // processed.
    send_json(&mut old, agent_session_update("a1", "dev", "active")).await?;
    answered_barrier(&mut old, "barrier-1").await?;
    anyhow::ensure!(
        listed_session_ids(&mut client)
            .await?
            .contains(&"a1:dev".to_string()),
        "the current generation's report must be placed"
    );

    // The agent reconnects: a new connection registers the same agent, which
    // clears the previous instance's sessions.
    let mut new = connect_agent(addr, "a1").await?;
    anyhow::ensure!(
        !listed_session_ids(&mut client)
            .await?
            .contains(&"a1:dev".to_string()),
        "re-registration must clear the sessions of the agent instance before it"
    );

    // `old` is half closed, not gone: it reports the session it remembers, and
    // then the barrier proves the Server processed that report.
    send_json(&mut old, agent_session_update("a1", "dev", "active")).await?;
    answered_barrier(&mut old, "barrier-2").await?;
    anyhow::ensure!(
        !listed_session_ids(&mut client)
            .await?
            .contains(&"a1:dev".to_string()),
        "a superseded connection's late report must not restore the cleared session"
    );

    // Not "refused everything": the connection that took the agent over is
    // believed for the same report.
    send_json(&mut new, agent_session_update("a1", "dev", "active")).await?;
    answered_barrier(&mut new, "barrier-3").await?;
    anyhow::ensure!(
        listed_session_ids(&mut client)
            .await?
            .contains(&"a1:dev".to_string()),
        "the current generation's report must still be placed"
    );
    Ok(())
}

/// A frame the Server cannot decode: the read loop's own error path, rather than
/// a handler refusal or a close frame.
fn malformed_text_frame() -> tokio_tungstenite::tungstenite::Message {
    tokio_tungstenite::tungstenite::Message::Text("{not-json".to_string())
}

/// An Agent connection that dies on a malformed frame is torn down like one
/// that closes normally (#3547).
///
/// The reader's error used to return through `handle_ws_stream` and skip the
/// teardown: the broker kept its sender, so the writer task — and with it the
/// peer's socket — stayed alive even though nothing would ever read the agent
/// again. The peer observing its own connection end is the proof that the
/// writer was settled, and the brokered command is the proof that the
/// registration was released rather than left stale.
#[tokio::test]
async fn an_agent_that_sends_a_malformed_frame_is_torn_down_and_released() -> anyhow::Result<()> {
    // A short grace makes "bounded" observable without waiting out the
    // production stall number; the cleanup itself is the same.
    let (_db_dir, addr, _handle) =
        start_ownership_server_with_grace("test_ws_malformed_agent.db", 1).await?;

    let mut agent = connect_agent(addr, "a1").await?;
    send_frame(&mut agent, malformed_text_frame()).await?;

    assert!(
        ends_within(&mut agent, std::time::Duration::from_secs(30)).await,
        "an undecodable frame must end the connection, not only its reader"
    );

    let mut client = connect_client(addr).await?;
    send_json(
        &mut client,
        capture_preview_request("after-malformed", "a1:dev"),
    )
    .await?;
    let reply = next_reply(
        &mut client,
        &["after-malformed"],
        std::time::Duration::from_secs(30),
    )
    .await?;
    let payload = payload_of(&reply, "server.session.capture-preview")?;
    assert_eq!(
        payload["error"], "Agent disconnected",
        "a released registration must fail the command now rather than retaining it: {reply}"
    );
    Ok(())
}

/// A superseded connection's abnormal exit must not take the agent its
/// replacement is serving (#960, #3547).
///
/// The teardown now runs for the error exit too, so this is the generation
/// fence in that path: the release is owner-checked, and the cached Agent Token
/// belongs to the current generation, so the attach the new generation serves
/// still hands it out.
#[tokio::test]
async fn a_superseded_agents_abnormal_exit_leaves_the_new_generation_authoritative(
) -> anyhow::Result<()> {
    let (_db_dir, addr, _handle) =
        start_ownership_server_with_grace("test_ws_malformed_superseded.db", 1).await?;

    let mut old = connect_agent(addr, "a1").await?;
    let mut new = connect_agent(addr, "a1").await?;

    // The current generation publishes the session the attach below resolves.
    send_json(&mut new, agent_session_update("a1", "dev", "active")).await?;
    answered_barrier(&mut new, "barrier-1").await?;

    send_frame(&mut old, malformed_text_frame()).await?;
    assert!(
        ends_within(&mut old, std::time::Duration::from_secs(30)).await,
        "the malformed frame must end the superseded connection"
    );

    // The new generation still owns the agent's control channel.
    let mut client = connect_client(addr).await?;
    let reply = command_round_trip(&mut client, &mut new, None, "a1:dev").await?;
    assert_eq!(
        reply["echo"],
        serde_json::json!("the-owner-answered"),
        "the replacement must still be the connection the commands reach"
    );

    // And the token its registration vouched for was not cleared by the older
    // generation's cleanup.
    send_json(
        &mut client,
        session_attach_request("attach-1", "a1:dev", "p2p"),
    )
    .await?;
    let attach = next_reply(
        &mut client,
        &["attach-1"],
        std::time::Duration::from_secs(30),
    )
    .await?;
    let attach = payload_of(&attach, "server.session.attach")?;
    assert_eq!(
        attach["status"], "success",
        "the current generation's attach must not be refused: {attach}"
    );
    assert_eq!(
        attach["agent_token"], "agent-token-a1",
        "the superseded connection's cleanup must not clear the current generation's token"
    );
    Ok(())
}

/// An attached client's abnormal exit retires only that physical attachment
/// (#3547).
///
/// The malformed frame runs the same teardown as a normal close: the victim's
/// connection ends within the bounded grace, a sibling attachment to the same
/// Session keeps being served, and a fresh connection can attach again.
#[tokio::test]
async fn an_attached_client_that_sends_a_malformed_frame_retires_only_its_attachment(
) -> anyhow::Result<()> {
    let (_db_dir, addr, _handle) =
        start_ownership_server_with_grace("test_ws_malformed_client.db", 1).await?;

    let mut agent = connect_agent(addr, "a1").await?;
    send_json(&mut agent, agent_session_update("a1", "dev", "active")).await?;
    answered_barrier(&mut agent, "barrier-1").await?;

    // Relay-mode attach registers the client without entering the relay, so the
    // malformed frame is decoded by the connection's own read loop.
    let mut victim = connect_client(addr).await?;
    send_json(
        &mut victim,
        session_attach_request("victim-attach", "a1:dev", "relay"),
    )
    .await?;
    let reply = next_reply(
        &mut victim,
        &["victim-attach"],
        std::time::Duration::from_secs(30),
    )
    .await?;
    assert_eq!(
        payload_of(&reply, "server.session.attach")?["status"],
        "success"
    );

    let mut sibling = connect_client(addr).await?;
    send_json(
        &mut sibling,
        session_attach_request("sibling-attach", "a1:dev", "relay"),
    )
    .await?;
    let reply = next_reply(
        &mut sibling,
        &["sibling-attach"],
        std::time::Duration::from_secs(30),
    )
    .await?;
    assert_eq!(
        payload_of(&reply, "server.session.attach")?["status"],
        "success"
    );

    send_frame(&mut victim, malformed_text_frame()).await?;
    assert!(
        ends_within(&mut victim, std::time::Duration::from_secs(30)).await,
        "the malformed frame must end the client's physical connection"
    );

    anyhow::ensure!(
        listed_session_ids(&mut sibling)
            .await?
            .contains(&"a1:dev".to_string()),
        "the sibling attachment to the same Session must keep being served"
    );

    let mut reconnect = connect_client(addr).await?;
    send_json(
        &mut reconnect,
        session_attach_request("reconnect-attach", "a1:dev", "relay"),
    )
    .await?;
    let reply = next_reply(
        &mut reconnect,
        &["reconnect-attach"],
        std::time::Duration::from_secs(30),
    )
    .await?;
    assert_eq!(
        payload_of(&reply, "server.session.attach")?["status"],
        "success",
        "a reconnect must be able to reattach to the same Session"
    );
    Ok(())
}

/// An attached client whose Relay dial fails is torn down like one that closes
/// normally (#3547).
///
/// `RelayEnd` distinguishes ordinary endings, and those decisions are unchanged;
/// this is the other exit — the relay's own `Err`, which used to return past the
/// teardown as well. Nothing can answer the client once its relay never opened,
/// so the physical connection must end and the Session must remain served.
#[tokio::test]
async fn an_attached_client_whose_relay_cannot_dial_is_torn_down() -> anyhow::Result<()> {
    let (_db_dir, addr, _handle) =
        start_ownership_server_with_grace("test_ws_relay_error_teardown.db", 1).await?;

    // An agent advertising a loopback port with nothing listening: the relay's
    // dial is refused, which is the Relay-error exit of the read loop.
    let mut agent = connect_agent_on_port(addr, "a1", 1).await?;
    send_json(&mut agent, agent_session_update("a1", "dev", "active")).await?;
    answered_barrier(&mut agent, "barrier-1").await?;

    let mut client = connect_client(addr).await?;
    send_json(
        &mut client,
        serde_json::json!({
            "msg_type": "server.session.relay.begin",
            "id": "begin-error",
            "timestamp": current_timestamp(),
            "payload": { "session_id": "a1:dev", "cols": 80, "rows": 24 },
        }),
    )
    .await?;

    assert!(
        ends_within(&mut client, std::time::Duration::from_secs(30)).await,
        "a failed relay dial must end the client's physical connection"
    );

    // The Session outlives the failed attachment: a fresh connection still sees
    // it, so the failure retired only that one physical connection.
    let mut reconnect = connect_client(addr).await?;
    anyhow::ensure!(
        listed_session_ids(&mut reconnect)
            .await?
            .contains(&"a1:dev".to_string()),
        "the Session must still be served after a client's failed relay"
    );
    Ok(())
}

/// One `server.agent.session-update`, as the agent's watcher sends it.
fn agent_session_update(agent_id: &str, session_name: &str, status: &str) -> serde_json::Value {
    serde_json::json!({
        "msg_type": "server.agent.session-update",
        "id": "session-update",
        "timestamp": current_timestamp(),
        "payload": {
            "agent_id": agent_id,
            "session_name": session_name,
            "status": status,
            "window_count": 1,
            "attached_clients": 1,
        },
    })
}

/// Send a frame the Server answers *on this connection*, and wait for the
/// answer — a barrier that proves every frame sent before it was processed.
///
/// The answer is the point, not the frame: a registration that is refused
/// (an already-registered connection re-registering, `#960`) is answered just
/// as an accepted one is, and a refused registration changes nothing, so this
/// is safe to send on any agent connection.
async fn answered_barrier(ws: &mut TestWs, id: &str) -> anyhow::Result<()> {
    let agent_id = "a1";
    send_json(
        ws,
        serde_json::json!({
            "msg_type": "server.agent.register",
            "id": id,
            "timestamp": current_timestamp(),
            "payload": register_payload(agent_id),
        }),
    )
    .await?;
    let reply = next_reply(ws, &[id], std::time::Duration::from_secs(30)).await?;
    // The type is the assertion: this is the answer to *that* frame, not a push
    // that happened to arrive at the same time.
    payload_of(&reply, "server.agent.register")?;
    Ok(())
}

/// The session ids a client can see — a request the Server answers itself, so
/// it is the registry's state rather than a relay.
async fn listed_session_ids(client: &mut TestWs) -> anyhow::Result<Vec<String>> {
    send_json(
        client,
        serde_json::json!({
            "msg_type": "server.session.list",
            "id": "sessions-1",
            "timestamp": current_timestamp(),
            "payload": {},
        }),
    )
    .await?;
    // By id, not by "the next frame": this connection is also sent
    // `server.sessions.changed` pushes, and one of those arriving first would
    // otherwise be read as this reply.
    let reply = next_reply(client, &["sessions-1"], std::time::Duration::from_secs(30)).await?;
    let payload = payload_of(&reply, "server.session.list")?;
    Ok(payload
        .get("sessions")
        .and_then(serde_json::Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(|row| {
                    row.get("session_id")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string)
                })
                .collect()
        })
        .unwrap_or_default())
}

// ── The per-connection execution model (#961 stage A) ────────────────────────
//
// **Characterization, not aspiration.** Every test below pins what this tree
// does *now*, and each one names the stage expected to change its answer. The
// point of writing them this way is that they are live: the model the
// requirement asks for (`#961-C` … `#961-E`) is not what the code does, so a
// suite written against the requirement could only land `#[ignore]`d — and an
// ignored test cannot fail.
//
// What that buys is a flip per stage: when one of these goes red, the stage
// that changed the execution model is named in the failure, and the assertion
// it was holding is the one that stage is responsible for.

/// A request for a brokered read.
///
/// The Server forwards this to the agent that owns the session and waits up to
/// 15s for that agent's answer (`agent_command_with_timeout`), which makes it
/// the one request in this file whose *duration the test controls*: the agent
/// in these tests is the test.
fn capture_preview_request(id: &str, session_id: &str) -> serde_json::Value {
    serde_json::json!({
        "msg_type": "server.session.capture-preview",
        "id": id,
        "timestamp": current_timestamp(),
        "payload": { "session_id": session_id, "lines": 10 },
    })
}

/// A `server.session.attach` request in the requested mode (`p2p` or `relay`).
fn session_attach_request(id: &str, session_id: &str, preferred_mode: &str) -> serde_json::Value {
    serde_json::json!({
        "msg_type": "server.session.attach",
        "id": id,
        "timestamp": current_timestamp(),
        "payload": { "session_id": session_id, "preferred_mode": preferred_mode },
    })
}

/// A server-served query that depends on no agent and no mutation.
fn session_list_request(id: &str) -> serde_json::Value {
    serde_json::json!({
        "msg_type": "server.session.list",
        "id": id,
        "timestamp": current_timestamp(),
        "payload": {},
    })
}

/// An authentication frame, for a connection that may already be authenticated
/// (`server.auth` is idempotent, and answering it again is what makes it usable
/// as an ordered frame a test can place anywhere).
fn auth_request(id: &str) -> serde_json::Value {
    serde_json::json!({
        "msg_type": "server.auth",
        "id": id,
        "timestamp": current_timestamp(),
        "payload": { "auth_token": "test_token" },
    })
}

/// The same for the agent registry.
fn agent_list_request(id: &str) -> serde_json::Value {
    serde_json::json!({
        "msg_type": "server.agent.list",
        "id": id,
        "timestamp": current_timestamp(),
        "payload": {},
    })
}

/// The agent's half of a brokered command: an answer carrying the request id
/// the Server correlates it by. `echo` is what the client sees back, so a test
/// can prove a reply belongs to the request it answers.
fn command_answer(request_id: &str, echo: &str) -> serde_json::Value {
    serde_json::json!({
        "msg_type": "server.agent.command-response",
        "id": format!("answer-{request_id}"),
        "timestamp": current_timestamp(),
        "payload": { "request_id": request_id, "success": true, "echo": echo },
    })
}

/// Read protocol frames until every id in `expected` has arrived, and return
/// those frames in the order they arrived.
///
/// Frames are matched by the id they carry, not by arrival position, and
/// everything else is skipped: an authenticated client is pushed
/// `server.agents.changed` / `server.sessions.changed` as agents and sessions
/// move, and the socket is pinged on the heartbeat cadence. Neither is an
/// answer to anything here.
async fn replies_in_arrival_order(
    ws: &mut TestWs,
    expected: &[&str],
) -> anyhow::Result<Vec<serde_json::Value>> {
    let mut seen: Vec<serde_json::Value> = Vec::new();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);

    while seen.len() < expected.len() {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        anyhow::ensure!(
            !remaining.is_zero(),
            "only {} of {expected:?} arrived before the deadline: {:?}",
            seen.len(),
            ids_of(&seen)
        );
        // `Ok(None)` and `Close` are failures, not things to skip past: a
        // connection that ended cannot deliver the replies still being waited
        // on, and looping on a closed stream would only burn the deadline.
        match tokio::time::timeout(remaining, ws.next()).await {
            Ok(Some(Ok(tokio_tungstenite::tungstenite::Message::Text(text)))) => {
                let parsed: serde_json::Value = serde_json::from_str(&text)?;
                if let Some(id) = parsed.get("id").and_then(serde_json::Value::as_str) {
                    if expected.contains(&id) {
                        seen.push(parsed);
                    }
                }
            }
            Ok(Some(Ok(tokio_tungstenite::tungstenite::Message::Close(frame)))) => {
                anyhow::bail!("connection closed while waiting for {expected:?}: {frame:?}")
            }
            Ok(Some(Ok(_))) => {}
            Ok(Some(Err(e))) => return Err(e.into()),
            Ok(None) => anyhow::bail!("connection closed while waiting for {expected:?}"),
            Err(_) => anyhow::bail!(
                "timed out with {} of {expected:?} arrived: {:?}",
                seen.len(),
                ids_of(&seen)
            ),
        }
    }
    Ok(seen)
}

/// The next capture command the agent is handed, as `(request_id, session)`.
///
/// The request id is the Server's own correlation for the brokered command —
/// the agent answers with it and the Server routes the answer back to whoever
/// asked. `session` is what the client named, which is how a test tells one
/// request's answer from another's at the far end.
async fn next_capture_command(agent: &mut TestWs) -> anyhow::Result<(String, String)> {
    let command = tokio::time::timeout(std::time::Duration::from_secs(30), next_json(agent))
        .await
        .map_err(|_| anyhow::anyhow!("the server never forwarded the capture command"))??;
    let payload = payload_of(&command, "agent.session.capture-preview")?;
    let request_id = payload
        .get("request_id")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("the command carries no request id: {command}"))?
        .to_string();
    let session = payload
        .get("session_name")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_string();
    Ok((request_id, session))
}

/// Assert that no further capture command reaches the agent within `window`.
///
/// The negative half of the query lane's bound, and safe in that direction: it
/// can only go red when a command the lane should have held back is forwarded
/// anyway. Frames that are not capture commands are skipped, because a
/// connection that is open at all carries pings.
async fn no_capture_command_within(
    agent: &mut TestWs,
    window: std::time::Duration,
) -> anyhow::Result<()> {
    let deadline = tokio::time::Instant::now() + window;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Ok(());
        }
        match tokio::time::timeout(remaining, agent.next()).await {
            Ok(Some(Ok(tokio_tungstenite::tungstenite::Message::Text(text)))) => {
                let parsed: serde_json::Value = serde_json::from_str(&text)?;
                anyhow::ensure!(
                    parsed.get("msg_type").and_then(serde_json::Value::as_str)
                        != Some("agent.session.capture-preview"),
                    "the lane forwarded a command while it was full: {parsed}"
                );
            }
            Ok(Some(Ok(_))) => {}
            Ok(Some(Err(e))) => return Err(e.into()),
            Ok(None) => anyhow::bail!("the agent's connection closed"),
            Err(_) => return Ok(()),
        }
    }
}

/// Whether the connection ended within `window`, read from the client's side.
///
/// A close, an EOF and a transport error all count as "the connection is over":
/// they are three spellings of the same fact and which one arrives depends on
/// how the Server dropped the socket. Anything else is a frame the connection
/// was still live enough to send, and is skipped past.
async fn ends_within(client: &mut TestWs, window: std::time::Duration) -> bool {
    let deadline = tokio::time::Instant::now() + window;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return false;
        }
        match tokio::time::timeout(remaining, client.next()).await {
            Ok(Some(Ok(tokio_tungstenite::tungstenite::Message::Close(_)))) | Ok(None) => {
                return true
            }
            Ok(Some(Err(_))) => return true,
            Ok(Some(Ok(_))) => {}
            Err(_) => return false,
        }
    }
}

/// The next reply carrying one of `candidates`, whatever else arrives first.
///
/// The single-frame form of [`replies_in_arrival_order`], for the tests that
/// assert on *which* reply came first rather than on the set. It is deliberately
/// not built on that helper: waiting for a set means waiting for its last
/// member, and the answer to "which came first" must not require the second one
/// to be there.
async fn next_reply(
    client: &mut TestWs,
    candidates: &[&str],
    within: std::time::Duration,
) -> anyhow::Result<serde_json::Value> {
    let deadline = tokio::time::Instant::now() + within;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        anyhow::ensure!(
            !remaining.is_zero(),
            "no reply among {candidates:?} arrived within {within:?}"
        );
        match tokio::time::timeout(remaining, client.next()).await {
            Ok(Some(Ok(tokio_tungstenite::tungstenite::Message::Text(text)))) => {
                let parsed: serde_json::Value = serde_json::from_str(&text)?;
                let named = parsed
                    .get("id")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|id| candidates.contains(&id));
                if named {
                    return Ok(parsed);
                }
            }
            Ok(Some(Ok(tokio_tungstenite::tungstenite::Message::Close(frame)))) => {
                anyhow::bail!("connection closed while waiting for {candidates:?}: {frame:?}")
            }
            Ok(Some(Ok(_))) => {}
            Ok(Some(Err(e))) => return Err(e.into()),
            Ok(None) => anyhow::bail!("connection closed while waiting for {candidates:?}"),
            Err(_) => anyhow::bail!("no reply among {candidates:?} arrived within {within:?}"),
        }
    }
}

/// The ids of a set of frames, in order.
fn ids_of(frames: &[serde_json::Value]) -> Vec<String> {
    frames
        .iter()
        .filter_map(|frame| frame.get("id").and_then(serde_json::Value::as_str))
        .map(str::to_string)
        .collect()
}

/// A request that waits on an agent does **not** hold the connection it arrived
/// on: an independent query is answered while the slow one is still unanswered.
///
/// This is stage A's `a_slow_command_holds_the_connection_it_arrived_on` with
/// its assertion flipped, and `#961-C` — the Server query lane — is the stage it
/// named. The mechanism paragraph of the old doc comment is the one that
/// changed: `handle_ws_stream` still reads one frame at a time, but a read-only
/// unit is no longer awaited inline. It is admitted to the connection's query
/// lane and run on its own task, so the next frame is read while the capture is
/// outstanding. Both requests here are read-only, which is what the lane is for.
///
/// What makes the flip *deterministic* is the sequencing rather than the clock:
/// the agent does not answer the capture until the list has been read back, so
/// "the list was served while the capture had no answer at all" is a statement
/// about what the Server dispatched, not about how fast anything ran. A tree
/// that awaits the handler inline cannot produce that reply — it has not read
/// the frame — which is what the mutation check for this test does.
///
/// The *order* the two replies arrive in is not asserted as a property of the
/// machine: replies to two queries are ordered by completion, and here that
/// order is the test holding the agent quiet (`#961`: correlated by id, not by
/// arrival position).
#[tokio::test]
async fn a_slow_query_does_not_hold_the_connection_it_arrived_on() -> anyhow::Result<()> {
    let (_db_dir, addr, _handle) = start_ownership_server("test_ws_query_lane.db").await?;

    let mut agent = connect_agent(addr, "a1").await?;
    let mut client = connect_client(addr).await?;

    // The slow one goes first, and stays unanswered: the Server is inside that
    // request until the test lets the agent speak.
    send_json(&mut client, capture_preview_request("slow-1", "a1:dev")).await?;
    let (request_id, _) = next_capture_command(&mut agent).await?;

    // The fast, independent one — written while the slow one is outstanding.
    send_json(&mut client, session_list_request("fast-1")).await?;

    // The witness: the *first* answer on the connection is the list's, while
    // the capture has no answer at all — the agent has not spoken, so a reply
    // for `fast-1` cannot exist unless that frame was read and dispatched behind
    // the capture. Both ids are candidates so that whichever answer the Server
    // produces first is the one the failure names: the serial tree, which never
    // reads the fast frame at all, fails this wait for both of them.
    let fast = next_reply(
        &mut client,
        &["fast-1", "slow-1"],
        std::time::Duration::from_secs(10),
    )
    .await?;
    assert_eq!(
        fast["id"],
        serde_json::json!("fast-1"),
        "the independent list was not the first answer — the slow capture held the \
         connection it arrived on: {fast}"
    );
    assert_eq!(fast["msg_type"], "server.session.list");
    anyhow::ensure!(
        fast["payload"]["sessions"].is_array(),
        "the fast reply is not a session list: {fast}"
    );

    // Now the agent answers the capture — and it comes back to its own id, with
    // its own answer, however long it was held.
    send_json(&mut agent, command_answer(&request_id, "slow-1-answered")).await?;
    let slow = next_reply(&mut client, &["slow-1"], std::time::Duration::from_secs(10)).await?;
    assert_eq!(
        slow["payload"]["echo"],
        serde_json::json!("slow-1-answered"),
        "the capture's answer came back under the capture's id"
    );
    Ok(())
}

/// Two queries waiting on the *same* agent run at the same time.
///
/// The witness is positive and needs no window: the agent is handed the second
/// capture command while it has not answered the first. That cannot happen
/// unless the second request was read and dispatched while the first was still
/// in flight — the same mechanism as the test above, observed from the agent's
/// side instead of the client's, and impossible in stage A's tree for the same
/// reason.
///
/// The answers are sent back in reverse order, so the replies cannot be matched
/// by arrival: each one has to carry the answer to the request it answers, which
/// is `#961`'s "response correlated by id, not by completion order".
#[tokio::test]
async fn two_queries_waiting_on_an_agent_run_at_the_same_time() -> anyhow::Result<()> {
    let (_db_dir, addr, _handle) = start_ownership_server("test_ws_query_overlap.db").await?;

    let mut agent = connect_agent(addr, "a1").await?;
    let mut client = connect_client(addr).await?;

    send_json(&mut client, capture_preview_request("slow-1", "a1:dev-1")).await?;
    send_json(&mut client, capture_preview_request("slow-2", "a1:dev-2")).await?;

    // Both commands, with neither answered: the second arriving at all is the
    // proof of overlap.
    let (first_id, first_name) = next_capture_command(&mut agent).await?;
    let (second_id, second_name) = next_capture_command(&mut agent).await?;
    assert_eq!(
        (first_name.as_str(), second_name.as_str()),
        ("dev-1", "dev-2"),
        "the commands reached the agent in the order the client wrote them"
    );

    // Answered in reverse: completion order and arrival order are now different
    // from each other, and the ids are the only thing that can sort them out.
    send_json(&mut agent, command_answer(&second_id, "dev-2-answered")).await?;
    send_json(&mut agent, command_answer(&first_id, "dev-1-answered")).await?;

    let replies = replies_in_arrival_order(&mut client, &["slow-1", "slow-2"]).await?;
    let echo_of = |id: &str| {
        replies
            .iter()
            .find(|reply| reply["id"] == serde_json::json!(id))
            .map(|reply| reply["payload"]["echo"].clone())
            .unwrap_or_default()
    };
    assert_eq!(echo_of("slow-1"), serde_json::json!("dev-1-answered"));
    assert_eq!(echo_of("slow-2"), serde_json::json!("dev-2-answered"));
    Ok(())
}

/// The lane's bound is real and its refusal is explicit (`#4433`).
///
/// This is `#961`'s "concurrency upper bound" test for the Server — the
/// requirement's goal is that a task count must not grow with a message count.
/// Five requests against a lane of two, with an agent that answers nothing:
/// exactly two commands exist to be forwarded, and the assertion that no third
/// arrives is what the bound *is*. The reader is not parked, though: the three
/// frames past the bound are answered `overloaded` before they are accepted.
///
/// Every request still gets exactly one reply, correlated to its own id: the
/// two admitted ones carry the agent's echo, the three refused ones carry the
/// explicit overload. A bound that silently dropped the overflow would show up
/// as a missing id.
#[tokio::test]
async fn the_query_lane_refuses_past_its_bound_and_settles() -> anyhow::Result<()> {
    const BOUND: usize = 2;
    const REQUESTS: usize = 5;

    let (_db_dir, addr, _handle) =
        start_ownership_server_with_queries("test_ws_query_bound.db", BOUND).await?;

    let mut agent = connect_agent(addr, "a1").await?;
    let mut client = connect_client(addr).await?;

    let ids: Vec<String> = (0..REQUESTS).map(|n| format!("q-{n}")).collect();
    for (n, id) in ids.iter().enumerate() {
        send_json(
            &mut client,
            capture_preview_request(id, &format!("a1:dev-{n}")),
        )
        .await?;
    }

    // The lane's worth, and nothing beyond it.
    let mut forwarded = Vec::new();
    for _ in 0..BOUND {
        forwarded.push(next_capture_command(&mut agent).await?);
    }
    no_capture_command_within(&mut agent, std::time::Duration::from_millis(500)).await?;

    // Answering the admitted requests lets the connection settle. The order the
    // answers go back in is deliberately not the order the commands arrived.
    for (request_id, name) in forwarded.iter().rev() {
        send_json(&mut agent, command_answer(request_id, name)).await?;
    }

    let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
    let replies = replies_in_arrival_order(&mut client, &refs).await?;
    let mut echoed = 0;
    let mut refused = 0;
    for reply in &replies {
        if reply["payload"]["error"] == "overloaded" {
            refused += 1;
            continue;
        }
        let id = reply["id"].as_str().unwrap_or_default();
        let session = id.trim_start_matches("q-");
        assert_eq!(
            reply["payload"]["echo"],
            serde_json::json!(format!("dev-{session}")),
            "reply `{id}` carries the answer to another request: {reply}"
        );
        echoed += 1;
    }
    assert_eq!(echoed, BOUND, "the admitted requests did not all echo");
    assert_eq!(
        refused,
        REQUESTS - BOUND,
        "the requests past the bound were not all refused explicitly"
    );
    Ok(())
}

/// An independent mutation is not held behind a slow query either.
///
/// The same mechanism as the tests above, seen through a frame that is *not*
/// read-only: a mutation is serial with the connection's other ordered frames,
/// but not ordered against the queries in flight, so the agent is renamed and
/// the client is answered while the capture still has no answer.
///
/// A mutation cannot depend on a query — queries have no effects — which is what
/// makes not waiting for them safe. The frame that *would* have to wait is one
/// that takes effect on the connection itself, and those are the ordered ones.
#[tokio::test]
async fn a_mutation_is_not_held_behind_a_slow_query() -> anyhow::Result<()> {
    let (_db_dir, addr, _handle) = start_ownership_server("test_ws_query_mutation.db").await?;

    let mut agent = connect_agent(addr, "a1").await?;
    let mut client = connect_client(addr).await?;

    send_json(&mut client, capture_preview_request("slow-1", "a1:dev")).await?;
    let (request_id, _) = next_capture_command(&mut agent).await?;

    send_json(
        &mut client,
        serde_json::json!({
            "msg_type": "server.agent.rename",
            "id": "rename-1",
            "timestamp": current_timestamp(),
            "payload": { "agent_id": "a1", "display_name": "Renamed" },
        }),
    )
    .await?;

    // The first answer on the connection has to be the rename's: the capture is
    // unanswered, so its reply cannot be the one that overtook it, which is what
    // makes this an assertion about dispatch rather than about speed.
    let renamed = next_reply(
        &mut client,
        &["rename-1", "slow-1"],
        std::time::Duration::from_secs(10),
    )
    .await?;
    assert_eq!(
        renamed["id"],
        serde_json::json!("rename-1"),
        "the rename was not answered while the capture was outstanding: {renamed}"
    );
    let payload = payload_of(&renamed, "server.agent.rename")?;
    assert_eq!(
        payload["success"],
        serde_json::json!(true),
        "the rename was refused: {payload}"
    );
    assert_eq!(payload["agent"]["agent_id"], serde_json::json!("a1"));

    // And the capture still comes back to its own id once the agent speaks.
    send_json(&mut agent, command_answer(&request_id, "slow-1-answered")).await?;
    let slow = replies_in_arrival_order(&mut client, &["slow-1"]).await?;
    assert_eq!(
        slow[0]["payload"]["echo"],
        serde_json::json!("slow-1-answered")
    );
    Ok(())
}

/// A slow operation does not hold the connection open: a close ends it while the
/// query it abandoned is still unanswered.
///
/// `#961`'s second Server criterion names close explicitly, and this is the one
/// frame the ordered lane's barrier deliberately does not cover — nothing read
/// after a close can depend on a query, and waiting for one is how a connection
/// ends up refusing to end.
///
/// The query here is never answered, so what separates the two behaviours is not
/// a race but the query's own timeout: a Server that ended the connection where
/// the close was read ends it at once, and one that made the close wait for the
/// query ends it only after that query gives up (15 s, stated by the capture
/// contract, three times the window below). The window is therefore a margin
/// against a *stated* timeout rather than a budget on the machine.
///
/// **Two things this test cannot assert, both measured.** The client cannot read
/// the reply to the query it abandoned: after sending a close frame its own
/// state machine is closing what it receives, and what it actually saw here was
/// an RST — so "the query was not finished off behind the close" is not
/// observable from this side. And a frame written on the *agent's* connection
/// does not order against one written on the client's, so a test that answered
/// the capture after closing found the answer had already been processed.
///
/// The terminal stall grace is shortened so the writer's own teardown — a
/// separate question this test is not about, and one where the Server currently
/// waits out the grace before it is aborted — does not dominate the window.
#[tokio::test]
async fn a_slow_query_does_not_hold_the_connection_open() -> anyhow::Result<()> {
    let (_db_dir, addr, _handle) =
        start_ownership_server_with_grace("test_ws_query_close.db", 1).await?;

    let mut agent = connect_agent(addr, "a1").await?;
    let mut client = connect_client(addr).await?;

    // A query the agent will never answer: it is outstanding for the whole of
    // the test, so nothing but the close can end the connection.
    send_json(&mut client, capture_preview_request("slow-1", "a1:dev")).await?;
    let (_request_id, _) = next_capture_command(&mut agent).await?;

    let started = tokio::time::Instant::now();
    send_frame(
        &mut client,
        tokio_tungstenite::tungstenite::Message::Close(None),
    )
    .await?;

    assert!(
        ends_within(&mut client, std::time::Duration::from_secs(30)).await,
        "the connection was still open {:?} after a close frame, with a query the agent \
         has not answered in flight: the close was queued behind it (that query gives up \
         after 15s)",
        started.elapsed()
    );
    Ok(())
}

/// An ordered frame takes effect — and is answered — after the queries read
/// before it.
///
/// This is the barrier in front of the `Ordered` lane, pinned with the timing
/// taken out of it. The auth is written while a capture is outstanding and
/// unanswered, and the witness is that its reply does *not* arrive until the
/// capture's does: an ordered frame is applied once everything read before it has
/// finished, which is what keeps authentication, registration and the mode
/// transitions deterministic on a connection that is no longer serial.
///
/// Stage A's guard below (`before / auth / after`) pins the same rule in the
/// direction that needs no help — the frames are written back to back — but it
/// is a *race* without the barrier: the refusal is fast, so the assertion
/// usually holds even when the auth overtook it. Here the query in front of the
/// auth is held open by the test, so "the auth's reply came second" is a
/// property of the Server rather than of the scheduler.
#[tokio::test]
async fn an_ordered_frame_is_applied_after_the_queries_read_before_it() -> anyhow::Result<()> {
    let (_db_dir, addr, _handle) = start_ownership_server("test_ws_ordered_barrier.db").await?;

    let mut agent = connect_agent(addr, "a1").await?;
    let mut client = connect_client(addr).await?;

    send_json(&mut client, capture_preview_request("slow-1", "a1:dev")).await?;
    let (request_id, _) = next_capture_command(&mut agent).await?;

    // The ordered frame, written behind an unanswered query.
    send_json(&mut client, auth_request("auth-2")).await?;
    no_reply_for(&mut client, "auth-2", std::time::Duration::from_millis(500)).await?;

    // The query finishes, and the ordered frame follows it rather than
    // overtaking it.
    send_json(&mut agent, command_answer(&request_id, "slow-1-answered")).await?;
    let replies = replies_in_arrival_order(&mut client, &["slow-1", "auth-2"]).await?;
    assert_eq!(
        ids_of(&replies),
        vec!["slow-1".to_string(), "auth-2".to_string()],
        "the ordered frame was applied before the query read ahead of it"
    );
    assert_eq!(
        payload_of(&replies[1], "server.auth")?["status"],
        serde_json::json!("success")
    );
    Ok(())
}

/// Authentication is ordered before the frames that depend on it.
///
/// Three frames are written back to back and never waited on: a session list
/// *before* authenticating, the auth itself, and the same list again. The
/// answers come back in that order, the first refused and the third served —
/// which is only possible if each frame was handled to completion before the
/// next was read.
///
/// **Must not flip.** `#961-C` keeps auth on the connection-ordered lane for
/// exactly this reason. If this goes red while a query lane is being opened, a
/// message a later message depends on has been moved into the parallel
/// executor.
#[tokio::test]
async fn authentication_takes_effect_for_the_next_frame_on_the_connection() -> anyhow::Result<()> {
    let (_db_dir, addr, _handle) = start_ownership_server("test_ws_auth_ordering.db").await?;

    // Connected raw, not through `connect_client`: this test is about what
    // happens when the frames are *not* separated by a response.
    let (mut client, _) = connect_async(format!("ws://{addr}")).await?;

    send_json(&mut client, session_list_request("before-1")).await?;
    send_json(
        &mut client,
        serde_json::json!({
            "msg_type": "server.auth",
            "id": "auth-2",
            "timestamp": current_timestamp(),
            "payload": { "auth_token": "test_token" },
        }),
    )
    .await?;
    send_json(&mut client, session_list_request("after-3")).await?;

    let replies = replies_in_arrival_order(&mut client, &["before-1", "auth-2", "after-3"]).await?;

    assert_eq!(
        ids_of(&replies),
        vec![
            "before-1".to_string(),
            "auth-2".to_string(),
            "after-3".to_string()
        ],
        "the connection's frames were not handled in order"
    );
    assert_eq!(
        replies[0]["payload"]["message"],
        serde_json::json!("Not authenticated"),
        "a request written before the auth must be refused by it"
    );
    assert_eq!(
        replies[1]["payload"]["status"],
        serde_json::json!("success")
    );
    anyhow::ensure!(
        replies[2]["payload"]["sessions"].is_array(),
        "the list written after the auth was not served: {}",
        replies[2]
    );
    Ok(())
}

/// An agent's registration is ordered before the state that agent reports.
///
/// The heartbeat is written immediately behind the registration, on the same
/// connection and never separated by a response, and carries
/// `session_count: 7`. That number is the witness: `handle_control_heartbeat`
/// refuses a heartbeat from a connection that has not registered
/// (`bound_agent_id`), and a payload `agent_id` is checked against the identity
/// the connection registered with — so a heartbeat *reordered ahead of* the
/// registration is dropped silently, and 7 never reaches the registry.
///
/// The registry is read from a second connection, so the value is polled
/// rather than awaited: what is being asserted is that the heartbeat was
/// applied under the identity its own connection established, and that is a
/// settled fact the moment it appears. The failure it catches is an *absent*
/// value, never a late one — which is why the deadline is generous and the
/// check is not a latency budget.
///
/// **Must not flip.** Same lane as the test above; an agent registering is the
/// control-lane case the requirement names first.
#[tokio::test]
async fn registration_is_ordered_before_the_state_the_agent_reports() -> anyhow::Result<()> {
    let (_db_dir, addr, _handle) = start_ownership_server("test_ws_register_ordering.db").await?;

    let (mut agent, _) = connect_async(format!("ws://{addr}")).await?;
    send_json(
        &mut agent,
        serde_json::json!({
            "msg_type": "server.agent.register",
            "id": "register-1",
            "timestamp": current_timestamp(),
            "payload": register_payload("a1"),
        }),
    )
    .await?;
    send_json(
        &mut agent,
        serde_json::json!({
            "msg_type": "control.heartbeat",
            "id": "heartbeat-2",
            "timestamp": current_timestamp(),
            "payload": {
                "agent_id": "a1",
                "status": "online",
                "session_count": 7,
                "active_sessions": 2,
            },
        }),
    )
    .await?;

    let mut client = connect_client(addr).await?;
    // Coverage instrumentation plus parallel integration tests can make the
    // registry catch up slowly; the assertion is ordering, not latency.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
    let mut attempt = 0usize;

    loop {
        let probe_id = format!("probe-{attempt}");
        attempt += 1;
        send_json(&mut client, agent_list_request(&probe_id)).await?;
        let replies = replies_in_arrival_order(&mut client, &[&probe_id]).await?;
        let agents = replies[0]["payload"]["agents"]
            .as_array()
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("not an agent list: {}", replies[0]))?;
        let listed = agents
            .iter()
            .find(|a| a["agent_id"] == serde_json::json!("a1"))
            .cloned()
            .unwrap_or(serde_json::Value::Null);

        if listed["session_count"] == serde_json::json!(7) {
            return Ok(());
        }
        anyhow::ensure!(
            tokio::time::Instant::now() < deadline,
            "the heartbeat behind the registration never reached the registry \
             (last seen: {listed}) — the registration was not in effect when it \
             was handled"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

// ── The keyed mutation lane (#961 stage E) ──────────────────────────────────
//
// Two mutations of one resource are ordered against each other and two of
// different resources are not — the "same session, FIFO" and "different keys,
// parallel" pair of `#961`'s success criteria, read from the agent's side.
//
// The instrument is the agent's own connection, and that is what makes these
// tests sound rather than lucky: every command the Server brokers to an agent
// is written on *one* socket, so "the kill had not reached the agent yet" is a
// statement about the Server's dispatch order and not about two sockets racing.
// The agent here is the test, so a command is delivered when the test says so.

/// `server.session.create` as a client sends it.
fn session_create_request(id: &str, agent_id: &str, name: &str) -> serde_json::Value {
    serde_json::json!({
        "msg_type": "server.session.create",
        "id": id,
        "timestamp": current_timestamp(),
        "payload": { "agent_id": agent_id, "name": name },
    })
}

/// `server.session.kill` as a client sends it, naming the session the way the
/// registry does — which is the spelling the key lane has to agree with
/// `create`'s on.
fn session_kill_request(id: &str, session_id: &str) -> serde_json::Value {
    serde_json::json!({
        "msg_type": "server.session.kill",
        "id": id,
        "timestamp": current_timestamp(),
        "payload": { "session_id": session_id },
    })
}

/// The agent's answer to a brokered command, under the request id it answers.
///
/// Generic rather than an echo, because the commands in this section are
/// *mutations*: `session.create` reads `success` and `session_name` off the
/// answer and registers the session with them, so a test that echoed something
/// else would be answering a different question than the handler asked.
fn command_response(request_id: &str, payload: serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "msg_type": "server.agent.command-response",
        "id": format!("answer-{request_id}"),
        "timestamp": current_timestamp(),
        "payload": payload,
    })
}

/// The next command of `wire` the agent is handed, with its request id.
///
/// Frames that are not that command are skipped: a registered agent's
/// connection carries the Server's own pings, and the question here is only
/// whether the brokered command arrived.
async fn next_command(
    agent: &mut TestWs,
    wire: &str,
) -> anyhow::Result<(String, serde_json::Value)> {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        anyhow::ensure!(
            !remaining.is_zero(),
            "the agent was never handed a {wire} command"
        );
        match tokio::time::timeout(remaining, agent.next()).await {
            Ok(Some(Ok(tokio_tungstenite::tungstenite::Message::Text(text)))) => {
                let parsed: serde_json::Value = serde_json::from_str(&text)?;
                if parsed.get("msg_type").and_then(serde_json::Value::as_str) == Some(wire) {
                    let payload = parsed
                        .get("payload")
                        .cloned()
                        .unwrap_or(serde_json::Value::Null);
                    let request_id = payload
                        .get("request_id")
                        .and_then(serde_json::Value::as_str)
                        .ok_or_else(|| anyhow::anyhow!("{wire} carries no request id: {parsed}"))?
                        .to_string();
                    return Ok((request_id, payload));
                }
            }
            Ok(Some(Ok(_))) => {}
            Ok(Some(Err(e))) => return Err(e.into()),
            Ok(None) => anyhow::bail!("the agent's connection closed while waiting for {wire}"),
            Err(_) => anyhow::bail!("the agent was never handed a {wire} command"),
        }
    }
}

/// Fail if a command of `wire` reaches the agent within `window`.
///
/// The negative half of the ordering claim below, and safe in that direction:
/// it can only go red when a command the lane should have held back is
/// forwarded anyway. Frames that are not that command are skipped, because a
/// registered agent's connection carries the Server's own pings.
async fn no_command_within(
    agent: &mut TestWs,
    wire: &str,
    window: std::time::Duration,
) -> anyhow::Result<()> {
    let deadline = tokio::time::Instant::now() + window;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Ok(());
        }
        match tokio::time::timeout(remaining, agent.next()).await {
            Ok(Some(Ok(tokio_tungstenite::tungstenite::Message::Text(text)))) => {
                let parsed: serde_json::Value = serde_json::from_str(&text)?;
                anyhow::ensure!(
                    parsed.get("msg_type").and_then(serde_json::Value::as_str) != Some(wire),
                    "the agent was handed a {wire} while an earlier mutation of the same \
                     session was still running: {parsed}"
                );
            }
            Ok(Some(Ok(_))) => {}
            Ok(Some(Err(e))) => return Err(e.into()),
            Ok(None) => anyhow::bail!("the agent's connection closed"),
            Err(_) => return Ok(()),
        }
    }
}

/// Wait until the Server has *read* everything the client wrote before this
/// call, by waiting for an answer to a frame written after it.
///
/// A query written behind a mutation is read by the same reader, in order, so
/// its reply is proof that the frames before it were read — which is what turns
/// the negative assertions above from "nothing happened yet" into "nothing
/// happened although the Server had the frame in hand". The query's own answer
/// rides the query lane, which is what makes it a synchronized observation of
/// the *reader* rather than of the mutation it is behind.
async fn reader_caught_up(client: &mut TestWs, id: &str) -> anyhow::Result<()> {
    send_json(client, session_list_request(id)).await?;
    replies_in_arrival_order(client, &[id]).await?;
    Ok(())
}

/// Two mutations of one session reach the agent one at a time, in the order the
/// client wrote them.
///
/// A `kill` followed by another mutation of the same session is the ordering
/// `#961` calls out by name ("同一 resource mutation 有 FIFO/等价确定性
/// guarantee"), and it is the one that matters most: run independently, the
/// second mutation's side effect can land before the first's, and the session
/// that survives is whichever task won a scheduling race.
///
/// The witness is on the agent's connection, where both commands travel: the
/// second mutation is written while the first is unanswered, and it must not be
/// handed to the agent until the first is answered. `reader_caught_up` first
/// makes sure the Server has the second mutation in hand, so the wait is a
/// statement about the lane rather than about the socket.
///
/// The session is reported by the agent *first*, and that is not decoration:
/// without it, a `kill` for a session the registry does not know is refused
/// before it reaches a lane, and this test would be measuring the registry
/// rather than the dispatch. (Measured: an earlier version of this test drove
/// `create` → `kill` and the second command never reached the agent under *any*
/// implementation — the kill was refused with "Session not found" — so the
/// negative assertion below could not fail, which is not an assertion at all.)
///
/// **This is the Server's half of stage A's
/// `mutations_for_one_session_are_not_ordered`** — the other half is on the
/// agent's central connection, which is the path the Server's own mutation
/// travels next, and the two flipped together.
#[tokio::test]
async fn mutations_of_one_session_are_ordered() -> anyhow::Result<()> {
    let (_db_dir, addr, _handle) = start_ownership_server("test_ws_key_lane_order.db").await?;

    let mut agent = connect_agent(addr, "a1").await?;
    let mut client = connect_client(addr).await?;

    // The session exists, reported the way an agent reports one.
    send_json(&mut agent, session_update("a1", "s1")).await?;
    wait_for_session(&mut client, "a1:s1").await?;

    // The first mutation, with no answer.
    send_json(&mut client, session_kill_request("kill-1", "a1:s1")).await?;
    let (kill_request, _) = next_command(&mut agent, "agent.session.kill").await?;

    // The second mutation for the same session, written behind it. A create is
    // a keyed mutation that reaches the agent on its own wire; it is not the
    // first mutation's wire, so the negative assertion below can tell them
    // apart.
    send_json(&mut client, session_create_request("create-2", "a1", "s1")).await?;
    reader_caught_up(&mut client, "sync-3").await?;

    no_command_within(
        &mut agent,
        "agent.session.create",
        std::time::Duration::from_millis(300),
    )
    .await?;

    // Answering the kill frees the session's queue, and the create is admitted.
    send_json(
        &mut agent,
        command_response(
            &kill_request,
            serde_json::json!({ "request_id": kill_request, "success": true }),
        ),
    )
    .await?;
    let (apply_request, _) = next_command(&mut agent, "agent.session.create").await?;
    send_json(
        &mut agent,
        command_response(
            &apply_request,
            serde_json::json!({
                "request_id": apply_request,
                "success": true,
                "session_name": "s1",
            }),
        ),
    )
    .await?;

    // And the client sees the two answers in the order it asked: the mutation's
    // reply cannot overtake the one read before it.
    let replies = replies_in_arrival_order(&mut client, &["kill-1", "create-2"]).await?;
    assert_eq!(
        ids_of(&replies),
        vec!["kill-1".to_string(), "create-2".to_string()],
        "the session's mutations were answered out of order"
    );
    assert_eq!(
        payload_of(&replies[0], "server.session.kill")?["success"],
        serde_json::json!(true)
    );
    assert_eq!(
        payload_of(&replies[1], "server.session.create")?["session_id"],
        serde_json::json!("a1:s1")
    );
    Ok(())
}

/// Two sessions' mutations do not wait for each other.
///
/// The witness is positive and needs no window: the agent is handed the second
/// session's create while the first session's has no answer at all. A lane that
/// serialised every mutation — one queue, whatever the key — could not produce
/// that command, which is `#961`'s "不同 resource keys 可以并行" read from the
/// side that can see it.
#[tokio::test]
async fn mutations_for_different_sessions_run_at_the_same_time() -> anyhow::Result<()> {
    let (_db_dir, addr, _handle) = start_ownership_server("test_ws_key_lane_parallel.db").await?;

    let mut agent = connect_agent(addr, "a1").await?;
    let mut client = connect_client(addr).await?;

    send_json(&mut client, session_create_request("create-1", "a1", "s1")).await?;
    let (first_request, _) = next_command(&mut agent, "agent.session.create").await?;

    send_json(&mut client, session_create_request("create-2", "a1", "s2")).await?;
    let (second_request, second_payload) = next_command(&mut agent, "agent.session.create").await?;
    assert_eq!(
        second_payload["name"],
        serde_json::json!("s2"),
        "the second create was not the one handed over"
    );
    assert_ne!(first_request, second_request);

    // Both answered, and both answers reach their own client.
    for (request, name) in [(&first_request, "s1"), (&second_request, "s2")] {
        send_json(
            &mut agent,
            command_response(
                request,
                serde_json::json!({
                    "request_id": request,
                    "success": true,
                    "session_name": name,
                }),
            ),
        )
        .await?;
    }

    let replies = replies_in_arrival_order(&mut client, &["create-1", "create-2"]).await?;
    for (reply, name) in replies.iter().zip(["s1", "s2"]) {
        let payload = payload_of(reply, "server.session.create")?;
        assert_eq!(
            payload["session_id"],
            serde_json::json!(format!("a1:{name}")),
            "a create's answer came back under another session's id: {reply}"
        );
    }
    Ok(())
}

/// An ordered frame is applied after the mutations read before it.
///
/// The barrier in front of `ExecutionPolicy::Ordered` covers both lanes, and
/// this is the half stage C could not have: `session.attach` must not be
/// attempted while the `session.create` it is about is still queued, and an
/// `auth` written behind a mutation must not be applied ahead of it.
///
/// The witness is the same one the query-lane version uses, with the mutation
/// in the place of the query: the auth is written while the create is
/// unanswered, and its reply cannot arrive before the create's. A reader that
/// drained only the query lane would apply and answer the auth immediately —
/// the create has no answer for the whole of that window — and the order of the
/// two replies is what says which happened.
#[tokio::test]
async fn an_ordered_frame_is_applied_after_the_mutations_read_before_it() -> anyhow::Result<()> {
    let (_db_dir, addr, _handle) = start_ownership_server("test_ws_key_barrier.db").await?;

    let mut agent = connect_agent(addr, "a1").await?;
    let mut client = connect_client(addr).await?;

    send_json(&mut client, session_create_request("create-1", "a1", "s1")).await?;
    let (create_request, _) = next_command(&mut agent, "agent.session.create").await?;

    // An ordered frame — authentication — written behind a mutation with no
    // answer. `server.auth` is idempotent, which is what makes it usable here:
    // the connection is already authenticated, so what the frame's *reply*
    // proves is when it was applied rather than whether it was accepted.
    send_json(&mut client, auth_request("auth-2")).await?;
    no_reply_for(&mut client, "auth-2", std::time::Duration::from_millis(500)).await?;

    send_json(
        &mut agent,
        command_response(
            &create_request,
            serde_json::json!({
                "request_id": create_request,
                "success": true,
                "session_name": "s1",
            }),
        ),
    )
    .await?;

    let replies = replies_in_arrival_order(&mut client, &["create-1", "auth-2"]).await?;
    assert_eq!(
        ids_of(&replies),
        vec!["create-1".to_string(), "auth-2".to_string()],
        "the ordered frame was applied ahead of the mutation read before it"
    );
    Ok(())
}

/// Two clients mutating one session are ordered against each other.
///
/// The other half of `mutations_of_one_session_are_ordered`, and the one
/// `#961`'s review found missing: the key lane is the *runtime's*, not the
/// connection's, so "the same session" means the same session however many
/// sockets name it. The instrument is the one the section above explains — the
/// agent is the test, so a command reaching it is a fact this test owns rather
/// than a race to observe.
///
/// The first client's `kill` is brokered and never answered, which parks the
/// session's key for as long as the test stays silent. The second client's
/// create for that same session is written on another socket and must not
/// reach the agent until the kill is answered. With a lane per connection — what
/// this was — the second client's frame goes straight through: its connection has
/// its own map, its own worker, and no idea that anyone else is mutating `a1:s1`.
#[tokio::test]
async fn mutations_of_one_session_are_ordered_across_connections() -> anyhow::Result<()> {
    let (_db_dir, addr, _handle) = start_ownership_server("test_ws_key_lane_across.db").await?;

    let mut agent = connect_agent(addr, "a1").await?;
    let mut first = connect_client(addr).await?;
    let mut second = connect_client(addr).await?;

    // The session exists, reported the way an agent reports one. Without it a
    // `kill` is refused before it reaches a lane and the negative assertion
    // below would be measuring the registry — see the single-connection test.
    send_json(&mut agent, session_update("a1", "s1")).await?;
    wait_for_session(&mut first, "a1:s1").await?;

    // The first client's mutation, with no answer.
    send_json(&mut first, session_kill_request("kill-1", "a1:s1")).await?;
    let (kill_request, _) = next_command(&mut agent, "agent.session.kill").await?;

    // The second client's mutation of that same session, on its own connection —
    // and a query written behind it on that same connection, so the Server is
    // known to have *read* it. That is what makes the wait below a statement
    // about the lane rather than about the other client's socket.
    send_json(&mut second, session_create_request("create-2", "a1", "s1")).await?;
    reader_caught_up(&mut second, "sync-3").await?;

    no_command_within(
        &mut agent,
        "agent.session.create",
        std::time::Duration::from_millis(300),
    )
    .await?;

    // Answering the kill frees the session's queue, and the other client's
    // mutation is admitted.
    send_json(
        &mut agent,
        command_response(
            &kill_request,
            serde_json::json!({ "request_id": kill_request, "success": true }),
        ),
    )
    .await?;
    let (apply_request, _) = next_command(&mut agent, "agent.session.create").await?;
    send_json(
        &mut agent,
        command_response(
            &apply_request,
            serde_json::json!({
                "request_id": apply_request,
                "success": true,
                "session_name": "s1",
            }),
        ),
    )
    .await?;

    // Both clients are answered, each on its own connection.
    let first_replies = replies_in_arrival_order(&mut first, &["kill-1"]).await?;
    assert_eq!(
        payload_of(&first_replies[0], "server.session.kill")?["success"],
        serde_json::json!(true)
    );
    let second_replies = replies_in_arrival_order(&mut second, &["create-2"]).await?;
    assert_eq!(
        payload_of(&second_replies[0], "server.session.create")?["session_id"],
        serde_json::json!("a1:s1")
    );
    Ok(())
}

/// The commands of `wire` the agent is handed before they stop coming.
///
/// The flood below reaches a bound that is never released, so the commands stop
/// arriving and the end of the flood is "nothing more for `quiet`". A total
/// ceiling keeps a connection that answers everything forever from parking this
/// test instead of failing it.
async fn commands_until_quiet(
    agent: &mut TestWs,
    wire: &str,
    quiet: std::time::Duration,
) -> anyhow::Result<Vec<serde_json::Value>> {
    let ceiling = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
    let mut seen = Vec::new();
    loop {
        anyhow::ensure!(
            tokio::time::Instant::now() < ceiling,
            "the agent was still being handed {wire} commands after 20s: {seen:?}"
        );
        match tokio::time::timeout(quiet, agent.next()).await {
            Ok(Some(Ok(tokio_tungstenite::tungstenite::Message::Text(text)))) => {
                let parsed: serde_json::Value = serde_json::from_str(&text)?;
                if parsed.get("msg_type").and_then(serde_json::Value::as_str) == Some(wire) {
                    seen.push(parsed.get("payload").cloned().unwrap_or_default());
                }
            }
            Ok(Some(Ok(_))) => {}
            Ok(Some(Err(e))) => return Err(e.into()),
            Ok(None) => anyhow::bail!("the agent's connection closed while counting {wire}"),
            Err(_) => return Ok(seen),
        }
    }
}

/// A client that names many distinct resources gets a worker for a bounded
/// number of them.
///
/// `#961`'s review, finding 3: "Server and Agent P2P still have unbounded
/// unique-key worker growth ... 100000 unique keys x one worker ... bounded per
/// key, but not globally bounded per connection". The bound tests in this file
/// repeat work for *one* key, which is the shape that missed it; this is the
/// flood — forty session creates, forty distinct names, forty keys — and the
/// instrument is the agent's connection, where every brokered command is visible
/// and no answer is ever given.
///
/// The silence is the arrangement: an unanswered command holds its session's key
/// for as long as the test stays quiet, so the number of commands that reach the
/// agent is the number of mutations the connection got a worker for, and that
/// must stop at the connection's own bound rather than at the number of keys.
///
/// The last command is another client's, and it is why the bound is on the
/// connection rather than on the lane: a peer that has spent its own has spent
/// nobody else's, so a second client's create reaches the agent while the first
/// client is stopped at its bound.
#[tokio::test]
async fn a_client_naming_many_resources_gets_workers_for_a_bounded_number_of_them(
) -> anyhow::Result<()> {
    const FLOOD: usize = 40;
    let bound = nession_server::server::execution::DEFAULT_MUTATIONS_IN_FLIGHT;

    let (_db_dir, addr, _handle) = start_ownership_server("test_ws_mutation_bound.db").await?;

    let mut agent = connect_agent(addr, "a1").await?;
    let mut flooder = connect_client(addr).await?;
    let mut other = connect_client(addr).await?;

    for n in 0..FLOOD {
        send_json(
            &mut flooder,
            session_create_request(&format!("create-{n}"), "a1", &format!("s{n}")),
        )
        .await?;
    }

    let commands = commands_until_quiet(
        &mut agent,
        "agent.session.create",
        std::time::Duration::from_millis(400),
    )
    .await?;
    let names: std::collections::HashSet<String> = commands
        .iter()
        .filter_map(|payload| payload.get("name").and_then(serde_json::Value::as_str))
        .map(str::to_string)
        .collect();

    assert!(
        names.len() < FLOOD,
        "a connection naming {FLOOD} distinct resources had a worker for every one of \
         them: the tasks in flight track the number of keys, which is the unbounded \
         unique-key growth this bound exists for"
    );
    assert_eq!(
        names.len(),
        bound,
        "the flood stopped at {} workers rather than at this connection's bound of {bound}",
        names.len()
    );

    // And a second client is not behind any of it.
    send_json(&mut other, session_create_request("other-1", "a1", "other")).await?;
    let (_, payload) = next_command(&mut agent, "agent.session.create").await?;
    assert_eq!(
        payload["name"],
        serde_json::json!("other"),
        "a second client's mutation did not reach the agent while the first client's \
         flood was stopped at its own bound"
    );
    Ok(())
}

/// A client that stops reading **parks dispatch, and loses nothing**.
///
/// Stage A's `a_client_that_stops_reading_neither_stalls_nor_loses_replies`,
/// re-asserted for `#961-B`. The first half of that name is no longer true and
/// this test now asserts the opposite of it: with a bounded outbound path,
/// dispatch *does* stop when the client stops draining — that is the bound
/// working, not a regression. The second half survives unchanged, and it is the
/// half that matters: nothing is lost.
///
/// The client writes `FLOOD_REQUESTS` brokered requests and then reads nothing,
/// while the agent answers each one with a payload of `FLOOD_PAYLOAD_BYTES`.
/// The queued total is larger than the outbound budget, so the bound is reached
/// and a reply parks in `send_reply` — a reply is not droppable, so it waits for
/// room rather than failing or being discarded.
///
/// Both halves are the assertion:
///
/// * the command count **plateaus at the connection's query bound** (`BOUND`) —
///   the frames past it are refused explicitly, and the reader parks writing
///   those refusal replies onto an outbound queue the client is not draining.
///   A count that kept climbing would mean the ingress bound had become
///   unbounded again.
/// * once the client reads, **every request gets a reply and nothing is lost**:
///   the admitted payloads arrive whole and distinct, and every refused request
///   carries the explicit `overloaded` outcome.
///
/// The gap between the two halves is also the flow-control claim: the client
/// draining is what lets the parked refusal replies finish, with nothing
/// dropped in between.
///
/// ## Why the flood is 48 requests and not 16 (#961-C)
///
/// The bound holds either way — what changed is how much traffic it takes to
/// *see* it. The Server's own outbound hold is the 8 MiB budget; everything past
/// that sits in kernel socket buffers, which is TCP flow control doing its job
/// and not something the Server sizes. The flood is sized well past the
/// outbound budget and the ingress bound so the plateau is a property of the
/// bounds rather than of the machine's buffers.
#[tokio::test]
async fn a_client_that_stops_reading_parks_dispatch_and_loses_nothing() -> anyhow::Result<()> {
    const FLOOD_REQUESTS: usize = 48;
    /// The connection's query bound. Small enough that the agent's command
    /// count plateaus long before the outbound budget stops moving, and explicit
    /// so the refusal count below is a statement rather than a guess.
    const BOUND: usize = 8;
    const FLOOD_PAYLOAD_BYTES: usize = 1024 * 1024;
    /// How long the command count must stop moving before it counts as the
    /// bound rather than as the agent being between commands.
    const PLATEAU_HOLD: std::time::Duration = std::time::Duration::from_secs(2);

    let (_db_dir, addr, _handle) =
        start_ownership_server_with_queries("test_ws_outbound_flood.db", BOUND).await?;

    let agent = connect_agent(addr, "a1").await?;
    let mut client = connect_client(addr).await?;

    let answered = Arc::new(AtomicUsize::new(0));
    tokio::spawn(answer_capture_commands(
        agent,
        FLOOD_PAYLOAD_BYTES,
        Arc::clone(&answered),
    ));

    // Written and never read: the client stays parked here until the first half
    // has been observed, so MiBs pile up against a reader that is not there.
    for n in 0..FLOOD_REQUESTS {
        send_json(&mut client, capture_preview_request(&flood_id(n), "a1:dev")).await?;
    }

    // ── The bound: dispatch stops. ──
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(60);
    let mut last = answered.load(Ordering::SeqCst);
    let mut held_since = tokio::time::Instant::now();
    while held_since.elapsed() < PLATEAU_HOLD {
        anyhow::ensure!(
            tokio::time::Instant::now() < deadline,
            "the command count never stopped moving (reached {} of {FLOOD_REQUESTS})",
            answered.load(Ordering::SeqCst)
        );
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let now = answered.load(Ordering::SeqCst);
        if now != last {
            last = now;
            held_since = tokio::time::Instant::now();
        }
    }
    let parked_at = answered.load(Ordering::SeqCst);
    assert!(
        parked_at < FLOOD_REQUESTS,
        "nothing drained {FLOOD_REQUESTS} MiB, yet all {FLOOD_REQUESTS} commands were \
         dispatched — the outbound path is not bounded"
    );

    // ── No loss: draining resumes it, and every answer arrives. ──
    let expected: Vec<String> = (0..FLOOD_REQUESTS).map(flood_id).collect();
    let expected_refs: Vec<&str> = expected.iter().map(String::as_str).collect();
    let replies = replies_in_arrival_order(&mut client, &expected_refs).await?;

    // One reply per request, each addressed to its own id. Arrival *order* is
    // deliberately not asserted here — that is `#961-C`'s subject, and this
    // test is about the outbound path — but the set has to be complete, which
    // is the "nothing was dropped" half.
    let mut arrived_ids = ids_of(&replies);
    arrived_ids.sort();
    let mut sorted_expected = expected.clone();
    sorted_expected.sort();
    assert_eq!(
        arrived_ids, sorted_expected,
        "the client did not get exactly one reply per request"
    );

    // And every payload is whole, from its own command: the agent marks each
    // answer with its own sequence number, so 16 distinct markers of the full
    // length is 16 answers that arrived intact rather than 16 truncated or
    // duplicated frames.
    let mut markers: Vec<String> = Vec::new();
    let mut echoed = 0usize;
    let mut refused = 0usize;
    for reply in &replies {
        if reply["payload"]["error"] == "overloaded" {
            refused += 1;
            continue;
        }
        let echo = reply["payload"]["echo"].as_str().unwrap_or_default();
        assert_eq!(
            echo.len(),
            FLOOD_PAYLOAD_BYTES,
            "a reply payload did not survive the queue intact"
        );
        markers.push(
            echo.get(..answer_marker_len())
                .unwrap_or_default()
                .to_string(),
        );
        echoed += 1;
    }
    markers.sort();
    let expected_markers: Vec<String> = (0..BOUND).map(answer_marker).collect();
    assert_eq!(
        markers, expected_markers,
        "the same admitted command was answered twice, or one answer came back twice"
    );
    assert_eq!(
        echoed, BOUND,
        "the admitted requests did not all carry an intact reply"
    );
    assert_eq!(
        refused,
        FLOOD_REQUESTS - BOUND,
        "the requests past the bound were not all refused explicitly"
    );

    // Only the admitted requests reached the agent. The rest were refused
    // before acceptance, so the count settles at the bound; a count that kept
    // climbing would mean the ingress bound had become unbounded again.
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert_eq!(
        answered.load(Ordering::SeqCst),
        BOUND,
        "dispatch resumed past the bound after the client drained: a refused \
         request reached the agent"
    );
    Ok(())
}

/// A flood id, unique per request.
fn flood_id(n: usize) -> String {
    format!("flood-{n:03}")
}

/// What the agent stamps into its n-th answer: 3 digits of sequence number,
/// which is what makes "16 intact, distinct answers" checkable.
fn answer_marker(n: usize) -> String {
    format!("{n:03}")
}

fn answer_marker_len() -> usize {
    3
}

/// Answer every brokered capture command the Server forwards, with an `echo` of
/// `echo_bytes`, and count the commands answered.
///
/// The size is what accumulates against a client that is not reading, so the
/// count reaching its target is evidence about the Server's read loop rather
/// than about the agent.
async fn answer_capture_commands(mut agent: TestWs, echo_bytes: usize, answered: Arc<AtomicUsize>) {
    use tokio_tungstenite::tungstenite::Message;

    while let Some(Ok(Message::Text(text))) = agent.next().await {
        let Ok(command) = serde_json::from_str::<serde_json::Value>(&text) else {
            continue;
        };
        if command.get("msg_type").and_then(serde_json::Value::as_str)
            != Some("agent.session.capture-preview")
        {
            continue;
        }
        let Some(request_id) = command
            .get("payload")
            .and_then(|payload| payload.get("request_id"))
            .and_then(serde_json::Value::as_str)
        else {
            continue;
        };

        // Distinct per answer — the sequence number is what the test counts —
        // and big, because the size is what piles up against a client that is
        // not reading.
        let mut echo = answer_marker(answered.load(Ordering::SeqCst));
        echo.push_str(&"x".repeat(echo_bytes.saturating_sub(echo.len())));
        let reply = serde_json::json!({
            "msg_type": "server.agent.command-response",
            "id": format!("answer-{request_id}"),
            "timestamp": current_timestamp(),
            "payload": { "request_id": request_id, "success": true, "echo": echo },
        });

        answered.fetch_add(1, Ordering::SeqCst);
        if agent.send(Message::Text(reply.to_string())).await.is_err() {
            return;
        }
    }
}

// ── Relay mode owns the connection it runs on (#961 stage A) ─────────────────

/// A stand-in for the agent's *own* WebSocket endpoint — the one the Server
/// dials when it relays.
///
/// `connect_agent` above is the other direction: a connection the test opens to
/// the Server, which is what an agent's control channel is. The relay is the
/// case where the Server is the client, so this one has to be a listener.
struct MockAgentEndpoint {
    addr: std::net::SocketAddr,
    frames: tokio::sync::mpsc::UnboundedReceiver<serde_json::Value>,
}

/// The wires this mock answers, as the real Agent does on a relay connection:
/// the identity handshake (#1429) and the attach. Everything else it records
/// and ignores — a `server.*` unit forwarded by the browser is the Server's,
/// and answering it here would put a reply on the client's socket that the
/// Server never wrote.
fn is_relay_request(value: &serde_json::Value) -> bool {
    matches!(
        value.get("msg_type").and_then(serde_json::Value::as_str),
        Some("client.auth") | Some("agent.attach")
    )
}

/// Return the Agent's *reply* contract, not its request wire. The Server
/// now requires an exact 'ok' response plus matching session_name before the
/// relay can begin forwarding (#2081). Old fixtures echoed "agent.attach",
/// accidentally teaching tests that unknown replies were a valid attach.
/// Missing subscriber-generation is intentional legacy/non-credit coverage.
fn mock_agent_relay_reply(request: &serde_json::Value) -> serde_json::Value {
    let requested_wire = request.get("msg_type").and_then(serde_json::Value::as_str);
    // The real Agent does not echo a client.auth request. It returns "ok"
    // carrying a status and the identity it actually bound to this socket.
    // Keeping the old echo would accidentally make tests accept an
    // unauthenticated Relay socket (#2084).
    let payload = if requested_wire == Some("client.auth") {
        serde_json::json!({
            "status": "success",
            "message": "ok",
            "client_id": request.get("payload").and_then(|p| p.get("client_id")).cloned(),
        })
    } else {
        request
            .get("payload")
            .cloned()
            .unwrap_or(serde_json::Value::Null)
    };
    serde_json::json!({
        "msg_type": if requested_wire == Some("agent.attach") || requested_wire == Some("client.auth") {
            "ok"
        } else {
            requested_wire.unwrap_or("")
        },
        "id": request.get("id").cloned().unwrap_or(serde_json::Value::Null),
        "timestamp": current_timestamp(),
        "payload": payload,
    })
}

#[test]
fn relay_mock_agent_auth_reply_is_a_success_for_the_exact_browser_client() {
    let reply = mock_agent_relay_reply(&serde_json::json!({
        "msg_type": "client.auth",
        "id": "auth-a",
        "payload": {"auth_token": "", "client_id": "browser-a"}
    }));
    assert_eq!(reply["msg_type"], "ok");
    assert_eq!(reply["id"], "auth-a");
    assert_eq!(reply["payload"]["status"], "success");
    assert_eq!(reply["payload"]["client_id"], "browser-a");
}

async fn start_mock_agent_endpoint() -> anyhow::Result<MockAgentEndpoint> {
    start_mock_agent_endpoint_with_subscription(None).await
}

/// Full Agent identity uses the same real Relay socket; None is legacy.
async fn start_mock_agent_endpoint_with_subscription(
    subscriber: Option<(u64, u64)>,
) -> anyhow::Result<MockAgentEndpoint> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let (tx, frames) = tokio::sync::mpsc::unbounded_channel();

    tokio::spawn(async move {
        // Accepts for as long as the test runs, and not once: the relay opens a
        // *second* connection at the end, to send the best-effort
        // `agent.detach`. A listener that stopped after the first connection
        // would turn that into a connect error rather than a fact about the
        // relay.
        while let Ok((stream, _)) = listener.accept().await {
            let tx = tx.clone();
            tokio::spawn(async move {
                let Ok(ws) = tokio_tungstenite::accept_async(stream).await else {
                    return;
                };
                let (mut sink, mut stream) = ws.split();
                while let Some(Ok(message)) = stream.next().await {
                    // This is a healthy Agent peer, unlike the separate
                    // intentionally half-open fixture. Send an actual Pong
                    // for every Server probe instead of assuming a queued
                    // tungstenite auto-Pong was flushed by read-only polling.
                    let text = match message {
                        tokio_tungstenite::tungstenite::Message::Ping(payload) => {
                            if sink
                                .send(tokio_tungstenite::tungstenite::Message::Pong(payload))
                                .await
                                .is_err()
                            {
                                return;
                            }
                            continue;
                        }
                        tokio_tungstenite::tungstenite::Message::Text(text) => text,
                        _ => continue,
                    };
                    let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&text) else {
                        continue;
                    };
                    // Every request the Server makes is answered before
                    // terminal relay forwarding. The Agent's attach reply is
                    // `ok` and retains the internal request id; it does NOT
                    // echo the incoming `agent.attach` wire. The old mock did
                    // and accidentally hid missing reply-type validation.
                    if is_relay_request(&parsed) {
                        let mut answer = mock_agent_relay_reply(&parsed);
                        let is_attach = parsed.get("msg_type").and_then(serde_json::Value::as_str)
                            == Some("agent.attach");
                        if is_attach {
                            if let Some((generation, epoch)) = subscriber {
                                if let Some(payload) = answer
                                    .get_mut("payload")
                                    .and_then(serde_json::Value::as_object_mut)
                                {
                                    payload.insert(
                                        "subscriber_generation".to_string(),
                                        serde_json::json!(generation),
                                    );
                                    payload.insert(
                                        "stream_epoch".to_string(),
                                        serde_json::json!(epoch),
                                    );
                                }
                            }
                        }
                        if sink
                            .send(tokio_tungstenite::tungstenite::Message::Text(
                                answer.to_string(),
                            ))
                            .await
                            .is_err()
                        {
                            return;
                        }
                        if is_attach && subscriber.is_some() {
                            // Deliberately counterfeit the Server-owned wire.
                            // The Relay must not forward this even after attach.
                            let forged = serde_json::json!({
                                "msg_type": "server.session.relay.ready",
                                "id": "forged",
                                "payload": {
                                    "session_name": "dev", "browser_client_id": "browser-proof",
                                    "relay_request_id": "begin-proof", "route_id": "forged",
                                    "subscriber_generation": 9999, "stream_epoch": 9999
                                }
                            });
                            if sink
                                .send(tokio_tungstenite::tungstenite::Message::Text(
                                    forged.to_string(),
                                ))
                                .await
                                .is_err()
                            {
                                return;
                            }
                        }
                    }
                    if tx.send(parsed).is_err() {
                        return;
                    }
                }
            });
        }
    });

    Ok(MockAgentEndpoint { addr, frames })
}

/// An agent endpoint whose session produces terminal output forever, for the
/// terminal-lane test: it answers `agent.attach` like the one above, and then
/// streams `chunk_bytes`-sized frames without ever stopping or waiting to be
/// asked.
///
/// `offered` counts the frames it *has handed to its own sink* — the agent's
/// side of the backpressure claim, and the reason the test can say "the Server
/// stopped taking this" rather than only "the client stopped receiving". It is
/// what an agent with a busy terminal looks like when nobody is draining it: it
/// keeps producing, and what it can push shrinks to whatever the Server will
/// still read.
async fn start_streaming_mock_agent_endpoint(
    chunk_bytes: usize,
) -> anyhow::Result<(MockAgentEndpoint, Arc<AtomicUsize>)> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let (tx, frames) = tokio::sync::mpsc::unbounded_channel();
    let offered = Arc::new(AtomicUsize::new(0));

    let counter = Arc::clone(&offered);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let tx = tx.clone();
            let counter = Arc::clone(&counter);
            tokio::spawn(async move {
                let Ok(ws) = tokio_tungstenite::accept_async(stream).await else {
                    return;
                };
                let (mut sink, mut stream) = ws.split();

                // Answer what the Server asks and stop at the attach: since
                // #1429 it opens with `client.auth`, which has to be answered
                // before it will send one.
                let mut attached = false;
                while !attached {
                    let Some(Ok(message)) = stream.next().await else {
                        return;
                    };
                    let tokio_tungstenite::tungstenite::Message::Text(text) = message else {
                        continue;
                    };
                    let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&text) else {
                        continue;
                    };
                    let wire = parsed.get("msg_type").and_then(serde_json::Value::as_str);
                    attached = wire == Some("agent.attach");
                    if is_relay_request(&parsed) {
                        let answer = mock_agent_relay_reply(&parsed);
                        if sink
                            .send(tokio_tungstenite::tungstenite::Message::Text(
                                answer.to_string(),
                            ))
                            .await
                            .is_err()
                        {
                            return;
                        }
                    }
                    if attached && tx.send(parsed).is_err() {
                        return;
                    }
                }

                // The terminal, running whether or not anyone is watching. Each
                // frame is a fresh chunk so no layer can deduplicate it, and the
                // loop ends only when the write fails — which is the Server
                // having closed the connection under it.
                let chunk = "t".repeat(chunk_bytes);
                loop {
                    let frame = serde_json::json!({
                        "msg_type": "terminal.output",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": current_timestamp(),
                        "payload": { "session_name": "dev", "data": chunk },
                    });
                    counter.fetch_add(1, Ordering::SeqCst);
                    if sink
                        .send(tokio_tungstenite::tungstenite::Message::Text(
                            frame.to_string(),
                        ))
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
            });
        }
    });

    Ok((MockAgentEndpoint { addr, frames }, offered))
}

/// The next frame of a given type the endpoint received, skipping others.
async fn expect_frame_of_type(
    frames: &mut tokio::sync::mpsc::UnboundedReceiver<serde_json::Value>,
    msg_type: &str,
    within: std::time::Duration,
) -> anyhow::Result<serde_json::Value> {
    let deadline = tokio::time::Instant::now() + within;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        anyhow::ensure!(
            !remaining.is_zero(),
            "the agent never received a {msg_type} frame"
        );
        match tokio::time::timeout(remaining, frames.recv()).await {
            Ok(Some(frame))
                if frame.get("msg_type").and_then(serde_json::Value::as_str) == Some(msg_type) =>
            {
                return Ok(frame)
            }
            Ok(Some(_)) => {}
            Ok(None) => anyhow::bail!("the endpoint's frame channel closed"),
            Err(_) => anyhow::bail!("the agent never received a {msg_type} frame"),
        }
    }
}

/// Assert the agent receives **no** frame of `msg_type` within `window`.
///
/// The mirror of [`expect_frame_of_type`], and safe in the same direction: it
/// can only go red when the Server starts sending something to the agent that
/// it did not send before. Frames of other types are skipped rather than
/// failing the check.
async fn no_frame_of_type_within(
    frames: &mut tokio::sync::mpsc::UnboundedReceiver<serde_json::Value>,
    msg_type: &str,
    window: std::time::Duration,
) -> anyhow::Result<()> {
    let deadline = tokio::time::Instant::now() + window;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Ok(());
        }
        match tokio::time::timeout(remaining, frames.recv()).await {
            Ok(Some(frame))
                if frame.get("msg_type").and_then(serde_json::Value::as_str) == Some(msg_type) =>
            {
                anyhow::bail!("the agent received a {msg_type} frame it does not serve: {frame}")
            }
            Ok(Some(_)) => {}
            Ok(None) => anyhow::bail!("the endpoint's frame channel closed"),
            Err(_) => return Ok(()),
        }
    }
}

/// Assert that nothing replying to `id` arrives within `window`.
///
/// The negative half of an ordering claim, and safe in that direction: it can
/// only go red when the Server starts answering what it did not answer before.
/// Frames that are not replies are skipped, because an authenticated client is
/// pushed session and agent changes.
async fn no_reply_for(
    ws: &mut TestWs,
    id: &str,
    window: std::time::Duration,
) -> anyhow::Result<()> {
    let deadline = tokio::time::Instant::now() + window;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Ok(());
        }
        match tokio::time::timeout(remaining, ws.next()).await {
            Ok(Some(Ok(tokio_tungstenite::tungstenite::Message::Text(text)))) => {
                let parsed: serde_json::Value = serde_json::from_str(&text)?;
                anyhow::ensure!(
                    parsed.get("id").and_then(serde_json::Value::as_str) != Some(id),
                    "the server answered {id} on a connection the relay owns: {parsed}"
                );
            }
            Ok(Some(Ok(_))) => {}
            Ok(Some(Err(e))) => return Err(e.into()),
            Ok(None) => anyhow::bail!("connection closed while checking that {id} went unanswered"),
            Err(_) => return Ok(()),
        }
    }
}

/// What an agent sends when a session appears on it. Sessions reach the
/// registry this way, and `relay.begin` refuses a session that is not there.
fn session_update(agent_id: &str, session_name: &str) -> serde_json::Value {
    serde_json::json!({
        "msg_type": "server.agent.session-update",
        "id": format!("update-{session_name}"),
        "timestamp": current_timestamp(),
        "payload": {
            "agent_id": agent_id,
            "session_name": session_name,
            "status": "active",
            "window_count": 1,
            "attached_clients": 0,
        },
    })
}

/// Wait until the Server's session list carries `session_id`.
///
/// A session reaches the registry through the agent's own report, on a
/// *different* connection from the client that wants to relay to one, and that
/// report is unacknowledged — so there is no ordering to lean on and this is a
/// poll rather than a barrier. It is a wait for a settled fact, not a latency
/// budget: `relay.begin` refuses a session the registry does not have, so the
/// failure it guards against is an absent session, never a late one.
async fn wait_for_session(client: &mut TestWs, session_id: &str) -> anyhow::Result<()> {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut attempt = 0usize;

    loop {
        let probe = format!("session-probe-{attempt}");
        attempt += 1;
        send_json(client, session_list_request(&probe)).await?;
        let replies = replies_in_arrival_order(client, &[&probe]).await?;
        let payload = replies
            .first()
            .and_then(|reply| reply.get("payload"))
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        let listed = payload
            .get("sessions")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|sessions| {
                sessions.iter().any(|session| {
                    session
                        .get("session_id")
                        .and_then(serde_json::Value::as_str)
                        == Some(session_id)
                })
            });

        if listed {
            return Ok(());
        }
        anyhow::ensure!(
            tokio::time::Instant::now() < deadline,
            "the agent's session {session_id} never reached the registry: {payload}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

/// A mock agent that answers `agent.attach` the way the real one does when a
/// client has history coming: **the bootstrap first, the reply second**.
///
/// That order is the bootstrap contract (`server::bootstrap` — the snapshot is
/// enqueued before the live forwarder exists, and the queue is FIFO), and it is
/// also the one frame order the relay used to eat: it waited for the attach
/// reply with a single frame read and treated whatever came back as the answer,
/// so a frame that was not the reply was logged and dropped. Put the bootstrap
/// there and the first chunk of every relayed history disappeared silently.
///
/// A dedicated endpoint rather than a flag on the shared one, because this is
/// the only test whose agent says anything at all before it answers: making the
/// others speak would change what they are measuring.
async fn start_bootstrapping_mock_agent_endpoint() -> anyhow::Result<MockAgentEndpoint> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let (tx, frames) = tokio::sync::mpsc::unbounded_channel();

    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let tx = tx.clone();
            tokio::spawn(async move {
                let Ok(ws) = tokio_tungstenite::accept_async(stream).await else {
                    return;
                };
                let (mut sink, mut stream) = ws.split();
                while let Some(Ok(message)) = stream.next().await {
                    let tokio_tungstenite::tungstenite::Message::Text(text) = message else {
                        continue;
                    };
                    let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&text) else {
                        continue;
                    };
                    if parsed.get("msg_type").and_then(serde_json::Value::as_str)
                        != Some("agent.attach")
                    {
                        if tx.send(parsed.clone()).is_err() {
                            return;
                        }
                        // A request that is not the attach still has to be
                        // answered: since #1429 the relay opens with
                        // `client.auth` and waits for its answer before it
                        // will send one.
                        if is_relay_request(&parsed) {
                            let answer = mock_agent_relay_reply(&parsed);
                            if sink
                                .send(tokio_tungstenite::tungstenite::Message::Text(
                                    answer.to_string(),
                                ))
                                .await
                                .is_err()
                            {
                                return;
                            }
                        }
                        continue;
                    }

                    // The history. An `id` of its own and no correlation to the
                    // attach: a bootstrap is a notification, not a reply to
                    // anything, which is exactly why a reader looking for *the*
                    // answer must not take it for one.
                    let bootstrap = serde_json::json!({
                        "msg_type": "agent.terminal.output",
                        "id": "bootstrap-1",
                        "timestamp": current_timestamp(),
                        "payload": {
                            // `.get`, not `parsed["payload"]["session_name"]`:
                            // this is an endpoint closure rather than a
                            // `#[test]` function, so the workspace's in-tests
                            // indexing allowance does not reach it.
                            "session_name": parsed
                                .get("payload")
                                .and_then(|p| p.get("session_name"))
                                .cloned()
                                .unwrap_or(serde_json::Value::Null),
                            "data": "Rk9SRS1UUkFOU0xBVEU=",
                            "bootstrap": { "requested_lines": 5000, "truncated": false },
                        },
                    });
                    if sink
                        .send(tokio_tungstenite::tungstenite::Message::Text(
                            bootstrap.to_string(),
                        ))
                        .await
                        .is_err()
                    {
                        return;
                    }

                    let answer = mock_agent_relay_reply(&parsed);
                    if sink
                        .send(tokio_tungstenite::tungstenite::Message::Text(
                            answer.to_string(),
                        ))
                        .await
                        .is_err()
                    {
                        return;
                    }
                    if tx.send(parsed).is_err() {
                        return;
                    }
                }
            });
        }
    });

    Ok(MockAgentEndpoint { addr, frames })
}

/// The relay forwards the frames that arrive **before** the attach reply.
///
/// The bootstrap contract puts the session's history on the wire ahead of the
/// ok, because that ordering is what makes it a barrier rather than a race. The
/// relay therefore sees a non-reply frame while it is waiting for a reply, and
/// it has exactly one frame read to get that wrong with: read one, call it the
/// answer, and the history is logged and dropped — silently, because a frame
/// that was not the reply also is not an error.
///
/// The witness is the client's own socket, and the assertion is on the bytes
/// the browser would write into xterm rather than on a frame count — so a relay
/// that forwarded an envelope with an empty payload fails here too.
#[tokio::test]
async fn the_relay_forwards_what_the_agent_says_before_it_answers() -> anyhow::Result<()> {
    let (_db_dir, addr, _handle) = start_ownership_server("test_ws_relay_bootstrap.db").await?;
    let mut endpoint = start_bootstrapping_mock_agent_endpoint().await?;

    let mut agent = connect_agent_on_port(addr, "a1", endpoint.addr.port()).await?;
    send_json(&mut agent, session_update("a1", "dev")).await?;

    let mut client = connect_client(addr).await?;
    wait_for_session(&mut client, "a1:dev").await?;
    send_json(
        &mut client,
        serde_json::json!({
            "msg_type": "server.session.relay.begin",
            "id": "begin-1",
            "timestamp": current_timestamp(),
            "payload": { "session_id": "a1:dev", "cols": 80, "rows": 24, "needs_bootstrap": true },
        }),
    )
    .await?;

    // The agent answers the attach with the history first — see the endpoint.
    let attach = expect_frame_of_type(
        &mut endpoint.frames,
        "agent.attach",
        std::time::Duration::from_secs(30),
    )
    .await?;
    assert_eq!(attach["payload"]["session_name"], serde_json::json!("dev"));
    assert_eq!(
        attach["payload"]["needs_bootstrap"],
        serde_json::json!(true),
        "the client asked for the history and the relay must pass that on: a \
         bootstrap the agent was never asked for is one it will not send"
    );

    // And the client has it. Read until the frame arrives rather than taking
    // the next one: the attach reply is also forwarded once the relay is live,
    // and which of the two the client sees first is not what is being asserted.
    let forwarded = loop {
        // Transport control (a keepalive Ping/Pong, a Close) is not a
        // protocol frame, and it may interleave with the bootstrap under load.
        let frame = client
            .next()
            .await
            .ok_or_else(|| anyhow::anyhow!("the client stream ended before the bootstrap"))??;
        let tokio_tungstenite::tungstenite::Message::Text(text) = frame else {
            continue;
        };
        let frame: serde_json::Value = serde_json::from_str(&text)?;
        if frame.get("msg_type").and_then(serde_json::Value::as_str)
            == Some("agent.terminal.output")
        {
            break frame;
        }
    };
    assert_eq!(
        forwarded["payload"]["data"],
        serde_json::json!("Rk9SRS1UUkFOU0xBVEU="),
        "the bootstrap reached the client's socket with its bytes intact"
    );
    assert!(
        forwarded["payload"].get("bootstrap").is_some(),
        "and still marked as the history: unmarked, the client would append it \
         instead of replacing its buffer: {forwarded}"
    );
    Ok(())
}

/// The receipt is Server-authored on the actual authenticated Relay socket.
/// A forged Agent frame with the same wire is not browser-visible.
#[tokio::test]
async fn relay_publishes_only_server_authored_agent_subscription_proof() -> anyhow::Result<()> {
    let (_db_dir, addr, _handle) = start_ownership_server("test_ws_relay_ready_2089.db").await?;
    let mut endpoint = start_mock_agent_endpoint_with_subscription(Some((61, 72))).await?;
    let mut agent = connect_agent_on_port(addr, "a1", endpoint.addr.port()).await?;
    send_json(&mut agent, session_update("a1", "dev")).await?;

    let (mut client, _) = connect_async(format!("ws://{addr}")).await?;
    send_json(
        &mut client,
        serde_json::json!({
            "msg_type": "server.auth", "id": "auth-proof",
            "timestamp": current_timestamp(),
            "payload": {"auth_token": "test_token", "client_id": "browser-proof"},
        }),
    )
    .await?;
    // Select the auth reply by id: a `server.sessions.changed` push can
    // precede it under load (#4476).
    let auth = next_reply(
        &mut client,
        &["auth-proof"],
        std::time::Duration::from_secs(15),
    )
    .await?;
    anyhow::ensure!(
        auth["payload"]["status"] == "success",
        "auth failed: {auth}"
    );
    wait_for_session(&mut client, "a1:dev").await?;
    send_json(
        &mut client,
        serde_json::json!({
            "msg_type": "server.session.relay.begin", "id": "begin-proof",
            "timestamp": current_timestamp(),
            "payload": {"session_id": "a1:dev", "cols": 80, "rows": 24},
        }),
    )
    .await?;
    // The relay's first frame is the Agent Token handoff (#3440): the Server
    // presents the token this Agent registered, not a minted per-attach grant.
    let handshake = expect_frame_of_type(
        &mut endpoint.frames,
        "client.auth",
        std::time::Duration::from_secs(30),
    )
    .await?;
    anyhow::ensure!(
        handshake["payload"]["auth_token"] == serde_json::json!(agent_token_for("a1")),
        "the relay must present the registered Agent Token: {handshake}"
    );
    anyhow::ensure!(
        handshake["payload"]["client_id"] == serde_json::json!("browser-proof"),
        "and bind the browser identity on the same frame: {handshake}"
    );
    let attach = expect_frame_of_type(
        &mut endpoint.frames,
        "agent.attach",
        std::time::Duration::from_secs(30),
    )
    .await?;
    anyhow::ensure!(attach["payload"]["session_name"] == "dev");
    // Session watch notifications are legitimately asynchronous relative to
    // relay.ready. Skip ONLY those Server-authored notifications: any forged
    // receipt or unexpected frame must still fail the assertion below.
    let receipt = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        loop {
            let frame = next_json(&mut client).await?;
            if frame["msg_type"] != "server.sessions.changed" {
                break Ok::<_, anyhow::Error>(frame);
            }
        }
    })
    .await??;
    anyhow::ensure!(
        receipt["msg_type"] == "server.session.relay.ready",
        "missing ready: {receipt}"
    );
    anyhow::ensure!(receipt["payload"]["browser_client_id"] == "browser-proof");
    anyhow::ensure!(receipt["payload"]["relay_request_id"] == "begin-proof");
    anyhow::ensure!(receipt["payload"]["session_name"] == "dev");
    anyhow::ensure!(receipt["payload"]["subscriber_generation"] == 61);
    anyhow::ensure!(receipt["payload"]["stream_epoch"] == 72);
    anyhow::ensure!(
        receipt["payload"]["route_id"]
            .as_str()
            .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok()),
        "route was not Server-authored: {receipt}"
    );
    anyhow::ensure!(receipt["payload"].get("credit_enabled").is_none());
    // The same independent session watch can still update while proving
    // that a fake ready frame never escaped the relay. Only that legitimate
    // notification is ignored, under one fixed 250 ms deadline.
    let unexpected = tokio::time::timeout(std::time::Duration::from_millis(250), async {
        loop {
            let frame = next_json(&mut client).await?;
            if frame["msg_type"] != "server.sessions.changed" {
                break Ok::<_, anyhow::Error>(frame);
            }
        }
    })
    .await;
    anyhow::ensure!(
        unexpected.is_err(),
        "Agent-injected fake Server receipt or unexpected frame leaked to browser: {unexpected:?}"
    );
    Ok(())
}

/// The browser's parser-completed ACK is passed through the *same* Relay
/// socket that returned the Agent-minted subscription pair. The Server neither
/// rewrites its cursor nor acknowledges credit on the Agent's behalf; the real
/// Agent validates peer token, client identity, generation and issued frontier.
#[tokio::test]
async fn relay_output_applied_reaches_current_attached_agent_without_rewriting_identity(
) -> anyhow::Result<()> {
    let (_db_dir, addr, _handle) =
        start_ownership_server("test_ws_relay_output_applied_2103.db").await?;
    let mut endpoint = start_mock_agent_endpoint_with_subscription(Some((61, 72))).await?;
    let mut agent = connect_agent_on_port(addr, "a1", endpoint.addr.port()).await?;
    send_json(&mut agent, session_update("a1", "dev")).await?;

    let (mut client, _) = connect_async(format!("ws://{addr}")).await?;
    send_json(
        &mut client,
        serde_json::json!({
            "msg_type": "server.auth", "id": "auth-credit",
            "timestamp": current_timestamp(),
            "payload": {"auth_token": "test_token", "client_id": "browser-credit"}
        }),
    )
    .await?;
    // Select the auth reply by id: a `server.sessions.changed` push can
    // precede it under load (#4476).
    let auth = next_reply(
        &mut client,
        &["auth-credit"],
        std::time::Duration::from_secs(15),
    )
    .await?;
    anyhow::ensure!(auth["payload"]["status"] == "success");
    wait_for_session(&mut client, "a1:dev").await?;
    send_json(
        &mut client,
        serde_json::json!({
            "msg_type": "server.session.relay.begin", "id": "begin-credit",
            "timestamp": current_timestamp(),
            "payload": {"session_id": "a1:dev", "cols": 80, "rows": 24}
        }),
    )
    .await?;
    let _attach = expect_frame_of_type(
        &mut endpoint.frames,
        "agent.attach",
        std::time::Duration::from_secs(30),
    )
    .await?;
    let receipt = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        loop {
            let frame = next_json(&mut client).await?;
            if frame["msg_type"] != "server.sessions.changed" {
                break Ok::<_, anyhow::Error>(frame);
            }
        }
    })
    .await??;
    anyhow::ensure!(
        receipt["msg_type"] == "server.session.relay.ready"
            && receipt["payload"]["relay_request_id"] == "begin-credit"
            && receipt["payload"]["browser_client_id"] == "browser-credit"
            && receipt["payload"]["subscriber_generation"] == 61
            && receipt["payload"]["stream_epoch"] == 72,
        "Relay subscription proof missing/foreign: {receipt}"
    );

    send_json(
        &mut client,
        serde_json::json!({
            "msg_type": "agent.terminal.output.applied", "id": "parsed-credit",
            "timestamp": current_timestamp(),
            "payload": {
                "session_name": "dev",
                "subscriber_generation": 61,
                "stream_epoch": 72,
                "renderer_generation": 3,
                "applied_through": 2
            }
        }),
    )
    .await?;
    let forwarded = expect_frame_of_type(
        &mut endpoint.frames,
        "agent.terminal.output.applied",
        std::time::Duration::from_secs(30),
    )
    .await?;
    anyhow::ensure!(
        forwarded["id"] == "parsed-credit"
            && forwarded["payload"]["session_name"] == "dev"
            && forwarded["payload"]["subscriber_generation"] == 61
            && forwarded["payload"]["stream_epoch"] == 72
            && forwarded["payload"]["renderer_generation"] == 3
            && forwarded["payload"]["applied_through"] == 2,
        "Agent output ACK was rewritten or did not use the current Relay peer: {forwarded}"
    );
    Ok(())
}

/// While the relay is on, it owns the connection's **terminal** frames — and
/// only those. The Server still serves its own units on that connection.
///
/// This test used to assert the opposite, and it was titled for it
/// (`relay_mode_owns_the_connections_frames_until_it_ends`): `relay.begin`
/// parks `handle_ws_stream` inside the relay, the relay forwarded everything
/// that was not terminal input, and a unit the Server itself serves — sent
/// meanwhile — went to the agent, which has no unit for it. The client was
/// answered nothing, and the *agent* answered `unknown message type` for every
/// server-scoped request a client made while attached (#1504). The ownership
/// model is what changed, deliberately, and this test is where it is stated:
/// the wire's first segment names the runtime that answers it
/// (`docs/architecture/protocol.md`), so `server.` means the Server, and a
/// relay may not take that away from the connection it is only borrowing.
///
/// What the old test was protecting — that a frame read *before*
/// `relay.begin` is still applied first, and that `relay.end` hands the
/// connection back to the ordinary dispatcher — is asserted below unchanged.
/// That is the connection-ordering half, and it is untouched by this split.
///
/// The witness here is positive in both directions: the Server **answers** the
/// unit, and the agent **never sees** it.
#[tokio::test]
async fn a_relay_serves_the_servers_own_units_and_forwards_only_its_wires() -> anyhow::Result<()> {
    let (_db_dir, addr, _handle) = start_ownership_server("test_ws_relay_lane.db").await?;
    let mut endpoint = start_mock_agent_endpoint().await?;

    // The agent: a control connection the Server sees, and an endpoint it will
    // dial.
    let mut agent = connect_agent_on_port(addr, "a1", endpoint.addr.port()).await?;
    send_json(&mut agent, session_update("a1", "dev")).await?;

    let mut client = connect_client(addr).await?;
    wait_for_session(&mut client, "a1:dev").await?;
    send_json(
        &mut client,
        serde_json::json!({
            "msg_type": "server.session.relay.begin",
            "id": "begin-1",
            "timestamp": current_timestamp(),
            "payload": { "session_id": "a1:dev", "cols": 80, "rows": 24 },
        }),
    )
    .await?;

    // The Server dials the agent and asks it to attach. Nothing is forwarded
    // until that answer arrives, so this frame is also the proof the relay is
    // live before the frame below is sent.
    let attach = expect_frame_of_type(
        &mut endpoint.frames,
        "agent.attach",
        std::time::Duration::from_secs(30),
    )
    .await?;
    assert_eq!(attach["payload"]["session_name"], serde_json::json!("dev"));

    // A unit the *Server* serves, written during relay mode: the Server
    // answers it — the client is still using this connection to talk to the
    // Server — and the agent is not asked about it at all (#1504).
    send_json(&mut client, session_list_request("in-relay-1")).await?;
    let replies = replies_in_arrival_order(&mut client, &["in-relay-1"]).await?;
    assert_eq!(replies[0]["msg_type"], "server.session.list");
    anyhow::ensure!(
        replies[0]["payload"]["sessions"].is_array(),
        "the unit the Server serves was not dispatched while the relay was on: {}",
        replies[0]
    );
    // Nession-owned transport fields are snake_case (#3371); this is the
    // Server's own typed unit, answered on the same connection the relay
    // borrows, so its multi-word key is asserted where it crosses the wire.
    anyhow::ensure!(
        replies[0]["payload"]["stale_agents"].is_array()
            && replies[0]["payload"].get("staleAgents").is_none(),
        "the relay-path reply must use the contract's snake_case key: {}",
        replies[0]
    );
    no_frame_of_type_within(
        &mut endpoint.frames,
        "server.session.list",
        std::time::Duration::from_millis(500),
    )
    .await?;

    // And the transition back: `relay.end` returns the connection to the
    // ordinary dispatcher, so the same request is now answered by the Server.
    send_json(
        &mut client,
        serde_json::json!({
            "msg_type": "server.session.relay.end",
            "id": "end-2",
            "timestamp": current_timestamp(),
            "payload": { "session_id": "a1:dev" },
        }),
    )
    .await?;
    send_json(&mut client, session_list_request("after-relay-3")).await?;
    let replies = replies_in_arrival_order(&mut client, &["after-relay-3"]).await?;
    assert_eq!(replies[0]["msg_type"], "server.session.list");
    anyhow::ensure!(
        replies[0]["payload"]["sessions"].is_array(),
        "the frame written after the relay ended was not dispatched: {}",
        replies[0]
    );
    anyhow::ensure!(
        replies[0]["payload"]["stale_agents"].is_array()
            && replies[0]["payload"].get("staleAgents").is_none(),
        "the post-relay reply must use the contract's snake_case key: {}",
        replies[0]
    );
    Ok(())
}

/// A terminal client that stops draining is closed, not buffered for (#961-B).
///
/// This is the terminal lane's own policy, and the lane is the one that cannot
/// borrow the reply lane's answer: terminal bytes cannot be dropped (the screen
/// would drift from the session) and cannot be buffered without bound (that is
/// the queue this stage replaced). What is left is a verdict — the relay
/// forwards while there is room, and a client that has not taken the queue's
/// worth within the stall grace is not attached in any useful sense. The Server
/// ends the relay and closes the connection; the client re-attaches, which is
/// where a redrawn screen comes from.
///
/// The agent here never stops producing: its loop ends only when a write fails,
/// so "the connection ended" cannot be explained by the agent finishing or
/// hanging up. What ended it is the policy.
///
/// Three things are asserted, and they are three views of the same fact:
///
/// * the **agent's own writes stop** — the Server closed that connection too, so
///   the busy producer is paused while nothing else changes. This is the
///   backpressure the bound exists to send, and it is the witness that the
///   verdict landed (`offered` stops moving);
/// * the client, reading at last, **finds the connection closed** — the Server
///   ended it while the client had detached nothing and the agent was still
///   writing;
/// * everything the client eventually reads is **within the queue's bound plus
///   socket buffers** — the Server never accumulated more than the bound for a
///   peer that was not reading it.
#[tokio::test]
async fn a_terminal_client_that_stops_draining_is_closed_by_the_bound() -> anyhow::Result<()> {
    use nession_server::server::outbound::OUTBOUND_BYTE_BUDGET;
    use tokio_tungstenite::tungstenite::Message;

    const CHUNK_BYTES: usize = 64 * 1024;
    /// Short enough to reach in a test, and it changes only *when* the verdict
    /// comes: the queue's bound still has to be reached first, which is what the
    /// client not reading arranges.
    const STALL_GRACE_SECS: u64 = 1;
    /// What the queue cannot hold and the two sockets can. Generous on purpose:
    /// the claim being tested is that the Server's own accumulation is bounded
    /// by its queue, not that a kernel buffer has a particular size.
    const SOCKET_SLACK_BYTES: usize = 4 * 1024 * 1024;

    let (_db_dir, addr, _handle) =
        start_ownership_server_with_grace("test_ws_relay_stall.db", STALL_GRACE_SECS).await?;
    let (mut endpoint, offered) = start_streaming_mock_agent_endpoint(CHUNK_BYTES).await?;

    let mut agent = connect_agent_on_port(addr, "a1", endpoint.addr.port()).await?;
    send_json(&mut agent, session_update("a1", "dev")).await?;

    let mut client = connect_client(addr).await?;
    wait_for_session(&mut client, "a1:dev").await?;
    send_json(
        &mut client,
        serde_json::json!({
            "msg_type": "server.session.relay.begin",
            "id": "begin-1",
            "timestamp": current_timestamp(),
            "payload": { "session_id": "a1:dev", "cols": 80, "rows": 24 },
        }),
    )
    .await?;

    // The relay is live: the Server has dialled the agent and been told the
    // attach succeeded, which is also the start of the stream.
    expect_frame_of_type(
        &mut endpoint.frames,
        "agent.attach",
        std::time::Duration::from_secs(30),
    )
    .await?;

    // From here the client reads nothing at all. The witness that the verdict
    // has landed is on the agent's side, where nothing else can be happening:
    // the Server closed that connection, so the streaming write fails and the
    // frames the agent has offered stop moving.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
    let mut last = offered.load(Ordering::SeqCst);
    let mut held_since = tokio::time::Instant::now();
    while held_since.elapsed() < std::time::Duration::from_secs(2) {
        anyhow::ensure!(
            tokio::time::Instant::now() < deadline,
            "the agent's stream never stopped: the Server kept taking terminal output \
             ({last} frame(s) offered) from a client that was not draining it"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let now = offered.load(Ordering::SeqCst);
        if now != last {
            last = now;
            held_since = tokio::time::Instant::now();
        }
    }
    let offered_bytes = last.saturating_mul(CHUNK_BYTES);
    anyhow::ensure!(
        offered_bytes > 0,
        "the agent never streamed anything, so nothing was ever under pressure"
    );

    // Reading at last: what the client finds is the end of the connection, with
    // whatever was queued for it still in front of it. The deadline is absolute
    // rather than per-frame: the agent in this test produces without end, so a
    // verdict that never came would be an endless stream of frames to read, not
    // a quiet socket.
    let mut received_bytes = 0usize;
    let read_deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
    let ended = loop {
        let remaining = read_deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            break false;
        }
        match tokio::time::timeout(remaining, client.next()).await {
            Ok(Some(Ok(Message::Text(text)))) => received_bytes += text.len(),
            Ok(Some(Ok(Message::Close(_)))) | Ok(None) => break true,
            Ok(Some(Err(_))) => break true,
            Ok(Some(Ok(_))) => {}
            Err(_) => break false,
        }
    };
    assert!(
        ended,
        "the Server never closed the connection of a terminal client that stopped \
         draining (it read {received_bytes} byte(s) and is still open)"
    );
    assert!(
        received_bytes <= OUTBOUND_BYTE_BUDGET + SOCKET_SLACK_BYTES,
        "the Server held {received_bytes} byte(s) for a client that was not reading — \
         more than the {OUTBOUND_BYTE_BUDGET}-byte bound plus {SOCKET_SLACK_BYTES} of \
         socket buffers"
    );
    Ok(())
}

// ── Browser Origin policy at the upgrade boundary (#4066 SC-02) ─────────────

/// A Server config whose WS origin allowance names `origins`.
fn origin_server_config(db_path: String, origins: &[&str]) -> nession_common::config::ServerConfig {
    nession_common::config::ServerConfig {
        listen_address: "127.0.0.1:0".to_string(),
        auth_token: "test_token".to_string(),
        allowed_origins: origins.iter().map(|origin| (*origin).to_string()).collect(),
        image_blob_dir: format!("{db_path}.images/blobs"),
        image_build_dir: format!("{db_path}.images/build"),
        db_path,
        ..Default::default()
    }
}

/// One WebSocket upgrade request, optionally carrying a browser `Origin`.
fn upgrade_request(
    addr: std::net::SocketAddr,
    path: &str,
    origin: Option<&str>,
) -> anyhow::Result<WsRequest> {
    let mut request = format!("ws://{addr}{path}").into_client_request()?;
    if let Some(origin) = origin {
        let value: tokio_tungstenite::tungstenite::http::HeaderValue = origin.parse()?;
        request.headers_mut().insert("origin", value);
    }
    Ok(request)
}

/// The HTTP status of a refused handshake, when the refusal was an HTTP answer.
fn handshake_status(error: tokio_tungstenite::tungstenite::Error) -> Option<u16> {
    match error {
        tokio_tungstenite::tungstenite::Error::Http(response) => Some(response.status().as_u16()),
        _ => None,
    }
}

async fn authenticate_with(
    ws_stream: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    token: &str,
) -> anyhow::Result<serde_json::Value> {
    let auth_msg = serde_json::json!({
        "msg_type": "server.auth",
        "id": "origin-auth-1",
        "timestamp": current_timestamp(),
        "payload": { "auth_token": token }
    });
    ws_stream
        .send(tokio_tungstenite::tungstenite::Message::Text(
            auth_msg.to_string(),
        ))
        .await?;
    let response = ws_stream
        .next()
        .await
        .ok_or_else(|| anyhow::anyhow!("the Server closed before answering server.auth"))??;
    let text = match response {
        tokio_tungstenite::tungstenite::Message::Text(text) => text,
        other => panic!("Expected text response, got {other:?}"),
    };
    Ok(serde_json::from_str(&text)?)
}

#[tokio::test]
async fn an_unapproved_browser_origin_is_rejected_on_ws() {
    let (_db_dir, db_path) = test_db("test_ws_origin_reject.db").unwrap();
    let (addr, _handle) =
        start_test_server(origin_server_config(db_path, &["http://approved.example"]))
            .await
            .unwrap();

    let error =
        connect_async(upgrade_request(addr, "/ws", Some("https://attacker.example")).unwrap())
            .await
            .expect_err("an Origin outside the allowance must not upgrade");
    assert_eq!(handshake_status(error), Some(403));
}

#[tokio::test]
async fn an_unapproved_browser_origin_is_rejected_on_the_fallback_path() {
    let (_db_dir, db_path) = test_db("test_ws_origin_reject_fallback.db").unwrap();
    let (addr, _handle) =
        start_test_server(origin_server_config(db_path, &["http://approved.example"]))
            .await
            .unwrap();

    let error =
        connect_async(upgrade_request(addr, "/legacy", Some("https://attacker.example")).unwrap())
            .await
            .expect_err("the compatibility fallback applies the same Origin policy");
    assert_eq!(handshake_status(error), Some(403));
}

#[tokio::test]
async fn an_approved_browser_origin_connects_and_authenticates() {
    let (_db_dir, db_path) = test_db("test_ws_origin_approved.db").unwrap();
    let (addr, _handle) =
        start_test_server(origin_server_config(db_path, &["http://approved.example"]))
            .await
            .unwrap();

    let (mut ws_stream, _) =
        connect_async(upgrade_request(addr, "/ws", Some("http://approved.example")).unwrap())
            .await
            .expect("an approved browser origin connects");

    let reply = authenticate_with(&mut ws_stream, "test_token")
        .await
        .unwrap();
    assert_eq!(reply["payload"]["status"], "success");
}

#[tokio::test]
async fn an_approved_origin_is_not_a_credential() {
    let (_db_dir, db_path) = test_db("test_ws_origin_not_credential.db").unwrap();
    let (addr, _handle) =
        start_test_server(origin_server_config(db_path, &["http://approved.example"]))
            .await
            .unwrap();

    let (mut ws_stream, _) =
        connect_async(upgrade_request(addr, "/ws", Some("http://approved.example")).unwrap())
            .await
            .expect("an approved browser origin connects");

    let reply = authenticate_with(&mut ws_stream, "wrong_token")
        .await
        .unwrap();
    assert_eq!(
        reply["payload"]["status"], "failed",
        "Origin bounds browser admission; it never replaces the Server Token"
    );
}

#[tokio::test]
async fn an_origin_less_client_stays_compatible() {
    let (_db_dir, db_path) = test_db("test_ws_origin_less.db").unwrap();
    let (addr, _handle) =
        start_test_server(origin_server_config(db_path, &["http://approved.example"]))
            .await
            .unwrap();

    let (mut ws_stream, _) = connect_async(upgrade_request(addr, "/ws", None).unwrap())
        .await
        .expect("CLI/Agent clients do not present Origin and must stay compatible");

    let reply = authenticate_with(&mut ws_stream, "test_token")
        .await
        .unwrap();
    assert_eq!(reply["payload"]["status"], "success");
}

// ── Canonical hostname Origin policy (#4588 SC-02) ──────────────────────────
//
// The migrated allowance keeps the preserved nhome.local HTTP LAN origins and
// the legacy nested bestnathan.top origins during migration, and names the new
// canonical single-label hosts over HTTPS only (the actual TLS edge redirects
// HTTP→HTTPS for the new names). These tests prove the upgrade boundary accepts
// exactly the intended hosts and refuses unauthorized ones, without widening
// trust or downgrading secure transport.

/// The post-migration production allowance shape (#4588): nhome.local HTTP
/// preserved, legacy nested HTTPS retained for compatibility, canonical
/// single-label hosts HTTPS-only.
const CANONICAL_PRODUCTION_ORIGINS: &[&str] = &[
    "http://nession.nhome.local",
    "http://ui.nession.nhome.local",
    "http://nession.bestnathan.top",
    "https://nession.bestnathan.top",
    "http://ui.nession.bestnathan.top",
    "https://ui.nession.bestnathan.top",
    "https://ui-nession.bestnathan.top",
];

#[tokio::test]
async fn canonical_https_browser_origins_connect_and_authenticate() {
    let (_db_dir, db_path) = test_db("test_ws_canonical_https.db").unwrap();
    let (addr, _handle) =
        start_test_server(origin_server_config(db_path, CANONICAL_PRODUCTION_ORIGINS))
            .await
            .unwrap();

    for origin in [
        "https://nession.bestnathan.top",
        "https://ui-nession.bestnathan.top",
    ] {
        let (mut ws_stream, _) = connect_async(upgrade_request(addr, "/ws", Some(origin)).unwrap())
            .await
            .unwrap_or_else(|error| panic!("canonical origin {origin} must connect: {error}"));
        let reply = authenticate_with(&mut ws_stream, "test_token")
            .await
            .unwrap();
        assert_eq!(reply["payload"]["status"], "success", "{origin}");
    }
}

#[tokio::test]
async fn preserved_nhome_local_http_origins_still_connect() {
    let (_db_dir, db_path) = test_db("test_ws_nhome_preserved.db").unwrap();
    let (addr, _handle) =
        start_test_server(origin_server_config(db_path, CANONICAL_PRODUCTION_ORIGINS))
            .await
            .unwrap();

    for origin in [
        "http://nession.nhome.local",
        "http://ui.nession.nhome.local",
    ] {
        let (mut ws_stream, _) = connect_async(upgrade_request(addr, "/ws", Some(origin)).unwrap())
            .await
            .unwrap_or_else(|error| panic!("nhome.local origin {origin} preserved: {error}"));
        let reply = authenticate_with(&mut ws_stream, "test_token")
            .await
            .unwrap();
        assert_eq!(reply["payload"]["status"], "success", "{origin}");
    }
}

#[tokio::test]
async fn a_canonical_host_cleartext_origin_is_not_a_secure_downgrade() {
    let (_db_dir, db_path) = test_db("test_ws_canonical_http_refused.db").unwrap();
    let (addr, _handle) =
        start_test_server(origin_server_config(db_path, CANONICAL_PRODUCTION_ORIGINS))
            .await
            .unwrap();

    // The new canonical UI host is HTTPS-only in the allowance: a cleartext
    // browser origin for it is refused, so the migration cannot downgrade the
    // secure transport a client derives from its HTTPS page.
    let error = connect_async(
        upgrade_request(addr, "/ws", Some("http://ui-nession.bestnathan.top")).unwrap(),
    )
    .await
    .expect_err("cleartext canonical origin must be refused");
    assert_eq!(handshake_status(error), Some(403));
}

#[tokio::test]
async fn unauthorized_hosts_are_refused_even_under_the_canonical_suffix() {
    let (_db_dir, db_path) = test_db("test_ws_canonical_unauthorized.db").unwrap();
    let (addr, _handle) =
        start_test_server(origin_server_config(db_path, CANONICAL_PRODUCTION_ORIGINS))
            .await
            .unwrap();

    for origin in [
        "https://evil.bestnathan.top",
        "https://ui-nession.bestnathan.top.evil.example",
        "https://nession.bestnathan.top:8443",
        "https://attacker.example",
        "null",
    ] {
        let error = connect_async(upgrade_request(addr, "/ws", Some(origin)).unwrap())
            .await
            .expect_err("unauthorized origin must be refused");
        assert_eq!(handshake_status(error), Some(403), "{origin}");
    }
}

#[tokio::test]
async fn an_empty_presented_token_is_refused_when_one_is_configured() {
    let (_db_dir, db_path) = test_db("test_ws_empty_token.db").unwrap();
    let (addr, _handle) = start_test_server(origin_server_config(db_path, &[]))
        .await
        .unwrap();

    let (mut ws_stream, _) = connect_async(upgrade_request(addr, "/ws", None).unwrap())
        .await
        .expect("connect");

    let reply = authenticate_with(&mut ws_stream, "").await.unwrap();
    assert_eq!(
        reply["payload"]["status"], "failed",
        "a missing credential must not authenticate a configured Server"
    );
}

#[tokio::test]
async fn an_unreadable_auth_frame_is_refused_when_one_is_configured() {
    let (_db_dir, db_path) = test_db("test_ws_malformed_auth.db").unwrap();
    let (addr, _handle) = start_test_server(origin_server_config(db_path, &[]))
        .await
        .unwrap();

    let (mut ws_stream, _) = connect_async(upgrade_request(addr, "/ws", None).unwrap())
        .await
        .expect("connect");

    // `{}` cannot be read as `ClientAuthPayload`; the handler maps an
    // unreadable handshake to an empty token, which must fail closed.
    let auth_msg = serde_json::json!({
        "msg_type": "server.auth",
        "id": "malformed-auth-1",
        "timestamp": current_timestamp(),
        "payload": {}
    });
    ws_stream
        .send(tokio_tungstenite::tungstenite::Message::Text(
            auth_msg.to_string(),
        ))
        .await
        .unwrap();
    let response = ws_stream.next().await.unwrap().unwrap();
    let text = match response {
        tokio_tungstenite::tungstenite::Message::Text(text) => text,
        other => panic!("Expected text response, got {other:?}"),
    };
    let reply: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(reply["payload"]["status"], "failed");
}

#[tokio::test]
async fn an_agent_registration_with_a_wrong_token_is_rejected() {
    let (_db_dir, db_path) = test_db("test_ws_agent_wrong_token.db").unwrap();
    let (addr, _handle) = start_test_server(origin_server_config(db_path, &[]))
        .await
        .unwrap();

    let (mut ws_stream, _) = connect_async(upgrade_request(addr, "/ws", None).unwrap())
        .await
        .expect("connect");

    let register_msg = serde_json::json!({
        "msg_type": "server.agent.register",
        "id": "wrong-agent-token",
        "timestamp": current_timestamp(),
        "payload": {
            "agent_id": "wrong-token-agent",
            "hostname": "test_host",
            "ip_address": "127.0.0.1",
            "port": 8080,
            "auth_token": "wrong_token",
            "protocol_manifest": {
                "provider": "test-agent",
                "protocols": {"git.status": {"versions": [1], "wire": ["git.status"]}}
            },
            "metadata": {
                "tmux_version": "3.3a",
                "os_version": "Linux",
                "nession_version": "0.1.0"
            },
        }
    });
    ws_stream
        .send(tokio_tungstenite::tungstenite::Message::Text(
            register_msg.to_string(),
        ))
        .await
        .unwrap();

    let response = ws_stream.next().await.unwrap().unwrap();
    let text = match response {
        tokio_tungstenite::tungstenite::Message::Text(text) => text,
        other => panic!("Expected text response, got {other:?}"),
    };
    let reply: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(reply["msg_type"], "server.agent.register");
    assert_eq!(reply["payload"]["status"], "rejected");
}

/// The Agent's *control* WebSocket is healthy throughout the artificial
/// Relay-leg partition. Exercise production heartbeats and poll WS ping/pong;
/// otherwise a 45s fault-injection test could accidentally expire an unrelated
/// 30s control registration and call that false failure a half-open detection.
fn keep_mock_agent_control_healthy(agent: TestWs) {
    tokio::spawn(async move {
        let (mut sink, mut stream) = agent.split();
        let mut heartbeat = tokio::time::interval(std::time::Duration::from_secs(30));
        let mut ordinal = 0u64;
        loop {
            tokio::select! {
                _ = heartbeat.tick() => {
                    ordinal += 1;
                    let frame = serde_json::json!({
                        "msg_type": "control.heartbeat",
                        "id": format!("half-open-control-heartbeat-{ordinal}"),
                        "timestamp": current_timestamp(),
                        "payload": {
                            "agent_id": "a1",
                            "status": "online",
                            "session_count": 1,
                            "active_sessions": 1,
                        },
                    });
                    if sink
                        .send(tokio_tungstenite::tungstenite::Message::Text(
                            frame.to_string(),
                        ))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                msg = stream.next() => {
                    if !matches!(msg, Some(Ok(_))) {
                        break;
                    }
                }
            }
        }
    });
}

/// #4065: the first Relay→Agent TCP/WebSocket stays open after a successful
/// authenticated attach but deliberately stops reading frames. Unlike a socket
/// close this never sends FIN/RST or pong, so it exercises the *ongoing* 45s
/// Agent-leg watchdog. Later dials answer normally for detach and reattach.
/// The real Server and browser protocol connections remain live throughout.
async fn start_half_open_agent_endpoint() -> anyhow::Result<MockAgentEndpoint> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let (tx, frames) = tokio::sync::mpsc::unbounded_channel();

    tokio::spawn(async move {
        let mut partition_first_relay = true;
        while let Ok((tcp, _)) = listener.accept().await {
            let half_open = partition_first_relay;
            partition_first_relay = false;
            let tx = tx.clone();
            tokio::spawn(async move {
                let Ok(ws) = tokio_tungstenite::accept_async(tcp).await else {
                    return;
                };
                let (mut sink, mut read) = ws.split();
                while let Some(Ok(message)) = read.next().await {
                    let tokio_tungstenite::tungstenite::Message::Text(text) = message else {
                        continue;
                    };
                    let Ok(request) = serde_json::from_str::<serde_json::Value>(&text) else {
                        continue;
                    };
                    let attach = request.get("msg_type").and_then(serde_json::Value::as_str)
                        == Some("agent.attach");
                    if is_relay_request(&request) {
                        let response = mock_agent_relay_reply(&request);
                        if sink
                            .send(tokio_tungstenite::tungstenite::Message::Text(
                                response.to_string(),
                            ))
                            .await
                            .is_err()
                        {
                            return;
                        }
                    }
                    if tx.send(request).is_err() {
                        return;
                    }
                    if half_open && attach {
                        // Hold both live TCP halves while *never* polling
                        // read again. Ping receives no automatic tungstenite
                        // pong; this is a silent partition, not graceful EOF.
                        // Both halves stay owned by this async task across
                        // the pending read. The loop cannot advance or drop
                        // either socket half until the test runtime ends.
                        std::future::pending::<()>().await;
                    }
                }
            });
        }
    });
    Ok(MockAgentEndpoint { addr, frames })
}

/// #4065 SC-01/02/03: real Server + two browser WebSockets + an authenticated
/// Agent control socket and a silent-partitioned Agent-facing relay socket.
/// Assert the specific client-visible close *reason*, bounded completion,
/// preserved Session registration, and one fresh input on the replacement
/// relay without replaying it twice.
#[tokio::test]
async fn half_open_relay_reports_reason_and_reattaches() -> anyhow::Result<()> {
    use tokio_tungstenite::tungstenite::Message;

    let (_db_dir, server, _handle) =
        start_ownership_server("test_ws_agent_leg_half_open_4065.db").await?;
    let mut endpoint = start_half_open_agent_endpoint().await?;
    let mut agent = connect_agent_on_port(server, "a1", endpoint.addr.port()).await?;
    send_json(&mut agent, session_update("a1", "dev")).await?;
    keep_mock_agent_control_healthy(agent);

    let mut browser = connect_client(server).await?;
    wait_for_session(&mut browser, "a1:dev").await?;
    send_json(
        &mut browser,
        serde_json::json!({
            "msg_type": "server.session.relay.begin",
            "id": "half-open-first",
            "timestamp": current_timestamp(),
            "payload": {"session_id": "a1:dev", "cols": 80, "rows": 24},
        }),
    )
    .await?;
    let first = expect_frame_of_type(
        &mut endpoint.frames,
        "agent.attach",
        std::time::Duration::from_secs(30),
    )
    .await?;
    anyhow::ensure!(
        first["payload"]["session_name"] == "dev",
        "the first Relay must attach before the partition"
    );

    let started = tokio::time::Instant::now();
    let reason = tokio::time::timeout(std::time::Duration::from_secs(70), async {
        loop {
            match browser.next().await {
                Some(Ok(Message::Close(Some(frame)))) => {
                    return Ok::<String, anyhow::Error>(frame.reason.to_string())
                }
                Some(Ok(Message::Close(None))) => {
                    anyhow::bail!("half-open has no client-visible reason")
                }
                Some(Ok(_)) => {}
                Some(Err(error)) => return Err(error.into()),
                None => anyhow::bail!("half-open closed without reason"),
            }
        }
    })
    .await
    .map_err(|_| {
        anyhow::anyhow!("Agent-leg half-open timeout did not retire the live Relay within 70s")
    })??;
    anyhow::ensure!(
        reason == "relay-agent-half-open",
        "wrong explicit Agent-leg close reason: {reason}"
    );
    anyhow::ensure!(
        started.elapsed() >= std::time::Duration::from_secs(35),
        "Relay disconnected before its documented idle watchdog"
    );

    // The original Agent control socket and registered Session were never
    // retired by that relay-local failure.
    let mut reconnect = connect_client(server).await?;
    anyhow::ensure!(
        listed_session_ids(&mut reconnect)
            .await?
            .contains(&"a1:dev".to_string()),
        "half-open Relay cleanup lost the persisted Session"
    );

    send_json(
        &mut reconnect,
        session_attach_request("half-open-reattach", "a1:dev", "relay"),
    )
    .await?;
    let attached = next_reply(
        &mut reconnect,
        &["half-open-reattach"],
        std::time::Duration::from_secs(30),
    )
    .await?;
    anyhow::ensure!(
        payload_of(&attached, "server.session.attach")?["status"] == "success",
        "the replacement browser cannot reattach to the Session"
    );
    send_json(
        &mut reconnect,
        serde_json::json!({
            "msg_type": "server.session.relay.begin",
            "id": "half-open-second",
            "timestamp": current_timestamp(),
            "payload": {"session_id": "a1:dev", "cols": 80, "rows": 24},
        }),
    )
    .await?;
    let second = expect_frame_of_type(
        &mut endpoint.frames,
        "agent.attach",
        std::time::Duration::from_secs(30),
    )
    .await?;
    anyhow::ensure!(
        second["payload"]["session_name"] == "dev",
        "a new Agent-side Relay never attached"
    );

    send_json(
        &mut reconnect,
        serde_json::json!({
            "msg_type": "agent.terminal.input",
            "id": "half-open-input-once",
            "timestamp": current_timestamp(),
            "payload": {"session_name": "dev", "data": "QQ=="},
        }),
    )
    .await?;
    let forwarded = expect_frame_of_type(
        &mut endpoint.frames,
        "agent.terminal.input",
        std::time::Duration::from_secs(30),
    )
    .await?;
    anyhow::ensure!(
        forwarded["id"] == "half-open-input-once" && forwarded["payload"]["data"] == "QQ==",
        "the new Relay lost or rewrote input"
    );
    no_frame_of_type_within(
        &mut endpoint.frames,
        "agent.terminal.input",
        std::time::Duration::from_millis(200),
    )
    .await?;
    Ok(())
}

/// #4065 SC-01: a *responsive* idle Agent leg must survive more than the
/// production 45-second watchdog, not only a 100ms model-time Unit fixture.
/// Real tungstenite peers process ping/pong while both connections are idle.
/// A terminal frame sent after 50 seconds must still reach the same Agent.
#[tokio::test]
async fn healthy_idle_agent_leg_survives_full_watchdog() -> anyhow::Result<()> {
    use tokio_tungstenite::tungstenite::Message;

    let (_db_dir, server, _handle) =
        start_ownership_server("test_ws_agent_idle_healthy_4065.db").await?;
    let mut endpoint = start_mock_agent_endpoint().await?;
    let mut agent = connect_agent_on_port(server, "a1", endpoint.addr.port()).await?;
    send_json(&mut agent, session_update("a1", "dev")).await?;
    keep_mock_agent_control_healthy(agent);

    let mut browser = connect_client(server).await?;
    wait_for_session(&mut browser, "a1:dev").await?;
    send_json(
        &mut browser,
        serde_json::json!({
            "msg_type": "server.session.relay.begin",
            "id": "idle-healthy-first",
            "timestamp": current_timestamp(),
            "payload": {"session_id": "a1:dev", "cols": 80, "rows": 24},
        }),
    )
    .await?;
    let attached = expect_frame_of_type(
        &mut endpoint.frames,
        "agent.attach",
        std::time::Duration::from_secs(30),
    )
    .await?;
    anyhow::ensure!(
        attached["payload"]["session_name"] == "dev",
        "healthy Agent never completed authenticated Relay attach"
    );

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(51);
    while tokio::time::Instant::now() < deadline {
        // Continue polling the browser WebSocket to answer its own 10s
        // keepalives; otherwise the *browser* could appear half-open too.
        match tokio::time::timeout(std::time::Duration::from_secs(4), browser.next()).await {
            Err(_)
            | Ok(Some(Ok(Message::Text(_))))
            | Ok(Some(Ok(Message::Pong(_))))
            | Ok(Some(Ok(Message::Binary(_)))) => {}
            Ok(Some(Ok(Message::Ping(payload)))) => {
                // A live browser also answers keepalive probes on its own
                // socket. Keep this independent of the Agent-leg watchdog.
                browser.send(Message::Pong(payload)).await?;
            }
            Ok(Some(Ok(Message::Close(frame)))) => {
                anyhow::bail!("healthy idle Relay closed: {frame:?}")
            }
            Ok(Some(Ok(other))) => {
                anyhow::bail!("healthy idle Relay terminated: {other:?}")
            }
            Ok(Some(Err(error))) => return Err(error.into()),
            Ok(None) => anyhow::bail!("healthy idle Relay vanished"),
        }
    }

    send_json(
        &mut browser,
        serde_json::json!({
            "msg_type": "agent.terminal.input",
            "id": "healthy-after-watchdog",
            "timestamp": current_timestamp(),
            "payload": {"session_name": "dev", "data": "Qg=="},
        }),
    )
    .await?;
    let forwarded = expect_frame_of_type(
        &mut endpoint.frames,
        "agent.terminal.input",
        std::time::Duration::from_secs(30),
    )
    .await?;
    anyhow::ensure!(
        forwarded["id"] == "healthy-after-watchdog" && forwarded["payload"]["data"] == "Qg==",
        "healthy but idle Agent could not resume terminal input"
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// Explicit-Agent directory routing (#4869)
// ---------------------------------------------------------------------------

/// Register an Agent that advertises `agent.directory.list`.
///
/// Two fake Agents can each answer a command, so "which connection received
/// it?" is observable instead of inferred from a registry read.
async fn connect_directory_agent(
    addr: std::net::SocketAddr,
    agent_id: &str,
) -> anyhow::Result<TestWs> {
    let (mut ws, _) = connect_async(format!("ws://{addr}")).await?;
    send_json(
        &mut ws,
        serde_json::json!({
            "msg_type": "server.agent.register",
            "id": format!("register-{agent_id}"),
            "timestamp": current_timestamp(),
            "payload": {
                "agent_id": agent_id,
                "hostname": "test_host",
                "ip_address": "127.0.0.1",
                "port": 8080,
                "auth_token": "test_token",
                "agent_token": agent_token_for(agent_id),
                "protocol_manifest": {
                    "provider": "test-agent",
                    "protocols": {
                        "agent.directory.list": {
                            "versions": [1],
                            "wire": ["agent.directory.list"]
                        }
                    }
                },
                "metadata": {
                    "tmux_version": "3.3a",
                    "os_version": "Linux",
                    "nession_version": "0.1.0"
                },
            },
        }),
    )
    .await?;
    let reply = next_json(&mut ws).await?;
    let payload = payload_of(&reply, "server.agent.register")?;
    anyhow::ensure!(
        payload.get("status").and_then(serde_json::Value::as_str) == Some("accepted"),
        "directory agent registration must be accepted: {reply}"
    );
    Ok(ws)
}

fn directory_request(id: &str, agent_id: &str, path: &str) -> serde_json::Value {
    serde_json::json!({
        "msg_type": "server.agent.directory.list",
        "id": id,
        "timestamp": current_timestamp(),
        "payload": { "agent_id": agent_id, "path": path },
    })
}

fn directory_entry(name: &str) -> serde_json::Value {
    serde_json::json!({
        "name": name,
        "path": name,
        "full_path": format!("/host/{name}"),
        "is_dir": true,
        "size": 0,
        "modified": 0,
        "mime_type": "inode/directory",
        "is_binary": false,
    })
}

fn directory_command_reply(
    request: &serde_json::Value,
    name: &str,
) -> anyhow::Result<serde_json::Value> {
    let request_id = request
        .pointer("/payload/request_id")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("directory command carries payload.request_id"))?;
    Ok(serde_json::json!({
        "msg_type": "server.agent.command-response",
        "id": format!("response-{name}"),
        "timestamp": current_timestamp(),
        "payload": {
            "request_id": request_id,
            "command": "directory.list",
            "success": true,
            "path": "/host",
            "entries": [directory_entry(name)],
            "truncated": false,
        },
    }))
}

#[tokio::test]
async fn test_directory_listing_is_delivered_only_to_the_named_agent() {
    let (_db_dir, addr, handle) = start_ownership_server("directory_routing.db")
        .await
        .unwrap();
    let mut agent_a = connect_directory_agent(addr, "dir-agent-a").await.unwrap();
    let mut agent_b = connect_directory_agent(addr, "dir-agent-b").await.unwrap();
    let mut client = connect_client(addr).await.unwrap();

    // Two online Agents that both advertise the operation: the answer names
    // the host, so routing is proved by *which* fake Agent received the
    // command, not by both of them being online.
    send_json(
        &mut client,
        directory_request("dir-a", "dir-agent-a", "/host/a"),
    )
    .await
    .unwrap();
    let command = tokio::time::timeout(std::time::Duration::from_secs(5), next_json(&mut agent_a))
        .await
        .expect("the Named Agent must receive the command")
        .unwrap();
    assert_eq!(command["msg_type"], "agent.directory.list", "{command}");
    assert_eq!(command["payload"]["path"], "/host/a");
    assert!(
        tokio::time::timeout(
            std::time::Duration::from_millis(300),
            next_json(&mut agent_b)
        )
        .await
        .is_err(),
        "the other Agent must not receive the command"
    );

    send_json(
        &mut agent_a,
        directory_command_reply(&command, "from-a").unwrap(),
    )
    .await
    .unwrap();
    let reply = next_reply(&mut client, &["dir-a"], std::time::Duration::from_secs(5))
        .await
        .unwrap();
    let payload = payload_of(&reply, "server.agent.directory.list").unwrap();
    assert_eq!(payload["success"], true, "{reply}");
    assert_eq!(payload["entries"][0]["name"], "from-a", "{reply}");

    // Same request shape, other Agent: the other host answers.
    send_json(
        &mut client,
        directory_request("dir-b", "dir-agent-b", "/host/b"),
    )
    .await
    .unwrap();
    let command_b =
        tokio::time::timeout(std::time::Duration::from_secs(5), next_json(&mut agent_b))
            .await
            .expect("the second Agent must receive its own command")
            .unwrap();
    assert_eq!(command_b["payload"]["path"], "/host/b");
    send_json(
        &mut agent_b,
        directory_command_reply(&command_b, "from-b").unwrap(),
    )
    .await
    .unwrap();
    let reply_b = next_reply(&mut client, &["dir-b"], std::time::Duration::from_secs(5))
        .await
        .unwrap();
    let payload_b = payload_of(&reply_b, "server.agent.directory.list").unwrap();
    assert_eq!(payload_b["entries"][0]["name"], "from-b", "{reply_b}");

    // An older registered Agent advertising no such unit is refused before
    // any command is sent, and stays usable for everything else.
    let mut legacy = connect_agent(addr, "dir-agent-legacy").await.unwrap();
    send_json(
        &mut client,
        directory_request("dir-legacy", "dir-agent-legacy", "/host/a"),
    )
    .await
    .unwrap();
    let legacy_reply = next_reply(
        &mut client,
        &["dir-legacy"],
        std::time::Duration::from_secs(5),
    )
    .await
    .unwrap();
    let legacy_payload = payload_of(&legacy_reply, "server.agent.directory.list").unwrap();
    assert_eq!(legacy_payload["success"], false, "{legacy_reply}");
    assert_eq!(
        legacy_payload["error_kind"], "unsupported",
        "{legacy_reply}"
    );
    assert!(
        tokio::time::timeout(
            std::time::Duration::from_millis(300),
            next_json(&mut legacy)
        )
        .await
        .is_err(),
        "an unsupported Agent must receive no directory command"
    );

    // An Agent the Server does not know is reported as offline, never
    // borrowed from another online Agent.
    send_json(
        &mut client,
        directory_request("dir-unknown", "dir-agent-unknown", "/host/a"),
    )
    .await
    .unwrap();
    let unknown_reply = next_reply(
        &mut client,
        &["dir-unknown"],
        std::time::Duration::from_secs(5),
    )
    .await
    .unwrap();
    let unknown_payload = payload_of(&unknown_reply, "server.agent.directory.list").unwrap();
    assert_eq!(unknown_payload["error_kind"], "offline", "{unknown_reply}");

    handle.abort();
}
