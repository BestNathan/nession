//! `agent.coding-agent.submit` / v1.

use serde::{Deserialize, Serialize};

use crate::{ConversationRef, SubmitOutcome};

pub const WIRE: &str = "agent.coding-agent.submit";

request!(SubmitRequestV1, SubmitArguments, {
    agent_id: String,
    session: String,
    expected_session_instance_id: String,
    provider_id: String,
    runtime_instance_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expected_conversation_ref: Option<ConversationRef>,
    operation_request_id: String,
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
