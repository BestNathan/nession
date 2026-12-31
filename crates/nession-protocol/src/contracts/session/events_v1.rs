//! Canonical Session Event System and Attention Projection contracts (#5581, #5658).
//!
//! One Protocol, Multiple Transports:
//! - Agent -> Server ingestion travels over the authenticated Agent WebSocket
//!   (`server.session.event.publish`).
//! - Consumer snapshot + bounded query travels over WebSocket
//!   (`server.session.event.list`) and HTTP (`GET /api/v1/events`).
//! - Real-time consumer delivery travels over dedicated HTTP/SSE
//!   (`GET /api/v1/events/stream`) carrying [`SessionEventStreamFrame`] JSON
//!   frames generated from this same Rust contract.
//! - Attention lifecycle validation travels over `server.session.attention.act`.

use serde::{Deserialize, Serialize};

/// Maximum characters retained in an attention request title.
pub const ATTENTION_TITLE_MAX_CHARS: usize = 160;
/// Maximum characters retained in an attention request redacted summary.
pub const ATTENTION_SUMMARY_MAX_CHARS: usize = 280;
/// Maximum characters retained in an external/context reference handle.
pub const ATTENTION_REFERENCE_MAX_CHARS: usize = 256;
/// Maximum characters retained in a durable subscription name.
pub const SUBSCRIPTION_NAME_MAX_CHARS: usize = 128;

/// Canonical SSE `msg_type` for initial snapshot frames (`#5581`, `#5658`).
pub const SESSION_EVENT_SSE_SNAPSHOT_TYPE: &str = "session.event.snapshot";
/// Canonical SSE `msg_type` for watermark checkpoint frames (`#5581`).
pub const SESSION_EVENT_SSE_CHECKPOINT_TYPE: &str = "session.event.checkpoint";
/// Canonical SSE `msg_type` for reset-required frames (`#5581`).
pub const SESSION_EVENT_SSE_RESET_REQUIRED_TYPE: &str = "session.event.reset_required";

/// Canonical Session Event discriminator (#5581).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum SessionEventType {
    #[serde(rename = "session.created")]
    SessionCreated,
    #[serde(rename = "session.started")]
    SessionStarted,
    #[serde(rename = "session.terminating")]
    SessionTerminating,
    #[serde(rename = "session.terminated")]
    SessionTerminated,
    #[serde(rename = "session.creation_failed")]
    SessionCreationFailed,
    #[serde(rename = "connectivity.disconnected")]
    ConnectivityDisconnected,
    #[serde(rename = "connectivity.reconnected")]
    ConnectivityReconnected,
    #[serde(rename = "connectivity.unreachable")]
    ConnectivityUnreachable,
    #[serde(rename = "execution.submitted")]
    ExecutionSubmitted,
    #[serde(rename = "execution.started")]
    ExecutionStarted,
    #[serde(rename = "execution.completed")]
    ExecutionCompleted,
    #[serde(rename = "execution.failed")]
    ExecutionFailed,
    #[serde(rename = "execution.interrupted")]
    ExecutionInterrupted,
    #[serde(rename = "attention.required")]
    AttentionRequired,
    #[serde(rename = "attention.resolved")]
    AttentionResolved,
    #[serde(rename = "binding.established")]
    BindingEstablished,
    #[serde(rename = "binding.invalidated")]
    BindingInvalidated,
    #[serde(rename = "binding.restored")]
    BindingRestored,
    #[serde(other, rename = "unknown")]
    Unknown,
}

impl SessionEventType {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SessionCreated => "session.created",
            Self::SessionStarted => "session.started",
            Self::SessionTerminating => "session.terminating",
            Self::SessionTerminated => "session.terminated",
            Self::SessionCreationFailed => "session.creation_failed",
            Self::ConnectivityDisconnected => "connectivity.disconnected",
            Self::ConnectivityReconnected => "connectivity.reconnected",
            Self::ConnectivityUnreachable => "connectivity.unreachable",
            Self::ExecutionSubmitted => "execution.submitted",
            Self::ExecutionStarted => "execution.started",
            Self::ExecutionCompleted => "execution.completed",
            Self::ExecutionFailed => "execution.failed",
            Self::ExecutionInterrupted => "execution.interrupted",
            Self::AttentionRequired => "attention.required",
            Self::AttentionResolved => "attention.resolved",
            Self::BindingEstablished => "binding.established",
            Self::BindingInvalidated => "binding.invalidated",
            Self::BindingRestored => "binding.restored",
            Self::Unknown => "unknown",
        }
    }
}

