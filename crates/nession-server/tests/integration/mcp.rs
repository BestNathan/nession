// Integration-test target: `clippy.toml` allows `unwrap`/`expect` and slice
// indexing in tests, but clippy does not recognise a separate integration
// test binary as "tests" for the `*-in-tests` configuration. Restate the same
// policy for this file instead of contorting every helper to return Result.
#![allow(clippy::expect_used, clippy::indexing_slicing)]

//! Integration tests for the Server-hosted MCP endpoint (`#565`).
//!
//! These exercise the real listener, real auth and the real route table. The
//! HTTP client is hand-rolled on a TCP socket because the property under test
//! is the transport contract itself: one request head, `Connection: close`,
//! bearer auth and JSON responses.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use nession_common::config::{McpConfig, ServerConfig};
use nession_protocol::contracts::project::v1::{ProjectLocation, ProjectSessionDefaults};
use nession_server::db::{Database, ProjectRow};
use nession_server::server::WebSocketServer;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message as WsMessage;

pub(crate) const TOKEN: &str = "server-test-token";

pub(crate) struct HttpResponse {
    pub(crate) status: u16,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: String,
}

impl HttpResponse {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    fn decoded_body(&self) -> String {
        let chunked = self
            .header("transfer-encoding")
            .is_some_and(|value| value.to_ascii_lowercase().contains("chunked"));
        if !chunked {
            return self.body.clone();
        }
        let mut decoded = String::new();
        let mut rest = self.body.as_str();
        while let Some((size_line, tail)) = rest.split_once("\r\n") {
            let size = usize::from_str_radix(size_line.trim(), 16).unwrap_or(0);
            if size == 0 {
                break;
            }
            let Some(chunk) = tail.get(..size) else {
                break;
            };
            decoded.push_str(chunk);
            let Some(next) = tail.get(size + 2..) else {
                break;
            };
            rest = next;
        }
        decoded
    }

    pub(crate) fn json(&self) -> Value {
        let body = self.decoded_body();
        if let Ok(value) = serde_json::from_str::<Value>(&body) {
            return value;
        }
        for event in body.split("\n\n") {
            let mut data = String::new();
            for line in event.lines() {
                if let Some(rest) = line.strip_prefix("data:") {
                    if !data.is_empty() {
                        data.push('\n');
                    }
                    data.push_str(rest.trim_start());
                }
            }
            if let Ok(value) = serde_json::from_str::<Value>(&data) {
                return value;
            }
        }
        panic!("no JSON payload in response: {}", self.body)
    }
}

pub(crate) async fn start_server(
    mcp: McpConfig,
) -> (SocketAddr, tokio::task::JoinHandle<()>, Arc<Database>) {
    let config = ServerConfig {
        listen_address: "127.0.0.1:0".to_string(),
        auth_token: "server-test-token".to_string(),
        heartbeat_interval_secs: 10,
        heartbeat_timeout_secs: 60,
        image_blob_dir: std::env::temp_dir()
            .join(format!("nession-test-images-{}", uuid::Uuid::new_v4()))
            .join("blobs")
            .to_string_lossy()
            .into_owned(),
        image_build_dir: std::env::temp_dir()
            .join(format!("nession-test-images-{}", uuid::Uuid::new_v4()))
            .join("build")
            .to_string_lossy()
            .into_owned(),
        db_path: String::new(),
        mcp,
        ..Default::default()
    };
    let db = Database::new(":memory:").await.expect("database");
    let db = Arc::new(db);
    let mut server = WebSocketServer::new(config, Arc::clone(&db))
        .await
        .expect("server");
    let addr = server.local_addr().expect("address");
    let handle = tokio::spawn(async move {
        let _ = server
            .run(nession_common::readiness::Readiness::Unwatched)
            .await;
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    (addr, handle, db)
}

pub(crate) fn enabled_mcp() -> McpConfig {
    McpConfig {
        enabled: true,
        ..Default::default()
    }
}

/// The approved public descriptor for one canonical Tool, as the owning
/// Agent's manifest carries it (#4825).
///
/// The routing tests below use real canonical contracts rather than invented
/// Tool names: the Server publishes only descriptors in its source-pinned
/// inventory, and a fixture that bypassed that rule would prove a catalog the
/// product never serves.
fn canonical_tool(name: &str) -> Value {
    let catalog = nession_mcp::CanonicalOwnerCatalog::builtin().expect("canonical inventory");
    let descriptor = catalog
        .tool(name)
        .unwrap_or_else(|| panic!("`{name}` is not in the approved public catalog"))
        .descriptor
        .clone();
    serde_json::to_value(descriptor).expect("descriptor serializes")
}

fn canonical_manifest(tools: &[&str]) -> Value {
    json!({
        "manifest_version": 1,
        "tools": tools
            .iter()
            .map(|name| canonical_tool(name))
            .collect::<Vec<_>>(),
    })
}

pub(crate) async fn send(
    addr: SocketAddr,
    method: &str,
    path: &str,
    token: Option<&str>,
    session: Option<&str>,
    body: &str,
) -> Option<HttpResponse> {
    let mut stream = TcpStream::connect(addr).await.ok()?;
    let mut head = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nAccept: application/json, \
         text/event-stream\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
         Connection: close\r\n",
        body.len()
    );
    if let Some(token) = token {
        head.push_str(&format!("Authorization: Bearer {token}\r\n"));
    }
    if let Some(session) = session {
        head.push_str(&format!("Mcp-Session-Id: {session}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).await.ok()?;
    stream.write_all(body.as_bytes()).await.ok()?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.ok()?;
    let text = String::from_utf8_lossy(&raw);
    let (head, body) = text.split_once("\r\n\r\n")?;
    let mut lines = head.split("\r\n");
    let status = lines
        .next()?
        .split_whitespace()
        .nth(1)?
        .parse::<u16>()
        .ok()?;
    let headers = lines
        .filter_map(|line| {
            line.split_once(':')
                .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        })
        .collect();
    Some(HttpResponse {
        status,
        headers,
        body: body.to_string(),
    })
}

pub(crate) async fn initialize(addr: SocketAddr) -> String {
    let body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-03-26",
            "capabilities": {},
            "clientInfo": { "name": "test", "version": "1" }
        }
    })
    .to_string();
    let response = send(addr, "POST", "/mcp", Some(TOKEN), None, &body)
        .await
        .expect("initialize response");
    assert_eq!(response.status, 200, "{}", response.body);
    response
        .header("Mcp-Session-Id")
        .expect("initialize assigns a session")
        .to_string()
}

pub(crate) async fn call_tool(
    addr: SocketAddr,
    session: &str,
    name: &str,
    arguments: Value,
) -> Value {
    let body = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": { "name": name, "arguments": arguments }
    })
    .to_string();
    let response = send(addr, "POST", "/mcp", Some(TOKEN), Some(session), &body)
        .await
        .expect("tool response");
    assert_eq!(response.status, 200, "{}", response.body);
    response.json()["result"].clone()
}

pub(crate) fn text_of(result: &Value) -> Value {
    let text = result["content"][0]["text"].as_str().expect("text content");
    serde_json::from_str(text).expect("tool text is JSON")
}

async fn register_agent(
    addr: SocketAddr,
    agent_id: &str,
    ip: &str,
    port: u16,
    receipt_capable: bool,
) -> (
    futures_util::stream::SplitSink<
        tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>,
        WsMessage,
    >,
    futures_util::stream::SplitStream<
        tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>,
    >,
) {
    let (ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}"))
        .await
        .expect("agent socket");
    let (mut sink, stream) = ws.split();
    let protocols = if receipt_capable {
        json!({"agent.session.create-receipt": {"versions":[1], "wire":["agent.session.create-receipt"]}})
    } else {
        json!({})
    };
    let register = json!({
        "msg_type": "server.agent.register",
        "id": "register-1",
        "timestamp": 0,
        "payload": {
            "agent_id": agent_id,
            "hostname": "test-host",
            "ip_address": ip,
            "port": port,
            "auth_token": "server-test-token",
            "protocol_manifest": { "provider": "test-agent", "protocols": protocols },
            "metadata": {
                "tmux_version": "3.3",
                "os_version": "Linux",
                "nession_version": "0.1.0"
            }
        }
    });
    sink.send(WsMessage::Text(register.to_string()))
        .await
        .expect("register");
    (sink, stream)
}

/// Register one Agent advertising a validated contribution manifest (#3778).
async fn register_agent_with_manifest(
    addr: SocketAddr,
    agent_id: &str,
    manifest: Value,
) -> (
    futures_util::stream::SplitSink<
        tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>,
        WsMessage,
    >,
    futures_util::stream::SplitStream<
        tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>,
    >,
) {
    let (ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}"))
        .await
        .expect("agent socket");
    let (mut sink, stream) = ws.split();
    let register = json!({
        "msg_type": "server.agent.register",
        "id": "register-1",
        "timestamp": 0,
        "payload": {
            "agent_id": agent_id,
            "hostname": "test-host",
            "ip_address": "127.0.0.1",
            "port": 19999,
            "auth_token": "server-test-token",
            "protocol_manifest": { "provider": "test-agent", "protocols": {} },
            "mcp_tool_manifest": manifest,
            "metadata": {
                "tmux_version": "3.3",
                "os_version": "Linux",
                "nession_version": "0.1.0"
            }
        }
    });
    sink.send(WsMessage::Text(register.to_string()))
        .await
        .expect("register");
    (sink, stream)
}

/// Answer one command from the Server's command broker.
async fn answer_command(
    sink: &mut futures_util::stream::SplitSink<
        tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>,
        WsMessage,
    >,
    frame: &WsMessage,
    payload: Value,
) {
    let Ok(text) = frame.to_text() else {
        return;
    };
    let Ok(parsed) = serde_json::from_str::<Value>(text) else {
        return;
    };
    let Some(request_id) = parsed["payload"]["request_id"].as_str() else {
        return;
    };
    let command = match parsed["msg_type"].as_str() {
        Some("agent.session.create") => "session.create",
        Some("agent.session.create-receipt") => "session.create-receipt",
        Some("agent.session.kill") => "session.kill",
        Some("agent.session.list" | "agent.session.report") => "sessions.list",
        Some("agent.directory.list") => "directory.list",
        other => panic!("unexpected fixture command {other:?}"),
    };
    let mut answer = payload;
    answer["request_id"] = json!(request_id);
    answer["command"] = json!(command);
    if answer.get("success").is_none() {
        answer["success"] = json!(true);
    }
    let response = json!({
        "msg_type": "server.agent.command-response",
        "id": format!("response-{request_id}"),
        "timestamp": 0,
        "payload": answer
    });
    let _ = sink.send(WsMessage::Text(response.to_string())).await;
}

#[tokio::test]
async fn mcp_disabled_registers_no_http_route() {
    let (addr, _server, _db) = start_server(McpConfig::default()).await;
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize" }).to_string();
    let response = send(addr, "POST", "/mcp", Some(TOKEN), None, &body)
        .await
        .expect("the listener answers HTTP now");
    // The Axum router has no MCP route: an ordinary HTTP client gets an
    // explicit 404 rather than a connection whose owner is unclear.
    assert_eq!(response.status, 404);
}

/// `#3439` SC-01: the Server's HTTP surface is an explicit route table.
///
/// `/ws`, the authorized blob route and the optional MCP endpoint are the only
/// routes. Everything else is a 404, a wrong method is a 405, and an HTTP
/// request to the WebSocket route without an upgrade is refused by the
/// Upgrade extractor rather than upgraded or silently closed.
#[tokio::test]
async fn http_routes_are_explicit_and_methods_are_bounded() {
    let (addr, _server, _db) = start_server(enabled_mcp()).await;

    let unmatched = send(addr, "GET", "/not-a-route", None, None, "")
        .await
        .expect("answer");
    assert_eq!(unmatched.status, 404, "unmatched paths are not served");

    let wrong_method = send(addr, "POST", "/ws", None, None, "")
        .await
        .expect("answer");
    assert_eq!(wrong_method.status, 405);
    assert!(
        wrong_method
            .header("allow")
            .is_some_and(|value| value.contains("GET")),
        "the 405 says which methods the route takes"
    );

    let not_an_upgrade = send(addr, "GET", "/ws", None, None, "")
        .await
        .expect("answer");
    assert_eq!(
        not_an_upgrade.status, 400,
        "an upgrade route rejects a request that did not ask to upgrade"
    );

    let unknown_digest = format!("sha256:{}", "e".repeat(64));
    let unauthenticated_blob = send(
        addr,
        "GET",
        &format!("/images/blobs/{unknown_digest}"),
        None,
        None,
        "",
    )
    .await
    .expect("answer");
    assert_eq!(
        unauthenticated_blob.status, 403,
        "the blob route authenticates before it reads a digest"
    );

    let unknown_blob = send(
        addr,
        "GET",
        &format!("/images/blobs/{unknown_digest}"),
        Some(TOKEN),
        None,
        "",
    )
    .await
    .expect("answer");
    assert_eq!(
        unknown_blob.status, 404,
        "an authenticated unknown digest is a not-found, not an authorization failure"
    );

    let blob_wrong_method = send(
        addr,
        "PUT",
        &format!("/images/blobs/{unknown_digest}"),
        None,
        None,
        "",
    )
    .await
    .expect("answer");
    assert_eq!(blob_wrong_method.status, 405);
}

#[tokio::test]
async fn embedded_mcp_authenticates_and_lists_the_shared_catalog() {
    let (addr, _server, _db) = start_server(enabled_mcp()).await;

    let anonymous = send(
        addr,
        "POST",
        "/mcp",
        None,
        None,
        &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize" }).to_string(),
    )
    .await
    .expect("HTTP answer");
    assert_eq!(anonymous.status, 401);
    assert_eq!(anonymous.header("WWW-Authenticate"), Some("Bearer"));
    // An Agent-owned token cannot authorize Server MCP writes or reads.
    let wrong_host_token = send(
        addr,
        "POST",
        "/mcp",
        Some("durable-agent-token"),
        None,
        &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize" }).to_string(),
    )
    .await
    .expect("wrong host token receives HTTP response");
    assert_eq!(wrong_host_token.status, 401);

    let session = initialize(addr).await;
    let body = json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/list" }).to_string();
    let response = send(addr, "POST", "/mcp", Some(TOKEN), Some(&session), &body)
        .await
        .expect("list response");
    assert_eq!(response.status, 200);
    let tools = response.json()["result"]["tools"]
        .as_array()
        .expect("tools")
        .clone();
    let names: Vec<&str> = tools
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert_eq!(
        names,
        vec![
            "nession_server_list_agents",
            "nession_server_project_list",
            "nession_server_project_get",
            "nession_server_project_create",
            "nession_server_project_update",
            "nession_server_project_location_upsert",
            "nession_server_project_location_observe",
            "nession_server_project_session_list",
            "nession_session_create",
            "nession_server_project_session_create",
            "nession_server_env_list",
            "nession_server_env_get",
            "nession_server_env_write",
            "nession_server_env_delete",
            "nession_server_session_env_binding_get",
            "nession_server_session_env_binding_set",
            "nession_server_session_env_binding_reapply",
            "nession_server_image_list",
            "nession_server_image_pull",
            "nession_server_image_pull_policy_get",
            "nession_server_work_list",
            "nession_server_work_get",
            "nession_server_work_create",
            "nession_server_work_update",
            "nession_server_work_binding_list",
            "nession_server_work_binding_create",
            "nession_server_work_binding_update",
            "nession_server_work_binding_delete",
            "nession_server_worker_list",
            "nession_server_worker_get",
            "nession_server_worker_create",
            "nession_server_worker_update",
            "nession_server_worker_run",
            "nession_server_timer_list",
            "nession_server_timer_get",
            "nession_server_timer_create",
            "nession_server_timer_update",
            "nession_server_timer_pause",
            "nession_server_timer_resume",
            "nession_server_timer_trigger",
            "nession_server_timer_assignments",
            "nession_server_timer_runs",
            "nession_server_timer_run_timeline",
            "nession_server_timer_run_log",
            "nession_server_timer_keep_session",
            "nession_server_timer_cancel_run",
            "nession_memory_status",
            "nession_memory_search",
            "nession_memory_retrieve",
            "nession_memory_curate",
            "nession_memory_retract",
            "nession_agent_list_sessions",
            "nession_agent_kill_session",
            "nession_agent_session_capture",
            "nession_agent_session_input",
            "nession_agent_get_session_metadata",
            "nession_agent_update_session_metadata",
            "nession_agent_mount",
            "nession_agent_mounts",
            "nession_agent_unmount",
        ]
    );
    for removed in [
        "nession_agent_create_session",
        "nession_server_project_delete",
        "nession_server_project_location_remove",
        "nession_server_work_delete",
        "nession_server_worker_delete",
        "nession_server_timer_delete",
        "nession_server_list_sessions",
        "nession_server_get_info",
        "nession_server_capture_session_preview",
        "nession_server_get_session_attach_info",
        "nession_server_create_session",
        "nession_server_kill_session",
        "nession_server_rename_agent",
        "nession_server_delete_agent",
    ] {
        assert!(
            !names.contains(&removed),
            "removed Tool {removed} is still advertised"
        );
    }
}

