#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]
//! Non-mocked in-process Server + Agent loopback integration tests (#5885 SC-04).
//!
//! Exercises the real `WebSocketServer`, real `CommandBroker`, real
//! `ServerClient` (`core_routes!` + `ExtensionRegistry` + canonical
//! `ExtensionCommandResponse` wire framing), and real `CodingAgentEndpoint`
//! backed by a private `TempDir` tmux server — zero mocked brokers.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use nession_agent::coding_agent::{CodingAgentEndpoint, CodingAgentExtension};
use nession_agent::connection::ServerClient;
use nession_agent::extension::ExtensionRegistry;
use nession_agent::tmux::cmd::TmuxCmd;
use nession_agent::tmux::manager::SessionManager;
use nession_coding_agent::{
    Binding, CancelOutcome, CancelTarget, Completeness, ConversationRef, Discovery, EnterOutcome,
    EnterTarget, ExitOutcome, Freshness, GuardedRuntime, HistoryScope, HistoryScopeResolver,
    HistorySelector, HistorySnapshot, MessageSnapshot, ObservationSource, ProcessPresence,
    Provider, ProviderDescriptor, Refusal, RuntimeActivity, RuntimeControlMode,
    RuntimeControlTransport, RuntimeObservation, RuntimeRef, SessionRef, SubmitOutcome,
};
use nession_common::config::ServerConfig;
use nession_common::SecretString;
use nession_protocol::contracts::agent::v1::AgentMetadata;
use nession_protocol::contracts::coding_agent::capabilities::CodingAgentOperation;
use nession_protocol::contracts::coding_agent::commands::{
    CommandEnvelope, EnterModeV2, EnterRequestV2, NativeSubmitStatus, SubmitContentBlock,
    SubmitRequestV2, TransportAckStatus,
};
use nession_protocol::contracts::coding_agent::common::{CodingAgentSessionRef, ControlTransport};
use nession_protocol::contracts::coding_agent::CodingAgentProviderId;
use nession_protocol::{CommandResponseError, ContractVersion};
use nession_server::db::Database;
use nession_server::registry::AgentStatus;
use nession_server::server::agent_rpc::{
    AgentRpcError, AgentSessionCreateRequest, AgentSessionCreateSpec, CodingAgentEnterV2Spec,
    CodingAgentSubmitV2Spec,
};
use nession_server::server::WebSocketServer;

const LOOPBACK_AUTH_TOKEN: &str = "typed-rpc-5885-server-token";
const LOOPBACK_AGENT_TOKEN: &str = "typed-rpc-5885-agent-token";
const LOOPBACK_AGENT_ID: &str = "agent-typed-rpc-5885";

struct PrivateTmuxGuard {
    socket: PathBuf,
}

impl Drop for PrivateTmuxGuard {
    fn drop(&mut self) {
        let _ = TmuxCmd::new("tmux", &self.socket)
            .std()
            .arg("kill-server")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
}

struct FixedScopeResolver;

#[async_trait]
impl HistoryScopeResolver for FixedScopeResolver {
    async fn resolve(
        &self,
        agent_id: &str,
        provider_id: &str,
        _selector: HistorySelector<'_>,
    ) -> Result<HistoryScope, Refusal> {
        Ok(HistoryScope {
            agent_id: agent_id.to_string(),
            provider_id: provider_id.to_string(),
            storage_scope_id: "loopback-scope".to_string(),
        })
    }
}

#[derive(Default)]
struct FakeProviderState {
    runtime: Option<(RuntimeRef, ConversationRef)>,
    submitted_prompts: Vec<String>,
}

struct FakeCodingAgentProvider {
    provider_id: &'static str,
    state: Mutex<FakeProviderState>,
}

impl FakeCodingAgentProvider {
    fn new(provider_id: &'static str) -> Arc<Self> {
        Arc::new(Self {
            provider_id,
            state: Mutex::new(FakeProviderState::default()),
        })
    }

