//! Sanitized conformance fixtures for the Codex rollout single canonical reader
//! and adapter (#5709, SC-01..SC-03).

use std::fs;
use std::path::Path;

use nession_codex::history::{
    empty_live_canonical_messages, list_canonical_conversations, read_canonical_messages,
    read_canonical_messages_with_limits,
};
use nession_coding_agent::read_model::{
    AttachmentKind, IdentityProvenance, MessageActor, MessageBlock, MessageRole, ObservedBinding,
    PayloadFormat, ProjectionFilter, ReadLimits, ToolCorrelation, ToolOutcome, TurnRefProvenance,
};
use nession_coding_agent::read_pagination::{
    diff_snapshots, page_messages, CanonicalMessageQuery, CanonicalPageOutcome, DeltaOp,
    PageDirection, SnapshotResetReason,
};
use nession_coding_agent::{Completeness, ConversationRef, HistoryScope};
use serde_json::json;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const CONV_ID: &str = "019b0d18-83a1-7000-8000-000000000099";

fn scope() -> HistoryScope {
    HistoryScope {
        agent_id: "agent-1".into(),
        provider_id: "codex".into(),
        storage_scope_id: "scope-codex".into(),
    }
}

fn conv_ref() -> ConversationRef {
    ConversationRef {
        scope: scope(),
        provider_conversation_id: CONV_ID.into(),
    }
}

fn write_rollout(root: &Path, body: &str) -> TestResult {
    let dir = root.join("sessions/2026/12/20");
    fs::create_dir_all(&dir)?;
    fs::write(
        dir.join(format!("rollout-2026-12-20T00-00-00-{CONV_ID}.jsonl")),
        body,
    )?;
    Ok(())
}

#[test]
fn codex_conformance_covers_args_pairing_privacy_developer_filter_and_unknown() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;

    let rows = [
        json!({"type":"session_meta","payload":{"id":CONV_ID,"cwd":"/workspace","timestamp":"2026-12-20T00:00:00Z"}}).to_string(),
        json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"turn-native-1"}}).to_string(),
        json!({"type":"response_item","payload":{"type":"message","id":"dev-1","role":"developer","content":[{"type":"input_text","text":"SECRET_DEV_PROMPT"}]}}).to_string(),
        json!({"type":"response_item","payload":{"type":"message","id":"u-1","role":"user","content":[{"type":"input_text","text":"Use Bearer codex_secret_111111"},{"type":"input_image","image_url":"data:image/png;base64,AAAABBBBCCCC","media_type":"image/png"}]}}).to_string(),
        json!({"type":"response_item","payload":{"type":"reasoning","id":"r-hidden","encrypted_content":"ENCRYPTED_REASONING_NEVER_LEAK"}}).to_string(),
        json!({"type":"response_item","payload":{"type":"reasoning","id":"r-visible","summary":[{"type":"summary_text","text":"Public reasoning summary"}],"encrypted_content":"ENCRYPTED_REASONING_2"}}).to_string(),
        json!({"type":"response_item","payload":{"type":"function_call","id":"tc-1","name":"shell","call_id":"call-1","arguments":"{\"cmd\":\"echo ghp_1234567890abcdef\"}"}}).to_string(),
        json!({"type":"response_item","payload":{"type":"function_call","id":"tc-2","name":"unpaired_tool","call_id":"call-2","arguments":"{\"x\":1}"}}).to_string(),
        json!({"type":"response_item","payload":{"type":"function_call_output","id":"tr-1","call_id":"call-1","status":"ok","output":"stdout ok"}}).to_string(),
        json!({"type":"response_item","payload":{"type":"future_codex_item","custom":"val"}}).to_string(),
        "{malformed-line".to_string(),
        json!({"type":"response_item","payload":{"type":"message","id":"a-1","role":"assistant","subagent_id":"sub-7","content":[{"type":"output_text","text":"done"}]}}).to_string(),
        json!({"type":"event_msg","payload":{"type":"task_complete","turn_id":"turn-native-1"}}).to_string(),
    ];
    write_rollout(&root, &format!("{}\n", rows.join("\n")))?;

    let hist = list_canonical_conversations(&root, &scope())?;
    assert_eq!(hist.items.len(), 1);
    assert_eq!(hist.items[0].binding, ObservedBinding::Unbound);

    let snap = read_canonical_messages(&root, &conv_ref())?;
    assert_eq!(snap.coverage.source_completeness, Completeness::Partial);
    assert_eq!(snap.coverage.malformed_records, 1);
    assert!(snap.coverage.filtered_records >= 2); // developer + hidden reasoning
    assert!(snap
        .coverage
        .applied_filters
        .contains(&ProjectionFilter::DeveloperInstructionsFiltered));
    assert!(snap
        .coverage
        .applied_filters
        .contains(&ProjectionFilter::HiddenReasoningFiltered));
    assert!(snap
        .coverage
        .applied_filters
        .contains(&ProjectionFilter::SecretsRedacted));

    // Privacy checks.
    let serialized = serde_json::to_string(&snap.items)?;
    assert!(!serialized.contains("SECRET_DEV_PROMPT"));
    assert!(!serialized.contains("ENCRYPTED_REASONING_NEVER_LEAK"));
    assert!(!serialized.contains("ENCRYPTED_REASONING_2"));
    assert!(!serialized.contains("codex_secret_111111"));
    assert!(!serialized.contains("ghp_1234567890abcdef"));
    assert!(!serialized.contains("AAAABBBBCCCC"));
    assert!(serialized.contains("Public reasoning summary"));

    // Function call preserves typed JSON args and pairs cross-record.
    let tc1 = snap
        .items
        .iter()
        .find(|r| r.native_item_ref.as_deref() == Some("tc-1"))
        .ok_or("missing tc-1")?;
    assert_eq!(
        tc1.turn_ref
            .as_ref()
            .map(|t| (t.turn_id.as_str(), t.provenance)),
        Some(("turn-native-1", TurnRefProvenance::Native))
    );
    assert!(matches!(
        &tc1.blocks[0],
        MessageBlock::ToolCall {
            name,
            call_ref: Some(cid),
            input: Some(inp),
            correlation: ToolCorrelation::Paired,
            outcome: ToolOutcome::Unknown,
            ..
        } if name == "shell" && cid == "call-1" && inp.metadata.format == PayloadFormat::Json && inp.metadata.redacted
    ));

    // Unpaired tool call stays Unknown outcome.
    let tc2 = snap
        .items
        .iter()
        .find(|r| r.native_item_ref.as_deref() == Some("tc-2"))
        .ok_or("missing tc-2")?;
    assert!(matches!(
        &tc2.blocks[0],
        MessageBlock::ToolCall {
            correlation: ToolCorrelation::Unpaired,
            outcome: ToolOutcome::Unknown,
            ..
        }
    ));

    // Inline data: URI image was stripped to safe metadata.
    let user_msg = snap
        .items
        .iter()
        .find(|r| r.native_item_ref.as_deref() == Some("u-1"))
        .ok_or("missing u-1")?;
    assert!(matches!(
        &user_msg.blocks[1],
        MessageBlock::Attachment {
            attachment_kind: AttachmentKind::Image,
            safe_ref: None,
            ..
        }
    ));

    // Subagent message has Subagent actor and sidechain=true.
    let sub = snap
        .items
        .iter()
        .find(|r| r.native_item_ref.as_deref() == Some("a-1"))
        .ok_or("missing a-1")?;
    assert_eq!(sub.role, MessageRole::Assistant);
    assert_eq!(sub.actor, MessageActor::Subagent);
    assert!(sub.is_sidechain);

    // Unknown item has synthetic offset provenance and preserved ordering.
    let unknown = snap
        .items
        .iter()
        .find(|r| matches!(r.blocks.first(), Some(MessageBlock::Unknown { native_kind, .. }) if native_kind == "future_codex_item"))
        .ok_or("missing unknown item")?;
    assert_eq!(
        unknown.identity_provenance,
        IdentityProvenance::SyntheticOffset
    );

    let repeat = read_canonical_messages(&root, &conv_ref())?;
    assert_eq!(
        repeat.watermark.snapshot_digest,
        snap.watermark.snapshot_digest
    );
    Ok(())
}

