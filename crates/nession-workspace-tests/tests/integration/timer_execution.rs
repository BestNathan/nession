//! End-to-end integration tests for #3809 generic Executor Registry, durable
//! Run Manager/journal, epoch/lease fencing, offline behavior, stale Session
//! instance rejection, and sanitized Agent → Server run history projection.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use futures_util::{SinkExt, StreamExt};
use nession_agent::timer::executor::{
    ExecutorCancelContext, ExecutorCancelOutcome, ExecutorError, ExecutorInvocationContext,
    ExecutorRegistryBuilder, ExecutorStartReceipt, TimerExecutorHandler,
};
use nession_agent::timer::run_manager::{
    SessionInstanceChecker, TimerRunManager, UnwiredSessionInstanceChecker,
};
use nession_agent::timer::trigger::{DurableTriggerQueue, TimerTriggerRecord};
use nession_agent::timer::AgentTimerStore;
use nession_protocol::contracts::timer::v1::{
    AgentTimerApplyPayload, AgentTimerRunsReportPayload, TimerConnectivityMode, TimerDefinition,
    TimerDesiredItem, TimerExecutionLease, TimerExecutionPolicy, TimerExecutorAvailability,
    TimerExecutorBinding, TimerExecutorDescriptor, TimerExecutorSideEffect, TimerMissedSlotPolicy,
    TimerMissingTargetPolicy, TimerOverlapPolicy, TimerOwner, TimerPlacementPolicy, TimerRunStatus,
    TimerSchedule,
};
use nession_protocol::{ContractDescriptor, ContractVersion, ProtocolDescriptor, ProtocolManifest};
use nession_server::db::Database;
use nession_server::server::WebSocketServer;
use serde_json::{json, Value};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message as WsMessage;

const OWNER_TOKEN: &str = "owner-timer-3809-token";

type WsStream =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

struct FixedSessionChecker(Result<(), String>);

#[async_trait]
impl SessionInstanceChecker for FixedSessionChecker {
    async fn verify_session_instance(
        &self,
        _agent_id: &str,
        _session_name: &str,
        _expected_instance_id: &str,
    ) -> Result<(), String> {
        self.0.clone()
    }
}

struct MockExtExecutor {
    calls: Arc<AtomicUsize>,
    delay_ms: u64,
    ambiguous_cancel: bool,
    secret_summary: bool,
    raw_log: Option<String>,
}

#[async_trait]
impl TimerExecutorHandler for MockExtExecutor {
    fn descriptor(&self) -> TimerExecutorDescriptor {
        TimerExecutorDescriptor {
            executor_type: "ext.demo".into(),
            executor_version: 1,
            owner: "demo-ext".into(),
            description: "Deterministic integration test executor".into(),
            input_schema: json!({
                "type": "object",
                "properties": { "note": { "type": "string" } },
                "additionalProperties": false
            }),
            output_schema: json!({ "type": "object" }),
            portability: vec!["linux".into(), "macos".into()],
            availability: TimerExecutorAvailability::Available,
            availability_reason: None,
            required_permissions: vec!["ext.demo.run".into()],
            side_effect: TimerExecutorSideEffect::External,
            supports_idempotent_replay: false,
            supports_cancellation: !self.ambiguous_cancel,
        }
    }

    async fn start(
        &self,
        ctx: &ExecutorInvocationContext,
    ) -> Result<ExecutorStartReceipt, ExecutorError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.delay_ms > 0 {
            tokio::time::sleep(Duration::from_millis(self.delay_ms)).await;
        }
        let summary = if self.secret_summary {
            "completed with token sk-verysecretkey123456".into()
        } else {
            "completed cleanly".into()
        };
        Ok(ExecutorStartReceipt::Completed {
            submission_receipt: format!("rcpt-{}", ctx.run_id),
            result_ref: Some(format!("ref-{}", ctx.run_id)),
            result_summary: Some(summary),
            raw_log: self.raw_log.clone(),
            session_meta: None,
        })
    }

    async fn cancel(
        &self,
        _ctx: &ExecutorCancelContext,
    ) -> Result<ExecutorCancelOutcome, ExecutorError> {
        if self.ambiguous_cancel {
            Ok(ExecutorCancelOutcome::Ambiguous {
                reason: "external side effect status unconfirmed".into(),
            })
        } else {
            Ok(ExecutorCancelOutcome::Stopped {
                reason: Some("confirmed stopped".into()),
            })
        }
    }
}

