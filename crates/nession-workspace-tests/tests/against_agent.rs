// Integration-test target: `clippy.toml` allows `unwrap`/`expect` in tests,
// but clippy does not recognise a separate integration test binary as "tests".
#![allow(clippy::expect_used)]

//! The Agent management connection against a real Agent (`#565`).
//!
//! `AgentConnection` is the only path that speaks `agent.session.*` directly.
//! This proves the typed calls and the durable-Agent-Token handshake against
//! the Agent's own listener rather than a fixture that agrees with itself.

use std::sync::Arc;
use std::time::Duration;

use nession_agent::config::AttachMode;
use nession_agent::p2p_auth::P2pAuth;
use nession_agent::server::websocket::{AgentServer, AgentServerContext};
use nession_agent::session::metadata::SessionMetadataStore;
use nession_agent::tmux::manager::SessionManager;
use nession_client::AgentConnection;
use nession_protocol::contracts::session::v1::{
    SessionCaptureMode, SessionInputAction, SessionInputDelivery, SessionInputKey,
    SessionMetadataPatch, SessionMetadataPatchPayload,
};

const AGENT_ID: &str = "client-test-agent";
const AGENT_TOKEN: &str = "client-test-agent-token";

struct Agent {
    _dir: tempfile::TempDir,
    handle: nession_agent::server::ServerHandle,
    endpoint: String,
}

async fn start_agent() -> Agent {
    let dir = tempfile::tempdir().expect("tempdir");
    let (resize, _resize_updates) = nession_agent::server::ResizeReporter::new();
    let tmux = Arc::new(SessionManager::new());
    let auth = Arc::new(P2pAuth::new(AGENT_TOKEN));
    let server = AgentServer::new(
        "127.0.0.1:0",
        AGENT_ID,
        None,
        dir.path().to_string_lossy().into_owned(),
        dir.path().to_string_lossy().as_ref(),
        AttachMode::Plain,
        AgentServerContext {
            resize,
            auth,
            mutations: nession_agent::execution::mutation_scheduler(),
            tmux: Arc::clone(&tmux),
            session_metadata: Arc::new(SessionMetadataStore::with_root(
                Arc::clone(&tmux),
                dir.path().join("sessions"),
            )),
            terminal_cols: nession_common::config::DEFAULT_TERMINAL_COLS,
            handshake_policy: Default::default(),
            #[cfg(unix)]
            discovery: None,
        },
    )
    .expect("agent server");
    let (handle, addr) = server.start().await.expect("start agent");
    tokio::time::sleep(Duration::from_millis(50)).await;
    Agent {
        _dir: dir,
        handle,
        endpoint: format!("ws://{addr}"),
    }
}

fn unique_name() -> String {
    format!("nession-client-test-{}", std::process::id())
}

