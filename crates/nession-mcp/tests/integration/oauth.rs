#![allow(clippy::expect_used, clippy::indexing_slicing)]

//! Integration and security fixtures for embedded Standalone MCP OAuth (`#5095`).
//!
//! Proves SC-01 through SC-04:
//! - SC-01: `[mcp.oauth]` config validation, disabled-mode regression, separate
//!   `IssuerUri`/`ResourceUri` modeling, zero persistent state.
//! - SC-02: root-only identity resolution, independent HS256 `at+jwt` issuance,
//!   zero credential leakage, non-escalation, access/refresh/code type
//!   separation, legacy static bearer and query-token compatibility.
//! - SC-03: RFC 9728 / RFC 8414 / RFC 9207 discovery, CIMD validation & SSRF
//!   IP blocking, PKCE S256, exact redirects, CSRF & same-origin checks,
//!   bounded state, one-time code exchange, JWT algorithm/claim/environment
//!   validation, and legacy MCP session identity binding.
//! - SC-04: Refresh rotation, replay family revocation, concurrent atomic code
//!   and refresh consumption, stateless access verification without store lookup,
//!   restart invalidation of all OAuth state/tokens while static auth remains
//!   valid, and secret-free debug formatting.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use bytes::Bytes;
use http::header::{AUTHORIZATION, CONTENT_TYPE, COOKIE, HOST, LOCATION, ORIGIN, SET_COOKIE};
use http::{Method, Request, StatusCode};
use http_body_util::{BodyExt, Full};
use nession_mcp::auth::{
    authorize_mcp_access, AccessAuthOutcome, AccessTokenClaims, AccessTokenSigner, AuthMethod,
    LoginCredentialResolver, PermissionSet, PolicyDecision, PrincipalId, PrincipalKind,
    RequestAuthorizer, StaticRootLoginResolver, SCOPE_MCP,
};
use nession_mcp::backend::{UnavailableClusterBackend, UnavailableNodeBackend};
use nession_mcp::catalog::McpCatalog;
use nession_mcp::oauth::client::{
    is_public_ip, validate_client_id_url, validate_client_metadata, ClientMetadata,
    ClientMetadataError, ClientMetadataFetcher, ValidatedClient,
};
use nession_mcp::oauth::state::{
    OAuthState, OAuthStateConfig, AUTH_CODE_PREFIX, REFRESH_TOKEN_PREFIX,
};
use nession_mcp::oauth::types::{IssuerUri, OAuthServerConfig, ResourceUri};
use nession_mcp::oauth::OAuthServer;
use nession_mcp::standalone::{StandaloneConfig, StandaloneHttpService};
use nession_mcp::{McpService, ServiceConfig};
use nession_protocol::TokenVerifier;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use url::Url;

const INBOUND_TOKEN: &str = "root-inbound-secret-token-5095";
const BACKEND_SERVER_TOKEN: &str = "backend-server-secret-never-for-oauth";
const ISSUER: &str = "https://mcp-nession.bestnathan.top";
const RESOURCE: &str = "https://mcp-nession.bestnathan.top/mcp";
const CLIENT_ID: &str = "https://chatgpt.com/oauth/client-metadata.json";
const REDIRECT_URI: &str = "https://chatgpt.com/connector_platform_oauth_redirect";
const PKCE_VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk-valid-verifier";

struct MockCimdFetcher {
    clients: HashMap<String, ClientMetadata>,
}

