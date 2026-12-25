//! Canonical Coding Agent conversation read model (#5709).
//!
//! This module owns the Nession-defined, provider-neutral read projection over
//! Coding Agent conversation history. It is **not** a new runtime, unified
//! engine, replacement for provider-native transcripts, or authoritative store:
//!
//! - Provider-native artifacts remain the source of truth (#3789).
//! - Presentation models such as Web `AIConversation` consume this projection
//!   rather than defining backend domain semantics (#1363).
//! - Live Session incarnation → runtime → native conversation binding belongs
//!   to #5707; [`ObservedBinding`] is strictly an observed read-model boundary
//!   and defaults to [`ObservedBinding::Unbound`] for independent history reads.
//! - Existing v1/v2 wire DTOs in [`crate::model`] remain untouched for
//!   backward compatibility until consumers explicitly migrate.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{Activity, Completeness, ConversationRef, RuntimeRef, SessionRef};

/// Default maximum bytes for a single text block payload (32 KiB).
pub const MAX_TEXT_BLOCK_BYTES: usize = 32 * 1024;

/// Default maximum bytes for a single tool call input payload (16 KiB).
pub const MAX_TOOL_INPUT_BYTES: usize = 16 * 1024;

/// Default maximum bytes for a single tool result output payload (16 KiB).
pub const MAX_TOOL_OUTPUT_BYTES: usize = 16 * 1024;

/// Default maximum bytes for an attachment metadata summary (4 KiB).
pub const MAX_ATTACHMENT_SUMMARY_BYTES: usize = 4 * 1024;

/// Default maximum bytes for an authorized reasoning summary (4 KiB).
pub const MAX_REASONING_SUMMARY_BYTES: usize = 4 * 1024;

/// Default maximum bytes for a single-line safe summary (512 B).
pub const MAX_SAFE_SUMMARY_BYTES: usize = 512;

/// Default maximum bytes for an opaque safe attachment reference (512 B).
pub const MAX_SAFE_REF_BYTES: usize = 512;

/// Maximum characters emitted in `last_message_preview`.
pub const MAX_PREVIEW_CHARS: usize = 160;

/// Default maximum retained records in one canonical message snapshot.
pub const DEFAULT_MAX_SNAPSHOT_ITEMS: usize = 10_000;

/// Default maximum scanned source bytes in one canonical message snapshot (16 MiB).
pub const DEFAULT_MAX_SNAPSHOT_BYTES: usize = 16 * 1024 * 1024;

/// Bounded retention and scan limits for canonical provider history readers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadLimits {
    pub max_snapshot_items: usize,
    pub max_snapshot_bytes: usize,
}

impl Default for ReadLimits {
    fn default() -> Self {
        Self {
            max_snapshot_items: DEFAULT_MAX_SNAPSHOT_ITEMS,
            max_snapshot_bytes: DEFAULT_MAX_SNAPSHOT_BYTES,
        }
    }
}

/// Identifies a specific Session incarnation for optional `#5707` binding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct SessionIncarnationRef {
    pub session: SessionRef,
    pub session_instance_id: String,
}

/// Optional verified live binding observed on a conversation summary.
///
/// This is strictly an **observed** read-model fact, never runtime control
/// authority, and must never be inferred from storage scope, path, or title.
/// Independent history reads emit [`ObservedBinding::Unbound`] until `#5707`
/// supplies a verified runtime binding.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum ObservedBinding {
    #[default]
    Unbound,
    Verified {
        session: SessionIncarnationRef,
        runtime: Box<RuntimeRef>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        runtime_generation: Option<String>,
    },
    Stale,
    Ambiguous,
    Unsupported,
}

/// Opaque description of the native artifact that produced a conversation read.
/// Never carries raw host filesystem paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct ConversationSource {
    pub provider_id: String,
    pub source_kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_id: Option<String>,
    pub source_generation: String,
}

/// Explicit projection policies applied while constructing a read snapshot.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, schemars::JsonSchema,
)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum ProjectionFilter {
    HiddenReasoningFiltered,
    DeveloperInstructionsFiltered,
    MetadataRecordsAbsorbed,
    SidechainFiltered,
    PayloadBounded,
    SecretsRedacted,
    HistoryWindowCapped,
    LegacyAdapterUpcast,
}

