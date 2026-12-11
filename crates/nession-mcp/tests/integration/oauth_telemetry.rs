#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

//! `#4505` SC-05: Isolated standalone MCP composition and OAuth integration
//! fixtures through the shared native `nession-telemetry` SDK (`nession.auth.oauth`).
//!
//! Proves:
//! - Standalone MCP config composition with `[telemetry]` disabled (default,
//!   zero external egress) and enabled (loopback OTLP + local snapshot).
//! - Real synthetic fixture approve/deny, `authorization_code` exchange,
//!   `refresh_token` rotation success, `invalid_grant`, and replay detection
//!   (each classified once; refresh event distinguishable from authorization_code).
//! - MCP bearer token verification telemetry.
//! - Zero credentials, codes, tokens, verifiers, state, cookies, raw headers,
//!   URLs, or arbitrary error text in captured OTLP metrics/logs.
//! - Disabled or stalled OTLP collector preserves exact OAuth and MCP responses.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use axum::body::Bytes as AxumBytes;
use axum::extract::State;
use axum::http::StatusCode as AxumStatusCode;
use axum::routing::post;
use axum::Router;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use bytes::Bytes;
use http::header::{AUTHORIZATION, CONTENT_TYPE, COOKIE, HOST, LOCATION, ORIGIN, SET_COOKIE};
use http::{Method, Request, StatusCode};
use http_body_util::{BodyExt, Full};
use nession_mcp::auth::{AccessTokenSigner, StaticRootLoginResolver};
use nession_mcp::backend::{UnavailableClusterBackend, UnavailableNodeBackend};
use nession_mcp::catalog::McpCatalog;
use nession_mcp::oauth::client::{
    validate_client_id_url, validate_client_metadata, ClientMetadata, ClientMetadataError,
    ClientMetadataFetcher, ValidatedClient,
};
use nession_mcp::oauth::state::{OAuthState, OAuthStateConfig};
use nession_mcp::oauth::telemetry::{
    oauth_scope_spec, OAuthTelemetry, METRIC_OAUTH_AUTHORIZATION_REQUESTS,
    METRIC_OAUTH_MCP_VERIFY_REQUESTS, METRIC_OAUTH_REFRESH_REPLAY, METRIC_OAUTH_TOKEN_DURATION,
    METRIC_OAUTH_TOKEN_REQUESTS, OAUTH_SCOPE_NAME,
};
use nession_mcp::oauth::types::{IssuerUri, OAuthServerConfig};
use nession_mcp::oauth::OAuthServer;
use nession_mcp::standalone::{StandaloneConfig, StandaloneHttpService};
use nession_mcp::{McpService, ServiceConfig};
use nession_protocol::TokenVerifier;
use nession_telemetry::{
    DeploymentEnvironment, SecretString, ServiceRole, ShutdownDisposition, SnapshotMetricData,
    SnapshotQuality, TelemetryRuntimeConfig,
};
use opentelemetry_proto::tonic::collector::logs::v1::ExportLogsServiceRequest;
use opentelemetry_proto::tonic::collector::metrics::v1::ExportMetricsServiceRequest;
use prost::Message as _;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;
use url::Url;

const INBOUND_TOKEN: &str = "sc05-root-inbound-secret-token";
const OTLP_SECRET: &str = "sc05-otlp-bearer-secret-token";
const ISSUER: &str = "https://mcp-nession.bestnathan.top";
const RESOURCE: &str = "https://mcp-nession.bestnathan.top/mcp";
const CLIENT_ID: &str = "https://chatgpt.com/oauth/client-metadata.json";
const REDIRECT_URI: &str = "https://chatgpt.com/connector_platform_oauth_redirect";
const PKCE_VERIFIER: &str = "sc05-dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk-verifier";
const CLIENT_STATE: &str = "sc05-opaque-client-state-secret-xyz";

struct StaticCimdFetcher {
    clients: HashMap<String, ClientMetadata>,
}

