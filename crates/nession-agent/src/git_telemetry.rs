//! The Agent's adapter from provider telemetry events to the canonical metric
//! contract (#4459).
//!
//! `nession-git` and `nession-github` deliberately do not link
//! `nession-runtime`. They emit closed-enum events through their own observer
//! traits; this adapter — composed by the Agent, which already links both the
//! providers and the runtime — translates them into [`Labels`] and records them
//! through the existing optional sink.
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

/// One adapter instance per Agent. The active-child gauge is a process fact,
/// so the adapter owns its count; `record` emits the current value at each
/// start and finish.
///
/// `gauge_order` serializes the count update with the gauge sample. Without it,
/// two threads can interleave `fetch_add` and `record` and leave the last
/// emitted sample stale (a start records 1 after another operation already
/// recorded 0). The lock is held only for an atomic update and one
/// non-blocking sink call; it is not on any Git command's critical path.
#[derive(Debug, Default)]
pub struct RuntimeGitTelemetry {
    active_children: AtomicI64,
    gauge_order: Mutex<()>,
}

impl RuntimeGitTelemetry {
    pub fn new() -> Self {
        Self::default()
    }

    fn active(&self, delta: i64) {
        let _order = self
            .gauge_order
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let previous = self.active_children.fetch_add(delta, Ordering::SeqCst);
        let current = previous.saturating_add(delta).max(0);
        metrics::gauge(
            "nession_git_subprocess_active",
            Labels::new(),
            current as f64,
        );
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
        let labels = Labels::new()
            .operation(operation(op))
            .result(outcome(result));
        metrics::counter("nession_git_requests_total", labels);
        metrics::record(
            "nession_git_request_duration_seconds",
            labels,
            duration.as_secs_f64(),
        );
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
        let labels = Labels::new()
            .command_class(command_class(class))
            .result(outcome(result));
        metrics::counter("nession_git_subprocess_total", labels);
        metrics::record(
            "nession_git_subprocess_duration_seconds",
            labels,
            duration.as_secs_f64(),
        );
        self.active(-1);
    }

    fn admission_rejected(&self, why: ProviderReason) {
        metrics::counter(
            "nession_git_admission_rejected_total",
            Labels::new().reason(reason(why)),
        );
    }

    fn mutation_conflict(&self, why: ProviderReason) {
        metrics::counter(
            "nession_git_mutation_conflicts_total",
            Labels::new().reason(reason(why)),
        );
    }

    fn query_coalesced(&self, at: ProviderLayer) {
        metrics::counter(
            "nession_git_query_coalesced_total",
            Labels::new().layer(layer(at)),
        );
    }
}

impl GithubTelemetry for RuntimeGitTelemetry {
    fn request(
        &self,
        op: ProviderGithubOperation,
        result: ProviderOutcome,
        duration: std::time::Duration,
    ) {
        let labels = Labels::new()
            .operation(github_operation(op))
            .result(outcome(result));
        metrics::counter("nession_git_requests_total", labels);
        metrics::record(
            "nession_git_request_duration_seconds",
            labels,
            duration.as_secs_f64(),
        );
    }

    fn cache_request(&self, result: CacheOutcome) {
        let result = match result {
            CacheOutcome::Hit => ResultKind::Hit,
            CacheOutcome::Miss => ResultKind::Miss,
        };
        metrics::counter(
            "nession_git_github_cache_requests_total",
            Labels::new().result(result),
        );
    }

    fn api_request(
        &self,
        op: ProviderGithubOperation,
        result: ProviderOutcome,
        duration: std::time::Duration,
    ) {
        let labels = Labels::new()
            .operation(github_operation(op))
            .result(outcome(result));
        metrics::counter("nession_git_github_api_requests_total", labels);
        metrics::record(
            "nession_git_github_api_duration_seconds",
            labels,
            duration.as_secs_f64(),
        );
    }

    fn query_coalesced(&self, at: ProviderLayer) {
        metrics::counter(
            "nession_git_query_coalesced_total",
            Labels::new().layer(layer(at)),
        );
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
