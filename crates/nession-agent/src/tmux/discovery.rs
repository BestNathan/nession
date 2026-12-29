//! Agent-owned multi-tmux server discovery (#4601).
//!
//! The SDK (`nession_tmux::discover`) owns the read-only probe and the verified
//! process/socket identity. This module owns Nession policy:
//!
//! - which candidates exist (configured primary/additional paths, standard
//!   same-UID socket directories, and previously observed addresses);
//! - mandatory test-run exclusion, which configuration cannot override;
//! - classification (primary vs external) and the discovery state machine;
//! - bounded concurrency/budget, rotation, coverage and metrics.
//!
//! Discovery is **observation**: it never starts, heals, reconfigures or kills
//! a server, and a verified server is not automatically admitted. The default
//! admission is [`TmuxDiscoveryAdmission::None`]; only the Agent's configured
//! primary is owned/managed in this slice.
//!
//! ## Fail closed
//!
//! A candidate only becomes [`ServerState::Verified`] from a
//! [`ProbeState::Live`] result carrying a verified identity. Timeout, denial,
//! unavailable tooling and unverified identity are unknown, never absent; a
//! previously verified server becomes `Unavailable` and can only be `Retired`
//! by confirmed absence plus process-exit evidence. Unscanned candidates (a
//! budget or candidate limit) leave their records untouched and mark the pass
//! `Partial`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use nession_tmux::discover::{
    self, CandidateOrigin, DiscoveryBounds, ProbeResult, ProbeState, ServerInstanceId,
    SocketCandidate, VerifiedServer,
};
use serde::Serialize;

use crate::config::{TmuxDiscoveryAdmission, TmuxDiscoveryConfig};

/// Maximum number of server records kept in memory.
const MAX_RECORDS: usize = 256;

/// Maximum backoff for a repeatedly partial scan.
const MAX_BACKOFF: Duration = Duration::from_secs(60);

/// Where a server sits in the ownership/admission model.
///
/// Only the configured primary endpoint is managed by this Agent. Everything
/// else is external until an operator enrolls it; discovery never infers
/// ownership from a name, a path or a Session title.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ServerClass {
    /// The Agent's configured creation target. This is an **address role**,
    /// not proof that Nession created the process; ownership-only permissions
    /// must require positive evidence in a later slice.
    ConfiguredPrimary,
    /// A same-UID server found through discovery.
    DiscoveredExternal,
    /// Reserved for a future explicit claim by another Agent.
    ClaimedByOtherAgent,
    /// A mandatory-excluded test-run server.
    ExcludedTest,
    /// Something answered but identity is not proven.
    Unverified,
}

/// The lifecycle state of one server record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ServerState {
    /// Known address, not yet probed.
    Candidate,
    /// Identity verified; diagnostics only (not admitted).
    Verified,
    /// Admitted by policy; routable in a later slice.
    Admitted,
    /// The primary endpoint, owned and managed by this Agent.
    Available,
    /// Previously verified; current evidence is unknown or the socket vanished
    /// while the process still exists.
    Unavailable,
    /// Confirmed absent and the exact process instance is gone.
    Retired,
}

/// Why a pass could not be complete.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CoverageReason {
    /// More candidates existed than `max_candidates`.
    CandidateLimit,
    /// The pass deadline expired with candidates left.
    ScanBudget,
    /// A candidate did not answer within the probe deadline.
    ProbeTimeout,
    /// The OS refused access to a candidate or its process.
    ProbeDenied,
    /// The host could not answer (tooling/process table).
    ProbeUnavailable,
    /// The platform cannot supply the required evidence.
    ProbeUnsupported,
    /// Something answered but identity was not proven.
    ProbeUnverified,
    /// A standard socket directory could not be read.
    DirectoryUnreadable,
}

impl CoverageReason {
    fn for_state(state: ProbeState) -> Option<Self> {
        match state {
            ProbeState::Live | ProbeState::NotListening | ProbeState::Rejected => None,
            ProbeState::Timeout => Some(Self::ProbeTimeout),
            ProbeState::Denied => Some(Self::ProbeDenied),
            ProbeState::Unavailable => Some(Self::ProbeUnavailable),
            ProbeState::Unsupported => Some(Self::ProbeUnsupported),
            ProbeState::Unverified => Some(Self::ProbeUnverified),
        }
    }
}

/// A discovery pass is complete or explicitly partial.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case", tag = "coverage")]
pub enum Coverage {
    /// Every candidate was resolved within the bounds.
    Complete,
    /// Some candidates were not resolved; `reasons` is never empty.
    Partial { reasons: Vec<CoverageReason> },
}

impl Coverage {
    /// Whether the pass proved complete coverage.
    pub fn is_complete(&self) -> bool {
        matches!(self, Self::Complete)
    }
}

/// Why a candidate was excluded before any probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExclusionReason {
    /// A canonical test-run path (#4597); mandatory and not configurable.
    TestRun,
    /// An operator-configured `exclude_socket_paths` entry.
    Configured,
}

/// A candidate excluded before any tmux call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ExcludedCandidate {
    /// The canonical address.
    pub path: PathBuf,
    /// Why it was excluded.
    pub reason: ExclusionReason,
}

/// The Agent's discovery policy. Constructed from [`TmuxDiscoveryConfig`] for
/// production; tests inject an isolated candidate set and namespace.
#[derive(Debug, Clone)]
pub struct DiscoveryPolicy {
    /// Scan bounds handed to the SDK probe.
    pub bounds: DiscoveryBounds,
    /// Interval between discovery passes.
    pub scan_interval: Duration,
    /// Interval between per-server inventory reads once admitted.
    pub inventory_interval: Duration,
    /// Global deadline for one admitted-external inventory pass (#4832).
    pub inventory_budget: Duration,
    /// The configured primary creation target, when one is configured.
    pub primary_socket: Option<PathBuf>,
    /// Additional absolute candidate paths.
    pub extra_socket_paths: Vec<PathBuf>,
    /// Additional absolute addresses or directories to exclude.
    pub exclude_socket_paths: Vec<PathBuf>,
    /// Standard same-UID tmux socket directories to enumerate.
    pub standard_socket_dirs: Vec<PathBuf>,
    /// Whether external servers may be admitted.
    pub admission: TmuxDiscoveryAdmission,
    /// Sockets explicitly enrolled under `admission = "allowlist"`.
    pub allow_socket_paths: Vec<PathBuf>,
    /// Test-only injectable namespace. Candidates inside it are this run's own
    /// fixture even if their path matches a canonical test-run name; the
    /// production composition never sets it. It does not bypass an explicit
    /// `exclude_socket_paths` entry or the primary ownership rules.
    pub fixture_namespace: Option<PathBuf>,
}

impl DiscoveryPolicy {
    /// Build the production policy from configuration and the resolved primary.
    ///
    /// Standard directories are the watched same-UID tmux directories under
    /// `/tmp`, `$TMPDIR` and `$TMUX_TMPDIR` (the last two as hints, never as
    /// `-S` addressing).
    pub fn from_config(config: &TmuxDiscoveryConfig, primary_socket: Option<PathBuf>) -> Self {
        // SAFETY: `geteuid` has no preconditions and touches no memory.
        let uid = unsafe { libc::geteuid() };
        let standard_socket_dirs = if config.scan_standard_directories {
            nession_common::test_runtime::temp_roots()
                .into_iter()
                .map(|root| root.join(format!("tmux-{uid}")))
                .collect()
        } else {
            Vec::new()
        };
        Self {
            bounds: DiscoveryBounds {
                max_candidates: config.max_candidates,
                max_concurrent_probes: config.max_concurrent_probes,
                probe_timeout: Duration::from_millis(config.probe_timeout_ms),
                scan_budget: Duration::from_millis(config.scan_budget_ms),
            },
            scan_interval: Duration::from_secs(config.scan_interval_secs),
            inventory_interval: Duration::from_secs(config.inventory_interval_secs),
            inventory_budget: Duration::from_millis(
                config.inventory_budget_ms.unwrap_or(config.scan_budget_ms),
            ),
            primary_socket,
            extra_socket_paths: config
                .extra_socket_paths
                .iter()
                .map(|path| PathBuf::from(path.trim()))
                .collect(),
            exclude_socket_paths: config
                .exclude_socket_paths
                .iter()
                .map(|path| PathBuf::from(path.trim()))
                .collect(),
            standard_socket_dirs,
            admission: config.admission,
            allow_socket_paths: config
                .allow_socket_paths
                .iter()
                .map(|path| PathBuf::from(path.trim()))
                .collect(),
            fixture_namespace: None,
        }
    }

