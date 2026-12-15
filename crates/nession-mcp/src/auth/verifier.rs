//! Self-contained HS256 JWT signer/verifier and HTTP request authorizer (`#5095`).
//!
//! Every process startup generates a fresh cryptographically random 256-bit
//! HS256 signing key from the OS CSPRNG. The key is never persisted,
//! configured, or logged; restarting the process intentionally invalidates all
//! derived OAuth access tokens while static bearer credentials remain valid.

use std::fmt;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use hmac::{Hmac, Mac};
use http::Request;
use nession_protocol::TokenVerifier;
use rand::rngs::OsRng;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use zeroize::Zeroizing;

use super::policy::{authorize_mcp_access, PolicyDecision, SCOPE_MCP};
use super::principal::{
    AuthContext, AuthMethod, CredentialId, PermissionSet, PrincipalId, PrincipalKind,
};

type HmacSha256 = Hmac<Sha256>;

/// Required JWT header `alg` value.
const JWT_ALG_HS256: &str = "HS256";
/// Required RFC 9068 JWT header `typ` value for access tokens.
const JWT_TYP_ACCESS_TOKEN: &str = "at+jwt";
/// Maximum allowed clock skew for `iat` in the future (seconds).
const MAX_FUTURE_IAT_SKEW_SECS: u64 = 5;

/// Why JWT signing or verification failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum JwtError {
    /// OS CSPRNG failed to produce signing key entropy.
    #[error("failed to generate signing key entropy")]
    EntropyUnavailable,
    /// Token structure is malformed.
    #[error("malformed JWT")]
    Malformed,
    /// Header is invalid, wrong algorithm, or wrong token type.
    #[error("invalid JWT header")]
    InvalidHeader,
    /// Signature verification failed.
    #[error("invalid JWT signature")]
    InvalidSignature,
    /// Claims failed parsing or required field validation.
    #[error("invalid JWT claims")]
    InvalidClaims,
    /// Token issuer does not match expected issuer.
    #[error("JWT issuer mismatch")]
    InvalidIssuer,
    /// Token audience does not match expected MCP resource URI.
    #[error("JWT audience mismatch")]
    InvalidAudience,
    /// Token is expired or not yet valid.
    #[error("JWT expired or invalid time")]
    InvalidTime,
    /// Serialization failed.
    #[error("JWT serialization failed")]
    Serialization,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct JwtHeader {
    alg: String,
    typ: String,
}

/// Self-contained claims embedded in an OAuth access JWT.
///
/// Never contains the login token, backend credentials, or signing key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccessTokenClaims {
    /// Authorization Server issuer URI.
    pub iss: String,
    /// Exact MCP Protected Resource URI.
    pub aud: String,
    /// Principal identifier (`"root"` in MVP).
    pub sub: String,
    /// Principal kind (`"root_system"` in MVP).
    pub principal_kind: String,
    /// Validated OAuth client ID (CIMD HTTPS URL).
    pub client_id: String,
    /// Source credential ID (never the raw secret).
    pub credential_id: String,
    /// Stable per-authorization grant ID (for session identity binding).
    pub grant_id: String,
    /// Space-delimited granted scopes.
    pub scope: String,
    /// Permission ceiling granted to this token.
    pub permission_ceiling: String,
    /// Issued-at Unix timestamp (seconds).
    pub iat: u64,
    /// Expiration Unix timestamp (seconds).
    pub exp: u64,
    /// Unique JWT ID.
    pub jti: String,
}

/// Verified access token claims after cryptographic and semantic validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedAccessToken {
    /// Validated claims.
    pub claims: AccessTokenClaims,
    /// Parsed principal ID.
    pub principal_id: PrincipalId,
    /// Parsed principal kind.
    pub principal_kind: PrincipalKind,
    /// Parsed credential ID.
    pub credential_id: CredentialId,
    /// Parsed permission ceiling.
    pub permission_ceiling: PermissionSet,
    /// Parsed scope list.
    pub scopes: Vec<String>,
}

/// Process-local ephemeral HS256 signing key and verifier.
///
/// The key is zeroized on drop and never exposed in Debug output or logs.
#[derive(Clone)]
pub struct AccessTokenSigner {
    key: Arc<Zeroizing<[u8; 32]>>,
}

impl fmt::Debug for AccessTokenSigner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AccessTokenSigner")
            .field("alg", &JWT_ALG_HS256)
            .field("key", &"<redacted-256bit-ephemeral>")
            .finish()
    }
}

