//! First-class interactive PTY adapter driver (#5695).
//!
//! Encapsulates interactive terminal simulation *inside* Provider Adapters
//! (never as an upper-layer workaround and never via raw `tmux send-keys`):
//!
//! 1. Identity & `ControlLease` arbitration via [`PtyTransport`].
//! 2. Provider-specific screen & composer readiness via [`PtyScreenClassifier`].
//! 3. Pre-send native readback baseline via [`PtyReadbackVerifier`].
//! 4. Atomic validated `SessionInputAction` batch write.
//! 5. Honest delivery receipt (`InputDispatched` on proven PTY write; upgraded
//!    to `Accepted` only upon native hook or transcript readback confirmation;
//!    `Indeterminate` on partial write or unconfirmed timeout).

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use nession_protocol::contracts::session::v1::{
    validate_session_input_actions, SessionInputAction, SessionInputDelivery, SessionInputKey,
};

use crate::{
    CancelOutcome, ConversationRef, DeliveryGuarantee, EnterOutcome, ExitOutcome, GuardedRuntime,
    RecoveryHint, Refusal, RuntimeControlTransport, SubmitOutcome,
};

const DEFAULT_CAPTURE_LINES: u32 = 200;
const DEFAULT_READBACK_ATTEMPTS: usize = 20;
const DEFAULT_READBACK_INTERVAL: Duration = Duration::from_millis(500);
const MAX_PROMPT_BYTES: usize = 16 * 1024;

/// Classified state of a provider's interactive terminal pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PtyScreenState {
    /// Empty, recognized prompt composer ready for input.
    Ready,
    /// Prompt composer contains unsubmitted human text.
    Dirty { evidence: String },
    /// Provider is displaying a startup, auth, trust, overlay, or approval prompt.
    Waiting {
        reason: String,
        recovery_hint: RecoveryHint,
    },
    /// Provider is actively executing a turn.
    Busy,
    /// Screen cannot be safely classified; writes must fail closed.
    NotRecognized,
}

/// Provider-owned classifier inspecting bounded raw captured pane bytes.
pub trait PtyScreenClassifier: Send + Sync {
    fn classify(&self, captured_pane: &[u8]) -> PtyScreenState;
}

/// Pre-send snapshot of a provider's canonical transcript/hook state so a
/// previously sent identical message cannot vouch for a lost Enter.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PtyReadbackBaseline {
    pub conversation_ref: Option<ConversationRef>,
    pub generation: Option<String>,
    pub known_user_message_ids: HashSet<String>,
    pub byte_offset: Option<u64>,
}

/// Result of checking native hook/transcript evidence after a proven PTY write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PtyReadbackConfirmation {
    Confirmed {
        conversation_ref: ConversationRef,
        native_turn_ref: Option<String>,
    },
    Pending,
    Unconfirmed,
}

/// Agent-owned transport seam backed by `SessionRegistry` + `scoped_input.rs`
/// under canonical `ControlLease` arbitration (zero raw `tmux send-keys`).
#[async_trait]
pub trait PtyTransport: Send + Sync {
    async fn capture_screen(&self, target: &GuardedRuntime, lines: u32)
        -> Result<Vec<u8>, Refusal>;

    async fn write_actions(
        &self,
        target: &GuardedRuntime,
        actions: Vec<SessionInputAction>,
        take_control: bool,
    ) -> SessionInputDelivery;

    async fn shell_retained_after_exit(&self, target: &GuardedRuntime) -> bool;
}

/// Optional native hook/transcript verifier that upgrades a proven PTY write
/// from `InputDispatched` to `Accepted`.
#[async_trait]
pub trait PtyReadbackVerifier: Send + Sync {
    async fn capture_baseline(
        &self,
        target: &GuardedRuntime,
    ) -> Result<PtyReadbackBaseline, Refusal>;

    async fn confirm_submission(
        &self,
        target: &GuardedRuntime,
        baseline: &PtyReadbackBaseline,
        prompt: &str,
    ) -> PtyReadbackConfirmation;

