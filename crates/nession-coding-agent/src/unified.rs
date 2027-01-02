//! Unified Coding Agent Protocol v2/v3/v1 conversion, runtime generation
//! tracking, permission arbitration, and dynamic capability derivation (#5720).
//!
//! Zero provider-version gates and zero static adapter negotiation matrices.
//! Every capability reflects the live observed state of one operation on one
//! runtime generation.

use std::collections::HashMap;
use std::sync::Mutex;

use chrono::Utc;
use nession_protocol::contracts::coding_agent::{
    AttachmentKind, AuthorizationState, BindingConfidence, BindingSource, BindingState,
    CapabilityReasonCode, CodingAgentConversationRef, CodingAgentError, CodingAgentErrorCode,
    CodingAgentHistoryScope, CodingAgentOperation, CodingAgentRuntimeRef, CodingAgentSessionRef,
    CodingAgentTurnRef, CommandReceipt, ControlMode, ControlTransport, ConversationCoverage,
    ConversationSnapshotV3, ConversationSummaryV3, ConversationsResponseV3, ExecutionOutcome,
    IdProvenance, MessageActor, MessageBlockV3, MessageRecordV3, MessageRole, MessagesResponseV3,
    NativeSubmitStatus, ObservationFreshness, ObservedBinding, OperationCapability,
    PayloadAvailability, PayloadBounds, PermissionOutcome, PermissionRequest, ProjectionLimits,
    ProviderAffordance, ProviderInfoV3, ProvidersResponseV3, ResetReason, RetainedBoundary,
    RuntimeLifecycleState, RuntimeReadiness, RuntimeStatusEntryV2, SafeParameterEntry,
    SafeValueKind, SourceCompleteness, TextFormat, ToolCallOutcome, TransportAckStatus,
    TurnRefProvenance, WaitingReason,
};

use crate::read_model::{
    self, Coverage, MessageBlock, MessageRecord, PayloadAvailability as RmPayloadAvailability,
};
use crate::read_pagination::{
    CanonicalHistoryPage, CanonicalPageOutcome, PageDirection as RmPageDirection,
    RetentionBoundary, SnapshotResetReason,
};
use crate::replay::{ReceiptClassification, ReceiptOperation, ReceiptOutcome, ReceiptRecord};
use crate::{
    Binding, CancelOutcome, Completeness, ConversationRef, Discovery, EnterOutcome, ExitOutcome,
    Freshness, HistoryScope, ProcessPresence, Provider, ProviderDescriptor, RecoveryHint, Refusal,
    RuntimeActivity, RuntimeControlMode, RuntimeControlOperation, RuntimeControlTransport,
    RuntimeObservation, RuntimeRef, SessionRef, SubmitOutcome,
};

pub fn now_ms() -> i64 {
    Utc::now().timestamp_millis()
}

// ── Reference & Enum Conversions ────────────────────────────────────────

pub fn to_wire_history_scope(scope: &HistoryScope) -> CodingAgentHistoryScope {
    CodingAgentHistoryScope {
        agent_id: scope.agent_id.clone(),
        provider_id: scope.provider_id.clone(),
        storage_scope_id: scope.storage_scope_id.clone(),
    }
}

pub fn from_wire_history_scope(scope: &CodingAgentHistoryScope) -> HistoryScope {
    HistoryScope {
        agent_id: scope.agent_id.clone(),
        provider_id: scope.provider_id.clone(),
        storage_scope_id: scope.storage_scope_id.clone(),
    }
}

pub fn to_wire_conversation_ref(conv: &ConversationRef) -> CodingAgentConversationRef {
    CodingAgentConversationRef {
        scope: to_wire_history_scope(&conv.scope),
        provider_conversation_id: conv.provider_conversation_id.clone(),
    }
}

pub fn from_wire_conversation_ref(conv: &CodingAgentConversationRef) -> ConversationRef {
    ConversationRef {
        scope: from_wire_history_scope(&conv.scope),
        provider_conversation_id: conv.provider_conversation_id.clone(),
    }
}

pub fn to_wire_session_ref(
    session: &SessionRef,
    session_instance_id: Option<&str>,
) -> CodingAgentSessionRef {
    CodingAgentSessionRef {
        agent_id: session.agent_id.clone(),
        session: session.session.clone(),
        session_instance_id: session_instance_id.map(str::to_string),
    }
}

pub fn to_wire_runtime_ref(rt: &RuntimeRef, runtime_generation: u64) -> CodingAgentRuntimeRef {
    CodingAgentRuntimeRef {
        session_ref: to_wire_session_ref(&rt.target, Some(&rt.session_instance_id)),
        session_instance_id: rt.session_instance_id.clone(),
        runtime_instance_id: rt.runtime_instance_id.clone(),
        runtime_generation,
        provider_id: rt.provider_id.clone(),
    }
}

pub fn to_wire_control_mode(mode: Option<RuntimeControlMode>) -> ControlMode {
    match mode {
        Some(RuntimeControlMode::NativeManaged) => ControlMode::NativeManaged,
        Some(RuntimeControlMode::ObservationOnly) => ControlMode::ManualObserveOnly,
        None => ControlMode::Unknown,
    }
}

pub fn to_wire_control_transport(
    transport: Option<RuntimeControlTransport>,
) -> Option<ControlTransport> {
    transport.map(|t| match t {
        RuntimeControlTransport::NativeAcp => ControlTransport::NativeAcp,
        RuntimeControlTransport::NativeAppServer => ControlTransport::NativeAppServer,
        RuntimeControlTransport::NativeStreamJson => ControlTransport::NativeStreamJson,
        RuntimeControlTransport::ManagedPty => ControlTransport::ManagedPty,
        RuntimeControlTransport::ObservedPty => ControlTransport::ObservedPty,
        RuntimeControlTransport::ObservationOnly => ControlTransport::ObservationOnly,
    })
}

pub fn from_wire_control_transport(
    transport: Option<ControlTransport>,
) -> Option<RuntimeControlTransport> {
    transport.map(|t| match t {
        ControlTransport::NativeAcp => RuntimeControlTransport::NativeAcp,
        ControlTransport::NativeAppServer => RuntimeControlTransport::NativeAppServer,
        ControlTransport::NativeStreamJson => RuntimeControlTransport::NativeStreamJson,
        ControlTransport::ManagedPty => RuntimeControlTransport::ManagedPty,
        ControlTransport::ObservedPty => RuntimeControlTransport::ObservedPty,
        ControlTransport::ObservationOnly => RuntimeControlTransport::ObservationOnly,
    })
}

pub fn to_wire_freshness(freshness: Freshness) -> ObservationFreshness {
    match freshness {
        Freshness::Current => ObservationFreshness::Current,
        Freshness::Stale => ObservationFreshness::Stale,
        Freshness::Unknown => ObservationFreshness::Unknown,
    }
}

pub fn to_wire_lifecycle_state(
    process: ProcessPresence,
    activity: RuntimeActivity,
) -> RuntimeLifecycleState {
    match process {
        ProcessPresence::NotRunning => RuntimeLifecycleState::Offline,
        ProcessPresence::Unknown => RuntimeLifecycleState::Unknown,
        ProcessPresence::Running => match activity {
            RuntimeActivity::Idle => RuntimeLifecycleState::Idle,
            RuntimeActivity::Busy => RuntimeLifecycleState::Working,
            RuntimeActivity::Waiting => RuntimeLifecycleState::WaitingInput,
            RuntimeActivity::Unknown => RuntimeLifecycleState::Unknown,
        },
    }
}

