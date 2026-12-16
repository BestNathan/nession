//! `agent.coding-agent.messages` / v2.

use serde::{Deserialize, Serialize};

use crate::MessagePage;

pub use super::v1::WIRE;

request!(2, MessagesRequestV2, MessagesArguments, {
    agent_id: String,
    conversation_ref: crate::ConversationRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cursor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    limit: Option<u16>,
});

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MessagesResponseV2 {
    pub contract_version: u32,
    pub result: MessagePage,
}