impl MockCimdFetcher {
    fn with_default_client() -> Self {
        let mut clients = HashMap::new();
        clients.insert(
            CLIENT_ID.to_string(),
            ClientMetadata {
                client_id: CLIENT_ID.to_string(),
                client_name: Some("ChatGPT <script>alert(1)</script>".to_string()),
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
impl ClientMetadataFetcher for MockCimdFetcher {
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

fn s256_challenge(verifier: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(hasher.finalize())
}

fn build_oauth_host(
    allow_query_token: bool,
    state_config: OAuthStateConfig,
) -> (Arc<StandaloneHttpService>, AccessTokenSigner) {
    build_oauth_host_with_fetcher(
        allow_query_token,
        state_config,
        MockCimdFetcher::with_default_client(),
    )
}

fn build_oauth_host_with_fetcher(
    allow_query_token: bool,
    state_config: OAuthStateConfig,
    fetcher: MockCimdFetcher,
) -> (Arc<StandaloneHttpService>, AccessTokenSigner) {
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
    let signer = AccessTokenSigner::generate_ephemeral().expect("ephemeral signer");
    let oauth_server = OAuthServer::new(
        oauth_config,
        Arc::new(StaticRootLoginResolver::new(verifier)),
        Arc::new(fetcher),
        signer.clone(),
        OAuthState::new(state_config),
    );
    let resource_authorizer = oauth_server.resource_authorizer();

    let service_config = ServiceConfig {
        allow_query_token,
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
    (
        Arc::new(StandaloneHttpService::new(
            Arc::new(mcp),
            Some(oauth_server),
        )),
        signer,
    )
}

fn empty_req(method: Method, uri: &str) -> Request<Full<Bytes>> {
    Request::builder()
        .method(method)
        .uri(uri)
        .header(HOST, "mcp-nession.bestnathan.top")
        .body(Full::new(Bytes::new()))
        .expect("request")
}

async fn body_text(
    response: http::Response<http_body_util::combinators::BoxBody<Bytes, std::convert::Infallible>>,
) -> String {
    let collected = response
        .into_body()
        .collect()
        .await
        .expect("collect body")
        .to_bytes();
    String::from_utf8(collected.to_vec()).expect("utf8 body")
}

fn extract_hidden_input(html: &str, name: &str) -> String {
    let marker = format!("name=\"{name}\" value=\"");
    let start = html.find(&marker).expect("hidden input marker") + marker.len();
    let rest = &html[start..];
    let end = rest.find('"').expect("closing quote");
    rest[..end].to_string()
}

fn extract_csrf_cookie(
    response: &http::Response<
        http_body_util::combinators::BoxBody<Bytes, std::convert::Infallible>,
    >,
) -> String {
    let set_cookie = response
        .headers()
        .get(SET_COOKIE)
        .expect("Set-Cookie header")
        .to_str()
        .expect("utf8 header");
    assert!(set_cookie.contains("HttpOnly"));
    assert!(set_cookie.contains("Secure"));
    assert!(set_cookie.contains("SameSite=Strict"));
    let pair = set_cookie.split(';').next().expect("cookie pair");
    pair.to_string()
}

/// Helper: complete GET + POST authorize and return `(code, state)`.
async fn run_authorize_flow(host: &StandaloneHttpService, state_param: &str) -> (String, String) {
    let challenge = s256_challenge(PKCE_VERIFIER);
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("response_type", "code")
        .append_pair("client_id", CLIENT_ID)
        .append_pair("redirect_uri", REDIRECT_URI)
        .append_pair("scope", SCOPE_MCP)
        .append_pair("resource", RESOURCE)
        .append_pair("state", state_param)
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256")
        .finish();

    let get_resp = host
        .handle(empty_req(Method::GET, &format!("/oauth/authorize?{query}")))
        .await;
    assert_eq!(get_resp.status(), StatusCode::OK);
    let cookie = extract_csrf_cookie(&get_resp);
    let html = body_text(get_resp).await;
    let tx_id = extract_hidden_input(&html, "transaction_id");
    let csrf = extract_hidden_input(&html, "csrf_token");

    let form = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("transaction_id", &tx_id)
        .append_pair("csrf_token", &csrf)
        .append_pair("action", "approve")
        .append_pair("token", INBOUND_TOKEN)
        .finish();

    let post_req = Request::builder()
        .method(Method::POST)
        .uri("/oauth/authorize")
        .header(HOST, "mcp-nession.bestnathan.top")
        .header(ORIGIN, ISSUER)
        .header("sec-fetch-site", "same-origin")
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header(COOKIE, cookie)
        .body(Full::new(Bytes::from(form)))
        .expect("post request");

    let post_resp = host.handle(post_req).await;
    assert_eq!(post_resp.status(), StatusCode::SEE_OTHER);
    let location = post_resp
        .headers()
        .get(LOCATION)
        .expect("Location")
        .to_str()
        .expect("utf8 location");
    let parsed = Url::parse(location).expect("redirect url");
    assert!(location.starts_with(REDIRECT_URI));
    let params: HashMap<String, String> = parsed.query_pairs().into_owned().collect();
    assert_eq!(params.get("iss").map(String::as_str), Some(ISSUER));
    assert_eq!(params.get("state").map(String::as_str), Some(state_param));
    let code = params.get("code").expect("code").clone();
    assert!(code.starts_with(AUTH_CODE_PREFIX));
    assert!(!location.contains(INBOUND_TOKEN));
    (code, state_param.to_string())
}

async fn exchange_code(host: &StandaloneHttpService, code: &str) -> (StatusCode, Value) {
    let form = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("grant_type", "authorization_code")
        .append_pair("code", code)
        .append_pair("client_id", CLIENT_ID)
        .append_pair("redirect_uri", REDIRECT_URI)
        .append_pair("resource", RESOURCE)
        .append_pair("code_verifier", PKCE_VERIFIER)
        .finish();
    let req = Request::builder()
        .method(Method::POST)
        .uri("/oauth/token")
        .header(HOST, "mcp-nession.bestnathan.top")
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Full::new(Bytes::from(form)))
        .expect("token request");
    let resp = host.handle(req).await;
    let status = resp.status();
    let text = body_text(resp).await;
    let json: Value = serde_json::from_str(&text).expect("json body");
    (status, json)
}

#[test]
fn sc01_config_validation_and_separate_issuer_resource() {
    // Disabled by default.
    let disabled_toml = r#"
[mcp]
listen_address = "127.0.0.1:9090"
auth_token = "inbound-token"

[backend.server]
endpoint = "wss://nession.example.com/ws"
auth_token = "server-token"
"#;
    let config: StandaloneConfig = toml::from_str(disabled_toml).expect("parse");
    assert!(!config.mcp.oauth.enabled);
    config.validate().expect("disabled mode valid");
    assert!(config.oauth_server_config().expect("ok").is_none());

    // Enabled without endpoint fails closed.
    let missing_endpoint = format!("{disabled_toml}\n[mcp.oauth]\nenabled = true\n");
    let config: StandaloneConfig = toml::from_str(&missing_endpoint).expect("parse");
    assert!(config.validate().is_err());

    // Invalid endpoints fail closed.
    for bad in [
        "http://mcp-nession.bestnathan.top",
        "https://mcp-nession.bestnathan.top/",
        "https://mcp-nession.bestnathan.top/mcp",
        "https://user:pass@mcp-nession.bestnathan.top",
        "https://mcp-nession.bestnathan.top?a=1",
        "https://mcp-nession.bestnathan.top#frag",
        "https://MCP-NESSION.BESTNATHAN.TOP",
        "https://mcp-nession.bestnathan.top:443",
    ] {
        assert!(
            IssuerUri::parse(bad).is_err(),
            "endpoint should be rejected: {bad}"
        );
    }

    // Valid canonical HTTPS origin-only endpoint derives distinct IssuerUri and ResourceUri.
    let valid_toml =
        format!("{disabled_toml}\n[mcp.oauth]\nenabled = true\nendpoint = \"{ISSUER}\"\n");
    let config: StandaloneConfig = toml::from_str(&valid_toml).expect("parse");
    config.validate().expect("valid oauth config");
    let oauth = config
        .oauth_server_config()
        .expect("ok")
        .expect("oauth enabled");
    assert_eq!(oauth.issuer.as_str(), ISSUER);
    assert_eq!(oauth.resource.as_str(), RESOURCE);
    assert_ne!(oauth.issuer.as_str(), oauth.resource.as_str());
    assert_eq!(
        oauth.paths.protected_resource_metadata,
        "/.well-known/oauth-protected-resource/mcp"
    );

    // Independently constructed ResourceUri works for future split-host architecture.
    let independent = ResourceUri::parse("https://api.other-host.example/mcp").expect("valid");
    assert_eq!(independent.as_str(), "https://api.other-host.example/mcp");
}

#[tokio::test]
async fn sc01_disabled_mode_regression_exposes_no_oauth_routes() {
    let service_config = ServiceConfig::new(INBOUND_TOKEN);
    let catalog = Arc::new(McpCatalog::baseline().expect("baseline"));
    let mcp = McpService::with_catalog(
        service_config,
        Arc::new(UnavailableClusterBackend::new("no server")),
        Arc::new(UnavailableNodeBackend::new("no agent")),
        catalog,
    )
    .expect("mcp");
    let host = StandaloneHttpService::new(Arc::new(mcp), None);
    assert!(!host.oauth_enabled());

    for path in [
        "/.well-known/oauth-protected-resource/mcp",
        "/.well-known/oauth-protected-resource",
        "/.well-known/oauth-authorization-server",
        "/oauth/authorize",
        "/oauth/token",
    ] {
        let resp = host.handle(empty_req(Method::GET, path)).await;
        assert_eq!(resp.status(), StatusCode::NOT_FOUND, "path {path}");
    }

    let unauth = host.handle(empty_req(Method::POST, "/mcp")).await;
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        unauth
            .headers()
            .get("WWW-Authenticate")
            .and_then(|v| v.to_str().ok()),
        Some("Bearer")
    );
}

#[tokio::test]
async fn sc02_login_identity_credential_separation_and_legacy_compat() {
    let (host, _signer) = build_oauth_host(true, OAuthStateConfig::default());

    // 1. Complete OAuth flow and verify login page security & HTML escaping.
    let challenge = s256_challenge(PKCE_VERIFIER);
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("response_type", "code")
        .append_pair("client_id", CLIENT_ID)
        .append_pair("redirect_uri", REDIRECT_URI)
        .append_pair("scope", SCOPE_MCP)
        .append_pair("resource", RESOURCE)
        .append_pair("state", "st-sc02")
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256")
        .finish();
    let get_resp = host
        .handle(empty_req(Method::GET, &format!("/oauth/authorize?{query}")))
        .await;
    assert_eq!(get_resp.status(), StatusCode::OK);
    assert!(get_resp
        .headers()
        .get("content-security-policy")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .contains("frame-ancestors 'none'"));
    assert_eq!(
        get_resp
            .headers()
            .get("cache-control")
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    assert_eq!(
        get_resp
            .headers()
            .get("referrer-policy")
            .and_then(|v| v.to_str().ok()),
        Some("same-origin")
    );
    let html = body_text(get_resp).await;
    assert!(html.contains("https://chatgpt.com"));
    assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
    assert!(!html.contains("<script>alert(1)</script>"));
    assert!(html.contains("admin-equivalent"));

    let (code, _) = run_authorize_flow(&host, "st-sc02-ok").await;
    let (status, tokens) = exchange_code(&host, &code).await;
    assert_eq!(status, StatusCode::OK);
    let access_token = tokens["access_token"].as_str().expect("access_token");
    let refresh_token = tokens["refresh_token"].as_str().expect("refresh_token");

    // 2. Access JWT is independent of raw login credential and never contains it.
    assert_ne!(access_token, INBOUND_TOKEN);
    assert!(!access_token.contains(INBOUND_TOKEN));
    let payload_b64 = access_token.split('.').nth(1).expect("jwt payload");
    let payload_str =
        String::from_utf8(URL_SAFE_NO_PAD.decode(payload_b64).expect("decode")).expect("utf8");
    assert!(!payload_str.contains(INBOUND_TOKEN));
    assert!(!payload_str.contains(BACKEND_SERVER_TOKEN));
    assert!(payload_str.contains("\"sub\":\"root\""));
    assert!(payload_str.contains("\"principal_kind\":\"root_system\""));

    // 3. Only original inbound token may log in; access JWT, refresh token, code, and backend token are rejected.
    let resolver = StaticRootLoginResolver::new(TokenVerifier::new(INBOUND_TOKEN));
    let resolved = resolver.resolve_login(INBOUND_TOKEN).expect("root login");
    assert_eq!(resolved.principal_id, PrincipalId::root_system());
    assert_eq!(resolved.principal_kind, PrincipalKind::RootSystem);
    assert_eq!(resolved.permission_ceiling, PermissionSet::McpSuperAdmin);
    for forbidden in [access_token, refresh_token, &code, BACKEND_SERVER_TOKEN, ""] {
        assert!(
            resolver.resolve_login(forbidden).is_err(),
            "must reject non-login credential"
        );
    }

    // 4. Refresh token and auth code never access MCP.
    for wrong_type in [refresh_token, &code] {
        let req = Request::builder()
            .method(Method::POST)
            .uri("/mcp")
            .header(HOST, "mcp-nession.bestnathan.top")
            .header(AUTHORIZATION, format!("Bearer {wrong_type}"))
            .body(Full::new(Bytes::from_static(b"{}")))
            .expect("req");
        let resp = host.handle(req).await;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    }

    // 5. OAuth JWT is NEVER accepted via ?token= query parameter even when allow_query_token = true.
    let jwt_query_req = Request::builder()
        .method(Method::POST)
        .uri(format!("/mcp?token={access_token}"))
        .header(HOST, "mcp-nession.bestnathan.top")
        .body(Full::new(Bytes::from_static(b"{}")))
        .expect("req");
    let resp = host.handle(jwt_query_req).await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    // 6. Legacy static bearer and explicitly enabled static query token still pass authentication.
    let static_bearer_req = Request::builder()
        .method(Method::POST)
        .uri("/mcp")
        .header(HOST, "mcp-nession.bestnathan.top")
        .header(AUTHORIZATION, format!("Bearer {INBOUND_TOKEN}"))
        .header(CONTENT_TYPE, "application/json")
        .header("Accept", "application/json, text/event-stream")
        .body(Full::new(Bytes::from(
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-03-26",
                    "capabilities": {},
                    "clientInfo": {"name": "static-test", "version": "1.0"}
                }
            })
            .to_string(),
        )))
        .expect("req");
    let resp = host.handle(static_bearer_req).await;
    assert_eq!(resp.status(), StatusCode::OK);

    let static_query_req = Request::builder()
        .method(Method::POST)
        .uri(format!("/mcp?token={INBOUND_TOKEN}"))
        .header(HOST, "mcp-nession.bestnathan.top")
        .header(CONTENT_TYPE, "application/json")
        .header("Accept", "application/json, text/event-stream")
        .body(Full::new(Bytes::from(
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-03-26",
                    "capabilities": {},
                    "clientInfo": {"name": "query-test", "version": "1.0"}
                }
            })
            .to_string(),
        )))
        .expect("req");
    let resp = host.handle(static_query_req).await;
    assert_eq!(resp.status(), StatusCode::OK);

    // 7. Policy defaults to deny unknown identity/permission and rejects missing scope.
    assert_eq!(
        authorize_mcp_access(
            PrincipalKind::Unknown,
            PermissionSet::McpSuperAdmin,
            &[SCOPE_MCP.to_string()],
            AuthMethod::OAuthJwt
        ),
        PolicyDecision::DenyUnauthorized
    );
    assert_eq!(
        authorize_mcp_access(
            PrincipalKind::RootSystem,
            PermissionSet::None,
            &[SCOPE_MCP.to_string()],
            AuthMethod::OAuthJwt
        ),
        PolicyDecision::DenyUnauthorized
    );
    assert_eq!(
        authorize_mcp_access(
            PrincipalKind::RootSystem,
            PermissionSet::McpSuperAdmin,
            &["other:scope".to_string()],
            AuthMethod::OAuthJwt
        ),
        PolicyDecision::DenyInsufficientScope
    );
}

