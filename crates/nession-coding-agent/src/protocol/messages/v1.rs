//! `agent.coding-agent.messages` / v1.

use serde::{Deserialize, Serialize};

use crate::{MessagePage, MessageTarget};

pub const WIRE: &str = "agent.coding-agent.messages";

request!(MessagesRequestV1, MessagesArguments, {
    agent_id: String,
    target: MessageTarget,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cursor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    limit: Option<u16>,
});

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MessagesResponseV1 {
    pub contract_version: u32,
    pub result: MessagePage,
}