/// Independent declaration of source completeness vs projection filtering and
/// read errors. Distinguishes understood-and-filtered records from unknown,
/// malformed, and unreadable records.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct Coverage {
    pub source_completeness: Completeness,
    pub raw_records: u64,
    pub projected_records: u64,
    pub filtered_records: u64,
    pub unknown_records: u64,
    pub malformed_records: u64,
    pub unreadable_records: u64,
    pub partial_tail: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub applied_filters: Vec<ProjectionFilter>,
}

impl Coverage {
    pub fn pending() -> Self {
        Self {
            source_completeness: Completeness::Pending,
            raw_records: 0,
            projected_records: 0,
            filtered_records: 0,
            unknown_records: 0,
            malformed_records: 0,
            unreadable_records: 0,
            partial_tail: false,
            applied_filters: Vec::new(),
        }
    }

    pub fn unknown_empty() -> Self {
        Self {
            source_completeness: Completeness::Unknown,
            raw_records: 0,
            projected_records: 0,
            filtered_records: 0,
            unknown_records: 0,
            malformed_records: 0,
            unreadable_records: 0,
            partial_tail: false,
            applied_filters: Vec::new(),
        }
    }

    /// Record an applied projection filter without duplicates, preserving order.
    pub fn add_filter(&mut self, filter: ProjectionFilter) {
        if !self.applied_filters.contains(&filter) {
            self.applied_filters.push(filter);
        }
    }
}

/// Canonical summary of a Coding Agent conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct ConversationSummary {
    pub conversation_ref: ConversationRef,
    pub source: ConversationSource,
    pub title: Option<String>,
    pub cwd: Option<String>,
    pub created_at: Option<DateTime<Utc>>,
    pub last_activity_at: Option<DateTime<Utc>>,
    pub last_message_preview: Option<String>,
    pub activity: Activity,
    pub coverage: Coverage,
    pub binding: ObservedBinding,
}

/// How a [`MessageRecord::message_id`] was derived.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum IdentityProvenance {
    /// Derived from a stable provider-native unique identifier or step index.
    NativeUid,
    /// Deterministically synthesized from `(source_generation, byte_offset)`.
    /// Resets automatically if the underlying source is replaced.
    SyntheticOffset,
}

/// Provenance for an optional [`TurnRef`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum TurnRefProvenance {
    Native,
    Derived,
}

/// Optional turn association with explicit provenance. Never fabricated when
/// the native source does not carry reliable turn linkage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct TurnRef {
    pub turn_id: String,
    pub provenance: TurnRefProvenance,
}

/// Semantic message role (distinct from [`MessageActor`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum MessageRole {
    User,
    Assistant,
    System,
    Tool,
    Unknown,
}

/// Who actually authored the message (distinct from [`MessageRole`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum MessageActor {
    Human,
    Agent,
    System,
    Subagent,
    Unknown,
}

/// Flat ordered canonical message record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct MessageRecord {
    pub message_id: String,
    pub identity_provenance: IdentityProvenance,
    pub revision: u64,
    pub source_order: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_offset: Option<u64>,
    pub created_at: Option<DateTime<Utc>>,
    pub role: MessageRole,
    pub actor: MessageActor,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent_ref: Option<String>,
    pub is_sidechain: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_ref: Option<TurnRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_item_ref: Option<String>,
    pub blocks: Vec<MessageBlock>,
}

/// Format hint for [`MessageBlock::Text`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum TextFormat {
    Plain,
    Markdown,
    Unknown,
}

/// Encoding format of a [`BoundedPayload`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum PayloadFormat {
    Text,
    Json,
    Unknown,
}

/// Availability status of a projected payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum PayloadAvailability {
    Complete,
    Truncated,
    Filtered,
    Unavailable,
}

/// Explicit length, truncation, redaction, and availability metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct PayloadMetadata {
    pub format: PayloadFormat,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_bytes: Option<u64>,
    pub returned_bytes: u64,
    pub truncated: bool,
    pub redacted: bool,
    pub availability: PayloadAvailability,
}

/// Text/JSON payload paired with explicit bounding and redaction metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct BoundedPayload {
    pub content: String,
    pub metadata: PayloadMetadata,
}

/// Explicit tool execution outcome. Never inferred from absence or presence
/// of a paired result alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum ToolOutcome {
    Success,
    Error,
    Unknown,
}

/// Cross-page tool call/result correlation state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum ToolCorrelation {
    Paired,
    Unpaired,
    Unknown,
}

/// Coarse attachment classification with safe metadata only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum AttachmentKind {
    File,
    Image,
    Context,
    Unknown,
}

