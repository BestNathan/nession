//! Typed identity, permission and authorization context (`#5095`).
//!
//! Raw credentials never enter [`AuthContext`] or any diagnostic/Debug output.

use std::fmt;

/// Typed principal identifier.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PrincipalId(String);

impl PrincipalId {
    /// Fixed root system principal ID for the Standalone inbound token MVP.
    pub const ROOT_SYSTEM: &'static str = "root";

    /// Construct a validated non-empty principal ID.
    pub fn new(value: impl Into<String>) -> Option<Self> {
        let value = value.into();
        if value.trim().is_empty() {
            None
        } else {
            Some(Self(value))
        }
    }

    /// The canonical root system principal.
    pub fn root_system() -> Self {
        Self(Self::ROOT_SYSTEM.to_string())
    }

    /// Borrow the string identifier.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for PrincipalId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Typed principal classification.
///
/// The MVP maps the Standalone inbound token to [`PrincipalKind::RootSystem`],
/// not a human user identity. Unknown kinds fail closed in policy evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PrincipalKind {
    /// Non-human root/system administrator credential for this Standalone host.
    RootSystem,
    /// Any unrecognized principal kind; always denied by policy.
    Unknown,
}

impl PrincipalKind {
    /// Canonical wire/claim representation.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RootSystem => "root_system",
            Self::Unknown => "unknown",
        }
    }

    /// Parse from a JWT claim string; unknown values map to [`Self::Unknown`]
    /// so policy denies them closed.
    pub fn from_claim(value: &str) -> Self {
        match value {
            "root_system" => Self::RootSystem,
            _ => Self::Unknown,
        }
    }
}

/// Typed credential identifier (never the raw secret).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CredentialId(String);

impl CredentialId {
    /// Fixed credential ID for the Standalone inbound root token.
    pub const STANDALONE_INBOUND_ROOT: &'static str = "standalone-inbound-root";

    /// Construct a validated non-empty credential ID.
    pub fn new(value: impl Into<String>) -> Option<Self> {
        let value = value.into();
        if value.trim().is_empty() {
            None
        } else {
            Some(Self(value))
        }
    }

    /// The canonical Standalone inbound root credential ID.
    pub fn standalone_inbound_root() -> Self {
        Self(Self::STANDALONE_INBOUND_ROOT.to_string())
    }

    /// Borrow the string identifier.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Typed permission ceiling / effective permission set.
///
/// Defaults to deny-all (`None`). Future personal tokens can add narrower
/// variants without changing the login or verification seams.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PermissionSet {
    /// No permissions (deny by default).
    None,
    /// Full super-administrator MCP capability set for this Standalone host.
    McpSuperAdmin,
}

impl PermissionSet {
    /// Canonical wire/claim representation.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::McpSuperAdmin => "mcp:super_admin",
        }
    }

    /// Parse from a JWT claim string; unknown values fail closed to [`Self::None`].
    pub fn from_claim(value: &str) -> Self {
        match value {
            "mcp:super_admin" => Self::McpSuperAdmin,
            _ => Self::None,
        }
    }

    /// Whether this permission set grants access to the MCP capability surface.
    pub fn allows_mcp(self) -> bool {
        matches!(self, Self::McpSuperAdmin)
    }

    /// Intersect two permission sets so derived grants never exceed their ceiling.
    pub fn intersect(self, ceiling: Self) -> Self {
        match (self, ceiling) {
            (Self::McpSuperAdmin, Self::McpSuperAdmin) => Self::McpSuperAdmin,
            _ => Self::None,
        }
    }
}

/// How the caller authenticated on this HTTP request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AuthMethod {
    /// Legacy static `Authorization: Bearer <inbound-token>`.
    StaticBearer,
    /// Legacy static `?token=<inbound-token>` (explicitly opted-in only).
    StaticQuery,
    /// Embedded OAuth signed JWT `Authorization: Bearer <jwt>`.
    OAuthJwt,
}

/// Verified caller identity attached to an authorized MCP request.
///
/// Contains NO raw credential, login token, signing key, or backend token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthContext {
    /// Verified principal identifier.
    pub principal_id: PrincipalId,
    /// Verified principal classification.
    pub principal_kind: PrincipalKind,
    /// Authentication mechanism used on this request.
    pub method: AuthMethod,
    /// Identifier of the authenticating credential (never the raw secret).
    pub credential_id: CredentialId,
    /// OAuth client identifier (`client_id`) when authenticated via OAuth.
    pub client_id: Option<String>,
    /// Stable per-authorization grant identifier when authenticated via OAuth.
    pub grant_id: Option<String>,
    /// Granted scopes.
    pub scope: Vec<String>,
    /// Effective permissions after policy evaluation.
    pub effective_permissions: PermissionSet,
}

impl AuthContext {
    /// Derive the immutable identity key used to bind legacy stateful MCP
    /// sessions (`Mcp-Session-Id`) to the authenticated caller.
    pub fn session_binding_identity(&self) -> SessionBindingIdentity {
        SessionBindingIdentity {
            principal_id: self.principal_id.clone(),
            credential_id: self.credential_id.clone(),
            client_id: self.client_id.clone(),
            grant_id: self.grant_id.clone(),
        }
    }
}

/// Immutable caller identity bound to a legacy stateful MCP session.
///
/// A different principal, credential, OAuth client, or OAuth grant cannot reuse
/// another caller's `Mcp-Session-Id`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SessionBindingIdentity {
    /// Verified principal ID.
    pub principal_id: PrincipalId,
    /// Verified credential ID.
    pub credential_id: CredentialId,
    /// OAuth client ID (if OAuth-authenticated).
    pub client_id: Option<String>,
    /// Stable per-authorization grant ID (if OAuth-authenticated).
    pub grant_id: Option<String>,
}
