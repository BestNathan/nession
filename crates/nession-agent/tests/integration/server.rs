//! Integration tests for the agent WebSocket server.
//!
//! These tests exercise the public API of [`AgentServer`] end-to-end:
//! bind, connect, send requests, and receive responses. They require a
//! working tmux installation (same as the tmux manager / pty tests).

use super::{
    connect, connect_as, dial_plain, unique_session_name, TestSession, WsSink, WsStream,
    TEST_AGENT_ID, TEST_AGENT_TOKEN,
};
use futures_util::{SinkExt, StreamExt};
use nession_agent::config::AttachMode;
use nession_agent::execution::{mutation_scheduler, ResourceKey};
use nession_agent::p2p_auth::P2pAuth;
use nession_agent::server::websocket::{
    msg_types, new_message, AgentServer, AgentServerContext, ClientAttachPayload,
    ClientAttachResponse, ClientDetachPayload, ClientDetachResponse, OkPayload,
    SessionCreatePayload, SessionCreateResponse, SessionKillPayload, SessionKillResponse,
    SessionMetadataGetPayload, SessionMetadataResponse, SessionMetadataUpdatePayload,
};
use nession_agent::session::metadata::SessionMetadataStore;
use nession_agent::tmux::manager::SessionManager;
use nession_agent::tmux::ops::TmuxDep;
use nession_protocol::contracts::env::v1::{EnvFileRef, EnvSnapshot, EnvSource, SessionEnvProfile};
use nession_protocol::contracts::session::v1::{
    SessionInitialMetadata, SessionMetadataPatch, SessionMetadataPatchPayload,
};
use nession_runtime::lane::KeyedLane;
use serde::Serialize;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message as WsMessage;

/// Start a test server (OS picks a free port) and return the real bound
/// address + handle, together with the verifier its listener checks.
///
/// The verifier comes back so a dial can assert it presents the token this
/// listener honours; it is the same `Arc` the listener holds.
async fn start_server(
    _port: u16,
) -> anyhow::Result<(
    SocketAddr,
    nession_agent::server::ServerHandle,
    Arc<P2pAuth>,
)> {
    start_server_in_mode(AttachMode::Plain).await
}

/// Same server, with the attach backend chosen by the test.
async fn start_server_in_mode(
    mode: AttachMode,
) -> anyhow::Result<(
    SocketAddr,
    nession_agent::server::ServerHandle,
    Arc<P2pAuth>,
)> {
    start_server_with_terminal_cols(mode, nession_common::config::DEFAULT_TERMINAL_COLS).await
}

/// Same server, with the Agent's configured fixed column count chosen by the
/// test (#2487). This is the standalone policy: no Server is in the path.
async fn start_server_with_terminal_cols(
    mode: AttachMode,
    terminal_cols: u16,
) -> anyhow::Result<(
    SocketAddr,
    nession_agent::server::ServerHandle,
    Arc<P2pAuth>,
)> {
    let tmp = Box::leak(Box::new(tempfile::tempdir()?));
    let (resize, _resize_updates) = nession_agent::server::ResizeReporter::new();
    let auth = Arc::new(P2pAuth::new(TEST_AGENT_TOKEN));
    let server = AgentServer::new(
        "127.0.0.1:0",
        TEST_AGENT_ID,
        None,
        "/tmp".to_string(),
        tmp.path().to_string_lossy().as_ref(),
        mode,
        AgentServerContext {
            resize,
            auth: Arc::clone(&auth),
            mutations: nession_agent::execution::mutation_scheduler(),
            tmux: Arc::new(SessionManager::new()),
            // The metadata store is rooted in this test's leaked temp dir, not
            // the developer's home: a test that saves metadata must not write
            // into `~/.nession/agent/sessions`.
            session_metadata: Arc::new(SessionMetadataStore::with_root(
                Arc::new(SessionManager::new()),
                tmp.path().join("sessions"),
            )),
            terminal_cols,
            handshake_policy: Default::default(),
            #[cfg(unix)]
            discovery: None,
        },
    )?;
    let (handle, addr) = server.start().await?;
    Ok((addr, handle, auth))
}

/// Send a request and receive the next text response, deserialised.
async fn round_trip<Req: Serialize, Resp: serde::de::DeserializeOwned>(
    sink: &mut WsSink,
    stream: &mut WsStream,
    req: &nession_agent::server::websocket::Message<Req>,
) -> anyhow::Result<nession_agent::server::websocket::Message<Resp>> {
    use anyhow::Context;

    let json = serde_json::to_string(req)?;
    let request_id = req.id.clone();
    sink.send(WsMessage::Text(json)).await?;
    loop {
        match stream.next().await.context("websocket stream ended")?? {
            WsMessage::Text(text) => {
                // Parse as raw value to check the request id - skip
                // unsolicited messages like terminal.output from
                // background tasks.
                let raw: serde_json::Value = serde_json::from_str(&text)?;
                if raw.get("id").and_then(|v| v.as_str()) == Some(&request_id) {
                    // A refusal is a normal, correlated frame whose payload is
                    // an error object; without this check the expected response
                    // type reports only "missing field ..." and hides why the
                    // request was refused.
                    if raw.get("type").and_then(|v| v.as_str()) == Some(msg_types::ERROR) {
                        anyhow::bail!("request {request_id} failed: {text}");
                    }
                    return serde_json::from_value(raw)
                        .with_context(|| format!("decode response to {request_id}: {text}"));
                }
            }
            _ => continue,
        }
    }
}

