use async_trait::async_trait;

use crate::{
    CancelOutcome, CancelTarget, Completeness, ConversationRef, ConversationSummary, Discovery,
    EnterOutcome, EnterTarget, ExitOutcome, GuardedRuntime, HistoryScope, MessageRecord,
    ProviderDescriptor, Refusal, SessionRef, SubmitOutcome,
};

/// A bounded, stable view of a provider's authorized conversation inventory.
/// The provider changes the generation whenever a continuation would change.
pub struct HistorySnapshot {
    pub generation: String,
    pub completeness: Completeness,
    pub items: Vec<ConversationSummary>,
}

pub struct MessageSnapshot {
    pub generation: String,
    pub conversation: ConversationSummary,
    pub items: Vec<MessageRecord>,
    pub completeness: Completeness,
}

/// Implementations observe and act only within the verified Agent context.
/// Session and storage identifiers must resolve through the local authority.
#[async_trait]
pub trait Provider: Send + Sync {
    fn descriptor(&self) -> ProviderDescriptor;

    async fn status(&self, _session: &SessionRef) -> Result<Discovery, Refusal> {
        Err(Refusal::Unsupported)
    }

    async fn conversations(&self, _scope: &HistoryScope) -> Result<HistorySnapshot, Refusal> {
        Err(Refusal::Unsupported)
    }
    async fn messages(&self, _conversation: &ConversationRef) -> Result<MessageSnapshot, Refusal> {
        Err(Refusal::Unsupported)
    }

    async fn enter(&self, _target: &EnterTarget) -> Result<EnterOutcome, Refusal> {
        Err(Refusal::Unsupported)
    }

    async fn cancel(&self, _target: &CancelTarget) -> Result<CancelOutcome, Refusal> {
        Err(Refusal::Unsupported)
    }

    async fn exit(&self, _target: &GuardedRuntime) -> Result<ExitOutcome, Refusal> {
        Err(Refusal::Unsupported)
    }

    /// Verify composer readiness and writer ownership inside the provider's
    /// control boundary. The write must recheck any guard that can go stale.
    async fn validate_submission(&self, _target: &GuardedRuntime) -> Result<(), Refusal> {
        Err(Refusal::Unsupported)
    }

    async fn submit(&self, _target: &GuardedRuntime, _prompt: &str) -> SubmitOutcome {
        SubmitOutcome::RefusedBeforeSend {
            reason: Refusal::Unsupported,
        }
    }
}
