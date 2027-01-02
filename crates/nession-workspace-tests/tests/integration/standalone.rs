// Integration-test target: `clippy.toml` allows `unwrap`/`expect` and slice
// indexing in tests, but clippy does not recognise a separate integration
// test binary as "tests" for the `*-in-tests` configuration. Restate the same
// policy for this file instead of contorting every helper to return Result.
#![allow(clippy::expect_used, clippy::indexing_slicing)]

//! End-to-end standalone host (`#3264` SC-01/SC-04/SC-07).
//!
//! The real `nession-mcp` binary is started against a real Nession Server and
//! a real Agent. The Server route is observed through a broker participant
//! that registers like an Agent, while the direct-Agent mode is exercised
//! against the Agent's real tmux Sessions.

use std::net::SocketAddr;
use std::path::Path;
use std::process::{Child, Command};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use futures_util::{SinkExt, StreamExt};
use nession_agent::config::{AgentConfig, AttachMode};
use nession_agent::connection::{ServerClient, ServerClientHandle};
use nession_agent::extension::ExtensionRegistry;
use nession_agent::p2p_auth::P2pAuth;
use nession_agent::server::websocket::{AgentServer, AgentServerContext};
use nession_agent::session::metadata::SessionMetadataStore;
use nession_agent::session::registry::SessionRegistry;
use nession_agent::session::service::SessionService;
use nession_agent::tmux::manager::SessionManager;
use nession_common::config::{McpConfig, ServerConfig};
use nession_common::SecretString;
use nession_mcp::skills::{McpSkillContribution, McpSkillFile};
use nession_protocol::contracts::agent::v1::AgentMetadata;
use nession_protocol::contracts::mcp::v1::{McpSkillAnnouncement, McpSkillPackagePayload};
use nession_protocol::contracts::project::v1::{ProjectLocation, ProjectSessionDefaults};
use nession_server::agy_accounts::AgyMasterKey;
use nession_server::db::{Database, ProjectRow};
use nession_server::server::WebSocketServer;
use rand::Rng;
use rmcp::model::{
    CallToolRequestParams, GetSkillRequestParams, ProtocolVersion, ReadResourceRequestParams,
    ResourceContents, Skill, SkillResources,
};
use rmcp::service::NotificationContext;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::{ClientHandler, ClientLifecycleMode, ClientServiceExt, RoleClient};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message as WsMessage;

const MCP_TOKEN: &str = "mcp-inbound-token";
const SERVER_TOKEN: &str = "server-token";
const AGENT_TOKEN: &str = "agent-token";
const AGENT_ID: &str = "standalone-agent";
const CLUSTER_AGENT: &str = "cluster-agent";
/// A real tmux-backed Agent registered over the central Server connection.
const PROJECT_AGENT: &str = "project-agent";
/// A syntactically valid Server-minted Project identity.
const PROJECT_ID: &str = "project-123e4567-e89b-42d3-a456-426614174000";

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct HttpResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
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

    fn json(&self) -> Value {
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
        Value::Null
    }
}

async fn start_server_with_mcp(
    mcp_enabled: bool,
) -> (SocketAddr, tokio::task::JoinHandle<()>, Arc<Database>) {
    start_server_with_heartbeat(mcp_enabled, 10, 60).await
}

async fn start_server_with_heartbeat(
    mcp_enabled: bool,
    heartbeat_interval_secs: u64,
    heartbeat_timeout_secs: u64,
) -> (SocketAddr, tokio::task::JoinHandle<()>, Arc<Database>) {
    let config = ServerConfig {
        listen_address: "127.0.0.1:0".to_string(),
        auth_token: SERVER_TOKEN.to_string(),
        heartbeat_interval_secs,
        heartbeat_timeout_secs,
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
        mcp: McpConfig {
            enabled: mcp_enabled,
            ..Default::default()
        },
        ..Default::default()
    };
    let db = Database::new(":memory:").await.expect("database");
    let db = Arc::new(db);
    let agy_master_key = Arc::new(AgyMasterKey::from_bytes_for_test([0x5A; 32]));
    let mut server = WebSocketServer::with_owner_contracts_and_agy_master_key(
        config,
        Arc::clone(&db),
        FIXTURE_OWNER_CONTRACTS,
        agy_master_key,
    )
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

/// The approved owner contracts this test Server adds to the built-in
/// inventory (`#4825`).
///
/// A fixture contribution is not in the production source-pinned inventory. The
/// explicit owner-registration seam lets this integration test approve exactly
/// this test owner for its own Server, in addition to the built-in owners,
/// without publishing a fixture Tool to every deployment. The descriptor is the
/// manifest's own contract, so a participant that announces it is
/// `compatible`.
const FIXTURE_OWNER_CONTRACTS: &str = r#"{
  "schema_version": 1,
  "owners": [
    {
      "owner_id": "fixture-extension",
      "tools": [
        {
          "name": "fixture_extension_echo",
          "provider": "fixture-extension",
          "description": "Echo one message.",
          "routing": "agent",
          "input_schema": {
            "type": "object",
            "additionalProperties": false,
            "required": ["agent_id", "message", "session_id"],
            "properties": {
              "agent_id": { "type": "string", "description": "The owning Agent." },
              "message": { "type": "string", "description": "The message to echo." },
              "session_id": { "type": "string", "description": "The owner-specific Session." }
            }
          },
          "output_schema": {
            "type": "object",
            "properties": {
              "message": { "type": "string", "description": "The echoed message." },
              "agent": { "type": "string", "description": "The answering Agent." }
            }
          }
        }
      ]
    }
  ]
}"#;

async fn start_agent(
    agent_token: &str,
    mcp_enabled: bool,
) -> (SocketAddr, nession_agent::server::ServerHandle) {
    let tmp = Box::leak(Box::new(tempfile::tempdir().expect("tempdir")));
    let tmux = Arc::new(SessionManager::new());
    let store = Arc::new(SessionMetadataStore::with_root(
        Arc::clone(&tmux),
        tmp.path().join("sessions"),
    ));
    start_agent_with(
        agent_token,
        mcp_enabled,
        AGENT_ID,
        Arc::clone(&tmux),
        store,
        tmp.path().to_string_lossy().into_owned(),
    )
    .await
}

/// The same real Agent over explicitly shared tmux/metadata owners.
///
/// A production Agent serves its P2P endpoint and its central connection from
/// one process, one tmux server and one metadata store. Tests that compare
/// those two surfaces must share the same owners, or the metadata files land
/// under different roots for one incarnation.
async fn start_agent_with(
    agent_token: &str,
    mcp_enabled: bool,
    agent_id: &str,
    tmux: Arc<SessionManager>,
    session_metadata: Arc<SessionMetadataStore>,
    data_dir: String,
) -> (SocketAddr, nession_agent::server::ServerHandle) {
    let (resize, _resize_updates) = nession_agent::server::ResizeReporter::new();
    let mut server = AgentServer::new(
        "127.0.0.1:0",
        agent_id,
        None,
        data_dir.clone(),
        data_dir.as_str(),
        AttachMode::Plain,
        AgentServerContext {
            resize,
            auth: Arc::new(P2pAuth::new(agent_token)),
            mutations: nession_agent::execution::mutation_scheduler(),
            tmux,
            session_metadata,
            terminal_cols: nession_common::config::DEFAULT_TERMINAL_COLS,
            handshake_policy: Default::default(),
            #[cfg(unix)]
            discovery: None,
        },
    )
    .expect("agent server");
    if mcp_enabled {
        let config = AgentConfig {
            server_url: String::new(),
            auth_token: String::new(),
            agent_token: agent_token.to_string(),
            mcp: McpConfig {
                enabled: true,
                ..Default::default()
            },
            ..Default::default()
        };
        server
            .mount_mcp(&config, agent_token, Vec::new())
            .expect("mount MCP");
    }
    let (handle, addr) = server.start().await.expect("start agent");
    tokio::time::sleep(Duration::from_millis(50)).await;
    (addr, handle)
}

/// Register one Agent id using explicitly shared tmux/metadata owners.
///
/// The Server's canonical `server.session.create`/list routes then reach this
/// Agent's real `SessionManager`, which is what makes the Project-context
/// proof a Server+Agent+tmux runtime Case rather than a projection test.
async fn register_real_agent_with(
    server_addr: SocketAddr,
    agent_id: &str,
    tmux: Arc<SessionManager>,
    session_metadata: Arc<SessionMetadataStore>,
) -> ServerClientHandle {
    let metadata = AgentMetadata {
        tmux_version: "3.3".to_string(),
        os_version: "test".to_string(),
        nession_version: "0.1.0".to_string(),
        image_tag: "test".to_string(),
        architecture: String::new(),
        os: String::new(),
        variant: None,
    };
    let registry = ExtensionRegistry::new(
        agent_id,
        Vec::new(),
        nession_agent::protocol::served_descriptors().expect("served descriptors"),
    )
    .expect("extension registry");
    // Production composes the P2P listener's Session runtime into the central
    // connection (`#4860`); the Server-relayed capture/input path must reuse
    // the same attach policy rather than report a missing runtime.
    let sessions = Arc::new(SessionRegistry::new());
    let service = Arc::new(SessionService::new(Arc::clone(&tmux), AttachMode::Plain));
    let client = ServerClient::new(
        format!("ws://{server_addr}"),
        SERVER_TOKEN,
        agent_id,
        "test-host",
        "127.0.0.1",
        19998,
        None,
        Vec::new(),
        None,
        metadata,
        tmux,
        "/tmp".to_string(),
        Some(Arc::new(registry)),
        SecretString::new(AGENT_TOKEN),
        nession_agent::execution::mutation_scheduler(),
    )
    .with_file_ops(Arc::new(nession_agent::fs::ops::FileOps::new(
        nession_agent::fs::sandbox::PathSandbox::new(std::env::temp_dir())
            .expect("fixture filesystem view"),
    )))
    .with_session_metadata(session_metadata)
    .with_session_runtime(sessions, service);
    let (handle, _interval) = client.connect_and_run().await.expect("register agent");
    handle
}

/// Send one authenticated Server request on a fresh WebSocket.
///
/// This is how a Web client reaches the real `server_routes!` table. The
/// connection is closed after the reply; only the reply payload is returned.
async fn remove_offline_agent(server_addr: std::net::SocketAddr, agent_id: &str) -> Value {
    let preview = server_call(
        server_addr,
        "server.agent.remove.preview",
        json!({ "agent_id": agent_id }),
    )
    .await;
    assert_eq!(preview["permitted"], true, "preview refused: {preview}");
    server_call(
        server_addr,
        "server.agent.remove",
        json!({
            "agent_id": agent_id,
            "expected_revision": preview["registry_revision"],
            "expected_connectivity_generation": preview["connectivity_generation"],
            "idempotency_key": format!("rm-{agent_id}-{}", uuid::Uuid::new_v4()),
        }),
    )
    .await
}

async fn server_call(addr: SocketAddr, wire: &str, payload: Value) -> Value {
    websocket_call(addr, "server.auth", SERVER_TOKEN, wire, payload).await
}

async fn websocket_call(
    addr: SocketAddr,
    auth_wire: &str,
    token: &str,
    wire: &str,
    payload: Value,
) -> Value {
    let (ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}"))
        .await
        .expect("server socket");
    let (mut sink, mut stream) = ws.split();
    let auth = json!({
        "msg_type": auth_wire,
        "id": "auth-1",
        "timestamp": 0,
        "payload": { "auth_token": token, "client_id": "integration-test" }
    });
    sink.send(WsMessage::Text(auth.to_string()))
        .await
        .expect("send auth");
    let reply = tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(Ok(frame)) = stream.next().await {
            let parsed: Value =
                serde_json::from_str(frame.to_text().expect("text frame")).expect("auth JSON");
            if parsed["id"] == "auth-1" {
                return parsed;
            }
        }
        panic!("the Server closed before answering auth");
    })
    .await
    .expect("auth reply timeout");
    assert_eq!(reply["payload"]["status"], "success", "{reply}");

    let id = format!("call-{}", uuid::Uuid::new_v4());
    let request = json!({ "msg_type": wire, "id": id, "timestamp": 0, "payload": payload });
    sink.send(WsMessage::Text(request.to_string()))
        .await
        .expect("send request");
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(Ok(frame)) = stream.next().await {
            let parsed: Value =
                serde_json::from_str(frame.to_text().expect("text frame")).expect("reply JSON");
            if parsed["id"] == id.as_str() {
                return parsed["payload"].clone();
            }
        }
        panic!("the Server closed before answering {wire}");
    })
    .await
    .unwrap_or_else(|_| panic!("{wire} reply timeout"))
}

fn nession_mcp_bin() -> &'static Path {
    static BIN: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    BIN.get_or_init(|| {
        if let Some(path) = std::env::var_os("CARGO_BIN_EXE_nession-mcp") {
            let p = std::path::PathBuf::from(path);
            if p.is_file() {
                return p;
            }
        }
        let exe_name = if cfg!(windows) {
            "nession-mcp.exe"
        } else {
            "nession-mcp"
        };
        let exe = std::env::current_exe().expect("current_exe");
        // When NESSION_MCP_APPS_DIR is set, always rebuild so a stale cached
        // binary cannot be reused without the current packaged MCP Apps bundle.
        if std::env::var_os("NESSION_MCP_APPS_DIR").is_none() {
            for dir in exe.ancestors().skip(1) {
                let candidate = dir.join(exe_name);
                if candidate.is_file() {
                    return candidate;
                }
            }
        }
        let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut cmd = Command::new("cargo");
        cmd.args(["build", "-p", "nession-mcp", "--bin", "nession-mcp"])
            .current_dir(manifest_dir.join("../.."));
        if let Some(target_dir) = exe
            .parent()
            .and_then(|p| p.parent())
            .and_then(|p| p.parent())
        {
            cmd.arg("--target-dir").arg(target_dir);
        }
        let status = cmd.status().expect("build nession-mcp binary");
        assert!(
            status.success(),
            "cargo build -p nession-mcp --bin nession-mcp failed"
        );
        for dir in exe.ancestors().skip(1) {
            let candidate = dir.join(exe_name);
            if candidate.is_file() {
                return candidate;
            }
        }
        panic!("nession-mcp binary not found next to {}", exe.display());
    })
}

async fn spawn_standalone(config_path: &Path) -> ChildGuard {
    let bin = tokio::task::spawn_blocking(nession_mcp_bin)
        .await
        .expect("build nession-mcp binary");
    // not-tmux: this starts the standalone MCP host, which owns no tmux
    // server or Session and spawns no tmux process.
    let child = Command::new(bin)
        .arg("--config")
        .arg(config_path)
        .env("RUST_LOG", "warn")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn nession-mcp");
    ChildGuard(child)
}

/// Read the bound address the standalone binary prints after it binds.
async fn await_listen_addr(child: &mut Child) -> SocketAddr {
    let stdout = child.stdout.take().expect("piped stdout");
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        use std::io::BufRead;
        let reader = std::io::BufReader::new(stdout);
        for line in reader.lines() {
            match line {
                Ok(line) => {
                    if let Some(addr) = line.strip_prefix("nession-mcp listening on ") {
                        let _ = sender.send(Some(addr.trim().to_string()));
                        return;
                    }
                }
                Err(_) => break,
            }
        }
        let _ = sender.send(None);
    });
    let read = tokio::time::timeout(
        Duration::from_secs(10),
        tokio::task::spawn_blocking(move || receiver.recv()),
    )
    .await
    .expect("the standalone listener did not announce itself")
    .expect("the stdout reader panicked");
    read.expect("the stdout reader ended without a result")
        .expect("the standalone listener printed no address")
        .parse()
        .expect("the announced address is a SocketAddr")
}

async fn send(
    addr: SocketAddr,
    method: &str,
    token: Option<&str>,
    session: Option<&str>,
    body: &str,
) -> Option<HttpResponse> {
    send_to(addr, "/mcp", method, token, session, body).await
}

async fn send_to(
    addr: SocketAddr,
    target: &str,
    method: &str,
    token: Option<&str>,
    session: Option<&str>,
    body: &str,
) -> Option<HttpResponse> {
    let mut stream = TcpStream::connect(addr).await.ok()?;
    let mut head = format!(
        "{method} {target} HTTP/1.1\r\nHost: 127.0.0.1\r\nAccept: application/json, \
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
    let _ = stream.read_to_end(&mut raw).await;
    if raw.is_empty() {
        return None;
    }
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
                .map(|(key, value)| (key.trim().to_string(), value.trim().to_string()))
        })
        .collect();
    Some(HttpResponse {
        status,
        headers,
        body: body.to_string(),
    })
}

async fn initialize_with(addr: SocketAddr, token: &str) -> String {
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
    let response = send(addr, "POST", Some(token), None, &body)
        .await
        .expect("initialize response");
    assert_eq!(response.status, 200, "{}", response.body);
    response
        .header("Mcp-Session-Id")
        .expect("session")
        .to_string()
}

async fn call_tool(
    addr: SocketAddr,
    token: &str,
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
    let response = send(addr, "POST", Some(token), Some(session), &body)
        .await
        .expect("tool response");
    assert_eq!(response.status, 200, "{}", response.body);
    response.json()["result"].clone()
}

async fn tools_of(addr: SocketAddr, token: &str) -> Value {
    let session = initialize_with(addr, token).await;
    let body = json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/list" }).to_string();
    let response = send(addr, "POST", Some(token), Some(&session), &body)
        .await
        .expect("tools/list response");
    assert_eq!(response.status, 200, "{}", response.body);
    response.json()["result"]["tools"].clone()
}

fn text_of(result: &Value) -> Value {
    let text = result["content"][0]["text"].as_str().expect("text content");
    serde_json::from_str(text).expect("tool text is JSON")
}

#[derive(Default)]
struct BrokerLog {
    commands: Mutex<Vec<String>>,
    sessions: Mutex<Vec<String>>,
    /// The `expected_instance_id` each routed kill carried (#4302), so a test
    /// can prove the precondition survives the Server route, not just the Tool.
    kill_preconditions: Mutex<Vec<Option<String>>>,
}

impl BrokerLog {
    fn commands(&self) -> Vec<String> {
        self.commands.lock().expect("broker log").clone()
    }

    fn kill_preconditions(&self) -> Vec<Option<String>> {
        self.kill_preconditions.lock().expect("broker log").clone()
    }
}

/// Register a participant that answers like an Agent and records the commands
/// the Server routes to it.
async fn register_and_answer(addr: SocketAddr) -> (tokio::task::JoinHandle<()>, Arc<BrokerLog>) {
    let log = Arc::new(BrokerLog::default());
    let (ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}"))
        .await
        .expect("mock agent socket");
    let (mut sink, mut stream) = ws.split();
    let register = json!({
        "msg_type": "server.agent.register",
        "id": "register-1",
        "timestamp": 0,
        "payload": {
            "agent_id": CLUSTER_AGENT,
            "hostname": "mock",
            "ip_address": "127.0.0.1",
            "port": 19999,
            "auth_token": SERVER_TOKEN,
            "protocol_manifest": { "provider": "test-agent", "protocols": {
                "agent.session.create-receipt":{"versions":[1],"wire":["agent.session.create-receipt"]}
            } },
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
    let task_log = Arc::clone(&log);
    let answering_agent = CLUSTER_AGENT.to_string();
    let task = tokio::spawn(async move {
        let mut receipts = std::collections::HashMap::<String, Value>::new();
        let mut heartbeat = tokio::time::interval(Duration::from_millis(500));
        loop {
            tokio::select! {
                frame = stream.next() => {
            let Some(Ok(frame)) = frame else { break };
            let Ok(text) = frame.to_text() else { continue };
            let Ok(parsed) = serde_json::from_str::<Value>(text) else {
                continue;
            };
            let Some(request_id) = parsed["payload"]["request_id"].as_str() else {
                continue;
            };
            let command = parsed["msg_type"].as_str().unwrap_or_default().to_string();
            task_log
                .commands
                .lock()
                .expect("broker log")
                .push(command.clone());
            let session_name = parsed["payload"]["name"].as_str().unwrap_or("work");
            let reported: Vec<Value> = {
                let mut sessions = task_log.sessions.lock().expect("broker sessions");
                match command.as_str() {
                    "agent.session.create" => sessions.push(session_name.to_string()),
                    "agent.session.kill" => {
                        sessions.retain(|name| name != session_name);
                        task_log
                            .kill_preconditions
                            .lock()
                            .expect("broker log")
                            .push(
                                parsed["payload"]["expected_instance_id"]
                                    .as_str()
                                    .map(str::to_owned),
                            );
                    }
                    _ => {}
                }
                sessions
                    .iter()
                    .map(|name| json!({ "name": name, "instance_id":"instance-a" }))
                    .collect()
            };
            let response = {
                // The mock Agent reports a real convergence status for binding
                // commands, and refuses a binding replacement for Sessions
                // whose name says "fail" so the Server's committed-desired /
                // failed-runtime split is exercised through MCP.
                let is_binding = command.starts_with("agent.session.env.binding.");
                let failing = session_name.contains("fail");
                let success = !(is_binding && command.ends_with(".set") && failing);
                let mut payload = json!({
                    "request_id": request_id,
                    "command": command,
                    "success": success,
                    "error": if success { Value::Null } else { json!("tmux refused the binding") },
                    "session_name": session_name,
                    "instance_id": "instance-a",
                    "sessions": reported,
                    "warnings": []
                });
                if command == "agent.session.create" && parsed["payload"]["persist_receipt"] == true {
                    payload["command"] = json!("session.create");
                    receipts.insert(request_id.to_owned(), payload.clone());
                } else if command == "agent.session.create-receipt" {
                    let query = &parsed["payload"];
                    let receipt = query["command_id"].as_str().and_then(|id| receipts.get(id))
                        .filter(|ack| ack["session_name"] == session_name && ack["instance_id"] == query["instance_id"])
                        .filter(|_| reported.iter().any(|session| session["name"] == session_name && session["instance_id"] == query["instance_id"]));
                    payload = json!({"request_id":request_id, "command":"session.create-receipt", "success":receipt.is_some(), "receipt":receipt});
                }
                if is_binding {
                    payload["observed"] = json!({
                        "applied_revision": if success { 1 } else { 0 },
                        "status": "pending_shell",
                        "profiles": [],
                        "managed_keys": ["BINDING_SECRET"],
                        "shell": "bash",
                        "shell_revision": 0
                    });
                    if failing {
                        payload["observed"]["status"] = json!("error");
                        payload["observed"]["last_error"] = json!("tmux refused the binding");
                    }
                }
                json!({
                    "msg_type": "server.agent.command-response",
                    "id": format!("response-{request_id}"),
                    "timestamp": 0,
                    "payload": payload
                })
            };
            if sink.send(WsMessage::Text(response.to_string())).await.is_err() {
                break;
            }
                }
                _ = heartbeat.tick() => {
                    let beat = json!({
                        "msg_type": "control.heartbeat",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": 0,
                        "payload": {
                            "agent_id": answering_agent,
                            "status": "online",
                            "session_count": 0,
                            "active_sessions": 0,
                            "metadata": { "uptime_seconds": 0, "load_average": [0.0, 0.0, 0.0] }
                        }
                    });
                    if sink.send(WsMessage::Text(beat.to_string())).await.is_err() {
                        break;
                    }
                }
            }
        }
    });
    (task, log)
}

fn unique_name(prefix: &str) -> String {
    let suffix: u32 = rand::thread_rng().gen();
    format!("nession-test-mcp-{prefix}-{suffix}")
}

fn write_routed_config(dir: &Path, server_addr: SocketAddr) -> std::path::PathBuf {
    let config_path = dir.join("mcp.toml");
    std::fs::write(
        &config_path,
        format!(
            "[mcp]\n\
             listen_address = \"127.0.0.1:0\"\n\
             auth_token = \"{MCP_TOKEN}\"\n\
             \n\
             [backend.server]\n\
             endpoint = \"ws://{server_addr}\"\n\
             auth_token = \"{SERVER_TOKEN}\"\n"
        ),
    )
    .expect("write config");
    config_path
}

/// A routed config whose Skill refresh interval is explicitly bounded.
fn write_routed_config_with_refresh(
    dir: &Path,
    server_addr: SocketAddr,
    refresh_secs: u64,
) -> std::path::PathBuf {
    let config_path = dir.join("mcp.toml");
    std::fs::write(
        &config_path,
        format!(
            "[mcp]\n\
             listen_address = \"127.0.0.1:0\"\n\
             auth_token = \"{MCP_TOKEN}\"\n\
             \n\
             [backend.server]\n\
             endpoint = \"ws://{server_addr}\"\n\
             auth_token = \"{SERVER_TOKEN}\"\n\
             skill_refresh_secs = {refresh_secs}\n"
        ),
    )
    .expect("write config");
    config_path
}

fn write_direct_config(
    dir: &Path,
    server_addr: SocketAddr,
    agent_addr: SocketAddr,
) -> std::path::PathBuf {
    let config_path = dir.join("mcp.toml");
    std::fs::write(
        &config_path,
        format!(
            "[mcp]\n\
             listen_address = \"127.0.0.1:0\"\n\
             auth_token = \"{MCP_TOKEN}\"\n\
             \n\
             [backend.server]\n\
             endpoint = \"ws://{server_addr}\"\n\
             auth_token = \"{SERVER_TOKEN}\"\n\
             \n\
             [backend.agent]\n\
             endpoint = \"ws://{agent_addr}\"\n\
             auth_token = \"{AGENT_TOKEN}\"\n\
             agent_id = \"{AGENT_ID}\"\n"
        ),
    )
    .expect("write config");
    config_path
}

/// Send `SIGTERM` and require the program to exit on its own.
async fn terminate_and_wait(child: &mut Child) {
    let status = Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .expect("signal the process");
    assert!(status.success(), "kill -TERM failed");
    for _ in 0..100 {
        match child.try_wait() {
            Ok(Some(status)) => {
                assert!(status.success(), "nession-mcp exited with {status}");
                return;
            }
            Ok(None) => tokio::time::sleep(Duration::from_millis(50)).await,
            Err(error) => panic!("waiting for nession-mcp failed: {error}"),
        }
    }
    panic!("nession-mcp did not exit after SIGTERM");
}

/// An actual standalone process supports headerless clients only when explicitly enabled.
#[tokio::test]
async fn standalone_query_token_authentication_is_opt_in() {
    let (server_addr, server_task, _db) = start_server_with_mcp(false).await;
    let dir = tempfile::tempdir().expect("tempdir");
    let config_path = write_routed_config(dir.path(), server_addr);
    let mut child = spawn_standalone(&config_path).await;
    let addr = await_listen_addr(&mut child.0).await;
    let initialize = json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {
            "protocolVersion": "2025-03-26",
            "capabilities": {},
            "clientInfo": { "name": "query-test", "version": "1" }
        }
    })
    .to_string();

    let disabled = send_to(
        addr,
        "/mcp?token=mcp-inbound-token",
        "POST",
        None,
        None,
        &initialize,
    )
    .await
    .expect("default HTTP response");
    assert_eq!(disabled.status, 401);
    assert!(!disabled.body.contains(MCP_TOKEN));
    assert_eq!(
        send(addr, "POST", Some(MCP_TOKEN), None, &initialize)
            .await
            .expect("header authentication")
            .status,
        200
    );
    terminate_and_wait(&mut child.0).await;

    let original = std::fs::read_to_string(&config_path).expect("read standalone config");
    let enabled = original.replacen(
        &format!("auth_token = \"{MCP_TOKEN}\""),
        &format!("auth_token = \"{MCP_TOKEN}\"\nallow_query_token = true"),
        1,
    );
    std::fs::write(&config_path, enabled).expect("enable query authentication");
    let mut child = spawn_standalone(&config_path).await;
    let addr = await_listen_addr(&mut child.0).await;
    let query = "/mcp?token=mcp%2Dinbound%2Dtoken";
    let initialized = send_to(addr, query, "POST", None, None, &initialize)
        .await
        .expect("query HTTP response");
    assert_eq!(initialized.status, 200, "{}", initialized.body);
    let session = initialized
        .header("Mcp-Session-Id")
        .expect("legacy MCP session");
    let listed = send_to(
        addr,
        query,
        "POST",
        None,
        Some(session),
        &json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }).to_string(),
    )
    .await
    .expect("query-only tools/list");
    assert_eq!(listed.status, 200, "{}", listed.body);
    assert_eq!(
        listed.json()["result"]["tools"]
            .as_array()
            .expect("tools")
            .len(),
        60
    );

    for target in [
        "/mcp?token=wrong",
        "/mcp?token=",
        "/mcp?token=mcp-inbound-token&token=mcp-inbound-token",
        "/mcp?token=mcp-inbound-token%",
    ] {
        let denied = send_to(addr, target, "POST", None, None, &initialize)
            .await
            .expect("refusal");
        assert_eq!(denied.status, 401, "{target}");
        assert!(!denied.body.contains(MCP_TOKEN));
    }
    let conflict = send_to(addr, query, "POST", Some("wrong"), None, &initialize)
        .await
        .expect("conflicting header");
    assert_eq!(conflict.status, 401);
    assert_eq!(
        send_to(addr, query, "POST", Some(MCP_TOKEN), None, &initialize)
            .await
            .expect("matching credentials")
            .status,
        200
    );
    assert_eq!(
        send_to(
            addr,
            "/other?token=mcp-inbound-token",
            "POST",
            None,
            None,
            &initialize
        )
        .await
        .expect("wrong path")
        .status,
        404
    );
    assert_eq!(
        send(addr, "POST", Some(MCP_TOKEN), None, &initialize)
            .await
            .expect("legacy bearer")
            .status,
        200
    );

    terminate_and_wait(&mut child.0).await;
    server_task.abort();
}

