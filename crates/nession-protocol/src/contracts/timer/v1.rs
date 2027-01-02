//! `timer` v1 contracts — Server-owned Timer definitions, versioned Agent
//! placement, durable tombstones, and Agent reconcile/observed protocol (#3807).
//!
//! Ownership boundaries:
//! - Server owns desired [`TimerDefinition`], resolved [`TimerAssignment`],
//!   durable revision CAS, and tombstones.
//! - Agent owns local scheduler realization and emits [`TimerObservedEntry`]
//!   evidence; observed state never overrides Server desired intent.
//! - Each Timer binds exactly one versioned [`TimerExecutorBinding`]. The
//!   single canonical Executor Registry lives in #3809; P0 delivers only the
//!   Session Executor (#5675).
//!
//! Every Nession wire field is `snake_case`. Every `Option` field carries
//! `#[serde(default, skip_serializing_if = "Option::is_none")]` so TypeScript
//! codegen emits optional properties matching the wire.

use serde::{Deserialize, Serialize};
use serde_json::Value;

// ── Bounds & Constants ──────────────────────────────────────────────────

pub const TIMER_ID_MAX_CHARS: usize = 64;
pub const TIMER_NAME_MAX_CHARS: usize = 120;
pub const TIMER_DESCRIPTION_MAX_CHARS: usize = 2000;
pub const TIMER_EXECUTOR_TYPE_MAX_CHARS: usize = 64;
pub const TIMER_CONFIG_MAX_BYTES: usize = 64 * 1024;
pub const TIMER_AGENT_ID_MAX_CHARS: usize = 128;
pub const TIMER_SESSION_NAME_MAX_CHARS: usize = 128;
pub const TIMER_INSTANCE_ID_MAX_CHARS: usize = 128;
pub const TIMER_PROJECT_ID_MAX_CHARS: usize = 128;
pub const TIMER_PATH_MAX_CHARS: usize = 4096;
pub const TIMER_TIMEZONE_MAX_CHARS: usize = 64;
pub const TIMER_CRON_MAX_CHARS: usize = 128;
pub const TIMER_MIN_INTERVAL_SECONDS: u64 = 10;
pub const TIMER_MAX_INTERVAL_SECONDS: u64 = 365 * 24 * 3600;
pub const TIMER_MIN_TIMEOUT_SECONDS: u64 = 5;
pub const TIMER_MAX_TIMEOUT_SECONDS: u64 = 24 * 3600;
pub const TIMER_MAX_RETRIES_LIMIT: u32 = 10;
pub const TIMER_MAX_OFFLINE_LEASE_TTL_SECONDS: u64 = 7 * 24 * 3600;
pub const TIMER_MAX_QUEUE_DEPTH: u32 = 64;
pub const TIMER_MAX_CATCH_UP: u32 = 64;
pub const TIMER_RECONCILE_MAX_ENTRIES: usize = 512;
pub const TIMER_RUN_ID_MAX_CHARS: usize = 64;
pub const TIMER_IDEMPOTENCY_KEY_MAX_CHARS: usize = 192;
pub const TIMER_SUMMARY_MAX_CHARS: usize = 1024;
pub const TIMER_RUNS_REPORT_MAX_BATCH: usize = 200;
pub const TIMER_RUNS_LIST_MAX_LIMIT: u32 = 200;
pub const TIMER_ID_PREFIX: &str = "timer-";
pub const TIMER_RUN_ID_PREFIX: &str = "run-";

// ── Agent-local Run Timeline & On-demand Log Bounds (#5773) ─────────────

pub const TIMER_TIMELINE_MAX_EVENTS: usize = 64;
pub const TIMER_TIMELINE_SUMMARY_MAX_CHARS: usize = 512;
pub const TIMER_TIMELINE_METADATA_MAX_KEYS: usize = 16;
pub const TIMER_TIMELINE_METADATA_VALUE_MAX_CHARS: usize = 256;
pub const TIMER_LOG_MAX_BYTES: usize = 256 * 1024;
pub const TIMER_LOG_DEFAULT_LIMIT_BYTES: u32 = 32 * 1024;
pub const TIMER_LOG_MAX_LIMIT_BYTES: u32 = 128 * 1024;
pub const TIMER_LOG_MAX_TAIL_LINES: u32 = 1000;
pub const TIMER_LOG_MAX_RETENTION_RUNS: usize = 200;
pub const TIMER_LOG_MAX_RETENTION_DAYS: i64 = 7;
pub const TIMER_FAILURE_SUMMARY_MAX_CONTEXT_LINES: usize = 3;

// ── P0 Session Executor Constants (#5675) ───────────────────────────────

pub const SESSION_EXECUTOR_TYPE: &str = "session";
pub const SESSION_EXECUTOR_VERSION: u32 = 1;
pub const SESSION_EXECUTOR_PERMISSION: &str = "timer.executor.session.run";
pub const SESSION_EXECUTOR_PROMPT_MAX_CHARS: usize = 8192;
pub const SESSION_EXECUTOR_REF_MAX_CHARS: usize = 128;

// ── Multi-Execution Constants (#5771) ───────────────────────────────────

pub const WORKER_EXECUTOR_TYPE: &str = "worker_execution";
pub const WORKER_EXECUTOR_VERSION: u32 = 1;
pub const WORKER_EXECUTOR_PERMISSION: &str = "timer.executor.worker.run";
pub const SESSION_SUBMIT_EXECUTOR_TYPE: &str = "session_submit_execution";
pub const SESSION_SUBMIT_EXECUTOR_VERSION: u32 = 1;
pub const SESSION_SUBMIT_EXECUTOR_PERMISSION: &str = "timer.executor.session_submit.run";

use crate::contracts::coding_agent::CodingAgentProviderId;
use crate::contracts::env::v1::EnvSnapshot;
use crate::contracts::worker::prompt_composer::ResolvedWorkContext;
use crate::contracts::worker::v1::{
    reject_forbidden_worker_fields, validate_worker_id, validate_worker_work_ref,
    WorkerCleanupPolicy, WorkerLaunchMode, WorkerPermissionScope, WorkerProviderId, WorkerWorkRef,
    WORKER_EXTRA_PROMPT_MAX_CHARS,
};

/// Canonical wire strings for Server-side notification pushes (identity,
/// revision and coarse status only — never raw config or secrets).
pub const TIMERS_CHANGED_EVENT_VERSION: u32 = 1;

// ── Validation Error ────────────────────────────────────────────────────

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimerErrorKind {
    Invalid,
    NotFound,
    Duplicate,
    RevisionConflict,
    Unauthorized,
    Unavailable,
    AmbiguousPlacement,
    CapabilityUnavailable,
    Tombstoned,
}

impl TimerErrorKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Invalid => "invalid",
            Self::NotFound => "not_found",
            Self::Duplicate => "duplicate",
            Self::RevisionConflict => "revision_conflict",
            Self::Unauthorized => "unauthorized",
            Self::Unavailable => "unavailable",
            Self::AmbiguousPlacement => "ambiguous_placement",
            Self::CapabilityUnavailable => "capability_unavailable",
            Self::Tombstoned => "tombstoned",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimerValidationError {
    pub kind: TimerErrorKind,
    pub message: String,
}

impl TimerValidationError {
    pub fn invalid(message: impl Into<String>) -> Self {
        Self {
            kind: TimerErrorKind::Invalid,
            message: message.into(),
        }
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl std::fmt::Display for TimerValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for TimerValidationError {}

// ── Core Domain Types ───────────────────────────────────────────────────

/// Owner of a Timer definition. A Project may own/reference a Timer without
/// owning a second scheduler.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TimerOwner {
    User { owner_id: String },
    Project { project_id: String },
}

impl TimerOwner {
    pub fn owner_kind(&self) -> &'static str {
        match self {
            Self::User { .. } => "user",
            Self::Project { .. } => "project",
        }
    }

    pub fn owner_id(&self) -> &str {
        match self {
            Self::User { owner_id } => owner_id,
            Self::Project { project_id } => project_id,
        }
    }
}

/// Portable schedule definition. OS-specific unit/plist syntax is forbidden in
/// Server desired state.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TimerSchedule {
    Once {
        run_at_ms: i64,
    },
    Interval {
        every_seconds: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start_at_ms: Option<i64>,
    },
    Cron {
        expression: String,
        timezone: String,
    },
}

/// Versioned binding to exactly one registered Timer Executor (#5675).
///
/// The Server persists the opaque typed config JSON (after secret-key checks)
/// without embedding provider CLI logic; the Agent's single Executor Registry
/// (#3809) resolves `(executor_type, executor_version)` and validates against
/// its schema at execution time.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerExecutorBinding {
    pub executor_type: String,
    pub executor_version: u32,
    pub config_revision: u64,
    #[cfg_attr(feature = "codegen", ts(type = "unknown"))]
    pub config: Value,
}

/// Desired placement constraint (#3807 P0: explicit Agent or Session /
/// Project Location affinity only — selector/pool scheduling is deferred).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TimerPlacementPolicy {
    Agent {
        agent_id: String,
    },
    SessionAffinity {
        agent_id: String,
        session_name: String,
        instance_id: String,
    },
    ProjectLocationAffinity {
        project_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        location_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        checkout_mode: Option<crate::contracts::project::v1::LocationCheckoutMode>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
    },
}

/// Partition/offline authorization policy.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TimerConnectivityMode {
    OnlineRequired,
    OfflineAllowed { lease_ttl_seconds: u64 },
}

/// Overlap handling policy owned by Run Manager (#3809).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TimerOverlapPolicy {
    Skip,
    Queue { max_depth: u32 },
    BoundedCatchUp { max_catch_up: u32 },
}

/// Missed-slot handling policy.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimerMissedSlotPolicy {
    Skip,
    RunOnce,
    BoundedCatchUp,
}

