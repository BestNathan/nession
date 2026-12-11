//! The Agent's adapter from provider telemetry events to the canonical metric
//! contract (`#4459` / `#4505`).
//!
//! `nession-git` and `nession-github` deliberately do not link
//! `nession-runtime` or `nession-telemetry`. They emit closed-enum events
//! through their own observer traits; this adapter — composed by the Agent —
//! translates them into bounded attributes and records them through the shared
//! native [`nession_telemetry::Telemetry`] SDK (`nession.git.capability` scope)
//! with zero duplicate emission.
//!
//! Every translation is an exhaustive `match` on the provider enum, so adding a
//! provider operation without a metric label is a compile error rather than a
//! silent `Other` series. No method accepts a string.

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Mutex;

use nession_git::telemetry::{
    GitCommandClass as ProviderCommandClass, GitLayer as ProviderLayer,
    GitOperation as ProviderOperation, GitOutcome as ProviderOutcome, GitReason as ProviderReason,
    GitTelemetry,
};
use nession_github::telemetry::{
    CacheOutcome, GithubOperation as ProviderGithubOperation, GithubTelemetry,
};
use nession_runtime::metrics::{
    self, CommandClass as MetricCommandClass, Labels, LayerKind, OperationKind, ReasonKind,
    ResultKind,
};
use nession_telemetry::{
    ClassSet, Counter, Gauge, Histogram, InstrumentDecl, InstrumentKind, InstrumentUnit, KeyValue,
    ScopeSpec, SignalSet, Telemetry, TelemetryClass, TelemetryError,
};

/// Canonical OpenTelemetry instrumentation scope name for Git/GitHub Capability V2 (`#4459` / `#4505`).
pub const GIT_CAPABILITY_SCOPE_NAME: &str = "nession.git.capability";

/// Build the canonical [`ScopeSpec`] for `nession.git.capability` (`ClassSet = [business]`).
pub fn git_capability_scope_spec() -> ScopeSpec {
    ScopeSpec::new(
        GIT_CAPABILITY_SCOPE_NAME,
        env!("CARGO_PKG_VERSION"),
        ClassSet::single(TelemetryClass::business()),
        SignalSet::ALL,
    )
    .with_instrument(InstrumentDecl::new(
        "nession_git_requests_total",
        InstrumentKind::Counter,
        InstrumentUnit::Count,
        "Git business requests answered, by bounded operation and result",
    ))
    .with_instrument(InstrumentDecl::new(
        "nession_git_request_duration_seconds",
        InstrumentKind::Histogram,
        InstrumentUnit::Second,
        "Git business request duration, in seconds",
    ))
    .with_instrument(InstrumentDecl::new(
        "nession_git_subprocess_total",
        InstrumentKind::Counter,
        InstrumentUnit::Count,
        "actual git child invocations, by bounded command class and result",
    ))
    .with_instrument(InstrumentDecl::new(
        "nession_git_subprocess_active",
        InstrumentKind::Gauge,
        InstrumentUnit::Count,
        "git children currently running, reported at each start and finish",
    ))
    .with_instrument(InstrumentDecl::new(
        "nession_git_subprocess_duration_seconds",
        InstrumentKind::Histogram,
        InstrumentUnit::Second,
        "git child invocation duration, in seconds",
    ))
    .with_instrument(InstrumentDecl::new(
        "nession_git_admission_rejected_total",
        InstrumentKind::Counter,
        InstrumentUnit::Count,
        "Git requests rejected before execution, by bounded reason",
    ))
    .with_instrument(InstrumentDecl::new(
        "nession_git_query_coalesced_total",
        InstrumentKind::Counter,
        InstrumentUnit::Count,
        "Git queries served by an in-flight coalescing layer, by layer",
    ))
    .with_instrument(InstrumentDecl::new(
        "nession_git_mutation_conflicts_total",
        InstrumentKind::Counter,
        InstrumentUnit::Count,
        "Git mutations refused by a precondition or external-change conflict, by reason",
    ))
    .with_instrument(InstrumentDecl::new(
        "nession_git_github_cache_requests_total",
        InstrumentKind::Counter,
        InstrumentUnit::Count,
        "GitHub read cache outcomes, by bounded result (hit/miss)",
    ))
    .with_instrument(InstrumentDecl::new(
        "nession_git_github_api_requests_total",
        InstrumentKind::Counter,
        InstrumentUnit::Count,
        "GitHub API requests, by bounded operation and result",
    ))
    .with_instrument(InstrumentDecl::new(
        "nession_git_github_api_duration_seconds",
        InstrumentKind::Histogram,
        InstrumentUnit::Second,
        "GitHub API request duration, in seconds",
    ))
}