/// Session lifecycle axis (#5581, #5658).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionLifecycleState {
    Starting,
    Active,
    Terminating,
    Terminated,
    CreationFailed,
}

/// Infrastructure connectivity axis (#5658), independent of Session lifecycle.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionConnectivityState {
    Online,
    Offline,
    Degraded,
    Unknown,
}

/// Workload execution axis (#5658).
///
/// `Completed` denotes execution/turn end, never verified business completion
/// or safe Session reclamation. Quiet output never implies `Completed`.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionExecutionState {
    Running,
    Waiting,
    Idle,
    Completed,
    Failed,
    Unknown,
}

/// Reason human attention is required (#5581, #5658).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionAttentionReason {
    Approval,
    Input,
    Auth,
    Update,
    Resource,
    Blocked,
    Unknown,
}

/// Severity of an open attention request (#5658).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionAttentionSeverity {
    Urgent,
    Normal,
}

/// Lifecycle status of one attention request (#5658, #5830).
///
/// `Pending` and `Acknowledged` remain open and actionable; `Acknowledged` is
/// optional read state and never resolves the request. `Resolved` and
/// `Cancelled` are terminal states produced by source confirmation, fenced user
/// dismissal (`user_dismissed`), authoritative reconciliation, or Session
/// termination.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionAttentionStatus {
    Pending,
    Acknowledged,
    Resolved,
    Cancelled,
}

impl SessionAttentionStatus {
    pub const fn is_open(self) -> bool {
        matches!(self, Self::Pending | Self::Acknowledged)
    }
}

/// Authoritative producer domain of a Session Event (#5581).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionEventSourceKind {
    Runtime,
    Provider,
    Workflow,
    Server,
}

/// Evidence quality of a reported transition (#5581, #5658).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionEventProvenance {
    /// Structured native callback/RPC from the owning provider or runtime.
    Native,
    /// Verified OS/process/transport observation without native provider RPC.
    Observed,
    /// Low-confidence diagnostic only; never used to fabricate completion or approval.
    Diagnostic,
}

/// Producer identity and provenance attached to an event or request.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionEventSource {
    pub kind: SessionEventSourceKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    pub provenance: SessionEventProvenance,
}

