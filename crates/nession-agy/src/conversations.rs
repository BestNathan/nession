//! P1-A: Native AGY conversation index and identity parsing (#4873).
//!
//! ## Sources and authority
//!
//! 1. **Primary index**: official `agy conversations list` (observed in `agy 1.5.21`:
//!    `Saved conversations: <N> (total <size>)` followed by `ID  SIZE  MODIFIED  STATUS  TITLE`).
//!    - Validates full conversation IDs; truncated display IDs are flagged
//!      `id_complete = false` and never used for resource access.
//!    - Native `STATUS` (`active`, `idle`, etc.) is preserved as display metadata
//!      only — `active` means opened, never `Busy` or live binding authority.
//! 2. **Optional auxiliary indexes**: `history.jsonl` and
//!    `cache/last_conversations.json` under the authorized Session AGY root.
//!    Tagged strictly as `AuxiliaryIndex`, never live binding authority or proof
//!    of complete history.
//! 3. **Forbidden**: private/encrypted SQLite DB reverse-engineering, private
//!    daemon endpoints, TUI scraping, or launching ACP for history listing.

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::compat::{run_bounded_probe, SessionExecutionContext};
use crate::security::{is_full_conversation_id, redact_secrets, resolve_contained_path};

/// Maximum conversations parsed in one listing response.
pub const CONVERSATION_LIST_CEILING: u32 = 200;

/// Default conversation limit when caller omits `limit`.
pub const DEFAULT_CONVERSATION_LIMIT: u32 = 50;

/// Provenance of a conversation index entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ConversationIndexSource {
    /// Official `agy conversations list` output.
    CliList,
    /// Auxiliary local `history.jsonl` (not a live binding authority).
    AuxiliaryHistoryJsonl,
    /// Auxiliary local `cache/last_conversations.json` (not a live binding authority).
    AuxiliaryLastConversations,
}

/// Completeness of a conversation index response.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum IndexCompleteness {
    Complete,
    Partial,
    Unsupported,
    Unknown,
}

/// One conversation entry discovered from native AGY index sources.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
pub struct AgyConversationSummary {
    pub conversation_id: String,
    /// False if the native output emitted a truncated/display-only ID; such
    /// entries must never be used to address transcript/artifact resources.
    pub id_complete: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_display: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified_display: Option<String>,
    /// Native status column (e.g. `idle`, `active`). `active` means opened,
    /// NOT busy and NOT bound to this Session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    pub source: ConversationIndexSource,
}

/// Result of parsing `agy conversations list` output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedConversationList {
    pub items: Vec<AgyConversationSummary>,
    pub reported_total: Option<u32>,
    pub completeness: IndexCompleteness,
    pub warnings: Vec<String>,
}

