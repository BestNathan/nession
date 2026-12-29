//! Session authority and admission for the common Coding Agent service.

use std::{future::Future, sync::Arc};

use nession_coding_agent::{
    protocol::{
        cancel::v1::CancelArguments,
        conversations::v2::ConversationsArguments,
        enter::v1::{EnterAction, EnterArguments},
        exit::v1::ExitArguments,
        messages::v2::MessagesArguments,
        providers::v2::ProvidersArguments,
        status::v1::{ProviderStatus, StatusArguments},
        submit::v1::SubmitArguments,
    },
    CancelOutcome, CancelTarget, CodingAgentService, Endpoint, EnterMode, EnterOutcome,
    EnterTarget, ExitOutcome, GuardedRuntime, HistoryPage, HistoryQuery, HistoryScopeResolver,
    HistorySelector, MessagePage, MessageQuery, MutationAuthority, Provider, ProviderDescriptor,
    ReceiptStore, Refusal, RuntimeRef, SessionRef, SubmitOutcome,
};
use nession_common::extension::AgentExtension;
use nession_protocol::{
    contracts::session::v1::validate_session_name, IdentityError, ProtocolDescriptor,
};
use serde_json::{json, Value};
use tokio::sync::oneshot;

use crate::{
    coding_agent_observer::{CodingAgentObserver, CodingAgentObserverHandle},
    execution::{MutationLane, ResourceKey},
    session::events::SessionEventProducer,
    tmux::manager::SessionManager,
};

pub struct CodingAgentEndpoint {
    agent_id: String,
    tmux: Arc<SessionManager>,
    lane: MutationLane,
    service: Arc<CodingAgentService>,
    event_producer: Option<Arc<SessionEventProducer>>,
    observer: std::sync::OnceLock<CodingAgentObserverHandle>,
}

impl CodingAgentEndpoint {
    pub fn new(
        agent_id: &str,
        tmux: Arc<SessionManager>,
        lane: MutationLane,
        providers: impl IntoIterator<Item = Arc<dyn Provider>>,
        history_scopes: Arc<dyn HistoryScopeResolver>,
    ) -> Result<Self, Refusal> {
        Self::new_with_receipt_store(
            agent_id,
            tmux,
            lane,
            providers,
            history_scopes,
            Arc::new(ReceiptStore::in_memory()),
        )
    }

    pub fn new_with_receipt_store(
        agent_id: &str,
        tmux: Arc<SessionManager>,
        lane: MutationLane,
        providers: impl IntoIterator<Item = Arc<dyn Provider>>,
        history_scopes: Arc<dyn HistoryScopeResolver>,
        receipts: Arc<ReceiptStore>,
    ) -> Result<Self, Refusal> {
        Ok(Self {
            agent_id: agent_id.into(),
            tmux,
            lane,
            service: Arc::new(CodingAgentService::with_receipt_store(
                agent_id,
                providers,
                history_scopes,
                receipts,
            )?),
            event_producer: None,
            observer: std::sync::OnceLock::new(),
        })
    }

    /// Attach the shared Agent [`SessionEventProducer`] so coding-agent
    /// binding and execution transitions emit canonical durable events (#5581 SC-02).
    pub fn with_event_producer(mut self, producer: Arc<SessionEventProducer>) -> Self {
        self.event_producer = Some(producer);
        self
    }

    /// Attach the single continuous [`CodingAgentObserverHandle`] (#5707).
    pub fn attach_observer(&self, handle: CodingAgentObserverHandle) {
        let _ = self.observer.set(handle);
    }

    /// Access the shared [`CodingAgentService`] (used by [`CodingAgentObserver`]).
    pub fn service(&self) -> &Arc<CodingAgentService> {
        &self.service
    }

    /// Access the attached [`CodingAgentObserver`], if composed.
    pub fn observer(&self) -> Option<&Arc<CodingAgentObserver>> {
        self.observer.get().map(CodingAgentObserverHandle::observer)
    }

    /// Trigger a non-blocking coalesced reconciliation for `session_name`.
    pub fn notify_session_changed(&self, session_name: &str) {
        if let Some(handle) = self.observer.get() {
            handle.notify_session_changed(session_name);
        }
    }

    fn verify_owner(&self, agent_id: &str) -> Result<(), Refusal> {
        if agent_id != self.agent_id {
            return Err(Refusal::Forbidden);
        }
        Ok(())
    }

    fn session_target(&self, agent_id: String, session: String) -> Result<SessionRef, Refusal> {
        self.verify_owner(&agent_id)?;
        let normalized = nession_coding_agent::normalize_session_target(&agent_id, &session)?;
        validate_session_name(&normalized).map_err(|_| Refusal::InvalidArgument)?;
        Ok(SessionRef {
            agent_id,
            session: normalized,
        })
    }

    pub(crate) async fn dispatch(&self, wire: &str, payload: Value) -> Option<Value> {
        nession_coding_agent::dispatch_websocket(self, wire, payload)
            .await
            .map(|result| match result {
                Ok(value) => value,
                Err(refusal) => json!({ "error": refusal.code(), "available": false }),
            })
    }

    async fn mutate<T, F, Fut>(&self, target: SessionRef, execute: F) -> Result<T, Refusal>
    where
        T: Send + 'static,
        F: FnOnce(AdmittedMutation) -> Fut + Send + 'static,
        Fut: Future<Output = Result<T, Refusal>> + Send + 'static,
    {
        let (reply, wait) = oneshot::channel();
        let tmux = Arc::clone(&self.tmux);
        let service = Arc::clone(&self.service);
        let event_producer = self.event_producer.clone();
        let key = ResourceKey::Session(target.session.clone());
        self.lane
            .try_enqueue(
                key,
                Box::pin(async move {
                    // Dropping the wait before admission never starts a write.
                    if reply.is_closed() {
                        return;
                    }
                    let result = match observed_instance(&tmux, &target).await {
                        Ok(Some(instance)) => {
                            execute(AdmittedMutation {
                                target,
                                instance,
                                service,
                                event_producer,
                            })
                            .await
                        }
                        Ok(None) => Err(Refusal::Conflict),
                        Err(refusal) => Err(refusal),
                    };
                    let _ = reply.send(result);
                }),
            )
            .await
            .map_err(|_| Refusal::Unavailable)?;
        wait.await.map_err(|_| Refusal::BackendError)?
    }
}

async fn observed_instance(
    tmux: &SessionManager,
    target: &SessionRef,
) -> Result<Option<String>, Refusal> {
    tmux.tmux_dep()
        .ops()
        .list_sessions_observing()
        .await
        .map_err(|_| Refusal::Unavailable)?
        .into_iter()
        .find(|session| session.name == target.session)
        .map(|session| session.instance_id)
        .ok_or(Refusal::NotFound)
}

struct AdmittedMutation {
    target: SessionRef,
    instance: String,
    service: Arc<CodingAgentService>,
    event_producer: Option<Arc<SessionEventProducer>>,
}

impl AdmittedMutation {
    fn authority(&self) -> MutationAuthority<'_> {
        // Nession's current endpoints grant one operator authority for the
        // named Agent. Caller-supplied WebSocket client IDs are not principals.
        // The same scope covers that operator's relayed and direct retries.
        MutationAuthority {
            caller: &self.target.agent_id,
            session: &self.target,
            instance: &self.instance,
        }
    }
}

pub struct CodingAgentExtension(pub Arc<CodingAgentEndpoint>);

#[async_trait::async_trait]
impl AgentExtension for CodingAgentExtension {
    fn name(&self) -> &'static str {
        nession_coding_agent::protocol::OWNER
    }

    fn descriptors(&self) -> Result<Vec<ProtocolDescriptor>, IdentityError> {
        nession_coding_agent::protocol::descriptors()
    }

    async fn handle_command(&self, wire: &str, mut payload: Value) -> anyhow::Result<Value> {
        // The existing Server relay injects its envelope correlation here.
        // The public operation_request_id remains untouched.
        if let Some(arguments) = payload.as_object_mut() {
            arguments.remove("request_id");
        }
        self.0
            .dispatch(wire, payload)
            .await
            .ok_or_else(|| anyhow::anyhow!("unknown coding agent unit"))
    }
}

