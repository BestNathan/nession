//! Regression integration tests for #5792:
//!
//! 1. Real `ws://127.0.0.1:<port>/ws` Agent `server_url` is converted through
//!    [`ServerHttpOrigin`] and fetches `/v2/` image closures for:
//!    - `agent.session.sandbox.image-prepare`
//!    - `agent.image.mount`
//!    - `agent.session.image.mount` (both temporary `mount_manual` and durable paths)
//! 2. Custom Server TLS CA bundles (`server_ca_path`) are honored for
//!    `wss://` -> `https://` `/v2/` fetches without weakening TLS or hostname
//!    verification.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::ws::{Message as AxumWsMessage, WebSocket, WebSocketUpgrade};
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::Router;
use futures_util::{SinkExt, StreamExt};
use nession_agent::config::{AgentConfig, ResolvedErofsStorage};
use nession_agent::connection::ServerClient;
use nession_agent::erofs_cache::{
    open_resolved_with_ca, resolve_grant_image, CachePhase, ErofsCache, ServerHttpOrigin,
};
use nession_agent::extension::ExtensionRegistry;
use nession_agent::mount_store::AgentMountPaths;
use nession_agent::sandbox_runtime::SandboxRuntime;
use nession_agent::session_image_mounts::SessionImageMountManager;
use nession_agent::tmux::cmd::TmuxCmd;
use nession_agent::tmux::manager::SessionManager;
use nession_erofs::oci::config::{ImageConfig, RootFs, RuntimeConfig};
use nession_erofs::oci::descriptor::Descriptor;
use nession_erofs::oci::{
    to_bytes, Manifest, RawDocument, MEDIA_TYPE_CONFIG, MEDIA_TYPE_EROFS, MEDIA_TYPE_MANIFEST,
};
use nession_protocol::contracts::agent::v1::AgentMetadata;
use nession_protocol::contracts::session::v1::{
    ManagedImageGrant, ManagedImageObjectGrant, ManagedImageRole, MountLifecycle,
    SandboxImagePrepareIntent,
};
use serde_json::Map;
use tokio::net::TcpListener;
use tokio::sync::mpsc;

use super::TEST_AGENT_TOKEN;

const SERVER_TOKEN: &str = "server-token-5792";
const TEST_SESSION_NAME: &str = "sess-5792";
const TEST_SESSION_INSTANCE_ID: &str = "11111111-1111-4111-8111-111111111111";
const TEST_REPO: &str = "toolchain/jq";

#[cfg(test)]
mod helpers {
    use super::*;

    #[derive(Clone)]
    pub(super) struct MockServerState {
        pub(super) blobs: Arc<HashMap<String, Vec<u8>>>,
        pub(super) requests: Arc<Mutex<Vec<String>>>,
        pub(super) cmd_rx: Arc<tokio::sync::Mutex<mpsc::Receiver<String>>>,
        pub(super) resp_tx: mpsc::Sender<serde_json::Value>,
        pub(super) registered_tx: Arc<tokio::sync::Mutex<Option<tokio::sync::oneshot::Sender<()>>>>,
    }

    pub(super) struct ImageFixture {
        pub(super) manifest: RawDocument,
        pub(super) config: RawDocument,
        pub(super) layer: RawDocument,
    }

    impl ImageFixture {
        pub(super) fn new(payload: &[u8]) -> Self {
            let layer = RawDocument::from_bytes(payload.to_vec());
            let config = ImageConfig {
                created: None,
                author: None,
                architecture: "amd64".to_string(),
                os: "linux".to_string(),
                os_version: None,
                os_features: Some(vec!["erofs".to_string()]),
                variant: None,
                config: RuntimeConfig::default(),
                rootfs: RootFs {
                    fs_type: "layers".to_string(),
                    diff_ids: vec![layer.digest().to_string()],
                    extra: Map::new(),
                },
                history: Vec::new(),
                extra: Map::new(),
            };
            let config = RawDocument::from_bytes(to_bytes(&config).unwrap());
            let manifest = Manifest {
                schema_version: 2,
                media_type: Some(MEDIA_TYPE_MANIFEST.to_string()),
                config: Descriptor {
                    media_type: MEDIA_TYPE_CONFIG.to_string(),
                    digest: config.digest().to_string(),
                    size: config.size().unwrap(),
                    urls: None,
                    annotations: None,
                    platform: None,
                    artifact_type: None,
                    data: None,
                    extra: Map::new(),
                },
                layers: vec![Descriptor {
                    media_type: MEDIA_TYPE_EROFS.to_string(),
                    digest: layer.digest().to_string(),
                    size: layer.size().unwrap(),
                    urls: None,
                    annotations: None,
                    platform: None,
                    artifact_type: None,
                    data: None,
                    extra: Map::new(),
                }],
                subject: None,
                artifact_type: None,
                annotations: None,
                extra: Map::new(),
            };
            Self {
                manifest: RawDocument::from_bytes(to_bytes(&manifest).unwrap()),
                config,
                layer,
            }
        }

