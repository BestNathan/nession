//! GET and POST `/oauth/authorize` handlers (`#5095`).
//!
//! Renders a local, self-contained HTML login/consent page, enforces CSRF
//! double-submit cookie + same-origin POST verification, authenticates via
//! [`LoginCredentialResolver`], and redirects only to validated CIMD redirect
//! URIs with RFC 9207 `iss` parameter.

use std::collections::HashMap;
use std::convert::Infallible;

use bytes::Bytes;
use http::header::{
    CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, COOKIE, LOCATION, ORIGIN, PRAGMA,
    REFERRER_POLICY, SET_COOKIE,
};
use http::{Request, Response, StatusCode};
use http_body::Body as HttpBody;
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt, Full};
use tracing::warn;
use url::Url;

use crate::auth::{LoginCredentialResolver, SCOPE_MCP};

use super::client::ClientMetadataFetcher;
use super::state::{is_valid_pkce_s256_challenge, OAuthState, PendingAuthorization, StateError};
use super::telemetry::{
    OAuthAuthorizeOperation, OAuthAuthorizeResult, OAuthClientFamily, OAuthErrorClass,
    OAuthTelemetry,
};
use super::types::OAuthServerConfig;

/// Embedded local HTML template (no external scripts, stylesheets, or assets).
const AUTHORIZE_HTML: &str = include_str!("../../assets/oauth/authorize.html");
/// Same-origin CSRF cookie name scoped to `/oauth/authorize`.
pub const CSRF_COOKIE_NAME: &str = "nession_oauth_csrf";
/// Maximum POST form body size (16 KiB).
const MAX_FORM_BODY_BYTES: usize = 16 * 1024;
/// Fallback strict Content-Security-Policy for the authorize HTML page.
const AUTHORIZE_CSP: &str =
    "default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'";

/// Derive a canonical CSP origin (`scheme://host[:port]`) from an already-validated
/// [`PendingAuthorization::redirect_uri`].
///
/// Chromium enforces CSP3 `form-action` on `303 See Other` redirect targets after
/// a native HTML `<form method="POST">` submission. Allowing `'self'` plus only
/// the exact validated callback origin lets Chromium complete the OAuth redirect
/// while still blocking form submissions and redirects to any other origin.
pub(crate) fn csp_origin_from_validated_redirect_uri(
    redirect_uri: &str,
) -> Result<String, &'static str> {
    let url = Url::parse(redirect_uri).map_err(|_| "invalid redirect_uri URL")?;
    let scheme = url.scheme();
    if scheme != "https" && scheme != "http" {
        return Err("unsupported redirect_uri scheme for CSP form-action");
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("redirect_uri must not contain userinfo");
    }
    let host = url.host_str().ok_or("redirect_uri missing host")?;
    if host.is_empty() {
        return Err("redirect_uri missing host");
    }
    if scheme == "http" && !matches!(host, "localhost" | "127.0.0.1" | "[::1]") {
        return Err("http redirect_uri must be a canonical loopback host");
    }

    let origin = match url.port() {
        Some(port) => format!("{scheme}://{host}:{port}"),
        None => format!("{scheme}://{host}"),
    };

    if !origin
        .bytes()
        .all(|b| b.is_ascii_graphic() && !matches!(b, b';' | b',' | b'\'' | b'"' | b'*' | b'\\'))
    {
        return Err("redirect_uri origin contains disallowed CSP characters");
    }
    if http::HeaderValue::from_str(&origin).is_err() {
        return Err("redirect_uri origin is not a valid HTTP header value");
    }

    Ok(origin)
}

fn build_authorize_csp(validated_redirect_uri: &str) -> String {
    match csp_origin_from_validated_redirect_uri(validated_redirect_uri) {
        Ok(origin) => format!(
            "default-src 'none'; style-src 'unsafe-inline'; form-action 'self' {origin}; frame-ancestors 'none'; base-uri 'none'"
        ),
        Err(_) => AUTHORIZE_CSP.to_string(),
    }
}

pub(crate) type OAuthBody = BoxBody<Bytes, Infallible>;

