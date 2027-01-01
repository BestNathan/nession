//! `agent.memory.*` & `server.memory.*` v1 contracts — Memory Runtime P2a/P2b (`#5893`, `#5894`).
//!
//! All `agent.memory.*` units are answered by `nession-agent` over the canonical
//! `ExtensionCommandResponse<T>` envelope (`#5885`).
//! All `server.memory.*` units are served by `nession-server` for per-Project
//! opt-in policy/catalog management and typed cross-node orchestration.
//!
//! Security & framing notes:
//! - Transmitted field names are strictly `snake_case` (`protocol-gate` Rule 6).
//! - Structured failure payloads use [`AgentMemoryError`] (`{ code, message }`)
//!   rather than a bare string `error` field so
//!   `unwrap_extension_command_response_value` preserves them intact instead of
//!   misclassifying them as untyped extension handler crashes.
//! - Zero raw credentials, tokens, or secret material ever appear in any DTO.
//! - Server never relays bulk P0 transcript payloads (`MEMORY_MAX_HOT_BYTES = 256 KiB`).

use serde::{Deserialize, Serialize};

// ── Shared canonical limits & constants ─────────────────────────────────

/// Strict hard cap for curated Markdown files on `main` (350 KiB, Blackbird limit).
pub const MEMORY_CURATED_FILE_MAX_BYTES: usize = 350 * 1024;
/// Default hot-window horizon (7 days).
pub const MEMORY_DEFAULT_HOT_WINDOW_DAYS: i64 = 7;
/// Default/maximum hot-window bytes relayed through Server (256 KiB).
pub const MEMORY_MAX_HOT_BYTES: u64 = 256 * 1024;
/// Default/maximum estimated tokens relayed for hot-window slices.
pub const MEMORY_MAX_HOT_TOKENS: u64 = 64_000;
/// Default shard soft warning threshold (3.0 GiB).
pub const MEMORY_DEFAULT_SHARD_SOFT_WARN_BYTES: u64 = 3 * 1024 * 1024 * 1024;
/// Default shard hard rollover threshold (3.5 GiB).
pub const MEMORY_DEFAULT_SHARD_HARD_ROLLOVER_BYTES: u64 = 3_758_096_384;
/// Maximum concurrent Agent fan-out for cross-node Server queries.
pub const MEMORY_MAX_FANOUT_AGENTS: usize = 32;
/// Default batch sync interval (seconds).
pub const MEMORY_DEFAULT_BATCH_INTERVAL_SECS: u64 = 3600;
/// Minimum allowed batch sync interval (seconds).
pub const MEMORY_MIN_BATCH_INTERVAL_SECS: u64 = 60;
/// Maximum allowed batch sync interval (seconds).
pub const MEMORY_MAX_BATCH_INTERVAL_SECS: u64 = 86_400;

/// Wire name for `agent.memory.status`.
pub const AGENT_MEMORY_STATUS_WIRE: &str = "agent.memory.status";
/// Wire name for `agent.memory.sync`.
pub const AGENT_MEMORY_SYNC_WIRE: &str = "agent.memory.sync";
/// Wire name for `agent.memory.search`.
pub const AGENT_MEMORY_SEARCH_WIRE: &str = "agent.memory.search";
/// Wire name for `agent.memory.retrieve`.
pub const AGENT_MEMORY_RETRIEVE_WIRE: &str = "agent.memory.retrieve";
/// Wire name for `agent.memory.record.stage`.
pub const AGENT_MEMORY_RECORD_STAGE_WIRE: &str = "agent.memory.record.stage";
/// Wire name for `agent.memory.record.promote`.
pub const AGENT_MEMORY_RECORD_PROMOTE_WIRE: &str = "agent.memory.record.promote";
/// Wire name for `agent.memory.record.resolve`.
pub const AGENT_MEMORY_RECORD_RESOLVE_WIRE: &str = "agent.memory.record.resolve";
/// Wire name for `agent.memory.record.retract`.
pub const AGENT_MEMORY_RECORD_RETRACT_WIRE: &str = "agent.memory.record.retract";

