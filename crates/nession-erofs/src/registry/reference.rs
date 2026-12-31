//! Standard Docker / OCI Distribution reference parsing and resolution (#5845).
//!
//! Follows the Docker / OCI first-segment rule:
//! - If the first path segment (before the first `/`) contains `.` or `:`, or
//!   equals `localhost` (case-insensitive), it is an **explicit registry
//!   authority** (e.g. `ghcr.io/bestnathan/nession-toolchain:jq-1.8.1`,
//!   `192.168.2.123:2233/aaa/jq:1.5.1`).
//! - Otherwise, the reference is **unqualified** (e.g.
//!   `bestnathan/nession-toolchain:jq-1.8.1`, `nession-toolchain:jq-1.8.1`, or
//!   a bare `sha256:<64 hex>` digest) and resolves against the caller's
//!   configured [`DefaultRegistry`].
//!
//! Repository paths strictly enforce the lowercase OCI grammar
//! (`[a-z0-9._/-]+`); uppercase paths are rejected with an explicit diagnostic
//! rather than silently lowercased.

use super::{is_loopback_host, split_host_entry, RegistryError, RegistryResult, RemoteReference};
use crate::digest::is_valid_digest;

/// A parsed OCI reference before applying `default_registry`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedOciReference {
    /// Carries an explicit registry authority in the first path segment.
    Explicit {
        authority: String,
        repository: String,
        reference: RemoteReference,
    },
    /// No explicit registry; resolves against `default_registry`.
    Unqualified {
        repository: String,
        reference: RemoteReference,
    },
    /// A bare `sha256:<64 lowercase hex>` digest with no repository path.
    DigestOnly { digest: String },
}

/// Configured default registry for unqualified OCI references (`[erofs.registry] default_registry`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum DefaultRegistry {
    /// The connected `nession-server` LAN `/v2/` registry (`"server"`).
    #[default]
    Server,
    /// An explicit OCI registry authority with an optional repository prefix
    /// (e.g. `"ghcr.io"`, `"ghcr.io/bestnathan"`, `"192.168.2.123:2233"`).
    Oci {
        authority: String,
        repository_prefix: Option<String>,
    },
}

impl DefaultRegistry {
    /// Parse a configured `default_registry` value.
    pub fn parse(raw: &str) -> RegistryResult<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(RegistryError::InvalidEndpoint(
                "default_registry must not be empty".to_string(),
            ));
        }
        if trimmed.eq_ignore_ascii_case("server") {
            return Ok(Self::Server);
        }
        if trimmed.contains("://")
            || trimmed.contains('?')
            || trimmed.contains('#')
            || trimmed.contains('@')
            || trimmed.chars().any(|c| c.is_whitespace() || c.is_control())
        {
            return Err(RegistryError::InvalidEndpoint(format!(
                "default_registry {trimmed:?} must be \"server\" or host[:port][/prefix] without scheme, userinfo, query, or whitespace"
            )));
        }
        if trimmed.starts_with('/') || trimmed.ends_with('/') {
            return Err(RegistryError::InvalidEndpoint(format!(
                "default_registry {trimmed:?} must not start or end with '/'"
            )));
        }
        let (authority, prefix) = match trimmed.split_once('/') {
            Some((host, rest)) => {
                if rest.is_empty() {
                    return Err(RegistryError::InvalidEndpoint(format!(
                        "default_registry {trimmed:?} has an empty repository prefix"
                    )));
                }
                super::validate_remote_repository(rest)?;
                (host, Some(rest.to_string()))
            }
            None => (trimmed, None),
        };
        validate_authority_token(authority)?;
        Ok(Self::Oci {
            authority: normalize_authority(authority),
            repository_prefix: prefix,
        })
    }
}

/// The final resolved target after applying `default_registry` and `insecure_registries`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedOciTarget {
    /// Fetch from the connected `nession-server` LAN `/v2/`.
    Server {
        repository: Option<String>,
        reference: RemoteReference,
    },
    /// Fetch directly from an OCI Distribution v2 registry.
    Oci {
        origin: String,
        authority: String,
        repository: String,
        reference: RemoteReference,
        insecure_http: bool,
    },
}

