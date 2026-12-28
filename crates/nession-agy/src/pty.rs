//! First-class interactive PTY adapter driver for Antigravity CLI (`agy`) (#5695).
//!
//! Launches managed interactive TUIs with `--no-server` (preventing shared
//! server hook env cross-talk) and inline `--settings` (preserving on-disk
//! `settings.json`). Classifies AGY `1.6.4` TUI screens fail-closed and confirms
//! delivery strictly via canonical `transcript.rs` readback and/or instance-fenced
//! hook `lastUserInput` correlation.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use nession_coding_agent::{
    CancelOutcome, ConversationRef, DeliveryGuarantee, EnterOutcome, ExitOutcome, GuardedRuntime,
    HistoryScope, InteractivePtyDriver, MessageBlock, MessageKind, PtyKeyProfile,
    PtyReadbackBaseline, PtyReadbackConfirmation, PtyReadbackVerifier, PtyScreenClassifier,
    PtyScreenState, PtyTransport, RecoveryHint, Refusal, RuntimeControlTransport, SubmitOutcome,
};
use nession_protocol::contracts::session::v1::SessionInputKey;
use serde_json::json;

use crate::binding::{read_hook_events_from_file, AgyHookEventKind};
use crate::history;
use crate::security::is_full_conversation_id;

/// Safe inline launch specification for a Nession-managed interactive `agy` TUI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgyPtyLaunchSpec;

impl AgyPtyLaunchSpec {
    /// Build `agy` argv guaranteeing `--no-server` (hook isolation) and inline
    /// `--settings` (`altScreenMode: "never"`) without mutating
    /// `~/.gemini/antigravity-cli/settings.json` and without auto-trusting
    /// arbitrary workspaces or skipping permission approvals.
    pub fn build_args(
        cwd: &Path,
        resume_conversation_id: Option<&str>,
    ) -> Result<Vec<String>, Refusal> {
        let _cwd_str = cwd.to_str().ok_or(Refusal::InvalidArgument)?;
        if !cwd.is_absolute() {
            return Err(Refusal::InvalidArgument);
        }
        let settings = json!({
            "altScreenMode": "never",
        });
        let mut args = vec![
            "--no-server".to_string(),
            "--settings".to_string(),
            settings.to_string(),
        ];
        if let Some(conv_id) = resume_conversation_id {
            if !is_full_conversation_id(conv_id) {
                return Err(Refusal::InvalidArgument);
            }
            args.push("--conversation".to_string());
            args.push(conv_id.to_string());
        }
        Ok(args)
    }
}

/// Fail-closed screen/composer classifier for `agy 1.6.4` interactive TUIs.
pub struct AgyScreenClassifier;

