//! P1-C: AGY native semantic Conversation projection (#4873).
//!
//! ## Single file-read owner
//!
//! This module consumes [`crate::transcript::read_transcript_page`] and NEVER
//! opens transcript files directly. It decodes AGY's native trajectory records
//! (`step_index`, `source`, `type`, `status`, `created_at`, `content`,
//! `thinking`, `tool_calls`, `truncated_fields`, token counters, and unknown
//! fields) without importing Claude message types or fabricating messages.
//!
//! ## Standard vs Full transcript selection
//!
//! Standard (`transcript.jsonl`) and Full (`transcript_full.jsonl`) are NEVER
//! automatically concatenated. We select one documented preferred source
//! (`Full` when present and readable, otherwise `Standard`, otherwise first
//! discovered) and expose its `resource_id`, `kind`, `generation`, and truthful
//! `completeness`.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::transcript::{
    read_transcript_page, AgyCompleteness, AgyTranscriptKind, AgyTranscriptMeta,
    ResolvedTranscript, TranscriptPageRead,
};

/// One semantic trajectory step projected from a physical AGY JSONL record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
pub struct AgyConversationMessage {
    /// Generation-scoped stable identity (`<generation>:<offset>`), never
    /// conflating `step_index` with a persistent global identity.
    pub item_id: String,
    /// Opaque raw record reference linking back to the physical JSONL line.
    pub record_ref: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step_index: Option<u64>,
    /// Native AGY source (e.g. `USER_EXPLICIT`, `MODEL`, `SYSTEM`, or unknown).
    pub source: String,
    /// Native AGY record type (e.g. `USER_INPUT`, `PLANNER_RESPONSE`, `GENERIC`, or unknown).
    pub record_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Number of tool calls present on this step (details remain inspectable in Raw).
    pub tool_call_count: u32,
    /// Names of truncated fields when present in compact `transcript.jsonl`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub truncated_fields: Vec<String>,
    /// True when the underlying raw record exceeded inline limits and requires
    /// raw chunk fetch to inspect full content.
    pub oversized: bool,
    /// Non-empty when the underlying physical line failed JSON parsing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parse_diagnostic: Option<String>,
    /// Names of any unrecognized top-level fields preserved for transparency.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unknown_fields: Vec<String>,
}

/// Outcome of projecting one page of semantic AGY conversation messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConversationProjectionRead {
    Ready {
        source_transcript: AgyTranscriptMeta,
        messages: Vec<AgyConversationMessage>,
        next_cursor: Option<String>,
        has_more: bool,
        partial_tail: bool,
        completeness: AgyCompleteness,
    },
    StaleCursor {
        source_transcript: AgyTranscriptMeta,
        reason: String,
    },
    Error(String),
}

/// Select the preferred readable transcript resource for semantic projection
/// without ever concatenating `Standard` and `Full`.
pub fn select_preferred_transcript(
    transcripts: &[ResolvedTranscript],
) -> Option<&ResolvedTranscript> {
    transcripts
        .iter()
        .find(|t| t.meta.kind == AgyTranscriptKind::Full)
        .or_else(|| {
            transcripts
                .iter()
                .find(|t| t.meta.kind == AgyTranscriptKind::Standard)
        })
        .or_else(|| transcripts.first())
}