#[tokio::test]
async fn sc03_discovery_cimd_ssrf_csrf_pkce_jwt_and_session_binding() {
    let (host, signer) = build_oauth_host(false, OAuthStateConfig::default());

    // 1. RFC 9728 & RFC 8414 discovery metadata.
    let prm = host
        .handle(empty_req(
            Method::GET,
            "/.well-known/oauth-protected-resource/mcp",
        ))
        .await;
    assert_eq!(prm.status(), StatusCode::OK);
    let prm_json: Value = serde_json::from_str(&body_text(prm).await).expect("json");
    assert_eq!(prm_json["resource"], RESOURCE);
    assert_eq!(prm_json["authorization_servers"], json!([ISSUER]));
    assert_eq!(prm_json["scopes_supported"], json!([SCOPE_MCP]));
    assert_eq!(prm_json["bearer_methods_supported"], json!(["header"]));

    // Root fallback also works.
    let prm_root = host
        .handle(empty_req(
            Method::GET,
            "/.well-known/oauth-protected-resource",
        ))
        .await;
    assert_eq!(prm_root.status(), StatusCode::OK);

    let asm = host
        .handle(empty_req(
            Method::GET,
            "/.well-known/oauth-authorization-server",
        ))
        .await;
    assert_eq!(asm.status(), StatusCode::OK);
    let asm_json: Value = serde_json::from_str(&body_text(asm).await).expect("json");
    assert_eq!(asm_json["issuer"], ISSUER);
    assert_eq!(
        asm_json["authorization_endpoint"],
        format!("{ISSUER}/oauth/authorize")
    );
    assert_eq!(asm_json["token_endpoint"], format!("{ISSUER}/oauth/token"));
    assert_eq!(
        asm_json["code_challenge_methods_supported"],
        json!(["S256"])
    );
    assert_eq!(
        asm_json["client_id_metadata_document_supported"],
        json!(true)
    );
    assert_eq!(
        asm_json["authorization_response_iss_parameter_supported"],
        json!(true)
    );

    // Non-implemented endpoints MUST NOT exist.
    for absent in [
        "/userinfo",
        "/register",
        "/.well-known/jwks.json",
        "/oauth/revoke",
    ] {
        let resp = host.handle(empty_req(Method::GET, absent)).await;
        assert_eq!(resp.status(), StatusCode::NOT_FOUND, "{absent}");
    }

    // 2. 401 WWW-Authenticate includes resource_metadata; invalid token includes error="invalid_token".
    let missing = host.handle(empty_req(Method::POST, "/mcp")).await;
    assert_eq!(missing.status(), StatusCode::UNAUTHORIZED);
    let www = missing
        .headers()
        .get("WWW-Authenticate")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(www.contains("resource_metadata=\"https://mcp-nession.bestnathan.top/.well-known/oauth-protected-resource/mcp\""));

    let invalid = Request::builder()
        .method(Method::POST)
        .uri("/mcp")
        .header(HOST, "mcp-nession.bestnathan.top")
        .header(AUTHORIZATION, "Bearer invalid.jwt.value")
        .body(Full::new(Bytes::new()))
        .expect("req");
    let invalid_resp = host.handle(invalid).await;
    assert_eq!(invalid_resp.status(), StatusCode::UNAUTHORIZED);
    assert!(invalid_resp
        .headers()
        .get("WWW-Authenticate")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .contains("error=\"invalid_token\""));

    // 3. SSRF IP classification blocks all private/loopback/link-local/CGNAT/mapped ranges.
    for blocked in [
        "127.0.0.1",
        "10.0.0.1",
        "172.16.0.1",
        "192.168.1.1",
        "169.254.169.254",
        "100.64.0.1",
        "0.0.0.0",
        "::1",
        "fc00::1",
        "fe80::1",
        "::ffff:127.0.0.1",
        "::ffff:10.0.0.1",
    ] {
        let ip: IpAddr = blocked.parse().expect("ip");
        assert!(!is_public_ip(ip), "must block non-public IP {blocked}");
    }
    for allowed in ["1.1.1.1", "8.8.8.8", "2606:4700:4700::1111"] {
        let ip: IpAddr = allowed.parse().expect("ip");
        assert!(is_public_ip(ip), "must allow public IP {allowed}");
    }

    // 4. Invalid redirect_uri does NOT redirect (returns 400 directly).
    let bad_redir = host
        .handle(empty_req(
            Method::GET,
            &format!(
                "/oauth/authorize?response_type=code&client_id={}&redirect_uri=https://evil.example/cb",
                url::form_urlencoded::byte_serialize(CLIENT_ID.as_bytes()).collect::<String>()
            ),
        ))
        .await;
    assert_eq!(bad_redir.status(), StatusCode::BAD_REQUEST);
    assert!(bad_redir.headers().get(LOCATION).is_none());

    // 5. Cross-origin POST and missing CSRF cookie are rejected with 403.
    let cross_origin_post = Request::builder()
        .method(Method::POST)
        .uri("/oauth/authorize")
        .header(HOST, "mcp-nession.bestnathan.top")
        .header(ORIGIN, "https://evil.example")
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Full::new(Bytes::from(
            "transaction_id=a&csrf_token=b&action=approve&token=x",
        )))
        .expect("req");
    assert_eq!(
        host.handle(cross_origin_post).await.status(),
        StatusCode::FORBIDDEN
    );

    // 6. Cancel redirects to validated redirect_uri with error=access_denied and iss.
    let challenge = s256_challenge(PKCE_VERIFIER);
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("response_type", "code")
        .append_pair("client_id", CLIENT_ID)
        .append_pair("redirect_uri", REDIRECT_URI)
        .append_pair("scope", SCOPE_MCP)
        .append_pair("resource", RESOURCE)
        .append_pair("state", "st-cancel")
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256")
        .finish();
    let get_resp = host
        .handle(empty_req(Method::GET, &format!("/oauth/authorize?{query}")))
        .await;
    let cookie = extract_csrf_cookie(&get_resp);
    let html = body_text(get_resp).await;
    let tx_id = extract_hidden_input(&html, "transaction_id");
    let csrf = extract_hidden_input(&html, "csrf_token");
    let cancel_form = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("transaction_id", &tx_id)
        .append_pair("csrf_token", &csrf)
        .append_pair("action", "cancel")
        .finish();
    let cancel_req = Request::builder()
        .method(Method::POST)
        .uri("/oauth/authorize")
        .header(HOST, "mcp-nession.bestnathan.top")
        .header(ORIGIN, ISSUER)
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header(COOKIE, cookie)
        .body(Full::new(Bytes::from(cancel_form)))
        .expect("req");
    let cancel_resp = host.handle(cancel_req).await;
    assert_eq!(cancel_resp.status(), StatusCode::SEE_OTHER);
    let loc = cancel_resp
        .headers()
        .get(LOCATION)
        .expect("loc")
        .to_str()
        .expect("utf8");
    assert!(loc.contains("error=access_denied"));
    assert!(loc.contains("state=st-cancel"));
    assert!(loc.contains("iss=https%3A%2F%2Fmcp-nession.bestnathan.top"));

    // 7. JWT validation rejects alg=none, wrong typ, wrong aud (cross-environment), expired, and insufficient scope -> 403.
    let verifier = signer.verifier();
    let now = 1_800_000_000u64;
    let valid_claims = AccessTokenClaims {
        iss: ISSUER.to_string(),
        aud: RESOURCE.to_string(),
        sub: "root".to_string(),
        principal_kind: "root_system".to_string(),
        client_id: CLIENT_ID.to_string(),
        credential_id: "standalone-inbound-root".to_string(),
        grant_id: "ng_test".to_string(),
        scope: SCOPE_MCP.to_string(),
        permission_ceiling: "mcp:super_admin".to_string(),
        iat: now,
        exp: now + 3600,
        jti: "jti-1".to_string(),
    };
    let good_jwt = signer.sign(&valid_claims).expect("sign");
    assert!(verifier
        .verify(&good_jwt, ISSUER, RESOURCE, now + 10)
        .is_ok());
    // Cross-environment rejection (staging vs production resource).
    assert!(verifier
        .verify(
            &good_jwt,
            ISSUER,
            "https://staging-mcp-nession.bestnathan.top/mcp",
            now + 10
        )
        .is_err());
    // Expired rejection.
    assert!(verifier
        .verify(&good_jwt, ISSUER, RESOURCE, now + 3600)
        .is_err());
    // alg=none forgery rejected.
    let alg_none_header = URL_SAFE_NO_PAD.encode(r#"{"alg":"none","typ":"at+jwt"}"#);
    let claims_b64 = good_jwt.split('.').nth(1).expect("claims");
    let forged = format!("{alg_none_header}.{claims_b64}.signature");
    assert!(verifier
        .verify(&forged, ISSUER, RESOURCE, now + 10)
        .is_err());

    // Insufficient scope yields 403 Forbidden with insufficient_scope challenge.
    let mut narrow_claims = valid_claims.clone();
    narrow_claims.scope = "other:read".to_string();
    let narrow_jwt = signer.sign(&narrow_claims).expect("sign");
    let req_auth = RequestAuthorizer::new(
        TokenVerifier::new(INBOUND_TOKEN),
        false,
        Some(nession_mcp::auth::OAuthResourceAuthorizer {
            verifier: signer.verifier(),
            expected_issuer: ISSUER.to_string(),
            expected_resource: RESOURCE.to_string(),
            resource_metadata_url: format!("{ISSUER}/.well-known/oauth-protected-resource/mcp"),
            telemetry: Default::default(),
        }),
    );
    let narrow_req = Request::builder()
        .method(Method::POST)
        .uri("/mcp")
        .header(AUTHORIZATION, format!("Bearer {narrow_jwt}"))
        .body(())
        .expect("req");
    match req_auth.authorize_at(&narrow_req, now + 10) {
        AccessAuthOutcome::Forbidden(challenge) => {
            assert!(challenge.as_str().contains("error=\"insufficient_scope\""));
        }
        other => panic!("expected Forbidden, got {other:?}"),
    }

    // 8. Legacy MCP session identity binding: Grant A's Mcp-Session-Id cannot be reused by Grant B or static bearer!
    let (code_a, _) = run_authorize_flow(&host, "grant-a").await;
    let (_, tokens_a) = exchange_code(&host, &code_a).await;
    let jwt_a = tokens_a["access_token"].as_str().expect("jwt_a");

    let (code_b, _) = run_authorize_flow(&host, "grant-b").await;
    let (_, tokens_b) = exchange_code(&host, &code_b).await;
    let jwt_b = tokens_b["access_token"].as_str().expect("jwt_b");

    let init_a = Request::builder()
        .method(Method::POST)
        .uri("/mcp")
        .header(HOST, "mcp-nession.bestnathan.top")
        .header(AUTHORIZATION, format!("Bearer {jwt_a}"))
        .header(CONTENT_TYPE, "application/json")
        .header("Accept", "application/json, text/event-stream")
        .body(Full::new(Bytes::from(
            json!({
                "jsonrpc": "2.0",
                "id": 10,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-03-26",
                    "capabilities": {},
                    "clientInfo": {"name": "oauth-a", "version": "1.0"}
                }
            })
            .to_string(),
        )))
        .expect("init_a");
    let init_resp = host.handle(init_a).await;
    assert_eq!(init_resp.status(), StatusCode::OK);
    let session_id = init_resp
        .headers()
        .get("mcp-session-id")
        .expect("mcp-session-id")
        .to_str()
        .expect("utf8")
        .to_string();

    // Grant B attempting to hijack Grant A's session is refused with 403 Forbidden.
    let hijack_b = Request::builder()
        .method(Method::POST)
        .uri("/mcp")
        .header(HOST, "mcp-nession.bestnathan.top")
        .header(AUTHORIZATION, format!("Bearer {jwt_b}"))
        .header("mcp-session-id", &session_id)
        .header(CONTENT_TYPE, "application/json")
        .header("Accept", "application/json, text/event-stream")
        .body(Full::new(Bytes::from(
            json!({ "jsonrpc": "2.0", "id": 11, "method": "tools/list", "params": {} }).to_string(),
        )))
        .expect("hijack_b");
    assert_eq!(host.handle(hijack_b).await.status(), StatusCode::FORBIDDEN);

    // Static bearer attempting to reuse Grant A's session is also refused with 403 Forbidden.
    let hijack_static = Request::builder()
        .method(Method::POST)
        .uri("/mcp")
        .header(HOST, "mcp-nession.bestnathan.top")
        .header(AUTHORIZATION, format!("Bearer {INBOUND_TOKEN}"))
        .header("mcp-session-id", &session_id)
        .header(CONTENT_TYPE, "application/json")
        .header("Accept", "application/json, text/event-stream")
        .body(Full::new(Bytes::from(
            json!({ "jsonrpc": "2.0", "id": 12, "method": "tools/list", "params": {} }).to_string(),
        )))
        .expect("hijack_static");
    assert_eq!(
        host.handle(hijack_static).await.status(),
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn sc04_refresh_rotation_replay_concurrency_restart_and_no_secret_output() {
    let (host, signer) = build_oauth_host(false, OAuthStateConfig::default());

    // 1. Concurrent atomic consumption of one authorization code: exactly ONE succeeds.
    let (code, _) = run_authorize_flow(&host, "concurrent-code").await;
    let mut handles = Vec::new();
    for _ in 0..8 {
        let host = Arc::clone(&host);
        let code = code.clone();
        handles.push(tokio::spawn(
            async move { exchange_code(&host, &code).await },
        ));
    }
    let mut successes = Vec::new();
    let mut failures = 0usize;
    for handle in handles {
        let (status, json) = handle.await.expect("join");
        if status == StatusCode::OK {
            successes.push(json);
        } else {
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert_eq!(json["error"], "invalid_grant");
            failures += 1;
        }
    }
    assert_eq!(successes.len(), 1, "exactly one exchange may succeed");
    assert_eq!(failures, 7);

    let first_tokens = successes.remove(0);
    let access_1 = first_tokens["access_token"]
        .as_str()
        .expect("access_1")
        .to_string();
    let refresh_1 = first_tokens["refresh_token"]
        .as_str()
        .expect("refresh_1")
        .to_string();
    assert!(refresh_1.starts_with(REFRESH_TOKEN_PREFIX));

    // 2. Refresh rotation returns new access + new refresh token.
    let refresh_req = |rt: &str| {
        let form = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("grant_type", "refresh_token")
            .append_pair("refresh_token", rt)
            .append_pair("client_id", CLIENT_ID)
            .append_pair("resource", RESOURCE)
            .finish();
        Request::builder()
            .method(Method::POST)
            .uri("/oauth/token")
            .header(HOST, "mcp-nession.bestnathan.top")
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Full::new(Bytes::from(form)))
            .expect("refresh req")
    };

    let rot_resp = host.handle(refresh_req(&refresh_1)).await;
    assert_eq!(rot_resp.status(), StatusCode::OK);
    let rot_json: Value = serde_json::from_str(&body_text(rot_resp).await).expect("json");
    let refresh_2 = rot_json["refresh_token"]
        .as_str()
        .expect("refresh_2")
        .to_string();
    assert_ne!(refresh_2, refresh_1);

    // 3. Replaying old refresh_1 triggers replay detection AND revokes the entire family (so refresh_2 also fails!).
    let replay_resp = host.handle(refresh_req(&refresh_1)).await;
    assert_eq!(replay_resp.status(), StatusCode::BAD_REQUEST);
    let replay_json: Value = serde_json::from_str(&body_text(replay_resp).await).expect("json");
    assert_eq!(replay_json["error"], "invalid_grant");

    let family_revoked_resp = host.handle(refresh_req(&refresh_2)).await;
    assert_eq!(family_revoked_resp.status(), StatusCode::BAD_REQUEST);
    let family_json: Value =
        serde_json::from_str(&body_text(family_revoked_resp).await).expect("json");
    assert_eq!(family_json["error"], "invalid_grant");

    // 4. Stateless access verification needs ZERO token/grant store lookup (existing access_1 still validates until expiry/restart).
    let stateless_verifier = signer.verifier();
    assert!(stateless_verifier
        .verify(
            &access_1,
            ISSUER,
            RESOURCE,
            nession_mcp::auth::verifier::current_unix_secs()
        )
        .is_ok());

    // 5. Simulated process restart: fresh ephemeral signing key + fresh empty state invalidates
    //    ALL previous OAuth access tokens and refresh tokens, while static bearer stays valid!
    let (restarted_host, _new_signer) = build_oauth_host(false, OAuthStateConfig::default());
    let old_jwt_req = Request::builder()
        .method(Method::POST)
        .uri("/mcp")
        .header(HOST, "mcp-nession.bestnathan.top")
        .header(AUTHORIZATION, format!("Bearer {access_1}"))
        .body(Full::new(Bytes::new()))
        .expect("req");
    assert_eq!(
        restarted_host.handle(old_jwt_req).await.status(),
        StatusCode::UNAUTHORIZED
    );

    let old_refresh_resp = restarted_host.handle(refresh_req(&refresh_2)).await;
    assert_eq!(old_refresh_resp.status(), StatusCode::BAD_REQUEST);

    let static_after_restart = Request::builder()
        .method(Method::POST)
        .uri("/mcp")
        .header(HOST, "mcp-nession.bestnathan.top")
        .header(AUTHORIZATION, format!("Bearer {INBOUND_TOKEN}"))
        .header(CONTENT_TYPE, "application/json")
        .header("Accept", "application/json, text/event-stream")
        .body(Full::new(Bytes::from(
            json!({
                "jsonrpc": "2.0",
                "id": 99,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-03-26",
                    "capabilities": {},
                    "clientInfo": {"name": "static-post-restart", "version": "1.0"}
                }
            })
            .to_string(),
        )))
        .expect("req");
    assert_eq!(
        restarted_host.handle(static_after_restart).await.status(),
        StatusCode::OK
    );

    // 6. Debug formatting never exposes secrets or keys.
    let signer_dbg = format!("{signer:?}");
    let verifier_dbg = format!("{stateless_verifier:?}");
    let resolver_dbg = format!(
        "{:?}",
        StaticRootLoginResolver::new(TokenVerifier::new(INBOUND_TOKEN))
    );
    assert!(signer_dbg.contains("redacted"));
    assert!(verifier_dbg.contains("redacted"));
    assert!(!resolver_dbg.contains(INBOUND_TOKEN));

    // 7. Bounded pending-request state fails closed when capacity is reached.
    let tiny_config = OAuthStateConfig {
        max_pending_requests: 2,
        request_ttl: Duration::from_secs(60),
        ..OAuthStateConfig::default()
    };
    let (bounded_host, _) = build_oauth_host(false, tiny_config);
    let challenge = s256_challenge(PKCE_VERIFIER);
    let make_get = || {
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("response_type", "code")
            .append_pair("client_id", CLIENT_ID)
            .append_pair("redirect_uri", REDIRECT_URI)
            .append_pair("scope", SCOPE_MCP)
            .append_pair("resource", RESOURCE)
            .append_pair("state", "cap")
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256")
            .finish();
        empty_req(Method::GET, &format!("/oauth/authorize?{query}"))
    };
    assert_eq!(
        bounded_host.handle(make_get()).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        bounded_host.handle(make_get()).await.status(),
        StatusCode::OK
    );
    let third = bounded_host.handle(make_get()).await;
    assert_eq!(third.status(), StatusCode::SEE_OTHER);
    assert!(third
        .headers()
        .get(LOCATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .contains("error=temporarily_unavailable"));
}

