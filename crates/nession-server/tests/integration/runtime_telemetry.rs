#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
//! `#4505` SC-01 & SC-02 integration tests:
//!
//! - **SC-01**: Exact-head config & composition proof for Server and Agent
//!   startup (disabled vs enabled), single SDK installation, endpoint/auth
//!   redaction, no alternate metric registry, and queue/retry/shutdown bounds
//!   against an unavailable endpoint.
//! - **SC-02**: Isolated loopback OTLP HTTP/protobuf receiver with actual
//!   `nession-server` and `nession-agent` entrypoints, real correlated WS
//!   request/stream/connection traffic, bounded labels, redacted trace/log
//!   correlation, and collector stall/disconnect fault injection proving
//!   healthy message progress and bounded exporter behavior.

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
use nession_agent::config::AgentConfig;
use nession_agent::git_telemetry::RuntimeGitTelemetry;
use nession_agent::runtime::AgentTelemetry;
use nession_common::config::ServerConfig;
use nession_runtime::metrics::{
    self, Domain, Labels, MetricsIdentity, PeerKind, ResultKind, RuntimeKind, TransportKind,
};
use nession_runtime::telemetry_sink::emit_ws_request_correlated_signal;
use nession_server::runtime::ServerTelemetry;
use nession_telemetry::{
    SecretString, ShutdownDisposition, SnapshotMetricData, SnapshotQuality, TelemetryRuntimeConfig,
};
use opentelemetry_proto::tonic::collector::logs::v1::ExportLogsServiceRequest;
use opentelemetry_proto::tonic::collector::metrics::v1::ExportMetricsServiceRequest;
use opentelemetry_proto::tonic::collector::trace::v1::ExportTraceServiceRequest;
use prost::Message as _;
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message as WsMessage;

