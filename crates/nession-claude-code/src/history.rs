//! Single-owner Coding Agent history adapter for Claude Code (#5693).
//!
//! Reuses [`crate::conversation_resource`] and [`crate::messages`] directly —
//! zero duplicate transcript scanning or JSONL parsing.

use std::collections::BTreeMap;
use std::path::Path;

use chrono::{DateTime, Utc};
use nession_coding_agent::read_model::{
    self, build_bounded_payload, build_safe_summary, build_text_block, correlate_tool_blocks,
    preview_of_record, scoped_block_id, scoped_message_id_native, scoped_message_id_synthetic,
    AttachmentKind, ConversationSource, ConversationSummary as CanonicalConversationSummary,
    Coverage, IdentityProvenance, MessageActor, MessageBlock as CanonicalMessageBlock,
    MessageRecord as CanonicalMessageRecord, MessageRole, ObservedBinding, PayloadFormat,
    ProjectionFilter, ReadLimits, RuntimeStatusCategory, TextFormat, ToolCorrelation, ToolOutcome,
    TurnRef, TurnRefProvenance, MAX_ATTACHMENT_SUMMARY_BYTES, MAX_REASONING_SUMMARY_BYTES,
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
use sha2::{Digest, Sha256};

use crate::canonical::adapter::{Fact, Outcome};
use crate::canonical::{
    self, Entry, EventCategory, MessageSource, NativeContentMeta, RecordProvenance,
};
use crate::conversation::Discovered;
use crate::conversation_resource::{self, ProviderRoots, ResolvedConversation};
use crate::messages;
use crate::protocol::messages::v1::{MessageContentV1, MessageItemV1, MessageRoleV1};

/// Bounded message scan ceiling per snapshot matching `nession-coding-agent`.
const MAX_SNAPSHOT_MESSAGES: usize = 2_000;

fn parse_rfc3339(value: Option<&str>) -> Option<DateTime<Utc>> {
    value
        .and_then(|raw| DateTime::parse_from_rfc3339(raw).ok())
        .map(|dt| dt.with_timezone(&Utc))
}

fn summary_from_discovered(scope: &HistoryScope, item: &Discovered) -> ConversationSummary {
    ConversationSummary {
        conversation_ref: ConversationRef {
            scope: scope.clone(),
            provider_conversation_id: item.claude_session_id.clone(),
        },
        title: item.title.clone().filter(|s| !s.is_empty()),
        cwd: (!item.cwd.is_empty()).then(|| item.cwd.clone()),
        created_at: parse_rfc3339(item.created_at.as_deref()),
        last_activity_at: parse_rfc3339(item.updated_at.as_deref()),
        last_message_preview: item.preview.clone().filter(|s| !s.is_empty()),
        activity: Activity::Unknown,
    }
}

fn fingerprint<T: serde::Serialize>(value: &T) -> Result<String, Refusal> {
    let encoded = serde_json::to_vec(value).map_err(|_| Refusal::BackendError)?;
    let digest = Sha256::digest(encoded);
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    Ok(out)
}

/// Check whether an exact conversation ID exists inside one authorized Claude
/// config directory (`<config_dir>/projects/*/<id>.jsonl`).
pub fn conversation_exists_in_root(config_dir: &Path, id: &str) -> Result<bool, Refusal> {
    if !conversation_resource::valid_identity(id) {
        return Err(Refusal::InvalidArgument);
    }
    let roots = ProviderRoots::from_single_config_dir(config_dir.to_path_buf());
    match conversation_resource::resolve_conversation_id(id, &roots) {
        ResolvedConversation::Found(_) => Ok(true),
        ResolvedConversation::NotFound => Ok(false),
        ResolvedConversation::Ambiguous { .. } => Err(Refusal::Conflict),
        ResolvedConversation::Unavailable { .. } => Err(Refusal::Unavailable),
    }
}

/// List primary Claude conversations inside one authorized config directory.
pub fn list_conversations_in_root(
    scope: &HistoryScope,
    config_dir: &Path,
) -> Result<HistorySnapshot, Refusal> {
    let roots = ProviderRoots::from_single_config_dir(config_dir.to_path_buf());
    let mut all_items = Vec::new();
    let mut cursor: Option<String> = None;
    let mut unreadable = 0usize;
    let mut hit_cap = false;

    loop {
        let page = conversation_resource::list_conversations(
            &roots,
            None,
            cursor.as_deref(),
            Some(conversation_resource::ITEM_CEILING),
        )
        .map_err(|_| Refusal::StaleCursor)?;
        unreadable += page.unreadable_locations;
        for discovered in page.items {
            all_items.push(summary_from_discovered(scope, &discovered));
            if all_items.len() >= 10_000 {
                hit_cap = true;
                break;
            }
        }
        if hit_cap || !page.has_more {
            break;
        }
        cursor = page.next_cursor;
        if cursor.is_none() {
            break;
        }
    }

    let completeness = if unreadable > 0 || hit_cap {
        Completeness::Partial
    } else {
        Completeness::Complete
    };
    let generation = fingerprint(&(&all_items, completeness))?;
    Ok(HistorySnapshot {
        generation,
        completeness,
        items: all_items,
    })
}

/// Read normalized messages for one exact conversation inside one authorized
/// config directory.
pub fn read_messages_in_root(
    conversation: &ConversationRef,
    config_dir: &Path,
) -> Result<MessageSnapshot, Refusal> {
    let id = &conversation.provider_conversation_id;
    if !conversation_resource::valid_identity(id) {
        return Err(Refusal::InvalidArgument);
    }
    let roots = ProviderRoots::from_single_config_dir(config_dir.to_path_buf());
    let discovered = match conversation_resource::resolve_conversation_id(id, &roots) {
        ResolvedConversation::Found(found) => *found,
        ResolvedConversation::NotFound => return Err(Refusal::NotFound),
        ResolvedConversation::Ambiguous { .. } => return Err(Refusal::Conflict),
        ResolvedConversation::Unavailable { .. } => return Err(Refusal::Unavailable),
    };

    // Walk backwards across bounded pages until exhausted or capped, then
    // reverse pages back into chronological order.
    let mut pages = Vec::new();
    let mut end_offset: Option<u64> = None;
    let mut total = 0usize;
    let mut partial_tail = false;
    let mut skipped = 0u64;
    let mut hit_cap = false;

    loop {
        let page_limit = (MAX_SNAPSHOT_MESSAGES - total).min(200);
        if page_limit == 0 {
            hit_cap = true;
            break;
        }
        let page = messages::read_page(&discovered, end_offset, page_limit)
            .map_err(|_| Refusal::Unavailable)?;
        partial_tail |= page.partial_tail;
        skipped += page.skipped;
        total += page.items.len();
        let next = page.next_offset;
        let has_more = page.has_more;
        pages.push(page.items);
        if !has_more {
            break;
        }
        end_offset = next;
        if end_offset.is_none() {
            break;
        }
    }

    pages.reverse();
    let mut items = Vec::with_capacity(total);
    for page_items in pages {
        for item in page_items {
            items.push(map_message_item(item));
        }
    }

    let summary = summary_from_discovered(&conversation.scope, &discovered);
    let completeness = if partial_tail || skipped > 0 || hit_cap {
        Completeness::Partial
    } else {
        Completeness::Complete
    };
    let generation = fingerprint(&(&summary, completeness, &items))?;
    Ok(MessageSnapshot {
        generation,
        conversation: summary,
        items,
        completeness,
    })
}

fn map_message_item(item: MessageItemV1) -> MessageRecord {
    match item {
        MessageItemV1::Message {
            id,
            timestamp,
            role,
            content,
        } => {
            let kind = match role {
                MessageRoleV1::User => MessageKind::User,
                MessageRoleV1::Assistant => MessageKind::Assistant,
            };
            let blocks = content
                .into_iter()
                .map(|block| match block {
                    MessageContentV1::Text { text } => MessageBlock::Text { text },
                    MessageContentV1::Unknown => MessageBlock::Unknown {
                        native_kind: "unknown".into(),
                    },
                })
                .collect();
            MessageRecord {
                message_id: id.clone(),
                kind,
                created_at: parse_rfc3339(timestamp.as_deref()),
                blocks,
                native_turn_ref: None,
                native_item_ref: Some(id),
            }
        }
        MessageItemV1::Tool {
            id,
            timestamp,
            tool,
        } => {
            let mut blocks = vec![MessageBlock::ToolCall {
                name: tool.name,
                native_reference: Some(tool.call_id.clone()),
            }];
            if let Some(output) = tool.output {
                blocks.push(MessageBlock::ToolResult {
                    text: Some(output.text),
                    native_reference: Some(tool.call_id),
                });
            }
            MessageRecord {
                message_id: id.clone(),
                kind: MessageKind::Tool,
                created_at: parse_rfc3339(timestamp.as_deref()),
                blocks,
                native_turn_ref: None,
                native_item_ref: Some(id),
            }
        }
        MessageItemV1::Unknown { id, timestamp } => MessageRecord {
            message_id: id.clone(),
            kind: MessageKind::Unknown,
            created_at: parse_rfc3339(timestamp.as_deref()),
            blocks: vec![MessageBlock::Unknown {
                native_kind: "unknown".into(),
            }],
            native_turn_ref: None,
            native_item_ref: Some(id),
        },
    }
}

/// Explicit empty live baseline for a newly entered managed Claude conversation
/// whose transcript JSONL has not materialized on disk yet (#5664 pattern,
/// matching `nession-codex::history::empty_live_messages`).
pub(crate) fn empty_live_messages(
    conversation: &ConversationRef,
    cwd: Option<String>,
) -> Result<MessageSnapshot, Refusal> {
    let id = &conversation.provider_conversation_id;
    if !conversation_resource::valid_identity(id) {
        return Err(Refusal::InvalidArgument);
    }
    let summary = ConversationSummary {
        conversation_ref: conversation.clone(),
        title: None,
        cwd: cwd.filter(|value| value.len() <= 4096),
        created_at: None,
        last_activity_at: None,
        last_message_preview: None,
        activity: Activity::Unknown,
    };
    let items = Vec::new();
    let completeness = Completeness::Pending;
    let generation = fingerprint(&(&summary, 0usize, completeness, &items))?;
    Ok(MessageSnapshot {
        generation,
        conversation: summary,
        items,
        completeness,
    })
}

/// List primary Claude conversations using the canonical read model (#5709).
pub fn list_canonical_conversations_in_root(
    scope: &HistoryScope,
    config_dir: &Path,
) -> Result<CanonicalHistorySnapshot, Refusal> {
    let roots = ProviderRoots::from_single_config_dir(config_dir.to_path_buf());
    let mut all_items = Vec::new();
    let mut cursor: Option<String> = None;
    let mut unreadable = 0usize;
    let mut hit_cap = false;

    loop {
        let page = conversation_resource::list_conversations(
            &roots,
            None,
            cursor.as_deref(),
            Some(conversation_resource::ITEM_CEILING),
        )
        .map_err(|_| Refusal::StaleCursor)?;
        unreadable += page.unreadable_locations;
        for discovered in page.items {
            all_items.push(canonical_summary_from_discovered(scope, &discovered));
            if all_items.len() >= 10_000 {
                hit_cap = true;
                break;
            }
        }
        if hit_cap || !page.has_more {
            break;
        }
        cursor = page.next_cursor;
        if cursor.is_none() {
            break;
        }
    }

    let completeness = if unreadable > 0 || hit_cap {
        Completeness::Partial
    } else {
        Completeness::Complete
    };
    let generation = fingerprint(&(&all_items, completeness))?;
    let boundary = RetentionBoundary {
        older_history_truncated: false,
        newer_history_truncated: hit_cap,
        omitted_older_records: None,
        limit_reason: hit_cap.then(|| "max_snapshot_items_exceeded".to_string()),
    };
    Ok(CanonicalHistorySnapshot {
        generation,
        completeness,
        items: all_items,
        boundary,
    })
}

fn canonical_summary_from_discovered(
    scope: &HistoryScope,
    item: &Discovered,
) -> CanonicalConversationSummary {
    let source_generation = fingerprint(&(&item.claude_session_id, &item.updated_at))
        .unwrap_or_else(|_| "unknown".to_string());
    CanonicalConversationSummary {
        conversation_ref: ConversationRef {
            scope: scope.clone(),
            provider_conversation_id: item.claude_session_id.clone(),
        },
        source: ConversationSource {
            provider_id: scope.provider_id.clone(),
            source_kind: "claude_jsonl".to_string(),
            resource_id: Some(item.claude_session_id.clone()),
            source_generation,
        },
        title: item.title.clone().filter(|s| !s.is_empty()),
        cwd: (!item.cwd.is_empty()).then(|| item.cwd.clone()),
        created_at: parse_rfc3339(item.created_at.as_deref()),
        last_activity_at: parse_rfc3339(item.updated_at.as_deref()),
        last_message_preview: item.preview.clone().filter(|s| !s.is_empty()),
        activity: Activity::Unknown,
        coverage: Coverage::unknown_empty(),
        binding: ObservedBinding::Unbound,
    }
}

/// Read the canonical conversation timeline for one Claude conversation using
/// default bounded retention limits (#5709).
pub fn read_canonical_messages_in_root(
    conversation: &ConversationRef,
    config_dir: &Path,
) -> Result<CanonicalMessageSnapshot, Refusal> {
    read_canonical_messages_in_root_with_limits(conversation, config_dir, ReadLimits::default())
}

/// Read the canonical conversation timeline for one Claude conversation using
/// explicit [`ReadLimits`], reusing [`canonical::read_canonical_timeline`]
/// directly (single JSONL reader, zero duplicate parsing).
pub fn read_canonical_messages_in_root_with_limits(
    conversation: &ConversationRef,
    config_dir: &Path,
    limits: ReadLimits,
) -> Result<CanonicalMessageSnapshot, Refusal> {
    let id = &conversation.provider_conversation_id;
    if !conversation_resource::valid_identity(id) {
        return Err(Refusal::InvalidArgument);
    }
    let roots = ProviderRoots::from_single_config_dir(config_dir.to_path_buf());
    let discovered = match conversation_resource::resolve_conversation_id(id, &roots) {
        ResolvedConversation::Found(found) => *found,
        ResolvedConversation::NotFound => return Err(Refusal::NotFound),
        ResolvedConversation::Ambiguous { .. } => return Err(Refusal::Conflict),
        ResolvedConversation::Unavailable { .. } => return Err(Refusal::Unavailable),
    };

    let timeline = canonical::read_canonical_timeline(&discovered, limits)
        .map_err(|_| Refusal::Unavailable)?;
    let source_generation = timeline.source_generation.clone();
    let mut items: Vec<CanonicalMessageRecord> = Vec::new();
    let mut order = timeline.omitted_older_records;
    let mut coverage = Coverage {
        source_completeness: Completeness::Complete,
        raw_records: timeline.stats.raw_records,
        projected_records: 0,
        filtered_records: 0,
        unknown_records: 0,
        malformed_records: 0,
        unreadable_records: 0,
        partial_tail: timeline.partial_tail,
        applied_filters: Vec::new(),
    };

    if timeline.older_history_truncated || timeline.newer_history_truncated {
        coverage.add_filter(ProjectionFilter::HistoryWindowCapped);
    }

    for rec in timeline.records {
        let offset = rec.offset;
        let adapted = rec.adapted;
        if adapted.outcome == Outcome::Invalid {
            coverage.malformed_records = coverage.malformed_records.saturating_add(1);
            let message_id = scoped_message_id_synthetic(id, &source_generation, offset);
            let block_id = scoped_block_id(&message_id, 0);
            items.push(CanonicalMessageRecord {
                message_id,
                identity_provenance: IdentityProvenance::SyntheticOffset,
                revision: 1,
                source_order: order,
                source_offset: Some(offset),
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
                    source_ref: Some(format!("offset:{offset}")),
                }],
            });
            order = order.saturating_add(1);
            continue;
        }

        let inline_map: BTreeMap<(&str, usize), &NativeContentMeta> = adapted
            .inline_block_meta
            .iter()
            .map(|d| ((d.message_id.as_str(), d.block_index), &d.meta))
            .collect();
        let prov = &adapted.provenance;

        for fact in adapted.facts {
            if let Some(record) = map_canonical_fact(
                id,
                &source_generation,
                offset,
                order,
                prov,
                fact,
                &inline_map,
                &mut coverage,
            ) {
                items.push(record);
                order = order.saturating_add(1);
            }
        }
    }

    correlate_tool_blocks(&mut items);
    coverage.projected_records = u64::try_from(items.len()).unwrap_or(u64::MAX);
    if timeline.partial_tail
        || timeline.older_history_truncated
        || timeline.newer_history_truncated
        || coverage.malformed_records > 0
        || coverage.unreadable_records > 0
    {
        coverage.source_completeness = Completeness::Partial;
    }

    let watermark = build_watermark(&items, timeline.source_bytes);
    let boundary = RetentionBoundary {
        older_history_truncated: timeline.older_history_truncated,
        newer_history_truncated: timeline.newer_history_truncated,
        omitted_older_records: timeline
            .older_history_truncated
            .then_some(timeline.omitted_older_records),
        limit_reason: timeline.limit_reason,
    };

    let mut summary = canonical_summary_from_discovered(&conversation.scope, &discovered);
    summary.source = ConversationSource {
        provider_id: conversation.scope.provider_id.clone(),
        source_kind: "claude_jsonl".to_string(),
        resource_id: Some(id.clone()),
        source_generation: source_generation.clone(),
    };
    summary.last_message_preview = items
        .iter()
        .rev()
        .find_map(preview_of_record)
        .or(summary.last_message_preview);
    summary.coverage = coverage.clone();

    Ok(CanonicalMessageSnapshot {
        source_generation,
        conversation: summary,
        items,
        coverage,
        watermark,
        boundary,
    })
}

