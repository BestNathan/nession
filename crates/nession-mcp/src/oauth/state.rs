//! Bounded process-local OAuth state: pending requests, one-time codes,
//! rotating refresh tokens with replay detection, and rate limiting (`#5095`).
//!
//! No persistence API exists. Every entry uses monotonic `tokio::time::Instant`
//! TTLs and is destroyed on process restart. Mutexes are never held across
//! `.await`.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use rand::rngs::OsRng;
use rand::RngCore;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::time::Instant;

use crate::auth::{CredentialId, PermissionSet, PrincipalId, PrincipalKind, ResolvedLoginIdentity};

/// Prefix for opaque authorization codes (cannot be confused with JWT or static token).
pub const AUTH_CODE_PREFIX: &str = "nac_";
/// Prefix for opaque refresh tokens (cannot be confused with JWT or static token).
pub const REFRESH_TOKEN_PREFIX: &str = "nrt_";

/// Tunable bounds and TTLs for the process-local OAuth state.
#[derive(Debug, Clone)]
pub struct OAuthStateConfig {
    /// Pending authorization transaction TTL (default 600s).
    pub request_ttl: Duration,
    /// One-time authorization code TTL (default 60s).
    pub code_ttl: Duration,
    /// Refresh token TTL (default 30 days).
    pub refresh_ttl: Duration,
    /// Maximum live pending authorization transactions (default 1024).
    pub max_pending_requests: usize,
    /// Maximum live authorization codes (default 1024).
    pub max_pending_codes: usize,
    /// Maximum live refresh token entries (default 1024).
    pub max_refresh_tokens: usize,
    /// Rate limit window (default 60s).
    pub rate_limit_window: Duration,
    /// Maximum requests per window per bucket (default 120).
    pub rate_limit_max_requests: usize,
}

impl Default for OAuthStateConfig {
    fn default() -> Self {
        Self {
            request_ttl: Duration::from_secs(600),
            code_ttl: Duration::from_secs(60),
            refresh_ttl: Duration::from_secs(30 * 24 * 3600),
            max_pending_requests: 1024,
            max_pending_codes: 1024,
            max_refresh_tokens: 1024,
            rate_limit_window: Duration::from_secs(60),
            rate_limit_max_requests: 120,
        }
    }
}

/// Immutable validated authorization request saved between GET and POST `/oauth/authorize`.
#[derive(Debug, Clone)]
pub struct PendingAuthorization {
    /// Unique transaction identifier.
    pub transaction_id: String,
    /// Random CSRF token bound to this transaction and mirrored in a SameSite cookie.
    pub csrf_token: String,
    /// Validated CIMD `client_id`.
    pub client_id: String,
    /// Verified HTTPS origin of `client_id`.
    pub client_origin: String,
    /// Optional self-asserted display name (untrusted).
    pub client_name: Option<String>,
    /// Validated exact `redirect_uri`.
    pub redirect_uri: String,
    /// Validated exact `resource` URI.
    pub resource: String,
    /// Validated granted scopes.
    pub scopes: Vec<String>,
    /// Client-provided opaque `state` parameter.
    pub state: Option<String>,
    /// PKCE S256 `code_challenge`.
    pub code_challenge: String,
    /// Monotonic expiry instant.
    pub expires_at: Instant,
}

/// One-time authorization code record stored hashed in memory.
#[derive(Debug, Clone)]
pub struct AuthorizationCodeRecord {
    /// Verified principal ID.
    pub principal_id: PrincipalId,
    /// Verified principal kind.
    pub principal_kind: PrincipalKind,
    /// Source credential ID.
    pub credential_id: CredentialId,
    /// Stable per-authorization grant ID.
    pub grant_id: String,
    /// Permission ceiling from the login credential.
    pub permission_ceiling: PermissionSet,
    /// Bound `client_id`.
    pub client_id: String,
    /// Bound `redirect_uri`.
    pub redirect_uri: String,
    /// Bound `resource`.
    pub resource: String,
    /// Bound scopes.
    pub scopes: Vec<String>,
    /// Bound PKCE S256 `code_challenge`.
    pub code_challenge: String,
    /// Monotonic expiry instant.
    pub expires_at: Instant,
}