#[async_trait::async_trait]
impl Endpoint for CodingAgentEndpoint {
    async fn providers(
        &self,
        args: ProvidersArguments,
    ) -> Result<Vec<ProviderDescriptor>, Refusal> {
        self.service.providers(&args.agent_id)
    }

    async fn status(&self, args: StatusArguments) -> Result<Vec<ProviderStatus>, Refusal> {
        let target = self.session_target(args.agent_id, args.session)?;
        let instance_id = observed_instance(&self.tmux, &target).await?;
        let now_ms = chrono::Utc::now().timestamp_millis();
        let observer = self.observer.get().map(CodingAgentObserverHandle::observer);
        let statuses: Vec<ProviderStatus> = self
            .service
            .status(&target, args.provider_id.as_deref())
            .await?
            .into_iter()
            .map(|(provider_id, mut discovery)| {
                if let Some(obs) = observer {
                    if let Some(ref inst) = instance_id {
                        obs.apply_discovery(
                            &target.session,
                            inst,
                            &provider_id,
                            &discovery,
                            now_ms,
                        );
                    }
                    if let nession_coding_agent::Discovery::Present {
                        ref mut observation,
                    } = discovery
                    {
                        obs.enrich_observation(&provider_id, observation);
                    }
                }
                ProviderStatus {
                    provider_id,
                    discovery,
                }
            })
            .collect();
        Ok(statuses)
    }

    async fn enter(&self, args: EnterArguments) -> Result<EnterOutcome, Refusal> {
        let session = self.session_target(args.agent_id, args.session)?;
        let mode = match (args.mode, args.conversation_ref) {
            (EnterAction::New, None) => EnterMode::New,
            (EnterAction::Resume, Some(conversation_ref)) => EnterMode::Resume { conversation_ref },
            _ => return Err(Refusal::InvalidArgument),
        };
        let request = EnterTarget {
            session: session.clone(),
            expected_session_instance_id: args.expected_session_instance_id,
            provider_id: args.provider_id,
            mode,
            control_transport: args.control_transport,
        };
        let session_name = session.session.clone();
        let outcome = self
            .mutate(session, move |admitted| async move {
                let is_resume = matches!(request.mode, EnterMode::Resume { .. });
                let outcome = admitted
                    .service
                    .enter(&admitted.authority(), &request, &args.operation_request_id)
                    .await?;
                if let Some(producer) = admitted.event_producer.as_ref() {
                    if let EnterOutcome::Entered {
                        ref conversation_ref,
                        ..
                    } = outcome
                    {
                        let now_ms = chrono::Utc::now().timestamp_millis();
                        let conv_id = conversation_ref
                            .as_ref()
                            .map(|c| c.provider_conversation_id.as_str());
                        if is_resume {
                            let _ = producer.observe_binding_restored(
                                &admitted.target.session,
                                &admitted.instance,
                                &request.provider_id,
                                conv_id,
                                Some("enter_resume"),
                                now_ms,
                            );
                        } else {
                            let _ = producer.observe_binding_established(
                                &admitted.target.session,
                                &admitted.instance,
                                &request.provider_id,
                                conv_id,
                                Some("enter_new"),
                                now_ms,
                            );
                        }
                    }
                }
                Ok(outcome)
            })
            .await;
        self.notify_session_changed(&session_name);
        outcome
    }

    async fn submit(&self, args: SubmitArguments) -> Result<SubmitOutcome, Refusal> {
        let session = self.session_target(args.agent_id, args.session)?;
        let target = GuardedRuntime {
            runtime_ref: RuntimeRef {
                target: session.clone(),
                session_instance_id: args.expected_session_instance_id,
                runtime_instance_id: args.runtime_instance_id,
                provider_id: args.provider_id,
            },
            expected_conversation_ref: args.expected_conversation_ref,
        };
        let session_name = session.session.clone();
        let outcome = self
            .mutate(session, move |admitted| async move {
                let outcome = admitted
                    .service
                    .submit(
                        &admitted.authority(),
                        &target,
                        &args.operation_request_id,
                        &args.prompt,
                    )
                    .await?;
                if let Some(producer) = admitted.event_producer.as_ref() {
                    let now_ms = chrono::Utc::now().timestamp_millis();
                    match &outcome {
                        SubmitOutcome::Accepted {
                            native_turn_ref, ..
                        } => {
                            let exec_ref = native_turn_ref
                                .as_deref()
                                .unwrap_or(&args.operation_request_id);
                            let submitted_id = producer.observe_execution_submitted(
                                &admitted.target.session,
                                &admitted.instance,
                                &target.runtime_ref.provider_id,
                                exec_ref,
                                Some(&args.operation_request_id),
                                None,
                                now_ms,
                            );
                            let _ = producer.observe_execution_started(
                                &admitted.target.session,
                                &admitted.instance,
                                &target.runtime_ref.provider_id,
                                exec_ref,
                                Some(&args.operation_request_id),
                                submitted_id.as_deref(),
                                now_ms,
                            );
                        }
                        SubmitOutcome::InputDispatched => {
                            let _ = producer.observe_execution_submitted(
                                &admitted.target.session,
                                &admitted.instance,
                                &target.runtime_ref.provider_id,
                                &args.operation_request_id,
                                Some(&args.operation_request_id),
                                None,
                                now_ms,
                            );
                        }
                        SubmitOutcome::RefusedBeforeSend { .. } | SubmitOutcome::Indeterminate => {}
                    }
                }
                Ok(outcome)
            })
            .await;
        self.notify_session_changed(&session_name);
        outcome
    }

    async fn cancel(&self, args: CancelArguments) -> Result<CancelOutcome, Refusal> {
        let session = self.session_target(args.agent_id, args.session)?;
        let target = CancelTarget {
            target: GuardedRuntime {
                runtime_ref: RuntimeRef {
                    target: session.clone(),
                    session_instance_id: args.expected_session_instance_id,
                    runtime_instance_id: args.runtime_instance_id,
                    provider_id: args.provider_id,
                },
                expected_conversation_ref: args.expected_conversation_ref,
            },
            expected_native_turn_ref: args.expected_native_turn_ref,
        };
        let session_name = session.session.clone();
        let outcome = self
            .mutate(session, move |admitted| async move {
                let outcome = admitted
                    .service
                    .cancel(&admitted.authority(), &target, &args.operation_request_id)
                    .await?;
                if let Some(producer) = admitted.event_producer.as_ref() {
                    if matches!(outcome, CancelOutcome::Requested | CancelOutcome::Confirmed) {
                        let exec_ref = target
                            .expected_native_turn_ref
                            .as_deref()
                            .unwrap_or(&args.operation_request_id);
                        let reason = if matches!(outcome, CancelOutcome::Confirmed) {
                            "cancel_confirmed"
                        } else {
                            "cancel_requested"
                        };
                        let _ = producer.observe_execution_interrupted(
                            &admitted.target.session,
                            &admitted.instance,
                            &target.target.runtime_ref.provider_id,
                            exec_ref,
                            Some(reason),
                            Some(&args.operation_request_id),
                            None,
                            chrono::Utc::now().timestamp_millis(),
                        );
                    }
                }
                Ok(outcome)
            })
            .await;
        self.notify_session_changed(&session_name);
        outcome
    }