    /// Inject the isolated fixture namespace used by tests.
    ///
    /// Not reachable from TOML or the environment: the production composition
    /// calls [`Self::from_config`], which leaves it unset.
    pub fn with_fixture_namespace(mut self, namespace: impl Into<PathBuf>) -> Self {
        // The isolated-fixture seam is inert outside a verified Test Runtime:
        // a product process has no capability, so it cannot be used to lift the
        // mandatory exclusion in production. The path must be a bounded
        // absolute namespace, never `/`.
        let namespace = namespace.into();
        let has_test_context = nession_common::test_runtime::installed()
            .ok()
            .flatten()
            .is_some();
        if has_test_context && namespace.is_absolute() && namespace.parent().is_some() {
            self.fixture_namespace = Some(namespace);
        }
        self
    }

    /// A policy over an explicit candidate set with no standard directories.
    ///
    /// This is the test/diagnostic composition: it never discovers a host
    /// resource the caller did not name.
    pub fn explicit(
        primary_socket: Option<PathBuf>,
        extra_socket_paths: Vec<PathBuf>,
        admission: TmuxDiscoveryAdmission,
        allow_socket_paths: Vec<PathBuf>,
    ) -> Self {
        Self {
            bounds: DiscoveryBounds::default(),
            scan_interval: Duration::from_secs(15),
            inventory_interval: Duration::from_secs(2),
            inventory_budget: Duration::from_secs(10),
            primary_socket,
            extra_socket_paths,
            exclude_socket_paths: Vec::new(),
            standard_socket_dirs: Vec::new(),
            admission,
            allow_socket_paths,
            fixture_namespace: None,
        }
    }

    /// Validate the policy before a registry exists.
    pub fn validate(&self) -> Result<(), String> {
        self.bounds.validate()?;
        if self.scan_interval.is_zero() || self.scan_interval > Duration::from_secs(3600) {
            return Err("scan_interval must be between 1s and 1h".to_string());
        }
        if self.inventory_interval.is_zero() || self.inventory_interval > Duration::from_secs(3600)
        {
            return Err("inventory_interval must be between 1s and 1h".to_string());
        }
        if self.inventory_budget < Duration::from_millis(100)
            || self.inventory_budget > Duration::from_secs(300)
        {
            return Err("inventory_budget must be between 100ms and 300s".to_string());
        }
        if self.bounds.probe_timeout > self.inventory_budget {
            return Err("probe_timeout must not exceed inventory_budget".to_string());
        }
        // SAFETY: `geteuid` has no preconditions and touches no memory.
        let uid = unsafe { libc::geteuid() };
        let standard_dir_names: Vec<String> = self
            .standard_socket_dirs
            .iter()
            .map(|dir| {
                dir.file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or_default()
                    .to_string()
            })
            .collect();
        if standard_dir_names
            .iter()
            .any(|name| !name.is_empty() && name != &format!("tmux-{uid}"))
        {
            return Err(format!(
                "standard_socket_dirs may only name tmux-{uid} directories"
            ));
        }
        for (key, paths) in [
            (
                "primary_socket",
                self.primary_socket.iter().collect::<Vec<_>>(),
            ),
            (
                "extra_socket_paths",
                self.extra_socket_paths.iter().collect::<Vec<_>>(),
            ),
            (
                "exclude_socket_paths",
                self.exclude_socket_paths.iter().collect::<Vec<_>>(),
            ),
            (
                "allow_socket_paths",
                self.allow_socket_paths.iter().collect::<Vec<_>>(),
            ),
        ] {
            for path in paths {
                if !path.is_absolute() {
                    return Err(format!("{key} must be absolute: {}", path.display()));
                }
                if path
                    .components()
                    .any(|component| matches!(component, std::path::Component::ParentDir))
                {
                    return Err(format!("{key} must not contain '..': {}", path.display()));
                }
            }
        }
        if self.admission == TmuxDiscoveryAdmission::Allowlist && self.allow_socket_paths.is_empty()
        {
            return Err("allowlist admission requires allow_socket_paths".to_string());
        }
        Ok(())
    }

    fn primary_address(&self) -> Option<PathBuf> {
        self.primary_socket.as_deref().map(canonical_address)
    }

    /// Whether an address is still enrolled by the current admission policy.
    ///
    /// Used for a row persisted by a previous Agent process whose server
    /// record no longer exists: the address still being on the allowlist is
    /// what distinguishes "temporarily unobservable" from "unenrolled".
    pub fn is_enrolled_address(&self, address: &Path) -> bool {
        self.is_allowed(&canonical_address(address))
    }

    fn is_allowed(&self, address: &Path) -> bool {
        self.admission == TmuxDiscoveryAdmission::Allowlist
            && self
                .allow_socket_paths
                .iter()
                .any(|allowed| path_matches_or_contains(&canonical_address(allowed), address))
    }

    /// Why `path` must not be probed or operated on, if it must not.
    ///
    /// One predicate decides both admission and every later admitted-external
    /// operation: configured exclusions and the mandatory Test Runtime fence
    /// apply, while the test-only fixture namespace keeps its own sockets
    /// eligible. Operations must not re-implement this rule and drift from the
    /// decision that admitted the record (#4601).
    pub fn exclusion_reason(&self, path: &Path) -> Option<ExclusionReason> {
        let address = canonical_address(path);
        if self
            .exclude_socket_paths
            .iter()
            .any(|excluded| path_matches_or_contains(&canonical_address(excluded), &address))
        {
            return Some(ExclusionReason::Configured);
        }
        if self
            .fixture_namespace
            .as_deref()
            .is_some_and(|namespace| address.starts_with(canonical_address(namespace)))
        {
            return None;
        }
        if nession_common::test_runtime::is_reserved_test_path(&address) {
            return Some(ExclusionReason::TestRun);
        }
        None
    }
}

/// Canonical address for comparison. Missing paths resolve their existing
/// parent, so `/tmp/x` and `/private/tmp/x` compare equal before either exists.
fn canonical_address(path: &Path) -> PathBuf {
    if let Ok(canonical) = path.canonicalize() {
        return canonical;
    }
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
        if let Ok(canonical_parent) = parent.canonicalize() {
            return canonical_parent.join(name);
        }
    }
    path.to_path_buf()
}

fn path_matches_or_contains(configured: &Path, address: &Path) -> bool {
    address == configured || address.starts_with(configured)
}

/// One live server record.
#[derive(Debug, Clone)]
pub struct ServerRecord {
    /// Opaque verified instance identity.
    pub instance_id: ServerInstanceId,
    /// Ownership/admission class.
    pub class: ServerClass,
    /// Current lifecycle state.
    pub state: ServerState,
    /// Verified server process id.
    pub pid: u32,
    /// Verified process UID.
    pub uid: u32,
    /// Opaque process start token.
    pub process_start: String,
    /// Boot token the start is interpreted against.
    pub boot_token: String,
    /// PID namespace identity, when exposed.
    pub pid_namespace: Option<String>,
    /// tmux version, bounded.
    pub tmux_version: Option<String>,
    /// Verified executable path.
    pub executable: PathBuf,
    /// Every address this instance has been verified at.
    pub socket_aliases: BTreeSet<PathBuf>,
    /// Preferred display address (the primary when it is one of the aliases).
    pub preferred_socket: PathBuf,
    /// First observation (epoch millis).
    pub first_seen_ms: u64,
    /// Last verified observation (epoch millis).
    pub last_seen_ms: u64,
    /// Last state reason, bounded.
    pub reason: Option<String>,
}

impl ServerRecord {
    /// A bounded diagnostic row. Callers decide whether paths may be shown.
    pub fn diagnostic(&self) -> ServerDiagnostic {
        ServerDiagnostic {
            instance_id: self.instance_id.to_string(),
            class: self.class,
            state: self.state,
            pid: self.pid,
            uid: self.uid,
            tmux_version: self.tmux_version.clone(),
            executable: self.executable.clone(),
            socket_aliases: self.socket_aliases.iter().cloned().collect(),
            preferred_socket: self.preferred_socket.clone(),
            first_seen_ms: self.first_seen_ms,
            last_seen_ms: self.last_seen_ms,
            reason: self.reason.clone(),
        }
    }
}

/// Sanitized-by-construction diagnostic projection of one server.
#[derive(Debug, Clone, Serialize)]
pub struct ServerDiagnostic {
    /// Opaque instance id.
    pub instance_id: String,
    /// Ownership/admission class.
    pub class: ServerClass,
    /// Lifecycle state.
    pub state: ServerState,
    /// Server PID.
    pub pid: u32,
    /// Server UID.
    pub uid: u32,
    /// tmux version.
    pub tmux_version: Option<String>,
    /// Verified executable path.
    pub executable: PathBuf,
    /// Verified addresses.
    pub socket_aliases: Vec<PathBuf>,
    /// Preferred address.
    pub preferred_socket: PathBuf,
    /// First observation.
    pub first_seen_ms: u64,
    /// Last verified observation.
    pub last_seen_ms: u64,
    /// Last state reason.
    pub reason: Option<String>,
}

