//! Contract tests for AGY Managed PTY default transport, explicit ACP
//! selection, guarded initial unbound submit, negative zero-write fences,
//! restart reattach, mutual exclusion, and manual observation-only (#5754).

#![cfg(unix)]

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use nession_agy::binding::AgyHookEvidence;
use nession_agy::conversations::ParsedConversationList;
use nession_agy::process::ObservedAgyProcess;
use nession_agy::provider::{
    agy_runtime_reference, AgyHandshakeTimeouts, AgyHost, AgyLaunchContext, AgyObservedProcess,
    AgyObservedSession, AgyOwnedPtyIdentity, AgyProvider, AgySpawnedPty, AGY_PROVIDER_ID,
};
use nession_agy::restart_state::AgyManagedRestartRecord;
use nession_coding_agent::{
    Binding, CancelTarget, CodingAgentService, ConversationRef, Discovery, EnterMode, EnterOutcome,
    EnterTarget, ExitOutcome, GuardedRuntime, HistoryScope, HistoryScopeResolver, HistorySelector,
    MutationAuthority, Provider, RecoveryHint, Refusal, RuntimeActivity, RuntimeControlMode,
    RuntimeControlTransport, SessionRef, SubmitOutcome,
};
use nession_protocol::contracts::session::v1::{SessionInputAction, SessionInputDelivery};
use tokio::sync::Mutex;

const CONV_A: &str = "aaaaaaaa-1111-4111-8111-111111111111";
const CONV_MISSING: &str = "cccccccc-3333-4333-8333-333333333333";

struct FakePtyHostState {
    root: PathBuf,
    cwd: PathBuf,
    hook_log: PathBuf,
    session_instance_id: String,
    screen_bytes: Vec<u8>,
    next_delivery: SessionInputDelivery,
    writes: Vec<Vec<SessionInputAction>>,
    pastes: Vec<(
        String,
        Vec<nession_protocol::contracts::session::v1::SessionInputKey>,
        bool,
    )>,
    spawned_args: Vec<Vec<String>>,
    processes: Vec<AgyObservedProcess>,
    hook_events: Vec<AgyHookEvidence>,
    restart_records: HashMap<(String, String), AgyManagedRestartRecord>,
    marker_owner: Option<AgyOwnedPtyIdentity>,
    closed_windows: Vec<String>,
    shell_retained: bool,
    scope_revoked: bool,
    competing_tui: bool,
    last_pid: u32,
    clear_screen_on_permission_key: bool,
}

struct FakePtyHost {
    state: Mutex<FakePtyHostState>,
}

impl FakePtyHost {
    fn new(root: PathBuf, cwd: PathBuf, hook_log: PathBuf) -> Self {
        Self {
            state: Mutex::new(FakePtyHostState {
                root,
                cwd,
                hook_log,
                session_instance_id: "inst-1".into(),
                screen_bytes: b"> \n".to_vec(),
                next_delivery: SessionInputDelivery::Applied,
                writes: Vec::new(),
                pastes: Vec::new(),
                spawned_args: Vec::new(),
                processes: Vec::new(),
                hook_events: Vec::new(),
                restart_records: HashMap::new(),
                marker_owner: None,
                closed_windows: Vec::new(),
                shell_retained: true,
                scope_revoked: false,
                competing_tui: false,
                last_pid: 9000,
                clear_screen_on_permission_key: false,
            }),
        }
    }

    fn scope() -> HistoryScope {
        HistoryScope {
            agent_id: "agent-1".into(),
            provider_id: AGY_PROVIDER_ID.into(),
            storage_scope_id: "scope-agy-1".into(),
        }
    }
}

#[async_trait]
impl HistoryScopeResolver for FakePtyHost {
    async fn resolve(
        &self,
        agent_id: &str,
        provider_id: &str,
        selector: HistorySelector<'_>,
    ) -> Result<HistoryScope, Refusal> {
        let st = self.state.lock().await;
        if st.scope_revoked {
            return Err(Refusal::Forbidden);
        }
        if agent_id != "agent-1" || provider_id != AGY_PROVIDER_ID {
            return Err(Refusal::Forbidden);
        }
        match selector {
            HistorySelector::Explicit(id) if id != "scope-agy-1" => Err(Refusal::Forbidden),
            _ => Ok(Self::scope()),
        }
    }
}

#[async_trait]
impl AgyHost for FakePtyHost {
    async fn discover(&self, _session: &SessionRef) -> Result<AgyObservedSession, Refusal> {
        let st = self.state.lock().await;
        let scope = (!st.scope_revoked).then(Self::scope);
        let root = (!st.scope_revoked).then(|| st.root.clone());
        let mut hook_events = nession_agy::binding::read_hook_events_from_file(
            &st.hook_log,
            &st.session_instance_id,
            64,
        );
        hook_events.extend(st.hook_events.clone());
        Ok(AgyObservedSession {
            session_instance_id: st.session_instance_id.clone(),
            inventory_complete: true,
            processes: st.processes.clone(),
            hook_events,
            authorized_app_data_root: root,
            scope,
            shared_server_pid: None,
            hook_env_present: true,
            plugin_installed: true,
            process_descendants: Default::default(),
        })
    }

    async fn launch_context(&self, target: &EnterTarget) -> Result<AgyLaunchContext, Refusal> {
        let st = self.state.lock().await;
        if st.scope_revoked {
            return Err(Refusal::Forbidden);
        }
        Ok(AgyLaunchContext {
            session: target.session.clone(),
            instance_id: target.expected_session_instance_id.clone(),
            native_session_id: "$1".into(),
            cwd: st.cwd.clone(),
            binary: PathBuf::from("/usr/bin/agy"),
            app_data_root: st.root.clone(),
            scope: Self::scope(),
            env: vec![],
            acp_extra_args: vec![],
        })
    }

    async fn history_root(&self, scope: &HistoryScope) -> Result<PathBuf, Refusal> {
        let st = self.state.lock().await;
        if st.scope_revoked || *scope != Self::scope() {
            return Err(Refusal::Forbidden);
        }
        Ok(st.root.clone())
    }

    async fn has_competing_tui(
        &self,
        _target_session: &SessionRef,
        _scope: &HistoryScope,
        _target_conversation_id: Option<&str>,
        _strict_unbound_fence: bool,
    ) -> Result<bool, Refusal> {
        Ok(self.state.lock().await.competing_tui)
    }

