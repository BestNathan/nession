//! Shared closed `#5819`-compliant schema types, fail-closed `#170` ENV
//! ownership guards, and error mappers for the 5 Worker and 13 Timer MCP
//! tools (`#5884`).
//!
//! All input and output structs here use closed shapes (`deny_unknown_fields`,
//! zero `serde_json::Value` / open `any`, zero unresolved `$ref`/`$defs`, zero
//! `oneOf`/`const`/nested `anyOf`) with explicit doc comments on every field.

use nession_protocol::contracts::project::v1::LocationCheckoutMode;
use nession_protocol::contracts::timer::v1::{
    validate_execution_policy, validate_executor_binding, validate_placement_policy,
    validate_timer_description, validate_timer_name, validate_timer_schedule,
    SessionExecutorConfig, SessionSubmitExecutionConfig, TimerAssignment, TimerConnectivityMode,
    TimerDefinition, TimerDeploymentStatus, TimerErrorKind, TimerExecutionPolicy,
    TimerExecutorBinding, TimerMissedSlotPolicy, TimerMissingTargetPolicy, TimerOverlapPolicy,
    TimerOwner, TimerPlacementPolicy, TimerRunEvent, TimerRunEventLevel,
    TimerRunEventMetadataEntry, TimerRunEventStage, TimerRunLogChunk, TimerRunRecord,
    TimerRunStatus, TimerSchedule, TimerSessionCleanupStatus, TimerSummary, TimerTriggerSource,
    WorkerExecutionConfig, WorkerVersionMode, SESSION_EXECUTOR_TYPE, SESSION_SUBMIT_EXECUTOR_TYPE,
    SESSION_SUBMIT_EXECUTOR_VERSION, WORKER_EXECUTOR_TYPE, WORKER_EXECUTOR_VERSION,
};
use nession_protocol::contracts::worker::v1::{
    reject_forbidden_worker_fields, SessionWorkerProvenance, WorkerCleanupPolicy, WorkerDefinition,
    WorkerEnvSelection, WorkerErrorKind, WorkerLaunchMode, WorkerPermissionScope, WorkerProviderId,
    WorkerTarget, WorkerWorkRef, WorkerWorkRefKind, WorkerWorkSessionBindingReceipt,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::{ToolError, ToolErrorKind};
use crate::tool::{input_schema_for, schema_for};

// ── Fail-closed guards & error mapping ──────────────────────────────────

/// Reject `#170` ENV-owned fields (`model`, `account_ref`) anywhere inside raw
/// tool arguments before serde deserialization can obscure the error reason.
pub(crate) fn reject_forbidden_env_owned_fields(raw: &Map<String, Value>) -> Result<(), ToolError> {
    let value = Value::Object(raw.clone());
    reject_forbidden_worker_fields(&value).map_err(|err| {
        ToolError::with_reason(
            ToolErrorKind::InvalidArgument,
            "forbidden_field",
            err.message,
        )
    })
}

/// Map a `server.worker.*` refusal into the canonical MCP [`ToolError`].
pub(crate) fn map_worker_error(
    error_kind: Option<WorkerErrorKind>,
    current_revision: Option<u64>,
    error: Option<String>,
    fallback: &str,
) -> ToolError {
    let message = error.unwrap_or_else(|| fallback.to_string());
    let mut err = match error_kind {
        Some(WorkerErrorKind::Invalid) => ToolError::invalid_argument(message),
        Some(WorkerErrorKind::ForbiddenField) => {
            ToolError::with_reason(ToolErrorKind::InvalidArgument, "forbidden_field", message)
        }
        Some(WorkerErrorKind::NotFound) => ToolError::not_found(message),
        Some(WorkerErrorKind::Duplicate) => {
            ToolError::with_reason(ToolErrorKind::Conflict, "duplicate", message)
        }
        Some(WorkerErrorKind::RevisionConflict) => {
            ToolError::with_reason(ToolErrorKind::Conflict, "revision_conflict", message)
        }
        Some(WorkerErrorKind::Unauthorized) => {
            ToolError::with_reason(ToolErrorKind::Unavailable, "unauthorized", message)
        }
        Some(WorkerErrorKind::Unavailable) => ToolError::unavailable(message),
        Some(WorkerErrorKind::WorkUnresolvable) => {
            ToolError::with_reason(ToolErrorKind::Unavailable, "work_unresolvable", message)
        }
        Some(WorkerErrorKind::SandboxRefused) => {
            ToolError::with_reason(ToolErrorKind::InvalidArgument, "sandbox_refused", message)
        }
        None => ToolError::backend(message),
    };
    if let Some(rev) = current_revision {
        err = err.with_current_revision(rev);
    }
    err
}

/// Map a `server.timer.*` refusal into the canonical MCP [`ToolError`].
pub(crate) fn map_timer_error(
    error_kind: Option<TimerErrorKind>,
    error: Option<String>,
    fallback: &str,
) -> ToolError {
    let message = error.unwrap_or_else(|| fallback.to_string());
    let mut err = match error_kind {
        Some(TimerErrorKind::Invalid) => ToolError::invalid_argument(message),
        Some(TimerErrorKind::NotFound) => ToolError::not_found(message),
        Some(TimerErrorKind::Duplicate) => {
            ToolError::with_reason(ToolErrorKind::Conflict, "duplicate", message)
        }
        Some(TimerErrorKind::RevisionConflict) => {
            let mut mapped = ToolError::with_reason(
                ToolErrorKind::Conflict,
                "revision_conflict",
                message.clone(),
            );
            if let Some(rev) = extract_current_revision(&message) {
                mapped = mapped.with_current_revision(rev);
            }
            mapped
        }
        Some(TimerErrorKind::Unauthorized) => {
            ToolError::with_reason(ToolErrorKind::Unavailable, "unauthorized", message)
        }
        Some(TimerErrorKind::Unavailable) => ToolError::unavailable(message),
        Some(TimerErrorKind::AmbiguousPlacement) => ToolError::with_reason(
            ToolErrorKind::InvalidArgument,
            "ambiguous_placement",
            message,
        ),
        Some(TimerErrorKind::CapabilityUnavailable) => ToolError::with_reason(
            ToolErrorKind::Unsupported,
            "capability_unavailable",
            message,
        ),
        Some(TimerErrorKind::Tombstoned) => {
            ToolError::with_reason(ToolErrorKind::Conflict, "tombstoned", message)
        }
        None => ToolError::backend(message),
    };
    if err.kind == ToolErrorKind::Conflict && err.current_revision.is_none() {
        if let Some(rev) = extract_current_revision(&err.message) {
            err = err.with_current_revision(rev);
        }
    }
    err
}

fn extract_current_revision(message: &str) -> Option<u64> {
    let marker = "current revision is ";
    let idx = message.find(marker)?;
    let rest = &message[idx + marker.len()..];
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse::<u64>().ok()
}

/// Build a `#5819`-compliant normalized input schema with examples attached.
pub(crate) fn worker_timer_input_schema<T: schemars::JsonSchema>(
    tool_name: &str,
    examples: Value,
) -> Map<String, Value> {
    let mut schema = input_schema_for::<T>(tool_name);
    schema.insert("examples".to_string(), examples);
    schema
}

/// Build a `#5819`-compliant normalized closed output schema.
pub(crate) fn worker_timer_output_schema<T: schemars::JsonSchema>() -> Map<String, Value> {
    let mut schema = schema_for::<T>();
    close_object_nodes(&mut schema);
    schema
}

fn close_object_nodes(map: &mut Map<String, Value>) {
    let is_object =
        map.get("type").and_then(Value::as_str) == Some("object") || map.contains_key("properties");
    if is_object {
        map.entry("type".to_string())
            .or_insert_with(|| Value::String("object".to_string()));
        map.entry("properties".to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        map.entry("required".to_string())
            .or_insert_with(|| Value::Array(Vec::new()));
        map.insert("additionalProperties".to_string(), Value::Bool(false));
    }
    if let Some(Value::Object(props)) = map.get_mut("properties") {
        for prop in props.values_mut() {
            if let Value::Object(sub) = prop {
                close_object_nodes(sub);
            }
        }
    }
    if let Some(Value::Object(items)) = map.get_mut("items") {
        close_object_nodes(items);
    }
    if let Some(Value::Array(branches)) = map.get_mut("anyOf") {
        for branch in branches {
            if let Value::Object(sub) = branch {
                close_object_nodes(sub);
            }
        }
    }
}

/// Validate that a caller-supplied optional `idempotency_key` is non-empty and
/// bounded (1..=192 chars, no control chars).
pub(crate) fn validate_idempotency_key(raw: &str, field: &str) -> Result<String, ToolError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ToolError::invalid_argument(format!(
            "`{field}` must be non-empty"
        )));
    }
    if trimmed.chars().count() > 192 {
        return Err(ToolError::invalid_argument(format!(
            "`{field}` must be at most 192 characters"
        )));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(ToolError::invalid_argument(format!(
            "`{field}` must not contain control characters"
        )));
    }
    Ok(trimmed.to_string())
}

