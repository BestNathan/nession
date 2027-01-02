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
        payload_sha256_hex, Admission, AdmitError, AttemptContext, ReceiptOperation,
        ReceiptOutcome, ReceiptStore,
    },
    service_unified::PermissionState,
    unified::RuntimeGenerationTracker,
    Binding, CancelOutcome, CancelTarget, Discovery, EnterMode, EnterOutcome, EnterTarget,
    ExitOutcome, Freshness, GuardedRuntime, HistoryPage, HistoryQuery, HistoryScope,
    HistoryScopeResolver, HistorySelector, MessagePage, MessageQuery, ProcessPresence, Provider,
    ProviderDescriptor, ProviderReadiness, Refusal, RefusalDetail, RefusalDiagnostic,
    RuntimeActivity, RuntimeControlOperation, RuntimeControlTransport, RuntimeObservation,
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

    /// Return registered providers enriched with bounded, non-mutating
    /// readiness diagnostics (`#5899`).
    ///
    /// When `session` is `None`, providers that require a Session boundary
    /// return `unobservable` (`probe_scope = "session_required"`) rather than
    /// falling back to the Agent daemon's `PATH` or `HOME`.
    pub async fn providers_with_readiness(
        &self,
        agent_id: &str,
        session: Option<&SessionRef>,
    ) -> Result<Vec<crate::protocol::providers::v2::ProviderEntry>, Refusal> {
        self.authorize_owner(agent_id)?;
        if let Some(target) = session {
            self.authorize_session(target)?;
        }
        let entries: Vec<(ProviderDescriptor, Arc<dyn Provider>)> = self
            .providers
            .values()
            .map(|(d, p)| (d.clone(), Arc::clone(p)))
            .collect();
        let mut out = Vec::with_capacity(entries.len());
        for (descriptor, provider) in entries {
            let readiness = provider.probe_readiness(session).await;
            out.push(crate::protocol::providers::v2::ProviderEntry {
                provider_id: descriptor.provider_id,
                display_name: descriptor.display_name,
                readiness,
            });
        }
        Ok(out)
    }

    /// Run a bounded, non-mutating readiness probe for a single registered provider (`#5899`).
    pub async fn probe_provider_readiness(
        &self,
        provider_id: &str,
        session: Option<&SessionRef>,
    ) -> Option<ProviderReadiness> {
        let canonical = self.canonical_provider_key(provider_id);
        let provider = self
            .providers
            .get(canonical)
            .map(|(_, provider)| Arc::clone(provider))?;
        provider.probe_readiness(session).await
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
        self.authorize_mutation_diagnosed(authority, target, expected_instance)
            .map_err(|diag| diag.refusal)
    }

    fn authorize_mutation_diagnosed(
        &self,
        authority: &MutationAuthority<'_>,
        target: &SessionRef,
        expected_instance: &str,
    ) -> Result<(), RefusalDiagnostic> {
        if target.agent_id != self.agent_id {
            return Err(RefusalDiagnostic::for_field(
                Refusal::Forbidden,
                "agent_id",
                "unauthorized_agent",
                false,
                "Field `agent_id` does not match the owning Agent for this request.",
                "Address the call to the owning `agent_id` returned by `nession_server_list_agents`.",
            ));
        }
        if target.session.is_empty() {
            return Err(RefusalDiagnostic::for_field(
                Refusal::InvalidArgument,
                "session",
                "empty",
                false,
                "Field `session` must be a non-empty string.",
                "Pass `<session_name>` or `<agent_id>:<session_name>` from `nession_agent_list_sessions`.",
            ));
        }
        if authority.session != target || authority.caller.is_empty() {
            return Err(RefusalDiagnostic::for_field(
                Refusal::Forbidden,
                "session",
                "unauthorized_session",
                false,
                "Caller is not authorized to mutate the addressed `session`.",
                "Verify `agent_id` and `session` match the authorized Session target.",
            ));
        }
        if expected_instance.is_empty() {
            return Err(RefusalDiagnostic::for_field(
                Refusal::InvalidArgument,
                "expected_session_instance_id",
                "empty",
                false,
                "Field `expected_session_instance_id` must be a non-empty string.",
                "Read the durable `instance_id` from `nession_agent_list_sessions` or `nession_session_create`.",
            ));
        }
        if authority.instance.is_empty() || authority.instance != expected_instance {
            return Err(RefusalDiagnostic::for_field(
                Refusal::Conflict,
                "expected_session_instance_id",
                "session_instance_mismatch",
                true,
                "Field `expected_session_instance_id` does not match the live Session incarnation.",
                "Re-read the current `instance_id` via `nession_agent_list_sessions` and `nession_coding_agent_status` before retrying.",
            ));
        }
        Ok(())
    }

    pub async fn enter(
        &self,
        authority: &MutationAuthority<'_>,
        target: &EnterTarget,
        request_id: &str,
    ) -> Result<EnterOutcome, Refusal> {
        self.enter_detailed(authority, target, request_id)
            .await
            .map_err(|detail| detail.refusal)
    }

    /// Variant of [`Self::enter`] preserving structured [`RefusalDetail`]
    /// diagnostics (`reason`, `retryable`, `remediation`) across direct refusals
    /// and terminal idempotency receipt replays (`#5899`).
    pub async fn enter_detailed(
        &self,
        authority: &MutationAuthority<'_>,
        target: &EnterTarget,
        request_id: &str,
    ) -> Result<EnterOutcome, RefusalDetail> {
        self.authorize_mutation(
            authority,
            &target.session,
            &target.expected_session_instance_id,
        )?;
        if let EnterMode::Resume { conversation_ref } = &target.mode {
            self.authorize_owner(&conversation_ref.scope.agent_id)?;
            if conversation_ref.scope.provider_id != target.provider_id {
                return Err(Refusal::Conflict.into());
            }
        }
        mutation_detailed(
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
                        return Err(Refusal::InvalidArgument.into());
                    }
                }
                let result = provider.enter_detailed(target).await?;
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
        self.submit_diagnosed(authority, target, request_id, prompt)
            .await
            .map_err(|diag| diag.refusal)
    }

    /// Submit a prompt with structured, sanitized field-level refusal
    /// diagnostics (`#5898`).
    pub async fn submit_diagnosed(
        &self,
        authority: &MutationAuthority<'_>,
        target: &GuardedRuntime,
        request_id: &str,
        prompt: &str,
    ) -> Result<SubmitOutcome, RefusalDiagnostic> {
        let runtime = &target.runtime_ref;
        self.authorize_mutation_diagnosed(
            authority,
            &runtime.target,
            &runtime.session_instance_id,
        )?;
        if runtime.provider_id.is_empty() {
            return Err(RefusalDiagnostic::for_field(
                Refusal::InvalidArgument,
                "provider_id",
                "empty",
                false,
                "Field `provider_id` must be a non-empty string.",
                "Read registered provider IDs from `nession_coding_agent_list_providers`.",
            ));
        }
        if runtime.runtime_instance_id.is_empty() {
            return Err(RefusalDiagnostic::for_field(
                Refusal::InvalidArgument,
                "runtime_instance_id",
                "empty",
                false,
                "Field `runtime_instance_id` must be a non-empty string.",
                "Read the live `runtime_instance_id` from `nession_coding_agent_status` or `nession_coding_agent_enter`.",
            ));
        }
        if request_id.is_empty() {
            return Err(RefusalDiagnostic::for_field(
                Refusal::InvalidArgument,
                "operation_request_id",
                "empty",
                false,
                "Field `operation_request_id` must be a non-empty string.",
                "Supply a unique non-empty idempotency key (<= 128 bytes) and retain it for reconciliation.",
            ));
        }
        if request_id.len() > 128 {
            return Err(RefusalDiagnostic::for_field(
                Refusal::InvalidArgument,
                "operation_request_id",
                "exceeds_max_length",
                false,
                "Field `operation_request_id` exceeds the 128-byte maximum length.",
                "Shorten `operation_request_id` to 1..=128 bytes (for example a UUID).",
            ));
        }
        if prompt.is_empty() {
            return Err(RefusalDiagnostic::for_field(
                Refusal::InvalidArgument,
                "prompt",
                "empty",
                false,
                "Field `prompt` must be a non-empty string.",
                "Provide a non-empty UTF-8 prompt before calling `nession_coding_agent_submit`.",
            ));
        }
        if prompt.len() > 16 * 1024 {
            return Err(RefusalDiagnostic::for_field(
                Refusal::InvalidArgument,
                "prompt",
                "exceeds_max_bytes",
                false,
                "Field `prompt` exceeds the 16384-byte maximum payload size.",
                "Shorten `prompt` so it fits within 16384 UTF-8 bytes (including framing on `managed_pty`).",
            ));
        }
        if let Some(conv) = target.expected_conversation_ref.as_ref() {
            if conv.provider_conversation_id.trim().is_empty()
                || conv.scope.agent_id.trim().is_empty()
                || conv.scope.provider_id.trim().is_empty()
                || conv.scope.storage_scope_id.trim().is_empty()
            {
                return Err(RefusalDiagnostic::for_field(
                    Refusal::InvalidArgument,
                    "expected_conversation_ref",
                    "malformed",
                    false,
                    "Field `expected_conversation_ref` contains empty required scope or conversation identifiers.",
                    "Pass the exact `conversation_ref` returned by `nession_coding_agent_status`, or omit / pass `null` on a fresh unbound runtime.",
                ));
            }
        }

        let canonical_provider = self.canonical_provider_key(&runtime.provider_id);
        let encoded = serde_json::to_vec(&(target, prompt)).map_err(|_| {
            RefusalDiagnostic::from_refusal("nession_coding_agent_submit", Refusal::BackendError)
        })?;
        let digest = payload_sha256_hex(&encoded);

        // Admit / replay BEFORE live observation checks so an exact retry of an
        // already-accepted unbound first-turn submit replays idempotently even
        // after the runtime binds to a conversation_ref (#5898).
        let attempt = match self.receipts.admit_detailed(AttemptContext {
            caller: authority.caller.to_owned(),
            operation: ReceiptOperation::Submit,
            operation_request_id: request_id.to_owned(),
            payload_sha256: digest,
            session: authority.session.clone(),
            session_instance_id: authority.instance.to_owned(),
            provider_id: canonical_provider.to_owned(),
            indeterminate: ReceiptOutcome::submit(Ok(SubmitOutcome::Indeterminate)),
        }) {
            Ok(Admission::Replay(outcome, _)) => {
                let replayed = outcome.into_submit().map_err(|r| {
                    RefusalDiagnostic::from_refusal("nession_coding_agent_submit", r)
                })?;
                return match replayed {
                    Ok(submit_outcome) => Ok(submit_outcome),
                    Err(Refusal::InvalidArgument) => {
                        match crate::pty::validate_managed_pty_prompt(prompt, 1) {
                            Err(diag) => Err(diag),
                            Ok(_) => Err(RefusalDiagnostic::from_refusal(
                                "nession_coding_agent_submit",
                                Refusal::InvalidArgument,
                            )),
                        }
                    }
                    Err(refusal) => Err(RefusalDiagnostic::from_refusal(
                        "nession_coding_agent_submit",
                        refusal,
                    )),
                };
            }
            Ok(Admission::Started(attempt)) => attempt,
            Err(AdmitError::PayloadMismatch) => {
                return Err(RefusalDiagnostic::for_field(
                    Refusal::Conflict,
                    "operation_request_id",
                    "idempotency_payload_mismatch",
                    false,
                    "Field `operation_request_id` was already used with a different request payload.",
                    "Reuse the exact original request payload when reconciling this `operation_request_id`, or generate a fresh unique key for a new prompt.",
                ));
            }
            Err(AdmitError::InFlight) => {
                return Err(RefusalDiagnostic::for_field(
                    Refusal::Conflict,
                    "operation_request_id",
                    "request_in_flight",
                    true,
                    "Field `operation_request_id` matches a submission that is currently in flight.",
                    "Wait briefly and reconcile via `nession_coding_agent_status` and `nession_coding_agent_get_conversation` using the same `operation_request_id`.",
                ));
            }
            Err(AdmitError::UnreconciledIndeterminateBarrier) => {
                return Err(RefusalDiagnostic::for_field(
                    Refusal::Conflict,
                    "operation_request_id",
                    "unreconciled_indeterminate_barrier",
                    true,
                    "A prior mutation for this Session incarnation and provider has an unreconciled indeterminate outcome.",
                    "Reconcile via `nession_coding_agent_status` or `nession_coding_agent_get_conversation` before submitting a new `operation_request_id`.",
                ));
            }
            Err(other) => {
                return Err(RefusalDiagnostic::from_refusal(
                    "nession_coding_agent_submit",
                    other.into_refusal(),
                ));
            }
        };

        let outcome: Result<SubmitOutcome, RefusalDiagnostic> = async {
            let provider = self.provider(&runtime.provider_id).map_err(|_| {
                RefusalDiagnostic::for_field(
                    Refusal::NotFound,
                    "provider_id",
                    "provider_not_found",
                    false,
                    "Field `provider_id` is not registered on this Agent.",
                    "Read registered provider IDs via `nession_coding_agent_list_providers`.",
                )
            })?;
            let observation = verified_observation_diagnosed(provider, target).await?;
            provider
                .control_capability(&observation, RuntimeControlOperation::Submit)
                .await
                .map_err(|r| match r {
                    Refusal::Unsupported => RefusalDiagnostic::new(
                        Refusal::Unsupported,
                        "control_unsupported",
                        false,
                        "The observed runtime does not support programmatic `submit` (for example, an observation-only manual TUI).",
                        "Start a managed runtime via `nession_coding_agent_enter` (`managed_pty` default for AGY or explicit `native_acp`).",
                    ),
                    other => RefusalDiagnostic::from_refusal("nession_coding_agent_submit", other),
                })?;

            // Validate multiline/control-byte rules & encoded transport budget
            // BEFORE checking busy/idle or writing any bytes to a PTY runtime.
            if matches!(
                observation.control_transport,
                Some(RuntimeControlTransport::ManagedPty | RuntimeControlTransport::ObservedPty)
            ) {
                crate::pty::validate_managed_pty_prompt(prompt, 1)?;
            }

            if observation.activity != RuntimeActivity::Idle {
                return Err(RefusalDiagnostic::for_field(
                    Refusal::Conflict,
                    "runtime_instance_id",
                    "runtime_not_idle",
                    true,
                    "The addressed runtime is not currently `idle` and cannot accept a new prompt.",
                    "Inspect current activity and any `waiting_reason` via `nession_coding_agent_status` (or `nession_coding_agent_permissions` if waiting on approval) before retrying.",
                ));
            }

            match provider.submit(target, prompt).await {
                SubmitOutcome::RefusedBeforeSend { reason } => {
                    if reason == Refusal::InvalidArgument {
                        crate::pty::validate_managed_pty_prompt(prompt, 1)?;
                    }
                    if reason == Refusal::Conflict {
                        return Err(RefusalDiagnostic::new(
                            Refusal::Conflict,
                            "provider_precondition_conflict",
                            true,
                            "Provider refused submission before send due to a live precondition conflict (dirty composer, held ControlLease, waiting prompt, or competing runtime).",
                            "Re-read `nession_coding_agent_status` and verify composer readiness, lease ownership, and single-writer fences before retrying.",
                        ));
                    }
                    Err(RefusalDiagnostic::from_refusal(
                        "nession_coding_agent_submit",
                        reason,
                    ))
                }
                SubmitOutcome::Accepted {
                    ref conversation_ref,
                    ..
                } if target
                    .expected_conversation_ref
                    .as_ref()
                    .is_some_and(|expected| expected != conversation_ref)
                    || conversation_ref.scope.agent_id != runtime.target.agent_id
                    || (conversation_ref.scope.provider_id != runtime.provider_id
                        && conversation_ref.scope.provider_id != canonical_provider) =>
                {
                    Ok(SubmitOutcome::Indeterminate)
                }
                outcome => Ok(outcome),
            }
        }
        .await;

        let wrapped = ReceiptOutcome::submit(outcome.as_ref().cloned().map_err(|d| d.refusal));
        attempt
            .record(&wrapped)
            .map_err(|r| RefusalDiagnostic::from_refusal("nession_coding_agent_submit", r))?;
        outcome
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
        Admission::Replay(outcome, _) => return unwrap(outcome)?,
        Admission::Started(attempt) => attempt,
    };
    let outcome = dispatch.await;
    let wrapped = wrap(outcome);
    attempt.record(&wrapped)?;
    unwrap(wrapped)?
}