/// Coarse family for non-message runtime/status records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum RuntimeStatusCategory {
    System,
    Runtime,
    Lifecycle,
    Checkpoint,
    Unknown,
}

/// Tagged canonical content block inside a [`MessageRecord`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MessageBlock {
    Text {
        block_id: String,
        text: String,
        format: TextFormat,
        payload: PayloadMetadata,
    },
    ToolCall {
        block_id: String,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        call_ref: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        summary: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        input: Option<BoundedPayload>,
        correlation: ToolCorrelation,
        outcome: ToolOutcome,
    },
    ToolResult {
        block_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        call_ref: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output: Option<BoundedPayload>,
        outcome: ToolOutcome,
        correlation: ToolCorrelation,
    },
    Attachment {
        block_id: String,
        attachment_kind: AttachmentKind,
        native_kind: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        media_type: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        safe_ref: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        byte_size: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        summary: Option<BoundedPayload>,
    },
    ReasoningSummary {
        block_id: String,
        summary: BoundedPayload,
        authorization_source: String,
    },
    RuntimeStatus {
        block_id: String,
        category: RuntimeStatusCategory,
        native_name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        summary: Option<String>,
    },
    Unknown {
        block_id: String,
        native_kind: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        safe_summary: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source_ref: Option<String>,
    },
}

impl MessageBlock {
    pub fn block_id(&self) -> &str {
        match self {
            Self::Text { block_id, .. }
            | Self::ToolCall { block_id, .. }
            | Self::ToolResult { block_id, .. }
            | Self::Attachment { block_id, .. }
            | Self::ReasoningSummary { block_id, .. }
            | Self::RuntimeStatus { block_id, .. }
            | Self::Unknown { block_id, .. } => block_id,
        }
    }

    pub fn has_redaction(&self) -> bool {
        match self {
            Self::Text { payload, .. } => payload.redacted,
            Self::ToolCall { input, .. } => input.as_ref().is_some_and(|p| p.metadata.redacted),
            Self::ToolResult { output, .. } => output.as_ref().is_some_and(|p| p.metadata.redacted),
            Self::Attachment { summary, .. } => {
                summary.as_ref().is_some_and(|p| p.metadata.redacted)
            }
            Self::ReasoningSummary { summary, .. } => summary.metadata.redacted,
            Self::RuntimeStatus { .. } | Self::Unknown { .. } => false,
        }
    }

    pub fn has_truncation(&self) -> bool {
        match self {
            Self::Text { payload, .. } => payload.truncated,
            Self::ToolCall { input, .. } => input.as_ref().is_some_and(|p| p.metadata.truncated),
            Self::ToolResult { output, .. } => {
                output.as_ref().is_some_and(|p| p.metadata.truncated)
            }
            Self::Attachment { summary, .. } => {
                summary.as_ref().is_some_and(|p| p.metadata.truncated)
            }
            Self::ReasoningSummary { summary, .. } => summary.metadata.truncated,
            Self::RuntimeStatus { .. } | Self::Unknown { .. } => false,
        }
    }
}

/// Stable scoped message ID derived from a provider-native unique ID.
pub fn scoped_message_id_native(conversation_id: &str, native_uid: &str) -> String {
    format!("{conversation_id}:uid:{native_uid}")
}

/// Stable scoped message ID derived from a provider-native monotonic step index.
pub fn scoped_message_id_step(conversation_id: &str, step_index: u64) -> String {
    format!("{conversation_id}:step:{step_index}")
}

/// Deterministic synthetic message ID bound to `(source_generation, byte_offset)`.
/// Resets automatically whenever `source_generation` changes.
pub fn scoped_message_id_synthetic(
    conversation_id: &str,
    source_generation: &str,
    offset: u64,
) -> String {
    format!("{conversation_id}:{source_generation}:off:{offset}")
}

/// Deterministic scoped block ID within a parent [`MessageRecord`].
pub fn scoped_block_id(message_id: &str, index: usize) -> String {
    format!("{message_id}#b{index}")
}

/// Compute a stable source generation token from the first complete line
/// (capped at 4 KiB). Unchanged by normal tail appends; changes on source
/// replacement or header rewrite.
pub fn stable_source_generation(first_complete_line: &[u8]) -> String {
    let cap = match first_complete_line.iter().position(|&b| b == b'\n') {
        Some(nl) => (nl + 1).min(4096),
        None => first_complete_line.len().min(4096),
    };
    let anchor = first_complete_line.get(..cap).unwrap_or_default();
    let digest = Sha256::digest(anchor);
    hex_encode_prefix(&digest, 32)
}