        pub(super) fn insert_into(&self, map: &mut HashMap<String, Vec<u8>>) {
            map.insert(
                format!("/v2/{TEST_REPO}/manifests/{}", self.manifest.digest()),
                self.manifest.bytes().to_vec(),
            );
            map.insert(
                format!("/v2/{TEST_REPO}/blobs/{}", self.config.digest()),
                self.config.bytes().to_vec(),
            );
            map.insert(
                format!("/v2/{TEST_REPO}/blobs/{}", self.layer.digest()),
                self.layer.bytes().to_vec(),
            );
        }

        pub(super) fn grant(&self, role: ManagedImageRole) -> ManagedImageGrant {
            let manifest_path = format!("/v2/{TEST_REPO}/manifests/{}", self.manifest.digest());
            ManagedImageGrant {
                role,
                digest: self.manifest.digest().to_string(),
                path: manifest_path.clone(),
                target: None,
                objects: vec![
                    ManagedImageObjectGrant {
                        digest: self.manifest.digest().to_string(),
                        media_type: MEDIA_TYPE_MANIFEST.to_string(),
                        size_bytes: self.manifest.size().unwrap(),
                        path: manifest_path,
                    },
                    ManagedImageObjectGrant {
                        digest: self.config.digest().to_string(),
                        media_type: MEDIA_TYPE_CONFIG.to_string(),
                        size_bytes: self.config.size().unwrap(),
                        path: format!("/v2/{TEST_REPO}/blobs/{}", self.config.digest()),
                    },
                    ManagedImageObjectGrant {
                        digest: self.layer.digest().to_string(),
                        media_type: MEDIA_TYPE_EROFS.to_string(),
                        size_bytes: self.layer.size().unwrap(),
                        path: format!("/v2/{TEST_REPO}/blobs/{}", self.layer.digest()),
                    },
                ],
                sources: Vec::new(),
            }
        }
    }

