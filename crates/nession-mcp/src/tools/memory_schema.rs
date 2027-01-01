//! Shared `#5819` connector-safe schema normalizer, bounds enrichment, and
//! error mapping helpers for the 5 first-party Memory MCP tools (`#5894`).

use nession_protocol::contracts::memory::v1::{
    MemoryColdFetchRequestDto, MemoryColdFetchTriggerDto, MemoryColdFetchTriggerKind,
    MemoryProvenanceDto, MEMORY_CURATED_FILE_MAX_BYTES, MEMORY_DEFAULT_HOT_WINDOW_DAYS,
    MEMORY_MAX_HOT_BYTES, MEMORY_MAX_HOT_TOKENS,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::error::{ToolError, ToolErrorKind};
use crate::tools::project_schema::PROJECT_ID_PATTERN;

pub(crate) const SHA256_HEX_PATTERN: &str = "^[0-9a-f]{64}$";

/// Connector-safe provenance input mirroring `MemoryProvenanceDto`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct MemoryProvenanceArg {
    /// Source provider id (`claude`, `codex`, `agy`).
    pub provider_id: String,
    /// Storage scope id (e.g. `local`).
    pub storage_scope_id: String,
    /// Canonical conversation id.
    pub conversation_id: String,
    /// Monotonic source generation (`>= 1`).
    pub source_generation: u64,
    /// Zero-based immutable segment sequence number.
    pub segment_seq: u32,
    /// Inclusive 1-based start line within the P0 segment.
    pub start_line: u64,
    /// Inclusive 1-based end line (`>= start_line`) within the P0 segment.
    pub end_line: u64,
    /// Lowercase 64-hex SHA-256 digest of the source P0 segment.
    pub source_sha256: String,
    /// RFC 3339 extraction timestamp.
    pub extracted_at: String,
    /// Extractor version identifier.
    pub extractor_version: String,
    /// Extraction confidence in `0.0..=1.0`.
    pub confidence: f64,
    /// Optional archive year (e.g. `2027`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub year: Option<i32>,
    /// Optional archive month (`1..=12`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub month: Option<u32>,
    /// Optional shard repository name from `catalog/shards.json`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shard_name: Option<String>,
}

impl From<MemoryProvenanceArg> for MemoryProvenanceDto {
    fn from(arg: MemoryProvenanceArg) -> Self {
        Self {
            provider_id: arg.provider_id,
            storage_scope_id: arg.storage_scope_id,
            conversation_id: arg.conversation_id,
            source_generation: arg.source_generation,
            segment_seq: arg.segment_seq,
            start_line: arg.start_line,
            end_line: arg.end_line,
            source_sha256: arg.source_sha256,
            extracted_at: arg.extracted_at,
            extractor_version: arg.extractor_version,
            confidence: arg.confidence,
            year: arg.year,
            month: arg.month,
            shard_name: arg.shard_name,
        }
    }
}

/// Connector-safe explicit cold archive fetch trigger argument.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ColdFetchArg {
    /// Trigger kind (`explicit_request` or `provenance_drill_down`).
    pub trigger_kind: MemoryColdFetchTriggerKind,
    /// Non-empty reason required when `trigger_kind` is `explicit_request`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Curated record id required when `trigger_kind` is `provenance_drill_down`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_id: Option<String>,
    /// Zero-based provenance index for `provenance_drill_down` (defaults to `0`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance_index: Option<u32>,
    /// Source provider id for `explicit_request`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    /// Source storage scope id for `explicit_request`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage_scope_id: Option<String>,
    /// Source conversation id for `explicit_request`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<String>,
    /// Source generation (`>= 1`) for `explicit_request`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_generation: Option<u64>,
    /// Segment sequence number for `explicit_request`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub segment_seq: Option<u32>,
    /// Archive year for `explicit_request`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub year: Option<i32>,
    /// Archive month (`1..=12`) for `explicit_request`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub month: Option<u32>,
    /// Optional preferred shard name from `catalog/shards.json`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_shard: Option<String>,
    /// Optional expected lowercase 64-hex SHA-256 segment digest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_sha256: Option<String>,
    /// Optional inclusive 1-based start line slice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_line: Option<u64>,
    /// Optional inclusive 1-based end line slice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_line: Option<u64>,
}

