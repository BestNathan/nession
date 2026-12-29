//! End-to-end integration tests for the nession agent system.
//!
//! These tests verify the agent works correctly as a complete system:
//! - Full registration flow with central server
//! - Session management through agent
//! - Client P2P connections to agent
//! - Terminal I/O through the full chain
//! - Heartbeat and session sync between agent and server
//! - Graceful shutdown

use super::{connect, TestSession, TEST_AGENT_ID, TEST_AGENT_TOKEN};
use futures_util::{SinkExt, StreamExt};
use nession_agent::config::AttachMode;
use nession_agent::connection::ServerClient;
use nession_agent::p2p_auth::P2pAuth;
use nession_agent::server::websocket::{
    msg_types as agent_msg_types, new_message, AgentServer, AgentServerContext,
    ClientAttachPayload, ClientDetachPayload, SessionCreatePayload, SessionKillPayload,
};
use nession_agent::session::metadata::SessionMetadataStore;
use nession_agent::sync::heartbeat::HeartbeatLoop;
use nession_agent::sync::session_watcher::SessionWatcher;
use nession_agent::tmux::manager::SessionManager;
use nession_common::config::ServerConfig;
use nession_protocol::contracts::agent::v1::AgentMetadata;
use nession_server::db::Database;
use nession_server::server::WebSocketServer;
use std::sync::Arc;
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message as WsMessage;

// ---------------------------------------------------------------------------
// Test Helpers
// ---------------------------------------------------------------------------

/// Start a real nession-server on a random port and return its address.
/// The database lives in its own `TempDir`, returned so the caller keeps it
/// alive; dropping it removes the `.db` and its WAL/SHM sidecars. The previous
/// name — `temp_dir()/<prefix>_<unix_secs>_<counter>.db` — collided between
/// concurrent test runs: two processes starting in the same second both begin
/// their counter at 0, so they opened the *same* SQLite file and failed with
/// "database is locked" or "UNIQUE constraint failed: seaql_migrations.version".
async fn start_test_server(
    auth_token: &str,
) -> anyhow::Result<(
    std::net::SocketAddr,
    tokio::task::JoinHandle<()>,
    tempfile::TempDir,
)> {
    let db_dir = tempfile::tempdir()?;
    let db_path = db_dir
        .path()
        .join("server.db")
        .to_string_lossy()
        .into_owned();

    let config = ServerConfig {
        listen_address: "127.0.0.1:0".to_string(),
        tls_cert_path: String::new(),
        tls_key_path: String::new(),
        auth_token: auth_token.to_string(),
        heartbeat_interval_secs: 10,
        heartbeat_timeout_secs: 30,
        db_path: db_path.clone(),
        // Each test Server owns its own durable image roots (#3334). Sharing
        // the ambient default would make a parallel test Server a second owner
        // of one build directory, which the Server correctly refuses.
        image_blob_dir: db_dir
            .path()
            .join("images/blobs")
            .to_string_lossy()
            .into_owned(),
        image_build_dir: db_dir
            .path()
            .join("images/build")
            .to_string_lossy()
            .into_owned(),
        ..Default::default()
    };

    let db = Database::new(&db_path).await?;
    let mut server = WebSocketServer::new(config, Arc::new(db)).await?;
    let addr = server.local_addr()?;

    let handle = tokio::spawn(async move {
        let _ = server
            .run(nession_common::readiness::Readiness::Unwatched)
            .await;
    });

    // Give the server time to start accepting connections.
    tokio::time::sleep(Duration::from_millis(100)).await;

    Ok((addr, handle, db_dir))
}

/// Start a real agent WebSocket server on an OS-assigned port.
/// Read half of a connected client, named so a helper can take one.
type WsStreamHalf = futures_util::stream::SplitStream<
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
>;

/// The next text frame, or a panic naming what it was waiting for.
///
/// A **deadline rather than a single timeout**, because every wait this
/// replaces is for an *external process* to answer: `tmux new-session` spawns a
/// server and a pane, and `list-sessions` and `kill-session` round-trip through
/// it. A bare two-second timeout on that is not an assertion about the
/// lifecycle — it is a bet on how loaded the machine is, and it loses under an
/// instrumented `just coverage` run. Measured 2026-09-24: three failures in one
/// session, each passing on an immediate re-run of the identical tree, twice
/// blocking a push.
///
/// Five seconds is not a new tolerance. It is the one the rest of this file
/// already uses for exactly this kind of wait — the attach response and the
/// terminal-output poll both run a five-second deadline — so this applies the
/// file's own rule to three waits that had been given a tighter one for no
/// stated reason. The assertions are on the reply's *contents*; the deadline
/// was never the subject.
///
/// It also refuses to skip the assertion. The call sites this replaces wrapped
/// their check in `if let WsMessage::Text(text)`, so a non-text frame arriving
/// first made the assertion silently not run and the test pass — which is a
/// worse failure than the timeout it was hiding.
async fn next_text_frame(stream: &mut WsStreamHalf, what: &str) -> String {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        match tokio::time::timeout(Duration::from_millis(500), stream.next()).await {
            Ok(Some(Ok(WsMessage::Text(text)))) => return text,
            // Ping, Pong and Binary are not the reply; keep waiting for it.
            Ok(Some(Ok(_))) => {}
            Ok(Some(Err(e))) => panic!("error while waiting for {what}: {e}"),
            Ok(None) => panic!("stream ended while waiting for {what}"),
            Err(_) if tokio::time::Instant::now() >= deadline => {
                panic!("timed out waiting for {what}")
            }
            Err(_) => {}
        }
    }
}