#[derive(Debug)]
struct NativeGitInstruments {
    requests_total: Counter<u64>,
    request_duration_seconds: Histogram<f64>,
    subprocess_total: Counter<u64>,
    subprocess_active: Gauge<f64>,
    subprocess_duration_seconds: Histogram<f64>,
    admission_rejected_total: Counter<u64>,
    query_coalesced_total: Counter<u64>,
    mutation_conflicts_total: Counter<u64>,
    github_cache_requests_total: Counter<u64>,
    github_api_requests_total: Counter<u64>,
    github_api_duration_seconds: Histogram<f64>,
}

impl NativeGitInstruments {
    fn new(telemetry: &Telemetry) -> Result<Self, TelemetryError> {
        let meter = telemetry.meter(GIT_CAPABILITY_SCOPE_NAME)?;
        Ok(Self {
            requests_total: meter
                .u64_counter("nession_git_requests_total")
                .with_unit("1")
                .with_description("Git business requests answered, by bounded operation and result")
                .build(),
            request_duration_seconds: meter
                .f64_histogram("nession_git_request_duration_seconds")
                .with_unit("s")
                .with_description("Git business request duration, in seconds")
                .build(),
            subprocess_total: meter
                .u64_counter("nession_git_subprocess_total")
                .with_unit("1")
                .with_description(
                    "actual git child invocations, by bounded command class and result",
                )
                .build(),
            subprocess_active: meter
                .f64_gauge("nession_git_subprocess_active")
                .with_unit("1")
                .with_description(
                    "git children currently running, reported at each start and finish",
                )
                .build(),
            subprocess_duration_seconds: meter
                .f64_histogram("nession_git_subprocess_duration_seconds")
                .with_unit("s")
                .with_description("git child invocation duration, in seconds")
                .build(),
            admission_rejected_total: meter
                .u64_counter("nession_git_admission_rejected_total")
                .with_unit("1")
                .with_description("Git requests rejected before execution, by bounded reason")
                .build(),
            query_coalesced_total: meter
                .u64_counter("nession_git_query_coalesced_total")
                .with_unit("1")
                .with_description(
                    "Git queries served by an in-flight coalescing layer, by layer",
                )
                .build(),
            mutation_conflicts_total: meter
                .u64_counter("nession_git_mutation_conflicts_total")
                .with_unit("1")
                .with_description(
                    "Git mutations refused by a precondition or external-change conflict, by reason",
                )
                .build(),
            github_cache_requests_total: meter
                .u64_counter("nession_git_github_cache_requests_total")
                .with_unit("1")
                .with_description("GitHub read cache outcomes, by bounded result (hit/miss)")
                .build(),
            github_api_requests_total: meter
                .u64_counter("nession_git_github_api_requests_total")
                .with_unit("1")
                .with_description("GitHub API requests, by bounded operation and result")
                .build(),
            github_api_duration_seconds: meter
                .f64_histogram("nession_git_github_api_duration_seconds")
                .with_unit("s")
                .with_description("GitHub API request duration, in seconds")
                .build(),
        })
    }
}

#[derive(Debug)]
enum GitTelemetryBackend {
    /// Production path (`#4505`): records exclusively through the shared native
    /// OpenTelemetry SDK (`nession.git.capability` scope).
    Native(NativeGitInstruments),
    /// Disabled telemetry path: zero-cost no-op.
    Noop,
    /// Legacy fallback for pre-#4505 `nession_runtime::metrics::MetricSink` fixtures.
    LegacyRuntimeSink,
}