pub fn to_wire_waiting_reason(
    raw: Option<&str>,
    recovery_hint: Option<RecoveryHint>,
) -> Option<WaitingReason> {
    if let Some(hint) = recovery_hint {
        match hint {
            RecoveryHint::ResolvePermission => return Some(WaitingReason::Permission),
            RecoveryHint::ResolveStartupPrompt => return Some(WaitingReason::StartupPrompt),
            _ => {}
        }
    }
    let text = raw?.to_ascii_lowercase();
    if text.contains("perm") || text.contains("approval") || text.contains("approve") {
        Some(WaitingReason::Permission)
    } else if text.contains("auth") || text.contains("login") || text.contains("sign in") {
        Some(WaitingReason::Auth)
    } else if text.contains("startup") || text.contains("trust") || text.contains("update") {
        Some(WaitingReason::StartupPrompt)
    } else if text.contains("input") || text.contains("prompt") || text.contains("question") {
        Some(WaitingReason::UserInput)
    } else {
        Some(WaitingReason::Other)
    }
}

pub fn to_wire_binding_state(obs: &RuntimeObservation) -> BindingState {
    let source = match obs.control_transport {
        Some(RuntimeControlTransport::NativeAcp)
        | Some(RuntimeControlTransport::NativeAppServer)
        | Some(RuntimeControlTransport::NativeStreamJson) => BindingSource::ProviderNativeApi,
        Some(RuntimeControlTransport::ManagedPty) => BindingSource::ManagedHandshake,
        Some(RuntimeControlTransport::ObservedPty) => BindingSource::ProviderHook,
        Some(RuntimeControlTransport::ObservationOnly) => BindingSource::ProcessProbe,
        None => BindingSource::Unknown,
    };
    let confidence = match obs.control_mode {
        Some(RuntimeControlMode::NativeManaged) => BindingConfidence::Authoritative,
        _ => BindingConfidence::Corroborated,
    };
    match &obs.binding {
        Binding::Verified { conversation_ref } => BindingState::Verified {
            conversation_ref: to_wire_conversation_ref(conversation_ref),
            confidence,
            source,
        },
        Binding::Unbound => {
            if let Some(ref reason) = obs.binding_reason {
                if reason.contains("pending") || reason.contains("handshake") {
                    return BindingState::Pending {
                        reason: reason.clone(),
                    };
                }
            }
            BindingState::Unbound {
                reason: obs.binding_reason.clone(),
            }
        }
        Binding::Stale => BindingState::Stale {
            last_verified_conversation_ref: obs
                .last_verified_conversation_ref
                .as_ref()
                .map(to_wire_conversation_ref),
            reason: obs
                .binding_reason
                .clone()
                .unwrap_or_else(|| "binding is stale".to_string()),
        },
        Binding::Ambiguous => BindingState::Ambiguous {
            candidate_count: 2,
            reason: obs
                .binding_reason
                .clone()
                .unwrap_or_else(|| "multiple candidate runtimes observed".to_string()),
        },
        Binding::Unsupported => BindingState::Unsupported {
            reason: obs
                .binding_reason
                .clone()
                .unwrap_or_else(|| "provider does not expose verifiable binding".to_string()),
        },
    }
}

pub fn to_wire_operation(op: ReceiptOperation) -> CodingAgentOperation {
    match op {
        ReceiptOperation::Enter => CodingAgentOperation::EnterNew,
        ReceiptOperation::Submit => CodingAgentOperation::SubmitText,
        ReceiptOperation::Cancel => CodingAgentOperation::Cancel,
        ReceiptOperation::Exit => CodingAgentOperation::Exit,
        ReceiptOperation::PermissionRespond => CodingAgentOperation::PermissionRespond,
    }
}

pub fn from_wire_operation(op: CodingAgentOperation) -> Option<ReceiptOperation> {
    match op {
        CodingAgentOperation::EnterNew | CodingAgentOperation::EnterResume => {
            Some(ReceiptOperation::Enter)
        }
        CodingAgentOperation::SubmitText
        | CodingAgentOperation::SubmitImage
        | CodingAgentOperation::SubmitFile => Some(ReceiptOperation::Submit),
        CodingAgentOperation::Cancel => Some(ReceiptOperation::Cancel),
        CodingAgentOperation::Exit => Some(ReceiptOperation::Exit),
        CodingAgentOperation::PermissionRespond => Some(ReceiptOperation::PermissionRespond),
        _ => None,
    }
}

pub fn refusal_to_coding_agent_error(refusal: Refusal, detail: &str) -> CodingAgentError {
    let (code, retryable) = match refusal {
        Refusal::Unsupported => (CodingAgentErrorCode::Unsupported, false),
        Refusal::Unavailable => (CodingAgentErrorCode::Unavailable, true),
        Refusal::Forbidden => (CodingAgentErrorCode::Forbidden, false),
        Refusal::Conflict => (CodingAgentErrorCode::Conflict, false),
        Refusal::InvalidArgument => (CodingAgentErrorCode::InvalidInput, false),
        Refusal::NotFound => (CodingAgentErrorCode::NotFound, false),
        Refusal::StaleCursor => (CodingAgentErrorCode::StaleCursor, false),
        Refusal::BackendError => (CodingAgentErrorCode::Unavailable, true),
    };
    CodingAgentError::new(code, detail.to_string(), retryable)
}

