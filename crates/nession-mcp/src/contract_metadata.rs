//! Single-source per-Tool contract metadata, constraints, prerequisites, and
//! validated call examples for all 64 canonical MCP tools (`#5819`).
//!
//! One owner supplies:
//! * uniform cross-family parameter constraints (`minLength`, `maxLength`,
//!   `pattern`, `format`, `minimum`, `maximum`, `minItems`, `maxItems`);
//! * prerequisite discovery/read tool chains per Tool;
//! * concrete valid `examples` payloads (validated against every Tool's
//!   normalized `inputSchema` by unit tests and `scripts/mcp-compat-gate.mjs`).

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

/// Standard `project-<uuid>` regex pattern enforced across MCP contracts.
pub const PROJECT_ID_PATTERN: &str =
    "^project-[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$";
/// Standard `loc-<uuid>` regex pattern enforced across MCP contracts.
pub const LOCATION_ID_PATTERN: &str =
    "^loc-[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$";
/// Standard `work-<uuid>` regex pattern enforced across Work MCP contracts.
pub const WORK_ID_PATTERN: &str =
    "^work-[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$";
/// Standard `wb-<uuid>` regex pattern enforced across Work binding MCP contracts.
pub const WORK_BINDING_ID_PATTERN: &str =
    "^wb-[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$";
/// Canonical Worker ID pattern (`#5770`, `#5884`).
pub const WORKER_ID_PATTERN: &str = "^worker-[A-Za-z0-9_-]+$";
/// Canonical Timer ID slug pattern (`#3807`, `#5884`).
pub const TIMER_ID_PATTERN: &str = "^[a-z0-9][a-z0-9._-]{0,63}$";
/// Standard RFC 4122 UUID regex pattern enforced on `attempt_id`.
pub const UUID_PATTERN: &str =
    "^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$";
/// Lowercase Session slug rule (`#4614`).
pub const SESSION_NAME_PATTERN: &str = "^[a-z0-9][a-z0-9._-]*$";
/// Canonical OCI / EROFS content digest pattern.
pub const SHA256_DIGEST_PATTERN: &str = "^sha256:[0-9a-f]{64}$";

const EXAMPLE_AGENT_ID: &str = "agent-1";
const EXAMPLE_PROJECT_ID: &str = "project-123e4567-e89b-42d3-a456-426614174000";
const EXAMPLE_LOCATION_ID: &str = "loc-00000000-0000-4000-8000-000000000001";
const EXAMPLE_WORKER_ID: &str = "worker-123e4567-e89b-42d3-a456-426614174000";
const EXAMPLE_TIMER_ID: &str = "timer-daily-review";
const EXAMPLE_RUN_ID: &str = "run-12345678";
const EXAMPLE_UUID: &str = "11111111-1111-4111-8111-111111111111";
const EXAMPLE_DIGEST: &str =
    "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

/// Fields that represent non-empty identity strings across all tool families.
const NON_EMPTY_STRING_FIELDS: &[&str] = &[
    "agent_id",
    "session_id",
    "session",
    "expected_instance_id",
    "expected_session_instance_id",
    "chrome_id",
    "tab_id",
    "lease_id",
    "holder_id",
    "request_id",
    "operation_request_id",
    "provider_id",
    "runtime_instance_id",
    "permission_ref",
    "choice_id",
    "binding_id",
    "conversation_id",
    "alias",
    "storage_scope_id",
    "provider_conversation_id",
    "prompt",
    "working_dir",
    "branch",
    "worktree_path",
    "display_name",
    "url",
    "key",
];

const WORKER_TIMER_NON_EMPTY_STRING_FIELDS: &[&str] = &[
    "worker_id",
    "timer_id",
    "run_id",
    "owner_id",
    "idempotency_key",
    "ref_key",
    "target_session",
    "target_instance_id",
    "session_name",
    "instance_id",
    "base_prompt",
    "prompt",
    "expression",
    "timezone",
];

/// One concrete valid call example exported with a Tool's canonical contract.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallExample {
    /// Short identifier for the scenario (e.g. `project_existing`).
    pub label: String,
    /// Brief description of what this example demonstrates.
    pub description: String,
    /// Valid `tools/call` arguments conforming to `inputSchema`.
    pub arguments: Value,
}

/// Exported metadata for one canonical MCP Tool.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolContractMetadata {
    /// Exact MCP tool name.
    pub name: String,
    /// Ordered prerequisite tools used to obtain IDs, preconditions, or state.
    pub prerequisites: Vec<String>,
    /// Concrete valid call examples.
    pub examples: Vec<ToolCallExample>,
}

/// Apply cross-family semantic constraints (`minLength`, `pattern`, `format`,
/// numeric bounds, array bounds) uniformly to a normalized `inputSchema`.
pub fn apply_input_contract_enrichment(
    tool_name: &str,
    mut schema: Map<String, Value>,
) -> Map<String, Value> {
    enrich_node(tool_name, "", &mut schema);
    schema
}

fn enrich_node(tool_name: &str, path: &str, map: &mut Map<String, Value>) {
    if let Some(Value::Object(properties)) = map.get_mut("properties") {
        for (prop_name, prop_schema) in properties.iter_mut() {
            let next_path = if path.is_empty() {
                prop_name.clone()
            } else {
                format!("{path}.{prop_name}")
            };
            apply_field_constraints(tool_name, &next_path, prop_name, prop_schema);
            if let Value::Object(sub) = prop_schema {
                enrich_node(tool_name, &next_path, sub);
            }
        }
    }
    if let Some(items) = map.get_mut("items") {
        let next_path = format!("{path}[]");
        if let Value::Object(sub) = items {
            enrich_node(tool_name, &next_path, sub);
        }
    }
    if let Some(Value::Array(branches)) = map.get_mut("anyOf") {
        for branch in branches {
            if let Value::Object(sub) = branch {
                enrich_node(tool_name, path, sub);
            }
        }
    }
}

