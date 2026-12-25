//! Snapshot pagination, append-vs-rewrite invalidation, long-history retention
//! boundaries, and incremental delta reconciliation for the canonical Coding
//! Agent conversation read model (#5709).

use std::collections::BTreeMap;

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::read_model::{
    canonical_record_from_legacy, canonical_summary_from_legacy, correlate_tool_blocks,
    hex_encode_prefix, pending_conversation_summary, truncate_utf8_bytes, BoundedPayload,
    ConversationSummary, Coverage, MessageBlock, MessageRecord, PayloadAvailability,
    ProjectionFilter,
};
use crate::{
    Completeness, ConversationRef, HistoryScope, HistorySnapshot, MessageSnapshot, Refusal,
};

/// Default page limit for canonical conversation inventory queries.
pub const DEFAULT_HISTORY_PAGE_LIMIT: u16 = 20;

/// Default page limit for canonical message queries.
pub const DEFAULT_MESSAGE_PAGE_LIMIT: u16 = 50;

/// Maximum items allowed in one page (matches existing v1/v2 contract).
pub const MAX_PAGE_ITEMS: u16 = 200;

/// Maximum serialized payload bytes in one page (256 KiB).
pub const MAX_PAGE_BYTES: usize = 256 * 1024;

/// Maximum encoded cursor length in bytes.
pub const MAX_CURSOR_BYTES: usize = 256;

/// Stable watermark describing the exact retained window of a message snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct SnapshotWatermark {
    pub retained_count: u64,
    pub retained_start_order: u64,
    pub retained_end_order: u64,
    pub source_bytes: u64,
    pub snapshot_digest: String,
}

/// Explicit retention boundary metadata so long-history caps never appear as
/// a silent end-of-history.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct RetentionBoundary {
    pub older_history_truncated: bool,
    pub newer_history_truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub omitted_older_records: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_reason: Option<String>,
}

/// Why a previously issued cursor or delta base requires a snapshot reset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum SnapshotResetReason {
    SourceReplaced,
    SourceCompactedOrRewritten,
    CursorOutsideRetainedWindow,
    CursorMalformedOrForeign,
}

/// Pagination traversal direction across the ordered message timeline.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum PageDirection {
    /// Oldest-to-newest continuation after cursor (from start when `cursor` is `None`).
    #[default]
    Forward,
    /// Older-page prepend before anchor cursor (newest tail page when `cursor` is `None`).
    Backward,
}

/// Canonical inventory snapshot returned by a provider adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanonicalHistorySnapshot {
    pub generation: String,
    pub completeness: Completeness,
    pub items: Vec<ConversationSummary>,
    pub boundary: RetentionBoundary,
}

/// Canonical message snapshot returned by a provider adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanonicalMessageSnapshot {
    pub source_generation: String,
    pub conversation: ConversationSummary,
    pub items: Vec<MessageRecord>,
    pub coverage: Coverage,
    pub watermark: SnapshotWatermark,
    pub boundary: RetentionBoundary,
}

/// Query parameters for canonical conversation inventory pagination.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct CanonicalHistoryQuery {
    pub scope: HistoryScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u16>,
}

/// One page of canonical conversation summaries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct CanonicalHistoryPage {
    pub items: Vec<ConversationSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    pub completeness: Completeness,
    pub boundary: RetentionBoundary,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset_reason: Option<SnapshotResetReason>,
}

/// Query parameters for canonical message timeline pagination.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct CanonicalMessageQuery {
    pub conversation_ref: ConversationRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u16>,
    #[serde(default)]
    pub direction: PageDirection,
}

/// One bounded, ordered page of canonical messages with bidirectional cursors.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct CanonicalMessagePage {
    pub conversation: ConversationSummary,
    pub items: Vec<MessageRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prev_cursor: Option<String>,
    pub coverage: Coverage,
    pub watermark: SnapshotWatermark,
    pub boundary: RetentionBoundary,
    pub append_detected: bool,
}

