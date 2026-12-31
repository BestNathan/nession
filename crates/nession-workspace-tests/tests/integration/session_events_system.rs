//! End-to-end integration tests for #5581 Session Event System (SC-01..SC-06).
//!
//! Exercises the real `WebSocketServer`, real SQLite WAL store (with restart),
//! real WS Agent/Client framing, real HTTP/SSE endpoints, durable subscriptions,
//! exclusive lease fencing, cumulative ACK, retention pruning, cross-agent and
//! cross-project ACL isolation, stalled-SSE backpressure, and nginx SSE config
//! contract. No external credentials or production hosts are touched.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use nession_protocol::contracts::session::v1::{
    AgentSessionEventPublishPayload, ClientSessionEventAckResponse, ClientSessionEventListResponse,
    ClientSessionEventSubscribeResponse, SessionAttentionReason, SessionAttentionSeverity,
    SessionEventDetail, SessionEventErrorCode, SessionEventProvenance, SessionEventPublishReceipt,
    SessionEventSource, SessionEventSourceKind, SessionEventStreamFrame, SessionEventType,
    SessionExecutionState, SessionLifecycleState,
};
use nession_protocol::{ContractVersion, ProtocolManifest, ProtocolMessage};
use nession_server::db::{Database, ProjectRow, SessionProjectBindingSet};
use nession_server::server::WebSocketServer;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message as WsMessage;

const OWNER_TOKEN: &str = "owner-event-system-token";
const AGENT_1_TOKEN: &str = "agent-1-event-token";
const INST_1: &str = "11111111-1111-4111-8111-111111111111";
const INST_2: &str = "22222222-2222-4222-8222-222222222222";
const INST_ATTEMPT: &str = "99999999-9999-4999-8999-999999999999";

struct TestHarness {
    addr: std::net::SocketAddr,
    db: Arc<Database>,
    db_path: String,
    gen: u32,
    db_dir: Option<tempfile::TempDir>,
    handle: Option<tokio::task::JoinHandle<()>>,
}

impl TestHarness {
    async fn start() -> anyhow::Result<Self> {
        let db_dir = tempfile::tempdir()?;
        let db_path = db_dir
            .path()
            .join("events-system.db")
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
        db.events()
            .set_slow_consumer_timeout(Duration::from_millis(120));
        let mut server = WebSocketServer::new(config, Arc::clone(&db)).await?;
        let addr = server.local_addr()?;
        let handle = tokio::spawn(async move {
            let _ = server
                .run(nession_common::readiness::Readiness::Unwatched)
                .await;
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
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
        tokio::time::sleep(Duration::from_millis(50)).await;
        Self::start_at(db_dir, db_path, next_gen).await
    }

    async fn connect_ws(
        &self,
    ) -> anyhow::Result<
        tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
    > {
        let (ws, _) = connect_async(format!("ws://{}/ws", self.addr)).await?;
        Ok(ws)
    }

    async fn register_agent(
        &self,
        agent_id: &str,
        token: &str,
    ) -> anyhow::Result<
        tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
    > {
        let mut ws = self.connect_ws().await?;
        let manifest = ProtocolManifest::from_descriptors(agent_id, &[]);
        let msg = serde_json::json!({
            "msg_type": "server.agent.register",
            "id": uuid::Uuid::new_v4().to_string(),
            "timestamp": super::current_timestamp(),
            "payload": {
                "agent_id": agent_id,
                "auth_token": OWNER_TOKEN,
                "agent_token": token,
                "hostname": format!("{agent_id}.local"),
                "ip_address": "127.0.0.1",
                "port": 9000,
                "metadata": {
                    "tmux_version": "3.4",
                    "os_version": "linux x86_64",
                    "nession_version": "1.5.1",
                    "image_tag": "test",
                    "architecture": "x86_64",
                    "os": "linux"
                },
                "protocol_manifest": manifest
            }
        });
        ws.send(WsMessage::Text(msg.to_string())).await?;
        let reply = recv_json(&mut ws).await?;
        assert_eq!(
            reply
                .pointer("/payload/status")
                .and_then(serde_json::Value::as_str),
            Some("accepted"),
            "reply={reply}"
        );
        Ok(ws)
    }

    async fn auth_client(
        &self,
    ) -> anyhow::Result<
        tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
    > {
        let mut ws = self.connect_ws().await?;
        let msg = serde_json::json!({
            "msg_type": "server.auth",
            "id": uuid::Uuid::new_v4().to_string(),
            "timestamp": super::current_timestamp(),
            "payload": {
                "auth_token": OWNER_TOKEN,
                "client_id": "test-client"
            }
        });
        ws.send(WsMessage::Text(msg.to_string())).await?;
        let reply = recv_json(&mut ws).await?;
        assert_eq!(
            reply
                .pointer("/payload/status")
                .and_then(serde_json::Value::as_str),
            Some("success"),
            "reply={reply}"
        );
        Ok(ws)
    }

    async fn publish_via_ws(
        &self,
        agent_ws: &mut tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
        payload: &AgentSessionEventPublishPayload,
    ) -> anyhow::Result<SessionEventPublishReceipt> {
        let msg = ProtocolMessage {
            msg_type: "server.session.event.publish".to_string(),
            id: uuid::Uuid::new_v4().to_string(),
            timestamp: super::current_timestamp(),
            payload,
        };
        agent_ws
            .send(WsMessage::Text(serde_json::to_string(&msg)?))
            .await?;
        let reply = recv_json(agent_ws).await?;
        assert_eq!(
            reply.get("msg_type").and_then(serde_json::Value::as_str),
            Some("server.session.event.publish")
        );
        let payload = reply
            .get("payload")
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("missing payload in publish reply"))?;
        Ok(serde_json::from_value(payload)?)
    }
}

impl Drop for TestHarness {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            handle.abort();
        }
    }
}

