//! Client ID Metadata Document (CIMD) validation and SSRF-safe fetcher (`#5095`).
//!
//! Validates HTTPS client metadata documents, enforces exact `client_id` and
//! `redirect_uris` matching, public-client auth methods, and blocks SSRF and
//! DNS rebinding by validating every resolved IP as globally routable and
//! pinning the validated `SocketAddr`s into the outbound HTTP client with
//! redirects disabled and bounded time/bytes/cache.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use tokio::time::Instant;
use url::Url;

/// Maximum CIMD document size (64 KiB).
pub const MAX_CIMD_BYTES: usize = 64 * 1024;
/// Maximum CIMD fetch duration.
pub const DEFAULT_CIMD_TIMEOUT: Duration = Duration::from_secs(5);
/// Maximum cached CIMD entries.
pub const DEFAULT_CIMD_CACHE_MAX_ENTRIES: usize = 128;
/// Default CIMD cache TTL.
pub const DEFAULT_CIMD_CACHE_TTL: Duration = Duration::from_secs(300);
/// Maximum display name length retained from untrusted client metadata.
const MAX_CLIENT_NAME_LEN: usize = 128;

/// Raw CIMD JSON document as fetched from the `client_id` HTTPS URL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientMetadata {
    /// Must exactly equal the `client_id` URL used to fetch this document.
    pub client_id: String,
    /// Optional self-asserted display name (NOT trusted identity).
    #[serde(default)]
    pub client_name: Option<String>,
    /// Registered exact redirect URIs.
    pub redirect_uris: Vec<String>,
    /// Optional grant types; if present, must include `"authorization_code"`.
    #[serde(default)]
    pub grant_types: Option<Vec<String>>,
    /// Optional response types; if present, must include `"code"`.
    #[serde(default)]
    pub response_types: Option<Vec<String>>,
    /// Optional token endpoint auth method; if present, must be `"none"`.
    #[serde(default)]
    pub token_endpoint_auth_method: Option<String>,
}

/// Validated CIMD client bound to an authorization transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedClient {
    /// Canonical `client_id` HTTPS URL.
    pub client_id: String,
    /// Verified HTTPS origin of `client_id` (e.g. `https://chatgpt.com`).
    pub client_origin: String,
    /// Bounded self-asserted display name (untrusted, HTML-escaped before render).
    pub client_name: Option<String>,
    /// Validated registered redirect URIs.
    pub redirect_uris: Vec<String>,
}

impl ValidatedClient {
    /// Check exact string equality against the client's registered `redirect_uris`.
    pub fn allows_redirect_uri(&self, redirect_uri: &str) -> bool {
        self.redirect_uris.iter().any(|uri| uri == redirect_uri)
    }
}

/// Why CIMD client resolution or validation failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ClientMetadataError {
    /// `client_id` is not a valid HTTPS CIMD URL.
    #[error("invalid client_id URL: {0}")]
    InvalidClientId(String),
    /// DNS resolution or SSRF IP check failed.
    #[error("blocked or unresolvable client metadata host: {0}")]
    SsrfBlocked(String),
    /// Outbound HTTPS fetch failed, timed out, or returned non-200 / redirect.
    #[error("failed to fetch client metadata document: {0}")]
    FetchFailed(String),
    /// Metadata response exceeded byte bound.
    #[error("client metadata document exceeds maximum allowed size")]
    TooLarge,
    /// Metadata JSON is invalid or violates CIMD contract.
    #[error("invalid client metadata document: {0}")]
    InvalidMetadata(String),
}

/// Abstraction for fetching and validating CIMD client metadata.
#[async_trait]
pub trait ClientMetadataFetcher: Send + Sync {
    /// Fetch and validate the CIMD document for `client_id`.
    async fn fetch_client(&self, client_id: &str) -> Result<ValidatedClient, ClientMetadataError>;
}

