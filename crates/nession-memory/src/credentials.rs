//! Abstract credential provider trait for Memory P0 (`#5860`).
//!
//! Security boundary: P0 offline/local-fixture implementation provisions ZERO
//! real GitHub App installations or PATs. Callers inject an implementation;
//! debug formatting always redacts secret fields.

use std::fmt;

use async_trait::async_trait;

use crate::error::MemoryError;

/// Git remote credential returned by a [`MemoryCredentialProvider`].
///
/// `Debug` is manually implemented to never print token bytes.
#[derive(Clone, PartialEq, Eq)]
pub struct MemoryCredential {
    pub username: String,
    secret_token: String,
}

impl MemoryCredential {
    pub fn new(username: impl Into<String>, secret_token: impl Into<String>) -> Self {
        Self {
            username: username.into(),
            secret_token: secret_token.into(),
        }
    }

    pub fn expose_token(&self) -> &str {
        &self.secret_token
    }
}

impl fmt::Debug for MemoryCredential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MemoryCredential")
            .field("username", &self.username)
            .field("secret_token", &"[REDACTED]")
            .finish()
    }
}

/// S3-compatible credential returned by a [`MemoryCredentialProvider`].
///
/// `Debug` is manually implemented to never print secret keys or session tokens.
#[derive(Clone, PartialEq, Eq)]
pub struct S3Credential {
    pub access_key_id: String,
    secret_access_key: String,
    session_token: Option<String>,
}

impl S3Credential {
    pub fn new(
        access_key_id: impl Into<String>,
        secret_access_key: impl Into<String>,
        session_token: Option<String>,
    ) -> Self {
        Self {
            access_key_id: access_key_id.into(),
            secret_access_key: secret_access_key.into(),
            session_token,
        }
    }

    pub fn expose_secret_access_key(&self) -> &str {
        &self.secret_access_key
    }

    pub fn expose_session_token(&self) -> Option<&str> {
        self.session_token.as_deref()
    }
}

impl fmt::Debug for S3Credential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("S3Credential")
            .field("access_key_id", &self.access_key_id)
            .field("secret_access_key", &"[REDACTED]")
            .field(
                "session_token",
                &self.session_token.as_ref().map(|_| "[REDACTED]"),
            )
            .finish()
    }
}

/// Abstract credential provider ready for future GitHub App minting once
/// `#5859` item #4 is explicitly authorized.
#[async_trait]
pub trait MemoryCredentialProvider: Send + Sync {
    async fn resolve_git_credential(
        &self,
        remote_url: &str,
        agent_id: &str,
    ) -> Result<Option<MemoryCredential>, MemoryError>;

    async fn resolve_s3_credential(
        &self,
        endpoint: &str,
        bucket: &str,
    ) -> Result<S3Credential, MemoryError>;
}

/// Offline credential provider for local bare Git repos and `LocalCasAdapter`.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopLocalCredentialProvider;

#[async_trait]
impl MemoryCredentialProvider for NoopLocalCredentialProvider {
    async fn resolve_git_credential(
        &self,
        remote_url: &str,
        _agent_id: &str,
    ) -> Result<Option<MemoryCredential>, MemoryError> {
        let lower = remote_url.to_ascii_lowercase();
        if lower.starts_with("http://")
            || lower.starts_with("https://")
            || lower.starts_with("ssh://")
            || lower.starts_with("git@")
        {
            return Err(MemoryError::CredentialDenied {
                reason: "remote credentials are disabled in offline local-fixture mode".into(),
            });
        }
        Ok(None)
    }

    async fn resolve_s3_credential(
        &self,
        _endpoint: &str,
        _bucket: &str,
    ) -> Result<S3Credential, MemoryError> {
        Err(MemoryError::CredentialDenied {
            reason: "S3 credentials are not configured in offline noop provider".into(),
        })
    }
}

/// Test-only synthetic credential provider for local mock HTTP/S3 endpoints.
#[derive(Debug, Clone)]
pub struct StaticMockCredentialProvider {
    git_credential: Option<MemoryCredential>,
    s3_credential: Option<S3Credential>,
}

impl StaticMockCredentialProvider {
    pub fn new(
        git_credential: Option<MemoryCredential>,
        s3_credential: Option<S3Credential>,
    ) -> Self {
        Self {
            git_credential,
            s3_credential,
        }
    }

    pub fn for_mock_s3(
        access_key_id: impl Into<String>,
        secret_access_key: impl Into<String>,
    ) -> Self {
        Self {
            git_credential: None,
            s3_credential: Some(S3Credential::new(access_key_id, secret_access_key, None)),
        }
    }
}

#[async_trait]
impl MemoryCredentialProvider for StaticMockCredentialProvider {
    async fn resolve_git_credential(
        &self,
        _remote_url: &str,
        _agent_id: &str,
    ) -> Result<Option<MemoryCredential>, MemoryError> {
        Ok(self.git_credential.clone())
    }

    async fn resolve_s3_credential(
        &self,
        _endpoint: &str,
        _bucket: &str,
    ) -> Result<S3Credential, MemoryError> {
        self.s3_credential
            .clone()
            .ok_or_else(|| MemoryError::CredentialDenied {
                reason: "mock S3 credential not provided".into(),
            })
    }
}
