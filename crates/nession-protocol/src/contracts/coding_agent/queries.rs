//! Query and readback Units for the Unified Coding Agent Protocol (#5710):
//! - `agent.coding-agent.providers` v3
//! - `agent.coding-agent.status` v2
//! - `agent.coding-agent.conversations` v3
//! - `agent.coding-agent.messages` v3
//! - `agent.coding-agent.changes` v1
//! - `agent.coding-agent.permissions` v1
//! - `agent.coding-agent.receipt` v1

use serde::{Deserialize, Serialize};

use super::capabilities::{CodingAgentOperation, OperationCapability};
use super::commands::CommandReceipt;
use super::common::{
    BindingState, CodingAgentConversationRef, CodingAgentError, CodingAgentRuntimeRef,
    CodingAgentSessionRef, CodingAgentTurnRef, ControlMode, ControlTransport, ObservationFreshness,
    RuntimeLifecycleState, WaitingReason,
};
use super::events::{CodingAgentEvent, EventSubscriptionScope, PermissionRequest};
use super::read_model::{
    ConversationCoverage, ConversationSnapshotV3, ConversationSummaryV3, ResetReason,
};

// ── Providers (`agent.coding-agent.providers` v3) ───────────────────────

/// Provider discovery metadata without provider-version gates or static
/// negotiation matrices.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderInfoV3 {
    pub provider_id: String,
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// `agent.coding-agent.providers` / v3 request.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProvidersRequestV3 {
    pub contract_version: u32,
    pub agent_id: String,
}

/// `agent.coding-agent.providers` / v3 response.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProvidersResponseV3 {
    pub contract_version: u32,
    pub providers: Vec<ProviderInfoV3>,
}

// ── Status (`agent.coding-agent.status` v2) ─────────────────────────────

/// Runtime status, verified binding, and dynamic current-action-availability
/// capabilities for one provider in an addressed Session.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeStatusEntryV2 {
    pub provider_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_ref: Option<CodingAgentRuntimeRef>,
    pub binding: BindingState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_turn: Option<CodingAgentTurnRef>,
    pub state: RuntimeLifecycleState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_reason: Option<WaitingReason>,
    pub control_mode: ControlMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_transport: Option<ControlTransport>,
    pub freshness: ObservationFreshness,
    pub observed_at_ms: i64,
    pub revision: u64,
    pub capabilities: Vec<OperationCapability>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_event_correlation_id: Option<String>,
}

/// `agent.coding-agent.status` / v2 request.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StatusRequestV2 {
    pub contract_version: u32,
    pub agent_id: String,
    pub session_ref: CodingAgentSessionRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
}

/// `agent.coding-agent.status` / v2 response.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StatusResponseV2 {
    pub contract_version: u32,
    pub session_ref: CodingAgentSessionRef,
    pub entries: Vec<RuntimeStatusEntryV2>,
    pub observed_at_ms: i64,
}

// ── Conversations (`agent.coding-agent.conversations` v3) ───────────────

/// `agent.coding-agent.conversations` / v3 request.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConversationsRequestV3 {
    pub contract_version: u32,
    pub agent_id: String,
    pub provider_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_ref: Option<CodingAgentSessionRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage_scope_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u16>,
}

/// `agent.coding-agent.conversations` / v3 response.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConversationsResponseV3 {
    pub contract_version: u32,
    pub items: Vec<ConversationSummaryV3>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    pub coverage: ConversationCoverage,
    pub source_generation: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset_reason: Option<ResetReason>,
}

// ── Messages (`agent.coding-agent.messages` v3) ─────────────────────────

/// Snapshot pagination direction.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PageDirection {
    Older,
    Newer,
    Latest,
}

/// `agent.coding-agent.messages` / v3 request.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MessagesRequestV3 {
    pub contract_version: u32,
    pub agent_id: String,
    pub conversation_ref: CodingAgentConversationRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direction: Option<PageDirection>,
}

/// `agent.coding-agent.messages` / v3 response.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MessagesResponseV3 {
    pub contract_version: u32,
    pub snapshot: ConversationSnapshotV3,
}

// ── Changes / Readback (`agent.coding-agent.changes` v1) ────────────────

/// `agent.coding-agent.changes` / v1 request.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChangesRequestV1 {
    pub contract_version: u32,
    pub agent_id: String,
    pub scope: EventSubscriptionScope,
    pub after_epoch: String,
    pub after_seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u16>,
}

/// `agent.coding-agent.changes` / v1 response.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChangesResponseV1 {
    pub contract_version: u32,
    pub epoch: String,
    pub watermark_seq: u64,
    pub events: Vec<CodingAgentEvent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    pub has_more: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset_reason: Option<ResetReason>,
    pub requires_fresh_snapshot: bool,
}

// ── Permissions (`agent.coding-agent.permissions` v1) ───────────────────

/// `agent.coding-agent.permissions` / v1 request.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PermissionsRequestV1 {
    pub contract_version: u32,
    pub agent_id: String,
    pub session_ref: CodingAgentSessionRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_generation: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_ref: Option<CodingAgentConversationRef>,
    pub include_resolved: bool,
}

/// `agent.coding-agent.permissions` / v1 response.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PermissionsResponseV1 {
    /// Protocol contract version (`1`).
    pub contract_version: u32,
    /// Matching canonical permission requests.
    pub items: Vec<PermissionRequest>,
    /// Monotonic permission ledger revision for this scope.
    pub revision: u64,
    /// Unix timestamp in milliseconds when this snapshot was observed.
    pub observed_at_ms: i64,
}

// ── Receipt Lookup (`agent.coding-agent.receipt` v1) ────────────────────

/// `agent.coding-agent.receipt` / v1 request.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReceiptLookupRequestV1 {
    pub contract_version: u32,
    pub agent_id: String,
    pub session_ref: CodingAgentSessionRef,
    /// Caller-supplied idempotency ID (distinct from the Server relay's
    /// top-level envelope `request_id` correlation field).
    pub operation_request_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation: Option<CodingAgentOperation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload_fingerprint: Option<String>,
}

/// `agent.coding-agent.receipt` / v1 response.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReceiptLookupResponseV1 {
    pub contract_version: u32,
    pub found: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt: Option<CommandReceipt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint_matched: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<CodingAgentError>,
}
