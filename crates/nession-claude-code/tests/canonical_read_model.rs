//! Sanitized conformance fixtures for the Claude Code single canonical reader
//! and adapter (#5709, SC-01..SC-03).

use std::fs;
use std::path::Path;

use nession_claude_code::history::{
    empty_live_canonical_messages, list_canonical_conversations_in_root,
    read_canonical_messages_in_root, read_canonical_messages_in_root_with_limits,
};
use nession_coding_agent::read_model::{
    AttachmentKind, IdentityProvenance, MessageActor, MessageBlock, MessageRole, ObservedBinding,
    ProjectionFilter, ReadLimits, ToolCorrelation, ToolOutcome, TurnRefProvenance,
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
        provider_id: "claude-code".into(),
        storage_scope_id: "scope-claude".into(),
    }
}

fn conv_ref() -> ConversationRef {
    ConversationRef {
        scope: scope(),
        provider_conversation_id: CONV_ID.into(),
    }
}

fn write_jsonl(root: &Path, id: &str, content: &str) -> TestResult {
    let dir = root.join("projects").join("proj-a");
    fs::create_dir_all(&dir)?;
    fs::write(dir.join(format!("{id}.jsonl")), content)?;
    Ok(())
}

fn with_session_meta(line: &str) -> String {
    if !line.starts_with('{') || !line.ends_with('}') {
        return line.to_string();
    }
    format!(
        "{{\"sessionId\":\"{CONV_ID}\",\"cwd\":\"/workspace\",{}",
        &line[1..]
    )
}

