use std::error::Error;
use std::sync::Arc;

use chrono::{TimeZone, Utc};
use nession_memory::identity::sha256_hex;
use nession_memory::{
    CanonicalConversationIdentity, CuratedMemoryStore, DefaultRetrievalRequest, FtsSearchQuery,
    LocalCasAdapter, LocalMemoryFtsIndex, ManifestFilter, MemoryBranch, MemoryBranchLayout,
    MemoryError, MemoryKind, MemoryProvenance, MemoryRecord, MemoryScope, MemoryStatus,
    RecordRange, RedactionGate, RetractRecordRequest, ShardAdapterRegistry, ShardCatalog,
    ShardRolloverPolicy, TieredRetrievalPolicy, TieredRetriever, MEMORY_RECORD_SCHEMA_VERSION,
};

type TestResult = Result<(), Box<dyn Error>>;

fn fixed_ts(day: u32) -> Result<chrono::DateTime<Utc>, Box<dyn Error>> {
    Utc.with_ymd_and_hms(2026, 12, day, 8, 0, 0)
        .single()
        .ok_or_else(|| "invalid timestamp".into())
}

fn sample_record(
    id: &str,
    body: &str,
    ts: chrono::DateTime<Utc>,
) -> Result<MemoryRecord, Box<dyn Error>> {
    Ok(MemoryRecord {
        schema_version: MEMORY_RECORD_SCHEMA_VERSION,
        memory_id: id.into(),
        kind: MemoryKind::Fact,
        scope: MemoryScope::Project,
        project_id: Some("nession".into()),
        claim_key: format!("claim.{id}"),
        version: 1,
        supersedes: None,
        superseded_ids: Vec::new(),
        status: MemoryStatus::Active,
        provenance: vec![MemoryProvenance {
            conversation_identity: CanonicalConversationIdentity::new(
                "agy",
                "scope-sc04",
                "conv-sc04",
            )?,
            source_generation: 1,
            segment_seq: 0,
            record_range: RecordRange {
                start_line: 1,
                end_line: 4,
            },
            source_sha256: sha256_hex(b"source-seg"),
            extracted_at: ts,
            extractor_version: "p1-sc04-v1".into(),
            confidence: 0.92,
            year: Some(2026),
            month: Some(12),
            shard_name: None,
        }],
        conflicts_with: Vec::new(),
        tags: vec!["audit".into()],
        title: Some(format!("Record {id}")),
        created_at: ts,
        updated_at: ts,
        retraction: None,
        body_md: body.into(),
    })
}

