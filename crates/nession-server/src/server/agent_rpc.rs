//! Typed Server -> Agent RPC boundary (#5885).
//!
//! Every Server call site that implements [`AgentCommandSpec`] binds the wire
//! name, [`CommandResponseFraming`] (`ExtensionWrapped` vs `CoreFlat`), request
//! serialization, and response deserialization at compile time so callers never
//! guess whether to unwrap `"result"` or pass untyped `serde_json::Value`.

use std::time::Duration;

use nession_protocol::contracts::coding_agent::commands::{
    CancelRequestV2, CancelResponseV2, EnterRequestV2, EnterResponseV2, ExitRequestV2,
    ExitResponseV2, SubmitRequestV2, SubmitResponseV2,
};
use nession_protocol::contracts::coding_agent::queries::{StatusRequestV2, StatusResponseV2};
use nession_protocol::contracts::memory::v1::{
    AgentMemoryRecordMutationResponse, AgentMemoryRecordPromotePayload,
    AgentMemoryRecordResolvePayload, AgentMemoryRecordRetractPayload,
    AgentMemoryRecordRetractResponse, AgentMemoryRecordStagePayload, AgentMemoryRetrievePayload,
    AgentMemoryRetrieveResponse, AgentMemorySearchPayload, AgentMemorySearchResponse,
    AgentMemoryStatusPayload, AgentMemoryStatusResponse, AgentMemorySyncPayload,
    AgentMemorySyncResponse,
};
use nession_protocol::contracts::sandbox::v1::{SandboxActionResult, SandboxExecutionReport};
use nession_protocol::contracts::session::v1::{
    SessionCaptureMode, SessionCaptureResponse, SessionInputAction, SessionInputResponse,
    SessionMetadata, SessionRef,
};
use nession_protocol::{decode_command_response, CommandResponseError, CommandResponseFraming};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::server::handler::ConnectionHandler;

/// Compile-time specification for one Server -> Agent RPC command.
pub trait AgentCommandSpec {
    /// Wire message type sent to the Agent (must match the Protocol Unit wire).
    const WIRE: &'static str;
    /// Expected framing on the Agent's `server.agent.command-response` reply.
    const FRAMING: CommandResponseFraming;
    /// Typed request payload serialized to JSON before broker correlation.
    type Request: Serialize + Send + Sync;
    /// Typed response payload decoded from the command-response envelope.
    type Response: DeserializeOwned + Send;
}

/// Failure produced by [`ConnectionHandler::call_agent_typed`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AgentRpcError {
    #[error("Failed to serialize {command} request: {reason}")]
    SerializeRequest { command: String, reason: String },
    #[error("{0}")]
    Transport(String),
    #[error(transparent)]
    Response(#[from] CommandResponseError),
}

impl AgentRpcError {
    /// True when the error originated from a transport timeout waiting for the Agent.
    pub fn is_timeout(&self) -> bool {
        matches!(self, Self::Transport(message) if message.starts_with("Timeout"))
    }
}

impl ConnectionHandler {
    /// Send a typed request to `agent_id`, await its `server.agent.command-response`,
    /// unwrap its declared framing, and deserialize `Spec::Response`.
    pub async fn call_agent_typed<Spec: AgentCommandSpec>(
        &self,
        agent_id: &str,
        request: &Spec::Request,
        timeout: Duration,
    ) -> Result<Spec::Response, AgentRpcError> {
        let payload =
            serde_json::to_value(request).map_err(|err| AgentRpcError::SerializeRequest {
                command: Spec::WIRE.to_string(),
                reason: err.to_string(),
            })?;
        // not-protocol: generic typed RPC pass-through; concrete specs declare const WIRE
        let raw_reply = self
            .agent_command_with_timeout(agent_id, Spec::WIRE, payload, timeout)
            .await
            .map_err(AgentRpcError::Transport)?;
        decode_command_response::<Spec::Response>(Spec::WIRE, Spec::FRAMING, raw_reply)
            .map_err(AgentRpcError::Response)
    }
}

// ── Coding Agent v2 (`ExtensionWrapped`) ────────────────────────────────────

/// `agent.coding-agent.status` v2 specification.
pub struct CodingAgentStatusV2Spec;

impl AgentCommandSpec for CodingAgentStatusV2Spec {
    const WIRE: &'static str = "agent.coding-agent.status";
    const FRAMING: CommandResponseFraming = CommandResponseFraming::ExtensionWrapped;
    type Request = StatusRequestV2;
    type Response = StatusResponseV2;
}

/// `agent.coding-agent.enter` v2 specification.
pub struct CodingAgentEnterV2Spec;