/// Monotonic counters; no paths, session names or environment.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct DiscoveryMetrics {
    /// Completed passes.
    pub scans: u64,
    /// Last pass duration.
    pub last_scan_duration_ms: u64,
    /// Longest observed pass duration.
    pub max_scan_duration_ms: u64,
    /// Candidates considered across passes.
    pub candidates_seen: u64,
    /// Probes run across passes.
    pub probes: u64,
    /// Probes that timed out.
    pub probe_timeouts: u64,
    /// Probes denied by the OS.
    pub probe_denied: u64,
    /// Probes the host could not answer.
    pub probe_unavailable: u64,
    /// Probes whose identity could not be verified.
    pub probe_unverified: u64,
    /// Candidates excluded before probing.
    pub excluded_candidates: u64,
    /// Alias paths folded into an already-known instance.
    pub aliases_deduplicated: u64,
    /// Passes with partial coverage.
    pub partial_scans: u64,
    /// Passes that exhausted their candidate or time budget.
    pub budget_exhausted_scans: u64,
    /// Verified server records at the last pass.
    pub verified_servers: usize,
    /// Unavailable server records at the last pass.
    pub unavailable_servers: usize,
    /// Records retired across passes.
    pub retired_servers: u64,
    /// Records currently known.
    pub known_servers: usize,
    /// Completed admitted-external inventory passes (#4832).
    #[serde(default)]
    pub inventory_passes: u64,
    /// Duration of the most recent admitted-external inventory pass.
    #[serde(default)]
    pub last_inventory_duration_ms: u64,
    /// Longest observed admitted-external inventory pass duration.
    #[serde(default)]
    pub max_inventory_duration_ms: u64,
    /// Admitted-external inventory passes that reached their global budget.
    #[serde(default)]
    pub inventory_budget_exhausted_passes: u64,
    /// Failed per-server inventory queries across passes.
    #[serde(default)]
    pub inventory_server_failures: u64,
    /// Admitted servers skipped because the pass budget was exhausted.
    #[serde(default)]
    pub inventory_skipped_servers: u64,
}

/// Summary of the most recent bounded admitted-external inventory pass (#4832).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InventoryPassSummary {
    /// Pass start (epoch millis).
    pub started_at_ms: u64,
    /// Pass duration.
    pub duration_ms: u64,
    /// Configured global ceiling for the pass.
    pub budget_ms: u64,
    /// Number of admitted external servers present at pass start.
    pub admitted_count: usize,
    /// Admitted servers enumerated successfully within the budget.
    pub enumerated_ok: usize,
    /// Admitted servers whose query failed or timed out.
    pub failed: usize,
    /// Admitted servers skipped because the global budget was already spent.
    pub skipped: usize,
    /// Whether the pass exhausted its global ceiling.
    pub budget_exhausted: bool,
}

/// Summary of the most recent pass.
#[derive(Debug, Clone, Serialize)]
pub struct ScanSummary {
    /// Pass start (epoch millis).
    pub started_at_ms: u64,
    /// Pass duration.
    pub duration_ms: u64,
    /// Coverage.
    pub coverage: Coverage,
    /// Candidates considered.
    pub candidate_count: usize,
    /// Candidates probed.
    pub probed: usize,
    /// Candidates left unprobed because a budget was reached.
    pub unprobed: usize,
    /// Candidates excluded before probing.
    pub excluded: Vec<ExcludedCandidate>,
    /// Aliases folded into a known instance.
    pub aliases_deduplicated: usize,
    /// Instances retired by this pass.
    pub retired: Vec<String>,
    /// Whether the candidate or time budget cut the pass short.
    pub budget_exhausted: bool,
}

/// Authorized local diagnostic snapshot.
#[derive(Debug, Clone, Serialize)]
pub struct DiscoverySnapshot {
    /// Snapshot time (epoch millis).
    pub generated_at_ms: u64,
    /// The configured primary endpoint, live or not. A missing primary is an
    /// idle reservation, not an absent server.
    pub primary_socket: Option<PathBuf>,
    /// Admission policy in effect.
    pub admission: TmuxDiscoveryAdmission,
    /// Most recent pass, when one has run.
    pub last_scan: Option<ScanSummary>,
    /// Most recent admitted-external inventory pass (#4832), when one has run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_inventory: Option<InventoryPassSummary>,
    /// Monotonic metrics.
    pub metrics: DiscoveryMetrics,
    /// Known server records.
    pub servers: Vec<ServerDiagnostic>,
}

impl DiscoverySnapshot {
    /// Render the diagnostic inventory as JSON.
    pub fn to_json(&self) -> serde_json::Result<String> {
        serde_json::to_string(self)
    }
}

/// What [`TmuxServerRegistry::scan`] produced.
#[derive(Debug, Clone)]
pub struct ScanReport {
    /// The pass summary.
    pub summary: ScanSummary,
    /// Raw probe results, for tests and focused diagnostics.
    pub results: Vec<ProbeResult>,
}

/// The probe seam: the production backend is the SDK's read-only probe.
pub(crate) trait ProbeBackend: Send + Sync {
    fn probe<'a>(
        &'a self,
        candidate: &'a SocketCandidate,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ProbeResult> + Send + 'a>>;
}

struct SdkProbe {
    bounds: DiscoveryBounds,
}

impl ProbeBackend for SdkProbe {
    fn probe<'a>(
        &'a self,
        candidate: &'a SocketCandidate,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ProbeResult> + Send + 'a>> {
        Box::pin(discover::probe(candidate, &self.bounds))
    }
}

/// The Agent's authoritative read-only server registry.
pub struct TmuxServerRegistry {
    policy: DiscoveryPolicy,
    backend: Arc<dyn ProbeBackend>,
    records: Mutex<BTreeMap<ServerInstanceId, ServerRecord>>,
    last_scan: Mutex<Option<ScanSummary>>,
    last_inventory: Mutex<Option<InventoryPassSummary>>,
    metrics: Mutex<DiscoveryMetrics>,
    scan_index: Mutex<u64>,
    consecutive_partial: Mutex<u32>,
    snapshot_path: Mutex<Option<PathBuf>>,
}

impl std::fmt::Debug for TmuxServerRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TmuxServerRegistry")
            .field("policy", &self.policy)
            .finish_non_exhaustive()
    }
}

impl TmuxServerRegistry {
    /// Build the production registry over the SDK probe.
    pub fn new(policy: DiscoveryPolicy) -> anyhow::Result<Self> {
        policy.validate().map_err(anyhow::Error::msg)?;
        let backend = Arc::new(SdkProbe {
            bounds: policy.bounds.clone(),
        });
        Ok(Self::with_backend(policy, backend))
    }

    pub(crate) fn with_backend(policy: DiscoveryPolicy, backend: Arc<dyn ProbeBackend>) -> Self {
        Self {
            policy,
            backend,
            records: Mutex::new(BTreeMap::new()),
            last_scan: Mutex::new(None),
            last_inventory: Mutex::new(None),
            metrics: Mutex::new(DiscoveryMetrics::default()),
            scan_index: Mutex::new(0),
            consecutive_partial: Mutex::new(0),
            snapshot_path: Mutex::new(None),
        }
    }

    /// Configure the optional diagnostic snapshot path updated after scan and
    /// admitted-external inventory passes (#4832).
    pub fn set_snapshot_path(&self, path: PathBuf) {
        *self
            .snapshot_path
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(path);
    }

    /// Record one bounded admitted-external inventory pass and persist the
    /// diagnostic snapshot when a snapshot path is configured.
    pub fn record_inventory_pass(&self, summary: InventoryPassSummary) {
        {
            let mut metrics = self
                .metrics
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            metrics.inventory_passes += 1;
            metrics.last_inventory_duration_ms = summary.duration_ms;
            metrics.max_inventory_duration_ms =
                metrics.max_inventory_duration_ms.max(summary.duration_ms);
            if summary.budget_exhausted {
                metrics.inventory_budget_exhausted_passes += 1;
            }
            metrics.inventory_server_failures += summary.failed as u64;
            metrics.inventory_skipped_servers += summary.skipped as u64;
        }
        *self
            .last_inventory
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(summary);
        let path = self
            .snapshot_path
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(path) = path {
            if let Err(error) = self.write_snapshot(&path) {
                tracing::debug!("could not publish the tmux discovery snapshot: {error}");
            }
        }
    }

    /// The policy in effect.
    pub fn policy(&self) -> &DiscoveryPolicy {
        &self.policy
    }

