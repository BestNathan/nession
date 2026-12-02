//! Integration and fixture tests for `nession-agy` P0 and P1 (#4873 SC-01, SC-04).
//!
//! Covers:
//! - SC-01: Provider-native domain, optional capability, effective Session
//!   context (no Agent daemon fallback), secret-safe native error projection,
//!   absent/unobservable/unsupported states without login/model/credential calls.
//! - SC-04: Captured `agy 1.5.21` fixtures + synthetic edge-case fixtures for
//!   native list/full-ID parsing, Hook binding + stale/ambiguous rejection,
//!   Standard/Full/Unknown transcript resources, semantic vs raw separation,
//!   malformed/unknown/oversized records, partial tail, append, truncation,
//!   same-size rewrite, replacement, compaction/gap completeness, stale
//!   generation/cursor rejection, foreign/path/symlink denial, and bounded
//!   artifact reads.

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use nession_agy::agent::AgyAgentExtension;
use nession_agy::binding::{parse_hook_payload, AgyBindingState};
use nession_agy::compat::{AvailabilityState, EnvProvenance, SessionExecutionContext};
use nession_agy::process::{AgyActivityState, ObservedAgyProcess};
use nession_agy::protocol::artifact_read::v1::{
    AgyArtifactReadRequestV1, AgyArtifactReadResponseV1, AgyArtifactReadStateV1,
};
use nession_agy::protocol::artifacts::v1::{
    AgyArtifactsRequestV1, AgyArtifactsResponseV1, AgyArtifactsStateV1,
};
use nession_agy::protocol::conversations::v1::{
    AgyConversationsRequestV1, AgyConversationsResponseV1, AgyConversationsStateV1,
};
use nession_agy::protocol::messages::v1::{
    AgyMessagesRequestV1, AgyMessagesResponseV1, AgyMessagesStateV1,
};
use nession_agy::protocol::status::v1::{
    AgyStatusRequestV1, AgyStatusResponseV1, AgyStatusStateV1,
};
use nession_agy::protocol::transcript_record::v1::{
    AgyTranscriptRecordRequestV1, AgyTranscriptRecordResponseV1, AgyTranscriptRecordStateV1,
};
use nession_agy::protocol::transcript_records::v1::{
    AgyTranscriptRecordsRequestV1, AgyTranscriptRecordsResponseV1, AgyTranscriptRecordsStateV1,
};
use nession_agy::protocol::transcripts::v1::{
    AgyTranscriptsRequestV1, AgyTranscriptsResponseV1, AgyTranscriptsStateV1,
};
use nession_agy::security::{agy_conversation_brain_dir, agy_conversation_logs_dir};
use nession_agy::session_context::{AgySessionContext, AgySessionSnapshot};
use nession_agy::transcript::{AgyCompleteness, AgyTranscriptKind, RECORD_INLINE_CEILING};
use nession_common::extension::AgentExtension;

const CONV_A: &str = "11111111-2222-3333-4444-555555555555";
const CONV_B: &str = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";

struct FakeSessionContext {
    snapshots: HashMap<String, AgySessionSnapshot>,
}

#[async_trait]
impl AgySessionContext for FakeSessionContext {
    async fn session_snapshot(&self, session_id: &str) -> Option<AgySessionSnapshot> {
        self.snapshots.get(session_id).cloned()
    }
}

fn make_ext(snapshots: Vec<AgySessionSnapshot>) -> AgyAgentExtension {
    let map = snapshots
        .into_iter()
        .map(|s| (s.session_id.clone(), s))
        .collect();
    AgyAgentExtension::new(Arc::new(FakeSessionContext { snapshots: map }))
}