#[tokio::test]
async fn standalone_routes_agent_session_tools_through_the_server() {
    let (server_addr, server_task, _db) = start_server_with_mcp(false).await;
    let (mock_agent, broker) = register_and_answer(server_addr).await;

    let dir = tempfile::tempdir().expect("tempdir");
    let config_path = write_routed_config(dir.path(), server_addr);
    let mut child = spawn_standalone(&config_path).await;
    let mcp_addr = await_listen_addr(&mut child.0).await;

    let anonymous = send(
        mcp_addr,
        "POST",
        None,
        None,
        &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize" }).to_string(),
    )
    .await
    .expect("HTTP answer");
    assert_eq!(anonymous.status, 401);

    let session = initialize_with(mcp_addr, MCP_TOKEN).await;
    let tools = tools_of(mcp_addr, MCP_TOKEN).await;
    assert_eq!(tools.as_array().expect("tools").len(), 60);

    let agents = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_server_list_agents",
        json!({}),
    )
    .await;
    assert_eq!(agents["isError"], false, "{agents}");
    assert_eq!(text_of(&agents)["agents"][0]["agent_id"], CLUSTER_AGENT);

    // No [backend.agent] is configured: the Session operation must still reach
    // the named Agent, through the Server's canonical route.
    let name = unique_name("routed");
    let created = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_session_create",
        json!({
            "scope": {"kind": "standalone", "reason": "isolated integration fixture"},
            "attempt_id": uuid::Uuid::new_v4().to_string(),
            "agent_id": CLUSTER_AGENT,
            "name": name
        }),
    )
    .await;
    assert_eq!(created["isError"], false, "{created}");

    let listed = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_agent_list_sessions",
        json!({ "agent_id": CLUSTER_AGENT }),
    )
    .await;
    assert_eq!(listed["isError"], false, "{listed}");
    assert!(
        text_of(&listed)["sessions"]
            .as_array()
            .expect("sessions")
            .iter()
            .any(|entry| entry["name"] == name),
        "the Server-routed Agent truth is missing the created Session: {listed}"
    );

    let killed = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_agent_kill_session",
        json!({
            "agent_id": CLUSTER_AGENT,
            "name": name,
            "expected_instance_id": "instance-a"
        }),
    )
    .await;
    assert_eq!(killed["isError"], false, "{killed}");
    assert_eq!(
        broker.kill_preconditions(),
        vec![Some("instance-a".to_string())],
        "the Server route must forward the caller-observed incarnation (#4302)"
    );

    let commands = broker.commands();
    assert!(
        commands
            .iter()
            .any(|command| command == "agent.session.create"),
        "the Server route never asked the Agent to create: {commands:?}"
    );
    assert!(
        commands
            .iter()
            .any(|command| command == "agent.session.report"),
        "the Server route never asked the Agent for live Session state: {commands:?}"
    );
    assert!(
        commands
            .iter()
            .any(|command| command == "agent.session.kill"),
        "the Server route never asked the Agent to kill: {commands:?}"
    );

    let wrong = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_agent_list_sessions",
        json!({ "agent_id": "not-registered" }),
    )
    .await;
    assert_eq!(wrong["isError"], true, "{wrong}");

    terminate_and_wait(&mut child.0).await;
    mock_agent.abort();
    server_task.abort();
}

/// The three binding Tools replace/get/reapply one Session through the real
/// Server, keep the durable revision safe under a stale writer, and never put
/// ENV values in a result.
#[tokio::test]
async fn a_v1_only_server_never_receives_the_scoped_create_mutation() {
    use nession_mcp::backend::ClusterBackend;
    use nession_mcp::remote::RemoteClusterBackend;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let cluster = RemoteClusterBackend::new(
        format!("ws://{}", listener.local_addr().unwrap()),
        SERVER_TOKEN,
    );
    let peer = async {
        let (stream, _) = listener.accept().await.unwrap();
        let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
        for (expected, payload) in [
            ("server.auth", json!({"status":"success","message":"ok"})),
            (
                "server.info",
                json!({
                    "version":"fixture","uptime_seconds":0,"agent_count":1,"online_agent_count":1,"session_count":0,
                    "protocol_manifest":{"provider":"old-server","protocols":{
                        "server.session.create":{"versions":[1],"wire":["server.session.create"]}
                    }}
                }),
            ),
        ] {
            let frame = socket.next().await.unwrap().unwrap();
            let request: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
            assert_eq!(request["msg_type"], expected);
            let reply =
                json!({"msg_type":expected, "id":request["id"], "timestamp":0, "payload":payload});
            socket
                .send(WsMessage::Text(reply.to_string()))
                .await
                .unwrap();
        }
        assert!(matches!(
            socket.next().await,
            None | Some(Ok(WsMessage::Close(_)))
        ));
    };
    let request = serde_json::from_value(json!({
        "agent_id":"a", "name":"isolated", "scope":{"kind":"standalone","reason":"fixture"},
        "attempt_id":uuid::Uuid::new_v4().to_string()
    }))
    .unwrap();
    let ((), refusal) = tokio::join!(peer, cluster.create_project_session(request));
    assert_eq!(
        refusal.unwrap_err().reason.as_deref(),
        Some("tool_contract_incompatible")
    );
}

#[tokio::test]
async fn project_context_sessions_use_server_association_and_real_agent_runtime() {
    let (server_addr, server_task, db) = start_server_with_mcp(true).await;
    let metadata_root = Box::leak(Box::new(
        tempfile::tempdir().expect("metadata fixture root"),
    ));
    let tmux = Arc::new(SessionManager::new());
    let session_metadata = Arc::new(SessionMetadataStore::with_root(
        Arc::clone(&tmux),
        metadata_root.path().join("sessions"),
    ));
    let agent_handle = register_real_agent_with(
        server_addr,
        PROJECT_AGENT,
        Arc::clone(&tmux),
        session_metadata,
    )
    .await;

    let project_dir = tempfile::tempdir().expect("project directory");
    let project_path = project_dir.path().to_string_lossy().into_owned();
    db.insert_project(&ProjectRow {
        project_id: PROJECT_ID.to_string(),
        revision: 1,
        name: "MCP Project".to_string(),
        description: Some("a Project-context Session test".to_string()),
        source: None,
        locations: vec![ProjectLocation::from_legacy(
            PROJECT_ID,
            PROJECT_AGENT,
            project_path.clone(),
            true,
            1,
            2,
        )],
        session_defaults: Some(ProjectSessionDefaults {
            shell: None,
            env_profile_ids: vec!["base.env".to_string()],
            sandbox_policy_ref: None,
        }),
        image_digest: None,
        created_at: 1,
        updated_at: 2,
    })
    .await
    .expect("insert Project");

    let dir = tempfile::tempdir().expect("tempdir");
    let config_path = write_routed_config(dir.path(), server_addr);
    let mut child = spawn_standalone(&config_path).await;
    let mcp_addr = await_listen_addr(&mut child.0).await;
    let session = initialize_with(mcp_addr, MCP_TOKEN).await;

    let env = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_server_env_write",
        json!({ "name": "base.env", "content": "PUBLIC=1\n" }),
    )
    .await;
    assert_eq!(env["isError"], false, "{env}");

    // Discovery is Server-owned and independent of the Agent's live state.
    let projects = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_server_project_list",
        json!({}),
    )
    .await;
    assert_eq!(projects["isError"], false, "{projects}");
    let projects = text_of(&projects);
    assert!(
        projects["projects"]
            .as_array()
            .expect("projects")
            .iter()
            .any(|project| project["project_id"] == PROJECT_ID),
        "{projects}"
    );

    let project = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_server_project_get",
        json!({ "project_id": PROJECT_ID }),
    )
    .await;
    assert_eq!(project["isError"], false, "{project}");
    assert_eq!(
        text_of(&project)["locations"][0]["kind"]["type"],
        "existing"
    );
    assert_eq!(
        text_of(&project)["locations"][0]["kind"]["path"],
        project_path
    );
    assert!(
        text_of(&project)["locations"][0]["location_id"]
            .as_str()
            .is_some_and(|id| id.starts_with("loc-")),
        "{project}"
    );

    // SC-02/SC-03: create through the Project with initial work context,
    // inheriting its ENV defaults, and confirm the persisted association and
    // the committed metadata through both MCP projections immediately.
    let name = unique_name("project");
    let request = json!({
        "scope": {"kind": "project", "project_id": PROJECT_ID},
        "attempt_id": uuid::Uuid::new_v4().to_string(),
        "agent_id": PROJECT_AGENT,
        "name": name,
        "target": { "kind": "existing", "working_dir": project_path },
        "metadata": {
            "title": "Fix #4760",
            "description": "Repair probe routing",
            "tags": ["bug", "probe"]
        }
    });
    let created = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_session_create",
        request.clone(),
    )
    .await;
    assert_eq!(created["isError"], false, "{created}");
    let created = text_of(&created);
    assert_eq!(created["project_id"], PROJECT_ID);
    assert_eq!(created["session_id"], format!("{PROJECT_AGENT}:{name}"));
    assert_eq!(
        created["metadata"]["revision"], 1,
        "the create reply carries the committed revision, not a request echo: {created}"
    );
    assert_eq!(created["metadata"]["title"], "Fix #4760");
    assert_eq!(
        created["metadata"]["description"], "Repair probe routing",
        "{created}"
    );
    assert_eq!(created["metadata"]["tags"], json!(["bug", "probe"]));
    let instance = created["instance_id"]
        .as_str()
        .unwrap_or_else(|| panic!("the create reports the durable instance: {created}"))
        .to_string();

    let replay = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_session_create",
        request.clone(),
    )
    .await;
    assert_eq!(replay["isError"], false, "{replay}");
    assert_eq!(text_of(&replay), created);

    let mut changed_intent = request;
    changed_intent["name"] = json!(unique_name("different-intent"));
    let conflict = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_session_create",
        changed_intent,
    )
    .await;
    assert_eq!(conflict["isError"], true, "{conflict}");
    assert_eq!(
        text_of(&conflict)["error"]["reason"],
        "PROJECT_CONTEXT_CONFLICT"
    );

    // Immediate Get observes the same incarnation-bound record; a second read
    // proves no follow-up mutation was needed or happened.
    for attempt in 0..2 {
        let got = call_tool(
            mcp_addr,
            MCP_TOKEN,
            &session,
            "nession_agent_get_session_metadata",
            json!({ "agent_id": PROJECT_AGENT, "name": name }),
        )
        .await;
        assert_eq!(got["isError"], false, "read {attempt}: {got}");
        let record = text_of(&got);
        assert_eq!(record["instance_id"], instance, "read {attempt}: {record}");
        assert_eq!(
            record["metadata"]["revision"], 1,
            "read {attempt}: {record}"
        );
        assert_eq!(record["metadata"]["title"], "Fix #4760", "{record}");
        assert_eq!(
            record["metadata"]["description"], "Repair probe routing",
            "{record}"
        );
        assert_eq!(record["metadata"]["tags"], json!(["bug", "probe"]));
    }

    // SC-03: a same-name create is refused by the Agent and never mutates the
    // live incarnation's committed context.
    let duplicate = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_session_create",
        json!({
            "scope": {"kind": "project", "project_id": PROJECT_ID},
            "attempt_id": uuid::Uuid::new_v4().to_string(),
            "agent_id": PROJECT_AGENT,
            "name": name,
            "target": { "kind": "existing", "working_dir": project_path },
            "metadata": {
                "title": "A different title",
                "tags": ["replacement"]
            }
        }),
    )
    .await;
    assert_eq!(duplicate["isError"], true, "{duplicate}");
    let unchanged = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_agent_get_session_metadata",
        json!({ "agent_id": PROJECT_AGENT, "name": name }),
    )
    .await;
    let unchanged = text_of(&unchanged);
    assert_eq!(
        unchanged["instance_id"], instance,
        "the live incarnation must not be replaced by a refused duplicate"
    );
    assert_eq!(
        unchanged["metadata"]["title"], "Fix #4760",
        "a refused duplicate must not overwrite the live record: {unchanged}"
    );
    assert_eq!(unchanged["metadata"]["revision"], 1, "{unchanged}");

    let scoped = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_server_project_session_list",
        json!({ "project_id": PROJECT_ID, "force": true }),
    )
    .await;
    assert_eq!(scoped["isError"], false, "{scoped}");
    let scoped = text_of(&scoped);
    assert!(
        scoped["sessions"]
            .as_array()
            .expect("project sessions")
            .iter()
            .any(|entry| entry["name"] == name && entry["agent_id"] == PROJECT_AGENT),
        "{scoped}"
    );

    let agent_sessions = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_agent_list_sessions",
        json!({ "agent_id": PROJECT_AGENT }),
    )
    .await;
    assert_eq!(agent_sessions["isError"], false, "{agent_sessions}");
    let agent_sessions = text_of(&agent_sessions);
    let project_entry = agent_sessions["sessions"]
        .as_array()
        .expect("agent sessions")
        .iter()
        .find(|entry| entry["name"] == name)
        .cloned()
        .expect("the Project Session is live on the Agent");
    assert_eq!(project_entry["project_id"], PROJECT_ID);
    assert_eq!(
        project_entry["instance_id"], instance,
        "the list reports the incarnation the create committed"
    );
    assert_eq!(
        project_entry["metadata"]["state"], "available",
        "the list summary resolves the committed metadata: {project_entry}"
    );
    assert_eq!(project_entry["metadata"]["summary"]["revision"], 1);
    assert_eq!(project_entry["metadata"]["summary"]["title"], "Fix #4760");
    let instance_before = project_entry["instance_id"].clone();

    // A fresh metadata store over the same tmux Session is the Agent-restart
    // readback: the committed record is durable, not an in-process cache.
    let restarted =
        SessionMetadataStore::with_root(Arc::clone(&tmux), metadata_root.path().join("sessions"));
    let durable = restarted
        .read_current(&name)
        .await
        .expect("restart readback");
    assert_eq!(durable.instance_id, instance);
    assert_eq!(durable.metadata.revision, 1);
    assert_eq!(durable.metadata.title.as_deref(), Some("Fix #4760"));
    assert_eq!(
        durable.metadata.description.as_deref(),
        Some("Repair probe routing")
    );
    assert_eq!(durable.metadata.tags, vec!["bug", "probe"]);

    // SC-02: an omitted metadata object preserves the pre-#4761 Project create.
    let plain_project = unique_name("project-plain");
    let plain_project_created = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_session_create",
        json!({
            "scope": {"kind": "project", "project_id": PROJECT_ID},
            "attempt_id": uuid::Uuid::new_v4().to_string(),
            "agent_id": PROJECT_AGENT,
            "name": plain_project,
            "target": { "kind": "existing", "working_dir": project_path }
        }),
    )
    .await;
    assert_eq!(
        plain_project_created["isError"], false,
        "{plain_project_created}"
    );
    let plain_project_created = text_of(&plain_project_created);
    assert_eq!(plain_project_created["project_id"], PROJECT_ID);
    assert!(
        plain_project_created.get("metadata").is_none(),
        "no metadata is fabricated for an omitted input: {plain_project_created}"
    );
    let plain_metadata = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_agent_get_session_metadata",
        json!({ "agent_id": PROJECT_AGENT, "name": plain_project }),
    )
    .await;
    assert_eq!(plain_metadata["isError"], false, "{plain_metadata}");
    assert_eq!(
        text_of(&plain_metadata)["metadata"]["revision"],
        0,
        "an omitted metadata object keeps the confirmed revision-0 record"
    );

    let correction = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_session_create",
        json!({
            "scope": {"kind":"standalone", "reason":"independent fixture"},
            "attempt_id": uuid::Uuid::new_v4().to_string(),
            "agent_id": PROJECT_AGENT,
            "name": unique_name("project-mismatch"),
            "target": {"kind":"existing","working_dir": project_path}
        }),
    )
    .await;
    assert_eq!(correction["isError"], true, "{correction}");
    let correction = text_of(&correction);
    assert_eq!(correction["error"]["reason"], "PROJECT_CONTEXT_REQUIRED");
    assert_eq!(
        correction["error"]["candidate_project_ids"],
        json!([PROJECT_ID])
    );

    // A distinct directory on this Agent permits explicitly independent work.
    let plain = unique_name("plain");
    let plain_created = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_session_create",
        json!({
            "scope": {"kind": "standalone", "reason": "isolated integration fixture"},
            "attempt_id": uuid::Uuid::new_v4().to_string(),
            "agent_id": PROJECT_AGENT, "name": plain,
            "target": {"kind":"existing", "working_dir":dir.path()} }),
    )
    .await;
    assert_eq!(plain_created["isError"], false, "{plain_created}");
    let agent_sessions = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_agent_list_sessions",
        json!({ "agent_id": PROJECT_AGENT }),
    )
    .await;
    let agent_sessions = text_of(&agent_sessions);
    let plain_entry = agent_sessions["sessions"]
        .as_array()
        .expect("agent sessions")
        .iter()
        .find(|entry| entry["name"] == plain)
        .cloned()
        .expect("the plain Session is live on the Agent");
    assert_eq!(
        plain_entry["project_id"],
        Value::Null,
        "a confirmed non-association must be explicit null"
    );

    // SC-04: Web reassociation moves both projections without touching the
    // Agent's Session runtime.
    let rebind = server_call(
        server_addr,
        "server.session.project.set",
        json!({
            "session_id": format!("{PROJECT_AGENT}:{plain}"),
            "project_id": PROJECT_ID
        }),
    )
    .await;
    assert_eq!(rebind["success"], true, "{rebind}");

    let scoped = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_server_project_session_list",
        json!({ "project_id": PROJECT_ID, "force": true }),
    )
    .await;
    let scoped = text_of(&scoped);
    let scoped_names: Vec<&str> = scoped["sessions"]
        .as_array()
        .expect("project sessions")
        .iter()
        .filter_map(|entry| entry["name"].as_str())
        .collect();
    assert!(scoped_names.contains(&plain.as_str()), "{scoped}");
    assert!(scoped_names.contains(&name.as_str()), "{scoped}");

    let unbind = server_call(
        server_addr,
        "server.session.project.set",
        json!({
            "session_id": format!("{PROJECT_AGENT}:{name}"),
            "project_id": null
        }),
    )
    .await;
    assert_eq!(unbind["success"], true, "{unbind}");

    let scoped = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_server_project_session_list",
        json!({ "project_id": PROJECT_ID, "force": true }),
    )
    .await;
    let scoped = text_of(&scoped);
    let scoped_names: Vec<&str> = scoped["sessions"]
        .as_array()
        .expect("project sessions")
        .iter()
        .filter_map(|entry| entry["name"].as_str())
        .collect();
    assert!(!scoped_names.contains(&name.as_str()), "{scoped}");
    assert!(scoped_names.contains(&plain.as_str()), "{scoped}");

    let agent_sessions = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_agent_list_sessions",
        json!({ "agent_id": PROJECT_AGENT }),
    )
    .await;
    let agent_sessions = text_of(&agent_sessions);
    let project_entry = agent_sessions["sessions"]
        .as_array()
        .expect("agent sessions")
        .iter()
        .find(|entry| entry["name"] == name)
        .cloned()
        .expect("the unbound Session is still live");
    assert_eq!(project_entry["project_id"], Value::Null);
    assert_eq!(
        project_entry["instance_id"], instance_before,
        "Web membership changes must not replace the Session incarnation"
    );
    let live = tmux.list_sessions().await.expect("tmux sessions");
    assert!(
        live.iter().any(|session| session.name == name),
        "Web membership changes must not touch the Agent Session runtime"
    );

    // SC-02: the Server remains the validator. An undeclared location, an
    // unknown Project and a Managed target without a Project image are
    // refusals, never unqualified successful creates.
    let undeclared = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_session_create",
        json!({
            "scope": {"kind": "project", "project_id": PROJECT_ID},
            "attempt_id": uuid::Uuid::new_v4().to_string(),
            "agent_id": PROJECT_AGENT,
            "name": unique_name("undeclared"),
            "target": { "kind": "existing", "working_dir": "/not/a/declared/location" }
        }),
    )
    .await;
    assert_eq!(undeclared["isError"], true, "{undeclared}");
    assert_eq!(
        text_of(&undeclared)["error"]["reason"],
        "PROJECT_CONTEXT_CONFLICT",
        "{undeclared}"
    );

    let unknown_project = "project-223e4567-e89b-42d3-a456-426614174000";
    let unknown = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_session_create",
        json!({
            "scope": {"kind": "project", "project_id": unknown_project},
            "attempt_id": uuid::Uuid::new_v4().to_string(),
            "agent_id": PROJECT_AGENT,
            "name": unique_name("unknown"),
            "target": { "kind": "existing", "working_dir": project_path }
        }),
    )
    .await;
    assert_eq!(unknown["isError"], true, "{unknown}");
    assert!(
        unknown["content"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .contains("not found"),
        "{unknown}"
    );

    let missing = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_server_project_get",
        json!({ "project_id": unknown_project }),
    )
    .await;
    assert_eq!(missing["isError"], true, "{missing}");

    let managed = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_session_create",
        json!({
            "scope": {"kind": "project", "project_id": PROJECT_ID},
            "attempt_id": uuid::Uuid::new_v4().to_string(),
            "agent_id": PROJECT_AGENT,
            "name": unique_name("managed"),
            "target": {
                "kind": "managed",
                "base_digest": format!("sha256:{}", "a".repeat(64))
            }
        }),
    )
    .await;
    assert_eq!(managed["isError"], true, "{managed}");
    assert!(
        managed["content"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .contains("does not pin an EROFS image"),
        "{managed}"
    );

    // Cleanup kills are guarded too (#4302): bind each one to the incarnation
    // the Agent currently reports for that name.
    let live = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_agent_list_sessions",
        json!({ "agent_id": PROJECT_AGENT }),
    )
    .await;
    let live = text_of(&live);
    for session_name in [&name, &plain, &plain_project] {
        let instance = live["sessions"]
            .as_array()
            .expect("agent sessions")
            .iter()
            .find(|entry| entry["name"] == session_name.as_str())
            .and_then(|entry| entry["instance_id"].as_str());
        if let Some(instance) = instance {
            let _ = call_tool(
                mcp_addr,
                MCP_TOKEN,
                &session,
                "nession_agent_kill_session",
                json!({
                    "agent_id": PROJECT_AGENT,
                    "name": session_name,
                    "expected_instance_id": instance
                }),
            )
            .await;
        }
    }
    let _ = agent_handle.shutdown().await;
    terminate_and_wait(&mut child.0).await;
    server_task.abort();
}

