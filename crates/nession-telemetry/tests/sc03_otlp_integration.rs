//! SC-03 isolated loopback OTLP integration tests:
//! - Disposable loopback axum OTLP HTTP/protobuf receivers (`/v1/metrics`,
//!   `/v1/logs`, `/v1/traces`) with no external credentials or workload startup
//! - Two independent scopes routed to two independent destinations
//! - Verifies native Counter/Gauge/Histogram, structured LogRecord, and Span
//!   timestamps, units, monotonicity, histogram bounds, resource identity,
//!   scope identity, and static ClassSet scope attribute
//! - Verifies repeated local snapshots do NOT reset or consume cumulative export
//! - Verifies no-data (`SnapshotQuality::NoData`) is distinguished from measured 0
//! - Verifies faulting one receiver does not block the other
//! - Verifies transient retry recovery and honest `partial_success` reporting.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::Router;
use nession_telemetry::{
    AnyValue, AuthMaterial, ClassPolicy, ClassSet, DeploymentEnvironment, DestinationConfig,
    DestinationId, DestinationLimits, FailureClass, KeyValue, LogRecord as _, Logger as _,
    OtlpHttpConfig, ResourceConfig, ScopeSpec, SdkLimits, SecretString, ServiceRole, Severity,
    ShutdownDisposition, SignalSet, SnapshotMetricData, SnapshotQuality, Span as _,
    TelemetryBuilder, TelemetryClass, TelemetryConfig, Tracer as _, SCOPE_CLASSES_ATTRIBUTE,
};
use opentelemetry_proto::tonic::collector::logs::v1::ExportLogsServiceRequest;
use opentelemetry_proto::tonic::collector::metrics::v1::{
    ExportMetricsPartialSuccess, ExportMetricsServiceRequest, ExportMetricsServiceResponse,
};
use opentelemetry_proto::tonic::collector::trace::v1::ExportTraceServiceRequest;
use opentelemetry_proto::tonic::common::v1::any_value::Value as ProtoAnyValue;
use opentelemetry_proto::tonic::common::v1::KeyValue as ProtoKeyValue;
use prost::Message as _;
use tokio::net::TcpListener;

fn proto_attribute<'a>(attrs: &'a [ProtoKeyValue], key: &str) -> Option<&'a ProtoAnyValue> {
    attrs
        .iter()
        .find(|kv| kv.key == key)
        .and_then(|kv| kv.value.as_ref())
        .and_then(|value| value.value.as_ref())
}

fn proto_string<'a>(attrs: &'a [ProtoKeyValue], key: &str) -> Option<&'a str> {
    match proto_attribute(attrs, key) {
        Some(ProtoAnyValue::StringValue(value)) => Some(value.as_str()),
        _ => None,
    }
}

fn assert_scope_identity(
    scope: &opentelemetry_proto::tonic::common::v1::InstrumentationScope,
    expected_name: &str,
) {
    assert_eq!(scope.name, expected_name);
    assert_eq!(
        proto_string(&scope.attributes, SCOPE_CLASSES_ATTRIBUTE),
        Some("runtime"),
        "static ClassSet must survive on the OTLP scope"
    );
}

fn assert_resource_identity(resource: Option<&opentelemetry_proto::tonic::resource::v1::Resource>) {
    let Some(resource) = resource else {
        panic!("every OTLP pipeline carries the process Resource");
    };
    assert_eq!(
        proto_string(&resource.attributes, "service.namespace"),
        Some("nession")
    );
    assert_eq!(
        proto_string(&resource.attributes, "service.name"),
        Some("nession-agent")
    );
    assert_eq!(
        proto_string(&resource.attributes, "service.instance.id"),
        Some("agent-gen-42")
    );
    assert_eq!(
        proto_string(&resource.attributes, "deployment.environment.name"),
        Some("test")
    );
}

#[derive(Clone)]
enum ReceiverMode {
    Healthy,
    AlwaysFail503,
    FailFirstThenSucceed(Arc<AtomicUsize>),
    PartialSuccess { rejected: i64 },
}