async fn recv_json(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
) -> anyhow::Result<serde_json::Value> {
    let frame = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await?
        .ok_or_else(|| anyhow::anyhow!("ws ended"))??;
    match frame {
        WsMessage::Text(t) => Ok(serde_json::from_str(&t)?),
        other => anyhow::bail!("expected text frame, got {other:?}"),
    }
}

async fn http_request(
    addr: std::net::SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> anyhow::Result<(u16, String)> {
    let mut stream = TcpStream::connect(addr).await?;
    let payload = body.unwrap_or("");
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\nContent-Length: {}\r\n",
        payload.len()
    );
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    req.push_str(payload);
    stream.write_all(req.as_bytes()).await?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await?;
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, body_out) = text
        .split_once("\r\n\r\n")
        .ok_or_else(|| anyhow::anyhow!("invalid HTTP response: {text}"))?;
    let status: u16 = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| anyhow::anyhow!("missing status line: {head}"))?;
    Ok((status, decode_chunked_if_needed(head, body_out)))
}

fn decode_chunked_if_needed(head: &str, body: &str) -> String {
    if !head
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        return body.to_string();
    }
    let mut out = String::new();
    let mut rest = body;
    while let Some((len_line, after)) = rest.split_once("\r\n") {
        let len_hex = len_line.split(';').next().unwrap_or("0").trim();
        let Ok(len) = usize::from_str_radix(len_hex, 16) else {
            break;
        };
        if len == 0 {
            break;
        }
        if after.len() < len {
            out.push_str(after);
            break;
        }
        out.push_str(&after[..len]);
        rest = after[len..].strip_prefix("\r\n").unwrap_or(&after[len..]);
    }
    out
}

struct SseClient {
    status: u16,
    reader: BufReader<TcpStream>,
}