#[tokio::test]
async fn embedded_mcp_does_not_displace_the_websocket_connection() {
    let (addr, _server, _db) = start_server(enabled_mcp()).await;
    let session = initialize(addr).await;

    // A Web client's handshake and management calls still use the same
    // listener with MCP enabled.
    let (ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}"))
        .await
        .expect("websocket");
    let (mut sink, mut stream) = ws.split();
    sink.send(WsMessage::Text(
        json!({
            "msg_type": "server.auth",
            "id": "auth-1",
            "timestamp": 0,
            "payload": { "auth_token": TOKEN, "client_id": "mcp-coexist" }
        })
        .to_string(),
    ))
    .await
    .expect("auth frame");
    let reply = stream.next().await.expect("auth reply").expect("frame");
    let reply: Value = serde_json::from_str(reply.to_text().expect("text")).expect("json");
    assert_eq!(reply["payload"]["status"], "success");

    sink.send(WsMessage::Text(
        json!({
            "msg_type": "server.agent.list",
            "id": "agents-1",
            "timestamp": 0,
            "payload": {}
        })
        .to_string(),
    ))
    .await
    .expect("agent list frame");
    let reply = stream
        .next()
        .await
        .expect("agent list reply")
        .expect("frame");
    let reply: Value = serde_json::from_str(reply.to_text().expect("text")).expect("json");
    assert_eq!(reply["payload"]["agents"], json!([]));

    // The MCP endpoint is still serving on the same listener.
    let agents = call_tool(addr, &session, "nession_server_list_agents", json!({})).await;
    assert_eq!(agents["isError"], false, "{agents}");
}

#[tokio::test]
async fn embedded_mcp_answers_server_owned_discovery_from_the_registry() {
    let (addr, _server, _db) = start_server(enabled_mcp()).await;
    let session = initialize(addr).await;

    let agents = call_tool(addr, &session, "nession_server_list_agents", json!({})).await;
    assert_eq!(agents["isError"], false);
    assert_eq!(text_of(&agents)["agents"], json!([]));
    assert_eq!(
        agents["structuredContent"],
        json!({ "agents": [] }),
        "a successful Tool call carries the declared structured output"
    );
}

#[tokio::test]
async fn embedded_mcp_node_tools_route_to_the_named_agent() {
    let (addr, _server, _db) = start_server(enabled_mcp()).await;
    let (mut agent_sink, mut agent_stream) =
        register_agent(addr, "agent-1", "127.0.0.1", 19999, false).await;
    // The register acknowledgement.
    let _ = agent_stream.next().await;

    let server_task = tokio::spawn(async move {
        while let Some(Ok(frame)) = agent_stream.next().await {
            let Ok(text) = frame.to_text() else { continue };
            let Ok(parsed) = serde_json::from_str::<Value>(text) else {
                continue;
            };
            match parsed["msg_type"].as_str() {
                Some("agent.session.list") | Some("agent.session.report") => {
                    answer_command(
                        &mut agent_sink,
                        &frame,
                        json!({ "sessions": [{
                            "name": "work",
                            "created_at": 1,
                            "window_count": 1,
                            "attached_clients": 0,
                            "width": 96,
                            "height": 24
                        }] }),
                    )
                    .await;
                }
                Some("agent.session.create") => {
                    let name = parsed["payload"]["name"].as_str().unwrap_or("work");
                    answer_command(&mut agent_sink, &frame, json!({ "session_name": name })).await;
                }
                Some("agent.session.kill") => {
                    // #4302: the Server-embedded route must forward the
                    // caller-observed incarnation on the canonical command.
                    assert_eq!(
                        parsed["payload"]["expected_instance_id"], "instance-a",
                        "the embedded Server route dropped the kill precondition"
                    );
                    answer_command(&mut agent_sink, &frame, json!({})).await;
                }
                _ => {}
            }
        }
    });

    let session = initialize(addr).await;
    let listed = call_tool(
        addr,
        &session,
        "nession_agent_list_sessions",
        json!({ "agent_id": "agent-1" }),
    )
    .await;
    assert_eq!(listed["isError"], false, "{listed}");
    let structured = listed["structuredContent"].clone();
    let listed = text_of(&listed);
    assert_eq!(listed["sessions"][0]["name"], "work");
    assert_eq!(
        structured, listed,
        "structuredContent and the backwards-compatible text must be the same reply"
    );

    // A different Agent is refused rather than redirected.
    let refused = call_tool(
        addr,
        &session,
        "nession_agent_list_sessions",
        json!({ "agent_id": "agent-2" }),
    )
    .await;
    assert_eq!(refused["isError"], true);

    let created = call_tool(
        addr,
        &session,
        "nession_agent_create_session",
        json!({ "agent_id": "agent-1", "name": "work" }),
    )
    .await;
    assert_eq!(
        created["isError"], true,
        "retired create must be refused: {created}"
    );
    let created_error: Value = serde_json::from_str(
        created["content"][0]["text"]
            .as_str()
            .expect("error JSON text"),
    )
    .expect("valid error JSON");
    assert_eq!(created_error["error"]["kind"], "unsupported");
    assert_eq!(created_error["error"]["reason"], "tool_retired");
    assert!(created.get("structuredContent").is_none());
    let hints = created["_meta"]["nession/hints"]
        .as_array()
        .expect("retirement hints in _meta");
    assert_eq!(hints[0]["kind"], "retirement");
    assert_eq!(hints[0]["code"], "tool_retired");
    assert_eq!(hints[0]["replacement"], "nession_session_create");

    let killed = call_tool(
        addr,
        &session,
        "nession_agent_kill_session",
        json!({
            "agent_id": "agent-1",
            "name": "work",
            "expected_instance_id": "instance-a"
        }),
    )
    .await;
    assert_eq!(killed["isError"], false, "{killed}");

    server_task.abort();
}

#[tokio::test]
async fn embedded_mcp_project_tools_use_server_ownership() {
    let (addr, _server, db) = start_server(enabled_mcp()).await;
    let project_id = "project-123e4567-e89b-42d3-a456-426614174000";
    db.insert_project(&ProjectRow {
        project_id: project_id.to_string(),
        revision: 1,
        name: "Server Project".to_string(),
        description: None,
        source: None,
        locations: vec![ProjectLocation::from_legacy(
            project_id,
            "agent-1",
            "/srv/project",
            true,
            1,
            2,
        )],
        session_defaults: Some(ProjectSessionDefaults {
            shell: None,
            env_profile_ids: Vec::new(),
            sandbox_policy_ref: None,
        }),
        image_digest: None,
        created_at: 1,
        updated_at: 2,
    })
    .await
    .expect("insert Project");

    let (mut agent_sink, mut agent_stream) =
        register_agent(addr, "agent-1", "127.0.0.1", 19999, true).await;
    let _ = agent_stream.next().await;
    let sessions: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let task_sessions = Arc::clone(&sessions);
    let server_task = tokio::spawn(async move {
        let mut receipts = std::collections::HashMap::<String, Value>::new();
        while let Some(Ok(frame)) = agent_stream.next().await {
            let Ok(text) = frame.to_text() else { continue };
            let Ok(parsed) = serde_json::from_str::<Value>(text) else {
                continue;
            };
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_secs())
                .unwrap_or_default();
            let snapshot = |names: &[String]| -> Value {
                json!(names
                    .iter()
                    .map(|name| json!({
                        "name": name,
                        "instance_id": format!("instance-{name}"),
                        "created_at": now,
                        "window_count": 1,
                        "attached_clients": 0,
                        "width": 96,
                        "height": 24
                    }))
                    .collect::<Vec<_>>())
            };
            match parsed["msg_type"].as_str() {
                Some("agent.directory.list") => {
                    answer_command(
                        &mut agent_sink,
                        &frame,
                        json!({
                            "success": true, "path": parsed["payload"]["path"],
                            "repository": {"kind":"outside"}, "entries": []
                        }),
                    )
                    .await;
                }
                Some("agent.session.create") => {
                    let name = parsed["payload"]["name"].as_str().unwrap_or("work");
                    task_sessions
                        .lock()
                        .expect("sessions")
                        .push(name.to_string());
                    // The fake Agent echoes the normalized initial context it
                    // received, so a successful MCP reply proves the field
                    // crossed the Server-embedded host boundary (#4761).
                    let initial = parsed["payload"]["initial_metadata"].clone();
                    let mut answer = json!({
                        "session_name": name,
                        "instance_id": format!("instance-{name}")
                    });
                    if initial.is_object() {
                        answer["metadata"] = json!({
                            "revision": 1,
                            "title": initial["title"].clone(),
                            "description": initial["description"].clone(),
                            "tags": initial["tags"].clone(),
                            "created_at": 1,
                            "updated_at": 1
                        });
                    }
                    if parsed["payload"]["persist_receipt"] == true {
                        let id = parsed["payload"]["request_id"].as_str().unwrap();
                        answer["request_id"] = json!(id);
                        answer["success"] = json!(true);
                        answer["command"] = json!("session.create");
                        receipts.insert(id.to_owned(), answer.clone());
                    }
                    answer_command(&mut agent_sink, &frame, answer).await;
                }
                Some("agent.session.create-receipt") => {
                    let query = &parsed["payload"];
                    let receipt = query["command_id"]
                        .as_str()
                        .and_then(|id| receipts.get(id))
                        .filter(|ack| {
                            ack["session_name"] == query["name"]
                                && ack["instance_id"] == query["instance_id"]
                        })
                        .filter(|_| {
                            task_sessions
                                .lock()
                                .unwrap()
                                .iter()
                                .any(|name| query["name"].as_str() == Some(name.as_str()))
                        });
                    answer_command(
                        &mut agent_sink,
                        &frame,
                        json!({"success":receipt.is_some(),"receipt":receipt}),
                    )
                    .await;
                }
                Some("agent.session.kill") => {
                    let name = parsed["payload"]["name"].as_str().unwrap_or_default();
                    task_sessions
                        .lock()
                        .expect("sessions")
                        .retain(|existing| existing != name);
                    answer_command(&mut agent_sink, &frame, json!({})).await;
                }
                Some("agent.session.list") | Some("agent.session.report") => {
                    let names = task_sessions.lock().expect("sessions").clone();
                    answer_command(
                        &mut agent_sink,
                        &frame,
                        json!({ "sessions": snapshot(&names) }),
                    )
                    .await;
                }
                _ => {}
            }
        }
    });

    let session = initialize(addr).await;
    let projects = call_tool(addr, &session, "nession_server_project_list", json!({})).await;
    assert_eq!(projects["isError"], false, "{projects}");
    assert!(
        text_of(&projects)["projects"]
            .as_array()
            .expect("projects")
            .iter()
            .any(|project| project["project_id"] == project_id),
        "{projects}"
    );

    let project = call_tool(
        addr,
        &session,
        "nession_server_project_get",
        json!({ "project_id": project_id }),
    )
    .await;
    assert_eq!(project["isError"], false, "{project}");
    assert_eq!(
        text_of(&project)["locations"][0]["kind"]["type"],
        "existing"
    );
    assert_eq!(
        text_of(&project)["locations"][0]["kind"]["path"],
        "/srv/project"
    );
    assert!(
        text_of(&project)["locations"][0]["location_id"]
            .as_str()
            .is_some_and(|id| id.starts_with("loc-")),
        "{project}"
    );

    let misplaced = call_tool(
        addr,
        &session,
        "nession_session_create",
        json!({
            "agent_id": "agent-1", "name": "misplaced-shell",
            "attempt_id": uuid::Uuid::new_v4().to_string(),
            "scope": {"kind":"standalone","reason":"fixture"},
            "target": {"kind":"existing","working_dir":"/srv/project/subdir"}
        }),
    )
    .await;
    assert_eq!(misplaced["isError"], true, "{misplaced}");
    let correction = text_of(&misplaced);
    assert_eq!(
        correction["error"]["candidate_project_ids"],
        json!([project_id])
    );
    assert!(sessions.lock().expect("sessions").is_empty());

    let arguments = json!({
        "scope": {"kind":"project","project_id": project_id},
        "attempt_id": uuid::Uuid::new_v4().to_string(),
        "agent_id": "agent-1",
        "name": "project-dev",
        "target": { "kind": "existing", "working_dir": "/srv/project" },
        "metadata": {
            "title": "Fix #4760",
            "description": "Repair probe routing",
            "tags": ["bug", "probe"]
        }
    });
    let created = call_tool(addr, &session, "nession_session_create", arguments.clone()).await;
    assert_eq!(created["isError"], false, "{created}");
    let created_reply = text_of(&created);
    assert_eq!(created_reply["project_id"], project_id);
    assert_eq!(
        created_reply["metadata"]["revision"], 1,
        "the Server-embedded MCP host returns the Agent-committed record: {created_reply}"
    );
    assert_eq!(created_reply["metadata"]["title"], "Fix #4760");
    assert_eq!(
        created_reply["metadata"]["tags"],
        json!(["bug", "probe"]),
        "the normalized context crossed the canonical Server payload: {created_reply}"
    );
    assert_eq!(created_reply["instance_id"], "instance-project-dev");

    let replay = call_tool(addr, &session, "nession_session_create", arguments).await;
    assert_eq!(replay["isError"], false, "{replay}");
    assert_eq!(text_of(&replay), created_reply);
    assert_eq!(
        sessions.lock().expect("sessions").as_slice(),
        ["project-dev"]
    );

    let scoped = call_tool(
        addr,
        &session,
        "nession_server_project_session_list",
        json!({ "project_id": project_id }),
    )
    .await;
    assert_eq!(scoped["isError"], false, "{scoped}");
    let scoped = text_of(&scoped);
    assert_eq!(scoped["sessions"][0]["name"], "project-dev");
    assert_eq!(scoped["sessions"][0]["agent_id"], "agent-1");
    assert_eq!(
        scoped["sessions"][0]["instance_id"],
        created_reply["instance_id"]
    );

    let plain = call_tool(
        addr,
        &session,
        "nession_session_create",
        json!({ "agent_id": "agent-1", "name": "plain-shell",
            "attempt_id": uuid::Uuid::new_v4().to_string(),
            "scope": {"kind":"standalone","reason":"isolated shell fixture"},
            "target": {"kind":"existing","working_dir":"/srv/independent"} }),
    )
    .await;
    assert_eq!(plain["isError"], false, "{plain}");

    let listed = call_tool(
        addr,
        &session,
        "nession_agent_list_sessions",
        json!({ "agent_id": "agent-1" }),
    )
    .await;
    assert_eq!(listed["isError"], false, "{listed}");
    let listed = text_of(&listed);
    let project_entry = listed["sessions"]
        .as_array()
        .expect("sessions")
        .iter()
        .find(|entry| entry["name"] == "project-dev")
        .cloned()
        .expect("the Project Session");
    assert_eq!(project_entry["project_id"], project_id);
    assert_eq!(project_entry["instance_id"], created_reply["instance_id"]);
    let plain_entry = listed["sessions"]
        .as_array()
        .expect("sessions")
        .iter()
        .find(|entry| entry["name"] == "plain-shell")
        .cloned()
        .expect("the plain Session");
    assert_eq!(plain_entry["project_id"], Value::Null);

    server_task.abort();
}