/// Encode the first `hex_chars` lowercase hex characters of `bytes`.
pub(crate) fn hex_encode_prefix(bytes: &[u8], hex_chars: usize) -> String {
    let byte_count = (hex_chars / 2).min(bytes.len());
    let mut out = String::with_capacity(byte_count * 2);
    for b in bytes.iter().take(byte_count) {
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Cut `s` to at most `max_bytes` bytes on a UTF-8 character boundary.
pub fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> (&str, bool) {
    if s.len() <= max_bytes {
        return (s, false);
    }
    let mut cut = max_bytes;
    while cut > 0 && !s.is_char_boundary(cut) {
        cut -= 1;
    }
    (&s[..cut], true)
}

/// Deterministically redact common credentials and secret tokens from text.
/// Returns `(sanitized_text, did_redact)`.
pub fn redact_secrets(input: &str) -> (String, bool) {
    let mut text = input.to_string();
    let mut changed = false;

    // PEM private key blocks.
    while let Some(start) = text.find("-----BEGIN ") {
        let Some(header_end_rel) = text[start..].find("-----") else {
            break;
        };
        let after_begin = start + header_end_rel + 5;
        let is_private_key = text[start..after_begin].contains("PRIVATE KEY");
        if !is_private_key {
            break;
        }
        let end_pos = if let Some(end_marker) = text[after_begin..].find("-----END ") {
            let marker_start = after_begin + end_marker;
            if let Some(tail_end) = text[marker_start + 9..].find("-----") {
                marker_start + 9 + tail_end + 5
            } else {
                text.len()
            }
        } else {
            text.len()
        };
        text.replace_range(start..end_pos, "[REDACTED_PRIVATE_KEY]");
        changed = true;
    }

    // Bearer <token> (case-insensitive prefix).
    let (next, c) = redact_scheme_token(&text, "bearer ", "[REDACTED_BEARER]");
    if c {
        text = next;
        changed = true;
    }

    // Well-known secret prefixes.
    for prefix in [
        "sk-ant-",
        "sk-proj-",
        "sk-",
        "ghp_",
        "gho_",
        "github_pat_",
        "xoxb-",
        "xoxp-",
        "AIza",
    ] {
        let (next, c) = redact_prefixed_token(&text, prefix, 12);
        if c {
            text = next;
            changed = true;
        }
    }

    // AWS access key IDs (AKIA + 16 alphanumeric uppercase chars).
    let (next, c) = redact_aws_access_key(&text);
    if c {
        text = next;
        changed = true;
    }

    // Key-value secret assignments (`api_key=...`, `token=...`, etc.).
    let (next, c) = redact_kv_secrets(&text);
    if c {
        text = next;
        changed = true;
    }

    (text, changed)
}

fn is_token_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/' | b'+' | b'=')
}

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn byte_at(bytes: &[u8], idx: usize) -> Option<u8> {
    bytes.get(idx).copied()
}

fn redact_scheme_token(input: &str, scheme_lower: &str, replacement: &str) -> (String, bool) {
    let lower = input.to_ascii_lowercase();
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    let mut changed = false;

    while cursor < input.len() {
        let Some(rel) = lower.get(cursor..).and_then(|s| s.find(scheme_lower)) else {
            out.push_str(input.get(cursor..).unwrap_or_default());
            break;
        };
        let match_start = cursor + rel;
        let boundary_ok = match_start == 0
            || !byte_at(input.as_bytes(), match_start - 1).is_some_and(is_ident_char);
        let token_start = match_start + scheme_lower.len();
        if boundary_ok && token_start < input.len() {
            let bytes = input.as_bytes();
            let mut token_end = token_start;
            while byte_at(bytes, token_end).is_some_and(is_token_char) {
                token_end += 1;
            }
            if token_end > token_start
                && !input
                    .get(token_start..token_end)
                    .is_some_and(|s| s.starts_with("[REDACTED"))
            {
                out.push_str(input.get(cursor..token_start).unwrap_or_default());
                out.push_str(replacement);
                cursor = token_end;
                changed = true;
                continue;
            }
        }
        let step = input
            .get(match_start..)
            .and_then(|s| s.chars().next())
            .map_or(1, char::len_utf8);
        out.push_str(input.get(cursor..match_start + step).unwrap_or_default());
        cursor = match_start + step;
    }
    (out, changed)
}

fn redact_prefixed_token(input: &str, prefix: &str, min_tail_len: usize) -> (String, bool) {
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    let mut changed = false;
    let bytes = input.as_bytes();

    while cursor < input.len() {
        let Some(rel) = input.get(cursor..).and_then(|s| s.find(prefix)) else {
            out.push_str(input.get(cursor..).unwrap_or_default());
            break;
        };
        let start = cursor + rel;
        let boundary_ok = start == 0 || !byte_at(bytes, start - 1).is_some_and(is_ident_char);
        let tail_start = start + prefix.len();
        let mut end = tail_start;
        while byte_at(bytes, end).is_some_and(is_token_char) {
            end += 1;
        }
        let tail_len = end.saturating_sub(tail_start);
        if boundary_ok && tail_len >= min_tail_len {
            out.push_str(input.get(cursor..start).unwrap_or_default());
            out.push_str("[REDACTED]");
            cursor = end;
            changed = true;
        } else {
            let step = input
                .get(start..)
                .and_then(|s| s.chars().next())
                .map_or(1, char::len_utf8);
            out.push_str(input.get(cursor..start + step).unwrap_or_default());
            cursor = start + step;
        }
    }
    (out, changed)
}

fn redact_aws_access_key(input: &str) -> (String, bool) {
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    let mut changed = false;
    let bytes = input.as_bytes();

    while cursor < input.len() {
        let Some(rel) = input.get(cursor..).and_then(|s| s.find("AKIA")) else {
            out.push_str(input.get(cursor..).unwrap_or_default());
            break;
        };
        let start = cursor + rel;
        let boundary_ok = start == 0 || !byte_at(bytes, start - 1).is_some_and(is_ident_char);
        let end = start + 20;
        let valid_key = boundary_ok
            && bytes.get(start + 4..end).is_some_and(|seg| {
                seg.iter()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
            })
            && !byte_at(bytes, end).is_some_and(is_ident_char);
        if valid_key {
            out.push_str(input.get(cursor..start).unwrap_or_default());
            out.push_str("[REDACTED]");
            cursor = end;
            changed = true;
        } else {
            out.push_str(input.get(cursor..start + 4).unwrap_or_default());
            cursor = start + 4;
        }
    }
    (out, changed)
}

fn redact_kv_secrets(input: &str) -> (String, bool) {
    const KEYS: [&str; 6] = [
        "api_key",
        "apikey",
        "access_token",
        "client_secret",
        "password",
        "secret",
    ];
    let lower = input.to_ascii_lowercase();
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    let mut changed = false;

    while cursor < input.len() {
        let next_hit = KEYS
            .iter()
            .filter_map(|k| {
                lower
                    .get(cursor..)
                    .and_then(|s| s.find(k))
                    .map(|pos| (cursor + pos, *k))
            })
            .min_by_key(|(pos, _)| *pos);
        let Some((pos, key)) = next_hit else {
            out.push_str(input.get(cursor..).unwrap_or_default());
            break;
        };
        let boundary_ok = pos == 0 || !byte_at(bytes, pos - 1).is_some_and(is_ident_char);
        let mut sep = pos + key.len();
        if boundary_ok {
            // Optional closing quote around JSON key name.
            if matches!(byte_at(bytes, sep), Some(b'"' | b'\'')) {
                sep += 1;
            }
            while byte_at(bytes, sep).is_some_and(|b| b.is_ascii_whitespace()) {
                sep += 1;
            }
            if matches!(byte_at(bytes, sep), Some(b'=' | b':')) {
                sep += 1;
                while byte_at(bytes, sep).is_some_and(|b| b.is_ascii_whitespace()) {
                    sep += 1;
                }
                let quote = match byte_at(bytes, sep) {
                    Some(q @ (b'"' | b'\'')) => {
                        sep += 1;
                        Some(q)
                    }
                    _ => None,
                };
                let val_start = sep;
                let mut val_end = val_start;
                if let Some(q) = quote {
                    while byte_at(bytes, val_end).is_some_and(|b| b != q) {
                        val_end += 1;
                    }
                } else {
                    while byte_at(bytes, val_end).is_some_and(|b| {
                        !b.is_ascii_whitespace() && !matches!(b, b',' | b';' | b'&' | b'"' | b'\'')
                    }) {
                        val_end += 1;
                    }
                }
                if let Some(val) = input.get(val_start..val_end) {
                    if val.len() >= 4 && !val.starts_with("[REDACTED") {
                        out.push_str(input.get(cursor..val_start).unwrap_or_default());
                        out.push_str("[REDACTED]");
                        cursor = val_end;
                        changed = true;
                        continue;
                    }
                }
            }
        }
        let step = input
            .get(pos..)
            .and_then(|s| s.chars().next())
            .map_or(1, char::len_utf8);
        out.push_str(input.get(cursor..pos + step).unwrap_or_default());
        cursor = pos + step;
    }
    (out, changed)
}

/// Build a bounded, secret-redacted payload with explicit metadata.
pub fn build_bounded_payload(
    raw: &str,
    format: PayloadFormat,
    max_bytes: usize,
    source_truncated: bool,
) -> BoundedPayload {
    let original_bytes = u64::try_from(raw.len()).unwrap_or(u64::MAX);
    let (sanitized, redacted) = redact_secrets(raw);
    let (sliced, cut) = truncate_utf8_bytes(&sanitized, max_bytes);
    let truncated = source_truncated || cut;
    let content = sliced.to_string();
    let returned_bytes = u64::try_from(content.len()).unwrap_or(u64::MAX);
    let availability = if truncated {
        PayloadAvailability::Truncated
    } else {
        PayloadAvailability::Complete
    };
    BoundedPayload {
        content,
        metadata: PayloadMetadata {
            format,
            original_bytes: Some(original_bytes),
            returned_bytes,
            truncated,
            redacted,
            availability,
        },
    }
}

/// Build a bounded, redacted text block preserving format and metadata.
pub fn build_text_block(
    block_id: String,
    raw: &str,
    format: TextFormat,
    max_bytes: usize,
    source_truncated: bool,
) -> MessageBlock {
    let bounded = build_bounded_payload(raw, PayloadFormat::Text, max_bytes, source_truncated);
    MessageBlock::Text {
        block_id,
        text: bounded.content,
        format,
        payload: bounded.metadata,
    }
}

/// Build a single-line, secret-redacted, byte-bounded safe summary.
pub fn build_safe_summary(raw: &str) -> (String, bool) {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let (sanitized, redacted) = redact_secrets(&collapsed);
    let (sliced, _cut) = truncate_utf8_bytes(&sanitized, MAX_SAFE_SUMMARY_BYTES);
    (sliced.to_string(), redacted)
}

/// Sanitize an attachment reference string. Rejects inline `data:` URIs and
/// strips secret tokens so raw credentials or base64 blobs never leak.
pub fn sanitize_safe_ref(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed
        .get(..5)
        .is_some_and(|p| p.eq_ignore_ascii_case("data:"))
    {
        return None;
    }
    let (sanitized, _redacted) = redact_secrets(trimmed);
    let (sliced, _cut) = truncate_utf8_bytes(&sanitized, MAX_SAFE_REF_BYTES);
    (!sliced.is_empty()).then(|| sliced.to_string())
}

/// Extract a bounded text preview from a [`MessageRecord`] for summary views.
pub fn preview_of_record(record: &MessageRecord) -> Option<String> {
    for block in &record.blocks {
        if let MessageBlock::Text { text, .. } = block {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                let preview: String = trimmed.chars().take(MAX_PREVIEW_CHARS).collect();
                return Some(preview);
            }
        }
    }
    None
}

