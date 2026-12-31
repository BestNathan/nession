//! End-to-end protocol/runtime integration tests for #3807 Server-owned Timer
//! definitions, placement, CAS, tombstones, reconnect reconciliation, and
//! fencing.
//!
//! Exercises the real `WebSocketServer`, real SQLite WAL store (with restart),
//! real WebSocket Client and Agent framing, and the real disk-backed
//! `nession_agent::timer::AgentTimerStore`.

use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use nession_agent::timer::AgentTimerStore;
use nession_protocol::contracts::project::v1::ProjectLocation;
use nession_protocol::contracts::timer::v1::{
    AgentTimerApplyPayload, AgentTimerObservedReportPayload, AgentTimerReconcilePayload,
    TimerDeploymentStatus, TimerObservedEntry,
};
use nession_protocol::{ContractDescriptor, ContractVersion, ProtocolDescriptor, ProtocolManifest};
use nession_server::db::{Database, ProjectRow, SessionProjectBindingRow};
use nession_server::server::WebSocketServer;
use serde_json::{json, Value};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message as WsMessage;

const OWNER_TOKEN: &str = "owner-timer-integration-token";

type WsStream =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

struct TimerTestHarness {
    addr: std::net::SocketAddr,
    db: Arc<Database>,
    db_path: String,
    gen: u32,
    db_dir: Option<tempfile::TempDir>,
    handle: Option<tokio::task::JoinHandle<()>>,
}

impl TimerTestHarness {
    async fn start() -> anyhow::Result<Self> {
        let db_dir = tempfile::tempdir()?;
        let db_path = db_dir
            .path()
            .join("timers.db")
            .to_string_lossy()
            .into_owned();
        Self::start_at(db_dir, db_path, 1).await
    }

    async fn start_at(
        db_dir: tempfile::TempDir,
        db_path: String,
        gen: u32,
    ) -> anyhow::Result<Self> {
        let config = nession_common::config::ServerConfig {
            listen_address: "127.0.0.1:0".to_string(),
            tls_cert_path: String::new(),
            tls_key_path: String::new(),
            auth_token: OWNER_TOKEN.to_string(),
            allowed_origins: vec!["https://app.example.test".to_string()],
            heartbeat_interval_secs: 10,
            heartbeat_timeout_secs: 30,
            image_blob_dir: format!("{db_path}.images/blobs"),
            image_build_dir: format!("{db_path}.images/build-{gen}"),
            db_path: db_path.clone(),
            ..Default::default()
        };
        let db = Arc::new(Database::new(&db_path).await?);
        let mut server = WebSocketServer::new(config, Arc::clone(&db)).await?;
        let addr = server.local_addr()?;
        let handle = tokio::spawn(async move {
            let _ = server
                .run(nession_common::readiness::Readiness::Unwatched)
                .await;
        });
        tokio::time::sleep(Duration::from_millis(80)).await;
        Ok(Self {
            addr,
            db,
            db_path,
            gen,
            db_dir: Some(db_dir),
            handle: Some(handle),
        })
    }

    async fn restart(mut self) -> anyhow::Result<Self> {
        let db_dir = self
            .db_dir
            .take()
            .ok_or_else(|| anyhow::anyhow!("db_dir missing"))?;
        let db_path = self.db_path.clone();
        let next_gen = self.gen + 1;
        if let Some(handle) = self.handle.take() {
            handle.abort();
            let _ = handle.await;
        }
        tokio::time::sleep(Duration::from_millis(60)).await;
        Self::start_at(db_dir, db_path, next_gen).await
    }

    async fn connect_ws(&self) -> anyhow::Result<WsStream> {
        let (ws, _) = connect_async(format!("ws://{}/ws", self.addr)).await?;
        Ok(ws)
    }

