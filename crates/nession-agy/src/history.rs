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

use chrono::{DateTime, Local, LocalResult, NaiveDateTime, TimeZone, Utc};
use nession_coding_agent::read_model::{
    build_bounded_payload, build_safe_summary, build_text_block, correlate_tool_blocks,
    preview_of_record as canonical_preview_of_record, sanitize_safe_ref, scoped_block_id,
    scoped_message_id_native, scoped_message_id_step, scoped_message_id_synthetic, AttachmentKind,
    ConversationSource, ConversationSummary as CanonicalConversationSummary, Coverage,
    IdentityProvenance, MessageActor, MessageBlock as CanonicalMessageBlock,
    MessageRecord as CanonicalMessageRecord, MessageRole, ObservedBinding, PayloadFormat,
    ProjectionFilter, ReadLimits, RuntimeStatusCategory, TextFormat, ToolCorrelation, ToolOutcome,
    TurnRef, TurnRefProvenance, MAX_PREVIEW_CHARS, MAX_REASONING_SUMMARY_BYTES,
    MAX_TEXT_BLOCK_BYTES, MAX_TOOL_INPUT_BYTES, MAX_TOOL_OUTPUT_BYTES,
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
    read_auxiliary_history_jsonl, read_conversation_metadata_cache, IndexCompleteness,
    ParsedConversationList,
};
use crate::projection::select_preferred_transcript;
use crate::security::{
    is_forbidden_credential_path, is_full_conversation_id, redact_secrets, resolve_contained_path,
    validate_app_data_root,
};
use crate::transcript::{
    discover_transcripts_in_root, peek_transcript_summary_hints, read_transcript_page,
    read_transcript_record_bounded, TranscriptPageRead, TranscriptRecordBoundedRead,
    RECORD_PAGE_CEILING, RECORD_SEMANTIC_PARSE_CEILING,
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
    last_message_preview: Option<String>,
    fingerprint: String,
    from_cli: bool,
    from_brain: bool,
    has_exact_updated_at: bool,
}

#[derive(Debug, Default)]
struct PositionalPairingState {
    pending_call_refs: VecDeque<String>,
}

