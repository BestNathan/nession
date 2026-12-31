//! Shared `#5819` connector-safe schema normalizer, validation, and error
//! mapping helpers for the 4 new non-destructive Project / Location MCP tools
//! (`#5820`).
//!
//! Scoped strictly to these 4 new tools so legacy tools owned concurrently by
//! `#5819` remain untouched.

use nession_protocol::contracts::project::v1::{
    is_valid_env_filename, LocationCheckoutMode, LocationCheckoutPolicy, ProjectSessionDefaults,
    ProjectSource, RootProtection, PROJECT_AGENT_ID_MAX_CHARS, PROJECT_DEFAULT_REF_MAX_CHARS,
    PROJECT_DESCRIPTION_MAX_CHARS, PROJECT_ENV_PROFILE_ID_MAX_CHARS, PROJECT_ENV_PROFILE_LIMIT,
    PROJECT_LOCATION_LIMIT, PROJECT_LOCATION_NAME_MAX_CHARS, PROJECT_MANAGED_LOWER_LIMIT,
    PROJECT_NAME_MAX_CHARS, PROJECT_PATH_MAX_CHARS, PROJECT_REF_MAX_CHARS,
    PROJECT_REPOSITORY_URL_MAX_CHARS, PROJECT_WORKTREE_BASE_DIR_MAX_CHARS,
};
use nession_protocol::contracts::session::v1::ManagedToolchainRequest;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::error::{ToolError, ToolErrorKind};
use crate::tool::schema_for;

pub(crate) const PROJECT_ID_PATTERN: &str =
    "^project-[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$";
pub(crate) const LOCATION_ID_PATTERN: &str =
    "^loc-[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$";
pub(crate) const WORKSPACE_ID_PATTERN: &str =
    "^ws_[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$";
pub(crate) const UUID_PATTERN: &str =
    "^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$";
pub(crate) const SHA256_DIGEST_PATTERN: &str = "^sha256:[0-9a-f]{64}$";
pub(crate) const ENV_FILENAME_PATTERN: &str = "^[^/\\\\\\s]+\\.env$";

/// Strict connector-safe `Existing` / `Managed` Location discriminator input
/// (`#5819`, `#5820`). Never accepts untagged legacy input or host cache paths
/// on `managed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum LocationKindArg {
    /// User-owned host directory on an Agent. Deleting the Project or Location
    /// never deletes host files or Git worktrees.
    Existing {
        /// Agent node ID owning this directory (from `nession_server_list_agents`; 1..=128 chars, no whitespace).
        agent_id: String,
        /// Absolute directory path on that Agent (1..=4096 chars, no `..` or control chars).
        path: String,
    },
    /// Agent-owned persistent/EROFS Overlay Workspace (`ws_<uuid>`). Never
    /// accepts or exposes a physical host cache path.
    Managed {
        /// Agent node ID owning this managed Workspace (from `nession_server_list_agents`; 1..=128 chars, no whitespace).
        agent_id: String,
        /// Opaque Agent-minted Workspace ID (`ws_<uuid>`, lowercase UUID).
        workspace_id: String,
        /// Optional ordered immutable EROFS lower layer digests (`sha256:<64 lowercase hex>`, max 16; from `nession_server_image_list`).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        lower_digests: Vec<String>,
        /// Optional Base Runtime EROFS image digest (`sha256:<64 lowercase hex>`; from `nession_server_image_list`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base_digest: Option<String>,
        /// Optional read-only toolchain artifacts mounted at `/opt/<name>` (digests from `nession_server_image_list`).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        toolchains: Vec<ToolchainArg>,
    },
}

/// Strict toolchain reference for a `managed` Location.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ToolchainArg {
    /// Immutable EROFS artifact digest (`sha256:<64 lowercase hex>`; from `nession_server_image_list`).
    pub digest: String,
    /// Optional mount target override (e.g. `/opt/rust`); absent lets the manifest propose a default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
}