    async fn auth_client(&self) -> anyhow::Result<WsStream> {
        let mut ws = self.connect_ws().await?;
        send_msg(
            &mut ws,
            "server.auth",
            json!({
                "auth_token": OWNER_TOKEN,
                "client_id": format!("timer-client-{}", uuid::Uuid::new_v4().simple()),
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

    async fn register_agent(
        &self,
        agent_id: &str,
        token: &str,
        with_timer_cap: bool,
    ) -> anyhow::Result<WsStream> {
        let mut ws = self.connect_ws().await?;
        let descriptors = if with_timer_cap {
            vec![ProtocolDescriptor::new(
                "agent.timer.apply",
                "nession-agent",
                vec![ContractDescriptor::new(
                    ContractVersion::V1,
                    &[
                        "agent.timer.apply",
                        "agent.timer.reconcile",
                        "agent.timer.status",
                    ],
                )],
            )?]
        } else {
            vec![]
        };
        let manifest = ProtocolManifest::from_descriptors(agent_id, &descriptors);
        send_msg(
            &mut ws,
            "server.agent.register",
            json!({
                "agent_id": agent_id,
                "auth_token": OWNER_TOKEN,
                "agent_token": token,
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

impl Drop for TimerTestHarness {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            handle.abort();
        }
    }
}

async fn send_msg(ws: &mut WsStream, msg_type: &str, payload: Value) -> anyhow::Result<String> {
    let id = uuid::Uuid::new_v4().to_string();
    let msg = json!({
        "msg_type": msg_type,
        "id": id,
        "timestamp": super::current_timestamp(),
        "payload": payload,
    });
    ws.send(WsMessage::Text(msg.to_string())).await?;
    Ok(id)
}

async fn recv_json(ws: &mut WsStream) -> anyhow::Result<Value> {
    let deadline = tokio::time::sleep(Duration::from_secs(20));
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            _ = &mut deadline => anyhow::bail!("timed out waiting for WS frame"),
            frame = ws.next() => {
                match frame {
                    Some(Ok(WsMessage::Text(txt))) => {
                        return Ok(serde_json::from_str(&txt)?);
                    }
                    Some(Ok(WsMessage::Ping(p))) => {
                        ws.send(WsMessage::Pong(p)).await?;
                    }
                    Some(Ok(_)) => continue,
                    Some(Err(e)) => return Err(e.into()),
                    None => anyhow::bail!("WS stream closed unexpectedly"),
                }
            }
        }
    }
}

async fn recv_for_type(ws: &mut WsStream, expected: &str) -> anyhow::Result<Value> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let remaining = deadline
            .checked_duration_since(tokio::time::Instant::now())
            .ok_or_else(|| anyhow::anyhow!("timed out waiting for {expected}"))?;
        let msg = tokio::time::timeout(remaining, recv_json(ws)).await??;
        if msg.get("msg_type").and_then(Value::as_str) == Some(expected) {
            return Ok(msg);
        }
    }
}

async fn send_agent_command_reply(
    agent_ws: &mut WsStream,
    request_id: &str,
    command: &str,
    mut reply: Value,
) -> anyhow::Result<()> {
    let obj = reply
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("command reply must be object"))?;
    obj.insert("request_id".into(), Value::String(request_id.to_string()));
    obj.insert("command".into(), Value::String(command.to_string()));
    send_msg(agent_ws, "server.agent.command-response", reply).await?;
    Ok(())
}

async fn handle_one_agent_timer_command(
    agent_ws: &mut WsStream,
    store: &AgentTimerStore,
    expected_msg_type: &str,
) -> anyhow::Result<()> {
    let msg = recv_for_type(agent_ws, expected_msg_type).await?;
    let req_id = msg
        .pointer("/payload/request_id")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("missing request_id in {msg}"))?
        .to_string();
    let payload = msg
        .get("payload")
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("missing payload in {msg}"))?;
    match expected_msg_type {
        "agent.timer.apply" => {
            let req: AgentTimerApplyPayload = serde_json::from_value(payload)?;
            let reply = store.apply(req);
            send_agent_command_reply(
                agent_ws,
                &req_id,
                "timer.apply",
                serde_json::to_value(reply)?,
            )
            .await?;
        }
        "agent.timer.reconcile" => {
            let req: AgentTimerReconcilePayload = serde_json::from_value(payload)?;
            let reply = store.reconcile(req);
            send_agent_command_reply(
                agent_ws,
                &req_id,
                "timer.reconcile",
                serde_json::to_value(reply)?,
            )
            .await?;
        }
        other => anyhow::bail!("unexpected command type: {other}"),
    }
    Ok(())
}

