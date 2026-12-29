use nession_agent::config::AttachMode;
use nession_agent::server::ResizeReporter;
use nession_agent::session::metadata::SessionMetadataStore;
use serde::{Deserialize, Serialize};
use tokio_tungstenite::connect_async;
const TEST_AGENT_TOKEN: &str = "test-agent-token-000000";
async fn start_test_server_with(
    tls: Option<(
        Vec<rustls::pki_types::CertificateDer<'static>>,
        rustls::pki_types::PrivateKeyDer<'static>,
    )>,
    handshake_policy: P2pHandshakePolicy,
) -> (SocketAddr, ServerHandle, Arc<P2pAuth>) {
    start_test_server_with_token(tls, handshake_policy, TEST_AGENT_TOKEN).await
}
/// Start a test server with an explicit TLS identity, admission policy and
/// Agent Token (#2653, #3440).
///
/// The policy is the whole point of the pre-authentication tests: a small
/// `max_pending` makes saturation observable with a handful of sockets, and
/// a short `timeout` proves the deadline without waiting ten seconds.
async fn start_test_server_with_token(
    tls: Option<(
        Vec<rustls::pki_types::CertificateDer<'static>>,
        rustls::pki_types::PrivateKeyDer<'static>,
    )>,
    handshake_policy: P2pHandshakePolicy,
    token: &str,
) -> (SocketAddr, ServerHandle, Arc<P2pAuth>) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (resize, _resize_updates) = ResizeReporter::new();
    // Built before `start`, which consumes the server: the verifier is an
    // `Arc` shared with the running listener, so this is the token the
    // listener checks.
    let auth = Arc::new(P2pAuth::new(token));
    let server = AgentServer::new(
        "127.0.0.1:0",
        "test-agent",
        tls,
        "/tmp".to_string(),
        tmp.path().to_string_lossy().as_ref(),
        AttachMode::Plain,
        AgentServerContext {
            resize,
            auth: Arc::clone(&auth),
            mutations: nession_agent::execution::mutation_scheduler(),
            tmux: Arc::new(SessionManager::new()),
            session_metadata: Arc::new(SessionMetadataStore::with_root(
                Arc::new(SessionManager::new()),
                tmp.path().join("session-metadata"),
            )),
            terminal_cols: nession_common::config::DEFAULT_TERMINAL_COLS,
            handshake_policy,
            #[cfg(unix)]
            discovery: None,
        },
    )
    .expect("server creation should succeed");
    // Leak the TempDir so the sandbox root persists for the server lifetime.
    Box::leak(Box::new(tmp));
    let (handle, addr) = server.start().await.expect("start should succeed");
    (addr, handle, auth)
}
/// Complete the upgrade without authenticating.
///
/// The upgrade is not authentication (#3440): it succeeds for any peer, and
/// the socket carries nothing until `client.auth` is the first frame. Refusal
/// tests start here, and so does a test that has to send its own
/// authentication frame.
async fn dial_plain(addr: SocketAddr) -> (WsSink, WsStream) {
    let (ws_stream, _response) = connect_async(format!("ws://{addr}"))
        .await
        .expect("the upgrade succeeds");
    ws_stream.split()
}
/// Send `client.auth` as the connection's first frame and assert it is
/// accepted.
///
/// One frame, one answer: the Agent claims the identity before it reads the
/// next frame, so a caller that reached this line holds an authenticated
/// socket.
async fn authenticate_connection(
    sink: &mut WsSink,
    stream: &mut WsStream,
    token: &str,
    client_id: Option<&str>,
) {
    let request = new_message(
        msg_types::CLIENT_AUTH,
        ClientAuthPayload {
            auth_token: token.into(),
            client_id: client_id.map(str::to_string),
            capabilities: Vec::new(),
        },
    );
    let response: Message<AuthResponsePayload> = send_and_receive(sink, stream, &request).await;
    assert_eq!(response.msg_type, msg_types::OK);
    assert_eq!(response.payload.status, "success");
    if let Some(client_id) = client_id {
        assert_eq!(response.payload.client_id.as_deref(), Some(client_id));
    }
}

use nession_agent::p2p_auth::P2pAuth;
use nession_agent::server::ServerHandle;
use std::net::SocketAddr;
type WsSink = futures_util::stream::SplitSink<
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
    WsMessage,
