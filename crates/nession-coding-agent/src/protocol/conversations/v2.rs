//! `agent.coding-agent.conversations` / v2.

use serde::{Deserialize, Serialize};

use crate::HistoryPage;

pub use super::v1::WIRE;

request!(2, ConversationsRequestV2, ConversationsArguments, {
    agent_id: String,
    provider_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    storage_scope_id: Option<String>,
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
pub struct ConversationsResponseV2 {
    pub contract_version: u32,
    pub result: HistoryPage,
}