    fn submitted_prompts(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .submitted_prompts
            .clone()
    }
}

#[async_trait]
impl Provider for FakeCodingAgentProvider {
    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            provider_id: self.provider_id.to_string(),
            display_name: "Fake Claude".to_string(),
        }
    }

    async fn status(&self, session: &SessionRef) -> Result<Discovery, Refusal> {
        let guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some((runtime_ref, conv_ref)) = guard.runtime.as_ref() else {
            return Ok(Discovery::Absent);
        };
        if runtime_ref.target != *session {
            return Ok(Discovery::Absent);
        }
        Ok(Discovery::Present {
            observation: Box::new(RuntimeObservation {
                runtime_ref: runtime_ref.clone(),
                process: ProcessPresence::Running,
                activity: RuntimeActivity::Idle,
                waiting_reason: None,
                native_turn_ref: None,
                binding: Binding::Verified {
                    conversation_ref: conv_ref.clone(),
                },
                observed_at: Utc::now(),
                source: ObservationSource::Provider,
                freshness: Freshness::Current,
                control_mode: Some(RuntimeControlMode::NativeManaged),
                recovery_hint: None,
                control_transport: Some(RuntimeControlTransport::NativeStreamJson),
                delivery_guarantee: None,
                binding_reason: None,
                last_verified_conversation_ref: Some(conv_ref.clone()),
            }),
        })
    }

    async fn enter(&self, target: &EnterTarget) -> Result<EnterOutcome, Refusal> {
        let runtime_ref = RuntimeRef {
            target: target.session.clone(),
            session_instance_id: target.expected_session_instance_id.clone(),
            runtime_instance_id: "rt-loopback-1".to_string(),
            provider_id: self.provider_id.to_string(),
        };
        let conv_ref = ConversationRef {
            scope: HistoryScope {
                agent_id: target.session.agent_id.clone(),
                provider_id: self.provider_id.to_string(),
                storage_scope_id: "loopback-scope".to_string(),
            },
            provider_conversation_id: "conv-loopback-1".to_string(),
        };
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .runtime = Some((runtime_ref.clone(), conv_ref.clone()));
        Ok(EnterOutcome::Entered {
            runtime_ref: Box::new(runtime_ref),
            conversation_ref: Some(conv_ref),
        })
    }

    async fn submit(&self, target: &GuardedRuntime, prompt: &str) -> SubmitOutcome {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.submitted_prompts.push(prompt.to_string());
        let conv_ref = guard
            .runtime
            .as_ref()
            .map(|(_, c)| c.clone())
            .unwrap_or_else(|| ConversationRef {
                scope: HistoryScope {
                    agent_id: target.runtime_ref.target.agent_id.clone(),
                    provider_id: self.provider_id.to_string(),
                    storage_scope_id: "loopback-scope".to_string(),
                },
                provider_conversation_id: "conv-loopback-1".to_string(),
            });
        SubmitOutcome::Accepted {
            conversation_ref: conv_ref,
            native_turn_ref: Some("turn-loopback-1".to_string()),
        }
    }

    async fn cancel(&self, _target: &CancelTarget) -> Result<CancelOutcome, Refusal> {
        Ok(CancelOutcome::Confirmed)
    }

    async fn exit(&self, _target: &GuardedRuntime) -> Result<ExitOutcome, Refusal> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .runtime = None;
        Ok(ExitOutcome::Exited)
    }

    async fn conversations(&self, _scope: &HistoryScope) -> Result<HistorySnapshot, Refusal> {
        Ok(HistorySnapshot {
            generation: "gen-1".to_string(),
            completeness: Completeness::Complete,
            items: Vec::new(),
        })
    }

    async fn messages(&self, conversation: &ConversationRef) -> Result<MessageSnapshot, Refusal> {
        Ok(MessageSnapshot {
            generation: "gen-1".to_string(),
            conversation: nession_coding_agent::ConversationSummary {
                conversation_ref: conversation.clone(),
                title: None,
                cwd: None,
                created_at: None,
                last_activity_at: None,
                last_message_preview: None,
                activity: nession_coding_agent::Activity::Inactive,
            },
            items: Vec::new(),
            completeness: Completeness::Complete,
        })
    }
}

