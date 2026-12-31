//! `agent.coding-agent.conversations` / v2.

use serde::{Deserialize, Serialize};

use crate::HistoryPage;

pub use super::v1::WIRE;

request!(2, ConversationsRequestV2, ConversationsArguments, {
    /// Target Agent identifier (from `nession_server_list_agents`).
    agent_id: String,
    /// Registered provider ID (from `nession_coding_agent_list_providers`).
    provider_id: String,
    /// Optional Session (`<session_name>` or matching `<agent_id>:<session_name>`) used to resolve authorized storage scope (does not strictly filter to bound conversations).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    session: Option<String>,
    /// Optional opaque storage scope ID returned by prior list/status calls.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    storage_scope_id: Option<String>,
    /// Optional working directory filter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cwd: Option<String>,
    /// Optional opaque pagination cursor from a previous `next_cursor`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cursor: Option<String>,
    /// Optional maximum items per page (1..=200).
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