/// Validate that `client_id` is a well-formed HTTPS CIMD URL and return its
/// parsed URL and verified origin string.
pub fn validate_client_id_url(client_id: &str) -> Result<(Url, String), ClientMetadataError> {
    if client_id.is_empty() || client_id.len() > 2048 || client_id != client_id.trim() {
        return Err(ClientMetadataError::InvalidClientId(
            "empty, oversized, or untrimmed".to_string(),
        ));
    }
    let url = Url::parse(client_id)
        .map_err(|error| ClientMetadataError::InvalidClientId(error.to_string()))?;
    if url.scheme() != "https" {
        return Err(ClientMetadataError::InvalidClientId(
            "client_id must use https".to_string(),
        ));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(ClientMetadataError::InvalidClientId(
            "userinfo is not permitted".to_string(),
        ));
    }
    if url.fragment().is_some() {
        return Err(ClientMetadataError::InvalidClientId(
            "fragment is not permitted".to_string(),
        ));
    }
    let Some(host) = url.host_str() else {
        return Err(ClientMetadataError::InvalidClientId(
            "host is required".to_string(),
        ));
    };
    // CIMD requires a non-root path component and no dot segments.
    let path = url.path();
    if path.is_empty() || path == "/" {
        return Err(ClientMetadataError::InvalidClientId(
            "client_id must include a path component".to_string(),
        ));
    }
    if client_id.contains("/../")
        || client_id.ends_with("/..")
        || client_id.contains("/./")
        || client_id.ends_with("/.")
    {
        return Err(ClientMetadataError::InvalidClientId(
            "dot segments are not permitted".to_string(),
        ));
    }
    let origin = match url.port() {
        Some(port) => format!("https://{host}:{port}"),
        None => format!("https://{host}"),
    };
    Ok((url, origin))
}

/// Validate a parsed CIMD JSON document against the requested `client_id`.
pub fn validate_client_metadata(
    expected_client_id: &str,
    client_origin: String,
    doc: ClientMetadata,
) -> Result<ValidatedClient, ClientMetadataError> {
    if doc.client_id != expected_client_id {
        return Err(ClientMetadataError::InvalidMetadata(
            "client_id in metadata document does not match requested client_id".to_string(),
        ));
    }
    if doc.redirect_uris.is_empty() || doc.redirect_uris.len() > 32 {
        return Err(ClientMetadataError::InvalidMetadata(
            "redirect_uris must contain between 1 and 32 entries".to_string(),
        ));
    }
    for uri in &doc.redirect_uris {
        validate_registered_redirect_uri(uri)?;
    }
    if let Some(auth_method) = &doc.token_endpoint_auth_method {
        if auth_method != "none" {
            return Err(ClientMetadataError::InvalidMetadata(format!(
                "unsupported token_endpoint_auth_method {auth_method:?}; only \"none\" is supported"
            )));
        }
    }
    if let Some(grants) = &doc.grant_types {
        if !grants.iter().any(|grant| grant == "authorization_code") {
            return Err(ClientMetadataError::InvalidMetadata(
                "grant_types must include authorization_code".to_string(),
            ));
        }
    }
    if let Some(responses) = &doc.response_types {
        if !responses.iter().any(|response| response == "code") {
            return Err(ClientMetadataError::InvalidMetadata(
                "response_types must include code".to_string(),
            ));
        }
    }
    let client_name = doc.client_name.and_then(|name| {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.chars().take(MAX_CLIENT_NAME_LEN).collect())
        }
    });
    Ok(ValidatedClient {
        client_id: doc.client_id,
        client_origin,
        client_name,
        redirect_uris: doc.redirect_uris,
    })
}

