//! SC-05 controlled baseline vs candidate benchmark harness.
//!
//! Runs on the same runner/toolchain, predeclares numerical budgets and
//! variance rule before candidate measurement, and records exact source,
//! workload, sample count, p50/p95/p99 record latency, throughput, queue
//! high-water, and drops under:
//!   1. `baseline_noop` (disabled `Telemetry` handle)
//!   2. `candidate_local_snapshot` (cumulative local `ManualReader`)
//!   3. `candidate_healthy_otlp` (loopback healthy OTLP HTTP receiver)
//!   4. `candidate_stalled_otlp` (loopback stalled OTLP receiver -> bounded drops)

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use axum::routing::post;
use axum::Router;
use nession_telemetry::{
    AnyValue, ClassPolicy, ClassSet, DeploymentEnvironment, DestinationConfig, DestinationId,
    DestinationLimits, KeyValue, LogRecord as _, Logger as _, OtlpHttpConfig, ResourceConfig,
    ScopeSpec, SdkLimits, ServiceRole, Severity, SignalSet, TelemetryBuilder, TelemetryClass,
    TelemetryConfig,
};
use serde::Serialize;
use tokio::net::TcpListener;

/// Predeclared numerical budgets (debug-safe hard bounds; release builds are
/// typically 5x-10x faster). Variance rule: 3-run median or single deterministic
/// run with sample count >= 2,000 must stay within hard bounds; p99 producer
/// record latency must never reflect collector stall timeout (80ms+).
const BUDGET_NOOP_P99_NS: u64 = 50_000; // 50 µs hard upper bound
const BUDGET_CANDIDATE_METRIC_P99_NS: u64 = 250_000; // 250 µs hard upper bound
const BUDGET_STALLED_PRODUCER_P99_NS: u64 = 500_000; // 500 µs hard upper bound (<< 80ms stall!)
const VARIANCE_RULE: &str = "single-runner deterministic workload; sample_count >= 2000; p99 must remain strictly below predeclared hard budget across disabled, healthy, and stalled sinks";

#[derive(Debug, Serialize)]
struct ScenarioMeasurement {
    scenario: &'static str,
    sample_count: usize,
    total_duration_ms: f64,
    throughput_ops_per_sec: f64,
    p50_ns: u64,
    p95_ns: u64,
    p99_ns: u64,
    queue_high_water: usize,
    dropped_items: u64,
    cpu_time_us: u64,
    peak_rss_kb: u64,
    budget_p99_ns: u64,
    within_budget: bool,
}

#[derive(Debug, Serialize)]
struct RunnerIdentity {
    os: String,
    arch: String,
    cpu_model: String,
    cores: usize,
}

#[derive(Debug, Serialize)]
struct BenchmarkReport {
    source_crate: &'static str,
    source_version: &'static str,
    source_sha: String,
    runner: RunnerIdentity,
    memory_before_kb: u64,
    memory_after_kb: u64,
    workload: &'static str,
    variance_rule: &'static str,
    scenarios: Vec<ScenarioMeasurement>,
}

fn percentile(sorted: &[u64], pct: usize) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let idx = (sorted.len().saturating_sub(1)).saturating_mul(pct) / 100;
    sorted.get(idx).copied().unwrap_or(0)
}

/// Process CPU time (user + system, microseconds) and peak RSS (KiB).
///
/// `ru_maxrss` is bytes on macOS and KiB on Linux; normalize to KiB so the
/// report is comparable across the supported native runners.
#[cfg(unix)]
fn process_usage() -> (u64, u64) {
    // SAFETY: `getrusage(RUSAGE_SELF, ...)` writes a complete `rusage` into the
    // zeroed MaybeUninit; the pointer is valid for the duration of the call.
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::zeroed();
    let rc = unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) };
    if rc != 0 {
        return (0, 0);
    }
    let usage = unsafe { usage.assume_init() };
    let user_us = u64::try_from(usage.ru_utime.tv_sec)
        .unwrap_or(0)
        .saturating_mul(1_000_000)
        .saturating_add(u64::try_from(usage.ru_utime.tv_usec).unwrap_or(0));
    let sys_us = u64::try_from(usage.ru_stime.tv_sec)
        .unwrap_or(0)
        .saturating_mul(1_000_000)
        .saturating_add(u64::try_from(usage.ru_stime.tv_usec).unwrap_or(0));
    let max_rss = u64::try_from(usage.ru_maxrss).unwrap_or(0);
    let peak_rss_kb = if cfg!(target_os = "macos") {
        max_rss / 1024
    } else {
        max_rss
    };
    (user_us.saturating_add(sys_us), peak_rss_kb)
}

#[cfg(not(unix))]
fn process_usage() -> (u64, u64) {
    (0, 0)
}

