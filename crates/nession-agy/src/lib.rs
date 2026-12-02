//! Native Antigravity CLI (`agy`) Extension for Nession (#4873).
//!
//! Provider-native Domain, Nession-owned Experience:
//! - Independent Extension crate with zero dependency on `nession-claude-code`
//!   or Codex crates.
//! - Zero authentication management, credential discovery, token persistence,
//!   or Profile registry: authentication is exclusively native and user-owned.
//! - P0: Session-context binary discovery and bounded non-mutating capability
//!   probes (`compat`).
//! - P1: Process observation (`process`), fail-closed Hook binding (`binding`),
//!   native conversation index (`conversations`), canonical Raw Transcript Reader
//!   (`transcript`), native semantic projection (`projection`), bounded artifacts
//!   (`artifacts`), versioned Protocol Units (`protocol`), and Agent dispatcher
//!   (`agent`).

pub mod acp;
pub mod agent;
pub mod artifacts;
pub mod binding;
pub mod compat;
pub mod conversations;
pub mod process;
pub mod projection;
pub mod protocol;
pub mod security;
pub mod server;
pub mod session_context;
pub mod skill_assets;
pub mod tools;
pub mod transcript;
