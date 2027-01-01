//! `agent.memory.*` v1 contracts — Agent Memory Runtime P2a (`#5893`).
//!
//! All four units are answered by `nession-agent` over the canonical
//! `ExtensionCommandResponse<T>` envelope (`#5885`).
//!
//! Security & framing notes:
//! - Transmitted field names are strictly `snake_case` (`protocol-gate` Rule 6).
//! - Structured failure payloads use [`AgentMemoryError`] (`{ code, message }`)
//!   rather than a bare string `error` field so
//!   `unwrap_extension_command_response_value` preserves them intact instead of
//!   misclassifying them as untyped extension handler crashes.
//! - Zero raw credentials, tokens, or secret material ever appear in any DTO.

use serde::{Deserialize, Serialize};

/// Wire name for `agent.memory.status`.
pub const AGENT_MEMORY_STATUS_WIRE: &str = "agent.memory.status";
/// Wire name for `agent.memory.sync`.
pub const AGENT_MEMORY_SYNC_WIRE: &str = "agent.memory.sync";
/// Wire name for `agent.memory.search`.
pub const AGENT_MEMORY_SEARCH_WIRE: &str = "agent.memory.search";
/// Wire name for `agent.memory.retrieve`.
pub const AGENT_MEMORY_RETRIEVE_WIRE: &str = "agent.memory.retrieve";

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
    pub error: Option<AgentMemoryError>,
}