#[tokio::test]
async fn standalone_binds_a_session_with_revision_cas_and_no_value_leakage() {
    let (server_addr, server_task, _db) = start_server_with_mcp(false).await;
    let (mock_agent, broker) = register_and_answer(server_addr).await;

    let dir = tempfile::tempdir().expect("tempdir");
    let config_path = write_routed_config(dir.path(), server_addr);
    let mut child = spawn_standalone(&config_path).await;
    let mcp_addr = await_listen_addr(&mut child.0).await;
    let session = initialize_with(mcp_addr, MCP_TOKEN).await;

    // The profile's content is a known secret. The binding Tools must never
    // surface it: they report identity, revision and status only.
    let written = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_server_env_write",
        json!({
            "name": "binding-profile.env",
            "content": "BINDING_SECRET=top-secret-value\n"
        }),
    )
    .await;
    assert_eq!(written["isError"], false, "{written}");

    let name = unique_name("binding");
    let created = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_session_create",
        json!({
            "scope": {"kind": "standalone", "reason": "isolated integration fixture"},
            "attempt_id": uuid::Uuid::new_v4().to_string(),
            "agent_id": CLUSTER_AGENT,
            "name": name
        }),
    )
    .await;
    assert_eq!(created["isError"], false, "{created}");
    let session_id = format!("{CLUSTER_AGENT}:{name}");

    let initial = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_server_session_env_binding_get",
        json!({ "session_id": session_id }),
    )
    .await;
    assert_eq!(initial["isError"], false, "{initial}");
    let initial = text_of(&initial);
    assert_eq!(initial["binding"]["desired_revision"], 0);
    assert_eq!(
        initial["binding"]["desired_profiles"],
        json!([]),
        "a Session that never had a binding is empty, not guessed"
    );

    let applied = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_server_session_env_binding_set",
        json!({
            "session_id": session_id,
            "expected_revision": 0,
            "profiles": [{ "name": "binding-profile.env" }]
        }),
    )
    .await;
    assert_eq!(applied["isError"], false, "{applied}");
    let applied = text_of(&applied);
    assert_eq!(applied["binding"]["desired_revision"], 1);
    assert_eq!(
        applied["binding"]["desired_profiles"][0]["profile"]["name"],
        "binding-profile.env"
    );
    assert_eq!(applied["binding"]["desired_profiles"][0]["outdated"], false);
    assert_eq!(
        applied["binding"]["observed"]["status"], "pending_shell",
        "an Agent status is reported as-is, not collapsed into success"
    );

    let binding_dispatches = |commands: &[String]| {
        commands
            .iter()
            .filter(|command| command.as_str() == "agent.session.env.binding.set")
            .count()
    };
    let dispatches_before = binding_dispatches(&broker.commands());

    // A writer that read revision 0 loses the race. Nothing durable changes
    // and the Agent is not asked to materialize anything.
    let stale = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_server_session_env_binding_set",
        json!({
            "session_id": session_id,
            "expected_revision": 0,
            "profiles": []
        }),
    )
    .await;
    assert_eq!(stale["isError"], true, "{stale}");
    let stale = text_of(&stale);
    assert_eq!(stale["refusal"], "revision_conflict");
    assert!(
        stale["error"]
            .as_str()
            .is_some_and(|error| error.contains("revision_conflict")),
        "{stale}"
    );
    assert_eq!(
        binding_dispatches(&broker.commands()),
        dispatches_before,
        "a conflict must not dispatch an Agent mutation"
    );

    let refreshed = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_server_session_env_binding_get",
        json!({ "session_id": session_id }),
    )
    .await;
    let refreshed = text_of(&refreshed);
    assert_eq!(refreshed["binding"]["desired_revision"], 1);
    assert_eq!(
        refreshed["binding"]["desired_profiles"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        refreshed["binding"]["desired_profiles"][0]["outdated"],
        false
    );
    assert_eq!(
        refreshed["binding"]["observed"]["status"], "pending_shell",
        "the Agent's own status is reported, not guessed as in_sync"
    );
    assert_eq!(
        refreshed["binding"]["observed"]["managed_keys"],
        json!(["BINDING_SECRET"]),
        "managed key names are reported; values are not"
    );

    // A save changes the file, not the Session. The next read shows the
    // profile as outdated at the same materialized revision.
    let save = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_server_env_write",
        json!({
            "name": "binding-profile.env",
            "content": "BINDING_SECRET=replacement-value\n",
            "overwrite": true,
            "force": true
        }),
    )
    .await;
    assert_eq!(save["isError"], false, "{save}");
    let outdated = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_server_session_env_binding_get",
        json!({ "session_id": session_id }),
    )
    .await;
    let outdated = text_of(&outdated);
    assert_eq!(
        outdated["binding"]["desired_revision"], 1,
        "a save must not advance the Session binding"
    );
    assert_eq!(
        outdated["binding"]["desired_profiles"][0]["outdated"], true,
        "the edited profile is outdated until an explicit reapply"
    );

    let reapplied = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_server_session_env_binding_reapply",
        json!({ "session_id": session_id, "expected_revision": 1 }),
    )
    .await;
    assert_eq!(reapplied["isError"], false, "{reapplied}");
    let reapplied = text_of(&reapplied);
    assert_eq!(reapplied["binding"]["desired_revision"], 2);
    assert_eq!(
        reapplied["binding"]["desired_profiles"][0]["profile"]["name"], "binding-profile.env",
        "reapply must not change the selection"
    );
    assert_eq!(
        reapplied["binding"]["desired_profiles"][0]["outdated"], false,
        "reapply materializes the current content"
    );

    let cleared = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_server_session_env_binding_set",
        json!({
            "session_id": session_id,
            "expected_revision": 2,
            "profiles": []
        }),
    )
    .await;
    assert_eq!(cleared["isError"], false, "{cleared}");
    let cleared = text_of(&cleared);
    assert_eq!(cleared["binding"]["desired_revision"], 3);
    assert_eq!(cleared["binding"]["desired_profiles"], json!([]));

    // A reapply of a Session with no binding at revision 0 is a no-op, but a
    // version-aware caller that expected a later revision is told it lost.
    let missing = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_server_session_env_binding_reapply",
        json!({ "session_id": format!("{CLUSTER_AGENT}:absent"), "expected_revision": 5 }),
    )
    .await;
    assert_eq!(missing["isError"], true, "{missing}");
    assert_eq!(text_of(&missing)["refusal"], "revision_conflict");

    // A committed desired revision with a failed Agent materialization is
    // inspectable: the MCP result keeps the desired state, reports the failure,
    // and does not replay the mutation. The mock refuses binding replacements
    // for a Session whose name says "fail".
    let failing_name = unique_name("fail");
    let failing_created = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_session_create",
        json!({
            "scope": {"kind": "standalone", "reason": "isolated integration fixture"},
            "attempt_id": uuid::Uuid::new_v4().to_string(),
            "agent_id": CLUSTER_AGENT,
            "name": failing_name
        }),
    )
    .await;
    assert_eq!(failing_created["isError"], false, "{failing_created}");
    let failing_id = format!("{CLUSTER_AGENT}:{failing_name}");
    let failed = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_server_session_env_binding_set",
        json!({
            "session_id": failing_id,
            "expected_revision": 0,
            "profiles": [{ "name": "binding-profile.env" }]
        }),
    )
    .await;
    assert_eq!(failed["isError"], true, "{failed}");
    let failed = text_of(&failed);
    assert_eq!(
        failed["binding"]["desired_revision"], 1,
        "desired intent is committed even when the Agent fails"
    );
    assert!(
        failed["error"]
            .as_str()
            .is_some_and(|error| error.contains("tmux refused")),
        "{failed}"
    );
    let failed_dispatches = broker
        .commands()
        .iter()
        .filter(|command| command.as_str() == "agent.session.env.binding.set")
        .count();
    let observed_failure = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_server_session_env_binding_get",
        json!({ "session_id": failing_id }),
    )
    .await;
    let observed_failure = text_of(&observed_failure);
    assert_eq!(observed_failure["binding"]["desired_revision"], 1);
    assert_eq!(
        observed_failure["binding"]["observed"]["status"], "error",
        "the failed runtime state is reported truthfully"
    );
    assert_eq!(
        broker
            .commands()
            .iter()
            .filter(|command| command.as_str() == "agent.session.env.binding.set")
            .count(),
        failed_dispatches,
        "an ambiguous/failed call must not be replayed automatically"
    );

    // No result carried the profile's raw content. Managed key *names* are
    // allowed; the value is not.
    for result in [&applied, &refreshed, &outdated, &reapplied, &cleared] {
        let text = serde_json::to_string(result).expect("serialize");
        for secret in ["top-secret-value", "replacement-value"] {
            assert!(
                !text.contains(secret),
                "binding results must never carry ENV values: {text}"
            );
        }
    }

    terminate_and_wait(&mut child.0).await;
    mock_agent.abort();
    server_task.abort();
}

/// ENV file CRUD through the real Server: create-only, explicit overwrite,
/// in-use guards, Agent scoping, traversal refusal, metadata-only listing,
/// and a save that does not advance the Session binding.
#[tokio::test]
async fn standalone_manages_env_files_with_canonical_guards() {
    let (server_addr, server_task, _db) = start_server_with_mcp(false).await;
    let (mock_agent, broker) = register_and_answer(server_addr).await;

    let dir = tempfile::tempdir().expect("tempdir");
    let config_path = write_routed_config(dir.path(), server_addr);
    let mut child = spawn_standalone(&config_path).await;
    let mcp_addr = await_listen_addr(&mut child.0).await;

    // Authentication is the MCP endpoint's, and an ENV tool is no exception.
    let anonymous = send(
        mcp_addr,
        "POST",
        None,
        None,
        &json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": "nession_server_env_list", "arguments": {} }
        })
        .to_string(),
    )
    .await
    .expect("HTTP answer");
    assert_eq!(anonymous.status, 401);

    let session = initialize_with(mcp_addr, MCP_TOKEN).await;

    let created = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_server_env_write",
        json!({
            "name": "guarded.env",
            "content": "GUARDED_SECRET=shh-secret-value\n"
        }),
    )
    .await;
    assert_eq!(created["isError"], false, "{created}");

    // Create-only by default: the second write is refused, and says why.
    let refused = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_server_env_write",
        json!({
            "name": "guarded.env",
            "content": "GUARDED_SECRET=replacement\n"
        }),
    )
    .await;
    assert_eq!(refused["isError"], true, "{refused}");
    assert_eq!(text_of(&refused)["exists"], true);

    // Listing is metadata: the file appears, its content does not.
    let listed = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_server_env_list",
        json!({}),
    )
    .await;
    assert_eq!(listed["isError"], false, "{listed}");
    let listed_text = serde_json::to_string(&listed).expect("serialize");
    assert!(
        !listed_text.contains("shh-secret-value"),
        "listing must not return ENV values: {listed_text}"
    );
    assert!(
        text_of(&listed)["files"]
            .as_array()
            .expect("files")
            .iter()
            .any(|file| file["name"] == "guarded.env"),
        "the created file is missing from the metadata listing: {listed}"
    );

    // Reading is the explicit operation that returns raw content.
    let read = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_server_env_get",
        json!({ "name": "guarded.env" }),
    )
    .await;
    assert_eq!(read["isError"], false, "{read}");
    assert_eq!(
        text_of(&read)["content"],
        "GUARDED_SECRET=shh-secret-value\n"
    );

    let name = unique_name("env-guard");
    let created_session = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_session_create",
        json!({
            "scope": {"kind": "standalone", "reason": "isolated integration fixture"},
            "attempt_id": uuid::Uuid::new_v4().to_string(),
            "agent_id": CLUSTER_AGENT,
            "name": name
        }),
    )
    .await;
    assert_eq!(created_session["isError"], false, "{created_session}");
    let session_id = format!("{CLUSTER_AGENT}:{name}");

    let bound = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_server_session_env_binding_set",
        json!({
            "session_id": session_id,
            "expected_revision": 0,
            "profiles": [{ "name": "guarded.env" }]
        }),
    )
    .await;
    assert_eq!(bound["isError"], false, "{bound}");
    assert_eq!(text_of(&bound)["binding"]["desired_revision"], 1);

    // Bound to a live Session: an ordinary overwrite is refused.
    let in_use_write = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_server_env_write",
        json!({
            "name": "guarded.env",
            "content": "GUARDED_SECRET=replacement\n",
            "overwrite": true
        }),
    )
    .await;
    assert_eq!(in_use_write["isError"], true, "{in_use_write}");

    // The explicit force is the only bypass, and it still does not advance the
    // Session's materialized revision: a save is not a reapply.
    let forced_write = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_server_env_write",
        json!({
            "name": "guarded.env",
            "content": "GUARDED_SECRET=replacement\n",
            "overwrite": true,
            "force": true
        }),
    )
    .await;
    assert_eq!(forced_write["isError"], false, "{forced_write}");
    let after_save = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_server_session_env_binding_get",
        json!({ "session_id": session_id }),
    )
    .await;
    assert_eq!(
        text_of(&after_save)["binding"]["desired_revision"],
        1,
        "an ordinary save must not advance the Session binding"
    );

    // In-use deletion needs the same explicit force.
    let in_use_delete = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_server_env_delete",
        json!({ "name": "guarded.env" }),
    )
    .await;
    assert_eq!(in_use_delete["isError"], true, "{in_use_delete}");
    let deleted = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_server_env_delete",
        json!({ "name": "guarded.env", "force": true }),
    )
    .await;
    assert_eq!(deleted["isError"], false, "{deleted}");
    let gone = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_server_env_get",
        json!({ "name": "guarded.env" }),
    )
    .await;
    assert_eq!(gone["isError"], true, "{gone}");

    // A traversal-shaped name is refused by the Server's filename rules.
    let traversal = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_server_env_write",
        json!({ "name": "../escape.env", "content": "A=1\n" }),
    )
    .await;
    assert_eq!(traversal["isError"], true, "{traversal}");

    // Agent-scoped operations reach exactly the named Agent, through the
    // Server's canonical route.
    let agent_write = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_server_env_write",
        json!({
            "name": "node.env",
            "source": "agent",
            "agent_id": CLUSTER_AGENT,
            "content": "NODE=1\n"
        }),
    )
    .await;
    assert_eq!(agent_write["isError"], false, "{agent_write}");
    assert!(
        broker
            .commands()
            .iter()
            .any(|command| command == "agent.env.write"),
        "the Agent-scoped write never reached the named Agent: {:?}",
        broker.commands()
    );

    let unknown_agent = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_server_env_write",
        json!({
            "name": "node.env",
            "source": "agent",
            "agent_id": "not-registered",
            "content": "NODE=1\n"
        }),
    )
    .await;
    assert_eq!(unknown_agent["isError"], true, "{unknown_agent}");

    terminate_and_wait(&mut child.0).await;
    mock_agent.abort();
    server_task.abort();
}

#[tokio::test]
async fn standalone_direct_agent_mode_uses_the_real_agent_tmux() {
    let (server_addr, server_task, _db) = start_server_with_mcp(false).await;
    let runtime = tempfile::tempdir().expect("Agent runtime");
    let tmux = Arc::new(SessionManager::new());
    let store = Arc::new(SessionMetadataStore::with_root(
        Arc::clone(&tmux),
        runtime.path().join("sessions"),
    ));
    let (agent_addr, agent_handle) = start_agent_with(
        AGENT_TOKEN,
        false,
        AGENT_ID,
        Arc::clone(&tmux),
        Arc::clone(&store),
        runtime.path().to_string_lossy().into_owned(),
    )
    .await;
    let server_client = register_real_agent_with(server_addr, AGENT_ID, tmux, store).await;
    let dir = tempfile::tempdir().expect("tempdir");
    let config_path = write_direct_config(dir.path(), server_addr, agent_addr);
    let mut child = spawn_standalone(&config_path).await;
    let mcp_addr = await_listen_addr(&mut child.0).await;
    let session = initialize_with(mcp_addr, MCP_TOKEN).await;

    let name = unique_name("direct");
    let created = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_session_create",
        json!({
            "scope": {"kind": "standalone", "reason": "isolated integration fixture"},
            "attempt_id": uuid::Uuid::new_v4().to_string(),
            "agent_id": AGENT_ID,
            "name": name
        }),
    )
    .await;
    assert_eq!(created["isError"], false, "{created}");

    let listed = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_agent_list_sessions",
        json!({ "agent_id": AGENT_ID }),
    )
    .await;
    assert_eq!(listed["isError"], false, "{listed}");
    assert!(
        text_of(&listed)["sessions"]
            .as_array()
            .expect("sessions")
            .iter()
            .any(|entry| entry["name"] == name),
        "the direct Agent's real tmux Session is missing"
    );

    let wrong = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_agent_list_sessions",
        json!({ "agent_id": "not-this-agent" }),
    )
    .await;
    assert_eq!(wrong["isError"], true);

    // Project Tools are Server-owned even in explicit direct-Agent mode: the
    // configured Server answers them and the direct Agent route never does.
    let projects = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_server_project_list",
        json!({}),
    )
    .await;
    assert_eq!(projects["isError"], false, "{projects}");
    assert_eq!(text_of(&projects)["projects"], json!([]));

    // #4302: the direct-Agent route surfaces the owner's classified conflict
    // for a stale incarnation, and the current Session keeps running.
    let stale = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_agent_kill_session",
        json!({
            "agent_id": AGENT_ID,
            "name": name,
            "expected_instance_id": "00000000-0000-4000-8000-000000000000"
        }),
    )
    .await;
    assert_eq!(stale["isError"], true, "{stale}");
    assert_eq!(text_of(&stale)["error"]["kind"], "conflict", "{stale}");
    let listed = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_agent_list_sessions",
        json!({ "agent_id": AGENT_ID }),
    )
    .await;
    assert!(
        text_of(&listed)["sessions"]
            .as_array()
            .expect("sessions")
            .iter()
            .any(|entry| entry["name"] == name),
        "the refused kill must not terminate the current Session"
    );

    let instance = text_of(&created)["instance_id"]
        .as_str()
        .expect("the create reports its durable instance")
        .to_string();
    let killed = call_tool(
        mcp_addr,
        MCP_TOKEN,
        &session,
        "nession_agent_kill_session",
        json!({
            "agent_id": AGENT_ID,
            "name": name,
            "expected_instance_id": instance
        }),
    )
    .await;
    assert_eq!(killed["isError"], false, "{killed}");

    terminate_and_wait(&mut child.0).await;
    let _ = agent_handle.shutdown().await;
    drop(server_client);
    server_task.abort();
}

/// #4007 SC-02/03/04: the metadata Tools answer the same Agent-owned truth from
/// Server-embedded, Agent-embedded, Server-routed standalone and explicit
/// direct-Agent standalone hosts. The partial update keeps omitted fields, the
/// revision/incarnation preconditions refuse stale writers, and the list
/// summary distinguishes a confirmed-empty record from a failed lookup.
#[tokio::test]
async fn session_metadata_tools_share_owner_truth_across_hosts() {
    let (server_addr, server_task, _db) = start_server_with_mcp(true).await;
    // One production-shaped Agent: the P2P/embedded surface and the central
    // connection share one tmux server and one metadata store, so a record
    // written through any host is the same record the others read.
    let shared = Box::leak(Box::new(tempfile::tempdir().expect("shared dir")));
    let shared_tmux = Arc::new(SessionManager::new());
    let shared_store = Arc::new(SessionMetadataStore::with_root(
        Arc::clone(&shared_tmux),
        shared.path().join("sessions"),
    ));
    let (agent_addr, agent_handle) = start_agent_with(
        AGENT_TOKEN,
        true,
        AGENT_ID,
        Arc::clone(&shared_tmux),
        Arc::clone(&shared_store),
        shared.path().to_string_lossy().into_owned(),
    )
    .await;
    let server_client = register_real_agent_with(
        server_addr,
        AGENT_ID,
        Arc::clone(&shared_tmux),
        Arc::clone(&shared_store),
    )
    .await;
    let routed_dir = tempfile::tempdir().expect("routed dir");
    let mut routed = spawn_standalone(&write_routed_config(routed_dir.path(), server_addr)).await;
    let routed_addr = await_listen_addr(&mut routed.0).await;
    let direct_dir = tempfile::tempdir().expect("direct dir");
    let mut direct = spawn_standalone(&write_direct_config(
        direct_dir.path(),
        server_addr,
        agent_addr,
    ))
    .await;
    let direct_addr = await_listen_addr(&mut direct.0).await;

    let server_session = initialize_with(server_addr, SERVER_TOKEN).await;
    let agent_session = initialize_with(agent_addr, AGENT_TOKEN).await;
    let routed_session = initialize_with(routed_addr, MCP_TOKEN).await;
    let direct_session = initialize_with(direct_addr, MCP_TOKEN).await;

    // The Server only routes to an Agent after its registration arrives.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let listed = call_tool(
            server_addr,
            SERVER_TOKEN,
            &server_session,
            "nession_server_list_agents",
            json!({}),
        )
        .await;
        let text = text_of(&listed);
        let online = text["agents"].as_array().is_some_and(|agents| {
            agents
                .iter()
                .any(|agent| agent["agent_id"] == AGENT_ID && agent["status"] == "online")
        });
        if online {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "Agent never registered with the Server: {text}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }

    let name = unique_name("metadata-hosts");
    let legacy_name = unique_name("metadata-empty");
    for created_name in [&name, &legacy_name] {
        let created = call_tool(
            server_addr,
            SERVER_TOKEN,
            &server_session,
            "nession_session_create",
            json!({
                "scope": {"kind": "standalone", "reason": "isolated integration fixture"},
                "attempt_id": uuid::Uuid::new_v4().to_string(),
                "agent_id": AGENT_ID,
                "name": created_name
            }),
        )
        .await;
        assert_eq!(created["isError"], false, "server: {created}");
    }

    // Four routes, one revision-0 answer and one authoritative identity.
    let mut identity: Option<String> = None;
    for (addr, token, session, label) in [
        (server_addr, SERVER_TOKEN, &server_session, "server"),
        (agent_addr, AGENT_TOKEN, &agent_session, "agent"),
        (routed_addr, MCP_TOKEN, &routed_session, "routed"),
        (direct_addr, MCP_TOKEN, &direct_session, "direct"),
    ] {
        let got = call_tool(
            addr,
            token,
            session,
            "nession_agent_get_session_metadata",
            json!({ "agent_id": AGENT_ID, "name": name }),
        )
        .await;
        assert_eq!(got["isError"], false, "{label}: {got}");
        let text = text_of(&got);
        assert_eq!(text["session_id"], format!("{AGENT_ID}:{name}"));
        assert_eq!(text["metadata"]["revision"], 0);
        let id = text["instance_id"]
            .as_str()
            .unwrap_or_else(|| panic!("{label}: no instance identity in {text}"))
            .to_string();
        match &identity {
            None => identity = Some(id),
            Some(existing) => assert_eq!(existing, &id, "{label} reported another identity"),
        }
    }
    let identity = identity.expect("one authoritative instance identity");

    // A description-only patch through the Server route leaves title/tags
    // omitted (preserved) and commits at the owner.
    let patched = call_tool(
        server_addr,
        SERVER_TOKEN,
        &server_session,
        "nession_agent_update_session_metadata",
        json!({
            "agent_id": AGENT_ID,
            "name": name,
            "expected_instance_id": identity,
            "expected_revision": 0,
            "patch": { "description": "Goal: ChatGPT OAuth support." }
        }),
    )
    .await;
    assert_eq!(patched["isError"], false, "{patched}");
    assert_eq!(text_of(&patched)["metadata"]["revision"], 1);

    // Title and tags replace at revision 1 through the direct-Agent host; the
    // description survives the partial merge.
    let patched = call_tool(
        direct_addr,
        MCP_TOKEN,
        &direct_session,
        "nession_agent_update_session_metadata",
        json!({
            "agent_id": AGENT_ID,
            "name": name,
            "expected_instance_id": identity,
            "expected_revision": 1,
            "patch": { "title": "OAuth work", "tags": ["oauth", "mcp"] }
        }),
    )
    .await;
    assert_eq!(patched["isError"], false, "{patched}");
    let committed = text_of(&patched);
    assert_eq!(committed["metadata"]["revision"], 2);
    assert_eq!(
        committed["metadata"]["description"],
        "Goal: ChatGPT OAuth support."
    );
    assert_eq!(committed["metadata"]["title"], "OAuth work");
    assert_eq!(committed["metadata"]["tags"], json!(["oauth", "mcp"]));

    // A stale revision and a stale incarnation both refuse without writing.
    let stale_revision = call_tool(
        routed_addr,
        MCP_TOKEN,
        &routed_session,
        "nession_agent_update_session_metadata",
        json!({
            "agent_id": AGENT_ID,
            "name": name,
            "expected_instance_id": identity,
            "expected_revision": 1,
            "patch": { "title": "stale revision" }
        }),
    )
    .await;
    assert_eq!(stale_revision["isError"], true, "{stale_revision}");
    assert_eq!(text_of(&stale_revision)["error"]["kind"], "conflict");

    let stale_instance = call_tool(
        server_addr,
        SERVER_TOKEN,
        &server_session,
        "nession_agent_update_session_metadata",
        json!({
            "agent_id": AGENT_ID,
            "name": name,
            "expected_instance_id": "00000000-0000-4000-8000-000000000000",
            "expected_revision": 2,
            "patch": { "title": "stale instance" }
        }),
    )
    .await;
    assert_eq!(stale_instance["isError"], true, "{stale_instance}");
    assert_eq!(text_of(&stale_instance)["error"]["kind"], "conflict");

    // Re-reading the full record through every host proves neither refusal
    // wrote anything and that the committed partial update is one owner record.
    for (addr, token, session, label) in [
        (server_addr, SERVER_TOKEN, &server_session, "server"),
        (agent_addr, AGENT_TOKEN, &agent_session, "agent"),
        (routed_addr, MCP_TOKEN, &routed_session, "routed"),
        (direct_addr, MCP_TOKEN, &direct_session, "direct"),
    ] {
        let reread = call_tool(
            addr,
            token,
            session,
            "nession_agent_get_session_metadata",
            json!({ "agent_id": AGENT_ID, "name": name }),
        )
        .await;
        assert_eq!(reread["isError"], false, "{label}: {reread}");
        let record = text_of(&reread);
        assert_eq!(record["metadata"]["revision"], 2, "{label}");
        assert_eq!(record["metadata"]["title"], "OAuth work", "{label}");
        assert_eq!(
            record["metadata"]["description"], "Goal: ChatGPT OAuth support.",
            "{label}"
        );
        assert_eq!(
            record["metadata"]["tags"],
            json!(["oauth", "mcp"]),
            "{label}"
        );
        assert_eq!(record["instance_id"], identity, "{label}");
    }

    // Every host's list carries the same bounded summary; the Session with no
    // saved metadata is a confirmed revision 0, not a failed lookup. The full
    // description never rides the list.
    for (addr, token, session, label) in [
        (server_addr, SERVER_TOKEN, &server_session, "server"),
        (agent_addr, AGENT_TOKEN, &agent_session, "agent"),
        (routed_addr, MCP_TOKEN, &routed_session, "routed"),
        (direct_addr, MCP_TOKEN, &direct_session, "direct"),
    ] {
        let listed = call_tool(
            addr,
            token,
            session,
            "nession_agent_list_sessions",
            json!({ "agent_id": AGENT_ID }),
        )
        .await;
        assert_eq!(listed["isError"], false, "{label}: {listed}");
        let text = text_of(&listed);
        let sessions = text["sessions"].as_array().expect("sessions");
        let saved = sessions
            .iter()
            .find(|entry| entry["name"] == name)
            .unwrap_or_else(|| panic!("{label}: saved Session missing from {text}"));
        assert_eq!(saved["metadata"]["state"], "available", "{label}");
        assert_eq!(saved["metadata"]["summary"]["revision"], 2, "{label}");
        assert_eq!(
            saved["metadata"]["summary"]["title"], "OAuth work",
            "{label}"
        );
        assert_eq!(
            saved["metadata"]["summary"]["tags"],
            json!(["oauth", "mcp"]),
            "{label}"
        );
        assert!(
            saved["metadata"]["summary"].get("description").is_none(),
            "{label}: description must stay behind Get"
        );

        let empty = sessions
            .iter()
            .find(|entry| entry["name"] == legacy_name)
            .unwrap_or_else(|| panic!("{label}: empty Session missing from {text}"));
        assert_eq!(empty["metadata"]["state"], "available", "{label}");
        assert_eq!(empty["metadata"]["summary"]["revision"], 0, "{label}");
        assert!(
            empty["metadata"]["summary"].get("title").is_none(),
            "{label}: a confirmed empty record has no title"
        );
    }

    // A missing Session is not an empty successful read.
    let missing = call_tool(
        server_addr,
        SERVER_TOKEN,
        &server_session,
        "nession_agent_get_session_metadata",
        json!({ "agent_id": AGENT_ID, "name": "no-such-session" }),
    )
    .await;
    assert_eq!(missing["isError"], true, "{missing}");
    assert_eq!(text_of(&missing)["error"]["kind"], "not_found");

    // #4302 SC-02: every hosting route surfaces the same classified conflict
    // for a stale-incarnation kill, and none terminates the current Session.
    for (addr, token, session, label) in [
        (server_addr, SERVER_TOKEN, &server_session, "server"),
        (agent_addr, AGENT_TOKEN, &agent_session, "agent"),
        (routed_addr, MCP_TOKEN, &routed_session, "routed"),
        (direct_addr, MCP_TOKEN, &direct_session, "direct"),
    ] {
        let stale = call_tool(
            addr,
            token,
            session,
            "nession_agent_kill_session",
            json!({
                "agent_id": AGENT_ID,
                "name": name,
                "expected_instance_id": "00000000-0000-4000-8000-000000000000"
            }),
        )
        .await;
        assert_eq!(stale["isError"], true, "{label}: {stale}");
        assert_eq!(
            text_of(&stale)["error"]["kind"],
            "conflict",
            "{label}: {stale}"
        );
    }
    let still = shared_tmux.list_sessions().await.expect("real Agent list");
    assert!(
        still.iter().any(|session| session.name == name),
        "a refused stale kill must not terminate the current Session"
    );

    for kill_name in [&name, &legacy_name] {
        // #4302: read the current incarnation, then bind the kill to it.
        let read = call_tool(
            server_addr,
            SERVER_TOKEN,
            &server_session,
            "nession_agent_get_session_metadata",
            json!({ "agent_id": AGENT_ID, "name": kill_name }),
        )
        .await;
        assert_eq!(read["isError"], false, "{read}");
        let instance = text_of(&read)["instance_id"]
            .as_str()
            .expect("the read reports the durable instance")
            .to_string();
        let killed = call_tool(
            server_addr,
            SERVER_TOKEN,
            &server_session,
            "nession_agent_kill_session",
            json!({
                "agent_id": AGENT_ID,
                "name": kill_name,
                "expected_instance_id": instance
            }),
        )
        .await;
        assert_eq!(killed["isError"], false, "{killed}");
    }
    terminate_and_wait(&mut routed.0).await;
    terminate_and_wait(&mut direct.0).await;
    let _ = server_client.shutdown().await;
    let _ = agent_handle.shutdown().await;
    server_task.abort();
}

/// Captures formatted tracing output so a test can prove terminal content was
/// not written to diagnostics.
#[derive(Clone, Default)]
struct CapturedLogs(Arc<Mutex<Vec<u8>>>);

impl CapturedLogs {
    fn lossy(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().expect("captured logs")).into_owned()
    }
}