/// Correlate `ToolCall` and `ToolResult` blocks across an ordered timeline
/// (enabling reliable cross-page pairing by source-scoped `call_ref`).
///
/// **Invariant:** this function **never** infers [`ToolOutcome::Success`] or
/// [`ToolOutcome::Error`] from the presence or absence of a counterpart.
pub fn correlate_tool_blocks(records: &mut [MessageRecord]) {
    let mut call_names: BTreeMap<String, String> = BTreeMap::new();
    let mut result_refs: BTreeSet<String> = BTreeSet::new();

    for record in records.iter() {
        for block in &record.blocks {
            match block {
                MessageBlock::ToolCall { name, call_ref, .. } => {
                    if let Some(id) = call_ref.as_deref().filter(|s| !s.is_empty()) {
                        call_names
                            .entry(id.to_string())
                            .or_insert_with(|| name.clone());
                    }
                }
                MessageBlock::ToolResult { call_ref, .. } => {
                    if let Some(id) = call_ref.as_deref().filter(|s| !s.is_empty()) {
                        result_refs.insert(id.to_string());
                    }
                }
                _ => {}
            }
        }
    }

    for record in records.iter_mut() {
        for block in &mut record.blocks {
            match block {
                MessageBlock::ToolCall {
                    call_ref,
                    correlation,
                    ..
                } => {
                    *correlation = match call_ref.as_deref().filter(|s| !s.is_empty()) {
                        Some(id) if result_refs.contains(id) => ToolCorrelation::Paired,
                        Some(_) => ToolCorrelation::Unpaired,
                        None => ToolCorrelation::Unknown,
                    };
                }
                MessageBlock::ToolResult {
                    call_ref,
                    tool_name,
                    correlation,
                    ..
                } => match call_ref.as_deref().filter(|s| !s.is_empty()) {
                    Some(id) => {
                        if let Some(name) = call_names.get(id) {
                            *correlation = ToolCorrelation::Paired;
                            if tool_name.is_none() {
                                *tool_name = Some(name.clone());
                            }
                        } else {
                            *correlation = ToolCorrelation::Unpaired;
                        }
                    }
                    None => {
                        *correlation = ToolCorrelation::Unknown;
                    }
                },
                _ => {}
            }
        }
    }
}