struct ServerHarness {
    addr: std::net::SocketAddr,
    _dir: tempfile::TempDir,
    handle: tokio::task::JoinHandle<()>,
}

impl ServerHarness {
    async fn start() -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        let db_path = dir
            .path()
            .join("timer3809.db")
            .to_string_lossy()
            .into_owned();
        let config = nession_common::config::ServerConfig {
            listen_address: "127.0.0.1:0".to_string(),
            tls_cert_path: String::new(),
            tls_key_path: String::new(),
            auth_token: OWNER_TOKEN.to_string(),
            allowed_origins: vec!["https://app.example.test".to_string()],
            heartbeat_interval_secs: 10,
            heartbeat_timeout_secs: 30,
            image_blob_dir: format!("{db_path}.images/blobs"),
            image_build_dir: format!("{db_path}.images/build"),
            db_path: db_path.clone(),
            ..Default::default()
        };
        let db = Arc::new(Database::new(&db_path).await?);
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

impl Drop for ServerHarness {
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
        let frame = tokio::time::timeout(remaining, ws.next())
            .await?
            .ok_or_else(|| anyhow::anyhow!("ws closed waiting for {expected}"))??;
        if let WsMessage::Text(text) = frame {
            let val: Value = serde_json::from_str(&text)?;
            if val.get("msg_type").and_then(Value::as_str) == Some(expected) {
                return Ok(val);
            }
        }
    }
}

fn build_desired(
    timer_id: &str,
    agent_id: &str,
    epoch: u64,
    policy: TimerExecutionPolicy,
    placement: TimerPlacementPolicy,
    lease: Option<TimerExecutionLease>,
) -> TimerDesiredItem {
    TimerDesiredItem {
        definition: TimerDefinition {
            timer_id: timer_id.into(),
            owner: TimerOwner::User {
                owner_id: "owner-1".into(),
            },
            name: format!("Timer {timer_id}"),
            description: None,
            schedule: TimerSchedule::Interval {
                every_seconds: 60,
                start_at_ms: None,
            },
            executor: TimerExecutorBinding {
                executor_type: "ext.demo".into(),
                executor_version: 1,
                config_revision: 1,
                config: json!({ "note": "run" }),
            },
            placement_policy: placement,
            execution_policy: policy,
            enabled: true,
            revision: 1,
            deleted_at_ms: None,
            created_at_ms: 1_000,
            updated_at_ms: 1_000,
        },
        agent_id: agent_id.into(),
        epoch,
        lease,
        materialized: None,
    }
}

fn build_lease(
    timer_id: &str,
    agent_id: &str,
    epoch: u64,
    mode: TimerConnectivityMode,
    issued_at_ms: i64,
    expires_at_ms: i64,
) -> TimerExecutionLease {
    TimerExecutionLease {
        timer_id: timer_id.into(),
        agent_id: agent_id.into(),
        epoch,
        desired_revision: 1,
        mode,
        authorized_permissions: vec!["ext.demo.run".into()],
        issued_at_ms,
        expires_at_ms,
        revoked: false,
    }
}