/// Wire name for `server.memory.config.get`.
pub const SERVER_MEMORY_CONFIG_GET_WIRE: &str = "server.memory.config.get";
/// Wire name for `server.memory.config.update`.
pub const SERVER_MEMORY_CONFIG_UPDATE_WIRE: &str = "server.memory.config.update";
/// Wire name for `server.memory.status`.
pub const SERVER_MEMORY_STATUS_WIRE: &str = "server.memory.status";
/// Wire name for `server.memory.search`.
pub const SERVER_MEMORY_SEARCH_WIRE: &str = "server.memory.search";
/// Wire name for `server.memory.retrieve`.
pub const SERVER_MEMORY_RETRIEVE_WIRE: &str = "server.memory.retrieve";
/// Wire name for `server.memory.record.stage`.
pub const SERVER_MEMORY_RECORD_STAGE_WIRE: &str = "server.memory.record.stage";
/// Wire name for `server.memory.record.promote`.
pub const SERVER_MEMORY_RECORD_PROMOTE_WIRE: &str = "server.memory.record.promote";
/// Wire name for `server.memory.record.resolve`.
pub const SERVER_MEMORY_RECORD_RESOLVE_WIRE: &str = "server.memory.record.resolve";
/// Wire name for `server.memory.record.retract`.
pub const SERVER_MEMORY_RECORD_RETRACT_WIRE: &str = "server.memory.record.retract";

fn default_true() -> bool {
    true
}

fn default_version_one() -> u64 {
    1
}

/// Fail-closed check rejecting any repository URL, slug, or local path
/// targeting the protected upstream `BestNathan/nession` repository.
pub fn is_forbidden_memory_repo(raw: &str) -> bool {
    let normalized = raw
        .trim()
        .trim_end_matches('/')
        .trim_end_matches(".git")
        .trim_end_matches('/')
        .to_ascii_lowercase();
    normalized == "bestnathan/nession"
        || normalized.ends_with("/bestnathan/nession")
        || normalized.ends_with(":bestnathan/nession")
}

/// Fail-closed check rejecting the isolated public `knowledge` branch as well
/// as empty, whitespace-containing, or traversal branch names.
pub fn is_forbidden_memory_branch(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains("..")
        || trimmed.chars().any(char::is_whitespace)
        || trimmed.starts_with('/')
        || trimmed.ends_with('/')
    {
        return true;
    }
    trimmed
        .rsplit('/')
        .next()
        .is_some_and(|seg| seg.eq_ignore_ascii_case("knowledge"))
}

/// Fail-closed check detecting embedded URL userinfo credentials or known
/// raw token prefixes so the Server never stores credentials in policy records.
pub fn contains_embedded_url_credentials(raw: &str) -> bool {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    if let Some(after_scheme) = lower.split_once("://").map(|(_, rest)| rest) {
        let authority = after_scheme
            .split(['/', '?', '#'])
            .next()
            .unwrap_or(after_scheme);
        if authority.contains('@') {
            return true;
        }
    }
    const TOKEN_PREFIXES: &[&str] = &[
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "sk-ant-",
        "sk-proj-",
        "sk-",
        "akia",
        "asia",
        "aiza",
        "xoxb-",
        "xoxp-",
    ];
    TOKEN_PREFIXES.iter().any(|prefix| lower.contains(prefix))
}

// ── Shared enums & DTOs ─────────────────────────────────────────────────

/// Six first-class curated Memory record kinds (mirrors `nession-memory`).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryRecordKind {
    Fact,
    Preference,
    TechnicalDecision,
    DomainKnowledge,
    Concept,
    Experience,
}

/// Authority scope of a curated Memory record.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryRecordScope {
    Project,
    User,
    Global,
}

/// Lifecycle status of a curated Memory record.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryRecordStatus {
    Active,
    Superseded,
    Contested,
    Retracted,
}

/// Outcome of a scheduled or on-demand Memory sync batch evaluation.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryBatchOutcomeKind {
    Disabled,
    IntervalNotElapsed,
    SkippedNoOp,
    Flushed,
}

/// Structured, non-secret error returned inside `agent.memory.*` responses.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentMemoryError {
    pub code: String,
    pub message: String,
}

impl AgentMemoryError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

/// Counters emitted by one Memory sync cycle.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemorySyncStatsSummary {
    pub considered: u64,
    pub excluded_by_policy: u64,
    pub unchanged: u64,
    pub rewritten_generations: u64,
    pub empty_no_transcript: u64,
    pub pruning_gaps: u64,
    pub segments_created: u64,
    pub segments_deduplicated: u64,
    pub segments_skipped_resumed: u64,
    pub manifests_written: u64,
    pub redactions_applied: u64,
    pub blocked_redaction: u64,
    pub error_count: u64,
}