#[allow(clippy::too_many_arguments)]
async fn mutation_detailed<T>(
    receipts: &ReceiptStore,
    operation: ReceiptOperation,
    authority: &MutationAuthority<'_>,
    provider_id: &str,
    request_id: &str,
    payload: &impl Serialize,
    indeterminate: ReceiptOutcome,
    wrap: impl FnOnce(Result<T, Refusal>) -> ReceiptOutcome,
    unwrap: impl FnOnce(ReceiptOutcome) -> Result<Result<T, Refusal>, Refusal>,
    dispatch: impl std::future::Future<Output = Result<T, RefusalDetail>>,
) -> Result<T, RefusalDetail> {
    if request_id.is_empty() || request_id.len() > 128 {
        return Err(Refusal::InvalidArgument.into());
    }
    let encoded =
        serde_json::to_vec(payload).map_err(|_| RefusalDetail::from(Refusal::BackendError))?;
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
        Admission::Replay(outcome, detail) => {
            return match unwrap(outcome)? {
                Ok(value) => Ok(value),
                Err(refusal) => Err(detail.unwrap_or_else(|| RefusalDetail::from(refusal))),
            };
        }
        Admission::Started(attempt) => attempt,
    };
    match dispatch.await {
        Ok(value) => {
            let wrapped = wrap(Ok(value));
            attempt.record(&wrapped)?;
            unwrap(wrapped)?.map_err(RefusalDetail::from)
        }
        Err(detail) => {
            let wrapped = wrap(Err(detail.refusal));
            attempt.record_with_detail(&wrapped, Some(detail.clone()))?;
            Err(detail)
        }
    }
}

