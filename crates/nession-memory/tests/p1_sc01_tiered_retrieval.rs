use std::error::Error;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Duration, TimeZone, Utc};
use nession_coding_agent::read_model::{Coverage, ProjectionFilter};
use nession_coding_agent::read_pagination::{RetentionBoundary, SnapshotWatermark};
use nession_coding_agent::Completeness;
use nession_memory::identity::sha256_hex;
use nession_memory::{
    AdapterCapabilities, BatchFlushReceipt, CanonicalConversationIdentity, ColdFetchRequest,
    ColdFetchTrigger, ConversationCoverageState, ConversationManifest, CuratedMemoryStore,
    DefaultRetrievalRequest, LineageMetadata, LocalCasAdapter, LocalMemoryFtsIndex,
    LosslessPolicySnapshot, ManifestFilter, MemoryBranchLayout, MemoryError, MemoryKind,
    MemoryProvenance, MemoryRecord, MemoryScope, MemoryStatus, MemoryStorageAdapter,
    PruningGapMarker, PutManifestReceipt, PutManifestRequest, PutSegmentReceipt, PutSegmentRequest,
    PutTombstoneReceipt, PutTombstoneRequest, RecordRange, RedactionGate, RetractRecordRequest,
    RetrievedSegment, SealedSegmentMeta, SegmentHead, SegmentIdempotencyKey, SegmentLocator,
    ShardAdapterRegistry, ShardCatalog, ShardRolloverPolicy, TieredRetrievalPolicy,
    TieredRetriever, MEMORY_RECORD_SCHEMA_VERSION,
};

type TestResult = Result<(), Box<dyn Error>>;

struct CountingAdapter {
    inner: Arc<LocalCasAdapter>,
    get_segment_calls: AtomicUsize,
}

impl CountingAdapter {
    fn new(inner: Arc<LocalCasAdapter>) -> Self {
        Self {
            inner,
            get_segment_calls: AtomicUsize::new(0),
        }
    }