#[tokio::test]
async fn codex_rfc8252_loopback_ephemeral_port_binds_exact_redirect_uri_at_token_exchange() {
    let codex_client_id = "https://chatgpt.com/oauth/codex/client.json";
    let requested_redirect = "http://127.0.0.1:49551/callback";
    let mismatched_redirect = "http://127.0.0.1:49552/callback";

    let mut fetcher = MockCimdFetcher::with_default_client();
    fetcher.clients.insert(
        codex_client_id.to_string(),
        ClientMetadata {
            client_id: codex_client_id.to_string(),
            client_name: Some("Codex".to_string()),
            redirect_uris: vec![
                "http://127.0.0.1/callback".to_string(),
                "http://localhost/callback".to_string(),
            ],
            grant_types: Some(vec![
                "authorization_code".to_string(),
                "refresh_token".to_string(),
            ]),
            response_types: Some(vec!["code".to_string()]),
            token_endpoint_auth_method: Some("none".to_string()),
            token_endpoint_auth_methods_supported: Some(vec!["none".to_string()]),
        },
    );
    let (host, _) = build_oauth_host_with_fetcher(false, OAuthStateConfig::default(), fetcher);

    let challenge = s256_challenge(PKCE_VERIFIER);
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("response_type", "code")
        .append_pair("client_id", codex_client_id)
        .append_pair("redirect_uri", requested_redirect)
        .append_pair("scope", SCOPE_MCP)
        .append_pair("resource", RESOURCE)
        .append_pair("state", "codex-loopback-1")
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256")
        .finish();
    let get_resp = host
        .handle(empty_req(Method::GET, &format!("/oauth/authorize?{query}")))
        .await;
    assert_eq!(get_resp.status(), StatusCode::OK);
    let cookie = extract_csrf_cookie(&get_resp);
    let html = body_text(get_resp).await;
    let tx_id = extract_hidden_input(&html, "transaction_id");
    let csrf = extract_hidden_input(&html, "csrf_token");

    let form = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("transaction_id", &tx_id)
        .append_pair("csrf_token", &csrf)
        .append_pair("token", INBOUND_TOKEN)
        .append_pair("action", "approve")
        .finish();
    let post_req = Request::builder()
        .method(Method::POST)
        .uri("/oauth/authorize")
        .header(HOST, "mcp-nession.bestnathan.top")
        .header(ORIGIN, ISSUER)
        .header(COOKIE, &cookie)
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Full::new(Bytes::from(form)))
        .expect("post req");
    let post_resp = host.handle(post_req).await;
    assert_eq!(post_resp.status(), StatusCode::SEE_OTHER);
    let location = post_resp
        .headers()
        .get(LOCATION)
        .and_then(|v| v.to_str().ok())
        .expect("location");
    assert!(location.starts_with("http://127.0.0.1:49551/callback?"));
    let parsed_loc = url::Url::parse(location).expect("redirect url");
    let code = parsed_loc
        .query_pairs()
        .find(|(k, _)| k == "code")
        .map(|(_, v)| v.into_owned())
        .expect("code");

    // Token exchange with a DIFFERENT loopback port must fail closed (exact binding).
    let wrong_port_form = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("grant_type", "authorization_code")
        .append_pair("code", &code)
        .append_pair("client_id", codex_client_id)
        .append_pair("redirect_uri", mismatched_redirect)
        .append_pair("code_verifier", PKCE_VERIFIER)
        .append_pair("resource", RESOURCE)
        .finish();
    let bad_tok = host
        .handle(
            Request::builder()
                .method(Method::POST)
                .uri("/oauth/token")
                .header(HOST, "mcp-nession.bestnathan.top")
                .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Full::new(Bytes::from(wrong_port_form)))
                .expect("bad token req"),
        )
        .await;
    assert_eq!(bad_tok.status(), StatusCode::BAD_REQUEST);

    // Fresh code exchanged with exact requested redirect_uri succeeds.
    let get_resp2 = host
        .handle(empty_req(Method::GET, &format!("/oauth/authorize?{query}")))
        .await;
    assert_eq!(get_resp2.status(), StatusCode::OK);
    let cookie2 = extract_csrf_cookie(&get_resp2);
    let html2 = body_text(get_resp2).await;
    let form2 = url::form_urlencoded::Serializer::new(String::new())
        .append_pair(
            "transaction_id",
            &extract_hidden_input(&html2, "transaction_id"),
        )
        .append_pair("csrf_token", &extract_hidden_input(&html2, "csrf_token"))
        .append_pair("token", INBOUND_TOKEN)
        .append_pair("action", "approve")
        .finish();
    let post_resp2 = host
        .handle(
            Request::builder()
                .method(Method::POST)
                .uri("/oauth/authorize")
                .header(HOST, "mcp-nession.bestnathan.top")
                .header(ORIGIN, ISSUER)
                .header(COOKIE, &cookie2)
                .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Full::new(Bytes::from(form2)))
                .expect("post req 2"),
        )
        .await;
    assert_eq!(post_resp2.status(), StatusCode::SEE_OTHER);
    let loc2 = post_resp2
        .headers()
        .get(LOCATION)
        .and_then(|v| v.to_str().ok())
        .expect("location 2");
    let code2 = url::Url::parse(loc2)
        .expect("redirect url 2")
        .query_pairs()
        .find(|(k, _)| k == "code")
        .map(|(_, v)| v.into_owned())
        .expect("code 2");

    let ok_tok_form = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("grant_type", "authorization_code")
        .append_pair("code", &code2)
        .append_pair("client_id", codex_client_id)
        .append_pair("redirect_uri", requested_redirect)
        .append_pair("code_verifier", PKCE_VERIFIER)
        .append_pair("resource", RESOURCE)
        .finish();
    let ok_tok = host
        .handle(
            Request::builder()
                .method(Method::POST)
                .uri("/oauth/token")
                .header(HOST, "mcp-nession.bestnathan.top")
                .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Full::new(Bytes::from(ok_tok_form)))
                .expect("ok token req"),
        )
        .await;
    assert_eq!(ok_tok.status(), StatusCode::OK);
}

