//! Unified Coding Agent Protocol v2/v3/v1 runtime methods on
//! [`CodingAgentService`] (#5720).

use std::collections::{BTreeSet, HashMap};

use nession_protocol::contracts::coding_agent::{
    validate_command_envelope, validate_exit_request, BindingState, CancelRequestV2,
    CancelResponseV2, ChangesRequestV1, ChangesResponseV1, CodingAgentError, CodingAgentErrorCode,
    CodingAgentEventPayload, CodingAgentOperation, CodingAgentTurnRef, CommandEnvelope,
    ConversationsRequestV3, ConversationsResponseV3, EnterModeV2, EnterRequestV2, EnterResponseV2,
    EventSubscriptionScope, EventsSubscribeRequestV1, EventsSubscribeResponseV1, ExitRequestV2,
    ExitResponseV2, MessagesRequestV3, MessagesResponseV3, ObservedBinding, OperationCapability,
    PermissionArbiter, PermissionOutcome, PermissionRequest, PermissionRespondRequestV1,
    PermissionRespondResponseV1, PermissionsRequestV1, PermissionsResponseV1, ProvidersResponseV3,
    ReceiptLookupRequestV1, ReceiptLookupResponseV1, RuntimeTargetContext, StatusResponseV2,
    SubmitContentBlock, SubmitRequestV2, SubmitResponseV2, TurnRefProvenance, WaitingReason,
};

use crate::event_stream::{conversation_scope, session_scope};
use crate::read_pagination::{CanonicalHistoryQuery, CanonicalMessageQuery};
use crate::replay::{
    payload_sha256_hex, Admission, AttemptContext, PermissionDecisionOutcome, ReceiptOperation,
    ReceiptOutcome,
};
use crate::unified::{
    build_status_entry_v2, derive_capabilities, from_wire_control_transport,
    from_wire_conversation_ref, from_wire_operation, from_wire_page_direction, now_ms,
    receipt_record_to_command_receipt, refusal_to_coding_agent_error, rejected_receipt,
    to_conversations_response_v3, to_messages_response_v3, to_providers_response_v3,
    to_wire_binding_state, to_wire_control_mode, to_wire_control_transport,
    to_wire_conversation_ref, to_wire_runtime_ref, to_wire_session_ref, to_wire_waiting_reason,
};
use crate::{
    CancelOutcome, CancelTarget, CodingAgentService, Discovery, EnterMode, EnterOutcome,
    EnterTarget, ExitOutcome, GuardedRuntime, HistoryScope, MutationAuthority, ProcessPresence,
    RecoveryHint, Refusal, RuntimeActivity, RuntimeObservation, RuntimeRef, SessionRef,
    SubmitOutcome,
};

impl CodingAgentService {
    pub fn providers_v3(&self, agent_id: &str) -> Result<ProvidersResponseV3, Refusal> {
        Ok(to_providers_response_v3(self.providers(agent_id)?))
    }

    /// Register a structured provider-native permission request and publish
    /// `PermissionRequested` on the owning Session (and Conversation) scopes.
    pub fn register_permission(&self, req: PermissionRequest) -> Result<(), Refusal> {
        let session_ref = req.session_ref.clone();
        let conv_ref = req.conversation_ref.clone();
        let provider_id = req.provider_id.clone();
        {
            let mut state = self.permissions.lock().map_err(|_| Refusal::BackendError)?;
            state.revision = state.revision.saturating_add(1);
            state.refs.insert(req.permission_ref.clone());
            state.arbiter.insert(req.clone());
        }
        let s_scope = session_scope(
            &session_ref.agent_id,
            &session_ref.session,
            Some(&provider_id),
        );
        self.event_stream.publish(
            &s_scope,
            None,
            CodingAgentEventPayload::PermissionRequested {
                permission: Box::new(req.clone()),
            },
        );
        if let Some(conv) = conv_ref {
            self.event_stream.publish(
                &conversation_scope(conv),
                None,
                CodingAgentEventPayload::PermissionRequested {
                    permission: Box::new(req),
                },
            );
        }
        Ok(())
    }

    fn sync_permission_fallback(
        &self,
        session: &SessionRef,
        session_instance_id: &str,
        provider_id: &str,
        runtime_generation: u64,
        discovery: &Discovery,
        now: i64,
    ) -> Option<PermissionRequest> {
        let waiting_permission = matches!(
            discovery,
            Discovery::Present { observation }
                if observation.process == ProcessPresence::Running
                    && observation.activity == RuntimeActivity::Waiting
                    && (observation.recovery_hint == Some(RecoveryHint::ResolvePermission)
                        || to_wire_waiting_reason(
                            observation.waiting_reason.as_deref(),
                            observation.recovery_hint,
                        ) == Some(WaitingReason::Permission))
        );
        let fallback_ref = format!(
            "fallback:{}:{provider_id}:{runtime_generation}",
            session.session
        );
        let mut state = self.permissions.lock().ok()?;
        let existing_structured = state
            .list_for_session(&session.agent_id, &session.session, false)
            .into_iter()
            .find(|p| {
                p.provider_id == provider_id
                    && p.runtime_generation == runtime_generation
                    && !p.read_only_fallback
                    && p.outcome == PermissionOutcome::Pending
            })
            .cloned();
        if let Some(structured) = existing_structured {
            return Some(structured);
        }
        if waiting_permission {
            if let Some(existing) = state
                .list_for_session(&session.agent_id, &session.session, false)
                .into_iter()
                .find(|p| p.permission_ref == fallback_ref)
                .cloned()
            {
                return Some(existing);
            }
            let detail = match discovery {
                Discovery::Present { observation } => {
                    observation.waiting_reason.clone().unwrap_or_else(|| {
                        "provider is waiting for permission approval in native terminal".to_string()
                    })
                }
                _ => "provider is waiting for permission approval in native terminal".to_string(),
            };
            let req =
                PermissionRequest {
                    permission_ref: fallback_ref,
                    session_ref: to_wire_session_ref(session, Some(session_instance_id)),
                    session_instance_id: session_instance_id.to_string(),
                    runtime_generation,
                    conversation_ref: match discovery {
                        Discovery::Present { observation } => match &observation.binding {
                            crate::Binding::Verified { conversation_ref } => {
                                Some(to_wire_conversation_ref(conversation_ref))
                            }
                            _ => None,
                        },
                        _ => None,
                    },
                    turn_ref: match discovery {
                        Discovery::Present { observation } => observation
                            .native_turn_ref
                            .as_ref()
                            .map(|t| CodingAgentTurnRef {
                                turn_id: t.clone(),
                                provenance: TurnRefProvenance::Native,
                            }),
                        _ => None,
                    },
                    provider_id: provider_id.to_string(),
                    action_kind: "native_terminal_prompt".to_string(),
                    action_description: "Permission required in native terminal".to_string(),
                    parameters: Vec::new(),
                    choices: Vec::new(),
                    revision: 1,
                    created_at_ms: now,
                    expires_at_ms: None,
                    outcome: PermissionOutcome::Pending,
                    resolved_choice_id: None,
                    winner_request_id: None,
                    read_only_fallback: true,
                    native_detail_summary: Some(detail),
                };
            state.revision = state.revision.saturating_add(1);
            state.refs.insert(req.permission_ref.clone());
            state.arbiter.insert(req.clone());
            Some(req)
        } else {
            None
        }
    }