async fn verified_observation(
    provider: &dyn Provider,
    target: &GuardedRuntime,
) -> Result<Box<RuntimeObservation>, Refusal> {
    verified_observation_diagnosed(provider, target)
        .await
        .map_err(|diag| diag.refusal)
}

async fn verified_observation_diagnosed(
    provider: &dyn Provider,
    target: &GuardedRuntime,
) -> Result<Box<RuntimeObservation>, RefusalDiagnostic> {
    let runtime = &target.runtime_ref;
    let discovery = provider
        .status(&runtime.target)
        .await
        .map_err(|r| RefusalDiagnostic::from_refusal("nession_coding_agent_submit", r))?;
    let Discovery::Present { observation } = discovery else {
        let (condition, message) = match discovery {
            Discovery::Absent => (
                "runtime_not_present",
                "No live runtime is currently present for the addressed provider and Session.",
            ),
            Discovery::Ambiguous { .. } => (
                "runtime_ambiguous",
                "Multiple candidate runtimes were observed; cannot safely target one runtime instance.",
            ),
            Discovery::Unknown => (
                "runtime_unknown",
                "Runtime presence could not be verified truthfully for this Session.",
            ),
            Discovery::Present { .. } => unreachable!(),
        };
        return Err(RefusalDiagnostic::for_field(
            Refusal::Conflict,
            "runtime_instance_id",
            condition,
            true,
            message,
            "Call `nession_coding_agent_status` to observe the live runtime (or launch one with `nession_coding_agent_enter`) before retrying.",
        ));
    };
    if runtime.runtime_instance_id.is_empty() {
        return Err(RefusalDiagnostic::for_field(
            Refusal::InvalidArgument,
            "runtime_instance_id",
            "empty",
            false,
            "Field `runtime_instance_id` must be a non-empty string.",
            "Read the live `runtime_instance_id` from `nession_coding_agent_status` or `nession_coding_agent_enter`.",
        ));
    }
    if observation.runtime_ref.session_instance_id != runtime.session_instance_id {
        return Err(RefusalDiagnostic::for_field(
            Refusal::Conflict,
            "expected_session_instance_id",
            "session_instance_mismatch",
            true,
            "Field `expected_session_instance_id` does not match the observed runtime's Session incarnation.",
            "Re-read `nession_coding_agent_status` and pass the current `session_instance_id`.",
        ));
    }
    if &observation.runtime_ref != runtime {
        return Err(RefusalDiagnostic::for_field(
            Refusal::Conflict,
            "runtime_instance_id",
            "runtime_instance_mismatch",
            true,
            "Field `runtime_instance_id` does not match the currently observed live runtime instance.",
            "Re-read `nession_coding_agent_status` and pass the current `runtime_instance_id` before retrying.",
        ));
    }
    if observation.process != ProcessPresence::Running {
        return Err(RefusalDiagnostic::for_field(
            Refusal::Conflict,
            "runtime_instance_id",
            "runtime_not_running",
            true,
            "The addressed runtime process is not currently running.",
            "Re-read `nession_coding_agent_status` and launch or resume a runtime via `nession_coding_agent_enter`.",
        ));
    }
    if observation.freshness != Freshness::Current {
        return Err(RefusalDiagnostic::for_field(
            Refusal::Conflict,
            "runtime_instance_id",
            "observation_stale",
            true,
            "The observed runtime snapshot is not fresh enough to authorize mutation.",
            "Re-read `nession_coding_agent_status` until freshness is `current` before retrying.",
        ));
    }
    match (&observation.binding, &target.expected_conversation_ref) {
        (Binding::Verified { conversation_ref }, Some(expected))
            if conversation_ref == expected
                && expected.scope.agent_id == runtime.target.agent_id
                && expected.scope.provider_id == runtime.provider_id => {}
        (Binding::Unbound, None) => {}
        (Binding::Unbound, Some(_)) => {
            return Err(RefusalDiagnostic::for_field(
                Refusal::Conflict,
                "expected_conversation_ref",
                "unbound_runtime_requires_null",
                true,
                "Field `expected_conversation_ref` must be omitted or `null` when submitting the first turn to an unbound (`pre_first_turn`) runtime.",
                "Re-read `nession_coding_agent_status`; if the runtime is still `unbound`, omit `expected_conversation_ref` (or pass `null`).",
            ));
        }
        (Binding::Verified { .. }, None) => {
            return Err(RefusalDiagnostic::for_field(
                Refusal::Conflict,
                "expected_conversation_ref",
                "bound_runtime_requires_expected_conversation_ref",
                true,
                "Field `expected_conversation_ref` is required when the live runtime is already bound to a conversation.",
                "Re-read `nession_coding_agent_status` and pass the exact verified `conversation_ref` as `expected_conversation_ref`.",
            ));
        }
        (Binding::Verified { .. }, Some(_)) => {
            return Err(RefusalDiagnostic::for_field(
                Refusal::Conflict,
                "expected_conversation_ref",
                "conversation_ref_mismatch",
                true,
                "Field `expected_conversation_ref` does not match the conversation currently bound to this runtime.",
                "Re-read `nession_coding_agent_status` and supply the exact current `conversation_ref` (never guess or substitute a previous conversation).",
            ));
        }
        (Binding::Stale | Binding::Ambiguous | Binding::Unsupported, _) => {
            return Err(RefusalDiagnostic::for_field(
                Refusal::Conflict,
                "expected_conversation_ref",
                "binding_not_verifiable",
                true,
                "The live runtime's conversation binding is stale, ambiguous, or unsupported and cannot authorize `submit`.",
                "Re-read `nession_coding_agent_status` and inspect `binding_reason` before retrying or resuming explicitly.",
            ));
        }
    }
    Ok(observation)
}
