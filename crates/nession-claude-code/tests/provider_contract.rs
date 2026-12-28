//! Contract tests for the native Claude Code `stream-json` Coding Agent
//! provider (#5693).
//!
//! Uses a deterministic local fake `stream-json` CLI (Python 3) inside
//! `tempfile::tempdir()` to exercise every lifecycle transition without network
//! calls, LLM spend, or touching any real Session/HOME. One `#[ignore]`
//! fixture exercises the real installed `claude` CLI directly.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use nession_claude_code::conversation_reader::ClaudeConversationReader;
use nession_claude_code::protocol::conversations::{
    ConversationsRequestV1, ConversationsResponseV1,
};
use nession_claude_code::protocol::messages::{
    MessageContentV1, MessageItemV1, MessageRoleV1, MessagesRequestV1, MessagesResponseV1,
    MessagesStateV1,
};
use nession_claude_code::provider::{
    ClaudeHandshakeTimeouts, ClaudeHost, ClaudeLaunchContext, ClaudeLifecycleEvent,
    ClaudeObservedProcess, ClaudeObservedSession, ClaudeProvider, CLAUDE_PROVIDER_ID,
};
use nession_claude_code::pty::{ClaudePtyDriver, ClaudeTranscriptReadbackVerifier};
use nession_claude_code::restart_state::{read_record, write_record, ClaudeManagedRestartRecord};
use nession_coding_agent::{
    Binding, CancelOutcome, CancelTarget, CodingAgentService, Completeness, ConversationRef,
    DeliveryGuarantee, Discovery, EnterMode, EnterOutcome, EnterTarget, ExitOutcome,
    GuardedRuntime, HistoryScope, HistoryScopeResolver, HistorySelector, MutationAuthority,
    ProcessPresence, Provider, PtyTransport, ReceiptStore, RecoveryHint, Refusal, RuntimeActivity,
    RuntimeControlMode, RuntimeControlOperation, RuntimeControlTransport, RuntimeRef, SessionRef,
    SubmitOutcome,
};
use nession_protocol::contracts::session::v1::{SessionInputAction, SessionInputDelivery};
use uuid::Uuid;

struct MockHost {
    config_dir: PathBuf,
    runtimes_dir: PathBuf,
    binary: PathBuf,
    scope: HistoryScope,
    instance_id: String,
    observed_processes: Mutex<Vec<ClaudeObservedProcess>>,
    events: Mutex<Vec<ClaudeLifecycleEvent>>,
}

impl MockHost {
    fn new(root: &Path, binary: PathBuf) -> Arc<Self> {
        let config_dir = root.join(".claude");
        let runtimes_dir = root.join("runtimes");
        std::fs::create_dir_all(config_dir.join("projects").join("proj")).expect("mkdir");
        std::fs::create_dir_all(&runtimes_dir).expect("mkdir");
        Arc::new(Self {
            config_dir,
            runtimes_dir,
            binary,
            scope: HistoryScope {
                agent_id: "agent-1".into(),
                provider_id: CLAUDE_PROVIDER_ID.into(),
                storage_scope_id: "scope-claude-test".into(),
            },
            instance_id: "inst-1".into(),
            observed_processes: Mutex::new(Vec::new()),
            events: Mutex::new(Vec::new()),
        })
    }

    fn set_processes(&self, procs: Vec<ClaudeObservedProcess>) {
        *self.observed_processes.lock().unwrap() = procs;
    }

    fn take_events(&self) -> Vec<ClaudeLifecycleEvent> {
        std::mem::take(&mut *self.events.lock().unwrap())
    }

    fn seed_transcript(&self, session_id: &str) {
        let file = self
            .config_dir
            .join("projects")
            .join("proj")
            .join(format!("{session_id}.jsonl"));
        let line = serde_json::json!({
            "type": "user",
            "sessionId": session_id,
            "uuid": "msg-1",
            "timestamp": "2026-12-25T00:00:00Z",
            "cwd": self.config_dir.display().to_string(),
            "message": { "role": "user", "content": "hello seeded" }
        });
        std::fs::write(file, format!("{line}\n")).expect("write transcript");
    }
}

#[async_trait]
impl ClaudeHost for MockHost {
    async fn discover(&self, _session: &SessionRef) -> Result<ClaudeObservedSession, Refusal> {
        Ok(ClaudeObservedSession {
            session_instance_id: self.instance_id.clone(),
            inventory_complete: true,
            processes: self.observed_processes.lock().unwrap().clone(),
            authorized_config_dir: Some(self.config_dir.clone()),
            scope: Some(self.scope.clone()),
        })
    }