fn source_sha() -> String {
    ["GITHUB_SHA", "CI_COMMIT_SHA", "NSESSION_SOURCE_SHA"]
        .into_iter()
        .find_map(|key| std::env::var(key).ok().filter(|value| !value.is_empty()))
        .unwrap_or_else(|| "local".to_owned())
}

fn cpu_model() -> String {
    std::fs::read_to_string("/proc/cpuinfo")
        .ok()
        .and_then(|cpuinfo| {
            cpuinfo.lines().find_map(|line| {
                line.strip_prefix("model name")
                    .and_then(|rest| rest.split_once(':'))
                    .map(|(_, value)| value.trim().to_owned())
            })
        })
        .unwrap_or_else(|| "unknown".to_owned())
}

fn runner_identity() -> RunnerIdentity {
    RunnerIdentity {
        os: std::env::var("RUNNER_OS").unwrap_or_else(|_| std::env::consts::OS.to_owned()),
        arch: std::env::var("RUNNER_ARCH").unwrap_or_else(|_| std::env::consts::ARCH.to_owned()),
        cpu_model: cpu_model(),
        cores: std::thread::available_parallelism().map_or(0, std::num::NonZeroUsize::get),
    }
}

fn dest_id(raw: &str) -> DestinationId {
    match DestinationId::parse(raw) {
        Ok(id) => id,
        Err(err) => panic!("dest id '{raw}': {err}"),
    }
}

fn measure_metric_loop(
    scenario: &'static str,
    sdk: &nession_telemetry::Telemetry,
    sample_count: usize,
    budget_p99_ns: u64,
) -> ScenarioMeasurement {
    let meter = match sdk.meter("nession.bench.runtime") {
        Ok(m) => m,
        Err(err) => panic!("meter: {err}"),
    };
    let counter = meter
        .u64_counter("bench_events_total")
        .with_unit("1")
        .build();
    let attrs = [
        KeyValue::new("runtime", "server"),
        KeyValue::new("domain", "request"),
        KeyValue::new("result", "completed"),
    ];

    let (cpu_before_us, _) = process_usage();

    // Warmup
    for _ in 0..200 {
        counter.add(1, &attrs);
    }

    let mut samples_ns = Vec::with_capacity(sample_count);
    let total_start = Instant::now();
    for _ in 0..sample_count {
        let t0 = Instant::now();
        counter.add(1, &attrs);
        let dt = u64::try_from(t0.elapsed().as_nanos()).unwrap_or(u64::MAX);
        samples_ns.push(dt);
    }
    let total_elapsed = total_start.elapsed();
    let (cpu_after_us, peak_rss_kb) = process_usage();
    samples_ns.sort_unstable();

    let status = sdk.status();
    let queue_high_water = status
        .destinations
        .iter()
        .map(|d| d.queue_high_water)
        .max()
        .unwrap_or(0);
    let dropped_items = status.destinations.iter().map(|d| d.dropped_items).sum();

    let p50_ns = percentile(&samples_ns, 50);
    let p95_ns = percentile(&samples_ns, 95);
    let p99_ns = percentile(&samples_ns, 99);
    let total_secs = total_elapsed.as_secs_f64().max(1e-9);
    let throughput_ops_per_sec = (sample_count as f64) / total_secs;

    ScenarioMeasurement {
        scenario,
        sample_count,
        total_duration_ms: total_secs * 1_000.0,
        throughput_ops_per_sec,
        p50_ns,
        p95_ns,
        p99_ns,
        queue_high_water,
        dropped_items,
        cpu_time_us: cpu_after_us.saturating_sub(cpu_before_us),
        peak_rss_kb,
        budget_p99_ns,
        within_budget: p99_ns <= budget_p99_ns,
    }
}