/// Deterministic summary of a local SQLite FTS5 index rebuild.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryFtsRebuildSummary {
    pub files_scanned: u64,
    pub active_indexed: u64,
    pub other_status_indexed: u64,
    pub retracted_tombstones: u64,
    pub max_file_bytes: u64,
    pub index_digest: String,
    pub elapsed_ms: u64,
}

/// One ranked offline SQLite FTS5 search hit.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemorySearchHitDto {
    pub memory_id: String,
    pub kind: MemoryRecordKind,
    pub scope: MemoryRecordScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub claim_key: String,
    pub version: u64,
    pub status: MemoryRecordStatus,
    pub title: String,
    pub updated_at: String,
    pub score: f64,
    pub snippet: String,
}

/// Curated active Memory record returned by tiered retrieval.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryCuratedRecordDto {
    pub memory_id: String,
    pub kind: MemoryRecordKind,
    pub scope: MemoryRecordScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub claim_key: String,
    pub version: u64,
    pub status: MemoryRecordStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    pub body_md: String,
    pub updated_at: String,
    pub provenance_count: u64,
}

/// Bounded hot-window conversation slice returned by tiered retrieval.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryHotConversationDto {
    pub provider_id: String,
    pub storage_scope_id: String,
    pub conversation_id: String,
    pub last_activity_at: String,
    pub bytes_returned: u64,
    pub estimated_tokens: u64,
    #[serde(default)]
    pub lines: Vec<String>,
}

/// Pointer to a cold archive conversation omitted from default retrieval.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryColdArchivePointerDto {
    pub provider_id: String,
    pub storage_scope_id: String,
    pub conversation_id: String,
    pub last_activity_at: String,
    pub source_generation: u64,
    pub year: i32,
    pub month: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_shard: Option<String>,
}

/// Aggregate coverage accounting returned by tiered retrieval.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryRetrievalCoverageDto {
    pub hot_included: u64,
    pub hot_budget_truncated: u64,
    pub cold_filtered: u64,
    pub pruned_or_unavailable: u64,
    pub absent_or_empty: u64,
    pub cold_segments_fetched: u64,
}

// ── agent.memory.status ─────────────────────────────────────────────────

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentMemoryStatusPayload {}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentMemoryStatusResponse {
    pub enabled: bool,
    pub agent_id: String,
    pub target_ref: String,
    pub background_task_running: bool,
    pub sqlite_opened: bool,
    pub batch_interval_secs: u64,
    pub storage_root: String,
    pub checkpoints_db_path: String,
    pub fts_db_path: String,
    pub total_sync_runs: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_sync_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_batch_outcome: Option<MemoryBatchOutcomeKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_commit_oid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_fts_rebuild: Option<MemoryFtsRebuildSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

// ── agent.memory.sync ───────────────────────────────────────────────────

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentMemorySyncPayload {
    #[serde(default)]
    pub force_immediate: bool,
    #[serde(default)]
    pub rebuild_fts: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_message: Option<String>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentMemorySyncResponse {
    pub ok: bool,
    pub enabled: bool,
    pub batch_outcome: MemoryBatchOutcomeKind,
    pub target_ref: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_oid: Option<String>,
    pub entries_written: u64,
    pub stats: MemorySyncStatsSummary,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fts_rebuild: Option<MemoryFtsRebuildSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<AgentMemoryError>,
}

// ── agent.memory.search ─────────────────────────────────────────────────

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentMemorySearchPayload {
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub kinds: Vec<MemoryRecordKind>,
    #[serde(default)]
    pub scopes: Vec<MemoryRecordScope>,
    #[serde(default)]
    pub statuses: Vec<MemoryRecordStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_after: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_before: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    #[serde(default)]
    pub rebuild_index: bool,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentMemorySearchResponse {
    pub ok: bool,
    pub enabled: bool,
    #[serde(default)]
    pub hits: Vec<MemorySearchHitDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rebuild: Option<MemoryFtsRebuildSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<AgentMemoryError>,
}

// ── agent.memory.retrieve ───────────────────────────────────────────────

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentMemoryRetrievePayload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query_text: Option<String>,
    #[serde(default)]
    pub kinds: Vec<MemoryRecordKind>,
    #[serde(default)]
    pub scopes: Vec<MemoryRecordScope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage_scope_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hot_window_days: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_hot_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_hot_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_curated_records: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cold_fetch: Option<MemoryColdFetchRequestDto>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentMemoryRetrieveResponse {
    pub ok: bool,
    pub enabled: bool,
    #[serde(default)]
    pub curated_records: Vec<MemoryCuratedRecordDto>,
    #[serde(default)]
    pub hot_conversations: Vec<MemoryHotConversationDto>,
    #[serde(default)]
    pub cold_archive_omitted: Vec<MemoryColdArchivePointerDto>,
    pub coverage: MemoryRetrievalCoverageDto,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cold_fetch_result: Option<MemoryColdFetchResultDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<AgentMemoryError>,
}

// ── Explicit cold archive fetch & provenance drill-down ─────────────────

/// Kind of explicit authorization trigger for fetching a `>7d` cold segment.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryColdFetchTriggerKind {
    ExplicitRequest,
    ProvenanceDrillDown,
}

/// Flat connector-safe trigger descriptor for on-demand cold archive fetches.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryColdFetchTriggerDto {
    pub kind: MemoryColdFetchTriggerKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance_index: Option<u32>,
}

/// On-demand request for a single bounded cold archive segment or provenance slice.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryColdFetchRequestDto {
    pub trigger: MemoryColdFetchTriggerDto,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage_scope_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_generation: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub segment_seq: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub year: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub month: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_shard: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_line: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_line: Option<u64>,
}

