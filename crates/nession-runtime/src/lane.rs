//! The two lanes a connection's reader dispatches into (`#961-C`, `#961-D`,
//! `#961-E`, converged in `#961-F`).
//!
//! A request is answered whenever it finishes, because the envelope's `id` is
//! what correlates it — the *position* of a reply carries nothing (see
//! `docs/architecture/protocol.md`). What the protocol does need is that some
//! things keep their order and that the work in flight is bounded, and neither
//! of those is "run everything where it stands". So the reader keeps the frames
//! whose ordering is load-bearing for itself and hands the rest to one of two
//! lanes:
//!
//! | lane | what is on it | waiting API | non-blocking API (`#4433`) |
//! |---|---|---|---|
//! | [`QueryLane`] | a read-only unit | **wait** — the caller stops reading until a slot frees | **refuse** — [`QueryLane::try_dispatch`] returns [`AdmitError::Saturated`] |
//! | [`KeyedLane`] | a mutation, keyed by the resource it mutates | **wait** — the caller stops reading until that key's queue frees a slot | **refuse** — [`KeyedLane::try_enqueue`] returns [`AdmitError::Saturated`] |
//!
//! Neither lane **silently** drops, and that is a property of what they carry
//! rather than a preference: every frame on them is a request with an `id` and a
//! caller waiting for an answer, and "the answer is never sent" is not a policy
//! — it is a hang the peer cannot tell from a slow backend. What the
//! non-blocking API refuses, it refuses *explicitly*: the caller answers the
//! request with an overload outcome, or the connection ends if that answer
//! cannot be delivered. What *is* droppable on these connections is coalesced
//! elsewhere and deliberately (a resize, a state push; see the runtimes'
//! outbound paths).
//!
//! ## Non-blocking admission and steady-state reaping (`#4433`)
//!
//! A reader must not park on a business permit: doing so stops heartbeat,
//! control and stream processing behind an ordinary request. So the reader
//! uses the `try_*` half, and a full lane is an outcome it answers rather than
//! a reason it stops reading. Both halves remain available — the waiting API is
//! still what a non-reader caller (an MCP command, a test) may use when it has
//! nothing else to do.
//!
//! Three bookkeeping rules go with that:
//!
//! * **Reap in steady state.** A `JoinSet` keeps a finished task's record until
//!   someone joins it. Every admission reaps what has finished, so retained
//!   records track live work rather than the connection's message count.
//! * **Record the end.** Panic and cancellation are counted where the task is
//!   joined; a panicking mutation is caught inside its key's worker so the key
//!   is released and the rest of its queue still runs.
//! * **Refusal reserves nothing.** A refused query holds no permit; a refused
//!   mutation holds no connection slot, no queue entry and no worker. The
//!   shared-lane claim is released when the refusal is returned.
//!
//! ## Who owns the keyed lane
//!
//! A key is a statement about a *resource*, so the lane that orders work by key
//! belongs at the scope the resource is. [`Lanes::new`] gives a connection a
//! lane of its own, which is the right answer when its keys name only state that
//! connection owns. [`Lanes::shared`] gives every connection of one runtime the
//! *same* lane, and the caller that builds it is the one that owns the
//! resources the keys name — a session manager, a file sandbox, a registry. A
//! lane built per connection around runtime-global resources would promise
//! `same resource + same connection → FIFO`, which says nothing about the case
//! it is meant to cover: two peers mutating one session.
//!
//! The two halves of the lane are not owned at the same scope in
//! [`Lanes::shared`], and that is the point of it rather than an inconsistency:
//!
//! * **ordering** follows the resource — one worker per key, one queue per key,
//!   for the whole runtime;
//! * **admission** follows the connection — the bound on how many mutations one
//!   peer may have in flight is the connection's, because the thing that waits
//!   is the connection's reader and the number it protects is that
//!   connection's tasks. A bound shared by every peer is a budget one peer can
//!   spend on behalf of the others, which is not a bound on the peer at all.
//!
//! Both halves are how `#961`'s "并发必须有界" is met: the number of mutations a
//! connection has in flight is a number, and it is the same number whatever
//! resources the frames name.
//!
//! ## Why the bound is a bound on the *reader*
//!
//! [`QueryLane::dispatch`] and [`KeyedLane::enqueue`] wait when the lane they
//! feed is full, and the waiter is the read loop — so a connection that has
//! filled a lane stops being read from. That is the whole of `#961`'s "no
//! per-message unbounded `tokio::spawn`": the tasks a connection may have in
//! flight is a number, and the way it is enforced is that the frame which would
//! exceed it is not read until there is room for it. The bound is per connection
//! rather than process-wide, because what it protects is the *connection's*
//! ability to make progress, and one busy browser must not consume the fleet's
//! budget — which is why [`Lanes::shared`] keeps its admission bound on the
//! connection even though the ordering lane it feeds is the runtime's.
//!
//! Waiting on a lane does not hold the connection's *writes*: each runtime's
//! outbound path is its own task with its own bound, so a reader parked on a
//! full lane still has its ping written and its terminal frames relayed.
//!
//! ## What a bound does not buy, unless it is asked for
//!
//! A per-key queue bounds how far ahead of the backend one *resource* may get.
//! It does not bound how many resources are being mutated at once: one worker
//! per key still means one worker per resource named, and a peer naming a
//! thousand sessions has a thousand workers, each inside its own depth. That
//! second bound is a separate decision and there are two ways to state it, one
//! per scope:
//!
//! * [`KeyedLane::with_worker_budget`] bounds how many resources one *lane* may
//!   be mutating at once. On a lane a connection owns, that is the connection's
//!   bound; on a lane the runtime owns, it is the runtime's.
//! * [`Lanes::shared`] bounds how many mutations one *connection* may have in
//!   flight while the lane itself stays unbudgeted, which is the same statement
//!   made where the waiter is.
//!
//! Neither is a default, because a per-key queue is a statement about ordering
//! and a runtime whose resources are few does not need a second bound and would
//! not have had one — see the constructors.
//!
//! ## The label
//!
//! Every log line here is prefixed with the calling runtime's name, because the
//! same mechanism serves three connections with three different failure modes
//! and "the lane is full" is not actionable without knowing whose. The Server
//! passes `""`, which is what makes its existing lines read as they did.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::future::Future;
use std::hash::Hash;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use futures_util::FutureExt;
use tokio::sync::{Mutex, Notify, OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinSet;
use tracing::{debug, error, warn};

use crate::metrics::{self, Direction, Domain, Labels, MetricsIdentity, ReasonKind, ResultKind};

/// Labels for a lane event. Only the bounded vocabulary is used; the adapter
/// that owns the runtime identity adds `runtime`/`peer` when it emits its own.
fn lane_labels(domain: Domain, direction: Direction) -> Labels {
    Labels::new().domain(domain).direction(direction)
}

/// The bounded labels for one emit site, carrying the connection's identity when
/// its owner supplied one (#4437 SC-02).
fn lane_labels_with(
    identity: Option<MetricsIdentity>,
    domain: Domain,
    direction: Direction,
) -> Labels {
    match identity {
        Some(identity) => lane_labels(domain, direction).identity(identity),
        None => lane_labels(domain, direction),
    }
}

// Process-wide task gauges (#4437).
//
// A per-lane gauge emitted under the same label set is last-writer-wins: one
// connection's sample erases another's, and a sample emitted only at admission
// never settles. These two counters are the process aggregate; every lane moves
// them and the emitted sample is read from the atomic under one lock, so the
// final emission after quiescence is the true zero.
static TASKS_ACTIVE: AtomicI64 = AtomicI64::new(0);
static TASKS_RETAINED: AtomicI64 = AtomicI64::new(0);
static TASK_GAUGE_LOCK: StdMutex<()> = StdMutex::new(());

/// Move both process task counters and emit the resulting aggregate.
fn task_gauges(delta_active: i64, delta_retained: i64) {
    let _guard = TASK_GAUGE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let active = TASKS_ACTIVE.fetch_add(delta_active, Ordering::Relaxed) + delta_active;
    let retained = TASKS_RETAINED.fetch_add(delta_retained, Ordering::Relaxed) + delta_retained;
    let labels = lane_labels(Domain::Request, Direction::Internal);
    metrics::gauge("ws_task_active", labels, active.max(0) as f64);
    metrics::gauge("ws_task_retained", labels, retained.max(0) as f64);
}

/// One running query, counted in the process aggregate for its whole life.
///
/// A guard rather than a line in `run`: an aborted task's future is dropped
/// without resuming, so the decrement must live in `Drop`. The permit is
/// separate and still releases the slot at completion.
struct ActiveTask;

impl Drop for ActiveTask {
    fn drop(&mut self) {
        task_gauges(-1, 0);
    }
}

/// A boxed unit of work, as the key lane carries it.
///
/// Boxed because the key lane keeps work in a queue until a worker can run it,
/// and the futures a reader produces are all different types. One allocation per
/// queued frame, on a path that already parses a JSON envelope.
pub type Work = Pin<Box<dyn Future<Output = ()> + Send + 'static>>;

/// What a caller can see about a connection's query lane.
///
/// A bound that cannot be observed is indistinguishable from an outage, and
/// "the lane was full" is the fact a reader of these numbers is looking for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LaneSnapshot {
    /// Queries running right now.
    pub in_flight: usize,
    /// The bound `in_flight` moves within.
    pub bound: usize,
    /// Queries admitted since the connection opened.
    pub started: u64,
    /// Queries that have finished, answered or not.
    pub completed: u64,
    /// The most that were ever in flight at once.
    pub peak_in_flight: u64,
    /// Admissions that found the lane full and made the reader wait.
    pub admission_waits: u64,
    /// Finished tasks the lane has reaped in steady state (`#4433`).
    ///
    /// A `JoinSet` keeps a finished task's record until someone joins it. A
    /// reader that only joined at `drain`/`shutdown` retained one record per
    /// query the connection had ever run; this is the count the steady-state
    /// reap has removed.
    pub reaped: u64,
    /// Admissions refused because the caller would not wait.
    pub refused: u64,
    /// Tasks that ended by panicking, recorded where they were reaped.
    pub panics: u64,
    /// Task records still held: running plus finished-but-not-yet-reaped.
    ///
    /// This is the retention bound, not a count of running work. A lane that
    /// reaps in steady state keeps it at or below `bound`.
    pub retained: usize,
}

/// What a caller can see about a connection's keyed mutation lane.
///
/// `keys` and `queued` are the two numbers that tell "one resource is flooded"
/// apart from "the connection is busy": the first says how many distinct
/// resources have work, the second how much work is waiting in total. Four
/// mutations queued across four resources is a busy connection, while four
/// queued in *one* resource is one client being scripted ahead of its backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeySnapshot {
    /// Resources with a worker running or work queued.
    pub keys: usize,
    /// Mutations queued and not yet started.
    pub queued: usize,
    /// The bound one key's queue moves within.
    pub depth: usize,
    /// The lane-wide worker budget, when the runtime stated one (#4433 SC-02):
    /// the process-wide bound on how many resources may be mutating at once.
    pub worker_budget: Option<usize>,
    /// The deepest single key's queue: the per-key depth that is furthest ahead.
    ///
    /// `#961`'s backpressure section asks for per-key queue depth to be
    /// observable, and it is only meaningful against a key — see this struct's
    /// docs. `keys` and `queued` tell the two cases apart, and this is the depth
    /// of whichever key is furthest ahead. It is `0` for an idle lane.
    pub deepest: usize,
    /// Mutations started since the connection opened.
    pub started: u64,
    /// Mutations that have finished.
    pub completed: u64,
    /// Enqueues that found the key's queue full — or, when there is a worker
    /// budget, found it spent — and made the reader wait.
    pub admission_waits: u64,
    /// Enqueues refused because the caller would not wait.
    pub refused: u64,
    /// Finished workers the lane has reaped in steady state (`#4433`).
    pub reaped: u64,
    /// Work that ended by panicking, recorded where it was reaped.
    pub panics: u64,
    /// Worker task records still held: running plus finished-but-not-yet-reaped.
    pub retained: usize,
}

/// One line describing what a connection's lanes did, for the teardown log.
///
/// The query half is always the connection's. The mutation half is the lane's
/// own numbers, and on a shared lane ([`Lanes::shared`]) that lane is the
/// runtime's rather than this connection's — the counters describe every
/// mutation that went through it. A caller that wants the connection's own
/// share as well has [`Lanes::admission_waits`], and the two together are the
/// honest picture: what the lane ever did, and how often this peer waited.
///
/// `#961`'s backpressure section asks that "metrics/logging can observe queue
/// saturation, in-flight count, per-key queue depth", and until this existed the
/// snapshots above were read by nothing outside the tests that assert on them —
/// a bound whose numbers nobody reads is indistinguishable from a bound nobody
/// checked. This is the production reader: every connection states what its
/// lanes did as it closes, in one line, at the level the lane's own saturation
/// events use.
///
/// The numbers are the *counters* rather than the instantaneous queue depths,
/// and that is what makes a teardown the right place to read them: by the time a
/// connection ends, `queued` is zero because the work is over, while
/// `peak_in_flight` and `admission_waits` still say whether the bound was ever
/// reached and how far the resource queues got. The instantaneous depth, and
/// which key it belonged to, is logged where it happens (`KeyedLane::enqueue`)
/// — the two together are the whole picture.
pub fn summary(queries: &LaneSnapshot, keys: &KeySnapshot) -> String {
    format!(
        "queries: started={} completed={} peak_in_flight={} of {} admission_waits={} \
         refused={} retained={} reaped={} panics={}; \
         mutations: started={} completed={} queued={} deepest={} of {} admission_waits={} \
         refused={} retained={} reaped={} panics={}",
        queries.started,
        queries.completed,
        queries.peak_in_flight,
        queries.bound,
        queries.admission_waits,
        queries.refused,
        queries.retained,
        queries.reaped,
        queries.panics,
        keys.started,
        keys.completed,
        keys.queued,
        keys.deepest,
        keys.depth,
        keys.admission_waits,
        keys.refused,
        keys.retained,
        keys.reaped,
        keys.panics,
    )
}

/// Why a lane refused work it did not accept (`#4433`).
///
/// `Saturated` is an outcome, not an error: the caller has a frame that must be
/// answered, and the honest answer is an explicit overload rather than a
/// reader parked on a business permit. `Closed` means the connection is over,
/// so there is nothing left to answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdmitError {
    /// The lane has no free slot/permit and this caller may not wait.
    Saturated,
    /// The lane's owner is gone; the connection must end.
    Closed,
}

#[derive(Default)]
struct QueryCounters {
    started: AtomicU64,
    completed: AtomicU64,
    peak_in_flight: AtomicU64,
    admission_waits: AtomicU64,
    refused: AtomicU64,
    reaped: AtomicU64,
    panics: AtomicU64,
}

