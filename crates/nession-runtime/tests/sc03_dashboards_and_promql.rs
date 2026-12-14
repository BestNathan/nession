#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
//! `#4505` SC-03: Executable PromQL verification against an isolated REAL
//! Prometheus v3 instance (`--web.enable-otlp-receiver`), importable Grafana
//! dashboard/provisioning validation, no-data vs zero distinction, and
//! redacted trace/log correlation with SHA-bound JSON report.
//!
//! Zero custom/mock PromQL evaluator: every single versioned dashboard query
//! is executed against real Prometheus `/api/v1/query` over actual OTLP
//! HTTP/protobuf metrics ingested via `/api/v1/otlp/v1/metrics`.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::Router;
use nession_runtime::metrics::{
    self, Direction, Domain, Labels, MetricsIdentity, PeerKind, ReasonKind, ResultKind,
    RuntimeKind, TransportKind,
};
use nession_runtime::telemetry_sink::{
    emit_ws_request_correlated_signal, install_telemetry, ws_runtime_scope_spec,
};
use nession_telemetry::{DeploymentEnvironment, ServiceRole, TelemetryRuntimeConfig};
use opentelemetry_proto::tonic::collector::logs::v1::ExportLogsServiceRequest;
use opentelemetry_proto::tonic::collector::trace::v1::ExportTraceServiceRequest;
use prost::Message as _;
use serde_json::{json, Value};
use tokio::net::TcpListener;

const PINNED_PROMETHEUS_IMAGE: &str = "prom/prometheus:v3.2.1";

// ── Isolated Real Prometheus v3 Lifecycle Guard ─────────────────────────────

enum PrometheusBackend {
    LocalBinary(Child),
    DockerContainer(String),
}

struct IsolatedPrometheus {
    base_url: String,
    backend: PrometheusBackend,
}

impl Drop for IsolatedPrometheus {
    fn drop(&mut self) {
        match &mut self.backend {
            PrometheusBackend::LocalBinary(child) => {
                let _ = child.kill();
                let _ = child.wait();
            }
            PrometheusBackend::DockerContainer(cid) => {
                let _ = Command::new("docker") // not-tmux: cleans up isolated SC-03 Prometheus container
                    .args(["rm", "-f", cid])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
        }
    }
}

fn find_free_loopback_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    listener.local_addr().expect("local addr").port()
}

