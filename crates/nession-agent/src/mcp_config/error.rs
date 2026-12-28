//! Typed error vocabulary for MCP Configuration Management (`#3251`).

use nession_protocol::contracts::mcp_config::v1::{
    McpAdapterId, McpConfigError, McpConfigErrorKind,
};

use crate::ai_context::context::ContextError;
use crate::ai_context::fs_util::PreviewTokenError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpConfigDomainError {
    pub kind: McpConfigErrorKind,
    pub message: String,
    pub adapter: Option<McpAdapterId>,
}

impl McpConfigDomainError {
    pub fn new(kind: McpConfigErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            adapter: None,
        }
    }

    pub fn for_adapter(
        kind: McpConfigErrorKind,
        adapter: McpAdapterId,
        message: impl Into<String>,
    ) -> Self {
        Self {
            kind,
            message: message.into(),
            adapter: Some(adapter),
        }
    }

    pub fn into_proto(self) -> McpConfigError {
        McpConfigError {
            kind: self.kind,
            message: self.message,
            adapter: self.adapter,
        }
    }
}

impl std::fmt::Display for McpConfigDomainError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for McpConfigDomainError {}

impl From<ContextError> for McpConfigDomainError {
    fn from(value: ContextError) -> Self {
        match value {
            ContextError::SessionNotFound(msg) => {
                Self::new(McpConfigErrorKind::SessionNotFound, msg)
            }
            ContextError::IncarnationMismatch(msg) => {
                Self::new(McpConfigErrorKind::IncarnationMismatch, msg)
            }
            ContextError::SandboxUnsupported(msg) => {
                Self::new(McpConfigErrorKind::SandboxUnsupported, msg)
            }
            ContextError::ContextUnavailable(msg) => {
                Self::new(McpConfigErrorKind::ContextUnavailable, msg)
            }
        }
    }
}

impl From<PreviewTokenError> for McpConfigDomainError {
    fn from(value: PreviewTokenError) -> Self {
        match value {
            PreviewTokenError::Invalid => Self::new(
                McpConfigErrorKind::PreviewTokenInvalid,
                "Invalid MCP share preview token",
            ),
            PreviewTokenError::Expired => Self::new(
                McpConfigErrorKind::PreviewTokenExpired,
                "MCP share preview token expired",
            ),
            PreviewTokenError::ContextMismatch => Self::new(
                McpConfigErrorKind::PreviewTokenExpired,
                "MCP share preview token was issued for a different Session or authorized HOME context",
            ),
        }
    }
}
