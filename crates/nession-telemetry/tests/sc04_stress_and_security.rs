//! SC-04 bounded stress, isolation, and security/adversarial fixture tests:
//! - Cardinality limit, max_scopes/max_streams/max_routes/max_destinations limits
//! - Queue saturation under stalled collector: producer path never blocks,
//!   healthy sink is never blocked by stalled sink, bounded timeout & shutdown
//! - No self-observation recursion, diagnostics stay observable during outage
//! - Adversarial endpoints (plaintext non-loopback, userinfo, query token,
//!   HTTP 307 redirect carrying credentials), secret-scrubbing on emitted OTLP
//!   payloads, and sensitive attribute rejection.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::Router;
use nession_telemetry::{
    contains_secret_like_material, validate_attribute, AnyValue, AuthMaterial, ClassPolicy,
    ClassSet, DeploymentEnvironment, DestinationConfig, DestinationId, DestinationLimits,
    FailureClass, KeyValue, LogRecord as _, Logger as _, OtlpHttpConfig, ResourceConfig, ScopeSpec,
    SdkLimits, SecretString, ServiceRole, Severity, ShutdownDisposition, SignalSet,
    SnapshotMetricData, SnapshotQuality, Span as _, TelemetryBuilder, TelemetryClass,
    TelemetryConfig, TelemetryError, Tracer as _,
};
use opentelemetry_proto::tonic::collector::logs::v1::ExportLogsServiceRequest;
use opentelemetry_proto::tonic::collector::metrics::v1::ExportMetricsServiceRequest;
use opentelemetry_proto::tonic::collector::trace::v1::ExportTraceServiceRequest;
use prost::Message as _;
use tokio::net::TcpListener;

fn dest_id(raw: &str) -> DestinationId {
    match DestinationId::parse(raw) {
        Ok(id) => id,
        Err(err) => panic!("dest id '{raw}': {err}"),
    }
}

