//! Pure deterministic contract state machines and validation guards for
//! Unified Coding Agent Protocol conformance (#5710 SC-02..SC-05).
//!
//! These helpers contain **zero I/O** and depend on no runtime or provider
//! crate. They express the canonical protocol semantics that `#5707` / `#5709`
//! runtime adapters must enforce once converged.

use std::collections::{BTreeMap, HashMap};

use super::capabilities::{
    CapabilityAvailability, CapabilityReasonCode, CodingAgentOperation, OperationCapability,
};
use super::commands::{
    CommandEnvelope, CommandReceipt, ExecutionOutcome, ExitRequestV2, NativeSubmitStatus,
    PermissionRespondRequestV1, PermissionRespondResponseV1, TransportAckStatus,
};
use super::common::{
    BindingState, CodingAgentConversationRef, CodingAgentError, CodingAgentErrorCode,
    CodingAgentRuntimeRef, CodingAgentSessionRef, ControlMode,
};
use super::events::{
    CodingAgentEvent, CodingAgentEventPayload, PermissionOutcome, PermissionRequest,
};
use super::provider_id::CodingAgentProviderId;
use super::queries::ReceiptLookupResponseV1;
use super::read_model::{ConversationSnapshotV3, MessageBlockV3, MessageRecordV3, ResetReason};

// ── SC-02: Command Envelope, Binding & Capability Validation ────────────

/// Live runtime target context checked fail-closed against a command envelope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeTargetContext<'a> {
    pub agent_id: &'a str,
    pub session_ref: &'a CodingAgentSessionRef,
    pub session_instance_id: &'a str,
    pub runtime_ref: Option<&'a CodingAgentRuntimeRef>,
    pub binding: &'a BindingState,
    pub control_mode: ControlMode,
    pub revision: u64,
    pub active_turn_ref: Option<&'a str>,
    pub authorized: bool,
}