impl AccessTokenSigner {
    /// Generate a fresh 256-bit HS256 signing key from the OS CSPRNG.
    ///
    /// Fails closed if OS entropy cannot be obtained.
    pub fn generate_ephemeral() -> Result<Self, JwtError> {
        let mut raw = Zeroizing::new([0u8; 32]);
        OsRng
            .try_fill_bytes(raw.as_mut())
            .map_err(|_| JwtError::EntropyUnavailable)?;
        // Sanity check against all-zero key (astronomically unlikely with working CSPRNG).
        if raw.iter().all(|byte| *byte == 0) {
            return Err(JwtError::EntropyUnavailable);
        }
        Ok(Self { key: Arc::new(raw) })
    }

    /// Create a verifier sharing this process-local ephemeral key.
    pub fn verifier(&self) -> AccessTokenVerifier {
        AccessTokenVerifier {
            key: Arc::clone(&self.key),
        }
    }

    /// Sign a self-contained HS256 `at+jwt` access token.
    pub fn sign(&self, claims: &AccessTokenClaims) -> Result<String, JwtError> {
        let header = JwtHeader {
            alg: JWT_ALG_HS256.to_string(),
            typ: JWT_TYP_ACCESS_TOKEN.to_string(),
        };
        let header_json = serde_json::to_vec(&header).map_err(|_| JwtError::Serialization)?;
        let claims_json = serde_json::to_vec(claims).map_err(|_| JwtError::Serialization)?;
        let header_b64 = URL_SAFE_NO_PAD.encode(header_json);
        let claims_b64 = URL_SAFE_NO_PAD.encode(claims_json);
        let signing_input = format!("{header_b64}.{claims_b64}");

        let mut mac = HmacSha256::new_from_slice(self.key.as_ref().as_slice())
            .map_err(|_| JwtError::Serialization)?;
        mac.update(signing_input.as_bytes());
        let signature = mac.finalize().into_bytes();
        let sig_b64 = URL_SAFE_NO_PAD.encode(signature);
        Ok(format!("{signing_input}.{sig_b64}"))
    }
}

/// Stateless HS256 `at+jwt` verifier (requires zero token/grant store lookup).
#[derive(Clone)]
pub struct AccessTokenVerifier {
    key: Arc<Zeroizing<[u8; 32]>>,
}

impl fmt::Debug for AccessTokenVerifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AccessTokenVerifier")
            .field("alg", &JWT_ALG_HS256)
            .field("key", &"<redacted-256bit-ephemeral>")
            .finish()
    }
}

