use std::{collections::BTreeMap, sync::Arc};

use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::{
    history,
    replay::{Admission, Receipts},
    Availability, Binding, CancelOutcome, CancelTarget, CapabilityMode, Discovery, EnterMode,
    EnterOutcome, EnterTarget, ExitOutcome, Freshness, GuardedRuntime, HistoryPage, HistoryQuery,
    MessagePage, MessageQuery, MessageTarget, Operation, ProcessPresence, Provider,
    ProviderDescriptor, Refusal, RuntimeActivity, RuntimeObservation, SessionRef, SubmitOutcome,
};

/// Issued by the owning Agent after authentication and acquiring Session
/// mutation admission. This is never deserialized from transport arguments.
pub struct MutationAuthority<'a> {
    pub caller: &'a str,
    pub session: &'a SessionRef,
    pub instance: &'a str,
}

pub struct CodingAgentService {
    agent_id: String,
    providers: BTreeMap<String, Arc<dyn Provider>>,
    enters: Receipts<EnterOutcome>,
    submits: Receipts<SubmitOutcome>,
    cancels: Receipts<CancelOutcome>,
    exits: Receipts<ExitOutcome>,
}

impl CodingAgentService {
    pub fn new(
        agent_id: impl Into<String>,
        providers: impl IntoIterator<Item = Arc<dyn Provider>>,
    ) -> Result<Self, Refusal> {
        let agent_id = agent_id.into();
        if agent_id.is_empty() {
            return Err(Refusal::InvalidArgument);
        }
        let mut registry = BTreeMap::new();
        for provider in providers {
            let id = provider.descriptor().provider_id;
            if id.is_empty() {
                return Err(Refusal::InvalidArgument);
            }
            if registry.insert(id, provider).is_some() {
                return Err(Refusal::Conflict);
            }
        }
        Ok(Self {
            agent_id,
            providers: registry,
            enters: Receipts::default(),
            submits: Receipts::default(),
            cancels: Receipts::default(),
            exits: Receipts::default(),
        })
    }

    fn authorize_owner(&self, agent_id: &str) -> Result<(), Refusal> {
        if agent_id != self.agent_id {
            return Err(Refusal::Forbidden);
        }
        Ok(())
    }

    fn authorize_session(&self, target: &SessionRef) -> Result<(), Refusal> {
        self.authorize_owner(&target.agent_id)?;
        if target.session.is_empty() {
            return Err(Refusal::InvalidArgument);
        }
        Ok(())
    }

    pub fn providers(&self, target: &SessionRef) -> Result<Vec<ProviderDescriptor>, Refusal> {
        self.authorize_session(target)?;
        Ok(self
            .providers
            .values()
            .map(|provider| provider.descriptor())
            .collect())
    }

    fn provider(&self, id: &str, operation: Operation) -> Result<&dyn Provider, Refusal> {
        let provider = self.providers.get(id).ok_or(Refusal::Unsupported)?;
        let descriptor = provider.descriptor();
        let capability = descriptor
            .capabilities
            .iter()
            .find(|capability| capability.operation == operation)
            .ok_or(Refusal::Unsupported)?;
        if capability.mode == CapabilityMode::Unsupported {
            return Err(Refusal::Unsupported);
        }
        if descriptor.availability != Availability::Available
            || capability.availability != Availability::Available
        {
            return Err(Refusal::Unavailable);
        }
        Ok(provider.as_ref())
    }

    pub async fn status(
        &self,
        target: &SessionRef,
        filter: Option<&str>,
    ) -> Result<Vec<(String, Discovery)>, Refusal> {
        self.authorize_session(target)?;
        if let Some(id) = filter {
            let result = self.provider(id, Operation::Status)?.status(target).await?;
            return Ok(vec![(id.into(), result)]);
        }

        let mut observations = Vec::new();
        for id in self.providers.keys() {
            match self.provider(id, Operation::Status) {
                Ok(provider) => observations.push((id.clone(), provider.status(target).await?)),
                Err(Refusal::Unsupported) => {}
                Err(Refusal::Unavailable) => observations.push((id.clone(), Discovery::Unknown)),
                Err(error) => return Err(error),
            }
        }
        Ok(observations)
    }

    pub async fn conversations(&self, query: &HistoryQuery) -> Result<HistoryPage, Refusal> {
        self.authorize_owner(&query.scope.agent_id)?;
        history::validate_limit(query.limit, 20)?;
        let provider = self.provider(&query.scope.provider_id, Operation::Conversations)?;
        let snapshot = provider.conversations(&query.scope).await?;
        history::page(query, snapshot)
    }

