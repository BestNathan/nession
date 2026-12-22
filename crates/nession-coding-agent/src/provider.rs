use async_trait::async_trait;

use crate::{
    CancelOutcome, CancelTarget, Completeness, ConversationRef, ConversationSummary, Discovery,
    EnterOutcome, EnterTarget, ExitOutcome, GuardedRuntime, HistoryScope, MessageRecord,
    ProviderDescriptor, Refusal, RuntimeObservation, SessionRef, SubmitOutcome,
};

/// Provider-neutral runtime control operations evaluated at the service
/// preflight boundary, separating control capability from observed activity
/// and conversation binding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeControlOperation {
    Submit,
    Cancel,
    Exit,
}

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

    async fn status(&self, session: &SessionRef) -> Result<Discovery, Refusal>;
    async fn enter(&self, target: &EnterTarget) -> Result<EnterOutcome, Refusal>;

    /// Check whether this provider supports native control `operation` for the
    /// verified runtime observation (for example, returning
    /// `Err(Refusal::Unsupported)` for an observation-only manual TUI before
    /// activity/idle checks run).
    async fn control_capability(
        &self,
        _observation: &RuntimeObservation,
        _operation: RuntimeControlOperation,
    ) -> Result<(), Refusal> {
        Ok(())
    }

    /// Recheck identity, readiness and any writer fence within the actual
    /// control boundary, before writing. A PTY write proves dispatch only.
    async fn submit(&self, target: &GuardedRuntime, prompt: &str) -> SubmitOutcome;

    /// Prove the addressed turn or terminal work under the writer fence.
    async fn cancel(&self, target: &CancelTarget) -> Result<CancelOutcome, Refusal>;
    async fn exit(&self, target: &GuardedRuntime) -> Result<ExitOutcome, Refusal>;

    async fn conversations(&self, scope: &HistoryScope) -> Result<HistorySnapshot, Refusal>;
    async fn messages(&self, conversation: &ConversationRef) -> Result<MessageSnapshot, Refusal>;
}