/// Handle `GET /oauth/authorize`.
pub async fn handle_get<B>(
    request: Request<B>,
    config: &OAuthServerConfig,
    fetcher: &dyn ClientMetadataFetcher,
    state: &OAuthState,
    telemetry: &OAuthTelemetry,
) -> Response<OAuthBody> {
    if state.check_authorize_rate_limit().is_err() {
        telemetry.record_authorization(
            OAuthAuthorizeOperation::AuthorizeGet,
            OAuthAuthorizeResult::Error,
            OAuthErrorClass::RateLimited,
            OAuthClientFamily::Unknown,
        );
        return plain_error(StatusCode::TOO_MANY_REQUESTS, "rate limit exceeded");
    }

    let params = parse_urlencoded(request.uri().query().unwrap_or_default());

    let Some(client_id) = params.get("client_id").filter(|value| !value.is_empty()) else {
        telemetry.record_authorization(
            OAuthAuthorizeOperation::AuthorizeGet,
            OAuthAuthorizeResult::Error,
            OAuthErrorClass::InvalidRequest,
            OAuthClientFamily::Unknown,
        );
        return plain_error(StatusCode::BAD_REQUEST, "missing client_id");
    };
    let Some(redirect_uri) = params.get("redirect_uri").filter(|value| !value.is_empty()) else {
        telemetry.record_authorization(
            OAuthAuthorizeOperation::AuthorizeGet,
            OAuthAuthorizeResult::Error,
            OAuthErrorClass::InvalidRequest,
            OAuthClientFamily::Unknown,
        );
        return plain_error(StatusCode::BAD_REQUEST, "missing redirect_uri");
    };

    // Validate CIMD client_id and exact redirect_uri BEFORE any redirect is allowed.
    let client = match fetcher.fetch_client(client_id).await {
        Ok(client) => client,
        Err(error) => {
            warn!(reason = %error, "OAuth authorize rejected invalid CIMD client");
            telemetry.record_authorization(
                OAuthAuthorizeOperation::AuthorizeGet,
                OAuthAuthorizeResult::Error,
                OAuthErrorClass::InvalidClient,
                OAuthClientFamily::Unknown,
            );
            return plain_error(
                StatusCode::BAD_REQUEST,
                "invalid client_id or client metadata",
            );
        }
    };
    let client_family = OAuthClientFamily::from_validated_client_id(&client.client_id);
    if !client.allows_redirect_uri(redirect_uri) {
        warn!("OAuth authorize rejected unregistered redirect_uri");
        telemetry.record_authorization(
            OAuthAuthorizeOperation::AuthorizeGet,
            OAuthAuthorizeResult::Error,
            OAuthErrorClass::InvalidRequest,
            client_family,
        );
        return plain_error(StatusCode::BAD_REQUEST, "invalid redirect_uri");
    }

    let client_state = params.get("state").map(String::as_str);

    // From this point on, redirect_uri is verified and protocol errors redirect with `iss` (RFC 9207).
    if params.get("response_type").map(String::as_str) != Some("code") {
        telemetry.record_authorization(
            OAuthAuthorizeOperation::AuthorizeGet,
            OAuthAuthorizeResult::Error,
            OAuthErrorClass::UnsupportedResponseType,
            client_family,
        );
        return redirect_error(
            redirect_uri,
            "unsupported_response_type",
            "only response_type=code is supported",
            client_state,
            config.issuer.as_str(),
        );
    }

    if params.get("code_challenge_method").map(String::as_str) != Some("S256") {
        telemetry.record_authorization(
            OAuthAuthorizeOperation::AuthorizeGet,
            OAuthAuthorizeResult::Error,
            OAuthErrorClass::InvalidRequest,
            client_family,
        );
        return redirect_error(
            redirect_uri,
            "invalid_request",
            "PKCE S256 code_challenge_method is required",
            client_state,
            config.issuer.as_str(),
        );
    }

    let Some(code_challenge) = params
        .get("code_challenge")
        .filter(|value| is_valid_pkce_s256_challenge(value))
    else {
        telemetry.record_authorization(
            OAuthAuthorizeOperation::AuthorizeGet,
            OAuthAuthorizeResult::Error,
            OAuthErrorClass::InvalidRequest,
            client_family,
        );
        return redirect_error(
            redirect_uri,
            "invalid_request",
            "valid S256 code_challenge is required",
            client_state,
            config.issuer.as_str(),
        );
    };

    let Some(resource) = params.get("resource").filter(|value| !value.is_empty()) else {
        telemetry.record_authorization(
            OAuthAuthorizeOperation::AuthorizeGet,
            OAuthAuthorizeResult::Error,
            OAuthErrorClass::InvalidTarget,
            client_family,
        );
        return redirect_error(
            redirect_uri,
            "invalid_target",
            "resource parameter is required",
            client_state,
            config.issuer.as_str(),
        );
    };
    if resource != config.resource.as_str() {
        telemetry.record_authorization(
            OAuthAuthorizeOperation::AuthorizeGet,
            OAuthAuthorizeResult::Error,
            OAuthErrorClass::InvalidTarget,
            client_family,
        );
        return redirect_error(
            redirect_uri,
            "invalid_target",
            "requested resource does not match this MCP server",
            client_state,
            config.issuer.as_str(),
        );
    }

    let scopes = match parse_and_validate_scopes(params.get("scope").map(String::as_str)) {
        Ok(scopes) => scopes,
        Err(description) => {
            telemetry.record_authorization(
                OAuthAuthorizeOperation::AuthorizeGet,
                OAuthAuthorizeResult::Error,
                OAuthErrorClass::InvalidScope,
                client_family,
            );
            return redirect_error(
                redirect_uri,
                "invalid_scope",
                description,
                client_state,
                config.issuer.as_str(),
            );
        }
    };

    let pending = match state.create_pending_request(
        client.client_id,
        client.client_origin,
        client.client_name,
        redirect_uri.to_string(),
        resource.to_string(),
        scopes,
        client_state.map(ToString::to_string),
        code_challenge.to_string(),
    ) {
        Ok(pending) => pending,
        Err(StateError::CapacityExceeded) => {
            telemetry.record_authorization(
                OAuthAuthorizeOperation::AuthorizeGet,
                OAuthAuthorizeResult::Error,
                OAuthErrorClass::CapacityExceeded,
                client_family,
            );
            return redirect_error(
                redirect_uri,
                "temporarily_unavailable",
                "authorization server is at capacity",
                client_state,
                config.issuer.as_str(),
            );
        }
        Err(_) => {
            telemetry.record_authorization(
                OAuthAuthorizeOperation::AuthorizeGet,
                OAuthAuthorizeResult::Error,
                OAuthErrorClass::ServerError,
                client_family,
            );
            return redirect_error(
                redirect_uri,
                "server_error",
                "unable to initialize authorization transaction",
                client_state,
                config.issuer.as_str(),
            );
        }
    };

    render_authorize_page(&pending, None, StatusCode::OK, true)
}

