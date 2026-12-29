#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
//! #4505 SC-02 loopback OTLP and collector fault injection using the real
//! Server and Agent binaries.

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::post;
use axum::Router;
use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use nession_tmux::process::TmuxCommand;
use opentelemetry_proto::tonic::collector::logs::v1::ExportLogsServiceRequest;
use opentelemetry_proto::tonic::collector::metrics::v1::ExportMetricsServiceRequest;
use opentelemetry_proto::tonic::collector::trace::v1::ExportTraceServiceRequest;
use prost::Message as _;
use serde_json::{json, Value};
use tokio::sync::oneshot;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

fn msg(msg_type: &str, id: &str, payload: serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "msg_type": msg_type,
        "id": id,
        "timestamp": super::current_timestamp(),
        "payload": payload,
    })
}

async fn send_and_recv(
    sink: &mut futures_util::stream::SplitSink<Client, WsMessage>,
    stream: &mut futures_util::stream::SplitStream<Client>,
    request: &serde_json::Value,
) -> anyhow::Result<serde_json::Value> {
    let request_id = request["id"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("request has no string id"))?
        .to_string();
    sink.send(WsMessage::Text(request.to_string())).await?;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            panic!("timeout waiting for response to {request_id}");
        }
        match tokio::time::timeout(Duration::from_secs(2), stream.next()).await {
            Ok(Some(Ok(WsMessage::Text(text)))) => {
                let parsed: serde_json::Value = serde_json::from_str(&text)?;
                if parsed.get("id").and_then(serde_json::Value::as_str) == Some(request_id.as_str())
                {
                    return Ok(parsed);
                }
            }
            Ok(Some(Ok(_))) => continue,
            Ok(Some(Err(e))) => panic!("WS error: {e}"),
            Ok(None) => panic!("stream closed"),
            Err(_timeout) => continue,
        }
    }
}

