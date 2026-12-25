//! Opt-in first-class interactive PTY adapter driver for Codex (#5695).
//!
//! Kept standalone from `provider.rs` so it complements (and never bypasses)
//! the managed App Server JSON-RPC path. Reuses canonical
//! [`crate::native::startup_reason`] and [`crate::history::messages`].

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use nession_coding_agent::{
    CancelOutcome, DeliveryGuarantee, EnterOutcome, ExitOutcome, GuardedRuntime,
    InteractivePtyDriver, MessageBlock, MessageKind, PtyKeyProfile, PtyReadbackBaseline,
    PtyReadbackConfirmation, PtyReadbackVerifier, PtyScreenClassifier, PtyScreenState,
    PtyTransport, RecoveryHint, Refusal, RuntimeControlTransport, SubmitOutcome,
};

use crate::history;
use crate::native::startup_reason;

/// Fail-closed screen classifier for interactive Codex TUIs.
pub struct CodexScreenClassifier;

impl PtyScreenClassifier for CodexScreenClassifier {
    fn classify(&self, captured_pane: &[u8]) -> PtyScreenState {
        let text = String::from_utf8_lossy(captured_pane);
        let reason = startup_reason(Some(&text));
        if reason != "startup_unbound" {
            return PtyScreenState::Waiting {
                reason: reason.to_string(),
                recovery_hint: RecoveryHint::ResolveStartupPrompt,
            };
        }

        let lines: Vec<&str> = text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        for line in lines.iter().rev().take(6) {
            if let Some(after) = line.strip_prefix('›') {
                let rest = after.trim();
                if rest.is_empty() || rest == "Ask Codex to do anything" {
                    return PtyScreenState::Ready;
                }
                return PtyScreenState::Dirty {
                    evidence: "unsubmitted_prompt_text".to_string(),
                };
            }
        }

        PtyScreenState::NotRecognized
    }
}

/// Readback verifier delegating to canonical `history::messages` rollout reader.
pub struct CodexRolloutReadbackVerifier {
    codex_home: PathBuf,
}

struct LatestUserSnapshot {
    generation: Option<String>,
    ids: HashSet<String>,
    newest: Option<(String, String, Option<String>)>,
}

impl CodexRolloutReadbackVerifier {
    pub fn new(codex_home: PathBuf) -> Self {
        Self { codex_home }
    }

