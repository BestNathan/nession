//! Credential masking and secret-reference recognition for MCP configs (`#3251`).
//!
//! Security rules:
//! - Literal `env` and `headers` values are NEVER returned in list/get/preview.
//! - `${VAR}` / `${VAR:-default}` references are recognized as non-secret env
//!   variable references so they can be shown and preserved safely across
//!   adapter conversions.
//! - URLs have userinfo and sensitive query parameter values stripped in views.
//! - Revision hashes include the full raw entry (incl. secrets) so concurrent
//!   secret mutations still trigger `RevisionConflict` without leaking values.

use std::collections::BTreeMap;

use nession_protocol::contracts::mcp_config::v1::McpCredentialEntry;
use url::Url;

pub const MASKED_PLACEHOLDER: &str = "••••••";

/// Extract an env var reference if the entire value is `${VAR}` or `${VAR:-default}`.
pub fn parse_env_var_ref(value: &str) -> Option<String> {
    let trimmed = value.trim();
    let inner = trimmed.strip_prefix("${")?.strip_suffix('}')?;
    let var = inner.split(":-").next()?.trim();
    if var.is_empty() {
        return None;
    }
    let mut chars = var.chars();
    let first = chars.next()?;
    if !(first.is_ascii_alphabetic() || first == '_') {
        return None;
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return None;
    }
    Some(var.to_string())
}

/// Convert a map of raw `env` or `headers` values into redacted view entries.
pub fn redact_kv_map(raw: &BTreeMap<String, String>) -> Vec<McpCredentialEntry> {
    raw.iter()
        .map(|(key, value)| {
            if let Some(env_ref) = parse_env_var_ref(value) {
                McpCredentialEntry {
                    key: key.clone(),
                    is_secret: false,
                    env_var_ref: Some(env_ref.clone()),
                    masked_preview: format!("${{{env_ref}}}"),
                }
            } else {
                McpCredentialEntry {
                    key: key.clone(),
                    is_secret: true,
                    env_var_ref: None,
                    masked_preview: MASKED_PLACEHOLDER.to_string(),
                }
            }
        })
        .collect()
}

/// Strip userinfo and secret-looking query values from an MCP URL for display.
pub fn sanitize_url_for_display(raw: &str) -> String {
    let Ok(mut parsed) = Url::parse(raw) else {
        return raw.to_string();
    };
    if !parsed.username().is_empty() || parsed.password().is_some() {
        let _ = parsed.set_username("");
        let _ = parsed.set_password(None);
    }
    if parsed.query().is_some() {
        let pairs: Vec<(String, String)> = parsed
            .query_pairs()
            .map(|(k, v)| {
                let lower = k.to_ascii_lowercase();
                let sensitive = lower.contains("token")
                    || lower.contains("key")
                    || lower.contains("secret")
                    || lower.contains("password")
                    || lower.contains("auth");
                if sensitive {
                    (k.into_owned(), MASKED_PLACEHOLDER.to_string())
                } else {
                    (k.into_owned(), v.into_owned())
                }
            })
            .collect();
        let mut ser = parsed.query_pairs_mut();
        ser.clear();
        for (k, v) in pairs {
            ser.append_pair(&k, &v);
        }
        drop(ser);
    }
    parsed.to_string()
}

/// Validate an HTTP/SSE endpoint URL.
pub fn validate_http_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("URL must not be empty".to_string());
    }
    let parsed = Url::parse(trimmed).map_err(|err| format!("Invalid URL: {err}"))?;
    match parsed.scheme() {
        "http" | "https" => Ok(trimmed.to_string()),
        other => Err(format!(
            "Unsupported URL scheme '{other}'; use http:// or https://"
        )),
    }
}

/// Identify literal secrets that must be excluded when sharing to another adapter.
pub fn list_excluded_credentials(
    env: &BTreeMap<String, String>,
    headers: &BTreeMap<String, String>,
) -> Vec<String> {
    let mut excluded = Vec::new();
    for (k, v) in env {
        if parse_env_var_ref(v).is_none() {
            excluded.push(format!("env.{k}"));
        }
    }
    for (k, v) in headers {
        if parse_env_var_ref(v).is_none() {
            excluded.push(format!("header.{k}"));
        }
    }
    excluded
}