async fn wait_for_discovered_session(
    sink: &mut futures_util::stream::SplitSink<Client, WsMessage>,
    stream: &mut futures_util::stream::SplitStream<Client>,
    agent_id: &str,
    expected_session_id: &str,
    budget: Duration,
    watcher_state: &str,
) -> anyhow::Result<()> {
    let deadline = tokio::time::Instant::now() + budget;
    let mut attempts = 0_u32;
    let mut observed: Vec<String> = Vec::new();
    let mut stale_agents: Vec<String> = Vec::new();
    let mut last_error = String::from("no discovery reply received");
    let mut agent_registration = String::from("not queried");

    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            anyhow::bail!(
                "session discovery deadline exceeded for {expected_session_id} \
                 (agent={agent_id}, attempts={attempts}, observed_sessions={observed:?}, \
                 stale_agents={stale_agents:?}, agent_registration={agent_registration}, \
                 watcher_state={watcher_state}, last_response={last_error})"
            );
        }
        attempts += 1;
        if attempts == 1 || attempts.is_multiple_of(5) {
            let registration_request = msg(
                "server.agent.list",
                &format!("discovery-agents-{attempts}"),
                serde_json::json!({}),
            );
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            match tokio::time::timeout(
                remaining.min(Duration::from_secs(3)),
                send_and_recv(sink, stream, &registration_request),
            )
            .await
            {
                Ok(Ok(reply)) => {
                    let agents_list = reply
                        .pointer("/payload/agents")
                        .and_then(serde_json::Value::as_array);
                    if let Some(agents) = agents_list {
                        let registered_agent = agents.iter().find(|agent| {
                            agent.get("agent_id").and_then(serde_json::Value::as_str)
                                == Some(agent_id)
                        });
                        if let Some(agent) = registered_agent {
                            agent_registration = format!(
                                "status={}, session_count={}, active_sessions={}, heartbeat={}",
                                agent.get("status").unwrap_or(&serde_json::Value::Null),
                                agent
                                    .get("session_count")
                                    .unwrap_or(&serde_json::Value::Null),
                                agent
                                    .get("active_sessions")
                                    .unwrap_or(&serde_json::Value::Null),
                                agent
                                    .get("last_heartbeat")
                                    .unwrap_or(&serde_json::Value::Null),
                            );
                        } else {
                            agent_registration = "not registered".to_string();
                        }
                    } else {
                        agent_registration = format!(
                            "invalid agent list reply: {}",
                            reply.get("payload").unwrap_or(&serde_json::Value::Null)
                        );
                    }
                }
                Ok(Err(error)) => agent_registration = format!("query failed: {error}"),
                Err(_) => agent_registration = "query timed out".to_string(),
            }
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            continue;
        }
        let request = msg(
            "server.session.list",
            &format!("discovery-{attempts}"),
            serde_json::json!({ "agent_id": agent_id }),
        );
        match tokio::time::timeout(
            remaining.min(Duration::from_secs(3)),
            send_and_recv(sink, stream, &request),
        )
        .await
        {
            Ok(Ok(reply)) => {
                if let Some(sessions) = reply
                    .pointer("/payload/sessions")
                    .and_then(serde_json::Value::as_array)
                {
                    observed = sessions
                        .iter()
                        .filter_map(|s| {
                            s.get("session_id")
                                .and_then(serde_json::Value::as_str)
                                .map(str::to_string)
                        })
                        .collect();
                    stale_agents = reply
                        .pointer("/payload/stale_agents")
                        .and_then(serde_json::Value::as_array)
                        .map(|agents| {
                            agents
                                .iter()
                                .filter_map(|id| id.as_str().map(str::to_string))
                                .collect()
                        })
                        .unwrap_or_default();
                    if observed.iter().any(|id| id == expected_session_id) {
                        return Ok(());
                    }
                    last_error = format!(
                        "registry returned {} session(s), target not yet visible",
                        observed.len()
                    );
                } else {
                    last_error = format!(
                        "session.list reply missing sessions array: status={:?}",
                        reply
                            .pointer("/payload/status")
                            .and_then(serde_json::Value::as_str)
                    );
                }
            }
            Ok(Err(error)) => last_error = error.to_string(),
            Err(_) => last_error = "session.list response timed out".to_string(),
        }
        tokio::time::sleep(
            deadline
                .saturating_duration_since(tokio::time::Instant::now())
                .min(Duration::from_millis(150)),
        )
        .await;
    }
}

type Client = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

const AGENT: &str = "agent-sc02-isolated";
const SESSION: &str = "sc02-private-session-id-must-not-leak";
const TOKEN: &str = "sc02-secret-server-token-do-not-leak";
const COLLECTOR_TOKEN: &str = "sc02-secret-otlp-bearer-do-not-leak";
const AGENT_TOKEN: &str = "sc02-secret-agent-token";
const QUEUE_CAPACITY: u64 = 8;
const MAX_BATCH_BYTES: u64 = 262_144;

#[derive(Default)]
struct OtlpCaptureState {
    stalled: AtomicBool,
    slow_services: Mutex<BTreeSet<String>>,
    metric_services: Mutex<BTreeSet<String>>,
    metric_names: Mutex<BTreeSet<String>>,
    attr_keys: Mutex<BTreeSet<String>>,
    span_contexts: Mutex<BTreeSet<(Vec<u8>, Vec<u8>)>>,
    log_contexts: Mutex<BTreeSet<(Vec<u8>, Vec<u8>)>>,
    raw_texts: Mutex<Vec<String>>,
}

async fn handle_otlp_metrics(
    State(state): State<Arc<OtlpCaptureState>>,
    body: Bytes,
) -> StatusCode {
    let stalled = state.stalled.load(Ordering::SeqCst);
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
                            let services = if stalled {
                                &state.slow_services
                            } else {
                                &state.metric_services
                            };
                            services.lock().unwrap().insert(s.clone());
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
    collector_response(stalled).await
}