#[test]
fn claude_conformance_covers_tools_privacy_sidechain_unknown_and_malformed() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();

    let lines = [
        r#"{"type":"user","uuid":"u1","requestId":"req-1","timestamp":"2026-12-20T00:00:01Z","message":{"role":"user","content":[{"type":"text","text":"Check token Bearer claude_secret_987654"},{"type":"image","title":"shot.png","source":{"type":"base64","media_type":"image/png","data":"iVBORw0KGgoAAAANSUhEUg=="}}]}}"#,
        r#"{"type":"assistant","uuid":"a1","parentUuid":"u1","requestId":"req-1","timestamp":"2026-12-20T00:00:02Z","message":{"role":"assistant","content":[{"type":"thinking","thinking":"PRIVATE_CHAIN_OF_THOUGHT_DO_NOT_LEAK"},{"type":"thinking","thinking":"PRIVATE_RAW_AGAIN","summary":"Authorized brief summary"},{"type":"redacted_thinking","data":"ENCRYPTED_BLOB_NEVER_SHOW"},{"type":"tool_use","id":"call-1","name":"Bash","input":{"command":"echo sk-ant-secret1234567890"}},{"type":"mystery_block","foo":"bar"}]}}"#,
        r#"{"type":"user","uuid":"u2","parentUuid":"a1","requestId":"req-1","timestamp":"2026-12-20T00:00:03Z","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"call-1","is_error":false,"content":"ok"},{"type":"tool_result","tool_use_id":"call-orphan","content":"no error flag"}]}}"#,
        r#"{"type":"assistant","uuid":"sub1","isSidechain":true,"agentId":"sub-a","parentUuid":"u2","timestamp":"2026-12-20T00:00:04Z","message":{"role":"assistant","content":"sidechain reply"}}"#,
        r#"{"type":"ai-title","aiTitle":"Sanitized Fixture"}"#,
        r#"{"type":"future_claude_event","subtype":"alpha","timestamp":"2026-12-20T00:00:05Z"}"#,
        r#"{not-valid-json"#,
    ];
    let body = format!(
        "{}\n",
        lines
            .iter()
            .map(|l| with_session_meta(l))
            .collect::<Vec<_>>()
            .join("\n")
    );
    write_jsonl(root, CONV_ID, &body)?;

    let hist = list_canonical_conversations_in_root(&scope(), root)?;
    assert_eq!(hist.items.len(), 1);
    assert_eq!(hist.items[0].binding, ObservedBinding::Unbound);

    let snap = read_canonical_messages_in_root(&conv_ref(), root)?;
    assert_eq!(snap.conversation.binding, ObservedBinding::Unbound);
    assert_eq!(snap.coverage.source_completeness, Completeness::Partial);
    assert_eq!(snap.coverage.malformed_records, 1);
    assert!(snap.coverage.filtered_records >= 3); // 2 hidden reasonings + 1 metadata
    assert!(snap
        .coverage
        .applied_filters
        .contains(&ProjectionFilter::HiddenReasoningFiltered));
    assert!(snap
        .coverage
        .applied_filters
        .contains(&ProjectionFilter::MetadataRecordsAbsorbed));
    assert!(snap
        .coverage
        .applied_filters
        .contains(&ProjectionFilter::SecretsRedacted));

    // Privacy: private thinking / encrypted blobs / raw secrets NEVER appear.
    let serialized = serde_json::to_string(&snap.items)?;
    assert!(!serialized.contains("PRIVATE_CHAIN_OF_THOUGHT_DO_NOT_LEAK"));
    assert!(!serialized.contains("PRIVATE_RAW_AGAIN"));
    assert!(!serialized.contains("ENCRYPTED_BLOB_NEVER_SHOW"));
    assert!(!serialized.contains("claude_secret_987654"));
    assert!(!serialized.contains("sk-ant-secret1234567890"));
    assert!(!serialized.contains("iVBORw0KGgoAAAANSUhEUg=="));

    // Authorized visible reasoning summary IS preserved.
    assert!(serialized.contains("Authorized brief summary"));

    // First message: native UID, human actor, redacted text, safe image metadata.
    let first = &snap.items[0];
    assert_eq!(first.identity_provenance, IdentityProvenance::NativeUid);
    assert_eq!(first.role, MessageRole::User);
    assert_eq!(first.actor, MessageActor::Human);
    assert_eq!(
        first
            .turn_ref
            .as_ref()
            .map(|t| (t.turn_id.as_str(), t.provenance)),
        Some(("req-1", TurnRefProvenance::Native))
    );
    assert!(matches!(
        &first.blocks[1],
        MessageBlock::Attachment {
            attachment_kind: AttachmentKind::Image,
            media_type: Some(mt),
            safe_ref: None,
            ..
        } if mt == "image/png"
    ));

    // Cross-record tool pairing and explicit outcome semantics.
    let call_rec = snap
        .items
        .iter()
        .find(|r| matches!(r.blocks.first(), Some(MessageBlock::ToolCall { .. })))
        .ok_or("missing tool call")?;
    assert!(matches!(
        &call_rec.blocks[0],
        MessageBlock::ToolCall {
            call_ref: Some(cid),
            correlation: ToolCorrelation::Paired,
            outcome: ToolOutcome::Unknown,
            ..
        } if cid == "call-1"
    ));

    let paired_result = snap
        .items
        .iter()
        .find(|r| matches!(r.blocks.first(), Some(MessageBlock::ToolResult { call_ref: Some(cid), .. }) if cid == "call-1"))
        .ok_or("missing paired result")?;
    assert!(matches!(
        &paired_result.blocks[0],
        MessageBlock::ToolResult {
            correlation: ToolCorrelation::Paired,
            outcome: ToolOutcome::Success,
            tool_name: Some(name),
            ..
        } if name == "Bash"
    ));

    let orphan_result = snap
        .items
        .iter()
        .find(|r| matches!(r.blocks.first(), Some(MessageBlock::ToolResult { call_ref: Some(cid), .. }) if cid == "call-orphan"))
        .ok_or("missing orphan result")?;
    assert!(matches!(
        &orphan_result.blocks[0],
        MessageBlock::ToolResult {
            correlation: ToolCorrelation::Unpaired,
            outcome: ToolOutcome::Unknown,
            ..
        }
    ));

    // Subagent sidechain preserved with Subagent actor.
    let sub = snap
        .items
        .iter()
        .find(|r| r.is_sidechain)
        .ok_or("missing sidechain record")?;
    assert_eq!(sub.actor, MessageActor::Subagent);
    assert_eq!(sub.subagent_ref.as_deref(), Some("sub-a"));

    // Repeated read is deterministic.
    let repeat = read_canonical_messages_in_root(&conv_ref(), root)?;
    assert_eq!(
        repeat.watermark.snapshot_digest,
        snap.watermark.snapshot_digest
    );
    assert_eq!(repeat.items, snap.items);
    Ok(())
}