/// Hold the canonical Session lane with an Agent ACK. An expired MCP create
/// queued behind it must never dispatch, even after the lane becomes free.
#[tokio::test]
async fn embedded_mcp_abandons_a_queued_scoped_create() {
    let (addr, _server, _db) = start_server(McpConfig {
        tool_timeout_secs: 2,
        ..enabled_mcp()
    })
    .await;
    let (mut sink, mut stream) = register_agent(addr, "agent-1", "127.0.0.1", 19999, false).await;
    let _ = stream.next().await;
    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel();
    let agent = tokio::spawn(async move {
        let mut barrier = Some((started_tx, release_rx));
        let mut creates = 0;
        while let Some(Ok(frame)) = stream.next().await {
            let Ok(text) = frame.to_text() else { continue };
            let Ok(parsed) = serde_json::from_str::<Value>(text) else {
                continue;
            };
            match parsed["msg_type"].as_str() {
                Some("agent.session.kill") => {
                    if let Some((started, release)) = barrier.take() {
                        started.send(()).expect("notify lane owner");
                        release.await.expect("release lane");
                    } else {
                        answer_command(&mut sink, &frame, json!({})).await;
                        return creates;
                    }
                    answer_command(&mut sink, &frame, json!({})).await;
                }
                Some("agent.session.create") => {
                    creates += 1;
                    answer_command(
                        &mut sink,
                        &frame,
                        json!({"session_name":"work","instance_id":"instance-new"}),
                    )
                    .await;
                }
                Some("agent.session.list" | "agent.session.report") => {
                    answer_command(&mut sink, &frame, json!({"sessions":[]})).await;
                }
                _ => {}
            }
        }
        panic!("fixture Agent disconnected before sentinel kill");
    });
    let first = initialize(addr).await;
    let second = initialize(addr).await;
    let kill = json!({"agent_id":"agent-1","name":"work","expected_instance_id":"instance-old"});
    let held_kill = kill.clone();
    let held = tokio::spawn(async move {
        call_tool(addr, &first, "nession_agent_kill_session", held_kill).await
    });
    tokio::time::timeout(Duration::from_secs(10), started_rx)
        .await
        .expect("kill reached Agent")
        .expect("lane held");
    let create = call_tool(addr, &second, "nession_session_create", json!({
        "scope":{"kind":"standalone","reason":"independent fixture"}, "attempt_id":uuid::Uuid::new_v4().to_string(),
        "agent_id":"agent-1","name":"work"
    })).await;
    assert_eq!(text_of(&create)["error"]["kind"], "timeout", "{create}");
    release_tx.send(()).expect("release Agent");
    let _ = held.await.expect("held MCP call completed");
    let sentinel = call_tool(addr, &second, "nession_agent_kill_session", kill).await;
    assert_eq!(sentinel["isError"], false, "{sentinel}");
    assert_eq!(agent.await.expect("observed all ordered commands"), 0);
}

/// `#4767` SC-01 / `#5677` SC-04: the Server-hosted endpoint rejects the
/// retired raw Transcript Tool with a structured `tool_retired` tombstone and
/// migration hints instead of an opaque `unknown tool` error.
#[tokio::test]
async fn embedded_mcp_rejects_the_removed_claude_transcript_tool() {
    let (addr, _server, _db) = start_server(enabled_mcp()).await;
    let session = initialize(addr).await;
    let result = call_tool(
        addr,
        &session,
        "nession_claude_get_transcript",
        json!({
            "agent_id": "agent-1",
            "session_id": "agent-1:dev",
            "conversation_id": "550e8400-e29b-41d4-a716-446655440000"
        }),
    )
    .await;
    assert_eq!(result["isError"], true, "{result}");
    assert!(result.get("structuredContent").is_none(), "{result}");
    let text = result["content"][0]["text"].as_str().expect("error text");
    let parsed: Value = serde_json::from_str(text).expect("valid error JSON");
    assert_eq!(parsed["error"]["kind"], "unsupported", "{parsed}");
    assert_eq!(parsed["error"]["reason"], "tool_retired", "{parsed}");
    let hints = result["_meta"]["nession/hints"]
        .as_array()
        .expect("retirement hints in _meta");
    assert_eq!(hints[0]["kind"], "retirement");
    assert_eq!(hints[0]["code"], "tool_retired");
    assert_eq!(hints[0]["replacement"], "nession_claude_get_conversation");
}

#[tokio::test]
async fn embedded_mcp_refuses_an_unknown_session() {
    let (addr, _server, _db) = start_server(enabled_mcp()).await;
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }).to_string();
    let response = send(addr, "POST", "/mcp", Some(TOKEN), Some("unknown"), &body)
        .await
        .expect("HTTP answer");
    assert_eq!(response.status, 404);
}

#[tokio::test]
async fn embedded_mcp_terminates_a_session_and_then_refuses_it() {
    let (addr, _server, _db) = start_server(enabled_mcp()).await;
    let session = initialize(addr).await;
    let deleted = send(addr, "DELETE", "/mcp", Some(TOKEN), Some(&session), "")
        .await
        .expect("delete response");
    assert!(deleted.status < 300, "DELETE returned {}", deleted.status);

    let body = json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }).to_string();
    let reused = send(addr, "POST", "/mcp", Some(TOKEN), Some(&session), &body)
        .await
        .expect("HTTP answer");
    assert_eq!(reused.status, 404);
}

/// `#4767`: a registered Agent is an authenticated control-plane peer and may
/// reuse the Server's tool routing for a bounded cross-Agent read. The target
/// checks still decide; this is not an unauthenticated path.
#[tokio::test]
async fn a_registered_agent_can_route_a_tool_call_through_the_server() {
    let (addr, _server, _db) = start_server(enabled_mcp()).await;
    let manifest = canonical_manifest(&["nession_claude_status"]);
    let (mut target_sink, mut target_stream) =
        register_agent_with_manifest(addr, "agent-target", manifest).await;
    let _ = target_stream.next().await;
    let target = tokio::spawn(async move {
        while let Some(Ok(frame)) = target_stream.next().await {
            let Ok(text) = frame.to_text() else {
                continue;
            };
            let Ok(parsed) = serde_json::from_str::<Value>(text) else {
                continue;
            };
            if parsed["msg_type"] != "agent.mcp.tool.call" {
                continue;
            }
            let request_id = parsed["payload"]["request_id"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            let response = json!({
                "msg_type": "server.agent.command-response",
                "id": format!("response-{request_id}"),
                "timestamp": 0,
                "payload": {
                    "request_id": request_id,
                    "command": "mcp.tool.call",
                    "success": true,
                    "result": {
                        "agent_id": "agent-target",
                        "session_id": "agent-target:work",
                        "process": "running",
                        "activity": "idle",
                        "observation": "verified",
                        "observed_at": "2026-12-01T00:00:00Z"
                    },
                }
            });
            let _ = target_sink
                .send(WsMessage::Text(response.to_string()))
                .await;
        }
    });

    let (mut caller_sink, mut caller_stream) =
        register_agent(addr, "agent-caller", "127.0.0.1", 19998, false).await;
    let _ = caller_stream.next().await;
    caller_sink
        .send(WsMessage::Text(
            json!({
                "msg_type": "server.mcp.tool.call",
                "id": "call-1",
                "timestamp": 0,
                "payload": {
                    "agent_id": "agent-target",
                    "tool": "nession_claude_status",
                    "arguments": {
                        "agent_id": "agent-target",
                        "session_id": "agent-target:work"
                    }
                }
            })
            .to_string(),
        ))
        .await
        .expect("caller request");

    let reply = loop {
        let frame = tokio::time::timeout(Duration::from_secs(5), caller_stream.next())
            .await
            .expect("the Server answered within the bound")
            .expect("connection is open")
            .expect("frame");
        let Ok(text) = frame.to_text() else {
            continue;
        };
        let Ok(parsed) = serde_json::from_str::<Value>(text) else {
            continue;
        };
        if parsed["msg_type"] == "server.mcp.tool.call" && parsed["id"] == "call-1" {
            break parsed;
        }
    };
    assert_eq!(reply["payload"]["success"], true, "{reply}");
    assert_eq!(
        reply["payload"]["result"]["activity"], "idle",
        "the routed reply is the owner's typed answer: {reply}"
    );
    target.abort();
}

/// `#4767` SC-03: with two registered Agents advertising the same resource
/// Tools, an `agent_id`-less call performs the bounded Server-coordinated
/// search/listing; an explicit Agent never falls back, and duplicate,
/// incomplete and no-match outcomes stay distinct.
#[tokio::test]
async fn embedded_mcp_coordinates_resource_reads_across_agents() {
    #[derive(Clone)]
    struct FakeAgent {
        ready: &'static [&'static str],
        unavailable: &'static [&'static str],
        list: &'static [(&'static str, &'static str)],
    }

    type AgentSink = futures_util::stream::SplitSink<
        tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>,
        WsMessage,
    >;
    type AgentStream = futures_util::stream::SplitStream<
        tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>,
    >;

    async fn serve(
        agent_id: &'static str,
        fake: FakeAgent,
        mut sink: AgentSink,
        mut stream: AgentStream,
    ) {
        while let Some(Ok(frame)) = stream.next().await {
            let Ok(text) = frame.to_text() else {
                continue;
            };
            let Ok(parsed) = serde_json::from_str::<Value>(text) else {
                continue;
            };
            if parsed["msg_type"] != "agent.mcp.tool.call" {
                continue;
            }
            let request_id = parsed["payload"]["request_id"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            let tool = parsed["payload"]["tool"].as_str().unwrap_or_default();
            let arguments = &parsed["payload"]["arguments"];
            let mut result = None;
            let mut error = None;
            if tool == "nession_claude_get_conversation" {
                let conversation = arguments["conversation_id"].as_str().unwrap_or_default();
                if fake.unavailable.contains(&conversation) {
                    error = Some(json!({
                        "kind": "unavailable",
                        "message": format!("{agent_id} injected-unavailable"),
                    }));
                } else if fake.ready.contains(&conversation) {
                    result = Some(json!({
                        "state": "ready",
                        "agent_id": agent_id,
                        "conversation_id": conversation,
                        "items": [],
                        "has_more": false,
                    }));
                } else {
                    result = Some(json!({"state": "not_found"}));
                }
            } else if tool == "nession_claude_list_conversations" {
                let items: Vec<Value> = fake
                    .list
                    .iter()
                    .map(|(id, updated)| {
                        json!({
                            "agent_id": agent_id,
                            "resource_id": id,
                            "cwd": "/w",
                            "updated_at": updated,
                        })
                    })
                    .collect();
                result = Some(json!({
                    "state": "ready",
                    "items": items,
                    "has_more": false,
                    "revision": format!("revision-{agent_id}"),
                }));
            }
            let response = json!({
                "msg_type": "server.agent.command-response",
                "id": format!("response-{request_id}"),
                "timestamp": 0,
                "payload": {
                    "request_id": request_id,
                    "command": "mcp.tool.call",
                    "success": error.is_none(),
                    "result": result,
                    "error": error,
                }
            });
            let _ = sink.send(WsMessage::Text(response.to_string())).await;
        }
    }

    fn manifest() -> Value {
        canonical_manifest(&[
            "nession_claude_get_conversation",
            "nession_claude_list_conversations",
        ])
    }

    let (addr, _server, _db) = start_server(enabled_mcp()).await;
    let world = |agent_id: &'static str| FakeAgent {
        ready: match agent_id {
            "agent-a" => &["conv-1", "conv-dup"],
            _ => &["conv-2", "conv-dup"],
        },
        unavailable: match agent_id {
            "agent-a" => &[],
            _ => &["conv-3"],
        },
        list: match agent_id {
            "agent-a" => &[
                ("a1", "2026-01-01T00:00:03Z"),
                ("a2", "2026-01-01T00:00:01Z"),
            ],
            _ => &[("b1", "2026-01-01T00:00:02Z")],
        },
    };

    let mut tasks = Vec::new();
    for agent_id in ["agent-a", "agent-b"] {
        let (sink, mut stream) = register_agent_with_manifest(addr, agent_id, manifest()).await;
        // The registration reply (if any) precedes any routed call.
        let _ = tokio::time::timeout(Duration::from_millis(300), stream.next()).await;
        tasks.push(tokio::spawn(serve(agent_id, world(agent_id), sink, stream)));
    }
    let session = initialize(addr).await;

    let unique = call_tool(
        addr,
        &session,
        "nession_claude_get_conversation",
        json!({ "conversation_id": "conv-1" }),
    )
    .await;
    assert_eq!(unique["isError"], false, "{unique}");
    let unique = text_of(&unique);
    assert_eq!(unique["state"], "ready", "{unique}");
    assert_eq!(unique["coverage"]["complete"], true, "{unique}");
    assert_eq!(
        unique["coverage"]["searched_agents"]
            .as_array()
            .expect("searched")
            .len(),
        2,
        "{unique}"
    );

    let ambiguous = call_tool(
        addr,
        &session,
        "nession_claude_get_conversation",
        json!({ "conversation_id": "conv-dup" }),
    )
    .await;
    assert_eq!(ambiguous["isError"], false, "{ambiguous}");
    let ambiguous = text_of(&ambiguous);
    assert_eq!(ambiguous["state"], "ambiguous", "{ambiguous}");
    assert_eq!(
        ambiguous["candidates"]
            .as_array()
            .expect("candidates")
            .len(),
        2,
        "{ambiguous}"
    );

    // agent-a does not have conv-2; naming it must not fall back to agent-b.
    let explicit = call_tool(
        addr,
        &session,
        "nession_claude_get_conversation",
        json!({ "agent_id": "agent-a", "conversation_id": "conv-2" }),
    )
    .await;
    assert_eq!(explicit["isError"], false, "{explicit}");
    assert_eq!(text_of(&explicit)["state"], "not_found", "{explicit}");

    let incomplete = call_tool(
        addr,
        &session,
        "nession_claude_get_conversation",
        json!({ "conversation_id": "conv-3" }),
    )
    .await;
    // A search with a coverage gap is a typed incomplete answer, never an
    // authoritative `not_found` and never an error sentence without rows.
    assert_eq!(incomplete["isError"], false, "{incomplete}");
    let incomplete = text_of(&incomplete);
    assert_eq!(incomplete["state"], "unavailable", "{incomplete}");
    assert_eq!(incomplete["coverage"]["complete"], false, "{incomplete}");
    assert!(
        incomplete["coverage"]["agents"]
            .as_array()
            .expect("typed rows")
            .iter()
            .any(|row| {
                row["agent_id"] == "agent-b"
                    && row["state"] == "unavailable"
                    && row["reason"] == "unavailable"
            }),
        "the non-answering Agent is distinguishable in coverage: {incomplete}"
    );

    let listed = call_tool(
        addr,
        &session,
        "nession_claude_list_conversations",
        json!({ "limit": 2 }),
    )
    .await;
    assert_eq!(listed["isError"], false, "{listed}");
    let listed = text_of(&listed);
    assert_eq!(listed["state"], "ready", "{listed}");
    let items = listed["items"].as_array().expect("items");
    assert_eq!(items.len(), 2, "{listed}");
    assert_eq!(items[0]["resource_id"], "a1", "stable newest-first merge");
    assert_eq!(items[1]["resource_id"], "b1", "{listed}");

    let scoped = call_tool(
        addr,
        &session,
        "nession_claude_list_conversations",
        json!({ "agent_id": "agent-b", "limit": 5 }),
    )
    .await;
    assert_eq!(scoped["isError"], false, "{scoped}");
    let scoped = text_of(&scoped);
    let items = scoped["items"].as_array().expect("items");
    assert_eq!(items.len(), 1, "{scoped}");
    assert_eq!(items[0]["agent_id"], "agent-b", "{scoped}");

    for task in tasks {
        task.abort();
    }
}