// ── Shared Worker Types ─────────────────────────────────────────────────

/// Optional target-kind filter for `nession_server_worker_list`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WorkerTargetKindArg {
    /// Filter to Project-backed Workers.
    Project,
    /// Filter to Direct Agent+directory Workers.
    Direct,
}

/// Mutually exclusive Worker target (`project` or `direct`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum WorkerTargetArg {
    /// Launch inside a declared Project Existing Location (from `nession_server_project_get`).
    Project {
        /// Target Project ID (`project-<uuid>`, from `nession_server_project_list` or `nession_server_project_get`).
        project_id: String,
        /// Optional Project Location ID (`loc-<uuid>`, from `nession_server_project_get`). Required when the Project has multiple Locations with no default.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        location_id: Option<String>,
        /// Optional checkout mode override (`direct` or `worktree`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        checkout_mode: Option<LocationCheckoutMode>,
        /// Optional Agent ID narrowing (from `nession_server_list_agents`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_id: Option<String>,
        /// Optional absolute directory path narrowing within the Project's Locations.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
    },
    /// Launch directly on an Agent at an absolute working directory without requiring a Project.
    Direct {
        /// Target Agent ID (from `nession_server_list_agents`).
        agent_id: String,
        /// Absolute working directory path on the target Agent (no `..` segments or control chars).
        working_dir: String,
    },
}

impl From<WorkerTargetArg> for WorkerTarget {
    fn from(arg: WorkerTargetArg) -> Self {
        match arg {
            WorkerTargetArg::Project {
                project_id,
                location_id,
                checkout_mode,
                agent_id,
                path,
            } => Self::Project {
                project_id,
                location_id,
                checkout_mode,
                agent_id,
                path,
            },
            WorkerTargetArg::Direct {
                agent_id,
                working_dir,
            } => Self::Direct {
                agent_id,
                working_dir,
            },
        }
    }
}

impl From<WorkerTarget> for WorkerTargetArg {
    fn from(target: WorkerTarget) -> Self {
        match target {
            WorkerTarget::Project {
                project_id,
                location_id,
                checkout_mode,
                agent_id,
                path,
            } => Self::Project {
                project_id,
                location_id,
                checkout_mode,
                agent_id,
                path,
            },
            WorkerTarget::Direct {
                agent_id,
                working_dir,
            } => Self::Direct {
                agent_id,
                working_dir,
            },
        }
    }
}

/// ENV selection policy aligned with `#170` and `#3649`. Never stores secret values.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum WorkerEnvSelectionArg {
    /// Inherit the referenced Project's ordered ENV profile filenames. Valid only for `project` targets; forbidden on `direct` targets.
    InheritProject,
    /// Bind an explicit ordered list of Server ENV profile filenames (max 32, from `nession_server_env_list`). Empty list binds no ENV profiles.
    Replace {
        /// Bare Server ENV filenames (e.g. `["base.env"]`; no path separators or secret contents).
        #[serde(default)]
        env_files: Vec<String>,
    },
}

impl From<WorkerEnvSelectionArg> for WorkerEnvSelection {
    fn from(arg: WorkerEnvSelectionArg) -> Self {
        match arg {
            WorkerEnvSelectionArg::InheritProject => Self::InheritProject,
            WorkerEnvSelectionArg::Replace { env_files } => Self::Replace { env_files },
        }
    }
}

impl From<WorkerEnvSelection> for WorkerEnvSelectionArg {
    fn from(sel: WorkerEnvSelection) -> Self {
        match sel {
            WorkerEnvSelection::InheritProject => Self::InheritProject,
            WorkerEnvSelection::Replace { env_files } => Self::Replace { env_files },
        }
    }
}

/// Pure reference to a Work item (`#2541`). External bodies/titles are never persisted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkerWorkRefArg {
    /// Work reference source kind (`native` or `github_issue`).
    pub kind: WorkerWorkRefKind,
    /// Canonical reference key (`work-<id>` for `native`, or `<owner>/<repo>#<number>` for `github_issue`).
    pub ref_key: String,
}

impl From<WorkerWorkRefArg> for WorkerWorkRef {
    fn from(arg: WorkerWorkRefArg) -> Self {
        Self {
            kind: arg.kind,
            ref_key: arg.ref_key,
        }
    }
}

impl From<WorkerWorkRef> for WorkerWorkRefArg {
    fn from(wr: WorkerWorkRef) -> Self {
        Self {
            kind: wr.kind,
            ref_key: wr.ref_key,
        }
    }
}

