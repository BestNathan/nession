//! `agent.coding-agent.providers` / v1.

use serde::{Deserialize, Serialize};

use crate::ProviderDescriptor;

pub const WIRE: &str = "agent.coding-agent.providers";

request!(ProvidersRequestV1, ProvidersArguments, {
    agent_id: String,
    session: String,
});

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProvidersResponseV1 {
    pub contract_version: u32,
    pub result: Vec<ProviderDescriptor>,
}