>;
type WsStream = futures_util::stream::SplitStream<
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
>;
fn now_timestamp() -> u64 {
    chrono::Utc::now().timestamp().unsigned_abs()
}
async fn start_test_server_on(_port: u16) -> (SocketAddr, ServerHandle, Arc<P2pAuth>) {
    start_test_server_with(None, P2pHandshakePolicy::default()).await
}
/// Dial and authenticate as [`TEST_AGENT_TOKEN`].
///
/// A plain URL, then `client.auth`: there is no token in the URL and no
/// per-session grant. The token is the Agent's whole trusted surface
/// (#3440), so one dial reaches every wire this module sends.
async fn connect_client(auth: &P2pAuth, addr: SocketAddr) -> (WsSink, WsStream) {
    assert!(
        auth.verify(TEST_AGENT_TOKEN),
        "the token a test dial presents must be the one its server verifies"
    );
    let (mut sink, mut stream) = dial_plain(addr).await;
    authenticate_connection(&mut sink, &mut stream, TEST_AGENT_TOKEN, None).await;
    (sink, stream)
}
/// Send a JSON request and receive the matching JSON response.
/// Skips over unsolicited messages (e.g., terminal.output) that may
/// arrive from background tasks.
async fn send_and_receive<S, R>(
    sink: &mut WsSink,
    stream: &mut WsStream,
    request: &Message<S>,
) -> Message<R>
where
    S: Serialize,
    R: for<'de> Deserialize<'de>,
{
    let json = serde_json::to_string(request).unwrap();
    let request_id = request.id.clone();
    sink.send(WsMessage::Text(json)).await.unwrap();

    loop {
        let msg = stream.next().await.unwrap().unwrap();
        match msg {
            WsMessage::Text(text) => {
                // Parse as a raw value first to check the ID
                let raw: serde_json::Value = serde_json::from_str(&text).unwrap();
                if raw.get("id").and_then(|v| v.as_str()) == Some(&request_id) {
                    return serde_json::from_value(raw).unwrap();
                }
                // Skip messages that don't match our request ID
                // (e.g., terminal.output from background tasks)
            }
            // Skip pings, etc.
            _ => continue,
        }
    }
}

use crate::test_support::TestSession;
use base64::Engine as _;
use futures_util::{SinkExt, StreamExt};
use nession_agent::server::websocket::*;
use nession_agent::tmux::manager::SessionManager;
use std::sync::Arc;
use tokio_tungstenite::tungstenite::Message as WsMessage;

#[tokio::test]
async fn test_session_list_request() {
    let (addr, handle, auth) = start_test_server_on(18081).await;
    let (mut sink, mut stream) = connect_client(&auth, addr).await;

    let req = new_message(msg_types::SESSION_LIST, serde_json::json!({}));
    let resp: Message<serde_json::Value> = send_and_receive(&mut sink, &mut stream, &req).await;

    assert_eq!(resp.msg_type, msg_types::OK);
    assert_eq!(resp.id, req.id);
    // The response should contain a `sessions` field (may be empty).
    assert!(resp.payload.get("sessions").is_some());

    handle.shutdown().await.ok();
}