/// Validates a command envelope against authorization, exact binding, revision,
/// control mode, and dynamic current-action-availability capability.
///
/// Never silently falls back to PTY writes for `ManualObserveOnly` runtimes
/// and never disables a provider when a single operation is `Unsupported`.
pub fn validate_command_envelope(
    envelope: &CommandEnvelope,
    target: &RuntimeTargetContext<'_>,
    capability: &OperationCapability,
) -> Result<(), CodingAgentError> {
    if envelope.request_id.trim().is_empty()
        || envelope.session_ref.agent_id.trim().is_empty()
        || envelope.session_ref.session.trim().is_empty()
        || envelope.expected_session_instance_id.trim().is_empty()
    {
        return Err(CodingAgentError::new(
            CodingAgentErrorCode::InvalidInput,
            "command envelope contains an empty required identity field",
            false,
        ));
    }

    if !target.authorized {
        return Err(CodingAgentError::new(
            CodingAgentErrorCode::Forbidden,
            "actor is not authorized for this coding-agent operation",
            false,
        ));
    }

    if envelope.session_ref.agent_id != target.agent_id
        || envelope.session_ref.agent_id != target.session_ref.agent_id
        || envelope.session_ref.session != target.session_ref.session
    {
        return Err(CodingAgentError::new(
            CodingAgentErrorCode::StaleBinding,
            "command session_ref does not match target Session",
            false,
        ));
    }

    if envelope.expected_session_instance_id != target.session_instance_id {
        return Err(CodingAgentError::new(
            CodingAgentErrorCode::StaleBinding,
            "expected_session_instance_id does not match current Session incarnation",
            false,
        ));
    }

    if let Some(expected_gen) = envelope.expected_runtime_generation {
        let Some(rt) = target.runtime_ref else {
            return Err(CodingAgentError::new(
                CodingAgentErrorCode::StaleBinding,
                "runtime is no longer present for expected_runtime_generation",
                false,
            ));
        };
        if rt.runtime_generation != expected_gen || rt.provider_id != envelope.provider_id.as_str()
        {
            return Err(CodingAgentError::new(
                CodingAgentErrorCode::StaleBinding,
                "expected_runtime_generation or provider_id does not match live runtime",
                false,
            ));
        }
    }

    if let Some(expected_rev) = envelope.expected_revision {
        if expected_rev != target.revision {
            return Err(CodingAgentError::new(
                CodingAgentErrorCode::Conflict,
                "expected_revision does not match current observed revision",
                false,
            )
            .with_revisions(expected_rev, target.revision));
        }
    }

    if let Some(expected_conv) = &envelope.expected_conversation_ref {
        match target.binding {
            BindingState::Verified {
                conversation_ref,
                confidence,
                ..
            } if confidence.is_verified_grade() && conversation_ref == expected_conv => {}
            _ => {
                return Err(CodingAgentError::new(
                    CodingAgentErrorCode::StaleBinding,
                    "expected_conversation_ref does not match verified binding",
                    false,
                ));
            }
        }
    }

    if let Some(expected_turn) = &envelope.expected_turn_ref {
        if target.active_turn_ref != Some(expected_turn.as_str()) {
            return Err(CodingAgentError::new(
                CodingAgentErrorCode::Conflict,
                "expected_turn_ref does not match the active turn",
                false,
            ));
        }
    }

    // Manual observe-only runtimes never accept mutating native commands and
    // must never silently fall back to PTY writes.
    if target.control_mode == ControlMode::ManualObserveOnly
        && matches!(
            envelope.operation,
            CodingAgentOperation::SubmitText
                | CodingAgentOperation::SubmitImage
                | CodingAgentOperation::SubmitFile
                | CodingAgentOperation::Cancel
                | CodingAgentOperation::Exit
                | CodingAgentOperation::PermissionRespond
        )
    {
        return Err(CodingAgentError::new(
            CodingAgentErrorCode::Unsupported,
            "manual observe-only runtime does not allow native control or PTY fallback",
            false,
        ));
    }

    match capability.availability {
        CapabilityAvailability::Available => Ok(()),
        CapabilityAvailability::Blocked => Err(map_blocked_capability(capability)),
        CapabilityAvailability::Unknown => Err(CodingAgentError::new(
            CodingAgentErrorCode::Unsupported,
            "operation availability is unknown; fail closed without guaranteeing support",
            true,
        )),
    }
}

/// Validates that `agent.coding-agent.exit` preserves the Session shell.
pub fn validate_exit_request(request: &ExitRequestV2) -> Result<(), CodingAgentError> {
    if !request.preserve_session {
        return Err(CodingAgentError::new(
            CodingAgentErrorCode::InvalidInput,
            "exit exits native control only and must preserve the owning Session",
            false,
        ));
    }
    Ok(())
}

fn map_blocked_capability(capability: &OperationCapability) -> CodingAgentError {
    let (code, retryable) = match capability.reason_code {
        CapabilityReasonCode::ProviderAffordanceUnsupported
        | CapabilityReasonCode::ManualObserveOnly => (CodingAgentErrorCode::Unsupported, false),
        CapabilityReasonCode::NotAuthorized | CapabilityReasonCode::ControlLeaseRequired => {
            (CodingAgentErrorCode::Forbidden, false)
        }
        CapabilityReasonCode::Disconnected | CapabilityReasonCode::RuntimeNotRunning => {
            (CodingAgentErrorCode::Unavailable, true)
        }
        CapabilityReasonCode::PendingIndeterminateReceipt => {
            (CodingAgentErrorCode::Indeterminate, false)
        }
        CapabilityReasonCode::BindingUnverified | CapabilityReasonCode::BindingStale => {
            (CodingAgentErrorCode::StaleBinding, false)
        }
        CapabilityReasonCode::RuntimeBusy
        | CapabilityReasonCode::RuntimeWaitingPermission
        | CapabilityReasonCode::NoActiveTurn => (CodingAgentErrorCode::Conflict, true),
        CapabilityReasonCode::ProviderAffordanceUnknown
        | CapabilityReasonCode::Unknown
        | CapabilityReasonCode::Ready => (CodingAgentErrorCode::Unsupported, true),
    };
    CodingAgentError::new(
        code,
        capability
            .reason_detail
            .clone()
            .unwrap_or_else(|| "operation is currently blocked".to_string()),
        retryable,
    )
}