    /// Runtime-provided sleep hook between bounded readback attempts (keeps
    /// `nession-coding-agent` free of an async runtime dependency).
    async fn sleep(&self, _duration: Duration) {}
}

/// Provider-specific key and exit command bindings for an interactive TUI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PtyKeyProfile {
    pub submit_keys: Vec<SessionInputKey>,
    pub cancel_keys: Vec<SessionInputKey>,
    pub exit_actions: Vec<SessionInputAction>,
}

impl PtyKeyProfile {
    pub fn default_slash_exit(exit_command: &str) -> Result<Self, Refusal> {
        Self::slash_exit(
            vec![SessionInputKey::Enter],
            vec![SessionInputKey::Escape],
            exit_command,
        )
    }

    pub fn slash_exit(
        submit_keys: Vec<SessionInputKey>,
        cancel_keys: Vec<SessionInputKey>,
        exit_command: &str,
    ) -> Result<Self, Refusal> {
        let mut exit_actions = vec![SessionInputAction::Text {
            text: exit_command.to_string(),
        }];
        for key in &submit_keys {
            exit_actions.push(SessionInputAction::Key { key: *key });
        }
        validate_session_input_actions(&exit_actions).map_err(|_| Refusal::InvalidArgument)?;
        Ok(Self {
            submit_keys,
            cancel_keys,
            exit_actions,
        })
    }
}

/// Shared 5-step fail-closed driver for first-class interactive PTY control
/// inside Provider Adapters.
pub struct InteractivePtyDriver {
    transport: Arc<dyn PtyTransport>,
    classifier: Arc<dyn PtyScreenClassifier>,
    readback: Option<Arc<dyn PtyReadbackVerifier>>,
    keys: PtyKeyProfile,
    capture_lines: u32,
    readback_attempts: usize,
    readback_interval: Duration,
    control_transport: RuntimeControlTransport,
}

impl InteractivePtyDriver {
    pub fn new(
        transport: Arc<dyn PtyTransport>,
        classifier: Arc<dyn PtyScreenClassifier>,
        readback: Option<Arc<dyn PtyReadbackVerifier>>,
        keys: PtyKeyProfile,
        control_transport: RuntimeControlTransport,
    ) -> Result<Self, Refusal> {
        let mut submit_example = vec![SessionInputAction::Text {
            text: "x".to_string(),
        }];
        for key in &keys.submit_keys {
            submit_example.push(SessionInputAction::Key { key: *key });
        }
        validate_session_input_actions(&submit_example).map_err(|_| Refusal::InvalidArgument)?;
        let cancel_example: Vec<_> = keys
            .cancel_keys
            .iter()
            .map(|key| SessionInputAction::Key { key: *key })
            .collect();
        if !cancel_example.is_empty() {
            validate_session_input_actions(&cancel_example)
                .map_err(|_| Refusal::InvalidArgument)?;
        }
        if !keys.exit_actions.is_empty() {
            validate_session_input_actions(&keys.exit_actions)
                .map_err(|_| Refusal::InvalidArgument)?;
        }
        Ok(Self {
            transport,
            classifier,
            readback,
            keys,
            capture_lines: DEFAULT_CAPTURE_LINES,
            readback_attempts: DEFAULT_READBACK_ATTEMPTS,
            readback_interval: DEFAULT_READBACK_INTERVAL,
            control_transport,
        })
    }

    pub fn with_readback_window(mut self, attempts: usize, interval: Duration) -> Self {
        self.readback_attempts = attempts.max(1);
        self.readback_interval = interval;
        self
    }

    pub fn with_capture_lines(mut self, lines: u32) -> Self {
        self.capture_lines = lines.max(1);
        self
    }

    pub fn control_transport(&self) -> RuntimeControlTransport {
        self.control_transport
    }

