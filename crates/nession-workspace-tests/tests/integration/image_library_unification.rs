#![allow(clippy::expect_used, clippy::indexing_slicing)]

//! End-to-end integration test for canonical `server.image.library.*`
//! unification across Server, `nession-client`, embedded MCP, standalone
//! `RemoteClusterBackend`, `nession_agent_mount`, and legacy `server.image.*`
//! handlers (#5791 SC-02, SC-03, SC-04).

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::http::{header, HeaderName, StatusCode};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::Router;
use futures_util::{SinkExt, StreamExt};
use nession_client::{ClientConfig, ClientConnection};
use nession_common::config::{McpConfig, ServerConfig};
use nession_erofs::digest::digest_of_bytes;
use nession_erofs::oci::{MEDIA_TYPE_CONFIG, MEDIA_TYPE_EROFS, MEDIA_TYPE_MANIFEST};
use nession_mcp::backend::ClusterBackend;
use nession_mcp::remote::RemoteClusterBackend;
use nession_protocol::contracts::image::v1::{
    ImageGetPayload, ImageLibraryGetPayload, ImageLibraryListPayload, ImageListPayload,
};
use nession_server::db::{Database, ImageRow};
use nession_server::image::pull::{ApprovedRegistryOrigin, RegistryOriginPolicy};
use nession_server::server::WebSocketServer;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message as WsMessage;

const TOKEN: &str = "server-test-token-5791";
const AGENT_ID: &str = "agent-5791";

struct HttpReply {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl HttpReply {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    fn json(&self) -> Value {
        let chunked = self
            .header("transfer-encoding")
            .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
        let decoded = if chunked {
            let mut out = String::new();
            let mut rest = self.body.as_str();
            while let Some((size_line, tail)) = rest.split_once("\r\n") {
                let size = usize::from_str_radix(size_line.trim(), 16).unwrap_or(0);
                if size == 0 {
                    break;
                }
                let Some(chunk) = tail.get(..size) else {
                    break;
                };
                out.push_str(chunk);
                let Some(next) = tail.get(size + 2..) else {
                    break;
                };
                rest = next;
            }
            out
        } else {
            self.body.clone()
        };
        if let Ok(value) = serde_json::from_str::<Value>(&decoded) {
            return value;
        }
        for event in decoded.split("\n\n") {
            let mut data = String::new();
            for line in event.lines() {
                if let Some(rest) = line.strip_prefix("data:") {
                    if !data.is_empty() {
                        data.push('\n');
                    }
                    data.push_str(rest.trim_start());
                }
            }
            if let Ok(value) = serde_json::from_str::<Value>(&data) {
                return value;
            }
        }
        panic!("no JSON payload in MCP reply: {}", self.body);
    }
}

async fn mcp_post(addr: SocketAddr, session: Option<&str>, body: &str) -> HttpReply {
    let mut stream = TcpStream::connect(addr).await.expect("connect server");
    let session_hdr = session
        .map(|s| format!("Mcp-Session-Id: {s}\r\n"))
        .unwrap_or_default();
    let req = format!(
        "POST /mcp HTTP/1.1\r\n\
         Host: {addr}\r\n\
         Authorization: Bearer {TOKEN}\r\n\
         Content-Type: application/json\r\n\
         Accept: application/json, text/event-stream\r\n\
         {session_hdr}\
         Content-Length: {}\r\n\
         Connection: close\r\n\r\n\
         {body}",
        body.len()
    );
    stream.write_all(req.as_bytes()).await.expect("write req");
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.expect("read resp");
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, resp_body) = text.split_once("\r\n\r\n").expect("http head/body");
    let mut lines = head.lines();
    let status: u16 = lines
        .next()
        .expect("status line")
        .split_whitespace()
        .nth(1)
        .expect("status code")
        .parse()
        .expect("u16 status");
    let headers = lines
        .filter_map(|line| {
            let (k, v) = line.split_once(':')?;
            Some((k.trim().to_string(), v.trim().to_string()))
        })
        .collect();
    HttpReply {
        status,
        headers,
        body: resp_body.to_string(),
    }
}

async fn mcp_initialize(addr: SocketAddr) -> String {
    let body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-03-26",
            "capabilities": {},
            "clientInfo": { "name": "test-5791", "version": "1" }
        }
    })
    .to_string();
    let resp = mcp_post(addr, None, &body).await;
    assert_eq!(resp.status, 200, "{}", resp.body);
    resp.header("Mcp-Session-Id")
        .expect("Mcp-Session-Id")
        .to_string()
}

