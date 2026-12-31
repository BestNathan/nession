#![allow(clippy::expect_used, clippy::indexing_slicing)]

//! CLI integration tests for `nession image list` / `nession image inspect`
//! reading from canonical `server.image.library.*` (#5791 SC-02).

use std::collections::HashMap;
use std::net::SocketAddr;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use nession_client::{ClientConfig, ClientConnection};
use nession_common::config::ServerConfig;
use nession_protocol::contracts::image::v1::{
    ImagePullPhase, ImagePullResolvePayload, ImagePullSubmitPayload,
};
use nession_server::db::Database;
use nession_server::image::pull::{ApprovedRegistryOrigin, RegistryOriginPolicy};
use nession_server::server::WebSocketServer;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const BIN: &str = env!("CARGO_BIN_EXE_nession");
const TOKEN: &str = "cli-test-token-5791";
const MEDIA_MANIFEST: &str = "application/vnd.oci.image.manifest.v1+json";
const MEDIA_CONFIG: &str = "application/vnd.oci.image.config.v1+json";
const MEDIA_EROFS: &str = "application/vnd.erofs";

fn sha256_digest(bytes: &[u8]) -> String {
    let hex = format!("{:x}", Sha256::digest(bytes));
    format!("sha256:{hex}")
}

struct MockOciServer {
    addr: SocketAddr,
    manifest_digest: String,
    layer_digest: String,
    layer_size: u64,
    handle: tokio::task::JoinHandle<()>,
}

impl Drop for MockOciServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

async fn start_mock_oci() -> MockOciServer {
    let mut layer_bytes = vec![0x51u8; 4096];
    layer_bytes[..16].copy_from_slice(b"nession-cli-5791");
    let layer_digest = sha256_digest(&layer_bytes);
    let config_bytes = json!({
        "architecture": "amd64",
        "os": "linux",
        "os.features": ["erofs"],
        "rootfs": { "type": "layers", "diff_ids": [layer_digest] },
        "config": {}
    })
    .to_string()
    .into_bytes();
    let config_digest = sha256_digest(&config_bytes);
    let manifest_bytes = json!({
        "schemaVersion": 2,
        "mediaType": MEDIA_MANIFEST,
        "config": {
            "mediaType": MEDIA_CONFIG,
            "digest": config_digest,
            "size": config_bytes.len()
        },
        "layers": [{
            "mediaType": MEDIA_EROFS,
            "digest": layer_digest,
            "size": layer_bytes.len()
        }],
        "annotations": { "io.nession.kind": "tool" }
    })
    .to_string()
    .into_bytes();
    let manifest_digest = sha256_digest(&manifest_bytes);

    let mut routes: HashMap<String, (&'static str, String, Vec<u8>)> = HashMap::new();
    routes.insert(
        "/v2/team/jq/manifests/jq-1.8.1".to_string(),
        (
            MEDIA_MANIFEST,
            manifest_digest.clone(),
            manifest_bytes.clone(),
        ),
    );
    routes.insert(
        format!("/v2/team/jq/manifests/{manifest_digest}"),
        (MEDIA_MANIFEST, manifest_digest.clone(), manifest_bytes),
    );
    routes.insert(
        format!("/v2/team/jq/blobs/{config_digest}"),
        (MEDIA_CONFIG, config_digest, config_bytes),
    );
    routes.insert(
        format!("/v2/team/jq/blobs/{layer_digest}"),
        (MEDIA_EROFS, layer_digest.clone(), layer_bytes.clone()),
    );
    let routes = Arc::new(routes);

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let layer_size = layer_bytes.len() as u64;
    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let routes = Arc::clone(&routes);
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let Ok(n) = stream.read(&mut buf).await else {
                    return;
                };
                if n == 0 {
                    return;
                }
                let req = String::from_utf8_lossy(&buf[..n]);
                let Some(first) = req.lines().next() else {
                    return;
                };
                let mut parts = first.split_whitespace();
                let method = parts.next().unwrap_or("GET");
                let path = parts.next().unwrap_or("/");
                if let Some((content_type, digest, body)) = routes.get(path) {
                    let head = format!(
                        "HTTP/1.1 200 OK\r\n\
                         Content-Type: {content_type}\r\n\
                         Docker-Content-Digest: {digest}\r\n\
                         Content-Length: {}\r\n\
                         Connection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(head.as_bytes()).await;
                    if method != "HEAD" {
                        let _ = stream.write_all(body).await;
                    }
                } else {
                    let _ = stream
                        .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .await;
                }
            });
        }
    });

    MockOciServer {
        addr,
        manifest_digest,
        layer_digest,
        layer_size,
        handle,
    }
}

fn run_cli(home: &std::path::Path, server_url: &str, args: &[&str]) -> std::process::Output {
    // not-tmux: runs the nession CLI binary, not a tmux process
    Command::new(BIN)
        .env(nession_common::paths::NESSION_HOME_ENV, home)
        .env("NESSION_NO_UPDATE_CHECK", "1")
        .args(["--server-url", server_url, "--auth-token", TOKEN])
        .args(args)
        .output()
        .expect("run nession CLI")
}