/// One adapter instance per Agent. The active-child gauge is a process fact,
/// so the adapter owns its count; `record` emits the current value at each
/// start and finish.
///
/// `gauge_order` serializes the count update with the gauge sample. Without it,
/// two threads can interleave `fetch_add` and `record` and leave the last
/// emitted sample stale (a start records 1 after another operation already
/// recorded 0). The lock is held only for an atomic update and one
/// non-blocking sink call; it is not on any Git command's critical path.
#[derive(Debug)]
pub struct RuntimeGitTelemetry {
    active_children: AtomicI64,
    gauge_order: Mutex<()>,
    backend: GitTelemetryBackend,
}

impl Default for RuntimeGitTelemetry {
    fn default() -> Self {
        Self::new()
    }
}

impl RuntimeGitTelemetry {
    /// Construct a legacy `nession_runtime::metrics` sink adapter (used by
    /// historical `#4459` baseline fixtures). Production Agent composition uses
    /// [`Self::with_telemetry`].
    pub fn new() -> Self {
        Self {
            active_children: AtomicI64::new(0),
            gauge_order: Mutex::new(()),
            backend: GitTelemetryBackend::LegacyRuntimeSink,
        }
    }

    /// Construct the production adapter backed by the shared [`Telemetry`] SDK.
    ///
    /// When `telemetry` is disabled, returns a true no-op adapter. When enabled,
    /// caches native OTel instruments once for the adapter lifetime and never
    /// emits to the legacy `nession_runtime::metrics` sink (preventing duplicate
    /// measurements).
    pub fn with_telemetry(telemetry: &Telemetry) -> Result<Self, TelemetryError> {
        let backend = if telemetry.is_enabled() {
            GitTelemetryBackend::Native(NativeGitInstruments::new(telemetry)?)
        } else {
            GitTelemetryBackend::Noop
        };
        Ok(Self {
            active_children: AtomicI64::new(0),
            gauge_order: Mutex::new(()),
            backend,
        })
    }

    fn active(&self, delta: i64) {
        let _order = self
            .gauge_order
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let previous = self.active_children.fetch_add(delta, Ordering::SeqCst);
        let current = previous.saturating_add(delta).max(0);
        match &self.backend {
            GitTelemetryBackend::Native(native) => {
                native.subprocess_active.record(current as f64, &[]);
            }
            GitTelemetryBackend::Noop => {}
            GitTelemetryBackend::LegacyRuntimeSink => {
                metrics::gauge(
                    "nession_git_subprocess_active",
                    Labels::new(),
                    current as f64,
                );
            }
        }
    }
}

fn operation(operation: ProviderOperation) -> OperationKind {
    match operation {
        ProviderOperation::Status => OperationKind::GitStatus,
        ProviderOperation::Diff => OperationKind::GitDiff,
        ProviderOperation::Preview => OperationKind::GitPreview,
        ProviderOperation::Root => OperationKind::GitRoot,
        ProviderOperation::Log => OperationKind::GitLog,
        ProviderOperation::Commit => OperationKind::GitCommit,
        ProviderOperation::Branches => OperationKind::GitBranches,
        ProviderOperation::Worktrees => OperationKind::GitWorktrees,
        ProviderOperation::Stage => OperationKind::GitStage,
        ProviderOperation::Unstage => OperationKind::GitUnstage,
        ProviderOperation::CreateCommit => OperationKind::GitCreateCommit,
    }
}

fn github_operation(operation: ProviderGithubOperation) -> OperationKind {
    match operation {
        ProviderGithubOperation::Repository => OperationKind::GithubRepository,
        ProviderGithubOperation::Issues => OperationKind::GithubIssues,
        ProviderGithubOperation::IssueDetail => OperationKind::GithubIssueDetail,
        ProviderGithubOperation::PullRequests => OperationKind::GithubPullRequests,
        ProviderGithubOperation::PullRequestDetail => OperationKind::GithubPullRequestDetail,
        ProviderGithubOperation::Workflows => OperationKind::GithubWorkflows,
    }
}