/// Handle `POST /oauth/authorize`.
pub async fn handle_post<B>(
    request: Request<B>,
    config: &OAuthServerConfig,
    resolver: &dyn LoginCredentialResolver,
    state: &OAuthState,
    telemetry: &OAuthTelemetry,
) -> Response<OAuthBody>
where
    B: HttpBody + Send + 'static,
    B::Data: Send + 'static,
    B::Error: std::fmt::Display,
{
    if state.check_authorize_rate_limit().is_err() {
        telemetry.record_authorization(
            OAuthAuthorizeOperation::AuthorizePost,
            OAuthAuthorizeResult::Error,
            OAuthErrorClass::RateLimited,
            OAuthClientFamily::Unknown,
        );
        return plain_error(StatusCode::TOO_MANY_REQUESTS, "rate limit exceeded");
    }

    // Same-origin CSRF defense: if Origin is present, it MUST equal the configured issuer origin.
    if let Some(origin) = request.headers().get(ORIGIN) {
        let Ok(origin_str) = origin.to_str() else {
            telemetry.record_authorization(
                OAuthAuthorizeOperation::AuthorizePost,
                OAuthAuthorizeResult::Error,
                OAuthErrorClass::OriginRejected,
                OAuthClientFamily::Unknown,
            );
            return plain_error(StatusCode::FORBIDDEN, "invalid origin");
        };
        if origin_str != config.issuer.as_str() {
            telemetry.record_authorization(
                OAuthAuthorizeOperation::AuthorizePost,
                OAuthAuthorizeResult::Error,
                OAuthErrorClass::OriginRejected,
                OAuthClientFamily::Unknown,
            );
            return plain_error(
                StatusCode::FORBIDDEN,
                "cross-origin form submission rejected",
            );
        }
    }
    if let Some(fetch_site) = request.headers().get("sec-fetch-site") {
        let Ok(site_str) = fetch_site.to_str() else {
            telemetry.record_authorization(
                OAuthAuthorizeOperation::AuthorizePost,
                OAuthAuthorizeResult::Error,
                OAuthErrorClass::OriginRejected,
                OAuthClientFamily::Unknown,
            );
            return plain_error(StatusCode::FORBIDDEN, "invalid Sec-Fetch-Site header");
        };
        if site_str != "same-origin" {
            telemetry.record_authorization(
                OAuthAuthorizeOperation::AuthorizePost,
                OAuthAuthorizeResult::Error,
                OAuthErrorClass::OriginRejected,
                OAuthClientFamily::Unknown,
            );
            return plain_error(StatusCode::FORBIDDEN, "cross-site form submission rejected");
        }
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
        telemetry.record_authorization(
            OAuthAuthorizeOperation::AuthorizePost,
            OAuthAuthorizeResult::Error,
            OAuthErrorClass::InvalidRequest,
            OAuthClientFamily::Unknown,
        );
        return plain_error(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Content-Type must be application/x-www-form-urlencoded",
        );
    }

    let Some(cookie_csrf) = extract_cookie(request.headers().get_all(COOKIE), CSRF_COOKIE_NAME)
    else {
        telemetry.record_authorization(
            OAuthAuthorizeOperation::AuthorizePost,
            OAuthAuthorizeResult::Error,
            OAuthErrorClass::CsrfRejected,
            OAuthClientFamily::Unknown,
        );
        return plain_error(StatusCode::FORBIDDEN, "missing CSRF cookie");
    };

    let body = match read_bounded_body(request.into_body(), MAX_FORM_BODY_BYTES).await {
        Ok(body) => body,
        Err(status) => {
            telemetry.record_authorization(
                OAuthAuthorizeOperation::AuthorizePost,
                OAuthAuthorizeResult::Error,
                OAuthErrorClass::InvalidRequest,
                OAuthClientFamily::Unknown,
            );
            return plain_error(status, "invalid or oversized request body");
        }
    };
    let Ok(body_str) = std::str::from_utf8(&body) else {
        telemetry.record_authorization(
            OAuthAuthorizeOperation::AuthorizePost,
            OAuthAuthorizeResult::Error,
            OAuthErrorClass::InvalidRequest,
            OAuthClientFamily::Unknown,
        );
        return plain_error(StatusCode::BAD_REQUEST, "request body must be UTF-8");
    };

    // Only accept transaction_id, csrf_token, action, and token.
    // Never allow POST to override client_id, redirect_uri, resource, scope, or challenge.
    let form = parse_urlencoded(body_str);
    let Some(transaction_id) = form.get("transaction_id").filter(|value| !value.is_empty()) else {
        telemetry.record_authorization(
            OAuthAuthorizeOperation::AuthorizePost,
            OAuthAuthorizeResult::Error,
            OAuthErrorClass::InvalidRequest,
            OAuthClientFamily::Unknown,
        );
        return plain_error(StatusCode::BAD_REQUEST, "missing transaction_id");
    };
    let Some(form_csrf) = form.get("csrf_token").filter(|value| !value.is_empty()) else {
        telemetry.record_authorization(
            OAuthAuthorizeOperation::AuthorizePost,
            OAuthAuthorizeResult::Error,
            OAuthErrorClass::CsrfRejected,
            OAuthClientFamily::Unknown,
        );
        return plain_error(StatusCode::FORBIDDEN, "missing csrf_token");
    };
    let action = form.get("action").map(String::as_str).unwrap_or("approve");

    if action == "cancel" {
        let pending = match state.consume_pending_request(transaction_id, form_csrf, &cookie_csrf) {
            Ok(pending) => pending,
            Err(StateError::InvalidCsrf) => {
                telemetry.record_authorization(
                    OAuthAuthorizeOperation::AuthorizePost,
                    OAuthAuthorizeResult::Error,
                    OAuthErrorClass::CsrfRejected,
                    OAuthClientFamily::Unknown,
                );
                return plain_error(StatusCode::FORBIDDEN, "invalid CSRF token");
            }
            Err(_) => {
                telemetry.record_authorization(
                    OAuthAuthorizeOperation::AuthorizePost,
                    OAuthAuthorizeResult::Error,
                    OAuthErrorClass::ExpiredTransaction,
                    OAuthClientFamily::Unknown,
                );
                return plain_error(
                    StatusCode::BAD_REQUEST,
                    "authorization transaction expired or unknown",
                );
            }
        };
        let client_family = OAuthClientFamily::from_validated_client_id(&pending.client_id);
        let response = redirect_with_clear_cookie(redirect_error(
            &pending.redirect_uri,
            "access_denied",
            "user cancelled authorization",
            pending.state.as_deref(),
            config.issuer.as_str(),
        ));
        telemetry.record_authorization(
            OAuthAuthorizeOperation::AuthorizePost,
            OAuthAuthorizeResult::Denied,
            OAuthErrorClass::None,
            client_family,
        );
        return response;
    }

    if action != "approve" {
        telemetry.record_authorization(
            OAuthAuthorizeOperation::AuthorizePost,
            OAuthAuthorizeResult::Error,
            OAuthErrorClass::InvalidRequest,
            OAuthClientFamily::Unknown,
        );
        return plain_error(StatusCode::BAD_REQUEST, "invalid action");
    }

    // Verify transaction + CSRF before checking credential so a typo can re-render safely.
    let pending = match state.verify_pending_csrf(transaction_id, form_csrf, &cookie_csrf) {
        Ok(pending) => pending,
        Err(StateError::InvalidCsrf) => {
            telemetry.record_authorization(
                OAuthAuthorizeOperation::AuthorizePost,
                OAuthAuthorizeResult::Error,
                OAuthErrorClass::CsrfRejected,
                OAuthClientFamily::Unknown,
            );
            return plain_error(StatusCode::FORBIDDEN, "invalid CSRF token");
        }
        Err(_) => {
            telemetry.record_authorization(
                OAuthAuthorizeOperation::AuthorizePost,
                OAuthAuthorizeResult::Error,
                OAuthErrorClass::ExpiredTransaction,
                OAuthClientFamily::Unknown,
            );
            return plain_error(
                StatusCode::BAD_REQUEST,
                "authorization transaction expired or unknown",
            );
        }
    };
    let client_family = OAuthClientFamily::from_validated_client_id(&pending.client_id);

    let presented_token = form.get("token").map(String::as_str).unwrap_or("");
    let identity = match resolver.resolve_login(presented_token) {
        Ok(identity) => identity,
        Err(_) => {
            warn!("OAuth authorize login rejected: invalid credential");
            telemetry.record_authorization(
                OAuthAuthorizeOperation::AuthorizePost,
                OAuthAuthorizeResult::Error,
                OAuthErrorClass::InvalidCredentials,
                client_family,
            );
            return render_authorize_page(
                &pending,
                Some("Invalid token. Check your Nession Standalone inbound token and try again."),
                StatusCode::UNAUTHORIZED,
                false,
            );
        }
    };

    // Consume transaction atomically and mint a one-time authorization code.
    let consumed = match state.consume_pending_request(transaction_id, form_csrf, &cookie_csrf) {
        Ok(pending) => pending,
        Err(StateError::InvalidCsrf) => {
            telemetry.record_authorization(
                OAuthAuthorizeOperation::AuthorizePost,
                OAuthAuthorizeResult::Error,
                OAuthErrorClass::CsrfRejected,
                client_family,
            );
            return plain_error(StatusCode::FORBIDDEN, "invalid CSRF token");
        }
        Err(_) => {
            telemetry.record_authorization(
                OAuthAuthorizeOperation::AuthorizePost,
                OAuthAuthorizeResult::Error,
                OAuthErrorClass::ExpiredTransaction,
                client_family,
            );
            return plain_error(
                StatusCode::BAD_REQUEST,
                "authorization transaction already used or expired",
            );
        }
    };

    let code = match state.issue_authorization_code(&consumed, &identity) {
        Ok(code) => code,
        Err(StateError::CapacityExceeded) => {
            telemetry.record_authorization(
                OAuthAuthorizeOperation::AuthorizePost,
                OAuthAuthorizeResult::Error,
                OAuthErrorClass::CapacityExceeded,
                client_family,
            );
            return redirect_with_clear_cookie(redirect_error(
                &consumed.redirect_uri,
                "temporarily_unavailable",
                "authorization server is at capacity",
                consumed.state.as_deref(),
                config.issuer.as_str(),
            ));
        }
        Err(_) => {
            telemetry.record_authorization(
                OAuthAuthorizeOperation::AuthorizePost,
                OAuthAuthorizeResult::Error,
                OAuthErrorClass::ServerError,
                client_family,
            );
            return redirect_with_clear_cookie(redirect_error(
                &consumed.redirect_uri,
                "server_error",
                "failed to issue authorization code",
                consumed.state.as_deref(),
                config.issuer.as_str(),
            ));
        }
    };

    let response = redirect_with_clear_cookie(redirect_code(
        &consumed.redirect_uri,
        &code,
        consumed.state.as_deref(),
        config.issuer.as_str(),
    ));
    telemetry.record_authorization(
        OAuthAuthorizeOperation::AuthorizePost,
        OAuthAuthorizeResult::Approved,
        OAuthErrorClass::None,
        client_family,
    );
    response
}