/// Refresh token record stored hashed in memory for atomic rotation and replay detection.
#[derive(Debug, Clone)]
struct RefreshTokenRecord {
    family_id: String,
    grant_id: String,
    principal_id: PrincipalId,
    principal_kind: PrincipalKind,
    credential_id: CredentialId,
    permission_ceiling: PermissionSet,
    client_id: String,
    resource: String,
    scopes: Vec<String>,
    used: bool,
    expires_at: Instant,
}

/// Grant context produced after atomic authorization-code consumption or refresh rotation.
#[derive(Debug, Clone)]
pub struct ConsumedGrant {
    /// Verified principal ID.
    pub principal_id: PrincipalId,
    /// Verified principal kind.
    pub principal_kind: PrincipalKind,
    /// Source credential ID.
    pub credential_id: CredentialId,
    /// Stable per-authorization grant ID.
    pub grant_id: String,
    /// Permission ceiling.
    pub permission_ceiling: PermissionSet,
    /// Bound `client_id`.
    pub client_id: String,
    /// Bound `resource`.
    pub resource: String,
    /// Effective scopes for this token issuance.
    pub scopes: Vec<String>,
    /// Newly minted opaque refresh token (rotated on refresh).
    pub refresh_token: String,
}

/// Why a state operation failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StateError {
    /// Capacity limit reached with live non-expired entries.
    CapacityExceeded,
    /// OS CSPRNG failed.
    EntropyUnavailable,
    /// Transaction, code, or refresh token not found, expired, or mismatched.
    InvalidGrant,
    /// Refresh token replay detected (entire family revoked).
    RefreshReplayDetected,
    /// Requested scope exceeds granted scope.
    InvalidScope,
    /// CSRF token mismatch.
    InvalidCsrf,
    /// Rate limit exceeded.
    RateLimited,
}

struct StateInner {
    pending_requests: HashMap<String, PendingAuthorization>,
    pending_codes: HashMap<[u8; 32], AuthorizationCodeRecord>,
    refresh_tokens: HashMap<[u8; 32], RefreshTokenRecord>,
    revoked_families: HashMap<String, Instant>,
    authorize_rate: VecDeque<Instant>,
    token_rate: VecDeque<Instant>,
}

/// Process-local ephemeral OAuth state store.
pub struct OAuthState {
    config: OAuthStateConfig,
    inner: Mutex<StateInner>,
}

impl OAuthState {
    /// Create a fresh empty process-local OAuth state store.
    pub fn new(config: OAuthStateConfig) -> Self {
        Self {
            config,
            inner: Mutex::new(StateInner {
                pending_requests: HashMap::new(),
                pending_codes: HashMap::new(),
                refresh_tokens: HashMap::new(),
                revoked_families: HashMap::new(),
                authorize_rate: VecDeque::new(),
                token_rate: VecDeque::new(),
            }),
        }
    }

    /// Check rate limit for `/oauth/authorize`.
    pub fn check_authorize_rate_limit(&self) -> Result<(), StateError> {
        let now = Instant::now();
        let mut inner = self.lock();
        check_rate(&mut inner.authorize_rate, now, &self.config)
    }

    /// Check rate limit for `/oauth/token`.
    pub fn check_token_rate_limit(&self) -> Result<(), StateError> {
        let now = Instant::now();
        let mut inner = self.lock();
        check_rate(&mut inner.token_rate, now, &self.config)
    }

    /// Save an immutable validated authorization transaction.
    #[allow(clippy::too_many_arguments)]
    pub fn create_pending_request(
        &self,
        client_id: String,
        client_origin: String,
        client_name: Option<String>,
        redirect_uri: String,
        resource: String,
        scopes: Vec<String>,
        state: Option<String>,
        code_challenge: String,
    ) -> Result<PendingAuthorization, StateError> {
        let transaction_id = random_token("ntx_")?;
        let csrf_token = random_token("ncf_")?;
        let now = Instant::now();
        let record = PendingAuthorization {
            transaction_id: transaction_id.clone(),
            csrf_token,
            client_id,
            client_origin,
            client_name,
            redirect_uri,
            resource,
            scopes,
            state,
            code_challenge,
            expires_at: now + self.config.request_ttl,
        };
        let mut inner = self.lock();
        inner
            .pending_requests
            .retain(|_, entry| entry.expires_at > now);
        if inner.pending_requests.len() >= self.config.max_pending_requests {
            return Err(StateError::CapacityExceeded);
        }
        inner
            .pending_requests
            .insert(transaction_id, record.clone());
        Ok(record)
    }