/// Outcome of reading a canonical message page: either a ready page or an
/// explicit invalidation instructing the caller to reset from a fresh snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum CanonicalPageOutcome {
    Ready {
        page: Box<CanonicalMessagePage>,
    },
    ResetRequired {
        reason: SnapshotResetReason,
        current_source_generation: String,
        current_watermark: SnapshotWatermark,
        boundary: RetentionBoundary,
    },
}

/// One incremental timeline mutation keyed by stable `message_id` and `revision`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum DeltaOp {
    Append { record: MessageRecord },
    Upsert { record: MessageRecord },
    Retract { message_id: String, revision: u64 },
}

/// Incremental difference between two canonical snapshots of the same conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct MessageDelta {
    pub conversation_ref: ConversationRef,
    pub base_source_generation: String,
    pub new_source_generation: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset_required: Option<SnapshotResetReason>,
    pub ops: Vec<DeltaOp>,
    pub watermark: SnapshotWatermark,
    pub boundary: RetentionBoundary,
}

/// Compact opaque cursor payload encoded with base64url (no padding).
/// Binary layout keeps encoded length strictly well under `MAX_CURSOR_BYTES`:
/// 1 (ver) + 1 (dir) + 16 (scope) + 16 (gen) + 8 (anchor_order) + 16 (anchor_id)
/// + 16 (prefix_digest) + 8 (issued_end_order) = 82 bytes raw -> ~110 chars b64.
const CURSOR_VERSION: u8 = 1;
const CURSOR_RAW_LEN: usize = 1 + 1 + 16 + 16 + 8 + 16 + 16 + 8;

struct MessageCursor {
    direction: PageDirection,
    scope_hash: [u8; 16],
    gen_hash: [u8; 16],
    anchor_order: u64,
    anchor_id_hash: [u8; 16],
    prefix_digest: [u8; 16],
    issued_end_order: u64,
}

impl MessageCursor {
    fn encode(&self) -> Result<String, Refusal> {
        let mut buf = Vec::with_capacity(CURSOR_RAW_LEN);
        buf.push(CURSOR_VERSION);
        buf.push(match self.direction {
            PageDirection::Forward => 0,
            PageDirection::Backward => 1,
        });
        buf.extend_from_slice(&self.scope_hash);
        buf.extend_from_slice(&self.gen_hash);
        buf.extend_from_slice(&self.anchor_order.to_le_bytes());
        buf.extend_from_slice(&self.anchor_id_hash);
        buf.extend_from_slice(&self.prefix_digest);
        buf.extend_from_slice(&self.issued_end_order.to_le_bytes());
        let encoded = URL_SAFE_NO_PAD.encode(&buf);
        if encoded.len() > MAX_CURSOR_BYTES {
            return Err(Refusal::BackendError);
        }
        Ok(encoded)
    }

    fn decode(encoded: &str) -> Option<Self> {
        if encoded.is_empty() || encoded.len() > MAX_CURSOR_BYTES {
            return None;
        }
        let raw = URL_SAFE_NO_PAD.decode(encoded).ok()?;
        if raw.len() != CURSOR_RAW_LEN || raw.first().copied() != Some(CURSOR_VERSION) {
            return None;
        }
        let direction = match raw.get(1).copied() {
            Some(0) => PageDirection::Forward,
            Some(1) => PageDirection::Backward,
            _ => return None,
        };
        let mut scope_hash = [0u8; 16];
        scope_hash.copy_from_slice(raw.get(2..18)?);
        let mut gen_hash = [0u8; 16];
        gen_hash.copy_from_slice(raw.get(18..34)?);
        let mut order_bytes = [0u8; 8];
        order_bytes.copy_from_slice(raw.get(34..42)?);
        let anchor_order = u64::from_le_bytes(order_bytes);
        let mut anchor_id_hash = [0u8; 16];
        anchor_id_hash.copy_from_slice(raw.get(42..58)?);
        let mut prefix_digest = [0u8; 16];
        prefix_digest.copy_from_slice(raw.get(58..74)?);
        let mut end_bytes = [0u8; 8];
        end_bytes.copy_from_slice(raw.get(74..82)?);
        let issued_end_order = u64::from_le_bytes(end_bytes);
        Some(Self {
            direction,
            scope_hash,
            gen_hash,
            anchor_order,
            anchor_id_hash,
            prefix_digest,
            issued_end_order,
        })
    }
}