    async fn has_competing_tui_excluding(
        &self,
        _target_session: &SessionRef,
        _scope: &HistoryScope,
        _target_conversation_id: Option<&str>,
        _strict_unbound_fence: bool,
        exclude_owned: Option<&AgyOwnedPtyIdentity>,
    ) -> Result<bool, Refusal> {
        let st = self.state.lock().await;
        if st.competing_tui {
            return Ok(true);
        }
        let has_unowned = st.processes.iter().any(|p| {
            !exclude_owned.is_some_and(|owned| {
                p.pane_id == owned.pane_id && p.process.pid == owned.pid && p.start == owned.start
            })
        });
        Ok(has_unowned)
    }

    async fn spawn_pty_window(
        &self,
        ctx: &AgyLaunchContext,
        args: Vec<String>,
    ) -> Result<AgySpawnedPty, Refusal> {
        let mut st = self.state.lock().await;
        st.last_pid += 1;
        let pid = st.last_pid;
        let start = (1000, 0);
        let owned = AgyOwnedPtyIdentity {
            window_id: format!("@{pid}"),
            pane_id: format!("%{pid}"),
            pid,
            start,
        };
        let runtime_ref =
            agy_runtime_reference(&ctx.session, &ctx.instance_id, &owned.pane_id, pid, start);
        st.spawned_args.push(args);
        st.marker_owner = Some(owned.clone());
        st.processes.push(AgyObservedProcess {
            process: ObservedAgyProcess {
                pid,
                ppid: Some(1),
                start_time_ms: Some(owned.start_time_ms()),
                command_name: "agy".into(),
                os_user: None,
                cwd: None,
                is_foreground: true,
            },
            pane_id: owned.pane_id.clone(),
            window_id: owned.window_id.clone(),
            start,
            runtime_ref: runtime_ref.clone(),
        });
        Ok(AgySpawnedPty {
            owned,
            runtime_ref,
            hook_log_path: Some(st.hook_log.clone()),
        })
    }

    async fn verify_pty_owner(
        &self,
        _session: &SessionRef,
        _instance_id: &str,
        owned: &AgyOwnedPtyIdentity,
    ) -> Result<bool, Refusal> {
        let st = self.state.lock().await;
        Ok(st.marker_owner.as_ref() == Some(owned))
    }

    async fn close_owned_pty_window(
        &self,
        _session: &SessionRef,
        _instance_id: &str,
        owned: &AgyOwnedPtyIdentity,
    ) -> Result<bool, Refusal> {
        let mut st = self.state.lock().await;
        if st.marker_owner.as_ref() != Some(owned) {
            return Err(Refusal::Conflict);
        }
        st.closed_windows.push(owned.window_id.clone());
        st.processes.retain(|p| p.process.pid != owned.pid);
        st.marker_owner = None;
        Ok(true)
    }

    async fn clear_pty_owner_marker(
        &self,
        _session: &SessionRef,
        _instance_id: &str,
        expected_window_id: &str,
    ) {
        let mut st = self.state.lock().await;
        if st
            .marker_owner
            .as_ref()
            .is_some_and(|m| m.window_id == expected_window_id)
        {
            st.marker_owner = None;
        }
    }

    async fn capture_pty_pane(
        &self,
        _session: &SessionRef,
        _instance_id: &str,
        owned: &AgyOwnedPtyIdentity,
        _lines: u32,
    ) -> Result<Vec<u8>, Refusal> {
        let st = self.state.lock().await;
        if st.marker_owner.as_ref() != Some(owned) {
            return Err(Refusal::Conflict);
        }
        Ok(st.screen_bytes.clone())
    }

    async fn write_pty_actions(
        &self,
        _target: &GuardedRuntime,
        owned: &AgyOwnedPtyIdentity,
        actions: Vec<SessionInputAction>,
        take_control: bool,
    ) -> SessionInputDelivery {
        assert!(!take_control, "managed PTY adapter must never steal lease");
        let mut st = self.state.lock().await;
        if st.marker_owner.as_ref() != Some(owned) {
            return SessionInputDelivery::Refused;
        }
        let delivery = st.next_delivery;
        if delivery == SessionInputDelivery::Refused {
            return delivery;
        }
        st.writes.push(actions.clone());
        if let Some(SessionInputAction::Text { text }) = actions.first() {
            if text == "/exit" {
                st.processes.retain(|p| p.process.pid != owned.pid);
            } else if st.clear_screen_on_permission_key
                && matches!(text.as_str(), "1" | "2" | "3")
                && delivery == SessionInputDelivery::Applied
            {
                st.screen_bytes = b"> \n".to_vec();
            } else if delivery == SessionInputDelivery::Applied {
                let mut content = fs::read_to_string(&st.hook_log).unwrap_or_default();
                if let Ok(encoded) = serde_json::to_string(text) {
                    content.push_str(&format!(
                        "{{\"event\":\"PreInvocation\",\"session_instance_id\":\"{}\",\"rootConversationId\":\"{CONV_A}\",\"lastUserInput\":{encoded},\"pid\":{},\"process_start_time_ms\":{}}}\n",
                        st.session_instance_id,
                        owned.pid,
                        owned.start_time_ms(),
                    ));
                    let _ = fs::write(&st.hook_log, content);
                }
            }
        }
        delivery
    }

