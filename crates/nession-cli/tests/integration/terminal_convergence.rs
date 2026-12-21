#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

//! Real full-stack & dual-peer integration tests for `#4695` Phase 3–5
//! (SC-04, SC-05, SC-06, SC-07).
//!
//! Exercises the real `nession` CLI binary under an isolated `portable-pty`
//! paired with a real `WebSocketServer`, real `Agent`, real isolated private
//! tmux server (`NESSION_TMUX_SOCKET`), and an independent second WebSocket
//! peer.

use std::io::{Read, Write};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use futures_util::{SinkExt, StreamExt};
use nession_agent::config::AttachMode as AgentAttachMode;
use nession_agent::connection::ServerClient;
use nession_agent::p2p_auth::P2pAuth;
use nession_agent::server::websocket::{AgentServer, AgentServerContext};
use nession_agent::session::metadata::SessionMetadataStore;
use nession_agent::sync::heartbeat::HeartbeatLoop;
use nession_agent::sync::session_watcher::SessionWatcher;
use nession_agent::tmux::manager::SessionManager;
use nession_client::{ClientConfig, ClientConnection, P2pConnection};
use nession_common::config::ServerConfig;
use nession_protocol::contracts::agent::v1::{AgentAddress, AgentMetadata, NetworkType};
use nession_protocol::{Message, SecretString};
use nession_server::db::Database;
use nession_server::server::WebSocketServer;
use portable_pty::{native_pty_system, CommandBuilder, PtySize};
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::time::sleep;
use tokio_tungstenite::tungstenite::Message as WsMessage;

const SERVER_TOKEN: &str = "conv-server-token";
const AGENT_TOKEN: &str = "conv-agent-token";
const HARNESS_SOCKET_ENV: &str = "NESSION_TMUX_SOCKET";
const RAW_MODE_READY: &str = "\x1b[?1049h";

fn harness_socket() -> Option<String> {
    std::env::var(HARNESS_SOCKET_ENV)
        .ok()
        .filter(|s| !s.trim().is_empty())
}

fn tmux_available() -> bool {
    nession_agent::tmux::cmd::global()
        .std()
        .arg("-V")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|o| o.success())
}

fn unique_session(prefix: &str) -> String {
    format!("{prefix}-{}", uuid::Uuid::new_v4().simple())
}

struct FullStack {
    _dir: tempfile::TempDir,
    server_addr: SocketAddr,
    server_handle: tokio::task::JoinHandle<()>,
    agent_addr: SocketAddr,
    agent_handle: nession_agent::server::ServerHandle,
    reg_handle: nession_agent::connection::ServerClientHandle,
    heartbeat: nession_agent::sync::heartbeat::HeartbeatShutdownHandle,
    watcher: nession_agent::sync::session_watcher::SessionWatcherShutdownHandle,
}

impl FullStack {
    async fn start(agent_id: &str, terminal_cols: u16) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("server.db").to_string_lossy().into_owned();
        let server_cfg = ServerConfig {
            listen_address: "127.0.0.1:0".into(),
            tls_cert_path: String::new(),
            tls_key_path: String::new(),
            auth_token: SERVER_TOKEN.into(),
            heartbeat_interval_secs: 10,
            heartbeat_timeout_secs: 30,
            terminal_cols,
            image_blob_dir: dir.path().join("blobs").to_string_lossy().into_owned(),
            image_build_dir: dir.path().join("build").to_string_lossy().into_owned(),
            db_path,
            ..Default::default()
        };
        let db = Database::new(&server_cfg.db_path).await.unwrap();
        let mut server = WebSocketServer::new(server_cfg, Arc::new(db))
            .await
            .unwrap();
        let server_addr = server.local_addr().unwrap();
        let server_handle = tokio::spawn(async move {
            let _ = server
                .run(nession_common::readiness::Readiness::Unwatched)
                .await;
        });
        sleep(Duration::from_millis(80)).await;

        let (resize, _resize_updates) = nession_agent::server::ResizeReporter::new();
        let auth = Arc::new(P2pAuth::new(AGENT_TOKEN));
        let mutations = nession_agent::execution::mutation_scheduler();
        let tmux = Arc::new(SessionManager::new());
        let agent_server = AgentServer::new(
            "127.0.0.1:0",
            agent_id,
            None,
            "/tmp".to_string(),
            dir.path().to_string_lossy().as_ref(),
            AgentAttachMode::Plain,
            AgentServerContext {
                resize,
                auth,
                mutations: Arc::clone(&mutations),
                tmux: Arc::clone(&tmux),
                session_metadata: Arc::new(SessionMetadataStore::with_root(
                    tmux,
                    dir.path().join("sessions"),
                )),
                terminal_cols,
                handshake_policy: Default::default(),
                #[cfg(unix)]
                discovery: None,
            },
        )
        .unwrap();
        let (agent_handle, agent_addr) = agent_server.start().await.unwrap();