impl AccessTokenVerifier {
    /// Verify signature, header (`alg=HS256`, `typ=at+jwt`), issuer, audience,
    /// time bounds, and required claims without any store lookup.
    pub fn verify(
        &self,
        token: &str,
        expected_issuer: &str,
        expected_resource: &str,
        now_unix: u64,
    ) -> Result<VerifiedAccessToken, JwtError> {
        let mut parts = token.split('.');
        let header_b64 = parts.next().ok_or(JwtError::Malformed)?;
        let claims_b64 = parts.next().ok_or(JwtError::Malformed)?;
        let sig_b64 = parts.next().ok_or(JwtError::Malformed)?;
        if parts.next().is_some()
            || header_b64.is_empty()
            || claims_b64.is_empty()
            || sig_b64.is_empty()
        {
            return Err(JwtError::Malformed);
        }

        // Verify header strictly BEFORE trusting claims.
        let header_bytes = URL_SAFE_NO_PAD
            .decode(header_b64)
            .map_err(|_| JwtError::InvalidHeader)?;
        let header: JwtHeader =
            serde_json::from_slice(&header_bytes).map_err(|_| JwtError::InvalidHeader)?;
        if header.alg != JWT_ALG_HS256 || header.typ != JWT_TYP_ACCESS_TOKEN {
            return Err(JwtError::InvalidHeader);
        }

        // Verify HMAC-SHA256 signature in constant time.
        let sig_bytes = URL_SAFE_NO_PAD
            .decode(sig_b64)
            .map_err(|_| JwtError::InvalidSignature)?;
        let signing_input = format!("{header_b64}.{claims_b64}");
        let mut mac = HmacSha256::new_from_slice(self.key.as_ref().as_slice())
            .map_err(|_| JwtError::InvalidSignature)?;
        mac.update(signing_input.as_bytes());
        mac.verify_slice(&sig_bytes)
            .map_err(|_| JwtError::InvalidSignature)?;

        // Parse and strictly validate claims.
        let claims_bytes = URL_SAFE_NO_PAD
            .decode(claims_b64)
            .map_err(|_| JwtError::InvalidClaims)?;
        let claims: AccessTokenClaims =
            serde_json::from_slice(&claims_bytes).map_err(|_| JwtError::InvalidClaims)?;

        if claims.iss != expected_issuer {
            return Err(JwtError::InvalidIssuer);
        }
        if claims.aud != expected_resource {
            return Err(JwtError::InvalidAudience);
        }
        if claims.exp <= claims.iat
            || now_unix >= claims.exp
            || claims.iat > now_unix.saturating_add(MAX_FUTURE_IAT_SKEW_SECS)
        {
            return Err(JwtError::InvalidTime);
        }
        if claims.client_id.trim().is_empty()
            || claims.grant_id.trim().is_empty()
            || claims.jti.trim().is_empty()
        {
            return Err(JwtError::InvalidClaims);
        }

        let principal_id = PrincipalId::new(claims.sub.clone()).ok_or(JwtError::InvalidClaims)?;
        let principal_kind = PrincipalKind::from_claim(&claims.principal_kind);
        let credential_id =
            CredentialId::new(claims.credential_id.clone()).ok_or(JwtError::InvalidClaims)?;
        let permission_ceiling = PermissionSet::from_claim(&claims.permission_ceiling);
        let scopes: Vec<String> = claims
            .scope
            .split_whitespace()
            .map(ToString::to_string)
            .collect();
        if scopes.is_empty() {
            return Err(JwtError::InvalidClaims);
        }

        Ok(VerifiedAccessToken {
            claims,
            principal_id,
            principal_kind,
            credential_id,
            permission_ceiling,
            scopes,
        })
    }
}

/// OAuth resource-server verification configuration attached to an MCP endpoint.
#[derive(Debug, Clone)]
pub struct OAuthResourceAuthorizer {
    /// Stateless HS256 JWT verifier.
    pub verifier: AccessTokenVerifier,
    /// Expected Authorization Server issuer URI.
    pub expected_issuer: String,
    /// Expected Protected Resource URI (`aud`).
    pub expected_resource: String,
    /// Public RFC 9728 Protected Resource Metadata URL for `WWW-Authenticate`.
    pub resource_metadata_url: String,
    /// Optional bounded OAuth telemetry handle (`#4505` SC-05).
    pub telemetry: crate::oauth::OAuthTelemetry,
}

/// `WWW-Authenticate` header value to emit on 401/403 responses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WwwAuthenticateChallenge(String);

impl WwwAuthenticateChallenge {
    /// Borrow the formatted header value.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn plain_bearer() -> Self {
        Self("Bearer".to_string())
    }

    fn oauth_missing(resource_metadata_url: &str) -> Self {
        Self(format!(
            "Bearer resource_metadata=\"{resource_metadata_url}\""
        ))
    }

    fn oauth_invalid_token(resource_metadata_url: &str) -> Self {
        Self(format!(
            "Bearer error=\"invalid_token\", resource_metadata=\"{resource_metadata_url}\""
        ))
    }

    fn oauth_insufficient_scope(resource_metadata_url: &str) -> Self {
        Self(format!(
            "Bearer error=\"insufficient_scope\", scope=\"{SCOPE_MCP}\", resource_metadata=\"{resource_metadata_url}\""
        ))
    }
}

/// Result of authenticating and authorizing an incoming HTTP request to MCP.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccessAuthOutcome {
    /// Request authorized with a verified [`AuthContext`].
    Authorized(AuthContext),
    /// Request missing or carrying invalid credentials (`401 Unauthorized`).
    Unauthorized(WwwAuthenticateChallenge),
    /// Request authenticated via OAuth but lacking required scope (`403 Forbidden`).
    Forbidden(WwwAuthenticateChallenge),
}

/// Unified MCP request authorizer supporting legacy static credentials and
/// optional embedded OAuth JWT access tokens.
#[derive(Clone)]
pub struct RequestAuthorizer {
    static_verifier: TokenVerifier,
    allow_query_token: bool,
    oauth: Option<OAuthResourceAuthorizer>,
}