/// Behavior when a pinned target (e.g. Session instance) is missing or stale.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimerMissingTargetPolicy {
    Block,
    Fail,
}

/// Common scheduling & failure policy owned by Run Manager (#3807/#3809/#5675).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerExecutionPolicy {
    pub connectivity_mode: TimerConnectivityMode,
    pub overlap: TimerOverlapPolicy,
    pub timeout_seconds: u64,
    pub max_retries: u32,
    pub missed_slot: TimerMissedSlotPolicy,
    pub missing_target: TimerMissingTargetPolicy,
}

impl Default for TimerExecutionPolicy {
    fn default() -> Self {
        Self {
            connectivity_mode: TimerConnectivityMode::OnlineRequired,
            overlap: TimerOverlapPolicy::Skip,
            timeout_seconds: 300,
            max_retries: 0,
            missed_slot: TimerMissedSlotPolicy::Skip,
            missing_target: TimerMissingTargetPolicy::Block,
        }
    }
}

/// Factual scheduler deployment state, independent of `enabled` and Agent
/// connectivity. A stale observation must never be treated as `Ready`.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimerDeploymentStatus {
    Pending,
    Ready,
    Degraded,
    Blocked,
    Disabled,
    Tombstoned,
    Unknown,
}

impl TimerDeploymentStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Ready => "ready",
            Self::Degraded => "degraded",
            Self::Blocked => "blocked",
            Self::Disabled => "disabled",
            Self::Tombstoned => "tombstoned",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse_lossy(value: &str) -> Self {
        match value {
            "pending" => Self::Pending,
            "ready" => Self::Ready,
            "degraded" => Self::Degraded,
            "blocked" => Self::Blocked,
            "disabled" => Self::Disabled,
            "tombstoned" => Self::Tombstoned,
            _ => Self::Unknown,
        }
    }
}

/// Server-owned desired Timer definition.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerDefinition {
    pub timer_id: String,
    pub owner: TimerOwner,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub schedule: TimerSchedule,
    pub executor: TimerExecutorBinding,
    pub placement_policy: TimerPlacementPolicy,
    pub execution_policy: TimerExecutionPolicy,
    pub enabled: bool,
    pub revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleted_at_ms: Option<i64>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

/// Server-resolved placement and observed realization state for one Timer.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerAssignment {
    pub timer_id: String,
    pub agent_id: String,
    pub epoch: u64,
    pub desired_revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied_revision: Option<u64>,
    pub deployment_status: TimerDeploymentStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_due_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_status: Option<TimerRunStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_error: Option<String>,
    // ── Non-secret materialized Worker projection (#5771) ───────────────
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub materialized_worker_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub materialized_worker_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub materialized_working_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub materialized_provider_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub materialized_launch_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub materialized_cleanup_policy: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub materialized_env_files: Vec<String>,
    pub updated_at_ms: i64,
}

/// Durable tombstone entry sent during reconcile so reconnects cannot
/// resurrect a deleted Timer.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerTombstone {
    pub timer_id: String,
    pub epoch: u64,
    pub revision: u64,
    pub deleted_at_ms: i64,
}

/// One Agent-origin observed state fact. Never overrides Server desired state.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerObservedEntry {
    pub timer_id: String,
    pub epoch: u64,
    pub applied_revision: u64,
    pub deployment_status: TimerDeploymentStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_due_at_ms: Option<i64>,
    pub observed_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(default)]
    pub tombstoned: bool,
}

/// Desired item delivered to an assigned Agent via `agent.timer.apply` or
/// `agent.timer.reconcile`.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerDesiredItem {
    pub definition: TimerDefinition,
    pub agent_id: String,
    pub epoch: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease: Option<TimerExecutionLease>,
    /// Server pre-materialized execution snapshot (#5771), persisted `0600`
    /// on the Agent for offline autonomy and pinned-revision lineage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub materialized: Option<MaterializedExecution>,
}

// ── Server Operations ───────────────────────────────────────────────────

/// `server.timer.create` request.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerCreatePayload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timer_id: Option<String>,
    pub owner: TimerOwner,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub schedule: TimerSchedule,
    pub executor: TimerExecutorBinding,
    pub placement_policy: TimerPlacementPolicy,
    #[serde(default)]
    pub execution_policy: TimerExecutionPolicy,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

/// `server.timer.update` request (CAS on `expected_revision`).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerUpdatePayload {
    pub timer_id: String,
    pub expected_revision: u64,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub schedule: TimerSchedule,
    pub executor: TimerExecutorBinding,
    pub placement_policy: TimerPlacementPolicy,
    pub execution_policy: TimerExecutionPolicy,
    pub enabled: bool,
}

/// `server.timer.pause` request (CAS on `expected_revision`).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerPausePayload {
    pub timer_id: String,
    pub expected_revision: u64,
}

/// `server.timer.resume` request (CAS on `expected_revision`).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerResumePayload {
    pub timer_id: String,
    pub expected_revision: u64,
}

/// `server.timer.delete` request (CAS on `expected_revision`; creates a
/// durable tombstone).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerDeletePayload {
    pub timer_id: String,
    pub expected_revision: u64,
}

/// Shared reply for `create`, `update`, `pause`, `resume`.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerMutationResponsePayload {
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timer: Option<TimerDefinition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignment: Option<TimerAssignment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<TimerErrorKind>,
}

/// `server.timer.delete` reply.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerDeleteResponsePayload {
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tombstone: Option<TimerTombstone>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<TimerErrorKind>,
}

/// `server.timer.get` request.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerGetPayload {
    pub timer_id: String,
}

/// `server.timer.get` reply.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerGetResponsePayload {
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timer: Option<TimerDefinition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignment: Option<TimerAssignment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<TimerErrorKind>,
}

/// `server.timer.list` request.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerListPayload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub include_deleted: bool,
}

/// Combined Timer definition and assignment projection for list views.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerSummary {
    pub timer: TimerDefinition,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignment: Option<TimerAssignment>,
}

/// `server.timer.list` reply.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerListResponsePayload {
    pub timers: Vec<TimerSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// `server.timer.assignments` request.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerAssignmentsPayload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timer_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
}

/// `server.timer.assignments` reply.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerAssignmentsResponsePayload {
    pub assignments: Vec<TimerAssignment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// One-way Agent → Server report (`server.agent.timer-observed`).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentTimerObservedReportPayload {
    pub agent_id: String,
    pub entries: Vec<TimerObservedEntry>,
}

// ── Agent Operations ────────────────────────────────────────────────────

/// `agent.timer.apply` request — apply a single desired Timer revision or
/// tombstone idempotently under `(timer_id, epoch, revision)`.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentTimerApplyPayload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desired: Option<TimerDesiredItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tombstone: Option<TimerTombstone>,
}

/// `agent.timer.apply` reply.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentTimerApplyResponsePayload {
    pub accepted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed: Option<TimerObservedEntry>,
    #[serde(default)]
    pub stale_ignored: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// `agent.timer.reconcile` request — bounded full desired snapshot plus
/// tombstones pushed on reconnect.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentTimerReconcilePayload {
    pub agent_id: String,
    pub desired: Vec<TimerDesiredItem>,
    pub tombstones: Vec<TimerTombstone>,
}

/// `agent.timer.reconcile` reply.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentTimerReconcileResponsePayload {
    pub success: bool,
    pub observed: Vec<TimerObservedEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// `agent.timer.status` request.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentTimerStatusPayload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timer_id: Option<String>,
}

/// Probed availability of one Agent-local `SchedulerProvider` (#3808).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimerProviderAvailability {
    Available,
    Unsupported,
    Denied,
    Degraded,
}

impl TimerProviderAvailability {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Available => "available",
            Self::Unsupported => "unsupported",
            Self::Denied => "denied",
            Self::Degraded => "degraded",
        }
    }
}

/// Capabilities and probed health evidence for one Agent-local
/// `SchedulerProvider` (#3808). Never guessed from OS name alone.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerSchedulerProviderInfo {
    pub provider_kind: String,
    pub availability: TimerProviderAvailability,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub supported_schedules: Vec<String>,
    pub survives_agent_restart: bool,
    pub survives_reboot: bool,
    pub timezone_dst_semantics: String,
    pub missed_trigger_semantics: String,
    pub permissions_required: String,
    pub user_manager_active: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linger_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
}

/// `agent.timer.status` reply.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentTimerStatusResponsePayload {
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_provider: Option<String>,
    pub entries: Vec<TimerObservedEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub providers: Vec<TimerSchedulerProviderInfo>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub executors: Vec<TimerExecutorDescriptor>,
}

// ── Executor Registry & Durable Run Types (#3809) ───────────────────────

/// Side-effect classification declared by a registered Timer Executor (#3809).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimerExecutorSideEffect {
    ReadOnly,
    Mutating,
    External,
}

impl TimerExecutorSideEffect {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::Mutating => "mutating",
            Self::External => "external",
        }
    }
}

/// Availability state of a registered Timer Executor (#3809).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimerExecutorAvailability {
    Available,
    Disabled,
    Unavailable,
}

impl TimerExecutorAvailability {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Available => "available",
            Self::Disabled => "disabled",
            Self::Unavailable => "unavailable",
        }
    }
}

/// Unique `(executor_type, executor_version)` key inside the single canonical
/// Agent Executor Registry (#3809).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct TimerExecutorKey {
    pub executor_type: String,
    pub executor_version: u32,
}

/// Immutable descriptor contributed by a schedulable Action / Executor owner.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerExecutorDescriptor {
    pub executor_type: String,
    pub executor_version: u32,
    pub owner: String,
    pub description: String,
    #[cfg_attr(feature = "codegen", ts(type = "unknown"))]
    pub input_schema: Value,
    #[cfg_attr(feature = "codegen", ts(type = "unknown"))]
    pub output_schema: Value,
    pub portability: Vec<String>,
    pub availability: TimerExecutorAvailability,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub availability_reason: Option<String>,
    pub required_permissions: Vec<String>,
    pub side_effect: TimerExecutorSideEffect,
    pub supports_idempotent_replay: bool,
    pub supports_cancellation: bool,
}