#[tokio::test]
async fn sc05_controlled_baseline_and_candidate_benchmark() {
    let sample_count: usize = std::env::var("NESSION_TELEMETRY_BENCH_SAMPLES")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|&n| n >= 2_000)
        .unwrap_or(2_500);
    let memory_before_kb = process_usage().1;

    let scope = ScopeSpec::new(
        "nession.bench.runtime",
        "1.0.0",
        ClassSet::single(TelemetryClass::runtime()),
        SignalSet {
            metrics: true,
            logs: true,
            traces: false,
        },
    );

    // 1. Baseline: disabled no-op SDK.
    let noop_sdk = match TelemetryBuilder::new(
        ResourceConfig::new(ServiceRole::Server, "1.4.6", DeploymentEnvironment::Test),
        TelemetryConfig::disabled(),
    )
    .with_scope(scope.clone())
    .build()
    {
        Ok(s) => s,
        Err(err) => panic!("noop build: {err}"),
    };
    let m_noop = measure_metric_loop("baseline_noop", &noop_sdk, sample_count, BUDGET_NOOP_P99_NS);
    let _ = noop_sdk.shutdown(Duration::from_secs(1)).await;

    // 2. Candidate: local cumulative snapshot only.
    let local_sdk = match TelemetryBuilder::new(
        ResourceConfig::new(ServiceRole::Server, "1.4.6", DeploymentEnvironment::Test),
        TelemetryConfig::local_snapshot_only(),
    )
    .with_scope(scope.clone())
    .build()
    {
        Ok(s) => s,
        Err(err) => panic!("local build: {err}"),
    };
    let m_local = measure_metric_loop(
        "candidate_local_snapshot",
        &local_sdk,
        sample_count,
        BUDGET_CANDIDATE_METRIC_P99_NS,
    );
    let _ = local_sdk.shutdown(Duration::from_secs(1)).await;

    // 3. Candidate: healthy loopback OTLP sink.
    let healthy_app = Router::new()
        .route("/v1/metrics", post(|| async { StatusCode::OK }))
        .route("/v1/logs", post(|| async { StatusCode::OK }));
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

    let d_healthy = dest_id("bench-healthy");
    let healthy_cfg = TelemetryConfig::disabled()
        .with_enabled(true)
        .with_destination(DestinationConfig::otlp_http(
            d_healthy.clone(),
            OtlpHttpConfig::new(format!("http://{healthy_addr}"))
                .with_allow_insecure_loopback(true)
                .with_signals(SignalSet {
                    metrics: true,
                    logs: true,
                    traces: false,
                }),
        ))
        .with_policy(
            TelemetryClass::runtime(),
            ClassPolicy::new("live")
                .with_interval(Duration::from_secs(30))
                .with_signals(SignalSet {
                    metrics: true,
                    logs: true,
                    traces: false,
                })
                .with_destinations([d_healthy]),
        );
    let healthy_sdk = match TelemetryBuilder::new(
        ResourceConfig::new(ServiceRole::Server, "1.4.6", DeploymentEnvironment::Test),
        healthy_cfg,
    )
    .with_scope(scope.clone())
    .build()
    {
        Ok(s) => s,
        Err(err) => panic!("healthy build: {err}"),
    };
    let m_healthy = measure_metric_loop(
        "candidate_healthy_otlp",
        &healthy_sdk,
        sample_count,
        BUDGET_CANDIDATE_METRIC_P99_NS,
    );
    let _ = healthy_sdk.shutdown(Duration::from_secs(1)).await;
    healthy_srv.abort();

    // 4. Candidate: stalled loopback OTLP sink with log burst backpressure.
    let stalled_app = Router::new()
        .route(
            "/v1/metrics",
            post(|| async {
                tokio::time::sleep(Duration::from_secs(5)).await;
                StatusCode::OK
            }),
        )
        .route(
            "/v1/logs",
            post(|| async {
                tokio::time::sleep(Duration::from_secs(5)).await;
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

    let d_stalled = dest_id("bench-stalled");
    let queue_cap = 32usize;
    let stalled_cfg = TelemetryConfig::disabled()
        .with_enabled(true)
        .with_limits(SdkLimits {
            shutdown_deadline: Duration::from_millis(200),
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
                .with_limits(DestinationLimits {
                    export_timeout: Duration::from_millis(80),
                    queue_capacity: queue_cap,
                    max_batch_count: 8,
                    max_retries: 0,
                    ..DestinationLimits::default()
                }),
        ))
        .with_policy(
            TelemetryClass::runtime(),
            ClassPolicy::new("live")
                .with_interval(Duration::from_secs(30))
                .with_signals(SignalSet {
                    metrics: true,
                    logs: true,
                    traces: false,
                })
                .with_destinations([d_stalled]),
        );
    let stalled_sdk = match TelemetryBuilder::new(
        ResourceConfig::new(ServiceRole::Server, "1.4.6", DeploymentEnvironment::Test),
        stalled_cfg,
    )
    .with_scope(scope)
    .build()
    {
        Ok(s) => s,
        Err(err) => panic!("stalled build: {err}"),
    };

    let logger = match stalled_sdk.logger("nession.bench.runtime") {
        Ok(l) => l,
        Err(err) => panic!("stalled logger: {err}"),
    };
    let mut stalled_samples = Vec::with_capacity(sample_count);
    let (stalled_cpu_before_us, _) = process_usage();
    let stalled_start = Instant::now();
    for _ in 0..sample_count {
        let t0 = Instant::now();
        let mut rec = logger.create_log_record();
        rec.set_severity_number(Severity::Info);
        rec.set_body(AnyValue::from("stalled-bench-log"));
        logger.emit(rec);
        stalled_samples.push(u64::try_from(t0.elapsed().as_nanos()).unwrap_or(u64::MAX));
    }
    let stalled_elapsed = stalled_start.elapsed();
    let (stalled_cpu_after_us, stalled_peak_rss_kb) = process_usage();
    stalled_samples.sort_unstable();

    let st_status = stalled_sdk.status();
    let st_hwm = st_status
        .destinations
        .iter()
        .map(|d| d.queue_high_water)
        .max()
        .unwrap_or(0);
    let st_drops: u64 = st_status.destinations.iter().map(|d| d.dropped_items).sum();
    let st_p99 = percentile(&stalled_samples, 99);
    let st_secs = stalled_elapsed.as_secs_f64().max(1e-9);
    let m_stalled = ScenarioMeasurement {
        scenario: "candidate_stalled_otlp",
        sample_count,
        total_duration_ms: st_secs * 1_000.0,
        throughput_ops_per_sec: (sample_count as f64) / st_secs,
        p50_ns: percentile(&stalled_samples, 50),
        p95_ns: percentile(&stalled_samples, 95),
        p99_ns: st_p99,
        queue_high_water: st_hwm,
        dropped_items: st_drops,
        cpu_time_us: stalled_cpu_after_us.saturating_sub(stalled_cpu_before_us),
        peak_rss_kb: stalled_peak_rss_kb,
        budget_p99_ns: BUDGET_STALLED_PRODUCER_P99_NS,
        within_budget: st_p99 <= BUDGET_STALLED_PRODUCER_P99_NS && st_hwm <= queue_cap,
    };

    let _ = stalled_sdk.shutdown(Duration::from_millis(200)).await;
    stalled_srv.abort();

    let memory_after_kb = process_usage().1;
    let report = BenchmarkReport {
        source_crate: "nession-telemetry",
        source_version: env!("CARGO_PKG_VERSION"),
        source_sha: source_sha(),
        runner: runner_identity(),
        memory_before_kb,
        memory_after_kb,
        workload: "single-thread synchronous producer recording (counter.add / logger.emit) across disabled, local-snapshot, healthy-otlp, and stalled-otlp",
        variance_rule: VARIANCE_RULE,
        scenarios: vec![m_noop, m_local, m_healthy, m_stalled],
    };

    // The report is evidence only if it is durably bound to this exact source
    // and runner. Print one machine-readable line and write the artifact under
    // the workspace target (never a crate-relative path that can be committed).
    let line_json = match serde_json::to_string(&report) {
        Ok(json) => json,
        Err(err) => panic!("serialize benchmark report: {err}"),
    };
    let file_json = match serde_json::to_vec_pretty(&report) {
        Ok(json) => json,
        Err(err) => panic!("serialize benchmark report: {err}"),
    };
    // `CARGO_MANIFEST_DIR` is `<workspace>/crates/nession-telemetry`; the
    // workspace target directory is the child of its second ancestor. This is
    // a build output, never a checked-in test input.
    let target_dir = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
            manifest_dir
                .ancestors()
                .nth(2)
                .unwrap_or(manifest_dir)
                .join("target")
        });
    let report_path = Path::new(&target_dir).join("telemetry-sc05-benchmark.json");
    if let Some(parent) = report_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(&report_path, file_json)
        .unwrap_or_else(|err| panic!("write benchmark report: {err}"));
    println!("SC05_BENCHMARK_REPORT {line_json}");
    assert!(
        report_path.exists(),
        "the SC-05 benchmark report artifact was not written"
    );

    assert!(!report.source_sha.is_empty(), "source identity is required");
    assert!(report.runner.cores > 0, "runner identity is required");
    assert!(
        report.scenarios.iter().all(|sc| sc.sample_count >= 2_000),
        "every scenario must meet the predeclared sample count"
    );
    #[cfg(unix)]
    {
        assert!(
            report.memory_after_kb > 0,
            "peak RSS must be recorded on supported native runners"
        );
        assert!(
            report.scenarios.iter().any(|sc| sc.cpu_time_us > 0),
            "process CPU time must be recorded on supported native runners"
        );
    }

    for sc in &report.scenarios {
        assert!(
            sc.within_budget,
            "scenario '{}' exceeded predeclared budget: p99={}ns > {}ns (hwm={}, drops={})",
            sc.scenario, sc.p99_ns, sc.budget_p99_ns, sc.queue_high_water, sc.dropped_items
        );
    }
    // Under stalled sink with 2500 logs and queue_capacity 32, explicit drops must be observed.
    assert!(
        report
            .scenarios
            .iter()
            .find(|s| s.scenario == "candidate_stalled_otlp")
            .is_some_and(|s| s.dropped_items > 0 && s.queue_high_water <= queue_cap),
        "stalled sink must bound queue high-water and record explicit drops"
    );
}