#[derive(Serialize, Deserialize)]
struct HistoryCursorPayload {
    snapshot: [u8; 32],
    offset: usize,
}

fn hash16_bytes(bytes: &[u8]) -> [u8; 16] {
    let digest = Sha256::digest(bytes);
    let mut out = [0u8; 16];
    if let Some(prefix) = digest.get(..16) {
        out.copy_from_slice(prefix);
    }
    out
}

fn hash16_json(value: &impl Serialize) -> Result<[u8; 16], Refusal> {
    let encoded = serde_json::to_vec(value).map_err(|_| Refusal::BackendError)?;
    Ok(hash16_bytes(&encoded))
}

fn record_fingerprint(hasher: &mut Sha256, record: &MessageRecord) {
    hasher.update(record.source_order.to_le_bytes());
    hasher.update(b":");
    hasher.update(record.message_id.as_bytes());
    hasher.update(b":");
    hasher.update(record.revision.to_le_bytes());
    hasher.update(b":");
    if let Ok(encoded) = serde_json::to_vec(&record.blocks) {
        hasher.update(Sha256::digest(&encoded));
    }
    hasher.update(b"\n");
}

fn prefix_digest_through(items: &[MessageRecord], anchor_order: u64) -> [u8; 16] {
    let mut hasher = Sha256::new();
    for item in items {
        if item.source_order > anchor_order {
            break;
        }
        record_fingerprint(&mut hasher, item);
    }
    let digest = hasher.finalize();
    let mut out = [0u8; 16];
    if let Some(prefix) = digest.get(..16) {
        out.copy_from_slice(prefix);
    }
    out
}

/// Compute a deterministic [`SnapshotWatermark`] over ordered records.
pub fn build_watermark(items: &[MessageRecord], source_bytes: u64) -> SnapshotWatermark {
    let retained_count = u64::try_from(items.len()).unwrap_or(u64::MAX);
    let retained_start_order = items.first().map_or(0, |r| r.source_order);
    let retained_end_order = items
        .last()
        .map_or(retained_start_order, |r| r.source_order.saturating_add(1));

    let mut hasher = Sha256::new();
    hasher.update(retained_count.to_le_bytes());
    hasher.update(retained_start_order.to_le_bytes());
    hasher.update(retained_end_order.to_le_bytes());
    hasher.update(source_bytes.to_le_bytes());
    for item in items {
        record_fingerprint(&mut hasher, item);
    }
    let digest = hasher.finalize();
    SnapshotWatermark {
        retained_count,
        retained_start_order,
        retained_end_order,
        source_bytes,
        snapshot_digest: hex_encode_prefix(&digest, 32),
    }
}

/// Validate a page item limit against repository bounds.
pub fn validate_limit(limit: Option<u16>, default: u16) -> Result<usize, Refusal> {
    match limit.unwrap_or(default) {
        value @ 1..=MAX_PAGE_ITEMS => Ok(usize::from(value)),
        _ => Err(Refusal::InvalidArgument),
    }
}

