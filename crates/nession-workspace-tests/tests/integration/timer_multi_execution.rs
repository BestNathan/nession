//! Cross-crate integration proofs for `#5771` Timer multi-execution
//! architecture (`worker_execution` v1 & `session_submit_execution` v1) and
//! end-to-end execution lifecycle (SC-01..SC-07).
//!
//! Uses a real `nession-server` WebSocketServer + SQLite (`m024_timer_multi_execution`)
//! paired with deterministic `SessionRuntimeAdapter` fixtures registered inside
//! `#3809`'s single canonical `ExecutorRegistry` — zero real tmux touched.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures_util::{SinkExt, StreamExt};
use nession_agent::timer::executor::{ExecutorCancelOutcome, ExecutorRegistryBuilder};
use nession_agent::timer::executors_v2::{SessionSubmitExecutionHandler, WorkerExecutionHandler};
use nession_agent::timer::run_manager::{SessionInstanceChecker, TimerRunManager};
use nession_agent::timer::session_executor::{
    AdapterSubmitResult, ManagedSessionCreateRequest, ObservedSessionEvent, SessionEventPollResult,
    SessionInspection, SessionRuntimeAdapter, SessionSnapshotState,
};
use nession_agent::timer::trigger::TimerTriggerRecord;
use nession_agent::timer::AgentTimerStore;
use nession_coding_agent::RuntimeControlTransport;
use nession_protocol::contracts::timer::v1::{
    AgentTimerApplyPayload, MaterializedExecution, TimerConnectivityMode, TimerDefinition,
    TimerDesiredItem, TimerExecutionLease, TimerExecutionPolicy, TimerExecutorBinding,
    TimerMissedSlotPolicy, TimerMissingTargetPolicy, TimerOverlapPolicy, TimerOwner,
    TimerPlacementPolicy, TimerRunStatus, TimerSchedule, TimerSessionCleanupStatus,
    SESSION_SUBMIT_EXECUTOR_PERMISSION, SESSION_SUBMIT_EXECUTOR_TYPE,
    SESSION_SUBMIT_EXECUTOR_VERSION, WORKER_EXECUTOR_PERMISSION, WORKER_EXECUTOR_TYPE,
    WORKER_EXECUTOR_VERSION,
};
use nession_protocol::contracts::worker::prompt_composer::ResolvedWorkContext;
use nession_protocol::contracts::worker::v1::{WorkerWorkRef, WorkerWorkRefKind};
use nession_protocol::{ContractDescriptor, ContractVersion, ProtocolDescriptor, ProtocolManifest};
use nession_server::db::Database;
use nession_server::server::WebSocketServer;
use serde_json::{json, Value};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::{connect_async, MaybeTlsStream, WebSocketStream};

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;
const OWNER_TOKEN: &str = "timer-5771-test-token";

struct MockRuntime {
    sessions: Mutex<BTreeMap<String, SessionInspection>>,
    poll_result: Mutex<SessionEventPollResult>,
    snapshot_state: Mutex<SessionSnapshotState>,
    cancel_outcome: Mutex<ExecutorCancelOutcome>,
    work_context: Mutex<Option<ResolvedWorkContext>>,
    last_working_dir: Mutex<Option<String>>,
    last_prompt: Mutex<Option<String>>,
    last_runtime_id_submitted: Mutex<Option<String>>,
    terminate_calls: AtomicUsize,
    cancel_calls: AtomicUsize,
}

impl MockRuntime {
    fn new() -> Self {
        Self {
            sessions: Mutex::new(BTreeMap::new()),
            poll_result: Mutex::new(SessionEventPollResult::Events {
                events: vec![ObservedSessionEvent::QuietTerminal],
                next_cursor: "cursor-1".into(),
            }),
            snapshot_state: Mutex::new(SessionSnapshotState::Unknown {
                reason: "no authoritative completion event yet".into(),
            }),
            cancel_outcome: Mutex::new(ExecutorCancelOutcome::Stopped {
                reason: Some("confirmed stopped".into()),
            }),
            work_context: Mutex::new(None),
            last_working_dir: Mutex::new(None),
            last_prompt: Mutex::new(None),
            last_runtime_id_submitted: Mutex::new(None),
            terminate_calls: AtomicUsize::new(0),
            cancel_calls: AtomicUsize::new(0),
        }
    }
}

