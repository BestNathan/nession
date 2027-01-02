use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SessionRef {
    /// Target Agent identifier (from `nession_server_list_agents`).
    pub agent_id: String,
    /// Bare tmux Session name on that Agent.
    pub session: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Ord, PartialOrd, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HistoryScope {
    /// Owning Agent identifier (from `nession_server_list_agents`).
    pub agent_id: String,
    /// Registered Coding Agent provider ID (from `nession_coding_agent_list_providers`).
    pub provider_id: String,
    /// Authorized opaque storage scope ID returned by list/status.
    pub storage_scope_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Ord, PartialOrd, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConversationRef {
    /// Authorized provider history storage scope owning the conversation.
    pub scope: HistoryScope,
    /// Native provider-issued conversation identifier.
    pub provider_conversation_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RuntimeRef {
    /// Owning Agent and Session identity.
    pub target: SessionRef,
    /// Durable tmux Session incarnation ID (`instance_id`).
    pub session_instance_id: String,
    /// Live Coding Agent runtime process instance ID.
    pub runtime_instance_id: String,
    /// Coding Agent provider identifier.
    pub provider_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProviderDescriptor {
    /// Stable provider identifier passed as `provider_id`.
    pub provider_id: String,
    /// Human-readable display name for this provider.
    pub display_name: String,
}

#[derive(Debug, Clone, PartialEq, Copy, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Activity {
    Active,
    Inactive,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Copy, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProcessPresence {
    Running,
    NotRunning,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Copy, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeActivity {
    Busy,
    Idle,
    Waiting,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum Binding {
    /// Conversation binding verified by authoritative provider evidence.
    Verified {
        /// Exact verified conversation reference.
        conversation_ref: ConversationRef,
    },
    /// No verified live conversation binding exists yet.
    Unbound,
    /// Prior binding evidence no longer matches the current runtime.
    Stale,
    /// Multiple candidate conversations matched; cannot pick one safely.
    Ambiguous,
    /// This provider/mode cannot prove live conversation binding.
    Unsupported,
}

#[derive(Debug, Clone, PartialEq, Copy, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ObservationSource {
    Provider,
    ProcessProbe,
    TerminalFixture,
}

#[derive(Debug, Clone, PartialEq, Copy, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Freshness {
    Current,
    Stale,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Copy, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeControlMode {
    NativeManaged,
    ObservationOnly,
}

#[derive(Debug, Clone, PartialEq, Copy, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryHint {
    None,
    ResumeAfterRestart,
    ReattachAvailable,
    ResolveStartupPrompt,
    ResolvePermission,
}

#[derive(Debug, Clone, PartialEq, Copy, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeControlTransport {
    NativeAcp,
    NativeAppServer,
    NativeStreamJson,
    ManagedPty,
    ObservedPty,
    ObservationOnly,
}

#[derive(Debug, Clone, PartialEq, Copy, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryGuarantee {
    NativeRpcAck,
    HookAndTranscriptReadback,
    PtyWriteOnly,
    None,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RuntimeObservation {
    /// Exact Session and runtime identity observed.
    pub runtime_ref: RuntimeRef,
    /// Whether the provider process is running in the Session.
    pub process: ProcessPresence,
    /// Observed interactive activity state.
    pub activity: RuntimeActivity,
    /// Reason the runtime is waiting, when `activity` is `waiting`.
    pub waiting_reason: Option<String>,
    /// Current native turn identifier, when exposed by the provider.
    pub native_turn_ref: Option<String>,
    /// Current verified or unbound conversation binding state.
    pub binding: Binding,
    /// UTC timestamp when this observation was captured.
    pub observed_at: DateTime<Utc>,
    /// Authoritative source used to produce this observation.
    pub source: ObservationSource,
    /// Freshness classification of this observation.
    pub freshness: Freshness,
    /// Whether the runtime is natively managed or observation-only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_mode: Option<RuntimeControlMode>,
    /// Recommended operator recovery hint, when applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_hint: Option<RecoveryHint>,
    /// Control transport driving this runtime (`managed_pty`, `native_acp`, etc.).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_transport: Option<RuntimeControlTransport>,
    /// Delivery guarantee provided by this transport.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_guarantee: Option<DeliveryGuarantee>,
    /// Diagnostic reason when `binding` is not `verified`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding_reason: Option<String>,
    /// Last verified historical conversation reference for this Session incarnation (not live authority).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_verified_conversation_ref: Option<ConversationRef>,
}

/// Normalize a caller-supplied Session target for Coding Agent operations with
/// structured field-level refusal diagnostics.
///
/// Accepts either a short primary Session name (`<session_name>`) or a
/// canonical composite reference (`<agent_id>:<session_name>`) matching the
/// owning `agent_id`. Never echoes `raw_session` or sensitive values.
pub fn normalize_session_target_diagnosed(
    agent_id: &str,
    raw_session: &str,
) -> Result<String, RefusalDiagnostic> {
    if agent_id.is_empty() {
        return Err(RefusalDiagnostic::for_field(
            Refusal::InvalidArgument,
            "agent_id",
            "empty",
            false,
            "Field `agent_id` must be a non-empty string.",
            "Pass the owning `agent_id` from `nession_server_list_agents`.",
        ));
    }
    if raw_session.is_empty() {
        return Err(RefusalDiagnostic::for_field(
            Refusal::InvalidArgument,
            "session",
            "empty",
            false,
            "Field `session` must be a non-empty string.",
            "Pass `<session_name>` or `<agent_id>:<session_name>` from `nession_agent_list_sessions`.",
        ));
    }
    match raw_session.split_once(':') {
        Some((prefix, rest)) => {
            if prefix != agent_id {
                return Err(RefusalDiagnostic::for_field(
                    Refusal::Forbidden,
                    "session",
                    "cross_agent_prefix",
                    false,
                    "Field `session` uses a composite prefix belonging to a different Agent.",
                    "Pass a bare `<session_name>` or `<agent_id>:<session_name>` whose prefix matches `agent_id`.",
                ));
            }
            if rest.is_empty() || rest.contains(':') {
                return Err(RefusalDiagnostic::for_field(
                    Refusal::InvalidArgument,
                    "session",
                    "malformed_session_target",
                    false,
                    "Field `session` must be `<session_name>` or `<agent_id>:<session_name>` with a single non-empty session segment.",
                    "Remove extra colons and provide a valid session name from `nession_agent_list_sessions`.",
                ));
            }
            Ok(rest.to_string())
        }
        None => Ok(raw_session.to_string()),
    }
}

/// Normalize a caller-supplied Session target for Coding Agent operations.
///
/// Accepts either a short primary Session name (`<session_name>`) or a
/// canonical composite reference (`<agent_id>:<session_name>`) matching the
/// owning `agent_id`. A composite prefix belonging to another Agent fails
/// closed with [`Refusal::Forbidden`]; malformed or multi-colon targets fail
/// with [`Refusal::InvalidArgument`].
pub fn normalize_session_target(agent_id: &str, raw_session: &str) -> Result<String, Refusal> {
    normalize_session_target_diagnosed(agent_id, raw_session).map_err(|diag| diag.refusal)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum Discovery {
    /// No provider runtime is present in this Session.
    Absent,
    /// One unambiguous provider runtime was observed.
    Present {
        /// The observed live runtime state.
        observation: Box<RuntimeObservation>,
    },
    /// Multiple candidate runtimes were observed; cannot pick one safely.
    Ambiguous {
        /// All candidate runtime observations.
        observations: Vec<RuntimeObservation>,
    },
    /// Runtime presence could not be determined truthfully.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Copy, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Completeness {
    Complete,
    Partial,
    Unknown,
    Pending,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConversationSummary {
    /// Durable address of this conversation.
    pub conversation_ref: ConversationRef,
    /// Optional conversation title.
    pub title: Option<String>,
    /// Working directory recorded for the conversation, when known.
    pub cwd: Option<String>,
    /// UTC creation timestamp, when known.
    pub created_at: Option<DateTime<Utc>>,
    /// UTC timestamp of the latest recorded activity, when known.
    pub last_activity_at: Option<DateTime<Utc>>,
    /// Bounded preview of the latest message, when available.
    pub last_message_preview: Option<String>,
    /// Whether the conversation is currently active or inactive.
    pub activity: Activity,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HistoryQuery {
    /// Authorized storage scope to query.
    pub scope: HistoryScope,
    /// Optional working directory filter.
    pub cwd: Option<String>,
    /// Optional opaque pagination cursor from a previous `next_cursor`.
    pub cursor: Option<String>,
    /// Optional page size bound.
    pub limit: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HistoryPage {
    /// Conversation summaries on this page.
    pub items: Vec<ConversationSummary>,
    /// Opaque continuation cursor when more items exist.
    pub next_cursor: Option<String>,
    /// Whether the listing covers the full authorized storage scope.
    pub completeness: Completeness,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Refusal {
    #[error("invalid argument")]
    InvalidArgument,
    #[error("target not found")]
    NotFound,
    #[error("target outside authorized scope")]
    Forbidden,
    #[error("operation unsupported")]
    Unsupported,
    #[error("provider unavailable")]
    Unavailable,
    #[error("target or request conflicts with observed state")]
    Conflict,
    #[error("cursor no longer matches the authorized snapshot")]
    StaleCursor,
    #[error("provider response unavailable or invalid")]
    BackendError,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuardedRuntime {
    pub runtime_ref: RuntimeRef,
    pub expected_conversation_ref: Option<ConversationRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(tag = "outcome", rename_all = "snake_case", deny_unknown_fields)]
pub enum SubmitOutcome {
    /// Refused before any bytes or RPC crossed to the provider.
    RefusedBeforeSend {
        /// Typed refusal classification.
        reason: Refusal,
    },
    /// Input was dispatched to the runtime; read back conversation to confirm acceptance.
    InputDispatched,
    /// Provider accepted the prompt into the named conversation.
    Accepted {
        /// Conversation that accepted the prompt.
        conversation_ref: ConversationRef,
        /// Optional provider-assigned turn reference.
        native_turn_ref: Option<String>,
    },
    /// Outcome could not be confirmed; reconcile before retrying.
    Indeterminate,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MessageKind {
    User,
    Assistant,
    System,
    Tool,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MessageBlock {
    /// Plain text content block.
    Text {
        /// Text body.
        text: String,
    },
    /// Tool invocation block.
    ToolCall {
        /// Invoked tool name.
        name: String,
        /// Optional provider-native call identifier.
        native_reference: Option<String>,
    },
    /// Tool output block.
    ToolResult {
        /// Rendered result text, when available.
        text: Option<String>,
        /// Optional provider-native result identifier.
        native_reference: Option<String>,
    },
    /// Provider-specific block not modeled in the common projection.
    Unknown {
        /// Original provider block kind label.
        native_kind: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MessageRecord {
    /// Stable message identifier within the conversation.
    pub message_id: String,
    /// Semantic message role/kind.
    pub kind: MessageKind,
    /// UTC timestamp when the message was recorded, when known.
    pub created_at: Option<DateTime<Utc>>,
    /// Ordered content blocks composing this message.
    pub blocks: Vec<MessageBlock>,
    /// Optional provider-native turn identifier.
    pub native_turn_ref: Option<String>,
    /// Optional provider-native item identifier.
    pub native_item_ref: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MessageQuery {
    /// Durable conversation address to read.
    pub conversation_ref: ConversationRef,
    /// Optional opaque cursor from a previous `next_cursor`.
    pub cursor: Option<String>,
    /// Optional page size bound.
    pub limit: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MessagePage {
    /// Summary metadata of the read conversation.
    pub conversation: ConversationSummary,
    /// Ordered messages on this page.
    pub items: Vec<MessageRecord>,
    /// Opaque continuation cursor when more messages exist.
    pub next_cursor: Option<String>,
    /// Completeness status of the returned message projection.
    pub completeness: Completeness,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum EnterMode {
    New,
    Resume { conversation_ref: ConversationRef },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EnterTarget {
    pub session: SessionRef,
    pub expected_session_instance_id: String,
    pub provider_id: String,
    pub mode: EnterMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_transport: Option<RuntimeControlTransport>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(tag = "outcome", rename_all = "snake_case", deny_unknown_fields)]
pub enum EnterOutcome {
    /// Runtime entered and was observed.
    Entered {
        /// Newly entered live runtime identity.
        runtime_ref: Box<RuntimeRef>,
        /// Verified conversation reference, if already bound.
        conversation_ref: Option<ConversationRef>,
    },
    /// Launch was initiated and is awaiting confirmation.
    Pending,
    /// Outcome could not be confirmed; inspect status before retrying.
    Indeterminate,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CancelTarget {
    pub target: GuardedRuntime,
    pub expected_native_turn_ref: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CancelOutcome {
    Requested,
    Confirmed,
    Indeterminate,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ExitOutcome {
    Exited,
    Pending,
    Indeterminate,
}

/// Agent-internal snapshot of one live provider-owned pending permission
/// request (#5755).
///
/// The opaque `native_key` (e.g. ACP RPC ID, Claude `request_id`, Codex turn
/// ref, or PTY pane/prompt fingerprint) stays inside the Agent and is never
/// accepted as a UI-controlled input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativePermissionSnapshot {
    pub native_key: String,
    pub runtime_instance_id: String,
    pub conversation_ref: Option<ConversationRef>,
    pub turn_ref: Option<String>,
    pub action_kind: String,
    pub action_description: String,
    pub parameters: Vec<nession_protocol::contracts::coding_agent::SafeParameterEntry>,
    pub choices: Vec<nession_protocol::contracts::coding_agent::PermissionChoice>,
    pub created_at_ms: i64,
    pub expires_at_ms: Option<i64>,
    pub read_only_fallback: bool,
    pub native_detail_summary: Option<String>,
    pub has_interactive_terminal: bool,
}

/// Outcome of delivering an explicit operator decision to a provider's live
/// permission request (#5755).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativePermissionResponseOutcome {
    /// Provider accepted and readback confirmed the decision was applied.
    Confirmed { resolved_choice_id: String },
    /// Write may have crossed the boundary or readback could not confirm;
    /// callers must reconcile and never auto-repeat.
    Unknown { detail: String },
    /// Request was already resolved externally (for example in the terminal).
    AlreadyResolved,
    /// Request expired or was invalidated by cancel/runtime replacement.
    Expired,
}

impl Refusal {
    pub fn code(self) -> &'static str {
        match self {
            Self::InvalidArgument => "invalid_argument",
            Self::NotFound => "not_found",
            Self::Forbidden => "forbidden",
            Self::Unsupported => "unsupported",
            Self::Unavailable => "unavailable",
            Self::Conflict => "conflict",
            Self::StaleCursor => "stale_cursor",
            Self::BackendError => "backend_error",
        }
    }
}

/// Structured, sanitized refusal diagnostic carrying field-level context,
/// retryability, and actionable remediation without echoing prompts, secrets,
/// or `storage_scope_id` values (`#5898`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RefusalDiagnostic {
    pub refusal: Refusal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    pub retryable: bool,
    pub remediation: String,
    pub message: String,
}

impl RefusalDiagnostic {
    pub fn new(
        refusal: Refusal,
        condition: impl Into<String>,
        retryable: bool,
        message: impl Into<String>,
        remediation: impl Into<String>,
    ) -> Self {
        Self {
            refusal,
            reason: None,
            field: None,
            condition: Some(condition.into()),
            retryable,
            remediation: remediation.into(),
            message: message.into(),
        }
    }

    pub fn for_field(
        refusal: Refusal,
        field: impl Into<String>,
        condition: impl Into<String>,
        retryable: bool,
        message: impl Into<String>,
        remediation: impl Into<String>,
    ) -> Self {
        let field = field.into();
        let condition = condition.into();
        let reason = format!("{field}_{condition}");
        Self {
            refusal,
            reason: Some(reason),
            field: Some(field),
            condition: Some(condition),
            retryable,
            remediation: remediation.into(),
            message: message.into(),
        }
    }

    pub fn with_reason(mut self, reason: impl Into<String>) -> Self {
        self.reason = Some(reason.into());
        self
    }

    pub fn with_field(mut self, field: impl Into<String>) -> Self {
        self.field = Some(field.into());
        self
    }

    pub fn effective_reason(&self) -> &str {
        self.reason
            .as_deref()
            .filter(|reason| !reason.trim().is_empty())
            .unwrap_or_else(|| self.refusal.code())
    }

    /// Map a bare [`Refusal`] to a descriptive, actionable diagnostic without
    /// ever emitting bare `"invalid argument"`.
    pub fn from_refusal(tool_name: &str, refusal: Refusal) -> Self {
        match refusal {
            Refusal::InvalidArgument => Self::new(
                refusal,
                "invalid_request",
                false,
                format!("Request arguments for `{tool_name}` failed validation."),
                format!(
                    "Check the required fields and constraints in `tools/list` for `{tool_name}` before retrying."
                ),
            ),
            Refusal::NotFound => Self::new(
                refusal,
                "target_not_found",
                false,
                format!("Requested target for `{tool_name}` was not found."),
                "Verify target identity via `nession_coding_agent_list_providers`, `nession_coding_agent_status`, or `nession_coding_agent_list_conversations`.",
            ),
            Refusal::Forbidden => Self::new(
                refusal,
                "authorized_scope_denied",
                false,
                format!("Target for `{tool_name}` is outside the authorized scope."),
                "Verify `agent_id`, `session`, and authorized scope identifiers match the owning Agent.",
            ),
            Refusal::Unsupported => Self::new(
                refusal,
                "operation_unsupported",
                false,
                format!("Operation `{tool_name}` is unsupported for the current provider or runtime mode."),
                "Inspect `nession_coding_agent_status` to check runtime control mode and transport; start a managed runtime via `nession_coding_agent_enter` when needed.",
            ),
            Refusal::Unavailable => Self::new(
                refusal,
                "provider_unavailable",
                true,
                format!("Provider or Agent backend for `{tool_name}` is temporarily unavailable."),
                format!("Wait for recovery and re-read `nession_coding_agent_status` before retrying `{tool_name}`."),
            ),
            Refusal::Conflict => Self::new(
                refusal,
                "state_conflict",
                true,
                format!("Target or request conflicts with observed state for `{tool_name}`."),
                format!(
                    "Re-read current preconditions with `nession_coding_agent_status` (or `nession_coding_agent_permissions` for permission requests) before retrying `{tool_name}`."
                ),
            ),
            Refusal::StaleCursor => Self::new(
                refusal,
                "stale_cursor",
                true,
                format!("Pagination cursor for `{tool_name}` no longer matches the authorized snapshot."),
                format!("Restart pagination on `{tool_name}` without `cursor`."),
            ),
            Refusal::BackendError => Self::new(
                refusal,
                "backend_error",
                true,
                format!("Provider response for `{tool_name}` was unavailable or invalid."),
                format!("Re-read `nession_coding_agent_status` and conversation state before retrying `{tool_name}`."),
            ),
        }
    }
}

/// Bounded, non-mutating provider readiness state observed strictly inside a
/// Session's tmux inherited environment (`#5899`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProviderReadinessState {
    /// Executable is present in Session tmux inherited `PATH` and passed non-mutating probes.
    Ready,
    /// Executable was not found in Session tmux inherited `PATH`.
    Absent,
    /// Executable is present, but the version or required transport subcommand is unsupported.
    Unsupported,
    /// Session execution context could not be observed (never falls back to Agent daemon `PATH`/`HOME`).
    Unobservable,
    /// Executable is present, but auth, permission, or workspace trust blocks readiness.
    Blocked,
    /// Non-mutating readiness probe failed or timed out.
    Error,
}

/// Bounded capability availability reported by a non-mutating provider readiness probe (`#5899`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProviderProbeCapabilities {
    /// Observed readiness of the default interactive Managed PTY transport (`available`, `unsupported`, `unobservable`, `absent`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub managed_pty: Option<String>,
    /// Observed readiness of explicit headless `native_acp` transport (`available`, `unsupported`, `unobservable`, `absent`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_acp: Option<String>,
    /// Observed readiness of native conversation listing (`available`, `unsupported`, `unobservable`, `absent`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversations_list: Option<String>,
}

/// Additive, bounded, non-mutating provider readiness diagnostic (`#5899`).
///
/// Always reports the exact `probe_scope` (`session_tmux_inherited_env` or
/// `session_required`) so callers never confuse Session tmux inherited `PATH`
/// with interactive shell `PATH` or Agent daemon `PATH`/`HOME`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProviderReadiness {
    /// High-level readiness state from the bounded non-mutating probe.
    pub state: ProviderReadinessState,
    /// Exact environment boundary probed (`session_tmux_inherited_env` or `session_required`).
    pub probe_scope: String,
    /// Probed provider CLI version string when available (e.g. `1.6.3`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Machine-readable diagnostic reason code when not cleanly ready.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Whether retrying the probe or enter may succeed once preconditions settle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retryable: Option<bool>,
    /// Actionable, credential-free remediation guidance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remediation: Option<String>,
    /// Probed per-transport and history capability summary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<ProviderProbeCapabilities>,
    /// Observed non-fatal capability limitations (bounded, credential-free).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub limitations: Vec<String>,
}

/// Structured, credential-free refusal diagnostic returned by `enter_detailed`
/// and preserved across terminal idempotency receipt replay (`#5899`).
///
/// Keeps [`Refusal`] `Copy` and backward-compatible across all existing callers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RefusalDetail {
    /// Coarse typed refusal classification.
    pub refusal: Refusal,
    /// Distinct machine-readable diagnostic reason code.
    pub reason: String,
    /// Whether retrying may succeed once transient conditions settle.
    pub retryable: bool,
    /// Actionable, credential-free remediation guidance.
    pub remediation: String,
    /// Optional bounded, credential-free human-readable detail message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Optional failing argument field name carried across `mutate_diagnosed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    /// Optional bounded refusal condition code carried across `mutate_diagnosed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
}

impl RefusalDetail {
    /// Build a structured refusal diagnostic with explicit reason, retryability, and remediation.
    pub fn new(
        refusal: Refusal,
        reason: impl Into<String>,
        retryable: bool,
        remediation: impl Into<String>,
    ) -> Self {
        Self {
            refusal,
            reason: reason.into(),
            retryable,
            remediation: remediation.into(),
            message: None,
            field: None,
            condition: None,
        }
    }

    /// Attach a bounded, credential-free detail message.
    pub fn with_message(mut self, message: impl Into<String>) -> Self {
        let msg = message.into();
        if !msg.trim().is_empty() {
            self.message = Some(msg);
        }
        self
    }

    /// Attach optional field-level context when bridging from [`RefusalDiagnostic`].
    pub fn with_field_condition(
        mut self,
        field: Option<String>,
        condition: Option<String>,
    ) -> Self {
        self.field = field;
        self.condition = condition;
        self
    }
}

impl From<Refusal> for RefusalDetail {
    fn from(refusal: Refusal) -> Self {
        let retryable = matches!(refusal, Refusal::Unavailable | Refusal::BackendError);
        let remediation = match refusal {
            Refusal::InvalidArgument => "Verify the request parameters match the tool schema and retry.",
            Refusal::NotFound => "Verify the target Agent, Session, provider, or conversation reference exists.",
            Refusal::Forbidden => "Verify authorization, account state, and workspace trust boundaries for this target.",
            Refusal::Unsupported => "Use a supported transport or operation for this provider runtime.",
            Refusal::Unavailable => "Check provider availability and Session environment health, then retry.",
            Refusal::Conflict => "Re-read live state with `nession_coding_agent_status` before retrying.",
            Refusal::StaleCursor => "Restart pagination without `cursor` to read a fresh snapshot.",
            Refusal::BackendError => "Inspect provider diagnostics and retry after resolving the underlying error.",
        };
        Self {
            refusal,
            reason: refusal.code().to_string(),
            retryable,
            remediation: remediation.to_string(),
            message: None,
            field: None,
            condition: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_session_target_accepts_short_and_matching_composite_and_rejects_cross_agent() {
        assert_eq!(
            normalize_session_target("agent-a", "work"),
            Ok("work".to_string())
        );
        assert_eq!(
            normalize_session_target("agent-a", "agent-a:work"),
            Ok("work".to_string())
        );
        assert_eq!(
            normalize_session_target("agent-a", "agent-b:work"),
            Err(Refusal::Forbidden)
        );
        assert_eq!(
            normalize_session_target("agent-a", ""),
            Err(Refusal::InvalidArgument)
        );
        assert_eq!(
            normalize_session_target("agent-a", "agent-a:"),
            Err(Refusal::InvalidArgument)
        );
        assert_eq!(
            normalize_session_target("agent-a", "agent-a:a:b"),
            Err(Refusal::InvalidArgument)
        );
    }

    #[test]
    fn runtime_observation_serde_supports_optional_binding_diagnostics() {
        let conv = ConversationRef {
            scope: HistoryScope {
                agent_id: "agent-a".into(),
                provider_id: "claude-code".into(),
                storage_scope_id: "scope-1".into(),
            },
            provider_conversation_id: "conv-123".into(),
        };
        let obs = RuntimeObservation {
            runtime_ref: RuntimeRef {
                target: SessionRef {
                    agent_id: "agent-a".into(),
                    session: "work".into(),
                },
                session_instance_id: "inst-1".into(),
                runtime_instance_id: "rt-1".into(),
                provider_id: "claude-code".into(),
            },
            process: ProcessPresence::Running,
            activity: RuntimeActivity::Idle,
            waiting_reason: None,
            native_turn_ref: None,
            binding: Binding::Unbound,
            observed_at: Utc::now(),
            source: ObservationSource::Provider,
            freshness: Freshness::Current,
            control_mode: Some(RuntimeControlMode::ObservationOnly),
            recovery_hint: None,
            control_transport: None,
            delivery_guarantee: None,
            binding_reason: Some("pending_handshake".into()),
            last_verified_conversation_ref: Some(conv.clone()),
        };

        let json = serde_json::to_value(&obs).expect("serialize");
        assert_eq!(json["binding_reason"], "pending_handshake");
        let roundtrip: RuntimeObservation =
            serde_json::from_value(json.clone()).expect("roundtrip");
        assert_eq!(
            roundtrip.binding_reason.as_deref(),
            Some("pending_handshake")
        );
        assert_eq!(roundtrip.last_verified_conversation_ref, Some(conv));

        let mut legacy = json;
        legacy.as_object_mut().unwrap().remove("binding_reason");
        legacy
            .as_object_mut()
            .unwrap()
            .remove("last_verified_conversation_ref");
        let parsed: RuntimeObservation =
            serde_json::from_value(legacy).expect("backward-compat deserialize");
        assert_eq!(parsed.binding_reason, None);
        assert_eq!(parsed.last_verified_conversation_ref, None);
    }
}