fn apply_field_constraints(tool_name: &str, path: &str, prop_name: &str, schema: &mut Value) {
    // Non-empty string rules (handles both direct `"type": "string"` and
    // nullable `anyOf: [{"type":"string"}, {"type":"null"}]`).
    let is_worker_or_timer = tool_name.starts_with("nession_server_worker_")
        || tool_name.starts_with("nession_server_timer_");
    if NON_EMPTY_STRING_FIELDS.contains(&prop_name)
        || (is_worker_or_timer && WORKER_TIMER_NON_EMPTY_STRING_FIELDS.contains(&prop_name))
    {
        insert_string_constraint(schema, "minLength", json!(1));
    }

    // Specific pattern/format constraints shared across families.
    match prop_name {
        "project_id" => {
            insert_string_constraint(schema, "pattern", json!(PROJECT_ID_PATTERN));
        }
        "location_id" => {
            insert_string_constraint(schema, "pattern", json!(LOCATION_ID_PATTERN));
        }
        "work_id" => {
            insert_string_constraint(schema, "pattern", json!(WORK_ID_PATTERN));
            insert_string_constraint(schema, "minLength", json!(41));
            insert_string_constraint(schema, "maxLength", json!(41));
        }
        "binding_id" if tool_name.starts_with("nession_server_work_binding_") => {
            insert_string_constraint(schema, "pattern", json!(WORK_BINDING_ID_PATTERN));
            insert_string_constraint(schema, "minLength", json!(39));
            insert_string_constraint(schema, "maxLength", json!(39));
        }
        "work_ref_key" | "instance_id" => {
            insert_string_constraint(schema, "minLength", json!(1));
        }
        "worker_id" => {
            insert_string_constraint(schema, "pattern", json!(WORKER_ID_PATTERN));
        }
        "timer_id" => {
            insert_string_constraint(schema, "pattern", json!(TIMER_ID_PATTERN));
        }
        "attempt_id" => {
            insert_string_constraint(schema, "format", json!("uuid"));
            insert_string_constraint(schema, "pattern", json!(UUID_PATTERN));
        }
        "base_digest" | "image_digest" => {
            insert_string_constraint(schema, "pattern", json!(SHA256_DIGEST_PATTERN));
        }
        "digest" if path.contains("toolchains[]") => {
            insert_string_constraint(schema, "pattern", json!(SHA256_DIGEST_PATTERN));
        }
        "name" => {
            if matches!(
                tool_name,
                "nession_session_create" | "nession_server_project_session_create"
            ) {
                insert_string_constraint(schema, "minLength", json!(1));
                insert_string_constraint(schema, "maxLength", json!(128));
                insert_string_constraint(schema, "pattern", json!(SESSION_NAME_PATTERN));
            } else {
                insert_string_constraint(schema, "minLength", json!(1));
            }
        }
        _ => {}
    }

    // Tool-specific numeric and array bounds matching runtime enforcement.
    match (tool_name, prop_name) {
        ("nession_agent_session_capture", "history_lines") => {
            insert_number_constraint(schema, "minimum", json!(0));
            insert_number_constraint(schema, "maximum", json!(2000));
        }
        ("nession_agent_session_input", "actions") => {
            insert_array_constraint(schema, "minItems", json!(1));
            insert_array_constraint(schema, "maxItems", json!(64));
        }
        ("nession_server_image_list", "limit") => {
            insert_number_constraint(schema, "minimum", json!(1));
            insert_number_constraint(schema, "maximum", json!(500));
        }
        (
            "nession_claude_list_conversations"
            | "nession_claude_get_conversation"
            | "nession_coding_agent_list_conversations"
            | "nession_coding_agent_get_conversation",
            "limit",
        ) => {
            insert_number_constraint(schema, "minimum", json!(1));
            insert_number_constraint(schema, "maximum", json!(200));
        }
        ("nession_chrome_snapshot", "max_elements") => {
            insert_number_constraint(schema, "minimum", json!(1));
            insert_number_constraint(schema, "maximum", json!(2000));
        }
        ("nession_chrome_snapshot", "max_text_bytes") => {
            insert_number_constraint(schema, "minimum", json!(256));
            insert_number_constraint(schema, "maximum", json!(262144));
        }
        ("nession_chrome_click", "click_count") => {
            insert_number_constraint(schema, "minimum", json!(1));
            insert_number_constraint(schema, "maximum", json!(3));
        }
        ("nession_chrome_lease_acquire", "ttl_ms") => {
            insert_number_constraint(schema, "minimum", json!(1000));
            insert_number_constraint(schema, "maximum", json!(600000));
        }
        (
            "nession_server_worker_create" | "nession_server_worker_update",
            "default_timeout_seconds",
        ) => {
            insert_number_constraint(schema, "minimum", json!(30));
            insert_number_constraint(schema, "maximum", json!(86400));
        }
        (
            "nession_server_worker_update"
            | "nession_server_timer_update"
            | "nession_server_timer_pause"
            | "nession_server_timer_resume",
            "expected_revision",
        ) => {
            insert_number_constraint(schema, "minimum", json!(1));
        }
        ("nession_server_timer_create" | "nession_server_timer_update", "timeout_seconds") => {
            insert_number_constraint(schema, "minimum", json!(5));
            insert_number_constraint(schema, "maximum", json!(86400));
        }
        ("nession_server_timer_create" | "nession_server_timer_update", "max_retries") => {
            insert_number_constraint(schema, "minimum", json!(0));
            insert_number_constraint(schema, "maximum", json!(10));
        }
        ("nession_server_timer_create" | "nession_server_timer_update", "every_seconds") => {
            insert_number_constraint(schema, "minimum", json!(10));
            insert_number_constraint(schema, "maximum", json!(31_536_000));
        }
        ("nession_server_timer_create" | "nession_server_timer_update", "pinned_revision") => {
            insert_number_constraint(schema, "minimum", json!(1));
        }
        (
            "nession_server_timer_create" | "nession_server_timer_update",
            "max_depth" | "max_catch_up",
        ) => {
            insert_number_constraint(schema, "minimum", json!(1));
            insert_number_constraint(schema, "maximum", json!(64));
        }
        ("nession_server_timer_create" | "nession_server_timer_update", "lease_ttl_seconds") => {
            insert_number_constraint(schema, "minimum", json!(1));
            insert_number_constraint(schema, "maximum", json!(604_800));
        }
        ("nession_server_timer_runs", "limit") => {
            insert_number_constraint(schema, "minimum", json!(1));
            insert_number_constraint(schema, "maximum", json!(200));
        }
        ("nession_server_timer_run_log", "limit_bytes") => {
            insert_number_constraint(schema, "minimum", json!(1));
            insert_number_constraint(schema, "maximum", json!(131_072));
        }
        ("nession_server_timer_run_log", "tail_lines") => {
            insert_number_constraint(schema, "minimum", json!(1));
            insert_number_constraint(schema, "maximum", json!(1000));
        }
        _ => {}
    }
}

fn insert_string_constraint(schema: &mut Value, key: &str, value: Value) {
    let Some(map) = schema.as_object_mut() else {
        return;
    };
    if map.get("type").and_then(Value::as_str) == Some("string") {
        map.entry(key.to_string()).or_insert(value);
        return;
    }
    if let Some(Value::Array(branches)) = map.get_mut("anyOf") {
        for branch in branches {
            if let Some(branch_map) = branch.as_object_mut() {
                if branch_map.get("type").and_then(Value::as_str) == Some("string") {
                    branch_map
                        .entry(key.to_string())
                        .or_insert_with(|| value.clone());
                }
            }
        }
    }
}

fn insert_number_constraint(schema: &mut Value, key: &str, value: Value) {
    let Some(map) = schema.as_object_mut() else {
        return;
    };
    if matches!(
        map.get("type").and_then(Value::as_str),
        Some("integer" | "number")
    ) {
        map.entry(key.to_string()).or_insert(value);
        return;
    }
    if let Some(Value::Array(branches)) = map.get_mut("anyOf") {
        for branch in branches {
            if let Some(branch_map) = branch.as_object_mut() {
                if matches!(
                    branch_map.get("type").and_then(Value::as_str),
                    Some("integer" | "number")
                ) {
                    branch_map
                        .entry(key.to_string())
                        .or_insert_with(|| value.clone());
                }
            }
        }
    }
}

fn insert_array_constraint(schema: &mut Value, key: &str, value: Value) {
    let Some(map) = schema.as_object_mut() else {
        return;
    };
    if map.get("type").and_then(Value::as_str) == Some("array") {
        map.entry(key.to_string()).or_insert(value);
    }
}

fn ex(label: &str, description: &str, arguments: Value) -> ToolCallExample {
    ToolCallExample {
        label: label.to_string(),
        description: description.to_string(),
        arguments,
    }
}

fn meta(
    name: &str,
    prerequisites: &[&str],
    examples: Vec<ToolCallExample>,
) -> ToolContractMetadata {
    ToolContractMetadata {
        name: name.to_string(),
        prerequisites: prerequisites.iter().map(|s| (*s).to_string()).collect(),
        examples,
    }
}

fn coding_agent_conversation_ref() -> Value {
    json!({
        "scope": {
            "agent_id": EXAMPLE_AGENT_ID,
            "provider_id": "codex",
            "storage_scope_id": "default"
        },
        "provider_conversation_id": "conv-123"
    })
}

