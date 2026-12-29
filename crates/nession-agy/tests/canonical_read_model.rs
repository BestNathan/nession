//! Sanitized conformance fixtures for the AGY single canonical transcript
//! reader and adapter (#5709, SC-01..SC-03).

use std::fs;
use std::path::Path;

use nession_agy::conversations::{
    AgyConversationSummary, ConversationIndexSource, IndexCompleteness, ParsedConversationList,
};
use nession_agy::history::{
    empty_live_canonical_messages, list_canonical_conversations_in_root,
    read_canonical_messages_in_root, read_canonical_messages_in_root_with_limits,
};
use nession_agy::transcript::RECORD_SEMANTIC_PARSE_CEILING;
use nession_coding_agent::read_model::{
    AttachmentKind, IdentityProvenance, MessageActor, MessageBlock, MessageRole, ObservedBinding,
    PayloadAvailability, PayloadFormat, ProjectionFilter, ReadLimits, RuntimeStatusCategory,
    ToolCorrelation, ToolOutcome, TurnRefProvenance, MAX_REASONING_SUMMARY_BYTES,
};
use nession_coding_agent::read_pagination::{
    diff_snapshots, page_messages, CanonicalMessageQuery, CanonicalPageOutcome, DeltaOp,
    PageDirection, SnapshotResetReason,
};
use nession_coding_agent::unified::to_wire_message_record;
use nession_coding_agent::{Completeness, ConversationRef, HistoryScope};
use nession_protocol::contracts::coding_agent::MessageBlockV3;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const CONV_ID: &str = "11111111-2222-3333-4444-555555555555";

fn scope() -> HistoryScope {
    HistoryScope {
        agent_id: "agent-1".into(),
        provider_id: "agy".into(),
        storage_scope_id: "scope-agy".into(),
    }
}

fn conv_ref() -> ConversationRef {
    ConversationRef {
        scope: scope(),
        provider_conversation_id: CONV_ID.into(),
    }
}

fn write_transcript(root: &Path, filename: &str, body: &str) -> TestResult {
    let dir = root
        .join("brain")
        .join(CONV_ID)
        .join(".system_generated")
        .join("logs");
    fs::create_dir_all(&dir)?;
    fs::write(dir.join(filename), body)?;
    Ok(())
}