impl StaticCimdFetcher {
    fn chatgpt_fixture() -> Self {
        let mut clients = HashMap::new();
        clients.insert(
            CLIENT_ID.to_string(),
            ClientMetadata {
                client_id: CLIENT_ID.to_string(),
                client_name: Some("ChatGPT Fixture".to_string()),
                redirect_uris: vec![REDIRECT_URI.to_string()],
                grant_types: Some(vec![
                    "authorization_code".to_string(),
                    "refresh_token".to_string(),
                ]),
                response_types: Some(vec!["code".to_string()]),
                token_endpoint_auth_method: Some("none".to_string()),
                token_endpoint_auth_methods_supported: None,
            },
        );
        Self { clients }
    }
}

#[async_trait]
impl ClientMetadataFetcher for StaticCimdFetcher {
    async fn fetch_client(&self, client_id: &str) -> Result<ValidatedClient, ClientMetadataError> {
        let (_url, origin) = validate_client_id_url(client_id)?;
        let doc = self
            .clients
            .get(client_id)
            .cloned()
            .ok_or_else(|| ClientMetadataError::FetchFailed("unknown client".to_string()))?;
        validate_client_metadata(client_id, origin, doc)
    }
}

#[derive(Default)]
struct OtlpCapture {
    stalled: AtomicBool,
    log_events: Mutex<Vec<String>>,
    raw_payloads: Mutex<Vec<String>>,
}

async fn handle_metrics(State(state): State<Arc<OtlpCapture>>, body: AxumBytes) -> AxumStatusCode {
    if state.stalled.load(Ordering::SeqCst) {
        tokio::time::sleep(Duration::from_millis(200)).await;
        return AxumStatusCode::SERVICE_UNAVAILABLE;
    }
    if let Ok(req) = ExportMetricsServiceRequest::decode(body.as_ref()) {
        state.raw_payloads.lock().unwrap().push(format!("{req:?}"));
    }
    AxumStatusCode::OK
}

async fn handle_logs(State(state): State<Arc<OtlpCapture>>, body: AxumBytes) -> AxumStatusCode {
    if state.stalled.load(Ordering::SeqCst) {
        tokio::time::sleep(Duration::from_millis(200)).await;
        return AxumStatusCode::SERVICE_UNAVAILABLE;
    }
    if let Ok(req) = ExportLogsServiceRequest::decode(body.as_ref()) {
        for rl in &req.resource_logs {
            for sl in &rl.scope_logs {
                for lr in &sl.log_records {
                    state.log_events.lock().unwrap().push(lr.event_name.clone());
                }
            }
        }
        state.raw_payloads.lock().unwrap().push(format!("{req:?}"));
    }
    AxumStatusCode::OK
}

fn s256_challenge(verifier: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(hasher.finalize())
}

fn build_host(telemetry: OAuthTelemetry) -> Arc<StandaloneHttpService> {
    let issuer = IssuerUri::parse(ISSUER).expect("valid issuer");
    let resource = issuer
        .derive_embedded_resource("/mcp")
        .expect("valid resource");
    let oauth_config = OAuthServerConfig::new(
        issuer,
        resource,
        "/mcp",
        vec!["mcp-nession.bestnathan.top".to_string()],
        Vec::new(),
    );
    let verifier = TokenVerifier::new(INBOUND_TOKEN);
    let signer = AccessTokenSigner::generate_ephemeral().expect("signer");
    let oauth_server = OAuthServer::new(
        oauth_config,
        Arc::new(StaticRootLoginResolver::new(verifier)),
        Arc::new(StaticCimdFetcher::chatgpt_fixture()),
        signer,
        OAuthState::new(OAuthStateConfig::default()),
    )
    .with_telemetry(telemetry);
    let resource_authorizer = oauth_server.resource_authorizer();

    let service_config = ServiceConfig {
        allow_query_token: false,
        allowed_hosts: vec!["mcp-nession.bestnathan.top".to_string()],
        ..ServiceConfig::new(INBOUND_TOKEN)
    };
    let catalog = Arc::new(McpCatalog::baseline().expect("baseline catalog"));
    let cluster = Arc::new(UnavailableClusterBackend::new("test server"));
    let node = Arc::new(UnavailableNodeBackend::new("test agent"));
    let mcp = McpService::with_catalog_and_oauth(
        service_config,
        cluster,
        node,
        catalog,
        Some(resource_authorizer),
    )
    .expect("mcp service");
    Arc::new(StandaloneHttpService::new(
        Arc::new(mcp),
        Some(oauth_server),
    ))
}