impl fmt::Debug for RequestAuthorizer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RequestAuthorizer")
            .field("allow_query_token", &self.allow_query_token)
            .field("oauth_enabled", &self.oauth.is_some())
            .finish()
    }
}

impl RequestAuthorizer {
    /// Construct an authorizer with optional OAuth JWT verification.
    pub fn new(
        static_verifier: TokenVerifier,
        allow_query_token: bool,
        oauth: Option<OAuthResourceAuthorizer>,
    ) -> Self {
        Self {
            static_verifier,
            allow_query_token,
            oauth,
        }
    }

    /// Authenticate and authorize an incoming MCP HTTP request.
    pub fn authorize<B>(&self, request: &Request<B>) -> AccessAuthOutcome {
        self.authorize_at(request, current_unix_secs())
    }

    /// Authenticate and authorize using an explicit Unix timestamp (for deterministic tests).
    pub fn authorize_at<B>(&self, request: &Request<B>, now_unix: u64) -> AccessAuthOutcome {
        let missing_challenge = || match &self.oauth {
            Some(oauth) => WwwAuthenticateChallenge::oauth_missing(&oauth.resource_metadata_url),
            None => WwwAuthenticateChallenge::plain_bearer(),
        };
        let invalid_challenge = || match &self.oauth {
            Some(oauth) => {
                WwwAuthenticateChallenge::oauth_invalid_token(&oauth.resource_metadata_url)
            }
            None => WwwAuthenticateChallenge::plain_bearer(),
        };

        // Authorization must not be ambiguous even when multiple headers appear.
        let all_headers = request.headers().get_all(http::header::AUTHORIZATION);
        let mut headers = all_headers.iter();
        let header = headers.next();
        if headers.next().is_some() {
            return AccessAuthOutcome::Unauthorized(invalid_challenge());
        }

        let query = match query_token(request.uri().query()) {
            Ok(query) => query,
            Err(()) => return AccessAuthOutcome::Unauthorized(invalid_challenge()),
        };
        if query.is_some() && !self.allow_query_token {
            return AccessAuthOutcome::Unauthorized(invalid_challenge());
        }

        let bearer = match header {
            None => None,
            Some(value) => {
                let Ok(value) = value.to_str() else {
                    return AccessAuthOutcome::Unauthorized(invalid_challenge());
                };
                let mut parts = value.splitn(2, ' ');
                if !parts
                    .next()
                    .is_some_and(|scheme| scheme.eq_ignore_ascii_case("bearer"))
                {
                    return AccessAuthOutcome::Unauthorized(invalid_challenge());
                }
                let Some(presented) = parts.next() else {
                    return AccessAuthOutcome::Unauthorized(invalid_challenge());
                };
                let trimmed = presented.trim();
                if trimmed.is_empty() {
                    return AccessAuthOutcome::Unauthorized(invalid_challenge());
                }
                Some(trimmed)
            }
        };

        match (bearer, query.as_deref()) {
            (None, None) => AccessAuthOutcome::Unauthorized(missing_challenge()),
            (Some(bearer), Some(query)) => {
                // When both header and query are supplied, they must carry the exact same
                // valid static token. OAuth JWTs are NEVER accepted via query parameter.
                if bearer == query && self.static_verifier.verify(bearer) {
                    self.static_authorized(AuthMethod::StaticBearer)
                } else {
                    AccessAuthOutcome::Unauthorized(invalid_challenge())
                }
            }
            (None, Some(query)) => {
                // Static query token only; never accept OAuth JWT via query.
                if self.static_verifier.verify(query) {
                    self.static_authorized(AuthMethod::StaticQuery)
                } else {
                    AccessAuthOutcome::Unauthorized(invalid_challenge())
                }
            }
            (Some(bearer), None) => {
                // 1. Static bearer token (always valid across restarts).
                if self.static_verifier.verify(bearer) {
                    return self.static_authorized(AuthMethod::StaticBearer);
                }
                // 2. OAuth signed JWT (when OAuth is enabled).
                let Some(oauth) = &self.oauth else {
                    return AccessAuthOutcome::Unauthorized(invalid_challenge());
                };
                let Ok(verified) = oauth.verifier.verify(
                    bearer,
                    &oauth.expected_issuer,
                    &oauth.expected_resource,
                    now_unix,
                ) else {
                    oauth.telemetry.record_mcp_verify(
                        crate::oauth::OAuthTokenResult::Error,
                        crate::oauth::OAuthErrorClass::InvalidToken,
                    );
                    return AccessAuthOutcome::Unauthorized(invalid_challenge());
                };
                match authorize_mcp_access(
                    verified.principal_kind,
                    verified.permission_ceiling,
                    &verified.scopes,
                    AuthMethod::OAuthJwt,
                ) {
                    PolicyDecision::Allow(effective_permissions) => {
                        oauth.telemetry.record_mcp_verify(
                            crate::oauth::OAuthTokenResult::Success,
                            crate::oauth::OAuthErrorClass::None,
                        );
                        AccessAuthOutcome::Authorized(AuthContext {
                            principal_id: verified.principal_id,
                            principal_kind: verified.principal_kind,
                            method: AuthMethod::OAuthJwt,
                            credential_id: verified.credential_id,
                            client_id: Some(verified.claims.client_id),
                            grant_id: Some(verified.claims.grant_id),
                            scope: verified.scopes,
                            effective_permissions,
                        })
                    }
                    PolicyDecision::DenyInsufficientScope => {
                        oauth.telemetry.record_mcp_verify(
                            crate::oauth::OAuthTokenResult::Error,
                            crate::oauth::OAuthErrorClass::InsufficientScope,
                        );
                        AccessAuthOutcome::Forbidden(
                            WwwAuthenticateChallenge::oauth_insufficient_scope(
                                &oauth.resource_metadata_url,
                            ),
                        )
                    }
                    PolicyDecision::DenyUnauthorized => {
                        oauth.telemetry.record_mcp_verify(
                            crate::oauth::OAuthTokenResult::Error,
                            crate::oauth::OAuthErrorClass::InvalidToken,
                        );
                        AccessAuthOutcome::Unauthorized(invalid_challenge())
                    }
                }
            }
        }
    }

