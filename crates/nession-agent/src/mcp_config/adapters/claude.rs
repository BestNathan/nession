//! Claude Code user-level MCP configuration adapter (`#3251`).
//!
//! Reads and mutates ONLY the top-level `mcpServers` map in
//! `<CLAUDE_CONFIG_DIR>/.claude.json` or `<HOME>/.claude.json`.
//! Strictly ignores `projects[...]` (owned by `#3600`) and preserves all
//! unrelated top-level keys and unknown per-server fields (`timeout`,
//! `alwaysLoad`, `oauth`, `headersHelper`, etc.).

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

pub struct ClaudeMcpAdapter;

impl McpAdapter for ClaudeMcpAdapter {
    fn id(&self) -> McpAdapterId {
        McpAdapterId::Claude
    }

    fn display_name(&self) -> &str {
        "Claude"
    }

    fn format(&self) -> McpConfigFormat {
        McpConfigFormat::Json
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
            "User-scope top-level mcpServers only; project/local scopes stay in #3600.".to_string(),
        )
    }

    fn resolve_config_path(&self, ctx: &AuthorizedSessionContext) -> PathBuf {
        ctx.claude_state_file.clone()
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
            build_json_entry(&desired, None, true, false),
        );
        let mut root = Map::new();
        root.insert("mcpServers".to_string(), Value::Object(wrap));
        let rendered = serde_json::to_string_pretty(&Value::Object(root)).unwrap_or_default();

        let mut mapped_fields = vec!["type".to_string()];
        let mut unmapped_fields = source.extra_field_names.clone();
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
