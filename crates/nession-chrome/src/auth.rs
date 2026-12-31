//! Remote browser-control capability model and domain allowlist enforcement (#5767).
//!
//! Enabling `Allow AI to use this browser remotely` (`opt_in_enabled`) in the
//! paired Chrome extension popup directly authorizes inactive background `owned`
//! tabs (max 8). When `domain_allowlist_enabled` is `true`, only normalized
//! entries in `allowed_domains` (and strict dot-boundary subdomains for domain
//! names; exact match only for IP literals) are permitted.

use std::collections::HashSet;
use std::net::{IpAddr, Ipv6Addr};

use url::{Host, Url};

use crate::adapter::MAX_URL_LEN;
use crate::manager::Fault;
use crate::model::{ChromeOutcomeCode as Code, ChromeRemoteReadiness};

pub const MAX_ALLOWED_DOMAINS: usize = 128;
pub const MAX_DOMAIN_LEN: usize = 253;
pub const OWNED_TAB_LIMIT: usize = 8;
pub const OWNED_TAB_TTL_MS: i64 = 15 * 60 * 1000;
/// Bridge protocol version shared between the Agent native messaging host and
/// the paired Chrome extension (#5818). Increment on any breaking bridge change.
pub const BRIDGE_PROTOCOL_VERSION: u32 = 2;

const MAX_DOMAIN_INPUT_LEN: usize = 2048;

const FORBIDDEN_PREFIXES: &[&str] = &[
    "about:",
    "blob:",
    "chrome:",
    "chrome-extension:",
    "data:",
    "devtools:",
    "file:",
    "ftp:",
    "javascript:",
    "mailto:",
    "tel:",
    "view-source:",
    "ws:",
    "wss:",
];

/// Remote-control capabilities and optional domain allowlist reported by an
/// attached external Chrome extension (#5767, #5818).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExternalRemoteControlCapabilities {
    pub supported: bool,
    pub opt_in_enabled: bool,
    pub chrome_permissions_ready: bool,
    pub default_profile: bool,
    pub domain_allowlist_enabled: bool,
    pub allowed_domains: Vec<String>,
    pub bridge_protocol_version: Option<u32>,
    pub compatible_nession: Option<String>,
    pub extension_version: Option<String>,
    pub agent_version: Option<String>,
}

impl ExternalRemoteControlCapabilities {
    pub fn expected_agent_version(&self) -> &str {
        self.agent_version
            .as_deref()
            .unwrap_or(env!("CARGO_PKG_VERSION"))
    }

    pub fn is_protocol_compatible(&self) -> bool {
        self.bridge_protocol_version == Some(BRIDGE_PROTOCOL_VERSION)
            && self.compatible_nession.as_deref() == Some(self.expected_agent_version())
    }

    pub fn has_explicit_version_mismatch(&self) -> bool {
        self.bridge_protocol_version
            .is_some_and(|v| v != BRIDGE_PROTOCOL_VERSION)
            || self
                .compatible_nession
                .as_deref()
                .is_some_and(|v| v != self.expected_agent_version())
    }

    pub fn readiness(&self, connected: bool, paired: bool) -> ChromeRemoteReadiness {
        if !paired {
            return ChromeRemoteReadiness::Unpaired;
        }
        if !connected {
            return ChromeRemoteReadiness::Offline;
        }
        if !self.supported {
            return if self.has_explicit_version_mismatch() {
                ChromeRemoteReadiness::UpgradeRequired
            } else {
                ChromeRemoteReadiness::Unsupported
            };
        }
        if !self.is_protocol_compatible() {
            return ChromeRemoteReadiness::UpgradeRequired;
        }
        if !self.chrome_permissions_ready {
            return ChromeRemoteReadiness::LocalSetupRequired;
        }
        if !self.opt_in_enabled {
            return ChromeRemoteReadiness::ManualOnly;
        }
        ChromeRemoteReadiness::Ready
    }