#[derive(Clone)]
struct ReceiverState {
    mode: ReceiverMode,
    metrics: Arc<Mutex<Vec<ExportMetricsServiceRequest>>>,
    logs: Arc<Mutex<Vec<ExportLogsServiceRequest>>>,
    traces: Arc<Mutex<Vec<ExportTraceServiceRequest>>>,
    auth_headers: Arc<Mutex<Vec<Option<String>>>>,
}

impl ReceiverState {
    fn new(mode: ReceiverMode) -> Self {
        Self {
            mode,
            metrics: Arc::new(Mutex::new(Vec::new())),
            logs: Arc::new(Mutex::new(Vec::new())),
            traces: Arc::new(Mutex::new(Vec::new())),
            auth_headers: Arc::new(Mutex::new(Vec::new())),
        }
    }
}

async fn handle_metrics(
    State(state): State<ReceiverState>,
    headers: HeaderMap,
    body: Bytes,
) -> (StatusCode, Vec<u8>) {
    if let Ok(mut guard) = state.auth_headers.lock() {
        guard.push(
            headers
                .get("authorization")
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned),
        );
    }
    match &state.mode {
        ReceiverMode::AlwaysFail503 => return (StatusCode::SERVICE_UNAVAILABLE, Vec::new()),
        ReceiverMode::FailFirstThenSucceed(counter) => {
            if counter.fetch_add(1, Ordering::SeqCst) == 0 {
                return (StatusCode::SERVICE_UNAVAILABLE, Vec::new());
            }
        }
        ReceiverMode::Healthy | ReceiverMode::PartialSuccess { .. } => {}
    }

    if let Ok(req) = ExportMetricsServiceRequest::decode(body.as_ref()) {
        if let Ok(mut guard) = state.metrics.lock() {
            guard.push(req);
        }
    } else {
        return (StatusCode::BAD_REQUEST, Vec::new());
    }

    let resp = match &state.mode {
        ReceiverMode::PartialSuccess { rejected } => ExportMetricsServiceResponse {
            partial_success: Some(ExportMetricsPartialSuccess {
                rejected_data_points: *rejected,
                error_message: "synthetic partial rejection".to_owned(),
            }),
        },
        _ => ExportMetricsServiceResponse::default(),
    };
    (StatusCode::OK, resp.encode_to_vec())
}

async fn handle_logs(State(state): State<ReceiverState>, body: Bytes) -> StatusCode {
    if matches!(state.mode, ReceiverMode::AlwaysFail503) {
        return StatusCode::SERVICE_UNAVAILABLE;
    }
    if let Ok(req) = ExportLogsServiceRequest::decode(body.as_ref()) {
        if let Ok(mut guard) = state.logs.lock() {
            guard.push(req);
        }
        StatusCode::OK
    } else {
        StatusCode::BAD_REQUEST
    }
}

async fn handle_traces(State(state): State<ReceiverState>, body: Bytes) -> StatusCode {
    if matches!(state.mode, ReceiverMode::AlwaysFail503) {
        return StatusCode::SERVICE_UNAVAILABLE;
    }
    if let Ok(req) = ExportTraceServiceRequest::decode(body.as_ref()) {
        if let Ok(mut guard) = state.traces.lock() {
            guard.push(req);
        }
        StatusCode::OK
    } else {
        StatusCode::BAD_REQUEST
    }
}

async fn spawn_receiver(
    mode: ReceiverMode,
) -> (String, ReceiverState, tokio::task::JoinHandle<()>) {
    let state = ReceiverState::new(mode);
    let app = Router::new()
        .route("/v1/metrics", post(handle_metrics))
        .route("/v1/logs", post(handle_logs))
        .route("/v1/traces", post(handle_traces))
        .with_state(state.clone());

    let listener = match TcpListener::bind("127.0.0.1:0").await {
        Ok(l) => l,
        Err(err) => panic!("bind loopback receiver: {err}"),
    };
    let addr: SocketAddr = match listener.local_addr() {
        Ok(a) => a,
        Err(err) => panic!("local_addr: {err}"),
    };
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), state, handle)
}

