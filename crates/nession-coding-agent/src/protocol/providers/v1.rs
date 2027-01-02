//! `agent.coding-agent.providers` / v1.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Copy, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    Providers,
    Status,
    Enter,
    Submit,
    Cancel,
    Exit,
    Conversations,
    Messages,
}

#[derive(Debug, Clone, PartialEq, Copy, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Availability {
    Available,
    Unavailable,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Copy, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityMode {
    Native,
    TerminalEmulated,
    Unsupported,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProviderCapability {
    pub operation: Operation,
    pub mode: CapabilityMode,
    pub availability: Availability,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProviderDescriptor {
    pub provider_id: String,
    pub display_name: String,
    pub detected_version: Option<String>,
    pub availability: Availability,
    pub capabilities: Vec<ProviderCapability>,
}

impl From<crate::ProviderDescriptor> for ProviderDescriptor {
    fn from(provider: crate::ProviderDescriptor) -> Self {
        Self {
            provider_id: provider.provider_id,
            display_name: provider.display_name,
            detected_version: None,
            availability: Availability::Unknown,
            capabilities: Vec::new(),
        }
    }
}

impl From<super::v2::ProviderEntry> for ProviderDescriptor {
    fn from(provider: super::v2::ProviderEntry) -> Self {
        Self {
            provider_id: provider.provider_id,
            display_name: provider.display_name,
            detected_version: None,
            availability: Availability::Unknown,
            capabilities: Vec::new(),
        }
    }
}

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
