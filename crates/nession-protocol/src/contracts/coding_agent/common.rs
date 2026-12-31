//! Shared identity, binding, observation, error, and safe-parameter DTOs for
//! the Unified Coding Agent Protocol (#5710).
//!
//! Ownership boundaries:
//! - Protocol Kernel owns these version-addressable wire contracts.
//! - `#5707` owns live Session -> runtime -> conversation binding/reconciliation.
//! - `#5709` owns provider history readers/projectors in `nession-coding-agent`.
//! - `#5581` owns Session lifecycle/attention events (correlated by event ID;
//!   never carries transcript text).
//!
//! Every Nession wire field is `snake_case`. Every `Option` field carries
//! `#[serde(default, skip_serializing_if = "Option::is_none")]`.

use serde::{Deserialize, Serialize};

// ── Bounds & Constants ──────────────────────────────────────────────────

pub const REQUEST_ID_MAX_CHARS: usize = 192;
pub const IDEMPOTENCY_KEY_MAX_CHARS: usize = 256;
pub const AGENT_ID_MAX_CHARS: usize = 128;
pub const SESSION_NAME_MAX_CHARS: usize = 128;
pub const SESSION_INSTANCE_ID_MAX_CHARS: usize = 128;
pub const PROVIDER_ID_MAX_CHARS: usize = 64;
pub const STORAGE_SCOPE_ID_MAX_CHARS: usize = 256;
pub const CONVERSATION_ID_MAX_CHARS: usize = 256;
pub const TEXT_PREVIEW_MAX_CHARS: usize = 1024;
pub const REASON_DETAIL_MAX_CHARS: usize = 512;
pub const MAX_PAGE_ITEMS: u32 = 200;
pub const MAX_PAGE_BYTES: u32 = 256 * 1024;
pub const MAX_SAFE_PARAMS: usize = 64;
pub const MAX_PERMISSION_CHOICES: usize = 16;
pub const MAX_SUBMIT_BLOCKS: usize = 32;
pub const MAX_BUFFERED_EVENTS: u32 = 512;

// ── Identity & Scope References ─────────────────────────────────────────

/// Session target scope, aligned with `#5707` and `#5709`.
///
/// Runtime-bound queries and all mutations require `session_instance_id` via
/// the command envelope or `CodingAgentRuntimeRef` so recreated Sessions with
/// the same name are fenced fail-closed.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodingAgentSessionRef {
    /// Owning Agent identifier from `nession_server_list_agents`.
    pub agent_id: String,
    /// Bare tmux Session name on that Agent.
    pub session: String,
    /// Optional durable tmux Session incarnation ID (`instance_id`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_instance_id: Option<String>,
}

/// Authorized provider history storage scope, independent of active runtime.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodingAgentHistoryScope {
    /// Owning Agent identifier from `nession_server_list_agents`.
    pub agent_id: String,
    /// Coding Agent provider ID from `nession_coding_agent_list_providers`.
    pub provider_id: String,
    /// Authorized opaque storage scope ID returned by list/status.
    pub storage_scope_id: String,
}

/// Durable conversation address independent of Session runtime association.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodingAgentConversationRef {
    /// Authorized provider history storage scope owning the conversation.
    pub scope: CodingAgentHistoryScope,
    /// Native provider-issued conversation identifier.
    pub provider_conversation_id: String,
}

/// Exact runtime incarnation reference fencing mutations and observations.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodingAgentRuntimeRef {
    pub session_ref: CodingAgentSessionRef,
    pub session_instance_id: String,
    pub runtime_instance_id: String,
    pub runtime_generation: u64,
    pub provider_id: String,
}

/// Whether a turn reference came directly from the provider or was derived.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnRefProvenance {
    Native,
    Derived,
}

/// Optional turn reference with explicit provenance (never fabricated).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodingAgentTurnRef {
    /// Provider-issued or derived turn identifier.
    pub turn_id: String,
    /// Whether `turn_id` came directly from the native provider or was derived.
    pub provenance: TurnRefProvenance,
}

// ── Runtime & Binding Observation ───────────────────────────────────────

/// Semantic runtime lifecycle state exposed to consumers.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeLifecycleState {
    Idle,
    Working,
    WaitingInput,
    Unknown,
    Offline,
}

/// How strongly a Session -> conversation binding is evidenced.
///
/// Only `Authoritative` and `Corroborated` may establish [`BindingState::Verified`].
/// `HeuristicUnverified` must never be promoted to verified mutation authority.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BindingConfidence {
    Authoritative,
    Corroborated,
    HeuristicUnverified,
}

