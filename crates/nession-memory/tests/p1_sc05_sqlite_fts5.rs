use std::error::Error;
use std::fs;
use std::time::Instant;

use chrono::{TimeZone, Utc};
use nession_memory::identity::sha256_hex;
use nession_memory::{
    CanonicalConversationIdentity, CuratedMemoryStore, FtsSearchQuery, LocalMemoryFtsIndex,
    MemoryBranchLayout, MemoryError, MemoryKind, MemoryProvenance, MemoryRecord, MemoryScope,
    MemoryStatus, RecordRange, RedactionGate, RetractRecordRequest, CURATED_FILE_MAX_BYTES,
    MEMORY_RECORD_SCHEMA_VERSION,
};

type TestResult = Result<(), Box<dyn Error>>;

fn ts(day: u32) -> Result<chrono::DateTime<Utc>, Box<dyn Error>> {
    Utc.with_ymd_and_hms(2026, 12, day, 14, 0, 0)
        .single()
        .ok_or_else(|| "invalid timestamp".into())
}

#[allow(clippy::too_many_arguments)]
fn build_record(
    id: &str,
    kind: MemoryKind,
    scope: MemoryScope,
    project_id: Option<&str>,
    status: MemoryStatus,
    title: &str,
    body: &str,
    when: chrono::DateTime<Utc>,
) -> Result<MemoryRecord, Box<dyn Error>> {
    Ok(MemoryRecord {
        schema_version: MEMORY_RECORD_SCHEMA_VERSION,
        memory_id: id.into(),
        kind,
        scope,
        project_id: project_id.map(str::to_owned),
        claim_key: format!("claim.{id}"),
        version: 1,
        supersedes: None,
        superseded_ids: Vec::new(),
        status,
        provenance: vec![MemoryProvenance {
            conversation_identity: CanonicalConversationIdentity::new(
                "claude-code",
                "scope-sc05",
                "conv-sc05",
            )?,
            source_generation: 1,
            segment_seq: 0,
            record_range: RecordRange {
                start_line: 1,
                end_line: 5,
            },
            source_sha256: sha256_hex(body.as_bytes()),
            extracted_at: when,
            extractor_version: "p1-sc05-v1".into(),
            confidence: 0.95,
            year: Some(2026),
            month: Some(12),
            shard_name: None,
        }],
        conflicts_with: if status == MemoryStatus::Contested {
            vec!["peer-conflict".into()]
        } else {
            Vec::new()
        },
        tags: vec!["memory".into(), "记忆".into()],
        title: Some(title.into()),
        created_at: when,
        updated_at: when,
        retraction: None,
        body_md: body.into(),
    })
}