/// Start a real agent WebSocket server on an OS-assigned port.
///
/// The **verifier** comes back with the address so a dial can assert it presents
/// the token this listener honours; it is the same `Arc` the listener holds.
async fn start_test_agent_server() -> anyhow::Result<(
    std::net::SocketAddr,
    nession_agent::server::ServerHandle,
    Arc<P2pAuth>,
    nession_agent::execution::MutationLane,
)> {
    let tmp = Box::leak(Box::new(tempfile::tempdir()?));
    // One lane for both paths, as in production — see `relay.rs` for the same
    // pairing and why a lane each would leave #1021 unexercised.
    let mutations = nession_agent::execution::mutation_scheduler();
    // Nothing drains this connection's resize lane, which is the point of the
    // lane: an unread resize costs one superseded value per session.
    let (resize, _resize_updates) = nession_agent::server::ResizeReporter::new();
    let auth = Arc::new(P2pAuth::new(TEST_AGENT_TOKEN));
    let server = AgentServer::new(
        "127.0.0.1:0",
        TEST_AGENT_ID,
        None,
        "/tmp".to_string(),
        tmp.path().to_string_lossy().as_ref(),
        AttachMode::Plain,
        AgentServerContext {
            resize,
            auth: Arc::clone(&auth),
            mutations: Arc::clone(&mutations),
            tmux: Arc::new(SessionManager::new()),
            session_metadata: Arc::new(SessionMetadataStore::with_root(
                Arc::new(SessionManager::new()),
                tmp.path().join("sessions"),
            )),
            terminal_cols: nession_common::config::DEFAULT_TERMINAL_COLS,
            handshake_policy: Default::default(),
            #[cfg(unix)]
            discovery: None,
        },
    )?;
    let (handle, addr) = server.start().await?;

    Ok((addr, handle, auth, mutations))
}

/// Start a real Agent server whose FileOps read `root` (#4869).
///
/// The returned `file_ops` is the *same* instance the AgentServer serves over
/// P2P, so a Server-relayed directory command reads the host the Agent owns.
async fn start_file_agent_server(
    root: &std::path::Path,
) -> anyhow::Result<(
    std::net::SocketAddr,
    nession_agent::server::ServerHandle,
    nession_agent::execution::MutationLane,
    Arc<nession_agent::fs::ops::FileOps>,
)> {
    let mutations = nession_agent::execution::mutation_scheduler();
    let (resize, _resize_updates) = nession_agent::server::ResizeReporter::new();
    let auth = Arc::new(P2pAuth::new(TEST_AGENT_TOKEN));
    let root = root.to_string_lossy().to_string();
    let server = AgentServer::new(
        "127.0.0.1:0",
        TEST_AGENT_ID,
        None,
        root.clone(),
        root.as_str(),
        AttachMode::Plain,
        AgentServerContext {
            resize,
            auth: Arc::clone(&auth),
            mutations: Arc::clone(&mutations),
            tmux: Arc::new(SessionManager::new()),
            session_metadata: Arc::new(SessionMetadataStore::with_root(
                Arc::new(SessionManager::new()),
                std::path::Path::new(&root).join("sessions"),
            )),
            terminal_cols: nession_common::config::DEFAULT_TERMINAL_COLS,
            handshake_policy: Default::default(),
            #[cfg(unix)]
            discovery: None,
        },
    )?;
    let file_ops = server.file_ops();
    let (handle, addr) = server.start().await?;
    Ok((addr, handle, mutations, file_ops))
}

/// Connect to central server and register an agent, returning the handle.
async fn register_agent_with_server(
    server_addr: std::net::SocketAddr,
    agent_id: &str,
    auth_token: &str,
    agent_port: u16,
    mutations: nession_agent::execution::MutationLane,
) -> anyhow::Result<nession_agent::connection::ServerClientHandle> {
    register_agent_with_server_impl(
        server_addr,
        agent_id,
        auth_token,
        agent_port,
        mutations,
        None,
    )
    .await
}

