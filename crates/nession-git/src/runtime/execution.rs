//! The Git capability's execution budget (#4456).
//!
//! Every git question this capability answers costs at least one child
//! process, and a busy client could otherwise make the Agent pay for an
//! unbounded number of them. This module is the one owner of that cost:
//!
//! - an **operation deadline** that starts when the operation is admitted and
//!   covers queueing, every subprocess and their cleanup — subprocess timeouts
//!   are derived from the remaining budget, never reset per call;
//! - a bounded number of **outstanding operations** per Agent (explicit
//!   `busy` instead of unbounded queueing);
//! - a bounded number of **child processes** per Agent;
//! - a bounded number of **concurrent reads per resolved execution/worktree**.
//!
//! ## Why this lives at `GitCmd`, not at the transport
//!
//! The WebSocket runtime already has query and mutation lanes. Those bound a
//! *connection's* admission; they do not bound the Agent's process count, and
//! one busy connection must not decide how many git children the whole Agent
//! may run. `GitCmd` is the only place a git process is spawned, so it is the
//! only place that can account for one.
//!
//! ## Ordering and deadlocks
//!
//! Reads acquire a per-worktree permit first and then a global child permit;
//! mutations only take the global permit (their repository lock already orders
//! them). Nothing ever holds a global permit while waiting for a per-worktree
//! permit, so the two orders cannot form a cycle.
//!
//! Every permit is an RAII value owned by the operation or by the subprocess
//! future. Cancellation drops the future, which drops the permits; the child it
//! killed is reaped by `GitCmd`'s existing bounded cleanup. There is no path
//! that leaks a permit on timeout, error or disconnect.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::Instant;

use crate::protocol::GitFailure;
use crate::telemetry::{GitReason, GitTelemetry, NoopTelemetry};

/// Default Agent-wide cap on simultaneous git child processes.
pub const DEFAULT_MAX_CHILD_PROCESSES: usize = 8;

/// Default cap on simultaneous reads for one resolved execution/worktree.
pub const DEFAULT_MAX_READS_PER_WORKTREE: usize = 2;

/// Default cap on admitted Git operations (reads plus mutations) per Agent.
pub const DEFAULT_MAX_OUTSTANDING_OPERATIONS: usize = 32;

/// Default absolute deadline for a local read operation, queue included.
pub const DEFAULT_READ_DEADLINE: Duration = Duration::from_secs(10);

/// Default absolute deadline for a mutation operation, queue included.
pub const DEFAULT_MUTATION_DEADLINE: Duration = Duration::from_secs(30);

/// How many resolved worktrees the per-worktree semaphore table remembers.
const MAX_REMEMBERED_WORKTREES: usize = 64;

/// What an operation is allowed to do. The distinction selects the deadline
/// and whether the per-worktree read permit applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitOperationKind {
    Read,
    Mutation,
}

impl GitOperationKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Mutation => "mutation",
        }
    }
}

/// The configurable execution budget an Agent instance runs with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GitExecutionLimits {
    pub max_child_processes: usize,
    pub max_reads_per_worktree: usize,
    pub max_outstanding_operations: usize,
    pub read_deadline: Duration,
    pub mutation_deadline: Duration,
}

impl Default for GitExecutionLimits {
    fn default() -> Self {
        Self {
            max_child_processes: DEFAULT_MAX_CHILD_PROCESSES,
            max_reads_per_worktree: DEFAULT_MAX_READS_PER_WORKTREE,
            max_outstanding_operations: DEFAULT_MAX_OUTSTANDING_OPERATIONS,
            read_deadline: DEFAULT_READ_DEADLINE,
            mutation_deadline: DEFAULT_MUTATION_DEADLINE,
        }
    }
}