fn interval_schedule() -> Value {
    json!({ "kind": "interval", "every_seconds": 60 })
}

fn default_exec_policy() -> Value {
    json!({
        "connectivity_mode": { "kind": "online_required" },
        "overlap": { "kind": "skip" },
        "timeout_seconds": 60,
        "max_retries": 0,
        "missed_slot": "skip",
        "missing_target": "block"
    })
}

fn session_executor() -> Value {
    json!({
        "executor_type": "session",
        "executor_version": 1,
        "config_revision": 1,
        "config": { "mode": "existing_session" }
    })
}

async fn client_timer_call(
    client: &mut WsStream,
    msg_type: &str,
    payload: Value,
) -> anyhow::Result<Value> {
    let id = send_msg(client, msg_type, payload).await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let remaining = deadline
            .checked_duration_since(tokio::time::Instant::now())
            .ok_or_else(|| anyhow::anyhow!("timed out waiting for reply to {msg_type} ({id})"))?;
        let msg = tokio::time::timeout(remaining, recv_json(client)).await??;
        if msg.get("msg_type").and_then(Value::as_str) == Some(msg_type)
            && msg.get("id").and_then(Value::as_str) == Some(id.as_str())
        {
            return Ok(msg.get("payload").cloned().unwrap_or(Value::Null));
        }
    }
}

