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
    SESSION_INPUT_MAX_BYTES,
};

use crate::{
    CancelOutcome, ConversationRef, DeliveryGuarantee, EnterOutcome, ExitOutcome, GuardedRuntime,
    RecoveryHint, Refusal, RefusalDiagnostic, RuntimeControlTransport, SubmitOutcome,
};

const DEFAULT_CAPTURE_LINES: u32 = 200;
const DEFAULT_READBACK_ATTEMPTS: usize = 20;
const DEFAULT_READBACK_INTERVAL: Duration = Duration::from_millis(500);

/// Maximum encoded bytes permitted for one managed PTY prompt batch (including
/// bracketed-paste framing and trailing submit key encodings).
pub const MAX_PTY_PROMPT_BYTES: usize = SESSION_INPUT_MAX_BYTES;
/// Opening CSI bracketed-paste sequence (`ESC [ 200 ~`).
pub const BRACKETED_PASTE_START: &[u8] = b"\x1b[200~";
/// Closing CSI bracketed-paste sequence (`ESC [ 201 ~`).
pub const BRACKETED_PASTE_END: &[u8] = b"\x1b[201~";

/// Validated managed PTY prompt encoding selected prior to sending any bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValidatedPtyPrompt {
    /// Single-line printable UTF-8 safe for `SessionInputAction::Text`.
    Literal(String),
    /// Multiline / tab-containing UTF-8 normalized to `\n` and `\t`, to be
    /// delivered atomically inside bracketed paste (`ESC[200~ ... ESC[201~`).
    BracketedPaste(String),
}

/// Validate a prompt for safe delivery on `managed_pty` without premature
/// Enter splitting or control-sequence injection (`#5898`).
///
/// Permits printable UTF-8 plus `\n`, `\r\n` (normalized to `\n`), and `\t`.
/// Rejects empty prompts, NUL (`U+0000`), ESC (`U+001B`), bare CR (`U+000D`),
/// DEL (`U+007F`), and all other C0/C1 control characters before any write,
/// returning `field: "prompt"` diagnostics with zero prompt text leaked.
pub fn validate_managed_pty_prompt(
    prompt: &str,
    submit_keys_count: usize,
) -> Result<ValidatedPtyPrompt, RefusalDiagnostic> {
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

    let mut normalized = String::with_capacity(prompt.len());
    let mut needs_paste = false;
    let mut chars = prompt.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\n' => {
                needs_paste = true;
                normalized.push('\n');
            }
            '\t' => {
                needs_paste = true;
                normalized.push('\t');
            }
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                    needs_paste = true;
                    normalized.push('\n');
                } else {
                    return Err(RefusalDiagnostic::for_field(
                        Refusal::InvalidArgument,
                        "prompt",
                        "disallowed_control_char",
                        false,
                        "Field `prompt` contains disallowed control character U+000D (bare CR).",
                        "Use printable UTF-8 with `\\n`, `\\r\\n`, or `\\t` only on `managed_pty` (remove bare CR, NUL, ESC, and other C0/C1 controls).",
                    ));
                }
            }
            c if c.is_control() => {
                return Err(RefusalDiagnostic::for_field(
                    Refusal::InvalidArgument,
                    "prompt",
                    "disallowed_control_char",
                    false,
                    format!(
                        "Field `prompt` contains disallowed control character U+{:04X}.",
                        u32::from(c)
                    ),
                    "Use printable UTF-8 with `\\n`, `\\r\\n`, or `\\t` only on `managed_pty` (remove NUL, ESC, bare CR, DEL, and other C0/C1 controls).",
                ));
            }
            other => normalized.push(other),
        }
    }

    let key_budget = submit_keys_count.saturating_mul(4);
    let framing_bytes = if needs_paste {
        BRACKETED_PASTE_START.len() + BRACKETED_PASTE_END.len()
    } else {
        0
    };
    let encoded_bytes = normalized
        .len()
        .saturating_add(framing_bytes)
        .saturating_add(key_budget);
    if prompt.len() > MAX_PTY_PROMPT_BYTES || encoded_bytes > MAX_PTY_PROMPT_BYTES {
        return Err(RefusalDiagnostic::for_field(
            Refusal::InvalidArgument,
            "prompt",
            "exceeds_max_bytes",
            false,
            format!(
                "Field `prompt` exceeds the {MAX_PTY_PROMPT_BYTES}-byte encoded `managed_pty` transport budget."
            ),
            format!(
                "Shorten `prompt` so it fits within {MAX_PTY_PROMPT_BYTES} bytes including bracketed-paste framing and submit key encoding."
            ),
        ));
    }

    Ok(if needs_paste {
        ValidatedPtyPrompt::BracketedPaste(normalized)
    } else {
        ValidatedPtyPrompt::Literal(normalized)
    })
}