    async fn write_pty_bracketed_paste_and_keys(
        &self,
        _target: &GuardedRuntime,
        owned: &AgyOwnedPtyIdentity,
        normalized_text: String,
        submit_keys: Vec<nession_protocol::contracts::session::v1::SessionInputKey>,
        take_control: bool,
    ) -> SessionInputDelivery {
        assert!(!take_control, "managed PTY adapter must never steal lease");
        let mut st = self.state.lock().await;
        if st.marker_owner.as_ref() != Some(owned) {
            return SessionInputDelivery::Refused;
        }
        let delivery = st.next_delivery;
        if delivery == SessionInputDelivery::Refused {
            return delivery;
        }
        st.pastes
            .push((normalized_text.clone(), submit_keys, take_control));
        if delivery == SessionInputDelivery::Applied {
            // Write both PreInvocation hook event and transcript record so
            // binding AND conversation readback verify the exact multiline text.
            let mut content = fs::read_to_string(&st.hook_log).unwrap_or_default();
            if let Ok(encoded) = serde_json::to_string(&normalized_text) {
                content.push_str(&format!(
                    "{{\"event\":\"PreInvocation\",\"session_instance_id\":\"{}\",\"rootConversationId\":\"{CONV_A}\",\"lastUserInput\":{encoded},\"pid\":{},\"process_start_time_ms\":{}}}\n",
                    st.session_instance_id,
                    owned.pid,
                    owned.start_time_ms(),
                ));
                let _ = fs::write(&st.hook_log, content);

                let logs = st
                    .root
                    .join("brain")
                    .join(CONV_A)
                    .join(".system_generated/logs");
                let _ = fs::create_dir_all(&logs);
                let transcript = logs.join("transcript.jsonl");
                let mut existing = fs::read_to_string(&transcript).unwrap_or_default();
                let next_step = existing.lines().count();
                existing.push_str(&format!(
                    "{{\"step_index\":{next_step},\"source\":\"USER_EXPLICIT\",\"type\":\"USER_INPUT\",\"content\":{encoded}}}\n"
                ));
                let _ = fs::write(&transcript, existing);
            }
        }
        delivery
    }

    async fn pty_shell_retained(&self, _target: &GuardedRuntime, _owned_window_id: &str) -> bool {
        self.state.lock().await.shell_retained
    }

    async fn load_restart_record(
        &self,
        session: &SessionRef,
        session_instance_id: &str,
    ) -> Option<AgyManagedRestartRecord> {
        self.state
            .lock()
            .await
            .restart_records
            .get(&(session.session.clone(), session_instance_id.to_string()))
            .cloned()
    }

    async fn save_restart_record(&self, record: &AgyManagedRestartRecord) {
        self.state.lock().await.restart_records.insert(
            (
                record.session.session.clone(),
                record.session_instance_id.clone(),
            ),
            record.clone(),
        );
    }

    async fn clear_restart_record(&self, session: &SessionRef, session_instance_id: &str) {
        self.state
            .lock()
            .await
            .restart_records
            .remove(&(session.session.clone(), session_instance_id.to_string()));
    }

    async fn session_hook_log_path(
        &self,
        _session: &SessionRef,
        _session_instance_id: &str,
    ) -> Option<PathBuf> {
        Some(self.state.lock().await.hook_log.clone())
    }

    async fn cli_list_conversations(
        &self,
        _scope: &HistoryScope,
    ) -> Option<ParsedConversationList> {
        None
    }
}

fn write_transcript(root: &Path, conv_id: &str, lines: &[&str]) {
    let dir = root
        .join("brain")
        .join(conv_id)
        .join(".system_generated/logs");
    let mk = fs::create_dir_all(&dir);
    assert!(mk.is_ok(), "create transcript dir: {mk:?}");
    let wr = fs::write(
        dir.join("transcript.jsonl"),
        format!("{}\n", lines.join("\n")),
    );
    assert!(wr.is_ok(), "write transcript: {wr:?}");
}

fn test_timeouts() -> AgyHandshakeTimeouts {
    AgyHandshakeTimeouts {
        pty_boot_wait: Duration::from_millis(500),
        pty_boot_poll_interval: Duration::from_millis(20),
        ..AgyHandshakeTimeouts::default()
    }
}

