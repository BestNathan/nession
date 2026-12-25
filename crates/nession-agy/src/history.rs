//! Authorized persistent history reader for the common Coding Agent
//! `AgyProvider` (#5416).
//!
//! ## Ownership invariants
//!
//! - Reuses [`crate::transcript`] as the **single file-read owner** for native
//!   AGY JSONL transcripts and [`crate::projection::select_preferred_transcript`]
//!   for `Full` vs `Standard` selection (never concatenates transcripts).
//! - Operates strictly within a host-authorized native AGY `app_data_root`
//!   (validated for absolute containment, no symlinks, no forbidden credential
//!   files).
//! - Independent of `agy` executable availability: readable authorized
//!   persisted transcripts remain browsable even when `agy` is missing from
//!   `PATH`.
//! - Never launches ACP or model inference, never reverse-engineers private or
//!   encrypted SQLite databases, and never derives messages from terminal
//!   output.

use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{DateTime, NaiveDateTime, Utc};
use nession_coding_agent::read_model::{
    build_bounded_payload, build_safe_summary, build_text_block, correlate_tool_blocks,
    preview_of_record as canonical_preview_of_record, sanitize_safe_ref, scoped_block_id,
    scoped_message_id_native, scoped_message_id_step, scoped_message_id_synthetic, AttachmentKind,
    ConversationSource, ConversationSummary as CanonicalConversationSummary, Coverage,
    IdentityProvenance, MessageActor, MessageBlock as CanonicalMessageBlock,
    MessageRecord as CanonicalMessageRecord, MessageRole, ObservedBinding, PayloadFormat,
    ProjectionFilter, ReadLimits, RuntimeStatusCategory, TextFormat, ToolCorrelation, ToolOutcome,
    TurnRef, TurnRefProvenance, MAX_REASONING_SUMMARY_BYTES, MAX_TEXT_BLOCK_BYTES,
    MAX_TOOL_INPUT_BYTES, MAX_TOOL_OUTPUT_BYTES,
};
use nession_coding_agent::read_pagination::{
    build_watermark, empty_live_canonical_snapshot, CanonicalHistorySnapshot,
    CanonicalMessageSnapshot, RetentionBoundary,
};
use nession_coding_agent::{
    Activity, Completeness, ConversationRef, ConversationSummary, HistoryScope, HistorySnapshot,
    MessageBlock, MessageKind, MessageRecord, MessageSnapshot, Refusal,
};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::conversations::{
    read_auxiliary_history_jsonl, IndexCompleteness, ParsedConversationList,
};
use crate::projection::select_preferred_transcript;
use crate::security::{
    is_forbidden_credential_path, is_full_conversation_id, redact_secrets, resolve_contained_path,
    validate_app_data_root,
};
use crate::transcript::{
    discover_transcripts_in_root, read_transcript_page, TranscriptPageRead, RECORD_PAGE_CEILING,
};

/// Maximum conversations returned in one `HistorySnapshot` (matches common
/// Coding Agent contract ceiling).
pub const MAX_HISTORY_CONVERSATIONS: usize = 10_000;

/// Maximum messages returned in one `MessageSnapshot` (matches common Coding
/// Agent contract ceiling).
pub const MAX_HISTORY_MESSAGES: usize = 10_000;

/// Maximum total raw transcript bytes scanned for one `MessageSnapshot` (16 MiB).
pub const MAX_MESSAGE_SNAPSHOT_BYTES: usize = 16 * 1024 * 1024;

/// Maximum directory entries walked under `<app_data_root>/brain/`.
const MAX_BRAIN_DIR_ENTRIES: usize = 10_000;

#[derive(Debug, Default)]
struct InventoryEntry {
    title: Option<String>,
    cwd: Option<String>,
    created_at: Option<DateTime<Utc>>,
    last_activity_at: Option<DateTime<Utc>>,
    fingerprint: String,
    from_cli: bool,
    from_brain: bool,
}