async fn collector_response(stalled: bool) -> StatusCode {
    if stalled {
        // Longer than the fixture's 120 ms export deadline.
        tokio::time::sleep(Duration::from_millis(400)).await;
        return StatusCode::SERVICE_UNAVAILABLE;
    }
    StatusCode::OK
}

async fn handle_otlp_traces(State(state): State<Arc<OtlpCaptureState>>, body: Bytes) -> StatusCode {
    let stalled = state.stalled.load(Ordering::SeqCst);
    if let Ok(req) = ExportTraceServiceRequest::decode(body.as_ref()) {
        for rs in &req.resource_spans {
            for ss in &rs.scope_spans {
                for span in &ss.spans {
                    if !span.trace_id.is_empty() && !span.span_id.is_empty() {
                        state
                            .span_contexts
                            .lock()
                            .unwrap()
                            .insert((span.trace_id.clone(), span.span_id.clone()));
                    }
                }
            }
        }
        state.raw_texts.lock().unwrap().push(format!("{req:?}"));
    }
    collector_response(stalled).await
}

async fn handle_otlp_logs(State(state): State<Arc<OtlpCaptureState>>, body: Bytes) -> StatusCode {
    let stalled = state.stalled.load(Ordering::SeqCst);
    if let Ok(req) = ExportLogsServiceRequest::decode(body.as_ref()) {
        for rl in &req.resource_logs {
            for sl in &rl.scope_logs {
                for lr in &sl.log_records {
                    if !lr.trace_id.is_empty() && !lr.span_id.is_empty() {
                        state
                            .log_contexts
                            .lock()
                            .unwrap()
                            .insert((lr.trace_id.clone(), lr.span_id.clone()));
                    }
                }
            }
        }
        state.raw_texts.lock().unwrap().push(format!("{req:?}"));
    }
    collector_response(stalled).await
}

struct ChildGuard(Child);

impl ChildGuard {
    async fn terminate(&mut self) {
        let status = Command::new("kill") // not-tmux: signal only this fixture's spawned child
            .args(["-TERM", &self.0.id().to_string()])
            .status()
            .expect("signal fixture child");
        assert!(status.success(), "signal fixture child failed");
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Some(status) = self.0.try_wait().expect("wait for fixture child") {
                    assert!(status.success(), "fixture child exited with {status}");
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("fixture child must exit after SIGTERM");
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The fixture creates this socket inside its unique temporary directory, and
/// drops both daemon guards before removing the socket's directory.
struct PrivateTmux(TmuxCommand);

impl Drop for PrivateTmux {
    fn drop(&mut self) {
        if self.0.socket_path().exists() {
            let _ = self.0.std().arg("kill-server").output();
        }
    }
}

struct Collector {
    shutdown: Option<oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<()>,
}

impl Collector {
    async fn stop(&mut self) {
        self.shutdown.take().unwrap().send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(5), &mut self.task)
            .await
            .expect("collector must close active connections and its listener")
            .expect("collector task failed");
    }
}

impl Drop for Collector {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn start_collector(addr: SocketAddr, state: Arc<OtlpCaptureState>) -> (SocketAddr, Collector) {
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.set_reuseaddr(true).unwrap();
    socket.bind(addr).expect("bind fixture collector");
    let listener = socket.listen(32).expect("listen for OTLP");
    let addr = listener.local_addr().unwrap();
    let app = Router::new()
        .route("/v1/metrics", post(handle_otlp_metrics))
        .route("/v1/traces", post(handle_otlp_traces))
        .route("/v1/logs", post(handle_otlp_logs))
        .with_state(state);
    let (send, receive) = oneshot::channel();
    let task = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async {
                let _ = receive.await;
            })
            .await
            .expect("serve fixture collector");
    });
    (
        addr,
        Collector {
            shutdown: Some(send),
            task,
        },
    )
}

fn both_services(services: &Mutex<BTreeSet<String>>) -> bool {
    let services = services.lock().unwrap();
    services.contains("nession-server") && services.contains("nession-agent")
}

