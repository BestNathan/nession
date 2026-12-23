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
    agy_runtime_reference, AgyHost, AgyLaunchContext, AgyObservedProcess, AgyObservedSession,
    AgyProvider, AGY_PROVIDER_DISPLAY_NAME, AGY_PROVIDER_ID,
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
    binary: Option<PathBuf>,
    competing_tui: bool,
    extra_env: Vec<(String, String)>,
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
        let mut env = vec![(
            "PATH".to_string(),
            std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_string()),
        )];
        env.extend(state.extra_env.clone());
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
            env,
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

    let host = Arc::new(FakeAgyHost::new(root.clone(), dir.path().to_path_buf()));
    {
        let mut st = host.state.lock().await;
        st.binary = Some(mock_bin);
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
    // Submit while Waiting refuses with exact Conflict.
    assert_eq!(
        service
            .submit(&auth, &guarded, "req-sub-while-waiting", "blocked")
            .await
            .unwrap_err(),
        Refusal::Conflict
    );

    // Exit while Waiting refuses with Conflict.
    assert_eq!(
        service
            .exit(&auth, &guarded, "req-exit-waiting")
            .await
            .unwrap_err(),
        Refusal::Conflict
    );

    // Mismatched runtime_instance_id and expected_conversation_ref refuse Conflict.
    let mut wrong_rt = guarded.clone();
    wrong_rt.runtime_ref.runtime_instance_id = "mismatched-rt".to_string();
    assert_eq!(
        service
            .submit(&auth, &wrong_rt, "req-mismatch-rt", "nope")
            .await
            .unwrap_err(),
        Refusal::Conflict
    );
    let mut wrong_conv = guarded.clone();
    wrong_conv.expected_conversation_ref = Some(ConversationRef {
        scope: conv_ref.scope.clone(),
        provider_conversation_id: CONV_B.to_string(),
    });
    assert_eq!(
        service
            .submit(&auth, &wrong_conv, "req-mismatch-conv", "nope")
            .await
            .unwrap_err(),
        Refusal::Conflict
    );

    // 6. Real observed manual TUI in a dedicated Session refuses native submit,
    //    cancel, and exit with exact Unsupported (never Conflict, never PTY fallback).
    let manual_session = SessionRef {
        agent_id: "agent-1".to_string(),
        session: "manual-tui".to_string(),
    };
    let manual_auth = MutationAuthority {
        caller: "agent-1",
        session: &manual_session,
        instance: "inst-1",
    };
    let manual_rt = agy_runtime_reference(&manual_session, "inst-1", "%9", 9001, (100, 1));
    host.state.lock().await.processes.insert(
        "manual-tui".to_string(),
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
            runtime_ref: manual_rt.clone(),
        }],
    );
    let manual_guarded = GuardedRuntime {
        runtime_ref: manual_rt.clone(),
        expected_conversation_ref: None,
    };
    assert_eq!(
        service
            .submit(&manual_auth, &manual_guarded, "req-manual-sub", "nope")
            .await
            .unwrap_err(),
        Refusal::Unsupported
    );
    assert_eq!(
        service
            .cancel(
                &manual_auth,
                &CancelTarget {
                    target: manual_guarded.clone(),
                    expected_native_turn_ref: None,
                },
                "req-manual-cancel",
            )
            .await
            .unwrap_err(),
        Refusal::Unsupported
    );
    assert_eq!(
        service
            .exit(&manual_auth, &manual_guarded, "req-manual-exit")
            .await
            .unwrap_err(),
        Refusal::Unsupported
    );

    // 7. Cancel the waiting permission turn, exit cleanly when Idle, then Resume CONV_B
    //    and verify transcript readback through CodingAgentService.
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
    // Also verify Resume of existing CONV_B in a fresh Session + transcript readback.
    let resume_session = SessionRef {
        agent_id: "agent-1".to_string(),
        session: "acp-resume".to_string(),
    };
    let resume_auth = MutationAuthority {
        caller: "agent-1",
        session: &resume_session,
        instance: "inst-1",
    };
    let resume_conv = ConversationRef {
        scope: conv_ref.scope.clone(),
        provider_conversation_id: CONV_B.to_string(),
    };
    let resumed = service
        .enter(
            &resume_auth,
            &EnterTarget {
                session: resume_session.clone(),
                expected_session_instance_id: "inst-1".to_string(),
                provider_id: AGY_PROVIDER_ID.to_string(),
                mode: EnterMode::Resume {
                    conversation_ref: resume_conv.clone(),
                },
            },
            "req-enter-resume-b",
        )
        .await
        .unwrap();
    let resumed_rt = match resumed {
        EnterOutcome::Entered {
            runtime_ref,
            conversation_ref: Some(c),
        } => {
            assert_eq!(c, resume_conv);
            *runtime_ref
        }
        other => panic!("expected Entered with resumed conv, got {other:?}"),
    };
    let resumed_guarded = GuardedRuntime {
        runtime_ref: resumed_rt,
        expected_conversation_ref: Some(resume_conv.clone()),
    };
    assert_eq!(
        service
            .exit(&resume_auth, &resumed_guarded, "req-exit-resumed")
            .await
            .unwrap(),
        ExitOutcome::Exited
    );
    let readback = service
        .messages(&MessageQuery {
            conversation_ref: resume_conv,
            cursor: None,
            limit: Some(10),
        })
        .await
        .unwrap();
    assert_eq!(readback.items.len(), 1);
    assert!(matches!(
        &readback.items[0].blocks[0],
        MessageBlock::Text { text } if text == "existing"
    ));
    let _ = root;
}