#[tokio::test]
async fn integration_server_startup() {
    // Verify that the server binds, starts, and can be cleanly shut down.
    let (_, handle, _) = start_server(19081).await.unwrap();
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn integration_session_list() {
    let (addr, handle, auth) = start_server(19082).await.unwrap();
    let (mut sink, mut stream) = connect(&auth, addr).await.unwrap();

    let req = new_message(msg_types::SESSION_LIST, serde_json::json!({}));
    let resp: nession_agent::server::websocket::Message<serde_json::Value> =
        round_trip(&mut sink, &mut stream, &req).await.unwrap();

    assert_eq!(resp.msg_type, msg_types::OK);
    assert!(resp.payload.get("sessions").is_some());

    handle.shutdown().await.ok();
}

#[tokio::test]
async fn integration_session_create_and_kill() {
    let (addr, handle, auth) = start_server(19083).await.unwrap();
    let (mut sink, mut stream) = connect(&auth, addr).await.unwrap();

    let session = TestSession::new("create-kill");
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
    let req = new_message(msg_types::SESSION_CREATE, create);
    let resp: nession_agent::server::websocket::Message<SessionCreateResponse> =
        round_trip(&mut sink, &mut stream, &req).await.unwrap();
    assert_eq!(resp.msg_type, msg_types::OK);
    assert_eq!(resp.payload.name, session_name);

    let kill = SessionKillPayload {
        name: session_name.to_string(),
        expected_instance_id: None,
    };
    let req = new_message(msg_types::SESSION_KILL, kill);
    let resp: nession_agent::server::websocket::Message<SessionKillResponse> =
        round_trip(&mut sink, &mut stream, &req).await.unwrap();
    assert_eq!(resp.msg_type, msg_types::OK);
    assert_eq!(resp.payload.name, session_name);

    handle.shutdown().await.ok();
}

/// The user-visible half of #980: a snapshot sent over the wire reaches tmux.
///
/// The unit-level roundtrip in `tmux.rs` proves `env.rs` encodes
/// `set-environment` correctly; this proves the whole chain the user actually
/// exercises — `agent.session.create` → `apply_env_snapshots` → `EnvManager` →
/// tmux — and it is asserted against tmux rather than against the reply,
/// because the reply was the thing that lied. Before the fix this create
/// answered `ok` and tmux held nothing.
#[tokio::test]
async fn integration_session_create_env_snapshot_lands_in_tmux() {
    use std::time::Duration;

    let (addr, handle, auth) = start_server(0).await.unwrap();
    let (mut sink, mut stream) = connect(&auth, addr).await.unwrap();

    let session = TestSession::new("env-lands");
    let name = session.name().to_string();
    let create = new_message(
        msg_types::SESSION_CREATE,
        serde_json::json!({
            "name": name,
            "width": 80,
            "height": 24,
            "env_snapshots": [{
                "name": "snap",
                "source": "agent",
                "vars": [
                    ["NS_LANDS", "through-the-wire"],
                    ["NS_LANDS_SPACED", "a b  c"],
                ],
                "warnings": [],
            }],
        }),
    );
    sink.send(WsMessage::Text(
        serde_json::to_value(&create).unwrap().to_string(),
    ))
    .await
    .expect("send the create");

    let answered = answer_for(&mut stream, &create.id, Duration::from_secs(30))
        .await
        .expect("the create was never answered");
    assert_eq!(
        answered["msg_type"],
        serde_json::json!(msg_types::OK),
        "a create carrying a well-formed snapshot was not answered ok: {answered}"
    );

    assert_eq!(
        super::tmux_show_environment(&name, "NS_LANDS")
            .await
            .as_deref(),
        Some("through-the-wire"),
        "the create answered ok while tmux held nothing — the reply was believed \
         instead of the session"
    );
    assert_eq!(
        super::tmux_show_environment(&name, "NS_LANDS_SPACED")
            .await
            .as_deref(),
        Some("a b  c"),
        "the value was not passed to tmux as one argv value"
    );

    handle.shutdown().await.ok();
}

/// #4081: invalid initial work context is refused before any Session side
/// effect. The refused attempt created nothing, which the same name being
/// creatable immediately afterwards proves through the real P2P route.
#[tokio::test]
async fn integration_session_create_rejects_invalid_initial_metadata_before_side_effects() {
    use std::time::Duration;

    let (addr, handle, auth) = start_server(0).await.unwrap();
    let (mut sink, mut stream) = connect(&auth, addr).await.unwrap();

    let session = TestSession::new("initial-metadata-invalid");
    let name = session.name().to_string();
    let refused = new_message(
        msg_types::SESSION_CREATE,
        SessionCreatePayload {
            name: name.clone(),
            width: 80,
            height: 24,
            working_dir: None,
            env_snapshots: Vec::new(),
            binding_profiles: Vec::new(),
            binding_revision: None,
            terminal_cols: None,
            sandbox: None,
            managed: None,
            initial_metadata: Some(SessionInitialMetadata {
                title: Some("x".repeat(121)),
                ..SessionInitialMetadata::default()
            }),
            parent: None,
        },
    );
    sink.send(WsMessage::Text(
        serde_json::to_value(&refused).unwrap().to_string(),
    ))
    .await
    .expect("send the create with invalid initial metadata");
    let answered = answer_for(&mut stream, &refused.id, Duration::from_secs(30))
        .await
        .expect("the refusal was never answered");
    assert_eq!(
        answered["msg_type"],
        serde_json::json!(msg_types::ERROR),
        "invalid initial metadata must be refused before the create: {answered}"
    );
    assert_eq!(
        answered["payload"]["code"],
        serde_json::json!("invalid_metadata"),
        "{answered}"
    );
    assert!(
        answered["payload"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("title must be at most 120 characters"),
        "the refusal names the shared bound: {answered}"
    );

    // No Session was created by the refused attempt: the same name succeeds
    // immediately, with the no-metadata default record.
    let retry = new_message(
        msg_types::SESSION_CREATE,
        SessionCreatePayload {
            name: name.clone(),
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
        },
    );
    sink.send(WsMessage::Text(
        serde_json::to_value(&retry).unwrap().to_string(),
    ))
    .await
    .expect("send the retry");
    let answered = answer_for(&mut stream, &retry.id, Duration::from_secs(30))
        .await
        .expect("the retry was never answered");
    assert_eq!(
        answered["msg_type"],
        serde_json::json!(msg_types::OK),
        "the refused attempt left no Session behind: {answered}"
    );

    // Leave no fixture Session on the shared test socket.
    SessionManager::new().kill_session(&name).await.ok();
    handle.shutdown().await.ok();
}

/// A required initial environment that cannot be materialized is an error
/// reply, not a warning.
///
/// #980's second half: failures here used to be warnings every caller logged
/// before answering `ok`. The binding path keeps the same rule — a key no
/// shell can export (`BAD=NAME`) fails the create instead of being skipped with
/// a warning, because answering `ok` would claim a Session that does not have
/// the environment it was asked for.
#[tokio::test]
async fn an_invalid_initial_environment_is_an_error_reply_not_a_warning() {
    use std::time::Duration;

    let (addr, handle, auth) = start_server(0).await.unwrap();
    let (mut sink, mut stream) = connect(&auth, addr).await.unwrap();

    let session = TestSession::new("env-refused");
    let create = new_message(
        msg_types::SESSION_CREATE,
        serde_json::json!({
            "name": session.name(),
            "width": 80,
            "height": 24,
            "env_snapshots": [{
                "name": "bad",
                "source": "agent",
                "vars": [["BAD=NAME", "value"]],
                "warnings": [],
            }],
        }),
    );
    sink.send(WsMessage::Text(
        serde_json::to_value(&create).unwrap().to_string(),
    ))
    .await
    .expect("send the create");

    let answered = answer_for(&mut stream, &create.id, Duration::from_secs(30))
        .await
        .expect("the create was never answered");

    assert_eq!(
        answered["msg_type"],
        serde_json::json!(msg_types::ERROR),
        "an environment no shell can export was converted into protocol success: {answered}"
    );
    assert_eq!(
        answered["payload"]["code"],
        serde_json::json!("create_failed"),
        "the failure was reported as something other than the create: {answered}"
    );
    // The diagnostic names the variable, so the caller can repair the profile.
    assert!(
        answered["payload"]["message"].as_str().is_some_and(
            |m| m.contains("BAD=NAME") && m.contains("invalid environment variable name")
        ),
        "the error does not name the rejected variable: {answered}"
    );

    handle.shutdown().await.ok();
}

#[tokio::test]
async fn integration_session_metadata_round_trips_through_the_routed_socket() {
    let (addr, handle, auth) = start_server(0).await.unwrap();

    let tmux = SessionManager::new();
    let session = TestSession::new("metadata");
    let session_name = session.name().to_string();
    tmux.create_session(&session_name, 80, 24, "/tmp", &[])
        .await
        .unwrap();

    let (mut sink, mut stream) = connect(&auth, addr).await.unwrap();

    // A legacy Session reads as revision 0, not as an error.
    let req = new_message(
        msg_types::SESSION_METADATA_GET,
        SessionMetadataGetPayload {
            name: session_name.clone(),
        },
    );
    let resp: nession_agent::server::websocket::Message<SessionMetadataResponse> =
        round_trip(&mut sink, &mut stream, &req).await.unwrap();
    assert!(resp.payload.success, "{:?}", resp.payload.error);
    assert_eq!(resp.payload.metadata.as_ref().unwrap().revision, 0);
    assert!(resp.payload.metadata.as_ref().unwrap().title.is_none());

    // First save wins at revision 0 and stamps revision 1.
    let req = new_message(
        msg_types::SESSION_METADATA_UPDATE,
        SessionMetadataUpdatePayload {
            name: session_name.clone(),
            title: Some("Release triage".to_string()),
            description: Some("Fix the staging run".to_string()),
            tags: vec!["release".to_string()],
            expected_revision: 0,
            expected_instance_id: None,
        },
    );
    let resp: nession_agent::server::websocket::Message<SessionMetadataResponse> =
        round_trip(&mut sink, &mut stream, &req).await.unwrap();
    assert!(resp.payload.success, "{:?}", resp.payload.error);
    let saved = resp.payload.metadata.unwrap();
    assert_eq!(saved.revision, 1);
    assert_eq!(saved.title.as_deref(), Some("Release triage"));
    assert_eq!(saved.tags, vec!["release".to_string()]);

    // A stale revision is refused and does not overwrite the winner.
    let req = new_message(
        msg_types::SESSION_METADATA_UPDATE,
        SessionMetadataUpdatePayload {
            name: session_name.clone(),
            title: Some("Stale".to_string()),
            description: None,
            tags: vec![],
            expected_revision: 0,
            expected_instance_id: None,
        },
    );
    let resp: nession_agent::server::websocket::Message<SessionMetadataResponse> =
        round_trip(&mut sink, &mut stream, &req).await.unwrap();
    assert!(!resp.payload.success);
    assert_eq!(resp.payload.error_kind.as_deref(), Some("conflict"));

    let req = new_message(
        msg_types::SESSION_METADATA_GET,
        SessionMetadataGetPayload {
            name: session_name.clone(),
        },
    );
    let resp: nession_agent::server::websocket::Message<SessionMetadataResponse> =
        round_trip(&mut sink, &mut stream, &req).await.unwrap();
    assert_eq!(
        resp.payload.metadata.unwrap().title.as_deref(),
        Some("Release triage")
    );

    // Invalid values are refused as `invalid`, with the prior metadata intact.
    let req = new_message(
        msg_types::SESSION_METADATA_UPDATE,
        SessionMetadataUpdatePayload {
            name: session_name.clone(),
            title: None,
            description: None,
            tags: vec!["Same".to_string(), "same".to_string()],
            expected_revision: 1,
            expected_instance_id: None,
        },
    );
    let resp: nession_agent::server::websocket::Message<SessionMetadataResponse> =
        round_trip(&mut sink, &mut stream, &req).await.unwrap();
    assert!(!resp.payload.success);
    assert_eq!(resp.payload.error_kind.as_deref(), Some("invalid"));

    tmux.kill_session(&session_name).await.ok();
    handle.shutdown().await.ok();
}

#[tokio::test]
async fn integration_session_metadata_patch_fences_revision_and_incarnation() {
    let (addr, handle, auth) = start_server(0).await.unwrap();

    let tmux = SessionManager::new();
    let session = TestSession::new("metadata-patch");
    let session_name = session.name().to_string();
    tmux.create_session(&session_name, 80, 24, "/tmp", &[])
        .await
        .unwrap();
    let (mut sink, mut stream) = connect(&auth, addr).await.unwrap();

    let get = |name: &str| SessionMetadataGetPayload {
        name: name.to_string(),
    };
    let req = new_message(msg_types::SESSION_METADATA_GET, get(&session_name));
    let resp: nession_agent::server::websocket::Message<SessionMetadataResponse> =
        round_trip(&mut sink, &mut stream, &req).await.unwrap();
    assert!(resp.payload.success);
    let instance_a = resp.payload.instance_id.clone().expect("instance identity");
    assert_eq!(resp.payload.metadata.as_ref().unwrap().revision, 0);

    // A description-only patch preserves the other fields and commits at the
    // owner under the read revision.
    let req = new_message(
        msg_types::SESSION_METADATA_PATCH,
        SessionMetadataPatchPayload {
            name: session_name.clone(),
            expected_instance_id: instance_a.clone(),
            expected_revision: 0,
            patch: SessionMetadataPatch {
                description: Some(Some("Next step".to_string())),
                ..SessionMetadataPatch::default()
            },
        },
    );
    let resp: nession_agent::server::websocket::Message<SessionMetadataResponse> =
        round_trip(&mut sink, &mut stream, &req).await.unwrap();
    assert!(resp.payload.success, "{:?}", resp.payload.error);
    assert_eq!(resp.payload.metadata.as_ref().unwrap().revision, 1);
    assert!(resp.payload.metadata.as_ref().unwrap().title.is_none());

    // Title and tags replace at revision 1 without clearing description.
    let req = new_message(
        msg_types::SESSION_METADATA_PATCH,
        SessionMetadataPatchPayload {
            name: session_name.clone(),
            expected_instance_id: instance_a.clone(),
            expected_revision: 1,
            patch: SessionMetadataPatch {
                title: Some(Some("Release triage".to_string())),
                tags: Some(vec!["release".to_string()]),
                ..SessionMetadataPatch::default()
            },
        },
    );
    let resp: nession_agent::server::websocket::Message<SessionMetadataResponse> =
        round_trip(&mut sink, &mut stream, &req).await.unwrap();
    assert!(resp.payload.success);
    let committed = resp.payload.metadata.as_ref().unwrap();
    assert_eq!(committed.revision, 2);
    assert_eq!(committed.title.as_deref(), Some("Release triage"));
    assert_eq!(committed.description.as_deref(), Some("Next step"));
    assert_eq!(committed.tags, vec!["release".to_string()]);

    // The stale revision is refused and leaves revision 2 intact.
    let req = new_message(
        msg_types::SESSION_METADATA_PATCH,
        SessionMetadataPatchPayload {
            name: session_name.clone(),
            expected_instance_id: instance_a.clone(),
            expected_revision: 1,
            patch: SessionMetadataPatch {
                description: Some(None),
                ..SessionMetadataPatch::default()
            },
        },
    );
    let resp: nession_agent::server::websocket::Message<SessionMetadataResponse> =
        round_trip(&mut sink, &mut stream, &req).await.unwrap();
    assert!(!resp.payload.success);
    assert_eq!(resp.payload.error_kind.as_deref(), Some("conflict"));

    // An empty patch is invalid, not a silent no-op with a new revision.
    let req = new_message(
        msg_types::SESSION_METADATA_PATCH,
        SessionMetadataPatchPayload {
            name: session_name.clone(),
            expected_instance_id: instance_a.clone(),
            expected_revision: 2,
            patch: SessionMetadataPatch::default(),
        },
    );
    let resp: nession_agent::server::websocket::Message<SessionMetadataResponse> =
        round_trip(&mut sink, &mut stream, &req).await.unwrap();
    assert!(!resp.payload.success);
    assert_eq!(resp.payload.error_kind.as_deref(), Some("invalid"));

    // Kill/recreate under the same name: the successor starts at revision 0
    // with its own identity, and the previous incarnation's token is stale.
    tmux.kill_session(&session_name).await.expect("kill");
    tmux.create_session(&session_name, 80, 24, "/tmp", &[])
        .await
        .expect("recreate");
    let req = new_message(msg_types::SESSION_METADATA_GET, get(&session_name));
    let resp: nession_agent::server::websocket::Message<SessionMetadataResponse> =
        round_trip(&mut sink, &mut stream, &req).await.unwrap();
    assert!(resp.payload.success);
    let instance_b = resp.payload.instance_id.clone().expect("new identity");
    assert_ne!(instance_a, instance_b);
    assert_eq!(resp.payload.metadata.as_ref().unwrap().revision, 0);

    let req = new_message(
        msg_types::SESSION_METADATA_PATCH,
        SessionMetadataPatchPayload {
            name: session_name.clone(),
            expected_instance_id: instance_a,
            expected_revision: 0,
            patch: SessionMetadataPatch {
                description: Some(Some("Stale writer".to_string())),
                ..SessionMetadataPatch::default()
            },
        },
    );
    let resp: nession_agent::server::websocket::Message<SessionMetadataResponse> =
        round_trip(&mut sink, &mut stream, &req).await.unwrap();
    assert!(!resp.payload.success);
    assert_eq!(resp.payload.error_kind.as_deref(), Some("conflict"));

    // The successor's own identity still commits.
    let req = new_message(
        msg_types::SESSION_METADATA_PATCH,
        SessionMetadataPatchPayload {
            name: session_name.clone(),
            expected_instance_id: instance_b,
            expected_revision: 0,
            patch: SessionMetadataPatch {
                description: Some(Some("Replacement context".to_string())),
                ..SessionMetadataPatch::default()
            },
        },
    );
    let resp: nession_agent::server::websocket::Message<SessionMetadataResponse> =
        round_trip(&mut sink, &mut stream, &req).await.unwrap();
    assert!(resp.payload.success, "{:?}", resp.payload.error);
    assert_eq!(resp.payload.metadata.as_ref().unwrap().revision, 1);
    assert_eq!(
        resp.payload
            .metadata
            .as_ref()
            .unwrap()
            .description
            .as_deref(),
        Some("Replacement context")
    );

    tmux.kill_session(&session_name).await.ok();
    handle.shutdown().await.ok();
}

#[tokio::test]
async fn integration_client_attach_creates_pty() {
    let (addr, handle, auth) = start_server(19084).await.unwrap();

    let tmux = SessionManager::new();
    let session = TestSession::new("attach");
    let session_name = session.name().to_string();
    tmux.create_session(&session_name, 80, 24, "/tmp", &[])
        .await
        .unwrap();

    // The session is generated per run; the static Agent token reaches it
    // without a per-session grant (#3440).
    let (mut sink, mut stream) = connect(&auth, addr).await.unwrap();

    // Attach.
    let attach = ClientAttachPayload {
        session_name: session_name.to_string(),
        width: 80,
        height: 24,
        // These tests state a size they mean, so it is authoritative — the
        // same thing a client predating the field says by saying nothing
        // (#1265).
        size_known: None,
        env_snapshots: Vec::new(),
        needs_bootstrap: None,
        subscription_id: None,
    };
    let req = new_message(msg_types::CLIENT_ATTACH, attach);
    let resp: nession_agent::server::websocket::Message<ClientAttachResponse> =
        round_trip(&mut sink, &mut stream, &req).await.unwrap();
    assert_eq!(resp.msg_type, msg_types::OK);
    assert_eq!(resp.payload.session_name, session_name);

    // Detach.
    let detach = ClientDetachPayload {
        session_name: session_name.to_string(),
    };
    let req = new_message(msg_types::CLIENT_DETACH, detach);
    let resp: nession_agent::server::websocket::Message<ClientDetachResponse> =
        round_trip(&mut sink, &mut stream, &req).await.unwrap();
    assert_eq!(resp.msg_type, msg_types::OK);
    assert_eq!(resp.payload.session_name, session_name);

    tmux.kill_session(&session_name).await.ok();
    handle.shutdown().await.ok();
}

/// #2487 SC-01: an existing Session keeps its columns; an attach states rows.
///
/// This replaces the #2268 SC-03 expectation that the first attaching client
/// sets both dimensions. Since #2487 the Session's width is authoritative: the
/// pane created at 80 stays 80 even when a client states 111, while the
/// client's measured height still becomes the pane's rows. The reply carries
/// the width the client must render.
#[tokio::test]
async fn integration_attach_keeps_session_columns_and_applies_rows() {
    let (addr, handle, auth) = start_server(0).await.unwrap();

    let tmux = SessionManager::new();
    let session = TestSession::new("attach-size");
    let session_name = session.name().to_string();
    tmux.create_session(&session_name, 80, 24, "/tmp", &[])
        .await
        .unwrap();

    let (mut sink, mut stream) = connect(&auth, addr).await.unwrap();

    let attach = ClientAttachPayload {
        session_name: session_name.clone(),
        width: 111,
        height: 41,
        // The size is meant, so it is authoritative (#1265).
        size_known: None,
        env_snapshots: Vec::new(),
        needs_bootstrap: None,
        subscription_id: None,
    };
    let req = new_message(msg_types::CLIENT_ATTACH, attach);
    let resp: nession_agent::server::websocket::Message<ClientAttachResponse> =
        round_trip(&mut sink, &mut stream, &req).await.unwrap();
    assert_eq!(resp.msg_type, msg_types::OK);
    assert_eq!(
        resp.payload.terminal_cols,
        Some(80),
        "the reply must state the Session's width, not the client's"
    );

    // tmux is the application-visible truth; the resize is applied by the
    // attach path, so allow it the same bounded settle the other resize tests
    // use rather than asserting on the first read.
    let mut pane = (0, 0);
    for _ in 0..50 {
        pane = tmux
            .tmux_dep()
            .ops()
            .window_size(&session_name)
            .await
            .expect("the session has a tmux window");
        if pane == (80, 41) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(
        pane,
        (80, 41),
        "the Session's columns must survive an attach; rows follow the client"
    );

    let detach = ClientDetachPayload {
        session_name: session_name.clone(),
    };
    let req = new_message(msg_types::CLIENT_DETACH, detach);
    let _: nession_agent::server::websocket::Message<ClientDetachResponse> =
        round_trip(&mut sink, &mut stream, &req).await.unwrap();

    tmux.kill_session(&session_name).await.ok();
    handle.shutdown().await.ok();
}

/// #170 SC-01/SC-12: attach/detach churn is environment-neutral.
///
/// The Session is created with one ordered binding, then two clients attach,
/// detach and reattach in a different order than they arrived. The binding
/// materialized at create must still be the one in tmux; attach must not inject
/// or clear an environment of its own.
#[tokio::test]
async fn integration_attach_detach_churn_keeps_the_binding() {
    let (addr, handle, auth) = start_server(0).await.unwrap();
    let session = TestSession::new("attach-churn");
    let session_name = session.name().to_string();

    let (mut sink, mut stream) = connect(&auth, addr).await.unwrap();
    let create = new_message(
        msg_types::SESSION_CREATE,
        SessionCreatePayload {
            name: session_name.clone(),
            width: 80,
            height: 24,
            working_dir: None,
            env_snapshots: vec![
                env_snapshot("base.env", "NS_CHURN", "base"),
                env_snapshot("staging.env", "NS_CHURN", "staging"),
            ],
            binding_profiles: vec![env_profile("base.env"), env_profile("staging.env")],
            binding_revision: Some(3),
            terminal_cols: None,
            sandbox: None,
            managed: None,
            initial_metadata: None,
            parent: None,
        },
    );
    let created: nession_agent::server::websocket::Message<SessionCreateResponse> =
        round_trip(&mut sink, &mut stream, &create).await.unwrap();
    assert_eq!(created.msg_type, msg_types::OK);
    assert_eq!(
        super::tmux_show_environment(&session_name, "NS_CHURN")
            .await
            .as_deref(),
        Some("staging"),
        "the later profile did not win at create"
    );

    let (mut a_sink, mut a_stream) = connect_as(&auth, addr, Some("churn-a")).await.unwrap();
    let (mut b_sink, mut b_stream) = connect_as(&auth, addr, Some("churn-b")).await.unwrap();

    // Two independent subscriptions, then a churn that does not match arrival
    // order: A leaves, A returns while B is still attached, B leaves, A leaves.
    let a_first: nession_agent::server::websocket::Message<ClientAttachResponse> = round_trip(
        &mut a_sink,
        &mut a_stream,
        &attach_with_subscription(&session_name, Some("churn-tab-a")),
    )
    .await
    .unwrap();
    assert_eq!(a_first.msg_type, msg_types::OK);
    let b_first: nession_agent::server::websocket::Message<ClientAttachResponse> = round_trip(
        &mut b_sink,
        &mut b_stream,
        &attach_with_subscription(&session_name, Some("churn-tab-b")),
    )
    .await
    .unwrap();
    assert_eq!(b_first.msg_type, msg_types::OK);

    detach_session(&mut a_sink, &mut a_stream, &session_name)
        .await
        .unwrap();
    let a_second: nession_agent::server::websocket::Message<ClientAttachResponse> = round_trip(
        &mut a_sink,
        &mut a_stream,
        &attach_with_subscription(&session_name, Some("churn-tab-a-again")),
    )
    .await
    .unwrap();
    assert_eq!(a_second.msg_type, msg_types::OK);
    detach_session(&mut b_sink, &mut b_stream, &session_name)
        .await
        .unwrap();
    detach_session(&mut a_sink, &mut a_stream, &session_name)
        .await
        .unwrap();

    assert_eq!(
        super::tmux_show_environment(&session_name, "NS_CHURN")
            .await
            .as_deref(),
        Some("staging"),
        "attach/detach churn changed or cleared the Session binding"
    );

    handle.shutdown().await.ok();
}

/// The detach frame plus its OK assertion, used by the churn test.
async fn detach_session(
    sink: &mut WsSink,
    stream: &mut WsStream,
    session_name: &str,
) -> anyhow::Result<()> {
    let req = new_message(
        msg_types::CLIENT_DETACH,
        ClientDetachPayload {
            session_name: session_name.to_string(),
        },
    );
    let reply: nession_agent::server::websocket::Message<ClientDetachResponse> =
        round_trip(sink, stream, &req).await?;
    anyhow::ensure!(
        reply.msg_type == msg_types::OK,
        "detach was refused: {}",
        reply.msg_type
    );
    Ok(())
}

/// A snapshot for the binding tests: one key, one value.
fn env_snapshot(name: &str, key: &str, value: &str) -> EnvSnapshot {
    EnvSnapshot {
        name: name.to_string(),
        source: EnvSource::Server,
        agent_id: None,
        vars: vec![(key.to_string(), value.to_string())],
        warnings: Vec::new(),
    }
}

/// A server-owned profile reference for the binding tests.
fn env_profile(name: &str) -> SessionEnvProfile {
    SessionEnvProfile {
        profile: EnvFileRef {
            name: name.to_string(),
            source: EnvSource::Server,
            agent_id: None,
        },
        phase: "create".to_string(),
        content_hash: None,
    }
}

/// #2487 SC-01/SC-09: a Session with no pane is created at the configured
/// width, a later client cannot change it, and an authorized resize applies
/// the Session's columns with the controller's rows.
#[tokio::test]
async fn integration_new_session_uses_configured_columns_and_clamps_resize() {
    let (addr, handle, auth) = start_server(0).await.unwrap();
    let tmux = SessionManager::new();
    let session = TestSession::new("fixed-cols");
    let session_name = session.name().to_string();
    let expected_cols = nession_common::config::DEFAULT_TERMINAL_COLS;

    // An explicit create carries no terminal_cols, so the Agent's configured
    // value decides the width. The caller's `width` placeholder is not used.
    let (mut sink, mut stream) = connect(&auth, addr).await.unwrap();
    let create = SessionCreatePayload {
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
    let req = new_message(msg_types::SESSION_CREATE, create);
    let created: nession_agent::server::websocket::Message<SessionCreateResponse> =
        round_trip(&mut sink, &mut stream, &req).await.unwrap();
    assert_eq!(created.msg_type, msg_types::OK);

    let mut pane = (0, 0);
    for _ in 0..50 {
        pane = tmux
            .tmux_dep()
            .ops()
            .window_size(&session_name)
            .await
            .expect("the create produced a tmux window");
        if pane.0 == expected_cols {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(
        pane.0, expected_cols,
        "a new Session must be created at the configured width"
    );

    // The first client states a different width and a measured height. The
    // Session's columns win; its rows are the client's.
    let first = ClientAttachPayload {
        session_name: session_name.clone(),
        width: 80,
        height: 30,
        size_known: None,
        env_snapshots: Vec::new(),
        needs_bootstrap: None,
        subscription_id: None,
    };
    let req = new_message(msg_types::CLIENT_ATTACH, first);
    let resp: nession_agent::server::websocket::Message<ClientAttachResponse> =
        round_trip(&mut sink, &mut stream, &req).await.unwrap();
    assert_eq!(resp.msg_type, msg_types::OK);
    assert_eq!(resp.payload.terminal_cols, Some(expected_cols));

    // The first attach applies its measured height. Let that resize land
    // before a second client reads the pane: on a loaded runner the read
    // raced it, the second attach adopted the create-size rows, and the
    // Session moved — which is the attach rule under test, not a property of
    // the fixture's speed.
    let mut attached_pane = (0, 0);
    for _ in 0..50 {
        attached_pane = tmux
            .tmux_dep()
            .ops()
            .window_size(&session_name)
            .await
            .expect("the session still has a tmux window");
        if attached_pane == (expected_cols, 30) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(
        attached_pane,
        (expected_cols, 30),
        "the first attach's rows must be applied before a second client reads the Session"
    );

    // A second, measured client asks for a different width. Attaching as a
    // subscriber does not move a live Session at all; the reply states the
    // width it must render.
    let (mut sink2, mut stream2) = connect(&auth, addr).await.unwrap();
    let second = ClientAttachPayload {
        session_name: session_name.clone(),
        width: 140,
        height: 50,
        size_known: None,
        env_snapshots: Vec::new(),
        needs_bootstrap: None,
        subscription_id: None,
    };
    let req = new_message(msg_types::CLIENT_ATTACH, second);
    let resp2: nession_agent::server::websocket::Message<ClientAttachResponse> =
        round_trip(&mut sink2, &mut stream2, &req).await.unwrap();
    assert_eq!(resp2.msg_type, msg_types::OK);
    assert_eq!(resp2.payload.terminal_cols, Some(expected_cols));
    assert_eq!(
        tmux.tmux_dep()
            .ops()
            .window_size(&session_name)
            .await
            .expect("the session still has a tmux window"),
        (expected_cols, 30),
        "a second attach must not reflow the live Session"
    );

    // Taking the lease lets the second client state rows. Its width is still
    // clamped by the Session.
    let _: nession_agent::server::websocket::Message<
        nession_agent::server::websocket::TerminalControlAcquireResponse,
    > = round_trip(
        &mut sink2,
        &mut stream2,
        &new_message(
            msg_types::TERMINAL_CONTROL_ACQUIRE,
            nession_agent::server::websocket::TerminalControlAcquirePayload {
                session_name: session_name.clone(),
            },
        ),
    )
    .await
    .unwrap();
    let resize = nession_agent::server::websocket::TerminalResizePayload {
        session_name: session_name.clone(),
        cols: 200,
        rows: 40,
        control_generation: None,
        stream_epoch: None,
        stream_seq: None,
    };
    let req = new_message(msg_types::TERMINAL_RESIZE, resize);
    let _: nession_agent::server::websocket::Message<serde_json::Value> =
        round_trip(&mut sink2, &mut stream2, &req).await.unwrap();
    let mut pane3 = (0, 0);
    for _ in 0..50 {
        pane3 = tmux
            .tmux_dep()
            .ops()
            .window_size(&session_name)
            .await
            .expect("the session still has a tmux window");
        if pane3 == (expected_cols, 40) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(
        pane3,
        (expected_cols, 40),
        "a resize may change rows, never the Session's columns"
    );

    // Detaching is cleanup, not the assertion: a subscriber the fan-out may
    // already have dropped for not draining can answer `not_attached`, and
    // that is not this test's subject.
    for sink in [&mut sink, &mut sink2] {
        let detach = ClientDetachPayload {
            session_name: session_name.clone(),
        };
        let req = new_message(msg_types::CLIENT_DETACH, detach);
        sink.send(WsMessage::Text(serde_json::to_string(&req).unwrap()))
            .await
            .ok();
    }
    tmux.kill_session(&session_name).await.ok();
    handle.shutdown().await.ok();
}

/// One read of the tmux facts that decide where a Session's width came from.
///
/// The four answers the #2520 investigation needs at each time point: which
/// Session/Window/Pane the target resolved to, that Session's own
/// `window-size` option, the server-wide `default-size` (80x24 is what an
/// ignored `-x` falls back to), the attached clients (a client attach resizes
/// its Session under `window-size latest`), and the server identity
/// (pid + socket) the answer came from.
async fn tmux_state(tmux: &SessionManager, session: &str) -> String {
    let cmd = tmux.tmux_dep().cmd();
    let exact_target = format!("={session}:");
    let probes: [(&str, Vec<&str>); 6] = [
        (
            "ids",
            vec![
                "display-message",
                "-p",
                "-t",
                &exact_target,
                "#{session_id} #{window_id} #{pane_id} \
                 window=#{window_width}x#{window_height} pane=#{pane_width}x#{pane_height} \
                 attached=#{session_attached}",
            ],
        ),
        (
            "window-size",
            vec!["show-options", "-t", &exact_target, "-v", "window-size"],
        ),
        (
            "default-size",
            vec!["show-options", "-g", "-v", "default-size"],
        ),
        (
            "global-window-size",
            vec!["show-options", "-g", "-v", "window-size"],
        ),
        (
            "clients",
            vec![
                "list-clients",
                "-F",
                "#{client_name} #{client_session} #{client_width}x#{client_height}",
            ],
        ),
        (
            "server",
            vec!["display-message", "-p", "#{pid} #{socket_path}"],
        ),
    ];
    let mut out = String::new();
    for (label, args) in probes {
        let answer = match cmd.output(&args).await {
            Ok(output) if output.status.success() => {
                String::from_utf8_lossy(&output.stdout).trim().to_string()
            }
            Ok(output) => format!(
                "<status {}: {}>",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            ),
            Err(error) => format!("<spawn failed: {error}>"),
        };
        out.push_str(&format!("{label}={answer} "));
    }
    out
}

/// #2487 SC-09: a standalone Agent (no Server) creates Sessions at its own
/// configured width, and the attach reply states that width.
#[tokio::test]
async fn integration_standalone_agent_uses_its_configured_columns() {
    let configured = 96;
    let (addr, handle, auth) = start_server_with_terminal_cols(AttachMode::Plain, configured)
        .await
        .unwrap();
    let tmux = SessionManager::new();
    let session = TestSession::new("standalone-cols");
    let session_name = session.name().to_string();
    let (mut sink, mut stream) = connect(&auth, addr).await.unwrap();

    // #2520: whether the Pane was ever 96 is the question the failure has to
    // answer. Sample the facts before create, immediately after the create
    // response, and at every poll, so a pane that was never 96 (create ran at
    // 80) is distinguishable from one that became 80 later (an event resized
    // it) without reproducing the race first.
    let before = tmux_state(&tmux, &session_name).await;

    let create = SessionCreatePayload {
        name: session_name.clone(),
        width: 80,
        height: 24,
        working_dir: None,
        env_snapshots: Vec::new(),
        binding_profiles: Vec::new(),
        binding_revision: None,
        // No Server stated a value, so the Agent's own configuration decides.
        terminal_cols: None,
        sandbox: None,
        managed: None,
        initial_metadata: None,
        parent: None,
    };
    let req = new_message(msg_types::SESSION_CREATE, create);
    let created: nession_agent::server::websocket::Message<SessionCreateResponse> =
        round_trip(&mut sink, &mut stream, &req).await.unwrap();
    assert_eq!(created.msg_type, msg_types::OK);

    let after_create = tmux_state(&tmux, &session_name).await;
    let mut samples = Vec::new();
    let mut pane = (0, 0);
    for i in 0..50 {
        pane = tmux
            .tmux_dep()
            .ops()
            .window_size(&session_name)
            .await
            .expect("the create produced a tmux window");
        samples.push(format!("#{i}={}x{}", pane.0, pane.1));
        if pane.0 == configured {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    if pane.0 != configured {
        // The pane is the application-visible truth, so a failure here has to
        // say what tmux actually holds: the session the query resolved and
        // every other session on the socket are the two answers that separate
        // "the configured width did not apply" from "the read found another
        // session" (observed once on a loaded runner).
        let sessions = match tmux.tmux_dep().ops().list_sessions().await {
            Ok(list) => list
                .into_iter()
                .map(|s| format!("{}={}x{}", s.name, s.width, s.height))
                .collect::<Vec<_>>()
                .join(", "),
            Err(error) => format!("<list-sessions failed: {error:#}>"),
        };
        panic!(
            "the standalone Agent's width must apply: pane={pane:?} \
             configured={configured} session={session_name} \
             before=[{before}] after_create=[{after_create}] \
             samples=[{}] sessions=[{sessions}]",
            samples.join(", ")
        );
    }
    assert_eq!(
        pane.0, configured,
        "the standalone Agent's width must apply"
    );

    let attach = ClientAttachPayload {
        session_name: session_name.clone(),
        width: 140,
        height: 30,
        size_known: None,
        env_snapshots: Vec::new(),
        needs_bootstrap: None,
        subscription_id: None,
    };
    let req = new_message(msg_types::CLIENT_ATTACH, attach);
    let resp: nession_agent::server::websocket::Message<ClientAttachResponse> =
        round_trip(&mut sink, &mut stream, &req).await.unwrap();
    assert_eq!(resp.msg_type, msg_types::OK);
    assert_eq!(
        resp.payload.terminal_cols,
        Some(configured),
        "a standalone attach must state the Agent's configured width"
    );

    tmux.kill_session(&session_name).await.ok();
    handle.shutdown().await.ok();
}

/// #2520 SC-03: one Agent hosting multiple Sessions on one tmux server keeps
/// each Session's width independent through create, attach and an authorized
/// resize.
///
/// This is the production topology the shared test socket models: a single
/// Agent, one tmux server, Sessions created at different widths (one from the
/// Server-stated value, one from the Agent's configuration). A resize on one
/// Session must not move the other.
#[tokio::test]
async fn shared_agent_keeps_independent_session_widths() {
    let configured = 96;
    let (addr, handle, auth) = start_server_with_terminal_cols(AttachMode::Plain, configured)
        .await
        .unwrap();
    let tmux = SessionManager::new();
    let narrow = TestSession::new("shared-width-80");
    let wide = TestSession::new("shared-width-96");
    let narrow_name = narrow.name().to_string();
    let wide_name = wide.name().to_string();

    // One Session is created at the width a Server stated, the other at the
    // Agent's own configured width.
    for (name, terminal_cols) in [(&narrow_name, Some(80u16)), (&wide_name, None)] {
        let (mut sink, mut stream) = connect(&auth, addr).await.unwrap();
        let create = SessionCreatePayload {
            name: name.clone(),
            width: 140,
            height: 30,
            working_dir: None,
            env_snapshots: Vec::new(),
            binding_profiles: Vec::new(),
            binding_revision: None,
            terminal_cols,
            sandbox: None,
            managed: None,
            initial_metadata: None,
            parent: None,
        };
        let req = new_message(msg_types::SESSION_CREATE, create);
        let created: nession_agent::server::websocket::Message<SessionCreateResponse> =
            round_trip(&mut sink, &mut stream, &req).await.unwrap();
        assert_eq!(created.msg_type, msg_types::OK);
    }

    for (name, expected) in [
        (&narrow_name, (80u16, 30u16)),
        (&wide_name, (configured, 30)),
    ] {
        let mut pane = (0, 0);
        for _ in 0..50 {
            pane = tmux
                .tmux_dep()
                .ops()
                .window_size(name)
                .await
                .expect("the create produced a tmux window");
            if pane == expected {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(pane, expected, "each Session keeps its own created width");
    }

    // The attach reply states the Session's own width, not the client's and
    // not the other Session's.
    let mut wide_sink_stream = None;
    for (name, expected) in [(&narrow_name, 80u16), (&wide_name, configured)] {
        let (mut sink, mut stream) = connect(&auth, addr).await.unwrap();
        let attach = ClientAttachPayload {
            session_name: name.clone(),
            width: 140,
            height: 30,
            size_known: None,
            env_snapshots: Vec::new(),
            needs_bootstrap: None,
            subscription_id: None,
        };
        let req = new_message(msg_types::CLIENT_ATTACH, attach);
        let resp: nession_agent::server::websocket::Message<ClientAttachResponse> =
            round_trip(&mut sink, &mut stream, &req).await.unwrap();
        assert_eq!(resp.msg_type, msg_types::OK);
        assert_eq!(
            resp.payload.terminal_cols,
            Some(expected),
            "{name} must state its own width"
        );
        if name == &wide_name {
            wide_sink_stream = Some((sink, stream));
        }
    }

    // An authorized resize on the wide Session changes its rows (columns are
    // clamped) and leaves the narrow Session untouched.
    let (mut sink, mut stream) = wide_sink_stream.expect("wide attach kept its connection");
    let _: nession_agent::server::websocket::Message<
        nession_agent::server::websocket::TerminalControlAcquireResponse,
    > = round_trip(
        &mut sink,
        &mut stream,
        &new_message(
            msg_types::TERMINAL_CONTROL_ACQUIRE,
            nession_agent::server::websocket::TerminalControlAcquirePayload {
                session_name: wide_name.clone(),
            },
        ),
    )
    .await
    .unwrap();
    let resize = nession_agent::server::websocket::TerminalResizePayload {
        session_name: wide_name.clone(),
        cols: 200,
        rows: 40,
        control_generation: None,
        stream_epoch: None,
        stream_seq: None,
    };
    let req = new_message(msg_types::TERMINAL_RESIZE, resize);
    let _: nession_agent::server::websocket::Message<serde_json::Value> =
        round_trip(&mut sink, &mut stream, &req).await.unwrap();
    let mut wide_pane = (0, 0);
    for _ in 0..50 {
        wide_pane = tmux
            .tmux_dep()
            .ops()
            .window_size(&wide_name)
            .await
            .expect("the wide Session still has a tmux window");
        if wide_pane == (configured, 40) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(
        wide_pane,
        (configured, 40),
        "an authorized resize may change rows, never the Session's columns"
    );
    assert_eq!(
        tmux.tmux_dep()
            .ops()
            .window_size(&narrow_name)
            .await
            .expect("the narrow Session still has a tmux window"),
        (80, 30),
        "a resize on one Session must not move another"
    );

    tmux.kill_session(&narrow_name).await.ok();
    tmux.kill_session(&wide_name).await.ok();
    handle.shutdown().await.ok();
}

/// #2520 SC-02: a standalone Agent configured for 96 columns keeps that width
/// while another Agent on the same tmux server floods creates and environment
/// updates and a real client attaches at 80x24.
///
/// The suite's real ordering is not reproducible on demand, but the *load* it
/// applies is: many `new-session` + `set-environment` commands in flight on one
/// socket while a distinct Session is created, plus a live attached client. If
/// shared-server activity can move an unrelated Session's width, this schedule
/// reaches it without a sleep-tuned race.
#[tokio::test]
async fn configured_width_survives_shared_server_flood_and_attach() {
    // Enough concurrent creates and env commands to keep the server busy;
    // deliberately below the mutation bound so this width test does not
    // re-test admission (the flood test owns that) or hold more panes than
    // the schedule needs. Every session environment variable is one tmux spawn
    // under the SDK's fallback propagation, and LLVM instrumentation multiplies
    // its cost; the counts leave headroom so a width test cannot become a
    // timeout test.
    const FLOOD: usize = 4;
    const PARK_VARS: usize = 8;
    const CREATES: usize = 3;

    let (addr_a, handle_a, auth_a) = start_server_with_terminal_cols(AttachMode::Plain, 96)
        .await
        .unwrap();
    let (addr_b, handle_b, auth_b) = start_server(0).await.unwrap();
    let tmux = SessionManager::new();

    // A deterministic 80x24 anchor Session carries the live client; the flood
    // is load, not a precondition, so its admission bound cannot turn this
    // test into an infrastructure failure.
    let attach_target = unique_session_name("width-anchor");
    tmux.create_session(&attach_target, 80, 24, "/tmp", &[])
        .await
        .expect("create the attached-client anchor");
    let (_client, _client_output) =
        nession_agent::tmux::pty::PtySession::attach(&tmux.tmux_dep(), &attach_target, 80, 24)
            .expect("attach a real 80x24 client to the anchor Session");

    let flood_prefix = unique_session_name("width-flood");
    let vars: Vec<serde_json::Value> = (0..PARK_VARS)
        .map(|i| serde_json::json!([format!("NESSSION_WIDTH_FLOOD_{i}"), "1"]))
        .collect();
    let (mut flood_sink, _flood_stream) = connect(&auth_b, addr_b).await.unwrap();
    for n in 0..FLOOD {
        let create = new_message(
            msg_types::SESSION_CREATE,
            serde_json::json!({
                "name": format!("{flood_prefix}-{n}"),
                "width": 80,
                "height": 24,
                "env_snapshots": [{
                    "name": "park",
                    "source": "agent",
                    "vars": vars,
                    "warnings": [],
                }],
            }),
        );
        flood_sink
            .send(WsMessage::Text(
                serde_json::to_value(&create).unwrap().to_string(),
            ))
            .await
            .expect("send the flood create");
    }

    let mut history = Vec::new();
    for i in 0..CREATES {
        let name = unique_session_name("standalone-under-load");
        let (mut sink, mut stream) = connect(&auth_a, addr_a).await.unwrap();
        let before = tmux_state(&tmux, &name).await;
        let create = SessionCreatePayload {
            name: name.clone(),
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
        let req = new_message(msg_types::SESSION_CREATE, create);
        let created: nession_agent::server::websocket::Message<serde_json::Value> =
            round_trip(&mut sink, &mut stream, &req).await.unwrap();
        assert_eq!(
            created.msg_type,
            msg_types::OK,
            "measured create failed: {}",
            created.payload
        );
        let after = tmux_state(&tmux, &name).await;
        let mut pane = (0, 0);
        for _ in 0..50 {
            pane = tmux
                .tmux_dep()
                .ops()
                .window_size(&name)
                .await
                .expect("the create produced a tmux window");
            if pane.0 == 96 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        history.push(format!(
            "create#{i} {name}: before=[{before}] after_create=[{after}] pane={pane:?}"
        ));
        assert_eq!(
            pane.0,
            96,
            "shared-server activity moved a configured-width Session: {}",
            history.join(" | ")
        );
        // Free the measured Session's pane before the next create: the
        // schedule needs concurrent tmux activity, not accumulating panes.
        tmux.kill_session(&name).await.ok();
    }

    tmux.kill_session(&attach_target).await.ok();
    for n in 0..FLOOD {
        tmux.kill_session(&format!("{flood_prefix}-{n}")).await.ok();
    }
    handle_a.shutdown().await.ok();
    handle_b.shutdown().await.ok();
}

/// #1226: a second `agent.attach` on the SAME connection must be answered,
/// and the connection must survive it.
///
/// The path that reaches this is a product one: the client's attach state
/// machine retries on a timeout, and when the first attach actually
/// succeeded (its reply was slow or lost) the retry lands in the
/// `already_attached` arm. That arm replaces the peer; the old forwarder's
/// receiver ends; and the old verdict — "the session is still in the map" —
/// read that as "the subscriber stopped draining" and closed the connection.
/// The retry's own reply then had no socket to arrive on: the client waited
/// out its timeout and the terminal dropped for no visible reason.
///
/// Red without the fix: the second or third `round_trip` gets no frame at
/// all (not even an error) — exactly the silence the issue measures. The
/// third attach is what makes the red deterministic: the misjudged close
/// wins any race against the second reply, but it cannot take longer than
/// two round trips.
#[tokio::test]
async fn a_second_attach_on_the_same_connection_is_answered() {
    let (addr, handle, auth) = start_server(0).await.unwrap();

    let tmux = SessionManager::new();
    let session = TestSession::new("reattach");
    let session_name = session.name().to_string();
    tmux.create_session(&session_name, 80, 24, "/tmp", &[])
        .await
        .unwrap();

    let (mut sink, mut stream) = connect(&auth, addr).await.unwrap();

    let attach = |session_name: &str| {
        new_message(
            msg_types::CLIENT_ATTACH,
            ClientAttachPayload {
                session_name: session_name.to_string(),
                width: 80,
                height: 24,
                size_known: None,
                env_snapshots: Vec::new(),
                // The history is not what is under test, and asking for it
                // would only give the misjudged close a longer window.
                needs_bootstrap: Some(false),
                subscription_id: None,
            },
        )
    };

    let req = attach(&session_name);
    let resp: nession_agent::server::websocket::Message<ClientAttachResponse> =
        round_trip(&mut sink, &mut stream, &req).await.unwrap();
    assert_eq!(resp.msg_type, msg_types::OK);

    // The retry: same connection, same session, same client id. Its answer
    // must arrive on this connection.
    let req = attach(&session_name);
    let answered = tokio::time::timeout(
        Duration::from_secs(5),
        round_trip(&mut sink, &mut stream, &req),
    )
    .await;
    let resp: nession_agent::server::websocket::Message<ClientAttachResponse> = answered
        .unwrap_or_else(|_| {
            panic!(
                "the second attach got no reply: the connection was closed by \
                 the peer it replaced (#1226)"
            )
        })
        .unwrap();
    assert_eq!(resp.msg_type, msg_types::OK);
    assert_eq!(resp.payload.session_name, session_name);

    // And the connection is still usable afterwards — a close that lost the
    // race to the second reply is still a close.
    let req = attach(&session_name);
    let answered = tokio::time::timeout(
        Duration::from_secs(5),
        round_trip(&mut sink, &mut stream, &req),
    )
    .await;
    let resp: nession_agent::server::websocket::Message<ClientAttachResponse> = answered
        .unwrap_or_else(|_| panic!("the connection did not survive the second attach (#1226)"))
        .unwrap();
    assert_eq!(resp.msg_type, msg_types::OK);

    tmux.kill_session(&session_name).await.ok();
    handle.shutdown().await.ok();
}

/// #321 SC4: a fresh subscriber to an already-attached Plain PTY receives
/// the requested bootstrap before its reply and live output.
#[tokio::test]
async fn a_plain_second_attach_sends_bootstrap_before_ok_when_asked() {
    use base64::Engine;
    use nession_agent::server::websocket::Message;
    use nession_protocol::contracts::terminal::v1::TerminalOutputPayload;

    let (addr, handle, auth) = start_server(0).await.unwrap();
    let tmux = SessionManager::new();
    let session = TestSession::new("plain-sub");
    let session_name = session.name().to_string();
    tmux.create_session(&session_name, 80, 24, "/tmp", &[])
        .await
        .unwrap();

    let attach = |needs_bootstrap| {
        new_message(
            msg_types::CLIENT_ATTACH,
            ClientAttachPayload {
                session_name: session_name.clone(),
                width: 80,
                height: 24,
                size_known: None,
                env_snapshots: Vec::new(),
                needs_bootstrap: Some(needs_bootstrap),
                subscription_id: None,
            },
        )
    };
    let (mut first_sink, mut first_stream) = connect_as(&auth, addr, Some("first")).await.unwrap();
    let first = attach(false);
    first_sink
        .send(WsMessage::Text(serde_json::to_string(&first).unwrap()))
        .await
        .unwrap();
    let mut previous = Vec::new();
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let raw = next_message(&mut first_stream).await;
            if raw.id == first.id {
                assert_eq!(raw.msg_type, msg_types::OK);
                break;
            }
            if raw.msg_type == msg_types::TERMINAL_OUTPUT {
                previous.push(live_frame(serde_json::from_value(raw.payload).unwrap()));
            }
        }
    })
    .await
    .expect("missing attach response for bootstrap opt-out");

    // The marker is absent from the typed command. Seeing it on the wire
    // proves the producer recorded it, which also establishes the ring cut
    // for the upcoming subscription. No quiet window on the first socket
    // can prove that further redraws will not reach it.
    let send_marker = |index| {
        let name = session_name.clone();
        async move {
            TmuxDep::global()
                .ops()
                .send_keys(
                    &name,
                    &format!("printf 'plain-marker-%s\\n' $(({index}+500))\n"),
                )
                .await
                .unwrap();
        }
    };
    async fn next_message(stream: &mut WsStream) -> Message<serde_json::Value> {
        loop {
            let frame = stream
                .next()
                .await
                .expect("socket ended")
                .expect("socket error");
            if let WsMessage::Text(text) = frame {
                return serde_json::from_str(&text).unwrap();
            }
        }
    }

    fn live_frame(payload: TerminalOutputPayload) -> (u64, u64, Vec<u8>) {
        assert!(
            payload.bootstrap.is_none(),
            "unexpected bootstrap in a live stream"
        );
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(payload.data)
            .unwrap();
        (
            payload.stream_epoch.unwrap(),
            payload.stream_seq.unwrap(),
            bytes,
        )
    }

    async fn output_through(stream: &mut WsStream, marker: &str) -> Vec<(u64, u64, Vec<u8>)> {
        tokio::time::timeout(Duration::from_secs(10), async {
            let mut frames = Vec::new();
            let mut observed = Vec::new();
            loop {
                let raw = next_message(stream).await;
                if raw.msg_type != msg_types::TERMINAL_OUTPUT {
                    continue;
                }
                let frame = live_frame(serde_json::from_value(raw.payload).unwrap());
                observed.extend_from_slice(&frame.2);
                frames.push(frame);
                if observed
                    .windows(marker.len())
                    .any(|window| window == marker.as_bytes())
                {
                    return frames;
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("socket never delivered {marker}"))
    }

    send_marker(0).await;
    previous.extend(output_through(&mut first_stream, "plain-marker-500").await);

    for round in 1..=3 {
        let client_id = format!("fresh-{round}");
        let (mut sink, mut stream) = connect_as(&auth, addr, Some(&client_id)).await.unwrap();
        let request = attach(true);
        sink.send(WsMessage::Text(serde_json::to_string(&request).unwrap()))
            .await
            .unwrap();

        // This connection has no previous subscription. Every terminal frame
        // here belongs to the attach under test, even if the first socket has
        // unread output. Do not skip or drain an unmarked frame.
        let mut live = Vec::new();
        let (epoch, through_seq) = tokio::time::timeout(Duration::from_secs(8), async {
            let mut cut = None;
            loop {
                let raw = next_message(&mut stream).await;
                if raw.msg_type == msg_types::TERMINAL_OUTPUT {
                    let payload: TerminalOutputPayload =
                        serde_json::from_value(raw.payload).unwrap();
                    let Some(bootstrap) = &payload.bootstrap else {
                        assert!(cut.is_some(), "unmarked output before bootstrap");
                        live.push(live_frame(payload));
                        continue;
                    };
                    let bytes = base64::engine::general_purpose::STANDARD
                        .decode(payload.data)
                        .unwrap();
                    let marker = format!("plain-marker-{}", 499 + round);
                    assert!(
                        String::from_utf8_lossy(&bytes).contains(&marker),
                        "bootstrap omitted {marker}"
                    );
                    assert!(
                        cut.replace((
                            bootstrap.stream_epoch.unwrap(),
                            bootstrap.through_seq.unwrap()
                        ))
                        .is_none(),
                        "duplicate bootstrap"
                    );
                } else if raw.id == request.id {
                    assert_eq!(raw.msg_type, msg_types::OK);
                    let reply: ClientAttachResponse = serde_json::from_value(raw.payload).unwrap();
                    let (epoch, through) = cut.expect("attach succeeded before its bootstrap");
                    assert_eq!(reply.stream_epoch, Some(epoch));
                    assert_eq!(reply.stream_cursor, Some(through));
                    break (epoch, through);
                }
            }
        })
        .await
        .expect("missing attach response");

        send_marker(round).await;
        let marker = format!("plain-marker-{}", 500 + round);
        let (new_frames, old_frames) = tokio::join!(
            output_through(&mut stream, &marker),
            output_through(&mut first_stream, &marker),
        );
        previous.extend(old_frames);
        live.extend(new_frames);
        assert_eq!(
            live.first().map(|(epoch, seq, _)| (*epoch, *seq)),
            Some((epoch, through_seq + 1)),
            "fresh live output must start at the next sequence after the bootstrap",
        );
        assert!(live
            .windows(2)
            .all(|frames| frames[0].0 == frames[1].0 && frames[0].1 + 1 == frames[1].1));
        assert_eq!(
            live,
            previous
                .into_iter()
                .filter(|(_, seq, _)| *seq > through_seq)
                .collect::<Vec<_>>(),
            "both peers must see the same live frames after the cut",
        );
        previous = Vec::new();
    }

    tmux.kill_session(&session_name).await.ok();
    handle.shutdown().await.ok();
}

#[tokio::test]
async fn a_plain_first_attach_sends_the_history_it_was_asked_for() {
    // #321 S6, plus the mode restoration of #1096 criterion 13. The Plain arm's
    // first attach used to send nothing at all, so a browser on the fallback
    // transport got no scrollback — and under Plain there is nowhere else for
    // it to come from: a tmux client paints its own screen and never replays
    // the pane's history into xterm's.
    //
    // The assertion is on the wire, before the ok, because that ordering *is*
    // the contract: the snapshot has to be enqueued before the live forwarder
    // exists, or the two race.
    let (addr, handle, auth) = start_server(19086).await.unwrap();

    let tmux = SessionManager::new();
    let session = TestSession::new("plain-bootstrap");
    let session_name = session.name().to_string();
    tmux.create_session(&session_name, 80, 24, "/tmp", &[])
        .await
        .unwrap();

    // A pane that both holds a marker and is *in a mode* — the two things a
    // capture can and cannot carry, in one fixture. `sh -c` with a blocking
    // `cat` rather than a plain `echo`, because a shell that comes back to its
    // prompt resets the mode on the way: readline re-asserts its own, and the
    // measured symptom is a `keypad_cursor_flag` of 0 by the time anything asks.
    let marker = "PLAIN-BOOTSTRAP-MARKER";
    let mut setup = String::from("sh -c 'printf \"\\033[?1h\"; echo ");
    setup.push_str(marker);
    setup.push_str("; cat > /dev/null'\n");
    TmuxDep::global()
        .ops()
        .send_keys(&session_name, &setup)
        .await
        .unwrap();

    // Give the pane a moment to run the setup line before polling flags — under
    // parallel coverage runs the 5 s deadline alone was too tight (#321 push).
    tokio::time::sleep(Duration::from_millis(300)).await;

    // Waited on the *flags*, not on the marker: the mode is what the wait is
    // for, and asking tmux for it is the same query the bootstrap under test
    // makes — so a wrong reading here fails here rather than as a mysterious
    // wire assertion below.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let flags = TmuxDep::global()
            .ops()
            .pane_mode_flags(&session_name)
            .await
            .expect("the pane mode query works against a real tmux");
        if flags.keypad_cursor {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "if this fails the fixture never set the mode, and the assertion \
             below would be asking about nothing"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let (mut sink, mut stream) = connect(&auth, addr).await.unwrap();

    // `None` — the client says nothing, which is what every client predating
    // the field does, and what the CLI's own attach sends.
    let attach = ClientAttachPayload {
        session_name: session_name.to_string(),
        width: 80,
        height: 24,
        // These tests state a size they mean, so it is authoritative — the
        // same thing a client predating the field says by saying nothing
        // (#1265).
        size_known: None,
        env_snapshots: Vec::new(),
        needs_bootstrap: None,
        subscription_id: None,
    };
    let req = new_message(msg_types::CLIENT_ATTACH, attach);
    sink.send(WsMessage::Text(serde_json::to_string(&req).unwrap()))
        .await
        .unwrap();

    let mut bootstrap: Option<serde_json::Value> = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let frame = tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await
            .expect("timeout waiting for the attach response")
            .expect("stream ended")
            .expect("error reading the attach response");
        let WsMessage::Text(text) = frame else {
            continue;
        };
        let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
        match parsed["msg_type"].as_str().unwrap_or("") {
            msg_types::OK => break,
            msg_types::TERMINAL_OUTPUT => {
                if let Some(marker_field) = parsed["payload"].get("bootstrap") {
                    bootstrap = Some(serde_json::json!({
                        "marker": marker_field.clone(),
                        "data": parsed["payload"]["data"].clone(),
                    }));
                }
            }
            _ => {}
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for ok, last frames: {bootstrap:?}"
        );
    }

    let bootstrap = bootstrap.expect("a Plain first attach sent no bootstrap at all");
    assert_eq!(
        bootstrap["marker"]["requested_lines"].as_u64(),
        Some(u64::from(nession_agent::tmux::HISTORY_LIMIT_LINES)),
        "the snapshot is the depth the agent owns, not a number of its own"
    );
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(bootstrap["data"].as_str().expect("base64 data"))
        .expect("the bootstrap payload is base64");
    // The join of the snapshot has to be the session's own history, not a
    // screenful of whatever tmux redrew: the marker was printed before the
    // attach and reaches the client only through this frame.
    assert!(
        String::from_utf8_lossy(&bytes).contains(marker),
        "the bootstrap does not carry the pane's history: {:?}",
        String::from_utf8_lossy(&bytes)
    );

    // **Every line ends CRLF, not LF.** A capture is a screen reconstruction
    // and a screen has no carriage returns in it — measured: `capture-pane -p`
    // emits `41 41 41 0a` for a line `AAA` — while the live stream from the same
    // pane carries `\r\n`, because the tty's ONLCR runs upstream of tmux.
    // Written into xterm with `convertEol: false`, an LF-only capture leaves the
    // cursor in the same column, so the history arrives as a diagonal. Found in
    // a screenshot, with every content assertion green.
    assert!(
        bytes.windows(2).any(|w| w == b"\r\n"),
        "the snapshot has no CRLF, so a terminal fed it would not start its \
         lines at column zero: {:?}",
        String::from_utf8_lossy(&bytes[..bytes.len().min(120)])
    );

    // **The snapshot ends on the last row the session wrote to**, not on the
    // blank screen underneath it. `capture-pane -p -S - -E -` ends at the bottom
    // of the *visible pane*, and a pane that has run three commands is mostly
    // rows nothing was ever written to — measured: 13 of 40 captured rows empty
    // on a 41-row screen. Every one of them was written into xterm and the
    // cursor landed on the last, so the user's content sat at the top of a
    // mostly-empty screen with the caret far below it.
    //
    // Asserted as "the stream does not end in a line terminator", which is the
    // same statement: a trailing blank row *is* a terminator with nothing after
    // it, so this reddens the moment `strip_trailing_blank_rows` stops being
    // called — the wiring half that the unit tests in `bootstrap.rs` cannot see.
    let text = String::from_utf8_lossy(&bytes);
    let last_line = text.rsplit("\r\n").next().unwrap_or_default();
    assert!(
        !last_line.is_empty(),
        "the snapshot ends below its own content, so the pane's unwritten \
         screen is being sent as history (last 60 bytes: {:?})",
        String::from_utf8_lossy(&bytes[bytes.len().saturating_sub(60)..])
    );

    // **The mode, in front of the text.** This is the half a `capture-pane` can
    // never supply and the reason `pane_mode_flags` exists: the pane is in
    // application-cursor mode, `capture-pane -e` carries only SGR attributes
    // (measured — the escapes below appear on no captured line), and a client
    // that came back without this would encode its next arrow key `^[[A` while
    // the application waits for `^[OA` (#1096 criterion 13).
    //
    // Asserted as a position rather than a containment: written after the text
    // it would still restore the mode for *later* keystrokes, but the ordering
    // is the contract — the application's screen is entered before its text is
    // written into it.
    assert!(
        bytes.starts_with(b"\x1b[?1h"),
        "the bootstrap does not open with the pane's mode escapes: {:?}",
        String::from_utf8_lossy(&bytes[..bytes.len().min(80)])
    );

    tmux.kill_session(&session_name).await.ok();
    handle.shutdown().await.ok();
}

/// #2464 SC-01: a screen-only bootstrap restores the pane's caret.
///
/// The pane writes a header, moves its cursor to an empty row and blocks
/// there. Text alone cannot express that position, so the bootstrap must carry
/// the absolute placement the Agent read from tmux; before #2464 it ended at
/// the last written row and the next live byte landed a row too high.
#[tokio::test]
async fn a_plain_bootstrap_restores_a_caret_the_pane_left_on_an_empty_row() {
    let (addr, handle, auth) = start_server(0).await.unwrap();
    let tmux = SessionManager::new();
    let session = TestSession::new("plain-caret");
    let session_name = session.name().to_string();
    // A wide starting pane keeps the fixture's command on one line: the test
    // is about the caret row the bootstrap restores, not about wrapping. The
    // width is explicit because `create_session` now honours it (#2487).
    tmux.create_session(&session_name, 200, 24, "/tmp", &[])
        .await
        .unwrap();

    let marker = "PLAIN-CARET-MARKER";
    // A blocking `cat` after the escape keeps a shell from redrawing its prompt
    // at the caret: the pane is left with its cursor on an otherwise empty row
    // while the last row anything was written to is the marker's.
    let mut setup = String::from("sh -c 'echo ");
    setup.push_str(marker);
    setup.push_str("; printf \"\\033[11;6H\"; cat > /dev/null'\n");
    TmuxDep::global()
        .ops()
        .send_keys(&session_name, &setup)
        .await
        .unwrap();

    // Waited on the cursor query itself: it is the same query the bootstrap
    // makes, so a wrong reading fails here rather than as a mysterious wire
    // assertion.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let position = TmuxDep::global()
            .ops()
            .pane_cursor(&session_name)
            .await
            .expect("the pane cursor query works against a real tmux");
        if position.1 >= 10 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the fixture never parked the caret on an empty row: {position:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // Attach at the window's own size: a size change makes tmux reset the
    // caret column, which would move the pane away from the position this
    // fixture is about. The bootstrap still has to place the caret.
    let (cols, rows) = TmuxDep::global()
        .ops()
        .window_size(&session_name)
        .await
        .expect("the window size query works against a real tmux");

    let (mut sink, mut stream) = connect(&auth, addr).await.unwrap();
    let attach = new_message(
        msg_types::CLIENT_ATTACH,
        ClientAttachPayload {
            session_name: session_name.clone(),
            width: cols,
            height: rows,
            size_known: None,
            env_snapshots: Vec::new(),
            needs_bootstrap: Some(true),
            subscription_id: None,
        },
    );
    sink.send(WsMessage::Text(serde_json::to_string(&attach).unwrap()))
        .await
        .unwrap();

    let mut bootstrap: Option<serde_json::Value> = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let frame = tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await
            .expect("timeout waiting for the attach response")
            .expect("stream ended")
            .expect("error reading the attach response");
        let WsMessage::Text(text) = frame else {
            continue;
        };
        let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
        match parsed["msg_type"].as_str().unwrap_or("") {
            msg_types::OK => break,
            msg_types::TERMINAL_OUTPUT => {
                if let Some(bootstrap_field) = parsed["payload"].get("bootstrap") {
                    bootstrap = Some(serde_json::json!({
                        "data": parsed["payload"]["data"].clone(),
                        "bootstrap": bootstrap_field.clone(),
                    }));
                }
            }
            _ => {}
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for ok, last frames: {bootstrap:?}"
        );
    }

    let bootstrap = bootstrap.expect("a first attach sent no bootstrap");
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(
            bootstrap["data"]
                .as_str()
                .expect("bootstrap data is base64"),
        )
        .expect("bootstrap payload is valid base64");
    assert!(
        String::from_utf8_lossy(&bytes).contains(marker),
        "the bootstrap does not carry the marker: {:?}",
        String::from_utf8_lossy(&bytes[bytes.len().saturating_sub(120)..])
    );
    // The caret is read after the attach: an attach that changes the window
    // size makes tmux clamp/reset the caret column, so the position the
    // bootstrap must restore is the pane's **post-resize** one.
    let (cursor_x, cursor_y, _pane_height) = TmuxDep::global()
        .ops()
        .pane_cursor(&session_name)
        .await
        .expect("the pane cursor still answers after the bootstrap");
    assert!(
        cursor_y >= 10,
        "the attach moved the pane off the empty caret row: ({cursor_x},{cursor_y})"
    );
    let expected = nession_agent::server::bootstrap::cursor_escape(cursor_x, cursor_y);
    assert!(
        bytes
            .windows(expected.len())
            .any(|window| window == expected.as_slice()),
        "the bootstrap does not place the caret at the pane's empty row \
         ({cursor_x},{cursor_y}): {:?}",
        String::from_utf8_lossy(&bytes[bytes.len().saturating_sub(160)..])
    );
    // The caret can only land there if the blank rows above it were kept —
    // that is the trimming floor, and it is what makes the row index mean the
    // pane's row rather than "the row after the last text".
    let text = String::from_utf8_lossy(&bytes);
    let breaks = text.matches("\r\n").count();
    assert!(
        breaks >= usize::from(cursor_y),
        "the stream kept {breaks} line breaks but the caret row is {cursor_y}: \n{text:?}"
    );
    assert_eq!(
        bootstrap["bootstrap"]["fidelity"].as_str(),
        Some("screen-only"),
        "a complete capture with modes and caret is a screen reconstruction, \
         neither a full VT checkpoint nor a degraded one"
    );

    tmux.kill_session(&session_name).await.ok();
    handle.shutdown().await.ok();
}

/// #1490/#2464 regression: the caret floor must not truncate scrollback.
///
/// `capture-pane -S -<history>` starts above the visible pane and `-J` joins a
/// wrapped line, so the pane's cursor row is not a line index into the
/// capture. Treating it as one kept the capture's first `cursor_y + 1` lines
/// and dropped everything below — the Relay reload test came back with the
/// first sixteen of twenty written lines. The trim must remove only blank
/// geometry; it may never remove a written line.
#[tokio::test]
async fn a_bootstrap_trim_keeps_history_above_the_visible_pane() {
    let tmux = SessionManager::new();
    let session = TestSession::new("bootstrap-history-trim");
    let session_name = session.name().to_string();
    tmux.create_session(&session_name, 80, 16, "/tmp", &[])
        .await
        .unwrap();
    // Sixteen rows so twenty printed lines leave four in tmux history, which
    // is exactly the shape a `-S -5000` capture carries above the visible
    // pane.
    TmuxDep::global()
        .ops()
        .resize_window(&session_name, 80, 16)
        .await
        .expect("the window can be made short");

    // A short command whose *output* is the twenty lines. Spelling twenty
    // `echo` calls on one line makes the shell's command echo longer than the
    // pane, and the wrap can split a marker across grid lines; it also puts
    // `TRIM-20` in that echo, so waiting for it would no longer wait for the
    // output at all.
    let setup = "sh -c 'seq -f TRIM-%02g 1 20; cat > /dev/null'\n".to_string();
    TmuxDep::global()
        .ops()
        .send_keys(&session_name, &setup)
        .await
        .expect("the fixture is typed into the pane");

    let ops = TmuxDep::global().ops();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let captured = loop {
        let captured = ops
            .capture_pane(&session_name, nession_agent::tmux::HISTORY_LIMIT_LINES)
            .await
            .expect("the capture works against a real tmux")
            .unwrap_or_default();
        if String::from_utf8_lossy(&captured).contains("TRIM-20") {
            break captured;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the fixture never printed its last line: {:?}",
            String::from_utf8_lossy(&captured)
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };

    let (_, cursor_y, pane_height) = ops
        .pane_cursor(&session_name)
        .await
        .expect("the cursor query works against a real tmux");
    let mut trimmed = captured.clone();
    nession_agent::server::bootstrap::strip_trailing_blank_rows(
        &mut trimmed,
        Some((cursor_y, pane_height)),
    );

    let text = String::from_utf8_lossy(&trimmed);
    for i in 1..=20 {
        assert!(
            text.contains(&format!("TRIM-{i:02}")),
            "the trim dropped TRIM-{i:02} from a {pane_height}-row pane with \
             cursor row {cursor_y}: {text:?}"
        );
    }
    assert!(
        trimmed.len() <= captured.len(),
        "the floor may only remove blank geometry"
    );

    tmux.kill_session(&session_name).await.ok();
}

/// #2124 SC-01/SC-03: a Control-mode first attach's bootstrap names an atomic
/// cut at the session stream's position 0, and the live stream starts at 1.
///
/// The capture is the attach's own, taken on the control channel; `%output`
/// the capture covers is dropped from the live stream, so the session stream
/// created with the attach begins exactly where the snapshot ends. Before
/// #2124 the wire still said `unverified` with no epoch, so a first attach
/// could never establish a parser position.
#[tokio::test]
async fn a_control_first_attach_names_an_atomic_epoch_start_cut() {
    let (addr, handle, auth) = start_server_in_mode(AttachMode::Control).await.unwrap();
    let tmux = SessionManager::new();
    let session = TestSession::new("control-bootstrap");
    let session_name = session.name().to_string();
    tmux.create_session(&session_name, 80, 24, "/tmp", &[])
        .await
        .unwrap();

    // History that must be inside the capture, not the live stream.
    let marker = "CONTROL-BOOTSTRAP-MARKER";
    TmuxDep::global()
        .ops()
        .send_keys(&session_name, &format!("echo {marker}\n"))
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let capture = TmuxDep::global()
            .ops()
            .capture_pane(&session_name, 200)
            .await
            .expect("capture works against a real tmux");
        if capture
            .as_deref()
            .is_some_and(|bytes| String::from_utf8_lossy(bytes).contains(marker))
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the fixture never painted its marker"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let (mut sink, mut stream) = connect(&auth, addr).await.unwrap();
    let attach = new_message(
        msg_types::CLIENT_ATTACH,
        ClientAttachPayload {
            session_name: session_name.clone(),
            width: 80,
            height: 24,
            size_known: None,
            env_snapshots: Vec::new(),
            needs_bootstrap: Some(true),
            subscription_id: None,
        },
    );
    sink.send(WsMessage::Text(serde_json::to_string(&attach).unwrap()))
        .await
        .unwrap();

    let mut bootstrap: Option<serde_json::Value> = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let frame = tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await
            .expect("timeout waiting for the attach response")
            .expect("stream ended")
            .expect("error reading the attach response");
        let WsMessage::Text(text) = frame else {
            continue;
        };
        let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
        match parsed["msg_type"].as_str().unwrap_or("") {
            msg_types::OK => break,
            msg_types::TERMINAL_OUTPUT => {
                if let Some(marker) = parsed["payload"].get("bootstrap") {
                    bootstrap = Some(marker.clone());
                }
            }
            _ => {}
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for the attach to be ok"
        );
    }

    let bootstrap = bootstrap.expect("a Control first attach sent no bootstrap");
    let epoch = bootstrap["stream_epoch"]
        .as_u64()
        .expect("the epoch-start cut must name the session's stream epoch");
    assert_eq!(bootstrap["cut_consistency"].as_str(), Some("atomic"));
    assert_eq!(
        bootstrap["through_seq"].as_u64(),
        Some(0),
        "the control barrier's cut is the stream's position zero"
    );
    assert_ne!(
        bootstrap["fidelity"].as_str(),
        Some("full-vt"),
        "a pane capture is a screen projection, never full VT"
    );
    assert!(
        bootstrap["truncated"].as_bool().is_some(),
        "truncation is stated independently of the cut"
    );

    // Produce one more line and collect every positioned live event. The
    // barrier promises the stream starts at 1: the capture owns everything
    // strictly before it, so no later ordinal can be first and 0 is never a
    // live event (an initial authoritative resize may own seq 1).
    use base64::Engine;
    let input = serde_json::json!({
        "msg_type": msg_types::TERMINAL_INPUT,
        "id": "input-after-bootstrap",
        "timestamp": std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs(),
        "payload": {
            "session_name": session_name,
            "data": base64::engine::general_purpose::STANDARD.encode("echo AFTER-BOOTSTRAP\n"),
        },
    });
    sink.send(WsMessage::Text(input.to_string())).await.unwrap();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let mut seqs: Vec<u64> = Vec::new();
    let mut saw_output = false;
    while tokio::time::Instant::now() < deadline {
        let frame = match tokio::time::timeout(Duration::from_millis(500), stream.next()).await {
            Ok(Some(Ok(WsMessage::Text(text)))) => {
                serde_json::from_str::<serde_json::Value>(&text).unwrap_or_default()
            }
            Ok(Some(Ok(_))) => continue,
            Ok(Some(Err(_))) | Ok(None) => break,
            Err(_) => continue,
        };
        let msg_type = frame["msg_type"].as_str().unwrap_or("");
        if msg_type != msg_types::TERMINAL_OUTPUT && msg_type != msg_types::TERMINAL_RESIZE {
            continue;
        }
        // A bootstrap carries no position; only live events do.
        if frame["payload"].get("bootstrap").is_some() {
            continue;
        }
        let (Some(frame_epoch), Some(seq)) = (
            frame["payload"]["stream_epoch"].as_u64(),
            frame["payload"]["stream_seq"].as_u64(),
        ) else {
            continue;
        };
        assert_eq!(
            frame_epoch, epoch,
            "every live event stays on the bootstrap's stream: {frame}"
        );
        seqs.push(seq);
        if msg_type == msg_types::TERMINAL_OUTPUT {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(frame["payload"]["data"].as_str().unwrap_or(""))
                .unwrap_or_default();
            saw_output |= String::from_utf8_lossy(&bytes).contains("AFTER-BOOTSTRAP");
        }
        if saw_output && seqs.iter().min() == Some(&1) {
            break;
        }
    }
    assert!(
        saw_output,
        "the live stream never delivered the post-bootstrap output: {seqs:?}"
    );
    assert_eq!(
        seqs.iter().min(),
        Some(&1),
        "the stream must start at seq 1, not at a later ordinal: {seqs:?}"
    );
    assert!(
        !seqs.contains(&0),
        "position 0 is the cut itself, never a live event: {seqs:?}"
    );

    tmux.kill_session(&session_name).await.ok();
    handle.shutdown().await.ok();
}

#[tokio::test]
async fn integration_terminal_io_flow() {
    let (addr, handle, auth) = start_server(19085).await.unwrap();

    let tmux = SessionManager::new();
    let session = TestSession::new("io");
    let session_name = session.name().to_string();
    tmux.create_session(&session_name, 80, 24, "/tmp", &[])
        .await
        .unwrap();

    // The session is generated per run; the static Agent token reaches it
    // without a per-session grant (#3440).
    let (mut sink, mut stream) = connect(&auth, addr).await.unwrap();

    // Attach.
    let attach = ClientAttachPayload {
        session_name: session_name.to_string(),
        width: 80,
        height: 24,
        // These tests state a size they mean, so it is authoritative — the
        // same thing a client predating the field says by saying nothing
        // (#1265).
        size_known: None,
        env_snapshots: Vec::new(),
        needs_bootstrap: None,
        subscription_id: None,
    };
    let req = new_message(msg_types::CLIENT_ATTACH, attach);
    let _: nession_agent::server::websocket::Message<ClientAttachResponse> =
        round_trip(&mut sink, &mut stream, &req).await.unwrap();

    // Send terminal input immediately — post-attach sleep breaks macOS PTY writes.
    use base64::Engine;
    let input = base64::engine::general_purpose::STANDARD.encode(b"echo hello\n");
    let payload = nession_agent::server::websocket::TerminalInputPayload {
        session_name: session_name.to_string(),
        data: input,
        control_generation: None,
        input_epoch: None,
        seq_start: None,
        seq_end: None,
    };
    let req = new_message(msg_types::TERMINAL_INPUT, payload);
    let resp: nession_agent::server::websocket::Message<OkPayload> =
        round_trip(&mut sink, &mut stream, &req).await.unwrap();
    assert_eq!(resp.msg_type, msg_types::OK);

    // Wait for terminal output.
    tokio::time::sleep(std::time::Duration::from_millis(1000)).await;

    let mut got_hello = false;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(std::time::Duration::from_secs(2), stream.next()).await {
            Ok(Some(Ok(WsMessage::Text(text)))) => {
                let msg: nession_agent::server::websocket::Message<serde_json::Value> =
                    serde_json::from_str(&text).unwrap();
                if msg.msg_type == msg_types::TERMINAL_OUTPUT {
                    let b64 = msg.payload.get("data").unwrap().as_str().unwrap();
                    let decoded = base64::engine::general_purpose::STANDARD
                        .decode(b64)
                        .unwrap();
                    if String::from_utf8_lossy(&decoded).contains("hello") {
                        got_hello = true;
                        break;
                    }
                }
            }
            _ => break,
        }
    }

    // Detach and clean up.
    let detach = ClientDetachPayload {
        session_name: session_name.to_string(),
    };
    let req = new_message(msg_types::CLIENT_DETACH, detach);
    let _: nession_agent::server::websocket::Message<serde_json::Value> =
        round_trip(&mut sink, &mut stream, &req).await.unwrap();

    tmux.kill_session(&session_name).await.ok();
    handle.shutdown().await.ok();

    assert!(got_hello, "expected terminal output containing 'hello'");
}

/// A resize the agent records reaches the client at the position it was
/// recorded at (#1303).
///
/// `record_resize` consumes a sequence number. Before this, the frame that
/// reported the resize carried no position and the agent sent nothing else for
/// it, so a client's cursor — contiguous by construction — had a hole exactly
/// where the stream log had an event. Every attach paid for it twice over: a
/// client fits its terminal and resizes on the way in, so the hole sat between
/// the attach's seeded cursor and the first output frame, and the round trip
/// that closed it returned the very resize the client had already applied.
///
/// Three places read a stream position and all three have to agree: what the
/// **attach** seeded, what the agent **broadcast**, and what the log **reports**
/// to a resume. A frame whose position is not the log's would have the client
/// filter its own replay as a duplicate; a frame with no position at all is the
/// hole. So this asserts the position exists, that it is the log's, and that
/// the log it is being placed in has no gaps.
#[tokio::test]
async fn a_recorded_resize_reaches_the_client_at_its_stream_position() {
    let (addr, handle, auth) = start_server(19087).await.unwrap();

    let tmux = SessionManager::new();
    let session = TestSession::new("resize-seq");
    let session_name = session.name().to_string();
    tmux.create_session(&session_name, 80, 24, "/tmp", &[])
        .await
        .unwrap();

    let (mut sink, mut stream) = connect(&auth, addr).await.unwrap();

    let attach = ClientAttachPayload {
        session_name: session_name.to_string(),
        width: 80,
        height: 24,
        size_known: None,
        env_snapshots: Vec::new(),
        // No history: this test counts stream positions, and a bootstrap is
        // outside the timeline by construction — the agent gives it no
        // position precisely so it cannot be taken for an event in the stream.
        needs_bootstrap: Some(false),
        subscription_id: None,
    };
    let req = new_message(msg_types::CLIENT_ATTACH, attach);
    let attached: nession_agent::server::websocket::Message<ClientAttachResponse> =
        round_trip(&mut sink, &mut stream, &req).await.unwrap();
    let seeded_epoch = attached
        .payload
        .stream_epoch
        .expect("the attach seeds an epoch");
    let seeded_cursor = attached
        .payload
        .stream_cursor
        .expect("the attach seeds a cursor");

    // The resize is what consumes the position this test is about; the input
    // that follows is what would be held behind it if a client had to recover
    // the hole with a round trip.
    let resize = nession_agent::server::websocket::TerminalResizePayload {
        session_name: session_name.to_string(),
        cols: 100,
        rows: 30,
        control_generation: None,
        stream_epoch: None,
        stream_seq: None,
    };
    let req = new_message(msg_types::TERMINAL_RESIZE, resize);
    let resize_id = req.id.clone();
    sink.send(WsMessage::Text(serde_json::to_string(&req).unwrap()))
        .await
        .unwrap();

    use base64::Engine;
    let input = base64::engine::general_purpose::STANDARD.encode(b"echo resize-seq\n");
    let req = new_message(
        msg_types::TERMINAL_INPUT,
        nession_agent::server::websocket::TerminalInputPayload {
            session_name: session_name.to_string(),
            data: input,
            control_generation: None,
            input_epoch: None,
            seq_start: None,
            seq_end: None,
        },
    );
    sink.send(WsMessage::Text(serde_json::to_string(&req).unwrap()))
        .await
        .unwrap();

    // Drain until the resize has been both answered and broadcast and the
    // stream has moved past it. Everything the connection delivers carries a
    // position, so what arrives is also what a client would have to account
    // for.
    let mut acked = false;
    let mut broadcast = None;
    let mut delivered: Vec<u64> = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while tokio::time::Instant::now() < deadline {
        let Some(frame) = next_frame_within(&mut stream, Duration::from_secs(2))
            .await
            .unwrap()
        else {
            continue;
        };
        if frame.get("id").and_then(serde_json::Value::as_str) == Some(resize_id.as_str()) {
            acked = true;
        }
        let payload = frame.get("payload");
        match frame.get("msg_type").and_then(serde_json::Value::as_str) {
            Some(t) if t == msg_types::TERMINAL_RESIZE => broadcast = Some(frame),
            Some(t) if t == msg_types::TERMINAL_OUTPUT => {
                if let Some(seq) = payload
                    .and_then(|p| p.get("stream_seq"))
                    .and_then(serde_json::Value::as_u64)
                {
                    delivered.push(seq);
                }
            }
            _ => {}
        }
        // The resize ACK/broadcast can reach this reader before earlier
        // asynchronous terminal output. Do not assert on that partial receive
        // window: a valid late frame would otherwise look like a missing
        // stream position ([1, 3] before position 2 arrives).
        //
        // This does not waive stream gaps. The same bounded deadline applies,
        // and the strict no-gap assertion below still fails if a position
        // never arrives.
        if acked {
            if let Some(resize_seq) = broadcast
                .as_ref()
                .and_then(|frame| frame.get("payload"))
                .and_then(|payload| payload.get("stream_seq"))
                .and_then(serde_json::Value::as_u64)
            {
                if !delivered.is_empty() {
                    let mut received = delivered.clone();
                    received.push(resize_seq);
                    received.sort_unstable();
                    if received.windows(2).all(|pair| pair[1] == pair[0] + 1) {
                        break;
                    }
                }
            }
        }
    }

    assert!(acked, "the resize request was never answered");
    let frame = broadcast.expect("the recorded resize was never broadcast to the client");
    let payload = frame.get("payload").expect("a resize frame has a payload");
    let epoch = payload
        .get("stream_epoch")
        .and_then(serde_json::Value::as_u64)
        .expect(
            "the broadcast resize carries no stream_epoch: it consumed a sequence number, \
             so a client can only account for it as a hole (#1303)",
        );
    let seq = payload
        .get("stream_seq")
        .and_then(serde_json::Value::as_u64)
        .expect(
            "the broadcast resize carries no stream_seq: the position it was recorded at is \
             exactly what the client's cursor needs (#1303)",
        );
    assert_eq!(
        epoch, seeded_epoch,
        "the broadcast resize is on a different epoch than the attach that seeded the cursor"
    );
    assert!(
        seq > seeded_cursor,
        "the resize reports seq {seq}, which the seeded cursor {seeded_cursor} has already passed"
    );
    assert_eq!(
        payload.get("cols").and_then(serde_json::Value::as_u64),
        Some(80),
        "the broadcast carries the size actually applied: the Session's columns"
    );

    // And it is the log's position, not merely *a* position: the events after
    // the seeded cursor are contiguous, and the one at this sequence number is
    // the same resize. Read as raw JSON because that is what the client reads —
    // the assertion is about the wire, not about a Rust type agreeing with
    // itself.
    let resume = new_message(
        msg_types::TERMINAL_STREAM_RESUME,
        nession_agent::server::websocket::TerminalStreamResumePayload {
            session_name: session_name.to_string(),
            stream_epoch: seeded_epoch,
            after_seq: seeded_cursor,
        },
    );
    let reply: nession_agent::server::websocket::Message<serde_json::Value> =
        round_trip(&mut sink, &mut stream, &resume).await.unwrap();
    assert_eq!(
        reply
            .payload
            .get("epoch_match")
            .and_then(serde_json::Value::as_bool),
        Some(true),
        "the log refused the epoch the attach itself seeded"
    );
    let events = reply
        .payload
        .get("events")
        .and_then(|v| v.as_array())
        .expect("a resume reply carries its events");
    let log: Vec<u64> = events
        .iter()
        .filter_map(|event| event.get("stream_seq").and_then(serde_json::Value::as_u64))
        .collect();
    assert!(
        !log.is_empty(),
        "the log has nothing after the seeded cursor"
    );
    assert_eq!(
        log,
        (seeded_cursor + 1..=seeded_cursor + log.len() as u64).collect::<Vec<u64>>(),
        "the log is not contiguous from the cursor the attach seeded, so no client can \
         advance past it without a round trip"
    );
    let logged_resize = events
        .iter()
        .find(|event| event.get("stream_seq").and_then(serde_json::Value::as_u64) == Some(seq))
        .expect("seq {seq} is in the log");
    assert_eq!(
        (
            logged_resize
                .get("kind")
                .and_then(serde_json::Value::as_str),
            logged_resize
                .get("cols")
                .and_then(serde_json::Value::as_u64),
        ),
        (Some("resize"), Some(80)),
        "the position the resize was broadcast at holds something else in the log: a client \
         would take the live frame for a duplicate and drop it"
    );

    // The stream positions that reached the client live are a subset of the
    // log's and have no gaps of their own — the property the whole change
    // exists for.
    let mut live = delivered.clone();
    live.push(seq);
    live.sort_unstable();
    assert_eq!(
        live,
        (live[0]..=live[live.len() - 1]).collect::<Vec<u64>>(),
        "the positions delivered live have a gap: {live:?}"
    );
    assert!(
        live.iter().all(|s| log.contains(s)),
        "a position delivered live ({live:?}) is not in the log ({log:?})"
    );

    let detach = ClientDetachPayload {
        session_name: session_name.to_string(),
    };
    let req = new_message(msg_types::CLIENT_DETACH, detach);
    let _: nession_agent::server::websocket::Message<serde_json::Value> =
        round_trip(&mut sink, &mut stream, &req).await.unwrap();

    tmux.kill_session(&session_name).await.ok();
    handle.shutdown().await.ok();
}

/// `agent.terminal.stream.resume` says which window it is answering from, and
/// whether that answer is the whole of it (#1304).
///
/// `epoch_match` answers "is this the stream you asked about" and nothing else.
/// It never answered "does this stream still hold everything you are missing",
/// and a stream log is bounded — the ring evicts from the front — so a client
/// that was away long enough was handed a tail starting far above its cursor,
/// under a matching epoch, with nothing on the wire saying the stretch in
/// between was gone. It read that as complete recovery and advanced its cursor
/// over output no later request could return.
///
/// The assertions are on the **raw JSON**, because the wire is what a client
/// reads; a value shaped by a Rust type agreeing with itself would prove
/// nothing about it.
///
/// The window reachable here is a fresh session's, so nothing has been evicted
/// and the floor is the first event. Eviction itself is `session_terminal.rs`'s
/// — `stream_of` drives the real policy with a small ring — because reaching it
/// through a real pane would take 4096 events and exercise the same code.
#[tokio::test]
async fn a_resume_states_its_window_and_whether_it_is_complete() {
    let (addr, handle, auth) = start_server(19094).await.unwrap();

    let tmux = SessionManager::new();
    let session = TestSession::new("stream-window");
    let session_name = session.name().to_string();
    tmux.create_session(&session_name, 80, 24, "/tmp", &[])
        .await
        .unwrap();

    let (mut sink, mut stream) = connect(&auth, addr).await.unwrap();

    let attach = ClientAttachPayload {
        session_name: session_name.to_string(),
        width: 80,
        height: 24,
        size_known: None,
        env_snapshots: Vec::new(),
        // No history: a bootstrap is outside the timeline by construction, and
        // this test counts the positions that are in it.
        needs_bootstrap: Some(false),
        subscription_id: None,
    };
    let req = new_message(msg_types::CLIENT_ATTACH, attach);
    let attached: nession_agent::server::websocket::Message<ClientAttachResponse> =
        round_trip(&mut sink, &mut stream, &req).await.unwrap();
    let seeded_epoch = attached
        .payload
        .stream_epoch
        .expect("the attach seeds an epoch");
    let seeded_cursor = attached
        .payload
        .stream_cursor
        .expect("the attach seeds a cursor");

    // Something in the stream past the seeded cursor, so the first answer has a
    // window and events to state it over.
    use base64::Engine;
    let input = base64::engine::general_purpose::STANDARD.encode(b"echo stream-window\n");
    let req = new_message(
        msg_types::TERMINAL_INPUT,
        nession_agent::server::websocket::TerminalInputPayload {
            session_name: session_name.to_string(),
            data: input,
            control_generation: None,
            input_epoch: None,
            seq_start: None,
            seq_end: None,
        },
    );
    sink.send(WsMessage::Text(serde_json::to_string(&req).unwrap()))
        .await
        .unwrap();

    let mut delivered: Vec<u64> = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while tokio::time::Instant::now() < deadline {
        let Some(frame) = next_frame_within(&mut stream, Duration::from_secs(2))
            .await
            .unwrap()
        else {
            continue;
        };
        if frame.get("msg_type").and_then(serde_json::Value::as_str)
            == Some(msg_types::TERMINAL_OUTPUT)
        {
            if let Some(seq) = frame
                .get("payload")
                .and_then(|p| p.get("stream_seq"))
                .and_then(serde_json::Value::as_u64)
            {
                delivered.push(seq);
            }
        }
        if delivered.iter().any(|seq| *seq > seeded_cursor) {
            break;
        }
    }
    assert!(
        delivered.iter().any(|seq| *seq > seeded_cursor),
        "the pane produced nothing after the attach, so there is no window to \
         state: {delivered:?}"
    );

    let resume = |epoch: u64, after_seq: u64| {
        new_message(
            msg_types::TERMINAL_STREAM_RESUME,
            nession_agent::server::websocket::TerminalStreamResumePayload {
                session_name: session_name.clone(),
                stream_epoch: epoch,
                after_seq,
            },
        )
    };

    let req = resume(seeded_epoch, seeded_cursor);
    let reply: nession_agent::server::websocket::Message<serde_json::Value> =
        round_trip(&mut sink, &mut stream, &req).await.unwrap();
    assert_eq!(
        reply
            .payload
            .get("complete")
            .and_then(serde_json::Value::as_bool),
        Some(true),
        "a replay from the cursor the attach itself seeded was answered as \
         incomplete, which tells a client with a whole buffer to distrust it"
    );
    assert_eq!(
        reply
            .payload
            .get("first_available_seq")
            .and_then(serde_json::Value::as_u64),
        Some(1),
        "the answer states no retained window, so a client cannot tell a tail \
         whose beginning was evicted from a stream with nothing more to send \
         (#1304)"
    );
    let events = reply
        .payload
        .get("events")
        .and_then(|v| v.as_array())
        .expect("a resume reply carries its events");
    let log: Vec<u64> = events
        .iter()
        .filter_map(|event| event.get("stream_seq").and_then(serde_json::Value::as_u64))
        .collect();
    assert_eq!(
        log,
        (seeded_cursor + 1..=seeded_cursor + log.len() as u64).collect::<Vec<u64>>(),
        "the replay is not contiguous from the cursor the attach seeded, so no \
         client can advance past it without a round trip"
    );

    // A cursor at the head of what just arrived. The answer may carry more
    // events — the pane is live — and the assertion covers both shapes: an
    // empty answer is the one that used to be ambiguous, and it is complete by
    // the same law as any other, because this cursor is inside the window.
    let head = *log.last().expect("the first reply carried events");
    let req = resume(seeded_epoch, head);
    let reply: nession_agent::server::websocket::Message<serde_json::Value> =
        round_trip(&mut sink, &mut stream, &req).await.unwrap();
    assert_eq!(
        reply
            .payload
            .get("first_available_seq")
            .and_then(serde_json::Value::as_u64),
        Some(1),
        "the window moved between two resumes that evicted nothing"
    );
    assert_eq!(
        reply
            .payload
            .get("complete")
            .and_then(serde_json::Value::as_bool),
        Some(true),
        "a replay from a cursor inside the window was answered as incomplete"
    );
    let events = reply
        .payload
        .get("events")
        .and_then(|v| v.as_array())
        .expect("a resume reply carries its events");
    let after: Vec<u64> = events
        .iter()
        .filter_map(|event| event.get("stream_seq").and_then(serde_json::Value::as_u64))
        .collect();
    assert_eq!(
        after,
        (head + 1..=head + after.len() as u64).collect::<Vec<u64>>(),
        "the answer to a head cursor is not contiguous from it"
    );

    // An epoch this agent never issued. The behaviour #1094 shipped is
    // unchanged, and the new fields are **absent** rather than zero: the live
    // epoch's floor is not an answer to a request about a stream this agent no
    // longer has, and a caller's sequences are not comparable with it.
    let req = resume(seeded_epoch.wrapping_add(1), seeded_cursor);
    let reply: nession_agent::server::websocket::Message<serde_json::Value> =
        round_trip(&mut sink, &mut stream, &req).await.unwrap();
    assert_eq!(
        reply
            .payload
            .get("epoch_match")
            .and_then(serde_json::Value::as_bool),
        Some(false),
        "a request about another stream was answered as if it matched"
    );
    assert!(
        reply.payload.get("first_available_seq").is_none(),
        "an epoch mismatch stated a window: the field's absence is what says \
         there is no position for this request, and a zero would say the \
         opposite"
    );
    assert!(
        reply.payload.get("complete").is_none(),
        "an epoch mismatch stated completeness about a stream it is not about"
    );
    assert_eq!(
        reply
            .payload
            .get("events")
            .and_then(|v| v.as_array())
            .map(Vec::len),
        Some(0),
        "an epoch mismatch carried events from the live stream"
    );

    let detach = ClientDetachPayload {
        session_name: session_name.to_string(),
    };
    let req = new_message(msg_types::CLIENT_DETACH, detach);
    let _: nession_agent::server::websocket::Message<serde_json::Value> =
        round_trip(&mut sink, &mut stream, &req).await.unwrap();

    tmux.kill_session(&session_name).await.ok();
    handle.shutdown().await.ok();
}

// ---------------------------------------------------------------------------
// Web UI compatibility handlers
// ---------------------------------------------------------------------------

use nession_agent::server::websocket::{
    WebAttachInfo, WebSessionCreatePayload, WebSessionCreateResponse, WebSessionKillPayload,
    WebSessionKillResponse, WebSessionsListResponse,
};

#[tokio::test]
async fn integration_web_ui_client_auth() {
    let (addr, handle, _auth) = start_server(19086).await.unwrap();
    // Raw dial: this test is the handshake itself, so it sends the first frame.
    let (mut sink, mut stream) = dial_plain(addr).await.unwrap();

    let req = new_message(
        msg_types::CLIENT_AUTH,
        serde_json::json!({"auth_token": TEST_AGENT_TOKEN}),
    );
    let resp: nession_agent::server::websocket::Message<serde_json::Value> =
        round_trip(&mut sink, &mut stream, &req).await.unwrap();
    assert_eq!(resp.msg_type, msg_types::OK);
    assert_eq!(resp.payload["status"], "success");

    handle.shutdown().await.ok();
}

#[tokio::test]
async fn integration_web_ui_sessions_list() {
    let (addr, handle, auth) = start_server(19088).await.unwrap();
    let (mut sink, mut stream) = connect(&auth, addr).await.unwrap();

    let req = new_message(msg_types::CLIENT_SESSIONS_LIST, serde_json::json!({}));
    let resp: nession_agent::server::websocket::Message<WebSessionsListResponse> =
        round_trip(&mut sink, &mut stream, &req).await.unwrap();
    assert_eq!(resp.msg_type, msg_types::OK);

    handle.shutdown().await.ok();
}

#[tokio::test]
async fn integration_web_ui_session_create() {
    let (addr, handle, auth) = start_server(19089).await.unwrap();
    let (mut sink, mut stream) = connect(&auth, addr).await.unwrap();

    let session = TestSession::new("web-create");
    let payload = WebSessionCreatePayload {
        agent_id: "local-agent".to_string(),
        name: session.name().to_string(),
        width: 80,
        height: 24,
        working_dir: None,
        terminal_cols: None,
        sandbox: None,
        initial_metadata: None,
        parent: None,
    };
    let req = new_message(msg_types::CLIENT_SESSION_CREATE, payload);
    let resp: nession_agent::server::websocket::Message<WebSessionCreateResponse> =
        round_trip(&mut sink, &mut stream, &req).await.unwrap();
    assert_eq!(resp.msg_type, msg_types::OK);
    assert!(resp.payload.success);
    // Extract the session name from the response for cleanup.
    let created_name = resp
        .payload
        .session_id
        .as_deref()
        .and_then(|sid| sid.split(':').nth(1))
        .unwrap_or("");
    assert!(!created_name.is_empty());

    // Clean up.
    let tmux = SessionManager::new();
    tmux.kill_session(created_name).await.ok();
    handle.shutdown().await.ok();
}

#[tokio::test]
async fn integration_web_ui_session_kill() {
    let (addr, handle, auth) = start_server(19090).await.unwrap();
    let (mut sink, mut stream) = connect(&auth, addr).await.unwrap();

    // Create a session first.
    let tmux = SessionManager::new();
    let session = TestSession::new("web-kill");
    let session_name = session.name().to_string();
    tmux.create_session(&session_name, 80, 24, "/tmp", &[])
        .await
        .unwrap();

    let payload = WebSessionKillPayload {
        session_id: format!("local-agent:{session_name}"),
    };
    let req = new_message(msg_types::CLIENT_SESSION_KILL, payload);
    let resp: nession_agent::server::websocket::Message<WebSessionKillResponse> =
        round_trip(&mut sink, &mut stream, &req).await.unwrap();
    assert_eq!(resp.msg_type, msg_types::OK);
    assert!(resp.payload.success);

    handle.shutdown().await.ok();
}

#[tokio::test]
async fn integration_web_ui_session_attach() {
    let (addr, handle, auth) = start_server(19091).await.unwrap();
    let (mut sink, mut stream) = connect(&auth, addr).await.unwrap();

    let payload = serde_json::json!({
        "session_id": "local-agent:webui_attach",
        "preferred_mode": "p2p"
    });
    let req = new_message(msg_types::CLIENT_SESSION_ATTACH, payload);
    let resp: nession_agent::server::websocket::Message<WebAttachInfo> =
        round_trip(&mut sink, &mut stream, &req).await.unwrap();
    assert_eq!(resp.msg_type, msg_types::OK);
    assert_eq!(resp.payload.mode, "p2p");
    assert_eq!(resp.payload.session_name, "webui_attach");

    handle.shutdown().await.ok();
}

// ---------------------------------------------------------------------------
// Detach when not attached, resize when not attached
// ---------------------------------------------------------------------------

#[tokio::test]
async fn integration_detach_not_attached() {
    let (addr, handle, auth) = start_server(19092).await.unwrap();
    let (mut sink, mut stream) = connect(&auth, addr).await.unwrap();

    let detach = ClientDetachPayload {
        session_name: "nonexistent".to_string(),
    };
    let req = new_message(msg_types::CLIENT_DETACH, detach);
    let resp: nession_agent::server::websocket::Message<serde_json::Value> =
        round_trip(&mut sink, &mut stream, &req).await.unwrap();
    assert_eq!(resp.msg_type, msg_types::ERROR);
    assert_eq!(resp.payload["code"], "not_attached");

    handle.shutdown().await.ok();
}

#[tokio::test]
async fn integration_terminal_input_not_attached() {
    let (addr, handle, auth) = start_server(19093).await.unwrap();
    let (mut sink, mut stream) = connect(&auth, addr).await.unwrap();

    use base64::Engine;
    let input = base64::engine::general_purpose::STANDARD.encode(b"test");
    let payload = nession_agent::server::websocket::TerminalInputPayload {
        session_name: "ghost".to_string(),
        data: input,
        control_generation: None,
        input_epoch: None,
        seq_start: None,
        seq_end: None,
    };
    let req = new_message(msg_types::TERMINAL_INPUT, payload);
    let resp: nession_agent::server::websocket::Message<serde_json::Value> =
        round_trip(&mut sink, &mut stream, &req).await.unwrap();
    assert_eq!(resp.msg_type, msg_types::ERROR);
    assert_eq!(resp.payload["code"], "not_attached");

    handle.shutdown().await.ok();
}

// ---------------------------------------------------------------------------
// The per-connection execution model (#961 stage A)
// ---------------------------------------------------------------------------
//
// **Characterization, not aspiration.** What is pinned here is what this tree
// does today, and the stage expected to change it is named with it.

/// The same server, with the directory its file sandbox is rooted in.
///
/// The root is the one thing a file-op test must be able to reach into, and
/// `AgentServer::new` canonicalizes it at construction — so the caller has to
/// keep the directory alive for as long as the server runs.
///
/// The verifier comes back with it, for the same reason [`start_server`]
/// returns one.
async fn start_server_with_file_root() -> anyhow::Result<(
    SocketAddr,
    nession_agent::server::ServerHandle,
    tempfile::TempDir,
    Arc<P2pAuth>,
)> {
    start_server_with_file_root_using(mutation_scheduler()).await
}

async fn start_server_with_file_root_using(
    mutations: Arc<KeyedLane<ResourceKey>>,
) -> anyhow::Result<(
    SocketAddr,
    nession_agent::server::ServerHandle,
    tempfile::TempDir,
    Arc<P2pAuth>,
)> {
    let root = tempfile::tempdir()?;
    let (resize, _resize_updates) = nession_agent::server::ResizeReporter::new();
    let auth = Arc::new(P2pAuth::new(TEST_AGENT_TOKEN));
    let server = AgentServer::new(
        "127.0.0.1:0",
        TEST_AGENT_ID,
        None,
        "/tmp".to_string(),
        root.path().to_string_lossy().as_ref(),
        AttachMode::Plain,
        AgentServerContext {
            resize,
            auth: Arc::clone(&auth),
            mutations,
            tmux: Arc::new(SessionManager::new()),
            session_metadata: Arc::new(SessionMetadataStore::with_root(
                Arc::new(SessionManager::new()),
                root.path().join("sessions"),
            )),
            terminal_cols: nession_common::config::DEFAULT_TERMINAL_COLS,
            handshake_policy: Default::default(),
            #[cfg(unix)]
            discovery: None,
        },
    )?;
    let (handle, addr) = server.start().await?;
    Ok((addr, handle, root, auth))
}

/// Create a FIFO. Not tmux, and not spawnable through anything else on this
/// platform without a crate: `mkfifo(1)` is the one tool that makes one.
fn make_fifo(path: &std::path::Path) -> anyhow::Result<()> {
    let status = std::process::Command::new("mkfifo").arg(path).status()?;
    anyhow::ensure!(status.success(), "mkfifo {path:?} failed");
    Ok(())
}

/// Release a read that is parked on a FIFO **that has never had a writer**.
///
/// The park is `open`: `fs::read` opens the FIFO for reading, and with no writer
/// anywhere that open blocks — before the read, before anything. The release is
/// the writer arriving and leaving: opening for writing unblocks the reader (the
/// two rendezvous in the kernel), and closing is its end-of-file.
///
/// This is the arrangement to reach for when a test has to release two parks
/// independently, and the reason is the rendezvous. Holding a writer open from
/// the start and closing it to release — what the single-park test above does —
/// has a window the test cannot close: if the writer is closed before the
/// reader's `open` has happened, that open blocks forever, and the failure
/// arrives as a hung test binary rather than as a failed assertion. I hit
/// exactly that writing the two-park test below. Here the writer's open *cannot
/// complete* until a reader is present, so there is no such window.
///
/// A thread, not an `await`: the writer's open blocks until the reader is there,
/// and that wait belongs to neither the test's task nor the runtime's blocking
/// pool. If the reader never comes the thread stays parked and the process exits
/// without it — whereas a blocking-pool task in the same state would hold the
/// runtime's own shutdown open and turn a failing test into a hanging one.
fn release_parked_fifo(path: std::path::PathBuf) {
    std::thread::spawn(move || {
        // `File::create` is the blocking open; the guard closes on return.
        let _ = std::fs::File::create(path);
    });
}

/// A FIFO a test parks a read on, and whose release the test **cannot** forget.
///
/// The release runs on drop, so it does not depend on reaching the end of the
/// test body. That is the entire point, and it is `#1022`:
///
/// A read parked at the end of a test parks a `spawn_blocking` task, and the
/// runtime's shutdown waits for it. So a panic anywhere between parking and
/// releasing — an assertion, or a bounded wait that expired because the machine
/// was loaded — does not produce a failing test. It produces a **hanging** one:
/// silent, indistinguishable from a slow machine, and it blocks pre-push, which
/// this repository does not let anyone bypass. Measured on 2026-09-24 under an
/// instrumented coverage build with the machine at load 9.5: **13 minutes of
/// sleeping at ~0% CPU**, with a live 13-minute test session alongside it.
///
/// Releasing explicitly is still what a test does when the *ordering* matters —
/// the two-park test below releases `second` and reads before it touches
/// `first`, and that ordering is the thing under test. The drop is the backstop
/// for the case where the test never gets there.
struct ParkedFifo {
    path: std::path::PathBuf,
    writer: Option<std::fs::File>,
    released: bool,
}

impl ParkedFifo {
    fn new(path: std::path::PathBuf) -> anyhow::Result<Self> {
        make_fifo(&path)?;
        Ok(Self {
            path,
            writer: None,
            released: false,
        })
    }

    /// A write-only nonblocking open succeeds only after the reader has
    /// reached the FIFO. Keep the writer so assertion failures can release
    /// that reader by closing it, with no helper thread to join.
    #[cfg(unix)]
    async fn connect_writer(&mut self, deadline: tokio::time::Instant) -> anyhow::Result<()> {
        use std::os::unix::fs::OpenOptionsExt;

        let writer = tokio::time::timeout_at(deadline, async {
            loop {
                match std::fs::OpenOptions::new()
                    .write(true)
                    .custom_flags(libc::O_NONBLOCK)
                    .open(&self.path)
                {
                    Err(error) if error.raw_os_error() == Some(libc::ENXIO) => {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                    result => return result,
                }
            }
        })
        .await??;
        self.writer = Some(writer);
        Ok(())
    }

    /// Let the parked read finish, now.
    fn release(&mut self) {
        // Idempotent, and it has to be: releasing twice would spawn a second
        // writer for a FIFO whose reader has already gone, and *that* open
        // blocks — trading a hang on the failure path for a hang on the success
        // path.
        if std::mem::replace(&mut self.released, true) {
            return;
        }
        if self.writer.take().is_none() {
            release_parked_fifo(self.path.clone());
        }
    }
}

impl Drop for ParkedFifo {
    fn drop(&mut self) {
        self.release();
    }
}

/// The next **answer** within `window` — a frame that is not one the agent
/// volunteers.
///
/// The ordering tests below ask which of two answers arrived first, and a
/// session's history arrives before the attach's own answer: the Plain arm
/// sends it, awaited, ahead of the reply, because that ordering is the
/// bootstrap contract (#321). It is a `terminal.output` notification and not an
/// answer to anything, so it is skipped here rather than counted as one.
///
/// Skipping is the whole of it — the frame is not asserted absent, because
/// whether a given session has history to send is the arm's business and not
/// this helper's.
async fn next_answer_within(
    stream: &mut WsStream,
    window: std::time::Duration,
) -> anyhow::Result<Option<serde_json::Value>> {
    let deadline = tokio::time::Instant::now() + window;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Ok(None);
        }
        let Some(frame) = next_frame_within(stream, remaining).await? else {
            return Ok(None);
        };
        // `.get`, not `frame["msg_type"]`: indexing panics on a frame that has
        // no such key, and a helper is not a `#[test]` function, so the
        // workspace's in-tests allowance does not reach here.
        //
        // **Notifications are skipped, and the list is a category.** This asks
        // for the next frame that *answers* something, and neither of these
        // does: `agent.terminal.output` is the session's output and
        // `agent.terminal.input.ack` (#1307) is its applied input cursor. Both
        // are pushed on the agent's own initiative, both carry an `id` they
        // generated themselves, and counting either as an answer is how a test
        // that means "the attach was replied to before the input was" reads a
        // keystroke's receipt as the attach's reply.
        let msg_type = frame.get("msg_type").and_then(|v| v.as_str());
        if msg_type != Some(msg_types::TERMINAL_OUTPUT)
            && msg_type != Some(msg_types::TERMINAL_INPUT_ACK)
        {
            return Ok(Some(frame));
        }
    }
}

/// The next text frame within `window`, or `None` if none arrived.
async fn next_frame_within(
    stream: &mut WsStream,
    window: std::time::Duration,
) -> anyhow::Result<Option<serde_json::Value>> {
    let deadline = tokio::time::Instant::now() + window;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Ok(None);
        }
        match tokio::time::timeout(remaining, stream.next()).await {
            Ok(Some(Ok(WsMessage::Text(text)))) => return Ok(Some(serde_json::from_str(&text)?)),
            Ok(Some(Ok(_))) => {}
            _ => return Ok(None),
        }
    }
}

/// A file request that is still running no longer holds the connection.
///
/// The slow request is a read of a FIFO, which is the one file operation whose
/// duration the test owns: `fs::read` opens it and then reads to end-of-file,
/// and end-of-file arrives only when the last writer closes. The writer here is
/// the *test*, opened `O_RDWR` before the request is even sent — opening a FIFO
/// for writing alone blocks until a reader appears, and `O_RDWR` does not — so
/// the read is parked until this test drops the handle, with no timing in the
/// arrangement at all.
///
/// This test used to pin the opposite, under the name
/// `a_blocked_file_read_holds_the_peer_connection`: the reader awaited
/// `handle_request(..)` inline, so the ping's frame was not even *read* while
/// the file operation was in flight, and the first assertion was that no frame
/// arrived at all before the release. `#961-D` moved `agent.file.read` onto the
/// query lane and the control path into the reader, so what is asserted now is
/// the two halves of that change:
///
/// * the ping is answered while the read is still parked — the reader is not
///   waiting for the query it admitted;
/// * the read's own reply is *not* sent early. It is parked on the FIFO, and
///   that is what makes the first assertion a statement about the read rather
///   than about the ping: an implementation that answered the ping by
///   *cancelling* or *failing* the read would pass the first half and fail
///   here.
///
/// Each reply still carries its own `id`, which is the protocol's answer to
/// "which reply is which" — this test no longer depends on their arrival order
/// for correlation, only for the one thing ordering still means here: the read
/// was still in flight when the pong was written.
#[cfg(unix)]
#[tokio::test]
async fn a_blocked_file_read_no_longer_holds_the_peer_connection() {
    use std::time::Duration;

    let (addr, handle, root, auth) = start_server_with_file_root().await.unwrap();
    let (mut sink, mut stream) = connect(&auth, addr).await.unwrap();

    let fifo = root.path().join("blocked.fifo");
    make_fifo(&fifo).unwrap();
    let writer = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&fifo)
        .expect("hold the fifo open for writing");

    // The slow request, then a control request behind it — written back to
    // back, with nothing waited on in between.
    let read = new_message(
        msg_types::FILE_READ,
        serde_json::json!({ "path": "blocked.fifo" }),
    );
    let ping = new_message(msg_types::CONTROL_PING, serde_json::json!({}));
    for request in [
        serde_json::to_value(&read).unwrap(),
        serde_json::to_value(&ping).unwrap(),
    ] {
        sink.send(WsMessage::Text(request.to_string()))
            .await
            .expect("send to the agent");
    }

    let answered_ping = next_frame_within(&mut stream, Duration::from_secs(10))
        .await
        .unwrap()
        .expect("the control path answered while a file request was still running");
    assert_eq!(answered_ping["id"], serde_json::json!(ping.id));
    assert_eq!(
        answered_ping["msg_type"],
        serde_json::json!(msg_types::CONTROL_PONG),
        "the frame behind the read was answered, and it is the pong"
    );

    // The read is still parked, so nothing else can have been written. This is
    // a negative assertion, and it is the one that would catch "concurrency"
    // bought by answering a request the agent has not finished: the FIFO has
    // no end-of-file until the writer below is dropped, and there is no other
    // frame this connection could be carrying (nothing is attached to it).
    let early = next_frame_within(&mut stream, Duration::from_millis(300))
        .await
        .unwrap();
    assert!(
        early.is_none(),
        "the parked read answered before its file did: {early:?}"
    );

    // Release the read: closing the last writer is its end-of-file.
    drop(writer);

    let answered_read = next_frame_within(&mut stream, Duration::from_secs(10))
        .await
        .unwrap()
        .expect("an answer to the file read");
    assert_eq!(answered_read["id"], serde_json::json!(read.id));
    assert_eq!(answered_read["msg_type"], serde_json::json!(msg_types::OK));

    handle.shutdown().await.ok();
}

/// #4431 SC-03: control, terminal streaming and ordinary requests make
/// progress **in one window** while ordinary request admission is saturated.
///
/// The ordinary Request lane is filled with parked FIFO reads. On the same
/// connection, a terminal attach and input (the reserved Stream domain) and a
/// control ping must still be answered, the terminal output must still be
/// delivered, and a further ordinary request must be refused explicitly. The
/// parked reads are released only after every assertion.
#[cfg(unix)]
#[tokio::test]
async fn a_saturated_request_lane_does_not_delay_control_or_terminal_input() {
    use nession_agent::server::execution::DEFAULT_QUERY_CONCURRENCY;
    use std::time::{Duration, Instant};

    let (addr, handle, root, auth) = start_server_with_file_root().await.unwrap();
    let tmux = SessionManager::new();
    let session = TestSession::new("mixed-load");
    let session_name = session.name().to_string();
    tmux.create_session(&session_name, 80, 24, "/tmp", &[])
        .await
        .unwrap();

    let (mut sink, mut stream) = connect(&auth, addr).await.unwrap();

    // Each parked read owns its EOF. On macOS closing the last writer of one
    // FIFO with multiple blocked readers can wake just one of them (#5195).
    let mut parks = Vec::new();
    let mut parked_reads = std::collections::HashSet::new();
    for index in 0..DEFAULT_QUERY_CONCURRENCY {
        let name = format!("mixed-{index}.fifo");
        parks.push(ParkedFifo::new(root.path().join(&name)).unwrap());
        let read = new_message(msg_types::FILE_READ, serde_json::json!({ "path": name }));
        parked_reads.insert(read.id.clone());
        sink.send(WsMessage::Text(serde_json::to_string(&read).unwrap()))
            .await
            .expect("send a parked read");
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    for park in &mut parks {
        park.connect_writer(deadline)
            .await
            .expect("each admitted read must reach its own FIFO");
    }

    // Refused requests deliberately have no blocking backend. If one is
    // incorrectly admitted, it completes and the overload assertion fails.
    std::fs::write(root.path().join("ordinary.txt"), "ordinary request").unwrap();
    let ordinary_read = || {
        new_message(
            msg_types::FILE_READ,
            serde_json::json!({ "path": "ordinary.txt" }),
        )
    };
    let mut excess = std::collections::HashSet::new();
    for _ in DEFAULT_QUERY_CONCURRENCY..24 {
        let read = ordinary_read();
        excess.insert(read.id.clone());
        sink.send(WsMessage::Text(serde_json::to_string(&read).unwrap()))
            .await
            .expect("send an excess read");
    }

    // In the same window: control, attach and terminal input.
    let attach = new_message(
        msg_types::CLIENT_ATTACH,
        serde_json::json!({ "session_name": session_name, "width": 80, "height": 24 }),
    );
    let input = new_message(msg_types::TERMINAL_INPUT, one_byte_input(&session_name));
    let ping = new_message(msg_types::CONTROL_PING, serde_json::json!({}));
    for request in [&attach, &input, &ping] {
        sink.send(WsMessage::Text(
            serde_json::to_value(request).unwrap().to_string(),
        ))
        .await
        .expect("send to the agent");
    }

    let mut answered = std::collections::HashSet::new();
    let mut output_seen = false;
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline
        && !(answered.contains(&attach.id)
            && answered.contains(&input.id)
            && answered.contains(&ping.id)
            && output_seen
            && excess.is_empty())
    {
        let Some(frame) = next_frame_within(&mut stream, Duration::from_secs(1))
            .await
            .unwrap()
        else {
            continue;
        };
        if let Some(id) = frame["id"].as_str() {
            assert!(
                !parked_reads.contains(id),
                "parked read answered before release: {frame:?}"
            );
            if excess.remove(id) {
                assert_eq!(
                    frame["payload"]["code"], "overloaded",
                    "excess request must be refused: {frame:?}"
                );
            }
            answered.insert(id.to_string());
        }
        if frame["msg_type"] == serde_json::json!(msg_types::TERMINAL_OUTPUT) {
            output_seen = true;
        }
    }
    assert!(
        excess.is_empty(),
        "{} excess reads did not reply",
        excess.len()
    );
    assert!(
        answered.contains(&attach.id),
        "the attach was not answered while ordinary requests were saturated"
    );
    assert!(
        answered.contains(&input.id),
        "terminal input was not answered while ordinary requests were saturated"
    );
    assert!(
        answered.contains(&ping.id),
        "control was not answered while ordinary requests were saturated"
    );
    assert!(
        output_seen,
        "terminal output was not delivered while ordinary requests were saturated"
    );

    // The ordinary lane is still spent: a further request is refused
    // explicitly rather than queued forever.
    let refused = ordinary_read();
    sink.send(WsMessage::Text(
        serde_json::to_value(&refused).unwrap().to_string(),
    ))
    .await
    .expect("send the refused read");
    let refusal = answer_for(&mut stream, &refused.id, Duration::from_secs(10))
        .await
        .expect("a saturated request was neither answered nor refused");
    assert_eq!(
        refusal["payload"]["code"],
        serde_json::json!("overloaded"),
        "the saturated ordinary lane did not refuse explicitly: {refusal:?}"
    );

    // Close the writers while the connection still owns the requests. Each
    // reply proves its blocking worker returned before shutdown can abort it.
    drop(parks);
    tokio::time::timeout(Duration::from_secs(10), async {
        while !parked_reads.is_empty() {
            let raw = next_answer_within(&mut stream, Duration::from_secs(10))
                .await
                .unwrap()
                .expect("every admitted FIFO read must reply after release");
            let id = raw["id"].as_str().expect("a reply carries its request ID");
            assert!(
                parked_reads.remove(id),
                "unexpected or duplicate reply: {raw:?}"
            );
            assert_eq!(raw["msg_type"], msg_types::OK, "FIFO read failed: {raw:?}");
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{} admitted FIFO reads never finished", parked_reads.len()));
    handle.shutdown().await.unwrap();
    tokio::time::timeout(Duration::from_secs(10), handle.wait_closed())
        .await
        .expect("listener, connections and terminal backends must settle");
}

// ---------------------------------------------------------------------------
// Mutation ordering across connections, and the coarse filesystem key
// (#961 review, findings 1 and 2)
// ---------------------------------------------------------------------------
//
// Three tests, and the arrangement they share is what makes them deterministic
// rather than lucky:
//
// * the park is always *inside the mutation's own key*, so what the second
//   mutation waits for is the ordering and not the backend;
// * the park is opened by a **handshake the test polls for** — an env variable
//   that has landed, a tree that has started to shrink — so "the first mutation
//   is running" is a fact before the second frame is written, and never two
//   sockets racing to be read first;
// * the second mutation's *own reply* is the witness. It cannot arrive while the
//   first holds the key, and the window it is given is several times shorter
//   than the park, so a correct implementation cannot answer it early and a
//   broken one cannot answer it late.

/// One `tmux set-environment` per variable, and the attach that carries them
/// parks inside its own session key for the length of that loop.
///
/// One `tmux` spawn per variable, measured at ~2.5 ms per spawn on the machine
/// this was written on, so 1 500 of them park the key for several seconds — more
/// than an order of magnitude past the window below. What the park needs is the
/// spawns; whether each one also lands is not what it measures, and the count is
/// unchanged either way. (When this was written every one of them failed — the
/// `-e` flag bug of #980, fixed since — which is why the original note here read
/// "the loop fails every call". The session exists, so they succeed now.)
///
/// The park is never waited out: the test that uses it ends the connection that
/// dispatched the work, which is what the queue behind it is released by.
const LONG_PARK_VARS: usize = 1_500;

/// How long a test watches for a reply that must not come.
///
/// Two orders of magnitude longer than the work of a mutation that was *not*
/// queued behind anything — the witness it serves is the absence of an answer
/// that a broken lane produces in well under a millisecond — and an order of
/// magnitude shorter than any park these tests arrange.
const WINDOW: std::time::Duration = std::time::Duration::from_millis(100);

/// An `agent.attach` whose env snapshots park its own key.
fn attach_with_long_park(session_name: &str) -> serde_json::Value {
    let vars: Vec<serde_json::Value> = (0..LONG_PARK_VARS)
        .map(|i| serde_json::json!([format!("NESSION_PARK_{i}"), "1"]))
        .collect();
    serde_json::json!({
        "session_name": session_name,
        "width": 80,
        "height": 24,
        "env_snapshots": [{
            "name": "park",
            "source": "agent",
            "vars": vars,
            "warnings": [],
        }],
    })
}

// What sequences the two peers, and why it is the reader rather than tmux.
//
// The reader itself: it reads frames in order and *awaits* each admission, so a
// query written behind the attach on the first peer's own connection cannot be
// answered until the attach has reached the lane. That reply is the handshake,
// and it is causal — no clock is consulted, and neither socket is racing the
// other.
//
// A handshake read back out of tmux (`show-environment`) was impossible when
// this was written, and that is why it is the reader: `EnvManager::
// set_environment` spawned `set-environment -t <session> -e KEY=VALUE`, and
// `-e` is not a flag that subcommand takes, so no variable it set ever landed.
// That bug is #980 and it is fixed — `set_environment` now passes `name` and
// `value` as separate argv values, and `tests/integration/tmux.rs` reads a
// written variable back out of tmux to prove it. The reader-based handshake is
// kept as it is: it is causal, it does not depend on which of the two mechanisms
// happens to work, and re-sequencing a passing ordering test is not #980's.

/// Fail if the frame with `id` is answered within `window`.
async fn no_answer_within(
    stream: &mut WsStream,
    id: &str,
    window: std::time::Duration,
) -> anyhow::Result<()> {
    let deadline = tokio::time::Instant::now() + window;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Ok(());
        }
        match tokio::time::timeout(remaining, stream.next()).await {
            Ok(Some(Ok(WsMessage::Text(text)))) => {
                let parsed: serde_json::Value = serde_json::from_str(&text)?;
                anyhow::ensure!(
                    parsed.get("id").and_then(serde_json::Value::as_str) != Some(id),
                    "a mutation was answered while an earlier mutation of the same \
                     resource was still running: {parsed}"
                );
            }
            Ok(Some(Ok(_))) => {}
            Ok(Some(Err(e))) => return Err(e.into()),
            Ok(None) => anyhow::bail!("connection closed while checking that {id} went unanswered"),
            Err(_) => return Ok(()),
        }
    }
}

/// The first answer to any of `ids`, whichever arrives — for a connection where
/// the *order* of two replies is the thing under test, and where asserting it
/// needs no clock: a lane that ordered the two would produce them in this order
/// and no lane that did not could.
async fn first_answer(
    stream: &mut WsStream,
    ids: &[&str],
    window: std::time::Duration,
) -> anyhow::Result<serde_json::Value> {
    let deadline = tokio::time::Instant::now() + window;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        anyhow::ensure!(
            !remaining.is_zero(),
            "none of {ids:?} was answered within {window:?}"
        );
        match tokio::time::timeout(remaining, stream.next()).await {
            Ok(Some(Ok(WsMessage::Text(text)))) => {
                let parsed: serde_json::Value = serde_json::from_str(&text)?;
                let id = parsed.get("id").and_then(serde_json::Value::as_str);
                if id.is_some_and(|id| ids.contains(&id)) {
                    return Ok(parsed);
                }
            }
            Ok(Some(Ok(_))) => {}
            Ok(Some(Err(e))) => return Err(e.into()),
            Ok(None) => anyhow::bail!("connection closed while waiting for one of {ids:?}"),
            Err(_) => anyhow::bail!("none of {ids:?} was answered within {window:?}"),
        }
    }
}

/// The answer to `id`, or a failure naming what arrived instead.
async fn answer_for(
    stream: &mut WsStream,
    id: &str,
    window: std::time::Duration,
) -> anyhow::Result<serde_json::Value> {
    let deadline = tokio::time::Instant::now() + window;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        anyhow::ensure!(!remaining.is_zero(), "no answer to {id} within {window:?}");
        match tokio::time::timeout(remaining, stream.next()).await {
            Ok(Some(Ok(WsMessage::Text(text)))) => {
                let parsed: serde_json::Value = serde_json::from_str(&text)?;
                if parsed.get("id").and_then(serde_json::Value::as_str) == Some(id) {
                    return Ok(parsed);
                }
            }
            Ok(Some(Ok(_))) => {}
            Ok(Some(Err(e))) => return Err(e.into()),
            Ok(None) => anyhow::bail!("connection closed while waiting for {id}"),
            Err(_) => anyhow::bail!("no answer to {id} within {window:?}"),
        }
    }
}

/// [`a_file_mutation_is_ordered_against_every_other_file_mutation`] asserts the
/// *order* of two replies on one stream rather than the absence of one within a
/// window, so its park only has to outlast a rename's own work — microseconds.
/// A smaller tree keeps that test cheap.
const SHORT_PARK_ENTRIES: usize = 4_000;

/// Build the tree a recursive delete parks on, and return its path.
///
/// Empty files, one `write` each. Hard links to one file were tried first and
/// measured *slower* to create (172 µs each against 70 µs on APFS), which is the
/// wrong way for a tree that exists to be built and then removed.
fn make_big_tree(
    root: &std::path::Path,
    name: &str,
    entries: usize,
) -> anyhow::Result<std::path::PathBuf> {
    let dir = root.join(name);
    std::fs::create_dir_all(&dir)?;
    for i in 0..entries {
        std::fs::write(dir.join(format!("entry-{i}")), b"x")?;
    }
    Ok(dir)
}

/// Two peers mutating one session are ordered against each other.
///
/// `#961`'s review, finding 1, on the socket it names second: two peer-to-peer
/// connections mutate one tmux session through two `ExecutionLanes` that used to
/// be two independent maps of queues and workers. What that ordered was `same
/// session + same connection`; what a browser attached to a session another
/// browser is also attached to needs is `same session`.
///
/// The first peer's `attach` is parked inside the session's own key by its env
/// snapshots ([`LONG_PARK_VARS`]), and the second peer's `terminal.input` — for
/// the same session name, on its own connection — must not be answered until
/// that attach is. The handshake is the first environment variable landing, so
/// the ordering is established before the second frame is even written.
#[tokio::test]
async fn two_peers_mutating_one_session_are_ordered() {
    use std::time::Duration;

    let (addr, handle, auth) = start_server(0).await.unwrap();
    let tmux = SessionManager::new();
    let session = TestSession::new("peers");
    let name = session.name().to_string();
    tmux.create_session(&name, 80, 24, "/tmp", &[])
        .await
        .unwrap();

    // Both peers act on the same session, on their own connections; the static
    // Agent token is node-wide, so no per-session binding is needed.
    let (mut sink_a, mut stream_a) = connect(&auth, addr).await.unwrap();
    let (mut sink_b, mut stream_b) = connect(&auth, addr).await.unwrap();

    let attach = new_message(msg_types::CLIENT_ATTACH, attach_with_long_park(&name));
    let probe = new_message(msg_types::SESSION_LIST, serde_json::json!({}));
    let input = new_message(msg_types::TERMINAL_INPUT, one_byte_input(&name));

    // The first peer's attach, and a query behind it on the same connection. The
    // reader dispatches in order and awaits the admission, so the query's reply
    // is proof that the attach is in the lane — see the note above for why the
    // handshake cannot come from tmux.
    for request in [
        serde_json::to_value(&attach).unwrap(),
        serde_json::to_value(&probe).unwrap(),
    ] {
        sink_a
            .send(WsMessage::Text(request.to_string()))
            .await
            .expect("send to the first peer");
    }
    let answered_probe = answer_for(&mut stream_a, &probe.id, Duration::from_secs(30))
        .await
        .expect("the first peer's query was never answered");
    assert_eq!(answered_probe["msg_type"], serde_json::json!(msg_types::OK));

    // The second peer, for the same session's key, on its own connection.
    sink_b
        .send(WsMessage::Text(
            serde_json::to_value(&input).unwrap().to_string(),
        ))
        .await
        .expect("send the terminal input");

    // It cannot be answered while the first peer's attach holds the key, and the
    // attach's park is seconds long against this window. A lane per connection
    // answers it in well under a millisecond — the arm is a map lookup — which
    // is what this asserts the absence of.
    no_answer_within(&mut stream_b, &input.id, WINDOW)
        .await
        .unwrap();

    // Then the first peer's connection ends, which ends the work it dispatched,
    // and the queue behind it moves: the second peer's input is admitted and
    // answered. The attach's own reply is deliberately never read — it is the
    // end of a park of several seconds, and this test does not wait for it.
    drop(sink_a);
    drop(stream_a);
    let answered_input = answer_for(&mut stream_b, &input.id, Duration::from_secs(30))
        .await
        .expect("the input was never answered once the attach it queued behind ended");
    assert_eq!(
        answered_input["payload"]["code"],
        serde_json::json!("not_attached"),
        "the input was answered with something other than the second peer's own \
         attachment state: {:?}",
        answered_input["payload"]
    );

    handle.shutdown().await.ok();
}

/// A rename cannot be overtaken by a file mutation read before it.
///
/// `#961`'s review, finding 2: `agent.file.rename` was keyed by `from` and
/// everything else by `path`, so `rename A -> B` and a mutation of `B` were two
/// keys — and even on one connection, where the reader dispatches in order, they
/// ran concurrently. What the key names now is the *filesystem*, one resource for
/// this agent, which is what makes a rename ordered against a write of its
/// destination and a recursive delete ordered against a write of a descendant.
///
/// The park is the delete of a large tree: a file mutation has no gate to hold
/// (the query tests' FIFO trick does not work here — `write_file` writes a temp
/// file and renames it, so a FIFO is replaced rather than blocked on), and a
/// recursive delete's duration is the test's to choose.
///
/// The order asserted is `delete` then `rename` then `write b.txt`, and the last
/// step is what makes the rename's own effect checkable: the write is dispatched
/// last, so a rename that had overtaken it would leave `b.txt` holding the
/// renamed content.
///
/// The witness for the first step needs no clock, and that is why this test is
/// the one that states the ordering rather than the window: both replies arrive
/// on *one* stream, and a rename that was ordered behind the delete it was read
/// behind cannot be answered first. A lane that keyed them by path answers the
/// rename in microseconds and hands this test the rename's answer, whatever the
/// delete takes.
#[tokio::test]
async fn a_file_mutation_is_ordered_against_every_other_file_mutation() {
    use std::time::Duration;

    let (addr, handle, root, auth) = start_server_with_file_root().await.unwrap();
    let (mut sink, mut stream) = connect(&auth, addr).await.unwrap();

    make_big_tree(root.path(), "big", SHORT_PARK_ENTRIES).unwrap();
    std::fs::write(root.path().join("a.txt"), b"renamed").unwrap();

    let delete = new_message(
        msg_types::FILE_DELETE,
        serde_json::json!({ "path": "big", "recursive": true }),
    );
    let rename = new_message(
        msg_types::FILE_RENAME,
        serde_json::json!({ "from": "a.txt", "to": "b.txt" }),
    );
    for request in [
        serde_json::to_value(&delete).unwrap(),
        serde_json::to_value(&rename).unwrap(),
    ] {
        sink.send(WsMessage::Text(request.to_string()))
            .await
            .expect("send to the agent");
    }

    let first = first_answer(
        &mut stream,
        &[&delete.id, &rename.id],
        Duration::from_secs(60),
    )
    .await
    .expect("neither file mutation was answered");
    assert_eq!(
        first["id"],
        serde_json::json!(delete.id),
        "the rename was answered while the delete it was read behind was still running: \
         the two are one resource, so this is a key that is not the filesystem's"
    );
    let answered_delete = first;
    assert_eq!(
        answered_delete["msg_type"],
        serde_json::json!(msg_types::OK),
        "the delete failed: {:?}",
        answered_delete["payload"]
    );
    let answered_rename = answer_for(&mut stream, &rename.id, Duration::from_secs(30))
        .await
        .expect("the rename was never answered");
    assert_eq!(
        answered_rename["msg_type"],
        serde_json::json!(msg_types::OK),
        "the rename failed: {:?}",
        answered_rename["payload"]
    );
    assert_eq!(
        std::fs::read_to_string(root.path().join("b.txt")).unwrap(),
        "renamed"
    );
    assert!(
        !root.path().join("a.txt").exists(),
        "the rename left its source behind"
    );

    // And the other direction: the write was dispatched last, so its content is
    // what `b.txt` ends up holding.
    let write = new_message(
        msg_types::FILE_WRITE,
        serde_json::json!({ "path": "b.txt", "content": write_content("written") }),
    );
    sink.send(WsMessage::Text(
        serde_json::to_value(&write).unwrap().to_string(),
    ))
    .await
    .expect("send the write");
    let answered_write = answer_for(&mut stream, &write.id, Duration::from_secs(30))
        .await
        .expect("the write was never answered");
    assert_eq!(answered_write["msg_type"], serde_json::json!(msg_types::OK));
    assert_eq!(
        std::fs::read_to_string(root.path().join("b.txt")).unwrap(),
        "written",
        "a write dispatched after the rename was applied before it"
    );

    handle.shutdown().await.ok();
}

/// Base64 content for a `file.write`.
fn write_content(text: &str) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(text.as_bytes())
}

/// A recursive delete and a descendant write from separate peers share one lane.
#[tokio::test]
async fn two_peers_mutating_one_file_are_ordered() {
    let mutations = mutation_scheduler();
    let (addr, handle, root, auth) = start_server_with_file_root_using(Arc::clone(&mutations))
        .await
        .unwrap();
    let (mut sink_a, mut stream_a) = connect(&auth, addr).await.unwrap();
    let (mut sink_b, mut stream_b) = connect(&auth, addr).await.unwrap();
    make_big_tree(root.path(), "big", 1).unwrap();

    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel();
    mutations
        .enqueue(
            ResourceKey::Filesystem,
            Box::pin(async move {
                let _ = started_tx.send(());
                let _ = release_rx.await;
            }),
        )
        .await;
    tokio::time::timeout(Duration::from_secs(10), started_rx)
        .await
        .expect("filesystem lane started")
        .expect("filesystem blocker acquired the lane");

    let delete = new_message(
        msg_types::FILE_DELETE,
        serde_json::json!({ "path": "big", "recursive": true }),
    );
    let write = new_message(
        msg_types::FILE_WRITE,
        serde_json::json!({ "path": "big/inside.txt", "content": write_content("written") }),
    );

    // Each connection admits frames in order. Its query can answer while the
    // shared lane is held, so the snapshot measures an admitted mutation.
    for (sink, stream, request, queued) in [
        (&mut sink_a, &mut stream_a, &delete, 1),
        (&mut sink_b, &mut stream_b, &write, 2),
    ] {
        sink.send(WsMessage::Text(serde_json::to_string(request).unwrap()))
            .await
            .expect("send mutation");
        let probe = new_message(msg_types::FILE_LIST, serde_json::json!({ "path": "big" }));
        let reply = tokio::time::timeout(
            Duration::from_secs(10),
            round_trip::<_, serde_json::Value>(sink, stream, &probe),
        )
        .await
        .expect("the peer's query was answered")
        .expect("the peer's query succeeded");
        assert_eq!(reply.msg_type, msg_types::OK);
        let pending = mutations.snapshot().await;
        assert_eq!((pending.keys, pending.queued), (1, queued), "{pending:?}");
    }
    release_tx.send(()).expect("release filesystem blocker");

    let answered_delete = answer_for(&mut stream_a, &delete.id, Duration::from_secs(60))
        .await
        .expect("the delete was never answered");
    assert_eq!(
        answered_delete["msg_type"],
        serde_json::json!(msg_types::OK)
    );
    let answered_write = answer_for(&mut stream_b, &write.id, Duration::from_secs(60))
        .await
        .expect("the write was never answered");
    assert_eq!(
        answered_write["msg_type"],
        serde_json::json!(msg_types::OK),
        "the write failed: {:?}",
        answered_write["payload"]
    );

    // Applied in that order: the write recreated the directory the delete had
    // removed, so the file is there and it is the second mutation's content.
    assert_eq!(
        std::fs::read_to_string(root.path().join("big/inside.txt")).unwrap(),
        "written"
    );

    handle.shutdown().await.ok();
}

/// A peer naming more distinct sessions than its admission bound gets a worker
/// for a bounded number of them.
///
/// `#961`'s review, finding 3, on the socket it names first: `ExecutionLanes`
/// was built with the no-budget constructor, so a peer naming a thousand sessions
/// had a thousand keys, a thousand queues and a thousand workers — each one
/// inside its own depth. The bound tests repeat work for one key; this is the
/// flood.
///
/// The witness is causal, and `#3837` is why it had to become one. This test
/// used to count sessions in tmux at the end of a window extrapolated from the
/// creates' park, and read that count as the number admitted at once. A slot
/// that finished inside the window recycled, and the next create's session was
/// counted as one more concurrent worker; the number of sessions ever created
/// is not the number in flight.
///
/// What is asserted instead is the **explicit refusal contract** (`#4433`).
/// One frame more than the bound is written, followed by a cheap query. Every
/// admitted create parks on `PARK_VARS` post-create `set-environment` spawns,
/// so none of them answers quickly, while the query is one `list-sessions`.
///
/// - Exactly `bound` creates are admitted and eventually answer `ok`, each
///   having made a real session.
/// - The one create past the bound is answered `overloaded` (`payload.code`)
///   and makes no session.
/// - The query behind the flood **is read and answered**: the reader does not
///   park on the full lane, which is the property this test now proves.
///
/// The exact number of concurrent workers is the lane's own unit test
/// (`a_flood_of_distinct_resources_is_bounded_per_connection`); this one is
/// about the connection wiring the bound and its explicit refusal to this wire.
#[tokio::test]
async fn a_peer_naming_many_sessions_gets_workers_for_a_bounded_number_of_them() {
    use std::time::Duration;

    /// Every create's park: this many post-create `set-environment` spawns,
    /// far outlasting the one-command query behind the flood, and small next to
    /// the manager's 10 s create timeout — the test now waits for the first
    /// create to finish, and that wait must stay inside that timeout under
    /// coverage.
    const PARK_VARS: usize = 8;

    let (addr, handle, auth) = start_server(0).await.unwrap();
    let (mut sink, mut stream) = connect(&auth, addr).await.unwrap();
    let tmux = SessionManager::new();
    let prefix = unique_session_name("flood");
    let bound = nession_agent::server::execution::DEFAULT_MUTATIONS_IN_FLIGHT;
    let flood = bound + 1;

    let vars: Vec<serde_json::Value> = (0..PARK_VARS)
        .map(|i| serde_json::json!([format!("NS_FLOOD_{i}"), "1"]))
        .collect();

    let mut create_ids: Vec<String> = Vec::with_capacity(flood);
    for n in 0..flood {
        let create = new_message(
            msg_types::SESSION_CREATE,
            serde_json::json!({
                "name": format!("{prefix}-{n}"),
                "width": 80,
                "height": 24,
                "env_snapshots": [{
                    "name": "park",
                    "source": "agent",
                    "vars": vars,
                    "warnings": [],
                }],
            }),
        );
        create_ids.push(create.id.clone());
        sink.feed(WsMessage::Text(
            serde_json::to_value(&create).unwrap().to_string(),
        ))
        .await
        .expect("feed the create");
    }

    // Behind the flood: with non-blocking admission the reader reaches this
    // frame immediately, even while every admitted create is parked.
    let query = new_message(msg_types::SESSION_LIST, serde_json::json!({}));
    sink.feed(WsMessage::Text(
        serde_json::to_value(&query).unwrap().to_string(),
    ))
    .await
    .expect("feed the query");
    sink.flush().await.expect("flush the flood burst");

    let mut pending: Vec<&str> = create_ids.iter().map(String::as_str).collect();
    pending.push(&query.id);

    let mut admitted = 0usize;
    let mut refused = 0usize;
    let mut query_answered = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    while !pending.is_empty() {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "the flood was not fully answered; still waiting for {pending:?}"
        );
        let answer = first_answer(&mut stream, &pending, remaining)
            .await
            .expect("the flood was not fully answered");
        let id = answer["id"]
            .as_str()
            .expect("an answer carries its request's id")
            .to_string();
        pending.retain(|pending_id| *pending_id != id);

        if id == query.id {
            query_answered = true;
        } else if answer["payload"]["code"] == "overloaded" {
            refused += 1;
        } else {
            assert_eq!(
                answer["msg_type"],
                serde_json::json!(msg_types::OK),
                "a create was answered with an unexpected failure: {:?}",
                answer["payload"]
            );
            admitted += 1;
            // An admitted create is real work: the session it names exists.
            let name = answer["payload"]["name"]
                .as_str()
                .expect("a create response carries the session's name")
                .to_string();
            let sessions = tmux
                .list_sessions()
                .await
                .expect("list the flood's sessions");
            assert!(
                sessions.iter().any(|session| session.name == name),
                "the create answered for {name}, but tmux has no such session"
            );
        }
    }

    assert!(
        query_answered,
        "the query written behind {flood} creates was never answered: the reader \
         parked on the full lane instead of refusing the excess frame explicitly"
    );
    assert_eq!(
        admitted, bound,
        "{admitted} of {flood} creates were admitted against a bound of {bound}"
    );
    assert_eq!(
        refused,
        flood - bound,
        "{refused} of {flood} creates were refused `overloaded` against a bound of {bound}"
    );

    let sessions = tmux
        .list_sessions()
        .await
        .expect("list the flood's sessions");
    let created = sessions
        .iter()
        .filter(|session| session.name.starts_with(&prefix))
        .count();
    assert_eq!(
        created, bound,
        "a refused create still made a session: {created} sessions exist for a \
         bound of {bound}"
    );

    handle.shutdown().await.ok();
    // The rest of the flood is still parked when the connection ends, so its
    // sessions outlive the assertion; leaving them behind on a shared test
    // socket exhausts ptys for every later run on this machine.
    if let Ok(sessions) = tmux.list_sessions().await {
        for session in sessions {
            if session.name.starts_with(&prefix) {
                tmux.kill_session(&session.name).await.ok();
            }
        }
    }
}

/// Two parked queries overlap: the second finishes while the first is still
/// running.
///
/// The witness is causal rather than temporal. Query B's reply can only be
/// written after B's FIFO is released, and A's is released after that — so an
/// implementation that ran B behind A (the reader awaiting each handler, or one
/// worker for the whole lane) could not produce B's reply at all, and this test
/// fails on the first assertion rather than on a stopwatch. Both FIFOs are
/// parked the race-free way: neither has a writer until the test releases it
/// (see [`release_parked_fifo`]).
#[cfg(unix)]
#[tokio::test]
async fn independent_queries_overlap_execution() {
    use std::time::Duration;

    let (addr, handle, root, auth) = start_server_with_file_root().await.unwrap();
    let (mut sink, mut stream) = connect(&auth, addr).await.unwrap();

    // Guards, not bare paths: the release below has to happen even when an
    // assertion or an expired window takes the test off its happy path — see
    // [`ParkedFifo`] for what skipping it costs.
    let mut first_park = ParkedFifo::new(root.path().join("first.fifo")).unwrap();
    let mut second_park = ParkedFifo::new(root.path().join("second.fifo")).unwrap();

    let first = new_message(
        msg_types::FILE_READ,
        serde_json::json!({ "path": "first.fifo" }),
    );
    let second = new_message(
        msg_types::FILE_READ,
        serde_json::json!({ "path": "second.fifo" }),
    );
    for request in [
        serde_json::to_value(&first).unwrap(),
        serde_json::to_value(&second).unwrap(),
    ] {
        sink.send(WsMessage::Text(request.to_string()))
            .await
            .expect("send to the agent");
    }

    // Release only the second, and read: the reply that arrives now can only
    // be its, because the first read is parked on a FIFO with no writer.
    //
    // The first is released *before* the assertions below, and that ordering
    // keeps this test's failure mode a failure — but the ordering alone was not
    // enough: `next_frame_within` can itself expire, and the `unwrap` after it
    // then skipped the release entirely. The guards make that unreachable
    // (#1022); releasing here is about the *order* the two parks finish in.
    second_park.release();
    let answered = next_frame_within(&mut stream, Duration::from_secs(10))
        .await
        .unwrap();
    first_park.release();

    let answered = answered.expect("the second query never ran while the first was parked");
    assert_eq!(
        answered["id"],
        serde_json::json!(second.id),
        "the frame that arrived is not the second query's answer"
    );

    let answered_first = next_frame_within(&mut stream, Duration::from_secs(30))
        .await
        .unwrap()
        .expect("an answer to the first file read");
    assert_eq!(answered_first["id"], serde_json::json!(first.id));

    handle.shutdown().await.ok();
}

/// How many environment variables the ordering tests' attach applies before it
/// registers the session.
///
/// Each one is a `tmux set-environment` subprocess, and the loop that runs them
/// is inside the attach *arm* — so this is a park inside the attach's own
/// resource key, not a pause in front of it. The frame these tests read behind
/// that attach is answered in microseconds (a map lookup), so the window is
/// three orders of magnitude wide rather than a scheduling accident.
///
/// It is a park and not an assertion: what the tests assert is which reply
/// carries which `id`, and a reply's `id` does not depend on how long its
/// predecessor took. This only decides how wide the window is that the ordering
/// is observed across.
const ORDERING_PARK_VARS: usize = 20;

/// An `agent.attach` payload whose arm will be slow, for the ordering tests.
///
/// Built as JSON rather than as `ClientAttachPayload` because the env snapshots
/// are the point and `EnvSnapshot` carries a `source` discriminant that this
/// test has no opinion about; the wire is the contract, and it is what the
/// agent parses.
fn attach_parked(session_name: &str) -> serde_json::Value {
    let vars: Vec<serde_json::Value> = (0..ORDERING_PARK_VARS)
        .map(|i| serde_json::json!([format!("NESSION_PARK_{i}"), "1"]))
        .collect();
    serde_json::json!({
        "session_name": session_name,
        "width": 80,
        "height": 24,
        "env_snapshots": [{
            "name": "park",
            "source": "agent",
            "vars": vars,
            "warnings": [],
        }],
    })
}

/// A `terminal.input` payload carrying one byte.
fn one_byte_input(session_name: &str) -> serde_json::Value {
    use base64::Engine;
    serde_json::json!({
        "session_name": session_name,
        "data": base64::engine::general_purpose::STANDARD.encode(b"x"),
    })
}

/// Frames for one session are applied in the order they were read, even when
/// the earlier one is slow.
///
/// The witness is the second frame's *answer*: `terminal.input` on a session
/// whose attach has not finished can only be `not_attached`, so an `ok` is
/// possible only if the attach was applied first. The attach is held inside its
/// own arm for the length of [`ORDERING_PARK_VARS`] subprocess spawns, which is
/// what makes the losing side of an unordered dispatch lose every time rather
/// than most of the time.
#[cfg(unix)]
#[tokio::test]
async fn a_sessions_frames_are_applied_in_order() {
    use std::time::Duration;

    let (addr, handle, auth) = start_server(0).await.unwrap();
    let tmux = SessionManager::new();
    let session = TestSession::new("ordered");
    let session_name = session.name().to_string();
    tmux.create_session(&session_name, 80, 24, "/tmp", &[])
        .await
        .unwrap();

    let (mut sink, mut stream) = connect(&auth, addr).await.unwrap();
    let attach = new_message(msg_types::CLIENT_ATTACH, attach_parked(&session_name));
    let input = new_message(msg_types::TERMINAL_INPUT, one_byte_input(&session_name));
    for request in [
        serde_json::to_value(&attach).unwrap(),
        serde_json::to_value(&input).unwrap(),
    ] {
        sink.send(WsMessage::Text(request.to_string()))
            .await
            .expect("send to the agent");
    }

    let answered_attach = next_answer_within(&mut stream, Duration::from_secs(30))
        .await
        .unwrap()
        .expect("an answer to the attach");
    assert_eq!(
        answered_attach["id"],
        serde_json::json!(attach.id),
        "the input was answered before the attach it was read behind"
    );

    let answered_input = next_answer_within(&mut stream, Duration::from_secs(30))
        .await
        .unwrap()
        .expect("an answer to the terminal input");
    assert_eq!(answered_input["id"], serde_json::json!(input.id));
    assert_eq!(
        answered_input["msg_type"],
        serde_json::json!(msg_types::OK),
        "the input was applied before the attach that creates the attachment: \
         {:?}",
        answered_input["payload"]
    );

    handle.shutdown().await.ok();
}

/// A slow mutation of one session does not delay another session's frames.
///
/// Session A's attach is parked inside its own arm; session B's input is
/// answered immediately — `not_attached`, since B has nothing attached. The
/// assertion is the *order* of the two replies, which is the whole of "per
/// resource key": B's work is not queued behind A's, because A's key is not
/// B's. A lane with one queue for every session answers A first, every time.
#[cfg(unix)]
#[tokio::test]
async fn a_slow_sessions_mutation_does_not_delay_another_sessions_frame() {
    use std::time::Duration;

    let (addr, handle, auth) = start_server(0).await.unwrap();
    let tmux = SessionManager::new();
    let slow = TestSession::new("keyslow");
    let slow_name = slow.name().to_string();
    tmux.create_session(&slow_name, 80, 24, "/tmp", &[])
        .await
        .unwrap();

    // One connection naming **two** sessions. Under the static Agent token
    // (#3440) there is no per-session scope gate to stop it: one authenticated
    // connection holds the whole trusted surface, which is what lets this test
    // assert the per-key lanes rather than what it can reach.
    let (mut sink, mut stream) = connect(&auth, addr).await.unwrap();
    let attach = new_message(msg_types::CLIENT_ATTACH, attach_parked(&slow_name));
    // A session that is attached to nothing: its `not_attached` is built from
    // the map alone, so it answers as soon as the reader hands it over.
    let other_input = new_message(
        msg_types::TERMINAL_INPUT,
        one_byte_input("nession-test-keyslow-other"),
    );
    for request in [
        serde_json::to_value(&attach).unwrap(),
        serde_json::to_value(&other_input).unwrap(),
    ] {
        sink.send(WsMessage::Text(request.to_string()))
            .await
            .expect("send to the agent");
    }

    let first = next_answer_within(&mut stream, Duration::from_secs(30))
        .await
        .unwrap()
        .expect("an answer to the second session's input");
    assert_eq!(
        first["id"],
        serde_json::json!(other_input.id),
        "the other session's frame waited on this session's attach"
    );
    assert_eq!(first["payload"]["code"], serde_json::json!("not_attached"));

    let second = next_answer_within(&mut stream, Duration::from_secs(30))
        .await
        .unwrap()
        .expect("an answer to the attach");
    assert_eq!(second["id"], serde_json::json!(attach.id));

    handle.shutdown().await.ok();
}

// ── Sequenced input delivery (#1307) ────────────────────────────────────────
//
// The four tests below are the deterministic half of the requirement's P2P
// fault injection. They drive the real socket against a real tmux session, and
// they keep every assertion off the output stream: what a shell *prints* is
// timing, and what a shell *did* is a file. So each test writes to a witness
// file and reads it from this process, which makes "the bytes reached the PTY
// once" a fact this process can check rather than a fact it has to wait for.

/// One dialed, attached session, and the witnesses a test reads it by.
struct SequencedSession {
    sink: WsSink,
    stream: WsStream,
    session_name: String,
    epoch: u64,
    /// The lease generation this attach was told, which is the one a client
    /// that later goes stale is still holding.
    control_generation: u64,
    /// Kept so a second client can be dialled onto the same session, which is
    /// the only way to make one an observer: the lease goes to whoever attaches
    /// first, so a peer needs a peer.
    addr: SocketAddr,
    auth: Arc<P2pAuth>,
    /// The file the session's shell appends to, and the only thing these tests
    /// assert on that the PTY produced.
    witness: std::path::PathBuf,
    handle: nession_agent::server::ServerHandle,
    /// Held for the test's lifetime, and that is load-bearing rather than
    /// tidiness: `TestSession`'s `Drop` kills the tmux session, so one dropped
    /// when this helper returns leaves the PTY master with no slave and every
    /// later `write_input` fails with `EIO` — a failure that names the errno
    /// and nothing about the cause.
    _session: TestSession,
    /// The witness lives here, so it is removed when the test ends.
    _dir: tempfile::TempDir,
}

impl SequencedSession {
    /// Attach to a fresh local session and state its starting cursor.
    async fn start(prefix: &str) -> anyhow::Result<Self> {
        let (addr, handle, auth) = start_server(0).await?;
        let tmux = SessionManager::new();
        let session = TestSession::new(prefix);
        let session_name = session.name().to_string();
        tmux.create_session(&session_name, 80, 24, "/tmp", &[])
            .await?;
        let client_id = format!("{session_name}-controller");
        let (mut sink, mut stream) = connect_as(&auth, addr, Some(&client_id)).await?;
        let reply: nession_agent::server::websocket::Message<ClientAttachResponse> =
            round_trip(&mut sink, &mut stream, &attach_to(&session_name)).await?;
        let epoch = reply.payload.input_epoch.ok_or_else(|| {
            anyhow::anyhow!("a fresh attach must state the input epoch it is starting from")
        })?;
        assert_eq!(
            reply.payload.input_applied_through,
            Some(0),
            "a fresh session's input cursor starts at zero"
        );
        let dir = tempfile::tempdir()?;
        let witness = dir.path().join("witness");
        Ok(Self {
            sink,
            stream,
            session_name,
            epoch,
            control_generation: reply.payload.control_generation.ok_or_else(|| {
                anyhow::anyhow!("an attach must state the lease generation it is granting")
            })?,
            addr,
            auth,
            witness,
            handle,
            _session: session,
            _dir: dir,
        })
    }

    /// A second, distinctly-named connection to this session, not yet attached.
    ///
    /// The first connection stays open, so the lease it took stays taken and
    /// whoever dials here is an observer — provided it is a different client,
    /// which is what the name is for.
    async fn dial(&self) -> anyhow::Result<(WsSink, WsStream)> {
        let client_id = format!("{}-observer", self.session_name);
        connect_as(&self.auth, self.addr, Some(&client_id)).await
    }

    /// The command that appends `line` to the witness file.
    fn append(&self, line: &str) -> String {
        format!("echo {line} >> {}\n", self.witness.display())
    }

    /// Send one sequenced frame and return the acknowledgement it earns.
    ///
    /// The acknowledgement and the envelope's `ok` are two frames for one
    /// request, and this reads the acknowledgement. The reply is left in the
    /// stream: these tests never call `round_trip` on the same frame, and a
    /// helper that consumed it would have to know which of the two frames the
    /// caller meant.
    async fn send(
        &mut self,
        epoch: u64,
        seq_start: u64,
        seq_end: u64,
        data: &str,
    ) -> anyhow::Result<nession_agent::server::websocket::TerminalInputAckPayload> {
        use base64::Engine;
        let payload = nession_agent::server::websocket::TerminalInputPayload {
            session_name: self.session_name.clone(),
            data: base64::engine::general_purpose::STANDARD.encode(data.as_bytes()),
            control_generation: None,
            input_epoch: Some(epoch),
            seq_start: Some(seq_start),
            seq_end: Some(seq_end),
        };
        let req = new_message(msg_types::TERMINAL_INPUT, payload);
        self.sink
            .send(WsMessage::Text(serde_json::to_string(&req)?))
            .await?;
        read_input_ack(&mut self.stream).await
    }

    /// Read the witness file, waiting briefly for the shell to have run the
    /// commands that write it.
    ///
    /// `expected` is the number of lines the test is waiting for, and the wait
    /// is bounded: a command that never runs must fail the assertion that
    /// follows rather than hang the run. On the deadline the current contents
    /// are returned, and the caller's assertion is what says what was missing.
    async fn witness_lines(&self, expected: usize) -> String {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let contents = std::fs::read_to_string(&self.witness).unwrap_or_default();
            if contents.lines().count() >= expected || tokio::time::Instant::now() >= deadline {
                return contents;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

/// The attach frame every test in this section opens with.
fn attach_to(session_name: &str) -> nession_agent::server::websocket::Message<ClientAttachPayload> {
    attach_with_subscription(session_name, None)
}

/// The attach frame for a stated page subscription (#2469 slice 4).
fn attach_with_subscription(
    session_name: &str,
    subscription_id: Option<&str>,
) -> nession_agent::server::websocket::Message<ClientAttachPayload> {
    new_message(
        msg_types::CLIENT_ATTACH,
        ClientAttachPayload {
            session_name: session_name.to_string(),
            width: 80,
            height: 24,
            // The size is meant, so it is authoritative (#1265).
            size_known: None,
            env_snapshots: Vec::new(),
            needs_bootstrap: None,
            subscription_id: subscription_id.map(str::to_string),
        },
    )
}

/// The next input acknowledgement, skipping everything else on the wire.
///
/// Skips rather than asserts, because the frames in between are the session's
/// output and the number of them is the shell's business: a test that pinned
/// "the very next frame is the acknowledgement" would be asserting that the PTY
/// says nothing between a keystroke and its receipt.
async fn read_input_ack(
    stream: &mut WsStream,
) -> anyhow::Result<nession_agent::server::websocket::TerminalInputAckPayload> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        anyhow::ensure!(
            !remaining.is_zero(),
            "no input acknowledgement arrived within the deadline"
        );
        let frame = tokio::time::timeout(remaining, stream.next())
            .await
            .map_err(|_| anyhow::anyhow!("no input acknowledgement arrived within the deadline"))?
            .ok_or_else(|| anyhow::anyhow!("the agent closed before acknowledging"))??;
        let WsMessage::Text(text) = frame else {
            continue;
        };
        let raw: serde_json::Value = serde_json::from_str(&text)?;
        if raw.get("msg_type").and_then(|v| v.as_str()) == Some(msg_types::TERMINAL_INPUT_ACK) {
            return Ok(serde_json::from_value(
                raw.get("payload").cloned().unwrap_or_default(),
            )?);
        }
    }
}

/// The cursor a client is told on attach is the reconcile, and it is the same
/// cursor the acknowledgements advance (SC-01, SC-02, SC-04).
///
/// The mutation this pins is `input_applied_through: None` on the attach reply
/// — or dropping the input state from `client_attach_response` entirely. A
/// reattaching client would then be told nothing about the input it had in
/// flight and would have no cursor to resume from, which is the state the
/// requirement's reconnect clause exists to remove.
#[tokio::test]
async fn integration_input_ack_reconciles_on_reattach() {
    let mut session = SequencedSession::start("input-reconcile").await.unwrap();
    let epoch = session.epoch;
    let command = session.append("reconcile");

    let ack = session.send(epoch, 1, 1, &command).await.unwrap();
    assert_eq!(ack.input_epoch, epoch);
    assert_eq!(ack.applied_through, 1);
    assert_eq!(
        session.witness_lines(1).await,
        "reconcile\n",
        "the acknowledged chunk never reached the shell"
    );

    // Re-attach on the same socket — the shape a client takes after its
    // transport is rebuilt, and the same path a fresh page takes onto a live
    // session.
    let reply: nession_agent::server::websocket::Message<ClientAttachResponse> = round_trip(
        &mut session.sink,
        &mut session.stream,
        &attach_to(&session.session_name),
    )
    .await
    .unwrap();
    assert_eq!(
        reply.payload.input_epoch,
        Some(epoch),
        "the session kept its identity, so the epoch must not have moved"
    );
    assert_eq!(
        reply.payload.input_applied_through,
        Some(1),
        "the reattach must state how far the input it never saw acknowledged got"
    );

    session.handle.shutdown().await.ok();
}

/// A retry of input the cursor already covers writes nothing, and still tells
/// the sender where it stands (SC-03).
///
/// This is the requirement's named failure — `write PTY / ACK lost / reconnect
/// / retry / PTY receives the bytes twice` — reproduced in both shapes a retry
/// actually takes, because they are caught by *different* guards and a test
/// that only did the first would pass with the second's guard removed.
///
/// * An **exact** retry: the sender had one chunk in flight and re-sends it
///   unchanged. The cursor already covers it, so `Duplicate` refuses it.
/// * A **straddle**: the sender had a batch in flight, the acknowledgement for
///   part of it was lost, and it therefore re-sends the whole batch — the bytes
///   of chunks it has already been credited for, plus the ones it has not. The
///   range begins at or below the cursor and ends above it, which is `Gap`
///   rather than `Duplicate`, and refusing it is what keeps the applied prefix
///   out of the PTY a second time. This is the shape the requirement is about:
///   a client that only ever retried exactly what was lost would not need a
///   sequence at all.
///
/// The witness is the file. `one` appears twice only if a retry was written.
///
/// The mutation is disabling the contiguity check in `classify`, which is the
/// guard the straddle depends on. The witness then reads `one\none\ntwo\n`.
#[tokio::test]
async fn integration_a_retried_input_frame_is_not_written_twice() {
    let mut session = SequencedSession::start("input-dedupe").await.unwrap();
    let epoch = session.epoch;
    let command = session.append("one");

    let first = session.send(epoch, 1, 1, &command).await.unwrap();
    assert_eq!(first.applied_through, 1);
    assert_eq!(session.witness_lines(1).await, "one\n");

    // The exact retry: the acknowledgement was lost, so the sender does the
    // only thing it can and sends the same chunk again.
    let retry = session.send(epoch, 1, 1, &command).await.unwrap();
    assert_eq!(
        retry.applied_through, 1,
        "a duplicate must restate the cursor rather than advance it"
    );

    // The straddle: the sender believed chunks 1 and 2 were both unapplied, so
    // its retry carries both — the already-applied `one` and the new `two`.
    let second_command = session.append("two");
    let straddle = format!("{command}{second_command}");
    let refused = session.send(epoch, 1, 2, &straddle).await.unwrap();
    assert_eq!(
        refused.applied_through, 1,
        "a batch that re-covers applied input must be refused, not written"
    );

    // The sender resumes from the cursor it was given, and only chunk 2 is new.
    let second = session.send(epoch, 2, 2, &second_command).await.unwrap();
    assert_eq!(second.applied_through, 2);

    // **One read, and it is the witness for all three.** The two retries are
    // asserted by what they left behind rather than by a read of their own,
    // and that is deliberate rather than thrifty: a read taken right after a
    // refused frame would be racing the shell, which runs a command some
    // milliseconds after the byte arrives, so "the file does not have it yet"
    // is not "it was never written". Reading after the *next* chunk has been
    // applied is the sound version of the same question — the key lane orders
    // the frames, so anything a retry wrote is in the file before `two` is —
    // and it is why the final expectation is an exact contents rather than a
    // line count: `one\none\ntwo\n` is what a written retry leaves, and it
    // reaches two lines exactly as `one\ntwo\n` does.
    assert_eq!(
        session.witness_lines(2).await,
        "one\ntwo\n",
        "a retried chunk reached the PTY a second time"
    );

    session.handle.shutdown().await.ok();
}

/// A frame that does not continue the cursor is refused, and so is one from
/// another epoch — and neither writes (SC-01, SC-09).
///
/// Both negatives are proved by a *later positive*: the refused commands and
/// the accepted commands write the same witness file, so a refused frame that
/// had been written leaves its line in the file twice. Ordering is what makes
/// that sound — the key lane runs one session's input frames one at a time, in
/// arrival order, so the accepted write cannot overtake a refused one.
///
/// The mutations are `Gap` and `StaleEpoch` falling through to `Apply`.
#[tokio::test]
async fn integration_a_gap_and_a_stale_epoch_are_refused_without_writing() {
    let mut session = SequencedSession::start("input-refusal").await.unwrap();
    let epoch = session.epoch;

    session
        .send(epoch, 1, 1, &session.append("first"))
        .await
        .unwrap();
    assert_eq!(session.witness_lines(1).await, "first\n");

    // A hole: the cursor is at 1 and this frame claims to be chunk 3. Writing
    // it would apply the user's later input before the input that was lost.
    let gap_command = session.append("gapped");
    let gap = session.send(epoch, 3, 3, &gap_command).await.unwrap();
    assert_eq!(
        gap.applied_through, 1,
        "a refused frame must leave the cursor where the sender can resume from"
    );

    // An epoch from another agent process: the same check, a different reason.
    let stale = session
        .send(epoch + 1, 2, 2, &session.append("stale"))
        .await
        .unwrap();
    assert_eq!(
        stale.input_epoch, epoch,
        "the refusal names the live epoch, which is what tells the sender its own is gone"
    );
    assert_eq!(stale.applied_through, 1);

    // The chunk that *does* continue the cursor, carrying the same command the
    // gap frame carried. If the gap had written, the file would hold `gapped`
    // twice.
    let accepted = session.send(epoch, 2, 2, &gap_command).await.unwrap();
    assert_eq!(accepted.applied_through, 2);
    assert_eq!(
        session.witness_lines(2).await,
        "first\ngapped\n",
        "a refused frame's bytes reached the PTY"
    );

    session.handle.shutdown().await.ok();
}

/// An unsequenced sender keeps working, and moves no cursor (compatibility).
///
/// The mutation is treating an absent sequence as a gap: every client written
/// before this contract existed would stop being able to type, and a paste from
/// an old build would be dropped with nothing said.
#[tokio::test]
async fn integration_an_unsequenced_sender_still_writes() {
    let mut session = SequencedSession::start("input-legacy").await.unwrap();
    let epoch = session.epoch;

    use base64::Engine;
    let legacy = new_message(
        msg_types::TERMINAL_INPUT,
        nession_agent::server::websocket::TerminalInputPayload {
            session_name: session.session_name.clone(),
            data: base64::engine::general_purpose::STANDARD
                .encode(session.append("legacy").as_bytes()),
            control_generation: None,
            input_epoch: None,
            seq_start: None,
            seq_end: None,
        },
    );
    let reply: nession_agent::server::websocket::Message<OkPayload> =
        round_trip(&mut session.sink, &mut session.stream, &legacy)
            .await
            .unwrap();
    assert_eq!(reply.msg_type, msg_types::OK);
    assert_eq!(
        session.witness_lines(1).await,
        "legacy\n",
        "an unsequenced sender's bytes must still reach the PTY"
    );

    // And a sequenced frame after it still starts from the cursor the legacy
    // frame did not move.
    let ack = session
        .send(epoch, 1, 1, &session.append("sequenced"))
        .await
        .unwrap();
    assert_eq!(ack.applied_through, 1);

    session.handle.shutdown().await.ok();
}

/// A second P2P client of one tmux session is an Observer of the same lease.
///
/// Regression for #1213 SC-11: the SessionMap used to be allocated separately
/// on every WebSocket, giving each physical connection a different Controller.
/// The Agent owns one lease and one stream per Session instead: the first
/// peer remains Controller, and a differently authenticated peer must not
/// silently take ownership merely by attaching.
#[tokio::test]
async fn integration_a_second_dial_is_observer_of_shared_lease() {
    let session = SequencedSession::start("second-dial").await.unwrap();
    let (mut sink, mut stream) = session.dial().await.unwrap();
    let reply: nession_agent::server::websocket::Message<ClientAttachResponse> =
        round_trip(&mut sink, &mut stream, &attach_to(&session.session_name))
            .await
            .unwrap();
    assert_eq!(
        reply.payload.control_role.as_deref(),
        Some("observer"),
        "a second socket may not mint an independent Controller lease"
    );
    assert_eq!(
        reply.payload.controller_client_id.as_deref(),
        Some(format!("{}-controller", session.session_name).as_str()),
        "the first client's stable ID must remain the authoritative holder"
    );
    assert_eq!(
        reply.payload.control_generation,
        Some(session.control_generation),
        "both peers must see the same monotonic lease generation"
    );
    session.handle.shutdown().await.ok();
}

/// Input carrying a lease the agent has moved past is refused, and never
/// reaches the PTY (SC-10).
///
/// `authorize_mutation` on the `agent.terminal.input` arm is the one guard in
/// this tree a client cannot decline to run: it lives in the process that owns
/// the PTY, so a client whose queue never learned the lease moved — or whose
/// transport replayed what it was holding — is refused rather than obeyed. It
/// had no test at all before this one.
///
/// Both the Session-scoped Observer reply and the generation check are
/// important: separate clients cannot mint independent leases, and a client
/// retaining a stale generation cannot mutate tmux even if its UI missed a
/// notification while backgrounded (#1213 SC-11).
///
/// The refusal is asserted **by name**. A silently dropped frame and a refused
/// one look identical to the sender, and the difference is the whole of the
/// client's recovery: `not_controller` is what tells it to stop retrying.
///
/// The witness is the file, so "the bytes never reached the PTY" is a fact this
/// process reads rather than a frame it trusts — and the same command under the
/// generation the agent *is* on follows, so an empty witness is a refusal
/// rather than a session where nothing could be written at all.
///
/// The mutation is removing the `authorize_mutation` check from the
/// `agent.terminal.input` arm: the witness then reads `stale\ncurrent\n`.
#[tokio::test]
async fn integration_input_from_a_stale_lease_is_refused_without_writing() {
    let mut session = SequencedSession::start("input-stale-lease").await.unwrap();
    let epoch = session.epoch;
    let held = session.control_generation;

    // The lease moves on without this client: a *different* client takes it.
    // (Re-acquiring as the same holder must not move the generation — that is
    // the idempotent takeover #2286 added, so it cannot be used to build the
    // stale generation this test needs.)
    let (mut other_sink, mut other_stream) = session.dial().await.unwrap();
    let _: nession_agent::server::websocket::Message<ClientAttachResponse> = round_trip(
        &mut other_sink,
        &mut other_stream,
        &attach_to(&session.session_name),
    )
    .await
    .unwrap();
    let acquired: nession_agent::server::websocket::Message<
        nession_agent::server::websocket::TerminalControlAcquireResponse,
    > = round_trip(
        &mut other_sink,
        &mut other_stream,
        &new_message(
            msg_types::TERMINAL_CONTROL_ACQUIRE,
            nession_agent::server::websocket::TerminalControlAcquirePayload {
                session_name: session.session_name.clone(),
            },
        ),
    )
    .await
    .unwrap();
    assert!(
        acquired.payload.generation > held,
        "the acquire must move the lease past the generation the client holds"
    );

    use base64::Engine;
    let stale = new_message(
        msg_types::TERMINAL_INPUT,
        nession_agent::server::websocket::TerminalInputPayload {
            session_name: session.session_name.clone(),
            data: base64::engine::general_purpose::STANDARD
                .encode(session.append("stale").as_bytes()),
            control_generation: Some(held),
            input_epoch: Some(epoch),
            seq_start: Some(1),
            seq_end: Some(1),
        },
    );
    let refused: nession_agent::server::websocket::Message<serde_json::Value> =
        round_trip(&mut session.sink, &mut session.stream, &stale)
            .await
            .unwrap();
    assert_eq!(refused.msg_type, msg_types::ERROR);
    assert_eq!(
        refused.payload["code"], "not_controller",
        "the refusal must name the lease, not the session"
    );

    // The same command under the generation the agent is actually on, so the
    // assertion below is about the refusal rather than about a frame that could
    // never have been written. Take the lease back first: the *other* client
    // holds it now, so this is a real takeover and it moves the generation. The
    // refused frame moved no cursor, so this one still starts at 1.
    let recovered: nession_agent::server::websocket::Message<
        nession_agent::server::websocket::TerminalControlAcquireResponse,
    > = round_trip(
        &mut session.sink,
        &mut session.stream,
        &new_message(
            msg_types::TERMINAL_CONTROL_ACQUIRE,
            nession_agent::server::websocket::TerminalControlAcquirePayload {
                session_name: session.session_name.clone(),
            },
        ),
    )
    .await
    .unwrap();
    assert!(
        recovered.payload.generation > acquired.payload.generation,
        "taking the lease back from the other client must advance the generation"
    );
    let ack = session
        .send(epoch, 1, 1, &session.append("current"))
        .await
        .unwrap();
    assert_eq!(ack.applied_through, 1);
    assert_eq!(
        session.witness_lines(1).await,
        "current\n",
        "the refused frame's bytes reached the PTY"
    );

    session.handle.shutdown().await.ok();
}

/// #2286 SC-03: a resize a controller sends after the lease has moved past it
/// is refused **by name** and never reaches tmux; the new controller's resize
/// is recorded with the generation that authorized it, so peers can tell it
/// from a size chosen under a lease the session has left.
///
/// The witnesses are real: tmux's own window size proves the stale request did
/// not move the pane, and the `agent.terminal.resize` frame the old controller
/// receives proves the recorded event states the new generation.
#[tokio::test]
async fn integration_resize_from_a_stale_lease_is_refused_and_tagged() {
    let mut session = SequencedSession::start("resize-stale-lease").await.unwrap();
    let held = session.control_generation;
    let tmux = SessionManager::new();
    let before = tmux
        .tmux_dep()
        .ops()
        .window_size(&session.session_name)
        .await
        .expect("the session has a tmux window");

    // #2286: the ordinary flow re-acquires on every meaningful activation. As
    // the current holder that must be a no-op — otherwise the client's own
    // next click would fence the resize it just sent.
    let restated: nession_agent::server::websocket::Message<
        nession_agent::server::websocket::TerminalControlAcquireResponse,
    > = round_trip(
        &mut session.sink,
        &mut session.stream,
        &new_message(
            msg_types::TERMINAL_CONTROL_ACQUIRE,
            nession_agent::server::websocket::TerminalControlAcquirePayload {
                session_name: session.session_name.clone(),
            },
        ),
    )
    .await
    .unwrap();
    assert_eq!(
        restated.payload.generation, held,
        "a holder restating its own lease must not advance the generation"
    );

    let (mut other_sink, mut other_stream) = session.dial().await.unwrap();
    let _: nession_agent::server::websocket::Message<ClientAttachResponse> = round_trip(
        &mut other_sink,
        &mut other_stream,
        &attach_to(&session.session_name),
    )
    .await
    .unwrap();
    let acquired: nession_agent::server::websocket::Message<
        nession_agent::server::websocket::TerminalControlAcquireResponse,
    > = round_trip(
        &mut other_sink,
        &mut other_stream,
        &new_message(
            msg_types::TERMINAL_CONTROL_ACQUIRE,
            nession_agent::server::websocket::TerminalControlAcquirePayload {
                session_name: session.session_name.clone(),
            },
        ),
    )
    .await
    .unwrap();
    let current = acquired.payload.generation;
    assert!(current > held, "the takeover must advance the generation");

    // The previous controller's delayed resize always was going to be in
    // flight: the debounce is 200 ms and a takeover can land inside it. The
    // Agent must refuse it **by name** while it still believes it holds g1.
    let stale = new_message(
        msg_types::TERMINAL_RESIZE,
        nession_agent::server::websocket::TerminalResizePayload {
            session_name: session.session_name.clone(),
            cols: 140,
            rows: 45,
            control_generation: Some(held),
            stream_epoch: None,
            stream_seq: None,
        },
    );
    let refused: nession_agent::server::websocket::Message<serde_json::Value> =
        round_trip(&mut session.sink, &mut session.stream, &stale)
            .await
            .unwrap();
    assert_eq!(refused.msg_type, msg_types::ERROR);
    assert_eq!(
        refused.payload["code"], "observer_resize",
        "a client that no longer holds the lease is an observer, not a controller"
    );

    // Take the lease back, which advances the generation again. The same
    // client now holds g3, and its *older* g1 frame must still be refused —
    // this is the fencing that matters when the device that lost control is
    // the one that regains it.
    let recovered: nession_agent::server::websocket::Message<
        nession_agent::server::websocket::TerminalControlAcquireResponse,
    > = round_trip(
        &mut session.sink,
        &mut session.stream,
        &new_message(
            msg_types::TERMINAL_CONTROL_ACQUIRE,
            nession_agent::server::websocket::TerminalControlAcquirePayload {
                session_name: session.session_name.clone(),
            },
        ),
    )
    .await
    .unwrap();
    let current = recovered.payload.generation;
    assert!(
        current > acquired.payload.generation,
        "taking the lease back must advance the generation"
    );
    let refused: nession_agent::server::websocket::Message<serde_json::Value> =
        round_trip(&mut session.sink, &mut session.stream, &stale)
            .await
            .unwrap();
    assert_eq!(refused.msg_type, msg_types::ERROR);
    assert_eq!(
        refused.payload["code"], "not_controller",
        "the refusal must name the stale lease rather than the session"
    );
    assert_eq!(
        tmux.tmux_dep()
            .ops()
            .window_size(&session.session_name)
            .await
            .unwrap(),
        before,
        "a refused resize moved the shared tmux window"
    );

    // The client that actually holds the lease can move it, and the recorded
    // event carries the generation that authorized it.
    let accepted = new_message(
        msg_types::TERMINAL_RESIZE,
        nession_agent::server::websocket::TerminalResizePayload {
            session_name: session.session_name.clone(),
            cols: 100,
            rows: 30,
            control_generation: Some(current),
            stream_epoch: None,
            stream_seq: None,
        },
    );
    let reply: nession_agent::server::websocket::Message<serde_json::Value> =
        round_trip(&mut session.sink, &mut session.stream, &accepted)
            .await
            .unwrap();
    assert_ne!(
        reply.msg_type,
        msg_types::ERROR,
        "the holder's resize was refused"
    );

    // The other client is still attached as an observer, and receives the
    // authoritative event on the same ordered lane as output.
    let mut broadcast = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while tokio::time::Instant::now() < deadline {
        let Some(frame) = next_frame_within(&mut other_stream, Duration::from_secs(2))
            .await
            .unwrap()
        else {
            break;
        };
        if frame.get("msg_type").and_then(serde_json::Value::as_str)
            == Some(msg_types::TERMINAL_RESIZE)
        {
            broadcast = Some(frame);
            break;
        }
    }
    let frame = broadcast.expect("the recorded resize never reached the observer");
    let payload = frame.get("payload").expect("a resize frame has a payload");
    assert_eq!(
        payload.get("cols").and_then(serde_json::Value::as_u64),
        Some(80),
        "the observer learns the Session's columns, not the requester's"
    );
    assert_eq!(
        payload
            .get("control_generation")
            .and_then(serde_json::Value::as_u64),
        Some(current),
        "the broadcast resize does not state the generation that authorized it"
    );
    assert!(
        payload
            .get("stream_seq")
            .and_then(serde_json::Value::as_u64)
            .is_some(),
        "the recorded resize must keep its place in the ordered stream"
    );

    // tmux follows the holder; the pane is the application-visible truth.
    let mut pane = before;
    for _ in 0..50 {
        pane = tmux
            .tmux_dep()
            .ops()
            .window_size(&session.session_name)
            .await
            .unwrap();
        if pane == (80, 30) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(pane, (80, 30), "the accepted resize never reached the pane");

    session.handle.shutdown().await.ok();
}

/// #2469 SC-07: two same-origin tabs are two subscriptions of one browser.
///
/// Both connections present the **same** `client_id` — exactly what two tabs
/// get from localStorage — and differ only in `subscription_id`. The witnesses
/// are the wire: the second tab is handed the observer role rather than
/// replacing the first, both receive the same output, a takeover advances the
/// generation, and the replaced controller's in-flight frame is refused by
/// name. A passive reconnect (attach without an acquire) stays an observer.
#[tokio::test]
async fn integration_two_tabs_of_one_browser_broadcast_and_take_over() {
    let (addr, handle, auth) = start_server(0).await.unwrap();
    let tmux = SessionManager::new();
    let session = TestSession::new("two-tabs");
    let session_name = session.name().to_string();
    tmux.create_session(&session_name, 80, 24, "/tmp", &[])
        .await
        .unwrap();

    let browser = "one-browser-two-tabs";
    let (mut a_sink, mut a_stream) = connect_as(&auth, addr, Some(browser)).await.unwrap();
    let (mut b_sink, mut b_stream) = connect_as(&auth, addr, Some(browser)).await.unwrap();

    // Tab A attaches first and becomes the controller.
    let a: nession_agent::server::websocket::Message<ClientAttachResponse> = round_trip(
        &mut a_sink,
        &mut a_stream,
        &attach_with_subscription(&session_name, Some("tab-a")),
    )
    .await
    .unwrap();
    assert_eq!(a.payload.control_role.as_deref(), Some("controller"));
    let a_generation = a.payload.control_generation.unwrap();
    let input_epoch = a.payload.input_epoch.unwrap();

    // Tab B is a second subscription, not a replacement for A.
    let b: nession_agent::server::websocket::Message<ClientAttachResponse> = round_trip(
        &mut b_sink,
        &mut b_stream,
        &attach_with_subscription(&session_name, Some("tab-b")),
    )
    .await
    .unwrap();
    assert_eq!(
        b.payload.control_role.as_deref(),
        Some("observer"),
        "the second tab of one browser was handed the lease"
    );
    assert_eq!(
        b.payload.controller_subscription_id.as_deref(),
        Some("tab-a"),
        "the attach does not name the subscription holding the lease"
    );

    // B takes the lease; the generation fences A's in-flight frame.
    let acquired: nession_agent::server::websocket::Message<
        nession_agent::server::websocket::TerminalControlAcquireResponse,
    > = round_trip(
        &mut b_sink,
        &mut b_stream,
        &new_message(
            msg_types::TERMINAL_CONTROL_ACQUIRE,
            nession_agent::server::websocket::TerminalControlAcquirePayload {
                session_name: session_name.clone(),
            },
        ),
    )
    .await
    .unwrap();
    assert_eq!(acquired.payload.role, "controller");
    assert!(acquired.payload.generation > a_generation);
    assert_eq!(
        acquired.payload.controller_subscription_id.as_deref(),
        Some("tab-b")
    );

    use base64::Engine;
    let stale = new_message(
        msg_types::TERMINAL_INPUT,
        nession_agent::server::websocket::TerminalInputPayload {
            session_name: session_name.clone(),
            data: base64::engine::general_purpose::STANDARD.encode(b"echo STALE-TAB\n"),
            control_generation: Some(a_generation),
            input_epoch: Some(input_epoch),
            seq_start: Some(1),
            seq_end: Some(1),
        },
    );
    let refused: nession_agent::server::websocket::Message<serde_json::Value> =
        round_trip(&mut a_sink, &mut a_stream, &stale)
            .await
            .unwrap();
    assert_eq!(refused.msg_type, msg_types::ERROR);
    assert_eq!(
        refused.payload["code"], "not_controller",
        "the replaced tab's frame was not fenced by the lease"
    );

    // The holder writes; both subscriptions receive the same output.
    let marker = "TWO-TABS-BROADCAST";
    let accepted: nession_agent::server::websocket::Message<serde_json::Value> = round_trip(
        &mut b_sink,
        &mut b_stream,
        &new_message(
            msg_types::TERMINAL_INPUT,
            nession_agent::server::websocket::TerminalInputPayload {
                session_name: session_name.clone(),
                data: base64::engine::general_purpose::STANDARD.encode(format!("echo {marker}\n")),
                control_generation: Some(acquired.payload.generation),
                input_epoch: Some(b.payload.input_epoch.unwrap()),
                seq_start: Some(1),
                seq_end: Some(1),
            },
        ),
    )
    .await
    .unwrap();
    assert_ne!(
        accepted.msg_type,
        msg_types::ERROR,
        "the holder's input was refused"
    );

    for (label, stream) in [("tab-a", &mut a_stream), ("tab-b", &mut b_stream)] {
        let mut seen = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while tokio::time::Instant::now() < deadline {
            let Some(frame) = next_frame_within(stream, Duration::from_secs(2))
                .await
                .unwrap()
            else {
                break;
            };
            if frame.get("msg_type").and_then(serde_json::Value::as_str)
                != Some(msg_types::TERMINAL_OUTPUT)
            {
                continue;
            }
            let Some(encoded) = frame
                .get("payload")
                .and_then(|payload| payload.get("data"))
                .and_then(serde_json::Value::as_str)
            else {
                continue;
            };
            let decoded = base64::engine::general_purpose::STANDARD
                .decode(encoded)
                .unwrap_or_default();
            if String::from_utf8_lossy(&decoded).contains(marker) {
                seen = true;
                break;
            }
        }
        assert!(seen, "{label} never received the session's output");
    }

    // A passive reconnect of tab A keeps its subscription identity and does
    // not take the lease: only an explicit acquire may.
    let (mut a2_sink, mut a2_stream) = connect_as(&auth, addr, Some(browser)).await.unwrap();
    let a2: nession_agent::server::websocket::Message<ClientAttachResponse> = round_trip(
        &mut a2_sink,
        &mut a2_stream,
        &attach_with_subscription(&session_name, Some("tab-a")),
    )
    .await
    .unwrap();
    assert_eq!(
        a2.payload.control_role.as_deref(),
        Some("observer"),
        "a passive reconnect took the lease"
    );
    assert_eq!(
        a2.payload.controller_subscription_id.as_deref(),
        Some("tab-b")
    );

    // A -> B -> A: taking it back advances the generation and B's old frame
    // is refused.
    let back: nession_agent::server::websocket::Message<
        nession_agent::server::websocket::TerminalControlAcquireResponse,
    > = round_trip(
        &mut a2_sink,
        &mut a2_stream,
        &new_message(
            msg_types::TERMINAL_CONTROL_ACQUIRE,
            nession_agent::server::websocket::TerminalControlAcquirePayload {
                session_name: session_name.clone(),
            },
        ),
    )
    .await
    .unwrap();
    assert!(back.payload.generation > acquired.payload.generation);
    let b_stale = new_message(
        msg_types::TERMINAL_INPUT,
        nession_agent::server::websocket::TerminalInputPayload {
            session_name: session_name.clone(),
            data: base64::engine::general_purpose::STANDARD.encode(b"echo B-STALE\n"),
            control_generation: Some(acquired.payload.generation),
            input_epoch: Some(b.payload.input_epoch.unwrap()),
            seq_start: Some(1),
            seq_end: Some(1),
        },
    );
    let b_refused: nession_agent::server::websocket::Message<serde_json::Value> =
        round_trip(&mut b_sink, &mut b_stream, &b_stale)
            .await
            .unwrap();
    assert_eq!(b_refused.msg_type, msg_types::ERROR);
    assert_eq!(b_refused.payload["code"], "not_controller");

    handle.shutdown().await.ok();
}

/// #2469 SC-06: a killed tmux Session retires its attachment, so the next
/// attach creates a new runtime rather than subscribing to a dead backend.
///
/// The witness is the second attach: before the fix the registry still held
/// the attachment and answered `ok` with the old stream epoch, which is a
/// terminal that never produces another byte.
#[tokio::test]
async fn integration_a_killed_session_retires_its_attachment() {
    let (addr, handle, auth) = start_server(0).await.unwrap();
    let tmux = SessionManager::new();
    let session = TestSession::new("kill-retires");
    let session_name = session.name().to_string();
    tmux.create_session(&session_name, 80, 24, "/tmp", &[])
        .await
        .unwrap();

    let (mut sink, mut stream) = connect_as(&auth, addr, Some("kill-retires-browser"))
        .await
        .unwrap();
    let attached: nession_agent::server::websocket::Message<ClientAttachResponse> =
        round_trip(&mut sink, &mut stream, &attach_to(&session_name))
            .await
            .unwrap();
    assert_eq!(attached.msg_type, msg_types::OK);
    let old_epoch = attached.payload.stream_epoch.unwrap();

    let killed: nession_agent::server::websocket::Message<serde_json::Value> = round_trip(
        &mut sink,
        &mut stream,
        &new_message(
            msg_types::SESSION_KILL,
            nession_agent::server::websocket::SessionKillPayload {
                name: session_name.clone(),
                expected_instance_id: None,
            },
        ),
    )
    .await
    .unwrap();
    assert_eq!(killed.msg_type, msg_types::OK);

    // A new attach gets a fresh runtime and stream generation. Before the fix
    // it was answered from the retained attachment with the old epoch.
    let (mut second_sink, mut second_stream) = connect_as(&auth, addr, Some("kill-retires-second"))
        .await
        .unwrap();
    let fresh: nession_agent::server::websocket::Message<ClientAttachResponse> = round_trip(
        &mut second_sink,
        &mut second_stream,
        &attach_to(&session_name),
    )
    .await
    .unwrap();
    assert_eq!(fresh.msg_type, msg_types::OK);
    assert_ne!(
        fresh.payload.stream_epoch,
        Some(old_epoch),
        "the retired attachment answered a new attach with the stream that can never move"
    );

    handle.shutdown().await.ok();
}

/// #2469 SC-06: when the tmux Session dies outside the Agent (the plain PTY's
/// EOF), the attachment is retired and its subscribers hear why.
#[tokio::test]
async fn integration_a_plain_backend_eof_retires_the_stream() {
    let (addr, handle, auth) = start_server(0).await.unwrap();
    let tmux = SessionManager::new();
    let session = TestSession::new("plain-eof-retires");
    let session_name = session.name().to_string();
    tmux.create_session(&session_name, 80, 24, "/tmp", &[])
        .await
        .unwrap();

    let (mut sink, mut stream) = connect_as(&auth, addr, Some("plain-eof-browser"))
        .await
        .unwrap();
    let attached: nession_agent::server::websocket::Message<ClientAttachResponse> =
        round_trip(&mut sink, &mut stream, &attach_to(&session_name))
            .await
            .unwrap();
    assert_eq!(attached.msg_type, msg_types::OK);
    let old_epoch = attached.payload.stream_epoch.unwrap();

    // Kill tmux directly: the Agent sees its PTY client end, not a kill
    // request, which is the source-loss path rather than the kill handler.
    tmux.tmux_dep()
        .ops()
        .kill_session(&session_name)
        .await
        .expect("the test session is killed");

    // The subscriber hears the output source ended: the error's payload code
    // is the machine-readable one (`terminal_stream_unavailable`), not the
    // envelope id.
    let mut lost = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while tokio::time::Instant::now() < deadline {
        let Some(frame) = next_frame_within(&mut stream, Duration::from_secs(2))
            .await
            .unwrap()
        else {
            continue;
        };
        if frame.get("msg_type").and_then(serde_json::Value::as_str) == Some(msg_types::ERROR)
            && frame
                .get("payload")
                .and_then(|payload| payload.get("code"))
                .and_then(serde_json::Value::as_str)
                == Some("terminal_stream_unavailable")
        {
            lost = true;
            break;
        }
    }
    assert!(lost, "a subscriber was never told its output source ended");

    // The reconnect gets a fresh generation rather than the dead one.
    let (mut second_sink, mut second_stream) = connect_as(&auth, addr, Some("plain-eof-second"))
        .await
        .unwrap();
    let fresh: nession_agent::server::websocket::Message<ClientAttachResponse> = round_trip(
        &mut second_sink,
        &mut second_stream,
        &attach_to(&session_name),
    )
    .await
    .unwrap();
    assert_eq!(fresh.msg_type, msg_types::OK);
    assert_ne!(
        fresh.payload.stream_epoch,
        Some(old_epoch),
        "the retired generation was handed to a reconnect"
    );

    handle.shutdown().await.ok();
}

/// A disposable tmux server under this test's own tempdir (#4601).
#[cfg(unix)]
struct ScopedFixture {
    _dir: tempfile::TempDir,
    socket: std::path::PathBuf,
}

#[cfg(unix)]
impl ScopedFixture {
    fn start(dir: tempfile::TempDir, name: &str) -> Self {
        let socket = dir.path().join("tmux.sock");
        let output = match nession_tmux::TmuxCommand::new("tmux", &socket).output_blocking(&[
            "new-session",
            "-d",
            "-s",
            name,
            "sleep 300",
        ]) {
            Ok(output) => output,
            Err(error) => panic!("start fixture tmux: {error}"),
        };
        assert!(
            output.status.success(),
            "fixture failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        Self { _dir: dir, socket }
    }

    fn query(&self, args: &[&str]) -> String {
        let output =
            match nession_tmux::TmuxCommand::new("tmux", &self.socket).output_blocking(args) {
                Ok(output) => output,
                Err(error) => panic!("fixture tmux query: {error}"),
            };
        assert!(
            output.status.success(),
            "fixture query failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }
}

#[cfg(unix)]
impl Drop for ScopedFixture {
    fn drop(&mut self) {
        let Ok(output) = nession_tmux::TmuxCommand::new("tmux", &self.socket).output_blocking(&[
            "display-message",
            "-p",
            "#{socket_path}",
        ]) else {
            return;
        };
        if String::from_utf8_lossy(&output.stdout).trim() == self.socket.to_string_lossy() {
            let _ = nession_tmux::TmuxCommand::new("tmux", &self.socket)
                .output_blocking(&["kill-server"]);
        }
    }
}

/// A scoped attach resolves only the admitted external server: input reaches
/// that Session, the equal-named primary Session and the external server's
/// other Sessions are untouched, and detach does not kill anything (#4601).
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn integration_scoped_attach_targets_only_the_admitted_external_server() {
    use base64::Engine;
    use nession_agent::config::TmuxDiscoveryAdmission;
    use nession_agent::server::ResizeReporter;
    use nession_agent::tmux::discovery::{DiscoveryPolicy, TmuxServerRegistry};
    use nession_agent::tmux::external;

    let namespace = tempfile::tempdir().expect("namespace");
    let primary = ScopedFixture::start(
        tempfile::Builder::new()
            .prefix("primary-")
            .tempdir_in(namespace.path())
            .expect("primary dir"),
        "shared",
    );
    let external = ScopedFixture::start(
        tempfile::Builder::new()
            .prefix("external-")
            .tempdir_in(namespace.path())
            .expect("external dir"),
        "shared",
    );
    // A second external Session keeps the server alive across the attach and
    // proves the operation is Session-scoped, not server-scoped.
    let external_second = unique_session_name("scoped-keeper");
    let output = nession_tmux::TmuxCommand::new("tmux", &external.socket)
        .output_blocking(&["new-session", "-d", "-s", &external_second, "sleep 300"])
        .expect("second external session");
    assert!(output.status.success());

    let mut policy = DiscoveryPolicy::explicit(
        Some(primary.socket.clone()),
        vec![external.socket.clone()],
        TmuxDiscoveryAdmission::Allowlist,
        vec![external.socket.clone()],
    );
    policy.bounds = nession_tmux::discover::DiscoveryBounds {
        max_candidates: 8,
        max_concurrent_probes: 2,
        probe_timeout: Duration::from_secs(2),
        scan_budget: Duration::from_secs(5),
    };
    let policy = policy.with_fixture_namespace(
        namespace
            .path()
            .canonicalize()
            .expect("canonical namespace"),
    );
    let registry = Arc::new(TmuxServerRegistry::new(policy).expect("registry"));
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    while registry.admitted_external_servers().is_empty() && std::time::Instant::now() < deadline {
        registry.scan().await;
        if registry.admitted_external_servers().is_empty() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
    let record = registry
        .admitted_external_servers()
        .into_iter()
        .next()
        .expect("allowed external server is admitted");
    let rows = external::list(&registry, TEST_AGENT_ID, record.instance_id.as_str())
        .await
        .expect("external inventory");
    let shared = rows
        .iter()
        .find(|row| row.name == "shared")
        .expect("the shared-name external Session");
    let scoped_id = shared.session_id.clone();
    let native_id = shared.native_session_id.clone();
    assert!(scoped_id.starts_with("s1_"));

    let primary_before = primary.query(&[
        "list-sessions",
        "-F",
        "#{session_name}:#{session_id}:#{pane_pid}",
    ]);
    let external_pid = external.query(&["display-message", "-p", "#{pid}"]);
    // The foreign Session's tmux presentation is not Nession's to change: a
    // Plain attach must not write its `status` option.
    let status_before = nession_tmux::TmuxCommand::new("tmux", &external.socket)
        .output_blocking(&["show-options", "-t", &native_id, "status"])
        .expect("read the foreign Session status option");
    let status_before = (
        status_before.status.success(),
        String::from_utf8_lossy(&status_before.stdout)
            .trim()
            .to_string(),
    );

    let tmp = Box::leak(Box::new(tempfile::tempdir().expect("server dir")));
    let (resize, _resize_updates) = ResizeReporter::new();
    let auth = Arc::new(P2pAuth::new(TEST_AGENT_TOKEN));
    let primary_manager = SessionManager::new();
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
            mutations: nession_agent::execution::mutation_scheduler(),
            tmux: Arc::new(primary_manager),
            session_metadata: Arc::new(SessionMetadataStore::with_root(
                Arc::new(SessionManager::new()),
                tmp.path().join("sessions"),
            )),
            terminal_cols: nession_common::config::DEFAULT_TERMINAL_COLS,
            handshake_policy: Default::default(),
            discovery: Some(Arc::clone(&registry)),
        },
    )
    .expect("server");
    let (handle, addr) = server.start().await.expect("start");
    let (mut legacy_sink, mut legacy_stream) = connect(&auth, addr).await.expect("legacy connect");

    // Undeclared consumer: sees only primary Sessions on both inventory wires.
    let legacy_web_list: nession_agent::server::websocket::Message<serde_json::Value> = round_trip(
        &mut legacy_sink,
        &mut legacy_stream,
        &new_message("client.sessions.list", serde_json::json!({})),
    )
    .await
    .expect("legacy client.sessions.list");
    assert!(
        legacy_web_list.payload["sessions"]
            .as_array()
            .expect("sessions array")
            .iter()
            .all(|row| row["server_instance_id"].is_null()),
        "undeclared client.sessions.list must hide scoped external rows"
    );
    let legacy_agent_list: nession_agent::server::websocket::Message<serde_json::Value> =
        round_trip(
            &mut legacy_sink,
            &mut legacy_stream,
            &new_message("agent.session.list", serde_json::json!({})),
        )
        .await
        .expect("legacy agent.session.list");
    assert!(
        legacy_agent_list.payload["sessions"]
            .as_array()
            .expect("sessions array")
            .iter()
            .all(|row| row["server_instance_id"].is_null()),
        "undeclared agent.session.list must hide scoped external rows"
    );

    // Undeclared consumer: refused with typed error code on every scoped path.
    let refused_client_attach: nession_agent::server::websocket::Message<serde_json::Value> =
        round_trip(
            &mut legacy_sink,
            &mut legacy_stream,
            &new_message(
                "client.session.attach",
                serde_json::json!({ "session_id": scoped_id, "preferred_mode": "p2p" }),
            ),
        )
        .await
        .expect("legacy client.session.attach");
    assert_eq!(refused_client_attach.msg_type, msg_types::ERROR);
    assert_eq!(
        refused_client_attach.payload["code"],
        nession_protocol::contracts::session::v1::SCOPED_SESSION_CAPABILITY_REQUIRED_CODE
    );

    let refused_agent_attach: nession_agent::server::websocket::Message<serde_json::Value> =
        round_trip(
            &mut legacy_sink,
            &mut legacy_stream,
            &new_message(
                msg_types::CLIENT_ATTACH,
                ClientAttachPayload {
                    session_name: scoped_id.clone(),
                    width: 100,
                    height: 30,
                    size_known: Some(true),
                    env_snapshots: Vec::new(),
                    needs_bootstrap: Some(false),
                    subscription_id: None,
                },
            ),
        )
        .await
        .expect("legacy agent.attach");
    assert_eq!(refused_agent_attach.msg_type, msg_types::ERROR);
    assert_eq!(
        refused_agent_attach.payload["code"],
        nession_protocol::contracts::session::v1::SCOPED_SESSION_CAPABILITY_REQUIRED_CODE
    );

    let refused_client_kill: nession_agent::server::websocket::Message<serde_json::Value> =
        round_trip(
            &mut legacy_sink,
            &mut legacy_stream,
            &new_message(
                "client.session.kill",
                serde_json::json!({ "session_id": scoped_id }),
            ),
        )
        .await
        .expect("legacy client.session.kill");
    assert_eq!(refused_client_kill.payload["success"], false);
    assert_eq!(
        refused_client_kill.payload["error_kind"],
        nession_protocol::contracts::session::v1::SCOPED_SESSION_CAPABILITY_REQUIRED_CODE
    );

    let refused_agent_kill: nession_agent::server::websocket::Message<serde_json::Value> =
        round_trip(
            &mut legacy_sink,
            &mut legacy_stream,
            &new_message(
                "agent.session.kill",
                serde_json::json!({
                    "name": scoped_id,
                    "expected_instance_id": shared.session_instance_id,
                }),
            ),
        )
        .await
        .expect("legacy agent.session.kill");
    assert_eq!(refused_agent_kill.msg_type, msg_types::ERROR);
    assert_eq!(
        refused_agent_kill.payload["code"],
        nession_protocol::contracts::session::v1::SCOPED_SESSION_CAPABILITY_REQUIRED_CODE
    );

    // Declared consumer: sees the scoped row on both inventory wires and can attach.
    let (mut sink, mut stream) = crate::connect_with_capabilities(
        &auth,
        addr,
        Some("scoped-client"),
        vec![nession_protocol::contracts::session::v1::CAPABILITY_SCOPED_SESSION_ID.to_string()],
    )
    .await
    .expect("declared connect");
    let declared_web_list: nession_agent::server::websocket::Message<serde_json::Value> =
        round_trip(
            &mut sink,
            &mut stream,
            &new_message("client.sessions.list", serde_json::json!({})),
        )
        .await
        .expect("declared client.sessions.list");
    assert!(
        declared_web_list.payload["sessions"]
            .as_array()
            .expect("sessions array")
            .iter()
            .any(|row| row["session_id"] == scoped_id),
        "declared client.sessions.list must include scoped external rows"
    );
    let declared_agent_list: nession_agent::server::websocket::Message<serde_json::Value> =
        round_trip(
            &mut sink,
            &mut stream,
            &new_message("agent.session.list", serde_json::json!({})),
        )
        .await
        .expect("declared agent.session.list");
    assert!(
        declared_agent_list.payload["sessions"]
            .as_array()
            .expect("sessions array")
            .iter()
            .any(|row| row["server_instance_id"].as_str() == Some(record.instance_id.as_str())),
        "declared agent.session.list must include scoped external rows"
    );

    let attach = ClientAttachPayload {
        session_name: scoped_id.clone(),
        width: 100,
        height: 30,
        size_known: Some(true),
        env_snapshots: Vec::new(),
        needs_bootstrap: Some(false),
        subscription_id: None,
    };
    let req = new_message(msg_types::CLIENT_ATTACH, attach);
    let resp: nession_agent::server::websocket::Message<ClientAttachResponse> =
        round_trip(&mut sink, &mut stream, &req)
            .await
            .expect("attach");
    assert_eq!(
        resp.payload.session_name, scoped_id,
        "the Agent answers under the scoped identity"
    );

    let marker = unique_session_name("scoped-marker");
    let input = base64::engine::general_purpose::STANDARD.encode(format!("printf '{marker}\\n'\n"));
    let payload = nession_agent::server::websocket::TerminalInputPayload {
        session_name: scoped_id.clone(),
        data: input,
        control_generation: None,
        input_epoch: None,
        seq_start: None,
        seq_end: None,
    };
    let req = new_message(msg_types::TERMINAL_INPUT, payload);
    let ok: nession_agent::server::websocket::Message<OkPayload> =
        round_trip(&mut sink, &mut stream, &req)
            .await
            .expect("input");
    assert_eq!(ok.msg_type, msg_types::OK);

    let mut got_marker = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while tokio::time::Instant::now() < deadline {
        let Ok(Some(Ok(WsMessage::Text(text)))) =
            tokio::time::timeout(Duration::from_secs(2), stream.next()).await
        else {
            continue;
        };
        let msg: nession_agent::server::websocket::Message<serde_json::Value> =
            serde_json::from_str(&text).expect("frame");
        if msg.msg_type != msg_types::TERMINAL_OUTPUT {
            continue;
        }
        let Some(data) = msg.payload.get("data").and_then(|v| v.as_str()) else {
            continue;
        };
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(data)
            .expect("base64");
        if String::from_utf8_lossy(&decoded).contains(&marker) {
            got_marker = true;
            break;
        }
    }
    assert!(got_marker, "input reached the external Session's terminal");

    let detach = ClientDetachPayload {
        session_name: scoped_id.clone(),
    };
    let req = new_message(msg_types::CLIENT_DETACH, detach);
    let _: nession_agent::server::websocket::Message<serde_json::Value> =
        round_trip(&mut sink, &mut stream, &req)
            .await
            .expect("detach");

    // Detach is not a kill: every Session and both servers survive, and the
    // equal-named primary Session was never addressed.
    assert_eq!(
        external.query(&["display-message", "-p", "#{pid}"]),
        external_pid
    );
    assert!(external
        .query(&["list-sessions", "-F", "#{session_id}"])
        .lines()
        .any(|id| id == native_id));
    assert!(external
        .query(&["list-sessions", "-F", "#{session_name}"])
        .lines()
        .any(|name| name == external_second));
    assert_eq!(
        primary.query(&[
            "list-sessions",
            "-F",
            "#{session_name}:#{session_id}:#{pane_pid}",
        ]),
        primary_before
    );
    let status_after = nession_tmux::TmuxCommand::new("tmux", &external.socket)
        .output_blocking(&["show-options", "-t", &native_id, "status"])
        .expect("read the foreign Session status option after attach");
    assert_eq!(
        (
            status_after.status.success(),
            String::from_utf8_lossy(&status_after.stdout)
                .trim()
                .to_string()
        ),
        status_before,
        "an external attach must not write the foreign Session's options"
    );

    handle.shutdown().await.ok();
}