impl AgentCommandSpec for CodingAgentEnterV2Spec {
    const WIRE: &'static str = "agent.coding-agent.enter";
    const FRAMING: CommandResponseFraming = CommandResponseFraming::ExtensionWrapped;
    type Request = EnterRequestV2;
    type Response = EnterResponseV2;
}

/// `agent.coding-agent.submit` v2 specification.
pub struct CodingAgentSubmitV2Spec;

impl AgentCommandSpec for CodingAgentSubmitV2Spec {
    const WIRE: &'static str = "agent.coding-agent.submit";
    const FRAMING: CommandResponseFraming = CommandResponseFraming::ExtensionWrapped;
    type Request = SubmitRequestV2;
    type Response = SubmitResponseV2;
}

/// `agent.coding-agent.cancel` v2 specification.
pub struct CodingAgentCancelV2Spec;

impl AgentCommandSpec for CodingAgentCancelV2Spec {
    const WIRE: &'static str = "agent.coding-agent.cancel";
    const FRAMING: CommandResponseFraming = CommandResponseFraming::ExtensionWrapped;
    type Request = CancelRequestV2;
    type Response = CancelResponseV2;
}

/// `agent.coding-agent.exit` v2 specification.
pub struct CodingAgentExitV2Spec;

impl AgentCommandSpec for CodingAgentExitV2Spec {
    const WIRE: &'static str = "agent.coding-agent.exit";
    const FRAMING: CommandResponseFraming = CommandResponseFraming::ExtensionWrapped;
    type Request = ExitRequestV2;
    type Response = ExitResponseV2;
}

// ── Session Create (`CoreFlat`) ─────────────────────────────────────────────

/// Request payload for [`AgentSessionCreateSpec`].
#[derive(Debug, Clone, Serialize)]
pub struct AgentSessionCreateRequest {
    pub name: String,
    pub width: u16,
    pub height: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub working_dir: Option<String>,
    #[serde(default)]
    pub env_snapshots: Vec<nession_protocol::contracts::env::v1::EnvSnapshot>,
    #[serde(default)]
    pub binding_profiles: Vec<nession_protocol::contracts::env::v1::SessionEnvProfile>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub binding_revision: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub terminal_cols: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub initial_metadata: Option<nession_protocol::contracts::session::v1::SessionInitialMetadata>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<SessionRef>,
    #[serde(default)]
    pub persist_receipt: bool,
}

/// Flat core response payload returned by `agent.session.create`.
#[derive(Debug, Clone, Deserialize)]
pub struct AgentSessionCreateReply {
    #[serde(default)]
    pub success: bool,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub session_name: Option<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default)]
    pub sandbox: Option<SandboxExecutionReport>,
    #[serde(default)]
    pub instance_id: Option<String>,
    #[serde(default)]
    pub metadata: Option<SessionMetadata>,
    #[serde(default)]
    pub parent: Option<SessionRef>,
}

/// `agent.session.create` v1 specification.
pub struct AgentSessionCreateSpec;

impl AgentCommandSpec for AgentSessionCreateSpec {
    const WIRE: &'static str = "agent.session.create";
    const FRAMING: CommandResponseFraming = CommandResponseFraming::CoreFlat;
    type Request = AgentSessionCreateRequest;
    type Response = AgentSessionCreateReply;
}

// ── Sandbox (`CoreFlat`) ────────────────────────────────────────────────────

/// Request payload for [`AgentSandboxContextSpec`].
#[derive(Debug, Clone, Serialize)]
pub struct AgentSandboxContextRequest {
    pub session_name: String,
    pub cache_digests: Vec<String>,
}

/// Flat core response payload returned by `agent.session.sandbox.context`.
///
/// Nested `context`, `cache_statuses`, and `cache_observations` stay as raw
/// optional values so the caller preserves its exact per-field validation
/// refusal messages.
#[derive(Debug, Clone, Deserialize)]
pub struct AgentSandboxContextReply {
    #[serde(default)]
    pub success: bool,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub context: Option<Value>,
    #[serde(default)]
    pub cache_statuses: Option<Value>,
    #[serde(default)]
    pub cache_observations: Option<Value>,
}

/// `agent.session.sandbox.context` v1 specification.
pub struct AgentSandboxContextSpec;

impl AgentCommandSpec for AgentSandboxContextSpec {
    const WIRE: &'static str = "agent.session.sandbox.context";
    const FRAMING: CommandResponseFraming = CommandResponseFraming::CoreFlat;
    type Request = AgentSandboxContextRequest;
    type Response = AgentSandboxContextReply;
}

/// Flat core response payload shared by `agent.session.sandbox.focus` and
/// `agent.session.sandbox.return-to-native`.
///
/// Note that these core handlers embed `result: SandboxActionResult` as a
/// top-level field alongside `success` and `error` rather than using
/// `ExtensionCommandResponse`.
#[derive(Debug, Clone, Deserialize)]
pub struct AgentSandboxActionReply {
    #[serde(default)]
    pub success: bool,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub result: Option<SandboxActionResult>,
}

