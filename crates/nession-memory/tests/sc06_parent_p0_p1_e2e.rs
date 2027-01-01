use std::error::Error;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, TimeZone, Utc};
use nession_memory::adapter::{promote_node_refs, GitHubRepoAdapter, GitHubRepoAdapterConfig};
use nession_memory::identity::sha256_hex;
use nession_memory::redaction::RedactorFaultMode;
use nession_memory::{
    discover_agy, discover_claude, discover_codex, is_denied_credential_path, seal_delta_segments,
    verify_provenance_anchors, AdapterCapabilities, AttributionDecision, AttributionPolicy,
    BatchFlushReceipt, BatchOutcome, CanonicalConversationIdentity, CheckpointStore,
    ColdFetchRequest, ColdFetchTrigger, ConversationCoverageState, ConversationManifest,
    CuratedMemoryStore, DefaultRetrievalRequest, DiscoveredSource, DiscoveryOptions,
    DiscoveryStatus, LineageMetadata, LocalCasAdapter, LocalMemoryFtsIndex, ManifestFilter,
    MemoryBranch, MemoryBranchLayout, MemoryError, MemoryKind, MemoryProvenance, MemoryRecord,
    MemoryScope, MemoryStatus, MemoryStorageAdapter, MemorySyncConfig, MemorySyncCoordinator,
    NoopLocalCredentialProvider, PromoteOutcome, PutManifestReceipt, PutManifestRequest,
    PutOutcome, PutSegmentReceipt, PutSegmentRequest, PutTombstoneReceipt, PutTombstoneRequest,
    RecordRange, RedactionGate, ResolveConflictRequest, RetrievedSegment, SealOptions, SegmentHead,
    SegmentIdempotencyKey, SegmentLocator, ShardAdapterRegistry, ShardCatalog, ShardRolloverPolicy,
    SyncCycleRequest, TieredRetrievalPolicy, TieredRetriever, MEMORY_RECORD_SCHEMA_VERSION,
};
use serde_json::json;

type TestResult = Result<(), Box<dyn Error>>;

const CLAUDE_HOT_ID: &str = "conv-hot-claude";
const CODEX_HOT_ID: &str = "019b0d18-83a1-7000-8000-000000005859";
const AGY_HOT_ID: &str = "58595859-3333-4444-5555-666666666601";
const COLD_CONV_ID: &str = "conv-cold-2026h1";
const COLD_SHARD_NAME: &str = "nession-memory-raw-2026H1";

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
        .ok_or_else(|| "invalid fixed timestamp".into())
}

fn git_cmd_clean(repo_dir: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.current_dir(repo_dir)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0");
    cmd
}

fn synthetic_secrets() -> Vec<String> {
    let gh_pat = ["ghp", "_SyntheticSc06Token00000000000000"].concat();
    let aws_ak = ["AKIA", "0123456789ABCDEF"].concat();
    let sk_key = ["sk-ant-", "syntheticSc06SecretValue123456"].concat();
    let bearer_tok = ["synSc06Bearer", "TokenValue1234567890"].concat();
    let jwt = [
        "eyJhbGciOiJIUzI1NiJ9",
        ".",
        "eyJzdWIiOiJzYzA2LXN5bnRoZXRpYyJ9",
        ".",
        "c3ludGhldGljU2MwNlNpZ25hdHVyZQ",
    ]
    .concat();
    let pem = [
        "-----BEGIN ",
        "RSA PRIVATE KEY-----",
        "\nSYNTHETICSC06KEYMATERIAL000\n",
        "-----END ",
        "RSA PRIVATE KEY-----",
    ]
    .concat();
    vec![gh_pat, aws_ak, sk_key, bearer_tok, jwt, pem]
}

fn make_put_request(
    provider: &str,
    scope: &str,
    conv_id: &str,
    tag: &str,
    year: i32,
    month: u32,
    created_at: DateTime<Utc>,
) -> Result<PutSegmentRequest, Box<dyn Error>> {
    let bytes = format!("{{\"node\":\"{tag}\",\"conv\":\"{conv_id}\"}}\n").into_bytes();
    let sha = sha256_hex(&bytes);
    let identity = CanonicalConversationIdentity::new(provider, scope, conv_id)?;
    Ok(PutSegmentRequest {
        key: SegmentIdempotencyKey {
            identity,
            source_generation: 1,
            segment_seq: 1,
            segment_sha256: sha,
        },
        year,
        month,
        logical_bytes: bytes,
        line_count: 1,
        created_at,
    })
}

fn discover_all_with_ts(
    claude_root: &Path,
    codex_root: &Path,
    agy_root: &Path,
    opts: &DiscoveryOptions,
    activity_ts: DateTime<Utc>,
) -> Result<Vec<DiscoveredSource>, Box<dyn Error>> {
    let mut sources = discover_claude(claude_root, opts)?.sources;
    sources.extend(discover_codex(codex_root, opts)?.sources);
    sources.extend(discover_agy(agy_root, opts)?.sources);
    for src in &mut sources {
        src.last_activity_at = activity_ts;
    }
    Ok(sources)
}

