//! `work` contracts / v1 — Work V1 pure-reference model and M:N Session bindings (#2541).
//!
//! Work V1 keeps external source truth out of Nession's Server database:
//! Nession owns only `native_works` and `work_session_bindings` keyed by a
//! canonical [`WorkRef`]. External GitHub Issue titles, bodies, states, labels,
//! authors, and URLs are never persisted in Server DB.
//!
//! Validation and canonicalization in this module are the single source of
//! truth shared by Server handlers, adapters, and tests.

use serde::{Deserialize, Serialize};

// ── Bounds & prefixes ───────────────────────────────────────────────────

/// Prefix for Server-minted Native Work identifiers (`work-<uuid>`).
pub const NATIVE_WORK_ID_PREFIX: &str = "work-";
/// Prefix for Server-minted Work–Session binding identifiers (`wb-<uuid>`).
pub const WORK_BINDING_ID_PREFIX: &str = "wb-";

/// Maximum Native Work title length, in Unicode scalar values.
pub const WORK_TITLE_MAX_CHARS: usize = 200;
/// Maximum Native Work description length, in Unicode scalar values.
pub const WORK_DESCRIPTION_MAX_CHARS: usize = 16000;
/// Maximum optional `project_id` length on a Native Work.
pub const WORK_PROJECT_ID_MAX_CHARS: usize = 128;
/// Maximum `agent_id` length on a binding.
pub const WORK_AGENT_ID_MAX_CHARS: usize = 128;
/// Maximum `session_id` length on a binding.
pub const WORK_SESSION_ID_MAX_CHARS: usize = 256;
/// Maximum tmux incarnation `instance_id` length on a binding.
pub const WORK_INSTANCE_ID_MAX_CHARS: usize = 128;
/// Maximum `dispatch_meta.provider_id` length.
pub const WORK_PROVIDER_ID_MAX_CHARS: usize = 128;
/// Maximum `dispatch_meta.operation_request_id` length.
pub const WORK_OPERATION_REQUEST_ID_MAX_CHARS: usize = 128;

// ── Canonical Reference & Domain Types ──────────────────────────────────

/// Discriminator for a pure-reference [`WorkRef`].
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkRefKind {
    /// Nession-owned Native Work (`work-<uuid>`).
    Native,
    /// External GitHub Issue reference (`<host>/<owner>/<repo>#<number>`).
    GithubIssue,
}

impl WorkRefKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::GithubIssue => "github_issue",
        }
    }

    pub fn parse_str(value: &str) -> Option<Self> {
        match value {
            "native" => Some(Self::Native),
            "github_issue" => Some(Self::GithubIssue),
            _ => None,
        }
    }
}

/// Canonical pure reference to a Work item in any supported source.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WorkRef {
    /// Work source kind (`native` or `github_issue`).
    pub work_ref_kind: WorkRefKind,
    /// Canonical source key (`work-<uuid>` or `<host>/<owner>/<repo>#<number>`).
    pub work_ref_key: String,
}

impl WorkRef {
    /// Canonical string representation (`<kind>:<key>`).
    pub fn canonical_string(&self) -> String {
        format!("{}:{}", self.work_ref_kind.as_str(), self.work_ref_key)
    }
}

/// Lifecycle status of a Nession-owned Native Work.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NativeWorkStatus {
    /// Work is open and not yet started.
    #[default]
    Open,
    /// Work is actively being executed.
    InProgress,
    /// Work is completed.
    Done,
    /// Work is archived.
    Archived,
}

impl NativeWorkStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::InProgress => "in_progress",
            Self::Done => "done",
            Self::Archived => "archived",
        }
    }

    pub fn parse_str(value: &str) -> Option<Self> {
        match value {
            "open" => Some(Self::Open),
            "in_progress" => Some(Self::InProgress),
            "done" => Some(Self::Done),
            "archived" => Some(Self::Archived),
            _ => None,
        }
    }
}

