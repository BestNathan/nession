//! `agent.coding-agent.messages` / v2.

use serde::{Deserialize, Serialize};

use crate::MessagePage;

pub use super::v1::WIRE;

request!(2, MessagesRequestV2, MessagesArguments, {
    /// Target Agent identifier (from `nession_server_list_agents`).
    agent_id: String,
    /// Exact durable conversation reference obtained from `nession_coding_agent_list_conversations` or `nession_coding_agent_status`.
    conversation_ref: crate::ConversationRef,
    /// Optional opaque pagination cursor from a previous `next_cursor`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cursor: Option<String>,
    /// Optional maximum messages per page (1..=200).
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