#[tokio::test]
async fn embedded_mcp_image_pull_policy_get_returns_redacted_policy_and_requires_auth() {
    let config = ServerConfig {
        listen_address: "127.0.0.1:0".to_string(),
        auth_token: "server-test-token".to_string(),
        heartbeat_interval_secs: 10,
        heartbeat_timeout_secs: 60,
        image_blob_dir: std::env::temp_dir()
            .join(format!("nession-test-images-{}", uuid::Uuid::new_v4()))
            .join("blobs")
            .to_string_lossy()
            .into_owned(),
        image_build_dir: std::env::temp_dir()
            .join(format!("nession-test-images-{}", uuid::Uuid::new_v4()))
            .join("build")
            .to_string_lossy()
            .into_owned(),
        db_path: String::new(),
        mcp: enabled_mcp(),
        image_pull: nession_common::config::ImagePullConfig {
            origins: vec!["ghcr.io/bestnathan/".to_string()],
            redirect_hosts: vec!["pkg-containers.githubusercontent.com".to_string()],
        },
        ..Default::default()
    };
    let db = Arc::new(Database::new(":memory:").await.expect("database"));
    let mut server = WebSocketServer::new(config, Arc::clone(&db))
        .await
        .expect("server");
    let addr = server.local_addr().expect("address");
    let handle = tokio::spawn(async move {
        let _ = server
            .run(nession_common::readiness::Readiness::Unwatched)
            .await;
    });
    tokio::time::sleep(Duration::from_millis(50)).await;

    // Unauthenticated MCP request must be rejected fail-closed.
    let unauth_body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": "nession_server_image_pull_policy_get",
            "arguments": {}
        }
    })
    .to_string();
    let unauth = send(addr, "POST", "/mcp", None, None, &unauth_body)
        .await
        .expect("unauth response");
    assert_eq!(unauth.status, 401);

    let session = initialize(addr).await;
    let reply = call_tool(
        addr,
        &session,
        "nession_server_image_pull_policy_get",
        json!({}),
    )
    .await;
    assert_eq!(reply["isError"], false, "{reply}");
    let body = text_of(&reply);
    assert_eq!(body["enabled"], true);
    assert_eq!(body["origins"], json!(["ghcr.io/bestnathan/"]));
    assert_eq!(
        body["redirect_hosts"],
        json!(["pkg-containers.githubusercontent.com"])
    );
    assert!(body["proxy_configured"].is_boolean());
    assert!(body["https_proxy_configured"].is_boolean());
    assert!(body["no_proxy_configured"].is_boolean());
    assert!(!reply.to_string().contains("server-test-token"));

    handle.abort();
}

#[tokio::test]
async fn embedded_mcp_project_maintenance_lifecycle_and_non_destructive_boundary() {
    let (addr, server, db) = start_server(enabled_mcp()).await;

    // Seed an ENV file with a secret value — Project tools must NEVER leak its content.
    db.upsert_env_file("base.env", "SECRET_TOKEN=super-secret-value\n")
        .await
        .expect("seed env");

    // 1. Unauthenticated call fails closed with 401.
    let unauth_body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": "nession_server_project_create",
            "arguments": {
                "request_id": "11111111-1111-4111-8111-111111111111",
                "name": "Unauthorized"
            }
        }
    })
    .to_string();
    let unauth = send(addr, "POST", "/mcp", None, None, &unauth_body)
        .await
        .expect("unauth response");
    assert_eq!(unauth.status, 401);

    let session = initialize(addr).await;

    // 2. Delete/remove tools are NOT routable over MCP (SC-06).
    for forbidden in [
        "nession_server_project_delete",
        "nession_server_project_location_remove",
        "nession_server_work_delete",
    ] {
        let refused = call_tool(addr, &session, forbidden, json!({})).await;
        assert_eq!(refused["isError"], true, "{forbidden}: {refused}");
        assert_eq!(text_of(&refused)["error"]["kind"], "invalid_argument");
    }

    // 3. Create Project with offline Agent + existing ENV ref + missing image digest.
    let create_req_id = "11111111-1111-4111-8111-111111111111";
    let missing_digest = format!("sha256:{}", "a".repeat(64));
    let created = call_tool(
        addr,
        &session,
        "nession_server_project_create",
        json!({
            "request_id": create_req_id,
            "name": "MCP Maintained",
            "description": "initial",
            "source": {
                "repository_url": "https://github.com/BestNathan/nession.git",
                "ref": "main"
            },
            "session_defaults": { "env_profile_ids": ["base.env"] },
            "image_digest": missing_digest
        }),
    )
    .await;
    assert_eq!(created["isError"], false, "{created}");
    let created_str = created.to_string();
    assert!(
        !created_str.contains("super-secret-value"),
        "Project create must never leak ENV secret content"
    );
    let created_body = text_of(&created);
    assert_eq!(created_body["replayed"], false);
    assert_eq!(created_body["project"]["revision"], 1);
    let project_id = created_body["project"]["project_id"]
        .as_str()
        .expect("project_id")
        .to_string();
    assert!(!created_body["warnings"].as_array().unwrap().is_empty());

    // 4. Idempotent replay returns identical project_id and no duplicates.
    let replay = call_tool(
        addr,
        &session,
        "nession_server_project_create",
        json!({
            "request_id": create_req_id,
            "name": "MCP Maintained",
            "description": "initial",
            "source": {
                "repository_url": "https://github.com/BestNathan/nession.git",
                "ref": "main"
            },
            "session_defaults": { "env_profile_ids": ["base.env"] },
            "image_digest": missing_digest
        }),
    )
    .await;
    assert_eq!(replay["isError"], false, "{replay}");
    assert_eq!(text_of(&replay)["replayed"], true);
    assert_eq!(text_of(&replay)["project"]["project_id"], project_id);

    // 5. Reusing request_id with changed payload returns conflict + idempotency_payload_mismatch.
    let mismatch = call_tool(
        addr,
        &session,
        "nession_server_project_create",
        json!({
            "request_id": create_req_id,
            "name": "Changed Name"
        }),
    )
    .await;
    assert_eq!(mismatch["isError"], true, "{mismatch}");
    assert_eq!(text_of(&mismatch)["error"]["kind"], "conflict");
    assert_eq!(
        text_of(&mismatch)["error"]["reason"],
        "idempotency_payload_mismatch"
    );

    // 6. Upsert (create Existing location) with request_id + expected_revision: 1.
    let loc_req_id = "22222222-2222-4222-8222-222222222222";
    let loc_existing = call_tool(
        addr,
        &session,
        "nession_server_project_location_upsert",
        json!({
            "project_id": project_id,
            "expected_revision": 1,
            "request_id": loc_req_id,
            "name": "host-repo",
            "is_default": true,
            "kind": { "type": "existing", "agent_id": "offline-agent", "path": "/srv/repo" },
            "checkout_policy": {
                "default_mode": "worktree",
                "root_protection": "warn",
                "default_base_ref": "origin/main",
                "fetch_before_worktree": false
            }
        }),
    )
    .await;
    assert_eq!(loc_existing["isError"], false, "{loc_existing}");
    let loc_ex_body = text_of(&loc_existing);
    assert_eq!(loc_ex_body["operation"], "created");
    assert_eq!(loc_ex_body["revision"], 2);
    assert_eq!(loc_ex_body["replayed"], false);
    let existing_loc_id = loc_ex_body["location"]["location_id"]
        .as_str()
        .expect("location_id")
        .to_string();

    // Replay with original expected_revision: 1 succeeds after revision already bumped!
    let loc_replay = call_tool(
        addr,
        &session,
        "nession_server_project_location_upsert",
        json!({
            "project_id": project_id,
            "expected_revision": 1,
            "request_id": loc_req_id,
            "name": "host-repo",
            "is_default": true,
            "kind": { "type": "existing", "agent_id": "offline-agent", "path": "/srv/repo" },
            "checkout_policy": {
                "default_mode": "worktree",
                "root_protection": "warn",
                "default_base_ref": "origin/main",
                "fetch_before_worktree": false
            }
        }),
    )
    .await;
    assert_eq!(loc_replay["isError"], false, "{loc_replay}");
    assert_eq!(text_of(&loc_replay)["replayed"], true);
    assert_eq!(
        text_of(&loc_replay)["location"]["location_id"],
        existing_loc_id
    );

    // 7. Upsert (create Managed location with is_default: true) atomically flips default & hides host path.
    let loc_managed = call_tool(
        addr,
        &session,
        "nession_server_project_location_upsert",
        json!({
            "project_id": project_id,
            "expected_revision": 2,
            "request_id": "33333333-3333-4333-8333-333333333333",
            "name": "managed-ws",
            "is_default": true,
            "kind": {
                "type": "managed",
                "agent_id": "offline-agent",
                "workspace_id": "ws_12345678-1234-4234-8234-123456789abc",
                "lower_digests": [],
                "toolchains": []
            }
        }),
    )
    .await;
    assert_eq!(loc_managed["isError"], false, "{loc_managed}");
    assert_eq!(text_of(&loc_managed)["revision"], 3);
    assert!(
        !text_of(&loc_managed)["location"]
            .to_string()
            .contains("\"path\""),
        "Managed Location leaked host path: {loc_managed}"
    );

    // 8. Project update with stale expected_revision fails with conflict + current_revision: 3.
    let stale_update = call_tool(
        addr,
        &session,
        "nession_server_project_update",
        json!({
            "project_id": project_id,
            "expected_revision": 2,
            "name": "Stale"
        }),
    )
    .await;
    assert_eq!(stale_update["isError"], true, "{stale_update}");
    assert_eq!(text_of(&stale_update)["error"]["kind"], "conflict");
    assert_eq!(
        text_of(&stale_update)["error"]["reason"],
        "project_revision_mismatch"
    );
    assert_eq!(text_of(&stale_update)["error"]["current_revision"], 3);

    // 9. Valid patch clears description, updates name, preserves source + BOTH locations!
    let patched = call_tool(
        addr,
        &session,
        "nession_server_project_update",
        json!({
            "project_id": project_id,
            "expected_revision": 3,
            "name": "MCP Maintained v2",
            "description": null
        }),
    )
    .await;
    assert_eq!(patched["isError"], false, "{patched}");
    let patched_proj = &text_of(&patched)["project"];
    assert_eq!(patched_proj["revision"], 4);
    assert_eq!(patched_proj["name"], "MCP Maintained v2");
    assert!(patched_proj.get("description").is_none());
    assert_eq!(patched_proj["source"]["ref"], "main");
    let locs = patched_proj["locations"].as_array().expect("locations");
    assert_eq!(locs.len(), 2);
    let default_count = locs.iter().filter(|l| l["is_default"] == true).count();
    assert_eq!(default_count, 1, "single default invariant: {locs:?}");

    // 10. Observe offline Agent degrades cleanly to availability=agent_offline.
    let obs = call_tool(
        addr,
        &session,
        "nession_server_project_location_observe",
        json!({
            "project_id": project_id,
            "location_id": existing_loc_id
        }),
    )
    .await;
    assert_eq!(obs["isError"], false, "{obs}");
    assert_eq!(text_of(&obs)["availability"], "agent_offline");

    // 11. List summary exposes latest revision.
    let list = call_tool(addr, &session, "nession_server_project_list", json!({})).await;
    assert_eq!(list["isError"], false, "{list}");
    assert_eq!(text_of(&list)["projects"][0]["revision"], 4);

    server.abort();
}