/// Paginate a canonical conversation inventory snapshot.
pub fn page_conversations(
    query: &CanonicalHistoryQuery,
    mut snapshot: CanonicalHistorySnapshot,
) -> Result<CanonicalHistoryPage, Refusal> {
    let limit = validate_limit(query.limit, DEFAULT_HISTORY_PAGE_LIMIT)?;
    if snapshot.generation.is_empty() {
        return Err(Refusal::BackendError);
    }
    if snapshot.items.iter().any(|row| {
        row.conversation_ref.scope != query.scope
            || row.conversation_ref.provider_conversation_id.is_empty()
    }) {
        return Err(Refusal::BackendError);
    }

    if let Some(cwd) = &query.cwd {
        snapshot.items.retain(|item| item.cwd.as_ref() == Some(cwd));
    }
    snapshot.items.sort_by(|a, b| {
        b.last_activity_at
            .cmp(&a.last_activity_at)
            .then_with(|| a.conversation_ref.cmp(&b.conversation_ref))
    });

    let scope_bytes = serde_json::to_vec(&(&query.scope, &query.cwd, &snapshot.generation))
        .map_err(|_| Refusal::BackendError)?;
    let fingerprint: [u8; 32] = Sha256::digest(&scope_bytes).into();

    let mut reset_reason = None;
    let offset = match query.cursor.as_deref() {
        None => 0usize,
        Some(encoded) => {
            if encoded.len() > MAX_CURSOR_BYTES {
                return Err(Refusal::StaleCursor);
            }
            let raw = URL_SAFE_NO_PAD
                .decode(encoded)
                .map_err(|_| Refusal::StaleCursor)?;
            let payload: HistoryCursorPayload =
                serde_json::from_slice(&raw).map_err(|_| Refusal::StaleCursor)?;
            if payload.snapshot != fingerprint {
                reset_reason = Some(SnapshotResetReason::SourceReplaced);
                return Ok(CanonicalHistoryPage {
                    items: Vec::new(),
                    next_cursor: None,
                    completeness: snapshot.completeness,
                    boundary: snapshot.boundary,
                    reset_reason,
                });
            }
            if payload.offset == 0 || payload.offset >= snapshot.items.len() {
                return Err(Refusal::StaleCursor);
            }
            payload.offset
        }
    };

    let length = snapshot.items.len();
    let mut items = Vec::new();
    let mut bytes = 0usize;
    for item in snapshot.items.into_iter().skip(offset).take(limit) {
        let size = serde_json::to_vec(&item)
            .map_err(|_| Refusal::BackendError)?
            .len()
            + 1;
        bytes = bytes.saturating_add(size);
        if bytes > MAX_PAGE_BYTES {
            if items.is_empty() {
                return Err(Refusal::BackendError);
            }
            break;
        }
        items.push(item);
    }
    let end = offset + items.len();
    let next_cursor = if end < length {
        let payload = serde_json::to_vec(&HistoryCursorPayload {
            snapshot: fingerprint,
            offset: end,
        })
        .map_err(|_| Refusal::BackendError)?;
        let encoded = URL_SAFE_NO_PAD.encode(payload);
        if encoded.len() <= MAX_CURSOR_BYTES {
            Some(encoded)
        } else {
            return Err(Refusal::BackendError);
        }
    } else {
        None
    };

    Ok(CanonicalHistoryPage {
        items,
        next_cursor,
        completeness: snapshot.completeness,
        boundary: snapshot.boundary,
        reset_reason,
    })
}

