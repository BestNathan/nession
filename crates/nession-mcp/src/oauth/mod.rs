//! Embedded OAuth 2.1 Authorization Server for Standalone MCP (`#5095`).
//!
//! Deliberately isolated from `ToolRegistry`, `ClusterBackend`, `NodeBackend`,
//! and backend Server/Agent credentials so the Authorization Server role can
//! be extracted into an independent host in a future release without rewriting
//! protocol or UI.

pub mod authorize;
pub mod client;
pub mod metadata;
pub mod server;
pub mod state;
pub mod token;
pub mod types;

pub use client::{
    is_public_ip, parse_cimd_blocked_cidrs, validate_cimd_proxy_url, ClientMetadata,
    ClientMetadataError, ClientMetadataFetcher, IpCidr, SsrfSafeCimdFetcher, ValidatedClient,
};
pub use metadata::{AuthorizationServerMetadata, ProtectedResourceMetadata};
pub use server::OAuthServer;
pub use state::{OAuthState, OAuthStateConfig};
pub use types::{IssuerUri, OAuthConfigError, OAuthPaths, OAuthServerConfig, ResourceUri};