#[cfg(unix)]
#[tokio::test]
async fn sc02_acp_enter_pending_auth_failure_and_idempotent_retry() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("antigravity-cli");
    fs::create_dir_all(&root).unwrap();

    // Script that supports MOCK_INIT_DELAY_MS and MOCK_AUTH_FAIL=1 and counts launches.
    let launch_log = dir.path().join("launches.log");
    let script_path = dir.path().join("mock-agy-sc02");
    let script = format!(
        r#"#!/usr/bin/env python3
import json, os, sys, time
with open({log:?}, "a") as f:
    f.write("launch\n")
delay_ms = int(os.environ.get("MOCK_INIT_DELAY_MS", "0"))
if delay_ms > 0:
    time.sleep(delay_ms / 1000.0)
for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    method = msg.get("method")
    mid = msg.get("id")
    if method == "initialize":
        if os.environ.get("MOCK_AUTH_FAIL") == "1":
            print(json.dumps({{
                "jsonrpc": "2.0",
                "id": mid,
                "error": {{"code": -32001, "message": "Authentication required"}}
            }}), flush=True)
            sys.exit(0)
        print(json.dumps({{
            "jsonrpc": "2.0",
            "id": mid,
            "result": {{
                "protocolVersion": 1,
                "agentInfo": {{"name": "Mock AGY ACP", "version": "0.0.0-test"}},
                "agentCapabilities": {{
                    "loadSession": True,
                    "sessionCapabilities": {{"resume": {{}}, "close": {{}}, "load": {{}}, "list": {{}}}},
                    "promptCapabilities": {{"image": False, "audio": False, "embeddedContext": False}}
                }}
            }}
        }}), flush=True)
    elif method == "session/new":
        print(json.dumps({{
            "jsonrpc": "2.0",
            "id": mid,
            "result": {{"sessionId": "11111111-2222-3333-4444-555555555555"}}
        }}), flush=True)
    elif method == "session/close":
        print(json.dumps({{"jsonrpc": "2.0", "id": mid, "result": {{}}}}), flush=True)
"#,
        log = launch_log.to_string_lossy().to_string()
    );
    fs::write(&script_path, script).unwrap();
    let mut perms = fs::metadata(&script_path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&script_path, perms).unwrap();

    let host = Arc::new(FakeAgyHost::new(root, dir.path().to_path_buf()));
    host.state.lock().await.binary = Some(script_path);
    let provider = Arc::new(AgyProvider::new(host.clone()));
    let service = Arc::new(
        CodingAgentService::new("agent-1", vec![provider as Arc<dyn Provider>], host.clone())
            .unwrap(),
    );

    let session = SessionRef {
        agent_id: "agent-1".to_string(),
        session: "sc02-sess".to_string(),
    };
    let auth = MutationAuthority {
        caller: "agent-1",
        session: &session,
        instance: "inst-1",
    };

    // 1. Auth failure during ACP initialize refuses Forbidden (no false success).
    host.state.lock().await.extra_env = vec![("MOCK_AUTH_FAIL".to_string(), "1".to_string())];
    let auth_err = service
        .enter(
            &auth,
            &EnterTarget {
                session: session.clone(),
                expected_session_instance_id: "inst-1".to_string(),
                provider_id: AGY_PROVIDER_ID.to_string(),
                mode: EnterMode::New,
            },
            "req-auth-fail",
        )
        .await
        .unwrap_err();
    assert_eq!(auth_err, Refusal::Forbidden);
    assert_eq!(
        service
            .status(&session, Some(AGY_PROVIDER_ID))
            .await
            .unwrap()[0]
            .1,
        Discovery::Absent
    );

    // 2. Concurrent enter during startup returns Pending without duplicate launch.
    host.state.lock().await.extra_env = vec![("MOCK_INIT_DELAY_MS".to_string(), "350".to_string())];
    let _ = fs::remove_file(&launch_log);
    let target = EnterTarget {
        session: session.clone(),
        expected_session_instance_id: "inst-1".to_string(),
        provider_id: AGY_PROVIDER_ID.to_string(),
        mode: EnterMode::New,
    };
    let svc1 = Arc::clone(&service);
    let t1 = target.clone();
    let s1 = session.clone();
    let first = tokio::spawn(async move {
        let a1 = MutationAuthority {
            caller: "agent-1",
            session: &s1,
            instance: "inst-1",
        };
        svc1.enter(&a1, &t1, "req-enter-1").await
    });
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    let during = service
        .enter(&auth, &target, "req-enter-concurrent")
        .await
        .unwrap();
    assert_eq!(during, EnterOutcome::Pending);

    let entered = first.await.unwrap().unwrap();
    let (rt, conv) = match entered {
        EnterOutcome::Entered {
            runtime_ref,
            conversation_ref: Some(conv),
        } => (*runtime_ref, conv),
        other => panic!("expected Entered, got {other:?}"),
    };

    // 3. Idempotent retry with same request_id replays Entered without launching again.
    let replayed = service.enter(&auth, &target, "req-enter-1").await.unwrap();
    assert_eq!(
        replayed,
        EnterOutcome::Entered {
            runtime_ref: Box::new(rt.clone()),
            conversation_ref: Some(conv.clone()),
        }
    );
    let launches = fs::read_to_string(&launch_log).unwrap();
    assert_eq!(
        launches.lines().count(),
        1,
        "must launch ACP child exactly once across concurrent Pending and idempotent retry"
    );

    // Clean exit.
    assert_eq!(
        service
            .exit(
                &auth,
                &GuardedRuntime {
                    runtime_ref: rt,
                    expected_conversation_ref: Some(conv),
                },
                "req-exit-sc02",
            )
            .await
            .unwrap(),
        ExitOutcome::Exited
    );
}

