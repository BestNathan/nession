//! #2811 — CLI attach route selection: advertised P2P candidates, then relay.
//!
//! The CLI default used to read only the legacy single `agent_address`, dial it
//! once, and give up. These tests own the route policy at its observable
//! boundary: a real Server, a real Agent listener and (for the relay cases) a
//! deterministic middlebox that refuses direct dials before forwarding the
//! Server's relay dial.
//!
//! The Agent and tmux are only touched when `NESSION_TMUX_SOCKET` names a
//! harness socket, the same rule the Agent's own tmux tests follow: the default
//! socket belongs to a developer's live agent, not to a test run.
//!
//! The same full-stack pieces also host the real-CLI PTY check for #4872
//! (`interactive_ctrl_d_pty`): one Server, one Agent, one isolated tmux
//! Session, and the actual `nession` binary under a PTY.

// Helpers here are test infrastructure. `clippy.toml` already allows
// `expect`/`unwrap`/indexing in tests (owner decision of 2026-08-21); Clippy's
// `#[test]`-only heuristic does not classify helper functions as tests, so the
// same owner-approved policy is stated for this module rather than contorting
// every fixture into `Result` plumbing.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures_util::{SinkExt, StreamExt};
use nession_agent::config::AttachMode as AgentAttachMode;
use nession_agent::connection::ServerClient;
use nession_agent::p2p_auth::P2pAuth;
use nession_agent::server::websocket::{AgentServer, AgentServerContext};
use nession_agent::session::metadata::SessionMetadataStore;
use nession_agent::sync::heartbeat::HeartbeatLoop;
use nession_agent::sync::session_watcher::SessionWatcher;
use nession_agent::tmux::manager::SessionManager;
use nession_cli::commands::sessions::attach::{resolve_attach_route, AttachPolicy};
use nession_client::{ClientConfig, ClientConnection};
use nession_common::config::ServerConfig;
use nession_protocol::contracts::agent::v1::{AgentAddress, AgentMetadata, NetworkType};
use nession_protocol::contracts::session::v1::ServerSessionListReply;
use nession_protocol::SecretString;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
use tokio_tungstenite::tungstenite::Message as WsMessage;

/// Set by `scripts/tmux-run-socket.sh` / the Acceptance Case. Without it a
/// tmux-backed test would land on the developer's live default socket.
const HARNESS_SOCKET_ENV: &str = "NESSION_TMUX_SOCKET";
const SERVER_TOKEN: &str = "test-token";

fn harness_socket() -> Option<String> {
    std::env::var(HARNESS_SOCKET_ENV).ok()
}

fn tmux_available() -> bool {
    // Through the Agent's chokepoint like every other tmux call; `-V` opens no
    // server, so this is harmless on any socket.
    nession_agent::tmux::cmd::global()
        .std()
        .arg("-V")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn unique_session_name(prefix: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("nession-2811-{prefix}-{nanos:016x}")
}

/// A port nothing is listening on. Bound then dropped, so the OS has assigned
/// it and will not hand it to a concurrent listener in this test's window.
fn unused_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .expect("bind an unused port")
        .local_addr()
        .expect("read the bound port")
        .port()
}

struct TestServer {
    addr: std::net::SocketAddr,
    _db: tempfile::TempDir,
    handle: JoinHandle<()>,
}

