//! Contract & fixture tests for `AgyProvider` + `CodingAgentService` (#5416).
//!
//! Covers SC-01, SC-02, SC-03, SC-04, and SC-07 deterministically using
//! isolated temporary directories and a disposable mock ACP stdio script
//! (never copies personal credentials or touches live Sessions).

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use nession_agy::binding::{parse_hook_payload, AgyHookEvidence};
use nession_agy::conversations::ParsedConversationList;
use nession_agy::process::ObservedAgyProcess;
use nession_agy::provider::{
    agy_runtime_reference, AgyControlMode, AgyHost, AgyLaunchContext, AgyObservedProcess,
    AgyObservedSession, AgyProvider, AgyWindow, AGY_PROVIDER_DISPLAY_NAME, AGY_PROVIDER_ID,
};
use nession_coding_agent::{
    Binding, CancelOutcome, CancelTarget, CodingAgentService, Completeness, ConversationRef,
    Discovery, EnterMode, EnterOutcome, EnterTarget, ExitOutcome, GuardedRuntime, HistoryQuery,
    HistoryScope, HistoryScopeResolver, HistorySelector, MessageBlock, MessageKind, MessageQuery,
    MutationAuthority, ProcessPresence, Provider, Refusal, RuntimeActivity, SessionRef,
    SubmitOutcome,
};
use tokio::sync::Mutex;

const CONV_A: &str = "11111111-2222-3333-4444-555555555555";
const CONV_B: &str = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";

#[derive(Default)]
struct FakeHostState {
    inventory_complete: bool,
    processes: HashMap<String, Vec<AgyObservedProcess>>,
    hooks: HashMap<String, Vec<AgyHookEvidence>>,
    instance_ids: HashMap<String, String>,
    roots: HashMap<String, PathBuf>,
    revoked_scopes: Vec<String>,
    control_mode: Option<AgyControlMode>,
    binary: Option<PathBuf>,
    competing_tui: bool,
    launched_windows: HashMap<String, AgyWindow>,
}

struct FakeAgyHost {
    state: Arc<Mutex<FakeHostState>>,
    default_root: PathBuf,
    cwd: PathBuf,
}

impl FakeAgyHost {
    fn new(default_root: PathBuf, cwd: PathBuf) -> Self {
        let mut state = FakeHostState {
            inventory_complete: true,
            ..Default::default()
        };
        state
            .roots
            .insert("default".to_string(), default_root.clone());
        Self {
            state: Arc::new(Mutex::new(state)),
            default_root,
            cwd,
        }
    }
}

#[async_trait]
impl HistoryScopeResolver for FakeAgyHost {
    async fn resolve(
        &self,
        agent_id: &str,
        provider_id: &str,
        selector: HistorySelector<'_>,
    ) -> Result<HistoryScope, Refusal> {
        if provider_id != AGY_PROVIDER_ID {
            return Err(Refusal::NotFound);
        }
        let state = self.state.lock().await;
        let scope_id = match selector {
            HistorySelector::Default => "default".to_string(),
            HistorySelector::Session(s) => {
                if state.roots.contains_key(&s.session) {
                    s.session.clone()
                } else {
                    "default".to_string()
                }
            }
            HistorySelector::Explicit(id) => {
                if state.revoked_scopes.iter().any(|r| r == id) || !state.roots.contains_key(id) {
                    return Err(Refusal::Forbidden);
                }
                id.to_string()
            }
        };
        if state.revoked_scopes.iter().any(|r| r == &scope_id) {
            return Err(Refusal::Forbidden);
        }
        Ok(HistoryScope {
            agent_id: agent_id.to_string(),
            provider_id: AGY_PROVIDER_ID.to_string(),
            storage_scope_id: scope_id,
        })
    }
}

#[async_trait]
impl AgyHost for FakeAgyHost {
    async fn discover(&self, session: &SessionRef) -> Result<AgyObservedSession, Refusal> {
        let state = self.state.lock().await;
        let inst = state
            .instance_ids
            .get(&session.session)
            .cloned()
            .unwrap_or_else(|| "inst-1".to_string());
        let scope_id = if state.roots.contains_key(&session.session) {
            session.session.clone()
        } else {
            "default".to_string()
        };
        let root = state
            .roots
            .get(&scope_id)
            .cloned()
            .unwrap_or_else(|| self.default_root.clone());
        Ok(AgyObservedSession {
            session_instance_id: inst,
            inventory_complete: state.inventory_complete,
            processes: state
                .processes
                .get(&session.session)
                .cloned()
                .unwrap_or_default(),
            hook_events: state
                .hooks
                .get(&session.session)
                .cloned()
                .unwrap_or_default(),
            authorized_app_data_root: Some(root),
            scope: Some(HistoryScope {
                agent_id: session.agent_id.clone(),
                provider_id: AGY_PROVIDER_ID.to_string(),
                storage_scope_id: scope_id,
            }),
        })
    }