#[tokio::test]
async fn cli_image_list_and_inspect_return_catalog_only_pulled_image() {
    let registry = start_mock_oci().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let home = tempfile::tempdir().expect("home");
    let config = ServerConfig {
        listen_address: "127.0.0.1:0".to_string(),
        auth_token: TOKEN.to_string(),
        heartbeat_interval_secs: 10,
        heartbeat_timeout_secs: 60,
        image_blob_dir: dir.path().join("blobs").to_string_lossy().into_owned(),
        image_build_dir: dir.path().join("build").to_string_lossy().into_owned(),
        db_path: ":memory:".to_string(),
        ..Default::default()
    };
    let db = Arc::new(Database::new(":memory:").await.expect("db"));
    let mut server = WebSocketServer::new(config, Arc::clone(&db))
        .await
        .expect("server");
    let addr = server.local_addr().expect("addr");
    server
        .image_manager()
        .pull_manager()
        .set_policy(RegistryOriginPolicy::with_origins(vec![
            ApprovedRegistryOrigin {
                authority: registry.addr.to_string(),
                repository_prefix: Some("team/".to_string()),
                allow_http: true,
                credential_ref: None,
                credential: None,
            },
        ]));
    let server_task = tokio::spawn(async move {
        let _ = server
            .run(nession_common::readiness::Readiness::Unwatched)
            .await;
    });

    let server_url = format!("ws://{addr}");
    let oci_ref = format!("{}/team/jq:jq-1.8.1", registry.addr);

    let mut client = ClientConnection::connect(ClientConfig {
        server_url: server_url.clone(),
        auth_token: TOKEN.to_string(),
        request_timeout: Duration::from_secs(10),
        capabilities: Vec::new(),
    })
    .await
    .expect("client");
    let resolved = client
        .resolve_image_pull(ImagePullResolvePayload {
            reference: oci_ref.clone(),
            platform: "linux/amd64".to_string(),
            credential_ref: None,
            local_repository: None,
            local_tag: None,
        })
        .await
        .expect("resolve");
    assert!(resolved.success, "{resolved:?}");
    let res = resolved.resolution.expect("resolution");
    let submitted = client
        .submit_image_pull(ImagePullSubmitPayload {
            request_id: "cli-pull-5791".to_string(),
            resolution_id: res.resolution_id,
            local_repository: res.suggested_repository,
            local_tag: res.suggested_tag,
            expected_tag_digest: res.existing_tag_digest,
            storage_mode: None,
        })
        .await
        .expect("submit");
    assert!(submitted.success, "{submitted:?}");
    let op_id = submitted.operation_id.expect("operation_id");

    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let status = client.get_image_pull(&op_id).await.expect("pull get");
        if status.operation.as_ref().map(|o| o.phase) == Some(ImagePullPhase::Ready) {
            break;
        }
        assert!(Instant::now() < deadline, "pull timed out: {status:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    client.close().await.ok();

    // Run blocking CLI subprocesses off the Tokio worker thread.
    let home_path = home.path().to_path_buf();
    let list_json_out = tokio::task::spawn_blocking({
        let h = home_path.clone();
        let u = server_url.clone();
        move || run_cli(&h, &u, &["image", "list", "--json"])
    })
    .await
    .expect("join");
    assert!(
        list_json_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&list_json_out.stderr)
    );
    let list_json: Value = serde_json::from_slice(&list_json_out.stdout).expect("list json");
    assert_eq!(list_json["success"], true);
    let entry = &list_json["entries"][0];
    assert_eq!(entry["manifest_digest"], registry.manifest_digest);
    assert_eq!(entry["repository"], "team/jq");
    assert_eq!(entry["tags"], json!(["jq-1.8.1"]));
    assert_eq!(entry["platform"], "linux/amd64");
    assert_eq!(entry["image_kind"], "tool");
    assert_eq!(entry["origin_ref"], oci_ref);
    assert_eq!(entry["image"]["size_bytes"], registry.layer_size);

    for target in [
        registry.manifest_digest.clone(),
        registry.layer_digest.clone(),
        "team/jq:jq-1.8.1".to_string(),
    ] {
        let h = home_path.clone();
        let u = server_url.clone();
        let t = target.clone();
        let out = tokio::task::spawn_blocking(move || {
            run_cli(&h, &u, &["image", "inspect", &t, "--json"])
        })
        .await
        .expect("join");
        assert!(
            out.status.success(),
            "inspect `{target}` stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let json: Value = serde_json::from_slice(&out.stdout).expect("inspect json");
        assert_eq!(json["success"], true);
        assert_eq!(json["entry"]["manifest_digest"], registry.manifest_digest);
        assert_eq!(json["entry"]["repository"], "team/jq");
        assert_eq!(json["entry"]["tags"], json!(["jq-1.8.1"]));
    }

    let human_out = tokio::task::spawn_blocking({
        let h = home_path.clone();
        let u = server_url.clone();
        let m = registry.manifest_digest.clone();
        move || run_cli(&h, &u, &["image", "inspect", &m])
    })
    .await
    .expect("join");
    assert!(human_out.status.success());
    let stdout = String::from_utf8_lossy(&human_out.stdout);
    assert!(stdout.contains(&registry.manifest_digest), "{stdout}");
    assert!(stdout.contains("team/jq"), "{stdout}");
    assert!(stdout.contains("jq-1.8.1"), "{stdout}");
    assert!(stdout.contains("linux/amd64"), "{stdout}");
    assert!(stdout.contains("tool"), "{stdout}");
    assert!(stdout.contains(&registry.layer_digest), "{stdout}");

    server_task.abort();
}
