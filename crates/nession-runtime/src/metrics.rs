//! WebSocket runtime telemetry (`#4437`).
//!
//! The runtime already keeps typed snapshots at its owners — lanes, the
//! classified outbound, the lifecycle. This module is the **contract** those
//! owners emit through: bounded label enums, one metric record, an optional
//! sink, and a bounded exporter.
//!
//! Two rules decide the shape:
//!
//! * **Labels are closed enums, never identifiers.** There is no API here that
//!   accepts a session, agent, request, connection, wire, path or command
//!   string, so a high-cardinality label cannot be written by accident.
//! * **Collection is optional and bounded.** The default sink is a no-op. An
//!   exporter is a bounded channel that drops (and counts) rather than waiting:
//!   a missing or stalled collector can never delay message handling.
//!
//! Metric names, kinds and units are owned by [`METRIC_CATALOG`]; the versioned
//! dashboard definitions in `assets/ws-runtime-dashboards.json` are validated
//! against it by a test, so a dashboard cannot name a metric the runtime does
//! not emit.
//!
//! ## The same contract carries capability business metrics (#4459)
//!
//! Git Capability V2's business, child-process, cache and API metrics are
//! declared in this same catalog and emitted through the same sink. They are
//! not a second telemetry system: the names below are the capability's stable
//! contract, the label vocabulary is still closed enums, and collection is
//! still optional and non-blocking. The provider crates (`nession-git`,
//! `nession-github`) never link this crate; they emit through small observer
//! traits the Agent adapts to these labels, so the WebSocket runtime does not
//! become a dependency of a Protocol Unit provider.
//!
//! The versioned definitions in `assets/git-capability-dashboards.json` are
//! validated against the catalog by the same kind of test, and their
//! description distinguishes "no samples" (unavailable) from a measured zero.

use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, RwLock};

use tokio::sync::{mpsc, Notify};

/// Which runtime emitted the metric.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeKind {
    Server,
    AgentCentral,
    AgentP2p,
    Relay,
    Runtime,
}

impl RuntimeKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Server => "server",
            Self::AgentCentral => "agent_central",
            Self::AgentP2p => "agent_p2p",
            Self::Relay => "relay",
            Self::Runtime => "runtime",
        }
    }
}

/// The peer a metric is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerKind {
    Browser,
    Agent,
    Relay,
    Local,
}

impl PeerKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Browser => "browser",
            Self::Agent => "agent",
            Self::Relay => "relay",
            Self::Local => "local",
        }
    }
}

/// The transport a metric is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportKind {
    Plain,
    Tls,
}

impl TransportKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Plain => "plain",
            Self::Tls => "tls",
        }
    }
}

/// The runtime, peer and transport one emit site belongs to (#4437 SC-02).
///
/// A process hosts more than one connection kind — the Agent serves central and
/// peer-to-peer sockets; the Server serves browser and relay legs. Without this
/// identity every sample of one connection is indistinguishable from another's,
/// so a refused admission cannot be attributed. Every owner that constructs a
/// lane or an outbound path supplies its identity once, beside the code that
/// knows what the connection is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MetricsIdentity {
    pub runtime: RuntimeKind,
    pub peer: PeerKind,
    pub transport: TransportKind,
}

impl MetricsIdentity {
    pub const fn new(runtime: RuntimeKind, peer: PeerKind, transport: TransportKind) -> Self {
        Self {
            runtime,
            peer,
            transport,
        }
    }
}

/// The dispatch/ownership domain a metric belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Domain {
    Control,
    Request,
    Stream,
    Lifecycle,
    Admission,
}

impl Domain {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Control => "control",
            Self::Request => "request",
            Self::Stream => "stream",
            Self::Lifecycle => "lifecycle",
            Self::Admission => "admission",
        }
    }
}

/// The direction of the work a metric is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Inbound,
    Outbound,
    Internal,
}

impl Direction {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Inbound => "inbound",
            Self::Outbound => "outbound",
            Self::Internal => "internal",
        }
    }
}

/// The terminal outcome a counter is counting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResultKind {
    Accepted,
    Refused,
    Completed,
    Timeout,
    Cancelled,
    Failed,
    Closed,
    Dropped,
    Reaped,
    Panicked,
    Stalled,
    TooLarge,
    StaleGeneration,
    Coalesced,
    Gap,
    Replay,
    Recovered,
    /// A Git business operation that answered successfully (#4459).
    ///
    /// `Completed` is the WebSocket runtime's word for the same outcome; the
    /// Git contract names `success` because that is the value Package E's
    /// metric contract states. Keeping both words is deliberate: a dashboard
    /// query cannot silently match the other subsystem's series.
    Success,
    /// A typed Git failure (`error`, `unavailable`, `not_a_repository`,
    /// `repository_changed`, `refused`, `missing_identity`).
    Error,
    /// A GitHub read served from the auth-scoped cache.
    Hit,
    /// A GitHub read that had to reach the API.
    Miss,
}

impl ResultKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::Refused => "refused",
            Self::Completed => "completed",
            Self::Timeout => "timeout",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
            Self::Closed => "closed",
            Self::Dropped => "dropped",
            Self::Reaped => "reaped",
            Self::Panicked => "panicked",
            Self::Stalled => "stalled",
            Self::TooLarge => "too_large",
            Self::StaleGeneration => "stale_generation",
            Self::Coalesced => "coalesced",
            Self::Gap => "gap",
            Self::Replay => "replay",
            Self::Recovered => "recovered",
            Self::Success => "success",
            Self::Error => "error",
            Self::Hit => "hit",
            Self::Miss => "miss",
        }
    }
}

/// Why a result happened. A bounded vocabulary, not an error string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReasonKind {
    None,
    Saturated,
    Overload,
    WriteTimeout,
    WriteError,
    PeerClosed,
    AuthTimeout,
    Shutdown,
    ReadError,
    Protocol,
    Resource,
    Disconnect,
    Replacement,
    Capacity,
    Panic,
    Stalled,
    LocalClose,
    Aborted,
    /// An admission or operation whose bounded wait expired (#4459).
    Deadline,
    /// The reviewed Git precondition no longer matches the repository.
    StalePrecondition,
    /// The repository changed after the client reviewed it.
    RepositoryChanged,
    /// A change observed outside Nession's mutation ordering.
    ExternalChange,
    /// A commit could not resolve the author identity.
    MissingIdentity,
    /// The requested execution or path form is not supported here.
    Unsupported,
}

