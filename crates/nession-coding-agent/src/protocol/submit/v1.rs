//! `agent.coding-agent.submit` / v1.

use serde::{Deserialize, Serialize};

use crate::{ConversationRef, SubmitOutcome};

pub const WIRE: &str = "agent.coding-agent.submit";

request!(SubmitRequestV1, SubmitArguments, {
    /// Target Agent identifier (from `nession_server_list_agents`).
    agent_id: String,
    /// Target Session (`<session_name>` or matching `<agent_id>:<session_name>` from `nession_agent_list_sessions`).
    session: String,
    /// Observed durable Session incarnation ID (`instance_id` from `nession_agent_list_sessions`).
    expected_session_instance_id: String,
    /// Registered provider ID (from `nession_coding_agent_list_providers`).
    provider_id: String,
    /// Observed live runtime instance ID (from `nession_coding_agent_status` or `nession_coding_agent_enter`).
    runtime_instance_id: String,
    /// Expected bound conversation reference (from `nession_coding_agent_status`). Omit or pass `null` strictly on fresh unbound (`pre_first_turn`) runtimes; required on bound runtimes to prevent cross-conversation sends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expected_conversation_ref: Option<ConversationRef>,
    /// Caller-supplied idempotency key (1..=128 bytes); replay verbatim when reconciling an uncertain or already-accepted outcome (never duplicates delivery).
    operation_request_id: String,
    /// Prompt text to submit to the verified idle runtime. On `managed_pty`, printable UTF-8 plus `\\n`, `\\r\\n`, and `\\t` are delivered atomically via validated bracketed paste; NUL, ESC, bare CR, DEL, other C0/C1 controls, and payloads over the 16384-byte encoded budget fail closed with `field: \"prompt\"`.
    prompt: String,
});

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SubmitResponseV1 {
    pub contract_version: u32,
    pub result: SubmitOutcome,
}