/// Closed MCP projection of a Server-owned Worker definition. Excludes `model`/`account_ref` and ENV secrets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkerView {
    /// Server-minted Worker identity (`worker-<uuid>` or validated slug).
    pub worker_id: String,
    /// Human-readable Worker name (1..=120 chars).
    pub name: String,
    /// Optional free-text description of the Worker's purpose.
    pub description: String,
    /// Monotonic optimistic-concurrency revision (starts at 1). Pass as `expected_revision` to `nession_server_worker_update`.
    pub revision: u64,
    /// Execution target (`project` or `direct`).
    pub target: WorkerTargetArg,
    /// `#170` ENV profile filename selection (`inherit_project` or `replace`). Never contains secret values.
    pub env_selection: WorkerEnvSelectionArg,
    /// Optional Sandbox policy profile reference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox_profile: Option<String>,
    /// Permission scope enforced for Sessions launched by this Worker (`read_only` or `workspace_write`).
    pub permission_scope: WorkerPermissionScope,
    /// Coding agent provider launched by this Worker (`claude-code`, `codex`, or `agy`).
    pub provider_id: WorkerProviderId,
    /// Provider launch mode (`managed_acp` or `interactive_tui`).
    pub launch_mode: WorkerLaunchMode,
    /// Reusable base prompt template (may contain `{{work}}` placeholder).
    pub base_prompt: String,
    /// Session retention policy (`reclaim_on_success` or `retain_always`).
    pub cleanup_policy: WorkerCleanupPolicy,
    /// Default execution timeout in seconds (30..=86400).
    pub default_timeout_seconds: u64,
    /// Creation timestamp (Unix epoch milliseconds).
    pub created_at_ms: i64,
    /// Last modification timestamp (Unix epoch milliseconds).
    pub updated_at_ms: i64,
}

impl From<WorkerDefinition> for WorkerView {
    fn from(def: WorkerDefinition) -> Self {
        Self {
            worker_id: def.worker_id,
            name: def.name,
            description: def.description,
            revision: def.revision,
            target: def.target.into(),
            env_selection: def.env_selection.into(),
            sandbox_profile: def.sandbox_profile,
            permission_scope: def.permission_scope,
            provider_id: def.provider_id,
            launch_mode: def.launch_mode,
            base_prompt: def.base_prompt,
            cleanup_policy: def.cleanup_policy,
            default_timeout_seconds: def.default_timeout_seconds,
            created_at_ms: def.created_at_ms,
            updated_at_ms: def.updated_at_ms,
        }
    }
}

/// Durable Session provenance recorded when a Worker launches a Session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkerProvenanceView {
    /// Launch origin (`worker` or `timer`).
    pub origin: String,
    /// Worker ID that launched the Session.
    pub worker_id: String,
    /// Worker revision captured at launch time.
    pub worker_revision: u64,
    /// Optional pure Work reference bound to this launch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_ref: Option<WorkerWorkRefArg>,
}

impl From<SessionWorkerProvenance> for WorkerProvenanceView {
    fn from(p: SessionWorkerProvenance) -> Self {
        Self {
            origin: p.origin,
            worker_id: p.worker_id,
            worker_revision: p.worker_revision,
            work_ref: p.work_ref.map(Into::into),
        }
    }
}

/// Pure-reference receipt of the `Work <-> Session` binding created by a Worker run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkerWorkSessionBindingView {
    /// Server-minted binding identifier.
    pub binding_id: String,
    /// Pure Work reference bound to the Session.
    pub work_ref: WorkerWorkRefArg,
    /// Owning Agent ID.
    pub agent_id: String,
    /// Canonical Session ID (`<agent_id>:<session_name>`).
    pub session_id: String,
    /// Durable tmux Session instance ID.
    pub instance_id: String,
    /// Binding relation state (e.g. `active`).
    pub relation_state: String,
    /// Binding creation timestamp (Unix epoch seconds).
    pub bound_at: u64,
}

impl From<WorkerWorkSessionBindingReceipt> for WorkerWorkSessionBindingView {
    fn from(b: WorkerWorkSessionBindingReceipt) -> Self {
        Self {
            binding_id: b.binding_id,
            work_ref: b.work_ref.into(),
            agent_id: b.agent_id,
            session_id: b.session_id,
            instance_id: b.instance_id,
            relation_state: b.relation_state,
            bound_at: b.bound_at,
        }
    }
}

// ── Shared Timer Types ──────────────────────────────────────────────────

/// Optional owner-kind filter for `nession_server_timer_list`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TimerOwnerKindArg {
    /// Timers owned by a Project.
    Project,
    /// Timers owned by a User.
    User,
}

/// Timer owner declaration (`project` or `user`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum TimerOwnerArg {
    /// User-owned Timer.
    User {
        /// User owner identifier (non-empty, <=128 chars).
        owner_id: String,
    },
    /// Project-owned Timer.
    Project {
        /// Owning Project ID (`project-<uuid>`, from `nession_server_project_list` or `nession_server_project_get`).
        project_id: String,
    },
}

impl From<TimerOwnerArg> for TimerOwner {
    fn from(arg: TimerOwnerArg) -> Self {
        match arg {
            TimerOwnerArg::User { owner_id } => Self::User { owner_id },
            TimerOwnerArg::Project { project_id } => Self::Project { project_id },
        }
    }
}

impl From<TimerOwner> for TimerOwnerArg {
    fn from(owner: TimerOwner) -> Self {
        match owner {
            TimerOwner::User { owner_id } => Self::User { owner_id },
            TimerOwner::Project { project_id } => Self::Project { project_id },
        }
    }
}

/// Portable schedule definition (`once`, `interval`, or `cron` with IANA `timezone`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum TimerScheduleArg {
    /// Run once at a specific Unix epoch millisecond timestamp.
    Once {
        /// Positive Unix epoch timestamp in milliseconds when the Timer fires once.
        run_at_ms: i64,
    },
    /// Run repeatedly on a fixed interval.
    Interval {
        /// Interval period in seconds (10..=31536000).
        every_seconds: u64,
        /// Optional positive Unix epoch millisecond start anchor.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start_at_ms: Option<i64>,
    },
    /// Run on a portable 5-field cron schedule with an explicit IANA timezone.
    Cron {
        /// Five-field cron expression (`min hour dom month dow`, e.g. `0 9 * * 1-5`).
        expression: String,
        /// Canonical IANA timezone identifier (e.g. `UTC`, `Asia/Shanghai`, `America/New_York`).
        timezone: String,
    },
}

impl From<TimerScheduleArg> for TimerSchedule {
    fn from(arg: TimerScheduleArg) -> Self {
        match arg {
            TimerScheduleArg::Once { run_at_ms } => Self::Once { run_at_ms },
            TimerScheduleArg::Interval {
                every_seconds,
                start_at_ms,
            } => Self::Interval {
                every_seconds,
                start_at_ms,
            },
            TimerScheduleArg::Cron {
                expression,
                timezone,
            } => Self::Cron {
                expression,
                timezone,
            },
        }
    }
}

impl From<TimerSchedule> for TimerScheduleArg {
    fn from(s: TimerSchedule) -> Self {
        match s {
            TimerSchedule::Once { run_at_ms } => Self::Once { run_at_ms },
            TimerSchedule::Interval {
                every_seconds,
                start_at_ms,
            } => Self::Interval {
                every_seconds,
                start_at_ms,
            },
            TimerSchedule::Cron {
                expression,
                timezone,
            } => Self::Cron {
                expression,
                timezone,
            },
        }
    }
}