#[tokio::test]
async fn timer_3809_sc02_durable_journal_dedupe_overlap_timeout_and_crash_unknown() {
    let dir = tempfile::tempdir().unwrap();
    let trigger_dir = dir.path().join("triggers");
    let journal_path = dir.path().join("journal.json");
    let log_dir = dir.path().join("logs");

    let calls = Arc::new(AtomicUsize::new(0));
    let mut builder = ExecutorRegistryBuilder::new();
    builder
        .register(Arc::new(MockExtExecutor {
            calls: Arc::clone(&calls),
            delay_ms: 0,
            ambiguous_cancel: false,
            secret_summary: false,
            raw_log: Some("raw log line".into()),
        }))
        .unwrap();
    let store = Arc::new(AgentTimerStore::in_memory());
    let queue = DurableTriggerQueue::new(trigger_dir);
    let mgr = TimerRunManager::open(
        "agent-a".into(),
        Arc::clone(&store),
        Arc::new(builder.build()),
        Arc::new(UnwiredSessionInstanceChecker),
        Some(queue.clone()),
        Some(journal_path.clone()),
        Some(log_dir.clone()),
    );
    mgr.set_server_connected(true);

    let l = build_lease(
        "timer-dedupe",
        "agent-a",
        1,
        TimerConnectivityMode::OnlineRequired,
        1_000,
        10_000,
    );
    let item = build_desired(
        "timer-dedupe",
        "agent-a",
        1,
        TimerExecutionPolicy {
            overlap: TimerOverlapPolicy::Skip,
            missed_slot: TimerMissedSlotPolicy::BoundedCatchUp,
            ..TimerExecutionPolicy::default()
        },
        TimerPlacementPolicy::Agent {
            agent_id: "agent-a".into(),
        },
        Some(l),
    );
    store
        .apply(AgentTimerApplyPayload {
            desired: Some(item),
            tombstone: None,
        })
        .accepted
        .then_some(())
        .unwrap();

    // Enqueue identical slot twice; durable drain creates exactly one Run.
    let trig1 = TimerTriggerRecord {
        trigger_id: "tr-1".into(),
        agent_id: "agent-a".into(),
        timer_id: "timer-dedupe".into(),
        epoch: 1,
        revision: 1,
        planned_slot_ms: 5_000,
        enqueued_at_ms: 5_001,
        provider_kind: "systemd".into(),
    };
    let trig2 = TimerTriggerRecord {
        trigger_id: "tr-2".into(),
        ..trig1.clone()
    };
    queue.enqueue(&trig1).unwrap();
    queue.enqueue(&trig2).unwrap();
    let drained = mgr.drain_trigger_queue(5_010).await;
    assert_eq!(drained.len(), 2);
    assert_eq!(drained[0].run_id, drained[1].run_id);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(!drained[0].exactly_once_guaranteed);
    assert!(queue.list_pending().unwrap().is_empty());

    // Timeout with ambiguous cancel marks run `unknown` and never retries.
    let timeout_calls = Arc::new(AtomicUsize::new(0));
    let mut tb = ExecutorRegistryBuilder::new();
    tb.register(Arc::new(MockExtExecutor {
        calls: Arc::clone(&timeout_calls),
        delay_ms: 2_500,
        ambiguous_cancel: true,
        secret_summary: false,
        raw_log: None,
    }))
    .unwrap();
    let tmgr =
        TimerRunManager::in_memory("agent-a".into(), Arc::clone(&store), Arc::new(tb.build()));
    tmgr.set_server_connected(true);
    let lt = build_lease(
        "timer-timeout",
        "agent-a",
        1,
        TimerConnectivityMode::OnlineRequired,
        1_000,
        10_000,
    );
    store.apply(AgentTimerApplyPayload {
        desired: Some(build_desired(
            "timer-timeout",
            "agent-a",
            1,
            TimerExecutionPolicy {
                timeout_seconds: 1,
                ..TimerExecutionPolicy::default()
            },
            TimerPlacementPolicy::Agent {
                agent_id: "agent-a".into(),
            },
            Some(lt),
        )),
        tombstone: None,
    });
    let timed = tmgr
        .dispatch_trigger(
            &TimerTriggerRecord {
                trigger_id: "tr-to".into(),
                agent_id: "agent-a".into(),
                timer_id: "timer-timeout".into(),
                epoch: 1,
                revision: 1,
                planned_slot_ms: 6_000,
                enqueued_at_ms: 6_000,
                provider_kind: "internal".into(),
            },
            6_000,
        )
        .await;
    assert_eq!(timed.status, TimerRunStatus::Unknown);
    assert!(timed.possible_external_side_effect);
    assert!(!timed.exactly_once_guaranteed);
    assert_eq!(timeout_calls.load(Ordering::SeqCst), 1);

    // Crash/restart after persisting an in-flight run with submission receipt
    // recovers honestly as `unknown`.
    let mut raw: Value = serde_json::from_slice(&std::fs::read(&journal_path).unwrap()).unwrap();
    let run_id = drained[0].run_id.clone();
    if let Some(entry) = raw
        .get_mut("runs")
        .and_then(|r| r.get_mut(&run_id))
        .and_then(Value::as_object_mut)
    {
        entry.insert("status".into(), json!("running"));
        entry.insert("finished_at_ms".into(), Value::Null);
    }
    std::fs::write(&journal_path, serde_json::to_vec_pretty(&raw).unwrap()).unwrap();

    let restarted = TimerRunManager::open(
        "agent-a".into(),
        store,
        Arc::new(ExecutorRegistryBuilder::new().build()),
        Arc::new(UnwiredSessionInstanceChecker),
        None,
        Some(journal_path),
        Some(log_dir),
    );
    let rec = restarted.recover_after_restart(9_000);
    assert_eq!(rec.len(), 1);
    assert_eq!(rec[0].status, TimerRunStatus::Unknown);
    assert!(rec[0].possible_external_side_effect);
}