fn validate_registered_redirect_uri(raw: &str) -> Result<(), ClientMetadataError> {
    if raw.is_empty() || raw.len() > 2048 || raw != raw.trim() {
        return Err(ClientMetadataError::InvalidMetadata(
            "redirect_uri is empty, oversized, or untrimmed".to_string(),
        ));
    }
    let parsed = Url::parse(raw).map_err(|error| {
        ClientMetadataError::InvalidMetadata(format!("invalid redirect_uri: {error}"))
    })?;
    if parsed.fragment().is_some() {
        return Err(ClientMetadataError::InvalidMetadata(
            "redirect_uri must not contain a fragment".to_string(),
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(ClientMetadataError::InvalidMetadata(
            "redirect_uri must not contain userinfo".to_string(),
        ));
    }
    match parsed.scheme() {
        "https" => {
            if parsed.host_str().is_none() {
                return Err(ClientMetadataError::InvalidMetadata(
                    "https redirect_uri must have a host".to_string(),
                ));
            }
            Ok(())
        }
        "http" => {
            // OAuth 2.1 allows loopback HTTP redirect URIs for native/local clients.
            let is_loopback =
                matches!(parsed.host_str(), Some("127.0.0.1" | "[::1]" | "localhost"));
            if !is_loopback {
                return Err(ClientMetadataError::InvalidMetadata(
                    "non-loopback http redirect_uri is forbidden".to_string(),
                ));
            }
            Ok(())
        }
        other => Err(ClientMetadataError::InvalidMetadata(format!(
            "unsupported redirect_uri scheme {other:?}"
        ))),
    }
}

/// Check whether an IP address is globally routable (SSRF defense).
///
/// Rejects loopback, private, link-local, CGNAT, unspecified, broadcast,
/// multicast, documentation, benchmarking, reserved, and IPv4-mapped non-public
/// IPv6 addresses.
pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_ipv4(v4),
        IpAddr::V6(v6) => is_public_ipv6(v6),
    }
}

fn is_public_ipv4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    let is_cgnat = octets[0] == 100 && (octets[1] & 0b1100_0000) == 64; // 100.64.0.0/10
    let is_benchmark = octets[0] == 198 && (octets[1] & 0b1111_1110) == 18; // 198.18.0.0/15
    let is_reserved = octets[0] >= 240; // 240.0.0.0/4
    let is_this_network = octets[0] == 0; // 0.0.0.0/8

    !ip.is_private()
        && !ip.is_loopback()
        && !ip.is_link_local()
        && !ip.is_broadcast()
        && !ip.is_documentation()
        && !ip.is_multicast()
        && !ip.is_unspecified()
        && !is_cgnat
        && !is_benchmark
        && !is_reserved
        && !is_this_network
}

fn is_public_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(mapped) = ip.to_ipv4_mapped() {
        return is_public_ipv4(mapped);
    }
    let segments = ip.segments();
    let is_unique_local = (segments[0] & 0xfe00) == 0xfc00; // fc00::/7
    let is_link_local = (segments[0] & 0xffc0) == 0xfe80; // fe80::/10
    let is_documentation = segments[0] == 0x2001 && segments[1] == 0x0db8; // 2001:db8::/32
    let is_site_local = (segments[0] & 0xffc0) == 0xfec0; // fec0::/10 (deprecated)
                                                          // Only global unicast 2000::/3 is considered globally routable.
    let is_global_unicast = (segments[0] & 0xe000) == 0x2000;

    is_global_unicast
        && !ip.is_loopback()
        && !ip.is_unspecified()
        && !ip.is_multicast()
        && !is_unique_local
        && !is_link_local
        && !is_documentation
        && !is_site_local
}

#[derive(Clone)]
struct CachedClient {
    client: ValidatedClient,
    expires_at: Instant,
}

/// Production SSRF-safe CIMD fetcher with bounded in-memory cache.
pub struct SsrfSafeCimdFetcher {
    timeout: Duration,
    max_bytes: usize,
    cache_ttl: Duration,
    max_cache_entries: usize,
    cache: Mutex<HashMap<String, CachedClient>>,
}

impl Default for SsrfSafeCimdFetcher {
    fn default() -> Self {
        Self::new()
    }
}

impl SsrfSafeCimdFetcher {
    /// Create a fetcher with production security defaults.
    pub fn new() -> Self {
        Self {
            timeout: DEFAULT_CIMD_TIMEOUT,
            max_bytes: MAX_CIMD_BYTES,
            cache_ttl: DEFAULT_CIMD_CACHE_TTL,
            max_cache_entries: DEFAULT_CIMD_CACHE_MAX_ENTRIES,
            cache: Mutex::new(HashMap::new()),
        }
    }