fn parse_and_validate_scopes(raw: Option<&str>) -> Result<Vec<String>, &'static str> {
    let Some(raw) = raw else {
        return Ok(vec![SCOPE_MCP.to_string()]);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(vec![SCOPE_MCP.to_string()]);
    }
    let mut scopes = Vec::new();
    for part in trimmed.split_whitespace() {
        if part != SCOPE_MCP {
            return Err("unsupported scope requested; only nession:mcp is supported");
        }
        if !scopes.iter().any(|existing| existing == part) {
            scopes.push(part.to_string());
        }
    }
    if scopes.is_empty() {
        return Err("at least one supported scope is required");
    }
    Ok(scopes)
}

fn render_authorize_page(
    pending: &PendingAuthorization,
    error_message: Option<&str>,
    status: StatusCode,
    set_csrf_cookie: bool,
) -> Response<OAuthBody> {
    let error_block = match error_message {
        Some(message) => format!(
            "<div class=\"error\" role=\"alert\">{}</div>",
            html_escape(message)
        ),
        None => String::new(),
    };
    let client_name_row = match &pending.client_name {
        Some(name) => format!(
            "<div class=\"meta-row\"><span class=\"meta-label\">Client Display Name (self-asserted)</span><span class=\"meta-value\">{}</span></div>",
            html_escape(name)
        ),
        None => String::new(),
    };

    let html = AUTHORIZE_HTML
        .replace("{{ERROR_BLOCK}}", &error_block)
        .replace("{{CLIENT_ORIGIN}}", &html_escape(&pending.client_origin))
        .replace("{{CLIENT_NAME_ROW}}", &client_name_row)
        .replace("{{RESOURCE}}", &html_escape(&pending.resource))
        .replace("{{SCOPE}}", &html_escape(&pending.scopes.join(" ")))
        .replace("{{TRANSACTION_ID}}", &html_escape(&pending.transaction_id))
        .replace("{{CSRF_TOKEN}}", &html_escape(&pending.csrf_token));

    // Use `same-origin` (not `no-referrer`) on the HTML login document so real
    // browsers serialize the exact issuer `Origin` header on native HTML
    // `<form method="POST">` submissions (Fetch Standard: `no-referrer` causes
    // browsers to send `Origin: null`, which our strict CSRF check rejects).
    // Scope `form-action` to `'self'` plus the exact validated callback origin
    // from the immutable `PendingAuthorization` so Chromium's CSP3 `form-action`
    // redirect check permits the `303` redirect to the registered client callback
    // while blocking any other destination. Redirects and plain error responses
    // retain `Referrer-Policy: no-referrer`.
    let authorize_csp = build_authorize_csp(&pending.redirect_uri);
    let mut builder = Response::builder()
        .status(status)
        .header(CONTENT_TYPE, "text/html; charset=utf-8")
        .header(CONTENT_SECURITY_POLICY, authorize_csp)
        .header("X-Frame-Options", "DENY")
        .header("X-Content-Type-Options", "nosniff")
        .header(CACHE_CONTROL, "no-store")
        .header(PRAGMA, "no-cache")
        .header(REFERRER_POLICY, "same-origin");

    if set_csrf_cookie {
        let cookie = format!(
            "{CSRF_COOKIE_NAME}={}; Path=/oauth/authorize; HttpOnly; Secure; SameSite=Strict",
            pending.csrf_token
        );
        builder = builder.header(SET_COOKIE, cookie);
    }

    builder
        .body(full_body(html))
        .unwrap_or_else(|_| Response::new(full_body("internal error")))
}