impl TestServer {
    async fn start() -> Self {
        let db_dir = tempfile::tempdir().expect("server database directory");
        let db_path = db_dir.path().join("server.db");
        let config = ServerConfig {
            listen_address: "127.0.0.1:0".to_string(),
            tls_cert_path: String::new(),
            tls_key_path: String::new(),
            auth_token: SERVER_TOKEN.to_string(),
            heartbeat_interval_secs: 10,
            heartbeat_timeout_secs: 30,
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
            db_path: db_path.to_string_lossy().into_owned(),
            ..Default::default()
        };
        let db = nession_server::db::Database::new(&config.db_path)
            .await
            .expect("open the server database");
        let mut server = nession_server::server::WebSocketServer::new(config, Arc::new(db))
            .await
            .expect("start the server");
        let addr = server.local_addr().expect("read the server address");
        let handle = tokio::spawn(async move {
            let _ = server
                .run(nession_common::readiness::Readiness::Unwatched)
                .await;
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        Self {
            addr,
            _db: db_dir,
            handle,
        }
    }

    fn url(&self) -> String {
        format!("ws://{}", self.addr)
    }
}

struct TestAgent {
    addr: std::net::SocketAddr,
    handle: nession_agent::server::ServerHandle,
    /// The durable inbound token this Agent's listener verifies (#3440), also
    /// what registration advertises to the Server for the attach reply.
    agent_token: String,
    mutations: nession_agent::execution::MutationLane,
    _tmp: tempfile::TempDir,
}

impl TestAgent {
    async fn start(agent_id: &str) -> Self {
        let tmp = tempfile::tempdir().expect("agent sandbox directory");
        let (resize, _resize_updates) = nession_agent::server::ResizeReporter::new();
        let agent_token = format!("{agent_id}-agent-token");
        let auth = Arc::new(P2pAuth::new(agent_token.as_str()));
        let mutations = nession_agent::execution::mutation_scheduler();
        let tmux = Arc::new(SessionManager::new());
        let server = AgentServer::new(
            "127.0.0.1:0",
            agent_id,
            None,
            "/tmp".to_string(),
            tmp.path().to_string_lossy().as_ref(),
            AgentAttachMode::Plain,
            AgentServerContext {
                resize,
                auth,
                mutations: Arc::clone(&mutations),
                tmux: Arc::clone(&tmux),
                session_metadata: Arc::new(SessionMetadataStore::with_root(
                    tmux,
                    tmp.path().join("sessions"),
                )),
                terminal_cols: nession_common::config::DEFAULT_TERMINAL_COLS,
                handshake_policy: Default::default(),
                #[cfg(unix)]
                discovery: None,
            },
        )
        .expect("build the agent listener");
        let (handle, addr) = server.start().await.expect("start the agent listener");
        Self {
            addr,
            handle,
            agent_token,
            mutations,
            _tmp: tmp,
        }
    }
}

/// Register the Agent with the central Server, carrying the test's advertised
/// addresses unchanged into the attach plan.
async fn register_agent(
    server: &TestServer,
    agent: &TestAgent,
    agent_id: &str,
    addresses: Vec<AgentAddress>,
) -> nession_agent::connection::ServerClientHandle {
    let client = ServerClient::new(
        server.url(),
        SERVER_TOKEN,
        agent_id,
        "test-host",
        "127.0.0.1",
        agent.addr.port(),
        None,
        addresses,
        None,
        AgentMetadata {
            tmux_version: "3.3".to_string(),
            os_version: "Linux".to_string(),
            nession_version: "0.1.0".to_string(),
            image_tag: "test".to_string(),
            architecture: String::new(),
            os: String::new(),
            variant: None,
        },
        Arc::new(SessionManager::new()),
        "/tmp".to_string(),
        Some(Arc::new(
            nession_agent::extension::ExtensionRegistry::new(
                agent_id,
                Vec::new(),
                nession_agent::protocol::served_descriptors().expect("agent protocol descriptors"),
            )
            .expect("agent extension registry"),
        )),
        SecretString::new(agent.agent_token.clone()),
        Arc::clone(&agent.mutations),
    );
    client
        .connect_and_run()
        .await
        .expect("register the agent with the server")
        .0
}

struct SyncHandles {
    heartbeat: nession_agent::sync::heartbeat::HeartbeatShutdownHandle,
    watcher: nession_agent::sync::session_watcher::SessionWatcherShutdownHandle,
}

fn start_sync(handle: &nession_agent::connection::ServerClientHandle) -> SyncHandles {
    let heartbeat = HeartbeatLoop::new(handle.clone(), Arc::new(SessionManager::new()), 1);
    let heartbeat_shutdown = heartbeat.shutdown_handle();
    tokio::spawn(async move {
        let _ = heartbeat.run().await;
    });
    let watcher = SessionWatcher::new(handle.clone(), Arc::new(SessionManager::new()), 1);
    let watcher_shutdown = watcher.shutdown_handle();
    tokio::spawn(async move {
        let _ = watcher.run().await;
    });
    SyncHandles {
        heartbeat: heartbeat_shutdown,
        watcher: watcher_shutdown,
    }
}

/// Poll the Server's own registry until it has discovered the tmux session.
async fn wait_for_session(client: &mut ClientConnection, session_id: &str) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Ok(ServerSessionListReply::Listed(list)) = client.list_sessions(None).await {
            if list.sessions.iter().any(|s| s.session_id == session_id) {
                return;
            }
        }
        assert!(
            Instant::now() < deadline,
            "the Server never discovered session {session_id}"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

async fn connect_client(server: &TestServer) -> ClientConnection {
    ClientConnection::connect(ClientConfig::new(server.url(), SERVER_TOKEN))
        .await
        .expect("authenticate with the server")
}

/// Read frames until the Agent answers the attach request with its `ok` reply.
async fn await_attach_ack(
    transport: &mut nession_cli::terminal::raw::WebSocketTransport,
    session_name: &str,
) {
    use nession_cli::terminal::TerminalTransport;
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "the Agent never acknowledged attach");
        let text = tokio::time::timeout(remaining, transport.recv_text())
            .await
            .expect("timed out waiting for the Agent's attach acknowledgement")
            .expect("read a terminal frame")
            .expect("the agent transport closed before acknowledging attach");
        let frame: serde_json::Value = serde_json::from_str(&text).expect("protocol frame");
        if frame["msg_type"] == "ok" {
            let named = frame["payload"]["session_name"].as_str();
            assert!(
                named.is_none() || named == Some(session_name),
                "the Agent acknowledged a different session: {frame}"
            );
            return;
        }
        if frame["msg_type"] == "error" {
            panic!("the Agent refused the attach: {frame}");
        }
    }
}

/// Send a shell command through the terminal transport and read its output.
async fn run_terminal_command(
    transport: &mut nession_cli::terminal::raw::WebSocketTransport,
    session_name: &str,
    marker: &str,
) {
    use base64::Engine;
    use nession_cli::terminal::{raw::build_terminal_input_message, TerminalTransport};

    transport
        .send_text(build_terminal_input_message(
            session_name,
            format!("echo {marker}\n").as_bytes(),
        ))
        .await
        .expect("send terminal input");

    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(
            !remaining.is_zero(),
            "the relay never produced terminal output containing {marker}"
        );
        let text = tokio::time::timeout(remaining, transport.recv_text())
            .await
            .expect("timed out waiting for terminal output")
            .expect("read a terminal frame")
            .expect("the relay closed before producing output");
        let frame: serde_json::Value = serde_json::from_str(&text).expect("protocol frame");
        if frame["msg_type"] != "agent.terminal.output" {
            continue;
        }
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(frame["payload"]["data"].as_str().unwrap_or(""))
            .unwrap_or_default();
        if String::from_utf8_lossy(&decoded).contains(marker) {
            return;
        }
    }
}