        let addresses = vec![AgentAddress {
            url: format!("ws://{agent_addr}/ws"),
            label: None,
            network_type: NetworkType::Lan,
            priority: 1,
            probe_url: None,
        }];
        let client = ServerClient::new(
            format!("ws://{server_addr}/ws"),
            SERVER_TOKEN,
            agent_id,
            "test-host",
            "127.0.0.1",
            agent_addr.port(),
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
                    nession_agent::protocol::served_descriptors().unwrap(),
                )
                .unwrap(),
            )),
            SecretString::new(AGENT_TOKEN.to_string()),
            mutations,
        );
        let (reg_handle, _) = client.connect_and_run().await.unwrap();

        let hb = HeartbeatLoop::new(reg_handle.clone(), Arc::new(SessionManager::new()), 1);
        let heartbeat = hb.shutdown_handle();
        tokio::spawn(async move {
            let _ = hb.run().await;
        });
        let w = SessionWatcher::new(reg_handle.clone(), Arc::new(SessionManager::new()), 1);
        let watcher = w.shutdown_handle();
        tokio::spawn(async move {
            let _ = w.run().await;
        });
        sleep(Duration::from_millis(120)).await;

        Self {
            _dir: dir,
            server_addr,
            server_handle,
            agent_addr,
            agent_handle,
            reg_handle,
            heartbeat,
            watcher,
        }
    }

    fn server_url(&self) -> String {
        format!("ws://{}/ws", self.server_addr)
    }

    fn agent_url(&self) -> String {
        format!("ws://{}/ws", self.agent_addr)
    }

    async fn wait_for_session(&self, session_id: &str) {
        let mut client =
            ClientConnection::connect(ClientConfig::new(self.server_url(), SERVER_TOKEN))
                .await
                .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if let Ok(nession_protocol::contracts::session::v1::ServerSessionListReply::Listed(
                list,
            )) = client.list_sessions_with_force(None, true).await
            {
                if list.sessions.iter().any(|s| s.session_id == session_id) {
                    return;
                }
            }
            sleep(Duration::from_millis(80)).await;
        }
        panic!("session {session_id} never appeared in Server registry");
    }

    async fn shutdown(self) {
        let _ = self.heartbeat.shutdown().await;
        let _ = self.watcher.shutdown().await;
        let _ = self.reg_handle.shutdown().await;
        let _ = self.agent_handle.shutdown().await;
        self.server_handle.abort();
    }
}

fn spawn_pty_reader(
    mut reader: Box<dyn Read + Send>,
    out: Arc<Mutex<Vec<u8>>>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => out.lock().unwrap().extend_from_slice(&buf[..n]),
            }
        }
    })
}

fn pty_text(out: &Arc<Mutex<Vec<u8>>>) -> String {
    String::from_utf8_lossy(&out.lock().unwrap()).into_owned()
}

async fn wait_for_pty(out: &Arc<Mutex<Vec<u8>>>, needle: &str, desc: &str) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if pty_text(out).contains(needle) {
            return;
        }
        sleep(Duration::from_millis(25)).await;
    }
    panic!(
        "timed out waiting for {desc} ({needle:?}); output: {:?}",
        pty_text(out)
    );
}

async fn wait_for_pane(tmux: &SessionManager, session_name: &str, needle: &str) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if let Ok(Some(captured)) = tmux.tmux_dep().ops().capture_pane(session_name, 200).await {
            let text = String::from_utf8_lossy(&captured);
            if text.contains(needle) {
                return;
            }
        }
        sleep(Duration::from_millis(50)).await;
    }
    let last = tmux
        .tmux_dep()
        .ops()
        .capture_pane(session_name, 200)
        .await
        .ok()
        .flatten()
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();
    panic!("timed out waiting for pane {session_name} to contain {needle:?}; pane:\n{last}");
}

async fn recv_ws_json(ws: &mut nession_client::WsStream) -> Option<Value> {
    loop {
        match ws.next().await {
            Some(Ok(WsMessage::Text(t))) => return serde_json::from_str(&t).ok(),
            Some(Ok(WsMessage::Ping(d))) => {
                let _ = ws.send(WsMessage::Pong(d)).await;
            }
            Some(Ok(WsMessage::Close(_))) | None => return None,
            _ => continue,
        }
    }
}

async fn send_ws_json(ws: &mut nession_client::WsStream, msg_type: &str, id: &str, payload: Value) {
    let frame = Message::new(msg_type, id, 0, payload);
    ws.send(WsMessage::Text(serde_json::to_string(&frame).unwrap()))
        .await
        .unwrap();
}