#[tokio::test]
async fn the_agent_connection_lists_creates_and_kills_over_the_agent_token() {
    let agent = start_agent().await;
    let mut connection = AgentConnection::connect(&agent.endpoint, AGENT_TOKEN)
        .await
        .expect("the Agent Token authorizes the management socket");

    let listed = connection.list_sessions().await.expect("list");
    assert!(
        listed.sessions.is_empty(),
        "a fresh Agent has no tmux Sessions"
    );

    let name = unique_name();
    let created = connection
        .create_session(&name, None, None, None)
        .await
        .expect("create");
    assert_eq!(created.name, name);

    let listed = connection.list_sessions().await.expect("list");
    assert!(
        listed.sessions.iter().any(|session| session.name == name),
        "the created Session is missing from Agent truth"
    );

    // Metadata is the same owner's state, reached through this connection.
    let read = connection
        .get_session_metadata(&name)
        .await
        .expect("metadata get");
    assert!(read.success, "{:?}", read.error);
    assert_eq!(read.metadata.as_ref().expect("metadata").revision, 0);
    let instance = read.instance_id.expect("the authoritative identity");

    let patched = connection
        .patch_session_metadata(SessionMetadataPatchPayload {
            name: name.clone(),
            expected_instance_id: instance.clone(),
            expected_revision: 0,
            patch: SessionMetadataPatch {
                description: Some(Some("Next step".to_string())),
                ..SessionMetadataPatch::default()
            },
        })
        .await
        .expect("metadata patch");
    assert!(patched.success, "{:?}", patched.error);
    let committed = patched.metadata.expect("committed metadata");
    assert_eq!(committed.revision, 1);
    assert_eq!(committed.description.as_deref(), Some("Next step"));

    // A stale incarnation is a delivered conflict, not a transport failure.
    let stale = connection
        .patch_session_metadata(SessionMetadataPatchPayload {
            name: name.clone(),
            expected_instance_id: "00000000-0000-4000-8000-000000000000".to_string(),
            expected_revision: 1,
            patch: SessionMetadataPatch {
                title: Some(Some("Stale".to_string())),
                ..SessionMetadataPatch::default()
            },
        })
        .await
        .expect("refusal reply");
    assert!(!stale.success);
    assert_eq!(stale.error_kind.as_deref(), Some("conflict"));

    // #4860: the typed capture and input units decode the Agent's own
    // snapshot and delivery receipt, and a stale incarnation is the Agent's
    // delivered `conflict`, not a transport failure.
    let capture = connection
        .capture_session(&name, &instance, SessionCaptureMode::Text, 0)
        .await
        .expect("capture");
    assert_eq!(capture.name, name);
    assert_eq!(capture.instance_id, instance);
    assert!(capture.text.is_some(), "text mode must carry the text half");
    assert!(
        capture.image.is_none(),
        "text mode must not render an image"
    );

    let stale_capture = connection
        .capture_session(
            &name,
            "00000000-0000-4000-8000-000000000000",
            SessionCaptureMode::Text,
            0,
        )
        .await
        .expect_err("a stale incarnation must be refused");
    match stale_capture {
        nession_client::ClientError::AgentRefused { code, .. } => {
            assert_eq!(code, "conflict");
        }
        other => panic!("expected a delivered conflict refusal, got {other:?}"),
    }

    let input = connection
        .input_session(
            &name,
            &instance,
            vec![
                SessionInputAction::Text {
                    text: "echo client-input".to_string(),
                },
                SessionInputAction::Key {
                    key: SessionInputKey::Enter,
                },
            ],
            false,
        )
        .await
        .expect("input");
    assert_eq!(input.name, name);
    assert_eq!(input.delivery, SessionInputDelivery::Applied);
    assert_eq!(input.applied_actions, 2);
    assert!(input.applied_bytes > 0, "applied bytes must be proven");

    let stale_input = connection
        .input_session(
            &name,
            "00000000-0000-4000-8000-000000000000",
            vec![SessionInputAction::Key {
                key: SessionInputKey::Enter,
            }],
            false,
        )
        .await
        .expect_err("a stale incarnation must be refused");
    match stale_input {
        nession_client::ClientError::AgentRefused { code, .. } => {
            assert_eq!(code, "conflict");
        }
        other => panic!("expected a delivered conflict refusal, got {other:?}"),
    }

    // #4302: a kill carrying a stale incarnation is a delivered `conflict`
    // refusal, and the current Session keeps running.
    let stale = connection
        .kill_session(&name, Some("00000000-0000-4000-8000-000000000000"))
        .await
        .expect_err("a stale-incarnation kill must be refused");
    match stale {
        nession_client::ClientError::AgentRefused { code, .. } => {
            assert_eq!(code, "conflict");
        }
        other => panic!("expected a delivered conflict refusal, got {other:?}"),
    }
    let listed = connection.list_sessions().await.expect("list");
    assert!(
        listed.sessions.iter().any(|session| session.name == name),
        "the refused kill must not terminate the current Session"
    );

    let killed = connection
        .kill_session(&name, Some(&instance))
        .await
        .expect("kill");
    assert_eq!(killed.name, name);
    let listed = connection.list_sessions().await.expect("list");
    assert!(
        !listed.sessions.iter().any(|session| session.name == name),
        "a killed Session is still reported"
    );

    connection.close().await.expect("close");
    let _ = agent.handle.shutdown().await;
}

#[tokio::test]
async fn a_wrong_or_missing_agent_token_cannot_open_the_management_socket() {
    let agent = start_agent().await;

    // The durable token is the only credential the listener honours: an
    // unknown value is refused before any management frame is accepted.
    assert!(
        AgentConnection::connect(&agent.endpoint, "not-the-token")
            .await
            .is_err(),
        "the Agent must refuse an unknown Agent Token"
    );

    // "Missing" is an empty first-frame `client.auth`, not a skipped
    // handshake: the client still presents a token field, and the endpoint's
    // verifier refuses it because no configured token is empty.
    assert!(
        AgentConnection::connect(&agent.endpoint, "").await.is_err(),
        "the Agent must fail closed when the presented Agent Token is empty"
    );

    let _ = agent.handle.shutdown().await;
}
