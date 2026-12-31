//! `agent.coding-agent.cancel` / v1.

use serde::{Deserialize, Serialize};

use crate::{CancelOutcome, ConversationRef};

pub const WIRE: &str = "agent.coding-agent.cancel";

request!(CancelRequestV1, CancelArguments, {
    /// Target Agent identifier (from `nession_server_list_agents`).
    agent_id: String,
    /// Target Session (`<session_name>` or matching `<agent_id>:<session_name>` from `nession_agent_list_sessions`).
    session: String,
    /// Observed durable Session incarnation ID (`instance_id` from `nession_agent_list_sessions`).
    expected_session_instance_id: String,
    /// Registered provider ID (from `nession_coding_agent_list_providers`).
    provider_id: String,
    /// Observed live runtime instance ID (from `nession_coding_agent_status`).
    runtime_instance_id: String,
    /// Expected bound conversation reference (from `nession_coding_agent_status`). Required on bound runtimes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expected_conversation_ref: Option<ConversationRef>,
    /// Caller-supplied idempotency key for this cancellation request.
    operation_request_id: String,
    /// Optional provider-native active turn reference (from `nession_coding_agent_status`). Canonical alias accepted as `expected_turn_ref` on MCP.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expected_native_turn_ref: Option<String>,
});

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CancelResponseV1 {
    pub contract_version: u32,
    pub result: CancelOutcome,
}
