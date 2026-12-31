//! `agent.coding-agent.exit` / v1.

use serde::{Deserialize, Serialize};

use crate::{ConversationRef, ExitOutcome};

pub const WIRE: &str = "agent.coding-agent.exit";

request!(ExitRequestV1, ExitArguments, {
    agent_id: String,
    session: String,
    expected_session_instance_id: String,
    provider_id: String,
    runtime_instance_id: String,
    /// Required when the runtime is bound to a conversation (pass the `conversation_ref` from `nession_coding_agent_status`); omitting it on a bound runtime returns `conflict`. Omit only when unbound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expected_conversation_ref: Option<ConversationRef>,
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