/// Request payload for [`AgentSandboxFocusSpec`].
#[derive(Debug, Clone, Serialize)]
pub struct AgentSandboxFocusRequest {
    pub session_name: String,
    pub pane_id: String,
}

/// `agent.session.sandbox.focus` v1 specification.
pub struct AgentSandboxFocusSpec;

impl AgentCommandSpec for AgentSandboxFocusSpec {
    const WIRE: &'static str = "agent.session.sandbox.focus";
    const FRAMING: CommandResponseFraming = CommandResponseFraming::CoreFlat;
    type Request = AgentSandboxFocusRequest;
    type Response = AgentSandboxActionReply;
}

/// Request payload for [`AgentSandboxReturnToNativeSpec`].
#[derive(Debug, Clone, Serialize)]
pub struct AgentSandboxReturnToNativeRequest {
    pub session_name: String,
}

/// `agent.session.sandbox.return-to-native` v1 specification.
pub struct AgentSandboxReturnToNativeSpec;

impl AgentCommandSpec for AgentSandboxReturnToNativeSpec {
    const WIRE: &'static str = "agent.session.sandbox.return-to-native";
    const FRAMING: CommandResponseFraming = CommandResponseFraming::CoreFlat;
    type Request = AgentSandboxReturnToNativeRequest;
    type Response = AgentSandboxActionReply;
}

// ── Session Capture & Input Relay (`CoreFlat`) ──────────────────────────────

/// Request payload for [`AgentSessionCaptureSpec`].
#[derive(Debug, Clone, Serialize)]
pub struct AgentSessionCaptureRequest {
    pub name: String,
    pub expected_instance_id: String,
    pub mode: SessionCaptureMode,
    pub history_lines: u32,
}

/// Flat core response payload returned by `agent.session.capture`.
#[derive(Debug, Clone, Deserialize)]
pub struct AgentSessionCaptureReply {
    #[serde(default)]
    pub success: bool,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub error_kind: Option<String>,
    #[serde(default)]
    pub capture: Option<SessionCaptureResponse>,
}

/// `agent.session.capture` v1 specification.
pub struct AgentSessionCaptureSpec;

impl AgentCommandSpec for AgentSessionCaptureSpec {
    const WIRE: &'static str = "agent.session.capture";
    const FRAMING: CommandResponseFraming = CommandResponseFraming::CoreFlat;
    type Request = AgentSessionCaptureRequest;
    type Response = AgentSessionCaptureReply;
}

/// Request payload for [`AgentSessionInputSpec`].
#[derive(Debug, Clone, Serialize)]
pub struct AgentSessionInputRequest {
    pub name: String,
    pub expected_instance_id: String,
    pub actions: Vec<SessionInputAction>,
    pub take_control: bool,
}

/// Flat core response payload returned by `agent.session.input`.
#[derive(Debug, Clone, Deserialize)]
pub struct AgentSessionInputReply {
    #[serde(default)]
    pub success: bool,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub error_kind: Option<String>,
    #[serde(default)]
    pub input: Option<SessionInputResponse>,
}

/// `agent.session.input` v1 specification.
pub struct AgentSessionInputSpec;

impl AgentCommandSpec for AgentSessionInputSpec {
    const WIRE: &'static str = "agent.session.input";
    const FRAMING: CommandResponseFraming = CommandResponseFraming::CoreFlat;
    type Request = AgentSessionInputRequest;
    type Response = AgentSessionInputReply;
}

// ── Memory Runtime P2a (`ExtensionWrapped`, #5893) ──────────────────────────

/// `agent.memory.status` v1 specification.
pub struct AgentMemoryStatusSpec;

impl AgentCommandSpec for AgentMemoryStatusSpec {
    const WIRE: &'static str = "agent.memory.status";
    const FRAMING: CommandResponseFraming = CommandResponseFraming::ExtensionWrapped;
    type Request = AgentMemoryStatusPayload;
    type Response = AgentMemoryStatusResponse;
}

/// `agent.memory.sync` v1 specification.
pub struct AgentMemorySyncSpec;

impl AgentCommandSpec for AgentMemorySyncSpec {
    const WIRE: &'static str = "agent.memory.sync";
    const FRAMING: CommandResponseFraming = CommandResponseFraming::ExtensionWrapped;
    type Request = AgentMemorySyncPayload;
    type Response = AgentMemorySyncResponse;
}

/// `agent.memory.search` v1 specification.
pub struct AgentMemorySearchSpec;

