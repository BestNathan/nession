//! POST `/oauth/token` handler (`#5095`).
//!
//! Supports `grant_type=authorization_code` (with PKCE S256, exact client_id,
//! redirect_uri, and RFC 8707 resource validation) and `grant_type=refresh_token`
//! (with atomic rotation and replay family revocation). Never logs secrets,
//! codes, verifiers, or tokens.

use http::header::{AUTHORIZATION, CACHE_CONTROL, CONTENT_TYPE, PRAGMA};
use http::{Request, Response, StatusCode};
use http_body::Body as HttpBody;
use serde::Serialize;
use tracing::warn;
use uuid::Uuid;

use crate::auth::verifier::current_unix_secs;
use crate::auth::{AccessTokenClaims, AccessTokenSigner};

use super::authorize::{full_body, parse_urlencoded, read_bounded_body, OAuthBody};
use super::state::{ConsumedGrant, OAuthState, StateError};
use super::types::OAuthServerConfig;

/// Maximum POST token request body (16 KiB).
const MAX_TOKEN_BODY_BYTES: usize = 16 * 1024;

#[derive(Debug, Serialize)]
struct TokenSuccessResponse {
    access_token: String,
    token_type: &'static str,
    expires_in: u64,
    scope: String,
    refresh_token: String,
}

#[derive(Debug, Serialize)]
struct TokenErrorResponse {
    error: &'static str,
    error_description: &'static str,
}

/// Handle `POST /oauth/token`.
pub async fn handle_post<B>(
    request: Request<B>,
    config: &OAuthServerConfig,
    signer: &AccessTokenSigner,
    state: &OAuthState,
) -> Response<OAuthBody>
where
    B: HttpBody + Send + 'static,
    B::Data: Send + 'static,
    B::Error: std::fmt::Display,
{
    if state.check_token_rate_limit().is_err() {
        return oauth_error(
            StatusCode::TOO_MANY_REQUESTS,
            "temporarily_unavailable",
            "rate limit exceeded",
        );
    }

    if request.headers().contains_key(AUTHORIZATION) {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_client",
            "Authorization header is not accepted for token_endpoint_auth_method none",
        );
    }

    let content_type_ok = request
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value.split(';').next().is_some_and(|media| {
                media
                    .trim()
                    .eq_ignore_ascii_case("application/x-www-form-urlencoded")
            })
        });
    if !content_type_ok {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "Content-Type must be application/x-www-form-urlencoded",
        );
    }

    let body = match read_bounded_body(request.into_body(), MAX_TOKEN_BODY_BYTES).await {
        Ok(body) => body,
        Err(StatusCode::PAYLOAD_TOO_LARGE) => {
            return oauth_error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "invalid_request",
                "request body too large",
            );
        }
        Err(_) => {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "failed to read request body",
            );
        }
    };

    let Ok(body_str) = std::str::from_utf8(&body) else {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "request body must be UTF-8",
        );
    };
    let form = parse_urlencoded(body_str);

    if form.contains_key("client_secret")
        || form.contains_key("client_assertion")
        || form.contains_key("client_assertion_type")
    {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_client",
            "client credentials or assertions are not accepted for token_endpoint_auth_method none",
        );
    }

    let Some(grant_type) = form.get("grant_type").map(String::as_str) else {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "grant_type is required",
        );
    };

    match grant_type {
        "authorization_code" => handle_authorization_code(&form, config, signer, state),
        "refresh_token" => handle_refresh_token(&form, config, signer, state),
        _ => oauth_error(
            StatusCode::BAD_REQUEST,
            "unsupported_grant_type",
            "supported grant types are authorization_code and refresh_token",
        ),
    }
}

fn handle_authorization_code(
    form: &std::collections::HashMap<String, String>,
    config: &OAuthServerConfig,
    signer: &AccessTokenSigner,
    state: &OAuthState,
) -> Response<OAuthBody> {
    let Some(code) = form.get("code").filter(|v| !v.is_empty()) else {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "code is required",
        );
    };
    let Some(client_id) = form.get("client_id").filter(|v| !v.is_empty()) else {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "client_id is required",
        );
    };
    let Some(redirect_uri) = form.get("redirect_uri").filter(|v| !v.is_empty()) else {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "redirect_uri is required",
        );
    };
    let Some(code_verifier) = form.get("code_verifier").filter(|v| !v.is_empty()) else {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "code_verifier is required",
        );
    };
    let Some(resource) = form.get("resource").filter(|v| !v.is_empty()) else {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_target",
            "resource is required",
        );
    };
    if resource != config.resource.as_str() {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_target",
            "resource does not match this MCP server",
        );
    }

    let grant = match state.exchange_authorization_code(
        code,
        client_id,
        redirect_uri,
        resource,
        code_verifier,
    ) {
        Ok(grant) => grant,
        Err(StateError::CapacityExceeded) => {
            return oauth_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "temporarily_unavailable",
                "authorization server is at capacity",
            );
        }
        Err(_) => {
            warn!("OAuth token exchange rejected: invalid_grant");
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_grant",
                "invalid, expired, or already used authorization code",
            );
        }
    };

    mint_token_response(grant, config, signer)
}