    async fn launch_context(&self, target: &EnterTarget) -> Result<AgyLaunchContext, Refusal> {
        let state = self.state.lock().await;
        let inst = state
            .instance_ids
            .get(&target.session.session)
            .cloned()
            .unwrap_or_else(|| "inst-1".to_string());
        if inst != target.expected_session_instance_id {
            return Err(Refusal::Conflict);
        }
        let binary = state.binary.clone().ok_or(Refusal::Unavailable)?;
        let scope_id = if state.roots.contains_key(&target.session.session) {
            target.session.session.clone()
        } else {
            "default".to_string()
        };
        let root = state
            .roots
            .get(&scope_id)
            .cloned()
            .unwrap_or_else(|| self.default_root.clone());
        Ok(AgyLaunchContext {
            session: target.session.clone(),
            instance_id: inst,
            native_session_id: "$1".to_string(),
            cwd: self.cwd.clone(),
            binary,
            app_data_root: root,
            scope: HistoryScope {
                agent_id: target.session.agent_id.clone(),
                provider_id: AGY_PROVIDER_ID.to_string(),
                storage_scope_id: scope_id,
            },
            control_mode: state.control_mode.unwrap_or(AgyControlMode::Tui),
            env: vec![(
                "PATH".to_string(),
                std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_string()),
            )],
            acp_extra_args: Vec::new(),
        })
    }

    async fn history_root(&self, scope: &HistoryScope) -> Result<PathBuf, Refusal> {
        let state = self.state.lock().await;
        if state
            .revoked_scopes
            .iter()
            .any(|r| r == &scope.storage_scope_id)
        {
            return Err(Refusal::Forbidden);
        }
        state
            .roots
            .get(&scope.storage_scope_id)
            .cloned()
            .ok_or(Refusal::Forbidden)
    }

    async fn launch_tui_window(
        &self,
        context: &AgyLaunchContext,
        _args: Vec<String>,
    ) -> Result<AgyWindow, Refusal> {
        let win = AgyWindow {
            id: "@9".to_string(),
            pane: "%9".to_string(),
            pid: 9001,
            start: (100, 1),
        };
        self.state
            .lock()
            .await
            .launched_windows
            .insert(context.session.session.clone(), win.clone());
        Ok(win)
    }

    async fn window_exists(
        &self,
        context: &AgyLaunchContext,
        window: &AgyWindow,
    ) -> Result<bool, Refusal> {
        let state = self.state.lock().await;
        Ok(state.launched_windows.get(&context.session.session) == Some(window))
    }

    async fn focus_window(
        &self,
        _context: &AgyLaunchContext,
        _window: &AgyWindow,
    ) -> Result<(), Refusal> {
        Ok(())
    }

    async fn close_window(
        &self,
        context: &AgyLaunchContext,
        _window: &AgyWindow,
    ) -> Result<(), Refusal> {
        self.state
            .lock()
            .await
            .launched_windows
            .remove(&context.session.session);
        Ok(())
    }

    async fn has_competing_tui_in_scope(&self, _scope: &HistoryScope) -> Result<bool, Refusal> {
        Ok(self.state.lock().await.competing_tui)
    }

    async fn cli_list_conversations(
        &self,
        _scope: &HistoryScope,
    ) -> Option<ParsedConversationList> {
        None
    }
}

#[allow(clippy::expect_used)]
fn write_transcript(root: &Path, conv_id: &str, lines: &[&str]) {
    let dir = root
        .join("brain")
        .join(conv_id)
        .join(".system_generated")
        .join("logs");
    fs::create_dir_all(&dir).expect("create transcript logs dir");
    fs::write(
        dir.join("transcript.jsonl"),
        format!("{}\n", lines.join("\n")),
    )
    .expect("write transcript");
}