/// Parse the stdout of `agy conversations list` (`1.5.21` table format).
///
/// Captured `agy 1.5.21` format:
/// ```text
/// Saved conversations: 1 (total 4 B)
///
/// ID                                    SIZE  MODIFIED          STATUS  TITLE
/// 11111111-2222-3333-4444-555555555555  4 B   2026-12-02 13:43  idle    (untitled)
/// ```
pub fn parse_conversations_list_output(
    stdout: &str,
    limit: u32,
    truncated_by_byte_cap: bool,
) -> ParsedConversationList {
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        return ParsedConversationList {
            items: Vec::new(),
            reported_total: None,
            completeness: IndexCompleteness::Unknown,
            warnings: vec!["empty output from agy conversations list".to_string()],
        };
    }

    if trimmed.eq_ignore_ascii_case("No saved conversations found.") {
        return ParsedConversationList {
            items: Vec::new(),
            reported_total: Some(0),
            completeness: IndexCompleteness::Complete,
            warnings: Vec::new(),
        };
    }

    let mut reported_total: Option<u32> = None;
    let mut header_seen = false;
    let mut items = Vec::new();
    let mut warnings = Vec::new();
    let mut has_incomplete_id = false;
    let effective_limit = limit.clamp(1, CONVERSATION_LIST_CEILING) as usize;

    for raw_line in stdout.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }

        if let Some(rest) = line.strip_prefix("Saved conversations:") {
            if let Some(count_str) = rest.split_whitespace().next() {
                if let Ok(n) = count_str.parse::<u32>() {
                    reported_total = Some(n);
                }
            }
            continue;
        }

        if !header_seen {
            let cols: Vec<&str> = line.split_whitespace().collect();
            if cols.first() == Some(&"ID") && cols.contains(&"STATUS") {
                header_seen = true;
                continue;
            }
            continue;
        }

        if items.len() >= effective_limit {
            break;
        }

        match parse_table_row(raw_line) {
            Some(entry) => {
                if !entry.id_complete {
                    has_incomplete_id = true;
                }
                items.push(entry);
            }
            None => {
                warnings.push(format!(
                    "unparseable conversation row: {}",
                    redact_secrets(line)
                ));
            }
        }
    }

    if !header_seen {
        return ParsedConversationList {
            items: Vec::new(),
            reported_total,
            completeness: IndexCompleteness::Unsupported,
            warnings: vec![
                "unrecognized agy conversations list table format (missing ID/STATUS header)"
                    .to_string(),
            ],
        };
    }

    if has_incomplete_id {
        warnings.push(
            "one or more conversation IDs appear truncated and cannot be used for resource access"
                .to_string(),
        );
    }

    let completeness = if truncated_by_byte_cap || has_incomplete_id || !warnings.is_empty() {
        IndexCompleteness::Partial
    } else if let Some(total) = reported_total {
        if u32::try_from(items.len()).unwrap_or(u32::MAX) < total {
            IndexCompleteness::Partial
        } else {
            IndexCompleteness::Complete
        }
    } else {
        IndexCompleteness::Unknown
    };

    ParsedConversationList {
        items,
        reported_total,
        completeness,
        warnings,
    }
}

/// Parse one row of `agy conversations list` (`ID  SIZE  MODIFIED  STATUS  TITLE`).
/// Columns are separated by 2+ spaces in `agy 1.5.21`'s aligned table output.
fn parse_table_row(raw_line: &str) -> Option<AgyConversationSummary> {
    let cols = split_multi_space_columns(raw_line.trim());
    let id = cols.first()?.trim().to_string();
    if id.is_empty() {
        return None;
    }
    let id_complete = is_full_conversation_id(&id);

    let size_display = cols.get(1).copied().map(str::to_string);
    let modified_display = cols.get(2).copied().map(str::to_string);
    let native_status = cols.get(3).copied().map(str::to_string);
    let title = cols.get(4).map(|s| redact_secrets(s));

    Some(AgyConversationSummary {
        conversation_id: id,
        id_complete,
        title,
        size_display,
        modified_display,
        native_status,
        workspace: None,
        source: ConversationIndexSource::CliList,
    })
}

fn split_multi_space_columns(line: &str) -> Vec<&str> {
    let mut cols = Vec::new();
    let bytes = line.as_bytes();
    let mut start = 0;
    let mut i = 0;

    while let Some(&b) = bytes.get(i) {
        if b == b' ' {
            let space_start = i;
            while bytes.get(i) == Some(&b' ') {
                i += 1;
            }
            if i - space_start >= 2 {
                if let Some(raw_seg) = line.get(start..space_start) {
                    let segment = raw_seg.trim();
                    if !segment.is_empty() {
                        cols.push(segment);
                    }
                }
                start = i;
                // After 4 columns (ID, SIZE, MODIFIED, STATUS), the remainder is TITLE
                // (which may itself contain multiple spaces).
                if cols.len() == 4 {
                    break;
                }
            }
        } else {
            i += 1;
        }
    }

    if let Some(raw_tail) = line.get(start..) {
        let tail = raw_tail.trim();
        if !tail.is_empty() {
            cols.push(tail);
        }
    }

    cols
}

/// Execute `agy conversations list` in the Session's effective execution context
/// (bounded timeout and output cap, read-only, never launches ACP).
pub async fn list_conversations_via_cli(
    binary: &Path,
    ctx: &SessionExecutionContext,
    limit: u32,
    limit_zero_supported: bool,
) -> Result<ParsedConversationList, String> {
    let clamped = limit.clamp(1, CONVERSATION_LIST_CEILING);
    let limit_arg = if limit_zero_supported && clamped == CONVERSATION_LIST_CEILING {
        "0".to_string()
    } else {
        clamped.to_string()
    };

    let stdout = run_bounded_probe(
        binary,
        &["conversations", "list", "--limit", &limit_arg],
        ctx,
    )
    .await?;

    let truncated_by_byte_cap = stdout.len() >= crate::compat::PROBE_MAX_OUTPUT_BYTES;
    Ok(parse_conversations_list_output(
        &stdout,
        clamped,
        truncated_by_byte_cap,
    ))
}

