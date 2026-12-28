//! Shared JSON `mcpServers` config file helper used independently by
//! Global, Claude (top-level `mcpServers` only), and AGY adapters (`#3251`).
//! Preserves all unrelated top-level keys and unknown client-specific fields.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use nession_protocol::contracts::mcp_config::v1::{
    McpAdapterId, McpConfigErrorKind, McpTransportKind, MCP_CONFIG_MAX_FILE_BYTES,
};
use serde_json::{Map, Value};

use crate::ai_context::fs_util::{write_file_atomic, AdvisoryFileLock};
use crate::mcp_config::adapter::{json_entry_revision, DesiredMcpEntry, NativeMcpEntry};
use crate::mcp_config::error::McpConfigDomainError;

pub fn read_json_root(
    adapter_id: &McpAdapterId,
    path: &Path,
) -> Result<Map<String, Value>, McpConfigDomainError> {
    if !path.exists() && fs::symlink_metadata(path).is_err() {
        return Ok(Map::new());
    }
    let meta = fs::symlink_metadata(path).map_err(|err| {
        McpConfigDomainError::for_adapter(
            McpConfigErrorKind::IoError,
            adapter_id.clone(),
            format!("Failed to stat {}: {err}", path.display()),
        )
    })?;
    if meta.file_type().is_symlink() {
        return Err(McpConfigDomainError::for_adapter(
            McpConfigErrorKind::MalformedConfig,
            adapter_id.clone(),
            format!("Refusing whole-config symlink at {}", path.display()),
        ));
    }
    if meta.len() > MCP_CONFIG_MAX_FILE_BYTES {
        return Err(McpConfigDomainError::for_adapter(
            McpConfigErrorKind::MalformedConfig,
            adapter_id.clone(),
            format!("Config file exceeds max size: {}", path.display()),
        ));
    }
    let bytes = fs::read(path).map_err(|err| {
        let kind = if err.kind() == std::io::ErrorKind::PermissionDenied {
            McpConfigErrorKind::PermissionDenied
        } else {
            McpConfigErrorKind::IoError
        };
        McpConfigDomainError::for_adapter(
            kind,
            adapter_id.clone(),
            format!("Failed to read {}: {err}", path.display()),
        )
    })?;
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok(Map::new());
    }
    let parsed: Value = serde_json::from_slice(&bytes).map_err(|err| {
        McpConfigDomainError::for_adapter(
            McpConfigErrorKind::MalformedConfig,
            adapter_id.clone(),
            format!("Malformed JSON in {}: {err}", path.display()),
        )
    })?;
    match parsed {
        Value::Object(map) => Ok(map),
        _ => Err(McpConfigDomainError::for_adapter(
            McpConfigErrorKind::MalformedConfig,
            adapter_id.clone(),
            format!("Expected top-level JSON object in {}", path.display()),
        )),
    }
}

