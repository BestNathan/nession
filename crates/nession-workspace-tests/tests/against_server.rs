//! The client against a real Server.
//!
//! The mock suite proves correlation; this one proves the **contracts**. Every
//! assertion here is on a reply the Server actually builds, so a contract that
//! drifted from its handler fails here rather than passing against a fixture
//! that was written from the same reading as the code under test.
//!
//! Deliberately not converted: `crates/nession-server/tests/integration/**`.
//! Those must keep speaking raw JSON — they are the proof that the envelope's
//! four keys and each refusal's shape are what the contracts say, and a Server
//! whose own tests speak through this client could no longer see its wire.

use std::sync::Arc;

use nession_client::{AttachMode, ClientConfig, ClientConnection, ClientError};
use nession_common::config::ServerConfig;
use nession_common::readiness::Readiness;
use nession_protocol::contracts::agent::v1::{
    AgentGetReply, AgentLifecycleErrorCode, AgentListReply, AgentReenrollReply,
    AgentRemovePreviewReply, AgentRemoveReply, AgentRenameReply,
};
use nession_protocol::contracts::env::v1::{
    ClientEnvDeletePayload, ClientEnvGetPayload, ClientEnvWritePayload, EnvSource,
};
use nession_protocol::contracts::project::v1::ProjectGetPayload;
use nession_protocol::contracts::session::v1::{
    ClientSessionAttachReply, ClientSessionCapturePayload, ClientSessionCreatePayload,
    ClientSessionEnvBindingGetPayload, ClientSessionEnvBindingReapplyPayload,
    ClientSessionEnvBindingSetPayload, ClientSessionInputPayload, ServerSessionListReply,
    SessionCaptureMode, SessionEnvBindingRefusalKind, SessionInputAction, SessionInputKey,
    SessionMetadataPatch, WebSessionMetadataPatchPayload,
};
use nession_server::db::Database;
use nession_server::server::WebSocketServer;

type TestResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Boot a real Server on an OS-assigned port, with its own database.
///
/// `127.0.0.1:0` rather than a fixed port, and a `tempfile::TempDir` rather
/// than a name built from the clock: concurrent runs of this suite must not
/// contend for either. The `TempDir` comes back to the caller so it stays alive
/// — dropping it removes the database and its WAL sidecars.
async fn start_server(auth_token: &str) -> TestResult<(tempfile::TempDir, String)> {
    let dir = tempfile::tempdir()?;
    let config = ServerConfig {
        listen_address: "127.0.0.1:0".to_string(),
        tls_cert_path: String::new(),
        tls_key_path: String::new(),
        auth_token: auth_token.to_string(),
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
        db_path: dir.path().join("server.db").to_string_lossy().into_owned(),
        ..Default::default()
    };

    let db = Database::new(&config.db_path).await?;
    let mut server = WebSocketServer::new(config, Arc::new(db)).await?;
    let addr = server.local_addr()?;

    tokio::spawn(async move {
        let _ = server.run(Readiness::Unwatched).await;
    });

    // No sleep before returning: the listener is bound and its accept backlog
    // holds a connection until `run` picks it up.
    Ok((dir, format!("ws://{addr}")))
}

/// A connected, authenticated client against a freshly booted Server.
async fn client_for(token: &str) -> TestResult<(tempfile::TempDir, ClientConnection)> {
    let (dir, url) = start_server(token).await?;
    let client = ClientConnection::connect(ClientConfig::new(&url, token)).await?;
    Ok((dir, client))
}

#[tokio::test]
async fn a_real_server_answers_the_agent_list() {
    let (_dir, mut client) = client_for("token").await.unwrap();

    match client.list_agents().await.unwrap() {
        AgentListReply::Listed(list) => {
            assert!(
                list.agents.is_empty(),
                "nothing has registered with this server"
            );
        }
        AgentListReply::Refused(refusal) => {
            panic!(
                "a real server refused `server.agent.list`: {}",
                refusal.message
            )
        }
    }
}

#[tokio::test]
async fn a_real_server_answers_the_session_list() {
    let (_dir, mut client) = client_for("token").await.unwrap();

    match client.list_sessions(None).await.unwrap() {
        ServerSessionListReply::Listed(list) => {
            assert!(list.sessions.is_empty(), "this server has no sessions");
        }
        ServerSessionListReply::Refused(refusal) => {
            panic!(
                "a real server refused `server.session.list`: {}",
                refusal.message
            )
        }
    }
}