    /// Validate that `raw` is a safe `http`/`https` URL without userinfo and,
    /// when `domain_allowlist_enabled` is `true`, that its canonical host matches
    /// at least one entry in `allowed_domains`. Empty allowlist fails closed.
    pub fn check_url_allowed(&self, raw: &str) -> Result<(String, String), Fault> {
        let (normalized, origin, host) = validate_external_http_url(raw)?;
        if self.domain_allowlist_enabled
            && !host_matches_any_allowed_domain(&host, &self.allowed_domains)
        {
            return Err(Fault::new(
                Code::PermissionDenied,
                "chrome_domain_not_allowed",
            ));
        }
        Ok((normalized, origin))
    }
}

fn invalid_domain() -> Fault {
    Fault::new(Code::InvalidRequest, "chrome_invalid_domain")
}

fn canonicalize_domain_host(raw_domain: &str) -> Result<String, Fault> {
    if raw_domain.starts_with('.') || raw_domain.contains("..") {
        return Err(invalid_domain());
    }
    let trimmed = raw_domain.strip_suffix('.').unwrap_or(raw_domain);
    if trimmed.is_empty() || trimmed.len() > MAX_DOMAIN_LEN {
        return Err(invalid_domain());
    }
    for label in trimmed.split('.') {
        if label.is_empty() || label.len() > 63 {
            return Err(invalid_domain());
        }
        if label.starts_with('-') || label.ends_with('-') {
            return Err(invalid_domain());
        }
        let bytes = label.as_bytes();
        if !bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
        {
            return Err(invalid_domain());
        }
    }
    Ok(trimmed.to_owned())
}

fn extract_host_from_parsed(parsed: &Url) -> Result<String, Fault> {
    match parsed.host() {
        Some(Host::Ipv4(ip)) => Ok(ip.to_string()),
        Some(Host::Ipv6(ip)) => Ok(ip.to_string()),
        Some(Host::Domain(domain)) => canonicalize_domain_host(domain),
        None => Err(invalid_domain()),
    }
}

/// Normalize one allowlist entry to a canonical lowercase bare hostname or IP literal.
///
/// Accepts optional `http://` or `https://` scheme, optional path/query/fragment,
/// optional port, and a single leading `*.` wildcard prefix. Rejects control
/// characters, embedded whitespace, non-http(s) schemes, userinfo credentials,
/// interior/bare wildcards, and invalid DNS labels.
pub fn normalize_allowed_domain(raw: &str) -> Result<String, Fault> {
    if raw.chars().any(char::is_control) {
        return Err(invalid_domain());
    }
    let trimmed = raw.trim_matches(' ');
    if trimmed.is_empty()
        || trimmed.len() > MAX_DOMAIN_INPUT_LEN
        || trimmed.chars().any(char::is_whitespace)
    {
        return Err(invalid_domain());
    }
    let lower = trimmed.to_ascii_lowercase();
    if let Some(scheme_sep) = lower.find("://") {
        let scheme = &lower[..scheme_sep];
        if scheme != "http" && scheme != "https" {
            return Err(invalid_domain());
        }
        if lower.contains('*') {
            return Err(invalid_domain());
        }
        let parsed = Url::parse(&lower).map_err(|_| invalid_domain())?;
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return Err(invalid_domain());
        }
        return extract_host_from_parsed(&parsed);
    }

    if FORBIDDEN_PREFIXES
        .iter()
        .any(|prefix| lower.starts_with(prefix))
    {
        return Err(invalid_domain());
    }

    let without_wildcard = lower.strip_prefix("*.").unwrap_or(&lower);
    if without_wildcard.contains('*') {
        return Err(invalid_domain());
    }

    let host_and_port = without_wildcard.split(['/', '?', '#']).next().unwrap_or("");
    if host_and_port.is_empty() || host_and_port.contains('@') {
        return Err(invalid_domain());
    }

    // Bare IPv6 literal without brackets (e.g. `::1`, `2001:db8::1`).
    if !host_and_port.starts_with('[') {
        if let Ok(ip) = host_and_port.parse::<Ipv6Addr>() {
            return Ok(ip.to_string());
        }
        // Reject dangling colon or non-numeric port before invoking Url::parse.
        if let Some((host_part, port_part)) = host_and_port.rsplit_once(':') {
            if host_part.contains(':')
                || port_part.is_empty()
                || !port_part.bytes().all(|b| b.is_ascii_digit())
            {
                return Err(invalid_domain());
            }
        }
    } else if host_and_port.ends_with(':') {
        return Err(invalid_domain());
    }

    let synthetic = format!("http://{host_and_port}");
    let parsed = Url::parse(&synthetic).map_err(|_| invalid_domain())?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(invalid_domain());
    }
    extract_host_from_parsed(&parsed)
}