fn command_class(class: ProviderCommandClass) -> MetricCommandClass {
    match class {
        ProviderCommandClass::Version => MetricCommandClass::Version,
        ProviderCommandClass::RevParse => MetricCommandClass::RevParse,
        ProviderCommandClass::Status => MetricCommandClass::Status,
        ProviderCommandClass::Diff => MetricCommandClass::Diff,
        ProviderCommandClass::HashObject => MetricCommandClass::HashObject,
        ProviderCommandClass::ForEachRef => MetricCommandClass::ForEachRef,
        ProviderCommandClass::Log => MetricCommandClass::Log,
        ProviderCommandClass::Show => MetricCommandClass::Show,
        ProviderCommandClass::Worktree => MetricCommandClass::Worktree,
        ProviderCommandClass::Remote => MetricCommandClass::Remote,
        ProviderCommandClass::Identity => MetricCommandClass::Identity,
        ProviderCommandClass::Add => MetricCommandClass::Add,
        ProviderCommandClass::Rm => MetricCommandClass::Rm,
        ProviderCommandClass::Reset => MetricCommandClass::Reset,
        ProviderCommandClass::Commit => MetricCommandClass::Commit,
        ProviderCommandClass::Other => MetricCommandClass::Other,
    }
}

fn outcome(outcome: ProviderOutcome) -> ResultKind {
    match outcome {
        ProviderOutcome::Success => ResultKind::Success,
        ProviderOutcome::Error => ResultKind::Error,
        ProviderOutcome::Timeout => ResultKind::Timeout,
        ProviderOutcome::Cancelled => ResultKind::Cancelled,
    }
}

fn reason(reason: ProviderReason) -> ReasonKind {
    match reason {
        ProviderReason::Overload => ReasonKind::Overload,
        ProviderReason::Capacity => ReasonKind::Capacity,
        ProviderReason::Deadline => ReasonKind::Deadline,
        ProviderReason::RepositoryChanged => ReasonKind::RepositoryChanged,
        ProviderReason::StalePrecondition => ReasonKind::StalePrecondition,
        ProviderReason::ExternalChange => ReasonKind::ExternalChange,
        ProviderReason::MissingIdentity => ReasonKind::MissingIdentity,
        ProviderReason::Unsupported => ReasonKind::Unsupported,
    }
}

fn layer(layer: ProviderLayer) -> LayerKind {
    match layer {
        ProviderLayer::Web => LayerKind::Web,
        ProviderLayer::Agent => LayerKind::Agent,
        ProviderLayer::Server => LayerKind::Server,
    }
}

impl GitTelemetry for RuntimeGitTelemetry {
    fn request(
        &self,
        op: ProviderOperation,
        result: ProviderOutcome,
        duration: std::time::Duration,
    ) {
        let op_kind = operation(op);
        let res_kind = outcome(result);
        match &self.backend {
            GitTelemetryBackend::Native(native) => {
                let attrs = [
                    KeyValue::new("operation", op_kind.as_str()),
                    KeyValue::new("result", res_kind.as_str()),
                ];
                native.requests_total.add(1, &attrs);
                native
                    .request_duration_seconds
                    .record(duration.as_secs_f64(), &attrs);
            }
            GitTelemetryBackend::Noop => {}
            GitTelemetryBackend::LegacyRuntimeSink => {
                let labels = Labels::new().operation(op_kind).result(res_kind);
                metrics::counter("nession_git_requests_total", labels);
                metrics::record(
                    "nession_git_request_duration_seconds",
                    labels,
                    duration.as_secs_f64(),
                );
            }
        }
    }

    fn subprocess_started(&self, _class: ProviderCommandClass) {
        self.active(1);
    }