/// Parse an OCI reference according to Docker/OCI first-segment rules.
pub fn parse_oci_reference(raw: &str) -> RegistryResult<ParsedOciReference> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(RegistryError::InvalidReference(
            "OCI image reference must not be empty".to_string(),
        ));
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(RegistryError::InvalidReference(format!(
            "OCI image reference {trimmed:?} must not contain whitespace or control characters"
        )));
    }
    if trimmed.contains("://") {
        return Err(RegistryError::InvalidReference(
            "OCI image reference must not include a URL scheme (use host[:port]/repo:tag)"
                .to_string(),
        ));
    }
    if trimmed.contains('?') || trimmed.contains('#') {
        return Err(RegistryError::InvalidReference(
            "OCI image reference must not include a query or fragment".to_string(),
        ));
    }

    // Bare digest-only reference (`sha256:<64 lowercase hex>`).
    if !trimmed.contains('/') && !trimmed.contains('@') && is_valid_digest(trimmed) {
        return Ok(ParsedOciReference::DigestOnly {
            digest: trimmed.to_string(),
        });
    }

    // Reject userinfo (`user:pass@...` or multiple `@`).
    if trimmed.matches('@').count() > 1 {
        return Err(RegistryError::InvalidReference(
            "userinfo is not permitted in OCI image references".to_string(),
        ));
    }
    if let Some((before_at, after_at)) = trimmed.split_once('@') {
        if !after_at.starts_with(crate::digest::DIGEST_PREFIX) {
            return Err(RegistryError::InvalidReference(
                "userinfo is not permitted in OCI image references; only @sha256:<hex> is allowed"
                    .to_string(),
            ));
        }
        if before_at.is_empty() {
            return Err(RegistryError::InvalidReference(
                "OCI image reference before '@sha256:...' must not be empty".to_string(),
            ));
        }
    }

    let (name, reference) = split_oci_name_and_ref(trimmed)?;
    if name.is_empty() || name.starts_with('/') || name.ends_with('/') {
        return Err(RegistryError::InvalidReference(format!(
            "OCI image name {name:?} is invalid"
        )));
    }

    if let Some((first, rest)) = name.split_once('/') {
        if is_explicit_registry_segment(first) {
            validate_authority_token(first)?;
            validate_lowercase_repository(rest)?;
            return Ok(ParsedOciReference::Explicit {
                authority: normalize_authority(first),
                repository: rest.to_string(),
                reference,
            });
        }
    }

    validate_lowercase_repository(name)?;
    Ok(ParsedOciReference::Unqualified {
        repository: name.to_string(),
        reference,
    })
}