/// Normalize and deduplicate a bounded allowlist (fail closed on any invalid
/// entry or list exceeding `MAX_ALLOWED_DOMAINS`).
pub fn normalize_allowed_domains(entries: &[String]) -> Result<Vec<String>, Fault> {
    if entries.len() > MAX_ALLOWED_DOMAINS {
        return Err(Fault::new(
            Code::InvalidRequest,
            "chrome_domain_allowlist_limit_exceeded",
        ));
    }
    let mut seen = HashSet::with_capacity(entries.len());
    let mut out = Vec::with_capacity(entries.len());
    for raw in entries {
        let normalized = normalize_allowed_domain(raw)?;
        if seen.insert(normalized.clone()) {
            out.push(normalized);
        }
    }
    Ok(out)
}

/// Check whether canonical `host` matches canonical `allowed`.
///
/// IP literals match exact address only. Domain names match themselves and any
/// subdomain strictly on a dot boundary (`notgithub.com` never matches `github.com`).
pub fn host_matches_allowed_domain(host: &str, allowed: &str) -> bool {
    if host.is_empty() || allowed.is_empty() {
        return false;
    }
    if host.parse::<IpAddr>().is_ok() || allowed.parse::<IpAddr>().is_ok() {
        return host == allowed;
    }
    if host == allowed {
        return true;
    }
    host.strip_suffix(allowed)
        .is_some_and(|prefix| prefix.ends_with('.'))
}

pub fn host_matches_any_allowed_domain(host: &str, allowed_domains: &[String]) -> bool {
    allowed_domains
        .iter()
        .any(|allowed| host_matches_allowed_domain(host, allowed))
}