impl SseClient {
    async fn connect(
        addr: std::net::SocketAddr,
        path: &str,
        headers: &[(&str, &str)],
    ) -> anyhow::Result<Self> {
        let mut stream = TcpStream::connect(addr).await?;
        let mut req = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n");
        for (k, v) in headers {
            req.push_str(&format!("{k}: {v}\r\n"));
        }
        req.push_str("\r\n");
        stream.write_all(req.as_bytes()).await?;
        let mut reader = BufReader::new(stream);
        let mut status_line = String::new();
        reader.read_line(&mut status_line).await?;
        let status: u16 = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| anyhow::anyhow!("bad SSE status line: {status_line}"))?;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).await?;
            if line == "\r\n" || line == "\n" || line.is_empty() {
                break;
            }
        }
        Ok(Self { status, reader })
    }

    async fn next_frame(
        &mut self,
        timeout: Duration,
    ) -> anyhow::Result<Option<(Option<String>, String, SessionEventStreamFrame)>> {
        let mut id = None;
        let mut event_name = String::new();
        let mut data_lines = Vec::new();
        let deadline = tokio::time::sleep(timeout);
        tokio::pin!(deadline);

        loop {
            let mut line = String::new();
            let n = tokio::select! {
                () = &mut deadline => return Err(anyhow::anyhow!("timed out waiting for SSE frame")),
                res = self.reader.read_line(&mut line) => res?,
            };
            if n == 0 {
                return Ok(None);
            }
            let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
            if trimmed == "0" && data_lines.is_empty() {
                return Ok(None);
            }
            // Skip chunk-size lines if Transfer-Encoding: chunked is active.
            if trimmed.is_empty() {
                if !data_lines.is_empty() {
                    let raw = data_lines.join("\n");
                    let env: ProtocolMessage<SessionEventStreamFrame> = serde_json::from_str(&raw)?;
                    return Ok(Some((id, event_name, env.payload)));
                }
                id = None;
                event_name.clear();
                continue;
            }
            if trimmed.starts_with(':') {
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix("id:") {
                id = Some(rest.trim().to_string());
            } else if let Some(rest) = trimmed.strip_prefix("event:") {
                event_name = rest.trim().to_string();
            } else if let Some(rest) = trimmed.strip_prefix("data:") {
                data_lines.push(rest.trim_start().to_string());
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn make_event(
    event_id: &str,
    agent_id: &str,
    session_name: &str,
    instance_id: &str,
    event_type: SessionEventType,
    detail: SessionEventDetail,
    execution_ref: Option<&str>,
    occurred_at_ms: i64,
) -> AgentSessionEventPublishPayload {
    AgentSessionEventPublishPayload {
        event_id: event_id.to_string(),
        agent_id: agent_id.to_string(),
        session_name: session_name.to_string(),
        instance_id: instance_id.to_string(),
        server_instance_id: None,
        native_session_id: None,
        event_type,
        source: SessionEventSource {
            kind: SessionEventSourceKind::Provider,
            provider_id: Some("codex".to_string()),
            provenance: SessionEventProvenance::Native,
        },
        source_epoch: Some("epoch-1".to_string()),
        source_sequence: Some(1),
        execution_ref: execution_ref.map(str::to_string),
        correlation_id: None,
        causation_id: None,
        occurred_at_ms,
        detail,
        source_gap_before: false,
    }
}

#[tokio::test]
async fn sc01_manifest_advertises_session_event_units_and_rejects_unsupported_version(
) -> anyhow::Result<()> {
    let harness = TestHarness::start().await?;
    let mut client = harness.auth_client().await?;

    let info_req = serde_json::json!({
        "msg_type": "server.info",
        "id": uuid::Uuid::new_v4().to_string(),
        "timestamp": super::current_timestamp(),
        "payload": {}
    });
    client.send(WsMessage::Text(info_req.to_string())).await?;
    let info_reply = recv_json(&mut client).await?;
    let manifest: ProtocolManifest =
        serde_json::from_value(info_reply["payload"]["protocol_manifest"].clone())?;

    for unit in [
        "server.session.event.publish",
        "server.session.event.list",
        "server.session.event.subscribe",
        "server.session.event.ack",
        "server.session.attention.act",
    ] {
        let id = manifest
            .unit_for_wire(unit)
            .unwrap_or_else(|| panic!("manifest missing {unit}"));
        let support = manifest.support(id).expect("unit support");
        assert!(
            support.versions.contains(&ContractVersion::V1),
            "{unit} must advertise v1"
        );
    }

    // Requesting unsupported contract_version: 99 must return a refusal without killing WS.
    let bad_req = serde_json::json!({
        "msg_type": "server.session.event.list",
        "id": "bad-ver-1",
        "timestamp": super::current_timestamp(),
        "payload": {
            "contract_version": 99
        }
    });
    client.send(WsMessage::Text(bad_req.to_string())).await?;
    let bad_reply = recv_json(&mut client).await?;
    assert_eq!(bad_reply["id"], "bad-ver-1");
    assert_eq!(
        bad_reply["payload"]["error"], "contract_not_supported",
        "unexpected reply: {bad_reply}"
    );

    // Same WS connection remains healthy afterward!
    let ok_req = serde_json::json!({
        "msg_type": "server.session.event.list",
        "id": "good-ver-1",
        "timestamp": super::current_timestamp(),
        "payload": { "include_snapshot": true }
    });
    client.send(WsMessage::Text(ok_req.to_string())).await?;
    let ok_reply = recv_json(&mut client).await?;
    assert_eq!(ok_reply["id"], "good-ver-1");
    assert_eq!(ok_reply["payload"]["ok"], true);
    Ok(())
}

#[tokio::test]
async fn sc02_sc03_creation_failure_ownership_dedup_conflict_restart_and_expiry_horizon(
) -> anyhow::Result<()> {
    let harness = TestHarness::start().await?;
    let mut agent1 = harness.register_agent("agent-1", AGENT_1_TOKEN).await?;
    let mut agent2 = harness.register_agent("agent-2", "agent-2-token").await?;
    let now = chrono::Utc::now().timestamp_millis();

    // Creation failure refers to reserved attempt ID and never creates an active projection.
    let fail_receipt = harness
        .publish_via_ws(
            &mut agent1,
            &make_event(
                "evt-create-fail",
                "agent-1",
                "never-created",
                INST_ATTEMPT,
                SessionEventType::SessionCreationFailed,
                SessionEventDetail::Lifecycle {
                    status: SessionLifecycleState::CreationFailed,
                    reason: Some("sandbox denied".to_string()),
                },
                None,
                now,
            ),
        )
        .await?;
    assert!(fail_receipt.accepted);

    let (status, body) = http_request(
        harness.addr,
        "GET",
        "/api/v1/events?include_snapshot=true",
        &[("Authorization", &format!("Bearer {OWNER_TOKEN}"))],
        None,
    )
    .await?;
    assert_eq!(status, 200);
    let snap: ClientSessionEventListResponse = serde_json::from_str(&body)?;
    assert!(
        snap.execution_states.is_empty(),
        "session.creation_failed must never invent an active session projection"
    );

    // Publish real session start + duplicate + conflict.
    let start_evt = make_event(
        "evt-start-1",
        "agent-1",
        "worker",
        INST_1,
        SessionEventType::SessionStarted,
        SessionEventDetail::Lifecycle {
            status: SessionLifecycleState::Active,
            reason: None,
        },
        None,
        now + 10,
    );
    let r1 = harness.publish_via_ws(&mut agent1, &start_evt).await?;
    assert!(r1.accepted && !r1.deduplicated);
    let r1_dup = harness.publish_via_ws(&mut agent1, &start_evt).await?;
    assert!(r1_dup.accepted && r1_dup.deduplicated);
    assert_eq!(r1_dup.offset, r1.offset);

    let mut conflicting = start_evt.clone();
    conflicting.detail = SessionEventDetail::Lifecycle {
        status: SessionLifecycleState::Terminated,
        reason: Some("tampered".to_string()),
    };
    let r1_conflict = harness.publish_via_ws(&mut agent1, &conflicting).await?;
    assert!(!r1_conflict.accepted);
    assert_eq!(
        r1_conflict.error_code,
        Some(SessionEventErrorCode::ConflictingDuplicate)
    );

    // Cross-agent forged agent_id AND stolen instance_id are both denied!
    let forged = make_event(
        "evt-forged",
        "agent-1",
        "worker",
        INST_1,
        SessionEventType::ExecutionStarted,
        SessionEventDetail::Execution {
            status: SessionExecutionState::Running,
            reason: None,
            recoverable: false,
        },
        Some("turn-evil"),
        now + 20,
    );
    let r_forged = harness.publish_via_ws(&mut agent2, &forged).await?;
    assert!(!r_forged.accepted);
    assert_eq!(
        r_forged.error_code,
        Some(SessionEventErrorCode::Unauthorized)
    );

    let stolen_inst = make_event(
        "evt-stolen-inst",
        "agent-2",
        "worker",
        INST_1,
        SessionEventType::ExecutionStarted,
        SessionEventDetail::Execution {
            status: SessionExecutionState::Running,
            reason: None,
            recoverable: false,
        },
        Some("turn-evil-2"),
        now + 25,
    );
    let r_stolen = harness.publish_via_ws(&mut agent2, &stolen_inst).await?;
    assert!(!r_stolen.accepted);
    assert_eq!(
        r_stolen.error_code,
        Some(SessionEventErrorCode::Unauthorized)
    );

    // SC-03: Drive a real disk-backed SessionEventOutbox across simulated dropped ACK
    // + Agent restart (reopen outbox file) + Server restart (reopen SQLite DB).
    let outbox_dir = tempfile::tempdir()?;
    let outbox_path = outbox_dir.path().join("agent-1-outbox.json");
    let outbox_event_id = {
        let outbox = nession_agent::session::events::SessionEventOutbox::open_durable(
            "agent-1",
            outbox_path.clone(),
        );
        let producer =
            nession_agent::session::events::SessionEventProducer::new(Arc::clone(&outbox));
        let eid = producer
            .observe_execution_submitted(
                "worker",
                INST_1,
                "codex",
                "turn-dropped-ack",
                Some("op-drop"),
                None,
                now + 30,
            )
            .expect("enqueued");
        let first_batch = outbox.next_ready_batch(4);
        assert_eq!(first_batch.len(), 1);
        // Server commits event, but we intentionally drop the ACK before retiring from outbox.
        let committed = harness.publish_via_ws(&mut agent1, &first_batch[0]).await?;
        assert!(committed.accepted && !committed.deduplicated);
        eid
    };

    // Restart Server on same SQLite DB -> stored events & dedup receipts persist!
    let harness = harness.restart().await?;
    let mut agent1 = harness.register_agent("agent-1", AGENT_1_TOKEN).await?;
    let r1_after_restart = harness.publish_via_ws(&mut agent1, &start_evt).await?;
    assert!(r1_after_restart.accepted && r1_after_restart.deduplicated);
    assert_eq!(r1_after_restart.offset, r1.offset);

    // Reopen Agent disk outbox after restart -> unacked event replays with identical event_id
    // and receives deduplicated receipt from restarted Server!
    let reopened =
        nession_agent::session::events::SessionEventOutbox::open_durable("agent-1", outbox_path);
    let replayed = reopened.next_ready_batch(4);
    assert_eq!(replayed.len(), 1);
    assert_eq!(replayed[0].event_id, outbox_event_id);
    let replay_receipt = harness.publish_via_ws(&mut agent1, &replayed[0]).await?;
    assert!(replay_receipt.accepted && replay_receipt.deduplicated);
    assert!(reopened.acknowledge_receipt(&replay_receipt));
    assert_eq!(reopened.health().pending_events, 0);

    // Prune past 7-day dedup horizon -> event predating horizon is refused (no expired duplicate reinsertion).
    harness
        .db
        .events()
        .prune_retained_events(now + 10 * 24 * 3600 * 1000, 500)
        .await?;
    let expired_evt = make_event(
        "evt-expired-retry",
        "agent-1",
        "worker",
        INST_1,
        SessionEventType::ExecutionCompleted,
        SessionEventDetail::Execution {
            status: SessionExecutionState::Completed,
            reason: None,
            recoverable: false,
        },
        Some("turn-old"),
        now + 5,
    );
    let r_expired = harness.publish_via_ws(&mut agent1, &expired_evt).await?;
    assert!(!r_expired.accepted);
    assert_eq!(
        r_expired.error_code,
        Some(SessionEventErrorCode::InvalidPayload)
    );
    Ok(())
}

#[tokio::test]
async fn sc04_durable_subscriptions_lease_fencing_cumulative_ack_and_checkpoint(
) -> anyhow::Result<()> {
    let harness = TestHarness::start().await?;
    let mut agent1 = harness.register_agent("agent-1", AGENT_1_TOKEN).await?;
    let now = chrono::Utc::now().timestamp_millis();
    let auth_header = format!("Bearer {OWNER_TOKEN}");

    // Create two durable subscriptions with different event_type filters.
    let (s1_status, s1_body) = http_request(
        harness.addr,
        "POST",
        "/api/v1/events/subscriptions",
        &[
            ("Authorization", &auth_header),
            ("Content-Type", "application/json"),
        ],
        Some(r#"{"name":"sub-exec","filter":{"event_types":["execution.completed"]},"start_position":{"mode":"earliest"}}"#),
    )
    .await?;
    assert_eq!(s1_status, 200, "body={s1_body}");
    let s1_resp: ClientSessionEventSubscribeResponse = serde_json::from_str(&s1_body)?;
    let sub1 = s1_resp.subscription.expect("sub1");

    let (s2_status, s2_body) = http_request(
        harness.addr,
        "POST",
        "/api/v1/events/subscriptions",
        &[
            ("Authorization", &auth_header),
            ("Content-Type", "application/json"),
        ],
        Some(r#"{"name":"sub-attn","filter":{"event_types":["attention.required"]},"start_position":{"mode":"earliest"}}"#),
    )
    .await?;
    assert_eq!(s2_status, 200);
    let s2_resp: ClientSessionEventSubscribeResponse = serde_json::from_str(&s2_body)?;
    let sub2 = s2_resp.subscription.expect("sub2");

    // Publish event 1 (execution.completed) + event 2 (attention.required).
    let r1 = harness
        .publish_via_ws(
            &mut agent1,
            &make_event(
                "evt-1",
                "agent-1",
                "w",
                INST_1,
                SessionEventType::ExecutionCompleted,
                SessionEventDetail::Execution {
                    status: SessionExecutionState::Completed,
                    reason: None,
                    recoverable: false,
                },
                Some("turn-1"),
                now,
            ),
        )
        .await?;
    let r2 = harness
        .publish_via_ws(
            &mut agent1,
            &make_event(
                "evt-2",
                "agent-1",
                "w",
                INST_1,
                SessionEventType::AttentionRequired,
                SessionEventDetail::AttentionRequired {
                    attention_ref: "a-1".to_string(),
                    reason: SessionAttentionReason::Approval,
                    severity: SessionAttentionSeverity::Urgent,
                    title: "Approve".to_string(),
                    summary: "Need approval".to_string(),
                    reference: None,
                },
                Some("turn-1"),
                now + 10,
            ),
        )
        .await?;
    assert!(r1.accepted && r2.accepted);

    // Connect sub1 SSE stream #1 (lease 1) + ephemeral stream (start=earliest).
    let mut sse1_old = SseClient::connect(
        harness.addr,
        &format!(
            "/api/v1/events/stream?subscription_id={}&include_snapshot=false",
            sub1.subscription_id
        ),
        &[("Authorization", &auth_header)],
    )
    .await?;
    assert_eq!(sse1_old.status, 200);

    // sub1 receives event 1 AND checkpoint 2 (skipping non-matching attention.required).
    let (_, name1, frame1) = sse1_old
        .next_frame(Duration::from_secs(3))
        .await?
        .expect("event 1");
    assert_eq!(name1, "execution.completed");
    let lease1 = match frame1 {
        SessionEventStreamFrame::Event {
            lease_generation,
            scanned_through_offset,
            ..
        } => {
            assert_eq!(scanned_through_offset, "1");
            lease_generation.expect("lease_generation")
        }
        other => panic!("expected Event frame, got {other:?}"),
    };
    let (_, cp_name, cp_frame) = sse1_old
        .next_frame(Duration::from_secs(3))
        .await?
        .expect("checkpoint");
    assert_eq!(cp_name, "session.event.checkpoint");
    match cp_frame {
        SessionEventStreamFrame::Checkpoint {
            scanned_through_offset,
            ..
        } => assert_eq!(scanned_through_offset, "2"),
        other => panic!("expected Checkpoint frame, got {other:?}"),
    }

    // Future ACK beyond delivered watermark (99) is rejected!
    let (fut_status, fut_body) = http_request(
        harness.addr,
        "POST",
        &format!("/api/v1/events/subscriptions/{}/ack", sub1.subscription_id),
        &[
            ("Authorization", &auth_header),
            ("Content-Type", "application/json"),
        ],
        Some(&format!(
            r#"{{"subscription_id":"{}","lease_generation":{lease1},"store_epoch":"{}","scanned_through_offset":"99"}}"#,
            sub1.subscription_id, sub1.store_epoch
        )),
    )
    .await?;
    assert_eq!(fut_status, 400);
    let fut_ack: ClientSessionEventAckResponse = serde_json::from_str(&fut_body)?;
    assert_eq!(fut_ack.error_code, Some(SessionEventErrorCode::InvalidAck));

    // Reconnect sub1 with a bogus higher Last-Event-ID header:
    // 1. Durable resume ignores Last-Event-ID and replays from SQLite committed_offset (0).
    // 2. Lease increments to lease2, fencing lease1!
    let mut sse1_new = SseClient::connect(
        harness.addr,
        &format!(
            "/api/v1/events/stream?subscription_id={}&include_snapshot=false",
            sub1.subscription_id
        ),
        &[("Authorization", &auth_header), ("Last-Event-ID", "9999")],
    )
    .await?;
    assert_eq!(sse1_new.status, 200);
    let (_, _, replayed) = sse1_new
        .next_frame(Duration::from_secs(3))
        .await?
        .expect("replayed event 1");
    let lease2 = match replayed {
        SessionEventStreamFrame::Event {
            lease_generation,
            scanned_through_offset,
            ..
        } => {
            assert_eq!(scanned_through_offset, "1");
            let l = lease_generation.expect("lease2");
            assert!(l > lease1);
            l
        }
        other => panic!("expected replayed Event, got {other:?}"),
    };
    let _ = sse1_new.next_frame(Duration::from_secs(3)).await?; // checkpoint 2

    // Stale lease1 ACK is rejected with 409 StaleLease!
    let (stale_status, stale_body) = http_request(
        harness.addr,
        "POST",
        &format!("/api/v1/events/subscriptions/{}/ack", sub1.subscription_id),
        &[
            ("Authorization", &auth_header),
            ("Content-Type", "application/json"),
        ],
        Some(&format!(
            r#"{{"subscription_id":"{}","lease_generation":{lease1},"store_epoch":"{}","scanned_through_offset":"2"}}"#,
            sub1.subscription_id, sub1.store_epoch
        )),
    )
    .await?;
    assert_eq!(stale_status, 409);
    let stale_ack: ClientSessionEventAckResponse = serde_json::from_str(&stale_body)?;
    assert_eq!(
        stale_ack.error_code,
        Some(SessionEventErrorCode::StaleLease)
    );

    // Current lease2 ACK through checkpoint 2 succeeds, and repeat is idempotent!
    let ack_body = format!(
        r#"{{"subscription_id":"{}","lease_generation":{lease2},"store_epoch":"{}","scanned_through_offset":"2"}}"#,
        sub1.subscription_id, sub1.store_epoch
    );
    let (ok_status, ok_body) = http_request(
        harness.addr,
        "POST",
        &format!("/api/v1/events/subscriptions/{}/ack", sub1.subscription_id),
        &[
            ("Authorization", &auth_header),
            ("Content-Type", "application/json"),
        ],
        Some(&ack_body),
    )
    .await?;
    assert_eq!(ok_status, 200);
    let ok_ack: ClientSessionEventAckResponse = serde_json::from_str(&ok_body)?;
    assert!(ok_ack.ok && !ok_ack.idempotent);
    assert_eq!(ok_ack.committed_offset.as_deref(), Some("2"));

    let (dup_status, dup_body) = http_request(
        harness.addr,
        "POST",
        &format!("/api/v1/events/subscriptions/{}/ack", sub1.subscription_id),
        &[
            ("Authorization", &auth_header),
            ("Content-Type", "application/json"),
        ],
        Some(&ack_body),
    )
    .await?;
    assert_eq!(dup_status, 200);
    let dup_ack: ClientSessionEventAckResponse = serde_json::from_str(&dup_body)?;
    assert!(dup_ack.ok && dup_ack.idempotent);

    // Regression ACK (1 < committed 2) is rejected!
    let (reg_status, reg_body) = http_request(
        harness.addr,
        "POST",
        &format!("/api/v1/events/subscriptions/{}/ack", sub1.subscription_id),
        &[
            ("Authorization", &auth_header),
            ("Content-Type", "application/json"),
        ],
        Some(&format!(
            r#"{{"subscription_id":"{}","lease_generation":{lease2},"store_epoch":"{}","scanned_through_offset":"1"}}"#,
            sub1.subscription_id, sub1.store_epoch
        )),
    )
    .await?;
    assert_eq!(reg_status, 400);
    let reg_ack: ClientSessionEventAckResponse = serde_json::from_str(&reg_body)?;
    assert_eq!(reg_ack.error_code, Some(SessionEventErrorCode::InvalidAck));

    // sub2 independently sees only attention.required (event 2).
    let mut sse2 = SseClient::connect(
        harness.addr,
        &format!(
            "/api/v1/events/stream?subscription_id={}&include_snapshot=false",
            sub2.subscription_id
        ),
        &[("Authorization", &auth_header)],
    )
    .await?;
    let (_, name2, _) = sse2
        .next_frame(Duration::from_secs(3))
        .await?
        .expect("sub2 event 2");
    assert_eq!(name2, "attention.required");

    // Live join: publishing event 3 delivers immediately to sse1_new without gap.
    let _ = harness
        .publish_via_ws(
            &mut agent1,
            &make_event(
                "evt-3",
                "agent-1",
                "w",
                INST_1,
                SessionEventType::ExecutionCompleted,
                SessionEventDetail::Execution {
                    status: SessionExecutionState::Completed,
                    reason: None,
                    recoverable: false,
                },
                Some("turn-2"),
                now + 20,
            ),
        )
        .await?;
    let (_, name3, frame3) = sse1_new
        .next_frame(Duration::from_secs(3))
        .await?
        .expect("live event 3");
    assert_eq!(name3, "execution.completed");
    match frame3 {
        SessionEventStreamFrame::Event {
            scanned_through_offset,
            ..
        } => assert_eq!(scanned_through_offset, "3"),
        other => panic!("expected live Event 3, got {other:?}"),
    }

    // Ephemeral stream with start=latest skips historical 1..3 and receives event 4.
    let mut eph = SseClient::connect(
        harness.addr,
        "/api/v1/events/stream?start=latest&include_snapshot=false",
        &[("Authorization", &auth_header)],
    )
    .await?;
    assert_eq!(eph.status, 200);
    let _ = harness
        .publish_via_ws(
            &mut agent1,
            &make_event(
                "evt-4",
                "agent-1",
                "w",
                INST_1,
                SessionEventType::ExecutionStarted,
                SessionEventDetail::Execution {
                    status: SessionExecutionState::Running,
                    reason: None,
                    recoverable: false,
                },
                Some("turn-3"),
                now + 30,
            ),
        )
        .await?;
    let (_, _, frame4) = eph
        .next_frame(Duration::from_secs(3))
        .await?
        .expect("ephemeral live event 4");
    match frame4 {
        SessionEventStreamFrame::Event {
            scanned_through_offset,
            ..
        } => assert_eq!(scanned_through_offset, "4"),
        other => panic!("expected ephemeral Event 4, got {other:?}"),
    }
    Ok(())
}

#[tokio::test]
async fn sc05_retention_empty_store_epoch_reset_and_cross_agent_project_acl() -> anyhow::Result<()>
{
    let harness = TestHarness::start().await?;
    let mut agent1 = harness.register_agent("agent-1", AGENT_1_TOKEN).await?;
    let mut agent2 = harness.register_agent("agent-2", "agent-2-token").await?;
    let now = chrono::Utc::now().timestamp_millis();

    harness
        .db
        .insert_project(&ProjectRow {
            project_id: "proj-a".to_string(),
            revision: 1,
            name: "A".to_string(),
            description: None,
            source: None,
            locations: Vec::new(),
            session_defaults: None,
            image_digest: None,
            created_at: 1,
            updated_at: 1,
        })
        .await?;
    harness
        .db
        .set_session_project_binding_if_revision(
            &SessionProjectBindingSet {
                session_id: "agent-1:s1".to_string(),
                agent_id: "agent-1".to_string(),
                project_id: "proj-a".to_string(),
                incarnation_id: INST_1.to_string(),
                agent_created_at: 1,
                updated_at: 1,
            },
            None,
        )
        .await?;

    let _ = harness
        .publish_via_ws(
            &mut agent1,
            &make_event(
                "evt-a1",
                "agent-1",
                "s1",
                INST_1,
                SessionEventType::SessionStarted,
                SessionEventDetail::Lifecycle {
                    status: SessionLifecycleState::Active,
                    reason: None,
                },
                None,
                now,
            ),
        )
        .await?;
    let _ = harness
        .publish_via_ws(
            &mut agent2,
            &make_event(
                "evt-a2",
                "agent-2",
                "s2",
                INST_2,
                SessionEventType::SessionStarted,
                SessionEventDetail::Lifecycle {
                    status: SessionLifecycleState::Active,
                    reason: None,
                },
                None,
                now + 10,
            ),
        )
        .await?;

    // Register scoped grant: proj-a and agent-1 only.
    let mut allowed_projects = BTreeSet::new();
    allowed_projects.insert("proj-a".to_string());
    let mut allowed_agents = BTreeSet::new();
    allowed_agents.insert("agent-1".to_string());
    harness.db.events().register_scoped_grant_with_agents(
        "viewer-a1",
        "viewer-a1-token",
        allowed_projects,
        false,
        Some(allowed_agents),
    );

    // Cross-agent subscription is denied with 403.
    let (deny_status, _) = http_request(
        harness.addr,
        "POST",
        "/api/v1/events/subscriptions",
        &[
            ("Authorization", "Bearer viewer-a1-token"),
            ("Content-Type", "application/json"),
        ],
        Some(r#"{"name":"evil","filter":{"agent_ids":["agent-2"]},"start_position":{"mode":"earliest"}}"#),
    )
    .await?;
    assert_eq!(deny_status, 403);

    // Cookie mutation without Origin or X-Requested-With is denied (CSRF).
    let (csrf_status, _) = http_request(
        harness.addr,
        "POST",
        "/api/v1/events/subscriptions",
        &[
            ("Cookie", "nession_token=viewer-a1-token"),
            ("Content-Type", "application/json"),
        ],
        Some(r#"{"name":"csrf","filter":{},"start_position":{"mode":"latest"}}"#),
    )
    .await?;
    assert_eq!(csrf_status, 403);

    // Prune all events (empty table after prune) -> pruned_through_offset persists (2)!
    harness.db.events().set_retention_hours(24).await?;
    let pruned = harness
        .db
        .events()
        .prune_retained_events(now + 48 * 3600 * 1000, 500)
        .await?;
    assert_eq!(pruned, 2);

    // Expired cursor before headers returns HTTP 410 Gone with OffsetExpired.
    let (exp_status, exp_body) = http_request(
        harness.addr,
        "GET",
        "/api/v1/events/stream?after_offset=1&include_snapshot=false",
        &[("Authorization", &format!("Bearer {OWNER_TOKEN}"))],
        None,
    )
    .await?;
    assert_eq!(exp_status, 410);
    let exp_resp: ClientSessionEventListResponse = serde_json::from_str(&exp_body)?;
    assert_eq!(
        exp_resp.error_code,
        Some(SessionEventErrorCode::OffsetExpired)
    );
    assert_eq!(exp_resp.retention_floor_offset, "2");

    // Active SSE stream receives ResetRequired(irrecoverable_history_gap: true) on store_epoch rotation.
    let mut live = SseClient::connect(
        harness.addr,
        "/api/v1/events/stream?start=latest&include_snapshot=false",
        &[("Authorization", &format!("Bearer {OWNER_TOKEN}"))],
    )
    .await?;
    assert_eq!(live.status, 200);
    let _new_epoch = harness.db.events().rotate_store_epoch().await?;
    let (_, reset_name, reset_frame) = live
        .next_frame(Duration::from_secs(3))
        .await?
        .expect("reset_required frame");
    assert_eq!(reset_name, "session.event.reset_required");
    match reset_frame {
        SessionEventStreamFrame::ResetRequired {
            error_code,
            irrecoverable_history_gap,
            ..
        } => {
            assert_eq!(error_code, SessionEventErrorCode::StoreEpochMismatch);
            assert!(irrecoverable_history_gap);
        }
        other => panic!("expected ResetRequired, got {other:?}"),
    }

    // Revoking viewer-a1 closes active SSE stream immediately.
    let mut viewer_sse = SseClient::connect(
        harness.addr,
        "/api/v1/events/stream?include_snapshot=true",
        &[("Authorization", "Bearer viewer-a1-token")],
    )
    .await?;
    assert_eq!(viewer_sse.status, 200);
    let _ = viewer_sse.next_frame(Duration::from_secs(3)).await?; // snapshot
    assert!(harness.db.events().revoke_scoped_grant("viewer-a1"));
    // Drain any checkpoint already buffered prior to revocation, assert no event leaks, and confirm EOF.
    let mut saw_eof = false;
    for _ in 0..4 {
        match viewer_sse.next_frame(Duration::from_secs(3)).await? {
            None => {
                saw_eof = true;
                break;
            }
            Some((_, name, SessionEventStreamFrame::Checkpoint { .. })) => {
                assert_eq!(name, "session.event.checkpoint");
            }
            Some((_, name, frame)) => {
                panic!("unexpected frame after revocation: {name} {frame:?}");
            }
        }
    }
    assert!(saw_eof, "revoked stream must close promptly");
    Ok(())
}

#[tokio::test]
async fn sc06_stalled_sse_disconnects_while_ws_control_stays_responsive_and_nginx_sse_is_configured(
) -> anyhow::Result<()> {
    let harness = TestHarness::start().await?;
    let mut agent = harness.register_agent("agent-1", AGENT_1_TOKEN).await?;
    let mut client = harness.auth_client().await?;
    let auth_header = format!("Bearer {OWNER_TOKEN}");
    let now = chrono::Utc::now().timestamp_millis();

    // Open a stalled SSE stream whose body is NEVER polled so its bounded
    // 32-frame mpsc queue deterministically saturates on the 60-event burst
    // regardless of OS loopback TCP socket buffer sizing.
    let stalled_shutdown = tokio_util::sync::CancellationToken::new();
    let stalled_agents = Arc::new(nession_server::registry::AgentRegistry::new(
        30,
        Arc::clone(&harness.db),
    ));
    let _stalled = harness
        .db
        .events()
        .open_sse_stream_with_options(
            nession_server::events::EventAclScope::full("stalled-reader"),
            None,
            nession_protocol::contracts::session::v1::ClientSessionEventListPayload {
                include_snapshot: true,
                ..Default::default()
            },
            None,
            nession_server::events::SseStreamOptions {
                subscription_id: None,
                start: Some("earliest".to_string()),
            },
            stalled_agents,
            stalled_shutdown.clone(),
            None,
        )
        .await;

    // Open a second healthy SSE reader.
    let mut healthy = SseClient::connect(
        harness.addr,
        "/api/v1/events/stream?start=latest&include_snapshot=false",
        &[("Authorization", &auth_header)],
    )
    .await?;

    // Burst 60 events (> 32-frame SSE queue).
    for i in 0..60_i64 {
        let receipt = harness
            .publish_via_ws(
                &mut agent,
                &make_event(
                    &format!("evt-burst-{i}"),
                    "agent-1",
                    "w",
                    INST_1,
                    SessionEventType::ExecutionStarted,
                    SessionEventDetail::Execution {
                        status: SessionExecutionState::Running,
                        reason: None,
                        recoverable: false,
                    },
                    Some(&format!("turn-{i}")),
                    now + i,
                ),
            )
            .await?;
        assert!(receipt.accepted);
    }

    // Healthy reader receives all 60 events without blocking!
    let mut received = 0;
    while received < 60 {
        let frame = healthy.next_frame(Duration::from_secs(3)).await?;
        if matches!(frame, Some((_, _, SessionEventStreamFrame::Event { .. }))) {
            received += 1;
        }
    }
    assert_eq!(received, 60);

    // Concurrent WS control.ping (symmetric one-way control wire per protocol.md)
    // + server.session.list stay fast (< 2s).
    let started = Instant::now();
    let ping_req = serde_json::json!({
        "msg_type": "control.ping",
        "id": "ctrl-ping-1",
        "timestamp": super::current_timestamp(),
        "payload": {}
    });
    client.send(WsMessage::Text(ping_req.to_string())).await?;

    let list_req = serde_json::json!({
        "msg_type": "server.session.list",
        "id": "ctrl-list-1",
        "timestamp": super::current_timestamp(),
        "payload": {}
    });
    client.send(WsMessage::Text(list_req.to_string())).await?;
    let list_reply = recv_json(&mut client).await?;
    assert_eq!(list_reply["id"], "ctrl-list-1");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "WS control took {:?}",
        started.elapsed()
    );

    // Concurrent private-tmux terminal I/O continues within deadline despite stalled SSE reader.
    let tmux_dir = tempfile::tempdir()?;
    let sock_path = tmux_dir.path().join("nession-ev-sc06.sock");
    let ops = nession_tmux::TmuxOps::new(nession_tmux::TmuxCommand::new("tmux", &sock_path));
    let sess_name = "sc06-io-check";
    let term_started = Instant::now();
    let created = ops
        .new_session(&nession_tmux::NewSession {
            name: sess_name.to_string(),
            working_dir: tmux_dir.path().to_string_lossy().into_owned(),
            width: 80,
            height: 24,
            env: Vec::new(),
            command: Vec::new(),
        })
        .await;
    if created.is_ok() {
        let marker = "NESSION_SC06_TERMINAL_OK";
        ops.send_keys(sess_name, &format!("echo {marker}\n"))
            .await?;
        let mut saw_marker = false;
        for _ in 0..20 {
            if let Some(bytes) = ops.capture_pane(sess_name, 50).await? {
                if String::from_utf8_lossy(&bytes).contains(marker) {
                    saw_marker = true;
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let _ = ops.kill_session(sess_name).await;
        assert!(
            saw_marker,
            "expected tmux terminal marker output during stalled SSE"
        );
        assert!(
            term_started.elapsed() < Duration::from_secs(3),
            "private tmux I/O took {:?}",
            term_started.elapsed()
        );
    }

    // Wait briefly for stalled SSE timeout (120ms) to trip and verify metrics!
    tokio::time::sleep(Duration::from_millis(250)).await;
    let metrics = harness.db.events().metrics_snapshot().await?;
    assert!(metrics.events_ingested >= 60);
    assert!(
        metrics.slow_consumer_disconnects >= 1,
        "expected stalled SSE reader disconnect, metrics={metrics:?}"
    );

    // Stream quota check: close the prior healthy stream for "owner", then verify
    // 16 allowed and 17th rejected with 429 QuotaExceeded.
    drop(healthy);
    tokio::time::sleep(Duration::from_millis(50)).await;
    let mut held = Vec::new();
    for _ in 0..nession_server::events::MAX_SSE_STREAMS_PER_PRINCIPAL {
        let c = SseClient::connect(
            harness.addr,
            "/api/v1/events/stream?start=latest&include_snapshot=false",
            &[("Authorization", &auth_header)],
        )
        .await?;
        assert_eq!(c.status, 200);
        held.push(c);
    }
    let (quota_status, quota_body) = http_request(
        harness.addr,
        "GET",
        "/api/v1/events/stream?start=latest&include_snapshot=false",
        &[("Authorization", &auth_header)],
        None,
    )
    .await?;
    assert_eq!(quota_status, 429, "body={quota_body}");
    assert!(quota_body.contains("quota_exceeded"), "body={quota_body}");
    drop(held);
    stalled_shutdown.cancel();

    // Nginx template contract check for dedicated SSE route.
    let nginx_path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/nginx.conf.template");
    let nginx = std::fs::read_to_string(&nginx_path)?;
    assert!(nginx.contains("location = /api/v1/events/stream"));
    assert!(nginx.contains("proxy_buffering off;"));
    assert!(nginx.contains("proxy_cache off;"));
    assert!(nginx.contains("Last-Event-ID"));
    Ok(())
}
