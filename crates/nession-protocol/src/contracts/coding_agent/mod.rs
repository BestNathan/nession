//! Unified Coding Agent Protocol contracts (#5710 P0).
//!
//! Defines the Nession-owned semantic business protocol across queries,
//! commands, receipt lookup, incremental event subscriptions, permissions,
//! and dynamic current-action-availability capabilities (with **no**
//! provider-version gates or static negotiation matrix).
//!
//! Reuses the 8 existing `agent.coding-agent.*` Protocol Unit identities as
//! successor contract versions alongside shipped v1/v2 contracts, and adds 5
//! new independently versioned Units:
//! - `agent.coding-agent.providers` v3 (reuses v1/v2)
//! - `agent.coding-agent.status` v2 (reuses v1)
//! - `agent.coding-agent.conversations` v3 (reuses v1/v2)
//! - `agent.coding-agent.messages` v3 (reuses v1/v2)
//! - `agent.coding-agent.changes` v1 (new)
//! - `agent.coding-agent.permissions` v1 (new)
//! - `agent.coding-agent.enter` v2 (reuses v1)
//! - `agent.coding-agent.submit` v2 (reuses v1)
//! - `agent.coding-agent.cancel` v2 (reuses v1)
//! - `agent.coding-agent.exit` v2 (reuses v1)
//! - `agent.coding-agent.permission.respond` v1 (new)
//! - `agent.coding-agent.receipt` v1 (new)
//! - `agent.coding-agent.events.subscribe` v1 (new)
//!
//! Runtime execution integration inside `CodingAgentService` /
//! `CodingAgentEndpoint` awaits `#5707` (binding/reconcile) and `#5709`
//! (provider read model) convergence.

pub mod capabilities;
pub mod commands;
pub mod common;
pub mod events;
pub mod guards;
pub mod provider_id;
pub mod queries;
pub mod read_model;

#[cfg(test)]
mod tests;

pub use capabilities::*;
pub use commands::*;
pub use common::*;
pub use events::*;
pub use guards::*;
pub use provider_id::*;
pub use queries::*;
pub use read_model::*;

use crate::kernel::{
    ContractDescriptor, ContractVersion, IdentityError, ProtocolDescriptor, ProtocolManifest,
};

pub const OWNER: &str = "nession-protocol";

pub const WIRE_PROVIDERS: &str = "agent.coding-agent.providers";
pub const WIRE_STATUS: &str = "agent.coding-agent.status";
pub const WIRE_CONVERSATIONS: &str = "agent.coding-agent.conversations";
pub const WIRE_MESSAGES: &str = "agent.coding-agent.messages";
pub const WIRE_CHANGES: &str = "agent.coding-agent.changes";
pub const WIRE_PERMISSIONS: &str = "agent.coding-agent.permissions";
pub const WIRE_ENTER: &str = "agent.coding-agent.enter";
pub const WIRE_SUBMIT: &str = "agent.coding-agent.submit";
pub const WIRE_CANCEL: &str = "agent.coding-agent.cancel";
pub const WIRE_EXIT: &str = "agent.coding-agent.exit";
pub const WIRE_PERMISSION_RESPOND: &str = "agent.coding-agent.permission.respond";
pub const WIRE_RECEIPT: &str = "agent.coding-agent.receipt";
pub const WIRE_EVENTS_SUBSCRIBE: &str = "agent.coding-agent.events.subscribe";

/// All 13 kernel-owned unified coding-agent Protocol Unit descriptors.
pub fn descriptors() -> Result<Vec<ProtocolDescriptor>, IdentityError> {
    let entries: &[(&str, u32)] = &[
        (WIRE_PROVIDERS, 3),
        (WIRE_STATUS, 2),
        (WIRE_CONVERSATIONS, 3),
        (WIRE_MESSAGES, 3),
        (WIRE_CHANGES, 1),
        (WIRE_PERMISSIONS, 1),
        (WIRE_ENTER, 2),
        (WIRE_SUBMIT, 2),
        (WIRE_CANCEL, 2),
        (WIRE_EXIT, 2),
        (WIRE_PERMISSION_RESPOND, 1),
        (WIRE_RECEIPT, 1),
        (WIRE_EVENTS_SUBSCRIBE, 1),
    ];
    entries
        .iter()
        .map(|&(wire, version)| {
            ProtocolDescriptor::new(
                wire,
                OWNER,
                vec![ContractDescriptor::new(
                    ContractVersion::new(version)?,
                    &[wire],
                )],
            )
        })
        .collect()
}

/// Deterministic helper composing the kernel contract descriptors into a
/// [`ProtocolManifest`] for contract/compatibility tests.
///
/// NOTE: This is NOT a live Agent runtime manifest. Live manifests are
/// composed strictly from runtime-served descriptors in `ExtensionRegistry`.
pub fn contract_manifest(provider: impl Into<String>) -> Result<ProtocolManifest, IdentityError> {
    let descs = descriptors()?;
    Ok(ProtocolManifest::from_descriptors(provider, &descs))
}