/// Look up canonical prerequisites and validated call examples for one of the
/// 64 Nession MCP tools.
pub fn metadata_for_tool(name: &str) -> Option<ToolContractMetadata> {
    Some(match name {
        // ── Baseline: Server Discovery & Project (4) ────────────────────────
        "nession_server_list_agents" => meta(
            name,
            &[],
            vec![ex("list_all", "Discover registered Agents and online status.", json!({}))],
        ),
        "nession_server_project_list" => meta(
            name,
            &[],
            vec![ex("list_all", "List all declared Nession Projects.", json!({}))],
        ),
        "nession_server_project_get" => meta(
            name,
            &["nession_server_project_list"],
            vec![ex(
                "get_project",
                "Read one Project declaration by ID.",
                json!({ "project_id": EXAMPLE_PROJECT_ID }),
            )],
        ),
        "nession_server_project_create" => meta(
            name,
            &[
                "nession_server_list_agents",
                "nession_server_env_list",
                "nession_server_image_list",
            ],
            vec![ex(
                "create_project",
                "Create a Project declaration with an idempotent UUID request_id and one Existing Location.",
                json!({
                    "request_id": EXAMPLE_UUID,
                    "name": "Nession Workspace",
                    "description": "Primary development declaration",
                    "source": {
                        "repository_url": "https://github.com/BestNathan/nession.git",
                        "ref": "main"
                    },
                    "locations": [
                        {
                            "name": "main-checkout",
                            "is_default": true,
                            "kind": {
                                "type": "existing",
                                "agent_id": EXAMPLE_AGENT_ID,
                                "path": "/srv/nession"
                            },
                            "checkout_policy": {
                                "default_mode": "direct",
                                "root_protection": "warn",
                                "default_base_ref": "origin/main",
                                "fetch_before_worktree": false
                            }
                        }
                    ],
                    "session_defaults": {
                        "env_profile_ids": ["base.env"]
                    }
                }),
            )],
        ),
        "nession_server_project_update" => meta(
            name,
            &["nession_server_project_list", "nession_server_project_get"],
            vec![ex(
                "patch_project_metadata",
                "Partially patch Project metadata with expected_revision CAS without touching locations[].",
                json!({
                    "project_id": EXAMPLE_PROJECT_ID,
                    "expected_revision": 1,
                    "name": "Nession Primary",
                    "description": null
                }),
            )],
        ),
        "nession_server_project_location_upsert" => meta(
            name,
            &[
                "nession_server_list_agents",
                "nession_server_project_list",
                "nession_server_project_get",
                "nession_server_image_list",
            ],
            vec![
                ex(
                    "create_managed_location",
                    "Create a Managed Location with expected_revision CAS and UUID request_id.",
                    json!({
                        "project_id": EXAMPLE_PROJECT_ID,
                        "expected_revision": 2,
                        "request_id": "22222222-2222-4222-8222-222222222222",
                        "name": "managed-sandbox",
                        "is_default": false,
                        "kind": {
                            "type": "managed",
                            "agent_id": EXAMPLE_AGENT_ID,
                            "workspace_id": "ws_12345678-1234-4234-8234-123456789abc",
                            "lower_digests": [],
                            "toolchains": []
                        }
                    }),
                ),
                ex(
                    "update_existing_location",
                    "Update an existing Location by location_id with expected_revision CAS.",
                    json!({
                        "project_id": EXAMPLE_PROJECT_ID,
                        "location_id": EXAMPLE_LOCATION_ID,
                        "expected_revision": 3,
                        "name": "main-checkout",
                        "is_default": true,
                        "kind": {
                            "type": "existing",
                            "agent_id": EXAMPLE_AGENT_ID,
                            "path": "/srv/nession"
                        }
                    }),
                ),
            ],
        ),
        "nession_server_project_location_observe" => meta(
            name,
            &["nession_server_project_list", "nession_server_project_get"],
            vec![ex(
                "observe_location",
                "Observe live Agent availability, Git topology, or Managed telemetry for one Location.",
                json!({
                    "project_id": EXAMPLE_PROJECT_ID,
                    "location_id": EXAMPLE_LOCATION_ID
                }),
            )],
        ),
        "nession_server_project_session_list" => meta(
            name,
            &["nession_server_project_list"],
            vec![ex(
                "list_project_sessions",
                "List Sessions currently bound to a Project.",
                json!({ "project_id": EXAMPLE_PROJECT_ID, "force": true }),
            )],
        ),

        // ── Baseline: Session Lifecycle (2) ─────────────────────────────────
        "nession_session_create" => meta(
            name,
            &[
                "nession_server_list_agents",
                "nession_server_project_list",
                "nession_server_project_get",
                "nession_server_image_list",
            ],
            vec![
                ex(
                    "project_existing",
                    "Create a Project-scoped Session in a declared Existing Location.",
                    json!({
                        "scope": { "kind": "project", "project_id": EXAMPLE_PROJECT_ID },
                        "attempt_id": EXAMPLE_UUID,
                        "agent_id": EXAMPLE_AGENT_ID,
                        "name": "dev-task",
                        "target": { "kind": "existing", "working_dir": "/srv/project" },
                        "environment": { "mode": "inherit" }
                    }),
                ),
                ex(
                    "project_managed",
                    "Create a Project-scoped Managed EROFS Session.",
                    json!({
                        "scope": { "kind": "project", "project_id": EXAMPLE_PROJECT_ID },
                        "attempt_id": EXAMPLE_UUID,
                        "agent_id": EXAMPLE_AGENT_ID,
                        "name": "managed-task",
                        "target": {
                            "kind": "managed",
                            "base_digest": EXAMPLE_DIGEST,
                            "toolchains": []
                        }
                    }),
                ),
                ex(
                    "project_new_worktree",
                    "Create a Project-scoped Session using a location_id and a new Git worktree.",
                    json!({
                        "scope": { "kind": "project", "project_id": EXAMPLE_PROJECT_ID },
                        "attempt_id": EXAMPLE_UUID,
                        "agent_id": EXAMPLE_AGENT_ID,
                        "name": "wt-task",
                        "location_id": EXAMPLE_LOCATION_ID,
                        "checkout": {
                            "mode": "new_worktree",
                            "branch": "feat/example",
                            "cleanup_policy": "retain"
                        }
                    }),
                ),
                ex(
                    "standalone",
                    "Create an explicitly independent standalone Session.",
                    json!({
                        "scope": { "kind": "standalone", "reason": "ad-hoc diagnostics outside any Project" },
                        "attempt_id": EXAMPLE_UUID,
                        "agent_id": EXAMPLE_AGENT_ID,
                        "name": "scratch-diag"
                    }),
                ),
            ],
        ),
        "nession_server_project_session_create" => meta(
            name,
            &[
                "nession_server_list_agents",
                "nession_server_project_list",
                "nession_server_project_get",
            ],
            vec![ex(
                "deprecated_existing",
                "Deprecated alias delegating to nession_session_create with project scope.",
                json!({
                    "project_id": EXAMPLE_PROJECT_ID,
                    "agent_id": EXAMPLE_AGENT_ID,
                    "name": "legacy-task",
                    "target": { "kind": "existing", "working_dir": "/srv/project" }
                }),
            )],
        ),

        // ── Baseline: Server ENV & Session ENV Binding (7) ──────────────────
        "nession_server_env_list" => meta(
            name,
            &[],
            vec![ex("list_all", "List ENV file metadata without values.", json!({}))],
        ),
        "nession_server_env_get" => meta(
            name,
            &["nession_server_env_list"],
            vec![
                ex(
                    "server_env",
                    "Read a Server-stored ENV file.",
                    json!({ "name": "common.env", "source": "server" }),
                ),
                ex(
                    "agent_env",
                    "Read an Agent-local ENV file.",
                    json!({ "name": "local.env", "source": "agent", "agent_id": EXAMPLE_AGENT_ID }),
                ),
            ],
        ),
        "nession_server_env_write" => meta(
            name,
            &["nession_server_env_list"],
            vec![ex(
                "create_server_env",
                "Create a new Server ENV file without overwriting an existing one.",
                json!({
                    "name": "staging.env",
                    "source": "server",
                    "content": "APP_ENV=staging\n",
                    "overwrite": false,
                    "force": false
                }),
            )],
        ),
        "nession_server_env_delete" => meta(
            name,
            &["nession_server_env_list"],
            vec![ex(
                "delete_unused_server_env",
                "Delete an unused Server ENV file.",
                json!({ "name": "old.env", "source": "server", "force": false }),
            )],
        ),
        "nession_server_session_env_binding_get" => meta(
            name,
            &["nession_server_list_agents", "nession_agent_list_sessions"],
            vec![ex(
                "get_binding",
                "Inspect desired and observed ENV binding state and revision.",
                json!({ "session_id": "agent-1:dev-task" }),
            )],
        ),
        "nession_server_session_env_binding_set" => meta(
            name,
            &["nession_server_session_env_binding_get", "nession_server_env_list"],
            vec![ex(
                "replace_binding",
                "Replace a Session's complete ordered ENV selection with CAS revision.",
                json!({
                    "session_id": "agent-1:dev-task",
                    "expected_revision": 1,
                    "profiles": [
                        { "name": "common.env", "source": "server" }
                    ]
                }),
            )],
        ),
        "nession_server_session_env_binding_reapply" => meta(
            name,
            &["nession_server_session_env_binding_get"],
            vec![ex(
                "reapply_binding",
                "Re-resolve and materialize the currently bound ENV profiles.",
                json!({
                    "session_id": "agent-1:dev-task",
                    "expected_revision": 2
                }),
            )],
        ),

        // ── Baseline: Server Image Catalog & Pull (3) ───────────────────────
        "nession_server_image_list" => meta(
            name,
            &[],
            vec![
                ex("list_images", "List images in the Server catalog library.", json!({ "limit": 50 })),
                ex("inspect_image", "Inspect a single image by manifest digest.", json!({ "image_ref": EXAMPLE_DIGEST })),
            ],
        ),
        "nession_server_image_pull" => meta(
            name,
            &["nession_server_image_pull_policy_get"],
            vec![
                ex(
                    "submit_pull",
                    "Submit an OCI EROFS image pull into the Server catalog.",
                    json!({ "oci_ref": "ghcr.io/bestnathan/nession-toolchain:jq-1.8.1", "platform": "linux/amd64" }),
                ),
                ex(
                    "query_pull",
                    "Query status of an existing pull operation.",
                    json!({ "operation_id": "op-image-pull-1" }),
                ),
            ],
        ),
        "nession_server_image_pull_policy_get" => meta(
            name,
            &[],
            vec![ex("get_policy", "Read the Server's non-secret OCI pull allowlist and proxy status.", json!({}))],
        ),

        // ── Baseline: Server Work & Smart-Session Bindings (8, #5879) ───────
        "nession_server_work_list" => meta(
            name,
            &[],
            vec![
                ex("list_all", "List all Nession-owned Native Works.", json!({})),
                ex("filter_open", "List open Native Works.", json!({ "status": "open" })),
            ],
        ),
        "nession_server_work_get" => meta(
            name,
            &["nession_server_work_list"],
            vec![ex(
                "get_work",
                "Read one Native Work by work_id.",
                json!({ "work_id": "work-11111111-1111-4111-8111-111111111111" }),
            )],
        ),
        "nession_server_work_create" => meta(
            name,
            &[],
            vec![ex(
                "create_work",
                "Create a new Nession-owned Native Work.",
                json!({
                    "title": "Investigate reconnect scroll drift",
                    "description": "Verify terminal scrollback alignment after temporary disconnects.",
                    "status": "open"
                }),
            )],
        ),
        "nession_server_work_update" => meta(
            name,
            &["nession_server_work_get"],
            vec![ex(
                "update_work",
                "Update an existing Native Work.",
                json!({
                    "work_id": "work-11111111-1111-4111-8111-111111111111",
                    "title": "Investigate reconnect scroll drift",
                    "description": "Root cause confirmed; testing fix.",
                    "status": "in_progress"
                }),
            )],
        ),
        "nession_server_work_binding_list" => meta(
            name,
            &[],
            vec![
                ex("list_all", "List all pure-reference Work-Session bindings.", json!({})),
                ex(
                    "by_github_issue",
                    "List bindings for one canonical GitHub Issue ref.",
                    json!({
                        "work_ref_kind": "github_issue",
                        "work_ref_key": "github.com/bestnathan/nession#5879"
                    }),
                ),
            ],
        ),
        "nession_server_work_binding_create" => meta(
            name,
            &["nession_server_list_agents", "nession_agent_list_sessions"],
            vec![ex(
                "bind_smart_session",
                "Bind a canonical WorkRef to an active Smart Session incarnation.",
                json!({
                    "work_ref_kind": "github_issue",
                    "work_ref_key": "github.com/bestnathan/nession#5879",
                    "agent_id": EXAMPLE_AGENT_ID,
                    "session_id": "agent-1:dev-task",
                    "instance_id": EXAMPLE_UUID,
                    "relation_state": "active"
                }),
            )],
        ),
        "nession_server_work_binding_update" => meta(
            name,
            &["nession_server_work_binding_list"],
            vec![ex(
                "mark_done",
                "Update a Work-Session binding relation_state.",
                json!({
                    "binding_id": "wb-11111111-1111-4111-8111-111111111111",
                    "relation_state": "done"
                }),
            )],
        ),
        "nession_server_work_binding_delete" => meta(
            name,
            &["nession_server_work_binding_list"],
            vec![ex(
                "unbind_session",
                "Remove a Work-Session binding without killing the Session.",
                json!({ "binding_id": "wb-11111111-1111-4111-8111-111111111111" }),
            )],
        ),

        // ── Baseline: Server Worker Templates (5, #5884) ────────────────────
        "nession_server_worker_list" => meta(
            name,
            &[],
            vec![
                ex("list_all", "List all reusable Worker templates.", json!({})),
                ex(
                    "filter_project",
                    "List Project-targeted Workers for one Project.",
                    json!({ "project_id": EXAMPLE_PROJECT_ID, "target_kind": "project" }),
                ),
            ],
        ),
        "nession_server_worker_get" => meta(
            name,
            &["nession_server_worker_list"],
            vec![ex(
                "get_worker",
                "Read one Worker definition and its current revision.",
                json!({ "worker_id": EXAMPLE_WORKER_ID }),
            )],
        ),
        "nession_server_worker_create" => meta(
            name,
            &[
                "nession_server_project_list",
                "nession_server_project_get",
                "nession_server_list_agents",
                "nession_server_env_list",
            ],
            vec![
                ex(
                    "create_project_worker",
                    "Create a Project-targeted Worker inheriting Project ENV filenames.",
                    json!({
                        "name": "PR Reviewer",
                        "description": "Reviews pull requests in the project workspace",
                        "target": {
                            "kind": "project",
                            "project_id": EXAMPLE_PROJECT_ID,
                            "location_id": EXAMPLE_LOCATION_ID,
                            "checkout_mode": "worktree"
                        },
                        "env_selection": { "kind": "inherit_project" },
                        "provider_id": "claude-code",
                        "launch_mode": "managed_acp",
                        "permission_scope": "read_only",
                        "cleanup_policy": "reclaim_on_success",
                        "default_timeout_seconds": 900,
                        "base_prompt": "Inspect the change and report findings.\n{{work}}"
                    }),
                ),
                ex(
                    "create_direct_worker",
                    "Create a Direct Agent+directory Worker with explicit ENV filenames.",
                    json!({
                        "name": "Direct Helper",
                        "target": {
                            "kind": "direct",
                            "agent_id": EXAMPLE_AGENT_ID,
                            "working_dir": "/srv/app"
                        },
                        "env_selection": {
                            "kind": "replace",
                            "env_files": ["base.env"]
                        },
                        "provider_id": "codex",
                        "base_prompt": "Check repository status."
                    }),
                ),
            ],
        ),
        "nession_server_worker_update" => meta(
            name,
            &["nession_server_worker_get"],
            vec![ex(
                "update_worker",
                "Update a Worker definition guarded by expected_revision CAS.",
                json!({
                    "worker_id": EXAMPLE_WORKER_ID,
                    "expected_revision": 1,
                    "name": "PR Reviewer v2",
                    "description": "Updated review instructions",
                    "target": {
                        "kind": "project",
                        "project_id": EXAMPLE_PROJECT_ID,
                        "location_id": EXAMPLE_LOCATION_ID
                    },
                    "env_selection": { "kind": "inherit_project" },
                    "provider_id": "claude-code",
                    "launch_mode": "managed_acp",
                    "permission_scope": "read_only",
                    "cleanup_policy": "reclaim_on_success",
                    "default_timeout_seconds": 900,
                    "base_prompt": "Perform a thorough review.\n{{work}}"
                }),
            )],
        ),
        "nession_server_worker_run" => meta(
            name,
            &["nession_server_worker_get"],
            vec![ex(
                "run_worker_with_work_ref",
                "Launch a Session from a Worker with a pure GitHub Issue reference.",
                json!({
                    "worker_id": EXAMPLE_WORKER_ID,
                    "work_ref": {
                        "kind": "github_issue",
                        "ref_key": "BestNathan/nession#5884"
                    },
                    "extra_prompt": "Focus on schema closure and CAS checks.",
                    "cleanup_policy_override": "retain_always",
                    "idempotency_key": "worker-run-example-1"
                }),
            )],
        ),

        // ── Baseline: Server Timers & Observability (13, #5884) ─────────────
        "nession_server_timer_list" => meta(
            name,
            &[],
            vec![
                ex("list_all", "List all active Server-owned Timers.", json!({})),
                ex(
                    "filter_project_ready",
                    "Filter ready Timers owned by a Project.",
                    json!({
                        "owner_kind": "project",
                        "owner_id": EXAMPLE_PROJECT_ID,
                        "status": "ready"
                    }),
                ),
            ],
        ),
        "nession_server_timer_get" => meta(
            name,
            &["nession_server_timer_list"],
            vec![ex(
                "get_timer",
                "Read one Timer definition, revision, and placement status.",
                json!({ "timer_id": EXAMPLE_TIMER_ID }),
            )],
        ),
        "nession_server_timer_create" => meta(
            name,
            &[
                "nession_server_project_list",
                "nession_server_worker_list",
                "nession_server_list_agents",
                "nession_agent_list_sessions",
            ],
            vec![
                ex(
                    "create_worker_timer",
                    "Create a cron Timer executing a Worker template.",
                    json!({
                        "owner": { "kind": "project", "project_id": EXAMPLE_PROJECT_ID },
                        "name": "Daily Triage",
                        "schedule": { "kind": "cron", "expression": "0 9 * * 1-5", "timezone": "UTC" },
                        "execution": {
                            "kind": "worker_execution",
                            "worker_id": EXAMPLE_WORKER_ID,
                            "version_mode": "follow_latest"
                        },
                        "placement_policy": { "kind": "agent", "agent_id": EXAMPLE_AGENT_ID },
                        "overlap_policy": { "kind": "skip" },
                        "missed_slot": "skip"
                    }),
                ),
                ex(
                    "create_session_submit_timer",
                    "Create an interval Timer submitting prompts to an existing borrowed Session.",
                    json!({
                        "owner": { "kind": "user", "owner_id": "owner-1" },
                        "name": "Ping Active Session",
                        "schedule": { "kind": "interval", "every_seconds": 3600 },
                        "execution": {
                            "kind": "session_submit_execution",
                            "target_session": "dev",
                            "target_instance_id": "inst-1",
                            "prompt": "Summarize current progress."
                        },
                        "placement_policy": {
                            "kind": "session_affinity",
                            "agent_id": EXAMPLE_AGENT_ID,
                            "session_name": "dev",
                            "instance_id": "inst-1"
                        }
                    }),
                ),
            ],
        ),
        "nession_server_timer_update" => meta(
            name,
            &["nession_server_timer_get"],
            vec![ex(
                "update_timer",
                "Update a Timer definition guarded by expected_revision CAS.",
                json!({
                    "timer_id": EXAMPLE_TIMER_ID,
                    "expected_revision": 1,
                    "name": "Daily Triage v2",
                    "schedule": { "kind": "cron", "expression": "30 9 * * 1-5", "timezone": "UTC" },
                    "execution": {
                        "kind": "worker_execution",
                        "worker_id": EXAMPLE_WORKER_ID,
                        "version_mode": "follow_latest"
                    },
                    "placement_policy": { "kind": "agent", "agent_id": EXAMPLE_AGENT_ID },
                    "enabled": true
                }),
            )],
        ),
        "nession_server_timer_pause" => meta(
            name,
            &["nession_server_timer_get"],
            vec![ex(
                "pause_timer",
                "Safely pause a Timer with expected_revision CAS.",
                json!({ "timer_id": EXAMPLE_TIMER_ID, "expected_revision": 1 }),
            )],
        ),
        "nession_server_timer_resume" => meta(
            name,
            &["nession_server_timer_get"],
            vec![ex(
                "resume_timer",
                "Resume a paused Timer with expected_revision CAS.",
                json!({ "timer_id": EXAMPLE_TIMER_ID, "expected_revision": 2 }),
            )],
        ),
        "nession_server_timer_trigger" => meta(
            name,
            &["nession_server_timer_get"],
            vec![ex(
                "trigger_timer",
                "Manually trigger one Timer run with an explicit idempotency key.",
                json!({ "timer_id": EXAMPLE_TIMER_ID, "idempotency_key": "manual-trigger-1" }),
            )],
        ),
        "nession_server_timer_assignments" => meta(
            name,
            &["nession_server_timer_list"],
            vec![ex(
                "list_assignments",
                "Inspect Agent realization status for a Timer.",
                json!({ "timer_id": EXAMPLE_TIMER_ID, "agent_id": EXAMPLE_AGENT_ID }),
            )],
        ),
        "nession_server_timer_runs" => meta(
            name,
            &["nession_server_timer_list"],
            vec![ex(
                "list_runs",
                "Read bounded sanitized run history for a Timer.",
                json!({ "timer_id": EXAMPLE_TIMER_ID, "limit": 20 }),
            )],
        ),
        "nession_server_timer_run_timeline" => meta(
            name,
            &["nession_server_timer_runs"],
            vec![ex(
                "get_timeline",
                "Fetch the redacted on-demand lifecycle timeline for one Timer run.",
                json!({ "timer_id": EXAMPLE_TIMER_ID, "run_id": EXAMPLE_RUN_ID }),
            )],
        ),
        "nession_server_timer_run_log" => meta(
            name,
            &["nession_server_timer_runs"],
            vec![
                ex(
                    "tail_log",
                    "Read the last 100 redacted log lines for one Timer run.",
                    json!({ "timer_id": EXAMPLE_TIMER_ID, "run_id": EXAMPLE_RUN_ID, "tail_lines": 100 }),
                ),
                ex(
                    "page_log",
                    "Read a bounded page of redacted run log chunks by byte offset.",
                    json!({ "timer_id": EXAMPLE_TIMER_ID, "run_id": EXAMPLE_RUN_ID, "cursor_offset": 0, "limit_bytes": 32768 }),
                ),
            ],
        ),
        "nession_server_timer_keep_session" => meta(
            name,
            &["nession_server_timer_runs"],
            vec![ex(
                "keep_session",
                "Pin an active Timer-launched Session to prevent auto-reclaim.",
                json!({ "timer_id": EXAMPLE_TIMER_ID, "run_id": EXAMPLE_RUN_ID }),
            )],
        ),
        "nession_server_timer_cancel_run" => meta(
            name,
            &["nession_server_timer_runs"],
            vec![ex(
                "cancel_run",
                "Cancel an active Timer run fenced by timer_id and run_id.",
                json!({ "timer_id": EXAMPLE_TIMER_ID, "run_id": EXAMPLE_RUN_ID }),
            )],
        ),

        // ── Baseline: Agent Session & Image Mount (9) ───────────────────────
        "nession_agent_list_sessions" => meta(
            name,
            &["nession_server_list_agents"],
            vec![ex("list_sessions", "List live tmux Sessions on an Agent.", json!({ "agent_id": EXAMPLE_AGENT_ID }))],
        ),
        "nession_agent_kill_session" => meta(
            name,
            &["nession_server_list_agents", "nession_agent_list_sessions"],
            vec![ex(
                "kill_session",
                "Terminate a Session guarded by its observed durable instance_id.",
                json!({
                    "agent_id": EXAMPLE_AGENT_ID,
                    "name": "dev-task",
                    "expected_instance_id": EXAMPLE_UUID
                }),
            )],
        ),
        "nession_agent_session_capture" => meta(
            name,
            &["nession_server_list_agents", "nession_agent_list_sessions"],
            vec![ex(
                "capture_text",
                "Capture normalized pane text and recent scrollback without taking ControlLease.",
                json!({
                    "agent_id": EXAMPLE_AGENT_ID,
                    "name": "dev-task",
                    "expected_instance_id": EXAMPLE_UUID,
                    "mode": "text",
                    "history_lines": 100
                }),
            )],
        ),
        "nession_agent_session_input" => meta(
            name,
            &["nession_agent_list_sessions", "nession_agent_session_capture"],
            vec![ex(
                "send_text",
                "Send literal UTF-8 text followed by an explicit Enter key.",
                json!({
                    "agent_id": EXAMPLE_AGENT_ID,
                    "name": "dev-task",
                    "expected_instance_id": EXAMPLE_UUID,
                    "actions": [
                        { "type": "text", "text": "echo ready" },
                        { "type": "key", "key": "enter" }
                    ],
                    "take_control": false
                }),
            )],
        ),
        "nession_agent_get_session_metadata" => meta(
            name,
            &["nession_server_list_agents", "nession_agent_list_sessions"],
            vec![ex(
                "get_metadata",
                "Read full Session metadata and current revision.",
                json!({ "agent_id": EXAMPLE_AGENT_ID, "name": "dev-task" }),
            )],
        ),
        "nession_agent_update_session_metadata" => meta(
            name,
            &["nession_agent_get_session_metadata"],
            vec![ex(
                "update_metadata",
                "Partially update Session metadata with instance and revision CAS.",
                json!({
                    "agent_id": EXAMPLE_AGENT_ID,
                    "name": "dev-task",
                    "expected_instance_id": EXAMPLE_UUID,
                    "expected_revision": 1,
                    "patch": { "title": "Investigate issue #5819" }
                }),
            )],
        ),
        "nession_agent_mount" => meta(
            name,
            &["nession_server_list_agents", "nession_server_image_list", "nession_agent_list_sessions"],
            vec![ex(
                "mount_on_agent",
                "Mount an immutable EROFS image owned by an Agent.",
                json!({
                    "owner_type": "agent",
                    "agent_id": EXAMPLE_AGENT_ID,
                    "image_digest": EXAMPLE_DIGEST,
                    "alias": "jq",
                    "request_id": EXAMPLE_UUID
                }),
            )],
        ),
        "nession_agent_mounts" => meta(
            name,
            &["nession_server_list_agents"],
            vec![ex(
                "list_agent_mounts",
                "Inspect physical EROFS mounts and Agent-owned bindings.",
                json!({ "owner_type": "agent", "agent_id": EXAMPLE_AGENT_ID }),
            )],
        ),
        "nession_agent_unmount" => meta(
            name,
            &["nession_agent_mounts"],
            vec![ex(
                "unmount_agent_binding",
                "Release an Agent-owned mount binding by binding_id.",
                json!({
                    "owner_type": "agent",
                    "agent_id": EXAMPLE_AGENT_ID,
                    "binding_id": "binding-1"
                }),
            )],
        ),

        // ── Extension: claude-code (5) ──────────────────────────────────────
        "nession_claude_status" => meta(
            name,
            &["nession_server_list_agents", "nession_agent_list_sessions"],
            vec![ex(
                "observe_claude",
                "Observe live Claude state in one Session.",
                json!({ "agent_id": EXAMPLE_AGENT_ID, "session_id": "agent-1:dev-task" }),
            )],
        ),
        "nession_claude_enter" => meta(
            name,
            &["nession_claude_status"],
            vec![ex(
                "enter_new",
                "Start a fresh Claude conversation inside a Session.",
                json!({ "agent_id": EXAMPLE_AGENT_ID, "session_id": "agent-1:dev-task", "mode": "new" }),
            )],
        ),
        "nession_claude_submit" => meta(
            name,
            &["nession_claude_status"],
            vec![ex(
                "submit_prompt",
                "Submit one prompt line to a verified idle Claude conversation.",
                json!({
                    "agent_id": EXAMPLE_AGENT_ID,
                    "session_id": "agent-1:dev-task",
                    "conversation_id": EXAMPLE_UUID,
                    "prompt": "Summarize the latest test results."
                }),
            )],
        ),
        "nession_claude_list_conversations" => meta(
            name,
            &[],
            vec![ex(
                "list_recent",
                "List recent Claude conversations across reachable Agents.",
                json!({ "limit": 20 }),
            )],
        ),
        "nession_claude_get_conversation" => meta(
            name,
            &["nession_claude_list_conversations"],
            vec![ex(
                "get_by_id",
                "Read one Claude conversation by conversation_id.",
                json!({ "conversation_id": EXAMPLE_UUID, "limit": 50 }),
            )],
        ),

        // ── Extension: nession-coding-agent (10) ────────────────────────────
        "nession_coding_agent_list_providers" => meta(
            name,
            &["nession_server_list_agents"],
            vec![
                ex(
                    "list_providers",
                    "Discover registered Coding Agent providers on an Agent.",
                    json!({ "agent_id": EXAMPLE_AGENT_ID }),
                ),
                ex(
                    "probe_session_readiness",
                    "List registered providers and probe AGY readiness strictly inside a Session's tmux inherited environment.",
                    json!({ "agent_id": EXAMPLE_AGENT_ID, "session": "dev-task" }),
                ),
            ],
        ),
        "nession_coding_agent_status" => meta(
            name,
            &["nession_server_list_agents", "nession_agent_list_sessions", "nession_coding_agent_list_providers"],
            vec![ex(
                "observe_status",
                "Observe Coding Agent runtime state in a Session.",
                json!({ "agent_id": EXAMPLE_AGENT_ID, "session": "dev-task", "provider_id": "codex" }),
            )],
        ),
        "nession_coding_agent_enter" => meta(
            name,
            &["nession_agent_list_sessions", "nession_coding_agent_status"],
            vec![
                ex(
                    "enter_new",
                    "Launch a new managed Coding Agent runtime in a Session (defaults to managed_pty for AGY).",
                    json!({
                        "agent_id": EXAMPLE_AGENT_ID,
                        "session": "dev-task",
                        "expected_session_instance_id": EXAMPLE_UUID,
                        "provider_id": "agy",
                        "operation_request_id": "req-enter-1",
                        "mode": "new"
                    }),
                ),
                ex(
                    "enter_agy_native_acp",
                    "Explicitly launch a headless AGY native_acp runtime instead of the managed_pty default.",
                    json!({
                        "agent_id": EXAMPLE_AGENT_ID,
                        "session": "dev-task",
                        "expected_session_instance_id": EXAMPLE_UUID,
                        "provider_id": "agy",
                        "operation_request_id": "req-enter-acp-1",
                        "mode": "new",
                        "control_transport": "native_acp"
                    }),
                ),
            ],
        ),
        "nession_coding_agent_submit" => meta(
            name,
            &["nession_coding_agent_status"],
            vec![
                ex(
                    "submit_unbound_first_turn_multiline",
                    "Submit a multiline prompt to a fresh unbound (pre_first_turn) managed_pty runtime using null expected_conversation_ref.",
                    json!({
                        "agent_id": EXAMPLE_AGENT_ID,
                        "session": "dev-task",
                        "expected_session_instance_id": EXAMPLE_UUID,
                        "provider_id": "agy",
                        "runtime_instance_id": "rt-1",
                        "expected_conversation_ref": null,
                        "operation_request_id": "req-submit-first-1",
                        "prompt": "Line 1\n\tLine 2"
                    }),
                ),
                ex(
                    "submit_bound_prompt",
                    "Submit a prompt to a verified bound idle Coding Agent runtime.",
                    json!({
                        "agent_id": EXAMPLE_AGENT_ID,
                        "session": "dev-task",
                        "expected_session_instance_id": EXAMPLE_UUID,
                        "provider_id": "codex",
                        "runtime_instance_id": "rt-1",
                        "expected_conversation_ref": coding_agent_conversation_ref(),
                        "operation_request_id": "req-submit-1",
                        "prompt": "Run cargo test -p nession-mcp"
                    }),
                ),
            ],
        ),
        "nession_coding_agent_cancel" => meta(
            name,
            &["nession_coding_agent_status"],
            vec![ex(
                "cancel_turn",
                "Cancel the active turn on a managed Coding Agent runtime.",
                json!({
                    "agent_id": EXAMPLE_AGENT_ID,
                    "session": "dev-task",
                    "expected_session_instance_id": EXAMPLE_UUID,
                    "provider_id": "codex",
                    "runtime_instance_id": "rt-1",
                    "operation_request_id": "req-cancel-1"
                }),
            )],
        ),
        "nession_coding_agent_exit" => meta(
            name,
            &["nession_coding_agent_status"],
            vec![ex(
                "exit_runtime",
                "Exit a managed Coding Agent runtime while preserving the Session shell.",
                json!({
                    "agent_id": EXAMPLE_AGENT_ID,
                    "session": "dev-task",
                    "expected_session_instance_id": EXAMPLE_UUID,
                    "provider_id": "codex",
                    "runtime_instance_id": "rt-1",
                    "operation_request_id": "req-exit-1",
                    "expected_conversation_ref": coding_agent_conversation_ref()
                }),
            )],
        ),
        "nession_coding_agent_list_conversations" => meta(
            name,
            &["nession_coding_agent_list_providers"],
            vec![ex(
                "list_history",
                "Page through persisted conversations in authorized storage.",
                json!({
                    "agent_id": EXAMPLE_AGENT_ID,
                    "provider_id": "codex",
                    "limit": 20
                }),
            )],
        ),
        "nession_coding_agent_get_conversation" => meta(
            name,
            &["nession_coding_agent_list_conversations"],
            vec![ex(
                "read_messages",
                "Read one page of messages from a selected conversation.",
                json!({
                    "agent_id": EXAMPLE_AGENT_ID,
                    "conversation_ref": coding_agent_conversation_ref(),
                    "limit": 50
                }),
            )],
        ),
        "nession_coding_agent_permissions" => meta(
            name,
            &["nession_coding_agent_status"],
            vec![ex(
                "list_pending",
                "Query pending permission requests for a Session.",
                json!({
                    "agent_id": EXAMPLE_AGENT_ID,
                    "session": "dev-task",
                    "include_resolved": false
                }),
            )],
        ),
        "nession_coding_agent_permission_respond" => meta(
            name,
            &["nession_coding_agent_permissions"],
            vec![ex(
                "respond_permission",
                "Submit an explicit operator choice for a pending permission request.",
                json!({
                    "agent_id": EXAMPLE_AGENT_ID,
                    "session": "dev-task",
                    "expected_session_instance_id": EXAMPLE_UUID,
                    "provider_id": "codex",
                    "permission_ref": "perm-1",
                    "choice_id": "allow_once",
                    "operation_request_id": "req-perm-1",
                    "expected_revision": 1
                }),
            )],
        ),

        // ── Extension: nession-chrome (25) ──────────────────────────────────
        "nession_chrome_list" => meta(
            name,
            &["nession_server_list_agents"],
            vec![ex("list_instances", "List managed and paired Chrome instances on an Agent.", json!({ "agent_id": EXAMPLE_AGENT_ID }))],
        ),
        "nession_chrome_status" => meta(
            name,
            &["nession_chrome_list"],
            vec![ex("get_status", "Inspect one Chrome instance's live status.", json!({ "agent_id": EXAMPLE_AGENT_ID, "chrome_id": "chrome-1" }))],
        ),
        "nession_chrome_create" => meta(
            name,
            &["nession_server_list_agents"],
            vec![ex(
                "create_managed",
                "Create a new persistent headless managed Chrome instance.",
                json!({
                    "agent_id": EXAMPLE_AGENT_ID,
                    "display_name": "automation-browser",
                    "mode": "headless",
                    "persistence": "persistent",
                    "auto_start": true
                }),
            )],
        ),
        "nession_chrome_start" => meta(
            name,
            &["nession_chrome_status"],
            vec![ex("start_instance", "Start a stopped managed Chrome instance.", json!({ "agent_id": EXAMPLE_AGENT_ID, "chrome_id": "chrome-1" }))],
        ),
        "nession_chrome_stop" => meta(
            name,
            &["nession_chrome_status"],
            vec![ex(
                "stop_instance",
                "Stop a running managed Chrome instance guarded by expected_instance_id.",
                json!({
                    "agent_id": EXAMPLE_AGENT_ID,
                    "chrome_id": "chrome-1",
                    "expected_instance_id": "inst-1"
                }),
            )],
        ),
        "nession_chrome_delete" => meta(
            name,
            &["nession_chrome_status"],
            vec![ex(
                "delete_stopped",
                "Delete a stopped managed Chrome instance.",
                json!({
                    "agent_id": EXAMPLE_AGENT_ID,
                    "chrome_id": "chrome-1",
                    "confirm_purge": true
                }),
            )],
        ),
        "nession_chrome_disconnect" => meta(
            name,
            &["nession_chrome_status"],
            vec![ex(
                "disconnect_external",
                "Detach a paired external Chrome browser without closing it.",
                json!({ "agent_id": EXAMPLE_AGENT_ID, "chrome_id": "chrome-ext-1" }),
            )],
        ),
        "nession_chrome_tabs" => meta(
            name,
            &["nession_chrome_status"],
            vec![ex(
                "list_tabs",
                "List authorized tabs in one Chrome generation.",
                json!({ "agent_id": EXAMPLE_AGENT_ID, "chrome_id": "chrome-1", "expected_instance_id": "inst-1" }),
            )],
        ),
        "nession_chrome_tab_open" => meta(
            name,
            &["nession_chrome_status", "nession_chrome_auth_status"],
            vec![ex(
                "open_tab",
                "Open an HTTP/HTTPS URL in a new authorized tab.",
                json!({
                    "agent_id": EXAMPLE_AGENT_ID,
                    "chrome_id": "chrome-1",
                    "expected_instance_id": "inst-1",
                    "url": "https://example.com",
                    "activate": true
                }),
            )],
        ),
        "nession_chrome_tab_close" => meta(
            name,
            &["nession_chrome_tabs", "nession_chrome_lease_acquire"],
            vec![ex(
                "close_tab",
                "Close an authorized managed tab while holding its exclusive lease.",
                json!({
                    "agent_id": EXAMPLE_AGENT_ID,
                    "chrome_id": "chrome-1",
                    "expected_instance_id": "inst-1",
                    "tab_id": "tab-1",
                    "lease_id": "lease-1",
                    "lease_generation": 1
                }),
            )],
        ),
        "nession_chrome_tab_activate" => meta(
            name,
            &["nession_chrome_tabs"],
            vec![ex(
                "activate_tab",
                "Focus an authorized tab without requiring an exclusive lease.",
                json!({
                    "agent_id": EXAMPLE_AGENT_ID,
                    "chrome_id": "chrome-1",
                    "expected_instance_id": "inst-1",
                    "tab_id": "tab-1"
                }),
            )],
        ),
        "nession_chrome_navigate" => meta(
            name,
            &["nession_chrome_tabs", "nession_chrome_snapshot", "nession_chrome_lease_acquire"],
            vec![ex(
                "navigate_url",
                "Navigate a leased tab to a new HTTP/HTTPS URL.",
                json!({
                    "agent_id": EXAMPLE_AGENT_ID,
                    "chrome_id": "chrome-1",
                    "expected_instance_id": "inst-1",
                    "tab_id": "tab-1",
                    "expected_document_epoch": 1,
                    "lease_id": "lease-1",
                    "lease_generation": 1,
                    "url": "https://example.com/next"
                }),
            )],
        ),
        "nession_chrome_reload" => meta(
            name,
            &["nession_chrome_tabs", "nession_chrome_lease_acquire"],
            vec![ex(
                "reload_tab",
                "Reload a leased tab at its current document epoch.",
                json!({
                    "agent_id": EXAMPLE_AGENT_ID,
                    "chrome_id": "chrome-1",
                    "expected_instance_id": "inst-1",
                    "tab_id": "tab-1",
                    "expected_document_epoch": 1,
                    "lease_id": "lease-1",
                    "lease_generation": 1,
                    "ignore_cache": false
                }),
            )],
        ),
        "nession_chrome_back" => meta(
            name,
            &["nession_chrome_tabs", "nession_chrome_lease_acquire"],
            vec![ex(
                "navigate_back",
                "Navigate one entry back in a leased tab's history.",
                json!({
                    "agent_id": EXAMPLE_AGENT_ID,
                    "chrome_id": "chrome-1",
                    "expected_instance_id": "inst-1",
                    "tab_id": "tab-1",
                    "expected_document_epoch": 1,
                    "lease_id": "lease-1",
                    "lease_generation": 1
                }),
            )],
        ),
        "nession_chrome_forward" => meta(
            name,
            &["nession_chrome_tabs", "nession_chrome_lease_acquire"],
            vec![ex(
                "navigate_forward",
                "Navigate one entry forward in a leased tab's history.",
                json!({
                    "agent_id": EXAMPLE_AGENT_ID,
                    "chrome_id": "chrome-1",
                    "expected_instance_id": "inst-1",
                    "tab_id": "tab-1",
                    "expected_document_epoch": 1,
                    "lease_id": "lease-1",
                    "lease_generation": 1
                }),
            )],
        ),
        "nession_chrome_snapshot" => meta(
            name,
            &["nession_chrome_tabs"],
            vec![ex(
                "capture_snapshot",
                "Capture a password-redacted accessibility snapshot and element refs.",
                json!({
                    "agent_id": EXAMPLE_AGENT_ID,
                    "chrome_id": "chrome-1",
                    "expected_instance_id": "inst-1",
                    "tab_id": "tab-1",
                    "max_elements": 200
                }),
            )],
        ),
        "nession_chrome_screenshot" => meta(
            name,
            &["nession_chrome_tabs"],
            vec![ex(
                "capture_viewport",
                "Capture a bounded PNG screenshot as a native MCP image block.",
                json!({
                    "agent_id": EXAMPLE_AGENT_ID,
                    "chrome_id": "chrome-1",
                    "expected_instance_id": "inst-1",
                    "tab_id": "tab-1",
                    "full_page": false
                }),
            )],
        ),
        "nession_chrome_click" => meta(
            name,
            &["nession_chrome_snapshot", "nession_chrome_lease_acquire"],
            vec![ex(
                "click_element",
                "Click a snapshot element ref inside a leased tab.",
                json!({
                    "agent_id": EXAMPLE_AGENT_ID,
                    "chrome_id": "chrome-1",
                    "expected_instance_id": "inst-1",
                    "tab_id": "tab-1",
                    "expected_document_epoch": 1,
                    "lease_id": "lease-1",
                    "lease_generation": 1,
                    "target": { "snapshot_id": "snap-1", "element_ref": "el-4" }
                }),
            )],
        ),
        "nession_chrome_type" => meta(
            name,
            &["nession_chrome_snapshot", "nession_chrome_lease_acquire"],
            vec![
                ex(
                    "type_into_element",
                    "Type text into a snapshot element ref inside a leased tab.",
                    json!({
                        "agent_id": EXAMPLE_AGENT_ID,
                        "chrome_id": "chrome-1",
                        "expected_instance_id": "inst-1",
                        "tab_id": "tab-1",
                        "expected_document_epoch": 1,
                        "lease_id": "lease-1",
                        "lease_generation": 1,
                        "target": { "snapshot_id": "snap-1", "element_ref": "el-7" },
                        "text": "hello world",
                        "clear": false,
                        "submit": false
                    }),
                ),
                ex(
                    "replace_input_text",
                    "Safely clear a React-controlled input and insert a replacement value.",
                    json!({
                        "agent_id": EXAMPLE_AGENT_ID,
                        "chrome_id": "chrome-1",
                        "expected_instance_id": "inst-1",
                        "tab_id": "tab-1",
                        "expected_document_epoch": 1,
                        "lease_id": "lease-1",
                        "lease_generation": 1,
                        "target": { "snapshot_id": "snap-1", "element_ref": "el-7" },
                        "text": "1800",
                        "clear": true,
                        "submit": false
                    }),
                ),
            ],
        ),
        "nession_chrome_press" => meta(
            name,
            &["nession_chrome_tabs", "nession_chrome_lease_acquire"],
            vec![ex(
                "press_key",
                "Send a named key press inside a leased tab.",
                json!({
                    "agent_id": EXAMPLE_AGENT_ID,
                    "chrome_id": "chrome-1",
                    "expected_instance_id": "inst-1",
                    "tab_id": "tab-1",
                    "expected_document_epoch": 1,
                    "lease_id": "lease-1",
                    "lease_generation": 1,
                    "key": "Enter",
                    "modifiers": []
                }),
            )],
        ),
        "nession_chrome_scroll" => meta(
            name,
            &["nession_chrome_tabs", "nession_chrome_lease_acquire"],
            vec![ex(
                "scroll_down",
                "Scroll a leased tab vertically by CSS pixels.",
                json!({
                    "agent_id": EXAMPLE_AGENT_ID,
                    "chrome_id": "chrome-1",
                    "expected_instance_id": "inst-1",
                    "tab_id": "tab-1",
                    "expected_document_epoch": 1,
                    "lease_id": "lease-1",
                    "lease_generation": 1,
                    "delta_x": 0.0,
                    "delta_y": 400.0
                }),
            )],
        ),
        "nession_chrome_select_option" => meta(
            name,
            &["nession_chrome_snapshot", "nession_chrome_lease_acquire"],
            vec![
                ex(
                    "select_by_value",
                    "Select an option by its exact value attribute on a native <select> element.",
                    json!({
                        "agent_id": EXAMPLE_AGENT_ID,
                        "chrome_id": "chrome-1",
                        "expected_instance_id": "inst-1",
                        "tab_id": "tab-1",
                        "expected_document_epoch": 1,
                        "lease_id": "lease-1",
                        "lease_generation": 1,
                        "target": { "snapshot_id": "snap-1", "element_ref": "el-5" },
                        "value": "pinned"
                    }),
                ),
                ex(
                    "select_by_label",
                    "Select an option by its visible label text on a native <select> element.",
                    json!({
                        "agent_id": EXAMPLE_AGENT_ID,
                        "chrome_id": "chrome-1",
                        "expected_instance_id": "inst-1",
                        "tab_id": "tab-1",
                        "expected_document_epoch": 1,
                        "lease_id": "lease-1",
                        "lease_generation": 1,
                        "target": { "snapshot_id": "snap-1", "element_ref": "el-5" },
                        "label": "Pinned revision"
                    }),
                ),
            ],
        ),
        "nession_chrome_lease_acquire" => meta(
            name,
            &["nession_chrome_tabs"],
            vec![ex(
                "acquire_lease",
                "Acquire an exclusive mutation lease on an authorized tab.",
                json!({
                    "agent_id": EXAMPLE_AGENT_ID,
                    "chrome_id": "chrome-1",
                    "expected_instance_id": "inst-1",
                    "tab_id": "tab-1",
                    "holder_id": "mcp-client",
                    "holder_kind": "agent",
                    "takeover": false,
                    "ttl_ms": 60000
                }),
            )],
        ),
        "nession_chrome_lease_release" => meta(
            name,
            &["nession_chrome_lease_acquire"],
            vec![ex(
                "release_lease",
                "Release a previously acquired tab mutation lease.",
                json!({
                    "agent_id": EXAMPLE_AGENT_ID,
                    "chrome_id": "chrome-1",
                    "expected_instance_id": "inst-1",
                    "tab_id": "tab-1",
                    "lease_id": "lease-1",
                    "lease_generation": 1
                }),
            )],
        ),
        "nession_chrome_auth_status" => meta(
            name,
            &["nession_chrome_list"],
            vec![ex(
                "check_remote_access",
                "Read remote-access readiness and domain allowlist state for a paired Chrome profile.",
                json!({
                    "agent_id": EXAMPLE_AGENT_ID,
                    "chrome_id": "chrome-ext-1"
                }),
            )],
        ),
        "nession_memory_status" => meta(
            name,
            &[],
            vec![
                ex(
                    "cluster_status",
                    "Inspect all persisted Project Memory policies and Agent runtime statuses.",
                    json!({}),
                ),
                ex(
                    "project_status",
                    "Inspect one Project's opt-in Memory policy and rolling shard catalog.",
                    json!({ "project_id": EXAMPLE_PROJECT_ID }),
                ),
            ],
        ),
        "nession_memory_search" => meta(
            name,
            &["nession_memory_status"],
            vec![
                ex(
                    "search_active",
                    "Search active curated Memory records across registered Agents using offline SQLite FTS5.",
                    json!({ "text": "SQLite WAL", "limit": 10 }),
                ),
                ex(
                    "search_scoped_cjk",
                    "Search Chinese/English technical decisions on one explicit Agent.",
                    json!({
                        "agent_id": EXAMPLE_AGENT_ID,
                        "text": "中文决策",
                        "kinds": ["technical_decision"]
                    }),
                ),
            ],
        ),
        "nession_memory_retrieve" => meta(
            name,
            &["nession_memory_status"],
            vec![
                ex(
                    "default_hot_retrieve",
                    "Retrieve active curated records plus <=7d hot-window conversation slices without fetching cold archive.",
                    json!({ "query_text": "WAL", "hot_window_days": 7 }),
                ),
                ex(
                    "provenance_drill_down",
                    "Explicitly drill down into one provenance-anchored cold archive segment slice.",
                    json!({
                        "agent_id": EXAMPLE_AGENT_ID,
                        "cold_fetch": {
                            "trigger_kind": "provenance_drill_down",
                            "memory_id": "mem-1",
                            "provenance_index": 0
                        }
                    }),
                ),
            ],
        ),
        "nession_memory_curate" => meta(
            name,
            &["nession_memory_status", "nession_memory_search"],
            vec![
                ex(
                    "stage_candidate",
                    "Stage a candidate Memory record onto `staging` before provenance verification.",
                    json!({
                        "action": "stage",
                        "agent_id": EXAMPLE_AGENT_ID,
                        "memory_id": "mem-wal-1",
                        "kind": "technical_decision",
                        "scope": "global",
                        "claim_key": "memory.sqlite.journal_mode",
                        "title": "Use SQLite WAL mode",
                        "tags": ["sqlite"],
                        "body_md": "Checkpoints use SQLite WAL with synchronous FULL."
                    }),
                ),
                ex(
                    "promote_with_provenance",
                    "Promote a validated record onto `main` with mandatory P0 provenance.",
                    json!({
                        "action": "promote",
                        "agent_id": EXAMPLE_AGENT_ID,
                        "memory_id": "mem-wal-1",
                        "kind": "technical_decision",
                        "scope": "global",
                        "claim_key": "memory.sqlite.journal_mode",
                        "title": "Use SQLite WAL mode",
                        "provenance": [{
                            "provider_id": "codex",
                            "storage_scope_id": "local",
                            "conversation_id": "conv-1",
                            "source_generation": 1,
                            "segment_seq": 0,
                            "start_line": 1,
                            "end_line": 3,
                            "source_sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
                            "extracted_at": "2027-01-01T00:00:00Z",
                            "extractor_version": "manual-v1",
                            "confidence": 0.95
                        }],
                        "body_md": "Checkpoints use SQLite WAL with synchronous FULL."
                    }),
                ),
            ],
        ),
        "nession_memory_retract" => meta(
            name,
            &["nession_memory_search"],
            vec![ex(
                "retract_record",
                "Logically retract a curated Memory record and immediately exclude it from default FTS5 search.",
                json!({
                    "agent_id": EXAMPLE_AGENT_ID,
                    "memory_id": "mem-wal-1",
                    "reason": "superseded by policy update",
                    "retracted_by": "operator",
                    "scrub_body": true
                }),
            )],
        ),
        _ => return None,
    })
}
