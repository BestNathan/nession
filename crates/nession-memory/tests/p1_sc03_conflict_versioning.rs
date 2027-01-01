use std::error::Error;
use std::sync::Arc;

use chrono::{TimeZone, Utc};
use nession_memory::identity::sha256_hex;
use nession_memory::{
    CanonicalConversationIdentity, CuratedMemoryStore, DefaultRetrievalRequest, LocalCasAdapter,
    ManifestFilter, MemoryBranch, MemoryBranchLayout, MemoryKind, MemoryProvenance, MemoryRecord,
    MemoryScope, MemoryStatus, PromoteOutcome, RecordRange, RedactionGate, ResolveConflictRequest,
    ShardAdapterRegistry, ShardCatalog, ShardRolloverPolicy, TieredRetrievalPolicy,
    TieredRetriever, MEMORY_RECORD_SCHEMA_VERSION,
};

type TestResult = Result<(), Box<dyn Error>>;

fn ts_day(day: u32) -> Result<chrono::DateTime<Utc>, Box<dyn Error>> {
    Utc.with_ymd_and_hms(2026, 12, day, 12, 0, 0)
        .single()
        .ok_or_else(|| "invalid timestamp".into())
}

fn make_claim(
    id: &str,
    claim_key: &str,
    version: u64,
    body: &str,
    ts: chrono::DateTime<Utc>,
) -> Result<MemoryRecord, Box<dyn Error>> {
    Ok(MemoryRecord {
        schema_version: MEMORY_RECORD_SCHEMA_VERSION,
        memory_id: id.into(),
        kind: MemoryKind::TechnicalDecision,
        scope: MemoryScope::Project,
        project_id: Some("nession".into()),
        claim_key: claim_key.into(),
        version,
        supersedes: None,
        superseded_ids: Vec::new(),
        status: MemoryStatus::Active,
        provenance: vec![MemoryProvenance {
            conversation_identity: CanonicalConversationIdentity::new(
                "codex",
                "scope-sc03",
                format!("conv-{id}"),
            )?,
            source_generation: 1,
            segment_seq: 0,
            record_range: RecordRange {
                start_line: 1,
                end_line: 2,
            },
            source_sha256: sha256_hex(body.as_bytes()),
            extracted_at: ts,
            extractor_version: "p1-sc03-v1".into(),
            confidence: 0.9,
            year: Some(2026),
            month: Some(12),
            shard_name: None,
        }],
        conflicts_with: Vec::new(),
        tags: vec!["conflict".into()],
        title: Some(format!("Claim {id}")),
        created_at: ts,
        updated_at: ts,
        retraction: None,
        body_md: body.into(),
    })
}