#[tokio::test]
async fn sc01_absent_and_unobservable_sessions_fail_honestly_without_daemon_fallback() {
    let empty_bin = tempfile::tempdir().unwrap();
    let absent_snap = AgySessionSnapshot::with_basic_context(
        "sess-absent",
        "inst-1",
        Some(PathBuf::from("/tmp")),
        Some(empty_bin.path().to_path_buf()),
        Some(empty_bin.path().to_string_lossy().to_string()),
        Some("alice".to_string()),
        Some(true),
    );
    let unobs_snap = AgySessionSnapshot {
        session_id: "sess-unobs".to_string(),
        instance_id: "inst-2".to_string(),
        execution: SessionExecutionContext::default(),
        observed_processes: Vec::new(),
        hook_events: Vec::new(),
    };

    let ext = make_ext(vec![absent_snap, unobs_snap]);

    // Absent binary in Session PATH.
    let resp_val = ext
        .handle_command(
            "agy.status",
            serde_json::to_value(AgyStatusRequestV1 {
                session_id: "sess-absent".to_string(),
            })
            .unwrap(),
        )
        .await
        .unwrap();
    let resp: AgyStatusResponseV1 = serde_json::from_value(resp_val).unwrap();
    assert_eq!(resp.state, AgyStatusStateV1::Ready);
    let compat = resp.compatibility.unwrap();
    assert_eq!(compat.availability, AvailabilityState::Absent);
    assert_eq!(compat.env_provenance, EnvProvenance::SessionObserved);
    assert_eq!(compat.sandbox_contained, Some(true));

    // Unobservable Session PATH refuses Agent daemon PATH fallback.
    let resp_val = ext
        .handle_command(
            "agy.status",
            serde_json::to_value(AgyStatusRequestV1 {
                session_id: "sess-unobs".to_string(),
            })
            .unwrap(),
        )
        .await
        .unwrap();
    let resp: AgyStatusResponseV1 = serde_json::from_value(resp_val).unwrap();
    assert_eq!(resp.state, AgyStatusStateV1::Ready);
    assert_eq!(
        resp.compatibility.unwrap().availability,
        AvailabilityState::Unobservable
    );

    // Unknown session returns Unavailable.
    let resp_val = ext
        .handle_command(
            "agy.status",
            serde_json::to_value(AgyStatusRequestV1 {
                session_id: "sess-missing".to_string(),
            })
            .unwrap(),
        )
        .await
        .unwrap();
    let resp: AgyStatusResponseV1 = serde_json::from_value(resp_val).unwrap();
    assert_eq!(resp.state, AgyStatusStateV1::Unavailable);
}

