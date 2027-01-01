//! Integration tests for Issue #5895 (Memory Runtime P2c):
//! P1 async extraction engine, SQLite WAL monthly budget ledger, and
//! confidence/conflict promotion governance (`SC-01..SC-04`).
//!
//! Uses deterministic mock extractors only (zero live LLM calls).

use std::error::Error;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{DateTime, Duration, TimeZone, Utc};
use nession_memory::identity::sha256_hex;
use nession_memory::redaction::RedactorFaultMode;
use nession_memory::{
    utc_month_key, CanonicalConversationIdentity, CuratedMemoryStore, ExtractionBudgetLedger,
    ExtractionCadence, ExtractionCoordinator, ExtractionCycleRequest, ExtractionCycleStatus,
    ExtractionDeltaSegment, ExtractionOutput, ExtractionRequest, ExtractionTrigger,
    ExtractionUsage, LocalCasAdapter, MemoryBranch, MemoryBranchLayout, MemoryError,
    MemoryExtractionConfig, MemoryExtractor, MemoryKind, MemoryProvenance, MemoryRecord,
    MemoryScope, MemoryStatus, MemoryStorageAdapter, PromotionDecision, PutSegmentRequest,
    RecordRange, RedactionGate, ResolveConflictRequest, SegmentIdempotencyKey,
    CURATED_FILE_MAX_BYTES, DEFAULT_AUTO_PROMOTE_MIN_CONFIDENCE,
    DEFAULT_EXTRACTION_MAX_DELTA_WINDOW_DAYS, DEFAULT_EXTRACTION_MODEL_TIER,
    DEFAULT_MONTHLY_COST_MICROS_BUDGET, DEFAULT_MONTHLY_TOKEN_BUDGET, MEMORY_RECORD_SCHEMA_VERSION,
};

type TestResult = Result<(), Box<dyn Error>>;

fn fixed_ts(year: i32, month: u32, day: u32, hour: u32) -> Result<DateTime<Utc>, Box<dyn Error>> {
    Utc.with_ymd_and_hms(year, month, day, hour, 0, 0)
        .single()
        .ok_or_else(|| "invalid test timestamp".into())
}

struct MockExtractor {
    estimate: ExtractionUsage,
    usage: ExtractionUsage,
    candidates: Vec<MemoryRecord>,
    calls: Arc<AtomicUsize>,
    seen_delta_ids: Arc<Mutex<Vec<String>>>,
}