#[test]
fn sc04_cardinality_and_structural_limits_enforced() {
    // 1. Cardinality limit bounds distinct series natively via SDK View.
    let config = TelemetryConfig::local_snapshot_only().with_limits(SdkLimits {
        cardinality_limit: 5,
        snapshot_min_interval: Duration::ZERO,
        ..SdkLimits::default()
    });
    let scope = ScopeSpec::new(
        "nession.cardinality.test",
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
    let meter = match sdk.meter("nession.cardinality.test") {
        Ok(m) => m,
        Err(err) => panic!("meter: {err}"),
    };
    let counter = meter.u64_counter("bounded_series").with_unit("1").build();
    for i in 0..50 {
        counter.add(1, &[KeyValue::new("bucket", format!("b{i}"))]);
    }
    let snap = sdk.snapshot();
    let series_count = snap
        .metrics
        .iter()
        .find(|m| m.name == "bounded_series")
        .map_or(0, |m| match &m.data {
            SnapshotMetricData::Sum { points, .. } => points.len(),
            _ => 0,
        });
    assert!(
        series_count <= 6,
        "expected cardinality bound <= 6 (5 + overflow), got {series_count}"
    );

    // 2. max_scopes limit rejected at bootstrap.
    let tight = TelemetryConfig::local_snapshot_only().with_limits(SdkLimits {
        max_scopes: 1,
        ..SdkLimits::default()
    });
    let s1 = ScopeSpec::new(
        "nession.scope.one",
        "1.0.0",
        ClassSet::single(TelemetryClass::runtime()),
        SignalSet::METRICS,
    );
    let s2 = ScopeSpec::new(
        "nession.scope.two",
        "1.0.0",
        ClassSet::single(TelemetryClass::runtime()),
        SignalSet::METRICS,
    );
    assert!(matches!(
        TelemetryBuilder::new(
            ResourceConfig::new(ServiceRole::Server, "1.4.6", DeploymentEnvironment::Test),
            tight,
        )
        .with_scope(s1.clone())
        .with_scope(s2.clone())
        .build()
        .err(),
        Some(TelemetryError::LimitExceeded {
            limit: "max_scopes",
            ..
        })
    ));

    // 3. max_streams bounds declared instrument streams before providers exist.
    let stream_tight = TelemetryConfig::local_snapshot_only().with_limits(SdkLimits {
        max_streams: 1,
        ..SdkLimits::default()
    });
    let stream_one = s1
        .clone()
        .with_instrument(nession_telemetry::InstrumentDecl::new(
            "stream_one",
            nession_telemetry::InstrumentKind::Counter,
            nession_telemetry::InstrumentUnit::Count,
            "first declared stream",
        ));
    let stream_two = s2.with_instrument(nession_telemetry::InstrumentDecl::new(
        "stream_two",
        nession_telemetry::InstrumentKind::Counter,
        nession_telemetry::InstrumentUnit::Count,
        "second declared stream",
    ));
    assert!(matches!(
        TelemetryBuilder::new(
            ResourceConfig::new(ServiceRole::Server, "1.4.6", DeploymentEnvironment::Test),
            stream_tight,
        )
        .with_scope(stream_one)
        .with_scope(stream_two)
        .build()
        .err(),
        Some(TelemetryError::LimitExceeded {
            limit: "max_streams",
            ..
        })
    ));

    // 4. max_destinations and max_routes bound the compiled routing plan.
    let d_one = dest_id("limit-one");
    let d_two = dest_id("limit-two");
    let two_destinations = TelemetryConfig::disabled()
        .with_enabled(true)
        .with_destination(DestinationConfig::otlp_http(
            d_one.clone(),
            OtlpHttpConfig::new("https://one.example.com:4318"),
        ))
        .with_destination(DestinationConfig::otlp_http(
            d_two.clone(),
            OtlpHttpConfig::new("https://two.example.com:4318"),
        ));
    let dest_tight = two_destinations.clone().with_limits(SdkLimits {
        max_destinations: 1,
        ..SdkLimits::default()
    });
    assert!(matches!(
        TelemetryBuilder::new(
            ResourceConfig::new(ServiceRole::Server, "1.4.6", DeploymentEnvironment::Test),
            dest_tight,
        )
        .with_scope(s1.clone())
        .build()
        .err(),
        Some(TelemetryError::LimitExceeded {
            limit: "max_destinations",
            ..
        })
    ));

    let route_tight = two_destinations
        .with_limits(SdkLimits {
            max_routes: 1,
            ..SdkLimits::default()
        })
        .with_policy(
            TelemetryClass::runtime(),
            ClassPolicy::new("live").with_destinations([d_one]),
        )
        .with_policy(
            TelemetryClass::business(),
            ClassPolicy::new("usage").with_destinations([d_two]),
        );
    let route_one = s1.with_instrument(nession_telemetry::InstrumentDecl::new(
        "route_one",
        nession_telemetry::InstrumentKind::Counter,
        nession_telemetry::InstrumentUnit::Count,
        "first route stream",
    ));
    let route_two = ScopeSpec::new(
        "nession.scope.two",
        "1.0.0",
        ClassSet::single(TelemetryClass::business()),
        SignalSet::METRICS,
    )
    .with_instrument(nession_telemetry::InstrumentDecl::new(
        "route_two",
        nession_telemetry::InstrumentKind::Counter,
        nession_telemetry::InstrumentUnit::Count,
        "second route stream",
    ));
    assert!(matches!(
        TelemetryBuilder::new(
            ResourceConfig::new(ServiceRole::Server, "1.4.6", DeploymentEnvironment::Test),
            route_tight,
        )
        .with_scope(route_one)
        .with_scope(route_two)
        .build()
        .err(),
        Some(TelemetryError::LimitExceeded {
            limit: "max_routes",
            ..
        })
    ));
}

#[tokio::test]
async fn sc04_stalled_collector_cannot_block_producer_or_healthy_sink_and_shuts_down_bounded() {
    // Stalled server: sleeps 10 seconds on every POST.
    let stalled_app = Router::new()
        .route(
            "/v1/logs",
            post(|| async {
                tokio::time::sleep(Duration::from_secs(10)).await;
                StatusCode::OK
            }),
        )
        .route(
            "/v1/metrics",
            post(|| async {
                tokio::time::sleep(Duration::from_secs(10)).await;
                StatusCode::OK
            }),
        );
    let stalled_listener = match TcpListener::bind("127.0.0.1:0").await {
        Ok(l) => l,
        Err(err) => panic!("bind stalled: {err}"),
    };
    let stalled_addr: SocketAddr = match stalled_listener.local_addr() {
        Ok(a) => a,
        Err(err) => panic!("stalled addr: {err}"),
    };
    let stalled_srv = tokio::spawn(async move {
        let _ = axum::serve(stalled_listener, stalled_app).await;
    });

    // Healthy server: accepts immediately and counts received logs.
    let healthy_hits = Arc::new(AtomicUsize::new(0));
    let healthy_hits_route = Arc::clone(&healthy_hits);
    let healthy_app = Router::new()
        .route(
            "/v1/logs",
            post(move |body: Bytes| {
                let hits = Arc::clone(&healthy_hits_route);
                async move {
                    if ExportLogsServiceRequest::decode(body.as_ref()).is_ok() {
                        hits.fetch_add(1, Ordering::SeqCst);
                        StatusCode::OK
                    } else {
                        StatusCode::BAD_REQUEST
                    }
                }
            }),
        )
        .route("/v1/metrics", post(|| async { StatusCode::OK }));
    let healthy_listener = match TcpListener::bind("127.0.0.1:0").await {
        Ok(l) => l,
        Err(err) => panic!("bind healthy: {err}"),
    };
    let healthy_addr: SocketAddr = match healthy_listener.local_addr() {
        Ok(a) => a,
        Err(err) => panic!("healthy addr: {err}"),
    };
    let healthy_srv = tokio::spawn(async move {
        let _ = axum::serve(healthy_listener, healthy_app).await;
    });

    let d_stalled = dest_id("otlp-stalled");
    let d_healthy = dest_id("otlp-healthy");

    let stalled_limits = DestinationLimits {
        export_timeout: Duration::from_millis(80),
        queue_capacity: 8,
        max_batch_count: 4,
        max_batch_bytes: 64 * 1024,
        max_retries: 1,
        retry_initial_backoff: Duration::from_millis(20),
        retry_max_backoff: Duration::from_millis(40),
        max_retry_age: Duration::from_millis(120),
    };
    let healthy_limits = DestinationLimits {
        export_timeout: Duration::from_secs(2),
        queue_capacity: 256,
        max_batch_count: 16,
        ..DestinationLimits::default()
    };

    let config = TelemetryConfig::disabled()
        .with_enabled(true)
        .with_limits(SdkLimits {
            shutdown_deadline: Duration::from_millis(250),
            ..SdkLimits::default()
        })
        .with_destination(DestinationConfig::otlp_http(
            d_stalled.clone(),
            OtlpHttpConfig::new(format!("http://{stalled_addr}"))
                .with_allow_insecure_loopback(true)
                .with_signals(SignalSet {
                    metrics: true,
                    logs: true,
                    traces: false,
                })
                .with_limits(stalled_limits),
        ))
        .with_destination(DestinationConfig::otlp_http(
            d_healthy.clone(),
            OtlpHttpConfig::new(format!("http://{healthy_addr}"))
                .with_allow_insecure_loopback(true)
                .with_signals(SignalSet {
                    metrics: true,
                    logs: true,
                    traces: false,
                })
                .with_limits(healthy_limits),
        ))
        .with_policy(
            TelemetryClass::runtime(),
            ClassPolicy::new("live")
                .with_interval(Duration::from_millis(50))
                .with_signals(SignalSet {
                    metrics: true,
                    logs: true,
                    traces: false,
                })
                .with_destinations([d_stalled.clone(), d_healthy.clone()]),
        );

    let scope = ScopeSpec::new(
        "nession.stress.runtime",
        "1.0.0",
        ClassSet::single(TelemetryClass::runtime()),
        SignalSet {
            metrics: true,
            logs: true,
            traces: false,
        },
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

    let logger = match sdk.logger("nession.stress.runtime") {
        Ok(l) => l,
        Err(err) => panic!("logger: {err}"),
    };

    // Burst 100 log records on producer thread: must complete quickly (no export
    // on producer call path; queue capacity = 8 saturates and drops cleanly).
    let start = Instant::now();
    for i in 0..100 {
        let mut rec = logger.create_log_record();
        rec.set_severity_number(Severity::Info);
        rec.set_body(AnyValue::from(format!("burst-event-{i}")));
        logger.emit(rec);
    }
    let producer_elapsed = start.elapsed();
    assert!(
        producer_elapsed < Duration::from_millis(50),
        "producer path must never block on stalled sink; took {producer_elapsed:?}"
    );

    // Wait briefly so healthy sink exports while stalled sink times out/drops.
    tokio::time::sleep(Duration::from_millis(250)).await;

    let status = sdk.status();
    let st_healthy = status.destinations.iter().find(|d| d.id == d_healthy);
    let st_stalled = status.destinations.iter().find(|d| d.id == d_stalled);
    assert!(
        healthy_hits.load(Ordering::SeqCst) >= 1
            && st_healthy.is_some_and(|s| s.exported_batches >= 1),
        "healthy sink must continue exporting while peer sink is stalled"
    );
    assert!(
        st_stalled.is_some_and(|s| s.dropped_items >= 1
            && (s.timeout_count >= 1
                || s.last_failure_class == Some(FailureClass::QueueFull)
                || s.last_failure_class == Some(FailureClass::Timeout))),
        "stalled sink must expose explicit drops/timeouts in diagnostics"
    );

    // Bounded shutdown must return within deadline even while stalled sink is active.
    let shut_start = Instant::now();
    let disp = sdk.shutdown(Duration::from_millis(200)).await;
    let shut_elapsed = shut_start.elapsed();
    assert!(
        matches!(
            disp,
            ShutdownDisposition::Completed | ShutdownDisposition::TimedOut
        ),
        "unexpected disposition: {disp:?}"
    );
    assert!(
        shut_elapsed < Duration::from_secs(1),
        "shutdown exceeded bounded deadline: {shut_elapsed:?}"
    );
    assert_eq!(
        sdk.shutdown(Duration::from_millis(200)).await,
        ShutdownDisposition::AlreadyShutdown
    );

    stalled_srv.abort();
    healthy_srv.abort();
}

#[tokio::test]
async fn sc04_adversarial_endpoints_redirects_and_secret_scrubbing() {
    // 1. Adversarial endpoint URLs rejected before side effects.
    let adversarial_urls = [
        ("http://collector.example.com:4318", true), // non-loopback plaintext
        ("http://127.0.0.1:4318", false),            // loopback plaintext without opt-in
        ("https://user:secretpass@collector.example.com:4318", false), // embedded userinfo
        ("https://collector.example.com:4318?token=abc", false), // query parameter
        ("ftp://collector.example.com:4318", false), // invalid scheme
    ];
    for (url, allow_loopback) in adversarial_urls {
        let cfg = OtlpHttpConfig::new(url).with_allow_insecure_loopback(allow_loopback);
        assert!(
            cfg.validate(&dest_id("adv")).is_err(),
            "expected adversarial endpoint '{url}' to fail validation"
        );
    }

    // 2. Sensitive attributes rejected by attribute guard.
    assert!(validate_attribute("authorization", "ok").is_err());
    assert!(validate_attribute("api_key", "ok").is_err());
    assert!(validate_attribute("note", "Bearer eyJhbGciOiJIUzI1NiJ9").is_err());
    assert!(validate_attribute("note", "ghp_1234567890abcdef").is_err());
    assert!(validate_attribute("note", "https://user:pass@example.com/repo").is_err());
    assert!(validate_attribute("outcome", "success").is_ok());

    // 3. SecretString never prints raw secret in Debug/Display.
    let sec = SecretString::new("top-secret-token-xyz");
    assert_eq!(format!("{sec:?}"), "[REDACTED]");
    assert_eq!(format!("{sec}"), "[REDACTED]");

    // 4. Redirect carrying credentials must NOT be followed (`redirect::Policy::none()`).
    let redirect_target_hits = Arc::new(AtomicUsize::new(0));
    let target_hits_clone = Arc::clone(&redirect_target_hits);
    let target_app = Router::new().route(
        "/stolen",
        post(move || {
            let hits = Arc::clone(&target_hits_clone);
            async move {
                hits.fetch_add(1, Ordering::SeqCst);
                StatusCode::OK
            }
        }),
    );
    let target_listener = match TcpListener::bind("127.0.0.1:0").await {
        Ok(l) => l,
        Err(err) => panic!("bind target: {err}"),
    };
    let target_addr: SocketAddr = match target_listener.local_addr() {
        Ok(a) => a,
        Err(err) => panic!("target addr: {err}"),
    };
    let target_srv = tokio::spawn(async move {
        let _ = axum::serve(target_listener, target_app).await;
    });

    let redirect_location = format!("http://{target_addr}/stolen");
    let redirector_app = Router::new().route(
        "/v1/metrics",
        post(move || {
            let loc = redirect_location.clone();
            async move {
                let mut resp: Response = StatusCode::TEMPORARY_REDIRECT.into_response();
                if let Ok(hv) = HeaderValue::from_str(&loc) {
                    resp.headers_mut().insert(axum::http::header::LOCATION, hv);
                }
                resp
            }
        }),
    );
    let redir_listener = match TcpListener::bind("127.0.0.1:0").await {
        Ok(l) => l,
        Err(err) => panic!("bind redir: {err}"),
    };
    let redir_addr: SocketAddr = match redir_listener.local_addr() {
        Ok(a) => a,
        Err(err) => panic!("redir addr: {err}"),
    };
    let redir_srv = tokio::spawn(async move {
        let _ = axum::serve(redir_listener, redirector_app).await;
    });

    // 5. Capture receiver to verify secret-scrubbing on emitted metrics/logs/traces.
    #[derive(Clone, Default)]
    struct RawCapture {
        bodies: Arc<Mutex<Vec<Vec<u8>>>>,
    }
    async fn capture_raw(State(cap): State<RawCapture>, body: Bytes) -> StatusCode {
        if let Ok(mut guard) = cap.bodies.lock() {
            guard.push(body.to_vec());
        }
        StatusCode::OK
    }
    let cap = RawCapture::default();
    let cap_app = Router::new()
        .route("/v1/metrics", post(capture_raw))
        .route("/v1/logs", post(capture_raw))
        .route("/v1/traces", post(capture_raw))
        .with_state(cap.clone());
    let cap_listener = match TcpListener::bind("127.0.0.1:0").await {
        Ok(l) => l,
        Err(err) => panic!("bind cap: {err}"),
    };
    let cap_addr: SocketAddr = match cap_listener.local_addr() {
        Ok(a) => a,
        Err(err) => panic!("cap addr: {err}"),
    };
    let cap_srv = tokio::spawn(async move {
        let _ = axum::serve(cap_listener, cap_app).await;
    });

    let d_redir = dest_id("otlp-redir");
    let d_cap = dest_id("otlp-scrub");
    let config = TelemetryConfig::disabled()
        .with_enabled(true)
        .with_destination(DestinationConfig::otlp_http(
            d_redir.clone(),
            OtlpHttpConfig::new(format!("http://{redir_addr}"))
                .with_allow_insecure_loopback(true)
                .with_signals(SignalSet::METRICS)
                .with_auth(AuthMaterial::BearerToken(SecretString::new(
                    "do-not-forward-token",
                )))
                .with_limits(DestinationLimits {
                    max_retries: 0,
                    ..DestinationLimits::default()
                }),
        ))
        .with_destination(DestinationConfig::otlp_http(
            d_cap.clone(),
            OtlpHttpConfig::new(format!("http://{cap_addr}")).with_allow_insecure_loopback(true),
        ))
        .with_policy(
            TelemetryClass::runtime(),
            ClassPolicy::new("live")
                .with_signals(SignalSet::METRICS)
                .with_destinations([d_redir]),
        )
        .with_policy(
            TelemetryClass::business(),
            ClassPolicy::new("usage")
                .with_signals(SignalSet::ALL)
                .with_destinations([d_cap]),
        );

    let s_redir = ScopeSpec::new(
        "nession.redir.test",
        "1.0.0",
        ClassSet::single(TelemetryClass::runtime()),
        SignalSet::METRICS,
    );
    let s_scrub = ScopeSpec::new(
        "nession.scrub.test",
        "1.0.0",
        ClassSet::single(TelemetryClass::business()),
        SignalSet::ALL,
    );

    let sdk = match TelemetryBuilder::new(
        ResourceConfig::new(ServiceRole::Server, "1.4.6", DeploymentEnvironment::Test),
        config,
    )
    .with_scope(s_redir)
    .with_scope(s_scrub)
    .build()
    {
        Ok(s) => s,
        Err(err) => panic!("build sdk: {err}"),
    };

    // Trigger metric on redirect destination.
    if let Ok(m) = sdk.meter("nession.redir.test") {
        m.u64_counter("redir_probe")
            .with_unit("1")
            .build()
            .add(1, &[]);
    }

    // Trigger accidentally secret-bearing fields on scrub destination across all 3 signals.
    let raw_secret = "ghp_secretLeakShouldBeScrubbed9999";
    if let Ok(m) = sdk.meter("nession.scrub.test") {
        m.u64_counter("scrub_metric")
            .with_unit("1")
            .build()
            .add(1, &[KeyValue::new("authorization", raw_secret)]);
    }
    if let Ok(l) = sdk.logger("nession.scrub.test") {
        let mut rec = l.create_log_record();
        rec.set_body(AnyValue::from(format!("Bearer {raw_secret}")));
        rec.add_attribute("api_key", raw_secret);
        l.emit(rec);
    }
    if let Ok(t) = sdk.tracer("nession.scrub.test") {
        let mut span = t.start("scrub.span");
        span.set_attribute(KeyValue::new("token", raw_secret));
        span.end();
    }

    assert!(sdk.flush(Duration::from_secs(2)).await);

    // Redirect target must NEVER have been hit.
    assert_eq!(
        redirect_target_hits.load(Ordering::SeqCst),
        0,
        "OTLP client must never follow redirects carrying credentials"
    );

    // None of the captured protobuf payloads or diagnostics may contain the raw secret.
    let bodies = cap.bodies.lock().map(|g| g.clone()).unwrap_or_default();
    assert!(
        bodies.len() >= 3,
        "expected metrics, logs, and traces captured"
    );
    for raw in &bodies {
        let lossy = String::from_utf8_lossy(raw);
        assert!(
            !lossy.contains(raw_secret),
            "emitted OTLP protobuf leaked raw secret!"
        );
        // Verify each payload still decodes as valid OTLP protobuf.
        let valid = ExportMetricsServiceRequest::decode(raw.as_slice()).is_ok()
            || ExportLogsServiceRequest::decode(raw.as_slice()).is_ok()
            || ExportTraceServiceRequest::decode(raw.as_slice()).is_ok();
        assert!(valid);
    }

    let status_json = match serde_json::to_string(&sdk.status()) {
        Ok(j) => j,
        Err(err) => panic!("status json: {err}"),
    };
    assert!(!status_json.contains("do-not-forward-token"));
    assert!(!contains_secret_like_material(&status_json));

    let _ = sdk.shutdown(Duration::from_secs(1)).await;
    target_srv.abort();
    redir_srv.abort();
    cap_srv.abort();
}

/// Reading diagnostics or snapshots is self-observation, not workload: it must
/// never create a metric series that then feeds back into export.
#[test]
fn sc04_diagnostics_and_snapshot_reads_never_emit_self_observation_metrics() {
    let scope = ScopeSpec::new(
        "nession.recursion.test",
        "1.0.0",
        ClassSet::single(TelemetryClass::runtime()),
        SignalSet::METRICS,
    );
    let sdk = match TelemetryBuilder::new(
        ResourceConfig::new(ServiceRole::Server, "1.4.6", DeploymentEnvironment::Test),
        TelemetryConfig::local_snapshot_only(),
    )
    .with_scope(scope)
    .build()
    {
        Ok(s) => s,
        Err(err) => panic!("build sdk: {err}"),
    };

    for _ in 0..128 {
        let status = sdk.status();
        assert!(status.enabled);
        let _ = sdk.snapshot();
    }

    let snap = sdk.snapshot();
    assert_eq!(
        snap.quality,
        SnapshotQuality::NoData,
        "diagnostics reads must not record a metric"
    );
    assert!(
        snap.metrics.is_empty(),
        "self-observation recursion created metrics: {:?}",
        snap.metrics
    );
    assert!(
        sdk.status().destinations.is_empty(),
        "local-only diagnostics must not invent destinations"
    );
}

/// A single item larger than the destination's byte budget is an explicit drop,
/// never a truncated or oversized POST.
#[tokio::test]
async fn sc04_payload_byte_limit_drops_explicitly_without_sending() {
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_route = Arc::clone(&hits);
    let app = Router::new().route(
        "/v1/logs",
        post(move |body: Bytes| {
            let hits = Arc::clone(&hits_route);
            async move {
                if ExportLogsServiceRequest::decode(body.as_ref()).is_ok() {
                    hits.fetch_add(1, Ordering::SeqCst);
                    StatusCode::OK
                } else {
                    StatusCode::BAD_REQUEST
                }
            }
        }),
    );
    let listener = match TcpListener::bind("127.0.0.1:0").await {
        Ok(l) => l,
        Err(err) => panic!("bind receiver: {err}"),
    };
    let addr: SocketAddr = match listener.local_addr() {
        Ok(a) => a,
        Err(err) => panic!("local addr: {err}"),
    };
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let dest = dest_id("otlp-byte-limit");
    let config = TelemetryConfig::disabled()
        .with_enabled(true)
        .with_destination(DestinationConfig::otlp_http(
            dest.clone(),
            OtlpHttpConfig::new(format!("http://{addr}"))
                .with_allow_insecure_loopback(true)
                .with_signals(SignalSet::LOGS)
                .with_limits(DestinationLimits {
                    max_batch_bytes: 256,
                    max_retries: 0,
                    ..DestinationLimits::default()
                }),
        ))
        .with_policy(
            TelemetryClass::runtime(),
            ClassPolicy::new("live")
                .with_signals(SignalSet::LOGS)
                .with_destinations([dest.clone()]),
        );
    let scope = ScopeSpec::new(
        "nession.byte.limit",
        "1.0.0",
        ClassSet::single(TelemetryClass::runtime()),
        SignalSet::LOGS,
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

    let logger = match sdk.logger("nession.byte.limit") {
        Ok(l) => l,
        Err(err) => panic!("logger: {err}"),
    };
    let mut record = logger.create_log_record();
    record.set_severity_number(Severity::Info);
    record.set_body(AnyValue::from("x".repeat(2048)));
    logger.emit(record);

    assert!(sdk.flush(Duration::from_secs(2)).await);
    assert_eq!(
        hits.load(Ordering::SeqCst),
        0,
        "an oversized item must never reach the collector"
    );
    let status = sdk.status();
    let destination = status
        .destinations
        .iter()
        .find(|d| d.id == dest)
        .expect("destination diagnostics");
    assert!(destination.dropped_items >= 1);
    assert_eq!(
        destination.last_failure_class,
        Some(FailureClass::PayloadTooLarge)
    );

    let _ = sdk.shutdown(Duration::from_secs(1)).await;
    server.abort();
}