    async fn exit(&self, args: ExitArguments) -> Result<ExitOutcome, Refusal> {
        let session = self.session_target(args.agent_id, args.session)?;
        let target = GuardedRuntime {
            runtime_ref: RuntimeRef {
                target: session.clone(),
                session_instance_id: args.expected_session_instance_id,
                runtime_instance_id: args.runtime_instance_id,
                provider_id: args.provider_id,
            },
            expected_conversation_ref: args.expected_conversation_ref,
        };
        let session_name = session.session.clone();
        let outcome = self
            .mutate(session, move |admitted| async move {
                let outcome = admitted
                    .service
                    .exit(&admitted.authority(), &target, &args.operation_request_id)
                    .await?;
                if let Some(producer) = admitted.event_producer.as_ref() {
                    if matches!(outcome, ExitOutcome::Exited) {
                        let conv_id = target
                            .expected_conversation_ref
                            .as_ref()
                            .map(|c| c.provider_conversation_id.as_str());
                        let _ = producer.observe_binding_invalidated(
                            &admitted.target.session,
                            &admitted.instance,
                            &target.runtime_ref.provider_id,
                            conv_id,
                            Some("provider_exit"),
                            chrono::Utc::now().timestamp_millis(),
                        );
                    }
                }
                Ok(outcome)
            })
            .await;
        self.notify_session_changed(&session_name);
        outcome
    }

    async fn conversations(&self, args: ConversationsArguments) -> Result<HistoryPage, Refusal> {
        self.verify_owner(&args.agent_id)?;
        if args.session.is_some() && args.storage_scope_id.is_some() {
            return Err(Refusal::InvalidArgument);
        }
        let session = args
            .session
            .map(|session| self.session_target(args.agent_id.clone(), session))
            .transpose()?;
        let selector = match (&session, args.storage_scope_id.as_deref()) {
            (Some(session), _) => HistorySelector::Session(session),
            (_, Some(scope_id)) => HistorySelector::Explicit(scope_id),
            _ => HistorySelector::Default,
        };
        let scope = self
            .service
            .resolve_history_scope(&args.agent_id, &args.provider_id, selector)
            .await?;
        self.service
            .conversations(&HistoryQuery {
                scope,
                cwd: args.cwd,
                cursor: args.cursor,
                limit: args.limit,
            })
            .await
    }

    async fn messages(&self, args: MessagesArguments) -> Result<MessagePage, Refusal> {
        self.verify_owner(&args.agent_id)?;
        self.service
            .messages(&MessageQuery {
                conversation_ref: args.conversation_ref,
                cursor: args.cursor,
                limit: args.limit,
            })
            .await
    }

    // ── Unified Coding Agent Protocol v2/v3/v1 (#5720) ──────────────────

    async fn providers_v3(
        &self,
        request: nession_protocol::contracts::coding_agent::ProvidersRequestV3,
    ) -> Result<nession_protocol::contracts::coding_agent::ProvidersResponseV3, Refusal> {
        self.service.providers_v3(&request.agent_id)
    }

    async fn status_v2(
        &self,
        request: nession_protocol::contracts::coding_agent::StatusRequestV2,
    ) -> Result<nession_protocol::contracts::coding_agent::StatusResponseV2, Refusal> {
        let target = self.session_target(request.agent_id, request.session_ref.session)?;
        let live_instance = observed_instance(&self.tmux, &target).await?;
        let observer = self.observer().cloned();
        self.service
            .status_v2(
                &target,
                live_instance.as_deref(),
                request.provider_id.as_deref(),
                |provider_id, obs| {
                    if let Some(obs_handle) = observer.as_ref() {
                        obs_handle.enrich_observation(provider_id, obs);
                    }
                },
            )
            .await
    }

    async fn conversations_v3(
        &self,
        request: nession_protocol::contracts::coding_agent::ConversationsRequestV3,
    ) -> Result<nession_protocol::contracts::coding_agent::ConversationsResponseV3, Refusal> {
        self.verify_owner(&request.agent_id)?;
        if request.session_ref.is_some() && request.storage_scope_id.is_some() {
            return Err(Refusal::InvalidArgument);
        }
        let session = request
            .session_ref
            .as_ref()
            .map(|s| self.session_target(s.agent_id.clone(), s.session.clone()))
            .transpose()?;
        let selector = match (&session, request.storage_scope_id.as_deref()) {
            (Some(s), _) => HistorySelector::Session(s),
            (_, Some(id)) => HistorySelector::Explicit(id),
            _ => HistorySelector::Default,
        };
        let scope = self
            .service
            .resolve_history_scope(&request.agent_id, &request.provider_id, selector)
            .await?;
        let live_bindings = self
            .observer()
            .map(|obs| obs.verified_bindings_for_provider(&request.provider_id))
            .unwrap_or_default();
        self.service
            .conversations_v3(&request, scope, &live_bindings)
            .await
    }

    async fn messages_v3(
        &self,
        request: nession_protocol::contracts::coding_agent::MessagesRequestV3,
    ) -> Result<nession_protocol::contracts::coding_agent::MessagesResponseV3, Refusal> {
        self.verify_owner(&request.agent_id)?;
        let live_binding = self.observer().and_then(|obs| {
            obs.verified_bindings_for_provider(&request.conversation_ref.scope.provider_id)
                .remove(&request.conversation_ref.provider_conversation_id)
        });
        self.service.messages_v3(&request, live_binding).await
    }

    async fn changes_v1(
        &self,
        request: nession_protocol::contracts::coding_agent::ChangesRequestV1,
    ) -> Result<nession_protocol::contracts::coding_agent::ChangesResponseV1, Refusal> {
        self.verify_owner(&request.agent_id)?;
        match &request.scope {
            nession_protocol::contracts::coding_agent::EventSubscriptionScope::Session {
                session_ref,
                ..
            } => {
                let _ =
                    self.session_target(session_ref.agent_id.clone(), session_ref.session.clone())?;
            }
            nession_protocol::contracts::coding_agent::EventSubscriptionScope::Conversation {
                conversation_ref,
            } => {
                let _ = self
                    .service
                    .resolve_history_scope(
                        &conversation_ref.scope.agent_id,
                        &conversation_ref.scope.provider_id,
                        HistorySelector::Explicit(&conversation_ref.scope.storage_scope_id),
                    )
                    .await?;
                // Refresh canonical snapshot delta so out-of-band transcript
                // appends/compactions converge via `changes` v1.
                let refresh_req = nession_protocol::contracts::coding_agent::MessagesRequestV3 {
                    contract_version: 3,
                    agent_id: request.agent_id.clone(),
                    conversation_ref: conversation_ref.clone(),
                    cursor: None,
                    limit: Some(nession_coding_agent::read_pagination::DEFAULT_MESSAGE_PAGE_LIMIT),
                    direction: Some(
                        nession_protocol::contracts::coding_agent::PageDirection::Latest,
                    ),
                };
                match self.service.messages_v3(&refresh_req, None).await {
                    Ok(_) | Err(Refusal::NotFound) => {}
                    Err(Refusal::Unsupported) => {}
                    Err(err) => return Err(err),
                }
            }
        }
        self.service.changes_v1(&request)
    }

    async fn permissions_v1(
        &self,
        request: nession_protocol::contracts::coding_agent::PermissionsRequestV1,
    ) -> Result<nession_protocol::contracts::coding_agent::PermissionsResponseV1, Refusal> {
        let target = self.session_target(
            request.agent_id.clone(),
            request.session_ref.session.clone(),
        )?;
        let live_instance = observed_instance(&self.tmux, &target).await?;
        self.service
            .permissions_v1(&request, live_instance.as_deref())
            .await
    }