#[tokio::test]
async fn a_real_server_answers_the_typed_metadata_units() {
    let (_dir, mut client) = client_for("token").await.unwrap();

    // This Server has no registered Agent, so it refuses by target before
    // routing. The typed call and the typed refusal both survive the boundary.
    let read = client.get_session_metadata("agent-1:work").await.unwrap();
    assert!(!read.success);
    assert_eq!(read.error_kind.as_deref(), Some("not_found"));
    assert!(read.instance_id.is_none());

    let patched = client
        .patch_session_metadata(WebSessionMetadataPatchPayload {
            session_id: "agent-1:work".to_string(),
            expected_instance_id: "instance-a".to_string(),
            expected_revision: 0,
            patch: SessionMetadataPatch {
                description: Some(Some("Next step".to_string())),
                ..SessionMetadataPatch::default()
            },
        })
        .await
        .unwrap();
    assert!(!patched.success);
    assert_eq!(patched.error_kind.as_deref(), Some("not_found"));
}

/// #4860: the capture and input units decode the Server's typed refusal when
/// the Session's Agent is not registered; the refusal is a delivered reply,
/// not a transport error.
#[tokio::test]
async fn a_real_server_refuses_capture_and_input_for_an_unknown_agent() {
    let (_dir, mut client) = client_for("token").await.unwrap();

    let capture = client
        .capture_session(ClientSessionCapturePayload {
            session_id: "ghost-agent:work".to_string(),
            expected_instance_id: "instance-a".to_string(),
            mode: SessionCaptureMode::Text,
            history_lines: 0,
        })
        .await
        .expect("capture answers with a refusal");
    assert!(!capture.success);
    assert_eq!(capture.error_kind.as_deref(), Some("not_found"));
    assert!(capture.capture.is_none());

    let input = client
        .input_session(ClientSessionInputPayload {
            session_id: "ghost-agent:work".to_string(),
            expected_instance_id: "instance-a".to_string(),
            actions: vec![SessionInputAction::Key {
                key: SessionInputKey::Enter,
            }],
            take_control: false,
        })
        .await
        .expect("input answers with a refusal");
    assert!(!input.success);
    assert_eq!(input.error_kind.as_deref(), Some("not_found"));
    assert!(input.input.is_none());
}

#[tokio::test]
async fn a_real_server_answers_the_project_list() {
    let (_dir, mut client) = client_for("token").await.unwrap();

    let reply = client.project_list().await.unwrap();
    assert!(
        reply.projects.is_empty(),
        "this server has no Project declarations"
    );
    assert_eq!(reply.error, None, "an empty list is a successful read");
}

#[tokio::test]
async fn a_real_server_reports_an_unknown_project() {
    let (_dir, mut client) = client_for("token").await.unwrap();

    let reply = client
        .project_get(ProjectGetPayload {
            project_id: "project-123e4567-e89b-42d3-a456-426614174000".to_string(),
        })
        .await
        .unwrap();
    assert!(!reply.success);
    assert_eq!(reply.error_kind.as_deref(), Some("not_found"));
    assert_eq!(reply.error.as_deref(), Some("Project not found"));
}

/// A Project-context create travels as the whole typed request, not as a
/// hand-built JSON object that could silently drop a field.
#[tokio::test]
async fn a_real_server_receives_the_typed_project_session_create() {
    let (_dir, mut client) = client_for("token").await.unwrap();

    let reply = client
        .create_session_payload(ClientSessionCreatePayload {
            attempt_id: None,
            scope: None,
            agent_id: "missing-agent".to_string(),
            name: "dev".to_string(),
            working_dir: Some("/srv/project".to_string()),
            env_files: Vec::new(),
            env_selection_mode: None,
            sandbox: None,
            project_id: Some("project-123e4567-e89b-42d3-a456-426614174000".to_string()),
            managed: None,
            initial_metadata: None,
            parent: None,
            location_id: None,
            checkout: None,
        })
        .await
        .unwrap();
    assert!(!reply.success);
    assert!(
        reply
            .error
            .as_deref()
            .is_some_and(|error| error.contains("not found")),
        "{reply:?}"
    );
}