    fn observation_fingerprint(
        discovery: &Discovery,
        has_barrier: bool,
        active_perm_ref: Option<&str>,
    ) -> String {
        match discovery {
            Discovery::Absent => format!("absent:{has_barrier}"),
            Discovery::Unknown => format!("unknown:{has_barrier}"),
            Discovery::Ambiguous { observations } => {
                format!("ambiguous:{}:{has_barrier}", observations.len())
            }
            Discovery::Present { observation } => format!(
                "present:{:?}:{:?}:{:?}:{:?}:{:?}:{:?}:{has_barrier}:{}",
                observation.process,
                observation.activity,
                observation.freshness,
                observation.control_mode,
                observation.binding,
                observation.waiting_reason,
                active_perm_ref.unwrap_or("")
            ),
        }
    }

    pub async fn status_v2<F>(
        &self,
        target: &SessionRef,
        session_instance_id: Option<&str>,
        filter: Option<&str>,
        enrich: F,
    ) -> Result<StatusResponseV2, Refusal>
    where
        F: Fn(&str, &mut RuntimeObservation),
    {
        self.authorize_session(target)?;
        let observed_at_ms = now_ms();
        let ids: Vec<String> = match filter {
            Some(id) => {
                self.provider(id)?;
                vec![id.to_string()]
            }
            None => self.providers.keys().cloned().collect(),
        };
        let mut entries = Vec::with_capacity(ids.len());
        for id in ids {
            let Some((_, provider)) = self.providers.get(&id) else {
                continue;
            };
            let mut discovery = provider.status(target).await.unwrap_or(Discovery::Unknown);
            if let Discovery::Present {
                ref mut observation,
            } = discovery
            {
                enrich(&id, observation);
            }
            if !matches!(discovery, Discovery::Unknown) {
                self.receipts.mark_reconciled_for_session(target, &id);
            }
            let rt_id = match &discovery {
                Discovery::Present { observation } => {
                    Some(observation.runtime_ref.runtime_instance_id.as_str())
                }
                _ => None,
            };
            let eff_sess_inst = match &discovery {
                Discovery::Present { observation } => {
                    Some(observation.runtime_ref.session_instance_id.as_str())
                }
                _ => session_instance_id,
            };
            let has_barrier = eff_sess_inst.is_some_and(|inst| {
                self.receipts
                    .has_unreconciled_indeterminate(target, inst, &id)
            });
            let (rt_gen, _) = self.tracker.observe(
                &target.agent_id,
                &target.session,
                &id,
                eff_sess_inst,
                rt_id,
                &Self::observation_fingerprint(&discovery, has_barrier, None),
            );
            let active_perm = eff_sess_inst.and_then(|inst| {
                self.sync_permission_fallback(target, inst, &id, rt_gen, &discovery, observed_at_ms)
            });
            let (_, revision) = self.tracker.observe(
                &target.agent_id,
                &target.session,
                &id,
                eff_sess_inst,
                rt_id,
                &Self::observation_fingerprint(
                    &discovery,
                    has_barrier,
                    active_perm.as_ref().map(|p| p.permission_ref.as_str()),
                ),
            );
            let capabilities = derive_capabilities(
                provider.as_ref(),
                &discovery,
                true,
                has_barrier,
                active_perm.as_ref(),
                rt_gen,
                observed_at_ms,
            )
            .await;
            entries.push(build_status_entry_v2(
                &id,
                &discovery,
                rt_gen,
                revision,
                capabilities,
                observed_at_ms,
                None,
            ));
        }

        Ok(StatusResponseV2 {
            contract_version: 2,
            session_ref: to_wire_session_ref(target, session_instance_id),
            entries,
            observed_at_ms,
        })
    }

    pub async fn conversations_v3(
        &self,
        req: &ConversationsRequestV3,
        scope: HistoryScope,
        live_bindings: &HashMap<String, ObservedBinding>,
    ) -> Result<ConversationsResponseV3, Refusal> {
        let query = CanonicalHistoryQuery {
            scope,
            cwd: req.cwd.clone(),
            cursor: req.cursor.clone(),
            limit: req.limit,
        };
        let page = self.canonical_conversations(&query).await?;
        Ok(to_conversations_response_v3(page, live_bindings))
    }

    pub async fn messages_v3(
        &self,
        req: &MessagesRequestV3,
        live_binding: Option<ObservedBinding>,
    ) -> Result<MessagesResponseV3, Refusal> {
        self.authorize_owner(&req.agent_id)?;
        if req.conversation_ref.scope.agent_id != req.agent_id {
            return Err(Refusal::Forbidden);
        }
        let conv = from_wire_conversation_ref(&req.conversation_ref);
        let query = CanonicalMessageQuery {
            conversation_ref: conv,
            cursor: req.cursor.clone(),
            limit: req.limit,
            direction: from_wire_page_direction(req.direction),
        };
        let outcome = self.canonical_messages(&query).await?;
        Ok(to_messages_response_v3(
            &req.conversation_ref,
            outcome,
            live_binding,
            1,
            &self.event_stream,
        ))
    }

    pub fn changes_v1(&self, req: &ChangesRequestV1) -> Result<ChangesResponseV1, Refusal> {
        self.authorize_owner(&req.agent_id)?;
        self.authorize_event_scope(&req.agent_id, &req.scope)?;
        self.event_stream.changes(
            &req.scope,
            &req.after_epoch,
            req.after_seq,
            req.cursor.as_deref(),
            req.limit,
        )
    }

    pub fn events_subscribe_v1(
        &self,
        req: &EventsSubscribeRequestV1,
    ) -> Result<EventsSubscribeResponseV1, Refusal> {
        self.authorize_owner(&req.agent_id)?;
        self.authorize_event_scope(&req.agent_id, &req.scope)?;
        self.event_stream.subscribe(req)
    }

    fn authorize_event_scope(
        &self,
        agent_id: &str,
        scope: &EventSubscriptionScope,
    ) -> Result<(), Refusal> {
        match scope {
            EventSubscriptionScope::Session { session_ref, .. } => {
                if session_ref.agent_id != agent_id || session_ref.session.is_empty() {
                    return Err(Refusal::Forbidden);
                }
            }
            EventSubscriptionScope::Conversation { conversation_ref } => {
                if conversation_ref.scope.agent_id != agent_id
                    || conversation_ref.provider_conversation_id.is_empty()
                {
                    return Err(Refusal::Forbidden);
                }
            }
        }
        Ok(())
    }