/// Strict `LocationCheckoutPolicy` input argument.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CheckoutPolicyArg {
    /// Default checkout mode for new Sessions (`direct` or `worktree`; defaults to `direct`).
    #[serde(default)]
    pub default_mode: LocationCheckoutMode,
    /// Direct-root checkout protection policy (`none`, `warn`, or `forbid_direct`; defaults to `none`).
    #[serde(default)]
    pub root_protection: RootProtection,
    /// Optional override directory for Nession-managed worktrees (1..=4096 chars, no `..` or control chars).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_base_dir: Option<String>,
    /// Optional default base Git ref for new worktrees (e.g. `origin/main`; <=255 chars).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_base_ref: Option<String>,
    /// Whether `new_worktree` runs `git fetch` first and fails closed on fetch error (defaults to `false`).
    #[serde(default)]
    pub fetch_before_worktree: bool,
}

impl From<CheckoutPolicyArg> for LocationCheckoutPolicy {
    fn from(arg: CheckoutPolicyArg) -> Self {
        Self {
            default_mode: arg.default_mode,
            root_protection: arg.root_protection,
            worktree_base_dir: arg.worktree_base_dir,
            default_base_ref: arg.default_base_ref,
            fetch_before_worktree: arg.fetch_before_worktree,
        }
    }
}

impl From<LocationKindArg> for nession_protocol::contracts::project::v1::LocationKind {
    fn from(arg: LocationKindArg) -> Self {
        match arg {
            LocationKindArg::Existing { agent_id, path } => Self::Existing { agent_id, path },
            LocationKindArg::Managed {
                agent_id,
                workspace_id,
                lower_digests,
                base_digest,
                toolchains,
            } => Self::Managed {
                agent_id,
                workspace_id,
                lower_digests,
                base_digest,
                toolchains: toolchains
                    .into_iter()
                    .map(|tc| ManagedToolchainRequest {
                        digest: tc.digest,
                        target: tc.target,
                    })
                    .collect(),
            },
        }
    }
}

/// Strict `ProjectSource` input argument (declarative only; never clones).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProjectSourceArg {
    /// Declarative Git repository URL (`https://`, `ssh://`, `git://`, or `user@host:path`; 1..=2048 chars).
    pub repository_url: String,
    /// Declarative Git branch name or full commit SHA (1..=255 chars; no whitespace or `..`).
    #[serde(rename = "ref")]
    pub reference: String,
}

impl From<ProjectSourceArg> for ProjectSource {
    fn from(arg: ProjectSourceArg) -> Self {
        Self {
            repository_url: arg.repository_url,
            reference: arg.reference,
        }
    }
}

/// Strict `ProjectSessionDefaults` input argument (link-only ENV names).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SessionDefaultsArg {
    /// Optional preferred shell reference for new Sessions (1..=256 chars, no control chars).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<String>,
    /// Ordered Server ENV profile filenames (max 32, each `*.env`, <=128 chars; from `nession_server_env_list`). Names only; never contains secrets.
    #[serde(default)]
    pub env_profile_ids: Vec<String>,
    /// Optional preferred Sandbox policy reference for new Sessions (1..=256 chars, no control chars).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox_policy_ref: Option<String>,
}

impl From<SessionDefaultsArg> for ProjectSessionDefaults {
    fn from(arg: SessionDefaultsArg) -> Self {
        Self {
            shell: arg.shell,
            env_profile_ids: arg.env_profile_ids,
            sandbox_policy_ref: arg.sandbox_policy_ref,
        }
    }
}

/// Validate strict ENV filename syntax (`*.env`, no traversal/separators) on
/// MCP Project write tools fail-closed (`#5820`).
pub(crate) fn validate_env_profile_filenames(
    defaults: Option<&ProjectSessionDefaults>,
) -> Result<(), ToolError> {
    let Some(defaults) = defaults else {
        return Ok(());
    };
    for name in &defaults.env_profile_ids {
        let trimmed = name.trim();
        if !is_valid_env_filename(trimmed) {
            return Err(ToolError::with_reason(
                ToolErrorKind::InvalidArgument,
                "invalid_env_filename",
                format!(
                    "ENV profile reference `{name}` must be a valid `*.env` filename (<=128 chars, no whitespace, path separators, or `..`). Discover names via `nession_server_env_list`."
                ),
            ));
        }
    }
    Ok(())
}

/// Validate a caller-supplied UUID `request_id` and return its canonical
/// hyphenated form (`#5820`).
pub(crate) fn classify_and_validate_uuid(raw: &str) -> Result<String, ToolError> {
    let trimmed = raw.trim();
    let parsed = uuid::Uuid::parse_str(trimmed).map_err(|_| {
        ToolError::with_reason(
            ToolErrorKind::InvalidArgument,
            "invalid_request_id",
            "`request_id` must be a valid UUID (e.g. `11111111-1111-4111-8111-111111111111`)",
        )
    })?;
    Ok(parsed.hyphenated().to_string())
}