#[tokio::test]
async fn timer_3809_sc03_two_agent_partition_epoch_fencing_leases_and_stale_session() {
    let calls_a = Arc::new(AtomicUsize::new(0));
    let calls_b = Arc::new(AtomicUsize::new(0));

    let mut reg_a = ExecutorRegistryBuilder::new();
    reg_a
        .register(Arc::new(MockExtExecutor {
            calls: Arc::clone(&calls_a),
            delay_ms: 0,
            ambiguous_cancel: false,
            secret_summary: false,
            raw_log: None,
        }))
        .unwrap();
    let mut reg_b = ExecutorRegistryBuilder::new();
    reg_b
        .register(Arc::new(MockExtExecutor {
            calls: Arc::clone(&calls_b),
            delay_ms: 0,
            ambiguous_cancel: false,
            secret_summary: false,
            raw_log: None,
        }))
        .unwrap();

    let store_a = Arc::new(AgentTimerStore::in_memory());
    let store_b = Arc::new(AgentTimerStore::in_memory());
    let mgr_a = TimerRunManager::open(
        "agent-a".into(),
        Arc::clone(&store_a),
        Arc::new(reg_a.build()),
        Arc::new(FixedSessionChecker(Err("stale Session instance".into()))),
        None,
        None,
        None,
    );
    let mgr_b = TimerRunManager::open(
        "agent-b".into(),
        Arc::clone(&store_b),
        Arc::new(reg_b.build()),
        Arc::new(FixedSessionChecker(Ok(()))),
        None,
        None,
        None,
    );

    // Online-required refuses while partitioned; no implicit dispatch on agent-b.
    let l_on = build_lease(
        "timer-part",
        "agent-a",
        2,
        TimerConnectivityMode::OnlineRequired,
        1_000,
        10_000,
    );
    store_a.apply(AgentTimerApplyPayload {
        desired: Some(build_desired(
            "timer-part",
            "agent-a",
            2,
            TimerExecutionPolicy::default(),
            TimerPlacementPolicy::Agent {
                agent_id: "agent-a".into(),
            },
            Some(l_on),
        )),
        tombstone: None,
    });
    let offline_blocked = mgr_a
        .dispatch_trigger(
            &TimerTriggerRecord {
                trigger_id: "p1".into(),
                agent_id: "agent-a".into(),
                timer_id: "timer-part".into(),
                epoch: 2,
                revision: 1,
                planned_slot_ms: 2_000,
                enqueued_at_ms: 2_000,
                provider_kind: "systemd".into(),
            },
            2_000,
        )
        .await;
    assert_eq!(offline_blocked.status, TimerRunStatus::Blocked);
    assert_eq!(calls_a.load(Ordering::SeqCst), 0);
    assert_eq!(calls_b.load(Ordering::SeqCst), 0);

    // Stale epoch (1 < 2) refuses even when online.
    mgr_a.set_server_connected(true);
    let stale_epoch = mgr_a
        .dispatch_trigger(
            &TimerTriggerRecord {
                trigger_id: "p2".into(),
                agent_id: "agent-a".into(),
                timer_id: "timer-part".into(),
                epoch: 1,
                revision: 1,
                planned_slot_ms: 3_000,
                enqueued_at_ms: 3_000,
                provider_kind: "systemd".into(),
            },
            3_000,
        )
        .await;
    assert_eq!(stale_epoch.status, TimerRunStatus::Blocked);

    // Offline-allowed executes before expiry and blocks after expiry.
    let l_off = build_lease(
        "timer-lease",
        "agent-b",
        1,
        TimerConnectivityMode::OfflineAllowed {
            lease_ttl_seconds: 30,
        },
        1_000,
        5_000,
    );
    store_b.apply(AgentTimerApplyPayload {
        desired: Some(build_desired(
            "timer-lease",
            "agent-b",
            1,
            TimerExecutionPolicy {
                connectivity_mode: TimerConnectivityMode::OfflineAllowed {
                    lease_ttl_seconds: 30,
                },
                ..TimerExecutionPolicy::default()
            },
            TimerPlacementPolicy::Agent {
                agent_id: "agent-b".into(),
            },
            Some(l_off),
        )),
        tombstone: None,
    });
    let ok_before = mgr_b
        .dispatch_trigger(
            &TimerTriggerRecord {
                trigger_id: "b1".into(),
                agent_id: "agent-b".into(),
                timer_id: "timer-lease".into(),
                epoch: 1,
                revision: 1,
                planned_slot_ms: 4_000,
                enqueued_at_ms: 4_000,
                provider_kind: "internal".into(),
            },
            4_000,
        )
        .await;
    assert_eq!(ok_before.status, TimerRunStatus::Completed);
    let blk_after = mgr_b
        .dispatch_trigger(
            &TimerTriggerRecord {
                trigger_id: "b2".into(),
                agent_id: "agent-b".into(),
                timer_id: "timer-lease".into(),
                epoch: 1,
                revision: 1,
                planned_slot_ms: 6_000,
                enqueued_at_ms: 6_000,
                provider_kind: "internal".into(),
            },
            6_000,
        )
        .await;
    assert_eq!(blk_after.status, TimerRunStatus::Blocked);
    assert_eq!(calls_b.load(Ordering::SeqCst), 1);

    // Stale Session instance fails/blocks according to explicit policy.
    let l_sess = build_lease(
        "timer-stale-sess",
        "agent-a",
        1,
        TimerConnectivityMode::OnlineRequired,
        1_000,
        10_000,
    );
    store_a.apply(AgentTimerApplyPayload {
        desired: Some(build_desired(
            "timer-stale-sess",
            "agent-a",
            1,
            TimerExecutionPolicy {
                missing_target: TimerMissingTargetPolicy::Fail,
                ..TimerExecutionPolicy::default()
            },
            TimerPlacementPolicy::SessionAffinity {
                agent_id: "agent-a".into(),
                session_name: "work".into(),
                instance_id: "inst-old".into(),
            },
            Some(l_sess),
        )),
        tombstone: None,
    });
    let stale_sess = mgr_a
        .dispatch_trigger(
            &TimerTriggerRecord {
                trigger_id: "s1".into(),
                agent_id: "agent-a".into(),
                timer_id: "timer-stale-sess".into(),
                epoch: 1,
                revision: 1,
                planned_slot_ms: 4_500,
                enqueued_at_ms: 4_500,
                provider_kind: "systemd".into(),
            },
            4_500,
        )
        .await;
    assert_eq!(stale_sess.status, TimerRunStatus::Failed);
}