/// A Nession-owned Native Work persisted in `native_works`.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NativeWork {
    /// Server-minted Native Work identifier (`work-<uuid>`).
    pub work_id: String,
    /// Short human-readable title (1..=200 chars).
    pub title: String,
    /// Optional Markdown/plain description owned by Nession (<=16000 chars).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Lifecycle status (`open`, `in_progress`, `done`, or `archived`).
    pub status: NativeWorkStatus,
    /// Optional associated Project identity (`project-<uuid>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    /// Optional stable Project Location anchor (`loc-<uuid>`, #5787).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location_id: Option<String>,
    /// Optional default checkout mode for Sessions dispatched on this Work (#5787).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout_mode: Option<crate::contracts::project::v1::LocationCheckoutMode>,
    /// Creation timestamp (Unix seconds).
    pub created_at: u64,
    /// Last modification timestamp (Unix seconds).
    pub updated_at: u64,
}

/// Work–Session assignment state (orthogonal to external GitHub Issue state).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkRelationState {
    /// Work is queued for this Smart Session.
    Queued,
    /// Work is actively assigned to this Smart Session.
    #[default]
    Active,
    /// Work assignment on this Smart Session is complete.
    Done,
}

impl WorkRelationState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Active => "active",
            Self::Done => "done",
        }
    }

    pub fn parse_str(value: &str) -> Option<Self> {
        match value {
            "queued" => Some(Self::Queued),
            "active" => Some(Self::Active),
            "done" => Some(Self::Done),
            _ => None,
        }
    }
}

/// Minimal Coding Agent dispatch receipt metadata attached to a binding.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkDispatchMeta {
    /// Coding Agent provider id that accepted the dispatch (e.g. `claude-code`, `codex`, `agy`).
    pub provider_id: String,
    /// Correlation request id from the dispatch operation.
    pub operation_request_id: String,
    /// Dispatch timestamp (Unix seconds).
    pub dispatched_at: u64,
}

/// One M:N pure-reference Work ↔ Session incarnation binding.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkSessionBinding {
    /// Server-minted binding identifier (`wb-<uuid>`).
    pub binding_id: String,
    /// Work source kind (`native` or `github_issue`).
    pub work_ref_kind: WorkRefKind,
    /// Canonical Work key (`work-<uuid>` or `<host>/<owner>/<repo>#<number>`).
    pub work_ref_key: String,
    /// Owning Agent node identifier.
    pub agent_id: String,
    /// Bound Smart Session identifier (`<agent_id>:<session_name>`).
    pub session_id: String,
    /// Durable tmux Session incarnation identifier.
    pub instance_id: String,
    /// Assignment state (`queued`, `active`, or `done`).
    pub relation_state: WorkRelationState,
    /// Optional explicit display order for the binding.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sort_order: Option<i32>,
    /// Optional Coding Agent dispatch receipt metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_meta: Option<WorkDispatchMeta>,
    /// Binding creation timestamp (Unix seconds).
    pub bound_at: u64,
    /// Last binding update timestamp (Unix seconds).
    pub updated_at: u64,
}

// ── Operation Payloads (9 units) ────────────────────────────────────────

/// `server.work.list` request.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkListPayload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<NativeWorkStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
}

/// `server.work.list` reply.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkListResponsePayload {
    pub works: Vec<NativeWork>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// `server.work.get` request.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkGetPayload {
    pub work_id: String,
}

/// `server.work.get` reply.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkGetResponsePayload {
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<NativeWork>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
}

/// `server.work.create` request.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkCreatePayload {
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<NativeWorkStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout_mode: Option<crate::contracts::project::v1::LocationCheckoutMode>,
}

/// `server.work.create` reply.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkCreateResponsePayload {
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<NativeWork>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
}

/// `server.work.update` request.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkUpdatePayload {
    pub work_id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub status: NativeWorkStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout_mode: Option<crate::contracts::project::v1::LocationCheckoutMode>,
}

/// `server.work.update` reply.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkUpdateResponsePayload {
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<NativeWork>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
}

/// `server.work.delete` request.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkDeletePayload {
    pub work_id: String,
}

/// `server.work.delete` reply.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkDeleteResponsePayload {
    pub success: bool,
    pub deleted_bindings_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
}

/// `server.work.binding.list` request.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkBindingListPayload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_ref_kind: Option<WorkRefKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_ref_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relation_state: Option<WorkRelationState>,
}

/// `server.work.binding.list` reply.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkBindingListResponsePayload {
    pub bindings: Vec<WorkSessionBinding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// `server.work.binding.create` request.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkBindingCreatePayload {
    pub work_ref_kind: WorkRefKind,
    pub work_ref_key: String,
    pub agent_id: String,
    pub session_id: String,
    pub instance_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relation_state: Option<WorkRelationState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sort_order: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_meta: Option<WorkDispatchMeta>,
}

