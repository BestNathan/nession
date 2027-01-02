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
    EnterTarget, ExitOutcome, GuardedRuntime, HistoryScope, MutationAuthority,
    NativePermissionResponseOutcome, ProcessPresence, RecoveryHint, Refusal, RuntimeActivity,
    RuntimeControlMode, RuntimeControlTransport, RuntimeObservation, RuntimeRef, SessionRef,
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

    /// Derive the stable opaque `permission_ref` for a provider-owned request.
    /// Never correlates by text/path alone — keyed on session incarnation,
    /// provider ID, runtime generation, and the provider's opaque `native_key`.
    pub fn derive_permission_ref(
        agent_id: &str,
        session: &str,
        session_instance_id: &str,
        provider_id: &str,
        runtime_generation: u64,
        native_key: &str,
    ) -> String {
        let material = format!(
            "{agent_id}\0{session}\0{session_instance_id}\0{provider_id}\0{runtime_generation}\0{native_key}"
        );
        let digest = payload_sha256_hex(material.as_bytes());
        format!("perm-{}", &digest[..16])
    }

    fn permission_material_changed(existing: &PermissionRequest, next: &PermissionRequest) -> bool {
        existing.action_kind != next.action_kind
            || existing.action_description != next.action_description
            || existing.parameters != next.parameters
            || existing.choices != next.choices
            || existing.expires_at_ms != next.expires_at_ms
            || existing.read_only_fallback != next.read_only_fallback
            || existing.native_detail_summary != next.native_detail_summary
            || existing.conversation_ref != next.conversation_ref
            || existing.turn_ref != next.turn_ref
    }

    /// Synchronize live provider-owned permission requests into the canonical
    /// `PermissionArbiter`, supersede matching fallback entries when structured
    /// requests exist, reconcile disappeared native-bound requests (never
    /// touching synthetic `register_permission()` entries), and emit stream
    /// events for transitions (#5755).
    pub async fn sync_provider_permissions(
        &self,
        session: &SessionRef,
        session_instance_id: &str,
        provider_id: &str,
        runtime_generation: u64,
        discovery: &Discovery,
        now: i64,
    ) -> Vec<PermissionRequest> {
        let provider_opt = self.provider(provider_id).ok();
        let is_running = matches!(
            discovery,
            Discovery::Present { observation } if observation.process == ProcessPresence::Running
        );
        let native_snaps = match (provider_opt, is_running) {
            (Some(provider), true) => provider
                .pending_permissions(session)
                .await
                .ok()
                .unwrap_or_default(),
            _ => Vec::new(),
        };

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
        let is_headless_transport = matches!(
            discovery,
            Discovery::Present { observation }
                if matches!(
                    observation.control_transport,
                    Some(
                        RuntimeControlTransport::NativeAcp
                            | RuntimeControlTransport::NativeStreamJson
                    )
                )
        );
        let fallback_ref = format!(
            "fallback:{}:{provider_id}:{runtime_generation}",
            session.session
        );

        let mut events_to_publish: Vec<(
            EventSubscriptionScope,
            Option<EventSubscriptionScope>,
            CodingAgentEventPayload,
        )> = Vec::new();
        let mut active_refs = BTreeSet::new();
        let mut resolved_any_unknown = false;

        {
            let mut state = match self.permissions.lock() {
                Ok(s) => s,
                Err(_) => return Vec::new(),
            };

            // 1. Upsert live native-owned permission snapshots.
            let mut has_structured_pending = false;
            for snap in native_snaps {
                let perm_ref = Self::derive_permission_ref(
                    &session.agent_id,
                    &session.session,
                    session_instance_id,
                    provider_id,
                    runtime_generation,
                    &snap.native_key,
                );
                active_refs.insert(perm_ref.clone());
                if !snap.read_only_fallback {
                    has_structured_pending = true;
                }
                let conv_wire = snap.conversation_ref.as_ref().map(to_wire_conversation_ref);
                let turn_wire = snap.turn_ref.as_ref().map(|t| CodingAgentTurnRef {
                    turn_id: t.clone(),
                    provenance: TurnRefProvenance::Native,
                });
                let existing_opt = state.arbiter.get(&perm_ref).cloned();
                let (next_req, should_emit) = match existing_opt {
                    Some(existing) => {
                        let mut candidate = existing.clone();
                        candidate.action_kind = snap.action_kind;
                        candidate.action_description = snap.action_description;
                        candidate.parameters = snap.parameters;
                        candidate.choices = snap.choices;
                        candidate.expires_at_ms = snap.expires_at_ms;
                        candidate.read_only_fallback = snap.read_only_fallback;
                        candidate.native_detail_summary = snap.native_detail_summary;
                        candidate.conversation_ref = conv_wire.clone();
                        candidate.turn_ref = turn_wire;
                        if Self::permission_material_changed(&existing, &candidate) {
                            candidate.revision = existing.revision.saturating_add(1);
                            (candidate, true)
                        } else {
                            (existing, false)
                        }
                    }
                    None => (
                        PermissionRequest {
                            permission_ref: perm_ref.clone(),
                            session_ref: to_wire_session_ref(session, Some(session_instance_id)),
                            session_instance_id: session_instance_id.to_string(),
                            runtime_generation,
                            conversation_ref: conv_wire.clone(),
                            turn_ref: turn_wire,
                            provider_id: provider_id.to_string(),
                            action_kind: snap.action_kind,
                            action_description: snap.action_description,
                            parameters: snap.parameters,
                            choices: snap.choices,
                            revision: 1,
                            created_at_ms: snap.created_at_ms,
                            expires_at_ms: snap.expires_at_ms,
                            outcome: PermissionOutcome::Pending,
                            resolved_choice_id: None,
                            winner_request_id: None,
                            read_only_fallback: snap.read_only_fallback,
                            native_detail_summary: snap.native_detail_summary,
                        },
                        true,
                    ),
                };
                state.native_bindings.insert(
                    perm_ref.clone(),
                    NativePermissionBinding {
                        native_key: snap.native_key,
                        provider_id: provider_id.to_string(),
                        runtime_instance_id: snap.runtime_instance_id,
                        runtime_generation,
                        has_interactive_terminal: snap.has_interactive_terminal,
                    },
                );
                if should_emit {
                    state.revision = state.revision.saturating_add(1);
                    state.refs.insert(perm_ref.clone());
                    state.arbiter.insert(next_req.clone());
                    let s_scope =
                        session_scope(&session.agent_id, &session.session, Some(provider_id));
                    let c_scope = conv_wire.map(conversation_scope);
                    events_to_publish.push((
                        s_scope,
                        c_scope,
                        CodingAgentEventPayload::PermissionRequested {
                            permission: Box::new(next_req),
                        },
                    ));
                }
            }

            // 2. Check whether any manually-registered structured pending
            // permission already exists for this (session, provider, rt_gen).
            if !has_structured_pending {
                has_structured_pending = state
                    .list_for_session(&session.agent_id, &session.session, false)
                    .into_iter()
                    .any(|p| {
                        p.provider_id == provider_id
                            && p.runtime_generation == runtime_generation
                            && !p.read_only_fallback
                            && matches!(
                                p.outcome,
                                PermissionOutcome::Pending | PermissionOutcome::Unknown
                            )
                    });
            }

            // 3. Reconcile disappeared native-bound requests (never touch
            // synthetic `register_permission()` entries without a native binding).
            let bound_refs: Vec<String> = state
                .native_bindings
                .iter()
                .filter(|(pref, b)| {
                    b.provider_id == provider_id
                        && state.arbiter.get(pref).is_some_and(|p| {
                            p.session_ref.agent_id == session.agent_id
                                && p.session_ref.session == session.session
                                && matches!(
                                    p.outcome,
                                    PermissionOutcome::Pending | PermissionOutcome::Unknown
                                )
                        })
                })
                .map(|(pref, _)| pref.clone())
                .collect();
            for pref in bound_refs {
                if active_refs.contains(&pref) {
                    continue;
                }
                if state.in_flight.contains_key(&pref) {
                    continue;
                }
                if let Some(mut perm) = state.arbiter.get(&pref).cloned() {
                    let stale_runtime = !is_running
                        || perm.session_instance_id != session_instance_id
                        || perm.runtime_generation != runtime_generation;
                    let next_outcome = if stale_runtime {
                        PermissionOutcome::Expired
                    } else {
                        if perm.outcome == PermissionOutcome::Unknown {
                            resolved_any_unknown = true;
                        }
                        PermissionOutcome::Resolved
                    };
                    perm.outcome = next_outcome;
                    perm.revision = perm.revision.saturating_add(1);
                    state.revision = state.revision.saturating_add(1);
                    state.arbiter.insert(perm.clone());
                    let s_scope =
                        session_scope(&session.agent_id, &session.session, Some(provider_id));
                    let c_scope = perm.conversation_ref.map(conversation_scope);
                    events_to_publish.push((
                        s_scope,
                        c_scope,
                        CodingAgentEventPayload::PermissionResolved {
                            permission_ref: perm.permission_ref,
                            revision: perm.revision,
                            outcome: next_outcome,
                            resolved_choice_id: perm.resolved_choice_id,
                            winner_request_id: perm.winner_request_id,
                        },
                    ));
                }
            }

            // 4. Retire matching fallback when superseded by a structured
            // request OR when the runtime is no longer waiting on permission.
            let stale_fallbacks: Vec<String> = state
                .list_for_session(&session.agent_id, &session.session, false)
                .into_iter()
                .filter(|p| {
                    p.provider_id == provider_id
                        && p.permission_ref.starts_with("fallback:")
                        && (has_structured_pending
                            || !waiting_permission
                            || p.runtime_generation != runtime_generation
                            || p.session_instance_id != session_instance_id)
                })
                .map(|p| p.permission_ref.clone())
                .collect();
            for fb_ref in stale_fallbacks {
                if let Some(mut fb) = state.arbiter.get(&fb_ref).cloned() {
                    let outcome = if !is_running
                        || fb.runtime_generation != runtime_generation
                        || fb.session_instance_id != session_instance_id
                    {
                        PermissionOutcome::Expired
                    } else {
                        PermissionOutcome::Resolved
                    };
                    fb.outcome = outcome;
                    fb.revision = fb.revision.saturating_add(1);
                    state.revision = state.revision.saturating_add(1);
                    state.arbiter.insert(fb.clone());
                    let s_scope =
                        session_scope(&session.agent_id, &session.session, Some(provider_id));
                    let c_scope = fb.conversation_ref.map(conversation_scope);
                    events_to_publish.push((
                        s_scope,
                        c_scope,
                        CodingAgentEventPayload::PermissionResolved {
                            permission_ref: fb.permission_ref,
                            revision: fb.revision,
                            outcome,
                            resolved_choice_id: None,
                            winner_request_id: None,
                        },
                    ));
                }
            }

            // 5. Materialize honest read-only fallback ONLY when waiting and
            // no structured pending request exists for this runtime.
            if waiting_permission && !has_structured_pending && active_refs.is_empty() {
                let already_exists = state
                    .arbiter
                    .get(&fallback_ref)
                    .is_some_and(|p| p.outcome == PermissionOutcome::Pending);
                if !already_exists {
                    let (action_kind, action_description, detail) = if is_headless_transport {
                        (
                            "headless_permission_unavailable".to_string(),
                            "Permission approval unavailable for headless runtime".to_string(),
                            "No interactive terminal is attached to this headless runtime. Cancel the turn or recover via explicit resume.".to_string(),
                        )
                    } else {
                        let d = match discovery {
                            Discovery::Present { observation } => {
                                observation.waiting_reason.clone().unwrap_or_else(|| {
                                    "provider is waiting for permission approval in native terminal"
                                        .to_string()
                                })
                            }
                            _ => "provider is waiting for permission approval in native terminal"
                                .to_string(),
                        };
                        (
                            "native_terminal_prompt".to_string(),
                            "Permission required in native terminal".to_string(),
                            d,
                        )
                    };
                    let req = PermissionRequest {
                        permission_ref: fallback_ref.clone(),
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
                        action_kind,
                        action_description,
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
                    state.refs.insert(fallback_ref);
                    state.arbiter.insert(req.clone());
                    let s_scope =
                        session_scope(&session.agent_id, &session.session, Some(provider_id));
                    let c_scope = req.conversation_ref.clone().map(conversation_scope);
                    events_to_publish.push((
                        s_scope,
                        c_scope,
                        CodingAgentEventPayload::PermissionRequested {
                            permission: Box::new(req),
                        },
                    ));
                }
            }
        }

        if resolved_any_unknown {
            self.receipts
                .mark_reconciled_for_session(session, provider_id);
        }

        for (s_scope, c_scope, payload) in events_to_publish {
            self.event_stream.publish(&s_scope, None, payload.clone());
            if let Some(conv_scope) = c_scope {
                self.event_stream.publish(&conv_scope, None, payload);
            }
        }

        let state = match self.permissions.lock() {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        state
            .list_for_session(&session.agent_id, &session.session, true)
            .into_iter()
            .filter(|p| {
                p.provider_id == provider_id
                    && matches!(
                        p.outcome,
                        PermissionOutcome::Pending | PermissionOutcome::Unknown
                    )
            })
            .cloned()
            .collect()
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
            let active_perms = match eff_sess_inst {
                Some(inst) => {
                    self.sync_provider_permissions(
                        target,
                        inst,
                        &id,
                        rt_gen,
                        &discovery,
                        observed_at_ms,
                    )
                    .await
                }
                None => Vec::new(),
            };
            let active_perm = active_perms
                .iter()
                .find(|p| p.outcome == PermissionOutcome::Unknown)
                .or_else(|| active_perms.iter().find(|p| !p.read_only_fallback))
                .or_else(|| active_perms.first())
                .cloned();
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

    pub async fn permissions_v1(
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
        let session = SessionRef {
            agent_id: req.session_ref.agent_id.clone(),
            session: req.session_ref.session.clone(),
        };
        let now = now_ms();
        let sync_ids: Vec<String> = match req.provider_id.as_deref() {
            Some(id) => {
                let canonical = self.canonical_provider_key(id);
                if self.providers.contains_key(canonical) {
                    vec![canonical.to_string()]
                } else {
                    Vec::new()
                }
            }
            None => self.providers.keys().cloned().collect(),
        };
        for pid in sync_ids {
            if let Ok(provider) = self.provider(&pid) {
                let discovery = provider
                    .status(&session)
                    .await
                    .unwrap_or(Discovery::Unknown);
                let rt_id = match &discovery {
                    Discovery::Present { observation } => {
                        Some(observation.runtime_ref.runtime_instance_id.as_str())
                    }
                    _ => None,
                };
                let eff_inst = match &discovery {
                    Discovery::Present { observation } => {
                        Some(observation.runtime_ref.session_instance_id.as_str())
                    }
                    _ => session_instance_id,
                };
                if let Some(inst) = eff_inst {
                    let (rt_gen, _) = self.tracker.observe(
                        &session.agent_id,
                        &session.session,
                        &pid,
                        Some(inst),
                        rt_id,
                        &Self::observation_fingerprint(&discovery, false, None),
                    );
                    let _ = self
                        .sync_provider_permissions(&session, inst, &pid, rt_gen, &discovery, now)
                        .await;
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
            observed_at_ms: now,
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
        let provider_id = envelope.provider_id.as_str();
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
        let active_perms = self
            .sync_provider_permissions(
                authority.session,
                authority.instance,
                provider_id,
                rt_gen,
                &discovery,
                now,
            )
            .await;
        let active_perm = active_perms
            .iter()
            .find(|p| p.outcome == PermissionOutcome::Unknown)
            .or_else(|| active_perms.iter().find(|p| !p.read_only_fallback))
            .or_else(|| active_perms.first())
            .cloned();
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
            provider_id: req.envelope.provider_id.as_str().to_string(),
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
                req.envelope.provider_id.as_str(),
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
            provider_id: req.envelope.provider_id.as_str().to_string(),
            indeterminate: ReceiptOutcome::enter(Ok(EnterOutcome::Indeterminate)),
        }) {
            Ok(Admission::Started(a)) => a,
            Ok(Admission::Replay(..)) => return Err(Refusal::Conflict),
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
            Ok(provider) => provider.enter_detailed(&target).await,
            Err(r) => Err(crate::RefusalDetail::from(r)),
        };
        let detail = provider_result.as_ref().err().cloned();
        let plain_result = provider_result.map_err(|d| d.refusal);
        let wrapped = ReceiptOutcome::enter(plain_result.clone());
        attempt.record_with_detail(&wrapped, detail.clone())?;
        let stored = self.receipts.lookup(
            authority.caller,
            authority.session,
            &req.envelope.request_id,
            Some(ReceiptOperation::Enter),
        )?;
        let (runtime_ref, binding, rt_gen, control_mode, control_transport) = match &plain_result {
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
                if let Some(d) = detail {
                    let msg = format!(
                        "{}: {} (remediation: {})",
                        d.reason,
                        d.message.unwrap_or_else(|| d.refusal.to_string()),
                        d.remediation
                    );
                    let mut err = refusal_to_coding_agent_error(d.refusal, &msg);
                    err.retryable = d.retryable;
                    err
                } else {
                    refusal_to_coding_agent_error(
                        plain_result.err().unwrap_or(Refusal::BackendError),
                        "enter failed",
                    )
                },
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
                req.envelope.provider_id.as_str(),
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
                provider_id: req.envelope.provider_id.as_str().to_string(),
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
            provider_id: req.envelope.provider_id.as_str().to_string(),
            indeterminate: ReceiptOutcome::submit(Ok(SubmitOutcome::Indeterminate)),
        }) {
            Ok(Admission::Started(a)) => a,
            Ok(Admission::Replay(..)) => return Err(Refusal::Conflict),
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

        let outcome = match self.provider(req.envelope.provider_id.as_str()) {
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
                req.envelope.provider_id.as_str(),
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
                    provider_id: req.envelope.provider_id.as_str().to_string(),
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
            provider_id: req.envelope.provider_id.as_str().to_string(),
            indeterminate: ReceiptOutcome::cancel(Ok(CancelOutcome::Indeterminate)),
        }) {
            Ok(Admission::Started(a)) => a,
            Ok(Admission::Replay(..)) => return Err(Refusal::Conflict),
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

        let outcome = match self.provider(req.envelope.provider_id.as_str()) {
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
                req.envelope.provider_id.as_str(),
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
                provider_id: req.envelope.provider_id.as_str().to_string(),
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
            provider_id: req.envelope.provider_id.as_str().to_string(),
            indeterminate: ReceiptOutcome::exit(Ok(ExitOutcome::Indeterminate)),
        }) {
            Ok(Admission::Started(a)) => a,
            Ok(Admission::Replay(..)) => return Err(Refusal::Conflict),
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

        let outcome = match self.provider(req.envelope.provider_id.as_str()) {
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
        let reject_resp = |code: CodingAgentErrorCode,
                           msg: &str,
                           perm: Option<PermissionRequest>,
                           already_resolved: bool,
                           rt_gen: Option<u64>| {
            let err = CodingAgentError::new(code, msg, false);
            let receipt = rejected_receipt(
                authority.caller,
                CodingAgentOperation::PermissionRespond,
                &req.envelope,
                authority.instance,
                rt_gen,
                fp.clone(),
                err.clone(),
            );
            PermissionRespondResponseV1 {
                contract_version: 1,
                receipt,
                permission: perm,
                already_resolved,
                error: Some(err),
            }
        };

        // 1. Validate envelope identity and explicit authorization.
        if authority.caller.is_empty() {
            return Ok(reject_resp(
                CodingAgentErrorCode::Forbidden,
                "actor is not authorized to respond to permission requests",
                None,
                false,
                req.envelope.expected_runtime_generation,
            ));
        }
        if req.envelope.session_ref.agent_id != authority.session.agent_id
            || req.envelope.session_ref.session != authority.session.session
            || req.envelope.expected_session_instance_id != authority.instance
        {
            return Ok(reject_resp(
                CodingAgentErrorCode::StaleBinding,
                "permission respond envelope does not match live Session incarnation",
                None,
                false,
                req.envelope.expected_runtime_generation,
            ));
        }
        if let Some(expected_perm) = req.envelope.expected_permission_ref.as_deref() {
            if expected_perm != req.permission_ref {
                return Ok(reject_resp(
                    CodingAgentErrorCode::InvalidInput,
                    "expected_permission_ref does not match permission_ref",
                    None,
                    false,
                    req.envelope.expected_runtime_generation,
                ));
            }
        }

        // 2. Durable idempotency check BEFORE any provider interaction.
        if let Some(existing) = self.receipts.lookup(
            authority.caller,
            authority.session,
            &req.envelope.request_id,
            Some(ReceiptOperation::PermissionRespond),
        )? {
            if existing.payload_sha256 != fp {
                let mut err = CodingAgentError::new(
                    CodingAgentErrorCode::Conflict,
                    "request_id was already used with a different payload fingerprint",
                    false,
                )
                .with_receipt_id(req.envelope.request_id.clone());
                let receipt = rejected_receipt(
                    authority.caller,
                    CodingAgentOperation::PermissionRespond,
                    &req.envelope,
                    authority.instance,
                    req.envelope.expected_runtime_generation,
                    fp.clone(),
                    err.clone(),
                );
                let perm = self
                    .permissions
                    .lock()
                    .ok()
                    .and_then(|s| s.arbiter.get(&req.permission_ref).cloned());
                err.message =
                    "request_id was already used with a different payload fingerprint".into();
                return Ok(PermissionRespondResponseV1 {
                    contract_version: 1,
                    receipt,
                    permission: perm,
                    already_resolved: false,
                    error: Some(err),
                });
            }
            let perm = self
                .permissions
                .lock()
                .ok()
                .and_then(|s| s.arbiter.get(&req.permission_ref).cloned());
            let rt_gen = self.tracker.current_generation(
                &authority.session.agent_id,
                &authority.session.session,
                req.envelope.provider_id.as_str(),
            );
            let receipt = receipt_record_to_command_receipt(&existing, rt_gen, true);
            let err = receipt.error.clone();
            let already_resolved = perm
                .as_ref()
                .is_some_and(|p| p.outcome == PermissionOutcome::Resolved);
            return Ok(PermissionRespondResponseV1 {
                contract_version: 1,
                receipt,
                permission: perm,
                already_resolved,
                error: err,
            });
        }

        // 3. Refresh live provider permissions and check runtime control mode.
        let mut live_observe_only = false;
        if let Ok(provider) = self.provider(req.envelope.provider_id.as_str()) {
            let discovery = provider
                .status(authority.session)
                .await
                .unwrap_or(Discovery::Unknown);
            if let Discovery::Present { ref observation } = discovery {
                live_observe_only =
                    observation.control_mode == Some(RuntimeControlMode::ObservationOnly);
            }
            let rt_id = match &discovery {
                Discovery::Present { observation } => {
                    Some(observation.runtime_ref.runtime_instance_id.as_str())
                }
                _ => None,
            };
            let (rt_gen, _) = self.tracker.observe(
                &authority.session.agent_id,
                &authority.session.session,
                req.envelope.provider_id.as_str(),
                Some(authority.instance),
                rt_id,
                &Self::observation_fingerprint(&discovery, false, None),
            );
            let _ = self
                .sync_provider_permissions(
                    authority.session,
                    authority.instance,
                    req.envelope.provider_id.as_str(),
                    rt_gen,
                    &discovery,
                    now,
                )
                .await;
        }

        // 4. Short critical section: inspect arbiter preconditions and claim
        // single-winner `in_flight` CAS slot BEFORE any `.await`.
        enum Precheck {
            DispatchNative(NativePermissionBinding, Box<PermissionRequest>),
            CommitSynthetic,
            Immediate(Box<PermissionRespondResponseV1>),
        }

        let precheck = {
            let mut state = self.permissions.lock().map_err(|_| Refusal::BackendError)?;
            let binding_opt = state.native_bindings.get(&req.permission_ref).cloned();
            let Some(perm) = state.arbiter.get(&req.permission_ref).cloned() else {
                drop(state);
                let resp = reject_resp(
                    CodingAgentErrorCode::NotFound,
                    "permission_ref not found",
                    None,
                    false,
                    req.envelope.expected_runtime_generation,
                );
                let _ = self.receipts.record_permission_receipt(
                    authority.caller,
                    &req.envelope.request_id,
                    fp,
                    authority.session,
                    authority.instance,
                    req.envelope.provider_id.as_str(),
                    Err(Refusal::NotFound),
                );
                return Ok(resp);
            };
            let perm_rt_gen = perm.runtime_generation;
            if perm.provider_id != req.envelope.provider_id.as_str()
                || perm.session_ref.agent_id != req.envelope.session_ref.agent_id
                || perm.session_ref.session != req.envelope.session_ref.session
                || perm.session_instance_id != req.envelope.expected_session_instance_id
                || req
                    .envelope
                    .expected_runtime_generation
                    .is_some_and(|g| g != perm_rt_gen)
                || req
                    .envelope
                    .expected_conversation_ref
                    .as_ref()
                    .is_some_and(|c| perm.conversation_ref.as_ref() != Some(c))
            {
                Precheck::Immediate(Box::new(reject_resp(
                    CodingAgentErrorCode::StaleBinding,
                    "permission response does not match live Session/runtime/conversation binding",
                    Some(perm),
                    false,
                    req.envelope.expected_runtime_generation,
                )))
            } else if live_observe_only && binding_opt.is_some() {
                Precheck::Immediate(Box::new(reject_resp(
                    CodingAgentErrorCode::Unsupported,
                    "observe-only runtime does not allow remote permission responses",
                    Some(perm),
                    false,
                    Some(perm_rt_gen),
                )))
            } else if perm.read_only_fallback {
                Precheck::Immediate(Box::new(reject_resp(
                    CodingAgentErrorCode::Unsupported,
                    "permission request is read-only fallback and cannot be answered remotely",
                    Some(perm),
                    false,
                    Some(perm_rt_gen),
                )))
            } else if perm.outcome == PermissionOutcome::Resolved {
                let is_winner_replay = perm.winner_request_id.as_deref()
                    == Some(req.envelope.request_id.as_str())
                    && perm.resolved_choice_id.as_deref() == Some(req.choice_id.as_str());
                if is_winner_replay {
                    let resp = state.arbiter.respond(authority.caller, true, req, now);
                    Precheck::Immediate(Box::new(resp))
                } else {
                    Precheck::Immediate(Box::new(reject_resp(
                        CodingAgentErrorCode::Conflict,
                        "permission request already resolved by another decision",
                        Some(perm),
                        true,
                        Some(perm_rt_gen),
                    )))
                }
            } else if perm.outcome == PermissionOutcome::Unknown {
                Precheck::Immediate(Box::new(reject_resp(
                    CodingAgentErrorCode::Indeterminate,
                    "permission decision outcome is unknown; reconcile before retrying",
                    Some(perm),
                    false,
                    Some(perm_rt_gen),
                )))
            } else if perm.outcome == PermissionOutcome::Expired
                || perm.expires_at_ms.is_some_and(|exp| now >= exp)
            {
                let mut expired = perm;
                expired.outcome = PermissionOutcome::Expired;
                state.arbiter.insert(expired.clone());
                Precheck::Immediate(Box::new(reject_resp(
                    CodingAgentErrorCode::Expired,
                    "permission request has expired",
                    Some(expired),
                    false,
                    Some(perm_rt_gen),
                )))
            } else if req
                .envelope
                .expected_revision
                .is_some_and(|rev| rev != perm.revision)
            {
                Precheck::Immediate(Box::new(reject_resp(
                    CodingAgentErrorCode::Conflict,
                    "permission request revision mismatch",
                    Some(perm),
                    false,
                    Some(perm_rt_gen),
                )))
            } else if !perm.choices.iter().any(|c| c.choice_id == req.choice_id) {
                Precheck::Immediate(Box::new(reject_resp(
                    CodingAgentErrorCode::InvalidInput,
                    "choice_id is not one of the provider-supported choices",
                    Some(perm),
                    false,
                    Some(perm_rt_gen),
                )))
            } else if state.in_flight.contains_key(&req.permission_ref) {
                Precheck::Immediate(Box::new(reject_resp(
                    CodingAgentErrorCode::Conflict,
                    "another permission decision is currently in flight",
                    Some(perm),
                    false,
                    Some(perm_rt_gen),
                )))
            } else if let Some(binding) = binding_opt {
                state
                    .in_flight
                    .insert(req.permission_ref.clone(), req.envelope.request_id.clone());
                Precheck::DispatchNative(binding, Box::new(perm))
            } else {
                Precheck::CommitSynthetic
            }
        };

        let (response, decision_result, should_emit_resolved) = match precheck {
            Precheck::Immediate(resp) => {
                let err_refusal = resp.error.as_ref().map(|err| match err.code {
                    CodingAgentErrorCode::Unsupported => Refusal::Unsupported,
                    CodingAgentErrorCode::Forbidden => Refusal::Forbidden,
                    CodingAgentErrorCode::InvalidInput => Refusal::InvalidArgument,
                    CodingAgentErrorCode::NotFound => Refusal::NotFound,
                    _ => Refusal::Conflict,
                });
                let result = match err_refusal {
                    Some(r) => Err(r),
                    None => Ok(PermissionDecisionOutcome {
                        permission_ref: req.permission_ref.clone(),
                        choice_id: req.choice_id.clone(),
                        already_resolved: resp.already_resolved,
                        indeterminate: false,
                    }),
                };
                if resp
                    .error
                    .as_ref()
                    .is_some_and(|e| e.code != CodingAgentErrorCode::Indeterminate)
                    || resp.error.is_none()
                {
                    let _ = self.receipts.record_permission_receipt(
                        authority.caller,
                        &req.envelope.request_id,
                        fp,
                        authority.session,
                        authority.instance,
                        req.envelope.provider_id.as_str(),
                        result,
                    );
                }
                return Ok(*resp);
            }
            Precheck::CommitSynthetic => {
                let resp = {
                    let mut state = self.permissions.lock().map_err(|_| Refusal::BackendError)?;
                    let r = state.arbiter.respond(authority.caller, true, req, now);
                    if r.error.is_none() && !r.already_resolved {
                        state.revision = state.revision.saturating_add(1);
                    }
                    r
                };
                let decision_result = if let Some(ref err) = resp.error {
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
                        already_resolved: resp.already_resolved,
                        indeterminate: false,
                    })
                };
                let emit = resp.error.is_none() && !resp.already_resolved;
                (resp, decision_result, emit)
            }
            Precheck::DispatchNative(binding, perm_snapshot) => {
                let perm_snapshot = *perm_snapshot;
                // Durably admit the attempt BEFORE awaiting provider I/O so a
                // mid-flight crash or drop recovers as `Indeterminate` rather
                // than silently losing the receipt (#5755).
                let attempt = match self.receipts.admit(AttemptContext {
                    caller: authority.caller.to_owned(),
                    operation: ReceiptOperation::PermissionRespond,
                    operation_request_id: req.envelope.request_id.clone(),
                    payload_sha256: fp.clone(),
                    session: authority.session.clone(),
                    session_instance_id: authority.instance.to_owned(),
                    provider_id: req.envelope.provider_id.as_str().to_string(),
                    indeterminate: ReceiptOutcome::PermissionRespond(Ok(
                        PermissionDecisionOutcome {
                            permission_ref: req.permission_ref.clone(),
                            choice_id: req.choice_id.clone(),
                            already_resolved: false,
                            indeterminate: true,
                        },
                    )),
                }) {
                    Ok(Admission::Started(a)) => a,
                    Ok(Admission::Replay(..)) => {
                        if let Ok(mut state) = self.permissions.lock() {
                            state.in_flight.remove(&req.permission_ref);
                        }
                        return Err(Refusal::Conflict);
                    }
                    Err(r) => {
                        if let Ok(mut state) = self.permissions.lock() {
                            state.in_flight.remove(&req.permission_ref);
                        }
                        let err = refusal_to_coding_agent_error(r, &r.to_string());
                        return Ok(reject_resp(
                            err.code,
                            &err.message,
                            Some(perm_snapshot),
                            false,
                            Some(binding.runtime_generation),
                        ));
                    }
                };

                let guarded = GuardedRuntime {
                    runtime_ref: RuntimeRef {
                        target: authority.session.clone(),
                        session_instance_id: authority.instance.to_string(),
                        runtime_instance_id: binding.runtime_instance_id.clone(),
                        provider_id: binding.provider_id.clone(),
                    },
                    expected_conversation_ref: perm_snapshot
                        .conversation_ref
                        .as_ref()
                        .map(from_wire_conversation_ref),
                };
                let provider_res = match self.provider(&binding.provider_id) {
                    Ok(provider) => {
                        provider
                            .respond_permission(&guarded, &binding.native_key, &req.choice_id)
                            .await
                    }
                    Err(r) => Err(r),
                };

                let (r, dec, emit) = {
                    let mut state = self.permissions.lock().map_err(|_| Refusal::BackendError)?;
                    state.in_flight.remove(&req.permission_ref);

                    match provider_res {
                        Ok(NativePermissionResponseOutcome::Confirmed { .. }) => {
                            let r = state.arbiter.respond(authority.caller, true, req, now);
                            if r.error.is_none() && !r.already_resolved {
                                state.revision = state.revision.saturating_add(1);
                            }
                            let dec = if r.error.is_none() {
                                Ok(PermissionDecisionOutcome {
                                    permission_ref: req.permission_ref.clone(),
                                    choice_id: req.choice_id.clone(),
                                    already_resolved: r.already_resolved,
                                    indeterminate: false,
                                })
                            } else {
                                Err(Refusal::Conflict)
                            };
                            let emit = r.error.is_none() && !r.already_resolved;
                            (r, dec, emit)
                        }
                        Ok(NativePermissionResponseOutcome::Unknown { detail }) => {
                            let mut updated = perm_snapshot;
                            updated.outcome = PermissionOutcome::Unknown;
                            updated.revision = updated.revision.saturating_add(1);
                            state.revision = state.revision.saturating_add(1);
                            state.arbiter.insert(updated.clone());
                            let err = CodingAgentError::new(
                                CodingAgentErrorCode::Indeterminate,
                                detail,
                                false,
                            )
                            .with_receipt_id(req.envelope.request_id.clone());
                            let r = PermissionRespondResponseV1 {
                                contract_version: 1,
                                receipt: nession_protocol::contracts::coding_agent::CommandReceipt {
                                    request_id: req.envelope.request_id.clone(),
                                    idempotency_key: format!(
                                        "{}:{}",
                                        authority.caller, req.envelope.request_id
                                    ),
                                    payload_fingerprint: fp.clone(),
                                    operation: CodingAgentOperation::PermissionRespond,
                                    session_ref: req.envelope.session_ref.clone(),
                                    session_instance_id: authority.instance.to_string(),
                                    runtime_generation: Some(updated.runtime_generation),
                                    conversation_ref: updated.conversation_ref.clone(),
                                    transport_ack: nession_protocol::contracts::coding_agent::TransportAckStatus::Admitted,
                                    native_submit: nession_protocol::contracts::coding_agent::NativeSubmitStatus::Unknown,
                                    execution_outcome: nession_protocol::contracts::coding_agent::ExecutionOutcome::Unknown,
                                    replayed: false,
                                    reconciled: false,
                                    recorded_at_ms: now,
                                    error: Some(err.clone()),
                                },
                                permission: Some(updated),
                                already_resolved: false,
                                error: Some(err),
                            };
                            let dec = Ok(PermissionDecisionOutcome {
                                permission_ref: req.permission_ref.clone(),
                                choice_id: req.choice_id.clone(),
                                already_resolved: false,
                                indeterminate: true,
                            });
                            (r, dec, true)
                        }
                        Ok(NativePermissionResponseOutcome::AlreadyResolved) => {
                            let mut updated = perm_snapshot;
                            updated.outcome = PermissionOutcome::Resolved;
                            updated.revision = updated.revision.saturating_add(1);
                            state.revision = state.revision.saturating_add(1);
                            state.arbiter.insert(updated.clone());
                            let r = reject_resp(
                                CodingAgentErrorCode::Conflict,
                                "permission request was already resolved externally",
                                Some(updated),
                                true,
                                Some(binding.runtime_generation),
                            );
                            (r, Err(Refusal::Conflict), true)
                        }
                        Ok(NativePermissionResponseOutcome::Expired) => {
                            let mut updated = perm_snapshot;
                            updated.outcome = PermissionOutcome::Expired;
                            updated.revision = updated.revision.saturating_add(1);
                            state.revision = state.revision.saturating_add(1);
                            state.arbiter.insert(updated.clone());
                            let r = reject_resp(
                                CodingAgentErrorCode::Expired,
                                "permission request has expired",
                                Some(updated),
                                false,
                                Some(binding.runtime_generation),
                            );
                            (r, Err(Refusal::Conflict), true)
                        }
                        Err(refusal) => {
                            let err = refusal_to_coding_agent_error(refusal, &refusal.to_string());
                            let r = reject_resp(
                                err.code,
                                &err.message,
                                Some(perm_snapshot),
                                false,
                                Some(binding.runtime_generation),
                            );
                            (r, Err(refusal), false)
                        }
                    }
                };
                // Record final outcome via the admitted attempt (transient
                // `Unavailable`/`BackendError` clears the key automatically).
                let _ = attempt.record(&ReceiptOutcome::PermissionRespond(dec));

                if emit {
                    if let Some(ref perm) = r.permission {
                        let s_scope = session_scope(
                            &authority.session.agent_id,
                            &authority.session.session,
                            Some(req.envelope.provider_id.as_str()),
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
                            self.event_stream.publish(
                                &conversation_scope(conv.clone()),
                                None,
                                payload,
                            );
                        }
                    }
                }
                return Ok(r);
            }
        };

        // Persist durable receipt (transient `Unavailable`/`BackendError` do
        // not poison `operation_request_id`).
        let should_persist = match &decision_result {
            Err(refusal) => !crate::is_transient_infrastructure_refusal(*refusal),
            Ok(_) => true,
        };
        if should_persist {
            let _ = self.receipts.record_permission_receipt(
                authority.caller,
                &req.envelope.request_id,
                fp,
                authority.session,
                authority.instance,
                req.envelope.provider_id.as_str(),
                decision_result,
            );
        }

        if should_emit_resolved {
            if let Some(ref perm) = response.permission {
                let s_scope = session_scope(
                    &authority.session.agent_id,
                    &authority.session.session,
                    Some(req.envelope.provider_id.as_str()),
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

#[derive(Debug, Clone)]
pub(crate) struct NativePermissionBinding {
    pub(crate) native_key: String,
    pub(crate) provider_id: String,
    pub(crate) runtime_instance_id: String,
    pub(crate) runtime_generation: u64,
    #[allow(dead_code)]
    pub(crate) has_interactive_terminal: bool,
}

pub(crate) struct PermissionState {
    pub(crate) arbiter: PermissionArbiter,
    pub(crate) refs: BTreeSet<String>,
    pub(crate) native_bindings: HashMap<String, NativePermissionBinding>,
    pub(crate) in_flight: HashMap<String, String>,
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
            .filter(|p| {
                include_resolved
                    || matches!(
                        p.outcome,
                        PermissionOutcome::Pending | PermissionOutcome::Unknown
                    )
            })
            .collect()
    }
}

impl Default for PermissionState {
    fn default() -> Self {
        Self {
            arbiter: PermissionArbiter::new(),
            refs: BTreeSet::new(),
            native_bindings: HashMap::new(),
            in_flight: HashMap::new(),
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
