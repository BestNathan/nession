//! Nession-local Global MCP definitions adapter (`#3251`).
//!
//! Stored at `<HOME>/.config/nession/ai-mcp-definitions.json`.
//! Explicitly disclosed as an optional Nession-local shared definition source,
//! NOT an industry-standard path and NOT automatically visible to clients.

use std::path::PathBuf;

use nession_protocol::contracts::mcp_config::v1::{
    McpAdapterId, McpConfigFormat, McpTransportKind,
};
use serde_json::{Map, Value};

use crate::ai_context::context::AuthorizedSessionContext;
use crate::mcp_config::adapter::{
    redacted_env_and_headers, ConvertedMcpPreview, DesiredMcpEntry, McpAdapter, NativeMcpEntry,
};
use crate::mcp_config::adapters::json_shared::{
    build_json_entry, list_json_mcp_servers, remove_json_mcp_entry, write_json_mcp_entry,
};
use crate::mcp_config::error::McpConfigDomainError;

pub struct GlobalMcpAdapter;

impl McpAdapter for GlobalMcpAdapter {
    fn id(&self) -> McpAdapterId {
        McpAdapterId::Global
    }

    fn display_name(&self) -> &str {
        "Global (Nession)"
    }

    fn format(&self) -> McpConfigFormat {
        McpConfigFormat::Json
    }

    fn is_nession_local_global(&self) -> bool {
        true
    }

    fn supported_transports(&self) -> Vec<McpTransportKind> {
        vec![
            McpTransportKind::Stdio,
            McpTransportKind::Http,
            McpTransportKind::Sse,
        ]
    }

    fn note(&self) -> Option<String> {
        Some(
            "Optional Nession-local shared MCP definitions; not automatically loaded by clients."
                .to_string(),
        )
    }

    fn resolve_config_path(&self, ctx: &AuthorizedSessionContext) -> PathBuf {
        ctx.home_dir
            .join(".config")
            .join("nession")
            .join("ai-mcp-definitions.json")
    }

    fn list_entries(
        &self,
        ctx: &AuthorizedSessionContext,
    ) -> Result<Vec<NativeMcpEntry>, McpConfigDomainError> {
        list_json_mcp_servers(&self.id(), &self.resolve_config_path(ctx), false)
    }

    fn write_entry(
        &self,
        ctx: &AuthorizedSessionContext,
        desired: &DesiredMcpEntry,
        preserve_existing_unknowns: bool,
    ) -> Result<String, McpConfigDomainError> {
        write_json_mcp_entry(
            &self.id(),
            &self.resolve_config_path(ctx),
            desired,
            preserve_existing_unknowns,
            true,
            true,
        )
    }

    fn remove_entry(
        &self,
        ctx: &AuthorizedSessionContext,
        name: &str,
    ) -> Result<(), McpConfigDomainError> {
        remove_json_mcp_entry(&self.id(), &self.resolve_config_path(ctx), name)
    }

    fn render_preview(&self, target_name: &str, source: &NativeMcpEntry) -> ConvertedMcpPreview {
        let (env, headers) = redacted_env_and_headers(source);
        let desired = DesiredMcpEntry {
            name: target_name.to_string(),
            transport: source.transport,
            command: source.command.clone(),
            args: source.args.clone(),
            cwd: source.cwd.clone(),
            url: source.url.clone(),
            bearer_token_env_var: source.bearer_token_env_var.clone(),
            enabled: source.enabled,
            env,
            headers,
        };
        let mut wrap = Map::new();
        wrap.insert(
            target_name.to_string(),
            build_json_entry(&desired, None, true, true),
        );
        let mut root = Map::new();
        root.insert("mcpServers".to_string(), Value::Object(wrap));
        let rendered = serde_json::to_string_pretty(&Value::Object(root)).unwrap_or_default();
        let mut mapped_fields = vec!["transport".to_string()];
        if source.command.is_some() {
            mapped_fields.push("command".to_string());
        }
        if !source.args.is_empty() {
            mapped_fields.push("args".to_string());
        }
        if source.cwd.is_some() {
            mapped_fields.push("cwd".to_string());
        }
        if source.url.is_some() {
            mapped_fields.push("url".to_string());
        }
        if source.enabled.is_some() {
            mapped_fields.push("enabled".to_string());
        }
        ConvertedMcpPreview {
            rendered,
            mapped_fields,
            unmapped_fields: source.extra_field_names.clone(),
            missing_required_inputs: Vec::new(),
            unsupported_reason: None,
        }
    }
}