/// The Extension-tool units travel through the same typed client boundary.
#[tokio::test]
async fn a_real_server_answers_the_extension_tool_units() {
    let (_dir, mut client) = client_for("token").await.unwrap();

    let listed = client.list_mcp_tools().await.unwrap();
    assert!(
        listed.manifest.tools.is_empty(),
        "no Agent has contributed a manifest to this Server"
    );

    let reply = client
        .call_mcp_tool("missing-agent", "fixture_echo", serde_json::json!({}))
        .await
        .unwrap();
    assert!(!reply.success);
    assert!(reply.error.is_some(), "an unroutable call is a refusal");
}

/// A wrong token is refused, and the **Server's own sentence** is what travels.
///
/// Asserted against the literal the handler builds rather than against
/// "non-empty": the point of carrying `message` out to the caller is that it is
/// distinguishable, and a test that accepts any string would pass on a client
/// that invented one.
#[tokio::test]
async fn a_bad_token_is_refused_with_the_servers_own_words() {
    let (_dir, url) = start_server("the-right-token").await.unwrap();

    let error = match ClientConnection::connect(ClientConfig::new(&url, "the-wrong-token")).await {
        Ok(_) => panic!("a wrong token must not produce a connection"),
        Err(error) => error,
    };

    match error {
        ClientError::Auth { message } => assert_eq!(message, "Invalid auth token"),
        other => panic!("expected an auth error, got {other:?}"),
    }
}

/// A refused attach decodes, and carries **the Server's own reason**.
///
/// This is the test that found the contract was wrong. It was written expecting
/// a decode failure on the *shape of the reason*, and failed for a larger
/// reason: the reply would not decode at all — `missing field 'mode'` — because
/// `server.session.attach`'s contract was one flat struct demanding a `mode`
/// that a refusal has never sent. Pointing a typed consumer at the wire is what
/// surfaced it; a hand-decoding consumer cannot, because it asks for the fields
/// it happens to want and never notices the ones that are absent.
///
/// The handler was right the whole time. Only the description of it changed.
#[tokio::test]
async fn a_failed_attach_carries_the_servers_reason() {
    let (_dir, mut client) = client_for("token").await.unwrap();

    let reply = client
        .request_attach("no-such-agent:no-such-session", AttachMode::P2p)
        .await
        .expect("the server answers even to refuse");

    match reply {
        ClientSessionAttachReply::Refused(refusal) => {
            assert_eq!(refusal.status, "error");
            assert!(
                !refusal.message.is_empty(),
                "the server's reason must say something"
            );
        }
        ClientSessionAttachReply::Attached(attach) => {
            panic!("there is no such session, yet the server sent a plan: {attach:?}")
        }
    }
}

/// The `#565` MCP consumer's additional Server methods all decode the real
/// replies, including the refusal arms.
#[tokio::test]
async fn a_real_server_answers_info_force_list_rename_delete_and_preview() {
    let (_dir, mut client) = client_for("token").await.unwrap();

    let info = client.get_server_info().await.expect("info");
    assert!(!info.version.is_empty(), "the Server states its version");

    match client
        .list_sessions_with_force(None, true)
        .await
        .expect("forced list")
    {
        ServerSessionListReply::Listed(list) => {
            assert!(list.sessions.is_empty(), "no Agent has registered");
            assert!(list.stale_agents.is_empty(), "there was nothing to ask");
        }
        ServerSessionListReply::Refused(refusal) => {
            panic!("a real server refused the forced list: {}", refusal.message)
        }
    }

    match client
        .rename_agent("ghost-agent", Some("a name"))
        .await
        .expect("rename answers with a refusal")
    {
        AgentRenameReply::Refused(refusal) => {
            assert!(refusal.error.contains("not found"), "{}", refusal.error);
        }
        AgentRenameReply::Renamed(agent) => {
            panic!("there is no such Agent, yet it was renamed: {agent:?}")
        }
    }

    let deleted = client.delete_agent("ghost-agent").await.expect("delete");
    assert!(!deleted.success);
    assert!(
        deleted
            .error
            .as_deref()
            .is_some_and(|error| error.contains("not found")),
        "the Server must name the reason"
    );

    let preview = client
        .capture_session_preview("ghost-agent:work", 10)
        .await
        .expect("capture answers with a refusal");
    assert!(
        preview
            .get("error")
            .and_then(|value| value.as_str())
            .is_some(),
        "a missing Agent must be a refusal payload, not a transport error"
    );
}

