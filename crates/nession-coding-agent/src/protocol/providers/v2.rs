//! `agent.coding-agent.providers` / v2.

use serde::{Deserialize, Serialize};

use crate::{ProviderDescriptor, ProviderReadiness};

pub use super::v1::WIRE;

/// Provider discovery entry with optional bounded, non-mutating readiness probe diagnostics (`#5899`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProviderEntry {
    /// Stable provider identifier passed as `provider_id`.
    pub provider_id: String,
    /// Human-readable display name for this provider.
    pub display_name: String,
    /// Optional bounded, non-mutating readiness probe diagnostic for this provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub readiness: Option<ProviderReadiness>,
}

impl From<ProviderDescriptor> for ProviderEntry {
    fn from(descriptor: ProviderDescriptor) -> Self {
        Self {
            provider_id: descriptor.provider_id,
            display_name: descriptor.display_name,
            readiness: None,
        }
    }
}

request!(2, ProvidersRequestV2, ProvidersArguments, {
    /// Target Agent identifier (from `nession_server_list_agents`).
    agent_id: String,
    /// Optional target Session (`<session_name>` or matching `<agent_id>:<session_name>`) to run bounded, non-mutating Session-scoped readiness probes strictly inside that Session's tmux inherited environment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    session: Option<String>,
});

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProvidersResponseV2 {
    pub contract_version: u32,
    pub result: Vec<ProviderEntry>,
}