/// Project one page of semantic messages from `resolved` by consuming the
/// canonical Raw Transcript Reader.
pub fn project_conversation_page(
    resolved: &ResolvedTranscript,
    cursor: Option<&str>,
    limit: Option<u32>,
) -> ConversationProjectionRead {
    match read_transcript_page(resolved, cursor, limit) {
        TranscriptPageRead::StaleCursor { transcript, reason } => {
            ConversationProjectionRead::StaleCursor {
                source_transcript: transcript,
                reason,
            }
        }
        TranscriptPageRead::Error(e) => ConversationProjectionRead::Error(e),
        TranscriptPageRead::Ready {
            transcript,
            records,
            next_cursor,
            has_more,
            partial_tail,
        } => {
            let mut completeness = transcript.completeness;
            let mut messages = Vec::with_capacity(records.len());

            for rec in records {
                let item_id = format!("{}:{}", transcript.generation, rec.offset);

                let Some(raw_text) = rec.raw.as_deref() else {
                    // Oversized record: preserve honest placeholder without fabricating content.
                    messages.push(AgyConversationMessage {
                        item_id,
                        record_ref: rec.record_ref,
                        step_index: None,
                        source: "UNKNOWN".to_string(),
                        record_type: "OVERSIZED_RECORD".to_string(),
                        status: None,
                        created_at: None,
                        content: None,
                        thinking: None,
                        model: None,
                        tool_call_count: 0,
                        truncated_fields: Vec::new(),
                        oversized: true,
                        parse_diagnostic: rec.parse_diagnostic,
                        unknown_fields: Vec::new(),
                    });
                    continue;
                };

                match serde_json::from_str::<Value>(raw_text) {
                    Ok(Value::Object(obj)) => {
                        let msg = decode_trajectory_object(
                            item_id,
                            rec.record_ref,
                            &obj,
                            rec.oversized,
                            rec.parse_diagnostic,
                        );
                        if !msg.truncated_fields.is_empty() {
                            completeness = AgyCompleteness::Partial;
                        }
                        messages.push(msg);
                    }
                    _ => {
                        messages.push(AgyConversationMessage {
                            item_id,
                            record_ref: rec.record_ref,
                            step_index: None,
                            source: "UNKNOWN".to_string(),
                            record_type: "MALFORMED_RECORD".to_string(),
                            status: None,
                            created_at: None,
                            content: None,
                            thinking: None,
                            model: None,
                            tool_call_count: 0,
                            truncated_fields: Vec::new(),
                            oversized: rec.oversized,
                            parse_diagnostic: rec
                                .parse_diagnostic
                                .or_else(|| Some("record_not_json_object".to_string())),
                            unknown_fields: Vec::new(),
                        });
                    }
                }
            }

            if partial_tail {
                completeness = AgyCompleteness::Partial;
            }

            ConversationProjectionRead::Ready {
                source_transcript: transcript,
                messages,
                next_cursor,
                has_more,
                partial_tail,
                completeness,
            }
        }
    }
}

const KNOWN_TRAJECTORY_KEYS: &[&str] = &[
    "step_index",
    "source",
    "type",
    "status",
    "created_at",
    "content",
    "thinking",
    "model",
    "tool_calls",
    "truncated_fields",
    "input_tokens",
    "output_tokens",
    "cache_read_tokens",
    "exit_code",
    "error",
    "error_code",
    "response_id",
    "media",
];