pub fn receipt_record_to_command_receipt(
    record: &ReceiptRecord,
    runtime_generation: Option<u64>,
    replayed: bool,
) -> CommandReceipt {
    let (transport_ack, native_submit, execution_outcome, conversation_ref, error) =
        match &record.outcome {
            ReceiptOutcome::Enter(Ok(EnterOutcome::Entered {
                conversation_ref, ..
            })) => (
                TransportAckStatus::Admitted,
                NativeSubmitStatus::Accepted,
                ExecutionOutcome::Succeeded,
                conversation_ref.as_ref().map(to_wire_conversation_ref),
                None,
            ),
            ReceiptOutcome::Enter(Ok(EnterOutcome::Pending)) => (
                TransportAckStatus::Admitted,
                NativeSubmitStatus::Accepted,
                ExecutionOutcome::Pending,
                None,
                None,
            ),
            ReceiptOutcome::Enter(Ok(EnterOutcome::Indeterminate)) => (
                TransportAckStatus::Admitted,
                NativeSubmitStatus::Unknown,
                ExecutionOutcome::Unknown,
                None,
                Some(
                    CodingAgentError::new(
                        CodingAgentErrorCode::Indeterminate,
                        "enter outcome is indeterminate pending reconciliation",
                        false,
                    )
                    .with_receipt_id(record.operation_request_id.clone()),
                ),
            ),
            ReceiptOutcome::Submit(Ok(SubmitOutcome::Accepted {
                conversation_ref, ..
            })) => (
                TransportAckStatus::Admitted,
                NativeSubmitStatus::Accepted,
                ExecutionOutcome::Pending,
                Some(to_wire_conversation_ref(conversation_ref)),
                None,
            ),
            ReceiptOutcome::Submit(Ok(SubmitOutcome::InputDispatched)) => (
                TransportAckStatus::Admitted,
                NativeSubmitStatus::Unknown,
                ExecutionOutcome::Pending,
                None,
                None,
            ),
            ReceiptOutcome::Submit(Ok(SubmitOutcome::RefusedBeforeSend { reason })) => (
                TransportAckStatus::Rejected,
                NativeSubmitStatus::NotSent,
                ExecutionOutcome::Failed,
                None,
                Some(refusal_to_coding_agent_error(*reason, &reason.to_string())),
            ),
            ReceiptOutcome::Submit(Ok(SubmitOutcome::Indeterminate)) => (
                TransportAckStatus::Admitted,
                NativeSubmitStatus::Unknown,
                ExecutionOutcome::Unknown,
                None,
                Some(
                    CodingAgentError::new(
                        CodingAgentErrorCode::Indeterminate,
                        "submit outcome is indeterminate pending reconciliation",
                        false,
                    )
                    .with_receipt_id(record.operation_request_id.clone()),
                ),
            ),
            ReceiptOutcome::Cancel(Ok(CancelOutcome::Confirmed)) => (
                TransportAckStatus::Admitted,
                NativeSubmitStatus::Accepted,
                ExecutionOutcome::Cancelled,
                None,
                None,
            ),
            ReceiptOutcome::Cancel(Ok(CancelOutcome::Requested)) => (
                TransportAckStatus::Admitted,
                NativeSubmitStatus::Accepted,
                ExecutionOutcome::Pending,
                None,
                None,
            ),
            ReceiptOutcome::Cancel(Ok(CancelOutcome::Indeterminate)) => (
                TransportAckStatus::Admitted,
                NativeSubmitStatus::Unknown,
                ExecutionOutcome::Unknown,
                None,
                Some(
                    CodingAgentError::new(
                        CodingAgentErrorCode::Indeterminate,
                        "cancel outcome is indeterminate pending reconciliation",
                        false,
                    )
                    .with_receipt_id(record.operation_request_id.clone()),
                ),
            ),
            ReceiptOutcome::Exit(Ok(ExitOutcome::Exited)) => (
                TransportAckStatus::Admitted,
                NativeSubmitStatus::Accepted,
                ExecutionOutcome::Succeeded,
                None,
                None,
            ),
            ReceiptOutcome::Exit(Ok(ExitOutcome::Pending)) => (
                TransportAckStatus::Admitted,
                NativeSubmitStatus::Accepted,
                ExecutionOutcome::Pending,
                None,
                None,
            ),
            ReceiptOutcome::Exit(Ok(ExitOutcome::Indeterminate)) => (
                TransportAckStatus::Admitted,
                NativeSubmitStatus::Unknown,
                ExecutionOutcome::Unknown,
                None,
                Some(
                    CodingAgentError::new(
                        CodingAgentErrorCode::Indeterminate,
                        "exit outcome is indeterminate pending reconciliation",
                        false,
                    )
                    .with_receipt_id(record.operation_request_id.clone()),
                ),
            ),
            ReceiptOutcome::PermissionRespond(Ok(outcome)) if outcome.indeterminate => (
                TransportAckStatus::Admitted,
                NativeSubmitStatus::Unknown,
                ExecutionOutcome::Unknown,
                None,
                Some(
                    CodingAgentError::new(
                        CodingAgentErrorCode::Indeterminate,
                        "permission response outcome is indeterminate pending reconciliation",
                        false,
                    )
                    .with_receipt_id(record.operation_request_id.clone()),
                ),
            ),
            ReceiptOutcome::PermissionRespond(Ok(_)) => (
                TransportAckStatus::Admitted,
                NativeSubmitStatus::Accepted,
                ExecutionOutcome::Succeeded,
                None,
                None,
            ),
            ReceiptOutcome::Enter(Err(refusal))
            | ReceiptOutcome::Submit(Err(refusal))
            | ReceiptOutcome::Cancel(Err(refusal))
            | ReceiptOutcome::Exit(Err(refusal))
            | ReceiptOutcome::PermissionRespond(Err(refusal)) => (
                TransportAckStatus::Rejected,
                NativeSubmitStatus::NotSent,
                ExecutionOutcome::Failed,
                None,
                Some(if let Some(detail) = record.refusal_detail.as_ref() {
                    let msg = format!(
                        "{}: {} (remediation: {})",
                        detail.reason,
                        detail.message.as_deref().unwrap_or(&refusal.to_string()),
                        detail.remediation
                    );
                    let mut err = refusal_to_coding_agent_error(*refusal, &msg);
                    err.retryable = detail.retryable;
                    err
                } else {
                    refusal_to_coding_agent_error(*refusal, &refusal.to_string())
                }),
            ),
        };

    let reconciled =
        record.reconciled || !matches!(record.classification, ReceiptClassification::Indeterminate);

    CommandReceipt {
        request_id: record.operation_request_id.clone(),
        idempotency_key: format!(
            "{}:{}:{}",
            record.caller, record.session_instance_id, record.operation_request_id
        ),
        payload_fingerprint: record.payload_sha256.clone(),
        operation: to_wire_operation(record.operation),
        session_ref: to_wire_session_ref(&record.session, Some(&record.session_instance_id)),
        session_instance_id: record.session_instance_id.clone(),
        runtime_generation,
        conversation_ref,
        transport_ack,
        native_submit,
        execution_outcome,
        replayed,
        reconciled,
        recorded_at_ms: record.recorded_at_ms,
        error,
    }
}

fn max_page_bytes_u32() -> u32 {
    u32::try_from(crate::read_pagination::MAX_PAGE_BYTES).unwrap_or(u32::MAX)
}

pub fn rejected_receipt(
    caller: &str,
    operation: CodingAgentOperation,
    envelope: &nession_protocol::contracts::coding_agent::CommandEnvelope,
    session_instance_id: &str,
    runtime_generation: Option<u64>,
    payload_fingerprint: String,
    error: CodingAgentError,
) -> CommandReceipt {
    CommandReceipt {
        request_id: envelope.request_id.clone(),
        idempotency_key: format!("{caller}:{session_instance_id}:{}", envelope.request_id),
        payload_fingerprint,
        operation,
        session_ref: envelope.session_ref.clone(),
        session_instance_id: session_instance_id.to_string(),
        runtime_generation,
        conversation_ref: None,
        transport_ack: TransportAckStatus::Rejected,
        native_submit: NativeSubmitStatus::NotSent,
        execution_outcome: ExecutionOutcome::Failed,
        replayed: false,
        reconciled: true,
        recorded_at_ms: now_ms(),
        error: Some(error),
    }
}

// ── Providers v3 ────────────────────────────────────────────────────────

pub fn to_providers_response_v3(descriptors: Vec<ProviderDescriptor>) -> ProvidersResponseV3 {
    ProvidersResponseV3 {
        contract_version: 3,
        providers: descriptors
            .into_iter()
            .map(|d| ProviderInfoV3 {
                provider_id: d.provider_id,
                display_name: d.display_name,
                description: None,
            })
            .collect(),
    }
}

// ── Canonical Read Model (#5709) -> v3 Wire DTOs ────────────────────────

pub fn to_wire_completeness(c: Completeness) -> SourceCompleteness {
    match c {
        Completeness::Complete => SourceCompleteness::Complete,
        Completeness::Partial => SourceCompleteness::Partial,
        Completeness::Unknown => SourceCompleteness::Unknown,
        Completeness::Pending => SourceCompleteness::Pending,
    }
}

pub fn to_wire_coverage(cov: &Coverage, max_items: u32, max_bytes: u32) -> ConversationCoverage {
    let omitted_hidden_reasoning = cov
        .applied_filters
        .contains(&read_model::ProjectionFilter::HiddenReasoningFiltered);
    let truncated_blocks = u32::from(
        cov.applied_filters
            .contains(&read_model::ProjectionFilter::PayloadBounded),
    );
    ConversationCoverage {
        source_completeness: to_wire_completeness(cov.source_completeness),
        limits: ProjectionLimits {
            max_items,
            max_bytes,
            filtered_count: u32::try_from(cov.filtered_records).unwrap_or(u32::MAX),
            truncated_blocks,
            unreadable_records: u32::try_from(cov.unreadable_records + cov.malformed_records)
                .unwrap_or(u32::MAX),
            omitted_hidden_reasoning,
        },
    }
}