/// Apply deterministic document-order payload degradation when a single
/// message record would otherwise exceed the page byte budget.
fn bound_single_record_to_budget(
    mut record: MessageRecord,
    budget: usize,
    coverage: &mut Coverage,
) -> MessageRecord {
    let encoded_len = serde_json::to_vec(&record).map_or(usize::MAX, |b| b.len() + 1);
    if encoded_len <= budget {
        return record;
    }
    // Keep at least a tiny safe slice per payload block so blocks are never dropped.
    let block_count = record.blocks.len().max(1);
    let per_block_cap = (budget / 2 / block_count).max(64);
    for block in &mut record.blocks {
        match block {
            MessageBlock::Text { text, payload, .. } => {
                let (sliced, cut) = truncate_utf8_bytes(text, per_block_cap);
                if cut {
                    *text = sliced.to_string();
                    payload.returned_bytes = u64::try_from(text.len()).unwrap_or(u64::MAX);
                    payload.truncated = true;
                    payload.availability = PayloadAvailability::Truncated;
                    coverage.add_filter(ProjectionFilter::PayloadBounded);
                }
            }
            MessageBlock::ToolCall {
                input: Some(payload),
                ..
            }
            | MessageBlock::ToolResult {
                output: Some(payload),
                ..
            }
            | MessageBlock::Attachment {
                summary: Some(payload),
                ..
            }
            | MessageBlock::ReasoningSummary {
                summary: payload, ..
            } => {
                shrink_payload(payload, per_block_cap, coverage);
            }
            _ => {}
        }
    }
    record
}

fn shrink_payload(payload: &mut BoundedPayload, max_bytes: usize, coverage: &mut Coverage) {
    let (sliced, cut) = truncate_utf8_bytes(&payload.content, max_bytes);
    if cut {
        payload.content = sliced.to_string();
        payload.metadata.returned_bytes = u64::try_from(payload.content.len()).unwrap_or(u64::MAX);
        payload.metadata.truncated = true;
        payload.metadata.availability = PayloadAvailability::Truncated;
        coverage.add_filter(ProjectionFilter::PayloadBounded);
    }
}