/// Build an explicit empty pending canonical summary for a live conversation
/// whose native artifact has not materialized yet.
pub fn pending_conversation_summary(
    conversation_ref: ConversationRef,
    provider_id: &str,
    source_generation: String,
    cwd: Option<String>,
) -> ConversationSummary {
    ConversationSummary {
        conversation_ref,
        source: ConversationSource {
            provider_id: provider_id.to_string(),
            source_kind: "live_pending".to_string(),
            resource_id: None,
            source_generation,
        },
        title: None,
        cwd: cwd.filter(|value| value.len() <= 4096),
        created_at: None,
        last_activity_at: None,
        last_message_preview: None,
        activity: Activity::Unknown,
        coverage: Coverage::pending(),
        binding: ObservedBinding::Unbound,
    }
}

/// Project a canonical [`ConversationSummary`] down to the legacy v1/v2 shape.
pub fn legacy_summary_from_canonical(summary: &ConversationSummary) -> crate::ConversationSummary {
    crate::ConversationSummary {
        conversation_ref: summary.conversation_ref.clone(),
        title: summary.title.clone(),
        cwd: summary.cwd.clone(),
        created_at: summary.created_at,
        last_activity_at: summary.last_activity_at,
        last_message_preview: summary.last_message_preview.clone(),
        activity: summary.activity,
    }
}