pub fn to_wire_reset_reason(reason: SnapshotResetReason) -> ResetReason {
    match reason {
        SnapshotResetReason::SourceReplaced => ResetReason::SourceReplaced,
        SnapshotResetReason::SourceCompactedOrRewritten => ResetReason::CompactedOrRewritten,
        SnapshotResetReason::CursorOutsideRetainedWindow => ResetReason::CursorExpired,
        SnapshotResetReason::CursorMalformedOrForeign => ResetReason::CursorExpired,
    }
}

pub fn to_wire_retained_boundary(
    boundary: &RetentionBoundary,
    records: &[MessageRecordV3],
    has_older_page: bool,
    has_newer_page: bool,
) -> RetainedBoundary {
    RetainedBoundary {
        earliest_source_order: records.first().map(|r| r.source_order),
        latest_source_order: records.last().map(|r| r.source_order),
        has_older: has_older_page || boundary.older_history_truncated,
        has_newer: has_newer_page || boundary.newer_history_truncated,
        retention_capped: boundary.older_history_truncated || boundary.newer_history_truncated,
    }
}

pub fn from_wire_page_direction(
    direction: Option<nession_protocol::contracts::coding_agent::PageDirection>,
) -> RmPageDirection {
    match direction {
        Some(nession_protocol::contracts::coding_agent::PageDirection::Newer) => {
            RmPageDirection::Forward
        }
        Some(nession_protocol::contracts::coding_agent::PageDirection::Older)
        | Some(nession_protocol::contracts::coding_agent::PageDirection::Latest)
        | None => RmPageDirection::Backward,
    }
}

fn to_wire_payload_bounds(meta: &read_model::PayloadMetadata) -> PayloadBounds {
    let availability = match meta.availability {
        RmPayloadAvailability::Complete => PayloadAvailability::Full,
        RmPayloadAvailability::Truncated => PayloadAvailability::Truncated,
        RmPayloadAvailability::Filtered => PayloadAvailability::Filtered,
        RmPayloadAvailability::Unavailable => {
            if meta.redacted {
                PayloadAvailability::Redacted
            } else {
                PayloadAvailability::Missing
            }
        }
    };
    PayloadBounds {
        original_bytes: meta.original_bytes,
        retained_bytes: meta.returned_bytes,
        truncated: meta.truncated,
        redacted: meta.redacted,
        availability,
    }
}

fn full_payload_bounds(bytes: usize) -> PayloadBounds {
    PayloadBounds {
        original_bytes: Some(bytes as u64),
        retained_bytes: bytes as u64,
        truncated: false,
        redacted: false,
        availability: PayloadAvailability::Full,
    }
}

const MAX_EXPANDED_TOOL_PARAMETERS: usize = 32;
const MAX_TOOL_PARAMETER_PREVIEW_BYTES: usize = 512;

fn is_sensitive_parameter_key(key_lower: &str) -> bool {
    const SENSITIVE_KEYS: &[&str] = &[
        "password",
        "secret",
        "token",
        "api_key",
        "apikey",
        "authorization",
        "credential",
        "private_key",
    ];
    SENSITIVE_KEYS
        .iter()
        .any(|s| key_lower == *s || key_lower.ends_with(&format!("_{s}")))
}

fn classify_string_parameter_kind(key_lower: &str) -> SafeValueKind {
    if matches!(
        key_lower,
        "command" | "commandline" | "command_line" | "cmd"
    ) {
        SafeValueKind::Command
    } else if matches!(
        key_lower,
        "path"
            | "file"
            | "filepath"
            | "file_path"
            | "targetfile"
            | "target_file"
            | "absolutepath"
            | "absolute_path"
            | "cwd"
            | "directory"
            | "dir"
    ) {
        SafeValueKind::Path
    } else {
        SafeValueKind::String
    }
}

fn expand_tool_call_parameters(payload: &read_model::BoundedPayload) -> Vec<SafeParameterEntry> {
    if payload.metadata.format == read_model::PayloadFormat::Json {
        if let Ok(serde_json::Value::Object(map)) =
            serde_json::from_str::<serde_json::Value>(&payload.content)
        {
            if !map.is_empty() {
                let mut entries = Vec::with_capacity(map.len().min(MAX_EXPANDED_TOOL_PARAMETERS));
                for (key, value) in map.iter().take(MAX_EXPANDED_TOOL_PARAMETERS) {
                    let key_lower = key.trim().to_ascii_lowercase();
                    let (raw_val, base_kind) = match value {
                        serde_json::Value::String(s) => {
                            (s.clone(), classify_string_parameter_kind(&key_lower))
                        }
                        serde_json::Value::Number(n) => (n.to_string(), SafeValueKind::Number),
                        serde_json::Value::Bool(b) => (b.to_string(), SafeValueKind::Boolean),
                        serde_json::Value::Array(_) => (
                            serde_json::to_string(value).unwrap_or_default(),
                            SafeValueKind::List,
                        ),
                        serde_json::Value::Object(_) => (
                            serde_json::to_string(value).unwrap_or_default(),
                            SafeValueKind::ObjectSummary,
                        ),
                        serde_json::Value::Null => ("null".to_string(), SafeValueKind::String),
                    };

                    let sensitive_non_empty =
                        is_sensitive_parameter_key(&key_lower) && !raw_val.is_empty();
                    let (value_preview, value_kind, truncated, redacted) = if sensitive_non_empty {
                        (
                            "[REDACTED]".to_string(),
                            SafeValueKind::Redacted,
                            false,
                            true,
                        )
                    } else {
                        let (sanitized, did_redact) = read_model::redact_secrets(&raw_val);
                        let upstream_redacted = sanitized.contains("[REDACTED");
                        let (sliced, cut) = read_model::truncate_utf8_bytes(
                            &sanitized,
                            MAX_TOOL_PARAMETER_PREVIEW_BYTES,
                        );
                        let redacted = did_redact || upstream_redacted;
                        let kind = if redacted {
                            SafeValueKind::Redacted
                        } else {
                            base_kind
                        };
                        (
                            sliced.to_string(),
                            kind,
                            cut || payload.metadata.truncated,
                            redacted,
                        )
                    };

                    entries.push(SafeParameterEntry {
                        key: key.clone(),
                        value_preview,
                        value_kind,
                        truncated,
                        redacted,
                    });
                }
                return entries;
            }
        }
    }

    vec![SafeParameterEntry {
        key: "input".to_string(),
        value_preview: payload.content.clone(),
        value_kind: match payload.metadata.format {
            read_model::PayloadFormat::Json => SafeValueKind::ObjectSummary,
            _ => SafeValueKind::String,
        },
        truncated: payload.metadata.truncated,
        redacted: payload.metadata.redacted,
    }]
}