#[tokio::test]
async fn chatgpt_cimd_plural_auth_method_negotiates_none_and_rejects_assertions() {
    let chatgpt_client_id = "https://chatgpt.com/oauth/client.json";
    let chatgpt_redirect = "https://chatgpt.com/connector_platform_oauth_redirect";

    let mut fetcher = MockCimdFetcher::with_default_client();
    fetcher.clients.insert(
        chatgpt_client_id.to_string(),
        ClientMetadata {
            client_id: chatgpt_client_id.to_string(),
            client_name: Some("ChatGPT".to_string()),
            redirect_uris: vec![chatgpt_redirect.to_string()],
            grant_types: Some(vec![
                "authorization_code".to_string(),
                "refresh_token".to_string(),
            ]),
            response_types: Some(vec!["code".to_string()]),
            token_endpoint_auth_method: Some("private_key_jwt".to_string()),
            token_endpoint_auth_methods_supported: Some(vec![
                "none".to_string(),
                "private_key_jwt".to_string(),
            ]),
        },
    );
    let (host, _) = build_oauth_host_with_fetcher(false, OAuthStateConfig::default(), fetcher);

    let challenge = s256_challenge(PKCE_VERIFIER);
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("response_type", "code")
        .append_pair("client_id", chatgpt_client_id)
        .append_pair("redirect_uri", chatgpt_redirect)
        .append_pair("scope", SCOPE_MCP)
        .append_pair("resource", RESOURCE)
        .append_pair("state", "chatgpt-cimd-1")
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256")
        .finish();
    let get_resp = host
        .handle(empty_req(Method::GET, &format!("/oauth/authorize?{query}")))
        .await;
    assert_eq!(get_resp.status(), StatusCode::OK);
    let cookie = extract_csrf_cookie(&get_resp);
    let html = body_text(get_resp).await;

    let form = url::form_urlencoded::Serializer::new(String::new())
        .append_pair(
            "transaction_id",
            &extract_hidden_input(&html, "transaction_id"),
        )
        .append_pair("csrf_token", &extract_hidden_input(&html, "csrf_token"))
        .append_pair("token", INBOUND_TOKEN)
        .append_pair("action", "approve")
        .finish();
    let post_resp = host
        .handle(
            Request::builder()
                .method(Method::POST)
                .uri("/oauth/authorize")
                .header(HOST, "mcp-nession.bestnathan.top")
                .header(ORIGIN, ISSUER)
                .header(COOKIE, &cookie)
                .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Full::new(Bytes::from(form)))
                .expect("post req"),
        )
        .await;
    assert_eq!(post_resp.status(), StatusCode::SEE_OTHER);
    let loc = post_resp
        .headers()
        .get(LOCATION)
        .and_then(|v| v.to_str().ok())
        .expect("location");
    let code = url::Url::parse(loc)
        .expect("redirect url")
        .query_pairs()
        .find(|(k, _)| k == "code")
        .map(|(_, v)| v.into_owned())
        .expect("code");

    // Token endpoint enforces negotiated "none": reject client_assertion, client_secret, and Basic auth.
    let assertion_form = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("grant_type", "authorization_code")
        .append_pair("code", &code)
        .append_pair("client_id", chatgpt_client_id)
        .append_pair("redirect_uri", chatgpt_redirect)
        .append_pair("code_verifier", PKCE_VERIFIER)
        .append_pair("resource", RESOURCE)
        .append_pair("client_assertion", "forged.jwt.assertion")
        .finish();
    let bad_assertion = host
        .handle(
            Request::builder()
                .method(Method::POST)
                .uri("/oauth/token")
                .header(HOST, "mcp-nession.bestnathan.top")
                .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Full::new(Bytes::from(assertion_form)))
                .expect("assertion req"),
        )
        .await;
    assert_eq!(bad_assertion.status(), StatusCode::BAD_REQUEST);

    let secret_form = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("grant_type", "authorization_code")
        .append_pair("code", &code)
        .append_pair("client_id", chatgpt_client_id)
        .append_pair("redirect_uri", chatgpt_redirect)
        .append_pair("code_verifier", PKCE_VERIFIER)
        .append_pair("resource", RESOURCE)
        .append_pair("client_secret", "unexpected-secret")
        .finish();
    let bad_secret = host
        .handle(
            Request::builder()
                .method(Method::POST)
                .uri("/oauth/token")
                .header(HOST, "mcp-nession.bestnathan.top")
                .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Full::new(Bytes::from(secret_form)))
                .expect("secret req"),
        )
        .await;
    assert_eq!(bad_secret.status(), StatusCode::BAD_REQUEST);

    let ok_form = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("grant_type", "authorization_code")
        .append_pair("code", &code)
        .append_pair("client_id", chatgpt_client_id)
        .append_pair("redirect_uri", chatgpt_redirect)
        .append_pair("code_verifier", PKCE_VERIFIER)
        .append_pair("resource", RESOURCE)
        .finish();
    let bad_basic = host
        .handle(
            Request::builder()
                .method(Method::POST)
                .uri("/oauth/token")
                .header(HOST, "mcp-nession.bestnathan.top")
                .header(AUTHORIZATION, "Basic dXNlcjpwYXNz")
                .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Full::new(Bytes::from(ok_form.clone())))
                .expect("basic req"),
        )
        .await;
    assert_eq!(bad_basic.status(), StatusCode::BAD_REQUEST);

    // Public-client "none" exchange with PKCE S256 succeeds (and code was not consumed by rejected requests).
    let ok_tok = host
        .handle(
            Request::builder()
                .method(Method::POST)
                .uri("/oauth/token")
                .header(HOST, "mcp-nession.bestnathan.top")
                .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Full::new(Bytes::from(ok_form)))
                .expect("ok token req"),
        )
        .await;
    assert_eq!(ok_tok.status(), StatusCode::OK);
}