impl GitExecutionLimits {
    /// Clamp operator configuration to values the mechanism can honour.
    ///
    /// Zero is not "unlimited" here: an execution budget that admits nothing
    /// would silently disable the capability. The smallest usable bound is one
    /// process, one read and one millisecond; the caller's intent to constrain
    /// is preserved.
    pub fn normalized(self) -> Self {
        Self {
            max_child_processes: self.max_child_processes.max(1),
            max_reads_per_worktree: self.max_reads_per_worktree.max(1),
            max_outstanding_operations: self.max_outstanding_operations.max(1),
            read_deadline: self.read_deadline.max(Duration::from_millis(1)),
            mutation_deadline: self.mutation_deadline.max(Duration::from_millis(1)),
        }
    }
}

/// Why an operation could not run, or stopped running.
///
/// These are typed so callers can answer honestly:
///
/// - `Overloaded` and `QueueDeadline` mean **nothing ran**; a mutation may be
///   refused without claiming an outcome.
/// - `CommandDeadline` means the child **was started and then terminated** at
///   the deadline. For a read that is a timeout; for a mutation the outcome is
///   *unknown* and must never be reported as unchanged.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GitExecutionError {
    #[error(
        "the git capability already has {limit} operations outstanding; wait for one to settle and retry"
    )]
    Overloaded { limit: usize },
    #[error("the git operation deadline expired while waiting for a process slot; nothing ran")]
    QueueDeadline,
    #[error("`{command}` was terminated at the git operation deadline")]
    CommandDeadline { command: String },
}

impl GitExecutionError {
    /// Whether a mutation can honestly say nothing was applied.
    pub fn ran_nothing(&self) -> bool {
        match self {
            Self::Overloaded { .. } | Self::QueueDeadline => true,
            Self::CommandDeadline { .. } => false,
        }
    }

    /// The wire-facing reason code for a read failure.
    pub fn reason(&self) -> &'static str {
        match self {
            Self::Overloaded { .. } => "busy",
            Self::QueueDeadline | Self::CommandDeadline { .. } => "timeout",
        }
    }
}

/// One admitted Git operation: its absolute deadline and outstanding slot.
#[derive(Debug)]
pub struct GitOperation {
    manager: Arc<GitExecutionManager>,
    kind: GitOperationKind,
    deadline: Instant,
    /// Held for the operation's whole lifetime, so "outstanding" means what it
    /// says even while the operation is queued behind a lock or a permit.
    _outstanding: OwnedSemaphorePermit,
}

impl GitOperation {
    pub fn kind(&self) -> GitOperationKind {
        self.kind
    }

    /// The absolute instant every subprocess of this operation must finish by.
    pub fn deadline(&self) -> Instant {
        self.deadline
    }

    /// Account a subprocess that was terminated at the deadline.
    pub(crate) fn record_timeout(&self) {
        self.manager
            .timed_out_operations
            .fetch_add(1, Ordering::Relaxed);
    }

    /// Acquire the process slots one subprocess needs.
    ///
    /// Reads first take one of the worktree's read slots, then a global child
    /// slot. Mutations take only the global slot; their repository lock already
    /// orders them, and adding the read slot would let a read-only client
    /// starve a mutation for minutes.
    pub async fn acquire_child(&self, workdir: &Path) -> Result<ChildSlot, GitExecutionError> {
        let worktree = if self.kind == GitOperationKind::Read {
            Some(
                self.manager
                    .acquire_worktree_read(workdir, self.deadline)
                    .await?,
            )
        } else {
            None
        };
        let global = self.manager.acquire_child_slot(self.deadline).await?;
        Ok(ChildSlot {
            _global: global,
            _worktree: worktree,
        })
    }
}

/// The permits one running subprocess holds. Dropping it releases them.
#[derive(Debug)]
pub struct ChildSlot {
    _global: OwnedSemaphorePermit,
    _worktree: Option<OwnedSemaphorePermit>,
}

/// A point-in-time view of the budget, for tests and telemetry (#4459).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GitExecutionStats {
    pub maximum_children: usize,
    pub children_in_use: usize,
    pub maximum_outstanding_operations: usize,
    pub outstanding_operations: usize,
    /// Operations currently blocked waiting for a process slot.
    pub waiting_operations: usize,
    pub timed_out_operations: u64,
    pub overloaded_operations: u64,
}