#[tokio::test]
async fn timer_3809_sc04_reconnect_sanitized_projection_and_local_raw_logs() {
    let harness = ServerHarness::start().await.unwrap();
    let mut agent_ws = harness.register_agent("agent-a").await.unwrap();
    let mut client_ws = harness.auth_client().await.unwrap();

    // Create Server-owned Timer assigned to agent-a.
    send_msg(
        &mut client_ws,
        "server.timer.create",
        json!({
            "timer_id": "timer-history",
            "owner": { "kind": "user", "owner_id": "u1" },
            "name": "History check",
            "schedule": { "kind": "interval", "every_seconds": 60 },
            "executor": {
                "executor_type": "ext.demo",
                "executor_version": 1,
                "config_revision": 1,
                "config": { "note": "hi" }
            },
            "placement_policy": { "kind": "agent", "agent_id": "agent-a" }
        }),
    )
    .await
    .unwrap();
    // Reply to agent.timer.apply so create finishes cleanly.
    let apply_cmd = recv_for_type(&mut agent_ws, "agent.timer.apply")
        .await
        .unwrap();
    let req_id = apply_cmd
        .pointer("/payload/request_id")
        .and_then(Value::as_str)
        .unwrap()
        .to_string();
    send_msg(
        &mut agent_ws,
        "server.agent.command-response",
        json!({
            "request_id": req_id,
            "command": "timer.apply",
            "accepted": true,
            "stale_ignored": false,
            "observed": {
                "timer_id": "timer-history",
                "epoch": 1,
                "applied_revision": 1,
                "deployment_status": "ready",
                "provider_kind": "systemd",
                "next_due_at_ms": 9_999,
                "observed_at_ms": 2_000,
                "tombstoned": false
            }
        }),
    )
    .await
    .unwrap();
    let create_reply = recv_for_type(&mut client_ws, "server.timer.create")
        .await
        .unwrap();
    assert_eq!(
        create_reply
            .pointer("/payload/success")
            .and_then(Value::as_bool),
        Some(true)
    );

    // Run on Agent with local raw log and a credential prefix inside summary.
    let dir = tempfile::tempdir().unwrap();
    let mut reg = ExecutorRegistryBuilder::new();
    reg.register(Arc::new(MockExtExecutor {
        calls: Arc::new(AtomicUsize::new(0)),
        delay_ms: 0,
        ambiguous_cancel: false,
        secret_summary: true,
        raw_log: Some("FULL_RAW_LOCAL_LOG_ONLY_ON_AGENT".into()),
    }))
    .unwrap();
    let store = Arc::new(AgentTimerStore::in_memory());
    let l = build_lease(
        "timer-history",
        "agent-a",
        1,
        TimerConnectivityMode::OnlineRequired,
        1_000,
        10_000,
    );
    store.apply(AgentTimerApplyPayload {
        desired: Some(build_desired(
            "timer-history",
            "agent-a",
            1,
            TimerExecutionPolicy::default(),
            TimerPlacementPolicy::Agent {
                agent_id: "agent-a".into(),
            },
            Some(l),
        )),
        tombstone: None,
    });
    let mgr = TimerRunManager::open(
        "agent-a".into(),
        store,
        Arc::new(reg.build()),
        Arc::new(UnwiredSessionInstanceChecker),
        None,
        Some(dir.path().join("journal.json")),
        Some(dir.path().join("logs")),
    );
    mgr.set_server_connected(true);
    let run = mgr
        .dispatch_trigger(
            &TimerTriggerRecord {
                trigger_id: "tr-hist".into(),
                agent_id: "agent-a".into(),
                timer_id: "timer-history".into(),
                epoch: 1,
                revision: 1,
                planned_slot_ms: 2_500,
                enqueued_at_ms: 2_500,
                provider_kind: "systemd".into(),
            },
            2_500,
        )
        .await;
    assert!(run.local_log_retained);
    assert!(!run.result_summary.as_deref().unwrap().contains("sk-"));
    let local_log = std::fs::read_to_string(mgr.local_log_path(&run.run_id).unwrap()).unwrap();
    assert!(
        local_log.contains("[event_observed] [info] FULL_RAW_LOCAL_LOG_ONLY_ON_AGENT"),
        "expected structured local log entry, got: {local_log}"
    );

    // Flush sanitized report over real WebSocket to Server (`server.agent.timer-runs`).
    let pending = mgr.pending_reports();
    assert_eq!(pending.len(), 1);
    send_msg(
        &mut agent_ws,
        "server.agent.timer-runs",
        serde_json::to_value(AgentTimerRunsReportPayload {
            agent_id: "agent-a".into(),
            runs: pending,
        })
        .unwrap(),
    )
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(120)).await;

    // Query Server run history (`server.timer.runs`).
    send_msg(
        &mut client_ws,
        "server.timer.runs",
        json!({ "timer_id": "timer-history", "limit": 10 }),
    )
    .await
    .unwrap();
    let runs_reply = recv_for_type(&mut client_ws, "server.timer.runs")
        .await
        .unwrap();
    assert_eq!(
        runs_reply
            .pointer("/payload/success")
            .and_then(Value::as_bool),
        Some(true)
    );
    assert_eq!(
        runs_reply
            .pointer("/payload/last_outcome")
            .and_then(Value::as_str),
        Some("completed")
    );
    assert_eq!(
        runs_reply
            .pointer("/payload/next_due_at_ms")
            .and_then(Value::as_i64),
        Some(9_999)
    );
    let projected = runs_reply
        .pointer("/payload/runs/0")
        .cloned()
        .unwrap_or(Value::Null);
    assert_eq!(
        projected.get("run_id").and_then(Value::as_str),
        Some(run.run_id.as_str())
    );
    assert_eq!(
        projected
            .get("exactly_once_guaranteed")
            .and_then(Value::as_bool),
        Some(false)
    );
    assert_eq!(
        projected.get("local_log_retained").and_then(Value::as_bool),
        Some(true)
    );
    assert!(!projected
        .get("result_summary")
        .and_then(Value::as_str)
        .unwrap_or("")
        .contains("sk-verysecret"));
    assert!(!runs_reply
        .to_string()
        .contains("FULL_RAW_LOCAL_LOG_ONLY_ON_AGENT"));
}