impl MockExtractor {
    fn new(
        estimate: ExtractionUsage,
        usage: ExtractionUsage,
        candidates: Vec<MemoryRecord>,
    ) -> Self {
        Self {
            estimate,
            usage,
            candidates,
            calls: Arc::new(AtomicUsize::new(0)),
            seen_delta_ids: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn captured_ids(&self) -> Result<Vec<String>, Box<dyn Error>> {
        let guard = self
            .seen_delta_ids
            .lock()
            .map_err(|_| "mock extractor mutex poisoned")?;
        Ok(guard.clone())
    }
}

#[async_trait]
impl MemoryExtractor for MockExtractor {
    fn estimate_usage(&self, _req: &ExtractionRequest) -> ExtractionUsage {
        self.estimate
    }

    async fn extract(&self, req: &ExtractionRequest) -> Result<ExtractionOutput, MemoryError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let mut guard = self
            .seen_delta_ids
            .lock()
            .map_err(|_| MemoryError::Storage("mock extractor mutex poisoned".into()))?;
        guard.extend(
            req.deltas
                .iter()
                .map(|d| d.identity.conversation_id.clone()),
        );
        Ok(ExtractionOutput {
            candidates: self.candidates.clone(),
            usage: self.usage,
        })
    }
}

async fn seed_p0_segment(
    cas: &LocalCasAdapter,
    provider: &str,
    scope: &str,
    conv_id: &str,
    bytes: &[u8],
    ts: DateTime<Utc>,
) -> Result<(CanonicalConversationIdentity, String), Box<dyn Error>> {
    let identity = CanonicalConversationIdentity::new(provider, scope, conv_id)?;
    let sha = sha256_hex(bytes);
    let line_count = u64::try_from(bytes.iter().filter(|b| **b == b'\n').count())?;
    cas.put_segment(PutSegmentRequest {
        key: SegmentIdempotencyKey {
            identity: identity.clone(),
            source_generation: 1,
            segment_seq: 0,
            segment_sha256: sha.clone(),
        },
        year: 2026,
        month: 12,
        logical_bytes: bytes.to_vec(),
        line_count: line_count.max(1),
        created_at: ts,
    })
    .await?;
    Ok((identity, sha))
}

fn make_delta(
    identity: CanonicalConversationIdentity,
    sha: String,
    activity_at: DateTime<Utc>,
    jsonl: &str,
) -> ExtractionDeltaSegment {
    ExtractionDeltaSegment {
        identity,
        source_generation: 1,
        segment_seq: 0,
        source_sha256: sha,
        year: 2026,
        month: 12,
        shard_name: Some("nession-memory-raw-2026H2".into()),
        activity_at,
        line_count: 1,
        redacted_jsonl: jsonl.to_string(),
    }
}

fn make_provenance(
    identity: CanonicalConversationIdentity,
    sha: String,
    confidence: f64,
    ts: DateTime<Utc>,
) -> MemoryProvenance {
    MemoryProvenance {
        conversation_identity: identity,
        source_generation: 1,
        segment_seq: 0,
        record_range: RecordRange {
            start_line: 1,
            end_line: 1,
        },
        source_sha256: sha,
        extracted_at: ts,
        extractor_version: "p2c-mock-v1".into(),
        confidence,
        year: Some(2026),
        month: Some(12),
        shard_name: Some("nession-memory-raw-2026H2".into()),
    }
}

fn make_candidate(
    memory_id: &str,
    claim_key: &str,
    project_id: &str,
    provenance: Vec<MemoryProvenance>,
    body_md: &str,
    ts: DateTime<Utc>,
) -> MemoryRecord {
    MemoryRecord {
        schema_version: MEMORY_RECORD_SCHEMA_VERSION,
        memory_id: memory_id.into(),
        kind: MemoryKind::TechnicalDecision,
        scope: MemoryScope::Project,
        project_id: Some(project_id.into()),
        claim_key: claim_key.into(),
        version: 1,
        supersedes: None,
        superseded_ids: Vec::new(),
        status: MemoryStatus::Active,
        provenance,
        conflicts_with: Vec::new(),
        tags: vec!["p2c".into()],
        title: Some(format!("Candidate {memory_id}")),
        created_at: ts,
        updated_at: ts,
        retraction: None,
        body_md: body_md.into(),
    }
}

#[tokio::test]
async fn sc01_config_defaults_cadence_window_and_wal_budget_fail_closed() -> TestResult {
    // 1. Default config invariants.
    let defaults = MemoryExtractionConfig::default();
    assert!(!defaults.enabled);
    assert_eq!(defaults.cadence, ExtractionCadence::PostSession);
    assert_eq!(
        defaults.max_delta_window_days,
        DEFAULT_EXTRACTION_MAX_DELTA_WINDOW_DAYS
    );
    assert_eq!(defaults.max_delta_window_days, 7);
    assert_eq!(defaults.model_tier, DEFAULT_EXTRACTION_MODEL_TIER);
    assert_eq!(defaults.monthly_token_budget, DEFAULT_MONTHLY_TOKEN_BUDGET);
    assert_eq!(
        defaults.monthly_cost_micros_budget,
        DEFAULT_MONTHLY_COST_MICROS_BUDGET
    );
    assert!(
        (defaults.auto_promote_min_confidence - DEFAULT_AUTO_PROMOTE_MIN_CONFIDENCE).abs()
            < f64::EPSILON
    );
    defaults.validate()?;

    // Invalid bounds rejected.
    let mut bad_window = defaults.clone();
    bad_window.max_delta_window_days = 0;
    assert!(matches!(
        bad_window.validate(),
        Err(MemoryError::Validation(_))
    ));
    bad_window.max_delta_window_days = 8;
    assert!(matches!(
        bad_window.validate(),
        Err(MemoryError::Validation(_))
    ));
    let mut bad_tier = defaults.clone();
    bad_tier.model_tier = "   ".into();
    assert!(matches!(
        bad_tier.validate(),
        Err(MemoryError::Validation(_))
    ));
    let mut bad_conf = defaults.clone();
    bad_conf.auto_promote_min_confidence = 1.2;
    assert!(matches!(
        bad_conf.validate(),
        Err(MemoryError::Validation(_))
    ));

    let dir = tempfile::tempdir()?;
    let cas = Arc::new(LocalCasAdapter::new(dir.path().join("cas"), 3)?);
    let store = CuratedMemoryStore::new(
        MemoryBranchLayout::from_root(dir.path().join("repo")),
        RedactionGate::new(),
    )?;
    let ledger = ExtractionBudgetLedger::open(&dir.path().join("budget.sqlite"))?;
    assert_eq!(ledger.journal_mode()?.to_ascii_lowercase(), "wal");

    let now = fixed_ts(2026, 12, 20, 12)?;
    let (id_8d, sha_8d) = seed_p0_segment(
        cas.as_ref(),
        "codex",
        "scope-p2c",
        "conv-8d-old",
        b"{\"role\":\"user\",\"text\":\"too old\"}\n",
        now - Duration::days(8),
    )
    .await?;
    let (id_7d, sha_7d) = seed_p0_segment(
        cas.as_ref(),
        "codex",
        "scope-p2c",
        "conv-7d-edge",
        b"{\"role\":\"user\",\"text\":\"edge day 7\"}\n",
        now - Duration::days(7),
    )
    .await?;
    let (id_1d, sha_1d) = seed_p0_segment(
        cas.as_ref(),
        "codex",
        "scope-p2c",
        "conv-1d-fresh",
        b"{\"role\":\"user\",\"text\":\"fresh day 1\"}\n",
        now - Duration::days(1),
    )
    .await?;

    let deltas = vec![
        make_delta(
            id_8d,
            sha_8d,
            now - Duration::days(8),
            "{\"role\":\"user\",\"text\":\"too old\"}\n",
        ),
        make_delta(
            id_7d,
            sha_7d,
            now - Duration::days(7),
            "{\"role\":\"user\",\"text\":\"edge day 7\"}\n",
        ),
        make_delta(
            id_1d,
            sha_1d,
            now - Duration::days(1),
            "{\"role\":\"user\",\"text\":\"fresh day 1\"}\n",
        ),
    ];

    // 2. Disabled by default -> zero extractor calls.
    let disabled_mock = Arc::new(MockExtractor::new(
        ExtractionUsage {
            tokens: 10,
            cost_micros: 10,
        },
        ExtractionUsage {
            tokens: 10,
            cost_micros: 10,
        },
        Vec::new(),
    ));
    let disabled_coord = ExtractionCoordinator::new(
        defaults,
        RedactionGate::new(),
        disabled_mock.clone(),
        cas.clone(),
    )?;
    let disabled_rep = disabled_coord
        .run_cycle(
            &store,
            &ledger,
            ExtractionCycleRequest {
                trigger: ExtractionTrigger::PostSession,
                now,
                last_run_at: None,
                deltas: deltas.clone(),
            },
        )
        .await?;
    assert_eq!(disabled_rep.status, ExtractionCycleStatus::Disabled);
    assert_eq!(disabled_mock.call_count(), 0);

    // 3. Daily cadence gating + <=7d window filtering.
    let daily_cfg = MemoryExtractionConfig {
        enabled: true,
        cadence: ExtractionCadence::Daily,
        monthly_token_budget: 100,
        monthly_cost_micros_budget: 500,
        ..MemoryExtractionConfig::default()
    };
    let daily_mock = Arc::new(MockExtractor::new(
        ExtractionUsage {
            tokens: 40,
            cost_micros: 200,
        },
        ExtractionUsage {
            tokens: 40,
            cost_micros: 200,
        },
        Vec::new(),
    ));
    let daily_coord = ExtractionCoordinator::new(
        daily_cfg.clone(),
        RedactionGate::new(),
        daily_mock.clone(),
        cas.clone(),
    )?;

    // Wrong trigger -> skipped.
    let wrong_trigger = daily_coord
        .run_cycle(
            &store,
            &ledger,
            ExtractionCycleRequest {
                trigger: ExtractionTrigger::PostSession,
                now,
                last_run_at: None,
                deltas: deltas.clone(),
            },
        )
        .await?;
    assert_eq!(
        wrong_trigger.status,
        ExtractionCycleStatus::SkippedCadenceNotDue
    );
    assert_eq!(daily_mock.call_count(), 0);

    // Too soon since last run (< 24h) -> skipped.
    let too_soon = daily_coord
        .run_cycle(
            &store,
            &ledger,
            ExtractionCycleRequest {
                trigger: ExtractionTrigger::Daily,
                now,
                last_run_at: Some(now - Duration::hours(12)),
                deltas: deltas.clone(),
            },
        )
        .await?;
    assert_eq!(too_soon.status, ExtractionCycleStatus::SkippedCadenceNotDue);
    assert_eq!(daily_mock.call_count(), 0);

    // Eligible daily run (>= 24h) processes ONLY 7d and 1d deltas.
    let ok_run = daily_coord
        .run_cycle(
            &store,
            &ledger,
            ExtractionCycleRequest {
                trigger: ExtractionTrigger::Daily,
                now,
                last_run_at: Some(now - Duration::hours(24)),
                deltas: deltas.clone(),
            },
        )
        .await?;
    assert_eq!(ok_run.status, ExtractionCycleStatus::Completed);
    assert_eq!(ok_run.deltas_considered, 3);
    assert_eq!(ok_run.deltas_filtered_out_of_window, 1);
    assert_eq!(ok_run.deltas_processed, 2);
    assert_eq!(
        daily_mock.captured_ids()?,
        vec!["conv-7d-edge".to_string(), "conv-1d-fresh".to_string()]
    );
    assert_eq!(daily_mock.call_count(), 1);

    let dec_usage = ledger.usage_for_month(now)?;
    assert_eq!(dec_usage.month_utc, "2026-12");
    assert_eq!(dec_usage.tokens_used, 40);
    assert_eq!(dec_usage.cost_micros_used, 200);
    assert_eq!(dec_usage.runs_count, 1);

    // 4. Token hard cap fails closed without mutating DB state.
    let over_tokens = ledger.try_consume(
        now,
        ExtractionUsage {
            tokens: 61,
            cost_micros: 1,
        },
        100,
        500,
        "fast-low-cost",
    );
    assert!(matches!(
        over_tokens,
        Err(MemoryError::BudgetExceeded { .. })
    ));
    assert_eq!(ledger.usage_for_month(now)?.tokens_used, 40);
    assert_eq!(ledger.usage_for_month(now)?.cost_micros_used, 200);

    // 5. Cost hard cap fails closed without mutating DB state.
    let over_cost = ledger.try_consume(
        now,
        ExtractionUsage {
            tokens: 1,
            cost_micros: 301,
        },
        100,
        500,
        "fast-low-cost",
    );
    assert!(matches!(over_cost, Err(MemoryError::BudgetExceeded { .. })));
    assert_eq!(ledger.usage_for_month(now)?.tokens_used, 40);
    assert_eq!(ledger.usage_for_month(now)?.cost_micros_used, 200);

    // 6. Preflight budget check blocks extractor invocation cleanly.
    let over_mock = Arc::new(MockExtractor::new(
        ExtractionUsage {
            tokens: 61,
            cost_micros: 100,
        },
        ExtractionUsage {
            tokens: 61,
            cost_micros: 100,
        },
        Vec::new(),
    ));
    let over_coord = ExtractionCoordinator::new(
        daily_cfg,
        RedactionGate::new(),
        over_mock.clone(),
        cas.clone(),
    )?;
    let skipped = over_coord
        .run_cycle(
            &store,
            &ledger,
            ExtractionCycleRequest {
                trigger: ExtractionTrigger::Daily,
                now: now + Duration::days(1),
                last_run_at: Some(now),
                deltas: deltas.clone(),
            },
        )
        .await?;
    assert!(matches!(
        skipped.status,
        ExtractionCycleStatus::SkippedBudgetExceeded { ref month_utc, .. }
            if month_utc == "2026-12"
    ));
    assert_eq!(over_mock.call_count(), 0);

    // 7. New UTC month gets fresh budget window.
    let jan = fixed_ts(2027, 1, 2, 12)?;
    assert_eq!(utc_month_key(jan), "2027-01");
    let jan_usage = ledger.try_consume(
        jan,
        ExtractionUsage {
            tokens: 50,
            cost_micros: 250,
        },
        100,
        500,
        "fast-low-cost",
    )?;
    assert_eq!(jan_usage.month_utc, "2027-01");
    assert_eq!(jan_usage.tokens_used, 50);
    assert_eq!(ledger.usage_for_month(now)?.tokens_used, 40);
    Ok(())
}

#[tokio::test]
async fn sc02_extractor_pipeline_redaction_350kib_provenance_and_staging_first() -> TestResult {
    let dir = tempfile::tempdir()?;
    let cas = Arc::new(LocalCasAdapter::new(dir.path().join("cas"), 3)?);
    let store = CuratedMemoryStore::new(
        MemoryBranchLayout::from_root(dir.path().join("repo")),
        RedactionGate::new(),
    )?;
    let ledger = ExtractionBudgetLedger::open_in_memory()?;
    let now = fixed_ts(2026, 12, 22, 12)?;
    let enabled_cfg = MemoryExtractionConfig {
        enabled: true,
        ..MemoryExtractionConfig::default()
    };

    let (id, sha) = seed_p0_segment(
        cas.as_ref(),
        "claude-code",
        "scope-sc02",
        "conv-sc02",
        b"{\"role\":\"user\",\"text\":\"safe content\"}\n",
        now,
    )
    .await?;
    let clean_delta = make_delta(
        id.clone(),
        sha.clone(),
        now,
        "{\"role\":\"user\",\"text\":\"safe content\"}\n",
    );

    let gh_pat = ["ghp", "_SyntheticTestToken00000000000000"].concat();

    // 1. Unredacted secret in input delta fails closed with 0 extractor calls.
    let dirty_delta = make_delta(
        id.clone(),
        sha.clone(),
        now,
        &format!("{{\"role\":\"user\",\"text\":\"token {gh_pat}\"}}\n"),
    );
    let never_called = Arc::new(MockExtractor::new(
        ExtractionUsage::default(),
        ExtractionUsage::default(),
        Vec::new(),
    ));
    let coord = ExtractionCoordinator::new(
        enabled_cfg.clone(),
        RedactionGate::new(),
        never_called.clone(),
        cas.clone(),
    )?;
    match coord
        .run_cycle(
            &store,
            &ledger,
            ExtractionCycleRequest {
                trigger: ExtractionTrigger::PostSession,
                now,
                last_run_at: None,
                deltas: vec![dirty_delta],
            },
        )
        .await
    {
        Err(MemoryError::RedactionBlocked { reason }) => {
            assert!(!reason.contains(&gh_pat), "error must never leak secret");
        }
        other => return Err(format!("expected RedactionBlocked on delta, got {other:?}").into()),
    }
    assert_eq!(never_called.call_count(), 0);

    // 2. Unredacted secret in emitted candidate fails closed with zero writes.
    let dirty_candidate = make_candidate(
        "dirty-cand",
        "claim.dirty",
        "nession",
        vec![make_provenance(id.clone(), sha.clone(), 0.95, now)],
        &format!("leaked {gh_pat}"),
        now,
    );
    let dirty_mock = Arc::new(MockExtractor::new(
        ExtractionUsage::default(),
        ExtractionUsage {
            tokens: 10,
            cost_micros: 10,
        },
        vec![dirty_candidate],
    ));
    let dirty_coord = ExtractionCoordinator::new(
        enabled_cfg.clone(),
        RedactionGate::new(),
        dirty_mock,
        cas.clone(),
    )?;
    match dirty_coord
        .run_cycle(
            &store,
            &ledger,
            ExtractionCycleRequest {
                trigger: ExtractionTrigger::PostSession,
                now,
                last_run_at: None,
                deltas: vec![clean_delta.clone()],
            },
        )
        .await
    {
        Err(MemoryError::RedactionBlocked { reason }) => {
            assert!(!reason.contains(&gh_pat), "error must never leak secret");
        }
        other => {
            return Err(format!("expected RedactionBlocked on candidate, got {other:?}").into())
        }
    }
    assert!(store.load_branch_records(MemoryBranch::Staging)?.is_empty());
    assert!(store.load_branch_records(MemoryBranch::Main)?.is_empty());

    // 3. Simulated redactor internal failure fails closed.
    let faulty_coord = ExtractionCoordinator::new(
        enabled_cfg.clone(),
        RedactionGate::with_fault_mode(RedactorFaultMode::SimulateRedactorError),
        Arc::new(MockExtractor::new(
            ExtractionUsage::default(),
            ExtractionUsage::default(),
            Vec::new(),
        )),
        cas.clone(),
    )?;
    assert!(matches!(
        faulty_coord
            .run_cycle(
                &store,
                &ledger,
                ExtractionCycleRequest {
                    trigger: ExtractionTrigger::PostSession,
                    now,
                    last_run_at: None,
                    deltas: vec![clean_delta.clone()],
                },
            )
            .await,
        Err(MemoryError::FailClosedRedactorError { .. })
    ));

    // 4. Empty provenance[] fails closed with zero staging/main writes.
    let ungrounded = make_candidate(
        "ungrounded-cand",
        "claim.none",
        "nession",
        Vec::new(),
        "body",
        now,
    );
    let ungrounded_coord = ExtractionCoordinator::new(
        enabled_cfg.clone(),
        RedactionGate::new(),
        Arc::new(MockExtractor::new(
            ExtractionUsage::default(),
            ExtractionUsage {
                tokens: 5,
                cost_micros: 5,
            },
            vec![ungrounded],
        )),
        cas.clone(),
    )?;
    assert!(matches!(
        ungrounded_coord
            .run_cycle(
                &store,
                &ledger,
                ExtractionCycleRequest {
                    trigger: ExtractionTrigger::PostSession,
                    now,
                    last_run_at: None,
                    deltas: vec![clean_delta.clone()],
                },
            )
            .await,
        Err(MemoryError::Validation(_))
    ));
    assert!(store.load_branch_records(MemoryBranch::Staging)?.is_empty());
    assert!(store.load_branch_records(MemoryBranch::Main)?.is_empty());

    // 5. Strict <350 KiB cap: 358_400 rejected, 358_399 accepted & staged first.
    let mut sized = make_candidate(
        "size-limit-cand",
        "claim.size.exact",
        "nession",
        vec![make_provenance(id, sha, 0.90, now)],
        "x",
        now,
    );
    let overhead = sized.to_markdown_frontmatter()?.len() - 1;
    sized.body_md = "a".repeat(CURATED_FILE_MAX_BYTES - overhead);
    let too_large_coord = ExtractionCoordinator::new(
        enabled_cfg.clone(),
        RedactionGate::new(),
        Arc::new(MockExtractor::new(
            ExtractionUsage::default(),
            ExtractionUsage {
                tokens: 5,
                cost_micros: 5,
            },
            vec![sized.clone()],
        )),
        cas.clone(),
    )?;
    assert!(matches!(
        too_large_coord
            .run_cycle(
                &store,
                &ledger,
                ExtractionCycleRequest {
                    trigger: ExtractionTrigger::PostSession,
                    now,
                    last_run_at: None,
                    deltas: vec![clean_delta.clone()],
                },
            )
            .await,
        Err(MemoryError::CuratedFileTooLarge { .. })
    ));
    assert!(store.load_branch_records(MemoryBranch::Staging)?.is_empty());
    assert!(store.load_branch_records(MemoryBranch::Main)?.is_empty());

    sized.body_md = "a".repeat(CURATED_FILE_MAX_BYTES - 1 - overhead);
    let ok_coord = ExtractionCoordinator::new(
        enabled_cfg,
        RedactionGate::new(),
        Arc::new(MockExtractor::new(
            ExtractionUsage::default(),
            ExtractionUsage {
                tokens: 15,
                cost_micros: 30,
            },
            vec![sized],
        )),
        cas,
    )?;
    let report = ok_coord
        .run_cycle(
            &store,
            &ledger,
            ExtractionCycleRequest {
                trigger: ExtractionTrigger::PostSession,
                now,
                last_run_at: None,
                deltas: vec![clean_delta],
            },
        )
        .await?;
    assert_eq!(report.status, ExtractionCycleStatus::Completed);
    assert_eq!(report.staged_paths.len(), 1);
    assert!(report.staged_paths.first().is_some_and(|p| p.is_file()));
    assert!(matches!(
        report.decisions.first(),
        Some(PromotionDecision::AutoPromoted { memory_id, .. }) if memory_id == "size-limit-cand"
    ));
    Ok(())
}

#[tokio::test]
async fn sc03_promotion_policy_confidence_threshold_and_provenance_anchor_gate() -> TestResult {
    let dir = tempfile::tempdir()?;
    let cas = Arc::new(LocalCasAdapter::new(dir.path().join("cas"), 3)?);
    let store = CuratedMemoryStore::new(
        MemoryBranchLayout::from_root(dir.path().join("repo")),
        RedactionGate::new(),
    )?;
    let ledger = ExtractionBudgetLedger::open_in_memory()?;
    let now = fixed_ts(2026, 12, 23, 12)?;

    let (id, sha) = seed_p0_segment(
        cas.as_ref(),
        "codex",
        "scope-sc03",
        "conv-sc03",
        b"{\"role\":\"assistant\",\"text\":\"verified decision\"}\n",
        now,
    )
    .await?;
    let delta = make_delta(
        id.clone(),
        sha.clone(),
        now,
        "{\"role\":\"assistant\",\"text\":\"verified decision\"}\n",
    );

    // Exact boundary 0.85 -> AutoPromoted.
    let exact = make_candidate(
        "conf-exact-085",
        "claim.boundary",
        "nession",
        vec![make_provenance(id.clone(), sha.clone(), 0.85, now)],
        "exact boundary decision",
        now,
    );
    // Multi-provenance min(0.95, 0.84) = 0.84 < 0.85 -> stays in staging/.
    let multi_low = make_candidate(
        "conf-multi-084",
        "claim.multi",
        "nession",
        vec![
            make_provenance(id.clone(), sha.clone(), 0.95, now),
            make_provenance(id.clone(), sha.clone(), 0.84, now),
        ],
        "mixed confidence decision",
        now,
    );
    // Single provenance 0.80 < 0.85 -> stays in staging/.
    let single_low = make_candidate(
        "conf-low-080",
        "claim.low",
        "nession",
        vec![make_provenance(id.clone(), sha.clone(), 0.80, now)],
        "low confidence decision",
        now,
    );
    // High confidence 0.95 but wrong SHA-256 -> stays in staging/.
    let bad_anchor = make_candidate(
        "anchor-bad-sha",
        "claim.bad_sha",
        "nession",
        vec![make_provenance(
            id.clone(),
            sha256_hex(b"different segment"),
            0.95,
            now,
        )],
        "mismatched provenance hash",
        now,
    );
    // High confidence 0.95 but missing P0 segment -> stays in staging/.
    let missing_id = CanonicalConversationIdentity::new("codex", "scope-sc03", "conv-missing")?;
    let missing_anchor = make_candidate(
        "anchor-missing",
        "claim.missing",
        "nession",
        vec![make_provenance(missing_id, sha.clone(), 0.95, now)],
        "missing P0 anchor",
        now,
    );
    // Same claim_key under a DIFFERENT project_id -> non-competing -> AutoPromoted.
    let other_project = make_candidate(
        "conf-other-proj",
        "claim.boundary",
        "other-project",
        vec![make_provenance(id, sha, 0.92, now)],
        "same claim key in different project",
        now,
    );

    let cfg = MemoryExtractionConfig {
        enabled: true,
        ..MemoryExtractionConfig::default()
    };
    let coord = ExtractionCoordinator::new(
        cfg,
        RedactionGate::new(),
        Arc::new(MockExtractor::new(
            ExtractionUsage::default(),
            ExtractionUsage {
                tokens: 100,
                cost_micros: 150,
            },
            vec![
                exact,
                multi_low,
                single_low,
                bad_anchor,
                missing_anchor,
                other_project,
            ],
        )),
        cas,
    )?;

    let report = coord
        .run_cycle(
            &store,
            &ledger,
            ExtractionCycleRequest {
                trigger: ExtractionTrigger::PostSession,
                now,
                last_run_at: None,
                deltas: vec![delta],
            },
        )
        .await?;

    assert_eq!(report.status, ExtractionCycleStatus::Completed);
    assert_eq!(report.staged_paths.len(), 6);
    assert_eq!(report.decisions.len(), 6);

    assert!(matches!(
        report.decisions.first(),
        Some(PromotionDecision::AutoPromoted { memory_id, min_confidence, .. })
            if memory_id == "conf-exact-085" && (*min_confidence - 0.85).abs() < f64::EPSILON
    ));
    assert!(matches!(
        report.decisions.get(1),
        Some(PromotionDecision::StagedLowConfidence { memory_id, min_confidence, threshold, .. })
            if memory_id == "conf-multi-084"
                && (*min_confidence - 0.84).abs() < f64::EPSILON
                && (*threshold - 0.85).abs() < f64::EPSILON
    ));
    assert!(matches!(
        report.decisions.get(2),
        Some(PromotionDecision::StagedLowConfidence { memory_id, .. })
            if memory_id == "conf-low-080"
    ));
    assert!(matches!(
        report.decisions.get(3),
        Some(PromotionDecision::StagedUnverifiedProvenance { memory_id, .. })
            if memory_id == "anchor-bad-sha"
    ));
    assert!(matches!(
        report.decisions.get(4),
        Some(PromotionDecision::StagedUnverifiedProvenance { memory_id, .. })
            if memory_id == "anchor-missing"
    ));
    assert!(matches!(
        report.decisions.get(5),
        Some(PromotionDecision::AutoPromoted { memory_id, .. })
            if memory_id == "conf-other-proj"
    ));

    // Only the two non-competing >=0.85 verified records reached main/.
    let active_ids: Vec<String> = store
        .list_active_records()?
        .into_iter()
        .map(|r| r.memory_id)
        .collect();
    assert_eq!(
        active_ids,
        vec!["conf-exact-085".to_string(), "conf-other-proj".to_string()]
    );
    // All 6 remain staged in staging/.
    assert_eq!(store.load_branch_records(MemoryBranch::Staging)?.len(), 6);
    Ok(())
}

#[tokio::test]
async fn sc04_competing_claim_becomes_contested_and_resolves_only_via_resolve_conflict(
) -> TestResult {
    let dir = tempfile::tempdir()?;
    let cas = Arc::new(LocalCasAdapter::new(dir.path().join("cas"), 3)?);
    let store = CuratedMemoryStore::new(
        MemoryBranchLayout::from_root(dir.path().join("repo")),
        RedactionGate::new(),
    )?;
    let ledger = ExtractionBudgetLedger::open_in_memory()?;
    let t1 = fixed_ts(2026, 12, 24, 10)?;
    let t2 = fixed_ts(2026, 12, 24, 11)?;
    let t3 = fixed_ts(2026, 12, 24, 12)?;

    let (id, sha) = seed_p0_segment(
        cas.as_ref(),
        "codex",
        "scope-sc04",
        "conv-sc04",
        b"{\"role\":\"assistant\",\"text\":\"shard limit discussion\"}\n",
        t1,
    )
    .await?;
    let delta = make_delta(
        id.clone(),
        sha.clone(),
        t1,
        "{\"role\":\"assistant\",\"text\":\"shard limit discussion\"}\n",
    );

    let cfg = MemoryExtractionConfig {
        enabled: true,
        ..MemoryExtractionConfig::default()
    };

    // Cycle 1: claim-v1 auto-promotes cleanly.
    let c1 = make_candidate(
        "claim-v1",
        "memory.shard.hard_limit",
        "nession",
        vec![make_provenance(id.clone(), sha.clone(), 0.93, t1)],
        "Hard limit is 4.0 GiB",
        t1,
    );
    let coord1 = ExtractionCoordinator::new(
        cfg.clone(),
        RedactionGate::new(),
        Arc::new(MockExtractor::new(
            ExtractionUsage::default(),
            ExtractionUsage {
                tokens: 20,
                cost_micros: 40,
            },
            vec![c1],
        )),
        cas.clone(),
    )?;
    let rep1 = coord1
        .run_cycle(
            &store,
            &ledger,
            ExtractionCycleRequest {
                trigger: ExtractionTrigger::PostSession,
                now: t1,
                last_run_at: None,
                deltas: vec![delta.clone()],
            },
        )
        .await?;
    assert!(matches!(
        rep1.decisions.first(),
        Some(PromotionDecision::AutoPromoted { memory_id, .. }) if memory_id == "claim-v1"
    ));

    // Cycle 2: competing claim-v2 (even with high confidence 0.94 & valid anchor)
    // NEVER auto-promotes; both transition to contested + staging/conflicts proposal.
    let c2 = make_candidate(
        "claim-v2",
        "memory.shard.hard_limit",
        "nession",
        vec![make_provenance(id.clone(), sha.clone(), 0.94, t2)],
        "Hard limit is 3.5 GiB",
        t2,
    );
    let coord2 = ExtractionCoordinator::new(
        cfg,
        RedactionGate::new(),
        Arc::new(MockExtractor::new(
            ExtractionUsage::default(),
            ExtractionUsage {
                tokens: 20,
                cost_micros: 40,
            },
            vec![c2],
        )),
        cas,
    )?;
    let rep2 = coord2
        .run_cycle(
            &store,
            &ledger,
            ExtractionCycleRequest {
                trigger: ExtractionTrigger::PostSession,
                now: t2,
                last_run_at: Some(t1),
                deltas: vec![delta],
            },
        )
        .await?;

    match rep2.decisions.first() {
        Some(PromotionDecision::ContestedAwaitingHumanReview {
            memory_id,
            conflicted_ids,
            conflict_proposal_path,
            ..
        }) => {
            assert_eq!(memory_id, "claim-v2");
            assert_eq!(conflicted_ids, &vec!["claim-v1".to_string()]);
            assert!(conflict_proposal_path.is_file());
            assert!(conflict_proposal_path
                .to_string_lossy()
                .contains("staging/conflicts/"));
        }
        other => {
            return Err(format!("expected ContestedAwaitingHumanReview, got {other:?}").into());
        }
    }

    let v1_after = store.get_record("claim-v1")?.ok_or("claim-v1 missing")?;
    let v2_after = store.get_record("claim-v2")?.ok_or("claim-v2 missing")?;
    assert_eq!(v1_after.status, MemoryStatus::Contested);
    assert_eq!(v2_after.status, MemoryStatus::Contested);
    assert_eq!(v1_after.conflicts_with, vec!["claim-v2".to_string()]);
    assert_eq!(v2_after.conflicts_with, vec!["claim-v1".to_string()]);
    assert_eq!(v1_after.body_md, "Hard limit is 4.0 GiB");
    assert_eq!(v2_after.body_md, "Hard limit is 3.5 GiB");
    assert!(store.list_active_records()?.is_empty());

    // Explicit human/owner resolution creates version + 1 and archives priors.
    let resolution = coord2.resolve_conflict(
        &store,
        ResolveConflictRequest {
            claim_key: "memory.shard.hard_limit".into(),
            scope: MemoryScope::Project,
            project_id: Some("nession".into()),
            new_memory_id: "claim-v3-resolved".into(),
            kind: MemoryKind::TechnicalDecision,
            provenance: vec![make_provenance(id, sha, 0.99, t3)],
            tags: vec!["resolved".into()],
            title: Some("Resolved shard limit".into()),
            body_md: "Converged policy: soft warn 3.0 GiB, hard rollover 3.5 GiB.".into(),
            resolved_at: t3,
        },
    )?;

    assert_eq!(resolution.resolved_record.version, 2);
    assert_eq!(resolution.resolved_record.status, MemoryStatus::Active);
    assert!(resolution.resolved_record.conflicts_with.is_empty());
    assert_eq!(
        resolution.resolved_record.superseded_ids,
        vec!["claim-v1".to_string(), "claim-v2".to_string()]
    );
    assert!(resolution.resolved_record.supersedes.is_some());

    for prior_id in ["claim-v1", "claim-v2"] {
        let prior = store.get_record(prior_id)?.ok_or("prior missing")?;
        assert_eq!(prior.status, MemoryStatus::Superseded);
    }

    let archived = store.load_branch_records(MemoryBranch::Archive)?;
    assert_eq!(archived.len(), 2);
    assert!(archived
        .iter()
        .all(|r| r.status == MemoryStatus::Superseded));

    let active_after: Vec<String> = store
        .list_active_records()?
        .into_iter()
        .map(|r| r.memory_id)
        .collect();
    assert_eq!(active_after, vec!["claim-v3-resolved".to_string()]);
    Ok(())
}