    pub fn delivery_guarantee(&self) -> DeliveryGuarantee {
        if self.readback.is_some() {
            DeliveryGuarantee::HookAndTranscriptReadback
        } else {
            DeliveryGuarantee::PtyWriteOnly
        }
    }

    pub async fn observe_screen(&self, target: &GuardedRuntime) -> Result<PtyScreenState, Refusal> {
        let bytes = self
            .transport
            .capture_screen(target, self.capture_lines)
            .await?;
        Ok(self.classifier.classify(&bytes))
    }

    pub async fn capture_screen(&self, target: &GuardedRuntime) -> Result<Vec<u8>, Refusal> {
        self.transport
            .capture_screen(target, self.capture_lines)
            .await
    }

    pub async fn write_actions(
        &self,
        target: &GuardedRuntime,
        actions: Vec<SessionInputAction>,
        take_control: bool,
    ) -> SessionInputDelivery {
        self.transport
            .write_actions(target, actions, take_control)
            .await
    }

    /// Execute the 5-step fail-closed PTY submit pipeline.
    pub async fn submit(
        &self,
        target: &GuardedRuntime,
        prompt: &str,
        take_control: bool,
    ) -> SubmitOutcome {
        if prompt.is_empty() || prompt.len() > MAX_PROMPT_BYTES {
            return SubmitOutcome::RefusedBeforeSend {
                reason: Refusal::InvalidArgument,
            };
        }

        // Step 2: Classify live screen before capturing baseline or sending bytes.
        match self.observe_screen(target).await {
            Ok(PtyScreenState::Ready) => {}
            Ok(_) => {
                return SubmitOutcome::RefusedBeforeSend {
                    reason: Refusal::Conflict,
                };
            }
            Err(reason) => {
                return SubmitOutcome::RefusedBeforeSend { reason };
            }
        }

        // Step 3: Capture pre-send readback baseline when verifier is configured.
        let baseline = match self.readback.as_ref() {
            Some(verifier) => match verifier.capture_baseline(target).await {
                Ok(b) => Some(b),
                Err(reason) => return SubmitOutcome::RefusedBeforeSend { reason },
            },
            None => None,
        };

        // Step 4: Build and validate atomic encoded action batch.
        let mut actions = vec![SessionInputAction::Text {
            text: prompt.to_string(),
        }];
        for key in &self.keys.submit_keys {
            actions.push(SessionInputAction::Key { key: *key });
        }
        if validate_session_input_actions(&actions).is_err() {
            return SubmitOutcome::RefusedBeforeSend {
                reason: Refusal::InvalidArgument,
            };
        }

        // Step 5: Write under ControlLease and issue an honest receipt.
        match self
            .transport
            .write_actions(target, actions, take_control)
            .await
        {
            SessionInputDelivery::Refused => SubmitOutcome::RefusedBeforeSend {
                reason: Refusal::Conflict,
            },
            SessionInputDelivery::Partial | SessionInputDelivery::Unknown => {
                SubmitOutcome::Indeterminate
            }
            SessionInputDelivery::Applied => {
                let (Some(verifier), Some(baseline)) = (self.readback.as_ref(), baseline.as_ref())
                else {
                    return SubmitOutcome::InputDispatched;
                };
                let mut saw_pending = false;
                for attempt in 0..self.readback_attempts {
                    if attempt > 0 && !self.readback_interval.is_zero() {
                        verifier.sleep(self.readback_interval).await;
                    }
                    match verifier.confirm_submission(target, baseline, prompt).await {
                        PtyReadbackConfirmation::Confirmed {
                            conversation_ref,
                            native_turn_ref,
                        } => {
                            return SubmitOutcome::Accepted {
                                conversation_ref,
                                native_turn_ref,
                            };
                        }
                        PtyReadbackConfirmation::Pending => {
                            saw_pending = true;
                        }
                        PtyReadbackConfirmation::Unconfirmed => {
                            return SubmitOutcome::Indeterminate;
                        }
                    }
                }
                if saw_pending {
                    SubmitOutcome::InputDispatched
                } else {
                    SubmitOutcome::Indeterminate
                }
            }
        }
    }

