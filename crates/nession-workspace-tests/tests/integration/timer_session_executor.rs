//! End-to-end integration proofs for `#5675` P0 `session` v1 Timer Executor
//! and managed Session lifecycle (SC-02..SC-06).
//!
//! Uses deterministic `SessionRuntimeAdapter` fixtures registered inside
//! `#3809`'s single canonical `ExecutorRegistry`, paired with a live
//! `nession-server` WebSocketServer + SQLite `m017..m019` and full
//! `server.timer.*` / `agent.timer.*` protocol round-trips.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures_util::{SinkExt, StreamExt};
use nession_agent::timer::executor::{
    ExecutorCancelOutcome, ExecutorRegistryBuilder, ExecutorValidationContext,
};
use nession_agent::timer::run_manager::{TimerRunManager, UnwiredSessionInstanceChecker};
use nession_agent::timer::session_executor::{
    AdapterSubmitResult, ManagedSessionCreateRequest, ObservedSessionEvent, SessionEventPollResult,
    SessionExecutor, SessionInspection, SessionRuntimeAdapter, SessionSnapshotState,
};
use nession_agent::timer::trigger::TimerTriggerRecord;
use nession_agent::timer::AgentTimerStore;
use nession_protocol::contracts::timer::v1::{
    validate_session_executor_config, AgentTimerApplyPayload, AgentTimerKeepSessionPayload,
    SessionExecutorConfig, TimerConnectivityMode, TimerDefinition, TimerDesiredItem,
    TimerErrorKind, TimerExecutionLease, TimerExecutionPolicy, TimerExecutorBinding, TimerOwner,
    TimerPlacementPolicy, TimerRunStatus, TimerSchedule, TimerSessionCleanupStatus,
    SESSION_EXECUTOR_PERMISSION, SESSION_EXECUTOR_TYPE, SESSION_EXECUTOR_VERSION,
};
use nession_protocol::{ContractDescriptor, ContractVersion, ProtocolDescriptor, ProtocolManifest};
use nession_server::db::Database;
use nession_server::server::WebSocketServer;
use serde_json::{json, Value};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::{connect_async, MaybeTlsStream, WebSocketStream};

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;
const OWNER_TOKEN: &str = "timer-5675-test-token";

struct MockRuntime {
    sessions: Mutex<BTreeMap<String, SessionInspection>>,
    submit_result: Mutex<AdapterSubmitResult>,
    poll_result: Mutex<SessionEventPollResult>,
    snapshot_state: Mutex<SessionSnapshotState>,
    cancel_outcome: Mutex<ExecutorCancelOutcome>,
    fail_terminate: Mutex<Option<String>>,
    read_only_supported: Mutex<bool>,
    submit_calls: AtomicUsize,
    create_calls: AtomicUsize,
    terminate_calls: AtomicUsize,
    last_provenance_origin: Mutex<Option<String>>,
}