#[tokio::test]
async fn sc01_sc02_default_enter_launches_managed_pty_no_autotrust_and_unbound_initial_submit_confirms(
) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("antigravity-cli");
    let cwd = dir.path().join("work");
    let hook_log = dir.path().join("hooks.jsonl");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&cwd).unwrap();
    fs::write(&hook_log, "").unwrap();

    let host = Arc::new(FakePtyHost::new(root.clone(), cwd, hook_log));
    let provider = Arc::new(AgyProvider::with_timeouts(host.clone(), test_timeouts()));
    let service =
        CodingAgentService::new("agent-1", vec![provider as Arc<dyn Provider>], host.clone())
            .unwrap();

    let session = SessionRef {
        agent_id: "agent-1".into(),
        session: "pty-dev".into(),
    };
    let auth = MutationAuthority {
        caller: "agent-1",
        session: &session,
        instance: "inst-1",
    };

    // 1. Unsupported explicit transport refuses cleanly without fallback.
    let bad = service
        .enter(
            &auth,
            &EnterTarget {
                session: session.clone(),
                expected_session_instance_id: "inst-1".into(),
                provider_id: AGY_PROVIDER_ID.into(),
                mode: EnterMode::New,
                control_transport: Some(RuntimeControlTransport::NativeStreamJson),
            },
            "req-bad-transport",
        )
        .await;
    assert_eq!(bad, Err(Refusal::Unsupported));
    assert!(host.state.lock().await.spawned_args.is_empty());

    // 2. Missing resume conversation refuses before spawn (never creates new).
    let missing = service
        .enter(
            &auth,
            &EnterTarget {
                session: session.clone(),
                expected_session_instance_id: "inst-1".into(),
                provider_id: AGY_PROVIDER_ID.into(),
                mode: EnterMode::Resume {
                    conversation_ref: ConversationRef {
                        scope: FakePtyHost::scope(),
                        provider_conversation_id: CONV_MISSING.into(),
                    },
                },
                control_transport: None,
            },
            "req-missing-resume",
        )
        .await;
    assert_eq!(missing, Err(Refusal::NotFound));
    assert!(host.state.lock().await.spawned_args.is_empty());

    // 3. Default enter (control_transport = None) launches managed_pty without trustedWorkspaces.
    let entered = service
        .enter(
            &auth,
            &EnterTarget {
                session: session.clone(),
                expected_session_instance_id: "inst-1".into(),
                provider_id: AGY_PROVIDER_ID.into(),
                mode: EnterMode::New,
                control_transport: None,
            },
            "req-enter-pty",
        )
        .await
        .unwrap();
    let runtime_ref = match entered {
        EnterOutcome::Entered {
            runtime_ref,
            conversation_ref: None,
        } => *runtime_ref,
        other => panic!("expected Entered unbound managed PTY, got {other:?}"),
    };
    {
        let st = host.state.lock().await;
        assert_eq!(st.spawned_args.len(), 1);
        let args = &st.spawned_args[0];
        assert_eq!(args[0], "--no-server");
        assert!(!args.join(" ").contains("trustedWorkspaces"));
        assert!(!args.join(" ").contains("dangerously-skip-permissions"));
    }

    // Status reports ManagedPty / NativeManaged / Unbound pre_first_turn.
    let status = service
        .status(&session, Some(AGY_PROVIDER_ID))
        .await
        .unwrap();
    match &status[0].1 {
        Discovery::Present { observation } => {
            assert_eq!(
                observation.control_mode,
                Some(RuntimeControlMode::NativeManaged)
            );
            assert_eq!(
                observation.control_transport,
                Some(RuntimeControlTransport::ManagedPty)
            );
            assert_eq!(observation.binding, Binding::Unbound);
            assert_eq!(observation.activity, RuntimeActivity::Idle);
        }
        other => panic!("expected Present, got {other:?}"),
    }

    // 4. Negative zero-write checks: dirty, permission waiting, unknown, and lease-held.
    let unbound_guard = GuardedRuntime {
        runtime_ref: runtime_ref.clone(),
        expected_conversation_ref: None,
    };
    for (idx, (screen, delivery)) in [
        (b"> draft text".as_slice(), SessionInputDelivery::Applied),
        (
            b"[1] allow once  [2] deny".as_slice(),
            SessionInputDelivery::Applied,
        ),
        (
            b"unrecognized banner".as_slice(),
            SessionInputDelivery::Applied,
        ),
        (b"> \n".as_slice(), SessionInputDelivery::Refused),
    ]
    .into_iter()
    .enumerate()
    {
        {
            let mut st = host.state.lock().await;
            st.screen_bytes = screen.to_vec();
            st.next_delivery = delivery;
        }
        let res = service
            .submit(
                &auth,
                &unbound_guard,
                &format!("req-neg-{idx}"),
                "should not send",
            )
            .await;
        assert!(res.is_err(), "expected refusal for case {idx}, got {res:?}");
    }
    assert!(host.state.lock().await.writes.is_empty());

    // 5. Valid initial unbound submit confirms authoritative rootConversationId via hook.
    {
        let mut st = host.state.lock().await;
        st.screen_bytes = b"> \n".to_vec();
        st.next_delivery = SessionInputDelivery::Applied;
    }
    let sub = service
        .submit(&auth, &unbound_guard, "req-first-turn", "hello managed pty")
        .await
        .unwrap();
    let expected_conv = ConversationRef {
        scope: FakePtyHost::scope(),
        provider_conversation_id: CONV_A.into(),
    };
    assert_eq!(
        sub,
        SubmitOutcome::Accepted {
            conversation_ref: expected_conv.clone(),
            native_turn_ref: None,
        }
    );

    // 6. Safe exit preserves shell and clears restart record.
    let bound_guard = GuardedRuntime {
        runtime_ref: runtime_ref.clone(),
        expected_conversation_ref: Some(expected_conv),
    };
    assert_eq!(
        service.exit(&auth, &bound_guard, "req-exit-1").await,
        Ok(ExitOutcome::Exited)
    );
    assert!(host.state.lock().await.restart_records.is_empty());
}

#[tokio::test]
async fn sc03_sc04_restart_reattach_manual_tui_unsupported_and_post_exit_history() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("antigravity-cli");
    let cwd = dir.path().join("work");
    let hook_log = dir.path().join("hooks.jsonl");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&cwd).unwrap();
    fs::write(&hook_log, "").unwrap();
    write_transcript(
        &root,
        CONV_A,
        &[
            r#"{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","content":"saved turn"}"#,
        ],
    );

    let host = Arc::new(FakePtyHost::new(root.clone(), cwd, hook_log));
    let session = SessionRef {
        agent_id: "agent-1".into(),
        session: "pty-restart".into(),
    };
    let auth = MutationAuthority {
        caller: "agent-1",
        session: &session,
        instance: "inst-1",
    };

    // Launch via provider1, then drop provider1 (simulating Agent restart).
    let rt_ref = {
        let p1 = Arc::new(AgyProvider::with_timeouts(host.clone(), test_timeouts()));
        let svc1 = CodingAgentService::new("agent-1", vec![p1 as Arc<dyn Provider>], host.clone())
            .unwrap();
        match svc1
            .enter(
                &auth,
                &EnterTarget {
                    session: session.clone(),
                    expected_session_instance_id: "inst-1".into(),
                    provider_id: AGY_PROVIDER_ID.into(),
                    mode: EnterMode::New,
                    control_transport: Some(RuntimeControlTransport::ManagedPty),
                },
                "req-enter-1",
            )
            .await
            .unwrap()
        {
            EnterOutcome::Entered { runtime_ref, .. } => *runtime_ref,
            other => panic!("unexpected enter outcome: {other:?}"),
        }
    };

    // Provider2 with valid ownership marker -> reattaches as NativeManaged / ManagedPty!
    let p2 = Arc::new(AgyProvider::with_timeouts(host.clone(), test_timeouts()));
    let svc2 =
        CodingAgentService::new("agent-1", vec![p2 as Arc<dyn Provider>], host.clone()).unwrap();
    let st2 = svc2.status(&session, Some(AGY_PROVIDER_ID)).await.unwrap();
    match &st2[0].1 {
        Discovery::Present { observation } => {
            assert_eq!(observation.runtime_ref, rt_ref);
            assert_eq!(
                observation.control_mode,
                Some(RuntimeControlMode::NativeManaged)
            );
            assert_eq!(
                observation.control_transport,
                Some(RuntimeControlTransport::ManagedPty)
            );
        }
        other => panic!("expected reattached Present, got {other:?}"),
    }

    // Provider3 with broken ownership marker -> stays ObservationOnly and refuses mutations!
    host.state.lock().await.marker_owner = None;
    let p3 = Arc::new(AgyProvider::with_timeouts(host.clone(), test_timeouts()));
    let svc3 =
        CodingAgentService::new("agent-1", vec![p3 as Arc<dyn Provider>], host.clone()).unwrap();
    let st3 = svc3.status(&session, Some(AGY_PROVIDER_ID)).await.unwrap();
    match &st3[0].1 {
        Discovery::Present { observation } => {
            assert_eq!(
                observation.control_mode,
                Some(RuntimeControlMode::ObservationOnly)
            );
        }
        other => panic!("expected observation-only Present, got {other:?}"),
    }
    let guard = GuardedRuntime {
        runtime_ref: rt_ref,
        expected_conversation_ref: None,
    };
    assert_eq!(
        svc3.submit(&auth, &guard, "req-manual-sub", "nope").await,
        Err(Refusal::Unsupported)
    );
    assert_eq!(
        svc3.cancel(
            &auth,
            &CancelTarget {
                target: guard.clone(),
                expected_native_turn_ref: None,
            },
            "req-manual-cancel",
        )
        .await,
        Err(Refusal::Unsupported)
    );
    assert_eq!(
        svc3.exit(&auth, &guard, "req-manual-exit").await,
        Err(Refusal::Unsupported)
    );

    // History reads remain available even after runtime is gone.
    host.state.lock().await.processes.clear();
    let page = svc3
        .messages(&nession_coding_agent::MessageQuery {
            conversation_ref: ConversationRef {
                scope: FakePtyHost::scope(),
                provider_conversation_id: CONV_A.into(),
            },
            cursor: None,
            limit: Some(10),
        })
        .await
        .unwrap();
    assert_eq!(page.items.len(), 1);
}

