//! First-class interactive PTY adapter driver for Claude Code (#5695).
//!
//! Reuses canonical [`crate::composer::observe_composer`] for screen/composer
//! gating and canonical [`crate::conversation_reader::ClaudeConversationReader`]
//! for exact post-write user-turn readback confirmation (zero duplicated parser).

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use nession_coding_agent::{
    CancelOutcome, DeliveryGuarantee, EnterOutcome, ExitOutcome, GuardedRuntime,
    InteractivePtyDriver, PtyKeyProfile, PtyReadbackBaseline, PtyReadbackConfirmation,
    PtyReadbackVerifier, PtyScreenClassifier, PtyScreenState, PtyTransport, Refusal,
    RuntimeControlTransport, SubmitOutcome,
};
use nession_protocol::contracts::session::v1::SessionInputKey;

use crate::composer::{observe_composer, ComposerObservation};
use crate::conversation_reader::ClaudeConversationReader;
use crate::protocol::messages::{
    MessageContentV1, MessageItemV1, MessageRoleV1, MessagesRequestV1, MessagesStateV1,
};

/// Fail-closed screen classifier delegating directly to `composer.rs`.
pub struct ClaudeScreenClassifier;

impl PtyScreenClassifier for ClaudeScreenClassifier {
    fn classify(&self, captured_pane: &[u8]) -> PtyScreenState {
        match observe_composer(captured_pane) {
            ComposerObservation::Ready => PtyScreenState::Ready,
            ComposerObservation::Dirty(evidence) => PtyScreenState::Dirty {
                evidence: evidence.to_string(),
            },
            ComposerObservation::NotRecognized => PtyScreenState::NotRecognized,
        }
    }
}

/// Readback verifier delegating to the canonical `ClaudeConversationReader`.
pub struct ClaudeTranscriptReadbackVerifier {
    reader: Arc<dyn ClaudeConversationReader>,
}

impl ClaudeTranscriptReadbackVerifier {
    pub fn new(reader: Arc<dyn ClaudeConversationReader>) -> Self {
        Self { reader }
    }

    fn wire_session_id(target: &GuardedRuntime) -> String {
        format!(
            "{}:{}",
            target.runtime_ref.target.agent_id, target.runtime_ref.target.session
        )
    }
}