impl ReasonKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Saturated => "saturated",
            Self::Overload => "overload",
            Self::WriteTimeout => "write_timeout",
            Self::WriteError => "write_error",
            Self::PeerClosed => "peer_closed",
            Self::AuthTimeout => "auth_timeout",
            Self::Shutdown => "shutdown",
            Self::ReadError => "read_error",
            Self::Protocol => "protocol",
            Self::Resource => "resource",
            Self::Disconnect => "disconnect",
            Self::Replacement => "replacement",
            Self::Capacity => "capacity",
            Self::Panic => "panic",
            Self::Stalled => "stalled",
            Self::LocalClose => "local_close",
            Self::Aborted => "aborted",
            Self::Deadline => "deadline",
            Self::StalePrecondition => "stale_precondition",
            Self::RepositoryChanged => "repository_changed",
            Self::ExternalChange => "external_change",
            Self::MissingIdentity => "missing_identity",
            Self::Unsupported => "unsupported",
        }
    }
}

/// The unit a metric value is in. Stated at the owner so a reader never has to
/// infer it from a name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnitKind {
    Count,
    Byte,
    Nanosecond,
    Millisecond,
    Second,
    Ratio,
}

impl UnitKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Count => "count",
            Self::Byte => "byte",
            Self::Nanosecond => "nanosecond",
            Self::Millisecond => "millisecond",
            Self::Second => "second",
            Self::Ratio => "ratio",
        }
    }
}

/// The Git capability operation a request metric is about (#4459).
///
/// One variant per Protocol Unit the Git capability serves, and nothing else:
/// the set is the contract's operation vocabulary, not a spelling of the wire.
/// A new unit adds a variant here in the same change that serves it; there is
/// no `Other`, because a request from an unknown operation would be a metric
/// whose series no dashboard can name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperationKind {
    GitStatus,
    GitDiff,
    GitPreview,
    GitRoot,
    GitLog,
    GitCommit,
    GitBranches,
    GitWorktrees,
    GitStage,
    GitUnstage,
    GitCreateCommit,
    GithubRepository,
    GithubIssues,
    GithubIssueDetail,
    GithubPullRequests,
    GithubPullRequestDetail,
    GithubWorkflows,
}

impl OperationKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::GitStatus => "git.status",
            Self::GitDiff => "git.diff",
            Self::GitPreview => "git.preview",
            Self::GitRoot => "git.root",
            Self::GitLog => "git.log",
            Self::GitCommit => "git.commit",
            Self::GitBranches => "git.branches",
            Self::GitWorktrees => "git.worktrees",
            Self::GitStage => "git.stage",
            Self::GitUnstage => "git.unstage",
            Self::GitCreateCommit => "git.create_commit",
            Self::GithubRepository => "github.repository",
            Self::GithubIssues => "github.issues",
            Self::GithubIssueDetail => "github.issue_detail",
            Self::GithubPullRequests => "github.pull_requests",
            Self::GithubPullRequestDetail => "github.pull_request_detail",
            Self::GithubWorkflows => "github.workflows",
        }
    }
}

/// The bounded family of a spawned `git` child (#4459).
///
/// A command class is the subcommand family, not its argv: `status` is one
/// class however many flags it carries. `Other` exists only for a class added
/// to the spawn owner without a metric update; it is a fixed value, not a
/// fallback that carries the command text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandClass {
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

impl CommandClass {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Version => "version",
            Self::RevParse => "rev_parse",
            Self::Status => "status",
            Self::Diff => "diff",
            Self::HashObject => "hash_object",
            Self::ForEachRef => "for_each_ref",
            Self::Log => "log",
            Self::Show => "show",
            Self::Worktree => "worktree",
            Self::Remote => "remote",
            Self::Identity => "identity",
            Self::Add => "add",
            Self::Rm => "rm",
            Self::Reset => "reset",
            Self::Commit => "commit",
            Self::Other => "other",
        }
    }
}

/// Which layer coalesced a Git query (#4459).
///
/// The Agent layer is the only one with an implementation today (the GitHub
/// cache's in-flight dedup, and later Package B's read registry); `Web` and
/// `Server` are reserved so a series exists when those owners land rather than
/// being added under a second metric name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayerKind {
    Web,
    Agent,
    Server,
}

impl LayerKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Web => "web",
            Self::Agent => "agent",
            Self::Server => "server",
        }
    }
}

/// The aggregation a metric requires.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetricKind {
    Counter,
    Gauge,
    Histogram,
}

impl MetricKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Counter => "counter",
            Self::Gauge => "gauge",
            Self::Histogram => "histogram",
        }
    }
}

/// One metric the runtime may emit.
///
/// The catalog is the executable owner of names, kinds and units. A dashboard
/// or a metric not in it is a programming error, and the dashboard test says so.
#[derive(Debug, Clone, Copy)]
pub struct MetricDef {
    pub name: &'static str,
    pub kind: MetricKind,
    pub unit: UnitKind,
    pub domain: Domain,
    pub description: &'static str,
}

const fn def(
    name: &'static str,
    kind: MetricKind,
    unit: UnitKind,
    domain: Domain,
    description: &'static str,
) -> MetricDef {
    MetricDef {
        name,
        kind,
        unit,
        domain,
        description,
    }
}

/// The versioned shape of the emitted record and catalog. A breaking change to
/// the enums, units or catalog bumps this; dashboard definitions carry the same
/// version.
pub const METRIC_SCHEMA_VERSION: u32 = 1;

