use std::error::Error;
use std::fs;
use std::process::Command;
use std::sync::Arc;

use chrono::{Duration, Utc};
use nession_memory::adapter::{promote_node_refs, GitHubRepoAdapter, GitHubRepoAdapterConfig};
use nession_memory::identity::sha256_hex;
use nession_memory::{
    AttributionDecision, BatchOutcome, CanonicalConversationIdentity, CheckpointStore,
    DiscoveredSource, DiscoveryStatus, LineageMetadata, MemoryStorageAdapter, MemorySyncConfig,
    MemorySyncCoordinator, NoopLocalCredentialProvider, PutSegmentRequest, RedactionGate,
    SegmentIdempotencyKey, ShardAction, ShardCatalog, ShardRolloverPolicy, SyncCycleRequest,
    DEFAULT_SHARD_HARD_ROLLOVER_BYTES, DEFAULT_SHARD_SOFT_WARN_BYTES,
};

type TestResult = Result<(), Box<dyn Error>>;

fn make_request(agent_tag: &str, conv_id: &str) -> Result<PutSegmentRequest, Box<dyn Error>> {
    let bytes = format!("{{\"agent\":\"{agent_tag}\",\"conv\":\"{conv_id}\"}}\n").into_bytes();
    let sha = sha256_hex(&bytes);
    let identity = CanonicalConversationIdentity::new("claude-code", "scope-1", conv_id)?;
    Ok(PutSegmentRequest {
        key: SegmentIdempotencyKey {
            identity,
            source_generation: 1,
            segment_seq: 1,
            segment_sha256: sha,
        },
        year: 2026,
        month: 12,
        logical_bytes: bytes,
        line_count: 1,
        created_at: Utc::now(),
    })
}

#[tokio::test]
async fn concurrent_per_node_refs_converge_without_non_fast_forward_loss() -> TestResult {
    let dir = tempfile::tempdir()?;
    let remote_bare = dir.path().join("remote.git");
    let status = Command::new("git")
        .args(["init", "--bare", "--quiet"])
        .arg(&remote_bare)
        .status()?;
    assert!(status.success());

    let writer_a = Arc::new(GitHubRepoAdapter::new(
        GitHubRepoAdapterConfig {
            staging_bare_dir: dir.path().join("staging-a.git"),
            remote_url: remote_bare.display().to_string(),
            agent_id: "agent-alpha".into(),
            max_push_retries: 4,
        },
        Arc::new(NoopLocalCredentialProvider),
    )?);
    let writer_b = Arc::new(GitHubRepoAdapter::new(
        GitHubRepoAdapterConfig {
            staging_bare_dir: dir.path().join("staging-b.git"),
            remote_url: remote_bare.display().to_string(),
            agent_id: "agent-beta".into(),
            max_push_retries: 4,
        },
        Arc::new(NoopLocalCredentialProvider),
    )?);

    let req_a = make_request("alpha", "conv-alpha-01")?;
    let req_b = make_request("beta", "conv-beta-01")?;

    let wa = writer_a.clone();
    let wb = writer_b.clone();
    let (res_a, res_b) = tokio::join!(
        async move {
            wa.put_segment(req_a).await?;
            wa.flush_batch("alpha hourly batch").await
        },
        async move {
            wb.put_segment(req_b).await?;
            wb.flush_batch("beta hourly batch").await
        }
    );
    assert!(res_a?.committed);
    assert!(res_b?.committed);

    assert_eq!(
        GitHubRepoAdapter::count_commits_on_ref(&remote_bare, "refs/memory/nodes/agent-alpha")?,
        1
    );
    assert_eq!(
        GitHubRepoAdapter::count_commits_on_ref(&remote_bare, "refs/memory/nodes/agent-beta")?,
        1
    );

    let promoted =
        promote_node_refs(&remote_bare, "refs/heads/main")?.ok_or("expected promoted commit")?;
    let tree_out = Command::new("git")
        .arg("-C")
        .arg(&remote_bare)
        .args(["ls-tree", "-r", "--name-only", &promoted])
        .output()?;
    let tree = String::from_utf8(tree_out.stdout)?;
    assert!(tree.contains("conv-alpha-01"));
    assert!(tree.contains("conv-beta-01"));
    Ok(())
}