async fn wait_for_exports(services: &Mutex<BTreeSet<String>>) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !both_services(services) {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("expected observed OTLP exports from both runtimes");
}

async fn authenticated_client(url: &str, wire: &str, token: &str) -> Client {
    let (ws, _) = tokio_tungstenite::connect_async(url)
        .await
        .expect("connect WS client");
    let (mut sink, mut stream) = ws.split();
    let auth = send_and_recv(
        &mut sink,
        &mut stream,
        &msg(wire, "auth", json!({"auth_token": token})),
    )
    .await
    .unwrap();
    assert_eq!(auth["payload"]["status"], "success");
    sink.reunite(stream).unwrap()
}

async fn stream_marker(ws: &mut Client, phase: &str) -> u128 {
    let marker = format!("sc02-{phase}");
    // The command echo contains separate arguments. Only PTY output can
    // contain the assembled marker, even when output spans multiple frames.
    let command = format!("printf '%s%s\\n' 'sc02-' '{phase}'\n");
    let input = msg(
        "agent.terminal.input",
        phase,
        json!({
            "session_name": SESSION,
            "data": base64::engine::general_purpose::STANDARD.encode(command),
        }),
    );
    let started = Instant::now();
    tokio::time::timeout(Duration::from_secs(5), async {
        ws.send(WsMessage::Text(input.to_string())).await.unwrap();
        let mut tail = Vec::new();
        while let Some(frame) = ws.next().await {
            let WsMessage::Text(text) = frame.unwrap() else {
                continue;
            };
            let frame: Value = serde_json::from_str(&text).unwrap();
            assert_ne!(
                frame["msg_type"], "error",
                "relay rejected fixture traffic: {frame}"
            );
            assert_ne!(
                frame["payload"]["status"], "error",
                "relay refused fixture traffic: {frame}"
            );
            if frame["msg_type"] != "agent.terminal.output" {
                continue;
            }
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(frame["payload"]["data"].as_str().unwrap())
                .unwrap();
            tail.extend(bytes);
            if tail
                .windows(marker.len())
                .any(|window| window == marker.as_bytes())
            {
                return;
            }
            tail.drain(..tail.len().saturating_sub(marker.len() - 1));
        }
        panic!("relay closed before the streamed marker for {phase}");
    })
    .await
    .unwrap_or_else(|_| panic!("no streamed output during {phase}"));
    started.elapsed().as_millis()
}