/// Result of an explicit bounded cold archive fetch or provenance drill-down.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryColdFetchResultDto {
    pub trigger: MemoryColdFetchTriggerDto,
    pub provider_id: String,
    pub storage_scope_id: String,
    pub conversation_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_shard: Option<String>,
    pub source_generation: u64,
    pub segment_seq: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified_sha256: Option<String>,
    pub coverage_state: String,
    pub bytes_returned: u64,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub lines: Vec<String>,
}

// ── Curated record provenance & mutation DTOs (`agent.memory.record.*`) ─

/// P0 provenance anchor required on every curated record promoted to `main`.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryProvenanceDto {
    pub provider_id: String,
    pub storage_scope_id: String,
    pub conversation_id: String,
    pub source_generation: u64,
    pub segment_seq: u32,
    pub start_line: u64,
    pub end_line: u64,
    pub source_sha256: String,
    pub extracted_at: String,
    pub extractor_version: String,
    pub confidence: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub year: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub month: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shard_name: Option<String>,
}

/// Curated Memory record input payload shared by `stage` and `promote`.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryRecordInputDto {
    pub memory_id: String,
    pub kind: MemoryRecordKind,
    pub scope: MemoryRecordScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub claim_key: String,
    #[serde(default = "default_version_one")]
    pub version: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub provenance: Vec<MemoryProvenanceDto>,
    pub body_md: String,
}

/// Typed outcome of a curated record stage, promote, or conflict resolution.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryRecordMutationOutcome {
    Staged,
    Activated,
    Unchanged,
    Contested,
    Resolved,
}

/// `agent.memory.record.stage` request payload.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentMemoryRecordStagePayload {
    pub record: MemoryRecordInputDto,
}

/// `agent.memory.record.promote` request payload.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentMemoryRecordPromotePayload {
    pub record: MemoryRecordInputDto,
    #[serde(default)]
    pub verify_provenance: bool,
}

/// `agent.memory.record.resolve` request payload.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentMemoryRecordResolvePayload {
    pub claim_key: String,
    pub scope: MemoryRecordScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub new_memory_id: String,
    pub kind: MemoryRecordKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub provenance: Vec<MemoryProvenanceDto>,
    pub body_md: String,
}

/// Shared response payload for `agent.memory.record.{stage,promote,resolve}`.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentMemoryRecordMutationResponse {
    pub ok: bool,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<MemoryRecordMutationOutcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record: Option<MemoryCuratedRecordDto>,
    #[serde(default)]
    pub conflicted_ids: Vec<String>,
    #[serde(default)]
    pub superseded_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflict_proposal_path: Option<String>,
    #[serde(default)]
    pub fts_rebuilt: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<AgentMemoryError>,
}

/// `agent.memory.record.retract` request payload.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentMemoryRecordRetractPayload {
    pub memory_id: String,
    pub reason: String,
    pub retracted_by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purge_scheduled_at: Option<String>,
    #[serde(default = "default_true")]
    pub scrub_body: bool,
}

/// `agent.memory.record.retract` response payload.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentMemoryRecordRetractResponse {
    pub ok: bool,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<MemoryRecordStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retracted_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retracted_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default)]
    pub fts_removed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<AgentMemoryError>,
}