#[tokio::test]
async fn sc02_indeterminate_partial_write_never_blind_replays_and_blocks_new_keys() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("antigravity-cli");
    let cwd = dir.path().join("work");
    let hook_log = dir.path().join("hooks.jsonl");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&cwd).unwrap();
    fs::write(&hook_log, "").unwrap();

    let host = Arc::new(FakePtyHost::new(root, cwd, hook_log));
    let provider = Arc::new(AgyProvider::with_timeouts(host.clone(), test_timeouts()));
    let service =
        CodingAgentService::new("agent-1", vec![provider as Arc<dyn Provider>], host.clone())
            .unwrap();

    let session = SessionRef {
        agent_id: "agent-1".into(),
        session: "pty-indet".into(),
    };
    let auth = MutationAuthority {
        caller: "agent-1",
        session: &session,
        instance: "inst-1",
    };

    let rt_ref = match service
        .enter(
            &auth,
            &EnterTarget {
                session: session.clone(),
                expected_session_instance_id: "inst-1".into(),
                provider_id: AGY_PROVIDER_ID.into(),
                mode: EnterMode::New,
                control_transport: None,
            },
            "req-enter-indet",
        )
        .await
        .unwrap()
    {
        EnterOutcome::Entered { runtime_ref, .. } => *runtime_ref,
        other => panic!("unexpected enter outcome: {other:?}"),
    };

    // Simulate startup trust screen -> Waiting / startup_trust / ResolveStartupPrompt.
    host.state.lock().await.screen_bytes = b"Do you trust this workspace?\nTrust".to_vec();
    match &service
        .status(&session, Some(AGY_PROVIDER_ID))
        .await
        .unwrap()[0]
        .1
    {
        Discovery::Present { observation } => {
            assert_eq!(observation.activity, RuntimeActivity::Waiting);
            assert_eq!(observation.waiting_reason.as_deref(), Some("startup_trust"));
            assert_eq!(
                observation.recovery_hint,
                Some(RecoveryHint::ResolveStartupPrompt)
            );
        }
        other => panic!("expected Waiting startup_trust, got {other:?}"),
    }

    // Back to clean ready composer, simulate Partial delivery -> Indeterminate.
    {
        let mut st = host.state.lock().await;
        st.screen_bytes = b"> \n".to_vec();
        st.next_delivery = SessionInputDelivery::Partial;
    }
    let guard = GuardedRuntime {
        runtime_ref: rt_ref,
        expected_conversation_ref: None,
    };
    let first = service
        .submit(&auth, &guard, "req-partial", "once only")
        .await
        .unwrap();
    assert_eq!(first, SubmitOutcome::Indeterminate);
    assert_eq!(host.state.lock().await.writes.len(), 1);

    // Same request ID replays Indeterminate without writing again!
    let replay = service
        .submit(&auth, &guard, "req-partial", "once only")
        .await
        .unwrap();
    assert_eq!(replay, SubmitOutcome::Indeterminate);
    assert_eq!(host.state.lock().await.writes.len(), 1);

    // Different payload with same request ID -> Conflict without writing!
    assert_eq!(
        service
            .submit(&auth, &guard, "req-partial", "different")
            .await,
        Err(Refusal::Conflict)
    );
    assert_eq!(host.state.lock().await.writes.len(), 1);
}