#[tokio::test]
async fn parent_p0_to_p1_end_to_end_local_bare_git_and_cas_proves_all_sc06_invariants() -> TestResult
{
    let dir = tempfile::tempdir()?;
    let now = fixed_dt(2026, 12, 31)?;
    let hot_ts = fixed_dt(2026, 12, 29)?;
    let cold_ts = fixed_dt(2026, 4, 15)?;
    let t_resolve = fixed_dt(2026, 12, 30)?;

    // Build synthetic multi-provider transcripts (Claude, Codex .jsonl.zst, AGY).
    let claude_root = dir.path().join("claude");
    let claude_proj = claude_root.join("projects/-workspace-nession");
    fs::create_dir_all(&claude_proj)?;
    let claude_path = claude_proj.join(format!("{CLAUDE_HOT_ID}.jsonl"));
    let claude_line_1 = format!(
        "{}\n",
        json!({
            "type": "user",
            "sessionId": CLAUDE_HOT_ID,
            "cwd": "/workspace/nession",
            "text": "initial synthetic claude hot line"
        })
    );
    fs::write(&claude_path, &claude_line_1)?;

    let codex_root = dir.path().join("codex");
    let codex_dir = codex_root.join("sessions/2026/12/29");
    fs::create_dir_all(&codex_dir)?;
    let codex_jsonl = format!(
        "{}\n{}\n",
        json!({
            "type": "session_meta",
            "payload": {
                "id": CODEX_HOT_ID,
                "cwd": "/workspace/nession",
                "git_origin_url": "https://github.com/BestNathan/nession.git",
                "timestamp": "2026-12-29T12:00:00Z"
            }
        }),
        json!({
            "type": "response_item",
            "payload": {
                "type": "message",
                "role": "user",
                "content": [{"type": "input_text", "text": "synthetic codex zst message"}]
            }
        })
    );
    let codex_zst = zstd::stream::encode_all(codex_jsonl.as_bytes(), 3)?;
    fs::write(
        codex_dir.join(format!(
            "rollout-2026-12-29T12-00-00-{CODEX_HOT_ID}.jsonl.zst"
        )),
        codex_zst,
    )?;

    let agy_root = dir.path().join("agy");
    let agy_logs = agy_root
        .join("brain")
        .join(AGY_HOT_ID)
        .join(".system_generated/logs");
    fs::create_dir_all(&agy_logs)?;
    fs::write(
        agy_logs.join("transcript_full.jsonl"),
        format!(
            "{}\n",
            json!({"step": 1, "cwd": "/workspace/nession", "text": "synthetic agy hot line"})
        ),
    )?;

    let policy = AttributionPolicy {
        home_dir: Some(dir.path().join("fake-home")),
        allowlisted_repos: vec!["/workspace/nession".into()],
        allowlisted_scopes: Vec::new(),
        include_unattributed_home: false,
        include_ephemeral_tmp: false,
    };
    let opts = DiscoveryOptions {
        storage_scope_id: "sc06-local".into(),
        policy,
        ..DiscoveryOptions::default()
    };

    // -----------------------------------------------------------------------
    // Invariant 1: No duplicate full-session uploads (incremental + no-op)
    // -----------------------------------------------------------------------
    let remote_bare = dir.path().join("remote.git");
    fs::create_dir_all(&remote_bare)?;
    let init_status = git_cmd_clean(&remote_bare)
        .args(["init", "--bare", "--quiet"])
        .status()?;
    assert!(init_status.success());

    let git_adapter_alpha = Arc::new(GitHubRepoAdapter::new(
        GitHubRepoAdapterConfig {
            staging_bare_dir: dir.path().join("staging-alpha.git"),
            remote_url: remote_bare.display().to_string(),
            agent_id: "node-alpha".into(),
            max_push_retries: 4,
        },
        Arc::new(NoopLocalCredentialProvider),
    )?);

    let cfg_alpha = MemorySyncConfig {
        enabled: true,
        agent_id: "node-alpha".into(),
        ..MemorySyncConfig::default()
    };
    let checkpoints_git = CheckpointStore::open(&dir.path().join("checkpoints-git.sqlite"))?;
    assert_eq!(checkpoints_git.journal_mode()?.to_ascii_lowercase(), "wal");
    let coord_git = MemorySyncCoordinator::new(
        cfg_alpha.clone(),
        RedactionGate::new(),
        git_adapter_alpha.clone(),
    );

    let initial_sources =
        discover_all_with_ts(&claude_root, &codex_root, &agy_root, &opts, hot_ts)?;
    assert_eq!(initial_sources.len(), 3);

    // Cycle 1: initial sync creates 3 segments (1 per provider) and 1 commit.
    let r1 = coord_git
        .run_cycle(
            &checkpoints_git,
            None,
            SyncCycleRequest {
                sources: initial_sources.clone(),
                now: hot_ts,
                force_immediate: true,
                last_batch_at: None,
                commit_message: "sc06 cycle 1 initial".into(),
            },
        )
        .await?;
    assert!(matches!(r1.batch_outcome, BatchOutcome::Flushed(_)));
    assert_eq!(r1.stats.segments_created, 3);
    assert!(r1.stats.errors.is_empty());
    assert_eq!(
        GitHubRepoAdapter::count_commits_on_ref(&remote_bare, "refs/memory/nodes/node-alpha")?,
        1
    );

    let hot_claude_id =
        CanonicalConversationIdentity::new("claude-code", "sc06-local", CLAUDE_HOT_ID)?;
    let segs_c1 = checkpoints_git.list_segments(&hot_claude_id, 1)?;
    assert_eq!(segs_c1.len(), 1);
    let claude_seg1_initial = segs_c1
        .first()
        .ok_or("missing initial claude seg-1")?
        .clone();
    assert_eq!(claude_seg1_initial.segment_seq, 1);
    assert!(claude_seg1_initial.confirmed_remote);

    // Cycle 2: unchanged resume cycle is a strict no-op.
    let r2 = coord_git
        .run_cycle(
            &checkpoints_git,
            None,
            SyncCycleRequest {
                sources: initial_sources,
                now: hot_ts,
                force_immediate: true,
                last_batch_at: None,
                commit_message: "sc06 cycle 2 noop".into(),
            },
        )
        .await?;
    assert_eq!(r2.batch_outcome, BatchOutcome::SkippedNoOp);
    assert_eq!(r2.stats.segments_created, 0);
    assert_eq!(r2.stats.unchanged, 3);
    assert_eq!(
        GitHubRepoAdapter::count_commits_on_ref(&remote_bare, "refs/memory/nodes/node-alpha")?,
        1
    );

    // Append one line to Claude transcript -> Cycle 3 uploads incremental delta only.
    let claude_line_2 = format!(
        "{}\n",
        json!({
            "type": "assistant",
            "sessionId": CLAUDE_HOT_ID,
            "cwd": "/workspace/nession",
            "text": "appended incremental delta line"
        })
    );
    fs::write(&claude_path, format!("{claude_line_1}{claude_line_2}"))?;
    let appended_sources =
        discover_all_with_ts(&claude_root, &codex_root, &agy_root, &opts, hot_ts)?;
    let r3 = coord_git
        .run_cycle(
            &checkpoints_git,
            None,
            SyncCycleRequest {
                sources: appended_sources.clone(),
                now: hot_ts,
                force_immediate: true,
                last_batch_at: None,
                commit_message: "sc06 cycle 3 incremental append".into(),
            },
        )
        .await?;
    assert!(matches!(r3.batch_outcome, BatchOutcome::Flushed(_)));
    assert_eq!(r3.stats.segments_created, 1);
    assert_eq!(r3.stats.unchanged, 2);
    assert!(r3.stats.errors.is_empty());

    let segs_c3 = checkpoints_git.list_segments(&hot_claude_id, 1)?;
    assert_eq!(segs_c3.len(), 2);
    let seg1_after = segs_c3.first().ok_or("missing seg-1 after append")?;
    let seg2_after = segs_c3.get(1).ok_or("missing seg-2 after append")?;
    assert_eq!(
        seg1_after.segment_sha256,
        claude_seg1_initial.segment_sha256
    );
    assert!(seg1_after.confirmed_remote);
    assert_eq!(seg2_after.segment_seq, 2);
    assert!(seg2_after.confirmed_remote);
    assert_eq!(
        GitHubRepoAdapter::count_commits_on_ref(&remote_bare, "refs/memory/nodes/node-alpha")?,
        2
    );

    // Cycle 4: post-append unchanged cycle is a strict no-op.
    let r4 = coord_git
        .run_cycle(
            &checkpoints_git,
            None,
            SyncCycleRequest {
                sources: appended_sources,
                now: hot_ts,
                force_immediate: true,
                last_batch_at: None,
                commit_message: "sc06 cycle 4 noop".into(),
            },
        )
        .await?;
    assert_eq!(r4.batch_outcome, BatchOutcome::SkippedNoOp);
    assert_eq!(r4.stats.segments_created, 0);
    assert_eq!(
        GitHubRepoAdapter::count_commits_on_ref(&remote_bare, "refs/memory/nodes/node-alpha")?,
        2
    );

    // Verify LocalCasAdapter idempotency & immutable conflict protection.
    let cas_idem = LocalCasAdapter::new(dir.path().join("cas-idem"), 3)?;
    let idem_req = make_put_request(
        "claude-code",
        "sc06-local",
        "conv-idem",
        "alpha",
        2026,
        12,
        hot_ts,
    )?;
    assert_eq!(
        cas_idem.put_segment(idem_req.clone()).await?.outcome,
        PutOutcome::Created
    );
    assert_eq!(
        cas_idem.put_segment(idem_req.clone()).await?.outcome,
        PutOutcome::AlreadyExists
    );
    let mut tampered = idem_req;
    tampered.logical_bytes = b"{\"tampered\":true}\n".to_vec();
    tampered.key.segment_sha256 = sha256_hex(&tampered.logical_bytes);
    assert!(matches!(
        cas_idem.put_segment(tampered).await,
        Err(MemoryError::ImmutableSegmentConflict { .. })
    ));

    // -----------------------------------------------------------------------
    // Invariant 2: Conflict-free multi-node refs/memory/nodes/* + promote
    // -----------------------------------------------------------------------
    let git_adapter_beta = Arc::new(GitHubRepoAdapter::new(
        GitHubRepoAdapterConfig {
            staging_bare_dir: dir.path().join("staging-beta.git"),
            remote_url: remote_bare.display().to_string(),
            agent_id: "node-beta".into(),
            max_push_retries: 4,
        },
        Arc::new(NoopLocalCredentialProvider),
    )?);

    let req_alpha = make_put_request(
        "claude-code",
        "sc06-local",
        "conv-concurrent-alpha",
        "node-alpha",
        2026,
        12,
        hot_ts,
    )?;
    let req_beta = make_put_request(
        "codex",
        "sc06-local",
        "conv-concurrent-beta",
        "node-beta",
        2026,
        12,
        hot_ts,
    )?;

    let wa = git_adapter_alpha.clone();
    let wb = git_adapter_beta.clone();
    let (flush_a, flush_b) = tokio::join!(
        async move {
            let _ = wa.put_segment(req_alpha).await?;
            wa.flush_batch("sc06 concurrent node-alpha").await
        },
        async move {
            let _ = wb.put_segment(req_beta).await?;
            wb.flush_batch("sc06 concurrent node-beta").await
        }
    );
    assert!(flush_a?.committed);
    assert!(flush_b?.committed);
    assert_eq!(
        GitHubRepoAdapter::count_commits_on_ref(&remote_bare, "refs/memory/nodes/node-alpha")?,
        3
    );
    assert_eq!(
        GitHubRepoAdapter::count_commits_on_ref(&remote_bare, "refs/memory/nodes/node-beta")?,
        1
    );

    let promoted_oid =
        promote_node_refs(&remote_bare, "refs/heads/main")?.ok_or("expected promoted commit")?;
    let tree_out = git_cmd_clean(&remote_bare)
        .args(["ls-tree", "-r", "--name-only", &promoted_oid])
        .output()?;
    assert!(tree_out.status.success());
    let tree = String::from_utf8(tree_out.stdout)?;
    assert!(tree.contains(CLAUDE_HOT_ID));
    assert!(tree.contains("conv-concurrent-alpha"));
    assert!(tree.contains("conv-concurrent-beta"));

    // -----------------------------------------------------------------------
    // Invariant 3: Fail-closed secret rejection via RedactionGate
    // -----------------------------------------------------------------------
    for denied in [
        "/home/u/.claude/.credentials.json",
        "/home/u/.codex/auth.json",
        "/home/u/.gemini/antigravity-oauth-token-default",
        "/home/u/.nession/agent.token",
        "/home/u/.ssh/id_rsa",
        "/home/u/certs/private.pem",
    ] {
        assert!(
            is_denied_credential_path(Path::new(denied)),
            "expected credential path denied: {denied}"
        );
    }

    let secrets = synthetic_secrets();
    let password_needle = ["synSc06", "PasswordValue99"].concat();
    let secret_jsonl = format!(
        "{{\"pat\":\"{}\",\"aws\":\"{}\",\"api\":\"{}\",\"auth\":\"Bearer {}\",\"jwt\":\"{}\",\"pem\":\"{}\",\"password\":\"{}\"}}\n",
        secrets.first().ok_or("missing pat")?,
        secrets.get(1).ok_or("missing aws")?,
        secrets.get(2).ok_or("missing api")?,
        secrets.get(3).ok_or("missing bearer")?,
        secrets.get(4).ok_or("missing jwt")?,
        secrets.get(5).ok_or("missing pem")?.replace('\n', "\\n"),
        password_needle,
    );

    // Normal redaction strips all synthetic secrets before LocalCasAdapter storage.
    let gate = RedactionGate::new();
    let secret_id = CanonicalConversationIdentity::new("claude-code", "sc06-local", "conv-secret")?;
    let sealed = seal_delta_segments(
        &secret_id,
        1,
        1,
        secret_jsonl.as_bytes(),
        0,
        &SealOptions {
            config: &cfg_alpha,
            redaction_gate: &gate,
            now: hot_ts,
        },
    )?;
    let sealed_seg = sealed.first().ok_or("expected redacted sealed segment")?;
    assert!(sealed_seg.redaction_report.total_redactions >= 6);
    let redaction_cas = Arc::new(LocalCasAdapter::new(dir.path().join("cas-redaction"), 3)?);
    let put_receipt = redaction_cas
        .put_segment(PutSegmentRequest {
            key: sealed_seg.key.clone(),
            year: 2026,
            month: 12,
            logical_bytes: sealed_seg.logical_bytes.clone(),
            line_count: sealed_seg.line_count,
            created_at: sealed_seg.created_at,
        })
        .await?;
    let fetched = redaction_cas
        .get_segment(&SegmentLocator {
            identity: secret_id.clone(),
            source_generation: 1,
            segment_seq: 1,
            year: 2026,
            month: 12,
            expected_sha256: Some(put_receipt.logical_sha256),
        })
        .await?;
    let decoded = String::from_utf8(fetched.logical_bytes)?;
    for secret in &secrets {
        let needle = secret.lines().next().unwrap_or(secret);
        assert!(!decoded.contains(needle));
    }
    assert!(!decoded.contains(&password_needle));

    // Simulated redactor fault fails closed in MemorySyncCoordinator.
    let secret_file = dir.path().join("secret-fault.jsonl");
    fs::write(&secret_file, &secret_jsonl)?;
    let fault_cp = CheckpointStore::open_in_memory()?;
    let fault_coord = MemorySyncCoordinator::new(
        cfg_alpha.clone(),
        RedactionGate::with_fault_mode(RedactorFaultMode::SimulateRedactorError),
        redaction_cas.clone(),
    );
    let fault_report = fault_coord
        .run_cycle(
            &fault_cp,
            None,
            SyncCycleRequest {
                sources: vec![DiscoveredSource {
                    identity: CanonicalConversationIdentity::new(
                        "claude-code",
                        "sc06-local",
                        "conv-redactor-fault",
                    )?,
                    source_path: Some(secret_file),
                    compressed_zstd: false,
                    lineage: LineageMetadata::default(),
                    last_activity_at: hot_ts,
                    file_bytes: u64::try_from(secret_jsonl.len())?,
                    status: DiscoveryStatus::Active,
                    attribution: AttributionDecision::Allowed,
                }],
                now: hot_ts,
                force_immediate: true,
                last_batch_at: None,
                commit_message: "must not commit".into(),
            },
        )
        .await?;
    assert_eq!(fault_report.stats.blocked_redaction, 1);
    assert_eq!(fault_report.stats.segments_created, 0);
    assert_eq!(fault_report.batch_outcome, BatchOutcome::SkippedNoOp);
    for err in &fault_report.stats.errors {
        assert!(!err.reason.contains(&password_needle));
        for secret in &secrets {
            let needle = secret.lines().next().unwrap_or(secret);
            assert!(!err.reason.contains(needle));
        }
    }

    // Bypassed replacement with independent post-scanner fails closed.
    let scanner_gate =
        RedactionGate::with_fault_mode(RedactorFaultMode::BypassRedactionKeepScanner);
    let scan_err = scanner_gate
        .sanitize_segment(secret_jsonl.as_bytes())
        .err()
        .ok_or("expected post-scan redaction block")?;
    assert!(matches!(scan_err, MemoryError::RedactionBlocked { .. }));
    assert!(!scan_err.to_string().contains(&password_needle));

    // -----------------------------------------------------------------------
    // Invariant 4: P1 staging->main + contested conflict + version+1 + anchor
    // -----------------------------------------------------------------------
    let hot_cas = Arc::new(LocalCasAdapter::new(dir.path().join("hot-cas"), 3)?);
    let cold_cas_counting = Arc::new(CountingAdapter::new(Arc::new(LocalCasAdapter::new(
        dir.path().join("shard-2026h1"),
        3,
    )?)));

    let hot_cp = CheckpointStore::open_in_memory()?;
    let hot_coord = MemorySyncCoordinator::new(cfg_alpha.clone(), gate.clone(), hot_cas.clone());
    let hot_sync_res = hot_coord
        .run_cycle(
            &hot_cp,
            None,
            SyncCycleRequest {
                sources: vec![DiscoveredSource {
                    identity: hot_claude_id.clone(),
                    source_path: Some(claude_path.clone()),
                    compressed_zstd: false,
                    lineage: LineageMetadata::default(),
                    last_activity_at: hot_ts,
                    file_bytes: fs::metadata(&claude_path)?.len(),
                    status: DiscoveryStatus::Active,
                    attribution: AttributionDecision::Allowed,
                }],
                now: hot_ts,
                force_immediate: true,
                last_batch_at: None,
                commit_message: "seed hot cas".into(),
            },
        )
        .await?;
    assert!(matches!(
        hot_sync_res.batch_outcome,
        BatchOutcome::Flushed(_)
    ));
    let hot_segs = hot_cp.list_segments(&hot_claude_id, 1)?;
    let hot_seg = hot_segs.first().ok_or("missing hot cas segment")?;

    // Cold (>7d) synthetic conversation with 3 distinct lines.
    let cold_file = dir.path().join("cold-2026h1.jsonl");
    let cold_line_1 = "{\"role\":\"user\",\"text\":\"cold 2026H1 line 1\"}";
    let cold_line_2 = "{\"role\":\"assistant\",\"text\":\"cold 2026H1 line 2 provenance anchor\"}";
    let cold_line_3 = "{\"role\":\"assistant\",\"text\":\"cold 2026H1 line 3\"}";
    let cold_payload = format!("{cold_line_1}\n{cold_line_2}\n{cold_line_3}\n");
    fs::write(&cold_file, &cold_payload)?;
    let cold_id = CanonicalConversationIdentity::new("codex", "sc06-local", COLD_CONV_ID)?;
    let cold_cp = CheckpointStore::open_in_memory()?;
    let cold_coord = MemorySyncCoordinator::new(cfg_alpha, gate.clone(), cold_cas_counting.clone());
    let cold_sync_res = cold_coord
        .run_cycle(
            &cold_cp,
            None,
            SyncCycleRequest {
                sources: vec![DiscoveredSource {
                    identity: cold_id.clone(),
                    source_path: Some(cold_file),
                    compressed_zstd: false,
                    lineage: LineageMetadata::default(),
                    last_activity_at: cold_ts,
                    file_bytes: u64::try_from(cold_payload.len())?,
                    status: DiscoveryStatus::Active,
                    attribution: AttributionDecision::Allowed,
                }],
                now: cold_ts,
                force_immediate: true,
                last_batch_at: None,
                commit_message: "seed cold 2026h1".into(),
            },
        )
        .await?;
    assert!(matches!(
        cold_sync_res.batch_outcome,
        BatchOutcome::Flushed(_)
    ));
    let cold_segs = cold_cp.list_segments(&cold_id, 1)?;
    let cold_seg = cold_segs.first().ok_or("missing cold cas segment")?;

    let store = CuratedMemoryStore::new(
        MemoryBranchLayout::from_root(dir.path().join("p1-repo")),
        gate.clone(),
    )?;

    // P1 fail-closed secret rejection on both staging and main.
    let gh_pat = secrets.first().ok_or("missing pat")?;
    let dirty_record = MemoryRecord {
        schema_version: MEMORY_RECORD_SCHEMA_VERSION,
        memory_id: "mem-dirty".into(),
        kind: MemoryKind::Experience,
        scope: MemoryScope::Project,
        project_id: Some("nession".into()),
        claim_key: "memory.dirty".into(),
        version: 1,
        supersedes: None,
        superseded_ids: Vec::new(),
        status: MemoryStatus::Active,
        provenance: vec![MemoryProvenance {
            conversation_identity: hot_claude_id.clone(),
            source_generation: 1,
            segment_seq: claude_seg1_initial.segment_seq,
            record_range: RecordRange {
                start_line: 1,
                end_line: 1,
            },
            source_sha256: claude_seg1_initial.segment_sha256.clone(),
            extracted_at: hot_ts,
            extractor_version: "sc06-e2e-v1".into(),
            confidence: 0.9,
            year: Some(2026),
            month: Some(12),
            shard_name: None,
        }],
        conflicts_with: Vec::new(),
        tags: vec!["security".into()],
        title: Some("Dirty secret record".into()),
        created_at: hot_ts,
        updated_at: hot_ts,
        retraction: None,
        body_md: format!("must block {gh_pat}"),
    };
    match store.stage_candidate(&dirty_record) {
        Err(MemoryError::RedactionBlocked { reason }) => assert!(!reason.contains(gh_pat)),
        other => return Err(format!("expected RedactionBlocked on staging, got {other:?}").into()),
    }
    match store.promote_to_main(dirty_record, hot_ts) {
        Err(MemoryError::RedactionBlocked { reason }) => assert!(!reason.contains(gh_pat)),
        other => return Err(format!("expected RedactionBlocked on main, got {other:?}").into()),
    }

    // Build claim_v1 anchored to P0 git_adapter_alpha seg-1 (and also verified against hot_cas).
    let claim_v1 = MemoryRecord {
        schema_version: MEMORY_RECORD_SCHEMA_VERSION,
        memory_id: "claim-v1".into(),
        kind: MemoryKind::TechnicalDecision,
        scope: MemoryScope::Project,
        project_id: Some("nession".into()),
        claim_key: "memory.shard.rollover_limit".into(),
        version: 1,
        supersedes: None,
        superseded_ids: Vec::new(),
        status: MemoryStatus::Active,
        provenance: vec![MemoryProvenance {
            conversation_identity: hot_claude_id.clone(),
            source_generation: 1,
            segment_seq: claude_seg1_initial.segment_seq,
            record_range: RecordRange {
                start_line: 1,
                end_line: 1,
            },
            source_sha256: claude_seg1_initial.segment_sha256.clone(),
            extracted_at: hot_ts,
            extractor_version: "sc06-e2e-v1".into(),
            confidence: 0.92,
            year: Some(2026),
            month: Some(12),
            shard_name: None,
        }],
        conflicts_with: Vec::new(),
        tags: vec!["architecture".into(), "sc06".into()],
        title: Some("Initial shard limit".into()),
        created_at: hot_ts,
        updated_at: hot_ts,
        retraction: None,
        body_md: "Initial claim: hard rollover limit is 4.0 GiB.".into(),
    };
    verify_provenance_anchors(&claim_v1, git_adapter_alpha.as_ref(), 2026, 12).await?;
    let mut bad_anchor = claim_v1.clone();
    bad_anchor.provenance = vec![MemoryProvenance {
        source_sha256: sha256_hex(b"mismatched"),
        ..claim_v1
            .provenance
            .first()
            .ok_or("missing claim_v1 provenance")?
            .clone()
    }];
    assert!(matches!(
        verify_provenance_anchors(&bad_anchor, git_adapter_alpha.as_ref(), 2026, 12).await,
        Err(MemoryError::Validation(_))
    ));
    let mut ungrounded = claim_v1.clone();
    ungrounded.memory_id = "claim-ungrounded".into();
    ungrounded.provenance = Vec::new();
    assert!(matches!(
        store.promote_to_main(ungrounded, hot_ts),
        Err(MemoryError::Validation(_))
    ));

    // Also verify provenance against hot_cas.
    let hot_cas_claim = MemoryRecord {
        memory_id: "claim-v1b".into(),
        provenance: vec![MemoryProvenance {
            conversation_identity: hot_claude_id.clone(),
            source_generation: 1,
            segment_seq: hot_seg.segment_seq,
            record_range: RecordRange {
                start_line: 1,
                end_line: 2,
            },
            source_sha256: hot_seg.segment_sha256.clone(),
            extracted_at: hot_ts,
            extractor_version: "sc06-e2e-v1".into(),
            confidence: 0.91,
            year: Some(2026),
            month: Some(12),
            shard_name: None,
        }],
        body_md: "Competing claim: hard rollover limit is 3.5 GiB.".into(),
        ..claim_v1.clone()
    };
    verify_provenance_anchors(&hot_cas_claim, hot_cas.as_ref(), 2026, 12).await?;

    // Stage claim_v1 (must not appear in active list on main yet).
    let staged_v1_path = store.stage_candidate(&claim_v1)?;
    assert!(staged_v1_path.is_file());
    assert!(store.list_active_records()?.is_empty());

    // Stage an unpromoted record left strictly on staging.
    let staging_only = MemoryRecord {
        memory_id: "claim-staging-only".into(),
        claim_key: "memory.staging.only".into(),
        title: Some("Staging only candidate".into()),
        body_md: "Must never be returned by default retrieval.".into(),
        ..claim_v1.clone()
    };
    let staging_only_path = store.stage_candidate(&staging_only)?;
    assert!(staging_only_path.is_file());

    // Promote claim_v1 -> Active.
    match store.promote_to_main(claim_v1, hot_ts)? {
        PromoteOutcome::Activated { record, .. } => {
            assert_eq!(record.status, MemoryStatus::Active);
        }
        other => return Err(format!("expected Activated, got {other:?}").into()),
    }

    // Stage and promote competing claim_v1b -> BOTH Contested.
    let _ = store.stage_candidate(&hot_cas_claim)?;
    match store.promote_to_main(hot_cas_claim, hot_ts)? {
        PromoteOutcome::Contested {
            incoming,
            conflicted_ids,
            conflict_proposal_path,
            ..
        } => {
            assert_eq!(incoming.status, MemoryStatus::Contested);
            assert_eq!(conflicted_ids, vec!["claim-v1".to_string()]);
            assert!(conflict_proposal_path.is_file());
        }
        other => return Err(format!("expected Contested, got {other:?}").into()),
    }
    let v1_after = store.get_record("claim-v1")?.ok_or("claim-v1 missing")?;
    let v1b_after = store.get_record("claim-v1b")?.ok_or("claim-v1b missing")?;
    assert_eq!(v1_after.status, MemoryStatus::Contested);
    assert_eq!(v1b_after.status, MemoryStatus::Contested);
    assert_eq!(v1_after.conflicts_with, vec!["claim-v1b".to_string()]);
    assert_eq!(v1b_after.conflicts_with, vec!["claim-v1".to_string()]);
    assert!(store.list_active_records()?.is_empty());

    // Resolve conflict -> version+1 (v2) with verified cold P0 provenance anchor.
    let cold_prov = MemoryProvenance {
        conversation_identity: cold_id.clone(),
        source_generation: 1,
        segment_seq: cold_seg.segment_seq,
        record_range: RecordRange {
            start_line: 2,
            end_line: 2,
        },
        source_sha256: cold_seg.segment_sha256.clone(),
        extracted_at: cold_ts,
        extractor_version: "sc06-e2e-v1".into(),
        confidence: 0.96,
        year: Some(2026),
        month: Some(4),
        shard_name: Some(COLD_SHARD_NAME.into()),
    };
    let resolution = store.resolve_conflict(ResolveConflictRequest {
        claim_key: "memory.shard.rollover_limit".into(),
        scope: MemoryScope::Project,
        project_id: Some("nession".into()),
        new_memory_id: "claim-resolved-v2".into(),
        kind: MemoryKind::TechnicalDecision,
        provenance: vec![cold_prov],
        tags: vec!["resolved".into(), "sc06".into()],
        title: Some("Resolved shard rollover limit".into()),
        body_md: "Converged policy: soft warn 3.0 GiB, hard rollover 3.5 GiB.".into(),
        resolved_at: t_resolve,
    })?;
    verify_provenance_anchors(
        &resolution.resolved_record,
        cold_cas_counting.as_ref(),
        2026,
        4,
    )
    .await?;
    assert_eq!(resolution.resolved_record.version, 2);
    assert_eq!(resolution.resolved_record.status, MemoryStatus::Active);
    assert_eq!(
        resolution.resolved_record.superseded_ids,
        vec!["claim-v1", "claim-v1b"]
    );
    assert!(resolution.resolved_record.conflicts_with.is_empty());
    for prior_id in ["claim-v1", "claim-v1b"] {
        let prior = store.get_record(prior_id)?.ok_or("prior missing")?;
        assert_eq!(prior.status, MemoryStatus::Superseded);
    }
    let archived = store.load_branch_records(MemoryBranch::Archive)?;
    assert_eq!(archived.len(), 2);
    assert!(archived
        .iter()
        .all(|r| r.status == MemoryStatus::Superseded));

    // -----------------------------------------------------------------------
    // Invariant 5: Tiered <=7d hot default vs explicit cold drill-down recall
    // -----------------------------------------------------------------------
    let mut catalog = ShardCatalog::new(ShardRolloverPolicy::default(), 2026, 4, cold_ts)?;
    let _ = catalog.plan_write(2026, 12, 1024, hot_ts)?;
    let catalog_path = dir.path().join("catalog/shards.json");
    catalog.save_json(&catalog_path)?;
    let loaded_catalog = ShardCatalog::load_json(&catalog_path)?;

    let mut registry = ShardAdapterRegistry::new(hot_cas.clone(), loaded_catalog);
    registry.register_shard_adapter(COLD_SHARD_NAME, cold_cas_counting.clone());

    let mut fts = LocalMemoryFtsIndex::open_in_memory()?;
    let _ = fts.rebuild_from_main_dir(&store.layout().main_dir, &gate)?;

    let retriever = TieredRetriever::new(&store, Some(&fts), &registry);
    let default_resp = retriever
        .retrieve_default(&DefaultRetrievalRequest {
            agent_id: "node-alpha".into(),
            now,
            policy: TieredRetrievalPolicy {
                hot_window_days: 7,
                ..TieredRetrievalPolicy::default()
            },
            query: None,
            manifest_filter: ManifestFilter::default(),
            requested_identities: Vec::new(),
        })
        .await?;

    // Default retrieval fetches ZERO cold segments and returns only active v2.
    assert_eq!(default_resp.cold_segments_fetched, 0);
    assert_eq!(cold_cas_counting.calls(), 0);
    assert_eq!(default_resp.curated_records.len(), 1);
    let active = default_resp
        .curated_records
        .first()
        .ok_or("missing active curated record")?;
    assert_eq!(active.memory_id, "claim-resolved-v2");
    assert_eq!(active.version, 2);

    let hot_item = default_resp
        .hot_conversations
        .iter()
        .find(|h| h.conversation_ref.provider_conversation_id == CLAUDE_HOT_ID)
        .ok_or("missing hot claude conversation")?;
    assert!(!hot_item.lines.is_empty());

    let cold_ptr = default_resp
        .cold_archive_omitted
        .iter()
        .find(|p| p.identity == cold_id)
        .ok_or("missing cold archive pointer")?;
    assert_eq!(cold_ptr.resolved_shard.as_deref(), Some(COLD_SHARD_NAME));
    assert!(matches!(
        cold_ptr.coverage_state,
        ConversationCoverageState::Filtered { .. }
    ));

    // Explicit provenance drill-down fetches exact line 2 from 2026H1 cold shard.
    let drill = retriever
        .drill_down_provenance("node-alpha", &resolution.resolved_record, 0)
        .await?;
    assert_eq!(cold_cas_counting.calls(), 1);
    assert_eq!(drill.resolved_shard.as_deref(), Some(COLD_SHARD_NAME));
    assert_eq!(
        drill.verified_sha256.as_deref(),
        Some(cold_seg.segment_sha256.as_str())
    );
    assert_eq!(drill.lines, vec![cold_line_2.to_string()]);

    // Explicit cold fetch retrieves full 3-line cold segment with verified SHA-256.
    let explicit = retriever
        .fetch_cold_segment(
            "node-alpha",
            &ColdFetchRequest {
                trigger: ColdFetchTrigger::ExplicitRequest {
                    reason: "sc06 explicit cold audit".into(),
                },
                identity: cold_id,
                source_generation: 1,
                segment_seq: cold_seg.segment_seq,
                year: 2026,
                month: 4,
                preferred_shard: None,
                expected_sha256: Some(cold_seg.segment_sha256.clone()),
                record_range: None,
            },
        )
        .await?;
    assert_eq!(cold_cas_counting.calls(), 2);
    assert_eq!(explicit.resolved_shard.as_deref(), Some(COLD_SHARD_NAME));
    assert_eq!(
        explicit.verified_sha256.as_deref(),
        Some(cold_seg.segment_sha256.as_str())
    );
    assert_eq!(
        explicit.lines,
        vec![
            cold_line_1.to_string(),
            cold_line_2.to_string(),
            cold_line_3.to_string(),
        ]
    );
    Ok(())
}