/// The Server-owned ENV file methods decode the replies the real handlers
/// build: create-only, explicit overwrite, metadata listing without content,
/// and an explicit read that returns the raw file.
#[tokio::test]
async fn a_real_server_answers_env_file_crud() {
    let (_dir, mut client) = client_for("token").await.unwrap();

    let listed = client.env_list().await.expect("env list");
    assert!(
        !listed.files.iter().any(|file| file.name == "fixture.env"),
        "the fixture file must not exist before the test creates it"
    );
    assert!(listed.error.is_none(), "{:?}", listed.error);

    let create = ClientEnvWritePayload {
        name: "fixture.env".to_string(),
        source: EnvSource::Server,
        agent_id: None,
        content: "FIXTURE_VALUE=one\n".to_string(),
        overwrite: false,
        force: false,
    };
    let created = client.env_write(create.clone()).await.expect("env write");
    assert!(created.success, "{:?}", created.error);
    assert!(!created.exists);

    // The default is create-only: the second write is refused and says the
    // file already exists rather than pretending it overwrote anything.
    let refused = client.env_write(create).await.expect("create-only refusal");
    assert!(!refused.success);
    assert!(refused.exists, "the refusal must name the existing file");

    let mut replace = ClientEnvWritePayload {
        name: "fixture.env".to_string(),
        source: EnvSource::Server,
        agent_id: None,
        content: "FIXTURE_VALUE=two\n".to_string(),
        overwrite: true,
        force: false,
    };
    let replaced = client.env_write(replace.clone()).await.expect("overwrite");
    assert!(replaced.success, "{:?}", replaced.error);
    replace.content = "FIXTURE_VALUE=three\n".to_string();
    let replaced_again = client.env_write(replace).await.expect("forced overwrite");
    assert!(replaced_again.success, "{:?}", replaced_again.error);

    // Listing is metadata only; reading is the explicit operation that returns
    // the file's bytes.
    let listed = client.env_list().await.expect("env list");
    let fixture: Vec<_> = listed
        .files
        .iter()
        .filter(|file| file.name == "fixture.env")
        .collect();
    assert_eq!(fixture.len(), 1);
    assert_eq!(fixture[0].source, EnvSource::Server);
    assert_eq!(fixture[0].var_count, 1);

    let read = client
        .env_get(ClientEnvGetPayload {
            name: "fixture.env".to_string(),
            source: EnvSource::Server,
            agent_id: None,
        })
        .await
        .expect("env get");
    assert!(read.success, "{:?}", read.error);
    assert_eq!(read.content.as_deref(), Some("FIXTURE_VALUE=three\n"));
    assert_eq!(read.in_use_by.as_deref(), Some(&[][..]));

    let missing = client
        .env_get(ClientEnvGetPayload {
            name: "absent.env".to_string(),
            source: EnvSource::Server,
            agent_id: None,
        })
        .await
        .expect("missing file is a refusal payload");
    assert!(!missing.success);
    assert!(missing.content.is_none());
    assert!(missing.error.is_some(), "the refusal names the reason");

    let invalid = client
        .env_write(ClientEnvWritePayload {
            name: "../escape.env".to_string(),
            source: EnvSource::Server,
            agent_id: None,
            content: "A=1\n".to_string(),
            overwrite: true,
            force: true,
        })
        .await
        .expect("invalid name is a refusal payload");
    assert!(!invalid.success);
    assert!(invalid.error.is_some(), "the refusal names the reason");

    let deleted = client
        .env_delete(ClientEnvDeletePayload {
            name: "fixture.env".to_string(),
            source: EnvSource::Server,
            agent_id: None,
            force: false,
        })
        .await
        .expect("env delete");
    assert!(deleted.success, "{:?}", deleted.error);

    // Deleting an absent file is idempotent, matching the store's contract.
    let deleted_again = client
        .env_delete(ClientEnvDeletePayload {
            name: "fixture.env".to_string(),
            source: EnvSource::Server,
            agent_id: None,
            force: false,
        })
        .await
        .expect("idempotent env delete");
    assert!(deleted_again.success, "{:?}", deleted_again.error);

    let listed = client.env_list().await.expect("env list after delete");
    assert!(
        !listed.files.iter().any(|file| file.name == "fixture.env"),
        "the deleted file must not be listed"
    );
}

