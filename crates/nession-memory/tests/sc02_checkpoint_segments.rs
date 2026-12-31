use std::error::Error;
use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use nession_memory::{
    adapter::{
        AdapterCapabilities, ManifestFilter, MemoryStorageAdapter, PutManifestReceipt,
        PutManifestRequest, PutOutcome, PutSegmentReceipt, PutSegmentRequest, PutTombstoneReceipt,
        PutTombstoneRequest, RetrievedSegment, SegmentCompression, SegmentHead, SegmentLocator,
    },
    checkpoint::classify_source_delta,
    identity::sha256_hex,
    seal_delta_segments, AttributionDecision, CanonicalConversationIdentity, CheckpointStore,
    ConversationManifest, DiscoveredSource, DiscoveryStatus, LineageMetadata, MemoryError,
    MemorySyncConfig, MemorySyncCoordinator, RedactionGate, SealOptions, SourceDelta,
    SyncCycleRequest,
};
use tokio::sync::Mutex;

type TestResult = Result<(), Box<dyn Error>>;

struct FaultingAdapter {
    inner: nession_memory::LocalCasAdapter,
    fail_on_call: AtomicUsize,
    put_calls: AtomicUsize,
    uploaded_keys: Mutex<Vec<String>>,
}

impl FaultingAdapter {
    fn new(inner: nession_memory::LocalCasAdapter, fail_on_call: usize) -> Self {
        Self {
            inner,
            fail_on_call: AtomicUsize::new(fail_on_call),
            put_calls: AtomicUsize::new(0),
            uploaded_keys: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait]
impl MemoryStorageAdapter for FaultingAdapter {
    fn capabilities(&self) -> AdapterCapabilities {
        self.inner.capabilities()
    }

    async fn put_segment(&self, req: PutSegmentRequest) -> Result<PutSegmentReceipt, MemoryError> {
        let call_num = self.put_calls.fetch_add(1, Ordering::SeqCst) + 1;
        let fail_at = self.fail_on_call.load(Ordering::SeqCst);
        if fail_at != 0 && call_num == fail_at {
            return Err(MemoryError::Storage("injected mid-upload failure".into()));
        }
        let receipt = self.inner.put_segment(req.clone()).await?;
        self.uploaded_keys.lock().await.push(req.key.display_key());
        Ok(receipt)
    }

    async fn put_manifest(
        &self,
        req: PutManifestRequest,
    ) -> Result<PutManifestReceipt, MemoryError> {
        self.inner.put_manifest(req).await
    }

    async fn get_segment(&self, locator: &SegmentLocator) -> Result<RetrievedSegment, MemoryError> {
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
}

#[tokio::test]
async fn checkpoint_wal_distinguishes_append_vs_rewrite_and_resumes_without_reupload() -> TestResult
{
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("checkpoints.sqlite");
    let store = CheckpointStore::open(&db_path)?;
    assert_eq!(store.journal_mode()?.to_ascii_lowercase(), "wal");

    let cas = nession_memory::LocalCasAdapter::new(dir.path().join("cas"), 3)?;
    let adapter = Arc::new(FaultingAdapter::new(cas, 2)); // Fail segment 2 on first attempt.

    let transcript_path = dir.path().join("conv.jsonl");
    let line_a = format!("{{\"seq\":1,\"text\":\"{}\"}}\n", "a".repeat(120));
    let line_b = format!("{{\"seq\":2,\"text\":\"{}\"}}\n", "b".repeat(120));
    let line_c = format!("{{\"seq\":3,\"text\":\"{}\"}}\n", "c".repeat(120));
    fs::write(&transcript_path, format!("{line_a}{line_b}{line_c}"))?;

    let cfg = MemorySyncConfig {
        enabled: true,
        agent_id: "agent-sc02".into(),
        segment_max_bytes: 200, // Forces 1 line per segment (3 sealed segments).
        ..MemorySyncConfig::default()
    };
    let identity = CanonicalConversationIdentity::new("claude-code", "scope-1", "conv-sc02")?;
    let source = DiscoveredSource {
        identity: identity.clone(),
        source_path: Some(transcript_path.clone()),
        compressed_zstd: false,
        lineage: LineageMetadata::default(),
        last_activity_at: Utc::now(),
        file_bytes: 0,
        status: DiscoveryStatus::Active,
        attribution: AttributionDecision::Allowed,
    };

    let coord = MemorySyncCoordinator::new(cfg.clone(), RedactionGate::new(), adapter.clone());
    let first_report = coord
        .run_cycle(
            &store,
            None,
            SyncCycleRequest {
                sources: vec![source.clone()],
                now: Utc::now(),
                force_immediate: true,
                last_batch_at: None,
                commit_message: "sync 1".into(),
            },
        )
        .await?;
    assert_eq!(first_report.stats.segments_created, 1);
    assert_eq!(first_report.stats.errors.len(), 1);

    // Clear fault injector and resume; segment 1 must NOT be re-uploaded.
    adapter.fail_on_call.store(0, Ordering::SeqCst);
    let resume_report = coord
        .run_cycle(
            &store,
            None,
            SyncCycleRequest {
                sources: vec![source.clone()],
                now: Utc::now(),
                force_immediate: true,
                last_batch_at: None,
                commit_message: "resume".into(),
            },
        )
        .await?;
    assert_eq!(resume_report.stats.segments_created, 2);
    assert!(resume_report.stats.errors.is_empty());
    let uploaded = adapter.uploaded_keys.lock().await.clone();
    assert_eq!(uploaded.len(), 3);
    assert!(uploaded.iter().any(|k| k.contains("seq-0001")));
    assert!(uploaded.iter().any(|k| k.contains("seq-0002")));
    assert!(uploaded.iter().any(|k| k.contains("seq-0003")));

    // Append line 4: checkpoint classifies Appended within generation 1.
    let cp_after_sync = store.get(&identity)?.ok_or("missing checkpoint")?;
    assert_eq!(cp_after_sync.source_generation, 1);
    let line_d = format!("{{\"seq\":4,\"text\":\"{}\"}}\n", "d".repeat(120));
    let appended_bytes = format!("{line_a}{line_b}{line_c}{line_d}");
    assert!(matches!(
        classify_source_delta(Some(&cp_after_sync), appended_bytes.as_bytes()),
        SourceDelta::Appended { generation: 1, .. }
    ));

    // Same-size in-place rewrite: must open generation 2 instead of overwriting gen-1.
    let rewritten_bytes = format!(
        "{{\"seq\":1,\"text\":\"{}\"}}\n{line_b}{line_c}",
        "X".repeat(120)
    );
    assert_eq!(
        rewritten_bytes.len(),
        format!("{line_a}{line_b}{line_c}").len()
    );
    assert!(matches!(
        classify_source_delta(Some(&cp_after_sync), rewritten_bytes.as_bytes()),
        SourceDelta::Rewritten {
            previous_generation: 1,
            new_generation: 2
        }
    ));

    fs::write(&transcript_path, &rewritten_bytes)?;
    let rewrite_report = coord
        .run_cycle(
            &store,
            None,
            SyncCycleRequest {
                sources: vec![source],
                now: Utc::now(),
                force_immediate: true,
                last_batch_at: None,
                commit_message: "rewrite".into(),
            },
        )
        .await?;
    assert_eq!(rewrite_report.stats.rewritten_generations, 1);
    assert_eq!(rewrite_report.stats.segments_created, 3);
    let cp_gen2 = store.get(&identity)?.ok_or("missing gen2 checkpoint")?;
    assert_eq!(cp_gen2.source_generation, 2);

    // Idempotent retry on LocalCasAdapter returns AlreadyExists, mismatch conflicts.
    let cas_only = nession_memory::LocalCasAdapter::new(dir.path().join("cas-idem"), 3)?;
    let gate = RedactionGate::new();
    let sealed = seal_delta_segments(
        &identity,
        1,
        1,
        line_a.as_bytes(),
        0,
        &SealOptions {
            config: &cfg,
            redaction_gate: &gate,
            now: Utc::now(),
        },
    )?;
    let seg = sealed.first().ok_or("expected segment")?;
    let req = PutSegmentRequest {
        key: seg.key.clone(),
        year: 2026,
        month: 12,
        logical_bytes: seg.logical_bytes.clone(),
        line_count: seg.line_count,
        created_at: seg.created_at,
    };
    let r1 = cas_only.put_segment(req.clone()).await?;
    let r2 = cas_only.put_segment(req.clone()).await?;
    assert_eq!(r1.outcome, PutOutcome::Created);
    assert_eq!(r2.outcome, PutOutcome::AlreadyExists);
    assert!(matches!(
        r1.compression,
        SegmentCompression::Zstd { level: 3 }
    ));

    let mut bad_req = req;
    bad_req.logical_bytes = b"{\"tampered\":true}\n".to_vec();
    bad_req.key.segment_sha256 = sha256_hex(&bad_req.logical_bytes);
    let err = cas_only.put_segment(bad_req).await;
    assert!(matches!(
        err,
        Err(MemoryError::ImmutableSegmentConflict { .. })
    ));
    Ok(())
}
