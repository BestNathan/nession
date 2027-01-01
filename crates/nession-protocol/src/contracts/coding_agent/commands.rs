//! Unified command envelope, three-stage receipt model, and command Units for
//! the Unified Coding Agent Protocol (#5710):
//! - `agent.coding-agent.enter` v2
//! - `agent.coding-agent.submit` v2
//! - `agent.coding-agent.cancel` v2
//! - `agent.coding-agent.exit` v2
//! - `agent.coding-agent.permission.respond` v1

use serde::{Deserialize, Serialize};

use super::capabilities::CodingAgentOperation;
use super::common::{
    BindingState, CodingAgentConversationRef, CodingAgentError, CodingAgentRuntimeRef,
    CodingAgentSessionRef, CodingAgentTurnRef, ControlMode, ControlTransport,
};
use super::events::PermissionRequest;
use super::provider_id::CodingAgentProviderId;

// ── Command Envelope & Three-Stage Receipt ──────────────────────────────

/// Common fenced envelope required on every mutating coding-agent command.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandEnvelope {
    pub request_id: String,
    pub operation: CodingAgentOperation,
    pub session_ref: CodingAgentSessionRef,
    pub expected_session_instance_id: String,
    #[cfg_attr(feature = "codegen", ts(type = "string"))]
    pub provider_id: CodingAgentProviderId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_runtime_generation: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_conversation_ref: Option<CodingAgentConversationRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_turn_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_permission_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<u64>,
}

/// Stage 1 of a receipt: transport admission/ACK before native invocation.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransportAckStatus {
    Admitted,
    Rejected,
}

/// Stage 2 of a receipt: whether the native provider accepted the submission.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NativeSubmitStatus {
    NotApplicable,
    NotSent,
    Accepted,
    Rejected,
    Unknown,
}

/// Stage 3 of a receipt: observed execution outcome.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionOutcome {
    Pending,
    Succeeded,
    Failed,
    Cancelled,
    Unknown,
}

/// Durable command receipt separating transport ACK, native submission
/// acceptance, and final execution outcome (#5710 SC-03).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandReceipt {
    /// Caller-supplied operation request identifier.
    pub request_id: String,
    /// Derived idempotency key binding caller, target, and operation.
    pub idempotency_key: String,
    /// Content hash of the normalized command payload.
    pub payload_fingerprint: String,
    /// Operation recorded by this receipt.
    pub operation: CodingAgentOperation,
    /// Target Agent and Session reference.
    pub session_ref: CodingAgentSessionRef,
    /// Durable tmux Session incarnation ID observed for this command.
    pub session_instance_id: String,
    /// Observed Coding Agent runtime generation when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_generation: Option<u64>,
    /// Target conversation reference when applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_ref: Option<CodingAgentConversationRef>,
    /// Stage 1 transport admission outcome.
    pub transport_ack: TransportAckStatus,
    /// Stage 2 native provider submission outcome.
    pub native_submit: NativeSubmitStatus,
    /// Stage 3 observed execution outcome.
    pub execution_outcome: ExecutionOutcome,
    /// Whether this receipt was replayed from an earlier matching request.
    pub replayed: bool,
    /// Whether an indeterminate receipt was subsequently reconciled.
    pub reconciled: bool,
    /// Unix epoch timestamp in milliseconds when the receipt was recorded.
    pub recorded_at_ms: i64,
    /// Structured error payload when the command failed or was refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<CodingAgentError>,
}

// ── Enter (`agent.coding-agent.enter` v2) ───────────────────────────────

/// Explicit enter mode — `Resume` requires an exact conversation ref and must
/// never silently fall back to `New`.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum EnterModeV2 {
    New,
    Resume {
        conversation_ref: CodingAgentConversationRef,
    },
}

/// `agent.coding-agent.enter` / v2 request.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnterRequestV2 {
    pub contract_version: u32,
    pub agent_id: String,
    pub envelope: CommandEnvelope,
    pub mode: EnterModeV2,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_transport: Option<ControlTransport>,
}

/// `agent.coding-agent.enter` / v2 response.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnterResponseV2 {
    pub contract_version: u32,
    pub receipt: CommandReceipt,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_ref: Option<CodingAgentRuntimeRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding: Option<BindingState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_mode: Option<ControlMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_transport: Option<ControlTransport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<CodingAgentError>,
}

// ── Submit (`agent.coding-agent.submit` v2) ─────────────────────────────

/// Typed submit content block gated individually by current operation
/// availability (`submit_text`, `submit_image`, `submit_file`).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "block_kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SubmitContentBlock {
    Text {
        text: String,
    },
    Image {
        safe_ref: String,
        mime_type: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        byte_size: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        alt_text: Option<String>,
    },
    File {
        safe_ref: String,
        display_name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mime_type: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        byte_size: Option<u64>,
    },
}

/// `agent.coding-agent.submit` / v2 request.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubmitRequestV2 {
    pub contract_version: u32,
    pub agent_id: String,
    pub envelope: CommandEnvelope,
    pub blocks: Vec<SubmitContentBlock>,
}

/// `agent.coding-agent.submit` / v2 response.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubmitResponseV2 {
    pub contract_version: u32,
    pub receipt: CommandReceipt,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_ref: Option<CodingAgentConversationRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_ref: Option<CodingAgentTurnRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<CodingAgentError>,
}

// ── Cancel (`agent.coding-agent.cancel` v2) ─────────────────────────────

/// `agent.coding-agent.cancel` / v2 request (cancels only an active turn).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CancelRequestV2 {
    pub contract_version: u32,
    pub agent_id: String,
    pub envelope: CommandEnvelope,
}

/// `agent.coding-agent.cancel` / v2 response.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CancelResponseV2 {
    pub contract_version: u32,
    pub receipt: CommandReceipt,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancelled_turn_ref: Option<CodingAgentTurnRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<CodingAgentError>,
}

// ── Exit (`agent.coding-agent.exit` v2) ─────────────────────────────────

/// `agent.coding-agent.exit` / v2 request.
///
/// Exits native control without killing the owning Session (`preserve_session`
/// must be `true`; Session termination is a separate explicit operation).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExitRequestV2 {
    pub contract_version: u32,
    pub agent_id: String,
    pub envelope: CommandEnvelope,
    pub preserve_session: bool,
}

/// `agent.coding-agent.exit` / v2 response.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExitResponseV2 {
    pub contract_version: u32,
    pub receipt: CommandReceipt,
    pub session_preserved: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<CodingAgentError>,
}

// ── Permission Respond (`agent.coding-agent.permission.respond` v1) ─────

/// `agent.coding-agent.permission.respond` / v1 request.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PermissionRespondRequestV1 {
    pub contract_version: u32,
    pub agent_id: String,
    pub envelope: CommandEnvelope,
    pub permission_ref: String,
    pub choice_id: String,
}

/// `agent.coding-agent.permission.respond` / v1 response.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PermissionRespondResponseV1 {
    /// Protocol contract version (`1`).
    pub contract_version: u32,
    /// Durable idempotency receipt for this response decision.
    pub receipt: CommandReceipt,
    /// Updated permission request state, when observable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission: Option<PermissionRequest>,
    /// True when the permission request was already resolved before this call.
    pub already_resolved: bool,
    /// Structured error detail when the decision could not be applied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<CodingAgentError>,
}