    pub fn permissions_v1(
        &self,
        req: &PermissionsRequestV1,
        session_instance_id: Option<&str>,
    ) -> Result<PermissionsResponseV1, Refusal> {
        self.authorize_owner(&req.agent_id)?;
        if req.session_ref.agent_id != req.agent_id || req.session_ref.session.is_empty() {
            return Err(Refusal::Forbidden);
        }
        if let Some(expected) = req.session_ref.session_instance_id.as_deref() {
            if let Some(actual) = session_instance_id {
                if expected != actual {
                    return Err(Refusal::Conflict);
                }
            }
        }
        let state = self.permissions.lock().map_err(|_| Refusal::BackendError)?;
        let items: Vec<PermissionRequest> = state
            .list_for_session(
                &req.agent_id,
                &req.session_ref.session,
                req.include_resolved,
            )
            .into_iter()
            .filter(|p| {
                req.provider_id
                    .as_deref()
                    .is_none_or(|id| p.provider_id == id)
                    && req
                        .runtime_generation
                        .is_none_or(|g| p.runtime_generation == g)
                    && req
                        .conversation_ref
                        .as_ref()
                        .is_none_or(|c| p.conversation_ref.as_ref() == Some(c))
            })
            .cloned()
            .collect();
        Ok(PermissionsResponseV1 {
            contract_version: 1,
            items,
            revision: state.revision,
            observed_at_ms: now_ms(),
        })
    }

    pub fn receipt_v1(
        &self,
        caller: &str,
        req: &ReceiptLookupRequestV1,
    ) -> Result<ReceiptLookupResponseV1, Refusal> {
        self.authorize_owner(&req.agent_id)?;
        if req.session_ref.agent_id != req.agent_id || req.session_ref.session.is_empty() {
            return Err(Refusal::Forbidden);
        }
        if req.operation_request_id.trim().is_empty() {
            return Err(Refusal::InvalidArgument);
        }
        let session = SessionRef {
            agent_id: req.session_ref.agent_id.clone(),
            session: req.session_ref.session.clone(),
        };
        let op_filter = match req.operation {
            Some(op) => Some(from_wire_operation(op).ok_or(Refusal::InvalidArgument)?),
            None => None,
        };
        let Some(record) =
            self.receipts
                .lookup(caller, &session, &req.operation_request_id, op_filter)?
        else {
            return Ok(ReceiptLookupResponseV1 {
                contract_version: 1,
                found: false,
                receipt: None,
                fingerprint_matched: None,
                error: None,
            });
        };
        let rt_gen = self.tracker.current_generation(
            &record.session.agent_id,
            &record.session.session,
            &record.provider_id,
        );
        let receipt = receipt_record_to_command_receipt(&record, rt_gen, true);
        let fp_match = req
            .payload_fingerprint
            .as_deref()
            .map(|fp| fp == record.payload_sha256);
        let error = if fp_match == Some(false) {
            Some(
                CodingAgentError::new(
                    CodingAgentErrorCode::Conflict,
                    "payload_fingerprint does not match stored receipt",
                    false,
                )
                .with_receipt_id(record.operation_request_id),
            )
        } else {
            None
        };
        Ok(ReceiptLookupResponseV1 {
            contract_version: 1,
            found: true,
            receipt: Some(receipt),
            fingerprint_matched: fp_match,
            error,
        })
    }

    async fn preflight_envelope(
        &self,
        authority: &MutationAuthority<'_>,
        envelope: &CommandEnvelope,
        expected_op: CodingAgentOperation,
    ) -> Result<
        (
            Discovery,
            u64,
            u64,
            Vec<OperationCapability>,
            Option<PermissionRequest>,
        ),
        CodingAgentError,
    > {
        let provider_id = &envelope.provider_id;
        let provider = self
            .provider(provider_id)
            .map_err(|r| refusal_to_coding_agent_error(r, &r.to_string()))?;
        let discovery = provider
            .status(authority.session)
            .await
            .unwrap_or(Discovery::Unknown);
        let rt_id = match &discovery {
            Discovery::Present { observation } => {
                Some(observation.runtime_ref.runtime_instance_id.as_str())
            }
            _ => None,
        };
        let has_barrier = self.receipts.has_unreconciled_indeterminate(
            authority.session,
            authority.instance,
            provider_id,
        );
        let (rt_gen, rev) = self.tracker.observe(
            &authority.session.agent_id,
            &authority.session.session,
            provider_id,
            Some(authority.instance),
            rt_id,
            &Self::observation_fingerprint(&discovery, has_barrier, None),
        );
        let now = now_ms();
        let active_perm = self.sync_permission_fallback(
            authority.session,
            authority.instance,
            provider_id,
            rt_gen,
            &discovery,
            now,
        );
        let caps = derive_capabilities(
            provider,
            &discovery,
            true,
            has_barrier,
            active_perm.as_ref(),
            rt_gen,
            now,
        )
        .await;
        let cap = caps
            .iter()
            .find(|c| c.operation == expected_op)
            .cloned()
            .ok_or_else(|| {
                CodingAgentError::new(
                    CodingAgentErrorCode::Unsupported,
                    "capability missing for requested operation",
                    false,
                )
            })?;
        let wire_session = to_wire_session_ref(authority.session, Some(authority.instance));
        let wire_rt = match &discovery {
            Discovery::Present { observation } => {
                Some(to_wire_runtime_ref(&observation.runtime_ref, rt_gen))
            }
            _ => None,
        };
        let wire_binding = match &discovery {
            Discovery::Present { observation } => to_wire_binding_state(observation),
            Discovery::Ambiguous { observations } => BindingState::Ambiguous {
                candidate_count: u32::try_from(observations.len()).unwrap_or(u32::MAX),
                reason: "multiple candidate runtimes observed".to_string(),
            },
            _ => BindingState::Unbound { reason: None },
        };
        let control_mode = match &discovery {
            Discovery::Present { observation } => to_wire_control_mode(observation.control_mode),
            _ => nession_protocol::contracts::coding_agent::ControlMode::Unknown,
        };
        let active_turn_ref = match &discovery {
            Discovery::Present { observation } => observation.native_turn_ref.as_deref(),
            _ => None,
        };
        let target_ctx = RuntimeTargetContext {
            agent_id: &self.agent_id,
            session_ref: &wire_session,
            session_instance_id: authority.instance,
            runtime_ref: wire_rt.as_ref(),
            binding: &wire_binding,
            control_mode,
            revision: rev,
            active_turn_ref,
            authorized: !authority.caller.is_empty(),
        };
        validate_command_envelope(envelope, &target_ctx, &cap)?;
        Ok((discovery, rt_gen, rev, caps, active_perm))
    }