#[tokio::test]
async fn slow_acp_handshake_yields_pending_then_converges_and_cleans_up_on_detached_failure() {
    use nession_coding_agent::ObservationSource;
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().unwrap();
    let app_root = tmp.path().join("app-data");
    fs::create_dir_all(app_root.join("conversations")).unwrap();
    let cwd = tmp.path().join("workspace");
    fs::create_dir_all(&cwd).unwrap();
    let launch_log = tmp.path().join("launches.log");
    let script_path = tmp.path().join("mock-slow-acp.py");
    let script = format!(
        r#"#!/usr/bin/env python3
import json, os, sys, time
with open({log:?}, "a", encoding="utf-8") as f:
    f.write("launch\n")
delay_ms = int(os.environ.get("MOCK_INIT_DELAY_MS", "0"))
auth_fail = os.environ.get("MOCK_AUTH_FAIL", "0") == "1"
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    mid = req.get("id")
    method = req.get("method")
    if method == "initialize":
        if delay_ms > 0:
            time.sleep(delay_ms / 1000.0)
        if auth_fail:
            print(json.dumps({{
                "jsonrpc": "2.0",
                "id": mid,
                "error": {{"code": -32000, "message": "Authentication required"}}
            }}), flush=True)
            sys.exit(0)
        print(json.dumps({{
            "jsonrpc": "2.0",
            "id": mid,
            "result": {{"protocolVersion": 1, "agentCapabilities": {{"loadSession": True}}}}
        }}), flush=True)
    elif method == "session/new":
        print(json.dumps({{
            "jsonrpc": "2.0",
            "id": mid,
            "result": {{"sessionId": "22222222-3333-4444-5555-666666666666"}}
        }}), flush=True)
    elif method == "session/prompt":
        print(json.dumps({{
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {{
                "sessionId": "22222222-3333-4444-5555-666666666666",
                "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": "OK"}}}}
            }}
        }}), flush=True)
        print(json.dumps({{
            "jsonrpc": "2.0",
            "id": mid,
            "result": {{"stopReason": "end_turn"}}
        }}), flush=True)
    elif method == "session/close":
        print(json.dumps({{"jsonrpc": "2.0", "id": mid, "result": {{}}}}), flush=True)