/// Register the same Agent, additionally serving directory commands from the
/// exact FileOps instance its P2P surface uses (#4869).
async fn register_agent_with_files(
    server_addr: std::net::SocketAddr,
    agent_id: &str,
    auth_token: &str,
    agent_port: u16,
    mutations: nession_agent::execution::MutationLane,
    file_ops: Arc<nession_agent::fs::ops::FileOps>,
) -> anyhow::Result<nession_agent::connection::ServerClientHandle> {
    register_agent_with_server_impl(
        server_addr,
        agent_id,
        auth_token,
        agent_port,
        mutations,
        Some(file_ops),
    )
    .await
}

async fn register_agent_with_server_impl(
    server_addr: std::net::SocketAddr,
    agent_id: &str,
    auth_token: &str,
    agent_port: u16,
    mutations: nession_agent::execution::MutationLane,
    file_ops: Option<Arc<nession_agent::fs::ops::FileOps>>,
) -> anyhow::Result<nession_agent::connection::ServerClientHandle> {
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
        format!("ws://{server_addr}"),
        auth_token,
        agent_id,
        "test-host",
        "127.0.0.1",
        agent_port,
        None,   // connect_url
        vec![], // addresses
        None,   // display_name
        metadata,
        Arc::new(SessionManager::new()),
        "/tmp".to_string(),
        // A real registry: this chain goes through a real nession-server, which
        // refuses a registration with no manifest. `served_descriptors` is what
        // `main` composes, so this chain carries the manifest an agent really
        // sends rather than a subset of it.
        Some(Arc::new(nession_agent::extension::ExtensionRegistry::new(
            agent_id,
            Vec::new(),
            nession_agent::protocol::served_descriptors()?,
        )?)),
        nession_common::SecretString::new(TEST_AGENT_TOKEN),
        mutations,
    );
    let client = match file_ops {
        Some(file_ops) => client.with_file_ops(file_ops),
        None => client,
    };

    Ok(client.connect_and_run().await?.0)
}

// ---------------------------------------------------------------------------
// 1. Full Agent-Server Integration
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_full_agent_server_integration() {
    // Start a real central server.
    let (server_addr, server_handle, _db_dir) = start_test_server("test-token").await.unwrap();

    // Start a real agent server.
    let (agent_addr, agent_handle, _, agent_mutations) = start_test_agent_server().await.unwrap();

    // Register agent with central server.
    let client_handle = register_agent_with_server(
        server_addr,
        "e2e-agent-1",
        "test-token",
        agent_addr.port(),
        Arc::clone(&agent_mutations),
    )
    .await
    .unwrap();

    // Give it time to register.
    tokio::time::sleep(Duration::from_millis(200)).await;

    // Start heartbeat loop.
    let heartbeat = HeartbeatLoop::new(
        client_handle.clone(),
        Arc::new(SessionManager::new()),
        1, // 1 second for testing
    );
    let heartbeat_shutdown = heartbeat.shutdown_handle();
    tokio::spawn(async move {
        let _ = heartbeat.run().await;
    });

    // Wait for a heartbeat to be sent.
    tokio::time::sleep(Duration::from_millis(1500)).await;

    // Clean shutdown.
    heartbeat_shutdown.shutdown().await.ok();
    client_handle.shutdown().await.ok();
    agent_handle.shutdown().await.ok();
    server_handle.abort();

    // Clean up database.
}

// ---------------------------------------------------------------------------
// 2. Client Connects to Agent via P2P
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_client_connects_to_agent_via_p2p() {
    // Start agent server.
    let (agent_addr, agent_handle, auth, _agent_mutations) =
        start_test_agent_server().await.unwrap();

    // Connect a client directly to the agent.
    let (mut sink, mut stream) = connect(&auth, agent_addr).await.unwrap();

    // Send a session.list request.
    let req = new_message(agent_msg_types::SESSION_LIST, serde_json::json!({}));
    let json = serde_json::to_string(&req).unwrap();
    sink.send(WsMessage::Text(json)).await.unwrap();

    // Wait for response.
    let response = tokio::time::timeout(Duration::from_secs(2), stream.next())
        .await
        .expect("timeout waiting for response")
        .expect("stream ended")
        .expect("websocket error");

    if let WsMessage::Text(text) = response {
        let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed["msg_type"], agent_msg_types::OK);
        assert!(parsed["payload"]["sessions"].is_array());
        // Nession-owned transport fields are snake_case (#3371): the typed
        // response's multi-word key must arrive under its contract spelling.
        assert!(
            parsed["payload"]["stale_agents"].is_array(),
            "the P2P reply must carry `stale_agents`: {parsed}"
        );
        assert!(
            parsed["payload"].get("staleAgents").is_none(),
            "the retired camelCase key must not be on the P2P wire: {parsed}"
        );
    } else {
        panic!("Expected text message");
    }

    agent_handle.shutdown().await.ok();
}