#[test]
fn agy_conformance_covers_full_preference_privacy_pairing_sidechain_and_malformed() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("antigravity-cli");
    fs::create_dir_all(&root)?;

    // Standard compact transcript should be skipped when Full is present.
    write_transcript(
        &root,
        "transcript.jsonl",
        "{\"step_index\":0,\"source\":\"USER_EXPLICIT\",\"type\":\"USER_INPUT\",\"content\":\"compact\",\"truncated_fields\":[\"content\"]}\n",
    )?;

    let full_lines = [
        r#"{"step_index":0,"turn_id":"t-1","source":"USER_EXPLICIT","type":"USER_INPUT","created_at":"2026-12-20T00:00:01Z","content":"Hello with Bearer agy_secret_999999","attachments":[{"name":"doc.md","media_type":"text/markdown","url":"data:text/plain;base64,AAAA"}]}"#,
        r#"{"step_index":1,"turn_id":"t-1","source":"MODEL","type":"PLANNER_RESPONSE","created_at":"2026-12-20T00:00:02Z","thinking":"Reasoning with Bearer think_secret_888888","content":"Checking","tool_calls":[{"id":"c-1","name":"read_file","arguments":{"path":"/tmp/x"}}]}"#,
        r#"{"step_index":2,"turn_id":"t-1","source":"TOOL","type":"TOOL_RESULT","tool_call_id":"c-1","is_error":false,"result":{"output":"file body"}}"#,
        r#"{"step_index":3,"turn_id":"t-1","source":"MODEL","type":"PLANNER_RESPONSE","reasoning_summary":"Brief authorized AGY summary","tool_calls":[{"id":"c-unpaired","name":"search"}]}"#,
        r#"{"step_index":4,"source":"SUBAGENT","parent_step_index":3,"subagent_id":"sub-9","content":"delegated result"}"#,
        r#"{"source":"UNKNOWN","type":"FUTURE_AGY_TYPE"}"#,
        r#"{corrupt-json"#,
    ];
    write_transcript(
        &root,
        "transcript_full.jsonl",
        &format!("{}\n", full_lines.join("\n")),
    )?;

    let hist = list_canonical_conversations_in_root(&scope(), &root, None)?;
    assert_eq!(hist.items.len(), 1);
    assert_eq!(hist.items[0].binding, ObservedBinding::Unbound);

    let snap = read_canonical_messages_in_root(&conv_ref(), &root)?;
    assert_eq!(snap.conversation.source.source_kind, "agy_transcript_full");
    assert_eq!(snap.conversation.binding, ObservedBinding::Unbound);
    assert_eq!(snap.coverage.source_completeness, Completeness::Partial);
    assert_eq!(snap.coverage.malformed_records, 1);
    assert!(snap
        .coverage
        .applied_filters
        .contains(&ProjectionFilter::SecretsRedacted));

    // Must not concatenate Standard + Full, and secrets in content or thinking must be redacted.
    let serialized = serde_json::to_string(&snap.items)?;
    assert!(!serialized.contains("\"compact\""));
    assert!(!serialized.contains("think_secret_888888"));
    assert!(!serialized.contains("agy_secret_999999"));
    assert!(!serialized.contains("data:text/plain;base64"));
    assert!(serialized.contains("Brief authorized AGY summary"));

    // Owner decision 3=B: PLANNER_RESPONSE.thinking maps to bounded redacted
    // ReasoningSummary with authorization_source = "agy_thinking".
    assert!(matches!(
        &snap.items[1].blocks[1],
        MessageBlock::ReasoningSummary {
            authorization_source,
            summary,
            ..
        } if authorization_source == "agy_thinking"
            && summary.metadata.redacted
            && summary.content.contains("Reasoning with")
            && !summary.content.contains("think_secret_888888")
    ));

    // Step 0: native step UID, TurnRef provenance, safe attachment metadata.
    let s0 = &snap.items[0];
    assert_eq!(s0.identity_provenance, IdentityProvenance::NativeUid);
    assert_eq!(s0.role, MessageRole::User);
    assert_eq!(s0.actor, MessageActor::Human);
    assert_eq!(
        s0.turn_ref
            .as_ref()
            .map(|t| (t.turn_id.as_str(), t.provenance)),
        Some(("t-1", TurnRefProvenance::Native))
    );
    assert!(matches!(
        &s0.blocks[1],
        MessageBlock::Attachment {
            attachment_kind: AttachmentKind::File,
            safe_ref: None,
            ..
        }
    ));

    // Cross-record tool pairing without inferred outcome on unpaired call.
    // (blocks[0] = Text, blocks[1] = ReasoningSummary, blocks[2] = ToolCall)
    assert!(matches!(
        &snap.items[1].blocks[2],
        MessageBlock::ToolCall {
            name,
            call_ref: Some(cid),
            input: Some(_),
            correlation: ToolCorrelation::Paired,
            outcome: ToolOutcome::Unknown,
            ..
        } if name == "read_file" && cid == "c-1"
    ));
    assert!(matches!(
        &snap.items[2].blocks[0],
        MessageBlock::ToolResult {
            call_ref: Some(cid),
            tool_name: Some(name),
            correlation: ToolCorrelation::Paired,
            outcome: ToolOutcome::Success,
            ..
        } if cid == "c-1" && name == "read_file"
    ));
    assert!(matches!(
        &snap.items[3].blocks[1],
        MessageBlock::ToolCall {
            correlation: ToolCorrelation::Unpaired,
            outcome: ToolOutcome::Unknown,
            ..
        }
    ));

    // Subagent record.
    assert_eq!(snap.items[4].actor, MessageActor::Subagent);
    assert!(snap.items[4].is_sidechain);
    assert_eq!(snap.items[4].parent_ref.as_deref(), Some("step:3"));

    // Unknown record without step_index uses SyntheticOffset provenance.
    assert_eq!(
        snap.items[5].identity_provenance,
        IdentityProvenance::SyntheticOffset
    );
    assert!(matches!(
        &snap.items[5].blocks[0],
        MessageBlock::Unknown { native_kind, .. } if native_kind == "UNKNOWN:FUTURE_AGY_TYPE"
    ));

    let repeat = read_canonical_messages_in_root(&conv_ref(), &root)?;
    assert_eq!(
        repeat.watermark.snapshot_digest,
        snap.watermark.snapshot_digest
    );
    Ok(())
}