#[tokio::test]
async fn timer_sc02_two_agents_multi_location_and_capability_fail_closed() -> anyhow::Result<()> {
    let h = TimerTestHarness::start().await?;
    let mut agent_a = h.register_agent("agent-a", "tok-a", true).await?;
    let mut agent_b = h.register_agent("agent-b", "tok-b", true).await?;
    let _agent_no_cap = h.register_agent("agent-nocap", "tok-nc", false).await?;

    // Report a session on agent-a with concrete instance_id.
    send_msg(
        &mut agent_a,
        "server.agent.session-update",
        json!({
            "agent_id": "agent-a",
            "session_name": "work",
            "status": "active",
            "window_count": 1,
            "attached_clients": 0,
            "instance_id": "inst-a-1"
        }),
    )
    .await?;
    tokio::time::sleep(Duration::from_millis(80)).await;

    h.db.insert_project(&ProjectRow {
        project_id: "proj-multi".into(),
        revision: 1,
        name: "Multi".into(),
        description: None,
        source: None,
        locations: vec![
            ProjectLocation::from_legacy("proj-multi", "agent-a", "/repo-a", false, 1, 1),
            ProjectLocation::from_legacy("proj-multi", "agent-b", "/repo-b", false, 1, 1),
        ],
        session_defaults: None,
        image_digest: None,
        created_at: 1,
        updated_at: 1,
    })
    .await?;
    h.db.upsert_session_project_binding(&SessionProjectBindingRow {
        session_id: "agent-a:work".into(),
        agent_id: "agent-a".into(),
        project_id: "proj-multi".into(),
        incarnation_id: "inst-a-1".into(),
        agent_created_at: 1,
        revision: 1,
        updated_at: 1,
        location_id: None,
        checkout_mode: None,
        effective_working_dir: None,
        worktree: None,
    })
    .await?;

    let mut client = h.auth_client().await?;

    // Ambiguous multi-location project fails closed.
    let amb = client_timer_call(
        &mut client,
        "server.timer.create",
        json!({
            "timer_id": "timer-amb",
            "owner": { "kind": "project", "project_id": "proj-multi" },
            "name": "Ambiguous",
            "schedule": interval_schedule(),
            "executor": session_executor(),
            "placement_policy": {
                "kind": "project_location_affinity",
                "project_id": "proj-multi"
            }
        }),
    )
    .await?;
    assert_eq!(amb["success"], false);
    assert_eq!(amb["error_kind"], "ambiguous_placement");

    // Foreign project owner targeting proj-multi fails closed.
    let foreign = client_timer_call(
        &mut client,
        "server.timer.create",
        json!({
            "timer_id": "timer-foreign",
            "owner": { "kind": "project", "project_id": "proj-other" },
            "name": "Foreign",
            "schedule": interval_schedule(),
            "executor": session_executor(),
            "placement_policy": {
                "kind": "project_location_affinity",
                "project_id": "proj-multi",
                "agent_id": "agent-b",
                "path": "/repo-b"
            }
        }),
    )
    .await?;
    assert_eq!(foreign["success"], false);
    assert_eq!(foreign["error_kind"], "unauthorized");

    // Capability-less Agent fails closed with no cross-Agent fallback.
    let nocap = client_timer_call(
        &mut client,
        "server.timer.create",
        json!({
            "timer_id": "timer-nocap",
            "owner": { "kind": "user", "owner_id": "u1" },
            "name": "NoCap",
            "schedule": interval_schedule(),
            "executor": session_executor(),
            "placement_policy": { "kind": "agent", "agent_id": "agent-nocap" }
        }),
    )
    .await?;
    assert_eq!(nocap["success"], false);
    assert_eq!(nocap["error_kind"], "capability_unavailable");

    // Stale Session instance ID fails closed.
    let stale_sess = client_timer_call(
        &mut client,
        "server.timer.create",
        json!({
            "timer_id": "timer-stale-sess",
            "owner": { "kind": "project", "project_id": "proj-multi" },
            "name": "StaleSess",
            "schedule": interval_schedule(),
            "executor": session_executor(),
            "placement_policy": {
                "kind": "session_affinity",
                "agent_id": "agent-a",
                "session_name": "work",
                "instance_id": "inst-wrong"
            }
        }),
    )
    .await?;
    assert_eq!(stale_sess["success"], false);
    assert_eq!(stale_sess["error_kind"], "revision_conflict");

    // Exact multi-Location affinity resolves to agent-b and applies there.
    let store_b = AgentTimerStore::in_memory();
    let responder_b = tokio::spawn(async move {
        handle_one_agent_timer_command(&mut agent_b, &store_b, "agent.timer.apply").await
    });
    let ok = client_timer_call(
        &mut client,
        "server.timer.create",
        json!({
            "timer_id": "timer-loc-b",
            "owner": { "kind": "project", "project_id": "proj-multi" },
            "name": "LocB",
            "schedule": interval_schedule(),
            "executor": session_executor(),
            "placement_policy": {
                "kind": "project_location_affinity",
                "project_id": "proj-multi",
                "agent_id": "agent-b",
                "path": "/repo-b"
            }
        }),
    )
    .await?;
    responder_b.await??;
    assert_eq!(ok["success"], true, "reply={ok}");
    assert_eq!(ok["assignment"]["agent_id"], "agent-b");
    assert_eq!(ok["assignment"]["deployment_status"], "ready");
    Ok(())
}