/// Closed typed Timer execution input (`worker_execution` or `session_submit_execution`).
/// Intentionally excludes `model` and `account_ref` (`#170` ENV owns them).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum TimerExecutionArg {
    /// Launch a reusable Worker template on each firing.
    WorkerExecution {
        /// Target Worker ID (from `nession_server_worker_list` or `nession_server_worker_create`).
        worker_id: String,
        /// Whether to follow the Worker's latest revision or pin one revision (`follow_latest` or `pinned`).
        #[serde(default)]
        version_mode: WorkerVersionMode,
        /// Required (>= 1) when `version_mode` is `pinned`; must be omitted for `follow_latest`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pinned_revision: Option<u64>,
        /// Optional pure Work reference (`native` or `github_issue`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        work_ref: Option<WorkerWorkRefArg>,
        /// Optional additional instructions appended to the Worker's `base_prompt`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        extra_prompt: Option<String>,
        /// Optional override of the Worker's `cleanup_policy` (`reclaim_on_success` or `retain_always`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cleanup_policy_override: Option<WorkerCleanupPolicy>,
    },
    /// Submit a prompt to an existing borrowed Session on each firing (never auto-reclaims the Session).
    SessionSubmitExecution {
        /// Target Session name (not full `agent_id:name`; match `placement_policy.session_name`).
        target_session: String,
        /// Durable tmux instance ID of the target Session (from `nession_agent_list_sessions`).
        target_instance_id: String,
        /// Optional coding agent provider assertion (`claude-code`, `codex`, or `agy`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        provider_id: Option<WorkerProviderId>,
        /// Optional expected native conversation ID fence.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_conversation_id: Option<String>,
        /// Prompt text submitted on each firing (1..=8192 chars; no raw credentials).
        prompt: String,
        /// Optional pure Work reference (`native` or `github_issue`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        work_ref: Option<WorkerWorkRefArg>,
    },
}

impl TimerExecutionArg {
    /// Convert into the Server's canonical [`TimerExecutorBinding`].
    pub(crate) fn into_binding(
        self,
        config_revision: u64,
    ) -> Result<TimerExecutorBinding, ToolError> {
        let (executor_type, executor_version, config) = match self {
            Self::WorkerExecution {
                worker_id,
                version_mode,
                pinned_revision,
                work_ref,
                extra_prompt,
                cleanup_policy_override,
            } => {
                let cfg = WorkerExecutionConfig {
                    worker_id,
                    version_mode,
                    pinned_revision,
                    work_ref: work_ref.map(Into::into),
                    extra_prompt,
                    cleanup_policy_override,
                };
                let value = serde_json::to_value(cfg).map_err(|e| {
                    ToolError::invalid_argument(format!("invalid worker_execution config: {e}"))
                })?;
                (
                    WORKER_EXECUTOR_TYPE.to_string(),
                    WORKER_EXECUTOR_VERSION,
                    value,
                )
            }
            Self::SessionSubmitExecution {
                target_session,
                target_instance_id,
                provider_id,
                expected_conversation_id,
                prompt,
                work_ref,
            } => {
                let cfg = SessionSubmitExecutionConfig {
                    target_session,
                    target_instance_id,
                    provider_id,
                    expected_conversation_id,
                    prompt,
                    work_ref: work_ref.map(Into::into),
                };
                let value = serde_json::to_value(cfg).map_err(|e| {
                    ToolError::invalid_argument(format!(
                        "invalid session_submit_execution config: {e}"
                    ))
                })?;
                (
                    SESSION_SUBMIT_EXECUTOR_TYPE.to_string(),
                    SESSION_SUBMIT_EXECUTOR_VERSION,
                    value,
                )
            }
        };
        Ok(TimerExecutorBinding {
            executor_type,
            executor_version,
            config_revision,
            config,
        })
    }
}

/// Closed MCP projection of a Timer's executor binding. Never exposes raw `config` JSON, `model`, `account_ref`, or secrets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum TimerExecutionView {
    /// Launches a reusable Worker template on each firing.
    WorkerExecution {
        /// Executor contract version.
        executor_version: u32,
        /// Monotonic executor configuration revision.
        config_revision: u64,
        /// Referenced Worker ID.
        worker_id: String,
        /// Worker version tracking mode (`follow_latest` or `pinned`).
        version_mode: WorkerVersionMode,
        /// Pinned Worker revision when `version_mode` is `pinned`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pinned_revision: Option<u64>,
        /// Optional pure Work reference.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        work_ref: Option<WorkerWorkRefArg>,
        /// Optional additional prompt instructions.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        extra_prompt: Option<String>,
        /// Optional cleanup policy override.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cleanup_policy_override: Option<WorkerCleanupPolicy>,
    },
    /// Submits a prompt to a borrowed existing Session on each firing.
    SessionSubmitExecution {
        /// Executor contract version.
        executor_version: u32,
        /// Monotonic executor configuration revision.
        config_revision: u64,
        /// Target Session name.
        target_session: String,
        /// Target durable tmux instance ID.
        target_instance_id: String,
        /// Optional coding agent provider assertion.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        provider_id: Option<WorkerProviderId>,
        /// Optional expected native conversation ID.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_conversation_id: Option<String>,
        /// Prompt text submitted on each firing.
        prompt: String,
        /// Optional pure Work reference.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        work_ref: Option<WorkerWorkRefArg>,
    },
    /// Legacy P0 `session` v1 executor projection (explicitly omits `model`/`account_ref` and any credentials).
    Session {
        /// Executor contract version.
        executor_version: u32,
        /// Monotonic executor configuration revision.
        config_revision: u64,
        /// Session execution mode (`existing_session` or `new_session`).
        mode: String,
        /// Optional target Session name.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target_session: Option<String>,
        /// Optional target durable tmux instance ID.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target_instance_id: Option<String>,
        /// Optional Project ID.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project_id: Option<String>,
        /// Optional Project Location ID.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        location_id: Option<String>,
        /// Optional coding agent provider ID.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        provider_id: Option<String>,
        /// Optional ENV profile filename reference (name only, never secret contents).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        env_profile: Option<String>,
        /// Optional Sandbox profile reference.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sandbox_profile: Option<String>,
        /// Permission scope (`read_only` or `workspace_write`).
        permission_scope: String,
        /// Session cleanup policy (`reclaim_on_success` or `retain_always`).
        cleanup_policy: String,
    },
    /// Safe closed fallback for future executor types whose config is not exposed over this MCP version.
    Other {
        /// Registered executor type identifier.
        executor_type: String,
        /// Executor contract version.
        executor_version: u32,
        /// Monotonic executor configuration revision.
        config_revision: u64,
    },
}