#[tokio::test]
async fn work_mcp_tools_crud_smart_session_guard_and_pure_reference_isolation() {
    use sea_orm::{ConnectionTrait, DbBackend, Statement, Value as SeaValue};

    let (addr, server, db) = start_server(enabled_mcp()).await;
    let session = initialize(addr).await;

    // 1. `nession_server_work_delete` is intentionally NOT exposed over MCP.
    let refused_delete = call_tool(addr, &session, "nession_server_work_delete", json!({})).await;
    assert_eq!(refused_delete["isError"], true, "{refused_delete}");
    assert_eq!(
        text_of(&refused_delete)["error"]["kind"],
        "invalid_argument"
    );

    // 2. Native Work CRUD over MCP.
    let created = call_tool(
        addr,
        &session,
        "nession_server_work_create",
        json!({
            "title": "MCP Native Work",
            "description": "Full details fetched on demand.",
            "status": "open"
        }),
    )
    .await;
    assert_eq!(created["isError"], false, "{created}");
    let work_id = text_of(&created)["work"]["work_id"]
        .as_str()
        .expect("work_id")
        .to_string();

    let fetched = call_tool(
        addr,
        &session,
        "nession_server_work_get",
        json!({ "work_id": work_id }),
    )
    .await;
    assert_eq!(fetched["isError"], false, "{fetched}");
    assert_eq!(text_of(&fetched)["work"]["title"], "MCP Native Work");

    let updated = call_tool(
        addr,
        &session,
        "nession_server_work_update",
        json!({
            "work_id": work_id,
            "title": "MCP Native Work Updated",
            "description": "Updated details.",
            "status": "in_progress"
        }),
    )
    .await;
    assert_eq!(updated["isError"], false, "{updated}");
    assert_eq!(text_of(&updated)["work"]["status"], "in_progress");

    let listed = call_tool(
        addr,
        &session,
        "nession_server_work_list",
        json!({ "status": "in_progress" }),
    )
    .await;
    assert_eq!(listed["isError"], false, "{listed}");
    assert_eq!(text_of(&listed)["works"].as_array().unwrap().len(), 1);

    // 3. Seed one bare shell Session and one Smart Session.
    db.connection()
        .execute_unprepared(
            "INSERT INTO agents (agent_id, hostname, ip_address, port, registered_at, last_heartbeat, status, auth_token_hash, metadata)
             VALUES ('agent-mcp', 'host', '127.0.0.1', 8080, 1, 1, 'online', 'hash', '{}');
             INSERT INTO sessions (session_id, agent_id, session_name, status, window_count, attached_clients, created_at, last_activity, instance_id)
             VALUES
               ('agent-mcp:bare', 'agent-mcp', 'bare', 'active', 1, 0, 1, 1, 'inst-bare'),
               ('agent-mcp:smart', 'agent-mcp', 'smart', 'active', 1, 0, 1, 1, 'inst-smart');",
        )
        .await
        .unwrap();
    db.connection()
        .execute_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "INSERT INTO session_execution_projections \
             (instance_id, agent_id, session_id, project_id, lifecycle, execution, execution_ref, \
              provider_id, provenance, updated_at_ms, last_meaningful_at_ms, \
              binding_provider_id, binding_state, binding_activity, binding_freshness, binding_updated_at_ms) \
             VALUES ('inst-smart', 'agent-mcp', 'agent-mcp:smart', NULL, 'active', 'idle', NULL, \
              'agy', 'observed', 1000, 1000, 'agy', 'verified', 'idle', 'current', 1000)",
            vec![] as Vec<SeaValue>,
        ))
        .await
        .unwrap();

    // Bare shell binding refused fail-closed with exact message.
    let bare_bind = call_tool(
        addr,
        &session,
        "nession_server_work_binding_create",
        json!({
            "work_ref_kind": "github_issue",
            "work_ref_key": "github.com/bestnathan/nession#5879",
            "agent_id": "agent-mcp",
            "session_id": "agent-mcp:bare",
            "instance_id": "inst-bare"
        }),
    )
    .await;
    assert_eq!(bare_bind["isError"], true, "{bare_bind}");
    assert_eq!(text_of(&bare_bind)["error"]["kind"], "invalid_argument");
    assert_eq!(
        text_of(&bare_bind)["error"]["message"],
        "Work bindings require a Smart Session running a Coding Agent"
    );

    // Smart Session binding succeeds and normalizes GitHub key.
    let smart_bind = call_tool(
        addr,
        &session,
        "nession_server_work_binding_create",
        json!({
            "work_ref_kind": "github_issue",
            "work_ref_key": "GitHub.com/BestNathan/Nession#5879",
            "agent_id": "agent-mcp",
            "session_id": "agent-mcp:smart",
            "instance_id": "inst-smart",
            "relation_state": "active"
        }),
    )
    .await;
    assert_eq!(smart_bind["isError"], false, "{smart_bind}");
    let binding_id = text_of(&smart_bind)["binding"]["binding_id"]
        .as_str()
        .expect("binding_id")
        .to_string();
    assert_eq!(
        text_of(&smart_bind)["binding"]["work_ref_key"],
        "github.com/bestnathan/nession#5879"
    );

    // Pure-reference schema check: no external title/body/state/url/labels columns.
    let cols = db
        .connection()
        .query_all_raw(Statement::from_string(
            DbBackend::Sqlite,
            "PRAGMA table_info(work_session_bindings)",
        ))
        .await
        .unwrap();
    let col_names: Vec<String> = cols
        .iter()
        .map(|row| row.try_get::<String>("", "name").unwrap())
        .collect();
    for forbidden in ["title", "body", "state", "labels", "url", "author"] {
        assert!(
            !col_names.iter().any(|c| c == forbidden),
            "work_session_bindings must remain pure-reference (found column `{forbidden}`)"
        );
    }

    // Binding list, update, delete.
    let listed_bindings = call_tool(
        addr,
        &session,
        "nession_server_work_binding_list",
        json!({
            "work_ref_kind": "github_issue",
            "work_ref_key": "github.com/bestnathan/nession#5879"
        }),
    )
    .await;
    assert_eq!(listed_bindings["isError"], false, "{listed_bindings}");
    assert_eq!(
        text_of(&listed_bindings)["bindings"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let updated_binding = call_tool(
        addr,
        &session,
        "nession_server_work_binding_update",
        json!({ "binding_id": binding_id, "relation_state": "done" }),
    )
    .await;
    assert_eq!(updated_binding["isError"], false, "{updated_binding}");
    assert_eq!(
        text_of(&updated_binding)["binding"]["relation_state"],
        "done"
    );

    let deleted_binding = call_tool(
        addr,
        &session,
        "nession_server_work_binding_delete",
        json!({ "binding_id": binding_id }),
    )
    .await;
    assert_eq!(deleted_binding["isError"], false, "{deleted_binding}");
    assert_eq!(text_of(&deleted_binding)["success"], true);

    // Session row remains untouched after unbind.
    let sessions_left = db
        .connection()
        .query_one_raw(Statement::from_string(
            DbBackend::Sqlite,
            "SELECT COUNT(*) AS cnt FROM sessions WHERE session_id = 'agent-mcp:smart'",
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get::<i64>("", "cnt")
        .unwrap();
    assert_eq!(sessions_left, 1);

    server.abort();
}

/// `#5884` SC-01/SC-02/SC-03: end-to-end Worker MCP lifecycle, CAS conflict
/// refusal, `#170` ENV secret non-leakage, `model`/`account_ref` rejection,
/// Project + Direct targets, and `worker_run` against a real Server+Agent WS.
#[tokio::test]
async fn embedded_mcp_worker_lifecycle_cas_and_security_guards() {
    let (addr, server, db) = start_server(enabled_mcp()).await;

    // Seed ENV profile containing a secret value that must never echo in any response.
    db.upsert_env_file("worker.env", "API_KEY=worker-super-secret-value\n")
        .await
        .expect("seed worker env");

    // Seed a Project + Existing Location referencing `agent-1` and `worker.env`.
    let project_id = "project-123e4567-e89b-42d3-a456-426614174000";
    let loc_id = "loc-00000000-0000-4000-8000-000000000001";
    db.insert_project(&ProjectRow {
        project_id: project_id.to_string(),
        revision: 1,
        name: "Worker Project".to_string(),
        description: None,
        source: None,
        locations: vec![ProjectLocation {
            location_id: loc_id.to_string(),
            project_id: project_id.to_string(),
            name: "main".to_string(),
            is_default: true,
            kind: nession_protocol::contracts::project::v1::LocationKind::Existing {
                agent_id: "agent-1".to_string(),
                path: "/srv/worker-proj".to_string(),
            },
            checkout_policy: Default::default(),
            created_at: 1,
            updated_at: 1,
        }],
        session_defaults: Some(ProjectSessionDefaults {
            shell: None,
            env_profile_ids: vec!["worker.env".to_string()],
            sandbox_policy_ref: None,
        }),
        image_digest: None,
        created_at: 1,
        updated_at: 1,
    })
    .await
    .expect("seed project");

    // Connect a mock Agent advertising `agent.session.create-receipt` and coding-agent v2.
    let (ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}"))
        .await
        .expect("agent socket");
    let (mut agent_sink, mut agent_stream) = ws.split();
    let register = json!({
        "msg_type": "server.agent.register",
        "id": "register-worker-agent",
        "timestamp": 0,
        "payload": {
            "agent_id": "agent-1",
            "hostname": "worker-host",
            "ip_address": "127.0.0.1",
            "port": 19991,
            "auth_token": TOKEN,
            "protocol_manifest": {
                "provider": "test-agent",
                "protocols": {
                    "agent.session.create-receipt": { "versions": [1], "wire": ["agent.session.create-receipt"] },
                    "agent.coding-agent.enter": { "versions": [2], "wire": ["agent.coding-agent.enter"] },
                    "agent.coding-agent.submit": { "versions": [2], "wire": ["agent.coding-agent.submit"] }
                }
            },
            "metadata": {
                "tmux_version": "3.3",
                "os_version": "Linux",
                "nession_version": "1.10.0"
            }
        }
    });
    agent_sink
        .send(WsMessage::Text(register.to_string()))
        .await
        .expect("register agent");
    // Wait for registration ack so agent-1 is online.
    let _ = tokio::time::timeout(Duration::from_secs(5), agent_stream.next())
        .await
        .expect("register ack timeout")
        .expect("register ack");

    let agent_task = tokio::spawn(async move {
        while let Some(Ok(frame)) = agent_stream.next().await {
            let Ok(text) = frame.to_text() else {
                continue;
            };
            let Ok(parsed) = serde_json::from_str::<Value>(text) else {
                continue;
            };
            let Some(request_id) = parsed["payload"]["request_id"].as_str() else {
                continue;
            };
            let msg_type = parsed["msg_type"].as_str().unwrap_or("");
            let response_payload = match msg_type {
                "agent.directory.list" => json!({
                    "request_id": request_id,
                    "command": "directory.list",
                    "success": true,
                    "path": parsed["payload"]["path"],
                    "repository": { "kind": "outside" },
                    "entries": []
                }),
                "agent.session.create" => {
                    let name = parsed["payload"]["name"].as_str().unwrap_or("wrk-run");
                    let initial = &parsed["payload"]["initial_metadata"];
                    let mut answer = json!({
                        "request_id": request_id,
                        "command": "session.create",
                        "success": true,
                        "session_name": name,
                        "instance_id": "inst-worker-live-1"
                    });
                    if initial.is_object() {
                        answer["metadata"] = json!({
                            "revision": 1,
                            "title": initial["title"].clone(),
                            "description": initial["description"].clone(),
                            "tags": initial["tags"].clone(),
                            "created_at": 1,
                            "updated_at": 1
                        });
                    }
                    answer
                }
                "agent.coding-agent.enter" => {
                    use nession_protocol::contracts::coding_agent::capabilities::CodingAgentOperation;
                    use nession_protocol::contracts::coding_agent::commands::{
                        CommandReceipt, EnterResponseV2, ExecutionOutcome, NativeSubmitStatus,
                        TransportAckStatus,
                    };
                    use nession_protocol::contracts::coding_agent::common::{
                        CodingAgentRuntimeRef, CodingAgentSessionRef, ControlMode, ControlTransport,
                    };
                    let session_name = parsed["payload"]["envelope"]["session_ref"]["session"]
                        .as_str()
                        .unwrap_or("wrk-run")
                        .to_string();
                    let provider_id = parsed["payload"]["envelope"]["provider_id"]
                        .as_str()
                        .unwrap_or(
                            nession_protocol::contracts::coding_agent::CodingAgentProviderId::Claude
                                .as_str(),
                        )
                        .to_string();
                    nession_protocol::encode_extension_command_response(
                        request_id,
                        "agent.coding-agent.enter",
                        EnterResponseV2 {
                            contract_version: 2,
                            receipt: CommandReceipt {
                                request_id: request_id.to_string(),
                                idempotency_key: "enter-1".into(),
                                payload_fingerprint: "fp".into(),
                                operation: CodingAgentOperation::EnterNew,
                                session_ref: CodingAgentSessionRef {
                                    agent_id: "agent-1".into(),
                                    session: session_name.clone(),
                                    session_instance_id: Some("inst-worker-live-1".into()),
                                },
                                session_instance_id: "inst-worker-live-1".into(),
                                runtime_generation: Some(1),
                                conversation_ref: None,
                                transport_ack: TransportAckStatus::Admitted,
                                native_submit: NativeSubmitStatus::NotApplicable,
                                execution_outcome: ExecutionOutcome::Succeeded,
                                replayed: false,
                                reconciled: false,
                                recorded_at_ms: 1,
                                error: None,
                            },
                            runtime_ref: Some(CodingAgentRuntimeRef {
                                session_ref: CodingAgentSessionRef {
                                    agent_id: "agent-1".into(),
                                    session: session_name,
                                    session_instance_id: Some("inst-worker-live-1".into()),
                                },
                                session_instance_id: "inst-worker-live-1".into(),
                                runtime_instance_id: "rt-1".into(),
                                runtime_generation: 1,
                                provider_id,
                            }),
                            binding: None,
                            control_mode: Some(ControlMode::NativeManaged),
                            control_transport: Some(ControlTransport::NativeStreamJson),
                            error: None,
                        },
                    )
                    .expect("encode EnterResponseV2")
                }
                "agent.coding-agent.submit" => {
                    use nession_protocol::contracts::coding_agent::capabilities::CodingAgentOperation;
                    use nession_protocol::contracts::coding_agent::commands::{
                        CommandReceipt, ExecutionOutcome, NativeSubmitStatus, SubmitResponseV2,
                        TransportAckStatus,
                    };
                    use nession_protocol::contracts::coding_agent::common::{
                        CodingAgentSessionRef, CodingAgentTurnRef, TurnRefProvenance,
                    };
                    let session_name = parsed["payload"]["envelope"]["session_ref"]["session"]
                        .as_str()
                        .unwrap_or("wrk-run")
                        .to_string();
                    nession_protocol::encode_extension_command_response(
                        request_id,
                        "agent.coding-agent.submit",
                        SubmitResponseV2 {
                            contract_version: 2,
                            receipt: CommandReceipt {
                                request_id: request_id.to_string(),
                                idempotency_key: "submit-1".into(),
                                payload_fingerprint: "fp".into(),
                                operation: CodingAgentOperation::SubmitText,
                                session_ref: CodingAgentSessionRef {
                                    agent_id: "agent-1".into(),
                                    session: session_name,
                                    session_instance_id: Some("inst-worker-live-1".into()),
                                },
                                session_instance_id: "inst-worker-live-1".into(),
                                runtime_generation: Some(1),
                                conversation_ref: None,
                                transport_ack: TransportAckStatus::Admitted,
                                native_submit: NativeSubmitStatus::Accepted,
                                execution_outcome: ExecutionOutcome::Pending,
                                replayed: false,
                                reconciled: false,
                                recorded_at_ms: 2,
                                error: None,
                            },
                            conversation_ref: None,
                            turn_ref: Some(CodingAgentTurnRef {
                                turn_id: "turn-worker-receipt-1".into(),
                                provenance: TurnRefProvenance::Native,
                            }),
                            error: None,
                        },
                    )
                    .expect("encode SubmitResponseV2")
                }
                _ => continue,
            };
            let envelope = json!({
                "msg_type": "server.agent.command-response",
                "id": format!("resp-{request_id}"),
                "timestamp": 0,
                "payload": response_payload
            });
            let _ = agent_sink.send(WsMessage::Text(envelope.to_string())).await;
        }
    });

    let session = initialize(addr).await;

    // 1. Delete tool is strictly excluded in Phase 1.
    let del_refused = call_tool(addr, &session, "nession_server_worker_delete", json!({})).await;
    assert_eq!(del_refused["isError"], true);
    assert_eq!(text_of(&del_refused)["error"]["kind"], "invalid_argument");

    // 2. Reject `model` and `account_ref` fail-closed (#170 ENV boundary).
    for forbidden in ["model", "account_ref"] {
        let mut bad = json!({
            "name": "Bad Worker",
            "target": { "kind": "direct", "agent_id": "agent-1", "working_dir": "/srv/direct" },
            "env_selection": { "kind": "replace", "env_files": ["worker.env"] },
            "provider_id": "claude-code",
            "base_prompt": "Check."
        });
        bad[forbidden] = json!("forbidden-val");
        let refused = call_tool(addr, &session, "nession_server_worker_create", bad).await;
        assert_eq!(refused["isError"], true, "{forbidden}: {refused}");
        assert_eq!(text_of(&refused)["error"]["kind"], "invalid_argument");
        assert_eq!(text_of(&refused)["error"]["reason"], "forbidden_field");
    }

    // 3. Create Project Worker (`inherit_project`) and Direct Worker (`replace`).
    let proj_worker = call_tool(
        addr,
        &session,
        "nession_server_worker_create",
        json!({
            "name": "Project Reviewer",
            "description": "Project-backed worker",
            "target": {
                "kind": "project",
                "project_id": project_id,
                "location_id": loc_id,
                "checkout_mode": "direct"
            },
            "env_selection": { "kind": "inherit_project" },
            "provider_id": "claude-code",
            "launch_mode": "managed_acp",
            "permission_scope": "read_only",
            "cleanup_policy": "reclaim_on_success",
            "default_timeout_seconds": 600,
            "base_prompt": "Review work.\n{{work}}"
        }),
    )
    .await;
    assert_eq!(proj_worker["isError"], false, "{proj_worker}");
    assert!(!proj_worker
        .to_string()
        .contains("worker-super-secret-value"));
    let proj_worker_id = text_of(&proj_worker)["worker"]["worker_id"]
        .as_str()
        .expect("worker_id")
        .to_string();
    assert_eq!(text_of(&proj_worker)["worker"]["revision"], 1);

    let direct_worker = call_tool(
        addr,
        &session,
        "nession_server_worker_create",
        json!({
            "name": "Direct Helper",
            "target": { "kind": "direct", "agent_id": "agent-1", "working_dir": "/srv/direct" },
            "env_selection": { "kind": "replace", "env_files": ["worker.env"] },
            "provider_id": "codex",
            "base_prompt": "Run diagnostics."
        }),
    )
    .await;
    assert_eq!(direct_worker["isError"], false, "{direct_worker}");
    assert!(!direct_worker
        .to_string()
        .contains("worker-super-secret-value"));
    let direct_worker_id = text_of(&direct_worker)["worker"]["worker_id"]
        .as_str()
        .expect("direct worker_id")
        .to_string();

    // 4. List with filters (`project_id`, `target_kind`).
    let listed_proj = call_tool(
        addr,
        &session,
        "nession_server_worker_list",
        json!({ "project_id": project_id, "target_kind": "project" }),
    )
    .await;
    assert_eq!(listed_proj["isError"], false, "{listed_proj}");
    assert_eq!(
        text_of(&listed_proj)["workers"].as_array().unwrap().len(),
        1
    );
    assert_eq!(
        text_of(&listed_proj)["workers"][0]["worker_id"],
        proj_worker_id
    );

    let listed_direct = call_tool(
        addr,
        &session,
        "nession_server_worker_list",
        json!({ "target_kind": "direct" }),
    )
    .await;
    assert_eq!(listed_direct["isError"], false, "{listed_direct}");
    assert_eq!(
        text_of(&listed_direct)["workers"].as_array().unwrap().len(),
        1
    );
    assert_eq!(
        text_of(&listed_direct)["workers"][0]["worker_id"],
        direct_worker_id
    );

    // 5. Update with valid CAS revision -> 2, and stale CAS revision -> conflict (no mutation).
    let updated = call_tool(
        addr,
        &session,
        "nession_server_worker_update",
        json!({
            "worker_id": proj_worker_id,
            "expected_revision": 1,
            "name": "Project Reviewer v2",
            "description": "Updated",
            "target": {
                "kind": "project",
                "project_id": project_id,
                "location_id": loc_id
            },
            "env_selection": { "kind": "inherit_project" },
            "provider_id": "claude-code",
            "launch_mode": "managed_acp",
            "permission_scope": "read_only",
            "cleanup_policy": "reclaim_on_success",
            "default_timeout_seconds": 600,
            "base_prompt": "Updated prompt.\n{{work}}"
        }),
    )
    .await;
    assert_eq!(updated["isError"], false, "{updated}");
    assert_eq!(text_of(&updated)["worker"]["revision"], 2);

    let stale = call_tool(
        addr,
        &session,
        "nession_server_worker_update",
        json!({
            "worker_id": proj_worker_id,
            "expected_revision": 1,
            "name": "Should Fail",
            "target": {
                "kind": "project",
                "project_id": project_id,
                "location_id": loc_id
            },
            "env_selection": { "kind": "inherit_project" },
            "provider_id": "claude-code",
            "base_prompt": "Should fail."
        }),
    )
    .await;
    assert_eq!(stale["isError"], true, "{stale}");
    assert_eq!(text_of(&stale)["error"]["kind"], "conflict");
    assert_eq!(text_of(&stale)["error"]["reason"], "revision_conflict");
    assert_eq!(text_of(&stale)["error"]["current_revision"], 2);

    let got = call_tool(
        addr,
        &session,
        "nession_server_worker_get",
        json!({ "worker_id": proj_worker_id }),
    )
    .await;
    assert_eq!(got["isError"], false, "{got}");
    assert_eq!(text_of(&got)["worker"]["name"], "Project Reviewer v2");
    assert_eq!(text_of(&got)["worker"]["revision"], 2);

    // Seed a Native Work row so we prove `work_ref: { kind: "native", ... }` end-to-end.
    db.insert_native_work(&nession_server::db::NativeWorkRow {
        work_id: "work-int-5884".to_string(),
        title: "Verify Worker MCP".to_string(),
        description: Some("Ensure work_ref binding works".to_string()),
        status: nession_protocol::contracts::work::v1::NativeWorkStatus::Open,
        project_id: Some(project_id.to_string()),
        location_id: Some(loc_id.to_string()),
        checkout_mode: None,
        created_at: 1,
        updated_at: 1,
    })
    .await
    .expect("seed native work");

    // 6. Run Direct Worker (with `extra_prompt` and `idempotency_key`) and verify typed receipt + zero secret leak.
    let run_reply = call_tool(
        addr,
        &session,
        "nession_server_worker_run",
        json!({
            "worker_id": direct_worker_id,
            "extra_prompt": "Focus on MCP schemas.",
            "cleanup_policy_override": "retain_always",
            "idempotency_key": "worker-run-int-1"
        }),
    )
    .await;
    assert_eq!(run_reply["isError"], false, "{run_reply}");
    assert!(!run_reply.to_string().contains("worker-super-secret-value"));
    let run_body = text_of(&run_reply);
    assert_eq!(run_body["agent_id"], "agent-1");
    assert_eq!(run_body["instance_id"], "inst-worker-live-1");
    assert_eq!(run_body["provider_entered"], true);
    assert_eq!(run_body["prompt_submitted"], true);
    assert_eq!(run_body["submission_receipt"], "turn-worker-receipt-1");
    assert!(run_body["session_id"]
        .as_str()
        .unwrap()
        .starts_with("agent-1:"));

    // 7. Run Project Worker with pure `work_ref` (`native:work-int-5884`) and verify binding + provenance.
    let proj_run_reply = call_tool(
        addr,
        &session,
        "nession_server_worker_run",
        json!({
            "worker_id": proj_worker_id,
            "work_ref": {
                "kind": "native",
                "ref_key": "work-int-5884"
            },
            "extra_prompt": "Bind native work ref."
        }),
    )
    .await;
    assert_eq!(proj_run_reply["isError"], false, "{proj_run_reply}");
    assert!(!proj_run_reply
        .to_string()
        .contains("worker-super-secret-value"));
    let proj_run_body = text_of(&proj_run_reply);
    assert_eq!(proj_run_body["project_id"], project_id);
    assert_eq!(proj_run_body["provenance"]["worker_id"], proj_worker_id);
    assert_eq!(proj_run_body["work_binding"]["work_ref"]["kind"], "native");
    assert_eq!(
        proj_run_body["work_binding"]["work_ref"]["ref_key"],
        "work-int-5884"
    );
    assert_eq!(proj_run_body["submission_receipt"], "turn-worker-receipt-1");

    agent_task.abort();
    server.abort();
}

/// `#5884` SC-01/SC-02/SC-04: end-to-end Timer MCP lifecycle and observability
/// over real Server+Agent+MCP covering both `worker_execution` and
/// `session_submit_execution`, CAS update/pause/resume, trigger, runs,
/// timeline, log, keep-session, cancel-run, and ENV/forbidden-field guards.
#[tokio::test]
async fn embedded_mcp_timer_lifecycle_observability_and_security_guards() {
    let (addr, server, db) = start_server(enabled_mcp()).await;

    db.upsert_env_file("timer.env", "SECRET_KEY=timer-super-secret-value\n")
        .await
        .expect("seed timer env");

    let project_id = "project-123e4567-e89b-42d3-a456-426614174000";
    let loc_id = "loc-00000000-0000-4000-8000-000000000001";
    db.insert_project(&ProjectRow {
        project_id: project_id.to_string(),
        revision: 1,
        name: "Timer Project".to_string(),
        description: None,
        source: None,
        locations: vec![ProjectLocation {
            location_id: loc_id.to_string(),
            project_id: project_id.to_string(),
            name: "main".to_string(),
            is_default: true,
            kind: nession_protocol::contracts::project::v1::LocationKind::Existing {
                agent_id: "agent-1".to_string(),
                path: "/srv/timer-proj".to_string(),
            },
            checkout_policy: Default::default(),
            created_at: 1,
            updated_at: 1,
        }],
        session_defaults: Some(ProjectSessionDefaults {
            shell: None,
            env_profile_ids: vec!["timer.env".to_string()],
            sandbox_policy_ref: None,
        }),
        image_digest: None,
        created_at: 1,
        updated_at: 1,
    })
    .await
    .expect("seed project");

    // Register a live Agent supporting all `agent.timer.*` units and reporting one live Session.
    let (ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}"))
        .await
        .expect("agent socket");
    let (mut agent_sink, mut agent_stream) = ws.split();
    let register = json!({
        "msg_type": "server.agent.register",
        "id": "register-timer-agent",
        "timestamp": 0,
        "payload": {
            "agent_id": "agent-1",
            "hostname": "timer-host",
            "ip_address": "127.0.0.1",
            "port": 19992,
            "auth_token": TOKEN,
            "protocol_manifest": {
                "provider": "test-agent",
                "protocols": {
                    "agent.timer.apply": { "versions": [1], "wire": ["agent.timer.apply"] },
                    "agent.timer.status": { "versions": [1], "wire": ["agent.timer.status"] },
                    "agent.timer.run-now": { "versions": [1], "wire": ["agent.timer.run-now"] },
                    "agent.timer.run-timeline": { "versions": [1], "wire": ["agent.timer.run-timeline"] },
                    "agent.timer.run-log": { "versions": [1], "wire": ["agent.timer.run-log"] },
                    "agent.timer.keep-session": { "versions": [1], "wire": ["agent.timer.keep-session"] },
                    "agent.timer.cancel-run": { "versions": [1], "wire": ["agent.timer.cancel-run"] }
                }
            },
            "metadata": {
                "tmux_version": "3.3",
                "os_version": "Linux",
                "nession_version": "1.10.0"
            }
        }
    });
    agent_sink
        .send(WsMessage::Text(register.to_string()))
        .await
        .expect("register agent");
    let _ = tokio::time::timeout(Duration::from_secs(5), agent_stream.next())
        .await
        .expect("register ack timeout")
        .expect("register ack");

    // Publish one active Session `agent-1:dev` (`inst-dev-1`) so `session_submit_execution` validates placement.
    let session_update = json!({
        "msg_type": "server.agent.session-update",
        "id": "sess-upd-1",
        "timestamp": 1,
        "payload": {
            "agent_id": "agent-1",
            "session_name": "dev",
            "status": "active",
            "instance_id": "inst-dev-1",
            "window_count": 1,
            "attached_clients": 0
        }
    });
    agent_sink
        .send(WsMessage::Text(session_update.to_string()))
        .await
        .expect("publish session");
    tokio::time::sleep(Duration::from_millis(50)).await;

    let agent_task = tokio::spawn(async move {
        while let Some(Ok(frame)) = agent_stream.next().await {
            let Ok(text) = frame.to_text() else {
                continue;
            };
            let Ok(parsed) = serde_json::from_str::<Value>(text) else {
                continue;
            };
            let Some(request_id) = parsed["payload"]["request_id"].as_str() else {
                continue;
            };
            let msg_type = parsed["msg_type"].as_str().unwrap_or("");
            let response_payload = match msg_type {
                "agent.timer.apply" => {
                    let desired = &parsed["payload"]["desired"];
                    let tid = desired["definition"]["timer_id"].as_str().unwrap_or("");
                    let epoch = desired["epoch"].as_u64().unwrap_or(1);
                    let rev = desired["definition"]["revision"].as_u64().unwrap_or(1);
                    let enabled = desired["definition"]["enabled"].as_bool().unwrap_or(true);
                    json!({
                        "request_id": request_id,
                        "command": "timer.apply",
                        "success": true,
                        "accepted": true,
                        "observed": {
                            "timer_id": tid,
                            "epoch": epoch,
                            "applied_revision": rev,
                            "deployment_status": if enabled { "ready" } else { "disabled" },
                            "provider_kind": "in_process",
                            "observed_at_ms": 1000,
                            "tombstoned": false
                        }
                    })
                }
                "agent.timer.status" => json!({
                    "request_id": request_id,
                    "command": "timer.status",
                    "success": true,
                    "active_provider": "in_process",
                    "entries": []
                }),
                "agent.timer.run-now" => {
                    let tid = parsed["payload"]["timer_id"].as_str().unwrap_or("");
                    let epoch = parsed["payload"]["epoch"].as_u64().unwrap_or(1);
                    let rev = parsed["payload"]["desired_revision"].as_u64().unwrap_or(1);
                    let idem = parsed["payload"]["idempotency_key"].as_str().unwrap_or("");
                    json!({
                        "request_id": request_id,
                        "command": "timer.run-now",
                        "success": true,
                        "accepted": true,
                        "run": {
                            "run_id": "run-int-1",
                            "timer_id": tid,
                            "agent_id": "agent-1",
                            "epoch": epoch,
                            "desired_revision": rev,
                            "config_revision": 1,
                            "planned_slot_ms": 1000,
                            "idempotency_key": idem,
                            "trigger_source": "manual",
                            "executor_type": "worker_execution",
                            "executor_version": 1,
                            "status": "running",
                            "attempt": 1,
                            "created_at_ms": 1000,
                            "possible_external_side_effect": false,
                            "exactly_once_guaranteed": false,
                            "local_log_retained": true,
                            "updated_at_ms": 1000
                        }
                    })
                }
                "agent.timer.run-timeline" => json!({
                    "request_id": request_id,
                    "command": "timer.run-timeline",
                    "success": true,
                    "available": true,
                    "events": [{
                        "seq": 1,
                        "ts_ms": 1000,
                        "stage": "trigger_received",
                        "level": "info",
                        "summary": "triggered api_key=sk-should-redact"
                    }],
                    "truncated": false
                }),
                "agent.timer.run-log" => json!({
                    "request_id": request_id,
                    "command": "timer.run-log",
                    "success": true,
                    "available": true,
                    "chunks": [{
                        "offset": 0,
                        "text": "hello timer api_key=sk-should-redact\n",
                        "level": "info"
                    }],
                    "next_offset": 37,
                    "has_more": false,
                    "truncated": false
                }),
                "agent.timer.keep-session" => {
                    let tid = parsed["payload"]["timer_id"].as_str().unwrap_or("");
                    json!({
                        "request_id": request_id,
                        "command": "timer.keep-session",
                        "success": true,
                        "accepted": true,
                        "run": {
                            "run_id": "run-int-1",
                            "timer_id": tid,
                            "agent_id": "agent-1",
                            "epoch": 1,
                            "desired_revision": 1,
                            "config_revision": 1,
                            "planned_slot_ms": 1000,
                            "idempotency_key": "idem-int-1",
                            "trigger_source": "manual",
                            "executor_type": "worker_execution",
                            "executor_version": 1,
                            "status": "running",
                            "attempt": 1,
                            "created_at_ms": 1000,
                            "possible_external_side_effect": false,
                            "exactly_once_guaranteed": false,
                            "local_log_retained": true,
                            "keep_session": true,
                            "cleanup_status": "detached_keep_session",
                            "updated_at_ms": 1001
                        }
                    })
                }
                "agent.timer.cancel-run" => {
                    let tid = parsed["payload"]["timer_id"].as_str().unwrap_or("");
                    json!({
                        "request_id": request_id,
                        "command": "timer.cancel-run",
                        "success": true,
                        "accepted": true,
                        "run": {
                            "run_id": "run-int-1",
                            "timer_id": tid,
                            "agent_id": "agent-1",
                            "epoch": 1,
                            "desired_revision": 1,
                            "config_revision": 1,
                            "planned_slot_ms": 1000,
                            "idempotency_key": "idem-int-1",
                            "trigger_source": "manual",
                            "executor_type": "worker_execution",
                            "executor_version": 1,
                            "status": "cancelled",
                            "attempt": 1,
                            "created_at_ms": 1000,
                            "possible_external_side_effect": false,
                            "exactly_once_guaranteed": false,
                            "local_log_retained": true,
                            "updated_at_ms": 1002
                        }
                    })
                }
                _ => continue,
            };
            let envelope = json!({
                "msg_type": "server.agent.command-response",
                "id": format!("resp-{request_id}"),
                "timestamp": 0,
                "payload": response_payload
            });
            let _ = agent_sink.send(WsMessage::Text(envelope.to_string())).await;
        }
    });

    let session = initialize(addr).await;

    // 1. Delete tool is strictly excluded in Phase 1.
    let del_refused = call_tool(addr, &session, "nession_server_timer_delete", json!({})).await;
    assert_eq!(del_refused["isError"], true);
    assert_eq!(text_of(&del_refused)["error"]["kind"], "invalid_argument");

    // 2. Reject `model` and `account_ref` fail-closed.
    for forbidden in ["model", "account_ref"] {
        let mut payload = json!({
            "owner": { "kind": "user", "owner_id": "u1" },
            "name": "Bad Timer",
            "schedule": { "kind": "interval", "every_seconds": 60 },
            "execution": {
                "kind": "worker_execution",
                "worker_id": "worker-123e4567-e89b-42d3-a456-426614174000"
            },
            "placement_policy": { "kind": "agent", "agent_id": "agent-1" }
        });
        payload["execution"][forbidden] = json!("forbidden");
        let refused = call_tool(addr, &session, "nession_server_timer_create", payload).await;
        assert_eq!(refused["isError"], true);
        assert_eq!(text_of(&refused)["error"]["reason"], "forbidden_field");
    }

    // 3. Create a Worker to back `worker_execution`.
    let worker_res = call_tool(
        addr,
        &session,
        "nession_server_worker_create",
        json!({
            "name": "Timer Worker",
            "target": {
                "kind": "project",
                "project_id": project_id,
                "location_id": loc_id
            },
            "env_selection": { "kind": "inherit_project" },
            "provider_id": "claude-code",
            "base_prompt": "Run scheduled task."
        }),
    )
    .await;
    assert_eq!(worker_res["isError"], false, "{worker_res}");
    let worker_id = text_of(&worker_res)["worker"]["worker_id"]
        .as_str()
        .expect("worker_id")
        .to_string();

    // 4. Create `worker_execution` Timer (Project owner) and `session_submit_execution` Timer (User owner).
    let t_worker = call_tool(
        addr,
        &session,
        "nession_server_timer_create",
        json!({
            "timer_id": "timer-worker-1",
            "owner": { "kind": "project", "project_id": project_id },
            "name": "Worker Cron",
            "schedule": { "kind": "cron", "expression": "0 9 * * 1-5", "timezone": "UTC" },
            "execution": {
                "kind": "worker_execution",
                "worker_id": worker_id,
                "version_mode": "follow_latest"
            },
            "placement_policy": { "kind": "agent", "agent_id": "agent-1" },
            "overlap_policy": { "kind": "skip" },
            "missed_slot": "skip"
        }),
    )
    .await;
    assert_eq!(t_worker["isError"], false, "{t_worker}");
    assert!(!t_worker.to_string().contains("timer-super-secret-value"));
    assert_eq!(text_of(&t_worker)["timer"]["revision"], 1);
    assert_eq!(
        text_of(&t_worker)["assignment"]["deployment_status"],
        "ready"
    );
    assert_eq!(text_of(&t_worker)["assignment"]["applied_revision"], 1);

    let t_submit = call_tool(
        addr,
        &session,
        "nession_server_timer_create",
        json!({
            "timer_id": "timer-submit-1",
            "owner": { "kind": "user", "owner_id": "user-1" },
            "name": "Session Submit",
            "schedule": { "kind": "interval", "every_seconds": 3600 },
            "execution": {
                "kind": "session_submit_execution",
                "target_session": "dev",
                "target_instance_id": "inst-dev-1",
                "prompt": "Check status."
            },
            "placement_policy": {
                "kind": "session_affinity",
                "agent_id": "agent-1",
                "session_name": "dev",
                "instance_id": "inst-dev-1"
            }
        }),
    )
    .await;
    assert_eq!(t_submit["isError"], false, "{t_submit}");
    assert_eq!(text_of(&t_submit)["timer"]["revision"], 1);

    // 5. List, get, and assignments.
    let list_proj = call_tool(
        addr,
        &session,
        "nession_server_timer_list",
        json!({ "owner_kind": "project", "owner_id": project_id, "status": "ready" }),
    )
    .await;
    assert_eq!(list_proj["isError"], false, "{list_proj}");
    assert_eq!(text_of(&list_proj)["timers"].as_array().unwrap().len(), 1);
    assert_eq!(
        text_of(&list_proj)["timers"][0]["timer"]["timer_id"],
        "timer-worker-1"
    );

    let got = call_tool(
        addr,
        &session,
        "nession_server_timer_get",
        json!({ "timer_id": "timer-worker-1" }),
    )
    .await;
    assert_eq!(got["isError"], false, "{got}");
    assert_eq!(
        text_of(&got)["timer"]["execution"]["kind"],
        "worker_execution"
    );

    let assigns = call_tool(
        addr,
        &session,
        "nession_server_timer_assignments",
        json!({ "timer_id": "timer-worker-1", "agent_id": "agent-1" }),
    )
    .await;
    assert_eq!(assigns["isError"], false, "{assigns}");
    assert_eq!(
        text_of(&assigns)["assignments"][0]["provider_kind"],
        "in_process"
    );
    assert!(!assigns.to_string().contains("timer-super-secret-value"));

    // 6. CAS update, pause, and resume (stale fails without mutating).
    let stale_upd = call_tool(
        addr,
        &session,
        "nession_server_timer_update",
        json!({
            "timer_id": "timer-worker-1",
            "expected_revision": 99,
            "name": "Stale",
            "schedule": { "kind": "cron", "expression": "0 9 * * 1-5", "timezone": "UTC" },
            "execution": {
                "kind": "worker_execution",
                "worker_id": worker_id,
                "version_mode": "follow_latest"
            },
            "placement_policy": { "kind": "agent", "agent_id": "agent-1" }
        }),
    )
    .await;
    assert_eq!(stale_upd["isError"], true, "{stale_upd}");
    assert_eq!(text_of(&stale_upd)["error"]["kind"], "conflict");
    assert_eq!(text_of(&stale_upd)["error"]["current_revision"], 1);

    let upd = call_tool(
        addr,
        &session,
        "nession_server_timer_update",
        json!({
            "timer_id": "timer-worker-1",
            "expected_revision": 1,
            "name": "Worker Cron v2",
            "schedule": { "kind": "cron", "expression": "30 9 * * 1-5", "timezone": "UTC" },
            "execution": {
                "kind": "worker_execution",
                "worker_id": worker_id,
                "version_mode": "follow_latest"
            },
            "placement_policy": { "kind": "agent", "agent_id": "agent-1" }
        }),
    )
    .await;
    assert_eq!(upd["isError"], false, "{upd}");
    assert_eq!(text_of(&upd)["timer"]["revision"], 2);

    let stale_pause = call_tool(
        addr,
        &session,
        "nession_server_timer_pause",
        json!({ "timer_id": "timer-worker-1", "expected_revision": 1 }),
    )
    .await;
    assert_eq!(stale_pause["isError"], true);
    assert_eq!(text_of(&stale_pause)["error"]["kind"], "conflict");

    let paused = call_tool(
        addr,
        &session,
        "nession_server_timer_pause",
        json!({ "timer_id": "timer-worker-1", "expected_revision": 2 }),
    )
    .await;
    assert_eq!(paused["isError"], false, "{paused}");
    assert_eq!(text_of(&paused)["timer"]["enabled"], false);
    assert_eq!(text_of(&paused)["timer"]["revision"], 3);

    let stale_resume = call_tool(
        addr,
        &session,
        "nession_server_timer_resume",
        json!({ "timer_id": "timer-worker-1", "expected_revision": 2 }),
    )
    .await;
    assert_eq!(stale_resume["isError"], true);
    assert_eq!(text_of(&stale_resume)["error"]["kind"], "conflict");

    let resumed = call_tool(
        addr,
        &session,
        "nession_server_timer_resume",
        json!({ "timer_id": "timer-worker-1", "expected_revision": 3 }),
    )
    .await;
    assert_eq!(resumed["isError"], false, "{resumed}");
    assert_eq!(text_of(&resumed)["timer"]["enabled"], true);
    assert_eq!(text_of(&resumed)["timer"]["revision"], 4);

    // 7. Trigger, runs, timeline (redacted), log (redacted), keep_session, cancel_run.
    let trig = call_tool(
        addr,
        &session,
        "nession_server_timer_trigger",
        json!({ "timer_id": "timer-worker-1", "idempotency_key": "idem-int-1" }),
    )
    .await;
    assert_eq!(trig["isError"], false, "{trig}");
    assert_eq!(text_of(&trig)["run"]["run_id"], "run-int-1");

    let runs = call_tool(
        addr,
        &session,
        "nession_server_timer_runs",
        json!({ "timer_id": "timer-worker-1", "limit": 10 }),
    )
    .await;
    assert_eq!(runs["isError"], false, "{runs}");
    assert_eq!(text_of(&runs)["runs"][0]["run_id"], "run-int-1");

    let timeline = call_tool(
        addr,
        &session,
        "nession_server_timer_run_timeline",
        json!({ "timer_id": "timer-worker-1", "run_id": "run-int-1" }),
    )
    .await;
    assert_eq!(timeline["isError"], false, "{timeline}");
    assert_eq!(text_of(&timeline)["available"], true);
    assert!(!timeline.to_string().contains("sk-should-redact"));

    let log = call_tool(
        addr,
        &session,
        "nession_server_timer_run_log",
        json!({ "timer_id": "timer-worker-1", "run_id": "run-int-1", "cursor_offset": 0, "limit_bytes": 1024 }),
    )
    .await;
    assert_eq!(log["isError"], false, "{log}");
    assert_eq!(text_of(&log)["available"], true);
    assert_eq!(text_of(&log)["next_offset"], 37);
    assert!(!log.to_string().contains("sk-should-redact"));

    let kept = call_tool(
        addr,
        &session,
        "nession_server_timer_keep_session",
        json!({ "timer_id": "timer-worker-1", "run_id": "run-int-1" }),
    )
    .await;
    assert_eq!(kept["isError"], false, "{kept}");
    assert_eq!(text_of(&kept)["run"]["keep_session"], true);

    let cancelled = call_tool(
        addr,
        &session,
        "nession_server_timer_cancel_run",
        json!({ "timer_id": "timer-worker-1", "run_id": "run-int-1" }),
    )
    .await;
    assert_eq!(cancelled["isError"], false, "{cancelled}");
    assert_eq!(text_of(&cancelled)["run"]["status"], "cancelled");

    agent_task.abort();
    server.abort();
}

/// `#5894` SC-01..SC-04: end-to-end embedded Server MCP HTTP test covering all
/// 5 first-party Memory tools (`nession_memory_{status,search,retrieve,curate,retract}`)
/// over real Server + Agent `ExtensionCommandResponse<T>` envelopes.
#[tokio::test]
async fn embedded_mcp_memory_tools_policy_redaction_conflict_and_retract() {
    use nession_protocol::contracts::memory::v1::{
        AgentMemoryError, AgentMemoryRecordMutationResponse, AgentMemoryRecordRetractResponse,
        AgentMemoryRetrieveResponse, AgentMemorySearchResponse, AgentMemoryStatusResponse,
        MemoryColdFetchResultDto, MemoryColdFetchTriggerDto, MemoryColdFetchTriggerKind,
        MemoryCuratedRecordDto, MemoryRecordKind, MemoryRecordMutationOutcome, MemoryRecordScope,
        MemoryRecordStatus, MemoryRetrievalCoverageDto, MemorySearchHitDto,
        ServerMemoryProjectPolicy,
    };
    use nession_protocol::encode_extension_command_response;

    let (addr, server, db) = start_server(enabled_mcp()).await;
    let project_id = "project-123e4567-e89b-42d3-a456-426614174000";

    // Enable Memory opt-in policy directly via DB (config.update stays operator-only).
    let mut policy = ServerMemoryProjectPolicy::default_for_project(project_id);
    policy.enabled = true;
    policy.target_repo_url = Some("https://github.com/BestNathan/nession-memory.git".to_string());
    policy.updated_at_ms = 1_000;
    db.upsert_project_memory_policy(Some(0), &policy, None)
        .await
        .expect("seed memory policy");

    // Register a mock Agent answering all `agent.memory.*` RPC units with canonical ExtensionCommandResponse<T>.
    let (ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}"))
        .await
        .expect("agent socket");
    let (mut agent_sink, mut agent_stream) = ws.split();
    let register = json!({
        "msg_type": "server.agent.register",
        "id": "register-memory-agent",
        "timestamp": 0,
        "payload": {
            "agent_id": "agent-1",
            "hostname": "memory-host",
            "ip_address": "127.0.0.1",
            "port": 19993,
            "auth_token": TOKEN,
            "protocol_manifest": {
                "provider": "test-agent",
                "protocols": {
                    "agent.memory.status": { "versions": [1], "wire": ["agent.memory.status"] },
                    "agent.memory.search": { "versions": [1], "wire": ["agent.memory.search"] },
                    "agent.memory.retrieve": { "versions": [1], "wire": ["agent.memory.retrieve"] },
                    "agent.memory.record.stage": { "versions": [1], "wire": ["agent.memory.record.stage"] },
                    "agent.memory.record.promote": { "versions": [1], "wire": ["agent.memory.record.promote"] },
                    "agent.memory.record.resolve": { "versions": [1], "wire": ["agent.memory.record.resolve"] },
                    "agent.memory.record.retract": { "versions": [1], "wire": ["agent.memory.record.retract"] }
                }
            },
            "metadata": {
                "tmux_version": "3.3",
                "os_version": "Linux",
                "nession_version": "1.10.0"
            }
        }
    });
    agent_sink
        .send(WsMessage::Text(register.to_string()))
        .await
        .expect("register agent");
    let _ = tokio::time::timeout(Duration::from_secs(5), agent_stream.next())
        .await
        .expect("register ack timeout")
        .expect("register ack");

    let agent_task = tokio::spawn(async move {
        let retracted = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        while let Some(Ok(WsMessage::Text(raw))) = agent_stream.next().await {
            let Ok(parsed) = serde_json::from_str::<Value>(&raw) else {
                continue;
            };
            let msg_type = parsed["msg_type"].as_str().unwrap_or("");
            let request_id = parsed["payload"]["request_id"]
                .as_str()
                .unwrap_or("")
                .to_string();
            let wrapped = match msg_type {
                "agent.memory.status" => encode_extension_command_response(
                    &request_id,
                    msg_type,
                    AgentMemoryStatusResponse {
                        enabled: true,
                        agent_id: "agent-1".into(),
                        target_ref: "refs/memory/nodes/agent-1".into(),
                        background_task_running: false,
                        sqlite_opened: true,
                        batch_interval_secs: 3600,
                        storage_root: "/var/nession/agent/memory".into(),
                        checkpoints_db_path: "/var/nession/agent/memory/checkpoints.sqlite".into(),
                        fts_db_path: "/var/nession/agent/memory/fts.sqlite".into(),
                        total_sync_runs: 1,
                        last_sync_at: None,
                        last_batch_outcome: None,
                        last_commit_oid: None,
                        last_fts_rebuild: None,
                        last_error: None,
                    },
                )
                .expect("encode status"),
                "agent.memory.search" => {
                    let hits = if retracted.load(std::sync::atomic::Ordering::Acquire) {
                        Vec::new()
                    } else {
                        vec![MemorySearchHitDto {
                            memory_id: "mem-wal-1".into(),
                            kind: MemoryRecordKind::TechnicalDecision,
                            scope: MemoryRecordScope::Project,
                            project_id: Some(project_id.into()),
                            claim_key: "memory.wal".into(),
                            version: 1,
                            status: MemoryRecordStatus::Active,
                            title: "Use SQLite WAL".into(),
                            updated_at: "2027-01-01T00:00:00Z".into(),
                            score: 1.25,
                            snippet: "WAL mode enabled".into(),
                        }]
                    };
                    encode_extension_command_response(
                        &request_id,
                        msg_type,
                        AgentMemorySearchResponse {
                            ok: true,
                            enabled: true,
                            hits,
                            rebuild: None,
                            error: None,
                        },
                    )
                    .expect("encode search")
                }
                "agent.memory.retrieve" => {
                    let has_cold = parsed["payload"]
                        .get("cold_fetch")
                        .is_some_and(|v| !v.is_null());
                    let cold_fetch_result = has_cold.then(|| MemoryColdFetchResultDto {
                        trigger: MemoryColdFetchTriggerDto {
                            kind: MemoryColdFetchTriggerKind::ProvenanceDrillDown,
                            reason: None,
                            memory_id: Some("mem-wal-1".into()),
                            provenance_index: Some(0),
                        },
                        provider_id: "codex".into(),
                        storage_scope_id: "local".into(),
                        conversation_id: "conv-1".into(),
                        resolved_shard: Some("nession-memory-raw-2026H2".into()),
                        source_generation: 1,
                        segment_seq: 0,
                        verified_sha256: Some("abc".into()),
                        coverage_state: "available".into(),
                        bytes_returned: 12,
                        truncated: false,
                        lines: vec!["anchor line".into()],
                    });
                    encode_extension_command_response(
                        &request_id,
                        msg_type,
                        AgentMemoryRetrieveResponse {
                            ok: true,
                            enabled: true,
                            curated_records: Vec::new(),
                            hot_conversations: Vec::new(),
                            cold_archive_omitted: Vec::new(),
                            coverage: MemoryRetrievalCoverageDto {
                                cold_segments_fetched: u64::from(has_cold),
                                ..Default::default()
                            },
                            cold_fetch_result,
                            error: None,
                        },
                    )
                    .expect("encode retrieve")
                }
                "agent.memory.record.stage" => encode_extension_command_response(
                    &request_id,
                    msg_type,
                    AgentMemoryRecordMutationResponse {
                        ok: true,
                        enabled: true,
                        outcome: Some(MemoryRecordMutationOutcome::Staged),
                        record: None,
                        conflicted_ids: Vec::new(),
                        superseded_ids: Vec::new(),
                        conflict_proposal_path: None,
                        fts_rebuilt: false,
                        error: None,
                    },
                )
                .expect("encode stage"),
                "agent.memory.record.promote" => {
                    let body = parsed["payload"]["record"]["body_md"]
                        .as_str()
                        .unwrap_or("");
                    let mem_id = parsed["payload"]["record"]["memory_id"]
                        .as_str()
                        .unwrap_or("");
                    let resp = if body.contains("sk-ant-") {
                        AgentMemoryRecordMutationResponse {
                            ok: false,
                            enabled: true,
                            outcome: None,
                            record: None,
                            conflicted_ids: Vec::new(),
                            superseded_ids: Vec::new(),
                            conflict_proposal_path: None,
                            fts_rebuilt: false,
                            error: Some(AgentMemoryError::new(
                                "redaction_blocked",
                                "unredacted secret material rejected",
                            )),
                        }
                    } else if mem_id == "mem-wal-conflict" {
                        AgentMemoryRecordMutationResponse {
                            ok: false,
                            enabled: true,
                            outcome: Some(MemoryRecordMutationOutcome::Contested),
                            record: None,
                            conflicted_ids: vec!["mem-wal-1".into()],
                            superseded_ids: Vec::new(),
                            conflict_proposal_path: Some(
                                "staging/conflicts/mem-wal-conflict.md".into(),
                            ),
                            fts_rebuilt: true,
                            error: Some(AgentMemoryError::new(
                                "contested_claim",
                                "claim is contested; use resolve action",
                            )),
                        }
                    } else {
                        AgentMemoryRecordMutationResponse {
                            ok: true,
                            enabled: true,
                            outcome: Some(MemoryRecordMutationOutcome::Activated),
                            record: Some(MemoryCuratedRecordDto {
                                memory_id: mem_id.into(),
                                kind: MemoryRecordKind::TechnicalDecision,
                                scope: MemoryRecordScope::Project,
                                project_id: Some(project_id.into()),
                                claim_key: "memory.wal".into(),
                                version: 1,
                                status: MemoryRecordStatus::Active,
                                title: Some("Use SQLite WAL".into()),
                                tags: vec![],
                                body_md: body.into(),
                                updated_at: "2027-01-01T00:00:00Z".into(),
                                provenance_count: 1,
                            }),
                            conflicted_ids: Vec::new(),
                            superseded_ids: Vec::new(),
                            conflict_proposal_path: None,
                            fts_rebuilt: true,
                            error: None,
                        }
                    };
                    encode_extension_command_response(&request_id, msg_type, resp)
                        .expect("encode promote")
                }
                "agent.memory.record.resolve" => encode_extension_command_response(
                    &request_id,
                    msg_type,
                    AgentMemoryRecordMutationResponse {
                        ok: true,
                        enabled: true,
                        outcome: Some(MemoryRecordMutationOutcome::Resolved),
                        record: None,
                        conflicted_ids: Vec::new(),
                        superseded_ids: vec!["mem-wal-1".into(), "mem-wal-conflict".into()],
                        conflict_proposal_path: None,
                        fts_rebuilt: true,
                        error: None,
                    },
                )
                .expect("encode resolve"),
                "agent.memory.record.retract" => {
                    retracted.store(true, std::sync::atomic::Ordering::Release);
                    encode_extension_command_response(
                        &request_id,
                        msg_type,
                        AgentMemoryRecordRetractResponse {
                            ok: true,
                            enabled: true,
                            memory_id: Some("mem-wal-1".into()),
                            status: Some(MemoryRecordStatus::Retracted),
                            retracted_at: Some("2027-01-01T00:00:00Z".into()),
                            retracted_by: Some("operator".into()),
                            reason: Some("obsolete".into()),
                            fts_removed: true,
                            error: None,
                        },
                    )
                    .expect("encode retract")
                }
                _ => continue,
            };
            let envelope = json!({
                "msg_type": "server.agent.command-response",
                "id": format!("resp-{request_id}"),
                "timestamp": 0,
                "payload": wrapped
            });
            let _ = agent_sink.send(WsMessage::Text(envelope.to_string())).await;
        }
    });

    let session = initialize(addr).await;
    let prov = json!([{
        "provider_id": "codex",
        "storage_scope_id": "local",
        "conversation_id": "conv-1",
        "source_generation": 1,
        "segment_seq": 0,
        "start_line": 1,
        "end_line": 2,
        "source_sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        "extracted_at": "2027-01-01T00:00:00Z",
        "extractor_version": "test-v1",
        "confidence": 0.95
    }]);

    // 1. nession_memory_status returns enabled Project policy + reachable Agent.
    let status = call_tool(
        addr,
        &session,
        "nession_memory_status",
        json!({ "project_id": project_id, "agent_id": "agent-1" }),
    )
    .await;
    assert_eq!(status["isError"], false, "{status}");
    assert_eq!(text_of(&status)["policy"]["enabled"], true);
    assert_eq!(text_of(&status)["agents"][0]["reachable"], true);

    // 2. Disabled unconfigured Project fails closed.
    let disabled = call_tool(
        addr,
        &session,
        "nession_memory_search",
        json!({
            "project_id": "project-00000000-0000-4000-8000-000000000000",
            "text": "WAL"
        }),
    )
    .await;
    assert_eq!(disabled["isError"], true);
    assert_eq!(
        text_of(&disabled)["error"]["reason"],
        "memory_policy_disabled"
    );

    // 3. nession_memory_curate enforces missing_provenance, redaction_blocked, and contested conflict.
    let no_prov = call_tool(
        addr,
        &session,
        "nession_memory_curate",
        json!({
            "action": "promote",
            "agent_id": "agent-1",
            "memory_id": "mem-no-prov",
            "kind": "fact",
            "scope": "project",
            "project_id": project_id,
            "claim_key": "memory.wal",
            "body_md": "missing provenance"
        }),
    )
    .await;
    assert_eq!(no_prov["isError"], true);
    assert_eq!(text_of(&no_prov)["error"]["reason"], "missing_provenance");

    let secret_body = format!("secret {}{}", "sk-ant-", "testsecret0123456789");
    let redacted = call_tool(
        addr,
        &session,
        "nession_memory_curate",
        json!({
            "action": "promote",
            "agent_id": "agent-1",
            "memory_id": "mem-secret",
            "kind": "technical_decision",
            "scope": "project",
            "project_id": project_id,
            "claim_key": "memory.wal",
            "provenance": prov,
            "body_md": secret_body
        }),
    )
    .await;
    assert_eq!(redacted["isError"], true);
    assert_eq!(text_of(&redacted)["error"]["reason"], "redaction_blocked");

    let staged = call_tool(
        addr,
        &session,
        "nession_memory_curate",
        json!({
            "action": "stage",
            "agent_id": "agent-1",
            "memory_id": "mem-wal-1",
            "kind": "technical_decision",
            "scope": "project",
            "project_id": project_id,
            "claim_key": "memory.wal",
            "body_md": "Use SQLite WAL."
        }),
    )
    .await;
    assert_eq!(staged["isError"], false, "{staged}");
    assert_eq!(text_of(&staged)["outcome"], "staged");

    let promoted = call_tool(
        addr,
        &session,
        "nession_memory_curate",
        json!({
            "action": "promote",
            "agent_id": "agent-1",
            "memory_id": "mem-wal-1",
            "kind": "technical_decision",
            "scope": "project",
            "project_id": project_id,
            "claim_key": "memory.wal",
            "provenance": prov,
            "body_md": "Use SQLite WAL."
        }),
    )
    .await;
    assert_eq!(promoted["isError"], false, "{promoted}");
    assert_eq!(text_of(&promoted)["outcome"], "activated");

    let conflict = call_tool(
        addr,
        &session,
        "nession_memory_curate",
        json!({
            "action": "promote",
            "agent_id": "agent-1",
            "memory_id": "mem-wal-conflict",
            "kind": "technical_decision",
            "scope": "project",
            "project_id": project_id,
            "claim_key": "memory.wal",
            "provenance": prov,
            "body_md": "Disable WAL."
        }),
    )
    .await;
    assert_eq!(conflict["isError"], true);
    assert_eq!(text_of(&conflict)["error"]["kind"], "conflict");

    let resolved = call_tool(
        addr,
        &session,
        "nession_memory_curate",
        json!({
            "action": "resolve",
            "agent_id": "agent-1",
            "memory_id": "mem-wal-v2",
            "kind": "technical_decision",
            "scope": "project",
            "project_id": project_id,
            "claim_key": "memory.wal",
            "provenance": prov,
            "body_md": "Resolved WAL."
        }),
    )
    .await;
    assert_eq!(resolved["isError"], false, "{resolved}");
    assert_eq!(text_of(&resolved)["outcome"], "resolved");

    // 4. nession_memory_retrieve default has cold_segments_fetched=0; explicit cold_fetch returns 1.
    let default_ret = call_tool(
        addr,
        &session,
        "nession_memory_retrieve",
        json!({ "agent_id": "agent-1", "project_id": project_id, "query_text": "WAL" }),
    )
    .await;
    assert_eq!(default_ret["isError"], false, "{default_ret}");
    assert_eq!(
        text_of(&default_ret)["coverage"]["cold_segments_fetched"],
        0
    );

    let cold_ret = call_tool(
        addr,
        &session,
        "nession_memory_retrieve",
        json!({
            "agent_id": "agent-1",
            "project_id": project_id,
            "cold_fetch": {
                "trigger_kind": "provenance_drill_down",
                "memory_id": "mem-wal-1",
                "provenance_index": 0
            }
        }),
    )
    .await;
    assert_eq!(cold_ret["isError"], false, "{cold_ret}");
    assert_eq!(text_of(&cold_ret)["coverage"]["cold_segments_fetched"], 1);
    assert_eq!(
        text_of(&cold_ret)["cold_fetch_results"][0]["lines"][0],
        "anchor line"
    );

    // 5. nession_memory_search sees hit before retract, zero hits after retract.
    let before = call_tool(
        addr,
        &session,
        "nession_memory_search",
        json!({ "agent_id": "agent-1", "project_id": project_id, "text": "WAL" }),
    )
    .await;
    assert_eq!(before["isError"], false, "{before}");
    assert_eq!(text_of(&before)["hits"][0]["memory_id"], "mem-wal-1");

    let retract = call_tool(
        addr,
        &session,
        "nession_memory_retract",
        json!({
            "agent_id": "agent-1",
            "project_id": project_id,
            "memory_id": "mem-wal-1",
            "reason": "obsolete",
            "retracted_by": "operator"
        }),
    )
    .await;
    assert_eq!(retract["isError"], false, "{retract}");
    assert_eq!(text_of(&retract)["fts_removed"], true);

    let after = call_tool(
        addr,
        &session,
        "nession_memory_search",
        json!({ "agent_id": "agent-1", "project_id": project_id, "text": "WAL" }),
    )
    .await;
    assert_eq!(after["isError"], false, "{after}");
    assert_eq!(text_of(&after)["hits"].as_array().unwrap().len(), 0);

    agent_task.abort();
    server.abort();
}