#[tokio::test]
async fn managed_pty_permission_workflow_registers_responds_and_enforces_fences() {
    use nession_protocol::contracts::coding_agent::{
        CodingAgentOperation, CodingAgentSessionRef, CommandEnvelope, PermissionOutcome,
        PermissionRespondRequestV1, PermissionsRequestV1,
    };

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("antigravity-cli");
    let cwd = dir.path().join("work");
    let hook_log = dir.path().join("hooks.jsonl");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&cwd).unwrap();
    fs::write(&hook_log, "").unwrap();

    let host = Arc::new(FakePtyHost::new(root, cwd, hook_log));
    let provider = Arc::new(AgyProvider::with_timeouts(host.clone(), test_timeouts()));
    let service =
        CodingAgentService::new("agent-1", vec![provider as Arc<dyn Provider>], host.clone())
            .unwrap();

    let session = SessionRef {
        agent_id: "agent-1".into(),
        session: "pty-perm".into(),
    };
    let auth = MutationAuthority {
        caller: "agent-1",
        session: &session,
        instance: "inst-1",
    };
    let wire_session = CodingAgentSessionRef {
        agent_id: "agent-1".into(),
        session: "pty-perm".into(),
        session_instance_id: Some("inst-1".into()),
    };

    let rt_ref = match service
        .enter(
            &auth,
            &EnterTarget {
                session: session.clone(),
                expected_session_instance_id: "inst-1".into(),
                provider_id: AGY_PROVIDER_ID.into(),
                mode: EnterMode::New,
                control_transport: None,
            },
            "req-enter-perm",
        )
        .await
        .unwrap()
    {
        EnterOutcome::Entered { runtime_ref, .. } => *runtime_ref,
        other => panic!("unexpected enter outcome: {other:?}"),
    };

    let _ = rt_ref;
    let perm_req = PermissionsRequestV1 {
        contract_version: 1,
        agent_id: "agent-1".into(),
        session_ref: wire_session.clone(),
        provider_id: Some(AGY_PROVIDER_ID.into()),
        runtime_generation: None,
        conversation_ref: None,
        include_resolved: true,
    };
    let make_env = |req_id: &str, perm_ref: &str, rev: Option<u64>| CommandEnvelope {
        request_id: req_id.into(),
        operation: CodingAgentOperation::PermissionRespond,
        session_ref: wire_session.clone(),
        expected_session_instance_id: "inst-1".into(),
        provider_id: nession_protocol::contracts::coding_agent::CodingAgentProviderId::Agy,
        expected_runtime_generation: Some(1),
        expected_conversation_ref: None,
        expected_turn_ref: None,
        expected_permission_ref: Some(perm_ref.into()),
        expected_revision: rev,
    };

    // 1. Startup auth/trust prompts stay distinct and produce ZERO permission requests.
    host.state.lock().await.screen_bytes = b"Do you trust this workspace?\nTrust".to_vec();
    let startup = service
        .permissions_v1(&perm_req, Some("inst-1"))
        .await
        .unwrap();
    assert!(startup.items.is_empty());

    // 2. Ambiguous prompt exposes read_only_fallback=true with empty choices and ZERO writes.
    host.state.lock().await.screen_bytes = b"Approve this action? (y/n)".to_vec();
    let ambig = service
        .permissions_v1(&perm_req, Some("inst-1"))
        .await
        .unwrap();
    assert_eq!(ambig.items.len(), 1);
    assert!(ambig.items[0].read_only_fallback);
    assert!(ambig.items[0].choices.is_empty());
    let ambig_resp = service
        .permission_respond_v1(
            &auth,
            &PermissionRespondRequestV1 {
                contract_version: 1,
                agent_id: "agent-1".into(),
                envelope: make_env(
                    "req-ambig",
                    &ambig.items[0].permission_ref,
                    Some(ambig.items[0].revision),
                ),
                permission_ref: ambig.items[0].permission_ref.clone(),
                choice_id: "allow_once".into(),
            },
        )
        .await
        .unwrap();
    assert!(ambig_resp.error.is_some());
    assert!(host.state.lock().await.writes.is_empty());

    // 3. Recognized prompt -> held lease refuses with ZERO writes.
    {
        let mut st = host.state.lock().await;
        st.screen_bytes = b"Run cargo test\n[1] allow once  [2] deny".to_vec();
        st.next_delivery = SessionInputDelivery::Refused;
        st.clear_screen_on_permission_key = true;
    }
    let rec = service
        .permissions_v1(&perm_req, Some("inst-1"))
        .await
        .unwrap();
    let pending_item = rec
        .items
        .iter()
        .find(|i| i.outcome == PermissionOutcome::Pending && !i.read_only_fallback)
        .expect("recognized pending permission");
    assert_eq!(pending_item.choices.len(), 2);

    let lease_resp = service
        .permission_respond_v1(
            &auth,
            &PermissionRespondRequestV1 {
                contract_version: 1,
                agent_id: "agent-1".into(),
                envelope: make_env(
                    "req-lease-held",
                    &pending_item.permission_ref,
                    Some(pending_item.revision),
                ),
                permission_ref: pending_item.permission_ref.clone(),
                choice_id: "allow_once".into(),
            },
        )
        .await
        .unwrap();
    assert!(lease_resp.error.is_some());
    assert!(host.state.lock().await.writes.is_empty());

    // 4. Fingerprint drift before reply refuses with ZERO writes.
    {
        let mut st = host.state.lock().await;
        st.next_delivery = SessionInputDelivery::Applied;
        st.screen_bytes = b"Run cargo clippy\n[1] allow once  [2] deny".to_vec();
    }
    let drift_resp = service
        .permission_respond_v1(
            &auth,
            &PermissionRespondRequestV1 {
                contract_version: 1,
                agent_id: "agent-1".into(),
                envelope: make_env(
                    "req-fp-drift",
                    &pending_item.permission_ref,
                    Some(pending_item.revision),
                ),
                permission_ref: pending_item.permission_ref.clone(),
                choice_id: "allow_once".into(),
            },
        )
        .await
        .unwrap();
    assert!(drift_resp.error.is_some());
    assert!(host.state.lock().await.writes.is_empty());

    // 5. Re-query current prompt -> reply succeeds under lease and converges to Approved.
    let refreshed = service
        .permissions_v1(&perm_req, Some("inst-1"))
        .await
        .unwrap();
    let current_item = refreshed
        .items
        .iter()
        .find(|i| i.outcome == PermissionOutcome::Pending && !i.read_only_fallback)
        .expect("refreshed recognized permission");
    let ok_resp = service
        .permission_respond_v1(
            &auth,
            &PermissionRespondRequestV1 {
                contract_version: 1,
                agent_id: "agent-1".into(),
                envelope: make_env(
                    "req-approve-pty",
                    &current_item.permission_ref,
                    Some(current_item.revision),
                ),
                permission_ref: current_item.permission_ref.clone(),
                choice_id: "allow_once".into(),
            },
        )
        .await
        .unwrap();
    assert!(
        ok_resp.error.is_none(),
        "unexpected error: {:?}",
        ok_resp.error
    );
    assert_eq!(
        ok_resp.permission.as_ref().map(|p| p.outcome),
        Some(PermissionOutcome::Resolved)
    );
    assert_eq!(
        ok_resp
            .permission
            .as_ref()
            .and_then(|p| p.resolved_choice_id.as_deref()),
        Some("allow_once")
    );
    assert_eq!(host.state.lock().await.writes.len(), 1);
    assert_eq!(
        host.state.lock().await.writes[0][0],
        SessionInputAction::Text { text: "1".into() }
    );

    // 6. External manual Terminal resolution clears a pending permission cleanly on next sync.
    host.state.lock().await.screen_bytes = b"Run rm -rf target\n[1] allow once  [2] deny".to_vec();
    let second = service
        .permissions_v1(&perm_req, Some("inst-1"))
        .await
        .unwrap();
    let second_ref = second
        .items
        .iter()
        .find(|i| i.outcome == PermissionOutcome::Pending)
        .expect("second pending permission")
        .permission_ref
        .clone();
    host.state.lock().await.screen_bytes = b"> \n".to_vec();
    let after_clear = service
        .permissions_v1(
            &PermissionsRequestV1 {
                include_resolved: false,
                ..perm_req
            },
            Some("inst-1"),
        )
        .await
        .unwrap();
    assert!(
        after_clear
            .items
            .iter()
            .all(|i| i.permission_ref != second_ref),
        "externally resolved prompt must clear from pending permissions"
    );
}

