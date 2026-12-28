//! Codex user-level MCP configuration adapter (`#3251`).
//!
//! Reads and mutates `[mcp_servers.<name>]` inside `<CODEX_HOME or HOME/.codex>/config.toml`
//! using `toml_edit::DocumentMut` so comments, unrelated tables, and unknown
//! per-server fields are preserved byte-safely.
//! Supports `stdio` and `http`; honestly rejects `sse`.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use nession_protocol::contracts::mcp_config::v1::{
    McpAdapterId, McpConfigErrorKind, McpConfigFormat, McpTransportKind, MCP_CONFIG_MAX_FILE_BYTES,
};
use toml_edit::{Array, DocumentMut, Item, Table, Value as TomlValue};

use crate::ai_context::context::AuthorizedSessionContext;
use crate::ai_context::fs_util::{sha256_hex, write_file_atomic, AdvisoryFileLock};
use crate::mcp_config::adapter::{
    redacted_env_and_headers, ConvertedMcpPreview, DesiredMcpEntry, McpAdapter, NativeMcpEntry,
};
use crate::mcp_config::error::McpConfigDomainError;

pub struct CodexMcpAdapter;

impl McpAdapter for CodexMcpAdapter {
    fn id(&self) -> McpAdapterId {
        McpAdapterId::Codex
    }

    fn display_name(&self) -> &str {
        "Codex"
    }

    fn format(&self) -> McpConfigFormat {
        McpConfigFormat::Toml
    }

    fn supported_transports(&self) -> Vec<McpTransportKind> {
        vec![McpTransportKind::Stdio, McpTransportKind::Http]
    }

    fn note(&self) -> Option<String> {
        Some(
            "TOML [mcp_servers.<name>] in config.toml; stdio and http supported (no SSE)."
                .to_string(),
        )
    }

    fn resolve_config_path(&self, ctx: &AuthorizedSessionContext) -> PathBuf {
        ctx.codex_home.join("config.toml")
    }