    pub async fn enter_v2(
        &self,
        authority: &MutationAuthority<'_>,
        req: &EnterRequestV2,
    ) -> Result<EnterResponseV2, Refusal> {
        let op = match req.mode {
            EnterModeV2::New => CodingAgentOperation::EnterNew,
            EnterModeV2::Resume { .. } => CodingAgentOperation::EnterResume,
        };
        let fp = payload_sha256_hex(&serde_json::to_vec(req).map_err(|_| Refusal::BackendError)?);
        let target = EnterTarget {
            session: authority.session.clone(),
            expected_session_instance_id: req.envelope.expected_session_instance_id.clone(),
            provider_id: req.envelope.provider_id.clone(),
            mode: match &req.mode {
                EnterModeV2::New => EnterMode::New,
                EnterModeV2::Resume { conversation_ref } => EnterMode::Resume {
                    conversation_ref: from_wire_conversation_ref(conversation_ref),
                },
            },
            control_transport: from_wire_control_transport(req.control_transport),
        };

        // Check replay BEFORE preflight so retries replay the recorded receipt
        // even after runtime state has transitioned.
        if let Some(existing) = self.receipts.lookup(
            authority.caller,
            authority.session,
            &req.envelope.request_id,
            Some(ReceiptOperation::Enter),
        )? {
            if existing.payload_sha256 != fp {
                let err = CodingAgentError::new(
                    CodingAgentErrorCode::Conflict,
                    "request_id was already used with a different payload fingerprint",
                    false,
                )
                .with_receipt_id(req.envelope.request_id.clone());
                let receipt = rejected_receipt(
                    authority.caller,
                    op,
                    &req.envelope,
                    authority.instance,
                    req.envelope.expected_runtime_generation,
                    fp,
                    err.clone(),
                );
                return Ok(EnterResponseV2 {
                    contract_version: 2,
                    receipt,
                    runtime_ref: None,
                    binding: None,
                    control_mode: None,
                    control_transport: None,
                    error: Some(err),
                });
            }
            let rt_gen = self.tracker.current_generation(
                &authority.session.agent_id,
                &authority.session.session,
                &req.envelope.provider_id,
            );
            let receipt = receipt_record_to_command_receipt(&existing, rt_gen, true);
            let err = receipt.error.clone();
            return Ok(EnterResponseV2 {
                contract_version: 2,
                receipt,
                runtime_ref: None,
                binding: None,
                control_mode: None,
                control_transport: None,
                error: err,
            });
        }

        if let Err(err) = self.preflight_envelope(authority, &req.envelope, op).await {
            let receipt = rejected_receipt(
                authority.caller,
                op,
                &req.envelope,
                authority.instance,
                req.envelope.expected_runtime_generation,
                fp,
                err.clone(),
            );
            return Ok(EnterResponseV2 {
                contract_version: 2,
                receipt,
                runtime_ref: None,
                binding: None,
                control_mode: None,
                control_transport: None,
                error: Some(err),
            });
        }

        let attempt = match self.receipts.admit(AttemptContext {
            caller: authority.caller.to_owned(),
            operation: ReceiptOperation::Enter,
            operation_request_id: req.envelope.request_id.clone(),
            payload_sha256: fp.clone(),
            session: authority.session.clone(),
            session_instance_id: authority.instance.to_owned(),
            provider_id: req.envelope.provider_id.clone(),
            indeterminate: ReceiptOutcome::enter(Ok(EnterOutcome::Indeterminate)),
        }) {
            Ok(Admission::Started(a)) => a,
            Ok(Admission::Replay(_)) => return Err(Refusal::Conflict),
            Err(r) => {
                let err = refusal_to_coding_agent_error(r, &r.to_string());
                let receipt = rejected_receipt(
                    authority.caller,
                    op,
                    &req.envelope,
                    authority.instance,
                    req.envelope.expected_runtime_generation,
                    fp,
                    err.clone(),
                );
                return Ok(EnterResponseV2 {
                    contract_version: 2,
                    receipt,
                    runtime_ref: None,
                    binding: None,
                    control_mode: None,
                    control_transport: None,
                    error: Some(err),
                });
            }
        };

        let provider_result = match self.provider(&target.provider_id) {
            Ok(provider) => provider.enter(&target).await,
            Err(r) => Err(r),
        };
        let wrapped = ReceiptOutcome::enter(provider_result.clone());
        attempt.record(&wrapped)?;
        let stored = self.receipts.lookup(
            authority.caller,
            authority.session,
            &req.envelope.request_id,
            Some(ReceiptOperation::Enter),
        )?;
        let (runtime_ref, binding, rt_gen, control_mode, control_transport) = match &provider_result
        {
            Ok(EnterOutcome::Entered {
                runtime_ref,
                conversation_ref,
            }) => {
                let (gen, _) = self.tracker.observe(
                    &authority.session.agent_id,
                    &authority.session.session,
                    &target.provider_id,
                    Some(authority.instance),
                    Some(&runtime_ref.runtime_instance_id),
                    "entered",
                );
                let b = conversation_ref.as_ref().map(|c| BindingState::Verified {
                    conversation_ref: to_wire_conversation_ref(c),
                    confidence:
                        nession_protocol::contracts::coding_agent::BindingConfidence::Authoritative,
                    source:
                        nession_protocol::contracts::coding_agent::BindingSource::ManagedHandshake,
                });
                let (obs_mode, obs_transport) = match self.provider(&target.provider_id) {
                    Ok(provider) => match provider.status(authority.session).await {
                        Ok(Discovery::Present { observation }) => (
                            Some(to_wire_control_mode(observation.control_mode)),
                            to_wire_control_transport(observation.control_transport),
                        ),
                        _ => (None, req.control_transport),
                    },
                    Err(_) => (None, req.control_transport),
                };
                (
                    Some(to_wire_runtime_ref(runtime_ref, gen)),
                    b,
                    Some(gen),
                    obs_mode,
                    obs_transport,
                )
            }
            _ => (
                None,
                None,
                req.envelope.expected_runtime_generation,
                None,
                req.control_transport,
            ),
        };
        let receipt = match stored {
            Some(rec) => receipt_record_to_command_receipt(&rec, rt_gen, false),
            None => rejected_receipt(
                authority.caller,
                op,
                &req.envelope,
                authority.instance,
                rt_gen,
                fp,
                refusal_to_coding_agent_error(
                    provider_result.err().unwrap_or(Refusal::BackendError),
                    "enter failed",
                ),
            ),
        };
        let err = receipt.error.clone();
        Ok(EnterResponseV2 {
            contract_version: 2,
            receipt,
            runtime_ref,
            binding,
            control_mode,
            control_transport,
            error: err,
        })
    }

