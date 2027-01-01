use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use nession_protocol::contracts::coding_agent::CodingAgentProviderId;
use serde::Serialize;

use crate::{
    event_stream::CodingAgentEventStream,
    history,
    read_pagination::{
        self, CanonicalHistoryPage, CanonicalHistoryQuery, CanonicalMessageQuery,
        CanonicalPageOutcome,
    },
    replay::{
        payload_sha256_hex, Admission, AttemptContext, ReceiptOperation, ReceiptOutcome,
        ReceiptStore,
    },
    service_unified::PermissionState,
    unified::RuntimeGenerationTracker,
    Binding, CancelOutcome, CancelTarget, Discovery, EnterMode, EnterOutcome, EnterTarget,
    ExitOutcome, Freshness, GuardedRuntime, HistoryPage, HistoryQuery, HistoryScope,
    HistoryScopeResolver, HistorySelector, MessagePage, MessageQuery, ProcessPresence, Provider,
    ProviderDescriptor, Refusal, RuntimeActivity, RuntimeControlOperation, RuntimeObservation,
    SessionRef, SubmitOutcome,
};

/// Issued by the owning Agent after authentication and acquiring Session
/// mutation admission. This is never deserialized from transport arguments.
pub struct MutationAuthority<'a> {
    pub caller: &'a str,
    pub session: &'a SessionRef,
    pub instance: &'a str,
}

pub struct CodingAgentService {
    pub(crate) agent_id: String,
    pub(crate) providers: BTreeMap<String, (ProviderDescriptor, Arc<dyn Provider>)>,
    history_scopes: Arc<dyn HistoryScopeResolver>,
    pub(crate) receipts: Arc<ReceiptStore>,
    pub(crate) event_stream: Arc<CodingAgentEventStream>,
    pub(crate) tracker: RuntimeGenerationTracker,
    pub(crate) permissions: Mutex<PermissionState>,
}

impl CodingAgentService {
    pub fn new(
        agent_id: impl Into<String>,
        providers: impl IntoIterator<Item = Arc<dyn Provider>>,
        history_scopes: Arc<dyn HistoryScopeResolver>,
    ) -> Result<Self, Refusal> {
        Self::with_receipt_store(
            agent_id,
            providers,
            history_scopes,
            Arc::new(ReceiptStore::in_memory()),
        )
    }

    pub fn with_receipt_store(
        agent_id: impl Into<String>,
        providers: impl IntoIterator<Item = Arc<dyn Provider>>,
        history_scopes: Arc<dyn HistoryScopeResolver>,
        receipts: Arc<ReceiptStore>,
    ) -> Result<Self, Refusal> {
        let agent_id = agent_id.into();
        if agent_id.is_empty() {
            return Err(Refusal::InvalidArgument);
        }
        let mut registry = BTreeMap::new();
        for provider in providers {
            let descriptor = provider.descriptor();
            if descriptor.provider_id.is_empty() || descriptor.display_name.is_empty() {
                return Err(Refusal::InvalidArgument);
            }
            if registry
                .insert(descriptor.provider_id.clone(), (descriptor, provider))
                .is_some()
            {
                return Err(Refusal::Conflict);
            }
        }
        Ok(Self {
            agent_id,
            providers: registry,
            history_scopes,
            receipts,
            event_stream: Arc::new(CodingAgentEventStream::new()),
            tracker: RuntimeGenerationTracker::new(),
            permissions: Mutex::new(PermissionState::default()),
        })
    }

    pub fn receipt_store(&self) -> &Arc<ReceiptStore> {
        &self.receipts
    }

    pub fn event_stream(&self) -> &Arc<CodingAgentEventStream> {
        &self.event_stream
    }

    pub fn runtime_generation(
        &self,
        agent_id: &str,
        session: &str,
        provider_id: &str,
    ) -> Option<u64> {
        self.tracker
            .current_generation(agent_id, session, provider_id)
    }

    pub(crate) fn authorize_owner(&self, agent_id: &str) -> Result<(), Refusal> {
        if agent_id != self.agent_id {
            return Err(Refusal::Forbidden);
        }
        Ok(())
    }