/// Typed payload per Session Event family (#5581).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SessionEventDetail {
    Lifecycle {
        status: SessionLifecycleState,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    Connectivity {
        status: SessionConnectivityState,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    Execution {
        status: SessionExecutionState,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        /// True when a transient condition (rate limit, CI wait, retry) is
        /// auto-recovering and must not generate human attention (#5658 SC-05).
        #[serde(default)]
        recoverable: bool,
    },
    AttentionRequired {
        attention_ref: String,
        reason: SessionAttentionReason,
        severity: SessionAttentionSeverity,
        title: String,
        summary: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reference: Option<String>,
    },
    AttentionResolved {
        attention_ref: String,
        status: SessionAttentionStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    Binding {
        provider_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        conversation_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        storage_scope_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        runtime_instance_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        binding_state: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        control_mode: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        activity: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        waiting_reason: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        freshness: Option<String>,
    },
    Unknown {},
}

impl SessionEventDetail {
    /// Enforce bounded lengths and secret/terminal redaction at the contract boundary.
    #[must_use]
    pub fn sanitized(self) -> Self {
        match self {
            Self::Lifecycle { status, reason } => Self::Lifecycle {
                status,
                reason: reason.map(|r| redact_and_bound_text(&r, ATTENTION_REFERENCE_MAX_CHARS)),
            },
            Self::Connectivity { status, reason } => Self::Connectivity {
                status,
                reason: reason.map(|r| redact_and_bound_text(&r, ATTENTION_REFERENCE_MAX_CHARS)),
            },
            Self::Execution {
                status,
                reason,
                recoverable,
            } => Self::Execution {
                status,
                reason: reason.map(|r| redact_and_bound_text(&r, ATTENTION_REFERENCE_MAX_CHARS)),
                recoverable,
            },
            Self::AttentionRequired {
                attention_ref,
                reason,
                severity,
                title,
                summary,
                reference,
            } => Self::AttentionRequired {
                attention_ref: redact_and_bound_text(&attention_ref, ATTENTION_REFERENCE_MAX_CHARS),
                reason,
                severity,
                title: redact_and_bound_text(&title, ATTENTION_TITLE_MAX_CHARS),
                summary: redact_and_bound_text(&summary, ATTENTION_SUMMARY_MAX_CHARS),
                reference: reference
                    .map(|r| redact_and_bound_text(&r, ATTENTION_REFERENCE_MAX_CHARS)),
            },
            Self::AttentionResolved {
                attention_ref,
                status,
                reason,
            } => Self::AttentionResolved {
                attention_ref: redact_and_bound_text(&attention_ref, ATTENTION_REFERENCE_MAX_CHARS),
                status,
                reason: reason.map(|r| redact_and_bound_text(&r, ATTENTION_REFERENCE_MAX_CHARS)),
            },
            Self::Binding {
                provider_id,
                conversation_id,
                reason,
                storage_scope_id,
                runtime_instance_id,
                binding_state,
                control_mode,
                activity,
                waiting_reason,
                freshness,
            } => Self::Binding {
                provider_id: redact_and_bound_text(&provider_id, 64),
                conversation_id: conversation_id
                    .map(|c| redact_and_bound_text(&c, ATTENTION_REFERENCE_MAX_CHARS)),
                reason: reason.map(|r| redact_and_bound_text(&r, ATTENTION_REFERENCE_MAX_CHARS)),
                storage_scope_id: storage_scope_id.map(|s| redact_and_bound_text(&s, 2048)),
                runtime_instance_id: runtime_instance_id
                    .map(|r| redact_and_bound_text(&r, ATTENTION_REFERENCE_MAX_CHARS)),
                binding_state: binding_state.map(|b| redact_and_bound_text(&b, 64)),
                control_mode: control_mode.map(|c| redact_and_bound_text(&c, 64)),
                activity: activity.map(|a| redact_and_bound_text(&a, 64)),
                waiting_reason: waiting_reason
                    .map(|w| redact_and_bound_text(&w, ATTENTION_REFERENCE_MAX_CHARS)),
                freshness: freshness.map(|f| redact_and_bound_text(&f, 64)),
            },
            Self::Unknown {} => Self::Unknown {},
        }
    }
}

/// Machine-readable error codes for Session Event and Attention operations.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionEventErrorCode {
    Unauthorized,
    InvalidPayload,
    InvalidCursor,
    OffsetExpired,
    StoreEpochMismatch,
    ConflictingDuplicate,
    StaleInstance,
    StaleRevision,
    NotFound,
    AgentOffline,
    SourceConfirmationRequired,
    StorageUnavailable,
    StaleLease,
    InvalidAck,
    FilterRevisionMismatch,
    QuotaExceeded,
    SlowConsumer,
    SubscriptionNotFound,
}

/// `server.session.event.publish` — Agent -> Server ingestion payload (#5581).
///
/// Excludes Server-owned `offset`, `recorded_at_ms` and `project_id`; the
/// Server trusts only the authenticated Agent identity and resolves Project
/// membership at occurrence from its own authoritative registry.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentSessionEventPublishPayload {
    pub event_id: String,
    pub agent_id: String,
    pub session_name: String,
    pub instance_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_instance_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_session_id: Option<String>,
    pub event_type: SessionEventType,
    pub source: SessionEventSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_epoch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_sequence: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub correlation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub causation_id: Option<String>,
    pub occurred_at_ms: i64,
    pub detail: SessionEventDetail,
    /// Optional explicit source gap indicator when the Agent's local outbox or
    /// process restarted and observed an unrecoverable gap before this event.
    #[serde(default)]
    pub source_gap_before: bool,
}