pub fn to_wire_message_record(record: &MessageRecord) -> MessageRecordV3 {
    let id_provenance = match record.identity_provenance {
        read_model::IdentityProvenance::NativeUid => IdProvenance::NativeStableUid,
        read_model::IdentityProvenance::SyntheticOffset => IdProvenance::DeterministicSourceOffset,
    };
    let role = match record.role {
        read_model::MessageRole::User => MessageRole::User,
        read_model::MessageRole::Assistant => MessageRole::Assistant,
        read_model::MessageRole::System => MessageRole::System,
        read_model::MessageRole::Tool => MessageRole::Tool,
        read_model::MessageRole::Unknown => MessageRole::Unknown,
    };
    let actor = match record.actor {
        read_model::MessageActor::Human => MessageActor::Human,
        read_model::MessageActor::Agent => MessageActor::Agent,
        read_model::MessageActor::System => MessageActor::System,
        read_model::MessageActor::Subagent => MessageActor::Subagent,
        read_model::MessageActor::Unknown => MessageActor::Unknown,
    };
    let turn_ref = record.turn_ref.as_ref().map(|tr| CodingAgentTurnRef {
        turn_id: tr.turn_id.clone(),
        provenance: match tr.provenance {
            read_model::TurnRefProvenance::Native => TurnRefProvenance::Native,
            read_model::TurnRefProvenance::Derived => TurnRefProvenance::Derived,
        },
    });
    let blocks = record
        .blocks
        .iter()
        .map(|block| match block {
            MessageBlock::Text {
                block_id,
                text,
                format,
                payload,
            } => MessageBlockV3::Text {
                block_id: block_id.clone(),
                format: match format {
                    read_model::TextFormat::Plain => TextFormat::Plain,
                    read_model::TextFormat::Markdown => TextFormat::Markdown,
                    read_model::TextFormat::Unknown => TextFormat::Unknown,
                },
                text: text.clone(),
                bounds: to_wire_payload_bounds(payload),
            },
            MessageBlock::ToolCall {
                block_id,
                name,
                call_ref,
                summary,
                input,
                correlation,
                ..
            } => {
                let mut parameters = Vec::new();
                let bounds = if let Some(payload) = input {
                    parameters = expand_tool_call_parameters(payload);
                    to_wire_payload_bounds(&payload.metadata)
                } else if let Some(text) = summary {
                    parameters.push(SafeParameterEntry {
                        key: "summary".to_string(),
                        value_preview: text.clone(),
                        value_kind: SafeValueKind::String,
                        truncated: false,
                        redacted: false,
                    });
                    full_payload_bounds(text.len())
                } else {
                    full_payload_bounds(0)
                };
                MessageBlockV3::ToolCall {
                    block_id: block_id.clone(),
                    call_ref: call_ref.clone(),
                    name: name.clone(),
                    parameters,
                    bounds,
                    native_paired: matches!(correlation, read_model::ToolCorrelation::Paired),
                }
            }
            MessageBlock::ToolResult {
                block_id,
                call_ref,
                output,
                outcome,
                correlation,
                ..
            } => {
                let bounds = output
                    .as_ref()
                    .map(|p| to_wire_payload_bounds(&p.metadata))
                    .unwrap_or_else(|| full_payload_bounds(0));
                MessageBlockV3::ToolResult {
                    block_id: block_id.clone(),
                    call_ref: call_ref.clone(),
                    outcome: match outcome {
                        read_model::ToolOutcome::Success => ToolCallOutcome::Succeeded,
                        read_model::ToolOutcome::Error => ToolCallOutcome::Failed,
                        read_model::ToolOutcome::Unknown => ToolCallOutcome::Unknown,
                    },
                    output_preview: output.as_ref().map(|p| p.content.clone()),
                    bounds,
                    correlation_known: matches!(correlation, read_model::ToolCorrelation::Paired),
                }
            }
            MessageBlock::Attachment {
                block_id,
                attachment_kind,
                native_kind,
                name,
                media_type,
                safe_ref,
                byte_size,
                summary,
            } => MessageBlockV3::Attachment {
                block_id: block_id.clone(),
                attachment_kind: match attachment_kind {
                    read_model::AttachmentKind::File => AttachmentKind::File,
                    read_model::AttachmentKind::Image => AttachmentKind::Image,
                    read_model::AttachmentKind::Context => AttachmentKind::Artifact,
                    read_model::AttachmentKind::Unknown => AttachmentKind::Unknown,
                },
                display_name: name.clone().unwrap_or_else(|| native_kind.clone()),
                safe_ref: safe_ref.clone().unwrap_or_default(),
                mime_type: media_type.clone(),
                byte_size: *byte_size,
                bounds: summary
                    .as_ref()
                    .map(|p| to_wire_payload_bounds(&p.metadata))
                    .unwrap_or_else(|| full_payload_bounds(0)),
            },
            MessageBlock::ReasoningSummary {
                block_id, summary, ..
            } => MessageBlockV3::ReasoningSummary {
                block_id: block_id.clone(),
                summary_text: summary.content.clone(),
                provider_authorized_visible: true,
                bounds: to_wire_payload_bounds(&summary.metadata),
            },
            MessageBlock::RuntimeStatus {
                block_id,
                native_name,
                summary,
                ..
            } => {
                let text = summary.clone().unwrap_or_else(|| native_name.clone());
                let bounds = full_payload_bounds(text.len());
                MessageBlockV3::RuntimeStatus {
                    block_id: block_id.clone(),
                    status_code: native_name.clone(),
                    summary: text,
                    bounds,
                }
            }
            MessageBlock::Unknown {
                block_id,
                native_kind,
                safe_summary,
                source_ref,
            } => MessageBlockV3::Unknown {
                block_id: block_id.clone(),
                native_kind: native_kind.clone(),
                safe_summary: safe_summary.clone(),
                source_ref: source_ref.clone(),
                bounds: full_payload_bounds(safe_summary.as_ref().map_or(0, String::len)),
            },
        })
        .collect();

    MessageRecordV3 {
        message_id: record.message_id.clone(),
        id_provenance,
        revision: record.revision,
        source_order: record.source_order,
        created_at_ms: record.created_at.map(|dt| dt.timestamp_millis()),
        role,
        actor,
        parent_message_id: record.parent_ref.clone(),
        subagent_ref: record.subagent_ref.clone(),
        turn_ref,
        native_item_ref: record.native_item_ref.clone(),
        blocks,
        retracted: false,
    }
}

pub fn to_wire_conversation_summary(
    summary: &read_model::ConversationSummary,
    observed_binding: Option<ObservedBinding>,
) -> ConversationSummaryV3 {
    let model_binding = observed_binding.or_else(|| match &summary.binding {
        read_model::ObservedBinding::Verified {
            session,
            runtime,
            runtime_generation,
        } => Some(ObservedBinding {
            session_ref: to_wire_session_ref(&session.session, Some(&session.session_instance_id)),
            runtime_ref: Some(to_wire_runtime_ref(
                runtime,
                runtime_generation
                    .as_deref()
                    .and_then(|g| g.parse::<u64>().ok())
                    .unwrap_or(1),
            )),
            confidence: BindingConfidence::Authoritative,
            source: BindingSource::ProviderNativeApi,
            observed_at_ms: now_ms(),
        }),
        _ => None,
    });
    ConversationSummaryV3 {
        conversation_ref: to_wire_conversation_ref(&summary.conversation_ref),
        title: summary.title.clone(),
        cwd: summary.cwd.clone(),
        created_at_ms: summary.created_at.map(|dt| dt.timestamp_millis()),
        last_activity_at_ms: summary.last_activity_at.map(|dt| dt.timestamp_millis()),
        last_message_preview: summary.last_message_preview.clone(),
        coverage: to_wire_coverage(
            &summary.coverage,
            u32::from(crate::read_pagination::DEFAULT_HISTORY_PAGE_LIMIT),
            max_page_bytes_u32(),
        ),
        observed_binding: model_binding,
        source_generation: summary.source.source_generation.clone(),
    }
}