/// Paginate a canonical message snapshot with append-vs-rewrite detection and
/// explicit retention boundary reporting.
pub fn page_messages(
    query: &CanonicalMessageQuery,
    snapshot: CanonicalMessageSnapshot,
) -> Result<CanonicalPageOutcome, Refusal> {
    let limit = validate_limit(query.limit, DEFAULT_MESSAGE_PAGE_LIMIT)?;
    if snapshot.conversation.conversation_ref != query.conversation_ref
        || snapshot.source_generation.is_empty()
    {
        return Err(Refusal::BackendError);
    }

    let items = snapshot.items;
    let watermark = snapshot.watermark;
    let scope_hash = hash16_json(&query.conversation_ref)?;
    let gen_hash = hash16_bytes(snapshot.source_generation.as_bytes());
    let mut append_detected = false;

    let reset = |reason: SnapshotResetReason| CanonicalPageOutcome::ResetRequired {
        reason,
        current_source_generation: snapshot.source_generation.clone(),
        current_watermark: watermark.clone(),
        boundary: snapshot.boundary.clone(),
    };

    let anchor_idx: Option<usize> = match query.cursor.as_deref() {
        None => None,
        Some(raw_cursor) => {
            let Some(cursor) = MessageCursor::decode(raw_cursor) else {
                return Ok(reset(SnapshotResetReason::CursorMalformedOrForeign));
            };
            if cursor.scope_hash != scope_hash || cursor.direction != query.direction {
                return Ok(reset(SnapshotResetReason::CursorMalformedOrForeign));
            }
            if cursor.gen_hash != gen_hash {
                return Ok(reset(SnapshotResetReason::SourceReplaced));
            }
            if items.is_empty() {
                return Ok(reset(SnapshotResetReason::SourceCompactedOrRewritten));
            }
            if cursor.anchor_order < watermark.retained_start_order {
                return Ok(reset(SnapshotResetReason::CursorOutsideRetainedWindow));
            }
            if cursor.anchor_order >= watermark.retained_end_order {
                return Ok(reset(SnapshotResetReason::SourceCompactedOrRewritten));
            }
            let Some(idx) = items
                .iter()
                .position(|r| r.source_order == cursor.anchor_order)
            else {
                return Ok(reset(SnapshotResetReason::SourceCompactedOrRewritten));
            };
            let Some(anchor) = items.get(idx) else {
                return Ok(reset(SnapshotResetReason::SourceCompactedOrRewritten));
            };
            if hash16_bytes(anchor.message_id.as_bytes()) != cursor.anchor_id_hash {
                return Ok(reset(SnapshotResetReason::SourceCompactedOrRewritten));
            }
            if prefix_digest_through(&items, cursor.anchor_order) != cursor.prefix_digest {
                return Ok(reset(SnapshotResetReason::SourceCompactedOrRewritten));
            }
            if watermark.retained_end_order > cursor.issued_end_order {
                append_detected = true;
            }
            Some(idx)
        }
    };

    let mut coverage = snapshot.coverage;
    let mut selected: Vec<MessageRecord> = Vec::new();
    let mut bytes = 0usize;

    let (page_start_idx, page_end_idx) = match query.direction {
        PageDirection::Forward => {
            let start = anchor_idx.map_or(0, |idx| idx.saturating_add(1));
            for record in items.iter().skip(start).take(limit) {
                let mut candidate = record.clone();
                let size = serde_json::to_vec(&candidate)
                    .map_err(|_| Refusal::BackendError)?
                    .len()
                    + 1;
                if bytes.saturating_add(size) > MAX_PAGE_BYTES {
                    if selected.is_empty() {
                        candidate =
                            bound_single_record_to_budget(candidate, MAX_PAGE_BYTES, &mut coverage);
                        selected.push(candidate);
                    }
                    break;
                }
                bytes = bytes.saturating_add(size);
                selected.push(candidate);
            }
            let end = start + selected.len();
            (start, end)
        }
        PageDirection::Backward => {
            let end = anchor_idx.unwrap_or(items.len());
            let mut rev_selected = Vec::new();
            for record in items
                .get(..end)
                .unwrap_or_default()
                .iter()
                .rev()
                .take(limit)
            {
                let mut candidate = record.clone();
                let size = serde_json::to_vec(&candidate)
                    .map_err(|_| Refusal::BackendError)?
                    .len()
                    + 1;
                if bytes.saturating_add(size) > MAX_PAGE_BYTES {
                    if rev_selected.is_empty() {
                        candidate =
                            bound_single_record_to_budget(candidate, MAX_PAGE_BYTES, &mut coverage);
                        rev_selected.push(candidate);
                    }
                    break;
                }
                bytes = bytes.saturating_add(size);
                rev_selected.push(candidate);
            }
            rev_selected.reverse();
            let start = end.saturating_sub(rev_selected.len());
            selected = rev_selected;
            (start, end)
        }
    };

    let next_cursor = if page_end_idx < items.len() && !selected.is_empty() {
        let Some(last) = items.get(page_end_idx.saturating_sub(1)) else {
            return Err(Refusal::BackendError);
        };
        Some(
            MessageCursor {
                direction: PageDirection::Forward,
                scope_hash,
                gen_hash,
                anchor_order: last.source_order,
                anchor_id_hash: hash16_bytes(last.message_id.as_bytes()),
                prefix_digest: prefix_digest_through(&items, last.source_order),
                issued_end_order: watermark.retained_end_order,
            }
            .encode()?,
        )
    } else {
        None
    };

    let prev_cursor = if page_start_idx > 0 && !selected.is_empty() {
        let Some(first) = items.get(page_start_idx) else {
            return Err(Refusal::BackendError);
        };
        Some(
            MessageCursor {
                direction: PageDirection::Backward,
                scope_hash,
                gen_hash,
                anchor_order: first.source_order,
                anchor_id_hash: hash16_bytes(first.message_id.as_bytes()),
                prefix_digest: prefix_digest_through(&items, first.source_order),
                issued_end_order: watermark.retained_end_order,
            }
            .encode()?,
        )
    } else {
        None
    };

    Ok(CanonicalPageOutcome::Ready {
        page: Box::new(CanonicalMessagePage {
            conversation: snapshot.conversation,
            items: selected,
            next_cursor,
            prev_cursor,
            coverage,
            watermark,
            boundary: snapshot.boundary,
            append_detected,
        }),
    })
}