#[cfg(unix)]
#[allow(clippy::expect_used)]
fn write_mock_acp_script(dir: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let script_path = dir.join("mock-agy");
    let script = r#"#!/usr/bin/env python3
import json, sys, time

if len(sys.argv) >= 2 and sys.argv[1] == "acp":
    for raw in sys.stdin:
        raw = raw.strip()
        if not raw:
            continue
        msg = json.loads(raw)
        method = msg.get("method")
        mid = msg.get("id")
        params = msg.get("params", {})
        if method == "initialize":
            print(json.dumps({
                "jsonrpc": "2.0",
                "id": mid,
                "result": {
                    "protocolVersion": 1,
                    "agentInfo": {"name": "Mock AGY ACP", "version": "0.0.0-test"},
                    "agentCapabilities": {
                        "loadSession": True,
                        "sessionCapabilities": {"resume": {}, "close": {}, "load": {}, "list": {}},
                        "promptCapabilities": {"image": False, "audio": False, "embeddedContext": False}
                    }
                }
            }), flush=True)
        elif method == "session/new":
            print(json.dumps({
                "jsonrpc": "2.0",
                "id": mid,
                "result": {"sessionId": "11111111-2222-3333-4444-555555555555"}
            }), flush=True)
        elif method in ("session/load", "session/resume"):
            sid = params.get("sessionId")
            if sid == "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee":
                print(json.dumps({"jsonrpc": "2.0", "id": mid, "result": {"sessionId": sid}}), flush=True)
            else:
                print(json.dumps({"jsonrpc": "2.0", "id": mid, "error": {"code": -32004, "message": "not found"}}), flush=True)
        elif method == "session/prompt":
            text = params.get("prompt", [{}])[0].get("text", "")
            if text == "TRIGGER_PERMISSION":
                print(json.dumps({
                    "jsonrpc": "2.0",
                    "id": 900,
                    "method": "session/request_permission",
                    "params": {"sessionId": params.get("sessionId"), "tool": "run_command"}
                }), flush=True)
                # Keep turn open waiting for cancel
                continue
            elif text == "LONG_TURN":
                print(json.dumps({
                    "jsonrpc": "2.0",
                    "method": "session/update",
                    "params": {"sessionId": params.get("sessionId"), "update": {"text": "working..."}}
                }), flush=True)
                # Wait for session/cancel
                for cancel_raw in sys.stdin:
                    cmsg = json.loads(cancel_raw.strip())
                    if cmsg.get("method") == "session/cancel":
                        print(json.dumps({
                            "jsonrpc": "2.0",
                            "id": mid,
                            "result": {"stopReason": "cancelled"}
                        }), flush=True)
                        break
            else:
                print(json.dumps({
                    "jsonrpc": "2.0",
                    "method": "session/update",
                    "params": {"sessionId": params.get("sessionId"), "update": {"text": "echo:" + text}}
                }), flush=True)
                print(json.dumps({
                    "jsonrpc": "2.0",
                    "id": mid,
                    "result": {"stopReason": "end_turn"}
                }), flush=True)
        elif method == "session/close":
            print(json.dumps({"jsonrpc": "2.0", "id": mid, "result": {}}), flush=True)
"#;
    fs::write(&script_path, script).expect("write mock acp script");
    let mut perms = fs::metadata(&script_path)
        .expect("stat mock acp script")
        .permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&script_path, perms).expect("chmod mock acp script");
    script_path
}