// ---------------------------------------------------------------------------
// 3. Terminal I/O Through Full Chain
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_terminal_io_through_full_chain() {
    let tmux = SessionManager::new();
    let session = TestSession::new("e2e-io");
    let session_name = session.name().to_string();

    // Create a tmux session.
    tmux.create_session(&session_name, 80, 24, "/tmp", &[])
        .await
        .unwrap();

    // Start agent server.
    let (agent_addr, agent_handle, auth, _agent_mutations) =
        start_test_agent_server().await.unwrap();

    // The dial comes after the session does: the credential it presents is bound
    // to `session_name`, which is generated per run.
    let (mut sink, mut stream) = connect(&auth, agent_addr).await.unwrap();

    // Attach to session.
    let attach = ClientAttachPayload {
        session_name: session_name.to_string(),
        width: 80,
        height: 24,
        // Stated, therefore authoritative — what a client predating the field
        // says by saying nothing (#1265).
        size_known: None,
        env_snapshots: Vec::new(),
        needs_bootstrap: None,
        subscription_id: None,
    };
    let req = new_message(agent_msg_types::CLIENT_ATTACH, attach);
    let json = serde_json::to_string(&req).unwrap();
    sink.send(WsMessage::Text(json)).await.unwrap();

    // Wait for attach response.  The agent may send terminal.output
    // (scrollback capture) before the ok response.  Read until we see ok.
    //
    // Deliberately does not also assert that no `terminal.resize` arrives: the
    // announcement this arm used to make (#1187) is sent from a spawned task,
    // so it lands *after* the ok and a frame scan here cannot see it — measured
    // by re-adding the announcement and watching this test still pass. The
    // observable harm is the browser's grid, which is what
    // `e2e/specs/terminal-io.spec.ts`'s `a viewport resize reaches the PTY`
    // asserts, and that test is where the regression is pinned.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let response = tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await
            .expect("timeout waiting for attach response")
            .expect("stream ended")
            .expect("error reading attach response");

        if let WsMessage::Text(text) = response {
            let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
            let msg_type = parsed["msg_type"].as_str().unwrap_or("");
            if msg_type == agent_msg_types::OK {
                break;
            }
            // Skip the scrollback capture.
        }
        if tokio::time::Instant::now() > deadline {
            panic!("timed out waiting for ok response to client.attach");
        }
    }

    // Send terminal input immediately — post-attach sleep breaks macOS PTY writes.
    use base64::Engine;
    let input = base64::engine::general_purpose::STANDARD.encode(b"echo test123\n");
    let payload = nession_agent::server::websocket::TerminalInputPayload {
        session_name: session_name.to_string(),
        data: input,
        control_generation: None,
        input_epoch: None,
        seq_start: None,
        seq_end: None,
    };
    let req = new_message(agent_msg_types::TERMINAL_INPUT, payload);
    let json = serde_json::to_string(&req).unwrap();
    sink.send(WsMessage::Text(json)).await.unwrap();

    // Wait for terminal output.
    tokio::time::sleep(Duration::from_millis(1000)).await;

    let mut got_output = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(500), stream.next()).await {
            Ok(Some(Ok(WsMessage::Text(text)))) => {
                let msg: nession_agent::server::websocket::Message<serde_json::Value> =
                    serde_json::from_str(&text).unwrap();
                if msg.msg_type == agent_msg_types::TERMINAL_OUTPUT {
                    let b64 = msg.payload.get("data").unwrap().as_str().unwrap();
                    let decoded = base64::engine::general_purpose::STANDARD
                        .decode(b64)
                        .unwrap();
                    if String::from_utf8_lossy(&decoded).contains("test123") {
                        got_output = true;
                        break;
                    }
                }
            }
            _ => break,
        }
    }

    // Detach.
    let detach = ClientDetachPayload {
        session_name: session_name.to_string(),
    };
    let req = new_message(agent_msg_types::CLIENT_DETACH, detach);
    let json = serde_json::to_string(&req).unwrap();
    sink.send(WsMessage::Text(json)).await.unwrap();

    // Clean up.
    tmux.kill_session(&session_name).await.ok();
    agent_handle.shutdown().await.ok();

    assert!(got_output, "expected terminal output containing 'test123'");
}