    /// Run one bounded, read-only discovery pass.
    pub async fn scan(&self) -> ScanReport {
        let started = Instant::now();
        let started_at_ms = now_ms();
        let mut reasons = BTreeSet::new();
        let mut excluded = Vec::new();
        let mut candidates = Vec::new();
        let mut seen = BTreeSet::new();
        let mut budget_exhausted = false;
        let mut unprobed = 0usize;

        let rotation = {
            let mut index = self
                .scan_index
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let value = *index;
            *index = index.wrapping_add(1);
            value
        };

        // 1. Configured primary, additional paths, then previously observed
        // addresses (so disappearance is re-probed), then standard directories.
        let mut ordered: Vec<(PathBuf, CandidateOrigin)> = Vec::new();
        if let Some(primary) = &self.policy.primary_socket {
            ordered.push((primary.clone(), CandidateOrigin::ConfiguredPrimary));
        }
        for path in &self.policy.extra_socket_paths {
            ordered.push((path.clone(), CandidateOrigin::ConfiguredExtra));
        }
        {
            let records = self
                .records
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for record in records.values() {
                for alias in &record.socket_aliases {
                    ordered.push((alias.clone(), CandidateOrigin::Explicit));
                }
            }
        }
        let mut standard = Vec::new();
        for dir in &self.policy.standard_socket_dirs {
            match discover::enumerate_socket_directory(
                dir,
                self.policy.bounds.max_candidates.saturating_mul(4),
            ) {
                Ok(sockets) => standard.extend(sockets),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => {
                    reasons.insert(CoverageReason::DirectoryUnreadable);
                }
            }
        }
        standard.sort();
        if !standard.is_empty() {
            let offset = usize::try_from(rotation)
                .unwrap_or(0)
                .checked_rem(standard.len())
                .unwrap_or(0);
            standard.rotate_left(offset);
            for path in standard {
                ordered.push((path, CandidateOrigin::StandardSocketDirectory));
            }
        }

        for (path, origin) in ordered {
            let address = canonical_address(&path);
            if !seen.insert(address.clone()) {
                continue;
            }
            if let Some(reason) = self.policy.exclusion_reason(&address) {
                excluded.push(ExcludedCandidate {
                    path: address,
                    reason,
                });
                continue;
            }
            candidates.push(SocketCandidate::new(address, origin));
        }
        if candidates.len() > self.policy.bounds.max_candidates {
            let dropped = candidates.len() - self.policy.bounds.max_candidates;
            candidates.truncate(self.policy.bounds.max_candidates);
            unprobed += dropped;
            budget_exhausted = true;
            reasons.insert(CoverageReason::CandidateLimit);
        }

        // 2. Probe in bounded batches. A batch that overruns the pass deadline
        // is cancelled; its candidates are not treated as absent.
        let mut results: Vec<ProbeResult> = Vec::new();
        for (batch_index, batch) in candidates
            .chunks(self.policy.bounds.max_concurrent_probes)
            .enumerate()
        {
            let elapsed = started.elapsed();
            if elapsed >= self.policy.bounds.scan_budget {
                unprobed += candidates
                    .len()
                    .saturating_sub(batch_index * self.policy.bounds.max_concurrent_probes);
                budget_exhausted = true;
                reasons.insert(CoverageReason::ScanBudget);
                break;
            }
            let remaining = self.policy.bounds.scan_budget.saturating_sub(elapsed);
            let mut set = tokio::task::JoinSet::new();
            for candidate in batch {
                let backend = Arc::clone(&self.backend);
                let candidate = candidate.clone();
                set.spawn(async move { backend.probe(&candidate).await });
            }
            let drain = async {
                let mut collected = Vec::new();
                while let Some(joined) = set.join_next().await {
                    match joined {
                        Ok(result) => collected.push(result),
                        Err(_) => {
                            reasons.insert(CoverageReason::ProbeUnavailable);
                        }
                    }
                }
                collected
            };
            match tokio::time::timeout(remaining, drain).await {
                Ok(collected) => results.extend(collected),
                Err(_) => {
                    set.abort_all();
                    while set.join_next().await.is_some() {}
                    unprobed += candidates.len().saturating_sub(results.len());
                    budget_exhausted = true;
                    reasons.insert(CoverageReason::ScanBudget);
                    break;
                }
            }
        }

        // 3. Group verified servers by instance id (alias dedup).
        let mut groups: BTreeMap<ServerInstanceId, Vec<VerifiedServer>> = BTreeMap::new();
        for result in &results {
            if let Some(server) = &result.server {
                groups
                    .entry(server.instance_id.clone())
                    .or_default()
                    .push(server.clone());
            }
            if let Some(reason) = CoverageReason::for_state(result.state) {
                reasons.insert(reason);
            }
        }

        let mut retired = Vec::new();
        let mut aliases_deduplicated = 0usize;
        let mut newly_retired = 0u64;
        {
            let mut records = self
                .records
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let observation_ms = now_ms();

            for (instance_id, servers) in &groups {
                let mut aliases: BTreeSet<PathBuf> = BTreeSet::new();
                for server in servers {
                    aliases.insert(canonical_address(&server.canonical_socket));
                }
                aliases_deduplicated += aliases.len().saturating_sub(1);
                let primary = self.policy.primary_address();
                let is_primary = primary
                    .as_ref()
                    .is_some_and(|primary| aliases.contains(primary));
                let class = if is_primary {
                    ServerClass::ConfiguredPrimary
                } else {
                    ServerClass::DiscoveredExternal
                };
                let admitted =
                    !is_primary && aliases.iter().any(|alias| self.policy.is_allowed(alias));
                let state = if is_primary {
                    ServerState::Available
                } else if admitted {
                    ServerState::Admitted
                } else {
                    ServerState::Verified
                };
                let preferred = primary
                    .filter(|primary| aliases.contains(primary))
                    .or_else(|| aliases.iter().next().cloned())
                    .unwrap_or_else(|| PathBuf::from("/"));
                let Some(first_server) = servers.first() else {
                    continue;
                };
                let entry = records.entry(instance_id.clone());
                match entry {
                    std::collections::btree_map::Entry::Occupied(mut occupied) => {
                        let record = occupied.get_mut();
                        record.class = class;
                        record.state = state;
                        record.pid = first_server.pid;
                        record.uid = first_server.uid;
                        record.process_start = first_server.process_start.clone();
                        record.boot_token = first_server.boot_token.clone();
                        record.pid_namespace = first_server.pid_namespace.clone();
                        record.tmux_version = first_server.tmux_version.clone();
                        record.executable = first_server.executable.clone();
                        record.socket_aliases = aliases;
                        record.preferred_socket = preferred;
                        record.last_seen_ms = observation_ms;
                        record.reason = None;
                    }
                    std::collections::btree_map::Entry::Vacant(vacant) => {
                        vacant.insert(ServerRecord {
                            instance_id: instance_id.clone(),
                            class,
                            state,
                            pid: first_server.pid,
                            uid: first_server.uid,
                            process_start: first_server.process_start.clone(),
                            boot_token: first_server.boot_token.clone(),
                            pid_namespace: first_server.pid_namespace.clone(),
                            tmux_version: first_server.tmux_version.clone(),
                            executable: first_server.executable.clone(),
                            socket_aliases: aliases,
                            preferred_socket: preferred,
                            first_seen_ms: observation_ms,
                            last_seen_ms: observation_ms,
                            reason: None,
                        });
                    }
                }
            }

            // 4. Update records that were probed but did not verify. Only
            // confirmed absence plus process-exit evidence may retire; anything
            // else is unavailable and retains its identity for a later pass.
            // Key by the addressed candidate as well as the canonical path: a
            // missing/uninspectable candidate has no `canonical_path`, and
            // dropping it would leave a previously verified record permanently
            // stale while the pass still reports Complete.
            let mut probed_by_address: HashMap<PathBuf, &ProbeResult> = HashMap::new();
            for result in &results {
                probed_by_address.insert(result.candidate.path.clone(), result);
                if let Some(canonical) = &result.canonical_path {
                    probed_by_address.insert(canonical.clone(), result);
                }
            }
            let mut ids_by_address: HashMap<PathBuf, BTreeSet<ServerInstanceId>> = HashMap::new();
            for record in records.values() {
                for alias in &record.socket_aliases {
                    ids_by_address
                        .entry(alias.clone())
                        .or_default()
                        .insert(record.instance_id.clone());
                }
            }

            for record in records.values_mut() {
                if groups.contains_key(&record.instance_id) || record.state == ServerState::Retired
                {
                    continue;
                }
                // A different live instance at one of this record's addresses
                // replaced it.
                let replaced = record.socket_aliases.iter().any(|alias| {
                    ids_by_address
                        .get(alias)
                        .is_some_and(|ids| ids.iter().any(|id| id != &record.instance_id))
                });
                let result = record
                    .socket_aliases
                    .iter()
                    .find_map(|alias| probed_by_address.get(alias));
                let Some(result) = result else {
                    if replaced {
                        record.state = ServerState::Unavailable;
                        record.reason = Some("address-rebound".to_string());
                    }
                    continue;
                };
                match result.state {
                    ProbeState::NotListening => match record_process_state(record) {
                        RecordProcess::Gone => {
                            record.state = ServerState::Retired;
                            record.reason = Some("process-exited".to_string());
                            retired.push(record.instance_id.to_string());
                            newly_retired += 1;
                        }
                        RecordProcess::Alive => {
                            record.state = ServerState::Unavailable;
                            record.reason = Some("socket-lost-process-alive".to_string());
                        }
                        RecordProcess::Unknown => {
                            record.state = ServerState::Unavailable;
                            record.reason = Some("socket-lost-process-unobservable".to_string());
                        }
                    },
                    ProbeState::Live => {
                        // A different live instance now owns the address. The
                        // old instance is retired only when its own process is
                        // provably gone; otherwise it stays unavailable.
                        let alive = record_process_state(record) == RecordProcess::Alive;
                        if replaced && !alive {
                            record.state = ServerState::Retired;
                            record.reason = Some("process-replaced".to_string());
                            retired.push(record.instance_id.to_string());
                            newly_retired += 1;
                        } else {
                            record.state = ServerState::Unavailable;
                            record.reason = Some("identity-changed".to_string());
                        }
                    }
                    ProbeState::Rejected => {
                        record.state = ServerState::Unavailable;
                        record.reason = Some("address-rejected".to_string());
                    }
                    _ => {
                        record.state = ServerState::Unavailable;
                        record.reason = Some(
                            result
                                .reason
                                .clone()
                                .unwrap_or_else(|| "identity-unverified".to_string()),
                        );
                    }
                }
            }

            prune_records(&mut records);
            let known_counts = count_by_state(&records);
            let mut metrics = self
                .metrics
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            metrics.scans += 1;
            metrics.last_scan_duration_ms =
                u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            metrics.max_scan_duration_ms = metrics
                .max_scan_duration_ms
                .max(metrics.last_scan_duration_ms);
            metrics.candidates_seen += u64::try_from(candidates.len()).unwrap_or(u64::MAX);
            metrics.probes += u64::try_from(results.len()).unwrap_or(u64::MAX);
            metrics.excluded_candidates += u64::try_from(excluded.len()).unwrap_or(u64::MAX);
            metrics.aliases_deduplicated += u64::try_from(aliases_deduplicated).unwrap_or(u64::MAX);
            metrics.retired_servers += newly_retired;
            metrics.verified_servers = known_counts.0;
            metrics.unavailable_servers = known_counts.1;
            metrics.known_servers = known_counts.2;
            for result in &results {
                match result.state {
                    ProbeState::Timeout => metrics.probe_timeouts += 1,
                    ProbeState::Denied => metrics.probe_denied += 1,
                    ProbeState::Unavailable | ProbeState::Unsupported => {
                        metrics.probe_unavailable += 1;
                    }
                    ProbeState::Unverified => metrics.probe_unverified += 1,
                    _ => {}
                }
            }
            if budget_exhausted {
                metrics.budget_exhausted_scans += 1;
            }
        }

        if unprobed > 0 && !reasons.contains(&CoverageReason::ScanBudget) {
            reasons.insert(CoverageReason::ScanBudget);
        }
        let coverage = if reasons.is_empty() {
            Coverage::Complete
        } else {
            Coverage::Partial {
                reasons: reasons.iter().copied().collect(),
            }
        };
        {
            let mut metrics = self
                .metrics
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if coverage.is_complete() {
                let mut partial = self
                    .consecutive_partial
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                *partial = 0;
            } else {
                metrics.partial_scans += 1;
                let mut partial = self
                    .consecutive_partial
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                *partial = partial.saturating_add(1);
            }
        }

        let summary = ScanSummary {
            started_at_ms,
            duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            coverage,
            candidate_count: candidates.len(),
            probed: results.len(),
            unprobed,
            excluded,
            aliases_deduplicated,
            retired,
            budget_exhausted,
        };
        *self
            .last_scan
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(summary.clone());
        ScanReport { summary, results }
    }