/// Resolve a parsed OCI reference against `default_registry` and `insecure_registries`.
pub fn resolve_oci_reference(
    parsed: &ParsedOciReference,
    default_registry: &DefaultRegistry,
    insecure_registries: &[String],
) -> RegistryResult<ResolvedOciTarget> {
    match parsed {
        ParsedOciReference::Explicit {
            authority,
            repository,
            reference,
        } => {
            let insecure_http = is_loopback_authority(authority)
                || authority_matches_entries(authority, insecure_registries);
            let scheme = if insecure_http { "http" } else { "https" };
            Ok(ResolvedOciTarget::Oci {
                origin: format!("{scheme}://{authority}"),
                authority: authority.clone(),
                repository: repository.clone(),
                reference: reference.clone(),
                insecure_http,
            })
        }
        ParsedOciReference::Unqualified {
            repository,
            reference,
        } => match default_registry {
            DefaultRegistry::Server => Ok(ResolvedOciTarget::Server {
                repository: Some(repository.clone()),
                reference: reference.clone(),
            }),
            DefaultRegistry::Oci {
                authority,
                repository_prefix,
            } => {
                let full_repo = match repository_prefix {
                    Some(prefix) => format!("{prefix}/{repository}"),
                    None => repository.clone(),
                };
                validate_lowercase_repository(&full_repo)?;
                let insecure_http = is_loopback_authority(authority)
                    || authority_matches_entries(authority, insecure_registries);
                let scheme = if insecure_http { "http" } else { "https" };
                Ok(ResolvedOciTarget::Oci {
                    origin: format!("{scheme}://{authority}"),
                    authority: authority.clone(),
                    repository: full_repo,
                    reference: reference.clone(),
                    insecure_http,
                })
            }
        },
        ParsedOciReference::DigestOnly { digest } => match default_registry {
            DefaultRegistry::Server => Ok(ResolvedOciTarget::Server {
                repository: None,
                reference: RemoteReference::Digest(digest.clone()),
            }),
            DefaultRegistry::Oci {
                authority,
                repository_prefix: Some(prefix),
            } => {
                let insecure_http = is_loopback_authority(authority)
                    || authority_matches_entries(authority, insecure_registries);
                let scheme = if insecure_http { "http" } else { "https" };
                Ok(ResolvedOciTarget::Oci {
                    origin: format!("{scheme}://{authority}"),
                    authority: authority.clone(),
                    repository: prefix.clone(),
                    reference: RemoteReference::Digest(digest.clone()),
                    insecure_http,
                })
            }
            DefaultRegistry::Oci {
                repository_prefix: None,
                ..
            } => Err(RegistryError::InvalidReference(
                "digest-only reference requires a repository path or a default_registry with a repository prefix"
                    .to_string(),
            )),
        },
    }
}

/// Docker / OCI first-segment rule: explicit registry iff segment contains `.`,
/// `:`, or equals `localhost` (case-insensitive).
pub fn is_explicit_registry_segment(segment: &str) -> bool {
    segment.contains('.') || segment.contains(':') || segment.eq_ignore_ascii_case("localhost")
}

/// Whether an authority string (`host` or `host:port`) names a loopback host.
pub fn is_loopback_authority(authority: &str) -> bool {
    let (host, _) = split_host_entry(authority);
    is_loopback_host(host)
}

/// Validate a bare `host` or `host:port` registry entry (no scheme, path, wildcard, userinfo).
pub fn validate_authority_token(authority: &str) -> RegistryResult<()> {
    let trimmed = authority.trim();
    if trimmed.is_empty()
        || trimmed.contains('/')
        || trimmed.contains("://")
        || trimmed.contains('@')
        || trimmed.contains('*')
        || trimmed.contains('?')
        || trimmed.contains('#')
        || trimmed.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(RegistryError::InvalidEndpoint(format!(
            "registry authority {authority:?} is invalid"
        )));
    }
    let (host, port) = if trimmed.starts_with('[') {
        let Some(end) = trimmed.find(']') else {
            return Err(RegistryError::InvalidEndpoint(format!(
                "IPv6 registry authority {authority:?} is missing ']'"
            )));
        };
        let host = &trimmed[..=end];
        let rest = &trimmed[end + 1..];
        let port = if rest.is_empty() {
            None
        } else if let Some(p) = rest.strip_prefix(':') {
            let parsed = p.parse::<u16>().map_err(|_| {
                RegistryError::InvalidEndpoint(format!(
                    "registry authority {authority:?} has an invalid port"
                ))
            })?;
            if parsed == 0 {
                return Err(RegistryError::InvalidEndpoint(format!(
                    "registry authority {authority:?} port must be >= 1"
                )));
            }
            Some(parsed)
        } else {
            return Err(RegistryError::InvalidEndpoint(format!(
                "registry authority {authority:?} has trailing characters after ']'"
            )));
        };
        (host, port)
    } else if let Some((h, p)) = trimmed.rsplit_once(':') {
        if h.contains(':') {
            return Err(RegistryError::InvalidEndpoint(format!(
                "bare IPv6 registry authority {authority:?} must be bracketed"
            )));
        }
        let parsed = p.parse::<u16>().map_err(|_| {
            RegistryError::InvalidEndpoint(format!(
                "registry authority {authority:?} has an invalid port"
            ))
        })?;
        if parsed == 0 {
            return Err(RegistryError::InvalidEndpoint(format!(
                "registry authority {authority:?} port must be >= 1"
            )));
        }
        (h, Some(parsed))
    } else {
        (trimmed, None)
    };
    if host.is_empty() || host == "[]" {
        return Err(RegistryError::InvalidEndpoint(format!(
            "registry authority {authority:?} must name a host"
        )));
    }
    let _ = port;
    Ok(())
}