    fn user_items(&self, target: &GuardedRuntime) -> Result<LatestUserSnapshot, Refusal> {
        let Some(conv_ref) = target.expected_conversation_ref.as_ref() else {
            return Err(Refusal::Conflict);
        };
        match history::messages(&self.codex_home, conv_ref) {
            Ok(snap) => {
                let mut ids = HashSet::new();
                let mut newest = None;
                for item in &snap.items {
                    if item.kind != MessageKind::User {
                        continue;
                    }
                    ids.insert(item.message_id.clone());
                    let text = item
                        .blocks
                        .iter()
                        .filter_map(|b| match b {
                            MessageBlock::Text { text } => Some(text.as_str()),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    newest = Some((item.message_id.clone(), text, item.native_turn_ref.clone()));
                }
                Ok(LatestUserSnapshot {
                    generation: Some(snap.generation),
                    ids,
                    newest,
                })
            }
            Err(Refusal::NotFound) => Ok(LatestUserSnapshot {
                generation: None,
                ids: HashSet::new(),
                newest: None,
            }),
            Err(err) => Err(err),
        }
    }
}

#[async_trait]
impl PtyReadbackVerifier for CodexRolloutReadbackVerifier {
    async fn capture_baseline(
        &self,
        target: &GuardedRuntime,
    ) -> Result<PtyReadbackBaseline, Refusal> {
        let Some(conv_ref) = target.expected_conversation_ref.clone() else {
            return Err(Refusal::Conflict);
        };
        let snap = self.user_items(target)?;
        Ok(PtyReadbackBaseline {
            conversation_ref: Some(conv_ref),
            generation: snap.generation,
            known_user_message_ids: snap.ids,
            byte_offset: None,
        })
    }

    async fn confirm_submission(
        &self,
        target: &GuardedRuntime,
        baseline: &PtyReadbackBaseline,
        prompt: &str,
    ) -> PtyReadbackConfirmation {
        let Some(conv_ref) = target.expected_conversation_ref.clone() else {
            return PtyReadbackConfirmation::Unconfirmed;
        };
        if let Ok(LatestUserSnapshot {
            newest: Some((msg_id, text, native_turn_ref)),
            ..
        }) = self.user_items(target)
        {
            if !baseline.known_user_message_ids.contains(&msg_id) && text.trim() == prompt.trim() {
                return PtyReadbackConfirmation::Confirmed {
                    conversation_ref: conv_ref,
                    native_turn_ref,
                };
            }
        }
        PtyReadbackConfirmation::Pending
    }

    async fn sleep(&self, duration: Duration) {
        tokio::time::sleep(duration).await;
    }
}

/// Opt-in first-class interactive PTY adapter driver for Codex.
pub struct CodexPtyDriver {
    inner: InteractivePtyDriver,
}

impl CodexPtyDriver {
    pub fn new(
        transport: Arc<dyn PtyTransport>,
        readback: Option<Arc<CodexRolloutReadbackVerifier>>,
        control_transport: RuntimeControlTransport,
    ) -> Result<Self, Refusal> {
        let keys = PtyKeyProfile::default_slash_exit("/exit")?;
        let verifier = readback.map(|v| v as Arc<dyn PtyReadbackVerifier>);
        let inner = InteractivePtyDriver::new(
            transport,
            Arc::new(CodexScreenClassifier),
            verifier,
            keys,
            control_transport,
        )?;
        Ok(Self { inner })
    }

    pub fn with_readback_window(mut self, attempts: usize, interval: Duration) -> Self {
        self.inner = self.inner.with_readback_window(attempts, interval);
        self
    }

    pub fn control_transport(&self) -> RuntimeControlTransport {
        self.inner.control_transport()
    }

    pub fn delivery_guarantee(&self) -> DeliveryGuarantee {
        self.inner.delivery_guarantee()
    }

    pub async fn observe_screen(&self, target: &GuardedRuntime) -> Result<PtyScreenState, Refusal> {
        self.inner.observe_screen(target).await
    }

    pub async fn submit(
        &self,
        target: &GuardedRuntime,
        prompt: &str,
        take_control: bool,
    ) -> SubmitOutcome {
        self.inner.submit(target, prompt, take_control).await
    }

    pub async fn cancel(
        &self,
        target: &GuardedRuntime,
        take_control: bool,
    ) -> Result<CancelOutcome, Refusal> {
        self.inner.cancel(target, take_control).await
    }

    pub async fn exit(
        &self,
        target: &GuardedRuntime,
        take_control: bool,
    ) -> Result<ExitOutcome, Refusal> {
        self.inner.exit(target, take_control).await
    }

    pub async fn switch_conversation(
        &self,
        target: &GuardedRuntime,
        slash_command: &str,
        take_control: bool,
    ) -> Result<EnterOutcome, Refusal> {
        self.inner
            .switch_conversation(target, slash_command, take_control)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_screen_classifier_reuses_startup_reason_and_prompt_checks() {
        let c = CodexScreenClassifier;
        assert_eq!(
            c.classify(b"Update available 0.177.4 -> 0.179.0\n2. Skip"),
            PtyScreenState::Waiting {
                reason: "startup_update".into(),
                recovery_hint: RecoveryHint::ResolveStartupPrompt,
            }
        );
        assert_eq!(
            c.classify("› Ask Codex to do anything\n".as_bytes()),
            PtyScreenState::Ready
        );
        assert_eq!(
            c.classify("› draft prompt".as_bytes()),
            PtyScreenState::Dirty {
                evidence: "unsubmitted_prompt_text".into()
            }
        );
        assert_eq!(c.classify(b"unknown screen"), PtyScreenState::NotRecognized);
    }
}