    async fn enter_v2(
        &self,
        request: nession_protocol::contracts::coding_agent::EnterRequestV2,
    ) -> Result<nession_protocol::contracts::coding_agent::EnterResponseV2, Refusal> {
        self.verify_owner(&request.agent_id)?;
        let session = self.session_target(
            request.envelope.session_ref.agent_id.clone(),
            request.envelope.session_ref.session.clone(),
        )?;
        let session_name = session.session.clone();
        let outcome = self
            .mutate(session, move |admitted| async move {
                let resp = admitted
                    .service
                    .enter_v2(&admitted.authority(), &request)
                    .await?;
                if resp.error.is_none() && !resp.receipt.replayed {
                    if let Some(producer) = admitted.event_producer.as_ref() {
                        if let Some(conv) = resp.receipt.conversation_ref.as_ref() {
                            let now_ms = chrono::Utc::now().timestamp_millis();
                            let event_id = match &request.mode {
                                nession_protocol::contracts::coding_agent::EnterModeV2::Resume { .. } => {
                                    producer.observe_binding_restored(
                                        &admitted.target.session,
                                        &admitted.instance,
                                        &request.envelope.provider_id,
                                        Some(&conv.provider_conversation_id),
                                        Some("enter_resume_v2"),
                                        now_ms,
                                    )
                                }
                                nession_protocol::contracts::coding_agent::EnterModeV2::New => {
                                    producer.observe_binding_established(
                                        &admitted.target.session,
                                        &admitted.instance,
                                        &request.envelope.provider_id,
                                        Some(&conv.provider_conversation_id),
                                        Some("enter_new_v2"),
                                        now_ms,
                                    )
                                }
                            };
                            let scope = nession_coding_agent::session_scope(
                                &admitted.target.agent_id,
                                &admitted.target.session,
                                Some(&request.envelope.provider_id),
                            );
                            if let Some(binding) = resp.binding.clone() {
                                admitted.service.event_stream().publish(
                                    &scope,
                                    event_id.clone(),
                                    nession_protocol::contracts::coding_agent::CodingAgentEventPayload::BindingChanged {
                                        binding,
                                        runtime_generation: resp.receipt.runtime_generation.unwrap_or(1),
                                        session_event_id: event_id,
                                    },
                                );
                            }
                        }
                    }
                }
                Ok(resp)
            })
            .await;
        self.notify_session_changed(&session_name);
        outcome
    }

    async fn submit_v2(
        &self,
        request: nession_protocol::contracts::coding_agent::SubmitRequestV2,
    ) -> Result<nession_protocol::contracts::coding_agent::SubmitResponseV2, Refusal> {
        self.verify_owner(&request.agent_id)?;
        let session = self.session_target(
            request.envelope.session_ref.agent_id.clone(),
            request.envelope.session_ref.session.clone(),
        )?;
        let session_name = session.session.clone();
        let outcome = self
            .mutate(session, move |admitted| async move {
                let resp = admitted
                    .service
                    .submit_v2(&admitted.authority(), &request)
                    .await?;
                if resp.error.is_none() && !resp.receipt.replayed {
                    if let Some(producer) = admitted.event_producer.as_ref() {
                        let exec_ref = resp
                            .turn_ref
                            .as_ref()
                            .map(|t| t.turn_id.as_str())
                            .unwrap_or(&request.envelope.request_id);
                        let now_ms = chrono::Utc::now().timestamp_millis();
                        let event_id = producer.observe_execution_submitted(
                            &admitted.target.session,
                            &admitted.instance,
                            &request.envelope.provider_id,
                            exec_ref,
                            Some(&request.envelope.request_id),
                            None,
                            now_ms,
                        );
                        let scope = nession_coding_agent::session_scope(
                            &admitted.target.agent_id,
                            &admitted.target.session,
                            Some(&request.envelope.provider_id),
                        );
                        admitted.service.event_stream().publish(
                            &scope,
                            event_id.clone(),
                            nession_protocol::contracts::coding_agent::CodingAgentEventPayload::TurnActivity {
                                state: nession_protocol::contracts::coding_agent::RuntimeLifecycleState::Working,
                                turn_ref: resp.turn_ref.clone(),
                                waiting_reason: None,
                                session_event_id: event_id,
                            },
                        );
                    }
                }
                Ok(resp)
            })
            .await;
        self.notify_session_changed(&session_name);
        outcome
    }

    async fn cancel_v2(
        &self,
        request: nession_protocol::contracts::coding_agent::CancelRequestV2,
    ) -> Result<nession_protocol::contracts::coding_agent::CancelResponseV2, Refusal> {
        self.verify_owner(&request.agent_id)?;
        let session = self.session_target(
            request.envelope.session_ref.agent_id.clone(),
            request.envelope.session_ref.session.clone(),
        )?;
        let session_name = session.session.clone();
        let outcome = self
            .mutate(session, move |admitted| async move {
                let resp = admitted
                    .service
                    .cancel_v2(&admitted.authority(), &request)
                    .await?;
                if resp.error.is_none() && !resp.receipt.replayed {
                    if let Some(producer) = admitted.event_producer.as_ref() {
                        let exec_ref = resp
                            .cancelled_turn_ref
                            .as_ref()
                            .map(|t| t.turn_id.as_str())
                            .unwrap_or(&request.envelope.request_id);
                        let event_id = producer.observe_execution_interrupted(
                            &admitted.target.session,
                            &admitted.instance,
                            &request.envelope.provider_id,
                            exec_ref,
                            Some("cancel_v2"),
                            Some(&request.envelope.request_id),
                            None,
                            chrono::Utc::now().timestamp_millis(),
                        );
                        let scope = nession_coding_agent::session_scope(
                            &admitted.target.agent_id,
                            &admitted.target.session,
                            Some(&request.envelope.provider_id),
                        );
                        admitted.service.event_stream().publish(
                            &scope,
                            event_id.clone(),
                            nession_protocol::contracts::coding_agent::CodingAgentEventPayload::TurnActivity {
                                state: nession_protocol::contracts::coding_agent::RuntimeLifecycleState::Idle,
                                turn_ref: resp.cancelled_turn_ref.clone(),
                                waiting_reason: None,
                                session_event_id: event_id,
                            },
                        );
                    }
                }
                Ok(resp)
            })
            .await;
        self.notify_session_changed(&session_name);
        outcome
    }

    async fn exit_v2(
        &self,
        request: nession_protocol::contracts::coding_agent::ExitRequestV2,
    ) -> Result<nession_protocol::contracts::coding_agent::ExitResponseV2, Refusal> {
        self.verify_owner(&request.agent_id)?;
        let session = self.session_target(
            request.envelope.session_ref.agent_id.clone(),
            request.envelope.session_ref.session.clone(),
        )?;
        let session_name = session.session.clone();
        let outcome = self
            .mutate(session, move |admitted| async move {
                let resp = admitted
                    .service
                    .exit_v2(&admitted.authority(), &request)
                    .await?;
                if resp.error.is_none() && !resp.receipt.replayed {
                    if let Some(producer) = admitted.event_producer.as_ref() {
                        let conv_id = request
                            .envelope
                            .expected_conversation_ref
                            .as_ref()
                            .map(|c| c.provider_conversation_id.as_str());
                        let event_id = producer.observe_binding_invalidated(
                            &admitted.target.session,
                            &admitted.instance,
                            &request.envelope.provider_id,
                            conv_id,
                            Some("provider_exit_v2"),
                            chrono::Utc::now().timestamp_millis(),
                        );
                        let scope = nession_coding_agent::session_scope(
                            &admitted.target.agent_id,
                            &admitted.target.session,
                            Some(&request.envelope.provider_id),
                        );
                        admitted.service.event_stream().publish(
                            &scope,
                            event_id.clone(),
                            nession_protocol::contracts::coding_agent::CodingAgentEventPayload::BindingChanged {
                                binding: nession_protocol::contracts::coding_agent::BindingState::Unbound {
                                    reason: Some("provider_exit_v2".to_string()),
                                },
                                runtime_generation: resp.receipt.runtime_generation.unwrap_or(1),
                                session_event_id: event_id,
                            },
                        );
                    }
                }
                Ok(resp)
            })
            .await;
        self.notify_session_changed(&session_name);
        outcome
    }