#[tokio::test]
async fn hourly_batching_skips_no_op_cycles_and_unelapsed_intervals() -> TestResult {
    let dir = tempfile::tempdir()?;
    let remote_bare = dir.path().join("remote.git");
    let status = Command::new("git")
        .args(["init", "--bare", "--quiet"])
        .arg(&remote_bare)
        .status()?;
    assert!(status.success());

    let adapter = Arc::new(GitHubRepoAdapter::new(
        GitHubRepoAdapterConfig {
            staging_bare_dir: dir.path().join("staging.git"),
            remote_url: remote_bare.display().to_string(),
            agent_id: "agent-batch".into(),
            max_push_retries: 2,
        },
        Arc::new(NoopLocalCredentialProvider),
    )?);

    let cfg = MemorySyncConfig {
        enabled: true,
        agent_id: "agent-batch".into(),
        batch_interval_secs: 3600,
        ..MemorySyncConfig::default()
    };
    let coord = MemorySyncCoordinator::new(cfg, RedactionGate::new(), adapter);
    let store = CheckpointStore::open_in_memory()?;

    let transcript = dir.path().join("sess.jsonl");
    fs::write(&transcript, "{\"step\":1,\"text\":\"hello\"}\n")?;
    let source = DiscoveredSource {
        identity: CanonicalConversationIdentity::new("claude-code", "scope", "sess-batch")?,
        source_path: Some(transcript),
        compressed_zstd: false,
        lineage: LineageMetadata::default(),
        last_activity_at: Utc::now(),
        file_bytes: 28,
        status: DiscoveryStatus::Active,
        attribution: AttributionDecision::Allowed,
    };

    let t0 = Utc::now();
    let r1 = coord
        .run_cycle(
            &store,
            None,
            SyncCycleRequest {
                sources: vec![source.clone()],
                now: t0,
                force_immediate: false,
                last_batch_at: None,
                commit_message: "batch 1".into(),
            },
        )
        .await?;
    assert!(matches!(r1.batch_outcome, BatchOutcome::Flushed(_)));
    assert_eq!(
        GitHubRepoAdapter::count_commits_on_ref(&remote_bare, "refs/memory/nodes/agent-batch")?,
        1
    );

    // 10 minutes later: skipped because hourly interval has not elapsed.
    let r2 = coord
        .run_cycle(
            &store,
            None,
            SyncCycleRequest {
                sources: vec![source.clone()],
                now: t0 + Duration::minutes(10),
                force_immediate: false,
                last_batch_at: Some(t0),
                commit_message: "too soon".into(),
            },
        )
        .await?;
    assert_eq!(r2.batch_outcome, BatchOutcome::IntervalNotElapsed);

    // 61 minutes later with no changes: skipped as no-op (still exactly 1 commit!).
    let r3 = coord
        .run_cycle(
            &store,
            None,
            SyncCycleRequest {
                sources: vec![source],
                now: t0 + Duration::minutes(61),
                force_immediate: false,
                last_batch_at: Some(t0),
                commit_message: "no-op".into(),
            },
        )
        .await?;
    assert_eq!(r3.batch_outcome, BatchOutcome::SkippedNoOp);
    assert_eq!(
        GitHubRepoAdapter::count_commits_on_ref(&remote_bare, "refs/memory/nodes/agent-batch")?,
        1
    );
    Ok(())
}

#[test]
fn shard_rollover_catalog_enforces_half_year_naming_and_35gib_hard_cap() -> TestResult {
    let policy = ShardRolloverPolicy::default();
    assert_eq!(policy.soft_warn_bytes, DEFAULT_SHARD_SOFT_WARN_BYTES);
    assert_eq!(
        policy.hard_rollover_bytes,
        DEFAULT_SHARD_HARD_ROLLOVER_BYTES
    );
    assert_eq!(policy.shard_name(2026, 3, 1)?, "nession-memory-raw-2026H1");
    assert_eq!(policy.shard_name(2026, 12, 1)?, "nession-memory-raw-2026H2");
    assert_eq!(
        policy.shard_name(2026, 12, 2)?,
        "nession-memory-raw-2026H2-part2"
    );

    let now = Utc::now();
    let mut catalog = ShardCatalog::new(policy, 2026, 12, now)?;
    catalog.record_packed_size(
        "nession-memory-raw-2026H2",
        DEFAULT_SHARD_SOFT_WARN_BYTES - 1024,
        now,
    )?;

    let soft = catalog.plan_write(2026, 12, 4096, now)?;
    assert_eq!(soft.action, ShardAction::ContinueWithSoftWarn);
    assert_eq!(soft.target_shard, "nession-memory-raw-2026H2");

    catalog.record_packed_size(
        "nession-memory-raw-2026H2",
        DEFAULT_SHARD_HARD_ROLLOVER_BYTES - 1024,
        now,
    )?;
    let roll = catalog.plan_write(2026, 12, 4096, now)?;
    assert_eq!(roll.target_shard, "nession-memory-raw-2026H2-part2");
    assert!(matches!(roll.action, ShardAction::Rollover { .. }));
    assert!(catalog.all_shards_within_hard_limit());
    Ok(())
}