/// Every metric name the runtime emits.
pub const METRIC_CATALOG: &[MetricDef] = &[
    def(
        "ws_connection_active",
        MetricKind::Gauge,
        UnitKind::Count,
        Domain::Lifecycle,
        "connections currently open",
    ),
    def(
        "ws_connection_attempts",
        MetricKind::Counter,
        UnitKind::Count,
        Domain::Lifecycle,
        "connection attempts observed by the runtime",
    ),
    def(
        "ws_connection_closed",
        MetricKind::Counter,
        UnitKind::Count,
        Domain::Lifecycle,
        "connections closed, by bounded result/reason",
    ),
    def(
        "ws_admission_accepted",
        MetricKind::Counter,
        UnitKind::Count,
        Domain::Admission,
        "frames admitted without waiting",
    ),
    def(
        "ws_admission_refused",
        MetricKind::Counter,
        UnitKind::Count,
        Domain::Admission,
        "frames refused before acceptance",
    ),
    def(
        "ws_admission_waited",
        MetricKind::Counter,
        UnitKind::Count,
        Domain::Admission,
        "admissions that had to wait for room",
    ),
    def(
        "ws_task_active",
        MetricKind::Gauge,
        UnitKind::Count,
        Domain::Request,
        "lane tasks running",
    ),
    def(
        "ws_task_retained",
        MetricKind::Gauge,
        UnitKind::Count,
        Domain::Request,
        "task records held: running plus finished-not-reaped",
    ),
    def(
        "ws_task_reaped",
        MetricKind::Counter,
        UnitKind::Count,
        Domain::Request,
        "finished task records reaped in steady state",
    ),
    def(
        "ws_task_panicked",
        MetricKind::Counter,
        UnitKind::Count,
        Domain::Request,
        "tasks that ended by panicking",
    ),
    def(
        "ws_request_duration",
        MetricKind::Histogram,
        UnitKind::Millisecond,
        Domain::Request,
        "admitted query execution time, in milliseconds",
    ),
    def(
        "ws_outbound_queued",
        MetricKind::Gauge,
        UnitKind::Byte,
        Domain::Stream,
        "bytes queued for the writer, including in-flight",
    ),
    def(
        "ws_outbound_accepted",
        MetricKind::Counter,
        UnitKind::Count,
        Domain::Stream,
        "outbound submissions accepted",
    ),
    def(
        "ws_outbound_refused",
        MetricKind::Counter,
        UnitKind::Count,
        Domain::Stream,
        "outbound submissions refused",
    ),
    def(
        "ws_outbound_too_large",
        MetricKind::Counter,
        UnitKind::Byte,
        Domain::Stream,
        "bytes refused because a frame exceeded its class maximum",
    ),
    def(
        "ws_outbound_write_timeout",
        MetricKind::Counter,
        UnitKind::Count,
        Domain::Stream,
        "writes that hit their finite deadline",
    ),
    def(
        "ws_stream_credit_lag",
        MetricKind::Gauge,
        UnitKind::Byte,
        Domain::Stream,
        "subscriber credit bytes issued but not yet applied",
    ),
    def(
        "ws_stream_progress_lag",
        MetricKind::Gauge,
        UnitKind::Count,
        Domain::Stream,
        "parser progress events behind the issued frontier",
    ),
    def(
        "ws_stream_gap",
        MetricKind::Counter,
        UnitKind::Count,
        Domain::Stream,
        "stream gaps observed; the direction label separates terminal input from output",
    ),
    def(
        "ws_stream_replay",
        MetricKind::Counter,
        UnitKind::Count,
        Domain::Stream,
        "replay windows served",
    ),
    def(
        "ws_stream_coalesced",
        MetricKind::Counter,
        UnitKind::Count,
        Domain::Stream,
        "latest-state frames replaced by a newer value",
    ),
    def(
        "ws_pending_outcome",
        MetricKind::Counter,
        UnitKind::Count,
        Domain::Control,
        "pending request/broker terminal outcomes, by result/reason",
    ),
    def(
        "ws_exporter_dropped",
        MetricKind::Counter,
        UnitKind::Count,
        Domain::Lifecycle,
        "metrics dropped because the exporter queue was full or closed",
    ),
    // ── Git Capability V2 business metrics (#4459) ─────────────────────────
    //
    // Names are the capability's stable contract. They do not replace the
    // Protocol Unit or WS frame counters: `ws_request_duration` measures an
    // admitted WS query; these measure the Git operation and its real child
    // processes. `_seconds` metrics carry `UnitKind::Second` so a reader never
    // converts by name.
    def(
        "nession_git_requests_total",
        MetricKind::Counter,
        UnitKind::Count,
        Domain::Request,
        "Git business requests answered, by bounded operation and result",
    ),
    def(
        "nession_git_request_duration_seconds",
        MetricKind::Histogram,
        UnitKind::Second,
        Domain::Request,
        "Git business request duration, in seconds",
    ),
    def(
        "nession_git_subprocess_total",
        MetricKind::Counter,
        UnitKind::Count,
        Domain::Request,
        "actual git child invocations, by bounded command class and result",
    ),
    def(
        "nession_git_subprocess_active",
        MetricKind::Gauge,
        UnitKind::Count,
        Domain::Request,
        "git children currently running, reported at each start and finish",
    ),
    def(
        "nession_git_subprocess_duration_seconds",
        MetricKind::Histogram,
        UnitKind::Second,
        Domain::Request,
        "git child invocation duration, in seconds",
    ),
    def(
        "nession_git_admission_rejected_total",
        MetricKind::Counter,
        UnitKind::Count,
        Domain::Admission,
        "Git requests rejected before execution, by bounded reason",
    ),
    def(
        "nession_git_query_coalesced_total",
        MetricKind::Counter,
        UnitKind::Count,
        Domain::Request,
        "Git queries served by an in-flight coalescing layer, by layer",
    ),
    def(
        "nession_git_mutation_conflicts_total",
        MetricKind::Counter,
        UnitKind::Count,
        Domain::Request,
        "Git mutations refused by a precondition or external-change conflict, by reason",
    ),
    def(
        "nession_git_github_cache_requests_total",
        MetricKind::Counter,
        UnitKind::Count,
        Domain::Request,
        "GitHub read cache outcomes, by bounded result (hit/miss)",
    ),
    def(
        "nession_git_github_api_requests_total",
        MetricKind::Counter,
        UnitKind::Count,
        Domain::Request,
        "GitHub API requests, by bounded operation and result",
    ),
    def(
        "nession_git_github_api_duration_seconds",
        MetricKind::Histogram,
        UnitKind::Second,
        Domain::Request,
        "GitHub API request duration, in seconds",
    ),
];

