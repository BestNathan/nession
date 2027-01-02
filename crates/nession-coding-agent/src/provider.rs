use async_trait::async_trait;

use crate::{
    CancelOutcome, CancelTarget, Completeness, ConversationRef, ConversationSummary, Discovery,
    EnterOutcome, EnterTarget, ExitOutcome, GuardedRuntime, HistoryScope, MessageRecord,
    NativePermissionResponseOutcome, NativePermissionSnapshot, ProviderDescriptor,
    ProviderReadiness, Refusal, RefusalDetail, RuntimeObservation, SessionRef, SubmitOutcome,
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

    /// Variant of [`Self::enter`] returning a structured, credential-free
    /// [`RefusalDetail`] (`reason`, `retryable`, `remediation`) on refusal (`#5899`).
    async fn enter_detailed(&self, target: &EnterTarget) -> Result<EnterOutcome, RefusalDetail> {
        self.enter(target).await.map_err(RefusalDetail::from)
    }

    /// Bounded, non-mutating readiness probe for `session` (`#5899`).
    ///
    /// Never falls back to the Agent daemon's `PATH` or `HOME` when `session`
    /// is `None` or unobservable. Default returns `None` for providers without
    /// a dedicated readiness probe.
    async fn probe_readiness(&self, _session: Option<&SessionRef>) -> Option<ProviderReadiness> {
        None
    }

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

    /// Canonical conversation inventory read model (#5709).
    ///
    /// Default implementation upcasts [`Self::conversations`] so existing
    /// providers remain compatible until they adopt the richer snapshot.
    async fn canonical_conversations(
        &self,
        scope: &HistoryScope,
    ) -> Result<crate::read_pagination::CanonicalHistorySnapshot, Refusal> {
        let legacy = self.conversations(scope).await?;
        Ok(crate::read_pagination::canonical_history_from_legacy(
            legacy,
        ))
    }

    /// Canonical conversation message read model (#5709).
    ///
    /// Default implementation upcasts [`Self::messages`] so existing providers
    /// remain compatible until they adopt the richer snapshot.
    async fn canonical_messages(
        &self,
        conversation: &ConversationRef,
    ) -> Result<crate::read_pagination::CanonicalMessageSnapshot, Refusal> {
        let legacy = self.messages(conversation).await?;
        Ok(crate::read_pagination::canonical_messages_from_legacy(
            legacy,
        ))
    }

    /// Observe all live provider-owned pending permission requests for
    /// `session` (#5755).
    ///
    /// Default implementation returns an empty list so providers without
    /// structured or terminal permission inspection remain compatible.
    async fn pending_permissions(
        &self,
        _session: &SessionRef,
    ) -> Result<Vec<NativePermissionSnapshot>, Refusal> {
        Ok(Vec::new())
    }

    /// Deliver an explicit operator decision to a provider-owned permission
    /// request identified by its opaque Agent-internal `native_key` (#5755).
    ///
    /// Implementations must validate `target` runtime/conversation fencing,
    /// refuse unknown `choice_id` values, verify readback, and never
    /// auto-approve or silently fall back to raw terminal writes.
    async fn respond_permission(
        &self,
        _target: &GuardedRuntime,
        _native_key: &str,
        _choice_id: &str,
    ) -> Result<NativePermissionResponseOutcome, Refusal> {
        Err(Refusal::Unsupported)
    }
}