/// `server.session.event.publish` reply — issued only after SQLite commit.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionEventPublishReceipt {
    pub accepted: bool,
    pub event_id: String,
    /// Lossless decimal commit offset assigned by the Server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recorded_at_ms: Option<i64>,
    #[serde(default)]
    pub deduplicated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<SessionEventErrorCode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Persisted Session Event record delivered to authorized consumers (#5581).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionEventRecord {
    /// Lossless decimal commit offset (Server commit order).
    pub offset: String,
    pub event_id: String,
    pub agent_id: String,
    pub session_id: String,
    pub instance_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub event_type: SessionEventType,
    pub source: SessionEventSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_epoch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_sequence: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub correlation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub causation_id: Option<String>,
    pub occurred_at_ms: i64,
    pub recorded_at_ms: i64,
    #[serde(default)]
    pub source_gap_before: bool,
    pub detail: SessionEventDetail,
}

/// Durable attention request projection (#5658).
///
/// Open requests (`pending` / `acknowledged`) are persisted independently of
/// the 24–72h event-log retention window so long-waiting human blockers never
/// vanish during log pruning or Server restarts.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionAttentionRequest {
    pub attention_ref: String,
    pub agent_id: String,
    pub session_id: String,
    pub instance_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_ref: Option<String>,
    pub source: SessionEventSource,
    pub reason: SessionAttentionReason,
    pub severity: SessionAttentionSeverity,
    pub title: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    pub revision: u64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub status: SessionAttentionStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution_reason: Option<String>,
}

/// Durable per-instance Coding Agent binding & activity projection (#5707).
///
/// Projected onto both `SessionExecutionProjection` and `WebSessionInfo` from
/// the single `session_execution_projections` row so Session/Project lists,
/// Web, and App share one authoritative read path with zero N+1 provider scans.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionCodingAgentBindingProjection {
    /// Canonical Coding Agent provider id (e.g. `agy`, `claude-code`, `codex`).
    pub provider_id: String,
    /// Current binding state (`verified`, `unbound`, `stale`, `ambiguous`, or `unsupported`).
    pub binding_state: String,
    /// Currently verified native conversation id; absent when not live-verified.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<String>,
    /// Opaque authorized history storage scope id for `conversation_id`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage_scope_id: Option<String>,
    /// Last verified native conversation id retained within the same Session incarnation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_verified_conversation_id: Option<String>,
    /// Opaque authorized history storage scope id for `last_verified_conversation_id`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_verified_storage_scope_id: Option<String>,
    /// Runtime instance id of the observed Coding Agent process.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_instance_id: Option<String>,
    /// Independent observed activity state (`busy`, `idle`, `waiting`, or `unknown`).
    pub activity: String,
    /// Specific wait reason when `activity` is `waiting` (e.g. `permission_required`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_reason: Option<String>,
    /// Diagnostic reason explaining unbound, stale, ambiguous, or unsupported bindings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding_reason: Option<String>,
    /// Runtime control mode (`native_managed` or `observation_only`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_mode: Option<String>,
    /// Projection freshness (`current`, `stale`, or `unknown`); degraded to `stale` when offline.
    pub freshness: String,
    /// Unix epoch milliseconds when this binding projection was last updated.
    pub updated_at_ms: i64,
}

/// Durable per-instance execution projection (#5658).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionExecutionProjection {
    pub agent_id: String,
    pub session_id: String,
    pub instance_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub execution: SessionExecutionState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    pub provenance: SessionEventProvenance,
    pub updated_at_ms: i64,
    /// Last meaningful execution/lifecycle transition (excludes raw terminal bytes).
    pub last_meaningful_at_ms: i64,
    /// Optional authoritative Coding Agent binding & activity projection (#5707).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coding_agent_binding: Option<SessionCodingAgentBindingProjection>,
}