/// The Agent-wide execution budget for one Git capability composition.
pub struct GitExecutionManager {
    limits: GitExecutionLimits,
    outstanding: Arc<Semaphore>,
    children: Arc<Semaphore>,
    /// Weak values so a worktree's semaphore disappears once no operation is
    /// using it; the table only remembers recently active worktrees.
    worktree_reads: Mutex<HashMap<PathBuf, Weak<Semaphore>>>,
    /// Observation hook for admission decisions (#4459). Replaceable after
    /// composition because the Agent adapter is injected on the provider.
    telemetry: Mutex<Arc<dyn GitTelemetry>>,
    waiting_operations: AtomicU64,
    timed_out_operations: AtomicU64,
    overloaded_operations: AtomicU64,
}

impl std::fmt::Debug for GitExecutionManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GitExecutionManager")
            .field("limits", &self.limits)
            .field("children_in_use", &self.stats().children_in_use)
            .field(
                "outstanding_operations",
                &self.stats().outstanding_operations,
            )
            .field("telemetry", &"GitTelemetry")
            .finish()
    }
}

impl GitExecutionManager {
    pub fn new(limits: GitExecutionLimits) -> Arc<Self> {
        Self::new_with_telemetry(limits, Arc::new(NoopTelemetry))
    }

    /// Compose the budget with the Agent's metric adapter (#4459).
    pub fn new_with_telemetry(
        limits: GitExecutionLimits,
        telemetry: Arc<dyn GitTelemetry>,
    ) -> Arc<Self> {
        let limits = limits.normalized();
        Arc::new(Self {
            outstanding: Arc::new(Semaphore::new(limits.max_outstanding_operations)),
            children: Arc::new(Semaphore::new(limits.max_child_processes)),
            limits,
            worktree_reads: Mutex::new(HashMap::new()),
            telemetry: Mutex::new(telemetry),
            waiting_operations: AtomicU64::new(0),
            timed_out_operations: AtomicU64::new(0),
            overloaded_operations: AtomicU64::new(0),
        })
    }

    /// Attach the Agent's metric adapter after composition (#4459).
    pub fn set_telemetry(&self, telemetry: Arc<dyn GitTelemetry>) {
        *self
            .telemetry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = telemetry;
    }