fn dest_id(raw: &str) -> DestinationId {
    match DestinationId::parse(raw) {
        Ok(id) => id,
        Err(err) => panic!("dest id '{raw}': {err}"),
    }
}

#[tokio::test]
async fn sc03_two_scopes_two_receivers_snapshot_independence_and_fault_isolation() {
    let (url_a, state_a, srv_a) = spawn_receiver(ReceiverMode::Healthy).await;
    let (url_b, state_b, srv_b) = spawn_receiver(ReceiverMode::AlwaysFail503).await;

    let dest_a = dest_id("otlp-healthy");
    let dest_b = dest_id("otlp-faulty");

    let fast_limits = DestinationLimits {
        export_timeout: Duration::from_secs(2),
        max_retries: 1,
        retry_initial_backoff: Duration::from_millis(20),
        retry_max_backoff: Duration::from_millis(40),
        max_retry_age: Duration::from_millis(200),
        ..DestinationLimits::default()
    };

    let config = TelemetryConfig::disabled()
        .with_enabled(true)
        .with_limits(SdkLimits {
            snapshot_min_interval: Duration::ZERO,
            ..SdkLimits::default()
        })
        .with_destination(DestinationConfig::otlp_http(
            dest_a.clone(),
            OtlpHttpConfig::new(url_a)
                .with_allow_insecure_loopback(true)
                .with_auth(AuthMaterial::BearerToken(SecretString::new(
                    "test-token-alpha",
                )))
                .with_limits(fast_limits.clone()),
        ))
        .with_destination(DestinationConfig::otlp_http(
            dest_b.clone(),
            OtlpHttpConfig::new(url_b)
                .with_allow_insecure_loopback(true)
                .with_limits(fast_limits),
        ))
        .with_policy(
            TelemetryClass::runtime(),
            ClassPolicy::new("live")
                .with_local_snapshot(true)
                .with_interval(Duration::from_secs(30))
                .with_destinations([dest_a.clone()]),
        )
        .with_policy(
            TelemetryClass::business(),
            ClassPolicy::new("usage")
                .with_local_snapshot(false)
                .with_interval(Duration::from_secs(30))
                .with_destinations([dest_b.clone()]),
        );

    let ws_scope = ScopeSpec::new(
        "nession.ws.runtime",
        "1.0.0",
        ClassSet::single(TelemetryClass::runtime()),
        SignalSet::ALL,
    );
    let git_scope = ScopeSpec::new(
        "nession.git.capability",
        "1.0.0",
        ClassSet::single(TelemetryClass::business()),
        SignalSet::ALL,
    );

    let sdk = match TelemetryBuilder::new(
        ResourceConfig::new(ServiceRole::Agent, "1.4.6", DeploymentEnvironment::Test)
            .with_instance_id("agent-gen-42")
            .with_node_id("node-west-1"),
        config,
    )
    .with_scope(ws_scope)
    .with_scope(git_scope)
    .build()
    {
        Ok(s) => s,
        Err(err) => panic!("build telemetry sdk: {err}"),
    };

    // 1. Before any measurement: snapshot must report NoData (distinct from 0).
    let empty_snap = sdk.snapshot();
    assert_eq!(empty_snap.quality, SnapshotQuality::NoData);
    assert!(empty_snap.metrics.is_empty());

    // 2. Emit native Counter, Gauge (including real 0!), Histogram, Log, Span on runtime scope.
    let ws_meter = match sdk.meter("nession.ws.runtime") {
        Ok(m) => m,
        Err(err) => panic!("ws meter: {err}"),
    };
    let counter = ws_meter
        .u64_counter("ws_connection_attempts")
        .with_unit("1")
        .build();
    let gauge = ws_meter
        .u64_gauge("ws_connection_active")
        .with_unit("1")
        .build();
    let hist = ws_meter
        .f64_histogram("ws_request_duration")
        .with_unit("ms")
        .build();

    counter.add(7, &[KeyValue::new("runtime", "agent_central")]);
    gauge.record(0, &[KeyValue::new("runtime", "agent_central")]);
    hist.record(12.5, &[KeyValue::new("domain", "request")]);

    let ws_logger = match sdk.logger("nession.ws.runtime") {
        Ok(l) => l,
        Err(err) => panic!("ws logger: {err}"),
    };
    let mut rec = ws_logger.create_log_record();
    rec.set_timestamp(SystemTime::now());
    rec.set_severity_number(Severity::Info);
    rec.set_body(AnyValue::from("ws-connected"));
    rec.add_attribute("domain", "lifecycle");
    ws_logger.emit(rec);

    let ws_tracer = match sdk.tracer("nession.ws.runtime") {
        Ok(t) => t,
        Err(err) => panic!("ws tracer: {err}"),
    };
    let mut span = ws_tracer.start("ws.handshake");
    span.set_attribute(KeyValue::new("transport", "tls"));
    span.end();

    // Emit on business scope (routed to faulty receiver B).
    let git_meter = match sdk.meter("nession.git.capability") {
        Ok(m) => m,
        Err(err) => panic!("git meter: {err}"),
    };
    git_meter
        .u64_counter("nession_git_requests_total")
        .with_unit("1")
        .build()
        .add(3, &[KeyValue::new("operation", "git.status")]);

    // 3. Read local snapshot REPEATEDLY — must report Available (with real 0 gauge)
    //    and must NOT reset or consume cumulative counter for OTLP export.
    let snap1 = sdk.snapshot();
    assert_eq!(snap1.quality, SnapshotQuality::Available);
    assert!(snap1.metrics.iter().any(|m| {
        m.name == "ws_connection_active"
            && matches!(
                &m.data,
                SnapshotMetricData::Gauge { points, .. }
                    if points.iter().any(|p| p.value == 0.0)
            )
    }));
    let snap2 = sdk.snapshot();
    assert_eq!(snap2.quality, SnapshotQuality::Available);

    // 4. Flush both destinations.
    assert!(sdk.flush(Duration::from_secs(3)).await);

    // 5. Verify receiver A got metrics, logs, traces with exact identity & cumulative value 7.
    let recv_metrics = state_a
        .metrics
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();
    assert!(
        !recv_metrics.is_empty(),
        "expected OTLP metrics on receiver A"
    );
    let mut saw_counter_7 = false;
    let mut saw_hist_ms = false;
    let mut saw_scope_classes = false;
    let mut saw_resource_instance = false;
    for req in &recv_metrics {
        for rm in &req.resource_metrics {
            if rm.resource.is_some() {
                assert_resource_identity(rm.resource.as_ref());
                saw_resource_instance = true;
            }
            for sm in &rm.scope_metrics {
                if let Some(scope) = &sm.scope {
                    // Scope routing isolation: receiver A must ONLY receive nession.ws.runtime.
                    assert_eq!(scope.name, "nession.ws.runtime");
                    if scope
                        .attributes
                        .iter()
                        .any(|kv| kv.key == SCOPE_CLASSES_ATTRIBUTE)
                    {
                        saw_scope_classes = true;
                    }
                }
                for m in &sm.metrics {
                    if m.name == "ws_connection_attempts" {
                        assert_eq!(m.unit, "1");
                        if let Some(opentelemetry_proto::tonic::metrics::v1::metric::Data::Sum(
                            sum,
                        )) = &m.data
                        {
                            assert!(sum.is_monotonic);
                            for dp in &sum.data_points {
                                assert!(dp.time_unix_nano > 0);
                                if let Some(
                                    opentelemetry_proto::tonic::metrics::v1::number_data_point::Value::AsInt(7),
                                ) = dp.value
                                {
                                    saw_counter_7 = true;
                                }
                            }
                        }
                    }
                    if m.name == "ws_request_duration" {
                        assert_eq!(m.unit, "ms");
                        if let Some(
                            opentelemetry_proto::tonic::metrics::v1::metric::Data::Histogram(h),
                        ) = &m.data
                        {
                            if h.data_points
                                .iter()
                                .any(|dp| dp.count == 1 && !dp.explicit_bounds.is_empty())
                            {
                                saw_hist_ms = true;
                            }
                        }
                    }
                }
            }
        }
    }
    assert!(
        saw_counter_7,
        "snapshot reads must not reset cumulative counter 7"
    );
    assert!(saw_hist_ms, "histogram unit/bounds/count must be preserved");
    assert!(
        saw_scope_classes,
        "static ClassSet scope attribute must be preserved"
    );
    assert!(
        saw_resource_instance,
        "resource service.instance.id must be preserved"
    );

    // Logs and traces must preserve the same native structured identity as
    // metrics: body/severity/time, span name/attributes/start-end time, scope
    // name + static ClassSet, and the process Resource.
    let recv_logs = state_a.logs.lock().map(|g| g.clone()).unwrap_or_default();
    assert!(!recv_logs.is_empty(), "expected OTLP logs on receiver A");
    let mut saw_log = false;
    for req in &recv_logs {
        for resource_logs in &req.resource_logs {
            assert_resource_identity(resource_logs.resource.as_ref());
            for scope_logs in &resource_logs.scope_logs {
                assert_scope_identity(
                    scope_logs.scope.as_ref().expect("log scope"),
                    "nession.ws.runtime",
                );
                for record in &scope_logs.log_records {
                    let Some(ProtoAnyValue::StringValue(body)) =
                        record.body.as_ref().and_then(|body| body.value.as_ref())
                    else {
                        continue;
                    };
                    if body != "ws-connected" {
                        continue;
                    }
                    saw_log = true;
                    assert_eq!(
                        record.severity_number, 9,
                        "structured Info severity must survive OTLP"
                    );
                    assert!(
                        record.time_unix_nano > 0,
                        "explicit log timestamp must survive OTLP"
                    );
                    assert!(
                        record.observed_time_unix_nano > 0,
                        "observed log timestamp must survive OTLP"
                    );
                    assert_eq!(
                        proto_string(&record.attributes, "domain"),
                        Some("lifecycle")
                    );
                }
            }
        }
    }
    assert!(
        saw_log,
        "structured LogRecord body/severity/attributes/timestamp must survive OTLP"
    );

    let recv_traces = state_a.traces.lock().map(|g| g.clone()).unwrap_or_default();
    assert!(
        !recv_traces.is_empty(),
        "expected OTLP traces on receiver A"
    );
    let mut saw_span = false;
    for req in &recv_traces {
        for resource_spans in &req.resource_spans {
            assert_resource_identity(resource_spans.resource.as_ref());
            for scope_spans in &resource_spans.scope_spans {
                assert_scope_identity(
                    scope_spans.scope.as_ref().expect("span scope"),
                    "nession.ws.runtime",
                );
                for span in &scope_spans.spans {
                    if span.name != "ws.handshake" {
                        continue;
                    }
                    saw_span = true;
                    assert!(
                        span.start_time_unix_nano > 0
                            && span.end_time_unix_nano >= span.start_time_unix_nano,
                        "span must preserve a valid start/end timestamp"
                    );
                    assert_eq!(proto_string(&span.attributes, "transport"), Some("tls"));
                }
            }
        }
    }
    assert!(
        saw_span,
        "span name/attributes/timestamps must survive OTLP"
    );

    let auths = state_a
        .auth_headers
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();
    assert!(auths
        .iter()
        .any(|h| h.as_deref() == Some("Bearer test-token-alpha")));

    // 6. Verify receiver B failed cleanly without affecting receiver A, and
    //    diagnostics report retries + drops + HttpServerError (and no token!).
    assert!(state_b
        .metrics
        .lock()
        .map(|g| g.is_empty())
        .unwrap_or(false));
    let status = sdk.status();
    let status_json = match serde_json::to_string(&status) {
        Ok(j) => j,
        Err(err) => panic!("serialize status: {err}"),
    };
    assert!(!status_json.contains("test-token-alpha"));

    let st_a = status.destinations.iter().find(|d| d.id == dest_a);
    let st_b = status.destinations.iter().find(|d| d.id == dest_b);
    assert!(st_a.is_some_and(|s| s.exported_batches >= 3 && s.last_success_at.is_some()));
    assert!(st_b.is_some_and(|s| {
        s.retry_count >= 1
            && s.dropped_items >= 1
            && s.last_failure_class == Some(FailureClass::HttpServerError)
    }));

    assert_eq!(
        sdk.shutdown(Duration::from_secs(2)).await,
        ShutdownDisposition::Completed
    );
    srv_a.abort();
    srv_b.abort();
}