    pub async fn cancel(
        &self,
        target: &GuardedRuntime,
        take_control: bool,
    ) -> Result<CancelOutcome, Refusal> {
        if self.keys.cancel_keys.is_empty() {
            return Err(Refusal::Unsupported);
        }
        let actions: Vec<_> = self
            .keys
            .cancel_keys
            .iter()
            .map(|key| SessionInputAction::Key { key: *key })
            .collect();
        validate_session_input_actions(&actions).map_err(|_| Refusal::InvalidArgument)?;
        match self
            .transport
            .write_actions(target, actions, take_control)
            .await
        {
            SessionInputDelivery::Applied => Ok(CancelOutcome::Requested),
            SessionInputDelivery::Refused => Err(Refusal::Conflict),
            SessionInputDelivery::Partial | SessionInputDelivery::Unknown => {
                Ok(CancelOutcome::Indeterminate)
            }
        }
    }

    pub async fn exit(
        &self,
        target: &GuardedRuntime,
        take_control: bool,
    ) -> Result<ExitOutcome, Refusal> {
        if self.keys.exit_actions.is_empty() {
            return Err(Refusal::Unsupported);
        }
        if self.observe_screen(target).await? != PtyScreenState::Ready {
            return Err(Refusal::Conflict);
        }
        match self
            .transport
            .write_actions(target, self.keys.exit_actions.clone(), take_control)
            .await
        {
            SessionInputDelivery::Applied
                if self.transport.shell_retained_after_exit(target).await =>
            {
                Ok(ExitOutcome::Exited)
            }
            SessionInputDelivery::Applied => Ok(ExitOutcome::Pending),
            SessionInputDelivery::Refused => Err(Refusal::Conflict),
            SessionInputDelivery::Partial | SessionInputDelivery::Unknown => {
                Ok(ExitOutcome::Indeterminate)
            }
        }
    }