/// Authorized distinct-session attention count for one Project scope (#5658).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectAttentionCount {
    /// `None` represents unassigned Sessions (`project_id == None`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub distinct_session_count: u32,
    pub open_request_count: u32,
}

/// `server.session.event.list` — bounded query + consistent snapshot (#5581, #5658).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientSessionEventListPayload {
    /// Decimal offset cursor; `None` starts from the earliest retained offset
    /// (or returns only the current snapshot when `limit == Some(0)`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_offset: Option<String>,
    /// Store epoch previously observed by the consumer, used to detect
    /// backup/restore rollback.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_store_epoch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    /// Include the consistent open-attention and execution snapshot at
    /// `scanned_through_offset`.
    #[serde(default)]
    pub include_snapshot: bool,
    /// OR within dimension, AND across dimensions. `"unbound"` selects
    /// unassigned Sessions (`project_id == None`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub project_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agent_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub instance_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub event_types: Vec<SessionEventType>,
}

/// `server.session.event.list` reply.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientSessionEventListResponse {
    pub ok: bool,
    pub store_epoch: String,
    pub retention_floor_offset: String,
    pub high_watermark_offset: String,
    pub scanned_through_offset: String,
    #[serde(default)]
    pub events: Vec<SessionEventRecord>,
    #[serde(default)]
    pub open_attention: Vec<SessionAttentionRequest>,
    #[serde(default)]
    pub execution_states: Vec<SessionExecutionProjection>,
    #[serde(default)]
    pub project_attention_counts: Vec<ProjectAttentionCount>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<SessionEventErrorCode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// SSE consumer frame vocabulary (`GET /api/v1/events/stream`, #5581 & #5658).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "frame", rename_all = "snake_case")]
pub enum SessionEventStreamFrame {
    Snapshot {
        store_epoch: String,
        retention_floor_offset: String,
        watermark_offset: String,
        open_attention: Vec<SessionAttentionRequest>,
        execution_states: Vec<SessionExecutionProjection>,
        project_attention_counts: Vec<ProjectAttentionCount>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subscription_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lease_generation: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        filter_revision: Option<u64>,
    },
    Event {
        store_epoch: String,
        scanned_through_offset: String,
        event: Box<SessionEventRecord>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attention: Option<Box<SessionAttentionRequest>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        execution: Option<Box<SessionExecutionProjection>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subscription_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lease_generation: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        filter_revision: Option<u64>,
    },
    Checkpoint {
        store_epoch: String,
        scanned_through_offset: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subscription_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lease_generation: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        filter_revision: Option<u64>,
    },
    ResetRequired {
        error_code: SessionEventErrorCode,
        store_epoch: String,
        retention_floor_offset: String,
        high_watermark_offset: String,
        reason: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subscription_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lease_generation: Option<u64>,
        #[serde(default)]
        irrecoverable_history_gap: bool,
    },
}

/// Filter predicates for ephemeral queries and durable subscriptions (#5581).
///
/// OR within each dimension, AND across dimensions. Empty dimensions are
/// unrestricted within the caller's authorized scope.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionEventFilter {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub project_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agent_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub instance_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub event_types: Vec<SessionEventType>,
}

/// Starting cursor policy for a durable subscription or ephemeral stream (#5581).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum SessionEventStartPosition {
    /// Atomically capture the current high watermark and deliver only new events.
    #[default]
    Latest,
    /// Start from the earliest retained event offset.
    Earliest,
    /// Start strictly after the provided lossless decimal offset.
    AfterOffset { after_offset: String },
}

/// Durable, owner-scoped Session Event subscription record (#5581 SC-04).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionEventSubscription {
    pub subscription_id: String,
    pub owner_principal_id: String,
    pub name: String,
    pub filter_revision: u64,
    pub filter: SessionEventFilter,
    pub enabled: bool,
    pub start_position: SessionEventStartPosition,
    /// Lossless decimal offset of the last cumulatively ACKed scan watermark.
    pub committed_offset: String,
    /// Lossless decimal offset of the highest watermark delivered to the active lease.
    pub delivered_offset: String,
    pub lease_generation: u64,
    pub store_epoch: String,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