/// The read-only frames one connection has in flight.
pub struct QueryLane {
    /// The runtime/peer/transport this connection belongs to (#4437 SC-02).
    identity: Option<MetricsIdentity>,
    /// One permit per query in flight.
    permits: Arc<Semaphore>,
    /// The tasks themselves — a `JoinSet` rather than a `Vec<JoinHandle>`
    /// because the reader has to be able to wait for all of them before an
    /// ordered frame, and to end them all when the connection does.
    tasks: JoinSet<()>,
    counters: Arc<QueryCounters>,
    bound: usize,
    label: &'static str,
}

impl QueryLane {
    /// A lane that admits `bound` queries at a time.
    ///
    /// A bound of zero would be a connection that can never answer a query, so
    /// it is raised to one rather than obeyed: the value comes from the calling
    /// runtime (a config field, or its own constant), and "the lane is shut" is
    /// not a thing a deployment can mean.
    pub fn new(bound: usize, label: &'static str) -> Self {
        let bound = bound.max(1);
        Self {
            identity: None,
            permits: Arc::new(Semaphore::new(bound)),
            tasks: JoinSet::new(),
            counters: Arc::new(QueryCounters::default()),
            bound,
            label,
        }
    }

    /// State the runtime/peer/transport this lane belongs to (#4437 SC-02).
    pub fn set_identity(&mut self, identity: Option<MetricsIdentity>) {
        self.identity = identity;
    }

    /// The same, as a builder for a connection that is being constructed.
    pub fn with_metrics_identity(mut self, identity: MetricsIdentity) -> Self {
        self.set_identity(Some(identity));
        self
    }

    fn labels(&self, domain: Domain, direction: Direction) -> Labels {
        lane_labels_with(self.identity, domain, direction)
    }

    /// Admit one query and run it on its own task, waiting for a slot first.
    ///
    /// The future is not polled until the task starts, so nothing about the work
    /// happens before it has a slot.
    pub async fn dispatch<F>(&mut self, work: F)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        self.reap();
        let permit = self.acquire().await;
        self.start(work, permit);
    }

    /// Admit one query **without waiting**, or refuse it (`#4433`).
    ///
    /// This is the admission a reader uses: a full lane is an outcome the
    /// caller answers explicitly, not a reason to stop reading. The work is
    /// dropped on refusal, before it is polled, so nothing of it happens.
    pub fn try_dispatch<F>(&mut self, work: F) -> Result<(), AdmitError>
    where
        F: Future<Output = ()> + Send + 'static,
    {
        self.reap();
        let permit = match Arc::clone(&self.permits).try_acquire_owned() {
            Ok(permit) => permit,
            Err(tokio::sync::TryAcquireError::NoPermits) => {
                self.counters.refused.fetch_add(1, Ordering::Relaxed);
                metrics::counter(
                    "ws_admission_refused",
                    self.labels(Domain::Request, Direction::Inbound)
                        .result(ResultKind::Refused)
                        .reason(ReasonKind::Saturated),
                );
                debug!(
                    "{}query lane is full ({} in flight of {}); refusing the frame explicitly",
                    self.label,
                    self.in_flight(),
                    self.bound
                );
                return Err(AdmitError::Saturated);
            }
            Err(tokio::sync::TryAcquireError::Closed) => return Err(AdmitError::Closed),
        };
        self.start(work, Some(permit));
        Ok(())
    }

    /// Count and spawn one already-admitted query.
    fn start<F>(&mut self, work: F, permit: Option<OwnedSemaphorePermit>)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        self.counters.started.fetch_add(1, Ordering::Relaxed);
        self.counters
            .peak_in_flight
            .fetch_max(self.in_flight() as u64, Ordering::Relaxed);
        task_gauges(1, 1);
        self.tasks.spawn(run(
            work,
            permit,
            Arc::clone(&self.counters),
            ActiveTask,
            self.identity,
        ));
        metrics::counter(
            "ws_admission_accepted",
            self.labels(Domain::Request, Direction::Inbound)
                .result(ResultKind::Accepted),
        );
    }

    /// Reap finished tasks without waiting (`#4433`).
    ///
    /// Called on every admission so the retained record count tracks live work
    /// rather than the connection's message count. A panic is logged and
    /// counted here, which is the only place it is visible.
    fn reap(&mut self) {
        let mut reaped = 0i64;
        while let Some(joined) = self.tasks.try_join_next() {
            reaped += 1;
            self.counters.reaped.fetch_add(1, Ordering::Relaxed);
            metrics::counter(
                "ws_task_reaped",
                self.labels(Domain::Request, Direction::Internal)
                    .result(ResultKind::Reaped),
            );
            if report(&joined, self.label, "query") == Outcome::Panicked {
                self.counters.panics.fetch_add(1, Ordering::Relaxed);
                metrics::counter(
                    "ws_task_panicked",
                    self.labels(Domain::Request, Direction::Internal)
                        .result(ResultKind::Panicked)
                        .reason(ReasonKind::Panic),
                );
            }
        }
        if reaped > 0 {
            task_gauges(0, -reaped);
        }
    }

    /// Wait for every query in flight.
    ///
    /// The barrier in front of an ordered frame calls this: everything read
    /// before that frame has finished by the time it is applied, which is what
    /// makes an identity or a mode transition ordered without making every other
    /// frame ordered too.
    pub async fn drain(&mut self) {
        let mut drained = 0i64;
        while let Some(joined) = self.tasks.join_next().await {
            drained += 1;
            self.counters.reaped.fetch_add(1, Ordering::Relaxed);
            if report(&joined, self.label, "query") == Outcome::Panicked {
                self.counters.panics.fetch_add(1, Ordering::Relaxed);
            }
        }
        if drained > 0 {
            task_gauges(0, -drained);
        }
    }

    /// End every query in flight and wait for them to stop, for at most `grace`.
    ///
    /// Called when the connection ends. Aborting is what keeps an abandoned
    /// query from writing to a connection that is closing *and* from holding it
    /// open: a query parked in a reply send holds a sender, and the writer only
    /// stops once every sender is gone. The grace is a ceiling on a wait that
    /// should not happen — a task stops at its first await point after the abort
    /// — not a budget anything is expected to use.
    pub async fn shutdown(&mut self, grace: Duration) {
        self.tasks.abort_all();
        if tokio::time::timeout(grace, self.drain()).await.is_err() {
            warn!(
                "{}query lane: {} task(s) did not stop within {grace:?}; abandoning them",
                self.label,
                self.tasks.len()
            );
        }
    }

    /// What this lane is doing, for logging and tests.
    pub fn snapshot(&self) -> LaneSnapshot {
        LaneSnapshot {
            in_flight: self.in_flight(),
            bound: self.bound,
            started: self.counters.started.load(Ordering::Relaxed),
            completed: self.counters.completed.load(Ordering::Relaxed),
            peak_in_flight: self.counters.peak_in_flight.load(Ordering::Relaxed),
            admission_waits: self.counters.admission_waits.load(Ordering::Relaxed),
            reaped: self.counters.reaped.load(Ordering::Relaxed),
            refused: self.counters.refused.load(Ordering::Relaxed),
            panics: self.counters.panics.load(Ordering::Relaxed),
            retained: self.tasks.len(),
        }
    }

    /// Queries holding a slot: the bound minus the permits left. Read from the
    /// semaphore rather than from a task count, because a task that has been
    /// aborted but not yet polled still holds its slot — and this is the number
    /// a producer would wait for.
    fn in_flight(&self) -> usize {
        self.bound.saturating_sub(self.permits.available_permits())
    }

    /// Take a slot for one query, waiting for one if the lane is full.
    ///
    /// `None` means the semaphore was closed, which nothing in this module does.
    /// It is spelled as an `Option` rather than an `expect` because the runtime
    /// crates deny `expect_used` outside tests, and because the arm does have an
    /// honest answer: the caller has a frame in hand that a client is waiting
    /// on, so it runs — unboundedly, once, rather than dropping a request nobody
    /// would hear about.
    async fn acquire(&mut self) -> Option<OwnedSemaphorePermit> {
        let permits = Arc::clone(&self.permits);
        if let Ok(permit) = Arc::clone(&permits).try_acquire_owned() {
            return Some(permit);
        }
        self.counters
            .admission_waits
            .fetch_add(1, Ordering::Relaxed);
        metrics::counter(
            "ws_admission_waited",
            self.labels(Domain::Request, Direction::Inbound),
        );
        debug!(
            "{}query lane is full ({} in flight of {}); the connection waits for a slot \
             before reading on",
            self.label,
            self.in_flight(),
            self.bound
        );
        permits.acquire_owned().await.ok()
    }
}

impl Drop for QueryLane {
    fn drop(&mut self) {
        let remaining = i64::try_from(self.tasks.len()).unwrap_or(i64::MAX);
        if remaining > 0 {
            // These records are going away with the lane. Their tasks are
            // aborted by the JoinSet drop and counted by their `ActiveTask`
            // guards; only the retained count is ours to settle here.
            task_gauges(0, -remaining);
        }
    }
}

/// Run the work while holding its slot, and count it when it ends.
///
/// The permit is dropped before the completion is counted, so `in_flight` means
/// "running" rather than "admitted", and a slot is free the moment the work is.
async fn run<F>(
    work: F,
    permit: Option<OwnedSemaphorePermit>,
    counters: Arc<QueryCounters>,
    _active: ActiveTask,
    identity: Option<MetricsIdentity>,
) where
    F: Future<Output = ()>,
{
    let started = std::time::Instant::now();
    // A query handler panicking must not turn its slot into a retained record
    // forever: the slot is released and the query is counted as finished, with
    // the panic recorded beside it (`#4433`).
    match std::panic::AssertUnwindSafe(work).catch_unwind().await {
        Ok(()) => {}
        Err(_) => {
            counters.panics.fetch_add(1, Ordering::Relaxed);
        }
    }
    drop(permit);
    counters.completed.fetch_add(1, Ordering::Relaxed);
    let elapsed_ms = started.elapsed().as_secs_f64() * 1_000.0;
    metrics::record(
        "ws_request_duration",
        lane_labels_with(identity, Domain::Request, Direction::Internal)
            .result(ResultKind::Completed),
        elapsed_ms,
    );
    crate::telemetry_sink::record_request_correlation(
        identity
            .map(|id| id.runtime)
            .unwrap_or(metrics::RuntimeKind::Server),
        Domain::Request,
        ResultKind::Completed,
        elapsed_ms,
    );
}

/// How a joined task ended, for the counters at the reap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Completed,
    Cancelled,
    Panicked,
}

/// Report a joined task, whichever way it ended.
///
/// A panicked task is a bug in a handler, and the peer's own timeout is where it
/// surfaces; this log line is the only place the panic is visible at all. A
/// cancelled one is the connection ending, which is the design and not news.
fn report(joined: &Result<(), tokio::task::JoinError>, label: &str, lane: &str) -> Outcome {
    match joined {
        Ok(()) => Outcome::Completed,
        Err(e) if e.is_panic() => {
            error!("{label}{lane} lane: a task panicked: {e}");
            Outcome::Panicked
        }
        Err(e) => {
            debug!("{label}{lane} lane: a task was cancelled: {e}");
            Outcome::Cancelled
        }
    }
}

/// One resource's pending mutations and the worker that runs them.
#[derive(Default)]
struct KeyQueue {
    pending: VecDeque<Work>,
    /// Whether a worker task exists for this key.
    ///
    /// The flag and the queue live under the same lock, which is what makes
    /// "exactly one worker per key" a fact rather than a race: whoever flips it
    /// is the one that spawns, and whoever reads it `true` only enqueues.
    worker: bool,
}

/// How many resources may be mutated at once, when a runtime asks for a bound.
///
/// [`KeyedLane::new`] leaves this unset, and that is the honest default: a
/// per-key queue is a statement about *ordering*, and a runtime whose keys are
/// already few (a socket serving one browser's sessions, a Server's own
/// registry) does not need a second bound and would not have had one.
struct WorkerBudget {
    permits: Arc<Semaphore>,
    /// The bound, kept for the log line rather than re-derived: a message that
    /// said `16` because that is today's constant would go on saying it after
    /// the constant moved.
    bound: usize,
}

/// Per-resource FIFO for mutations (`#961-D`, `#961-E`).
///
/// One worker per key, spawned when the key has work and gone when it does not.
/// Work is queued in arrival order and run in that order, so a mutation can
/// never overtake an earlier mutation of the same resource — which is the
/// guarantee `#961` calls "mutation side effects must not become
/// nondeterministic under concurrency". Different keys have different queues and
/// different workers, so they are independent by construction rather than by the
/// reader happening to interleave them.
///
/// An idle key is removed from the map when its worker finishes, so the map
/// holds only the resources actually in flight and cannot grow with everything
/// the connection has ever touched.
///
/// `K` is the runtime's own resource key (its variants name the kinds of
/// resource *that* runtime has) and is used here only for identity and for the
/// log line: the lane never reads a key's text, which is what keeps a session
/// named after an env file from being the same key as that file.
pub struct KeyedLane<K> {
    inner: Arc<KeyInner<K>>,
    /// The worker tasks.
    ///
    /// Behind a lock of its own so that admitting a mutation needs `&self`
    /// rather than `&mut self`: the lane is reached from the reader, and a reader
    /// parked on a full key is *still* reachable from elsewhere. (The tests are
    /// what "elsewhere" is here, and they found it — an exclusive admit would
    /// have made the observation of a full queue a deadlock.) The guard is taken
    /// only to spawn, and never held across an await.
    ///
    /// `drain` and `shutdown` do take `&mut self`, which is honest: only the
    /// reader ever ends a lane, and it has the lane to itself when it does.
    workers: Mutex<JoinSet<()>>,
}

struct KeyInner<K> {
    /// The queues, and the only lock this lane takes. Never held across an
    /// await: every critical section here is a `VecDeque` push or pop.
    queues: Mutex<HashMap<K, KeyQueue>>,
    depth: usize,
    /// One permit per key that may have a worker running, when the runtime asked
    /// for a bound. Taken when a worker is spawned and held until it exits, so it
    /// bounds how many resources are being mutated at once.
    ///
    /// An `Arc` because a worker takes an *owned* permit: it outlives the
    /// method that took it, and a borrow of the lane would make every worker
    /// borrow the lane it belongs to.
    budget: Option<WorkerBudget>,
    /// Signalled whenever a queue loses an entry, and when a key goes idle, so an
    /// enqueue waiting for room and a `drain` waiting for the last mutation both
    /// re-check. Coarse on purpose — it does not say *which* key moved, and a
    /// waiter woken for another key simply waits again.
    room: Notify,
    started: AtomicU64,
    completed: AtomicU64,
    admission_waits: AtomicU64,
    refused: AtomicU64,
    reaped: AtomicU64,
    panics: AtomicU64,
    label: &'static str,
    /// The runtime/peer/transport this lane's owner belongs to (#4437 SC-02).
    identity: Option<MetricsIdentity>,
}