    fn check_bearer(headers: &HeaderMap) -> bool {
        headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v == format!("Bearer {SERVER_TOKEN}"))
    }

    async fn handle_v2_manifest(
        State(state): State<MockServerState>,
        AxumPath((ns, repo, digest)): AxumPath<(String, String, String)>,
        headers: HeaderMap,
    ) -> impl IntoResponse {
        if !check_bearer(&headers) {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        let path = format!("/v2/{ns}/{repo}/manifests/{digest}");
        state.requests.lock().unwrap().push(path.clone());
        match state.blobs.get(&path) {
            Some(bytes) => (
                StatusCode::OK,
                [
                    ("content-type", MEDIA_TYPE_MANIFEST),
                    ("accept-ranges", "bytes"),
                ],
                bytes.clone(),
            )
                .into_response(),
            None => StatusCode::NOT_FOUND.into_response(),
        }
    }

    async fn handle_v2_blob(
        State(state): State<MockServerState>,
        AxumPath((ns, repo, digest)): AxumPath<(String, String, String)>,
        headers: HeaderMap,
    ) -> impl IntoResponse {
        if !check_bearer(&headers) {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        let path = format!("/v2/{ns}/{repo}/blobs/{digest}");
        state.requests.lock().unwrap().push(path.clone());
        match state.blobs.get(&path) {
            Some(bytes) => (
                StatusCode::OK,
                [
                    ("content-type", "application/octet-stream"),
                    ("accept-ranges", "bytes"),
                ],
                bytes.clone(),
            )
                .into_response(),
            None => StatusCode::NOT_FOUND.into_response(),
        }
    }

    async fn handle_ws(
        ws: WebSocketUpgrade,
        State(state): State<MockServerState>,
    ) -> impl IntoResponse {
        ws.on_upgrade(move |socket| serve_ws(socket, state))
    }

    async fn serve_ws(socket: WebSocket, state: MockServerState) {
        let (mut sink, mut stream) = socket.split();
        let Some(Ok(AxumWsMessage::Text(reg_text))) = stream.next().await else {
            return;
        };
        let reg_json: serde_json::Value = serde_json::from_str(&reg_text).unwrap_or_default();
        if reg_json.get("msg_type").and_then(|v| v.as_str()) != Some("server.agent.register") {
            return;
        }
        let accept = serde_json::json!({
            "msg_type": "server.agent.register",
            "id": "reg-accept-5792",
            "timestamp": 1700000000,
            "payload": {
                "status": "accepted",
                "message": "ok"
            }
        });
        if sink
            .send(AxumWsMessage::Text(accept.to_string().into()))
            .await
            .is_err()
        {
            return;
        }
        if let Some(tx) = state.registered_tx.lock().await.take() {
            let _ = tx.send(());
        }

        let resp_tx = state.resp_tx.clone();
        let reader = tokio::spawn(async move {
            while let Some(Ok(msg)) = stream.next().await {
                if let AxumWsMessage::Text(text) = msg {
                    if let Ok(val) = serde_json::from_str::<serde_json::Value>(&text) {
                        if val.get("msg_type").and_then(|v| v.as_str())
                            == Some("server.agent.command-response")
                        {
                            let _ = resp_tx.send(val).await;
                        }
                    }
                }
            }
        });

        let mut cmd_rx = state.cmd_rx.lock().await;
        while let Some(cmd) = cmd_rx.recv().await {
            if sink.send(AxumWsMessage::Text(cmd.into())).await.is_err() {
                break;
            }
        }
        reader.abort();
    }

    fn test_metadata() -> AgentMetadata {
        AgentMetadata {
            tmux_version: "3.4".to_string(),
            os_version: std::env::consts::OS.to_string(),
            nession_version: "1.8.0".to_string(),
            image_tag: "test-5792".to_string(),
            architecture: std::env::consts::ARCH.to_string(),
            os: std::env::consts::OS.to_string(),
            variant: None,
        }
    }

    #[cfg(unix)]
    pub(super) fn install_fake_tmux(dir: &Path) -> TmuxCmd {
        let bin = dir.join("fake-tmux");
        let script = format!(
            "#!/bin/sh\n\
             if [ \"$1\" = \"-S\" ]; then shift 2; fi\n\
             if [ \"$1\" = \"-f\" ]; then shift 2; fi\n\
             cmd=\"$1\"\n\
             case \"$cmd\" in\n\
               list-sessions)\n\
                 echo \"{TEST_SESSION_NAME}|{TEST_SESSION_INSTANCE_ID}|||1700000000|1|0|80|24|/tmp|zsh\"\n\
                 exit 0\n\
                 ;;\n\
               show-options|show-option)\n\
                 echo \"{TEST_SESSION_INSTANCE_ID}\"\n\
                 exit 0\n\
                 ;;\n\
               *)\n\
                 exit 0\n\
                 ;;\n\
             esac\n"
        );
        crate::install_via_a_child(&bin, &script).expect("install fake tmux");
        TmuxCmd::new(
            bin.to_string_lossy().into_owned(),
            dir.join("tmux-5792.sock"),
        )
    }

    pub(super) async fn start_mock_ws_v2_server(
        blobs: HashMap<String, Vec<u8>>,
    ) -> (
        String,
        Arc<Mutex<Vec<String>>>,
        mpsc::Sender<String>,
        mpsc::Receiver<serde_json::Value>,
        tokio::sync::oneshot::Receiver<()>,
        tokio::task::JoinHandle<()>,
    ) {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let (cmd_tx, cmd_rx) = mpsc::channel(16);
        let (resp_tx, resp_rx) = mpsc::channel(16);
        let (reg_tx, reg_rx) = tokio::sync::oneshot::channel();
        let state = MockServerState {
            blobs: Arc::new(blobs),
            requests: Arc::clone(&requests),
            cmd_rx: Arc::new(tokio::sync::Mutex::new(cmd_rx)),
            resp_tx,
            registered_tx: Arc::new(tokio::sync::Mutex::new(Some(reg_tx))),
        };
        let app = Router::new()
            .route("/ws", get(handle_ws))
            .route(
                "/v2/{ns}/{repo}/manifests/{digest}",
                get(handle_v2_manifest),
            )
            .route("/v2/{ns}/{repo}/blobs/{digest}", get(handle_v2_blob))
            .with_state(state);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (
            format!("ws://{addr}/ws"),
            requests,
            cmd_tx,
            resp_rx,
            reg_rx,
            handle,
        )
    }

    pub(super) async fn open_test_cache(
        root: &Path,
        identity: &str,
        ca_path: Option<&Path>,
    ) -> Arc<ErofsCache> {
        let resolved = ResolvedErofsStorage {
            path: root.to_path_buf(),
            explicit: false,
        };
        Arc::new(
            open_resolved_with_ca(&resolved, identity, ca_path)
                .await
                .unwrap(),
        )
    }

    pub(super) fn build_server_client(
        ws_url: String,
        agent_id: &str,
        work_dir: &Path,
        tmux: Arc<SessionManager>,
    ) -> ServerClient {
        let registry = Arc::new(
            ExtensionRegistry::new(
                agent_id,
                Vec::new(),
                nession_agent::protocol::served_descriptors().expect("served descriptors"),
            )
            .expect("extension registry"),
        );
        ServerClient::new(
            ws_url,
            SERVER_TOKEN,
            agent_id,
            "host-5792",
            "127.0.0.1",
            0,
            None,
            vec![],
            None,
            test_metadata(),
            tmux,
            work_dir.to_string_lossy().into_owned(),
            Some(registry),
            nession_common::SecretString::new(TEST_AGENT_TOKEN),
            nession_agent::execution::mutation_scheduler(),
        )
    }

    pub(super) async fn wait_for_response(
        resp_rx: &mut mpsc::Receiver<serde_json::Value>,
        expected_request_id: &str,
    ) -> serde_json::Value {
        tokio::time::timeout(Duration::from_secs(10), async {
            while let Some(msg) = resp_rx.recv().await {
                if msg
                    .get("payload")
                    .and_then(|p| p.get("request_id"))
                    .and_then(|v| v.as_str())
                    == Some(expected_request_id)
                {
                    return msg;
                }
            }
            panic!("mock server closed before receiving response for {expected_request_id}");
        })
        .await
        .expect("timeout waiting for command response")
    }

    pub(super) fn generate_ca_and_leaf(
        san: &str,
    ) -> (
        rcgen::Certificate,
        rcgen::KeyPair,
        rcgen::Certificate,
        rcgen::KeyPair,
    ) {
        let ca_key = rcgen::KeyPair::generate().expect("generate test CA key");
        let mut ca_params = rcgen::CertificateParams::new(Vec::<String>::new()).expect("CA params");
        ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let ca = ca_params.self_signed(&ca_key).expect("self-sign CA");

        let leaf_key = rcgen::KeyPair::generate().expect("generate test leaf key");
        let mut leaf_params =
            rcgen::CertificateParams::new(vec![san.to_string()]).expect("leaf params");
        leaf_params
            .extended_key_usages
            .push(rcgen::ExtendedKeyUsagePurpose::ServerAuth);
        let leaf = leaf_params
            .signed_by(&leaf_key, &ca, &ca_key)
            .expect("sign leaf");
        (ca, ca_key, leaf, leaf_key)
    }

    pub(super) async fn start_tls_v2_server(
        leaf: &rcgen::Certificate,
        leaf_key: &rcgen::KeyPair,
        blobs: Arc<HashMap<String, Vec<u8>>>,
    ) -> (std::net::SocketAddr, tokio::task::JoinHandle<()>) {
        use rustls::pki_types::{CertificateDer, PrivateKeyDer};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let certs: Vec<CertificateDer<'static>> = vec![leaf.der().clone()];
        let key = PrivateKeyDer::Pkcs8(leaf_key.serialize_der().into());
        let server_config = tokio_rustls::rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(certs, key)
            .expect("TLS server config");
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server_config));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let handle = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let acceptor = acceptor.clone();
                let blobs = Arc::clone(&blobs);
                tokio::spawn(async move {
                    let Ok(mut tls) = acceptor.accept(stream).await else {
                        return;
                    };
                    let mut buf = vec![0_u8; 8192];
                    let Ok(n) = tls.read(&mut buf).await else {
                        return;
                    };
                    let Some(bytes) = buf.get(..n).filter(|b| !b.is_empty()) else {
                        return;
                    };
                    let req = String::from_utf8_lossy(bytes);
                    let first_line = req.lines().next().unwrap_or("");
                    let path = first_line.split_whitespace().nth(1).unwrap_or("");
                    let authorized = req.lines().any(|line| {
                        line.eq_ignore_ascii_case(&format!("authorization: Bearer {SERVER_TOKEN}"))
                    });
                    if !authorized {
                        let _ = tls
                            .write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                            .await;
                        let _ = tls.shutdown().await;
                        return;
                    }
                    if let Some(body) = blobs.get(path) {
                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = tls.write_all(header.as_bytes()).await;
                        let _ = tls.write_all(body).await;
                    } else {
                        let _ = tls
                            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                            .await;
                    }
                    let _ = tls.shutdown().await;
                });
            }
        });
        (addr, handle)
    }
}