#[test]
fn agy_truncated_standard_append_replace_long_history_and_empty_pending() -> TestResult {
    let pending = empty_live_canonical_messages(&conv_ref(), Some("/repo".into()));
    assert!(pending.items.is_empty());
    assert_eq!(pending.coverage.source_completeness, Completeness::Pending);

    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("antigravity-cli");
    fs::create_dir_all(&root)?;

    let body1 = concat!(
        "{\"step_index\":0,\"source\":\"USER_EXPLICIT\",\"type\":\"USER_INPUT\",\"content\":\"one\",\"truncated_fields\":[\"content\"]}\n",
        "{\"step_index\":1,\"source\":\"MODEL\",\"type\":\"PLANNER_RESPONSE\",\"content\":\"two\"}\n"
    );
    write_transcript(&root, "transcript.jsonl", body1)?;
    let snap1 = read_canonical_messages_in_root(&conv_ref(), &root)?;
    assert_eq!(snap1.coverage.source_completeness, Completeness::Partial);
    assert!(matches!(
        &snap1.items[0].blocks[0],
        MessageBlock::Text { payload, .. } if payload.truncated && payload.availability == PayloadAvailability::Truncated
    ));

    let page1_out = page_messages(
        &CanonicalMessageQuery {
            conversation_ref: conv_ref(),
            cursor: None,
            limit: Some(1),
            direction: PageDirection::Forward,
        },
        snap1.clone(),
    )?;
    let CanonicalPageOutcome::Ready { page: page1 } = page1_out else {
        panic!("expected Ready page 1");
    };
    let cursor = page1.next_cursor.ok_or("expected cursor")?;

    // Append new step + partial tail.
    let body2 = format!(
        "{body1}{{\"step_index\":2,\"source\":\"USER_EXPLICIT\",\"type\":\"USER_INPUT\",\"content\":\"three\"}}\n{{\"step_index\":3"
    );
    write_transcript(&root, "transcript.jsonl", &body2)?;
    let snap2 = read_canonical_messages_in_root(&conv_ref(), &root)?;
    assert_eq!(snap2.source_generation, snap1.source_generation);
    assert!(snap2.coverage.partial_tail);

    let page2_out = page_messages(
        &CanonicalMessageQuery {
            conversation_ref: conv_ref(),
            cursor: Some(cursor.clone()),
            limit: Some(5),
            direction: PageDirection::Forward,
        },
        snap2.clone(),
    )?;
    let CanonicalPageOutcome::Ready { page: page2 } = page2_out else {
        panic!("expected Ready page 2");
    };
    assert!(page2.append_detected);
    assert_eq!(page2.items.len(), 2);

    let delta = diff_snapshots(&snap1, &snap2);
    assert!(delta.reset_required.is_none());
    assert!(matches!(delta.ops.as_slice(), [DeltaOp::Append { .. }]));

    // Replace first line -> new source_generation -> SourceReplaced reset.
    let replaced = "{\"step_index\":0,\"source\":\"USER_EXPLICIT\",\"type\":\"USER_INPUT\",\"content\":\"replaced\"}\n";
    write_transcript(&root, "transcript.jsonl", replaced)?;
    let snap3 = read_canonical_messages_in_root(&conv_ref(), &root)?;
    assert_ne!(snap3.source_generation, snap1.source_generation);
    let reset_out = page_messages(
        &CanonicalMessageQuery {
            conversation_ref: conv_ref(),
            cursor: Some(cursor),
            limit: Some(1),
            direction: PageDirection::Forward,
        },
        snap3,
    )?;
    assert!(matches!(
        reset_out,
        CanonicalPageOutcome::ResetRequired {
            reason: SnapshotResetReason::SourceReplaced,
            ..
        }
    ));

    // Long history boundary caps retained window explicitly.
    let many = (0..8)
        .map(|i| format!("{{\"step_index\":{i},\"source\":\"USER_EXPLICIT\",\"type\":\"USER_INPUT\",\"content\":\"m{i}\"}}"))
        .collect::<Vec<_>>()
        .join("\n");
    write_transcript(&root, "transcript.jsonl", &format!("{many}\n"))?;
    let capped = read_canonical_messages_in_root_with_limits(
        &conv_ref(),
        &root,
        ReadLimits {
            max_snapshot_items: 3,
            max_snapshot_bytes: 1024 * 1024,
        },
    )?;
    assert_eq!(capped.items.len(), 3);
    assert!(capped.boundary.older_history_truncated);
    assert_eq!(capped.boundary.omitted_older_records, Some(5));
    Ok(())
}