#[async_trait]
impl SessionRuntimeAdapter for MockRuntime {
    async fn inspect_session(
        &self,
        _agent_id: &str,
        session_name: &str,
    ) -> Result<SessionInspection, String> {
        self.sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session_name)
            .cloned()
            .ok_or_else(|| format!("session `{session_name}` not found"))
    }

    async fn check_read_only_enforcement(
        &self,
        _provider_id: &str,
        _sandbox_profile: Option<&str>,
    ) -> Result<(), String> {
        Ok(())
    }

    async fn create_managed_session(
        &self,
        req: &ManagedSessionCreateRequest,
    ) -> Result<String, String> {
        *self
            .last_working_dir
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(req.working_dir.clone());
        let inst = format!("inst-{}", req.provenance.run_id);
        self.sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                req.session_name.clone(),
                SessionInspection {
                    instance_id: inst.clone(),
                    runtime_instance_id: Some(format!("rt-{inst}")),
                    provider_id: Some(req.provider_id.clone()),
                    conversation_ref: Some(nession_coding_agent::ConversationRef {
                        scope: nession_coding_agent::HistoryScope {
                            agent_id: "agent-a".into(),
                            provider_id: req.provider_id.clone(),
                            storage_scope_id: "scope-managed".into(),
                        },
                        provider_conversation_id: "conv-managed".into(),
                    }),
                    busy: false,
                    manually_controlled: false,
                    open_attention_reason: None,
                    active_dependent_work: false,
                    history_persisted: true,
                },
            );
        Ok(inst)
    }

    async fn enter_provider(
        &self,
        agent_id: &str,
        _session_name: &str,
        instance_id: &str,
        provider_id: &str,
        _operation_request_id: &str,
        _control_transport: Option<RuntimeControlTransport>,
    ) -> Result<(String, Option<nession_coding_agent::ConversationRef>), String> {
        Ok((
            format!("rt-{instance_id}"),
            Some(nession_coding_agent::ConversationRef {
                scope: nession_coding_agent::HistoryScope {
                    agent_id: agent_id.into(),
                    provider_id: provider_id.into(),
                    storage_scope_id: "scope-managed".into(),
                },
                provider_conversation_id: "conv-managed".into(),
            }),
        ))
    }

    async fn resolve_work_context(
        &self,
        _work_ref: &WorkerWorkRef,
        _working_dir: &str,
    ) -> Result<ResolvedWorkContext, String> {
        self.work_context
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .ok_or_else(|| "no work context configured".to_string())
    }

    async fn submit_prompt(
        &self,
        _agent_id: &str,
        _session_name: &str,
        _instance_id: &str,
        runtime_instance_id: &str,
        _provider_id: &str,
        _expected_conversation_ref: Option<&nession_coding_agent::ConversationRef>,
        prompt: &str,
        _operation_request_id: &str,
    ) -> Result<AdapterSubmitResult, String> {
        *self
            .last_prompt
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(prompt.to_string());
        *self
            .last_runtime_id_submitted
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some(runtime_instance_id.to_string());
        Ok(AdapterSubmitResult::Accepted {
            submission_receipt: "rcpt-5771".into(),
            native_turn_ref: Some("turn-5771".into()),
            conversation_id: Some("conv-managed".into()),
        })
    }

    async fn poll_session_events(
        &self,
        _session_name: &str,
        _instance_id: &str,
        _cursor: Option<&str>,
    ) -> Result<SessionEventPollResult, String> {
        Ok(self
            .poll_result
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone())
    }

    async fn snapshot_session_state(
        &self,
        _agent_id: &str,
        _session_name: &str,
        _instance_id: &str,
        _native_turn_ref: Option<&str>,
    ) -> Result<SessionSnapshotState, String> {
        Ok(self
            .snapshot_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone())
    }

    async fn cancel_turn(
        &self,
        _agent_id: &str,
        _session_name: &str,
        _instance_id: &str,
        _runtime_instance_id: &str,
        _provider_id: &str,
        _native_turn_ref: Option<&str>,
        _operation_request_id: &str,
    ) -> Result<ExecutorCancelOutcome, String> {
        self.cancel_calls.fetch_add(1, Ordering::SeqCst);
        Ok(self
            .cancel_outcome
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone())
    }

    async fn terminate_managed_session(
        &self,
        session_name: &str,
        expected_instance_id: &str,
    ) -> Result<(), String> {
        self.terminate_calls.fetch_add(1, Ordering::SeqCst);
        let mut sessions = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let cur = sessions
            .get(session_name)
            .ok_or_else(|| "missing".to_string())?;
        if cur.instance_id != expected_instance_id {
            return Err("replacement fenced".into());
        }
        sessions.remove(session_name);
        Ok(())
    }
}

struct TestServer {
    addr: std::net::SocketAddr,
    _dir: tempfile::TempDir,
    handle: tokio::task::JoinHandle<()>,
}

