//! Relocated from `crates/nession-agent/src/claude_control.rs` (#5777 M5a).

pub mod submit_delivery_tests {
    use crate::test_support::{install_via_a_child, TestSession};
    use async_trait::async_trait;
    use nession_agent::claude_control::*;
    use nession_agent::tmux::manager::SessionManager;
    use nession_claude_code::control::{
        ClaudeActivityState, ClaudeControl, ClaudeObservation, ClaudeProcessState,
        ClaudeSessionTarget, SubmitRequest, SubmitStatus,
    };
    use nession_claude_code::conversation_reader::ClaudeConversationReader;
    use nession_claude_code::protocol::conversations::{
        ConversationsRequestV1, ConversationsResponseV1,
    };
    use nession_claude_code::protocol::messages::{
        MessageContentV1, MessageItemV1, MessageRoleV1, MessagesRequestV1, MessagesResponseV1,
        MessagesStateV1,
    };
    use nession_claude_code::protocol::transcript_record::{
        TranscriptRecordRequestV1, TranscriptRecordResponseV1,
    };
    use nession_claude_code::protocol::transcript_records::{
        TranscriptRecordsRequestV1, TranscriptRecordsResponseV1,
    };
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::time::{sleep, timeout};

    const CONVERSATION: &str = "conversation-1";

    /// The fake CLI: probe branches answer from the state directory; the TUI
    /// branch renders the composer shape named by `state/mode` and consumes
    /// input lines according to `state/consume` (`submit` records each line,
    /// `swallow` discards it, `none` never reads).
    fn write_fake_claude(dir: &Path) -> String {
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).expect("fake bin");
        let state = dir.join("state");
        std::fs::create_dir_all(&state).expect("fake state");
        let script = format!(
            r#"#!/bin/sh
STATE="{state}"
case "$1" in
  --version) echo "2.1.332 (Claude Code)"; exit 0 ;;
  agents)
    pid=$(cat "$STATE/pid" 2>/dev/null || echo 0)
    status=$(cat "$STATE/status" 2>/dev/null || echo idle)
    printf '[{{"kind":"interactive","pid":%s,"sessionId":"{conversation}","cwd":"/tmp","status":"%s"}}]\n' "$pid" "$status"
    exit 0 ;;
esac
echo $$ > "$STATE/pid"
render() {{
  m=$(cat "$STATE/mode" 2>/dev/null || echo ready)
  case "$m" in
    startup)
      printf '\033[2m✻ Welcome to Claude Code\033[0m\n  Starting up…\n' ;;
    dirty)
      printf '\033[2m╭──────────────────────────────────────────╮\033[0m\n'
      printf '\033[2m│\033[0m > leftover unsubmitted prompt\033[2m│\033[0m\n'
      printf '\033[2m╰──────────────────────────────────────────╯\033[0m\n' ;;
    *)
      printf '\033[2m╭──────────────────────────────────────────╮\033[0m\n'
      printf '\033[2m│\033[0m > \033[2mTry "fix lint errors"\033[0m\033[2m│\033[0m\n'
      printf '\033[2m╰──────────────────────────────────────────╯\033[0m\n' ;;
  esac
}}
render
consume=$(cat "$STATE/consume" 2>/dev/null || echo submit)
if [ "$consume" = "none" ]; then
  while :; do sleep 0.2; done
fi
while IFS= read -r line; do
  if [ "$consume" = "submit" ]; then
    printf 'user\t%s\n' "$line" >> "$STATE/records"
  fi
  render