#[derive(Debug, Default)]
struct ConversationMetadataBundle {
    title: Option<String>,
    cwd: Option<String>,
    created_at: Option<DateTime<Utc>>,
    updated_at: Option<DateTime<Utc>>,
    preview: Option<String>,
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
            merge_title(&mut entry.title, item.title.clone());
            if entry.cwd.is_none() {
                entry.cwd = item.workspace.clone();
            }
            if let Some(raw_mod) = item.modified_display.as_deref() {
                if let Some(dt) = parse_modified_timestamp(raw_mod) {
                    if entry.last_activity_at.is_none() {
                        entry.last_activity_at = Some(dt);
                    }
                    if parse_rfc3339(raw_mod).is_some() {
                        entry.has_exact_updated_at = true;
                    }
                }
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

    // 2. Auxiliary `cache/conversation_metadata.json` (#5769).
    //    Owner decision 2=B: retain `is_internal: true` conversations.
    if validated_root.is_dir() {
        let metadata_cache = read_conversation_metadata_cache(&validated_root);
        for (conv_id, meta) in metadata_cache {
            if !is_full_conversation_id(&conv_id) {
                continue;
            }
            if !entries.contains_key(&conv_id) && entries.len() >= MAX_HISTORY_CONVERSATIONS {
                truncated = true;
                continue;
            }
            let was_new = !entries.contains_key(&conv_id);
            if was_new {
                used_auxiliary_or_brain = true;
            }
            let entry = entries.entry(conv_id).or_default();
            merge_title(&mut entry.title, meta.title.clone());
            if entry.cwd.is_none() {
                entry.cwd = meta.cwd.clone();
            }
            if let Some(created_raw) = meta.created_at.as_deref() {
                if let Some(dt) = parse_modified_timestamp(created_raw) {
                    if entry.created_at.is_none_or(|prev| dt < prev) {
                        entry.created_at = Some(dt);
                    }
                }
            }
            if let Some(updated_raw) = meta.updated_at.as_deref() {
                if let Some(dt) = parse_modified_timestamp(updated_raw) {
                    let is_exact = parse_rfc3339(updated_raw).is_some();
                    if is_exact && !entry.has_exact_updated_at {
                        entry.last_activity_at = Some(dt);
                        entry.has_exact_updated_at = true;
                    } else if entry.last_activity_at.is_none_or(|prev| dt > prev) {
                        entry.last_activity_at = Some(dt);
                        if is_exact {
                            entry.has_exact_updated_at = true;
                        }
                    }
                }
            }
            if entry.last_message_preview.is_none() {
                entry.last_message_preview = meta.preview.clone();
            }
            entry.fingerprint.push_str("|meta:");
            entry
                .fingerprint
                .push_str(meta.updated_at.as_deref().unwrap_or_default());
            entry.fingerprint.push(':');
            entry
                .fingerprint
                .push_str(meta.title.as_deref().unwrap_or_default());
            entry.fingerprint.push(':');
            entry
                .fingerprint
                .push_str(meta.preview.as_deref().unwrap_or_default());
            entry.fingerprint.push(':');
            entry
                .fingerprint
                .push_str(meta.cwd.as_deref().unwrap_or_default());
            entry.fingerprint.push(':');
            entry
                .fingerprint
                .push_str(if meta.is_internal { "1" } else { "0" });
        }
    }

    // 3. Scan authorized `<app_data_root>/brain/<full_id>/.system_generated/logs/`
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
                        if entry.created_at.is_none() || entry.last_message_preview.is_none() {
                            let hints = peek_transcript_summary_hints(pref);
                            if entry.created_at.is_none() {
                                entry.created_at = hints
                                    .first_line
                                    .as_deref()
                                    .and_then(parse_created_at_from_line);
                            }
                            if entry.last_message_preview.is_none() {
                                entry.last_message_preview = hints
                                    .tail_lines
                                    .iter()
                                    .rev()
                                    .find_map(|line| parse_non_tool_preview_from_line(line));
                            }
                        }
                    }
                    entry.fingerprint.push_str(&fp);
                }
            }
        }
    }

    // 4. Optional auxiliary `history.jsonl` (metadata enrichment only; never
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
                merge_title(&mut entry.title, item.title);
                if entry.cwd.is_none() {
                    entry.cwd = item.workspace;
                }
                if let Some(raw_ts) = item.modified_display.as_deref() {
                    if let Some(dt) = parse_modified_timestamp(raw_ts) {
                        if entry.created_at.is_none_or(|prev| dt < prev) {
                            entry.created_at = Some(dt);
                        }
                        if entry.last_activity_at.is_none() {
                            entry.last_activity_at = Some(dt);
                        }
                    }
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
            last_message_preview: entry.last_message_preview,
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
    let mut pairing = PositionalPairingState::default();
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
                    let bounded_raw = resolve_record_raw(preferred, &rec)?;
                    let (record, rec_partial) = normalize_raw_record(
                        &transcript.generation,
                        &rec,
                        bounded_raw.as_deref(),
                        &mut pairing,
                    );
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

    let meta = extract_conversation_metadata_for_id(&validated_root, conv_id);
    let created_at = match (first_created_at, meta.created_at) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    };
    let file_mtime = fs::metadata(&preferred.canonical_path)
        .ok()
        .and_then(|m| m.modified().ok())
        .map(DateTime::<Utc>::from);
    let base_last = last_created_at.or(file_mtime);
    let last_activity_at = match (base_last, meta.updated_at) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    };

    // Generation binds resource_id, file generation, size_bytes, and item count.
    let mut gen_hasher = Sha256::new();
    gen_hasher.update(preferred.meta.resource_id.as_bytes());
    gen_hasher.update(b":");
    gen_hasher.update(preferred.meta.generation.as_bytes());
    gen_hasher.update(b":");
    gen_hasher.update(preferred.meta.size_bytes.to_le_bytes());
    gen_hasher.update(items.len().to_le_bytes());
    let generation = format!("{:x}", gen_hasher.finalize());

    let last_message_preview = items
        .iter()
        .rev()
        .filter(|r| matches!(r.kind, MessageKind::User | MessageKind::Assistant))
        .find_map(preview_of_record)
        .or(meta.preview);

    let summary = ConversationSummary {
        conversation_ref: conversation.clone(),
        title: meta.title,
        cwd: meta.cwd,
        created_at,
        last_activity_at,
        last_message_preview,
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
    raw_override: Option<&str>,
    pairing: &mut PositionalPairingState,
) -> (MessageRecord, bool) {
    let item_id = format!("{generation}:{}", rec.offset);

    let Some(raw_text) = raw_override else {
        pairing.pending_call_refs.clear();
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
        pairing.pending_call_refs.clear();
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
    let s_upper = source.trim().to_ascii_uppercase();
    let t_upper = record_type.trim().to_ascii_uppercase();
    let is_generic_tool = s_upper == "MODEL" && t_upper == "GENERIC";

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

    let step_index = obj
        .get("step_index")
        .or_else(|| obj.get("stepIndex"))
        .and_then(Value::as_u64);

    let native_item_ref = step_index
        .map(|idx| format!("step:{idx}"))
        .or_else(|| Some(item_id.clone()));

    let mut partial = rec.parse_diagnostic.is_some();
    if obj
        .get("truncated_fields")
        .or_else(|| obj.get("truncatedFields"))
        .and_then(Value::as_array)
        .is_some_and(|arr| !arr.is_empty())
    {
        partial = true;
    }

    let mut blocks = Vec::new();

    if t_upper == "USER_INPUT" {
        pairing.pending_call_refs.clear();
        if let Some(text) = extract_text_field(&obj, &["content", "text", "message"]) {
            let (cleaned, _absorbed) = extract_agy_user_input(&text);
            if !cleaned.is_empty() {
                blocks.push(MessageBlock::Text {
                    text: redact_secrets(&cleaned),
                });
            }
        }
    } else if t_upper == "SYSTEM_MESSAGE" {
        pairing.pending_call_refs.clear();
        if let Some(text) = extract_text_field(&obj, &["content", "text", "message"]) {
            let cleaned = strip_outer_system_message_wrapper(&text);
            if !cleaned.is_empty() {
                blocks.push(MessageBlock::Text {
                    text: redact_secrets(&cleaned),
                });
            }
        }
    } else if t_upper == "CHECKPOINT" {
        pairing.pending_call_refs.clear();
        blocks.push(MessageBlock::Unknown {
            native_kind: "CHECKPOINT".to_string(),
        });
    } else if t_upper == "ERROR_MESSAGE" {
        pairing.pending_call_refs.clear();
        let summary = format_error_message_summary(&obj);
        blocks.push(MessageBlock::Unknown {
            native_kind: format!("ERROR_MESSAGE:{summary}"),
        });
    } else if is_generic_tool {
        let call_ref = obj
            .get("tool_call_id")
            .or_else(|| obj.get("call_id"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| pairing.pending_call_refs.pop_front());
        let output = combine_generic_tool_output(&obj).map(|s| redact_secrets(&s));
        blocks.push(MessageBlock::ToolResult {
            text: output,
            native_reference: call_ref,
        });
    } else {
        if t_upper == "PLANNER_RESPONSE" {
            pairing.pending_call_refs.clear();
        }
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
            for (idx, call) in calls.iter().enumerate() {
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
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                            .or_else(|| {
                                (t_upper == "PLANNER_RESPONSE")
                                    .then(|| positional_call_ref(step_index, rec.offset, idx))
                            });
                        if t_upper == "PLANNER_RESPONSE" {
                            if let Some(ref cref) = native_reference {
                                pairing.pending_call_refs.push_back(cref.clone());
                            }
                        }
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

        if t_upper != "PLANNER_RESPONSE" && t_upper != "ASSISTANT_RESPONSE" {
            pairing.pending_call_refs.clear();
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
    match (s.as_str(), t.as_str()) {
        ("MODEL", "GENERIC") | (_, "TOOL_RESULT" | "TOOL_RESPONSE") => MessageKind::Tool,
        ("USER" | "USER_EXPLICIT" | "HUMAN", _) | (_, "USER_INPUT") => MessageKind::User,
        ("MODEL" | "ASSISTANT" | "AGENT", _) | (_, "PLANNER_RESPONSE" | "ASSISTANT_RESPONSE") => {
            MessageKind::Assistant
        }
        ("SYSTEM", _) | (_, "SYSTEM_MESSAGE" | "CHECKPOINT" | "ERROR_MESSAGE") => {
            MessageKind::System
        }
        ("TOOL", _) => MessageKind::Tool,
        _ => MessageKind::Unknown,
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
    parse_modified_timestamp_with_tz(raw, &Local)
}

fn parse_modified_timestamp_with_tz<Tz: TimeZone>(raw: &str, tz: &Tz) -> Option<DateTime<Utc>> {
    let trimmed = raw.trim();
    if let Some(dt) = parse_rfc3339(trimmed) {
        return Some(dt);
    }
    for fmt in ["%Y-%m-%d %H:%M", "%Y-%m-%d %H:%M:%S"] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(trimmed, fmt) {
            return parse_naive_local_to_utc(naive, tz);
        }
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

fn parse_naive_local_to_utc<Tz: TimeZone>(naive: NaiveDateTime, tz: &Tz) -> Option<DateTime<Utc>> {
    match tz.from_local_datetime(&naive) {
        LocalResult::Single(dt) => Some(dt.with_timezone(&Utc)),
        LocalResult::Ambiguous(earliest, _) => Some(earliest.with_timezone(&Utc)),
        LocalResult::None => tz
            .from_local_datetime(&(naive + chrono::Duration::hours(1)))
            .earliest()
            .map(|dt| dt.with_timezone(&Utc))
            .or_else(|| Some(DateTime::from_naive_utc_and_offset(naive, Utc))),
    }
}

fn is_placeholder_title(s: &str) -> bool {
    let trimmed = s.trim();
    trimmed.is_empty() || trimmed.eq_ignore_ascii_case("(untitled)")
}

fn merge_title(current: &mut Option<String>, candidate: Option<String>) {
    let Some(cand) = candidate else {
        return;
    };
    if !is_placeholder_title(&cand) {
        if current.as_deref().is_none_or(is_placeholder_title) {
            *current = Some(cand);
        }
    } else if current.is_none() {
        *current = Some(cand);
    }
}

fn extract_conversation_metadata_for_id(
    validated_root: &Path,
    conv_id: &str,
) -> ConversationMetadataBundle {
    let mut bundle = ConversationMetadataBundle::default();
    if !validated_root.is_dir() {
        return bundle;
    }
    let cache = read_conversation_metadata_cache(validated_root);
    if let Some(meta) = cache.get(conv_id) {
        merge_title(&mut bundle.title, meta.title.clone());
        if bundle.cwd.is_none() {
            bundle.cwd = meta.cwd.clone();
        }
        bundle.created_at = meta
            .created_at
            .as_deref()
            .and_then(parse_modified_timestamp);
        bundle.updated_at = meta
            .updated_at
            .as_deref()
            .and_then(parse_modified_timestamp);
        bundle.preview = meta.preview.clone();
    }

    let aux = read_auxiliary_history_jsonl(validated_root, MAX_HISTORY_CONVERSATIONS);
    for item in aux {
        if item.conversation_id != conv_id || !item.id_complete {
            continue;
        }
        merge_title(&mut bundle.title, item.title);
        if bundle.cwd.is_none() {
            bundle.cwd = item.workspace;
        }
        if let Some(raw_ts) = item.modified_display.as_deref() {
            if let Some(dt) = parse_modified_timestamp(raw_ts) {
                if bundle.created_at.is_none_or(|prev| dt < prev) {
                    bundle.created_at = Some(dt);
                }
                if bundle.updated_at.is_none() {
                    bundle.updated_at = Some(dt);
                }
            }
        }
    }

    bundle
}

fn parse_created_at_from_line(raw_line: &str) -> Option<DateTime<Utc>> {
    let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(raw_line) else {
        return None;
    };
    obj.get("created_at")
        .or_else(|| obj.get("createdAt"))
        .or_else(|| obj.get("timestamp"))
        .and_then(Value::as_str)
        .and_then(parse_rfc3339)
}

fn parse_non_tool_preview_from_line(raw_line: &str) -> Option<String> {
    let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(raw_line) else {
        return None;
    };
    let source = obj
        .get("source")
        .or_else(|| obj.get("role"))
        .and_then(Value::as_str)
        .unwrap_or("UNKNOWN");
    let record_type = obj.get("type").and_then(Value::as_str).unwrap_or("UNKNOWN");
    let (role, _) = map_agy_role_actor(source, record_type, false);
    if !matches!(role, MessageRole::User | MessageRole::Assistant) {
        return None;
    }
    let raw_text = extract_text_field(&obj, &["content", "text", "message"])?;
    let cleaned = if record_type.trim().eq_ignore_ascii_case("USER_INPUT") {
        extract_agy_user_input(&raw_text).0
    } else {
        raw_text
    };
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    let redacted = redact_secrets(trimmed);
    let preview: String = redacted.chars().take(MAX_PREVIEW_CHARS).collect();
    (!preview.is_empty()).then_some(preview)
}

fn resolve_record_raw(
    preferred: &crate::transcript::ResolvedTranscript,
    rec: &crate::transcript::AgyRawTranscriptRecord,
) -> Result<Option<String>, Refusal> {
    if let Some(inline) = rec.raw.clone() {
        return Ok(Some(inline));
    }
    let ceiling_u64 = u64::try_from(RECORD_SEMANTIC_PARSE_CEILING).unwrap_or(u64::MAX);
    if rec.size_bytes > ceiling_u64 {
        return Ok(None);
    }
    match read_transcript_record_bounded(preferred, &rec.record_ref, RECORD_SEMANTIC_PARSE_CEILING)
    {
        TranscriptRecordBoundedRead::Ready { raw, .. } => Ok(Some(raw)),
        TranscriptRecordBoundedRead::ExceedsLimit { .. } => Ok(None),
        TranscriptRecordBoundedRead::StaleRecordRef { .. } => Err(Refusal::StaleCursor),
        TranscriptRecordBoundedRead::Error(_) => Ok(None),
    }
}

fn positional_call_ref(step_index: Option<u64>, offset: u64, idx: usize) -> String {
    match step_index {
        Some(step) => format!("agy:step:{step}:tc:{idx}"),
        None => format!("agy:off:{offset}:tc:{idx}"),
    }
}

fn canonical_non_tool_preview(record: &CanonicalMessageRecord) -> Option<String> {
    if !matches!(record.role, MessageRole::User | MessageRole::Assistant) {
        return None;
    }
    canonical_preview_of_record(record)
}

fn find_tag_range_ci(
    input: &str,
    open_tag: &str,
    close_tag: &str,
) -> Option<(usize, usize, usize, usize)> {
    let lower = input.to_ascii_lowercase();
    let open_lower = open_tag.to_ascii_lowercase();
    let close_lower = close_tag.to_ascii_lowercase();
    let start = lower.find(&open_lower)?;
    let inner_start = start + open_tag.len();
    let close_rel = lower.get(inner_start..)?.find(&close_lower)?;
    let inner_end = inner_start + close_rel;
    let end = inner_end + close_tag.len();
    Some((start, inner_start, inner_end, end))
}

fn strip_all_tag_blocks_ci(input: &str, open_tag: &str, close_tag: &str) -> (String, bool) {
    let mut current = input.to_string();
    let mut removed = false;
    while let Some((start, _, _, end)) = find_tag_range_ci(&current, open_tag, close_tag) {
        current.replace_range(start..end, "");
        removed = true;
    }
    (current, removed)
}

/// Extract `<USER_REQUEST>...</USER_REQUEST>` bodies and absorb
/// `<ADDITIONAL_METADATA>` / `<USER_SETTINGS_CHANGE>` wrappers (#5769 SC-03).
/// Returns `(extracted_text, absorbed_metadata)`.
fn extract_agy_user_input(raw: &str) -> (String, bool) {
    let mut segments = Vec::new();
    let mut remainder = String::new();
    let mut rest = raw;
    let mut found_request = false;

    while let Some((start, inner_start, inner_end, end)) =
        find_tag_range_ci(rest, "<USER_REQUEST>", "</USER_REQUEST>")
    {
        found_request = true;
        if let Some(before) = rest.get(..start) {
            remainder.push_str(before);
        }
        if let Some(inner) = rest.get(inner_start..inner_end) {
            let trimmed = inner.trim();
            if !trimmed.is_empty() {
                segments.push(trimmed.to_string());
            }
        }
        rest = rest.get(end..).unwrap_or_default();
    }

    if found_request {
        remainder.push_str(rest);
        let lower_rem = remainder.to_ascii_lowercase();
        let absorbed = !remainder.trim().is_empty()
            || lower_rem.contains("<additional_metadata>")
            || lower_rem.contains("<user_settings_change>");
        return (segments.join("\n\n"), absorbed);
    }

    // No complete <USER_REQUEST> wrapper: strip known metadata tags if present,
    // otherwise return raw input verbatim.
    let (after_meta, removed_meta) =
        strip_all_tag_blocks_ci(raw, "<ADDITIONAL_METADATA>", "</ADDITIONAL_METADATA>");
    let (after_settings, removed_settings) = strip_all_tag_blocks_ci(
        &after_meta,
        "<USER_SETTINGS_CHANGE>",
        "</USER_SETTINGS_CHANGE>",
    );
    if removed_meta || removed_settings {
        (after_settings.trim().to_string(), true)
    } else {
        (raw.to_string(), false)
    }
}

/// Strip outer `<SYSTEM_MESSAGE>...</SYSTEM_MESSAGE>` wrapper tags while
/// keeping full inner text (owner decision `1=B`, #5769 SC-04).
fn strip_outer_system_message_wrapper(raw: &str) -> String {
    let trimmed = raw.trim();
    const OPEN: &str = "<SYSTEM_MESSAGE>";
    const CLOSE: &str = "</SYSTEM_MESSAGE>";
    if trimmed.len() >= OPEN.len() + CLOSE.len() {
        let head_ok = trimmed
            .get(..OPEN.len())
            .is_some_and(|h| h.eq_ignore_ascii_case(OPEN));
        let tail_start = trimmed.len().saturating_sub(CLOSE.len());
        let tail_ok = trimmed
            .get(tail_start..)
            .is_some_and(|t| t.eq_ignore_ascii_case(CLOSE));
        if head_ok && tail_ok {
            if let Some(inner) = trimmed.get(OPEN.len()..tail_start) {
                return inner.trim().to_string();
            }
        }
    }
    raw.to_string()
}

fn strip_agy_generic_timestamp_lines(raw: &str) -> String {
    let mut kept = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("created at:") || lower.starts_with("completed at:") {
            continue;
        }
        kept.push(line);
    }
    kept.join("\n").trim().to_string()
}

fn extract_error_string(obj: &serde_json::Map<String, Value>) -> Option<String> {
    let val = obj.get("error")?;
    match val {
        Value::String(s) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        Value::Null => None,
        other => serde_json::to_string(other).ok().filter(|s| !s.is_empty()),
    }
}

fn format_error_message_summary(obj: &serde_json::Map<String, Value>) -> String {
    let error_code = obj
        .get("error_code")
        .or_else(|| obj.get("errorCode"))
        .and_then(|v| match v {
            Value::String(s) => {
                let t = s.trim();
                (!t.is_empty()).then(|| t.to_string())
            }
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        });
    let error_text = extract_error_string(obj).or_else(|| {
        extract_text_field(obj, &["content", "message"])
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    });

    match (error_code, error_text) {
        (Some(code), Some(err)) => format!("[{code}] {err}"),
        (Some(code), None) => format!("[{code}]"),
        (None, Some(err)) => err,
        (None, None) => "Error".to_string(),
    }
}

fn combine_generic_tool_output(obj: &serde_json::Map<String, Value>) -> Option<String> {
    let content_clean = extract_text_field(obj, &["content", "text", "message"])
        .map(|s| strip_agy_generic_timestamp_lines(&s))
        .filter(|s| !s.is_empty());
    let error_text = extract_error_string(obj);

    match (content_clean, error_text) {
        (Some(content), Some(err)) => {
            if content.contains(&err) {
                Some(content)
            } else {
                Some(format!("{content}\nError: {err}"))
            }
        }
        (Some(content), None) => Some(content),
        (None, Some(err)) => Some(err),
        (None, None) => None,
    }
}

fn agy_generic_tool_outcome(obj: &serde_json::Map<String, Value>) -> ToolOutcome {
    if let Some(is_error) = obj.get("is_error").and_then(Value::as_bool) {
        return if is_error {
            ToolOutcome::Error
        } else {
            ToolOutcome::Success
        };
    }
    let status = obj
        .get("status")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_uppercase());
    let exit_code = obj
        .get("exit_code")
        .or_else(|| obj.get("exitCode"))
        .and_then(Value::as_i64);
    let has_error = extract_error_string(obj).is_some();

    if matches!(
        status.as_deref(),
        Some("ERROR" | "INVALID" | "CANCELED" | "CANCELLED" | "FAILED" | "FAILURE")
    ) || has_error
        || exit_code.is_some_and(|c| c != 0)
    {
        ToolOutcome::Error
    } else if matches!(
        status.as_deref(),
        Some("DONE" | "OK" | "SUCCESS" | "SUCCEEDED" | "COMPLETED")
    ) {
        ToolOutcome::Success
    } else {
        ToolOutcome::Unknown
    }
}

/// Unwrap compact AGY `tool_calls[].args` strings that may be single- or
/// double-JSON-encoded (up to 3 layers) without failing on plain/truncated text.
fn unwrap_tool_call_input(val: &Value) -> Option<(String, PayloadFormat)> {
    let mut owned;
    let mut current = val;
    for _ in 0..3 {
        let Value::String(s) = current else {
            break;
        };
        if s.is_empty() {
            return None;
        }
        match serde_json::from_str::<Value>(s) {
            Ok(parsed @ (Value::Object(_) | Value::Array(_) | Value::String(_))) => {
                owned = parsed;
                current = &owned;
            }
            _ => {
                return Some((s.clone(), PayloadFormat::Text));
            }
        }
    }

    match current {
        Value::Object(_) | Value::Array(_) => serde_json::to_string_pretty(current)
            .ok()
            .map(|s| (s, PayloadFormat::Json)),
        Value::String(s) if !s.is_empty() => Some((s.clone(), PayloadFormat::Text)),
        _ => None,
    }
}

fn is_raw_host_path(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    if lower.starts_with("file://")
        || raw.starts_with('/')
        || raw.starts_with("~/")
        || raw.starts_with("\\\\")
    {
        return true;
    }
    let bytes = raw.as_bytes();
    bytes.first().is_some_and(u8::is_ascii_alphabetic)
        && bytes.get(1) == Some(&b':')
        && matches!(bytes.get(2), Some(b'/' | b'\\'))
}

fn safe_basename_from_path(raw: &str) -> Option<String> {
    let without_scheme = raw
        .strip_prefix("file://localhost")
        .or_else(|| raw.strip_prefix("file://"))
        .unwrap_or(raw);
    let trimmed = without_scheme.trim_end_matches(['/', '\\']);
    let last = trimmed.rsplit(['/', '\\']).next()?.trim();
    if last.is_empty() || last == "." || last == ".." || last.contains("..") {
        return None;
    }
    let (summary, _) = build_safe_summary(last);
    (!summary.is_empty()).then_some(summary)
}

/// Sanitize a media URI/path: never expose raw host filesystem paths or inline
/// `data:` URIs in `safe_ref`, returning `(safe_ref, fallback_display_name)`.
fn sanitize_media_uri(raw: &str) -> (Option<String>, Option<String>) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return (None, None);
    }
    if trimmed
        .get(..5)
        .is_some_and(|p| p.eq_ignore_ascii_case("data:"))
    {
        return (None, None);
    }
    if is_raw_host_path(trimmed) {
        return (None, safe_basename_from_path(trimmed));
    }
    (sanitize_safe_ref(trimmed), None)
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
    let mut pairing = PositionalPairingState::default();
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
                    let bounded_raw = resolve_record_raw(preferred, &rec)?;
                    let (record, rec_partial) = normalize_canonical_agy_record(
                        conv_id,
                        &transcript.generation,
                        next_order,
                        &rec,
                        bounded_raw.as_deref(),
                        &mut pairing,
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

    let meta = extract_conversation_metadata_for_id(&validated_root, conv_id);
    let created_at = match (first_created_at, meta.created_at) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    };
    let file_mtime = fs::metadata(&preferred.canonical_path)
        .ok()
        .and_then(|m| m.modified().ok())
        .map(DateTime::<Utc>::from);
    let base_last = last_created_at.or(file_mtime);
    let last_activity_at = match (base_last, meta.updated_at) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    };
    let watermark = build_watermark(&items, preferred.meta.size_bytes);
    let boundary = RetentionBoundary {
        older_history_truncated,
        newer_history_truncated,
        omitted_older_records: older_history_truncated.then_some(omitted_older_records),
        limit_reason,
    };

    let last_message_preview = items
        .iter()
        .rev()
        .find_map(canonical_non_tool_preview)
        .or(meta.preview);

    let summary = CanonicalConversationSummary {
        conversation_ref: conversation.clone(),
        source: ConversationSource {
            provider_id: conversation.scope.provider_id.clone(),
            source_kind: source_kind.to_string(),
            resource_id: Some(preferred.meta.resource_id.clone()),
            source_generation: source_generation.clone(),
        },
        title: meta.title,
        cwd: meta.cwd,
        created_at,
        last_activity_at,
        last_message_preview,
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
    raw_override: Option<&str>,
    pairing: &mut PositionalPairingState,
    coverage: &mut Coverage,
) -> (CanonicalMessageRecord, bool) {
    let synthetic_id = scoped_message_id_synthetic(conv_id, generation, rec.offset);

    let Some(raw_text) = raw_override else {
        pairing.pending_call_refs.clear();
        coverage.unreadable_records = coverage.unreadable_records.saturating_add(1);
        let block_id = scoped_block_id(&synthetic_id, 0);
        let summary_msg =
            if rec.size_bytes > u64::try_from(RECORD_SEMANTIC_PARSE_CEILING).unwrap_or(u64::MAX) {
                "record_exceeds_parse_ceiling"
            } else {
                "record_exceeds_inline_ceiling"
            };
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
                    safe_summary: Some(summary_msg.to_string()),
                    source_ref: Some(rec.record_ref.clone()),
                }],
            },
            true,
        );
    };

    let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(raw_text) else {
        pairing.pending_call_refs.clear();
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

    let step_index = obj
        .get("step_index")
        .or_else(|| obj.get("stepIndex"))
        .and_then(Value::as_u64);

    let (message_id, identity_provenance, native_item_ref) = if let Some(step) = step_index {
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
    let s_upper = source.trim().to_ascii_uppercase();
    let t_upper = record_type.trim().to_ascii_uppercase();
    let is_generic_tool = s_upper == "MODEL" && t_upper == "GENERIC";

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
    let mut partial = rec.parse_diagnostic.is_some() || !truncated_fields.is_empty();
    let content_truncated = truncated_fields
        .iter()
        .any(|f| matches!(*f, "content" | "text" | "message"));
    let thinking_truncated = truncated_fields.contains(&"thinking");
    let args_truncated = truncated_fields
        .iter()
        .any(|f| matches!(*f, "tool_calls" | "toolCalls" | "args" | "arguments"));

    let mut blocks = Vec::new();

    match t_upper.as_str() {
        "USER_INPUT" => {
            pairing.pending_call_refs.clear();
            if let Some(text) = extract_text_field(&obj, &["content", "text", "message"]) {
                let (extracted, absorbed) = extract_agy_user_input(&text);
                if absorbed {
                    coverage.add_filter(ProjectionFilter::MetadataRecordsAbsorbed);
                }
                if !extracted.is_empty() {
                    let block_id = scoped_block_id(&message_id, blocks.len());
                    let mut built = build_text_block(
                        block_id,
                        &extracted,
                        TextFormat::Markdown,
                        MAX_TEXT_BLOCK_BYTES,
                        content_truncated,
                    );
                    if has_upstream_redaction(&extracted) {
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
            }
            push_attachment_blocks(&obj, &message_id, &mut blocks);
        }
        "SYSTEM_MESSAGE" => {
            pairing.pending_call_refs.clear();
            if let Some(text) = extract_text_field(&obj, &["content", "text", "message"]) {
                // Owner decision 1=B: strip outer <SYSTEM_MESSAGE> wrapper and emit
                // full bounded, redacted System Text(Markdown).
                let stripped = strip_outer_system_message_wrapper(&text);
                if !stripped.is_empty() {
                    let block_id = scoped_block_id(&message_id, blocks.len());
                    let mut built = build_text_block(
                        block_id,
                        &stripped,
                        TextFormat::Markdown,
                        MAX_TEXT_BLOCK_BYTES,
                        content_truncated,
                    );
                    if has_upstream_redaction(&stripped) {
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
            }
        }
        "CHECKPOINT" => {
            pairing.pending_call_refs.clear();
            coverage.add_filter(ProjectionFilter::MetadataRecordsAbsorbed);
            let raw_summary = extract_text_field(&obj, &["content", "text", "message"])
                .or_else(|| {
                    obj.get("status")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
                .unwrap_or_else(|| "Checkpoint".to_string());
            let (safe_summary, redacted) = build_safe_summary(&raw_summary);
            if redacted || has_upstream_redaction(&raw_summary) {
                coverage.add_filter(ProjectionFilter::SecretsRedacted);
            }
            let block_id = scoped_block_id(&message_id, blocks.len());
            blocks.push(CanonicalMessageBlock::RuntimeStatus {
                block_id,
                category: RuntimeStatusCategory::Checkpoint,
                native_name: "CHECKPOINT".to_string(),
                summary: Some(safe_summary),
            });
        }
        "ERROR_MESSAGE" => {
            pairing.pending_call_refs.clear();
            let raw_summary = format_error_message_summary(&obj);
            let (safe_summary, redacted) = build_safe_summary(&raw_summary);
            if redacted || has_upstream_redaction(&raw_summary) {
                coverage.add_filter(ProjectionFilter::SecretsRedacted);
            }
            let block_id = scoped_block_id(&message_id, blocks.len());
            blocks.push(CanonicalMessageBlock::RuntimeStatus {
                block_id,
                category: RuntimeStatusCategory::Runtime,
                native_name: "ERROR_MESSAGE".to_string(),
                summary: Some(safe_summary),
            });
        }
        _ if is_generic_tool => {
            // Pair positionally with the immediately preceding PLANNER_RESPONSE.tool_calls[i].
            // Excess/orphan GENERIC records remain with call_ref: None.
            let call_ref = obj
                .get("tool_call_id")
                .or_else(|| obj.get("call_id"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .or_else(|| pairing.pending_call_refs.pop_front());
            let outcome = agy_generic_tool_outcome(&obj);
            let output = combine_generic_tool_output(&obj).map(|raw| {
                let mut bounded = build_bounded_payload(
                    &raw,
                    PayloadFormat::Text,
                    MAX_TOOL_OUTPUT_BYTES,
                    content_truncated,
                );
                if has_upstream_redaction(&raw) {
                    bounded.metadata.redacted = true;
                }
                if bounded.metadata.redacted {
                    coverage.add_filter(ProjectionFilter::SecretsRedacted);
                }
                if bounded.metadata.truncated {
                    coverage.add_filter(ProjectionFilter::PayloadBounded);
                    partial = true;
                }
                bounded
            });
            let block_id = scoped_block_id(&message_id, blocks.len());
            blocks.push(CanonicalMessageBlock::ToolResult {
                block_id,
                call_ref,
                tool_name: None,
                output,
                outcome,
                correlation: ToolCorrelation::Unknown,
            });
            push_attachment_blocks(&obj, &message_id, &mut blocks);
        }
        _ => {
            if t_upper == "PLANNER_RESPONSE" {
                pairing.pending_call_refs.clear();
            }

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

            // Explicit authorized `reasoning_summary` takes precedence; otherwise
            // owner decision 3=B maps `thinking` to bounded, redacted
            // ReasoningSummary (`authorization_source: "agy_thinking"`).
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
            } else if let Some(thinking_raw) = obj
                .get("thinking")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
            {
                let mut bounded = build_bounded_payload(
                    thinking_raw,
                    PayloadFormat::Text,
                    MAX_REASONING_SUMMARY_BYTES,
                    thinking_truncated,
                );
                if has_upstream_redaction(thinking_raw) {
                    bounded.metadata.redacted = true;
                }
                if bounded.metadata.redacted {
                    coverage.add_filter(ProjectionFilter::SecretsRedacted);
                }
                if bounded.metadata.truncated {
                    coverage.add_filter(ProjectionFilter::PayloadBounded);
                    partial = true;
                }
                let block_id = scoped_block_id(&message_id, blocks.len());
                blocks.push(CanonicalMessageBlock::ReasoningSummary {
                    block_id,
                    summary: bounded,
                    authorization_source: "agy_thinking".to_string(),
                });
            }

            // Tool calls with real names and bounded redacted typed inputs.
            if let Some(calls) = obj
                .get("tool_calls")
                .or_else(|| obj.get("toolCalls"))
                .and_then(Value::as_array)
            {
                for (idx, call) in calls.iter().enumerate() {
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
                                .map(str::to_string)
                                .or_else(|| {
                                    (t_upper == "PLANNER_RESPONSE")
                                        .then(|| positional_call_ref(step_index, rec.offset, idx))
                                });
                            if t_upper == "PLANNER_RESPONSE" {
                                if let Some(ref cref) = call_ref {
                                    pairing.pending_call_refs.push_back(cref.clone());
                                }
                            }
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
                            let input = raw_input.and_then(unwrap_tool_call_input).map(
                                |(serialized, fmt)| {
                                    let mut bounded = build_bounded_payload(
                                        &serialized,
                                        fmt,
                                        MAX_TOOL_INPUT_BYTES,
                                        args_truncated,
                                    );
                                    if has_upstream_redaction(&serialized) {
                                        bounded.metadata.redacted = true;
                                    }
                                    bounded
                                },
                            );
                            if input.as_ref().is_some_and(|p| p.metadata.redacted) {
                                coverage.add_filter(ProjectionFilter::SecretsRedacted);
                            }
                            if input.as_ref().is_some_and(|p| p.metadata.truncated) {
                                coverage.add_filter(ProjectionFilter::PayloadBounded);
                                partial = true;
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
                    let mut bounded = build_bounded_payload(
                        &raw,
                        PayloadFormat::Text,
                        MAX_TOOL_OUTPUT_BYTES,
                        false,
                    );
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

            push_attachment_blocks(&obj, &message_id, &mut blocks);

            if t_upper != "PLANNER_RESPONSE" && t_upper != "ASSISTANT_RESPONSE" {
                pairing.pending_call_refs.clear();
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

fn push_attachment_blocks(
    obj: &serde_json::Map<String, Value>,
    message_id: &str,
    blocks: &mut Vec<CanonicalMessageBlock>,
) {
    // Safe attachment/file/image/media metadata (never raw base64, raw host paths, or credentials).
    for key in ["attachments", "files", "images", "media"] {
        if let Some(items) = obj.get(key).and_then(Value::as_array) {
            for att in items {
                let Some(att_obj) = att.as_object() else {
                    continue;
                };
                let block_id = scoped_block_id(message_id, blocks.len());
                let media_type = att_obj
                    .get("media_type")
                    .or_else(|| att_obj.get("mime_type"))
                    .or_else(|| att_obj.get("mimeType"))
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let native_kind = att_obj
                    .get("type")
                    .or_else(|| att_obj.get("kind"))
                    .and_then(Value::as_str)
                    .unwrap_or(key)
                    .to_string();
                let is_image = key == "images"
                    || native_kind.to_ascii_lowercase().contains("image")
                    || media_type
                        .as_deref()
                        .is_some_and(|m| m.trim().to_ascii_lowercase().starts_with("image/"));
                let attachment_kind = if is_image {
                    AttachmentKind::Image
                } else {
                    AttachmentKind::File
                };
                let raw_ref = att_obj
                    .get("uri")
                    .or_else(|| att_obj.get("url"))
                    .or_else(|| att_obj.get("path"))
                    .or_else(|| att_obj.get("ref"))
                    .and_then(Value::as_str);
                let (safe_ref, fallback_name) = match raw_ref {
                    Some(r) if key == "media" => sanitize_media_uri(r),
                    Some(r) => (sanitize_safe_ref(r), None),
                    None => (None, None),
                };
                let name = att_obj
                    .get("name")
                    .or_else(|| att_obj.get("filename"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .or(fallback_name);
                blocks.push(CanonicalMessageBlock::Attachment {
                    block_id,
                    attachment_kind,
                    native_kind,
                    name,
                    media_type,
                    safe_ref,
                    byte_size: att_obj
                        .get("byte_size")
                        .or_else(|| att_obj.get("byteSize"))
                        .and_then(Value::as_u64),
                    summary: None,
                });
            }
        }
    }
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
    let agent_or_subagent = if is_sidechain {
        MessageActor::Subagent
    } else {
        MessageActor::Agent
    };
    match (s.as_str(), t.as_str()) {
        ("MODEL", "GENERIC") | (_, "TOOL_RESULT" | "TOOL_RESPONSE") => {
            (MessageRole::Tool, agent_or_subagent)
        }
        ("USER" | "USER_EXPLICIT" | "HUMAN", _) | (_, "USER_INPUT") => {
            (MessageRole::User, MessageActor::Human)
        }
        ("SUBAGENT", _) => (MessageRole::Assistant, MessageActor::Subagent),
        ("MODEL" | "ASSISTANT" | "AGENT", _) | (_, "PLANNER_RESPONSE" | "ASSISTANT_RESPONSE") => {
            (MessageRole::Assistant, agent_or_subagent)
        }
        ("SYSTEM", _) | (_, "SYSTEM_MESSAGE" | "CHECKPOINT" | "ERROR_MESSAGE") => {
            (MessageRole::System, MessageActor::System)
        }
        ("TOOL", _) => (MessageRole::Tool, agent_or_subagent),
        _ => (MessageRole::Unknown, MessageActor::Unknown),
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

    #[test]
    fn converts_naive_cli_modified_timestamps_from_local_tz_to_utc() {
        let plus_8 = chrono::FixedOffset::east_opt(8 * 3600).unwrap();
        let dt = parse_modified_timestamp_with_tz("2026-12-29 14:00", &plus_8).unwrap();
        assert_eq!(dt.to_rfc3339(), "2026-12-29T06:00:00+00:00");

        let dt_secs = parse_modified_timestamp_with_tz("2026-12-29 14:05:30", &plus_8).unwrap();
        assert_eq!(dt_secs.to_rfc3339(), "2026-12-29T06:05:30+00:00");

        // RFC3339 timestamps retain their explicit offset without double shifting.
        let rfc = parse_modified_timestamp_with_tz("2026-12-29T14:00:00Z", &plus_8).unwrap();
        assert_eq!(rfc.to_rfc3339(), "2026-12-29T14:00:00+00:00");
    }

    #[test]
    fn xml_wrappers_media_paths_and_double_json_args_helpers_behave_safely() {
        let (user_text, absorbed) = extract_agy_user_input(
            "<USER_REQUEST>\nFix bug\n</USER_REQUEST>\n<ADDITIONAL_METADATA>time</ADDITIONAL_METADATA>\n<USER_SETTINGS_CHANGE>model</USER_SETTINGS_CHANGE>",
        );
        assert_eq!(user_text, "Fix bug");
        assert!(absorbed);

        let (plain_text, plain_absorbed) = extract_agy_user_input("hello world");
        assert_eq!(plain_text, "hello world");
        assert!(!plain_absorbed);

        assert_eq!(
            strip_outer_system_message_wrapper("<SYSTEM_MESSAGE>\nPolicy note\n</SYSTEM_MESSAGE>"),
            "Policy note"
        );
        assert_eq!(
            strip_outer_system_message_wrapper("raw system note"),
            "raw system note"
        );

        let (safe_ref, fallback_name) = sanitize_media_uri("file:///Users/admin/shot.png");
        assert_eq!(safe_ref, None);
        assert_eq!(fallback_name.as_deref(), Some("shot.png"));

        let (safe_https, _) = sanitize_media_uri("https://example.com/report.pdf");
        assert_eq!(
            safe_https.as_deref(),
            Some("https://example.com/report.pdf")
        );

        let double_encoded = Value::String(r#""{\"CommandLine\":\"git status\"}""#.to_string());
        let (unwrapped, fmt) = unwrap_tool_call_input(&double_encoded).unwrap();
        assert_eq!(fmt, PayloadFormat::Json);
        assert!(unwrapped.contains("\"CommandLine\": \"git status\""));
    }
}