impl AgentCommandSpec for AgentMemorySearchSpec {
    const WIRE: &'static str = "agent.memory.search";
    const FRAMING: CommandResponseFraming = CommandResponseFraming::ExtensionWrapped;
    type Request = AgentMemorySearchPayload;
    type Response = AgentMemorySearchResponse;
}

/// `agent.memory.retrieve` v1 specification.
pub struct AgentMemoryRetrieveSpec;

impl AgentCommandSpec for AgentMemoryRetrieveSpec {
    const WIRE: &'static str = "agent.memory.retrieve";
    const FRAMING: CommandResponseFraming = CommandResponseFraming::ExtensionWrapped;
    type Request = AgentMemoryRetrievePayload;
    type Response = AgentMemoryRetrieveResponse;
}

// ── Memory Runtime P2b (`ExtensionWrapped`, #5894) ──────────────────────────

/// `agent.memory.record.stage` v1 specification.
pub struct AgentMemoryRecordStageSpec;

impl AgentCommandSpec for AgentMemoryRecordStageSpec {
    const WIRE: &'static str = "agent.memory.record.stage";
    const FRAMING: CommandResponseFraming = CommandResponseFraming::ExtensionWrapped;
    type Request = AgentMemoryRecordStagePayload;
    type Response = AgentMemoryRecordMutationResponse;
}

/// `agent.memory.record.promote` v1 specification.
pub struct AgentMemoryRecordPromoteSpec;

impl AgentCommandSpec for AgentMemoryRecordPromoteSpec {
    const WIRE: &'static str = "agent.memory.record.promote";
    const FRAMING: CommandResponseFraming = CommandResponseFraming::ExtensionWrapped;
    type Request = AgentMemoryRecordPromotePayload;
    type Response = AgentMemoryRecordMutationResponse;
}

/// `agent.memory.record.resolve` v1 specification.
pub struct AgentMemoryRecordResolveSpec;

impl AgentCommandSpec for AgentMemoryRecordResolveSpec {
    const WIRE: &'static str = "agent.memory.record.resolve";
    const FRAMING: CommandResponseFraming = CommandResponseFraming::ExtensionWrapped;
    type Request = AgentMemoryRecordResolvePayload;
    type Response = AgentMemoryRecordMutationResponse;
}

/// `agent.memory.record.retract` v1 specification.
pub struct AgentMemoryRecordRetractSpec;

impl AgentCommandSpec for AgentMemoryRecordRetractSpec {
    const WIRE: &'static str = "agent.memory.record.retract";
    const FRAMING: CommandResponseFraming = CommandResponseFraming::ExtensionWrapped;
    type Request = AgentMemoryRecordRetractPayload;
    type Response = AgentMemoryRecordRetractResponse;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use nession_protocol::contracts::coding_agent::capabilities::CodingAgentOperation;
    use nession_protocol::contracts::coding_agent::commands::{
        CommandEnvelope, CommandReceipt, EnterModeV2, ExecutionOutcome, NativeSubmitStatus,
        SubmitContentBlock, TransportAckStatus,
    };
    use nession_protocol::contracts::coding_agent::common::{
        CodingAgentRuntimeRef, CodingAgentSessionRef, CodingAgentTurnRef, ControlMode,
        ControlTransport, TurnRefProvenance,
    };
    use nession_protocol::contracts::coding_agent::CodingAgentProviderId;
    use nession_protocol::contracts::sandbox::v1::SandboxActionErrorKind;
    use nession_protocol::{
        encode_core_command_response, encode_extension_command_response,
        encode_extension_error_result,
    };
    use serde_json::json;

    use crate::db::Database;
    use crate::env::EnvService;
    use crate::image::ImageManager;
    use crate::registry::{AgentRegistry, SessionRegistry};
    use crate::sandbox_policy::SandboxPolicyCatalog;
    use crate::server::client_registry::ClientRegistry;
    use crate::server::command_broker::CommandBroker;
    use crate::server::handler::{ConnectionHandlerConfig, ConnectionHandlerDeps};
    use crate::server::outbound::{OutboundReceiver, WsMessageSender};
    use crate::server::web_client_registry::WebClientRegistry;
    use nession_runtime::frame::WsFrame;