    fn static_authorized(&self, method: AuthMethod) -> AccessAuthOutcome {
        let decision = authorize_mcp_access(
            PrincipalKind::RootSystem,
            PermissionSet::McpSuperAdmin,
            &[],
            method,
        );
        match decision {
            PolicyDecision::Allow(effective_permissions) => {
                AccessAuthOutcome::Authorized(AuthContext {
                    principal_id: PrincipalId::root_system(),
                    principal_kind: PrincipalKind::RootSystem,
                    method,
                    credential_id: CredentialId::standalone_inbound_root(),
                    client_id: None,
                    grant_id: None,
                    scope: Vec::new(),
                    effective_permissions,
                })
            }
            _ => AccessAuthOutcome::Unauthorized(WwwAuthenticateChallenge::plain_bearer()),
        }
    }
}

/// Current Unix timestamp in seconds.
pub fn current_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

/// Extract the single query credential, never exposing it in an error or log.
/// Form-query decoding accepts percent-encoded reserved characters (including
/// '+' as %2B) and rejects incomplete escapes rather than normalizing them.
pub(crate) fn query_token(query: Option<&str>) -> Result<Option<String>, ()> {
    let Some(query) = query else {
        return Ok(None);
    };
    let mut token = None;
    for parameter in query.split('&') {
        let (key, value) = parameter.split_once('=').unwrap_or((parameter, ""));
        if decode_query_component(key).ok_or(())? == "token" {
            if token.is_some() {
                return Err(());
            }
            let decoded = decode_query_component(value).ok_or(())?;
            if decoded.is_empty() {
                return Err(());
            }
            token = Some(decoded);
        }
    }
    Ok(token)
}

fn decode_query_component(component: &str) -> Option<String> {
    let bytes = component.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut offset = 0;
    while let Some(&byte) = bytes.get(offset) {
        match byte {
            b'%' => {
                let high = hex_digit(*bytes.get(offset + 1)?)?;
                let low = hex_digit(*bytes.get(offset + 2)?)?;
                decoded.push((high << 4) | low);
                offset += 3;
            }
            b'+' => {
                decoded.push(b' ');
                offset += 1;
            }
            _ => {
                decoded.push(byte);
                offset += 1;
            }
        }
    }
    String::from_utf8(decoded).ok()
}

fn hex_digit(value: u8) -> Option<u8> {
    match value {
        b'0'..=b'9' => Some(value - b'0'),
        b'a'..=b'f' => Some(value - b'a' + 10),
        b'A'..=b'F' => Some(value - b'A' + 10),
        _ => None,
    }
}