    fn list_entries(
        &self,
        ctx: &AuthorizedSessionContext,
    ) -> Result<Vec<NativeMcpEntry>, McpConfigDomainError> {
        let path = self.resolve_config_path(ctx);
        let doc = read_codex_doc(&path)?;
        let Some(servers_item) = doc.get("mcp_servers") else {
            return Ok(Vec::new());
        };
        let Some(servers) = servers_item.as_table_like() else {
            return Err(McpConfigDomainError::for_adapter(
                McpConfigErrorKind::MalformedConfig,
                self.id(),
                format!("[mcp_servers] in {} must be a TOML table", path.display()),
            ));
        };
        let mut out = Vec::new();
        for (name, item) in servers.iter() {
            let Some(tbl) = item.as_table_like() else {
                continue;
            };
            out.push(parse_codex_entry(name, tbl, item));
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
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
                "Codex MCP adapter does not support SSE transport; use stdio or http",
            ));
        }
        let path = self.resolve_config_path(ctx);
        let lock_path = path.with_extension("nession.lock");
        let _lock = AdvisoryFileLock::acquire(&lock_path).map_err(|err| {
            McpConfigDomainError::for_adapter(McpConfigErrorKind::IoError, self.id(), err)
        })?;

        let mut doc = read_codex_doc(&path)?;
        if !doc.contains_key("mcp_servers") {
            let mut servers_tbl = Table::new();
            servers_tbl.set_implicit(true);
            doc.insert("mcp_servers", Item::Table(servers_tbl));
        }
        let servers_tbl = doc
            .get_mut("mcp_servers")
            .and_then(Item::as_table_mut)
            .ok_or_else(|| {
                McpConfigDomainError::for_adapter(
                    McpConfigErrorKind::MalformedConfig,
                    self.id(),
                    format!("[mcp_servers] in {} must be a table", path.display()),
                )
            })?;

        let mut entry_tbl = if preserve_existing_unknowns {
            servers_tbl
                .get(&desired.name)
                .and_then(Item::as_table)
                .cloned()
                .unwrap_or_default()
        } else {
            Table::new()
        };

        apply_desired_to_table(&mut entry_tbl, desired);
        let revision = sha256_hex(entry_tbl.to_string().as_bytes());
        servers_tbl.insert(&desired.name, Item::Table(entry_tbl));

        let serialized = doc.to_string();
        write_file_atomic(&path, serialized.as_bytes(), Some(0o600)).map_err(|err| {
            McpConfigDomainError::for_adapter(McpConfigErrorKind::IoError, self.id(), err)
        })?;
        Ok(revision)
    }

    fn remove_entry(
        &self,
        ctx: &AuthorizedSessionContext,
        name: &str,
    ) -> Result<(), McpConfigDomainError> {
        let path = self.resolve_config_path(ctx);
        let lock_path = path.with_extension("nession.lock");
        let _lock = AdvisoryFileLock::acquire(&lock_path).map_err(|err| {
            McpConfigDomainError::for_adapter(McpConfigErrorKind::IoError, self.id(), err)
        })?;

        let mut doc = read_codex_doc(&path)?;
        let Some(servers_tbl) = doc.get_mut("mcp_servers").and_then(Item::as_table_mut) else {
            return Err(McpConfigDomainError::for_adapter(
                McpConfigErrorKind::NotFound,
                self.id(),
                format!("MCP server '{name}' not found in Codex config.toml"),
            ));
        };
        if servers_tbl.remove(name).is_none() {
            return Err(McpConfigDomainError::for_adapter(
                McpConfigErrorKind::NotFound,
                self.id(),
                format!("MCP server '{name}' not found in Codex config.toml"),
            ));
        }
        let serialized = doc.to_string();
        write_file_atomic(&path, serialized.as_bytes(), Some(0o600)).map_err(|err| {
            McpConfigDomainError::for_adapter(McpConfigErrorKind::IoError, self.id(), err)
        })?;
        Ok(())
    }

    fn render_preview(&self, target_name: &str, source: &NativeMcpEntry) -> ConvertedMcpPreview {
        if source.transport == McpTransportKind::Sse {
            return ConvertedMcpPreview {
                rendered: String::new(),
                mapped_fields: Vec::new(),
                unmapped_fields: Vec::new(),
                missing_required_inputs: Vec::new(),
                unsupported_reason: Some(
                    "Codex does not support SSE MCP transport. Convert to streamable HTTP or stdio first."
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
            cwd: source.cwd.clone(),
            url: source.url.clone(),
            bearer_token_env_var: source.bearer_token_env_var.clone(),
            enabled: source.enabled,
            env,
            headers,
        };
        let mut doc = DocumentMut::new();
        let mut servers = Table::new();
        servers.set_implicit(true);
        let mut tbl = Table::new();
        apply_desired_to_table(&mut tbl, &desired);
        servers.insert(target_name, Item::Table(tbl));
        doc.insert("mcp_servers", Item::Table(servers));

        let mut mapped_fields = Vec::new();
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
        if source.bearer_token_env_var.is_some() {
            mapped_fields.push("bearer_token_env_var".to_string());
        }
        if source.enabled.is_some() {
            mapped_fields.push("enabled".to_string());
        }

        ConvertedMcpPreview {
            rendered: doc.to_string().trim_end().to_string(),
            mapped_fields,
            unmapped_fields: source.extra_field_names.clone(),
            missing_required_inputs: Vec::new(),
            unsupported_reason: None,
        }
    }
}

fn read_codex_doc(path: &PathBuf) -> Result<DocumentMut, McpConfigDomainError> {
    if !path.exists() && fs::symlink_metadata(path).is_err() {
        return Ok(DocumentMut::new());
    }
    let meta = fs::symlink_metadata(path).map_err(|err| {
        McpConfigDomainError::for_adapter(
            McpConfigErrorKind::IoError,
            McpAdapterId::Codex,
            format!("Failed to stat {}: {err}", path.display()),
        )
    })?;
    if meta.file_type().is_symlink() {
        return Err(McpConfigDomainError::for_adapter(
            McpConfigErrorKind::MalformedConfig,
            McpAdapterId::Codex,
            format!("Refusing whole-config symlink at {}", path.display()),
        ));
    }
    if meta.len() > MCP_CONFIG_MAX_FILE_BYTES {
        return Err(McpConfigDomainError::for_adapter(
            McpConfigErrorKind::MalformedConfig,
            McpAdapterId::Codex,
            format!("Codex config.toml exceeds max size: {}", path.display()),
        ));
    }
    let text = fs::read_to_string(path).map_err(|err| {
        let kind = if err.kind() == std::io::ErrorKind::PermissionDenied {
            McpConfigErrorKind::PermissionDenied
        } else {
            McpConfigErrorKind::IoError
        };
        McpConfigDomainError::for_adapter(
            kind,
            McpAdapterId::Codex,
            format!("Failed to read {}: {err}", path.display()),
        )
    })?;
    text.parse::<DocumentMut>().map_err(|err| {
        McpConfigDomainError::for_adapter(
            McpConfigErrorKind::MalformedConfig,
            McpAdapterId::Codex,
            format!("Malformed TOML in {}: {err}", path.display()),
        )
    })
}

fn parse_codex_entry(
    name: &str,
    tbl: &dyn toml_edit::TableLike,
    raw_item: &Item,
) -> NativeMcpEntry {
    let url = tbl.get("url").and_then(Item::as_str).map(ToOwned::to_owned);
    let command = tbl
        .get("command")
        .and_then(Item::as_str)
        .map(ToOwned::to_owned);
    let transport = if url.is_some() {
        McpTransportKind::Http
    } else {
        McpTransportKind::Stdio
    };
    let args = tbl
        .get("args")
        .and_then(Item::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(TomlValue::as_str)
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let cwd = tbl.get("cwd").and_then(Item::as_str).map(ToOwned::to_owned);
    let bearer_token_env_var = tbl
        .get("bearer_token_env_var")
        .and_then(Item::as_str)
        .map(ToOwned::to_owned);
    let enabled = tbl.get("enabled").and_then(Item::as_bool);
    let env = toml_string_map(tbl.get("env"));
    let headers = toml_string_map(tbl.get("http_headers"));

    let known = [
        "command",
        "args",
        "cwd",
        "url",
        "bearer_token_env_var",
        "enabled",
        "env",
        "http_headers",
    ];
    let mut extra_field_names: Vec<String> = tbl
        .iter()
        .map(|(k, _)| k.to_string())
        .filter(|k| !known.contains(&k.as_str()))
        .collect();
    extra_field_names.sort();

    NativeMcpEntry {
        name: name.to_string(),
        transport,
        command,
        args,
        cwd,
        url,
        bearer_token_env_var,
        enabled,
        env,
        headers,
        extra_field_names,
        revision: sha256_hex(raw_item.to_string().as_bytes()),
    }
}

fn toml_string_map(item: Option<&Item>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    if let Some(tbl) = item.and_then(Item::as_table_like) {
        for (k, v) in tbl.iter() {
            if let Some(s) = v.as_str() {
                out.insert(k.to_string(), s.to_string());
            } else {
                out.insert(k.to_string(), v.to_string().trim().to_string());
            }
        }
    }
    out
}

fn apply_desired_to_table(tbl: &mut Table, desired: &DesiredMcpEntry) {
    tbl.remove("command");
    tbl.remove("args");
    tbl.remove("cwd");
    tbl.remove("url");
    tbl.remove("bearer_token_env_var");
    tbl.remove("http_headers");
    tbl.remove("env");

    match desired.transport {
        McpTransportKind::Stdio => {
            if let Some(ref cmd) = desired.command {
                tbl.insert("command", toml_edit::value(cmd.clone()));
            }
            if !desired.args.is_empty() {
                let mut arr = Array::new();
                for a in &desired.args {
                    arr.push(a.as_str());
                }
                tbl.insert("args", toml_edit::value(arr));
            }
            if let Some(ref cwd) = desired.cwd {
                if !cwd.trim().is_empty() {
                    tbl.insert("cwd", toml_edit::value(cwd.clone()));
                }
            }
            if !desired.env.is_empty() {
                let mut env_tbl = Table::new();
                for (k, v) in &desired.env {
                    env_tbl.insert(k, toml_edit::value(v.clone()));
                }
                tbl.insert("env", Item::Table(env_tbl));
            }
        }
        McpTransportKind::Http | McpTransportKind::Sse => {
            if let Some(ref url) = desired.url {
                tbl.insert("url", toml_edit::value(url.clone()));
            }
            if let Some(ref var) = desired.bearer_token_env_var {
                if !var.trim().is_empty() {
                    tbl.insert("bearer_token_env_var", toml_edit::value(var.clone()));
                }
            }
            if !desired.headers.is_empty() {
                let mut h_tbl = Table::new();
                for (k, v) in &desired.headers {
                    h_tbl.insert(k, toml_edit::value(v.clone()));
                }
                tbl.insert("http_headers", Item::Table(h_tbl));
            }
        }
    }

    if let Some(enabled) = desired.enabled {
        tbl.insert("enabled", toml_edit::value(enabled));
    }
}
