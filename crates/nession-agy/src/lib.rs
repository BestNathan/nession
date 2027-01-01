//! Native Antigravity CLI (`agy`) Extension for Nession (#4873, #5238, #5239).
//!
//! Provider-native Domain, Nession-owned Experience:
//! - Independent Extension crate with zero dependency on `nession-claude-code`
//!   or Codex crates.
//! - Local user-owned OAuth credential persistence and ENV account selection
//!   (`accounts`, #5239): supersedes #4873's former credential-persistence
//!   prohibition **only** for explicit user-owned local AGY OAuth files under
//!   the host-injected `ExtensionContext.data_dir`. Native OAuth and refresh
//!   remain exclusively AGY-owned; normal manual `agy` launch is preserved with
//!   no wrapper, alias, PATH interception, HOME rewrite, or cross-Agent sync.
//! - P0: Session-context binary discovery and bounded non-mutating capability
//!   probes (`compat`).
//! - P1: Process observation (`process`), fail-closed Hook binding (`binding`),
//!   native conversation index (`conversations`), canonical Raw Transcript Reader
//!   (`transcript`), native semantic projection (`projection`), bounded artifacts
//!   (`artifacts`), versioned Protocol Units (`protocol`), and Agent dispatcher
//!   (`agent`).

pub mod account_manager;
pub mod accounts;
pub mod acp;
pub mod acp_client;
pub mod agent;
pub mod artifacts;
pub mod binding;
pub mod compat;
pub mod conversations;
pub mod history;
pub mod host_account;
pub mod managed_login;
pub mod plugin;
pub mod process;
pub mod projection;
pub mod protocol;
pub mod provider;
pub mod pty;
pub mod restart_state;
pub mod security;
pub mod server;
pub mod session_context;
pub mod shared_control;
pub mod skill_assets;
pub mod tools;
pub mod transcript;
pub mod workspace_trust;

pub use shared_control::{
    evaluate_shared_bidirectional_control, SharedControlAdvertisedCapabilities,
    SharedControlCapabilityGate, SharedControlDecision, SharedControlRequirement,
};
