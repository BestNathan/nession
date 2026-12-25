//! Sanitized conformance fixtures for the AGY single canonical transcript
//! reader and adapter (#5709, SC-01..SC-03).

use std::fs;
use std::path::Path;

use nession_agy::history::{
    empty_live_canonical_messages, list_canonical_conversations_in_root,
    read_canonical_messages_in_root, read_canonical_messages_in_root_with_limits,
};
use nession_coding_agent::read_model::{
    AttachmentKind, IdentityProvenance, MessageActor, MessageBlock, MessageRole, ObservedBinding,
    PayloadAvailability, ProjectionFilter, ReadLimits, ToolCorrelation, ToolOutcome,
    TurnRefProvenance,
};
use nession_coding_agent::read_pagination::{
    diff_snapshots, page_messages, CanonicalMessageQuery, CanonicalPageOutcome, DeltaOp,
    PageDirection, SnapshotResetReason,
};
use nession_coding_agent::{Completeness, ConversationRef, HistoryScope};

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
        r#"{"step_index":1,"turn_id":"t-1","source":"MODEL","type":"PLANNER_RESPONSE","created_at":"2026-12-20T00:00:02Z","thinking":"PRIVATE_AGY_THINKING_NEVER_LEAK","content":"Checking","tool_calls":[{"id":"c-1","name":"read_file","arguments":{"path":"/tmp/x"}}]}"#,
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
    assert!(snap.coverage.filtered_records >= 1);
    assert!(snap
        .coverage
        .applied_filters
        .contains(&ProjectionFilter::HiddenReasoningFiltered));
    assert!(snap
        .coverage
        .applied_filters
        .contains(&ProjectionFilter::SecretsRedacted));

    // Must not concatenate Standard + Full.
    let serialized = serde_json::to_string(&snap.items)?;
    assert!(!serialized.contains("\"compact\""));
    assert!(!serialized.contains("PRIVATE_AGY_THINKING_NEVER_LEAK"));
    assert!(!serialized.contains("agy_secret_999999"));
    assert!(!serialized.contains("data:text/plain;base64"));
    assert!(serialized.contains("Brief authorized AGY summary"));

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
    assert!(matches!(
        &snap.items[1].blocks[1],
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