    fn telemetry(&self) -> Arc<dyn GitTelemetry> {
        Arc::clone(
            &self
                .telemetry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    }

    pub fn limits(&self) -> GitExecutionLimits {
        self.limits
    }

    /// Admit one operation, or fail explicitly when the Agent is saturated.
    ///
    /// Admission is non-blocking on purpose: a queue that grows without an
    /// explicit answer turns a busy Agent into a client-side hang.
    pub fn begin(
        self: &Arc<Self>,
        kind: GitOperationKind,
    ) -> Result<GitOperation, GitExecutionError> {
        let permit = self.outstanding.clone().try_acquire_owned().map_err(|_| {
            self.overloaded_operations.fetch_add(1, Ordering::Relaxed);
            self.telemetry().admission_rejected(GitReason::Overload);
            GitExecutionError::Overloaded {
                limit: self.limits.max_outstanding_operations,
            }
        })?;
        let deadline = Instant::now()
            + match kind {
                GitOperationKind::Read => self.limits.read_deadline,
                GitOperationKind::Mutation => self.limits.mutation_deadline,
            };
        Ok(GitOperation {
            manager: Arc::clone(self),
            kind,
            deadline,
            _outstanding: permit,
        })
    }

    pub fn stats(&self) -> GitExecutionStats {
        GitExecutionStats {
            maximum_children: self.limits.max_child_processes,
            children_in_use: self
                .limits
                .max_child_processes
                .saturating_sub(self.children.available_permits()),
            maximum_outstanding_operations: self.limits.max_outstanding_operations,
            outstanding_operations: self
                .limits
                .max_outstanding_operations
                .saturating_sub(self.outstanding.available_permits()),
            waiting_operations: usize::try_from(self.waiting_operations.load(Ordering::Relaxed))
                .unwrap_or(usize::MAX),
            timed_out_operations: self.timed_out_operations.load(Ordering::Relaxed),
            overloaded_operations: self.overloaded_operations.load(Ordering::Relaxed),
        }
    }

    async fn acquire_worktree_read(
        &self,
        workdir: &Path,
        deadline: Instant,
    ) -> Result<OwnedSemaphorePermit, GitExecutionError> {
        let semaphore = self.worktree_read_semaphore(workdir);
        let result = acquire_before(
            &semaphore,
            deadline,
            &self.timed_out_operations,
            &self.waiting_operations,
        )
        .await;
        if matches!(result, Err(GitExecutionError::QueueDeadline)) {
            self.telemetry().admission_rejected(GitReason::Deadline);
        }
        result
    }

    async fn acquire_child_slot(
        &self,
        deadline: Instant,
    ) -> Result<OwnedSemaphorePermit, GitExecutionError> {
        let result = acquire_before(
            &self.children,
            deadline,
            &self.timed_out_operations,
            &self.waiting_operations,
        )
        .await;
        if matches!(result, Err(GitExecutionError::QueueDeadline)) {
            self.telemetry().admission_rejected(GitReason::Deadline);
        }
        result
    }

    fn worktree_read_semaphore(&self, workdir: &Path) -> Arc<Semaphore> {
        let mut worktrees = self
            .worktree_reads
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(existing) = worktrees.get(workdir).and_then(Weak::upgrade) {
            return existing;
        }
        if worktrees.len() >= MAX_REMEMBERED_WORKTREES {
            worktrees.retain(|_, weak| weak.strong_count() > 0);
        }
        let semaphore = Arc::new(Semaphore::new(self.limits.max_reads_per_worktree));
        worktrees.insert(workdir.to_path_buf(), Arc::downgrade(&semaphore));
        semaphore
    }
}

/// Wait for a permit no later than `deadline`; queue time is charged to the
/// operation, not to a fresh per-subprocess budget.
async fn acquire_before(
    semaphore: &Arc<Semaphore>,
    deadline: Instant,
    timed_out: &AtomicU64,
    waiting: &AtomicU64,
) -> Result<OwnedSemaphorePermit, GitExecutionError> {
    let _waiting = WaitingGuard::new(waiting);
    match tokio::time::timeout_at(deadline, Arc::clone(semaphore).acquire_owned()).await {
        Ok(Ok(permit)) => Ok(permit),
        // The semaphore is never closed by this owner; treating a close as a
        // queue deadline keeps the failure non-panicking and typed.
        Ok(Err(_)) => Err(GitExecutionError::QueueDeadline),
        Err(_) => {
            timed_out.fetch_add(1, Ordering::Relaxed);
            Err(GitExecutionError::QueueDeadline)
        }
    }
}

/// A failed git invocation becomes the provider's typed failure (#4456).
///
/// Execution-budget failures are answers the client can act on — `busy` or
/// `timeout` — so they keep their typed `unavailable` state and reason. Every
/// other failure is the provider's generic `error`, exactly as before.
impl From<anyhow::Error> for GitFailure {
    fn from(error: anyhow::Error) -> Self {
        if let Some(execution) = error.downcast_ref::<GitExecutionError>() {
            return Self::from(execution.clone());
        }
        Self::Error {
            message: error.to_string(),
        }
    }
}

impl From<GitExecutionError> for GitFailure {
    fn from(error: GitExecutionError) -> Self {
        Self::Unavailable {
            reason: error.reason().to_string(),
            message: error.to_string(),
        }
    }
}

/// Counts one operation blocked on a process slot for as long as it waits.
///
/// This is the deterministic signal budget tests use instead of a fixed sleep:
/// once every admitted operation is accounted for as running or waiting, the
/// concurrency bound is observable rather than inferred from timing.
struct WaitingGuard<'a>(&'a AtomicU64);

