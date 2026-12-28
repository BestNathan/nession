//! `mcp_config` v1 protocol contracts — non-project user-level MCP configuration
//! management (`#3251`).
//!
//! Strictly separate domain from `skills`: independent models, adapters,
//! format conversion previews, credential masking, binding store, error types,
//! and wire units. Never executes MCP commands or probes URLs.

pub mod v1;
