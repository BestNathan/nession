use std::error::Error;
use std::fs;
use std::path::PathBuf;

use chrono::{Duration, Utc};
use nession_memory::{
    discover_agy, discover_claude, discover_codex, seal_delta_segments, AgyDesktopSummaryRow,
    AttributionDecision, AttributionPolicy, CanonicalConversationIdentity, DiscoveryOptions,
    DiscoveryStatus, ExclusionReason, MemorySyncConfig, RedactionGate, SealOptions, TranscriptRole,
};
use rusqlite::Connection;
use serde_json::json;

type TestResult = Result<(), Box<dyn Error>>;

const CODEX_PARENT: &str = "019b0d18-83a1-7000-8000-000000000101";
const CODEX_CHILD_ZST: &str = "019b0d18-83a1-7000-8000-000000000102";
const CODEX_ARCHIVED_ZST: &str = "019b0d18-83a1-7000-8000-000000000103";
const AGY_ACTIVE: &str = "11111111-2222-3333-4444-555555555555";
const AGY_EMPTY: &str = "11111111-2222-3333-4444-666666666666";
const AGY_DESKTOP_ONLY: &str = "11111111-2222-3333-4444-777777777777";

fn test_policy(home_dir: PathBuf) -> AttributionPolicy {
    AttributionPolicy {
        home_dir: Some(home_dir),
        allowlisted_repos: vec!["BestNathan/nession".into(), "/workspace/nession".into()],
        allowlisted_scopes: Vec::new(),
        include_unattributed_home: false,
        include_ephemeral_tmp: false,
    }
}

#[test]
fn claude_discovers_primary_sidechain_cwd_from_record_and_pruning_gaps() -> TestResult {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("claude");
    let fake_encoded = root.join("projects/-encoded-wrong-repo");
    let subagents = fake_encoded.join("sess-001/subagents");
    fs::create_dir_all(&subagents)?;

    let primary_path = fake_encoded.join("sess-001.jsonl");
    let primary_lines = format!(
        "{}\n{}\n",
        json!({
            "type": "user",
            "sessionId": "sess-001",
            "cwd": "/workspace/nession",
            "message": {"role": "user", "content": "hello"}
        }),
        json!({
            "type": "api-request-started",
            "sessionId": "sess-001",
            "cwd": "/workspace/nession",
            "model": "claude-synthetic"
        })
    );
    fs::write(&primary_path, &primary_lines)?;

    // Sidechain subagent with parent lineage preserved.
    fs::write(
        subagents.join("agent-sub01.jsonl"),
        format!(
            "{}\n",
            json!({
                "type": "assistant",
                "sessionId": "sub-internal",
                "cwd": "/workspace/nession/crates",
                "message": {"role": "assistant", "content": "child reply"}
            })
        ),
    )?;

    // Denied credential file placed inside project dir must be skipped.
    fs::write(fake_encoded.join(".credentials.json"), "{\"token\":\"x\"}")?;

    // history.jsonl references a purged session -> pruning-gap marker.
    fs::write(
        root.join("history.jsonl"),
        format!(
            "{}\n{}\n",
            json!({"sessionId": "sess-001", "project": "/workspace/nession"}),
            json!({"sessionId": "sess-purged-001", "project": "/workspace/nession"})
        ),
    )?;

    let opts = DiscoveryOptions {
        storage_scope_id: "scope-claude".into(),
        policy: test_policy(dir.path().join("fake-home")),
        modified_since: Some(Utc::now() - Duration::days(30)),
        known_binding_ids: vec![("sess-purged-002".into(), Some("/workspace/nession".into()))],
        agy_desktop_rows: Vec::new(),
    };

    let report = discover_claude(&root, &opts)?;
    assert_eq!(report.skipped_credential_files, 1);

    let primary = report
        .sources
        .iter()
        .find(|s| s.identity.conversation_id == "sess-001")
        .ok_or("missing primary claude source")?;
    assert_eq!(primary.lineage.role, TranscriptRole::Primary);
    assert_eq!(primary.lineage.cwd.as_deref(), Some("/workspace/nession"));
    assert_eq!(primary.attribution, AttributionDecision::Allowed);

    let sidechain = report
        .sources
        .iter()
        .find(|s| s.identity.conversation_id == "sess-001__agent-sub01")
        .ok_or("missing sidechain claude source")?;
    assert_eq!(sidechain.lineage.role, TranscriptRole::Sidechain);
    assert_eq!(
        sidechain.lineage.parent_conversation_id.as_deref(),
        Some("sess-001")
    );
    assert_eq!(sidechain.attribution, AttributionDecision::Allowed);

    let gap1 = report
        .sources
        .iter()
        .find(|s| s.identity.conversation_id == "sess-purged-001")
        .ok_or("missing history pruning gap")?;
    assert!(matches!(gap1.status, DiscoveryStatus::PruningGap(_)));

    let gap2 = report
        .sources
        .iter()
        .find(|s| s.identity.conversation_id == "sess-purged-002")
        .ok_or("missing binding pruning gap")?;
    assert!(matches!(gap2.status, DiscoveryStatus::PruningGap(_)));

    // Verify lossless-by-default retains `api-request*` verbatim.
    let cfg = MemorySyncConfig::default();
    let gate = RedactionGate::new();
    let sealed = seal_delta_segments(
        &primary.identity,
        1,
        1,
        primary_lines.as_bytes(),
        0,
        &SealOptions {
            config: &cfg,
            redaction_gate: &gate,
            now: Utc::now(),
        },
    )?;
    let first = sealed.first().ok_or("expected sealed segment")?;
    let text = String::from_utf8(first.logical_bytes.clone())?;
    assert!(text.contains("api-request-started"));
    Ok(())
}