pub fn to_conversations_response_v3(
    page: CanonicalHistoryPage,
    live_bindings: &HashMap<String, ObservedBinding>,
) -> ConversationsResponseV3 {
    let source_generation = page
        .items
        .first()
        .map(|item| item.source.source_generation.clone())
        .unwrap_or_else(|| "gen-empty".to_string());
    let mut coverage = ConversationCoverage {
        source_completeness: to_wire_completeness(page.completeness),
        limits: ProjectionLimits {
            max_items: u32::from(crate::read_pagination::MAX_PAGE_ITEMS),
            max_bytes: max_page_bytes_u32(),
            filtered_count: 0,
            truncated_blocks: 0,
            unreadable_records: 0,
            omitted_hidden_reasoning: false,
        },
    };
    for item in &page.items {
        coverage.limits.filtered_count = coverage
            .limits
            .filtered_count
            .saturating_add(u32::try_from(item.coverage.filtered_records).unwrap_or(0));
        coverage.limits.unreadable_records = coverage.limits.unreadable_records.saturating_add(
            u32::try_from(item.coverage.unreadable_records + item.coverage.malformed_records)
                .unwrap_or(0),
        );
    }
    let items = page
        .items
        .iter()
        .map(|item| {
            let binding = live_bindings
                .get(&item.conversation_ref.provider_conversation_id)
                .cloned();
            to_wire_conversation_summary(item, binding)
        })
        .collect();
    ConversationsResponseV3 {
        contract_version: 3,
        items,
        next_cursor: page.next_cursor,
        coverage,
        source_generation,
        reset_reason: page.reset_reason.map(to_wire_reset_reason),
    }
}

pub fn to_messages_response_v3(
    conversation_ref: &CodingAgentConversationRef,
    outcome: CanonicalPageOutcome,
    live_binding: Option<ObservedBinding>,
    revision: u64,
    event_stream: &crate::event_stream::CodingAgentEventStream,
) -> MessagesResponseV3 {
    match outcome {
        CanonicalPageOutcome::Ready { page } => {
            let records: Vec<MessageRecordV3> =
                page.items.iter().map(to_wire_message_record).collect();
            let (epoch, watermark_seq, stream_reset) = event_stream.sync_conversation_snapshot(
                conversation_ref,
                &page.conversation.source.source_generation,
                &records,
                None,
            );
            let boundary = to_wire_retained_boundary(
                &page.boundary,
                &records,
                page.prev_cursor.is_some(),
                page.next_cursor.is_some(),
            );
            let coverage = to_wire_coverage(
                &page.coverage,
                u32::from(crate::read_pagination::MAX_PAGE_ITEMS),
                max_page_bytes_u32(),
            );
            let source_generation = page.conversation.source.source_generation.clone();
            let summary = to_wire_conversation_summary(&page.conversation, live_binding);
            MessagesResponseV3 {
                contract_version: 3,
                snapshot: ConversationSnapshotV3 {
                    conversation: summary,
                    epoch,
                    source_generation,
                    watermark_seq,
                    revision,
                    coverage,
                    records,
                    older_cursor: page.prev_cursor,
                    newer_cursor: page.next_cursor,
                    retained_boundary: boundary,
                    reset_reason: stream_reset,
                },
            }
        }
        CanonicalPageOutcome::ResetRequired {
            reason,
            current_source_generation,
            boundary,
            ..
        } => {
            let wire_reason = to_wire_reset_reason(reason);
            let (epoch, watermark_seq, _) = event_stream.sync_conversation_snapshot(
                conversation_ref,
                &current_source_generation,
                &[],
                Some(wire_reason),
            );
            let summary = ConversationSummaryV3 {
                conversation_ref: conversation_ref.clone(),
                title: None,
                cwd: None,
                created_at_ms: None,
                last_activity_at_ms: None,
                last_message_preview: None,
                coverage: ConversationCoverage {
                    source_completeness: SourceCompleteness::Unknown,
                    limits: ProjectionLimits {
                        max_items: u32::from(crate::read_pagination::MAX_PAGE_ITEMS),
                        max_bytes: max_page_bytes_u32(),
                        filtered_count: 0,
                        truncated_blocks: 0,
                        unreadable_records: 0,
                        omitted_hidden_reasoning: false,
                    },
                },
                observed_binding: live_binding,
                source_generation: current_source_generation.clone(),
            };
            MessagesResponseV3 {
                contract_version: 3,
                snapshot: ConversationSnapshotV3 {
                    conversation: summary,
                    epoch,
                    source_generation: current_source_generation,
                    watermark_seq,
                    revision,
                    coverage: ConversationCoverage {
                        source_completeness: SourceCompleteness::Unknown,
                        limits: ProjectionLimits {
                            max_items: u32::from(crate::read_pagination::MAX_PAGE_ITEMS),
                            max_bytes: max_page_bytes_u32(),
                            filtered_count: 0,
                            truncated_blocks: 0,
                            unreadable_records: 0,
                            omitted_hidden_reasoning: false,
                        },
                    },
                    records: Vec::new(),
                    older_cursor: None,
                    newer_cursor: None,
                    retained_boundary: to_wire_retained_boundary(&boundary, &[], false, false),
                    reset_reason: Some(wire_reason),
                },
            }
        }
    }
}

// ── Runtime Generation & Revision Tracker ───────────────────────────────

struct TrackedRuntime {
    session_instance_id: String,
    runtime_instance_id: String,
    runtime_generation: u64,
    revision: u64,
    state_fingerprint: String,
}

#[derive(Default)]
pub struct RuntimeGenerationTracker {
    entries: Mutex<HashMap<(String, String, String), TrackedRuntime>>,
}

impl RuntimeGenerationTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn observe(
        &self,
        agent_id: &str,
        session: &str,
        provider_id: &str,
        session_instance_id: Option<&str>,
        runtime_instance_id: Option<&str>,
        state_fingerprint: &str,
    ) -> (u64, u64) {
        let Ok(mut map) = self.entries.lock() else {
            return (1, 1);
        };
        let key = (
            agent_id.to_string(),
            session.to_string(),
            provider_id.to_string(),
        );
        let sess_id = session_instance_id.unwrap_or_default();
        let rt_id = runtime_instance_id.unwrap_or_default();
        match map.get_mut(&key) {
            Some(entry) => {
                let identity_changed =
                    entry.session_instance_id != sess_id || entry.runtime_instance_id != rt_id;
                if identity_changed {
                    entry.session_instance_id = sess_id.to_string();
                    entry.runtime_instance_id = rt_id.to_string();
                    entry.runtime_generation = entry.runtime_generation.saturating_add(1);
                    entry.revision = entry.revision.saturating_add(1);
                    entry.state_fingerprint = state_fingerprint.to_string();
                } else if entry.state_fingerprint != state_fingerprint {
                    entry.revision = entry.revision.saturating_add(1);
                    entry.state_fingerprint = state_fingerprint.to_string();
                }
                (entry.runtime_generation, entry.revision)
            }
            None => {
                let gen = if rt_id.is_empty() { 0 } else { 1 };
                let entry = TrackedRuntime {
                    session_instance_id: sess_id.to_string(),
                    runtime_instance_id: rt_id.to_string(),
                    runtime_generation: gen,
                    revision: 1,
                    state_fingerprint: state_fingerprint.to_string(),
                };
                map.insert(key, entry);
                (gen, 1)
            }
        }
    }

    pub fn current_generation(
        &self,
        agent_id: &str,
        session: &str,
        provider_id: &str,
    ) -> Option<u64> {
        let map = self.entries.lock().ok()?;
        let entry = map.get(&(
            agent_id.to_string(),
            session.to_string(),
            provider_id.to_string(),
        ))?;
        (entry.runtime_generation > 0).then_some(entry.runtime_generation)
    }
}

// ── Dynamic Capability Derivation (ZERO version gates!) ─────────────────

