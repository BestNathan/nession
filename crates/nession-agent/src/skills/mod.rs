//! Independent non-project, user-level Skills Management domain (`#3251`).
//!
//! Owns its own `SkillManager`, `SkillAdapter` trait, `SkillAdapterRegistry`,
//! `SkillBindingsStore`, native Git pinned-commit installer, preview token
//! cache, and `SkillError` vocabulary. Strictly separate from `crate::mcp_config`.

pub mod adapter;
pub mod adapters;
pub mod bindings;
pub mod error;
pub mod git_install;
pub mod manager;

pub use adapter::{SkillAdapter, SkillAdapterRegistry};
pub use error::SkillDomainError;
pub use manager::SkillManager;

#[cfg(test)]
mod tests;