/// #2877 SC-01/SC-03: a negotiated progress notification has **no reply**, and
/// an authenticated claim beyond the subscriber's actually issued frontier
/// produces exactly one reconcile-required notice for the episode.
#[tokio::test]
async fn test_terminal_progress_notification_is_response_less_and_coalesces_one_reconcile() {
    use nession_agent::server::websocket::{
        TerminalOutputProgressPayload, TerminalReconcileAction, TerminalReconcileReason,
    };
    use tokio::time::Instant;

    let tmux = SessionManager::new();
    let session = TestSession::new("e2e-progress");
    let session_name = session.name().to_string();
    tmux.create_session(&session_name, 80, 24, "/tmp", &[])
        .await
        .unwrap();

    let (agent_addr, agent_handle, auth, _agent_mutations) =
        start_test_agent_server().await.unwrap();
    let (mut sink, mut stream) = connect(&auth, agent_addr).await.unwrap();

    let attach = ClientAttachPayload {
        session_name: session_name.to_string(),
        width: 80,
        height: 24,
        size_known: None,
        env_snapshots: Vec::new(),
        needs_bootstrap: None,
        subscription_id: None,
    };
    let req = new_message(agent_msg_types::CLIENT_ATTACH, attach);
    sink.send(WsMessage::Text(serde_json::to_string(&req).unwrap()))
        .await
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    let attached = loop {
        let response = tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await
            .expect("timeout waiting for attach response")
            .expect("stream ended")
            .expect("error reading attach response");
        if let WsMessage::Text(text) = response {
            let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
            if parsed["msg_type"] == agent_msg_types::OK {
                break parsed;
            }
        }
        assert!(
            Instant::now() <= deadline,
            "timed out waiting for attach reply"
        );
    };
    let subscriber_generation = attached["payload"]["subscriber_generation"]
        .as_u64()
        .expect("the Agent mints a subscription generation");
    let stream_epoch = attached["payload"]["stream_epoch"]
        .as_u64()
        .expect("the Agent names its stream epoch");
    assert!(
        attached["payload"]["terminal_capabilities"]
            .as_array()
            .expect("a new Agent negotiates notification support")
            .iter()
            .any(|cap| cap == "terminal-progress-notifications-v1"),
        "the attach reply must state the progress capability"
    );

    // Two reports beyond the issued frontier. The first opens one episode; the
    // second is the same unresolved episode and must not add a notice.
    let mut progress_ids = Vec::new();
    for _ in 0..2 {
        let payload = TerminalOutputProgressPayload {
            session_name: session_name.clone(),
            subscriber_generation,
            stream_epoch,
            renderer_generation: 7,
            applied_through: 1_000_000,
        };
        let req = new_message(agent_msg_types::TERMINAL_OUTPUT_PROGRESS, payload);
        progress_ids.push(req.id.clone());
        sink.send(WsMessage::Text(serde_json::to_string(&req).unwrap()))
            .await
            .unwrap();
    }

    let mut notices = Vec::new();
    let mut replied_to_progress = false;
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(200), stream.next()).await {
            Ok(Some(Ok(WsMessage::Text(text)))) => {
                let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
                if progress_ids
                    .iter()
                    .any(|id| Some(id.as_str()) == parsed["id"].as_str())
                {
                    replied_to_progress = true;
                }
                if parsed["msg_type"] == agent_msg_types::TERMINAL_RECONCILE_REQUIRED {
                    notices.push(parsed);
                }
            }
            Ok(Some(Ok(_))) => {}
            Ok(Some(Err(error))) => panic!("agent stream failed: {error}"),
            Ok(None) => panic!("agent stream ended before the notice"),
            Err(_) => {} // idle tick; keep reading until the deadline
        }
    }

    assert!(
        !replied_to_progress,
        "an ordinary progress notification must never receive an ok/error reply"
    );
    assert_eq!(notices.len(), 1, "one notice per unresolved episode");
    let notice = &notices[0]["payload"];
    assert_eq!(notice["session_name"], session_name);
    assert_eq!(notice["subscriber_generation"], subscriber_generation);
    assert_eq!(notice["stream_epoch"], stream_epoch);
    assert_eq!(notice["reason"], "progress-ahead-of-issued");
    assert_eq!(notice["action"], "resume");
    assert!(
        notice["renderer_generation"].is_null(),
        "no renderer is pinned by an unauditable ahead claim"
    );
    assert!(
        notice["head_seq"].as_u64().is_some(),
        "the notice names the Agent's authoritative head"
    );
    assert!(
        notice["first_available_seq"]
            .as_u64()
            .is_some_and(|floor| floor >= 1),
        "the notice names the retained-window floor it can replay"
    );
    // The reason/action strings are the contract's stable spelling.
    assert_eq!(
        serde_json::to_value(TerminalReconcileReason::ProgressAheadOfIssued).unwrap(),
        "progress-ahead-of-issued"
    );
    assert_eq!(
        serde_json::to_value(TerminalReconcileAction::Resume).unwrap(),
        "resume"
    );

    let detach = ClientDetachPayload {
        session_name: session_name.clone(),
    };
    let req = new_message(agent_msg_types::CLIENT_DETACH, detach);
    sink.send(WsMessage::Text(serde_json::to_string(&req).unwrap()))
        .await
        .unwrap();
    tmux.kill_session(&session_name).await.ok();
    agent_handle.shutdown().await.ok();
}