// ── Server Memory policy, shard catalog & orchestration (`server.memory.*`) ─

/// Rolling shard rollover policy stored as metadata on the Server.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerMemoryShardPolicyDto {
    pub repo_prefix: String,
    pub soft_warn_bytes: u64,
    pub hard_rollover_bytes: u64,
}

/// One shard metadata entry from `catalog/shards.json`.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerMemoryShardEntryDto {
    pub name: String,
    pub period: String,
    pub part: u32,
    pub packed_bytes: u64,
    pub sealed: bool,
    pub created_at: String,
    pub updated_at: String,
}

/// Central shard catalog metadata stored per Project on the Server.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerMemoryShardCatalogDto {
    pub schema_version: u32,
    pub policy: ServerMemoryShardPolicyDto,
    pub active_shard: String,
    #[serde(default)]
    pub shards: Vec<ServerMemoryShardEntryDto>,
}

/// Per-Project opt-in Memory policy persisted on the Server (never stores credentials).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerMemoryProjectPolicy {
    pub project_id: String,
    pub enabled: bool,
    pub revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_repo_url: Option<String>,
    pub main_branch: String,
    pub staging_branch: String,
    pub archive_branch: String,
    pub hot_window_days: i64,
    pub batch_interval_secs: u64,
    pub strip_telemetry: bool,
    pub strip_encrypted_content: bool,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

impl ServerMemoryProjectPolicy {
    /// Return the default disabled policy for a Project with no persisted row.
    pub fn default_for_project(project_id: impl Into<String>) -> Self {
        Self {
            project_id: project_id.into(),
            enabled: false,
            revision: 0,
            target_repo_url: None,
            main_branch: "main".to_string(),
            staging_branch: "staging".to_string(),
            archive_branch: "archive".to_string(),
            hot_window_days: MEMORY_DEFAULT_HOT_WINDOW_DAYS,
            batch_interval_secs: MEMORY_DEFAULT_BATCH_INTERVAL_SECS,
            strip_telemetry: false,
            strip_encrypted_content: false,
            created_at_ms: 0,
            updated_at_ms: 0,
        }
    }
}

/// Compact summary row returned by `server.memory.status`.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerMemoryProjectPolicySummary {
    pub project_id: String,
    pub enabled: bool,
    pub revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_repo_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_shard: Option<String>,
    pub shard_count: u64,
    pub updated_at_ms: i64,
}

/// Per-Agent status observation aggregated by `server.memory.status`.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerMemoryAgentStatusDto {
    pub agent_id: String,
    pub online: bool,
    pub reachable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<AgentMemoryStatusResponse>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Per-Agent coverage row returned by cross-node `server.memory.search` / `retrieve`.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerMemoryAgentCoverageDto {
    pub agent_id: String,
    pub state: String,
    pub result_count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Agent-attributed search hit returned by `server.memory.search`.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServerMemorySearchHitDto {
    pub agent_id: String,
    pub memory_id: String,
    pub kind: MemoryRecordKind,
    pub scope: MemoryRecordScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub claim_key: String,
    pub version: u64,
    pub status: MemoryRecordStatus,
    pub title: String,
    pub updated_at: String,
    pub score: f64,
    pub snippet: String,
}

/// Agent-attributed curated record returned by `server.memory.retrieve`.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerMemoryCuratedRecordDto {
    pub agent_id: String,
    pub memory_id: String,
    pub kind: MemoryRecordKind,
    pub scope: MemoryRecordScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub claim_key: String,
    pub version: u64,
    pub status: MemoryRecordStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    pub body_md: String,
    pub updated_at: String,
    pub provenance_count: u64,
}

/// Agent-attributed hot-window conversation slice returned by `server.memory.retrieve`.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerMemoryHotConversationDto {
    pub agent_id: String,
    pub provider_id: String,
    pub storage_scope_id: String,
    pub conversation_id: String,
    pub last_activity_at: String,
    pub bytes_returned: u64,
    pub estimated_tokens: u64,
    #[serde(default)]
    pub lines: Vec<String>,
}

/// Agent-attributed cold archive pointer returned by `server.memory.retrieve`.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerMemoryColdArchivePointerDto {
    pub agent_id: String,
    pub provider_id: String,
    pub storage_scope_id: String,
    pub conversation_id: String,
    pub last_activity_at: String,
    pub source_generation: u64,
    pub year: i32,
    pub month: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_shard: Option<String>,
}