use helpers::{
    build_server_client, generate_ca_and_leaf, install_fake_tmux, open_test_cache,
    start_mock_ws_v2_server, start_tls_v2_server, wait_for_response, ImageFixture,
};

#[cfg(unix)]
#[tokio::test]
async fn ws_server_url_prepares_image_via_v2_without_scheme_error() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = ImageFixture::new(b"jq-binary-erofs-payload-prepare-5792");
    let mut blobs = HashMap::new();
    fixture.insert_into(&mut blobs);
    let (ws_url, requests, cmd_tx, mut resp_rx, reg_rx, server_handle) =
        start_mock_ws_v2_server(blobs).await;

    let cache = open_test_cache(&dir.path().join("erofs"), "agent-prepare-5792", None).await;
    let mut cfg = AgentConfig::default();
    cfg.sandbox.state_dir = Some(dir.path().join("sandbox"));
    let sandbox = SandboxRuntime::from_config(&cfg, "agent-prepare-5792", Some(Arc::clone(&cache)));
    let tmux = Arc::new(
        SessionManager::new()
            .with_tmux(install_fake_tmux(dir.path()))
            .with_sandbox(sandbox)
            .with_server_url(ws_url.clone())
            .with_server_auth_token(SERVER_TOKEN),
    );
    let client = build_server_client(ws_url, "agent-prepare-5792", dir.path(), tmux);
    let (handle, _) = client.connect_and_run().await.expect("connect to mock ws");
    tokio::time::timeout(Duration::from_secs(5), reg_rx)
        .await
        .expect("agent registered timeout")
        .expect("agent registered");

    let grant = fixture.grant(ManagedImageRole::Toolchain);
    let req_id = "req-prepare-5792";
    let cmd = serde_json::json!({
        "msg_type": "agent.session.sandbox.image-prepare",
        "id": "msg-prepare-5792",
        "timestamp": 1700000001,
        "payload": {
            "request_id": req_id,
            "session_name": TEST_SESSION_NAME,
            "digest": fixture.manifest.digest(),
            "intent": SandboxImagePrepareIntent::Prepare,
            "grant": grant,
        }
    });
    cmd_tx.send(cmd.to_string()).await.unwrap();
    let resp = wait_for_response(&mut resp_rx, req_id).await;
    let payload = &resp["payload"];
    assert_eq!(payload["success"], true, "unexpected failure: {payload}");
    assert!(payload["error"].is_null(), "unexpected error: {payload}");
    assert_eq!(payload["observation"]["phase"], "verified");

    let recorded = requests.lock().unwrap().clone();
    assert_eq!(recorded.len(), 3, "expected 3 /v2/ fetches: {recorded:?}");
    assert_eq!(
        cache
            .observe_progress(fixture.manifest.digest())
            .await
            .phase,
        CachePhase::Verified
    );
    assert_eq!(
        cache.observe_progress(fixture.layer.digest()).await.phase,
        CachePhase::Verified
    );

    handle.shutdown().await.ok();
    server_handle.abort();
}