    pub async fn submit_v2(
        &self,
        authority: &MutationAuthority<'_>,
        req: &SubmitRequestV2,
    ) -> Result<SubmitResponseV2, Refusal> {
        let fp = payload_sha256_hex(&serde_json::to_vec(req).map_err(|_| Refusal::BackendError)?);
        // Reject unsupported media/file blocks fail-closed without disabling text submit.
        let mut texts = Vec::new();
        for block in &req.blocks {
            match block {
                SubmitContentBlock::Text { text } => texts.push(text.as_str()),
                SubmitContentBlock::Image { .. } | SubmitContentBlock::File { .. } => {
                    let op = if matches!(block, SubmitContentBlock::Image { .. }) {
                        CodingAgentOperation::SubmitImage
                    } else {
                        CodingAgentOperation::SubmitFile
                    };
                    let err = CodingAgentError::new(
                        CodingAgentErrorCode::Unsupported,
                        "structured image/file submit blocks are not supported by this runtime",
                        false,
                    );
                    let receipt = rejected_receipt(
                        authority.caller,
                        op,
                        &req.envelope,
                        authority.instance,
                        req.envelope.expected_runtime_generation,
                        fp,
                        err.clone(),
                    );
                    return Ok(SubmitResponseV2 {
                        contract_version: 2,
                        receipt,
                        conversation_ref: None,
                        turn_ref: None,
                        error: Some(err),
                    });
                }
            }
        }
        let prompt = texts.join("\n");
        if prompt.is_empty() || prompt.len() > 16 * 1024 {
            let err = CodingAgentError::new(
                CodingAgentErrorCode::InvalidInput,
                "submit text payload must be non-empty and <= 16 KiB",
                false,
            );
            let receipt = rejected_receipt(
                authority.caller,
                CodingAgentOperation::SubmitText,
                &req.envelope,
                authority.instance,
                req.envelope.expected_runtime_generation,
                fp,
                err.clone(),
            );
            return Ok(SubmitResponseV2 {
                contract_version: 2,
                receipt,
                conversation_ref: None,
                turn_ref: None,
                error: Some(err),
            });
        }

        // Check replay BEFORE preflight.
        if let Some(existing) = self.receipts.lookup(
            authority.caller,
            authority.session,
            &req.envelope.request_id,
            Some(ReceiptOperation::Submit),
        )? {
            if existing.payload_sha256 != fp {
                let err = CodingAgentError::new(
                    CodingAgentErrorCode::Conflict,
                    "request_id was already used with a different payload fingerprint",
                    false,
                )
                .with_receipt_id(req.envelope.request_id.clone());
                let receipt = rejected_receipt(
                    authority.caller,
                    CodingAgentOperation::SubmitText,
                    &req.envelope,
                    authority.instance,
                    req.envelope.expected_runtime_generation,
                    fp,
                    err.clone(),
                );
                return Ok(SubmitResponseV2 {
                    contract_version: 2,
                    receipt,
                    conversation_ref: None,
                    turn_ref: None,
                    error: Some(err),
                });
            }
            let rt_gen = self.tracker.current_generation(
                &authority.session.agent_id,
                &authority.session.session,
                &req.envelope.provider_id,
            );
            let receipt = receipt_record_to_command_receipt(&existing, rt_gen, true);
            let conv = receipt.conversation_ref.clone();
            let err = receipt.error.clone();
            return Ok(SubmitResponseV2 {
                contract_version: 2,
                receipt,
                conversation_ref: conv,
                turn_ref: None,
                error: err,
            });
        }

        let (discovery, rt_gen, _, _, _) = match self
            .preflight_envelope(authority, &req.envelope, CodingAgentOperation::SubmitText)
            .await
        {
            Ok(res) => res,
            Err(err) => {
                let receipt = rejected_receipt(
                    authority.caller,
                    CodingAgentOperation::SubmitText,
                    &req.envelope,
                    authority.instance,
                    req.envelope.expected_runtime_generation,
                    fp,
                    err.clone(),
                );
                return Ok(SubmitResponseV2 {
                    contract_version: 2,
                    receipt,
                    conversation_ref: None,
                    turn_ref: None,
                    error: Some(err),
                });
            }
        };

        let Discovery::Present { observation } = discovery else {
            let err = CodingAgentError::new(
                CodingAgentErrorCode::StaleBinding,
                "runtime is no longer present",
                false,
            );
            let receipt = rejected_receipt(
                authority.caller,
                CodingAgentOperation::SubmitText,
                &req.envelope,
                authority.instance,
                Some(rt_gen),
                fp,
                err.clone(),
            );
            return Ok(SubmitResponseV2 {
                contract_version: 2,
                receipt,
                conversation_ref: None,
                turn_ref: None,
                error: Some(err),
            });
        };

        let target = GuardedRuntime {
            runtime_ref: RuntimeRef {
                target: authority.session.clone(),
                session_instance_id: authority.instance.to_string(),
                runtime_instance_id: observation.runtime_ref.runtime_instance_id.clone(),
                provider_id: req.envelope.provider_id.clone(),
            },
            expected_conversation_ref: req
                .envelope
                .expected_conversation_ref
                .as_ref()
                .map(from_wire_conversation_ref),
        };

        let attempt = match self.receipts.admit(AttemptContext {
            caller: authority.caller.to_owned(),
            operation: ReceiptOperation::Submit,
            operation_request_id: req.envelope.request_id.clone(),
            payload_sha256: fp.clone(),
            session: authority.session.clone(),
            session_instance_id: authority.instance.to_owned(),
            provider_id: req.envelope.provider_id.clone(),
            indeterminate: ReceiptOutcome::submit(Ok(SubmitOutcome::Indeterminate)),
        }) {
            Ok(Admission::Started(a)) => a,
            Ok(Admission::Replay(_)) => return Err(Refusal::Conflict),
            Err(r) => {
                let err = refusal_to_coding_agent_error(r, &r.to_string());
                let receipt = rejected_receipt(
                    authority.caller,
                    CodingAgentOperation::SubmitText,
                    &req.envelope,
                    authority.instance,
                    Some(rt_gen),
                    fp,
                    err.clone(),
                );
                return Ok(SubmitResponseV2 {
                    contract_version: 2,
                    receipt,
                    conversation_ref: None,
                    turn_ref: None,
                    error: Some(err),
                });
            }
        };

        let outcome = match self.provider(&req.envelope.provider_id) {
            Ok(provider) => match provider.submit(&target, &prompt).await {
                SubmitOutcome::RefusedBeforeSend { reason } => Err(reason),
                SubmitOutcome::Accepted {
                    ref conversation_ref,
                    ..
                } if target
                    .expected_conversation_ref
                    .as_ref()
                    .is_some_and(|expected| expected != conversation_ref)
                    || conversation_ref.scope.agent_id != target.runtime_ref.target.agent_id
                    || conversation_ref.scope.provider_id != target.runtime_ref.provider_id =>
                {
                    Ok(SubmitOutcome::Indeterminate)
                }
                other => Ok(other),
            },
            Err(r) => Err(r),
        };
        let wrapped = ReceiptOutcome::submit(outcome.clone());
        attempt.record(&wrapped)?;
        let stored = self.receipts.lookup(
            authority.caller,
            authority.session,
            &req.envelope.request_id,
            Some(ReceiptOperation::Submit),
        )?;
        let (conv_ref, turn_ref) = match &outcome {
            Ok(SubmitOutcome::Accepted {
                conversation_ref,
                native_turn_ref,
            }) => (
                Some(to_wire_conversation_ref(conversation_ref)),
                native_turn_ref.as_ref().map(|t| CodingAgentTurnRef {
                    turn_id: t.clone(),
                    provenance: TurnRefProvenance::Native,
                }),
            ),
            _ => (None, None),
        };
        let receipt = match stored {
            Some(rec) => receipt_record_to_command_receipt(&rec, Some(rt_gen), false),
            None => rejected_receipt(
                authority.caller,
                CodingAgentOperation::SubmitText,
                &req.envelope,
                authority.instance,
                Some(rt_gen),
                fp,
                refusal_to_coding_agent_error(
                    outcome.err().unwrap_or(Refusal::BackendError),
                    "submit failed",
                ),
            ),
        };
        let err = receipt.error.clone();
        Ok(SubmitResponseV2 {
            contract_version: 2,
            receipt,
            conversation_ref: conv_ref,
            turn_ref,
            error: err,
        })
    }