    /// Execute a guarded in-process conversation switch slash command (e.g.
    /// `/resume <uuid>`, `/clear`). Requires a clean `Ready` composer and
    /// returns `EnterOutcome::Pending` until hooks/readback confirm the new ID.
    pub async fn switch_conversation(
        &self,
        target: &GuardedRuntime,
        slash_command: &str,
        take_control: bool,
    ) -> Result<EnterOutcome, Refusal> {
        let trimmed = slash_command.trim();
        if !trimmed.starts_with('/') || trimmed.contains('\n') || trimmed.contains('\r') {
            return Err(Refusal::InvalidArgument);
        }
        if self.observe_screen(target).await? != PtyScreenState::Ready {
            return Err(Refusal::Conflict);
        }
        let mut actions = vec![SessionInputAction::Text {
            text: trimmed.to_string(),
        }];
        for key in &self.keys.submit_keys {
            actions.push(SessionInputAction::Key { key: *key });
        }
        validate_session_input_actions(&actions).map_err(|_| Refusal::InvalidArgument)?;
        match self
            .transport
            .write_actions(target, actions, take_control)
            .await
        {
            SessionInputDelivery::Applied => Ok(EnterOutcome::Pending),
            SessionInputDelivery::Refused => Err(Refusal::Conflict),
            SessionInputDelivery::Partial | SessionInputDelivery::Unknown => {
                Ok(EnterOutcome::Indeterminate)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::{HistoryScope, RuntimeRef, SessionRef};

    struct MockTransport {
        screen: Mutex<Vec<u8>>,
        delivery: Mutex<SessionInputDelivery>,
        shell_retained: bool,
        writes: Mutex<Vec<Vec<SessionInputAction>>>,
    }

    #[async_trait]
    impl PtyTransport for MockTransport {
        async fn capture_screen(
            &self,
            _target: &GuardedRuntime,
            _lines: u32,
        ) -> Result<Vec<u8>, Refusal> {
            Ok(self.screen.lock().unwrap().clone())
        }

        async fn write_actions(
            &self,
            _target: &GuardedRuntime,
            actions: Vec<SessionInputAction>,
            _take_control: bool,
        ) -> SessionInputDelivery {
            self.writes.lock().unwrap().push(actions);
            *self.delivery.lock().unwrap()
        }

        async fn shell_retained_after_exit(&self, _target: &GuardedRuntime) -> bool {
            self.shell_retained
        }
    }

    struct StaticClassifier;

    impl PtyScreenClassifier for StaticClassifier {
        fn classify(&self, captured_pane: &[u8]) -> PtyScreenState {
            let text = String::from_utf8_lossy(captured_pane);
            if text == "READY" {
                PtyScreenState::Ready
            } else if text == "DIRTY" {
                PtyScreenState::Dirty {
                    evidence: "draft".to_string(),
                }
            } else if text == "WAIT" {
                PtyScreenState::Waiting {
                    reason: "permission_required".to_string(),
                    recovery_hint: RecoveryHint::ResolvePermission,
                }
            } else {
                PtyScreenState::NotRecognized
            }
        }
    }

    struct MockReadback {
        baseline: Result<PtyReadbackBaseline, Refusal>,
        confirm: Mutex<PtyReadbackConfirmation>,
    }

    #[async_trait]
    impl PtyReadbackVerifier for MockReadback {
        async fn capture_baseline(
            &self,
            _target: &GuardedRuntime,
        ) -> Result<PtyReadbackBaseline, Refusal> {
            self.baseline.clone()
        }

        async fn confirm_submission(
            &self,
            _target: &GuardedRuntime,
            _baseline: &PtyReadbackBaseline,
            _prompt: &str,
        ) -> PtyReadbackConfirmation {
            self.confirm.lock().unwrap().clone()
        }
    }

    fn test_target() -> GuardedRuntime {
        GuardedRuntime {
            runtime_ref: RuntimeRef {
                target: SessionRef {
                    agent_id: "agent-1".into(),
                    session: "work".into(),
                },
                session_instance_id: "inst-1".into(),
                runtime_instance_id: "rt-1".into(),
                provider_id: "agy".into(),
            },
            expected_conversation_ref: Some(test_conv()),
        }
    }

    fn test_conv() -> ConversationRef {
        ConversationRef {
            scope: HistoryScope {
                agent_id: "agent-1".into(),
                provider_id: "agy".into(),
                storage_scope_id: "scope-1".into(),
            },
            provider_conversation_id: "11111111-2222-3333-4444-555555555555".into(),
        }
    }

    fn key_profile() -> PtyKeyProfile {
        PtyKeyProfile::slash_exit(
            vec![SessionInputKey::Enter],
            vec![SessionInputKey::Escape],
            "/exit",
        )
        .unwrap()
    }

    #[tokio::test]
    async fn refuses_dirty_waiting_and_unknown_screens_without_writing() {
        for screen in [b"DIRTY".as_slice(), b"WAIT", b"UNKNOWN"] {
            let transport = Arc::new(MockTransport {
                screen: Mutex::new(screen.to_vec()),
                delivery: Mutex::new(SessionInputDelivery::Applied),
                shell_retained: true,
                writes: Mutex::new(Vec::new()),
            });
            let driver = InteractivePtyDriver::new(
                transport.clone(),
                Arc::new(StaticClassifier),
                None,
                key_profile(),
                RuntimeControlTransport::ManagedPty,
            )
            .unwrap();
            assert_eq!(
                driver.submit(&test_target(), "hello", false).await,
                SubmitOutcome::RefusedBeforeSend {
                    reason: Refusal::Conflict
                }
            );
            assert!(transport.writes.lock().unwrap().is_empty());
        }
    }

    #[tokio::test]
    async fn maps_lease_refusal_partial_and_write_only_honestly() {
        for (delivery, expected) in [
            (
                SessionInputDelivery::Refused,
                SubmitOutcome::RefusedBeforeSend {
                    reason: Refusal::Conflict,
                },
            ),
            (SessionInputDelivery::Partial, SubmitOutcome::Indeterminate),
            (SessionInputDelivery::Unknown, SubmitOutcome::Indeterminate),
            (
                SessionInputDelivery::Applied,
                SubmitOutcome::InputDispatched,
            ),
        ] {
            let transport = Arc::new(MockTransport {
                screen: Mutex::new(b"READY".to_vec()),
                delivery: Mutex::new(delivery),
                shell_retained: true,
                writes: Mutex::new(Vec::new()),
            });
            let driver = InteractivePtyDriver::new(
                transport,
                Arc::new(StaticClassifier),
                None,
                key_profile(),
                RuntimeControlTransport::ObservedPty,
            )
            .unwrap();
            assert_eq!(driver.delivery_guarantee(), DeliveryGuarantee::PtyWriteOnly);
            assert_eq!(driver.submit(&test_target(), "hi", false).await, expected);
        }
    }

    #[tokio::test]
    async fn upgrades_to_accepted_only_with_native_readback_confirmation() {
        let conv = test_conv();
        let transport = Arc::new(MockTransport {
            screen: Mutex::new(b"READY".to_vec()),
            delivery: Mutex::new(SessionInputDelivery::Applied),
            shell_retained: true,
            writes: Mutex::new(Vec::new()),
        });
        let readback = Arc::new(MockReadback {
            baseline: Ok(PtyReadbackBaseline::default()),
            confirm: Mutex::new(PtyReadbackConfirmation::Confirmed {
                conversation_ref: conv.clone(),
                native_turn_ref: Some("step:1".into()),
            }),
        });
        let driver = InteractivePtyDriver::new(
            transport.clone(),
            Arc::new(StaticClassifier),
            Some(readback.clone()),
            key_profile(),
            RuntimeControlTransport::ManagedPty,
        )
        .unwrap()
        .with_readback_window(2, Duration::ZERO);

        assert_eq!(
            driver.delivery_guarantee(),
            DeliveryGuarantee::HookAndTranscriptReadback
        );
        assert_eq!(
            driver.submit(&test_target(), "hi", false).await,
            SubmitOutcome::Accepted {
                conversation_ref: conv,
                native_turn_ref: Some("step:1".into()),
            }
        );

        *readback.confirm.lock().unwrap() = PtyReadbackConfirmation::Pending;
        assert_eq!(
            driver.submit(&test_target(), "hi", false).await,
            SubmitOutcome::InputDispatched
        );

        *readback.confirm.lock().unwrap() = PtyReadbackConfirmation::Unconfirmed;
        assert_eq!(
            driver.submit(&test_target(), "hi", false).await,
            SubmitOutcome::Indeterminate
        );
    }

    #[tokio::test]
    async fn cancel_exit_and_switch_enforce_readiness_and_shell_retention() {
        let transport = Arc::new(MockTransport {
            screen: Mutex::new(b"READY".to_vec()),
            delivery: Mutex::new(SessionInputDelivery::Applied),
            shell_retained: true,
            writes: Mutex::new(Vec::new()),
        });
        let driver = InteractivePtyDriver::new(
            transport.clone(),
            Arc::new(StaticClassifier),
            None,
            key_profile(),
            RuntimeControlTransport::ManagedPty,
        )
        .unwrap();

        assert_eq!(
            driver.cancel(&test_target(), false).await,
            Ok(CancelOutcome::Requested)
        );
        assert_eq!(
            driver
                .switch_conversation(&test_target(), "/clear", false)
                .await,
            Ok(EnterOutcome::Pending)
        );
        assert_eq!(
            driver
                .switch_conversation(&test_target(), "not-a-slash-cmd", false)
                .await,
            Err(Refusal::InvalidArgument)
        );
        assert_eq!(
            driver.exit(&test_target(), false).await,
            Ok(ExitOutcome::Exited)
        );
    }
}