#[test]
fn agy_1_6_5_all_six_record_pairs_positional_pairing_media_and_args_unwrapping() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("antigravity-cli");
    fs::create_dir_all(&root)?;

    let long_thinking = format!("thought {}", "t".repeat(MAX_REASONING_SUMMARY_BYTES + 256));
    let lines = [
        // 1. USER_INPUT with XML metadata wrappers
        r#"{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","created_at":"2026-12-29T05:00:00Z","content":"<USER_REQUEST>\nFix AGY parser\n</USER_REQUEST>\n<ADDITIONAL_METADATA>The current local time is: 2026-12-29T13:00:00+08:00</ADDITIONAL_METADATA>\n<USER_SETTINGS_CHANGE>Model changed</USER_SETTINGS_CHANGE>"}"#.to_string(),
        // 2. SYSTEM_MESSAGE with outer wrapper (1=B full System Text + redaction)
        r#"{"step_index":1,"source":"SYSTEM","type":"SYSTEM_MESSAGE","status":"DONE","created_at":"2026-12-29T05:00:01Z","content":"<SYSTEM_MESSAGE>\nPolicy directive with Bearer sys_secret_123456\n</SYSTEM_MESSAGE>"}"#.to_string(),
        // 3. CHECKPOINT -> RuntimeStatus(Checkpoint)
        r#"{"step_index":2,"source":"SYSTEM","type":"CHECKPOINT","status":"DONE","created_at":"2026-12-29T05:00:02Z","content":"Snapshot saved"}"#.to_string(),
        // 4. ERROR_MESSAGE -> RuntimeStatus(Runtime) with error_code and redacted error
        r#"{"step_index":3,"source":"SYSTEM","type":"ERROR_MESSAGE","status":"ERROR","created_at":"2026-12-29T05:00:03Z","error_code":"RATE_LIMIT","error":"Quota exceeded Bearer err_tok_987654"}"#.to_string(),
        // 5. PLANNER_RESPONSE with long thinking + 2 tool_calls (double-JSON-encoded & single-JSON-encoded)
        format!(
            r#"{{"step_index":4,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-29T05:00:04Z","content":"Running tools","thinking":"{long_thinking}","tool_calls":[{{"name":"run_command","args":"\"{{\\\"CommandLine\\\":\\\"git status\\\",\\\"WaitMsBeforeAsync\\\":5000}}\""}},{{"name":"read_file","args":"{{\"Path\":\"src/main.rs\"}}"}}]}}"#
        ),
        // 6. GENERIC #0 (pairs with agy:step:4:tc:0, success, Created At stripped, media[])
        r#"{"step_index":5,"source":"MODEL","type":"GENERIC","status":"DONE","created_at":"2026-12-29T05:00:05Z","exit_code":0,"content":"Created At: 2026-12-29T05:00:05Z\nCompleted At: 2026-12-29T05:00:05Z\non branch main","media":[{"mime_type":"image/png","uri":"file:///Users/admin/shot.png"},{"mime_type":"application/pdf","uri":"https://example.com/report.pdf"}]}"#.to_string(),
        // 7. GENERIC #1 (pairs with agy:step:4:tc:1, error via exit_code != 0)
        r#"{"step_index":6,"source":"MODEL","type":"GENERIC","status":"DONE","created_at":"2026-12-29T05:00:06Z","exit_code":2,"content":"partial out","error":"permission denied"}"#.to_string(),
        // 8. Excess/orphan GENERIC #2 (no remaining pending call_ref -> call_ref: None)
        r#"{"step_index":7,"source":"MODEL","type":"GENERIC","status":"RUNNING","created_at":"2026-12-29T05:00:07Z","content":"Created At: 2026-12-29T05:00:07Z\nstill running"}"#.to_string(),
        // 9. Plain unwrapped USER_INPUT + CANCELED/INVALID status check
        r#"{"step_index":8,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","created_at":"2026-12-29T05:00:08Z","content":"Plain follow-up"}"#.to_string(),
        r#"{"step_index":9,"source":"MODEL","type":"GENERIC","status":"CANCELED","created_at":"2026-12-29T05:00:09Z","content":"cancelled by user"}"#.to_string(),
        r#"{"step_index":10,"source":"MODEL","type":"GENERIC","status":"INVALID","created_at":"2026-12-29T05:00:10Z","content":"invalid args"}"#.to_string(),
        // 10. PLANNER_RESPONSE with plain string args (should stay Text without failing)
        r#"{"step_index":11,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-29T05:00:11Z","content":"Final assistant summary","tool_calls":[{"name":"custom_tool","args":"plain-non-json-arg"}]}"#.to_string(),
    ];

    write_transcript(
        &root,
        "transcript_full.jsonl",
        &format!("{}\n", lines.join("\n")),
    )?;

    let snap = read_canonical_messages_in_root(&conv_ref(), &root)?;
    assert_eq!(snap.items.len(), 12);
    assert!(snap
        .coverage
        .applied_filters
        .contains(&ProjectionFilter::MetadataRecordsAbsorbed));
    assert!(snap
        .coverage
        .applied_filters
        .contains(&ProjectionFilter::SecretsRedacted));
    assert!(snap
        .coverage
        .applied_filters
        .contains(&ProjectionFilter::PayloadBounded));

    // Step 0: USER_INPUT extracted cleanly
    assert_eq!(snap.items[0].role, MessageRole::User);
    assert!(matches!(
        &snap.items[0].blocks[0],
        MessageBlock::Text { text, .. } if text == "Fix AGY parser"
    ));

    // Step 1: SYSTEM_MESSAGE stripped wrapper, full redacted System Text
    assert_eq!(snap.items[1].role, MessageRole::System);
    assert!(matches!(
        &snap.items[1].blocks[0],
        MessageBlock::Text { text, payload, .. }
            if !text.contains("<SYSTEM_MESSAGE>")
                && text.contains("Policy directive")
                && !text.contains("sys_secret_123456")
                && payload.redacted
    ));

    // Step 2: CHECKPOINT -> RuntimeStatus(Checkpoint)
    assert_eq!(snap.items[2].role, MessageRole::System);
    assert!(matches!(
        &snap.items[2].blocks[0],
        MessageBlock::RuntimeStatus {
            category: RuntimeStatusCategory::Checkpoint,
            native_name,
            summary: Some(s),
            ..
        } if native_name == "CHECKPOINT" && s.contains("Snapshot saved")
    ));

    // Step 3: ERROR_MESSAGE -> RuntimeStatus(Runtime) preserving error_code & redacted error
    assert_eq!(snap.items[3].role, MessageRole::System);
    assert!(matches!(
        &snap.items[3].blocks[0],
        MessageBlock::RuntimeStatus {
            category: RuntimeStatusCategory::Runtime,
            native_name,
            summary: Some(s),
            ..
        } if native_name == "ERROR_MESSAGE"
            && s.contains("[RATE_LIMIT]")
            && s.contains("Quota exceeded")
            && !s.contains("err_tok_987654")
    ));

    // Step 4: PLANNER_RESPONSE bounded thinking + unwrapped double-JSON tool call args
    assert_eq!(snap.items[4].role, MessageRole::Assistant);
    assert!(matches!(
        &snap.items[4].blocks[1],
        MessageBlock::ReasoningSummary {
            authorization_source,
            summary,
            ..
        } if authorization_source == "agy_thinking"
            && summary.metadata.truncated
            && summary.content.len() <= MAX_REASONING_SUMMARY_BYTES
    ));
    let wire_planner = to_wire_message_record(&snap.items[4]);
    assert!(wire_planner.blocks.iter().any(|b| matches!(
        b,
        MessageBlockV3::ReasoningSummary {
            provider_authorized_visible: true,
            ..
        }
    )));
    assert!(matches!(
        &snap.items[4].blocks[2],
        MessageBlock::ToolCall {
            name,
            call_ref: Some(cref),
            input: Some(inp),
            correlation: ToolCorrelation::Paired,
            ..
        } if name == "run_command"
            && cref == "agy:step:4:tc:0"
            && inp.metadata.format == PayloadFormat::Json
            && inp.content.contains("\"CommandLine\": \"git status\"")
    ));
    assert!(matches!(
        &snap.items[4].blocks[3],
        MessageBlock::ToolCall {
            name,
            call_ref: Some(cref),
            input: Some(inp),
            correlation: ToolCorrelation::Paired,
            ..
        } if name == "read_file"
            && cref == "agy:step:4:tc:1"
            && inp.metadata.format == PayloadFormat::Json
            && inp.content.contains("\"Path\": \"src/main.rs\"")
    ));

    // Step 5: GENERIC #0 paired with tool_name backfilled, Created At stripped, media[] sanitized
    assert_eq!(snap.items[5].role, MessageRole::Tool);
    assert!(matches!(
        &snap.items[5].blocks[0],
        MessageBlock::ToolResult {
            call_ref: Some(cref),
            tool_name: Some(tname),
            outcome: ToolOutcome::Success,
            correlation: ToolCorrelation::Paired,
            output: Some(out),
            ..
        } if cref == "agy:step:4:tc:0"
            && tname == "run_command"
            && !out.content.contains("Created At:")
            && out.content.contains("on branch main")
    ));
    assert!(matches!(
        &snap.items[5].blocks[1],
        MessageBlock::Attachment {
            attachment_kind: AttachmentKind::Image,
            name: Some(name),
            media_type: Some(mt),
            safe_ref: None,
            ..
        } if name == "shot.png" && mt == "image/png"
    ));
    assert!(matches!(
        &snap.items[5].blocks[2],
        MessageBlock::Attachment {
            attachment_kind: AttachmentKind::File,
            safe_ref: Some(sr),
            ..
        } if sr == "https://example.com/report.pdf"
    ));

    // Step 6: GENERIC #1 paired, Error outcome from exit_code=2 & error field combined
    assert!(matches!(
        &snap.items[6].blocks[0],
        MessageBlock::ToolResult {
            call_ref: Some(cref),
            tool_name: Some(tname),
            outcome: ToolOutcome::Error,
            correlation: ToolCorrelation::Paired,
            output: Some(out),
            ..
        } if cref == "agy:step:4:tc:1"
            && tname == "read_file"
            && out.content.contains("partial out")
            && out.content.contains("permission denied")
    ));

    // Step 7: Excess/orphan GENERIC #2 has call_ref: None and outcome Unknown (RUNNING)
    assert!(matches!(
        &snap.items[7].blocks[0],
        MessageBlock::ToolResult {
            call_ref: None,
            outcome: ToolOutcome::Unknown,
            correlation: ToolCorrelation::Unknown,
            ..
        }
    ));

    // Step 8: Unwrapped USER_INPUT preserved verbatim
    assert!(matches!(
        &snap.items[8].blocks[0],
        MessageBlock::Text { text, .. } if text == "Plain follow-up"
    ));

    // Steps 9 & 10: CANCELED and INVALID -> ToolOutcome::Error
    assert!(matches!(
        &snap.items[9].blocks[0],
        MessageBlock::ToolResult {
            outcome: ToolOutcome::Error,
            ..
        }
    ));
    assert!(matches!(
        &snap.items[10].blocks[0],
        MessageBlock::ToolResult {
            outcome: ToolOutcome::Error,
            ..
        }
    ));

    // Step 11: plain string args stay PayloadFormat::Text without failing
    assert!(matches!(
        &snap.items[11].blocks[1],
        MessageBlock::ToolCall {
            input: Some(inp),
            ..
        } if inp.metadata.format == PayloadFormat::Text && inp.content == "plain-non-json-arg"
    ));

    // last_message_preview comes from User/Assistant Text only (never tool output)
    assert_eq!(
        snap.conversation.last_message_preview.as_deref(),
        Some("Final assistant summary")
    );
    Ok(())
}