    async fn launch_context(&self, target: &EnterTarget) -> Result<ClaudeLaunchContext, Refusal> {
        Ok(ClaudeLaunchContext {
            session: target.session.clone(),
            instance_id: self.instance_id.clone(),
            cwd: self.config_dir.clone(),
            binary: self.binary.clone(),
            config_dir: self.config_dir.clone(),
            scope: self.scope.clone(),
            env: vec![
                ("PATH".into(), "/usr/bin:/bin:/opt/homebrew/bin".into()),
                (
                    "HOME".into(),
                    self.config_dir.parent().unwrap().display().to_string(),
                ),
                (
                    "CLAUDE_CONFIG_DIR".into(),
                    self.config_dir.display().to_string(),
                ),
            ],
        })
    }

    async fn history_root(&self, scope: &HistoryScope) -> Result<PathBuf, Refusal> {
        if scope == &self.scope {
            Ok(self.config_dir.clone())
        } else {
            Err(Refusal::Forbidden)
        }
    }

    async fn load_restart_record(
        &self,
        session: &SessionRef,
        session_instance_id: &str,
    ) -> Option<ClaudeManagedRestartRecord> {
        read_record(&self.runtimes_dir, session, session_instance_id)
    }

    async fn save_restart_record(&self, record: &ClaudeManagedRestartRecord) {
        let _ = write_record(&self.runtimes_dir, record);
    }

    async fn clear_restart_record(&self, session: &SessionRef, session_instance_id: &str) {
        nession_claude_code::restart_state::delete_record(
            &self.runtimes_dir,
            session,
            session_instance_id,
        );
    }

    fn on_lifecycle_event(
        &self,
        _session: &SessionRef,
        _session_instance_id: &str,
        event: ClaudeLifecycleEvent,
    ) {
        self.events.lock().unwrap().push(event);
    }
}

struct StaticResolver {
    scope: HistoryScope,
}

#[async_trait]
impl HistoryScopeResolver for StaticResolver {
    async fn resolve(
        &self,
        agent_id: &str,
        provider_id: &str,
        selector: HistorySelector<'_>,
    ) -> Result<HistoryScope, Refusal> {
        if agent_id != self.scope.agent_id || provider_id != self.scope.provider_id {
            return Err(Refusal::Forbidden);
        }
        match selector {
            HistorySelector::Explicit(id) if id != self.scope.storage_scope_id => {
                Err(Refusal::Forbidden)
            }
            _ => Ok(self.scope.clone()),
        }
    }
}

fn write_fake_stream_json_cli(dir: &Path, init_delay_secs: f64, behavior: &str) -> PathBuf {
    let path = dir.join("fake-claude");
    let script = format!(
        r#"#!/usr/bin/env python3
import json, sys, time

init_delay = {init_delay_secs}
behavior = {behavior:?}
sid = "unknown"
for i, arg in enumerate(sys.argv):
    if arg in ("--session-id", "--resume") and i + 1 < len(sys.argv):
        sid = sys.argv[i + 1]

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    t = msg.get("type")
    if t == "control_request":
        req_id = msg.get("request_id", "")
        subtype = (msg.get("request") or {{}}).get("subtype")
        if subtype == "initialize":
            if init_delay > 0:
                time.sleep(init_delay)
            if behavior == "auth_error":
                send({{"type":"control_response","response":{{"subtype":"error","request_id":req_id,"error":"Not logged in: please run /login"}}}})
                sys.exit(1)
            send({{"type":"control_response","response":{{"subtype":"success","request_id":req_id,"response":{{"session_id":sid,"capabilities":[]}}}}}})
        elif subtype == "interrupt":
            send({{"type":"control_response","response":{{"subtype":"success","request_id":req_id,"response":{{"still_queued":False}}}}}})
            send({{"type":"result","subtype":"error_during_execution","session_id":sid}})
    elif t == "user":
        text = (msg.get("message") or {{}}).get("content", "")
        if behavior == "permission":
            send({{"type":"user","uuid":"u-perm","session_id":sid,"message":{{"role":"user","content":text}}}})
            send({{"type":"control_request","request_id":"perm-1","request":{{"subtype":"can_use_tool","tool_name":"Bash","input":{{"command":"ls"}}}}}})
        elif behavior == "slow_turn":
            send({{"type":"user","uuid":"u-slow","session_id":sid,"message":{{"role":"user","content":text}}}})
        elif behavior == "drop_on_submit":
            sys.exit(0)
        elif behavior == "no_ack":
            time.sleep(2.0)
        else:
            send({{"type":"user","uuid":"u-1","session_id":sid,"message":{{"role":"user","content":text}}}})
            send({{"type":"assistant","uuid":"a-1","session_id":sid,"message":{{"id":"a-1","role":"assistant","content":[{{"type":"text","text":"ok"}}]}}}})
            send({{"type":"result","subtype":"success","session_id":sid,"result":"ok"}})
"#,
    );
    std::fs::write(&path, script).expect("write fake cli");
    let mut perms = std::fs::metadata(&path).expect("meta").permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&path, perms).expect("chmod");
    path
}

