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
        })
    }

    /// Attach the shared Agent [`SessionEventProducer`] so coding-agent
    /// binding and execution transitions emit canonical durable events (#5581 SC-02).
    pub fn with_event_producer(mut self, producer: Arc<SessionEventProducer>) -> Self {
        self.event_producer = Some(producer);
        self
    }

    fn verify_owner(&self, agent_id: &str) -> Result<(), Refusal> {
        if agent_id != self.agent_id {
            return Err(Refusal::Forbidden);
        }
        Ok(())
    }

    fn session_target(&self, agent_id: String, session: String) -> Result<SessionRef, Refusal> {
        self.verify_owner(&agent_id)?;
        validate_session_name(&session).map_err(|_| Refusal::InvalidArgument)?;
        Ok(SessionRef { agent_id, session })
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
        observed_instance(&self.tmux, &target).await?;
        let statuses: Vec<ProviderStatus> = self
            .service
            .status(&target, args.provider_id.as_deref())
            .await?
            .into_iter()
            .map(|(provider_id, discovery)| ProviderStatus {
                provider_id,
                discovery,
            })
            .collect();
        if let Some(producer) = self.event_producer.as_ref() {
            let now_ms = chrono::Utc::now().timestamp_millis();
            for status in &statuses {
                if let nession_coding_agent::Discovery::Present { observation } = &status.discovery
                {
                    let is_controllable_driver = observation.control_mode
                        == Some(nession_coding_agent::RuntimeControlMode::NativeManaged)
                        || matches!(
                            observation.control_transport,
                            Some(
                                nession_coding_agent::RuntimeControlTransport::ManagedPty
                                    | nession_coding_agent::RuntimeControlTransport::ObservedPty
                            )
                        );
                    if is_controllable_driver
                        && observation.activity == nession_coding_agent::RuntimeActivity::Waiting
                    {
                        if let Some(reason_code) = observation.waiting_reason.as_deref() {
                            if reason_code == "permission_required"
                                || reason_code.starts_with("startup_")
                            {
                                let reason = match reason_code {
                                    "permission_required" | "startup_trust" => {
                                        nession_protocol::contracts::session::v1::SessionAttentionReason::Approval
                                    }
                                    "startup_authentication" => {
                                        nession_protocol::contracts::session::v1::SessionAttentionReason::Auth
                                    }
                                    "startup_update" => {
                                        nession_protocol::contracts::session::v1::SessionAttentionReason::Update
                                    }
                                    _ => {
                                        nession_protocol::contracts::session::v1::SessionAttentionReason::Input
                                    }
                                };
                                producer.observe_native_workload(
                                    &target.session,
                                    &observation.runtime_ref.session_instance_id,
                                    crate::session::events::NativeWorkloadObservation::HumanBlocker {
                                        source_kind: nession_protocol::contracts::session::v1::SessionEventSourceKind::Provider,
                                        provider_id: status.provider_id.clone(),
                                        blocker_key: format!("{}:{reason_code}", status.provider_id),
                                        reason,
                                        severity: nession_protocol::contracts::session::v1::SessionAttentionSeverity::Urgent,
                                        title: format!("{} requires attention ({reason_code})", status.provider_id),
                                        summary: format!("Runtime is waiting on {reason_code}"),
                                        reference: observation.native_turn_ref.clone(),
                                        execution_ref: observation.native_turn_ref.clone(),
                                    },
                                    now_ms,
                                );
                            }
                        }
                    }
                }
            }
        }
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
        };
        self.mutate(session, move |admitted| async move {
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
        .await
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
        self.mutate(session, move |admitted| async move {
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
        .await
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
        self.mutate(session, move |admitted| async move {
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
        .await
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
        self.mutate(session, move |admitted| async move {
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
        .await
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
}