impl<K> KeyedLane<K>
where
    K: Clone + Eq + Hash + fmt::Display + Send + Sync + 'static,
{
    /// A lane with a per-key queue depth and no global worker budget.
    ///
    /// Both numbers are the caller's: a concurrency policy belongs to the
    /// runtime that implements it (`#961` constraints), so nothing here picks a
    /// default. The depth is raised to one rather than obeyed at zero — a lane
    /// that can never queue a mutation is not a lane.
    pub fn new(depth: usize, label: &'static str) -> Self {
        Self::build(depth, None, label)
    }

    /// The same, with a bound on how many resources may be mutated at once.
    ///
    /// See this module's docs: a per-key depth bounds how far ahead of the
    /// backend one resource may get, and does not bound how many resources are
    /// in flight. A runtime that wants the second bound states it here; the
    /// reader waits for a permit exactly where it waits for queue depth, so
    /// "the reader is what waits" holds for both halves.
    pub fn with_worker_budget(depth: usize, workers: usize, label: &'static str) -> Self {
        Self::build(
            depth,
            Some(WorkerBudget {
                permits: Arc::new(Semaphore::new(workers.max(1))),
                bound: workers.max(1),
            }),
            label,
        )
    }

    fn build(depth: usize, budget: Option<WorkerBudget>, label: &'static str) -> Self {
        Self {
            inner: Arc::new(KeyInner {
                queues: Mutex::new(HashMap::new()),
                depth: depth.max(1),
                budget,
                room: Notify::new(),
                started: AtomicU64::new(0),
                completed: AtomicU64::new(0),
                admission_waits: AtomicU64::new(0),
                refused: AtomicU64::new(0),
                reaped: AtomicU64::new(0),
                panics: AtomicU64::new(0),
                label,
                identity: None,
            }),
            workers: Mutex::new(JoinSet::new()),
        }
    }

    /// State the runtime/peer/transport this lane's owner belongs to (#4437
    /// SC-02). Called before any worker exists.
    pub fn set_identity(&mut self, identity: Option<MetricsIdentity>) {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            inner.identity = identity;
        }
    }

    fn labels(&self, domain: Domain, direction: Direction) -> Labels {
        lane_labels_with(self.inner.identity, domain, direction)
    }

    /// Queue one mutation, waiting for room in that key's queue if it is full.
    ///
    /// The wait is the backpressure: while it lasts the reader is not reading, so
    /// the queue cannot grow with the message count. See this module's docs for
    /// why the waiter is the reader and what that costs.
    pub async fn enqueue(&self, key: K, work: Work) {
        self.enqueue_with(key, work, None).await;
    }

    /// The same, with the admitting connection's identity for attribution.
    pub async fn enqueue_with(&self, key: K, work: Work, identity: Option<MetricsIdentity>) {
        let identity = identity.or(self.inner.identity);
        self.reap_workers().await;
        metrics::counter(
            "ws_admission_accepted",
            lane_labels_with(identity, Domain::Request, Direction::Inbound)
                .result(ResultKind::Accepted),
        );
        let mut work = Some(work);
        loop {
            // Register for the wake-up *before* looking, so a queue that frees
            // its last slot between the look and the await is not a lost
            // wake-up. `enable` is what makes the registration happen here
            // rather than at the first poll.
            let room = self.inner.room.notified();
            tokio::pin!(room);
            room.as_mut().enable();

            let spawn = {
                let mut queues = self.inner.queues.lock().await;
                let queue = queues.entry(key.clone()).or_default();
                if queue.pending.len() < self.inner.depth {
                    // `work` is `None` only after a successful push, and that
                    // path returns; this arm is unreachable, and spelled so
                    // rather than as an `expect`, which the runtime crates deny.
                    let Some(queued) = work.take() else { return };
                    queue.pending.push_back(queued);
                    if queue.worker {
                        false
                    } else {
                        queue.worker = true;
                        true
                    }
                } else {
                    false
                }
            };

            if spawn {
                // Room for one more key's worker, or the reader waits for one —
                // the global half of this lane's bound, where the runtime asked
                // for it. Taken *before* the worker exists rather than inside it,
                // so "how many workers" and "how many permits" are the same
                // number and a worker that is merely slow cannot be mistaken for
                // one that is not there.
                let permit = match &self.inner.budget {
                    None => None,
                    Some(budget) => match Arc::clone(&budget.permits).try_acquire_owned() {
                        Ok(permit) => Some(permit),
                        Err(_) => {
                            self.inner.admission_waits.fetch_add(1, Ordering::Relaxed);
                            debug!(
                                "{}key lane: {} resources are already being mutated; the \
                                 connection waits for one of them to finish",
                                self.inner.label, budget.bound
                            );
                            // `acquire` rather than a loop: the semaphore is
                            // never closed here (nothing calls `close` on it),
                            // and a closed one means this lane is over anyway.
                            let Ok(permit) = Arc::clone(&budget.permits).acquire_owned().await
                            else {
                                return;
                            };
                            Some(permit)
                        }
                    },
                };

                self.inner.started.fetch_add(1, Ordering::Relaxed);
                let inner = Arc::clone(&self.inner);
                let worker_key = key;
                let identity = self.inner.identity;
                let mut workers = self.workers.lock().await;
                workers.spawn(async move {
                    let _permit = permit;
                    work_key(inner, worker_key, identity).await
                });
                return;
            }
            if work.is_none() {
                return;
            }
            self.inner.admission_waits.fetch_add(1, Ordering::Relaxed);
            debug!(
                "{}key lane: `{key}` is at its queue depth ({}); the connection waits \
                 before reading on",
                self.inner.label, self.inner.depth
            );
            room.await;
        }
    }

    /// Queue one mutation **without waiting**, or refuse it (`#4433`).
    ///
    /// The atomic half of admission: the depth check, the worker-budget
    /// reservation and the queue push happen under one lock, so a caller
    /// either holds a slot for the whole claim or holds nothing. The work is
    /// dropped on refusal before it is polled.
    pub async fn try_enqueue(&self, key: K, work: Work) -> Result<(), AdmitError> {
        self.try_enqueue_with(key, work, None).await
    }

    /// The same, with the admitting connection's identity for attribution.
    pub async fn try_enqueue_with(
        &self,
        key: K,
        work: Work,
        identity: Option<MetricsIdentity>,
    ) -> Result<(), AdmitError> {
        let identity = identity.or(self.inner.identity);
        self.reap_workers().await;
        let mut work = Some(work);
        let spawn = {
            let mut queues = self.inner.queues.lock().await;
            // Refuse before creating the key's entry. `entry().or_default()` on
            // a key that is then refused would leave an empty queue behind for
            // good: the map would grow with every refused key and `drain()`
            // would wait on a key nothing can ever fill (#4433).
            if queues
                .get(&key)
                .is_some_and(|queue| queue.pending.len() >= self.inner.depth)
            {
                self.inner.refused.fetch_add(1, Ordering::Relaxed);
                metrics::counter(
                    "ws_admission_refused",
                    lane_labels_with(identity, Domain::Request, Direction::Inbound)
                        .result(ResultKind::Refused)
                        .reason(ReasonKind::Capacity),
                );
                debug!(
                    "{}key lane: `{key}` is at its queue depth ({}); refusing the frame explicitly",
                    self.inner.label, self.inner.depth
                );
                return Err(AdmitError::Saturated);
            }
            let needs_worker = match queues.get(&key) {
                Some(queue) => !queue.worker,
                None => true,
            };
            let permit = match (&self.inner.budget, needs_worker) {
                (Some(budget), true) => match Arc::clone(&budget.permits).try_acquire_owned() {
                    Ok(permit) => Some(permit),
                    Err(_) => {
                        self.inner.refused.fetch_add(1, Ordering::Relaxed);
                        metrics::counter(
                            "ws_admission_refused",
                            lane_labels_with(identity, Domain::Request, Direction::Inbound)
                                .result(ResultKind::Refused)
                                .reason(ReasonKind::Capacity),
                        );
                        debug!(
                            "{}key lane: {} resources are already being mutated; refusing the \
                             frame explicitly",
                            self.inner.label, budget.bound
                        );
                        return Err(AdmitError::Saturated);
                    }
                },
                _ => None,
            };
            let Some(queued) = work.take() else {
                return Ok(());
            };
            let queue = queues.entry(key.clone()).or_default();
            queue.pending.push_back(queued);
            if needs_worker {
                queue.worker = true;
                self.inner.started.fetch_add(1, Ordering::Relaxed);
                Some(permit)
            } else {
                None
            }
        };

        if let Some(permit) = spawn {
            let inner = Arc::clone(&self.inner);
            let worker_key = key;
            let mut workers = self.workers.lock().await;
            let identity = self.inner.identity;
            workers.spawn(async move {
                let _permit = permit;
                work_key(inner, worker_key, identity).await
            });
        }
        metrics::counter(
            "ws_admission_accepted",
            lane_labels_with(identity, Domain::Request, Direction::Inbound)
                .result(ResultKind::Accepted),
        );
        Ok(())
    }

    /// Reap finished workers without waiting (`#4433`).
    ///
    /// A worker's record otherwise lives until `drain`/`shutdown`; steady-state
    /// reaping keeps retained records at the number of keys that are actually
    /// active rather than every key the lane has ever served.
    async fn reap_workers(&self) {
        let mut workers = self.workers.lock().await;
        while let Some(joined) = workers.try_join_next() {
            self.inner.reaped.fetch_add(1, Ordering::Relaxed);
            metrics::counter(
                "ws_task_reaped",
                self.labels(Domain::Request, Direction::Internal)
                    .result(ResultKind::Reaped),
            );
            if report(&joined, self.inner.label, "key") == Outcome::Panicked {
                self.inner.panics.fetch_add(1, Ordering::Relaxed);
                metrics::counter(
                    "ws_task_panicked",
                    self.labels(Domain::Request, Direction::Internal)
                        .result(ResultKind::Panicked)
                        .reason(ReasonKind::Panic),
                );
            }
        }
    }

    /// Wait until every key's queue is empty and every worker has stopped.
    ///
    /// "Stopped" rather than "empty": a worker removes its key's entry as its
    /// last act, so an empty map is the point at which the last mutation has
    /// finished running rather than merely been popped.
    pub async fn drain(&mut self) {
        loop {
            let room = self.inner.room.notified();
            tokio::pin!(room);
            room.as_mut().enable();
            if self.inner.queues.lock().await.is_empty() {
                // The queue is empty, but the workers that emptied it may still
                // hold finished task records. Join them: with no keys left they
                // can only be returning, and a barrier that left retained
                // bookkeeping behind would not be a barrier.
                let inner = Arc::clone(&self.inner);
                let workers = self.workers.get_mut();
                while let Some(joined) = workers.join_next().await {
                    inner.reaped.fetch_add(1, Ordering::Relaxed);
                    if report(&joined, inner.label, "key") == Outcome::Panicked {
                        inner.panics.fetch_add(1, Ordering::Relaxed);
                    }
                }
                return;
            }
            room.await;
        }
    }

    /// End every worker, waiting at most `grace` for them to stop.
    ///
    /// **Queued work is dropped**, and that is the point of the clear at the end
    /// rather than a side effect of it. A worker pops its queue's entries as it
    /// runs them and removes the key when it finds none, so work that was queued
    /// and never started has nobody left to pop it once the workers are gone —
    /// and a lane that reported a non-empty queue after its own shutdown would
    /// be describing work that cannot run. Measured before this was fixed on all
    /// three copies: `queued == 1` after a shutdown that said it dropped the
    /// queue (`#961-F`).
    pub async fn shutdown(&mut self, grace: Duration) {
        {
            let inner = Arc::clone(&self.inner);
            let workers = self.workers.get_mut();
            workers.abort_all();
            let stopped = async {
                while let Some(joined) = workers.join_next().await {
                    inner.reaped.fetch_add(1, Ordering::Relaxed);
                    if report(&joined, inner.label, "key") == Outcome::Panicked {
                        inner.panics.fetch_add(1, Ordering::Relaxed);
                    }
                }
            };
            if tokio::time::timeout(grace, stopped).await.is_err() {
                warn!(
                    "{}key lane: {} worker(s) did not stop within {grace:?}; abandoning them",
                    self.inner.label,
                    workers.len()
                );
            }
        }

        self.inner.queues.lock().await.clear();
    }

    /// What this lane is doing, for logging and tests.
    pub async fn snapshot(&self) -> KeySnapshot {
        let (keys, queued, deepest) = {
            let queues = self.inner.queues.lock().await;
            (
                queues.len(),
                queues.values().map(|q| q.pending.len()).sum(),
                queues.values().map(|q| q.pending.len()).max().unwrap_or(0),
            )
        };
        let retained = self.workers.lock().await.len();
        KeySnapshot {
            keys,
            queued,
            depth: self.inner.depth,
            worker_budget: self.inner.budget.as_ref().map(|budget| budget.bound),
            deepest,
            started: self.inner.started.load(Ordering::Relaxed),
            completed: self.inner.completed.load(Ordering::Relaxed),
            admission_waits: self.inner.admission_waits.load(Ordering::Relaxed),
            refused: self.inner.refused.load(Ordering::Relaxed),
            reaped: self.inner.reaped.load(Ordering::Relaxed),
            panics: self.inner.panics.load(Ordering::Relaxed),
            retained,
        }
    }
}

/// Run one key's queued mutations, one at a time, until the queue is empty.
///
/// The wake-up is signalled after the lock is released on every turn, not only
/// when the key goes idle: an enqueue waiting for room is woken by any pop, and a
/// `drain` is woken by the removal that ends the key. Both register before they
/// check, so neither depends on the signal arriving at a particular moment.
async fn work_key<K>(inner: Arc<KeyInner<K>>, key: K, identity: Option<MetricsIdentity>)
where
    K: Clone + Eq + Hash + fmt::Display + Send + Sync + 'static,
{
    loop {
        let next = {
            let mut queues = inner.queues.lock().await;
            match queues
                .get_mut(&key)
                .and_then(|queue| queue.pending.pop_front())
            {
                Some(work) => Some(work),
                None => {
                    queues.remove(&key);
                    None
                }
            }
        };
        inner.room.notify_waiters();

        match next {
            Some(work) => {
                // A panic in one mutation must not strand the rest of its key's
                // queue or leave `worker: true` behind a dead task. Catch it
                // here, record it, and continue draining the key.
                match std::panic::AssertUnwindSafe(work).catch_unwind().await {
                    Ok(()) => {}
                    Err(_) => {
                        inner.panics.fetch_add(1, Ordering::Relaxed);
                        metrics::counter(
                            "ws_task_panicked",
                            lane_labels_with(identity, Domain::Request, Direction::Internal)
                                .result(ResultKind::Panicked)
                                .reason(ReasonKind::Panic),
                        );
                        error!("{}key lane: `{key}` mutation panicked", inner.label);
                    }
                }
                inner.completed.fetch_add(1, Ordering::Relaxed);
            }
            None => return,
        }
    }
}

/// Where a connection's mutations are ordered.
///
/// Two shapes, and which one a runtime uses is a statement about *who owns* the
/// resources its keys name — see this module's docs. The rest of [`Lanes`] does
/// not care which: a query is admitted the same way either way, and a mutation
/// goes to whichever keyed lane the connection has.
enum Keys<K> {
    /// The lane belongs to this connection, and dies with it.
    Own(KeyedLane<K>),
    /// The lane belongs to the runtime, and outlives every connection that
    /// dispatches into it.
    Shared(SharedKeys<K>),
}