impl TestServer {
    async fn start() -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        let db_path = dir.path().join("server.db").display().to_string();
        let config = nession_common::config::ServerConfig {
            listen_address: "127.0.0.1:0".into(),
            tls_cert_path: String::new(),
            tls_key_path: String::new(),
            auth_token: OWNER_TOKEN.into(),
            allowed_origins: vec!["https://app.example.test".into()],
            heartbeat_interval_secs: 10,
            heartbeat_timeout_secs: 30,
            image_blob_dir: format!("{db_path}.images/blobs"),
            image_build_dir: format!("{db_path}.images/build"),
            db_path,
            ..Default::default()
        };
        let db = Arc::new(Database::new(&config.db_path).await?);
        let mut server = WebSocketServer::new(config, db).await?;
        let addr = server.local_addr()?;
        let handle = tokio::spawn(async move {
            let _ = server
                .run(nession_common::readiness::Readiness::Unwatched)
                .await;
        });
        tokio::time::sleep(Duration::from_millis(80)).await;
        Ok(Self {
            addr,
            _dir: dir,
            handle,
        })
    }

    async fn connect(&self) -> anyhow::Result<WsStream> {
        let (ws, _) = connect_async(format!("ws://{}/ws", self.addr)).await?;
        Ok(ws)
    }

    async fn auth_client(&self) -> anyhow::Result<WsStream> {
        let mut ws = self.connect().await?;
        send_msg(
            &mut ws,
            "server.auth",
            json!({
                "auth_token": OWNER_TOKEN,
                "client_id": format!("c-{}", uuid::Uuid::new_v4().simple()),
            }),
        )
        .await?;
        let reply = recv_for_type(&mut ws, "server.auth").await?;
        assert_eq!(
            reply.pointer("/payload/status").and_then(Value::as_str),
            Some("success")
        );
        Ok(ws)
    }

    async fn register_agent(&self, agent_id: &str) -> anyhow::Result<WsStream> {
        let mut ws = self.connect().await?;
        let descriptors = vec![ProtocolDescriptor::new(
            "agent.timer.apply",
            "nession-agent",
            vec![ContractDescriptor::new(
                ContractVersion::V1,
                &[
                    "agent.timer.apply",
                    "agent.timer.reconcile",
                    "agent.timer.status",
                    "agent.timer.executors",
                    "agent.timer.run-now",
                    "agent.timer.cancel-run",
                    "agent.timer.keep-session",
                ],
            )],
        )?];
        let manifest = ProtocolManifest::from_descriptors(agent_id, &descriptors);
        send_msg(
            &mut ws,
            "server.agent.register",
            json!({
                "agent_id": agent_id,
                "auth_token": OWNER_TOKEN,
                "agent_token": format!("tok-{agent_id}"),
                "hostname": format!("{agent_id}.local"),
                "ip_address": "127.0.0.1",
                "port": 9000,
                "metadata": {
                    "tmux_version": "3.4",
                    "os_version": "linux x86_64",
                    "nession_version": "1.8.0",
                    "image_tag": "test",
                    "architecture": "x86_64",
                    "os": "linux"
                },
                "protocol_manifest": manifest,
            }),
        )
        .await?;
        let reply = recv_for_type(&mut ws, "server.agent.register").await?;
        assert_eq!(
            reply.pointer("/payload/status").and_then(Value::as_str),
            Some("accepted"),
            "register reply={reply}"
        );
        Ok(ws)
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

async fn send_msg(ws: &mut WsStream, msg_type: &str, payload: Value) -> anyhow::Result<()> {
    let envelope = json!({
        "msg_type": msg_type,
        "id": uuid::Uuid::new_v4().to_string(),
        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
        "payload": payload,
    });
    ws.send(WsMessage::Text(envelope.to_string())).await?;
    Ok(())
}

async fn recv_for_type(ws: &mut WsStream, expected: &str) -> anyhow::Result<Value> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let msg = tokio::time::timeout(remaining, ws.next())
            .await?
            .ok_or_else(|| anyhow::anyhow!("ws closed waiting for {expected}"))??;
        let WsMessage::Text(text) = msg else {
            continue;
        };
        let v: Value = serde_json::from_str(&text)?;
        if v.get("msg_type").and_then(Value::as_str) == Some(expected) {
            return Ok(v);
        }
    }
}

struct MockSessionInstanceChecker(Arc<MockRuntime>);

#[async_trait]
impl SessionInstanceChecker for MockSessionInstanceChecker {
    async fn verify_session_instance(
        &self,
        _agent_id: &str,
        session_name: &str,
        expected_instance_id: &str,
    ) -> std::result::Result<(), String> {
        let sessions = self
            .0
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match sessions.get(session_name) {
            Some(s) if s.instance_id == expected_instance_id => Ok(()),
            Some(s) => Err(format!(
                "stale instance for `{session_name}`: expected `{expected_instance_id}`, live `{}`",
                s.instance_id
            )),
            None => Err(format!("session `{session_name}` not found")),
        }
    }
}

fn build_v2_manager(
    runtime: Arc<MockRuntime>,
    desired: TimerDesiredItem,
    perms: Vec<String>,
) -> Arc<TimerRunManager> {
    let checker: Arc<dyn SessionInstanceChecker> =
        Arc::new(MockSessionInstanceChecker(runtime.clone()));
    let mut builder = ExecutorRegistryBuilder::new();
    assert!(builder
        .register(Arc::new(WorkerExecutionHandler::new(runtime.clone())))
        .is_ok());
    assert!(builder
        .register(Arc::new(SessionSubmitExecutionHandler::new(runtime)))
        .is_ok());
    let reg = Arc::new(builder.build());
    let store = Arc::new(AgentTimerStore::in_memory());
    let mut desired = desired;
    let timer_id = desired.definition.timer_id.clone();
    let epoch = desired.epoch;
    let rev = desired.definition.revision;
    desired.lease = Some(TimerExecutionLease {
        timer_id,
        agent_id: "agent-a".into(),
        epoch,
        desired_revision: rev,
        mode: TimerConnectivityMode::OfflineAllowed {
            lease_ttl_seconds: 600,
        },
        authorized_permissions: perms,
        issued_at_ms: 0,
        expires_at_ms: chrono::Utc::now().timestamp_millis() + 600_000,
        revoked: false,
    });
    store.apply(AgentTimerApplyPayload {
        desired: Some(desired),
        tombstone: None,
    });
    Arc::new(TimerRunManager::open(
        "agent-a".into(),
        store,
        reg,
        checker,
        None,
        None,
        None,
    ))
}

