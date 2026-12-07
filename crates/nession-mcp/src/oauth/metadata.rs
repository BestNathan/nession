//! RFC 9728 Protected Resource Metadata and RFC 8414 Authorization Server Metadata (`#5095`).
//!
//! Advertises only implemented capabilities.

use serde::{Deserialize, Serialize};

use crate::auth::SCOPE_MCP;

use super::types::{IssuerUri, ResourceUri};

/// RFC 9728 Protected Resource Metadata document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtectedResourceMetadata {
    /// Exact canonical MCP resource identifier.
    pub resource: String,
    /// Authoritative Authorization Server issuer(s).
    pub authorization_servers: Vec<String>,
    /// Supported OAuth scopes.
    pub scopes_supported: Vec<String>,
    /// Supported bearer presentation methods (header only; never query).
    pub bearer_methods_supported: Vec<String>,
}

impl ProtectedResourceMetadata {
    /// Build the metadata document for this resource and issuer.
    pub fn new(resource: &ResourceUri, issuer: &IssuerUri) -> Self {
        Self {
            resource: resource.as_str().to_string(),
            authorization_servers: vec![issuer.as_str().to_string()],
            scopes_supported: vec![SCOPE_MCP.to_string()],
            bearer_methods_supported: vec!["header".to_string()],
        }
    }
}

/// RFC 8414 Authorization Server Metadata document (with CIMD & RFC 9207).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthorizationServerMetadata {
    /// Exact canonical issuer URI.
    pub issuer: String,
    /// Authorization endpoint URL.
    pub authorization_endpoint: String,
    /// Token endpoint URL.
    pub token_endpoint: String,
    /// Supported OAuth response types (`["code"]`).
    pub response_types_supported: Vec<String>,
    /// Supported OAuth grant types (`["authorization_code", "refresh_token"]`).
    pub grant_types_supported: Vec<String>,
    /// Supported token endpoint auth methods (`["none"]` for public CIMD clients).
    pub token_endpoint_auth_methods_supported: Vec<String>,
    /// Supported PKCE methods (`["S256"]` only).
    pub code_challenge_methods_supported: Vec<String>,
    /// Supported scopes (`["nession:mcp"]`).
    pub scopes_supported: Vec<String>,
    /// Advertises Client ID Metadata Document (CIMD) support.
    pub client_id_metadata_document_supported: bool,
    /// Advertises RFC 9207 `iss` parameter on authorization responses.
    pub authorization_response_iss_parameter_supported: bool,
}

impl AuthorizationServerMetadata {
    /// Build the metadata document for this Authorization Server issuer.
    pub fn new(issuer: &IssuerUri) -> Self {
        Self {
            issuer: issuer.as_str().to_string(),
            authorization_endpoint: issuer.authorization_endpoint(),
            token_endpoint: issuer.token_endpoint(),
            response_types_supported: vec!["code".to_string()],
            grant_types_supported: vec![
                "authorization_code".to_string(),
                "refresh_token".to_string(),
            ],
            token_endpoint_auth_methods_supported: vec!["none".to_string()],
            code_challenge_methods_supported: vec!["S256".to_string()],
            scopes_supported: vec![SCOPE_MCP.to_string()],
            client_id_metadata_document_supported: true,
            authorization_response_iss_parameter_supported: true,
        }
    }
}