/// `server.work.binding.create` reply.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkBindingCreateResponsePayload {
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding: Option<WorkSessionBinding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
}

/// `server.work.binding.update` request.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkBindingUpdatePayload {
    pub binding_id: String,
    pub relation_state: WorkRelationState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sort_order: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_meta: Option<WorkDispatchMeta>,
}

/// `server.work.binding.update` reply.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkBindingUpdateResponsePayload {
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding: Option<WorkSessionBinding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
}

/// `server.work.binding.delete` request.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkBindingDeletePayload {
    pub binding_id: String,
}

/// `server.work.binding.delete` reply.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkBindingDeleteResponsePayload {
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
}

// ── Validation & Canonicalization ───────────────────────────────────────

/// Deterministic validation error for Work V1 contracts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkValidationError {
    InvalidWorkId,
    InvalidBindingId,
    EmptyTitle,
    TitleTooLong { max: usize },
    TitleHasControlCharacters,
    DescriptionTooLong { max: usize },
    DescriptionHasControlCharacters,
    ProjectIdTooLong { max: usize },
    ProjectIdHasInvalidCharacters,
    InvalidLocationId,
    InvalidGithubIssueKey,
    EmptyAgentId,
    AgentIdTooLong { max: usize },
    AgentIdHasControlCharacters,
    EmptySessionId,
    SessionIdTooLong { max: usize },
    SessionIdHasControlCharacters,
    EmptyInstanceId,
    InstanceIdTooLong { max: usize },
    InstanceIdHasControlCharacters,
    EmptyProviderId,
    ProviderIdTooLong { max: usize },
    ProviderIdHasControlCharacters,
    EmptyOperationRequestId,
    OperationRequestIdTooLong { max: usize },
    OperationRequestIdHasControlCharacters,
    MissingWorkRefKindForKey,
}

impl WorkValidationError {
    pub fn message(&self) -> String {
        match self {
            Self::InvalidWorkId => "work_id is not a valid Native Work identity".to_string(),
            Self::InvalidBindingId => {
                "binding_id is not a valid Work–Session binding identity".to_string()
            }
            Self::EmptyTitle => "work title must not be empty".to_string(),
            Self::TitleTooLong { max } => {
                format!("work title must be at most {max} characters")
            }
            Self::TitleHasControlCharacters => {
                "work title contains forbidden control characters".to_string()
            }
            Self::DescriptionTooLong { max } => {
                format!("work description must be at most {max} characters")
            }
            Self::DescriptionHasControlCharacters => {
                "work description contains forbidden control characters".to_string()
            }
            Self::ProjectIdTooLong { max } => {
                format!("project_id must be at most {max} characters")
            }
            Self::InvalidLocationId => {
                "location_id must be a valid loc-<uuid> identity".to_string()
            }
            Self::ProjectIdHasInvalidCharacters => {
                "project_id contains forbidden whitespace or control characters".to_string()
            }
            Self::InvalidGithubIssueKey => {
                "github_issue work_ref_key must be normalized <host>/<owner>/<repo>#<positive_number>, never a raw URL"
                    .to_string()
            }
            Self::EmptyAgentId => "agent_id must not be empty".to_string(),
            Self::AgentIdTooLong { max } => {
                format!("agent_id must be at most {max} characters")
            }
            Self::AgentIdHasControlCharacters => {
                "agent_id contains forbidden whitespace or control characters".to_string()
            }
            Self::EmptySessionId => "session_id must not be empty".to_string(),
            Self::SessionIdTooLong { max } => {
                format!("session_id must be at most {max} characters")
            }
            Self::SessionIdHasControlCharacters => {
                "session_id contains forbidden control characters".to_string()
            }
            Self::EmptyInstanceId => "instance_id must not be empty".to_string(),
            Self::InstanceIdTooLong { max } => {
                format!("instance_id must be at most {max} characters")
            }
            Self::InstanceIdHasControlCharacters => {
                "instance_id contains forbidden whitespace or control characters".to_string()
            }
            Self::EmptyProviderId => "dispatch_meta.provider_id must not be empty".to_string(),
            Self::ProviderIdTooLong { max } => {
                format!("dispatch_meta.provider_id must be at most {max} characters")
            }
            Self::ProviderIdHasControlCharacters => {
                "dispatch_meta.provider_id contains forbidden control characters".to_string()
            }
            Self::EmptyOperationRequestId => {
                "dispatch_meta.operation_request_id must not be empty".to_string()
            }
            Self::OperationRequestIdTooLong { max } => {
                format!("dispatch_meta.operation_request_id must be at most {max} characters")
            }
            Self::OperationRequestIdHasControlCharacters => {
                "dispatch_meta.operation_request_id contains forbidden whitespace or control characters"
                    .to_string()
            }
            Self::MissingWorkRefKindForKey => {
                "work_ref_kind is required when filtering by work_ref_key".to_string()
            }
        }
    }
}