"#,
        log = launch_log.to_string_lossy().to_string()
    );
    fs::write(&script_path, script).unwrap();
    let mut perms = fs::metadata(&script_path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&script_path, perms).unwrap();

    let session = SessionRef {
        agent_id: "agent-1".to_string(),
        session: "slow-acp-sess".to_string(),
    };

    let host = Arc::new(FakeAgyHost::new(app_root, cwd));
    host.state.lock().await.binary = Some(script_path);
    // Configure a slow ACP initialize handshake (450ms) with a short inline
    // wait budget (100ms) so enter() deterministically yields Pending before
    // the RPC deadline while detached startup completes in the background.
    host.state.lock().await.extra_env = vec![("MOCK_INIT_DELAY_MS".to_string(), "450".to_string())];

    let provider = Arc::new(
        AgyProvider::new(Arc::clone(&host) as Arc<dyn AgyHost>)
            .with_enter_inline_wait(std::time::Duration::from_millis(100)),
    );
    let service = CodingAgentService::new(
        "agent-1",
        vec![provider as Arc<dyn Provider>],
        Arc::clone(&host) as Arc<dyn HistoryScopeResolver>,
    )
    .unwrap();
    let auth = MutationAuthority {
        caller: "agent-1",
        session: &session,
        instance: "inst-1",
    };
    let target = EnterTarget {
        session: session.clone(),
        expected_session_instance_id: "inst-1".to_string(),
        provider_id: AGY_PROVIDER_ID.to_string(),
        mode: EnterMode::New,
    };

    // 1. Slow handshake returns Pending cleanly instead of blocking until timeout.
    let first = service
        .enter(&auth, &target, "req-slow-enter-1")
        .await
        .unwrap();
    assert_eq!(first, EnterOutcome::Pending);

    // 2. While detached startup is in flight, status() reports Present/Waiting(starting_acp)
    //    rather than Absent, and mutation on the provisional ref is fenced (Unsupported).
    let during_status = service
        .status(&session, Some(AGY_PROVIDER_ID))
        .await
        .unwrap();
    let starting_obs = match &during_status[0].1 {
        Discovery::Present { observation } => observation.as_ref().clone(),
        other => panic!("expected Present(Waiting/starting_acp) during startup, got {other:?}"),
    };
    assert_eq!(starting_obs.process, ProcessPresence::Running);
    assert_eq!(starting_obs.activity, RuntimeActivity::Waiting);
    assert_eq!(starting_obs.waiting_reason.as_deref(), Some("starting_acp"));
    assert_eq!(starting_obs.binding, Binding::Unbound);
    assert_eq!(starting_obs.source, ObservationSource::Provider);

    // Concurrent enter during detached startup returns Pending without duplicate launch.
    let concurrent = service
        .enter(&auth, &target, "req-slow-enter-concurrent")
        .await
        .unwrap();
    assert_eq!(concurrent, EnterOutcome::Pending);

    // Provisional starting runtime_ref cannot be used for submit (ownership fencing).
    let submit_while_starting = service
        .submit(
            &auth,
            &GuardedRuntime {
                runtime_ref: starting_obs.runtime_ref.clone(),
                expected_conversation_ref: None,
            },
            "req-submit-while-starting",
            "hello",
        )
        .await;
    assert_eq!(submit_while_starting, Err(Refusal::Unsupported));

    // 3. Poll status() until detached handshake finishes and converges to Idle + Verified.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    let (rt, conv) = loop {
        let st = service
            .status(&session, Some(AGY_PROVIDER_ID))
            .await
            .unwrap();
        if let Discovery::Present { observation } = &st[0].1 {
            if observation.activity == RuntimeActivity::Idle {
                if let Binding::Verified { conversation_ref } = &observation.binding {
                    break (observation.runtime_ref.clone(), conversation_ref.clone());
                }
            }
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "detached AGY ACP startup did not converge to Idle + Verified"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    };

    // Only one ACP child was spawned across Pending + concurrent enter.
    let launches = fs::read_to_string(&launch_log).unwrap();
    assert_eq!(launches.lines().count(), 1);

    // 4. Native submit succeeds on the converged runtime_ref + conversation_ref.
    let submit = service
        .submit(
            &auth,
            &GuardedRuntime {
                runtime_ref: rt.clone(),
                expected_conversation_ref: Some(conv.clone()),
            },
            "req-submit-after-pending",
            "hello after pending",
        )
        .await
        .unwrap();
    assert!(matches!(
        submit,
        SubmitOutcome::Accepted {
            conversation_ref: ref c,
            ..
        } if c == &conv
    ));

    // Clean exit.
    assert_eq!(
        service
            .exit(
                &auth,
                &GuardedRuntime {
                    runtime_ref: rt,
                    expected_conversation_ref: Some(conv),
                },
                "req-exit-after-pending",
            )
            .await
            .unwrap(),
        ExitOutcome::Exited
    );
    assert_eq!(
        service
            .status(&session, Some(AGY_PROVIDER_ID))
            .await
            .unwrap()[0]
            .1,
        Discovery::Absent
    );

    // 5. Detached startup failure cleans up the starting slot without leaking
    //    or stranding the session in permanent Pending.
    host.state.lock().await.extra_env = vec![
        ("MOCK_INIT_DELAY_MS".to_string(), "250".to_string()),
        ("MOCK_AUTH_FAIL".to_string(), "1".to_string()),
    ];
    let pending_fail = service
        .enter(&auth, &target, "req-slow-fail-1")
        .await
        .unwrap();
    assert_eq!(pending_fail, EnterOutcome::Pending);

    let fail_deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let st = service
            .status(&session, Some(AGY_PROVIDER_ID))
            .await
            .unwrap();
        if st[0].1 == Discovery::Absent {
            break;
        }
        assert!(
            tokio::time::Instant::now() < fail_deadline,
            "failed detached startup did not clean up starting slot"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}