    /// Delay before the next pass: the configured interval, doubled for each
    /// consecutive partial pass and capped at [`MAX_BACKOFF`].
    pub fn next_scan_delay(&self) -> Duration {
        let partial = *self
            .consecutive_partial
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let factor = 1u32.checked_shl(partial.min(8)).unwrap_or(u32::MAX);
        let base = self.policy.scan_interval;
        base.max((base * factor).min(MAX_BACKOFF))
    }

    /// Write the authorized local diagnostic inventory atomically, owner-only.
    ///
    /// This is the Agent-local diagnostic surface: the file is created 0600
    /// under the Agent's private runtime directory, carries no credential and
    /// is never served to an unauthenticated client. A failed write is the
    /// caller's to log; it does not affect discovery state.
    pub fn write_snapshot(&self, path: &Path) -> std::io::Result<()> {
        let body = serde_json::to_vec_pretty(&self.snapshot())
            .map_err(|error| std::io::Error::other(error.to_string()))?;
        let parent = path.parent().ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "discovery snapshot path has no parent directory",
            )
        })?;
        std::fs::create_dir_all(parent)?;
        let temp = path.with_extension(format!("tmp.{}", std::process::id()));
        std::fs::write(&temp, body)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(0o600))?;
        }
        std::fs::rename(&temp, path)
    }

    /// The current diagnostic inventory.
    pub fn snapshot(&self) -> DiscoverySnapshot {
        let records = self
            .records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let metrics = self
            .metrics
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let last_scan = self
            .last_scan
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let last_inventory = self
            .last_inventory
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        DiscoverySnapshot {
            generated_at_ms: now_ms(),
            primary_socket: self.policy.primary_socket.clone(),
            admission: self.policy.admission,
            last_scan: last_scan.clone(),
            last_inventory: last_inventory.clone(),
            metrics: metrics.clone(),
            servers: records.values().map(ServerRecord::diagnostic).collect(),
        }
    }

    /// Metrics only (no paths; safe for bounded labels).
    pub fn metrics(&self) -> DiscoveryMetrics {
        self.metrics
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Seed a record without a probe. Test-only: production records only come
    /// from a verified [`ProbeState::Live`] result.
    #[cfg(test)]
    pub(crate) fn seed_record(&self, record: ServerRecord) {
        self.records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(record.instance_id.clone(), record);
    }

    /// Known records, for tests and focused diagnostics.
    pub fn records(&self) -> Vec<ServerRecord> {
        self.records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .cloned()
            .collect()
    }

    /// One record by its verified opaque instance id.
    ///
    /// The returned record is a snapshot: an operation must still re-verify
    /// the live server identity before mutating anything.
    pub fn record_by_instance_id(&self, instance_id: &str) -> Option<ServerRecord> {
        self.records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .find(|record| record.instance_id.as_str() == instance_id)
            .cloned()
    }

    /// External servers this Agent's policy has explicitly admitted.
    ///
    /// Admission is the policy's decision, not discovery's: a verified but
    /// unlisted server stays diagnostic-only and is never returned here.
    pub fn admitted_external_servers(&self) -> Vec<ServerRecord> {
        self.records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .filter(|record| {
                record.class == ServerClass::DiscoveredExternal
                    && record.state == ServerState::Admitted
            })
            .cloned()
            .collect()
    }

    /// Every known external record, in any lifecycle state.
    ///
    /// A consumer distinguishes "not admitted" (no routing) from "not proven
    /// gone": an `Unavailable` record keeps its previously published rows.
    pub fn known_external_servers(&self) -> Vec<ServerRecord> {
        self.records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .filter(|record| record.class == ServerClass::DiscoveredExternal)
            .cloned()
            .collect()
    }
}

/// What the record's own process state means for retirement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecordProcess {
    Alive,
    Gone,
    Unknown,
}

/// Re-verify the full recorded identity, not just the start token.
///
/// A PID that exists with a different boot/namespace/uid/start token is a
/// reused PID: the recorded incarnation is gone.
fn record_process_state(record: &ServerRecord) -> RecordProcess {
    classify_record_process(discover::process_state(record.pid), record)
}

fn classify_record_process(state: discover::ProcessState, record: &ServerRecord) -> RecordProcess {
    match state {
        discover::ProcessState::Gone => RecordProcess::Gone,
        discover::ProcessState::Unknown => RecordProcess::Unknown,
        discover::ProcessState::Alive(identity) => {
            let same = identity.pid == record.pid
                && identity.uid == record.uid
                && identity.start_token == record.process_start
                && identity.boot_token == record.boot_token
                && identity.pid_namespace == record.pid_namespace;
            if same {
                RecordProcess::Alive
            } else {
                // A PID that now names a different process incarnation is
                // proof the recorded process is gone.
                RecordProcess::Gone
            }
        }
    }
}

fn count_by_state(records: &BTreeMap<ServerInstanceId, ServerRecord>) -> (usize, usize, usize) {
    let mut verified = 0;
    let mut unavailable = 0;
    for record in records.values() {
        match record.state {
            ServerState::Verified | ServerState::Admitted | ServerState::Available => {
                verified += 1;
            }
            ServerState::Unavailable => unavailable += 1,
            ServerState::Candidate | ServerState::Retired => {}
        }
    }
    (verified, unavailable, records.len())
}

