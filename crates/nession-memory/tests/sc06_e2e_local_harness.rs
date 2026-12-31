use std::collections::HashMap;
use std::error::Error;
use std::fs;
use std::process::Command;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::put;
use axum::Router;
use chrono::Utc;
use nession_memory::adapter::{GitHubRepoAdapter, GitHubRepoAdapterConfig};
use nession_memory::identity::sha256_hex;
use nession_memory::{
    discover_agy, discover_claude, discover_codex, AttributionPolicy, BatchOutcome,
    CheckpointStore, DiscoveryOptions, LocalCasAdapter, MemoryStorageAdapter, MemorySyncConfig,
    MemorySyncCoordinator, NoopLocalCredentialProvider, PutOutcome, PutSegmentRequest,
    RedactionGate, S3AdapterConfig, S3CompatibleAdapter, SegmentLocator, ShardCatalog,
    StaticMockCredentialProvider, SyncCycleRequest, DEFAULT_SEGMENT_MAX_BYTES,
};
use serde_json::json;
use tokio::net::TcpListener;
use tokio::sync::Mutex;

type TestResult = Result<(), Box<dyn Error>>;

const CODEX_ID: &str = "019b0d18-83a1-7000-8000-000000000601";
const AGY_ID: &str = "22222222-3333-4444-5555-666666666601";

#[derive(Clone)]
struct MockObj {
    body: Vec<u8>,
    headers: HashMap<String, String>,
}

type MockStore = Arc<Mutex<HashMap<String, MockObj>>>;

async fn mock_put(
    State(store): State<MockStore>,
    Path((bucket, key)): Path<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    let full = format!("{bucket}/{key}");
    let mut map = store.lock().await;
    if headers.get("if-none-match").is_some_and(|v| v == "*") && map.contains_key(&full) {
        return StatusCode::PRECONDITION_FAILED.into_response();
    }
    let mut saved = HashMap::new();
    for h in [
        "x-amz-meta-logical-sha256",
        "x-amz-meta-zstd-level",
        "x-amz-meta-aead-encrypted",
        "x-amz-meta-stored-bytes",
    ] {
        if let Some(v) = headers.get(h).and_then(|v| v.to_str().ok()) {
            saved.insert(h.to_string(), v.to_string());
        }
    }
    map.insert(
        full,
        MockObj {
            body: body.to_vec(),
            headers: saved,
        },
    );
    StatusCode::OK.into_response()
}

async fn mock_get(
    State(store): State<MockStore>,
    Path((bucket, key)): Path<(String, String)>,
) -> impl IntoResponse {
    let full = format!("{bucket}/{key}");
    let map = store.lock().await;
    let Some(obj) = map.get(&full) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut hmap = HeaderMap::new();
    for (k, v) in &obj.headers {
        if let (Ok(hk), Ok(hv)) = (
            axum::http::HeaderName::from_bytes(k.as_bytes()),
            axum::http::HeaderValue::from_str(v),
        ) {
            hmap.insert(hk, hv);
        }
    }
    (StatusCode::OK, hmap, obj.body.clone()).into_response()
}

async fn mock_head(
    State(store): State<MockStore>,
    Path((bucket, key)): Path<(String, String)>,
) -> impl IntoResponse {
    let full = format!("{bucket}/{key}");
    let map = store.lock().await;
    let Some(obj) = map.get(&full) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut hmap = HeaderMap::new();
    for (k, v) in &obj.headers {
        if let (Ok(hk), Ok(hv)) = (
            axum::http::HeaderName::from_bytes(k.as_bytes()),
            axum::http::HeaderValue::from_str(v),
        ) {
            hmap.insert(hk, hv);
        }
    }
    (StatusCode::OK, hmap).into_response()
}