/// One connection's use of a lane the runtime owns.
///
/// The lane is shared; the *bound* is not, and this is what keeps the two
/// statements apart:
///
/// * the connection may have at most `slots` mutations in flight — running or
///   queued — whatever keys they name, which is how "a peer naming a thousand
///   resources" stops being a thousand workers;
/// * the connection's reader is what waits for a slot, so a peer that has spent
///   its own does not spend anyone else's;
/// * and because a slot is held for exactly as long as one dispatched mutation
///   has not finished, taking *all* of them is the barrier an ordered frame
///   stands behind ([`SharedKeys::drain`]). A slot is therefore two things at
///   once, and deliberately: the count of a connection's unfinished mutations is
///   what bounds it and what the barrier waits for. Two mechanisms would be two
///   things to keep in step.
struct SharedKeys<K> {
    lane: Arc<KeyedLane<K>>,
    /// One permit per mutation this connection may have in flight.
    ///
    /// An `Arc` because a dispatched mutation takes an *owned* permit: it
    /// outlives the method that took it, and a borrow of the connection would
    /// make every mutation borrow the connection it belongs to.
    slots: Arc<Semaphore>,
    /// How many permits `slots` was built with, in the width a semaphore counts
    /// permits in. Kept rather than re-derived so the log line below does not go
    /// on saying "16" after the constant moved, and because the barrier has to
    /// ask for exactly this many.
    bound: u32,
    /// Tripped when the connection ends, which is how work this connection
    /// queued into the *shared* lane learns that nobody is waiting for it any
    /// more. Without it a disconnected peer's queued mutations would still run,
    /// and a mutation is not something to run on behalf of someone who left.
    ended: Arc<Ended>,
    admission_waits: AtomicU64,
    /// Refusals this connection saw, at its own slot or at the shared lane.
    refused: AtomicU64,
    label: &'static str,
    /// The runtime/peer/transport this connection belongs to (#4437 SC-02).
    identity: Option<MetricsIdentity>,
}

/// A one-way "this is over" signal.
///
/// A `Notify` and a flag rather than a token type from a dependency this crate
/// does not have, and the pair is what makes it safe to await: the flag makes
/// the state durable (a signal that arrived before anyone waited is not lost)
/// and the `Notify` makes waking possible. Every awaiter registers *before* it
/// looks, so the two cannot disagree.
#[derive(Default)]
struct Ended {
    flag: AtomicBool,
    wake: Notify,
}

impl Ended {
    fn end(&self) {
        self.flag.store(true, Ordering::SeqCst);
        self.wake.notify_waiters();
    }

    fn is_ended(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }

    async fn wait(&self) {
        loop {
            let woken = self.wake.notified();
            tokio::pin!(woken);
            woken.as_mut().enable();
            if self.is_ended() {
                return;
            }
            woken.await;
        }
    }
}

impl<K> SharedKeys<K>
where
    K: Clone + Eq + Hash + fmt::Display + Send + Sync + 'static,
{
    /// State the runtime/peer/transport this connection belongs to (#4437 SC-02).
    fn set_identity(&mut self, identity: Option<MetricsIdentity>) {
        self.identity = identity;
    }

    fn labels(&self, domain: Domain, direction: Direction) -> Labels {
        lane_labels_with(self.identity, domain, direction)
    }

    /// Admit one mutation, waiting for a slot if this connection is at its
    /// bound, and queue it behind its resource's own queue.
    async fn enqueue(&self, key: K, work: Work) {
        let permit = self.acquire().await;
        let ended = Arc::clone(&self.ended);
        // The slot is released when the mutation has *finished*, which is what
        // makes the count a count of unfinished mutations rather than of
        // queued ones — and what makes `drain` a barrier rather than a
        // statement about the queue. The `select!` is the other half: work this
        // connection queued before it ended does not become work it never
        // asked for.
        let admitted: Work = Box::pin(async move {
            if !ended.is_ended() {
                tokio::select! {
                    () = work => {}
                    () = ended.wait() => {}
                }
            }
            drop(permit);
        });
        self.lane.enqueue_with(key, admitted, self.identity).await;
    }

    /// Admit one mutation **without waiting**, or refuse it (`#4433`).
    ///
    /// The connection's slot is claimed first and then the shared lane's own
    /// depth is checked atomically. A refusal at either bound drops the claim,
    /// so a refused mutation reserves nothing — no slot, no queue entry, no
    /// worker.
    async fn try_enqueue(&self, key: K, work: Work) -> Result<(), AdmitError> {
        let permit = match Arc::clone(&self.slots).try_acquire_owned() {
            Ok(permit) => permit,
            Err(tokio::sync::TryAcquireError::NoPermits) => {
                self.refused.fetch_add(1, Ordering::Relaxed);
                metrics::counter(
                    "ws_admission_refused",
                    self.labels(Domain::Request, Direction::Inbound)
                        .result(ResultKind::Refused)
                        .reason(ReasonKind::Saturated),
                );
                debug!(
                    "{}key lane: this connection already has {} mutation(s) in flight; \
                     refusing the frame explicitly",
                    self.label, self.bound
                );
                return Err(AdmitError::Saturated);
            }
            Err(tokio::sync::TryAcquireError::Closed) => return Err(AdmitError::Closed),
        };
        let ended = Arc::clone(&self.ended);
        let admitted: Work = Box::pin(async move {
            if !ended.is_ended() {
                tokio::select! {
                    () = work => {}
                    () = ended.wait() => {}
                }
            }
            drop(permit);
        });
        match self
            .lane
            .try_enqueue_with(key, admitted, self.identity)
            .await
        {
            Ok(()) => Ok(()),
            Err(error) => {
                self.refused.fetch_add(1, Ordering::Relaxed);
                Err(error)
            }
        }
    }

    /// Take a slot, waiting for one if this connection has none left.
    ///
    /// `None` means the semaphore was closed, which nothing in this module does;
    /// see [`QueryLane::acquire`] for why that arm runs the frame rather than
    /// dropping it.
    async fn acquire(&self) -> Option<OwnedSemaphorePermit> {
        let slots = Arc::clone(&self.slots);
        if let Ok(permit) = Arc::clone(&slots).try_acquire_owned() {
            return Some(permit);
        }
        self.admission_waits.fetch_add(1, Ordering::Relaxed);
        debug!(
            "{}key lane: this connection already has {} mutation(s) in flight; it waits \
             for one to finish before reading on",
            self.label, self.bound
        );
        slots.acquire_owned().await.ok()
    }

    /// Wait until nothing this connection dispatched is still running.
    ///
    /// Taking every slot is the barrier, and the permits go straight back: this
    /// is not a shutdown. It is also *only* this connection's work that is
    /// waited for — the lane is shared, and waiting for it to empty would make
    /// one connection's ordered frame wait on another connection's mutations,
    /// which is neither what the barrier is for nor something this connection
    /// could make progress through.
    async fn drain(&self) {
        let Ok(permits) = Arc::clone(&self.slots).acquire_many_owned(self.bound).await else {
            return;
        };
        drop(permits);
    }

    /// Stop this connection's mutations, waiting at most `grace` for the ones
    /// that are running to notice.
    ///
    /// The lane is not this connection's to end. Ending it would end every other
    /// connection's mutations, and clearing its queues would drop work that
    /// belongs to peers that are still here. What ends here is *this
    /// connection's* work, and the `select!` above is how it ends: a mutation
    /// already running stops at its next await point, and one still queued skips
    /// its body when it reaches the front of its key's queue.
    ///
    /// The wait is for the slots to come back, and it is bounded because the
    /// queued half of that wait is not this connection's to bound: a mutation
    /// queued behind *another* connection's long-running work cannot release its
    /// slot until that work finishes. Timing out there is not a failure — the
    /// connection is over either way — which is why it is a debug line rather
    /// than the warning [`KeyedLane::shutdown`] logs.
    async fn shutdown(&self, grace: Duration) {
        self.ended.end();
        if tokio::time::timeout(grace, self.drain()).await.is_err() {
            debug!(
                "{}key lane: {} of this connection's {} mutation(s) were still queued \
                 behind another resource when it ended",
                self.label,
                self.slots.available_permits(),
                self.bound
            );
        }
    }
}

/// The lanes one connection's reader dispatches into.
///
/// One object rather than two fields at the call site, because the reader has
/// exactly three things to do to a lane — admit a query, queue a mutation, wait
/// for everything — and the *barrier* in front of an ordered frame only means
/// anything if it covers both. A reader that drained the query lane and forgot
/// the mutation lane would apply an auth or an attach while a mutation read
/// before it was still running, which is precisely the determinism the barrier
/// exists to provide.
pub struct Lanes<K> {
    queries: QueryLane,
    keys: Keys<K>,
    /// The reserved Stream execution lane (#4503), when the provider declared
    /// one. Real-time business work (terminal input, resize, progress) runs
    /// here, so ordinary Request saturation cannot consume its admission.
    streams: Option<SharedKeys<K>>,
}