#[cfg(unix)]
#[tokio::test]
async fn ws_server_url_mounts_fetch_via_v2_without_scheme_error() {
    let dir = tempfile::tempdir().unwrap();
    let agent_fixture = ImageFixture::new(b"jq-agent-mount-5792");
    let sess_temp_fixture = ImageFixture::new(b"jq-session-temp-mount-5792");
    let sess_durable_fixture = ImageFixture::new(b"jq-session-durable-mount-5792");
    let mut blobs = HashMap::new();
    agent_fixture.insert_into(&mut blobs);
    sess_temp_fixture.insert_into(&mut blobs);
    sess_durable_fixture.insert_into(&mut blobs);

    let (ws_url, requests, cmd_tx, mut resp_rx, reg_rx, server_handle) =
        start_mock_ws_v2_server(blobs).await;

    let cache = open_test_cache(&dir.path().join("erofs"), "agent-mount-5792", None).await;
    let mount_paths = AgentMountPaths::from_root(dir.path().join("mounts"));

    #[cfg(target_os = "linux")]
    let image_mounts = {
        let erofsfuse = dir.path().join("stub-erofsfuse");
        super::install_via_a_child(
            &erofsfuse,
            "#!/bin/sh\necho 'stub-erofsfuse-invoked-after-v2-fetch' >&2\nexit 1\n",
        )
        .expect("install stub erofsfuse");
        let shared = nession_agent::session_image_mounts::open_shared_mount_manager_with_paths(
            &mount_paths,
            "agent-mount-5792",
            Some(cache.root()),
            &erofsfuse,
            Path::new("fusermount3"),
            Some(Arc::clone(&cache)),
        )
        .expect("open shared MountManager");
        SessionImageMountManager::new_with_paths(
            mount_paths,
            "agent-mount-5792".to_string(),
            Some(Arc::clone(&cache)),
            Some(shared),
            false,
        )
    };
    #[cfg(not(target_os = "linux"))]
    let image_mounts = SessionImageMountManager::new_with_paths(
        mount_paths,
        "agent-mount-5792".to_string(),
        Some(Arc::clone(&cache)),
        false,
    );

    let tmux = Arc::new(
        SessionManager::new()
            .with_tmux(install_fake_tmux(dir.path()))
            .with_image_mounts(image_mounts)
            .with_server_url(ws_url.clone())
            .with_server_auth_token(SERVER_TOKEN),
    );
    let client = build_server_client(ws_url, "agent-mount-5792", dir.path(), tmux);
    let (handle, _) = client.connect_and_run().await.expect("connect to mock ws");
    tokio::time::timeout(Duration::from_secs(5), reg_rx)
        .await
        .expect("agent registered timeout")
        .expect("agent registered");

    // 1. agent.image.mount
    let req_agent = "req-agent-mount-5792";
    cmd_tx
        .send(
            serde_json::json!({
                "msg_type": "agent.image.mount",
                "id": "msg-agent-mount-5792",
                "timestamp": 1700000002,
                "payload": {
                    "request_id": req_agent,
                    "client_request_id": "cli-agent-mount-5792",
                    "image_digest": agent_fixture.manifest.digest(),
                    "grant": agent_fixture.grant(ManagedImageRole::Toolchain),
                    "alias": "jq-agent",
                    "replace": false,
                    "lifecycle": MountLifecycle::Durable,
                }
            })
            .to_string(),
        )
        .await
        .unwrap();
    let resp_agent = wait_for_response(&mut resp_rx, req_agent).await;

    // 2. agent.session.image.mount (temporary -> mount_manual path)
    let req_sess_temp = "req-sess-temp-5792";
    cmd_tx
        .send(
            serde_json::json!({
                "msg_type": "agent.session.image.mount",
                "id": "msg-sess-temp-5792",
                "timestamp": 1700000003,
                "payload": {
                    "request_id": req_sess_temp,
                    "session_name": TEST_SESSION_NAME,
                    "expected_instance_id": TEST_SESSION_INSTANCE_ID,
                    "client_request_id": "cli-sess-temp-5792",
                    "image_digest": sess_temp_fixture.manifest.digest(),
                    "grant": sess_temp_fixture.grant(ManagedImageRole::Toolchain),
                    "alias": "jq-temp",
                    "replace": false,
                    "lifecycle": MountLifecycle::Temporary,
                    "activate_env": false,
                }
            })
            .to_string(),
        )
        .await
        .unwrap();
    let resp_sess_temp = wait_for_response(&mut resp_rx, req_sess_temp).await;

    // 3. agent.session.image.mount (durable -> direct mount_session_binding path)
    let req_sess_durable = "req-sess-durable-5792";
    cmd_tx
        .send(
            serde_json::json!({
                "msg_type": "agent.session.image.mount",
                "id": "msg-sess-durable-5792",
                "timestamp": 1700000004,
                "payload": {
                    "request_id": req_sess_durable,
                    "session_name": TEST_SESSION_NAME,
                    "expected_instance_id": TEST_SESSION_INSTANCE_ID,
                    "client_request_id": "cli-sess-durable-5792",
                    "image_digest": sess_durable_fixture.manifest.digest(),
                    "grant": sess_durable_fixture.grant(ManagedImageRole::Toolchain),
                    "alias": "jq-durable",
                    "replace": false,
                    "lifecycle": MountLifecycle::Durable,
                    "activate_env": false,
                }
            })
            .to_string(),
        )
        .await
        .unwrap();
    let resp_sess_durable = wait_for_response(&mut resp_rx, req_sess_durable).await;

    for (label, resp) in [
        ("agent.image.mount", &resp_agent),
        ("agent.session.image.mount(temp)", &resp_sess_temp),
        ("agent.session.image.mount(durable)", &resp_sess_durable),
    ] {
        let err = resp["payload"]["error"].as_str().unwrap_or("");
        assert!(
            !err.contains("image download grant must be an http(s) URL"),
            "{label} passed raw ws:// URL: {resp}"
        );
    }

    #[cfg(target_os = "linux")]
    {
        let recorded = requests.lock().unwrap().clone();
        assert_eq!(
            recorded.len(),
            9,
            "expected 9 authenticated /v2/ fetches across 3 mounts: {recorded:?}"
        );
        for (label, fixture, resp) in [
            ("agent.image.mount", &agent_fixture, &resp_agent),
            (
                "agent.session.image.mount(temp)",
                &sess_temp_fixture,
                &resp_sess_temp,
            ),
            (
                "agent.session.image.mount(durable)",
                &sess_durable_fixture,
                &resp_sess_durable,
            ),
        ] {
            assert_eq!(
                cache
                    .observe_progress(fixture.manifest.digest())
                    .await
                    .phase,
                CachePhase::Verified,
                "{label} did not fetch/verify manifest"
            );
            assert_eq!(
                cache.observe_progress(fixture.layer.digest()).await.phase,
                CachePhase::Verified,
                "{label} did not fetch/verify layer"
            );
            let err = resp["payload"]["error"].as_str().unwrap_or("");
            assert!(
                err.contains("stub-erofsfuse-invoked-after-v2-fetch"),
                "{label} did not reach stub erofsfuse after /v2/ fetch: {resp}"
            );
        }
    }

    #[cfg(not(target_os = "linux"))]
    {
        let _ = requests;
        for (label, resp) in [
            ("agent.image.mount", &resp_agent),
            ("agent.session.image.mount(temp)", &resp_sess_temp),
            ("agent.session.image.mount(durable)", &resp_sess_durable),
        ] {
            assert_eq!(
                resp["payload"]["error_kind"], "unsupported",
                "{label} should reach Linux-only unsupported after origin conversion: {resp}"
            );
        }
    }

    // Invalid scheme fails closed at the single canonical owner.
    assert!(ServerHttpOrigin::from_server_url("http://127.0.0.1:8080/ws").is_err());

    handle.shutdown().await.ok();
    server_handle.abort();
}

