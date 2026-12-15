//! Embedded OAuth Authorization Server HTTP router (`#5095`).
//!
//! Serves only the exact allowlisted metadata and OAuth endpoints, enforcing
//! Host and Origin policies across every route.

use std::sync::Arc;

use http::header::{CACHE_CONTROL, CONTENT_TYPE, HOST, ORIGIN};
use http::{Method, Request, Response, StatusCode};
use http_body::Body as HttpBody;

use crate::auth::{AccessTokenSigner, LoginCredentialResolver, OAuthResourceAuthorizer};

use super::authorize::{self, full_body, plain_error, OAuthBody};
use super::client::ClientMetadataFetcher;
use super::metadata::{AuthorizationServerMetadata, ProtectedResourceMetadata};
use super::state::OAuthState;
use super::telemetry::OAuthTelemetry;
use super::token;
use super::types::OAuthServerConfig;

/// Embedded OAuth 2.1 Authorization Server composed alongside Standalone MCP.
#[derive(Clone)]
pub struct OAuthServer {
    config: Arc<OAuthServerConfig>,
    resolver: Arc<dyn LoginCredentialResolver>,
    fetcher: Arc<dyn ClientMetadataFetcher>,
    signer: AccessTokenSigner,
    state: Arc<OAuthState>,
    telemetry: OAuthTelemetry,
}

impl OAuthServer {
    /// Construct an embedded OAuth server with explicit collaborators.
    pub fn new(
        config: OAuthServerConfig,
        resolver: Arc<dyn LoginCredentialResolver>,
        fetcher: Arc<dyn ClientMetadataFetcher>,
        signer: AccessTokenSigner,
        state: OAuthState,
    ) -> Self {
        Self {
            config: Arc::new(config),
            resolver,
            fetcher,
            signer,
            state: Arc::new(state),
            telemetry: OAuthTelemetry::disabled(),
        }
    }

    /// Attach process-owned [`OAuthTelemetry`] (`#4505` SC-05).
    pub fn with_telemetry(mut self, telemetry: OAuthTelemetry) -> Self {
        self.telemetry = telemetry;
        self
    }

    /// Build the corresponding stateless resource-server verifier for MCP.
    pub fn resource_authorizer(&self) -> OAuthResourceAuthorizer {
        OAuthResourceAuthorizer {
            verifier: self.signer.verifier(),
            expected_issuer: self.config.issuer.as_str().to_string(),
            expected_resource: self.config.resource.as_str().to_string(),
            resource_metadata_url: format!(
                "{}{}",
                self.config.issuer.as_str(),
                self.config.paths.protected_resource_metadata
            ),
            telemetry: self.telemetry.clone(),
        }
    }

    /// Whether `path` belongs to this OAuth server.
    pub fn handles_path(&self, path: &str) -> bool {
        self.config.paths.matches(path)
    }

    /// Handle one HTTP request targeting an OAuth or metadata endpoint.
    pub async fn handle<B>(&self, request: Request<B>) -> Response<OAuthBody>
    where
        B: HttpBody + Send + 'static,
        B::Data: Send + 'static,
        B::Error: std::fmt::Display,
    {
        if !self.host_allowed(&request) {
            return plain_error(StatusCode::MISDIRECTED_REQUEST, "host not allowed");
        }

        let path = request.uri().path().to_string();
        let method = request.method().clone();

        if path == self.config.paths.protected_resource_metadata
            || path == self.config.paths.protected_resource_metadata_root
        {
            if !self.origin_allowed_for_api(&request) {
                return plain_error(StatusCode::FORBIDDEN, "origin not allowed");
            }
            if method != Method::GET {
                return method_not_allowed("GET");
            }
            let doc = ProtectedResourceMetadata::new(&self.config.resource, &self.config.issuer);
            return json_metadata_response(&doc);
        }

        if path == self.config.paths.authorization_server_metadata {
            if !self.origin_allowed_for_api(&request) {
                return plain_error(StatusCode::FORBIDDEN, "origin not allowed");
            }
            if method != Method::GET {
                return method_not_allowed("GET");
            }
            let doc = AuthorizationServerMetadata::new(&self.config.issuer);
            return json_metadata_response(&doc);
        }

        if path == self.config.paths.authorize {
            return match method {
                Method::GET => {
                    authorize::handle_get(
                        request,
                        &self.config,
                        self.fetcher.as_ref(),
                        &self.state,
                        &self.telemetry,
                    )
                    .await
                }
                Method::POST => {
                    authorize::handle_post(
                        request,
                        &self.config,
                        self.resolver.as_ref(),
                        &self.state,
                        &self.telemetry,
                    )
                    .await
                }
                _ => method_not_allowed("GET, POST"),
            };
        }

        if path == self.config.paths.token {
            if !self.origin_allowed_for_api(&request) {
                self.telemetry.record_token_outcome(
                    super::telemetry::OAuthGrantType::Missing,
                    super::telemetry::OAuthTokenResult::Error,
                    super::telemetry::OAuthErrorClass::OriginRejected,
                    super::telemetry::OAuthClientFamily::Unknown,
                    std::time::Duration::ZERO,
                );
                return plain_error(StatusCode::FORBIDDEN, "origin not allowed");
            }
            if method != Method::POST {
                return method_not_allowed("POST");
            }
            return token::handle_post(
                request,
                &self.config,
                &self.signer,
                &self.state,
                &self.telemetry,
            )
            .await;
        }

        plain_error(StatusCode::NOT_FOUND, "not found")
    }

    fn host_allowed<B>(&self, request: &Request<B>) -> bool {
        if self.config.allowed_hosts.is_empty() {
            return true;
        }
        let Some(host_header) = request.headers().get(HOST) else {
            return false;
        };
        let Ok(host_raw) = host_header.to_str() else {
            return false;
        };
        let host_only = strip_port(host_raw.trim());
        self.config.allowed_hosts.iter().any(|allowed| {
            let allowed_trimmed = allowed.trim();
            allowed_trimmed.eq_ignore_ascii_case(host_raw.trim())
                || strip_port(allowed_trimmed).eq_ignore_ascii_case(host_only)
        })
    }

    fn origin_allowed_for_api<B>(&self, request: &Request<B>) -> bool {
        let Some(origin) = request.headers().get(ORIGIN) else {
            return true;
        };
        let Ok(origin_str) = origin.to_str() else {
            return false;
        };
        self.config
            .allowed_origins
            .iter()
            .any(|allowed| allowed == origin_str)
    }
}

fn strip_port(authority: &str) -> &str {
    if let Some(rest) = authority.strip_prefix('[') {
        rest.split(']').next().unwrap_or(authority)
    } else {
        authority
            .rsplit_once(':')
            .map_or(authority, |(host, _)| host)
    }
}

fn json_metadata_response<T: serde::Serialize>(doc: &T) -> Response<OAuthBody> {
    let body = serde_json::to_vec(doc).unwrap_or_default();
    Response::builder()
        .status(StatusCode::OK)
        .header(CONTENT_TYPE, "application/json")
        .header(CACHE_CONTROL, "public, max-age=300")
        .header("X-Content-Type-Options", "nosniff")
        .body(full_body(body))
        .unwrap_or_else(|_| Response::new(full_body("")))
}

fn method_not_allowed(allow: &'static str) -> Response<OAuthBody> {
    Response::builder()
        .status(StatusCode::METHOD_NOT_ALLOWED)
        .header("Allow", allow)
        .header(CACHE_CONTROL, "no-store")
        .body(full_body(""))
        .unwrap_or_else(|_| Response::new(full_body("")))
}