    pub(crate) fn authorize_session(&self, target: &SessionRef) -> Result<(), Refusal> {
        self.authorize_owner(&target.agent_id)?;
        if target.session.is_empty() {
            return Err(Refusal::InvalidArgument);
        }
        Ok(())
    }

    pub fn providers(&self, agent_id: &str) -> Result<Vec<ProviderDescriptor>, Refusal> {
        self.authorize_owner(agent_id)?;
        Ok(self
            .providers
            .values()
            .map(|(descriptor, _)| descriptor.clone())
            .collect())
    }

    pub(crate) fn canonical_provider_key<'a>(&self, id: &'a str) -> &'a str {
        if self.providers.contains_key(id) {
            id
        } else {
            CodingAgentProviderId::normalize_or_passthrough(id)
        }
    }

    pub(crate) fn provider(&self, id: &str) -> Result<&dyn Provider, Refusal> {
        self.providers
            .get(self.canonical_provider_key(id))
            .map(|(_, provider)| provider.as_ref())
            .ok_or(Refusal::NotFound)
    }

    pub async fn resolve_history_scope(
        &self,
        agent_id: &str,
        provider_id: &str,
        selector: HistorySelector<'_>,
    ) -> Result<HistoryScope, Refusal> {
        self.authorize_owner(agent_id)?;
        let canonical = self.canonical_provider_key(provider_id);
        self.provider(canonical)?;
        match selector {
            HistorySelector::Session(session) => self.authorize_session(session)?,
            HistorySelector::Explicit("") => return Err(Refusal::InvalidArgument),
            _ => {}
        }
        let scope = self
            .history_scopes
            .resolve(agent_id, canonical, selector)
            .await?;
        if scope.agent_id != agent_id
            || scope.provider_id != canonical
            || scope.storage_scope_id.is_empty()
            || matches!(selector, HistorySelector::Explicit(id) if scope.storage_scope_id != id)
        {
            return Err(Refusal::BackendError);
        }
        Ok(scope)
    }

    async fn authorize_scope(&self, scope: &HistoryScope) -> Result<(), Refusal> {
        self.resolve_history_scope(
            &scope.agent_id,
            &scope.provider_id,
            HistorySelector::Explicit(&scope.storage_scope_id),
        )
        .await?;
        Ok(())
    }

    pub async fn status(
        &self,
        target: &SessionRef,
        filter: Option<&str>,
    ) -> Result<Vec<(String, Discovery)>, Refusal> {
        self.authorize_session(target)?;
        if let Some(id) = filter {
            let canonical = self.canonical_provider_key(id);
            let result = self.provider(canonical)?.status(target).await?;
            if !matches!(result, Discovery::Unknown) {
                self.receipts.mark_reconciled_for_session(target, canonical);
            }
            return Ok(vec![(canonical.into(), result)]);
        }

        let mut observations = Vec::new();
        for (id, (_, provider)) in &self.providers {
            let result = provider.status(target).await.unwrap_or(Discovery::Unknown);
            if !matches!(result, Discovery::Unknown) {
                self.receipts.mark_reconciled_for_session(target, id);
            }
            observations.push((id.clone(), result));
        }
        Ok(observations)
    }

    pub async fn conversations(&self, query: &HistoryQuery) -> Result<HistoryPage, Refusal> {
        self.authorize_scope(&query.scope).await?;
        history::validate_limit(query.limit, 20)?;
        let provider = self.provider(&query.scope.provider_id)?;
        let snapshot = provider.conversations(&query.scope).await?;
        let page = history::page(query, snapshot)?;
        self.receipts
            .mark_reconciled_for_provider(&query.scope.agent_id, &query.scope.provider_id);
        Ok(page)
    }

    pub async fn messages(&self, query: &MessageQuery) -> Result<MessagePage, Refusal> {
        let limit = history::validate_limit(query.limit, 50)?;
        let conversation = &query.conversation_ref;
        self.authorize_scope(&conversation.scope).await?;
        if conversation.provider_conversation_id.is_empty() {
            return Err(Refusal::InvalidArgument);
        }
        let provider = self.provider(&conversation.scope.provider_id)?;
        let snapshot = provider.messages(conversation).await?;
        if &snapshot.conversation.conversation_ref != conversation
            || snapshot.generation.is_empty()
            || snapshot.items.len() > history::MAX_SNAPSHOT_ITEMS
        {
            return Err(Refusal::BackendError);
        }
        let (items, next_cursor) = history::window(
            snapshot.items,
            query.cursor.as_deref(),
            limit,
            &(conversation, &snapshot.generation),
        )?;
        self.receipts.mark_reconciled_for_provider(
            &conversation.scope.agent_id,
            &conversation.scope.provider_id,
        );
        Ok(MessagePage {
            conversation: snapshot.conversation,
            items,
            next_cursor,
            completeness: snapshot.completeness,
        })
    }

    /// Query conversations using the canonical read model (#5709).
    /// Existing [`Self::conversations`] remains untouched for v1/v2 consumers.
    pub async fn canonical_conversations(
        &self,
        query: &CanonicalHistoryQuery,
    ) -> Result<CanonicalHistoryPage, Refusal> {
        self.authorize_scope(&query.scope).await?;
        read_pagination::validate_limit(query.limit, read_pagination::DEFAULT_HISTORY_PAGE_LIMIT)?;
        let provider = self.provider(&query.scope.provider_id)?;
        let snapshot = provider.canonical_conversations(&query.scope).await?;
        let page = read_pagination::page_conversations(query, snapshot)?;
        self.receipts
            .mark_reconciled_for_provider(&query.scope.agent_id, &query.scope.provider_id);
        Ok(page)
    }

    /// Query conversation messages using the canonical read model (#5709),
    /// with append-vs-rewrite invalidation and explicit retention boundaries.
    /// Existing [`Self::messages`] remains untouched for v1/v2 consumers.
    pub async fn canonical_messages(
        &self,
        query: &CanonicalMessageQuery,
    ) -> Result<CanonicalPageOutcome, Refusal> {
        read_pagination::validate_limit(query.limit, read_pagination::DEFAULT_MESSAGE_PAGE_LIMIT)?;
        let conversation = &query.conversation_ref;
        self.authorize_scope(&conversation.scope).await?;
        if conversation.provider_conversation_id.is_empty() {
            return Err(Refusal::InvalidArgument);
        }
        let provider = self.provider(&conversation.scope.provider_id)?;
        let snapshot = provider.canonical_messages(conversation).await?;
        if &snapshot.conversation.conversation_ref != conversation
            || snapshot.source_generation.is_empty()
        {
            return Err(Refusal::BackendError);
        }
        let outcome = read_pagination::page_messages(query, snapshot)?;
        self.receipts.mark_reconciled_for_provider(
            &conversation.scope.agent_id,
            &conversation.scope.provider_id,
        );
        Ok(outcome)
    }

    fn authorize_mutation(
        &self,
        authority: &MutationAuthority<'_>,
        target: &SessionRef,
        expected_instance: &str,
    ) -> Result<(), Refusal> {
        self.authorize_session(target)?;
        if authority.session != target || authority.caller.is_empty() {
            return Err(Refusal::Forbidden);
        }
        if authority.instance.is_empty() || authority.instance != expected_instance {
            return Err(Refusal::Conflict);
        }
        Ok(())
    }

    pub async fn enter(
        &self,
        authority: &MutationAuthority<'_>,
        target: &EnterTarget,
        request_id: &str,
    ) -> Result<EnterOutcome, Refusal> {
        self.authorize_mutation(
            authority,
            &target.session,
            &target.expected_session_instance_id,
        )?;
        if let EnterMode::Resume { conversation_ref } = &target.mode {
            self.authorize_owner(&conversation_ref.scope.agent_id)?;
            if conversation_ref.scope.provider_id != target.provider_id {
                return Err(Refusal::Conflict);
            }
        }
        mutation(
            &self.receipts,
            ReceiptOperation::Enter,
            authority,
            &target.provider_id,
            request_id,
            target,
            ReceiptOutcome::enter(Ok(EnterOutcome::Indeterminate)),
            ReceiptOutcome::enter,
            ReceiptOutcome::into_enter,
            async {
                let provider = self.provider(&target.provider_id)?;
                if let EnterMode::Resume { conversation_ref } = &target.mode {
                    self.authorize_scope(&conversation_ref.scope).await?;
                    if conversation_ref.provider_conversation_id.is_empty() {
                        return Err(Refusal::InvalidArgument);
                    }
                }
                let result = provider.enter(target).await?;
                if let EnterOutcome::Entered {
                    runtime_ref,
                    conversation_ref,
                } = &result
                {
                    if runtime_ref.runtime_instance_id.is_empty()
                        || runtime_ref.target != target.session
                        || runtime_ref.provider_id != target.provider_id
                        || runtime_ref.session_instance_id != target.expected_session_instance_id
                        || conversation_ref.as_ref().is_some_and(|conversation| {
                            conversation.scope.agent_id != target.session.agent_id
                                || conversation.scope.provider_id != target.provider_id
                        })
                        || matches!(&target.mode, EnterMode::Resume { conversation_ref: expected }
                        if conversation_ref.as_ref() != Some(expected))
                    {
                        return Ok(EnterOutcome::Indeterminate);
                    }
                }
                Ok(result)
            },
        )
        .await
    }

    pub async fn cancel(
        &self,
        authority: &MutationAuthority<'_>,
        cancellation: &CancelTarget,
        request_id: &str,
    ) -> Result<CancelOutcome, Refusal> {
        let target = &cancellation.target;
        let runtime = &target.runtime_ref;
        self.authorize_mutation(authority, &runtime.target, &runtime.session_instance_id)?;
        mutation(
            &self.receipts,
            ReceiptOperation::Cancel,
            authority,
            &runtime.provider_id,
            request_id,
            cancellation,
            ReceiptOutcome::cancel(Ok(CancelOutcome::Indeterminate)),
            ReceiptOutcome::cancel,
            ReceiptOutcome::into_cancel,
            async {
                let provider = self.provider(&runtime.provider_id)?;
                let observation = verified_observation(provider, target).await?;
                provider
                    .control_capability(&observation, RuntimeControlOperation::Cancel)
                    .await?;
                match (
                    &observation.native_turn_ref,
                    &cancellation.expected_native_turn_ref,
                ) {
                    (Some(actual), Some(expected)) if actual == expected => {}
                    (None, None) => {}
                    _ => return Err(Refusal::Conflict),
                }
                provider.cancel(cancellation).await
            },
        )
        .await
    }

    pub async fn exit(
        &self,
        authority: &MutationAuthority<'_>,
        target: &GuardedRuntime,
        request_id: &str,
    ) -> Result<ExitOutcome, Refusal> {
        let runtime = &target.runtime_ref;
        self.authorize_mutation(authority, &runtime.target, &runtime.session_instance_id)?;
        mutation(
            &self.receipts,
            ReceiptOperation::Exit,
            authority,
            &runtime.provider_id,
            request_id,
            target,
            ReceiptOutcome::exit(Ok(ExitOutcome::Indeterminate)),
            ReceiptOutcome::exit,
            ReceiptOutcome::into_exit,
            async {
                let provider = self.provider(&runtime.provider_id)?;
                let observation = verified_observation(provider, target).await?;
                provider
                    .control_capability(&observation, RuntimeControlOperation::Exit)
                    .await?;
                provider.exit(target).await
            },
        )
        .await
    }

    pub async fn submit(
        &self,
        authority: &MutationAuthority<'_>,
        target: &GuardedRuntime,
        request_id: &str,
        prompt: &str,
    ) -> Result<SubmitOutcome, Refusal> {
        let runtime = &target.runtime_ref;
        self.authorize_mutation(authority, &runtime.target, &runtime.session_instance_id)?;
        if prompt.is_empty() || prompt.len() > 16 * 1024 {
            return Err(Refusal::InvalidArgument);
        }
        mutation(
            &self.receipts,
            ReceiptOperation::Submit,
            authority,
            &runtime.provider_id,
            request_id,
            &(target, prompt),
            ReceiptOutcome::submit(Ok(SubmitOutcome::Indeterminate)),
            ReceiptOutcome::submit,
            ReceiptOutcome::into_submit,
            async {
                let provider = self.provider(&runtime.provider_id)?;
                let observation = verified_observation(provider, target).await?;
                provider
                    .control_capability(&observation, RuntimeControlOperation::Submit)
                    .await?;
                if observation.activity != RuntimeActivity::Idle {
                    return Err(Refusal::Conflict);
                }
                match provider.submit(target, prompt).await {
                    SubmitOutcome::RefusedBeforeSend { reason } => Err(reason),
                    SubmitOutcome::Accepted {
                        ref conversation_ref,
                        ..
                    } if target
                        .expected_conversation_ref
                        .as_ref()
                        .is_some_and(|expected| expected != conversation_ref)
                        || conversation_ref.scope.agent_id != runtime.target.agent_id
                        || conversation_ref.scope.provider_id != runtime.provider_id =>
                    {
                        Ok(SubmitOutcome::Indeterminate)
                    }
                    outcome => Ok(outcome),
                }
            },
        )
        .await
    }
}