/// A TCP middlebox in front of the Agent. It refuses the first `fail_first`
/// upgrade attempts (the CLI's direct dials) and forwards everything after
/// that (the Server's relay dial). Deterministic because the CLI dials exactly
/// one candidate at a time, in plan order, before asking for the relay.
///
/// Only connections that send bytes count: the Server's address probe is a
/// bare TCP connect that sends nothing, and letting it consume a failure slot
/// would make the fixture depend on the probe's 30-second schedule.
struct DirectDialRefuser {
    addr: std::net::SocketAddr,
    hits: Arc<AtomicUsize>,
    handle: JoinHandle<()>,
}

async fn refuse_direct_dials(target: std::net::SocketAddr, fail_first: usize) -> DirectDialRefuser {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind the relay middlebox");
    let addr = listener.local_addr().expect("read the middlebox address");
    let hits = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&hits);
    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut client, _)) = listener.accept().await else {
                break;
            };
            let seen = Arc::clone(&seen);
            tokio::spawn(async move {
                // A WebSocket client writes its upgrade request immediately; a
                // TCP reachability probe writes nothing.
                let mut first = [0_u8; 1];
                let is_upgrade = matches!(
                    tokio::time::timeout(Duration::from_millis(500), client.peek(&mut first))
                        .await,
                    Ok(Ok(read)) if read > 0
                );
                if !is_upgrade {
                    drop(client);
                    return;
                }
                let count = seen.fetch_add(1, Ordering::SeqCst) + 1;
                if count <= fail_first {
                    drop(client);
                    return;
                }
                let Ok(mut upstream) = tokio::net::TcpStream::connect(target).await else {
                    drop(client);
                    return;
                };
                let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
            });
        }
    });
    DirectDialRefuser { addr, hits, handle }
}

/// A listener that completes the WebSocket upgrade, records the request URI
/// and the first frame (`client.auth`), then closes it — so a dial to it can
/// never succeed, but what the client presented is observable.
///
/// The URI and the frame are recorded separately because #3440 moved the
/// credential between them: the durable Agent Token must arrive on the
/// authenticated channel, never in a URL an access log would capture.
struct Tripwire {
    addr: std::net::SocketAddr,
    requests: Arc<Mutex<Vec<String>>>,
    /// `(msg_type, auth_token)` of the first frame each connection sent.
    auths: Arc<Mutex<Vec<(String, String)>>>,
    handle: JoinHandle<()>,
}

async fn start_tripwire() -> Tripwire {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind the tripwire");
    let addr = listener.local_addr().expect("read the tripwire address");
    let requests = Arc::new(Mutex::new(Vec::new()));
    let auths = Arc::new(Mutex::new(Vec::new()));
    let seen_requests = Arc::clone(&requests);
    let seen_auths = Arc::clone(&auths);
    let handle = tokio::spawn(async move {
        loop {
            let Ok((client, _)) = listener.accept().await else {
                break;
            };
            let seen_requests = Arc::clone(&seen_requests);
            let seen_auths = Arc::clone(&seen_auths);
            tokio::spawn(async move {
                // A bare TCP reachability probe sends no upgrade request and
                // is not a dial worth recording; the timeout returns it here.
                let uri = Arc::new(Mutex::new(None));
                let captured = Arc::clone(&uri);
                let handshake = tokio::time::timeout(
                    Duration::from_millis(500),
                    tokio_tungstenite::accept_hdr_async(
                        client,
                        move |request: &Request, response: Response| {
                            *captured.lock().expect("tripwire lock") =
                                Some(request.uri().to_string());
                            Ok(response)
                        },
                    ),
                )
                .await;
                let Ok(Ok(mut ws)) = handshake else {
                    return;
                };
                if let Some(uri) = uri.lock().expect("tripwire lock").take() {
                    seen_requests.lock().expect("tripwire lock").push(uri);
                }
                let frame = tokio::time::timeout(Duration::from_millis(500), ws.next()).await;
                if let Ok(Some(Ok(WsMessage::Text(text)))) = frame {
                    if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&text) {
                        let msg_type = parsed["msg_type"].as_str().unwrap_or_default().to_string();
                        let token = parsed["payload"]["auth_token"]
                            .as_str()
                            .unwrap_or_default()
                            .to_string();
                        seen_auths
                            .lock()
                            .expect("tripwire lock")
                            .push((msg_type, token));
                    }
                }
            });
        }
    });
    Tripwire {
        addr,
        requests,
        auths,
        handle,
    }
}

/// A minimal Server that answers `server.auth` and `server.session.attach` with
/// exactly the payloads a Case supplies. Only the credential-negative fixtures
/// need it: the real Server always mints a P2P credential, so the absence this
/// criterion forbids cannot be produced by it.
struct ScriptedServer {
    addr: std::net::SocketAddr,
    handle: JoinHandle<()>,
}

async fn start_scripted_server(
    p2p_payload: serde_json::Value,
    relay_payload: serde_json::Value,
) -> ScriptedServer {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind the scripted server");
    let addr = listener
        .local_addr()
        .expect("read the scripted server address");
    let handle = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let p2p = p2p_payload.clone();
            let relay = relay_payload.clone();
            tokio::spawn(async move {
                let Ok(ws) = tokio_tungstenite::accept_async(stream).await else {
                    return;
                };
                let (mut sink, mut stream) = ws.split();
                while let Some(Ok(WsMessage::Text(text))) = stream.next().await {
                    let Ok(request) = serde_json::from_str::<serde_json::Value>(&text) else {
                        continue;
                    };
                    let reply = match request["msg_type"].as_str() {
                        Some("server.auth") => serde_json::json!({
                            "status": "success",
                            "message": "",
                            "client_id": "scripted-client",
                        }),
                        Some("server.session.attach") => {
                            if request["payload"]["preferred_mode"] == "relay" {
                                relay.clone()
                            } else {
                                p2p.clone()
                            }
                        }
                        _ => continue,
                    };
                    let envelope = serde_json::json!({
                        "msg_type": request["msg_type"],
                        "id": request["id"],
                        "timestamp": 0,
                        "payload": reply,
                    });
                    if sink
                        .send(WsMessage::Text(envelope.to_string()))
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
            });
        }
    });
    ScriptedServer { addr, handle }
}

