//! Typed OAuth issuer, protected resource URI and configuration (`#5095`).
//!
//! Issuer and Resource are modeled as distinct validated types so future
//! split-host deployment can configure them independently.

use std::fmt;
use std::time::Duration;

use url::Url;

/// Why OAuth configuration failed validation (fail-closed).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OAuthConfigError {
    /// `[mcp.oauth].endpoint` is required when `[mcp.oauth].enabled = true`.
    #[error("[mcp.oauth].endpoint is required when OAuth is enabled")]
    MissingEndpoint,
    /// Endpoint is not a valid canonical HTTPS origin-only URL.
    #[error("[mcp.oauth].endpoint must be a canonical HTTPS origin-only URL (e.g. https://mcp.example.com): {0}")]
    InvalidEndpoint(String),
    /// Protected resource URI is invalid.
    #[error("invalid MCP protected resource URI: {0}")]
    InvalidResource(String),
}

/// Validated canonical HTTPS origin-only Authorization Server issuer URI
/// (e.g. `https://mcp-nession.bestnathan.top`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct IssuerUri(String);

impl IssuerUri {
    /// Parse and validate a canonical HTTPS origin-only issuer URI.
    ///
    /// Rejects non-HTTPS schemes, userinfo, query, fragment, non-empty paths
    /// (including trailing `/`), default `:443`, and non-canonical casing.
    pub fn parse(raw: &str) -> Result<Self, OAuthConfigError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed != raw {
            return Err(OAuthConfigError::InvalidEndpoint(
                "must not be empty or have surrounding whitespace".to_string(),
            ));
        }
        let parsed = Url::parse(raw)
            .map_err(|error| OAuthConfigError::InvalidEndpoint(error.to_string()))?;
        if parsed.scheme() != "https" {
            return Err(OAuthConfigError::InvalidEndpoint(
                "scheme must be https".to_string(),
            ));
        }
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return Err(OAuthConfigError::InvalidEndpoint(
                "userinfo is not permitted".to_string(),
            ));
        }
        if parsed.query().is_some() || parsed.fragment().is_some() {
            return Err(OAuthConfigError::InvalidEndpoint(
                "query and fragment are not permitted".to_string(),
            ));
        }
        let Some(host) = parsed.host_str() else {
            return Err(OAuthConfigError::InvalidEndpoint(
                "host is required".to_string(),
            ));
        };
        if parsed.path() != "/" {
            return Err(OAuthConfigError::InvalidEndpoint(
                "endpoint must be origin-only without a path".to_string(),
            ));
        }
        // Reject trailing slash or non-canonical formatting (uppercase host/scheme, explicit :443).
        let canonical = match parsed.port() {
            Some(port) => format!("https://{host}:{port}"),
            None => format!("https://{host}"),
        };
        if raw != canonical {
            return Err(OAuthConfigError::InvalidEndpoint(format!(
                "endpoint must be in exact canonical origin form `{canonical}`"
            )));
        }
        Ok(Self(canonical))
    }

    /// Borrow the canonical issuer string.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Derive the canonical protected resource URI for an embedded MCP path
    /// (e.g. `https://mcp-nession.bestnathan.top/mcp`).
    pub fn derive_embedded_resource(
        &self,
        mcp_path: &str,
    ) -> Result<ResourceUri, OAuthConfigError> {
        ResourceUri::from_origin_and_path(&self.0, mcp_path)
    }

    /// Derive the canonical RFC 9728 protected resource metadata URL for `mcp_path`.
    pub fn protected_resource_metadata_url(&self, mcp_path: &str) -> String {
        format!("{}/.well-known/oauth-protected-resource{mcp_path}", self.0)
    }

    /// Derive the authorization endpoint URL.
    pub fn authorization_endpoint(&self) -> String {
        format!("{}/oauth/authorize", self.0)
    }

    /// Derive the token endpoint URL.
    pub fn token_endpoint(&self) -> String {
        format!("{}/oauth/token", self.0)
    }
}

impl fmt::Display for IssuerUri {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Validated canonical HTTPS Protected Resource URI (RFC 8707 / RFC 9728),
/// modeled separately from [`IssuerUri`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ResourceUri(String);

impl ResourceUri {
    /// Construct a validated resource URI from a canonical origin and MCP path.
    pub fn from_origin_and_path(origin: &str, mcp_path: &str) -> Result<Self, OAuthConfigError> {
        if !mcp_path.starts_with('/')
            || mcp_path.len() < 2
            || mcp_path.contains('?')
            || mcp_path.contains('#')
        {
            return Err(OAuthConfigError::InvalidResource(format!(
                "invalid MCP path {mcp_path:?}"
            )));
        }
        let candidate = format!("{origin}{mcp_path}");
        Self::parse(&candidate)
    }