#[tokio::test]
async fn wss_custom_ca_honored_and_strictly_verified_for_v2_fetch() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = ImageFixture::new(b"jq-wss-custom-ca-payload-5792");
    let mut blob_map = HashMap::new();
    fixture.insert_into(&mut blob_map);
    let blobs = Arc::new(blob_map);

    let (ca, ca_key, valid_leaf, valid_key) = generate_ca_and_leaf("127.0.0.1");
    let (other_ca, _other_key, _other_leaf, _other_leaf_key) = generate_ca_and_leaf("127.0.0.1");

    let wrong_san_key = rcgen::KeyPair::generate().unwrap();
    let mut wrong_san_params =
        rcgen::CertificateParams::new(vec!["wrong.example.com".to_string()]).unwrap();
    wrong_san_params
        .extended_key_usages
        .push(rcgen::ExtendedKeyUsagePurpose::ServerAuth);
    let wrong_san_leaf = wrong_san_params
        .signed_by(&wrong_san_key, &ca, &ca_key)
        .unwrap();

    let ca_path = dir.path().join("ca.pem");
    std::fs::write(&ca_path, ca.pem()).unwrap();
    let other_ca_path = dir.path().join("other-ca.pem");
    std::fs::write(&other_ca_path, other_ca.pem()).unwrap();

    let (valid_addr, valid_handle) =
        start_tls_v2_server(&valid_leaf, &valid_key, Arc::clone(&blobs)).await;
    let (wrong_san_addr, wrong_san_handle) =
        start_tls_v2_server(&wrong_san_leaf, &wrong_san_key, blobs).await;

    let grant = fixture.grant(ManagedImageRole::Toolchain);
    let valid_origin =
        ServerHttpOrigin::from_server_url(&format!("wss://{valid_addr}/ws")).unwrap();
    assert_eq!(valid_origin.as_str(), format!("https://{valid_addr}"));
    let wrong_san_origin =
        ServerHttpOrigin::from_server_url(&format!("wss://{wrong_san_addr}/ws")).unwrap();

    // 1. Matching custom CA succeeds and verifies all 3 /v2/ objects.
    let trusted_cache =
        open_test_cache(&dir.path().join("trusted"), "agent-tls-ok", Some(&ca_path)).await;
    let resolved = resolve_grant_image(&trusted_cache, &grant, &valid_origin, SERVER_TOKEN)
        .await
        .expect("custom CA should authenticate /v2/ HTTPS fetch");
    assert_eq!(
        resolved.manifest_digest.as_deref(),
        Some(fixture.manifest.digest())
    );
    assert_eq!(resolved.layer_digest, fixture.layer.digest());

    // 2. Without custom CA, default roots reject the private CA.
    let default_roots_cache =
        open_test_cache(&dir.path().join("default-roots"), "agent-tls-no-ca", None).await;
    assert!(
        resolve_grant_image(&default_roots_cache, &grant, &valid_origin, SERVER_TOKEN)
            .await
            .is_err(),
        "default public roots must not trust the private CA"
    );

    // 3. Unrelated CA rejects the private server certificate.
    let wrong_ca_cache = open_test_cache(
        &dir.path().join("wrong-ca"),
        "agent-tls-wrong-ca",
        Some(&other_ca_path),
    )
    .await;
    assert!(
        resolve_grant_image(&wrong_ca_cache, &grant, &valid_origin, SERVER_TOKEN)
            .await
            .is_err(),
        "unrelated CA must not trust the server certificate"
    );

    // 4. Trusted CA with mismatched SAN must still fail hostname verification.
    let bad_san_cache = open_test_cache(
        &dir.path().join("bad-san"),
        "agent-tls-bad-san",
        Some(&ca_path),
    )
    .await;
    assert!(
        resolve_grant_image(&bad_san_cache, &grant, &wrong_san_origin, SERVER_TOKEN)
            .await
            .is_err(),
        "mismatched SAN must fail strict TLS hostname verification"
    );

    valid_handle.abort();
    wrong_san_handle.abort();
}
