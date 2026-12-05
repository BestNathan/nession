use std::sync::Arc;

use async_trait::async_trait;
use nession_protocol::contracts::session::v1::{
    validate_session_input_actions, SessionInputAction, SessionInputDelivery, SessionInputKey,
};

use crate::{
    Availability, CancelOutcome, CancelTarget, CapabilityMode, Discovery, ExitOutcome,
    GuardedRuntime, Operation, Provider, ProviderCapability, ProviderDescriptor, Refusal,
    SessionRef, SubmitOutcome,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalControl {
    Cancel,
    Exit,
}

/// Agent-owned adapter to the existing Session input and observation runtime.
/// The write verifies the target, composer, and ControlLease under writer
/// authority before writing the complete ordered action list.
#[async_trait]
pub trait TerminalInput: Send + Sync {
    async fn observe(&self, session: &SessionRef) -> Result<Discovery, Refusal>;

    async fn write(
        &self,
        target: &GuardedRuntime,
        actions: Vec<SessionInputAction>,
    ) -> SessionInputDelivery;

    /// Implementations validate that these keys still address the expected
    /// TUI (and current cancellable work) under the Session's writer fence.
    async fn control(
        &self,
        _target: &GuardedRuntime,
        _operation: TerminalControl,
        _actions: Vec<SessionInputAction>,
    ) -> SessionInputDelivery {
        SessionInputDelivery::Refused
    }

    /// True when readback proves the addressed TUI left its shell alive.
    async fn shell_retained_after_exit(&self, _target: &GuardedRuntime) -> bool {
        false
    }
}

pub struct TerminalAdapter {
    input: Arc<dyn TerminalInput>,
    submit_keys: Vec<SessionInputAction>,
    cancel_keys: Option<Vec<SessionInputAction>>,
    exit_keys: Option<Vec<SessionInputAction>>,
}

impl TerminalAdapter {
    pub fn new(
        input: Arc<dyn TerminalInput>,
        submit_keys: Vec<SessionInputKey>,
    ) -> Result<Self, Refusal> {
        let submit_keys = key_actions(submit_keys)?;
        let mut example = vec![SessionInputAction::Text { text: "x".into() }];
        example.extend_from_slice(&submit_keys);
        validate_session_input_actions(&example).map_err(|_| Refusal::InvalidArgument)?;
        Ok(Self {
            input,
            submit_keys,
            cancel_keys: None,
            exit_keys: None,
        })
    }

    pub fn with_control(
        mut self,
        cancel_keys: Vec<SessionInputKey>,
        exit_keys: Vec<SessionInputKey>,
    ) -> Result<Self, Refusal> {
        self.cancel_keys = Some(key_actions(cancel_keys)?);
        self.exit_keys = Some(key_actions(exit_keys)?);
        Ok(self)
    }
}

#[async_trait]
impl Provider for TerminalAdapter {
    fn descriptor(&self) -> ProviderDescriptor {
        let mut operations = vec![Operation::Status, Operation::Submit];
        if self.cancel_keys.is_some() {
            operations.push(Operation::Cancel);
        }
        if self.exit_keys.is_some() {
            operations.push(Operation::Exit);
        }
        ProviderDescriptor {
            provider_id: "generic-terminal".into(),
            display_name: "Generic terminal".into(),
            detected_version: None,
            availability: Availability::Available,
            capabilities: operations
                .into_iter()
                .map(|operation| ProviderCapability {
                    operation,
                    mode: CapabilityMode::TerminalEmulated,
                    availability: Availability::Available,
                    reason: None,
                })
                .collect(),
        }
    }

    async fn status(&self, session: &SessionRef) -> Result<Discovery, Refusal> {
        self.input.observe(session).await
    }

    async fn cancel(&self, target: &CancelTarget) -> Result<CancelOutcome, Refusal> {
        let actions = self.cancel_keys.clone().ok_or(Refusal::Unsupported)?;
        match self
            .input
            .control(&target.target, TerminalControl::Cancel, actions)
            .await
        {
            SessionInputDelivery::Applied => Ok(CancelOutcome::Requested),
            SessionInputDelivery::Refused => Err(Refusal::Conflict),
            SessionInputDelivery::Partial | SessionInputDelivery::Unknown => {
                Ok(CancelOutcome::Indeterminate)
            }
        }
    }

    async fn exit(&self, target: &GuardedRuntime) -> Result<ExitOutcome, Refusal> {
        let actions = self.exit_keys.clone().ok_or(Refusal::Unsupported)?;
        match self
            .input
            .control(target, TerminalControl::Exit, actions)
            .await
        {
            SessionInputDelivery::Applied if self.input.shell_retained_after_exit(target).await => {
                Ok(ExitOutcome::Exited)
            }
            SessionInputDelivery::Applied => Ok(ExitOutcome::Pending),
            SessionInputDelivery::Refused => Err(Refusal::Conflict),
            SessionInputDelivery::Partial | SessionInputDelivery::Unknown => {
                Ok(ExitOutcome::Indeterminate)
            }
        }
    }

    async fn validate_submission(&self, _target: &GuardedRuntime) -> Result<(), Refusal> {
        // The input port checks readiness atomically with writer admission.
        Ok(())
    }

    async fn submit(&self, target: &GuardedRuntime, prompt: &str) -> SubmitOutcome {
        let mut actions = vec![SessionInputAction::Text {
            text: prompt.into(),
        }];
        actions.extend_from_slice(&self.submit_keys);
        if validate_session_input_actions(&actions).is_err() {
            return SubmitOutcome::RefusedBeforeSend {
                reason: Refusal::InvalidArgument,
            };
        }
        match self.input.write(target, actions).await {
            SessionInputDelivery::Applied => SubmitOutcome::InputDispatched,
            SessionInputDelivery::Refused => SubmitOutcome::RefusedBeforeSend {
                reason: Refusal::Conflict,
            },
            SessionInputDelivery::Partial | SessionInputDelivery::Unknown => {
                SubmitOutcome::Indeterminate
            }
        }
    }
}

fn key_actions(keys: Vec<SessionInputKey>) -> Result<Vec<SessionInputAction>, Refusal> {
    let actions: Vec<_> = keys
        .into_iter()
        .map(|key| SessionInputAction::Key { key })
        .collect();
    validate_session_input_actions(&actions).map_err(|_| Refusal::InvalidArgument)?;
    Ok(actions)
}