impl<K> Lanes<K>
where
    K: Clone + Eq + Hash + fmt::Display + Send + Sync + 'static,
{
    /// The lanes a connection opens with, at the bounds the caller states.
    ///
    /// The key lane is the connection's own, which is the right answer exactly
    /// when the keys name state this connection owns: a lane per connection over
    /// resources the whole runtime shares would promise ordering between two
    /// peers' mutations of one session and deliver nothing — see
    /// [`Lanes::shared`].
    pub fn new(query_bound: usize, key_depth: usize, label: &'static str) -> Self {
        Self {
            queries: QueryLane::new(query_bound, label),
            keys: Keys::Own(KeyedLane::new(key_depth, label)),
            streams: None,
        }
    }

    /// The same, with the key lane's global worker budget.
    ///
    /// See [`KeyedLane::with_worker_budget`] for what that is and why it is not
    /// the default.
    pub fn with_key_worker_budget(
        query_bound: usize,
        key_depth: usize,
        key_workers: usize,
        label: &'static str,
    ) -> Self {
        Self {
            queries: QueryLane::new(query_bound, label),
            keys: Keys::Own(KeyedLane::with_worker_budget(key_depth, key_workers, label)),
            streams: None,
        }
    }

    /// State the connection's runtime/peer/transport identity once, for every
    /// metric this connection's lanes emit (#4437 SC-02).
    pub fn with_metrics_identity(mut self, identity: MetricsIdentity) -> Self {
        self.queries.set_identity(Some(identity));
        match &mut self.keys {
            Keys::Own(lane) => lane.set_identity(Some(identity)),
            Keys::Shared(shared) => shared.set_identity(Some(identity)),
        }
        if let Some(shared) = &mut self.streams {
            shared.set_identity(Some(identity));
        }
        self
    }

    /// Give this connection the provider's reserved Stream execution lane
    /// (#4503): its own per-connection admission bound over a process lane whose
    /// worker budget is separate from the mutation lane.
    pub fn with_stream_lane(
        mut self,
        lane: Arc<KeyedLane<K>>,
        bound: usize,
        label: &'static str,
    ) -> Self {
        let bound = u32::try_from(bound).unwrap_or(u32::MAX).max(1);
        self.streams = Some(SharedKeys {
            lane,
            slots: Arc::new(Semaphore::new(bound as usize)),
            bound,
            ended: Arc::new(Ended::default()),
            admission_waits: AtomicU64::new(0),
            refused: AtomicU64::new(0),
            label,
            identity: None,
        });
        self
    }

    /// Queue one Stream unit behind its resource's Stream queue, waiting for
    /// room. Falls back to the ordinary key lane only when the provider did not
    /// declare a reserved lane (older adapters/tests).
    pub async fn stream_key(&mut self, key: K, work: Work) {
        if let Some(streams) = &self.streams {
            streams.enqueue(key, work).await;
            return;
        }
        self.key(key, work).await;
    }

    /// Admit one Stream unit without waiting, or refuse it explicitly.
    pub async fn try_stream_key(&mut self, key: K, work: Work) -> Result<(), AdmitError> {
        if let Some(streams) = &self.streams {
            return streams.try_enqueue(key, work).await;
        }
        self.try_key(key, work).await
    }

    /// The lanes of a connection whose mutations are of the *runtime's*
    /// resources rather than its own.
    ///
    /// `mutations` is the lane the caller built once, and every connection that
    /// mutates the same resources passes the same one — so `same resource →
    /// FIFO` is a statement about the resource rather than about which socket
    /// happened to carry the frame. The caller is whoever owns those resources:
    /// the object holding the session manager, the file sandbox, the registry.
    ///
    /// `mutation_bound` is this connection's own admission bound, and it is this
    /// connection's for the reasons [`SharedKeys`] states: a peer may not have
    /// more than that many mutations in flight, whichever resources they name.
    /// A bound of zero is raised to one, as it is everywhere else here: the value
    /// comes from the calling runtime, and "this connection may never mutate
    /// anything" is not a state a deployment can mean. A bound beyond what a
    /// semaphore can count is clamped to what it can, which is a bound no
    /// connection reaches.
    pub fn shared(
        query_bound: usize,
        mutations: Arc<KeyedLane<K>>,
        mutation_bound: usize,
        label: &'static str,
    ) -> Self {
        let bound = u32::try_from(mutation_bound).unwrap_or(u32::MAX).max(1);
        Self {
            queries: QueryLane::new(query_bound, label),
            keys: Keys::Shared(SharedKeys {
                lane: mutations,
                slots: Arc::new(Semaphore::new(bound as usize)),
                bound,
                ended: Arc::new(Ended::default()),
                admission_waits: AtomicU64::new(0),
                refused: AtomicU64::new(0),
                label,
                identity: None,
            }),
            streams: None,
        }
    }

    /// Admit one read-only frame, waiting for a slot if the lane is full.
    pub async fn query<F>(&mut self, work: F)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        self.queries.dispatch(work).await;
    }

    /// Queue one mutation behind its resource's own queue, waiting for room if
    /// that queue is full — and, on a shared lane, for a slot if this
    /// connection is already at its bound.
    pub async fn key(&mut self, key: K, work: Work) {
        match &self.keys {
            Keys::Own(lane) => lane.enqueue(key, work).await,
            Keys::Shared(shared) => shared.enqueue(key, work).await,
        }
    }

    /// Admit one read-only frame **without waiting**, or refuse it (`#4433`).
    ///
    /// The reader's method: a full lane is an explicit outcome to answer, not a
    /// reason to stop reading. The work is dropped on refusal, before it runs.
    pub fn try_query<F>(&mut self, work: F) -> Result<(), AdmitError>
    where
        F: Future<Output = ()> + Send + 'static,
    {
        self.queries.try_dispatch(work)
    }

    /// Queue one mutation **without waiting**, or refuse it (`#4433`).
    pub async fn try_key(&mut self, key: K, work: Work) -> Result<(), AdmitError> {
        match &self.keys {
            Keys::Own(lane) => lane.try_enqueue(key, work).await,
            Keys::Shared(shared) => shared.try_enqueue(key, work).await,
        }
    }

    /// Wait for everything the lanes have: the barrier in front of an ordered
    /// frame.
    pub async fn drain(&mut self) {
        self.queries.drain().await;
        match &mut self.keys {
            Keys::Own(lane) => lane.drain().await,
            Keys::Shared(shared) => shared.drain().await,
        }
        if let Some(streams) = &mut self.streams {
            streams.drain().await;
        }
    }

    /// End everything in flight, waiting at most `grace` for it to stop.
    ///
    /// Called when the connection ends. Aborting is the policy rather than a
    /// shortcut: the frames in these lanes belong to a peer that is gone, and a
    /// task parked in a reply send holds a sender — the writer only stops once
    /// every sender is gone, so an abandoned task would hold the connection's
    /// shutdown open for as long as the peer's TCP stack took to give up. The
    /// grace is a ceiling on a wait that should not happen, not a budget anything
    /// is expected to use.
    ///
    /// On a shared lane only *this connection's* work is ended; see
    /// [`SharedKeys::shutdown`].
    pub async fn shutdown(&mut self, grace: Duration) {
        self.queries.shutdown(grace).await;
        match &mut self.keys {
            Keys::Own(lane) => lane.shutdown(grace).await,
            Keys::Shared(shared) => shared.shutdown(grace).await,
        }
        if let Some(streams) = &mut self.streams {
            streams.shutdown(grace).await;
        }
    }

    /// What both lanes are doing, for logging and tests.
    ///
    /// The query half is always this connection's. The mutation half is the
    /// connection's own lane when it has one, and the *shared* lane's counters
    /// when it does not: those numbers describe the runtime's resources, which
    /// is the scope a mutation of them happens at — see [`Lanes::shared`].
    pub async fn snapshot(&self) -> (LaneSnapshot, KeySnapshot) {
        let keys = match &self.keys {
            Keys::Own(lane) => lane.snapshot().await,
            Keys::Shared(shared) => shared.lane.snapshot().await,
        };
        (self.queries.snapshot(), keys)
    }

    /// How many mutations this connection's reader had to wait to admit.
    ///
    /// Not part of [`Lanes::snapshot`], and the reason is the scope: the lane's
    /// own `admission_waits` counts every wait *the lane* made a reader take,
    /// which on a shared lane includes waits this connection never had. This is
    /// the count from this connection's side — its own per-key depth when it
    /// owns a lane, its own admission slots when the lane is shared — and it is
    /// the number that says whether *this* peer ever reached its bound.
    ///
    /// The two are not the same statement even for a shared lane: a wait this
    /// connection took because the shared lane's per-key depth was reached is in
    /// the lane's count and not in this one, because whether that depth was
    /// reached by this connection or by another is not something the lane
    /// records.
    pub async fn admission_waits(&self) -> u64 {
        match &self.keys {
            Keys::Own(lane) => lane.snapshot().await.admission_waits,
            Keys::Shared(shared) => shared.admission_waits.load(Ordering::Relaxed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize};

    /// A gate a test opens by handing out permits.
    ///
    /// A semaphore rather than a `Notify` because permits are *retained*: a test
    /// that opens the gate before the work has parked is not a lost wake-up, so
    /// these tests have no ordering to get wrong.
    fn gate() -> Arc<Semaphore> {
        Arc::new(Semaphore::new(0))
    }

    /// Wait for the gate to open.
    async fn pass(gate: &Arc<Semaphore>) {
        let _ = gate.acquire().await;
    }

    /// How long a lane test may take before it is a failure rather than a hang.
    ///
    /// A lane that serialises what it should not parks on its first item and
    /// never reaches the second, and a test suite that hangs instead of failing
    /// reports nothing — so every one of these runs under this.
    const PATIENCE: Duration = Duration::from_secs(5);

    /// Run a lane test body, turning a parked lane into a legible failure.
    async fn within_patience<F>(what: &str, body: F)
    where
        F: Future<Output = ()>,
    {
        tokio::time::timeout(PATIENCE, body).await.unwrap_or_else(|_| {
            panic!("{what} did not finish within {PATIENCE:?}: the lane parked instead of dispatching")
        });
    }

    /// Run a long-running lane workload under a progress-based stall watchdog.
    ///
    /// Unlike a fixed wall-clock ceiling over the entire workload (which flakes
    /// under host CPU contention even when the lane is steadily advancing),
    /// this checks that the reported progress counter strictly advances within
    /// each `stall_budget` window. A truly parked or deadlocked lane makes zero
    /// progress and fails promptly within `stall_budget`.
    async fn try_within_progress_watchdog<F, P>(
        what: &str,
        stall_budget: Duration,
        progress: P,
        body: F,
    ) -> Result<(), String>
    where
        F: Future<Output = ()>,
        P: Fn() -> u64,
    {
        tokio::pin!(body);
        let mut last_progress = progress();
        loop {
            tokio::select! {
                () = &mut body => return Ok(()),
                () = tokio::time::sleep(stall_budget) => {
                    let current = progress();
                    if current <= last_progress {
                        return Err(format!(
                            "{what} made no progress for {stall_budget:?} (stalled at {current}): the lane parked instead of dispatching"
                        ));
                    }
                    last_progress = current;
                }
            }
        }
    }

    /// Panicking wrapper around [`try_within_progress_watchdog`] for stress
    /// tests whose liveness invariant is forward progress rather than a fixed
    /// wall-clock throughput floor.
    async fn within_progress_watchdog<F, P>(
        what: &str,
        stall_budget: Duration,
        progress: P,
        body: F,
    ) where
        F: Future<Output = ()>,
        P: Fn() -> u64,
    {
        if let Err(message) = try_within_progress_watchdog(what, stall_budget, progress, body).await
        {
            panic!("{message}");
        }
    }

    /// A boxed no-op, so a test states only what it is about.
    fn nothing() -> Work {
        Box::pin(async {})
    }

    /// Wait for a key lane to have no work left: nothing queued, no worker.
    ///
    /// `KeyedLane::drain` is the reader's method and takes the lane exclusively,
    /// which a test holding it in an `Arc` cannot do — and a test that could not
    /// observe the lane while a concurrent enqueue was parked would have to
    /// choose between the observation and the enqueue. This polls the same state
    /// instead, under the same patience as everything else here, so a lane that
    /// never goes idle is a failure rather than a hang.
    async fn wait_idle<K>(lane: &KeyedLane<K>)
    where
        K: Clone + Eq + Hash + fmt::Display + Send + Sync + 'static,
    {
        within_patience("the lane never went idle", async {
            loop {
                if lane.snapshot().await.keys == 0 {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await;
    }

    /// A key with two variants, so "the same text is not the same resource" can
    /// be tested without borrowing a runtime's `ResourceKey`.
    #[derive(Debug, Clone, PartialEq, Eq, Hash)]
    enum TestKey {
        Session(String),
        File(String),
    }

    impl fmt::Display for TestKey {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            match self {
                Self::Session(id) => write!(f, "session:{id}"),
                Self::File(id) => write!(f, "file:{id}"),
            }
        }
    }

    fn session(name: &str) -> TestKey {
        TestKey::Session(name.to_string())
    }

    // ── The query lane ──────────────────────────────────────────────────────

    /// Two queries run at the same time.
    ///
    /// The two halves wait for *each other*, so a lane that ran them one after
    /// the other would park on the first and never reach the second — which is
    /// what makes this a proof of overlap rather than of promptness, and why the
    /// whole test is under a timeout: the failure it guards against is a hang,
    /// not a wrong value.
    #[tokio::test]
    async fn two_queries_overlap_execution() {
        let mut lane = QueryLane::new(2, "");
        let (a_ready_tx, a_ready_rx) = tokio::sync::oneshot::channel();
        let (b_ready_tx, b_ready_rx) = tokio::sync::oneshot::channel();

        within_patience("the two queries never both ran", async {
            lane.dispatch(async move {
                let _ = a_ready_tx.send(());
                let _ = b_ready_rx.await;
            })
            .await;
            lane.dispatch(async move {
                let _ = b_ready_tx.send(());
                let _ = a_ready_rx.await;
            })
            .await;
            lane.drain().await;
        })
        .await;

        let snapshot = lane.snapshot();
        assert_eq!(snapshot.started, 2);
        assert_eq!(snapshot.completed, 2);
        assert_eq!(snapshot.peak_in_flight, 2);
        assert_eq!(snapshot.in_flight, 0);
    }

    /// The lane holds at its bound: the third query does not start while two are
    /// running, and the reader — the caller of `dispatch` — is what waits.
    ///
    /// This is the "task count does not grow with the message count" property.
    /// The witness is that the third query's own body has not run, not that it
    /// arrived late.
    #[tokio::test]
    async fn the_lane_holds_at_its_bound_until_a_query_finishes() {
        // Behind a lock, because the third admission has to be made *while* the
        // test is watching: `dispatch` is the call that waits, so a test that
        // made it from its own task would park instead of observing.
        let lane = Arc::new(Mutex::new(QueryLane::new(2, "")));
        let held = gate();
        let started = Arc::new(AtomicUsize::new(0));

        let blocked = |started: &Arc<AtomicUsize>, held: &Arc<Semaphore>| {
            let started = Arc::clone(started);
            let held = Arc::clone(held);
            async move {
                started.fetch_add(1, Ordering::SeqCst);
                pass(&held).await;
            }
        };

        within_patience("the lane never filled", async {
            let mut lane = lane.lock().await;
            lane.dispatch(blocked(&started, &held)).await;
            lane.dispatch(blocked(&started, &held)).await;
            let snapshot = lane.snapshot();
            assert_eq!(snapshot.in_flight, 2, "the two queries were not admitted");
            assert_eq!(snapshot.bound, 2);
            assert_eq!(snapshot.started, 2);
        })
        .await;

        let third = tokio::spawn({
            let lane = Arc::clone(&lane);
            let started = Arc::clone(&started);
            let held = Arc::clone(&held);
            async move {
                let mut lane = lane.lock().await;
                lane.dispatch(blocked(&started, &held)).await;
            }
        });

        // Give the third every chance to be admitted before asserting it was
        // not: it cannot be, because a slot is not free until the gate opens, and
        // the delay is what makes this about the bound rather than about
        // scheduling. The counter is admission's, not the work's, so it cannot
        // move for any other reason.
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(
            started.load(Ordering::SeqCst),
            2,
            "a query was admitted while the lane was full"
        );

        // One finishes: the slot is free and the waiting admission proceeds.
        held.add_permits(3);
        third.await.expect("the third dispatcher's task panicked");

        let mut lane = lane.lock().await;
        lane.drain().await;
        let snapshot = lane.snapshot();
        assert_eq!(started.load(Ordering::SeqCst), 3);
        assert_eq!(snapshot.started, 3);
        assert_eq!(snapshot.completed, 3);
        assert_eq!(snapshot.in_flight, 0);
        assert_eq!(
            snapshot.admission_waits, 1,
            "exactly one admission had to wait"
        );
    }

    /// `drain` really waits: when it returns, the queries that were in flight
    /// have run to completion.
    ///
    /// Each query records that it finished, so the assertion is about the work
    /// having happened — and the queries are gated, so there is no race that
    /// could let them finish early and make a non-waiting `drain` look correct.
    #[tokio::test]
    async fn drain_returns_only_when_the_queries_in_flight_have_finished() {
        let mut lane = QueryLane::new(2, "");
        let held = gate();
        let finished = Arc::new(AtomicUsize::new(0));

        within_patience("the two queries were never admitted", async {
            for _ in 0..2 {
                let finished = Arc::clone(&finished);
                let held = Arc::clone(&held);
                lane.dispatch(async move {
                    pass(&held).await;
                    finished.fetch_add(1, Ordering::SeqCst);
                })
                .await;
            }
        })
        .await;

        held.add_permits(2);
        lane.drain().await;

        assert_eq!(
            finished.load(Ordering::SeqCst),
            2,
            "drain returned while queries were still running"
        );
        assert_eq!(lane.snapshot().in_flight, 0);
    }

    /// Ending the connection ends its queries, and frees their slots while it
    /// does.
    #[tokio::test]
    async fn shutdown_stops_the_queries_in_flight() {
        let mut lane = QueryLane::new(2, "");
        let held = gate();
        let finished = Arc::new(AtomicUsize::new(0));

        within_patience("the two queries were never admitted", async {
            for _ in 0..2 {
                let finished = Arc::clone(&finished);
                let held = Arc::clone(&held);
                lane.dispatch(async move {
                    pass(&held).await;
                    finished.fetch_add(1, Ordering::SeqCst);
                })
                .await;
            }
        })
        .await;

        lane.shutdown(Duration::from_secs(1)).await;

        assert_eq!(
            finished.load(Ordering::SeqCst),
            0,
            "the queries were let through instead of being ended"
        );
        assert_eq!(
            lane.snapshot().in_flight,
            0,
            "an ended query still holds its slot, so the connection could never close"
        );
    }

    /// A lane that is never full never makes the reader wait — the counters say
    /// which of the two happened, so a bound that is silently never reached is
    /// visible rather than assumed.
    #[tokio::test]
    async fn a_lane_with_room_never_makes_the_reader_wait() {
        let bound = 4;
        let mut lane = QueryLane::new(bound, "");
        for _ in 0..bound {
            lane.dispatch(async {}).await;
        }
        lane.drain().await;

        let snapshot = lane.snapshot();
        assert_eq!(snapshot.started, bound as u64);
        assert_eq!(snapshot.completed, bound as u64);
        assert_eq!(snapshot.admission_waits, 0);
        assert!(
            snapshot.peak_in_flight <= snapshot.bound as u64,
            "the lane exceeded its own bound: {snapshot:?}"
        );
    }

    // ── The keyed mutation lane ─────────────────────────────────────────────

    /// Two mutations of one resource never run at once, and run in arrival
    /// order.
    ///
    /// The witness is a fact the second mutation records about the *first*:
    /// whether it had finished by the time the second started. That is the whole
    /// of "a mutation of one resource never runs alongside another mutation of
    /// the same resource", and it is deterministic in a way that observing the
    /// order they finish in is not — the second's body cannot run before the
    /// first's future has been dropped, so `finished` is either set or the lane
    /// broke its promise.
    ///
    /// The second mutation is enqueued only once the first is *already running*
    /// and parked, which is what makes the witness deterministic: the test itself
    /// decides that the first mutation is in flight before the second exists, so
    /// an overtaking worker has nowhere to hide.
    #[tokio::test]
    async fn mutations_of_one_key_never_overlap() {
        let lane = KeyedLane::new(8, "");
        let held = gate();
        let first_finished = Arc::new(AtomicBool::new(false));
        let overlapped = Arc::new(AtomicBool::new(false));
        let order = Arc::new(Mutex::new(Vec::new()));

        let key = session("s1");
        let (first_started_tx, first_started_rx) = tokio::sync::oneshot::channel();
        within_patience("the first mutation never started", async {
            lane.enqueue(
                key.clone(),
                Box::pin({
                    let held = Arc::clone(&held);
                    let first_finished = Arc::clone(&first_finished);
                    let order = Arc::clone(&order);
                    async move {
                        let _ = first_started_tx.send(());
                        pass(&held).await;
                        order.lock().await.push(1);
                        // Set last: "finished" means the whole mutation, not the
                        // part before its last await.
                        first_finished.store(true, Ordering::SeqCst);
                    }
                }),
            )
            .await;
            first_started_rx.await.expect("the first mutation started");
            lane.enqueue(
                key.clone(),
                Box::pin({
                    let first_finished = Arc::clone(&first_finished);
                    let overlapped = Arc::clone(&overlapped);
                    let order = Arc::clone(&order);
                    async move {
                        if !first_finished.load(Ordering::SeqCst) {
                            overlapped.store(true, Ordering::SeqCst);
                        }
                        order.lock().await.push(2);
                    }
                }),
            )
            .await;
        })
        .await;

        held.add_permits(1);
        wait_idle(&lane).await;

        assert!(
            !overlapped.load(Ordering::SeqCst),
            "a mutation of a key ran while an earlier mutation of the same key was \
             still running"
        );
        assert_eq!(*order.lock().await, vec![1, 2]);
    }

    /// Two resources are independent: work queued behind one is not behind the
    /// other.
    ///
    /// The proof is mutual waiting — the second resource's mutation *finishes*
    /// while the first's is parked, so a lane with a single queue would never
    /// reach it.
    #[tokio::test]
    async fn different_keys_do_not_wait_for_each_other() {
        let lane = KeyedLane::new(8, "");
        let held = gate();
        let finished = Arc::new(AtomicUsize::new(0));

        let parked = {
            let held = Arc::clone(&held);
            Box::pin(async move { pass(&held).await }) as Work
        };
        let quick = {
            let finished = Arc::clone(&finished);
            Box::pin(async move {
                finished.fetch_add(1, Ordering::SeqCst);
            }) as Work
        };

        within_patience("the second key's mutation never ran", async {
            lane.enqueue(session("s1"), parked).await;
            lane.enqueue(session("s2"), quick).await;
            // The only thing that can stop this from being 1 is the two keys
            // sharing a queue, in which case `quick` sits behind `parked`.
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert_eq!(
                finished.load(Ordering::SeqCst),
                1,
                "a mutation of one resource waited on a mutation of another"
            );
        })
        .await;

        held.add_permits(1);
        wait_idle(&lane).await;
        assert_eq!(lane.snapshot().await.keys, 0, "an idle key was left behind");
    }

    /// A key's queue holds at its depth, and the enqueue — the reader — is what
    /// waits.
    ///
    /// The depth bounds what is *queued*, so the running mutation is not one of
    /// them: the worker pops a mutation out of the queue to run it, which is why
    /// this test waits for the first one to have **started** before filling the
    /// queue behind it. Without that wait the worker would still be holding the
    /// queue full from the test's point of view and popping one would free a slot
    /// before the fourth enqueue ever looked.
    #[tokio::test]
    async fn a_keys_queue_holds_at_its_depth_until_a_mutation_finishes() {
        let lane = Arc::new(KeyedLane::new(2, ""));
        let held = gate();
        let started = Arc::new(AtomicUsize::new(0));
        let key = session("s1");

        let blocked = |started: &Arc<AtomicUsize>, held: &Arc<Semaphore>| {
            let started = Arc::clone(started);
            let held = Arc::clone(held);
            Box::pin(async move {
                started.fetch_add(1, Ordering::SeqCst);
                pass(&held).await;
            }) as Work
        };

        let (first_started_tx, first_started_rx) = tokio::sync::oneshot::channel();
        within_patience("the first mutation never started", async {
            lane.enqueue(key.clone(), {
                let started = Arc::clone(&started);
                let held = Arc::clone(&held);
                Box::pin(async move {
                    let _ = first_started_tx.send(());
                    started.fetch_add(1, Ordering::SeqCst);
                    pass(&held).await;
                })
            })
            .await;
            // The worker has taken the first mutation out of the queue and is
            // parked inside it, so what follows is the whole of the queue.
            first_started_rx.await.expect("the first mutation started");
            lane.enqueue(key.clone(), blocked(&started, &held)).await;
            lane.enqueue(key.clone(), blocked(&started, &held)).await;
            assert_eq!(lane.snapshot().await.queued, 2);
        })
        .await;

        let fourth = tokio::spawn({
            let lane = Arc::clone(&lane);
            let started = Arc::clone(&started);
            let held = Arc::clone(&held);
            let key = key.clone();
            async move { lane.enqueue(key, blocked(&started, &held)).await }
        });

        tokio::time::sleep(Duration::from_millis(100)).await;
        let snapshot = lane.snapshot().await;
        assert_eq!(
            snapshot.queued, 2,
            "a third mutation was queued while the key's queue was full"
        );
        assert_eq!(
            snapshot.deepest, 2,
            "the per-key depth is what a reader of these numbers is looking for"
        );
        assert_eq!(
            started.load(Ordering::SeqCst),
            1,
            "a mutation started while the key was already running one"
        );

        held.add_permits(4);
        fourth.await.expect("the fourth enqueue's task panicked");
        wait_idle(&lane).await;
        assert_eq!(lane.snapshot().await.admission_waits, 1);
        assert_eq!(lane.snapshot().await.completed, 4);
    }

    /// The number of resources being mutated at once is bounded, and the reader
    /// is what waits for room.
    ///
    /// A per-key depth alone does not provide this: a thousand distinct resources
    /// are a thousand keys, each within its own depth, and therefore a thousand
    /// workers. What bounds that is one permit per key with a worker, and this is
    /// the assertion — three keys against a budget of two, with the third's
    /// *worker* (not merely its queue entry) absent until one of the others
    /// finishes.
    ///
    /// The two that are running are parked, so the third cannot be admitted by
    /// anything but a permit being freed. The bounded window is the negative half
    /// and is safe in that direction.
    /// #4433: a worker-budget refusal must not leave an empty key behind.
    ///
    /// `try_enqueue` used to insert the key's queue before checking the budget,
    /// so a refused *new* key left an empty queue that nothing removed: the map
    /// grew with every refusal and `drain()` waited on a key that could never be
    /// filled. Refusal now happens before the entry exists.
    /// #4503: the reserved Stream lane is real execution isolation. Filling
    /// the ordinary mutation lane's only worker does not delay a Stream unit,
    /// and saturating the Stream lane does not consume query capacity.
    #[tokio::test]
    async fn a_reserved_stream_lane_is_independent_of_mutation_saturation() {
        let mutations = Arc::new(KeyedLane::with_worker_budget(8, 1, "mut"));
        let streams = Arc::new(KeyedLane::with_worker_budget(8, 1, "stream"));
        let mut lanes = Lanes::shared(1, mutations, 8, "").with_stream_lane(streams, 8, "");
        let mutation_gate = gate();
        let stream_gate = gate();
        let stream_done = Arc::new(AtomicUsize::new(0));

        // The mutation lane's one worker is parked; ordinary Request capacity
        // is fully consumed for this connection.
        {
            let gate = Arc::clone(&mutation_gate);
            lanes
                .try_key(
                    session("busy"),
                    Box::pin(async move { pass(&gate).await }) as Work,
                )
                .await
                .expect("the first mutation fits the lane");
        }

        // A Stream unit is admitted on its own reserved worker and completes
        // while the mutation lane is still blocked.
        {
            let gate = Arc::clone(&stream_gate);
            let done = Arc::clone(&stream_done);
            lanes
                .try_stream_key(
                    session("terminal"),
                    Box::pin(async move {
                        pass(&gate).await;
                        done.fetch_add(1, Ordering::SeqCst);
                    }) as Work,
                )
                .await
                .expect("a Stream unit was refused while Request work was blocked");
        }
        stream_gate.add_permits(1);
        within_patience("the reserved Stream unit never completed", async {
            while stream_done.load(Ordering::SeqCst) == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await;

        // Saturating the Stream lane refuses explicitly without touching the
        // query lane's independent capacity.
        let stream_gate_2 = gate();
        {
            let gate = Arc::clone(&stream_gate_2);
            lanes
                .try_stream_key(
                    session("terminal-2"),
                    Box::pin(async move { pass(&gate).await }) as Work,
                )
                .await
                .expect("the Stream worker was not free after the first unit");
        }
        assert_eq!(
            lanes.try_stream_key(session("terminal-3"), nothing()).await,
            Err(AdmitError::Saturated),
            "a saturated Stream lane did not refuse explicitly"
        );
        lanes
            .try_query(async {})
            .expect("Stream saturation consumed the query lane's capacity");

        mutation_gate.add_permits(1);
        stream_gate_2.add_permits(1);
        within_patience("the lanes did not settle", async {
            lanes.drain().await;
        })
        .await;
    }

    #[tokio::test]
    async fn a_budget_refusal_does_not_create_a_phantom_key() {
        let mut lane = KeyedLane::with_worker_budget(8, 1, "phantom");
        let held = gate();
        let started = Arc::new(AtomicUsize::new(0));
        let work = {
            let started = Arc::clone(&started);
            let held = Arc::clone(&held);
            Box::pin(async move {
                started.fetch_add(1, Ordering::SeqCst);
                pass(&held).await;
            }) as Work
        };

        within_patience("the budgeted worker never started", async {
            lane.try_enqueue(session("busy"), work)
                .await
                .expect("the first key fits the budget");
            assert_eq!(lane.snapshot().await.started, 1);
        })
        .await;

        // The budget is spent by `busy`; a *new* key cannot get a worker.
        assert_eq!(
            lane.try_enqueue(session("refused"), nothing()).await,
            Err(AdmitError::Saturated)
        );
        assert_eq!(
            lane.snapshot().await.keys,
            1,
            "a refused key left an empty queue behind"
        );

        held.add_permits(1);
        tokio::time::timeout(Duration::from_secs(5), lane.drain())
            .await
            .expect("drain waited forever on a phantom key");

        // The lane still admits after the budget frees.
        lane.try_enqueue(session("later"), nothing())
            .await
            .expect("the lane no longer admits after a previous refusal");
        tokio::time::timeout(Duration::from_secs(5), lane.drain())
            .await
            .expect("the post-refusal key never settled");
    }

    #[tokio::test]
    async fn only_so_many_resources_are_mutated_at_once() {
        let budget = 2;
        // A depth wide enough that the *key* queues never bind: what is under
        // test is the worker count, not the queue depth.
        let lane = Arc::new(KeyedLane::with_worker_budget(8, budget, ""));
        let held = gate();
        let started = Arc::new(AtomicUsize::new(0));

        let parked = |started: &Arc<AtomicUsize>, held: &Arc<Semaphore>| {
            let started = Arc::clone(started);
            let held = Arc::clone(held);
            Box::pin(async move {
                started.fetch_add(1, Ordering::SeqCst);
                pass(&held).await;
            }) as Work
        };

        within_patience("the two workers never started", async {
            for n in 0..budget {
                lane.enqueue(session(&format!("s{n}")), parked(&started, &held))
                    .await;
            }
            assert_eq!(lane.snapshot().await.started, budget as u64);
        })
        .await;

        // A third resource: its worker cannot start, so the enqueue waits.
        let third = tokio::spawn({
            let lane = Arc::clone(&lane);
            let started = Arc::clone(&started);
            let held = Arc::clone(&held);
            async move {
                lane.enqueue(session("s3"), parked(&started, &held)).await;
            }
        });

        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(
            lane.snapshot().await.started,
            budget as u64,
            "a third resource got a worker while the budget was spent: the number of \
             mutations in flight tracks the number of resources named, not a bound"
        );

        held.add_permits(3);
        third.await.expect("the third enqueue's task panicked");
        wait_idle(&lane).await;
        assert_eq!(
            started.load(Ordering::SeqCst),
            budget + 1,
            "the waiting resource's mutation never ran: the bound turned into a loss"
        );
        assert_eq!(lane.snapshot().await.admission_waits, 1);
    }

    /// A key is reusable: a mutation arriving after its queue drained still runs,
    /// and still runs alone.
    ///
    /// This is what a worker that removed its key's entry too eagerly would
    /// break — the next mutation would find no queue and no worker, and its
    /// ordering guarantee would be gone with them.
    #[tokio::test]
    async fn a_key_can_be_reused_after_its_queue_drains() {
        let lane = KeyedLane::new(8, "");
        let key = session("s1");
        let runs = Arc::new(AtomicUsize::new(0));

        for _ in 0..3 {
            let runs = Arc::clone(&runs);
            lane.enqueue(
                key.clone(),
                Box::pin(async move {
                    runs.fetch_add(1, Ordering::SeqCst);
                }),
            )
            .await;
            wait_idle(&lane).await;
        }

        assert_eq!(runs.load(Ordering::SeqCst), 3);
        assert_eq!(lane.snapshot().await.keys, 0);
    }

    /// The two key spaces are told apart by the key, not by its text.
    ///
    /// A session named after a path and a file at that path are not the same
    /// resource, and a lane keyed by the bare string would merge them — which is
    /// the kind of merge that shows up later as an unexplained stall on a session
    /// somebody happened to name after a file.
    #[tokio::test]
    async fn two_kinds_of_resource_of_the_same_name_are_different_keys() {
        let lane = KeyedLane::new(8, "");
        let held = gate();
        let finished = Arc::new(AtomicUsize::new(0));

        within_patience("the file's mutation never ran", async {
            lane.enqueue(
                TestKey::Session("a/b.txt".to_string()),
                Box::pin({
                    let held = Arc::clone(&held);
                    async move { pass(&held).await }
                }),
            )
            .await;
            lane.enqueue(
                TestKey::File("a/b.txt".to_string()),
                Box::pin({
                    let finished = Arc::clone(&finished);
                    async move {
                        finished.fetch_add(1, Ordering::SeqCst);
                    }
                }),
            )
            .await;
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert_eq!(finished.load(Ordering::SeqCst), 1);
        })
        .await;

        held.add_permits(1);
        wait_idle(&lane).await;
    }

    /// An idle lane drains immediately: an ordered frame does not wait for a
    /// queue nobody filled.
    #[tokio::test]
    async fn an_idle_lane_drains_without_waiting_for_a_signal() {
        let mut lanes = Lanes::new(2, 8, "");
        within_patience("an idle lane never drained", lanes.drain()).await;
        lanes.key(session("s1"), nothing()).await;
        within_patience("a one-item lane never drained", lanes.drain()).await;
        let (_, keys) = lanes.snapshot().await;
        assert_eq!(keys.keys, 0);
        assert_eq!(keys.completed, 1);
        assert_eq!(keys.started, 1);
        assert_eq!(keys.depth, 8);
        assert_eq!(
            keys.deepest, 0,
            "an idle lane has no queued work to be deep"
        );
    }

    // ── Both lanes, and the barrier across them ─────────────────────────────

    /// An ordered frame waits for **both** lanes.
    ///
    /// This is why [`Lanes`] is one object: an attach or an auth written after a
    /// mutation must not be applied while that mutation is still running, and a
    /// reader that drained the query lane alone would apply it anyway.
    ///
    /// The two halves are deliberately *different* here, and that is what makes
    /// the test able to fail: the query finishes on its own, so the only thing
    /// the barrier still has to wait for is the parked mutation, and a `drain`
    /// that covered one lane returns early while `finished` is still `1`.
    /// (Measured when this test was written: the first version parked **both**
    /// halves on one gate and opened it before draining, so the mutation's own
    /// task could finish during the query lane's teardown and the assertion
    /// passed with the key lane removed from `drain`. A test that cannot fail is
    /// not one.)
    #[tokio::test]
    async fn drain_returns_only_when_both_lanes_are_idle() {
        let mut lanes = Lanes::new(2, 8, "");
        let key_held = gate();
        let finished = Arc::new(AtomicUsize::new(0));

        within_patience("the query never finished", {
            let finished = Arc::clone(&finished);
            lanes.query(async move {
                finished.fetch_add(1, Ordering::SeqCst);
            })
        })
        .await;

        // The mutation is parked, and the test waits until it is *inside* its
        // body, so `drain` cannot be reading an empty queue by luck.
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        within_patience("the mutation was never admitted", {
            let key_held = Arc::clone(&key_held);
            let finished = Arc::clone(&finished);
            lanes.key(
                session("s1"),
                Box::pin(async move {
                    let _ = started_tx.send(());
                    pass(&key_held).await;
                    finished.fetch_add(1, Ordering::SeqCst);
                }),
            )
        })
        .await;
        started_rx.await.expect("the mutation started");

        // Opened *while* `drain` is parked, so the barrier has to be waiting for
        // this rather than arriving after it has already happened.
        let opener = tokio::spawn({
            let key_held = Arc::clone(&key_held);
            async move {
                tokio::time::sleep(Duration::from_millis(20)).await;
                key_held.add_permits(1);
            }
        });

        within_patience("drain never returned", lanes.drain()).await;

        // Asserted *before* the opener is joined, and that ordering is the whole
        // test: a `drain` that returned early would otherwise get the 20 ms the
        // opener still has to sleep, during which the mutation it was supposed to
        // wait for finishes and the assertion reads `2` anyway. (Measured: with
        // the join first, removing the key lane from `drain` left this test
        // green.)
        assert_eq!(
            finished.load(Ordering::SeqCst),
            2,
            "drain returned while the key lane was still running"
        );
        opener.await.expect("the opener panicked");
        let (queries, keys) = lanes.snapshot().await;
        assert_eq!(queries.in_flight, 0);
        assert_eq!(keys.keys, 0);
    }

    /// Ending the connection ends its work, and frees the slots while it does.
    ///
    /// The key lane alone, and that is deliberate: with a *query* also in flight,
    /// the query lane's shutdown is what yields to the runtime first, and the
    /// key's worker then pops its queue and removes its key before the key lane
    /// is touched. That was measured on the agent-central copy — the assertion
    /// below passed there with the queue-clearing removed entirely, which is a
    /// test that cannot fail. [`shutdown_drops_work_that_was_never_started`] is
    /// the one that can.
    #[tokio::test]
    async fn shutdown_stops_the_work_in_flight() {
        let mut lanes = Lanes::new(2, 8, "");
        let held = gate();
        let finished = Arc::new(AtomicUsize::new(0));

        within_patience("the work was never admitted", async {
            lanes
                .key(
                    session("s1"),
                    Box::pin({
                        let held = Arc::clone(&held);
                        let finished = Arc::clone(&finished);
                        async move {
                            pass(&held).await;
                            finished.fetch_add(1, Ordering::SeqCst);
                        }
                    }),
                )
                .await;
        })
        .await;

        lanes.shutdown(Duration::from_secs(1)).await;

        assert_eq!(
            finished.load(Ordering::SeqCst),
            0,
            "the work was let through instead of being ended"
        );
        let (queries, keys) = lanes.snapshot().await;
        assert_eq!(queries.in_flight, 0, "an ended query still holds its slot");
        assert_eq!(
            keys.queued, 0,
            "an ended mutation is still queued, and nothing is left to run it"
        );
    }

    /// The summary line reports the numbers a reader of them is looking for.
    ///
    /// Cheap to assert and worth asserting: this function is the only production
    /// reader of these snapshots (`#961`'s "metrics / logging can observe ..."), so
    /// a field that stopped reaching the log would otherwise be invisible — the
    /// line would still be emitted, still look plausible, and report a number
    /// nobody was measuring any more.
    #[tokio::test]
    async fn the_summary_names_every_counter() {
        let mut lanes = Lanes::new(2, 8, "test ");
        let held = gate();
        let key = session("s1");

        // One query that finishes, and three mutations of one key of which the
        // first is parked: `peak_in_flight` is 1, `deepest` is 2, and the two
        // queued behind the parked one are what `queued` counts.
        lanes.query(async {}).await;
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        lanes
            .key(
                key.clone(),
                Box::pin({
                    let held = Arc::clone(&held);
                    async move {
                        let _ = started_tx.send(());
                        pass(&held).await;
                    }
                }),
            )
            .await;
        started_rx.await.expect("the first mutation started");
        lanes
            .key(key.clone(), {
                let held = Arc::clone(&held);
                Box::pin(async move { pass(&held).await })
            })
            .await;
        lanes
            .key(key.clone(), {
                let held = Arc::clone(&held);
                Box::pin(async move { pass(&held).await })
            })
            .await;

        let (queries, keys) = lanes.snapshot().await;
        let line = summary(&queries, &keys);
        for expected in [
            "queries: started=1",
            "completed=1",
            "peak_in_flight=1 of 2",
            "mutations: started=1",
            "queued=2 deepest=2 of 8",
        ] {
            assert!(
                line.contains(expected),
                "the teardown summary stopped reporting `{expected}`: {line}"
            );
        }

        held.add_permits(3);
        lanes.drain().await;
    }

    /// Shutdown drops the work that was queued and never started.
    ///
    /// The assertion the doc comment on [`KeyedLane::shutdown`] makes, and the
    /// one `#961-F` found a copy of this lane failing: the agent's peer-to-peer
    /// lane aborted its workers and then left the map alone, so `queued` stayed
    /// at its pre-shutdown depth and the lane went on describing work with
    /// nobody left to run it. Measured there: `queued == 1` after a shutdown
    /// whose own doc said "queued work is dropped".
    ///
    /// The witness is the *depth* rather than a single entry, and the first
    /// mutation is parked inside a gate that never opens — so nothing can pop
    /// the two behind it, and a lane that skipped the clear cannot be rescued by
    /// a worker that happens to run during the abort.
    #[tokio::test]
    async fn shutdown_drops_work_that_was_never_started() {
        let mut lanes = Lanes::new(2, 8, "");
        let held = gate();
        let started = Arc::new(AtomicUsize::new(0));
        let key = session("s1");

        let blocked = |started: &Arc<AtomicUsize>, held: &Arc<Semaphore>| {
            let started = Arc::clone(started);
            let held = Arc::clone(held);
            Box::pin(async move {
                started.fetch_add(1, Ordering::SeqCst);
                pass(&held).await;
            }) as Work
        };

        let (first_started_tx, first_started_rx) = tokio::sync::oneshot::channel();
        within_patience("the first mutation never started", async {
            lanes
                .key(
                    key.clone(),
                    Box::pin({
                        let started = Arc::clone(&started);
                        let held = Arc::clone(&held);
                        async move {
                            let _ = first_started_tx.send(());
                            started.fetch_add(1, Ordering::SeqCst);
                            pass(&held).await;
                        }
                    }),
                )
                .await;
            // The worker has taken the first mutation out of the queue and is
            // parked inside it, so the two below are the whole of the queue and
            // no worker will ever reach them.
            first_started_rx.await.expect("the first mutation started");
            lanes.key(key.clone(), blocked(&started, &held)).await;
            lanes.key(key.clone(), blocked(&started, &held)).await;
            assert_eq!(lanes.snapshot().await.1.queued, 2);
        })
        .await;

        lanes.shutdown(Duration::from_secs(1)).await;

        let (_, keys) = lanes.snapshot().await;
        assert_eq!(
            started.load(Ordering::SeqCst),
            1,
            "only the mutation that had already started ran"
        );
        assert_eq!(
            keys.queued, 0,
            "queued work survived the shutdown that is documented to drop it"
        );
        assert_eq!(keys.keys, 0, "an ended key is still in the map");
    }

    // ── The shared lane (#961 review, findings 1 and 3) ──────────────────────
    //
    // What is tested here is *scope*: who a lane is shared with, and what a
    // connection still owns when it is. The mechanism — one worker per key, FIFO
    // within a key, independence across keys — is the same one the tests above
    // exercise through `Lanes::new`, and those are unchanged.

    /// A mutation that records that it started, parks, and records that it finished.
    fn parking(
        started: &Arc<AtomicUsize>,
        finished: &Arc<AtomicUsize>,
        held: &Arc<Semaphore>,
    ) -> Work {
        let started = Arc::clone(started);
        let finished = Arc::clone(finished);
        let held = Arc::clone(held);
        Box::pin(async move {
            started.fetch_add(1, Ordering::SeqCst);
            pass(&held).await;
            finished.fetch_add(1, Ordering::SeqCst);
        })
    }

    /// Wait for a counter to reach `want`.
    ///
    /// Admitting a mutation spawns its worker; it does not run it. A test that
    /// asserted a counter immediately after admitting would be asserting on
    /// whether the worker had been polled yet, which is a race and not a
    /// property.
    async fn wait_for_count(what: &str, counter: &Arc<AtomicUsize>, want: usize) {
        within_patience(what, async {
            loop {
                if counter.load(Ordering::SeqCst) >= want {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await;
    }

    /// Two connections mutating one resource are ordered against each other, and
    /// two mutating different ones are not.
    ///
    /// This is the guarantee `#961`'s review found missing. A lane per
    /// connection promises `same resource + same connection → FIFO`; what two
    /// peers on one session need is `same resource → FIFO`, and with a lane each
    /// they hold two maps and two sets of workers for one tmux session, neither
    /// ordering the other's frames.
    ///
    /// The witness is the second connection's *own* work: its mutation of the
    /// first connection's key has not run while that one is parked. The
    /// counter-assertion keeps this about the key rather than about the
    /// connections: the second connection's mutation of a *different* key runs at
    /// once, from the same dispatch loop into the same lane.
    #[tokio::test]
    async fn a_shared_lane_orders_two_connections_mutating_one_resource() {
        let lane = Arc::new(KeyedLane::new(8, ""));
        let mut first = Lanes::shared(2, Arc::clone(&lane), 4, "");
        let mut second = Lanes::shared(2, Arc::clone(&lane), 4, "");
        let held = gate();
        let started = Arc::new(AtomicUsize::new(0));
        let finished = Arc::new(AtomicUsize::new(0));

        first
            .key(session("s1"), parking(&started, &finished, &held))
            .await;
        wait_for_count("the first connection's mutation never started", &started, 1).await;

        // The same resource, from the other connection: queued behind it. A
        // different resource, from the same other connection: not queued at all.
        second
            .key(session("s1"), parking(&started, &finished, &held))
            .await;
        second
            .key(session("s2"), parking(&started, &finished, &held))
            .await;

        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(
            started.load(Ordering::SeqCst),
            2,
            "a second connection's mutation of the resource the first was mutating ran \
at the same time as it: the key orders a resource, so this is either a lane that was \
not shared or one that was not keyed"
        );

        held.add_permits(8);
        wait_idle(&lane).await;
        assert_eq!(
            started.load(Ordering::SeqCst),
            3,
            "the queued mutation never ran: the ordering turned into a loss"
        );
        assert_eq!(finished.load(Ordering::SeqCst), 3);
    }

    /// A flood of *distinct* resources is bounded by the connection's own
    /// admission, not by how many resources it names.
    ///
    /// The bound tests above repeat work for one key, which is the shape
    /// `#961`'s review says was not enough: a per-key queue bounds how far ahead
    /// of *one* resource a peer may get, and 64 distinct keys are 64 queues, each
    /// within its depth, and therefore 64 workers. What bounds that is this
    /// connection's slots, taken before the work reaches the lane.
    ///
    /// The other connection is the second half, and it is why the bound is on the
    /// connection rather than on the lane: a peer that has spent its own slots
    /// has spent nobody else's.
    #[tokio::test]
    async fn a_flood_of_distinct_resources_is_bounded_per_connection() {
        const BOUND: usize = 4;
        const KEYS: usize = 64;

        let lane = Arc::new(KeyedLane::new(8, ""));
        let mut flood = Lanes::shared(2, Arc::clone(&lane), BOUND, "");
        let mut elsewhere = Lanes::shared(2, Arc::clone(&lane), BOUND, "");
        let held = gate();
        let started = Arc::new(AtomicUsize::new(0));
        let finished = Arc::new(AtomicUsize::new(0));
        let neighbour_ran = Arc::new(AtomicUsize::new(0));

        // The flood runs on its own task, because the *reader* is what waits for
        // a slot: a test that enqueued from its own task would park instead of
        // observing. That is the property, not an inconvenience.
        let flooding = tokio::spawn({
            let started = Arc::clone(&started);
            let finished = Arc::clone(&finished);
            let held = Arc::clone(&held);
            async move {
                for n in 0..KEYS {
                    flood
                        .key(
                            session(&format!("s{n}")),
                            parking(&started, &finished, &held),
                        )
                        .await;
                }
            }
        });

        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(
            started.load(Ordering::SeqCst),
            BOUND,
            "a connection naming {KEYS} distinct resources had more of them in flight \
than its own bound allows: the number of tasks tracks the number of keys, which is the \
unbounded unique-key growth this bound exists for"
        );

        // And a second connection is not behind any of it.
        within_patience(
            "another connection's mutation waited on a neighbour's flood",
            async {
                elsewhere
                    .key(
                        session("elsewhere"),
                        Box::pin({
                            let neighbour_ran = Arc::clone(&neighbour_ran);
                            async move {
                                neighbour_ran.fetch_add(1, Ordering::SeqCst);
                            }
                        }),
                    )
                    .await;
            },
        )
        .await;
        wait_for_count(
            "another connection's mutation never ran behind a neighbour's flood",
            &neighbour_ran,
            1,
        )
        .await;

        held.add_permits(KEYS * 2);
        within_patience("the flood never finished", async {
            flooding.await.expect("the flooding task panicked");
        })
        .await;
        wait_idle(&lane).await;
        assert_eq!(
            started.load(Ordering::SeqCst),
            KEYS,
            "the bound turned into a loss: a mutation the connection dispatched never ran"
        );
        assert_eq!(finished.load(Ordering::SeqCst), KEYS);
    }

    /// A connection's ordered frame does not wait on another connection's
    /// mutations.
    ///
    /// The barrier in front of an `Ordered` frame is what keeps an auth or an
    /// attach from being applied before the work read before it. On a shared lane
    /// "the work read before it" is not "the lane is empty": a barrier that waited
    /// for the lane would wait for a neighbour's traffic, for as long as that
    /// neighbour's backend takes — a stall one peer could inflict on another,
    /// which is what this scope change exists to remove.
    ///
    /// What it waits for is the connection's own outstanding mutations, which is
    /// what the slots count: a connection with nothing in flight drains while a
    /// neighbour's mutation sits parked in the same lane.
    #[tokio::test]
    async fn a_connections_barrier_does_not_wait_for_a_neighbours_mutations() {
        let lane = Arc::new(KeyedLane::new(8, ""));
        let mut busy = Lanes::shared(2, Arc::clone(&lane), 4, "");
        let mut idle = Lanes::shared(2, Arc::clone(&lane), 4, "");
        let held = gate();
        // Counted, so the drain below is asserted while the neighbour's mutation
        // is demonstrably running rather than merely admitted.
        let ran = Arc::new(AtomicUsize::new(0));

        busy.key(
            session("s1"),
            Box::pin({
                let ran = Arc::clone(&ran);
                let held = Arc::clone(&held);
                async move {
                    ran.fetch_add(1, Ordering::SeqCst);
                    pass(&held).await;
                }
            }),
        )
        .await;
        wait_for_count("the neighbour's mutation never started", &ran, 1).await;

        within_patience(
            "an idle connection's ordered frame waited on a neighbour's mutation",
            idle.drain(),
        )
        .await;

        // The half that keeps this from being a test of "drain does nothing":
        // the connection that *did* dispatch still waits for its own work, and
        // returns once it is done.
        let finished = Arc::new(AtomicUsize::new(0));
        busy.key(
            session("s2"),
            Box::pin({
                let finished = Arc::clone(&finished);
                async move {
                    finished.fetch_add(1, Ordering::SeqCst);
                }
            }),
        )
        .await;
        held.add_permits(8);
        within_patience("the busy connection never drained", busy.drain()).await;
        assert_eq!(finished.load(Ordering::SeqCst), 1);
        idle.shutdown(Duration::from_secs(1)).await;
    }

    /// Ending a connection stops its own mutations and leaves the lane running.
    ///
    /// Two claims, because they are the two halves of "this lane is not mine to
    /// end". The work a gone peer queued must not run on its behalf; the work a
    /// neighbour queued into the same lane must not be touched by that.
    ///
    /// The leaving connection's first mutation is parked inside its own key, so
    /// its second is *queued* — the case the cancellation has to reach, since a
    /// queued frame has no task to abort and no reader to notice.
    #[tokio::test]
    async fn ending_a_connection_stops_its_own_mutations_and_not_the_lane() {
        let lane = Arc::new(KeyedLane::new(8, ""));
        let mut leaving = Lanes::shared(2, Arc::clone(&lane), 4, "");
        let mut staying = Lanes::shared(2, Arc::clone(&lane), 4, "");
        let held = gate();
        let leaving_started = Arc::new(AtomicUsize::new(0));
        let leaving_finished = Arc::new(AtomicUsize::new(0));
        let staying_started = Arc::new(AtomicUsize::new(0));
        let staying_finished = Arc::new(AtomicUsize::new(0));

        staying
            .key(
                session("keep"),
                parking(&staying_started, &staying_finished, &held),
            )
            .await;
        wait_for_count(
            "the neighbour's mutation never started",
            &staying_started,
            1,
        )
        .await;

        leaving
            .key(
                session("s1"),
                parking(&leaving_started, &leaving_finished, &held),
            )
            .await;
        wait_for_count(
            "the leaving connection's mutation never started",
            &leaving_started,
            1,
        )
        .await;
        // Queued behind it: the one the cancellation has to reach.
        leaving
            .key(
                session("s1"),
                parking(&leaving_started, &leaving_finished, &held),
            )
            .await;

        leaving.shutdown(Duration::from_secs(2)).await;

        assert_eq!(
            leaving_finished.load(Ordering::SeqCst),
            0,
            "a running mutation was let through after the connection ended"
        );
        assert_eq!(
            staying_started.load(Ordering::SeqCst),
            1,
            "the neighbour's mutation was stopped too: a connection's end must not reach \
work it did not dispatch"
        );
        assert_eq!(staying_finished.load(Ordering::SeqCst), 0);

        // Let the parked work go, so the queue behind it is actually reached. A
        // test that left it parked would be asserting that a *stopped* worker
        // never reached the work behind it, which is true whether or not
        // anything was cancelled — it would pass on an implementation whose
        // queued mutations run normally the moment their key frees.
        held.add_permits(4);
        wait_idle(&lane).await;

        assert_eq!(
            leaving_started.load(Ordering::SeqCst),
            1,
            "a mutation that was still queued when the connection ended ran anyway, on \
behalf of a peer that is gone"
        );
        assert_eq!(
            leaving_finished.load(Ordering::SeqCst),
            0,
            "a running mutation finished after the connection ended"
        );
        assert_eq!(
            staying_finished.load(Ordering::SeqCst),
            1,
            "the neighbour's parked mutation did not finish once its gate opened: the \
lane it is on was ended with the connection that left"
        );
    }

    // ── Non-blocking admission and steady-state reaping (#4433) ─────────────

    /// SC-01: a long-lived lane must not retain one task record per query it
    /// has ever run. The retained count tracks the bound, not the message count.
    #[tokio::test]
    async fn a_hundred_thousand_queries_settle_with_bounded_retained_records() {
        let completed = Arc::new(AtomicU64::new(0));
        let progress = Arc::clone(&completed);
        within_progress_watchdog(
            "the stress lane never settled",
            PATIENCE,
            move || progress.load(Ordering::Relaxed),
            async move {
                let mut lane = QueryLane::new(4, "stress ");
                for _ in 0..100_000 {
                    let completed = Arc::clone(&completed);
                    lane.dispatch(async move {
                        completed.fetch_add(1, Ordering::Relaxed);
                    })
                    .await;
                }
                lane.drain().await;
                let snapshot = lane.snapshot();
                assert_eq!(snapshot.started, 100_000);
                assert_eq!(snapshot.completed, 100_000);
                assert_eq!(snapshot.retained, 0, "finished records were not reaped");
                assert_eq!(snapshot.in_flight, 0);
                assert!(snapshot.peak_in_flight <= 4);
                assert!(snapshot.reaped >= 100_000);
            },
        )
        .await;
    }

    #[tokio::test]
    async fn progress_watchdog_detects_a_parked_lane_promptly() {
        let mut lane = QueryLane::new(1, "stall ");
        let held = gate();
        let completed = Arc::new(AtomicU64::new(0));

        lane.dispatch({
            let held = Arc::clone(&held);
            let completed = Arc::clone(&completed);
            async move {
                pass(&held).await;
                completed.fetch_add(1, Ordering::Relaxed);
            }
        })
        .await;

        let progress = Arc::clone(&completed);
        let err = try_within_progress_watchdog(
            "stalled stress lane",
            Duration::from_millis(25),
            move || progress.load(Ordering::Relaxed),
            async {
                lane.dispatch(async {}).await;
            },
        )
        .await
        .expect_err("a parked lane with zero progress must fail the watchdog");
        assert!(
            err.contains("made no progress") && err.contains("stalled at 0"),
            "unexpected stall diagnostic: {err}"
        );

        held.add_permits(1);
        lane.drain().await;
        assert_eq!(lane.snapshot().completed, 1);
        assert_eq!(lane.snapshot().retained, 0);
    }

    #[tokio::test]
    async fn progress_watchdog_allows_forward_progress_beyond_one_stall_window() {
        let mut lane = QueryLane::new(1, "slow-progress ");
        let completed = Arc::new(AtomicU64::new(0));
        let progress = Arc::clone(&completed);

        try_within_progress_watchdog(
            "slow advancing lane",
            Duration::from_millis(120),
            move || progress.load(Ordering::Relaxed),
            async {
                for _ in 0..20 {
                    let completed = Arc::clone(&completed);
                    lane.dispatch(async move {
                        tokio::time::sleep(Duration::from_millis(15)).await;
                        completed.fetch_add(1, Ordering::Relaxed);
                    })
                    .await;
                }
                lane.drain().await;
            },
        )
        .await
        .expect("a steadily advancing lane must not flake past a single stall window");

        let snapshot = lane.snapshot();
        assert_eq!(snapshot.started, 20);
        assert_eq!(snapshot.completed, 20);
        assert_eq!(snapshot.retained, 0);
    }

    /// SC-01: 100,000 keyed mutations across changing keys, including injected
    /// panics and a cancellation, settle with bounded queues and records.
    ///
    /// The keyed half of the stress: the queue depth and connection budget stay
    /// small while the mutation count and key count move, and every completed
    /// record, key and permit is released after quiescence — including work that
    /// panicked and work whose worker was cancelled.
    #[tokio::test]
    async fn a_hundred_thousand_keyed_mutations_and_panics_settle() {
        let body = async {
            let mut lane = KeyedLane::new(4, "stress-key ");
            for n in 0..100_000u64 {
                let key = session(&format!("k{}", n % 64));
                let work: Work = if n % 10_000 == 0 {
                    Box::pin(async { panic!("injected stress panic") })
                } else {
                    Box::pin(async {})
                };
                lane.enqueue(key, work).await;
            }
            lane.drain().await;

            let snapshot = lane.snapshot().await;
            assert_eq!(snapshot.completed, 100_000);
            assert_eq!(snapshot.panics, 10);
            assert_eq!(snapshot.keys, 0, "a key outlived quiescence");
            assert_eq!(snapshot.queued, 0);
            assert_eq!(snapshot.retained, 0, "a worker record outlived quiescence");
            assert!(snapshot.deepest <= 4);

            // Cancellation settlement: a blocked worker and queued work are
            // both ended and released by `shutdown`.
            let held = gate();
            lane.enqueue(
                session("cancelled"),
                Box::pin({
                    let held = Arc::clone(&held);
                    async move { pass(&held).await }
                }),
            )
            .await;
            lane.enqueue(session("cancelled"), nothing()).await;
            lane.shutdown(Duration::from_secs(2)).await;

            let snapshot = lane.snapshot().await;
            assert_eq!(snapshot.keys, 0);
            assert_eq!(snapshot.queued, 0);
            assert_eq!(snapshot.retained, 0);
        };

        tokio::time::timeout(Duration::from_secs(60), body)
            .await
            .expect("the keyed stress lane did not settle within 60 s");
    }

    /// SC-02: a full query lane is an outcome the reader can answer, not a
    /// reason to stop reading. `try_dispatch` must return without waiting.
    #[tokio::test]
    async fn a_full_query_lane_refuses_without_waiting() {
        let mut lane = QueryLane::new(1, "refuse ");
        let held = gate();
        lane.dispatch({
            let held = Arc::clone(&held);
            async move { pass(&held).await }
        })
        .await;

        within_patience("refusing a full lane waited instead of returning", async {
            assert_eq!(lane.try_dispatch(async {}), Err(AdmitError::Saturated));
        })
        .await;
        assert_eq!(lane.snapshot().refused, 1);

        held.add_permits(1);
        lane.drain().await;
        assert_eq!(lane.snapshot().retained, 0);
        assert_eq!(lane.snapshot().in_flight, 0);
    }

    /// SC-02: one connection's mutation bound refuses *that* connection and
    /// does not spend another connection's slots.
    #[tokio::test]
    async fn a_connections_mutation_bound_does_not_starve_another() {
        let mutations = Arc::new(KeyedLane::new(8, "shared "));
        let mut first = Lanes::shared(1, Arc::clone(&mutations), 1, "conn-a ");
        let mut second = Lanes::shared(1, Arc::clone(&mutations), 1, "conn-b ");

        let held = gate();
        first
            .try_key(
                session("a"),
                Box::pin({
                    let held = Arc::clone(&held);
                    async move { pass(&held).await }
                }),
            )
            .await
            .expect("the first connection's slot is free");

        within_patience("the first connection refused past its bound", async {
            assert_eq!(
                first.try_key(session("a"), nothing()).await,
                Err(AdmitError::Saturated)
            );
        })
        .await;

        // The second connection still has its own slot, even though the shared
        // lane is busy with the first connection's mutation.
        second
            .try_key(session("b"), nothing())
            .await
            .expect("a peer's bound must not spend this peer's slot");

        held.add_permits(1);
        first.drain().await;
        second.drain().await;
    }

    /// SC-02: a full key queue refuses atomically, and a different key is still
    /// admitted — the refusal is about one resource, not the lane.
    #[tokio::test]
    async fn a_full_key_queue_refuses_and_a_different_key_is_still_admitted() {
        let mut lane = KeyedLane::new(1, "depth ");
        let running = gate();
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();

        lane.try_enqueue(
            session("s"),
            Box::pin({
                let running = Arc::clone(&running);
                async move {
                    let _ = started_tx.send(());
                    pass(&running).await;
                }
            }),
        )
        .await
        .expect("the key is empty");
        started_rx
            .await
            .expect("the worker started the first mutation");

        lane.try_enqueue(session("s"), nothing())
            .await
            .expect("one mutation may wait behind the running one");
        assert_eq!(
            lane.try_enqueue(session("s"), nothing()).await,
            Err(AdmitError::Saturated),
            "the per-key depth must refuse rather than queue past it"
        );
        lane.try_enqueue(session("t"), nothing())
            .await
            .expect("another key is not behind this key's depth");

        running.add_permits(1);
        lane.drain().await;
        assert_eq!(lane.snapshot().await.refused, 1);
        assert_eq!(lane.snapshot().await.retained, 0);
    }

    /// SC-01: a panicking query is recorded and leaves no retained record.
    #[tokio::test]
    async fn a_panicking_query_is_recorded_and_the_lane_continues() {
        let mut lane = QueryLane::new(1, "panic ");
        lane.try_dispatch(async { panic!("boom") })
            .expect("the lane is empty");
        lane.drain().await;
        assert_eq!(lane.snapshot().panics, 1);

        lane.try_dispatch(async {})
            .expect("the lane admitted work after the panic");
        lane.drain().await;
        assert_eq!(lane.snapshot().completed, 2);
        assert_eq!(lane.snapshot().retained, 0);
    }

    /// SC-01: a panicking mutation must not strand its key or its queued work.
    #[tokio::test]
    async fn a_panicking_mutation_releases_its_key_for_the_next_one() {
        let mut lane = KeyedLane::new(4, "panic-key ");
        lane.try_enqueue(session("s"), Box::pin(async { panic!("boom") }))
            .await
            .expect("the key is empty");
        lane.drain().await;
        assert_eq!(lane.snapshot().await.panics, 1);

        lane.try_enqueue(session("s"), nothing())
            .await
            .expect("the key must be free again after the panic");
        lane.drain().await;
        assert_eq!(lane.snapshot().await.completed, 2);
        assert_eq!(lane.snapshot().await.retained, 0);
    }
}