#[test]
fn agy_metadata_fusion_retains_internal_and_populates_list_and_detail() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("antigravity-cli");
    let cache_dir = root.join("cache");
    fs::create_dir_all(&cache_dir)?;

    let internal_id = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
    let metadata_json = format!(
        r#"{{
            "{CONV_ID}": {{
                "UpdatedAt": "2026-12-29T06:30:00Z",
                "CreatedAt": "2026-12-29T04:00:00Z",
                "is_internal": false,
                "summary": {{
                    "Title": "Canonical AGY Alignment",
                    "Preview": "Cached preview text",
                    "WorkspaceURIs": ["file:///Users/dev/nession%20repo"]
                }}
            }},
            "{internal_id}": {{
                "UpdatedAt": "2026-12-29T06:00:00Z",
                "is_internal": true,
                "summary": {{
                    "Title": "Internal Agent Run",
                    "WorkspaceURIs": ["file:///Users/dev/internal"]
                }}
            }}
        }}"#
    );
    fs::write(cache_dir.join("conversation_metadata.json"), metadata_json)?;

    // Transcript ends with a tool result ("Created At: ...") — must NOT pollute preview!
    write_transcript(
        &root,
        "transcript_full.jsonl",
        concat!(
            r#"{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","created_at":"2026-12-29T05:00:00Z","content":"<USER_REQUEST>Align protocol</USER_REQUEST>"}"#,
            "\n",
            r#"{"step_index":1,"source":"MODEL","type":"GENERIC","status":"DONE","created_at":"2026-12-29T06:10:00Z","content":"Created At: 2026-12-29T06:10:00Z\ntool output body"}"#,
            "\n"
        ),
    )?;

    let cli_list = ParsedConversationList {
        items: vec![AgyConversationSummary {
            conversation_id: CONV_ID.to_string(),
            id_complete: true,
            title: Some("(untitled)".to_string()),
            size_display: Some("4 KB".to_string()),
            modified_display: Some("2026-12-29 14:30".to_string()),
            native_status: Some("idle".to_string()),
            workspace: None,
            source: ConversationIndexSource::CliList,
        }],
        reported_total: Some(1),
        completeness: IndexCompleteness::Complete,
        warnings: Vec::new(),
    };

    let list_snap = list_canonical_conversations_in_root(&scope(), &root, Some(&cli_list))?;
    // Owner decision 2=B: both normal and is_internal:true conversations appear.
    assert_eq!(list_snap.items.len(), 2);
    let main_item = list_snap
        .items
        .iter()
        .find(|i| i.conversation_ref.provider_conversation_id == CONV_ID)
        .ok_or("missing main item")?;
    assert_eq!(main_item.title.as_deref(), Some("Canonical AGY Alignment"));
    assert_eq!(main_item.cwd.as_deref(), Some("/Users/dev/nession repo"));
    assert_eq!(
        main_item.last_message_preview.as_deref(),
        Some("Cached preview text")
    );
    assert_eq!(
        main_item.created_at.map(|d| d.to_rfc3339()).as_deref(),
        Some("2026-12-29T04:00:00+00:00")
    );

    let internal_item = list_snap
        .items
        .iter()
        .find(|i| i.conversation_ref.provider_conversation_id == internal_id)
        .ok_or("missing internal item")?;
    assert_eq!(internal_item.title.as_deref(), Some("Internal Agent Run"));
    assert_eq!(internal_item.cwd.as_deref(), Some("/Users/dev/internal"));

    let detail = read_canonical_messages_in_root(&conv_ref(), &root)?;
    assert_eq!(
        detail.conversation.title.as_deref(),
        Some("Canonical AGY Alignment")
    );
    assert_eq!(
        detail.conversation.cwd.as_deref(),
        Some("/Users/dev/nession repo")
    );
    assert_eq!(
        detail
            .conversation
            .created_at
            .map(|d| d.to_rfc3339())
            .as_deref(),
        Some("2026-12-29T04:00:00+00:00")
    );
    assert_eq!(
        detail.conversation.last_message_preview.as_deref(),
        Some("Align protocol")
    );
    Ok(())
}