#[test]
fn claude_append_rewrite_long_history_and_empty_pending() -> TestResult {
    let pending = empty_live_canonical_messages(&conv_ref(), Some("/repo".into()))?;
    assert!(pending.items.is_empty());
    assert_eq!(pending.coverage.source_completeness, Completeness::Pending);

    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let initial = [
        with_session_meta(
            r#"{"type":"user","timestamp":"2026-12-20T00:00:01Z","message":{"role":"user","content":"one"}}"#,
        ),
        with_session_meta(
            r#"{"type":"assistant","timestamp":"2026-12-20T00:00:02Z","message":{"role":"assistant","content":"two"}}"#,
        ),
    ];
    let body1 = format!("{}\n", initial.join("\n"));
    write_jsonl(root, CONV_ID, &body1)?;

    let snap1 = read_canonical_messages_in_root(&conv_ref(), root)?;
    assert_eq!(
        snap1.items[0].identity_provenance,
        IdentityProvenance::SyntheticOffset
    );
    let page1 = page_messages(
        &CanonicalMessageQuery {
            conversation_ref: conv_ref(),
            cursor: None,
            limit: Some(1),
            direction: PageDirection::Forward,
        },
        snap1.clone(),
    )?;
    let CanonicalPageOutcome::Ready { page } = page1 else {
        panic!("expected Ready page");
    };
    let cursor = page.next_cursor.ok_or("expected cursor")?;

    // Append third line + partial tail.
    let third = with_session_meta(
        r#"{"type":"user","uuid":"u3","message":{"role":"user","content":"three"}}"#,
    );
    let body2 = format!("{body1}{third}\n{{\"type\":\"assistant\"");
    write_jsonl(root, CONV_ID, &body2)?;
    let snap2 = read_canonical_messages_in_root(&conv_ref(), root)?;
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
        panic!("expected Ready page after append");
    };
    assert!(page2.append_detected);
    assert_eq!(page2.items.len(), 2);

    let delta = diff_snapshots(&snap1, &snap2);
    assert!(delta.reset_required.is_none());
    assert!(matches!(delta.ops.as_slice(), [DeltaOp::Append { .. }]));

    // Replacing first line changes source_generation and resets cursor.
    let replaced = with_session_meta(
        r#"{"type":"user","timestamp":"2026-12-20T01:00:00Z","message":{"role":"user","content":"brand new"}}"#,
    );
    write_jsonl(root, CONV_ID, &format!("{replaced}\n"))?;
    let snap3 = read_canonical_messages_in_root(&conv_ref(), root)?;
    assert_ne!(snap3.source_generation, snap1.source_generation);
    assert_ne!(snap3.items[0].message_id, snap1.items[0].message_id);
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
    let many = (0..10)
        .map(|i| {
            with_session_meta(&format!(
                r#"{{"type":"user","uuid":"u-{i}","message":{{"role":"user","content":"m{i}"}}}}"#
            ))
        })
        .collect::<Vec<_>>()
        .join("\n");
    write_jsonl(root, CONV_ID, &format!("{many}\n"))?;
    let capped = read_canonical_messages_in_root_with_limits(
        &conv_ref(),
        root,
        ReadLimits {
            max_snapshot_items: 4,
            max_snapshot_bytes: 1024 * 1024,
        },
    )?;
    assert_eq!(capped.items.len(), 4);
    assert!(capped.boundary.older_history_truncated);
    assert_eq!(capped.boundary.omitted_older_records, Some(6));
    assert_eq!(capped.coverage.source_completeness, Completeness::Partial);
    Ok(())
}
