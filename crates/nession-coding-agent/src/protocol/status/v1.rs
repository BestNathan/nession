//! `agent.coding-agent.status` / v1.

use serde::{Deserialize, Serialize};

use crate::Discovery;

pub const WIRE: &str = "agent.coding-agent.status";

request!(StatusRequestV1, StatusArguments, {
    agent_id: String,
    session: String,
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
    pub provider_id: String,
    pub discovery: Discovery,
}