#[tokio::test]
async fn timer_5771_worker_materialization_rematerialize_offline_and_keep_session(
) -> anyhow::Result<()> {
    let srv = TestServer::start().await?;
    let mut agent_ws = srv.register_agent("agent-a").await?;
    let mut client = srv.auth_client().await?;

    // 1. Create a Worker (project-optional direct target).
    send_msg(
        &mut client,
        "server.worker.create",
        json!({
            "worker_id": "worker-audit",
            "name": "Audit Worker",
            "description": "Read-only audit",
            "target": {
                "kind": "direct",
                "agent_id": "agent-a",
                "working_dir": "/srv/audit"
            },
            "env_selection": { "kind": "replace", "env_files": [] },
            "permission_scope": "read_only",
            "provider_id": "codex",
            "launch_mode": "managed_acp",
            "base_prompt": "Run audit v1.",
            "cleanup_policy": "reclaim_on_success",
            "default_timeout_seconds": 120
        }),
    )
    .await?;
    let created_worker = recv_for_type(&mut client, "server.worker.create").await?;
    assert_eq!(
        created_worker
            .pointer("/payload/success")
            .and_then(Value::as_bool),
        Some(true),
        "worker create failed: {created_worker}"
    );

    // 2. Create follow_latest & pinned Timers referencing worker-audit.
    for (timer_id, mode, pinned_rev) in [
        ("t-follow", "follow_latest", Value::Null),
        ("t-pinned", "pinned", json!(1)),
    ] {
        send_msg(
            &mut client,
            "server.timer.create",
            json!({
                "timer_id": timer_id,
                "owner": { "kind": "user", "owner_id": "owner" },
                "name": timer_id,
                "schedule": { "kind": "interval", "every_seconds": 3600 },
                "executor": {
                    "executor_type": WORKER_EXECUTOR_TYPE,
                    "executor_version": WORKER_EXECUTOR_VERSION,
                    "config_revision": 1,
                    "config": {
                        "worker_id": "worker-audit",
                        "version_mode": mode,
                        "pinned_revision": pinned_rev,
                        "extra_prompt": "Check timer lifecycle."
                    }
                },
                "placement_policy": { "kind": "agent", "agent_id": "agent-a" },
                "execution_policy": {
                    "connectivity_mode": { "kind": "offline_allowed", "lease_ttl_seconds": 600 },
                    "overlap": { "kind": "skip" },
                    "timeout_seconds": 120,
                    "max_retries": 0,
                    "missed_slot": "skip",
                    "missing_target": "block"
                },
                "enabled": true
            }),
        )
        .await?;
        let reply = recv_for_type(&mut client, "server.timer.create").await?;
        assert_eq!(
            reply.pointer("/payload/success").and_then(Value::as_bool),
            Some(true),
            "timer create {timer_id} failed: {reply}"
        );
        let apply = recv_for_type(&mut agent_ws, "agent.timer.apply").await?;
        let mat_rev = apply
            .pointer("/payload/desired/materialized/worker_revision")
            .and_then(Value::as_u64);
        assert_eq!(mat_rev, Some(1), "expected materialized r1 in {apply}");
    }

    // 3. Update Worker to r2 -> follow_latest auto re-materializes and pushes; pinned stays r1.
    send_msg(
        &mut client,
        "server.worker.update",
        json!({
            "worker_id": "worker-audit",
            "expected_revision": 1,
            "name": "Audit Worker",
            "description": "Read-only audit v2",
            "target": {
                "kind": "direct",
                "agent_id": "agent-a",
                "working_dir": "/srv/audit-v2"
            },
            "env_selection": { "kind": "replace", "env_files": [] },
            "permission_scope": "read_only",
            "provider_id": "codex",
            "launch_mode": "managed_acp",
            "base_prompt": "Run audit v2.",
            "cleanup_policy": "reclaim_on_success",
            "default_timeout_seconds": 120
        }),
    )
    .await?;
    let upd_reply = recv_for_type(&mut client, "server.worker.update").await?;
    assert_eq!(
        upd_reply
            .pointer("/payload/success")
            .and_then(Value::as_bool),
        Some(true),
        "worker update failed: {upd_reply}"
    );
    let pushed = recv_for_type(&mut agent_ws, "agent.timer.apply").await?;
    let desired: TimerDesiredItem =
        serde_json::from_value(pushed.pointer("/payload/desired").cloned().unwrap())?;
    assert_eq!(desired.definition.timer_id, "t-follow");
    match desired.materialized.as_ref() {
        Some(MaterializedExecution::Worker(mat)) => {
            assert_eq!(mat.worker_revision, 2);
            assert_eq!(mat.working_dir, "/srv/audit-v2");
            assert_eq!(mat.base_prompt, "Run audit v2.");
        }
        other => anyhow::bail!("expected materialized worker r2, got {other:?}"),
    }

    // Confirm pinned timer remained at r1 in Server assignment.
    send_msg(
        &mut client,
        "server.timer.get",
        json!({ "timer_id": "t-pinned" }),
    )
    .await?;
    let pinned_get = recv_for_type(&mut client, "server.timer.get").await?;
    assert_eq!(
        pinned_get
            .pointer("/payload/assignment/materialized_worker_revision")
            .and_then(Value::as_u64),
        Some(1)
    );

    // 4. Execute offline on Agent with materialized snapshot -> #5581 completion -> 9-condition reclaim.
    let rt = Arc::new(MockRuntime::new());
    let mgr = build_v2_manager(rt.clone(), desired, vec![WORKER_EXECUTOR_PERMISSION.into()]);
    mgr.set_server_connected(false);
    let now_ms = chrono::Utc::now().timestamp_millis();
    let trig = TimerTriggerRecord {
        trigger_id: "trig-w1".into(),
        agent_id: "agent-a".into(),
        timer_id: "t-follow".into(),
        epoch: 1,
        revision: 2,
        planned_slot_ms: now_ms,
        enqueued_at_ms: now_ms,
        provider_kind: "internal".into(),
    };
    let started = mgr.dispatch_trigger(&trig, now_ms).await;
    assert_eq!(
        started.status,
        TimerRunStatus::Running,
        "unexpected error_reason={:?}",
        started.error_reason
    );
    assert_eq!(
        rt.last_working_dir
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_deref(),
        Some("/srv/audit-v2")
    );
    let prompt = rt
        .last_prompt
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
        .unwrap_or_default();
    assert!(prompt.contains("Run audit v2."));
    assert!(prompt.contains("Check timer lifecycle."));

    *rt.poll_result
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = SessionEventPollResult::Events {
        events: vec![ObservedSessionEvent::ExecutionCompleted {
            result_ref: Some("ref-ok".into()),
            business_outcome: Some("audit passed".into()),
        }],
        next_cursor: "cursor-2".into(),
    };
    let completed = mgr
        .observe_run("t-follow", &started.run_id, now_ms + 1_000)
        .await
        .unwrap();
    assert_eq!(completed.status, TimerRunStatus::Completed);
    assert_eq!(
        completed.cleanup_status,
        Some(TimerSessionCleanupStatus::Reclaimed)
    );
    assert_eq!(rt.terminate_calls.load(Ordering::SeqCst), 1);

    // 5. Repeat with atomic keep_session fence -> zero extra terminate call.
    *rt.poll_result
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = SessionEventPollResult::Events {
        events: vec![ObservedSessionEvent::QuietTerminal],
        next_cursor: "cursor-3".into(),
    };
    let trig2 = TimerTriggerRecord {
        trigger_id: "trig-w2".into(),
        planned_slot_ms: now_ms + 10_000,
        ..trig
    };
    let started2 = mgr.dispatch_trigger(&trig2, now_ms + 10_000).await;
    assert_eq!(started2.status, TimerRunStatus::Running);
    let kept = mgr
        .keep_session("t-follow", &started2.run_id, now_ms + 10_500)
        .await;
    assert!(kept.accepted, "keep_session failed: {:?}", kept.error);
    assert_eq!(kept.run.as_ref().and_then(|r| r.keep_session), Some(true));
    *rt.poll_result
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = SessionEventPollResult::Events {
        events: vec![ObservedSessionEvent::ExecutionCompleted {
            result_ref: Some("ref-kept".into()),
            business_outcome: Some("kept ok".into()),
        }],
        next_cursor: "cursor-4".into(),
    };
    let completed2 = mgr
        .observe_run("t-follow", &started2.run_id, now_ms + 11_000)
        .await
        .unwrap();
    assert_eq!(completed2.status, TimerRunStatus::Completed);
    assert_eq!(
        completed2.cleanup_status,
        Some(TimerSessionCleanupStatus::DetachedKeepSession)
    );
    assert_eq!(rt.terminate_calls.load(Ordering::SeqCst), 1);
    Ok(())
}