fn start_isolated_prometheus(port: u16) -> IsolatedPrometheus {
    let base_url = format!("http://127.0.0.1:{port}");

    // 1. Prefer an explicit or PATH-installed `prometheus` binary if present.
    let bin = std::env::var("NESSION_PROMETHEUS_BIN")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            Command::new("which")
                .arg("prometheus")
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
                .filter(|s| !s.is_empty())
        });

    if let Some(prom_bin) = bin {
        let tmp_dir = std::env::temp_dir().join(format!("nession-sc03-prom-{port}"));
        let _ = std::fs::create_dir_all(&tmp_dir);
        let cfg_path = tmp_dir.join("prometheus.yml");
        std::fs::write(
            &cfg_path,
            "global:\n  scrape_interval: 15s\nscrape_configs: []\n",
        )
        .expect("write prometheus.yml");
        let child = Command::new(&prom_bin) // not-tmux: spawns isolated real Prometheus binary for SC-03
            .args([
                &format!("--config.file={}", cfg_path.display()),
                "--web.enable-otlp-receiver",
                &format!("--web.listen-address=127.0.0.1:{port}"),
                &format!("--storage.tsdb.path={}", tmp_dir.join("tsdb").display()),
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn local prometheus binary");
        return IsolatedPrometheus {
            base_url,
            backend: PrometheusBackend::LocalBinary(child),
        };
    }

    // 2. Otherwise start an ephemeral pinned Docker container bound strictly to 127.0.0.1.
    let output = Command::new("docker") // not-tmux: starts isolated loopback Prometheus v3 container for SC-03
        .args([
            "run",
            "-d",
            "--rm",
            "-p",
            &format!("127.0.0.1:{port}:9090"),
            PINNED_PROMETHEUS_IMAGE,
            "--config.file=/etc/prometheus/prometheus.yml",
            "--web.enable-otlp-receiver",
            "--web.listen-address=0.0.0.0:9090",
            "--storage.tsdb.path=/tmp/prom-tsdb",
        ])
        .output()
        .expect(
            "SC-03 requires an isolated real Prometheus binary (NESSION_PROMETHEUS_BIN/PATH) \
             or Docker daemon to run prom/prometheus:v3.2.1; neither is available",
        );
    assert!(
        output.status.success(),
        "failed to start isolated Prometheus container ({PINNED_PROMETHEUS_IMAGE}): {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let cid = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    assert!(!cid.is_empty(), "docker run did not return a container id");
    IsolatedPrometheus {
        base_url,
        backend: PrometheusBackend::DockerContainer(cid),
    }
}

async fn wait_prometheus_ready(client: &reqwest::Client, base_url: &str, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    let url = format!("{base_url}/-/ready");
    while Instant::now() < deadline {
        if let Ok(resp) = client.get(&url).send().await {
            if resp.status().is_success() {
                return;
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("isolated Prometheus at {base_url} did not become ready within {timeout:?}");
}

// ── Loopback OTLP Tee (Metrics -> Real Prometheus, Traces/Logs -> Capture) ─

struct OtlpTeeState {
    http: reqwest::Client,
    prom_otlp_metrics_url: String,
    forwarded_metric_batches: AtomicU64,
    spans: Mutex<Vec<(String, String, String)>>, // (trace_id, span_id, name)
    logs: Mutex<Vec<(String, String, String)>>,  // (trace_id, span_id, event_name)
    raw_payloads: Mutex<Vec<String>>,
}

async fn handle_metrics_forward(
    State(state): State<Arc<OtlpTeeState>>,
    headers: HeaderMap,
    body: Bytes,
) -> StatusCode {
    let content_type = headers
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/x-protobuf");
    match state
        .http
        .post(&state.prom_otlp_metrics_url)
        .header("content-type", content_type)
        .body(body)
        .send()
        .await
    {
        Ok(resp) if resp.status().is_success() => {
            state
                .forwarded_metric_batches
                .fetch_add(1, Ordering::SeqCst);
            StatusCode::OK
        }
        Ok(resp) => {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            eprintln!("Prometheus OTLP ingest error {status}: {text}");
            StatusCode::BAD_GATEWAY
        }
        Err(err) => {
            eprintln!("Prometheus OTLP forward transport error: {err}");
            StatusCode::BAD_GATEWAY
        }
    }
}

async fn handle_traces(State(state): State<Arc<OtlpTeeState>>, body: Bytes) -> StatusCode {
    if let Ok(req) = ExportTraceServiceRequest::decode(body.as_ref()) {
        for rs in &req.resource_spans {
            for ss in &rs.scope_spans {
                for span in &ss.spans {
                    state.spans.lock().unwrap().push((
                        hex_bytes(&span.trace_id),
                        hex_bytes(&span.span_id),
                        span.name.clone(),
                    ));
                }
            }
        }
        state.raw_payloads.lock().unwrap().push(format!("{req:?}"));
    }
    StatusCode::OK
}

async fn handle_logs(State(state): State<Arc<OtlpTeeState>>, body: Bytes) -> StatusCode {
    if let Ok(req) = ExportLogsServiceRequest::decode(body.as_ref()) {
        for rl in &req.resource_logs {
            for sl in &rl.scope_logs {
                for lr in &sl.log_records {
                    state.logs.lock().unwrap().push((
                        hex_bytes(&lr.trace_id),
                        hex_bytes(&lr.span_id),
                        lr.event_name.clone(),
                    ));
                }
            }
        }
        state.raw_payloads.lock().unwrap().push(format!("{req:?}"));
    }
    StatusCode::OK
}

fn hex_bytes(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Canonical OTel -> Prometheus v3 (`UnderscoreEscapingWithSuffixes`) PromQL
/// expression derived from the canonical `ws-runtime-dashboards.json` panel
/// descriptor and `METRIC_CATALOG` unit.
fn expected_promql(panel: &Value) -> String {
    let metric = panel["metric"].as_str().expect("panel.metric");
    let kind = panel["kind"].as_str().expect("panel.kind");
    let aggregation = panel["aggregation"].as_str().expect("panel.aggregation");
    let unit_suffix = match metrics::metric_def(metric).map(|d| d.unit) {
        Some(metrics::UnitKind::Byte) => "_bytes",
        Some(metrics::UnitKind::Millisecond) => "_milliseconds",
        Some(metrics::UnitKind::Second) => "_seconds",
        _ => "",
    };
    let selector = match panel.get("labels").and_then(Value::as_object) {
        Some(map) if !map.is_empty() => {
            let parts: Vec<String> = map
                .iter()
                .map(|(k, v)| format!("{k}=\"{}\"", v.as_str().unwrap_or("")))
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        _ => String::new(),
    };
    match (kind, aggregation) {
        ("gauge", "sum") => format!("sum({metric}{unit_suffix}{selector})"),
        ("gauge", "max") => format!("max({metric}{unit_suffix}{selector})"),
        ("counter", "rate") => format!("sum(rate({metric}{unit_suffix}_total{selector}[5m]))"),
        ("histogram", "histogram_quantile") => format!(
            "histogram_quantile(0.95, sum by (le) (rate({metric}{unit_suffix}_bucket{selector}[5m])))"
        ),
        other => panic!("unexpected (kind, aggregation): {other:?}"),
    }
}

#[derive(Debug, Clone, PartialEq)]
enum PromQueryOutcome {
    NoData,
    Value(f64),
}

async fn query_real_prometheus(
    client: &reqwest::Client,
    base_url: &str,
    expr: &str,
) -> PromQueryOutcome {
    let resp = client
        .get(format!("{base_url}/api/v1/query"))
        .query(&[("query", expr)])
        .send()
        .await
        .unwrap_or_else(|e| panic!("HTTP query to real Prometheus failed for `{expr}`: {e}"));
    let status = resp.status();
    let json: Value = resp
        .json()
        .await
        .unwrap_or_else(|e| panic!("invalid JSON from Prometheus for `{expr}`: {e}"));
    assert!(
        status.is_success() && json["status"].as_str() == Some("success"),
        "real Prometheus rejected PromQL `{expr}` (status={status}): {json}"
    );
    let results = json["data"]["result"]
        .as_array()
        .expect("Prometheus data.result array");
    if results.is_empty() {
        return PromQueryOutcome::NoData;
    }
    let val_str = results[0]["value"][1]
        .as_str()
        .expect("Prometheus sample value string");
    let val: f64 = val_str
        .parse()
        .unwrap_or_else(|e| panic!("non-numeric Prometheus value `{val_str}` for `{expr}`: {e}"));
    PromQueryOutcome::Value(val)
}

#[tokio::test]
async fn sc03_executable_promql_grafana_provisioning_and_trace_log_correlation() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let descriptor_path = manifest_dir.join("assets/ws-runtime-dashboards.json");
    let provisioning_path =
        manifest_dir.join("assets/grafana/provisioning/dashboards/nession-dashboards.yaml");
    let grafana_dir = manifest_dir.join("assets/grafana/dashboards");

    // 1. Validate Grafana provisioning YAML.
    let provisioning_yaml =
        std::fs::read_to_string(&provisioning_path).expect("read Grafana provisioning YAML");
    assert!(provisioning_yaml.contains("apiVersion: 1"));
    assert!(provisioning_yaml.contains("name: nession-ws-runtime"));
    assert!(provisioning_yaml.contains("type: file"));

    // 2. Start isolated REAL Prometheus v3 with native OTLP receiver enabled.
    let prom_port = find_free_loopback_port();
    let prom = start_isolated_prometheus(prom_port);
    let http = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .expect("reqwest client");
    wait_prometheus_ready(&http, &prom.base_url, Duration::from_secs(20)).await;

    let buildinfo: Value = http
        .get(format!("{}/api/v1/status/buildinfo", prom.base_url))
        .send()
        .await
        .expect("query Prometheus buildinfo")
        .json()
        .await
        .expect("parse Prometheus buildinfo");
    let prom_version = buildinfo["data"]["version"]
        .as_str()
        .unwrap_or("unknown")
        .to_owned();

    // 3. Start loopback OTLP tee forwarding raw OTLP metrics straight to real Prometheus
    //    and capturing spans/logs for redacted trace/log correlation proof.
    let tee_state = Arc::new(OtlpTeeState {
        http: http.clone(),
        prom_otlp_metrics_url: format!("{}/api/v1/otlp/v1/metrics", prom.base_url),
        forwarded_metric_batches: AtomicU64::new(0),
        spans: Mutex::new(Vec::new()),
        logs: Mutex::new(Vec::new()),
        raw_payloads: Mutex::new(Vec::new()),
    });
    let app = Router::new()
        .route("/v1/metrics", post(handle_metrics_forward))
        .route("/v1/traces", post(handle_traces))
        .route("/v1/logs", post(handle_logs))
        .with_state(Arc::clone(&tee_state));
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind OTLP tee");
    let tee_addr: SocketAddr = listener.local_addr().expect("tee addr");
    let tee_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    // 4. Build process Telemetry handle pushing real OTLP HTTP/protobuf to the tee.
    let cfg = TelemetryRuntimeConfig {
        enabled: true,
        endpoint: Some(format!("http://{tee_addr}")),
        allow_insecure_loopback: true,
        environment: DeploymentEnvironment::Test,
        local_snapshot: true,
        export_interval_ms: Some(400),
        export_timeout_ms: Some(2_000),
        shutdown_deadline_ms: Some(3_000),
        ..Default::default()
    };
    let telemetry = cfg
        .build(
            ServiceRole::Server,
            env!("CARGO_PKG_VERSION"),
            Some("sc03-real-prom-node".to_owned()),
            vec![ws_runtime_scope_spec()],
        )
        .expect("build Telemetry");
    let _sink_guard = install_telemetry(&telemetry)
        .expect("install WS telemetry sink")
        .expect("sink installed");

    let id = MetricsIdentity::new(RuntimeKind::Server, PeerKind::Browser, TransportKind::Plain);
    let record_sample_batch = |round: u64| {
        metrics::gauge("ws_connection_active", Labels::new().identity(id), 3.0);
        metrics::counter(
            "ws_connection_attempts",
            Labels::new().identity(id).domain(Domain::Lifecycle),
        );
        metrics::counter(
            "ws_connection_closed",
            Labels::new()
                .identity(id)
                .domain(Domain::Lifecycle)
                .reason(ReasonKind::LocalClose),
        );
        metrics::counter(
            "ws_exporter_dropped",
            Labels::new().domain(Domain::Lifecycle),
        );
        metrics::counter(
            "ws_admission_accepted",
            Labels::new().identity(id).domain(Domain::Request),
        );
        metrics::counter(
            "ws_admission_refused",
            Labels::new()
                .identity(id)
                .domain(Domain::Request)
                .reason(ReasonKind::Capacity),
        );
        metrics::counter(
            "ws_admission_waited",
            Labels::new().identity(id).domain(Domain::Request),
        );
        for ms in [5.0, 12.0, 25.0, 40.0, 80.0] {
            metrics::record(
                "ws_request_duration",
                Labels::new()
                    .identity(id)
                    .domain(Domain::Request)
                    .result(ResultKind::Completed),
                ms + (round as f64),
            );
        }
        metrics::gauge(
            "ws_task_active",
            Labels::new()
                .runtime(RuntimeKind::Server)
                .domain(Domain::Request),
            2.0,
        );
        metrics::gauge(
            "ws_task_retained",
            Labels::new()
                .runtime(RuntimeKind::Server)
                .domain(Domain::Request),
            4.0,
        );
        // Intentionally DO NOT emit `ws_task_panicked` so real Prometheus proves NoData != Zero.
        metrics::counter(
            "ws_pending_outcome",
            Labels::new()
                .runtime(RuntimeKind::Server)
                .domain(Domain::Control)
                .result(ResultKind::Completed),
        );
        metrics::gauge("ws_outbound_queued", Labels::new().identity(id), 1024.0);
        metrics::counter("ws_outbound_accepted", Labels::new().identity(id));
        metrics::counter(
            "ws_outbound_refused",
            Labels::new().identity(id).reason(ReasonKind::Capacity),
        );
        metrics::record("ws_outbound_too_large", Labels::new().identity(id), 65536.0);
        metrics::counter("ws_outbound_write_timeout", Labels::new().identity(id));
        metrics::gauge("ws_stream_credit_lag", Labels::new().identity(id), 256.0);
        // Intentionally record measured ZERO for `ws_stream_progress_lag` so real Prometheus proves Zero != NoData.
        metrics::gauge("ws_stream_progress_lag", Labels::new().identity(id), 0.0);
        metrics::counter(
            "ws_stream_gap",
            Labels::new().identity(id).direction(Direction::Inbound),
        );
        metrics::counter(
            "ws_stream_gap",
            Labels::new().identity(id).direction(Direction::Outbound),
        );
        metrics::counter("ws_stream_replay", Labels::new().identity(id));
        metrics::counter("ws_stream_coalesced", Labels::new().identity(id));
        metrics::counter(
            "ws_task_reaped",
            Labels::new()
                .runtime(RuntimeKind::Server)
                .domain(Domain::Request),
        );
    };

    // Emit two rounds separated in wall time so real Prometheus TSDB has >= 2
    // samples per counter/histogram series to evaluate `rate(...[5m])`.
    record_sample_batch(0);
    let first_batch_deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < first_batch_deadline
        && tee_state.forwarded_metric_batches.load(Ordering::SeqCst) == 0
    {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        tee_state.forwarded_metric_batches.load(Ordering::SeqCst) >= 1,
        "first OTLP metric batch was not ingested by real Prometheus"
    );

    tokio::time::sleep(Duration::from_millis(1_200)).await;
    record_sample_batch(1);

    let (emitted_trace_id, emitted_span_id) = emit_ws_request_correlated_signal(
        &telemetry,
        RuntimeKind::Server,
        Domain::Request,
        ResultKind::Completed,
        18.5,
    )
    .expect("correlated signal emitted");

    // Flush final batch into real Prometheus + trace/log capture.
    let _ = telemetry.shutdown(Duration::from_secs(3)).await;
    let second_batch_deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < second_batch_deadline
        && tee_state.forwarded_metric_batches.load(Ordering::SeqCst) < 2
    {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        tee_state.forwarded_metric_batches.load(Ordering::SeqCst) >= 2,
        "expected >= 2 OTLP metric batches ingested by real Prometheus, got {}",
        tee_state.forwarded_metric_batches.load(Ordering::SeqCst)
    );

    // 5. Validate all 4 Grafana dashboard JSONs against ws-runtime-dashboards.json
    //    and execute ALL 27 PromQL queries against REAL Prometheus `/api/v1/query`.
    let descriptor: Value =
        serde_json::from_str(&std::fs::read_to_string(&descriptor_path).expect("read descriptor"))
            .expect("parse descriptor");
    let dashboards = descriptor["dashboards"]
        .as_array()
        .expect("dashboards array");
    let mut query_results = Vec::new();
    let mut saw_no_data_panics = false;
    let mut saw_measured_zero_progress_lag = false;
    let mut saw_p95_duration = false;

    for dash in dashboards {
        let dash_id = dash["id"].as_str().expect("dash.id");
        let grafana_file = grafana_dir.join(format!("nession-ws-{dash_id}.json"));
        let grafana: Value =
            serde_json::from_str(&std::fs::read_to_string(&grafana_file).unwrap_or_else(|e| {
                panic!("missing Grafana dashboard {}: {e}", grafana_file.display())
            }))
            .expect("parse Grafana dashboard JSON");

        assert!(grafana["schemaVersion"].as_u64().unwrap_or(0) >= 36);
        assert_eq!(
            grafana["uid"].as_str(),
            Some(format!("nession-ws-{dash_id}").as_str())
        );

        let desc_panels = dash["panels"].as_array().expect("desc panels");
        let graf_panels = grafana["panels"].as_array().expect("grafana panels");
        assert_eq!(
            desc_panels.len(),
            graf_panels.len(),
            "panel count mismatch for dashboard {dash_id}"
        );

        for (dp, gp) in desc_panels.iter().zip(graf_panels.iter()) {
            assert_eq!(gp["title"], dp["title"]);
            assert_eq!(
                gp["fieldConfig"]["defaults"]["noValue"].as_str(),
                Some("No data"),
                "panel must explicitly distinguish no-data from zero"
            );
            let expr = gp["targets"][0]["expr"].as_str().expect("target expr");
            let expected = expected_promql(dp);
            assert_eq!(
                expr, expected,
                "PromQL drift on {dash_id}/{}: got {expr}, expected {expected}",
                dp["id"]
            );
            let unit = gp["fieldConfig"]["defaults"]["unit"]
                .as_str()
                .expect("panel unit");

            let result = query_real_prometheus(&http, &prom.base_url, expr).await;
            let metric_name = dp["metric"].as_str().unwrap_or("");
            match (metric_name, &result) {
                ("ws_task_panicked", PromQueryOutcome::NoData) => {
                    saw_no_data_panics = true;
                }
                ("ws_task_panicked", PromQueryOutcome::Value(v)) => {
                    panic!(
                        "unemitted ws_task_panicked must return NoData on real Prometheus, got {v}"
                    );
                }
                ("ws_stream_progress_lag", PromQueryOutcome::Value(v)) => {
                    assert!(
                        v.abs() < 1e-9,
                        "expected measured zero from Prometheus, got {v}"
                    );
                    saw_measured_zero_progress_lag = true;
                }
                ("ws_request_duration", PromQueryOutcome::Value(v)) => {
                    assert!(
                        *v > 0.0 && v.is_finite(),
                        "invalid real Prometheus p95 duration: {v}"
                    );
                    assert_eq!(unit, "ms");
                    saw_p95_duration = true;
                }
                (_, PromQueryOutcome::Value(v)) => {
                    assert!(
                        *v >= 0.0 && v.is_finite(),
                        "unexpected non-finite/negative Prometheus value {v} for {expr}"
                    );
                }
                (_, PromQueryOutcome::NoData) => {
                    panic!("populated metric {metric_name} returned NoData from real Prometheus for `{expr}`");
                }
            }

            query_results.push(json!({
                "dashboard": dash_id,
                "panel_id": dp["id"],
                "metric": metric_name,
                "unit": unit,
                "promql": expr,
                "status": match result {
                    PromQueryOutcome::NoData => "no_data",
                    PromQueryOutcome::Value(v) if v.abs() < 1e-9 => "zero",
                    PromQueryOutcome::Value(_) => "value",
                },
                "value": match result {
                    PromQueryOutcome::NoData => Value::Null,
                    PromQueryOutcome::Value(v) => json!(v),
                },
            }));
        }
    }

    assert!(saw_no_data_panics, "must verify NoData on unemitted series");
    assert!(
        saw_measured_zero_progress_lag,
        "must verify measured Zero distinct from NoData"
    );
    assert!(saw_p95_duration, "must verify p95 histogram_quantile in ms");

    // Negative PromQL syntax check directly against REAL Prometheus `/api/v1/query`.
    let bad_resp = http
        .get(format!("{}/api/v1/query", prom.base_url))
        .query(&[("query", "sum(rate(ws_connection_attempts_total))")])
        .send()
        .await
        .expect("bad PromQL request");
    assert_eq!(
        bad_resp.status(),
        reqwest::StatusCode::BAD_REQUEST,
        "real Prometheus must reject invalid PromQL syntax with HTTP 400"
    );

    // 6. Verify trace/log correlation on loopback OTLP tee.
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if !tee_state.spans.lock().unwrap().is_empty() && !tee_state.logs.lock().unwrap().is_empty()
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let spans = tee_state.spans.lock().unwrap().clone();
    let logs = tee_state.logs.lock().unwrap().clone();
    assert!(
        spans.iter().any(|(tid, sid, name)| tid == &emitted_trace_id
            && sid == &emitted_span_id
            && name == "ws.request.completed"),
        "expected OTLP span with trace_id={emitted_trace_id}, span_id={emitted_span_id}, got {spans:?}"
    );
    assert!(
        logs.iter().any(|(tid, sid, ev)| tid == &emitted_trace_id
            && sid == &emitted_span_id
            && ev == "ws.request.completed"),
        "expected OTLP log correlated with trace_id={emitted_trace_id}, span_id={emitted_span_id}, got {logs:?}"
    );

    // 7. Emit SHA-bound JSON report with real Prometheus engine metadata.
    // Quality checks out the exact PR head, while GITHUB_SHA on a PR is the
    // synthetic merge commit. Use the source that Quality actually checked out.
    let source_sha = std::env::var("QUALITY_HEAD_SHA")
        .or_else(|_| std::env::var("CI_COMMIT_SHA"))
        .or_else(|_| std::env::var("NESSION_SOURCE_SHA"))
        .ok()
        .or_else(|| {
            let output = Command::new("git") // not-tmux: reads the tested checkout identity
                .args(["rev-parse", "--verify", "HEAD"])
                .current_dir(&manifest_dir)
                .output()
                .ok()?;
            output
                .status
                .success()
                .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        })
        .unwrap_or_else(|| "local".to_owned());
    let report = json!({
        "schema_version": 1,
        "issue": 4505,
        "criterion": "SC-03",
        "source_sha": source_sha,
        "prometheus_engine": {
            "kind": "real_prometheus_v3_otlp",
            "image": PINNED_PROMETHEUS_IMAGE,
            "version": prom_version,
            "otlp_batches_ingested": tee_state.forwarded_metric_batches.load(Ordering::SeqCst),
        },
        "grafana_provisioning_valid": true,
        "dashboards_validated": dashboards.len(),
        "panels_executed": query_results.len(),
        "no_data_vs_zero_verified": {
            "no_data_metric": "ws_task_panicked",
            "measured_zero_metric": "ws_stream_progress_lag",
        },
        "trace_log_correlation": {
            "trace_id": emitted_trace_id,
            "span_id": emitted_span_id,
            "event_name": "ws.request.completed",
            "matched": true,
        },
        "queries": query_results,
    });
    let report_path = std::env::var("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| manifest_dir.join("../../target"))
        .join("telemetry-sc03-dashboard-report.json");
    if let Some(parent) = report_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let report_json = serde_json::to_string_pretty(&report).expect("pretty report");
    std::fs::write(&report_path, &report_json).expect("write SC-03 report");

    // The integration Gate captures stdout and target/ is not uploaded. Keep
    // the query results readable on the same exact-head Quality run.
    if let Some(path) = std::env::var_os("GITHUB_STEP_SUMMARY") {
        use std::io::Write;
        assert!(
            source_sha.len() == 40 && source_sha.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "SC-03 Quality report needs an exact source SHA"
        );
        let mut summary = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .expect("open SC-03 Quality summary");
        writeln!(
            summary,
            "### #4505 SC-03 Prometheus dashboard report\n\n```json\n{report_json}\n```"
        )
        .expect("publish SC-03 Quality summary");
    }
    println!(
        "SC03_DASHBOARD_REPORT {}",
        serde_json::to_string(&report).expect("compact report")
    );

    tee_task.abort();
}