    async fn test_handler_with_agent(
        agent_id: &str,
    ) -> (
        ConnectionHandler,
        Arc<CommandBroker>,
        OutboundReceiver,
        tempfile::TempDir,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(Database::new(":memory:").await.unwrap());
        let image_manager = Arc::new(
            ImageManager::unavailable(Arc::clone(&db), dir.path().join("images"))
                .expect("test image manager"),
        );
        let broker = Arc::new(CommandBroker::new());
        let (sender, rx) = WsMessageSender::new();
        let gen = broker.new_connection_generation();
        broker.claim_agent(agent_id, gen, sender).await;
        let handler = ConnectionHandler::new(
            ConnectionHandlerDeps {
                agent_registry: Arc::new(AgentRegistry::new(60, Arc::clone(&db))),
                session_registry: Arc::new(SessionRegistry::new(Arc::clone(&db))),
                command_broker: Arc::clone(&broker),
                client_registry: Arc::new(ClientRegistry::new()),
                web_client_registry: Arc::new(WebClientRegistry::new()),
                env_service: EnvService::new(Arc::clone(&db)),
                image_manager,
                db: Arc::clone(&db),
                extension_tools: None,
                sandbox_policies: Arc::new(SandboxPolicyCatalog::empty()),
                agy_accounts: Arc::new(crate::agy_accounts::AgyAccountService::new(
                    Arc::clone(&db),
                    Arc::new(crate::agy_accounts::AgyMasterKey::from_bytes_for_test(
                        [0x42; 32],
                    )),
                )),
            },
            ConnectionHandlerConfig {
                server_auth: nession_protocol::TokenVerifier::disabled(),
                heartbeat_interval_secs: 10,
                terminal_cols: nession_common::config::DEFAULT_TERMINAL_COLS,
                terminal_web_font_size: nession_common::config::DEFAULT_TERMINAL_WEB_FONT_SIZE,
                mcp_enabled: false,
                mcp_path: "/mcp".into(),
            },
        );
        (handler, broker, rx, dir)
    }

    fn sample_enter_request() -> EnterRequestV2 {
        EnterRequestV2 {
            contract_version: 2,
            agent_id: "agent-1".into(),
            envelope: CommandEnvelope {
                request_id: "op-enter-1".into(),
                operation: CodingAgentOperation::EnterNew,
                session_ref: CodingAgentSessionRef {
                    agent_id: "agent-1".into(),
                    session: "wrk-1".into(),
                    session_instance_id: Some("inst-1".into()),
                },
                expected_session_instance_id: "inst-1".into(),
                provider_id: CodingAgentProviderId::Claude,
                expected_runtime_generation: None,
                expected_conversation_ref: None,
                expected_turn_ref: None,
                expected_permission_ref: None,
                expected_revision: None,
            },
            mode: EnterModeV2::New,
            control_transport: Some(ControlTransport::NativeStreamJson),
        }
    }