    async fn permission_respond_v1(
        &self,
        request: nession_protocol::contracts::coding_agent::PermissionRespondRequestV1,
    ) -> Result<nession_protocol::contracts::coding_agent::PermissionRespondResponseV1, Refusal>
    {
        self.verify_owner(&request.agent_id)?;
        let session = self.session_target(
            request.envelope.session_ref.agent_id.clone(),
            request.envelope.session_ref.session.clone(),
        )?;
        let session_name = session.session.clone();
        let outcome = self
            .mutate(session, move |admitted| async move {
                let resp = admitted
                    .service
                    .permission_respond_v1(&admitted.authority(), &request)
                    .await?;
                if let Some(producer) = admitted.event_producer.as_ref() {
                    if let Some(ref perm) = resp.permission {
                        if matches!(
                            perm.outcome,
                            nession_protocol::contracts::coding_agent::PermissionOutcome::Resolved
                                | nession_protocol::contracts::coding_agent::PermissionOutcome::Expired
                        ) {
                            let status = if perm.outcome
                                == nession_protocol::contracts::coding_agent::PermissionOutcome::Expired
                            {
                                nession_protocol::contracts::session::events_v1::SessionAttentionStatus::Cancelled
                            } else {
                                nession_protocol::contracts::session::events_v1::SessionAttentionStatus::Resolved
                            };
                            producer.resolve_attention_blocker(
                                &admitted.target.session,
                                &admitted.instance,
                                &request.envelope.provider_id,
                                &format!("perm:{}", perm.permission_ref),
                                status,
                                "permission_responded",
                                chrono::Utc::now().timestamp_millis(),
                            );
                        }
                    }
                }
                Ok(resp)
            })
            .await;
        self.notify_session_changed(&session_name);
        outcome
    }

    async fn receipt_v1(
        &self,
        request: nession_protocol::contracts::coding_agent::ReceiptLookupRequestV1,
    ) -> Result<nession_protocol::contracts::coding_agent::ReceiptLookupResponseV1, Refusal> {
        let _ = self.session_target(
            request.agent_id.clone(),
            request.session_ref.session.clone(),
        )?;
        self.service.receipt_v1(&self.agent_id, &request)
    }

    async fn events_subscribe_v1(
        &self,
        request: nession_protocol::contracts::coding_agent::EventsSubscribeRequestV1,
    ) -> Result<nession_protocol::contracts::coding_agent::EventsSubscribeResponseV1, Refusal> {
        self.verify_owner(&request.agent_id)?;
        match &request.scope {
            nession_protocol::contracts::coding_agent::EventSubscriptionScope::Session {
                session_ref,
                ..
            } => {
                let _ =
                    self.session_target(session_ref.agent_id.clone(), session_ref.session.clone())?;
            }
            nession_protocol::contracts::coding_agent::EventSubscriptionScope::Conversation {
                conversation_ref,
            } => {
                let _ = self
                    .service
                    .resolve_history_scope(
                        &conversation_ref.scope.agent_id,
                        &conversation_ref.scope.provider_id,
                        HistorySelector::Explicit(&conversation_ref.scope.storage_scope_id),
                    )
                    .await?;
            }
        }
        self.service.events_subscribe_v1(&request)
    }
}

/// Provider-keyed [`HistoryScopeResolver`] dispatching each provider's scope
/// resolution to its own canonical storage authority (#5416).
pub struct RoutedHistoryScopeResolver {
    resolvers: std::collections::HashMap<String, Arc<dyn HistoryScopeResolver>>,
}

impl RoutedHistoryScopeResolver {
    pub fn new(
        resolvers: impl IntoIterator<Item = (String, Arc<dyn HistoryScopeResolver>)>,
    ) -> Self {
        Self {
            resolvers: resolvers.into_iter().collect(),
        }
    }
}

#[async_trait::async_trait]
impl HistoryScopeResolver for RoutedHistoryScopeResolver {
    async fn resolve(
        &self,
        agent_id: &str,
        provider_id: &str,
        selector: HistorySelector<'_>,
    ) -> Result<nession_coding_agent::HistoryScope, Refusal> {
        let resolver = self.resolvers.get(provider_id).ok_or(Refusal::NotFound)?;
        resolver.resolve(agent_id, provider_id, selector).await
    }
}

/// The Agent has no persistent Coding Agent storage integration until a
/// provider's storage authority is composed here.
#[cfg(not(unix))]
pub struct NoPersistentHistory;