impl MockRuntime {
    fn new() -> Self {
        Self {
            sessions: Mutex::new(BTreeMap::new()),
            submit_result: Mutex::new(AdapterSubmitResult::Accepted {
                submission_receipt: "rcpt-turn-1".into(),
                native_turn_ref: Some("turn-1".into()),
                conversation_id: Some("conv-1".into()),
            }),
            poll_result: Mutex::new(SessionEventPollResult::Events {
                events: vec![ObservedSessionEvent::QuietTerminal],
                next_cursor: "cursor-1".into(),
            }),
            snapshot_state: Mutex::new(SessionSnapshotState::Unknown {
                reason: "no authoritative completion event yet".into(),
            }),
            cancel_outcome: Mutex::new(ExecutorCancelOutcome::Ambiguous {
                reason: "cancellation not yet confirmed".into(),
            }),
            fail_terminate: Mutex::new(None),
            read_only_supported: Mutex::new(true),
            submit_calls: AtomicUsize::new(0),
            create_calls: AtomicUsize::new(0),
            terminate_calls: AtomicUsize::new(0),
            last_provenance_origin: Mutex::new(None),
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
        if *self
            .read_only_supported
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
        {
            Ok(())
        } else {
            Err("read_only sandbox enforcement unavailable on host".into())
        }
    }

    async fn create_managed_session(
        &self,
        req: &ManagedSessionCreateRequest,
    ) -> Result<String, String> {
        self.create_calls.fetch_add(1, Ordering::SeqCst);
        *self
            .last_provenance_origin
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some(format!("{:?}", req.provenance.origin));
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
                            storage_scope_id: "scope-managed-1".into(),
                        },
                        provider_conversation_id: "conv-managed-1".into(),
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
        _control_transport: Option<nession_coding_agent::RuntimeControlTransport>,
    ) -> Result<(String, Option<nession_coding_agent::ConversationRef>), String> {
        Ok((
            format!("rt-{instance_id}"),
            Some(nession_coding_agent::ConversationRef {
                scope: nession_coding_agent::HistoryScope {
                    agent_id: agent_id.into(),
                    provider_id: provider_id.into(),
                    storage_scope_id: "scope-managed-1".into(),
                },
                provider_conversation_id: "conv-managed-1".into(),
            }),
        ))
    }