impl<'a> WaitingGuard<'a> {
    fn new(counter: &'a AtomicU64) -> Self {
        counter.fetch_add(1, Ordering::Relaxed);
        Self(counter)
    }
}

impl Drop for WaitingGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Whether an error from a git invocation is the typed execution failure.
pub fn execution_error(error: &anyhow::Error) -> Option<&GitExecutionError> {
    error.downcast_ref()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits() -> GitExecutionLimits {
        GitExecutionLimits {
            max_child_processes: 1,
            max_reads_per_worktree: 1,
            max_outstanding_operations: 2,
            read_deadline: Duration::from_millis(200),
            mutation_deadline: Duration::from_millis(200),
        }
    }

    #[derive(Default)]
    struct CaptureAdmission {
        reasons: std::sync::Mutex<Vec<GitReason>>,
    }

    impl GitTelemetry for CaptureAdmission {
        fn admission_rejected(&self, reason: GitReason) {
            self.reasons
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(reason);
        }
    }

    #[tokio::test]
    async fn admission_fails_explicitly_when_saturated() {
        let capture = Arc::new(CaptureAdmission::default());
        let manager = GitExecutionManager::new_with_telemetry(limits(), capture.clone());
        let _first = manager.begin(GitOperationKind::Read).unwrap();
        let _second = manager.begin(GitOperationKind::Mutation).unwrap();
        let third = manager.begin(GitOperationKind::Read).unwrap_err();
        assert!(matches!(third, GitExecutionError::Overloaded { limit: 2 }));
        assert_eq!(manager.stats().overloaded_operations, 1);
        assert_eq!(
            *capture
                .reasons
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            vec![GitReason::Overload]
        );
    }

    #[tokio::test]
    async fn a_child_slot_is_bounded_and_released_on_drop() {
        let capture = Arc::new(CaptureAdmission::default());
        let manager = GitExecutionManager::new_with_telemetry(limits(), capture.clone());
        let operation = manager.begin(GitOperationKind::Read).unwrap();
        let first = operation.acquire_child(Path::new("/repo")).await.unwrap();
        assert_eq!(manager.stats().children_in_use, 1);

        // The only worktree slot and the only child slot are held; a second
        // acquisition must expire at the operation deadline instead of hanging.
        let started = std::time::Instant::now();
        let second = operation.acquire_child(Path::new("/repo")).await;
        assert!(matches!(second, Err(GitExecutionError::QueueDeadline)));
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(
            *capture
                .reasons
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            vec![GitReason::Deadline]
        );

        drop(first);
        assert_eq!(manager.stats().children_in_use, 0);
        let again = operation.acquire_child(Path::new("/repo")).await.unwrap();
        drop(again);
    }

    #[tokio::test]
    async fn mutations_do_not_wait_for_the_read_worktree_slots() {
        let manager = GitExecutionManager::new(GitExecutionLimits {
            max_child_processes: 2,
            max_reads_per_worktree: 1,
            ..limits()
        });
        let read = manager.begin(GitOperationKind::Read).unwrap();
        let _read_child = read.acquire_child(Path::new("/repo")).await.unwrap();

        let mutation = manager.begin(GitOperationKind::Mutation).unwrap();
        let child = mutation.acquire_child(Path::new("/repo")).await;
        assert!(
            child.is_ok(),
            "mutation ordering must not ride the read slots"
        );
    }

    #[test]
    fn zero_configuration_is_clamped_to_a_usable_budget() {
        let normalized = GitExecutionLimits {
            max_child_processes: 0,
            max_reads_per_worktree: 0,
            max_outstanding_operations: 0,
            read_deadline: Duration::ZERO,
            mutation_deadline: Duration::ZERO,
        }
        .normalized();
        assert_eq!(normalized.max_child_processes, 1);
        assert_eq!(normalized.max_reads_per_worktree, 1);
        assert_eq!(normalized.max_outstanding_operations, 1);
        assert_eq!(normalized.read_deadline, Duration::from_millis(1));
        assert_eq!(normalized.mutation_deadline, Duration::from_millis(1));
    }
}