done
"#,
            state = state.display(),
            conversation = CONVERSATION,
        );
        let path = bin.join("claude");
        install_via_a_child(&path, &script).expect("install the fake claude CLI");
        path.to_string_lossy().into_owned()
    }

    /// The reader seam over the records file the fake TUI appends to. Each
    /// `user\t<text>` line is one user message with a stable record id — the
    /// same shape the canonical reader projects from a real transcript, and
    /// the only part of the read-back chain this fixture substitutes. The
    /// canonical transcript parser has its own suite; the live-cli Cases prove
    /// the real chain end to end.
    struct RecordsReader {
        path: PathBuf,
    }

    #[async_trait]
    impl ClaudeConversationReader for RecordsReader {
        async fn conversations(&self, _request: ConversationsRequestV1) -> ConversationsResponseV1 {
            unreachable!("submit reads messages only")
        }

        async fn messages(&self, request: MessagesRequestV1) -> MessagesResponseV1 {
            assert_eq!(
                request.conversation_id, CONVERSATION,
                "the read-back must address the submitted conversation, never another"
            );
            let Ok(text) = std::fs::read_to_string(&self.path) else {
                return MessagesResponseV1::bare(MessagesStateV1::NotFound);
            };
            let items = text
                .lines()
                .enumerate()
                .filter_map(|(index, line)| {
                    let (role, body) = line.split_once('\t')?;
                    (role == "user").then(|| MessageItemV1::Message {
                        id: format!("record-{index}"),
                        timestamp: None,
                        role: MessageRoleV1::User,
                        content: vec![MessageContentV1::Text {
                            text: body.to_string(),
                        }],
                    })
                })
                .collect();
            MessagesResponseV1 {
                items,
                ..MessagesResponseV1::bare(MessagesStateV1::Ready)
            }
        }

        async fn transcript_records(
            &self,
            _request: TranscriptRecordsRequestV1,
        ) -> TranscriptRecordsResponseV1 {
            unreachable!("submit reads messages only")
        }

        async fn transcript_record(
            &self,
            _request: TranscriptRecordRequestV1,
        ) -> TranscriptRecordResponseV1 {
            unreachable!("submit reads messages only")
        }
    }

    struct Fixture {
        /// Declared first so the tempdir outlives every read of its files.
        dir: tempfile::TempDir,
        tmux: Arc<SessionManager>,
        session: TestSession,
        control: AgentClaudeControl,
    }

    impl Fixture {
        async fn new(prefix: &str, mode: &str, consume: &str) -> Self {
            let dir = tempfile::tempdir().expect("tempdir");
            let script = write_fake_claude(dir.path());
            let state = dir.path().join("state");
            std::fs::write(state.join("mode"), mode).expect("mode");
            std::fs::write(state.join("consume"), consume).expect("consume");
            std::fs::write(state.join("status"), "idle").expect("status");

            let tmux = Arc::new(SessionManager::new());
            let session = TestSession::new(prefix);
            let path = format!(
                "{}:{}",
                dir.path().join("bin").display(),
                std::env::var("PATH").unwrap_or_default()
            );
            let home = dir.path().join("home");
            std::fs::create_dir_all(&home).expect("fixture home");
            tmux.create_session(
                session.name(),
                80,
                24,
                &dir.path().to_string_lossy(),
                &[
                    ("PATH".to_string(), path),
                    ("HOME".to_string(), home.to_string_lossy().into_owned()),
                ],
            )
            .await
            .expect("the fixture creates its tmux Session");
            tmux.tmux_dep()
                .ops()
                .send_keys(session.name(), &script)
                .await
                .expect("the Pane runs the fake claude CLI");

            let reader = Arc::new(RecordsReader {
                path: state.join("records"),
            });
            let control = AgentClaudeControl::new("agent-a", Arc::clone(&tmux), reader);
            let fixture = Self {
                dir,
                tmux,
                session,
                control,
            };
            fixture.wait_until_observed_idle().await;
            fixture
        }

        fn target(&self) -> ClaudeSessionTarget {
            ClaudeSessionTarget {
                agent_id: "agent-a".to_string(),
                session_id: format!("agent-a:{}", self.session.name()),
            }
        }

        fn request(&self, prompt: &str) -> SubmitRequest {
            SubmitRequest {
                target: self.target(),
                conversation_id: CONVERSATION.to_string(),
                prompt: prompt.to_string(),
            }
        }

        fn records(&self) -> Vec<String> {
            let path = self.dir.path().join("state").join("records");
            match std::fs::read_to_string(path) {
                Ok(text) => text
                    .lines()
                    .map(|line| {
                        line.strip_prefix("user\t")
                            .expect("the fake records user lines")
                            .to_string()
                    })
                    .collect(),
                Err(_) => Vec::new(),
            }
        }

        async fn capture(&self) -> String {
            let bytes = self
                .tmux
                .tmux_dep()
                .ops()
                .capture_pane(self.session.name(), COMPOSER_CAPTURE_LINES)
                .await
                .expect("the fixture pane is capturable")
                .unwrap_or_default();
            String::from_utf8_lossy(&bytes).into_owned()
        }

        /// Wait until the real observe path binds the fake CLI and reports the
        /// verified idle conversation — the same guards submit starts from.
        async fn wait_until_observed_idle(&self) {
            timeout(Duration::from_secs(20), async {
                loop {
                    let status = self.control.status(&self.target()).await;
                    if status.observation == ClaudeObservation::Verified
                        && status.process == ClaudeProcessState::Running
                        && status.activity == ClaudeActivityState::Idle
                        && status.conversation_id.as_deref() == Some(CONVERSATION)
                    {
                        return;
                    }
                    sleep(Duration::from_millis(100)).await;
                }
            })
            .await
            .expect("the fake Claude becomes a verified idle conversation");
        }
    }

    #[tokio::test]
    async fn a_confirmed_submission_is_input_sent_and_verified() {
        let fixture = Fixture::new("submit-confirmed", "ready", "submit").await;
        // The issue's shape: a large single-line CJK prompt whose words include
        // tmux key names — delivery must be literal, and the confirmation must
        // come from the recorded message, not the send's exit code.
        //
        // The fixture TUI reads in canonical mode, whose line buffer is 1024
        // bytes on macOS (4096 on Linux); the prompt stays under the smaller
        // bound so the fixture is platform-stable. The real Claude TUI reads
        // raw mode — the issue's full ~500-character injection is the live-cli
        // Case's proof, not this fixture's.
        let prompt = format!("{} Enter Up Down", "修复投递契约".repeat(50));
        let outcome = fixture.control.submit(fixture.request(&prompt)).await;
        assert_eq!(outcome.status, SubmitStatus::InputSent, "{outcome:?}");
        assert_eq!(outcome.observation, ClaudeObservation::Verified);
        assert_eq!(outcome.conversation_id.as_deref(), Some(CONVERSATION));
        assert!(outcome.detail.is_none(), "{outcome:?}");
        assert_eq!(
            fixture.records(),
            vec![prompt.clone()],
            "exactly one prompt, delivered literally, reached the transcript"
        );

        // A legitimate second submit against the now-empty composer confirms
        // again: the baseline excludes the earlier record, it does not block
        // new deliveries.
        let second = fixture.control.submit(fixture.request(&prompt)).await;
        assert_eq!(second.status, SubmitStatus::InputSent, "{second:?}");
        assert_eq!(fixture.records(), vec![prompt.clone(), prompt]);
    }

    #[tokio::test]
    async fn an_unconfirmed_submission_is_unknown_not_verified() {
        // The original defect: tmux accepts both sends (exit 0), the TUI
        // consumes the keys but never submits. The old code answered
        // input_sent + verified here; the contract requires a truthful unknown
        // with read-back guidance.
        let fixture = Fixture::new("submit-swallow", "ready", "swallow").await;
        let outcome = fixture
            .control
            .submit(fixture.request("Review changes"))
            .await;
        assert_eq!(outcome.status, SubmitStatus::Unknown, "{outcome:?}");
        // `observation` describes how the target state was observed (the CLI
        // probe answered); the delivery phase is what must not claim verified
        // submission. `unknown` + guidance is the truthful pair.
        assert!(
            outcome
                .detail
                .as_deref()
                .expect("detail")
                .contains("read the conversation back"),
            "the unknown must carry read-back guidance: {outcome:?}"
        );
        assert!(
            fixture.records().is_empty(),
            "the swallowed prompt must not appear in the transcript"
        );
    }

    #[tokio::test]
    async fn a_dirty_composer_is_refused_without_sending() {
        let fixture = Fixture::new("submit-dirty", "dirty", "none").await;
        let outcome = fixture
            .control
            .submit(fixture.request("A different prompt"))
            .await;
        assert_eq!(outcome.status, SubmitStatus::Refused, "{outcome:?}");
        assert!(
            outcome
                .detail
                .as_deref()
                .expect("detail")
                .contains("unsubmitted input"),
            "the refusal must name the dirty composer: {outcome:?}"
        );
        assert!(fixture.records().is_empty());
        let after = fixture.capture().await;
        assert!(
            !after.contains("A different prompt"),
            "a refused submit must not deliver keys to the pane: {after}"
        );
        assert!(
            after.contains("leftover unsubmitted prompt"),
            "the composer's own text is untouched: {after}"
        );
    }

    #[tokio::test]
    async fn an_unready_tui_is_refused_without_sending() {
        // The startup-swallow guard: no input box on screen means input
        // readiness is not established, so submit refuses instead of sending
        // keys into the void.
        let fixture = Fixture::new("submit-startup", "startup", "none").await;
        let outcome = fixture
            .control
            .submit(fixture.request("Review changes"))
            .await;
        assert_eq!(outcome.status, SubmitStatus::Refused, "{outcome:?}");
        assert!(
            outcome
                .detail
                .as_deref()
                .expect("detail")
                .contains("not verifiably ready"),
            "the refusal must name the unready input box: {outcome:?}"
        );
        assert!(fixture.records().is_empty());
    }

    #[tokio::test]
    async fn a_replay_of_an_already_recorded_prompt_is_not_confirmed_by_the_old_record() {
        // The prompt was submitted once before (its record exists), then a
        // later attempt lost its Enter. The composer is empty again, so the
        // send goes out — but the old transcript record must not vouch for the
        // new delivery: no new record means unknown, never input_sent.
        let fixture = Fixture::new("submit-replay", "ready", "swallow").await;
        let prompt = "Review changes";
        let records = fixture.dir.path().join("state").join("records");
        std::fs::write(&records, format!("user\t{prompt}\n")).expect("seed the earlier record");
        let outcome = fixture.control.submit(fixture.request(prompt)).await;
        assert_eq!(outcome.status, SubmitStatus::Unknown, "{outcome:?}");
        assert_eq!(
            fixture.records(),
            vec![prompt.to_string()],
            "the replay must not add a second transcript record"
        );
    }
}