// ── SC-03: Idempotency Receipt Ledger Contract ──────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ReceiptKey {
    actor: String,
    operation: CodingAgentOperation,
    request_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ScopeBarrierKey {
    agent_id: String,
    session: String,
    session_instance_id: String,
    provider_id: CodingAgentProviderId,
}

/// Outcome of admitting a command against the receipt ledger contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReceiptAdmission {
    ExecuteNew { receipt: CommandReceipt },
    Replay { receipt: CommandReceipt },
}

/// Pure in-memory contract model of durable receipt replay, payload
/// fingerprint conflict detection, and indeterminate reconciliation barriers.
#[derive(Debug, Default)]
pub struct ReceiptLedgerContract {
    entries: HashMap<ReceiptKey, CommandReceipt>,
    unresolved_barriers: HashMap<ScopeBarrierKey, String>,
}

impl ReceiptLedgerContract {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn admit_or_replay(
        &mut self,
        actor: &str,
        envelope: &CommandEnvelope,
        payload_fingerprint: &str,
        now_ms: i64,
    ) -> Result<ReceiptAdmission, CodingAgentError> {
        let key = ReceiptKey {
            actor: actor.to_string(),
            operation: envelope.operation,
            request_id: envelope.request_id.clone(),
        };
        if let Some(existing) = self.entries.get(&key) {
            if existing.payload_fingerprint == payload_fingerprint {
                let mut replayed = existing.clone();
                replayed.replayed = true;
                return Ok(ReceiptAdmission::Replay { receipt: replayed });
            }
            return Err(CodingAgentError::new(
                CodingAgentErrorCode::Conflict,
                "request_id was already used with a different payload fingerprint",
                false,
            )
            .with_receipt_id(existing.request_id.clone()));
        }

        let barrier_key = ScopeBarrierKey {
            agent_id: envelope.session_ref.agent_id.clone(),
            session: envelope.session_ref.session.clone(),
            session_instance_id: envelope.expected_session_instance_id.clone(),
            provider_id: envelope.provider_id,
        };
        if let Some(blocking_id) = self.unresolved_barriers.get(&barrier_key) {
            return Err(CodingAgentError::new(
                CodingAgentErrorCode::Indeterminate,
                "an earlier indeterminate command requires receipt readback reconciliation",
                false,
            )
            .with_receipt_id(blocking_id.clone()));
        }

        let receipt = CommandReceipt {
            request_id: envelope.request_id.clone(),
            idempotency_key: format!(
                "{}:{}:{}",
                actor, envelope.expected_session_instance_id, envelope.request_id
            ),
            payload_fingerprint: payload_fingerprint.to_string(),
            operation: envelope.operation,
            session_ref: envelope.session_ref.clone(),
            session_instance_id: envelope.expected_session_instance_id.clone(),
            runtime_generation: envelope.expected_runtime_generation,
            conversation_ref: envelope.expected_conversation_ref.clone(),
            transport_ack: TransportAckStatus::Admitted,
            native_submit: NativeSubmitStatus::NotSent,
            execution_outcome: ExecutionOutcome::Pending,
            replayed: false,
            reconciled: false,
            recorded_at_ms: now_ms,
            error: None,
        };
        self.entries.insert(key, receipt.clone());
        Ok(ReceiptAdmission::ExecuteNew { receipt })
    }

