//! Single-owner Coding Agent history adapter for Claude Code (#5693).
//!
//! Reuses [`crate::conversation_resource`] and [`crate::messages`] directly —
//! zero duplicate transcript scanning or JSONL parsing.

use std::path::Path;

use chrono::{DateTime, Utc};
use nession_coding_agent::{
    Activity, Completeness, ConversationRef, ConversationSummary, HistoryScope, HistorySnapshot,
    MessageBlock, MessageKind, MessageRecord, MessageSnapshot, Refusal,
};
use sha2::{Digest, Sha256};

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
    let completeness = Completeness::Complete;
    let generation = fingerprint(&(&summary, 0usize, completeness, &items))?;
    Ok(MessageSnapshot {
        generation,
        conversation: summary,
        items,
        completeness,
    })
}
