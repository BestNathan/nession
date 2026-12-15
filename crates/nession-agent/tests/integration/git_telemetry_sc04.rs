//! `#4505` SC-04: Exact-head Git/GitHub typed lifecycle adapter regression
//! fixtures through the shared native `nession-telemetry` SDK (`nession.git.capability`).
//!
//! Proves:
//! - `#4459` typed guard semantics (`OperationGuard`, `SubprocessGuard`,
//!   `RequestGuard`, `ApiGuard`) including success, error, timeout, and
//!   drop-on-cancellation (active gauge returns to 0.0).
//! - Cache hit/miss, coalescing, admission rejection, mutation conflict, and
//!   subprocess/API duration histograms in seconds (`unit = "s"`).
//! - Single emitted observation per owner event (exact 1:1 count; zero duplicate
//!   emission into legacy `nession_runtime::metrics`).
//! - Bounded attributes (no paths, tokens, or identifiers) and disabled/no-op
//!   behavior.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use nession_agent::git_telemetry::{git_capability_scope_spec, RuntimeGitTelemetry};
use nession_git::telemetry::{
    GitCommandClass, GitLayer, GitOperation, GitOutcome, GitReason, GitTelemetry, OperationGuard,
    SubprocessGuard,
};
use nession_github::telemetry::{
    ApiGuard, CacheOutcome, GithubOperation, GithubTelemetry, RequestGuard,
};
use nession_runtime::metrics::{self, Metric, MetricSink};
use nession_telemetry::{
    DeploymentEnvironment, ServiceRole, ShutdownDisposition, SnapshotMetricData, SnapshotQuality,
    TelemetryRuntimeConfig,
};

struct CountingLegacySink(Arc<AtomicUsize>);