impl From<TimerExecutorBinding> for TimerExecutionView {
    fn from(binding: TimerExecutorBinding) -> Self {
        let executor_version = binding.executor_version;
        let config_revision = binding.config_revision;
        match binding.executor_type.as_str() {
            WORKER_EXECUTOR_TYPE => {
                if let Ok(cfg) = serde_json::from_value::<WorkerExecutionConfig>(binding.config) {
                    return Self::WorkerExecution {
                        executor_version,
                        config_revision,
                        worker_id: cfg.worker_id,
                        version_mode: cfg.version_mode,
                        pinned_revision: cfg.pinned_revision,
                        work_ref: cfg.work_ref.map(Into::into),
                        extra_prompt: cfg.extra_prompt,
                        cleanup_policy_override: cfg.cleanup_policy_override,
                    };
                }
            }
            SESSION_SUBMIT_EXECUTOR_TYPE => {
                if let Ok(cfg) =
                    serde_json::from_value::<SessionSubmitExecutionConfig>(binding.config)
                {
                    return Self::SessionSubmitExecution {
                        executor_version,
                        config_revision,
                        target_session: cfg.target_session,
                        target_instance_id: cfg.target_instance_id,
                        provider_id: cfg.provider_id,
                        expected_conversation_id: cfg.expected_conversation_id,
                        prompt: cfg.prompt,
                        work_ref: cfg.work_ref.map(Into::into),
                    };
                }
            }
            SESSION_EXECUTOR_TYPE => {
                if let Ok(cfg) = serde_json::from_value::<SessionExecutorConfig>(binding.config) {
                    return Self::Session {
                        executor_version,
                        config_revision,
                        mode: cfg.mode.as_str().to_string(),
                        target_session: cfg.target_session,
                        target_instance_id: cfg.target_instance_id,
                        project_id: cfg.project_id,
                        location_id: cfg.location_id,
                        provider_id: cfg.provider_id,
                        env_profile: cfg.env_profile,
                        sandbox_profile: cfg.sandbox_profile,
                        permission_scope: cfg.permission_scope.as_str().to_string(),
                        cleanup_policy: cfg.cleanup_policy.as_str().to_string(),
                    };
                }
            }
            _ => {}
        }
        Self::Other {
            executor_type: binding.executor_type,
            executor_version,
            config_revision,
        }
    }
}

/// Desired Agent/Session/Location placement policy for a Timer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum TimerPlacementPolicyArg {
    /// Pin execution directly to one registered Agent.
    Agent {
        /// Target Agent ID (from `nession_server_list_agents`).
        agent_id: String,
    },
    /// Pin execution to a specific live Session incarnation (required for `session_submit_execution`).
    SessionAffinity {
        /// Agent ID owning the Session (from `nession_server_list_agents`).
        agent_id: String,
        /// Bare Session name (from `nession_agent_list_sessions`).
        session_name: String,
        /// Durable tmux instance ID (from `nession_agent_list_sessions`).
        instance_id: String,
    },
    /// Pin execution to a Project's Existing Location.
    ProjectLocationAffinity {
        /// Target Project ID (`project-<uuid>`, from `nession_server_project_list`).
        project_id: String,
        /// Optional Location ID (`loc-<uuid>`, from `nession_server_project_get`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        location_id: Option<String>,
        /// Optional checkout mode preference (`direct` or `worktree`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        checkout_mode: Option<LocationCheckoutMode>,
        /// Optional Agent ID narrowing.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_id: Option<String>,
        /// Optional absolute directory path narrowing.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
    },
}

impl From<TimerPlacementPolicyArg> for TimerPlacementPolicy {
    fn from(arg: TimerPlacementPolicyArg) -> Self {
        match arg {
            TimerPlacementPolicyArg::Agent { agent_id } => Self::Agent { agent_id },
            TimerPlacementPolicyArg::SessionAffinity {
                agent_id,
                session_name,
                instance_id,
            } => Self::SessionAffinity {
                agent_id,
                session_name,
                instance_id,
            },
            TimerPlacementPolicyArg::ProjectLocationAffinity {
                project_id,
                location_id,
                checkout_mode,
                agent_id,
                path,
            } => Self::ProjectLocationAffinity {
                project_id,
                location_id,
                checkout_mode,
                agent_id,
                path,
            },
        }
    }
}

impl From<TimerPlacementPolicy> for TimerPlacementPolicyArg {
    fn from(p: TimerPlacementPolicy) -> Self {
        match p {
            TimerPlacementPolicy::Agent { agent_id } => Self::Agent { agent_id },
            TimerPlacementPolicy::SessionAffinity {
                agent_id,
                session_name,
                instance_id,
            } => Self::SessionAffinity {
                agent_id,
                session_name,
                instance_id,
            },
            TimerPlacementPolicy::ProjectLocationAffinity {
                project_id,
                location_id,
                checkout_mode,
                agent_id,
                path,
            } => Self::ProjectLocationAffinity {
                project_id,
                location_id,
                checkout_mode,
                agent_id,
                path,
            },
        }
    }
}

/// Partition/offline authorization policy for a Timer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum TimerConnectivityModeArg {
    /// Require the Server lease to be online before launching runs.
    #[default]
    OnlineRequired,
    /// Allow offline autonomous execution while the lease TTL remains valid.
    OfflineAllowed {
        /// Lease TTL in seconds (1..=604800).
        lease_ttl_seconds: u64,
    },
}

impl From<TimerConnectivityModeArg> for TimerConnectivityMode {
    fn from(arg: TimerConnectivityModeArg) -> Self {
        match arg {
            TimerConnectivityModeArg::OnlineRequired => Self::OnlineRequired,
            TimerConnectivityModeArg::OfflineAllowed { lease_ttl_seconds } => {
                Self::OfflineAllowed { lease_ttl_seconds }
            }
        }
    }
}

impl From<TimerConnectivityMode> for TimerConnectivityModeArg {
    fn from(mode: TimerConnectivityMode) -> Self {
        match mode {
            TimerConnectivityMode::OnlineRequired => Self::OnlineRequired,
            TimerConnectivityMode::OfflineAllowed { lease_ttl_seconds } => {
                Self::OfflineAllowed { lease_ttl_seconds }
            }
        }
    }
}

/// Overlap handling policy when a new slot arrives while a prior run is active.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum TimerOverlapPolicyArg {
    /// Skip overlapping slots.
    #[default]
    Skip,
    /// Queue overlapping slots up to `max_depth`.
    Queue {
        /// Maximum queued runs (1..=64).
        max_depth: u32,
    },
    /// Execute bounded catch-up slots up to `max_catch_up`.
    BoundedCatchUp {
        /// Maximum catch-up runs (1..=64).
        max_catch_up: u32,
    },
}

impl From<TimerOverlapPolicyArg> for TimerOverlapPolicy {
    fn from(arg: TimerOverlapPolicyArg) -> Self {
        match arg {
            TimerOverlapPolicyArg::Skip => Self::Skip,
            TimerOverlapPolicyArg::Queue { max_depth } => Self::Queue { max_depth },
            TimerOverlapPolicyArg::BoundedCatchUp { max_catch_up } => {
                Self::BoundedCatchUp { max_catch_up }
            }
        }
    }
}