/// Normalize line endings (`\r\n` -> `\n`) and trim outer whitespace for
/// comparing a submitted multiline prompt against transcript/hook readback.
pub fn normalize_pty_prompt_for_readback(text: &str) -> String {
    text.replace("\r\n", "\n").trim().to_string()
}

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

    /// Deliver a validated multiline/tab-containing prompt atomically inside
    /// bracketed-paste framing (`ESC[200~ ... ESC[201~`) followed by explicit
    /// `submit_keys` under canonical `ControlLease` arbitration (`#5898`).
    async fn write_bracketed_paste_and_keys(
        &self,
        _target: &GuardedRuntime,
        _normalized_text: String,
        _submit_keys: Vec<SessionInputKey>,
        _take_control: bool,
    ) -> SessionInputDelivery {
        SessionInputDelivery::Refused
    }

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

    /// Execute the 5-step fail-closed PTY submit pipeline with structured
    /// field-level refusal diagnostics (`#5898`).
    pub async fn submit_diagnosed(
        &self,
        target: &GuardedRuntime,
        prompt: &str,
        take_control: bool,
    ) -> Result<SubmitOutcome, RefusalDiagnostic> {
        // Step 1: Validate prompt encoding and byte budget before touching the PTY.
        let validated = validate_managed_pty_prompt(prompt, self.keys.submit_keys.len())?;

        // Step 2: Classify live screen before capturing baseline or sending bytes.
        match self.observe_screen(target).await {
            Ok(PtyScreenState::Ready) => {}
            Ok(PtyScreenState::Dirty { .. }) => {
                return Err(RefusalDiagnostic::for_field(
                    Refusal::Conflict,
                    "runtime_instance_id",
                    "pty_composer_dirty",
                    true,
                    "Managed PTY composer contains unsubmitted text; refusing to overwrite draft.",
                    "Inspect the Session terminal or wait for the draft to be cleared, then re-read `nession_coding_agent_status` before retrying.",
                ));
            }
            Ok(PtyScreenState::Waiting { .. }) => {
                return Err(RefusalDiagnostic::for_field(
                    Refusal::Conflict,
                    "runtime_instance_id",
                    "pty_waiting",
                    true,
                    "Managed PTY runtime is waiting on an interactive prompt (auth, trust, overlay, or permission).",
                    "Re-read `nession_coding_agent_status` and `nession_coding_agent_permissions` and resolve the prompt before retrying.",
                ));
            }
            Ok(PtyScreenState::Busy) => {
                return Err(RefusalDiagnostic::for_field(
                    Refusal::Conflict,
                    "runtime_instance_id",
                    "pty_busy",
                    true,
                    "Managed PTY runtime is busy executing an active turn.",
                    "Wait for the turn to finish or cancel it, then re-read `nession_coding_agent_status` before retrying.",
                ));
            }
            Ok(PtyScreenState::NotRecognized) => {
                return Err(RefusalDiagnostic::for_field(
                    Refusal::Conflict,
                    "runtime_instance_id",
                    "pty_screen_not_recognized",
                    true,
                    "Managed PTY screen could not be classified as a ready prompt composer.",
                    "Re-read `nession_coding_agent_status` (or inspect the Session) until the composer is ready before retrying.",
                ));
            }
            Err(reason) => {
                return Err(RefusalDiagnostic::from_refusal(
                    "nession_coding_agent_submit",
                    reason,
                ));
            }
        }

        // Step 3: Capture pre-send readback baseline when verifier is configured.
        let baseline = match self.readback.as_ref() {
            Some(verifier) => match verifier.capture_baseline(target).await {
                Ok(b) => Some(b),
                Err(reason) => {
                    return Err(RefusalDiagnostic::from_refusal(
                        "nession_coding_agent_submit",
                        reason,
                    ));
                }
            },
            None => None,
        };

        // Step 4 & 5: Deliver atomically under ControlLease and issue an honest receipt.
        let delivery = match validated {
            ValidatedPtyPrompt::Literal(text) => {
                let mut actions = vec![SessionInputAction::Text { text }];
                for key in &self.keys.submit_keys {
                    actions.push(SessionInputAction::Key { key: *key });
                }
                if validate_session_input_actions(&actions).is_err() {
                    return Err(RefusalDiagnostic::for_field(
                        Refusal::InvalidArgument,
                        "prompt",
                        "invalid_action_batch",
                        false,
                        "Field `prompt` could not be encoded into a valid `managed_pty` input batch.",
                        "Use printable UTF-8 with `\\n`, `\\r\\n`, or `\\t` only and stay within 16384 encoded bytes.",
                    ));
                }
                self.transport
                    .write_actions(target, actions, take_control)
                    .await
            }
            ValidatedPtyPrompt::BracketedPaste(normalized_text) => {
                self.transport
                    .write_bracketed_paste_and_keys(
                        target,
                        normalized_text,
                        self.keys.submit_keys.clone(),
                        take_control,
                    )
                    .await
            }
        };

        match delivery {
            SessionInputDelivery::Refused => Err(RefusalDiagnostic::new(
                Refusal::Conflict,
                "control_lease_or_pane_refused",
                true,
                "Managed PTY write was refused before send (ControlLease held, inactive pane, or stale Session incarnation).",
                "Re-read `nession_coding_agent_status` and confirm no other controller holds the Session lease before retrying.",
            )),
            SessionInputDelivery::Partial | SessionInputDelivery::Unknown => {
                Ok(SubmitOutcome::Indeterminate)
            }
            SessionInputDelivery::Applied => {
                let (Some(verifier), Some(baseline)) = (self.readback.as_ref(), baseline.as_ref())
                else {
                    return Ok(SubmitOutcome::InputDispatched);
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
                            return Ok(SubmitOutcome::Accepted {
                                conversation_ref,
                                native_turn_ref,
                            });
                        }
                        PtyReadbackConfirmation::Pending => {
                            saw_pending = true;
                        }
                        PtyReadbackConfirmation::Unconfirmed => {
                            return Ok(SubmitOutcome::Indeterminate);
                        }
                    }
                }
                if saw_pending {
                    Ok(SubmitOutcome::InputDispatched)
                } else {
                    Ok(SubmitOutcome::Indeterminate)
                }
            }
        }
    }

    /// Execute the 5-step fail-closed PTY submit pipeline.
    pub async fn submit(
        &self,
        target: &GuardedRuntime,
        prompt: &str,
        take_control: bool,
    ) -> SubmitOutcome {
        self.submit_diagnosed(target, prompt, take_control)
            .await
            .unwrap_or_else(|diag| SubmitOutcome::RefusedBeforeSend {
                reason: diag.refusal,
            })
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
        pastes: Mutex<Vec<(String, Vec<SessionInputKey>, bool)>>,
    }

    impl MockTransport {
        fn new(screen: &[u8], delivery: SessionInputDelivery, shell_retained: bool) -> Self {
            Self {
                screen: Mutex::new(screen.to_vec()),
                delivery: Mutex::new(delivery),
                shell_retained,
                writes: Mutex::new(Vec::new()),
                pastes: Mutex::new(Vec::new()),
            }
        }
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

        async fn write_bracketed_paste_and_keys(
            &self,
            _target: &GuardedRuntime,
            normalized_text: String,
            submit_keys: Vec<SessionInputKey>,
            take_control: bool,
        ) -> SessionInputDelivery {
            self.pastes
                .lock()
                .unwrap()
                .push((normalized_text, submit_keys, take_control));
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
            let transport = Arc::new(MockTransport::new(
                screen,
                SessionInputDelivery::Applied,
                true,
            ));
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
            let transport = Arc::new(MockTransport::new(b"READY", delivery, true));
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
        let transport = Arc::new(MockTransport::new(
            b"READY",
            SessionInputDelivery::Applied,
            true,
        ));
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
        let transport = Arc::new(MockTransport::new(
            b"READY",
            SessionInputDelivery::Applied,
            true,
        ));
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

    #[test]
    fn validate_managed_pty_prompt_allows_multiline_and_blocks_controls_and_overbudget() {
        assert_eq!(
            validate_managed_pty_prompt("single line", 1),
            Ok(ValidatedPtyPrompt::Literal("single line".into()))
        );
        assert_eq!(
            validate_managed_pty_prompt("line1\n\tline2\r\nline3", 1),
            Ok(ValidatedPtyPrompt::BracketedPaste(
                "line1\n\tline2\nline3".into()
            ))
        );

        let empty = validate_managed_pty_prompt("", 1).expect_err("empty refused");
        assert_eq!(empty.field.as_deref(), Some("prompt"));
        assert_eq!(empty.condition.as_deref(), Some("empty"));
        assert!(!empty.retryable);

        let secret_marker = "TOP_SECRET_PROMPT_SENTINEL_5898";
        for bad in [
            format!("{secret_marker}\0after"),
            format!("{secret_marker}\x1b[201~injected\n"),
            format!("{secret_marker}\ronly-cr"),
            format!("{secret_marker}\x07bell"),
            format!("{secret_marker}\x7fdel"),
            format!("{secret_marker}\u{009b}31mcsi"),
        ] {
            let err = validate_managed_pty_prompt(&bad, 1).expect_err("control char refused");
            assert_eq!(err.refusal, Refusal::InvalidArgument);
            assert_eq!(err.field.as_deref(), Some("prompt"));
            assert_eq!(err.condition.as_deref(), Some("disallowed_control_char"));
            assert!(!err.retryable);
            assert!(!err.message.contains(secret_marker));
            assert!(!err.remediation.contains(secret_marker));
        }

        // Exact encoded budget: 12-byte bracketed-paste framing + 4-byte submit key budget = 16 bytes.
        let max_multiline_len = MAX_PTY_PROMPT_BYTES - 16;
        let fits = format!("a\n{}", "b".repeat(max_multiline_len - 2));
        assert!(validate_managed_pty_prompt(&fits, 1).is_ok());

        let overflows = format!("a\n{}", "b".repeat(max_multiline_len - 1));
        let over_err = validate_managed_pty_prompt(&overflows, 1).expect_err("over budget refused");
        assert_eq!(over_err.field.as_deref(), Some("prompt"));
        assert_eq!(over_err.condition.as_deref(), Some("exceeds_max_bytes"));
        assert!(!over_err.retryable);
    }

    #[tokio::test]
    async fn interactive_pty_driver_delivers_multiline_atomically_and_refuses_bad_prompts_without_write(
    ) {
        let transport = Arc::new(MockTransport::new(
            b"READY",
            SessionInputDelivery::Applied,
            true,
        ));
        let driver = InteractivePtyDriver::new(
            transport.clone(),
            Arc::new(StaticClassifier),
            None,
            key_profile(),
            RuntimeControlTransport::ManagedPty,
        )
        .unwrap();

        let err = driver
            .submit_diagnosed(&test_target(), "ok\x1b[201~evil\n", false)
            .await
            .expect_err("ESC refused");
        assert_eq!(err.field.as_deref(), Some("prompt"));
        assert_eq!(err.condition.as_deref(), Some("disallowed_control_char"));
        assert!(transport.writes.lock().unwrap().is_empty());
        assert!(transport.pastes.lock().unwrap().is_empty());

        let outcome = driver
            .submit_diagnosed(&test_target(), "line1\r\n\tline2\nline3", false)
            .await
            .expect("multiline accepted");
        assert_eq!(outcome, SubmitOutcome::InputDispatched);
        assert!(transport.writes.lock().unwrap().is_empty());
        let pastes = transport.pastes.lock().unwrap().clone();
        assert_eq!(
            pastes,
            vec![(
                "line1\n\tline2\nline3".to_string(),
                vec![SessionInputKey::Enter],
                false
            )]
        );
    }
}