    pub async fn messages(&self, query: &MessageQuery) -> Result<MessagePage, Refusal> {
        let limit = history::validate_limit(query.limit, 50)?;
        let conversation = match &query.target {
            MessageTarget::Conversation { conversation_ref } => conversation_ref.clone(),
            MessageTarget::Runtime { runtime_ref } => {
                self.authorize_session(&runtime_ref.target)?;
                let provider = self.provider(&runtime_ref.provider_id, Operation::Status)?;
                let Discovery::Present { observation } =
                    provider.status(&runtime_ref.target).await?
                else {
                    return Err(Refusal::Conflict);
                };
                if &observation.runtime_ref != runtime_ref
                    || observation.freshness != Freshness::Current
                    || observation.process != ProcessPresence::Running
                {
                    return Err(Refusal::Conflict);
                }
                let Binding::Verified { conversation_ref } = observation.binding else {
                    return Err(Refusal::Conflict);
                };
                if conversation_ref.scope.provider_id != runtime_ref.provider_id {
                    return Err(Refusal::BackendError);
                }
                conversation_ref
            }
        };
        self.authorize_owner(&conversation.scope.agent_id)?;
        let provider = self.provider(&conversation.scope.provider_id, Operation::Messages)?;
        let snapshot = provider.messages(&conversation).await?;
        if snapshot.conversation.conversation_ref != conversation
            || snapshot.generation.is_empty()
            || snapshot.items.len() > history::MAX_SNAPSHOT_ITEMS
        {
            return Err(Refusal::BackendError);
        }
        let (items, next_cursor) = history::window(
            snapshot.items,
            query.cursor.as_deref(),
            limit,
            &(&query.target, &conversation, &snapshot.generation),
        )?;
        Ok(MessagePage {
            conversation: snapshot.conversation,
            items,
            next_cursor,
            completeness: snapshot.completeness,
        })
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
            &self.enters,
            authority,
            request_id,
            target,
            EnterOutcome::Indeterminate,
            async {
                let provider = self.provider(&target.provider_id, Operation::Enter)?;
                let result = provider.enter(target).await?;
                if let EnterOutcome::Entered {
                    runtime_ref,
                    conversation_ref,
                } = &result
                {
                    if runtime_ref.target != target.session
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
            &self.cancels,
            authority,
            request_id,
            cancellation,
            CancelOutcome::Indeterminate,
            async {
                let provider = self.provider(&runtime.provider_id, Operation::Cancel)?;
                let observation = verified_observation(provider, target, Operation::Cancel).await?;
                match (
                    &observation.native_turn_ref,
                    &cancellation.expected_native_turn_ref,
                ) {
                    (Some(actual), Some(expected)) if actual == expected => {}
                    (None, None) if terminal_emulated(provider, Operation::Cancel) => {}
                    (None, None) => return Err(Refusal::Unsupported),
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
            &self.exits,
            authority,
            request_id,
            target,
            ExitOutcome::Indeterminate,
            async {
                let provider = self.provider(&runtime.provider_id, Operation::Exit)?;
                verified_observation(provider, target, Operation::Exit).await?;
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
            &self.submits,
            authority,
            request_id,
            &(target, prompt),
            SubmitOutcome::Indeterminate,
            async {
                let provider = self.provider(&runtime.provider_id, Operation::Submit)?;
                let observation = verified_observation(provider, target, Operation::Submit).await?;
                if observation.activity != RuntimeActivity::Idle {
                    return Err(Refusal::Conflict);
                }
                provider.validate_submission(target).await?;
                match provider.submit(target, prompt).await {
                    SubmitOutcome::RefusedBeforeSend { reason } => Err(reason),
                    SubmitOutcome::Accepted {
                        ref conversation_ref,
                        ..
                    } if target.expected_conversation_ref.as_ref() != Some(conversation_ref) => {
                        Ok(SubmitOutcome::Indeterminate)
                    }
                    outcome => Ok(outcome),
                }
            },
        )
        .await
    }
}

async fn mutation<T: Clone>(
    receipts: &Receipts<T>,
    authority: &MutationAuthority<'_>,
    request_id: &str,
    payload: &impl Serialize,
    indeterminate: T,
    dispatch: impl std::future::Future<Output = Result<T, Refusal>>,
) -> Result<T, Refusal> {
    if request_id.is_empty() || request_id.len() > 128 {
        return Err(Refusal::InvalidArgument);
    }
    let encoded = serde_json::to_vec(payload).map_err(|_| Refusal::BackendError)?;
    let digest = Sha256::digest(&encoded).into();
    let attempt = match receipts.admit(authority.caller, request_id, digest, indeterminate)? {
        Admission::Replay(outcome) => return outcome,
        Admission::Started(attempt) => attempt,
    };
    let outcome = dispatch.await;
    attempt.record(&outcome)?;
    outcome
}

fn terminal_emulated(provider: &dyn Provider, operation: Operation) -> bool {
    provider.descriptor().capabilities.iter().any(|capability| {
        capability.operation == operation && capability.mode == CapabilityMode::TerminalEmulated
    })
}

async fn verified_observation(
    provider: &dyn Provider,
    target: &GuardedRuntime,
    operation: Operation,
) -> Result<Box<RuntimeObservation>, Refusal> {
    let runtime = &target.runtime_ref;
    let Discovery::Present { observation } = provider.status(&runtime.target).await? else {
        return Err(Refusal::Conflict);
    };
    if &observation.runtime_ref != runtime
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
        (Binding::Unbound, None) if terminal_emulated(provider, operation) => {}
        _ => return Err(Refusal::Conflict),
    }
    Ok(observation)
}