#[tokio::test]
async fn authorize_form_referrer_policy_is_same_origin_while_redirects_and_errors_are_no_referrer()
{
    let (host, _) = build_oauth_host(false, OAuthStateConfig::default());
    let challenge = s256_challenge(PKCE_VERIFIER);
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("response_type", "code")
        .append_pair("client_id", CLIENT_ID)
        .append_pair("redirect_uri", REDIRECT_URI)
        .append_pair("scope", SCOPE_MCP)
        .append_pair("resource", RESOURCE)
        .append_pair("state", "ref-policy-1")
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256")
        .finish();

    // 1. Login HTML page uses `same-origin` so real browsers send exact issuer `Origin` on POST.
    let get_resp = host
        .handle(empty_req(Method::GET, &format!("/oauth/authorize?{query}")))
        .await;
    assert_eq!(get_resp.status(), StatusCode::OK);
    assert_eq!(
        get_resp
            .headers()
            .get("referrer-policy")
            .and_then(|v| v.to_str().ok()),
        Some("same-origin")
    );
    let cookie = extract_csrf_cookie(&get_resp);
    let html = body_text(get_resp).await;
    let tx_id = extract_hidden_input(&html, "transaction_id");
    let csrf = extract_hidden_input(&html, "csrf_token");

    let valid_form = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("transaction_id", &tx_id)
        .append_pair("csrf_token", &csrf)
        .append_pair("token", INBOUND_TOKEN)
        .append_pair("action", "approve")
        .finish();

    // 2. Null Origin and cross-origin Origin MUST still be rejected with 403 + `no-referrer`.
    for bad_origin in ["null", "https://evil.example"] {
        let resp = host
            .handle(
                Request::builder()
                    .method(Method::POST)
                    .uri("/oauth/authorize")
                    .header(HOST, "mcp-nession.bestnathan.top")
                    .header(ORIGIN, bad_origin)
                    .header("sec-fetch-site", "same-origin")
                    .header(COOKIE, &cookie)
                    .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Full::new(Bytes::from(valid_form.clone())))
                    .expect("bad origin req"),
            )
            .await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN, "origin={bad_origin}");
        assert_eq!(
            resp.headers()
                .get("referrer-policy")
                .and_then(|v| v.to_str().ok()),
            Some("no-referrer")
        );
    }

    // 3. Invalid token re-render keeps `same-origin` so user retry from the error page also works.
    let bad_tok_form = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("transaction_id", &tx_id)
        .append_pair("csrf_token", &csrf)
        .append_pair("token", "wrong-token")
        .append_pair("action", "approve")
        .finish();
    let retry_resp = host
        .handle(
            Request::builder()
                .method(Method::POST)
                .uri("/oauth/authorize")
                .header(HOST, "mcp-nession.bestnathan.top")
                .header(ORIGIN, ISSUER)
                .header("sec-fetch-site", "same-origin")
                .header(COOKIE, &cookie)
                .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Full::new(Bytes::from(bad_tok_form)))
                .expect("retry req"),
        )
        .await;
    assert_eq!(retry_resp.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        retry_resp
            .headers()
            .get("referrer-policy")
            .and_then(|v| v.to_str().ok()),
        Some("same-origin")
    );

    // 4. Successful approval redirect retains `Referrer-Policy: no-referrer`.
    let ok_resp = host
        .handle(
            Request::builder()
                .method(Method::POST)
                .uri("/oauth/authorize")
                .header(HOST, "mcp-nession.bestnathan.top")
                .header(ORIGIN, ISSUER)
                .header("sec-fetch-site", "same-origin")
                .header(COOKIE, &cookie)
                .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Full::new(Bytes::from(valid_form)))
                .expect("ok req"),
        )
        .await;
    assert_eq!(ok_resp.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        ok_resp
            .headers()
            .get("referrer-policy")
            .and_then(|v| v.to_str().ok()),
        Some("no-referrer")
    );
}