// ---------------------------------------------------------------------------
// 4. Session Lifecycle
// ---------------------------------------------------------------------------
#[tokio::test]
async fn test_session_lifecycle() {
    let _tmux = SessionManager::new();

    // Start agent server.
    let (agent_addr, agent_handle, auth, _agent_mutations) =
        start_test_agent_server().await.unwrap();

    // Connect client.
    let (mut sink, mut stream) = connect(&auth, agent_addr).await.unwrap();

    // Create a session.
    let session = TestSession::new("e2e-lifecycle");
    let session_name = session.name().to_string();
    let create = SessionCreatePayload {
        name: session_name.to_string(),
        width: 80,
        height: 24,
        working_dir: None,
        env_snapshots: Vec::new(),
        binding_profiles: Vec::new(),
        binding_revision: None,
        terminal_cols: None,
        sandbox: None,
        managed: None,
        initial_metadata: None,
        parent: None,
    };
    let req = new_message(agent_msg_types::SESSION_CREATE, create);
    let json = serde_json::to_string(&req).unwrap();
    sink.send(WsMessage::Text(json)).await.unwrap();

    // Wait for response.
    let text = next_text_frame(&mut stream, "the create-session reply").await;
    let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(parsed["msg_type"], agent_msg_types::OK);

    // List sessions.
    let req = new_message(agent_msg_types::SESSION_LIST, serde_json::json!({}));
    let json = serde_json::to_string(&req).unwrap();
    sink.send(WsMessage::Text(json)).await.unwrap();

    let text = next_text_frame(&mut stream, "the session-list reply").await;
    let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(parsed["msg_type"], agent_msg_types::OK);
    let sessions = parsed["payload"]["sessions"].as_array().unwrap();
    assert!(sessions.iter().any(|s| s["name"] == session_name.as_str()));

    // Kill the session (legacy name-addressed wire).
    let kill = SessionKillPayload {
        name: session_name.to_string(),
        expected_instance_id: None,
    };
    let req = new_message(agent_msg_types::SESSION_KILL, kill);
    let json = serde_json::to_string(&req).unwrap();
    sink.send(WsMessage::Text(json)).await.unwrap();

    let text = next_text_frame(&mut stream, "the kill-session reply").await;
    let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(parsed["msg_type"], agent_msg_types::OK);

    agent_handle.shutdown().await.ok();
}

// ---------------------------------------------------------------------------
// 5. Agent Reconnects After Server Restart
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_agent_reconnects_after_server_restart() {
    let (server_addr1, server_handle1, db_dir1) =
        start_test_server("reconnect-token").await.unwrap();

    // Start agent server.
    let (agent_addr, agent_handle, _, agent_mutations) = start_test_agent_server().await.unwrap();

    // Register with first server.
    let client_handle = register_agent_with_server(
        server_addr1,
        "reconnect-agent",
        "reconnect-token",
        agent_addr.port(),
        Arc::clone(&agent_mutations),
    )
    .await
    .unwrap();

    tokio::time::sleep(Duration::from_millis(200)).await;

    // Kill the first server.
    server_handle1.abort();
    drop(db_dir1); // removes server 1's database, as before

    // Start a new server on a different port.
    let (server_addr2, server_handle2, _db_dir2) =
        start_test_server("reconnect-token").await.unwrap();

    // The agent's ServerClient has automatic reconnection, but we need to manually
    // reconnect for this test since we changed server addresses.
    client_handle.shutdown().await.ok();
    tokio::time::sleep(Duration::from_millis(100)).await;

    // Reconnect to new server.
    let client_handle2 = register_agent_with_server(
        server_addr2,
        "reconnect-agent",
        "reconnect-token",
        agent_addr.port(),
        Arc::clone(&agent_mutations),
    )
    .await
    .unwrap();

    tokio::time::sleep(Duration::from_millis(200)).await;

    // Clean up.
    client_handle2.shutdown().await.ok();
    agent_handle.shutdown().await.ok();
    server_handle2.abort();
}