#[cfg(not(unix))]
#[async_trait::async_trait]
impl HistoryScopeResolver for NoPersistentHistory {
    async fn resolve(
        &self,
        _: &str,
        _: &str,
        _: HistorySelector<'_>,
    ) -> Result<nession_coding_agent::HistoryScope, Refusal> {
        Err(Refusal::Unsupported)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nession_coding_agent::HistoryScope;

    struct StaticScopeResolver(&'static str);

    #[async_trait::async_trait]
    impl HistoryScopeResolver for StaticScopeResolver {
        async fn resolve(
            &self,
            agent_id: &str,
            provider_id: &str,
            _: HistorySelector<'_>,
        ) -> Result<HistoryScope, Refusal> {
            Ok(HistoryScope {
                agent_id: agent_id.to_string(),
                provider_id: provider_id.to_string(),
                storage_scope_id: format!("scope-{}", self.0),
            })
        }
    }

    #[tokio::test]
    async fn routed_history_scope_resolver_dispatches_by_provider_id() {
        let router = RoutedHistoryScopeResolver::new([
            (
                "codex".to_string(),
                Arc::new(StaticScopeResolver("codex")) as Arc<dyn HistoryScopeResolver>,
            ),
            (
                "agy".to_string(),
                Arc::new(StaticScopeResolver("agy")) as Arc<dyn HistoryScopeResolver>,
            ),
            (
                "claude".to_string(),
                Arc::new(StaticScopeResolver("claude")) as Arc<dyn HistoryScopeResolver>,
            ),
        ]);

        let codex = router
            .resolve("agent-1", "codex", HistorySelector::Default)
            .await
            .unwrap();
        assert_eq!(codex.provider_id, "codex");
        assert_eq!(codex.storage_scope_id, "scope-codex");

        let agy = router
            .resolve("agent-1", "agy", HistorySelector::Default)
            .await
            .unwrap();
        assert_eq!(agy.provider_id, "agy");
        assert_eq!(agy.storage_scope_id, "scope-agy");

        let claude = router
            .resolve("agent-1", "claude", HistorySelector::Default)
            .await
            .unwrap();
        assert_eq!(claude.provider_id, "claude");
        assert_eq!(claude.storage_scope_id, "scope-claude");

        let unknown = router
            .resolve("agent-1", "unknown", HistorySelector::Default)
            .await
            .unwrap_err();
        assert_eq!(unknown, Refusal::NotFound);
    }

    #[test]
    fn uniform_5581_events_forward_across_claude_codex_and_agy_hosts() {
        use crate::agy_session_host::AgySessionHost;
        use crate::claude_session_host::ClaudeSessionHost;
        use crate::session::events::{SessionEventOutbox, SessionEventProducer};
        use nession_agy::agent::AgyAgentExtension;
        use nession_agy::provider::{AgyHost, AgyLifecycleEvent, AGY_PROVIDER_ID};
        use nession_agy::session_context::{AgySessionContext, AgySessionSnapshot};
        use nession_claude_code::provider::{ClaudeHost, ClaudeLifecycleEvent, CLAUDE_PROVIDER_ID};
        use nession_codex::{CodexLifecycleEvent, Host as CodexHost};
        use nession_common::extension::ExtensionContext;
        use nession_protocol::contracts::session::v1::SessionEventType;

        struct NullAgyContext;
        #[async_trait::async_trait]
        impl AgySessionContext for NullAgyContext {
            async fn session_snapshot(&self, _session_id: &str) -> Option<AgySessionSnapshot> {
                None
            }
        }

        let dir = tempfile::tempdir().expect("tempdir");
        let outbox = SessionEventOutbox::in_memory("agent-1");
        let producer = Arc::new(SessionEventProducer::new(Arc::clone(&outbox)));
        let tmux = Arc::new(SessionManager::new());

        let agy_ext = Arc::new(AgyAgentExtension::with_extension_context(
            Arc::new(NullAgyContext),
            ExtensionContext::new("agy", dir.path().join("agy-ext")),
        ));
        let agy_host = AgySessionHost::new(Arc::clone(&tmux), agy_ext, None)
            .with_event_producer(Arc::clone(&producer));
        let claude_host =
            ClaudeSessionHost::new(Arc::clone(&tmux), None, Some(Arc::clone(&producer)));
        let (_codex_provider, _codex_scopes) = crate::codex_session_host::integration(
            Arc::clone(&tmux),
            None,
            Some(Arc::clone(&producer)),
        );
        // Also exercise CodexSessionHost's on_lifecycle_event seam directly via a shared producer.
        let codex_ev = CodexLifecycleEvent::AttentionRequired {
            request_id: "turn-codex-1".into(),
            summary: "Codex requires attention (permission_required)".into(),
        };
        let _ = &codex_ev;

        let session = SessionRef {
            agent_id: "agent-1".into(),
            session: "uniform-ev".into(),
        };
        agy_host.on_lifecycle_event(
            &session,
            "inst-1",
            AgyLifecycleEvent::BindingEstablished {
                conversation_id: "agy-conv-1".into(),
                reason: "enter_new_ready",
            },
        );
        agy_host.on_lifecycle_event(
            &session,
            "inst-1",
            AgyLifecycleEvent::AttentionRequired {
                request_id: "rpc-1".into(),
                summary: "permission_required".into(),
            },
        );
        agy_host.on_lifecycle_event(
            &session,
            "inst-1",
            AgyLifecycleEvent::ExecutionCompleted {
                execution_ref: "agy-turn-1".into(),
            },
        );
        claude_host.on_lifecycle_event(
            &session,
            "inst-1",
            ClaudeLifecycleEvent::ExecutionSubmitted {
                execution_ref: "claude-turn-1".into(),
            },
        );
        claude_host.on_lifecycle_event(
            &session,
            "inst-1",
            ClaudeLifecycleEvent::ExecutionStarted {
                execution_ref: "claude-turn-1".into(),
            },
        );
        claude_host.on_lifecycle_event(
            &session,
            "inst-1",
            ClaudeLifecycleEvent::ExecutionCompleted {
                execution_ref: "claude-turn-1".into(),
            },
        );
        // Exercise Codex event producer emission via the host helper trait.
        crate::codex_session_host::emit_event_for_test(
            &tmux,
            Arc::clone(&producer),
            &session,
            "inst-1",
            codex_ev,
        );
        let _ = <dyn CodexHost>::on_lifecycle_event;

        let batch = outbox.next_ready_batch(32);
        let providers: std::collections::HashSet<_> = batch
            .iter()
            .filter_map(|e| e.source.provider_id.as_deref())
            .collect();
        assert!(providers.contains(AGY_PROVIDER_ID));
        assert!(providers.contains(CLAUDE_PROVIDER_ID));
        assert!(providers.contains("codex"));
        assert!(batch
            .iter()
            .any(|e| e.event_type == SessionEventType::BindingEstablished));
        assert!(batch
            .iter()
            .any(|e| e.event_type == SessionEventType::ExecutionSubmitted));
        assert!(batch
            .iter()
            .any(|e| e.event_type == SessionEventType::ExecutionStarted));
        assert!(batch
            .iter()
            .any(|e| e.event_type == SessionEventType::ExecutionCompleted));
        assert!(batch
            .iter()
            .any(|e| e.event_type == SessionEventType::AttentionRequired));
    }

    #[tokio::test]
    async fn extension_registry_advertises_all_13_unified_units_and_strips_relay_request_id() {
        use crate::extension::ExtensionRegistry;
        use nession_coding_agent::{
            Activity, CancelOutcome, CancelTarget, Completeness, ConversationRef,
            ConversationSummary, Discovery, EnterOutcome, ExitOutcome, HistorySnapshot,
            MessageSnapshot, SubmitOutcome,
        };
        use nession_protocol::contracts::coding_agent::{
            WIRE_CANCEL, WIRE_CHANGES, WIRE_CONVERSATIONS, WIRE_ENTER, WIRE_EVENTS_SUBSCRIBE,
            WIRE_EXIT, WIRE_MESSAGES, WIRE_PERMISSIONS, WIRE_PERMISSION_RESPOND, WIRE_PROVIDERS,
            WIRE_RECEIPT, WIRE_STATUS, WIRE_SUBMIT,
        };

        struct DummyProvider;
        #[async_trait::async_trait]
        impl Provider for DummyProvider {
            fn descriptor(&self) -> ProviderDescriptor {
                ProviderDescriptor {
                    provider_id: "claude".into(),
                    display_name: "Claude Code".into(),
                }
            }
            async fn status(&self, _: &SessionRef) -> Result<Discovery, Refusal> {
                Ok(Discovery::Absent)
            }
            async fn enter(&self, _: &EnterTarget) -> Result<EnterOutcome, Refusal> {
                Err(Refusal::Unsupported)
            }
            async fn submit(&self, _: &GuardedRuntime, _: &str) -> SubmitOutcome {
                SubmitOutcome::RefusedBeforeSend {
                    reason: Refusal::Unsupported,
                }
            }
            async fn cancel(&self, _: &CancelTarget) -> Result<CancelOutcome, Refusal> {
                Err(Refusal::Unsupported)
            }
            async fn exit(&self, _: &GuardedRuntime) -> Result<ExitOutcome, Refusal> {
                Err(Refusal::Unsupported)
            }
            async fn conversations(&self, _: &HistoryScope) -> Result<HistorySnapshot, Refusal> {
                Ok(HistorySnapshot {
                    generation: "g-1".into(),
                    completeness: Completeness::Complete,
                    items: Vec::new(),
                })
            }
            async fn messages(&self, c: &ConversationRef) -> Result<MessageSnapshot, Refusal> {
                Ok(MessageSnapshot {
                    generation: "g-1".into(),
                    conversation: ConversationSummary {
                        conversation_ref: c.clone(),
                        title: None,
                        cwd: None,
                        created_at: None,
                        last_activity_at: None,
                        last_message_preview: None,
                        activity: Activity::Inactive,
                    },
                    items: Vec::new(),
                    completeness: Completeness::Complete,
                })
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(ReceiptStore::open_file(dir.path().join("r.json")).unwrap());
        let endpoint = Arc::new(
            CodingAgentEndpoint::new_with_receipt_store(
                "agent-1",
                Arc::new(SessionManager::new()),
                crate::execution::mutation_scheduler(),
                vec![Arc::new(DummyProvider) as Arc<dyn Provider>],
                Arc::new(StaticScopeResolver("default")),
                store,
            )
            .unwrap(),
        );
        let ext = CodingAgentExtension(Arc::clone(&endpoint));
        let registry = ExtensionRegistry::new(
            "agent-1",
            vec![Box::new(CodingAgentExtension(Arc::clone(&endpoint)))],
            Vec::new(),
        )
        .expect("compose registry");

        let manifest = registry.manifest();
        for (unit, version) in [
            (WIRE_PROVIDERS, 3u32),
            (WIRE_STATUS, 2),
            (WIRE_CONVERSATIONS, 3),
            (WIRE_MESSAGES, 3),
            (WIRE_CHANGES, 1),
            (WIRE_PERMISSIONS, 1),
            (WIRE_ENTER, 2),
            (WIRE_SUBMIT, 2),
            (WIRE_CANCEL, 2),
            (WIRE_EXIT, 2),
            (WIRE_PERMISSION_RESPOND, 1),
            (WIRE_RECEIPT, 1),
            (WIRE_EVENTS_SUBSCRIBE, 1),
        ] {
            let support = manifest
                .protocols
                .get(&nession_protocol::ProtocolId::new(unit).unwrap())
                .expect("manifest must advertise unit");
            assert!(
                support.versions.iter().any(|v| v.get() == version),
                "missing {unit} v{version}"
            );
        }

        // Server-injected top-level `request_id` is stripped while
        // `operation_request_id` survives end-to-end on receipt v1.
        let receipt_resp = ext
            .handle_command(
                WIRE_RECEIPT,
                json!({
                    "request_id": "relay-uuid-999",
                    "contract_version": 1,
                    "agent_id": "agent-1",
                    "session_ref": {
                        "agent_id": "agent-1",
                        "session": "work"
                    },
                    "operation_request_id": "op-123"
                }),
            )
            .await
            .expect("receipt lookup succeeds with relay request_id");
        assert_eq!(receipt_resp["contract_version"], 1);
        assert_eq!(receipt_resp["found"], false);

        // providers v3 works cleanly through handle_command.
        let prov_resp = ext
            .handle_command(
                WIRE_PROVIDERS,
                json!({
                    "request_id": "relay-uuid-1000",
                    "contract_version": 3,
                    "agent_id": "agent-1"
                }),
            )
            .await
            .unwrap();
        assert_eq!(prov_resp["providers"][0]["provider_id"], "claude");

        // conversations v3 and events.subscribe v1 work cleanly.
        let conv_resp = ext
            .handle_command(
                WIRE_CONVERSATIONS,
                json!({
                    "request_id": "relay-uuid-1001",
                    "contract_version": 3,
                    "agent_id": "agent-1",
                    "provider_id": "claude",
                    "storage_scope_id": "scope-default"
                }),
            )
            .await
            .unwrap();
        assert_eq!(conv_resp["contract_version"], 3);

        let sub_resp = ext
            .handle_command(
                WIRE_EVENTS_SUBSCRIBE,
                json!({
                    "request_id": "relay-uuid-1002",
                    "contract_version": 1,
                    "agent_id": "agent-1",
                    "action": "subscribe",
                    "scope": {
                        "scope_kind": "session",
                        "session_ref": {
                            "agent_id": "agent-1",
                            "session": "work"
                        },
                        "provider_id": "claude"
                    }
                }),
            )
            .await
            .unwrap();
        assert_eq!(sub_resp["contract_version"], 1);
        assert!(sub_resp["subscription_id"].as_str().is_some());

        // changes v1 after subscription returns clean empty delta.
        let ch_resp = ext
            .handle_command(
                WIRE_CHANGES,
                json!({
                    "request_id": "relay-uuid-1003",
                    "contract_version": 1,
                    "agent_id": "agent-1",
                    "scope": {
                        "scope_kind": "session",
                        "session_ref": {
                            "agent_id": "agent-1",
                            "session": "work"
                        },
                        "provider_id": "claude"
                    },
                    "after_epoch": sub_resp["epoch"],
                    "after_seq": sub_resp["watermark_seq"]
                }),
            )
            .await
            .unwrap();
        assert_eq!(ch_resp["contract_version"], 1);
        assert_eq!(ch_resp["requires_fresh_snapshot"], false);
    }

    #[tokio::test]
    async fn unified_endpoint_v2_v3_roundtrip_on_private_tmux_session() {
        use crate::coding_agent_observer::CodingAgentObserver;
        use crate::session::events::{SessionEventOutbox, SessionEventProducer};
        use nession_coding_agent::{
            Binding, CancelOutcome, CancelTarget, Completeness, ConversationRef, Discovery,
            EnterOutcome, ExitOutcome, Freshness, HistorySnapshot, MessageSnapshot,
            ObservationSource, ProcessPresence, RuntimeActivity, RuntimeControlMode,
            RuntimeObservation, SubmitOutcome,
        };
        use nession_protocol::contracts::coding_agent::{
            WIRE_CANCEL, WIRE_CHANGES, WIRE_ENTER, WIRE_EXIT, WIRE_MESSAGES, WIRE_PERMISSIONS,
            WIRE_PERMISSION_RESPOND, WIRE_RECEIPT, WIRE_STATUS, WIRE_SUBMIT,
        };

        struct LiveStub {
            session: String,
            inst: String,
            activity: std::sync::Mutex<RuntimeActivity>,
        }
        impl LiveStub {
            fn conv(&self) -> ConversationRef {
                ConversationRef {
                    scope: HistoryScope {
                        agent_id: "agent-1".into(),
                        provider_id: "claude".into(),
                        storage_scope_id: "scope-default".into(),
                    },
                    provider_conversation_id: "conv-live".into(),
                }
            }
            fn rt(&self) -> RuntimeRef {
                RuntimeRef {
                    target: SessionRef {
                        agent_id: "agent-1".into(),
                        session: self.session.clone(),
                    },
                    session_instance_id: self.inst.clone(),
                    runtime_instance_id: "rt-live".into(),
                    provider_id: "claude".into(),
                }
            }
        }
        #[async_trait::async_trait]
        impl Provider for LiveStub {
            fn descriptor(&self) -> ProviderDescriptor {
                ProviderDescriptor {
                    provider_id: "claude".into(),
                    display_name: "Claude Code".into(),
                }
            }
            async fn status(&self, _: &SessionRef) -> Result<Discovery, Refusal> {
                let act = *self.activity.lock().unwrap();
                Ok(Discovery::Present {
                    observation: Box::new(RuntimeObservation {
                        runtime_ref: self.rt(),
                        process: ProcessPresence::Running,
                        activity: act,
                        waiting_reason: None,
                        native_turn_ref: (act == RuntimeActivity::Busy).then(|| "turn-live".into()),
                        binding: Binding::Verified {
                            conversation_ref: self.conv(),
                        },
                        observed_at: chrono::Utc::now(),
                        source: ObservationSource::Provider,
                        freshness: Freshness::Current,
                        control_mode: Some(RuntimeControlMode::NativeManaged),
                        recovery_hint: None,
                        control_transport: None,
                        delivery_guarantee: None,
                        binding_reason: None,
                        last_verified_conversation_ref: None,
                    }),
                })
            }
            async fn enter(&self, _: &EnterTarget) -> Result<EnterOutcome, Refusal> {
                Ok(EnterOutcome::Entered {
                    runtime_ref: Box::new(self.rt()),
                    conversation_ref: Some(self.conv()),
                })
            }
            async fn submit(&self, _: &GuardedRuntime, _: &str) -> SubmitOutcome {
                SubmitOutcome::Accepted {
                    conversation_ref: self.conv(),
                    native_turn_ref: Some("turn-live".into()),
                }
            }
            async fn cancel(&self, _: &CancelTarget) -> Result<CancelOutcome, Refusal> {
                Ok(CancelOutcome::Confirmed)
            }
            async fn exit(&self, _: &GuardedRuntime) -> Result<ExitOutcome, Refusal> {
                Ok(ExitOutcome::Exited)
            }
            async fn conversations(&self, _: &HistoryScope) -> Result<HistorySnapshot, Refusal> {
                Ok(HistorySnapshot {
                    generation: "g-live".into(),
                    completeness: Completeness::Complete,
                    items: Vec::new(),
                })
            }
            async fn messages(&self, c: &ConversationRef) -> Result<MessageSnapshot, Refusal> {
                Ok(MessageSnapshot {
                    generation: "g-live".into(),
                    conversation: nession_coding_agent::ConversationSummary {
                        conversation_ref: c.clone(),
                        title: Some("Live".into()),
                        cwd: None,
                        created_at: None,
                        last_activity_at: None,
                        last_message_preview: Some("hi".into()),
                        activity: nession_coding_agent::Activity::Inactive,
                    },
                    items: Vec::new(),
                    completeness: Completeness::Complete,
                })
            }
        }

        let tmux = Arc::new(SessionManager::new());
        let sess_name = format!(
            "ca-u-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos() % 1_000_000)
        );
        let dir = tempfile::tempdir().unwrap();
        tmux.create_session(&sess_name, 80, 24, &dir.path().to_string_lossy(), &[])
            .await
            .expect("create private tmux session");
        let sess_inst = tmux
            .tmux_dep()
            .ops()
            .list_sessions_observing()
            .await
            .unwrap()
            .into_iter()
            .find(|s| s.name == sess_name)
            .and_then(|s| s.instance_id)
            .expect("session instance");

        let stub = Arc::new(LiveStub {
            session: sess_name.clone(),
            inst: sess_inst.clone(),
            activity: std::sync::Mutex::new(RuntimeActivity::Idle),
        });
        let outbox = SessionEventOutbox::in_memory("agent-1");
        let producer = Arc::new(SessionEventProducer::new(outbox));
        let store = Arc::new(ReceiptStore::open_file(dir.path().join("r.json")).unwrap());
        let endpoint = Arc::new(
            CodingAgentEndpoint::new_with_receipt_store(
                "agent-1",
                Arc::clone(&tmux),
                crate::execution::mutation_scheduler(),
                vec![stub.clone() as Arc<dyn Provider>],
                Arc::new(StaticScopeResolver("default")),
                store,
            )
            .unwrap()
            .with_event_producer(Arc::clone(&producer)),
        );
        let observer = CodingAgentObserver::new(
            "agent-1",
            Arc::clone(&tmux),
            Arc::clone(endpoint.service()),
            Arc::clone(&producer),
        );
        let (handle, _rx) = observer.handle_without_loop();
        endpoint.attach_observer(handle);
        let ext = CodingAgentExtension(Arc::clone(&endpoint));

        let st = ext
            .handle_command(
                WIRE_STATUS,
                json!({
                    "request_id": "r-1",
                    "contract_version": 2,
                    "agent_id": "agent-1",
                    "session_ref": { "agent_id": "agent-1", "session": sess_name },
                    "provider_id": "claude"
                }),
            )
            .await
            .unwrap();
        let rt_gen = st["entries"][0]["runtime_ref"]["runtime_generation"]
            .as_u64()
            .unwrap();
        let conv_wire = json!({
            "scope": {
                "agent_id": "agent-1",
                "provider_id": "claude",
                "storage_scope_id": "scope-default"
            },
            "provider_conversation_id": "conv-live"
        });

        let msg_resp = ext
            .handle_command(
                WIRE_MESSAGES,
                json!({
                    "request_id": "r-2",
                    "contract_version": 3,
                    "agent_id": "agent-1",
                    "conversation_ref": conv_wire
                }),
            )
            .await
            .unwrap();
        let epoch = msg_resp["snapshot"]["epoch"].as_str().unwrap();

        let ch_resp = ext
            .handle_command(
                WIRE_CHANGES,
                json!({
                    "request_id": "r-3",
                    "contract_version": 1,
                    "agent_id": "agent-1",
                    "scope": {
                        "scope_kind": "conversation",
                        "conversation_ref": conv_wire
                    },
                    "after_epoch": epoch,
                    "after_seq": 0
                }),
            )
            .await
            .unwrap();
        assert_eq!(ch_resp["requires_fresh_snapshot"], false);

        let perms = ext
            .handle_command(
                WIRE_PERMISSIONS,
                json!({
                    "request_id": "r-4",
                    "contract_version": 1,
                    "agent_id": "agent-1",
                    "session_ref": { "agent_id": "agent-1", "session": sess_name },
                    "include_resolved": true
                }),
            )
            .await
            .unwrap();
        assert_eq!(perms["contract_version"], 1);

        let sub = ext
            .handle_command(
                WIRE_SUBMIT,
                json!({
                    "request_id": "r-5",
                    "contract_version": 2,
                    "agent_id": "agent-1",
                    "envelope": {
                        "request_id": "op-sub-live",
                        "operation": "submit_text",
                        "session_ref": { "agent_id": "agent-1", "session": sess_name },
                        "expected_session_instance_id": sess_inst,
                        "provider_id": "claude",
                        "expected_runtime_generation": rt_gen,
                        "expected_conversation_ref": conv_wire
                    },
                    "blocks": [{ "block_kind": "text", "text": "hello" }]
                }),
            )
            .await
            .unwrap();
        assert!(sub.get("error").is_none());

        let receipt = ext
            .handle_command(
                WIRE_RECEIPT,
                json!({
                    "request_id": "r-6",
                    "contract_version": 1,
                    "agent_id": "agent-1",
                    "session_ref": { "agent_id": "agent-1", "session": sess_name },
                    "operation_request_id": "op-sub-live"
                }),
            )
            .await
            .unwrap();
        assert_eq!(receipt["found"], true);

        *stub.activity.lock().unwrap() = RuntimeActivity::Busy;
        let can = ext
            .handle_command(
                WIRE_CANCEL,
                json!({
                    "request_id": "r-7",
                    "contract_version": 2,
                    "agent_id": "agent-1",
                    "envelope": {
                        "request_id": "op-can-live",
                        "operation": "cancel",
                        "session_ref": { "agent_id": "agent-1", "session": sess_name },
                        "expected_session_instance_id": sess_inst,
                        "provider_id": "claude",
                        "expected_runtime_generation": rt_gen,
                        "expected_conversation_ref": conv_wire,
                        "expected_turn_ref": "turn-live"
                    }
                }),
            )
            .await
            .unwrap();
        assert!(can.get("error").is_none());

        let exit = ext
            .handle_command(
                WIRE_EXIT,
                json!({
                    "request_id": "r-8",
                    "contract_version": 2,
                    "agent_id": "agent-1",
                    "envelope": {
                        "request_id": "op-exit-live",
                        "operation": "exit",
                        "session_ref": { "agent_id": "agent-1", "session": sess_name },
                        "expected_session_instance_id": sess_inst,
                        "provider_id": "claude",
                        "expected_runtime_generation": rt_gen,
                        "expected_conversation_ref": conv_wire
                    },
                    "preserve_session": true
                }),
            )
            .await
            .unwrap();
        assert!(exit.get("error").is_none());
        assert_eq!(exit["session_preserved"], true);

        *stub.activity.lock().unwrap() = RuntimeActivity::Idle;
        let ent = ext
            .handle_command(
                WIRE_ENTER,
                json!({
                    "request_id": "r-9",
                    "contract_version": 2,
                    "agent_id": "agent-1",
                    "envelope": {
                        "request_id": "op-enter-live",
                        "operation": "enter_new",
                        "session_ref": { "agent_id": "agent-1", "session": sess_name },
                        "expected_session_instance_id": sess_inst,
                        "provider_id": "claude"
                    },
                    "mode": { "mode": "new" }
                }),
            )
            .await
            .unwrap();
        assert!(ent.get("error").is_none());

        let pr = ext
            .handle_command(
                WIRE_PERMISSION_RESPOND,
                json!({
                    "request_id": "r-10",
                    "contract_version": 1,
                    "agent_id": "agent-1",
                    "envelope": {
                        "request_id": "op-perm-live",
                        "operation": "permission_respond",
                        "session_ref": { "agent_id": "agent-1", "session": sess_name },
                        "expected_session_instance_id": sess_inst,
                        "provider_id": "claude"
                    },
                    "permission_ref": "missing",
                    "choice_id": "allow"
                }),
            )
            .await
            .unwrap();
        assert_eq!(pr["error"]["code"], "not_found");

        let _ = tmux.kill_session(&sess_name).await;
    }
}