fn redirect_code(
    redirect_uri: &str,
    code: &str,
    state: Option<&str>,
    issuer: &str,
) -> Response<OAuthBody> {
    let Ok(mut url) = Url::parse(redirect_uri) else {
        return plain_error(StatusCode::INTERNAL_SERVER_ERROR, "invalid redirect URI");
    };
    {
        let mut pairs = url.query_pairs_mut();
        pairs.append_pair("code", code);
        if let Some(state) = state {
            pairs.append_pair("state", state);
        }
        pairs.append_pair("iss", issuer);
    }
    redirect_response(url.as_str())
}

fn redirect_error(
    redirect_uri: &str,
    error: &str,
    description: &str,
    state: Option<&str>,
    issuer: &str,
) -> Response<OAuthBody> {
    let Ok(mut url) = Url::parse(redirect_uri) else {
        return plain_error(StatusCode::BAD_REQUEST, error);
    };
    {
        let mut pairs = url.query_pairs_mut();
        pairs.append_pair("error", error);
        pairs.append_pair("error_description", description);
        if let Some(state) = state {
            pairs.append_pair("state", state);
        }
        pairs.append_pair("iss", issuer);
    }
    redirect_response(url.as_str())
}

fn redirect_response(location: &str) -> Response<OAuthBody> {
    Response::builder()
        .status(StatusCode::SEE_OTHER)
        .header(LOCATION, location)
        .header(CACHE_CONTROL, "no-store")
        .header(PRAGMA, "no-cache")
        .header(REFERRER_POLICY, "no-referrer")
        .body(full_body(""))
        .unwrap_or_else(|_| Response::new(full_body("")))
}