/// Durable lifecycle state for one logical Timer Run (#3809/#5675).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimerRunStatus {
    Scheduled,
    Preparing,
    Starting,
    Running,
    WaitingAttention,
    Finalizing,
    Completed,
    Failed,
    Cancelled,
    Skipped,
    Blocked,
    Unknown,
}

impl TimerRunStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Scheduled => "scheduled",
            Self::Preparing => "preparing",
            Self::Starting => "starting",
            Self::Running => "running",
            Self::WaitingAttention => "waiting_attention",
            Self::Finalizing => "finalizing",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Skipped => "skipped",
            Self::Blocked => "blocked",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse_lossy(value: &str) -> Self {
        match value {
            "scheduled" => Self::Scheduled,
            "preparing" => Self::Preparing,
            "starting" => Self::Starting,
            "running" => Self::Running,
            "waiting_attention" => Self::WaitingAttention,
            "finalizing" => Self::Finalizing,
            "completed" => Self::Completed,
            "failed" => Self::Failed,
            "cancelled" => Self::Cancelled,
            "skipped" => Self::Skipped,
            "blocked" => Self::Blocked,
            _ => Self::Unknown,
        }
    }

    pub const fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Completed
                | Self::Failed
                | Self::Cancelled
                | Self::Skipped
                | Self::Blocked
                | Self::Unknown
        )
    }

    pub const fn is_active(self) -> bool {
        matches!(
            self,
            Self::Preparing
                | Self::Starting
                | Self::Running
                | Self::WaitingAttention
                | Self::Finalizing
        )
    }
}

/// Origin of a Timer Run.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimerTriggerSource {
    NativeScheduler,
    Manual,
    CatchUp,
}

impl TimerTriggerSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NativeScheduler => "native_scheduler",
            Self::Manual => "manual",
            Self::CatchUp => "catch_up",
        }
    }

    pub fn parse_lossy(value: &str) -> Self {
        match value {
            "manual" => Self::Manual,
            "catch_up" => Self::CatchUp,
            _ => Self::NativeScheduler,
        }
    }
}

/// Bounded, epoch-fenced authorization lease issued by Server to the assigned
/// Agent for `online_required` or `offline_allowed` execution (#3809).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerExecutionLease {
    pub timer_id: String,
    pub agent_id: String,
    pub epoch: u64,
    pub desired_revision: u64,
    pub mode: TimerConnectivityMode,
    pub authorized_permissions: Vec<String>,
    pub issued_at_ms: i64,
    pub expires_at_ms: i64,
    #[serde(default)]
    pub revoked: bool,
}

/// Sanitized durable Run fact shared from Agent → Server for history views.
/// Raw execution logs remain strictly local on the Agent and never travel
/// inside this contract.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerRunRecord {
    pub run_id: String,
    pub timer_id: String,
    pub agent_id: String,
    pub epoch: u64,
    pub desired_revision: u64,
    pub config_revision: u64,
    pub planned_slot_ms: i64,
    pub idempotency_key: String,
    pub trigger_source: TimerTriggerSource,
    pub executor_type: String,
    pub executor_version: u32,
    pub status: TimerRunStatus,
    pub attempt: u32,
    pub created_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submission_receipt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_reason: Option<String>,
    #[serde(default)]
    pub possible_external_side_effect: bool,
    /// Always `false`: Timer Run Manager never claims exactly-once external
    /// execution across crashes or ambiguous exits.
    #[serde(default)]
    pub exactly_once_guaranteed: bool,
    #[serde(default)]
    pub local_log_retained: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_due_at_ms: Option<i64>,
    pub updated_at_ms: i64,
    // ── Session Executor & managed lifecycle lineage (#5675) ────────────
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_instance_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_turn_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_cursor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub business_outcome: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cleanup_status: Option<TimerSessionCleanupStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_session: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention_reason: Option<String>,
    // ── Multi-execution lineage (#5771) ─────────────────────────────────
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_instance_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_ref: Option<String>,
}

/// One-way Agent → Server sanitized run-history report (`server.agent.timer-runs`).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentTimerRunsReportPayload {
    pub agent_id: String,
    pub runs: Vec<TimerRunRecord>,
}

/// `server.timer.runs` request.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerRunsListPayload {
    pub timer_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// `server.timer.runs` reply.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerRunsListResponsePayload {
    pub success: bool,
    pub runs: Vec<TimerRunRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_outcome: Option<TimerRunStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_due_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// `server.timer.trigger` request — manual one-shot run with caller-supplied
/// idempotency key.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerTriggerNowPayload {
    pub timer_id: String,
    pub idempotency_key: String,
}

/// `server.timer.trigger` reply.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerTriggerNowResponsePayload {
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<TimerRunRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<TimerErrorKind>,
}

/// `server.timer.cancel-run` request.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerCancelRunPayload {
    pub timer_id: String,
    pub run_id: String,
}

/// `server.timer.cancel-run` reply.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerCancelRunResponsePayload {
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<TimerRunRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<TimerErrorKind>,
}

/// `agent.timer.executors` request.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentTimerExecutorsPayload {}

/// `agent.timer.executors` reply.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentTimerExecutorsResponsePayload {
    pub success: bool,
    pub executors: Vec<TimerExecutorDescriptor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// `agent.timer.run-now` request.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentTimerRunNowPayload {
    pub timer_id: String,
    pub epoch: u64,
    pub desired_revision: u64,
    pub idempotency_key: String,
    pub lease: TimerExecutionLease,
    /// Ephemeral live Work context resolved by Server for online manual runs
    /// (#5771); never persisted in Server SQLite (#2541).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_work_context: Option<ResolvedWorkContext>,
}

/// `agent.timer.run-now` reply.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentTimerRunNowResponsePayload {
    pub accepted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<TimerRunRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// `agent.timer.cancel-run` request.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentTimerCancelRunPayload {
    pub timer_id: String,
    pub run_id: String,
}

/// `agent.timer.cancel-run` reply.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentTimerCancelRunResponsePayload {
    pub accepted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<TimerRunRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

// ── Multi-Execution Contracts (#5771) ───────────────────────────────────

/// Version tracking policy for `worker_execution` Timers (#5771).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerVersionMode {
    #[default]
    FollowLatest,
    Pinned,
}

impl WorkerVersionMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FollowLatest => "follow_latest",
            Self::Pinned => "pinned",
        }
    }
}

/// Strict config schema for `worker_execution` v1 (`timer.executor.worker.run`).
/// Intentionally excludes `model` and `account_ref` (#170 ENV owns them).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerExecutionConfig {
    pub worker_id: String,
    #[serde(default)]
    pub version_mode: WorkerVersionMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_ref: Option<WorkerWorkRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra_prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cleanup_policy_override: Option<WorkerCleanupPolicy>,
}

/// Strict config schema for `session_submit_execution` v1
/// (`timer.executor.session_submit.run`). Borrows an existing Session and
/// never auto-reclaims it. Intentionally excludes `model` and `account_ref`.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionSubmitExecutionConfig {
    pub target_session: String,
    pub target_instance_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<WorkerProviderId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_conversation_id: Option<String>,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_ref: Option<WorkerWorkRef>,
}

/// Server pre-materialized snapshot for a `worker_execution` v1 Timer (#5771).
/// Delivered exclusively on `TimerDesiredItem` (stored `0600` on Agent) so
/// `offline_allowed` runs preserve autonomy and exact `worker_id@revision`
/// audit lineage. `env_snapshots` are never projected back to Web/App.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MaterializedWorkerExecution {
    pub worker_id: String,
    pub worker_name: String,
    pub worker_revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout_mode: Option<crate::contracts::project::v1::LocationCheckoutMode>,
    pub agent_id: String,
    pub working_dir: String,
    #[serde(default)]
    pub env_files: Vec<String>,
    #[serde(default)]
    pub env_snapshots: Vec<EnvSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox_profile: Option<String>,
    /// Serialized `SandboxPolicy` JSON (typed as `unknown` in Web codegen
    /// because native cgroup keys like `memory.max` are dot-separated).
    #[cfg_attr(feature = "codegen", ts(type = "unknown"))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox_policy: Option<Value>,
    pub permission_scope: WorkerPermissionScope,
    pub provider_id: WorkerProviderId,
    pub launch_mode: WorkerLaunchMode,
    pub base_prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra_prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_ref: Option<WorkerWorkRef>,
    pub cleanup_policy: WorkerCleanupPolicy,
    pub default_timeout_seconds: u64,
    pub materialized_at_ms: i64,
}

/// Polymorphic pre-materialized execution snapshot carried on `TimerDesiredItem`.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MaterializedExecution {
    Worker(MaterializedWorkerExecution),
}

// ── P0 Session Executor Contracts (#5675) ───────────────────────────────

/// Execution mode for the P0 `session` v1 Timer Executor.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionExecutorMode {
    ExistingSession,
    NewSession,
}

impl SessionExecutorMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ExistingSession => "existing_session",
            Self::NewSession => "new_session",
        }
    }
}

/// Explicit permission scope enforced by the Agent runtime/sandbox (prompt is
/// never a security boundary).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionPermissionScope {
    #[default]
    ReadOnly,
    WorkspaceWrite,
}

impl SessionPermissionScope {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::WorkspaceWrite => "workspace_write",
        }
    }
}

/// Cleanup policy for Timer-created (`new_session`) managed Sessions.
/// Borrowed (`existing_session`) Sessions are never auto-reclaimed.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionCleanupPolicy {
    #[default]
    ReclaimOnSuccess,
    RetainAlways,
}