impl From<ColdFetchArg> for MemoryColdFetchRequestDto {
    fn from(arg: ColdFetchArg) -> Self {
        Self {
            trigger: MemoryColdFetchTriggerDto {
                kind: arg.trigger_kind,
                reason: arg.reason,
                memory_id: arg.memory_id,
                provenance_index: arg.provenance_index,
            },
            provider_id: arg.provider_id,
            storage_scope_id: arg.storage_scope_id,
            conversation_id: arg.conversation_id,
            source_generation: arg.source_generation,
            segment_seq: arg.segment_seq,
            year: arg.year,
            month: arg.month,
            preferred_shard: arg.preferred_shard,
            expected_sha256: arg.expected_sha256,
            start_line: arg.start_line,
            end_line: arg.end_line,
        }
    }
}

/// Map a Server `server.memory.*` refusal into a canonical lowercase [`ToolError`].
pub(crate) fn map_memory_server_error(
    error_kind: Option<&str>,
    error: Option<String>,
    fallback: &str,
) -> ToolError {
    let message = error.unwrap_or_else(|| fallback.to_string());
    let reason = error_kind.unwrap_or("backend");
    let kind = match reason {
        "invalid"
        | "invalid_argument"
        | "redaction_blocked"
        | "curated_file_too_large"
        | "missing_provenance"
        | "branch_policy_violation"
        | "forbidden_target_repo"
        | "forbidden_branch_knowledge"
        | "credentials_forbidden"
        | "scope_too_large" => ToolErrorKind::InvalidArgument,
        "not_found" => ToolErrorKind::NotFound,
        "conflict" | "contested_claim" | "conflict_state" | "concurrency_conflict" => {
            ToolErrorKind::Conflict
        }
        "unavailable"
        | "unauthorized"
        | "memory_disabled"
        | "memory_policy_disabled"
        | "credential_denied" => ToolErrorKind::Unavailable,
        "timeout" => ToolErrorKind::Timeout,
        "unsupported" => ToolErrorKind::Unsupported,
        _ => ToolErrorKind::Backend,
    };
    ToolError::with_reason(kind, reason, message)
}

