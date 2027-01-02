//! `agent.coding-agent.enter` / v1.

use serde::{Deserialize, Serialize};

use crate::{ConversationRef, EnterOutcome, RuntimeControlTransport};

pub const WIRE: &str = "agent.coding-agent.enter";

request!(EnterRequestV1, EnterArguments, {
    /// Target Agent identifier (from `nession_server_list_agents`).
    agent_id: String,
    /// Target Session (`<session_name>` or matching `<agent_id>:<session_name>` from `nession_agent_list_sessions`).
    session: String,
    /// Observed durable Session incarnation ID (`instance_id` from `nession_agent_list_sessions` or `nession_session_create`).
    expected_session_instance_id: String,
    /// Registered provider ID (from `nession_coding_agent_list_providers`).
    provider_id: String,
    /// Caller-supplied idempotency key; reuse verbatim when reconciling an uncertain outcome.
    operation_request_id: String,
    /// Launch mode: `new` starts a fresh conversation; `resume` requires `conversation_ref`.
    mode: EnterAction,
    /// Conversation reference (from `nession_coding_agent_list_conversations`). Required when `mode="resume"`; omitted when `mode="new"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    conversation_ref: Option<ConversationRef>,
    /// Optional transport override. For `provider_id = "agy"`, omitting this defaults to `managed_pty` (fresh `mode="new"` starts `unbound` / `pre_first_turn`); pass `"native_acp"` for explicit headless ACP.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    control_transport: Option<RuntimeControlTransport>,
});

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EnterResponseV1 {
    pub contract_version: u32,
    pub result: EnterOutcome,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EnterAction {
    New,
    Resume,
}