pub async fn derive_capabilities(
    provider: &dyn Provider,
    discovery: &Discovery,
    authorized: bool,
    has_indeterminate_barrier: bool,
    active_permission: Option<&PermissionRequest>,
    generation: u64,
    observed_at_ms: i64,
) -> Vec<OperationCapability> {
    let auth = if authorized {
        AuthorizationState::Authorized
    } else {
        AuthorizationState::Forbidden
    };

    let make = |op: CodingAgentOperation,
                readiness: RuntimeReadiness,
                affordance: ProviderAffordance,
                detail: Option<&str>| {
        OperationCapability::derive(
            op,
            readiness,
            auth,
            affordance,
            generation,
            observed_at_ms,
            detail.map(str::to_string),
        )
    };

    let mut caps = Vec::with_capacity(16);

    // Read-only query & stream units depend on authorization, not live process state.
    for q in [
        CodingAgentOperation::Providers,
        CodingAgentOperation::Status,
        CodingAgentOperation::Conversations,
        CodingAgentOperation::Messages,
        CodingAgentOperation::Changes,
        CodingAgentOperation::Permissions,
        CodingAgentOperation::ReceiptLookup,
        CodingAgentOperation::EventsSubscribe,
    ] {
        caps.push(make(
            q,
            RuntimeReadiness::Ready,
            ProviderAffordance::ObservedSupported,
            None,
        ));
    }

    let (base_readiness, obs_opt) = match discovery {
        Discovery::Absent => (RuntimeReadiness::NotRunning, None),
        Discovery::Unknown | Discovery::Ambiguous { .. } => (RuntimeReadiness::Unknown, None),
        Discovery::Present { observation } => {
            if observation.process != ProcessPresence::Running {
                (RuntimeReadiness::NotRunning, Some(observation.as_ref()))
            } else if observation.control_mode == Some(RuntimeControlMode::ObservationOnly) {
                (RuntimeReadiness::ObserveOnly, Some(observation.as_ref()))
            } else if observation.freshness != Freshness::Current {
                (RuntimeReadiness::Unknown, Some(observation.as_ref()))
            } else {
                let r = match observation.activity {
                    RuntimeActivity::Idle => RuntimeReadiness::Ready,
                    RuntimeActivity::Busy => RuntimeReadiness::Busy,
                    RuntimeActivity::Waiting => RuntimeReadiness::WaitingInput,
                    RuntimeActivity::Unknown => RuntimeReadiness::Unknown,
                };
                (r, Some(observation.as_ref()))
            }
        }
    };

    // EnterNew / EnterResume
    for enter_op in [
        CodingAgentOperation::EnterNew,
        CodingAgentOperation::EnterResume,
    ] {
        if has_indeterminate_barrier {
            let mut cap = make(
                enter_op,
                RuntimeReadiness::Ready,
                ProviderAffordance::ObservedSupported,
                Some("unresolved indeterminate receipt requires reconciliation"),
            );
            cap.availability =
                nession_protocol::contracts::coding_agent::CapabilityAvailability::Blocked;
            cap.reason_code = CapabilityReasonCode::PendingIndeterminateReceipt;
            caps.push(cap);
        } else {
            let enter_readiness = match discovery {
                Discovery::Absent => RuntimeReadiness::Ready,
                Discovery::Present { observation } => {
                    if observation.process == ProcessPresence::NotRunning {
                        RuntimeReadiness::Ready
                    } else if observation.activity == RuntimeActivity::Busy {
                        RuntimeReadiness::Busy
                    } else if observation.activity == RuntimeActivity::Waiting {
                        RuntimeReadiness::WaitingInput
                    } else {
                        RuntimeReadiness::Ready
                    }
                }
                Discovery::Unknown | Discovery::Ambiguous { .. } => RuntimeReadiness::Unknown,
            };
            caps.push(make(
                enter_op,
                enter_readiness,
                ProviderAffordance::ObservedSupported,
                None,
            ));
        }
    }

    // SubmitText / Cancel / Exit probe live Provider::control_capability
    async fn probe_affordance(
        provider: &dyn Provider,
        discovery: &Discovery,
        op: RuntimeControlOperation,
        obs: Option<&RuntimeObservation>,
    ) -> (ProviderAffordance, Option<&'static str>) {
        let Some(obs) = obs else {
            return (
                match discovery {
                    Discovery::Absent => ProviderAffordance::ObservedSupported,
                    _ => ProviderAffordance::Unknown,
                },
                None,
            );
        };
        match provider.control_capability(obs, op).await {
            Ok(()) => (ProviderAffordance::ObservedSupported, None),
            Err(Refusal::Unsupported) => (
                ProviderAffordance::ObservedUnsupported,
                Some("provider does not support native control for this runtime"),
            ),
            Err(err) => (
                ProviderAffordance::Unknown,
                Some(match err {
                    Refusal::Unavailable => "provider temporarily unavailable",
                    Refusal::Conflict => "runtime state conflicted during capability probe",
                    _ => "capability probe returned unknown",
                }),
            ),
        }
    }

    // SubmitText
    {
        let (aff, detail) = probe_affordance(
            provider,
            discovery,
            RuntimeControlOperation::Submit,
            obs_opt,
        )
        .await;
        let mut cap = make(
            CodingAgentOperation::SubmitText,
            base_readiness,
            aff,
            detail,
        );
        if base_readiness == RuntimeReadiness::ObserveOnly {
            cap.reason_code = CapabilityReasonCode::ManualObserveOnly;
        } else if has_indeterminate_barrier
            && cap.availability
                == nession_protocol::contracts::coding_agent::CapabilityAvailability::Available
        {
            cap.availability =
                nession_protocol::contracts::coding_agent::CapabilityAvailability::Blocked;
            cap.reason_code = CapabilityReasonCode::PendingIndeterminateReceipt;
            cap.reason_detail =
                Some("unresolved indeterminate receipt requires reconciliation".into());
        } else if base_readiness == RuntimeReadiness::WaitingInput
            && (obs_opt.is_some_and(|o| {
                to_wire_waiting_reason(o.waiting_reason.as_deref(), o.recovery_hint)
                    == Some(WaitingReason::Permission)
            }) || active_permission.is_some_and(|p| {
                matches!(
                    p.outcome,
                    PermissionOutcome::Pending | PermissionOutcome::Unknown
                )
            }))
        {
            cap.reason_code = CapabilityReasonCode::RuntimeWaitingPermission;
        } else if active_permission.is_some_and(|p| {
            matches!(
                p.outcome,
                PermissionOutcome::Pending | PermissionOutcome::Unknown
            )
        }) && cap.availability
            == nession_protocol::contracts::coding_agent::CapabilityAvailability::Available
        {
            cap.availability =
                nession_protocol::contracts::coding_agent::CapabilityAvailability::Blocked;
            cap.reason_code = CapabilityReasonCode::RuntimeWaitingPermission;
            cap.reason_detail = Some(
                if active_permission.is_some_and(|p| p.outcome == PermissionOutcome::Unknown) {
                    "permission decision outcome is unknown; reconcile before submitting".into()
                } else {
                    "waiting for a permission decision".into()
                },
            );
        }
        caps.push(cap);
    }

    // SubmitImage / SubmitFile: honestly unsupported without disabling SubmitText or provider.
    for media_op in [
        CodingAgentOperation::SubmitImage,
        CodingAgentOperation::SubmitFile,
    ] {
        caps.push(make(
            media_op,
            base_readiness,
            ProviderAffordance::ObservedUnsupported,
            Some("structured media/file submission is not yet supported by this runtime"),
        ));
    }

    // Cancel
    {
        let (aff, detail) = probe_affordance(
            provider,
            discovery,
            RuntimeControlOperation::Cancel,
            obs_opt,
        )
        .await;
        let cancel_readiness = match obs_opt {
            Some(obs)
                if obs.process == ProcessPresence::Running
                    && obs.control_mode != Some(RuntimeControlMode::ObservationOnly)
                    && matches!(
                        obs.activity,
                        RuntimeActivity::Busy | RuntimeActivity::Waiting
                    ) =>
            {
                RuntimeReadiness::Ready
            }
            Some(obs)
                if obs.process == ProcessPresence::Running
                    && obs.control_mode != Some(RuntimeControlMode::ObservationOnly)
                    && obs.activity == RuntimeActivity::Idle =>
            {
                RuntimeReadiness::Ready
            }
            _ => base_readiness,
        };
        let mut cap = make(CodingAgentOperation::Cancel, cancel_readiness, aff, detail);
        if base_readiness == RuntimeReadiness::ObserveOnly {
            cap.reason_code = CapabilityReasonCode::ManualObserveOnly;
        } else if obs_opt.is_some_and(|o| {
            o.process == ProcessPresence::Running
                && o.control_mode != Some(RuntimeControlMode::ObservationOnly)
                && o.activity == RuntimeActivity::Idle
        }) && aff == ProviderAffordance::ObservedSupported
        {
            cap.availability =
                nession_protocol::contracts::coding_agent::CapabilityAvailability::Blocked;
            cap.reason_code = CapabilityReasonCode::NoActiveTurn;
            cap.reason_detail = Some("no active turn to cancel".into());
        }
        caps.push(cap);
    }

    // Exit
    {
        let (aff, detail) =
            probe_affordance(provider, discovery, RuntimeControlOperation::Exit, obs_opt).await;
        let exit_readiness = match obs_opt {
            Some(obs)
                if obs.process == ProcessPresence::Running
                    && obs.control_mode != Some(RuntimeControlMode::ObservationOnly)
                    && obs.freshness == Freshness::Current =>
            {
                RuntimeReadiness::Ready
            }
            _ => base_readiness,
        };
        let mut cap = make(CodingAgentOperation::Exit, exit_readiness, aff, detail);
        if base_readiness == RuntimeReadiness::ObserveOnly {
            cap.reason_code = CapabilityReasonCode::ManualObserveOnly;
        }
        caps.push(cap);
    }

    // PermissionRespond
    let perm_cap = match active_permission {
        Some(perm) if perm.outcome == PermissionOutcome::Pending && !perm.read_only_fallback => {
            if base_readiness == RuntimeReadiness::ObserveOnly {
                make(
                    CodingAgentOperation::PermissionRespond,
                    RuntimeReadiness::ObserveOnly,
                    ProviderAffordance::ObservedUnsupported,
                    Some("observe-only runtime: respond directly in the terminal"),
                )
            } else {
                make(
                    CodingAgentOperation::PermissionRespond,
                    RuntimeReadiness::Ready,
                    ProviderAffordance::ObservedSupported,
                    None,
                )
            }
        }
        Some(perm) if perm.outcome == PermissionOutcome::Unknown => {
            let mut cap = make(
                CodingAgentOperation::PermissionRespond,
                RuntimeReadiness::WaitingInput,
                ProviderAffordance::ObservedSupported,
                Some("permission response outcome is unknown; reconcile before retrying"),
            );
            cap.availability =
                nession_protocol::contracts::coding_agent::CapabilityAvailability::Blocked;
            cap.reason_code = CapabilityReasonCode::PendingIndeterminateReceipt;
            cap
        }
        Some(perm) if perm.outcome == PermissionOutcome::Pending && perm.read_only_fallback => {
            make(
                CodingAgentOperation::PermissionRespond,
                RuntimeReadiness::WaitingInput,
                ProviderAffordance::ObservedUnsupported,
                Some(perm.native_detail_summary.as_deref().unwrap_or(
                    "permission prompt is read-only fallback; respond in native terminal",
                )),
            )
        }
        _ => {
            let mut cap = make(
                CodingAgentOperation::PermissionRespond,
                if obs_opt.is_some() {
                    RuntimeReadiness::Ready
                } else {
                    base_readiness
                },
                ProviderAffordance::ObservedSupported,
                Some("no pending remote-answerable permission request"),
            );
            if obs_opt.is_some() {
                cap.availability =
                    nession_protocol::contracts::coding_agent::CapabilityAvailability::Blocked;
                cap.reason_code = CapabilityReasonCode::NoActiveTurn;
            }
            cap
        }
    };
    caps.push(perm_cap);

    caps
}

