//! Authorization policy for MCP access (`#5095`).
//!
//! Defaults to deny for unknown principal kinds, empty permissions, or missing
//! required scopes. Permissions never exceed the source credential or grant
//! ceiling.

use super::principal::{AuthMethod, PermissionSet, PrincipalKind};

/// Canonical OAuth scope gating access to the Nession MCP surface.
pub const SCOPE_MCP: &str = "nession:mcp";

/// Outcome of policy evaluation for an authenticated caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyDecision {
    /// Access permitted with the computed effective permissions.
    Allow(PermissionSet),
    /// Caller authenticated via OAuth but lacks the required MCP scope.
    DenyInsufficientScope,
    /// Caller identity or permission ceiling is not authorized.
    DenyUnauthorized,
}

/// Evaluate whether an authenticated caller may access the MCP capability set.
pub fn authorize_mcp_access(
    principal_kind: PrincipalKind,
    permission_ceiling: PermissionSet,
    scopes: &[String],
    method: AuthMethod,
) -> PolicyDecision {
    if principal_kind != PrincipalKind::RootSystem {
        return PolicyDecision::DenyUnauthorized;
    }
    if !permission_ceiling.allows_mcp() {
        return PolicyDecision::DenyUnauthorized;
    }

    match method {
        AuthMethod::StaticBearer | AuthMethod::StaticQuery => {
            PolicyDecision::Allow(PermissionSet::McpSuperAdmin.intersect(permission_ceiling))
        }
        AuthMethod::OAuthJwt => {
            let has_mcp_scope = scopes.iter().any(|scope| scope == SCOPE_MCP);
            if !has_mcp_scope {
                return PolicyDecision::DenyInsufficientScope;
            }
            PolicyDecision::Allow(PermissionSet::McpSuperAdmin.intersect(permission_ceiling))
        }
    }
}