impl SessionCleanupPolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReclaimOnSuccess => "reclaim_on_success",
            Self::RetainAlways => "retain_always",
        }
    }
}

/// Independent managed Session cleanup outcome — tracked separately from the
/// Run's execution `status`.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimerSessionCleanupStatus {
    NotApplicable,
    Pending,
    Reclaimed,
    Retained,
    DetachedKeepSession,
    Failed,
}

impl TimerSessionCleanupStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotApplicable => "not_applicable",
            Self::Pending => "pending",
            Self::Reclaimed => "reclaimed",
            Self::Retained => "retained",
            Self::DetachedKeepSession => "detached_keep_session",
            Self::Failed => "failed",
        }
    }

    pub fn parse_lossy(value: &str) -> Self {
        match value {
            "not_applicable" => Self::NotApplicable,
            "pending" => Self::Pending,
            "reclaimed" => Self::Reclaimed,
            "retained" => Self::Retained,
            "detached_keep_session" => Self::DetachedKeepSession,
            "failed" => Self::Failed,
            _ => Self::Retained,
        }
    }
}

/// Orthogonal Session origin classification (#5675).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionOrigin {
    Manual,
    Timer,
    Controller,
}

/// Orthogonal provenance & managed lifecycle metadata for a Session created
/// by a Timer Run (#5675).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerSessionProvenance {
    pub origin: SessionOrigin,
    pub owner_ref: String,
    pub timer_id: String,
    pub run_id: String,
    pub managed_policy: SessionCleanupPolicy,
    pub managed_revision: u64,
    #[serde(default)]
    pub keep_session: bool,
}

/// Declared capability matrix entry for one supported Coding Agent provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimerProviderCapabilitySpec {
    pub provider_id: &'static str,
    pub supports_sandbox_override: bool,
    pub supports_model_override: bool,
    pub supports_account_ref: bool,
    pub supports_read_only_enforcement: bool,
}

/// Single authoritative capability matrix for the P0 `session` v1 Executor.
///
/// Accepts both canonical (`"claude"`) and legacy (`"claude-code"`) inputs via
/// [`CodingAgentProviderId::parse_legacy_compat_exact`] and always reports the
/// canonical provider ID.
pub const fn supported_provider_capabilities(
    provider_id: &str,
) -> Option<TimerProviderCapabilitySpec> {
    let Some(canonical) = CodingAgentProviderId::parse_legacy_compat_exact(provider_id) else {
        return None;
    };
    match canonical {
        CodingAgentProviderId::Claude => Some(TimerProviderCapabilitySpec {
            provider_id: CodingAgentProviderId::Claude.as_str(),
            supports_sandbox_override: true,
            supports_model_override: true,
            supports_account_ref: true,
            supports_read_only_enforcement: true,
        }),
        CodingAgentProviderId::Codex => Some(TimerProviderCapabilitySpec {
            provider_id: CodingAgentProviderId::Codex.as_str(),
            supports_sandbox_override: true,
            supports_model_override: true,
            supports_account_ref: true,
            supports_read_only_enforcement: true,
        }),
        CodingAgentProviderId::Agy => Some(TimerProviderCapabilitySpec {
            provider_id: CodingAgentProviderId::Agy.as_str(),
            supports_sandbox_override: false,
            supports_model_override: true,
            supports_account_ref: true,
            supports_read_only_enforcement: true,
        }),
    }
}

/// Typed config schema for the P0 `session` v1 Executor (#5675).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionExecutorConfig {
    pub mode: SessionExecutorMode,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_instance_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_conversation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout_mode: Option<crate::contracts::project::v1::LocationCheckoutMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_template: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox_profile: Option<String>,
    #[serde(default)]
    pub permission_scope: SessionPermissionScope,
    #[serde(default)]
    pub cleanup_policy: SessionCleanupPolicy,
}

/// `server.timer.keep-session` request — atomically detach managed Session
/// lifecycle and fence auto-reclaim (#5675).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerKeepSessionPayload {
    pub timer_id: String,
    pub run_id: String,
}

/// `server.timer.keep-session` reply.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerKeepSessionResponsePayload {
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<TimerRunRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<TimerErrorKind>,
}

/// `agent.timer.keep-session` request.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentTimerKeepSessionPayload {
    pub timer_id: String,
    pub run_id: String,
}

/// `agent.timer.keep-session` reply.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentTimerKeepSessionResponsePayload {
    pub accepted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<TimerRunRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

// ── Agent-local Run Timeline & On-demand Execution Logs (#5773) ─────────

/// Ordered lifecycle stage recorded inside an Agent-local Run Timeline (#5773).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimerRunEventStage {
    TriggerReceived,
    PolicyChecked,
    Prepared,
    SessionReady,
    PromptSubmitted,
    EventObserved,
    UserAction,
    TimeoutTriggered,
    Finalized,
}

impl TimerRunEventStage {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TriggerReceived => "trigger_received",
            Self::PolicyChecked => "policy_checked",
            Self::Prepared => "prepared",
            Self::SessionReady => "session_ready",
            Self::PromptSubmitted => "prompt_submitted",
            Self::EventObserved => "event_observed",
            Self::UserAction => "user_action",
            Self::TimeoutTriggered => "timeout_triggered",
            Self::Finalized => "finalized",
        }
    }
}

/// Severity level for Timeline events and structured Execution Log lines (#5773).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimerRunEventLevel {
    Info,
    Warn,
    Error,
}

impl TimerRunEventLevel {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }

    pub fn parse_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "warn" | "warning" => Self::Warn,
            "error" | "err" => Self::Error,
            _ => Self::Info,
        }
    }
}

/// Honest reason why an Agent-local Run Timeline or Execution Log is unavailable.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimerRunObservabilityUnavailableReason {
    AgentOffline,
    PrunedLocally,
    NotFound,
    CapabilityUnavailable,
}

impl TimerRunObservabilityUnavailableReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AgentOffline => "agent_offline",
            Self::PrunedLocally => "pruned_locally",
            Self::NotFound => "not_found",
            Self::CapabilityUnavailable => "capability_unavailable",
        }
    }
}

/// Key-only/sanitized metadata entry attached to a [`TimerRunEvent`] (#5773).
/// Uses ordered `{ key, value }` rows so TypeScript codegen emits clean types.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerRunEventMetadataEntry {
    pub key: String,
    pub value: String,
}

/// One structured event inside an Agent-local Run Timeline (`0600`, max 64
/// events/run preserving head + tail with `truncated = true`, never stored in
/// Server SQLite).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerRunEvent {
    pub seq: u32,
    pub ts_ms: i64,
    pub stage: TimerRunEventStage,
    pub level: TimerRunEventLevel,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub metadata: Vec<TimerRunEventMetadataEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quiet_terminal_count: Option<u32>,
}

/// One sanitized structured line chunk from an Agent-local `<run_id>.log` (#5773).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerRunLogChunk {
    pub offset: u64,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ts: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<TimerRunEventLevel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// `server.timer.run-timeline` request (relayed on demand to assigned Agent).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerRunTimelinePayload {
    pub timer_id: String,
    pub run_id: String,
}

/// `server.timer.run-timeline` reply.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerRunTimelineResponsePayload {
    pub success: bool,
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<TimerRunObservabilityUnavailableReason>,
    #[serde(default)]
    pub events: Vec<TimerRunEvent>,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quiet_terminal_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<TimerErrorKind>,
}

/// `agent.timer.run-timeline` request.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentTimerRunTimelinePayload {
    pub timer_id: String,
    pub run_id: String,
}

/// `agent.timer.run-timeline` reply.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentTimerRunTimelineResponsePayload {
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<TimerRunObservabilityUnavailableReason>,
    #[serde(default)]
    pub events: Vec<TimerRunEvent>,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quiet_terminal_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// `server.timer.run-log` request (on-demand paginated/tail read relay).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerRunLogPayload {
    pub timer_id: String,
    pub run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor_offset: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_bytes: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tail_lines: Option<u32>,
}

/// `server.timer.run-log` reply.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerRunLogResponsePayload {
    pub success: bool,
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<TimerRunObservabilityUnavailableReason>,
    #[serde(default)]
    pub chunks: Vec<TimerRunLogChunk>,
    #[serde(default)]
    pub next_offset: u64,
    #[serde(default)]
    pub has_more: bool,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<TimerErrorKind>,
}

/// `agent.timer.run-log` request.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentTimerRunLogPayload {
    pub timer_id: String,
    pub run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor_offset: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_bytes: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tail_lines: Option<u32>,
}

/// `agent.timer.run-log` reply.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentTimerRunLogResponsePayload {
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<TimerRunObservabilityUnavailableReason>,
    #[serde(default)]
    pub chunks: Vec<TimerRunLogChunk>,
    #[serde(default)]
    pub next_offset: u64,
    #[serde(default)]
    pub has_more: bool,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

// ── Deterministic Validators ────────────────────────────────────────────

/// Canonical Timer ID validator: lowercase ASCII slug matching
/// `^[a-z0-9][a-z0-9._-]{0,63}$`.
pub fn validate_timer_id(timer_id: &str) -> Result<(), TimerValidationError> {
    if timer_id.is_empty() || timer_id.len() > TIMER_ID_MAX_CHARS {
        return Err(TimerValidationError::invalid(format!(
            "timer_id must be 1..={TIMER_ID_MAX_CHARS} ASCII characters"
        )));
    }
    let mut chars = timer_id.chars();
    let Some(first) = chars.next() else {
        return Err(TimerValidationError::invalid("timer_id must not be empty"));
    };
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return Err(TimerValidationError::invalid(
            "timer_id must start with a lowercase letter or digit",
        ));
    }
    if !chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))
    {
        return Err(TimerValidationError::invalid(
            "timer_id may contain only lowercase letters, digits, '.', '_' and '-'",
        ));
    }
    Ok(())
}