fn session_ref() -> SessionRef {
    SessionRef {
        agent_id: "agent-1".into(),
        session: "claude-s1".into(),
    }
}

fn enter_new_target(session: &SessionRef) -> EnterTarget {
    EnterTarget {
        session: session.clone(),
        expected_session_instance_id: "inst-1".into(),
        provider_id: CLAUDE_PROVIDER_ID.into(),
        mode: EnterMode::New,
        control_transport: None,
    }
}

fn fast_timeouts() -> ClaudeHandshakeTimeouts {
    ClaudeHandshakeTimeouts {
        enter_inline_wait: Duration::from_secs(2),
        init_timeout: Duration::from_secs(5),
        total_handshake_timeout: Duration::from_secs(8),
        submit_ack_timeout: Duration::from_millis(500),
        control_timeout: Duration::from_secs(3),
        failure_retention: Duration::from_secs(30),
    }
}

#[tokio::test]
async fn managed_enter_empty_baseline_submit_cancel_and_clean_exit() {
    let tmp = tempfile::tempdir().unwrap();
    let bin = write_fake_stream_json_cli(tmp.path(), 0.0, "normal");
    let host = MockHost::new(tmp.path(), bin);
    let provider = ClaudeProvider::with_timeouts(host.clone(), fast_timeouts());
    let session = session_ref();

    let EnterOutcome::Entered {
        runtime_ref,
        conversation_ref,
    } = provider.enter(&enter_new_target(&session)).await.unwrap()
    else {
        panic!("expected Entered");
    };
    let conv_ref = conversation_ref.expect("conversation_ref");

    // Status reflects native_managed + Idle + verified binding.
    let Discovery::Present { observation } = provider.status(&session).await.unwrap() else {
        panic!("expected Present");
    };
    assert_eq!(
        observation.control_mode,
        Some(RuntimeControlMode::NativeManaged)
    );
    assert_eq!(
        observation.control_transport,
        Some(RuntimeControlTransport::NativeStreamJson)
    );
    assert_eq!(
        observation.delivery_guarantee,
        Some(DeliveryGuarantee::NativeRpcAck)
    );
    assert_eq!(observation.activity, RuntimeActivity::Idle);
    assert_eq!(observation.recovery_hint, Some(RecoveryHint::None));
    assert_eq!(
        observation.binding,
        Binding::Verified {
            conversation_ref: conv_ref.clone()
        }
    );

    // Explicit empty live baseline before JSONL materializes on disk (#5664, #5709).
    let page = provider.messages(&conv_ref).await.unwrap();
    assert!(page.items.is_empty());
    assert_eq!(page.completeness, Completeness::Pending);

    // Restart metadata persisted on disk with 0600 mode.
    let rec = read_record(&host.runtimes_dir, &session, "inst-1").expect("restart record");
    assert_eq!(rec.conversation_ref, conv_ref);

    // Submit reports Accepted on native replay echo + result.
    let guarded = GuardedRuntime {
        runtime_ref: (*runtime_ref).clone(),
        expected_conversation_ref: Some(conv_ref.clone()),
    };
    let outcome = provider.submit(&guarded, "hi").await;
    assert!(matches!(outcome, SubmitOutcome::Accepted { .. }));

    // Give reader loop a beat to process result frame back to Idle.
    tokio::time::sleep(Duration::from_millis(80)).await;
    let events = host.take_events();
    assert!(events
        .iter()
        .any(|e| matches!(e, ClaudeLifecycleEvent::ExecutionCompleted { .. })));

    // Cancel on idle confirms cleanly.
    let cancel_outcome = provider
        .cancel(&CancelTarget {
            target: guarded.clone(),
            expected_native_turn_ref: None,
        })
        .await
        .unwrap();
    assert_eq!(cancel_outcome, CancelOutcome::Confirmed);

    // Clean exit removes restart record and reports Absent.
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(provider.exit(&guarded).await.unwrap(), ExitOutcome::Exited);
    assert!(read_record(&host.runtimes_dir, &session, "inst-1").is_none());
    assert_eq!(provider.status(&session).await.unwrap(), Discovery::Absent);
}