    fn cache_get(&self, client_id: &str, now: Instant) -> Option<ValidatedClient> {
        let mut guard = match self.cache.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.retain(|_, entry| entry.expires_at > now);
        guard.get(client_id).map(|entry| entry.client.clone())
    }

    fn cache_insert(&self, client_id: String, client: ValidatedClient, now: Instant) {
        let mut guard = match self.cache.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.retain(|_, entry| entry.expires_at > now);
        if guard.len() >= self.max_cache_entries {
            if let Some(oldest_key) = guard
                .iter()
                .min_by_key(|(_, entry)| entry.expires_at)
                .map(|(key, _)| key.clone())
            {
                guard.remove(&oldest_key);
            }
        }
        guard.insert(
            client_id,
            CachedClient {
                client,
                expires_at: now + self.cache_ttl,
            },
        );
    }
}

#[async_trait]
impl ClientMetadataFetcher for SsrfSafeCimdFetcher {
    async fn fetch_client(&self, client_id: &str) -> Result<ValidatedClient, ClientMetadataError> {
        let (url, client_origin) = validate_client_id_url(client_id)?;
        let now = Instant::now();
        if let Some(cached) = self.cache_get(client_id, now) {
            return Ok(cached);
        }

        let host = url
            .host_str()
            .ok_or_else(|| ClientMetadataError::InvalidClientId("missing host".to_string()))?;
        let port = url.port_or_known_default().unwrap_or(443);

        // Reject literal non-public IPs immediately before DNS lookup.
        if let Ok(literal_ip) = host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<IpAddr>()
        {
            if !is_public_ip(literal_ip) {
                return Err(ClientMetadataError::SsrfBlocked(
                    "client_id targets a non-public IP address".to_string(),
                ));
            }
        }

        // Resolve DNS once, validate EVERY returned IP is globally routable,
        // and pin those exact SocketAddrs in the reqwest client to stop DNS rebinding.
        let resolved: Vec<SocketAddr> =
            tokio::time::timeout(self.timeout, tokio::net::lookup_host((host, port)))
                .await
                .map_err(|_| ClientMetadataError::FetchFailed("DNS lookup timed out".to_string()))?
                .map_err(|error| {
                    ClientMetadataError::SsrfBlocked(format!("DNS lookup failed: {error}"))
                })?
                .collect();

        if resolved.is_empty() {
            return Err(ClientMetadataError::SsrfBlocked(
                "DNS returned no addresses".to_string(),
            ));
        }
        for addr in &resolved {
            if !is_public_ip(addr.ip()) {
                return Err(ClientMetadataError::SsrfBlocked(
                    "resolved address is not publicly routable".to_string(),
                ));
            }
        }

        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(self.timeout)
            .connect_timeout(self.timeout)
            .resolve_to_addrs(host, &resolved)
            .build()
            .map_err(|error| {
                ClientMetadataError::FetchFailed(format!("could not build HTTP client: {error}"))
            })?;

        let response = client
            .get(url.as_str())
            .header(reqwest::header::ACCEPT, "application/json")
            .send()
            .await
            .map_err(|error| ClientMetadataError::FetchFailed(error.to_string()))?;

        if !response.status().is_success() {
            return Err(ClientMetadataError::FetchFailed(format!(
                "unexpected HTTP status {}",
                response.status()
            )));
        }

        if let Some(content_length) = response.content_length() {
            if content_length > self.max_bytes as u64 {
                return Err(ClientMetadataError::TooLarge);
            }
        }

        let mut body = Vec::new();
        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk =
                chunk.map_err(|error| ClientMetadataError::FetchFailed(error.to_string()))?;
            if body.len().saturating_add(chunk.len()) > self.max_bytes {
                return Err(ClientMetadataError::TooLarge);
            }
            body.extend_from_slice(&chunk);
        }

        let doc: ClientMetadata = serde_json::from_slice(&body)
            .map_err(|error| ClientMetadataError::InvalidMetadata(error.to_string()))?;
        let validated = validate_client_metadata(client_id, client_origin, doc)?;
        self.cache_insert(client_id.to_string(), validated.clone(), Instant::now());
        Ok(validated)
    }
}