fn agent_address(url: &str, priority: i32) -> AgentAddress {
    AgentAddress {
        url: url.to_string(),
        label: None,
        network_type: NetworkType::Lan,
        priority,
        probe_url: None,
    }
}

#[tokio::test]
async fn sc01_auto_attach_uses_the_second_advertised_p2p_candidate() {
    let Some(_socket) = harness_socket() else {
        eprintln!("skipped: {HARNESS_SOCKET_ENV} not set (test-harness run only)");
        return;
    };
    if !tmux_available() {
        eprintln!("skipped: tmux not on PATH");
        return;
    }

    let agent_id = "sc01-agent";
    let session_name = unique_session_name("sc01");
    let tmux = SessionManager::new();
    tmux.create_session(&session_name, 80, 24, "/tmp", &[])
        .await
        .expect("create the tmux session");

    let server = TestServer::start().await;
    let agent = TestAgent::start(agent_id).await;
    let dead_url = format!("ws://127.0.0.1:{}/ws", unused_port());
    let live_url = format!("ws://{}/ws", agent.addr);
    let addresses = vec![agent_address(&dead_url, 1), agent_address(&live_url, 2)];
    let handle = register_agent(&server, &agent, agent_id, addresses).await;
    let sync = start_sync(&handle);

    let session_id = format!("{agent_id}:{session_name}");
    let mut client = connect_client(&server).await;
    wait_for_session(&mut client, &session_id).await;

    let route = resolve_attach_route(client, &session_id, AttachPolicy::Auto, 80, 24)
        .await
        .expect("auto attach should reach the live second candidate");
    assert!(
        !route.relay,
        "a P2P candidate was live; the relay was not needed"
    );
    assert_eq!(
        route.route, live_url,
        "the dial must have used the second advertised candidate"
    );

    let mut transport = route.transport;
    let attach = nession_client::attach_frame(&route.session_name, 80, 24);
    {
        use nession_cli::terminal::TerminalTransport;
        transport
            .send_text(serde_json::to_string(&attach).expect("attach frame"))
            .await
            .expect("send agent.attach");
    }
    await_attach_ack(&mut transport, &route.session_name).await;

    sync.heartbeat.shutdown().await.ok();
    sync.watcher.shutdown().await.ok();
    tmux.kill_session(&session_name).await.ok();
    handle.shutdown().await.ok();
    agent.handle.shutdown().await.ok();
    server.handle.abort();
}

#[tokio::test]
async fn sc02_auto_attach_falls_back_to_relay_when_every_direct_candidate_fails() {
    let Some(_socket) = harness_socket() else {
        eprintln!("skipped: {HARNESS_SOCKET_ENV} not set (test-harness run only)");
        return;
    };
    if !tmux_available() {
        eprintln!("skipped: tmux not on PATH");
        return;
    }

    let agent_id = "sc02-agent";
    let session_name = unique_session_name("sc02");
    let tmux = SessionManager::new();
    tmux.create_session(&session_name, 80, 24, "/tmp", &[])
        .await
        .expect("create the tmux session");

    let server = TestServer::start().await;
    let agent = TestAgent::start(agent_id).await;
    let proxy = refuse_direct_dials(agent.addr, 2).await;
    let first_url = format!("ws://{}/ws-a", proxy.addr);
    let second_url = format!("ws://{}/ws-b", proxy.addr);
    let addresses = vec![agent_address(&first_url, 1), agent_address(&second_url, 2)];
    let handle = register_agent(&server, &agent, agent_id, addresses).await;
    let sync = start_sync(&handle);

    let session_id = format!("{agent_id}:{session_name}");
    let mut client = connect_client(&server).await;
    wait_for_session(&mut client, &session_id).await;

    let route = resolve_attach_route(client, &session_id, AttachPolicy::Auto, 80, 24)
        .await
        .expect("auto attach should fall back to the relay");
    assert!(
        route.relay,
        "every direct dial failed, so the relay route was required"
    );
    assert_eq!(route.route, "relay");
    assert_eq!(
        proxy.hits.load(Ordering::SeqCst),
        3,
        "two refused direct dials, then the Server's relay dial"
    );

    let marker = format!("NESSON_2811_RELAY_{}", unique_session_name("marker"));
    let mut transport = route.transport;
    run_terminal_command(&mut transport, &route.session_name, &marker).await;

    sync.heartbeat.shutdown().await.ok();
    sync.watcher.shutdown().await.ok();
    tmux.kill_session(&session_name).await.ok();
    handle.shutdown().await.ok();
    agent.handle.shutdown().await.ok();
    server.handle.abort();
    proxy.handle.abort();
}