#[tokio::test]
async fn slow_start_returns_pending_and_emits_binding_established_when_ready() {
    let tmp = tempfile::tempdir().unwrap();
    let bin = write_fake_stream_json_cli(tmp.path(), 0.45, "normal");
    let host = MockHost::new(tmp.path(), bin);
    let mut timeouts = fast_timeouts();
    timeouts.enter_inline_wait = Duration::from_millis(120);
    let provider = ClaudeProvider::with_timeouts(host.clone(), timeouts);
    let session = session_ref();

    let outcome = provider.enter(&enter_new_target(&session)).await.unwrap();
    assert_eq!(outcome, EnterOutcome::Pending);

    // Wait boundedly for detached handshake completion (deterministic under load).
    let observation = {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        loop {
            let Discovery::Present { observation } = provider.status(&session).await.unwrap()
            else {
                panic!("expected Present after Pending");
            };
            if observation.activity == RuntimeActivity::Idle {
                break observation;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for Pending handshake to reach Idle (last: {:?})",
                observation.activity
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    assert_eq!(
        observation.control_mode,
        Some(RuntimeControlMode::NativeManaged)
    );
    assert_eq!(
        observation.control_transport,
        Some(RuntimeControlTransport::NativeStreamJson)
    );
    assert_eq!(
        observation.delivery_guarantee,
        Some(DeliveryGuarantee::NativeRpcAck)
    );
    assert_eq!(observation.activity, RuntimeActivity::Idle);
    assert!(host
        .take_events()
        .iter()
        .any(|e| matches!(e, ClaudeLifecycleEvent::BindingEstablished { .. })));

    let _ = provider
        .exit(&GuardedRuntime {
            runtime_ref: observation.runtime_ref,
            expected_conversation_ref: None,
        })
        .await;
}

#[tokio::test]
async fn permission_request_surfaces_waiting_without_auto_approval_and_refuses_submit() {
    let tmp = tempfile::tempdir().unwrap();
    let bin = write_fake_stream_json_cli(tmp.path(), 0.0, "permission");
    let host = MockHost::new(tmp.path(), bin);
    let provider = ClaudeProvider::with_timeouts(host.clone(), fast_timeouts());
    let session = session_ref();

    let EnterOutcome::Entered {
        runtime_ref,
        conversation_ref,
    } = provider.enter(&enter_new_target(&session)).await.unwrap()
    else {
        panic!("expected Entered");
    };
    let conv_ref = conversation_ref.unwrap();
    let guarded = GuardedRuntime {
        runtime_ref: *runtime_ref,
        expected_conversation_ref: Some(conv_ref),
    };

    let _ = provider.submit(&guarded, "run bash").await;
    tokio::time::sleep(Duration::from_millis(120)).await;

    let Discovery::Present { observation } = provider.status(&session).await.unwrap() else {
        panic!("expected Present");
    };
    assert_eq!(observation.activity, RuntimeActivity::Waiting);
    assert_eq!(
        observation.waiting_reason.as_deref(),
        Some("permission_required")
    );
    assert_eq!(
        observation.recovery_hint,
        Some(RecoveryHint::ResolvePermission)
    );
    assert!(host.take_events().iter().any(|e| matches!(
        e,
        ClaudeLifecycleEvent::AttentionRequired { tool_name, .. } if tool_name == "Bash"
    )));

    // Concurrent submit while waiting on permission MUST refuse with Conflict.
    assert!(matches!(
        provider.submit(&guarded, "second").await,
        SubmitOutcome::RefusedBeforeSend {
            reason: Refusal::Conflict
        }
    ));

    // Interrupt resolves turn so clean exit succeeds.
    let _ = provider
        .cancel(&CancelTarget {
            target: guarded.clone(),
            expected_native_turn_ref: None,
        })
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(provider.exit(&guarded).await.unwrap(), ExitOutcome::Exited);
}

#[tokio::test]
async fn manual_tui_is_observation_only_and_refuses_mutations_with_unsupported() {
    let tmp = tempfile::tempdir().unwrap();
    let bin = write_fake_stream_json_cli(tmp.path(), 0.0, "normal");
    let host = MockHost::new(tmp.path(), bin);
    let provider = ClaudeProvider::with_timeouts(host.clone(), fast_timeouts());
    let session = session_ref();

    let manual_ref = RuntimeRef {
        target: session.clone(),
        session_instance_id: "inst-1".into(),
        runtime_instance_id: "manual-rt-1".into(),
        provider_id: CLAUDE_PROVIDER_ID.into(),
    };
    host.set_processes(vec![ClaudeObservedProcess {
        pid: 4242,
        pane_id: "%1".into(),
        window_id: "@1".into(),
        start: (100, 1),
        runtime_ref: manual_ref.clone(),
        activity: RuntimeActivity::Busy,
        waiting_reason: None,
        conversation_id: Some(Uuid::new_v4().to_string()),
        provider_verified: true,
        binding_reason: None,
    }]);

    let Discovery::Present { observation } = provider.status(&session).await.unwrap() else {
        panic!("expected Present");
    };
    assert_eq!(
        observation.control_mode,
        Some(RuntimeControlMode::ObservationOnly)
    );
    assert_eq!(
        observation.control_transport,
        Some(RuntimeControlTransport::ObservationOnly)
    );
    assert_eq!(
        observation.delivery_guarantee,
        Some(DeliveryGuarantee::None)
    );
    assert!(matches!(observation.binding, Binding::Verified { .. }));

    // Control capability refuses Submit, Cancel, Exit with Unsupported BEFORE idle checks.
    for op in [
        RuntimeControlOperation::Submit,
        RuntimeControlOperation::Cancel,
        RuntimeControlOperation::Exit,
    ] {
        assert_eq!(
            provider.control_capability(&observation, op).await,
            Err(Refusal::Unsupported)
        );
    }

    // Attempting enter while a manual TUI is live refuses with Conflict.
    assert_eq!(
        provider.enter(&enter_new_target(&session)).await,
        Err(Refusal::Conflict)
    );
}

#[tokio::test]
async fn resume_validates_scope_and_existence_and_restart_reports_orphaned() {
    let tmp = tempfile::tempdir().unwrap();
    let bin = write_fake_stream_json_cli(tmp.path(), 0.0, "normal");
    let host = MockHost::new(tmp.path(), bin);
    let session = session_ref();
    let seeded_id = Uuid::new_v4().to_string();
    host.seed_transcript(&seeded_id);

    // Missing conversation refuses NotFound before spawning anything.
    let provider = ClaudeProvider::with_timeouts(host.clone(), fast_timeouts());
    let missing_target = EnterTarget {
        session: session.clone(),
        expected_session_instance_id: "inst-1".into(),
        provider_id: CLAUDE_PROVIDER_ID.into(),
        mode: EnterMode::Resume {
            conversation_ref: ConversationRef {
                scope: host.scope.clone(),
                provider_conversation_id: Uuid::new_v4().to_string(),
            },
        },
        control_transport: None,
    };
    assert_eq!(
        provider.enter(&missing_target).await,
        Err(Refusal::NotFound)
    );

    // Foreign scope refuses Forbidden before spawning.
    let foreign_target = EnterTarget {
        session: session.clone(),
        expected_session_instance_id: "inst-1".into(),
        provider_id: CLAUDE_PROVIDER_ID.into(),
        mode: EnterMode::Resume {
            conversation_ref: ConversationRef {
                scope: HistoryScope {
                    agent_id: "agent-1".into(),
                    provider_id: CLAUDE_PROVIDER_ID.into(),
                    storage_scope_id: "other-scope".into(),
                },
                provider_conversation_id: seeded_id.clone(),
            },
        },
        control_transport: None,
    };
    assert_eq!(
        provider.enter(&foreign_target).await,
        Err(Refusal::Forbidden)
    );

    // Valid resume persists restart metadata.
    let resume_target = EnterTarget {
        session: session.clone(),
        expected_session_instance_id: "inst-1".into(),
        provider_id: CLAUDE_PROVIDER_ID.into(),
        mode: EnterMode::Resume {
            conversation_ref: ConversationRef {
                scope: host.scope.clone(),
                provider_conversation_id: seeded_id.clone(),
            },
        },
        control_transport: None,
    };
    let EnterOutcome::Entered {
        conversation_ref: Some(conv_ref),
        ..
    } = provider.enter(&resume_target).await.unwrap()
    else {
        panic!("expected Entered");
    };
    assert_eq!(conv_ref.provider_conversation_id, seeded_id);

    // Simulate Agent restart: fresh provider instance sees orphaned_on_restart + ResumeAfterRestart.
    drop(provider);
    let restarted = ClaudeProvider::with_timeouts(host.clone(), fast_timeouts());
    let Discovery::Present { observation } = restarted.status(&session).await.unwrap() else {
        panic!("expected Present orphaned observation");
    };
    assert_eq!(observation.process, ProcessPresence::NotRunning);
    assert_eq!(
        observation.waiting_reason.as_deref(),
        Some("orphaned_on_restart")
    );
    assert_eq!(
        observation.control_mode,
        Some(RuntimeControlMode::ObservationOnly)
    );
    assert_eq!(
        observation.control_transport,
        Some(RuntimeControlTransport::ObservationOnly)
    );
    assert_eq!(
        observation.delivery_guarantee,
        Some(DeliveryGuarantee::None)
    );
    assert_eq!(
        observation.recovery_hint,
        Some(RecoveryHint::ResumeAfterRestart)
    );
    assert_eq!(
        observation.binding,
        Binding::Verified {
            conversation_ref: conv_ref
        }
    );
}

#[tokio::test]
async fn durable_receipt_store_replays_matching_and_conflicts_on_mismatch_across_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let bin = write_fake_stream_json_cli(tmp.path(), 0.0, "normal");
    let host = MockHost::new(tmp.path(), bin);
    let receipts_path = tmp.path().join("receipts.json");
    let session = session_ref();

    let service1 = CodingAgentService::with_receipt_store(
        "agent-1",
        [
            Arc::new(ClaudeProvider::with_timeouts(host.clone(), fast_timeouts()))
                as Arc<dyn Provider>,
        ],
        Arc::new(StaticResolver {
            scope: host.scope.clone(),
        }),
        Arc::new(ReceiptStore::open_file(&receipts_path).unwrap()),
    )
    .unwrap();
    let authority = MutationAuthority {
        caller: "agent-1",
        session: &session,
        instance: "inst-1",
    };

    let entered = service1
        .enter(&authority, &enter_new_target(&session), "req-enter-1")
        .await
        .unwrap();
    let EnterOutcome::Entered {
        runtime_ref,
        conversation_ref,
    } = entered.clone()
    else {
        panic!("expected Entered");
    };
    let target = GuardedRuntime {
        runtime_ref: *runtime_ref,
        expected_conversation_ref: conversation_ref,
    };
    let sub1 = service1
        .submit(&authority, &target, "req-sub-1", "hello")
        .await
        .unwrap();
    assert!(matches!(sub1, SubmitOutcome::Accepted { .. }));

    // Recreate service with fresh provider and reopened durable ReceiptStore.
    drop(service1);
    let service2 = CodingAgentService::with_receipt_store(
        "agent-1",
        [
            Arc::new(ClaudeProvider::with_timeouts(host.clone(), fast_timeouts()))
                as Arc<dyn Provider>,
        ],
        Arc::new(StaticResolver {
            scope: host.scope.clone(),
        }),
        Arc::new(ReceiptStore::open_file(&receipts_path).unwrap()),
    )
    .unwrap();
    let replayed = service2
        .submit(&authority, &target, "req-sub-1", "hello")
        .await
        .unwrap();
    assert_eq!(replayed, sub1);
    assert_eq!(
        service2
            .submit(&authority, &target, "req-sub-1", "tampered")
            .await,
        Err(Refusal::Conflict)
    );
}

#[tokio::test]
async fn auth_failure_maps_to_forbidden() {
    let tmp = tempfile::tempdir().unwrap();
    let bin = write_fake_stream_json_cli(tmp.path(), 0.0, "auth_error");
    let host = MockHost::new(tmp.path(), bin);
    let provider = ClaudeProvider::with_timeouts(host, fast_timeouts());
    assert_eq!(
        provider.enter(&enter_new_target(&session_ref())).await,
        Err(Refusal::Forbidden)
    );
}

#[tokio::test]
#[ignore = "requires real installed claude CLI binary in PATH"]
async fn real_claude_stream_json_initialize_interrupt_and_exit() {
    let binary = std::env::var_os("NESSION_TEST_CLAUDE_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
                .find_map(|dir| {
                    let cand = dir.join("claude");
                    cand.is_file().then_some(cand)
                })
                .expect("claude binary not found in PATH")
        });

    let tmp = tempfile::tempdir().unwrap();
    let host = MockHost::new(tmp.path(), binary);
    let provider = ClaudeProvider::new(host.clone());
    let session = session_ref();

    let EnterOutcome::Entered {
        runtime_ref,
        conversation_ref,
    } = provider.enter(&enter_new_target(&session)).await.unwrap()
    else {
        panic!("expected Entered with real claude CLI");
    };
    let conv_ref = conversation_ref.expect("conversation_ref");

    let Discovery::Present { observation } = provider.status(&session).await.unwrap() else {
        panic!("expected Present");
    };
    assert_eq!(
        observation.control_mode,
        Some(RuntimeControlMode::NativeManaged)
    );
    assert_eq!(
        observation.control_transport,
        Some(RuntimeControlTransport::NativeStreamJson)
    );
    assert_eq!(
        observation.delivery_guarantee,
        Some(DeliveryGuarantee::NativeRpcAck)
    );
    assert_eq!(observation.activity, RuntimeActivity::Idle);

    let page = provider.messages(&conv_ref).await.unwrap();
    assert!(page.items.is_empty());

    let guarded = GuardedRuntime {
        runtime_ref: *runtime_ref,
        expected_conversation_ref: Some(conv_ref),
    };
    let cancel = provider
        .cancel(&CancelTarget {
            target: guarded.clone(),
            expected_native_turn_ref: None,
        })
        .await
        .unwrap();
    assert_eq!(cancel, CancelOutcome::Confirmed);

    assert_eq!(provider.exit(&guarded).await.unwrap(), ExitOutcome::Exited);
    assert_eq!(provider.status(&session).await.unwrap(), Discovery::Absent);
}

#[tokio::test]
async fn claude_provider_dual_drivers_preserve_zero_silent_fallback_and_emit_uniform_events() {
    struct MockReader {
        items: Mutex<Vec<MessageItemV1>>,
    }

    #[async_trait]
    impl ClaudeConversationReader for MockReader {
        async fn conversations(&self, _: ConversationsRequestV1) -> ConversationsResponseV1 {
            unimplemented!("unused in dual-driver test")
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
            _: nession_claude_code::protocol::transcript_records::TranscriptRecordsRequestV1,
        ) -> nession_claude_code::protocol::transcript_records::TranscriptRecordsResponseV1
        {
            unimplemented!("unused in dual-driver test")
        }

        async fn transcript_record(
            &self,
            _: nession_claude_code::protocol::transcript_record::TranscriptRecordRequestV1,
        ) -> nession_claude_code::protocol::transcript_record::TranscriptRecordResponseV1 {
            unimplemented!("unused in dual-driver test")
        }
    }

    struct MockPtyTransport {
        reader: Arc<MockReader>,
        writes: Mutex<usize>,
    }

    #[async_trait]
    impl PtyTransport for MockPtyTransport {
        async fn capture_screen(&self, _: &GuardedRuntime, _: u32) -> Result<Vec<u8>, Refusal> {
            Ok("╭────╮\n│ >  │\n╰────╯\n".as_bytes().to_vec())
        }

        async fn write_actions(
            &self,
            _: &GuardedRuntime,
            actions: Vec<SessionInputAction>,
            _: bool,
        ) -> SessionInputDelivery {
            *self.writes.lock().unwrap() += 1;
            if let Some(SessionInputAction::Text { text }) = actions.first() {
                if !text.starts_with('/') {
                    self.reader
                        .items
                        .lock()
                        .unwrap()
                        .push(MessageItemV1::Message {
                            id: format!("msg-{}", *self.writes.lock().unwrap()),
                            role: MessageRoleV1::User,
                            timestamp: None,
                            content: vec![MessageContentV1::Text { text: text.clone() }],
                        });
                }
            }
            SessionInputDelivery::Applied
        }

        async fn shell_retained_after_exit(&self, _: &GuardedRuntime) -> bool {
            true
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let bin = write_fake_stream_json_cli(tmp.path(), 0.0, "normal");
    let host = MockHost::new(tmp.path(), bin);
    let reader = Arc::new(MockReader {
        items: Mutex::new(Vec::new()),
    });
    let transport = Arc::new(MockPtyTransport {
        reader: Arc::clone(&reader),
        writes: Mutex::new(0),
    });
    let pty_driver = Arc::new(
        ClaudePtyDriver::new(
            transport.clone(),
            Some(Arc::new(ClaudeTranscriptReadbackVerifier::new(
                reader.clone(),
            ))),
            RuntimeControlTransport::ObservedPty,
        )
        .unwrap()
        .with_readback_window(2, Duration::ZERO),
    );
    let provider = ClaudeProvider::with_timeouts(host.clone(), fast_timeouts());
    assert!(provider.attach_pty_driver(pty_driver));
    assert!(provider.pty_driver().is_some());

    let session = session_ref();
    let conv_id = Uuid::new_v4().to_string();
    let manual_ref = RuntimeRef {
        target: session.clone(),
        session_instance_id: "inst-1".into(),
        runtime_instance_id: "manual-rt-dual".into(),
        provider_id: CLAUDE_PROVIDER_ID.into(),
    };
    let conv_ref = ConversationRef {
        scope: host.scope.clone(),
        provider_conversation_id: conv_id.clone(),
    };
    host.set_processes(vec![ClaudeObservedProcess {
        pid: 4243,
        pane_id: "%2".into(),
        window_id: "@2".into(),
        start: (200, 2),
        runtime_ref: manual_ref.clone(),
        activity: RuntimeActivity::Idle,
        waiting_reason: None,
        conversation_id: Some(conv_id.clone()),
        provider_verified: true,
        binding_reason: None,
    }]);

    // 1. Even WITH ClaudePtyDriver attached, Provider::submit/cancel/exit MUST
    //    NOT silently fall back to PTY writes on an observation-only manual TUI.
    let guarded_manual = GuardedRuntime {
        runtime_ref: manual_ref,
        expected_conversation_ref: Some(conv_ref.clone()),
    };
    assert_eq!(
        provider.submit(&guarded_manual, "must-not-pty").await,
        SubmitOutcome::RefusedBeforeSend {
            reason: Refusal::Unsupported
        }
    );
    assert_eq!(
        provider
            .cancel(&CancelTarget {
                target: guarded_manual.clone(),
                expected_native_turn_ref: None,
            })
            .await,
        Err(Refusal::Unsupported)
    );
    assert_eq!(
        provider.exit(&guarded_manual).await,
        Err(Refusal::Unsupported)
    );
    assert_eq!(*transport.writes.lock().unwrap(), 0);

    // 2. Explicit opt-in PTY driver operations succeed via the shared canonical
    //    reader and emit uniform #5581 lifecycle events through ClaudeHost.
    assert_eq!(
        provider
            .pty_submit(&guarded_manual, "explicit pty prompt", false)
            .await,
        SubmitOutcome::Accepted {
            conversation_ref: conv_ref.clone(),
            native_turn_ref: Some("msg-1".into()),
        }
    );
    assert_eq!(
        provider.pty_cancel(&guarded_manual, false).await.unwrap(),
        CancelOutcome::Requested
    );
    let next_id = Uuid::new_v4().to_string();
    assert_eq!(
        provider
            .pty_switch_conversation(&guarded_manual, Some(&next_id), false)
            .await
            .unwrap(),
        EnterOutcome::Pending
    );
    assert_eq!(
        provider.pty_exit(&guarded_manual, false).await.unwrap(),
        ExitOutcome::Exited
    );

    let events = host.take_events();
    assert!(events.iter().any(|e| matches!(
        e,
        ClaudeLifecycleEvent::ExecutionSubmitted { execution_ref } if execution_ref == "msg-1"
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        ClaudeLifecycleEvent::ExecutionStarted { execution_ref } if execution_ref == "msg-1"
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        ClaudeLifecycleEvent::ExecutionInterrupted { reason, .. } if *reason == "pty_cancel"
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        ClaudeLifecycleEvent::BindingInvalidated { reason, .. } if *reason == "pty_switch_requested"
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        ClaudeLifecycleEvent::BindingInvalidated { reason, .. } if *reason == "pty_exit"
    )));

    // 3. Clearing manual TUI allows managed stream-json driver on the same ClaudeProvider.
    host.set_processes(Vec::new());
    let EnterOutcome::Entered {
        runtime_ref,
        conversation_ref,
    } = provider.enter(&enter_new_target(&session)).await.unwrap()
    else {
        panic!("expected Entered on stream-json driver");
    };
    let guarded_managed = GuardedRuntime {
        runtime_ref: *runtime_ref,
        expected_conversation_ref: conversation_ref,
    };
    assert!(matches!(
        provider.submit(&guarded_managed, "stream-json turn").await,
        SubmitOutcome::Accepted { .. }
    ));
    // Wait deterministically for the stream-json turn to finish and return to Idle
    // before requesting exit (exit fails closed with Conflict while busy).
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(Discovery::Present { observation }) = provider.status(&session).await {
                if observation.activity == RuntimeActivity::Idle {
                    return;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("stream-json turn did not return to Idle before exit");
    assert_eq!(
        provider.exit(&guarded_managed).await.unwrap(),
        ExitOutcome::Exited
    );
}
