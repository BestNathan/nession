//! Independent non-project, user-level MCP configuration domain (`#3251`).
//!
//! Strictly separate from `crate::skills`: owns its own `McpManager`,
//! `McpAdapter` trait, `McpAdapterRegistry`, `McpBindingsStore`, credential
//! redaction helpers, format converters (JSON / TOML), preview token cache,
//! and `McpConfigDomainError`. Never executes MCP commands or probes URLs.

pub mod adapter;
pub mod adapters;
pub mod bindings;
pub mod error;
pub mod manager;
pub mod redaction;

pub use adapter::{McpAdapter, McpAdapterRegistry};
pub use error::McpConfigDomainError;
pub use manager::McpManager;

#[cfg(test)]
mod tests;