#[tokio::test]
async fn sc02_forced_p2p_reports_an_error_without_relay_fallback() {
    let Some(_socket) = harness_socket() else {
        eprintln!("skipped: {HARNESS_SOCKET_ENV} not set (test-harness run only)");
        return;
    };
    if !tmux_available() {
        eprintln!("skipped: tmux not on PATH");
        return;
    }

    let agent_id = "sc02-forced-p2p";
    let session_name = unique_session_name("sc02-p2p");
    let tmux = SessionManager::new();
    tmux.create_session(&session_name, 80, 24, "/tmp", &[])
        .await
        .expect("create the tmux session");

    let server = TestServer::start().await;
    let agent = TestAgent::start(agent_id).await;
    let proxy = refuse_direct_dials(agent.addr, 2).await;
    let addresses = vec![
        agent_address(&format!("ws://{}/ws-a", proxy.addr), 1),
        agent_address(&format!("ws://{}/ws-b", proxy.addr), 2),
    ];
    let handle = register_agent(&server, &agent, agent_id, addresses).await;
    let sync = start_sync(&handle);

    let session_id = format!("{agent_id}:{session_name}");
    let mut client = connect_client(&server).await;
    wait_for_session(&mut client, &session_id).await;

    let error = resolve_attach_route(client, &session_id, AttachPolicy::P2p, 80, 24)
        .await
        .err()
        .expect("forced P2P must fail rather than switch to the relay");
    let message = format!("{error:#}");
    assert!(
        message.contains("tried 2"),
        "the error must name both attempted candidates: {message}"
    );
    assert!(
        message.contains("relay fallback"),
        "the error must name the available recovery: {message}"
    );
    assert_eq!(
        proxy.hits.load(Ordering::SeqCst),
        2,
        "forced P2P must not request or dial the relay"
    );

    sync.heartbeat.shutdown().await.ok();
    sync.watcher.shutdown().await.ok();
    tmux.kill_session(&session_name).await.ok();
    handle.shutdown().await.ok();
    agent.handle.shutdown().await.ok();
    server.handle.abort();
    proxy.handle.abort();
}

#[tokio::test]
async fn sc02_forced_relay_does_not_attempt_p2p() {
    let Some(_socket) = harness_socket() else {
        eprintln!("skipped: {HARNESS_SOCKET_ENV} not set (test-harness run only)");
        return;
    };
    if !tmux_available() {
        eprintln!("skipped: tmux not on PATH");
        return;
    }

    let agent_id = "sc02-forced-relay";
    let session_name = unique_session_name("sc02-relay");
    let tmux = SessionManager::new();
    tmux.create_session(&session_name, 80, 24, "/tmp", &[])
        .await
        .expect("create the tmux session");

    let server = TestServer::start().await;
    let agent = TestAgent::start(agent_id).await;
    // #3584: one valid Relay endpoint makes this a route-policy assertion.
    // With two candidates, the Server may legitimately retry a second relay
    // URL after a failed first dial, which must not count as CLI P2P traffic.
    // Multi-candidate fallback has separate tests above; with one endpoint,
    // any extra WebSocket upgrade here is an unexpected direct client dial.
    let proxy = refuse_direct_dials(agent.addr, 0).await;
    let addresses = vec![agent_address(&format!("ws://{}/ws", proxy.addr), 1)];
    let handle = register_agent(&server, &agent, agent_id, addresses).await;
    let sync = start_sync(&handle);

    let session_id = format!("{agent_id}:{session_name}");
    let mut client = connect_client(&server).await;
    wait_for_session(&mut client, &session_id).await;

    let route = resolve_attach_route(client, &session_id, AttachPolicy::Relay, 80, 24)
        .await
        .expect("forced relay should establish through the Server");
    assert!(route.relay);
    assert_eq!(
        proxy.hits.load(Ordering::SeqCst),
        1,
        "single relay endpoint: one Server dial and no CLI P2P dial are permitted"
    );

    let marker = format!("NESSON_2811_FORCED_RELAY_{}", unique_session_name("marker"));
    let mut transport = route.transport;
    run_terminal_command(&mut transport, &route.session_name, &marker).await;

    sync.heartbeat.shutdown().await.ok();
    sync.watcher.shutdown().await.ok();
    tmux.kill_session(&session_name).await.ok();
    handle.shutdown().await.ok();
    agent.handle.shutdown().await.ok();
    server.handle.abort();
    proxy.handle.abort();
}

#[tokio::test]
async fn sc03_forced_p2p_without_a_credential_never_dials_the_agent() {
    let tripwire = start_tripwire().await;
    let tripwire_url = format!("ws://{}/ws", tripwire.addr);
    let p2p_payload = serde_json::json!({
        "status": "success",
        "mode": "p2p",
        "session_id": "fake-agent:dev",
        "session_name": "dev",
        "agent_address": tripwire_url,
        "addresses": [{
            "url": tripwire_url,
            "network_type": "lan",
            "priority": 1,
            "status": "unknown",
        }],
        // No `agent_token`: the negative fixture the real Server cannot
        // produce, because it resolves the Agent's durable token before
        // answering.
    });
    let relay_payload = serde_json::json!({
        "status": "error",
        "message": "relay unavailable in this fixture",
    });
    let server = start_scripted_server(p2p_payload, relay_payload).await;

    let client = ClientConnection::connect(ClientConfig::new(
        format!("ws://{}", server.addr),
        "scripted-token",
    ))
    .await
    .expect("authenticate with the scripted server");

    let error = resolve_attach_route(client, "fake-agent:dev", AttachPolicy::P2p, 80, 24)
        .await
        .err()
        .expect("a P2P plan without a Server-issued credential must not attach");
    let message = format!("{error:#}");
    assert!(
        message.contains("carried no Agent token"),
        "the error must name the missing Agent Token: {message}"
    );
    assert!(
        message.contains("no Agent was dialled"),
        "the error must state that no unauthenticated dial happened: {message}"
    );

    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        tripwire.requests.lock().expect("tripwire lock").is_empty(),
        "no Agent socket may be opened without the Server-issued credential"
    );

    // Auto records the failed direct route and still refuses to fabricate
    // success when the relay is unavailable too.
    let client = ClientConnection::connect(ClientConfig::new(
        format!("ws://{}", server.addr),
        "scripted-token",
    ))
    .await
    .expect("authenticate with the scripted server");
    let error = resolve_attach_route(client, "fake-agent:dev", AttachPolicy::Auto, 80, 24)
        .await
        .err()
        .expect("no usable route exists, so auto must fail rather than claim success");
    let message = format!("{error:#}");
    assert!(
        message.contains("carried no Agent token"),
        "the auto error must preserve the direct-route reason: {message}"
    );
    assert!(
        message.contains("relay unavailable in this fixture"),
        "the auto error must carry the Server's relay sentence: {message}"
    );

    server.handle.abort();
    tripwire.handle.abort();
}

