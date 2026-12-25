//! Canonical Conversation Read Model wire DTOs aligned with `#5709` and
//! snapshot/cursor semantics for `#5710`.
//!
//! Domain readers/projectors remain owned by `nession-coding-agent` and
//! provider crates (`#5709`). These types are the version-addressable wire
//! projection only.

use serde::{Deserialize, Serialize};

use super::common::{
    BindingConfidence, BindingSource, CodingAgentConversationRef, CodingAgentRuntimeRef,
    CodingAgentSessionRef, CodingAgentTurnRef, SafeParameterEntry,
};

/// Completeness of the underlying provider source, independent of projection
/// filters or byte/item limits.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceCompleteness {
    Complete,
    Partial,
    Unknown,
    Pending,
}

/// Projection bounds and redaction counts reported separately from source
/// completeness so empty-while-initializing or filtered results are never
/// mistaken for complete transcripts.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectionLimits {
    pub max_items: u32,
    pub max_bytes: u32,
    pub filtered_count: u32,
    pub truncated_blocks: u32,
    pub unreadable_records: u32,
    pub omitted_hidden_reasoning: bool,
}

/// Combined coverage metadata for conversation lists and snapshots.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConversationCoverage {
    pub source_completeness: SourceCompleteness,
    pub limits: ProjectionLimits,
}

/// Observed Session/runtime binding metadata attached to a conversation
/// summary. Explicitly informational — never grants runtime authority.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObservedBinding {
    pub session_ref: CodingAgentSessionRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_ref: Option<CodingAgentRuntimeRef>,
    pub confidence: BindingConfidence,
    pub source: BindingSource,
    pub observed_at_ms: i64,
}

/// Conversation summary aligned with `#5709`.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConversationSummaryV3 {
    pub conversation_ref: CodingAgentConversationRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_activity_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_message_preview: Option<String>,
    pub coverage: ConversationCoverage,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_binding: Option<ObservedBinding>,
    pub source_generation: String,
}

/// Message role in the flat ordered conversation timeline.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageRole {
    User,
    Assistant,
    System,
    Tool,
    Unknown,
}

/// Actor emitting the record, modeled separately from [`MessageRole`].
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageActor {
    Human,
    Agent,
    System,
    Subagent,
    Unknown,
}

/// Provenance of a message record's identifier.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IdProvenance {
    NativeStableUid,
    DeterministicSourceOffset,
}

/// Distinguishes full payloads, bounded truncations, intentional filters,
/// redactions, unreadable bytes, and genuinely missing content.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PayloadAvailability {
    Full,
    Truncated,
    Filtered,
    Redacted,
    Unreadable,
    Missing,
}

/// Explicit byte-length, truncation, redaction, and availability metadata.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PayloadBounds {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_bytes: Option<u64>,
    pub retained_bytes: u64,
    pub truncated: bool,
    pub redacted: bool,
    pub availability: PayloadAvailability,
}

/// Format hint for text blocks.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextFormat {
    Plain,
    Markdown,
    Code,
    Unknown,
}

/// Observed tool execution outcome. Never inferred from absence.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCallOutcome {
    Succeeded,
    Failed,
    Cancelled,
    Pending,
    Unknown,
}

/// Attachment metadata category (safe references only, never raw secrets).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentKind {
    File,
    Image,
    Artifact,
    Unknown,
}

/// Tagged content block in a canonical [`MessageRecordV3`].
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MessageBlockV3 {
    Text {
        block_id: String,
        format: TextFormat,
        text: String,
        bounds: PayloadBounds,
    },
    ToolCall {
        block_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        call_ref: Option<String>,
        name: String,
        parameters: Vec<SafeParameterEntry>,
        bounds: PayloadBounds,
        native_paired: bool,
    },
    ToolResult {
        block_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        call_ref: Option<String>,
        outcome: ToolCallOutcome,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output_preview: Option<String>,
        bounds: PayloadBounds,
        correlation_known: bool,
    },
    Attachment {
        block_id: String,
        attachment_kind: AttachmentKind,
        display_name: String,
        safe_ref: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mime_type: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        byte_size: Option<u64>,
        bounds: PayloadBounds,
    },
    ReasoningSummary {
        block_id: String,
        summary_text: String,
        provider_authorized_visible: bool,
        bounds: PayloadBounds,
    },
    RuntimeStatus {
        block_id: String,
        status_code: String,
        summary: String,
        bounds: PayloadBounds,
    },
    Unknown {
        block_id: String,
        native_kind: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        safe_summary: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source_ref: Option<String>,
        bounds: PayloadBounds,
    },
}

/// Flat ordered message record preserving stable scoped IDs, revisions,
/// source order, optional provenance/turn/subagent refs, and unknown blocks.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MessageRecordV3 {
    pub message_id: String,
    pub id_provenance: IdProvenance,
    pub revision: u64,
    pub source_order: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at_ms: Option<i64>,
    pub role: MessageRole,
    pub actor: MessageActor,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_ref: Option<CodingAgentTurnRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_item_ref: Option<String>,
    pub blocks: Vec<MessageBlockV3>,
    pub retracted: bool,
}

/// Retained history boundary so long histories are never misreported as complete.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetainedBoundary {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub earliest_source_order: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_source_order: Option<u64>,
    pub has_older: bool,
    pub has_newer: bool,
    pub retention_capped: bool,
}

/// Explicit reason a stream or cursor requires resetting from a fresh snapshot.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResetReason {
    SourceReplaced,
    CompactedOrRewritten,
    CursorExpired,
    EpochChanged,
    AuthorizationChanged,
    BufferOverflow,
}

/// Paged conversation snapshot with epoch, source generation, watermark seq,
/// coverage, retained boundary, and opaque directional cursors.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConversationSnapshotV3 {
    pub conversation: ConversationSummaryV3,
    pub epoch: String,
    pub source_generation: String,
    pub watermark_seq: u64,
    pub revision: u64,
    pub coverage: ConversationCoverage,
    pub records: Vec<MessageRecordV3>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub older_cursor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub newer_cursor: Option<String>,
    pub retained_boundary: RetainedBoundary,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset_reason: Option<ResetReason>,
}
