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
    /// Optional preferred token endpoint auth method (RFC 7591 singular).
    #[serde(default)]
    pub token_endpoint_auth_method: Option<String>,
    /// Optional supported token endpoint auth methods (CIMD/MCP negotiation array).
    /// When present, takes precedence over the singular preference; Nession
    /// supports only `"none"` (public client with PKCE S256).
    #[serde(default)]
    pub token_endpoint_auth_methods_supported: Option<Vec<String>>,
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
    /// Check whether `redirect_uri` is allowed by the client's registered
    /// `redirect_uris`.
    ///
    /// Non-loopback URIs require exact string equality. Native HTTP loopback
    /// redirect URIs registered without an explicit port additionally permit an
    /// ephemeral loopback port (`1..=65535`) per RFC 8252 §7.3 while requiring
    /// exact scheme (`http`), canonical loopback host (`127.0.0.1`, `[::1]`, or
    /// `localhost`), empty userinfo/fragment, and byte-exact path/query.
    pub fn allows_redirect_uri(&self, redirect_uri: &str) -> bool {
        self.redirect_uris
            .iter()
            .any(|registered| redirect_uri_matches(registered, redirect_uri))
    }
}

fn has_ambiguous_path_encoding(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    lower.contains("%2f")
        || lower.contains("%2e")
        || lower.contains("%5c")
        || raw.contains('\\')
        || raw.contains("/../")
        || raw.ends_with("/..")
        || raw.contains("/./")
        || raw.ends_with("/.")
}

/// Match `requested` against a `registered` redirect URI.
///
/// Exact string equality always matches. For RFC 8252 §7.3 native HTTP
/// loopback redirect URIs registered without an explicit port, an ephemeral
/// port `1..=65535` is permitted if and only if every other raw URI component
/// (scheme, literal loopback host, path, query) matches identically.
fn redirect_uri_matches(registered: &str, requested: &str) -> bool {
    if registered == requested {
        return true;
    }
    if requested.is_empty()
        || requested.len() > 2048
        || requested != requested.trim()
        || has_ambiguous_path_encoding(registered)
        || has_ambiguous_path_encoding(requested)
    {
        return false;
    }
    let (Ok(reg_url), Ok(req_url)) = (Url::parse(registered), Url::parse(requested)) else {
        return false;
    };
    if reg_url.scheme() != "http" || req_url.scheme() != "http" {
        return false;
    }
    if !reg_url.username().is_empty()
        || reg_url.password().is_some()
        || reg_url.fragment().is_some()
        || !req_url.username().is_empty()
        || req_url.password().is_some()
        || req_url.fragment().is_some()
    {
        return false;
    }
    // Dynamic port matching applies ONLY when the registered loopback URI omits
    // the port; an explicitly registered port requires exact string equality.
    if reg_url.port().is_some() {
        return false;
    }
    let Some(req_port) = req_url.port() else {
        return false;
    };
    if req_port == 0 {
        return false;
    }
    let Some(host) = reg_url.host_str() else {
        return false;
    };
    if !matches!(host, "127.0.0.1" | "[::1]" | "localhost") || req_url.host_str() != Some(host) {
        return false;
    }
    // Enforce exact raw authority & suffix syntax so obfuscated hosts
    // (`0177.0.0.1`, `127.1`), leading-zero ports (`:049551`), userinfo, or
    // path-normalization tricks are rejected fail-closed.
    let reg_prefix = format!("http://{host}");
    let req_prefix = format!("http://{host}:{req_port}");
    let (Some(reg_rest), Some(req_rest)) = (
        registered.strip_prefix(&reg_prefix),
        requested.strip_prefix(&req_prefix),
    ) else {
        return false;
    };
    if !(reg_rest.is_empty() || reg_rest.starts_with('/') || reg_rest.starts_with('?')) {
        return false;
    }
    reg_rest == req_rest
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
    negotiate_token_endpoint_auth_method(
        doc.token_endpoint_auth_method.as_deref(),
        doc.token_endpoint_auth_methods_supported.as_deref(),
    )?;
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

fn validate_auth_method_token(raw: &str, field: &str) -> Result<(), ClientMetadataError> {
    if raw.is_empty() || raw.len() > 64 || raw != raw.trim() {
        return Err(ClientMetadataError::InvalidMetadata(format!(
            "{field} contains an empty, oversized, or untrimmed value"
        )));
    }
    Ok(())
}

/// Negotiate the token endpoint authentication method against Nession's sole
/// supported method (`"none"` with mandatory PKCE S256).
///
/// Rules:
/// - If `token_endpoint_auth_method` (singular) is present, it must be a valid
///   non-empty trimmed token.
/// - If `token_endpoint_auth_methods_supported` (plural) is present, it takes
///   precedence for negotiation: it must be a non-empty bounded list of valid
///   tokens and MUST include `"none"` (e.g. ChatGPT's
///   `token_endpoint_auth_method = "private_key_jwt"` with
///   `token_endpoint_auth_methods_supported = ["none", "private_key_jwt"]`).
/// - If `token_endpoint_auth_methods_supported` is absent (legacy CIMD/RFC 7591),
///   `token_endpoint_auth_method` must be absent or `"none"`.
fn negotiate_token_endpoint_auth_method(
    singular: Option<&str>,
    supported: Option<&[String]>,
) -> Result<&'static str, ClientMetadataError> {
    if let Some(method) = singular {
        validate_auth_method_token(method, "token_endpoint_auth_method")?;
    }
    if let Some(methods) = supported {
        if methods.is_empty() || methods.len() > 16 {
            return Err(ClientMetadataError::InvalidMetadata(
                "token_endpoint_auth_methods_supported must contain between 1 and 16 entries"
                    .to_string(),
            ));
        }
        for method in methods {
            validate_auth_method_token(method, "token_endpoint_auth_methods_supported")?;
        }
        if methods.iter().any(|method| method == "none") {
            return Ok("none");
        }
        return Err(ClientMetadataError::InvalidMetadata(format!(
            "unsupported token_endpoint_auth_methods_supported {methods:?}; only \"none\" is supported"
        )));
    }
    match singular {
        None | Some("none") => Ok("none"),
        Some(other) => Err(ClientMetadataError::InvalidMetadata(format!(
            "unsupported token_endpoint_auth_method {other:?}; only \"none\" is supported"
        ))),
    }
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
    let is_ietf_protocol = octets[0] == 192 && octets[1] == 0 && octets[2] == 0; // 192.0.0.0/24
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
        && !is_ietf_protocol
        && !is_benchmark
        && !is_reserved
        && !is_this_network
}