#[tokio::test]
async fn timer_5771_session_submit_affinity_runtime_id_guards_and_no_reclaim() {
    let rt = Arc::new(MockRuntime::new());
    // Session with ONLY tmux instance_id (no runtime_instance_id) must be blocked.
    rt.sessions
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(
            "review".into(),
            SessionInspection {
                instance_id: "inst-tmux-1".into(),
                runtime_instance_id: None,
                provider_id: Some("claude-code".into()),
                conversation_ref: Some(nession_coding_agent::ConversationRef {
                    scope: nession_coding_agent::HistoryScope {
                        agent_id: "agent-a".into(),
                        provider_id: "claude".into(),
                        storage_scope_id: "scope-1".into(),
                    },
                    provider_conversation_id: "conv-1".into(),
                }),
                busy: false,
                manually_controlled: false,
                open_attention_reason: None,
                active_dependent_work: false,
                history_persisted: true,
            },
        );
    let desired = TimerDesiredItem {
        definition: TimerDefinition {
            timer_id: "t-submit".into(),
            owner: TimerOwner::User {
                owner_id: "owner".into(),
            },
            name: "Submit".into(),
            description: None,
            schedule: TimerSchedule::Interval {
                every_seconds: 3600,
                start_at_ms: None,
            },
            executor: TimerExecutorBinding {
                executor_type: SESSION_SUBMIT_EXECUTOR_TYPE.into(),
                executor_version: SESSION_SUBMIT_EXECUTOR_VERSION,
                config_revision: 1,
                config: json!({
                    "target_session": "review",
                    "target_instance_id": "inst-tmux-1",
                    "provider_id": "claude-code",
                    "prompt": "Check PR comments.",
                    "work_ref": { "kind": "github_issue", "ref_key": "BestNathan/nession#5771" }
                }),
            },
            placement_policy: TimerPlacementPolicy::SessionAffinity {
                agent_id: "agent-a".into(),
                session_name: "review".into(),
                instance_id: "inst-tmux-1".into(),
            },
            execution_policy: TimerExecutionPolicy {
                connectivity_mode: TimerConnectivityMode::OfflineAllowed {
                    lease_ttl_seconds: 600,
                },
                overlap: TimerOverlapPolicy::Queue { max_depth: 3 },
                timeout_seconds: 60,
                max_retries: 0,
                missed_slot: TimerMissedSlotPolicy::Skip,
                missing_target: TimerMissingTargetPolicy::Block,
            },
            enabled: true,
            revision: 1,
            deleted_at_ms: None,
            created_at_ms: 0,
            updated_at_ms: 0,
        },
        agent_id: "agent-a".into(),
        epoch: 1,
        lease: None,
        materialized: None,
    };

    let mgr = build_v2_manager(
        rt.clone(),
        desired,
        vec![SESSION_SUBMIT_EXECUTOR_PERMISSION.into()],
    );
    let now_ms = chrono::Utc::now().timestamp_millis();
    let trig = TimerTriggerRecord {
        trigger_id: "trig-s1".into(),
        agent_id: "agent-a".into(),
        timer_id: "t-submit".into(),
        epoch: 1,
        revision: 1,
        planned_slot_ms: now_ms,
        enqueued_at_ms: now_ms,
        provider_kind: "internal".into(),
    };
    let blocked = mgr.dispatch_trigger(&trig, now_ms).await;
    assert_eq!(blocked.status, TimerRunStatus::Blocked);
    assert!(
        blocked
            .error_reason
            .as_deref()
            .unwrap_or_default()
            .contains("runtime_instance_id"),
        "expected runtime_instance_id guard, got {:?}",
        blocked.error_reason
    );

    // Busy session must also be refused.
    rt.sessions
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get_mut("review")
        .unwrap()
        .runtime_instance_id = Some("rt-real-99".into());
    rt.sessions
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get_mut("review")
        .unwrap()
        .busy = true;
    let blocked_busy = mgr
        .dispatch_trigger(
            &TimerTriggerRecord {
                trigger_id: "trig-s2".into(),
                planned_slot_ms: now_ms + 1_000,
                ..trig.clone()
            },
            now_ms + 1_000,
        )
        .await;
    assert_eq!(blocked_busy.status, TimerRunStatus::Blocked);
    assert!(
        blocked_busy
            .error_reason
            .as_deref()
            .unwrap_or_default()
            .contains("busy"),
        "expected busy guard, got {:?}",
        blocked_busy.error_reason
    );

    // Real runtime_instance_id + idle + !manual succeeds and augments work_ref, never reclaims.
    {
        let mut sessions = rt
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let s = sessions.get_mut("review").unwrap();
        s.busy = false;
        s.manually_controlled = false;
    }
    *rt.work_context
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(ResolvedWorkContext {
        work_ref: WorkerWorkRef {
            kind: WorkerWorkRefKind::GithubIssue,
            ref_key: "BestNathan/nession#5771".into(),
        },
        title: "Timer multi-execution".into(),
        status: Some("open".into()),
        url: None,
        labels: vec![],
        summary: Some("Close lifecycle gaps.".into()),
        body: None,
    });
    let started = mgr
        .dispatch_trigger(
            &TimerTriggerRecord {
                trigger_id: "trig-s3".into(),
                planned_slot_ms: now_ms + 2_000,
                ..trig.clone()
            },
            now_ms + 2_000,
        )
        .await;
    assert_eq!(started.status, TimerRunStatus::Running);
    assert_eq!(started.runtime_instance_id.as_deref(), Some("rt-real-99"));
    assert_eq!(
        started.cleanup_status,
        Some(TimerSessionCleanupStatus::NotApplicable)
    );
    assert_eq!(started.keep_session, Some(true));
    assert_eq!(
        rt.last_runtime_id_submitted
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_deref(),
        Some("rt-real-99")
    );
    let submitted_prompt = rt
        .last_prompt
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
        .unwrap_or_default();
    assert!(submitted_prompt.contains("Timer multi-execution"));

    // Queue overlap: second trigger while run 3 is active queues as Scheduled.
    let queued = mgr
        .dispatch_trigger(
            &TimerTriggerRecord {
                trigger_id: "trig-s4".into(),
                planned_slot_ms: now_ms + 3_000,
                ..trig
            },
            now_ms + 3_000,
        )
        .await;
    assert_eq!(queued.status, TimerRunStatus::Scheduled);

    // Timeout across Running -> cancel() Stopped -> Failed, then FIFO dequeue promotes queued run!
    let timed_out = mgr.enforce_timeouts(now_ms + 120_000).await;
    assert_eq!(timed_out.len(), 1);
    assert_eq!(timed_out[0].status, TimerRunStatus::Failed);
    assert!(!timed_out[0].possible_external_side_effect);
    assert_eq!(rt.cancel_calls.load(Ordering::SeqCst), 1);
    assert_eq!(rt.terminate_calls.load(Ordering::SeqCst), 0);

    let dequeued = mgr.dequeue_scheduled_runs(now_ms + 121_000).await;
    assert_eq!(dequeued.len(), 1);
    assert_eq!(dequeued[0].run_id, queued.run_id);
    assert_eq!(dequeued[0].status, TimerRunStatus::Running);
}