#[tokio::test]
async fn test_session_create_and_kill() {
    let (addr, handle, auth) = start_test_server_on(18082).await;
    let (mut sink, mut stream) = connect_client(&auth, addr).await;

    let session = TestSession::new("srv-create-kill");
    let session_name = session.name().to_string();

    // Pre-clean any session left over from a previous crashed/aborted run
    // so the create below doesn't hit a duplicate-name failure.
    SessionManager::new().kill_session(&session_name).await.ok();

    // Create a session.
    let create_payload = SessionCreatePayload {
        name: session_name.clone(),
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
    let create_req = new_message(msg_types::SESSION_CREATE, create_payload);
    let create_resp: Message<SessionCreateResponse> =
        send_and_receive(&mut sink, &mut stream, &create_req).await;

    assert_eq!(create_resp.msg_type, msg_types::OK);
    assert_eq!(create_resp.payload.name, session_name);

    // Kill the session (legacy name-addressed wire).
    let kill_payload = SessionKillPayload {
        name: session_name.clone(),
        expected_instance_id: None,
    };
    let kill_req = new_message(msg_types::SESSION_KILL, kill_payload);
    let kill_resp: Message<SessionKillResponse> =
        send_and_receive(&mut sink, &mut stream, &kill_req).await;

    assert_eq!(kill_resp.msg_type, msg_types::OK);
    assert_eq!(kill_resp.payload.name, session_name);

    handle.shutdown().await.ok();
}

#[tokio::test]
async fn test_client_attach_detach() {
    let (addr, handle, auth) = start_test_server_on(18083).await;

    // Create a real tmux session first so attach has something to
    // connect to.
    let tmux = SessionManager::new();
    let session = TestSession::new("srv-attach");
    let session_name = session.name().to_string();
    // Pre-clean any session left over from a previous crashed/aborted run
    // so the test is re-entrant (tmux rejects a duplicate session name).
    tmux.kill_session(&session_name).await.ok();
    tmux.create_session(&session_name, 80, 24, "/tmp", &[])
        .await
        .unwrap();

    // The dial comes after the session does: the credential it presents is
    // bound to `session_name`, which is generated per run.
    let (mut sink, mut stream) = connect_client(&auth, addr).await;

    // Attach via WebSocket.
    let attach_payload = ClientAttachPayload {
        session_name: session_name.to_string(),
        width: 80,
        height: 24,
        // Stated, therefore authoritative: these tests mean the size they
        // write, which is what a client predating the field says by saying
        // nothing (#1265).
        size_known: None,
        env_snapshots: Vec::new(),
        needs_bootstrap: None,
        subscription_id: None,
    };
    let attach_req = new_message(msg_types::CLIENT_ATTACH, attach_payload);
    let attach_resp: Message<ClientAttachResponse> =
        send_and_receive(&mut sink, &mut stream, &attach_req).await;

    assert_eq!(attach_resp.msg_type, msg_types::OK);
    assert_eq!(attach_resp.payload.session_name, session_name);

    // Detach.
    let detach_payload = ClientDetachPayload {
        session_name: session_name.to_string(),
    };
    let detach_req = new_message(msg_types::CLIENT_DETACH, detach_payload);
    let detach_resp: Message<ClientDetachResponse> =
        send_and_receive(&mut sink, &mut stream, &detach_req).await;

    assert_eq!(detach_resp.msg_type, msg_types::OK);
    assert_eq!(detach_resp.payload.session_name, session_name);

    // Cleanup the tmux session.
    tmux.kill_session(&session_name).await.ok();
    handle.shutdown().await.ok();
}

#[tokio::test]
async fn test_terminal_io_flow() {
    let (addr, handle, auth) = start_test_server_on(18084).await;

    let tmux = SessionManager::new();
    let session = TestSession::new("srv-io");
    let session_name = session.name().to_string();
    tmux.kill_session(&session_name).await.ok();
    tmux.create_session(&session_name, 80, 24, "/tmp", &[])
        .await
        .unwrap();

    // The dial comes after the session does: the credential it presents is
    // bound to `session_name`, which is generated per run.
    let (mut sink, mut stream) = connect_client(&auth, addr).await;

    // Attach.
    let attach_payload = ClientAttachPayload {
        session_name: session_name.to_string(),
        width: 80,
        height: 24,
        // Stated, therefore authoritative: these tests mean the size they
        // write, which is what a client predating the field says by saying
        // nothing (#1265).
        size_known: None,
        env_snapshots: Vec::new(),
        needs_bootstrap: None,
        subscription_id: None,
    };
    let attach_req = new_message(msg_types::CLIENT_ATTACH, attach_payload);
    let attach_resp: Message<ClientAttachResponse> =
        send_and_receive(&mut sink, &mut stream, &attach_req).await;
    assert_eq!(attach_resp.msg_type, msg_types::OK);

    // Send terminal input immediately — a post-attach sleep breaks macOS PTY
    // writes (EIO) while Linux CI tolerates either timing.
    use base64::Engine;
    let input_data = base64::engine::general_purpose::STANDARD.encode(b"echo hello\n");
    let input_payload = TerminalInputPayload {
        session_name: session_name.to_string(),
        data: input_data,
        control_generation: None,
        input_epoch: None,
        seq_start: None,
        seq_end: None,
    };
    let input_req = new_message(msg_types::TERMINAL_INPUT, input_payload);
    let input_resp: Message<OkPayload> = send_and_receive(&mut sink, &mut stream, &input_req).await;
    assert_eq!(input_resp.msg_type, msg_types::OK);

    // Wait for the shell to echo and produce output.
    // Increased from 1s — under LLVM instrumentation the shell startup
    // and command execution are slower.
    tokio::time::sleep(std::time::Duration::from_millis(2000)).await;

    // Read a terminal output message from the stream.
    let mut got_output = false;
    // Increased from 5s — under LLVM instrumentation terminal I/O is slower.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(std::time::Duration::from_secs(2), stream.next()).await {
            Ok(Some(Ok(WsMessage::Text(text)))) => {
                let msg: Message<serde_json::Value> = serde_json::from_str(&text).unwrap();
                if msg.msg_type == msg_types::TERMINAL_OUTPUT {
                    let data_b64 = msg.payload.get("data").unwrap().as_str().unwrap();
                    let decoded = base64::engine::general_purpose::STANDARD
                        .decode(data_b64)
                        .unwrap();
                    let output_str = String::from_utf8_lossy(&decoded);
                    if output_str.contains("hello") {
                        got_output = true;
                        break;
                    }
                }
            }
            Ok(Some(Ok(_))) => continue,
            _ => break,
        }
    }

    // Detach and clean up.
    let detach_payload = ClientDetachPayload {
        session_name: session_name.to_string(),
    };
    let detach_req = new_message(msg_types::CLIENT_DETACH, detach_payload);
    let _ = send_and_receive::<_, serde_json::Value>(&mut sink, &mut stream, &detach_req).await;

    tmux.kill_session(&session_name).await.ok();
    handle.shutdown().await.ok();

    assert!(
        got_output,
        "expected to receive terminal output containing 'hello'"
    );
}