/// Strictly validate an external owned-tab URL as `http://` or `https://`
/// without userinfo credentials or opaque `"null"` origin.
///
/// Returns `(normalized_url, origin, canonical_host)`.
pub fn validate_external_http_url(raw: &str) -> Result<(String, String, String), Fault> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_URL_LEN || trimmed.chars().any(char::is_control) {
        return Err(Fault::new(Code::InvalidRequest, "chrome_invalid_url"));
    }
    let parsed =
        Url::parse(trimmed).map_err(|_| Fault::new(Code::InvalidRequest, "chrome_invalid_url"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(Fault::new(
            Code::PermissionDenied,
            "chrome_forbidden_url_scheme",
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(Fault::new(
            Code::PermissionDenied,
            "chrome_url_userinfo_forbidden",
        ));
    }
    let origin = parsed.origin().ascii_serialization();
    if origin == "null" {
        return Err(Fault::new(
            Code::PermissionDenied,
            "chrome_forbidden_url_origin",
        ));
    }
    let host = extract_host_from_parsed(&parsed)
        .map_err(|_| Fault::new(Code::PermissionDenied, "chrome_forbidden_url_origin"))?;
    Ok((parsed.into(), origin, host))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_domain_accepts_expected_forms_and_strips_wrappers() {
        assert_eq!(
            normalize_allowed_domain("github.com").unwrap(),
            "github.com"
        );
        assert_eq!(
            normalize_allowed_domain("  GitHub.COM  ").unwrap(),
            "github.com"
        );
        assert_eq!(
            normalize_allowed_domain("https://Sub.Example.COM:8443/path?a=1#frag").unwrap(),
            "sub.example.com"
        );
        assert_eq!(
            normalize_allowed_domain("http://example.com/foo").unwrap(),
            "example.com"
        );
        assert_eq!(
            normalize_allowed_domain("*.github.com").unwrap(),
            "github.com"
        );
        assert_eq!(
            normalize_allowed_domain("*.example.com/docs").unwrap(),
            "example.com"
        );
        assert_eq!(
            normalize_allowed_domain("example.com.").unwrap(),
            "example.com"
        );
        assert_eq!(
            normalize_allowed_domain("192.0.2.1:8080/dashboard").unwrap(),
            "192.0.2.1"
        );
        assert_eq!(normalize_allowed_domain("127.0.0.1").unwrap(), "127.0.0.1");
        assert_eq!(normalize_allowed_domain("[::1]:8080").unwrap(), "::1");
        assert_eq!(normalize_allowed_domain("::1").unwrap(), "::1");
        assert_eq!(
            normalize_allowed_domain("http://[2001:DB8::1]/test").unwrap(),
            "2001:db8::1"
        );
    }

    #[test]
    fn normalize_domain_rejects_invalid_wildcards_control_schemes_and_userinfo() {
        for bad in [
            "",
            "   ",
            "*",
            "*.",
            "foo.*.com",
            "https://*.github.com",
            "https://user:pass@github.com",
            "user@github.com",
            "chrome://settings",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "javascript:123",
            "data:text/html,hi",
            "about:blank",
            "ftp://example.com",
            ".github.com",
            "github..com",
            "-github.com",
            "github-.com",
            "github.com:abc",
            "github.com:",
            "git hub.com",
            "github.com\n",
            "github.com\0evil.com",
        ] {
            assert!(
                normalize_allowed_domain(bad).is_err(),
                "should reject invalid domain input: {bad:?}"
            );
        }

        let too_long_label = format!("{}.com", "a".repeat(64));
        assert!(normalize_allowed_domain(&too_long_label).is_err());

        let too_long_domain = format!(
            "{}.{}.{}.{}.com",
            "a".repeat(60),
            "b".repeat(60),
            "c".repeat(60),
            "d".repeat(69)
        );
        assert!(too_long_domain.len() > MAX_DOMAIN_LEN);
        assert!(normalize_allowed_domain(&too_long_domain).is_err());
    }

    #[test]
    fn normalize_allowed_domains_dedupes_and_enforces_cap() {
        let deduped = normalize_allowed_domains(&[
            "GitHub.com".into(),
            "https://github.com/org/repo".into(),
            "*.github.com".into(),
            "docs.example".into(),
        ])
        .unwrap();
        assert_eq!(deduped, vec!["github.com", "docs.example"]);

        let ok_max: Vec<String> = (0..MAX_ALLOWED_DOMAINS)
            .map(|i| format!("host-{i}.example"))
            .collect();
        assert_eq!(
            normalize_allowed_domains(&ok_max).unwrap().len(),
            MAX_ALLOWED_DOMAINS
        );

        let over_max: Vec<String> = (0..=MAX_ALLOWED_DOMAINS)
            .map(|i| format!("host-{i}.example"))
            .collect();
        assert!(normalize_allowed_domains(&over_max).is_err());
    }

    #[test]
    fn host_matching_enforces_dot_boundary_and_exact_ip_literals() {
        assert!(host_matches_allowed_domain("github.com", "github.com"));
        assert!(host_matches_allowed_domain("api.github.com", "github.com"));
        assert!(host_matches_allowed_domain(
            "a.b.c.github.com",
            "github.com"
        ));
        assert!(!host_matches_allowed_domain("notgithub.com", "github.com"));
        assert!(!host_matches_allowed_domain(
            "github.com.evil.com",
            "github.com"
        ));
        assert!(!host_matches_allowed_domain("evil.com", "github.com"));

        assert!(host_matches_allowed_domain("127.0.0.1", "127.0.0.1"));
        assert!(!host_matches_allowed_domain("127.0.0.2", "127.0.0.1"));
        assert!(!host_matches_allowed_domain("sub.127.0.0.1", "127.0.0.1"));
        assert!(host_matches_allowed_domain("::1", "::1"));
        assert!(!host_matches_allowed_domain("::2", "::1"));
    }

    #[test]
    fn check_url_allowed_handles_allowlist_off_on_empty_and_forbidden_urls() {
        let off = ExternalRemoteControlCapabilities {
            supported: true,
            opt_in_enabled: true,
            chrome_permissions_ready: true,
            default_profile: false,
            domain_allowlist_enabled: false,
            allowed_domains: Vec::new(),
            bridge_protocol_version: Some(BRIDGE_PROTOCOL_VERSION),
            compatible_nession: Some("1.9.0".into()),
            extension_version: Some("1.9.0".into()),
            agent_version: Some("1.9.0".into()),
        };
        assert_eq!(
            off.check_url_allowed("https://anything.example/path?q=1")
                .unwrap()
                .1,
            "https://anything.example"
        );
        for bad in [
            "chrome://settings",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,hi",
            "about:blank",
            "https://user:pass@example.com",
        ] {
            assert_eq!(
                off.check_url_allowed(bad).unwrap_err().code,
                Code::PermissionDenied,
                "should deny {bad}"
            );
        }

        let empty_on = ExternalRemoteControlCapabilities {
            domain_allowlist_enabled: true,
            allowed_domains: Vec::new(),
            ..off.clone()
        };
        assert_eq!(
            empty_on
                .check_url_allowed("https://github.com")
                .unwrap_err()
                .message,
            "chrome_domain_not_allowed"
        );

        let on = ExternalRemoteControlCapabilities {
            domain_allowlist_enabled: true,
            allowed_domains: vec!["github.com".into(), "127.0.0.1".into()],
            ..off
        };
        assert!(on.check_url_allowed("https://github.com/org/repo").is_ok());
        assert!(on.check_url_allowed("https://api.github.com/v1").is_ok());
        assert!(on.check_url_allowed("http://127.0.0.1:8080/ok").is_ok());
        assert_eq!(
            on.check_url_allowed("https://notgithub.com")
                .unwrap_err()
                .message,
            "chrome_domain_not_allowed"
        );
        assert_eq!(
            on.check_url_allowed("https://github.com.evil.com")
                .unwrap_err()
                .message,
            "chrome_domain_not_allowed"
        );
    }

    #[test]
    fn readiness_fails_closed_on_protocol_or_version_mismatch_5818() {
        let base = ExternalRemoteControlCapabilities {
            supported: true,
            opt_in_enabled: true,
            chrome_permissions_ready: true,
            default_profile: true,
            domain_allowlist_enabled: false,
            allowed_domains: Vec::new(),
            bridge_protocol_version: Some(BRIDGE_PROTOCOL_VERSION),
            compatible_nession: Some("1.9.0".into()),
            extension_version: Some("1.9.0".into()),
            agent_version: Some("1.9.0".into()),
        };
        assert_eq!(base.readiness(true, true), ChromeRemoteReadiness::Ready);

        // Legacy v1.8.0 extension omits protocol/version metadata entirely.
        let legacy = ExternalRemoteControlCapabilities {
            bridge_protocol_version: None,
            compatible_nession: None,
            extension_version: None,
            ..base.clone()
        };
        assert_eq!(
            legacy.readiness(true, true),
            ChromeRemoteReadiness::UpgradeRequired
        );

        // Outdated or future bridge protocol fails closed.
        for bad_proto in [Some(1), Some(BRIDGE_PROTOCOL_VERSION + 1)] {
            let mismatched = ExternalRemoteControlCapabilities {
                bridge_protocol_version: bad_proto,
                ..base.clone()
            };
            assert_eq!(
                mismatched.readiness(true, true),
                ChromeRemoteReadiness::UpgradeRequired
            );
        }

        // Mismatched compatible_nession fails closed.
        let stale_version = ExternalRemoteControlCapabilities {
            compatible_nession: Some("1.8.0".into()),
            extension_version: Some("1.8.0".into()),
            ..base
        };
        assert_eq!(
            stale_version.readiness(true, true),
            ChromeRemoteReadiness::UpgradeRequired
        );

        // Unconfigured default remains Unsupported.
        assert_eq!(
            ExternalRemoteControlCapabilities::default().readiness(true, true),
            ChromeRemoteReadiness::Unsupported
        );

        // Offline/unpaired take precedence.
        assert_eq!(
            stale_version.readiness(false, true),
            ChromeRemoteReadiness::Offline
        );
        assert_eq!(
            stale_version.readiness(false, false),
            ChromeRemoteReadiness::Unpaired
        );
    }
}