/// Serialize tests that install the process-wide WS metric sink.
static PROCESS_TELEMETRY_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[tokio::test]
async fn sc01_server_and_agent_composition_disabled_enabled_redaction_and_unavailable_bounds() {
    let _guard = PROCESS_TELEMETRY_LOCK.lock().await;

    // 1. Server disabled by default: zero workers, WS sink NOT installed.
    let server_cfg = ServerConfig {
        listen_address: "127.0.0.1:0".to_string(),
        ..Default::default()
    };
    server_cfg.validate().expect("default server config valid");
    assert!(!server_cfg.telemetry.enabled);

    let disabled_server = ServerTelemetry::init(&server_cfg).expect("server disabled init");
    assert!(!disabled_server.is_enabled());
    assert!(
        !metrics::enabled(),
        "WS metric sink must remain uninstalled when telemetry is disabled"
    );
    assert!(disabled_server.handle().status().destinations.is_empty());
    assert_eq!(
        disabled_server.handle().snapshot().quality,
        SnapshotQuality::Disabled
    );
    assert_eq!(
        disabled_server.shutdown().await,
        ShutdownDisposition::Disabled
    );

    // 2. Agent disabled by default: zero workers, WS sink NOT installed.
    let agent_cfg = AgentConfig::default();
    agent_cfg.validate().expect("default agent config valid");
    assert!(!agent_cfg.telemetry.enabled);

    let disabled_agent =
        AgentTelemetry::init(&agent_cfg, Some("agent-disabled".to_string())).expect("agent init");
    assert!(!disabled_agent.is_enabled());
    assert!(!metrics::enabled());
    assert!(disabled_agent.handle().status().destinations.is_empty());
    assert_eq!(
        disabled_agent.shutdown().await,
        ShutdownDisposition::Disabled
    );

    // 3. Enabled Server composition with redacted auth + unavailable loopback endpoint.
    let closed_listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    let unavailable_addr = closed_listener.local_addr().expect("local addr");
    drop(closed_listener);

    let secret_token = "nession-sc01-secret-bearer-token-99999";
    let enabled_server_cfg = ServerConfig {
        listen_address: "127.0.0.1:0".to_string(),
        telemetry: TelemetryRuntimeConfig {
            enabled: true,
            endpoint: Some(format!("http://{unavailable_addr}")),
            allow_insecure_loopback: true,
            auth_bearer_token: Some(SecretString::new(secret_token)),
            export_interval_ms: Some(150),
            export_timeout_ms: Some(50),
            queue_capacity: Some(8),
            max_batch_count: Some(4),
            max_retries: Some(1),
            retry_initial_backoff_ms: Some(20),
            retry_max_backoff_ms: Some(40),
            max_retry_age_ms: Some(100),
            shutdown_deadline_ms: Some(400),
            ..Default::default()
        },
        ..Default::default()
    };
    enabled_server_cfg
        .validate()
        .expect("enabled server config valid");

    // Redaction check on Debug, Serialize, redacted_summary, and TelemetryStatus.
    let cfg_debug = format!("{:?}", enabled_server_cfg.telemetry);
    assert!(!cfg_debug.contains(secret_token));
    assert!(cfg_debug.contains("[REDACTED]"));
    let summary_json =
        serde_json::to_string(&enabled_server_cfg.telemetry.redacted_summary()).expect("json");
    assert!(!summary_json.contains(secret_token));
    assert!(summary_json.contains("\"auth_configured\":true"));

    let server_tel = ServerTelemetry::init(&enabled_server_cfg).expect("server enabled init");
    assert!(server_tel.is_enabled());
    assert!(
        metrics::enabled(),
        "WS metric sink must be installed when telemetry is enabled"
    );
    let status_json = serde_json::to_string(&server_tel.handle().status()).expect("status json");
    assert!(!status_json.contains(secret_token));

    // Emit metrics through canonical nession_runtime::metrics and verify they appear
    // directly in the shared SDK snapshot (no alternate metric registry).
    let identity =
        MetricsIdentity::new(RuntimeKind::Server, PeerKind::Browser, TransportKind::Plain);
    for _ in 0..32 {
        metrics::counter(
            "ws_connection_attempts",
            Labels::new().identity(identity).domain(Domain::Lifecycle),
        );
        metrics::record(
            "ws_request_duration",
            Labels::new()
                .identity(identity)
                .domain(Domain::Request)
                .result(ResultKind::Completed),
            12.5,
        );
        let _ = emit_ws_request_correlated_signal(
            server_tel.handle(),
            RuntimeKind::Server,
            Domain::Request,
            ResultKind::Completed,
            12.5,
        );
    }

    let snap = server_tel.handle().snapshot();
    assert_eq!(snap.quality, SnapshotQuality::Available);
    let attempts = snap
        .metrics
        .iter()
        .find(|m| m.name == "ws_connection_attempts")
        .expect("ws_connection_attempts present in shared SDK snapshot");
    assert_eq!(attempts.scope, "nession.ws.runtime");
    match &attempts.data {
        SnapshotMetricData::Sum { points, .. } => {
            let total: f64 = points.iter().map(|p| p.value).sum();
            assert!((total - 32.0).abs() < 1e-6, "expected 32, got {total}");
        }
        other => panic!("expected sum counter, got {other:?}"),
    }

    // Queue/retry/shutdown bounds must hold against the unavailable endpoint.
    // The destination runs one bounded channel for logs and one for traces,
    // each capped at `queue_capacity` (8), so combined high-water is bounded
    // by `2 * queue_capacity` (16) even under a 64-item burst.
    let status = server_tel.handle().status();
    assert_eq!(status.destinations.len(), 1);
    assert!(
        status.destinations[0].queue_high_water <= 16,
        "queue_high_water {} exceeded combined channel bound 16",
        status.destinations[0].queue_high_water
    );

    let shutdown_start = Instant::now();
    let disposition = server_tel.shutdown().await;
    assert!(
        shutdown_start.elapsed() < Duration::from_secs(2),
        "shutdown against unavailable endpoint took too long: {:?}",
        shutdown_start.elapsed()
    );
    assert!(
        matches!(
            disposition,
            ShutdownDisposition::Completed | ShutdownDisposition::TimedOut
        ),
        "unexpected disposition: {disposition:?}"
    );
    assert!(
        !metrics::enabled(),
        "WS metric sink must be uninstalled after ServerTelemetry shutdown"
    );

    // 4. Enabled Agent composition: WS + Git/GitHub share the single process SDK.
    let enabled_agent_cfg = AgentConfig {
        telemetry: TelemetryRuntimeConfig {
            enabled: true,
            local_snapshot: true,
            endpoint: None, // Local-snapshot-only mode (no external network egress)
            ..Default::default()
        },
        ..Default::default()
    };
    enabled_agent_cfg
        .validate()
        .expect("enabled agent config valid");

    let agent_tel = AgentTelemetry::init(&enabled_agent_cfg, Some("agent-sc01".to_string()))
        .expect("agent enabled init");
    assert!(agent_tel.is_enabled());
    assert!(metrics::enabled());

    let _git_adapter =
        RuntimeGitTelemetry::with_telemetry(agent_tel.handle()).expect("git adapter init");
    // Verify the single Agent Telemetry handle owns both WS and Git scopes without
    // introducing a second provider or registry.
    let git_meter = agent_tel
        .handle()
        .meter("nession.git.capability")
        .expect("git scope registered on Agent Telemetry");
    git_meter
        .u64_counter("nession_git_requests_total")
        .with_unit("1")
        .build()
        .add(1, &[]);
    metrics::counter(
        "ws_connection_attempts",
        Labels::new()
            .runtime(RuntimeKind::AgentCentral)
            .peer(PeerKind::Agent)
            .transport(TransportKind::Plain),
    );

    let agent_snap = agent_tel.handle().snapshot();
    assert!(agent_snap
        .metrics
        .iter()
        .any(|m| m.name == "ws_connection_attempts" && m.scope == "nession.ws.runtime"));
    assert!(agent_snap
        .metrics
        .iter()
        .any(|m| m.name == "nession_git_requests_total" && m.scope == "nession.git.capability"));

    assert_eq!(agent_tel.shutdown().await, ShutdownDisposition::Completed);
    assert!(!metrics::enabled());
}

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