    pub fn record_outcome(
        &mut self,
        actor: &str,
        envelope: &CommandEnvelope,
        native_submit: NativeSubmitStatus,
        execution_outcome: ExecutionOutcome,
        error: Option<CodingAgentError>,
        now_ms: i64,
    ) -> Result<CommandReceipt, CodingAgentError> {
        let key = ReceiptKey {
            actor: actor.to_string(),
            operation: envelope.operation,
            request_id: envelope.request_id.clone(),
        };
        let entry = self.entries.get_mut(&key).ok_or_else(|| {
            CodingAgentError::new(
                CodingAgentErrorCode::NotFound,
                "no admitted receipt found for command",
                false,
            )
        })?;
        entry.native_submit = native_submit;
        entry.execution_outcome = execution_outcome;
        entry.error = error;
        entry.recorded_at_ms = now_ms;
        let barrier_key = ScopeBarrierKey {
            agent_id: envelope.session_ref.agent_id.clone(),
            session: envelope.session_ref.session.clone(),
            session_instance_id: envelope.expected_session_instance_id.clone(),
            provider_id: envelope.provider_id,
        };
        if execution_outcome == ExecutionOutcome::Unknown {
            entry.reconciled = false;
            self.unresolved_barriers
                .insert(barrier_key, entry.request_id.clone());
        } else {
            entry.reconciled = true;
            if self.unresolved_barriers.get(&barrier_key) == Some(&entry.request_id) {
                self.unresolved_barriers.remove(&barrier_key);
            }
        }
        Ok(entry.clone())
    }

    pub fn lookup(
        &self,
        actor: &str,
        session_ref: &CodingAgentSessionRef,
        request_id: &str,
        operation: Option<CodingAgentOperation>,
        payload_fingerprint: Option<&str>,
    ) -> ReceiptLookupResponseV1 {
        let found = self.entries.iter().find(|(k, v)| {
            k.actor == actor
                && k.request_id == request_id
                && v.session_ref.agent_id == session_ref.agent_id
                && v.session_ref.session == session_ref.session
                && operation.is_none_or(|op| k.operation == op)
        });
        let Some((_, receipt)) = found else {
            return ReceiptLookupResponseV1 {
                contract_version: 1,
                found: false,
                receipt: None,
                fingerprint_matched: None,
                error: None,
            };
        };
        let fp_match = payload_fingerprint.map(|fp| fp == receipt.payload_fingerprint);
        let error = if fp_match == Some(false) {
            Some(
                CodingAgentError::new(
                    CodingAgentErrorCode::Conflict,
                    "payload_fingerprint does not match stored receipt",
                    false,
                )
                .with_receipt_id(receipt.request_id.clone()),
            )
        } else {
            None
        };
        ReceiptLookupResponseV1 {
            contract_version: 1,
            found: true,
            receipt: Some(receipt.clone()),
            fingerprint_matched: fp_match,
            error,
        }
    }
}

// ── SC-04: Snapshot + Delta Replay Stream Reducer ───────────────────────

/// Result of feeding one sequenced event into [`ConversationStreamReducer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventApplyOutcome {
    Applied,
    IgnoredDuplicate,
    IgnoredStaleEpoch,
    GapDetected {
        expected_seq: u64,
        received_seq: u64,
    },
    DeltaMismatch {
        message_id: String,
        block_id: String,
    },
    ResetRequired {
        reason: ResetReason,
    },
}

/// Deterministic, idempotent reducer over a [`ConversationSnapshotV3`] plus
/// sequenced [`CodingAgentEvent`] deltas.
#[derive(Debug, Clone)]
pub struct ConversationStreamReducer {
    pub epoch: String,
    pub watermark_seq: u64,
    pub records: BTreeMap<String, MessageRecordV3>,
    pub order: Vec<String>,
    pub permissions: BTreeMap<String, PermissionRequest>,
    pub capabilities: BTreeMap<CodingAgentOperation, OperationCapability>,
    pub binding: Option<BindingState>,
    pub reset_reason: Option<ResetReason>,
}