#[test]
fn codex_discovers_jsonl_and_zst_reconciles_state_db_and_preserves_lossless_fields() -> TestResult {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("codex");
    let old_day = root.join("sessions/2026/11/01");
    let archived = root.join("archived_sessions");
    fs::create_dir_all(&old_day)?;
    fs::create_dir_all(&archived)?;

    let parent_lines = format!(
        "{}\n{}\n",
        json!({
            "type": "session_meta",
            "payload": {
                "id": CODEX_PARENT,
                "cwd": "/workspace/nession",
                "git": {"repository_url": "https://github.com/BestNathan/nession.git"},
                "timestamp": "2026-11-01T10:00:00Z"
            }
        }),
        json!({
            "type": "response_item",
            "payload": {
                "type": "item_completed",
                "encrypted_content": "opaque-ciphertext-fixture"
            }
        })
    );
    fs::write(
        old_day.join(format!("rollout-2026-11-01T10-00-00-{CODEX_PARENT}.jsonl")),
        &parent_lines,
    )?;

    let child_lines = format!(
        "{}\n{}\n",
        json!({
            "type": "session_meta",
            "payload": {
                "id": CODEX_CHILD_ZST,
                "cwd": "/workspace/nession",
                "git_origin_url": "https://github.com/BestNathan/nession.git",
                "timestamp": "2026-11-01T11:00:00Z"
            }
        }),
        json!({
            "type": "response_item",
            "payload": {
                "type": "message",
                "role": "user",
                "content": [{"type": "input_text", "text": "child zst"}],
                "encrypted_content": "keep-verbatim-default"
            }
        })
    );
    let child_zst = zstd::stream::encode_all(child_lines.as_bytes(), 3)?;
    fs::write(
        old_day.join(format!(
            "rollout-2026-11-01T11-00-00-{CODEX_CHILD_ZST}.jsonl.zst"
        )),
        child_zst,
    )?;

    let archived_lines = format!(
        "{}\n",
        json!({
            "type": "session_meta",
            "payload": {
                "id": CODEX_ARCHIVED_ZST,
                "cwd": "/workspace/nession",
                "git_origin_url": "https://github.com/BestNathan/nession.git",
                "timestamp": "2026-10-10T09:00:00Z"
            }
        })
    );
    let archived_zst = zstd::stream::encode_all(archived_lines.as_bytes(), 3)?;
    fs::write(
        archived.join(format!(
            "rollout-2026-10-10T09-00-00-{CODEX_ARCHIVED_ZST}.jsonl.zst"
        )),
        archived_zst,
    )?;

    // Seed synthetic state_5.sqlite where rollout_path still references `.jsonl`.
    let db = Connection::open(root.join("state_5.sqlite"))?;
    db.execute_batch(
        "
        CREATE TABLE thread_spawn_edges (parent_thread_id TEXT, child_thread_id TEXT);
        CREATE TABLE threads (id TEXT, rollout_path TEXT, cwd TEXT, git_origin_url TEXT);
        ",
    )?;
    db.execute(
        "INSERT INTO thread_spawn_edges VALUES (?1, ?2)",
        (CODEX_PARENT, CODEX_CHILD_ZST),
    )?;
    db.execute(
        "INSERT INTO threads VALUES (?1, ?2, ?3, ?4)",
        (
            CODEX_CHILD_ZST,
            "sessions/2026/11/01/rollout-stale.jsonl",
            "/workspace/nession",
            "https://github.com/BestNathan/nession.git",
        ),
    )?;

    let opts = DiscoveryOptions {
        storage_scope_id: "scope-codex".into(),
        policy: test_policy(dir.path().join("fake-home")),
        ..DiscoveryOptions::default()
    };
    let report = discover_codex(&root, &opts)?;
    assert_eq!(report.sources.len(), 3);

    let child = report
        .sources
        .iter()
        .find(|s| s.identity.conversation_id == CODEX_CHILD_ZST)
        .ok_or("missing codex child zst source")?;
    assert!(child.compressed_zstd);
    assert_eq!(child.lineage.role, TranscriptRole::Subthread);
    assert_eq!(
        child.lineage.parent_conversation_id.as_deref(),
        Some(CODEX_PARENT)
    );
    assert_eq!(
        child.lineage.git_origin_url.as_deref(),
        Some("https://github.com/BestNathan/nession.git")
    );
    assert_eq!(child.attribution, AttributionDecision::Allowed);

    // Lossless-by-default retains `item_completed` and `encrypted_content`.
    let parent_id = CanonicalConversationIdentity::new("codex", "scope-codex", CODEX_PARENT)?;
    let cfg = MemorySyncConfig::default();
    let gate = RedactionGate::new();
    let sealed = seal_delta_segments(
        &parent_id,
        1,
        1,
        parent_lines.as_bytes(),
        0,
        &SealOptions {
            config: &cfg,
            redaction_gate: &gate,
            now: Utc::now(),
        },
    )?;
    let text = String::from_utf8(
        sealed
            .first()
            .ok_or("expected codex segment")?
            .logical_bytes
            .clone(),
    )?;
    assert!(text.contains("item_completed"));
    assert!(text.contains("encrypted_content"));
    Ok(())
}