#[tokio::test]
async fn local_bare_git_cas_and_mock_s3_harness_handles_over_16mib_and_zst() -> TestResult {
    let dir = tempfile::tempdir()?;

    // Build synthetic Claude >16 MiB transcript (~18 MiB uncompressed).
    let claude_root = dir.path().join("claude");
    let claude_proj = claude_root.join("projects/-repo");
    fs::create_dir_all(&claude_proj)?;
    let filler = "synthetic transcript payload for pack compression verification ".repeat(60);
    let mut big_claude = String::with_capacity(19 * 1024 * 1024);
    let mut seq = 0u64;
    while big_claude.len() < 18 * 1024 * 1024 {
        big_claude.push_str(&format!(
            "{{\"type\":\"assistant\",\"sessionId\":\"big-claude-001\",\"cwd\":\"/workspace/nession\",\"seq\":{seq},\"text\":\"{filler}\"}}\n"
        ));
        seq += 1;
    }
    let big_raw_bytes = big_claude.len() as u64;
    fs::write(claude_proj.join("big-claude-001.jsonl"), &big_claude)?;

    // Build synthetic Codex `.jsonl.zst` rollout.
    let codex_root = dir.path().join("codex");
    let codex_dir = codex_root.join("sessions/2026/12/20");
    fs::create_dir_all(&codex_dir)?;
    let codex_jsonl = format!(
        "{}\n{}\n",
        json!({
            "type": "session_meta",
            "payload": {
                "id": CODEX_ID,
                "cwd": "/workspace/nession",
                "git_origin_url": "https://github.com/BestNathan/nession.git",
                "timestamp": "2026-12-20T12:00:00Z"
            }
        }),
        json!({
            "type": "response_item",
            "payload": {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "hello zst"}]}
        })
    );
    let codex_zst = zstd::stream::encode_all(codex_jsonl.as_bytes(), 3)?;
    fs::write(
        codex_dir.join(format!("rollout-2026-12-20T12-00-00-{CODEX_ID}.jsonl.zst")),
        codex_zst,
    )?;

    // Build synthetic AGY transcript.
    let agy_root = dir.path().join("agy");
    let agy_logs = agy_root
        .join("brain")
        .join(AGY_ID)
        .join(".system_generated/logs");
    fs::create_dir_all(&agy_logs)?;
    fs::write(
        agy_logs.join("transcript_full.jsonl"),
        format!(
            "{}\n",
            json!({"step": 1, "cwd": "/workspace/nession", "text": "agy full synthetic"})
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
        storage_scope_id: "local-harness".into(),
        policy,
        ..DiscoveryOptions::default()
    };

    let mut all_sources = discover_claude(&claude_root, &opts)?.sources;
    all_sources.extend(discover_codex(&codex_root, &opts)?.sources);
    all_sources.extend(discover_agy(&agy_root, &opts)?.sources);
    assert_eq!(all_sources.len(), 3);

    // 1. Local bare Git (`GitHubRepoAdapter`).
    let remote_bare = dir.path().join("remote.git");
    let status = Command::new("git")
        .args(["init", "--bare", "--quiet"])
        .arg(&remote_bare)
        .status()?;
    assert!(status.success());

    let git_adapter = Arc::new(GitHubRepoAdapter::new(
        GitHubRepoAdapterConfig {
            staging_bare_dir: dir.path().join("staging.git"),
            remote_url: remote_bare.display().to_string(),
            agent_id: "harness-node".into(),
            max_push_retries: 3,
        },
        Arc::new(NoopLocalCredentialProvider),
    )?);

    let cfg = MemorySyncConfig {
        enabled: true,
        agent_id: "harness-node".into(),
        ..MemorySyncConfig::default()
    };
    let mut catalog = ShardCatalog::new(cfg.shard_policy.clone(), 2026, 12, Utc::now())?;
    let checkpoints = CheckpointStore::open(&dir.path().join("checkpoints.sqlite"))?;
    let coord = MemorySyncCoordinator::new(cfg, RedactionGate::new(), git_adapter.clone());

    let r1 = coord
        .run_cycle(
            &checkpoints,
            Some(&mut catalog),
            SyncCycleRequest {
                sources: all_sources.clone(),
                now: Utc::now(),
                force_immediate: true,
                last_batch_at: None,
                commit_message: "sc06 initial".into(),
            },
        )
        .await?;
    assert!(matches!(r1.batch_outcome, BatchOutcome::Flushed(_)));
    assert!(r1.stats.segments_created >= 4); // >=2 for >16 MiB Claude + 1 Codex + 1 AGY.
    assert!(r1.stats.errors.is_empty());

    // Every sealed segment in checkpoints must strictly obey <=16 MiB cap.
    let claude_id = nession_memory::CanonicalConversationIdentity::new(
        "claude-code",
        "local-harness",
        "big-claude-001",
    )?;
    let claude_segs = checkpoints.list_segments(&claude_id, 1)?;
    assert!(claude_segs.len() >= 2);
    for seg in &claude_segs {
        assert!(seg.logical_bytes <= u64::try_from(DEFAULT_SEGMENT_MAX_BYTES)?);
    }

    // Re-running without changes skips commit (no-op / resume-without-reupload).
    let r2 = coord
        .run_cycle(
            &checkpoints,
            Some(&mut catalog),
            SyncCycleRequest {
                sources: all_sources,
                now: Utc::now(),
                force_immediate: true,
                last_batch_at: None,
                commit_message: "sc06 noop".into(),
            },
        )
        .await?;
    assert_eq!(r2.batch_outcome, BatchOutcome::SkippedNoOp);
    assert_eq!(r2.stats.segments_created, 0);
    assert_eq!(
        GitHubRepoAdapter::count_commits_on_ref(&remote_bare, "refs/memory/nodes/harness-node")?,
        1
    );

    // Real Git packfile compression bound check (far smaller than 18 MiB raw).
    let packed_bytes = GitHubRepoAdapter::measure_bare_repo_bytes(&remote_bare)?;
    assert!(
        packed_bytes < big_raw_bytes / 4,
        "expected packed repo ({packed_bytes}) << raw bytes ({big_raw_bytes})"
    );

    // 2. LocalCasAdapter & mock S3 idempotent retry check.
    let cas = LocalCasAdapter::new(dir.path().join("cas"), 3)?;
    let store: MockStore = Arc::new(Mutex::new(HashMap::new()));
    let app = Router::new()
        .route(
            "/{bucket}/{*key}",
            put(mock_put).get(mock_get).head(mock_head),
        )
        .with_state(store);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let s3 = S3CompatibleAdapter::new(
        S3AdapterConfig {
            enabled: true,
            endpoint: format!("http://{addr}"),
            bucket: "sc06-bucket".into(),
            region: "us-east-1".into(),
            key_prefix: "harness".into(),
            zstd_level: 3,
            aead_key: None,
        },
        Arc::new(StaticMockCredentialProvider::for_mock_s3("KEY", "SECRET")),
    )?;

    let sample_sha = sha256_hex(codex_jsonl.as_bytes());
    let sample_req = PutSegmentRequest {
        key: nession_memory::SegmentIdempotencyKey {
            identity: nession_memory::CanonicalConversationIdentity::new(
                "codex",
                "local-harness",
                CODEX_ID,
            )?,
            source_generation: 1,
            segment_seq: 1,
            segment_sha256: sample_sha.clone(),
        },
        year: 2026,
        month: 12,
        logical_bytes: codex_jsonl.as_bytes().to_vec(),
        line_count: 2,
        created_at: Utc::now(),
    };
    let loc = SegmentLocator {
        identity: sample_req.key.identity.clone(),
        source_generation: 1,
        segment_seq: 1,
        year: 2026,
        month: 12,
        expected_sha256: Some(sample_sha.clone()),
    };
    assert_eq!(
        cas.put_segment(sample_req.clone()).await?.outcome,
        PutOutcome::Created
    );
    assert_eq!(
        cas.put_segment(sample_req.clone()).await?.outcome,
        PutOutcome::AlreadyExists
    );
    assert_eq!(
        s3.put_segment(sample_req.clone()).await?.outcome,
        PutOutcome::Created
    );
    assert_eq!(
        s3.put_segment(sample_req).await?.outcome,
        PutOutcome::AlreadyExists
    );

    assert_eq!(cas.get_segment(&loc).await?.logical_sha256, sample_sha);
    assert_eq!(s3.get_segment(&loc).await?.logical_sha256, sample_sha);
    Ok(())
}