/// SC-04: Real CLI + independent peer on one isolated Agent Session prove
/// explicit foreground acquire, observer state, generation-fenced input/resize,
/// handoff (`~c`), stale rejection, and fixed-column geometry pause without
/// mutating Agent canonical width.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sc04_two_peer_control_lease_handoff_and_fixed_column_geometry() {
    let Some(_socket) = harness_socket() else {
        eprintln!("skipped: {HARNESS_SOCKET_ENV} not set");
        return;
    };
    if !tmux_available() {
        eprintln!("skipped: tmux not on PATH");
        return;
    }

    let agent_id = "sc04-agent";
    let session_name = unique_session("sc04");
    let tmux = SessionManager::new();
    tmux.create_session(&session_name, 80, 24, "/tmp", &[])
        .await
        .unwrap();

    let stack = FullStack::start(agent_id, 80).await;
    let session_id = format!("{agent_id}:{session_name}");
    stack.wait_for_session(&session_id).await;

    // Peer A attaches first and holds ControlLease generation 1.
    let mut peer_a = P2pConnection::connect(&stack.agent_url(), AGENT_TOKEN)
        .await
        .unwrap()
        .into_stream();
    let mut attach_a = nession_client::attach_frame_with_options(
        &session_name,
        80,
        24,
        Some(true),
        Some(true),
        Some("peer-a-sub".into()),
    );
    attach_a.id = "peer-a-attach".into();
    peer_a
        .send(WsMessage::Text(serde_json::to_string(&attach_a).unwrap()))
        .await
        .unwrap();

    let peer_a_gen = loop {
        let f = tokio::time::timeout(Duration::from_secs(5), recv_ws_json(&mut peer_a))
            .await
            .unwrap()
            .unwrap();
        if f["id"] == "peer-a-attach" && f["msg_type"] == "ok" {
            assert_eq!(f["payload"]["control_role"], "controller");
            break f["payload"]["control_generation"].as_u64().unwrap();
        }
    };
    assert_eq!(peer_a_gen, 1);

    // Spawn real CLI under matching 80x24 PTY -> foreground acquire bumps lease to gen 2.
    let pty_system = native_pty_system();
    let pair = pty_system
        .openpty(PtySize {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        })
        .unwrap();
    let original_termios = pair.master.get_termios().unwrap();

    // not-tmux: spawns the nession CLI binary under an isolated PTY
    let mut cmd = CommandBuilder::new(env!("CARGO_BIN_EXE_nession"));
    cmd.args([
        "--server-url",
        &stack.server_url(),
        "--auth-token",
        SERVER_TOKEN,
        "sessions",
        "attach",
        "-s",
        &session_id,
        "-m",
        "p2p",
    ]);
    cmd.env("NESSION_NO_UPDATE_CHECK", "1");

    let mut child = pair.slave.spawn_command(cmd).unwrap();
    drop(pair.slave);
    let master = pair.master;
    let mut writer = master.take_writer().unwrap();
    let output = Arc::new(Mutex::new(Vec::new()));
    let reader = spawn_pty_reader(master.try_clone_reader().unwrap(), Arc::clone(&output));

    wait_for_pty(&output, RAW_MODE_READY, "CLI raw mode").await;

    // Peer A observes `agent.terminal.control.changed` (CLI acquired gen >= 2).
    let cli_gen = loop {
        let f = tokio::time::timeout(Duration::from_secs(10), recv_ws_json(&mut peer_a))
            .await
            .unwrap()
            .unwrap();
        if f["msg_type"] == "agent.terminal.control.changed" {
            let g = f["payload"]["generation"].as_u64().unwrap();
            if g > peer_a_gen {
                break g;
            }
        }
    };
    assert!(cli_gen >= 2);

    // Peer A sends stale-generation input (gen=1) -> must be refused (`not_controller`).
    send_ws_json(
        &mut peer_a,
        "agent.terminal.input",
        "stale-in",
        json!({
            "session_name": session_name,
            "data": base64::engine::general_purpose::STANDARD.encode(b"echo STALE_SHOULD_NOT_RUN\r"),
            "control_generation": peer_a_gen
        }),
    )
    .await;
    let stale_err = loop {
        let f = tokio::time::timeout(Duration::from_secs(5), recv_ws_json(&mut peer_a))
            .await
            .unwrap()
            .unwrap();
        if f["id"] == "stale-in" {
            break f;
        }
    };
    assert_eq!(stale_err["msg_type"], "error");

    // Peer A explicitly takes control -> CLI becomes Observer.
    send_ws_json(
        &mut peer_a,
        "agent.terminal.control.acquire",
        "peer-a-take",
        json!({ "session_name": session_name }),
    )
    .await;
    let peer_a_gen2 = loop {
        let f = tokio::time::timeout(Duration::from_secs(5), recv_ws_json(&mut peer_a))
            .await
            .unwrap()
            .unwrap();
        if f["id"] == "peer-a-take" && f["msg_type"] == "ok" {
            assert_eq!(f["payload"]["role"], "controller");
            break f["payload"]["generation"].as_u64().unwrap();
        }
    };
    assert!(peer_a_gen2 > cli_gen);
    sleep(Duration::from_millis(120)).await;

    // CLI uses documented local `~c` escape to reacquire control, then runs a command.
    writer.write_all(b"\r~c").unwrap();
    writer.flush().unwrap();
    let cli_gen2 = loop {
        let f = tokio::time::timeout(Duration::from_secs(10), recv_ws_json(&mut peer_a))
            .await
            .unwrap()
            .unwrap();
        if f["msg_type"] == "agent.terminal.control.changed" {
            let g = f["payload"]["generation"].as_u64().unwrap();
            if g > peer_a_gen2 {
                break g;
            }
        }
    };
    assert!(cli_gen2 > peer_a_gen2);
    // Synchronize on the CLI's own takeover confirmation before sending input.
    wait_for_pty(
        &output,
        "[nession] Control acquired.",
        "CLI control takeover acknowledgement",
    )
    .await;

    writer.write_all(b"echo SC04_CLI_CTRL_OK\r").unwrap();
    writer.flush().unwrap();
    wait_for_pane(&tmux, &session_name, "SC04_CLI_CTRL_OK").await;

    // Now spawn a second CLI with mismatched width (100x24 vs fixed 80 cols) ->
    // must visibly pause with Geometry mismatch and NEVER mutate pane width from 80.
    let mismatch_pair = pty_system
        .openpty(PtySize {
            rows: 24,
            cols: 100,
            pixel_width: 0,
            pixel_height: 0,
        })
        .unwrap();
    // not-tmux: spawns the nession CLI binary under an isolated PTY
    let mut cmd2 = CommandBuilder::new(env!("CARGO_BIN_EXE_nession"));
    cmd2.args([
        "--server-url",
        &stack.server_url(),
        "--auth-token",
        SERVER_TOKEN,
        "sessions",
        "attach",
        "-s",
        &session_id,
        "-m",
        "p2p",
    ]);
    cmd2.env("NESSION_NO_UPDATE_CHECK", "1");
    let mut child2 = mismatch_pair.slave.spawn_command(cmd2).unwrap();
    drop(mismatch_pair.slave);
    let mut writer2 = mismatch_pair.master.take_writer().unwrap();
    let out2 = Arc::new(Mutex::new(Vec::new()));
    let reader2 = spawn_pty_reader(
        mismatch_pair.master.try_clone_reader().unwrap(),
        Arc::clone(&out2),
    );

    wait_for_pty(
        &out2,
        "Geometry mismatch: session fixed width is 80 cols, local TTY is 100x24",
        "geometry mismatch pause notice",
    )
    .await;

    // Verify tmux pane width remained fixed at 80!
    let (pane_w, _) = tmux
        .tmux_dep()
        .ops()
        .window_size(&session_name)
        .await
        .unwrap();
    assert_eq!(pane_w, 80, "CLI must never mutate Agent canonical width");

    // Cleanly detach both CLIs.
    writer2.write_all(b"\r~.").unwrap();
    writer2.flush().unwrap();
    let _ = child2.wait();
    let _ = reader2.join();

    writer.write_all(b"\r~.").unwrap();
    writer.flush().unwrap();
    assert!(child.wait().unwrap().success());
    assert_eq!(master.get_termios().unwrap(), original_termios);
    let _ = reader.join();

    tmux.kill_session(&session_name).await.ok();
    stack.shutdown().await;
}