#[tokio::test]
async fn legacy_claude_code_worker_resolves_to_canonical_claude_end_to_end() {
    use nession_agent::session::events::{
        NativeWorkloadObservation, SessionEventOutbox, SessionEventProducer,
    };
    use nession_agent::timer::executor::{
        ExecutorInvocationContext, ExecutorStartReceipt, TimerExecutorHandler,
    };
    use nession_agent::timer::executors_v2::WorkerExecutionHandler;
    use nession_coding_agent::{
        CodingAgentService, Discovery, EnterOutcome, EnterTarget, ExitOutcome, GuardedRuntime,
        HistoryScope, HistoryScopeResolver, HistorySelector, HistorySnapshot, MessageSnapshot,
        Provider, ProviderDescriptor, Refusal, SessionRef, SubmitOutcome,
    };
    use nession_protocol::contracts::coding_agent::CodingAgentProviderId;
    use nession_protocol::contracts::session::v1::{
        SessionAttentionReason, SessionAttentionSeverity, SessionEventDetail,
        SessionEventSourceKind,
    };
    use nession_protocol::contracts::timer::v1::{
        MaterializedExecution, MaterializedWorkerExecution,
    };

    struct CanonicalClaudeProvider;
    #[async_trait::async_trait]
    impl Provider for CanonicalClaudeProvider {
        fn descriptor(&self) -> ProviderDescriptor {
            ProviderDescriptor {
                provider_id: CodingAgentProviderId::Claude.as_str().into(),
                display_name: "Claude Code".into(),
            }
        }
        async fn status(&self, _: &SessionRef) -> Result<Discovery, Refusal> {
            Ok(Discovery::Absent)
        }
        async fn enter(&self, _: &EnterTarget) -> Result<EnterOutcome, Refusal> {
            Err(Refusal::Unsupported)
        }
        async fn submit(&self, _: &GuardedRuntime, _: &str) -> SubmitOutcome {
            SubmitOutcome::RefusedBeforeSend {
                reason: Refusal::Unsupported,
            }
        }
        async fn cancel(
            &self,
            _: &nession_coding_agent::CancelTarget,
        ) -> Result<nession_coding_agent::CancelOutcome, Refusal> {
            Err(Refusal::Unsupported)
        }
        async fn exit(&self, _: &GuardedRuntime) -> Result<ExitOutcome, Refusal> {
            Err(Refusal::Unsupported)
        }
        async fn conversations(&self, _: &HistoryScope) -> Result<HistorySnapshot, Refusal> {
            Ok(HistorySnapshot {
                generation: "g1".into(),
                completeness: nession_coding_agent::Completeness::Complete,
                items: vec![],
            })
        }
        async fn messages(
            &self,
            _: &nession_coding_agent::ConversationRef,
        ) -> Result<MessageSnapshot, Refusal> {
            Err(Refusal::NotFound)
        }
    }

    struct CanonicalScopeResolver;
    #[async_trait::async_trait]
    impl HistoryScopeResolver for CanonicalScopeResolver {
        async fn resolve(
            &self,
            agent_id: &str,
            provider_id: &str,
            _: HistorySelector<'_>,
        ) -> Result<HistoryScope, Refusal> {
            Ok(HistoryScope {
                agent_id: agent_id.into(),
                provider_id: provider_id.into(),
                storage_scope_id: "scope-claude".into(),
            })
        }
    }

    // 1. Deserialize legacy "claude-code" materialized worker payload.
    let mat: MaterializedWorkerExecution = serde_json::from_value(json!({
        "worker_id": "worker-legacy-5886",
        "worker_name": "Legacy Claude Worker",
        "worker_revision": 1,
        "agent_id": "agent-a",
        "working_dir": "/tmp/legacy",
        "env_files": [],
        "env_snapshots": [],
        "permission_scope": "read_only",
        "provider_id": "claude-code",
        "launch_mode": "managed_acp",
        "base_prompt": "Verify canonical provider",
        "cleanup_policy": "reclaim_on_success",
        "default_timeout_seconds": 300,
        "materialized_at_ms": 100
    }))
    .expect("legacy claude-code Worker payload must remain deserializable");
    assert_eq!(mat.provider_id.as_str(), "claude-code");
    assert_eq!(mat.provider_id.coding_agent_provider_id(), "claude");

    // 2. Run through WorkerExecutionHandler and confirm canonical "claude" reaches runtime.
    let rt = Arc::new(MockRuntime::new());
    let handler = WorkerExecutionHandler::new(rt.clone());
    let start = handler
        .start(&ExecutorInvocationContext {
            run_id: "run-5886".into(),
            timer_id: "timer-5886".into(),
            agent_id: "agent-a".into(),
            epoch: 1,
            desired_revision: 1,
            config_revision: 1,
            planned_slot_ms: 100,
            attempt: 1,
            idempotency_key: "idem-5886".into(),
            config: json!({
                "worker_id": "worker-legacy-5886",
                "version_mode": "follow_latest"
            }),
            granted_permissions: vec![WORKER_EXECUTOR_PERMISSION.into()],
            fencing_token: "agent-a:1:1".into(),
            materialized: Some(MaterializedExecution::Worker(mat)),
            resolved_work_context: None,
        })
        .await
        .expect("worker execution start succeeds");
    let ExecutorStartReceipt::InFlight { session_meta, .. } = start else {
        panic!("expected InFlight receipt");
    };
    let meta = session_meta.expect("session_meta present");
    assert_eq!(meta.provider_id.as_deref(), Some("claude"));

    // 3. CodingAgentService registered solely under canonical "claude" resolves legacy alias.
    let svc = CodingAgentService::new(
        "agent-a",
        vec![Arc::new(CanonicalClaudeProvider) as Arc<dyn Provider>],
        Arc::new(CanonicalScopeResolver),
    )
    .unwrap();
    let scope = svc
        .resolve_history_scope("agent-a", "claude-code", HistorySelector::Default)
        .await
        .unwrap();
    assert_eq!(scope.provider_id, "claude");
    let status = svc
        .status(
            &SessionRef {
                agent_id: "agent-a".into(),
                session: "timer-run-5886".into(),
            },
            Some("claude-code"),
        )
        .await
        .unwrap();
    assert_eq!(status[0].0, "claude");

    // 4. SessionEventProducer normalizes legacy "claude-code" observations to canonical "claude".
    let outbox = SessionEventOutbox::in_memory("agent-a");
    let producer = SessionEventProducer::new(Arc::clone(&outbox));
    producer.observe_native_workload(
        "timer-run-5886",
        meta.session_instance_id.as_deref().unwrap_or("inst-5886"),
        NativeWorkloadObservation::HumanBlocker {
            source_kind: SessionEventSourceKind::Provider,
            provider_id: "claude-code".into(),
            blocker_key: "input_required".into(),
            reason: SessionAttentionReason::Input,
            severity: SessionAttentionSeverity::Normal,
            title: "Input required".into(),
            summary: "Confirm action".into(),
            reference: None,
            execution_ref: None,
        },
        200,
    );
    let emitted = outbox.next_ready_batch(16);
    assert!(emitted.iter().any(|ev| {
        ev.source.provider_id.as_deref() == Some("claude")
            && matches!(
                &ev.detail,
                SessionEventDetail::AttentionRequired { attention_ref, .. }
                    if attention_ref == "claude:input_required"
            )
    }));
}