    /// Look up a pending transaction without consuming it (e.g. to re-render
    /// the form on wrong login token while verifying CSRF).
    pub fn verify_pending_csrf(
        &self,
        transaction_id: &str,
        form_csrf: &str,
        cookie_csrf: &str,
    ) -> Result<PendingAuthorization, StateError> {
        let now = Instant::now();
        let mut inner = self.lock();
        inner
            .pending_requests
            .retain(|_, entry| entry.expires_at > now);
        let Some(entry) = inner.pending_requests.get(transaction_id) else {
            return Err(StateError::InvalidGrant);
        };
        if !constant_time_eq(&entry.csrf_token, form_csrf)
            || !constant_time_eq(&entry.csrf_token, cookie_csrf)
        {
            return Err(StateError::InvalidCsrf);
        }
        Ok(entry.clone())
    }

    /// Atomically consume a pending authorization transaction after CSRF verification.
    pub fn consume_pending_request(
        &self,
        transaction_id: &str,
        form_csrf: &str,
        cookie_csrf: &str,
    ) -> Result<PendingAuthorization, StateError> {
        let now = Instant::now();
        let mut inner = self.lock();
        inner
            .pending_requests
            .retain(|_, entry| entry.expires_at > now);
        let Some(entry) = inner.pending_requests.get(transaction_id) else {
            return Err(StateError::InvalidGrant);
        };
        if !constant_time_eq(&entry.csrf_token, form_csrf)
            || !constant_time_eq(&entry.csrf_token, cookie_csrf)
        {
            return Err(StateError::InvalidCsrf);
        }
        inner
            .pending_requests
            .remove(transaction_id)
            .ok_or(StateError::InvalidGrant)
    }

    /// Issue a cryptographically random one-time authorization code bound to the
    /// validated transaction and resolved login identity.
    pub fn issue_authorization_code(
        &self,
        pending: &PendingAuthorization,
        identity: &ResolvedLoginIdentity,
    ) -> Result<String, StateError> {
        let code = random_token(AUTH_CODE_PREFIX)?;
        let grant_id = random_token("ng_")?;
        let code_hash = sha256_bytes(code.as_bytes());
        let now = Instant::now();
        let record = AuthorizationCodeRecord {
            principal_id: identity.principal_id.clone(),
            principal_kind: identity.principal_kind,
            credential_id: identity.credential_id.clone(),
            grant_id,
            permission_ceiling: identity.permission_ceiling,
            client_id: pending.client_id.clone(),
            redirect_uri: pending.redirect_uri.clone(),
            resource: pending.resource.clone(),
            scopes: pending.scopes.clone(),
            code_challenge: pending.code_challenge.clone(),
            expires_at: now + self.config.code_ttl,
        };
        let mut inner = self.lock();
        inner
            .pending_codes
            .retain(|_, entry| entry.expires_at > now);
        if inner.pending_codes.len() >= self.config.max_pending_codes {
            return Err(StateError::CapacityExceeded);
        }
        inner.pending_codes.insert(code_hash, record);
        Ok(code)
    }