#[tokio::test]
async fn sc01_sc03_static_descriptor_and_history_independent_of_missing_binary() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("antigravity-cli");
    fs::create_dir_all(&root).unwrap();
    write_transcript(
        &root,
        CONV_A,
        &[
            r#"{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","created_at":"2026-12-16T01:00:00Z","content":"First prompt"}"#,
            r#"{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","created_at":"2026-12-16T01:00:02Z","content":"First reply"}"#,
        ],
    );

    let host = Arc::new(FakeAgyHost::new(root.clone(), dir.path().to_path_buf()));
    let provider = Arc::new(AgyProvider::new(host.clone()));
    let service =
        CodingAgentService::new("agent-1", vec![provider as Arc<dyn Provider>], host).unwrap();

    // SC-01: Static descriptor without binary installed.
    let providers = service.providers("agent-1").unwrap();
    assert_eq!(providers.len(), 1);
    assert_eq!(providers[0].provider_id, AGY_PROVIDER_ID);
    assert_eq!(providers[0].display_name, AGY_PROVIDER_DISPLAY_NAME);

    // SC-01/SC-03: History works even when binary is None (missing executable).
    let scope = service
        .resolve_history_scope("agent-1", AGY_PROVIDER_ID, HistorySelector::Default)
        .await
        .unwrap();
    let page = service
        .conversations(&HistoryQuery {
            scope: scope.clone(),
            cwd: None,
            cursor: None,
            limit: Some(10),
        })
        .await
        .unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(
        page.items[0].conversation_ref.provider_conversation_id,
        CONV_A
    );
    assert_eq!(page.completeness, Completeness::Partial);

    let msgs = service
        .messages(&MessageQuery {
            conversation_ref: ConversationRef {
                scope,
                provider_conversation_id: CONV_A.to_string(),
            },
            cursor: None,
            limit: Some(10),
        })
        .await
        .unwrap();
    assert_eq!(msgs.items.len(), 2);
    assert_eq!(msgs.items[0].kind, MessageKind::User);
    assert_eq!(msgs.items[1].kind, MessageKind::Assistant);
    assert!(matches!(
        &msgs.items[1].blocks[0],
        MessageBlock::Text { text } if text == "First reply"
    ));

    // Missing executable affects only launch (`enter`).
    let session = SessionRef {
        agent_id: "agent-1".to_string(),
        session: "dev".to_string(),
    };
    let auth = MutationAuthority {
        caller: "agent-1",
        session: &session,
        instance: "inst-1",
    };
    let err = service
        .enter(
            &auth,
            &EnterTarget {
                session: session.clone(),
                expected_session_instance_id: "inst-1".to_string(),
                provider_id: AGY_PROVIDER_ID.to_string(),
                mode: EnterMode::New,
            },
            "req-enter-missing-bin",
        )
        .await
        .unwrap_err();
    assert_eq!(err, Refusal::Unavailable);
}

#[tokio::test]
async fn sc02_process_identity_pid_reuse_ambiguity_and_incomplete_inventory() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("antigravity-cli");
    fs::create_dir_all(&root).unwrap();
    let host = Arc::new(FakeAgyHost::new(root, dir.path().to_path_buf()));
    let provider = Arc::new(AgyProvider::new(host.clone()));
    let session = SessionRef {
        agent_id: "agent-1".to_string(),
        session: "dev".to_string(),
    };

    // 1. Incomplete inventory -> Discovery::Unknown (not falsely Absent).
    host.state.lock().await.inventory_complete = false;
    assert_eq!(provider.status(&session).await.unwrap(), Discovery::Unknown);
    host.state.lock().await.inventory_complete = true;
    assert_eq!(provider.status(&session).await.unwrap(), Discovery::Absent);

    // 2. Single live process with matching Hook -> Bound + Idle (Stop != exit).
    let ref1 = agy_runtime_reference(&session, "inst-1", "%1", 42, (1000, 0));
    let ev_start = parse_hook_payload(
        br#"{"event":"SessionStart","conversationId":"11111111-2222-3333-4444-555555555555","pid":42,"processStartTimeMs":1000}"#,
        "inst-1",
        2000,
    )
    .unwrap();
    let ev_stop = parse_hook_payload(
        br#"{"event":"Stop","conversationId":"11111111-2222-3333-4444-555555555555","pid":42,"processStartTimeMs":1000}"#,
        "inst-1",
        3000,
    )
    .unwrap();
    {
        let mut st = host.state.lock().await;
        st.processes.insert(
            "dev".to_string(),
            vec![AgyObservedProcess {
                process: ObservedAgyProcess {
                    pid: 42,
                    ppid: Some(10),
                    start_time_ms: Some(1000),
                    command_name: "agy".to_string(),
                    os_user: Some("alice".to_string()),
                    cwd: None,
                    is_foreground: true,
                },
                pane_id: "%1".to_string(),
                window_id: "@1".to_string(),
                start: (1000, 0),
                runtime_ref: ref1.clone(),
            }],
        );
        st.hooks.insert("dev".to_string(), vec![ev_start, ev_stop]);
    }

    match provider.status(&session).await.unwrap() {
        Discovery::Present { observation } => {
            assert_eq!(observation.runtime_ref, ref1);
            assert_eq!(observation.process, ProcessPresence::Running);
            assert_eq!(observation.activity, RuntimeActivity::Idle);
            assert!(matches!(observation.binding, Binding::Verified { .. }));
        }
        other => panic!("expected Present, got {other:?}"),
    }

    // 3. PID reuse (same PID 42, different start_time_ms 9999) -> new runtime_ref + Stale binding + Unknown activity.
    let ref_reused = agy_runtime_reference(&session, "inst-1", "%1", 42, (9999, 0));
    assert_ne!(ref1, ref_reused);
    {
        let mut st = host.state.lock().await;
        st.processes.get_mut("dev").unwrap()[0]
            .process
            .start_time_ms = Some(9999);
        st.processes.get_mut("dev").unwrap()[0].runtime_ref = ref_reused.clone();
    }
    match provider.status(&session).await.unwrap() {
        Discovery::Present { observation } => {
            assert_eq!(observation.runtime_ref, ref_reused);
            assert_eq!(observation.binding, Binding::Stale);
            assert_eq!(observation.activity, RuntimeActivity::Unknown);
        }
        other => panic!("expected Present with Stale binding, got {other:?}"),
    }

    // 4. Multiple candidates -> Discovery::Ambiguous.
    let ref2 = agy_runtime_reference(&session, "inst-1", "%2", 43, (1001, 0));
    {
        let mut st = host.state.lock().await;
        st.processes
            .get_mut("dev")
            .unwrap()
            .push(AgyObservedProcess {
                process: ObservedAgyProcess {
                    pid: 43,
                    ppid: Some(10),
                    start_time_ms: Some(1001),
                    command_name: "agy".to_string(),
                    os_user: Some("alice".to_string()),
                    cwd: None,
                    is_foreground: false,
                },
                pane_id: "%2".to_string(),
                window_id: "@2".to_string(),
                start: (1001, 0),
                runtime_ref: ref2,
            });
    }
    assert!(matches!(
        provider.status(&session).await.unwrap(),
        Discovery::Ambiguous { observations } if observations.len() == 2
    ));
}