/// Build a bounded, deterministic `HistorySnapshot` from an authorized native
/// AGY `app_data_root` and optional `agy conversations list` output.
pub fn list_conversations_in_root(
    scope: &HistoryScope,
    app_data_root: &Path,
    cli_list: Option<&ParsedConversationList>,
) -> Result<HistorySnapshot, Refusal> {
    let validated_root = validate_app_data_root(app_data_root).map_err(map_security_refusal)?;
    let mut entries: BTreeMap<String, InventoryEntry> = BTreeMap::new();
    let mut truncated = false;
    let mut used_auxiliary_or_brain = false;

    // 1. Optional CLI list output (when available in authorized context).
    if let Some(parsed) = cli_list {
        for item in &parsed.items {
            if !item.id_complete || !is_full_conversation_id(&item.conversation_id) {
                truncated = true;
                continue;
            }
            if entries.len() >= MAX_HISTORY_CONVERSATIONS {
                truncated = true;
                break;
            }
            let entry = entries.entry(item.conversation_id.clone()).or_default();
            entry.from_cli = true;
            if entry.title.is_none() {
                entry.title = item.title.clone();
            }
            if entry.cwd.is_none() {
                entry.cwd = item.workspace.clone();
            }
            if entry.last_activity_at.is_none() {
                entry.last_activity_at = item
                    .modified_display
                    .as_deref()
                    .and_then(parse_modified_timestamp);
            }
            entry
                .fingerprint
                .push_str(item.modified_display.as_deref().unwrap_or_default());
            entry.fingerprint.push('|');
            entry
                .fingerprint
                .push_str(item.size_display.as_deref().unwrap_or_default());
        }
        if matches!(
            parsed.completeness,
            IndexCompleteness::Partial
                | IndexCompleteness::Unsupported
                | IndexCompleteness::Unknown
        ) {
            truncated = true;
        }
    }

    // 2. Scan authorized `<app_data_root>/brain/<full_id>/.system_generated/logs/`
    //    so readable persisted transcripts remain accessible even when the `agy`
    //    binary is absent or native `.pb` index is unavailable.
    let brain_dir = validated_root.join("brain");
    if brain_dir.is_dir() && !is_forbidden_credential_path(&brain_dir) {
        if let Ok(canonical_brain) = resolve_contained_path(&validated_root, Path::new("brain")) {
            if let Ok(read_dir) = fs::read_dir(&canonical_brain) {
                let mut walked = 0usize;
                for dir_entry in read_dir.flatten() {
                    walked += 1;
                    if walked > MAX_BRAIN_DIR_ENTRIES {
                        truncated = true;
                        break;
                    }
                    let Ok(conv_id) = dir_entry.file_name().into_string() else {
                        continue;
                    };
                    if !is_full_conversation_id(&conv_id) {
                        continue;
                    }
                    // Verify containment (rejects symlinks escaping brain_dir).
                    let Ok(conv_dir) =
                        resolve_contained_path(&canonical_brain, Path::new(&conv_id))
                    else {
                        continue;
                    };
                    if !conv_dir.is_dir() {
                        continue;
                    }
                    let Ok(transcripts) =
                        discover_transcripts_in_root(&validated_root, &conv_id, None)
                    else {
                        continue;
                    };
                    if transcripts.is_empty() {
                        continue;
                    }
                    if !entries.contains_key(&conv_id) && entries.len() >= MAX_HISTORY_CONVERSATIONS
                    {
                        truncated = true;
                        continue;
                    }
                    used_auxiliary_or_brain = true;

                    let preferred = select_preferred_transcript(&transcripts);
                    let mut newest_mtime: Option<DateTime<Utc>> = None;
                    let mut fp = String::new();
                    for t in &transcripts {
                        if let Ok(meta) = fs::metadata(&t.canonical_path) {
                            if let Ok(mtime) = meta.modified() {
                                let dt: DateTime<Utc> = mtime.into();
                                if newest_mtime.is_none_or(|prev| dt > prev) {
                                    newest_mtime = Some(dt);
                                }
                                let nanos =
                                    mtime.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
                                fp.push_str(&format!(
                                    "{}:{}:{};",
                                    t.meta.generation,
                                    meta.len(),
                                    nanos
                                ));
                            }
                        }
                    }

                    let entry = entries.entry(conv_id).or_default();
                    entry.from_brain = true;
                    if let Some(dt) = newest_mtime {
                        if entry.last_activity_at.is_none_or(|prev| dt > prev) {
                            entry.last_activity_at = Some(dt);
                        }
                    }
                    if let Some(pref) = preferred {
                        fp.push_str(&pref.meta.generation);
                    }
                    entry.fingerprint.push_str(&fp);
                }
            }
        }
    }

    // 3. Optional auxiliary `history.jsonl` (metadata enrichment only; never
    //    proves completeness or live binding).
    if validated_root.is_dir() {
        let aux = read_auxiliary_history_jsonl(&validated_root, MAX_HISTORY_CONVERSATIONS);
        if !aux.is_empty() {
            used_auxiliary_or_brain = true;
        }
        for item in aux {
            if !item.id_complete || !is_full_conversation_id(&item.conversation_id) {
                continue;
            }
            if let Some(entry) = entries.get_mut(&item.conversation_id) {
                if entry.title.is_none() {
                    entry.title = item.title;
                }
                if entry.cwd.is_none() {
                    entry.cwd = item.workspace;
                }
                if entry.last_activity_at.is_none() {
                    entry.last_activity_at = item
                        .modified_display
                        .as_deref()
                        .and_then(parse_modified_timestamp);
                }
            }
        }
    }

    // Build deterministic generation hash before sorting.
    let mut gen_hasher = Sha256::new();
    gen_hasher.update(scope.storage_scope_id.as_bytes());
    gen_hasher.update(b"\0");
    for (id, entry) in &entries {
        gen_hasher.update(id.as_bytes());
        gen_hasher.update(b":");
        gen_hasher.update(entry.fingerprint.as_bytes());
        gen_hasher.update(b"\n");
    }
    let generation = format!("{:x}", gen_hasher.finalize());

    let mut items: Vec<ConversationSummary> = entries
        .into_iter()
        .map(|(id, entry)| ConversationSummary {
            conversation_ref: ConversationRef {
                scope: scope.clone(),
                provider_conversation_id: id,
            },
            title: entry.title,
            cwd: entry.cwd,
            created_at: entry.created_at,
            last_activity_at: entry.last_activity_at,
            last_message_preview: None,
            // Native conversation files / CLI list never prove live runtime activity.
            activity: Activity::Unknown,
        })
        .collect();

    // Deterministic newest-first ordering, missing timestamps last, exact
    // ConversationRef tie-breaker.
    items.sort_by(|a, b| {
        match (b.last_activity_at, a.last_activity_at) {
            (Some(bt), Some(at)) => bt.cmp(&at),
            (Some(_), None) => std::cmp::Ordering::Greater,
            (None, Some(_)) => std::cmp::Ordering::Less,
            (None, None) => std::cmp::Ordering::Equal,
        }
        .then_with(|| a.conversation_ref.cmp(&b.conversation_ref))
    });

    let completeness = if truncated {
        Completeness::Partial
    } else if cli_list.is_some_and(|c| c.completeness == IndexCompleteness::Complete)
        && !used_auxiliary_or_brain
    {
        Completeness::Complete
    } else if used_auxiliary_or_brain {
        Completeness::Partial
    } else {
        Completeness::Unknown
    };

    Ok(HistorySnapshot {
        generation,
        completeness,
        items,
    })
}

/// Read ordered, normalized messages for `conversation` from `app_data_root`
/// strictly through [`crate::transcript`] (single file-read owner).
pub fn read_messages_in_root(
    conversation: &ConversationRef,
    app_data_root: &Path,
) -> Result<MessageSnapshot, Refusal> {
    let validated_root = validate_app_data_root(app_data_root).map_err(map_security_refusal)?;
    let conv_id = conversation.provider_conversation_id.as_str();
    if !is_full_conversation_id(conv_id) {
        return Err(Refusal::InvalidArgument);
    }

    let transcripts = discover_transcripts_in_root(&validated_root, conv_id, None)
        .map_err(map_security_refusal)?;
    let Some(preferred) = select_preferred_transcript(&transcripts) else {
        return Err(Refusal::NotFound);
    };

    let mut items: Vec<MessageRecord> = Vec::new();
    let mut cursor: Option<String> = None;
    let mut total_bytes_scanned: usize = 0;
    let mut partial = false;
    let mut first_created_at: Option<DateTime<Utc>> = None;
    let mut last_created_at: Option<DateTime<Utc>> = None;

    loop {
        if items.len() >= MAX_HISTORY_MESSAGES || total_bytes_scanned >= MAX_MESSAGE_SNAPSHOT_BYTES
        {
            partial = true;
            break;
        }
        let remaining = MAX_HISTORY_MESSAGES.saturating_sub(items.len());
        let page_limit = u32::try_from(remaining.min(RECORD_PAGE_CEILING as usize)).unwrap_or(1);

        match read_transcript_page(preferred, cursor.as_deref(), Some(page_limit)) {
            TranscriptPageRead::Ready {
                transcript,
                records,
                next_cursor,
                has_more,
                partial_tail,
            } => {
                if partial_tail {
                    partial = true;
                }
                for rec in records {
                    total_bytes_scanned = total_bytes_scanned
                        .saturating_add(usize::try_from(rec.size_bytes).unwrap_or(usize::MAX));
                    let (record, rec_partial) = normalize_raw_record(&transcript.generation, &rec);
                    if rec_partial {
                        partial = true;
                    }
                    if let Some(ts) = record.created_at {
                        if first_created_at.is_none() {
                            first_created_at = Some(ts);
                        }
                        last_created_at = Some(ts);
                    }
                    items.push(record);
                    if items.len() >= MAX_HISTORY_MESSAGES
                        || total_bytes_scanned >= MAX_MESSAGE_SNAPSHOT_BYTES
                    {
                        partial = true;
                        break;
                    }
                }
                if !has_more || next_cursor.is_none() {
                    break;
                }
                cursor = next_cursor;
            }
            TranscriptPageRead::StaleCursor { .. } => {
                return Err(Refusal::StaleCursor);
            }
            TranscriptPageRead::Error(_) => {
                return Err(Refusal::BackendError);
            }
        }
    }

    let last_activity_at = last_created_at.or_else(|| {
        fs::metadata(&preferred.canonical_path)
            .ok()
            .and_then(|m| m.modified().ok())
            .map(DateTime::<Utc>::from)
    });

    // Generation binds resource_id, file generation, size_bytes, and item count.
    let mut gen_hasher = Sha256::new();
    gen_hasher.update(preferred.meta.resource_id.as_bytes());
    gen_hasher.update(b":");
    gen_hasher.update(preferred.meta.generation.as_bytes());
    gen_hasher.update(b":");
    gen_hasher.update(preferred.meta.size_bytes.to_le_bytes());
    gen_hasher.update(items.len().to_le_bytes());
    let generation = format!("{:x}", gen_hasher.finalize());

    let summary = ConversationSummary {
        conversation_ref: conversation.clone(),
        title: None,
        cwd: None,
        created_at: first_created_at,
        last_activity_at,
        last_message_preview: items.last().and_then(preview_of_record),
        activity: Activity::Unknown,
    };

    // Never falsely claim Complete from filename/EOF alone: use Partial when
    // truncation/malformed/oversized/partial_tail occurred, otherwise Unknown.
    let completeness = if partial {
        Completeness::Partial
    } else {
        Completeness::Unknown
    };

    Ok(MessageSnapshot {
        generation,
        conversation: summary,
        items,
        completeness,
    })
}