/// Keep the map bounded: drop the oldest retired records first.
fn prune_records(records: &mut BTreeMap<ServerInstanceId, ServerRecord>) {
    if records.len() <= MAX_RECORDS {
        return;
    }
    // Evict the least authoritative records first: retired, then unavailable,
    // then the oldest live record (it will be rediscovered by the next pass).
    let mut victims: Vec<(u8, u64, ServerInstanceId)> = records
        .values()
        .map(|record| {
            let rank = match record.state {
                ServerState::Retired => 0,
                ServerState::Unavailable => 1,
                _ => 2,
            };
            (rank, record.last_seen_ms, record.instance_id.clone())
        })
        .collect();
    victims.sort();
    for (_, _, id) in victims {
        if records.len() <= MAX_RECORDS {
            break;
        }
        records.remove(&id);
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A probe backend that answers from a scripted map and records calls.
    struct ScriptedProbe {
        answers: Mutex<HashMap<PathBuf, ProbeResult>>,
        calls: AtomicUsize,
        default_timeout: bool,
    }

    impl ScriptedProbe {
        fn new(answers: Vec<ProbeResult>) -> Arc<Self> {
            Arc::new(Self {
                answers: Mutex::new(Self::index(answers)),
                calls: AtomicUsize::new(0),
                default_timeout: false,
            })
        }

        fn with_default_timeout(answers: Vec<ProbeResult>) -> Arc<Self> {
            Arc::new(Self {
                answers: Mutex::new(Self::index(answers)),
                calls: AtomicUsize::new(0),
                default_timeout: true,
            })
        }

        fn index(answers: Vec<ProbeResult>) -> HashMap<PathBuf, ProbeResult> {
            answers
                .into_iter()
                .map(|result| (result.candidate.path.clone(), result))
                .collect()
        }

        fn replace(&self, answers: Vec<ProbeResult>) {
            *self.answers.lock().unwrap() = Self::index(answers);
        }
    }

    impl ProbeBackend for ScriptedProbe {
        fn probe<'a>(
            &'a self,
            candidate: &'a SocketCandidate,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ProbeResult> + Send + 'a>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let answer = self
                .answers
                .lock()
                .unwrap()
                .get(&candidate.path)
                .cloned()
                .unwrap_or_else(|| {
                    let state = if self.default_timeout {
                        ProbeState::Timeout
                    } else {
                        ProbeState::NotListening
                    };
                    ProbeResult {
                        candidate: candidate.clone(),
                        canonical_path: Some(candidate.path.clone()),
                        state,
                        server: None,
                        reason: Some("scripted".to_string()),
                        elapsed: Duration::ZERO,
                    }
                });
            Box::pin(async move { answer })
        }
    }

    fn verified(path: &str, pid: u32, start: &str) -> ProbeResult {
        verified_on(path, pid, start, "test")
    }

    fn verified_on(path: &str, pid: u32, start: &str, platform: &str) -> ProbeResult {
        let canonical = canonical_address(Path::new(path));
        // SAFETY: `geteuid` has no preconditions and touches no memory.
        let uid = unsafe { libc::geteuid() };
        ProbeResult {
            candidate: SocketCandidate::new(canonical.clone(), CandidateOrigin::Explicit),
            canonical_path: Some(canonical.clone()),
            state: ProbeState::Live,
            server: Some(VerifiedServer {
                instance_id: ServerInstanceId::derive(platform, "test-boot", None, uid, pid, start),
                pid,
                uid,
                process_start: start.to_string(),
                boot_token: "test-boot".to_string(),
                pid_namespace: None,
                tmux_version: Some("3.6b".to_string()),
                executable: PathBuf::from("/usr/bin/tmux"),
                canonical_socket: canonical,
                reported_socket: PathBuf::from(path),
                listener_evidence: nession_tmux::discover::ListenerEvidence::Lsof,
            }),
            reason: None,
            elapsed: Duration::ZERO,
        }
    }

    fn verified_live(path: &str, pid: u32) -> ProbeResult {
        let discover::ProcessState::Alive(identity) = discover::process_state(pid) else {
            panic!("the live test process must be observable");
        };
        let canonical = canonical_address(Path::new(path));
        ProbeResult {
            candidate: SocketCandidate::new(canonical.clone(), CandidateOrigin::Explicit),
            canonical_path: Some(canonical.clone()),
            state: ProbeState::Live,
            server: Some(VerifiedServer {
                instance_id: ServerInstanceId::derive(
                    "test",
                    &identity.boot_token,
                    identity.pid_namespace.as_deref(),
                    identity.uid,
                    pid,
                    &identity.start_token,
                ),
                pid,
                uid: identity.uid,
                process_start: identity.start_token.clone(),
                boot_token: identity.boot_token.clone(),
                pid_namespace: identity.pid_namespace.clone(),
                tmux_version: Some("3.6b".to_string()),
                executable: PathBuf::from("/usr/bin/tmux"),
                canonical_socket: canonical,
                reported_socket: PathBuf::from(path),
                listener_evidence: nession_tmux::discover::ListenerEvidence::Lsof,
            }),
            reason: None,
            elapsed: Duration::ZERO,
        }
    }

    fn not_listening(path: &str) -> ProbeResult {
        state_result(path, ProbeState::NotListening, "no listener")
    }

    fn not_listening_without_canonical(path: &str) -> ProbeResult {
        let canonical = canonical_address(Path::new(path));
        ProbeResult {
            candidate: SocketCandidate::new(canonical, CandidateOrigin::Explicit),
            canonical_path: None,
            state: ProbeState::NotListening,
            server: None,
            reason: Some("candidate path does not exist".to_string()),
            elapsed: Duration::ZERO,
        }
    }

    fn record(path: &str, pid: u32, start: &str, state: ServerState) -> ServerRecord {
        let address = canonical_address(Path::new(path));
        ServerRecord {
            instance_id: ServerInstanceId::derive("test", "test-boot", None, 501, pid, start),
            class: ServerClass::DiscoveredExternal,
            state,
            pid,
            uid: 501,
            process_start: start.to_string(),
            boot_token: "test-boot".to_string(),
            pid_namespace: None,
            tmux_version: Some("3.6b".to_string()),
            executable: PathBuf::from("/usr/bin/tmux"),
            socket_aliases: [address.clone()].into_iter().collect(),
            preferred_socket: address,
            first_seen_ms: 1,
            last_seen_ms: 1,
            reason: None,
        }
    }

    fn timeout(path: &str) -> ProbeResult {
        state_result(path, ProbeState::Timeout, "timed out")
    }

    fn unverified(path: &str) -> ProbeResult {
        state_result(path, ProbeState::Unverified, "identity-unproven")
    }

    fn state_result(path: &str, state: ProbeState, reason: &str) -> ProbeResult {
        let canonical = canonical_address(Path::new(path));
        ProbeResult {
            candidate: SocketCandidate::new(canonical.clone(), CandidateOrigin::Explicit),
            canonical_path: Some(canonical),
            state,
            server: None,
            reason: Some(reason.to_string()),
            elapsed: Duration::ZERO,
        }
    }

    #[cfg(unix)]
    #[test]
    fn standard_directory_scan_can_be_narrowed_but_not_widened() {
        use crate::config::TmuxDiscoveryConfig;
        let mut config = TmuxDiscoveryConfig::default();
        assert!(config.scan_standard_directories);
        let policy = DiscoveryPolicy::from_config(&config, None);
        assert!(
            !policy.standard_socket_dirs.is_empty(),
            "the default view includes the standard same-UID directories"
        );

        config.scan_standard_directories = false;
        let policy = DiscoveryPolicy::from_config(&config, None);
        assert!(
            policy.standard_socket_dirs.is_empty(),
            "a fixture can reduce the view to its named candidates"
        );
    }

    fn policy(primary: Option<&str>, extra: &[&str]) -> DiscoveryPolicy {
        let mut policy = DiscoveryPolicy::explicit(
            primary.map(PathBuf::from),
            extra.iter().map(PathBuf::from).collect(),
            TmuxDiscoveryAdmission::None,
            Vec::new(),
        );
        policy.bounds = DiscoveryBounds {
            max_candidates: 16,
            max_concurrent_probes: 4,
            probe_timeout: Duration::from_millis(100),
            scan_budget: Duration::from_secs(1),
        };
        policy
    }

    /// A PID that has positively exited (reaped), so every platform reports
    /// `Gone` rather than "unobservable".
    fn dead_pid() -> u32 {
        let mut child = std::process::Command::new("true")
            .spawn()
            .expect("spawn a short-lived child");
        let pid = child.id();
        child.wait().expect("reap the short-lived child");
        pid
    }

    fn fixture() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().canonicalize().expect("canonical");
        (dir, root)
    }

    #[tokio::test]
    async fn a_canonical_test_candidate_is_excluded_before_any_probe() {
        let dir = tempfile::tempdir().expect("tempdir");
        let excluded = dir
            .path()
            .join("nession-test-runtime.abc")
            .join("tmux.sock");
        let backend = ScriptedProbe::new(Vec::new());
        let registry = TmuxServerRegistry::with_backend(
            policy(None, &[excluded.to_str().expect("utf-8 path")]),
            backend.clone(),
        );
        let report = registry.scan().await;
        assert_eq!(backend.calls.load(Ordering::SeqCst), 0);
        assert_eq!(report.summary.excluded.len(), 1);
        assert_eq!(report.summary.excluded[0].reason, ExclusionReason::TestRun);
        assert!(registry.records().is_empty());
        assert_eq!(report.summary.coverage, Coverage::Complete);
    }

    #[tokio::test]
    async fn an_explicit_exclusion_cannot_be_lifted_by_the_fixture_namespace() {
        let (_dir, root) = fixture();
        let socket = root.join("tmux.sock");
        let mut policy = policy(None, &[socket.to_str().unwrap()]);
        policy.exclude_socket_paths = vec![socket.clone()];
        policy = policy.with_fixture_namespace(root);
        let backend = ScriptedProbe::new(vec![verified(socket.to_str().unwrap(), 42, "start")]);
        let registry = TmuxServerRegistry::with_backend(policy, backend.clone());
        let report = registry.scan().await;
        assert_eq!(backend.calls.load(Ordering::SeqCst), 0);
        assert_eq!(
            report.summary.excluded[0].reason,
            ExclusionReason::Configured
        );
    }

    #[tokio::test]
    async fn a_fixture_namespace_makes_its_own_socket_eligible() {
        let (_dir, root) = fixture();
        let socket = root.join("tmux.sock");
        let backend = ScriptedProbe::new(vec![verified(socket.to_str().unwrap(), 42, "start")]);
        let policy = policy(None, &[socket.to_str().unwrap()]).with_fixture_namespace(root);
        let registry = TmuxServerRegistry::with_backend(policy, backend.clone());
        let report = registry.scan().await;
        assert_eq!(backend.calls.load(Ordering::SeqCst), 1);
        assert!(report.summary.excluded.is_empty());
        let records = registry.records();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].state, ServerState::Verified);
        assert_eq!(records[0].class, ServerClass::DiscoveredExternal);
    }

    #[tokio::test]
    async fn the_operation_fence_uses_the_admission_exclusion_rule() {
        // A CI run root is itself a reserved Test Runtime path, so a fixture
        // created under it looks foreign to the raw mandatory fence. The
        // policy that admitted the fixture through its namespace is the same
        // policy an admitted-external operation must consult; re-running only
        // the raw fence there would refuse the fixture on CI while passing on
        // a developer machine (#4601).
        let (_dir, root) = fixture();
        let reserved = root.join("nession-test-runtime.operation-fence");
        std::fs::create_dir_all(&reserved).expect("reserved dir");
        let socket = reserved.join("tmux.sock");
        assert_eq!(
            policy(None, &[]).exclusion_reason(&socket),
            Some(ExclusionReason::TestRun)
        );
        let admitted = policy(None, &[]).with_fixture_namespace(reserved);
        assert_eq!(admitted.exclusion_reason(&socket), None);
    }

    #[tokio::test]
    async fn aliases_of_one_instance_are_deduplicated_with_a_primary_preference() {
        let (_dir, root) = fixture();
        let primary = root.join("primary.sock");
        let alias = root.join("alias.sock");
        let backend = ScriptedProbe::new(vec![
            verified(primary.to_str().unwrap(), 42, "start"),
            verified(alias.to_str().unwrap(), 42, "start"),
        ]);
        let policy = policy(Some(primary.to_str().unwrap()), &[alias.to_str().unwrap()])
            .with_fixture_namespace(root);
        let registry = TmuxServerRegistry::with_backend(policy, backend);
        let report = registry.scan().await;
        assert_eq!(report.summary.aliases_deduplicated, 1);
        let records = registry.records();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].socket_aliases.len(), 2);
        assert_eq!(records[0].preferred_socket, primary);
        assert_eq!(records[0].class, ServerClass::ConfiguredPrimary);
        assert_eq!(records[0].state, ServerState::Available);
    }

    #[tokio::test]
    async fn only_an_allowlisted_external_server_is_admitted() {
        let (_dir, root) = fixture();
        let allowed = root.join("allowed.sock");
        let other = root.join("other.sock");
        let backend = ScriptedProbe::new(vec![
            verified(allowed.to_str().unwrap(), 43, "start-a"),
            verified(other.to_str().unwrap(), 44, "start-b"),
        ]);
        let mut policy = DiscoveryPolicy::explicit(
            None,
            vec![allowed.clone(), other.clone()],
            TmuxDiscoveryAdmission::Allowlist,
            vec![allowed.clone()],
        );
        policy.bounds = DiscoveryBounds::default();
        policy = policy.with_fixture_namespace(root);
        let registry = TmuxServerRegistry::with_backend(policy, backend);
        registry.scan().await;
        let records = registry.records();
        let allowed_record = records
            .iter()
            .find(|record| record.pid == 43)
            .expect("allowed record");
        let other_record = records
            .iter()
            .find(|record| record.pid == 44)
            .expect("other record");
        assert_eq!(allowed_record.state, ServerState::Admitted);
        assert_eq!(other_record.state, ServerState::Verified);
    }

    #[tokio::test]
    async fn confirmed_absence_with_a_dead_process_retires_the_exact_instance() {
        let (_dir, root) = fixture();
        let socket = root.join("tmux.sock");
        let backend = ScriptedProbe::new(vec![verified(
            socket.to_str().unwrap(),
            dead_pid(),
            "start",
        )]);
        let policy = policy(None, &[socket.to_str().unwrap()]).with_fixture_namespace(root);
        let registry = TmuxServerRegistry::with_backend(policy, backend.clone());
        registry.scan().await;
        assert_eq!(registry.records()[0].state, ServerState::Verified);

        backend.replace(vec![not_listening(socket.to_str().unwrap())]);
        let report = registry.scan().await;
        let records = registry.records();
        assert_eq!(records[0].state, ServerState::Retired);
        assert_eq!(report.summary.retired.len(), 1);
        assert_eq!(registry.metrics().retired_servers, 1);
    }

    #[tokio::test]
    async fn confirmed_absence_with_a_live_process_is_unavailable_not_retired() {
        let (_dir, root) = fixture();
        let socket = root.join("tmux.sock");
        let pid = std::process::id();
        // The live process's real start token, so the identity comparison is
        // meaningful rather than a name check.
        let backend = ScriptedProbe::new(vec![verified_live(socket.to_str().unwrap(), pid)]);
        let policy = policy(None, &[socket.to_str().unwrap()]).with_fixture_namespace(root);
        let registry = TmuxServerRegistry::with_backend(policy, backend.clone());
        registry.scan().await;
        backend.replace(vec![not_listening(socket.to_str().unwrap())]);
        registry.scan().await;
        let records = registry.records();
        assert_eq!(records[0].state, ServerState::Unavailable);
        assert_eq!(
            records[0].reason.as_deref(),
            Some("socket-lost-process-alive")
        );
        assert_eq!(registry.metrics().retired_servers, 0);
    }

    #[tokio::test]
    async fn a_timeout_marks_the_server_unavailable_not_absent() {
        let (_dir, root) = fixture();
        let socket = root.join("tmux.sock");
        let backend = ScriptedProbe::new(vec![verified(socket.to_str().unwrap(), 0, "start")]);
        let policy = policy(None, &[socket.to_str().unwrap()]).with_fixture_namespace(root);
        let registry = TmuxServerRegistry::with_backend(policy, backend.clone());
        registry.scan().await;
        backend.replace(vec![timeout(socket.to_str().unwrap())]);
        let report = registry.scan().await;
        assert_eq!(registry.records()[0].state, ServerState::Unavailable);
        assert!(report.summary.retired.is_empty());
        assert_eq!(
            report.summary.coverage,
            Coverage::Partial {
                reasons: vec![CoverageReason::ProbeTimeout]
            }
        );
        assert_eq!(registry.metrics().probe_timeouts, 1);
    }

    #[tokio::test]
    async fn an_unverified_answer_is_never_verified() {
        let (_dir, root) = fixture();
        let socket = root.join("tmux.sock");
        let backend = ScriptedProbe::new(vec![unverified(socket.to_str().unwrap())]);
        let policy = policy(None, &[socket.to_str().unwrap()]).with_fixture_namespace(root);
        let registry = TmuxServerRegistry::with_backend(policy, backend);
        let report = registry.scan().await;
        assert!(registry.records().is_empty());
        assert_eq!(
            report.summary.coverage,
            Coverage::Partial {
                reasons: vec![CoverageReason::ProbeUnverified]
            }
        );
    }

    #[tokio::test]
    async fn a_candidate_limit_leaves_unscanned_servers_untouched() {
        let (_dir, root) = fixture();
        let configured = root.join("configured.sock");
        let previously_seen = root.join("previously-seen.sock");
        let backend = ScriptedProbe::with_default_timeout(Vec::new());
        let mut policy = policy(None, &[configured.to_str().unwrap()]).with_fixture_namespace(root);
        policy.bounds.max_candidates = 1;
        let registry = TmuxServerRegistry::with_backend(policy, backend);
        let seeded = ServerRecord {
            instance_id: ServerInstanceId::derive("test", "boot", None, 501, 77, "previous"),
            class: ServerClass::DiscoveredExternal,
            state: ServerState::Verified,
            pid: 77,
            uid: 501,
            process_start: "previous".to_string(),
            boot_token: "boot".to_string(),
            pid_namespace: None,
            tmux_version: Some("3.6b".to_string()),
            executable: PathBuf::from("/usr/bin/tmux"),
            socket_aliases: [previously_seen.clone()].into_iter().collect(),
            preferred_socket: previously_seen.clone(),
            first_seen_ms: 1,
            last_seen_ms: 1,
            reason: None,
        };
        registry.seed_record(seeded);
        let report = registry.scan().await;
        let Coverage::Partial { reasons } = &report.summary.coverage else {
            panic!("a truncated pass must be partial");
        };
        assert!(reasons.contains(&CoverageReason::CandidateLimit));
        assert!(report.summary.unprobed > 0);
        let record = registry
            .records()
            .into_iter()
            .find(|record| record.preferred_socket == previously_seen)
            .expect("the unscanned record survives");
        assert_eq!(record.state, ServerState::Verified);
        assert_eq!(registry.metrics().retired_servers, 0);
    }

    #[tokio::test]
    async fn standard_candidates_rotate_across_passes() {
        let (_dir, root) = fixture();
        let uid = unsafe { libc::geteuid() };
        let standard = root.join(format!("tmux-{uid}"));
        std::fs::create_dir(&standard).expect("mkdir");
        let mut sockets = Vec::new();
        for index in 0..3 {
            let path = standard.join(format!("s{index}.sock"));
            let _listener =
                std::os::unix::net::UnixListener::bind(&path).expect("bind fixture socket");
            sockets.push(path);
        }
        let mut policy = policy(None, &[]);
        policy.standard_socket_dirs = vec![standard];
        policy.bounds.max_candidates = 2;
        policy = policy.with_fixture_namespace(root);
        let backend = ScriptedProbe::with_default_timeout(Vec::new());
        let registry = TmuxServerRegistry::with_backend(policy, backend);
        let first = registry.scan().await;
        let first_paths: Vec<PathBuf> = first
            .results
            .iter()
            .map(|result| result.candidate.path.clone())
            .collect();
        let second = registry.scan().await;
        let second_paths: Vec<PathBuf> = second
            .results
            .iter()
            .map(|result| result.candidate.path.clone())
            .collect();
        assert_eq!(first_paths.len(), 2);
        assert_eq!(second_paths.len(), 2);
        assert_ne!(first_paths, second_paths, "the scan must rotate");
    }

    #[tokio::test]
    async fn a_partial_pass_backs_off_and_caps() {
        let backend = ScriptedProbe::with_default_timeout(Vec::new());
        // A synthetic address that is not a canonical test-run path; the
        // scripted backend answers without touching the filesystem.
        let registry = TmuxServerRegistry::with_backend(
            policy(None, &["/opt/nession-4601-probe/candidate.sock"]),
            backend,
        );
        let base = registry.policy().scan_interval;
        registry.scan().await;
        assert!(registry.next_scan_delay() > base);
        for _ in 0..16 {
            registry.scan().await;
        }
        assert!(registry.next_scan_delay() <= MAX_BACKOFF);
    }

    #[tokio::test]
    async fn the_local_snapshot_is_owner_only_and_contains_no_credentials() {
        use std::os::unix::fs::PermissionsExt;
        let candidate_dir = tempfile::tempdir().expect("tempdir");
        let candidate = candidate_dir.path().join("probe.sock");
        let candidate = candidate.to_str().expect("utf-8 path");
        let backend = ScriptedProbe::new(vec![unverified(candidate)]);
        let registry = TmuxServerRegistry::with_backend(policy(None, &[candidate]), backend);
        registry.scan().await;
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("tmux-servers.json");
        registry.write_snapshot(&path).expect("write snapshot");
        let mode = std::fs::metadata(&path)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "the diagnostic snapshot must be owner-only");
        let body = std::fs::read_to_string(&path).expect("read snapshot");
        assert!(body.contains("\"metrics\""));
        assert!(body.contains("\"last_scan\""));
        assert!(!body.to_ascii_lowercase().contains("token"));
        assert!(!body.to_ascii_lowercase().contains("secret"));
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .expect("read_dir")
            .filter_map(std::result::Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.contains("tmp"))
            .collect();
        assert!(leftovers.is_empty(), "no temporary write may remain");
    }

    #[tokio::test]
    async fn a_missing_socket_without_a_canonical_path_still_retires_a_dead_record() {
        // P1 review: `probe` returns no canonical path for a missing candidate.
        // The registry must still apply the record's addressed alias so a dead
        // server is retired instead of staying Verified forever.
        let registry = TmuxServerRegistry::with_backend(
            policy(None, &["/opt/nession-4601-missing/tmux.sock"]),
            ScriptedProbe::new(Vec::new()),
        );
        registry.seed_record(record(
            "/opt/nession-4601-missing/tmux.sock",
            dead_pid(),
            "start",
            ServerState::Verified,
        ));
        let backend = ScriptedProbe::new(vec![not_listening_without_canonical(
            "/opt/nession-4601-missing/tmux.sock",
        )]);
        let registry = TmuxServerRegistry::with_backend(
            policy(None, &["/opt/nession-4601-missing/tmux.sock"]),
            backend,
        );
        registry.seed_record(record(
            "/opt/nession-4601-missing/tmux.sock",
            dead_pid(),
            "start",
            ServerState::Verified,
        ));
        let report = registry.scan().await;
        assert_eq!(registry.records()[0].state, ServerState::Retired);
        assert_eq!(report.summary.retired.len(), 1);
        assert_eq!(report.summary.coverage, Coverage::Complete);
    }

    #[test]
    fn process_identity_classification_is_tri_state() {
        let mut record = record(
            "/opt/nession-4601-unknown/tmux.sock",
            std::process::id(),
            "start",
            ServerState::Verified,
        );
        assert_eq!(
            classify_record_process(discover::ProcessState::Unknown, &record),
            RecordProcess::Unknown,
            "unobservable is never proof of exit"
        );
        assert_eq!(
            classify_record_process(discover::ProcessState::Gone, &record),
            RecordProcess::Gone
        );
        let discover::ProcessState::Alive(identity) = discover::process_state(std::process::id())
        else {
            panic!("this process must be observable");
        };
        assert_eq!(
            classify_record_process(discover::ProcessState::Alive(identity.clone()), &record),
            RecordProcess::Gone,
            "a reused PID with a different incarnation proves the old process is gone"
        );
        record.pid = identity.pid;
        record.uid = identity.uid;
        record.process_start = identity.start_token.clone();
        record.boot_token = identity.boot_token.clone();
        record.pid_namespace = identity.pid_namespace.clone();
        assert_eq!(
            classify_record_process(discover::ProcessState::Alive(identity), &record),
            RecordProcess::Alive
        );
    }

    #[tokio::test]
    async fn the_record_map_enforces_its_bound() {
        let registry =
            TmuxServerRegistry::with_backend(policy(None, &[]), ScriptedProbe::new(Vec::new()));
        for index in 0..(MAX_RECORDS + 16) {
            let path = format!("/opt/nession-4601-bound/{index}/tmux.sock");
            registry.seed_record(record(
                &path,
                0,
                &format!("start-{index}"),
                ServerState::Retired,
            ));
        }
        registry.scan().await;
        assert!(registry.records().len() <= MAX_RECORDS);
    }

    #[tokio::test]
    async fn backoff_never_shortens_a_configured_interval() {
        let mut policy = policy(None, &["/opt/nession-4601-backoff/candidate.sock"]);
        policy.scan_interval = Duration::from_secs(3600);
        let registry = TmuxServerRegistry::with_backend(
            policy,
            ScriptedProbe::with_default_timeout(Vec::new()),
        );
        registry.scan().await;
        assert!(registry.next_scan_delay() >= Duration::from_secs(3600));
    }

    #[tokio::test]
    async fn metrics_are_json_and_carry_no_paths() {
        let dir = tempfile::tempdir().expect("tempdir");
        let candidate = dir.path().join("metrics.sock");
        let backend = ScriptedProbe::new(Vec::new());
        let registry = TmuxServerRegistry::with_backend(
            policy(None, &[candidate.to_str().expect("utf-8 path")]),
            backend,
        );
        registry.scan().await;
        let json = serde_json::to_string(&registry.metrics()).expect("metrics serialize");
        assert!(!json.contains("nession-probe-metrics"));
        assert!(!json.contains("tmux.sock"));
        assert!(json.contains("\"probes\""));
    }
}