/// Compute an incremental [`MessageDelta`] between two snapshots of the same
/// conversation, distinguishing normal appends/upserts from replacements and
/// compaction/rewrites.
pub fn diff_snapshots(
    previous: &CanonicalMessageSnapshot,
    current: &CanonicalMessageSnapshot,
) -> MessageDelta {
    let conversation_ref = current.conversation.conversation_ref.clone();
    if previous.source_generation != current.source_generation {
        return MessageDelta {
            conversation_ref,
            base_source_generation: previous.source_generation.clone(),
            new_source_generation: current.source_generation.clone(),
            reset_required: Some(SnapshotResetReason::SourceReplaced),
            ops: Vec::new(),
            watermark: current.watermark.clone(),
            boundary: current.boundary.clone(),
        };
    }

    let prev_by_id: BTreeMap<&str, &MessageRecord> = previous
        .items
        .iter()
        .map(|r| (r.message_id.as_str(), r))
        .collect();
    let curr_by_id: BTreeMap<&str, &MessageRecord> = current
        .items
        .iter()
        .map(|r| (r.message_id.as_str(), r))
        .collect();

    let prev_max_order = previous.items.last().map(|r| r.source_order);
    let mut ops = Vec::new();
    let mut prefix_rewritten = false;

    for item in &current.items {
        match prev_by_id.get(item.message_id.as_str()) {
            None => {
                let is_tail = prev_max_order.is_none_or(|max| item.source_order > max);
                if is_tail {
                    ops.push(DeltaOp::Append {
                        record: item.clone(),
                    });
                } else {
                    prefix_rewritten = true;
                    ops.push(DeltaOp::Upsert {
                        record: item.clone(),
                    });
                }
            }
            Some(old) => {
                if old.source_order != item.source_order {
                    prefix_rewritten = true;
                }
                if *old != item {
                    let mut updated = item.clone();
                    if updated.revision <= old.revision {
                        updated.revision = old.revision.saturating_add(1);
                    }
                    ops.push(DeltaOp::Upsert { record: updated });
                }
            }
        }
    }

    for old in &previous.items {
        if !curr_by_id.contains_key(old.message_id.as_str()) {
            // Normal window eviction on long history is distinguished from rewrite
            // by `current.boundary.older_history_truncated`.
            if !current.boundary.older_history_truncated
                || old.source_order >= current.watermark.retained_start_order
            {
                prefix_rewritten = true;
            }
            ops.push(DeltaOp::Retract {
                message_id: old.message_id.clone(),
                revision: old.revision.saturating_add(1),
            });
        }
    }

    let reset_required =
        prefix_rewritten.then_some(SnapshotResetReason::SourceCompactedOrRewritten);
    MessageDelta {
        conversation_ref,
        base_source_generation: previous.source_generation.clone(),
        new_source_generation: current.source_generation.clone(),
        reset_required,
        ops,
        watermark: current.watermark.clone(),
        boundary: current.boundary.clone(),
    }
}

/// Merge an older page into an existing timeline using stable `message_id`
/// deduplication and monotonic `source_order` ordering.
pub fn merge_older_page(existing: &mut Vec<MessageRecord>, older: &[MessageRecord]) {
    let mut by_id: BTreeMap<String, MessageRecord> = BTreeMap::new();
    for item in older {
        by_id.insert(item.message_id.clone(), item.clone());
    }
    for item in existing.drain(..) {
        match by_id.get(&item.message_id) {
            Some(prev) if prev.revision > item.revision => {}
            _ => {
                by_id.insert(item.message_id.clone(), item);
            }
        }
    }
    let mut merged: Vec<MessageRecord> = by_id.into_values().collect();
    merged.sort_by(|a, b| {
        a.source_order
            .cmp(&b.source_order)
            .then_with(|| a.message_id.cmp(&b.message_id))
    });
    *existing = merged;
}

