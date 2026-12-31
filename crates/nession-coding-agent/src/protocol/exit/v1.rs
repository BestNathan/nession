//! `agent.coding-agent.exit` / v1.

use serde::{Deserialize, Serialize};

use crate::{ConversationRef, ExitOutcome};

pub const WIRE: &str = "agent.coding-agent.exit";

request!(ExitRequestV1, ExitArguments, {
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
    /// Expected bound conversation reference (from `nession_coding_agent_status`). Required whenever the runtime has a verified conversation binding; omitting it on a bound runtime returns `conflict`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expected_conversation_ref: Option<ConversationRef>,
    /// Caller-supplied idempotency key for this exit request.
    operation_request_id: String,
});

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExitResponseV1 {
    pub contract_version: u32,
    pub result: ExitOutcome,
}