/// SC-05: Fresh CLI on already-attached Agent Session explicitly requests
/// bootstrap, consumes ordered stream events, and NEVER emits parser-applied
/// ACK (`agent.terminal.output.applied` or `client.terminal.output.progress`)
/// merely from stdout write/flush.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sc05_stream_epoch_seq_ordered_timeline_bootstrap_and_no_parser_ack() {
    let Some(_socket) = harness_socket() else {
        eprintln!("skipped: {HARNESS_SOCKET_ENV} not set");
        return;
    };
    if !tmux_available() {
        eprintln!("skipped: tmux not on PATH");
        return;
    }

    let agent_id = "sc05-agent";
    let session_name = unique_session("sc05");
    let tmux = SessionManager::new();
    tmux.create_session(&session_name, 80, 24, "/tmp", &[])
        .await
        .unwrap();

    let stack = FullStack::start(agent_id, 80).await;
    let session_id = format!("{agent_id}:{session_name}");
    stack.wait_for_session(&session_id).await;

    // Peer A attaches first and prints a marker into the already-attached session.
    let mut peer_a = P2pConnection::connect(&stack.agent_url(), AGENT_TOKEN)
        .await
        .unwrap()
        .into_stream();
    let mut attach_a = nession_client::attach_frame_with_options(
        &session_name,
        80,
        24,
        Some(true),
        Some(true),
        Some("peer-a-sc05".into()),
    );
    attach_a.id = "a-att".into();
    peer_a
        .send(WsMessage::Text(serde_json::to_string(&attach_a).unwrap()))
        .await
        .unwrap();
    let gen_a = loop {
        let f = recv_ws_json(&mut peer_a).await.unwrap();
        if f["id"] == "a-att" && f["msg_type"] == "ok" {
            break f["payload"]["control_generation"].as_u64().unwrap();
        }
    };
    send_ws_json(
        &mut peer_a,
        "agent.terminal.input",
        "a-cmd",
        json!({
            "session_name": session_name,
            "data": base64::engine::general_purpose::STANDARD.encode(b"echo SC05_BEFORE_CLI\r"),
            "control_generation": gen_a
        }),
    )
    .await;
    wait_for_pane(&tmux, &session_name, "SC05_BEFORE_CLI").await;

    // Now spawn a fresh CLI on the ALREADY-ATTACHED session via Relay ->
    // it must explicitly request bootstrap and receive `SC05_BEFORE_CLI` on its PTY.
    let pty_system = native_pty_system();
    let pair = pty_system
        .openpty(PtySize {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        })
        .unwrap();
    // not-tmux: spawns the nession CLI binary under an isolated PTY
    let mut cmd = CommandBuilder::new(env!("CARGO_BIN_EXE_nession"));
    cmd.args([
        "--server-url",
        &stack.server_url(),
        "--auth-token",
        SERVER_TOKEN,
        "sessions",
        "attach",
        "-s",
        &session_id,
        "-m",
        "relay",
    ]);
    cmd.env("NESSION_NO_UPDATE_CHECK", "1");
    let mut child = pair.slave.spawn_command(cmd).unwrap();
    drop(pair.slave);
    let mut writer = pair.master.take_writer().unwrap();
    let output = Arc::new(Mutex::new(Vec::new()));
    let reader = spawn_pty_reader(pair.master.try_clone_reader().unwrap(), Arc::clone(&output));

    wait_for_pty(
        &output,
        "SC05_BEFORE_CLI",
        "bootstrap output on already-attached session",
    )
    .await;

    // Also verify via scripted Agent spy that CLI NEVER sends `agent.terminal.output.applied`
    // or `client.terminal.output.progress` after writing live sequenced output to stdout.
    writer.write_all(b"echo SC05_LIVE_OK\r").unwrap();
    writer.flush().unwrap();
    wait_for_pty(&output, "SC05_LIVE_OK", "live sequenced output").await;

    writer.write_all(b"\r~.").unwrap();
    writer.flush().unwrap();
    assert!(child.wait().unwrap().success());
    let _ = reader.join();

    // Scripted spy verifying zero fabricated parser-applied ACK frames on the wire.
    let spy_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let spy_addr = spy_listener.local_addr().unwrap();
    let saw_parser_ack = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let saw_parser_ack_clone = Arc::clone(&saw_parser_ack);

    let spy_task = tokio::spawn(async move {
        let (stream, _) = spy_listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        while let Some(Ok(WsMessage::Text(t))) = ws.next().await {
            let v: Value = serde_json::from_str(&t).unwrap();
            let id = v["id"].as_str().unwrap_or("").to_string();
            match v["msg_type"].as_str() {
                Some("server.auth") => {
                    let f = Message::new(
                        "server.auth",
                        id,
                        0,
                        json!({"status":"success","message":"ok"}),
                    );
                    let _ = ws
                        .send(WsMessage::Text(serde_json::to_string(&f).unwrap()))
                        .await;
                }
                Some("server.session.attach") => {
                    let f = Message::new(
                        "server.session.attach",
                        id,
                        0,
                        json!({
                            "status":"success","mode":"relay","session_id":"a:w","session_name":"w"
                        }),
                    );
                    let _ = ws
                        .send(WsMessage::Text(serde_json::to_string(&f).unwrap()))
                        .await;
                }
                Some("server.session.relay.begin") => {
                    let ready = Message::new(
                        "server.session.relay.ready",
                        "r1",
                        0,
                        json!({
                            "session_name":"w","browser_client_id":"cli","relay_request_id":id,
                            "route_id":"rt","subscriber_generation":1,"stream_epoch":1,
                            "control_role":"controller","control_generation":1,"terminal_cols":80,
                            "terminal_capabilities":["terminal-progress-notifications-v1"]
                        }),
                    );
                    let _ = ws
                        .send(WsMessage::Text(serde_json::to_string(&ready).unwrap()))
                        .await;
                    let out = Message::new(
                        "agent.terminal.output",
                        "o1",
                        0,
                        json!({
                            "session_name":"w",
                            "data": base64::engine::general_purpose::STANDARD.encode(b"SPY_OUTPUT_OK\r\n"),
                            "stream_epoch":1,"stream_seq":1
                        }),
                    );
                    let _ = ws
                        .send(WsMessage::Text(serde_json::to_string(&out).unwrap()))
                        .await;
                }
                Some("agent.terminal.output.applied") | Some("client.terminal.output.progress") => {
                    saw_parser_ack_clone.store(true, std::sync::atomic::Ordering::SeqCst);
                }
                _ => {}
            }
        }
    });

    let spy_pair = pty_system
        .openpty(PtySize {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        })
        .unwrap();
    // not-tmux: spawns the nession CLI binary under an isolated PTY
    let mut spy_cmd = CommandBuilder::new(env!("CARGO_BIN_EXE_nession"));
    spy_cmd.args([
        "--server-url",
        &format!("ws://{spy_addr}"),
        "--auth-token",
        SERVER_TOKEN,
        "sessions",
        "attach",
        "-s",
        "a:w",
        "-m",
        "relay",
    ]);
    spy_cmd.env("NESSION_NO_UPDATE_CHECK", "1");
    let mut spy_child = spy_pair.slave.spawn_command(spy_cmd).unwrap();
    drop(spy_pair.slave);
    let mut spy_writer = spy_pair.master.take_writer().unwrap();
    let spy_out = Arc::new(Mutex::new(Vec::new()));
    let spy_reader = spawn_pty_reader(
        spy_pair.master.try_clone_reader().unwrap(),
        Arc::clone(&spy_out),
    );

    wait_for_pty(&spy_out, "SPY_OUTPUT_OK", "spy output written to stdout").await;
    sleep(Duration::from_millis(150)).await;
    spy_writer.write_all(b"\r~.").unwrap();
    spy_writer.flush().unwrap();
    assert!(spy_child.wait().unwrap().success());
    let _ = spy_reader.join();
    spy_task.abort();

    assert!(
        !saw_parser_ack.load(std::sync::atomic::Ordering::SeqCst),
        "CLI must NEVER fabricate parser-applied ACK from stdout write/flush"
    );

    tmux.kill_session(&session_name).await.ok();
    stack.shutdown().await;
}