/// Validated non-wildcard IPv4/IPv6 CIDR block used to deny deployment-specific
/// internal overlay ranges (e.g. WireGuard/tunnel overlays) in direct CIMD mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IpCidr {
    network: IpAddr,
    prefix_len: u8,
}

impl IpCidr {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        if trimmed != raw || trimmed.is_empty() {
            return Err("blocked CIDR must be a non-empty trimmed string".to_string());
        }
        let (addr_raw, prefix_raw) = trimmed
            .split_once('/')
            .ok_or_else(|| format!("invalid CIDR `{raw}`: missing `/prefix`"))?;
        let addr: IpAddr = addr_raw
            .parse()
            .map_err(|error| format!("invalid CIDR `{raw}` IP: {error}"))?;
        let prefix_len: u8 = prefix_raw
            .parse()
            .map_err(|error| format!("invalid CIDR `{raw}` prefix length: {error}"))?;
        let max_bits = match addr {
            IpAddr::V4(_) => 32,
            IpAddr::V6(_) => 128,
        };
        if prefix_len == 0 || prefix_len > max_bits {
            return Err(format!(
                "invalid CIDR `{raw}`: prefix length must be in 1..={max_bits}"
            ));
        }
        Ok(Self {
            network: addr,
            prefix_len,
        })
    }

    pub fn contains(&self, ip: IpAddr) -> bool {
        let normalized = match ip {
            IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4),
            v4 => v4,
        };
        match (self.network, normalized) {
            (IpAddr::V4(net), IpAddr::V4(candidate)) => {
                let mask = u32::MAX
                    .checked_shl(32 - u32::from(self.prefix_len))
                    .unwrap_or(0);
                (u32::from(net) & mask) == (u32::from(candidate) & mask)
            }
            (IpAddr::V6(net), IpAddr::V6(candidate)) => {
                let mask = u128::MAX
                    .checked_shl(128 - u32::from(self.prefix_len))
                    .unwrap_or(0);
                (u128::from(net) & mask) == (u128::from(candidate) & mask)
            }
            _ => false,
        }
    }
}

