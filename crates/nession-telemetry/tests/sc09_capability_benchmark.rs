//! SC-09: Controlled baseline/candidate benchmark for #4851 Unified Telemetry
//! Capability.
//!
//! Records workload, exact source SHA, runner identity, sample count, p50/p95/p99,
//! process CPU time, RSS memory, queue/spool bounds, drops, and declares numeric
//! regression budgets before running the candidate workloads.
//! Writes artifact to `$CARGO_TARGET_DIR/telemetry-sc09-benchmark.json` (or
//! `target/telemetry-sc09-benchmark.json`).

use std::path::PathBuf;
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use axum::routing::post;
use axum::Router;
use nession_telemetry::{
    AuthMaterial, BindingOverride, ClassSet, CompiledPlan, DeliveryMode, DeploymentEnvironment,
    DestinationConfig, DestinationId, DestinationLimits, DestinationSpec, DurableSpool,
    MetricTemporality, NamedPolicy, NodeTelemetryOverride, OtlpDestinationSpec, OtlpHttpConfig,
    PolicyId, ResourceConfig, ScopeSpec, SecretString, ServiceRole, Signal, SignalSet, SpoolLimits,
    TelemetryBuilder, TelemetryClass, TelemetryConfig, TelemetryConfigDocument,
};
use serde_json::json;

const DEFAULT_SAMPLES: usize = 2_000;

fn sample_count() -> usize {
    std::env::var("NESSION_TELEMETRY_BENCH_SAMPLES")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|&n| n >= 500)
        .unwrap_or(DEFAULT_SAMPLES)
}

fn percentile_ns(sorted: &[u64], pct: f64) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let scaled = ((sorted.len() - 1) as f64 * pct / 100.0).round().max(0.0);
    let idx = format!("{scaled:.0}").parse::<usize>().unwrap_or(0);
    sorted.get(idx.min(sorted.len() - 1)).copied().unwrap_or(0)
}

#[cfg(unix)]
fn process_cpu_and_rss() -> (u64, u64) {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::zeroed();
    // SAFETY: valid writable rusage pointer for RUSAGE_SELF.
    let rc = unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) };
    if rc != 0 {
        return (0, 0);
    }
    // SAFETY: initialized when rc == 0.
    let u = unsafe { usage.assume_init() };
    let user_us = u64::try_from(u.ru_utime.tv_sec)
        .unwrap_or(0)
        .saturating_mul(1_000_000)
        .saturating_add(u64::try_from(u.ru_utime.tv_usec).unwrap_or(0));
    let sys_us = u64::try_from(u.ru_stime.tv_sec)
        .unwrap_or(0)
        .saturating_mul(1_000_000)
        .saturating_add(u64::try_from(u.ru_stime.tv_usec).unwrap_or(0));
    let rss = u64::try_from(u.ru_maxrss.max(0)).unwrap_or(0);
    (user_us.saturating_add(sys_us), rss)
}

#[cfg(not(unix))]
fn process_cpu_and_rss() -> (u64, u64) {
    (0, 0)
}