impl std::fmt::Display for WorkValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for WorkValidationError {}

/// Normalized Native Work fields ready for persistence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedNativeWork {
    pub title: String,
    pub description: Option<String>,
    pub status: NativeWorkStatus,
    pub project_id: Option<String>,
    pub location_id: Option<String>,
    pub checkout_mode: Option<crate::contracts::project::v1::LocationCheckoutMode>,
}

/// Normalized binding input ready for persistence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedWorkBindingInput {
    pub work_ref: WorkRef,
    pub agent_id: String,
    pub session_id: String,
    pub instance_id: String,
    pub relation_state: WorkRelationState,
    pub sort_order: Option<i32>,
    pub dispatch_meta: Option<WorkDispatchMeta>,
}

fn is_lowercase_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    bytes.iter().enumerate().all(|(index, byte)| {
        if matches!(index, 8 | 13 | 18 | 23) {
            *byte == b'-'
        } else {
            byte.is_ascii_digit() || (b'a'..=b'f').contains(byte)
        }
    })
}

/// Whether `value` is a `work-<uuid>` identity minted by the Server.
pub fn is_valid_native_work_id(value: &str) -> bool {
    value
        .strip_prefix(NATIVE_WORK_ID_PREFIX)
        .is_some_and(is_lowercase_uuid)
}

/// Whether `value` is a `wb-<uuid>` identity minted by the Server.
pub fn is_valid_work_binding_id(value: &str) -> bool {
    value
        .strip_prefix(WORK_BINDING_ID_PREFIX)
        .is_some_and(is_lowercase_uuid)
}

fn trimmed_nonempty(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

fn has_control_characters(value: &str) -> bool {
    value.chars().any(|c| c.is_ascii_control())
}

fn has_forbidden_description_character(value: &str) -> bool {
    value
        .chars()
        .any(|c| c.is_ascii_control() && !matches!(c, '\n' | '\r' | '\t'))
}

fn is_valid_github_host(host: &str) -> bool {
    if host.is_empty()
        || host.starts_with('.')
        || host.ends_with('.')
        || host.starts_with('-')
        || host.ends_with('-')
        || host.contains("..")
    {
        return false;
    }
    if !(host == "localhost" || host.contains('.')) {
        return false;
    }
    host.bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-'))
}

fn is_valid_github_segment(segment: &str) -> bool {
    if segment.is_empty()
        || segment == "."
        || segment == ".."
        || segment.ends_with(".git")
        || segment.contains("..")
    {
        return false;
    }
    segment
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'))
}

/// Normalize and validate a `github_issue` key (`<host>/<owner>/<repo>#<number>`).
///
/// Raw URLs (`https://...`), whitespace, query/fragment suffixes, traversal
/// segments, non-positive issue numbers, leading zeros, and `.git` suffixes are
/// rejected. Host, owner, and repo are lowercased.
pub fn canonicalize_github_issue_key(raw: &str) -> Result<String, WorkValidationError> {
    if raw.chars().any(|c| c.is_ascii_control()) {
        return Err(WorkValidationError::InvalidGithubIssueKey);
    }
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains("://")
        || trimmed.contains('?')
        || trimmed.contains('&')
        || trimmed.chars().any(char::is_whitespace)
    {
        return Err(WorkValidationError::InvalidGithubIssueKey);
    }

    let Some((repo_part, number_part)) = trimmed.split_once('#') else {
        return Err(WorkValidationError::InvalidGithubIssueKey);
    };
    if number_part.contains('#')
        || number_part.is_empty()
        || number_part.starts_with('0')
        || !number_part.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(WorkValidationError::InvalidGithubIssueKey);
    }
    let issue_number: u64 = number_part
        .parse()
        .map_err(|_| WorkValidationError::InvalidGithubIssueKey)?;
    if issue_number == 0 {
        return Err(WorkValidationError::InvalidGithubIssueKey);
    }

    let segments: Vec<&str> = repo_part.split('/').collect();
    let [raw_host, raw_owner, raw_repo] = segments.as_slice() else {
        return Err(WorkValidationError::InvalidGithubIssueKey);
    };
    let host = raw_host.to_ascii_lowercase();
    let owner = raw_owner.to_ascii_lowercase();
    let repo = raw_repo.to_ascii_lowercase();

    if !is_valid_github_host(&host)
        || !is_valid_github_segment(&owner)
        || !is_valid_github_segment(&repo)
    {
        return Err(WorkValidationError::InvalidGithubIssueKey);
    }

    Ok(format!("{host}/{owner}/{repo}#{issue_number}"))
}