/// Parse and validate a list of deployment-specific blocked CIMD CIDRs.
pub fn parse_cimd_blocked_cidrs(raw: &[String]) -> Result<Vec<IpCidr>, String> {
    raw.iter().map(|entry| IpCidr::parse(entry)).collect()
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

/// Validate an optional controlled CIMD outbound HTTP CONNECT proxy URL.
///
/// The proxy MUST be an explicit `http://host:port` or `https://host:port`
/// endpoint with no embedded credentials, query, fragment, or non-root path.
/// Only `SsrfSafeCimdFetcher` consumes this URL; no global process proxy is
/// ever configured.
pub fn validate_cimd_proxy_url(raw: &str) -> Result<Url, String> {
    if raw.is_empty() || raw.len() > 512 || raw != raw.trim() {
        return Err("client_metadata_proxy must be a non-empty trimmed URL".to_string());
    }
    let url = Url::parse(raw).map_err(|error| format!("invalid client_metadata_proxy: {error}"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err("client_metadata_proxy must use http:// or https://".to_string());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("client_metadata_proxy must not embed credentials".to_string());
    }
    if url.host_str().is_none() {
        return Err("client_metadata_proxy must include a host".to_string());
    }
    match url.port() {
        Some(port) if port > 0 => {}
        _ => {
            return Err("client_metadata_proxy must include an explicit non-zero port".to_string())
        }
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err("client_metadata_proxy must not include a query or fragment".to_string());
    }
    if !matches!(url.path(), "" | "/") {
        return Err("client_metadata_proxy must not include a path".to_string());
    }
    Ok(url)
}

/// Reject obviously private/local/IP-literal CIMD hostnames before sending a
/// CONNECT request to a controlled CIMD egress proxy. The egress proxy itself
/// MUST also enforce fail-closed global-routable IP validation at dial time.
fn validate_proxied_cimd_target(host: &str, port: u16) -> Result<(), ClientMetadataError> {
    if port != 443 {
        return Err(ClientMetadataError::SsrfBlocked(
            "proxied CIMD fetch only allows HTTPS port 443".to_string(),
        ));
    }
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    if bare.parse::<IpAddr>().is_ok() {
        return Err(ClientMetadataError::SsrfBlocked(
            "proxied CIMD fetch rejects IP-literal client_id hosts".to_string(),
        ));
    }
    let lower = bare.trim_end_matches('.').to_ascii_lowercase();
    if lower.is_empty()
        || !lower.contains('.')
        || lower == "localhost"
        || lower.ends_with(".localhost")
        || lower.ends_with(".local")
        || lower.ends_with(".internal")
        || lower.ends_with(".arpa")
    {
        return Err(ClientMetadataError::SsrfBlocked(
            "proxied CIMD fetch rejects non-public or local hostname".to_string(),
        ));
    }
    Ok(())
}

/// Production SSRF-safe CIMD fetcher with bounded in-memory cache.
pub struct SsrfSafeCimdFetcher {
    timeout: Duration,
    max_bytes: usize,
    cache_ttl: Duration,
    max_cache_entries: usize,
    proxy_url: Option<Url>,
    blocked_cidrs: Vec<IpCidr>,
    cache: Mutex<HashMap<String, CachedClient>>,
}

impl Default for SsrfSafeCimdFetcher {
    fn default() -> Self {
        Self::new()
    }
}

impl SsrfSafeCimdFetcher {
    /// Create a fetcher with production security defaults (direct SSRF-pinned fetch).
    pub fn new() -> Self {
        Self {
            timeout: DEFAULT_CIMD_TIMEOUT,
            max_bytes: MAX_CIMD_BYTES,
            cache_ttl: DEFAULT_CIMD_CACHE_TTL,
            max_cache_entries: DEFAULT_CIMD_CACHE_MAX_ENTRIES,
            proxy_url: None,
            blocked_cidrs: Vec::new(),
            cache: Mutex::new(HashMap::new()),
        }
    }

    /// Create a fetcher that routes CIMD HTTPS requests through a controlled,
    /// fail-closed CIMD egress proxy (`[mcp.oauth].client_metadata_proxy`).
    pub fn with_proxy(proxy_url: Url) -> Self {
        Self {
            proxy_url: Some(proxy_url),
            ..Self::new()
        }
    }

    /// Attach additional deployment-specific non-public CIDRs to reject in direct mode.
    pub fn with_blocked_cidrs(mut self, blocked_cidrs: Vec<IpCidr>) -> Self {
        self.blocked_cidrs = blocked_cidrs;
        self
    }

    /// Return `true` iff `ip` is globally routable and not matched by any configured
    /// deployment-specific blocked CIDR.
    pub fn is_allowed_ip(&self, ip: IpAddr) -> bool {
        is_public_ip(ip) && !self.blocked_cidrs.iter().any(|cidr| cidr.contains(ip))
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

        let client = if let Some(proxy_url) = &self.proxy_url {
            validate_proxied_cimd_target(host, port)?;
            let proxy = reqwest::Proxy::https(proxy_url.as_str()).map_err(|error| {
                ClientMetadataError::FetchFailed(format!("invalid CIMD egress proxy: {error}"))
            })?;
            reqwest::Client::builder()
                .no_proxy()
                .proxy(proxy)
                .redirect(reqwest::redirect::Policy::none())
                .timeout(self.timeout)
                .connect_timeout(self.timeout)
                .build()
                .map_err(|error| {
                    ClientMetadataError::FetchFailed(format!(
                        "could not build proxied HTTP client: {error}"
                    ))
                })?
        } else {
            // Reject literal non-public IPs immediately before DNS lookup.
            if let Ok(literal_ip) = host
                .trim_start_matches('[')
                .trim_end_matches(']')
                .parse::<IpAddr>()
            {
                if !self.is_allowed_ip(literal_ip) {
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
                    .map_err(|_| {
                        ClientMetadataError::FetchFailed("DNS lookup timed out".to_string())
                    })?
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
                if !self.is_allowed_ip(addr.ip()) {
                    return Err(ClientMetadataError::SsrfBlocked(
                        "resolved address is not publicly routable".to_string(),
                    ));
                }
            }

            reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(self.timeout)
                .connect_timeout(self.timeout)
                .resolve_to_addrs(host, &resolved)
                .build()
                .map_err(|error| {
                    ClientMetadataError::FetchFailed(format!(
                        "could not build HTTP client: {error}"
                    ))
                })?
        };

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

#[cfg(test)]
mod tests {
    use super::*;

    fn codex_client() -> ValidatedClient {
        let doc: ClientMetadata = serde_json::from_str(
            r#"{
                "client_id": "https://chatgpt.com/oauth/codex/client.json",
                "client_name": "Codex",
                "redirect_uris": [
                    "http://127.0.0.1/callback",
                    "http://localhost/callback",
                    "http://[::1]/callback?mode=native",
                    "http://127.0.0.1:8080/fixed",
                    "https://chatgpt.com/connector_platform_oauth_redirect"
                ],
                "grant_types": ["authorization_code", "refresh_token"],
                "response_types": ["code"],
                "token_endpoint_auth_method": "none"
            }"#,
        )
        .expect("valid Codex CIMD fixture");
        validate_client_metadata(
            "https://chatgpt.com/oauth/codex/client.json",
            "https://chatgpt.com".to_string(),
            doc,
        )
        .expect("Codex CIMD must validate")
    }

    #[test]
    fn rfc8252_loopback_allows_ephemeral_port_for_native_codex_fixture() {
        let client = codex_client();
        assert!(client.allows_redirect_uri("http://127.0.0.1/callback"));
        assert!(client.allows_redirect_uri("http://127.0.0.1:49551/callback"));
        assert!(client.allows_redirect_uri("http://127.0.0.1:1/callback"));
        assert!(client.allows_redirect_uri("http://127.0.0.1:65535/callback"));
        assert!(client.allows_redirect_uri("http://localhost/callback"));
        assert!(client.allows_redirect_uri("http://localhost:8787/callback"));
        assert!(client.allows_redirect_uri("http://[::1]:51234/callback?mode=native"));
        assert!(client.allows_redirect_uri("http://127.0.0.1:8080/fixed"));
        assert!(client.allows_redirect_uri("https://chatgpt.com/connector_platform_oauth_redirect"));
    }

    #[test]
    fn rfc8252_loopback_rejects_lookalikes_userinfo_fragments_and_path_drift() {
        let client = codex_client();
        for bad in [
            // Non-loopback or lookalike hosts
            "http://127.0.0.1.evil.com:49551/callback",
            "http://localhost.evil.com:49551/callback",
            "http://0177.0.0.1:49551/callback",
            "http://127.1:49551/callback",
            "http://127.0.0.1.:49551/callback",
            "https://chatgpt.com:8443/connector_platform_oauth_redirect",
            // Scheme mismatch
            &format!("https://{}:{}/callback", "127.0.0.1", 49551),
            &format!("https://{}:{}/callback", "localhost", 49551),
            // Invalid or non-canonical ports
            "http://127.0.0.1:0/callback",
            "http://127.0.0.1:049551/callback",
            "http://127.0.0.1:/callback",
            "http://127.0.0.1:99999/callback",
            // Explicitly registered port must NOT allow another port
            "http://127.0.0.1:9090/fixed",
            // Userinfo & fragment
            "http://user@127.0.0.1:49551/callback",
            "http://user:pass@localhost:49551/callback",
            "http://127.0.0.1:49551/callback#frag",
            // Path / query mismatch or ambiguous encodings
            "http://127.0.0.1:49551/other",
            "http://127.0.0.1:49551/callback/",
            "http://127.0.0.1:49551/callback?extra=1",
            "http://[::1]:51234/callback",
            "http://[::1]:51234/callback?mode=other",
            "http://127.0.0.1:49551/callback/%2e%2e/evil",
            "http://127.0.0.1:49551/callback%2fextra",
            "http://127.0.0.1:49551/callback\\evil",
        ] {
            assert!(
                !client.allows_redirect_uri(bad),
                "expected redirect_uri to be rejected: {bad}"
            );
        }
    }

    #[test]
    fn validate_cimd_proxy_url_enforces_strict_origin_and_no_credentials() {
        assert!(validate_cimd_proxy_url("http://192.168.2.98:18443").is_ok());
        assert!(validate_cimd_proxy_url("https://egress.internal:18443/").is_ok());
        for bad in [
            "",
            " http://192.168.2.98:18443 ",
            "socks5://192.168.2.98:1080",
            "http://192.168.2.98",
            "http://192.168.2.98:0",
            "http://user:pass@192.168.2.98:18443",
            "http://192.168.2.98:18443/path",
            "http://192.168.2.98:18443/?a=1",
            "http://192.168.2.98:18443/#frag",
        ] {
            assert!(
                validate_cimd_proxy_url(bad).is_err(),
                "expected proxy URL to be rejected: {bad}"
            );
        }
    }

    #[test]
    fn validate_proxied_cimd_target_rejects_local_ip_and_non_443() {
        assert!(validate_proxied_cimd_target("chatgpt.com", 443).is_ok());
        assert!(validate_proxied_cimd_target("chatgpt.com", 8443).is_err());
        assert!(validate_proxied_cimd_target("127.0.0.1", 443).is_err());
        assert!(validate_proxied_cimd_target("192.168.2.1", 443).is_err());
        assert!(validate_proxied_cimd_target("localhost", 443).is_err());
        assert!(validate_proxied_cimd_target("svc.cluster.local", 443).is_err());
        assert!(validate_proxied_cimd_target("metadata.google.internal", 443).is_err());
        assert!(validate_proxied_cimd_target("intranet", 443).is_err());
    }

    #[test]
    fn direct_mode_ip_policy_blocks_ietf_protocol_and_configured_overlay_cidrs() {
        // 192.0.0.0/24 (RFC 6890 IETF protocol assignments) is always non-public.
        assert!(!is_public_ip("192.0.0.1".parse().unwrap()));
        assert!(!is_public_ip("::ffff:192.0.0.1".parse().unwrap()));
        // Benchmark / Clash fake-ip 198.18.0.0/15 is always non-public.
        assert!(!is_public_ip("198.18.0.1".parse().unwrap()));

        // Deployment-specific overlay CIDRs (matching nsible hk_cimd_egress policy)
        let cidrs =
            parse_cimd_blocked_cidrs(&["15.17.0.0/16".to_string(), "15.18.0.0/16".to_string()])
                .expect("valid deployment CIDRs");
        let fetcher = SsrfSafeCimdFetcher::new().with_blocked_cidrs(cidrs);

        for blocked in [
            "15.17.240.2",
            "15.18.240.2",
            "::ffff:15.17.240.2",
            "::ffff:15.18.240.2",
            "192.0.0.1",
            "192.168.2.1",
            "127.0.0.1",
            "100.64.0.1",
            "198.18.0.1",
            "fc00::1",
            "fe80::1",
        ] {
            assert!(
                !fetcher.is_allowed_ip(blocked.parse().unwrap()),
                "expected blocked IP: {blocked}"
            );
        }
        for allowed in ["104.18.32.47", "172.64.155.209", "1.1.1.1", "2606:4700::1"] {
            assert!(
                fetcher.is_allowed_ip(allowed.parse().unwrap()),
                "expected allowed public IP: {allowed}"
            );
        }

        // Fail-closed CIDR parsing rejects wildcards and malformed entries.
        for bad in [
            "",
            " 15.17.0.0/16 ",
            "0.0.0.0/0",
            "::/0",
            "15.17.0.0",
            "15.17.0.0/33",
        ] {
            assert!(
                IpCidr::parse(bad).is_err(),
                "expected invalid CIDR to fail closed: {bad}"
            );
        }
    }

    #[test]
    fn chatgpt_and_legacy_token_endpoint_auth_method_negotiation() {
        // 1. Real ChatGPT production CIMD fixture: singular private_key_jwt + plural [none, private_key_jwt]
        let chatgpt_json = r#"{
            "client_id": "https://chatgpt.com/oauth/client.json",
            "client_name": "ChatGPT",
            "redirect_uris": ["https://chatgpt.com/connector_platform_oauth_redirect"],
            "token_endpoint_auth_method": "private_key_jwt",
            "token_endpoint_auth_methods_supported": ["none", "private_key_jwt"],
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"]
        }"#;
        let chatgpt_doc: ClientMetadata =
            serde_json::from_str(chatgpt_json).expect("parse real ChatGPT CIMD");
        let validated = validate_client_metadata(
            "https://chatgpt.com/oauth/client.json",
            "https://chatgpt.com".to_string(),
            chatgpt_doc,
        )
        .expect("plural [none, private_key_jwt] must negotiate public-client none");
        assert!(
            validated.allows_redirect_uri("https://chatgpt.com/connector_platform_oauth_redirect")
        );
        assert!(!validated.allows_redirect_uri("https://chatgpt.com/other"));

        // 2. Real Codex CIMD fixture: singular none + plural [none]
        assert_eq!(
            negotiate_token_endpoint_auth_method(Some("none"), Some(&["none".to_string()])),
            Ok("none")
        );

        // 3. Legacy CIMD without plural array: omitted or singular "none" allowed
        assert_eq!(negotiate_token_endpoint_auth_method(None, None), Ok("none"));
        assert_eq!(
            negotiate_token_endpoint_auth_method(Some("none"), None),
            Ok("none")
        );

        // 4. Negative / fail-closed cases
        assert!(negotiate_token_endpoint_auth_method(Some("private_key_jwt"), None).is_err());
        assert!(negotiate_token_endpoint_auth_method(Some("client_secret_basic"), None).is_err());
        assert!(negotiate_token_endpoint_auth_method(Some("client_secret_post"), None).is_err());
        assert!(negotiate_token_endpoint_auth_method(
            Some("none"),
            Some(&["private_key_jwt".to_string()])
        )
        .is_err());
        assert!(negotiate_token_endpoint_auth_method(
            None,
            Some(&[
                "private_key_jwt".to_string(),
                "client_secret_basic".to_string()
            ])
        )
        .is_err());
        assert!(negotiate_token_endpoint_auth_method(Some("none"), Some(&[])).is_err());
        assert!(negotiate_token_endpoint_auth_method(Some(""), None).is_err());
        assert!(negotiate_token_endpoint_auth_method(Some(" none "), None).is_err());
        assert!(negotiate_token_endpoint_auth_method(
            Some("private_key_jwt"),
            Some(&["none".to_string(), "".to_string()])
        )
        .is_err());
        assert!(negotiate_token_endpoint_auth_method(
            Some("private_key_jwt"),
            Some(&[" none ".to_string()])
        )
        .is_err());
    }
}
