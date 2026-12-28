//! Shared low-level context and filesystem primitives for AI Resource Management (`#3251`).
//!
//! Only cross-cutting infrastructure lives here:
//! - [`context`]: Session-incarnation-verified, OS-user HOME resolution (never
//!   daemon `HOME`, never `cwd` / Project scope).
//! - [`fs_util`]: Atomic file/dir writes, advisory flock with explicit unlock,
//!   path traversal and symlink-cycle guards, deterministic directory hashing,
//!   and incarnation-scoped preview token cache.
//!
//! Skills Management (`crate::skills`) and MCP Management (`crate::mcp_config`)
//! remain strictly separate domains with independent managers, adapter traits,
//! registries, binding stores, error types, and protocol contracts.

pub mod context;
pub mod fs_util;

#[cfg(test)]
mod tests;