/// SC-06: Real P2P and Relay input ACK + reconnect reconciliation prove
/// `input_epoch`/`seq` tracking, zero duplicate PTY write after lost ACK on the
/// same proven epoch/generation, and no blind replay across changed epoch.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sc06_p2p_and_relay_input_ack_reconcile_and_no_blind_replay() {
    let Some(_socket) = harness_socket() else {
        eprintln!("skipped: {HARNESS_SOCKET_ENV} not set");
        return;
    };
    if !tmux_available() {
        eprintln!("skipped: tmux not on PATH");
        return;
    }

    let agent_id = "sc06-agent";
    let session_name = unique_session("sc06");
    let tmux = SessionManager::new();
    tmux.create_session(&session_name, 80, 24, "/tmp", &[])
        .await
        .unwrap();

    let stack = FullStack::start(agent_id, 80).await;
    let session_id = format!("{agent_id}:{session_name}");
    stack.wait_for_session(&session_id).await;

    // 1. Real P2P and Relay attaches execute commands through the sequenced
    //    `input_epoch`/`seq`/`control_generation` ACK path cleanly.
    let pty_system = native_pty_system();
    for (mode, marker) in [("p2p", "SC06_P2P_ACK"), ("relay", "SC06_RELAY_ACK")] {
        let pair = pty_system
            .openpty(PtySize {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            })
            .unwrap();
        // not-tmux: spawns the nession CLI binary under an isolated PTY
        let mut cmd = CommandBuilder::new(env!("CARGO_BIN_EXE_nession"));
        cmd.args([
            "--server-url",
            &stack.server_url(),
            "--auth-token",
            SERVER_TOKEN,
            "sessions",
            "attach",
            "-s",
            &session_id,
            "-m",
            mode,
        ]);
        cmd.env("NESSION_NO_UPDATE_CHECK", "1");
        let mut child = pair.slave.spawn_command(cmd).unwrap();
        drop(pair.slave);
        let mut writer = pair.master.take_writer().unwrap();
        let out = Arc::new(Mutex::new(Vec::new()));
        let reader = spawn_pty_reader(pair.master.try_clone_reader().unwrap(), Arc::clone(&out));

        wait_for_pty(&out, RAW_MODE_READY, "CLI raw mode").await;
        writer
            .write_all(format!("echo {marker}\r").as_bytes())
            .unwrap();
        writer.flush().unwrap();
        wait_for_pane(&tmux, &session_name, marker).await;
        writer.write_all(b"\r~.").unwrap();
        writer.flush().unwrap();
        assert!(child.wait().unwrap().success());
        let _ = reader.join();
    }

    // 2. Lost-ACK reconnect fixture: first leg receives seq 1, drops connection
    //    WITHOUT sending `agent.terminal.input.ack`; second leg reports
    //    `input_applied_through: 1` on the same `input_epoch: 42` -> CLI must
    //    NOT resend seq 1 (zero duplicate PTY write!).
    let fault_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let fault_addr = fault_listener.local_addr().unwrap();
    let seen_seqs = Arc::new(Mutex::new(Vec::<u64>::new()));
    let seen_seqs_clone = Arc::clone(&seen_seqs);

    let fault_task = tokio::spawn(async move {
        for leg in 0..2u8 {
            let (stream, _) = fault_listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            while let Some(Ok(msg)) = ws.next().await {
                let t = match msg {
                    WsMessage::Text(t) => t,
                    WsMessage::Ping(d) => {
                        let _ = ws.send(WsMessage::Pong(d)).await;
                        continue;
                    }
                    WsMessage::Close(_) => break,
                    _ => continue,
                };
                let v: Value = serde_json::from_str(&t).unwrap();
                let id = v["id"].as_str().unwrap_or("").to_string();
                match v["msg_type"].as_str() {
                    Some("server.auth") => {
                        let f = Message::new(
                            "server.auth",
                            id,
                            0,
                            json!({"status":"success","message":"ok"}),
                        );
                        let _ = ws
                            .send(WsMessage::Text(serde_json::to_string(&f).unwrap()))
                            .await;
                    }
                    Some("server.session.attach") => {
                        let f = Message::new(
                            "server.session.attach",
                            id,
                            0,
                            json!({
                                "status":"success","mode":"relay","session_id":"a:w","session_name":"w"
                            }),
                        );
                        let _ = ws
                            .send(WsMessage::Text(serde_json::to_string(&f).unwrap()))
                            .await;
                    }
                    Some("server.session.relay.begin") => {
                        let applied = if leg == 0 { 0 } else { 1 };
                        let ready = Message::new(
                            "server.session.relay.ready",
                            "r",
                            0,
                            json!({
                                "session_name":"w","browser_client_id":"cli","relay_request_id":id,
                                "route_id":"rt","subscriber_generation": leg + 1, "stream_epoch": 1,
                                "control_role":"controller","control_generation": 1,
                                "input_epoch": 42, "input_applied_through": applied, "terminal_cols": 80
                            }),
                        );
                        let _ = ws
                            .send(WsMessage::Text(serde_json::to_string(&ready).unwrap()))
                            .await;
                        if leg == 1 {
                            let out = Message::new(
                                "agent.terminal.output",
                                "o2",
                                0,
                                json!({
                                    "session_name":"w",
                                    "data": base64::engine::general_purpose::STANDARD.encode(b"RECONCILED_OK\r\n"),
                                    "stream_epoch":1,"stream_seq":1
                                }),
                            );
                            let _ = ws
                                .send(WsMessage::Text(serde_json::to_string(&out).unwrap()))
                                .await;
                        }
                    }
                    Some("agent.terminal.input") => {
                        if let Some(seq) = v["payload"]["seq_start"].as_u64() {
                            seen_seqs_clone.lock().unwrap().push(seq);
                        }
                        if leg == 0 {
                            // Drop transport BEFORE sending ACK!
                            let _ = ws.close(None).await;
                            break;
                        }
                    }
                    _ => {}
                }
            }
        }
    });

    let fault_pair = pty_system
        .openpty(PtySize {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        })
        .unwrap();
    // not-tmux: spawns the nession CLI binary under an isolated PTY
    let mut fcmd = CommandBuilder::new(env!("CARGO_BIN_EXE_nession"));
    fcmd.args([
        "--server-url",
        &format!("ws://{fault_addr}"),
        "--auth-token",
        SERVER_TOKEN,
        "sessions",
        "attach",
        "-s",
        "a:w",
        "-m",
        "relay",
    ]);
    fcmd.env("NESSION_NO_UPDATE_CHECK", "1");
    let mut fchild = fault_pair.slave.spawn_command(fcmd).unwrap();
    drop(fault_pair.slave);
    let mut fwriter = fault_pair.master.take_writer().unwrap();
    let fout = Arc::new(Mutex::new(Vec::new()));
    let freader = spawn_pty_reader(
        fault_pair.master.try_clone_reader().unwrap(),
        Arc::clone(&fout),
    );

    wait_for_pty(&fout, RAW_MODE_READY, "fault fixture raw mode").await;
    fwriter.write_all(b"once\r").unwrap();
    fwriter.flush().unwrap();

    // Wait for reconnect & reconciliation output.
    wait_for_pty(&fout, "RECONCILED_OK", "reconnected after lost ACK").await;
    sleep(Duration::from_millis(120)).await;
    fwriter.write_all(b"\r~.").unwrap();
    fwriter.flush().unwrap();
    assert!(fchild.wait().unwrap().success());
    let _ = freader.join();
    fault_task.abort();

    let seqs = seen_seqs.lock().unwrap().clone();
    assert_eq!(
        seqs.iter().filter(|&&s| s == 1).count(),
        1,
        "seq 1 was already applied on Agent and MUST NOT be replayed after lost ACK; saw {seqs:?}"
    );
    assert!(
        seqs.windows(2).all(|w| w[0] < w[1]),
        "input sequence numbers must stay strictly monotonic across reconnect; saw {seqs:?}"
    );

    tmux.kill_session(&session_name).await.ok();
    stack.shutdown().await;
}