/// Reject forbidden host path keys on `managed` Locations BEFORE serde
/// deserialization so callers receive `reason: "host_path_forbidden"` (`#5820`).
pub(crate) fn reject_managed_host_path(raw: &Map<String, Value>) -> Result<(), ToolError> {
    fn check_kind(kind: &Value) -> Result<(), ToolError> {
        let Some(obj) = kind.as_object() else {
            return Ok(());
        };
        if obj.get("type").and_then(Value::as_str) != Some("managed") {
            return Ok(());
        }
        for forbidden in ["path", "host_path", "cache_path"] {
            if obj.contains_key(forbidden) {
                return Err(ToolError::with_reason(
                    ToolErrorKind::InvalidArgument,
                    "host_path_forbidden",
                    format!(
                        "Managed Locations never accept or expose physical host cache paths (forbidden field `{forbidden}`). Use opaque `workspace_id` (`ws_<uuid>`) and immutable digests instead."
                    ),
                ));
            }
        }
        Ok(())
    }

    if let Some(kind) = raw.get("kind") {
        check_kind(kind)?;
    }
    if let Some(locations) = raw.get("locations").and_then(Value::as_array) {
        for loc in locations {
            if let Some(kind) = loc.get("kind") {
                check_kind(kind)?;
            }
        }
    }
    Ok(())
}

/// Map a Server Project/Location refusal into a canonical lowercase
/// [`ToolError`] preserving `reason`, `current_revision`, and remediation text.
pub(crate) fn map_project_server_error(
    error_kind: Option<&str>,
    reason: Option<&str>,
    current_revision: Option<u64>,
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
    let mut err = match reason {
        Some(r) => ToolError::with_reason(kind, r, message),
        None => ToolError::new(kind, message),
    };
    if let Some(rev) = current_revision {
        err = err.with_current_revision(rev);
    }
    err
}

