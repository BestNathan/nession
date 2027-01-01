//! Shared `#5819` connector-safe schema normalizer, bounds enrichment, and
//! error mapping helpers for the 8 first-party Work MCP tools (`#5879`).
//!
//! Strictly delegates validation and error classification to
//! `nession_protocol::contracts::work::v1` and reuses the connector-safe
//! normalization contract from [`crate::tools::project_schema`].

use nession_protocol::contracts::work::v1::{
    WORK_AGENT_ID_MAX_CHARS, WORK_DESCRIPTION_MAX_CHARS, WORK_INSTANCE_ID_MAX_CHARS,
    WORK_OPERATION_REQUEST_ID_MAX_CHARS, WORK_PROJECT_ID_MAX_CHARS, WORK_PROVIDER_ID_MAX_CHARS,
    WORK_SESSION_ID_MAX_CHARS, WORK_TITLE_MAX_CHARS,
};
use serde_json::{json, Map, Value};

use crate::error::{ToolError, ToolErrorKind};
use crate::tools::project_schema::{LOCATION_ID_PATTERN, PROJECT_ID_PATTERN};

pub(crate) const WORK_ID_PATTERN: &str =
    "^work-[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$";
pub(crate) const WORK_BINDING_ID_PATTERN: &str =
    "^wb-[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$";

/// Map a Server `server.work.*` refusal into a canonical lowercase [`ToolError`].
pub(crate) fn map_work_server_error(
    error_kind: Option<&str>,
    error: Option<String>,
    fallback: &str,
) -> ToolError {
    let message = error.unwrap_or_else(|| fallback.to_string());
    let kind = match error_kind {
        Some("invalid") | Some("invalid_argument") => ToolErrorKind::InvalidArgument,
        Some("not_found") => ToolErrorKind::NotFound,
        Some("conflict") => ToolErrorKind::Conflict,
        Some("unavailable") | Some("unauthorized") => ToolErrorKind::Unavailable,
        Some("timeout") => ToolErrorKind::Timeout,
        Some("unsupported") => ToolErrorKind::Unsupported,
        _ => ToolErrorKind::Backend,
    };
    ToolError::new(kind, message)
}

/// Build a `#5819`-compliant connector-safe JSON Schema for one of the 8 Work
/// MCP tools (`#5879`).
pub(crate) fn connector_safe_work_schema<T: schemars::JsonSchema>() -> Map<String, Value> {
    let mut value = Value::Object(crate::tools::project_schema::connector_safe_schema::<T>());
    apply_work_constraints(&mut value);
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

pub(crate) fn set_schema_examples(schema: &mut Map<String, Value>, examples: Value) {
    schema.insert("examples".to_string(), examples);
}

fn apply_work_constraints(node: &mut Value) {
    fn walk(value: &mut Value, field_name: Option<&str>) {
        let Some(map) = value.as_object_mut() else {
            return;
        };
        if let Some(name) = field_name {
            if let Some(desc) = fallback_work_field_description(name) {
                map.entry("description".to_string())
                    .or_insert_with(|| Value::String(desc.to_string()));
            }
            apply_field_bounds(name, map);
        }
        if let Some(Value::Object(props)) = map.get_mut("properties") {
            for (k, v) in props.iter_mut() {
                walk(v, Some(k.as_str()));
            }
        }
        if let Some(items) = map.get_mut("items") {
            walk(items, field_name);
        }
        if let Some(Value::Array(branches)) = map.get_mut("anyOf") {
            for b in branches.iter_mut() {
                walk(b, field_name);
            }
        }
    }

    walk(node, None);
}

fn apply_field_bounds(name: &str, map: &mut Map<String, Value>) {
    let is_str = map.get("type").and_then(Value::as_str) == Some("string");
    let is_int = map.get("type").and_then(Value::as_str) == Some("integer");

    if is_str {
        match name {
            "work_id" => {
                map.insert("pattern".to_string(), json!(WORK_ID_PATTERN));
                map.insert("minLength".to_string(), json!(41));
                map.insert("maxLength".to_string(), json!(41));
            }
            "binding_id" => {
                map.insert("pattern".to_string(), json!(WORK_BINDING_ID_PATTERN));
                map.insert("minLength".to_string(), json!(39));
                map.insert("maxLength".to_string(), json!(39));
            }
            "work_ref_key" => {
                map.insert("minLength".to_string(), json!(1));
                map.insert("maxLength".to_string(), json!(512));
            }
            "title" => {
                map.insert("minLength".to_string(), json!(1));
                map.insert("maxLength".to_string(), json!(WORK_TITLE_MAX_CHARS));
            }
            "description" => {
                map.insert("maxLength".to_string(), json!(WORK_DESCRIPTION_MAX_CHARS));
            }
            "project_id" => {
                map.insert("pattern".to_string(), json!(PROJECT_ID_PATTERN));
                map.insert("minLength".to_string(), json!(1));
                map.insert("maxLength".to_string(), json!(WORK_PROJECT_ID_MAX_CHARS));
            }
            "location_id" => {
                map.insert("pattern".to_string(), json!(LOCATION_ID_PATTERN));
                map.insert("minLength".to_string(), json!(40));
                map.insert("maxLength".to_string(), json!(40));
            }
            "agent_id" => {
                map.insert("minLength".to_string(), json!(1));
                map.insert("maxLength".to_string(), json!(WORK_AGENT_ID_MAX_CHARS));
            }
            "session_id" => {
                map.insert("minLength".to_string(), json!(1));
                map.insert("maxLength".to_string(), json!(WORK_SESSION_ID_MAX_CHARS));
            }
            "instance_id" => {
                map.insert("minLength".to_string(), json!(1));
                map.insert("maxLength".to_string(), json!(WORK_INSTANCE_ID_MAX_CHARS));
            }
            "provider_id" => {
                map.insert("minLength".to_string(), json!(1));
                map.insert("maxLength".to_string(), json!(WORK_PROVIDER_ID_MAX_CHARS));
            }
            "operation_request_id" => {
                map.insert("minLength".to_string(), json!(1));
                map.insert(
                    "maxLength".to_string(),
                    json!(WORK_OPERATION_REQUEST_ID_MAX_CHARS),
                );
            }
            _ => {}
        }
    }

    if is_int
        && matches!(
            name,
            "created_at" | "updated_at" | "bound_at" | "dispatched_at"
        )
    {
        map.insert("minimum".to_string(), json!(0));
    }
}

fn fallback_work_field_description(name: &str) -> Option<&'static str> {
    match name {
        "checkout_mode" => {
            Some("Optional default checkout mode for Sessions dispatched on this Work (`direct` or `worktree`).")
        }
        "status" => Some("Native Work lifecycle status (`open`, `in_progress`, `done`, or `archived`)."),
        "work_ref_kind" => Some("Work source kind (`native` or `github_issue`)."),
        "relation_state" => Some("Work–Session assignment state (`queued`, `active`, or `done`)."),
        _ => None,
    }
}