#[test]
fn agy_deduplicates_full_over_standard_skips_chunks_db_desktop_and_handles_empty() -> TestResult {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("antigravity-cli");
    let logs = root
        .join("brain")
        .join(AGY_ACTIVE)
        .join(".system_generated/logs");
    let chunks = logs.join("chunks");
    let convs_db = root.join("conversations");
    let empty_dir = root.join("brain").join(AGY_EMPTY);
    fs::create_dir_all(&chunks)?;
    fs::create_dir_all(&convs_db)?;
    fs::create_dir_all(&empty_dir)?;

    fs::write(
        logs.join("transcript_full.jsonl"),
        format!(
            "{}\n",
            json!({"step": 1, "cwd": "/workspace/nession", "text": "full transcript"})
        ),
    )?;
    fs::write(
        logs.join("transcript.jsonl"),
        format!("{}\n", json!({"step": 1, "text": "truncated standard"})),
    )?;
    fs::write(chunks.join("chunk-0001.jsonl"), "{}\n")?;
    fs::write(convs_db.join("cache.db"), b"sqlite-placeholder")?;
    fs::write(
        root.join("brain").join(AGY_ACTIVE).join("metadata.json"),
        serde_json::to_vec(&json!({
            "cwd": "/workspace/nession",
            "parent_conversation_id": "00000000-0000-0000-0000-000000000099",
            "spawner_conversation_id": "00000000-0000-0000-0000-000000000088"
        }))?,
    )?;
    fs::write(
        empty_dir.join("metadata.json"),
        serde_json::to_vec(&json!({"cwd": "/workspace/nession"}))?,
    )?;

    let opts = DiscoveryOptions {
        storage_scope_id: "scope-agy".into(),
        policy: test_policy(dir.path().join("fake-home")),
        agy_desktop_rows: vec![AgyDesktopSummaryRow {
            conversation_id: AGY_DESKTOP_ONLY.into(),
            title: Some("desktop duplicate".into()),
        }],
        ..DiscoveryOptions::default()
    };

    let report = discover_agy(&root, &opts)?;
    assert_eq!(report.sources.len(), 2);
    assert_eq!(report.skipped_desktop_duplicates, 1);
    assert_eq!(report.skipped_chunks_or_db, 2);

    let active = report
        .sources
        .iter()
        .find(|s| s.identity.conversation_id == AGY_ACTIVE)
        .ok_or("missing agy active source")?;
    assert!(active
        .source_path
        .as_ref()
        .is_some_and(|p| p.ends_with("transcript_full.jsonl")));
    assert_eq!(
        active.lineage.parent_conversation_id.as_deref(),
        Some("00000000-0000-0000-0000-000000000099")
    );
    assert_eq!(
        active.lineage.spawner_conversation_id.as_deref(),
        Some("00000000-0000-0000-0000-000000000088")
    );

    let empty = report
        .sources
        .iter()
        .find(|s| s.identity.conversation_id == AGY_EMPTY)
        .ok_or("missing agy empty source")?;
    assert_eq!(empty.status, DiscoveryStatus::EmptyNoTranscript);
    assert!(empty.source_path.is_none());
    Ok(())
}