#[tokio::test]
async fn timer_sc03_reconnect_reconcile_converges_and_offline_never_ready() -> anyhow::Result<()> {
    let h = TimerTestHarness::start().await?;
    let store_dir = tempfile::tempdir()?;
    let store_path = store_dir.path().join("timers-state.json");
    let store = AgentTimerStore::open(store_path.clone());

    let mut agent = h.register_agent("agent-r", "tok-r", true).await?;
    let mut client = h.auth_client().await?;

    // 1. Create t-live while Agent is connected.
    let apply_task = {
        let store_ref = AgentTimerStore::open(store_path.clone());
        tokio::spawn(async move {
            handle_one_agent_timer_command(&mut agent, &store_ref, "agent.timer.apply").await?;
            Ok::<_, anyhow::Error>(agent)
        })
    };
    let created = client_timer_call(
        &mut client,
        "server.timer.create",
        json!({
            "timer_id": "t-live",
            "owner": { "kind": "user", "owner_id": "u1" },
            "name": "Live",
            "schedule": interval_schedule(),
            "executor": session_executor(),
            "placement_policy": { "kind": "agent", "agent_id": "agent-r" }
        }),
    )
    .await?;
    let agent = apply_task.await??;
    assert_eq!(created["success"], true);
    assert_eq!(created["assignment"]["deployment_status"], "ready");

    // 2. Disconnect Agent and mutate: create t-offline, pause t-live, delete t-live.
    drop(agent);
    tokio::time::sleep(Duration::from_millis(80)).await;

    let offline_create = client_timer_call(
        &mut client,
        "server.timer.create",
        json!({
            "timer_id": "t-offline",
            "owner": { "kind": "user", "owner_id": "u1" },
            "name": "Offline",
            "schedule": interval_schedule(),
            "executor": session_executor(),
            "placement_policy": { "kind": "agent", "agent_id": "agent-r" }
        }),
    )
    .await?;
    assert_eq!(offline_create["success"], true);
    assert_ne!(
        offline_create["assignment"]["deployment_status"], "ready",
        "offline apply must never report ready: {offline_create}"
    );
    assert_eq!(
        offline_create["assignment"]["deployment_status"],
        "degraded"
    );

    let paused = client_timer_call(
        &mut client,
        "server.timer.pause",
        json!({ "timer_id": "t-live", "expected_revision": 1 }),
    )
    .await?;
    assert_eq!(paused["success"], true);
    assert_eq!(paused["timer"]["enabled"], false);

    let deleted = client_timer_call(
        &mut client,
        "server.timer.delete",
        json!({ "timer_id": "t-live", "expected_revision": 2 }),
    )
    .await?;
    assert_eq!(deleted["success"], true);
    assert_eq!(deleted["tombstone"]["epoch"], 2);

    // 3. Restart Server (SQLite WAL reload) and reconnect Agent -> reconcile converges.
    drop(client);
    let h = h.restart().await?;
    let mut agent2 = h.register_agent("agent-r", "tok-r", true).await?;
    let store_reloaded = AgentTimerStore::open(store_path.clone());
    handle_one_agent_timer_command(&mut agent2, &store_reloaded, "agent.timer.reconcile").await?;

    // Give Server time to persist reconciled observations.
    tokio::time::sleep(Duration::from_millis(120)).await;

    let mut client2 = h.auth_client().await?;
    let live_after = client_timer_call(
        &mut client2,
        "server.timer.get",
        json!({ "timer_id": "t-live" }),
    )
    .await?;
    assert_eq!(live_after["assignment"]["deployment_status"], "tombstoned");

    let off_after = client_timer_call(
        &mut client2,
        "server.timer.get",
        json!({ "timer_id": "t-offline" }),
    )
    .await?;
    assert_eq!(off_after["assignment"]["deployment_status"], "ready");

    // Local Agent store retains tombstone across reopen.
    let _ = store;
    let check_store = AgentTimerStore::open(store_path);
    let entries = check_store.status(None).entries;
    let tomb_entry = entries.iter().find(|e| e.timer_id == "t-live").unwrap();
    assert_eq!(
        tomb_entry.deployment_status,
        TimerDeploymentStatus::Tombstoned
    );
    let live_entry = entries.iter().find(|e| e.timer_id == "t-offline").unwrap();
    assert_eq!(live_entry.deployment_status, TimerDeploymentStatus::Ready);
    Ok(())
}