impl ConversationStreamReducer {
    #[must_use]
    pub fn from_snapshot(snapshot: ConversationSnapshotV3) -> Self {
        let mut records = BTreeMap::new();
        let mut order = Vec::with_capacity(snapshot.records.len());
        for record in snapshot.records {
            order.push(record.message_id.clone());
            records.insert(record.message_id.clone(), record);
        }
        Self {
            epoch: snapshot.epoch,
            watermark_seq: snapshot.watermark_seq,
            records,
            order,
            permissions: BTreeMap::new(),
            capabilities: BTreeMap::new(),
            binding: None,
            reset_reason: snapshot.reset_reason,
        }
    }

    pub fn apply_event(&mut self, event: CodingAgentEvent) -> EventApplyOutcome {
        if event.epoch != self.epoch {
            return EventApplyOutcome::IgnoredStaleEpoch;
        }
        if event.seq <= self.watermark_seq {
            return EventApplyOutcome::IgnoredDuplicate;
        }
        if event.seq > self.watermark_seq + 1 {
            return EventApplyOutcome::GapDetected {
                expected_seq: self.watermark_seq + 1,
                received_seq: event.seq,
            };
        }

        match event.payload {
            CodingAgentEventPayload::StreamReset {
                new_epoch,
                new_watermark_seq,
                reason,
                requires_fresh_snapshot,
            } => {
                self.epoch = new_epoch;
                self.watermark_seq = new_watermark_seq;
                self.reset_reason = Some(reason);
                if requires_fresh_snapshot {
                    self.records.clear();
                    self.order.clear();
                }
                EventApplyOutcome::ResetRequired { reason }
            }
            CodingAgentEventPayload::RecordUpsert { record } => {
                if let Some(existing) = self.records.get(&record.message_id) {
                    if record.revision <= existing.revision {
                        self.watermark_seq = event.seq;
                        return EventApplyOutcome::IgnoredDuplicate;
                    }
                    self.records.insert(record.message_id.clone(), record);
                } else {
                    self.order.push(record.message_id.clone());
                    self.records.insert(record.message_id.clone(), record);
                }
                self.watermark_seq = event.seq;
                EventApplyOutcome::Applied
            }
            CodingAgentEventPayload::RecordRetract {
                message_id,
                revision,
                ..
            } => {
                if let Some(existing) = self.records.get_mut(&message_id) {
                    if revision > existing.revision {
                        existing.retracted = true;
                        existing.revision = revision;
                    }
                }
                self.watermark_seq = event.seq;
                EventApplyOutcome::Applied
            }
            CodingAgentEventPayload::ContentDelta {
                message_id,
                block_id,
                base_revision,
                new_revision,
                byte_offset,
                text_delta,
            } => {
                let Some(record) = self.records.get_mut(&message_id) else {
                    return EventApplyOutcome::DeltaMismatch {
                        message_id,
                        block_id,
                    };
                };
                if record.revision != base_revision || new_revision <= base_revision {
                    return EventApplyOutcome::DeltaMismatch {
                        message_id,
                        block_id,
                    };
                }
                let Some(MessageBlockV3::Text { text, bounds, .. }) = record
                    .blocks
                    .iter_mut()
                    .find(|b| matches!(b, MessageBlockV3::Text { block_id: id, .. } if id == &block_id))
                else {
                    return EventApplyOutcome::DeltaMismatch {
                        message_id,
                        block_id,
                    };
                };
                if text.len() as u64 != byte_offset {
                    return EventApplyOutcome::DeltaMismatch {
                        message_id,
                        block_id,
                    };
                }
                text.push_str(&text_delta);
                bounds.retained_bytes = text.len() as u64;
                record.revision = new_revision;
                self.watermark_seq = event.seq;
                EventApplyOutcome::Applied
            }
            CodingAgentEventPayload::PermissionRequested { permission } => {
                self.permissions
                    .insert(permission.permission_ref.clone(), *permission);
                self.watermark_seq = event.seq;
                EventApplyOutcome::Applied
            }
            CodingAgentEventPayload::PermissionResolved {
                permission_ref,
                revision,
                outcome,
                resolved_choice_id,
                winner_request_id,
            } => {
                if let Some(perm) = self.permissions.get_mut(&permission_ref) {
                    if revision >= perm.revision {
                        perm.revision = revision;
                        perm.outcome = outcome;
                        perm.resolved_choice_id = resolved_choice_id;
                        perm.winner_request_id = winner_request_id;
                    }
                }
                self.watermark_seq = event.seq;
                EventApplyOutcome::Applied
            }
            CodingAgentEventPayload::CapabilityChanged { capabilities, .. } => {
                for cap in capabilities {
                    self.capabilities.insert(cap.operation, cap);
                }
                self.watermark_seq = event.seq;
                EventApplyOutcome::Applied
            }
            CodingAgentEventPayload::BindingChanged { binding, .. } => {
                self.binding = Some(binding);
                self.watermark_seq = event.seq;
                EventApplyOutcome::Applied
            }
            CodingAgentEventPayload::TurnActivity { .. } => {
                self.watermark_seq = event.seq;
                EventApplyOutcome::Applied
            }
        }
    }
}