#[tokio::test]
async fn test_capture_preview_valid_request_returns_base64() {
    let (addr, handle, auth) = start_test_server_on(0).await;

    let tmux = SessionManager::new();
    let session = TestSession::new("srv-preview");
    let session_name = session.name().to_string();
    tmux.kill_session(&session_name).await.ok();
    tmux.create_session(&session_name, 80, 24, "/tmp", &[])
        .await
        .unwrap();
    nession_agent::tmux::ops::TmuxDep::global()
        .ops()
        .send_keys(&session_name, "echo hello-from-preview")
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;

    // The dial comes after the session does: the credential it presents is
    // bound to `session_name`, which is generated per run.
    let (mut sink, mut stream) = connect_client(&auth, addr).await;

    let payload = SessionCapturePreviewPayload {
        session_name: session_name.clone(),
        lines: 100,
    };
    let req = new_message(msg_types::SESSION_CAPTURE_PREVIEW, payload);
    let resp: Message<SessionCapturePreviewResponse> =
        send_and_receive(&mut sink, &mut stream, &req).await;

    assert_eq!(resp.msg_type, msg_types::OK);
    assert!(!resp.payload.ansi_b64.is_empty());
    // Decode and check for the marker text.
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(&resp.payload.ansi_b64)
        .expect("valid base64");
    let text = String::from_utf8_lossy(&decoded);
    assert!(
        text.contains("hello-from-preview"),
        "expected decoded output to contain marker, got: {text:?}"
    );

    tmux.kill_session(&session_name).await.ok();
    handle.shutdown().await.ok();
}

#[tokio::test]
async fn test_terminal_input_invalid_base64() {
    let (addr, handle, auth) = start_test_server_on(18095).await;

    let tmux = SessionManager::new();
    let session = TestSession::new("srv-invalid-b64");
    let session_name = session.name().to_string();
    tmux.kill_session(&session_name).await.ok();
    tmux.create_session(&session_name, 80, 24, "/tmp", &[])
        .await
        .unwrap();

    // The dial comes after the session does: the credential it presents is
    // bound to `session_name`, which is generated per run.
    let (mut sink, mut stream) = connect_client(&auth, addr).await;

    // Attach first
    let attach_payload = ClientAttachPayload {
        session_name: session_name.to_string(),
        width: 80,
        height: 24,
        // Stated, therefore authoritative: these tests mean the size they
        // write, which is what a client predating the field says by saying
        // nothing (#1265).
        size_known: None,
        env_snapshots: Vec::new(),
        needs_bootstrap: None,
        subscription_id: None,
    };
    let attach_req = new_message(msg_types::CLIENT_ATTACH, attach_payload);
    let _ = send_and_receive::<_, serde_json::Value>(&mut sink, &mut stream, &attach_req).await;

    // Send invalid base64 data
    let input_payload = TerminalInputPayload {
        session_name: session_name.to_string(),
        data: "!!!not-valid-base64!!!".to_string(),
        control_generation: None,
        input_epoch: None,
        seq_start: None,
        seq_end: None,
    };
    let input_req = new_message(msg_types::TERMINAL_INPUT, input_payload);
    let input_resp: Message<ErrorPayload> =
        send_and_receive(&mut sink, &mut stream, &input_req).await;
    assert_eq!(input_resp.msg_type, msg_types::ERROR);
    assert_eq!(input_resp.payload.code, "decode_error");

    // Clean up
    let detach_payload = ClientDetachPayload {
        session_name: session_name.to_string(),
    };
    let detach_req = new_message(msg_types::CLIENT_DETACH, detach_payload);
    let _ = send_and_receive::<_, serde_json::Value>(&mut sink, &mut stream, &detach_req).await;

    tmux.kill_session(&session_name).await.ok();
    handle.shutdown().await.ok();
}