async fn mcp_call(addr: SocketAddr, session: &str, name: &str, arguments: Value) -> Value {
    let body = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": { "name": name, "arguments": arguments }
    })
    .to_string();
    let resp = mcp_post(addr, Some(session), &body).await;
    assert_eq!(resp.status, 200, "{name}: {}", resp.body);
    let result = resp.json()["result"].clone();
    assert_eq!(result["isError"], false, "{name}: {result}");
    result["structuredContent"].clone()
}

struct MockOciFixture {
    addr: SocketAddr,
    manifest_digest: String,
    layer_digest: String,
    layer_size: u64,
    handle: tokio::task::JoinHandle<()>,
}

impl Drop for MockOciFixture {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

async fn start_mock_oci_registry() -> MockOciFixture {
    let mut layer_bytes = vec![0x42u8; 4096];
    layer_bytes[..16].copy_from_slice(b"nession-erofs-57");
    let layer_digest = digest_of_bytes(&layer_bytes);
    let config_bytes = json!({
        "architecture": "amd64",
        "os": "linux",
        "os.features": ["erofs"],
        "rootfs": {
            "type": "layers",
            "diff_ids": [layer_digest]
        },
        "config": {}
    })
    .to_string()
    .into_bytes();
    let config_digest = digest_of_bytes(&config_bytes);
    let manifest_bytes = json!({
        "schemaVersion": 2,
        "mediaType": MEDIA_TYPE_MANIFEST,
        "config": {
            "mediaType": MEDIA_TYPE_CONFIG,
            "digest": config_digest,
            "size": config_bytes.len()
        },
        "layers": [{
            "mediaType": MEDIA_TYPE_EROFS,
            "digest": layer_digest,
            "size": layer_bytes.len()
        }],
        "annotations": {
            "io.nession.kind": "tool"
        }
    })
    .to_string()
    .into_bytes();
    let manifest_digest = digest_of_bytes(&manifest_bytes);

    let m_bytes = manifest_bytes.clone();
    let m_digest = manifest_digest.clone();
    let m_bytes_d = manifest_bytes;
    let m_digest_d = manifest_digest.clone();
    let c_bytes = config_bytes;
    let c_digest = config_digest.clone();
    let l_bytes = layer_bytes.clone();
    let l_digest = layer_digest.clone();
    let l_size = layer_bytes.len() as u64;

    let app = Router::new()
        .route(
            "/v2/team/jq/manifests/jq-1.8.1",
            get(move || {
                let b = m_bytes.clone();
                let d = m_digest.clone();
                async move {
                    (
                        StatusCode::OK,
                        [
                            (header::CONTENT_TYPE, MEDIA_TYPE_MANIFEST.to_string()),
                            (HeaderName::from_static("docker-content-digest"), d),
                            (header::CONTENT_LENGTH, b.len().to_string()),
                        ],
                        b,
                    )
                        .into_response()
                }
            }),
        )
        .route(
            &format!("/v2/team/jq/manifests/{manifest_digest}"),
            get(move || {
                let b = m_bytes_d.clone();
                let d = m_digest_d.clone();
                async move {
                    (
                        StatusCode::OK,
                        [
                            (header::CONTENT_TYPE, MEDIA_TYPE_MANIFEST.to_string()),
                            (HeaderName::from_static("docker-content-digest"), d),
                            (header::CONTENT_LENGTH, b.len().to_string()),
                        ],
                        b,
                    )
                        .into_response()
                }
            }),
        )
        .route(
            &format!("/v2/team/jq/blobs/{config_digest}"),
            get(move || {
                let b = c_bytes.clone();
                let d = c_digest.clone();
                async move {
                    (
                        StatusCode::OK,
                        [
                            (header::CONTENT_TYPE, MEDIA_TYPE_CONFIG.to_string()),
                            (HeaderName::from_static("docker-content-digest"), d),
                            (header::CONTENT_LENGTH, b.len().to_string()),
                        ],
                        b,
                    )
                        .into_response()
                }
            }),
        )
        .route(
            &format!("/v2/team/jq/blobs/{layer_digest}"),
            get(move || {
                let b = l_bytes.clone();
                let d = l_digest.clone();
                async move {
                    (
                        StatusCode::OK,
                        [
                            (header::CONTENT_TYPE, MEDIA_TYPE_EROFS.to_string()),
                            (HeaderName::from_static("docker-content-digest"), d),
                            (header::CONTENT_LENGTH, b.len().to_string()),
                        ],
                        b,
                    )
                        .into_response()
                }
            }),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock registry");
    let addr = listener.local_addr().expect("registry addr");
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    MockOciFixture {
        addr,
        manifest_digest,
        layer_digest,
        layer_size: l_size,
        handle,
    }
}

async fn register_mock_mount_agent(
    addr: SocketAddr,
) -> (tokio::task::JoinHandle<()>, Arc<Mutex<Vec<Value>>>) {
    let observed = Arc::new(Mutex::new(Vec::new()));
    let (ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}"))
        .await
        .expect("mock agent socket");
    let (mut sink, mut stream) = ws.split();
    let register = json!({
        "msg_type": "server.agent.register",
        "id": "reg-5791",
        "timestamp": 0,
        "payload": {
            "agent_id": AGENT_ID,
            "hostname": "mock-5791",
            "ip_address": "127.0.0.1",
            "port": 19571,
            "auth_token": TOKEN,
            "protocol_manifest": {
                "provider": "mock-agent-5791",
                "protocols": {
                    "agent.image.mount": { "versions": [1], "wire": ["agent.image.mount"] }
                }
            },
            "metadata": {
                "tmux_version": "3.4",
                "os_version": "Linux",
                "nession_version": "1.8.0",
                "os": "linux",
                "architecture": "amd64"
            }
        }
    });
    sink.send(WsMessage::Text(register.to_string()))
        .await
        .expect("send register");
    let seen_reg = stream.next().await.expect("register reply").expect("ws ok");
    assert!(seen_reg.to_text().unwrap_or_default().contains("accepted"));

    let obs_clone = Arc::clone(&observed);
    let task = tokio::spawn(async move {
        while let Some(Ok(frame)) = stream.next().await {
            let Ok(text) = frame.to_text() else { continue };
            let Ok(msg) = serde_json::from_str::<Value>(text) else {
                continue;
            };
            if msg["msg_type"] == "agent.image.mount" {
                let request_id = msg["payload"]["request_id"].as_str().unwrap_or_default();
                let payload = msg["payload"].clone();
                obs_clone.lock().expect("lock").push(payload.clone());
                let digest = payload["image_digest"].as_str().unwrap_or_default();
                let alias = payload["alias"].as_str().unwrap_or("jq");
                let reply = json!({
                    "msg_type": "server.agent.command-response",
                    "id": format!("resp-{request_id}"),
                    "timestamp": 0,
                    "payload": {
                        "request_id": request_id,
                        "command": "agent.image.mount",
                        "success": true,
                        "mount": {
                            "binding_id": "bind-5791",
                            "agent_id": AGENT_ID,
                            "owner_type": "agent",
                            "alias": alias,
                            "image_ref": payload["image_ref"],
                            "image_digest": digest,
                            "resolved_manifest_digest": payload["resolved_manifest_digest"],
                            "mount_digest": digest,
                            "generation": "gen-1",
                            "physical_path": "/tmp/mock-phys/jq",
                            "access_path": "/tmp/mock-virt/jq",
                            "read_only": true,
                            "lifecycle": "durable",
                            "revision": 1,
                            "observed_state": "ready",
                            "state": "mounted",
                            "prepared": true,
                            "applied": true
                        }
                    }
                });
                let _ = sink.send(WsMessage::Text(reply.to_string())).await;
            }
        }
    });
    (task, observed)
}

#[tokio::test]
async fn pull_to_canonical_library_mcp_mount_and_legacy_coexist() {
    let registry = start_mock_oci_registry().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let config = ServerConfig {
        listen_address: "127.0.0.1:0".to_string(),
        auth_token: TOKEN.to_string(),
        heartbeat_interval_secs: 10,
        heartbeat_timeout_secs: 60,
        image_blob_dir: dir.path().join("blobs").to_string_lossy().into_owned(),
        image_build_dir: dir.path().join("build").to_string_lossy().into_owned(),
        db_path: ":memory:".to_string(),
        mcp: McpConfig {
            enabled: true,
            ..Default::default()
        },
        ..Default::default()
    };
    let db = Arc::new(Database::new(":memory:").await.expect("db"));
    let mut server = WebSocketServer::new(config, Arc::clone(&db))
        .await
        .expect("server");
    let addr = server.local_addr().expect("addr");
    let image_manager = server.image_manager();
    image_manager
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

    // Seed one legacy built image row in the `images` table (distinct from the pulled image).
    let legacy_bytes = b"legacy-image-5791-bytes".to_vec();
    let legacy_digest = image_manager
        .blob_store()
        .put_bytes(&legacy_bytes)
        .expect("store legacy")
        .digest;
    db.insert_image(&ImageRow {
        image_id: "image-legacy-5791".to_string(),
        digest: Some(legacy_digest.clone()),
        size_bytes: legacy_bytes.len() as u64,
        source_json: json!({ "kind": "local_directory", "path": "/opt/legacy" }).to_string(),
        source_sha: None,
        packaging_json: json!({
            "compression": "none",
            "block_size": 4096,
            "fixed_timestamp": 0,
            "fixed_uuid": "11111111-1111-4111-8111-111111111111"
        })
        .to_string(),
        status: "ready".to_string(),
        error: None,
        created_at: 1_760_000_001,
        updated_at: 1_760_000_001,
    })
    .await
    .expect("insert legacy row");
    db.upsert_image_alias("legacy-5791", &legacy_digest, 1_760_000_001)
        .await
        .expect("set legacy alias");

    let server_task = tokio::spawn(async move {
        let _ = server
            .run(nession_common::readiness::Readiness::Unwatched)
            .await;
    });
    let (agent_task, mount_calls) = register_mock_mount_agent(addr).await;

    let session = mcp_initialize(addr).await;
    let oci_ref = format!("{}/team/jq:jq-1.8.1", registry.addr);

    // 1. Pull via MCP `nession_server_image_pull` and poll until ready.
    let submitted = mcp_call(
        addr,
        &session,
        "nession_server_image_pull",
        json!({ "oci_ref": oci_ref, "platform": "linux/amd64" }),
    )
    .await;
    assert_eq!(submitted["success"], true, "{submitted}");
    let op_id = submitted["operation_id"]
        .as_str()
        .expect("operation_id")
        .to_string();
    assert_eq!(submitted["operation"]["local_repository"], "team/jq");
    assert_eq!(submitted["operation"]["local_tag"], "jq-1.8.1");
    assert_eq!(
        submitted["operation"]["layer_digest"],
        registry.layer_digest
    );

    let deadline = Instant::now() + Duration::from_secs(15);
    let ready_op = loop {
        let status = mcp_call(
            addr,
            &session,
            "nession_server_image_pull",
            json!({ "operation_id": op_id }),
        )
        .await;
        if status["operation"]["phase"] == "ready" {
            break status["operation"].clone();
        }
        assert!(
            Instant::now() < deadline,
            "pull did not reach ready: {status}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let pulled_manifest = ready_op["manifest_digest"]
        .as_str()
        .expect("manifest_digest")
        .to_string();
    assert_eq!(pulled_manifest, registry.manifest_digest);
    assert_eq!(ready_op["local_repository"], "team/jq");
    assert_eq!(ready_op["local_tag"], "jq-1.8.1");
    assert_eq!(ready_op["layer_digest"], registry.layer_digest);

    // Confirm no legacy `images` DB row exists for the pulled OCI image.
    assert!(db
        .get_image_by_digest(&pulled_manifest)
        .await
        .expect("db read")
        .is_none());
    assert!(db
        .get_image_by_digest(&registry.layer_digest)
        .await
        .expect("db read")
        .is_none());

    // 2. Query canonical `server.image.library.list` and `server.image.library.get` via nession-client.
    let mut client = ClientConnection::connect(ClientConfig {
        server_url: format!("ws://{addr}"),
        auth_token: TOKEN.to_string(),
        request_timeout: Duration::from_secs(10),
        capabilities: Vec::new(),
    })
    .await
    .expect("client connect");

    let lib_list = client
        .list_image_library(ImageLibraryListPayload {
            offset: 0,
            limit: 50,
            query: String::new(),
            repository: String::new(),
        })
        .await
        .expect("list_image_library");
    assert!(lib_list.success);
    let pulled_entry = lib_list
        .entries
        .iter()
        .find(|e| e.manifest_digest.as_deref() == Some(pulled_manifest.as_str()))
        .expect("pulled image present in server.image.library.list");
    assert_eq!(pulled_entry.repository, "team/jq");
    assert_eq!(pulled_entry.tags, vec!["jq-1.8.1"]);
    assert_eq!(pulled_entry.platform.as_deref(), Some("linux/amd64"));
    assert_eq!(pulled_entry.image_kind.as_deref(), Some("tool"));
    assert_eq!(pulled_entry.origin_ref.as_deref(), Some(oci_ref.as_str()));
    assert_eq!(pulled_entry.image.size_bytes, registry.layer_size);
    assert!(pulled_entry
        .layers
        .iter()
        .any(|l| l.role == "layer" && l.digest == registry.layer_digest));

    for lookup in [
        pulled_manifest.as_str(),
        registry.layer_digest.as_str(),
        "team/jq:jq-1.8.1",
    ] {
        let got = client
            .get_image_library(ImageLibraryGetPayload {
                reference: lookup.to_string(),
                repository: None,
            })
            .await
            .expect("get_image_library");
        assert!(got.success, "lookup `{lookup}` failed: {got:?}");
        assert_eq!(got.entry.as_ref(), Some(pulled_entry));
    }

    // 3. Query embedded MCP `nession_server_image_list` (list + inspect) and standalone RemoteClusterBackend.
    let mcp_list = mcp_call(addr, &session, "nession_server_image_list", json!({})).await;
    assert_eq!(mcp_list["success"], true);
    let mcp_pulled = mcp_list["images"]
        .as_array()
        .expect("images array")
        .iter()
        .find(|i| i["manifest_digest"] == pulled_manifest)
        .expect("pulled image in MCP list");
    assert_eq!(mcp_pulled["repository"], "team/jq");
    assert_eq!(mcp_pulled["tags"], json!(["jq-1.8.1"]));
    assert_eq!(mcp_pulled["platform"], "linux/amd64");
    assert_eq!(mcp_pulled["image_kind"], "tool");
    assert_eq!(mcp_pulled["layer_digest"], registry.layer_digest);
    assert_eq!(mcp_pulled["origin_ref"], oci_ref);
    assert_eq!(mcp_pulled["size_bytes"], registry.layer_size);

    for lookup in [
        pulled_manifest.as_str(),
        registry.layer_digest.as_str(),
        "team/jq:jq-1.8.1",
    ] {
        let inspected = mcp_call(
            addr,
            &session,
            "nession_server_image_list",
            json!({ "image_ref": lookup }),
        )
        .await;
        assert_eq!(
            inspected["success"], true,
            "inspect `{lookup}`: {inspected}"
        );
        assert_eq!(inspected["image"]["manifest_digest"], pulled_manifest);
        assert_eq!(inspected["image"]["layer_digest"], registry.layer_digest);
        assert_eq!(inspected["image"]["repository"], "team/jq");
    }

    let remote = RemoteClusterBackend::new(format!("ws://{addr}"), TOKEN);
    let remote_get = remote
        .image_library_get(ImageLibraryGetPayload {
            reference: pulled_manifest.clone(),
            repository: None,
        })
        .await
        .expect("remote image_library_get");
    assert_eq!(remote_get.entry.as_ref(), Some(pulled_entry));

    // 4. Mount using the pulled `manifest_digest` via MCP `nession_agent_mount`.
    let mounted = mcp_call(
        addr,
        &session,
        "nession_agent_mount",
        json!({
            "owner_type": "agent",
            "agent_id": AGENT_ID,
            "image_digest": pulled_manifest,
            "alias": "jq",
            "request_id": "req-mount-5791"
        }),
    )
    .await;
    assert_eq!(mounted["success"], true, "{mounted}");
    {
        let dispatched = mount_calls.lock().expect("lock");
        assert_eq!(dispatched.len(), 1);
        assert_eq!(dispatched[0]["resolved_manifest_digest"], pulled_manifest);
        assert!(
            dispatched[0]["grant"]["path"]
                .as_str()
                .is_some_and(|p| p.starts_with("/v2/team/jq/manifests/")),
            "expected /v2/ manifest grant path, got: {}",
            dispatched[0]["grant"]
        );
    }

    // 5. Legacy `server.image.list` / `server.image.get` remain operational for legacy built rows.
    let legacy_list = client
        .list_images(ImageListPayload {
            offset: 0,
            limit: 50,
            query: String::new(),
        })
        .await
        .expect("legacy list_images");
    assert_eq!(legacy_list.images.len(), 1);
    assert_eq!(
        legacy_list.images[0].digest.as_deref(),
        Some(legacy_digest.as_str())
    );
    let legacy_get = client
        .get_image(ImageGetPayload {
            digest: None,
            alias: Some("legacy-5791".to_string()),
        })
        .await
        .expect("legacy get_image");
    assert!(legacy_get.success);
    assert_eq!(legacy_get.image.and_then(|i| i.digest), Some(legacy_digest));

    client.close().await.ok();
    agent_task.abort();
    server_task.abort();
}