#[tokio::test]
async fn sc03_auto_attach_reports_a_bounded_error_when_candidates_and_relay_fail() {
    let tripwire = start_tripwire().await;
    let tripwire_url = format!("ws://{}/ws", tripwire.addr);
    let malformed_url = "ws://[::not-a-host".to_string();
    let agent_token = "server-resolved-agent-token-2811";
    let p2p_payload = serde_json::json!({
        "status": "success",
        "mode": "p2p",
        "session_id": "fake-agent:dev",
        "session_name": "dev",
        "agent_address": tripwire_url,
        "addresses": [
            {
                "url": tripwire_url,
                "network_type": "lan",
                "priority": 1,
                "status": "unknown",
            },
            {
                "url": malformed_url,
                "network_type": "lan",
                "priority": 2,
                "status": "unknown",
            }
        ],
        "agent_token": agent_token,
    });
    let relay_payload = serde_json::json!({
        "status": "error",
        "message": "relay unavailable in this fixture",
    });
    let server = start_scripted_server(p2p_payload, relay_payload).await;

    let client = ClientConnection::connect(ClientConfig::new(
        format!("ws://{}", server.addr),
        "scripted-token",
    ))
    .await
    .expect("authenticate with the scripted server");

    let started = Instant::now();
    let error = resolve_attach_route(client, "fake-agent:dev", AttachPolicy::Auto, 80, 24)
        .await
        .err()
        .expect("every route is unusable, so auto must fail");
    let elapsed = started.elapsed();
    let message = format!("{error:#}");

    assert!(
        message.contains("tried 2"),
        "the bounded error must name both exhausted candidates: {message}"
    );
    assert!(
        message.contains("relay unavailable in this fixture"),
        "the bounded error must carry the Server's relay sentence: {message}"
    );
    assert!(
        elapsed < Duration::from_secs(15),
        "candidate exhaustion must be bounded, took {elapsed:?}"
    );

    let requests = tripwire.requests.lock().expect("tripwire lock").clone();
    assert_eq!(
        requests.len(),
        1,
        "the one reachable candidate must have been dialled once: {requests:?}"
    );
    assert!(
        !requests[0].contains("token=") && !requests[0].contains(agent_token),
        "the durable Agent Token must never ride the URL: {:?}",
        requests[0]
    );
    let auths = tripwire.auths.lock().expect("tripwire lock").clone();
    assert_eq!(
        auths.len(),
        1,
        "the dial must have presented exactly one authentication frame: {auths:?}"
    );
    assert_eq!(
        auths[0],
        ("client.auth".to_string(), agent_token.to_string()),
        "the dial must authenticate with the Server-resolved Agent Token"
    );

    server.handle.abort();
    tripwire.handle.abort();
}

/// #4872 SC-02: the real `nession sessions attach` binary under a real PTY
/// must consume interactive Ctrl+D before it reaches the remote PTY.
///
/// The harness is the same one the route tests use — a real Server, a real
/// Agent listener, and one isolated tmux Session on the harness socket — plus a
/// local PTY for the CLI's own stdin/stdout. The proof is deliberately
/// user-observable: after repeated Ctrl+D the CLI and the Session are still
/// alive, an ordinary command still executes on that same Session incarnation,
/// the documented detach key still ends the attach, and the Session survives
/// the detach. No production socket or Session is touched.
#[cfg(unix)]
mod interactive_ctrl_d_pty {
    use super::*;
    use std::io::{Read, Write};

    use portable_pty::{native_pty_system, Child, CommandBuilder, PtySize};

    /// The alternate-screen sequence crossterm emits after raw mode is on, so
    /// seeing it means the CLI is attached and about to read interactive keys.
    const RAW_MODE_READY: &str = "\x1b[?1049h";

    /// Kills and reaps the child even when an assertion unwinds, so a failed
    /// run leaves no attached CLI behind.
    struct CliProcess {
        child: Box<dyn Child + Send + Sync>,
    }

    impl CliProcess {
        fn try_wait(&mut self) -> Option<portable_pty::ExitStatus> {
            self.child.try_wait().expect("poll the CLI process")
        }

        fn kill(&mut self) {
            let _ = self.child.kill();
        }

        fn wait(&mut self) -> portable_pty::ExitStatus {
            self.child.wait().expect("reap the CLI process")
        }
    }

    impl Drop for CliProcess {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    fn write_pty(writer: &mut Box<dyn Write + Send>, bytes: &[u8]) {
        writer
            .write_all(bytes)
            .expect("write interactive input to the CLI PTY");
        writer
            .flush()
            .expect("flush interactive input to the CLI PTY");
    }

