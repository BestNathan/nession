//! Minimal local HTTP harness for real-Chromium Playwright OAuth CSP E2E tests.
//!
//! Serves the real [`nession_mcp::oauth::OAuthServer`] routes behind an external
//! HTTPS terminator (e.g. Playwright's local TLS reverse proxy) with isolated
//! test-only credentials and deterministic in-memory CIMD client fixtures.

use std::collections::HashMap;
use std::convert::Infallible;
use std::io::Write as _;
use std::net::SocketAddr;
use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
use http::{Request, Response, StatusCode};
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;

use nession_mcp::auth::{AccessTokenSigner, StaticRootLoginResolver};
use nession_mcp::oauth::client::{validate_client_id_url, validate_client_metadata};
use nession_mcp::oauth::{
    ClientMetadata, ClientMetadataError, ClientMetadataFetcher, IssuerUri, OAuthServer,
    OAuthServerConfig, OAuthState, OAuthStateConfig, ValidatedClient,
};
use nession_protocol::TokenVerifier;

struct HarnessCimdFetcher {
    clients: HashMap<String, ClientMetadata>,
}

impl HarnessCimdFetcher {
    fn new(external_redirect_uri: String) -> Self {
        let mut clients = HashMap::new();
        clients.insert(
            "https://chatgpt.example/oauth/client.json".to_string(),
            ClientMetadata {
                client_id: "https://chatgpt.example/oauth/client.json".to_string(),
                client_name: Some("ChatGPT Test Fixture".to_string()),
                redirect_uris: vec![external_redirect_uri],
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
        clients.insert(
            "https://codex.example/oauth/client.json".to_string(),
            ClientMetadata {
                client_id: "https://codex.example/oauth/client.json".to_string(),
                client_name: Some("Codex Test Fixture".to_string()),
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
        Self { clients }
    }
}

#[async_trait]
impl ClientMetadataFetcher for HarnessCimdFetcher {
    async fn fetch_client(&self, client_id: &str) -> Result<ValidatedClient, ClientMetadataError> {
        let (_url, origin) = validate_client_id_url(client_id)?;
        let meta = self.clients.get(client_id).cloned().ok_or_else(|| {
            ClientMetadataError::FetchFailed("unknown test client_id".to_string())
        })?;
        validate_client_metadata(client_id, origin, meta)
    }
}

fn arg_value(args: &[String], flag: &str) -> Option<String> {
    args.windows(2)
        .find(|pair| pair.first().map(String::as_str) == Some(flag))
        .and_then(|pair| pair.get(1).cloned())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    let issuer_raw =
        arg_value(&args, "--issuer").ok_or("missing required --issuer https://127.0.0.1:<port>")?;
    let login_token = arg_value(&args, "--login-token")
        .unwrap_or_else(|| "isolated-e2e-oauth-test-token".to_string());
    let external_redirect = arg_value(&args, "--external-redirect")
        .unwrap_or_else(|| "https://chatgpt.example/connector_platform_oauth_redirect".to_string());

    let issuer = IssuerUri::parse(&issuer_raw)?;
    let resource = issuer.derive_embedded_resource("/mcp")?;
    let config = OAuthServerConfig::new(
        issuer,
        resource,
        "/mcp",
        vec!["127.0.0.1".to_string()],
        Vec::new(),
    );
    let resolver = Arc::new(StaticRootLoginResolver::new(TokenVerifier::new(
        login_token,
    )));
    let fetcher = Arc::new(HarnessCimdFetcher::new(external_redirect));
    let signer = AccessTokenSigner::generate_ephemeral()?;
    let state = OAuthState::new(OAuthStateConfig::default());
    let oauth = Arc::new(OAuthServer::new(config, resolver, fetcher, signer, state));

    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).await?;
    let port = listener.local_addr()?.port();
    println!("{{\"http_port\":{port}}}");
    std::io::stdout().flush()?;

    loop {
        let (stream, _) = listener.accept().await?;
        let oauth = Arc::clone(&oauth);
        tokio::spawn(async move {
            let io = TokioIo::new(stream);
            let svc = service_fn(move |req: Request<Incoming>| {
                let oauth = Arc::clone(&oauth);
                async move {
                    let resp: Response<BoxBody<Bytes, Infallible>> =
                        if oauth.handles_path(req.uri().path()) {
                            oauth.handle(req).await
                        } else {
                            Response::builder()
                                .status(StatusCode::NOT_FOUND)
                                .body(Full::new(Bytes::from_static(b"not found")).boxed())
                                .unwrap_or_else(|_| {
                                    Response::new(Full::new(Bytes::from_static(b"")).boxed())
                                })
                        };
                    Ok::<_, Infallible>(resp)
                }
            });
            let _ = http1::Builder::new().serve_connection(io, svc).await;
        });
    }
}
