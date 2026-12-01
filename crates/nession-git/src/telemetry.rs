//! Provider-owned telemetry events for the Git capability (#4459).
//!
//! `nession-git` is a Protocol Unit provider. It deliberately does **not**
//! depend on `nession-runtime` (that crate carries the WebSocket runtime's
//! scheduling, TLS and framing machinery), so it cannot name
//! `nession_runtime::metrics` directly. Instead this module states the events
//! the provider can observe, with closed enums and no identifiers, and the
//! Agent — which composes the provider and already links the runtime — adapts
//! them to the canonical metric catalog and sink.
//!
//! Three rules make the seam safe:
//!
//! * **The enum values are the only vocabulary.** A method takes
//!   [`GitOperation`], [`GitCommandClass`], [`GitOutcome`], [`GitReason`] or
//!   [`GitLayer`]; there is no `&str` parameter, so a Session id, path, argv or
//!   remote URL cannot become a label.
//! * **Emission is optional and non-blocking.** [`NoopTelemetry`] is the
//!   default; the Agent's adapter forwards to the runtime's optional sink,
//!   which drops rather than waits.
//! * **A dropped future is an outcome, not a gap.** The guards below report
//!   `cancelled` on drop, so a timeout or a disconnect settles the duration and
//!   the active gauge exactly once.
//!
//! The observable child-process facts are emitted at the single git spawn
//! owner ([`crate::runtime::cmd`]); request and conflict events are emitted by
//! the extension at the typed boundary.

use std::sync::Arc;
use std::time::{Duration, Instant};

/// One Protocol Unit operation the Git capability serves (#4459).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitOperation {
    Status,
    Diff,
    Preview,
    Root,
    Log,
    Commit,
    Branches,
    Worktrees,
    Stage,
    Unstage,
    CreateCommit,
}

/// The bounded family of a `git` child invocation.
///
/// The class is the subcommand family, never argv: `status` is one class
/// however many flags it carries. `Other` is a fixed value for a class added
/// without a metric update; it never carries the command text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitCommandClass {
    Version,
    RevParse,
    Status,
    Diff,
    HashObject,
    ForEachRef,
    Log,
    Show,
    Worktree,
    Remote,
    Identity,
    Add,
    Rm,
    Reset,
    Commit,
    Other,
}

impl GitCommandClass {
    /// Classify one invocation from its argv.
    ///
    /// `args` is exactly what the spawn owner received. Only the first entry
    /// (or `--version`) selects the family; arguments, paths and messages are
    /// never inspected, so this cannot leak content into a label.
    pub fn for_args(args: &[&str]) -> Self {
        match args.first().copied() {
            Some("--version") => Self::Version,
            Some("rev-parse") => Self::RevParse,
            Some("status") => Self::Status,
            Some("diff") => Self::Diff,
            Some("hash-object") => Self::HashObject,
            Some("for-each-ref") => Self::ForEachRef,
            Some("log") => Self::Log,
            Some("show") => Self::Show,
            Some("worktree") => Self::Worktree,
            Some("remote") => Self::Remote,
            Some("var") => Self::Identity,
            Some("add") => Self::Add,
            Some("rm") => Self::Rm,
            Some("reset") => Self::Reset,
            Some("commit") => Self::Commit,
            _ => Self::Other,
        }
    }
}

/// The terminal outcome of one request or child invocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitOutcome {
    Success,
    Error,
    Timeout,
    Cancelled,
}

/// Why a Git request was rejected before execution, or a mutation conflicted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitReason {
    /// A bounded admission queue had no room.
    Overload,
    /// A configured capacity (per-worktree, per-agent) was reached.
    Capacity,
    /// The bounded wait for admission or execution expired.
    Deadline,
    /// The reviewed snapshot no longer matches the repository.
    RepositoryChanged,
    /// A typed precondition failed before the mutation ran.
    StalePrecondition,
    /// An external writer changed the repository at an observed divergence.
    ExternalChange,
    /// A commit could not resolve the author identity.
    MissingIdentity,
    /// The execution context or path form is unsupported here.
    Unsupported,
}

/// The layer that coalesced a Git query.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitLayer {
    Web,
    Agent,
    Server,
}

/// What the provider can report. Every method is a no-op by default, so a
/// consumer that only cares about subprocess facts does not have to implement
/// the whole surface.
pub trait GitTelemetry: Send + Sync {
    /// One business request finished (or was cancelled).
    fn request(&self, _operation: GitOperation, _outcome: GitOutcome, _duration: Duration) {}

