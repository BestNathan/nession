//! MCP-only adapter trait and registry (`#3251`).
//!
//! Strictly separate from `crate::skills::adapter`. Adding a new MCP client
//! adapter implements [`McpAdapter`] and registers in [`McpAdapterRegistry`]
//! without touching Skills Management.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use nession_protocol::contracts::mcp_config::v1::{
    McpAdapterId, McpAdapterInfo, McpAdapterStatus, McpConfigFormat, McpTransportKind,
};

use crate::ai_context::context::AuthorizedSessionContext;
use crate::ai_context::fs_util::sha256_hex;
use crate::mcp_config::error::McpConfigDomainError;
use crate::mcp_config::redaction::parse_env_var_ref;

/// Normalized internal representation of one native MCP server entry.
/// Retains raw `env`/`headers` internally only for revision hashing and
/// secret-preserving updates; never serialized over the wire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeMcpEntry {
    pub name: String,
    pub transport: McpTransportKind,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub cwd: Option<String>,
    pub url: Option<String>,
    pub bearer_token_env_var: Option<String>,
    pub enabled: Option<bool>,
    pub env: BTreeMap<String, String>,
    pub headers: BTreeMap<String, String>,
    pub extra_field_names: Vec<String>,
    /// Deterministic SHA-256 over the full raw native entry (including secrets
    /// and unknown client-specific fields).
    pub revision: String,
}

impl NativeMcpEntry {
    pub fn has_secrets(&self) -> bool {
        self.env
            .values()
            .chain(self.headers.values())
            .any(|v| parse_env_var_ref(v).is_none())
    }
}

/// Desired converted entry passed to `write_entry` / `render_preview`.
#[derive(Debug, Clone)]
pub struct DesiredMcpEntry {
    pub name: String,
    pub transport: McpTransportKind,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub cwd: Option<String>,
    pub url: Option<String>,
    pub bearer_token_env_var: Option<String>,
    pub enabled: Option<bool>,
    pub env: BTreeMap<String, String>,
    pub headers: BTreeMap<String, String>,
}

/// Result of inspecting a native conversion preview.
#[derive(Debug, Clone)]
pub struct ConvertedMcpPreview {
    pub rendered: String,
    pub mapped_fields: Vec<String>,
    pub unmapped_fields: Vec<String>,
    pub missing_required_inputs: Vec<String>,
    pub unsupported_reason: Option<String>,
}

/// Domain-specific adapter contract implemented independently by each Harness.
pub trait McpAdapter: Send + Sync {
    fn id(&self) -> McpAdapterId;
    fn display_name(&self) -> &str;
    fn format(&self) -> McpConfigFormat;
    fn is_nession_local_global(&self) -> bool {
        false
    }
    fn supported_transports(&self) -> Vec<McpTransportKind>;
    fn note(&self) -> Option<String> {
        None
    }

    fn resolve_config_path(&self, ctx: &AuthorizedSessionContext) -> PathBuf;

    fn inspect(&self, ctx: &AuthorizedSessionContext) -> McpAdapterInfo {
        let path = self.resolve_config_path(ctx);
        let (status, readable, writable, error) = probe_config_file(&path);
        McpAdapterInfo {
            id: self.id(),
            display_name: self.display_name().to_string(),
            status,
            config_path: path.to_string_lossy().into_owned(),
            format: self.format(),
            readable,
            writable,
            is_nession_local_global: self.is_nession_local_global(),
            supported_transports: self.supported_transports(),
            note: self.note(),
            error,
        }
    }

    fn list_entries(
        &self,
        ctx: &AuthorizedSessionContext,
    ) -> Result<Vec<NativeMcpEntry>, McpConfigDomainError>;

    /// Write/replace a single named entry while preserving all unrelated config
    /// keys/tables/comments and client-specific unknown fields on that entry.
    /// Returns the newly computed revision of the written entry.
    fn write_entry(
        &self,
        ctx: &AuthorizedSessionContext,
        desired: &DesiredMcpEntry,
        preserve_existing_unknowns: bool,
    ) -> Result<String, McpConfigDomainError>;