/// Project a canonical [`MessageRecord`] down to the legacy v1/v2 shape.
pub fn legacy_record_from_canonical(record: &MessageRecord) -> crate::MessageRecord {
    let kind = match record.role {
        MessageRole::User => crate::MessageKind::User,
        MessageRole::Assistant => crate::MessageKind::Assistant,
        MessageRole::System => crate::MessageKind::System,
        MessageRole::Tool => crate::MessageKind::Tool,
        MessageRole::Unknown => crate::MessageKind::Unknown,
    };
    let blocks = record
        .blocks
        .iter()
        .map(|block| match block {
            MessageBlock::Text { text, .. } => crate::MessageBlock::Text { text: text.clone() },
            MessageBlock::ToolCall { name, call_ref, .. } => crate::MessageBlock::ToolCall {
                name: name.clone(),
                native_reference: call_ref.clone(),
            },
            MessageBlock::ToolResult {
                output, call_ref, ..
            } => crate::MessageBlock::ToolResult {
                text: output.as_ref().map(|p| p.content.clone()),
                native_reference: call_ref.clone(),
            },
            MessageBlock::Attachment { native_kind, .. } => crate::MessageBlock::Unknown {
                native_kind: format!("attachment:{native_kind}"),
            },
            MessageBlock::ReasoningSummary { .. } => crate::MessageBlock::Unknown {
                native_kind: "reasoning_summary".to_string(),
            },
            MessageBlock::RuntimeStatus { native_name, .. } => crate::MessageBlock::Unknown {
                native_kind: format!("runtime_status:{native_name}"),
            },
            MessageBlock::Unknown { native_kind, .. } => crate::MessageBlock::Unknown {
                native_kind: native_kind.clone(),
            },
        })
        .collect();
    crate::MessageRecord {
        message_id: record.message_id.clone(),
        kind,
        created_at: record.created_at,
        blocks,
        native_turn_ref: record.turn_ref.as_ref().map(|t| t.turn_id.clone()),
        native_item_ref: record.native_item_ref.clone(),
    }
}