/// The catalog entry for `name`, if the runtime emits it.
pub fn metric_def(name: &str) -> Option<&'static MetricDef> {
    METRIC_CATALOG.iter().find(|def| def.name == name)
}

/// The bounded label set on one metric.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Labels {
    pub runtime: Option<RuntimeKind>,
    pub peer: Option<PeerKind>,
    pub transport: Option<TransportKind>,
    pub domain: Option<Domain>,
    pub direction: Option<Direction>,
    pub result: Option<ResultKind>,
    pub reason: Option<ReasonKind>,
    /// Git capability request operation (#4459).
    pub operation: Option<OperationKind>,
    /// Git child command family (#4459).
    pub command_class: Option<CommandClass>,
    /// Coalescing owner layer (#4459).
    pub layer: Option<LayerKind>,
}

impl Labels {
    pub const fn new() -> Self {
        Self {
            runtime: None,
            peer: None,
            transport: None,
            domain: None,
            direction: None,
            result: None,
            reason: None,
            operation: None,
            command_class: None,
            layer: None,
        }
    }

    pub const fn runtime(mut self, value: RuntimeKind) -> Self {
        self.runtime = Some(value);
        self
    }

    pub const fn peer(mut self, value: PeerKind) -> Self {
        self.peer = Some(value);
        self
    }

    pub const fn transport(mut self, value: TransportKind) -> Self {
        self.transport = Some(value);
        self
    }

    /// Apply the connection's runtime/peer/transport identity (#4437 SC-02).
    pub const fn identity(mut self, identity: MetricsIdentity) -> Self {
        self.runtime = Some(identity.runtime);
        self.peer = Some(identity.peer);
        self.transport = Some(identity.transport);
        self
    }

    pub const fn domain(mut self, value: Domain) -> Self {
        self.domain = Some(value);
        self
    }

    pub const fn direction(mut self, value: Direction) -> Self {
        self.direction = Some(value);
        self
    }

    pub const fn result(mut self, value: ResultKind) -> Self {
        self.result = Some(value);
        self
    }

    pub const fn reason(mut self, value: ReasonKind) -> Self {
        self.reason = Some(value);
        self
    }

    /// The Git business operation this request metric is about (#4459).
    pub const fn operation(mut self, value: OperationKind) -> Self {
        self.operation = Some(value);
        self
    }

    /// The bounded family of the spawned `git` child (#4459).
    pub const fn command_class(mut self, value: CommandClass) -> Self {
        self.command_class = Some(value);
        self
    }

    /// The layer that coalesced a Git query (#4459).
    pub const fn layer(mut self, value: LayerKind) -> Self {
        self.layer = Some(value);
        self
    }

    /// The labels as stable `key="value"` pairs. Every value comes from an enum,
    /// so there is no place for an identifier to enter.
    pub fn pairs(&self) -> Vec<(&'static str, &'static str)> {
        let mut pairs = Vec::with_capacity(10);
        if let Some(v) = self.runtime {
            pairs.push(("runtime", v.as_str()));
        }
        if let Some(v) = self.peer {
            pairs.push(("peer", v.as_str()));
        }
        if let Some(v) = self.transport {
            pairs.push(("transport", v.as_str()));
        }
        if let Some(v) = self.domain {
            pairs.push(("domain", v.as_str()));
        }
        if let Some(v) = self.direction {
            pairs.push(("direction", v.as_str()));
        }
        if let Some(v) = self.result {
            pairs.push(("result", v.as_str()));
        }
        if let Some(v) = self.reason {
            pairs.push(("reason", v.as_str()));
        }
        if let Some(v) = self.operation {
            pairs.push(("operation", v.as_str()));
        }
        if let Some(v) = self.command_class {
            pairs.push(("command_class", v.as_str()));
        }
        if let Some(v) = self.layer {
            pairs.push(("layer", v.as_str()));
        }
        pairs
    }
}

/// One recorded metric.
#[derive(Debug, Clone, Copy)]
pub struct Metric {
    pub name: &'static str,
    pub kind: MetricKind,
    pub unit: UnitKind,
    pub labels: Labels,
    pub value: f64,
}

impl Metric {
    /// Build a metric from a catalog name. `None` for a name the runtime does
    /// not emit, which is how a typo fails at the call site instead of becoming
    /// a dashboard query that can never match.
    pub fn new(name: &'static str, labels: Labels, value: f64) -> Option<Self> {
        let def = metric_def(name)?;
        Some(Self {
            name,
            kind: def.kind,
            unit: def.unit,
            labels,
            value,
        })
    }
}

impl fmt::Display for Metric {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {} ({})", self.name, self.value, self.kind.as_str())?;
        for (key, value) in self.labels.pairs() {
            write!(f, " {key}=\"{value}\"")?;
        }
        Ok(())
    }
}

/// Where metrics go. Implementations must not block the caller: a collector is
/// optional infrastructure and never a message-path dependency.
pub trait MetricSink: Send + Sync + 'static {
    fn record(&self, metric: Metric);
}

/// The default sink: collection is off.
#[derive(Debug, Default)]
pub struct NoopSink;

impl MetricSink for NoopSink {
    fn record(&self, _metric: Metric) {}
}

static SINK: OnceLock<RwLock<Option<Arc<dyn MetricSink>>>> = OnceLock::new();

/// Serializes tests that install a process-wide capture sink. The sink is a
/// process fact, so two tests setting it concurrently would observe each
/// other's emissions or clear each other's sink.
#[cfg(test)]
pub(crate) static TEST_SINK_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// A capture sink for cross-module instrumentation tests.
#[cfg(test)]
pub(crate) struct TestCapture {
    names: std::sync::Mutex<Vec<&'static str>>,
}

#[cfg(test)]
impl TestCapture {
    pub(crate) fn new() -> Self {
        Self {
            names: std::sync::Mutex::new(Vec::new()),
        }
    }

    pub(crate) fn names(&self) -> Vec<&'static str> {
        self.names
            .lock()
            .map(|names| names.clone())
            .unwrap_or_default()
    }
}

