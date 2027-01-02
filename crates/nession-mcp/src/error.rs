//! The one error shape a tool backend can produce.
//!
//! A backend failure is a *tool execution* failure: MCP carries it in a
//! `tools/call` result with `isError: true`, not as a JSON-RPC transport error.
//! The kinds exist so the text a model reads is stable across the three
//! hosting modes instead of three hosts inventing three sentences.

use nession_protocol::ProtocolHint;

/// What kind of failure a tool call hit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolErrorKind {
    /// The caller's arguments are missing or malformed.
    InvalidArgument,
    /// A named resource does not exist.
    NotFound,
    /// The backend cannot be reached right now.
    Unavailable,
    /// The backend accepted the call but did not answer in time.
    Timeout,
    /// A precondition the caller supplied no longer matches the owner's
    /// current state (a stale revision or a replaced Session incarnation).
    Conflict,
    /// The target is confirmed unable to serve the requested contract
    /// (`#4825`): the Tool is not advertised, its contract changed, or its
    /// manifest was not validated. This is not an argument error and not an
    /// absence of the resource.
    Unsupported,
    /// The backend answered with a refusal.
    Backend,
}

impl ToolErrorKind {
    /// The stable machine-readable spelling carried in the tool result.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InvalidArgument => "invalid_argument",
            Self::NotFound => "not_found",
            Self::Unavailable => "unavailable",
            Self::Timeout => "timeout",
            Self::Conflict => "conflict",
            Self::Unsupported => "unsupported",
            Self::Backend => "backend",
        }
    }

    /// Read a wire kind from a routed owner's reply.
    ///
    /// An unknown spelling is a refusal (`backend`), never a success and never
    /// a silently dropped classification.
    pub fn from_wire(kind: &str) -> Self {
        match kind {
            "invalid_argument" | "invalid" => Self::InvalidArgument,
            "not_found" => Self::NotFound,
            "unavailable" => Self::Unavailable,
            "timeout" => Self::Timeout,
            "conflict" => Self::Conflict,
            "unsupported" => Self::Unsupported,
            _ => Self::Backend,
        }
    }
}

/// A tool call failure with a caller-facing sentence.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub struct ToolError {
    /// The stable classification.
    pub kind: ToolErrorKind,
    /// A stable bounded machine-readable reason for `unsupported` and
    /// generation-refusal outcomes (`#4825`), e.g.
    /// `tool_contract_incompatible`.
    pub reason: Option<String>,
    /// Authorized Project IDs offered by the Server to correct a create request.
    pub candidate_project_ids: Vec<String>,
    /// Current authoritative revision reported on an optimistic-concurrency
    /// conflict (`#5820`).
    pub current_revision: Option<u64>,
    /// Failing argument field name when refusal maps to a specific input (`#5898`).
    pub field: Option<String>,
    /// Stable bounded refusal condition code (`#5898`).
    pub condition: Option<String>,
    /// Whether retrying after reconciliation may succeed (`#5898`).
    pub retryable: Option<bool>,
    /// Actionable, secret-free remediation guidance (`#5898`).
    pub remediation: Option<String>,
    /// Non-business protocol envelope hints carried outside business `data`
    /// (`#5677`).
    pub hints: Vec<ProtocolHint>,
    /// The sentence a model or operator reads. Never contains a credential.
    pub message: String,
}

