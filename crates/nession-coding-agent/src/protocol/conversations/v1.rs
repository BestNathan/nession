//! `agent.coding-agent.conversations` / v1.

use serde::{Deserialize, Serialize};

use crate::HistoryPage;

pub const WIRE: &str = "agent.coding-agent.conversations";

request!(ConversationsRequestV1, ConversationsArguments, {
    agent_id: String,
    provider_id: String,
    storage_scope_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cursor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    limit: Option<u16>,
});

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConversationsResponseV1 {
    pub contract_version: u32,
    pub result: HistoryPage,
}