/// Check whether `conversation_id` exists in the authorized `app_data_root`
/// (either as a native `.pb` conversation file or readable transcript).
pub fn conversation_exists_in_root(
    app_data_root: &Path,
    conversation_id: &str,
) -> Result<bool, Refusal> {
    let validated_root = validate_app_data_root(app_data_root).map_err(map_security_refusal)?;
    if !is_full_conversation_id(conversation_id) {
        return Err(Refusal::InvalidArgument);
    }
    if let Ok(transcripts) = discover_transcripts_in_root(&validated_root, conversation_id, None) {
        if !transcripts.is_empty() {
            return Ok(true);
        }
    }
    let pb_rel = Path::new("conversations").join(format!("{conversation_id}.pb"));
    if resolve_contained_path(&validated_root, &pb_rel).is_ok() {
        return Ok(true);
    }
    Ok(false)
}

fn normalize_raw_record(
    generation: &str,
    rec: &crate::transcript::AgyRawTranscriptRecord,
) -> (MessageRecord, bool) {
    let item_id = format!("{generation}:{}", rec.offset);

    let Some(raw_text) = rec.raw.as_deref() else {
        return (
            MessageRecord {
                message_id: item_id.clone(),
                kind: MessageKind::Unknown,
                created_at: None,
                blocks: vec![MessageBlock::Unknown {
                    native_kind: "oversized_record".to_string(),
                }],
                native_turn_ref: None,
                native_item_ref: Some(item_id),
            },
            true,
        );
    };

    let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(raw_text) else {
        return (
            MessageRecord {
                message_id: item_id.clone(),
                kind: MessageKind::Unknown,
                created_at: None,
                blocks: vec![MessageBlock::Unknown {
                    native_kind: "malformed_record".to_string(),
                }],
                native_turn_ref: None,
                native_item_ref: Some(item_id),
            },
            true,
        );
    };

    let source = obj
        .get("source")
        .or_else(|| obj.get("role"))
        .and_then(Value::as_str)
        .unwrap_or("UNKNOWN");
    let record_type = obj.get("type").and_then(Value::as_str).unwrap_or("UNKNOWN");

    let kind = map_message_kind(source, record_type);
    let created_at = obj
        .get("created_at")
        .or_else(|| obj.get("createdAt"))
        .or_else(|| obj.get("timestamp"))
        .and_then(Value::as_str)
        .and_then(parse_rfc3339);

    let native_turn_ref = obj
        .get("turn_id")
        .or_else(|| obj.get("turnId"))
        .and_then(Value::as_str)
        .map(str::to_string);

    let native_item_ref = obj
        .get("step_index")
        .or_else(|| obj.get("stepIndex"))
        .and_then(Value::as_u64)
        .map(|idx| format!("step:{idx}"))
        .or_else(|| Some(item_id.clone()));

    let mut partial = rec.oversized || rec.parse_diagnostic.is_some();
    if obj
        .get("truncated_fields")
        .or_else(|| obj.get("truncatedFields"))
        .and_then(Value::as_array)
        .is_some_and(|arr| !arr.is_empty())
    {
        partial = true;
    }

    let mut blocks = Vec::new();

    if let Some(text) = extract_text_field(&obj, &["content", "text", "message"]) {
        blocks.push(MessageBlock::Text {
            text: redact_secrets(&text),
        });
    }

    // Emit ToolCall blocks ONLY when actual tool call entries with real names
    // exist in the JSON record (never infer from a numeric count).
    if let Some(calls) = obj
        .get("tool_calls")
        .or_else(|| obj.get("toolCalls"))
        .and_then(Value::as_array)
    {
        for call in calls {
            if let Some(call_obj) = call.as_object() {
                let name = call_obj
                    .get("name")
                    .or_else(|| {
                        call_obj
                            .get("function")
                            .and_then(Value::as_object)
                            .and_then(|f| f.get("name"))
                    })
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if let Some(name) = name {
                    let native_reference = call_obj
                        .get("id")
                        .or_else(|| call_obj.get("call_id"))
                        .or_else(|| call_obj.get("tool_call_id"))
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    blocks.push(MessageBlock::ToolCall {
                        name: name.to_string(),
                        native_reference,
                    });
                } else {
                    blocks.push(MessageBlock::Unknown {
                        native_kind: "tool_call_without_name".to_string(),
                    });
                }
            }
        }
    }

    // Emit ToolResult block when actual tool result evidence exists.
    if let Some(result_val) = obj
        .get("tool_result")
        .or_else(|| obj.get("toolResult"))
        .or_else(|| obj.get("result"))
    {
        let text = match result_val {
            Value::String(s) if !s.is_empty() => Some(redact_secrets(s)),
            Value::Object(m) => m
                .get("output")
                .or_else(|| m.get("content"))
                .or_else(|| m.get("text"))
                .and_then(Value::as_str)
                .map(redact_secrets),
            _ => None,
        };
        let native_reference = obj
            .get("tool_call_id")
            .or_else(|| obj.get("call_id"))
            .and_then(Value::as_str)
            .map(str::to_string);
        if text.is_some() || native_reference.is_some() {
            blocks.push(MessageBlock::ToolResult {
                text,
                native_reference,
            });
        }
    }

    if blocks.is_empty() {
        blocks.push(MessageBlock::Unknown {
            native_kind: format!("{source}:{record_type}"),
        });
    }

    (
        MessageRecord {
            message_id: item_id,
            kind,
            created_at,
            blocks,
            native_turn_ref,
            native_item_ref,
        },
        partial,
    )
}

