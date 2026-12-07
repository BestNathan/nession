//! Authentication, identity resolution, policy and token verification (`#5095`).
//!
//! This module is deliberately independent of `ToolRegistry`, `ClusterBackend`,
//! `NodeBackend`, and backend Server/Agent credentials. Login credentials and
//! access bearer credentials are authenticated through separate boundaries.

pub mod credential;
pub mod policy;
pub mod principal;
pub mod verifier;

pub use credential::{
    LoginCredentialResolver, LoginError, ResolvedLoginIdentity, StaticRootLoginResolver,
};
pub use policy::{authorize_mcp_access, PolicyDecision, SCOPE_MCP};
pub use principal::{
    AuthContext, AuthMethod, CredentialId, PermissionSet, PrincipalId, PrincipalKind,
    SessionBindingIdentity,
};
pub use verifier::{
    AccessAuthOutcome, AccessTokenClaims, AccessTokenSigner, AccessTokenVerifier, JwtError,
    OAuthResourceAuthorizer, RequestAuthorizer, VerifiedAccessToken, WwwAuthenticateChallenge,
};