async fn start_authorize(host: &StandaloneHttpService) -> (String, String, String) {
    let challenge = s256_challenge(PKCE_VERIFIER);
    let uri = format!(
        "/oauth/authorize?response_type=code&client_id={}&redirect_uri={}&code_challenge={}&code_challenge_method=S256&resource={}&scope=nession%3Amcp&state={}",
        urlencoding_minimal(CLIENT_ID),
        urlencoding_minimal(REDIRECT_URI),
        challenge,
        urlencoding_minimal(RESOURCE),
        CLIENT_STATE,
    );
    let req = Request::builder()
        .method(Method::GET)
        .uri(&uri)
        .header(HOST, "mcp-nession.bestnathan.top")
        .body(Full::new(Bytes::new()))
        .expect("get req");
    let resp = host.handle(req).await;
    assert_eq!(resp.status(), StatusCode::OK);

    let set_cookie = resp
        .headers()
        .get(SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .expect("CSRF Set-Cookie")
        .to_string();
    let cookie_pair = set_cookie
        .split(';')
        .next()
        .expect("cookie pair")
        .to_string();

    let body = resp.into_body().collect().await.expect("body").to_bytes();
    let html = std::str::from_utf8(&body).expect("utf8 html");
    let tx_id = extract_hidden_input(html, "transaction_id");
    let csrf = extract_hidden_input(html, "csrf_token");
    (tx_id, csrf, cookie_pair)
}

fn extract_hidden_input(html: &str, name: &str) -> String {
    let needle = format!("name=\"{name}\" value=\"");
    let start = html.find(&needle).expect("hidden input") + needle.len();
    let rest = &html[start..];
    let end = rest.find('"').expect("closing quote");
    rest[..end].to_string()
}

fn urlencoding_minimal(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn counter_sum(
    snap: &nession_telemetry::TelemetrySnapshot,
    name: &str,
    attrs: &[(&str, &str)],
) -> f64 {
    let Some(m) = snap.metrics.iter().find(|m| m.name == name) else {
        return 0.0;
    };
    match &m.data {
        SnapshotMetricData::Sum { points, .. } => points
            .iter()
            .filter(|p| {
                attrs
                    .iter()
                    .all(|(k, v)| p.attributes.iter().any(|(ak, av)| ak == k && av == v))
            })
            .map(|p| p.value)
            .sum(),
        other => panic!("expected sum counter for {name}, got {other:?}"),
    }
}

#[tokio::test]
async fn sc05_standalone_mcp_composition_disabled_and_enabled() {
    let tmp = tempfile::tempdir().expect("tempdir");

    // 1. Disabled by default: zero background tasks, zero network egress.
    let disabled_path = tmp.path().join("mcp-disabled.toml");
    std::fs::write(
        &disabled_path,
        r#"
[mcp]
listen_address = "127.0.0.1:0"
auth_token = "sc05-mcp-token"

[backend.server]
endpoint = "ws://127.0.0.1:19090/ws"
auth_token = "sc05-server-token"
"#,
    )
    .expect("write disabled config");
    let cfg = StandaloneConfig::load(&disabled_path).expect("load disabled config");
    assert!(!cfg.telemetry.enabled);
    let tel = cfg.init_telemetry().expect("init disabled telemetry");
    assert!(!tel.is_enabled());
    assert_eq!(tel.handle().snapshot().quality, SnapshotQuality::Disabled);
    assert_eq!(tel.shutdown().await, ShutdownDisposition::Disabled);

    // 2. Enabled with redacted auth + local snapshot.
    let enabled_path = tmp.path().join("mcp-enabled.toml");
    std::fs::write(
        &enabled_path,
        format!(
            r#"
[mcp]
listen_address = "127.0.0.1:0"
auth_token = "sc05-mcp-token"

[backend.server]
endpoint = "ws://127.0.0.1:19090/ws"
auth_token = "sc05-server-token"

[telemetry]
enabled = true
endpoint = "http://127.0.0.1:4318"
allow_insecure_loopback = true
auth_bearer_token = "{OTLP_SECRET}"
environment = "test"
shutdown_deadline_ms = 300
"#
        ),
    )
    .expect("write enabled config");
    let enabled_cfg = StandaloneConfig::load(&enabled_path).expect("load enabled config");
    let summary = serde_json::to_string(&enabled_cfg.telemetry.redacted_summary()).unwrap();
    assert!(!summary.contains(OTLP_SECRET));
    assert!(summary.contains("\"auth_configured\":true"));
    let tel = enabled_cfg
        .init_telemetry()
        .expect("init enabled telemetry");
    assert!(tel.is_enabled());
    let _ = tel.shutdown().await;
}

#[tokio::test]
async fn sc05_oauth_flows_bounded_telemetry_redaction_and_stalled_collector_isolation() {
    // Start isolated loopback OTLP receiver.
    let capture = Arc::new(OtlpCapture::default());
    let app = Router::new()
        .route("/v1/metrics", post(handle_metrics))
        .route("/v1/logs", post(handle_logs))
        .with_state(Arc::clone(&capture));
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind OTLP");
    let otlp_addr = listener.local_addr().expect("otlp addr");
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let cfg = TelemetryRuntimeConfig {
        enabled: true,
        endpoint: Some(format!("http://{otlp_addr}")),
        allow_insecure_loopback: true,
        auth_bearer_token: Some(SecretString::new(OTLP_SECRET)),
        environment: DeploymentEnvironment::Test,
        local_snapshot: true,
        export_interval_ms: Some(150),
        export_timeout_ms: Some(100),
        queue_capacity: Some(32),
        max_retries: Some(0),
        shutdown_deadline_ms: Some(600),
        ..Default::default()
    };
    let telemetry = cfg
        .build(
            ServiceRole::Mcp,
            env!("CARGO_PKG_VERSION"),
            None,
            vec![oauth_scope_spec()],
        )
        .expect("build Telemetry");
    let oauth_tel = OAuthTelemetry::from_telemetry(&telemetry).expect("OAuthTelemetry");
    let host = build_host(oauth_tel);

    // 1. Authorize DENY (cancel) flow.
    let (deny_tx, deny_csrf, deny_cookie) = start_authorize(&host).await;
    let deny_body = format!("transaction_id={deny_tx}&csrf_token={deny_csrf}&action=cancel");
    let deny_req = Request::builder()
        .method(Method::POST)
        .uri("/oauth/authorize")
        .header(HOST, "mcp-nession.bestnathan.top")
        .header(ORIGIN, ISSUER)
        .header("sec-fetch-site", "same-origin")
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header(COOKIE, &deny_cookie)
        .body(Full::new(Bytes::from(deny_body)))
        .expect("deny req");
    let deny_resp = host.handle(deny_req).await;
    assert_eq!(deny_resp.status(), StatusCode::SEE_OTHER);
    assert!(deny_resp
        .headers()
        .get(LOCATION)
        .unwrap()
        .to_str()
        .unwrap()
        .contains("error=access_denied"));

    // 2. Authorize APPROVE flow.
    let (tx_id, csrf, cookie_pair) = start_authorize(&host).await;
    let approve_body =
        format!("transaction_id={tx_id}&csrf_token={csrf}&action=approve&token={INBOUND_TOKEN}");
    let approve_req = Request::builder()
        .method(Method::POST)
        .uri("/oauth/authorize")
        .header(HOST, "mcp-nession.bestnathan.top")
        .header(ORIGIN, ISSUER)
        .header("sec-fetch-site", "same-origin")
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header(COOKIE, &cookie_pair)
        .body(Full::new(Bytes::from(approve_body)))
        .expect("approve req");
    let approve_resp = host.handle(approve_req).await;
    assert_eq!(approve_resp.status(), StatusCode::SEE_OTHER);
    let redirect_loc = approve_resp
        .headers()
        .get(LOCATION)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    let parsed_loc = Url::parse(&redirect_loc).expect("redirect url");
    let auth_code = parsed_loc
        .query_pairs()
        .find(|(k, _)| k == "code")
        .map(|(_, v)| v.into_owned())
        .expect("auth code in redirect");

    // 3. Token exchange (authorization_code -> success).
    let exchange_body = format!(
        "grant_type=authorization_code&code={}&client_id={}&redirect_uri={}&code_verifier={}&resource={}",
        urlencoding_minimal(&auth_code),
        urlencoding_minimal(CLIENT_ID),
        urlencoding_minimal(REDIRECT_URI),
        PKCE_VERIFIER,
        urlencoding_minimal(RESOURCE),
    );
    let exchange_req = Request::builder()
        .method(Method::POST)
        .uri("/oauth/token")
        .header(HOST, "mcp-nession.bestnathan.top")
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Full::new(Bytes::from(exchange_body)))
        .expect("exchange req");
    let exchange_resp = host.handle(exchange_req).await;
    assert_eq!(exchange_resp.status(), StatusCode::OK);
    let exchange_json: Value = serde_json::from_slice(
        &exchange_resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes(),
    )
    .expect("token json");
    let access_token_1 = exchange_json["access_token"].as_str().unwrap().to_string();
    let refresh_token_1 = exchange_json["refresh_token"].as_str().unwrap().to_string();

    // 4. Refresh rotation (refresh_token -> success).
    let refresh_body = format!(
        "grant_type=refresh_token&refresh_token={}&client_id={}&resource={}",
        urlencoding_minimal(&refresh_token_1),
        urlencoding_minimal(CLIENT_ID),
        urlencoding_minimal(RESOURCE),
    );
    let refresh_req = Request::builder()
        .method(Method::POST)
        .uri("/oauth/token")
        .header(HOST, "mcp-nession.bestnathan.top")
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Full::new(Bytes::from(refresh_body.clone())))
        .expect("refresh req");
    let refresh_resp = host.handle(refresh_req).await;
    assert_eq!(refresh_resp.status(), StatusCode::OK);
    let refresh_json: Value =
        serde_json::from_slice(&refresh_resp.into_body().collect().await.unwrap().to_bytes())
            .expect("refresh json");
    let access_token_2 = refresh_json["access_token"].as_str().unwrap().to_string();
    let refresh_token_2 = refresh_json["refresh_token"].as_str().unwrap().to_string();

    // 5. Refresh REPLAY with refresh_token_1 (must classify once as refresh_replay).
    let replay_req = Request::builder()
        .method(Method::POST)
        .uri("/oauth/token")
        .header(HOST, "mcp-nession.bestnathan.top")
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Full::new(Bytes::from(refresh_body)))
        .expect("replay req");
    let replay_resp = host.handle(replay_req).await;
    assert_eq!(replay_resp.status(), StatusCode::BAD_REQUEST);

    // 6. Invalid refresh token (unknown/revoked -> invalid_grant, NOT replay).
    let invalid_body = "grant_type=refresh_token&refresh_token=nrt_completely_unknown_token";
    let invalid_req = Request::builder()
        .method(Method::POST)
        .uri("/oauth/token")
        .header(HOST, "mcp-nession.bestnathan.top")
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Full::new(Bytes::from(invalid_body)))
        .expect("invalid grant req");
    let invalid_resp = host.handle(invalid_req).await;
    assert_eq!(invalid_resp.status(), StatusCode::BAD_REQUEST);

    // 7. MCP bearer verification: valid minted JWT vs invalid bearer token.
    let mcp_ok_req = Request::builder()
        .method(Method::POST)
        .uri("/mcp")
        .header(HOST, "mcp-nession.bestnathan.top")
        .header(AUTHORIZATION, format!("Bearer {access_token_2}"))
        .header(CONTENT_TYPE, "application/json")
        .header("accept", "application/json, text/event-stream")
        .body(Full::new(Bytes::from(
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}"#,
        )))
        .expect("mcp ok req");
    let mcp_ok_resp = host.handle(mcp_ok_req).await;
    assert_ne!(mcp_ok_resp.status(), StatusCode::UNAUTHORIZED);

    let mcp_bad_req = Request::builder()
        .method(Method::POST)
        .uri("/mcp")
        .header(HOST, "mcp-nession.bestnathan.top")
        .header(AUTHORIZATION, "Bearer invalid-secret-jwt-should-not-leak")
        .header(CONTENT_TYPE, "application/json")
        .body(Full::new(Bytes::from(
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}"#,
        )))
        .expect("mcp bad req");
    let mcp_bad_resp = host.handle(mcp_bad_req).await;
    assert_eq!(mcp_bad_resp.status(), StatusCode::UNAUTHORIZED);

    // 8. Stall OTLP collector and prove OAuth/MCP responses remain fast and correct!
    capture.stalled.store(true, Ordering::SeqCst);
    let stall_start = Instant::now();
    let stalled_req = Request::builder()
        .method(Method::POST)
        .uri("/oauth/token")
        .header(HOST, "mcp-nession.bestnathan.top")
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Full::new(Bytes::from("grant_type=client_credentials")))
        .expect("unsupported grant req");
    let stalled_resp = host.handle(stalled_req).await;
    assert_eq!(stalled_resp.status(), StatusCode::BAD_REQUEST);
    assert!(
        stall_start.elapsed() < Duration::from_millis(200),
        "stalled collector must never delay OAuth responses"
    );
    capture.stalled.store(false, Ordering::SeqCst);

    // 9. Disabled telemetry preserves identical OAuth & MCP behavior.
    let disabled_host = build_host(OAuthTelemetry::disabled());
    let (d_tx, d_csrf, d_cookie) = start_authorize(&disabled_host).await;
    let d_approve = Request::builder()
        .method(Method::POST)
        .uri("/oauth/authorize")
        .header(HOST, "mcp-nession.bestnathan.top")
        .header(ORIGIN, ISSUER)
        .header("sec-fetch-site", "same-origin")
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header(COOKIE, &d_cookie)
        .body(Full::new(Bytes::from(format!(
            "transaction_id={d_tx}&csrf_token={d_csrf}&action=approve&token={INBOUND_TOKEN}"
        ))))
        .expect("disabled approve req");
    let d_resp = disabled_host.handle(d_approve).await;
    assert_eq!(d_resp.status(), StatusCode::SEE_OTHER);

    // 10. Verify exact bounded metric counts & units in local snapshot.
    tokio::time::sleep(Duration::from_millis(120)).await;
    let snap = telemetry.snapshot();
    assert_eq!(snap.quality, SnapshotQuality::Available);

    assert_eq!(
        counter_sum(
            &snap,
            METRIC_OAUTH_AUTHORIZATION_REQUESTS,
            &[
                ("operation", "authorize_post"),
                ("result", "approved"),
                ("error_class", "none"),
                ("client_family", "chatgpt"),
            ]
        ),
        1.0
    );
    assert_eq!(
        counter_sum(
            &snap,
            METRIC_OAUTH_AUTHORIZATION_REQUESTS,
            &[
                ("operation", "authorize_post"),
                ("result", "denied"),
                ("error_class", "none"),
                ("client_family", "chatgpt"),
            ]
        ),
        1.0
    );
    assert_eq!(
        counter_sum(
            &snap,
            METRIC_OAUTH_TOKEN_REQUESTS,
            &[
                ("grant_type", "authorization_code"),
                ("result", "success"),
                ("error_class", "none"),
                ("client_family", "chatgpt"),
            ]
        ),
        1.0
    );
    assert_eq!(
        counter_sum(
            &snap,
            METRIC_OAUTH_TOKEN_REQUESTS,
            &[
                ("grant_type", "refresh_token"),
                ("result", "success"),
                ("error_class", "none"),
                ("client_family", "chatgpt"),
            ]
        ),
        1.0
    );
    assert_eq!(
        counter_sum(
            &snap,
            METRIC_OAUTH_TOKEN_REQUESTS,
            &[
                ("grant_type", "refresh_token"),
                ("result", "error"),
                ("error_class", "refresh_replay"),
            ]
        ),
        1.0
    );
    assert_eq!(
        counter_sum(
            &snap,
            METRIC_OAUTH_TOKEN_REQUESTS,
            &[
                ("grant_type", "refresh_token"),
                ("result", "error"),
                ("error_class", "invalid_grant"),
            ]
        ),
        1.0
    );
    assert_eq!(
        counter_sum(&snap, METRIC_OAUTH_REFRESH_REPLAY, &[]),
        1.0,
        "refresh replay must be counted exactly once"
    );
    assert_eq!(
        counter_sum(
            &snap,
            METRIC_OAUTH_MCP_VERIFY_REQUESTS,
            &[("result", "success"), ("error_class", "none")]
        ),
        1.0
    );
    assert_eq!(
        counter_sum(
            &snap,
            METRIC_OAUTH_MCP_VERIFY_REQUESTS,
            &[("result", "error"), ("error_class", "invalid_token")]
        ),
        1.0
    );

    // Verify units and scope ownership.
    for m in &snap.metrics {
        assert_eq!(m.scope, OAUTH_SCOPE_NAME);
        if m.name == METRIC_OAUTH_TOKEN_DURATION {
            assert_eq!(m.unit, "s");
        } else {
            assert_eq!(m.unit, "1");
        }
    }

    // Flush OTLP and verify distinct structured log events + zero secret leakage!
    let _ = telemetry.shutdown(Duration::from_secs(2)).await;
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if capture.log_events.lock().unwrap().len() >= 6 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let events = capture.log_events.lock().unwrap().clone();
    assert!(
        events.iter().any(|e| e == "oauth.authorization.completed"),
        "expected oauth.authorization.completed event, got {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|e| e == "oauth.token.authorization_code.completed"),
        "expected oauth.token.authorization_code.completed event, got {events:?}"
    );
    assert!(
        events.iter().any(|e| e == "oauth.token.refresh.completed"),
        "expected distinguishable oauth.token.refresh.completed event, got {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|e| e == "oauth.token.refresh.replay_detected"),
        "expected oauth.token.refresh.replay_detected event, got {events:?}"
    );
    assert!(
        events.iter().any(|e| e == "oauth.mcp_verify.completed"),
        "expected oauth.mcp_verify.completed event, got {events:?}"
    );

    // Exhaustive redaction check across ALL captured OTLP metrics and logs.
    let forbidden = [
        INBOUND_TOKEN,
        OTLP_SECRET,
        &auth_code,
        PKCE_VERIFIER,
        CLIENT_STATE,
        &csrf,
        &deny_csrf,
        &access_token_1,
        &access_token_2,
        &refresh_token_1,
        &refresh_token_2,
        CLIENT_ID,
        REDIRECT_URI,
        "invalid-secret-jwt-should-not-leak",
    ];
    for payload in capture.raw_payloads.lock().unwrap().iter() {
        for secret in &forbidden {
            assert!(
                !payload.contains(secret),
                "sensitive material `{secret}` leaked into OTLP telemetry payload"
            );
        }
    }

    server_task.abort();
}