#[tokio::test]
async fn timer_sc04_fencing_reordered_ack_and_concurrent_cas_no_silent_migration(
) -> anyhow::Result<()> {
    let h = TimerTestHarness::start().await?;
    let mut agent_a = h.register_agent("agent-a", "tok-a", true).await?;
    let _agent_b = h.register_agent("agent-b", "tok-b", true).await?;
    let mut client1 = h.auth_client().await?;
    let mut client2 = h.auth_client().await?;

    // Create timer-f on agent-a.
    let store_a = AgentTimerStore::in_memory();
    let responder_a = tokio::spawn(async move {
        handle_one_agent_timer_command(&mut agent_a, &store_a, "agent.timer.apply").await?;
        Ok::<_, anyhow::Error>(agent_a)
    });
    let created = client_timer_call(
        &mut client1,
        "server.timer.create",
        json!({
            "timer_id": "timer-f",
            "owner": { "kind": "user", "owner_id": "u1" },
            "name": "Fence",
            "schedule": interval_schedule(),
            "executor": session_executor(),
            "placement_policy": { "kind": "agent", "agent_id": "agent-a" }
        }),
    )
    .await?;
    let mut agent_a = responder_a.await??;
    assert_eq!(created["success"], true);
    assert_eq!(created["assignment"]["epoch"], 1);
    assert_eq!(created["assignment"]["deployment_status"], "ready");

    // Competing concurrent CAS updates on revision 1 -> exactly one winner.
    let update_body = |name: &str| {
        json!({
            "timer_id": "timer-f",
            "expected_revision": 1,
            "name": name,
            "schedule": interval_schedule(),
            "executor": session_executor(),
            "placement_policy": { "kind": "agent", "agent_id": "agent-a" },
            "execution_policy": default_exec_policy(),
            "enabled": true
        })
    };
    let (r1, r2, ()) = tokio::join!(
        client_timer_call(&mut client1, "server.timer.update", update_body("v2-a")),
        client_timer_call(&mut client2, "server.timer.update", update_body("v2-b")),
        async {
            // Answer the winning update's apply with a transient refusal so the
            // test finishes immediately without waiting for the 10s command timeout.
            if let Ok(msg) = recv_for_type(&mut agent_a, "agent.timer.apply").await {
                if let Some(req_id) = msg.pointer("/payload/request_id").and_then(Value::as_str) {
                    let _ = send_agent_command_reply(
                        &mut agent_a,
                        req_id,
                        "timer.apply",
                        json!({
                            "accepted": false,
                            "observed": null,
                            "stale_ignored": false,
                            "error": "agent busy"
                        }),
                    )
                    .await;
                }
            }
        }
    );
    let r1 = r1?;
    let r2 = r2?;
    let wins = usize::from(r1["success"] == true) + usize::from(r2["success"] == true);
    assert_eq!(wins, 1, "expected exactly one CAS winner: r1={r1}, r2={r2}");
    let loser = if r1["success"] == true { &r2 } else { &r1 };
    assert_eq!(loser["error_kind"], "revision_conflict");

    // Wait for any timed-out/pending apply from winner to settle, then send a
    // stale Ready observation for applied_revision=1 while desired_revision=2.
    tokio::time::sleep(Duration::from_millis(80)).await;
    let stale_obs = AgentTimerObservedReportPayload {
        agent_id: "agent-a".into(),
        entries: vec![TimerObservedEntry {
            timer_id: "timer-f".into(),
            epoch: 1,
            applied_revision: 1,
            deployment_status: TimerDeploymentStatus::Ready,
            provider_kind: Some("agent_store".into()),
            next_due_at_ms: Some(999),
            observed_at_ms: 1000,
            last_error: None,
            tombstoned: false,
        }],
    };
    send_msg(
        &mut agent_a,
        "server.agent.timer-observed",
        serde_json::to_value(stale_obs)?,
    )
    .await?;
    tokio::time::sleep(Duration::from_millis(120)).await;

    let after_stale = client_timer_call(
        &mut client1,
        "server.timer.get",
        json!({ "timer_id": "timer-f" }),
    )
    .await?;
    assert_eq!(after_stale["assignment"]["agent_id"], "agent-a");
    assert_eq!(after_stale["assignment"]["epoch"], 1);
    assert_ne!(
        after_stale["assignment"]["deployment_status"], "ready",
        "stale applied_revision=1 must never mark desired_revision=2 ready: {after_stale}"
    );

    // Disconnect agent-a: assignment must stay pinned to agent-a (no silent migration to agent-b).
    drop(agent_a);
    tokio::time::sleep(Duration::from_millis(120)).await;
    let after_disc = client_timer_call(
        &mut client1,
        "server.timer.assignments",
        json!({ "timer_id": "timer-f" }),
    )
    .await?;
    let assignments = after_disc["assignments"].as_array().unwrap();
    assert_eq!(assignments.len(), 1);
    assert_eq!(assignments[0]["agent_id"], "agent-a");
    assert_eq!(assignments[0]["epoch"], 1);
    Ok(())
}