    pub async fn cancel_v2(
        &self,
        authority: &MutationAuthority<'_>,
        req: &CancelRequestV2,
    ) -> Result<CancelResponseV2, Refusal> {
        let fp = payload_sha256_hex(&serde_json::to_vec(req).map_err(|_| Refusal::BackendError)?);
        if let Some(existing) = self.receipts.lookup(
            authority.caller,
            authority.session,
            &req.envelope.request_id,
            Some(ReceiptOperation::Cancel),
        )? {
            if existing.payload_sha256 != fp {
                let err = CodingAgentError::new(
                    CodingAgentErrorCode::Conflict,
                    "request_id was already used with a different payload fingerprint",
                    false,
                )
                .with_receipt_id(req.envelope.request_id.clone());
                let receipt = rejected_receipt(
                    authority.caller,
                    CodingAgentOperation::Cancel,
                    &req.envelope,
                    authority.instance,
                    req.envelope.expected_runtime_generation,
                    fp,
                    err.clone(),
                );
                return Ok(CancelResponseV2 {
                    contract_version: 2,
                    receipt,
                    cancelled_turn_ref: None,
                    error: Some(err),
                });
            }
            let rt_gen = self.tracker.current_generation(
                &authority.session.agent_id,
                &authority.session.session,
                &req.envelope.provider_id,
            );
            let receipt = receipt_record_to_command_receipt(&existing, rt_gen, true);
            let err = receipt.error.clone();
            return Ok(CancelResponseV2 {
                contract_version: 2,
                receipt,
                cancelled_turn_ref: None,
                error: err,
            });
        }

        let (discovery, rt_gen, _, _, _) = match self
            .preflight_envelope(authority, &req.envelope, CodingAgentOperation::Cancel)
            .await
        {
            Ok(res) => res,
            Err(err) => {
                let receipt = rejected_receipt(
                    authority.caller,
                    CodingAgentOperation::Cancel,
                    &req.envelope,
                    authority.instance,
                    req.envelope.expected_runtime_generation,
                    fp,
                    err.clone(),
                );
                return Ok(CancelResponseV2 {
                    contract_version: 2,
                    receipt,
                    cancelled_turn_ref: None,
                    error: Some(err),
                });
            }
        };

        let Discovery::Present { observation } = discovery else {
            let err = CodingAgentError::new(
                CodingAgentErrorCode::StaleBinding,
                "runtime is no longer present",
                false,
            );
            let receipt = rejected_receipt(
                authority.caller,
                CodingAgentOperation::Cancel,
                &req.envelope,
                authority.instance,
                Some(rt_gen),
                fp,
                err.clone(),
            );
            return Ok(CancelResponseV2 {
                contract_version: 2,
                receipt,
                cancelled_turn_ref: None,
                error: Some(err),
            });
        };

        let cancel_target = CancelTarget {
            target: GuardedRuntime {
                runtime_ref: RuntimeRef {
                    target: authority.session.clone(),
                    session_instance_id: authority.instance.to_string(),
                    runtime_instance_id: observation.runtime_ref.runtime_instance_id.clone(),
                    provider_id: req.envelope.provider_id.clone(),
                },
                expected_conversation_ref: req
                    .envelope
                    .expected_conversation_ref
                    .as_ref()
                    .map(from_wire_conversation_ref),
            },
            expected_native_turn_ref: req.envelope.expected_turn_ref.clone(),
        };

        let attempt = match self.receipts.admit(AttemptContext {
            caller: authority.caller.to_owned(),
            operation: ReceiptOperation::Cancel,
            operation_request_id: req.envelope.request_id.clone(),
            payload_sha256: fp.clone(),
            session: authority.session.clone(),
            session_instance_id: authority.instance.to_owned(),
            provider_id: req.envelope.provider_id.clone(),
            indeterminate: ReceiptOutcome::cancel(Ok(CancelOutcome::Indeterminate)),
        }) {
            Ok(Admission::Started(a)) => a,
            Ok(Admission::Replay(_)) => return Err(Refusal::Conflict),
            Err(r) => {
                let err = refusal_to_coding_agent_error(r, &r.to_string());
                let receipt = rejected_receipt(
                    authority.caller,
                    CodingAgentOperation::Cancel,
                    &req.envelope,
                    authority.instance,
                    Some(rt_gen),
                    fp,
                    err.clone(),
                );
                return Ok(CancelResponseV2 {
                    contract_version: 2,
                    receipt,
                    cancelled_turn_ref: None,
                    error: Some(err),
                });
            }
        };

        let outcome = match self.provider(&req.envelope.provider_id) {
            Ok(provider) => provider.cancel(&cancel_target).await,
            Err(r) => Err(r),
        };
        attempt.record(&ReceiptOutcome::cancel(outcome.clone()))?;
        let stored = self.receipts.lookup(
            authority.caller,
            authority.session,
            &req.envelope.request_id,
            Some(ReceiptOperation::Cancel),
        )?;
        let receipt = match stored {
            Some(rec) => receipt_record_to_command_receipt(&rec, Some(rt_gen), false),
            None => rejected_receipt(
                authority.caller,
                CodingAgentOperation::Cancel,
                &req.envelope,
                authority.instance,
                Some(rt_gen),
                fp,
                refusal_to_coding_agent_error(
                    outcome
                        .as_ref()
                        .err()
                        .copied()
                        .unwrap_or(Refusal::BackendError),
                    "cancel failed",
                ),
            ),
        };
        let cancelled_turn_ref = if outcome.is_ok() {
            observation
                .native_turn_ref
                .as_ref()
                .map(|t| CodingAgentTurnRef {
                    turn_id: t.clone(),
                    provenance: TurnRefProvenance::Native,
                })
        } else {
            None
        };
        let err = receipt.error.clone();
        Ok(CancelResponseV2 {
            contract_version: 2,
            receipt,
            cancelled_turn_ref,
            error: err,
        })
    }