/// Build a `#5819`-compliant connector-safe JSON Schema for one of the 4 new
/// Project/Location MCP tools.
pub(crate) fn connector_safe_schema<T: schemars::JsonSchema>() -> Map<String, Value> {
    let raw = schema_for::<T>();
    let defs = raw
        .get("$defs")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut value = Value::Object(raw);
    if let Value::Object(ref mut map) = value {
        map.remove("$defs");
    }
    normalize_node(&mut value, &defs, &mut Vec::new());
    apply_project_constraints(&mut value);
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

fn normalize_node(node: &mut Value, defs: &Map<String, Value>, stack: &mut Vec<String>) {
    // 1. Expand `$ref` inline (preserving sibling annotations such as `description`).
    if let Some(ref_str) = node.get("$ref").and_then(Value::as_str).map(str::to_owned) {
        if let Some(name) = ref_str.strip_prefix("#/$defs/") {
            if !stack.iter().any(|s| s == name) {
                if let Some(target) = defs.get(name) {
                    let mut expanded = target.clone();
                    if let (Value::Object(orig), Value::Object(ref mut exp)) =
                        (node.clone(), &mut expanded)
                    {
                        for (k, v) in orig {
                            if k != "$ref" {
                                exp.insert(k, v);
                            }
                        }
                    }
                    *node = expanded;
                    stack.push(name.to_string());
                    normalize_node(node, defs, stack);
                    stack.pop();
                    return;
                }
            }
        }
    }

    let Some(map) = node.as_object_mut() else {
        return;
    };
    map.remove("$defs");

    // 2. Recursively normalize children first.
    if let Some(Value::Object(props)) = map.get_mut("properties") {
        for v in props.values_mut() {
            normalize_node(v, defs, stack);
        }
    }
    if let Some(items) = map.get_mut("items") {
        normalize_node(items, defs, stack);
    }
    if let Some(Value::Array(branches)) = map.get_mut("oneOf") {
        for b in branches.iter_mut() {
            normalize_node(b, defs, stack);
        }
    }
    if let Some(Value::Array(branches)) = map.get_mut("anyOf") {
        for b in branches.iter_mut() {
            normalize_node(b, defs, stack);
        }
    }
    if let Some(Value::Array(branches)) = map.get_mut("allOf") {
        for b in branches.iter_mut() {
            normalize_node(b, defs, stack);
        }
    }

    // 3. Convert single-value `const` into `type` + `enum` (zero `const` keywords).
    if let Some(const_val) = map.remove("const") {
        if let Some(s) = const_val.as_str() {
            map.entry("type".to_string())
                .or_insert_with(|| Value::String("string".to_string()));
            map.insert("enum".to_string(), json!([s]));
        } else {
            map.insert("enum".to_string(), json!([const_val]));
        }
    }

    // 4. Convert `oneOf` into either a plain string `enum` or a flat `anyOf`.
    if let Some(Value::Array(branches)) = map.remove("oneOf") {
        if let Some(enum_values) = try_extract_string_enum(&branches) {
            map.insert("type".to_string(), Value::String("string".to_string()));
            map.insert("enum".to_string(), Value::Array(enum_values));
        } else {
            let mut flat = Vec::new();
            for b in branches {
                flatten_into_any_of(b, &mut flat);
            }
            if let Some(Value::Array(existing)) = map.remove("anyOf") {
                for b in existing {
                    flatten_into_any_of(b, &mut flat);
                }
            }
            map.insert("anyOf".to_string(), Value::Array(flat));
        }
    }

    // 5. Flatten `allOf` with a single branch (schemars emits this for doc+ref).
    if let Some(Value::Array(branches)) = map.remove("allOf") {
        if branches.len() == 1 {
            let single = branches.into_iter().next().unwrap_or(Value::Null);
            if let Value::Object(single_map) = single {
                for (k, v) in single_map {
                    map.entry(k).or_insert(v);
                }
            }
        } else if !branches.is_empty() {
            map.insert("allOf".to_string(), Value::Array(branches));
        }
    }

    // 6. Flatten nested `anyOf`.
    if let Some(Value::Array(branches)) = map.remove("anyOf") {
        let mut flat = Vec::new();
        for b in branches {
            flatten_into_any_of(b, &mut flat);
        }
        map.insert("anyOf".to_string(), Value::Array(flat));
    }

    // 7. Convert array-typed nullable `"type": ["T", "null"]` into uniform `anyOf`.
    if let Some(Value::Array(types)) = map.get("type").cloned() {
        let has_null = types.iter().any(|t| t.as_str() == Some("null"));
        let non_null: Vec<Value> = types
            .into_iter()
            .filter(|t| t.as_str() != Some("null"))
            .collect();
        if has_null && non_null.len() == 1 {
            let Some(non_null_type) = non_null.into_iter().next() else {
                return;
            };
            map.remove("type");
            let mut non_null_branch = Map::new();
            non_null_branch.insert("type".to_string(), non_null_type);
            for key in [
                "format",
                "pattern",
                "minLength",
                "maxLength",
                "minimum",
                "maximum",
                "items",
                "minItems",
                "maxItems",
                "properties",
                "required",
                "additionalProperties",
                "enum",
            ] {
                if let Some(v) = map.remove(key) {
                    non_null_branch.insert(key.to_string(), v);
                }
            }
            let mut branches = vec![Value::Object(non_null_branch), json!({ "type": "null" })];
            if let Some(Value::Array(existing)) = map.remove("anyOf") {
                let mut flat = Vec::new();
                for b in branches.drain(..) {
                    flatten_into_any_of(b, &mut flat);
                }
                for b in existing {
                    flatten_into_any_of(b, &mut flat);
                }
                branches = flat;
            }
            map.insert("anyOf".to_string(), Value::Array(branches));
        }
    }

    // 8. Ensure every object node explicitly sets `additionalProperties: false`.
    let is_object =
        map.get("type").and_then(Value::as_str) == Some("object") || map.contains_key("properties");
    if is_object {
        map.entry("type".to_string())
            .or_insert_with(|| Value::String("object".to_string()));
        map.insert("additionalProperties".to_string(), Value::Bool(false));
    }

    // 9. Remove non-business or redundant document keys.
    map.remove("title");
    map.remove("$schema");
}

fn try_extract_string_enum(branches: &[Value]) -> Option<Vec<Value>> {
    if branches.is_empty() {
        return None;
    }
    let mut values = Vec::with_capacity(branches.len());
    for branch in branches {
        let obj = branch.as_object()?;
        if obj.get("type").and_then(Value::as_str) != Some("string") {
            return None;
        }
        let enum_arr = obj.get("enum")?.as_array()?;
        let first = enum_arr.first()?;
        if enum_arr.len() != 1 || !first.is_string() {
            return None;
        }
        values.push(first.clone());
    }
    Some(values)
}

fn flatten_into_any_of(branch: Value, out: &mut Vec<Value>) {
    if let Value::Object(ref map) = branch {
        if map.len() == 1 {
            if let Some(Value::Array(inner)) = map.get("anyOf") {
                for item in inner {
                    flatten_into_any_of(item.clone(), out);
                }
                return;
            }
        }
        if map.get("type").is_none() && map.get("properties").is_none() && map.get("enum").is_none()
        {
            if let Some(Value::Array(inner)) = map.get("anyOf") {
                for item in inner {
                    flatten_into_any_of(item.clone(), out);
                }
                return;
            }
        }
    }
    if !out.contains(&branch) {
        out.push(branch);
    }
}

/// Apply canonical `#5819` JSON Schema bounds, patterns, formats, and
/// missing serde-synthesized discriminator/output descriptions uniformly.
fn apply_project_constraints(node: &mut Value) {
    fn walk(value: &mut Value, field_name: Option<&str>) {
        let Some(map) = value.as_object_mut() else {
            return;
        };

        // Ensure object nodes inside `anyOf` also close unknown fields.
        if map.get("type").and_then(Value::as_str) == Some("object")
            || map.contains_key("properties")
        {
            map.insert("additionalProperties".to_string(), Value::Bool(false));
        }

        // Document serde-synthesized `LocationKind` tag property `type`.
        if field_name == Some("type") {
            map.entry("description".to_string()).or_insert_with(|| {
                Value::String(
                    "Location kind discriminator (`existing` for user-owned host directories, or `managed` for Agent-owned persistent/EROFS workspaces)."
                        .to_string(),
                )
            });
        }

        // Fill descriptions on known contract fields that lack doc comments in `v1.rs`.
        if let Some(name) = field_name {
            if let Some(desc) = fallback_field_description(name) {
                map.entry("description".to_string())
                    .or_insert_with(|| Value::String(desc.to_string()));
            }
            apply_field_constraints(name, map);
        }

        // Walk nested properties, items, and `anyOf` branches.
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

fn apply_field_constraints(name: &str, map: &mut Map<String, Value>) {
    let is_str = map.get("type").and_then(Value::as_str) == Some("string");
    let is_int = map.get("type").and_then(Value::as_str) == Some("integer");
    let is_arr = map.get("type").and_then(Value::as_str) == Some("array");

    if is_str {
        match name {
            "project_id" => {
                map.insert("pattern".to_string(), json!(PROJECT_ID_PATTERN));
                map.insert("minLength".to_string(), json!(44));
                map.insert("maxLength".to_string(), json!(44));
            }
            "location_id" => {
                map.insert("pattern".to_string(), json!(LOCATION_ID_PATTERN));
                map.insert("minLength".to_string(), json!(40));
                map.insert("maxLength".to_string(), json!(40));
            }
            "workspace_id" => {
                map.insert("pattern".to_string(), json!(WORKSPACE_ID_PATTERN));
                map.insert("minLength".to_string(), json!(39));
                map.insert("maxLength".to_string(), json!(39));
            }
            "request_id" => {
                map.insert("format".to_string(), json!("uuid"));
                map.insert("pattern".to_string(), json!(UUID_PATTERN));
            }
            "image_digest" | "base_digest" | "digest" | "lower_digests" => {
                map.insert("pattern".to_string(), json!(SHA256_DIGEST_PATTERN));
                map.insert("minLength".to_string(), json!(71));
                map.insert("maxLength".to_string(), json!(71));
            }
            "env_profile_ids" => {
                map.insert("pattern".to_string(), json!(ENV_FILENAME_PATTERN));
                map.insert("minLength".to_string(), json!(5));
                map.insert(
                    "maxLength".to_string(),
                    json!(PROJECT_ENV_PROFILE_ID_MAX_CHARS),
                );
            }
            "agent_id" => {
                map.insert("minLength".to_string(), json!(1));
                map.insert("maxLength".to_string(), json!(PROJECT_AGENT_ID_MAX_CHARS));
            }
            "path" => {
                map.insert("minLength".to_string(), json!(1));
                map.insert("maxLength".to_string(), json!(PROJECT_PATH_MAX_CHARS));
            }
            "worktree_base_dir" => {
                map.insert("minLength".to_string(), json!(1));
                map.insert(
                    "maxLength".to_string(),
                    json!(PROJECT_WORKTREE_BASE_DIR_MAX_CHARS),
                );
            }
            "default_base_ref" | "ref" => {
                map.insert("minLength".to_string(), json!(1));
                map.insert("maxLength".to_string(), json!(PROJECT_REF_MAX_CHARS));
            }
            "repository_url" => {
                map.insert("minLength".to_string(), json!(1));
                map.insert(
                    "maxLength".to_string(),
                    json!(PROJECT_REPOSITORY_URL_MAX_CHARS),
                );
            }
            "description" => {
                map.insert(
                    "maxLength".to_string(),
                    json!(PROJECT_DESCRIPTION_MAX_CHARS),
                );
            }
            "shell" | "sandbox_policy_ref" => {
                map.insert("minLength".to_string(), json!(1));
                map.insert(
                    "maxLength".to_string(),
                    json!(PROJECT_DEFAULT_REF_MAX_CHARS),
                );
            }
            "name" => {
                map.insert("minLength".to_string(), json!(1));
                // Location name and Project name both share max 120 chars.
                map.insert(
                    "maxLength".to_string(),
                    json!(PROJECT_NAME_MAX_CHARS.max(PROJECT_LOCATION_NAME_MAX_CHARS)),
                );
            }
            _ => {}
        }
    }

    if is_int {
        if matches!(name, "expected_revision" | "revision") {
            map.insert("minimum".to_string(), json!(1));
        } else if matches!(
            name,
            "created_at" | "updated_at" | "observed_at" | "lease_count" | "used_bytes"
        ) {
            map.insert("minimum".to_string(), json!(0));
        }
    }

    if is_arr {
        match name {
            "locations" => {
                map.insert("maxItems".to_string(), json!(PROJECT_LOCATION_LIMIT));
            }
            "lower_digests" => {
                map.insert("maxItems".to_string(), json!(PROJECT_MANAGED_LOWER_LIMIT));
            }
            "env_profile_ids" => {
                map.insert("maxItems".to_string(), json!(PROJECT_ENV_PROFILE_LIMIT));
            }
            _ => {}
        }
    }
}

fn fallback_field_description(name: &str) -> Option<&'static str> {
    match name {
        "location_id" => Some("Stable Server-minted Project Location identity (`loc-<uuid>`)."),
        "workspace_id" => Some("Opaque Agent-minted Managed Workspace identity (`ws_<uuid>`)."),
        "availability" => Some(
            "Live availability classification returned by the owning Agent (`verified`, `missing`, `not_a_directory`, `agent_offline`, or `permission_denied`).",
        ),
        "detail" => Some("Optional human-readable diagnostic detail from live observation."),
        "git" => Some("Live Git topology and discovered worktrees for an `existing` Location; absent for `managed` Locations or offline Agents."),
        "managed" => Some("Live Agent-observed telemetry for a `managed` Location (strictly omits any physical host cache path); absent for `existing` Locations or offline Agents."),
        "observed_at" => Some("Unix timestamp (seconds) when the observation was recorded."),
        "is_git_repo" => Some("Whether the observed `existing` directory is a Git repository."),
        "repo_root" => Some("Git repository root directory reported by the Agent."),
        "common_dir" => Some("Git common directory path reported by the Agent."),
        "head_branch" => Some("Current checked-out branch name at HEAD, if attached."),
        "dirty" => Some("Whether uncommitted changes were detected in the working tree."),
        "worktrees" => Some("Git worktrees discovered via `git worktree list --porcelain`."),
        "worktree_id" => Some("Deterministic worktree identifier."),
        "path" => Some("Absolute filesystem path reported for an `existing` Location or discovered Git worktree (never present on `managed` Locations)."),
        "branch" => Some("Git branch checked out in this worktree, if attached."),
        "head_sha" => Some("HEAD commit SHA of this worktree."),
        "detached" => Some("Whether this worktree has a detached HEAD."),
        "bare" => Some("Whether this entry represents a bare repository."),
        "locked" => Some("Optional Git worktree lock reason."),
        "prunable" => Some("Optional Git worktree prunable reason."),
        "unpushed" => Some("Whether commits in this worktree are not yet pushed to a remote ref."),
        "ownership" => Some("Worktree ownership classification (`nession_managed`, `attached_existing`, or `external_discovered`)."),
        "bound_session_ids" => Some("Live Nession Session IDs currently bound to this worktree."),
        "status" => Some("Observed lifecycle status of the Agent-owned managed Workspace."),
        "mounted" => Some("Whether the managed Workspace is currently mounted on the Agent."),
        "lease_count" => Some("Number of active leases holding the managed Workspace."),
        "used_bytes" => Some("Observed disk bytes consumed by the managed Workspace, if reported."),
        "overlay_storage" => Some("Whether the managed Workspace uses EROFS overlay storage."),
        "consumers" => Some("Active consumer identifiers currently holding the managed Workspace."),
        "is_default" => Some("Whether this Location is the Project's default Location (at most one per Project)."),
        "lower_digests" => Some("Ordered immutable EROFS lower layer digests (`sha256:<64 lowercase hex>`)."),
        "warnings" => Some("Non-fatal advisory warnings (for example offline Agents or absent referenced ENV/image names)."),
        _ => None,
    }
}

/// Remove the `locations` field if someone inspects the generated schema,
/// and patch `expected_revision` / nullable patch descriptions cleanly.
pub(crate) fn set_schema_examples(schema: &mut Map<String, Value>, examples: Value) {
    schema.insert("examples".to_string(), examples);
}

#[cfg(test)]
pub(crate) fn assert_connector_safe_schema(
    tool_name: &str,
    surface: &str,
    schema: &Map<String, Value>,
) {
    fn visit(tool_name: &str, surface: &str, node: &Value, path: &str, check_props_doc: bool) {
        let Some(map) = node.as_object() else {
            return;
        };
        assert!(
            !map.contains_key("$defs"),
            "{tool_name} {surface} `{path}` must not contain `$defs`"
        );
        assert!(
            !map.contains_key("$ref"),
            "{tool_name} {surface} `{path}` must not contain `$ref`"
        );
        assert!(
            !map.contains_key("const"),
            "{tool_name} {surface} `{path}` must not contain `const`"
        );
        assert!(
            !map.contains_key("oneOf"),
            "{tool_name} {surface} `{path}` must not contain `oneOf`"
        );
        if let Some(t) = map.get("type") {
            assert!(
                !t.is_array(),
                "{tool_name} {surface} `{path}` must not use array-typed `type`: {t}"
            );
        }
        if map.get("type").and_then(Value::as_str) == Some("object")
            || map.contains_key("properties")
        {
            assert_eq!(
                map.get("additionalProperties"),
                Some(&Value::Bool(false)),
                "{tool_name} {surface} `{path}` must set `additionalProperties: false`"
            );
        }
        if let Some(Value::Object(props)) = map.get("properties") {
            for (k, prop) in props {
                let next = if path.is_empty() {
                    k.clone()
                } else {
                    format!("{path}.{k}")
                };
                if check_props_doc {
                    let desc = prop
                        .get("description")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    assert!(
                        !desc.trim().is_empty(),
                        "{tool_name} {surface} property `{next}` is missing a description"
                    );
                }
                visit(tool_name, surface, prop, &next, check_props_doc);
            }
        }
        if let Some(items) = map.get("items") {
            visit(
                tool_name,
                surface,
                items,
                &format!("{path}[]"),
                check_props_doc,
            );
        }
        if let Some(Value::Array(branches)) = map.get("anyOf") {
            for (idx, branch) in branches.iter().enumerate() {
                if let Some(bm) = branch.as_object() {
                    assert!(
                        !bm.contains_key("anyOf") && !bm.contains_key("oneOf"),
                        "{tool_name} {surface} `{path}` has nested anyOf/oneOf at branch {idx}"
                    );
                }
                assert!(
                    !branches[..idx].contains(branch),
                    "{tool_name} {surface} `{path}` has duplicate anyOf branch at index {idx}: {branch}"
                );
                visit(
                    tool_name,
                    surface,
                    branch,
                    &format!("{path}|branch{idx}"),
                    check_props_doc,
                );
            }
        }
    }

    assert_eq!(
        schema.get("type"),
        Some(&Value::String("object".to_string())),
        "{tool_name} {surface} root must be an object"
    );
    visit(tool_name, surface, &Value::Object(schema.clone()), "", true);
}