    /// Validate all bindings (client_id, redirect_uri, resource, PKCE S256
    /// code_verifier) and atomically consume the authorization code exactly once,
    /// minting the initial rotating refresh token in the same critical section.
    pub fn exchange_authorization_code(
        &self,
        code: &str,
        client_id: &str,
        redirect_uri: &str,
        resource: &str,
        code_verifier: &str,
    ) -> Result<ConsumedGrant, StateError> {
        if !code.starts_with(AUTH_CODE_PREFIX) {
            return Err(StateError::InvalidGrant);
        }
        if !is_valid_pkce_verifier(code_verifier) {
            return Err(StateError::InvalidGrant);
        }
        let code_hash = sha256_bytes(code.as_bytes());
        let refresh_token = random_token(REFRESH_TOKEN_PREFIX)?;
        let refresh_hash = sha256_bytes(refresh_token.as_bytes());
        let family_id = random_token("nrf_")?;
        let now = Instant::now();

        let mut inner = self.lock();
        inner
            .pending_codes
            .retain(|_, entry| entry.expires_at > now);
        inner
            .refresh_tokens
            .retain(|_, entry| entry.expires_at > now);
        inner.revoked_families.retain(|_, expires| *expires > now);

        let Some(record) = inner.pending_codes.get(&code_hash) else {
            return Err(StateError::InvalidGrant);
        };
        // Validate every binding BEFORE consuming.
        if record.client_id != client_id
            || record.redirect_uri != redirect_uri
            || record.resource != resource
            || !verify_pkce_s256(code_verifier, &record.code_challenge)
        {
            return Err(StateError::InvalidGrant);
        }
        if inner.refresh_tokens.len() >= self.config.max_refresh_tokens {
            return Err(StateError::CapacityExceeded);
        }

        // Atomically consume the code exactly once.
        let record = inner
            .pending_codes
            .remove(&code_hash)
            .ok_or(StateError::InvalidGrant)?;

        inner.refresh_tokens.insert(
            refresh_hash,
            RefreshTokenRecord {
                family_id,
                grant_id: record.grant_id.clone(),
                principal_id: record.principal_id.clone(),
                principal_kind: record.principal_kind,
                credential_id: record.credential_id.clone(),
                permission_ceiling: record.permission_ceiling,
                client_id: record.client_id.clone(),
                resource: record.resource.clone(),
                scopes: record.scopes.clone(),
                used: false,
                expires_at: now + self.config.refresh_ttl,
            },
        );

        Ok(ConsumedGrant {
            principal_id: record.principal_id,
            principal_kind: record.principal_kind,
            credential_id: record.credential_id,
            grant_id: record.grant_id,
            permission_ceiling: record.permission_ceiling,
            client_id: record.client_id,
            resource: record.resource,
            scopes: record.scopes,
            refresh_token,
        })
    }