// ── server.memory.config.get ────────────────────────────────────────────

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerMemoryConfigGetPayload {
    pub project_id: String,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerMemoryConfigGetResponsePayload {
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<ServerMemoryProjectPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shard_catalog: Option<ServerMemoryShardCatalogDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

// ── server.memory.config.update ─────────────────────────────────────────

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerMemoryConfigUpdatePayload {
    pub project_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_repo_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub staging_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hot_window_days: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch_interval_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strip_telemetry: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strip_encrypted_content: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shard_catalog: Option<ServerMemoryShardCatalogDto>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerMemoryConfigUpdateResponsePayload {
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<ServerMemoryProjectPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shard_catalog: Option<ServerMemoryShardCatalogDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

// ── server.memory.status ────────────────────────────────────────────────

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerMemoryStatusPayload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerMemoryStatusResponsePayload {
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<ServerMemoryProjectPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shard_catalog: Option<ServerMemoryShardCatalogDto>,
    #[serde(default)]
    pub policies: Vec<ServerMemoryProjectPolicySummary>,
    #[serde(default)]
    pub agents: Vec<ServerMemoryAgentStatusDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

// ── server.memory.search ────────────────────────────────────────────────

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerMemorySearchPayload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub kinds: Vec<MemoryRecordKind>,
    #[serde(default)]
    pub scopes: Vec<MemoryRecordScope>,
    #[serde(default)]
    pub statuses: Vec<MemoryRecordStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_after: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_before: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    #[serde(default)]
    pub rebuild_index: bool,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServerMemorySearchResponsePayload {
    pub success: bool,
    #[serde(default)]
    pub hits: Vec<ServerMemorySearchHitDto>,
    #[serde(default)]
    pub coverage: Vec<ServerMemoryAgentCoverageDto>,
    #[serde(default)]
    pub complete: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

// ── server.memory.retrieve ──────────────────────────────────────────────

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerMemoryRetrievePayload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query_text: Option<String>,
    #[serde(default)]
    pub kinds: Vec<MemoryRecordKind>,
    #[serde(default)]
    pub scopes: Vec<MemoryRecordScope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage_scope_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hot_window_days: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_hot_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_hot_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_curated_records: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cold_fetch: Option<MemoryColdFetchRequestDto>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerMemoryRetrieveResponsePayload {
    pub success: bool,
    #[serde(default)]
    pub curated_records: Vec<ServerMemoryCuratedRecordDto>,
    #[serde(default)]
    pub hot_conversations: Vec<ServerMemoryHotConversationDto>,
    #[serde(default)]
    pub cold_archive_omitted: Vec<ServerMemoryColdArchivePointerDto>,
    #[serde(default)]
    pub cold_fetch_results: Vec<MemoryColdFetchResultDto>,
    pub coverage: MemoryRetrievalCoverageDto,
    #[serde(default)]
    pub agents: Vec<ServerMemoryAgentCoverageDto>,
    #[serde(default)]
    pub complete: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

// ── server.memory.record.{stage,promote,resolve,retract} ────────────────

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServerMemoryRecordStagePayload {
    pub agent_id: String,
    pub record: MemoryRecordInputDto,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServerMemoryRecordPromotePayload {
    pub agent_id: String,
    pub record: MemoryRecordInputDto,
    #[serde(default)]
    pub verify_provenance: bool,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServerMemoryRecordResolvePayload {
    pub agent_id: String,
    pub claim_key: String,
    pub scope: MemoryRecordScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub new_memory_id: String,
    pub kind: MemoryRecordKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub provenance: Vec<MemoryProvenanceDto>,
    pub body_md: String,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerMemoryRecordMutationResponsePayload {
    pub success: bool,
    pub agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<MemoryRecordMutationOutcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record: Option<MemoryCuratedRecordDto>,
    #[serde(default)]
    pub conflicted_ids: Vec<String>,
    #[serde(default)]
    pub superseded_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflict_proposal_path: Option<String>,
    #[serde(default)]
    pub fts_rebuilt: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerMemoryRecordRetractPayload {
    pub agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub memory_id: String,
    pub reason: String,
    pub retracted_by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purge_scheduled_at: Option<String>,
    #[serde(default = "default_true")]
    pub scrub_body: bool,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerMemoryRecordRetractResponsePayload {
    pub success: bool,
    pub agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<MemoryRecordStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retracted_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retracted_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default)]
    pub fts_removed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}