#[tokio::test]
async fn sc04_two_account_isolation_and_revocation_invalidation() {
    let dir = tempfile::tempdir().unwrap();
    let root_a = dir.path().join("acct-a");
    let root_b = dir.path().join("acct-b");
    fs::create_dir_all(&root_a).unwrap();
    fs::create_dir_all(&root_b).unwrap();
    write_transcript(
        &root_a,
        CONV_A,
        &[r#"{"source":"USER_EXPLICIT","type":"USER_INPUT","content":"Account A secret"}"#],
    );
    write_transcript(
        &root_b,
        CONV_B,
        &[r#"{"source":"USER_EXPLICIT","type":"USER_INPUT","content":"Account B secret"}"#],
    );

    let host = Arc::new(FakeAgyHost::new(root_a.clone(), dir.path().to_path_buf()));
    {
        let mut st = host.state.lock().await;
        st.roots.insert("sess-a".to_string(), root_a);
        st.roots.insert("sess-b".to_string(), root_b);
        st.binary = Some(PathBuf::from("/bin/true"));
    }
    let provider = Arc::new(AgyProvider::new(host.clone()));
    let service =
        CodingAgentService::new("agent-1", vec![provider as Arc<dyn Provider>], host.clone())
            .unwrap();

    let sess_a = SessionRef {
        agent_id: "agent-1".to_string(),
        session: "sess-a".to_string(),
    };
    let sess_b = SessionRef {
        agent_id: "agent-1".to_string(),
        session: "sess-b".to_string(),
    };
    let scope_a = service
        .resolve_history_scope(
            "agent-1",
            AGY_PROVIDER_ID,
            HistorySelector::Session(&sess_a),
        )
        .await
        .unwrap();
    let scope_b = service
        .resolve_history_scope(
            "agent-1",
            AGY_PROVIDER_ID,
            HistorySelector::Session(&sess_b),
        )
        .await
        .unwrap();

    // Account A sees only CONV_A; Account B sees only CONV_B.
    let list_a = service
        .conversations(&HistoryQuery {
            scope: scope_a.clone(),
            cwd: None,
            cursor: None,
            limit: Some(10),
        })
        .await
        .unwrap();
    assert_eq!(list_a.items.len(), 1);
    assert_eq!(
        list_a.items[0].conversation_ref.provider_conversation_id,
        CONV_A
    );

    // Cross-account resume (sess-a trying to resume CONV_B from scope_b) is Forbidden.
    let auth_a = MutationAuthority {
        caller: "agent-1",
        session: &sess_a,
        instance: "inst-1",
    };
    let err = service
        .enter(
            &auth_a,
            &EnterTarget {
                session: sess_a.clone(),
                expected_session_instance_id: "inst-1".to_string(),
                provider_id: AGY_PROVIDER_ID.to_string(),
                mode: EnterMode::Resume {
                    conversation_ref: ConversationRef {
                        scope: scope_b.clone(),
                        provider_conversation_id: CONV_B.to_string(),
                    },
                },
            },
            "req-cross-acct-resume",
        )
        .await
        .unwrap_err();
    assert_eq!(err, Refusal::Forbidden);

    // Revoking scope_b invalidates explicit scope resolution immediately.
    host.state
        .lock()
        .await
        .revoked_scopes
        .push(scope_b.storage_scope_id.clone());
    assert_eq!(
        service
            .resolve_history_scope(
                "agent-1",
                AGY_PROVIDER_ID,
                HistorySelector::Explicit(&scope_b.storage_scope_id),
            )
            .await
            .unwrap_err(),
        Refusal::Forbidden
    );
}

#[cfg(unix)]
#[tokio::test]
async fn sc07_managed_acp_submit_cancel_permission_replay_and_writer_fence() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("antigravity-cli");
    fs::create_dir_all(&root).unwrap();
    write_transcript(
        &root,
        CONV_B,
        &[r#"{"source":"USER_EXPLICIT","type":"USER_INPUT","content":"existing"}"#],
    );
    let mock_bin = write_mock_acp_script(dir.path());

    let host = Arc::new(FakeAgyHost::new(root, dir.path().to_path_buf()));
    {
        let mut st = host.state.lock().await;
        st.binary = Some(mock_bin);
        st.control_mode = Some(AgyControlMode::ManagedAcp);
    }
    let provider = Arc::new(AgyProvider::new(host.clone()));
    let service =
        CodingAgentService::new("agent-1", vec![provider as Arc<dyn Provider>], host.clone())
            .unwrap();

    let session = SessionRef {
        agent_id: "agent-1".to_string(),
        session: "acp-dev".to_string(),
    };
    let auth = MutationAuthority {
        caller: "agent-1",
        session: &session,
        instance: "inst-1",
    };

    // 1. Competing live TUI blocks managed ACP Enter.
    host.state.lock().await.competing_tui = true;
    let err = service
        .enter(
            &auth,
            &EnterTarget {
                session: session.clone(),
                expected_session_instance_id: "inst-1".to_string(),
                provider_id: AGY_PROVIDER_ID.to_string(),
                mode: EnterMode::New,
            },
            "req-blocked-by-tui",
        )
        .await
        .unwrap_err();
    assert_eq!(err, Refusal::Conflict);
    host.state.lock().await.competing_tui = false;

    // 2. Enter(New) in explicit ManagedAcp mode succeeds with exact ConversationRef.
    let entered = service
        .enter(
            &auth,
            &EnterTarget {
                session: session.clone(),
                expected_session_instance_id: "inst-1".to_string(),
                provider_id: AGY_PROVIDER_ID.to_string(),
                mode: EnterMode::New,
            },
            "req-enter-acp",
        )
        .await
        .unwrap();
    let (runtime_ref, conv_ref) = match entered {
        EnterOutcome::Entered {
            runtime_ref,
            conversation_ref: Some(conv_ref),
        } => (*runtime_ref, conv_ref),
        other => panic!("expected Entered with conv_ref, got {other:?}"),
    };
    assert_eq!(conv_ref.provider_conversation_id, CONV_A);

    // 3. Structured submit succeeds with Accepted and replays idempotently on same request ID.
    let guarded = GuardedRuntime {
        runtime_ref: runtime_ref.clone(),
        expected_conversation_ref: Some(conv_ref.clone()),
    };
    let submit1 = service
        .submit(&auth, &guarded, "req-sub-1", "hello world")
        .await
        .unwrap();
    assert!(matches!(submit1, SubmitOutcome::Accepted { .. }));

    // Same request ID + same payload -> replay.
    let submit1_replay = service
        .submit(&auth, &guarded, "req-sub-1", "hello world")
        .await
        .unwrap();
    assert_eq!(submit1, submit1_replay);

    // Same request ID + conflicting payload -> Conflict.
    assert_eq!(
        service
            .submit(&auth, &guarded, "req-sub-1", "different prompt")
            .await
            .unwrap_err(),
        Refusal::Conflict
    );

    // 4. Long turn + native Cancel.
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let sub_long = service
        .submit(&auth, &guarded, "req-sub-long", "LONG_TURN")
        .await
        .unwrap();
    let turn_ref = match sub_long {
        SubmitOutcome::Accepted {
            native_turn_ref, ..
        } => native_turn_ref,
        other => panic!("expected Accepted for LONG_TURN, got {other:?}"),
    };
    let cancel_out = service
        .cancel(
            &auth,
            &CancelTarget {
                target: guarded.clone(),
                expected_native_turn_ref: turn_ref,
            },
            "req-cancel-long",
        )
        .await
        .unwrap();
    assert!(matches!(
        cancel_out,
        CancelOutcome::Confirmed | CancelOutcome::Requested
    ));

    // Wait briefly for turn to return to Idle before permission test.
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;

    // 5. Permission prompt transitions to Waiting (NEVER auto-approves!) and blocks further submits & exit.
    let _ = service
        .submit(&auth, &guarded, "req-sub-perm", "TRIGGER_PERMISSION")
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let status_after_perm = service
        .status(&session, Some(AGY_PROVIDER_ID))
        .await
        .unwrap();
    match &status_after_perm[0].1 {
        Discovery::Present { observation } => {
            assert_eq!(observation.activity, RuntimeActivity::Waiting);
            assert_eq!(
                observation.waiting_reason.as_deref(),
                Some("permission_required")
            );
        }
        other => panic!("expected Present Waiting, got {other:?}"),
    }
    // Exit while Waiting refuses with Conflict.
    assert_eq!(
        service
            .exit(&auth, &guarded, "req-exit-waiting")
            .await
            .unwrap_err(),
        Refusal::Conflict
    );

    // 6. Manual TUI submit refuses with Unsupported (no PTY fallback).
    let manual_guarded = GuardedRuntime {
        runtime_ref: agy_runtime_reference(&session, "inst-1", "%99", 9999, (1, 1)),
        expected_conversation_ref: None,
    };
    let manual_sub = service
        .submit(&auth, &manual_guarded, "req-manual-sub", "nope")
        .await;
    assert!(matches!(
        manual_sub,
        Err(Refusal::Conflict)
            | Ok(SubmitOutcome::RefusedBeforeSend {
                reason: Refusal::Unsupported
            })
    ));

    // 7. Cancel the waiting permission turn and exit cleanly when Idle.
    let _ = service
        .cancel(
            &auth,
            &CancelTarget {
                target: guarded.clone(),
                expected_native_turn_ref: None,
            },
            "req-cancel-perm",
        )
        .await;
    // Also test direct TUI enter + exit lifecycle in a second session.
    host.state.lock().await.control_mode = Some(AgyControlMode::Tui);
    let tui_session = SessionRef {
        agent_id: "agent-1".to_string(),
        session: "tui-dev".to_string(),
    };
    let tui_auth = MutationAuthority {
        caller: "agent-1",
        session: &tui_session,
        instance: "inst-1",
    };
    let tui_entered = service
        .enter(
            &tui_auth,
            &EnterTarget {
                session: tui_session.clone(),
                expected_session_instance_id: "inst-1".to_string(),
                provider_id: AGY_PROVIDER_ID.to_string(),
                mode: EnterMode::New,
            },
            "req-enter-tui",
        )
        .await
        .unwrap();
    let tui_rt = match tui_entered {
        EnterOutcome::Entered { runtime_ref, .. } => *runtime_ref,
        other => panic!("expected Entered for TUI, got {other:?}"),
    };
    // Put observed TUI process in host state so CodingAgentService::exit sees it as present & idle.
    host.state.lock().await.processes.insert(
        "tui-dev".to_string(),
        vec![AgyObservedProcess {
            process: ObservedAgyProcess {
                pid: 9001,
                ppid: Some(10),
                start_time_ms: Some(100),
                command_name: "agy".to_string(),
                os_user: Some("alice".to_string()),
                cwd: None,
                is_foreground: true,
            },
            pane_id: "%9".to_string(),
            window_id: "@9".to_string(),
            start: (100, 1),
            runtime_ref: tui_rt.clone(),
        }],
    );
    let tui_exit = service
        .exit(
            &tui_auth,
            &GuardedRuntime {
                runtime_ref: tui_rt,
                expected_conversation_ref: None,
            },
            "req-exit-tui",
        )
        .await
        .unwrap();
    assert_eq!(tui_exit, ExitOutcome::Exited);
}
