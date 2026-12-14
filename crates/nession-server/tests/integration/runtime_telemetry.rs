#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
//! #4505 SC-02 loopback OTLP and collector fault injection using the real
//! Server and Agent binaries.

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::post;
use axum::Router;
use futures_util::{SinkExt, StreamExt};
use opentelemetry_proto::tonic::collector::logs::v1::ExportLogsServiceRequest;
use opentelemetry_proto::tonic::collector::metrics::v1::ExportMetricsServiceRequest;
use opentelemetry_proto::tonic::collector::trace::v1::ExportTraceServiceRequest;
use prost::Message as _;
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message as WsMessage;

// ── SC-02: Isolated loopback OTLP receiver + actual Server/Agent binaries ────

#[derive(Default)]
struct OtlpCaptureState {
    stalled: AtomicBool,
    recovery_phase: AtomicBool,
    stall_hits: AtomicU64,
    post_recovery_batches: AtomicU64,
    metric_services: Mutex<BTreeSet<String>>,
    metric_names: Mutex<BTreeSet<String>>,
    attr_keys: Mutex<BTreeSet<String>>,
    trace_ids_from_spans: Mutex<BTreeSet<Vec<u8>>>,
    trace_ids_from_logs: Mutex<BTreeSet<Vec<u8>>>,
    raw_texts: Mutex<Vec<String>>,
}