/// Build one `RuntimeStatusEntryV2` from a provider discovery result.
#[allow(clippy::too_many_arguments)]
pub fn build_status_entry_v2(
    provider_id: &str,
    discovery: &Discovery,
    runtime_generation: u64,
    revision: u64,
    capabilities: Vec<OperationCapability>,
    observed_at_ms: i64,
    session_event_correlation_id: Option<String>,
) -> RuntimeStatusEntryV2 {
    match discovery {
        Discovery::Present { observation } => {
            let waiting_reason = if observation.activity == RuntimeActivity::Waiting {
                to_wire_waiting_reason(
                    observation.waiting_reason.as_deref(),
                    observation.recovery_hint,
                )
            } else {
                None
            };
            RuntimeStatusEntryV2 {
                provider_id: provider_id.to_string(),
                runtime_ref: Some(to_wire_runtime_ref(
                    &observation.runtime_ref,
                    runtime_generation,
                )),
                binding: to_wire_binding_state(observation),
                active_turn: observation
                    .native_turn_ref
                    .as_ref()
                    .map(|t| CodingAgentTurnRef {
                        turn_id: t.clone(),
                        provenance: TurnRefProvenance::Native,
                    }),
                state: to_wire_lifecycle_state(observation.process, observation.activity),
                waiting_reason,
                control_mode: to_wire_control_mode(observation.control_mode),
                control_transport: to_wire_control_transport(observation.control_transport),
                freshness: to_wire_freshness(observation.freshness),
                observed_at_ms: observation.observed_at.timestamp_millis(),
                revision,
                capabilities,
                session_event_correlation_id,
            }
        }
        Discovery::Absent => RuntimeStatusEntryV2 {
            provider_id: provider_id.to_string(),
            runtime_ref: None,
            binding: BindingState::Unbound {
                reason: Some("no running provider process in session".to_string()),
            },
            active_turn: None,
            state: RuntimeLifecycleState::Offline,
            waiting_reason: None,
            control_mode: ControlMode::Unknown,
            control_transport: None,
            freshness: ObservationFreshness::Current,
            observed_at_ms,
            revision,
            capabilities,
            session_event_correlation_id,
        },
        Discovery::Ambiguous { observations } => RuntimeStatusEntryV2 {
            provider_id: provider_id.to_string(),
            runtime_ref: None,
            binding: BindingState::Ambiguous {
                candidate_count: u32::try_from(observations.len()).unwrap_or(u32::MAX),
                reason: "multiple candidate provider processes observed in session".to_string(),
            },
            active_turn: None,
            state: RuntimeLifecycleState::Unknown,
            waiting_reason: None,
            control_mode: ControlMode::Unknown,
            control_transport: None,
            freshness: ObservationFreshness::Unknown,
            observed_at_ms,
            revision,
            capabilities,
            session_event_correlation_id,
        },
        Discovery::Unknown => RuntimeStatusEntryV2 {
            provider_id: provider_id.to_string(),
            runtime_ref: None,
            binding: BindingState::Unbound {
                reason: Some("provider observation unavailable".to_string()),
            },
            active_turn: None,
            state: RuntimeLifecycleState::Unknown,
            waiting_reason: None,
            control_mode: ControlMode::Unknown,
            control_transport: None,
            freshness: ObservationFreshness::Unknown,
            observed_at_ms,
            revision,
            capabilities,
            session_event_correlation_id,
        },
    }
}