#[test]
fn deterministic_rebuild_mixed_cjk_english_filters_and_offline_latency() -> TestResult {
    let dir = tempfile::tempdir()?;
    let gate = RedactionGate::new();
    let store = CuratedMemoryStore::new(
        MemoryBranchLayout::from_root(dir.path().join("repo")),
        gate.clone(),
    )?;

    let d1 = ts(1)?;
    let d2 = ts(10)?;
    let d3 = ts(20)?;

    let records = vec![
        build_record(
            "rec-fact",
            MemoryKind::Fact,
            MemoryScope::Project,
            Some("nession"),
            MemoryStatus::Active,
            "Incremental Sync Facts",
            "增量同步采用 SQLite WAL checkpoint，支持多节点 refs/memory/nodes 隔离。",
            d2,
        )?,
        build_record(
            "rec-pref",
            MemoryKind::Preference,
            MemoryScope::User,
            None,
            MemoryStatus::Active,
            "用户编码偏好",
            "Prefer concise Rust modules with strict clippy denies; 避免冗余抽象。",
            d3,
        )?,
        build_record(
            "rec-td",
            MemoryKind::TechnicalDecision,
            MemoryScope::Project,
            Some("nession"),
            MemoryStatus::Active,
            "分片 rollover 与 FTS5 架构决策",
            "Main branch curated files stay <350 KiB; local SQLite FTS5 supports 中文 FTS5 检索 and 分片rollover.",
            d3,
        )?,
        build_record(
            "rec-domain",
            MemoryKind::DomainKnowledge,
            MemoryScope::Project,
            Some("other-app"),
            MemoryStatus::Active,
            "Other Project Domain Rule",
            "Domain invariant for other-app: 中文检索 isolation.",
            d2,
        )?,
        build_record(
            "rec-concept",
            MemoryKind::Concept,
            MemoryScope::Global,
            None,
            MemoryStatus::Active,
            "Canonical 记忆 Terminology",
            "Memory tombstone preserves audit metadata after logical retraction.",
            d1,
        )?,
        build_record(
            "rec-exp",
            MemoryKind::Experience,
            MemoryScope::Project,
            Some("nession"),
            MemoryStatus::Active,
            "Incident Playbook: Token Redaction",
            "Fail-closed 脱敏 gate caught synthetic token before upload.",
            d3,
        )?,
        build_record(
            "rec-retracted",
            MemoryKind::Fact,
            MemoryScope::Project,
            Some("nession"),
            MemoryStatus::Active,
            "Retracted Candidate",
            "Should never appear after retraction.",
            d1,
        )?,
    ];

    for rec in records {
        let _ = store.promote_to_main(rec, d3)?;
    }

    // Add a superseded record directly to main to test explicit status filtering.
    let mut superseded_rec = build_record(
        "rec-superseded",
        MemoryKind::TechnicalDecision,
        MemoryScope::Project,
        Some("nession"),
        MemoryStatus::Superseded,
        "Old FTS Decision",
        "Superseded SQLite FTS5 draft decision.",
        d1,
    )?;
    superseded_rec.claim_key = "claim.rec-td.old".into();
    let sup_path = store
        .layout()
        .main_dir
        .join(superseded_rec.relative_path(nession_memory::MemoryBranch::Main)?);
    if let Some(parent) = sup_path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(
        &sup_path,
        superseded_rec.render_and_validate_for_branch(nession_memory::MemoryBranch::Main, &gate)?,
    )?;

    let _ = store.retract_record(RetractRecordRequest {
        memory_id: "rec-retracted".into(),
        reason: "obsolete fixture".into(),
        retracted_by: "test-runner".into(),
        retracted_at: d3,
        purge_scheduled_at: None,
        scrub_body: true,
    })?;

    // Rebuild twice into two distinct SQLite files -> identical digest and counts.
    let mut idx_a = LocalMemoryFtsIndex::open(&dir.path().join("fts-a.sqlite"))?;
    let mut idx_b = LocalMemoryFtsIndex::open(&dir.path().join("fts-b.sqlite"))?;
    let rep_a = idx_a.rebuild_from_main_dir(&store.layout().main_dir, &gate)?;
    let rep_b = idx_b.rebuild_from_main_dir(&store.layout().main_dir, &gate)?;
    assert_eq!(rep_a.index_digest, rep_b.index_digest);
    assert_eq!(rep_a.files_scanned, 8);
    assert_eq!(rep_a.active_indexed, 6);
    assert_eq!(rep_a.other_status_indexed, 1);
    assert_eq!(rep_a.retracted_tombstones, 1);
    assert!(rep_a.max_file_bytes < CURATED_FILE_MAX_BYTES);

    // Mixed Chinese / English / punctuation queries.
    let t_start = Instant::now();
    let q_eng = idx_a.search(&FtsSearchQuery {
        text: "SQLite FTS5".into(),
        ..Default::default()
    })?;
    assert_eq!(q_eng.first().map(|h| h.memory_id.as_str()), Some("rec-td"));

    let q_cjk3 = idx_a.search(&FtsSearchQuery {
        text: "增量同步".into(),
        ..Default::default()
    })?;
    assert_eq!(q_cjk3.len(), 1);
    assert_eq!(
        q_cjk3.first().map(|h| h.memory_id.as_str()),
        Some("rec-fact")
    );

    let q_cjk2 = idx_a.search(&FtsSearchQuery {
        text: "分片".into(),
        ..Default::default()
    })?;
    assert_eq!(q_cjk2.len(), 1);
    assert_eq!(q_cjk2.first().map(|h| h.memory_id.as_str()), Some("rec-td"));

    let q_mixed = idx_a.search(&FtsSearchQuery {
        text: "中文 FTS5 检索".into(),
        ..Default::default()
    })?;
    assert_eq!(q_mixed.len(), 1);
    assert_eq!(
        q_mixed.first().map(|h| h.memory_id.as_str()),
        Some("rec-td")
    );

    let q_mixed_tight = idx_a.search(&FtsSearchQuery {
        text: "分片rollover".into(),
        ..Default::default()
    })?;
    assert_eq!(q_mixed_tight.len(), 1);

    let q_punct = idx_a.search(&FtsSearchQuery {
        text: "refs/memory/nodes".into(),
        ..Default::default()
    })?;
    assert_eq!(
        q_punct.first().map(|h| h.memory_id.as_str()),
        Some("rec-fact")
    );

    let elapsed = t_start.elapsed();
    assert!(
        elapsed.as_millis() < 250,
        "expected fast offline FTS5 batch queries, took {}ms",
        elapsed.as_millis()
    );

    // Structured filters: kind, scope, status, project_id, date window.
    let by_kind = idx_a.search(&FtsSearchQuery {
        kinds: vec![MemoryKind::Experience],
        ..Default::default()
    })?;
    assert_eq!(by_kind.len(), 1);
    assert_eq!(
        by_kind.first().map(|h| h.memory_id.as_str()),
        Some("rec-exp")
    );

    let by_scope = idx_a.search(&FtsSearchQuery {
        scopes: vec![MemoryScope::Global],
        ..Default::default()
    })?;
    assert_eq!(by_scope.len(), 1);
    assert_eq!(
        by_scope.first().map(|h| h.memory_id.as_str()),
        Some("rec-concept")
    );

    let by_project = idx_a.search(&FtsSearchQuery {
        project_id: Some("other-app".into()),
        ..Default::default()
    })?;
    assert_eq!(by_project.len(), 1);
    assert_eq!(
        by_project.first().map(|h| h.memory_id.as_str()),
        Some("rec-domain")
    );

    let by_superseded = idx_a.search(&FtsSearchQuery {
        text: "FTS5".into(),
        statuses: vec![MemoryStatus::Superseded],
        ..Default::default()
    })?;
    assert_eq!(by_superseded.len(), 1);
    assert_eq!(
        by_superseded.first().map(|h| h.memory_id.as_str()),
        Some("rec-superseded")
    );

    let by_date = idx_a.search(&FtsSearchQuery {
        updated_after: Some(d3),
        ..Default::default()
    })?;
    assert_eq!(by_date.len(), 3);

    // Oversized (>=350 KiB) file on main fails rebuild deterministically.
    let huge_path = store.layout().main_dir.join("memory/fact/global/huge.md");
    fs::create_dir_all(huge_path.parent().ok_or("missing parent")?)?;
    fs::write(&huge_path, vec![b'x'; CURATED_FILE_MAX_BYTES])?;
    assert!(matches!(
        idx_a.rebuild_from_main_dir(&store.layout().main_dir, &gate),
        Err(MemoryError::CuratedFileTooLarge { .. })
    ));
    Ok(())
}