    /// A git child is about to run.
    fn subprocess_started(&self, _class: GitCommandClass) {}

    /// A git child finished (or was cancelled). Always paired with one
    /// [`subprocess_started`](Self::subprocess_started).
    fn subprocess_finished(
        &self,
        _class: GitCommandClass,
        _outcome: GitOutcome,
        _duration: Duration,
    ) {
    }

    /// A request was rejected before any child ran.
    fn admission_rejected(&self, _reason: GitReason) {}

    /// A mutation was refused because its precondition no longer holds.
    fn mutation_conflict(&self, _reason: GitReason) {}

    /// A query was served by an in-flight coalescing layer.
    fn query_coalesced(&self, _layer: GitLayer) {}
}

/// The default telemetry: collection is off.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopTelemetry;

impl GitTelemetry for NoopTelemetry {}

/// A request-level guard. Finishing reports the typed outcome; dropping the
/// guard without finishing reports `cancelled`, which is what a disconnected
/// client or an aborted task is.
pub struct OperationGuard {
    telemetry: Arc<dyn GitTelemetry>,
    operation: GitOperation,
    started: Instant,
    finished: bool,
}

impl OperationGuard {
    pub fn new(telemetry: Arc<dyn GitTelemetry>, operation: GitOperation) -> Self {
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

impl Drop for OperationGuard {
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

/// A child-invocation guard created after `spawn` succeeded.
///
/// The `started` instant is taken immediately before `spawn`, so the reported
/// duration covers spawn, I/O and exit. If the awaiting future is dropped, the
/// guard reports `cancelled` — the child itself is killed by the existing
/// `kill_on_drop` policy at the spawn owner.
pub struct SubprocessGuard {
    telemetry: Arc<dyn GitTelemetry>,
    class: GitCommandClass,
    started: Instant,
    finished: bool,
}

impl SubprocessGuard {
    /// `started` is captured immediately before `spawn`; this constructor is
    /// called only after the spawn succeeded, so the active gauge never counts
    /// a child that never existed.
    pub fn started(
        telemetry: Arc<dyn GitTelemetry>,
        class: GitCommandClass,
        started: Instant,
    ) -> Self {
        telemetry.subprocess_started(class);
        Self {
            telemetry,
            class,
            started,
            finished: false,
        }
    }

    pub fn finish(&mut self, outcome: GitOutcome) {
        if self.finished {
            return;
        }
        self.finished = true;
        self.telemetry
            .subprocess_finished(self.class, outcome, self.started.elapsed());
    }
}

impl Drop for SubprocessGuard {
    fn drop(&mut self) {
        if !self.finished {
            self.telemetry.subprocess_finished(
                self.class,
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
    fn command_classes_are_the_subcommand_family() {
        assert_eq!(
            GitCommandClass::for_args(&["status", "--porcelain=v2"]),
            GitCommandClass::Status
        );
        assert_eq!(
            GitCommandClass::for_args(&["worktree", "list", "--porcelain"]),
            GitCommandClass::Worktree
        );
        assert_eq!(
            GitCommandClass::for_args(&["--version"]),
            GitCommandClass::Version
        );
        assert_eq!(
            GitCommandClass::for_args(&["rev-parse", "--show-toplevel"]),
            GitCommandClass::RevParse
        );
        // The class never inspects anything after the family.
        assert_eq!(
            GitCommandClass::for_args(&["diff", "--", "/etc/passwd"]),
            GitCommandClass::Diff
        );
        assert_eq!(
            GitCommandClass::for_args(&["something-new"]),
            GitCommandClass::Other
        );
        assert_eq!(GitCommandClass::for_args(&[]), GitCommandClass::Other);
    }

    #[test]
    fn a_dropped_operation_guard_reports_cancelled_once() {
        #[derive(Default)]
        struct Capture {
            events: std::sync::Mutex<Vec<(GitOperation, GitOutcome)>>,
        }
        impl GitTelemetry for Capture {
            fn request(&self, operation: GitOperation, outcome: GitOutcome, _duration: Duration) {
                if let Ok(mut events) = self.events.lock() {
                    events.push((operation, outcome));
                }
            }
        }
        let capture = Arc::new(Capture::default());
        {
            let _guard = OperationGuard::new(
                Arc::clone(&capture) as Arc<dyn GitTelemetry>,
                GitOperation::Status,
            );
        }
        let events = capture.events.lock().expect("capture lock");
        assert_eq!(
            events.as_slice(),
            &[(GitOperation::Status, GitOutcome::Cancelled)]
        );
    }
}
