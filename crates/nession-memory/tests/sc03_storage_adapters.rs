use std::collections::HashMap;
use std::error::Error;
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
    CanonicalConversationIdentity, LocalCasAdapter, MemoryStorageAdapter,
    NoopLocalCredentialProvider, PutOutcome, PutSegmentRequest, S3AdapterConfig,
    S3CompatibleAdapter, SegmentCompression, SegmentIdempotencyKey, StaticMockCredentialProvider,
};
use tokio::net::TcpListener;
use tokio::sync::Mutex;

type TestResult = Result<(), Box<dyn Error>>;

#[derive(Clone)]
struct MockObj {
    body: Vec<u8>,
    headers: HashMap<String, String>,
}

type MockStore = Arc<Mutex<HashMap<String, MockObj>>>;

async fn s3_put(
    State(store): State<MockStore>,
    Path((bucket, key)): Path<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    let full_key = format!("{bucket}/{key}");
    let mut map = store.lock().await;
    if headers.get("if-none-match").is_some_and(|v| v == "*") && map.contains_key(&full_key) {
        return StatusCode::PRECONDITION_FAILED.into_response();
    }
    let mut saved_headers = HashMap::new();
    for name in [
        "content-encoding",
        "x-amz-meta-logical-sha256",
        "x-amz-meta-zstd-level",
        "x-amz-meta-aead-encrypted",
        "x-amz-meta-stored-bytes",
    ] {
        if let Some(val) = headers.get(name).and_then(|v| v.to_str().ok()) {
            saved_headers.insert(name.to_string(), val.to_string());
        }
    }
    map.insert(
        full_key,
        MockObj {
            body: body.to_vec(),
            headers: saved_headers,
        },
    );
    StatusCode::OK.into_response()
}

async fn s3_get(
    State(store): State<MockStore>,
    Path((bucket, key)): Path<(String, String)>,
) -> impl IntoResponse {
    let full_key = format!("{bucket}/{key}");
    let map = store.lock().await;
    let Some(obj) = map.get(&full_key) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut resp_headers = HeaderMap::new();
    for (k, v) in &obj.headers {
        if let (Ok(hk), Ok(hv)) = (
            axum::http::HeaderName::from_bytes(k.as_bytes()),
            axum::http::HeaderValue::from_str(v),
        ) {
            resp_headers.insert(hk, hv);
        }
    }
    (StatusCode::OK, resp_headers, obj.body.clone()).into_response()
}

async fn s3_head(
    State(store): State<MockStore>,
    Path((bucket, key)): Path<(String, String)>,
) -> impl IntoResponse {
    let full_key = format!("{bucket}/{key}");
    let map = store.lock().await;
    let Some(obj) = map.get(&full_key) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut resp_headers = HeaderMap::new();
    for (k, v) in &obj.headers {
        if let (Ok(hk), Ok(hv)) = (
            axum::http::HeaderName::from_bytes(k.as_bytes()),
            axum::http::HeaderValue::from_str(v),
        ) {
            resp_headers.insert(hk, hv);
        }
    }
    (StatusCode::OK, resp_headers).into_response()
}