fn redirect_with_clear_cookie(mut response: Response<OAuthBody>) -> Response<OAuthBody> {
    if let Ok(value) = http::HeaderValue::from_str(&format!(
        "{CSRF_COOKIE_NAME}=; Path=/oauth/authorize; Max-Age=0; HttpOnly; Secure; SameSite=Strict"
    )) {
        response.headers_mut().append(SET_COOKIE, value);
    }
    response
}

pub(crate) fn plain_error(status: StatusCode, message: &str) -> Response<OAuthBody> {
    Response::builder()
        .status(status)
        .header(CONTENT_TYPE, "text/plain; charset=utf-8")
        .header(CACHE_CONTROL, "no-store")
        .header(PRAGMA, "no-cache")
        .header(REFERRER_POLICY, "no-referrer")
        .header("X-Content-Type-Options", "nosniff")
        .body(full_body(message.to_string()))
        .unwrap_or_else(|_| Response::new(full_body("")))
}

pub(crate) fn full_body(data: impl Into<Bytes>) -> OAuthBody {
    Full::new(data.into()).boxed()
}

pub(crate) async fn read_bounded_body<B>(body: B, max_bytes: usize) -> Result<Vec<u8>, StatusCode>
where
    B: HttpBody,
{
    use bytes::Buf;

    tokio::pin!(body);
    let mut out = Vec::new();
    while let Some(frame_result) = body.frame().await {
        let frame = frame_result.map_err(|_| StatusCode::BAD_REQUEST)?;
        if let Ok(mut data) = frame.into_data() {
            if out.len().saturating_add(data.remaining()) > max_bytes {
                return Err(StatusCode::PAYLOAD_TOO_LARGE);
            }
            while data.has_remaining() {
                let chunk = data.chunk();
                out.extend_from_slice(chunk);
                let len = chunk.len();
                data.advance(len);
            }
        }
    }
    Ok(out)
}