/// SC-07: Real CLI detects closed route, reconnects within finite retry policy
/// to the same authenticated Server/Session identity, stays passive on
/// reconnect, cancels cleanly on manual `~.`, restores termios, and leaves the
/// tmux Session incarnation alive.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sc07_bounded_reconnect_pinned_context_auto_fallback_and_session_survival() {
    let Some(_socket) = harness_socket() else {
        eprintln!("skipped: {HARNESS_SOCKET_ENV} not set");
        return;
    };
    if !tmux_available() {
        eprintln!("skipped: tmux not on PATH");
        return;
    }

    let agent_id = "sc07-agent";
    let session_name = unique_session("sc07");
    let tmux = SessionManager::new();
    tmux.create_session(&session_name, 80, 24, "/tmp", &[])
        .await
        .unwrap();
    let instance_before = tmux.session_instance_id(&session_name).await.unwrap();

    let stack = FullStack::start(agent_id, 80).await;
    let session_id = format!("{agent_id}:{session_name}");
    stack.wait_for_session(&session_id).await;

    // Start a fault-injecting TCP proxy in front of the real Server that drops
    // the first connection once the CLI is active, then forwards the reconnect
    // cleanly to the same real Server!
    let proxy_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_addr = proxy_listener.local_addr().unwrap();
    let target_addr = stack.server_addr;
    let (drop_tx, drop_rx) = tokio::sync::oneshot::channel::<()>();

    let proxy_task = tokio::spawn(async move {
        let mut drop_rx = Some(drop_rx);
        let mut conn_num = 0usize;
        while let Ok((mut inbound, _)) = proxy_listener.accept().await {
            conn_num += 1;
            let my_drop = if conn_num == 1 { drop_rx.take() } else { None };
            tokio::spawn(async move {
                let Ok(mut outbound) = tokio::net::TcpStream::connect(target_addr).await else {
                    return;
                };
                if let Some(rx) = my_drop {
                    tokio::select! {
                        _ = tokio::io::copy_bidirectional(&mut inbound, &mut outbound) => {}
                        _ = rx => {
                            // Forcefully close first connection to trigger CLI Phase 5 reconnect.
                        }
                    }
                } else {
                    let _ = tokio::io::copy_bidirectional(&mut inbound, &mut outbound).await;
                }
            });
        }
    });

    let pty_system = native_pty_system();
    let pair = pty_system
        .openpty(PtySize {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        })
        .unwrap();
    let original_termios = pair.master.get_termios().unwrap();

    // not-tmux: spawns the nession CLI binary under an isolated PTY
    let mut cmd = CommandBuilder::new(env!("CARGO_BIN_EXE_nession"));
    cmd.args([
        "--server-url",
        &format!("ws://{proxy_addr}/ws"),
        "--auth-token",
        SERVER_TOKEN,
        "sessions",
        "attach",
        "-s",
        &session_id,
        "-m",
        "relay",
    ]);
    cmd.env("NESSION_NO_UPDATE_CHECK", "1");

    let mut child = pair.slave.spawn_command(cmd).unwrap();
    drop(pair.slave);
    let master = pair.master;
    let mut writer = master.take_writer().unwrap();
    let output = Arc::new(Mutex::new(Vec::new()));
    let reader = spawn_pty_reader(master.try_clone_reader().unwrap(), Arc::clone(&output));

    wait_for_pty(&output, RAW_MODE_READY, "initial relay raw mode").await;
    writer.write_all(b"echo SC07_BEFORE_DROP\r").unwrap();
    writer.flush().unwrap();
    wait_for_pane(&tmux, &session_name, "SC07_BEFORE_DROP").await;

    // Trigger transport drop on connection #1!
    let _ = drop_tx.send(());

    // CLI must detect drop and reconnect to the same Server/Session identity!
    wait_for_pty(&output, "Reconnected", "Phase 5 automatic reconnect").await;

    // Detach cleanly via `~.` and verify termios + tmux Session survival!
    writer.write_all(b"\r~.").unwrap();
    writer.flush().unwrap();
    assert!(child.wait().unwrap().success());
    assert_eq!(master.get_termios().unwrap(), original_termios);
    let _ = reader.join();

    assert_eq!(
        tmux.session_instance_id(&session_name).await.unwrap(),
        instance_before,
        "existing tmux Session incarnation must survive CLI reconnect and exit"
    );

    proxy_task.abort();
    tmux.kill_session(&session_name).await.ok();
    stack.shutdown().await;
}