/// Durable subscription management action (`server.session.event.subscribe`, #5581).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SessionEventSubscriptionAction {
    Create {
        name: String,
        #[serde(default)]
        filter: SessionEventFilter,
        #[serde(default)]
        start_position: SessionEventStartPosition,
    },
    Get {
        subscription_id: String,
    },
    List,
    Delete {
        subscription_id: String,
    },
    /// Reset a subscription's cursor (and optionally update its immutable filter
    /// revision) after `OFFSET_EXPIRED` or `STORE_EPOCH_MISMATCH`.
    Reset {
        subscription_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        filter: Option<SessionEventFilter>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_filter_revision: Option<u64>,
        #[serde(default)]
        start_position: SessionEventStartPosition,
    },
}

/// `server.session.event.subscribe` request (#5581).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientSessionEventSubscribePayload {
    pub action: SessionEventSubscriptionAction,
}

/// `server.session.event.subscribe` reply (#5581).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientSessionEventSubscribeResponse {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription: Option<SessionEventSubscription>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subscriptions: Vec<SessionEventSubscription>,
    pub store_epoch: String,
    pub retention_floor_offset: String,
    pub high_watermark_offset: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<SessionEventErrorCode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// `server.session.event.ack` request — cumulative, lease-fenced consumer ACK (#5581).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientSessionEventAckPayload {
    pub subscription_id: String,
    pub lease_generation: u64,
    pub store_epoch: String,
    /// Lossless decimal watermark previously delivered to this lease.
    pub scanned_through_offset: String,
}

