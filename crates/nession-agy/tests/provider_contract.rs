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
    agy_runtime_reference, AgyHandshakeTimeouts, AgyHost, AgyLaunchContext, AgyObservedProcess,
    AgyObservedSession, AgyProvider, AGY_PROVIDER_DISPLAY_NAME, AGY_PROVIDER_ID,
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
    restart_records: HashMap<(String, String), nession_agy::restart_state::AgyManagedRestartRecord>,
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
            shared_server_pid: None,
            hook_env_present: true,
            plugin_installed: true,
            process_descendants: Default::default(),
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

    async fn has_competing_tui(
        &self,
        _target_session: &SessionRef,
        _scope: &HistoryScope,
        _target_conversation_id: Option<&str>,
        _strict_unbound_fence: bool,
    ) -> Result<bool, Refusal> {
        Ok(self.state.lock().await.competing_tui)
    }

    async fn load_restart_record(
        &self,
        session: &SessionRef,
        session_instance_id: &str,
    ) -> Option<nession_agy::restart_state::AgyManagedRestartRecord> {
        self.state
            .lock()
            .await
            .restart_records
            .get(&(session.session.clone(), session_instance_id.to_string()))
            .cloned()
    }

    async fn save_restart_record(
        &self,
        record: &nession_agy::restart_state::AgyManagedRestartRecord,
    ) {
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
                control_transport: Some(nession_coding_agent::RuntimeControlTransport::NativeAcp),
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
                control_transport: Some(nession_coding_agent::RuntimeControlTransport::NativeAcp),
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
                control_transport: Some(nession_coding_agent::RuntimeControlTransport::NativeAcp),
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
                control_transport: Some(nession_coding_agent::RuntimeControlTransport::NativeAcp),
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
                control_transport: Some(nession_coding_agent::RuntimeControlTransport::NativeAcp),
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
                control_transport: Some(nession_coding_agent::RuntimeControlTransport::NativeAcp),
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
        control_transport: Some(nession_coding_agent::RuntimeControlTransport::NativeAcp),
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

#[cfg(unix)]
#[allow(clippy::expect_used)]
fn write_slow_mock_acp_script(dir: &Path, launch_log: &Path, pid_log: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let script_path = dir.join("mock-agy-5663");
    let script = format!(
        r#"#!/usr/bin/env python3
import json, os, sys, time

with open({log:?}, "a") as f:
    f.write("launch\n")
with open({pid_log:?}, "a") as f:
    f.write(f"{{os.getpid()}}\n")

def sleep_env(key):
    ms = int(os.environ.get(key, "0"))
    if ms > 0:
        time.sleep(ms / 1000.0)

for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    method = msg.get("method")
    mid = msg.get("id")
    params = msg.get("params", {{}})
    if method == "initialize":
        sleep_env("MOCK_INIT_DELAY_MS")
        if os.environ.get("MOCK_STDERR_AUTH_FAIL") == "1":
            sys.stderr.write("Error: Authentication required - please login\n")
            sys.stderr.flush()
            sys.exit(1)
        if os.environ.get("MOCK_STDERR_CRASH") == "1":
            sys.stderr.write("fatal: upstream transport connection refused\n")
            sys.stderr.flush()
            sys.exit(1)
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
                "agentInfo": {{"name": "Mock AGY ACP 5663", "version": "0.0.0-test"}},
                "agentCapabilities": {{
                    "loadSession": True,
                    "sessionCapabilities": {{"resume": {{}}, "close": {{}}, "load": {{}}, "list": {{}}}},
                    "promptCapabilities": {{"image": False, "audio": False, "embeddedContext": False}}
                }}
            }}
        }}), flush=True)
    elif method == "session/new":
        sleep_env("MOCK_SESSION_DELAY_MS")
        if os.environ.get("MOCK_SESSION_AUTH_FAIL") == "1":
            print(json.dumps({{
                "jsonrpc": "2.0",
                "id": mid,
                "error": {{"code": -32001, "message": "Unauthenticated session/new"}}
            }}), flush=True)
            sys.exit(0)
        print(json.dumps({{
            "jsonrpc": "2.0",
            "id": mid,
            "result": {{"sessionId": "11111111-2222-3333-4444-555555555555"}}
        }}), flush=True)
    elif method == "session/prompt":
        text = params.get("prompt", [{{}}])[0].get("text", "")
        print(json.dumps({{
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {{"sessionId": params.get("sessionId"), "update": {{"text": "ok:" + text}}}}
        }}), flush=True)
        print(json.dumps({{
            "jsonrpc": "2.0",
            "id": mid,
            "result": {{"stopReason": "end_turn"}}
        }}), flush=True)
    elif method == "session/close":
        print(json.dumps({{"jsonrpc": "2.0", "id": mid, "result": {{}}}}), flush=True)