fn run_loop<F: FnMut(usize)>(samples: usize, mut f: F) -> (u64, u64, u64, u64, u64) {
    let (cpu_before, _) = process_cpu_and_rss();
    let mut lats = Vec::with_capacity(samples);
    for i in 0..samples {
        let t0 = Instant::now();
        f(i);
        lats.push(u64::try_from(t0.elapsed().as_nanos()).unwrap_or(u64::MAX));
    }
    let (cpu_after, rss_after) = process_cpu_and_rss();
    lats.sort_unstable();
    (
        percentile_ns(&lats, 50.0),
        percentile_ns(&lats, 95.0),
        percentile_ns(&lats, 99.0),
        cpu_after.saturating_sub(cpu_before),
        rss_after,
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sc09_controlled_capability_benchmark() -> Result<(), Box<dyn std::error::Error>> {
    let samples = sample_count();

    // Declared numerical regression budgets (debug-safe ceilings, evaluated BEFORE running).
    let budgets = json!({
        "baseline_noop_p99_ns": 50_000u64,
        "candidate_hotswap_snapshot_p99_ns": 250_000u64,
        "candidate_healthy_otlp_p99_ns": 250_000u64,
        "candidate_stalled_otlp_p99_ns": 500_000u64,
        "max_queue_capacity": 64usize,
        "max_queue_high_water_with_inflight": 65usize,
        "max_spool_entries": 32usize
    });

    let scope = ScopeSpec::new(
        "nession.ws.bench",
        "1.0.0",
        ClassSet::new([TelemetryClass::runtime(), TelemetryClass::business()])?,
        SignalSet::ALL,
    );

    // 1. Baseline disabled no-op.
    let disabled = TelemetryBuilder::new(
        ResourceConfig::new(ServiceRole::Server, "1.7.0", DeploymentEnvironment::Test),
        TelemetryConfig::disabled(),
    )
    .with_scope(scope.clone())
    .build()?;
    let disabled_counter = disabled
        .meter("nession.ws.bench")?
        .u64_counter("bench.ops")
        .build();
    let (b_p50, b_p95, b_p99, b_cpu, b_rss) = run_loop(samples, |_| {
        disabled_counter.add(1, &[]);
    });

    // 2. Candidate dynamic hot-swap + cumulative snapshot (zero external backend).
    let mut doc = TelemetryConfigDocument {
        enabled: true,
        ..Default::default()
    };
    let mem_id = DestinationId::parse("local-mem")?;
    doc.destinations.insert(
        mem_id.clone(),
        DestinationSpec::memory(mem_id.clone(), "Local Memory", 256),
    );
    let pol_id = PolicyId::parse("live-local")?;
    doc.policies.insert(
        pol_id.clone(),
        NamedPolicy::new(pol_id.clone(), "Live Local")
            .with_enabled(true)
            .with_local_snapshot(true)
            .with_signals(SignalSet::METRICS)
            .with_delivery(DeliveryMode::BestEffort)
            .with_destinations([mem_id]),
    );
    doc.node_overrides.insert(
        "bench-node".to_owned(),
        NodeTelemetryOverride {
            bindings: [(
                TelemetryClass::runtime(),
                BindingOverride::Override { policy_id: pol_id },
            )]
            .into_iter()
            .collect(),
            destination_overrides: Default::default(),
        },
    );
    let plan =
        CompiledPlan::compile_for_node(&doc, "bench-node", std::slice::from_ref(&scope), &[])?;
    let _ = disabled.apply_plan(1, plan).await?;
    let (h_p50, h_p95, h_p99, h_cpu, h_rss) = run_loop(samples, |_| {
        disabled_counter.add(1, &[]);
    });
    let snap = disabled.snapshot();
    assert!(!snap.metrics.is_empty());

    // 3. Healthy local OTLP receiver.
    let healthy_app = Router::new()
        .route("/v1/metrics", post(|| async { StatusCode::OK }))
        .route("/v1/logs", post(|| async { StatusCode::OK }))
        .route("/v1/traces", post(|| async { StatusCode::OK }));
    let healthy_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let healthy_addr = healthy_listener.local_addr()?;
    let healthy_srv = tokio::spawn(async move {
        let _ = axum::serve(healthy_listener, healthy_app).await;
    });

    let healthy_dest = DestinationId::parse("healthy-otlp")?;
    let healthy_cfg = TelemetryConfig::disabled()
        .with_enabled(true)
        .with_destination(DestinationConfig::otlp_http(
            healthy_dest.clone(),
            OtlpHttpConfig::new(format!("http://{healthy_addr}"))
                .with_allow_insecure_loopback(true)
                .with_auth(AuthMaterial::BearerToken(SecretString::new("bench-token")))
                .with_limits(DestinationLimits {
                    queue_capacity: 64,
                    export_timeout: Duration::from_millis(500),
                    ..DestinationLimits::default()
                }),
        ))
        .with_policy(
            TelemetryClass::runtime(),
            nession_telemetry::ClassPolicy::new("rt")
                .with_interval(Duration::from_millis(200))
                .with_destinations([healthy_dest.clone()]),
        )
        .with_policy(
            TelemetryClass::business(),
            nession_telemetry::ClassPolicy::disabled("biz"),
        );
    let healthy_tel = TelemetryBuilder::new(
        ResourceConfig::new(ServiceRole::Agent, "1.7.0", DeploymentEnvironment::Test),
        healthy_cfg,
    )
    .with_scope(scope.clone())
    .build()?;
    let healthy_counter = healthy_tel
        .meter("nession.ws.bench")?
        .u64_counter("bench.healthy")
        .build();
    let (ho_p50, ho_p95, ho_p99, ho_cpu, ho_rss) = run_loop(samples, |_| {
        healthy_counter.add(1, &[]);
    });
    let _ = healthy_tel.shutdown(Duration::from_secs(2)).await;
    healthy_srv.abort();

    // 4. Stalled OTLP receiver (80ms delay) + bounded queue & bounded durable spool.
    let stalled_app = Router::new()
        .route(
            "/v1/metrics",
            post(|| async {
                tokio::time::sleep(Duration::from_millis(80)).await;
                StatusCode::SERVICE_UNAVAILABLE
            }),
        )
        .route(
            "/v1/logs",
            post(|| async {
                tokio::time::sleep(Duration::from_millis(80)).await;
                StatusCode::SERVICE_UNAVAILABLE
            }),
        );
    let stalled_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let stalled_addr = stalled_listener.local_addr()?;
    let stalled_srv = tokio::spawn(async move {
        let _ = axum::serve(stalled_listener, stalled_app).await;
    });

    let stalled_dest = DestinationId::parse("stalled-otlp")?;
    let stalled_cfg = TelemetryConfig::disabled()
        .with_enabled(true)
        .with_destination(DestinationConfig::otlp_http(
            stalled_dest.clone(),
            OtlpHttpConfig::new(format!("http://{stalled_addr}"))
                .with_allow_insecure_loopback(true)
                .with_signals(SignalSet::METRICS.union(SignalSet::LOGS))
                .with_temporality(MetricTemporality::Cumulative)
                .with_limits(DestinationLimits {
                    queue_capacity: 64,
                    export_timeout: Duration::from_millis(40),
                    max_retries: 0,
                    ..DestinationLimits::default()
                }),
        ))
        .with_policy(
            TelemetryClass::runtime(),
            nession_telemetry::ClassPolicy::new("rt-stalled")
                .with_interval(Duration::from_millis(20))
                .with_signals(SignalSet::METRICS.union(SignalSet::LOGS))
                .with_destinations([stalled_dest.clone()]),
        )
        .with_policy(
            TelemetryClass::business(),
            nession_telemetry::ClassPolicy::disabled("biz"),
        );
    let stalled_tel = TelemetryBuilder::new(
        ResourceConfig::new(ServiceRole::Agent, "1.7.0", DeploymentEnvironment::Test),
        stalled_cfg,
    )
    .with_scope(scope)
    .build()?;
    let stalled_counter = stalled_tel
        .meter("nession.ws.bench")?
        .u64_counter("bench.stalled")
        .build();
    let stalled_logger = stalled_tel.logger("nession.ws.bench")?;
    let (so_p50, so_p95, so_p99, so_cpu, so_rss) = run_loop(samples, |_| {
        stalled_counter.add(1, &[]);
        use opentelemetry::logs::{LogRecord as _, Logger as _};
        let mut rec = stalled_logger.create_log_record();
        rec.set_body("hot-path-event".into());
        stalled_logger.emit(rec);
    });
    tokio::time::sleep(Duration::from_millis(80)).await;
    let stalled_status = stalled_tel.status();
    let stalled_dest_status = stalled_status.destinations.first();
    let queue_high_water = stalled_dest_status.map_or(0, |d| d.queue_high_water);
    let dropped_items = stalled_dest_status.map_or(0, |d| d.dropped_items);
    let _ = stalled_tel.shutdown(Duration::from_secs(2)).await;
    stalled_srv.abort();

    // Verify bounded SQLite durable spool cap under exhaustion.
    let spool = DurableSpool::open_in_memory(SpoolLimits {
        max_entries: 32,
        max_bytes: 64 * 1024,
        max_batch_items: 16,
        lease_timeout_ms: 5_000,
    })?;
    for i in 0..40 {
        let _ = spool.enqueue(
            "stalled-otlp",
            1,
            Signal::Logs,
            format!("batch-{i}").as_bytes(),
        );
    }
    let spool_stats = spool.stats()?;
    assert!(spool_stats.pending_entries <= 32);
    assert!(spool_stats.exhausted_rejects > 0);

    // Ensure OTLP destination spec validates cleanly (compile sanity).
    let _ = OtlpDestinationSpec::new(format!("http://{healthy_addr}"))
        .with_allow_insecure_loopback(true);

    let source_sha = std::env::var("GITHUB_SHA")
        .or_else(|_| std::env::var("CI_COMMIT_SHA"))
        .unwrap_or_else(|_| "local".to_owned());

    let report = json!({
        "schema_version": 1,
        "source_sha": source_sha,
        "runner": {
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "crate_version": env!("CARGO_PKG_VERSION")
        },
        "sample_count": samples,
        "budgets": budgets,
        "results": {
            "baseline_noop": { "p50_ns": b_p50, "p95_ns": b_p95, "p99_ns": b_p99, "cpu_us": b_cpu, "max_rss": b_rss },
            "candidate_hotswap_snapshot": { "p50_ns": h_p50, "p95_ns": h_p95, "p99_ns": h_p99, "cpu_us": h_cpu, "max_rss": h_rss },
            "candidate_healthy_otlp": { "p50_ns": ho_p50, "p95_ns": ho_p95, "p99_ns": ho_p99, "cpu_us": ho_cpu, "max_rss": ho_rss },
            "candidate_stalled_otlp": {
                "p50_ns": so_p50, "p95_ns": so_p95, "p99_ns": so_p99, "cpu_us": so_cpu, "max_rss": so_rss,
                "queue_high_water": queue_high_water,
                "dropped_items": dropped_items
            },
            "spool_bounds": spool_stats
        }
    });

    println!("SC09_BENCHMARK_REPORT {report}");
    let target_dir = std::env::var("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target"));
    let _ = std::fs::create_dir_all(&target_dir);
    let out_path = target_dir.join("telemetry-sc09-benchmark.json");
    std::fs::write(&out_path, serde_json::to_string_pretty(&report)?)?;

    // One item can be concurrently observed as dequeued/in-flight right as the next
    // `try_reserve()` succeeds on a 64-slot mpsc channel (64 queued + 1 racing).
    assert!(
        queue_high_water <= 65,
        "queue high water exceeded bound: {queue_high_water}"
    );
    assert!(dropped_items > 0, "stalled sink must account dropped items");
    assert!(
        b_p99 <= 50_000,
        "baseline_noop p99 exceeded budget: {b_p99}"
    );
    assert!(
        h_p99 <= 250_000,
        "candidate_hotswap_snapshot p99 exceeded budget: {h_p99}"
    );
    assert!(
        ho_p99 <= 250_000,
        "candidate_healthy_otlp p99 exceeded budget: {ho_p99}"
    );
    assert!(
        so_p99 <= 500_000,
        "candidate_stalled_otlp p99 exceeded budget: {so_p99}"
    );

    Ok(())
}