    pub async fn exit_v2(
        &self,
        authority: &MutationAuthority<'_>,
        req: &ExitRequestV2,
    ) -> Result<ExitResponseV2, Refusal> {
        let fp = payload_sha256_hex(&serde_json::to_vec(req).map_err(|_| Refusal::BackendError)?);
        if let Err(err) = validate_exit_request(req) {
            let receipt = rejected_receipt(
                authority.caller,
                CodingAgentOperation::Exit,
                &req.envelope,
                authority.instance,
                req.envelope.expected_runtime_generation,
                fp,
                err.clone(),
            );
            return Ok(ExitResponseV2 {
                contract_version: 2,
                receipt,
                session_preserved: true,
                error: Some(err),
            });
        }
        if let Some(existing) = self.receipts.lookup(
            authority.caller,
            authority.session,
            &req.envelope.request_id,
            Some(ReceiptOperation::Exit),
        )? {
            if existing.payload_sha256 != fp {
                let err = CodingAgentError::new(
                    CodingAgentErrorCode::Conflict,
                    "request_id was already used with a different payload fingerprint",
                    false,
                )
                .with_receipt_id(req.envelope.request_id.clone());
                let receipt = rejected_receipt(
                    authority.caller,
                    CodingAgentOperation::Exit,
                    &req.envelope,
                    authority.instance,
                    req.envelope.expected_runtime_generation,
                    fp,
                    err.clone(),
                );
                return Ok(ExitResponseV2 {
                    contract_version: 2,
                    receipt,
                    session_preserved: true,
                    error: Some(err),
                });
            }
            let rt_gen = self.tracker.current_generation(
                &authority.session.agent_id,
                &authority.session.session,
                &req.envelope.provider_id,
            );
            let receipt = receipt_record_to_command_receipt(&existing, rt_gen, true);
            let err = receipt.error.clone();
            return Ok(ExitResponseV2 {
                contract_version: 2,
                receipt,
                session_preserved: true,
                error: err,
            });
        }

        let (discovery, rt_gen, _, _, _) = match self
            .preflight_envelope(authority, &req.envelope, CodingAgentOperation::Exit)
            .await
        {
            Ok(res) => res,
            Err(err) => {
                let receipt = rejected_receipt(
                    authority.caller,
                    CodingAgentOperation::Exit,
                    &req.envelope,
                    authority.instance,
                    req.envelope.expected_runtime_generation,
                    fp,
                    err.clone(),
                );
                return Ok(ExitResponseV2 {
                    contract_version: 2,
                    receipt,
                    session_preserved: true,
                    error: Some(err),
                });
            }
        };

        let Discovery::Present { observation } = discovery else {
            let err = CodingAgentError::new(
                CodingAgentErrorCode::StaleBinding,
                "runtime is no longer present",
                false,
            );
            let receipt = rejected_receipt(
                authority.caller,
                CodingAgentOperation::Exit,
                &req.envelope,
                authority.instance,
                Some(rt_gen),
                fp,
                err.clone(),
            );
            return Ok(ExitResponseV2 {
                contract_version: 2,
                receipt,
                session_preserved: true,
                error: Some(err),
            });
        };

        let target = GuardedRuntime {
            runtime_ref: RuntimeRef {
                target: authority.session.clone(),
                session_instance_id: authority.instance.to_string(),
                runtime_instance_id: observation.runtime_ref.runtime_instance_id.clone(),
                provider_id: req.envelope.provider_id.clone(),
            },
            expected_conversation_ref: req
                .envelope
                .expected_conversation_ref
                .as_ref()
                .map(from_wire_conversation_ref),
        };

        let attempt = match self.receipts.admit(AttemptContext {
            caller: authority.caller.to_owned(),
            operation: ReceiptOperation::Exit,
            operation_request_id: req.envelope.request_id.clone(),
            payload_sha256: fp.clone(),
            session: authority.session.clone(),
            session_instance_id: authority.instance.to_owned(),
            provider_id: req.envelope.provider_id.clone(),
            indeterminate: ReceiptOutcome::exit(Ok(ExitOutcome::Indeterminate)),
        }) {
            Ok(Admission::Started(a)) => a,
            Ok(Admission::Replay(_)) => return Err(Refusal::Conflict),
            Err(r) => {
                let err = refusal_to_coding_agent_error(r, &r.to_string());
                let receipt = rejected_receipt(
                    authority.caller,
                    CodingAgentOperation::Exit,
                    &req.envelope,
                    authority.instance,
                    Some(rt_gen),
                    fp,
                    err.clone(),
                );
                return Ok(ExitResponseV2 {
                    contract_version: 2,
                    receipt,
                    session_preserved: true,
                    error: Some(err),
                });
            }
        };

        let outcome = match self.provider(&req.envelope.provider_id) {
            Ok(provider) => provider.exit(&target).await,
            Err(r) => Err(r),
        };
        attempt.record(&ReceiptOutcome::exit(outcome.clone()))?;
        let stored = self.receipts.lookup(
            authority.caller,
            authority.session,
            &req.envelope.request_id,
            Some(ReceiptOperation::Exit),
        )?;
        let receipt = match stored {
            Some(rec) => receipt_record_to_command_receipt(&rec, Some(rt_gen), false),
            None => rejected_receipt(
                authority.caller,
                CodingAgentOperation::Exit,
                &req.envelope,
                authority.instance,
                Some(rt_gen),
                fp,
                refusal_to_coding_agent_error(
                    outcome.err().unwrap_or(Refusal::BackendError),
                    "exit failed",
                ),
            ),
        };
        let err = receipt.error.clone();
        Ok(ExitResponseV2 {
            contract_version: 2,
            receipt,
            session_preserved: true,
            error: err,
        })
    }