impl BindingConfidence {
    #[must_use]
    pub const fn is_verified_grade(self) -> bool {
        matches!(self, Self::Authoritative | Self::Corroborated)
    }
}

/// Origin of a binding observation (`#5707`).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BindingSource {
    ManagedHandshake,
    ProviderHook,
    ProviderNativeApi,
    NativeRecordCorrelated,
    ProcessProbe,
    Unknown,
}

/// Session -> native conversation binding state.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum BindingState {
    Verified {
        conversation_ref: CodingAgentConversationRef,
        confidence: BindingConfidence,
        source: BindingSource,
    },
    Pending {
        reason: String,
    },
    Unbound {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    Stale {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        last_verified_conversation_ref: Option<CodingAgentConversationRef>,
        reason: String,
    },
    Ambiguous {
        candidate_count: u32,
        reason: String,
    },
    Unsupported {
        reason: String,
    },
}

/// Freshness of an observation snapshot independently of process state.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservationFreshness {
    Current,
    Stale,
    Offline,
    Unknown,
}

/// Control ownership mode of the observed runtime.
///
/// Manual TUI sessions are `ManualObserveOnly` unless proven same-runtime
/// native control exists; consumers must never silently fall back to PTY writes.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlMode {
    NativeManaged,
    ManualObserveOnly,
    Detached,
    Unknown,
}

/// Underlying adapter transport backing a runtime observation.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlTransport {
    NativeAcp,
    NativeAppServer,
    NativeStreamJson,
    ManagedPty,
    ObservedPty,
    ObservationOnly,
}

/// Reason a runtime is waiting for external input.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitingReason {
    Permission,
    UserInput,
    Auth,
    StartupPrompt,
    Other,
}

// ── Typed Protocol Error Model ──────────────────────────────────────────

/// Canonical error classification for unified coding-agent operations (#5710).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CodingAgentErrorCode {
    Unsupported,
    Unavailable,
    Forbidden,
    Conflict,
    StaleBinding,
    InvalidInput,
    Indeterminate,
    NotFound,
    StaleCursor,
    Expired,
}

impl CodingAgentErrorCode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unsupported => "unsupported",
            Self::Unavailable => "unavailable",
            Self::Forbidden => "forbidden",
            Self::Conflict => "conflict",
            Self::StaleBinding => "stale_binding",
            Self::InvalidInput => "invalid_input",
            Self::Indeterminate => "indeterminate",
            Self::NotFound => "not_found",
            Self::StaleCursor => "stale_cursor",
            Self::Expired => "expired",
        }
    }
}

/// Structured, credential-free refusal or execution error payload.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodingAgentError {
    /// Canonical coding-agent error classification.
    pub code: CodingAgentErrorCode,
    /// Human-readable, credential-free refusal or failure message.
    pub message: String,
    /// Whether retrying the operation may succeed once preconditions settle.
    pub retryable: bool,
    /// Caller-supplied expected revision when a revision conflict occurred.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<u64>,
    /// Observed authoritative revision when a revision conflict occurred.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual_revision: Option<u64>,
    /// Durable command receipt identifier correlated with this failure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt_id: Option<String>,
}

impl CodingAgentError {
    #[must_use]
    pub fn new(code: CodingAgentErrorCode, message: impl Into<String>, retryable: bool) -> Self {
        Self {
            code,
            message: message.into(),
            retryable,
            expected_revision: None,
            actual_revision: None,
            receipt_id: None,
        }
    }

    #[must_use]
    pub fn with_revisions(mut self, expected: u64, actual: u64) -> Self {
        self.expected_revision = Some(expected);
        self.actual_revision = Some(actual);
        self
    }

    #[must_use]
    pub fn with_receipt_id(mut self, receipt_id: impl Into<String>) -> Self {
        self.receipt_id = Some(receipt_id.into());
        self
    }
}

// ── Safe Bounded Parameters ─────────────────────────────────────────────

/// Classification of a bounded, redacted parameter preview.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SafeValueKind {
    String,
    Number,
    Boolean,
    Path,
    Command,
    List,
    ObjectSummary,
    Redacted,
}

/// Safe, bounded key/value preview used for tool-call inputs and permission
/// action parameters without exposing raw secrets or unbounded JSON blobs.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SafeParameterEntry {
    /// Parameter key name.
    pub key: String,
    /// Bounded, redacted preview of the parameter value.
    pub value_preview: String,
    /// Structural kind of the previewed value.
    pub value_kind: SafeValueKind,
    /// Whether `value_preview` was truncated to fit bounds.
    pub truncated: bool,
    /// Whether sensitive content was redacted from `value_preview`.
    pub redacted: bool,
}