impl From<TimerOverlapPolicy> for TimerOverlapPolicyArg {
    fn from(p: TimerOverlapPolicy) -> Self {
        match p {
            TimerOverlapPolicy::Skip => Self::Skip,
            TimerOverlapPolicy::Queue { max_depth } => Self::Queue { max_depth },
            TimerOverlapPolicy::BoundedCatchUp { max_catch_up } => {
                Self::BoundedCatchUp { max_catch_up }
            }
        }
    }
}

/// Closed MCP projection of `TimerExecutionPolicy`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TimerExecutionPolicyView {
    /// Online/offline authorization mode.
    pub connectivity_mode: TimerConnectivityModeArg,
    /// Overlap handling policy (`skip`, `queue`, or `bounded_catch_up`).
    pub overlap: TimerOverlapPolicyArg,
    /// Per-run timeout in seconds (5..=86400).
    pub timeout_seconds: u64,
    /// Maximum automatic retry attempts (0..=10).
    pub max_retries: u32,
    /// Missed-slot policy (`skip`, `run_once`, or `bounded_catch_up`).
    pub missed_slot: TimerMissedSlotPolicy,
    /// Behavior when a pinned target is missing or stale (`block` or `fail`).
    pub missing_target: TimerMissingTargetPolicy,
}

impl From<TimerExecutionPolicy> for TimerExecutionPolicyView {
    fn from(p: TimerExecutionPolicy) -> Self {
        Self {
            connectivity_mode: p.connectivity_mode.into(),
            overlap: p.overlap.into(),
            timeout_seconds: p.timeout_seconds,
            max_retries: p.max_retries,
            missed_slot: p.missed_slot,
            missing_target: p.missing_target,
        }
    }
}

/// Closed MCP projection of `TimerDefinition`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TimerView {
    /// Stable Timer identifier (`timer-<id>` or lowercase slug).
    pub timer_id: String,
    /// Owning Project or User.
    pub owner: TimerOwnerArg,
    /// Human-readable Timer name (1..=120 chars).
    pub name: String,
    /// Optional free-text description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Portable firing schedule (`once`, `interval`, or `cron`).
    pub schedule: TimerScheduleArg,
    /// Closed execution binding projection (never contains raw secrets).
    pub execution: TimerExecutionView,
    /// Desired Agent/Session/Location placement policy.
    pub placement_policy: TimerPlacementPolicyArg,
    /// Scheduling, overlap, missed-slot, timeout, and retry policy.
    pub execution_policy: TimerExecutionPolicyView,
    /// Whether the Timer is enabled (`false` when paused).
    pub enabled: bool,
    /// Monotonic optimistic-concurrency revision (starts at 1). Pass as `expected_revision` to `update`/`pause`/`resume`.
    pub revision: u64,
    /// Tombstone timestamp (Unix epoch ms) if soft-deleted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleted_at_ms: Option<i64>,
    /// Creation timestamp (Unix epoch ms).
    pub created_at_ms: i64,
    /// Last modification timestamp (Unix epoch ms).
    pub updated_at_ms: i64,
}

impl From<TimerDefinition> for TimerView {
    fn from(def: TimerDefinition) -> Self {
        Self {
            timer_id: def.timer_id,
            owner: def.owner.into(),
            name: def.name,
            description: def.description,
            schedule: def.schedule.into(),
            execution: def.executor.into(),
            placement_policy: def.placement_policy.into(),
            execution_policy: def.execution_policy.into(),
            enabled: def.enabled,
            revision: def.revision,
            deleted_at_ms: def.deleted_at_ms,
            created_at_ms: def.created_at_ms,
            updated_at_ms: def.updated_at_ms,
        }
    }
}

/// Closed MCP projection of `TimerAssignment` (Agent realization & diagnostics; never carries ENV values).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TimerAssignmentView {
    /// Timer identifier.
    pub timer_id: String,
    /// Assigned Agent ID executing this Timer.
    pub agent_id: String,
    /// Placement epoch (increments when reassigned to a different Agent).
    pub epoch: u64,
    /// Server desired definition revision.
    pub desired_revision: u64,
    /// Latest revision confirmed applied by the Agent scheduler provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied_revision: Option<u64>,
    /// Factual realization status (`pending`, `ready`, `degraded`, `blocked`, `disabled`, `tombstoned`, or `unknown`).
    pub deployment_status: TimerDeploymentStatus,
    /// Agent-reported scheduler provider diagnostic name (e.g. `launchd`, `systemd`, `in_process`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_kind: Option<String>,
    /// Next scheduled firing timestamp (Unix epoch ms), when reported by the Agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_due_at_ms: Option<i64>,
    /// Timestamp of the latest Agent observation (Unix epoch ms).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_at_ms: Option<i64>,
    /// Last delivery or scheduler realization error message (redacted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    /// Most recent reported run ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_id: Option<String>,
    /// Most recent reported run status.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_status: Option<TimerRunStatus>,
    /// Timestamp of the most recent reported run (Unix epoch ms).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_at_ms: Option<i64>,
    /// Redacted error from the most recent reported run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_error: Option<String>,
    /// Non-secret materialized Worker ID for `worker_execution` Timers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub materialized_worker_id: Option<String>,
    /// Non-secret materialized Worker revision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub materialized_worker_revision: Option<u64>,
    /// Non-secret materialized working directory path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub materialized_working_dir: Option<String>,
    /// Non-secret materialized coding agent provider ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub materialized_provider_id: Option<String>,
    /// Non-secret materialized launch mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub materialized_launch_mode: Option<String>,
    /// Non-secret materialized cleanup policy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub materialized_cleanup_policy: Option<String>,
    /// Non-secret materialized ENV profile filenames only (never values or secrets).
    #[serde(default)]
    pub materialized_env_files: Vec<String>,
    /// Assignment record update timestamp (Unix epoch ms).
    pub updated_at_ms: i64,
}

impl From<TimerAssignment> for TimerAssignmentView {
    fn from(a: TimerAssignment) -> Self {
        Self {
            timer_id: a.timer_id,
            agent_id: a.agent_id,
            epoch: a.epoch,
            desired_revision: a.desired_revision,
            applied_revision: a.applied_revision,
            deployment_status: a.deployment_status,
            provider_kind: a.provider_kind,
            next_due_at_ms: a.next_due_at_ms,
            observed_at_ms: a.observed_at_ms,
            last_error: a.last_error,
            last_run_id: a.last_run_id,
            last_run_status: a.last_run_status,
            last_run_at_ms: a.last_run_at_ms,
            last_run_error: a.last_run_error,
            materialized_worker_id: a.materialized_worker_id,
            materialized_worker_revision: a.materialized_worker_revision,
            materialized_working_dir: a.materialized_working_dir,
            materialized_provider_id: a.materialized_provider_id,
            materialized_launch_mode: a.materialized_launch_mode,
            materialized_cleanup_policy: a.materialized_cleanup_policy,
            materialized_env_files: a.materialized_env_files,
            updated_at_ms: a.updated_at_ms,
        }
    }
}

