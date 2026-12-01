//! Provider-owned telemetry events for the GitHub hosting context (#4459).
//!
//! The same seam as `nession_git::telemetry`: closed enums, a no-op default,
//! and no identifier can enter a label. The Agent adapts these events to the
//! canonical `nession_runtime::metrics` catalog; this crate does not link the
//! WebSocket runtime.
//!
//! What is observable here is exactly what this provider owns: the business
//! operation the Session asked for, the auth-scoped read cache's outcome, and
//! each **high-level** API operation it completed. One high-level operation may
//! issue more than one HTTP GET (for example workflows also reads one bounded
//! runs page); the API metric counts the operation, and its result is the
//! answer the provider returned. The cache outcome is counted separately.

use std::sync::Arc;
use std::time::{Duration, Instant};

use nession_git::telemetry::{GitLayer, GitOutcome};

use crate::protocol::GithubErrorCodeV1;
use crate::runtime::client::GithubError;

/// One GitHub unit this provider serves (#4459).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GithubOperation {
    Repository,
    Issues,
    IssueDetail,
    PullRequests,
    PullRequestDetail,
    Workflows,
}

impl GithubOperation {
    /// Map one wire name to its bounded operation. Unknown wires are refused
    /// before any metric is emitted.
    pub fn for_wire(wire: &str) -> Option<Self> {
        match wire {
            "github.repository" => Some(Self::Repository),
            "github.issues" => Some(Self::Issues),
            "github.issue-detail" => Some(Self::IssueDetail),
            "github.pull-requests" => Some(Self::PullRequests),
            "github.pull-request-detail" => Some(Self::PullRequestDetail),
            "github.workflows" => Some(Self::Workflows),
            _ => None,
        }
    }
}

/// The read cache's bounded outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheOutcome {
    Hit,
    Miss,
}

/// What this provider can report.
pub trait GithubTelemetry: Send + Sync {
    fn request(&self, _operation: GithubOperation, _outcome: GitOutcome, _duration: Duration) {}

    fn cache_request(&self, _outcome: CacheOutcome) {}

    fn api_request(&self, _operation: GithubOperation, _outcome: GitOutcome, _duration: Duration) {}

    fn query_coalesced(&self, _layer: GitLayer) {}
}

/// The default telemetry: collection is off.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopGithubTelemetry;

impl GithubTelemetry for NoopGithubTelemetry {}

/// The outcome of one API request, from the typed error when one exists.
pub fn outcome_for_error(error: Option<&GithubError>) -> GitOutcome {
    match error {
        None => GitOutcome::Success,
        Some(error) if error.code == GithubErrorCodeV1::Timeout => GitOutcome::Timeout,
        Some(_) => GitOutcome::Error,
    }
}

/// A business-request guard: a dropped future reports `cancelled` once.
pub struct RequestGuard {
    telemetry: Arc<dyn GithubTelemetry>,
    operation: GithubOperation,
    started: Instant,
    finished: bool,
}

impl RequestGuard {
    pub fn new(telemetry: Arc<dyn GithubTelemetry>, operation: GithubOperation) -> Self {
        Self {
            telemetry,
            operation,
            started: Instant::now(),
            finished: false,
        }
    }

    pub fn finish(&mut self, outcome: GitOutcome) {
        if self.finished {
            return;
        }
        self.finished = true;
        self.telemetry
            .request(self.operation, outcome, self.started.elapsed());
    }
}

impl Drop for RequestGuard {
    fn drop(&mut self) {
        if !self.finished {
            self.telemetry.request(
                self.operation,
                GitOutcome::Cancelled,
                self.started.elapsed(),
            );
        }
    }
}

/// One API request guard, paired with the cache miss that caused it.
pub struct ApiGuard {
    telemetry: Arc<dyn GithubTelemetry>,
    operation: GithubOperation,
    started: Instant,
    finished: bool,
}

impl ApiGuard {
    pub fn new(telemetry: Arc<dyn GithubTelemetry>, operation: GithubOperation) -> Self {
        Self {
            telemetry,
            operation,
            started: Instant::now(),
            finished: false,
        }
    }

    pub fn finish(&mut self, outcome: GitOutcome) {
        if self.finished {
            return;
        }
        self.finished = true;
        self.telemetry
            .api_request(self.operation, outcome, self.started.elapsed());
    }
}

impl Drop for ApiGuard {
    fn drop(&mut self) {
        if !self.finished {
            self.telemetry.api_request(
                self.operation,
                GitOutcome::Cancelled,
                self.started.elapsed(),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_names_map_to_the_bounded_operations() {
        assert_eq!(
            GithubOperation::for_wire("github.repository"),
            Some(GithubOperation::Repository)
        );
        assert_eq!(
            GithubOperation::for_wire("github.issue-detail"),
            Some(GithubOperation::IssueDetail)
        );
        assert_eq!(GithubOperation::for_wire("github.unknown"), None);
    }

    #[test]
    fn timeouts_are_distinct_from_other_errors() {
        let timeout = GithubError::new(GithubErrorCodeV1::Timeout, "timed out");
        let other = GithubError::new(GithubErrorCodeV1::ApiError, "failed");
        assert_eq!(outcome_for_error(None), GitOutcome::Success);
        assert_eq!(outcome_for_error(Some(&timeout)), GitOutcome::Timeout);
        assert_eq!(outcome_for_error(Some(&other)), GitOutcome::Error);
    }

    #[test]
    fn a_dropped_request_guard_reports_cancelled_once() {
        #[derive(Default)]
        struct Capture {
            events: std::sync::Mutex<Vec<(GithubOperation, GitOutcome)>>,
        }
        impl GithubTelemetry for Capture {
            fn request(
                &self,
                operation: GithubOperation,
                outcome: GitOutcome,
                _duration: Duration,
            ) {
                if let Ok(mut events) = self.events.lock() {
                    events.push((operation, outcome));
                }
            }
        }
        let capture = Arc::new(Capture::default());
        {
            let _guard = RequestGuard::new(
                Arc::clone(&capture) as Arc<dyn GithubTelemetry>,
                GithubOperation::Issues,
            );
        }
        let events = capture.events.lock().expect("capture lock");
        assert_eq!(
            events.as_slice(),
            &[(GithubOperation::Issues, GitOutcome::Cancelled)]
        );
    }
}
