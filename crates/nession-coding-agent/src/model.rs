use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SessionRef {
    pub agent_id: String,
    pub session: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Ord, PartialOrd, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HistoryScope {
    pub agent_id: String,
    pub provider_id: String,
    pub storage_scope_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Ord, PartialOrd, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConversationRef {
    pub scope: HistoryScope,
    pub provider_conversation_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RuntimeRef {
    pub target: SessionRef,
    pub session_instance_id: String,
    pub runtime_instance_id: String,
    pub provider_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProviderDescriptor {
    pub provider_id: String,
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
    Verified { conversation_ref: ConversationRef },
    Unbound,
    Stale,
    Ambiguous,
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
    pub runtime_ref: RuntimeRef,
    pub process: ProcessPresence,
    pub activity: RuntimeActivity,
    pub waiting_reason: Option<String>,
    pub native_turn_ref: Option<String>,
    pub binding: Binding,
    pub observed_at: DateTime<Utc>,
    pub source: ObservationSource,
    pub freshness: Freshness,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_mode: Option<RuntimeControlMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_hint: Option<RecoveryHint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_transport: Option<RuntimeControlTransport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_guarantee: Option<DeliveryGuarantee>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_verified_conversation_ref: Option<ConversationRef>,
}

/// Normalize a caller-supplied Session target for Coding Agent operations.
///
/// Accepts either a short primary Session name (`<session_name>`) or a
/// canonical composite reference (`<agent_id>:<session_name>`) matching the
/// owning `agent_id`. A composite prefix belonging to another Agent fails
/// closed with [`Refusal::Forbidden`]; malformed or multi-colon targets fail
/// with [`Refusal::InvalidArgument`].
pub fn normalize_session_target(agent_id: &str, raw_session: &str) -> Result<String, Refusal> {
    if agent_id.is_empty() || raw_session.is_empty() {
        return Err(Refusal::InvalidArgument);
    }
    match raw_session.split_once(':') {
        Some((prefix, rest)) => {
            if prefix != agent_id {
                return Err(Refusal::Forbidden);
            }
            if rest.is_empty() || rest.contains(':') {
                return Err(Refusal::InvalidArgument);
            }
            Ok(rest.to_string())
        }
        None => Ok(raw_session.to_string()),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum Discovery {
    Absent,
    Present {
        observation: Box<RuntimeObservation>,
    },
    Ambiguous {
        observations: Vec<RuntimeObservation>,
    },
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
    pub conversation_ref: ConversationRef,
    pub title: Option<String>,
    pub cwd: Option<String>,
    pub created_at: Option<DateTime<Utc>>,
    pub last_activity_at: Option<DateTime<Utc>>,
    pub last_message_preview: Option<String>,
    pub activity: Activity,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HistoryQuery {
    pub scope: HistoryScope,
    pub cwd: Option<String>,
    pub cursor: Option<String>,
    pub limit: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HistoryPage {
    pub items: Vec<ConversationSummary>,
    pub next_cursor: Option<String>,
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
    RefusedBeforeSend {
        reason: Refusal,
    },
    InputDispatched,
    Accepted {
        conversation_ref: ConversationRef,
        native_turn_ref: Option<String>,
    },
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
    Text {
        text: String,
    },
    ToolCall {
        name: String,
        native_reference: Option<String>,
    },
    ToolResult {
        text: Option<String>,
        native_reference: Option<String>,
    },
    Unknown {
        native_kind: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MessageRecord {
    pub message_id: String,
    pub kind: MessageKind,
    pub created_at: Option<DateTime<Utc>>,
    pub blocks: Vec<MessageBlock>,
    pub native_turn_ref: Option<String>,
    pub native_item_ref: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MessageQuery {
    pub conversation_ref: ConversationRef,
    pub cursor: Option<String>,
    pub limit: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MessagePage {
    pub conversation: ConversationSummary,
    pub items: Vec<MessageRecord>,
    pub next_cursor: Option<String>,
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
    Entered {
        runtime_ref: Box<RuntimeRef>,
        conversation_ref: Option<ConversationRef>,
    },
    Pending,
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