impl ToolError {
    /// Build one.
    pub fn new(kind: ToolErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            reason: None,
            candidate_project_ids: Vec::new(),
            current_revision: None,
            field: None,
            condition: None,
            retryable: None,
            remediation: None,
            hints: Vec::new(),
            message: message.into(),
        }
    }

    /// Build one with a stable reason.
    pub fn with_reason(
        kind: ToolErrorKind,
        reason: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            kind,
            reason: Some(reason.into()),
            candidate_project_ids: Vec::new(),
            current_revision: None,
            field: None,
            condition: None,
            retryable: None,
            remediation: None,
            hints: Vec::new(),
            message: message.into(),
        }
    }

    /// Attach the failing argument field name.
    pub fn with_field(mut self, field: impl Into<String>) -> Self {
        self.field = Some(field.into());
        self
    }

    /// Attach the bounded refusal condition code.
    pub fn with_condition(mut self, condition: impl Into<String>) -> Self {
        self.condition = Some(condition.into());
        self
    }

    /// Attach whether retrying after reconciliation may succeed.
    pub fn with_retryable(mut self, retryable: bool) -> Self {
        self.retryable = Some(retryable);
        self
    }

    /// Attach actionable, sanitized remediation text.
    pub fn with_remediation(mut self, remediation: impl Into<String>) -> Self {
        self.remediation = Some(remediation.into());
        self
    }

    /// Attach structured field-level refusal diagnostics (`#5898`).
    pub fn with_diagnostic(
        mut self,
        field: Option<String>,
        condition: Option<String>,
        retryable: Option<bool>,
        remediation: Option<String>,
    ) -> Self {
        self.field = field;
        self.condition = condition;
        self.retryable = retryable;
        self.remediation = remediation;
        self
    }

    /// Attach the authoritative `current_revision` observed during a CAS conflict.
    pub fn with_current_revision(mut self, revision: u64) -> Self {
        self.current_revision = Some(revision);
        self
    }

    /// Attach a single non-business protocol envelope hint.
    pub fn with_hint(mut self, hint: ProtocolHint) -> Self {
        self.hints.push(hint);
        self
    }

    /// Attach multiple non-business protocol envelope hints.
    pub fn with_hints(mut self, hints: Vec<ProtocolHint>) -> Self {
        self.hints.extend(hints);
        self
    }

    /// The requested argument is missing or malformed.
    pub fn invalid_argument(message: impl Into<String>) -> Self {
        Self::new(ToolErrorKind::InvalidArgument, message)
    }

    /// A named resource does not exist.
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(ToolErrorKind::NotFound, message)
    }

    /// The backend cannot be reached right now.
    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::new(ToolErrorKind::Unavailable, message)
    }

    /// The backend did not answer in time.
    pub fn timeout(message: impl Into<String>) -> Self {
        Self::new(ToolErrorKind::Timeout, message)
    }

    /// A caller-supplied precondition is stale.
    pub fn conflict(message: impl Into<String>) -> Self {
        Self::new(ToolErrorKind::Conflict, message)
    }

    /// The target cannot serve the requested contract.
    ///
    /// `reason` is one of the stable capability reasons (`tool_not_advertised`,
    /// `tool_contract_incompatible`, `manifest_unvalidated`, ...).
    pub fn unsupported(reason: impl Into<String>, message: impl Into<String>) -> Self {
        Self::with_reason(ToolErrorKind::Unsupported, reason, message)
    }

    /// The backend answered with a refusal.
    pub fn backend(message: impl Into<String>) -> Self {
        Self::new(ToolErrorKind::Backend, message)
    }

    /// Bounded machine-readable reason code carried in every MCP error envelope (`#5819`).
    ///
    /// Falls back to [`ToolErrorKind::as_str`] when no narrower reason was set so
    /// every error payload always carries `{ "error": { "kind", "reason", "message" } }`.
    pub fn effective_reason(&self) -> &str {
        self.reason
            .as_deref()
            .filter(|reason| !reason.trim().is_empty())
            .unwrap_or_else(|| self.kind.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_round_trip_through_their_stable_spellings() {
        for kind in [
            ToolErrorKind::InvalidArgument,
            ToolErrorKind::NotFound,
            ToolErrorKind::Unavailable,
            ToolErrorKind::Timeout,
            ToolErrorKind::Conflict,
            ToolErrorKind::Unsupported,
            ToolErrorKind::Backend,
        ] {
            assert_eq!(ToolErrorKind::from_wire(kind.as_str()), kind);
        }
        // The metadata owner's `invalid` spelling maps to an argument error;
        // an unknown spelling never becomes a success.
        assert_eq!(
            ToolErrorKind::from_wire("invalid"),
            ToolErrorKind::InvalidArgument
        );
        assert_eq!(ToolErrorKind::from_wire("unknown"), ToolErrorKind::Backend);
        assert_eq!(ToolErrorKind::Conflict.as_str(), "conflict");
        assert_eq!(
            ToolError::conflict("stale precondition").kind,
            ToolErrorKind::Conflict
        );
    }
}