/// `server.session.event.ack` reply (#5581).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientSessionEventAckResponse {
    pub ok: bool,
    pub subscription_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub committed_offset: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease_generation: Option<u64>,
    #[serde(default)]
    pub idempotent: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<SessionEventErrorCode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Mutation requested on one open attention request (#5658 SC-03, SC-06, #5830).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SessionAttentionAction {
    /// Optional user read-state acknowledgement; never resolves the request.
    Acknowledge,
    /// Explicit user dismissal of a manually handled or stale attention request.
    /// Distinct from `SourceConfirmResolve`: keeps browser clients unable to
    /// forge provider/runtime/workflow authority while providing an auditable
    /// fenced escape hatch (`resolution_reason = "user_dismissed"`).
    Dismiss {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// Authoritative source confirmation that the request was resolved.
    SourceConfirmResolve {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// Authoritative cancellation (e.g. obsolete turn or terminated instance).
    SourceConfirmCancel {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
}

/// `server.session.attention.act` request (#5658 SC-03, SC-06).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientSessionAttentionActPayload {
    pub session_id: String,
    pub expected_instance_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_project_id: Option<String>,
    pub attention_ref: String,
    pub expected_revision: u64,
    pub action: SessionAttentionAction,
    /// Authority performing the transition; UI clients omit this (`None`), and
    /// any attempt to resolve/cancel without source authority is rejected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authority: Option<SessionEventSourceKind>,
}

/// `server.session.attention.act` reply.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientSessionAttentionActResponse {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<SessionAttentionRequest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<SessionEventErrorCode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Strip terminal escape/control sequences, redact credential-bearing tokens,
/// collapse whitespace, and bound to `max_chars` characters (#5658 SC-06).
#[must_use]
pub fn redact_and_bound_text(input: &str, max_chars: usize) -> String {
    let stripped = strip_ansi_and_controls(input);
    let redacted = redact_credentials(&stripped);
    let normalized = redacted.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.chars().count() <= max_chars {
        normalized
    } else if max_chars <= 1 {
        normalized.chars().take(max_chars).collect()
    } else {
        let mut out: String = normalized.chars().take(max_chars - 1).collect();
        out.push('…');
        out
    }
}

fn strip_ansi_and_controls(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' {
            match chars.peek().copied() {
                Some('[') => {
                    let _ = chars.next();
                    for next in chars.by_ref() {
                        if ('@'..='~').contains(&next) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    let _ = chars.next();
                    while let Some(next) = chars.next() {
                        if next == '\u{07}' {
                            break;
                        }
                        if next == '\u{1b}' && chars.peek() == Some(&'\\') {
                            let _ = chars.next();
                            break;
                        }
                    }
                }
                _ => {}
            }
            continue;
        }
        if ch.is_control() {
            if matches!(ch, '\n' | '\r' | '\t') {
                out.push(' ');
            }
            continue;
        }
        out.push(ch);
    }
    out
}

fn redact_credentials(input: &str) -> String {
    let tokens: Vec<&str> = input.split_whitespace().collect();
    let mut out = Vec::with_capacity(tokens.len());
    let mut redact_next = false;
    for token in tokens {
        if redact_next {
            out.push("[REDACTED]".to_string());
            redact_next = false;
            continue;
        }
        let lower = token.to_ascii_lowercase();
        if matches!(lower.as_str(), "bearer" | "basic") {
            out.push(token.to_string());
            redact_next = true;
            continue;
        }
        out.push(redact_token(token));
    }
    out.join(" ")
}

fn redact_token(token: &str) -> String {
    let trimmed = token.trim_matches(|c: char| {
        matches!(
            c,
            '"' | '\'' | ',' | ';' | '(' | ')' | '[' | ']' | '{' | '}'
        )
    });
    if is_known_secret_prefix(trimmed) {
        return "[REDACTED]".to_string();
    }
    if token.contains("://") {
        return redact_url_like_token(token);
    }
    if let Some((key, value)) = token.split_once('=') {
        let key_clean = key
            .trim_start_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .to_ascii_lowercase();
        if is_secret_key(&key_clean) && !value.is_empty() {
            return format!("{key}=[REDACTED]");
        }
    }
    if let Some((key, value)) = token.split_once(':') {
        let key_clean = key
            .trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-')
            .to_ascii_lowercase();
        if is_secret_key(&key_clean) && !value.is_empty() && !key_clean.starts_with("http") {
            return format!("{key}:[REDACTED]");
        }
    }
    token.to_string()
}

fn redact_url_like_token(token: &str) -> String {
    let Some((scheme, rest)) = token.split_once("://") else {
        return token.to_string();
    };
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(authority_end);
    let sanitized_authority = match authority.rsplit_once('@') {
        Some((_userinfo, host)) => format!("[REDACTED]@{host}"),
        None => authority.to_string(),
    };
    let sanitized_tail = match tail.split_once('?') {
        Some((path, query_and_frag)) => {
            let (query, frag) = match query_and_frag.split_once('#') {
                Some((q, f)) => (q, Some(f)),
                None => (query_and_frag, None),
            };
            let pairs: Vec<String> = query
                .split('&')
                .map(|pair| match pair.split_once('=') {
                    Some((k, v)) if is_secret_key(&k.to_ascii_lowercase()) && !v.is_empty() => {
                        format!("{k}=[REDACTED]")
                    }
                    _ => pair.to_string(),
                })
                .collect();
            match frag {
                Some(f) => format!("{path}?{}#{f}", pairs.join("&")),
                None => format!("{path}?{}", pairs.join("&")),
            }
        }
        None => tail.to_string(),
    };
    format!("{scheme}://{sanitized_authority}{sanitized_tail}")
}

fn is_known_secret_prefix(value: &str) -> bool {
    let prefixes = [
        "sk-",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "AKIA",
        "ASIA",
        "xoxb-",
        "xoxp-",
        "eyJ",
    ];
    prefixes
        .iter()
        .any(|prefix| value.starts_with(prefix) && value.len() >= prefix.len() + 8)
}

fn is_secret_key(lower_key: &str) -> bool {
    [
        "token",
        "auth_token",
        "access_token",
        "refresh_token",
        "agent_token",
        "api_key",
        "apikey",
        "secret",
        "client_secret",
        "password",
        "passwd",
        "authorization",
        "cookie",
        "private_key",
    ]
    .iter()
    .any(|needle| lower_key == *needle || lower_key.ends_with(&format!("_{needle}")))
}
