//! `agent.coding-agent.status` / v1.

use serde::{Deserialize, Serialize};

use crate::{Discovery, ProviderReadiness};

pub const WIRE: &str = "agent.coding-agent.status";

request!(StatusRequestV1, StatusArguments, {
    /// Target Agent identifier (from `nession_server_list_agents`).
    agent_id: String,
    /// Target Session (`<session_name>` or matching `<agent_id>:<session_name>` from `nession_agent_list_sessions`).
    session: String,
    /// Optional provider ID filter (from `nession_coding_agent_list_providers`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    provider_id: Option<String>,
});

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StatusResponseV1 {
    pub contract_version: u32,
    pub result: Vec<ProviderStatus>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProviderStatus {
    /// Registered Coding Agent provider identifier.
    pub provider_id: String,
    /// Observed runtime presence and binding discovery state for this provider.
    pub discovery: Discovery,
    /// Optional bounded, non-mutating readiness probe diagnostic for this Session (populated when `discovery.state` is `absent` or `unknown`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub readiness: Option<ProviderReadiness>,
}
