//! `agent.coding-agent.enter` / v1.

use serde::{Deserialize, Serialize};

use crate::{ConversationRef, EnterOutcome, RuntimeControlTransport};

pub const WIRE: &str = "agent.coding-agent.enter";

request!(EnterRequestV1, EnterArguments, {
    agent_id: String,
    session: String,
    expected_session_instance_id: String,
    provider_id: String,
    operation_request_id: String,
    mode: EnterAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    conversation_ref: Option<ConversationRef>,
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