#[test]
fn agy_bounded_large_record_parsing_preserves_pairing_and_degrades_above_ceiling() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("antigravity-cli");
    fs::create_dir_all(&root)?;

    let medium_output = "m".repeat(96 * 1024); // > 64 KiB, < 512 KiB
    let huge_output = "h".repeat(RECORD_SEMANTIC_PARSE_CEILING + 4096); // > 512 KiB
    let body = format!(
        concat!(
            "{{\"step_index\":0,\"source\":\"MODEL\",\"type\":\"PLANNER_RESPONSE\",\"created_at\":\"2026-12-29T07:00:00Z\",\"tool_calls\":[{{\"name\":\"run_command\",\"args\":\"{{\\\"CommandLine\\\":\\\"cat big.log\\\"}}\"}}]}}\n",
            "{{\"step_index\":1,\"source\":\"MODEL\",\"type\":\"GENERIC\",\"status\":\"DONE\",\"created_at\":\"2026-12-29T07:00:01Z\",\"exit_code\":0,\"content\":\"Created At: 2026-12-29T07:00:01Z\\n{medium_output}\"}}\n",
            "{{\"step_index\":2,\"source\":\"MODEL\",\"type\":\"GENERIC\",\"status\":\"DONE\",\"created_at\":\"2026-12-29T07:00:02Z\",\"content\":\"{huge_output}\"}}\n"
        ),
        medium_output = medium_output,
        huge_output = huge_output,
    );
    write_transcript(&root, "transcript_full.jsonl", &body)?;

    let snap = read_canonical_messages_in_root(&conv_ref(), &root)?;
    assert_eq!(snap.items.len(), 3);

    // 96 KiB record survives with metadata, positional pairing, and truncated payload!
    assert_eq!(snap.items[1].role, MessageRole::Tool);
    assert_eq!(
        snap.items[1].identity_provenance,
        IdentityProvenance::NativeUid
    );
    assert!(matches!(
        &snap.items[1].blocks[0],
        MessageBlock::ToolResult {
            call_ref: Some(cref),
            tool_name: Some(tname),
            outcome: ToolOutcome::Success,
            correlation: ToolCorrelation::Paired,
            output: Some(out),
            ..
        } if cref == "agy:step:0:tc:0"
            && tname == "run_command"
            && out.metadata.truncated
            && out.metadata.original_bytes.is_some_and(|b| b >= 96 * 1024)
    ));

    // > 512 KiB record degrades safely to oversized_record.
    assert_eq!(snap.coverage.unreadable_records, 1);
    assert_eq!(snap.coverage.source_completeness, Completeness::Partial);
    assert!(matches!(
        &snap.items[2].blocks[0],
        MessageBlock::Unknown { native_kind, .. } if native_kind == "oversized_record"
    ));
    Ok(())
}