pub(crate) fn parse_urlencoded(input: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for (key, value) in url::form_urlencoded::parse(input.as_bytes()) {
        map.insert(key.into_owned(), value.into_owned());
    }
    map
}

fn extract_cookie<'a>(
    headers: http::header::GetAll<'a, http::HeaderValue>,
    name: &str,
) -> Option<String> {
    for header in headers {
        let Ok(raw) = header.to_str() else {
            continue;
        };
        for pair in raw.split(';') {
            let trimmed = pair.trim();
            if let Some((cookie_name, cookie_value)) = trimmed.split_once('=') {
                if cookie_name.trim() == name {
                    let value = cookie_value.trim();
                    if !value.is_empty() {
                        return Some(value.to_string());
                    }
                }
            }
        }
    }
    None
}

/// Escape untrusted text for safe HTML element and attribute interpolation.
pub fn html_escape(input: &str) -> String {
    let mut escaped = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#x27;"),
            other => escaped.push(other),
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::{build_authorize_csp, csp_origin_from_validated_redirect_uri, AUTHORIZE_CSP};

    #[test]
    fn csp_origin_extracts_canonical_https_and_loopback_origins() {
        assert_eq!(
            csp_origin_from_validated_redirect_uri(
                "https://chatgpt.com/connector_platform_oauth_redirect?foo=bar"
            ),
            Ok("https://chatgpt.com".to_string())
        );
        assert_eq!(
            csp_origin_from_validated_redirect_uri("https://chatgpt.com:443/callback"),
            Ok("https://chatgpt.com".to_string())
        );
        assert_eq!(
            csp_origin_from_validated_redirect_uri("https://oauth.example.com:8443/cb"),
            Ok("https://oauth.example.com:8443".to_string())
        );
        assert_eq!(
            csp_origin_from_validated_redirect_uri("http://127.0.0.1:43210/callback"),
            Ok("http://127.0.0.1:43210".to_string())
        );
        assert_eq!(
            csp_origin_from_validated_redirect_uri("http://localhost:51234/callback"),
            Ok("http://localhost:51234".to_string())
        );
        assert_eq!(
            csp_origin_from_validated_redirect_uri("http://[::1]:51234/callback"),
            Ok("http://[::1]:51234".to_string())
        );
    }

    #[test]
    fn csp_origin_rejects_unsafe_schemes_non_loopback_http_userinfo_and_injection() {
        for bad in [
            "http://chatgpt.com/callback",
            "http://127.0.0.2:43210/callback",
            "http://evil.example:8080/callback",
            "javascript:alert(1)",
            "data:text/html,<h1>hi</h1>",
            "myapp://callback",
            "https://user:pass@chatgpt.com/callback",
            "https://user@chatgpt.com/callback",
            "https://chatgpt.com;script-src 'unsafe-inline'/cb",
            "https://*.chatgpt.com/cb",
            "https://chatgpt.com\r\nX-Injected: 1/cb",
            "not a url",
            "",
        ] {
            assert!(
                csp_origin_from_validated_redirect_uri(bad).is_err(),
                "expected error for {bad:?}"
            );
            assert_eq!(build_authorize_csp(bad), AUTHORIZE_CSP);
        }
    }

    #[test]
    fn build_authorize_csp_preserves_strict_directives_with_validated_origin() {
        assert_eq!(
            build_authorize_csp("https://chatgpt.com/connector_platform_oauth_redirect"),
            "default-src 'none'; style-src 'unsafe-inline'; form-action 'self' https://chatgpt.com; frame-ancestors 'none'; base-uri 'none'"
        );
        assert_eq!(
            build_authorize_csp("http://127.0.0.1:49216/callback"),
            "default-src 'none'; style-src 'unsafe-inline'; form-action 'self' http://127.0.0.1:49216; frame-ancestors 'none'; base-uri 'none'"
        );
    }
}