/// Canonicalize a `(kind, raw_key)` pair into a validated [`WorkRef`].
pub fn canonicalize_work_ref(
    kind: WorkRefKind,
    raw_key: &str,
) -> Result<WorkRef, WorkValidationError> {
    let work_ref_key = match kind {
        WorkRefKind::Native => {
            let trimmed = raw_key.trim();
            if !is_valid_native_work_id(trimmed) {
                return Err(WorkValidationError::InvalidWorkId);
            }
            trimmed.to_string()
        }
        WorkRefKind::GithubIssue => canonicalize_github_issue_key(raw_key)?,
    };
    Ok(WorkRef {
        work_ref_kind: kind,
        work_ref_key,
    })
}

/// Validate and normalize optional `location_id` for a Native Work (#5787).
pub fn normalize_work_location_id(
    location_id: Option<&str>,
) -> Result<Option<String>, WorkValidationError> {
    let location_id = trimmed_nonempty(location_id);
    if let Some(id) = &location_id {
        if !crate::contracts::project::v1::is_valid_location_id(id) {
            return Err(WorkValidationError::InvalidLocationId);
        }
    }
    Ok(location_id)
}

/// Validate and normalize Native Work fields for create/update.
pub fn validate_native_work_draft(
    title: &str,
    description: Option<&str>,
    status: NativeWorkStatus,
    project_id: Option<&str>,
) -> Result<NormalizedNativeWork, WorkValidationError> {
    validate_native_work_draft_with_location(title, description, status, project_id, None, None)
}

/// Validate and normalize Native Work fields including optional `location_id`
/// and `checkout_mode` (#5787).
pub fn validate_native_work_draft_with_location(
    title: &str,
    description: Option<&str>,
    status: NativeWorkStatus,
    project_id: Option<&str>,
    location_id: Option<&str>,
    checkout_mode: Option<crate::contracts::project::v1::LocationCheckoutMode>,
) -> Result<NormalizedNativeWork, WorkValidationError> {
    let title = title.trim();
    if title.is_empty() {
        return Err(WorkValidationError::EmptyTitle);
    }
    if has_control_characters(title) {
        return Err(WorkValidationError::TitleHasControlCharacters);
    }
    if title.chars().count() > WORK_TITLE_MAX_CHARS {
        return Err(WorkValidationError::TitleTooLong {
            max: WORK_TITLE_MAX_CHARS,
        });
    }

    let description = trimmed_nonempty(description);
    if let Some(description) = &description {
        if has_forbidden_description_character(description) {
            return Err(WorkValidationError::DescriptionHasControlCharacters);
        }
        if description.chars().count() > WORK_DESCRIPTION_MAX_CHARS {
            return Err(WorkValidationError::DescriptionTooLong {
                max: WORK_DESCRIPTION_MAX_CHARS,
            });
        }
    }

    let project_id = trimmed_nonempty(project_id);
    if let Some(project_id) = &project_id {
        if has_control_characters(project_id) || project_id.chars().any(char::is_whitespace) {
            return Err(WorkValidationError::ProjectIdHasInvalidCharacters);
        }
        if project_id.chars().count() > WORK_PROJECT_ID_MAX_CHARS {
            return Err(WorkValidationError::ProjectIdTooLong {
                max: WORK_PROJECT_ID_MAX_CHARS,
            });
        }
    }

    let location_id = normalize_work_location_id(location_id)?;

    Ok(NormalizedNativeWork {
        title: title.to_string(),
        description,
        status,
        project_id,
        location_id,
        checkout_mode,
    })
}