pub fn validate_timer_name(name: &str) -> Result<String, TimerValidationError> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(TimerValidationError::invalid(
            "Timer name must not be empty",
        ));
    }
    if trimmed.chars().count() > TIMER_NAME_MAX_CHARS {
        return Err(TimerValidationError::invalid(format!(
            "Timer name must be at most {TIMER_NAME_MAX_CHARS} characters"
        )));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(TimerValidationError::invalid(
            "Timer name must not contain control characters",
        ));
    }
    Ok(trimmed.to_string())
}

pub fn validate_timer_description(
    description: Option<&str>,
) -> Result<Option<String>, TimerValidationError> {
    let Some(desc) = description else {
        return Ok(None);
    };
    let trimmed = desc.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.chars().count() > TIMER_DESCRIPTION_MAX_CHARS {
        return Err(TimerValidationError::invalid(format!(
            "Timer description must be at most {TIMER_DESCRIPTION_MAX_CHARS} characters"
        )));
    }
    Ok(Some(trimmed.to_string()))
}

pub fn validate_timer_owner(owner: &TimerOwner) -> Result<(), TimerValidationError> {
    let id = owner.owner_id().trim();
    if id.is_empty() || id.chars().count() > TIMER_PROJECT_ID_MAX_CHARS {
        return Err(TimerValidationError::invalid(
            "Timer owner identifier must be non-empty and bounded",
        ));
    }
    Ok(())
}

/// Validates a portable 5-field cron expression (`min hour dom month dow`) and
/// rejects OS-specific aliases or malformed tokens.
pub fn validate_cron_expression(expr: &str) -> Result<(), TimerValidationError> {
    let trimmed = expr.trim();
    if trimmed.is_empty() || trimmed.len() > TIMER_CRON_MAX_CHARS {
        return Err(TimerValidationError::invalid(
            "cron expression must be non-empty and at most 128 bytes",
        ));
    }
    let fields: Vec<&str> = trimmed.split_whitespace().collect();
    if fields.len() != 5 {
        return Err(TimerValidationError::invalid(
            "cron expression must have exactly 5 fields (minute hour day-of-month month day-of-week)",
        ));
    }
    let specs: [(u32, u32, &str); 5] = [
        (0, 59, "minute"),
        (0, 23, "hour"),
        (1, 31, "day-of-month"),
        (1, 12, "month"),
        (0, 7, "day-of-week"),
    ];
    for (field, (min, max, label)) in fields.iter().zip(specs.iter()) {
        validate_cron_field(field, *min, *max, label)?;
    }
    Ok(())
}

fn validate_cron_field(
    field: &str,
    min: u32,
    max: u32,
    label: &str,
) -> Result<(), TimerValidationError> {
    if field.is_empty() {
        return Err(TimerValidationError::invalid(format!(
            "empty cron {label} field"
        )));
    }
    for part in field.split(',') {
        if part.is_empty() {
            return Err(TimerValidationError::invalid(format!(
                "empty list item in cron {label} field"
            )));
        }
        let (range_part, step_part) = match part.split_once('/') {
            Some((r, s)) => {
                if s.is_empty() || s.contains('/') {
                    return Err(TimerValidationError::invalid(format!(
                        "invalid step in cron {label} field: {part}"
                    )));
                }
                (r, Some(s))
            }
            None => (part, None),
        };
        if let Some(step) = step_part {
            let step_val: u32 = step.parse().map_err(|_| {
                TimerValidationError::invalid(format!("invalid step value in cron {label}: {step}"))
            })?;
            if step_val == 0 || step_val > (max - min + 1) {
                return Err(TimerValidationError::invalid(format!(
                    "cron {label} step out of range: {step_val}"
                )));
            }
        }
        if range_part == "*" {
            continue;
        }
        if let Some((start_s, end_s)) = range_part.split_once('-') {
            let start = parse_cron_num(start_s, min, max, label)?;
            let end = parse_cron_num(end_s, min, max, label)?;
            if start > end {
                return Err(TimerValidationError::invalid(format!(
                    "cron {label} range start {start} exceeds end {end}"
                )));
            }
        } else {
            let _ = parse_cron_num(range_part, min, max, label)?;
        }
    }
    Ok(())
}

fn parse_cron_num(raw: &str, min: u32, max: u32, label: &str) -> Result<u32, TimerValidationError> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(TimerValidationError::invalid(format!(
            "invalid cron {label} value: {raw}"
        )));
    }
    let val: u32 = raw.parse().map_err(|_| {
        TimerValidationError::invalid(format!("invalid cron {label} number: {raw}"))
    })?;
    if val < min || val > max {
        return Err(TimerValidationError::invalid(format!(
            "cron {label} value {val} out of range {min}..={max}"
        )));
    }
    Ok(val)
}

/// Validates an IANA timezone identifier against known canonical zones.
/// Rejects arbitrary strings, whitespace, control characters and unknown zones.
pub fn validate_timezone(timezone: &str) -> Result<(), TimerValidationError> {
    let tz = timezone.trim();
    if tz.is_empty() || tz.len() > TIMER_TIMEZONE_MAX_CHARS {
        return Err(TimerValidationError::invalid(
            "timezone must be non-empty and at most 64 bytes",
        ));
    }
    if KNOWN_IANA_TIMEZONES.binary_search(&tz).is_err() {
        return Err(TimerValidationError::invalid(format!(
            "unsupported or invalid IANA timezone: {tz}"
        )));
    }
    Ok(())
}

// Sorted canonical IANA timezone allowlist (subset covering all major global
// regions; strictly sorted for binary_search).
const KNOWN_IANA_TIMEZONES: &[&str] = &[
    "Africa/Cairo",
    "Africa/Johannesburg",
    "Africa/Lagos",
    "Africa/Nairobi",
    "America/Anchorage",
    "America/Argentina/Buenos_Aires",
    "America/Bogota",
    "America/Chicago",
    "America/Denver",
    "America/Halifax",
    "America/Los_Angeles",
    "America/Mexico_City",
    "America/New_York",
    "America/Phoenix",
    "America/Santiago",
    "America/Sao_Paulo",
    "America/Toronto",
    "America/Vancouver",
    "Asia/Bangkok",
    "Asia/Dhaka",
    "Asia/Dubai",
    "Asia/Ho_Chi_Minh",
    "Asia/Hong_Kong",
    "Asia/Jakarta",
    "Asia/Jerusalem",
    "Asia/Karachi",
    "Asia/Kolkata",
    "Asia/Kuala_Lumpur",
    "Asia/Manila",
    "Asia/Seoul",
    "Asia/Shanghai",
    "Asia/Singapore",
    "Asia/Taipei",
    "Asia/Tehran",
    "Asia/Tokyo",
    "Atlantic/Reykjavik",
    "Australia/Adelaide",
    "Australia/Brisbane",
    "Australia/Melbourne",
    "Australia/Perth",
    "Australia/Sydney",
    "Etc/GMT",
    "Etc/UTC",
    "Europe/Amsterdam",
    "Europe/Athens",
    "Europe/Berlin",
    "Europe/Brussels",
    "Europe/Copenhagen",
    "Europe/Dublin",
    "Europe/Helsinki",
    "Europe/Istanbul",
    "Europe/Lisbon",
    "Europe/London",
    "Europe/Madrid",
    "Europe/Moscow",
    "Europe/Oslo",
    "Europe/Paris",
    "Europe/Prague",
    "Europe/Rome",
    "Europe/Stockholm",
    "Europe/Vienna",
    "Europe/Warsaw",
    "Europe/Zurich",
    "GMT",
    "Pacific/Auckland",
    "Pacific/Honolulu",
    "UTC",
];

pub fn validate_timer_schedule(schedule: &TimerSchedule) -> Result<(), TimerValidationError> {
    match schedule {
        TimerSchedule::Once { run_at_ms } => {
            if *run_at_ms <= 0 {
                return Err(TimerValidationError::invalid(
                    "once schedule run_at_ms must be a positive epoch millisecond timestamp",
                ));
            }
        }
        TimerSchedule::Interval {
            every_seconds,
            start_at_ms,
        } => {
            if *every_seconds < TIMER_MIN_INTERVAL_SECONDS
                || *every_seconds > TIMER_MAX_INTERVAL_SECONDS
            {
                return Err(TimerValidationError::invalid(format!(
                    "interval every_seconds must be in {TIMER_MIN_INTERVAL_SECONDS}..={TIMER_MAX_INTERVAL_SECONDS}"
                )));
            }
            if let Some(start) = start_at_ms {
                if *start <= 0 {
                    return Err(TimerValidationError::invalid(
                        "interval start_at_ms must be positive when specified",
                    ));
                }
            }
        }
        TimerSchedule::Cron {
            expression,
            timezone,
        } => {
            validate_cron_expression(expression)?;
            validate_timezone(timezone)?;
        }
    }
    Ok(())
}

