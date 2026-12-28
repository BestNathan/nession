//! Antigravity CLI (AGY) user-level MCP configuration adapter (`#3251`).
//!
//! Reads and mutates `<HOME>/.gemini/config/mcp_config.json` `mcpServers`.
//! Supports `stdio` and Streamable `http` (also reads legacy `serverUrl`).
//! Honestly rejects legacy `sse` transport (verified from AGY `mcp_servers.md`).

use std::path::PathBuf;

use nession_protocol::contracts::mcp_config::v1::{
    McpAdapterId, McpConfigErrorKind, McpConfigFormat, McpTransportKind,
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

pub struct AgyMcpAdapter;

impl McpAdapter for AgyMcpAdapter {
    fn id(&self) -> McpAdapterId {
        McpAdapterId::Agy
    }

    fn display_name(&self) -> &str {
        "AGY"
    }

    fn format(&self) -> McpConfigFormat {
        McpConfigFormat::Json
    }

    fn supported_transports(&self) -> Vec<McpTransportKind> {
        vec![McpTransportKind::Stdio, McpTransportKind::Http]
    }

    fn note(&self) -> Option<String> {
        Some(
            "AGY global ~/.gemini/config/mcp_config.json; stdio and Streamable HTTP supported (no SSE)."
                .to_string(),
        )
    }

    fn resolve_config_path(&self, ctx: &AuthorizedSessionContext) -> PathBuf {
        ctx.agy_config_dir.join("mcp_config.json")
    }

    fn list_entries(
        &self,
        ctx: &AuthorizedSessionContext,
    ) -> Result<Vec<NativeMcpEntry>, McpConfigDomainError> {
        list_json_mcp_servers(&self.id(), &self.resolve_config_path(ctx), true)
    }

    fn write_entry(
        &self,
        ctx: &AuthorizedSessionContext,
        desired: &DesiredMcpEntry,
        preserve_existing_unknowns: bool,
    ) -> Result<String, McpConfigDomainError> {
        if desired.transport == McpTransportKind::Sse {
            return Err(McpConfigDomainError::for_adapter(
                McpConfigErrorKind::TransportUnsupported,
                self.id(),
                "AGY does not support legacy HTTP+SSE transport; use Streamable HTTP or stdio",
            ));
        }
        write_json_mcp_entry(
            &self.id(),
            &self.resolve_config_path(ctx),
            desired,
            preserve_existing_unknowns,
            false,
            false,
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
        if source.transport == McpTransportKind::Sse {
            return ConvertedMcpPreview {
                rendered: String::new(),
                mapped_fields: Vec::new(),
                unmapped_fields: Vec::new(),
                missing_required_inputs: Vec::new(),
                unsupported_reason: Some(
                    "AGY does not support legacy HTTP+SSE transport. Use Streamable HTTP or a stdio bridge."
                        .to_string(),
                ),
            };
        }
        let (env, headers) = redacted_env_and_headers(source);
        let desired = DesiredMcpEntry {
            name: target_name.to_string(),
            transport: source.transport,
            command: source.command.clone(),
            args: source.args.clone(),
            cwd: None,
            url: source.url.clone(),
            bearer_token_env_var: None,
            enabled: None,
            env,
            headers,
        };
        let mut wrap = Map::new();
        wrap.insert(
            target_name.to_string(),
            build_json_entry(&desired, None, false, false),
        );
        let mut root = Map::new();
        root.insert("mcpServers".to_string(), Value::Object(wrap));
        let rendered = serde_json::to_string_pretty(&Value::Object(root)).unwrap_or_default();

        let mut mapped_fields = Vec::new();
        let mut unmapped_fields = source.extra_field_names.clone();
        if source.command.is_some() {
            mapped_fields.push("command".to_string());
        }
        if !source.args.is_empty() {
            mapped_fields.push("args".to_string());
        }
        if source.url.is_some() {
            mapped_fields.push("url".to_string());
        }
        if source.cwd.is_some() {
            unmapped_fields.push("cwd".to_string());
        }
        if source.enabled.is_some() {
            unmapped_fields.push("enabled".to_string());
        }
        if source.bearer_token_env_var.is_some() {
            unmapped_fields.push("bearer_token_env_var".to_string());
        }
        ConvertedMcpPreview {
            rendered,
            mapped_fields,
            unmapped_fields,
            missing_required_inputs: Vec::new(),
            unsupported_reason: None,
        }
    }
}