#[tokio::test]
async fn agy_1_6_6_auto_mode_placeholder_ready_vs_default_fg_dirty_refuses_submit() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("antigravity-cli");
    let cwd = dir.path().join("work");
    let hook_log = dir.path().join("hooks.jsonl");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&cwd).unwrap();
    fs::write(&hook_log, "").unwrap();

    let host = Arc::new(FakePtyHost::new(root, cwd, hook_log));
    let provider = Arc::new(AgyProvider::with_timeouts(host.clone(), test_timeouts()));
    let service =
        CodingAgentService::new("agent-1", vec![provider as Arc<dyn Provider>], host.clone())
            .unwrap();

    let session = SessionRef {
        agent_id: "agent-1".into(),
        session: "pty-auto-hint".into(),
    };
    let auth = MutationAuthority {
        caller: "agent-1",
        session: &session,
        instance: "inst-1",
    };

    let entered = service
        .enter(
            &auth,
            &EnterTarget {
                session: session.clone(),
                expected_session_instance_id: "inst-1".into(),
                provider_id: AGY_PROVIDER_ID.into(),
                mode: EnterMode::New,
                control_transport: None,
            },
            "req-enter-auto-hint",
        )
        .await
        .unwrap();
    let runtime_ref = match entered {
        EnterOutcome::Entered {
            runtime_ref,
            conversation_ref: None,
        } => *runtime_ref,
        other => panic!("expected Entered unbound managed PTY, got {other:?}"),
    };
    let unbound_guard = GuardedRuntime {
        runtime_ref,
        expected_conversation_ref: None,
    };

    // SC-02: default-foreground user text starting with "Auto mode:" MUST report dirty_composer
    // and refuse submit with zero writes.
    host.state.lock().await.screen_bytes = b"\x1b[94m>\x1b[39m Auto mode: my question\n".to_vec();
    let dirty_status = service
        .status(&session, Some(AGY_PROVIDER_ID))
        .await
        .unwrap();
    match &dirty_status[0].1 {
        Discovery::Present { observation } => {
            assert_eq!(observation.activity, RuntimeActivity::Waiting);
            assert_eq!(
                observation.waiting_reason.as_deref(),
                Some("dirty_composer")
            );
        }
        other => panic!("expected Present waiting dirty_composer, got {other:?}"),
    }
    let dirty_submit = service
        .submit(&auth, &unbound_guard, "req-dirty-auto", "should not send")
        .await;
    assert_eq!(dirty_submit, Err(Refusal::Conflict));
    assert!(host.state.lock().await.writes.is_empty());

    // SC-01: clean AGY 1.6.6 ANSI bright-black "Auto mode:" placeholder reports Idle
    // and accepts submit.
    host.state.lock().await.screen_bytes = b"Introducing Gemini Helium\n\x1b[94m>\x1b[39m \x1b[90mAuto mode: edits & safe commands auto-approved (shift+tab to cycle)\x1b[39m\n".to_vec();
    let clean_status = service
        .status(&session, Some(AGY_PROVIDER_ID))
        .await
        .unwrap();
    match &clean_status[0].1 {
        Discovery::Present { observation } => {
            assert_eq!(observation.activity, RuntimeActivity::Idle);
            assert_eq!(observation.waiting_reason, None);
        }
        other => panic!("expected Present idle, got {other:?}"),
    }
    let sub = service
        .submit(&auth, &unbound_guard, "req-clean-auto", "hello auto hint")
        .await
        .unwrap();
    assert_eq!(
        sub,
        SubmitOutcome::Accepted {
            conversation_ref: ConversationRef {
                scope: FakePtyHost::scope(),
                provider_conversation_id: CONV_A.into(),
            },
            native_turn_ref: None,
        }
    );
}