#[tokio::test]
async fn test_web_ui_sessions_list() {
    let (addr, handle, auth) = start_test_server_on(18099).await;
    let (mut sink, mut stream) = connect_client(&auth, addr).await;

    let req = new_message(msg_types::CLIENT_SESSIONS_LIST, serde_json::json!({}));
    let resp: Message<WebSessionsListResponse> =
        send_and_receive(&mut sink, &mut stream, &req).await;

    assert_eq!(resp.msg_type, msg_types::OK);
    // May be empty if no tmux sessions exist — just verify field exists
    let _ = resp.payload.sessions.len();

    handle.shutdown().await.ok();
}

#[tokio::test]
async fn test_web_ui_session_create_and_kill() {
    let (addr, handle, auth) = start_test_server_on(18101).await;
    let (mut sink, mut stream) = connect_client(&auth, addr).await;

    let session = TestSession::new("web-create-kill");
    let session_name = session.name().to_string();
    let expected_session_id = format!("test-agent:{session_name}");

    // Pre-clean
    SessionManager::new().kill_session(&session_name).await.ok();

    let create_payload = WebSessionCreatePayload {
        agent_id: "test-agent".to_string(),
        name: session_name.clone(),
        width: 100,
        height: 30,
        working_dir: None,
        terminal_cols: None,
        sandbox: None,
        initial_metadata: None,
        parent: None,
    };
    let create_req = new_message(msg_types::CLIENT_SESSION_CREATE, create_payload);
    let create_resp: Message<WebSessionCreateResponse> =
        send_and_receive(&mut sink, &mut stream, &create_req).await;

    assert_eq!(create_resp.msg_type, msg_types::OK);
    assert!(create_resp.payload.success);
    assert_eq!(
        create_resp.payload.session_id,
        Some(expected_session_id.clone())
    );

    // Kill via web UI
    let kill_payload = WebSessionKillPayload {
        session_id: expected_session_id,
    };
    let kill_req = new_message(msg_types::CLIENT_SESSION_KILL, kill_payload);
    let kill_resp: Message<WebSessionKillResponse> =
        send_and_receive(&mut sink, &mut stream, &kill_req).await;

    assert_eq!(kill_resp.msg_type, msg_types::OK);
    assert!(kill_resp.payload.success);

    handle.shutdown().await.ok();
}