async fn handle_otlp_metrics(
    State(state): State<Arc<OtlpCaptureState>>,
    body: Bytes,
) -> StatusCode {
    if state.stalled.load(Ordering::SeqCst) {
        state.stall_hits.fetch_add(1, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(250)).await;
        return StatusCode::SERVICE_UNAVAILABLE;
    }
    if state.recovery_phase.load(Ordering::SeqCst) {
        state.post_recovery_batches.fetch_add(1, Ordering::SeqCst);
    }
    if let Ok(req) = ExportMetricsServiceRequest::decode(body.as_ref()) {
        for rm in &req.resource_metrics {
            if let Some(res) = &rm.resource {
                for attr in &res.attributes {
                    if attr.key == "service.name" {
                        if let Some(
                            opentelemetry_proto::tonic::common::v1::any_value::Value::StringValue(
                                s,
                            ),
                        ) = attr.value.as_ref().and_then(|v| v.value.as_ref())
                        {
                            state.metric_services.lock().unwrap().insert(s.clone());
                        }
                    }
                }
            }
            for sm in &rm.scope_metrics {
                for m in &sm.metrics {
                    state.metric_names.lock().unwrap().insert(m.name.clone());
                    if let Some(data) = &m.data {
                        use opentelemetry_proto::tonic::metrics::v1::metric::Data;
                        let record_keys =
                            |attrs: &[opentelemetry_proto::tonic::common::v1::KeyValue]| {
                                let mut keys = state.attr_keys.lock().unwrap();
                                for kv in attrs {
                                    keys.insert(kv.key.clone());
                                }
                            };
                        match data {
                            Data::Sum(s) => {
                                for dp in &s.data_points {
                                    record_keys(&dp.attributes);
                                }
                            }
                            Data::Gauge(g) => {
                                for dp in &g.data_points {
                                    record_keys(&dp.attributes);
                                }
                            }
                            Data::Histogram(h) => {
                                for dp in &h.data_points {
                                    record_keys(&dp.attributes);
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        state.raw_texts.lock().unwrap().push(format!("{req:?}"));
    }
    StatusCode::OK
}

async fn handle_otlp_traces(State(state): State<Arc<OtlpCaptureState>>, body: Bytes) -> StatusCode {
    if state.stalled.load(Ordering::SeqCst) {
        state.stall_hits.fetch_add(1, Ordering::SeqCst);
        return StatusCode::SERVICE_UNAVAILABLE;
    }
    if let Ok(req) = ExportTraceServiceRequest::decode(body.as_ref()) {
        for rs in &req.resource_spans {
            for ss in &rs.scope_spans {
                for span in &ss.spans {
                    if !span.trace_id.is_empty() {
                        state
                            .trace_ids_from_spans
                            .lock()
                            .unwrap()
                            .insert(span.trace_id.clone());
                    }
                }
            }
        }
        state.raw_texts.lock().unwrap().push(format!("{req:?}"));
    }
    StatusCode::OK
}

async fn handle_otlp_logs(State(state): State<Arc<OtlpCaptureState>>, body: Bytes) -> StatusCode {
    if state.stalled.load(Ordering::SeqCst) {
        state.stall_hits.fetch_add(1, Ordering::SeqCst);
        return StatusCode::SERVICE_UNAVAILABLE;
    }
    if let Ok(req) = ExportLogsServiceRequest::decode(body.as_ref()) {
        for rl in &req.resource_logs {
            for sl in &rl.scope_logs {
                for lr in &sl.log_records {
                    if !lr.trace_id.is_empty() {
                        state
                            .trace_ids_from_logs
                            .lock()
                            .unwrap()
                            .insert(lr.trace_id.clone());
                    }
                }
            }
        }
        state.raw_texts.lock().unwrap().push(format!("{req:?}"));
    }
    StatusCode::OK
}

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn find_sibling_binary(server_bin: &std::path::Path, name: &str) -> Option<PathBuf> {
    let dir = server_bin.parent()?;
    let candidate = dir.join(name);
    if candidate.exists() {
        return Some(candidate);
    }
    // cargo puts integration test deps in target/debug/deps, binaries in target/debug
    let parent_candidate = dir.parent()?.join(name);
    if parent_candidate.exists() {
        return Some(parent_candidate);
    }
    None
}

async fn wait_for_tcp(addr: SocketAddr, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if tokio::net::TcpStream::connect(addr).await.is_ok() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    false
}

fn ensure_agent_binary(server_bin: &std::path::Path) -> PathBuf {
    if let Some(found) = find_sibling_binary(server_bin, "nession-agent") {
        return found;
    }
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let workspace_root = manifest_dir
        .parent()
        .and_then(|p| p.parent())
        .unwrap_or(&manifest_dir);
    let status = Command::new("cargo") // not-tmux: builds nession-agent binary if absent on fresh CI runner
        .args(["build", "--bin", "nession-agent"])
        .current_dir(workspace_root)
        .status()
        .expect("invoke cargo build --bin nession-agent");
    assert!(status.success(), "cargo build --bin nession-agent failed");
    find_sibling_binary(server_bin, "nession-agent").unwrap_or_else(|| {
        panic!(
            "nession-agent binary still not found beside {} after cargo build",
            server_bin.display()
        )
    })
}

#[tokio::test]
async fn sc02_isolated_server_and_agent_loopback_otlp_and_collector_fault_injection() {
    let server_bin = PathBuf::from(env!("CARGO_BIN_EXE_nession-server"));
    let agent_bin = ensure_agent_binary(&server_bin);

    // 1. Start isolated loopback OTLP HTTP/protobuf receiver.
    let otlp_state = Arc::new(OtlpCaptureState::default());
    let app = Router::new()
        .route("/v1/metrics", post(handle_otlp_metrics))
        .route("/v1/traces", post(handle_otlp_traces))
        .route("/v1/logs", post(handle_otlp_logs))
        .with_state(Arc::clone(&otlp_state));
    let otlp_listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind OTLP receiver");
    let otlp_addr = otlp_listener.local_addr().expect("OTLP local addr");
    let otlp_task = tokio::spawn(async move {
        let _ = axum::serve(otlp_listener, app).await;
    });

    // 2. Allocate isolated ports & temp directories (private tmux socket, isolated home).
    let tmp = tempfile::tempdir().expect("tempdir");
    let server_port_probe = std::net::TcpListener::bind("127.0.0.1:0").expect("bind server port");
    let server_addr = server_port_probe.local_addr().expect("server addr");
    drop(server_port_probe);

    let agent_port_probe = std::net::TcpListener::bind("127.0.0.1:0").expect("bind agent port");
    let agent_addr = agent_port_probe.local_addr().expect("agent addr");
    drop(agent_port_probe);

    let auth_token = "sc02-secret-server-token-do-not-leak";
    let otlp_secret = "sc02-secret-otlp-bearer-do-not-leak";
    let server_home = tmp.path().join("server-home");
    let agent_home = tmp.path().join("agent-home");
    std::fs::create_dir_all(&server_home).unwrap();
    std::fs::create_dir_all(&agent_home).unwrap();

    let server_cfg_path = tmp.path().join("server.toml");
    let server_db = server_home.join("server.db");
    let server_toml = format!(
        r#"
listen_address = "{server_addr}"
tls_cert_path = ""
tls_key_path = ""
auth_token = "{auth_token}"
db_path = "{}"

[telemetry]
enabled = true
endpoint = "http://{otlp_addr}"
allow_insecure_loopback = true
auth_bearer_token = "{otlp_secret}"
environment = "test"
export_interval_ms = 200
export_timeout_ms = 120
queue_capacity = 32
max_batch_count = 16
max_retries = 0
shutdown_deadline_ms = 500
"#,
        server_db.display()
    );
    std::fs::write(&server_cfg_path, server_toml).unwrap();

    let tmux_sock = tmp.path().join("tmux.sock");
    let agent_cfg_path = tmp.path().join("agent.toml");
    let agent_toml = format!(
        r#"
agent_id = "agent-sc02-isolated"
server_url = "ws://{server_addr}/ws"
auth_token = "{auth_token}"
agent_token = "sc02-secret-agent-token-do-not-leak"
listen_address = "{agent_addr}"
disable_address_autodetect = true
tmux_socket_path = "{}"

[telemetry]
enabled = true
endpoint = "http://{otlp_addr}"
allow_insecure_loopback = true
auth_bearer_token = "{otlp_secret}"
environment = "test"
export_interval_ms = 200
export_timeout_ms = 120
queue_capacity = 32
max_batch_count = 16
max_retries = 0
shutdown_deadline_ms = 500
"#,
        tmux_sock.display()
    );
    std::fs::write(&agent_cfg_path, agent_toml).unwrap();

    // 3. Spawn actual nession-server and nession-agent binaries.
    let _server_proc = ChildGuard(
        Command::new(&server_bin) // not-tmux: spawns actual nession-server binary for SC-02
            .arg(&server_cfg_path)
            .env("NESSION_HOME", &server_home)
            .env_remove("OTEL_EXPORTER_OTLP_ENDPOINT")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn nession-server"),
    );
    assert!(
        wait_for_tcp(server_addr, Duration::from_secs(10)).await,
        "nession-server did not listen on {server_addr}"
    );

    let _agent_proc = ChildGuard(
        Command::new(&agent_bin) // not-tmux: spawns actual nession-agent binary with isolated tmux_socket_path for SC-02
            .arg(&agent_cfg_path)
            .env("NESSION_HOME", &agent_home)
            .env_remove("OTEL_EXPORTER_OTLP_ENDPOINT")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn nession-agent"),
    );
    assert!(
        wait_for_tcp(agent_addr, Duration::from_secs(10)).await,
        "nession-agent did not listen on {agent_addr}"
    );

    // 4. Drive real WS traffic: authenticate + list agents repeatedly until Agent registers.
    let ws_url = format!("ws://{server_addr}/ws");
    let (mut ws, _) = tokio_tungstenite::connect_async(&ws_url)
        .await
        .expect("connect WS client to Server");

    let auth_frame = serde_json::json!({
        "msg_type": "server.auth",
        "id": "sc02-auth-1",
        "timestamp": crate::current_timestamp(),
        "payload": { "auth_token": auth_token }
    });
    ws.send(WsMessage::Text(auth_frame.to_string()))
        .await
        .expect("send server.auth");
    let auth_reply = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .expect("auth reply timeout")
        .expect("ws stream open")
        .expect("ws frame ok");
    assert!(
        auth_reply
            .to_text()
            .unwrap_or("")
            .contains("\"status\":\"success\""),
        "unexpected auth reply: {auth_reply:?}"
    );

    let mut agent_seen = false;
    for i in 0..25 {
        let req_id = format!("sc02-list-{i}");
        let list_frame = serde_json::json!({
            "msg_type": "server.agent.list",
            "id": req_id,
            "timestamp": crate::current_timestamp(),
            "payload": {}
        });
        ws.send(WsMessage::Text(list_frame.to_string()))
            .await
            .expect("send server.agent.list");
        // Drain any asynchronous server.agents.changed push until our reply arrives.
        let reply_text = loop {
            let reply = tokio::time::timeout(Duration::from_secs(5), ws.next())
                .await
                .expect("list reply timeout")
                .expect("ws open")
                .expect("ws ok");
            let text = reply.to_text().unwrap_or("").to_string();
            if text.contains(&format!("\"id\":\"sc02-list-{i}\"")) {
                break text;
            }
        };
        if reply_text.contains("agent-sc02-isolated") {
            agent_seen = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    assert!(agent_seen, "Agent never registered with Server");

    // Drive real cross-runtime session/stream traffic (Server -> Agent -> private tmux).
    let secret_session_name = "sc02-private-session-id-must-not-leak";
    let create_frame = serde_json::json!({
        "msg_type": "server.session.create",
        "id": "sc02-create-1",
        "timestamp": crate::current_timestamp(),
        "payload": {
            "agent_id": "agent-sc02-isolated",
            "name": secret_session_name
        }
    });
    ws.send(WsMessage::Text(create_frame.to_string()))
        .await
        .expect("send server.session.create");
    let _create_reply = loop {
        let reply = tokio::time::timeout(Duration::from_secs(10), ws.next())
            .await
            .expect("create reply timeout")
            .expect("ws open")
            .expect("ws ok");
        let text = reply.to_text().unwrap_or("").to_string();
        if text.contains("\"id\":\"sc02-create-1\"") {
            break text;
        }
    };

    // Wait for OTLP receiver to capture metrics from BOTH nession-server and nession-agent
    // plus correlated traces & logs.
    let wait_deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < wait_deadline {
        let services = otlp_state.metric_services.lock().unwrap().clone();
        let has_both = services.contains("nession-server") && services.contains("nession-agent");
        let has_corr = !otlp_state.trace_ids_from_spans.lock().unwrap().is_empty()
            && !otlp_state.trace_ids_from_logs.lock().unwrap().is_empty();
        if has_both && has_corr {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let services = otlp_state.metric_services.lock().unwrap().clone();
    assert!(
        services.contains("nession-server"),
        "expected OTLP metrics from nession-server, saw {services:?}"
    );
    assert!(
        services.contains("nession-agent"),
        "expected OTLP metrics from nession-agent, saw {services:?}"
    );

    let metric_names = otlp_state.metric_names.lock().unwrap().clone();
    assert!(
        metric_names.contains("ws_request_duration")
            || metric_names.contains("ws_outbound_accepted")
            || metric_names.contains("ws_connection_attempts"),
        "expected canonical WS runtime metrics over OTLP, saw {metric_names:?}"
    );

    let allowed_keys: BTreeSet<&str> = [
        "runtime",
        "peer",
        "transport",
        "domain",
        "direction",
        "result",
        "reason",
        "operation",
        "command_class",
        "layer",
    ]
    .into_iter()
    .collect();
    for key in otlp_state.attr_keys.lock().unwrap().iter() {
        assert!(
            allowed_keys.contains(key.as_str()),
            "unexpected unbounded metric attribute key `{key}` in OTLP payload"
        );
    }

    let span_traces = otlp_state.trace_ids_from_spans.lock().unwrap().clone();
    let log_traces = otlp_state.trace_ids_from_logs.lock().unwrap().clone();
    assert!(
        span_traces.intersection(&log_traces).next().is_some(),
        "expected at least one correlated trace_id shared between OTLP spans and logs"
    );

    // Redaction check: zero secrets or session names leaked in any captured OTLP payload.
    for raw in otlp_state.raw_texts.lock().unwrap().iter() {
        assert!(
            !raw.contains(auth_token),
            "server auth_token leaked to OTLP"
        );
        assert!(
            !raw.contains(otlp_secret),
            "OTLP auth_bearer_token leaked to OTLP payload"
        );
        assert!(
            !raw.contains("sc02-secret-agent-token"),
            "agent_token leaked to OTLP"
        );
        assert!(
            !raw.contains(secret_session_name),
            "session name leaked to OTLP"
        );
    }

    // 5. Collector fault injection: stall/disconnect OTLP receiver and prove healthy WS progress.
    otlp_state.stalled.store(true, Ordering::SeqCst);
    let progress_start = Instant::now();
    for i in 0..10 {
        let req_id = format!("sc02-stalled-{i}");
        let list_frame = serde_json::json!({
            "msg_type": "server.agent.list",
            "id": req_id,
            "timestamp": crate::current_timestamp(),
            "payload": {}
        });
        ws.send(WsMessage::Text(list_frame.to_string()))
            .await
            .expect("send while collector stalled");
        let reply_text = loop {
            let reply = tokio::time::timeout(Duration::from_secs(2), ws.next())
                .await
                .expect("WS request must not stall when OTLP collector is stalled")
                .expect("ws open")
                .expect("ws ok");
            let text = reply.to_text().unwrap_or("").to_string();
            if text.contains(&format!("\"id\":\"sc02-stalled-{i}\"")) {
                break text;
            }
        };
        assert!(
            reply_text.contains("agent-sc02-isolated"),
            "WS response degraded during collector stall: {reply_text}"
        );
    }
    assert!(
        progress_start.elapsed() < Duration::from_secs(3),
        "WS progress slowed unexpectedly during collector stall: {:?}",
        progress_start.elapsed()
    );

    // Wait briefly so at least one stalled export attempt hits the fault-injected receiver.
    let stall_deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < stall_deadline && otlp_state.stall_hits.load(Ordering::SeqCst) == 0 {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        otlp_state.stall_hits.load(Ordering::SeqCst) > 0,
        "fault-injected OTLP receiver should have observed stalled export attempts"
    );

    // Recover collector and verify real OTLP export resumes after fault injection!
    otlp_state.recovery_phase.store(true, Ordering::SeqCst);
    otlp_state.stalled.store(false, Ordering::SeqCst);

    let recover_frame = serde_json::json!({
        "msg_type": "server.agent.list",
        "id": "sc02-recover-1",
        "timestamp": crate::current_timestamp(),
        "payload": {}
    });
    ws.send(WsMessage::Text(recover_frame.to_string()))
        .await
        .expect("send recovery request");
    let _ = tokio::time::timeout(Duration::from_secs(2), ws.next()).await;

    let recovery_deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < recovery_deadline
        && otlp_state.post_recovery_batches.load(Ordering::SeqCst) == 0
    {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        otlp_state.post_recovery_batches.load(Ordering::SeqCst) > 0,
        "OTLP export must recover and deliver batches once collector stall clears"
    );

    let _ = ws.close(None).await;
    otlp_task.abort();
}