#[allow(clippy::too_many_arguments)]
async fn mutation<T>(
    receipts: &ReceiptStore,
    operation: ReceiptOperation,
    authority: &MutationAuthority<'_>,
    provider_id: &str,
    request_id: &str,
    payload: &impl Serialize,
    indeterminate: ReceiptOutcome,
    wrap: impl FnOnce(Result<T, Refusal>) -> ReceiptOutcome,
    unwrap: impl FnOnce(ReceiptOutcome) -> Result<Result<T, Refusal>, Refusal>,
    dispatch: impl std::future::Future<Output = Result<T, Refusal>>,
) -> Result<T, Refusal> {
    if request_id.is_empty() || request_id.len() > 128 {
        return Err(Refusal::InvalidArgument);
    }
    let encoded = serde_json::to_vec(payload).map_err(|_| Refusal::BackendError)?;
    let digest = payload_sha256_hex(&encoded);
    let attempt = match receipts.admit(AttemptContext {
        caller: authority.caller.to_owned(),
        operation,
        operation_request_id: request_id.to_owned(),
        payload_sha256: digest,
        session: authority.session.clone(),
        session_instance_id: authority.instance.to_owned(),
        provider_id: provider_id.to_owned(),
        indeterminate,
    })? {
        Admission::Replay(outcome) => return unwrap(outcome)?,
        Admission::Started(attempt) => attempt,
    };
    let outcome = dispatch.await;
    let wrapped = wrap(outcome);
    attempt.record(&wrapped)?;
    unwrap(wrapped)?
}

async fn verified_observation(
    provider: &dyn Provider,
    target: &GuardedRuntime,
) -> Result<Box<RuntimeObservation>, Refusal> {
    let runtime = &target.runtime_ref;
    let Discovery::Present { observation } = provider.status(&runtime.target).await? else {
        return Err(Refusal::Conflict);
    };
    if runtime.runtime_instance_id.is_empty()
        || &observation.runtime_ref != runtime
        || observation.process != ProcessPresence::Running
        || observation.freshness != Freshness::Current
    {
        return Err(Refusal::Conflict);
    }
    match (&observation.binding, &target.expected_conversation_ref) {
        (Binding::Verified { conversation_ref }, Some(expected))
            if conversation_ref == expected
                && expected.scope.agent_id == runtime.target.agent_id
                && expected.scope.provider_id == runtime.provider_id => {}
        (Binding::Unbound, None) => {}
        _ => return Err(Refusal::Conflict),
    }
    Ok(observation)
}