fn map_message_kind(source: &str, record_type: &str) -> MessageKind {
    let s = source.trim().to_ascii_uppercase();
    let t = record_type.trim().to_ascii_uppercase();
    match s.as_str() {
        "USER" | "USER_EXPLICIT" | "HUMAN" => MessageKind::User,
        "MODEL" | "ASSISTANT" | "AGENT" => MessageKind::Assistant,
        "SYSTEM" => MessageKind::System,
        "TOOL" => MessageKind::Tool,
        _ => match t.as_str() {
            "USER_INPUT" => MessageKind::User,
            "PLANNER_RESPONSE" | "ASSISTANT_RESPONSE" => MessageKind::Assistant,
            "TOOL_RESULT" | "TOOL_RESPONSE" => MessageKind::Tool,
            "SYSTEM_MESSAGE" => MessageKind::System,
            _ => MessageKind::Unknown,
        },
    }
}

fn extract_text_field(obj: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(val) = obj.get(*key) {
            if let Some(s) = val.as_str() {
                if !s.is_empty() {
                    return Some(s.to_string());
                }
            }
        }
    }
    None
}

fn preview_of_record(record: &MessageRecord) -> Option<String> {
    for block in &record.blocks {
        if let MessageBlock::Text { text } = block {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                let preview: String = trimmed.chars().take(160).collect();
                return Some(preview);
            }
        }
    }
    None
}

fn parse_rfc3339(raw: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw.trim())
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

fn parse_modified_timestamp(raw: &str) -> Option<DateTime<Utc>> {
    let trimmed = raw.trim();
    if let Some(dt) = parse_rfc3339(trimmed) {
        return Some(dt);
    }
    if let Ok(naive) = NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M") {
        return Some(DateTime::from_naive_utc_and_offset(naive, Utc));
    }
    if let Ok(secs) = trimmed.parse::<i64>() {
        // Handle epoch ms or epoch seconds.
        if secs > 1_000_000_000_000 {
            return DateTime::from_timestamp_millis(secs);
        }
        return DateTime::from_timestamp(secs, 0);
    }
    None
}

fn map_security_refusal(err: String) -> Refusal {
    match err.as_str() {
        "invalid_conversation_id" | "invalid_resource_id" => Refusal::InvalidArgument,
        "resource_not_found" => Refusal::NotFound,
        "relative_root_denied"
        | "path_traversal_denied"
        | "credential_path_denied"
        | "symlink_root_denied"
        | "symlink_escape_denied"
        | "relative_path_denied"
        | "absolute_path_denied"
        | "foreign_conversation_resource_denied" => Refusal::Forbidden,
        _ => Refusal::BackendError,
    }
}

/// Empty baseline snapshot for a verified live managed conversation that has
/// not yet flushed its first JSONL transcript line to disk.
pub fn empty_live_messages(conversation: &ConversationRef, cwd: Option<String>) -> MessageSnapshot {
    let mut gen_hasher = Sha256::new();
    gen_hasher.update(b"nession-agy-empty-live-v1\0");
    gen_hasher.update(conversation.scope.storage_scope_id.as_bytes());
    gen_hasher.update(b":");
    gen_hasher.update(conversation.provider_conversation_id.as_bytes());
    let generation = format!("{:x}", gen_hasher.finalize());
    MessageSnapshot {
        generation,
        conversation: ConversationSummary {
            conversation_ref: conversation.clone(),
            title: None,
            cwd,
            created_at: None,
            last_activity_at: None,
            last_message_preview: None,
            activity: Activity::Unknown,
        },
        items: Vec::new(),
        completeness: Completeness::Pending,
    }
}

/// List authorized AGY conversations using the canonical read model (#5709).
pub fn list_canonical_conversations_in_root(
    scope: &HistoryScope,
    app_data_root: &Path,
    cli_list: Option<&ParsedConversationList>,
) -> Result<CanonicalHistorySnapshot, Refusal> {
    let legacy = list_conversations_in_root(scope, app_data_root, cli_list)?;
    let completeness = legacy.completeness;
    let generation = legacy.generation;
    let items = legacy
        .items
        .into_iter()
        .map(|s| {
            let mut coverage = Coverage::unknown_empty();
            coverage.source_completeness = completeness;
            CanonicalConversationSummary {
                conversation_ref: s.conversation_ref.clone(),
                source: ConversationSource {
                    provider_id: scope.provider_id.clone(),
                    source_kind: "agy_history_index".to_string(),
                    resource_id: Some(s.conversation_ref.provider_conversation_id),
                    source_generation: generation.clone(),
                },
                title: s.title,
                cwd: s.cwd,
                created_at: s.created_at,
                last_activity_at: s.last_activity_at,
                last_message_preview: s.last_message_preview,
                activity: Activity::Unknown,
                coverage,
                binding: ObservedBinding::Unbound,
            }
        })
        .collect();
    Ok(CanonicalHistorySnapshot {
        generation,
        completeness,
        items,
        boundary: RetentionBoundary::default(),
    })
}

/// Read the canonical conversation timeline for one AGY conversation using
/// default bounded retention limits (#5709).
pub fn read_canonical_messages_in_root(
    conversation: &ConversationRef,
    app_data_root: &Path,
) -> Result<CanonicalMessageSnapshot, Refusal> {
    read_canonical_messages_in_root_with_limits(conversation, app_data_root, ReadLimits::default())
}