#[cfg(test)]
impl MetricSink for TestCapture {
    fn record(&self, metric: Metric) {
        if let Ok(mut names) = self.names.lock() {
            names.push(metric.name);
        }
    }
}
/// Fast path: the hot message path checks one relaxed load and returns when
/// collection is off, before building any labels.
static ENABLED: AtomicBool = AtomicBool::new(false);

fn sink_slot() -> &'static RwLock<Option<Arc<dyn MetricSink>>> {
    SINK.get_or_init(|| RwLock::new(None))
}

/// Install (or remove) the process sink. Callers own this; the runtime only
/// consumes it.
pub fn set_sink(sink: Option<Arc<dyn MetricSink>>) {
    // Drop a replaced sink outside the process-wide write lock: a sink's Drop
    // is arbitrary code and may block or take its own locks.
    let previous = match sink_slot().write() {
        Ok(mut slot) => {
            ENABLED.store(sink.is_some(), Ordering::Release);
            let previous = slot.take();
            *slot = sink;
            previous
        }
        Err(_) => None,
    };
    drop(previous);
}

/// Whether a sink is installed. Owners use this to skip building labels.
pub fn enabled() -> bool {
    ENABLED.load(Ordering::Acquire)
}

/// Record one metric through the installed sink. With no sink installed this
/// is one atomic load and a return.
pub fn record(name: &'static str, labels: Labels, value: f64) {
    if !enabled() {
        return;
    }
    let Some(metric) = Metric::new(name, labels, value) else {
        return;
    };
    // Clone the sink under the read lock, then release the process-wide lock
    // before calling sink code. A sink is arbitrary code and may block or
    // acquire its own locks; holding the global slot lock across it can
    // deadlock with `set_sink` (observed as the rust-coverage hang, #4515).
    let sink = match sink_slot().read() {
        Ok(slot) => slot.as_ref().cloned(),
        Err(_) => None,
    };
    if let Some(sink) = sink {
        sink.record(metric);
    }
}

/// Record a counter increment.
pub fn counter(name: &'static str, labels: Labels) {
    record(name, labels, 1.0);
}

/// Record a gauge sample.
pub fn gauge(name: &'static str, labels: Labels, value: f64) {
    record(name, labels, value);
}

/// A bounded exporter over another sink.
///
/// `record` is a `try_send`: when the queue is full (a stalled collector) the
/// metric is dropped and counted, never awaited. The forwarder is a single task
/// that drains the queue into `inner`.
pub struct BoundedExporter {
    tx: mpsc::Sender<Metric>,
    drops: Arc<AtomicU64>,
    /// Wakes the forwarder when a drop occurred, so the loss metric is
    /// published promptly instead of waiting for the next batch.
    wake: Arc<Notify>,
}

impl BoundedExporter {
    /// Start a bounded exporter of `capacity` metrics into `inner`.
    ///
    /// Must be called inside a Tokio runtime (the forwarder is a task).
    ///
    /// The forwarder is also the **emit owner** for `ws_exporter_dropped`: it
    /// publishes the delta of [`drops`](Self::drops) into `inner` directly
    /// (never through the bounded queue, so the loss metric cannot itself be
    /// dropped or counted twice). While the collector is stalled the loss
    /// cannot be delivered — nothing can — but it is accrued and published in
    /// full once the collector makes progress again.
    pub fn spawn(inner: Arc<dyn MetricSink>, capacity: usize) -> Arc<Self> {
        let (tx, mut rx) = mpsc::channel::<Metric>(capacity.max(1));
        let drops = Arc::new(AtomicU64::new(0));
        let exporter_drops = Arc::clone(&drops);
        let wake = Arc::new(Notify::new());
        let exporter_wake = Arc::clone(&wake);
        tokio::spawn(async move {
            let mut reported = 0u64;
            loop {
                tokio::select! {
                    maybe = rx.recv() => match maybe {
                        Some(metric) => inner.record(metric),
                        None => break,
                    },
                    () = exporter_wake.notified() => {}
                }
                // Publish whatever was dropped since the last report. This is
                // the owner `ws_exporter_dropped` was missing (#4501).
                let total = exporter_drops.load(Ordering::Relaxed);
                if total > reported {
                    let delta = total - reported;
                    reported = total;
                    if let Some(metric) = Metric::new(
                        "ws_exporter_dropped",
                        Labels::new().domain(Domain::Lifecycle),
                        delta as f64,
                    ) {
                        inner.record(metric);
                    }
                }
            }
            // A drop can land between the last observation and the senders
            // going away; report it before the task ends.
            let total = exporter_drops.load(Ordering::Relaxed);
            if total > reported {
                let delta = total - reported;
                if let Some(metric) = Metric::new(
                    "ws_exporter_dropped",
                    Labels::new().domain(Domain::Lifecycle),
                    delta as f64,
                ) {
                    inner.record(metric);
                }
            }
        });
        Arc::new(Self { tx, drops, wake })
    }

    /// Metrics dropped because the queue was full or closed.
    pub fn drops(&self) -> u64 {
        self.drops.load(Ordering::Relaxed)
    }
}

impl MetricSink for BoundedExporter {
    fn record(&self, metric: Metric) {
        if self.tx.try_send(metric).is_err() {
            self.drops.fetch_add(1, Ordering::Relaxed);
            self.wake.notify_one();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Capture {
        metrics: Mutex<Vec<Metric>>,
    }

    impl MetricSink for Capture {
        fn record(&self, metric: Metric) {
            if let Ok(mut metrics) = self.metrics.lock() {
                metrics.push(metric);
            }
        }
    }

    /// #4504 SC-03: the budget metrics declare the units their owners charge.
    #[test]
    fn budget_metrics_declare_their_units() {
        assert_eq!(
            metric_def("ws_outbound_queued").expect("catalogued").unit,
            UnitKind::Byte
        );
        assert_eq!(
            metric_def("ws_outbound_too_large")
                .expect("catalogued")
                .unit,
            UnitKind::Byte
        );
        assert_eq!(
            metric_def("ws_task_active").expect("catalogued").unit,
            UnitKind::Count
        );
        assert_eq!(
            metric_def("ws_stream_credit_lag").expect("catalogued").unit,
            UnitKind::Byte
        );
        assert_eq!(
            metric_def("ws_stream_progress_lag")
                .expect("catalogued")
                .unit,
            UnitKind::Count
        );
    }

    #[test]
    fn the_catalog_is_unique_and_bounded() {
        let mut names: Vec<&str> = METRIC_CATALOG.iter().map(|def| def.name).collect();
        let count = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), count, "a metric name is declared twice");
        for def in METRIC_CATALOG {
            assert!(
                def.name.starts_with("ws_") || def.name.starts_with("nession_git_"),
                "unowned namespace: {}",
                def.name
            );
        }
    }