// ---------------------------------------------------------------------------
// 6. Multiple Agents Register
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_multiple_agents_register() {
    let (server_addr, server_handle, _db_dir) = start_test_server("multi-token").await.unwrap();

    // Start multiple agent servers.
    let (agent_addr1, agent_handle1, _, _agent_mutations1) =
        start_test_agent_server().await.unwrap();
    let (agent_addr2, agent_handle2, _, _agent_mutations2) =
        start_test_agent_server().await.unwrap();
    let (agent_addr3, agent_handle3, _, agent_mutations3) =
        start_test_agent_server().await.unwrap();

    // Register all agents.
    let handle1 = register_agent_with_server(
        server_addr,
        "multi-agent-1",
        "multi-token",
        agent_addr1.port(),
        Arc::clone(&agent_mutations3),
    )
    .await
    .unwrap();

    let handle2 = register_agent_with_server(
        server_addr,
        "multi-agent-2",
        "multi-token",
        agent_addr2.port(),
        Arc::clone(&agent_mutations3),
    )
    .await
    .unwrap();

    let handle3 = register_agent_with_server(
        server_addr,
        "multi-agent-3",
        "multi-token",
        agent_addr3.port(),
        Arc::clone(&agent_mutations3),
    )
    .await
    .unwrap();

    tokio::time::sleep(Duration::from_millis(300)).await;

    // All agents should be registered (we can't easily verify this without
    // querying the server, but the test ensures no errors occur).

    // Clean up.
    handle1.shutdown().await.ok();
    handle2.shutdown().await.ok();
    handle3.shutdown().await.ok();
    agent_handle1.shutdown().await.ok();
    agent_handle2.shutdown().await.ok();
    agent_handle3.shutdown().await.ok();
    server_handle.abort();
}

// ---------------------------------------------------------------------------
// 7. Graceful Shutdown
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_graceful_shutdown() {
    let (server_addr, server_handle, _db_dir) = start_test_server("shutdown-token").await.unwrap();
    let (agent_addr, agent_handle, _, agent_mutations) = start_test_agent_server().await.unwrap();

    // Register agent.
    let client_handle = register_agent_with_server(
        server_addr,
        "shutdown-agent",
        "shutdown-token",
        agent_addr.port(),
        Arc::clone(&agent_mutations),
    )
    .await
    .unwrap();

    // Start heartbeat.
    let heartbeat = HeartbeatLoop::new(client_handle.clone(), Arc::new(SessionManager::new()), 10);
    let heartbeat_shutdown = heartbeat.shutdown_handle();
    tokio::spawn(async move {
        let _ = heartbeat.run().await;
    });

    // Start session watcher.
    let watcher = SessionWatcher::new(client_handle.clone(), Arc::new(SessionManager::new()), 5);
    let watcher_shutdown = watcher.shutdown_handle();
    tokio::spawn(async move {
        let _ = watcher.run().await;
    });

    tokio::time::sleep(Duration::from_millis(200)).await;

    // Send shutdown signals in reverse order.
    watcher_shutdown.shutdown().await.ok();
    heartbeat_shutdown.shutdown().await.ok();
    client_handle.shutdown().await.ok();
    agent_handle.shutdown().await.ok();
    server_handle.abort();

    // Give everything time to shut down cleanly.
    tokio::time::sleep(Duration::from_millis(100)).await;
}

// ---------------------------------------------------------------------------
// 9. Explicit-Agent directory routing (#4869)
// ---------------------------------------------------------------------------

type ServerWs =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

fn server_timestamp() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// A reply field by JSON pointer; missing fields read as `null` so assertions
/// fail with the full reply instead of panicking.
fn reply_field<'a>(reply: &'a serde_json::Value, pointer: &str) -> &'a serde_json::Value {
    reply.pointer(pointer).unwrap_or(&serde_json::Value::Null)
}

/// Read frames until the correlated reply for `id` arrives; the Server may push
/// an unrelated snapshot first.
async fn next_server_reply(ws: &mut ServerWs, id: &str) -> anyhow::Result<serde_json::Value> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        match tokio::time::timeout(Duration::from_millis(500), ws.next()).await {
            Ok(Some(Ok(WsMessage::Text(text)))) => {
                let value: serde_json::Value = serde_json::from_str(&text)?;
                if value.get("id").and_then(serde_json::Value::as_str) == Some(id) {
                    return Ok(value);
                }
            }
            Ok(Some(Ok(_))) => {}
            Ok(Some(Err(error))) => anyhow::bail!("server websocket error: {error}"),
            Ok(None) => anyhow::bail!("server closed before replying to {id}"),
            Err(_) if tokio::time::Instant::now() >= deadline => {
                anyhow::bail!("timed out waiting for {id}")
            }
            Err(_) => {}
        }
    }
}

async fn connect_server_client(
    server_addr: std::net::SocketAddr,
    token: &str,
) -> anyhow::Result<ServerWs> {
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{server_addr}")).await?;
    let auth = serde_json::json!({
        "msg_type": "server.auth",
        "id": "auth-1",
        "timestamp": server_timestamp(),
        "payload": { "auth_token": token },
    });
    ws.send(WsMessage::Text(serde_json::to_string(&auth)?))
        .await?;
    let reply = next_server_reply(&mut ws, "auth-1").await?;
    anyhow::ensure!(
        reply_field(&reply, "/payload/status") == "success",
        "client authentication must succeed: {reply}"
    );
    Ok(ws)
}