// ── SC-05: Atomic First-Valid-Decision Permission Arbiter ───────────────

/// Deterministic arbiter enforcing atomic single-winner permission approval.
#[derive(Debug, Default)]
pub struct PermissionArbiter {
    requests: BTreeMap<String, PermissionRequest>,
}

impl PermissionArbiter {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, request: PermissionRequest) {
        self.requests
            .insert(request.permission_ref.clone(), request);
    }

    #[must_use]
    pub fn get(&self, permission_ref: &str) -> Option<&PermissionRequest> {
        self.requests.get(permission_ref)
    }

    pub fn respond(
        &mut self,
        actor: &str,
        authorized: bool,
        req: &PermissionRespondRequestV1,
        now_ms: i64,
    ) -> PermissionRespondResponseV1 {
        let reject = |code: CodingAgentErrorCode,
                      msg: &str,
                      perm: Option<PermissionRequest>,
                      already_resolved: bool| {
            let error = CodingAgentError::new(code, msg, false);
            PermissionRespondResponseV1 {
                contract_version: 1,
                receipt: CommandReceipt {
                    request_id: req.envelope.request_id.clone(),
                    idempotency_key: format!("{actor}:{}", req.envelope.request_id),
                    payload_fingerprint: format!("{}:{}", req.permission_ref, req.choice_id),
                    operation: CodingAgentOperation::PermissionRespond,
                    session_ref: req.envelope.session_ref.clone(),
                    session_instance_id: req.envelope.expected_session_instance_id.clone(),
                    runtime_generation: req.envelope.expected_runtime_generation,
                    conversation_ref: req.envelope.expected_conversation_ref.clone(),
                    transport_ack: TransportAckStatus::Rejected,
                    native_submit: NativeSubmitStatus::NotSent,
                    execution_outcome: ExecutionOutcome::Failed,
                    replayed: false,
                    reconciled: true,
                    recorded_at_ms: now_ms,
                    error: Some(error.clone()),
                },
                permission: perm,
                already_resolved,
                error: Some(error),
            }
        };

        if !authorized {
            return reject(
                CodingAgentErrorCode::Forbidden,
                "actor is not authorized to respond to permission requests",
                None,
                false,
            );
        }

        let Some(perm) = self.requests.get_mut(&req.permission_ref) else {
            return reject(
                CodingAgentErrorCode::NotFound,
                "permission_ref not found",
                None,
                false,
            );
        };

        if perm.session_ref.agent_id != req.envelope.session_ref.agent_id
            || perm.session_ref.session != req.envelope.session_ref.session
            || perm.session_instance_id != req.envelope.expected_session_instance_id
            || req
                .envelope
                .expected_runtime_generation
                .is_some_and(|g| g != perm.runtime_generation)
            || req.envelope.expected_conversation_ref.as_ref().is_some_and(
                |c: &CodingAgentConversationRef| perm.conversation_ref.as_ref() != Some(c),
            )
        {
            let snapshot = perm.clone();
            return reject(
                CodingAgentErrorCode::StaleBinding,
                "permission response does not match live Session/runtime/conversation binding",
                Some(snapshot),
                false,
            );
        }

        if perm.read_only_fallback {
            let snapshot = perm.clone();
            return reject(
                CodingAgentErrorCode::Unsupported,
                "permission request is read-only fallback and cannot be answered remotely",
                Some(snapshot),
                false,
            );
        }

        if perm.outcome == PermissionOutcome::Resolved {
            let is_winner_replay = perm.winner_request_id.as_deref()
                == Some(req.envelope.request_id.as_str())
                && perm.resolved_choice_id.as_deref() == Some(req.choice_id.as_str());
            let snapshot = perm.clone();
            if is_winner_replay {
                return PermissionRespondResponseV1 {
                    contract_version: 1,
                    receipt: CommandReceipt {
                        request_id: req.envelope.request_id.clone(),
                        idempotency_key: format!("{actor}:{}", req.envelope.request_id),
                        payload_fingerprint: format!("{}:{}", req.permission_ref, req.choice_id),
                        operation: CodingAgentOperation::PermissionRespond,
                        session_ref: req.envelope.session_ref.clone(),
                        session_instance_id: req.envelope.expected_session_instance_id.clone(),
                        runtime_generation: req.envelope.expected_runtime_generation,
                        conversation_ref: req.envelope.expected_conversation_ref.clone(),
                        transport_ack: TransportAckStatus::Admitted,
                        native_submit: NativeSubmitStatus::Accepted,
                        execution_outcome: ExecutionOutcome::Succeeded,
                        replayed: true,
                        reconciled: true,
                        recorded_at_ms: now_ms,
                        error: None,
                    },
                    permission: Some(snapshot),
                    already_resolved: true,
                    error: None,
                };
            }
            return reject(
                CodingAgentErrorCode::Conflict,
                "permission request already resolved by another decision",
                Some(snapshot),
                true,
            );
        }

        if perm.expires_at_ms.is_some_and(|exp| now_ms >= exp) {
            perm.outcome = PermissionOutcome::Expired;
            let snapshot = perm.clone();
            return reject(
                CodingAgentErrorCode::Expired,
                "permission request has expired",
                Some(snapshot),
                false,
            );
        }

        if req
            .envelope
            .expected_revision
            .is_some_and(|rev| rev != perm.revision)
        {
            let snapshot = perm.clone();
            return reject(
                CodingAgentErrorCode::Conflict,
                "permission request revision mismatch",
                Some(snapshot),
                false,
            );
        }

        if !perm.choices.iter().any(|c| c.choice_id == req.choice_id) {
            let snapshot = perm.clone();
            return reject(
                CodingAgentErrorCode::InvalidInput,
                "choice_id is not one of the provider-supported choices",
                Some(snapshot),
                false,
            );
        }

        perm.outcome = PermissionOutcome::Resolved;
        perm.resolved_choice_id = Some(req.choice_id.clone());
        perm.winner_request_id = Some(req.envelope.request_id.clone());
        perm.revision += 1;
        let snapshot = perm.clone();

        PermissionRespondResponseV1 {
            contract_version: 1,
            receipt: CommandReceipt {
                request_id: req.envelope.request_id.clone(),
                idempotency_key: format!("{actor}:{}", req.envelope.request_id),
                payload_fingerprint: format!("{}:{}", req.permission_ref, req.choice_id),
                operation: CodingAgentOperation::PermissionRespond,
                session_ref: req.envelope.session_ref.clone(),
                session_instance_id: req.envelope.expected_session_instance_id.clone(),
                runtime_generation: req.envelope.expected_runtime_generation,
                conversation_ref: req.envelope.expected_conversation_ref.clone(),
                transport_ack: TransportAckStatus::Admitted,
                native_submit: NativeSubmitStatus::Accepted,
                execution_outcome: ExecutionOutcome::Succeeded,
                replayed: false,
                reconciled: true,
                recorded_at_ms: now_ms,
                error: None,
            },
            permission: Some(snapshot),
            already_resolved: false,
            error: None,
        }
    }
}