async fn spawn_mock_s3() -> Result<(String, MockStore), Box<dyn Error>> {
    let store: MockStore = Arc::new(Mutex::new(HashMap::new()));
    let app = Router::new()
        .route("/{bucket}/{*key}", put(s3_put).get(s3_get).head(s3_head))
        .with_state(store.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((format!("http://{addr}"), store))
}

#[tokio::test]
async fn adapters_isolate_compression_policy_and_verify_identical_logical_sha256() -> TestResult {
    let dir = tempfile::tempdir()?;
    let remote_bare = dir.path().join("remote.git");
    let staging_bare = dir.path().join("staging.git");
    let status = Command::new("git")
        .args(["init", "--bare", "--quiet"])
        .arg(&remote_bare)
        .status()?;
    assert!(status.success());

    let payload = "{\"msg\":\"hello world repeated repeated repeated repeated\"}\n".repeat(40);
    let logical_bytes = payload.into_bytes();
    let expected_sha = sha256_hex(&logical_bytes);
    let identity = CanonicalConversationIdentity::new("claude-code", "scope-1", "conv-sc03")?;
    let req = PutSegmentRequest {
        key: SegmentIdempotencyKey {
            identity,
            source_generation: 1,
            segment_seq: 1,
            segment_sha256: expected_sha.clone(),
        },
        year: 2026,
        month: 12,
        logical_bytes: logical_bytes.clone(),
        line_count: 40,
        created_at: Utc::now(),
    };
    let locator = req.locator();

    // 1. GitHubRepoAdapter: identity (uncompressed readable `.jsonl`).
    let gh = GitHubRepoAdapter::new(
        GitHubRepoAdapterConfig {
            staging_bare_dir: staging_bare,
            remote_url: remote_bare.display().to_string(),
            agent_id: "node-1".into(),
            max_push_retries: 3,
        },
        Arc::new(NoopLocalCredentialProvider),
    )?;
    assert_eq!(gh.capabilities().compression, SegmentCompression::Identity);
    let gh_receipt = gh.put_segment(req.clone()).await?;
    assert_eq!(gh_receipt.stored_bytes, gh_receipt.logical_bytes);
    let flush = gh.flush_batch("sc03 batch").await?;
    assert!(flush.committed);
    let gh_got = gh.get_segment(&locator).await?;
    assert_eq!(gh_got.logical_sha256, expected_sha);
    assert_eq!(gh_got.logical_bytes, logical_bytes);

    // 2. LocalCasAdapter: zstd-3 (+ cold compaction to zstd-19).
    let cas = LocalCasAdapter::new(dir.path().join("cas"), 3)?;
    assert_eq!(
        cas.capabilities().compression,
        SegmentCompression::Zstd { level: 3 }
    );
    let cas_receipt = cas.put_segment(req.clone()).await?;
    assert!(cas_receipt.stored_bytes < cas_receipt.logical_bytes);
    let cas_raw = std::fs::read(cas.raw_blob_path(&expected_sha))?;
    assert_ne!(cas_raw, logical_bytes);
    let cas_got = cas.get_segment(&locator).await?;
    assert_eq!(cas_got.logical_sha256, expected_sha);
    assert_eq!(cas_got.logical_bytes, logical_bytes);
    let compacted = cas.compact_segment(&locator, 19)?;
    assert_eq!(
        compacted.compression,
        SegmentCompression::Zstd { level: 19 }
    );
    assert_eq!(compacted.logical_sha256, expected_sha);

    // 3. S3CompatibleAdapter: disabled by default; when enabled uses zstd + AEAD + If-None-Match.
    let disabled_s3 = S3CompatibleAdapter::new(
        S3AdapterConfig::default(),
        Arc::new(NoopLocalCredentialProvider),
    )?;
    assert!(disabled_s3.put_segment(req.clone()).await.is_err());

    let (endpoint, mock_store) = spawn_mock_s3().await?;
    let aead_key = [42u8; 32];
    let s3 = S3CompatibleAdapter::new(
        S3AdapterConfig {
            enabled: true,
            endpoint,
            bucket: "nession-memory-test".into(),
            region: "us-east-1".into(),
            key_prefix: "raw".into(),
            zstd_level: 3,
            aead_key: Some(aead_key),
        },
        Arc::new(StaticMockCredentialProvider::for_mock_s3(
            "SYNTHETIC_ACCESS_KEY",
            "SYNTHETIC_SECRET_KEY",
        )),
    )?;
    assert!(s3.capabilities().supports_client_aead);
    assert_eq!(
        s3.capabilities().compression,
        SegmentCompression::Zstd { level: 3 }
    );
    let s3_r1 = s3.put_segment(req.clone()).await?;
    assert_eq!(s3_r1.outcome, PutOutcome::Created);
    let s3_r2 = s3.put_segment(req).await?;
    assert_eq!(s3_r2.outcome, PutOutcome::AlreadyExists);

    let stored_map = mock_store.lock().await;
    let stored_obj = stored_map
        .values()
        .next()
        .ok_or("expected object in mock S3")?;
    assert!(stored_obj.body.starts_with(b"NMA1"));
    assert_ne!(stored_obj.body, logical_bytes);
    drop(stored_map);

    let s3_got = s3.get_segment(&locator).await?;
    assert_eq!(s3_got.logical_sha256, expected_sha);
    assert_eq!(s3_got.logical_bytes, logical_bytes);
    Ok(())
}