pub fn validate_placement_policy(
    policy: &TimerPlacementPolicy,
) -> Result<(), TimerValidationError> {
    match policy {
        TimerPlacementPolicy::Agent { agent_id } => {
            validate_non_empty_bounded(agent_id, TIMER_AGENT_ID_MAX_CHARS, "placement.agent_id")
        }
        TimerPlacementPolicy::SessionAffinity {
            agent_id,
            session_name,
            instance_id,
        } => {
            validate_non_empty_bounded(agent_id, TIMER_AGENT_ID_MAX_CHARS, "placement.agent_id")?;
            validate_non_empty_bounded(
                session_name,
                TIMER_SESSION_NAME_MAX_CHARS,
                "placement.session_name",
            )?;
            validate_non_empty_bounded(
                instance_id,
                TIMER_INSTANCE_ID_MAX_CHARS,
                "placement.instance_id",
            )
        }
        TimerPlacementPolicy::ProjectLocationAffinity {
            project_id,
            location_id,
            checkout_mode: _,
            agent_id,
            path,
        } => {
            validate_non_empty_bounded(
                project_id,
                TIMER_PROJECT_ID_MAX_CHARS,
                "placement.project_id",
            )?;
            if let Some(loc_id) = location_id {
                if !crate::contracts::project::v1::is_valid_location_id(loc_id) {
                    return Err(TimerValidationError::invalid(
                        "placement.location_id must be a valid loc-<uuid> identifier",
                    ));
                }
            }
            if let Some(agent_id) = agent_id {
                validate_non_empty_bounded(
                    agent_id,
                    TIMER_AGENT_ID_MAX_CHARS,
                    "placement.agent_id",
                )?;
            }
            if let Some(path) = path {
                validate_non_empty_bounded(path, TIMER_PATH_MAX_CHARS, "placement.path")?;
            }
            Ok(())
        }
    }
}

pub fn validate_execution_policy(
    policy: &TimerExecutionPolicy,
) -> Result<(), TimerValidationError> {
    if let TimerConnectivityMode::OfflineAllowed { lease_ttl_seconds } = policy.connectivity_mode {
        if lease_ttl_seconds == 0 || lease_ttl_seconds > TIMER_MAX_OFFLINE_LEASE_TTL_SECONDS {
            return Err(TimerValidationError::invalid(format!(
                "offline_allowed lease_ttl_seconds must be in 1..={TIMER_MAX_OFFLINE_LEASE_TTL_SECONDS}"
            )));
        }
    }
    match policy.overlap {
        TimerOverlapPolicy::Skip => {}
        TimerOverlapPolicy::Queue { max_depth } => {
            if max_depth == 0 || max_depth > TIMER_MAX_QUEUE_DEPTH {
                return Err(TimerValidationError::invalid(format!(
                    "overlap queue max_depth must be in 1..={TIMER_MAX_QUEUE_DEPTH}"
                )));
            }
        }
        TimerOverlapPolicy::BoundedCatchUp { max_catch_up } => {
            if max_catch_up == 0 || max_catch_up > TIMER_MAX_CATCH_UP {
                return Err(TimerValidationError::invalid(format!(
                    "overlap bounded_catch_up max_catch_up must be in 1..={TIMER_MAX_CATCH_UP}"
                )));
            }
        }
    }
    if policy.timeout_seconds < TIMER_MIN_TIMEOUT_SECONDS
        || policy.timeout_seconds > TIMER_MAX_TIMEOUT_SECONDS
    {
        return Err(TimerValidationError::invalid(format!(
            "timeout_seconds must be in {TIMER_MIN_TIMEOUT_SECONDS}..={TIMER_MAX_TIMEOUT_SECONDS}"
        )));
    }
    if policy.max_retries > TIMER_MAX_RETRIES_LIMIT {
        return Err(TimerValidationError::invalid(format!(
            "max_retries must be at most {TIMER_MAX_RETRIES_LIMIT}"
        )));
    }
    Ok(())
}

/// Validates a [`TimerExecutorBinding`] and rejects embedded raw secrets or
/// oversized/non-object config blobs.
pub fn validate_executor_binding(
    binding: &TimerExecutorBinding,
) -> Result<(), TimerValidationError> {
    let exec_type = binding.executor_type.trim();
    if exec_type.is_empty()
        || exec_type.len() > TIMER_EXECUTOR_TYPE_MAX_CHARS
        || !exec_type.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-' | b'.')
        })
    {
        return Err(TimerValidationError::invalid(
            "executor_type must be a non-empty lowercase identifier",
        ));
    }
    if binding.executor_version == 0 {
        return Err(TimerValidationError::invalid(
            "executor_version must be >= 1",
        ));
    }
    if binding.config_revision == 0 {
        return Err(TimerValidationError::invalid(
            "config_revision must be >= 1",
        ));
    }
    if !binding.config.is_object() {
        return Err(TimerValidationError::invalid(
            "executor config must be a JSON object",
        ));
    }
    let serialized = serde_json::to_vec(&binding.config)
        .map_err(|_| TimerValidationError::invalid("executor config is not serializable"))?;
    if serialized.len() > TIMER_CONFIG_MAX_BYTES {
        return Err(TimerValidationError::invalid(format!(
            "executor config exceeds {TIMER_CONFIG_MAX_BYTES} byte limit"
        )));
    }
    reject_raw_secrets(&binding.config, "executor.config")?;
    // Strictly validate built-in multi-execution bindings (#5771) while
    // keeping unknown future executor types extensible on ExecutorRegistry.
    if exec_type == WORKER_EXECUTOR_TYPE && binding.executor_version == WORKER_EXECUTOR_VERSION {
        let _ = validate_worker_execution_config(&binding.config)?;
    } else if exec_type == SESSION_SUBMIT_EXECUTOR_TYPE
        && binding.executor_version == SESSION_SUBMIT_EXECUTOR_VERSION
    {
        let _ = validate_session_submit_execution_config(&binding.config)?;
    }
    Ok(())
}

/// Strictly validate `worker_execution` v1 config JSON (#5771).
/// Rejects `model`, `account_ref` (#170 ENV owns them), unknown keys,
/// invalid `version_mode`/`pinned_revision` pairs, bad `work_ref`, and raw
/// secrets.
pub fn validate_worker_execution_config(
    raw: &Value,
) -> Result<WorkerExecutionConfig, TimerValidationError> {
    reject_forbidden_worker_fields(raw).map_err(|e| TimerValidationError::invalid(e.message))?;
    let cfg: WorkerExecutionConfig = serde_json::from_value(raw.clone()).map_err(|e| {
        TimerValidationError::invalid(format!("invalid worker_execution config: {e}"))
    })?;
    validate_worker_id(&cfg.worker_id).map_err(|e| TimerValidationError::invalid(e.message))?;
    match (cfg.version_mode, cfg.pinned_revision) {
        (WorkerVersionMode::Pinned, Some(rev)) if rev >= 1 => {}
        (WorkerVersionMode::Pinned, _) => {
            return Err(TimerValidationError::invalid(
                "worker_execution version_mode `pinned` requires pinned_revision >= 1",
            ));
        }
        (WorkerVersionMode::FollowLatest, Some(_)) => {
            return Err(TimerValidationError::invalid(
                "worker_execution version_mode `follow_latest` must not specify pinned_revision",
            ));
        }
        (WorkerVersionMode::FollowLatest, None) => {}
    }
    if let Some(work_ref) = &cfg.work_ref {
        validate_worker_work_ref(work_ref).map_err(|e| TimerValidationError::invalid(e.message))?;
    }
    if let Some(extra) = cfg.extra_prompt.as_deref() {
        if extra.chars().count() > WORKER_EXTRA_PROMPT_MAX_CHARS {
            return Err(TimerValidationError::invalid(format!(
                "worker_execution extra_prompt must be at most {WORKER_EXTRA_PROMPT_MAX_CHARS} characters"
            )));
        }
        reject_raw_secrets(
            &Value::String(extra.to_string()),
            "executor.config.extra_prompt",
        )?;
    }
    Ok(cfg)
}

/// Strictly validate `session_submit_execution` v1 config JSON (#5771).
/// Rejects `model`, `account_ref` (#170 ENV owns them), unknown keys,
/// `cleanup_policy`, empty prompt/targets, bad `work_ref`, and raw secrets.
pub fn validate_session_submit_execution_config(
    raw: &Value,
) -> Result<SessionSubmitExecutionConfig, TimerValidationError> {
    reject_forbidden_worker_fields(raw).map_err(|e| TimerValidationError::invalid(e.message))?;
    let cfg: SessionSubmitExecutionConfig = serde_json::from_value(raw.clone()).map_err(|e| {
        TimerValidationError::invalid(format!("invalid session_submit_execution config: {e}"))
    })?;
    validate_non_empty_bounded(
        &cfg.target_session,
        SESSION_EXECUTOR_REF_MAX_CHARS,
        "target_session",
    )?;
    validate_non_empty_bounded(
        &cfg.target_instance_id,
        SESSION_EXECUTOR_REF_MAX_CHARS,
        "target_instance_id",
    )?;
    if let Some(conv) = cfg.expected_conversation_id.as_deref() {
        validate_non_empty_bounded(
            conv,
            SESSION_EXECUTOR_REF_MAX_CHARS,
            "expected_conversation_id",
        )?;
        reject_raw_secrets(
            &Value::String(conv.to_string()),
            "executor.config.expected_conversation_id",
        )?;
    }
    let prompt = cfg.prompt.trim();
    if prompt.is_empty() {
        return Err(TimerValidationError::invalid(
            "session_submit_execution prompt must not be empty",
        ));
    }
    if prompt.chars().count() > SESSION_EXECUTOR_PROMPT_MAX_CHARS {
        return Err(TimerValidationError::invalid(format!(
            "session_submit_execution prompt must be at most {SESSION_EXECUTOR_PROMPT_MAX_CHARS} characters"
        )));
    }
    reject_raw_secrets(&Value::String(cfg.prompt.clone()), "executor.config.prompt")?;
    if let Some(work_ref) = &cfg.work_ref {
        validate_worker_work_ref(work_ref).map_err(|e| TimerValidationError::invalid(e.message))?;
    }
    Ok(cfg)
}