/// Upcast a legacy v1/v2 [`crate::ConversationSummary`] into the canonical model.
pub fn canonical_summary_from_legacy(
    summary: &crate::ConversationSummary,
    source_generation: &str,
    completeness: Completeness,
) -> ConversationSummary {
    let mut coverage = Coverage {
        source_completeness: completeness,
        raw_records: 0,
        projected_records: 0,
        filtered_records: 0,
        unknown_records: 0,
        malformed_records: 0,
        unreadable_records: 0,
        partial_tail: false,
        applied_filters: Vec::new(),
    };
    coverage.add_filter(ProjectionFilter::LegacyAdapterUpcast);
    ConversationSummary {
        conversation_ref: summary.conversation_ref.clone(),
        source: ConversationSource {
            provider_id: summary.conversation_ref.scope.provider_id.clone(),
            source_kind: "legacy_adapter".to_string(),
            resource_id: None,
            source_generation: source_generation.to_string(),
        },
        title: summary.title.clone(),
        cwd: summary.cwd.clone(),
        created_at: summary.created_at,
        last_activity_at: summary.last_activity_at,
        last_message_preview: summary.last_message_preview.clone(),
        activity: summary.activity,
        coverage,
        binding: ObservedBinding::Unbound,
    }
}

/// Upcast a legacy v1/v2 [`crate::MessageRecord`] into the canonical model.
pub fn canonical_record_from_legacy(
    record: &crate::MessageRecord,
    source_order: u64,
) -> MessageRecord {
    let (role, actor) = match record.kind {
        crate::MessageKind::User => (MessageRole::User, MessageActor::Human),
        crate::MessageKind::Assistant => (MessageRole::Assistant, MessageActor::Agent),
        crate::MessageKind::System => (MessageRole::System, MessageActor::System),
        crate::MessageKind::Tool => (MessageRole::Tool, MessageActor::Agent),
        crate::MessageKind::Unknown => (MessageRole::Unknown, MessageActor::Unknown),
    };
    let identity_provenance = if record.native_item_ref.is_some() {
        IdentityProvenance::NativeUid
    } else {
        IdentityProvenance::SyntheticOffset
    };
    let turn_ref = record.native_turn_ref.as_ref().map(|id| TurnRef {
        turn_id: id.clone(),
        provenance: TurnRefProvenance::Native,
    });
    let blocks = record
        .blocks
        .iter()
        .enumerate()
        .map(|(idx, block)| {
            let block_id = scoped_block_id(&record.message_id, idx);
            match block {
                crate::MessageBlock::Text { text } => build_text_block(
                    block_id,
                    text,
                    TextFormat::Markdown,
                    MAX_TEXT_BLOCK_BYTES,
                    false,
                ),
                crate::MessageBlock::ToolCall {
                    name,
                    native_reference,
                } => MessageBlock::ToolCall {
                    block_id,
                    name: name.clone(),
                    call_ref: native_reference.clone(),
                    summary: None,
                    input: None,
                    correlation: ToolCorrelation::Unknown,
                    outcome: ToolOutcome::Unknown,
                },
                crate::MessageBlock::ToolResult {
                    text,
                    native_reference,
                } => MessageBlock::ToolResult {
                    block_id,
                    call_ref: native_reference.clone(),
                    tool_name: None,
                    output: text.as_deref().map(|raw| {
                        build_bounded_payload(
                            raw,
                            PayloadFormat::Text,
                            MAX_TOOL_OUTPUT_BYTES,
                            false,
                        )
                    }),
                    outcome: ToolOutcome::Unknown,
                    correlation: ToolCorrelation::Unknown,
                },
                crate::MessageBlock::Unknown { native_kind } => MessageBlock::Unknown {
                    block_id,
                    native_kind: native_kind.clone(),
                    safe_summary: None,
                    source_ref: record.native_item_ref.clone(),
                },
            }
        })
        .collect();
    MessageRecord {
        message_id: record.message_id.clone(),
        identity_provenance,
        revision: 1,
        source_order,
        source_offset: None,
        created_at: record.created_at,
        role,
        actor,
        parent_ref: None,
        subagent_ref: None,
        is_sidechain: false,
        turn_ref,
        native_item_ref: record.native_item_ref.clone(),
        blocks,
    }
}