async fn request_directory(
    ws: &mut ServerWs,
    id: &str,
    agent_id: &str,
    path: &std::path::Path,
    limit: Option<u32>,
) -> anyhow::Result<serde_json::Value> {
    let path = path.to_string_lossy();
    let payload = match limit {
        Some(limit) => serde_json::json!({ "agent_id": agent_id, "path": path, "limit": limit }),
        None => serde_json::json!({ "agent_id": agent_id, "path": path }),
    };
    let request = serde_json::json!({
        "msg_type": "server.agent.directory.list",
        "id": id,
        "timestamp": server_timestamp(),
        "payload": payload,
    });
    ws.send(WsMessage::Text(serde_json::to_string(&request)?))
        .await?;
    next_server_reply(ws, id).await
}

fn entry_names(reply: &serde_json::Value) -> Vec<String> {
    reply_field(reply, "/payload/entries")
        .as_array()
        .map(|entries| {
            entries
                .iter()
                .filter_map(|entry| entry.get("name").and_then(serde_json::Value::as_str))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn test_directory_listing_is_addressed_to_the_named_agent() {
    let root_a = tempfile::tempdir().unwrap();
    let root_b = tempfile::tempdir().unwrap();
    let workspace_a = root_a.path().join("workspace");
    let workspace_b = root_b.path().join("workspace");
    for name in ["alpha", "beta", "gamma"] {
        std::fs::create_dir_all(workspace_a.join(name)).unwrap();
    }
    std::fs::write(workspace_a.join("notes.txt"), "not a directory").unwrap();
    std::fs::create_dir_all(workspace_b.join("only-on-b")).unwrap();

    let (server_addr, server_handle, _db_dir) = start_test_server("test-token").await.unwrap();
    let (agent_a_addr, agent_a_handle, agent_a_mutations, agent_a_files) =
        start_file_agent_server(root_a.path()).await.unwrap();
    let (agent_b_addr, agent_b_handle, agent_b_mutations, agent_b_files) =
        start_file_agent_server(root_b.path()).await.unwrap();
    let client_a = register_agent_with_files(
        server_addr,
        "agent-a",
        "test-token",
        agent_a_addr.port(),
        agent_a_mutations,
        agent_a_files,
    )
    .await
    .unwrap();
    let client_b = register_agent_with_files(
        server_addr,
        "agent-b",
        "test-token",
        agent_b_addr.port(),
        agent_b_mutations,
        agent_b_files,
    )
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;

    let mut ws = connect_server_client(server_addr, "test-token")
        .await
        .unwrap();

    // Agent A answers from A's own filesystem; files and order are the Agent's
    // contract (directories only, name-sorted).
    let reply_a = request_directory(&mut ws, "dir-a", "agent-a", &workspace_a, None)
        .await
        .unwrap();
    assert_eq!(reply_a["payload"]["success"], true, "{reply_a}");
    assert_eq!(entry_names(&reply_a), vec!["alpha", "beta", "gamma"]);

    // Agent B is a different host: the same request names B and returns B's
    // tree. A cached or "any Agent" answer would return A's names.
    let reply_b = request_directory(&mut ws, "dir-b", "agent-b", &workspace_b, None)
        .await
        .unwrap();
    assert_eq!(reply_b["payload"]["success"], true, "{reply_b}");
    assert_eq!(entry_names(&reply_b), vec!["only-on-b"]);

    // A missing directory is the Agent's answer, relayed with its taxonomy
    // rather than silently becoming an empty listing.
    let reply_missing = request_directory(
        &mut ws,
        "dir-missing",
        "agent-a",
        &workspace_a.join("missing"),
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        reply_missing["payload"]["success"], false,
        "{reply_missing}"
    );
    assert_eq!(reply_missing["payload"]["error_kind"], "not_found");

    // The result bound is expressed, not silently applied.
    let reply_limited = request_directory(&mut ws, "dir-limit", "agent-a", &workspace_a, Some(2))
        .await
        .unwrap();
    assert_eq!(reply_limited["payload"]["success"], true, "{reply_limited}");
    assert_eq!(entry_names(&reply_limited), vec!["alpha", "beta"]);
    assert_eq!(reply_limited["payload"]["truncated"], true);

    // An Agent that is not connected is reported, never guessed.
    let reply_offline =
        request_directory(&mut ws, "dir-offline", "agent-missing", &workspace_a, None)
            .await
            .unwrap();
    assert_eq!(
        reply_offline["payload"]["success"], false,
        "{reply_offline}"
    );
    assert_eq!(reply_offline["payload"]["error_kind"], "offline");

    client_a.shutdown().await.ok();
    client_b.shutdown().await.ok();
    agent_a_handle.shutdown().await.ok();
    agent_b_handle.shutdown().await.ok();
    server_handle.abort();
}