/// Combined Timer definition and optional assignment summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TimerSummaryView {
    /// Server-owned Timer definition.
    pub timer: TimerView,
    /// Resolved Agent assignment and realization diagnostics, when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignment: Option<TimerAssignmentView>,
}

impl From<TimerSummary> for TimerSummaryView {
    fn from(s: TimerSummary) -> Self {
        Self {
            timer: s.timer.into(),
            assignment: s.assignment.map(Into::into),
        }
    }
}

/// Closed MCP projection of a sanitized `TimerRunRecord`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TimerRunView {
    /// Unique Timer run identifier (`run-...`).
    pub run_id: String,
    /// Owning Timer identifier.
    pub timer_id: String,
    /// Executing Agent ID.
    pub agent_id: String,
    /// Assignment epoch at trigger time.
    pub epoch: u64,
    /// Timer definition revision executed.
    pub desired_revision: u64,
    /// Executor config revision executed.
    pub config_revision: u64,
    /// Planned firing slot timestamp (Unix epoch ms).
    pub planned_slot_ms: i64,
    /// Idempotency key preventing duplicate logical runs.
    pub idempotency_key: String,
    /// Trigger origin (`native_scheduler`, `manual`, or `catch_up`).
    pub trigger_source: TimerTriggerSource,
    /// Executor type identifier.
    pub executor_type: String,
    /// Executor contract version.
    pub executor_version: u32,
    /// Current durable lifecycle status of the run.
    pub status: TimerRunStatus,
    /// Attempt number (starts at 1).
    pub attempt: u32,
    /// Run creation timestamp (Unix epoch ms).
    pub created_at_ms: i64,
    /// Run start timestamp (Unix epoch ms).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at_ms: Option<i64>,
    /// Run completion timestamp (Unix epoch ms).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at_ms: Option<i64>,
    /// Optional delivery/submission receipt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submission_receipt: Option<String>,
    /// Optional result reference identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_ref: Option<String>,
    /// Optional sanitized result summary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_summary: Option<String>,
    /// Optional redacted failure reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_reason: Option<String>,
    /// Whether an external side effect may have occurred before failure/timeout.
    pub possible_external_side_effect: bool,
    /// Always `false`: Timer runs never claim exactly-once external execution.
    pub exactly_once_guaranteed: bool,
    /// Whether raw Agent-local execution logs remain retained on the executing Agent.
    pub local_log_retained: bool,
    /// Optional next scheduled firing timestamp (Unix epoch ms).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_due_at_ms: Option<i64>,
    /// Record update timestamp (Unix epoch ms).
    pub updated_at_ms: i64,
    /// Optional launched or borrowed Session name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_name: Option<String>,
    /// Optional durable tmux Session instance ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_instance_id: Option<String>,
    /// Optional coding agent provider ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    /// Optional native conversation ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<String>,
    /// Optional native turn reference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_turn_ref: Option<String>,
    /// Optional event cursor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_cursor: Option<String>,
    /// Optional business outcome classification.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub business_outcome: Option<String>,
    /// Independent managed Session cleanup outcome.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cleanup_status: Option<TimerSessionCleanupStatus>,
    /// Whether auto-reclaim was disabled via `nession_server_timer_keep_session`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_session: Option<bool>,
    /// Optional reason why the run requires attention.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention_reason: Option<String>,
    /// Optional Worker ID for `worker_execution` runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_id: Option<String>,
    /// Optional Worker revision executed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_revision: Option<u64>,
    /// Optional runtime instance identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_instance_id: Option<String>,
    /// Optional canonical Work reference string (`native:...` or `github_issue:...`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_ref: Option<String>,
}

impl From<TimerRunRecord> for TimerRunView {
    fn from(r: TimerRunRecord) -> Self {
        Self {
            run_id: r.run_id,
            timer_id: r.timer_id,
            agent_id: r.agent_id,
            epoch: r.epoch,
            desired_revision: r.desired_revision,
            config_revision: r.config_revision,
            planned_slot_ms: r.planned_slot_ms,
            idempotency_key: r.idempotency_key,
            trigger_source: r.trigger_source,
            executor_type: r.executor_type,
            executor_version: r.executor_version,
            status: r.status,
            attempt: r.attempt,
            created_at_ms: r.created_at_ms,
            started_at_ms: r.started_at_ms,
            finished_at_ms: r.finished_at_ms,
            submission_receipt: r.submission_receipt,
            result_ref: r.result_ref,
            result_summary: r.result_summary,
            error_reason: r.error_reason,
            possible_external_side_effect: r.possible_external_side_effect,
            exactly_once_guaranteed: r.exactly_once_guaranteed,
            local_log_retained: r.local_log_retained,
            next_due_at_ms: r.next_due_at_ms,
            updated_at_ms: r.updated_at_ms,
            session_name: r.session_name,
            session_instance_id: r.session_instance_id,
            provider_id: r.provider_id,
            conversation_id: r.conversation_id,
            native_turn_ref: r.native_turn_ref,
            event_cursor: r.event_cursor,
            business_outcome: r.business_outcome,
            cleanup_status: r.cleanup_status,
            keep_session: r.keep_session,
            attention_reason: r.attention_reason,
            worker_id: r.worker_id,
            worker_revision: r.worker_revision,
            runtime_instance_id: r.runtime_instance_id,
            work_ref: r.work_ref,
        }
    }
}

/// Sanitized key/value metadata entry on a Timer run timeline event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TimerRunEventMetadataView {
    /// Metadata key name.
    pub key: String,
    /// Redacted metadata value.
    pub value: String,
}

impl From<TimerRunEventMetadataEntry> for TimerRunEventMetadataView {
    fn from(m: TimerRunEventMetadataEntry) -> Self {
        Self {
            key: m.key,
            value: m.value,
        }
    }
}

/// One ordered event inside an Agent-local Timer run timeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TimerRunEventView {
    /// Monotonic event sequence number within the run.
    pub seq: u32,
    /// Event timestamp (Unix epoch ms).
    pub ts_ms: i64,
    /// Lifecycle stage of the event.
    pub stage: TimerRunEventStage,
    /// Event severity (`info`, `warn`, or `error`).
    pub level: TimerRunEventLevel,
    /// Redacted single-line summary.
    pub summary: String,
    /// Optional sanitized metadata key/value entries.
    #[serde(default)]
    pub metadata: Vec<TimerRunEventMetadataView>,
    /// Optional count of collapsed quiet terminal events.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quiet_terminal_count: Option<u32>,
}

impl From<TimerRunEvent> for TimerRunEventView {
    fn from(e: TimerRunEvent) -> Self {
        Self {
            seq: e.seq,
            ts_ms: e.ts_ms,
            stage: e.stage,
            level: e.level,
            summary: e.summary,
            metadata: e.metadata.into_iter().map(Into::into).collect(),
            quiet_terminal_count: e.quiet_terminal_count,
        }
    }
}