#[tokio::test]
async fn timer_5909_materialize_preserves_location_id_and_worktree_checkout_mode(
) -> anyhow::Result<()> {
    let srv = TestServer::start().await?;
    let mut agent_ws = srv.register_agent("agent-a").await?;
    let mut client = srv.auth_client().await?;

    // 1. Create a Project with one Existing Location.
    send_msg(
        &mut client,
        "server.project.create",
        json!({
            "name": "Worktree Timer Project",
            "locations": [{ "agent_id": "agent-a", "path": "/srv/repo" }]
        }),
    )
    .await?;
    let proj_reply = recv_for_type(&mut client, "server.project.create").await?;
    assert_eq!(
        proj_reply
            .pointer("/payload/success")
            .and_then(Value::as_bool),
        Some(true),
        "project create failed: {proj_reply}"
    );
    let project_id = proj_reply
        .pointer("/payload/project/project_id")
        .and_then(Value::as_str)
        .expect("project_id missing")
        .to_string();
    let location_id = proj_reply
        .pointer("/payload/project/locations/0/location_id")
        .and_then(Value::as_str)
        .expect("location_id missing")
        .to_string();

    // 2. Create a Project Worker with checkout_mode = "worktree".
    send_msg(
        &mut client,
        "server.worker.create",
        json!({
            "worker_id": "worker-wt-5909",
            "name": "Worktree Worker",
            "description": "Runs in isolated worktree",
            "target": {
                "kind": "project",
                "project_id": project_id,
                "location_id": location_id,
                "checkout_mode": "worktree"
            },
            "env_selection": { "kind": "replace", "env_files": [] },
            "permission_scope": "read_only",
            "provider_id": "codex",
            "launch_mode": "managed_acp",
            "base_prompt": "Inspect isolated worktree.",
            "cleanup_policy": "reclaim_on_success",
            "default_timeout_seconds": 120
        }),
    )
    .await?;
    let worker_reply = recv_for_type(&mut client, "server.worker.create").await?;
    assert_eq!(
        worker_reply
            .pointer("/payload/success")
            .and_then(Value::as_bool),
        Some(true),
        "worker create failed: {worker_reply}"
    );

    // 3. Create a Timer targeting that Worker and verify materialized fields on agent.timer.apply.
    send_msg(
        &mut client,
        "server.timer.create",
        json!({
            "timer_id": "t-wt-5909",
            "owner": { "kind": "user", "owner_id": "owner" },
            "name": "Worktree Timer",
            "schedule": { "kind": "interval", "every_seconds": 3600 },
            "executor": {
                "executor_type": WORKER_EXECUTOR_TYPE,
                "executor_version": WORKER_EXECUTOR_VERSION,
                "config_revision": 1,
                "config": {
                    "worker_id": "worker-wt-5909",
                    "version_mode": "follow_latest"
                }
            },
            "placement_policy": { "kind": "agent", "agent_id": "agent-a" },
            "execution_policy": {
                "connectivity_mode": { "kind": "offline_allowed", "lease_ttl_seconds": 600 },
                "overlap": { "kind": "skip" },
                "timeout_seconds": 120,
                "max_retries": 0,
                "missed_slot": "skip",
                "missing_target": "block"
            },
            "enabled": true
        }),
    )
    .await?;
    let timer_reply = recv_for_type(&mut client, "server.timer.create").await?;
    assert_eq!(
        timer_reply
            .pointer("/payload/success")
            .and_then(Value::as_bool),
        Some(true),
        "timer create failed: {timer_reply}"
    );

    let apply = recv_for_type(&mut agent_ws, "agent.timer.apply").await?;
    let desired: TimerDesiredItem =
        serde_json::from_value(apply.pointer("/payload/desired").cloned().unwrap())?;
    match desired.materialized.as_ref() {
        Some(MaterializedExecution::Worker(mat)) => {
            assert_eq!(mat.location_id.as_deref(), Some(location_id.as_str()));
            assert_eq!(
                mat.checkout_mode,
                Some(nession_protocol::contracts::project::v1::LocationCheckoutMode::Worktree)
            );
            assert_eq!(mat.working_dir, "/srv/repo");
        }
        other => {
            anyhow::bail!("expected materialized worker with worktree checkout_mode, got {other:?}")
        }
    }
    Ok(())
}