    fn subprocess_finished(
        &self,
        class: ProviderCommandClass,
        result: ProviderOutcome,
        duration: std::time::Duration,
    ) {
        let class_kind = command_class(class);
        let res_kind = outcome(result);
        match &self.backend {
            GitTelemetryBackend::Native(native) => {
                let attrs = [
                    KeyValue::new("command_class", class_kind.as_str()),
                    KeyValue::new("result", res_kind.as_str()),
                ];
                native.subprocess_total.add(1, &attrs);
                native
                    .subprocess_duration_seconds
                    .record(duration.as_secs_f64(), &attrs);
            }
            GitTelemetryBackend::Noop => {}
            GitTelemetryBackend::LegacyRuntimeSink => {
                let labels = Labels::new().command_class(class_kind).result(res_kind);
                metrics::counter("nession_git_subprocess_total", labels);
                metrics::record(
                    "nession_git_subprocess_duration_seconds",
                    labels,
                    duration.as_secs_f64(),
                );
            }
        }
        self.active(-1);
    }

    fn admission_rejected(&self, why: ProviderReason) {
        let reason_kind = reason(why);
        match &self.backend {
            GitTelemetryBackend::Native(native) => {
                native
                    .admission_rejected_total
                    .add(1, &[KeyValue::new("reason", reason_kind.as_str())]);
            }
            GitTelemetryBackend::Noop => {}
            GitTelemetryBackend::LegacyRuntimeSink => {
                metrics::counter(
                    "nession_git_admission_rejected_total",
                    Labels::new().reason(reason_kind),
                );
            }
        }
    }

    fn mutation_conflict(&self, why: ProviderReason) {
        let reason_kind = reason(why);
        match &self.backend {
            GitTelemetryBackend::Native(native) => {
                native
                    .mutation_conflicts_total
                    .add(1, &[KeyValue::new("reason", reason_kind.as_str())]);
            }
            GitTelemetryBackend::Noop => {}
            GitTelemetryBackend::LegacyRuntimeSink => {
                metrics::counter(
                    "nession_git_mutation_conflicts_total",
                    Labels::new().reason(reason_kind),
                );
            }
        }
    }

    fn query_coalesced(&self, at: ProviderLayer) {
        let layer_kind = layer(at);
        match &self.backend {
            GitTelemetryBackend::Native(native) => {
                native
                    .query_coalesced_total
                    .add(1, &[KeyValue::new("layer", layer_kind.as_str())]);
            }
            GitTelemetryBackend::Noop => {}
            GitTelemetryBackend::LegacyRuntimeSink => {
                metrics::counter(
                    "nession_git_query_coalesced_total",
                    Labels::new().layer(layer_kind),
                );
            }
        }
    }
}

impl GithubTelemetry for RuntimeGitTelemetry {
    fn request(
        &self,
        op: ProviderGithubOperation,
        result: ProviderOutcome,
        duration: std::time::Duration,
    ) {
        let op_kind = github_operation(op);
        let res_kind = outcome(result);
        match &self.backend {
            GitTelemetryBackend::Native(native) => {
                let attrs = [
                    KeyValue::new("operation", op_kind.as_str()),
                    KeyValue::new("result", res_kind.as_str()),
                ];
                native.requests_total.add(1, &attrs);
                native
                    .request_duration_seconds
                    .record(duration.as_secs_f64(), &attrs);
            }
            GitTelemetryBackend::Noop => {}
            GitTelemetryBackend::LegacyRuntimeSink => {
                let labels = Labels::new().operation(op_kind).result(res_kind);
                metrics::counter("nession_git_requests_total", labels);
                metrics::record(
                    "nession_git_request_duration_seconds",
                    labels,
                    duration.as_secs_f64(),
                );
            }
        }
    }

    fn cache_request(&self, result: CacheOutcome) {
        let res_kind = match result {
            CacheOutcome::Hit => ResultKind::Hit,
            CacheOutcome::Miss => ResultKind::Miss,
        };
        match &self.backend {
            GitTelemetryBackend::Native(native) => {
                native
                    .github_cache_requests_total
                    .add(1, &[KeyValue::new("result", res_kind.as_str())]);
            }
            GitTelemetryBackend::Noop => {}
            GitTelemetryBackend::LegacyRuntimeSink => {
                metrics::counter(
                    "nession_git_github_cache_requests_total",
                    Labels::new().result(res_kind),
                );
            }
        }
    }