fn delivery_report(role: &str, path: &Path) -> Value {
    let logs = std::fs::read_to_string(path).unwrap();
    let entries: Vec<_> = logs
        .lines()
        .filter_map(|line| line.split_once("telemetry delivery counters "))
        .map(|(_, counters)| {
            serde_json::from_str::<Value>(counters).expect("delivery counter record")
        })
        .collect();
    assert_eq!(
        entries.len(),
        1,
        "expected exactly one actual-process delivery record"
    );
    let report = entries.into_iter().next().unwrap();
    let number = |key: &str| {
        report[key]
            .as_u64()
            .expect("delivery counter must be an integer")
    };
    // Two bounded channels; one item may be in the worker's receive-to-account
    // handoff. Each admitted item is capped by the SDK's estimated batch bytes.
    let max_items = 2 * QUEUE_CAPACITY + 1;
    assert!(
        (1..=max_items).contains(&number("queue_high_water")),
        "{role} queue item peak out of bounds: {report}"
    );
    assert!(
        (1..=max_items * MAX_BATCH_BYTES).contains(&number("queue_bytes_high_water")),
        "{role} queue byte peak out of bounds: {report}"
    );
    for key in [
        "exported_batches",
        "dropped_items",
        "timeout_count",
        "connection_failure_count",
    ] {
        assert!(
            number(key) > 0,
            "did not observe {key} in the actual {role}: {report}"
        );
    }
    assert_eq!(report["shutdown"], "completed");
    report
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
    let mut cmd = Command::new("cargo"); // not-tmux: builds nession-agent binary if absent on fresh CI runner
    cmd.args(["build", "--bin", "nession-agent"])
        .current_dir(workspace_root);
    if let Some(target_dir) = server_bin.parent().and_then(|p| p.parent()) {
        cmd.arg("--target-dir").arg(target_dir);
    }
    let status = cmd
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

const TELEMETRY_CONFIG: &str = r#"
[telemetry]
enabled = true
allow_insecure_loopback = true
environment = "test"
export_interval_ms = 200
export_timeout_ms = 120
max_batch_count = 4
max_retries = 0
shutdown_deadline_ms = 500
"#;

fn start_runtime(bin: &Path, config: &Path, home: &Path, log: &Path) -> ChildGuard {
    let output = std::fs::File::create(log).expect("capture fixture process diagnostics");
    ChildGuard(
        Command::new(bin) // not-tmux: spawn an isolated Server or Agent fixture
            .arg(config)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").expect("fixture PATH"))
            .env("HOME", home)
            .env("SHELL", "/bin/sh")
            .env("NESSION_HOME", home)
            .env("NESSION_RUNTIME_DIR", home.join("run"))
            .env("RUST_LOG", "info,nession_common::logging=debug")
            .env("NO_COLOR", "1")
            .stdout(Stdio::from(output.try_clone().unwrap()))
            .stderr(Stdio::from(output))
            .spawn()
            .expect("spawn fixture runtime"),
    )
}

async fn assert_request_progress(ws: &mut Client, wire: &str, expected: &str, phase: &str) -> u128 {
    let started = Instant::now();
    tokio::time::timeout(Duration::from_secs(3), async {
        for seq in 0..10 {
            let id = format!("{phase}-{seq}");
            ws.send(WsMessage::Text(msg(wire, &id, json!({})).to_string()))
                .await
                .unwrap();
            loop {
                let frame = ws.next().await.expect("control socket open").unwrap();
                let WsMessage::Text(text) = frame else {
                    continue;
                };
                let reply: Value = serde_json::from_str(&text).unwrap();
                if reply["id"] == id {
                    assert!(
                        text.contains(expected),
                        "{wire} returned no matching item during {phase}: {reply}"
                    );
                    break;
                }
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("request progress stopped during {phase}"));
    started.elapsed().as_millis()
}

#[tokio::test]
async fn sc02_isolated_server_and_agent_loopback_otlp_and_collector_fault_injection() {
    let server_bin = PathBuf::from(env!("CARGO_BIN_EXE_nession-server"));
    let agent_bin = ensure_agent_binary(&server_bin);
    let otlp_state = Arc::new(OtlpCaptureState::default());
    let (otlp_addr, mut collector) =
        start_collector("127.0.0.1:0".parse().unwrap(), otlp_state.clone());

    let tmp = tempfile::tempdir().expect("private fixture root");
    let free_addr = || {
        std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
    };
    let config = |name: &str, runtime: String| {
        let config_path = tmp.path().join(format!("{name}.toml"));
        std::fs::write(&config_path, format!(
            "{runtime}\n{TELEMETRY_CONFIG}\nendpoint = \"http://{otlp_addr}\"\nauth_bearer_token = \"{COLLECTOR_TOKEN}\"\nqueue_capacity = {QUEUE_CAPACITY}\nmax_batch_bytes = {MAX_BATCH_BYTES}\n",
        )).unwrap();
        config_path
    };

    let server_addr = free_addr();
    let server_home = tmp.path().join("server");
    let agent_home = tmp.path().join("agent");
    std::fs::create_dir(&server_home).unwrap();
    std::fs::create_dir(&agent_home).unwrap();
    let server_config = config(
        "server",
        format!(
            r#"listen_address = "{server_addr}"
tls_cert_path = ""
tls_key_path = ""
auth_token = "{TOKEN}"
db_path = "{}"
"#,
            server_home.join("server.db").display(),
        ),
    );
    let tmux = PrivateTmux(TmuxCommand::new("tmux", tmp.path().join("tmux.sock")));
    let server_log = tmp.path().join("server.log");
    let agent_log = tmp.path().join("agent.log");
    let mut server = start_runtime(&server_bin, &server_config, &server_home, &server_log);
    assert!(wait_for_tcp(server_addr, Duration::from_secs(10)).await);

    let agent_addr = free_addr();
    let agent_config = config(
        "agent",
        format!(
            r#"agent_id = "{AGENT}"
server_url = "ws://{server_addr}/ws"
auth_token = "{TOKEN}"
agent_token = "{AGENT_TOKEN}"
listen_address = "{agent_addr}"
advertise_address = "127.0.0.1"
disable_address_autodetect = true
heartbeat_interval_secs = 1
tmux_socket_path = "{}"
"#,
            tmux.0.socket_path().display(),
        ),
    );
    let mut agent = start_runtime(&agent_bin, &agent_config, &agent_home, &agent_log);
    assert!(wait_for_tcp(agent_addr, Duration::from_secs(10)).await);

    let url = format!("ws://{server_addr}/ws");
    let (mut sink, mut stream) = authenticated_client(&url, "server.auth", TOKEN)
        .await
        .split();
    tokio::time::timeout(Duration::from_secs(15), async {
        for seq in 0.. {
            let list = msg("server.agent.list", &format!("ready-{seq}"), json!({}));
            let reply = send_and_recv(&mut sink, &mut stream, &list).await.unwrap();
            if reply.to_string().contains(AGENT) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("Agent must register with Server");

    let create = msg(
        "server.session.create",
        "create",
        json!({
            "agent_id": AGENT,
            "name": SESSION,
            "working_dir": agent_home,
        }),
    );
    let reply = send_and_recv(&mut sink, &mut stream, &create)
        .await
        .unwrap();
    assert_eq!(
        reply["payload"]["success"], true,
        "fixture session creation failed: {reply}"
    );
    let session_id = format!("{AGENT}:{SESSION}");
    assert_eq!(reply["payload"]["session_id"], session_id);
    wait_for_discovered_session(
        &mut sink,
        &mut stream,
        AGENT,
        &session_id,
        Duration::from_secs(20),
        "actual daemon",
    )
    .await
    .expect("created tmux session must reach Server discovery");
    let mut control = sink.reunite(stream).unwrap();
    let mut agent_queries =
        authenticated_client(&format!("ws://{agent_addr}/ws"), "client.auth", AGENT_TOKEN).await;

    let (mut sink, mut stream) = authenticated_client(&url, "server.auth", TOKEN)
        .await
        .split();
    let attach = msg(
        "server.session.attach",
        "attach",
        json!({
            "session_id": session_id,
            "preferred_mode": "relay",
        }),
    );
    let reply = send_and_recv(&mut sink, &mut stream, &attach)
        .await
        .unwrap();
    assert_eq!(
        reply["payload"]["status"], "success",
        "relay attach failed: {reply}"
    );
    assert_eq!(reply["payload"]["mode"], "relay");
    sink.send(WsMessage::Text(
        msg(
            "server.session.relay.begin",
            "begin",
            json!({"session_id": session_id, "relay_url": format!("ws://{agent_addr}/ws")}),
        )
        .to_string(),
    ))
    .await
    .unwrap();
    let mut relay = sink.reunite(stream).unwrap();

    let baseline_stream_ms = stream_marker(&mut relay, "baseline").await;
    assert_request_progress(
        &mut agent_queries,
        "agent.session.list",
        SESSION,
        "baseline",
    )
    .await;
    wait_for_exports(&otlp_state.metric_services).await;

    otlp_state.stalled.store(true, Ordering::SeqCst);
    wait_for_exports(&otlp_state.slow_services).await;
    let (slow_request_ms, slow_agent_ms) = tokio::join!(
        assert_request_progress(&mut control, "server.agent.list", AGENT, "slow"),
        assert_request_progress(&mut agent_queries, "agent.session.list", SESSION, "slow"),
    );
    let slow_stream_ms = stream_marker(&mut relay, "slow").await;
    otlp_state.metric_services.lock().unwrap().clear();
    otlp_state.stalled.store(false, Ordering::SeqCst);
    wait_for_exports(&otlp_state.metric_services).await;

    collector.stop().await;
    drop(collector);
    assert_eq!(
        tokio::net::TcpStream::connect(otlp_addr)
            .await
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::ConnectionRefused,
        "the configured OTLP address must be unreachable during the second fault"
    );
    let (unreachable_request_ms, unreachable_agent_ms) = tokio::join!(
        assert_request_progress(&mut control, "server.agent.list", AGENT, "unreachable"),
        assert_request_progress(
            &mut agent_queries,
            "agent.session.list",
            SESSION,
            "unreachable"
        ),
    );
    let unreachable_stream_ms = stream_marker(&mut relay, "unreachable").await;
    // Span several export ticks with the address closed, so both workers must
    // attempt delivery. The per-process counters below require each to observe it.
    tokio::time::sleep(Duration::from_secs(1)).await;
    let outage_end_stream_ms = stream_marker(&mut relay, "outage-end").await;

    otlp_state.metric_services.lock().unwrap().clear();
    let (_, _collector) = start_collector(otlp_addr, otlp_state.clone());
    wait_for_exports(&otlp_state.metric_services).await;
    let recovered_stream_ms = stream_marker(&mut relay, "recovered").await;

    {
        let names = otlp_state.metric_names.lock().unwrap();
        assert!(
            names.contains("ws_connection_attempts"),
            "missing WS connection telemetry: {names:?}"
        );
        assert!(
            names.contains("ws_request_duration"),
            "missing WS request telemetry: {names:?}"
        );
    }
    let allowed_keys: BTreeSet<_> = [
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
            "unexpected OTLP metric attribute key {key}"
        );
    }
    {
        let spans = otlp_state.span_contexts.lock().unwrap();
        let logs = otlp_state.log_contexts.lock().unwrap();
        assert!(
            spans.intersection(&logs).next().is_some(),
            "no matching OTLP trace and log"
        );
    }
    for payload in otlp_state.raw_texts.lock().unwrap().iter() {
        for secret in [
            TOKEN,
            COLLECTOR_TOKEN,
            AGENT_TOKEN,
            SESSION,
            "sc02-baseline",
            "sc02-slow",
            "sc02-unreachable",
            "sc02-outage-end",
            "sc02-recovered",
        ] {
            assert!(
                !payload.contains(secret),
                "fixture secret or session identity leaked to OTLP"
            );
        }
    }

    relay.close(None).await.unwrap();
    control.close(None).await.unwrap();
    agent_queries.close(None).await.unwrap();
    agent.terminate().await;
    server.terminate().await;
    let evidence = json!({
        "schema_version": 1,
        "queue_capacity_per_signal": QUEUE_CAPACITY,
        "max_item_estimated_bytes": MAX_BATCH_BYTES,
        "stream_ms": {
            "baseline": baseline_stream_ms, "slow": slow_stream_ms, "unreachable": unreachable_stream_ms,
            "outage_end": outage_end_stream_ms, "recovered": recovered_stream_ms,
        },
        "ten_requests_ms": {
            "slow": { "server": slow_request_ms, "agent": slow_agent_ms },
            "unreachable": { "server": unreachable_request_ms, "agent": unreachable_agent_ms },
        },
        "recovered_roles_after_each_fault": ["nession-server", "nession-agent"],
        "bounded_metric_labels": true,
        "matched_trace_and_span_ids": true,
        "redacted_fixture_values": true,
        "server": delivery_report("Server", &server_log),
        "agent": delivery_report("Agent", &agent_log),
    });
    println!("SC02_RUNTIME_REPORT {evidence}");
}