fn canonical_identity(
    conv_id: &str,
    source_generation: &str,
    offset: u64,
    native_entry_id: &str,
    has_native_uid: bool,
) -> (String, IdentityProvenance, Option<String>) {
    if has_native_uid && !native_entry_id.is_empty() && !native_entry_id.starts_with("offset:") {
        (
            scoped_message_id_native(conv_id, native_entry_id),
            IdentityProvenance::NativeUid,
            Some(native_entry_id.to_string()),
        )
    } else {
        (
            scoped_message_id_synthetic(conv_id, source_generation, offset),
            IdentityProvenance::SyntheticOffset,
            None,
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn map_canonical_fact(
    conv_id: &str,
    source_generation: &str,
    offset: u64,
    order: u64,
    prov: &RecordProvenance,
    fact: Fact,
    inline_map: &BTreeMap<(&str, usize), &NativeContentMeta>,
    coverage: &mut Coverage,
) -> Option<CanonicalMessageRecord> {
    let turn_ref = prov.native_turn_ref.as_ref().map(|t| TurnRef {
        turn_id: t.clone(),
        provenance: TurnRefProvenance::Native,
    });

    match fact {
        Fact::Entry(Entry::Message(msg)) => {
            let (role, actor) = match msg.source {
                MessageSource::Human => (MessageRole::User, MessageActor::Human),
                MessageSource::Assistant => (
                    MessageRole::Assistant,
                    if msg.sidechain {
                        MessageActor::Subagent
                    } else {
                        MessageActor::Agent
                    },
                ),
                MessageSource::System | MessageSource::Synthetic => {
                    (MessageRole::System, MessageActor::System)
                }
            };
            let (message_id, identity_provenance, native_item_ref) = canonical_identity(
                conv_id,
                source_generation,
                offset,
                &msg.id,
                prov.has_native_uid,
            );
            let mut blocks = Vec::with_capacity(msg.content.len());
            for (idx, block) in msg.content.into_iter().enumerate() {
                let block_id = scoped_block_id(&message_id, idx);
                match block {
                    canonical::MessageBlock::Text { text } => {
                        let built = build_text_block(
                            block_id,
                            &text,
                            TextFormat::Markdown,
                            MAX_TEXT_BLOCK_BYTES,
                            false,
                        );
                        if built.has_redaction() {
                            coverage.add_filter(ProjectionFilter::SecretsRedacted);
                        }
                        if built.has_truncation() {
                            coverage.add_filter(ProjectionFilter::PayloadBounded);
                        }
                        blocks.push(built);
                    }
                    canonical::MessageBlock::Unknown => {
                        match inline_map.get(&(msg.id.as_str(), idx)).copied() {
                            Some(NativeContentMeta::Attachment(att)) => {
                                let attachment_kind = if att.is_image {
                                    AttachmentKind::Image
                                } else {
                                    AttachmentKind::File
                                };
                                blocks.push(CanonicalMessageBlock::Attachment {
                                    block_id,
                                    attachment_kind,
                                    native_kind: att.native_kind.clone(),
                                    name: att.name.clone(),
                                    media_type: att.media_type.clone(),
                                    safe_ref: att.safe_ref.clone(),
                                    byte_size: None,
                                    summary: None,
                                });
                            }
                            Some(NativeContentMeta::Unknown {
                                native_kind,
                                safe_summary,
                            }) => {
                                coverage.unknown_records =
                                    coverage.unknown_records.saturating_add(1);
                                blocks.push(CanonicalMessageBlock::Unknown {
                                    block_id,
                                    native_kind: native_kind.clone(),
                                    safe_summary: safe_summary.clone(),
                                    source_ref: Some(msg.id.clone()),
                                });
                            }
                            None => {
                                coverage.unknown_records =
                                    coverage.unknown_records.saturating_add(1);
                                blocks.push(CanonicalMessageBlock::Unknown {
                                    block_id,
                                    native_kind: "unknown_block".to_string(),
                                    safe_summary: None,
                                    source_ref: Some(msg.id.clone()),
                                });
                            }
                        }
                    }
                }
            }
            Some(CanonicalMessageRecord {
                message_id,
                identity_provenance,
                revision: 1,
                source_order: order,
                source_offset: Some(offset),
                created_at: parse_rfc3339(msg.timestamp.as_deref()),
                role,
                actor,
                parent_ref: prov.parent_uuid.clone(),
                subagent_ref: prov.subagent_ref.clone(),
                is_sidechain: msg.sidechain || prov.is_sidechain,
                turn_ref,
                native_item_ref,
                blocks,
            })
        }
        Fact::Call(call) => {
            let (message_id, identity_provenance, native_item_ref) = canonical_identity(
                conv_id,
                source_generation,
                offset,
                &call.id,
                prov.has_native_uid,
            );
            let input = call.input.map(|p| {
                let format = if p.is_json {
                    PayloadFormat::Json
                } else {
                    PayloadFormat::Text
                };
                let bounded =
                    build_bounded_payload(&p.text, format, MAX_TOOL_INPUT_BYTES, p.truncated);
                if bounded.metadata.redacted {
                    coverage.add_filter(ProjectionFilter::SecretsRedacted);
                }
                if bounded.metadata.truncated {
                    coverage.add_filter(ProjectionFilter::PayloadBounded);
                }
                bounded
            });
            let (summary_text, summary_redacted) = build_safe_summary(&call.summary);
            if summary_redacted {
                coverage.add_filter(ProjectionFilter::SecretsRedacted);
            }
            let block_id = scoped_block_id(&message_id, 0);
            Some(CanonicalMessageRecord {
                message_id,
                identity_provenance,
                revision: 1,
                source_order: order,
                source_offset: Some(offset),
                created_at: parse_rfc3339(call.timestamp.as_deref()),
                role: MessageRole::Tool,
                actor: if call.is_sidechain || prov.is_sidechain {
                    MessageActor::Subagent
                } else {
                    MessageActor::Agent
                },
                parent_ref: prov.parent_uuid.clone(),
                subagent_ref: prov.subagent_ref.clone(),
                is_sidechain: call.is_sidechain || prov.is_sidechain,
                turn_ref,
                native_item_ref,
                blocks: vec![CanonicalMessageBlock::ToolCall {
                    block_id,
                    name: call.name,
                    call_ref: (!call.call_id.is_empty()).then_some(call.call_id),
                    summary: (!summary_text.is_empty()).then_some(summary_text),
                    input,
                    correlation: ToolCorrelation::Unknown,
                    outcome: ToolOutcome::Unknown,
                }],
            })
        }
        Fact::Result(result) => {
            let (message_id, identity_provenance, native_item_ref) = canonical_identity(
                conv_id,
                source_generation,
                offset,
                &result.id,
                prov.has_native_uid,
            );
            let output = (!result.body.is_empty()).then(|| {
                let bounded = build_bounded_payload(
                    &result.body,
                    PayloadFormat::Text,
                    MAX_TOOL_OUTPUT_BYTES,
                    false,
                );
                if bounded.metadata.redacted {
                    coverage.add_filter(ProjectionFilter::SecretsRedacted);
                }
                if bounded.metadata.truncated {
                    coverage.add_filter(ProjectionFilter::PayloadBounded);
                }
                bounded
            });
            let outcome = match result.explicit_is_error {
                Some(true) => ToolOutcome::Error,
                Some(false) => ToolOutcome::Success,
                None => ToolOutcome::Unknown,
            };
            let block_id = scoped_block_id(&message_id, 0);
            Some(CanonicalMessageRecord {
                message_id,
                identity_provenance,
                revision: 1,
                source_order: order,
                source_offset: Some(offset),
                created_at: parse_rfc3339(result.timestamp.as_deref()),
                role: MessageRole::Tool,
                actor: if result.is_sidechain || prov.is_sidechain {
                    MessageActor::Subagent
                } else {
                    MessageActor::Agent
                },
                parent_ref: prov.parent_uuid.clone(),
                subagent_ref: prov.subagent_ref.clone(),
                is_sidechain: result.is_sidechain || prov.is_sidechain,
                turn_ref,
                native_item_ref,
                blocks: vec![CanonicalMessageBlock::ToolResult {
                    block_id,
                    call_ref: (!result.call_id.is_empty()).then_some(result.call_id),
                    tool_name: None,
                    output,
                    outcome,
                    correlation: ToolCorrelation::Unknown,
                }],
            })
        }
        Fact::Entry(Entry::Reasoning(reasoning)) => {
            // Private raw `thinking` and `redacted_thinking.data` are NEVER
            // emitted. Emit a bounded summary only when upstream supplies an
            // explicitly authorized visible summary field.
            let Some(summary_raw) = reasoning.visible_summary else {
                coverage.filtered_records = coverage.filtered_records.saturating_add(1);
                coverage.add_filter(ProjectionFilter::HiddenReasoningFiltered);
                return None;
            };
            let (message_id, identity_provenance, native_item_ref) = canonical_identity(
                conv_id,
                source_generation,
                offset,
                &reasoning.id,
                prov.has_native_uid,
            );
            let bounded = build_bounded_payload(
                &summary_raw,
                PayloadFormat::Text,
                MAX_REASONING_SUMMARY_BYTES,
                false,
            );
            if bounded.metadata.redacted {
                coverage.add_filter(ProjectionFilter::SecretsRedacted);
            }
            if bounded.metadata.truncated {
                coverage.add_filter(ProjectionFilter::PayloadBounded);
            }
            let block_id = scoped_block_id(&message_id, 0);
            Some(CanonicalMessageRecord {
                message_id,
                identity_provenance,
                revision: 1,
                source_order: order,
                source_offset: Some(offset),
                created_at: parse_rfc3339(reasoning.timestamp.as_deref()),
                role: MessageRole::Assistant,
                actor: if prov.is_sidechain {
                    MessageActor::Subagent
                } else {
                    MessageActor::Agent
                },
                parent_ref: prov.parent_uuid.clone(),
                subagent_ref: prov.subagent_ref.clone(),
                is_sidechain: prov.is_sidechain,
                turn_ref,
                native_item_ref,
                blocks: vec![CanonicalMessageBlock::ReasoningSummary {
                    block_id,
                    summary: bounded,
                    authorization_source: "claude_visible_summary".to_string(),
                }],
            })
        }
        Fact::Entry(Entry::Attachment(att)) => {
            let (message_id, identity_provenance, native_item_ref) = canonical_identity(
                conv_id,
                source_generation,
                offset,
                &att.id,
                prov.has_native_uid,
            );
            let summary = att.payload.map(|p| {
                let format = if p.is_json {
                    PayloadFormat::Json
                } else {
                    PayloadFormat::Text
                };
                let bounded = build_bounded_payload(
                    &p.text,
                    format,
                    MAX_ATTACHMENT_SUMMARY_BYTES,
                    p.truncated,
                );
                if bounded.metadata.redacted {
                    coverage.add_filter(ProjectionFilter::SecretsRedacted);
                }
                if bounded.metadata.truncated {
                    coverage.add_filter(ProjectionFilter::PayloadBounded);
                }
                bounded
            });
            let block_id = scoped_block_id(&message_id, 0);
            Some(CanonicalMessageRecord {
                message_id,
                identity_provenance,
                revision: 1,
                source_order: order,
                source_offset: Some(offset),
                created_at: parse_rfc3339(att.timestamp.as_deref()),
                role: MessageRole::System,
                actor: MessageActor::System,
                parent_ref: prov.parent_uuid.clone(),
                subagent_ref: prov.subagent_ref.clone(),
                is_sidechain: prov.is_sidechain,
                turn_ref,
                native_item_ref,
                blocks: vec![CanonicalMessageBlock::Attachment {
                    block_id,
                    attachment_kind: AttachmentKind::Context,
                    native_kind: att.attachment_type,
                    name: None,
                    media_type: None,
                    safe_ref: read_model::sanitize_safe_ref(&att.id),
                    byte_size: None,
                    summary,
                }],
            })
        }
        Fact::Entry(Entry::Runtime(event)) => {
            let (message_id, identity_provenance, native_item_ref) = canonical_identity(
                conv_id,
                source_generation,
                offset,
                &event.id,
                prov.has_native_uid,
            );
            let category = match event.category {
                EventCategory::System => RuntimeStatusCategory::System,
                EventCategory::Runtime => RuntimeStatusCategory::Runtime,
                EventCategory::Lifecycle => RuntimeStatusCategory::Lifecycle,
                EventCategory::Checkpoint => RuntimeStatusCategory::Checkpoint,
            };
            let block_id = scoped_block_id(&message_id, 0);
            Some(CanonicalMessageRecord {
                message_id,
                identity_provenance,
                revision: 1,
                source_order: order,
                source_offset: Some(offset),
                created_at: parse_rfc3339(event.timestamp.as_deref()),
                role: MessageRole::System,
                actor: MessageActor::System,
                parent_ref: prov.parent_uuid.clone(),
                subagent_ref: prov.subagent_ref.clone(),
                is_sidechain: prov.is_sidechain,
                turn_ref,
                native_item_ref,
                blocks: vec![CanonicalMessageBlock::RuntimeStatus {
                    block_id,
                    category,
                    native_name: event.name,
                    summary: None,
                }],
            })
        }
        Fact::Entry(Entry::Metadata(_)) => {
            coverage.filtered_records = coverage.filtered_records.saturating_add(1);
            coverage.add_filter(ProjectionFilter::MetadataRecordsAbsorbed);
            None
        }
        Fact::Entry(Entry::Unknown(unknown)) => {
            coverage.unknown_records = coverage.unknown_records.saturating_add(1);
            let (message_id, identity_provenance, native_item_ref) = canonical_identity(
                conv_id,
                source_generation,
                offset,
                &unknown.id,
                prov.has_native_uid,
            );
            let native_kind = match (unknown.upstream_type, unknown.upstream_subtype) {
                (Some(t), Some(st)) => format!("{t}:{st}"),
                (Some(t), None) => t,
                (None, Some(st)) => format!("missing_type:{st}"),
                (None, None) => "unknown".to_string(),
            };
            let block_id = scoped_block_id(&message_id, 0);
            Some(CanonicalMessageRecord {
                message_id,
                identity_provenance,
                revision: 1,
                source_order: order,
                source_offset: Some(offset),
                created_at: parse_rfc3339(unknown.timestamp.as_deref()),
                role: MessageRole::Unknown,
                actor: MessageActor::Unknown,
                parent_ref: prov.parent_uuid.clone(),
                subagent_ref: prov.subagent_ref.clone(),
                is_sidechain: prov.is_sidechain,
                turn_ref,
                native_item_ref,
                blocks: vec![CanonicalMessageBlock::Unknown {
                    block_id,
                    native_kind,
                    safe_summary: unknown.safe_summary,
                    source_ref: Some(unknown.id),
                }],
            })
        }
        // `adapter::adapt` emits `Fact::Call` before pairing; paired
        // `Entry::ToolCall` is only produced by `canonical::read_page`.
        Fact::Entry(Entry::ToolCall(_)) => None,
    }
}

/// Explicit empty `Pending` canonical baseline for a live managed Claude
/// conversation whose transcript JSONL has not materialized yet.
pub fn empty_live_canonical_messages(
    conversation: &ConversationRef,
    cwd: Option<String>,
) -> Result<CanonicalMessageSnapshot, Refusal> {
    let id = &conversation.provider_conversation_id;
    if !conversation_resource::valid_identity(id) {
        return Err(Refusal::InvalidArgument);
    }
    Ok(empty_live_canonical_snapshot(
        conversation,
        &conversation.scope.provider_id,
        cwd,
    ))
}