    fn api_request(
        &self,
        op: ProviderGithubOperation,
        result: ProviderOutcome,
        duration: std::time::Duration,
    ) {
        let op_kind = github_operation(op);
        let res_kind = outcome(result);
        match &self.backend {
            GitTelemetryBackend::Native(native) => {
                let attrs = [
                    KeyValue::new("operation", op_kind.as_str()),
                    KeyValue::new("result", res_kind.as_str()),
                ];
                native.github_api_requests_total.add(1, &attrs);
                native
                    .github_api_duration_seconds
                    .record(duration.as_secs_f64(), &attrs);
            }
            GitTelemetryBackend::Noop => {}
            GitTelemetryBackend::LegacyRuntimeSink => {
                let labels = Labels::new().operation(op_kind).result(res_kind);
                metrics::counter("nession_git_github_api_requests_total", labels);
                metrics::record(
                    "nession_git_github_api_duration_seconds",
                    labels,
                    duration.as_secs_f64(),
                );
            }
        }
    }

    fn query_coalesced(&self, at: ProviderLayer) {
        let layer_kind = layer(at);
        match &self.backend {
            GitTelemetryBackend::Native(native) => {
                native
                    .query_coalesced_total
                    .add(1, &[KeyValue::new("layer", layer_kind.as_str())]);
            }
            GitTelemetryBackend::Noop => {}
            GitTelemetryBackend::LegacyRuntimeSink => {
                metrics::counter(
                    "nession_git_query_coalesced_total",
                    Labels::new().layer(layer_kind),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_provider_operation_has_a_distinct_bounded_label() {
        let all = [
            ProviderOperation::Status,
            ProviderOperation::Diff,
            ProviderOperation::Preview,
            ProviderOperation::Root,
            ProviderOperation::Log,
            ProviderOperation::Commit,
            ProviderOperation::Branches,
            ProviderOperation::Worktrees,
            ProviderOperation::Stage,
            ProviderOperation::Unstage,
            ProviderOperation::CreateCommit,
        ];
        let mut values: Vec<&str> = all.iter().map(|op| operation(*op).as_str()).collect();
        let count = values.len();
        values.sort_unstable();
        values.dedup();
        assert_eq!(count, values.len());

        let github = [
            ProviderGithubOperation::Repository,
            ProviderGithubOperation::Issues,
            ProviderGithubOperation::IssueDetail,
            ProviderGithubOperation::PullRequests,
            ProviderGithubOperation::PullRequestDetail,
            ProviderGithubOperation::Workflows,
        ];
        let mut github_values: Vec<&str> = github
            .iter()
            .map(|op| github_operation(*op).as_str())
            .collect();
        let github_count = github_values.len();
        github_values.sort_unstable();
        github_values.dedup();
        assert_eq!(github_count, github_values.len());
    }

    #[test]
    fn every_command_class_has_a_bounded_label() {
        let all = [
            ProviderCommandClass::Version,
            ProviderCommandClass::RevParse,
            ProviderCommandClass::Status,
            ProviderCommandClass::Diff,
            ProviderCommandClass::HashObject,
            ProviderCommandClass::ForEachRef,
            ProviderCommandClass::Log,
            ProviderCommandClass::Show,
            ProviderCommandClass::Worktree,
            ProviderCommandClass::Remote,
            ProviderCommandClass::Identity,
            ProviderCommandClass::Add,
            ProviderCommandClass::Rm,
            ProviderCommandClass::Reset,
            ProviderCommandClass::Commit,
            ProviderCommandClass::Other,
        ];
        for class in all {
            let value = command_class(class).as_str();
            assert!(!value.is_empty());
            assert!(!value.contains('/'), "a path-like label leaked: {value}");
        }
    }
}