#[tokio::test]
async fn real_server_agent_loopback_create_enter_v2_submit_v2() {
    let tmp = tempfile::tempdir().expect("create isolated tempdir");
    let socket = tmp.path().join("tmux.sock");
    let _tmux_guard = PrivateTmuxGuard {
        socket: socket.clone(),
    };

    // Start real Server with isolated SQLite and image roots.
    let db_path = tmp.path().join("server.db");
    let config = ServerConfig {
        listen_address: "127.0.0.1:0".to_string(),
        tls_cert_path: String::new(),
        tls_key_path: String::new(),
        auth_token: LOOPBACK_AUTH_TOKEN.to_string(),
        heartbeat_interval_secs: 10,
        heartbeat_timeout_secs: 30,
        db_path: db_path.to_string_lossy().into_owned(),
        image_blob_dir: tmp
            .path()
            .join("images/blobs")
            .to_string_lossy()
            .into_owned(),
        image_build_dir: tmp
            .path()
            .join("images/build")
            .to_string_lossy()
            .into_owned(),
        ..Default::default()
    };
    let db = Arc::new(Database::new(db_path.to_str().unwrap()).await.unwrap());
    let mut server = WebSocketServer::new(config, db).await.unwrap();
    let server_addr = server.local_addr().unwrap();
    let agent_registry = server.agent_registry();
    let handler = server.new_connection_handler();

    let server_task = tokio::spawn(async move {
        let _ = server
            .run(nession_common::readiness::Readiness::Unwatched)
            .await;
    });

    // Build real Agent SessionManager bound to the private temp tmux socket.
    let tmux_manager = Arc::new(SessionManager::new().with_tmux(TmuxCmd::new("tmux", &socket)));
    let mutations = nession_agent::execution::mutation_scheduler();

    let provider = FakeCodingAgentProvider::new("claude");
    let endpoint = Arc::new(
        CodingAgentEndpoint::new(
            LOOPBACK_AGENT_ID,
            Arc::clone(&tmux_manager),
            Arc::clone(&mutations),
            vec![Arc::clone(&provider) as Arc<dyn Provider>],
            Arc::new(FixedScopeResolver),
        )
        .expect("compose CodingAgentEndpoint"),
    );

    let extension_registry = Arc::new(
        ExtensionRegistry::new(
            LOOPBACK_AGENT_ID,
            vec![Box::new(CodingAgentExtension(endpoint))],
            nession_agent::protocol::served_descriptors().expect("agent core descriptors"),
        )
        .expect("compose ExtensionRegistry"),
    );

    let metadata = AgentMetadata {
        tmux_version: "3.6b".to_string(),
        os_version: "macOS".to_string(),
        nession_version: "1.10.0".to_string(),
        image_tag: "test".to_string(),
        architecture: String::new(),
        os: String::new(),
        variant: None,
    };

    let client = ServerClient::new(
        format!("ws://{server_addr}"),
        LOOPBACK_AUTH_TOKEN,
        LOOPBACK_AGENT_ID,
        "loopback-host",
        "127.0.0.1",
        0,
        None,
        vec![],
        None,
        metadata,
        Arc::clone(&tmux_manager),
        tmp.path().to_string_lossy().into_owned(),
        Some(extension_registry),
        SecretString::new(LOOPBACK_AGENT_TOKEN),
        mutations,
    );
    let (agent_handle, _initial_rev) = client.connect_and_run().await.expect("agent connects");

    // Wait for real registration and manifest propagation.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(info) = agent_registry.get(LOOPBACK_AGENT_ID).await {
            if info.status == AgentStatus::Online {
                let manifest = info
                    .protocol_manifest
                    .as_ref()
                    .expect("registered manifest");
                let has_enter_v2 = manifest
                    .unit_for_wire("agent.coding-agent.enter")
                    .and_then(|id| manifest.support(id))
                    .is_some_and(|s| s.versions.contains(&ContractVersion::V2));
                let has_submit_v2 = manifest
                    .unit_for_wire("agent.coding-agent.submit")
                    .and_then(|id| manifest.support(id))
                    .is_some_and(|s| s.versions.contains(&ContractVersion::V2));
                assert!(
                    has_enter_v2 && has_submit_v2,
                    "manifest must advertise coding-agent v2"
                );
                break;
            }
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for real agent registration"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    // 1. Session Create (CoreFlat) through real broker and real Agent core_routes!.
    let session_name = "typed-rpc-5885-loop";
    let create_reply = handler
        .call_agent_typed::<AgentSessionCreateSpec>(
            LOOPBACK_AGENT_ID,
            &AgentSessionCreateRequest {
                name: session_name.to_string(),
                width: 120,
                height: 36,
                working_dir: Some(tmp.path().to_string_lossy().into_owned()),
                env_snapshots: vec![],
                binding_profiles: vec![],
                binding_revision: None,
                terminal_cols: None,
                initial_metadata: None,
                parent: None,
                persist_receipt: false,
            },
            Duration::from_secs(15),
        )
        .await
        .expect("typed session create succeeded");
    assert!(
        create_reply.success,
        "session create failed: {:?}",
        create_reply.error
    );
    let instance_id = create_reply
        .instance_id
        .expect("real tmux session must return instance_id");
    assert!(!instance_id.is_empty());

    let session_ref = CodingAgentSessionRef {
        agent_id: LOOPBACK_AGENT_ID.to_string(),
        session: session_name.to_string(),
        session_instance_id: Some(instance_id.clone()),
    };

    // 2. agent.coding-agent.enter v2 (ExtensionWrapped) through real ExtensionRegistry framing.
    let enter_reply = handler
        .call_agent_typed::<CodingAgentEnterV2Spec>(
            LOOPBACK_AGENT_ID,
            &EnterRequestV2 {
                contract_version: 2,
                agent_id: LOOPBACK_AGENT_ID.to_string(),
                envelope: CommandEnvelope {
                    request_id: "op-enter-loopback-1".to_string(),
                    operation: CodingAgentOperation::EnterNew,
                    session_ref: session_ref.clone(),
                    expected_session_instance_id: instance_id.clone(),
                    provider_id: CodingAgentProviderId::Claude,
                    expected_runtime_generation: None,
                    expected_conversation_ref: None,
                    expected_turn_ref: None,
                    expected_permission_ref: None,
                    expected_revision: None,
                },
                mode: EnterModeV2::New,
                control_transport: Some(ControlTransport::NativeStreamJson),
            },
            Duration::from_secs(15),
        )
        .await
        .expect("typed coding-agent.enter v2 succeeded over real ExtensionRegistry framing");
    assert_eq!(
        enter_reply.receipt.transport_ack,
        TransportAckStatus::Admitted
    );
    assert!(enter_reply.error.is_none(), "{enter_reply:?}");
    let runtime_ref = enter_reply.runtime_ref.expect("enter returned runtime_ref");
    assert_eq!(runtime_ref.provider_id, "claude");

    // 3. agent.coding-agent.submit v2 (ExtensionWrapped) using the real runtime_generation.
    let prompt_text = "Verify typed Agent RPC loopback #5885";
    let submit_reply = handler
        .call_agent_typed::<CodingAgentSubmitV2Spec>(
            LOOPBACK_AGENT_ID,
            &SubmitRequestV2 {
                contract_version: 2,
                agent_id: LOOPBACK_AGENT_ID.to_string(),
                envelope: CommandEnvelope {
                    request_id: "op-submit-loopback-1".to_string(),
                    operation: CodingAgentOperation::SubmitText,
                    session_ref: session_ref.clone(),
                    expected_session_instance_id: instance_id.clone(),
                    provider_id: CodingAgentProviderId::Claude,
                    expected_runtime_generation: Some(runtime_ref.runtime_generation),
                    expected_conversation_ref: None,
                    expected_turn_ref: None,
                    expected_permission_ref: None,
                    expected_revision: None,
                },
                blocks: vec![SubmitContentBlock::Text {
                    text: prompt_text.to_string(),
                }],
            },
            Duration::from_secs(15),
        )
        .await
        .expect("typed coding-agent.submit v2 succeeded over real ExtensionRegistry framing");
    assert_eq!(
        submit_reply.receipt.native_submit,
        NativeSubmitStatus::Accepted
    );
    assert!(submit_reply.error.is_none(), "{submit_reply:?}");
    assert_eq!(
        submit_reply.turn_ref.as_ref().map(|t| t.turn_id.as_str()),
        Some("turn-loopback-1")
    );
    assert_eq!(provider.submitted_prompts(), vec![prompt_text.to_string()]);

    // 4. Structured contract error object (`CodingAgentError`) inside `result.error`
    //    is preserved intact over real ExtensionRegistry wire framing.
    let bad_provider_reply = handler
        .call_agent_typed::<CodingAgentEnterV2Spec>(
            LOOPBACK_AGENT_ID,
            &EnterRequestV2 {
                contract_version: 2,
                agent_id: LOOPBACK_AGENT_ID.to_string(),
                envelope: CommandEnvelope {
                    request_id: "op-enter-bad-provider".to_string(),
                    operation: CodingAgentOperation::EnterNew,
                    session_ref: session_ref.clone(),
                    expected_session_instance_id: instance_id.clone(),
                    provider_id: CodingAgentProviderId::Codex,
                    expected_runtime_generation: None,
                    expected_conversation_ref: None,
                    expected_turn_ref: None,
                    expected_permission_ref: None,
                    expected_revision: None,
                },
                mode: EnterModeV2::New,
                control_transport: Some(ControlTransport::NativeStreamJson),
            },
            Duration::from_secs(15),
        )
        .await
        .expect("structured CodingAgentError must decode cleanly without envelope error");
    assert_eq!(
        bad_provider_reply.receipt.transport_ack,
        TransportAckStatus::Rejected
    );
    assert!(
        bad_provider_reply.error.is_some(),
        "expected structured CodingAgentError, got: {bad_provider_reply:?}"
    );

    // 5. String extension error framing (`{ error: "forbidden", available: false }`)
    //    decodes cleanly as ExtensionError (never malformed envelope).
    let err = handler
        .call_agent_typed::<CodingAgentEnterV2Spec>(
            LOOPBACK_AGENT_ID,
            &EnterRequestV2 {
                contract_version: 2,
                agent_id: "wrong-agent-owner".to_string(),
                envelope: CommandEnvelope {
                    request_id: "op-enter-wrong-owner".to_string(),
                    operation: CodingAgentOperation::EnterNew,
                    session_ref,
                    expected_session_instance_id: instance_id,
                    provider_id: CodingAgentProviderId::Claude,
                    expected_runtime_generation: None,
                    expected_conversation_ref: None,
                    expected_turn_ref: None,
                    expected_permission_ref: None,
                    expected_revision: None,
                },
                mode: EnterModeV2::New,
                control_transport: Some(ControlTransport::NativeStreamJson),
            },
            Duration::from_secs(15),
        )
        .await
        .expect_err("mismatched agent_id owner must fail with ExtensionError");
    assert!(
        matches!(
            err,
            AgentRpcError::Response(CommandResponseError::ExtensionError { ref code, .. })
            if code == "forbidden"
        ),
        "expected ExtensionError(forbidden) over real wire framing, got: {err:?}"
    );

    let _ = agent_handle.shutdown().await;
    server_task.abort();
}