#[tokio::test]
async fn fresh_managed_pty_first_turn_multiline_readback_replay_and_ref_fences() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("antigravity-cli");
    fs::create_dir_all(&root).unwrap();
    let hook_log = dir.path().join("hooks.jsonl");
    let host = Arc::new(FakePtyHost::new(root, dir.path().to_path_buf(), hook_log));
    let provider = Arc::new(AgyProvider::with_timeouts(
        host.clone(),
        AgyHandshakeTimeouts {
            enter_inline_wait: Duration::from_secs(2),
            ..AgyHandshakeTimeouts::default()
        },
    ));
    let service =
        CodingAgentService::new("agent-1", vec![provider as Arc<dyn Provider>], host.clone())
            .unwrap();

    let session = SessionRef {
        agent_id: "agent-1".into(),
        session: "pty-5898".into(),
    };
    let auth = MutationAuthority {
        caller: "agent-1",
        session: &session,
        instance: "inst-1",
    };

    // 1. enter(agy, new, control_transport=None) -> defaults to managed_pty.
    let entered = service
        .enter(
            &auth,
            &EnterTarget {
                session: session.clone(),
                expected_session_instance_id: "inst-1".into(),
                provider_id: AGY_PROVIDER_ID.into(),
                mode: EnterMode::New,
                control_transport: None,
            },
            "req-enter-5898",
        )
        .await
        .unwrap();
    let runtime_ref = match entered {
        EnterOutcome::Entered {
            runtime_ref,
            conversation_ref: None,
        } => *runtime_ref,
        other => panic!("expected Entered unbound managed_pty, got {other:?}"),
    };

    // 2. status -> Present, Idle, Unbound, pre_first_turn, managed_pty.
    let status = service
        .status(&session, Some(AGY_PROVIDER_ID))
        .await
        .unwrap();
    match &status[0].1 {
        Discovery::Present { observation } => {
            assert_eq!(observation.activity, RuntimeActivity::Idle);
            assert_eq!(observation.binding, Binding::Unbound);
            assert_eq!(
                observation.binding_reason.as_deref(),
                Some("pre_first_turn")
            );
            assert_eq!(
                observation.control_transport,
                Some(RuntimeControlTransport::ManagedPty)
            );
        }
        other => panic!("expected Present unbound pre_first_turn, got {other:?}"),
    }

    let unbound_guard = GuardedRuntime {
        runtime_ref: runtime_ref.clone(),
        expected_conversation_ref: None,
    };
    let wrong_conv = ConversationRef {
        scope: FakePtyHost::scope(),
        provider_conversation_id: CONV_MISSING.into(),
    };

    // 3. Unbound + non-null expected_conversation_ref -> refused before send (0 writes).
    let non_null_err = service
        .submit_diagnosed(
            &auth,
            &GuardedRuntime {
                runtime_ref: runtime_ref.clone(),
                expected_conversation_ref: Some(wrong_conv.clone()),
            },
            "req-unbound-non-null",
            "line1\nline2",
        )
        .await
        .expect_err("non-null on unbound must fail");
    assert_eq!(
        non_null_err.field.as_deref(),
        Some("expected_conversation_ref")
    );
    assert_eq!(
        non_null_err.condition.as_deref(),
        Some("unbound_runtime_requires_null")
    );
    assert!(host.state.lock().await.writes.is_empty());
    assert!(host.state.lock().await.pastes.is_empty());

    // 4. Disallowed ESC / NUL / bare CR and over-budget prompt -> refused before send (0 writes).
    for bad in ["secret\x1b[201~evil", "secret\0nul", "secret\rcr"] {
        let err = service
            .submit_diagnosed(
                &auth,
                &unbound_guard,
                &format!("req-bad-{}", bad.len()),
                bad,
            )
            .await
            .expect_err("control char refused");
        assert_eq!(err.field.as_deref(), Some("prompt"));
        assert_eq!(err.condition.as_deref(), Some("disallowed_control_char"));
        assert!(!err.retryable);
        assert!(!err.message.contains("secret"));
    }
    let over_err = service
        .submit_diagnosed(
            &auth,
            &unbound_guard,
            "req-over-budget",
            &format!("a\n{}", "x".repeat(16 * 1024)),
        )
        .await
        .expect_err("over budget refused");
    assert_eq!(over_err.field.as_deref(), Some("prompt"));
    assert_eq!(over_err.condition.as_deref(), Some("exceeds_max_bytes"));
    assert!(!over_err.retryable);
    assert!(host.state.lock().await.writes.is_empty());
    assert!(host.state.lock().await.pastes.is_empty());

    // 5. First-turn submit with omitted/null expected_conversation_ref + multiline (\r\n, \n, \t)
    //    delivers atomically via bracketed paste (1 paste, 0 write_actions) and binds conversation_ref.
    let multiline = "First line\r\n\tIndented second line\nThird line";
    let expected_conv = ConversationRef {
        scope: FakePtyHost::scope(),
        provider_conversation_id: CONV_A.into(),
    };
    let accepted = service
        .submit_diagnosed(&auth, &unbound_guard, "req-first-multiline", multiline)
        .await
        .expect("first-turn multiline submit accepted");
    assert_eq!(
        accepted,
        SubmitOutcome::Accepted {
            conversation_ref: expected_conv.clone(),
            native_turn_ref: None,
        }
    );
    {
        let st = host.state.lock().await;
        assert!(
            st.writes.is_empty(),
            "must not fall back to raw text write_actions"
        );
        assert_eq!(st.pastes.len(), 1, "must deliver atomically in one paste");
        assert_eq!(
            st.pastes[0].0,
            "First line\n\tIndented second line\nThird line"
        );
        assert_eq!(
            st.pastes[0].1,
            vec![nession_protocol::contracts::session::v1::SessionInputKey::Enter]
        );
        assert!(!st.pastes[0].2);
    }

    // 6. Conversation readback returns the authoritative conversation_ref and multiline message.
    let page = service
        .messages(&nession_coding_agent::MessageQuery {
            conversation_ref: expected_conv.clone(),
            cursor: None,
            limit: Some(10),
        })
        .await
        .expect("conversation readback succeeds");
    assert_eq!(page.conversation.conversation_ref, expected_conv);
    assert_eq!(page.items.len(), 1);
    assert_eq!(
        page.items[0].blocks,
        vec![nession_coding_agent::MessageBlock::Text {
            text: "First line\n\tIndented second line\nThird line".into(),
        }]
    );

    // 7. Exact operation_request_id replay returns cached Accepted with ZERO duplicate writes.
    let replayed = service
        .submit_diagnosed(&auth, &unbound_guard, "req-first-multiline", multiline)
        .await
        .expect("idempotent replay succeeds even after binding");
    assert_eq!(replayed, accepted);
    assert_eq!(host.state.lock().await.pastes.len(), 1);

    // 8. Bound runtime + null/omitted expected_conversation_ref -> refused before send.
    let missing_ref_err = service
        .submit_diagnosed(&auth, &unbound_guard, "req-bound-null", "follow up")
        .await
        .expect_err("null on bound runtime must fail");
    assert_eq!(
        missing_ref_err.field.as_deref(),
        Some("expected_conversation_ref")
    );
    assert_eq!(
        missing_ref_err.condition.as_deref(),
        Some("bound_runtime_requires_expected_conversation_ref")
    );
    assert_eq!(host.state.lock().await.pastes.len(), 1);

    // 9. Bound runtime + mismatched expected_conversation_ref -> refused before send.
    let mismatch_err = service
        .submit_diagnosed(
            &auth,
            &GuardedRuntime {
                runtime_ref,
                expected_conversation_ref: Some(wrong_conv),
            },
            "req-bound-mismatch",
            "follow up",
        )
        .await
        .expect_err("mismatched ref on bound runtime must fail");
    assert_eq!(
        mismatch_err.field.as_deref(),
        Some("expected_conversation_ref")
    );
    assert_eq!(
        mismatch_err.condition.as_deref(),
        Some("conversation_ref_mismatch")
    );
    assert_eq!(host.state.lock().await.pastes.len(), 1);
}