fn handle_refresh_token(
    form: &std::collections::HashMap<String, String>,
    config: &OAuthServerConfig,
    signer: &AccessTokenSigner,
    state: &OAuthState,
) -> Response<OAuthBody> {
    let Some(refresh_token) = form.get("refresh_token").filter(|v| !v.is_empty()) else {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "refresh_token is required",
        );
    };
    let client_id = form
        .get("client_id")
        .filter(|v| !v.is_empty())
        .map(String::as_str);
    let resource = form
        .get("resource")
        .filter(|v| !v.is_empty())
        .map(String::as_str);
    let scope = form
        .get("scope")
        .filter(|v| !v.is_empty())
        .map(String::as_str);

    if let Some(res) = resource {
        if res != config.resource.as_str() {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_target",
                "resource does not match this MCP server",
            );
        }
    }

    let grant = match state.rotate_refresh_token(refresh_token, client_id, resource, scope) {
        Ok(grant) => grant,
        Err(StateError::RefreshReplayDetected) => {
            warn!("OAuth refresh token replay detected; revoked refresh token family");
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_grant",
                "refresh token replay detected; reauthorization required",
            );
        }
        Err(StateError::InvalidScope) => {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_scope",
                "requested scope exceeds granted scope",
            );
        }
        Err(StateError::CapacityExceeded) => {
            return oauth_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "temporarily_unavailable",
                "authorization server is at capacity",
            );
        }
        Err(_) => {
            warn!("OAuth refresh token exchange rejected: invalid_grant");
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_grant",
                "invalid or expired refresh token",
            );
        }
    };

    mint_token_response(grant, config, signer)
}

fn mint_token_response(
    grant: ConsumedGrant,
    config: &OAuthServerConfig,
    signer: &AccessTokenSigner,
) -> Response<OAuthBody> {
    let now = current_unix_secs();
    let expires_in = config.access_token_ttl.as_secs();
    let scope_str = grant.scopes.join(" ");
    let claims = AccessTokenClaims {
        iss: config.issuer.as_str().to_string(),
        aud: grant.resource,
        sub: grant.principal_id.as_str().to_string(),
        principal_kind: grant.principal_kind.as_str().to_string(),
        client_id: grant.client_id,
        credential_id: grant.credential_id.as_str().to_string(),
        grant_id: grant.grant_id,
        scope: scope_str.clone(),
        permission_ceiling: grant.permission_ceiling.as_str().to_string(),
        iat: now,
        exp: now.saturating_add(expires_in),
        jti: Uuid::new_v4().to_string(),
    };

    let Ok(access_token) = signer.sign(&claims) else {
        return oauth_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            "failed to sign access token",
        );
    };

    let payload = TokenSuccessResponse {
        access_token,
        token_type: "Bearer",
        expires_in,
        scope: scope_str,
        refresh_token: grant.refresh_token,
    };

    let body = serde_json::to_vec(&payload).unwrap_or_default();
    Response::builder()
        .status(StatusCode::OK)
        .header(CONTENT_TYPE, "application/json")
        .header(CACHE_CONTROL, "no-store")
        .header(PRAGMA, "no-cache")
        .body(full_body(body))
        .unwrap_or_else(|_| Response::new(full_body("")))
}

fn oauth_error(
    status: StatusCode,
    error: &'static str,
    error_description: &'static str,
) -> Response<OAuthBody> {
    let payload = TokenErrorResponse {
        error,
        error_description,
    };
    let body = serde_json::to_vec(&payload).unwrap_or_default();
    Response::builder()
        .status(status)
        .header(CONTENT_TYPE, "application/json")
        .header(CACHE_CONTROL, "no-store")
        .header(PRAGMA, "no-cache")
        .body(full_body(body))
        .unwrap_or_else(|_| Response::new(full_body("")))
}