    fn calls(&self) -> usize {
        self.get_segment_calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl MemoryStorageAdapter for CountingAdapter {
    fn capabilities(&self) -> AdapterCapabilities {
        self.inner.capabilities()
    }

    async fn put_segment(&self, req: PutSegmentRequest) -> Result<PutSegmentReceipt, MemoryError> {
        self.inner.put_segment(req).await
    }

    async fn put_manifest(
        &self,
        req: PutManifestRequest,
    ) -> Result<PutManifestReceipt, MemoryError> {
        self.inner.put_manifest(req).await
    }

    async fn get_segment(&self, locator: &SegmentLocator) -> Result<RetrievedSegment, MemoryError> {
        self.get_segment_calls.fetch_add(1, Ordering::SeqCst);
        self.inner.get_segment(locator).await
    }

    async fn head_segment(
        &self,
        locator: &SegmentLocator,
    ) -> Result<Option<SegmentHead>, MemoryError> {
        self.inner.head_segment(locator).await
    }

    async fn list_manifests(
        &self,
        filter: &ManifestFilter,
    ) -> Result<Vec<ConversationManifest>, MemoryError> {
        self.inner.list_manifests(filter).await
    }

    async fn put_tombstone(
        &self,
        req: PutTombstoneRequest,
    ) -> Result<PutTombstoneReceipt, MemoryError> {
        self.inner.put_tombstone(req).await
    }

    async fn flush_batch(&self, message: &str) -> Result<BatchFlushReceipt, MemoryError> {
        self.inner.flush_batch(message).await
    }
}

fn fixed_dt(year: i32, month: u32, day: u32) -> Result<DateTime<Utc>, Box<dyn Error>> {
    Utc.with_ymd_and_hms(year, month, day, 12, 0, 0)
        .single()
        .ok_or_else(|| "invalid timestamp".into())
}

async fn seed_conversation(
    adapter: &dyn MemoryStorageAdapter,
    identity: CanonicalConversationIdentity,
    year: i32,
    month: u32,
    updated_at: DateTime<Utc>,
    lines: &[&str],
) -> Result<String, Box<dyn Error>> {
    let payload = format!("{}\n", lines.join("\n"));
    let bytes = payload.into_bytes();
    let seg_sha = sha256_hex(&bytes);
    let line_count = u64::try_from(lines.len())?;
    let logical_bytes = u64::try_from(bytes.len())?;

    let _ = adapter
        .put_segment(PutSegmentRequest {
            key: SegmentIdempotencyKey {
                identity: identity.clone(),
                source_generation: 1,
                segment_seq: 0,
                segment_sha256: seg_sha.clone(),
            },
            year,
            month,
            logical_bytes: bytes,
            line_count,
            created_at: updated_at,
        })
        .await?;

    let manifest = ConversationManifest {
        schema_version: 1,
        identity,
        agent_id: "agent-p1".into(),
        source_generation: 1,
        year,
        month,
        lineage: LineageMetadata::default(),
        segments: vec![SealedSegmentMeta {
            source_generation: 1,
            segment_seq: 0,
            filename: "seg-0000.jsonl".into(),
            segment_sha256: seg_sha.clone(),
            logical_bytes,
            line_count,
            byte_start: 0,
            byte_end: logical_bytes,
            created_at: updated_at,
        }],
        pruning_gap: None,
        coverage: Coverage {
            source_completeness: Completeness::Complete,
            raw_records: line_count,
            projected_records: line_count,
            filtered_records: 0,
            unknown_records: 0,
            malformed_records: 0,
            unreadable_records: 0,
            partial_tail: false,
            applied_filters: Vec::new(),
        },
        watermark: SnapshotWatermark {
            retained_count: line_count,
            retained_start_order: 0,
            retained_end_order: line_count.saturating_sub(1),
            source_bytes: logical_bytes,
            snapshot_digest: seg_sha.clone(),
        },
        boundary: RetentionBoundary::default(),
        lossless_policy: LosslessPolicySnapshot::default(),
        empty_no_transcript: false,
        updated_at,
    };
    let _ = adapter
        .put_manifest(PutManifestRequest { manifest })
        .await?;
    Ok(seg_sha)
}

#[tokio::test]
async fn default_retrieval_serves_active_plus_hot_and_never_fetches_cold_shards() -> TestResult {
    let dir = tempfile::tempdir()?;
    let gate = RedactionGate::new();
    let store = CuratedMemoryStore::new(
        MemoryBranchLayout::from_root(dir.path().join("repo")),
        gate.clone(),
    )?;

    let now = fixed_dt(2026, 12, 31)?;
    let hot_ts = now - Duration::days(2);
    let cold_2025_ts = fixed_dt(2025, 11, 10)?;
    let cold_2026h1_ts = fixed_dt(2026, 4, 15)?;

    let hot_cas = Arc::new(LocalCasAdapter::new(dir.path().join("hot-cas"), 3)?);
    let cold_2025h2 = Arc::new(CountingAdapter::new(Arc::new(LocalCasAdapter::new(
        dir.path().join("shard-2025h2"),
        3,
    )?)));
    let cold_2026h1 = Arc::new(CountingAdapter::new(Arc::new(LocalCasAdapter::new(
        dir.path().join("shard-2026h1"),
        3,
    )?)));

    let hot_id = CanonicalConversationIdentity::new("claude-code", "scope-h", "conv-hot")?;
    let cold_id_2025 = CanonicalConversationIdentity::new("codex", "scope-c1", "conv-cold-2025")?;
    let cold_id_2026 = CanonicalConversationIdentity::new("agy", "scope-c2", "conv-cold-2026")?;
    let empty_id = CanonicalConversationIdentity::new("agy", "scope-e", "conv-empty")?;
    let pruned_id = CanonicalConversationIdentity::new("claude-code", "scope-p", "conv-pruned")?;
    let missing_id = CanonicalConversationIdentity::new("codex", "scope-m", "conv-missing")?;

    let _ = seed_conversation(
        hot_cas.as_ref(),
        hot_id.clone(),
        2026,
        12,
        hot_ts,
        &[
            "{\"role\":\"user\",\"text\":\"hot line 1\"}",
            "{\"role\":\"assistant\",\"text\":\"hot line 2\"}",
            "{\"role\":\"assistant\",\"text\":\"hot line 3\"}",
        ],
    )
    .await?;

    let cold_2025_sha = seed_conversation(
        cold_2025h2.as_ref(),
        cold_id_2025.clone(),
        2025,
        11,
        cold_2025_ts,
        &[
            "{\"role\":\"user\",\"text\":\"old 2025 line 1\"}",
            "{\"role\":\"assistant\",\"text\":\"old 2025 line 2\"}",
            "{\"role\":\"assistant\",\"text\":\"old 2025 line 3\"}",
        ],
    )
    .await?;

    let _ = seed_conversation(
        cold_2026h1.as_ref(),
        cold_id_2026.clone(),
        2026,
        4,
        cold_2026h1_ts,
        &["{\"role\":\"user\",\"text\":\"cold 2026h1\"}"],
    )
    .await?;

    // Empty (0-step) conversation -> Absent.
    let _ = hot_cas
        .put_manifest(PutManifestRequest {
            manifest: ConversationManifest {
                schema_version: 1,
                identity: empty_id.clone(),
                agent_id: "agent-p1".into(),
                source_generation: 1,
                year: 2026,
                month: 12,
                lineage: LineageMetadata::default(),
                segments: Vec::new(),
                pruning_gap: None,
                coverage: Coverage::unknown_empty(),
                watermark: SnapshotWatermark {
                    retained_count: 0,
                    retained_start_order: 0,
                    retained_end_order: 0,
                    source_bytes: 0,
                    snapshot_digest: sha256_hex(b""),
                },
                boundary: RetentionBoundary::default(),
                lossless_policy: LosslessPolicySnapshot::default(),
                empty_no_transcript: true,
                updated_at: hot_ts,
            },
        })
        .await?;

    // Pruned conversation -> PrunedOrUnavailable.
    let _ = hot_cas
        .put_manifest(PutManifestRequest {
            manifest: ConversationManifest {
                schema_version: 1,
                identity: pruned_id.clone(),
                agent_id: "agent-p1".into(),
                source_generation: 1,
                year: 2026,
                month: 11,
                lineage: LineageMetadata::default(),
                segments: Vec::new(),
                pruning_gap: Some(PruningGapMarker {
                    conversation_id: pruned_id.conversation_id.clone(),
                    source: "history.jsonl".into(),
                    recorded_cwd: Some("/workspace/nession".into()),
                    detected_at: hot_ts,
                }),
                coverage: Coverage {
                    source_completeness: Completeness::Partial,
                    ..Coverage::unknown_empty()
                },
                watermark: SnapshotWatermark {
                    retained_count: 0,
                    retained_start_order: 0,
                    retained_end_order: 0,
                    source_bytes: 0,
                    snapshot_digest: sha256_hex(b""),
                },
                boundary: RetentionBoundary::default(),
                lossless_policy: LosslessPolicySnapshot::default(),
                empty_no_transcript: false,
                updated_at: hot_ts,
            },
        })
        .await?;

    // Persist and reload catalog/shards.json.
    let mut catalog = ShardCatalog::new(ShardRolloverPolicy::default(), 2025, 11, cold_2025_ts)?;
    let _ = catalog.plan_write(2026, 4, 1024, cold_2026h1_ts)?;
    let catalog_path = dir.path().join("catalog/shards.json");
    catalog.save_json(&catalog_path)?;
    let loaded_catalog = ShardCatalog::load_json(&catalog_path)?;

    let mut registry = ShardAdapterRegistry::new(hot_cas, loaded_catalog);
    registry.register_shard_adapter("nession-memory-raw-2025H2", cold_2025h2.clone());
    registry.register_shard_adapter("nession-memory-raw-2026H1", cold_2026h1.clone());

    // Curated records: 1 Active (pointing to cold 2025H2 provenance), 1 Staging, 1 Retracted.
    let active_rec = MemoryRecord {
        schema_version: MEMORY_RECORD_SCHEMA_VERSION,
        memory_id: "mem-active-1".into(),
        kind: MemoryKind::TechnicalDecision,
        scope: MemoryScope::Project,
        project_id: Some("nession".into()),
        claim_key: "claim.active".into(),
        version: 1,
        supersedes: None,
        superseded_ids: Vec::new(),
        status: MemoryStatus::Active,
        provenance: vec![MemoryProvenance {
            conversation_identity: cold_id_2025.clone(),
            source_generation: 1,
            segment_seq: 0,
            record_range: RecordRange {
                start_line: 2,
                end_line: 2,
            },
            source_sha256: cold_2025_sha.clone(),
            extracted_at: cold_2025_ts,
            extractor_version: "p1-sc01-v1".into(),
            confidence: 0.96,
            year: Some(2025),
            month: Some(11),
            shard_name: None,
        }],
        conflicts_with: Vec::new(),
        tags: vec!["architecture".into()],
        title: Some("Active decision".into()),
        created_at: now,
        updated_at: now,
        retraction: None,
        body_md: "Decision derived from 2025H2 cold archive.".into(),
    };
    let _ = store.promote_to_main(active_rec.clone(), now)?;

    let mut staged_rec = active_rec.clone();
    staged_rec.memory_id = "mem-staged".into();
    staged_rec.claim_key = "claim.staged".into();
    let _ = store.stage_candidate(&staged_rec)?;

    let mut retracted_rec = active_rec.clone();
    retracted_rec.memory_id = "mem-retracted".into();
    retracted_rec.claim_key = "claim.retracted".into();
    let _ = store.promote_to_main(retracted_rec, now)?;
    let _ = store.retract_record(RetractRecordRequest {
        memory_id: "mem-retracted".into(),
        reason: "invalidated".into(),
        retracted_by: "owner".into(),
        retracted_at: now,
        purge_scheduled_at: None,
        scrub_body: true,
    })?;

    let mut fts = LocalMemoryFtsIndex::open_in_memory()?;
    let _ = fts.rebuild_from_main_dir(&store.layout().main_dir, &gate)?;

    let retriever = TieredRetriever::new(&store, Some(&fts), &registry);
    let resp = retriever
        .retrieve_default(&DefaultRetrievalRequest {
            agent_id: "agent-p1".into(),
            now,
            policy: TieredRetrievalPolicy {
                hot_window_days: 7,
                max_hot_bytes: 90,
                max_hot_tokens: 1000,
                max_curated_records: 10,
            },
            query: None,
            manifest_filter: ManifestFilter::default(),
            requested_identities: vec![missing_id.clone()],
        })
        .await?;

    // Strictly ZERO cold segment fetches during default retrieval.
    assert_eq!(resp.cold_segments_fetched, 0);
    assert_eq!(cold_2025h2.calls(), 0);
    assert_eq!(cold_2026h1.calls(), 0);

    // Only active curated record returned (never staged, never retracted).
    assert_eq!(resp.curated_records.len(), 1);
    assert_eq!(
        resp.curated_records.first().map(|r| r.memory_id.as_str()),
        Some("mem-active-1")
    );

    // Hot window served within byte budget and records PayloadBounded truncation.
    assert_eq!(resp.hot_conversations.len(), 1);
    let hot = resp.hot_conversations.first().ok_or("missing hot item")?;
    assert_eq!(hot.conversation_ref.provider_conversation_id, "conv-hot");
    assert!(hot.bytes_returned <= 90);
    assert!(hot.lines.len() < 3);
    assert!(hot
        .coverage
        .applied_filters
        .contains(&ProjectionFilter::PayloadBounded));
    assert!(hot.boundary.older_history_truncated);

    // Cold (>7d) omitted with Filtered coverage and shard resolved via catalog/shards.json.
    assert_eq!(resp.cold_archive_omitted.len(), 2);
    let cold_2025_ptr = resp
        .cold_archive_omitted
        .iter()
        .find(|p| p.identity == cold_id_2025)
        .ok_or("missing cold 2025 pointer")?;
    assert_eq!(
        cold_2025_ptr.resolved_shard.as_deref(),
        Some("nession-memory-raw-2025H2")
    );
    assert!(matches!(
        cold_2025_ptr.coverage_state,
        ConversationCoverageState::Filtered { .. }
    ));

    // Absent vs PrunedOrUnavailable are explicitly distinguished.
    assert_eq!(resp.absent_conversations.len(), 2);
    assert!(resp
        .absent_conversations
        .iter()
        .any(|a| a.identity == empty_id));
    assert!(resp
        .absent_conversations
        .iter()
        .any(|a| a.identity == missing_id));
    assert_eq!(resp.pruned_conversations.len(), 1);
    assert_eq!(
        resp.pruned_conversations.first().map(|p| &p.identity),
        Some(&pruned_id)
    );
    assert_eq!(resp.coverage_summary.cold_filtered, 2);
    assert_eq!(resp.coverage_summary.absent_or_empty, 2);
    assert_eq!(resp.coverage_summary.pruned_or_unavailable, 1);

    // Provenance drill-down fetches exact line slice from resolved 2025H2 shard and verifies SHA-256.
    let drill = retriever
        .drill_down_provenance("agent-p1", &active_rec, 0)
        .await?;
    assert_eq!(cold_2025h2.calls(), 1);
    assert_eq!(cold_2026h1.calls(), 0);
    assert_eq!(
        drill.resolved_shard.as_deref(),
        Some("nession-memory-raw-2025H2")
    );
    assert_eq!(
        drill.verified_sha256.as_deref(),
        Some(cold_2025_sha.as_str())
    );
    assert_eq!(
        drill.lines,
        vec!["{\"role\":\"assistant\",\"text\":\"old 2025 line 2\"}".to_string()]
    );

    // Explicit cold request resolves 2026H1 shard on demand.
    let explicit = retriever
        .fetch_cold_segment(
            "agent-p1",
            &ColdFetchRequest {
                trigger: ColdFetchTrigger::ExplicitRequest {
                    reason: "user asked to inspect archived 2026H1 session".into(),
                },
                identity: cold_id_2026,
                source_generation: 1,
                segment_seq: 0,
                year: 2026,
                month: 4,
                preferred_shard: None,
                expected_sha256: None,
                record_range: None,
            },
        )
        .await?;
    assert_eq!(cold_2026h1.calls(), 1);
    assert_eq!(
        explicit.resolved_shard.as_deref(),
        Some("nession-memory-raw-2026H1")
    );
    assert_eq!(
        explicit.lines,
        vec!["{\"role\":\"user\",\"text\":\"cold 2026h1\"}".to_string()]
    );
    Ok(())
}