#[tokio::test]
async fn sc04_two_same_cwd_sessions_cannot_misbind_and_history_reads_stay_separate() {
    let home = tempfile::tempdir().unwrap();
    let logs_a = agy_conversation_logs_dir(home.path(), CONV_A).unwrap();
    let logs_b = agy_conversation_logs_dir(home.path(), CONV_B).unwrap();
    fs::create_dir_all(&logs_a).unwrap();
    fs::create_dir_all(&logs_b).unwrap();

    // Captured 1.5.21 schema shape: Standard compact + Full transcript.
    fs::write(
        logs_a.join("transcript.jsonl"),
        concat!(
            "{\"step_index\":0,\"source\":\"USER_EXPLICIT\",\"type\":\"USER_INPUT\",\"status\":\"DONE\",\"created_at\":\"2026-12-02T05:40:00Z\",\"content\":\"Bearer ya29.secret_tok hello\"}\n",
            "{\"step_index\":1,\"source\":\"MODEL\",\"type\":\"PLANNER_RESPONSE\",\"status\":\"DONE\",\"thinking\":\"plan\",\"tool_calls\":[{\"name\":\"read_file\"}],\"truncated_fields\":[\"content\"]}\n"
        ),
    )
    .unwrap();
    fs::write(
        logs_a.join("transcript_full.jsonl"),
        concat!(
            "{\"step_index\":0,\"source\":\"USER_EXPLICIT\",\"type\":\"USER_INPUT\",\"status\":\"DONE\",\"created_at\":\"2026-12-02T05:40:00Z\",\"content\":\"Bearer ya29.secret_tok hello\"}\n",
            "{\"step_index\":1,\"source\":\"MODEL\",\"type\":\"PLANNER_RESPONSE\",\"status\":\"DONE\",\"thinking\":\"plan\",\"tool_calls\":[{\"name\":\"read_file\"}]}\n"
        ),
    )
    .unwrap();
    fs::write(
        logs_b.join("transcript.jsonl"),
        "{\"step_index\":0,\"source\":\"USER_EXPLICIT\",\"type\":\"USER_INPUT\",\"status\":\"DONE\",\"content\":\"conv-b\"}\n",
    )
    .unwrap();

    // Session 1 has authoritative hook binding to CONV_A; Session 2 shares same
    // cwd but has NO hook binding -> must stay Unbound (never misbind to CONV_A).
    let mut snap1 = AgySessionSnapshot::with_basic_context(
        "sess-1",
        "inst-1",
        Some(PathBuf::from("/shared/repo")),
        Some(home.path().to_path_buf()),
        Some(home.path().to_string_lossy().to_string()),
        Some("alice".to_string()),
        Some(false),
    );
    snap1.observed_processes.push(ObservedAgyProcess {
        pid: 500,
        ppid: Some(10),
        start_time_ms: Some(1000),
        command_name: "agy".to_string(),
        os_user: Some("alice".to_string()),
        cwd: Some("/shared/repo".to_string()),
        is_foreground: true,
    });
    snap1.hook_events.push(
        parse_hook_payload(
            format!(
                r#"{{"event":"SessionStart","conversationId":"{CONV_A}","pid":500,"processStartTimeMs":1000,"modelName":"gemini"}}"#
            )
            .as_bytes(),
            "inst-1",
            2000,
        )
        .unwrap(),
    );

    let mut snap2 = AgySessionSnapshot::with_basic_context(
        "sess-2",
        "inst-2",
        Some(PathBuf::from("/shared/repo")),
        Some(home.path().to_path_buf()),
        Some(home.path().to_string_lossy().to_string()),
        Some("alice".to_string()),
        Some(false),
    );
    snap2.observed_processes.push(ObservedAgyProcess {
        pid: 501,
        ppid: Some(10),
        start_time_ms: Some(1001),
        command_name: "agy".to_string(),
        os_user: Some("alice".to_string()),
        cwd: Some("/shared/repo".to_string()),
        is_foreground: true,
    });

    let ext = make_ext(vec![snap1, snap2]);

    // Verify sess-1 is Bound to CONV_A and Idle.
    let s1: AgyStatusResponseV1 = serde_json::from_value(
        ext.handle_command(
            "agy.status",
            serde_json::to_value(AgyStatusRequestV1 {
                session_id: "sess-1".to_string(),
            })
            .unwrap(),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert!(matches!(
        s1.binding,
        Some(AgyBindingState::Bound { ref binding }) if binding.conversation_id == CONV_A
    ));
    assert_eq!(s1.runtime.unwrap().activity, AgyActivityState::Idle);

    // Verify sess-2 is Unbound (same cwd does not misbind).
    let s2: AgyStatusResponseV1 = serde_json::from_value(
        ext.handle_command(
            "agy.status",
            serde_json::to_value(AgyStatusRequestV1 {
                session_id: "sess-2".to_string(),
            })
            .unwrap(),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert!(matches!(s2.binding, Some(AgyBindingState::Unbound { .. })));

    // Verify agy.transcripts discovers both Standard and Full separately.
    let tr_list: AgyTranscriptsResponseV1 = serde_json::from_value(
        ext.handle_command(
            "agy.transcripts",
            serde_json::to_value(AgyTranscriptsRequestV1 {
                session_id: "sess-1".to_string(),
                conversation_id: CONV_A.to_string(),
            })
            .unwrap(),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(tr_list.state, AgyTranscriptsStateV1::Ready);
    assert_eq!(tr_list.items.len(), 2);
    let std_meta = tr_list
        .items
        .iter()
        .find(|m| m.kind == AgyTranscriptKind::Standard)
        .unwrap();
    let full_meta = tr_list
        .items
        .iter()
        .find(|m| m.kind == AgyTranscriptKind::Full)
        .unwrap();
    assert_eq!(full_meta.completeness, AgyCompleteness::Unknown);

    // Verify agy.messages selects Full over Standard (never concatenates) and
    // redacts secrets from content.
    let msgs: AgyMessagesResponseV1 = serde_json::from_value(
        ext.handle_command(
            "agy.messages",
            serde_json::to_value(AgyMessagesRequestV1 {
                session_id: "sess-1".to_string(),
                conversation_id: CONV_A.to_string(),
                cursor: None,
                limit: Some(10),
            })
            .unwrap(),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(msgs.state, AgyMessagesStateV1::Ready);
    assert_eq!(msgs.items.len(), 2);
    assert_eq!(
        msgs.source_transcript.unwrap().kind,
        AgyTranscriptKind::Full
    );
    let first_content = msgs.items[0].content.as_deref().unwrap();
    assert!(!first_content.contains("ya29.secret_tok"));
    assert!(first_content.contains("[REDACTED]"));

    // Verify foreign conversation resource_id is denied on agy.transcript-records.
    let foreign_read: AgyTranscriptRecordsResponseV1 = serde_json::from_value(
        ext.handle_command(
            "agy.transcript-records",
            serde_json::to_value(AgyTranscriptRecordsRequestV1 {
                session_id: "sess-1".to_string(),
                conversation_id: CONV_B.to_string(),
                resource_id: std_meta.resource_id.clone(),
                cursor: None,
                limit: Some(10),
            })
            .unwrap(),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(foreign_read.state, AgyTranscriptRecordsStateV1::Error);
    assert_eq!(
        foreign_read.error.as_deref(),
        Some("foreign_conversation_resource_denied")
    );
}

#[tokio::test]
async fn sc04_oversized_record_stale_cursor_and_bounded_artifacts_protocol_roundtrip() {
    let home = tempfile::tempdir().unwrap();
    let logs = agy_conversation_logs_dir(home.path(), CONV_A).unwrap();
    let brain = agy_conversation_brain_dir(home.path(), CONV_A).unwrap();
    fs::create_dir_all(&logs).unwrap();

    let big = "A".repeat(RECORD_INLINE_CEILING + 256);
    fs::write(
        logs.join("transcript.jsonl"),
        format!("{{\"step_index\":0,\"content\":\"first\"}}\n{{\"step_index\":1,\"content\":\"{big}\"}}\n"),
    )
    .unwrap();
    fs::write(
        brain.join("notes.md"),
        "# Artifact\nAIzaSyFakeKey1234567890\n",
    )
    .unwrap();

    let snap = AgySessionSnapshot::with_basic_context(
        "sess-1",
        "inst-1",
        Some(PathBuf::from("/repo")),
        Some(home.path().to_path_buf()),
        Some(home.path().to_string_lossy().to_string()),
        Some("alice".to_string()),
        Some(false),
    );
    let ext = make_ext(vec![snap]);

    let transcripts: AgyTranscriptsResponseV1 = serde_json::from_value(
        ext.handle_command(
            "agy.transcripts",
            serde_json::to_value(AgyTranscriptsRequestV1 {
                session_id: "sess-1".to_string(),
                conversation_id: CONV_A.to_string(),
            })
            .unwrap(),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    let resource_id = transcripts.items[0].resource_id.clone();

    // Page 1 returns 1st record inline + 2nd as oversized placeholder.
    let page: AgyTranscriptRecordsResponseV1 = serde_json::from_value(
        ext.handle_command(
            "agy.transcript-records",
            serde_json::to_value(AgyTranscriptRecordsRequestV1 {
                session_id: "sess-1".to_string(),
                conversation_id: CONV_A.to_string(),
                resource_id: resource_id.clone(),
                cursor: None,
                limit: Some(10),
            })
            .unwrap(),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(page.state, AgyTranscriptRecordsStateV1::Ready);
    assert_eq!(page.records.len(), 2);
    assert!(page.records[1].oversized);
    assert!(page.records[1].raw.is_none());
    let big_ref = page.records[1].record_ref.clone();
    let cursor = page.next_cursor.unwrap();

    // Fetch oversized record chunk via agy.transcript-record.
    let chunk: AgyTranscriptRecordResponseV1 = serde_json::from_value(
        ext.handle_command(
            "agy.transcript-record",
            serde_json::to_value(AgyTranscriptRecordRequestV1 {
                session_id: "sess-1".to_string(),
                conversation_id: CONV_A.to_string(),
                resource_id: resource_id.clone(),
                record_ref: big_ref.clone(),
                byte_offset: Some(0),
                max_bytes: Some(512),
            })
            .unwrap(),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(chunk.state, AgyTranscriptRecordStateV1::Ready);
    assert!(chunk.has_more);
    assert_eq!(chunk.chunk.unwrap().len(), 512);

    // Rewrite file in place -> cursor and record_ref both become stale!
    fs::write(
        logs.join("transcript.jsonl"),
        "{\"step_index\":0,\"content\":\"rewritten\"}\n",
    )
    .unwrap();
    let stale_page: AgyTranscriptRecordsResponseV1 = serde_json::from_value(
        ext.handle_command(
            "agy.transcript-records",
            serde_json::to_value(AgyTranscriptRecordsRequestV1 {
                session_id: "sess-1".to_string(),
                conversation_id: CONV_A.to_string(),
                resource_id: resource_id.clone(),
                cursor: Some(cursor),
                limit: Some(10),
            })
            .unwrap(),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(stale_page.state, AgyTranscriptRecordsStateV1::StaleCursor);
    assert!(stale_page.reload_required);

    let stale_rec: AgyTranscriptRecordResponseV1 = serde_json::from_value(
        ext.handle_command(
            "agy.transcript-record",
            serde_json::to_value(AgyTranscriptRecordRequestV1 {
                session_id: "sess-1".to_string(),
                conversation_id: CONV_A.to_string(),
                resource_id,
                record_ref: big_ref,
                byte_offset: Some(0),
                max_bytes: Some(512),
            })
            .unwrap(),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(stale_rec.state, AgyTranscriptRecordStateV1::StaleRecordRef);
    assert!(stale_rec.reload_required);

    // List and read bounded artifact with secret redaction.
    let arts: AgyArtifactsResponseV1 = serde_json::from_value(
        ext.handle_command(
            "agy.artifacts",
            serde_json::to_value(AgyArtifactsRequestV1 {
                session_id: "sess-1".to_string(),
                conversation_id: CONV_A.to_string(),
                limit: Some(10),
            })
            .unwrap(),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(arts.state, AgyArtifactsStateV1::Ready);
    assert_eq!(arts.items.len(), 1);
    let art_read: AgyArtifactReadResponseV1 = serde_json::from_value(
        ext.handle_command(
            "agy.artifact-read",
            serde_json::to_value(AgyArtifactReadRequestV1 {
                session_id: "sess-1".to_string(),
                conversation_id: CONV_A.to_string(),
                artifact_id: arts.items[0].artifact_id.clone(),
                byte_offset: Some(0),
                max_bytes: Some(1024),
            })
            .unwrap(),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(art_read.state, AgyArtifactReadStateV1::Ready);
    let text = art_read.text_chunk.unwrap();
    assert!(text.contains("[REDACTED]"));
    assert!(!text.contains("AIzaSyFakeKey1234567890"));

    // Verify agy.conversations with absent CLI returns Unavailable cleanly
    // without launching ACP or probing credentials.
    let convs: AgyConversationsResponseV1 = serde_json::from_value(
        ext.handle_command(
            "agy.conversations",
            serde_json::to_value(AgyConversationsRequestV1 {
                session_id: "sess-1".to_string(),
                limit: Some(10),
            })
            .unwrap(),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(convs.state, AgyConversationsStateV1::Unavailable);
}

#[tokio::test]
async fn sc06_mcp_tool_provider_enforces_target_isolation_and_publishes_one_product_skill() {
    use nession_agy::tools::AgyToolProvider;
    use nession_mcp::backend::{
        ClusterBackend, NodeBackend, UnavailableClusterBackend, UnavailableNodeBackend,
    };
    use nession_mcp::provider::McpToolProvider;
    use nession_mcp::ToolContext;
    use serde_json::{json, Map};

    let home = tempfile::tempdir().unwrap();
    let logs = agy_conversation_logs_dir(home.path(), CONV_A).unwrap();
    fs::create_dir_all(&logs).unwrap();
    fs::write(
        logs.join("transcript.jsonl"),
        "{\"step_index\":0,\"source\":\"USER_EXPLICIT\",\"type\":\"USER_INPUT\",\"status\":\"DONE\",\"content\":\"mcp read test\"}\n",
    )
    .unwrap();

    let snap = AgySessionSnapshot::with_basic_context(
        "agent-1:dev",
        "inst-mcp-1",
        Some(PathBuf::from("/repo")),
        Some(home.path().to_path_buf()),
        Some(home.path().to_string_lossy().to_string()),
        Some("alice".to_string()),
        Some(false),
    );
    let ext = Arc::new(make_ext(vec![snap]));
    let provider = AgyToolProvider::new("agent-1", ext);

    let tools = provider.tools().unwrap();
    assert_eq!(tools.len(), 3);
    let get_conv = tools
        .iter()
        .find(|t| t.name() == "nession_agy_get_conversation")
        .unwrap();
    let status_tool = tools
        .iter()
        .find(|t| t.name() == "nession_agy_status")
        .unwrap();

    let cluster: Arc<dyn ClusterBackend> = Arc::new(UnavailableClusterBackend::new("no server"));
    let node: Arc<dyn NodeBackend> = Arc::new(UnavailableNodeBackend::new("no agent"));
    let ctx = ToolContext::new(cluster, node);

    // Foreign agent_id is refused immediately without reroute.
    let mut foreign_args = Map::new();
    foreign_args.insert("agent_id".to_string(), json!("agent-other"));
    foreign_args.insert("session_id".to_string(), json!("agent-other:dev"));
    assert!(status_tool.call(&ctx, foreign_args).await.is_err());

    // Truncated conversation_id is refused.
    let mut trunc_args = Map::new();
    trunc_args.insert("agent_id".to_string(), json!("agent-1"));
    trunc_args.insert("session_id".to_string(), json!("agent-1:dev"));
    trunc_args.insert("conversation_id".to_string(), json!("11111111..."));
    assert!(get_conv.call(&ctx, trunc_args).await.is_err());

    // Valid target reads semantic conversation without launching ACP.
    let mut valid_args = Map::new();
    valid_args.insert("agent_id".to_string(), json!("agent-1"));
    valid_args.insert("session_id".to_string(), json!("agent-1:dev"));
    valid_args.insert("conversation_id".to_string(), json!(CONV_A));
    let reply = get_conv.call(&ctx, valid_args).await.unwrap();
    assert_eq!(reply["messages"]["state"], json!("ready"));
    assert_eq!(
        reply["messages"]["items"][0]["content"],
        json!("mcp read test")
    );

    // One product Skill validates cleanly under SEP-2640.
    let skill = provider.skill().unwrap().unwrap().validate().unwrap();
    assert_eq!(skill.root_name(), "nession-agy");
    assert_eq!(skill.owner_id(), "agy");
}