/// One bounded redacted line chunk from an Agent-local Timer run execution log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TimerRunLogChunkView {
    /// Byte offset of this chunk in the Agent-local log file.
    pub offset: u64,
    /// Redacted log chunk text.
    pub text: String,
    /// Optional structured timestamp string.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ts: Option<String>,
    /// Optional structured stage name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
    /// Optional structured severity level.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<TimerRunEventLevel>,
    /// Optional structured redacted message text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

impl From<TimerRunLogChunk> for TimerRunLogChunkView {
    fn from(c: TimerRunLogChunk) -> Self {
        Self {
            offset: c.offset,
            text: c.text,
            ts: c.ts,
            stage: c.stage,
            level: c.level,
            message: c.message,
        }
    }
}

/// Validated Timer policy fields produced by [`build_and_validate_timer_policy`].
pub(crate) struct ValidatedTimerSpec {
    pub(crate) name: String,
    pub(crate) description: Option<String>,
    pub(crate) schedule: TimerSchedule,
    pub(crate) executor: TimerExecutorBinding,
    pub(crate) placement_policy: TimerPlacementPolicy,
    pub(crate) execution_policy: TimerExecutionPolicy,
}

/// Build and validate a [`TimerExecutionPolicy`] from optional MCP arguments.
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_and_validate_timer_policy(
    name: &str,
    description: Option<&str>,
    schedule: TimerScheduleArg,
    execution: TimerExecutionArg,
    placement_policy: TimerPlacementPolicyArg,
    overlap_policy: Option<TimerOverlapPolicyArg>,
    missed_slot: Option<TimerMissedSlotPolicy>,
    connectivity_mode: Option<TimerConnectivityModeArg>,
    missing_target: Option<TimerMissingTargetPolicy>,
    timeout_seconds: Option<u64>,
    max_retries: Option<u32>,
) -> Result<ValidatedTimerSpec, ToolError> {
    let valid_name =
        validate_timer_name(name).map_err(|e| ToolError::invalid_argument(e.message))?;
    let valid_desc = validate_timer_description(description)
        .map_err(|e| ToolError::invalid_argument(e.message))?;
    let sched: TimerSchedule = schedule.into();
    validate_timer_schedule(&sched).map_err(|e| ToolError::invalid_argument(e.message))?;
    let binding = execution.into_binding(1)?;
    validate_executor_binding(&binding).map_err(|e| ToolError::invalid_argument(e.message))?;
    let placement: TimerPlacementPolicy = placement_policy.into();
    validate_placement_policy(&placement).map_err(|e| ToolError::invalid_argument(e.message))?;

    let defaults = TimerExecutionPolicy::default();
    let policy = TimerExecutionPolicy {
        connectivity_mode: connectivity_mode.map_or(defaults.connectivity_mode, Into::into),
        overlap: overlap_policy.map_or(defaults.overlap, Into::into),
        timeout_seconds: timeout_seconds.unwrap_or(defaults.timeout_seconds),
        max_retries: max_retries.unwrap_or(defaults.max_retries),
        missed_slot: missed_slot.unwrap_or(defaults.missed_slot),
        missing_target: missing_target.unwrap_or(defaults.missing_target),
    };
    validate_execution_policy(&policy).map_err(|e| ToolError::invalid_argument(e.message))?;
    Ok(ValidatedTimerSpec {
        name: valid_name,
        description: valid_desc,
        schedule: sched,
        executor: binding,
        placement_policy: placement,
        execution_policy: policy,
    })
}

#[cfg(test)]
pub(crate) fn assert_closed_connector_schema(
    tool_name: &str,
    input: &Map<String, Value>,
    output: &Map<String, Value>,
) {
    let in_val = Value::Object(input.clone());
    let out_val = Value::Object(output.clone());

    let issues = crate::schema_normalize::validate_connector_input_schema(tool_name, &in_val);
    assert!(
        issues.is_empty(),
        "{tool_name} inputSchema failed connector validation: {issues:?}"
    );
    let in_doc = crate::schema_normalize::validate_documented_schema(tool_name, "input", &in_val);
    assert!(
        in_doc.is_empty(),
        "{tool_name} inputSchema undocumented fields: {in_doc:?}"
    );
    let out_doc =
        crate::schema_normalize::validate_documented_schema(tool_name, "output", &out_val);
    assert!(
        out_doc.is_empty(),
        "{tool_name} outputSchema undocumented fields: {out_doc:?}"
    );
    assert_no_open_any(tool_name, "inputSchema", &in_val, "<root>");
    assert_no_open_any(tool_name, "outputSchema", &out_val, "<root>");
    assert_no_forbidden_keywords(tool_name, "outputSchema", &out_val, "<root>");
}

#[cfg(test)]
fn assert_no_forbidden_keywords(tool_name: &str, role: &str, node: &Value, path: &str) {
    let Some(map) = node.as_object() else {
        return;
    };
    for forbidden in ["$defs", "definitions", "$ref", "const", "oneOf"] {
        assert!(
            !map.contains_key(forbidden),
            "{tool_name} ({role}) at {path}: forbidden keyword `{forbidden}`"
        );
    }
    if let Some(Value::Object(props)) = map.get("properties") {
        for (k, v) in props {
            assert_no_forbidden_keywords(tool_name, role, v, &format!("{path}.{k}"));
        }
    }
    if let Some(items) = map.get("items") {
        assert_no_forbidden_keywords(tool_name, role, items, &format!("{path}[]"));
    }
    if let Some(Value::Array(branches)) = map.get("anyOf") {
        for (i, b) in branches.iter().enumerate() {
            assert_no_forbidden_keywords(tool_name, role, b, &format!("{path}|anyOf[{i}]"));
        }
    }
}

#[cfg(test)]
fn assert_no_open_any(tool_name: &str, role: &str, node: &Value, path: &str) {
    let Some(map) = node.as_object() else {
        panic!("{tool_name} ({role}) at {path}: non-object schema node");
    };
    let typed = map.contains_key("type") || map.contains_key("anyOf") || map.contains_key("enum");
    assert!(
        typed,
        "{tool_name} ({role}) at {path}: open any schema node without type/anyOf/enum: {map:?}"
    );
    if map.get("type").and_then(Value::as_str) == Some("object") {
        assert_eq!(
            map.get("additionalProperties").and_then(Value::as_bool),
            Some(false),
            "{tool_name} ({role}) at {path}: object schema must set additionalProperties: false"
        );
    }
    if let Some(Value::Object(props)) = map.get("properties") {
        for (k, v) in props {
            assert_no_open_any(tool_name, role, v, &format!("{path}.{k}"));
        }
    }
    if let Some(items) = map.get("items") {
        assert_no_open_any(tool_name, role, items, &format!("{path}[]"));
    }
    if let Some(Value::Array(branches)) = map.get("anyOf") {
        for (i, b) in branches.iter().enumerate() {
            assert_no_open_any(tool_name, role, b, &format!("{path}|anyOf[{i}]"));
        }
    }
}