/// Parse optional auxiliary `history.jsonl` (strictly auxiliary, never a live
/// binding authority or completeness proof).
pub fn read_auxiliary_history_jsonl(
    authorized_agy_root: &Path,
    limit: usize,
) -> Vec<AgyConversationSummary> {
    let Ok(path) = resolve_contained_path(authorized_agy_root, Path::new("history.jsonl")) else {
        return Vec::new();
    };
    let Ok(content) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for line in content.lines().rev() {
        if out.len() >= limit {
            break;
        }
        let Ok(val) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(id) = val
            .get("conversationId")
            .or_else(|| val.get("conversation_id"))
            .and_then(Value::as_str)
        else {
            continue;
        };
        let id_complete = is_full_conversation_id(id);
        let title = val
            .get("display")
            .or_else(|| val.get("title"))
            .and_then(Value::as_str)
            .map(redact_secrets);
        let workspace = val
            .get("workspace")
            .and_then(Value::as_str)
            .map(redact_secrets);
        let modified_display = val.get("timestamp").and_then(|v| {
            v.as_str()
                .map(str::to_string)
                .or_else(|| v.as_u64().map(|n| n.to_string()))
        });

        out.push(AgyConversationSummary {
            conversation_id: id.to_string(),
            id_complete,
            title,
            size_display: None,
            modified_display,
            native_status: None,
            workspace,
            source: ConversationIndexSource::AuxiliaryHistoryJsonl,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAPTURED_1_5_21_TABLE: &str = r#"Saved conversations: 2 (total 12 KB)

ID                                    SIZE   MODIFIED          STATUS  TITLE
11111111-2222-3333-4444-555555555555  4 B    2026-12-02 13:43  idle    (untitled)
aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee  12 KB  2026-12-02 13:44  active  Implement AGY P1
"#;

    #[test]
    fn parses_captured_1_5_21_conversations_table() {
        let parsed = parse_conversations_list_output(CAPTURED_1_5_21_TABLE, 50, false);
        assert_eq!(parsed.reported_total, Some(2));
        assert_eq!(parsed.completeness, IndexCompleteness::Complete);
        assert_eq!(parsed.items.len(), 2);
        assert!(parsed.items[0].id_complete);
        assert_eq!(
            parsed.items[0].conversation_id,
            "11111111-2222-3333-4444-555555555555"
        );
        assert_eq!(parsed.items[0].native_status.as_deref(), Some("idle"));
        assert_eq!(parsed.items[1].native_status.as_deref(), Some("active"));
        assert_eq!(parsed.items[1].title.as_deref(), Some("Implement AGY P1"));
    }

    #[test]
    fn flags_truncated_display_ids_and_partial_results() {
        let truncated_table = r#"Saved conversations: 5 (total 1 MB)

ID           SIZE  MODIFIED          STATUS  TITLE
11111111...  4 B   2026-12-02 13:43  idle    Truncated ID
"#;
        let parsed = parse_conversations_list_output(truncated_table, 50, false);
        assert_eq!(parsed.completeness, IndexCompleteness::Partial);
        assert_eq!(parsed.items.len(), 1);
        assert!(!parsed.items[0].id_complete);
    }

    #[test]
    fn parses_empty_saved_conversations_cleanly() {
        let parsed = parse_conversations_list_output("No saved conversations found.\n", 50, false);
        assert_eq!(parsed.reported_total, Some(0));
        assert_eq!(parsed.completeness, IndexCompleteness::Complete);
        assert!(parsed.items.is_empty());
    }

    #[test]
    fn unrecognized_table_format_reports_unsupported() {
        let parsed = parse_conversations_list_output("some unknown format output\n", 50, false);
        assert_eq!(parsed.completeness, IndexCompleteness::Unsupported);
    }
}