/// Normalize an authority (`host[:port]`) to lowercase host.
pub fn normalize_authority(authority: &str) -> String {
    let trimmed = authority.trim();
    let (host, port) = split_host_entry(trimmed);
    match port {
        Some(port) => format!("{}:{port}", host.to_ascii_lowercase()),
        None => host.to_ascii_lowercase(),
    }
}

/// Whether `authority` (`host` or `host:port`) matches an explicit host allowlist entry.
pub fn authority_matches_entries(authority: &str, entries: &[String]) -> bool {
    let (host, port) = split_host_entry(authority.trim());
    entries.iter().any(|entry| {
        let entry = entry.trim();
        if entry.is_empty() {
            return false;
        }
        let (entry_host, entry_port) = split_host_entry(entry);
        host.eq_ignore_ascii_case(entry_host)
            && entry_port.is_none_or(|expected| Some(expected) == port)
    })
}

/// Check whether `authority` + `repository` matches an `allowed_registries` rule
/// (`host[:port]` or `host[:port]/prefix`).
pub fn registry_rule_matches(rule: &str, authority: &str, repository: &str) -> bool {
    let rule = rule.trim();
    if rule.is_empty() || rule.eq_ignore_ascii_case("server") {
        return false;
    }
    let (rule_auth, rule_prefix) = match rule.split_once('/') {
        Some((a, p)) => (a, Some(p)),
        None => (rule, None),
    };
    let (auth_host, auth_port) = split_host_entry(authority.trim());
    let (rule_host, rule_port) = split_host_entry(rule_auth.trim());
    let host_ok = auth_host.eq_ignore_ascii_case(rule_host);
    let port_ok = match (rule_port, auth_port) {
        (Some(rp), Some(ap)) => rp == ap,
        (Some(rp), None) => rp == 443,
        (None, _) => true,
    };
    if !(host_ok && port_ok) {
        return false;
    }
    match rule_prefix {
        None => true,
        Some(prefix) => {
            repository == prefix
                || repository
                    .strip_prefix(prefix)
                    .is_some_and(|rest| rest.starts_with('/'))
        }
    }
}

fn validate_lowercase_repository(repository: &str) -> RegistryResult<()> {
    if let Some(ch) = repository.chars().find(char::is_ascii_uppercase) {
        return Err(RegistryError::InvalidReference(format!(
            "OCI repository {repository:?} must be lowercase (found uppercase character {ch:?}); standard OCI grammar allows [a-z0-9._/-]+"
        )));
    }
    super::validate_remote_repository(repository)
}

