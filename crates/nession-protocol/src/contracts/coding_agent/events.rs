//! Permission request contracts, typed incremental stream events, and
//! `agent.coding-agent.events.subscribe` v1 (#5710).

use serde::{Deserialize, Serialize};

use super::capabilities::OperationCapability;
use super::common::{
    BindingState, CodingAgentConversationRef, CodingAgentSessionRef, CodingAgentTurnRef,
    RuntimeLifecycleState, SafeParameterEntry, WaitingReason,
};
use super::read_model::{MessageRecordV3, ResetReason};

// ── Permissions ─────────────────────────────────────────────────────────

/// Outcome of a permission request.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionOutcome {
    Pending,
    Resolved,
    Expired,
    Unknown,
}

/// Canonical classification of a provider-offered permission decision.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionDecisionKind {
    AllowOnce,
    AllowSession,
    AllowAlways,
    Deny,
    Abort,
    Other,
}

/// Exact provider-supported permission choice.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PermissionChoice {
    /// Stable provider-issued choice identifier passed to `permission_respond`.
    pub choice_id: String,
    /// Human-readable label describing the choice.
    pub label: String,
    /// Canonical classification of the choice action.
    pub decision_kind: PermissionDecisionKind,
    /// Whether selecting this choice may perform a destructive action.
    pub is_destructive: bool,
}

/// Structured permission request fenced to exact Session/runtime/conversation/
/// turn/revision references.
///
/// Providers whose prompt shape cannot be safely mapped into `choices` set
/// `read_only_fallback = true` and populate `native_detail_summary` so clients
/// display details read-only without synthesizing approval actions.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PermissionRequest {
    /// Stable identifier for this pending permission request.
    pub permission_ref: String,
    /// Target Agent and Session reference owning the request.
    pub session_ref: CodingAgentSessionRef,
    /// Durable tmux Session incarnation ID (`instance_id`).
    pub session_instance_id: String,
    /// Live Coding Agent runtime generation that issued the request.
    pub runtime_generation: u64,
    /// Associated conversation reference when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_ref: Option<CodingAgentConversationRef>,
    /// Associated turn reference when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_ref: Option<CodingAgentTurnRef>,
    /// Coding Agent provider identifier.
    pub provider_id: String,
    /// Provider-reported category of the gated action.
    pub action_kind: String,
    /// Human-readable summary of the gated action.
    pub action_description: String,
    /// Bounded, redacted preview of the action parameters.
    pub parameters: Vec<SafeParameterEntry>,
    /// Exact provider-supported choices that may be submitted.
    pub choices: Vec<PermissionChoice>,
    /// Monotonic revision used as `expected_revision` on respond.
    pub revision: u64,
    /// Unix epoch timestamp in milliseconds when the request was created.
    pub created_at_ms: i64,
    /// Optional Unix epoch expiration timestamp in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_ms: Option<i64>,
    /// Current lifecycle outcome of the permission request.
    pub outcome: PermissionOutcome,
    /// Choice identifier that resolved this request, when resolved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_choice_id: Option<String>,
    /// Winning `operation_request_id` when resolved by a responder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub winner_request_id: Option<String>,
    /// True when the prompt cannot be safely represented as actionable choices.
    pub read_only_fallback: bool,
    /// Optional read-only detail summary when `read_only_fallback` is true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_detail_summary: Option<String>,
}

// ── Incremental Stream Events ───────────────────────────────────────────

/// Typed payload for each monotonically ordered stream event.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event_kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CodingAgentEventPayload {
    RecordUpsert {
        record: MessageRecordV3,
    },
    RecordRetract {
        message_id: String,
        revision: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    ContentDelta {
        message_id: String,
        block_id: String,
        base_revision: u64,
        new_revision: u64,
        byte_offset: u64,
        text_delta: String,
    },
    TurnActivity {
        state: RuntimeLifecycleState,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn_ref: Option<CodingAgentTurnRef>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        waiting_reason: Option<WaitingReason>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_event_id: Option<String>,
    },
    CapabilityChanged {
        capabilities: Vec<OperationCapability>,
        generation: u64,
    },
    PermissionRequested {
        permission: Box<PermissionRequest>,
    },
    PermissionResolved {
        permission_ref: String,
        revision: u64,
        outcome: PermissionOutcome,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resolved_choice_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        winner_request_id: Option<String>,
    },
    BindingChanged {
        binding: BindingState,
        runtime_generation: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_event_id: Option<String>,
    },
    StreamReset {
        new_epoch: String,
        new_watermark_seq: u64,
        reason: ResetReason,
        requires_fresh_snapshot: bool,
    },
}

/// Envelope for one sequenced stream event within one `(epoch, seq)` scope.
///
/// `correlation_session_event_id` links lifecycle/binding transitions to
/// `#5581` without ever embedding transcript text in Session Events.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodingAgentEvent {
    pub epoch: String,
    pub seq: u64,
    pub occurred_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub correlation_session_event_id: Option<String>,
    pub payload: CodingAgentEventPayload,
}

// ── Event Subscription Unit (`agent.coding-agent.events.subscribe` v1) ──

/// Authorization-checked scope of an incremental stream subscription.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "scope_kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum EventSubscriptionScope {
    Session {
        session_ref: CodingAgentSessionRef,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        provider_id: Option<String>,
    },
    Conversation {
        conversation_ref: CodingAgentConversationRef,
    },
}

/// Action on a bounded incremental event subscription.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventSubscriptionAction {
    Subscribe,
    Renew,
    Unsubscribe,
}

/// `agent.coding-agent.events.subscribe` / v1 request.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventsSubscribeRequestV1 {
    pub contract_version: u32,
    pub agent_id: String,
    pub action: EventSubscriptionAction,
    pub scope: EventSubscriptionScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_epoch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_seq: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_buffer_events: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<String>,
}

/// `agent.coding-agent.events.subscribe` / v1 response.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventsSubscribeResponseV1 {
    pub contract_version: u32,
    pub subscription_id: String,
    pub epoch: String,
    pub watermark_seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay_cursor: Option<String>,
    pub reset_required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset_reason: Option<ResetReason>,
    pub buffered_events: Vec<CodingAgentEvent>,
    pub max_buffer_events: u32,
}