#[async_trait]
impl PtyReadbackVerifier for ClaudeTranscriptReadbackVerifier {
    async fn capture_baseline(
        &self,
        target: &GuardedRuntime,
    ) -> Result<PtyReadbackBaseline, Refusal> {
        let Some(conv_ref) = target.expected_conversation_ref.clone() else {
            return Err(Refusal::Conflict);
        };
        let page = self
            .reader
            .messages(MessagesRequestV1 {
                session_id: Self::wire_session_id(target),
                conversation_id: conv_ref.provider_conversation_id.clone(),
                cursor: None,
                limit: Some(50),
            })
            .await;
        let known_user_message_ids: HashSet<String> = match page.state {
            MessagesStateV1::Ready => page
                .items
                .iter()
                .map(|item| item.id().to_string())
                .collect(),
            MessagesStateV1::NotFound => HashSet::new(),
            _ => return Err(Refusal::Unavailable),
        };
        Ok(PtyReadbackBaseline {
            conversation_ref: Some(conv_ref),
            generation: None,
            known_user_message_ids,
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
        let page = self
            .reader
            .messages(MessagesRequestV1 {
                session_id: Self::wire_session_id(target),
                conversation_id: conv_ref.provider_conversation_id.clone(),
                cursor: None,
                limit: Some(50),
            })
            .await;
        if page.state != MessagesStateV1::Ready {
            return PtyReadbackConfirmation::Pending;
        }
        let newest_user = page.items.iter().rposition(|item| {
            matches!(
                item,
                MessageItemV1::Message {
                    role: MessageRoleV1::User,
                    ..
                }
            )
        });
        let Some(MessageItemV1::Message { id, content, .. }) =
            newest_user.and_then(|idx| page.items.get(idx))
        else {
            return PtyReadbackConfirmation::Pending;
        };
        if baseline.known_user_message_ids.contains(id) {
            return PtyReadbackConfirmation::Pending;
        }
        let text = content
            .iter()
            .map(|block| match block {
                MessageContentV1::Text { text } => text.as_str(),
                MessageContentV1::Unknown => "",
            })
            .collect::<Vec<_>>()
            .join("\n");
        if text == prompt {
            PtyReadbackConfirmation::Confirmed {
                conversation_ref: conv_ref,
                native_turn_ref: Some(id.clone()),
            }
        } else {
            PtyReadbackConfirmation::Unconfirmed
        }
    }

    async fn sleep(&self, duration: Duration) {
        tokio::time::sleep(duration).await;
    }
}

/// First-class interactive PTY adapter driver for Claude Code.
pub struct ClaudePtyDriver {
    inner: InteractivePtyDriver,
}

impl ClaudePtyDriver {
    pub fn new(
        transport: Arc<dyn PtyTransport>,
        readback: Option<Arc<ClaudeTranscriptReadbackVerifier>>,
        control_transport: RuntimeControlTransport,
    ) -> Result<Self, Refusal> {
        let keys = PtyKeyProfile::slash_exit(
            vec![SessionInputKey::Enter],
            vec![SessionInputKey::Escape],
            "/exit",
        )?;
        let verifier = readback.map(|v| v as Arc<dyn PtyReadbackVerifier>);
        let inner = InteractivePtyDriver::new(
            transport,
            Arc::new(ClaudeScreenClassifier),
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
        resume_conversation_id: Option<&str>,
        take_control: bool,
    ) -> Result<EnterOutcome, Refusal> {
        let command = match resume_conversation_id {
            Some(id) if !id.trim().is_empty() => format!("/resume {}", id.trim()),
            Some(_) => return Err(Refusal::InvalidArgument),
            None => "/clear".to_string(),
        };
        self.inner
            .switch_conversation(target, &command, take_control)
            .await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::protocol::conversations::{ConversationsRequestV1, ConversationsResponseV1};
    use crate::protocol::messages::MessagesResponseV1;
    use nession_coding_agent::{ConversationRef, HistoryScope, RuntimeRef, SessionRef};
    use nession_protocol::contracts::session::v1::{SessionInputAction, SessionInputDelivery};

    struct FakeReader {
        items: Mutex<Vec<MessageItemV1>>,
    }

    #[async_trait]
    impl ClaudeConversationReader for FakeReader {
        async fn conversations(&self, _: ConversationsRequestV1) -> ConversationsResponseV1 {
            unimplemented!("unused in PTY readback unit test")
        }

        async fn messages(&self, _req: MessagesRequestV1) -> MessagesResponseV1 {
            let items = self.items.lock().unwrap().clone();
            MessagesResponseV1 {
                state: MessagesStateV1::Ready,
                conversation: None,
                activity: None,
                items,
                next_cursor: None,
                has_more: false,
                partial_tail: false,
                skipped: 0,
                error: None,
            }
        }

        async fn transcript_records(
            &self,
            _: crate::protocol::transcript_records::TranscriptRecordsRequestV1,
        ) -> crate::protocol::transcript_records::TranscriptRecordsResponseV1 {
            unimplemented!("unused in PTY readback unit test")
        }

        async fn transcript_record(
            &self,
            _: crate::protocol::transcript_record::TranscriptRecordRequestV1,
        ) -> crate::protocol::transcript_record::TranscriptRecordResponseV1 {
            unimplemented!("unused in PTY readback unit test")
        }
    }

    struct ReadyTransport {
        reader: Arc<FakeReader>,
    }

    #[async_trait]
    impl PtyTransport for ReadyTransport {
        async fn capture_screen(&self, _: &GuardedRuntime, _: u32) -> Result<Vec<u8>, Refusal> {
            Ok("╭────╮\n│ >  │\n╰────╯\n".as_bytes().to_vec())
        }

        async fn write_actions(
            &self,
            _: &GuardedRuntime,
            actions: Vec<SessionInputAction>,
            _: bool,
        ) -> SessionInputDelivery {
            if let Some(SessionInputAction::Text { text }) = actions.first() {
                self.reader
                    .items
                    .lock()
                    .unwrap()
                    .push(MessageItemV1::Message {
                        id: "msg-new".into(),
                        role: MessageRoleV1::User,
                        timestamp: None,
                        content: vec![MessageContentV1::Text { text: text.clone() }],
                    });
            }
            SessionInputDelivery::Applied
        }

        async fn shell_retained_after_exit(&self, _: &GuardedRuntime) -> bool {
            true
        }
    }

    #[test]
    fn screen_classifier_reuses_canonical_composer_observation() {
        let c = ClaudeScreenClassifier;
        assert_eq!(
            c.classify("╭────╮\n│ >  │\n╰────╯\n".as_bytes()),
            PtyScreenState::Ready
        );
        assert!(matches!(
            c.classify("╭────────────╮\n│ > half msg │\n╰────────────╯\n".as_bytes()),
            PtyScreenState::Dirty { .. }
        ));
        assert_eq!(c.classify(b"booting"), PtyScreenState::NotRecognized);
    }

    #[tokio::test]
    async fn claude_pty_driver_confirms_submission_via_canonical_reader() {
        let reader = Arc::new(FakeReader {
            items: Mutex::new(vec![MessageItemV1::Message {
                id: "msg-old".into(),
                role: MessageRoleV1::User,
                timestamp: None,
                content: vec![MessageContentV1::Text {
                    text: "previous".into(),
                }],
            }]),
        });
        let conv_ref = ConversationRef {
            scope: HistoryScope {
                agent_id: "agent-1".into(),
                provider_id: "claude".into(),
                storage_scope_id: "scope-1".into(),
            },
            provider_conversation_id: "11111111-2222-3333-4444-555555555555".into(),
        };
        let target = GuardedRuntime {
            runtime_ref: RuntimeRef {
                target: SessionRef {
                    agent_id: "agent-1".into(),
                    session: "work".into(),
                },
                session_instance_id: "inst-1".into(),
                runtime_instance_id: "rt-1".into(),
                provider_id: "claude".into(),
            },
            expected_conversation_ref: Some(conv_ref.clone()),
        };

        let driver = ClaudePtyDriver::new(
            Arc::new(ReadyTransport {
                reader: reader.clone(),
            }),
            Some(Arc::new(ClaudeTranscriptReadbackVerifier::new(reader))),
            RuntimeControlTransport::ObservedPty,
        )
        .unwrap()
        .with_readback_window(2, Duration::ZERO);

        assert_eq!(
            driver.submit(&target, "hello claude", false).await,
            SubmitOutcome::Accepted {
                conversation_ref: conv_ref,
                native_turn_ref: Some("msg-new".into()),
            }
        );
    }
}