/// Validates an execution authorization lease (#3809).
pub fn validate_execution_lease(lease: &TimerExecutionLease) -> Result<(), TimerValidationError> {
    validate_timer_id(&lease.timer_id)?;
    validate_non_empty_bounded(&lease.agent_id, TIMER_AGENT_ID_MAX_CHARS, "agent_id")?;
    if lease.epoch == 0 {
        return Err(TimerValidationError::invalid("lease.epoch must be >= 1"));
    }
    if lease.desired_revision == 0 {
        return Err(TimerValidationError::invalid(
            "lease.desired_revision must be >= 1",
        ));
    }
    if lease.expires_at_ms <= lease.issued_at_ms {
        return Err(TimerValidationError::invalid(
            "lease.expires_at_ms must be greater than lease.issued_at_ms",
        ));
    }
    if let TimerConnectivityMode::OfflineAllowed { lease_ttl_seconds } = lease.mode {
        if lease_ttl_seconds == 0 || lease_ttl_seconds > TIMER_MAX_OFFLINE_LEASE_TTL_SECONDS {
            return Err(TimerValidationError::invalid(format!(
                "offline lease_ttl_seconds must be in 1..={TIMER_MAX_OFFLINE_LEASE_TTL_SECONDS}"
            )));
        }
        let max_ms = i64::try_from(lease_ttl_seconds.saturating_mul(1000)).unwrap_or(i64::MAX);
        if lease.expires_at_ms.saturating_sub(lease.issued_at_ms) > max_ms {
            return Err(TimerValidationError::invalid(
                "lease duration exceeds declared offline lease_ttl_seconds",
            ));
        }
    }
    Ok(())
}

/// Validates a sanitized [`TimerRunRecord`] before persistence/projection (#3809).
/// Refuses claims of `exactly_once_guaranteed == true`, embedded raw secrets,
/// and oversized strings.
pub fn validate_timer_run_record(record: &TimerRunRecord) -> Result<(), TimerValidationError> {
    validate_non_empty_bounded(&record.run_id, TIMER_RUN_ID_MAX_CHARS, "run_id")?;
    validate_timer_id(&record.timer_id)?;
    validate_non_empty_bounded(&record.agent_id, TIMER_AGENT_ID_MAX_CHARS, "agent_id")?;
    validate_non_empty_bounded(
        &record.idempotency_key,
        TIMER_IDEMPOTENCY_KEY_MAX_CHARS,
        "idempotency_key",
    )?;
    validate_non_empty_bounded(
        &record.executor_type,
        TIMER_EXECUTOR_TYPE_MAX_CHARS,
        "executor_type",
    )?;
    if record.epoch == 0 || record.desired_revision == 0 || record.config_revision == 0 {
        return Err(TimerValidationError::invalid(
            "run epoch, desired_revision, and config_revision must be >= 1",
        ));
    }
    if record.executor_version == 0 {
        return Err(TimerValidationError::invalid(
            "run executor_version must be >= 1",
        ));
    }
    if record.exactly_once_guaranteed {
        return Err(TimerValidationError::invalid(
            "Timer runs must never claim exactly_once_guaranteed=true",
        ));
    }
    if let Some(summary) = &record.result_summary {
        if summary.chars().count() > TIMER_SUMMARY_MAX_CHARS {
            return Err(TimerValidationError::invalid(format!(
                "result_summary must be at most {TIMER_SUMMARY_MAX_CHARS} characters"
            )));
        }
        reject_raw_secrets(&Value::String(summary.clone()), "run.result_summary")?;
    }
    if let Some(reason) = &record.error_reason {
        if reason.chars().count() > TIMER_SUMMARY_MAX_CHARS {
            return Err(TimerValidationError::invalid(format!(
                "error_reason must be at most {TIMER_SUMMARY_MAX_CHARS} characters"
            )));
        }
        reject_raw_secrets(&Value::String(reason.clone()), "run.error_reason")?;
    }
    if let Some(result_ref) = &record.result_ref {
        if result_ref.chars().count() > TIMER_SUMMARY_MAX_CHARS {
            return Err(TimerValidationError::invalid(format!(
                "result_ref must be at most {TIMER_SUMMARY_MAX_CHARS} characters"
            )));
        }
        reject_raw_secrets(&Value::String(result_ref.clone()), "run.result_ref")?;
    }
    for (field, val) in [
        ("run.session_name", &record.session_name),
        ("run.session_instance_id", &record.session_instance_id),
        ("run.provider_id", &record.provider_id),
        ("run.conversation_id", &record.conversation_id),
        ("run.native_turn_ref", &record.native_turn_ref),
        ("run.event_cursor", &record.event_cursor),
        ("run.business_outcome", &record.business_outcome),
        ("run.attention_reason", &record.attention_reason),
        ("run.worker_id", &record.worker_id),
        ("run.runtime_instance_id", &record.runtime_instance_id),
        ("run.work_ref", &record.work_ref),
    ] {
        if let Some(text) = val {
            if text.chars().count() > TIMER_SUMMARY_MAX_CHARS {
                return Err(TimerValidationError::invalid(format!(
                    "{field} must be at most {TIMER_SUMMARY_MAX_CHARS} characters"
                )));
            }
            reject_raw_secrets(&Value::String(text.clone()), field)?;
        }
    }
    Ok(())
}

/// Validates a typed [`SessionExecutorConfig`] against capability matrix,
/// cross-project ownership, secret hygiene, and mode invariants (#5675).
pub fn validate_session_executor_config(
    config: &SessionExecutorConfig,
    owner_kind: &str,
    owner_id: &str,
) -> Result<(), TimerValidationError> {
    let prompt = config.prompt.trim();
    if prompt.is_empty() {
        return Err(TimerValidationError::invalid(
            "session executor prompt must not be empty",
        ));
    }
    if prompt.chars().count() > SESSION_EXECUTOR_PROMPT_MAX_CHARS {
        return Err(TimerValidationError::invalid(format!(
            "session executor prompt must be at most {SESSION_EXECUTOR_PROMPT_MAX_CHARS} characters"
        )));
    }
    reject_raw_secrets(&Value::String(config.prompt.clone()), "config.prompt")?;
    for (name, val) in [
        ("target_session", &config.target_session),
        ("target_instance_id", &config.target_instance_id),
        ("expected_conversation_id", &config.expected_conversation_id),
        ("project_id", &config.project_id),
        ("location_id", &config.location_id),
        ("workspace_template", &config.workspace_template),
        ("provider_id", &config.provider_id),
        ("model", &config.model),
        ("account_ref", &config.account_ref),
        ("env_profile", &config.env_profile),
        ("sandbox_profile", &config.sandbox_profile),
    ] {
        if let Some(s) = val {
            validate_non_empty_bounded(s, SESSION_EXECUTOR_REF_MAX_CHARS, name)?;
            reject_raw_secrets(&Value::String(s.clone()), &format!("config.{name}"))?;
        }
    }

    match config.mode {
        SessionExecutorMode::ExistingSession => {
            if config.target_session.is_none() || config.target_instance_id.is_none() {
                return Err(TimerValidationError::invalid(
                    "existing_session mode requires both target_session and target_instance_id",
                ));
            }
            if config.cleanup_policy == SessionCleanupPolicy::ReclaimOnSuccess {
                return Err(TimerValidationError::invalid(
                    "existing_session mode borrows an existing Session and cannot use reclaim_on_success",
                ));
            }
            if let Some(provider_id) = &config.provider_id {
                if supported_provider_capabilities(provider_id).is_none() {
                    return Err(TimerValidationError::invalid(format!(
                        "unsupported provider_id `{provider_id}` for session v1 executor"
                    )));
                }
            }
        }
        SessionExecutorMode::NewSession => {
            let Some(project_id) = config.project_id.as_deref() else {
                return Err(TimerValidationError::invalid(
                    "new_session mode requires project_id",
                ));
            };
            if owner_kind == "project" && project_id != owner_id {
                return Err(TimerValidationError {
                    kind: TimerErrorKind::Unauthorized,
                    message: format!(
                        "cross-project session creation refused: timer owner project `{owner_id}` cannot target `{project_id}`"
                    ),
                });
            }
            let Some(provider_id) = config.provider_id.as_deref() else {
                return Err(TimerValidationError::invalid(
                    "new_session mode requires provider_id",
                ));
            };
            let Some(caps) = supported_provider_capabilities(provider_id) else {
                return Err(TimerValidationError::invalid(format!(
                    "unsupported provider_id `{provider_id}` for session v1 executor"
                )));
            };
            if config.sandbox_profile.is_some() && !caps.supports_sandbox_override {
                return Err(TimerValidationError::invalid(format!(
                    "provider `{provider_id}` does not support sandbox_profile override"
                )));
            }
            if config.model.is_some() && !caps.supports_model_override {
                return Err(TimerValidationError::invalid(format!(
                    "provider `{provider_id}` does not support model override"
                )));
            }
            if config.account_ref.is_some() && !caps.supports_account_ref {
                return Err(TimerValidationError::invalid(format!(
                    "provider `{provider_id}` does not support account_ref override"
                )));
            }
            if config.permission_scope == SessionPermissionScope::ReadOnly
                && !caps.supports_read_only_enforcement
            {
                return Err(TimerValidationError::invalid(format!(
                    "provider `{provider_id}` cannot enforce read_only permission scope"
                )));
            }
        }
    }
    Ok(())
}

fn validate_non_empty_bounded(
    value: &str,
    max_chars: usize,
    field: &str,
) -> Result<(), TimerValidationError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(TimerValidationError::invalid(format!(
            "{field} must not be empty"
        )));
    }
    if trimmed.chars().count() > max_chars {
        return Err(TimerValidationError::invalid(format!(
            "{field} must be at most {max_chars} characters"
        )));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(TimerValidationError::invalid(format!(
            "{field} must not contain control characters"
        )));
    }
    Ok(())
}