    /// Atomically rotate an opaque refresh token.
    ///
    /// Replaying an already-rotated refresh token immediately revokes the
    /// entire refresh token family and fails with [`StateError::RefreshReplayDetected`].
    pub fn rotate_refresh_token(
        &self,
        presented_refresh_token: &str,
        client_id: Option<&str>,
        resource: Option<&str>,
        requested_scope: Option<&str>,
    ) -> Result<ConsumedGrant, StateError> {
        if !presented_refresh_token.starts_with(REFRESH_TOKEN_PREFIX) {
            return Err(StateError::InvalidGrant);
        }
        let presented_hash = sha256_bytes(presented_refresh_token.as_bytes());
        let next_refresh_token = random_token(REFRESH_TOKEN_PREFIX)?;
        let next_hash = sha256_bytes(next_refresh_token.as_bytes());
        let now = Instant::now();

        let mut inner = self.lock();
        inner
            .refresh_tokens
            .retain(|_, entry| entry.expires_at > now);
        inner.revoked_families.retain(|_, expires| *expires > now);

        let Some(existing) = inner.refresh_tokens.get(&presented_hash).cloned() else {
            return Err(StateError::InvalidGrant);
        };

        // Replay or already-revoked family check.
        if existing.used || inner.revoked_families.contains_key(&existing.family_id) {
            let family = existing.family_id;
            inner
                .refresh_tokens
                .retain(|_, entry| entry.family_id != family);
            inner
                .revoked_families
                .insert(family, now + self.config.refresh_ttl);
            return Err(StateError::RefreshReplayDetected);
        }

        if let Some(cid) = client_id {
            if cid != existing.client_id {
                return Err(StateError::InvalidGrant);
            }
        }
        if let Some(res) = resource {
            if res != existing.resource {
                return Err(StateError::InvalidGrant);
            }
        }

        // Refresh must never expand privilege/scope.
        let effective_scopes = match requested_scope {
            None => existing.scopes.clone(),
            Some(scope_str) => {
                let requested: Vec<String> = scope_str
                    .split_whitespace()
                    .map(ToString::to_string)
                    .collect();
                if requested.is_empty()
                    || !requested
                        .iter()
                        .all(|scope| existing.scopes.iter().any(|granted| granted == scope))
                {
                    return Err(StateError::InvalidScope);
                }
                requested
            }
        };

        if inner.refresh_tokens.len() >= self.config.max_refresh_tokens {
            // Reclaim oldest already-used entries first before failing closed.
            if let Some(oldest_used) = inner
                .refresh_tokens
                .iter()
                .filter(|(_, entry)| entry.used)
                .min_by_key(|(_, entry)| entry.expires_at)
                .map(|(key, _)| *key)
            {
                inner.refresh_tokens.remove(&oldest_used);
            } else {
                return Err(StateError::CapacityExceeded);
            }
        }

        // Mark presented token as used (retained for replay detection) and insert rotated successor.
        if let Some(entry) = inner.refresh_tokens.get_mut(&presented_hash) {
            entry.used = true;
        }
        inner.refresh_tokens.insert(
            next_hash,
            RefreshTokenRecord {
                family_id: existing.family_id,
                grant_id: existing.grant_id.clone(),
                principal_id: existing.principal_id.clone(),
                principal_kind: existing.principal_kind,
                credential_id: existing.credential_id.clone(),
                permission_ceiling: existing.permission_ceiling,
                client_id: existing.client_id.clone(),
                resource: existing.resource.clone(),
                scopes: effective_scopes.clone(),
                used: false,
                expires_at: now + self.config.refresh_ttl,
            },
        );

        Ok(ConsumedGrant {
            principal_id: existing.principal_id,
            principal_kind: existing.principal_kind,
            credential_id: existing.credential_id,
            grant_id: existing.grant_id,
            permission_ceiling: existing.permission_ceiling,
            client_id: existing.client_id,
            resource: existing.resource,
            scopes: effective_scopes,
            refresh_token: next_refresh_token,
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, StateInner> {
        match self.inner.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }
}

fn check_rate(
    bucket: &mut VecDeque<Instant>,
    now: Instant,
    config: &OAuthStateConfig,
) -> Result<(), StateError> {
    while let Some(&front) = bucket.front() {
        if now.saturating_duration_since(front) >= config.rate_limit_window {
            bucket.pop_front();
        } else {
            break;
        }
    }
    if bucket.len() >= config.rate_limit_max_requests {
        return Err(StateError::RateLimited);
    }
    bucket.push_back(now);
    Ok(())
}

/// Generate a cryptographically random 256-bit opaque token with `prefix`.
pub fn random_token(prefix: &str) -> Result<String, StateError> {
    let mut bytes = [0u8; 32];
    OsRng
        .try_fill_bytes(&mut bytes)
        .map_err(|_| StateError::EntropyUnavailable)?;
    Ok(format!("{prefix}{}", URL_SAFE_NO_PAD.encode(bytes)))
}

fn sha256_bytes(input: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(input);
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

fn constant_time_eq(left: &str, right: &str) -> bool {
    left.len() == right.len() && bool::from(left.as_bytes().ct_eq(right.as_bytes()))
}

/// Validate RFC 7636 PKCE `code_verifier` syntax (43..=128 unreserved chars).
pub fn is_valid_pkce_verifier(verifier: &str) -> bool {
    (43..=128).contains(&verifier.len())
        && verifier
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'))
}

/// Validate RFC 7636 PKCE `code_challenge` syntax for S256 (43 base64url chars).
pub fn is_valid_pkce_s256_challenge(challenge: &str) -> bool {
    challenge.len() == 43
        && challenge
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

/// Verify PKCE S256: `BASE64URL(SHA256(ASCII(code_verifier))) == code_challenge`.
pub fn verify_pkce_s256(verifier: &str, expected_challenge: &str) -> bool {
    let digest = sha256_bytes(verifier.as_bytes());
    let computed = URL_SAFE_NO_PAD.encode(digest);
    constant_time_eq(&computed, expected_challenge)
}