#[tokio::test]
async fn retraction_immediately_excludes_from_retrieval_and_fts_while_preserving_tombstone(
) -> TestResult {
    let dir = tempfile::tempdir()?;
    let gate = RedactionGate::new();
    let store = CuratedMemoryStore::new(
        MemoryBranchLayout::from_root(dir.path().join("repo")),
        gate.clone(),
    )?;
    let mut fts = LocalMemoryFtsIndex::open(&dir.path().join("memory-fts.sqlite"))?;
    let cas = Arc::new(LocalCasAdapter::new(dir.path().join("cas"), 3)?);
    let catalog = ShardCatalog::new(ShardRolloverPolicy::default(), 2026, 12, fixed_ts(20)?)?;
    let registry = ShardAdapterRegistry::new(cas, catalog);

    let t1 = fixed_ts(20)?;
    let t2 = fixed_ts(21)?;
    let t3 = fixed_ts(22)?;

    let r1 = sample_record(
        "retract-me",
        "Legacy endpoint decommissioning plan 历史接口下线",
        t1,
    )?;
    let r2 = sample_record("keep-me", "Active endpoint specification 当前接口规范", t1)?;
    let _ = store.promote_to_main(r1, t1)?;
    let _ = store.promote_to_main(r2, t1)?;
    let _ = fts.rebuild_from_main_dir(&store.layout().main_dir, &gate)?;

    // Before retraction: both active, searchable.
    assert_eq!(store.list_active_records()?.len(), 2);
    assert_eq!(
        fts.search(&FtsSearchQuery {
            text: "Legacy".into(),
            ..Default::default()
        })?
        .len(),
        1
    );

    // Physical purge of active record must fail closed.
    assert!(matches!(
        store.physical_purge_record("retract-me", t2),
        Err(MemoryError::ConflictState(_))
    ));

    // Retract `retract-me` logically and apply immediately to FTS5.
    let outcome = store.retract_record(RetractRecordRequest {
        memory_id: "retract-me".into(),
        reason: "superseded by owner audit".into(),
        retracted_by: "owner-nathan".into(),
        retracted_at: t2,
        purge_scheduled_at: Some(t3),
        scrub_body: true,
    })?;
    assert_eq!(outcome.tombstone_record.status, MemoryStatus::Retracted);
    assert!(outcome.main_path.is_file());
    assert!(outcome.archive_path.is_file());
    assert!(!outcome.tombstone_record.body_md.contains("Legacy"));

    fts.apply_retraction(&outcome.tombstone_record)?;

    // Immediately excluded from FTS5 (even when caller explicitly asks for Retracted status).
    assert!(fts
        .search(&FtsSearchQuery {
            text: "Legacy".into(),
            ..Default::default()
        })?
        .is_empty());
    assert!(fts
        .search(&FtsSearchQuery {
            text: "历史接口".into(),
            ..Default::default()
        })?
        .is_empty());
    assert!(fts
        .search(&FtsSearchQuery {
            statuses: vec![MemoryStatus::Retracted],
            ..Default::default()
        })?
        .is_empty());

    // Excluded from store active list and TieredRetriever default query.
    let active = store.list_active_records()?;
    assert_eq!(active.len(), 1);
    assert_eq!(
        active.first().map(|r| r.memory_id.as_str()),
        Some("keep-me")
    );

    let retriever = TieredRetriever::new(&store, Some(&fts), &registry);
    let resp = retriever
        .retrieve_default(&DefaultRetrievalRequest {
            agent_id: "agent-sc04".into(),
            now: t2,
            policy: TieredRetrievalPolicy::default(),
            query: Some(FtsSearchQuery::default()),
            manifest_filter: ManifestFilter::default(),
            requested_identities: Vec::new(),
        })
        .await?;
    assert_eq!(resp.curated_records.len(), 1);
    assert_eq!(
        resp.curated_records.first().map(|r| r.memory_id.as_str()),
        Some("keep-me")
    );

    // Tombstone metadata preserved on disk (main + archive) and in SQLite audit table.
    assert_eq!(store.list_tombstones()?.len(), 1);
    assert_eq!(store.load_branch_records(MemoryBranch::Archive)?.len(), 1);
    let tb = fts
        .get_tombstone("retract-me")?
        .ok_or("tombstone missing in sqlite")?;
    assert_eq!(tb.reason, "superseded by owner audit");
    assert_eq!(tb.retracted_by, "owner-nathan");
    assert_eq!(tb.purge_scheduled_at, Some(t3));
    assert!(tb.physical_purge_required);

    // Rebuilding FTS5 from main preserves exclusion and tombstone metadata.
    let mut rebuilt = LocalMemoryFtsIndex::open_in_memory()?;
    let report = rebuilt.rebuild_from_main_dir(&store.layout().main_dir, &gate)?;
    assert_eq!(report.active_indexed, 1);
    assert_eq!(report.retracted_tombstones, 1);
    assert!(rebuilt.get_tombstone("retract-me")?.is_some());
    assert!(rebuilt
        .search(&FtsSearchQuery {
            text: "Legacy".into(),
            ..Default::default()
        })?
        .is_empty());

    // Physical purge removes main file and writes purge receipt in archive/purges/.
    let receipt = store.physical_purge_record("retract-me", t3)?;
    assert!(receipt.main_file_removed);
    assert!(!outcome.main_path.exists());
    assert!(store
        .layout()
        .archive_dir
        .join(&receipt.receipt_path)
        .is_file());
    Ok(())
}