#[test]
fn attribution_policy_excludes_ephemeral_nession_home_and_non_allowlisted_repos() {
    let fake_home = PathBuf::from("/Users/synthetic-user");
    let policy = test_policy(fake_home.clone());

    assert_eq!(
        policy.evaluate("s", Some(&["/", "tmp", "/ephemeral-smoke"].concat()), None),
        AttributionDecision::Excluded(ExclusionReason::EphemeralTmpPath)
    );
    assert_eq!(
        policy.evaluate(
            "s",
            Some(&format!("{}/.nession/agent", fake_home.display())),
            None
        ),
        AttributionDecision::Excluded(ExclusionReason::NessionConfigDir)
    );
    assert_eq!(
        policy.evaluate("s", Some(&fake_home.display().to_string()), None),
        AttributionDecision::Excluded(ExclusionReason::UnattributedHomeDir)
    );
    assert_eq!(
        policy.evaluate("s", None, None),
        AttributionDecision::Excluded(ExclusionReason::MissingAttribution)
    );
    assert_eq!(
        policy.evaluate(
            "s",
            Some("/workspace/other-repo"),
            Some("https://github.com/example/other.git")
        ),
        AttributionDecision::Excluded(ExclusionReason::RepoNotAllowlisted)
    );
    assert_eq!(
        policy.evaluate(
            "s",
            Some("/workspace/nession"),
            Some("https://github.com/BestNathan/nession.git")
        ),
        AttributionDecision::Allowed
    );
}