    /// Remove a single named entry while preserving all unrelated config.
    fn remove_entry(
        &self,
        ctx: &AuthorizedSessionContext,
        name: &str,
    ) -> Result<(), McpConfigDomainError>;

    /// Render a redacted native snippet and field mapping report for previewing
    /// conversion from another adapter.
    fn render_preview(&self, target_name: &str, source: &NativeMcpEntry) -> ConvertedMcpPreview;
}

/// Registry holding only [`McpAdapter`] implementations.
#[derive(Default)]
pub struct McpAdapterRegistry {
    adapters: BTreeMap<McpAdapterId, Arc<dyn McpAdapter>>,
}

impl McpAdapterRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_default_adapters() -> Self {
        let mut reg = Self::new();
        reg.register(Arc::new(
            crate::mcp_config::adapters::global::GlobalMcpAdapter,
        ));
        reg.register(Arc::new(
            crate::mcp_config::adapters::claude::ClaudeMcpAdapter,
        ));
        reg.register(Arc::new(
            crate::mcp_config::adapters::codex::CodexMcpAdapter,
        ));
        reg.register(Arc::new(crate::mcp_config::adapters::agy::AgyMcpAdapter));
        reg
    }

    pub fn register(&mut self, adapter: Arc<dyn McpAdapter>) {
        self.adapters.insert(adapter.id(), adapter);
    }

    pub fn get(&self, id: &McpAdapterId) -> Option<Arc<dyn McpAdapter>> {
        self.adapters.get(id).cloned()
    }

    pub fn all(&self) -> Vec<Arc<dyn McpAdapter>> {
        self.adapters.values().cloned().collect()
    }
}

pub fn probe_config_file(path: &Path) -> (McpAdapterStatus, bool, bool, Option<String>) {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return (
                    McpAdapterStatus::Error,
                    false,
                    false,
                    Some(format!(
                        "Refusing whole-config symlink at {}",
                        path.display()
                    )),
                );
            }
            if !meta.is_file() {
                return (
                    McpAdapterStatus::Error,
                    false,
                    false,
                    Some(format!(
                        "Config path {} is not a regular file",
                        path.display()
                    )),
                );
            }
            let readable = std::fs::File::open(path).is_ok();
            if !readable {
                return (
                    McpAdapterStatus::Unavailable,
                    false,
                    false,
                    Some(format!("Permission denied reading {}", path.display())),
                );
            }
            let writable = !is_file_readonly(path);
            let status = if writable {
                McpAdapterStatus::Available
            } else {
                McpAdapterStatus::ReadOnly
            };
            (status, true, writable, None)
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            (McpAdapterStatus::Available, true, true, None)
        }
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => (
            McpAdapterStatus::Unavailable,
            false,
            false,
            Some(format!("Permission denied accessing {}", path.display())),
        ),
        Err(err) => (
            McpAdapterStatus::Error,
            false,
            false,
            Some(format!("Failed to inspect {}: {err}", path.display())),
        ),
    }
}

fn is_file_readonly(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return true;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o222 == 0
    }
    #[cfg(not(unix))]
    {
        meta.permissions().readonly()
    }
}

pub fn json_entry_revision(value: &serde_json::Value) -> String {
    let canonical = serde_json::to_string(value).unwrap_or_default();
    sha256_hex(canonical.as_bytes())
}

pub fn redacted_env_and_headers(
    source: &NativeMcpEntry,
) -> (BTreeMap<String, String>, BTreeMap<String, String>) {
    let env = source
        .env
        .iter()
        .filter_map(|(k, v)| parse_env_var_ref(v).map(|r| (k.clone(), format!("${{{r}}}"))))
        .collect();
    let headers = source
        .headers
        .iter()
        .filter_map(|(k, v)| parse_env_var_ref(v).map(|r| (k.clone(), format!("${{{r}}}"))))
        .collect();
    (env, headers)
}
