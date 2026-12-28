//! Typed error vocabulary for the Skills Management domain (`#3251`).

use nession_protocol::contracts::skills::v1::{SkillAdapterId, SkillError, SkillErrorKind};

use crate::ai_context::context::ContextError;
use crate::ai_context::fs_util::PreviewTokenError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillDomainError {
    pub kind: SkillErrorKind,
    pub message: String,
    pub adapter: Option<SkillAdapterId>,
}

impl SkillDomainError {
    pub fn new(kind: SkillErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            adapter: None,
        }
    }

    pub fn for_adapter(
        kind: SkillErrorKind,
        adapter: SkillAdapterId,
        message: impl Into<String>,
    ) -> Self {
        Self {
            kind,
            message: message.into(),
            adapter: Some(adapter),
        }
    }

    pub fn into_proto(self) -> SkillError {
        SkillError {
            kind: self.kind,
            message: self.message,
            adapter: self.adapter,
        }
    }
}

impl std::fmt::Display for SkillDomainError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for SkillDomainError {}

impl From<ContextError> for SkillDomainError {
    fn from(value: ContextError) -> Self {
        match value {
            ContextError::SessionNotFound(msg) => Self::new(SkillErrorKind::SessionNotFound, msg),
            ContextError::IncarnationMismatch(msg) => {
                Self::new(SkillErrorKind::IncarnationMismatch, msg)
            }
            ContextError::SandboxUnsupported(msg) => {
                Self::new(SkillErrorKind::SandboxUnsupported, msg)
            }
            ContextError::ContextUnavailable(msg) => {
                Self::new(SkillErrorKind::ContextUnavailable, msg)
            }
        }
    }
}

impl From<PreviewTokenError> for SkillDomainError {
    fn from(value: PreviewTokenError) -> Self {
        match value {
            PreviewTokenError::Invalid => {
                Self::new(SkillErrorKind::PreviewTokenInvalid, "Invalid preview token")
            }
            PreviewTokenError::Expired => {
                Self::new(SkillErrorKind::PreviewTokenExpired, "Preview token expired")
            }
            PreviewTokenError::ContextMismatch => Self::new(
                SkillErrorKind::PreviewTokenExpired,
                "Preview token was issued for a different Session or authorized HOME context",
            ),
        }
    }
}