#[tokio::test]
async fn authorize_csp_form_action_allows_only_validated_callback_origin() {
    let (host, _) = build_oauth_host(false, OAuthStateConfig::default());
    let challenge = s256_challenge(PKCE_VERIFIER);

    // 1. External HTTPS callback: GET (200) and wrong-token retry POST (401) both emit
    //    `form-action 'self' https://chatgpt.com` (origin only, no path/wildcard).
    let expected_https_csp = "default-src 'none'; style-src 'unsafe-inline'; form-action 'self' https://chatgpt.com; frame-ancestors 'none'; base-uri 'none'";
    let https_query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("response_type", "code")
        .append_pair("client_id", CLIENT_ID)
        .append_pair("redirect_uri", REDIRECT_URI)
        .append_pair("scope", SCOPE_MCP)
        .append_pair("resource", RESOURCE)
        .append_pair("state", "csp-https-1")
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256")
        .finish();
    let get_https = host
        .handle(empty_req(
            Method::GET,
            &format!("/oauth/authorize?{https_query}"),
        ))
        .await;
    assert_eq!(get_https.status(), StatusCode::OK);
    assert_eq!(
        get_https
            .headers()
            .get("content-security-policy")
            .and_then(|v| v.to_str().ok()),
        Some(expected_https_csp)
    );
    let cookie = extract_csrf_cookie(&get_https);
    let html = body_text(get_https).await;
    let tx_id = extract_hidden_input(&html, "transaction_id");
    let csrf = extract_hidden_input(&html, "csrf_token");

    let bad_tok_form = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("transaction_id", &tx_id)
        .append_pair("csrf_token", &csrf)
        .append_pair("token", "wrong-token")
        .append_pair("action", "approve")
        .finish();
    let retry_https = host
        .handle(
            Request::builder()
                .method(Method::POST)
                .uri("/oauth/authorize")
                .header(HOST, "mcp-nession.bestnathan.top")
                .header(ORIGIN, ISSUER)
                .header("sec-fetch-site", "same-origin")
                .header(COOKIE, &cookie)
                .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Full::new(Bytes::from(bad_tok_form)))
                .expect("retry req"),
        )
        .await;
    assert_eq!(retry_https.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        retry_https
            .headers()
            .get("content-security-policy")
            .and_then(|v| v.to_str().ok()),
        Some(expected_https_csp)
    );

    // Cancel retains 303 + `Referrer-Policy: no-referrer` and redirects with `error=access_denied`.
    let cancel_form = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("transaction_id", &tx_id)
        .append_pair("csrf_token", &csrf)
        .append_pair("action", "cancel")
        .finish();
    let cancel_resp = host
        .handle(
            Request::builder()
                .method(Method::POST)
                .uri("/oauth/authorize")
                .header(HOST, "mcp-nession.bestnathan.top")
                .header(ORIGIN, ISSUER)
                .header("sec-fetch-site", "same-origin")
                .header(COOKIE, &cookie)
                .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Full::new(Bytes::from(cancel_form)))
                .expect("cancel req"),
        )
        .await;
    assert_eq!(cancel_resp.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        cancel_resp
            .headers()
            .get("referrer-policy")
            .and_then(|v| v.to_str().ok()),
        Some("no-referrer")
    );
    let cancel_loc = cancel_resp
        .headers()
        .get(LOCATION)
        .and_then(|v| v.to_str().ok())
        .expect("cancel location");
    assert!(cancel_loc.contains("error=access_denied"));

    // 2. Loopback RFC 8252 ephemeral port callback: CSP pins exact ephemeral port.
    let codex_client_id = "https://chatgpt.com/oauth/codex/client.json";
    let loopback_redirect = "http://127.0.0.1:43210/callback";
    let expected_loopback_csp = "default-src 'none'; style-src 'unsafe-inline'; form-action 'self' http://127.0.0.1:43210; frame-ancestors 'none'; base-uri 'none'";
    let mut fetcher = MockCimdFetcher::with_default_client();
    fetcher.clients.insert(
        codex_client_id.to_string(),
        ClientMetadata {
            client_id: codex_client_id.to_string(),
            client_name: Some("Codex CLI".to_string()),
            redirect_uris: vec!["http://127.0.0.1/callback".to_string()],
            grant_types: Some(vec![
                "authorization_code".to_string(),
                "refresh_token".to_string(),
            ]),
            response_types: Some(vec!["code".to_string()]),
            token_endpoint_auth_method: Some("none".to_string()),
            token_endpoint_auth_methods_supported: Some(vec!["none".to_string()]),
        },
    );
    let (codex_host, _) =
        build_oauth_host_with_fetcher(false, OAuthStateConfig::default(), fetcher);
    let lb_query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("response_type", "code")
        .append_pair("client_id", codex_client_id)
        .append_pair("redirect_uri", loopback_redirect)
        .append_pair("scope", SCOPE_MCP)
        .append_pair("resource", RESOURCE)
        .append_pair("state", "csp-lb-1")
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256")
        .finish();
    let get_lb = codex_host
        .handle(empty_req(
            Method::GET,
            &format!("/oauth/authorize?{lb_query}"),
        ))
        .await;
    assert_eq!(get_lb.status(), StatusCode::OK);
    assert_eq!(
        get_lb
            .headers()
            .get("content-security-policy")
            .and_then(|v| v.to_str().ok()),
        Some(expected_loopback_csp)
    );

    // 3. Unregistered/malicious redirect_uri is rejected with 400 plain error (no authorize HTML).
    let bad_query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("response_type", "code")
        .append_pair("client_id", CLIENT_ID)
        .append_pair("redirect_uri", "https://evil.example/cb")
        .append_pair("scope", SCOPE_MCP)
        .append_pair("resource", RESOURCE)
        .append_pair("state", "csp-bad-1")
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256")
        .finish();
    let bad_resp = host
        .handle(empty_req(
            Method::GET,
            &format!("/oauth/authorize?{bad_query}"),
        ))
        .await;
    assert_eq!(bad_resp.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        bad_resp
            .headers()
            .get("referrer-policy")
            .and_then(|v| v.to_str().ok()),
        Some("no-referrer")
    );
}

fn synthetic_extension_descriptors(
    count: usize,
    prefix: &str,
    provider: &str,
) -> Vec<nession_protocol::contracts::mcp::v1::McpToolDescriptor> {
    (0..count)
        .map(|idx| {
            serde_json::from_value(json!({
                "name": format!("{prefix}_{idx}"),
                "provider": provider,
                "description": format!("Synthetic extension tool {prefix}_{idx}"),
                "input_schema": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["agent_id"],
                    "properties": {
                        "agent_id": { "type": "string" }
                    }
                },
                "output_schema": {
                    "type": "object",
                    "properties": {
                        "outcome": { "type": "string" }
                    }
                }
            }))
            .expect("valid McpToolDescriptor")
        })
        .collect()
}