impl MetricSink for CountingLegacySink {
    fn record(&self, metric: Metric) {
        if metric.name.starts_with("nession_git_") {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
}

struct InstalledLegacySink;

impl Drop for InstalledLegacySink {
    fn drop(&mut self) {
        metrics::set_sink(None);
    }
}

fn has_attrs(attrs: &[(String, String)], expected: &[(&str, &str)]) -> bool {
    expected
        .iter()
        .all(|(k, v)| attrs.iter().any(|(ak, av)| ak == k && av == v))
}

fn counter_value(
    snap: &nession_telemetry::TelemetrySnapshot,
    name: &str,
    expected_attrs: &[(&str, &str)],
) -> f64 {
    let Some(metric) = snap.metrics.iter().find(|m| m.name == name) else {
        return 0.0;
    };
    match &metric.data {
        SnapshotMetricData::Sum { points, .. } => points
            .iter()
            .filter(|p| has_attrs(&p.attributes, expected_attrs))
            .map(|p| p.value)
            .sum(),
        other => panic!("expected sum counter for {name}, got {other:?}"),
    }
}

fn histogram_count(
    snap: &nession_telemetry::TelemetrySnapshot,
    name: &str,
    expected_attrs: &[(&str, &str)],
) -> u64 {
    let Some(metric) = snap.metrics.iter().find(|m| m.name == name) else {
        return 0;
    };
    match &metric.data {
        SnapshotMetricData::Histogram { points, .. } => points
            .iter()
            .filter(|p| has_attrs(&p.attributes, expected_attrs))
            .map(|p| p.count)
            .sum(),
        other => panic!("expected histogram for {name}, got {other:?}"),
    }
}

fn gauge_value(snap: &nession_telemetry::TelemetrySnapshot, name: &str) -> Option<f64> {
    let metric = snap.metrics.iter().find(|m| m.name == name)?;
    match &metric.data {
        SnapshotMetricData::Gauge { points, .. } => points.last().map(|p| p.value),
        other => panic!("expected gauge for {name}, got {other:?}"),
    }
}

#[tokio::test]
async fn sc04_git_github_typed_guards_single_observation_units_and_cancellation() {
    // Serialize process-global `nession_runtime::metrics` sink installation with
    // sibling integration tests (`git_telemetry`) and always restore on drop.
    let _sink_lock = crate::METRIC_SINK_LOCK.lock().await;
    // Install a legacy sink to prove RuntimeGitTelemetry::with_telemetry NEVER
    // double-emits into nession_runtime::metrics.
    let legacy_count = Arc::new(AtomicUsize::new(0));
    metrics::set_sink(Some(Arc::new(CountingLegacySink(Arc::clone(
        &legacy_count,
    )))));
    let installed_sink = InstalledLegacySink;

    let cfg = TelemetryRuntimeConfig {
        enabled: true,
        local_snapshot: true,
        endpoint: None,
        environment: DeploymentEnvironment::Test,
        ..Default::default()
    };
    let telemetry = cfg
        .build(
            ServiceRole::Agent,
            env!("CARGO_PKG_VERSION"),
            Some("agent-sc04".to_owned()),
            vec![git_capability_scope_spec()],
        )
        .expect("build Telemetry");

    let adapter =
        Arc::new(RuntimeGitTelemetry::with_telemetry(&telemetry).expect("build git adapter"));
    let git_tel: Arc<dyn GitTelemetry> = adapter.clone();
    let github_tel: Arc<dyn GithubTelemetry> = adapter.clone();

    // 1. Typed OperationGuard: success, error, timeout, and drop-cancellation.
    {
        let mut g = OperationGuard::new(Arc::clone(&git_tel), GitOperation::Status);
        g.finish(GitOutcome::Success);
    }
    {
        let mut g = OperationGuard::new(Arc::clone(&git_tel), GitOperation::Diff);
        g.finish(GitOutcome::Error);
    }
    {
        let mut g = OperationGuard::new(Arc::clone(&git_tel), GitOperation::Log);
        g.finish(GitOutcome::Timeout);
    }
    {
        // Drop without finish -> must record `cancelled` once.
        let _cancelled = OperationGuard::new(Arc::clone(&git_tel), GitOperation::Preview);
    }

    // 2. Typed SubprocessGuard: active gauge increments to 1, then drops back to 0
    //    both on normal finish and on drop-cancellation.
    {
        let mut g = SubprocessGuard::started(
            Arc::clone(&git_tel),
            GitCommandClass::Status,
            Instant::now(),
        );
        let mid_snap = telemetry.snapshot();
        assert_eq!(
            gauge_value(&mid_snap, "nession_git_subprocess_active"),
            Some(1.0),
            "active gauge must observe 1.0 while subprocess guard is alive"
        );
        g.finish(GitOutcome::Success);
    }
    {
        // Timeout + drop-cancellation must both decrement active gauge back to 0.0.
        let mut g_timeout =
            SubprocessGuard::started(Arc::clone(&git_tel), GitCommandClass::Diff, Instant::now());
        g_timeout.finish(GitOutcome::Timeout);
        let _g_cancelled =
            SubprocessGuard::started(Arc::clone(&git_tel), GitCommandClass::Log, Instant::now());
    }

    // 3. Admission rejection, mutation conflict, and coalescing counters.
    git_tel.admission_rejected(GitReason::Overload);
    git_tel.mutation_conflict(GitReason::StalePrecondition);
    git_tel.query_coalesced(GitLayer::Agent);

    // 4. GitHub RequestGuard, ApiGuard (including drop-cancellation), cache hit/miss.
    {
        let mut g = RequestGuard::new(Arc::clone(&github_tel), GithubOperation::Repository);
        g.finish(GitOutcome::Success);
    }
    {
        let _cancelled = RequestGuard::new(Arc::clone(&github_tel), GithubOperation::Issues);
    }
    {
        let mut g = ApiGuard::new(Arc::clone(&github_tel), GithubOperation::PullRequests);
        g.finish(GitOutcome::Success);
    }
    {
        let _cancelled = ApiGuard::new(Arc::clone(&github_tel), GithubOperation::Workflows);
    }
    github_tel.cache_request(CacheOutcome::Hit);
    github_tel.cache_request(CacheOutcome::Miss);
    github_tel.query_coalesced(GitLayer::Server);

    // Wait past snapshot_min_interval (100ms) so snapshot reads fresh values.
    tokio::time::sleep(Duration::from_millis(120)).await;
    let snap = telemetry.snapshot();
    assert_eq!(snap.quality, SnapshotQuality::Available);

    // Zero duplicate emission into legacy sink!
    drop(installed_sink);
    assert_eq!(
        legacy_count.load(Ordering::SeqCst),
        0,
        "native SDK Git adapter must NEVER emit into legacy nession_runtime::metrics sink"
    );

    // Verify exact 1:1 observation counts and bounded labels.
    assert_eq!(
        counter_value(
            &snap,
            "nession_git_requests_total",
            &[("operation", "git.status"), ("result", "success")]
        ),
        1.0
    );
    assert_eq!(
        counter_value(
            &snap,
            "nession_git_requests_total",
            &[("operation", "git.diff"), ("result", "error")]
        ),
        1.0
    );
    assert_eq!(
        counter_value(
            &snap,
            "nession_git_requests_total",
            &[("operation", "git.log"), ("result", "timeout")]
        ),
        1.0
    );
    assert_eq!(
        counter_value(
            &snap,
            "nession_git_requests_total",
            &[("operation", "git.preview"), ("result", "cancelled")]
        ),
        1.0
    );
    assert_eq!(
        counter_value(
            &snap,
            "nession_git_requests_total",
            &[("operation", "github.repository"), ("result", "success")]
        ),
        1.0
    );
    assert_eq!(
        counter_value(
            &snap,
            "nession_git_requests_total",
            &[("operation", "github.issues"), ("result", "cancelled")]
        ),
        1.0
    );
    assert_eq!(
        histogram_count(
            &snap,
            "nession_git_request_duration_seconds",
            &[("operation", "git.preview"), ("result", "cancelled")]
        ),
        1
    );
    assert_eq!(
        counter_value(
            &snap,
            "nession_git_subprocess_total",
            &[("command_class", "status"), ("result", "success")]
        ),
        1.0
    );
    assert_eq!(
        counter_value(
            &snap,
            "nession_git_subprocess_total",
            &[("command_class", "diff"), ("result", "timeout")]
        ),
        1.0
    );
    assert_eq!(
        counter_value(
            &snap,
            "nession_git_subprocess_total",
            &[("command_class", "log"), ("result", "cancelled")]
        ),
        1.0
    );
    assert_eq!(
        gauge_value(&snap, "nession_git_subprocess_active"),
        Some(0.0),
        "active gauge must return to 0.0 after all guards finish or cancel"
    );
    assert_eq!(
        counter_value(
            &snap,
            "nession_git_admission_rejected_total",
            &[("reason", "overload")]
        ),
        1.0
    );
    assert_eq!(
        counter_value(
            &snap,
            "nession_git_mutation_conflicts_total",
            &[("reason", "stale_precondition")]
        ),
        1.0
    );
    assert_eq!(
        counter_value(
            &snap,
            "nession_git_query_coalesced_total",
            &[("layer", "agent")]
        ),
        1.0
    );
    assert_eq!(
        counter_value(
            &snap,
            "nession_git_query_coalesced_total",
            &[("layer", "server")]
        ),
        1.0
    );
    assert_eq!(
        counter_value(
            &snap,
            "nession_git_github_cache_requests_total",
            &[("result", "hit")]
        ),
        1.0
    );
    assert_eq!(
        counter_value(
            &snap,
            "nession_git_github_cache_requests_total",
            &[("result", "miss")]
        ),
        1.0
    );
    assert_eq!(
        counter_value(
            &snap,
            "nession_git_github_api_requests_total",
            &[("operation", "github.pull_requests"), ("result", "success")]
        ),
        1.0
    );
    assert_eq!(
        counter_value(
            &snap,
            "nession_git_github_api_requests_total",
            &[("operation", "github.workflows"), ("result", "cancelled")]
        ),
        1.0
    );
    assert_eq!(
        histogram_count(
            &snap,
            "nession_git_github_api_duration_seconds",
            &[("operation", "github.workflows"), ("result", "cancelled")]
        ),
        1
    );

    // Verify exact UCUM units and scope ownership across all emitted Git metrics.
    for metric in &snap.metrics {
        assert_eq!(metric.scope, "nession.git.capability");
        if metric.name.ends_with("_seconds") {
            assert_eq!(
                metric.unit, "s",
                "duration metric {} must have unit 's'",
                metric.name
            );
        } else {
            assert_eq!(
                metric.unit, "1",
                "count/gauge metric {} must have unit '1'",
                metric.name
            );
        }
    }

    assert_eq!(
        telemetry.shutdown(Duration::from_secs(2)).await,
        ShutdownDisposition::Completed
    );
}

#[tokio::test]
async fn sc04_git_github_adapter_disabled_noop_behavior() {
    let disabled_cfg = TelemetryRuntimeConfig::default();
    assert!(!disabled_cfg.enabled);
    let telemetry = disabled_cfg
        .build(
            ServiceRole::Agent,
            env!("CARGO_PKG_VERSION"),
            None,
            vec![git_capability_scope_spec()],
        )
        .expect("build disabled Telemetry");

    let adapter =
        Arc::new(RuntimeGitTelemetry::with_telemetry(&telemetry).expect("build noop adapter"));
    let git_tel: Arc<dyn GitTelemetry> = adapter.clone();
    let github_tel: Arc<dyn GithubTelemetry> = adapter;

    OperationGuard::new(Arc::clone(&git_tel), GitOperation::Status).finish(GitOutcome::Success);
    SubprocessGuard::started(
        Arc::clone(&git_tel),
        GitCommandClass::Status,
        Instant::now(),
    )
    .finish(GitOutcome::Success);
    RequestGuard::new(Arc::clone(&github_tel), GithubOperation::Repository)
        .finish(GitOutcome::Success);
    github_tel.cache_request(CacheOutcome::Hit);

    assert_eq!(telemetry.snapshot().quality, SnapshotQuality::Disabled);
    assert!(telemetry.snapshot().metrics.is_empty());
    assert_eq!(
        telemetry.shutdown(Duration::from_secs(1)).await,
        ShutdownDisposition::Disabled
    );
}