/// A legal primary Session named like the scoped prefix is not an opaque
/// id: it stays attachable and killable by its bare name (#4601).
#[tokio::test]
async fn test_primary_session_named_like_a_scoped_id_stays_addressable() {
    let (addr, handle, auth) = start_test_server_on(18109).await;
    let (mut sink, mut stream) = connect_client(&auth, addr).await;

    let session_name = format!("s1_lookalike_{}", uuid::Uuid::new_v4().simple());
    let manager = SessionManager::new();
    manager
        .create_session(&session_name, 80, 24, "/tmp", &[])
        .await
        .expect("create the lookalike primary Session");
    assert!(session_name.starts_with("s1_"));
    // Created after the lookalike, so it is tmux's "current" Session: an
    // empty kill target would terminate this one instead.
    let anchor_name = format!("anchor_{}", uuid::Uuid::new_v4().simple());
    manager
        .create_session(&anchor_name, 80, 24, "/tmp", &[])
        .await
        .expect("create the anchor Session");

    let attach = ClientAttachPayload {
        session_name: session_name.clone(),
        width: 80,
        height: 24,
        size_known: None,
        env_snapshots: Vec::new(),
        needs_bootstrap: None,
        subscription_id: None,
    };
    let attach_req = new_message(msg_types::CLIENT_ATTACH, attach);
    let attach_resp: Message<ClientAttachResponse> =
        send_and_receive(&mut sink, &mut stream, &attach_req).await;
    assert_eq!(attach_resp.msg_type, msg_types::OK);
    assert_eq!(attach_resp.payload.session_name, session_name);

    let detach_req = new_message(
        msg_types::CLIENT_DETACH,
        ClientDetachPayload {
            session_name: session_name.clone(),
        },
    );
    let _: Message<serde_json::Value> = send_and_receive(&mut sink, &mut stream, &detach_req).await;

    let kill_req = new_message(
        msg_types::CLIENT_SESSION_KILL,
        WebSessionKillPayload {
            session_id: session_name,
        },
    );
    let kill_resp: Message<WebSessionKillResponse> =
        send_and_receive(&mut sink, &mut stream, &kill_req).await;
    assert_eq!(kill_resp.msg_type, msg_types::OK);
    assert!(
        kill_resp.payload.success,
        "a legacy-looking name must not be treated as a malformed scoped id: {:?}",
        kill_resp.payload.error
    );
    assert!(
        manager.get_session_cwd(&anchor_name).await.is_ok(),
        "the kill targeted the named Session, not tmux's current one"
    );

    // A malformed scoped id is not a valid id and must not become an
    // empty target; the anchor survives.
    let malformed = new_message(
        msg_types::CLIENT_SESSION_KILL,
        WebSessionKillPayload {
            session_id: "s1_!!not-base64".to_string(),
        },
    );
    let malformed_resp: Message<WebSessionKillResponse> =
        send_and_receive(&mut sink, &mut stream, &malformed).await;
    assert_eq!(malformed_resp.msg_type, msg_types::OK);
    assert!(!malformed_resp.payload.success);
    assert!(
        manager.get_session_cwd(&anchor_name).await.is_ok(),
        "a malformed scoped id must not kill the current Session"
    );
    manager.kill_session(&anchor_name).await.ok();

    handle.shutdown().await.ok();
}

/// One authenticated token reaches the whole trusted surface (#3440).
///
/// The per-session scope gate is gone: the explicit 0.x tradeoff is that
/// whoever holds the Agent Token holds the Agent. Session management and the
/// file sandbox answer the same connection, which is the replacement for the
/// narrow-credential refusal this test suite used to assert.
#[tokio::test]
async fn one_token_reaches_session_management_and_the_file_sandbox() {
    let (addr, handle, auth) = start_test_server_on(0).await;
    let (mut sink, mut stream) = connect_client(&auth, addr).await;

    let list: Message<serde_json::Value> = Message {
        msg_type: msg_types::SESSION_LIST.to_string(),
        id: "token-1".to_string(),
        timestamp: now_timestamp(),
        payload: serde_json::json!({}),
    };
    let listed: Message<serde_json::Value> = send_and_receive(&mut sink, &mut stream, &list).await;
    assert_eq!(listed.msg_type, msg_types::OK);

    let files: Message<serde_json::Value> = Message {
        msg_type: msg_types::FILE_LIST.to_string(),
        id: "token-2".to_string(),
        timestamp: now_timestamp(),
        payload: serde_json::json!({ "path": "." }),
    };
    let listed_files: Message<serde_json::Value> =
        send_and_receive(&mut sink, &mut stream, &files).await;
    assert_eq!(
        listed_files.msg_type,
        msg_types::OK,
        "the static token covers the file sandbox as well: {:?}",
        listed_files.payload
    );

    // And the connection is still usable afterwards.
    let ping: Message<serde_json::Value> = Message {
        msg_type: msg_types::CONTROL_PING.to_string(),
        id: "token-3".to_string(),
        timestamp: now_timestamp(),
        payload: serde_json::json!({}),
    };
    let pong: Message<serde_json::Value> = send_and_receive(&mut sink, &mut stream, &ping).await;
    assert_eq!(pong.msg_type, msg_types::CONTROL_PONG);

    handle.shutdown().await.ok();
}