#[tokio::test]
async fn sc03_retry_recovery_and_partial_success_reporting() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let (url_retry, state_retry, srv_retry) =
        spawn_receiver(ReceiverMode::FailFirstThenSucceed(Arc::clone(&attempts))).await;
    let (url_partial, _state_partial, srv_partial) =
        spawn_receiver(ReceiverMode::PartialSuccess { rejected: 2 }).await;

    let d_retry = dest_id("otlp-retry");
    let d_partial = dest_id("otlp-partial");
    let limits = DestinationLimits {
        export_timeout: Duration::from_secs(2),
        max_retries: 2,
        retry_initial_backoff: Duration::from_millis(20),
        retry_max_backoff: Duration::from_millis(50),
        max_retry_age: Duration::from_secs(2),
        ..DestinationLimits::default()
    };

    let config = TelemetryConfig::disabled()
        .with_enabled(true)
        .with_destination(DestinationConfig::otlp_http(
            d_retry.clone(),
            OtlpHttpConfig::new(url_retry)
                .with_allow_insecure_loopback(true)
                .with_limits(limits.clone()),
        ))
        .with_destination(DestinationConfig::otlp_http(
            d_partial.clone(),
            OtlpHttpConfig::new(url_partial)
                .with_allow_insecure_loopback(true)
                .with_limits(limits),
        ))
        .with_policy(
            TelemetryClass::runtime(),
            ClassPolicy::new("live")
                .with_interval(Duration::from_secs(30))
                .with_destinations([d_retry.clone(), d_partial.clone()]),
        );

    let scope = ScopeSpec::new(
        "nession.retry.test",
        "1.0.0",
        ClassSet::single(TelemetryClass::runtime()),
        SignalSet::METRICS,
    );

    let sdk = match TelemetryBuilder::new(
        ResourceConfig::new(ServiceRole::Server, "1.4.6", DeploymentEnvironment::Test),
        config,
    )
    .with_scope(scope)
    .build()
    {
        Ok(s) => s,
        Err(err) => panic!("build sdk: {err}"),
    };

    let meter = match sdk.meter("nession.retry.test") {
        Ok(m) => m,
        Err(err) => panic!("meter: {err}"),
    };
    meter
        .u64_counter("retry_probe_total")
        .with_unit("1")
        .build()
        .add(1, &[]);

    assert!(sdk.flush(Duration::from_secs(3)).await);

    assert!(attempts.load(Ordering::SeqCst) >= 2);
    assert!(!state_retry
        .metrics
        .lock()
        .map(|g| g.is_empty())
        .unwrap_or(true));

    let status = sdk.status();
    let st_retry = status.destinations.iter().find(|d| d.id == d_retry);
    let st_partial = status.destinations.iter().find(|d| d.id == d_partial);
    assert!(st_retry.is_some_and(|s| s.retry_count >= 1 && s.exported_batches >= 1));
    assert!(
        st_partial.is_some_and(|s| s.partial_success_count >= 1 && s.partial_rejected_items >= 2)
    );

    assert_eq!(
        sdk.shutdown(Duration::from_secs(2)).await,
        ShutdownDisposition::Completed
    );
    srv_retry.abort();
    srv_partial.abort();
}