/// Apply an incremental [`MessageDelta`] onto an existing in-memory timeline.
/// Refuses with `Err(reason)` when the delta mandates a full snapshot reset.
pub fn apply_delta(
    existing: &mut Vec<MessageRecord>,
    delta: &MessageDelta,
) -> Result<(), SnapshotResetReason> {
    if let Some(reason) = delta.reset_required {
        return Err(reason);
    }
    for op in &delta.ops {
        match op {
            DeltaOp::Append { record } | DeltaOp::Upsert { record } => {
                if let Some(slot) = existing
                    .iter_mut()
                    .find(|r| r.message_id == record.message_id)
                {
                    if record.revision >= slot.revision {
                        *slot = record.clone();
                    }
                } else {
                    existing.push(record.clone());
                }
            }
            DeltaOp::Retract {
                message_id,
                revision,
            } => {
                existing.retain(|r| !(r.message_id == *message_id && *revision >= r.revision));
            }
        }
    }
    existing.sort_by(|a, b| {
        a.source_order
            .cmp(&b.source_order)
            .then_with(|| a.message_id.cmp(&b.message_id))
    });
    Ok(())
}

/// Build an explicit empty `Pending` canonical message snapshot for a live
/// conversation whose native transcript has not yet flushed to disk.
pub fn empty_live_canonical_snapshot(
    conversation: &ConversationRef,
    provider_id: &str,
    cwd: Option<String>,
) -> CanonicalMessageSnapshot {
    let mut hasher = Sha256::new();
    hasher.update(b"nession-live-pending-v1\0");
    hasher.update(provider_id.as_bytes());
    hasher.update(b":");
    hasher.update(conversation.scope.storage_scope_id.as_bytes());
    hasher.update(b":");
    hasher.update(conversation.provider_conversation_id.as_bytes());
    let generation = hex_encode_prefix(&hasher.finalize(), 32);
    let summary =
        pending_conversation_summary(conversation.clone(), provider_id, generation.clone(), cwd);
    let coverage = Coverage::pending();
    let watermark = build_watermark(&[], 0);
    CanonicalMessageSnapshot {
        source_generation: generation,
        conversation: summary,
        items: Vec::new(),
        coverage,
        watermark,
        boundary: RetentionBoundary::default(),
    }
}

/// Upcast a legacy [`HistorySnapshot`] into a [`CanonicalHistorySnapshot`].
pub fn canonical_history_from_legacy(snapshot: HistorySnapshot) -> CanonicalHistorySnapshot {
    let items = snapshot
        .items
        .iter()
        .map(|s| canonical_summary_from_legacy(s, &snapshot.generation, snapshot.completeness))
        .collect();
    CanonicalHistorySnapshot {
        generation: snapshot.generation,
        completeness: snapshot.completeness,
        items,
        boundary: RetentionBoundary::default(),
    }
}

/// Upcast a legacy [`MessageSnapshot`] into a [`CanonicalMessageSnapshot`].
pub fn canonical_messages_from_legacy(snapshot: MessageSnapshot) -> CanonicalMessageSnapshot {
    let mut items: Vec<MessageRecord> = snapshot
        .items
        .iter()
        .enumerate()
        .map(|(idx, r)| canonical_record_from_legacy(r, u64::try_from(idx).unwrap_or(u64::MAX)))
        .collect();
    correlate_tool_blocks(&mut items);
    let mut conversation = canonical_summary_from_legacy(
        &snapshot.conversation,
        &snapshot.generation,
        snapshot.completeness,
    );
    let count = u64::try_from(items.len()).unwrap_or(u64::MAX);
    conversation.coverage.raw_records = count;
    conversation.coverage.projected_records = count;
    let coverage = conversation.coverage.clone();
    let watermark = build_watermark(&items, 0);
    CanonicalMessageSnapshot {
        source_generation: snapshot.generation,
        conversation,
        items,
        coverage,
        watermark,
        boundary: RetentionBoundary::default(),
    }
}
