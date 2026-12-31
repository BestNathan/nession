//! `agent.coding-agent.providers` / v2.

use serde::{Deserialize, Serialize};

use crate::ProviderDescriptor;

pub use super::v1::WIRE;

request!(2, ProvidersRequestV2, ProvidersArguments, {
    /// Target Agent identifier (from `nession_server_list_agents`).
    agent_id: String,
});

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProvidersResponseV2 {
    pub contract_version: u32,
    pub result: Vec<ProviderDescriptor>,
}
