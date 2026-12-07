//! Login credential resolution (`#5095`).
//!
//! Authenticates login credentials presented on the authorization page
//! separately from access bearer tokens. Never returns the raw credential.

use nession_protocol::TokenVerifier;

use super::principal::{CredentialId, PermissionSet, PrincipalId, PrincipalKind};

/// Typed identity resolved from a valid login credential.
///
/// Contains NO raw credential.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedLoginIdentity {
    /// Principal identifier.
    pub principal_id: PrincipalId,
    /// Principal classification.
    pub principal_kind: PrincipalKind,
    /// Credential identifier.
    pub credential_id: CredentialId,
    /// Maximum permission ceiling this credential may grant.
    pub permission_ceiling: PermissionSet,
}

/// Why login credential resolution failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LoginError {
    /// The presented credential is empty or does not match a valid login secret.
    #[error("invalid login credential")]
    InvalidCredential,
}

/// Boundary for resolving an interactive login credential into a typed identity.
///
/// Future personal or distributed tokens implement this same trait without
/// introducing a second login flow or UI.
pub trait LoginCredentialResolver: Send + Sync {
    /// Validate a login credential and return its typed identity and ceiling.
    fn resolve_login(&self, presented_secret: &str) -> Result<ResolvedLoginIdentity, LoginError>;
}

/// MVP resolver mapping the Standalone inbound MCP token to the fixed
/// `root` / `RootSystem` / `McpSuperAdmin` identity.
#[derive(Clone)]
pub struct StaticRootLoginResolver {
    verifier: TokenVerifier,
}

impl StaticRootLoginResolver {
    /// Wrap the Standalone inbound MCP token verifier.
    pub fn new(verifier: TokenVerifier) -> Self {
        Self { verifier }
    }
}

impl std::fmt::Debug for StaticRootLoginResolver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StaticRootLoginResolver")
            .field("enabled", &self.verifier.is_enabled())
            .finish()
    }
}

impl LoginCredentialResolver for StaticRootLoginResolver {
    fn resolve_login(&self, presented_secret: &str) -> Result<ResolvedLoginIdentity, LoginError> {
        if presented_secret.is_empty() || !self.verifier.verify(presented_secret) {
            return Err(LoginError::InvalidCredential);
        }
        Ok(ResolvedLoginIdentity {
            principal_id: PrincipalId::root_system(),
            principal_kind: PrincipalKind::RootSystem,
            credential_id: CredentialId::standalone_inbound_root(),
            permission_ceiling: PermissionSet::McpSuperAdmin,
        })
    }
}