    #[test]
    fn labels_are_only_the_bounded_vocabulary() {
        let labels = Labels::new()
            .runtime(RuntimeKind::Server)
            .peer(PeerKind::Browser)
            .transport(TransportKind::Tls)
            .domain(Domain::Request)
            .direction(Direction::Inbound)
            .result(ResultKind::Refused)
            .reason(ReasonKind::Saturated)
            .operation(OperationKind::GitStatus)
            .command_class(CommandClass::Status)
            .layer(LayerKind::Agent);
        let pairs = labels.pairs();
        assert_eq!(pairs.len(), 10);
        // There is no API that accepts a free-form value, so this is the whole
        // label surface.
        for (key, value) in pairs {
            assert!(!key.contains('='));
            assert!(!value.is_empty());
            assert!(!value.contains('/'), "a path-like label leaked: {value}");
        }
    }

    /// #4459: the contract's names, kinds and units are one executable list.
    #[test]
    fn git_catalog_metrics_declare_the_contract_units_and_kinds() {
        let expected = [
            (
                "nession_git_requests_total",
                MetricKind::Counter,
                UnitKind::Count,
            ),
            (
                "nession_git_request_duration_seconds",
                MetricKind::Histogram,
                UnitKind::Second,
            ),
            (
                "nession_git_subprocess_total",
                MetricKind::Counter,
                UnitKind::Count,
            ),
            (
                "nession_git_subprocess_active",
                MetricKind::Gauge,
                UnitKind::Count,
            ),
            (
                "nession_git_subprocess_duration_seconds",
                MetricKind::Histogram,
                UnitKind::Second,
            ),
            (
                "nession_git_admission_rejected_total",
                MetricKind::Counter,
                UnitKind::Count,
            ),
            (
                "nession_git_query_coalesced_total",
                MetricKind::Counter,
                UnitKind::Count,
            ),
            (
                "nession_git_mutation_conflicts_total",
                MetricKind::Counter,
                UnitKind::Count,
            ),
            (
                "nession_git_github_cache_requests_total",
                MetricKind::Counter,
                UnitKind::Count,
            ),
            (
                "nession_git_github_api_requests_total",
                MetricKind::Counter,
                UnitKind::Count,
            ),
            (
                "nession_git_github_api_duration_seconds",
                MetricKind::Histogram,
                UnitKind::Second,
            ),
        ];
        for (name, kind, unit) in expected {
            let def = metric_def(name).unwrap_or_else(|| panic!("missing metric {name}"));
            assert_eq!(def.kind, kind, "kind mismatch for {name}");
            assert_eq!(def.unit, unit, "unit mismatch for {name}");
        }
    }

    const DASHBOARDS: &str = include_str!("../assets/ws-runtime-dashboards.json");

    fn bounded_label(key: &str, value: &str) -> bool {
        match key {
            "runtime" => {
                ["server", "agent_central", "agent_p2p", "relay", "runtime"].contains(&value)
            }
            "peer" => ["browser", "agent", "relay", "local"].contains(&value),
            "transport" => ["plain", "tls"].contains(&value),
            "domain" => ["control", "request", "stream", "lifecycle", "admission"].contains(&value),
            "direction" => ["inbound", "outbound", "internal"].contains(&value),
            "result" => [
                "accepted",
                "refused",
                "completed",
                "timeout",
                "cancelled",
                "failed",
                "closed",
                "dropped",
                "reaped",
                "panicked",
                "stalled",
                "too_large",
                "stale_generation",
                "coalesced",
                "gap",
                "replay",
                "recovered",
                "success",
                "error",
                "hit",
                "miss",
            ]
            .contains(&value),
            "reason" => [
                "none",
                "saturated",
                "overload",
                "write_timeout",
                "write_error",
                "peer_closed",
                "auth_timeout",
                "shutdown",
                "read_error",
                "protocol",
                "resource",
                "disconnect",
                "replacement",
                "capacity",
                "panic",
                "stalled",
                "local_close",
                "aborted",
                "deadline",
                "stale_precondition",
                "repository_changed",
                "external_change",
                "missing_identity",
                "unsupported",
            ]
            .contains(&value),
            "operation" => [
                "git.status",
                "git.diff",
                "git.preview",
                "git.root",
                "git.log",
                "git.commit",
                "git.branches",
                "git.worktrees",
                "git.stage",
                "git.unstage",
                "git.create_commit",
                "github.repository",
                "github.issues",
                "github.issue_detail",
                "github.pull_requests",
                "github.pull_request_detail",
                "github.workflows",
            ]
            .contains(&value),
            "command_class" => [
                "version",
                "rev_parse",
                "status",
                "diff",
                "hash_object",
                "for_each_ref",
                "log",
                "show",
                "worktree",
                "remote",
                "identity",
                "add",
                "rm",
                "reset",
                "commit",
                "other",
            ]
            .contains(&value),
            "layer" => ["web", "agent", "server"].contains(&value),
            _ => false,
        }
    }