/// Read the canonical conversation timeline for one AGY conversation using
/// explicit [`ReadLimits`], strictly reusing [`crate::transcript`] and
/// [`crate::projection::select_preferred_transcript`].
pub fn read_canonical_messages_in_root_with_limits(
    conversation: &ConversationRef,
    app_data_root: &Path,
    limits: ReadLimits,
) -> Result<CanonicalMessageSnapshot, Refusal> {
    let validated_root = validate_app_data_root(app_data_root).map_err(map_security_refusal)?;
    let conv_id = conversation.provider_conversation_id.as_str();
    if !is_full_conversation_id(conv_id) {
        return Err(Refusal::InvalidArgument);
    }

    let transcripts = discover_transcripts_in_root(&validated_root, conv_id, None)
        .map_err(map_security_refusal)?;
    let Some(preferred) = select_preferred_transcript(&transcripts) else {
        return Err(Refusal::NotFound);
    };

    let source_kind = match preferred.meta.kind {
        crate::transcript::AgyTranscriptKind::Full => "agy_transcript_full",
        crate::transcript::AgyTranscriptKind::Standard => "agy_transcript_standard",
        crate::transcript::AgyTranscriptKind::Unknown => "agy_transcript_unknown",
    };
    let source_generation = preferred.meta.generation.clone();
    let max_items = limits.max_snapshot_items.max(1);
    let mut retained: VecDeque<CanonicalMessageRecord> = VecDeque::new();
    let mut cursor: Option<String> = None;
    let mut total_bytes_scanned = 0usize;
    let mut older_history_truncated = false;
    let mut newer_history_truncated = false;
    let mut omitted_older_records = 0u64;
    let mut limit_reason = None;
    let mut next_order = 0u64;
    let mut first_created_at: Option<DateTime<Utc>> = None;
    let mut last_created_at: Option<DateTime<Utc>> = None;
    let mut coverage = Coverage {
        source_completeness: Completeness::Unknown,
        raw_records: 0,
        projected_records: 0,
        filtered_records: 0,
        unknown_records: 0,
        malformed_records: 0,
        unreadable_records: 0,
        partial_tail: false,
        applied_filters: Vec::new(),
    };

    loop {
        if total_bytes_scanned >= limits.max_snapshot_bytes {
            newer_history_truncated = true;
            limit_reason = Some("max_snapshot_bytes_exceeded".to_string());
            coverage.add_filter(ProjectionFilter::HistoryWindowCapped);
            break;
        }
        let page_limit = RECORD_PAGE_CEILING;
        match read_transcript_page(preferred, cursor.as_deref(), Some(page_limit)) {
            TranscriptPageRead::Ready {
                transcript,
                records,
                next_cursor,
                has_more,
                partial_tail,
            } => {
                if partial_tail {
                    coverage.partial_tail = true;
                }
                for rec in records {
                    total_bytes_scanned = total_bytes_scanned
                        .saturating_add(usize::try_from(rec.size_bytes).unwrap_or(usize::MAX));
                    coverage.raw_records = coverage.raw_records.saturating_add(1);
                    if total_bytes_scanned > limits.max_snapshot_bytes {
                        newer_history_truncated = true;
                        limit_reason = Some("max_snapshot_bytes_exceeded".to_string());
                        coverage.add_filter(ProjectionFilter::HistoryWindowCapped);
                        break;
                    }
                    let (record, rec_partial) = normalize_canonical_agy_record(
                        conv_id,
                        &transcript.generation,
                        next_order,
                        &rec,
                        &mut coverage,
                    );
                    if rec_partial {
                        coverage.source_completeness = Completeness::Partial;
                    }
                    if let Some(ts) = record.created_at {
                        if first_created_at.is_none() {
                            first_created_at = Some(ts);
                        }
                        last_created_at = Some(ts);
                    }
                    retained.push_back(record);
                    next_order = next_order.saturating_add(1);
                    while retained.len() > max_items {
                        retained.pop_front();
                        older_history_truncated = true;
                        omitted_older_records = omitted_older_records.saturating_add(1);
                        limit_reason = Some("max_snapshot_items_exceeded".to_string());
                        coverage.add_filter(ProjectionFilter::HistoryWindowCapped);
                    }
                }
                if newer_history_truncated || !has_more || next_cursor.is_none() {
                    break;
                }
                cursor = next_cursor;
            }
            TranscriptPageRead::StaleCursor { .. } => return Err(Refusal::StaleCursor),
            TranscriptPageRead::Error(_) => return Err(Refusal::BackendError),
        }
    }

    let mut items: Vec<CanonicalMessageRecord> = retained.into_iter().collect();
    correlate_tool_blocks(&mut items);
    coverage.projected_records = u64::try_from(items.len()).unwrap_or(u64::MAX);
    if older_history_truncated
        || newer_history_truncated
        || coverage.partial_tail
        || coverage.malformed_records > 0
        || coverage.unreadable_records > 0
    {
        coverage.source_completeness = Completeness::Partial;
    }

    let last_activity_at = last_created_at.or_else(|| {
        fs::metadata(&preferred.canonical_path)
            .ok()
            .and_then(|m| m.modified().ok())
            .map(DateTime::<Utc>::from)
    });
    let watermark = build_watermark(&items, preferred.meta.size_bytes);
    let boundary = RetentionBoundary {
        older_history_truncated,
        newer_history_truncated,
        omitted_older_records: older_history_truncated.then_some(omitted_older_records),
        limit_reason,
    };

    let summary = CanonicalConversationSummary {
        conversation_ref: conversation.clone(),
        source: ConversationSource {
            provider_id: conversation.scope.provider_id.clone(),
            source_kind: source_kind.to_string(),
            resource_id: Some(preferred.meta.resource_id.clone()),
            source_generation: source_generation.clone(),
        },
        title: None,
        cwd: None,
        created_at: first_created_at,
        last_activity_at,
        last_message_preview: items.iter().rev().find_map(canonical_preview_of_record),
        activity: Activity::Unknown,
        coverage: coverage.clone(),
        binding: ObservedBinding::Unbound,
    };

    Ok(CanonicalMessageSnapshot {
        source_generation,
        conversation: summary,
        items,
        coverage,
        watermark,
        boundary,
    })
}