/// Validate and normalize optional Coding Agent dispatch metadata.
pub fn validate_dispatch_meta(
    meta: &WorkDispatchMeta,
) -> Result<WorkDispatchMeta, WorkValidationError> {
    let provider_id = meta.provider_id.trim();
    if provider_id.is_empty() {
        return Err(WorkValidationError::EmptyProviderId);
    }
    if has_control_characters(provider_id) {
        return Err(WorkValidationError::ProviderIdHasControlCharacters);
    }
    if provider_id.chars().count() > WORK_PROVIDER_ID_MAX_CHARS {
        return Err(WorkValidationError::ProviderIdTooLong {
            max: WORK_PROVIDER_ID_MAX_CHARS,
        });
    }

    let operation_request_id = meta.operation_request_id.trim();
    if operation_request_id.is_empty() {
        return Err(WorkValidationError::EmptyOperationRequestId);
    }
    if has_control_characters(operation_request_id)
        || operation_request_id.chars().any(char::is_whitespace)
    {
        return Err(WorkValidationError::OperationRequestIdHasControlCharacters);
    }
    if operation_request_id.chars().count() > WORK_OPERATION_REQUEST_ID_MAX_CHARS {
        return Err(WorkValidationError::OperationRequestIdTooLong {
            max: WORK_OPERATION_REQUEST_ID_MAX_CHARS,
        });
    }

    Ok(WorkDispatchMeta {
        provider_id: provider_id.to_string(),
        operation_request_id: operation_request_id.to_string(),
        dispatched_at: meta.dispatched_at,
    })
}

/// Validate and normalize a Work–Session binding creation request.
pub fn validate_work_binding_input(
    payload: &WorkBindingCreatePayload,
) -> Result<NormalizedWorkBindingInput, WorkValidationError> {
    let work_ref = canonicalize_work_ref(payload.work_ref_kind, &payload.work_ref_key)?;

    let agent_id = payload.agent_id.trim();
    if agent_id.is_empty() {
        return Err(WorkValidationError::EmptyAgentId);
    }
    if has_control_characters(agent_id) || agent_id.chars().any(char::is_whitespace) {
        return Err(WorkValidationError::AgentIdHasControlCharacters);
    }
    if agent_id.chars().count() > WORK_AGENT_ID_MAX_CHARS {
        return Err(WorkValidationError::AgentIdTooLong {
            max: WORK_AGENT_ID_MAX_CHARS,
        });
    }

    let session_id = payload.session_id.trim();
    if session_id.is_empty() {
        return Err(WorkValidationError::EmptySessionId);
    }
    if has_control_characters(session_id) {
        return Err(WorkValidationError::SessionIdHasControlCharacters);
    }
    if session_id.chars().count() > WORK_SESSION_ID_MAX_CHARS {
        return Err(WorkValidationError::SessionIdTooLong {
            max: WORK_SESSION_ID_MAX_CHARS,
        });
    }

    let instance_id = payload.instance_id.trim();
    if instance_id.is_empty() {
        return Err(WorkValidationError::EmptyInstanceId);
    }
    if has_control_characters(instance_id) || instance_id.chars().any(char::is_whitespace) {
        return Err(WorkValidationError::InstanceIdHasControlCharacters);
    }
    if instance_id.chars().count() > WORK_INSTANCE_ID_MAX_CHARS {
        return Err(WorkValidationError::InstanceIdTooLong {
            max: WORK_INSTANCE_ID_MAX_CHARS,
        });
    }

    let dispatch_meta = payload
        .dispatch_meta
        .as_ref()
        .map(validate_dispatch_meta)
        .transpose()?;

    Ok(NormalizedWorkBindingInput {
        work_ref,
        agent_id: agent_id.to_string(),
        session_id: session_id.to_string(),
        instance_id: instance_id.to_string(),
        relation_state: payload.relation_state.unwrap_or_default(),
        sort_order: payload.sort_order,
        dispatch_meta,
    })
}