    #[test]
    fn dashboards_reference_declared_metrics_and_bounded_labels() {
        let doc: serde_json::Value =
            serde_json::from_str(DASHBOARDS).expect("dashboards are valid JSON");
        assert_eq!(doc["schema_version"].as_u64(), Some(1));
        let dashboards = doc["dashboards"].as_array().expect("dashboards array");
        let ids: Vec<&str> = dashboards.iter().filter_map(|d| d["id"].as_str()).collect();
        for required in ["overview", "request", "stream", "lifecycle"] {
            assert!(ids.contains(&required), "missing dashboard {required}");
        }
        for dashboard in dashboards {
            let panels = dashboard["panels"].as_array().expect("panels array");
            assert!(!panels.is_empty(), "a dashboard has no panels");
            for panel in panels {
                let name = panel["metric"].as_str().expect("panel metric");
                let def = metric_def(name)
                    .unwrap_or_else(|| panic!("dashboard names unemitted metric {name}"));
                assert_eq!(
                    panel["kind"].as_str(),
                    Some(def.kind.as_str()),
                    "kind mismatch for {name}"
                );
                if let Some(labels) = panel.get("labels") {
                    for (key, value) in labels.as_object().expect("labels object") {
                        let value = value.as_str().expect("label value is a string");
                        assert!(
                            bounded_label(key, value),
                            "dashboard uses an unbounded label {key}={value}"
                        );
                    }
                }
            }
        }
    }

    const GIT_DASHBOARDS: &str = include_str!("../assets/git-capability-dashboards.json");

    /// The bounded label keys a panel may group by. The values are still
    /// validated through [`bounded_label`] wherever a panel filters.
    fn bounded_label_key(key: &str) -> bool {
        [
            "runtime",
            "peer",
            "transport",
            "domain",
            "direction",
            "result",
            "reason",
            "operation",
            "command_class",
            "layer",
        ]
        .contains(&key)
    }

    /// The Git metric → label contract. A panel's `group_by` must exactly
    /// match its metric's bounded label set, so the inventory cannot silently
    /// group by an identifier or omit a contract label.
    const GIT_METRIC_LABELS: &[(&str, &[&str])] = &[
        ("nession_git_requests_total", &["operation", "result"]),
        (
            "nession_git_request_duration_seconds",
            &["operation", "result"],
        ),
        ("nession_git_subprocess_total", &["command_class", "result"]),
        ("nession_git_subprocess_active", &[]),
        (
            "nession_git_subprocess_duration_seconds",
            &["command_class", "result"],
        ),
        ("nession_git_admission_rejected_total", &["reason"]),
        ("nession_git_query_coalesced_total", &["layer"]),
        ("nession_git_mutation_conflicts_total", &["reason"]),
        ("nession_git_github_cache_requests_total", &["result"]),
        (
            "nession_git_github_api_requests_total",
            &["operation", "result"],
        ),
        (
            "nession_git_github_api_duration_seconds",
            &["operation", "result"],
        ),
    ];

    /// #4459: the Git inventory is executable against the same catalog, pins
    /// each metric's bounded label set, and marks unavailable measurements
    /// explicitly rather than presenting them as a measured zero.
    #[test]
    fn git_dashboards_reference_declared_metrics_and_bounded_labels() {
        let doc: serde_json::Value =
            serde_json::from_str(GIT_DASHBOARDS).expect("Git dashboards are valid JSON");
        assert_eq!(doc["schema_version"].as_u64(), Some(1));
        assert_eq!(
            doc["absent_series"].as_str(),
            Some("unavailable"),
            "the inventory must state what an absent series means"
        );
        let description = doc["description"]
            .as_str()
            .expect("dashboard description")
            .to_ascii_lowercase();
        assert!(
            description.contains("unavailable, not zero"),
            "the inventory must distinguish unavailable from zero"
        );
        let dashboards = doc["dashboards"].as_array().expect("dashboards array");
        let ids: Vec<&str> = dashboards.iter().filter_map(|d| d["id"].as_str()).collect();
        for required in ["git-requests", "git-execution", "git-github"] {
            assert!(ids.contains(&required), "missing dashboard {required}");
        }
        let mut seen: Vec<&str> = Vec::new();
        for dashboard in dashboards {
            let panels = dashboard["panels"].as_array().expect("panels array");
            assert!(!panels.is_empty(), "a dashboard has no panels");
            for panel in panels {
                let name = panel["metric"].as_str().expect("panel metric");
                let def = metric_def(name)
                    .unwrap_or_else(|| panic!("dashboard names unemitted metric {name}"));
                assert_eq!(
                    panel["kind"].as_str(),
                    Some(def.kind.as_str()),
                    "kind mismatch for {name}"
                );
                if let Some(labels) = panel.get("labels") {
                    for (key, value) in labels.as_object().expect("labels object") {
                        let value = value.as_str().expect("label value is a string");
                        assert!(
                            bounded_label(key, value),
                            "dashboard uses an unbounded label {key}={value}"
                        );
                    }
                }
                let group_by = panel["group_by"].as_array().expect("group_by array");
                let mut keys: Vec<&str> = group_by
                    .iter()
                    .map(|value| value.as_str().expect("group_by key"))
                    .collect();
                for key in &keys {
                    assert!(bounded_label_key(key), "unbounded group_by key {key}");
                }
                keys.sort_unstable();
                let declared: &[&str] = GIT_METRIC_LABELS
                    .iter()
                    .find(|(metric, _)| *metric == name)
                    .map(|(_, labels)| *labels)
                    .unwrap_or_else(|| panic!("{name} is missing from the label contract"));
                let mut expected = declared.to_vec();
                expected.sort_unstable();
                assert_eq!(keys, expected, "group_by mismatch for {name}");
                let availability = panel["availability"].as_str().expect("availability");
                if name == "nession_git_admission_rejected_total" {
                    assert_eq!(
                        availability, "unavailable",
                        "the admission panel has no producer yet"
                    );
                } else {
                    assert_eq!(availability, "available", "{name} availability");
                }
                seen.push(name);
            }
        }
        for (name, _) in GIT_METRIC_LABELS {
            assert!(seen.contains(name), "{name} has no dashboard panel");
        }
        let derived = doc["derived"].as_array().expect("derived array");
        assert!(!derived.is_empty(), "no derived inventory");
        for entry in derived {
            for side in ["numerator", "denominator"] {
                let name = entry[side].as_str().expect("derived metric name");
                let def = metric_def(name)
                    .unwrap_or_else(|| panic!("derived entry names unemitted metric {name}"));
                assert_eq!(def.kind, MetricKind::Counter, "{name} is not a counter");
                assert_eq!(def.unit, UnitKind::Count, "{name} is not a count");
            }
        }
    }