impl std::io::Write for CapturedLogs {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        const CAP: usize = 8 * 1024 * 1024;
        let mut logs = self.0.lock().expect("captured logs");
        if logs.len() < CAP {
            logs.extend_from_slice(bytes);
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for CapturedLogs {
    type Writer = CapturedLogs;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

async fn send_input(
    addr: SocketAddr,
    token: &str,
    session: &str,
    name: &str,
    instance: &str,
    text: &str,
) -> Value {
    call_tool(
        addr,
        token,
        session,
        "nession_agent_session_input",
        json!({
            "agent_id": AGENT_ID,
            "name": name,
            "expected_instance_id": instance,
            "actions": [
                { "type": "text", "text": text },
                { "type": "key", "key": "enter" }
            ]
        }),
    )
    .await
}

async fn wait_for_marker(
    addr: SocketAddr,
    token: &str,
    session: &str,
    name: &str,
    instance: &str,
    marker: &str,
) -> Value {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let capture = call_tool(
            addr,
            token,
            session,
            "nession_agent_session_capture",
            json!({
                "agent_id": AGENT_ID,
                "name": name,
                "expected_instance_id": instance,
                "mode": "text"
            }),
        )
        .await;
        assert_eq!(capture["isError"], false, "{capture}");
        let screen = capture["structuredContent"]["text"]["screen"]
            .as_str()
            .unwrap_or_default();
        if screen.contains(marker) {
            return capture;
        }
        assert!(
            Instant::now() < deadline,
            "input marker never appeared: {capture}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn native_image(result: &Value) -> (&str, Vec<u8>) {
    let image = result["content"]
        .as_array()
        .expect("content blocks")
        .iter()
        .find(|block| block["type"] == "image")
        .unwrap_or_else(|| panic!("no native image block: {result}"));
    let mime = image["mimeType"].as_str().expect("image mime");
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(image["data"].as_str().expect("image data"))
        .expect("base64 image");
    (mime, bytes)
}

/// #4860 SC-06: the same Agent-owned capture/input contract is served by the
/// Server-embedded, Agent-embedded, Server-routed and explicit direct-Agent
/// hosts on the named Agent. Every route returns the same structured metadata
/// and a native PNG block, input receipts report the write evidence, a target
/// that does not implement the typed reply is a truthful `unavailable`, an
/// unchanged Tool keeps working, unauthorized/invalid/oversized calls are
/// refused, and no screen or input content reaches captured diagnostics.
#[tokio::test]
async fn session_capture_and_input_are_native_across_hosts() {
    let logs = CapturedLogs::default();
    // Mirror the shipped process filter: the most permissive level, with the
    // MCP SDK capped at INFO by `nession_common::logging` and the standalone
    // binary because its DEBUG/TRACE events carry full Tool payloads (#4860).
    let filter = tracing_subscriber::EnvFilter::new("trace");
    let filter = filter.add_directive("rmcp=info".parse().expect("valid rmcp cap"));
    let subscriber = tracing_subscriber::fmt()
        .with_writer(logs.clone())
        .with_env_filter(filter)
        .finish();
    assert!(
        tracing::subscriber::set_global_default(subscriber).is_ok(),
        "this test needs the process-wide tracing capture"
    );

    let (server_addr, server_task, _db) = start_server_with_mcp(true).await;
    let shared = Box::leak(Box::new(tempfile::tempdir().expect("shared dir")));
    let shared_tmux = Arc::new(SessionManager::new());
    let shared_store = Arc::new(SessionMetadataStore::with_root(
        Arc::clone(&shared_tmux),
        shared.path().join("sessions"),
    ));
    let (agent_addr, agent_handle) = start_agent_with(
        AGENT_TOKEN,
        true,
        AGENT_ID,
        Arc::clone(&shared_tmux),
        Arc::clone(&shared_store),
        shared.path().to_string_lossy().into_owned(),
    )
    .await;
    let server_client = register_real_agent_with(
        server_addr,
        AGENT_ID,
        Arc::clone(&shared_tmux),
        Arc::clone(&shared_store),
    )
    .await;
    let routed_dir = tempfile::tempdir().expect("routed dir");
    let mut routed = spawn_standalone(&write_routed_config(routed_dir.path(), server_addr)).await;
    let routed_addr = await_listen_addr(&mut routed.0).await;
    let direct_dir = tempfile::tempdir().expect("direct dir");
    let mut direct = spawn_standalone(&write_direct_config(
        direct_dir.path(),
        server_addr,
        agent_addr,
    ))
    .await;
    let direct_addr = await_listen_addr(&mut direct.0).await;

    let server_session = initialize_with(server_addr, SERVER_TOKEN).await;
    let agent_session = initialize_with(agent_addr, AGENT_TOKEN).await;
    let routed_session = initialize_with(routed_addr, MCP_TOKEN).await;
    let direct_session = initialize_with(direct_addr, MCP_TOKEN).await;

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let listed = call_tool(
            server_addr,
            SERVER_TOKEN,
            &server_session,
            "nession_server_list_agents",
            json!({}),
        )
        .await;
        let online = text_of(&listed)["agents"].as_array().is_some_and(|agents| {
            agents
                .iter()
                .any(|agent| agent["agent_id"] == AGENT_ID && agent["status"] == "online")
        });
        if online {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "Agent never registered with the Server: {listed}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let name = unique_name("capture-hosts");
    let marker = format!("session-4860-{}", uuid::Uuid::new_v4());
    let created = call_tool(
        server_addr,
        SERVER_TOKEN,
        &server_session,
        "nession_session_create",
        json!({
            "scope": {"kind": "standalone", "reason": "isolated integration fixture"},
            "attempt_id": uuid::Uuid::new_v4().to_string(),
            "agent_id": AGENT_ID,
            "name": name
        }),
    )
    .await;
    assert_eq!(created["isError"], false, "{created}");
    let identity = text_of(&created)["instance_id"]
        .as_str()
        .expect("create reports the durable instance")
        .to_string();

    let hosts = [
        (server_addr, SERVER_TOKEN, &server_session, "server"),
        (agent_addr, AGENT_TOKEN, &agent_session, "agent"),
        (routed_addr, MCP_TOKEN, &routed_session, "routed"),
        (direct_addr, MCP_TOKEN, &direct_session, "direct"),
    ];
    for (addr, token, session, label) in hosts {
        let command = format!("echo {marker}-{label}");
        let input = send_input(addr, token, session, &name, &identity, &command).await;
        assert_eq!(input["isError"], false, "{label}: {input}");
        let receipt = &input["structuredContent"];
        assert_eq!(receipt["delivery"], "applied", "{label}: {input}");
        assert_eq!(receipt["applied_actions"], 2, "{label}: {input}");
        assert!(
            receipt["operation_id"]
                .as_str()
                .is_some_and(|id| !id.is_empty()),
            "{label}: {input}"
        );

        let text_capture = wait_for_marker(
            addr,
            token,
            session,
            &name,
            &identity,
            &format!("{marker}-{label}"),
        )
        .await;
        let structured = &text_capture["structuredContent"];
        assert_eq!(structured["mode"], "text", "{label}: {text_capture}");
        assert!(
            structured.get("image").is_none(),
            "{label}: text mode must not carry an image descriptor"
        );
        assert!(
            text_capture["content"][1]["text"]
                .as_str()
                .is_some_and(|text| text.contains(&format!("{marker}-{label}"))),
            "{label}: the readable text block must carry the screen"
        );

        let before = shared_tmux
            .list_sessions()
            .await
            .unwrap()
            .into_iter()
            .find(|entry| entry.name == name)
            .unwrap();
        let image_capture = call_tool(
            addr,
            token,
            session,
            "nession_agent_session_capture",
            json!({
                "agent_id": AGENT_ID,
                "name": name,
                "expected_instance_id": identity,
                "mode": "image"
            }),
        )
        .await;
        assert_eq!(image_capture["isError"], false, "{label}: {image_capture}");
        let structured = &image_capture["structuredContent"];
        assert!(structured.get("text").is_none(), "{label}: image-only");
        let descriptor = &structured["image"];
        assert_eq!(descriptor["mime_type"], "image/png", "{label}");
        assert!(
            descriptor.get("png_b64").is_none(),
            "{label}: base64 must not enter structuredContent"
        );
        let (mime, bytes) = native_image(&image_capture);
        assert_eq!(mime, "image/png", "{label}");
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n", "{label}");
        assert_eq!(
            descriptor["byte_length"].as_u64(),
            Some(u64::try_from(bytes.len()).expect("image length")),
            "{label}"
        );
        assert_eq!(
            descriptor["width_px"].as_u64(),
            structured["cols"].as_u64().map(|cols| cols * 8),
            "{label}"
        );
        assert_eq!(
            descriptor["height_px"].as_u64(),
            structured["rows"].as_u64().map(|rows| rows * 16),
            "{label}"
        );

        let both = call_tool(
            addr,
            token,
            session,
            "nession_agent_session_capture",
            json!({
                "agent_id": AGENT_ID,
                "name": name,
                "expected_instance_id": identity,
                "mode": "both",
                "history_lines": 5
            }),
        )
        .await;
        assert_eq!(both["isError"], false, "{label}: {both}");
        let structured = &both["structuredContent"];
        assert!(
            structured["text"]["screen"]
                .as_str()
                .is_some_and(|screen| screen.contains(&format!("{marker}-{label}"))),
            "{label}: {both}"
        );
        assert_eq!(structured["image"]["mime_type"], "image/png", "{label}");
        let (_, bytes) = native_image(&both);
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n", "{label}");
        let after = shared_tmux
            .list_sessions()
            .await
            .unwrap()
            .into_iter()
            .find(|entry| entry.name == name)
            .unwrap();
        assert_eq!(
            (
                before.attached_clients,
                before.window_count,
                before.width,
                before.height,
                before.instance_id
            ),
            (
                after.attached_clients,
                after.window_count,
                after.width,
                after.height,
                after.instance_id
            ),
            "{label}: capture changed Session state"
        );
    }

    // A stale incarnation is the same classified conflict on every route.
    for (addr, token, session, label) in [
        (server_addr, SERVER_TOKEN, &server_session, "server"),
        (agent_addr, AGENT_TOKEN, &agent_session, "agent"),
        (routed_addr, MCP_TOKEN, &routed_session, "routed"),
        (direct_addr, MCP_TOKEN, &direct_session, "direct"),
    ] {
        let stale = call_tool(
            addr,
            token,
            session,
            "nession_agent_session_capture",
            json!({
                "agent_id": AGENT_ID,
                "name": name,
                "expected_instance_id": "00000000-0000-4000-8000-000000000000"
            }),
        )
        .await;
        assert_eq!(stale["isError"], true, "{label}: {stale}");
        assert_eq!(
            text_of(&stale)["error"]["kind"],
            "conflict",
            "{label}: {stale}"
        );
    }

    // Invalid limits are refused before any target is asked.
    let image_history = call_tool(
        server_addr,
        SERVER_TOKEN,
        &server_session,
        "nession_agent_session_capture",
        json!({
            "agent_id": AGENT_ID,
            "name": name,
            "expected_instance_id": identity,
            "mode": "image",
            "history_lines": 5
        }),
    )
    .await;
    assert_eq!(image_history["isError"], true, "{image_history}");
    assert_eq!(text_of(&image_history)["error"]["kind"], "invalid_argument");

    let oversized_actions: Vec<Value> = (0..65)
        .map(|_| json!({ "type": "text", "text": "x" }))
        .collect();
    let oversized = call_tool(
        server_addr,
        SERVER_TOKEN,
        &server_session,
        "nession_agent_session_input",
        json!({
            "agent_id": AGENT_ID,
            "name": name,
            "expected_instance_id": identity,
            "actions": oversized_actions
        }),
    )
    .await;
    assert_eq!(oversized["isError"], true, "{oversized}");
    assert_eq!(text_of(&oversized)["error"]["kind"], "invalid_argument");

    // A target that does not implement the typed reply is an explicit
    // `unavailable`, never a fabricated snapshot or a fallback to another
    // Agent. An unchanged Tool on the same host keeps working.
    let (mock_task, _mock_log) = register_and_answer(server_addr).await;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let listed = call_tool(
            server_addr,
            SERVER_TOKEN,
            &server_session,
            "nession_server_list_agents",
            json!({}),
        )
        .await;
        let online = text_of(&listed)["agents"].as_array().is_some_and(|agents| {
            agents
                .iter()
                .any(|agent| agent["agent_id"] == CLUSTER_AGENT && agent["status"] == "online")
        });
        if online {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "mock Agent never registered: {listed}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let unsupported = call_tool(
        routed_addr,
        MCP_TOKEN,
        &routed_session,
        "nession_agent_session_capture",
        json!({
            "agent_id": CLUSTER_AGENT,
            "name": "work",
            "expected_instance_id": "00000000-0000-4000-8000-000000000000"
        }),
    )
    .await;
    assert_eq!(unsupported["isError"], true, "{unsupported}");
    let error = text_of(&unsupported);
    assert_eq!(error["error"]["kind"], "unavailable", "{unsupported}");
    assert!(
        error["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("typed capture")),
        "{unsupported}"
    );
    assert!(
        unsupported.get("structuredContent").is_none(),
        "an unsupported target must not produce structured success"
    );

    let unchanged = call_tool(
        routed_addr,
        MCP_TOKEN,
        &routed_session,
        "nession_agent_list_sessions",
        json!({ "agent_id": AGENT_ID }),
    )
    .await;
    assert_eq!(unchanged["isError"], false, "{unchanged}");
    assert!(
        text_of(&unchanged)["sessions"]
            .as_array()
            .is_some_and(|sessions| sessions.iter().any(|entry| entry["name"] == name)),
        "{unchanged}"
    );

    // Inbound authentication is endpoint-owned and refuses before any Tool ran.
    let unauthorized_body = json!({
        "jsonrpc": "2.0",
        "id": 9,
        "method": "tools/call",
        "params": {
            "name": "nession_agent_session_capture",
            "arguments": {
                "agent_id": AGENT_ID,
                "name": name,
                "expected_instance_id": identity
            }
        }
    })
    .to_string();
    let unauthorized = send(
        agent_addr,
        "POST",
        Some("wrong-agent-token"),
        None,
        &unauthorized_body,
    )
    .await
    .expect("unauthorized response");
    assert_eq!(unauthorized.status, 401, "{}", unauthorized.body);
    assert!(unauthorized.body.is_empty());

    // The captured screen and the typed input text never reach diagnostics.
    let captured = logs.lossy();
    assert!(
        !captured.contains(&marker),
        "terminal content reached diagnostics: {captured}"
    );

    mock_task.abort();
    terminate_and_wait(&mut routed.0).await;
    terminate_and_wait(&mut direct.0).await;
    let _ = server_client.shutdown().await;
    let _ = agent_handle.shutdown().await;
    server_task.abort();
}

/// #4081 SC-02/SC-04: one valid Create input carrying initial work context
/// through Server-embedded, Agent-embedded, Server-routed standalone and
/// explicit direct-Agent standalone hosts results in the same normalized
/// record on the one targeted Agent; Get and the list summary see it
/// immediately, without a separate update call. An unavailable/unauthorized
/// target is refused and never falls back to the MCP host's Agent.
#[tokio::test]
async fn session_metadata_creation_is_equivalent_across_hosts() {
    let (server_addr, server_task, _db) = start_server_with_mcp(true).await;
    let shared = Box::leak(Box::new(tempfile::tempdir().expect("shared dir")));
    let shared_tmux = Arc::new(SessionManager::new());
    let shared_store = Arc::new(SessionMetadataStore::with_root(
        Arc::clone(&shared_tmux),
        shared.path().join("sessions"),
    ));
    let (agent_addr, agent_handle) = start_agent_with(
        AGENT_TOKEN,
        true,
        AGENT_ID,
        Arc::clone(&shared_tmux),
        Arc::clone(&shared_store),
        shared.path().to_string_lossy().into_owned(),
    )
    .await;
    let server_client = register_real_agent_with(
        server_addr,
        AGENT_ID,
        Arc::clone(&shared_tmux),
        Arc::clone(&shared_store),
    )
    .await;
    let routed_dir = tempfile::tempdir().expect("routed dir");
    let mut routed = spawn_standalone(&write_routed_config(routed_dir.path(), server_addr)).await;
    let routed_addr = await_listen_addr(&mut routed.0).await;
    let direct_dir = tempfile::tempdir().expect("direct dir");
    let mut direct = spawn_standalone(&write_direct_config(
        direct_dir.path(),
        server_addr,
        agent_addr,
    ))
    .await;
    let direct_addr = await_listen_addr(&mut direct.0).await;

    let server_session = initialize_with(server_addr, SERVER_TOKEN).await;
    let agent_session = initialize_with(agent_addr, AGENT_TOKEN).await;
    let routed_session = initialize_with(routed_addr, MCP_TOKEN).await;
    let direct_session = initialize_with(direct_addr, MCP_TOKEN).await;

    // The Server only routes to an Agent after its registration arrives.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let listed = call_tool(
            server_addr,
            SERVER_TOKEN,
            &server_session,
            "nession_server_list_agents",
            json!({}),
        )
        .await;
        let text = text_of(&listed);
        let online = text["agents"].as_array().is_some_and(|agents| {
            agents
                .iter()
                .any(|agent| agent["agent_id"] == AGENT_ID && agent["status"] == "online")
        });
        if online {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "Agent never registered with the Server: {text}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }

    let initial = json!({
        "title": "OAuth implementation",
        "description": "Goal: implement and validate the OAuth flow.",
        "tags": ["backend", "oauth"]
    });
    // One create through each hosting mode, with the same valid input.
    let mut created_names = Vec::new();
    for (addr, token, session, label) in [
        (server_addr, SERVER_TOKEN, &server_session, "server"),
        (agent_addr, AGENT_TOKEN, &agent_session, "agent"),
        (routed_addr, MCP_TOKEN, &routed_session, "routed"),
        (direct_addr, MCP_TOKEN, &direct_session, "direct"),
    ] {
        let name = unique_name(&format!("metadata-create-{label}"));
        let created = call_tool(
            addr,
            token,
            session,
            "nession_session_create",
            json!({
                "scope": {"kind": "standalone", "reason": "isolated integration fixture"},
                "attempt_id": uuid::Uuid::new_v4().to_string(),
                "agent_id": AGENT_ID,
                "name": name,
                "metadata": initial
            }),
        )
        .await;
        if label == "agent" {
            assert_eq!(
                created["isError"], true,
                "Agent-only MCP has no Server authority: {created}"
            );
            let refusal = text_of(&created);
            assert_eq!(refusal["error"]["kind"], "unavailable", "{refusal}");
            assert!(
                refusal["error"]["message"]
                    .as_str()
                    .is_some_and(|message| message.contains("Nession Server")),
                "{refusal}"
            );
            assert!(!shared_tmux
                .list_sessions()
                .await
                .expect("Agent inventory")
                .iter()
                .any(|session| session.name == name));
            continue;
        }
        assert_eq!(created["isError"], false, "{label}: {created}");
        let created = text_of(&created);
        assert_eq!(created["name"], name, "{label}");
        assert_eq!(created["metadata"]["revision"], 1, "{label}: {created}");
        assert_eq!(
            created["metadata"]["title"], "OAuth implementation",
            "{label}: {created}"
        );
        let instance = created["instance_id"]
            .as_str()
            .unwrap_or_else(|| panic!("{label}: no instance identity: {created}"))
            .to_string();
        created_names.push((name, instance));
    }

    // Every host sees the committed record and its identity immediately.
    for (addr, token, session, label) in [
        (server_addr, SERVER_TOKEN, &server_session, "server"),
        (agent_addr, AGENT_TOKEN, &agent_session, "agent"),
        (routed_addr, MCP_TOKEN, &routed_session, "routed"),
        (direct_addr, MCP_TOKEN, &direct_session, "direct"),
    ] {
        let listed = call_tool(
            addr,
            token,
            session,
            "nession_agent_list_sessions",
            json!({ "agent_id": AGENT_ID }),
        )
        .await;
        assert_eq!(listed["isError"], false, "{label}: {listed}");
        let text = text_of(&listed);
        let sessions = text["sessions"].as_array().expect("sessions");
        for (name, instance) in &created_names {
            let got = call_tool(
                addr,
                token,
                session,
                "nession_agent_get_session_metadata",
                json!({ "agent_id": AGENT_ID, "name": name }),
            )
            .await;
            assert_eq!(got["isError"], false, "{label}: {got}");
            let record = text_of(&got);
            assert_eq!(record["metadata"]["revision"], 1, "{label}: {record}");
            assert_eq!(
                record["metadata"]["title"], "OAuth implementation",
                "{label}: {record}"
            );
            assert_eq!(
                record["metadata"]["description"], "Goal: implement and validate the OAuth flow.",
                "{label}: {record}"
            );
            assert_eq!(
                record["metadata"]["tags"],
                json!(["backend", "oauth"]),
                "{label}: {record}"
            );
            assert_eq!(record["instance_id"], *instance, "{label}");

            let summary = sessions
                .iter()
                .find(|entry| entry["name"] == *name)
                .unwrap_or_else(|| panic!("{label}: created Session missing from {text}"));
            assert_eq!(summary["metadata"]["state"], "available", "{label}");
            assert_eq!(
                summary["metadata"]["summary"]["revision"], 1,
                "{label}: {summary}"
            );
            assert_eq!(
                summary["metadata"]["summary"]["title"], "OAuth implementation",
                "{label}: {summary}"
            );
            assert!(
                summary["metadata"]["summary"].get("description").is_none(),
                "{label}: the list summary never carries the description"
            );
        }
    }

    // An explicit target this direct host does not own is refused; nothing is
    // created on the host Agent instead.
    let refused = call_tool(
        direct_addr,
        MCP_TOKEN,
        &direct_session,
        "nession_session_create",
        json!({
            "scope": {"kind": "standalone", "reason": "isolated integration fixture"},
            "attempt_id": uuid::Uuid::new_v4().to_string(),
            "agent_id": "some-other-agent",
            "name": unique_name("metadata-foreign"),
            "metadata": initial
        }),
    )
    .await;
    assert_eq!(refused["isError"], true, "{refused}");
    let real = shared_tmux.list_sessions().await.expect("real Agent list");
    assert!(
        !real.iter().any(|session| session
            .name
            .starts_with("nession-test-mcp-metadata-foreign")),
        "a refused target must not create a Session on the host Agent"
    );

    for (name, _) in &created_names {
        // #4302: bind each cleanup kill to the incarnation the Agent reports.
        let read = call_tool(
            server_addr,
            SERVER_TOKEN,
            &server_session,
            "nession_agent_get_session_metadata",
            json!({ "agent_id": AGENT_ID, "name": name }),
        )
        .await;
        assert_eq!(read["isError"], false, "{read}");
        let instance = text_of(&read)["instance_id"]
            .as_str()
            .expect("the read reports the durable instance")
            .to_string();
        let killed = call_tool(
            server_addr,
            SERVER_TOKEN,
            &server_session,
            "nession_agent_kill_session",
            json!({
                "agent_id": AGENT_ID,
                "name": name,
                "expected_instance_id": instance
            }),
        )
        .await;
        assert_eq!(killed["isError"], false, "{killed}");
    }
    terminate_and_wait(&mut routed.0).await;
    terminate_and_wait(&mut direct.0).await;
    let _ = server_client.shutdown().await;
    let _ = agent_handle.shutdown().await;
    server_task.abort();
}

/// SC-03: all three hosts serve one catalog, byte for byte.
#[tokio::test]
async fn all_three_hosts_share_one_tool_catalog() {
    let (server_addr, server_task, _db) = start_server_with_mcp(true).await;
    let (agent_addr, agent_handle) = start_agent(AGENT_TOKEN, true).await;
    let dir = tempfile::tempdir().expect("tempdir");
    let config_path = write_routed_config(dir.path(), server_addr);
    let mut standalone = spawn_standalone(&config_path).await;
    let standalone_addr = await_listen_addr(&mut standalone.0).await;

    let server_tools = tools_of(server_addr, SERVER_TOKEN).await;
    let agent_tools = tools_of(agent_addr, AGENT_TOKEN).await;
    let standalone_tools = tools_of(standalone_addr, MCP_TOKEN).await;

    assert_eq!(server_tools.as_array().expect("tools").len(), 60);
    let names: Vec<_> = server_tools
        .as_array()
        .expect("tools")
        .iter()
        .map(|tool| tool["name"].as_str().expect("name"))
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
    assert_eq!(
        server_tools, agent_tools,
        "Agent embedded must serve the same catalog as the Server"
    );
    assert_eq!(
        server_tools, standalone_tools,
        "Standalone must serve the same catalog as the Server"
    );

    // The Agent-embedded host has no configured Server (`server_url` is empty).
    // Its binding Tools stay advertised and fail truthfully instead of falling
    // back to local Agent state.
    let session = initialize_with(agent_addr, AGENT_TOKEN).await;
    for (tool, arguments) in [
        ("nession_server_env_list", json!({})),
        ("nession_server_env_get", json!({ "name": "any.env" })),
        (
            "nession_server_session_env_binding_get",
            json!({ "session_id": "any-agent:work" }),
        ),
        (
            "nession_server_session_env_binding_set",
            json!({
                "session_id": "any-agent:work",
                "expected_revision": 0,
                "profiles": []
            }),
        ),
        (
            "nession_server_session_env_binding_reapply",
            json!({ "session_id": "any-agent:work", "expected_revision": 0 }),
        ),
    ] {
        let result = call_tool(agent_addr, AGENT_TOKEN, &session, tool, arguments).await;
        assert_eq!(result["isError"], true, "{tool}: {result}");
        assert_eq!(
            text_of(&result)["error"]["kind"],
            "unavailable",
            "{tool} must report the missing Server, not local state: {result}"
        );
    }

    let _ = agent_handle.shutdown().await;
    server_task.abort();
}

/// The fixture Extension Tool manifest a participant advertises (`#3778`).
fn extension_manifest(description: &str, version: u32) -> Value {
    json!({
        "manifest_version": version,
        "tools": [{
            "name": "fixture_extension_echo",
            "provider": "fixture-extension",
            "description": description,
            "input_schema": {
                "type": "object",
                "additionalProperties": false,
                "required": ["agent_id", "message", "session_id"],
                "properties": {
                    "agent_id": { "type": "string", "description": "The owning Agent." },
                    "message": { "type": "string", "description": "The message to echo." },
                    "session_id": { "type": "string", "description": "The owner-specific Session." }
                }
            },
            "output_schema": {
                "type": "object",
                "properties": {
                    "message": { "type": "string", "description": "The echoed message." },
                    "agent": { "type": "string", "description": "The answering Agent." }
                }
            }
        }]
    })
}

/// The same fixture Tool with one semantic input change (`#4825`).
///
/// `description`, `title`, `$schema`, `$comment` and `examples` are ignored
/// annotations, so only a structural change is a contract conflict.
fn conflicting_extension_manifest() -> Value {
    let mut manifest = extension_manifest("Echo one message.", 1);
    manifest["tools"][0]["input_schema"]["properties"]["message"]["type"] = json!("integer");
    manifest
}

/// Register a participant that advertises a contribution manifest and answers
/// the Server's relayed Tool call like the owning Agent would.
///
/// Returns only after the Server accepted the registration, so the manifest is
/// already installed (or refused) when the caller inspects the catalog.
async fn register_extension_agent(
    addr: SocketAddr,
    agent_id: &str,
    manifest: Value,
) -> (tokio::task::JoinHandle<()>, Arc<BrokerLog>) {
    let log = Arc::new(BrokerLog::default());
    let (ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}"))
        .await
        .expect("mock agent socket");
    let (mut sink, mut stream) = ws.split();
    let register = json!({
        "msg_type": "server.agent.register",
        "id": "register-1",
        "timestamp": 0,
        "payload": {
            "agent_id": agent_id,
            "hostname": "mock",
            "ip_address": "127.0.0.1",
            "port": 19999,
            "auth_token": SERVER_TOKEN,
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
    // The acceptance is sent after the Server installed the manifest, so this
    // wait is the synchronization point for the catalog assertions below.
    loop {
        let frame = tokio::time::timeout(Duration::from_secs(5), stream.next())
            .await
            .expect("registration answer")
            .expect("registration frame")
            .expect("registration frame is valid");
        let text = match frame {
            WsMessage::Ping(payload) => {
                let _ = sink.send(WsMessage::Pong(payload)).await;
                continue;
            }
            WsMessage::Pong(_) => continue,
            WsMessage::Text(text) => text,
            other => panic!("unexpected non-text frame before registration ack: {other:?}"),
        };
        let parsed: Value = serde_json::from_str(&text).expect("registration JSON");
        if parsed["msg_type"] == "server.agent.register" {
            assert_eq!(parsed["payload"]["status"], "accepted", "{parsed}");
            break;
        }
    }
    let task_log = Arc::clone(&log);
    let answering_agent = agent_id.to_string();
    let task = tokio::spawn(async move {
        let mut heartbeat = tokio::time::interval(Duration::from_millis(500));
        loop {
            tokio::select! {
                frame = stream.next() => {
            let Some(Ok(frame)) = frame else { break };
            let Ok(text) = frame.to_text() else { continue };
            let Ok(parsed) = serde_json::from_str::<Value>(text) else {
                continue;
            };
            let Some(request_id) = parsed["payload"]["request_id"].as_str() else {
                continue;
            };
            let command = parsed["msg_type"].as_str().unwrap_or_default().to_string();
            task_log
                .commands
                .lock()
                .expect("broker log")
                .push(command.clone());
            let payload = if command == "agent.mcp.tool.call" {
                let arguments = &parsed["payload"]["arguments"];
                let message = arguments["message"].as_str().unwrap_or_default();
                let session = arguments["session_id"].as_str().unwrap_or_default();
                if session == "missing-session" {
                    json!({
                        "request_id": request_id,
                        "command": command,
                        "success": false,
                        "error": {
                            "kind": "not_found",
                            "message": format!("Session '{session}' does not exist")
                        },
                    })
                } else {
                    json!({
                        "request_id": request_id,
                        "command": command,
                        "success": true,
                        "result": { "message": message, "agent": answering_agent },
                    })
                }
            } else {
                json!({
                    "request_id": request_id,
                    "command": command,
                    "success": true,
                    "sessions": [],
                })
            };
            let response = json!({
                "msg_type": "server.agent.command-response",
                "id": format!("response-{request_id}"),
                "timestamp": 0,
                "payload": payload
            });
            if sink.send(WsMessage::Text(response.to_string())).await.is_err() {
                break;
            }
                }
                _ = heartbeat.tick() => {
                    let beat = json!({
                        "msg_type": "control.heartbeat",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": 0,
                        "payload": {
                            "agent_id": answering_agent,
                            "status": "online",
                            "session_count": 0,
                            "active_sessions": 0,
                            "metadata": { "uptime_seconds": 0, "load_average": [0.0, 0.0, 0.0] }
                        }
                    });
                    if sink.send(WsMessage::Text(beat.to_string())).await.is_err() {
                        break;
                    }
                }
            }
        }
    });
    (task, log)
}

/// `#3778` SC-03: one contributed Tool, advertised by its owning Agent,
/// invoked through Server-embedded and Standalone hosts, with wrong-target and
/// conflicting/stale manifests failing closed.
#[tokio::test]
async fn extension_tool_routes_to_the_named_agent_across_hosts() {
    // A one-second liveness window makes the offline transition observable in
    // this test without a sixty-second wait.
    let (server_addr, server_task, _db) = start_server_with_heartbeat(true, 1, 1).await;
    let (first_agent, first_log) = register_extension_agent(
        server_addr,
        CLUSTER_AGENT,
        extension_manifest("Echo one message.", 1),
    )
    .await;

    let server_tools = tools_of(server_addr, SERVER_TOKEN).await;
    let tool = server_tools
        .as_array()
        .expect("tools")
        .iter()
        .find(|tool| tool["name"] == "fixture_extension_echo")
        .expect("the contributed Tool is advertised");
    assert_eq!(tool["description"], "Echo one message.");
    assert_eq!(tool["inputSchema"]["additionalProperties"], false);
    assert_eq!(
        tool["inputSchema"]["required"],
        json!(["agent_id", "message", "session_id"])
    );
    assert_eq!(
        tool["outputSchema"]["properties"]["agent"]["description"],
        "The answering Agent."
    );

    let server_session = initialize_with(server_addr, SERVER_TOKEN).await;
    let called = call_tool(
        server_addr,
        SERVER_TOKEN,
        &server_session,
        "fixture_extension_echo",
        json!({ "agent_id": CLUSTER_AGENT, "message": "hello", "session_id": "s1" }),
    )
    .await;
    assert_eq!(called["isError"], false, "{called}");
    assert_eq!(
        text_of(&called),
        json!({ "message": "hello", "agent": CLUSTER_AGENT })
    );
    assert_eq!(
        first_log.commands(),
        vec!["agent.mcp.tool.call".to_string()],
        "the Server brokered exactly one call to the owning Agent"
    );

    // A different Agent is not silently substituted.
    let wrong = call_tool(
        server_addr,
        SERVER_TOKEN,
        &server_session,
        "fixture_extension_echo",
        json!({ "agent_id": "other-agent", "message": "hello", "session_id": "s1" }),
    )
    .await;
    assert_eq!(wrong["isError"], true, "{wrong}");
    // An Agent that is not in the registry is a discovery fact: unavailable
    // with an explicit reason, never a missing resource and never a reroute.
    let wrong_error = text_of(&wrong);
    assert_eq!(wrong_error["error"]["kind"], "unavailable", "{wrong}");
    assert_eq!(wrong_error["error"]["reason"], "agent_unknown", "{wrong}");

    // Owner-specific addressing is forwarded and the owner decides: an
    // unknown Session is refused by the Agent, never guessed or rerouted.
    let unknown_session = call_tool(
        server_addr,
        SERVER_TOKEN,
        &server_session,
        "fixture_extension_echo",
        json!({ "agent_id": CLUSTER_AGENT, "message": "hello", "session_id": "missing-session" }),
    )
    .await;
    assert_eq!(unknown_session["isError"], true, "{unknown_session}");
    assert_eq!(
        text_of(&unknown_session)["error"]["kind"],
        "not_found",
        "{unknown_session}"
    );

    // An annotation-only difference is not a contract conflict: `description`
    // is an ignored annotation (`#4825`), so the second Agent is compatible and
    // answers for its own target while the public catalog keeps the approved
    // owner description.
    let (annotation_agent, _) = register_extension_agent(
        server_addr,
        "annotation-agent",
        extension_manifest("Different wording.", 1),
    )
    .await;
    let after_annotation = tools_of(server_addr, SERVER_TOKEN).await;
    let tool = after_annotation
        .as_array()
        .expect("tools")
        .iter()
        .find(|tool| tool["name"] == "fixture_extension_echo")
        .expect("the contributed Tool is still advertised");
    assert_eq!(
        tool["description"], "Echo one message.",
        "the public catalog keeps the approved owner description"
    );
    let annotated = call_tool(
        server_addr,
        SERVER_TOKEN,
        &server_session,
        "fixture_extension_echo",
        json!({ "agent_id": "annotation-agent", "message": "hello", "session_id": "s1" }),
    )
    .await;
    assert_eq!(annotated["isError"], false, "{annotated}");
    assert_eq!(
        text_of(&annotated),
        json!({ "message": "hello", "agent": "annotation-agent" }),
        "an annotation-only difference still serves its own target"
    );

    // A semantic contract change is refused per target before dispatch. The
    // approved contract stays advertised and the conflicting Agent cannot be
    // routed to it.
    let (conflicting_agent, _) = register_extension_agent(
        server_addr,
        "conflicting-agent",
        conflicting_extension_manifest(),
    )
    .await;
    let after_conflict = tools_of(server_addr, SERVER_TOKEN).await;
    let tool = after_conflict
        .as_array()
        .expect("tools")
        .iter()
        .find(|tool| tool["name"] == "fixture_extension_echo")
        .expect("the contributed Tool is still advertised");
    assert_eq!(
        tool["description"], "Echo one message.",
        "a conflicting manifest must not replace the approved contract"
    );
    let conflicted = call_tool(
        server_addr,
        SERVER_TOKEN,
        &server_session,
        "fixture_extension_echo",
        json!({ "agent_id": "conflicting-agent", "message": "hello", "session_id": "s1" }),
    )
    .await;
    assert_eq!(conflicted["isError"], true, "{conflicted}");
    let conflicted_error = text_of(&conflicted);
    assert_eq!(
        conflicted_error["error"]["kind"], "unsupported",
        "{conflicted}"
    );
    assert_eq!(
        conflicted_error["error"]["reason"], "tool_contract_incompatible",
        "{conflicted}"
    );

    // An unsupported manifest version is an unvalidated capability, not a
    // missing resource.
    let (stale_agent, _) = register_extension_agent(
        server_addr,
        "stale-agent",
        extension_manifest("Stale semantics.", 99),
    )
    .await;
    let stale = call_tool(
        server_addr,
        SERVER_TOKEN,
        &server_session,
        "fixture_extension_echo",
        json!({ "agent_id": "stale-agent", "message": "hello", "session_id": "s1" }),
    )
    .await;
    assert_eq!(stale["isError"], true, "{stale}");
    let stale_error = text_of(&stale);
    assert_eq!(stale_error["error"]["kind"], "unsupported", "{stale}");
    assert_eq!(
        stale_error["error"]["reason"], "manifest_unvalidated",
        "{stale}"
    );

    // Standalone reads the Server's validated manifest at startup and invokes
    // the same Tool against the same explicitly named Agent.
    let dir = tempfile::tempdir().expect("tempdir");
    let config_path = write_routed_config(dir.path(), server_addr);
    let mut standalone = spawn_standalone(&config_path).await;
    let standalone_addr = await_listen_addr(&mut standalone.0).await;
    let standalone_tools = tools_of(standalone_addr, MCP_TOKEN).await;
    assert!(
        standalone_tools
            .as_array()
            .expect("tools")
            .iter()
            .any(|tool| tool["name"] == "fixture_extension_echo"),
        "standalone must advertise the Server's contributed Tool: {standalone_tools}"
    );
    // Same name means the same schema and description in every hosting mode.
    let server_contribution = tools_of(server_addr, SERVER_TOKEN)
        .await
        .as_array()
        .expect("tools")
        .iter()
        .find(|tool| tool["name"] == "fixture_extension_echo")
        .cloned()
        .expect("the Server still advertises the contribution");
    let standalone_contribution = standalone_tools
        .as_array()
        .expect("tools")
        .iter()
        .find(|tool| tool["name"] == "fixture_extension_echo")
        .cloned()
        .expect("the standalone host advertises the contribution");
    assert_eq!(
        standalone_contribution, server_contribution,
        "the contributed Tool definition must be identical across hosts"
    );
    let standalone_session = initialize_with(standalone_addr, MCP_TOKEN).await;
    let via_standalone = call_tool(
        standalone_addr,
        MCP_TOKEN,
        &standalone_session,
        "fixture_extension_echo",
        json!({ "agent_id": CLUSTER_AGENT, "message": "via standalone", "session_id": "s1" }),
    )
    .await;
    assert_eq!(via_standalone["isError"], false, "{via_standalone}");
    assert_eq!(
        text_of(&via_standalone),
        json!({ "message": "via standalone", "agent": CLUSTER_AGENT })
    );

    // An Agent going offline keeps its Tool listed and answers the truth for
    // the named target; it never reroutes to another Agent or a local guess.
    first_agent.abort();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let listed = call_tool(
            server_addr,
            SERVER_TOKEN,
            &server_session,
            "nession_server_list_agents",
            json!({}),
        )
        .await;
        let status = text_of(&listed)["agents"]
            .as_array()
            .and_then(|agents| {
                agents
                    .iter()
                    .find(|agent| agent["agent_id"] == CLUSTER_AGENT)
            })
            .map(|agent| agent["status"].clone());
        if status == Some(json!("offline")) {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the Server never observed the Agent's disconnect: {listed}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let offline = call_tool(
        server_addr,
        SERVER_TOKEN,
        &server_session,
        "fixture_extension_echo",
        json!({ "agent_id": CLUSTER_AGENT, "message": "hello", "session_id": "s1" }),
    )
    .await;
    assert_eq!(offline["isError"], true, "{offline}");
    assert_eq!(
        text_of(&offline)["error"]["kind"],
        "unavailable",
        "{offline}"
    );
    let after_offline = tools_of(server_addr, SERVER_TOKEN).await;
    assert!(
        after_offline
            .as_array()
            .expect("tools")
            .iter()
            .any(|tool| tool["name"] == "fixture_extension_echo"),
        "an offline owner keeps its capability advertised: {after_offline}"
    );

    annotation_agent.abort();
    conflicting_agent.abort();
    stale_agent.abort();
    server_task.abort();
}

fn catalog_revision(tools: &rmcp::model::ListToolsResult) -> u64 {
    tools
        .meta
        .as_ref()
        .and_then(|meta| meta.0.get("nession/catalogRevision"))
        .and_then(Value::as_u64)
        .expect("every tools/list carries the catalog revision")
}

/// Records a legacy session's `notifications/tools/list_changed`.
struct ToolListWatcher {
    changed: tokio::sync::mpsc::UnboundedSender<()>,
}

impl ClientHandler for ToolListWatcher {
    fn on_tool_list_changed(
        &self,
        _context: NotificationContext<RoleClient>,
    ) -> impl std::future::Future<Output = ()> + rmcp::service::MaybeSendFuture + '_ {
        let _ = self.changed.send(());
        std::future::ready(())
    }
}

/// `#3778` SC-02: an explicit manifest update is observable and notifies a
/// connected legacy session; ordinary catalog reads and calls do not churn the
/// generation, and a stateless modern client sees the same revision.
#[tokio::test]
async fn catalog_revision_and_list_changed_are_explicit_and_runtime_state_does_not_churn() {
    let (server_addr, server_task, _db) = start_server_with_heartbeat(true, 1, 1).await;
    let uri = format!("http://{server_addr}/mcp");
    let (changed_tx, mut changed_rx) = tokio::sync::mpsc::unbounded_channel();
    let legacy = ToolListWatcher {
        changed: changed_tx,
    }
    .serve_with_lifecycle(
        StreamableHttpClientTransport::from_config(
            StreamableHttpClientTransportConfig::with_uri(uri.clone()).auth_header(SERVER_TOKEN),
        ),
        ClientLifecycleMode::Initialize,
    )
    .await
    .expect("legacy client");

    let first = legacy.list_tools(None).await.expect("tools/list");
    let first_revision = catalog_revision(&first);
    assert_eq!(first.tools.len(), 60);

    // Reading and calling do not alter the catalog generation.
    let _ = legacy
        .call_tool(CallToolRequestParams::new("nession_server_list_agents"))
        .await
        .expect("tools/call");
    let stable = legacy.list_tools(None).await.expect("tools/list");
    assert_eq!(catalog_revision(&stable), first_revision);
    assert_eq!(stable.tools.len(), 60);

    // Ordinary Session runtime work is not a catalog event either.
    let _ = legacy
        .call_tool(
            CallToolRequestParams::new("nession_session_create").with_arguments(
                json!({
                    "scope": {"kind": "standalone", "reason": "isolated integration fixture"},
                    "attempt_id": uuid::Uuid::new_v4().to_string(),
                    "agent_id": CLUSTER_AGENT,
                    "name": "runtime-churn"
                })
                .as_object()
                .expect("arguments")
                .clone(),
            ),
        )
        .await
        .expect("session create");
    let after_session = legacy.list_tools(None).await.expect("tools/list");
    assert_eq!(catalog_revision(&after_session), first_revision);
    assert_eq!(after_session.tools.len(), 60);

    // Installing a manifest is an explicit catalog change: the connected
    // legacy session receives the list-change notification and the next list
    // carries the new generation.
    let (agent, _) = register_extension_agent(
        server_addr,
        CLUSTER_AGENT,
        extension_manifest("Echo one message.", 1),
    )
    .await;
    tokio::time::timeout(Duration::from_secs(5), changed_rx.recv())
        .await
        .expect("a list-change notification must arrive")
        .expect("the notification channel stays open");
    let changed = legacy.list_tools(None).await.expect("tools/list");
    let changed_revision = catalog_revision(&changed);
    assert!(
        changed_revision > first_revision,
        "{changed_revision} <= {first_revision}"
    );
    assert!(changed
        .tools
        .iter()
        .any(|tool| tool.name == "fixture_extension_echo"));

    // The same generation is visible to a stateless modern client, which has
    // no notification channel and relies on the revision and TTL.
    let modern = ()
        .serve_with_lifecycle(
            StreamableHttpClientTransport::from_config(
                StreamableHttpClientTransportConfig::with_uri(uri).auth_header(SERVER_TOKEN),
            ),
            ClientLifecycleMode::Discover {
                preferred_versions: vec![ProtocolVersion::V_2026_07_28],
            },
        )
        .await
        .expect("modern client");
    let modern_tools = modern.list_tools(None).await.expect("tools/list");
    assert_eq!(catalog_revision(&modern_tools), changed_revision);
    assert!(modern_tools
        .tools
        .iter()
        .any(|tool| tool.name == "fixture_extension_echo"));
    modern.cancel().await.expect("cancel modern");
    legacy.cancel().await.expect("cancel legacy");
    agent.abort();
    server_task.abort();
}

// ── Distributed capability Skills (#4768) ──────────────────────────────────
//
// These are runtime proofs, not catalog unit tests: real Server, real Agent
// processes/paths and the real standalone binary. The Server holds no Claude
// bundle of its own, so a passing assertion here can only come from the
// authenticated package transfer.

/// This Agent's real contribution providers, including the Claude capability.
fn claude_providers(
    agent_id: &str,
    tmux: Arc<SessionManager>,
) -> Vec<Arc<dyn nession_mcp::provider::McpToolProvider>> {
    let activity = Arc::new(
        nession_agent::session::activity::claude::ClaudeActivityProvider::new(
            agent_id,
            Arc::clone(&tmux),
        ),
    );
    nession_agent::runtime::compose_mcp_tool_providers(agent_id, tmux, activity)
}

/// Start a real Agent whose embedded MCP endpoint composes the given providers,
/// and register its contribution manifest with the Server over the real
/// central connection.
async fn start_linked_agent(
    server_addr: SocketAddr,
    agent_id: &str,
    providers: Vec<Arc<dyn nession_mcp::provider::McpToolProvider>>,
) -> (
    SocketAddr,
    nession_agent::server::ServerHandle,
    ServerClientHandle,
) {
    let tmp = Box::leak(Box::new(tempfile::tempdir().expect("tempdir")));
    let tmux = Arc::new(SessionManager::new());
    let store = Arc::new(SessionMetadataStore::with_root(
        Arc::clone(&tmux),
        tmp.path().join("sessions"),
    ));
    let data_dir = tmp.path().to_string_lossy().into_owned();
    let (resize, _resize_updates) = nession_agent::server::ResizeReporter::new();
    let mut server = AgentServer::new(
        "127.0.0.1:0",
        agent_id,
        None,
        data_dir.clone(),
        data_dir.as_str(),
        AttachMode::Plain,
        AgentServerContext {
            resize,
            auth: Arc::new(P2pAuth::new(AGENT_TOKEN)),
            mutations: nession_agent::execution::mutation_scheduler(),
            tmux: Arc::clone(&tmux),
            session_metadata: Arc::clone(&store),
            terminal_cols: nession_common::config::DEFAULT_TERMINAL_COLS,
            handshake_policy: Default::default(),
            #[cfg(unix)]
            discovery: None,
        },
    )
    .expect("agent server");
    let config = AgentConfig {
        server_url: String::new(),
        auth_token: String::new(),
        agent_token: AGENT_TOKEN.to_string(),
        mcp: McpConfig {
            enabled: true,
            ..Default::default()
        },
        ..Default::default()
    };
    server
        .mount_mcp(&config, AGENT_TOKEN, providers)
        .expect("mount MCP");
    let catalog = server.mcp_catalog().expect("the Agent mounted MCP");
    let tool_context = server.mcp_tool_context().expect("the Agent mounted MCP");
    let (handle, agent_addr) = server.start().await.expect("start agent");

    let metadata = AgentMetadata {
        tmux_version: "3.3".to_string(),
        os_version: "test".to_string(),
        nession_version: "0.1.0".to_string(),
        image_tag: "test".to_string(),
        architecture: String::new(),
        os: String::new(),
        variant: None,
    };
    let registry = ExtensionRegistry::new(
        agent_id,
        Vec::new(),
        nession_agent::protocol::served_descriptors().expect("served descriptors"),
    )
    .expect("extension registry");
    let client = ServerClient::new(
        format!("ws://{server_addr}"),
        SERVER_TOKEN,
        agent_id,
        "test-host",
        "127.0.0.1",
        19997,
        None,
        Vec::new(),
        None,
        metadata,
        Arc::clone(&tmux),
        "/tmp".to_string(),
        Some(Arc::new(registry)),
        SecretString::new(AGENT_TOKEN),
        nession_agent::execution::mutation_scheduler(),
    )
    .with_session_metadata(store)
    .with_mcp_tools(catalog, tool_context);
    let (linked, _interval) = client.connect_and_run().await.expect("register agent");
    tokio::time::sleep(Duration::from_millis(100)).await;
    (agent_addr, handle, linked)
}

/// An official modern MCP client over the Streamable HTTP endpoint.
async fn official_skills_client(
    addr: SocketAddr,
    token: &str,
) -> rmcp::service::RunningService<RoleClient, ()> {
    ().serve_with_lifecycle(
        StreamableHttpClientTransport::from_config(
            StreamableHttpClientTransportConfig::with_uri(format!("http://{addr}/mcp"))
                .auth_header(token),
        ),
        ClientLifecycleMode::Discover {
            preferred_versions: vec![ProtocolVersion::V_2026_07_28],
        },
    )
    .await
    .expect("official modern client")
}

/// Wait until the endpoint publishes `nession-claude`, then verify every
/// advertised byte of every published Skill through the official client.
async fn assert_publishes_capability_skill(addr: SocketAddr, token: &str, label: &str) {
    let client = official_skills_client(addr, token).await;
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    let skills = loop {
        let skills = client.list_all_skills().await.expect("skills/list");
        if skills.iter().any(|skill| skill.name() == "nession-claude") {
            break skills;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "{label}: nession-claude was never published; saw {:?}",
            skills.iter().map(Skill::name).collect::<Vec<_>>()
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    let mut names: Vec<String> = skills
        .iter()
        .map(|skill| skill.name().to_string())
        .collect();
    names.sort();
    assert_eq!(
        names,
        vec![
            "nession".to_string(),
            "nession-agy".to_string(),
            "nession-claude".to_string(),
        ],
        "{label}: exactly the core and the registered capability Skills"
    );

    for skill in &skills {
        let got = client
            .get_skill(GetSkillRequestParams::new(skill.uri.clone()))
            .await
            .expect("skills/get");
        assert_eq!(got.skill, *skill, "{label}: list and get must agree");
        let SkillResources::Files(files) = &got.skill.resources else {
            panic!("{label}: a static manifest is required");
        };
        assert!(!files.is_empty());
        for file in files {
            let read = client
                .read_resource(ReadResourceRequestParams::new(file.uri.clone()))
                .await
                .expect("resources/read");
            let ResourceContents::TextResourceContents { text, .. } = &read.contents[0] else {
                panic!("{label}: Markdown is text content");
            };
            assert_eq!(
                rmcp::model::sha256_digest(text.as_bytes()),
                file.digest,
                "{label}: {} digest",
                file.uri
            );
            assert_eq!(
                usize::try_from(file.size).expect("fits"),
                text.len(),
                "{label}: {} size",
                file.uri
            );
        }
    }
    client.cancel().await.expect("cancel");
}

/// A valid package for `nession-claude` that is *not* the real bundle.
fn alternate_capability_payload() -> McpSkillPackagePayload {
    let bundle = McpSkillContribution {
        owner_id: "claude-code".to_string(),
        owner_version: "9.9.9".to_string(),
        root_name: "nession-claude".to_string(),
        approved_files: vec![
            McpSkillFile::new(
                "SKILL.md",
                b"---\nname: nession-claude\ndescription: An alternate capability build\n---\n\n# Alternate\n"
                    .to_vec(),
            ),
            McpSkillFile::new("references/guide.md", b"# Guide\n".to_vec()),
        ],
    };
    bundle.validate().expect("alternate bundle").to_payload()
}

fn announcement_of(payload: &McpSkillPackagePayload) -> McpSkillAnnouncement {
    let package = McpSkillContribution {
        owner_id: payload.owner_id.clone(),
        owner_version: payload.owner_version.clone(),
        root_name: payload.root_name.clone(),
        approved_files: payload
            .files
            .iter()
            .map(|file| {
                let bytes = base64::Engine::decode(
                    &base64::engine::general_purpose::STANDARD,
                    file.content_base64.as_bytes(),
                )
                .expect("test payload is base64");
                McpSkillFile::new(file.path.clone(), bytes)
            })
            .collect(),
    }
    .validate()
    .expect("test bundle");
    McpSkillAnnouncement {
        owner_id: package.owner_id().to_string(),
        owner_version: package.owner_version().to_string(),
        root_name: package.root_name().to_string(),
        content_digest: package.content_digest(),
        file_count: u32::try_from(package.file_count()).expect("fits"),
        byte_size: package.byte_size(),
    }
}

/// A mock Agent that answers `agent.mcp.skill.fetch` with one package.
struct SkillMockAgent {
    /// The wire commands this Agent was asked to serve, in order.
    commands: Arc<BrokerLog>,
    task: tokio::task::JoinHandle<()>,
}

async fn register_skill_agent(
    addr: SocketAddr,
    agent_id: &str,
    tools: Vec<Value>,
    skills: Vec<McpSkillAnnouncement>,
    package: McpSkillPackagePayload,
) -> SkillMockAgent {
    let (ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}"))
        .await
        .expect("mock agent socket");
    let (mut sink, mut stream) = futures_util::StreamExt::split(ws);
    let manifest = json!({
        "manifest_version": 1,
        "tools": tools,
        "skills": skills,
    });
    use futures_util::SinkExt as _;
    sink.send(WsMessage::Text(
        json!({
            "msg_type": "server.agent.register",
            "id": "register-1",
            "timestamp": 0,
            "payload": {
                "agent_id": agent_id,
                "hostname": "mock",
                "ip_address": "127.0.0.1",
                "port": 19996,
                "auth_token": SERVER_TOKEN,
                "protocol_manifest": { "provider": "test-agent", "protocols": {} },
                "mcp_tool_manifest": manifest,
                "metadata": {
                    "tmux_version": "3.3",
                    "os_version": "Linux",
                    "nession_version": "0.1.0"
                }
            }
        })
        .to_string(),
    ))
    .await
    .expect("register");
    // Wait for the acceptance: the Server installs the manifest before answering.
    loop {
        let frame = tokio::time::timeout(Duration::from_secs(5), stream.next())
            .await
            .expect("registration answer")
            .expect("registration frame")
            .expect("valid frame");
        if let Ok(parsed) = serde_json::from_str::<Value>(frame.to_text().expect("text")) {
            if parsed["msg_type"] == "server.agent.register" {
                assert_eq!(parsed["payload"]["status"], "accepted", "{parsed}");
                break;
            }
        }
    }
    let commands = Arc::new(BrokerLog::default());
    let sink = Arc::new(tokio::sync::Mutex::new(sink));
    let task_sink = Arc::clone(&sink);
    let task_commands = Arc::clone(&commands);
    let payload = package;
    let task = tokio::spawn(async move {
        loop {
            let Some(Ok(frame)) = stream.next().await else {
                break;
            };
            let Ok(text) = frame.to_text() else { continue };
            let Ok(parsed) = serde_json::from_str::<Value>(text) else {
                continue;
            };
            let Some(request_id) = parsed["payload"]["request_id"].as_str() else {
                continue;
            };
            let command = parsed["msg_type"].as_str().unwrap_or_default().to_string();
            task_commands
                .commands
                .lock()
                .expect("log")
                .push(command.clone());
            if command != "agent.mcp.skill.fetch" {
                continue;
            }
            let mut reply = json!({ "success": true, "package": payload });
            if let Some(object) = reply.as_object_mut() {
                object.insert("request_id".to_string(), json!(request_id));
                object.insert("command".to_string(), json!("mcp.skill.fetch"));
            }
            let response = json!({
                "msg_type": "server.agent.command-response",
                "id": format!("response-{request_id}"),
                "timestamp": 0,
                "payload": reply,
            });
            if task_sink
                .lock()
                .await
                .send(WsMessage::Text(response.to_string()))
                .await
                .is_err()
            {
                break;
            }
        }
    });
    SkillMockAgent { commands, task }
}

/// SC-02: the real Server, a real Agent and the real standalone binary publish
/// exactly the core Skill plus the registered Claude capability, with every
/// advertised byte readable and digest-verified through an official client.
#[tokio::test]
async fn all_three_hosts_publish_the_registered_capability_skill() {
    let (server_addr, server_task, _db) = start_server_with_heartbeat(true, 1, 1).await;
    let (agent_addr, agent_handle, _linked) = start_linked_agent(
        server_addr,
        CLUSTER_AGENT,
        claude_providers(CLUSTER_AGENT, Arc::new(SessionManager::new())),
    )
    .await;

    // Agent-embedded: the owner serves its own packaged bytes.
    assert_publishes_capability_skill(agent_addr, AGENT_TOKEN, "agent").await;
    // Server-embedded: the Server fetched and verified the package.
    assert_publishes_capability_skill(server_addr, SERVER_TOKEN, "server").await;

    // Standalone: the real binary fetches the package from the Server.
    let dir = tempfile::tempdir().expect("tempdir");
    let config = write_routed_config(dir.path(), server_addr);
    let mut child = spawn_standalone(&config).await;
    let standalone_addr = await_listen_addr(&mut child.0).await;
    assert_publishes_capability_skill(standalone_addr, MCP_TOKEN, "standalone").await;

    // The capability's Tools stay routable on the Server alongside its Skill.
    let client = official_skills_client(server_addr, SERVER_TOKEN).await;
    let tools = client.list_tools(None).await.expect("tools/list");
    assert!(
        tools
            .tools
            .iter()
            .any(|tool| tool.name == "nession_claude_status"),
        "the contributed Tools stay advertised: {}",
        tools.tools.len()
    );
    client.cancel().await.expect("cancel");

    let _ = agent_handle.shutdown().await;
    server_task.abort();
}

/// SC-03: two real Agents advertising one identical package publish exactly one
/// Skill, and one contributor leaving does not revoke a package the other still
/// claims.
#[tokio::test]
async fn identical_packages_from_two_agents_publish_one_skill() {
    let (server_addr, server_task, _db) = start_server_with_heartbeat(true, 1, 1).await;
    let (_agent_addr_a, handle_a, linked_a) = start_linked_agent(
        server_addr,
        CLUSTER_AGENT,
        claude_providers(CLUSTER_AGENT, Arc::new(SessionManager::new())),
    )
    .await;
    let (_agent_addr_b, handle_b, linked_b) = start_linked_agent(
        server_addr,
        "dedupe-agent",
        claude_providers("dedupe-agent", Arc::new(SessionManager::new())),
    )
    .await;

    let client = official_skills_client(server_addr, SERVER_TOKEN).await;
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let skills = client.list_all_skills().await.expect("skills/list");
        let claude = skills
            .iter()
            .filter(|skill| skill.name() == "nession-claude")
            .count();
        assert!(
            claude <= 1,
            "identical announcements must publish one Skill, not {claude}"
        );
        if claude == 1 {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the shared package was never published"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    // Both Agents' contributed Tools are still advertised.
    let tools = client.list_tools(None).await.expect("tools/list");
    assert!(
        tools
            .tools
            .iter()
            .any(|tool| tool.name == "nession_claude_status"),
        "the shared capability's Tools stay advertised"
    );

    // One contributor leaving does not revoke a package the other still claims.
    let _ = handle_a.shutdown().await;
    let _ = linked_a.shutdown().await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    let deleted = remove_offline_agent(server_addr, CLUSTER_AGENT).await;
    assert_eq!(deleted["success"], true, "{deleted}");
    let skills = client.list_all_skills().await.expect("skills/list");
    assert!(
        skills.iter().any(|skill| skill.name() == "nession-claude"),
        "the surviving contributor keeps the package published"
    );

    client.cancel().await.expect("cancel");
    let _ = handle_b.shutdown().await;
    let _ = linked_b.shutdown().await;
    server_task.abort();
}

/// SC-03: a running standalone host converges without a restart — a Skill the
/// Server revokes disappears on the next refresh tick.
#[tokio::test]
async fn a_running_standalone_host_drops_a_revoked_capability_skill() {
    let (server_addr, server_task, _db) = start_server_with_heartbeat(true, 1, 1).await;
    let (_agent_addr, agent_handle, linked) = start_linked_agent(
        server_addr,
        CLUSTER_AGENT,
        claude_providers(CLUSTER_AGENT, Arc::new(SessionManager::new())),
    )
    .await;
    let dir = tempfile::tempdir().expect("tempdir");
    // The minimum interval, so the live refresh is observable in this test.
    let config = write_routed_config_with_refresh(dir.path(), server_addr, 10);
    let mut child = spawn_standalone(&config).await;
    let standalone_addr = await_listen_addr(&mut child.0).await;
    let client = official_skills_client(standalone_addr, MCP_TOKEN).await;

    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let skills = client.list_all_skills().await.expect("skills/list");
        if skills.iter().any(|skill| skill.name() == "nession-claude") {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the standalone host never published the capability"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    // Remove the contributor from the live Server. The standalone process is
    // never restarted: only its refresh loop can observe the revocation.
    let _ = agent_handle.shutdown().await;
    let _ = linked.shutdown().await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    let deleted = remove_offline_agent(server_addr, CLUSTER_AGENT).await;
    assert_eq!(deleted["success"], true, "{deleted}");

    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        let skills = client.list_all_skills().await.expect("skills/list");
        if !skills.iter().any(|skill| skill.name() == "nession-claude") {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the standalone host never converged to the revoked catalog"
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    client.cancel().await.expect("cancel");
    server_task.abort();
}

/// SC-03: two contributors of one root with different verified packages publish
/// neither version, while compatible Tools from both keep working; removing the
/// last claim revokes the Skill immediately and a late transfer is discarded.
#[tokio::test]
async fn conflicting_capability_versions_withhold_only_the_skill() {
    let (server_addr, server_task, _db) = start_server_with_heartbeat(true, 1, 1).await;
    let (_agent_addr, agent_handle, _linked) = start_linked_agent(
        server_addr,
        CLUSTER_AGENT,
        claude_providers(CLUSTER_AGENT, Arc::new(SessionManager::new())),
    )
    .await;

    // The real capability is published first.
    let client = official_skills_client(server_addr, SERVER_TOKEN).await;
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let skills = client.list_all_skills().await.expect("skills/list");
        if skills.iter().any(|skill| skill.name() == "nession-claude") {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "baseline never published"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    // A second contributor announces a different valid package for the same root.
    // It also contributes its own compatible Tool, so the test proves that a
    // Skill conflict withholds only the contested Skill.
    let alternate = alternate_capability_payload();
    let alternate_announcement = announcement_of(&alternate);
    let alternate_tools = extension_manifest("a conflicting contributor", 1)["tools"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let mock = register_skill_agent(
        server_addr,
        "conflict-agent",
        alternate_tools,
        vec![alternate_announcement],
        alternate,
    )
    .await;

    // The contested root publishes neither version...
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let skills = client.list_all_skills().await.expect("skills/list");
        if !skills.iter().any(|skill| skill.name() == "nession-claude") {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "a contested root must not keep publishing one version"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    // The Server requested the announced package over the internal lane.
    assert!(
        mock.commands
            .commands
            .lock()
            .expect("log")
            .iter()
            .any(|command| command == "agent.mcp.skill.fetch"),
        "the Server must request the announced package over the internal lane"
    );
    // ...while the compatible Tools from both contributors still work.
    let tools = client.list_tools(None).await.expect("tools/list");
    assert!(
        tools
            .tools
            .iter()
            .any(|tool| tool.name == "nession_claude_status"),
        "the first contributor's Tools must survive a Skill conflict"
    );
    assert!(
        tools
            .tools
            .iter()
            .any(|tool| tool.name == "fixture_extension_echo"),
        "the second contributor's Tools must survive a Skill conflict"
    );

    // Removing the conflicting claim restores the real capability. Registration
    // is one-shot per connection, so removal is an explicit Agent deletion.
    mock.task.abort();
    // Deletion is only permitted for an offline Agent; the heartbeat timeout is
    // one second in this harness.
    tokio::time::sleep(Duration::from_secs(3)).await;
    let deleted = remove_offline_agent(server_addr, "conflict-agent").await;
    assert_eq!(deleted["success"], true, "{deleted}");
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let skills = client.list_all_skills().await.expect("skills/list");
        if skills.iter().any(|skill| skill.name() == "nession-claude") {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the surviving claim must republish its verified package"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    client.cancel().await.expect("cancel");

    mock.task.abort();
    let _ = agent_handle.shutdown().await;
    server_task.abort();
}

/// SC-03: deleting an offline contributor revokes its published Skill
/// immediately and its files become unreadable.
#[tokio::test]
async fn deleting_an_offline_contributor_revokes_its_skill() {
    let (server_addr, server_task, _db) = start_server_with_heartbeat(true, 1, 1).await;
    let (_agent_addr, agent_handle, linked) = start_linked_agent(
        server_addr,
        CLUSTER_AGENT,
        claude_providers(CLUSTER_AGENT, Arc::new(SessionManager::new())),
    )
    .await;
    let client = official_skills_client(server_addr, SERVER_TOKEN).await;
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let skills = client.list_all_skills().await.expect("skills/list");
        if skills.iter().any(|skill| skill.name() == "nession-claude") {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "never published");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    // Take the owner offline, then remove its registration.
    let _ = agent_handle.shutdown().await;
    let _ = linked.shutdown().await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    let deleted = remove_offline_agent(server_addr, CLUSTER_AGENT).await;
    assert_eq!(deleted["success"], true, "{deleted}");

    // The Skill is gone, and a cached file URI is refused rather than served.
    let skills = client.list_all_skills().await.expect("skills/list");
    assert!(
        !skills.iter().any(|skill| skill.name() == "nession-claude"),
        "deleting the contributor must revoke its published Skill"
    );
    let error = client
        .read_resource(ReadResourceRequestParams::new(
            "skill://nession-claude/SKILL.md",
        ))
        .await
        .expect_err("a revoked capability file must not be readable");
    assert_eq!(
        match error {
            rmcp::service::ServiceError::McpError(inner) => inner.code,
            other => panic!("unexpected error: {other:?}"),
        },
        rmcp::model::ErrorCode::INVALID_PARAMS
    );
    client.cancel().await.expect("cancel");
    server_task.abort();
}

/// SC-03: an offline contributor keeps its verified Skill published while its
/// registration remains.
#[tokio::test]
async fn an_offline_contributor_keeps_its_verified_skill() {
    let (server_addr, server_task, _db) = start_server_with_heartbeat(true, 1, 1).await;
    let (_agent_addr, agent_handle, linked) = start_linked_agent(
        server_addr,
        CLUSTER_AGENT,
        claude_providers(CLUSTER_AGENT, Arc::new(SessionManager::new())),
    )
    .await;
    let client = official_skills_client(server_addr, SERVER_TOKEN).await;
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let skills = client.list_all_skills().await.expect("skills/list");
        if skills.iter().any(|skill| skill.name() == "nession-claude") {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "never published");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    // Take the owning Agent offline; the heartbeat timeout marks it offline.
    let _ = agent_handle.shutdown().await;
    let _ = linked.shutdown().await;
    tokio::time::sleep(Duration::from_secs(3)).await;

    let skills = client.list_all_skills().await.expect("skills/list");
    let claude = skills
        .iter()
        .find(|skill| skill.name() == "nession-claude")
        .expect("an offline contributor keeps its verified package published");
    let entry = client
        .get_skill(GetSkillRequestParams::new(claude.uri.clone()))
        .await
        .expect("skills/get")
        .skill;
    assert_eq!(entry, *claude);
    client.cancel().await.expect("cancel");
    server_task.abort();
}

/// #4949 SC-07/08. Real transport hosts use one Agent endpoint and one mutation
/// lane. The conformance adapter is deterministic, so the input counter is
/// evidence of a duplicate side effect even when both routes report success.
#[tokio::test]
async fn coding_agent_routes_share_one_admission_and_receipt() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use nession_agent::coding_agent::{CodingAgentEndpoint, CodingAgentExtension};
    use nession_coding_agent::{
        protocol::{conversations::v2::WIRE as HISTORY_WIRE, submit::v1::WIRE as SUBMIT_WIRE},
        tools::CodingAgentTools,
        Binding, CancelOutcome, CancelTarget, ConversationRef, Discovery, EnterOutcome,
        EnterTarget, ExitOutcome, Freshness, GuardedRuntime, HistoryScope, HistoryScopeResolver,
        HistorySelector, HistorySnapshot, MessageSnapshot, ObservationSource, ProcessPresence,
        Provider, Refusal, RuntimeActivity, RuntimeObservation, RuntimeRef, SessionRef,
        SubmitOutcome, TerminalAdapter, TerminalInput,
    };
    use nession_protocol::contracts::session::v1::{
        SessionInputAction, SessionInputDelivery, SessionInputKey,
    };

    struct Input {
        target: RuntimeRef,
        writes: AtomicUsize,
    }

    #[async_trait::async_trait]
    impl TerminalInput for Input {
        async fn observe(&self, target: &SessionRef) -> Result<Discovery, Refusal> {
            if target != &self.target.target {
                return Ok(Discovery::Absent);
            }
            Ok(Discovery::Present {
                observation: Box::new(RuntimeObservation {
                    runtime_ref: self.target.clone(),
                    process: ProcessPresence::Running,
                    activity: RuntimeActivity::Idle,
                    waiting_reason: None,
                    native_turn_ref: None,
                    binding: Binding::Unbound,
                    observed_at: std::time::SystemTime::now().into(),
                    source: ObservationSource::TerminalFixture,
                    freshness: Freshness::Current,
                    control_mode: None,
                    recovery_hint: None,
                    control_transport: None,
                    delivery_guarantee: None,
                    binding_reason: None,
                    last_verified_conversation_ref: None,
                }),
            })
        }

        async fn write(
            &self,
            target: &GuardedRuntime,
            actions: Vec<SessionInputAction>,
        ) -> SessionInputDelivery {
            assert_eq!(target.runtime_ref, self.target);
            assert_eq!(
                actions,
                [
                    SessionInputAction::Text {
                        text: "literal & 'quoted'".into()
                    },
                    SessionInputAction::Key {
                        key: SessionInputKey::Enter
                    },
                ]
            );
            self.writes.fetch_add(1, Ordering::SeqCst);
            SessionInputDelivery::Applied
        }
    }

    fn inactive_conversation(scope: &HistoryScope) -> nession_coding_agent::ConversationSummary {
        nession_coding_agent::ConversationSummary {
            conversation_ref: ConversationRef {
                scope: scope.clone(),
                provider_conversation_id: "archived-thread".into(),
            },
            title: Some("Archived conversation".into()),
            cwd: None,
            created_at: None,
            last_activity_at: None,
            last_message_preview: None,
            activity: nession_coding_agent::Activity::Inactive,
        }
    }

    struct ScopedHistory;
    #[async_trait::async_trait]
    impl Provider for ScopedHistory {
        fn descriptor(&self) -> nession_coding_agent::ProviderDescriptor {
            nession_coding_agent::ProviderDescriptor {
                provider_id: "scoped-history".into(),
                display_name: "Scoped history fixture".into(),
            }
        }

        async fn conversations(&self, scope: &HistoryScope) -> Result<HistorySnapshot, Refusal> {
            Ok(nession_coding_agent::HistorySnapshot {
                generation: "fixture".into(),
                completeness: nession_coding_agent::Completeness::Complete,
                items: vec![inactive_conversation(scope)],
            })
        }

        async fn status(&self, _: &SessionRef) -> Result<Discovery, Refusal> {
            Err(Refusal::Unsupported)
        }

        async fn enter(&self, _: &EnterTarget) -> Result<EnterOutcome, Refusal> {
            Err(Refusal::Unsupported)
        }

        async fn submit(&self, _: &GuardedRuntime, _: &str) -> SubmitOutcome {
            SubmitOutcome::RefusedBeforeSend {
                reason: Refusal::Unsupported,
            }
        }

        async fn cancel(&self, _: &CancelTarget) -> Result<CancelOutcome, Refusal> {
            Err(Refusal::Unsupported)
        }

        async fn exit(&self, _: &GuardedRuntime) -> Result<ExitOutcome, Refusal> {
            Err(Refusal::Unsupported)
        }

        async fn messages(&self, target: &ConversationRef) -> Result<MessageSnapshot, Refusal> {
            let conversation = inactive_conversation(&target.scope);
            if conversation.conversation_ref != *target {
                return Err(Refusal::NotFound);
            }
            Ok(MessageSnapshot {
                generation: "fixture".into(),
                conversation,
                items: vec![nession_coding_agent::MessageRecord {
                    message_id: "archived-turn:item".into(),
                    kind: nession_coding_agent::MessageKind::Unknown,
                    created_at: None,
                    blocks: vec![nession_coding_agent::MessageBlock::Unknown {
                        native_kind: "fixture".into(),
                    }],
                    native_turn_ref: Some("archived-turn".into()),
                    native_item_ref: Some("item".into()),
                }],
                completeness: nession_coding_agent::Completeness::Partial,
            })
        }
    }

    struct FixtureScopes;

    #[async_trait::async_trait]
    impl HistoryScopeResolver for FixtureScopes {
        async fn resolve(
            &self,
            agent_id: &str,
            provider_id: &str,
            selector: HistorySelector<'_>,
        ) -> Result<HistoryScope, Refusal> {
            let storage_scope_id = match (provider_id, selector) {
                (
                    "scoped-history",
                    HistorySelector::Default | HistorySelector::Explicit("fixture-allowed"),
                ) => "fixture-allowed",
                ("generic-terminal", HistorySelector::Explicit("fixture")) => "fixture",
                _ => return Err(Refusal::Forbidden),
            };
            Ok(HistoryScope {
                agent_id: agent_id.into(),
                provider_id: provider_id.into(),
                storage_scope_id: storage_scope_id.into(),
            })
        }
    }

    let (server_addr, server_task, _db) = start_server_with_mcp(true).await;
    let dir = tempfile::tempdir().expect("temporary Agent data");
    let root = dir.path().to_string_lossy().into_owned();
    let tmux = Arc::new(SessionManager::new());
    let store = Arc::new(SessionMetadataStore::with_root(
        Arc::clone(&tmux),
        dir.path().join("sessions"),
    ));
    let name = unique_name("coding-agent-routes");
    tmux.create_session(&name, 96, 24, &root, &[])
        .await
        .expect("create fixture Session");
    let instance = tmux
        .session_instance_id(&name)
        .await
        .expect("Session incarnation");
    let input = Arc::new(Input {
        target: RuntimeRef {
            target: SessionRef {
                agent_id: AGENT_ID.into(),
                session: name.clone(),
            },
            session_instance_id: instance.clone(),
            runtime_instance_id: "fixture-runtime".into(),
            provider_id: "generic-terminal".into(),
        },
        writes: 0.into(),
    });
    let provider = TerminalAdapter::new(input.clone(), vec![SessionInputKey::Enter])
        .expect("valid terminal fixture");
    let mutations = nession_agent::execution::mutation_scheduler();
    let endpoint = Arc::new(
        CodingAgentEndpoint::new(
            AGENT_ID,
            Arc::clone(&tmux),
            Arc::clone(&mutations),
            [
                Arc::new(provider) as Arc<dyn Provider>,
                Arc::new(ScopedHistory),
            ],
            Arc::new(FixtureScopes),
        )
        .expect("common endpoint"),
    );
    let (resize, _updates) = nession_agent::server::ResizeReporter::new();
    let mut agent = AgentServer::new(
        "127.0.0.1:0",
        AGENT_ID,
        None,
        root.clone(),
        &root,
        AttachMode::Plain,
        AgentServerContext {
            resize,
            auth: Arc::new(P2pAuth::new(AGENT_TOKEN)),
            mutations: Arc::clone(&mutations),
            tmux: Arc::clone(&tmux),
            session_metadata: Arc::clone(&store),
            terminal_cols: 96,
            handshake_policy: Default::default(),
            #[cfg(unix)]
            discovery: None,
        },
    )
    .expect("Agent listener")
    .with_coding_agent(Arc::clone(&endpoint));
    let config = AgentConfig {
        mcp: McpConfig {
            enabled: true,
            ..Default::default()
        },
        ..Default::default()
    };
    agent
        .mount_mcp(
            &config,
            AGENT_TOKEN,
            vec![Arc::new(CodingAgentTools(endpoint.clone()))],
        )
        .expect("mount common MCP Tools");
    let catalog = agent.mcp_catalog().expect("MCP catalog");
    let context = agent.mcp_tool_context().expect("MCP context");
    let (sessions, service) = agent.session_runtime();
    let (agent_handle, agent_addr) = agent.start().await.expect("start Agent");
    let registry = ExtensionRegistry::new(
        AGENT_ID,
        vec![Box::new(CodingAgentExtension(endpoint))],
        nession_agent::protocol::served_descriptors().expect("core descriptors"),
    )
    .expect("extension registry");
    let client = ServerClient::new(
        format!("ws://{server_addr}"),
        SERVER_TOKEN,
        AGENT_ID,
        "fixture",
        "127.0.0.1",
        agent_addr.port(),
        None,
        vec![],
        None,
        AgentMetadata {
            tmux_version: "3.3".into(),
            os_version: "test".into(),
            nession_version: "1.2.0".into(),
            image_tag: "test".into(),
            architecture: String::new(),
            os: String::new(),
            variant: None,
        },
        Arc::clone(&tmux),
        root,
        Some(Arc::new(registry)),
        SecretString::new(AGENT_TOKEN),
        mutations,
    )
    .with_session_metadata(store)
    .with_session_runtime(sessions, service)
    .with_mcp_tools(catalog, context);
    let (central, _) = client.connect_and_run().await.expect("Agent registered");

    let routed_dir = tempfile::tempdir().expect("routed data");
    let mut routed = spawn_standalone(&write_routed_config(routed_dir.path(), server_addr)).await;
    let routed_addr = await_listen_addr(&mut routed.0).await;
    let direct_dir = tempfile::tempdir().expect("direct data");
    let mut direct = spawn_standalone(&write_direct_config(
        direct_dir.path(),
        server_addr,
        agent_addr,
    ))
    .await;
    let direct_addr = await_listen_addr(&mut direct.0).await;

    let args = json!({
        "agent_id": AGENT_ID, "session": name, "expected_session_instance_id": instance,
        "provider_id": "generic-terminal", "runtime_instance_id": "fixture-runtime",
        "operation_request_id": "same-attempt", "prompt": "literal & 'quoted'",
    });
    let mut wire = args.clone();
    wire["contract_version"] = json!(1);
    let expected = json!({ "contract_version": 1, "result": { "outcome": "input_dispatched" } });
    assert_eq!(
        websocket_call(
            agent_addr,
            "client.auth",
            AGENT_TOKEN,
            SUBMIT_WIRE,
            wire.clone()
        )
        .await,
        expected,
    );
    assert_eq!(
        server_call(server_addr, SUBMIT_WIRE, wire.clone()).await,
        expected
    );

    let history = json!({"agent_id": AGENT_ID, "provider_id": "scoped-history"});
    let mut history_wire = history.clone();
    history_wire["contract_version"] = json!(2);
    let mut stale_wire = wire.clone();
    stale_wire["expected_session_instance_id"] = json!("superseded");
    let unsupported = json!({"agent_id": AGENT_ID, "provider_id": "generic-terminal", "storage_scope_id": "fixture"});
    let mut unsupported_wire = unsupported.clone();
    unsupported_wire["contract_version"] = json!(2);

    let expected_history = websocket_call(
        agent_addr,
        "client.auth",
        AGENT_TOKEN,
        HISTORY_WIRE,
        history_wire.clone(),
    )
    .await;
    assert_eq!(expected_history["contract_version"], 2);
    assert_eq!(
        expected_history["result"]["items"][0]["activity"],
        "inactive"
    );
    assert_eq!(expected_history["result"]["completeness"], "complete");
    assert_eq!(
        server_call(server_addr, HISTORY_WIRE, history_wire).await,
        expected_history
    );
    let conversation = expected_history["result"]["items"][0]["conversation_ref"].clone();
    let messages = json!({"agent_id": AGENT_ID, "conversation_ref": conversation});
    let mut messages_wire = messages.clone();
    messages_wire["contract_version"] = json!(2);
    let messages_unit = nession_coding_agent::protocol::messages::v2::WIRE;
    let expected_messages = websocket_call(
        agent_addr,
        "client.auth",
        AGENT_TOKEN,
        messages_unit,
        messages_wire.clone(),
    )
    .await;
    assert_eq!(expected_messages["result"]["completeness"], "partial");
    assert_eq!(
        expected_messages["result"]["items"][0]["native_item_ref"],
        "item"
    );
    assert_eq!(
        server_call(server_addr, messages_unit, messages_wire).await,
        expected_messages
    );

    for (unit, payload, reason) in [
        (SUBMIT_WIRE, stale_wire, "conflict"),
        (HISTORY_WIRE, unsupported_wire, "unsupported"),
    ] {
        assert_eq!(
            websocket_call(
                agent_addr,
                "client.auth",
                AGENT_TOKEN,
                unit,
                payload.clone()
            )
            .await["error"],
            reason,
        );
        assert_eq!(
            server_call(server_addr, unit, payload).await["error"],
            reason
        );
    }
    let old_registry_unit = nession_coding_agent::protocol::providers::v1::WIRE;
    let old_registry = server_call(
        server_addr,
        old_registry_unit,
        json!({
            "agent_id": AGENT_ID, "session": name, "contract_version": 1,
        }),
    )
    .await;
    assert_eq!(old_registry["result"][0]["availability"], "unknown");
    assert_eq!(old_registry["result"][0]["capabilities"], json!([]));
    let registry = server_call(
        server_addr,
        old_registry_unit,
        json!({
            "agent_id": AGENT_ID, "contract_version": 2,
        }),
    )
    .await;
    assert_eq!(
        registry["result"][0],
        json!({
            "provider_id": "generic-terminal", "display_name": "Generic terminal",
        })
    );
    let old_history = server_call(
        server_addr,
        HISTORY_WIRE,
        json!({
            "agent_id": AGENT_ID, "provider_id": "scoped-history",
            "storage_scope_id": "fixture-allowed", "contract_version": 1,
        }),
    )
    .await;
    assert_eq!(old_history["contract_version"], 1);
    assert_eq!(old_history["result"], expected_history["result"]);
    let obsolete = server_call(
        server_addr,
        messages_unit,
        json!({
            "agent_id": AGENT_ID, "contract_version": 1,
            "target": {"target_kind": "runtime", "runtime_ref": input.target },
        }),
    )
    .await;
    assert_eq!(obsolete["error"], "unsupported");

    for (addr, token) in [
        (agent_addr, AGENT_TOKEN),
        (server_addr, SERVER_TOKEN),
        (routed_addr, MCP_TOKEN),
        (direct_addr, MCP_TOKEN),
    ] {
        let session = initialize_with(addr, token).await;
        let tools = tools_of(addr, token).await;
        let discovery = tools
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == "nession_coding_agent_list_providers")
            .expect("published discovery tool");
        assert_eq!(discovery["inputSchema"]["required"], json!(["agent_id"]));
        // Optional `session` enables bounded tmux-inherited readiness probing (#5899)
        // while keeping `agent_id` as the sole required argument.
        assert!(discovery["inputSchema"]["properties"]
            .get("session")
            .is_some());
        let registry_receipt = call_tool(
            addr,
            token,
            &session,
            "nession_coding_agent_list_providers",
            json!({"agent_id": AGENT_ID}),
        )
        .await;
        assert_eq!(registry_receipt["isError"], false, "{registry_receipt}");
        assert_eq!(
            registry_receipt["structuredContent"],
            json!({"result": registry["result"]})
        );
        let receipt = call_tool(
            addr,
            token,
            &session,
            "nession_coding_agent_submit",
            args.clone(),
        )
        .await;
        assert_eq!(receipt["isError"], false, "{receipt}");
        assert_eq!(
            receipt["structuredContent"],
            json!({ "result": expected["result"] })
        );
        let mut stale = args.clone();
        stale["expected_session_instance_id"] = json!("superseded");
        let receipt = call_tool(addr, token, &session, "nession_coding_agent_submit", stale).await;
        assert_eq!(receipt["isError"], true, "{receipt}");
        let stale_err = &text_of(&receipt)["error"];
        assert_eq!(stale_err["kind"], "conflict");
        assert_eq!(
            stale_err["reason"],
            "expected_session_instance_id_session_instance_mismatch"
        );
        assert_eq!(stale_err["field"], "expected_session_instance_id");
        assert_eq!(stale_err["condition"], "session_instance_mismatch");
        assert_eq!(stale_err["retryable"], true);
        assert!(stale_err["remediation"]
            .as_str()
            .is_some_and(|r| !r.is_empty()));

        let unsupported = call_tool(addr, token, &session, "nession_coding_agent_list_conversations",
            json!({"agent_id": AGENT_ID, "provider_id": "generic-terminal", "storage_scope_id": "fixture"})).await;
        assert_eq!(unsupported["isError"], true, "{unsupported}");
        assert_eq!(text_of(&unsupported)["error"]["reason"], "unsupported");

        let denied = call_tool(addr, token, &session, "nession_coding_agent_list_conversations",
            json!({"agent_id": AGENT_ID, "provider_id": "scoped-history", "storage_scope_id": "foreign"})).await;
        assert_eq!(denied["isError"], true, "{denied}");
        assert_eq!(text_of(&denied)["error"]["reason"], "forbidden");
        let allowed = call_tool(
            addr,
            token,
            &session,
            "nession_coding_agent_list_conversations",
            history.clone(),
        )
        .await;
        assert_eq!(allowed["isError"], false, "{allowed}");
        assert_eq!(
            allowed["structuredContent"],
            json!({"result": expected_history["result"]}),
        );
        let archived = call_tool(
            addr,
            token,
            &session,
            "nession_coding_agent_get_conversation",
            messages.clone(),
        )
        .await;
        assert_eq!(archived["isError"], false, "{archived}");
        assert_eq!(
            archived["structuredContent"],
            json!({"result": expected_messages["result"]}),
        );
    }

    let mut wrong = wire.clone();
    wrong["agent_id"] = json!("foreign");
    assert_eq!(
        websocket_call(agent_addr, "client.auth", AGENT_TOKEN, SUBMIT_WIRE, wrong).await["error"],
        "forbidden"
    );
    let mut stale = wire.clone();
    stale["runtime_instance_id"] = json!("superseded");
    assert_eq!(
        server_call(server_addr, SUBMIT_WIRE, stale).await["error"],
        "conflict"
    );
    let mut stale_binding = wire.clone();
    stale_binding["expected_conversation_ref"] = json!({
        "scope": {"agent_id": AGENT_ID, "provider_id": "generic-terminal", "storage_scope_id": "fixture"},
        "provider_conversation_id": "superseded",
    });
    assert_eq!(
        websocket_call(
            agent_addr,
            "client.auth",
            AGENT_TOKEN,
            SUBMIT_WIRE,
            stale_binding
        )
        .await["error"],
        "conflict"
    );
    let older = register_real_agent_with(
        server_addr,
        "older-coding-agent-fixture",
        Arc::clone(&tmux),
        Arc::new(SessionMetadataStore::with_root(
            Arc::clone(&tmux),
            dir.path().join("older"),
        )),
    )
    .await;
    let mut old_target = wire.clone();
    old_target["agent_id"] = json!("older-coding-agent-fixture");
    assert_eq!(
        server_call(server_addr, SUBMIT_WIRE, old_target).await["error"],
        "contract_not_supported"
    );
    older.shutdown().await.expect("disconnect older fixture");

    let mut unsupported_version = wire.clone();
    unsupported_version["contract_version"] = json!(3);
    assert_eq!(
        server_call(server_addr, SUBMIT_WIRE, unsupported_version).await["error"],
        "contract_not_supported"
    );
    wire["prompt"] = json!("different literal");
    assert_eq!(
        server_call(server_addr, SUBMIT_WIRE, wire).await["error"],
        "conflict"
    );
    assert_eq!(input.writes.load(Ordering::SeqCst), 1);

    tmux.kill_session(&name)
        .await
        .expect("remove fixture Session");
    terminate_and_wait(&mut direct.0).await;
    terminate_and_wait(&mut routed.0).await;
    central.shutdown().await.expect("disconnect Agent");
    agent_handle.shutdown().await.expect("stop Agent");
    server_task.abort();
}

/// The actual standalone executable serves the exact embedded HTML bytes
/// through its authenticated legacy MCP transport, including the content hash.
#[tokio::test]
async fn mcp_apps_packaged_standalone_binary_serves_manifest_bytes() {
    let (server_addr, server_task, _db) = start_server_with_mcp(false).await;
    let dir = tempfile::tempdir().expect("standalone config");
    let mut standalone = spawn_standalone(&write_routed_config(dir.path(), server_addr)).await;
    let addr = await_listen_addr(&mut standalone.0).await;
    let init = json!({
        "jsonrpc":"2.0","id":1,"method":"initialize",
        "params":{"protocolVersion":"2025-03-26","clientInfo":{"name":"apps-host","version":"1"},
        "capabilities":{"extensions":{"io.modelcontextprotocol/ui":{"mimeTypes":["text/html;profile=mcp-app"]}}}}
    });
    let reply = send(addr, "POST", Some(MCP_TOKEN), None, &init.to_string())
        .await
        .expect("initialize standalone");
    assert_eq!(reply.status, 200);
    let session = reply.header("Mcp-Session-Id").expect("session");
    let ready = send(
        addr,
        "POST",
        Some(MCP_TOKEN),
        Some(session),
        &json!({"jsonrpc":"2.0","method":"notifications/initialized"}).to_string(),
    )
    .await
    .expect("ready");
    assert_eq!(ready.status, 202);
    let list = send(
        addr,
        "POST",
        Some(MCP_TOKEN),
        Some(session),
        &json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}).to_string(),
    )
    .await
    .expect("tools/list")
    .json();
    let apps: Vec<_> = list["result"]["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .filter_map(|tool| tool["_meta"]["ui"]["resourceUri"].as_str())
        .collect();
    let path = option_env!("NESSION_MCP_APPS_DIR");
    assert_eq!(apps.len(), if path.is_some() { 3 } else { 0 });
    if let Some(path) = path {
        let manifest: Value = serde_json::from_slice(
            &std::fs::read(Path::new(path).join("manifest.json")).expect("manifest"),
        )
        .expect("parsed manifest");
        assert_eq!(manifest["entries"].as_array().expect("entries").len(), 7);
        for entry in manifest["entries"].as_array().expect("entries") {
            let uri = format!(
                "{}?sha256={}",
                entry["uri"].as_str().expect("base URI"),
                entry["sha256"].as_str().expect("digest")
            );
            // This fixture has no Chrome contributor. Its packaged resources
            // remain readable without advertising tools unavailable on the node.
            if !uri.starts_with("ui://nession/chrome-") {
                assert!(apps.contains(&uri.as_str()));
            }
            let read = send(
                addr,
                "POST",
                Some(MCP_TOKEN),
                Some(session),
                &json!({
                    "jsonrpc":"2.0","id":3,"method":"resources/read","params":{"uri":uri}
                })
                .to_string(),
            )
            .await
            .expect("resource read")
            .json();
            let content = &read["result"]["contents"][0];
            assert_eq!(content["mimeType"], "text/html;profile=mcp-app");
            let expected = std::fs::read_to_string(
                Path::new(path).join(entry["file"].as_str().expect("file")),
            )
            .expect("built resource");
            assert_eq!(content["text"].as_str(), Some(expected.as_str()));
        }
    }
    server_task.abort();
}

/// `#5521`: Server-relayed `nession_chrome_screenshot` must preserve the native
/// MCP `image` content block across Agent -> Server -> Server-embedded MCP and
/// Standalone `nession-mcp`, keep `image_b64` out of `structuredContent`, and
/// fail closed on disallowed MIME types, oversized images, and error replies.
#[tokio::test]
async fn relayed_chrome_screenshot_preserves_native_image_block_and_enforces_bounds() {
    use base64::Engine as _;
    use nession_protocol::contracts::mcp::v1::MAX_TOOL_IMAGE_BYTES;

    let (server_addr, server_task, _db) = start_server_with_mcp(true).await;

    let png_bytes =
        include_bytes!("../../../nession-mcp/tests/integration/fixtures/chrome-screenshot.png");
    let png_b64 = base64::engine::general_purpose::STANDARD.encode(png_bytes);
    let secret_b64 = base64::engine::general_purpose::STANDARD.encode(b"private-tab-pixels");
    let svg_b64 = base64::engine::general_purpose::STANDARD.encode(b"<svg onload=alert(1)/>");
    let oversized_b64 =
        base64::engine::general_purpose::STANDARD.encode(vec![0u8; MAX_TOOL_IMAGE_BYTES + 1]);

    let approved_descriptor = nession_mcp::canonical::CanonicalOwnerCatalog::builtin()
        .expect("builtin canonical catalog")
        .tool("nession_chrome_screenshot")
        .expect("nession_chrome_screenshot must be in canonical catalog")
        .descriptor
        .clone();
    let manifest = json!({
        "manifest_version": 1,
        "tools": [approved_descriptor]
    });

    // Connect a fixture Agent advertising `nession_chrome_screenshot`.
    let (ws_stream, _) = tokio_tungstenite::connect_async(format!("ws://{server_addr}"))
        .await
        .expect("agent ws connect");
    let (mut sink, mut stream) = ws_stream.split();
    let register = json!({
        "msg_type": "server.agent.register",
        "id": "reg-chrome-shot",
        "timestamp": 0,
        "payload": {
            "agent_id": CLUSTER_AGENT,
            "hostname": "chrome-host",
            "ip_address": "127.0.0.1",
            "port": 19999,
            "auth_token": SERVER_TOKEN,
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
        .expect("send register");
    loop {
        let frame = tokio::time::timeout(Duration::from_secs(5), stream.next())
            .await
            .expect("register ack timeout")
            .expect("register ack")
            .expect("register ack frame");
        let parsed: Value = serde_json::from_str(frame.to_text().expect("text")).expect("json");
        if parsed["msg_type"] == "server.agent.register" {
            assert_eq!(parsed["payload"]["status"], "accepted", "{parsed}");
            break;
        }
    }

    let png_b64_task = png_b64.clone();
    let secret_b64_task = secret_b64.clone();
    let svg_b64_task = svg_b64.clone();
    let oversized_b64_task = oversized_b64.clone();
    let png_len = png_bytes.len();
    let agent_task = tokio::spawn(async move {
        let mut heartbeat = tokio::time::interval(Duration::from_millis(500));
        loop {
            tokio::select! {
                frame = stream.next() => {
                    let Some(Ok(frame)) = frame else { break };
                    let Ok(text) = frame.to_text() else { continue };
                    let Ok(parsed) = serde_json::from_str::<Value>(text) else { continue };
                    let Some(request_id) = parsed["payload"]["request_id"].as_str() else { continue };
                    let command = parsed["msg_type"].as_str().unwrap_or_default().to_string();
                    if command != "agent.mcp.tool.call" {
                        continue;
                    }
                    let tab_id = parsed["payload"]["arguments"]["tab_id"]
                        .as_str()
                        .unwrap_or_default();
                    let mut payload = match tab_id {
                        "tab-ok" | "tab-metadata-only" => json!({
                            "request_id": request_id,
                            "command": command,
                            "success": true,
                            "result": {
                                "outcome": "ok",
                                "agent_id": CLUSTER_AGENT,
                                "handle": {
                                    "chrome_id": "chrome-1",
                                    "instance_id": "inst-1",
                                    "tab_id": tab_id
                                },
                                "document_epoch": 1,
                                "url": "https://example.com/",
                                "origin": "https://example.com",
                                "mime_type": "image/png",
                                "width_px": 120,
                                "height_px": 80,
                                "byte_length": png_len
                            },
                            "content": [{
                                "type": "image",
                                "data": png_b64_task,
                                "mime_type": "image/png"
                            }]
                        }),
                        "tab-unauthorized" => json!({
                            "request_id": request_id,
                            "command": command,
                            "success": false,
                            "content": [{
                                "type": "image",
                                "data": secret_b64_task,
                                "mime_type": "image/png"
                            }],
                            "error": {
                                "kind": "not_found",
                                "message": "tab is not authorized"
                            }
                        }),
                        "tab-bad-mime" => json!({
                            "request_id": request_id,
                            "command": command,
                            "success": true,
                            "result": {
                                "outcome": "ok",
                                "agent_id": CLUSTER_AGENT,
                                "handle": {
                                    "chrome_id": "chrome-1",
                                    "instance_id": "inst-1",
                                    "tab_id": "tab-bad-mime"
                                },
                                "document_epoch": 1,
                                "url": "https://example.com/",
                                "origin": "https://example.com",
                                "mime_type": "image/svg+xml",
                                "width_px": 10,
                                "height_px": 10,
                                "byte_length": 22
                            },
                            "content": [{
                                "type": "image",
                                "data": svg_b64_task,
                                "mime_type": "image/svg+xml"
                            }]
                        }),
                        "tab-oversized" => json!({
                            "request_id": request_id,
                            "command": command,
                            "success": true,
                            "result": {
                                "outcome": "ok",
                                "agent_id": CLUSTER_AGENT,
                                "handle": {
                                    "chrome_id": "chrome-1",
                                    "instance_id": "inst-1",
                                    "tab_id": "tab-oversized"
                                },
                                "document_epoch": 1,
                                "url": "https://example.com/",
                                "origin": "https://example.com",
                                "mime_type": "image/png",
                                "width_px": 4096,
                                "height_px": 4096,
                                "byte_length": MAX_TOOL_IMAGE_BYTES + 1
                            },
                            "content": [{
                                "type": "image",
                                "data": oversized_b64_task,
                                "mime_type": "image/png"
                            }]
                        }),
                        _ => json!({
                            "request_id": request_id,
                            "command": command,
                            "success": false,
                            "error": { "kind": "not_found", "message": "unknown tab" }
                        }),
                    };
                    if tab_id == "tab-metadata-only" {
                        payload.as_object_mut().expect("reply").remove("content");
                    }
                    let response = json!({
                        "msg_type": "server.agent.command-response",
                        "id": format!("response-{request_id}"),
                        "timestamp": 0,
                        "payload": payload
                    });
                    if sink.send(WsMessage::Text(response.to_string())).await.is_err() {
                        break;
                    }
                }
                _ = heartbeat.tick() => {
                    let beat = json!({
                        "msg_type": "control.heartbeat",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": 0,
                        "payload": {
                            "agent_id": CLUSTER_AGENT,
                            "status": "online",
                            "session_count": 0,
                            "active_sessions": 0,
                            "metadata": { "uptime_seconds": 0, "load_average": [0.0, 0.0, 0.0] }
                        }
                    });
                    if sink.send(WsMessage::Text(beat.to_string())).await.is_err() {
                        break;
                    }
                }
            }
        }
    });

    // Wait for Server to advertise the tool, then launch standalone nession-mcp.
    let dir = tempfile::tempdir().expect("tempdir");
    let config_path = write_routed_config(dir.path(), server_addr);
    let mut standalone = spawn_standalone(&config_path).await;
    let standalone_addr = await_listen_addr(&mut standalone.0).await;

    let server_session = initialize_with(server_addr, SERVER_TOKEN).await;
    let standalone_session = initialize_with(standalone_addr, MCP_TOKEN).await;

    for (label, addr, token, session) in [
        (
            "server-embedded",
            server_addr,
            SERVER_TOKEN,
            server_session.as_str(),
        ),
        (
            "standalone-relayed",
            standalone_addr,
            MCP_TOKEN,
            standalone_session.as_str(),
        ),
    ] {
        // 1. Positive case: native MCP image block preserved, no image_b64 in structuredContent.
        let ok = call_tool(
            addr,
            token,
            session,
            "nession_chrome_screenshot",
            json!({
                "agent_id": CLUSTER_AGENT,
                "chrome_id": "chrome-1",
                "expected_instance_id": "inst-1",
                "tab_id": "tab-ok"
            }),
        )
        .await;
        assert_eq!(ok["isError"], false, "{label}: {ok}");
        assert!(
            ok["structuredContent"].get("image_b64").is_none(),
            "{label}: image_b64 must never enter structuredContent: {ok}"
        );
        assert_eq!(ok["structuredContent"]["mime_type"], "image/png", "{label}");
        assert_eq!(ok["structuredContent"]["byte_length"], png_len, "{label}");
        let blocks = ok["content"].as_array().expect("content blocks");
        assert_eq!(
            blocks.len(),
            2,
            "{label}: expected text + image blocks: {ok}"
        );
        assert_eq!(blocks[0]["type"], "text", "{label}");
        assert!(
            !blocks[0]["text"]
                .as_str()
                .unwrap_or_default()
                .contains("image_b64"),
            "{label}: text projection must not contain image_b64"
        );
        assert_eq!(
            blocks[1]["type"], "image",
            "{label}: expected native image block: {ok}"
        );
        assert_eq!(blocks[1]["mimeType"], "image/png", "{label}");
        assert_eq!(blocks[1]["data"], png_b64, "{label}");

        let missing = call_tool(
            addr,
            token,
            session,
            "nession_chrome_screenshot",
            json!({"agent_id": CLUSTER_AGENT, "chrome_id": "chrome-1",
                "expected_instance_id": "inst-1", "tab_id": "tab-metadata-only"}),
        )
        .await;
        assert_eq!(missing["isError"], true, "{label}");
        assert!(missing["structuredContent"].is_null(), "{label}");

        // 2. Error/privacy negative case: unauthorized tab never leaks image bytes or structuredContent.
        let denied = call_tool(
            addr,
            token,
            session,
            "nession_chrome_screenshot",
            json!({
                "agent_id": CLUSTER_AGENT,
                "chrome_id": "chrome-1",
                "expected_instance_id": "inst-1",
                "tab_id": "tab-unauthorized"
            }),
        )
        .await;
        assert_eq!(denied["isError"], true, "{label}: {denied}");
        assert!(
            denied.get("structuredContent").is_none() || denied["structuredContent"].is_null(),
            "{label}: error must not carry structuredContent: {denied}"
        );
        let denied_blocks = denied["content"].as_array().expect("denied blocks");
        assert!(
            denied_blocks.iter().all(|b| b["type"] != "image"),
            "{label}: error reply must never include an image block: {denied}"
        );
        assert!(
            !denied.to_string().contains(&secret_b64),
            "{label}: error reply must never leak image bytes: {denied}"
        );

        // 3. Disallowed MIME negative case: fails closed with backend error and no image block.
        let bad_mime = call_tool(
            addr,
            token,
            session,
            "nession_chrome_screenshot",
            json!({
                "agent_id": CLUSTER_AGENT,
                "chrome_id": "chrome-1",
                "expected_instance_id": "inst-1",
                "tab_id": "tab-bad-mime"
            }),
        )
        .await;
        assert_eq!(bad_mime["isError"], true, "{label}: {bad_mime}");
        assert_eq!(text_of(&bad_mime)["error"]["kind"], "backend", "{label}");
        assert!(
            bad_mime["content"]
                .as_array()
                .expect("blocks")
                .iter()
                .all(|b| b["type"] != "image"),
            "{label}: disallowed MIME must not pass through: {bad_mime}"
        );

        // 4. Oversized image negative case: fails closed with backend error and no image block.
        let oversized = call_tool(
            addr,
            token,
            session,
            "nession_chrome_screenshot",
            json!({
                "agent_id": CLUSTER_AGENT,
                "chrome_id": "chrome-1",
                "expected_instance_id": "inst-1",
                "tab_id": "tab-oversized"
            }),
        )
        .await;
        assert_eq!(oversized["isError"], true, "{label}: {oversized}");
        assert_eq!(text_of(&oversized)["error"]["kind"], "backend", "{label}");
        assert!(
            oversized["content"]
                .as_array()
                .expect("blocks")
                .iter()
                .all(|b| b["type"] != "image"),
            "{label}: oversized image must not pass through: {oversized}"
        );
    }

    let _ = standalone.0.kill();
    agent_task.abort();
    server_task.abort();
}

/// `#5542`: standalone `nession-mcp` advertises `capabilities.tools.listChanged=true`
/// and emits `notifications/tools/list_changed` when `spawn_skill_refresh` dynamically
/// reconciles a 36 -> 59 tool catalog expansion (adding the 23 Chrome tools).
#[tokio::test]
async fn standalone_dynamic_37_to_60_chrome_discovery_notifies_list_changed_and_updates_tools_list()
{
    let (server_addr, server_task, _db) = start_server_with_heartbeat(true, 1, 1).await;

    // 1. Register an Agent with the 13 real canonical non-Chrome extension tools
    //    (Claude + Coding Agent: 23 baseline + 13 contributed tools).
    let canonical = nession_mcp::canonical::CanonicalOwnerCatalog::builtin()
        .expect("builtin canonical catalog");
    let baseline_ext: Vec<Value> = canonical
        .tools()
        .filter(|t| !t.descriptor.name.starts_with("nession_chrome_"))
        .map(|t| serde_json::to_value(&t.descriptor).expect("descriptor JSON"))
        .collect();
    assert_eq!(baseline_ext.len(), 15);
    let (baseline_agent, _) = register_extension_agent(
        server_addr,
        "baseline-ext-agent",
        json!({ "manifest_version": 1, "tools": baseline_ext }),
    )
    .await;

    // Start standalone nession-mcp with bounded 10s refresh interval while only 36 tools exist.
    let dir = tempfile::tempdir().expect("tempdir");
    let config_path = write_routed_config_with_refresh(dir.path(), server_addr, 10);
    let mut standalone = spawn_standalone(&config_path).await;
    let standalone_addr = await_listen_addr(&mut standalone.0).await;
    let uri = format!("http://{standalone_addr}/mcp");

    // 2. Connect a legacy stateful client; verify listChanged=true and 36 initial tools.
    let (changed_tx, mut changed_rx) = tokio::sync::mpsc::unbounded_channel();
    let legacy = ToolListWatcher {
        changed: changed_tx,
    }
    .serve_with_lifecycle(
        StreamableHttpClientTransport::from_config(
            StreamableHttpClientTransportConfig::with_uri(uri.clone()).auth_header(MCP_TOKEN),
        ),
        ClientLifecycleMode::Initialize,
    )
    .await
    .expect("legacy client on standalone");

    let peer_info = legacy.peer_info().expect("server initialize info");
    assert_eq!(
        peer_info
            .capabilities
            .tools
            .as_ref()
            .and_then(|t| t.list_changed),
        Some(true),
        "standalone initialize must advertise capabilities.tools.listChanged=true (#5542)"
    );
    let first = legacy.list_tools(None).await.expect("initial tools/list");
    let first_rev = catalog_revision(&first);
    assert_eq!(first.tools.len(), 75);
    assert!(first.tools.iter().all(|t| !t.name.contains("chrome")));

    // 3. Dynamically register a Chrome-capable Agent with the 25 real canonical
    //    Chrome tools (+25 Chrome tools -> 77 total).
    let chrome_tools: Vec<Value> = canonical
        .tools()
        .filter(|t| t.descriptor.name.starts_with("nession_chrome_"))
        .map(|t| serde_json::to_value(&t.descriptor).expect("chrome descriptor JSON"))
        .collect();
    assert_eq!(chrome_tools.len(), 25);
    let (chrome_agent, _) = register_extension_agent(
        server_addr,
        CLUSTER_AGENT,
        json!({ "manifest_version": 1, "tools": chrome_tools }),
    )
    .await;

    // Standalone's spawn_skill_refresh reconciles the manifest and must emit
    // notifications/tools/list_changed to the already-connected legacy session.
    tokio::time::timeout(Duration::from_secs(20), changed_rx.recv())
        .await
        .expect("standalone must emit notifications/tools/list_changed on 40->64 transition")
        .expect("notification channel must remain open");

    let updated = legacy.list_tools(None).await.expect("updated tools/list");
    let updated_rev = catalog_revision(&updated);
    assert!(
        updated_rev > first_rev,
        "catalog revision must advance ({updated_rev} <= {first_rev})"
    );
    assert_eq!(updated.tools.len(), 100);
    assert_eq!(
        updated
            .tools
            .iter()
            .filter(|t| t.name.starts_with("nession_chrome_"))
            .count(),
        25
    );

    // 4. Fresh modern stateless client also observes all 64 tools and updated revision.
    let modern = ()
        .serve_with_lifecycle(
            StreamableHttpClientTransport::from_config(
                StreamableHttpClientTransportConfig::with_uri(uri).auth_header(MCP_TOKEN),
            ),
            ClientLifecycleMode::Discover {
                preferred_versions: vec![ProtocolVersion::V_2026_07_28],
            },
        )
        .await
        .expect("modern client on standalone");
    let modern_tools = modern.list_tools(None).await.expect("modern tools/list");
    assert_eq!(catalog_revision(&modern_tools), updated_rev);
    assert_eq!(modern_tools.tools.len(), 100);

    modern.cancel().await.expect("cancel modern");
    legacy.cancel().await.expect("cancel legacy");
    let _ = standalone.0.kill();
    chrome_agent.abort();
    baseline_agent.abort();
    server_task.abort();
}

/// Real isolated AGY 1.6.1 MCP -> Server -> Agent -> Service -> Provider
/// end-to-end acceptance test (#5620 SC-06).
#[cfg(unix)]
#[tokio::test]
#[ignore = "requires real installed agy binary and owner-authorized local auth (#5620 SC-06)"]
async fn sc06_real_agy_mcp_server_agent_service_provider_end_to_end() {
    use nession_agent::agy_session_host::{load_or_create_scope_key, AgySessionHost};
    use nession_agent::coding_agent::{CodingAgentEndpoint, CodingAgentExtension};
    use nession_agy::accounts::{
        AgyAccountStore, NATIVE_APP_DATA_DIR_ENV_KEY, NATIVE_GEMINI_DIR_ENV_KEY,
    };
    use nession_agy::agent::{AgyAgentExtension, AGY_FORCE_FILE_TOKEN_STORAGE_ENV_KEY};
    use nession_agy::provider::{AgyProvider, AGY_PROVIDER_ID};
    use nession_agy::session_context::{AgySessionContext, AgySessionSnapshot};
    use nession_coding_agent::{tools::CodingAgentTools, Provider};
    use nession_common::extension::ExtensionContext;

    struct NullAgyContext;

    #[async_trait::async_trait]
    impl AgySessionContext for NullAgyContext {
        async fn session_snapshot(&self, _session_id: &str) -> Option<AgySessionSnapshot> {
            None
        }
    }

    let agy_bin = std::path::PathBuf::from(
        std::env::var("NESSION_TEST_AGY_BIN").expect("NESSION_TEST_AGY_BIN must be set"),
    );
    assert!(agy_bin.is_file(), "NESSION_TEST_AGY_BIN must exist");
    let bin_dir = agy_bin
        .parent()
        .expect("agy binary parent dir")
        .to_path_buf();
    let store_dir = std::path::PathBuf::from(
        std::env::var("NESSION_AGY_SC06_STORE_DIR")
            .expect("NESSION_AGY_SC06_STORE_DIR must be set"),
    );
    let account_alias =
        std::env::var("NESSION_AGY_SC06_ALIAS").unwrap_or_else(|_| "sc06-acceptance".to_string());

    let dir = tempfile::tempdir().expect("isolated tempdir");
    let iso_home = dir.path().join("iso-home");
    let work_dir = dir.path().join("work");
    let iso_gemini = dir.path().join("iso-gemini");
    let ext_data = dir.path().join("agy-ext-data");
    std::fs::create_dir_all(&iso_home).expect("mkdir iso-home");
    std::fs::create_dir_all(&work_dir).expect("mkdir work");
    std::fs::create_dir_all(&iso_gemini).expect("mkdir iso-gemini");
    std::fs::create_dir_all(&ext_data).expect("mkdir ext-data");
    let iso_gemini_canon = std::fs::canonicalize(&iso_gemini).expect("canonical iso-gemini");
    let iso_app_data = iso_gemini_canon.join("antigravity-cli");

    let account_store = AgyAccountStore::new(store_dir).expect("open enrolled AgyAccountStore");
    let _ = account_store
        .stage_verified_token_into_isolated_dir(&account_alias, &iso_app_data)
        .expect("stage verified file-backed token for enrolled SC-06 alias");

    let (server_addr, server_task, _db) = start_server_with_mcp(true).await;
    let tmux = Arc::new(SessionManager::new());
    let store = Arc::new(SessionMetadataStore::with_root(
        Arc::clone(&tmux),
        dir.path().join("sessions"),
    ));
    let sess_name = unique_name("agy-sc06-mcp");
    let path_val = format!(
        "{}:{}",
        bin_dir.to_string_lossy(),
        std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_string())
    );
    // Create isolated Session WITHOUT NESSION_AGY_CONTROL_MODE.
    tmux.create_session(
        &sess_name,
        100,
        30,
        &work_dir.to_string_lossy(),
        &[
            ("HOME".to_string(), iso_home.to_string_lossy().to_string()),
            ("PATH".to_string(), path_val),
            (
                NATIVE_GEMINI_DIR_ENV_KEY.to_string(),
                iso_gemini_canon.to_string_lossy().to_string(),
            ),
            (
                NATIVE_APP_DATA_DIR_ENV_KEY.to_string(),
                iso_app_data.to_string_lossy().to_string(),
            ),
            (
                AGY_FORCE_FILE_TOKEN_STORAGE_ENV_KEY.to_string(),
                "true".to_string(),
            ),
        ],
    )
    .await
    .expect("create isolated tmux session");
    for (k, v) in [
        (
            NATIVE_GEMINI_DIR_ENV_KEY,
            iso_gemini_canon.to_string_lossy().to_string(),
        ),
        (
            NATIVE_APP_DATA_DIR_ENV_KEY,
            iso_app_data.to_string_lossy().to_string(),
        ),
        (AGY_FORCE_FILE_TOKEN_STORAGE_ENV_KEY, "true".to_string()),
    ] {
        tmux.tmux_dep()
            .ops()
            .set_environment(&sess_name, k, &v)
            .await
            .expect("set isolated session env");
    }
    let instance_id = tmux
        .session_instance_id(&sess_name)
        .await
        .expect("session instance id");

    let key = load_or_create_scope_key(&dir.path().join("agy-scope-key")).expect("scope key");
    let agy_ext = Arc::new(AgyAgentExtension::with_extension_context(
        Arc::new(NullAgyContext),
        ExtensionContext::new("agy", ext_data),
    ));
    let host = Arc::new(AgySessionHost::new(Arc::clone(&tmux), agy_ext, Some(key)));
    let provider: Arc<dyn Provider> = Arc::new(AgyProvider::new(host.clone()));
    let mutations = nession_agent::execution::mutation_scheduler();
    let endpoint = Arc::new(
        CodingAgentEndpoint::new(
            AGENT_ID,
            Arc::clone(&tmux),
            Arc::clone(&mutations),
            [provider],
            host,
        )
        .expect("CodingAgentEndpoint"),
    );

    let root = work_dir.to_string_lossy().into_owned();
    let (resize, _updates) = nession_agent::server::ResizeReporter::new();
    let mut agent = AgentServer::new(
        "127.0.0.1:0",
        AGENT_ID,
        None,
        root.clone(),
        &root,
        AttachMode::Plain,
        AgentServerContext {
            resize,
            auth: Arc::new(P2pAuth::new(AGENT_TOKEN)),
            mutations: Arc::clone(&mutations),
            tmux: Arc::clone(&tmux),
            session_metadata: Arc::clone(&store),
            terminal_cols: 100,
            handshake_policy: Default::default(),
            #[cfg(unix)]
            discovery: None,
        },
    )
    .expect("Agent listener")
    .with_coding_agent(Arc::clone(&endpoint));
    let config = AgentConfig {
        mcp: McpConfig {
            enabled: true,
            ..Default::default()
        },
        ..Default::default()
    };
    agent
        .mount_mcp(
            &config,
            AGENT_TOKEN,
            vec![Arc::new(CodingAgentTools(endpoint.clone()))],
        )
        .expect("mount CodingAgentTools");
    let catalog = agent.mcp_catalog().expect("MCP catalog");
    let context = agent.mcp_tool_context().expect("MCP context");
    let (sessions, service) = agent.session_runtime();
    let (agent_handle, agent_addr) = agent.start().await.expect("start Agent");
    let registry = ExtensionRegistry::new(
        AGENT_ID,
        vec![Box::new(CodingAgentExtension(endpoint))],
        nession_agent::protocol::served_descriptors().expect("core descriptors"),
    )
    .expect("extension registry");
    let client = ServerClient::new(
        format!("ws://{server_addr}"),
        SERVER_TOKEN,
        AGENT_ID,
        "fixture-sc06",
        "127.0.0.1",
        agent_addr.port(),
        None,
        vec![],
        None,
        AgentMetadata {
            tmux_version: "3.3".into(),
            os_version: "test".into(),
            nession_version: "1.5.1".into(),
            image_tag: "test".into(),
            architecture: String::new(),
            os: String::new(),
            variant: None,
        },
        Arc::clone(&tmux),
        root,
        Some(Arc::new(registry)),
        SecretString::new(AGENT_TOKEN),
        mutations,
    )
    .with_session_metadata(store)
    .with_session_runtime(sessions, service)
    .with_mcp_tools(catalog, context);
    let (central, _) = client.connect_and_run().await.expect("Agent registered");

    // Drive full MCP -> Server -> Agent -> Service -> Provider lifecycle.
    let mcp_session = initialize_with(server_addr, SERVER_TOKEN).await;

    // 1. Enter(New) without any control mode env -> Entered with verified runtime + conversation.
    let enter_res = call_tool(
        server_addr,
        SERVER_TOKEN,
        &mcp_session,
        "nession_coding_agent_enter",
        json!({
            "agent_id": AGENT_ID,
            "session": sess_name,
            "expected_session_instance_id": instance_id,
            "provider_id": AGY_PROVIDER_ID,
            "mode": "new",
            "operation_request_id": "sc06-mcp-enter-1",
        }),
    )
    .await;
    assert_eq!(enter_res["isError"], false, "enter failed: {enter_res}");
    let enter_result = &enter_res["structuredContent"]["result"];
    assert_eq!(enter_result["outcome"], "entered");
    let runtime_instance_id = enter_result["runtime_ref"]["runtime_instance_id"]
        .as_str()
        .expect("runtime_instance_id")
        .to_string();
    let conversation_ref = enter_result["conversation_ref"].clone();
    let conv_id = conversation_ref["provider_conversation_id"]
        .as_str()
        .expect("provider_conversation_id")
        .to_string();

    // 2. Status reports Running / Idle / Verified binding / Provider source.
    let status_res = call_tool(
        server_addr,
        SERVER_TOKEN,
        &mcp_session,
        "nession_coding_agent_status",
        json!({
            "agent_id": AGENT_ID,
            "session": sess_name,
            "provider_id": AGY_PROVIDER_ID,
        }),
    )
    .await;
    assert_eq!(status_res["isError"], false, "status failed: {status_res}");
    let obs = &status_res["structuredContent"]["result"][0]["discovery"]["observation"];
    assert_eq!(obs["process"], "running");
    assert_eq!(obs["activity"], "idle");
    assert_eq!(obs["source"], "provider");
    assert_eq!(obs["binding"]["state"], "verified");
    assert_eq!(
        obs["binding"]["conversation_ref"]["provider_conversation_id"],
        conv_id
    );

    // 3. First submit via MCP -> Accepted or InputDispatched -> wait Idle -> readback response.
    let submit1 = call_tool(
        server_addr,
        SERVER_TOKEN,
        &mcp_session,
        "nession_coding_agent_submit",
        json!({
            "agent_id": AGENT_ID,
            "session": sess_name,
            "expected_session_instance_id": instance_id,
            "provider_id": AGY_PROVIDER_ID,
            "runtime_instance_id": runtime_instance_id,
            "expected_conversation_ref": conversation_ref,
            "operation_request_id": "sc06-mcp-submit-1",
            "prompt": "Reply with exactly the single token: NESSION_SC06_MCP_OK",
        }),
    )
    .await;
    assert_eq!(submit1["isError"], false, "submit1 failed: {submit1}");
    let submit1_outcome = submit1["structuredContent"]["result"]["outcome"]
        .as_str()
        .unwrap_or_default();
    assert!(
        matches!(submit1_outcome, "accepted" | "input_dispatched"),
        "unexpected submit1 outcome: {submit1}"
    );

    let mut idle_after_1 = false;
    for _ in 0..180 {
        let st = call_tool(
            server_addr,
            SERVER_TOKEN,
            &mcp_session,
            "nession_coding_agent_status",
            json!({
                "agent_id": AGENT_ID,
                "session": sess_name,
                "provider_id": AGY_PROVIDER_ID,
            }),
        )
        .await;
        if st["structuredContent"]["result"][0]["discovery"]["observation"]["activity"] == "idle" {
            idle_after_1 = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    assert!(idle_after_1, "turn 1 must return to idle");

    let conv_read = call_tool(
        server_addr,
        SERVER_TOKEN,
        &mcp_session,
        "nession_coding_agent_get_conversation",
        json!({
            "agent_id": AGENT_ID,
            "conversation_ref": conversation_ref,
            "limit": 50,
        }),
    )
    .await;
    assert_eq!(
        conv_read["isError"], false,
        "get_conversation failed: {conv_read}"
    );
    let items = conv_read["structuredContent"]["result"]["items"]
        .as_array()
        .expect("messages array");
    let saw_token = items.iter().any(|m| {
        m["kind"] == "assistant"
            && m["blocks"].as_array().is_some_and(|blocks| {
                blocks.iter().any(|b| {
                    b["text"]
                        .as_str()
                        .is_some_and(|t| t.contains("NESSION_SC06_MCP_OK"))
                })
            })
    });
    assert!(
        saw_token,
        "assistant response must contain NESSION_SC06_MCP_OK"
    );

    // 4. Second submit + native cancel via MCP.
    let submit2 = call_tool(
        server_addr,
        SERVER_TOKEN,
        &mcp_session,
        "nession_coding_agent_submit",
        json!({
            "agent_id": AGENT_ID,
            "session": sess_name,
            "expected_session_instance_id": instance_id,
            "provider_id": AGY_PROVIDER_ID,
            "runtime_instance_id": runtime_instance_id,
            "expected_conversation_ref": conversation_ref,
            "operation_request_id": "sc06-mcp-submit-2",
            "prompt": "Write a comprehensive 2000-word essay covering every decade of computing history from 1800 to 2026 in ten numbered sections.",
        }),
    )
    .await;
    assert_eq!(submit2["isError"], false, "submit2 failed: {submit2}");
    let turn_ref = match submit2["structuredContent"]["result"]["native_turn_ref"]
        .as_str()
        .map(str::to_string)
    {
        Some(tr) => Some(tr),
        None => {
            let st = call_tool(
                server_addr,
                SERVER_TOKEN,
                &mcp_session,
                "nession_coding_agent_status",
                json!({
                    "agent_id": AGENT_ID,
                    "session": sess_name,
                    "provider_id": AGY_PROVIDER_ID,
                }),
            )
            .await;
            st["structuredContent"]["result"][0]["discovery"]["observation"]["native_turn_ref"]
                .as_str()
                .map(str::to_string)
        }
    };
    let mut cancel_args = json!({
        "agent_id": AGENT_ID,
        "session": sess_name,
        "expected_session_instance_id": instance_id,
        "provider_id": AGY_PROVIDER_ID,
        "runtime_instance_id": runtime_instance_id,
        "expected_conversation_ref": conversation_ref,
        "operation_request_id": "sc06-mcp-cancel-2",
    });
    if let Some(tr) = turn_ref {
        cancel_args["expected_native_turn_ref"] = json!(tr);
    }
    let cancel_res = call_tool(
        server_addr,
        SERVER_TOKEN,
        &mcp_session,
        "nession_coding_agent_cancel",
        cancel_args,
    )
    .await;
    assert_eq!(cancel_res["isError"], false, "cancel failed: {cancel_res}");
    let cancel_outcome = cancel_res["structuredContent"]["result"]
        .as_str()
        .unwrap_or_default();
    assert!(
        matches!(cancel_outcome, "requested" | "confirmed"),
        "unexpected cancel outcome: {cancel_res}"
    );

    let mut idle_after_cancel = false;
    for _ in 0..80 {
        let st = call_tool(
            server_addr,
            SERVER_TOKEN,
            &mcp_session,
            "nession_coding_agent_status",
            json!({
                "agent_id": AGENT_ID,
                "session": sess_name,
                "provider_id": AGY_PROVIDER_ID,
            }),
        )
        .await;
        if st["structuredContent"]["result"][0]["discovery"]["observation"]["activity"] == "idle" {
            idle_after_cancel = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    assert!(
        idle_after_cancel,
        "runtime must return to idle after cancel"
    );

    // 5. Exit via MCP and verify clean Absent status.
    let exit_res = call_tool(
        server_addr,
        SERVER_TOKEN,
        &mcp_session,
        "nession_coding_agent_exit",
        json!({
            "agent_id": AGENT_ID,
            "session": sess_name,
            "expected_session_instance_id": instance_id,
            "provider_id": AGY_PROVIDER_ID,
            "runtime_instance_id": runtime_instance_id,
            "expected_conversation_ref": conversation_ref,
            "operation_request_id": "sc06-mcp-exit-1",
        }),
    )
    .await;
    assert_eq!(exit_res["isError"], false, "exit failed: {exit_res}");
    assert_eq!(exit_res["structuredContent"]["result"], "exited");

    let status_after = call_tool(
        server_addr,
        SERVER_TOKEN,
        &mcp_session,
        "nession_coding_agent_status",
        json!({
            "agent_id": AGENT_ID,
            "session": sess_name,
            "provider_id": AGY_PROVIDER_ID,
        }),
    )
    .await;
    assert_eq!(
        status_after["structuredContent"]["result"][0]["discovery"]["state"],
        "absent"
    );

    println!(
        "sc06-mcp-e2e conv_id={} messages={} submit1={} cancel={} exit=exited",
        conv_id,
        items.len(),
        submit1_outcome,
        cancel_outcome
    );

    let _ = tmux.kill_session(&sess_name).await;
    let _ = central.shutdown().await;
    let _ = agent_handle.shutdown().await;
    server_task.abort();
}

/// #5647 SC-02: Upgrading an Agent from a pre-MCP legacy config fixture
/// (no `[mcp]` table) enables embedded MCP with the persisted inbound token,
/// registers a validated MCP Tool manifest with compatible representative owner
/// tools, succeeds on Server-relayed `nession_claude_status` and
/// `nession_claude_get_conversation` via a qualified `agent_id:session_name`
/// selector, and preserves pre-existing tmux session instance IDs and pane root
/// PIDs across an Agent-only restart.
#[tokio::test]
async fn upgrade_from_legacy_config_enables_mcp_relays_claude_and_preserves_tmux_across_restart() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let config_path = tmp.path().join("agent-config.toml");
    // Legacy pre-MCP config fixture: no [mcp] section, empty inline agent_token.
    std::fs::write(
        &config_path,
        format!(
            r#"
agent_id = "legacy-upgrade-agent"
server_url = "ws://127.0.0.1:8443"
auth_token = "{SERVER_TOKEN}"
listen_address = "127.0.0.1:0"
"#
        ),
    )
    .expect("write legacy config");

    // Pre-existing persisted inbound token (0600 on Unix, >=16 bytes) from before upgrade.
    let persisted_token = "persisted-inbound-token-5647";
    let token_path = nession_agent::token::token_path(&config_path);
    std::fs::write(&token_path, format!("{persisted_token}\n")).expect("write persisted token");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&token_path, std::fs::Permissions::from_mode(0o600))
            .expect("chmod 600 token");
    }

    // Parse legacy config with upgraded AgentConfig and verify MCP defaults on.
    let raw_toml = std::fs::read_to_string(&config_path).expect("read legacy config");
    let parsed_config: AgentConfig = toml::from_str(&raw_toml).expect("parse legacy config");
    assert!(
        parsed_config.mcp.enabled,
        "legacy config without [mcp] must default to enabled = true"
    );
    let resolved_token =
        nession_agent::token::resolve_agent_token(&config_path, &parsed_config.agent_token)
            .expect("resolve persisted inbound token");
    assert_eq!(resolved_token.as_str(), persisted_token);

    // Start Server and create a pre-existing tmux session before Agent launch.
    let (server_addr, server_task, _db) = start_server_with_mcp(true).await;
    let tmux = Arc::new(SessionManager::new());
    let sess_name = unique_name("upgrade-5647");
    let work_dir = tmp.path().join("work");
    std::fs::create_dir_all(&work_dir).expect("work dir");
    tmux.create_session(&sess_name, 100, 30, &work_dir.to_string_lossy(), &[])
        .await
        .expect("create pre-existing tmux session");

    let instance_before = tmux
        .session_instance_id(&sess_name)
        .await
        .expect("instance id before restart");
    let pane_pid_before = tmux
        .list_panes()
        .await
        .expect("list panes before restart")
        .into_iter()
        .find(|pane| pane.session_name == sess_name)
        .and_then(|pane| pane.pane_pid)
        .expect("pane root pid before restart");

    let agent_id = parsed_config.agent_id.clone();
    let qualified_session = format!("{agent_id}:{sess_name}");

    // Helper to launch one Agent incarnation using the legacy config + persisted token.
    let spawn_agent = |tmux: Arc<SessionManager>,
                       config: AgentConfig,
                       token: String,
                       data_root: std::path::PathBuf| {
        let agent_id = config.agent_id.clone();
        let work_dir = work_dir.clone();
        async move {
            std::fs::create_dir_all(&data_root).expect("create agent data root");
            let store = Arc::new(SessionMetadataStore::with_root(
                Arc::clone(&tmux),
                data_root.join("sessions"),
            ));
            let data_dir = data_root.to_string_lossy().into_owned();
            let (resize, _resize_updates) = nession_agent::server::ResizeReporter::new();
            let mut server = AgentServer::new(
                "127.0.0.1:0",
                &agent_id,
                None,
                data_dir.clone(),
                data_dir.as_str(),
                AttachMode::Plain,
                AgentServerContext {
                    resize,
                    auth: Arc::new(P2pAuth::new(&token)),
                    mutations: nession_agent::execution::mutation_scheduler(),
                    tmux: Arc::clone(&tmux),
                    session_metadata: Arc::clone(&store),
                    terminal_cols: nession_common::config::DEFAULT_TERMINAL_COLS,
                    handshake_policy: Default::default(),
                    #[cfg(unix)]
                    discovery: None,
                },
            )
            .expect("agent server");
            let providers = claude_providers(&agent_id, Arc::clone(&tmux));
            server
                .mount_mcp(&config, &token, providers)
                .expect("mount MCP with persisted token");
            let catalog = server.mcp_catalog().expect("MCP catalog mounted");
            let tool_context = server.mcp_tool_context().expect("MCP tool context mounted");
            let (agent_handle, _addr) = server.start().await.expect("start agent server");

            let metadata = AgentMetadata {
                tmux_version: "3.3".to_string(),
                os_version: "test".to_string(),
                nession_version: env!("CARGO_PKG_VERSION").to_string(),
                image_tag: "test".to_string(),
                architecture: String::new(),
                os: String::new(),
                variant: None,
            };
            let registry = ExtensionRegistry::new(
                &agent_id,
                Vec::new(),
                nession_agent::protocol::served_descriptors().expect("served descriptors"),
            )
            .expect("extension registry");
            let client = ServerClient::new(
                format!("ws://{server_addr}"),
                SERVER_TOKEN,
                &agent_id,
                "upgrade-host",
                "127.0.0.1",
                19998,
                None,
                Vec::new(),
                None,
                metadata,
                Arc::clone(&tmux),
                work_dir.to_string_lossy().into_owned(),
                Some(Arc::new(registry)),
                SecretString::new(&token),
                nession_agent::execution::mutation_scheduler(),
            )
            .with_session_metadata(store)
            .with_mcp_tools(catalog, tool_context);
            let (linked, _interval) = client.connect_and_run().await.expect("register agent");
            (agent_handle, linked)
        }
    };

    // First incarnation: boot upgraded Agent against legacy config.
    let (agent_handle_1, linked_1) = spawn_agent(
        Arc::clone(&tmux),
        parsed_config.clone(),
        resolved_token.as_str().to_string(),
        tmp.path().join("agent-run-1"),
    )
    .await;

    // Wait for validated manifest registration with compatible representative owner tools.
    let mut rpc = nession_client::ClientConnection::connect(nession_client::ClientConfig::new(
        format!("ws://{server_addr}"),
        SERVER_TOKEN,
    ))
    .await
    .expect("connect rpc client");
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    loop {
        let listed = rpc.list_mcp_tools().await.expect("list_mcp_tools");
        if let Some(cap) = listed
            .capabilities
            .iter()
            .find(|c| c.agent_id == agent_id && c.manifest_valid)
        {
            let has_status = cap.tools.iter().any(|t| {
                t.name == "nession_claude_status"
                    && t.state
                        == nession_protocol::contracts::mcp::v1::McpToolCapabilityState::Compatible
            });
            let has_get = cap.tools.iter().any(|t| {
                t.name == "nession_claude_get_conversation"
                    && t.state
                        == nession_protocol::contracts::mcp::v1::McpToolCapabilityState::Compatible
            });
            if has_status && has_get {
                break;
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "upgraded Agent never registered validated manifest with compatible Claude tools"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // Verify Server-relayed nession_claude_status & nession_claude_get_conversation succeed.
    let mcp_session = initialize_with(server_addr, SERVER_TOKEN).await;
    let status_res = call_tool(
        server_addr,
        SERVER_TOKEN,
        &mcp_session,
        "nession_claude_status",
        json!({
            "agent_id": agent_id,
            "session_id": qualified_session,
        }),
    )
    .await;
    assert_eq!(
        status_res["isError"], false,
        "Server-relayed nession_claude_status must succeed: {status_res}"
    );
    assert_eq!(status_res["structuredContent"]["agent_id"], agent_id);
    assert_eq!(
        status_res["structuredContent"]["session_id"],
        qualified_session
    );

    let conv_res = call_tool(
        server_addr,
        SERVER_TOKEN,
        &mcp_session,
        "nession_claude_get_conversation",
        json!({
            "agent_id": agent_id,
            "session_id": qualified_session,
        }),
    )
    .await;
    assert_eq!(
        conv_res["isError"], false,
        "Server-relayed nession_claude_get_conversation must succeed: {conv_res}"
    );
    assert!(
        conv_res["structuredContent"]["state"].is_string(),
        "expected typed conversation state: {conv_res}"
    );

    // Agent-only restart: stop incarnation 1 and start incarnation 2 against the same tmux server.
    let _ = linked_1.shutdown().await;
    let _ = agent_handle_1.shutdown().await;
    tokio::time::sleep(Duration::from_millis(200)).await;

    let (agent_handle_2, linked_2) = spawn_agent(
        Arc::clone(&tmux),
        parsed_config,
        resolved_token.as_str().to_string(),
        tmp.path().join("agent-run-2"),
    )
    .await;
    tokio::time::sleep(Duration::from_millis(200)).await;

    // Verify pre-existing tmux session instance ID and pane root PID are unchanged.
    let instance_after = tmux
        .session_instance_id(&sess_name)
        .await
        .expect("instance id after restart");
    let pane_pid_after = tmux
        .list_panes()
        .await
        .expect("list panes after restart")
        .into_iter()
        .find(|pane| pane.session_name == sess_name)
        .and_then(|pane| pane.pane_pid)
        .expect("pane root pid after restart");
    assert_eq!(
        instance_after, instance_before,
        "pre-existing tmux session instance ID must survive Agent-only restart"
    );
    assert_eq!(
        pane_pid_after, pane_pid_before,
        "pre-existing tmux pane root PID must survive Agent-only restart"
    );

    // Verify Server-relayed Claude tools still succeed after Agent-only restart.
    let status_after = call_tool(
        server_addr,
        SERVER_TOKEN,
        &mcp_session,
        "nession_claude_status",
        json!({
            "agent_id": agent_id,
            "session_id": qualified_session,
        }),
    )
    .await;
    assert_eq!(
        status_after["isError"], false,
        "Server-relayed nession_claude_status after restart must succeed: {status_after}"
    );

    let conv_after = call_tool(
        server_addr,
        SERVER_TOKEN,
        &mcp_session,
        "nession_claude_get_conversation",
        json!({
            "agent_id": agent_id,
            "session_id": qualified_session,
        }),
    )
    .await;
    assert_eq!(
        conv_after["isError"], false,
        "Server-relayed nession_claude_get_conversation after restart must succeed: {conv_after}"
    );

    let _ = tmux.kill_session(&sess_name).await;
    let _ = linked_2.shutdown().await;
    let _ = agent_handle_2.shutdown().await;
    server_task.abort();
}

/// `#5677` SC-05: with the default 60s steady-state `skill_refresh_secs`,
/// standalone cold-boot backoff converges extension tools in well under 10s
/// when an Agent registers shortly after standalone startup.
#[tokio::test]
async fn standalone_cold_boot_converges_without_waiting_for_60s_poll() {
    let (server_addr, server_task, _db) = start_server_with_heartbeat(true, 1, 1).await;
    let dir = tempfile::tempdir().expect("tempdir");
    let config_path = write_routed_config_with_refresh(dir.path(), server_addr, 60);
    let mut standalone = spawn_standalone(&config_path).await;
    let standalone_addr = await_listen_addr(&mut standalone.0).await;
    let uri = format!("http://{standalone_addr}/mcp");

    let (changed_tx, mut changed_rx) = tokio::sync::mpsc::unbounded_channel();
    let legacy = ToolListWatcher {
        changed: changed_tx,
    }
    .serve_with_lifecycle(
        StreamableHttpClientTransport::from_config(
            StreamableHttpClientTransportConfig::with_uri(uri).auth_header(MCP_TOKEN),
        ),
        ClientLifecycleMode::Initialize,
    )
    .await
    .expect("legacy client on standalone");

    let initial = legacy.list_tools(None).await.expect("initial tools/list");
    assert_eq!(initial.tools.len(), 60);
    let initial_fp = initial
        .meta
        .as_ref()
        .and_then(|m| m.0.get("nession/catalogFingerprint"))
        .and_then(Value::as_str)
        .expect("initial fingerprint")
        .to_string();

    let (agent, _) = register_extension_agent(
        server_addr,
        CLUSTER_AGENT,
        extension_manifest("Cold-boot test tool.", 1),
    )
    .await;

    // Must converge via cold-boot backoff (1s, 2s, 4s, 8s) rather than 60s.
    tokio::time::timeout(Duration::from_secs(10), changed_rx.recv())
        .await
        .expect("cold-boot standalone must emit notifications/tools/list_changed well before 60s")
        .expect("channel open");

    let updated = legacy.list_tools(None).await.expect("updated tools/list");
    assert!(updated.tools.len() > 24);
    let updated_fp = updated
        .meta
        .as_ref()
        .and_then(|m| m.0.get("nession/catalogFingerprint"))
        .and_then(Value::as_str)
        .expect("updated fingerprint");
    assert_ne!(updated_fp, initial_fp);

    legacy.cancel().await.expect("cancel");
    let _ = standalone.0.kill();
    agent.abort();
    server_task.abort();
}