pub fn list_json_mcp_servers(
    adapter_id: &McpAdapterId,
    path: &Path,
    allow_legacy_server_url: bool,
) -> Result<Vec<NativeMcpEntry>, McpConfigDomainError> {
    let root = read_json_root(adapter_id, path)?;
    let Some(servers_val) = root.get("mcpServers") else {
        return Ok(Vec::new());
    };
    let Value::Object(servers) = servers_val else {
        return Err(McpConfigDomainError::for_adapter(
            McpConfigErrorKind::MalformedConfig,
            adapter_id.clone(),
            format!("'mcpServers' in {} must be a JSON object", path.display()),
        ));
    };

    let mut out = Vec::with_capacity(servers.len());
    for (name, val) in servers {
        let Value::Object(obj) = val else {
            continue;
        };
        out.push(parse_json_entry(name, obj, val, allow_legacy_server_url));
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

fn parse_json_entry(
    name: &str,
    obj: &Map<String, Value>,
    raw_value: &Value,
    allow_legacy_server_url: bool,
) -> NativeMcpEntry {
    let url = obj
        .get("url")
        .and_then(Value::as_str)
        .or_else(|| {
            if allow_legacy_server_url {
                obj.get("serverUrl").and_then(Value::as_str)
            } else {
                None
            }
        })
        .map(ToOwned::to_owned);
    let command = obj
        .get("command")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let type_str = obj.get("type").and_then(Value::as_str);

    let transport = match type_str {
        Some("sse") => McpTransportKind::Sse,
        Some("http") | Some("streamable-http") | Some("streamableHttp") => McpTransportKind::Http,
        Some("stdio") => McpTransportKind::Stdio,
        _ if url.is_some() => McpTransportKind::Http,
        _ => McpTransportKind::Stdio,
    };

    let args = obj
        .get("args")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let cwd = obj
        .get("cwd")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let enabled = obj
        .get("enabled")
        .and_then(Value::as_bool)
        .or_else(|| obj.get("disabled").and_then(Value::as_bool).map(|d| !d));
    let env = string_map(obj.get("env"));
    let headers = string_map(obj.get("headers"));

    let known = [
        "type",
        "command",
        "args",
        "cwd",
        "url",
        "serverUrl",
        "env",
        "headers",
        "enabled",
        "disabled",
    ];
    let mut extra_field_names: Vec<String> = obj
        .keys()
        .filter(|k| !known.contains(&k.as_str()))
        .cloned()
        .collect();
    extra_field_names.sort();

    NativeMcpEntry {
        name: name.to_string(),
        transport,
        command,
        args,
        cwd,
        url,
        bearer_token_env_var: None,
        enabled,
        env,
        headers,
        extra_field_names,
        revision: json_entry_revision(raw_value),
    }
}

fn string_map(val: Option<&Value>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    if let Some(Value::Object(map)) = val {
        for (k, v) in map {
            if let Some(s) = v.as_str() {
                out.insert(k.clone(), s.to_string());
            } else {
                out.insert(k.clone(), v.to_string());
            }
        }
    }
    out
}

pub fn build_json_entry(
    desired: &DesiredMcpEntry,
    existing: Option<&Map<String, Value>>,
    include_type_field: bool,
    include_enabled_field: bool,
) -> Value {
    let mut obj = existing.cloned().unwrap_or_default();

    // Remove transport-conflicting fields we own.
    obj.remove("command");
    obj.remove("args");
    obj.remove("cwd");
    obj.remove("url");
    obj.remove("serverUrl");
    obj.remove("headers");

    if include_type_field {
        let t = match desired.transport {
            McpTransportKind::Stdio => "stdio",
            McpTransportKind::Http => "http",
            McpTransportKind::Sse => "sse",
        };
        obj.insert("type".to_string(), Value::String(t.to_string()));
    } else if desired.transport == McpTransportKind::Stdio {
        obj.remove("type");
    }

    match desired.transport {
        McpTransportKind::Stdio => {
            if let Some(ref cmd) = desired.command {
                obj.insert("command".to_string(), Value::String(cmd.clone()));
            }
            if !desired.args.is_empty() {
                obj.insert(
                    "args".to_string(),
                    Value::Array(desired.args.iter().cloned().map(Value::String).collect()),
                );
            }
            if let Some(ref cwd) = desired.cwd {
                if !cwd.trim().is_empty() {
                    obj.insert("cwd".to_string(), Value::String(cwd.clone()));
                }
            }
        }
        McpTransportKind::Http | McpTransportKind::Sse => {
            if let Some(ref url) = desired.url {
                obj.insert("url".to_string(), Value::String(url.clone()));
            }
            if !desired.headers.is_empty() {
                let mut h = Map::new();
                for (k, v) in &desired.headers {
                    h.insert(k.clone(), Value::String(v.clone()));
                }
                obj.insert("headers".to_string(), Value::Object(h));
            }
        }
    }

    if !desired.env.is_empty() {
        let mut e = Map::new();
        for (k, v) in &desired.env {
            e.insert(k.clone(), Value::String(v.clone()));
        }
        obj.insert("env".to_string(), Value::Object(e));
    } else {
        obj.remove("env");
    }

    if include_enabled_field {
        if let Some(enabled) = desired.enabled {
            obj.insert("enabled".to_string(), Value::Bool(enabled));
        }
    }

    Value::Object(obj)
}

pub fn write_json_mcp_entry(
    adapter_id: &McpAdapterId,
    path: &Path,
    desired: &DesiredMcpEntry,
    preserve_existing_unknowns: bool,
    include_type_field: bool,
    include_enabled_field: bool,
) -> Result<String, McpConfigDomainError> {
    let lock_path = path.with_extension("nession.lock");
    let _lock = AdvisoryFileLock::acquire(&lock_path).map_err(|err| {
        McpConfigDomainError::for_adapter(McpConfigErrorKind::IoError, adapter_id.clone(), err)
    })?;
    let mut root = read_json_root(adapter_id, path)?;
    let servers = root
        .entry("mcpServers".to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    let Value::Object(servers_map) = servers else {
        return Err(McpConfigDomainError::for_adapter(
            McpConfigErrorKind::MalformedConfig,
            adapter_id.clone(),
            format!("'mcpServers' in {} must be a JSON object", path.display()),
        ));
    };
    let existing_obj = if preserve_existing_unknowns {
        servers_map.get(&desired.name).and_then(Value::as_object)
    } else {
        None
    };
    let new_entry = build_json_entry(
        desired,
        existing_obj,
        include_type_field,
        include_enabled_field,
    );
    let revision = json_entry_revision(&new_entry);
    servers_map.insert(desired.name.clone(), new_entry);

    let mut encoded = serde_json::to_vec_pretty(&Value::Object(root)).map_err(|err| {
        McpConfigDomainError::for_adapter(
            McpConfigErrorKind::IoError,
            adapter_id.clone(),
            format!("Failed to serialize JSON config: {err}"),
        )
    })?;
    encoded.push(b'\n');
    write_file_atomic(path, &encoded, Some(0o600)).map_err(|err| {
        McpConfigDomainError::for_adapter(McpConfigErrorKind::IoError, adapter_id.clone(), err)
    })?;
    Ok(revision)
}

pub fn remove_json_mcp_entry(
    adapter_id: &McpAdapterId,
    path: &Path,
    name: &str,
) -> Result<(), McpConfigDomainError> {
    let lock_path = path.with_extension("nession.lock");
    let _lock = AdvisoryFileLock::acquire(&lock_path).map_err(|err| {
        McpConfigDomainError::for_adapter(McpConfigErrorKind::IoError, adapter_id.clone(), err)
    })?;
    let mut root = read_json_root(adapter_id, path)?;
    let Some(Value::Object(servers_map)) = root.get_mut("mcpServers") else {
        return Err(McpConfigDomainError::for_adapter(
            McpConfigErrorKind::NotFound,
            adapter_id.clone(),
            format!("MCP server '{name}' not found"),
        ));
    };
    if servers_map.remove(name).is_none() {
        return Err(McpConfigDomainError::for_adapter(
            McpConfigErrorKind::NotFound,
            adapter_id.clone(),
            format!("MCP server '{name}' not found"),
        ));
    }
    let mut encoded = serde_json::to_vec_pretty(&Value::Object(root)).map_err(|err| {
        McpConfigDomainError::for_adapter(
            McpConfigErrorKind::IoError,
            adapter_id.clone(),
            format!("Failed to serialize JSON config: {err}"),
        )
    })?;
    encoded.push(b'\n');
    write_file_atomic(path, &encoded, Some(0o600)).map_err(|err| {
        McpConfigDomainError::for_adapter(McpConfigErrorKind::IoError, adapter_id.clone(), err)
    })?;
    Ok(())
}
