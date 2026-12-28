//! Durable, `0600` MCP-only share binding store (`#3251`).
//!
//! Stored at `<HOME>/.config/nession/ai-mcp-bindings.json`.
//! Strictly separate from Skills bindings (`ai-skills-bindings.json`).

use std::fs;
use std::path::PathBuf;

use nession_protocol::contracts::mcp_config::v1::{McpAdapterId, McpConfigErrorKind};
use serde::{Deserialize, Serialize};

use crate::ai_context::context::AuthorizedSessionContext;
use crate::ai_context::fs_util::{write_file_atomic, AdvisoryFileLock};
use crate::mcp_config::error::McpConfigDomainError;

pub const MCP_BINDINGS_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpBindingRecord {
    pub binding_id: String,
    pub source_adapter: McpAdapterId,
    pub source_name: String,
    pub target_adapter: McpAdapterId,
    pub target_name: String,
    pub last_source_revision: String,
    pub last_target_revision: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpManagedEntry {
    pub adapter: McpAdapterId,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpBindingsFile {
    pub schema_version: u32,
    #[serde(default)]
    pub bindings: Vec<McpBindingRecord>,
    #[serde(default)]
    pub managed: Vec<McpManagedEntry>,
}

impl Default for McpBindingsFile {
    fn default() -> Self {
        Self {
            schema_version: MCP_BINDINGS_VERSION,
            bindings: Vec::new(),
            managed: Vec::new(),
        }
    }
}

pub fn bindings_path(ctx: &AuthorizedSessionContext) -> PathBuf {
    ctx.home_dir
        .join(".config")
        .join("nession")
        .join("ai-mcp-bindings.json")
}

pub fn lock_path(ctx: &AuthorizedSessionContext) -> PathBuf {
    ctx.home_dir
        .join(".config")
        .join("nession")
        .join("ai-mcp-bindings.lock")
}

pub fn load_bindings(
    ctx: &AuthorizedSessionContext,
) -> Result<McpBindingsFile, McpConfigDomainError> {
    let path = bindings_path(ctx);
    if !path.exists() {
        return Ok(McpBindingsFile::default());
    }
    let bytes = fs::read(&path).map_err(|err| {
        McpConfigDomainError::new(
            McpConfigErrorKind::IoError,
            format!("Failed to read {}: {err}", path.display()),
        )
    })?;
    serde_json::from_slice(&bytes).map_err(|err| {
        McpConfigDomainError::new(
            McpConfigErrorKind::MalformedConfig,
            format!("Malformed MCP bindings store {}: {err}", path.display()),
        )
    })
}

pub fn with_bindings_lock<T, F>(
    ctx: &AuthorizedSessionContext,
    f: F,
) -> Result<T, McpConfigDomainError>
where
    F: FnOnce(&mut McpBindingsFile) -> Result<(T, bool), McpConfigDomainError>,
{
    let _lock = AdvisoryFileLock::acquire(&lock_path(ctx))
        .map_err(|err| McpConfigDomainError::new(McpConfigErrorKind::IoError, err))?;
    let mut data = load_bindings(ctx)?;
    let (result, dirty) = f(&mut data)?;
    if dirty {
        let bytes = serde_json::to_vec_pretty(&data).map_err(|err| {
            McpConfigDomainError::new(
                McpConfigErrorKind::IoError,
                format!("Failed to serialize MCP bindings: {err}"),
            )
        })?;
        write_file_atomic(&bindings_path(ctx), &bytes, Some(0o600))
            .map_err(|err| McpConfigDomainError::new(McpConfigErrorKind::IoError, err))?;
    }
    Ok(result)
}