fn normalize_canonical_agy_record(
    conv_id: &str,
    generation: &str,
    source_order: u64,
    rec: &crate::transcript::AgyRawTranscriptRecord,
    coverage: &mut Coverage,
) -> (CanonicalMessageRecord, bool) {
    let synthetic_id = scoped_message_id_synthetic(conv_id, generation, rec.offset);

    let Some(raw_text) = rec.raw.as_deref() else {
        coverage.unreadable_records = coverage.unreadable_records.saturating_add(1);
        let block_id = scoped_block_id(&synthetic_id, 0);
        return (
            CanonicalMessageRecord {
                message_id: synthetic_id,
                identity_provenance: IdentityProvenance::SyntheticOffset,
                revision: 1,
                source_order,
                source_offset: Some(rec.offset),
                created_at: None,
                role: MessageRole::Unknown,
                actor: MessageActor::Unknown,
                parent_ref: None,
                subagent_ref: None,
                is_sidechain: false,
                turn_ref: None,
                native_item_ref: None,
                blocks: vec![CanonicalMessageBlock::Unknown {
                    block_id,
                    native_kind: "oversized_record".to_string(),
                    safe_summary: Some("record_exceeds_inline_ceiling".to_string()),
                    source_ref: Some(rec.record_ref.clone()),
                }],
            },
            true,
        );
    };

    let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(raw_text) else {
        coverage.malformed_records = coverage.malformed_records.saturating_add(1);
        let block_id = scoped_block_id(&synthetic_id, 0);
        return (
            CanonicalMessageRecord {
                message_id: synthetic_id,
                identity_provenance: IdentityProvenance::SyntheticOffset,
                revision: 1,
                source_order,
                source_offset: Some(rec.offset),
                created_at: None,
                role: MessageRole::Unknown,
                actor: MessageActor::Unknown,
                parent_ref: None,
                subagent_ref: None,
                is_sidechain: false,
                turn_ref: None,
                native_item_ref: None,
                blocks: vec![CanonicalMessageBlock::Unknown {
                    block_id,
                    native_kind: "malformed_record".to_string(),
                    safe_summary: Some("invalid_json_record".to_string()),
                    source_ref: Some(rec.record_ref.clone()),
                }],
            },
            true,
        );
    };

    let (message_id, identity_provenance, native_item_ref) = if let Some(step) = obj
        .get("step_index")
        .or_else(|| obj.get("stepIndex"))
        .and_then(Value::as_u64)
    {
        (
            scoped_message_id_step(conv_id, step),
            IdentityProvenance::NativeUid,
            Some(format!("step:{step}")),
        )
    } else if let Some(uid) = obj
        .get("id")
        .or_else(|| obj.get("uuid"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        (
            scoped_message_id_native(conv_id, uid),
            IdentityProvenance::NativeUid,
            Some(uid.to_string()),
        )
    } else {
        (synthetic_id, IdentityProvenance::SyntheticOffset, None)
    };

    let source = obj
        .get("source")
        .or_else(|| obj.get("role"))
        .and_then(Value::as_str)
        .unwrap_or("UNKNOWN");
    let record_type = obj.get("type").and_then(Value::as_str).unwrap_or("UNKNOWN");
    let parent_ref = obj
        .get("parent_id")
        .or_else(|| obj.get("parentId"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            obj.get("parent_step_index")
                .and_then(Value::as_u64)
                .map(|idx| format!("step:{idx}"))
        });
    let subagent_ref = obj
        .get("subagent_id")
        .or_else(|| obj.get("subagentId"))
        .or_else(|| obj.get("agent_id"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let is_sidechain = obj
        .get("is_sidechain")
        .or_else(|| obj.get("isSidechain"))
        .and_then(Value::as_bool)
        .unwrap_or(subagent_ref.is_some() || source.eq_ignore_ascii_case("SUBAGENT"));

    let (role, actor) = map_agy_role_actor(source, record_type, is_sidechain);
    let created_at = obj
        .get("created_at")
        .or_else(|| obj.get("createdAt"))
        .or_else(|| obj.get("timestamp"))
        .and_then(Value::as_str)
        .and_then(parse_rfc3339);
    let turn_ref = obj
        .get("turn_id")
        .or_else(|| obj.get("turnId"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(|tid| TurnRef {
            turn_id: tid.to_string(),
            provenance: TurnRefProvenance::Native,
        });

    let truncated_fields: Vec<&str> = obj
        .get("truncated_fields")
        .or_else(|| obj.get("truncatedFields"))
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let mut partial =
        rec.oversized || rec.parse_diagnostic.is_some() || !truncated_fields.is_empty();
    let content_truncated = truncated_fields
        .iter()
        .any(|f| matches!(*f, "content" | "text" | "message"));

    let mut blocks = Vec::new();

    if let Some(text) = extract_text_field(&obj, &["content", "text", "message"]) {
        let block_id = scoped_block_id(&message_id, blocks.len());
        let mut built = build_text_block(
            block_id,
            &text,
            TextFormat::Markdown,
            MAX_TEXT_BLOCK_BYTES,
            content_truncated,
        );
        if has_upstream_redaction(&text) {
            if let CanonicalMessageBlock::Text { payload, .. } = &mut built {
                payload.redacted = true;
            }
        }
        if built.has_redaction() {
            coverage.add_filter(ProjectionFilter::SecretsRedacted);
        }
        if built.has_truncation() {
            coverage.add_filter(ProjectionFilter::PayloadBounded);
            partial = true;
        }
        blocks.push(built);
    }

    // Never expose raw private `thinking`. Emit ReasoningSummary only when an
    // explicitly authorized `reasoning_summary` field is present.
    if let Some(summary_raw) = obj
        .get("reasoning_summary")
        .or_else(|| obj.get("reasoningSummary"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    {
        let mut bounded = build_bounded_payload(
            summary_raw,
            PayloadFormat::Text,
            MAX_REASONING_SUMMARY_BYTES,
            false,
        );
        if has_upstream_redaction(summary_raw) {
            bounded.metadata.redacted = true;
        }
        if bounded.metadata.redacted {
            coverage.add_filter(ProjectionFilter::SecretsRedacted);
        }
        if bounded.metadata.truncated {
            coverage.add_filter(ProjectionFilter::PayloadBounded);
        }
        let block_id = scoped_block_id(&message_id, blocks.len());
        blocks.push(CanonicalMessageBlock::ReasoningSummary {
            block_id,
            summary: bounded,
            authorization_source: "agy_reasoning_summary".to_string(),
        });
    } else if obj.get("thinking").is_some() {
        coverage.filtered_records = coverage.filtered_records.saturating_add(1);
        coverage.add_filter(ProjectionFilter::HiddenReasoningFiltered);
    }

    // Tool calls with real names and bounded redacted typed inputs.
    if let Some(calls) = obj
        .get("tool_calls")
        .or_else(|| obj.get("toolCalls"))
        .and_then(Value::as_array)
    {
        for call in calls {
            let block_id = scoped_block_id(&message_id, blocks.len());
            if let Some(call_obj) = call.as_object() {
                let name = call_obj
                    .get("name")
                    .or_else(|| {
                        call_obj
                            .get("function")
                            .and_then(Value::as_object)
                            .and_then(|f| f.get("name"))
                    })
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if let Some(name) = name {
                    let call_ref = call_obj
                        .get("id")
                        .or_else(|| call_obj.get("call_id"))
                        .or_else(|| call_obj.get("tool_call_id"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    let raw_input = call_obj
                        .get("arguments")
                        .or_else(|| call_obj.get("input"))
                        .or_else(|| call_obj.get("args"))
                        .or_else(|| {
                            call_obj
                                .get("function")
                                .and_then(Value::as_object)
                                .and_then(|f| f.get("arguments"))
                        });
                    let input = raw_input.and_then(|val| match val {
                        Value::String(s) if !s.is_empty() => {
                            let fmt = if serde_json::from_str::<Value>(s).is_ok() {
                                PayloadFormat::Json
                            } else {
                                PayloadFormat::Text
                            };
                            let mut bounded =
                                build_bounded_payload(s, fmt, MAX_TOOL_INPUT_BYTES, false);
                            if has_upstream_redaction(s) {
                                bounded.metadata.redacted = true;
                            }
                            Some(bounded)
                        }
                        Value::Object(_) | Value::Array(_) => {
                            serde_json::to_string_pretty(val).ok().map(|s| {
                                let mut bounded = build_bounded_payload(
                                    &s,
                                    PayloadFormat::Json,
                                    MAX_TOOL_INPUT_BYTES,
                                    false,
                                );
                                if has_upstream_redaction(&s) {
                                    bounded.metadata.redacted = true;
                                }
                                bounded
                            })
                        }
                        _ => None,
                    });
                    if input.as_ref().is_some_and(|p| p.metadata.redacted) {
                        coverage.add_filter(ProjectionFilter::SecretsRedacted);
                    }
                    if input.as_ref().is_some_and(|p| p.metadata.truncated) {
                        coverage.add_filter(ProjectionFilter::PayloadBounded);
                    }
                    let summary = input.as_ref().map(|p| build_safe_summary(&p.content).0);
                    blocks.push(CanonicalMessageBlock::ToolCall {
                        block_id,
                        name: name.to_string(),
                        call_ref,
                        summary,
                        input,
                        correlation: ToolCorrelation::Unknown,
                        outcome: ToolOutcome::Unknown,
                    });
                } else {
                    coverage.unknown_records = coverage.unknown_records.saturating_add(1);
                    blocks.push(CanonicalMessageBlock::Unknown {
                        block_id,
                        native_kind: "tool_call_without_name".to_string(),
                        safe_summary: None,
                        source_ref: Some(rec.record_ref.clone()),
                    });
                }
            }
        }
    }

    // Tool result block with explicit native outcome only (never inferred).
    if let Some(result_val) = obj
        .get("tool_result")
        .or_else(|| obj.get("toolResult"))
        .or_else(|| obj.get("result"))
    {
        let raw_text = match result_val {
            Value::String(s) if !s.is_empty() => Some(s.clone()),
            Value::Object(m) => m
                .get("output")
                .or_else(|| m.get("content"))
                .or_else(|| m.get("text"))
                .and_then(Value::as_str)
                .map(str::to_string),
            _ => None,
        };
        let output = raw_text.map(|raw| {
            let mut bounded =
                build_bounded_payload(&raw, PayloadFormat::Text, MAX_TOOL_OUTPUT_BYTES, false);
            if has_upstream_redaction(&raw) {
                bounded.metadata.redacted = true;
            }
            if bounded.metadata.redacted {
                coverage.add_filter(ProjectionFilter::SecretsRedacted);
            }
            if bounded.metadata.truncated {
                coverage.add_filter(ProjectionFilter::PayloadBounded);
            }
            bounded
        });
        let call_ref = obj
            .get("tool_call_id")
            .or_else(|| obj.get("call_id"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let outcome = agy_tool_outcome(&obj, result_val);
        if output.is_some() || call_ref.is_some() {
            let block_id = scoped_block_id(&message_id, blocks.len());
            blocks.push(CanonicalMessageBlock::ToolResult {
                block_id,
                call_ref,
                tool_name: None,
                output,
                outcome,
                correlation: ToolCorrelation::Unknown,
            });
        }
    }

    // Safe attachment/file/image metadata (never raw base64 or credentials).
    for key in ["attachments", "files", "images"] {
        if let Some(items) = obj.get(key).and_then(Value::as_array) {
            for att in items {
                let Some(att_obj) = att.as_object() else {
                    continue;
                };
                let block_id = scoped_block_id(&message_id, blocks.len());
                let native_kind = att_obj
                    .get("type")
                    .or_else(|| att_obj.get("kind"))
                    .and_then(Value::as_str)
                    .unwrap_or(key)
                    .to_string();
                let attachment_kind = if key == "images" || native_kind.contains("image") {
                    AttachmentKind::Image
                } else {
                    AttachmentKind::File
                };
                let raw_ref = att_obj
                    .get("url")
                    .or_else(|| att_obj.get("path"))
                    .or_else(|| att_obj.get("ref"))
                    .and_then(Value::as_str);
                blocks.push(CanonicalMessageBlock::Attachment {
                    block_id,
                    attachment_kind,
                    native_kind,
                    name: att_obj
                        .get("name")
                        .or_else(|| att_obj.get("filename"))
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    media_type: att_obj
                        .get("media_type")
                        .or_else(|| att_obj.get("mime_type"))
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    safe_ref: raw_ref.and_then(sanitize_safe_ref),
                    byte_size: att_obj.get("byte_size").and_then(Value::as_u64),
                    summary: None,
                });
            }
        }
    }

    if blocks.is_empty() {
        let block_id = scoped_block_id(&message_id, 0);
        if let Some(status) = obj.get("status").and_then(Value::as_str) {
            blocks.push(CanonicalMessageBlock::RuntimeStatus {
                block_id,
                category: RuntimeStatusCategory::Runtime,
                native_name: record_type.to_string(),
                summary: Some(build_safe_summary(status).0),
            });
        } else {
            coverage.unknown_records = coverage.unknown_records.saturating_add(1);
            blocks.push(CanonicalMessageBlock::Unknown {
                block_id,
                native_kind: format!("{source}:{record_type}"),
                safe_summary: {
                    let mut keys: Vec<&str> = obj.keys().map(String::as_str).collect();
                    keys.sort_unstable();
                    Some(build_safe_summary(&format!("keys: {}", keys.join(", "))).0)
                },
                source_ref: Some(rec.record_ref.clone()),
            });
        }
    }

    (
        CanonicalMessageRecord {
            message_id,
            identity_provenance,
            revision: 1,
            source_order,
            source_offset: Some(rec.offset),
            created_at,
            role,
            actor,
            parent_ref,
            subagent_ref,
            is_sidechain,
            turn_ref,
            native_item_ref,
            blocks,
        },
        partial,
    )
}

fn has_upstream_redaction(s: &str) -> bool {
    s.contains("[REDACTED]") || s.contains("[REDACTED_JWT]")
}

fn map_agy_role_actor(
    source: &str,
    record_type: &str,
    is_sidechain: bool,
) -> (MessageRole, MessageActor) {
    let s = source.trim().to_ascii_uppercase();
    let t = record_type.trim().to_ascii_uppercase();
    match s.as_str() {
        "USER" | "USER_EXPLICIT" | "HUMAN" => (MessageRole::User, MessageActor::Human),
        "SUBAGENT" => (MessageRole::Assistant, MessageActor::Subagent),
        "MODEL" | "ASSISTANT" | "AGENT" => (
            MessageRole::Assistant,
            if is_sidechain {
                MessageActor::Subagent
            } else {
                MessageActor::Agent
            },
        ),
        "SYSTEM" => (MessageRole::System, MessageActor::System),
        "TOOL" => (
            MessageRole::Tool,
            if is_sidechain {
                MessageActor::Subagent
            } else {
                MessageActor::Agent
            },
        ),
        _ => match t.as_str() {
            "USER_INPUT" => (MessageRole::User, MessageActor::Human),
            "PLANNER_RESPONSE" | "ASSISTANT_RESPONSE" => (
                MessageRole::Assistant,
                if is_sidechain {
                    MessageActor::Subagent
                } else {
                    MessageActor::Agent
                },
            ),
            "TOOL_RESULT" | "TOOL_RESPONSE" => (MessageRole::Tool, MessageActor::Agent),
            "SYSTEM_MESSAGE" => (MessageRole::System, MessageActor::System),
            _ => (MessageRole::Unknown, MessageActor::Unknown),
        },
    }
}

fn agy_tool_outcome(obj: &serde_json::Map<String, Value>, result_val: &Value) -> ToolOutcome {
    let explicit_err = result_val
        .as_object()
        .and_then(|m| m.get("is_error"))
        .or_else(|| obj.get("is_error"))
        .and_then(Value::as_bool);
    if let Some(is_error) = explicit_err {
        return if is_error {
            ToolOutcome::Error
        } else {
            ToolOutcome::Success
        };
    }
    let status = result_val
        .as_object()
        .and_then(|m| m.get("status"))
        .or_else(|| obj.get("status"))
        .and_then(Value::as_str);
    match status.map(str::to_ascii_lowercase) {
        Some(ref s) if matches!(s.as_str(), "error" | "failed" | "failure") => ToolOutcome::Error,
        Some(ref s) if matches!(s.as_str(), "ok" | "success" | "succeeded" | "completed") => {
            ToolOutcome::Success
        }
        _ => ToolOutcome::Unknown,
    }
}

/// Explicit empty `Pending` canonical baseline for a live AGY conversation
/// whose transcript JSONL has not materialized yet.
pub fn empty_live_canonical_messages(
    conversation: &ConversationRef,
    cwd: Option<String>,
) -> CanonicalMessageSnapshot {
    empty_live_canonical_snapshot(conversation, &conversation.scope.provider_id, cwd)
}

/// Utility helper for current UNIX timestamp in ms (used by tests & providers).
pub(crate) fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_scope(scope_id: &str) -> HistoryScope {
        HistoryScope {
            agent_id: "agent-1".to_string(),
            provider_id: "agy".to_string(),
            storage_scope_id: scope_id.to_string(),
        }
    }

    fn write_transcript(root: &Path, conv_id: &str, filename: &str, lines: &[&str]) {
        let dir = root
            .join("brain")
            .join(conv_id)
            .join(".system_generated")
            .join("logs");
        fs::create_dir_all(&dir).unwrap();
        let body = format!("{}\n", lines.join("\n"));
        fs::write(dir.join(filename), body).unwrap();
    }

    #[test]
    fn lists_and_reads_multiple_conversations_without_cli_binary() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("antigravity-cli");
        fs::create_dir_all(&root).unwrap();

        let id1 = "11111111-2222-3333-4444-555555555555";
        let id2 = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";

        write_transcript(
            &root,
            id1,
            "transcript.jsonl",
            &[
                r#"{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","created_at":"2026-12-16T01:00:00Z","content":"Hello AGY"}"#,
                r#"{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","created_at":"2026-12-16T01:00:05Z","content":"Hi there","tool_calls":[{"id":"c1","name":"read_file"}]}"#,
            ],
        );
        write_transcript(
            &root,
            id2,
            "transcript_full.jsonl",
            &[
                r#"{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","created_at":"2026-12-16T02:00:00Z","content":"Second chat"}"#,
            ],
        );

        let scope = test_scope("scope-1");
        let snap = list_conversations_in_root(&scope, &root, None).unwrap();
        assert_eq!(snap.items.len(), 2);
        // Local brain scan is honestly Partial, never falsely Complete.
        assert_eq!(snap.completeness, Completeness::Partial);

        let msg_snap = read_messages_in_root(
            &ConversationRef {
                scope,
                provider_conversation_id: id1.to_string(),
            },
            &root,
        )
        .unwrap();
        assert_eq!(msg_snap.items.len(), 2);
        assert_eq!(msg_snap.items[0].kind, MessageKind::User);
        assert_eq!(msg_snap.items[1].kind, MessageKind::Assistant);
        assert!(matches!(
            &msg_snap.items[1].blocks[0],
            MessageBlock::Text { text } if text == "Hi there"
        ));
        assert!(matches!(
            &msg_snap.items[1].blocks[1],
            MessageBlock::ToolCall { name, native_reference }
                if name == "read_file" && native_reference.as_deref() == Some("c1")
        ));
        // Never falsely Complete from filename/EOF alone.
        assert_eq!(msg_snap.completeness, Completeness::Unknown);
    }

    #[test]
    fn rejects_malformed_id_symlink_root_and_credential_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("antigravity-cli");
        fs::create_dir_all(&root).unwrap();
        let scope = test_scope("scope-1");

        // Malformed / truncated ID denied.
        assert_eq!(
            read_messages_in_root(
                &ConversationRef {
                    scope: scope.clone(),
                    provider_conversation_id: "../etc/passwd".to_string(),
                },
                &root,
            )
            .err(),
            Some(Refusal::InvalidArgument)
        );

        // Symlinked root denied.
        #[cfg(unix)]
        {
            let link = dir.path().join("symlink-root");
            std::os::unix::fs::symlink(&root, &link).unwrap();
            assert_eq!(
                list_conversations_in_root(&scope, &link, None).err(),
                Some(Refusal::Forbidden)
            );
        }
    }

    #[test]
    fn prefers_full_over_standard_and_reports_partial_on_truncated_fields() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("antigravity-cli");
        fs::create_dir_all(&root).unwrap();
        let id = "11111111-2222-3333-4444-555555555555";
        write_transcript(
            &root,
            id,
            "transcript.jsonl",
            &[
                r#"{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","content":"compact","truncated_fields":["content"]}"#,
            ],
        );
        write_transcript(
            &root,
            id,
            "transcript_full.jsonl",
            &[
                r#"{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","content":"full text"}"#,
            ],
        );

        let scope = test_scope("scope-1");
        let snap = read_messages_in_root(
            &ConversationRef {
                scope: scope.clone(),
                provider_conversation_id: id.to_string(),
            },
            &root,
        )
        .unwrap();
        // Should pick Full, NOT concatenate Standard + Full.
        assert_eq!(snap.items.len(), 1);
        assert!(matches!(
            &snap.items[0].blocks[0],
            MessageBlock::Text { text } if text == "full text"
        ));

        // When only Standard with truncated_fields exists -> Completeness::Partial.
        let id2 = "22222222-2222-3333-4444-555555555555";
        write_transcript(
            &root,
            id2,
            "transcript.jsonl",
            &[
                r#"{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","content":"compact","truncated_fields":["content"]}"#,
            ],
        );
        let snap2 = read_messages_in_root(
            &ConversationRef {
                scope,
                provider_conversation_id: id2.to_string(),
            },
            &root,
        )
        .unwrap();
        assert_eq!(snap2.completeness, Completeness::Partial);
    }
}