    /// #4502: a byte counter must not be presented as a frame count, and the
    /// gap metric's two surfaces must stay visibly separate in the panels.
    #[test]
    fn dashboards_keep_gap_directions_and_byte_units_honest() {
        let doc: serde_json::Value =
            serde_json::from_str(DASHBOARDS).expect("dashboards are valid JSON");
        let dashboards = doc["dashboards"].as_array().expect("dashboards array");
        let mut gap_directions = Vec::new();
        for dashboard in dashboards {
            for panel in dashboard["panels"].as_array().expect("panels array") {
                let name = panel["metric"].as_str().expect("panel metric");
                let def = metric_def(name).expect("panel names a catalogued metric");
                let title = panel["title"]
                    .as_str()
                    .expect("panel title")
                    .to_ascii_lowercase();
                if def.unit == UnitKind::Byte {
                    assert!(
                        !title.contains("frame") || title.contains("byte"),
                        "panel {name} measures bytes but its title claims frames: {title}"
                    );
                }
                if name == "ws_stream_gap" {
                    let direction = panel["labels"]["direction"]
                        .as_str()
                        .expect("a gap panel names its direction");
                    gap_directions.push(direction.to_string());
                }
            }
        }
        gap_directions.sort();
        gap_directions.dedup();
        assert_eq!(
            gap_directions,
            vec!["inbound".to_string(), "outbound".to_string()],
            "input and output gaps are not separately observable"
        );
    }

    #[tokio::test]
    async fn an_unknown_metric_name_is_not_recorded() {
        let _guard = TEST_SINK_LOCK.lock().await;
        let capture = Arc::new(Capture::default());
        set_sink(Some(Arc::clone(&capture) as Arc<dyn MetricSink>));
        record("ws_not_a_metric", Labels::new(), 1.0);
        record(
            "ws_admission_refused",
            Labels::new().domain(Domain::Admission),
            1.0,
        );
        // Other crate tests may emit through the same process sink while this
        // one runs; the assertion is about the named events, not the total.
        let metrics = capture.metrics.lock().expect("capture lock");
        assert!(
            metrics
                .iter()
                .all(|metric| metric.name != "ws_not_a_metric"),
            "an un-catalogued name was recorded"
        );
        let recorded = metrics
            .iter()
            .find(|metric| metric.name == "ws_admission_refused")
            .expect("the catalogued metric was not recorded");
        assert_eq!(recorded.kind, MetricKind::Counter);
        // Release the capture lock before `set_sink` takes the global write
        // lock. Holding it across `set_sink` deadlocks with a concurrent
        // `record` that holds the sink read lock and waits for this mutex
        // (#4515 rust-coverage hang).
        drop(metrics);
        set_sink(None);
    }

    #[tokio::test]
    async fn a_stalled_exporter_drops_and_counts_instead_of_blocking() {
        // A sink that never returns: the forwarder parks inside `record`, so
        // the bounded channel fills and subsequent records must be refused
        // without awaiting.
        struct Stalled;
        impl MetricSink for Stalled {
            fn record(&self, _metric: Metric) {
                std::thread::sleep(std::time::Duration::from_secs(30));
            }
        }

        let exporter = BoundedExporter::spawn(Arc::new(Stalled), 2);
        for _ in 0..10 {
            let started = std::time::Instant::now();
            exporter.record(
                Metric::new("ws_admission_refused", Labels::new(), 1.0).expect("catalog name"),
            );
            assert!(
                started.elapsed() < std::time::Duration::from_millis(100),
                "a stalled collector delayed the caller"
            );
        }
        assert!(exporter.drops() >= 8, "drops were not counted");
    }

    /// #4501: the exporter's own loss has a real emit owner. A stalled
    /// collector accrues drops; once it makes progress the forwarder publishes
    /// `ws_exporter_dropped` directly to it, and the deltas sum to the drop
    /// counter without double counting.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn exporter_drops_are_published_to_the_inner_sink() {
        use std::sync::{Condvar, Mutex as StdMutex};

        struct Gated {
            open: Arc<(StdMutex<bool>, Condvar)>,
            recorded: StdMutex<Vec<Metric>>,
            loss: Arc<Notify>,
        }

        impl MetricSink for Gated {
            fn record(&self, metric: Metric) {
                let (open, wake) = &*self.open;
                let mut ready = open.lock().expect("gate");
                while !*ready {
                    ready = wake.wait(ready).expect("gate wait");
                }
                drop(ready);
                let loss = metric.name == "ws_exporter_dropped";
                // Record before notifying: a waiter that wakes must be able to
                // read the metric it was told about.
                self.recorded.lock().expect("recorded").push(metric);
                if loss {
                    self.loss.notify_waiters();
                }
            }
        }

        let gate = Arc::new((StdMutex::new(false), Condvar::new()));
        let sink = Arc::new(Gated {
            open: Arc::clone(&gate),
            recorded: StdMutex::new(Vec::new()),
            loss: Arc::new(Notify::new()),
        });
        let exporter = BoundedExporter::spawn(Arc::clone(&sink) as Arc<dyn MetricSink>, 2);

        // The forwarder takes one metric and parks inside the stalled sink;
        // the two-slot queue fills and the rest are dropped by `record`.
        for _ in 0..10 {
            exporter.record(
                Metric::new("ws_admission_refused", Labels::new(), 1.0).expect("catalog name"),
            );
        }
        let dropped = exporter.drops();
        assert!(dropped >= 5, "the bounded queue did not drop: {dropped}");

        let notified = sink.loss.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        {
            let (open, wake) = &*gate;
            *open.lock().expect("gate") = true;
            wake.notify_all();
        }
        tokio::time::timeout(std::time::Duration::from_secs(5), notified)
            .await
            .expect("the loss metric was never published");

        let recorded = sink.recorded.lock().expect("recorded");
        let reported: f64 = recorded
            .iter()
            .filter(|metric| metric.name == "ws_exporter_dropped")
            .map(|metric| metric.value)
            .sum();
        assert_eq!(
            reported, dropped as f64,
            "loss deltas do not sum to the drop counter"
        );
    }
}