/// Build a `#5819`-compliant connector-safe JSON Schema for a Memory MCP tool.
pub(crate) fn connector_safe_memory_schema<T: schemars::JsonSchema>() -> Map<String, Value> {
    let mut value = Value::Object(crate::tools::project_schema::connector_safe_schema::<T>());
    apply_memory_constraints(&mut value);
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

pub(crate) fn set_schema_examples(schema: &mut Map<String, Value>, examples: Value) {
    schema.insert("examples".to_string(), examples);
}

fn apply_memory_constraints(node: &mut Value) {
    fn walk(value: &mut Value, field_name: Option<&str>) {
        let Some(map) = value.as_object_mut() else {
            return;
        };
        if let Some(name) = field_name {
            if let Some(desc) = fallback_memory_field_description(name) {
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
    let is_num = map.get("type").and_then(Value::as_str) == Some("number");

    if is_str {
        match name {
            "project_id" => {
                map.insert("pattern".to_string(), json!(PROJECT_ID_PATTERN));
                map.insert("minLength".to_string(), json!(1));
            }
            "agent_id" | "memory_id" | "claim_key" | "reason" | "retracted_by"
            | "extractor_version" | "provider_id" | "storage_scope_id" | "conversation_id" => {
                map.insert("minLength".to_string(), json!(1));
            }
            "source_sha256" | "expected_sha256" => {
                map.insert("pattern".to_string(), json!(SHA256_HEX_PATTERN));
            }
            "body_md" => {
                map.insert(
                    "maxLength".to_string(),
                    json!(MEMORY_CURATED_FILE_MAX_BYTES - 1),
                );
            }
            _ => {}
        }
    }

    if is_int {
        match name {
            "hot_window_days" => {
                map.insert("minimum".to_string(), json!(0));
                map.insert("maximum".to_string(), json!(MEMORY_DEFAULT_HOT_WINDOW_DAYS));
            }
            "max_hot_bytes" => {
                map.insert("minimum".to_string(), json!(0));
                map.insert("maximum".to_string(), json!(MEMORY_MAX_HOT_BYTES));
            }
            "max_hot_tokens" => {
                map.insert("minimum".to_string(), json!(0));
                map.insert("maximum".to_string(), json!(MEMORY_MAX_HOT_TOKENS));
            }
            "limit" | "max_curated_records" => {
                map.insert("minimum".to_string(), json!(1));
                map.insert("maximum".to_string(), json!(100));
            }
            "source_generation" | "start_line" | "end_line" | "version" => {
                map.insert("minimum".to_string(), json!(1));
            }
            "month" => {
                map.insert("minimum".to_string(), json!(1));
                map.insert("maximum".to_string(), json!(12));
            }
            _ => {}
        }
    }

    if is_num && name == "confidence" {
        map.insert("minimum".to_string(), json!(0.0));
        map.insert("maximum".to_string(), json!(1.0));
    }
}

fn fallback_memory_field_description(name: &str) -> Option<&'static str> {
    match name {
        "kind" => Some("Curated Memory record kind (`fact`, `preference`, `technical_decision`, `domain_knowledge`, `concept`, or `experience`)."),
        "scope" => Some("Authority scope (`project`, `user`, or `global`)."),
        "status" => Some("Record lifecycle status (`active`, `superseded`, `contested`, or `retracted`), or live Agent Memory runtime status."),
        "outcome" => Some("Curated record mutation outcome (`staged`, `activated`, `unchanged`, `contested`, or `resolved`)."),
        "action" => Some("Curated Memory action (`stage`, `promote`, or `resolve`)."),
        "trigger_kind" => Some("Explicit cold-fetch trigger kind (`explicit_request` or `provenance_drill_down`)."),
        "agent_id" => Some("Canonical Agent node identifier."),
        "error" => Some("Non-secret diagnostic error message when an observation or operation failed."),
        "online" => Some("Whether the Agent is currently connected to the Server."),
        "reachable" => Some("Whether the Agent answered the Memory RPC probe within the timeout."),
        "background_task_running" => Some("Whether the Agent's periodic Memory sync scheduler task is active."),
        "batch_interval_secs" => Some("Minimum interval in seconds between scheduled Memory sync pushes."),
        "checkpoints_db_path" => Some("Agent-local SQLite WAL checkpoint database path."),
        "enabled" => Some("Whether Memory runtime or Project policy is opted in."),
        "fts_db_path" => Some("Agent-local offline SQLite FTS5 derived index path."),
        "last_commit_oid" => Some("Git commit OID produced by the most recent flushed Memory sync."),
        "last_error" => Some("Most recent non-secret sync or FTS error recorded on the Agent."),
        "last_sync_at" => Some("RFC 3339 timestamp of the most recent sync attempt."),
        "sqlite_opened" => Some("Whether the Agent has opened its local Memory SQLite database."),
        "storage_root" => Some("Agent-local root directory holding Memory runtime files."),
        "target_ref" => Some("Isolated per-node Git ref targeted by Agent sync (`refs/memory/nodes/<agent_id>`)."),
        "total_sync_runs" => Some("Total number of sync cycles attempted by the Agent process."),
        "active_indexed" => Some("Count of active curated records indexed in local SQLite FTS5."),
        "elapsed_ms" => Some("Wall-clock duration of the FTS5 rebuild in milliseconds."),
        "files_scanned" => Some("Total curated Markdown files scanned during the FTS5 rebuild."),
        "index_digest" => Some("Deterministic SHA-256 digest of the rebuilt FTS5 index."),
        "max_file_bytes" => Some("Largest scanned curated Markdown file size in bytes (must be < 350 KiB)."),
        "other_status_indexed" => Some("Count of non-active, non-retracted records indexed for audit lookups."),
        "retracted_tombstones" => Some("Count of retracted tombstone records excluded from default search."),
        "active_shard" => Some("Name of the currently writable rolling raw archive shard."),
        "project_id" => Some("Server-minted Project identifier (`project-<uuid>`)."),
        "revision" => Some("Monotonic CAS revision number of the Project Memory policy."),
        "shard_count" => Some("Number of rolling shard entries registered in the shard catalog."),
        "target_repo_url" => Some("Dedicated private Memory repository URL (never `BestNathan/nession`, never contains credentials)."),
        "updated_at_ms" => Some("Last update timestamp in Unix epoch milliseconds."),
        "created_at_ms" => Some("Creation timestamp in Unix epoch milliseconds."),
        "main_branch" => Some("Curated active Memory branch name (defaults to `main`; never `knowledge`)."),
        "staging_branch" => Some("Candidate and conflict review branch name (defaults to `staging`; never `knowledge`)."),
        "archive_branch" => Some("Superseded/retracted snapshot archive branch name (defaults to `archive`; never `knowledge`)."),
        "hot_window_days" => Some("Default hot-window horizon in days (`<= 7`)."),
        "strip_telemetry" => Some("Optional opt-in flag to strip provider telemetry events during P0 ingest (default `false`)."),
        "strip_encrypted_content" => Some("Optional opt-in flag to strip incompressible encrypted blobs during P0 ingest (default `false`)."),
        "hard_rollover_bytes" => Some("Hard shard rollover threshold in packed bytes (default 3.5 GiB)."),
        "repo_prefix" => Some("Rolling shard repository naming prefix (default `nession-memory`)."),
        "soft_warn_bytes" => Some("Soft shard warning threshold in packed bytes (default 3.0 GiB)."),
        "schema_version" => Some("Shard catalog schema version."),
        "shards" => Some("Rolling shard entries tracked in `catalog/shards.json`."),
        "created_at" => Some("RFC 3339 creation timestamp."),
        "updated_at" => Some("RFC 3339 last update timestamp."),
        "name" => Some("Rolling shard repository name."),
        "packed_bytes" => Some("Observed packed Git object size of the shard in bytes."),
        "part" => Some("1-based overflow part number within the half-year period."),
        "period" => Some("Half-year rolling shard period (`YYYYH1` or `YYYYH2`)."),
        "sealed" => Some("Whether the shard is sealed read-only after rollover."),
        "result_count" => Some("Number of results returned by this Agent."),
        "state" => Some("Per-Agent coverage state (`searched`, `retrieved`, `unavailable`, `disabled`, `unsupported`, or `error`)."),
        "claim_key" => Some("Canonical claim key used to detect competing claims."),
        "memory_id" => Some("Unique curated Memory record identifier."),
        "score" => Some("BM25 relevance score from offline SQLite FTS5 search."),
        "snippet" => Some("Bounded matched text snippet from the curated record."),
        "title" => Some("Optional human-readable title of the curated record."),
        "version" => Some("Monotonic curated record version number (`>= 1`)."),
        "conversation_id" => Some("Canonical conversation identifier."),
        "last_activity_at" => Some("RFC 3339 timestamp of the conversation's last recorded activity."),
        "month" => Some("Archive month (`1..=12`)."),
        "year" => Some("Archive year (e.g. `2027`)."),
        "provider_id" => Some("Coding agent provider identifier (`claude`, `codex`, or `agy`)."),
        "resolved_shard" => Some("Rolling shard repository name resolved from `catalog/shards.json`."),
        "source_generation" => Some("Monotonic P0 source generation (`>= 1`)."),
        "storage_scope_id" => Some("Logical storage scope identifier (e.g. `local`)."),
        "bytes_returned" => Some("Total UTF-8 bytes returned in this transcript slice."),
        "coverage_state" => Some("Coverage classification for the fetched cold segment slice."),
        "lines" => Some("Bounded UTF-8 transcript lines returned for this slice."),
        "segment_seq" => Some("Zero-based immutable P0 segment sequence number."),
        "provenance_index" => Some("Zero-based index into the record's `provenance[]` array."),
        "reason" => Some("Non-empty human-readable reason for the explicit cold fetch or retraction."),
        "truncated" => Some("True when lines were truncated to stay within the bounded relay byte cap."),
        "verified_sha256" => Some("Verified lowercase 64-hex SHA-256 digest of the fetched segment."),
        "absent_or_empty" => Some("Count of requested conversations absent or without transcripts."),
        "cold_filtered" => Some("Count of cold `>7d` conversations omitted from default retrieval."),
        "cold_segments_fetched" => Some("Number of cold archive segments fetched (0 on default retrieval)."),
        "hot_budget_truncated" => Some("Count of hot-window conversations truncated by byte/token budgets."),
        "hot_included" => Some("Count of `<=7d` hot-window conversations included in the response."),
        "pruned_or_unavailable" => Some("Count of conversations pruned by provider retention or unavailable."),
        "body_md" => Some("Markdown body of the curated Memory record (strictly < 350 KiB)."),
        "provenance_count" => Some("Number of P0 provenance anchors attached to the curated record."),
        "tags" => Some("Categorization tags associated with the curated record."),
        "estimated_tokens" => Some("Estimated token count of the returned hot-window conversation slice."),
        _ => None,
    }
}