#[test]
fn codex_append_replace_long_history_and_empty_pending() -> TestResult {
    let pending = empty_live_canonical_messages(&conv_ref(), Some("/repo".into()))?;
    assert!(pending.items.is_empty());
    assert_eq!(pending.coverage.source_completeness, Completeness::Pending);

    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let header = json!({"type":"session_meta","payload":{"id":CONV_ID,"cwd":"/workspace","timestamp":"2026-12-20T00:00:00Z"}}).to_string();
    let m1 = json!({"type":"response_item","payload":{"type":"message","id":"m1","role":"user","content":[{"type":"input_text","text":"one"}]}}).to_string();
    let m2 = json!({"type":"response_item","payload":{"type":"message","id":"m2","role":"assistant","content":[{"type":"output_text","text":"two"}]}}).to_string();
    write_rollout(&root, &format!("{header}\n{m1}\n{m2}\n"))?;

    let snap1 = read_canonical_messages(&root, &conv_ref())?;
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

    // Append m3 + partial tail.
    let m3 = json!({"type":"response_item","payload":{"type":"message","id":"m3","role":"user","content":[{"type":"input_text","text":"three"}]}}).to_string();
    write_rollout(
        &root,
        &format!("{header}\n{m1}\n{m2}\n{m3}\n{{\"type\":\"response"),
    )?;
    let snap2 = read_canonical_messages(&root, &conv_ref())?;
    assert_eq!(snap2.source_generation, snap1.source_generation);
    assert!(snap2.coverage.partial_tail);
    assert_eq!(snap2.coverage.source_completeness, Completeness::Partial);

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

    // Header rewrite changes source_generation -> SourceReplaced.
    let new_header = json!({"type":"session_meta","payload":{"id":CONV_ID,"cwd":"/other-ws","timestamp":"2026-12-20T01:00:00Z"}}).to_string();
    write_rollout(&root, &format!("{new_header}\n{m1}\n"))?;
    let snap3 = read_canonical_messages(&root, &conv_ref())?;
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
    let mut rows = vec![header];
    for i in 0..8 {
        rows.push(json!({"type":"response_item","payload":{"type":"message","id":format!("m{i}"),"role":"user","content":[{"type":"input_text","text":format!("t{i}")}]}}).to_string());
    }
    write_rollout(&root, &format!("{}\n", rows.join("\n")))?;
    let capped = read_canonical_messages_with_limits(
        &root,
        &conv_ref(),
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