#[tokio::test]
async fn contradictory_claims_become_contested_then_resolve_to_version_plus_one() -> TestResult {
    let dir = tempfile::tempdir()?;
    let store = CuratedMemoryStore::new(
        MemoryBranchLayout::from_root(dir.path().join("repo")),
        RedactionGate::new(),
    )?;
    let t1 = ts_day(10)?;
    let t2 = ts_day(11)?;
    let t3 = ts_day(12)?;
    let t4 = ts_day(13)?;

    // 1. Initial claim v1 -> Active.
    let v1 = make_claim(
        "claim-a",
        "memory.shard.hard_limit",
        1,
        "Hard limit is 4.0 GiB",
        t1,
    )?;
    match store.promote_to_main(v1, t1)? {
        PromoteOutcome::Activated { record, .. } => {
            assert_eq!(record.status, MemoryStatus::Active);
            assert!(record.conflicts_with.is_empty());
        }
        other => return Err(format!("expected Activated, got {other:?}").into()),
    }

    // 2. Contradictory claim under same claim_key -> BOTH Contested with bidirectional links.
    let v2 = make_claim(
        "claim-b",
        "memory.shard.hard_limit",
        1,
        "Hard limit is 3.5 GiB",
        t2,
    )?;
    match store.promote_to_main(v2, t2)? {
        PromoteOutcome::Contested {
            incoming,
            conflicted_ids,
            conflict_proposal_path,
            ..
        } => {
            assert_eq!(incoming.status, MemoryStatus::Contested);
            assert_eq!(conflicted_ids, vec!["claim-a".to_string()]);
            assert!(conflict_proposal_path.is_file());
        }
        other => return Err(format!("expected Contested, got {other:?}").into()),
    }

    let a_after = store.get_record("claim-a")?.ok_or("claim-a missing")?;
    let b_after = store.get_record("claim-b")?.ok_or("claim-b missing")?;
    assert_eq!(a_after.status, MemoryStatus::Contested);
    assert_eq!(b_after.status, MemoryStatus::Contested);
    assert_eq!(a_after.conflicts_with, vec!["claim-b".to_string()]);
    assert_eq!(b_after.conflicts_with, vec!["claim-a".to_string()]);
    assert_eq!(a_after.body_md, "Hard limit is 4.0 GiB");
    assert_eq!(b_after.body_md, "Hard limit is 3.5 GiB");

    // 3. Third contradictory claim -> complete bidirectional conflict graph.
    let v3 = make_claim(
        "claim-c",
        "memory.shard.hard_limit",
        2,
        "Hard limit is 3.0 GiB",
        t3,
    )?;
    let _ = store.promote_to_main(v3, t3)?;
    let a3 = store.get_record("claim-a")?.ok_or("claim-a missing")?;
    let b3 = store.get_record("claim-b")?.ok_or("claim-b missing")?;
    let c3 = store.get_record("claim-c")?.ok_or("claim-c missing")?;
    assert_eq!(a3.conflicts_with, vec!["claim-b", "claim-c"]);
    assert_eq!(b3.conflicts_with, vec!["claim-a", "claim-c"]);
    assert_eq!(c3.conflicts_with, vec!["claim-a", "claim-b"]);

    // Default active list excludes contested claims.
    assert!(store.list_active_records()?.is_empty());

    // 4. Explicit resolution creates version = max(1, 1, 2) + 1 = 3 and marks priors Superseded.
    let resolution = store.resolve_conflict(ResolveConflictRequest {
        claim_key: "memory.shard.hard_limit".into(),
        scope: MemoryScope::Project,
        project_id: Some("nession".into()),
        new_memory_id: "claim-resolved-v3".into(),
        kind: MemoryKind::TechnicalDecision,
        provenance: c3.provenance,
        tags: vec!["resolved".into()],
        title: Some("Resolved shard hard limit".into()),
        body_md: "Converged policy: soft warn 3.0 GiB, hard rollover 3.5 GiB.".into(),
        resolved_at: t4,
    })?;

    assert_eq!(resolution.resolved_record.version, 3);
    assert_eq!(resolution.resolved_record.status, MemoryStatus::Active);
    assert_eq!(
        resolution.resolved_record.supersedes.as_deref(),
        Some("claim-c")
    );
    assert_eq!(
        resolution.resolved_record.superseded_ids,
        vec!["claim-a", "claim-b", "claim-c"]
    );
    assert!(resolution.resolved_record.conflicts_with.is_empty());

    for prior_id in ["claim-a", "claim-b", "claim-c"] {
        let prior = store.get_record(prior_id)?.ok_or("prior missing")?;
        assert_eq!(prior.status, MemoryStatus::Superseded);
    }

    let archived = store.load_branch_records(MemoryBranch::Archive)?;
    assert_eq!(archived.len(), 3);
    assert!(archived
        .iter()
        .all(|r| r.status == MemoryStatus::Superseded));

    // Default retrieval returns ONLY the resolved Active v3 record.
    let cas = Arc::new(LocalCasAdapter::new(dir.path().join("cas"), 3)?);
    let catalog = ShardCatalog::new(ShardRolloverPolicy::default(), 2026, 12, t4)?;
    let registry = ShardAdapterRegistry::new(cas, catalog);
    let retriever = TieredRetriever::new(&store, None, &registry);
    let resp = retriever
        .retrieve_default(&DefaultRetrievalRequest {
            agent_id: "agent-sc03".into(),
            now: t4,
            policy: TieredRetrievalPolicy::default(),
            query: None,
            manifest_filter: ManifestFilter::default(),
            requested_identities: Vec::new(),
        })
        .await?;
    assert_eq!(resp.curated_records.len(), 1);
    assert_eq!(
        resp.curated_records.first().map(|r| r.memory_id.as_str()),
        Some("claim-resolved-v3")
    );
    Ok(())
}