    fn sample_enter_response(req_id: &str) -> EnterResponseV2 {
        EnterResponseV2 {
            contract_version: 2,
            receipt: CommandReceipt {
                request_id: req_id.into(),
                idempotency_key: "idem-1".into(),
                payload_fingerprint: "fp".into(),
                operation: CodingAgentOperation::EnterNew,
                session_ref: CodingAgentSessionRef {
                    agent_id: "agent-1".into(),
                    session: "wrk-1".into(),
                    session_instance_id: Some("inst-1".into()),
                },
                session_instance_id: "inst-1".into(),
                runtime_generation: Some(3),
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
                    session: "wrk-1".into(),
                    session_instance_id: Some("inst-1".into()),
                },
                session_instance_id: "inst-1".into(),
                runtime_instance_id: "rt-1".into(),
                runtime_generation: 3,
                provider_id: "claude".into(),
            }),
            binding: None,
            control_mode: Some(ControlMode::NativeManaged),
            control_transport: Some(ControlTransport::NativeStreamJson),
            error: None,
        }
    }

    fn sample_submit_request() -> SubmitRequestV2 {
        SubmitRequestV2 {
            contract_version: 2,
            agent_id: "agent-1".into(),
            envelope: CommandEnvelope {
                request_id: "op-submit-1".into(),
                operation: CodingAgentOperation::SubmitText,
                session_ref: CodingAgentSessionRef {
                    agent_id: "agent-1".into(),
                    session: "wrk-1".into(),
                    session_instance_id: Some("inst-1".into()),
                },
                expected_session_instance_id: "inst-1".into(),
                provider_id: CodingAgentProviderId::Claude,
                expected_runtime_generation: Some(3),
                expected_conversation_ref: None,
                expected_turn_ref: None,
                expected_permission_ref: None,
                expected_revision: None,
            },
            blocks: vec![SubmitContentBlock::Text {
                text: "hello".into(),
            }],
        }
    }

    async fn next_request_id(rx: &mut OutboundReceiver, expected_wire: &str) -> String {
        let frame = rx.recv().await.expect("expected outbound frame");
        let WsFrame::Text(raw) = frame.message else {
            panic!("expected text frame");
        };
        let msg: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(msg["msg_type"], expected_wire);
        msg["payload"]["request_id"].as_str().unwrap().to_string()
    }

    #[tokio::test]
    async fn call_agent_typed_extension_wrapped_round_trips_enter_and_submit() {
        let (handler, broker, mut rx, _dir) = test_handler_with_agent("agent-1").await;

        let enter_req = sample_enter_request();
        let enter_fut = handler.call_agent_typed::<CodingAgentEnterV2Spec>(
            "agent-1",
            &enter_req,
            Duration::from_secs(5),
        );
        let broker_enter = Arc::clone(&broker);
        let reply_fut = async move {
            let req_id = next_request_id(&mut rx, "agent.coding-agent.enter").await;
            let payload = encode_extension_command_response(
                &req_id,
                "agent.coding-agent.enter",
                sample_enter_response(&req_id),
            )
            .unwrap();
            broker_enter
                .resolve_command("agent-1", &req_id, payload)
                .await;
            rx
        };
        let (enter_res, mut rx) = tokio::join!(enter_fut, reply_fut);
        let enter = enter_res.unwrap();
        assert_eq!(enter.receipt.transport_ack, TransportAckStatus::Admitted);
        assert_eq!(enter.runtime_ref.unwrap().runtime_generation, 3);

        let submit_req = sample_submit_request();
        let submit_fut = handler.call_agent_typed::<CodingAgentSubmitV2Spec>(
            "agent-1",
            &submit_req,
            Duration::from_secs(5),
        );
        let reply_fut = async move {
            let req_id = next_request_id(&mut rx, "agent.coding-agent.submit").await;
            let payload = encode_extension_command_response(
                &req_id,
                "agent.coding-agent.submit",
                nession_protocol::contracts::coding_agent::commands::SubmitResponseV2 {
                    contract_version: 2,
                    receipt: CommandReceipt {
                        request_id: req_id.clone(),
                        idempotency_key: "idem-2".into(),
                        payload_fingerprint: "fp".into(),
                        operation: CodingAgentOperation::SubmitText,
                        session_ref: CodingAgentSessionRef {
                            agent_id: "agent-1".into(),
                            session: "wrk-1".into(),
                            session_instance_id: Some("inst-1".into()),
                        },
                        session_instance_id: "inst-1".into(),
                        runtime_generation: Some(3),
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
                        turn_id: "turn-1".into(),
                        provenance: TurnRefProvenance::Native,
                    }),
                    error: None,
                },
            )
            .unwrap();
            broker.resolve_command("agent-1", &req_id, payload).await;
        };
        let (submit_res, ()) = tokio::join!(submit_fut, reply_fut);
        let submit = submit_res.unwrap();
        assert_eq!(submit.receipt.native_submit, NativeSubmitStatus::Accepted);
        assert_eq!(submit.turn_ref.unwrap().turn_id, "turn-1");
    }

    #[tokio::test]
    async fn call_agent_typed_rejects_unwrapped_bare_extension_reply_and_classifies_errors() {
        let (handler, broker, mut rx, _dir) = test_handler_with_agent("agent-1").await;

        // 1. Bare unwrapped EnterResponseV2 fails closed as MalformedEnvelope.
        let req = sample_enter_request();
        let fut = handler.call_agent_typed::<CodingAgentEnterV2Spec>(
            "agent-1",
            &req,
            Duration::from_secs(5),
        );
        let broker_c = Arc::clone(&broker);
        let reply = async move {
            let req_id = next_request_id(&mut rx, "agent.coding-agent.enter").await;
            let bare = serde_json::to_value(sample_enter_response(&req_id)).unwrap();
            broker_c.resolve_command("agent-1", &req_id, bare).await;
            rx
        };
        let (res, mut rx) = tokio::join!(fut, reply);
        assert!(matches!(
            res.unwrap_err(),
            AgentRpcError::Response(CommandResponseError::MalformedEnvelope { .. })
        ));

        // 2. String extension error inside `result.error` maps to ExtensionError.
        let fut = handler.call_agent_typed::<CodingAgentEnterV2Spec>(
            "agent-1",
            &req,
            Duration::from_secs(5),
        );
        let broker_c = Arc::clone(&broker);
        let reply = async move {
            let req_id = next_request_id(&mut rx, "agent.coding-agent.enter").await;
            let payload = encode_extension_command_response(
                &req_id,
                "agent.coding-agent.enter",
                encode_extension_error_result("provider unavailable"),
            )
            .unwrap();
            broker_c.resolve_command("agent-1", &req_id, payload).await;
            rx
        };
        let (res, mut rx) = tokio::join!(fut, reply);
        assert!(matches!(
            res.unwrap_err(),
            AgentRpcError::Response(CommandResponseError::ExtensionError { ref code, .. })
            if code == "provider unavailable"
        ));

        // 3. Top-level refusal maps to AgentRefused.
        let fut = handler.call_agent_typed::<CodingAgentEnterV2Spec>(
            "agent-1",
            &req,
            Duration::from_secs(5),
        );
        let reply = async move {
            let req_id = next_request_id(&mut rx, "agent.coding-agent.enter").await;
            broker
                .resolve_command(
                    "agent-1",
                    &req_id,
                    json!({ "success": false, "error": "contract_not_supported" }),
                )
                .await;
            rx
        };
        let (res, _rx) = tokio::join!(fut, reply);
        assert!(matches!(
            res.unwrap_err(),
            AgentRpcError::Response(CommandResponseError::AgentRefused { ref code, .. })
            if code == "contract_not_supported"
        ));
    }

    #[tokio::test]
    async fn call_agent_typed_core_flat_round_trips_focus_and_timeout() {
        let (handler, broker, mut rx, _dir) = test_handler_with_agent("agent-1").await;

        let req = AgentSandboxFocusRequest {
            session_name: "s1".into(),
            pane_id: "%2".into(),
        };
        let fut = handler.call_agent_typed::<AgentSandboxFocusSpec>(
            "agent-1",
            &req,
            Duration::from_secs(5),
        );
        let broker_c = Arc::clone(&broker);
        let reply = async move {
            let req_id = next_request_id(&mut rx, "agent.session.sandbox.focus").await;
            let payload = encode_core_command_response(
                &req_id,
                "agent.session.sandbox.focus",
                &json!({
                    "success": true,
                    "result": {
                        "success": true,
                        "error_kind": null,
                        "error": null,
                    }
                }),
            )
            .unwrap();
            broker_c.resolve_command("agent-1", &req_id, payload).await;
            rx
        };
        let (res, mut rx) = tokio::join!(fut, reply);
        let body = res.unwrap();
        assert!(body.success);
        assert!(body.result.unwrap().success);

        // Domain refusal inside CoreFlat.
        let fut = handler.call_agent_typed::<AgentSandboxFocusSpec>(
            "agent-1",
            &req,
            Duration::from_secs(5),
        );
        let reply = async move {
            let req_id = next_request_id(&mut rx, "agent.session.sandbox.focus").await;
            let payload = encode_core_command_response(
                &req_id,
                "agent.session.sandbox.focus",
                &json!({
                    "success": true,
                    "result": {
                        "success": false,
                        "error_kind": SandboxActionErrorKind::Failed,
                        "error": "pane missing",
                    }
                }),
            )
            .unwrap();
            broker.resolve_command("agent-1", &req_id, payload).await;
            rx
        };
        let (res, _rx) = tokio::join!(fut, reply);
        let body = res.unwrap();
        assert_eq!(body.result.unwrap().error.as_deref(), Some("pane missing"));

        // Timeout reports AgentRpcError::Transport and is_timeout() == true.
        let err = handler
            .call_agent_typed::<AgentSandboxFocusSpec>("agent-1", &req, Duration::from_millis(20))
            .await
            .unwrap_err();
        assert!(err.is_timeout());
    }

    #[test]
    fn memory_specs_round_trip_canonical_extension_envelope() {
        use nession_protocol::contracts::memory::v1::{
            AgentMemoryError, MemoryBatchOutcomeKind, MemoryRetrievalCoverageDto,
            MemorySyncStatsSummary,
        };

        let status = AgentMemoryStatusResponse {
            enabled: false,
            agent_id: "agent-1".into(),
            target_ref: "refs/memory/nodes/agent-1".into(),
            background_task_running: false,
            sqlite_opened: false,
            batch_interval_secs: 3600,
            storage_root: "/tmp/memory".into(),
            checkpoints_db_path: "/tmp/memory/checkpoints.sqlite".into(),
            fts_db_path: "/tmp/memory/fts.sqlite".into(),
            total_sync_runs: 0,
            last_sync_at: None,
            last_batch_outcome: None,
            last_commit_oid: None,
            last_fts_rebuild: None,
            last_error: None,
        };
        let wire =
            encode_extension_command_response("req-m1", AgentMemoryStatusSpec::WIRE, &status)
                .unwrap();
        let decoded: AgentMemoryStatusResponse = decode_command_response(
            AgentMemoryStatusSpec::WIRE,
            AgentMemoryStatusSpec::FRAMING,
            wire,
        )
        .unwrap();
        assert_eq!(decoded, status);

        let sync = AgentMemorySyncResponse {
            ok: false,
            enabled: true,
            batch_outcome: MemoryBatchOutcomeKind::SkippedNoOp,
            target_ref: "refs/memory/nodes/agent-1".into(),
            commit_oid: None,
            entries_written: 0,
            stats: MemorySyncStatsSummary::default(),
            fts_rebuild: None,
            error: Some(AgentMemoryError::new("credential_denied", "offline")),
        };
        let wire =
            encode_extension_command_response("req-m2", AgentMemorySyncSpec::WIRE, &sync).unwrap();
        let decoded: AgentMemorySyncResponse = decode_command_response(
            AgentMemorySyncSpec::WIRE,
            AgentMemorySyncSpec::FRAMING,
            wire,
        )
        .unwrap();
        assert_eq!(decoded, sync);

        let search = AgentMemorySearchResponse {
            ok: true,
            enabled: true,
            hits: Vec::new(),
            rebuild: None,
            error: None,
        };
        let wire =
            encode_extension_command_response("req-m3", AgentMemorySearchSpec::WIRE, &search)
                .unwrap();
        let decoded: AgentMemorySearchResponse = decode_command_response(
            AgentMemorySearchSpec::WIRE,
            AgentMemorySearchSpec::FRAMING,
            wire,
        )
        .unwrap();
        assert_eq!(decoded, search);

        let retrieve = AgentMemoryRetrieveResponse {
            ok: true,
            enabled: true,
            curated_records: Vec::new(),
            hot_conversations: Vec::new(),
            cold_archive_omitted: Vec::new(),
            coverage: MemoryRetrievalCoverageDto::default(),
            cold_fetch_result: None,
            error: None,
        };
        let wire =
            encode_extension_command_response("req-m4", AgentMemoryRetrieveSpec::WIRE, &retrieve)
                .unwrap();
        let decoded: AgentMemoryRetrieveResponse = decode_command_response(
            AgentMemoryRetrieveSpec::WIRE,
            AgentMemoryRetrieveSpec::FRAMING,
            wire,
        )
        .unwrap();
        assert_eq!(decoded, retrieve);
    }

    #[tokio::test]
    async fn call_agent_typed_extension_wrapped_round_trips_status_v2() {
        use nession_protocol::contracts::coding_agent::common::{
            BindingState, ObservationFreshness, RuntimeLifecycleState,
        };
        use nession_protocol::contracts::coding_agent::queries::RuntimeStatusEntryV2;

        let (handler, broker, mut rx, _dir) = test_handler_with_agent("agent-1").await;
        let req = StatusRequestV2 {
            contract_version: 2,
            agent_id: "agent-1".into(),
            session_ref: CodingAgentSessionRef {
                agent_id: "agent-1".into(),
                session: "wrk-1".into(),
                session_instance_id: Some("inst-1".into()),
            },
            provider_id: Some("agy".into()),
        };
        let fut = handler.call_agent_typed::<CodingAgentStatusV2Spec>(
            "agent-1",
            &req,
            Duration::from_secs(5),
        );
        let reply = async move {
            let req_id = next_request_id(&mut rx, "agent.coding-agent.status").await;
            let payload = encode_extension_command_response(
                &req_id,
                "agent.coding-agent.status",
                StatusResponseV2 {
                    contract_version: 2,
                    session_ref: CodingAgentSessionRef {
                        agent_id: "agent-1".into(),
                        session: "wrk-1".into(),
                        session_instance_id: Some("inst-1".into()),
                    },
                    entries: vec![RuntimeStatusEntryV2 {
                        provider_id: "agy".into(),
                        runtime_ref: Some(CodingAgentRuntimeRef {
                            session_ref: CodingAgentSessionRef {
                                agent_id: "agent-1".into(),
                                session: "wrk-1".into(),
                                session_instance_id: Some("inst-1".into()),
                            },
                            session_instance_id: "inst-1".into(),
                            runtime_instance_id: "rt-agy-1".into(),
                            runtime_generation: 4,
                            provider_id: "agy".into(),
                        }),
                        binding: BindingState::Unbound {
                            reason: Some("pending_handshake".into()),
                        },
                        active_turn: None,
                        state: RuntimeLifecycleState::WaitingInput,
                        waiting_reason: None,
                        control_mode: ControlMode::NativeManaged,
                        control_transport: Some(ControlTransport::NativeAcp),
                        freshness: ObservationFreshness::Current,
                        observed_at_ms: 42,
                        revision: 1,
                        capabilities: Vec::new(),
                        session_event_correlation_id: None,
                    }],
                    observed_at_ms: 42,
                },
            )
            .unwrap();
            broker.resolve_command("agent-1", &req_id, payload).await;
        };
        let (res, ()) = tokio::join!(fut, reply);
        let status = res.unwrap();
        assert_eq!(status.contract_version, 2);
        assert_eq!(status.entries.len(), 1);
        assert_eq!(status.entries[0].provider_id, "agy");
        assert_eq!(status.entries[0].state, RuntimeLifecycleState::WaitingInput);
        assert_eq!(
            status.entries[0]
                .runtime_ref
                .as_ref()
                .unwrap()
                .runtime_generation,
            4
        );
    }
}