fn decode_trajectory_object(
    item_id: String,
    record_ref: String,
    obj: &Map<String, Value>,
    oversized: bool,
    parse_diagnostic: Option<String>,
) -> AgyConversationMessage {
    let step_index = obj.get("step_index").and_then(Value::as_u64);
    let source = obj
        .get("source")
        .and_then(Value::as_str)
        .unwrap_or("UNKNOWN")
        .to_string();
    let record_type = obj
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("UNKNOWN")
        .to_string();
    let status = obj
        .get("status")
        .and_then(Value::as_str)
        .map(str::to_string);
    let created_at = obj
        .get("created_at")
        .and_then(Value::as_str)
        .map(str::to_string);
    let content = obj
        .get("content")
        .and_then(Value::as_str)
        .map(str::to_string);
    let thinking = obj
        .get("thinking")
        .and_then(Value::as_str)
        .map(str::to_string);
    let model = obj.get("model").and_then(Value::as_str).map(str::to_string);
    let tool_call_count = obj
        .get("tool_calls")
        .and_then(Value::as_array)
        .map_or(0, |a| u32::try_from(a.len()).unwrap_or(u32::MAX));
    let truncated_fields = obj
        .get("truncated_fields")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    let mut unknown_fields: Vec<String> = obj
        .keys()
        .filter(|k| !KNOWN_TRAJECTORY_KEYS.contains(&k.as_str()))
        .cloned()
        .collect();
    unknown_fields.sort();

    AgyConversationMessage {
        item_id,
        record_ref,
        step_index,
        source,
        record_type,
        status,
        created_at,
        content,
        thinking,
        model,
        tool_call_count,
        truncated_fields,
        oversized,
        parse_diagnostic,
        unknown_fields,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security::agy_conversation_logs_dir;
    use crate::transcript::discover_transcripts;
    use std::fs;

    const CONV_ID: &str = "11111111-2222-3333-4444-555555555555";

    #[test]
    fn projects_captured_1_5_21_trajectory_records_and_preserves_unknown_fields() {
        let dir = tempfile::tempdir().unwrap();
        let logs = agy_conversation_logs_dir(dir.path(), CONV_ID).unwrap();
        fs::create_dir_all(&logs).unwrap();
        let fixture = concat!(
            "{\"step_index\":0,\"source\":\"USER_EXPLICIT\",\"type\":\"USER_INPUT\",\"status\":\"DONE\",\"created_at\":\"2026-12-02T05:40:00Z\",\"content\":\"ship4873\"}\n",
            "{\"step_index\":1,\"source\":\"MODEL\",\"type\":\"PLANNER_RESPONSE\",\"status\":\"DONE\",\"created_at\":\"2026-12-02T05:40:05Z\",\"model\":\"gemini\",\"thinking\":\"plan\",\"tool_calls\":[{\"name\":\"read_file\"}],\"custom_future_field\":true}\n",
            "{\"step_index\":2,\"source\":\"MODEL\",\"type\":\"GENERIC\",\"status\":\"DONE\",\"content\":\"ok\",\"truncated_fields\":[\"content\"]}\n"
        );
        fs::write(logs.join("transcript.jsonl"), fixture).unwrap();

        let transcripts = discover_transcripts(dir.path(), CONV_ID, None).unwrap();
        let preferred = select_preferred_transcript(&transcripts).unwrap();

        match project_conversation_page(preferred, None, Some(10)) {
            ConversationProjectionRead::Ready {
                messages,
                completeness,
                ..
            } => {
                assert_eq!(messages.len(), 3);
                assert_eq!(messages[0].source, "USER_EXPLICIT");
                assert_eq!(messages[0].record_type, "USER_INPUT");
                assert_eq!(messages[1].tool_call_count, 1);
                assert_eq!(messages[1].unknown_fields, vec!["custom_future_field"]);
                assert_eq!(messages[2].truncated_fields, vec!["content"]);
                assert_eq!(completeness, AgyCompleteness::Partial);
            }
            other => panic!("expected Ready, got {other:?}"),
        }
    }

    #[test]
    fn prefers_full_over_standard_without_concatenating() {
        let dir = tempfile::tempdir().unwrap();
        let logs = agy_conversation_logs_dir(dir.path(), CONV_ID).unwrap();
        fs::create_dir_all(&logs).unwrap();
        fs::write(logs.join("transcript.jsonl"), "{\"step_index\":0}\n").unwrap();
        fs::write(logs.join("transcript_full.jsonl"), "{\"step_index\":0}\n").unwrap();

        let transcripts = discover_transcripts(dir.path(), CONV_ID, None).unwrap();
        assert_eq!(transcripts.len(), 2);
        let preferred = select_preferred_transcript(&transcripts).unwrap();
        assert_eq!(preferred.meta.kind, AgyTranscriptKind::Full);
    }

    #[test]
    fn recognizes_1_6_5_trajectory_fields_without_false_unknown_fields() {
        let dir = tempfile::tempdir().unwrap();
        let logs = agy_conversation_logs_dir(dir.path(), CONV_ID).unwrap();
        fs::create_dir_all(&logs).unwrap();
        let fixture = concat!(
            "{\"step_index\":0,\"source\":\"MODEL\",\"type\":\"PLANNER_RESPONSE\",\"status\":\"DONE\",\"created_at\":\"2026-12-29T05:40:00Z\",\"response_id\":\"resp-1\",\"model\":\"gemini\",\"thinking\":\"plan\",\"tool_calls\":[{\"name\":\"run_command\",\"args\":\"{}\"}]}\n",
            "{\"step_index\":1,\"source\":\"MODEL\",\"type\":\"GENERIC\",\"status\":\"ERROR\",\"created_at\":\"2026-12-29T05:40:01Z\",\"content\":\"failed\",\"exit_code\":1,\"error\":\"boom\",\"media\":[{\"mime_type\":\"image/png\",\"uri\":\"file:///tmp/x.png\"}]}\n",
            "{\"step_index\":2,\"source\":\"SYSTEM\",\"type\":\"ERROR_MESSAGE\",\"status\":\"ERROR\",\"created_at\":\"2026-12-29T05:40:02Z\",\"error_code\":\"E_RATE\",\"error\":\"limit\",\"future_unknown_key\":42}\n"
        );
        fs::write(logs.join("transcript_full.jsonl"), fixture).unwrap();

        let transcripts = discover_transcripts(dir.path(), CONV_ID, None).unwrap();
        let preferred = select_preferred_transcript(&transcripts).unwrap();

        match project_conversation_page(preferred, None, Some(10)) {
            ConversationProjectionRead::Ready { messages, .. } => {
                assert_eq!(messages.len(), 3);
                assert!(messages[0].unknown_fields.is_empty());
                assert!(messages[1].unknown_fields.is_empty());
                assert_eq!(messages[2].unknown_fields, vec!["future_unknown_key"]);
            }
            other => panic!("expected Ready, got {other:?}"),
        }
    }
}