impl PtyScreenClassifier for AgyScreenClassifier {
    fn classify(&self, captured_pane: &[u8]) -> PtyScreenState {
        let raw = String::from_utf8_lossy(captured_pane);
        let plain = strip_ansi(&raw);
        let lines: Vec<&str> = plain
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        if lines.is_empty() {
            return PtyScreenState::NotRecognized;
        }
        let joined = lines.join("\n");

        // 1. Unauthenticated welcome / sign-in menu (verified in agy 1.6.4 Exp B1).
        if joined.contains("currently not signed in")
            || joined.contains("Select login method:")
            || joined.contains("Sign in to")
        {
            return PtyScreenState::Waiting {
                reason: "startup_authentication".to_string(),
                recovery_hint: RecoveryHint::ResolveStartupPrompt,
            };
        }

        // 2. Workspace trust dialog.
        if (joined.contains("Do you trust")
            || joined.contains("trust this workspace")
            || joined.contains("Trust folder")
            || joined.contains("Trust this directory"))
            && (joined.contains("workspace")
                || joined.contains("directory")
                || joined.contains("folder")
                || joined.contains("Trust"))
        {
            return PtyScreenState::Waiting {
                reason: "startup_trust".to_string(),
                recovery_hint: RecoveryHint::ResolveStartupPrompt,
            };
        }

        // 3. Tool permission confirmation prompt.
        if joined.contains("[1] allow once")
            || (joined.contains("allow once") && joined.contains("deny"))
            || (joined.contains("Allow once") && joined.contains("Deny"))
            || joined.contains("(y/n)")
            || (joined.contains("Approve") && joined.contains("Deny"))
        {
            return PtyScreenState::Waiting {
                reason: "permission_required".to_string(),
                recovery_hint: RecoveryHint::ResolvePermission,
            };
        }

        // 4. Agent View overlay blocks direct single-chat composer input.
        if joined.contains("● server")
            || (joined.contains("Agent View") && joined.contains("Needs you"))
        {
            return PtyScreenState::Waiting {
                reason: "agent_view_overlay".to_string(),
                recovery_hint: RecoveryHint::None,
            };
        }

        // 5. Active busy / working turn indicators (refuse submit before send).
        let lower = joined.to_ascii_lowercase();
        if lower.contains("esc to cancel")
            || lower.contains("thinking...")
            || joined.contains("Thinking…")
            || (lines.iter().rev().take(6).any(|l| l.contains("Working"))
                && !lines
                    .iter()
                    .rev()
                    .take(3)
                    .any(|l| l.starts_with('❯') || l.starts_with('>')))
        {
            return PtyScreenState::Busy;
        }

        // 6. Inspect bottom lines for a clean vs dirty prompt line (`>` or `❯`).
        for line in lines.iter().rev().take(6) {
            if let Some(after) = line.strip_prefix('❯').or_else(|| line.strip_prefix('>')) {
                let rest = after.trim();
                if rest.is_empty() || is_agy_placeholder(rest) {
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

fn is_agy_placeholder(text: &str) -> bool {
    text.starts_with("Ask ")
        || text.starts_with("Type a message")
        || text.starts_with("Type / for commands")
        || text.starts_with("Send a message")
}

/// Strip basic ANSI CSI/OSC escape sequences for deterministic screen matching.
fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            match chars.peek().copied() {
                Some('[') => {
                    chars.next();
                    for next in chars.by_ref() {
                        if ('@'..='~').contains(&next) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    chars.next();
                    let mut prev = '\0';
                    for next in chars.by_ref() {
                        if next == '\x07' || (prev == '\x1b' && next == '\\') {
                            break;
                        }
                        prev = next;
                    }
                }
                _ => {}
            }
            continue;
        }
        out.push(c);
    }
    out
}

/// Canonical transcript + optional hook readback verifier for AGY PTY delivery.
pub struct AgyTranscriptReadbackVerifier {
    app_data_root: PathBuf,
    hook_log_path: Option<PathBuf>,
    scope: Option<HistoryScope>,
    owned_pid: Option<u32>,
    owned_start_ms: Option<u64>,
}

struct LatestUserSnapshot {
    generation: Option<String>,
    ids: HashSet<String>,
    newest: Option<(String, String, Option<String>)>,
}

impl AgyTranscriptReadbackVerifier {
    pub fn new(app_data_root: PathBuf, hook_log_path: Option<PathBuf>) -> Self {
        Self {
            app_data_root,
            hook_log_path,
            scope: None,
            owned_pid: None,
            owned_start_ms: None,
        }
    }

    pub fn with_scope(mut self, scope: HistoryScope) -> Self {
        self.scope = Some(scope);
        self
    }

    pub fn with_owned_process(mut self, pid: u32, start_ms: Option<u64>) -> Self {
        self.owned_pid = Some(pid);
        self.owned_start_ms = start_ms;
        self
    }

    fn hook_matches_owner(&self, ev: &crate::binding::AgyHookEvidence) -> bool {
        if let Some(expected_pid) = self.owned_pid {
            if let Some(ev_pid) = ev.pid {
                if ev_pid != expected_pid && ev.ppid != Some(expected_pid) {
                    return false;
                }
                if let (Some(expected_start), Some(ev_start)) =
                    (self.owned_start_ms, ev.process_start_time_ms)
                {
                    if ev_pid == expected_pid && ev_start.abs_diff(expected_start) > 2_000 {
                        return false;
                    }
                }
            }
        }
        true
    }

    fn user_message_ids_and_latest(
        &self,
        target: &GuardedRuntime,
    ) -> Result<LatestUserSnapshot, Refusal> {
        let Some(conv_ref) = target.expected_conversation_ref.as_ref() else {
            return Err(Refusal::Conflict);
        };
        match history::read_messages_in_root(conv_ref, &self.app_data_root) {
            Ok(snap) => {
                let mut ids = HashSet::new();
                let mut newest: Option<(String, String, Option<String>)> = None;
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
                    newest = Some((item.message_id.clone(), text, item.native_item_ref.clone()));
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
impl PtyReadbackVerifier for AgyTranscriptReadbackVerifier {
    async fn capture_baseline(
        &self,
        target: &GuardedRuntime,
    ) -> Result<PtyReadbackBaseline, Refusal> {
        let hook_baseline = self.hook_log_path.as_deref().map(|hook_path| {
            let events =
                read_hook_events_from_file(hook_path, &target.runtime_ref.session_instance_id, 64);
            events.len() as u64
        });
        let Some(conv_ref) = target.expected_conversation_ref.clone() else {
            // Fresh unbound managed PTY: require authoritative scope + hook log
            // to correlate the first prompt to a rootConversationId.
            if self.scope.is_none() || self.hook_log_path.is_none() {
                return Err(Refusal::Conflict);
            }
            return Ok(PtyReadbackBaseline {
                conversation_ref: None,
                generation: None,
                known_user_message_ids: HashSet::new(),
                byte_offset: hook_baseline,
            });
        };
        let snap = self.user_message_ids_and_latest(target)?;
        Ok(PtyReadbackBaseline {
            conversation_ref: Some(conv_ref),
            generation: snap.generation,
            known_user_message_ids: snap.ids,
            byte_offset: hook_baseline,
        })
    }

    async fn confirm_submission(
        &self,
        target: &GuardedRuntime,
        baseline: &PtyReadbackBaseline,
        prompt: &str,
    ) -> PtyReadbackConfirmation {
        let skip_events = usize::try_from(baseline.byte_offset.unwrap_or(0)).unwrap_or(usize::MAX);

        if let Some(conv_ref) = target.expected_conversation_ref.clone() {
            // 1. Check canonical transcript readback (exact newest USER_INPUT beyond baseline).
            if let Ok(LatestUserSnapshot {
                newest: Some((msg_id, text, native_ref)),
                ..
            }) = self.user_message_ids_and_latest(target)
            {
                if !baseline.known_user_message_ids.contains(&msg_id)
                    && text.trim() == prompt.trim()
                {
                    return PtyReadbackConfirmation::Confirmed {
                        conversation_ref: conv_ref,
                        native_turn_ref: native_ref,
                    };
                }
            }

            // 2. Also accept a matching post-baseline instance-fenced `PreInvocation`
            //    hook event carrying exact `lastUserInput` and `rootConversationId`.
            if let Some(hook_path) = self.hook_log_path.as_deref() {
                let events = read_hook_events_from_file(
                    hook_path,
                    &target.runtime_ref.session_instance_id,
                    64,
                );
                let slice = events.get(skip_events..).unwrap_or(&[]);
                let matched = slice.iter().rev().any(|ev| {
                    ev.session_instance_id == target.runtime_ref.session_instance_id
                        && !ev.is_subagent_event()
                        && self.hook_matches_owner(ev)
                        && ev.event == AgyHookEventKind::PreInvocation
                        && ev.top_level_conversation_id()
                            == Some(conv_ref.provider_conversation_id.as_str())
                        && ev.last_user_input.as_deref().map(str::trim) == Some(prompt.trim())
                });
                if matched {
                    return PtyReadbackConfirmation::Confirmed {
                        conversation_ref: conv_ref,
                        native_turn_ref: None,
                    };
                }
            }

            return PtyReadbackConfirmation::Pending;
        }

        // Unbound fresh managed PTY: confirm strictly via a post-baseline
        // instance-fenced `PreInvocation` hook event with authoritative
        // `rootConversationId` and matching `lastUserInput`.
        let (Some(scope), Some(hook_path)) = (self.scope.as_ref(), self.hook_log_path.as_deref())
        else {
            return PtyReadbackConfirmation::Unconfirmed;
        };
        let events =
            read_hook_events_from_file(hook_path, &target.runtime_ref.session_instance_id, 64);
        let slice = events.get(skip_events..).unwrap_or(&[]);
        let matched = slice.iter().rev().find_map(|ev| {
            if ev.session_instance_id != target.runtime_ref.session_instance_id
                || ev.is_subagent_event()
                || !self.hook_matches_owner(ev)
                || ev.event != AgyHookEventKind::PreInvocation
                || ev.last_user_input.as_deref().map(str::trim) != Some(prompt.trim())
            {
                return None;
            }
            let conv_id = ev.top_level_conversation_id()?;
            is_full_conversation_id(conv_id).then(|| ConversationRef {
                scope: scope.clone(),
                provider_conversation_id: conv_id.to_string(),
            })
        });
        match matched {
            Some(conversation_ref) => PtyReadbackConfirmation::Confirmed {
                conversation_ref,
                native_turn_ref: None,
            },
            None => PtyReadbackConfirmation::Pending,
        }
    }

    async fn sleep(&self, duration: Duration) {
        tokio::time::sleep(duration).await;
    }
}

/// First-class interactive PTY adapter driver for AGY (`managed_pty` / `observed_pty`).
pub struct AgyPtyDriver {
    inner: InteractivePtyDriver,
}

impl AgyPtyDriver {
    pub fn new(
        transport: Arc<dyn PtyTransport>,
        readback: Option<Arc<AgyTranscriptReadbackVerifier>>,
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
            Arc::new(AgyScreenClassifier),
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
            Some(id) => {
                if !is_full_conversation_id(id) {
                    return Err(Refusal::InvalidArgument);
                }
                format!("/resume {id}")
            }
            None => "/clear".to_string(),
        };
        self.inner
            .switch_conversation(target, &command, take_control)
            .await
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::Mutex;

    use super::*;
    use nession_coding_agent::{ConversationRef, HistoryScope, RuntimeRef, SessionRef};
    use nession_protocol::contracts::session::v1::{SessionInputAction, SessionInputDelivery};

    #[test]
    fn launch_spec_emits_no_server_inline_settings_and_optional_conversation() {
        let args = AgyPtyLaunchSpec::build_args(Path::new("/repo/app"), None).unwrap();
        assert_eq!(args[0], "--no-server");
        assert_eq!(args[1], "--settings");
        assert!(!args
            .iter()
            .any(|a| a.contains("dangerously-skip-permissions")));
        assert!(!args.iter().any(|a| a == "--mode"));
        let parsed: serde_json::Value = serde_json::from_str(&args[2]).unwrap();
        assert_eq!(parsed["altScreenMode"], "never");
        assert!(parsed.get("trustedWorkspaces").is_none());

        let conv = "11111111-2222-3333-4444-555555555555";
        let resume = AgyPtyLaunchSpec::build_args(Path::new("/repo/app"), Some(conv)).unwrap();
        assert_eq!(&resume[3..], ["--conversation", conv]);
        assert_eq!(
            AgyPtyLaunchSpec::build_args(Path::new("relative"), None),
            Err(Refusal::InvalidArgument)
        );
    }

    #[test]
    fn classifies_agy_1_6_4_startup_permission_overlay_ready_and_dirty_screens() {
        let c = AgyScreenClassifier;
        assert_eq!(
            c.classify(b"Welcome to the Antigravity CLI. You are currently not signed in.\nSelect login method:\n> 1. Continue with Google"),
            PtyScreenState::Waiting {
                reason: "startup_authentication".into(),
                recovery_hint: RecoveryHint::ResolveStartupPrompt,
            }
        );
        assert_eq!(
            c.classify(b"Do you trust this workspace?\nTrust"),
            PtyScreenState::Waiting {
                reason: "startup_trust".into(),
                recovery_hint: RecoveryHint::ResolveStartupPrompt,
            }
        );
        assert_eq!(
            c.classify(b"Trust folder /tmp/work?\nTrust directory"),
            PtyScreenState::Waiting {
                reason: "startup_trust".into(),
                recovery_hint: RecoveryHint::ResolveStartupPrompt,
            }
        );
        assert_eq!(
            c.classify(b"[1] allow once  [2] deny"),
            PtyScreenState::Waiting {
                reason: "permission_required".into(),
                recovery_hint: RecoveryHint::ResolvePermission,
            }
        );
        assert_eq!(
            c.classify(b"Agent View  Needs you  \xe2\x97\x8f server"),
            PtyScreenState::Waiting {
                reason: "agent_view_overlay".into(),
                recovery_hint: RecoveryHint::None,
            }
        );
        assert_eq!(
            c.classify(b"Thinking\xe2\x80\xa6  Esc to cancel"),
            PtyScreenState::Busy
        );
        assert_eq!(c.classify(b"\x1b[32m>\x1b[0m \n"), PtyScreenState::Ready);
        assert_eq!(
            c.classify(b"> unfinished draft"),
            PtyScreenState::Dirty {
                evidence: "unsubmitted_prompt_text".into()
            }
        );
        assert_eq!(c.classify(b"loading..."), PtyScreenState::NotRecognized);
    }

    #[tokio::test]
    async fn agy_pty_verifier_confirms_unbound_initial_prompt_only_after_baseline_hook() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("antigravity-cli");
        fs::create_dir_all(&root).unwrap();
        let hook_log = dir.path().join("hooks.jsonl");
        let conv_id = "11111111-2222-3333-4444-555555555555";
        let scope = HistoryScope {
            agent_id: "agent-1".into(),
            provider_id: "agy".into(),
            storage_scope_id: "scope-1".into(),
        };
        let target = GuardedRuntime {
            runtime_ref: RuntimeRef {
                target: SessionRef {
                    agent_id: "agent-1".into(),
                    session: "work".into(),
                },
                session_instance_id: "inst-1".into(),
                runtime_instance_id: "rt-1".into(),
                provider_id: "agy".into(),
            },
            expected_conversation_ref: None,
        };

        // Pre-existing identical prompt before baseline must NOT confirm!
        fs::write(
            &hook_log,
            format!(
                "{{\"event\":\"PreInvocation\",\"session_instance_id\":\"inst-1\",\"rootConversationId\":\"{conv_id}\",\"lastUserInput\":\"hello\",\"pid\":4242,\"process_start_time_ms\":1000}}\n"
            ),
        )
        .unwrap();

        let verifier = AgyTranscriptReadbackVerifier::new(root, Some(hook_log.clone()))
            .with_scope(scope.clone())
            .with_owned_process(4242, Some(1000));
        let baseline = verifier.capture_baseline(&target).await.unwrap();
        assert_eq!(
            verifier
                .confirm_submission(&target, &baseline, "hello")
                .await,
            PtyReadbackConfirmation::Pending
        );

        // Append matching post-baseline event -> confirms authoritative ConversationRef!
        let mut content = fs::read_to_string(&hook_log).unwrap();
        content.push_str(&format!(
            "{{\"event\":\"PreInvocation\",\"session_instance_id\":\"inst-1\",\"rootConversationId\":\"{conv_id}\",\"lastUserInput\":\"hello\",\"pid\":4242,\"process_start_time_ms\":1000}}\n"
        ));
        fs::write(&hook_log, content).unwrap();
        assert_eq!(
            verifier
                .confirm_submission(&target, &baseline, "hello")
                .await,
            PtyReadbackConfirmation::Confirmed {
                conversation_ref: ConversationRef {
                    scope,
                    provider_conversation_id: conv_id.into(),
                },
                native_turn_ref: None,
            }
        );
    }

    #[tokio::test]
    async fn agy_pty_driver_upgrades_submit_on_transcript_readback() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("antigravity-cli");
        let conv_id = "11111111-2222-3333-4444-555555555555";
        let logs = root
            .join("brain")
            .join(conv_id)
            .join(".system_generated/logs");
        fs::create_dir_all(&logs).unwrap();
        let transcript = logs.join("transcript.jsonl");
        fs::write(
            &transcript,
            "{\"step_index\":0,\"source\":\"USER_EXPLICIT\",\"type\":\"USER_INPUT\",\"content\":\"old prompt\"}\n",
        )
        .unwrap();

        struct AppendingTransport {
            transcript: PathBuf,
            wrote: Mutex<bool>,
        }
        #[async_trait]
        impl PtyTransport for AppendingTransport {
            async fn capture_screen(&self, _: &GuardedRuntime, _: u32) -> Result<Vec<u8>, Refusal> {
                Ok(b"> \n".to_vec())
            }
            async fn write_actions(
                &self,
                _: &GuardedRuntime,
                actions: Vec<SessionInputAction>,
                _: bool,
            ) -> SessionInputDelivery {
                *self.wrote.lock().unwrap() = true;
                if let Some(SessionInputAction::Text { text }) = actions.first() {
                    let mut existing = fs::read_to_string(&self.transcript).unwrap();
                    existing.push_str(&format!(
                        "{{\"step_index\":1,\"source\":\"USER_EXPLICIT\",\"type\":\"USER_INPUT\",\"content\":\"{text}\"}}\n"
                    ));
                    fs::write(&self.transcript, existing).unwrap();
                }
                SessionInputDelivery::Applied
            }
            async fn shell_retained_after_exit(&self, _: &GuardedRuntime) -> bool {
                true
            }
        }

        let conv_ref = ConversationRef {
            scope: HistoryScope {
                agent_id: "agent-1".into(),
                provider_id: "agy".into(),
                storage_scope_id: "scope-1".into(),
            },
            provider_conversation_id: conv_id.into(),
        };
        let target = GuardedRuntime {
            runtime_ref: RuntimeRef {
                target: SessionRef {
                    agent_id: "agent-1".into(),
                    session: "work".into(),
                },
                session_instance_id: "inst-1".into(),
                runtime_instance_id: "rt-1".into(),
                provider_id: "agy".into(),
            },
            expected_conversation_ref: Some(conv_ref.clone()),
        };

        let driver = AgyPtyDriver::new(
            Arc::new(AppendingTransport {
                transcript,
                wrote: Mutex::new(false),
            }),
            Some(Arc::new(AgyTranscriptReadbackVerifier::new(root, None))),
            RuntimeControlTransport::ManagedPty,
        )
        .unwrap()
        .with_readback_window(2, Duration::ZERO);

        assert_eq!(
            driver.submit(&target, "new exact prompt", false).await,
            SubmitOutcome::Accepted {
                conversation_ref: conv_ref,
                native_turn_ref: Some("step:1".into()),
            }
        );
    }
}