/// The three Session Environment Binding methods decode the real Server's
/// state and its structured revision conflict.
#[tokio::test]
async fn a_real_server_answers_session_env_binding_state_and_conflicts() {
    let (_dir, mut client) = client_for("token").await.unwrap();
    let session_id = "a1:absent".to_string();

    // A Session with no binding still has a state: revision 0 and no profiles.
    let state = client
        .session_env_binding_get(ClientSessionEnvBindingGetPayload {
            session_id: session_id.clone(),
        })
        .await
        .expect("binding get");
    assert!(state.success, "{:?}", state.error);
    assert!(state.refusal.is_none());
    let binding = state.binding.expect("a state is always present");
    assert_eq!(binding.session_id, session_id);
    assert_eq!(binding.desired_revision, 0);
    assert!(binding.desired_profiles.is_empty());
    assert!(
        binding
            .error
            .as_deref()
            .is_some_and(|error| error.contains("observed state")),
        "an unreachable Agent must be stated instead of implied as converged: {:?}",
        binding.error
    );

    // `set` requires a live Session. The Server's own refusal travels, and it
    // is not a revision conflict.
    let refused = client
        .session_env_binding_set(ClientSessionEnvBindingSetPayload {
            session_id: session_id.clone(),
            profiles: Vec::new(),
            expected_revision: Some(0),
        })
        .await
        .expect("binding set refusal");
    assert!(!refused.success);
    assert!(refused.refusal.is_none());
    assert!(
        refused
            .error
            .as_deref()
            .is_some_and(|error| error.contains("not found")),
        "{:?}",
        refused.error
    );

    // Reapplying an empty binding at revision 0 is a no-op; a stale revision
    // is the structured conflict the caller recovers from by re-reading.
    let noop = client
        .session_env_binding_reapply(ClientSessionEnvBindingReapplyPayload {
            session_id: session_id.clone(),
            expected_revision: Some(0),
        })
        .await
        .expect("binding reapply");
    assert!(noop.success, "{:?}", noop.error);

    let stale = client
        .session_env_binding_reapply(ClientSessionEnvBindingReapplyPayload {
            session_id: session_id.clone(),
            expected_revision: Some(3),
        })
        .await
        .expect("binding reapply conflict");
    assert!(!stale.success);
    assert_eq!(
        stale.refusal,
        Some(SessionEnvBindingRefusalKind::RevisionConflict)
    );
    assert!(
        stale
            .error
            .as_deref()
            .is_some_and(|error| error.contains("revision_conflict")),
        "{:?}",
        stale.error
    );
}

#[tokio::test]
async fn a_real_server_answers_the_agent_lifecycle_units() {
    let (_dir, mut client) = client_for("token").await.unwrap();

    match client.get_agent("ghost-agent").await.unwrap() {
        AgentGetReply::Refused(err) => {
            assert_eq!(err.code, AgentLifecycleErrorCode::NotFound);
        }
        other => panic!("expected not_found from get_agent, got {other:?}"),
    }

    match client.preview_remove_agent("ghost-agent").await.unwrap() {
        AgentRemovePreviewReply::Refused(err) => {
            assert_eq!(err.code, AgentLifecycleErrorCode::NotFound);
        }
        other => panic!("expected not_found from preview_remove_agent, got {other:?}"),
    }

    match client
        .remove_agent("ghost-agent", 1, 0, "client-cov-1")
        .await
        .unwrap()
    {
        AgentRemoveReply::Refused(err) => {
            assert_eq!(err.code, AgentLifecycleErrorCode::NotFound);
        }
        other => panic!("expected not_found from remove_agent, got {other:?}"),
    }

    match client.reenroll_agent("ghost-agent").await.unwrap() {
        AgentReenrollReply::Refused(err) => {
            assert_eq!(err.code, AgentLifecycleErrorCode::NotFound);
        }
        other => panic!("expected not_found from reenroll_agent, got {other:?}"),
    }
}