    fn spawn_pty_reader(
        mut reader: Box<dyn Read + Send>,
        output: Arc<Mutex<Vec<u8>>>,
    ) -> std::thread::JoinHandle<()> {
        std::thread::spawn(move || {
            let mut buffer = [0_u8; 4096];
            loop {
                match reader.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(read) => output
                        .lock()
                        .expect("PTY output lock")
                        .extend_from_slice(&buffer[..read]),
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
        })
    }

    fn pty_text(output: &Arc<Mutex<Vec<u8>>>) -> String {
        String::from_utf8_lossy(&output.lock().expect("PTY output lock")).into_owned()
    }

    async fn wait_for_pty_output(output: &Arc<Mutex<Vec<u8>>>, needle: &str, description: &str) {
        let deadline = Instant::now() + Duration::from_secs(25);
        loop {
            if pty_text(output).contains(needle) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "the CLI never produced {description}; captured output: {:?}",
                pty_text(output)
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    async fn wait_for_pane(tmux: &SessionManager, session_name: &str, needle: &str) {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let captured = tmux
                .tmux_dep()
                .ops()
                .capture_pane(session_name, 200)
                .await
                .expect("capture the isolated pane")
                .unwrap_or_default();
            let text = String::from_utf8_lossy(&captured).into_owned();
            if text.contains(needle) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "the isolated pane never showed {needle:?}; pane: {text}"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// Waits until the pane's foreground command is exactly `expected`.
    ///
    /// The CLI's input path can drop a keystroke when remote output wins the
    /// select (#4695 Phase 1 owns that reader lifetime). Confirming the pane
    /// actually runs `sleep` before sending Ctrl+C keeps the interrupt
    /// assertion from passing on a prompt where no foreground process started.
    async fn wait_for_foreground_command(
        tmux: &SessionManager,
        session_name: &str,
        expected: &str,
    ) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let current = tmux
                .tmux_dep()
                .ops()
                .display_message(&format!("={session_name}:"), "#{pane_current_command}")
                .await
                .expect("read the pane foreground command");
            if current == expected {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "the isolated pane never ran {expected:?}; its foreground command is {current:?}"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// Waits until the CLI has stopped writing to its terminal.
    ///
    /// The attach replays the Session screen and the shell redraws it; until
    /// that settles the `forward_loop` select is busy with output, which is
    /// exactly when a queued key can be read by a discarded input branch
    /// (#4695 Phase 1). Interactive input sent after the flood is read by the
    /// live branch, so the Ctrl+D assertions below observe the client policy
    /// rather than that separate reader-lifetime defect.
    async fn wait_for_cli_quiet(output: &Arc<Mutex<Vec<u8>>>, quiet: Duration) {
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut last_len = pty_text(output).len();
        let mut stable_since = Instant::now();
        loop {
            tokio::time::sleep(Duration::from_millis(25)).await;
            let len = pty_text(output).len();
            if len != last_len {
                last_len = len;
                stable_since = Instant::now();
            } else if stable_since.elapsed() >= quiet {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "the CLI never stopped producing attach output; captured output: {:?}",
                pty_text(output)
            );
        }
    }

    /// Waits for the CLI to write at least one more byte than `previous_len`.
    ///
    /// A forwarded key makes the remote shell echo/redraw, which reaches the
    /// CLI as output. No growth means the key was not delivered, so the caller
    /// fails with the captured stream instead of sending the next key.
    async fn wait_for_cli_echo(output: &Arc<Mutex<Vec<u8>>>, previous_len: usize) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if pty_text(output).len() > previous_len {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "the CLI produced no echo for the typed key; captured output: {:?}",
                pty_text(output)
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Types `line` one key event at a time and waits for the CLI to have
    /// processed each key's echo before sending the next.
    ///
    /// #4872 owns the interactive Ctrl+D policy, not the CLI's input-reader
    /// lifetime: the current `forward_loop` recreates `spawn_blocking` inside
    /// the select and can discard a key when remote output wins (#4695 Phase 1
    /// owns that fix). Waiting for the echo, then past the reader's 100ms poll
    /// window, keeps this test about Ctrl+D; a lost key fails the echo wait
    /// instead of becoming a false pass.
    async fn type_line(
        output: &Arc<Mutex<Vec<u8>>>,
        writer: &mut Box<dyn Write + Send>,
        line: &str,
    ) {
        // The previous command's output must be drained before the first key.
        wait_for_cli_quiet(output, Duration::from_millis(500)).await;
        for ch in line.chars() {
            let before = pty_text(output).len();
            write_pty(writer, ch.to_string().as_bytes());
            wait_for_cli_echo(output, before).await;
            // Let any discarded read's 100ms poll window expire before the
            // next key exists on the input side.
            wait_for_cli_quiet(output, Duration::from_millis(150)).await;
        }
        // And the last echo must be drained before the caller's Enter.
        wait_for_cli_quiet(output, Duration::from_millis(500)).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sc02_cli_consumes_interactive_ctrl_d_and_keeps_the_session_alive() {
        let Some(_socket) = harness_socket() else {
            eprintln!("skipped: {HARNESS_SOCKET_ENV} not set (test-harness run only)");
            return;
        };
        if !tmux_available() {
            eprintln!("skipped: tmux not on PATH");
            return;
        }

        let agent_id = "sc02-agent";
        let session_name = unique_session_name("sc02-ctrld");
        let tmux = SessionManager::new();
        tmux.create_session(&session_name, 80, 24, "/tmp", &[])
            .await
            .expect("create the isolated tmux session");

        let server = TestServer::start().await;
        let agent = TestAgent::start(agent_id).await;
        let addresses = vec![agent_address(&format!("ws://{}/ws", agent.addr), 1)];
        let handle = register_agent(&server, &agent, agent_id, addresses).await;
        let sync = start_sync(&handle);

        let session_id = format!("{agent_id}:{session_name}");
        let mut client = connect_client(&server).await;
        wait_for_session(&mut client, &session_id).await;
        let instance_before = tmux
            .session_instance_id(&session_name)
            .await
            .expect("read the Session incarnation before the CLI attach");

        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            })
            .expect("open the local CLI PTY");
        // not-tmux: this spawns the nession CLI binary under a local PTY; the
        // tmux Session is reached by the Agent through the harness socket.
        let mut command = CommandBuilder::new(env!("CARGO_BIN_EXE_nession"));
        command.args([
            "--server-url",
            &server.url(),
            "--auth-token",
            SERVER_TOKEN,
            "sessions",
            "attach",
            "-s",
            &session_id,
            "-m",
            "relay",
        ]);
        command.env("NESION_NO_UPDATE_CHECK", "1");
        let mut child = CliProcess {
            child: pair
                .slave
                .spawn_command(command)
                .expect("spawn the real CLI under a PTY"),
        };
        // The child owns its copies now; closing ours is what lets a master
        // read observe the child's exit rather than a terminal that still has
        // an open peer.
        drop(pair.slave);
        let master = pair.master;
        let mut writer = master.take_writer().expect("take the CLI PTY writer");
        let output = Arc::new(Mutex::new(Vec::<u8>::new()));
        let reader = spawn_pty_reader(
            master.try_clone_reader().expect("clone the CLI PTY reader"),
            Arc::clone(&output),
        );

        wait_for_pty_output(&output, RAW_MODE_READY, "the raw-mode alternate screen").await;
        assert!(
            child.try_wait().is_none(),
            "the CLI exited before interactive input; output: {:?}",
            pty_text(&output)
        );
        // Let the replayed screen and prompt redraw finish before sending
        // interactive keys, so they are read by the live input branch.
        wait_for_cli_quiet(&output, Duration::from_millis(1500)).await;

        // Three separate presses: the repeat case the client policy must also
        // consume. A forwarded `0x04` would end the shell at its empty prompt.
        write_pty(&mut writer, &[0x04, 0x04, 0x04]);
        tokio::time::sleep(Duration::from_millis(700)).await;

        assert!(
            child.try_wait().is_none(),
            "the CLI exited after interactive Ctrl+D; output: {:?}",
            pty_text(&output)
        );
        assert!(
            !pty_text(&output).contains("Detached from session."),
            "interactive Ctrl+D detached the CLI; output: {:?}",
            pty_text(&output)
        );
        assert_eq!(
            tmux.session_instance_id(&session_name)
                .await
                .expect("read the Session incarnation after Ctrl+D"),
            instance_before,
            "interactive Ctrl+D ended or replaced the tmux Session"
        );

        // Subsequent ordinary input still executes on the same incarnation.
        // The arithmetic expands to a marker the typed line never contains, so
        // observing it proves the shell ran the command rather than merely
        // echoing the keystrokes.
        type_line(&output, &mut writer, "echo Zq$((4867+5))").await;
        write_pty(&mut writer, b"\r");
        wait_for_pane(&tmux, &session_name, "Zq4872").await;

        // Ctrl+C keeps its documented cancel semantics: it is not part of the
        // Ctrl+D policy. The pane must actually run the foreground `sleep`
        // before the byte is sent; otherwise a dropped Enter would leave the
        // shell at its prompt and the later command would prove nothing about
        // the interrupt. If the byte were consumed locally instead of
        // forwarded, `sleep` would keep running and the next command could not
        // execute before this wait expires.
        type_line(&output, &mut writer, "sleep 30").await;
        write_pty(&mut writer, b"\r");
        wait_for_foreground_command(&tmux, &session_name, "sleep").await;
        // Let the Enter's prompt redraw drain and the reader's 100ms poll
        // window expire before the interrupt exists on the input side
        // (#4695 Phase 1).
        wait_for_cli_quiet(&output, Duration::from_millis(500)).await;
        write_pty(&mut writer, &[0x03]); // Ctrl+C
        wait_for_pty_output(&output, "^C", "the terminal's interrupt echo").await;
        wait_for_cli_quiet(&output, Duration::from_millis(500)).await;
        type_line(&output, &mut writer, "echo Ct$((4867+5))").await;
        write_pty(&mut writer, b"\r");
        wait_for_pane(&tmux, &session_name, "Ct4872").await;

        // The documented detach key still ends the attach, and detaching does
        // not end the Session. Drain the last command's output first so the
        // key is read by the live input branch (#4695 Phase 1).
        wait_for_cli_quiet(&output, Duration::from_millis(500)).await;
        write_pty(&mut writer, &[0x02]); // Ctrl+B
        let deadline = Instant::now() + Duration::from_secs(20);
        let status = loop {
            if let Some(status) = child.try_wait() {
                break status;
            }
            assert!(
                Instant::now() < deadline,
                "the CLI did not exit after the documented detach key; output: {:?}",
                pty_text(&output)
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        assert!(
            status.success(),
            "the CLI did not detach cleanly: {status:?}; output: {:?}",
            pty_text(&output)
        );
        wait_for_pty_output(
            &output,
            "Detached from session.",
            "the detach acknowledgement",
        )
        .await;
        assert_eq!(
            tmux.session_instance_id(&session_name)
                .await
                .expect("read the Session incarnation after detach"),
            instance_before,
            "the documented CLI detach ended the Session"
        );

        child.kill();
        let _ = child.wait();
        let _ = reader.join();

        tmux.kill_session(&session_name).await.ok();
        sync.heartbeat.shutdown().await.ok();
        sync.watcher.shutdown().await.ok();
        handle.shutdown().await.ok();
        agent.handle.shutdown().await.ok();
        server.handle.abort();
    }
}