    /// Parse and validate a canonical HTTPS resource URI (no userinfo/query/fragment).
    pub fn parse(raw: &str) -> Result<Self, OAuthConfigError> {
        let parsed = Url::parse(raw)
            .map_err(|error| OAuthConfigError::InvalidResource(error.to_string()))?;
        if parsed.scheme() != "https" {
            return Err(OAuthConfigError::InvalidResource(
                "scheme must be https".to_string(),
            ));
        }
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return Err(OAuthConfigError::InvalidResource(
                "userinfo is not permitted".to_string(),
            ));
        }
        if parsed.query().is_some() || parsed.fragment().is_some() {
            return Err(OAuthConfigError::InvalidResource(
                "query and fragment are not permitted".to_string(),
            ));
        }
        if parsed.host_str().is_none() {
            return Err(OAuthConfigError::InvalidResource(
                "host is required".to_string(),
            ));
        }
        if raw != parsed.as_str().trim_end_matches('/') && parsed.path() == "/" {
            return Err(OAuthConfigError::InvalidResource(
                "resource URI must be canonical".to_string(),
            ));
        }
        Ok(Self(raw.to_string()))
    }

    /// Borrow the canonical resource URI string.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ResourceUri {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Exact HTTP paths owned by the embedded OAuth Authorization Server and
/// Protected Resource Metadata surface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuthPaths {
    /// Path-scoped RFC 9728 metadata (e.g. `/.well-known/oauth-protected-resource/mcp`).
    pub protected_resource_metadata: String,
    /// Root RFC 9728 metadata fallback (`/.well-known/oauth-protected-resource`).
    pub protected_resource_metadata_root: &'static str,
    /// RFC 8414 Authorization Server metadata (`/.well-known/oauth-authorization-server`).
    pub authorization_server_metadata: &'static str,
    /// Authorization endpoint (`/oauth/authorize`).
    pub authorize: &'static str,
    /// Token endpoint (`/oauth/token`).
    pub token: &'static str,
}

impl OAuthPaths {
    /// Derive the exact allowlisted OAuth/metadata paths for `mcp_path`.
    pub fn for_mcp_path(mcp_path: &str) -> Self {
        Self {
            protected_resource_metadata: format!("/.well-known/oauth-protected-resource{mcp_path}"),
            protected_resource_metadata_root: "/.well-known/oauth-protected-resource",
            authorization_server_metadata: "/.well-known/oauth-authorization-server",
            authorize: "/oauth/authorize",
            token: "/oauth/token",
        }
    }

    /// Whether `path` is one of the exact allowlisted OAuth or metadata paths.
    pub fn matches(&self, path: &str) -> bool {
        path == self.protected_resource_metadata
            || path == self.protected_resource_metadata_root
            || path == self.authorization_server_metadata
            || path == self.authorize
            || path == self.token
    }
}

/// Runtime configuration for the embedded OAuth server.
#[derive(Debug, Clone)]
pub struct OAuthServerConfig {
    /// Canonical Authorization Server issuer URI.
    pub issuer: IssuerUri,
    /// Canonical MCP Protected Resource URI (kept separate from `issuer`).
    pub resource: ResourceUri,
    /// Exact allowlisted HTTP paths.
    pub paths: OAuthPaths,
    /// Host header allowlist shared with the MCP listener.
    pub allowed_hosts: Vec<String>,
    /// Browser Origin allowlist for non-form metadata/token endpoints.
    pub allowed_origins: Vec<String>,
    /// Access token TTL (default 3600s).
    pub access_token_ttl: Duration,
}

impl OAuthServerConfig {
    /// Build configuration for the embedded Standalone MCP deployment.
    pub fn new(
        issuer: IssuerUri,
        resource: ResourceUri,
        mcp_path: &str,
        allowed_hosts: Vec<String>,
        allowed_origins: Vec<String>,
    ) -> Self {
        Self {
            issuer,
            resource,
            paths: OAuthPaths::for_mcp_path(mcp_path),
            allowed_hosts,
            allowed_origins,
            access_token_ttl: Duration::from_secs(3600),
        }
    }
}