    async fn submit_prompt(
        &self,
        _agent_id: &str,
        _session_name: &str,
        _instance_id: &str,
        _runtime_instance_id: &str,
        _provider_id: &str,
        _expected_conversation_ref: Option<&nession_coding_agent::ConversationRef>,
        _prompt: &str,
        _operation_request_id: &str,
    ) -> Result<AdapterSubmitResult, String> {
        self.submit_calls.fetch_add(1, Ordering::SeqCst);
        Ok(self
            .submit_result
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone())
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
        if let Some(err) = self
            .fail_terminate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        {
            return Err(err);
        }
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
                    "nession_version": "1.6.0",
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

fn build_manager(
    runtime: Arc<MockRuntime>,
    timer_id: &str,
    config: Value,
    perms: Vec<String>,
    journal_path: Option<std::path::PathBuf>,
) -> Arc<TimerRunManager> {
    let mut builder = ExecutorRegistryBuilder::new();
    assert!(builder
        .register(Arc::new(SessionExecutor::new(runtime)))
        .is_ok());
    let reg = Arc::new(builder.build());
    let store = Arc::new(AgentTimerStore::in_memory());
    let lease = TimerExecutionLease {
        timer_id: timer_id.into(),
        agent_id: "agent-a".into(),
        epoch: 1,
        desired_revision: 1,
        mode: TimerConnectivityMode::OfflineAllowed {
            lease_ttl_seconds: 600,
        },
        issued_at_ms: 1_000,
        expires_at_ms: 600_000,
        authorized_permissions: perms,
        revoked: false,
    };
    let applied = store.apply(AgentTimerApplyPayload {
        desired: Some(TimerDesiredItem {
            definition: TimerDefinition {
                timer_id: timer_id.into(),
                owner: TimerOwner::Project {
                    project_id: "proj-1".into(),
                },
                name: "Session Timer".into(),
                description: None,
                schedule: TimerSchedule::Interval {
                    every_seconds: 60,
                    start_at_ms: None,
                },
                executor: TimerExecutorBinding {
                    executor_type: SESSION_EXECUTOR_TYPE.into(),
                    executor_version: SESSION_EXECUTOR_VERSION,
                    config_revision: 1,
                    config,
                },
                placement_policy: TimerPlacementPolicy::Agent {
                    agent_id: "agent-a".into(),
                },
                execution_policy: TimerExecutionPolicy {
                    connectivity_mode: TimerConnectivityMode::OfflineAllowed {
                        lease_ttl_seconds: 600,
                    },
                    ..Default::default()
                },
                enabled: true,
                revision: 1,
                deleted_at_ms: None,
                created_at_ms: 1_000,
                updated_at_ms: 1_000,
            },
            agent_id: "agent-a".into(),
            epoch: 1,
            lease: Some(lease),
            materialized: None,
        }),
        tombstone: None,
    });
    assert!(applied.accepted);
    let mgr = Arc::new(TimerRunManager::open(
        "agent-a".into(),
        store,
        reg,
        Arc::new(UnwiredSessionInstanceChecker),
        None,
        journal_path,
        None,
    ));
    mgr.set_server_connected(true);
    mgr
}

fn slot_trigger(timer_id: &str, slot_ms: i64) -> TimerTriggerRecord {
    TimerTriggerRecord {
        trigger_id: format!("trig-{timer_id}-{slot_ms}"),
        agent_id: "agent-a".into(),
        timer_id: timer_id.into(),
        epoch: 1,
        revision: 1,
        planned_slot_ms: slot_ms,
        enqueued_at_ms: slot_ms,
        provider_kind: "systemd".into(),
    }
}

#[tokio::test]
async fn timer_5675_sc02_existing_session_borrow_skip_and_no_reclaim() {
    let rt = Arc::new(MockRuntime::new());
    rt.sessions
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(
            "borrowed".into(),
            SessionInspection {
                instance_id: "inst-live-1".into(),
                runtime_instance_id: Some("rt-live-1".into()),
                provider_id: Some("claude-code".into()),
                conversation_ref: Some(nession_coding_agent::ConversationRef {
                    scope: nession_coding_agent::HistoryScope {
                        agent_id: "agent-a".into(),
                        provider_id: "claude".into(),
                        storage_scope_id: "scope-live-1".into(),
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
    let cfg = json!({
        "mode": "existing_session",
        "prompt": "Check latest commits",
        "target_session": "borrowed",
        "target_instance_id": "inst-live-1",
        "expected_conversation_id": "conv-1",
        "provider_id": "claude-code",
        "cleanup_policy": "retain_always"
    });
    let mgr = build_manager(
        rt.clone(),
        "timer-sc02",
        cfg,
        vec![SESSION_EXECUTOR_PERMISSION.into()],
        None,
    );

    // First slot submits once and stays Running.
    let run = mgr
        .dispatch_trigger(&slot_trigger("timer-sc02", 2_000), 2_000)
        .await;
    assert_eq!(run.status, TimerRunStatus::Running);
    assert_eq!(run.session_name.as_deref(), Some("borrowed"));
    assert_eq!(run.session_instance_id.as_deref(), Some("inst-live-1"));
    assert_eq!(
        run.cleanup_status,
        Some(TimerSessionCleanupStatus::NotApplicable)
    );
    assert_eq!(run.keep_session, Some(true));
    assert_eq!(rt.submit_calls.load(Ordering::SeqCst), 1);

    // Complete via authoritative #5581 event and confirm zero reclaim.
    *rt.poll_result
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = SessionEventPollResult::Events {
        events: vec![ObservedSessionEvent::ExecutionCompleted {
            result_ref: Some("res-sc02".into()),
            business_outcome: Some("2 commits reviewed".into()),
        }],
        next_cursor: "cur-2".into(),
    };
    let done = mgr
        .observe_run("timer-sc02", &run.run_id, 2_500)
        .await
        .unwrap();
    assert_eq!(done.status, TimerRunStatus::Completed);
    assert_eq!(done.business_outcome.as_deref(), Some("2 commits reviewed"));
    assert_eq!(
        done.cleanup_status,
        Some(TimerSessionCleanupStatus::NotApplicable)
    );
    assert_eq!(rt.terminate_calls.load(Ordering::SeqCst), 0);

    // Busy/manual skips without injecting prompt.
    rt.sessions
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get_mut("borrowed")
        .unwrap()
        .manually_controlled = true;
    let blocked = mgr
        .dispatch_trigger(&slot_trigger("timer-sc02", 3_000), 3_000)
        .await;
    assert_eq!(blocked.status, TimerRunStatus::Blocked);
    assert_eq!(rt.submit_calls.load(Ordering::SeqCst), 1);

    // Stale instance fails closed.
    rt.sessions
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get_mut("borrowed")
        .unwrap()
        .manually_controlled = false;
    rt.sessions
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get_mut("borrowed")
        .unwrap()
        .instance_id = "inst-other".into();
    let stale = mgr
        .dispatch_trigger(&slot_trigger("timer-sc02", 4_000), 4_000)
        .await;
    assert_eq!(stale.status, TimerRunStatus::Blocked);
    assert_eq!(rt.submit_calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn timer_5675_sc03_new_session_lineage_and_server_projection() -> anyhow::Result<()> {
    let srv = TestServer::start().await?;
    let mut client = srv.auth_client().await?;
    let mut agent = srv.register_agent("agent-a").await?;

    let rt = Arc::new(MockRuntime::new());
    let cfg = json!({
        "mode": "new_session",
        "prompt": "Audit build health in read-only mode",
        "project_id": "proj-1",
        "workspace_template": "default",
        "provider_id": "claude-code",
        "model": "sonnet-4",
        "sandbox_profile": "read_only",
        "permission_scope": "read_only",
        "cleanup_policy": "reclaim_on_success"
    });
    // Create Timer on Server first so assignment/epoch exists.
    send_msg(
        &mut client,
        "server.timer.create",
        json!({
            "timer_id": "timer-sc03",
            "owner": { "kind": "project", "project_id": "proj-1" },
            "name": "Health Audit",
            "schedule": { "kind": "interval", "every_seconds": 60 },
            "executor": {
                "executor_type": SESSION_EXECUTOR_TYPE,
                "executor_version": SESSION_EXECUTOR_VERSION,
                "config_revision": 1,
                "config": cfg,
            },
            "placement_policy": { "kind": "agent", "agent_id": "agent-a" },
            "enabled": true,
        }),
    )
    .await?;
    // Respond to agent.timer.apply from Server so assignment proceeds cleanly.
    let apply_msg = recv_for_type(&mut agent, "agent.timer.apply").await?;
    send_msg(
        &mut agent,
        "server.agent.command-response",
        json!({
            "request_id": apply_msg.pointer("/payload/request_id").and_then(Value::as_str).unwrap_or_default(),
            "command": "timer.apply",
            "accepted": true,
        }),
    )
    .await?;
    let created = recv_for_type(&mut client, "server.timer.create").await?;
    assert_eq!(created.pointer("/payload/success"), Some(&json!(true)));

    let mgr = build_manager(
        rt.clone(),
        "timer-sc03",
        cfg,
        vec![SESSION_EXECUTOR_PERMISSION.into()],
        None,
    );
    let r1 = mgr
        .dispatch_trigger(&slot_trigger("timer-sc03", 5_000), 5_000)
        .await;
    let r_dup = mgr
        .dispatch_trigger(&slot_trigger("timer-sc03", 5_000), 5_100)
        .await;
    assert_eq!(r1.run_id, r_dup.run_id);
    assert_eq!(rt.create_calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        rt.last_provenance_origin
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_deref(),
        Some("Timer")
    );

    *rt.poll_result
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = SessionEventPollResult::Events {
        events: vec![ObservedSessionEvent::ExecutionCompleted {
            result_ref: Some("res-sc03".into()),
            business_outcome: Some("0 regressions found".into()),
        }],
        next_cursor: "cur-3".into(),
    };
    let done = mgr
        .observe_run("timer-sc03", &r1.run_id, 5_500)
        .await
        .unwrap();
    assert_eq!(done.status, TimerRunStatus::Completed);
    assert_eq!(
        done.cleanup_status,
        Some(TimerSessionCleanupStatus::Reclaimed)
    );

    // Flush sanitized run record to Server and verify SQLite m019 projection.
    send_msg(
        &mut agent,
        "server.agent.timer-runs",
        json!({ "agent_id": "agent-a", "runs": [done] }),
    )
    .await?;
    tokio::time::sleep(Duration::from_millis(120)).await;
    send_msg(
        &mut client,
        "server.timer.runs",
        json!({ "timer_id": "timer-sc03", "limit": 10 }),
    )
    .await?;
    let runs_reply = recv_for_type(&mut client, "server.timer.runs").await?;
    let row = runs_reply
        .pointer("/payload/runs/0")
        .expect("persisted timer run row");
    assert_eq!(row.get("provider_id"), Some(&json!("claude")));
    assert_eq!(row.get("conversation_id"), Some(&json!("conv-1")));
    assert_eq!(row.get("native_turn_ref"), Some(&json!("turn-1")));
    assert_eq!(
        row.get("business_outcome"),
        Some(&json!("0 regressions found"))
    );
    assert_eq!(row.get("cleanup_status"), Some(&json!("reclaimed")));
    Ok(())
}

#[tokio::test]
async fn timer_5675_sc04_recovery_expired_cursor_and_indeterminate() {
    let dir = tempfile::tempdir().unwrap();
    let jpath = dir.path().join("journal.json");
    let rt = Arc::new(MockRuntime::new());
    let cfg = json!({
        "mode": "new_session",
        "prompt": "Check pending queue",
        "project_id": "proj-1",
        "provider_id": "codex",
        "permission_scope": "read_only",
        "cleanup_policy": "reclaim_on_success"
    });
    let mgr = build_manager(
        rt.clone(),
        "timer-sc04",
        cfg.clone(),
        vec![SESSION_EXECUTOR_PERMISSION.into()],
        Some(jpath.clone()),
    );

    // Quiet terminal never completes
    let r1 = mgr
        .dispatch_trigger(&slot_trigger("timer-sc04", 1_000), 1_000)
        .await;
    let obs1 = mgr
        .observe_run("timer-sc04", &r1.run_id, 1_100)
        .await
        .unwrap();
    assert_eq!(obs1.status, TimerRunStatus::Running);

    // Ambiguous cancel keeps Unknown with possible_external_side_effect=true
    let cancelled = mgr.cancel_run("timer-sc04", &r1.run_id, 1_200).await;
    assert_eq!(cancelled.run.unwrap().status, TimerRunStatus::Unknown);

    // Expired cursor triggers snapshot fallback (never infers success from silence)
    let r2 = mgr
        .dispatch_trigger(&slot_trigger("timer-sc04", 2_000), 2_000)
        .await;
    *rt.poll_result
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = SessionEventPollResult::CursorExpired;
    *rt.snapshot_state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) =
        SessionSnapshotState::WaitingAttention {
            reason: "approval required".into(),
        };
    let obs2 = mgr
        .observe_run("timer-sc04", &r2.run_id, 2_100)
        .await
        .unwrap();
    assert_eq!(obs2.status, TimerRunStatus::WaitingAttention);
    assert_eq!(obs2.attention_reason.as_deref(), Some("approval required"));

    // Simulate restart with active run having submission_receipt -> Unknown (no retry)
    let recovered = mgr.recover_after_restart(3_000);
    assert!(recovered.iter().any(|r| r.run_id == r2.run_id
        && r.status == TimerRunStatus::Unknown
        && r.possible_external_side_effect));

    // Indeterminate submit becomes Unknown without retry
    *rt.submit_result
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = AdapterSubmitResult::Indeterminate {
        reason: "transport dropped after send".into(),
    };
    let r3 = mgr
        .dispatch_trigger(&slot_trigger("timer-sc04", 4_000), 4_000)
        .await;
    assert_eq!(r3.status, TimerRunStatus::Unknown);
    assert!(r3.possible_external_side_effect);
    assert!(!r3.exactly_once_guaranteed);
}

#[tokio::test]
async fn timer_5675_sc05_reclaim_keep_session_fence_and_independent_cleanup() -> anyhow::Result<()>
{
    let srv = TestServer::start().await?;
    let mut client = srv.auth_client().await?;
    let mut agent = srv.register_agent("agent-a").await?;

    let rt = Arc::new(MockRuntime::new());
    let cfg = json!({
        "mode": "new_session",
        "prompt": "Verify managed lifecycle",
        "project_id": "proj-1",
        "provider_id": "claude-code",
        "permission_scope": "read_only",
        "cleanup_policy": "reclaim_on_success"
    });
    send_msg(
        &mut client,
        "server.timer.create",
        json!({
            "timer_id": "timer-sc05",
            "owner": { "kind": "project", "project_id": "proj-1" },
            "name": "Lifecycle Test",
            "schedule": { "kind": "interval", "every_seconds": 60 },
            "executor": {
                "executor_type": SESSION_EXECUTOR_TYPE,
                "executor_version": SESSION_EXECUTOR_VERSION,
                "config_revision": 1,
                "config": cfg,
            },
            "placement_policy": { "kind": "agent", "agent_id": "agent-a" },
            "enabled": true,
        }),
    )
    .await?;
    let apply_msg = recv_for_type(&mut agent, "agent.timer.apply").await?;
    send_msg(
        &mut agent,
        "server.agent.command-response",
        json!({
            "request_id": apply_msg.pointer("/payload/request_id").and_then(Value::as_str).unwrap_or_default(),
            "command": "timer.apply",
            "accepted": true,
        }),
    )
    .await?;
    let _ = recv_for_type(&mut client, "server.timer.create").await?;

    let mgr = build_manager(
        rt.clone(),
        "timer-sc05",
        cfg,
        vec![SESSION_EXECUTOR_PERMISSION.into()],
        None,
    );
    let r1 = mgr
        .dispatch_trigger(&slot_trigger("timer-sc05", 1_000), 1_000)
        .await;

    // Invoke server.timer.keep-session end-to-end and verify atomic detach fence
    send_msg(
        &mut client,
        "server.timer.keep-session",
        json!({ "timer_id": "timer-sc05", "run_id": r1.run_id }),
    )
    .await?;
    let keep_cmd = recv_for_type(&mut agent, "agent.timer.keep-session").await?;
    let keep_req: AgentTimerKeepSessionPayload =
        serde_json::from_value(keep_cmd.get("payload").cloned().unwrap())?;
    let keep_reply = mgr
        .keep_session(&keep_req.timer_id, &keep_req.run_id, 1_200)
        .await;
    let mut keep_body = serde_json::to_value(&keep_reply)?;
    keep_body.as_object_mut().unwrap().insert(
        "request_id".into(),
        keep_cmd.pointer("/payload/request_id").cloned().unwrap(),
    );
    send_msg(&mut agent, "server.agent.command-response", keep_body).await?;
    let client_keep = recv_for_type(&mut client, "server.timer.keep-session").await?;
    assert_eq!(client_keep.pointer("/payload/success"), Some(&json!(true)));
    assert_eq!(
        client_keep.pointer("/payload/run/cleanup_status"),
        Some(&json!("detached_keep_session"))
    );

    // Completion after keep_session MUST NOT terminate the Session.
    *rt.poll_result
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = SessionEventPollResult::Events {
        events: vec![ObservedSessionEvent::ExecutionCompleted {
            result_ref: Some("res-kept".into()),
            business_outcome: Some("kept ok".into()),
        }],
        next_cursor: "cur-k".into(),
    };
    let done_kept = mgr
        .observe_run("timer-sc05", &r1.run_id, 1_500)
        .await
        .unwrap();
    assert_eq!(done_kept.status, TimerRunStatus::Completed);
    assert_eq!(
        done_kept.cleanup_status,
        Some(TimerSessionCleanupStatus::DetachedKeepSession)
    );
    assert_eq!(rt.terminate_calls.load(Ordering::SeqCst), 0);

    // Cleanup failure stays independent of execution status=Completed.
    let r2 = mgr
        .dispatch_trigger(&slot_trigger("timer-sc05", 2_000), 2_000)
        .await;
    *rt.fail_terminate
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some("tmux busy".into());
    let done_fail_cleanup = mgr
        .observe_run("timer-sc05", &r2.run_id, 2_500)
        .await
        .unwrap();
    assert_eq!(done_fail_cleanup.status, TimerRunStatus::Completed);
    assert_eq!(
        done_fail_cleanup.cleanup_status,
        Some(TimerSessionCleanupStatus::Failed)
    );
    Ok(())
}

#[tokio::test]
async fn timer_5675_sc06_permissions_secrets_readonly_and_cross_project() {
    let rt = Arc::new(MockRuntime::new());
    let cfg = json!({
        "mode": "new_session",
        "prompt": "Read-only inspection",
        "project_id": "proj-1",
        "provider_id": "claude-code",
        "sandbox_profile": "read_only",
        "permission_scope": "read_only",
        "cleanup_policy": "reclaim_on_success"
    });

    // Missing explicit permission blocks fail-closed.
    let unauth_mgr = build_manager(rt.clone(), "timer-sc06-u", cfg.clone(), Vec::new(), None);
    let r_unauth = unauth_mgr
        .dispatch_trigger(&slot_trigger("timer-sc06-u", 1_000), 1_000)
        .await;
    assert_eq!(r_unauth.status, TimerRunStatus::Blocked);

    // Unenforceable read_only fails closed in prepare.
    *rt.read_only_supported
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = false;
    let ro_mgr = build_manager(
        rt.clone(),
        "timer-sc06-ro",
        cfg,
        vec![SESSION_EXECUTOR_PERMISSION.into()],
        None,
    );
    let r_ro = ro_mgr
        .dispatch_trigger(&slot_trigger("timer-sc06-ro", 2_000), 2_000)
        .await;
    assert_eq!(r_ro.status, TimerRunStatus::Blocked);
    assert_eq!(rt.create_calls.load(Ordering::SeqCst), 0);

    // Cross-project, agy sandbox override, and secret prompt rejected.
    let cross: SessionExecutorConfig = serde_json::from_value(json!({
        "mode": "new_session",
        "prompt": "Inspect",
        "project_id": "proj-foreign",
        "provider_id": "claude-code"
    }))
    .unwrap();
    assert_eq!(
        validate_session_executor_config(&cross, "project", "proj-1")
            .unwrap_err()
            .kind,
        TimerErrorKind::Unauthorized
    );

    let agy_sandbox: SessionExecutorConfig = serde_json::from_value(json!({
        "mode": "new_session",
        "prompt": "Inspect",
        "project_id": "proj-1",
        "provider_id": "agy",
        "sandbox_profile": "read_only"
    }))
    .unwrap();
    assert!(validate_session_executor_config(&agy_sandbox, "project", "proj-1").is_err());

    let secret_cfg: SessionExecutorConfig = serde_json::from_value(json!({
        "mode": "new_session",
        "prompt": "token=ghp_1234567890secret",
        "project_id": "proj-1",
        "provider_id": "claude-code"
    }))
    .unwrap();
    assert!(validate_session_executor_config(&secret_cfg, "project", "proj-1").is_err());

    // Registry validation also refuses without side effect.
    let mut builder = ExecutorRegistryBuilder::new();
    builder
        .register(Arc::new(SessionExecutor::new(rt)))
        .unwrap();
    let reg = builder.build();
    let bad_binding = TimerExecutorBinding {
        executor_type: SESSION_EXECUTOR_TYPE.into(),
        executor_version: SESSION_EXECUTOR_VERSION,
        config_revision: 1,
        config: json!({
            "mode": "new_session",
            "prompt": "ok",
            "project_id": "proj-1",
            "provider_id": "claude-code",
            "extra_field": true
        }),
    };
    let ctx = ExecutorValidationContext {
        agent_id: "agent-a".into(),
        timer_id: "timer-sc06".into(),
        owner_kind: "project".into(),
        owner_id: "proj-1".into(),
        granted_permissions: vec![SESSION_EXECUTOR_PERMISSION.into()],
    };
    assert!(reg
        .validate_and_authorize(&bad_binding, &[SESSION_EXECUTOR_PERMISSION.into()], &ctx)
        .is_err());
}