fn reject_raw_secrets(value: &Value, path: &str) -> Result<(), TimerValidationError> {
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                let lower = k.to_ascii_lowercase();
                if matches!(
                    lower.as_str(),
                    "password"
                        | "secret"
                        | "api_key"
                        | "apikey"
                        | "access_token"
                        | "auth_token"
                        | "private_key"
                        | "authorization"
                        | "bearer"
                        | "client_secret"
                        | "raw_command"
                        | "shell_command"
                ) {
                    return Err(TimerValidationError::invalid(format!(
                        "raw credential or forbidden key `{k}` is not permitted in {path}"
                    )));
                }
                reject_raw_secrets(v, &format!("{path}.{k}"))?;
            }
        }
        Value::Array(items) => {
            for (idx, item) in items.iter().enumerate() {
                reject_raw_secrets(item, &format!("{path}[{idx}]"))?;
            }
        }
        Value::String(s) => {
            for prefix in SECRET_TOKEN_PREFIXES {
                if s.contains(prefix) {
                    return Err(TimerValidationError::invalid(format!(
                        "raw credential pattern detected in {path}"
                    )));
                }
            }
        }
        _ => {}
    }
    Ok(())
}

/// Canonical credential token prefixes redacted on write & read and rejected
/// in sanitized wire contracts (#3809 / #5773).
pub const SECRET_TOKEN_PREFIXES: &[&str] = &[
    "sk-",
    "ghp_",
    "github_pat_",
    "glpat-",
    "xoxb-",
    "xoxp-",
    "AKIA",
];

/// Forbidden metadata/config key names whose values must never be persisted or
/// surfaced in Timelines, Execution Logs, or Server summaries.
pub fn is_forbidden_secret_key(key: &str) -> bool {
    matches!(
        key.trim().to_ascii_lowercase().as_str(),
        "password"
            | "secret"
            | "api_key"
            | "apikey"
            | "access_token"
            | "auth_token"
            | "private_key"
            | "authorization"
            | "bearer"
            | "client_secret"
            | "raw_command"
            | "shell_command"
    )
}

const SECRET_ASSIGNMENT_KEYS: &[&str] = &[
    "password",
    "secret",
    "api_key",
    "apikey",
    "access_token",
    "auth_token",
    "private_key",
    "client_secret",
    "authorization",
];

/// Redact known credential token prefixes, `Bearer <token>` segments, and
/// `key=value` / `key: value` secret assignments with `[REDACTED]` (#5773).
/// Applied on both write and read paths for Agent-local Timelines and Logs as
/// well as Server-bound 3-line failure summaries.
pub fn redact_secret_patterns(input: &str) -> String {
    let mut out = input.to_string();

    // 1. Token prefixes (`sk-...`, `ghp_...`, `AKIA...`, etc.).
    for prefix in SECRET_TOKEN_PREFIXES {
        let mut search_from = 0usize;
        while search_from < out.len() {
            let Some(rel) = out[search_from..].find(prefix) else {
                break;
            };
            let idx = search_from + rel;
            let end = out[idx..]
                .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ';' | ')'))
                .map_or(out.len(), |offset| idx + offset);
            out.replace_range(idx..end, "[REDACTED]");
            search_from = idx + "[REDACTED]".len();
        }
    }

    // 2. Case-insensitive `Bearer <token>`.
    out = redact_bearer_tokens(&out);

    // 3. Case-insensitive `secret_key=<value>` / `secret_key: <value>`.
    for key in SECRET_ASSIGNMENT_KEYS {
        out = redact_key_assignments(&out, key);
    }

    out
}

fn redact_bearer_tokens(input: &str) -> String {
    let mut result = String::with_capacity(input.len());
    let mut cursor = 0usize;
    let lower = input.to_ascii_lowercase();
    let needle = "bearer ";
    while cursor < input.len() {
        let Some(rel) = lower[cursor..].find(needle) else {
            result.push_str(&input[cursor..]);
            break;
        };
        let match_start = cursor + rel;
        let is_word_start = match_start == 0
            || !input[..match_start]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        let token_start = match_start + needle.len();
        if !is_word_start || token_start >= input.len() {
            result.push_str(&input[cursor..token_start]);
            cursor = token_start;
            continue;
        }
        result.push_str(&input[cursor..token_start]);
        let trimmed_offset = input[token_start..]
            .find(|c: char| !c.is_whitespace())
            .unwrap_or(0);
        let val_start = token_start + trimmed_offset;
        result.push_str(&input[token_start..val_start]);
        let val_end = input[val_start..]
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ';'))
            .map_or(input.len(), |off| val_start + off);
        if val_end > val_start {
            result.push_str("[REDACTED]");
            cursor = val_end;
        } else {
            cursor = val_start;
        }
    }
    result
}

fn redact_key_assignments(input: &str, key: &str) -> String {
    let mut result = String::with_capacity(input.len());
    let mut cursor = 0usize;
    let lower = input.to_ascii_lowercase();
    while cursor < input.len() {
        let Some(rel) = lower[cursor..].find(key) else {
            result.push_str(&input[cursor..]);
            break;
        };
        let match_start = cursor + rel;
        let after_key = match_start + key.len();
        let is_word_start = match_start == 0
            || !input[..match_start]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        let rest = &input[after_key..];
        let sep_len = if let Some(after_eq) = rest.strip_prefix('=') {
            if after_eq.is_empty() {
                0
            } else {
                1
            }
        } else if let Some(after_colon) = rest.strip_prefix(':') {
            if after_colon.starts_with(' ') || !after_colon.is_empty() {
                1
            } else {
                0
            }
        } else {
            0
        };
        if !is_word_start || sep_len == 0 {
            result.push_str(&input[cursor..after_key]);
            cursor = after_key;
            continue;
        }
        let val_region_start = after_key + sep_len;
        let ws_len = input[val_region_start..]
            .find(|c: char| !c.is_whitespace() || c == '\n')
            .unwrap_or(0);
        let val_start = val_region_start + ws_len;
        result.push_str(&input[cursor..val_start]);
        if input[val_start..].starts_with('\n') || val_start >= input.len() {
            cursor = val_start;
            continue;
        }
        // Handle quoted value or unquoted token.
        let val_end = if let Some(q) = input[val_start..]
            .chars()
            .next()
            .filter(|c| *c == '"' || *c == '\'')
        {
            let inner = val_start + q.len_utf8();
            input[inner..]
                .find(q)
                .map_or(input.len(), |off| inner + off + q.len_utf8())
        } else {
            input[val_start..]
                .find(|c: char| c.is_whitespace() || matches!(c, ',' | ';'))
                .map_or(input.len(), |off| val_start + off)
        };
        if val_end > val_start {
            result.push_str("[REDACTED]");
            cursor = val_end;
        } else {
            cursor = val_start;
        }
    }
    result
}

/// Validate a `server.timer.run-timeline` or `agent.timer.run-timeline` request.
pub fn validate_timer_run_timeline_payload(
    timer_id: &str,
    run_id: &str,
) -> Result<(), TimerValidationError> {
    validate_timer_id(timer_id)?;
    validate_non_empty_bounded(run_id, TIMER_RUN_ID_MAX_CHARS, "run_id")
}

/// Validate a `server.timer.run-log` or `agent.timer.run-log` request.
pub fn validate_timer_run_log_payload(
    timer_id: &str,
    run_id: &str,
    limit_bytes: Option<u32>,
    tail_lines: Option<u32>,
) -> Result<(), TimerValidationError> {
    validate_timer_id(timer_id)?;
    validate_non_empty_bounded(run_id, TIMER_RUN_ID_MAX_CHARS, "run_id")?;
    if let Some(limit) = limit_bytes {
        if limit == 0 || limit > TIMER_LOG_MAX_LIMIT_BYTES {
            return Err(TimerValidationError::invalid(format!(
                "limit_bytes must be in 1..={TIMER_LOG_MAX_LIMIT_BYTES}"
            )));
        }
    }
    if let Some(tail) = tail_lines {
        if tail == 0 || tail > TIMER_LOG_MAX_TAIL_LINES {
            return Err(TimerValidationError::invalid(format!(
                "tail_lines must be in 1..={TIMER_LOG_MAX_TAIL_LINES}"
            )));
        }
    }
    Ok(())
}

/// Validate a [`TimerRunEvent`] for size, metadata count, forbidden keys, and
/// raw credential patterns (#5773).
pub fn validate_timer_run_event(event: &TimerRunEvent) -> Result<(), TimerValidationError> {
    if event.summary.trim().is_empty() {
        return Err(TimerValidationError::invalid(
            "timeline event summary must not be empty",
        ));
    }
    if event.summary.chars().count() > TIMER_TIMELINE_SUMMARY_MAX_CHARS {
        return Err(TimerValidationError::invalid(format!(
            "timeline event summary must be at most {TIMER_TIMELINE_SUMMARY_MAX_CHARS} characters"
        )));
    }
    reject_raw_secrets(&Value::String(event.summary.clone()), "event.summary")?;
    if event.metadata.len() > TIMER_TIMELINE_METADATA_MAX_KEYS {
        return Err(TimerValidationError::invalid(format!(
            "timeline event metadata must have at most {TIMER_TIMELINE_METADATA_MAX_KEYS} entries"
        )));
    }
    for entry in &event.metadata {
        validate_non_empty_bounded(&entry.key, TIMER_EXECUTOR_TYPE_MAX_CHARS, "metadata.key")?;
        if is_forbidden_secret_key(&entry.key) {
            return Err(TimerValidationError::invalid(format!(
                "forbidden secret metadata key `{}` is not permitted in timeline event",
                entry.key
            )));
        }
        if entry.value.chars().count() > TIMER_TIMELINE_METADATA_VALUE_MAX_CHARS {
            return Err(TimerValidationError::invalid(format!(
                "timeline event metadata value for `{}` exceeds {TIMER_TIMELINE_METADATA_VALUE_MAX_CHARS} characters",
                entry.key
            )));
        }
        reject_raw_secrets(
            &Value::String(entry.value.clone()),
            &format!("event.metadata.{}", entry.key),
        )?;
    }
    Ok(())
}