"#,
        log = launch_log.to_string_lossy().to_string(),
        pid_log = pid_log.to_string_lossy().to_string(),
    );
    fs::write(&script_path, script).expect("write mock 5663 script");
    let mut perms = fs::metadata(&script_path)
        .expect("stat mock 5663 script")
        .permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&script_path, perms).expect("chmod mock 5663 script");
    script_path
}

#[cfg(unix)]
fn is_pid_alive(pid: i32) -> bool {
    // SAFETY: `kill(pid, 0)` only probes process existence without sending a signal.
    unsafe { libc::kill(pid, 0) == 0 }
}

#[cfg(unix)]
#[tokio::test]
async fn issue_5663_slow_handshake_hands_off_pending_and_converges_without_timeout() {
    use std::time::{Duration, Instant};

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("antigravity-cli");
    fs::create_dir_all(&root).unwrap();
    write_transcript(
        &root,
        CONV_B,
        &[r#"{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","content":"seed"}"#],
    );

    let launch_log = dir.path().join("launches.log");
    let pid_log = dir.path().join("pids.log");
    let script_path = write_slow_mock_acp_script(dir.path(), &launch_log, &pid_log);

    let host = Arc::new(FakeAgyHost::new(root, dir.path().to_path_buf()));
    {
        let mut st = host.state.lock().await;
        st.binary = Some(script_path);
        st.extra_env = vec![
            ("MOCK_INIT_DELAY_MS".to_string(), "250".to_string()),
            ("MOCK_SESSION_DELAY_MS".to_string(), "250".to_string()),
        ];
    }

    let timeouts = AgyHandshakeTimeouts {
        enter_inline_wait: Duration::from_millis(120),
        init_timeout: Duration::from_secs(5),
        session_timeout: Duration::from_secs(5),
        total_handshake_timeout: Duration::from_secs(10),
        failure_retention: Duration::from_secs(60),
        ..AgyHandshakeTimeouts::default()
    };
    let provider = Arc::new(AgyProvider::with_timeouts(host.clone(), timeouts));
    let service = Arc::new(
        CodingAgentService::new("agent-1", vec![provider as Arc<dyn Provider>], host.clone())
            .unwrap(),
    );

    let session = SessionRef {
        agent_id: "agent-1".to_string(),
        session: "slow-5663".to_string(),
    };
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
        control_transport: Some(nession_coding_agent::RuntimeControlTransport::NativeAcp),
    };

    // 1. Slow cold-start enter returns Pending within enter_inline_wait (never blocks to 15s).
    let started = Instant::now();
    let outcome = service
        .enter(&auth, &target, "op-5663-slow-1")
        .await
        .unwrap();
    assert_eq!(outcome, EnterOutcome::Pending);
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "enter() must hand off to Pending promptly, took {:?}",
        started.elapsed()
    );

    // 2. status() immediately reports the in-flight Pending runtime (NOT silent Absent).
    let pending_status = service
        .status(&session, Some(AGY_PROVIDER_ID))
        .await
        .unwrap();
    let pending_rt = match &pending_status[0].1 {
        Discovery::Present { observation } => {
            assert_eq!(observation.process, ProcessPresence::Running);
            assert_eq!(observation.activity, RuntimeActivity::Waiting);
            assert!(
                matches!(
                    observation.waiting_reason.as_deref(),
                    Some("acp_initializing" | "acp_session_starting")
                ),
                "unexpected waiting_reason: {:?}",
                observation.waiting_reason
            );
            assert_eq!(observation.binding, Binding::Unbound);
            observation.runtime_ref.clone()
        }
        other => panic!("expected Present(Waiting/Unbound) while Pending, got {other:?}"),
    };

    // 3. Duplicate enter with same operation_request_id replays Pending idempotently.
    assert_eq!(
        service
            .enter(&auth, &target, "op-5663-slow-1")
            .await
            .unwrap(),
        EnterOutcome::Pending
    );

    // 4. Duplicate enter with new operation_request_id & same mode returns Pending without spawning a 2nd child.
    assert_eq!(
        service
            .enter(&auth, &target, "op-5663-slow-dup")
            .await
            .unwrap(),
        EnterOutcome::Pending
    );

    // 5. Conflicting enter mode (Resume while New is pending) refuses Conflict.
    let scope = service
        .resolve_history_scope("agent-1", AGY_PROVIDER_ID, HistorySelector::Default)
        .await
        .unwrap();
    let conflict_target = EnterTarget {
        session: session.clone(),
        expected_session_instance_id: "inst-1".to_string(),
        provider_id: AGY_PROVIDER_ID.to_string(),
        mode: EnterMode::Resume {
            conversation_ref: ConversationRef {
                scope,
                provider_conversation_id: CONV_B.to_string(),
            },
        },
        control_transport: Some(nession_coding_agent::RuntimeControlTransport::NativeAcp),
    };
    assert_eq!(
        service
            .enter(&auth, &conflict_target, "op-5663-conflict-mode")
            .await
            .unwrap_err(),
        Refusal::Conflict
    );

    // 6. submit() while Pending refuses Conflict.
    assert_eq!(
        service
            .submit(
                &auth,
                &GuardedRuntime {
                    runtime_ref: pending_rt.clone(),
                    expected_conversation_ref: None,
                },
                "op-submit-while-pending",
                "too early",
            )
            .await
            .unwrap_err(),
        Refusal::Conflict
    );

    // 7. Poll status() until handshake converges to Ready with the EXACT SAME runtime_ref & Verified conversation.
    let mut converged = None;
    for _ in 0..60 {
        let rows = service
            .status(&session, Some(AGY_PROVIDER_ID))
            .await
            .unwrap();
        if let Discovery::Present { observation } = &rows[0].1 {
            if observation.activity == RuntimeActivity::Idle {
                if let Binding::Verified { conversation_ref } = &observation.binding {
                    converged = Some((observation.runtime_ref.clone(), conversation_ref.clone()));
                    break;
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let (ready_rt, conv_ref) = converged.expect("Pending handshake must converge to Idle/Verified");
    assert_eq!(
        ready_rt, pending_rt,
        "runtime_ref must remain identical across Pending -> Ready convergence"
    );
    assert_eq!(conv_ref.provider_conversation_id, CONV_A);

    // 8. Child process was launched exactly once across all duplicate/conflicting requests.
    let launches = fs::read_to_string(&launch_log).unwrap();
    assert_eq!(launches.lines().count(), 1);

    // 9. submit() and exit() succeed on the converged runtime.
    let guarded = GuardedRuntime {
        runtime_ref: ready_rt,
        expected_conversation_ref: Some(conv_ref.clone()),
    };
    let sub = service
        .submit(&auth, &guarded, "op-submit-after-converge", "hello")
        .await
        .unwrap();
    assert!(matches!(sub, SubmitOutcome::Accepted { .. }));
    // Wait for the mock prompt turn to return to Idle before clean exit.
    for _ in 0..40 {
        let rows = service
            .status(&session, Some(AGY_PROVIDER_ID))
            .await
            .unwrap();
        if let Discovery::Present { observation } = &rows[0].1 {
            if observation.activity == RuntimeActivity::Idle {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        service
            .exit(&auth, &guarded, "op-exit-after-converge")
            .await
            .unwrap(),
        ExitOutcome::Exited
    );
}

#[cfg(unix)]
#[tokio::test]
async fn issue_5663_pending_timeout_and_failure_cleanup_distinguish_auth_vs_unavailable() {
    use std::time::Duration;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("antigravity-cli");
    fs::create_dir_all(&root).unwrap();

    let launch_log = dir.path().join("launches.log");
    let pid_log = dir.path().join("pids.log");
    let script_path = write_slow_mock_acp_script(dir.path(), &launch_log, &pid_log);

    let host = Arc::new(FakeAgyHost::new(root, dir.path().to_path_buf()));
    host.state.lock().await.binary = Some(script_path);

    let timeouts = AgyHandshakeTimeouts {
        enter_inline_wait: Duration::from_millis(100),
        init_timeout: Duration::from_millis(600),
        session_timeout: Duration::from_millis(600),
        total_handshake_timeout: Duration::from_millis(700),
        failure_retention: Duration::from_secs(60),
        ..AgyHandshakeTimeouts::default()
    };
    let provider = Arc::new(AgyProvider::with_timeouts(host.clone(), timeouts));
    let service = Arc::new(
        CodingAgentService::new("agent-1", vec![provider as Arc<dyn Provider>], host.clone())
            .unwrap(),
    );

    let session = SessionRef {
        agent_id: "agent-1".to_string(),
        session: "fail-5663".to_string(),
    };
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
        control_transport: Some(nession_coding_agent::RuntimeControlTransport::NativeAcp),
    };

    // Subcase A: Handshake timeout after Pending -> child reaped, status surfaces acp_handshake_timeout.
    host.state.lock().await.extra_env =
        vec![("MOCK_INIT_DELAY_MS".to_string(), "5000".to_string())];
    assert_eq!(
        service.enter(&auth, &target, "op-timeout-1").await.unwrap(),
        EnterOutcome::Pending
    );
    let mut timeout_reason = None;
    for _ in 0..40 {
        let rows = service
            .status(&session, Some(AGY_PROVIDER_ID))
            .await
            .unwrap();
        if let Discovery::Present { observation } = &rows[0].1 {
            if observation.process == ProcessPresence::NotRunning {
                timeout_reason = observation.waiting_reason.clone();
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(timeout_reason.as_deref(), Some("acp_handshake_timeout"));
    let first_pid: i32 = fs::read_to_string(&pid_log)
        .unwrap()
        .lines()
        .last()
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(
        !is_pid_alive(first_pid),
        "timed-out ACP child {first_pid} must be reaped"
    );

    // Subcase B: Auth failure after Pending (via stderr EOF) -> status surfaces acp_auth_failed.
    host.state.lock().await.extra_env = vec![
        ("MOCK_INIT_DELAY_MS".to_string(), "250".to_string()),
        ("MOCK_STDERR_AUTH_FAIL".to_string(), "1".to_string()),
    ];
    assert_eq!(
        service
            .enter(&auth, &target, "op-auth-fail-after-pending")
            .await
            .unwrap(),
        EnterOutcome::Pending
    );
    let mut auth_reason = None;
    for _ in 0..40 {
        let rows = service
            .status(&session, Some(AGY_PROVIDER_ID))
            .await
            .unwrap();
        if let Discovery::Present { observation } = &rows[0].1 {
            if observation.process == ProcessPresence::NotRunning {
                auth_reason = observation.waiting_reason.clone();
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(auth_reason.as_deref(), Some("acp_auth_failed"));

    // Subcase C: Provider crash/unavailable after Pending -> status surfaces acp_provider_unavailable.
    host.state.lock().await.extra_env = vec![
        ("MOCK_INIT_DELAY_MS".to_string(), "250".to_string()),
        ("MOCK_STDERR_CRASH".to_string(), "1".to_string()),
    ];
    assert_eq!(
        service
            .enter(&auth, &target, "op-crash-after-pending")
            .await
            .unwrap(),
        EnterOutcome::Pending
    );
    let mut crash_reason = None;
    for _ in 0..40 {
        let rows = service
            .status(&session, Some(AGY_PROVIDER_ID))
            .await
            .unwrap();
        if let Discovery::Present { observation } = &rows[0].1 {
            if observation.process == ProcessPresence::NotRunning {
                crash_reason = observation.waiting_reason.clone();
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(crash_reason.as_deref(), Some("acp_provider_unavailable"));

    // Subcase D: Fresh enter after failures recovers cleanly (no leaked permits/slots).
    host.state.lock().await.extra_env = vec![];
    let recovered = service
        .enter(&auth, &target, "op-recover-clean")
        .await
        .unwrap();
    let (rt, conv) = match recovered {
        EnterOutcome::Entered {
            runtime_ref,
            conversation_ref: Some(conv),
        } => (*runtime_ref, conv),
        other => panic!("expected fast Entered recovery, got {other:?}"),
    };
    assert_eq!(
        service
            .exit(
                &auth,
                &GuardedRuntime {
                    runtime_ref: rt,
                    expected_conversation_ref: Some(conv),
                },
                "op-exit-recover",
            )
            .await
            .unwrap(),
        ExitOutcome::Exited
    );
}

#[cfg(unix)]
#[tokio::test]
async fn issue_5663_pending_exit_race_and_instance_isolation() {
    use std::time::Duration;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("antigravity-cli");
    fs::create_dir_all(&root).unwrap();

    let launch_log = dir.path().join("launches.log");
    let pid_log = dir.path().join("pids.log");
    let script_path = write_slow_mock_acp_script(dir.path(), &launch_log, &pid_log);

    let host = Arc::new(FakeAgyHost::new(root, dir.path().to_path_buf()));
    {
        let mut st = host.state.lock().await;
        st.binary = Some(script_path);
        st.extra_env = vec![("MOCK_INIT_DELAY_MS".to_string(), "400".to_string())];
    }

    let timeouts = AgyHandshakeTimeouts {
        enter_inline_wait: Duration::from_millis(80),
        init_timeout: Duration::from_secs(5),
        session_timeout: Duration::from_secs(5),
        total_handshake_timeout: Duration::from_secs(10),
        failure_retention: Duration::from_secs(60),
        ..AgyHandshakeTimeouts::default()
    };
    let provider = Arc::new(AgyProvider::with_timeouts(host.clone(), timeouts));
    let service = Arc::new(
        CodingAgentService::new("agent-1", vec![provider as Arc<dyn Provider>], host.clone())
            .unwrap(),
    );

    let session = SessionRef {
        agent_id: "agent-1".to_string(),
        session: "race-5663".to_string(),
    };
    let auth1 = MutationAuthority {
        caller: "agent-1",
        session: &session,
        instance: "inst-1",
    };
    let target1 = EnterTarget {
        session: session.clone(),
        expected_session_instance_id: "inst-1".to_string(),
        provider_id: AGY_PROVIDER_ID.to_string(),
        mode: EnterMode::New,
        control_transport: Some(nession_coding_agent::RuntimeControlTransport::NativeAcp),
    };

    // Subcase A: exit() while Pending cancels handshake, reaps child, and never promotes.
    assert_eq!(
        service
            .enter(&auth1, &target1, "op-exit-race-enter")
            .await
            .unwrap(),
        EnterOutcome::Pending
    );
    // Wait briefly until the mock python process has started and recorded its PID.
    let mut cancelled_pid = None;
    for _ in 0..40 {
        if let Ok(content) = fs::read_to_string(&pid_log) {
            if let Some(pid) = content
                .lines()
                .last()
                .and_then(|l| l.trim().parse::<i32>().ok())
            {
                cancelled_pid = Some(pid);
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let cancelled_pid = cancelled_pid.expect("mock child should record its PID");

    let rows = service
        .status(&session, Some(AGY_PROVIDER_ID))
        .await
        .unwrap();
    let pending_rt = match &rows[0].1 {
        Discovery::Present { observation } => {
            assert_eq!(observation.binding, Binding::Unbound);
            observation.runtime_ref.clone()
        }
        other => panic!("expected Pending observation, got {other:?}"),
    };
    let exited = service
        .exit(
            &auth1,
            &GuardedRuntime {
                runtime_ref: pending_rt,
                expected_conversation_ref: None,
            },
            "op-exit-while-pending",
        )
        .await
        .unwrap();
    assert_eq!(exited, ExitOutcome::Exited);
    assert!(
        !is_pid_alive(cancelled_pid),
        "cancelled Pending child {cancelled_pid} must be reaped"
    );
    // Wait past the original 400ms delay to prove cancelled handshake never resurrects.
    tokio::time::sleep(Duration::from_millis(450)).await;
    assert_eq!(
        service
            .status(&session, Some(AGY_PROVIDER_ID))
            .await
            .unwrap()[0]
            .1,
        Discovery::Absent
    );

    // Subcase B: Session incarnation change (inst-1 -> inst-2) isolates and reaps stale Pending.
    let prior_pid_lines = fs::read_to_string(&pid_log).unwrap().lines().count();
    assert_eq!(
        service
            .enter(&auth1, &target1, "op-inst1-enter")
            .await
            .unwrap(),
        EnterOutcome::Pending
    );
    let mut inst1_pid = None;
    for _ in 0..40 {
        if let Ok(content) = fs::read_to_string(&pid_log) {
            let lines: Vec<&str> = content.lines().collect();
            if lines.len() > prior_pid_lines {
                inst1_pid = lines.last().and_then(|l| l.trim().parse::<i32>().ok());
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let inst1_pid = inst1_pid.expect("inst-1 mock child should record its PID");
    // Simulate tmux session recreation with new instance_id.
    host.state
        .lock()
        .await
        .instance_ids
        .insert(session.session.clone(), "inst-2".to_string());
    assert_eq!(
        service
            .status(&session, Some(AGY_PROVIDER_ID))
            .await
            .unwrap()[0]
            .1,
        Discovery::Absent
    );
    assert!(
        !is_pid_alive(inst1_pid),
        "stale inst-1 Pending child {inst1_pid} must be reaped on instance change"
    );

    // Fresh enter on inst-2 converges cleanly under inst-2.
    host.state.lock().await.extra_env = vec![];
    let auth2 = MutationAuthority {
        caller: "agent-1",
        session: &session,
        instance: "inst-2",
    };
    let target2 = EnterTarget {
        session: session.clone(),
        expected_session_instance_id: "inst-2".to_string(),
        provider_id: AGY_PROVIDER_ID.to_string(),
        mode: EnterMode::New,
        control_transport: Some(nession_coding_agent::RuntimeControlTransport::NativeAcp),
    };
    let entered2 = service
        .enter(&auth2, &target2, "op-inst2-enter")
        .await
        .unwrap();
    let (rt2, conv2) = match entered2 {
        EnterOutcome::Entered {
            runtime_ref,
            conversation_ref: Some(conv),
        } => (*runtime_ref, conv),
        other => panic!("expected Entered on inst-2, got {other:?}"),
    };
    assert_eq!(rt2.session_instance_id, "inst-2");
    assert_eq!(
        service
            .exit(
                &auth2,
                &GuardedRuntime {
                    runtime_ref: rt2,
                    expected_conversation_ref: Some(conv2),
                },
                "op-inst2-exit",
            )
            .await
            .unwrap(),
        ExitOutcome::Exited
    );
    assert!(
        host.load_restart_record(&session, "inst-2").await.is_none(),
        "clean exit must clear persisted AGY restart metadata"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn acp_process_per_session_permission_respond_and_empty_live_baseline() {
    use nession_agy::acp_client::PermissionDecision;
    use nession_coding_agent::{DeliveryGuarantee, RuntimeControlTransport};
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("antigravity-cli");
    let cwd = dir.path().join("work");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&cwd).unwrap();

    let argv_log = dir.path().join("argv.json");
    let script_path = dir.path().join("mock-agy-perm");
    let script = format!(
        r#"#!/usr/bin/env python3
import json, sys

with open({argv_log:?}, "w") as f:
    json.dump(sys.argv[1:], f)

if len(sys.argv) >= 2 and sys.argv[1] == "acp":
    pending_prompt_id = None
    for raw in sys.stdin:
        raw = raw.strip()
        if not raw:
            continue
        msg = json.loads(raw)
        method = msg.get("method")
        mid = msg.get("id")
        if method == "initialize":
            print(json.dumps({{
                "jsonrpc": "2.0",
                "id": mid,
                "result": {{
                    "protocolVersion": 1,
                    "agentInfo": {{"name": "Mock AGY ACP", "version": "1.6.4-test"}},
                    "agentCapabilities": {{
                        "loadSession": True,
                        "sessionCapabilities": {{"resume": {{}}, "close": {{}}, "load": {{}}, "list": {{}}, "fork": {{}}}},
                        "promptCapabilities": {{"image": True, "audio": True, "embeddedContext": True}}
                    }}
                }}
            }}), flush=True)
        elif method == "session/new":
            print(json.dumps({{
                "jsonrpc": "2.0",
                "id": mid,
                "result": {{"sessionId": "{CONV_A}"}}
            }}), flush=True)
        elif method == "session/prompt":
            pending_prompt_id = mid
            print(json.dumps({{
                "jsonrpc": "2.0",
                "id": "perm-42",
                "method": "session/request_permission",
                "params": {{
                    "sessionId": "{CONV_A}",
                    "toolCall": {{"title": "Run cargo test"}},
                    "options": [
                        {{"optionId": "allow-once", "name": "Allow once", "kind": "allow_once"}},
                        {{"optionId": "deny", "name": "Deny", "kind": "reject_once"}}
                    ]
                }}
            }}), flush=True)
        elif method is None and mid == "perm-42" and pending_prompt_id is not None:
            print(json.dumps({{
                "jsonrpc": "2.0",
                "id": pending_prompt_id,
                "result": {{"stopReason": "end_turn"}}
            }}), flush=True)
            pending_prompt_id = None
        elif method == "session/close":
            print(json.dumps({{"jsonrpc": "2.0", "id": mid, "result": {{}}}}), flush=True)
"#
    );
    fs::write(&script_path, script).unwrap();
    let mut perms = fs::metadata(&script_path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&script_path, perms).unwrap();

    let host = Arc::new(FakeAgyHost::new(root.clone(), cwd));
    host.state.lock().await.binary = Some(script_path);
    let provider = Arc::new(AgyProvider::new(host.clone()));
    let service = CodingAgentService::new(
        "agent-1",
        [provider.clone() as Arc<dyn Provider>],
        host.clone(),
    )
    .unwrap();

    let session = SessionRef {
        agent_id: "agent-1".to_string(),
        session: "sess-perm".to_string(),
    };
    let auth = MutationAuthority {
        caller: "operator",
        session: &session,
        instance: "inst-1",
    };

    let entered = service
        .enter(
            &auth,
            &EnterTarget {
                session: session.clone(),
                expected_session_instance_id: "inst-1".to_string(),
                provider_id: AGY_PROVIDER_ID.to_string(),
                mode: EnterMode::New,
                control_transport: Some(nession_coding_agent::RuntimeControlTransport::NativeAcp),
            },
            "op-enter-perm",
        )
        .await
        .unwrap();
    let (runtime_ref, conv_ref) = match entered {
        EnterOutcome::Entered {
            runtime_ref,
            conversation_ref: Some(conv),
        } => (*runtime_ref, conv),
        other => panic!("expected Entered, got {other:?}"),
    };

    // Verify --process-per-session was passed to `agy acp`.
    let argv: Vec<String> = serde_json::from_str(&fs::read_to_string(&argv_log).unwrap()).unwrap();
    assert!(
        argv.iter().any(|a| a == "--process-per-session"),
        "expected --process-per-session in {argv:?}"
    );

    // Status exposes additive control_transport & delivery_guarantee.
    let status = provider.status(&session).await.unwrap();
    match status {
        Discovery::Present { observation } => {
            assert_eq!(
                observation.control_transport,
                Some(RuntimeControlTransport::NativeAcp)
            );
            assert_eq!(
                observation.delivery_guarantee,
                Some(DeliveryGuarantee::NativeRpcAck)
            );
        }
        other => panic!("expected Present, got {other:?}"),
    }

    // Empty live baseline on messages() before any transcript line hits disk.
    let empty_page = service
        .messages(&MessageQuery {
            conversation_ref: conv_ref.clone(),
            cursor: None,
            limit: Some(10),
        })
        .await
        .unwrap();
    assert!(empty_page.items.is_empty());
    assert_eq!(empty_page.completeness, Completeness::Pending);

    // Unknown non-live conversation still returns NotFound.
    let missing_conv = ConversationRef {
        scope: conv_ref.scope.clone(),
        provider_conversation_id: CONV_B.to_string(),
    };
    assert_eq!(
        service
            .messages(&MessageQuery {
                conversation_ref: missing_conv,
                cursor: None,
                limit: Some(10),
            })
            .await
            .err(),
        Some(Refusal::NotFound)
    );

    let guarded = GuardedRuntime {
        runtime_ref: runtime_ref.clone(),
        expected_conversation_ref: Some(conv_ref.clone()),
    };

    // Submit triggers server-initiated session/request_permission ("perm-42").
    let submit = service
        .submit(&auth, &guarded, "op-submit-perm", "run tests")
        .await
        .unwrap();
    assert!(matches!(
        submit,
        SubmitOutcome::Accepted { .. } | SubmitOutcome::InputDispatched
    ));

    let pending_perm = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            if let Some(p) = provider.pending_permission(&session).await {
                break p;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("pending permission request must be persisted");
    assert_eq!(pending_perm.rpc_id, serde_json::json!("perm-42"));
    assert_eq!(pending_perm.options.len(), 2);

    // Mismatched RPC ID fails closed with Conflict.
    assert_eq!(
        provider
            .respond_permission(
                &guarded,
                &serde_json::json!("wrong-id"),
                PermissionDecision::Deny {
                    option_id: None,
                    reason: None,
                },
            )
            .await,
        Err(Refusal::Conflict)
    );

    // Explicit operator allow-once resolves permission and returns runtime to Idle.
    provider
        .respond_permission(
            &guarded,
            &serde_json::json!("perm-42"),
            PermissionDecision::AllowOnce { option_id: None },
        )
        .await
        .unwrap();

    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            if let Discovery::Present { observation } = provider.status(&session).await.unwrap() {
                if observation.activity == RuntimeActivity::Idle
                    && observation.waiting_reason.is_none()
                {
                    break;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("runtime must return to Idle after permission resolution");
    assert!(provider.pending_permission(&session).await.is_none());

    assert_eq!(
        service.exit(&auth, &guarded, "op-exit-perm").await.unwrap(),
        ExitOutcome::Exited
    );
}