fn split_oci_name_and_ref(value: &str) -> RegistryResult<(&str, RemoteReference)> {
    if let Some((name, digest)) = value.rsplit_once('@') {
        let reference = RemoteReference::parse(digest).map_err(RegistryError::InvalidReference)?;
        if reference.digest().is_none() {
            return Err(RegistryError::InvalidReference(
                "only sha256 digest references are supported".to_string(),
            ));
        }
        return Ok((name, reference));
    }
    let last_slash = value.rfind('/');
    match value.rfind(':') {
        Some(colon) if last_slash.is_none_or(|slash| colon > slash) => {
            let name = value.get(..colon).unwrap_or_default();
            let tag = value.get(colon + 1..).unwrap_or_default();
            let reference = RemoteReference::parse(tag).map_err(RegistryError::InvalidReference)?;
            Ok((name, reference))
        }
        _ => Err(RegistryError::InvalidReference(
            "OCI image reference must include a :tag or @sha256:<hex> digest".to_string(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIGEST: &str = "sha256:13da3bb4803fae0a9219a50945bbbc9bbdd68332e7ceb6643d8ffad60bb02cfe";

    #[test]
    fn parses_explicit_and_unqualified_references_per_docker_first_segment_rule() {
        assert_eq!(
            parse_oci_reference("ghcr.io/bestnathan/nession-toolchain:jq-1.8.1").unwrap(),
            ParsedOciReference::Explicit {
                authority: "ghcr.io".to_string(),
                repository: "bestnathan/nession-toolchain".to_string(),
                reference: RemoteReference::Tag("jq-1.8.1".to_string()),
            }
        );
        assert_eq!(
            parse_oci_reference(&format!("ghcr.io/bestnathan/nession-toolchain@{DIGEST}")).unwrap(),
            ParsedOciReference::Explicit {
                authority: "ghcr.io".to_string(),
                repository: "bestnathan/nession-toolchain".to_string(),
                reference: RemoteReference::Digest(DIGEST.to_string()),
            }
        );
        assert_eq!(
            parse_oci_reference("192.168.2.123:2233/aaa/jq:1.5.1").unwrap(),
            ParsedOciReference::Explicit {
                authority: "192.168.2.123:2233".to_string(),
                repository: "aaa/jq".to_string(),
                reference: RemoteReference::Tag("1.5.1".to_string()),
            }
        );
        let localhost_port = 5000;
        let localhost_auth = format!("localhost:{localhost_port}");
        assert_eq!(
            parse_oci_reference(&format!("{localhost_auth}/team/tool:v1")).unwrap(),
            ParsedOciReference::Explicit {
                authority: localhost_auth,
                repository: "team/tool".to_string(),
                reference: RemoteReference::Tag("v1".to_string()),
            }
        );
        assert_eq!(
            parse_oci_reference("bestnathan/nession-toolchain:jq-1.8.1").unwrap(),
            ParsedOciReference::Unqualified {
                repository: "bestnathan/nession-toolchain".to_string(),
                reference: RemoteReference::Tag("jq-1.8.1".to_string()),
            }
        );
        assert_eq!(
            parse_oci_reference("nession-toolchain:jq-1.8.1").unwrap(),
            ParsedOciReference::Unqualified {
                repository: "nession-toolchain".to_string(),
                reference: RemoteReference::Tag("jq-1.8.1".to_string()),
            }
        );
        assert_eq!(
            parse_oci_reference(DIGEST).unwrap(),
            ParsedOciReference::DigestOnly {
                digest: DIGEST.to_string(),
            }
        );
    }

    #[test]
    fn rejects_uppercase_repositories_and_scheme_or_userinfo() {
        let upper = parse_oci_reference("ghcr.io/BestNathan/nession-toolchain:jq-1.8.1")
            .expect_err("uppercase must fail");
        assert!(upper.to_string().contains("lowercase"), "{upper}");

        let upper_unqual = parse_oci_reference("BestNathan/tool:v1").expect_err("uppercase");
        assert!(upper_unqual.to_string().contains("lowercase"));

        for bad in [
            "",
            "https://ghcr.io/bestnathan/tool:v1",
            "http://192.168.2.123:2233/aaa/jq:1.5.1",
            "user:pass@ghcr.io/bestnathan/tool:v1",
            "ghcr.io/bestnathan/tool",
            "ghcr.io/bestnathan/tool@md5:abcd",
            "ghcr.io/bestnathan/tool:v1?foo=bar",
        ] {
            assert!(parse_oci_reference(bad).is_err(), "{bad:?} must fail");
        }
    }

    #[test]
    fn resolves_unqualified_and_explicit_references_with_default_and_insecure_registries() {
        let server = DefaultRegistry::parse("server").unwrap();
        assert_eq!(
            resolve_oci_reference(
                &parse_oci_reference("nession-toolchain:jq-1.8.1").unwrap(),
                &server,
                &[],
            )
            .unwrap(),
            ResolvedOciTarget::Server {
                repository: Some("nession-toolchain".to_string()),
                reference: RemoteReference::Tag("jq-1.8.1".to_string()),
            }
        );
        assert_eq!(
            resolve_oci_reference(&parse_oci_reference(DIGEST).unwrap(), &server, &[]).unwrap(),
            ResolvedOciTarget::Server {
                repository: None,
                reference: RemoteReference::Digest(DIGEST.to_string()),
            }
        );

        let ghcr_prefix = DefaultRegistry::parse("ghcr.io/bestnathan").unwrap();
        assert_eq!(
            resolve_oci_reference(
                &parse_oci_reference("nession-toolchain:jq-1.8.1").unwrap(),
                &ghcr_prefix,
                &[],
            )
            .unwrap(),
            ResolvedOciTarget::Oci {
                origin: "https://ghcr.io".to_string(),
                authority: "ghcr.io".to_string(),
                repository: "bestnathan/nession-toolchain".to_string(),
                reference: RemoteReference::Tag("jq-1.8.1".to_string()),
                insecure_http: false,
            }
        );
        assert_eq!(
            resolve_oci_reference(&parse_oci_reference(DIGEST).unwrap(), &ghcr_prefix, &[])
                .unwrap(),
            ResolvedOciTarget::Oci {
                origin: "https://ghcr.io".to_string(),
                authority: "ghcr.io".to_string(),
                repository: "bestnathan".to_string(),
                reference: RemoteReference::Digest(DIGEST.to_string()),
                insecure_http: false,
            }
        );

        let ghcr_bare = DefaultRegistry::parse("ghcr.io").unwrap();
        assert!(
            resolve_oci_reference(&parse_oci_reference(DIGEST).unwrap(), &ghcr_bare, &[]).is_err()
        );

        // Explicit LAN registry: HTTPS by default unless in insecure_registries.
        let lan_parsed = parse_oci_reference("192.168.2.123:2233/aaa/jq:1.5.1").unwrap();
        assert_eq!(
            resolve_oci_reference(&lan_parsed, &server, &[]).unwrap(),
            ResolvedOciTarget::Oci {
                origin: "https://192.168.2.123:2233".to_string(),
                authority: "192.168.2.123:2233".to_string(),
                repository: "aaa/jq".to_string(),
                reference: RemoteReference::Tag("1.5.1".to_string()),
                insecure_http: false,
            }
        );
        assert_eq!(
            resolve_oci_reference(&lan_parsed, &server, &["192.168.2.123:2233".to_string()],)
                .unwrap(),
            ResolvedOciTarget::Oci {
                origin: "http://192.168.2.123:2233".to_string(),
                authority: "192.168.2.123:2233".to_string(),
                repository: "aaa/jq".to_string(),
                reference: RemoteReference::Tag("1.5.1".to_string()),
                insecure_http: true,
            }
        );
    }

    #[test]
    fn registry_rule_matches_authority_and_optional_prefix() {
        assert!(registry_rule_matches(
            "ghcr.io",
            "ghcr.io",
            "bestnathan/nession-toolchain"
        ));
        assert!(registry_rule_matches(
            "ghcr.io/bestnathan",
            "ghcr.io",
            "bestnathan/nession-toolchain"
        ));
        assert!(!registry_rule_matches(
            "ghcr.io/bestnathan",
            "ghcr.io",
            "bestnathan-other/tool"
        ));
        assert!(registry_rule_matches(
            "192.168.2.123:2233",
            "192.168.2.123:2233",
            "aaa/jq"
        ));
        assert!(!registry_rule_matches(
            "192.168.2.123:2233",
            "192.168.2.123:2234",
            "aaa/jq"
        ));
    }
}