fn build_oauth_host_with_catalog(catalog: Arc<McpCatalog>) -> Arc<StandaloneHttpService> {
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
    let signer = AccessTokenSigner::generate_ephemeral().expect("ephemeral signer");
    let oauth_server = OAuthServer::new(
        oauth_config,
        Arc::new(StaticRootLoginResolver::new(verifier)),
        Arc::new(MockCimdFetcher::with_default_client()),
        signer,
        OAuthState::new(OAuthStateConfig::default()),
    );
    let resource_authorizer = oauth_server.resource_authorizer();
    let service_config = ServiceConfig {
        allow_query_token: false,
        allowed_hosts: vec!["mcp-nession.bestnathan.top".to_string()],
        ..ServiceConfig::new(INBOUND_TOKEN)
    };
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

fn parse_sse_or_json(body: &str) -> Value {
    for line in body.lines() {
        let trimmed = line.trim();
        let candidate = trimmed
            .strip_prefix("data:")
            .map(str::trim)
            .unwrap_or(trimmed);
        if candidate.starts_with('{') {
            if let Ok(parsed) = serde_json::from_str::<Value>(candidate) {
                return parsed;
            }
        }
    }
    serde_json::from_str(body).expect("valid JSON or SSE JSON payload")
}

/// `#5542`: OAuth client connected to a 36-tool host before rollout sees
/// `capabilities.tools.listChanged=true` and 36 tools; after rollout restart
/// into a 59-tool host (+23 Chrome tools), old refresh/access tokens fail
/// closed (`invalid_grant` / `401`), and after re-authorization both legacy
/// `2025-03-26` and modern `2026-07-28` immediately return all 59 tools.
#[tokio::test]
async fn oauth_reauthorization_after_37_to_60_catalog_expansion_and_restart_exposes_chrome_tools() {
    let baseline_ext = synthetic_extension_descriptors(13, "nession_baseline_ext", "baseline-ext");
    let expected_base = nession_mcp::tools::TOOL_NAMES.len() + baseline_ext.len();
    let manifest_base =
        nession_protocol::contracts::mcp::v1::McpToolManifest::new(baseline_ext.clone());
    let catalog_base =
        Arc::new(McpCatalog::from_manifest(&manifest_base).expect("baseline+ext catalog"));
    assert_eq!(catalog_base.snapshot().tools().len(), expected_base);
    let host_base = build_oauth_host_with_catalog(catalog_base);

    // 1. Initial OAuth login on 36-tool host.
    let (code_1, _) = run_authorize_flow(&host_base, "state-base").await;
    let (status_1, token_1) = exchange_code(&host_base, &code_1).await;
    assert_eq!(status_1, StatusCode::OK);
    let access_1 = token_1["access_token"].as_str().expect("access_token");
    let refresh_1 = token_1["refresh_token"].as_str().expect("refresh_token");

    let init_base_req = Request::builder()
        .method(Method::POST)
        .uri("/mcp")
        .header(HOST, "mcp-nession.bestnathan.top")
        .header(AUTHORIZATION, format!("Bearer {access_1}"))
        .header(CONTENT_TYPE, "application/json")
        .header("accept", "application/json, text/event-stream")
        .body(Full::new(Bytes::from(
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-03-26",
                    "capabilities": {},
                    "clientInfo": { "name": "chatgpt-sim", "version": "1.0" }
                }
            })
            .to_string(),
        )))
        .expect("init req");
    let init_base_resp = host_base.handle(init_base_req).await;
    assert_eq!(init_base_resp.status(), StatusCode::OK);
    let session_base = init_base_resp
        .headers()
        .get("mcp-session-id")
        .expect("mcp-session-id")
        .to_str()
        .expect("session header")
        .to_string();
    let init_base_json = parse_sse_or_json(&body_text(init_base_resp).await);
    assert_eq!(
        init_base_json["result"]["capabilities"]["tools"]["listChanged"],
        json!(true)
    );

    let list_base_req = Request::builder()
        .method(Method::POST)
        .uri("/mcp")
        .header(HOST, "mcp-nession.bestnathan.top")
        .header(AUTHORIZATION, format!("Bearer {access_1}"))
        .header("mcp-session-id", &session_base)
        .header("mcp-protocol-version", "2025-03-26")
        .header(CONTENT_TYPE, "application/json")
        .header("accept", "application/json, text/event-stream")
        .body(Full::new(Bytes::from(
            json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}).to_string(),
        )))
        .expect("list req");
    let list_base_resp = host_base.handle(list_base_req).await;
    assert_eq!(list_base_resp.status(), StatusCode::OK);
    let list_base_json = parse_sse_or_json(&body_text(list_base_resp).await);
    let tools_base = list_base_json["result"]["tools"].as_array().expect("tools");
    assert_eq!(tools_base.len(), expected_base);
    assert!(tools_base
        .iter()
        .all(|t| !t["name"].as_str().unwrap_or_default().contains("chrome")));

    // 2. Rollout restart into extended host (+23 real Chrome tools).
    let mut all_ext = baseline_ext;
    let chrome_tools = synthetic_extension_descriptors(23, "nession_chrome_tool", "chrome");
    let expected_extended = expected_base + chrome_tools.len();
    assert_eq!(chrome_tools.len(), 23);
    all_ext.extend(chrome_tools);
    let manifest_extended = nession_protocol::contracts::mcp::v1::McpToolManifest::new(all_ext);
    let catalog_extended =
        Arc::new(McpCatalog::from_manifest(&manifest_extended).expect("extended catalog"));
    assert_eq!(catalog_extended.snapshot().tools().len(), expected_extended);
    let host_extended = build_oauth_host_with_catalog(catalog_extended);

    // Stale refresh token from pre-restart host fails closed with invalid_grant.
    let refresh_form = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("grant_type", "refresh_token")
        .append_pair("refresh_token", refresh_1)
        .append_pair("client_id", CLIENT_ID)
        .append_pair("resource", RESOURCE)
        .finish();
    let stale_refresh_resp = host_extended
        .handle(
            Request::builder()
                .method(Method::POST)
                .uri("/oauth/token")
                .header(HOST, "mcp-nession.bestnathan.top")
                .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Full::new(Bytes::from(refresh_form)))
                .expect("stale refresh req"),
        )
        .await;
    assert_eq!(stale_refresh_resp.status(), StatusCode::BAD_REQUEST);
    let stale_refresh_json: Value =
        serde_json::from_str(&body_text(stale_refresh_resp).await).expect("error json");
    assert_eq!(stale_refresh_json["error"], "invalid_grant");

    // Stale access token from pre-restart host fails closed with 401.
    let stale_list_resp = host_extended
        .handle(
            Request::builder()
                .method(Method::POST)
                .uri("/mcp")
                .header(HOST, "mcp-nession.bestnathan.top")
                .header(AUTHORIZATION, format!("Bearer {access_1}"))
                .header("mcp-protocol-version", "2026-07-28")
                .header("mcp-method", "tools/list")
                .header(CONTENT_TYPE, "application/json")
                .header("accept", "application/json, text/event-stream")
                .body(Full::new(Bytes::from(
                    json!({
                        "jsonrpc": "2.0",
                        "id": 2,
                        "method": "tools/list",
                        "params": {
                            "_meta": {
                                "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                                "io.modelcontextprotocol/clientCapabilities": {}
                            }
                        }
                    })
                    .to_string(),
                )))
                .expect("stale list req"),
        )
        .await;
    assert_eq!(stale_list_resp.status(), StatusCode::UNAUTHORIZED);

    // 3. Re-authorization on 59-tool host immediately exposes listChanged=true and all 59 tools.
    let (code_2, _) = run_authorize_flow(&host_extended, "state-extended").await;
    let (status_2, token_2) = exchange_code(&host_extended, &code_2).await;
    assert_eq!(status_2, StatusCode::OK);
    let access_2 = token_2["access_token"].as_str().expect("access_token");

    let init_extended_resp = host_extended
        .handle(
            Request::builder()
                .method(Method::POST)
                .uri("/mcp")
                .header(HOST, "mcp-nession.bestnathan.top")
                .header(AUTHORIZATION, format!("Bearer {access_2}"))
                .header(CONTENT_TYPE, "application/json")
                .header("accept", "application/json, text/event-stream")
                .body(Full::new(Bytes::from(
                    json!({
                        "jsonrpc": "2.0",
                        "id": 1,
                        "method": "initialize",
                        "params": {
                            "protocolVersion": "2025-03-26",
                            "capabilities": {},
                            "clientInfo": { "name": "chatgpt-sim", "version": "1.0" }
                        }
                    })
                    .to_string(),
                )))
                .expect("extended init req"),
        )
        .await;
    assert_eq!(init_extended_resp.status(), StatusCode::OK);
    let session_extended = init_extended_resp
        .headers()
        .get("mcp-session-id")
        .expect("mcp-session-id")
        .to_str()
        .expect("session header")
        .to_string();
    let init_extended_json = parse_sse_or_json(&body_text(init_extended_resp).await);
    assert_eq!(
        init_extended_json["result"]["capabilities"]["tools"]["listChanged"],
        json!(true)
    );

    let list_extended_legacy_resp = host_extended
        .handle(
            Request::builder()
                .method(Method::POST)
                .uri("/mcp")
                .header(HOST, "mcp-nession.bestnathan.top")
                .header(AUTHORIZATION, format!("Bearer {access_2}"))
                .header("mcp-session-id", &session_extended)
                .header("mcp-protocol-version", "2025-03-26")
                .header(CONTENT_TYPE, "application/json")
                .header("accept", "application/json, text/event-stream")
                .body(Full::new(Bytes::from(
                    json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}).to_string(),
                )))
                .expect("extended legacy list req"),
        )
        .await;
    assert_eq!(list_extended_legacy_resp.status(), StatusCode::OK);
    let list_extended_legacy_json = parse_sse_or_json(&body_text(list_extended_legacy_resp).await);
    let tools_extended_legacy = list_extended_legacy_json["result"]["tools"]
        .as_array()
        .expect("tools");
    assert_eq!(tools_extended_legacy.len(), expected_extended);
    assert_eq!(
        tools_extended_legacy
            .iter()
            .filter(|t| t["name"]
                .as_str()
                .unwrap_or_default()
                .starts_with("nession_chrome_"))
            .count(),
        23
    );

    let list_extended_modern_resp = host_extended
        .handle(
            Request::builder()
                .method(Method::POST)
                .uri("/mcp")
                .header(HOST, "mcp-nession.bestnathan.top")
                .header(AUTHORIZATION, format!("Bearer {access_2}"))
                .header("mcp-protocol-version", "2026-07-28")
                .header("mcp-method", "tools/list")
                .header(CONTENT_TYPE, "application/json")
                .header("accept", "application/json, text/event-stream")
                .body(Full::new(Bytes::from(
                    json!({
                        "jsonrpc": "2.0",
                        "id": 2,
                        "method": "tools/list",
                        "params": {
                            "_meta": {
                                "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                                "io.modelcontextprotocol/clientCapabilities": {}
                            }
                        }
                    })
                    .to_string(),
                )))
                .expect("extended modern list req"),
        )
        .await;
    assert_eq!(list_extended_modern_resp.status(), StatusCode::OK);
    let list_extended_modern_json = parse_sse_or_json(&body_text(list_extended_modern_resp).await);
    let tools_extended_modern = list_extended_modern_json["result"]["tools"]
        .as_array()
        .expect("tools");
    assert_eq!(tools_extended_modern.len(), expected_extended);
    assert_eq!(
        tools_extended_modern
            .iter()
            .filter(|t| t["name"]
                .as_str()
                .unwrap_or_default()
                .starts_with("nession_chrome_"))
            .count(),
        23
    );
}