    pub async fn permission_respond_v1(
        &self,
        authority: &MutationAuthority<'_>,
        req: &PermissionRespondRequestV1,
    ) -> Result<PermissionRespondResponseV1, Refusal> {
        let now = now_ms();
        let fp = payload_sha256_hex(&serde_json::to_vec(req).map_err(|_| Refusal::BackendError)?);
        if req.envelope.session_ref.agent_id != authority.session.agent_id
            || req.envelope.session_ref.session != authority.session.session
            || req.envelope.expected_session_instance_id != authority.instance
        {
            let err = CodingAgentError::new(
                CodingAgentErrorCode::StaleBinding,
                "permission respond envelope does not match live Session incarnation",
                false,
            );
            let receipt = rejected_receipt(
                authority.caller,
                CodingAgentOperation::PermissionRespond,
                &req.envelope,
                authority.instance,
                req.envelope.expected_runtime_generation,
                fp,
                err.clone(),
            );
            return Ok(PermissionRespondResponseV1 {
                contract_version: 1,
                receipt,
                permission: None,
                already_resolved: false,
                error: Some(err),
            });
        }
        // Ensure any live waiting-permission fallback is materialized before arbitrating.
        if let Ok(provider) = self.provider(&req.envelope.provider_id) {
            let discovery = provider
                .status(authority.session)
                .await
                .unwrap_or(Discovery::Unknown);
            let rt_id = match &discovery {
                Discovery::Present { observation } => {
                    Some(observation.runtime_ref.runtime_instance_id.as_str())
                }
                _ => None,
            };
            let (rt_gen, _) = self.tracker.observe(
                &authority.session.agent_id,
                &authority.session.session,
                &req.envelope.provider_id,
                Some(authority.instance),
                rt_id,
                &Self::observation_fingerprint(&discovery, false, None),
            );
            let _ = self.sync_permission_fallback(
                authority.session,
                authority.instance,
                &req.envelope.provider_id,
                rt_gen,
                &discovery,
                now,
            );
        }

        let response = {
            let mut state = self.permissions.lock().map_err(|_| Refusal::BackendError)?;
            let authorized = !authority.caller.is_empty();
            let resp = state
                .arbiter
                .respond(authority.caller, authorized, req, now);
            if resp.error.is_none() && !resp.already_resolved {
                state.revision = state.revision.saturating_add(1);
            }
            resp
        };

        // Persist receipt durably for receipt lookup.
        let decision_result = if let Some(ref err) = response.error {
            Err(match err.code {
                CodingAgentErrorCode::Unsupported => Refusal::Unsupported,
                CodingAgentErrorCode::Forbidden => Refusal::Forbidden,
                CodingAgentErrorCode::InvalidInput => Refusal::InvalidArgument,
                CodingAgentErrorCode::NotFound => Refusal::NotFound,
                _ => Refusal::Conflict,
            })
        } else {
            Ok(PermissionDecisionOutcome {
                permission_ref: req.permission_ref.clone(),
                choice_id: req.choice_id.clone(),
                already_resolved: response.already_resolved,
            })
        };
        let _ = self.receipts.record_permission_receipt(
            authority.caller,
            &req.envelope.request_id,
            fp,
            authority.session,
            authority.instance,
            &req.envelope.provider_id,
            decision_result,
        );

        if response.error.is_none() && !response.already_resolved {
            if let Some(ref perm) = response.permission {
                let s_scope = session_scope(
                    &authority.session.agent_id,
                    &authority.session.session,
                    Some(&req.envelope.provider_id),
                );
                let payload = CodingAgentEventPayload::PermissionResolved {
                    permission_ref: perm.permission_ref.clone(),
                    revision: perm.revision,
                    outcome: perm.outcome,
                    resolved_choice_id: perm.resolved_choice_id.clone(),
                    winner_request_id: perm.winner_request_id.clone(),
                };
                self.event_stream.publish(&s_scope, None, payload.clone());
                if let Some(ref conv) = perm.conversation_ref {
                    self.event_stream
                        .publish(&conversation_scope(conv.clone()), None, payload);
                }
            }
        }
        Ok(response)
    }
}

pub(crate) struct PermissionState {
    pub(crate) arbiter: PermissionArbiter,
    pub(crate) refs: BTreeSet<String>,
    pub(crate) revision: u64,
}

impl PermissionState {
    fn list_for_session(
        &self,
        agent_id: &str,
        session: &str,
        include_resolved: bool,
    ) -> Vec<&PermissionRequest> {
        self.refs
            .iter()
            .filter_map(|id| self.arbiter.get(id))
            .filter(|p| p.session_ref.agent_id == agent_id && p.session_ref.session == session)
            .filter(|p| include_resolved || p.outcome == PermissionOutcome::Pending)
            .collect()
    }
}

impl Default for PermissionState {
    fn default() -> Self {
        Self {
            arbiter: PermissionArbiter::new(),
            refs: BTreeSet::new(),
            revision: 0,
        }
    }
}

impl CodingAgentService {
    /// Emit a correlated `BindingChanged` / `TurnActivity` event into the
    /// bounded monotonic stream (used by `CodingAgentObserver`).
    pub fn record_observed_transition(
        &self,
        session: &SessionRef,
        provider_id: &str,
        observation: &RuntimeObservation,
        correlation_session_event_id: Option<String>,
    ) {
        let rt_gen = self
            .tracker
            .current_generation(&session.agent_id, &session.session, provider_id)
            .unwrap_or(1);
        let s_scope = session_scope(&session.agent_id, &session.session, Some(provider_id));
        let binding = to_wire_binding_state(observation);
        self.event_stream.publish(
            &s_scope,
            correlation_session_event_id.clone(),
            CodingAgentEventPayload::BindingChanged {
                binding,
                runtime_generation: rt_gen,
                session_event_id: correlation_session_event_id.clone(),
            },
        );
        let state =
            crate::unified::to_wire_lifecycle_state(observation.process, observation.activity);
        let waiting_reason = if observation.activity == RuntimeActivity::Waiting {
            to_wire_waiting_reason(
                observation.waiting_reason.as_deref(),
                observation.recovery_hint,
            )
        } else {
            None
        };
        self.event_stream.publish(
            &s_scope,
            correlation_session_event_id.clone(),
            CodingAgentEventPayload::TurnActivity {
                state,
                turn_ref: observation
                    .native_turn_ref
                    .as_ref()
                    .map(|t| CodingAgentTurnRef {
                        turn_id: t.clone(),
                        provenance: TurnRefProvenance::Native,
                    }),
                waiting_reason,
                session_event_id: correlation_session_event_id,
            },
        );
    }
}

/// Convert a `#5707` verified binding into a v3 [`ObservedBinding`].
pub fn observed_binding_from_runtime(
    session: &SessionRef,
    session_instance_id: &str,
    runtime_ref: Option<&RuntimeRef>,
    runtime_generation: u64,
    observed_at_ms: i64,
) -> ObservedBinding {
    ObservedBinding {
        session_ref: to_wire_session_ref(session, Some(session_instance_id)),
        runtime_ref: runtime_ref.map(|rt| to_wire_runtime_ref(rt, runtime_generation)),
        confidence: nession_protocol::contracts::coding_agent::BindingConfidence::Authoritative,
        source: nession_protocol::contracts::coding_agent::BindingSource::ProviderHook,
        observed_at_ms,
    }
}
