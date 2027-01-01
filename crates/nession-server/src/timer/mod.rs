//! Server-owned Timer definitions, fail-closed placement, durable CAS,
//! tombstones, and fenced observed-state convergence (#3807).
//!
//! Ownership rules:
//! - Server SQLite is the sole authority for desired [`TimerDefinition`] and
//!   resolved [`TimerAssignment`].
//! - Desired state commits before any asynchronous Agent delivery attempt.
//! - Offline/unreachable Agents never cause automatic cross-Agent migration;
//!   their assignments remain visibly `pending` or `degraded`.
//! - Assignment `epoch` and definition `revision` fence ACKs and observed
//!   reports so stale writers or delayed replies can never overwrite current
//!   intent or resurrect a tombstoned Timer.

use std::sync::Arc;

use anyhow::{Context, Result};
use nession_protocol::contracts::timer::v1::{
    validate_execution_policy, validate_executor_binding, validate_placement_policy,
    validate_session_submit_execution_config, validate_timer_description, validate_timer_id,
    validate_timer_name, validate_timer_owner, validate_timer_run_record, validate_timer_schedule,
    validate_worker_execution_config, AgentTimerReconcilePayload, TimerAssignment,
    TimerConnectivityMode, TimerCreatePayload, TimerDefinition, TimerDeploymentStatus,
    TimerDesiredItem, TimerErrorKind, TimerExecutionLease, TimerExecutionPolicy,
    TimerExecutorBinding, TimerObservedEntry, TimerOwner, TimerPlacementPolicy, TimerRunRecord,
    TimerRunStatus, TimerRunsListResponsePayload, TimerSchedule, TimerSummary, TimerTombstone,
    TimerTriggerSource, TimerUpdatePayload, WorkerVersionMode, SESSION_EXECUTOR_PERMISSION,
    SESSION_EXECUTOR_TYPE, SESSION_EXECUTOR_VERSION, SESSION_SUBMIT_EXECUTOR_PERMISSION,
    SESSION_SUBMIT_EXECUTOR_TYPE, SESSION_SUBMIT_EXECUTOR_VERSION, TIMER_ID_PREFIX,
    TIMER_RECONCILE_MAX_ENTRIES, TIMER_RUNS_LIST_MAX_LIMIT, TIMER_RUNS_REPORT_MAX_BATCH,
    WORKER_EXECUTOR_PERMISSION, WORKER_EXECUTOR_TYPE, WORKER_EXECUTOR_VERSION,
};
use nession_protocol::contracts::worker::v1::{WorkerDefinition, WorkerErrorKind, WorkerTarget};
use sea_orm::{
    ConnectionTrait, DatabaseBackend, DatabaseConnection, QueryResult, Statement, TransactionTrait,
    Value as DbValue,
};

use crate::db::Database;
use crate::registry::{AgentRegistry, SessionRegistry};
use crate::sandbox_policy::SandboxPolicyCatalog;
use crate::worker::launcher::WorkerLauncher;

/// Non-secret materialized Worker projection stored on `timer_assignments`
/// (#5771). Raw ENV variable values are NEVER placed here.
#[derive(Debug, Clone, Default)]
struct MaterializedAssignmentSummary {
    worker_id: Option<String>,
    worker_revision: Option<u64>,
    working_dir: Option<String>,
    provider_id: Option<String>,
    launch_mode: Option<String>,
    cleanup_policy: Option<String>,
    env_files: Vec<String>,
    /// Agent resolved from the referenced Worker target (if `worker_execution`).
    resolved_worker_agent_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct TimerServiceError {
    pub kind: TimerErrorKind,
    pub message: String,
}

impl TimerServiceError {
    pub fn new(kind: TimerErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for TimerServiceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for TimerServiceError {}

#[derive(Clone)]
pub struct TimerService {
    db: Arc<Database>,
    agent_registry: Arc<AgentRegistry>,
    session_registry: Arc<SessionRegistry>,
    sandbox_policies: Arc<SandboxPolicyCatalog>,
}

impl TimerService {
    pub fn new(
        db: Arc<Database>,
        agent_registry: Arc<AgentRegistry>,
        session_registry: Arc<SessionRegistry>,
    ) -> Self {
        Self {
            db,
            agent_registry,
            session_registry,
            sandbox_policies: Arc::new(SandboxPolicyCatalog::empty()),
        }
    }

    pub fn with_sandbox_policies(mut self, sandbox_policies: Arc<SandboxPolicyCatalog>) -> Self {
        self.sandbox_policies = sandbox_policies;
        self
    }

    /// Resolve a `worker_execution` or `session_submit_execution` binding
    /// against live Worker / Session ownership rules (#5771).
    async fn validate_execution_and_derive_summary(
        &self,
        owner: &TimerOwner,
        executor: &TimerExecutorBinding,
        placement: &TimerPlacementPolicy,
    ) -> std::result::Result<MaterializedAssignmentSummary, TimerServiceError> {
        if executor.executor_type == WORKER_EXECUTOR_TYPE
            && executor.executor_version == WORKER_EXECUTOR_VERSION
        {
            let cfg = validate_worker_execution_config(&executor.config)
                .map_err(|e| TimerServiceError::new(e.kind, e.message))?;
            let worker = match cfg.version_mode {
                WorkerVersionMode::FollowLatest => self
                    .db
                    .get_worker(&cfg.worker_id)
                    .await
                    .map_err(|e| {
                        TimerServiceError::new(
                            TimerErrorKind::Unavailable,
                            format!("failed to load Worker `{}`: {e}", cfg.worker_id),
                        )
                    })?
                    .ok_or_else(|| {
                        TimerServiceError::new(
                            TimerErrorKind::NotFound,
                            format!("Worker `{}` not found", cfg.worker_id),
                        )
                    })?,
                WorkerVersionMode::Pinned => {
                    let rev = cfg.pinned_revision.ok_or_else(|| {
                        TimerServiceError::new(
                            TimerErrorKind::Invalid,
                            "pinned worker_execution requires pinned_revision",
                        )
                    })?;
                    self.db
                        .get_worker_revision(&cfg.worker_id, rev)
                        .await
                        .map_err(|e| {
                            TimerServiceError::new(
                                TimerErrorKind::Unavailable,
                                format!("failed to load Worker `{}@r{rev}`: {e}", cfg.worker_id),
                            )
                        })?
                        .ok_or_else(|| {
                            TimerServiceError::new(
                                TimerErrorKind::NotFound,
                                format!("Worker `{}@r{rev}` not found", cfg.worker_id),
                            )
                        })?
                }
            };

            if let TimerOwner::Project { project_id } = owner {
                if let WorkerTarget::Project {
                    project_id: worker_pid,
                    ..
                } = &worker.target
                {
                    if worker_pid != project_id {
                        return Err(TimerServiceError::new(
                            TimerErrorKind::Unauthorized,
                            format!(
                                "Project Timer `{project_id}` cannot reference Worker targeting foreign Project `{worker_pid}`"
                            ),
                        ));
                    }
                }
            }

            let target = WorkerLauncher::resolve_target(&self.db, &self.sandbox_policies, &worker)
                .await
                .map_err(|e| TimerServiceError::new(map_worker_err(e.kind), e.message))?;
            let effective_env_files: Vec<String> = WorkerLauncher::effective_env_files(&target)
                .into_iter()
                .map(|r| r.name)
                .collect();
            let cleanup = cfg.cleanup_policy_override.unwrap_or(worker.cleanup_policy);

            return Ok(MaterializedAssignmentSummary {
                worker_id: Some(worker.worker_id),
                worker_revision: Some(worker.revision),
                working_dir: target.working_dir,
                provider_id: Some(worker.provider_id.as_str().to_string()),
                launch_mode: Some(worker.launch_mode.as_str().to_string()),
                cleanup_policy: Some(cleanup.as_str().to_string()),
                env_files: effective_env_files,
                resolved_worker_agent_id: Some(target.agent_id),
            });
        }

        if executor.executor_type == SESSION_SUBMIT_EXECUTOR_TYPE
            && executor.executor_version == SESSION_SUBMIT_EXECUTOR_VERSION
        {
            let cfg = validate_session_submit_execution_config(&executor.config)
                .map_err(|e| TimerServiceError::new(e.kind, e.message))?;
            match placement {
                TimerPlacementPolicy::SessionAffinity {
                    session_name,
                    instance_id,
                    ..
                } => {
                    if session_name != &cfg.target_session || instance_id != &cfg.target_instance_id
                    {
                        return Err(TimerServiceError::new(
                            TimerErrorKind::Invalid,
                            "session_submit_execution placement SessionAffinity must match target_session and target_instance_id",
                        ));
                    }
                }
                _ => {
                    return Err(TimerServiceError::new(
                        TimerErrorKind::Invalid,
                        "session_submit_execution requires placement_policy.kind = session_affinity",
                    ));
                }
            }
        }

        Ok(MaterializedAssignmentSummary::default())
    }

    fn conn(&self) -> &DatabaseConnection {
        self.db.connection()
    }

    /// Resolve a desired placement policy to one concrete `agent_id`.
    ///
    /// Fail-closed: unknown Agents, missing/mismatched Session incarnations,
    /// missing Projects, zero matching Project Locations, and ambiguous
    /// multi-Location Projects are all rejected with zero fallback.
    pub async fn resolve_placement(
        &self,
        owner: &TimerOwner,
        policy: &TimerPlacementPolicy,
    ) -> std::result::Result<String, TimerServiceError> {
        let resolved = match policy {
            TimerPlacementPolicy::Agent { agent_id } => {
                if self.agent_exists(agent_id).await? {
                    agent_id.clone()
                } else {
                    return Err(TimerServiceError::new(
                        TimerErrorKind::NotFound,
                        format!("assigned Agent `{agent_id}` is not registered"),
                    ));
                }
            }
            TimerPlacementPolicy::SessionAffinity {
                agent_id,
                session_name,
                instance_id,
            } => {
                let session_id = format!("{agent_id}:{session_name}");
                let Some(session) = self.session_registry.get(&session_id).await else {
                    return Err(TimerServiceError::new(
                        TimerErrorKind::NotFound,
                        format!("target Session `{session_id}` not found"),
                    ));
                };
                if session.instance_id.as_deref() != Some(instance_id.as_str()) {
                    return Err(TimerServiceError::new(
                        TimerErrorKind::RevisionConflict,
                        format!(
                            "target Session `{session_id}` instance mismatch (expected `{instance_id}`)"
                        ),
                    ));
                }
                if let TimerOwner::Project { project_id } = owner {
                    if let Some(binding) = self
                        .db
                        .get_session_project_binding(&session_id)
                        .await
                        .map_err(|e| {
                            TimerServiceError::new(
                                TimerErrorKind::Unavailable,
                                format!("failed to read Session project binding: {e}"),
                            )
                        })?
                    {
                        if binding.project_id != *project_id {
                            return Err(TimerServiceError::new(
                                TimerErrorKind::Unauthorized,
                                format!(
                                    "Session `{session_id}` belongs to foreign Project `{}` (owner is `{project_id}`)",
                                    binding.project_id
                                ),
                            ));
                        }
                    }
                }
                agent_id.clone()
            }
            TimerPlacementPolicy::ProjectLocationAffinity {
                project_id,
                location_id,
                checkout_mode: _,
                agent_id,
                path,
            } => {
                if let TimerOwner::Project {
                    project_id: owner_pid,
                } = owner
                {
                    if owner_pid != project_id {
                        return Err(TimerServiceError::new(
                            TimerErrorKind::Unauthorized,
                            format!(
                                "Project Timer `{owner_pid}` cannot target foreign Project `{project_id}`"
                            ),
                        ));
                    }
                }
                let project = self
                    .db
                    .get_project(project_id)
                    .await
                    .map_err(|e| {
                        TimerServiceError::new(
                            TimerErrorKind::Unavailable,
                            format!("failed to read Project `{project_id}`: {e}"),
                        )
                    })?
                    .ok_or_else(|| {
                        TimerServiceError::new(
                            TimerErrorKind::NotFound,
                            format!("Project `{project_id}` not found"),
                        )
                    })?;

                let selected = if let Some(loc_id) = location_id.as_deref() {
                    project
                        .locations
                        .iter()
                        .find(|loc| loc.location_id == loc_id)
                        .ok_or_else(|| {
                            TimerServiceError::new(
                                TimerErrorKind::NotFound,
                                format!("Project `{project_id}` has no Location `{loc_id}`"),
                            )
                        })?
                } else {
                    let matches: Vec<_> = project
                        .locations
                        .iter()
                        .filter(|loc| match agent_id {
                            Some(a) => loc.agent_id() == a.as_str(),
                            None => true,
                        })
                        .filter(|loc| match path {
                            Some(p) => loc.existing_path() == Some(p.as_str()),
                            None => true,
                        })
                        .collect();

                    match matches.as_slice() {
                        [] => {
                            return Err(TimerServiceError::new(
                                TimerErrorKind::NotFound,
                                format!("no matching Location found in Project `{project_id}`"),
                            ))
                        }
                        [single] => *single,
                        many => many
                            .iter()
                            .copied()
                            .find(|loc| loc.is_default)
                            .ok_or_else(|| {
                                TimerServiceError::new(
                                    TimerErrorKind::AmbiguousPlacement,
                                    format!(
                                        "Project `{project_id}` has {} matching Locations; specify location_id",
                                        many.len()
                                    ),
                                )
                            })?,
                    }
                };
                if self.agent_exists(selected.agent_id()).await? {
                    selected.agent_id().to_string()
                } else {
                    return Err(TimerServiceError::new(
                        TimerErrorKind::NotFound,
                        format!(
                            "Project Location Agent `{}` is not registered",
                            selected.agent_id()
                        ),
                    ));
                }
            }
        };

        // Fail closed when an online Agent advertises a protocol manifest that
        // lacks `agent.timer.apply` — never fall back to another Agent.
        if let Some(agent) = self.agent_registry.get(&resolved).await {
            if let Some(manifest) = &agent.protocol_manifest {
                if !manifest.carries("agent.timer.apply") {
                    return Err(TimerServiceError::new(
                        TimerErrorKind::CapabilityUnavailable,
                        format!(
                            "Agent `{resolved}` does not advertise required capability `agent.timer.apply`"
                        ),
                    ));
                }
            }
        }

        Ok(resolved)
    }

    async fn agent_exists(&self, agent_id: &str) -> std::result::Result<bool, TimerServiceError> {
        if self.agent_registry.get(agent_id).await.is_some() {
            return Ok(true);
        }
        let persisted = self.db.list_agents().await.map_err(|e| {
            TimerServiceError::new(
                TimerErrorKind::Unavailable,
                format!("failed to query registered Agents: {e}"),
            )
        })?;
        Ok(persisted.iter().any(|row| row.agent_id == agent_id))
    }

    /// Create a new Timer definition and initial assignment atomically.
    pub async fn create(
        &self,
        payload: &TimerCreatePayload,
    ) -> std::result::Result<(TimerDefinition, TimerAssignment), TimerServiceError> {
        let timer_id = match &payload.timer_id {
            Some(id) => {
                validate_timer_id(id).map_err(|e| TimerServiceError::new(e.kind, e.message))?;
                id.clone()
            }
            None => format!("{TIMER_ID_PREFIX}{}", uuid::Uuid::new_v4().simple()),
        };
        let name = validate_timer_name(&payload.name)
            .map_err(|e| TimerServiceError::new(e.kind, e.message))?;
        let description = validate_timer_description(payload.description.as_deref())
            .map_err(|e| TimerServiceError::new(e.kind, e.message))?;
        validate_timer_owner(&payload.owner)
            .map_err(|e| TimerServiceError::new(e.kind, e.message))?;
        validate_timer_schedule(&payload.schedule)
            .map_err(|e| TimerServiceError::new(e.kind, e.message))?;
        validate_executor_binding(&payload.executor)
            .map_err(|e| TimerServiceError::new(e.kind, e.message))?;
        validate_placement_policy(&payload.placement_policy)
            .map_err(|e| TimerServiceError::new(e.kind, e.message))?;
        validate_execution_policy(&payload.execution_policy)
            .map_err(|e| TimerServiceError::new(e.kind, e.message))?;

        let mat_summary = self
            .validate_execution_and_derive_summary(
                &payload.owner,
                &payload.executor,
                &payload.placement_policy,
            )
            .await?;
        let agent_id = self
            .resolve_placement(&payload.owner, &payload.placement_policy)
            .await?;
        if let Some(worker_agent) = mat_summary.resolved_worker_agent_id.as_deref() {
            if worker_agent != agent_id {
                return Err(TimerServiceError::new(
                    TimerErrorKind::Invalid,
                    format!(
                        "placement resolved to Agent `{agent_id}`, but referenced Worker targets Agent `{worker_agent}`"
                    ),
                ));
            }
        }
        let now_ms = chrono::Utc::now().timestamp_millis();
        let env_files_json = if mat_summary.env_files.is_empty() {
            None
        } else {
            serde_json::to_string(&mat_summary.env_files).ok()
        };

        let schedule_json = serde_json::to_string(&payload.schedule)
            .map_err(|e| TimerServiceError::new(TimerErrorKind::Invalid, e.to_string()))?;
        let executor_config_json = serde_json::to_string(&payload.executor.config)
            .map_err(|e| TimerServiceError::new(TimerErrorKind::Invalid, e.to_string()))?;
        let placement_policy_json = serde_json::to_string(&payload.placement_policy)
            .map_err(|e| TimerServiceError::new(TimerErrorKind::Invalid, e.to_string()))?;
        let execution_policy_json = serde_json::to_string(&payload.execution_policy)
            .map_err(|e| TimerServiceError::new(TimerErrorKind::Invalid, e.to_string()))?;

        let tx = self.conn().begin().await.map_err(|e| {
            TimerServiceError::new(TimerErrorKind::Unavailable, format!("db begin failed: {e}"))
        })?;

        let existing = tx
            .query_one_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "SELECT deleted_at_ms FROM timer_definitions WHERE timer_id = ?",
                [timer_id.clone().into()],
            ))
            .await
            .map_err(|e| {
                TimerServiceError::new(TimerErrorKind::Unavailable, format!("db check failed: {e}"))
            })?;
        if let Some(row) = existing {
            let deleted: Option<i64> = row.try_get("", "deleted_at_ms").ok().flatten();
            if deleted.is_some() {
                return Err(TimerServiceError::new(
                    TimerErrorKind::Tombstoned,
                    format!("timer_id `{timer_id}` was previously deleted and cannot be recreated"),
                ));
            }
            return Err(TimerServiceError::new(
                TimerErrorKind::Duplicate,
                format!("timer_id `{timer_id}` already exists"),
            ));
        }

        let initial_status = if payload.enabled {
            TimerDeploymentStatus::Pending
        } else {
            TimerDeploymentStatus::Disabled
        };

        tx.execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Sqlite,
            "INSERT INTO timer_definitions (
                timer_id, owner_kind, owner_id, name, description,
                schedule_json, executor_type, executor_version, config_revision,
                executor_config_json, placement_policy_json, execution_policy_json,
                enabled, revision, deleted_at_ms, created_at_ms, updated_at_ms
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, ?, ?)",
            [
                timer_id.clone().into(),
                payload.owner.owner_kind().into(),
                payload.owner.owner_id().into(),
                name.clone().into(),
                DbValue::String(description.clone()),
                schedule_json.into(),
                payload.executor.executor_type.clone().into(),
                (payload.executor.executor_version as i32).into(),
                (payload.executor.config_revision as i64).into(),
                executor_config_json.into(),
                placement_policy_json.into(),
                execution_policy_json.into(),
                payload.enabled.into(),
                1_i64.into(),
                now_ms.into(),
                now_ms.into(),
            ],
        ))
        .await
        .map_err(|e| {
            TimerServiceError::new(
                TimerErrorKind::Duplicate,
                format!("failed to insert timer `{timer_id}`: {e}"),
            )
        })?;

        tx.execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Sqlite,
            "INSERT INTO timer_assignments (
                timer_id, agent_id, epoch, desired_revision, applied_revision,
                deployment_status, provider_kind, next_due_at_ms, observed_at_ms,
                last_error, updated_at_ms,
                materialized_worker_id, materialized_worker_revision,
                materialized_working_dir, materialized_provider_id,
                materialized_launch_mode, materialized_cleanup_policy,
                materialized_env_files_json
            ) VALUES (?, ?, ?, ?, NULL, ?, NULL, NULL, NULL, NULL, ?, ?, ?, ?, ?, ?, ?, ?)",
            [
                timer_id.clone().into(),
                agent_id.clone().into(),
                1_i64.into(),
                1_i64.into(),
                initial_status.as_str().into(),
                now_ms.into(),
                DbValue::String(mat_summary.worker_id.clone()),
                DbValue::BigInt(mat_summary.worker_revision.map(|r| r as i64)),
                DbValue::String(mat_summary.working_dir.clone()),
                DbValue::String(mat_summary.provider_id.clone()),
                DbValue::String(mat_summary.launch_mode.clone()),
                DbValue::String(mat_summary.cleanup_policy.clone()),
                DbValue::String(env_files_json),
            ],
        ))
        .await
        .map_err(|e| {
            TimerServiceError::new(
                TimerErrorKind::Unavailable,
                format!("failed to insert timer assignment: {e}"),
            )
        })?;

        tx.commit().await.map_err(|e| {
            TimerServiceError::new(
                TimerErrorKind::Unavailable,
                format!("db commit failed: {e}"),
            )
        })?;

        let definition = TimerDefinition {
            timer_id: timer_id.clone(),
            owner: payload.owner.clone(),
            name,
            description,
            schedule: payload.schedule.clone(),
            executor: payload.executor.clone(),
            placement_policy: payload.placement_policy.clone(),
            execution_policy: payload.execution_policy.clone(),
            enabled: payload.enabled,
            revision: 1,
            deleted_at_ms: None,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
        };
        let assignment = TimerAssignment {
            timer_id,
            agent_id,
            epoch: 1,
            desired_revision: 1,
            applied_revision: None,
            deployment_status: initial_status,
            provider_kind: None,
            next_due_at_ms: None,
            observed_at_ms: None,
            last_error: None,
            last_run_id: None,
            last_run_status: None,
            last_run_at_ms: None,
            last_run_error: None,
            materialized_worker_id: mat_summary.worker_id,
            materialized_worker_revision: mat_summary.worker_revision,
            materialized_working_dir: mat_summary.working_dir,
            materialized_provider_id: mat_summary.provider_id,
            materialized_launch_mode: mat_summary.launch_mode,
            materialized_cleanup_policy: mat_summary.cleanup_policy,
            materialized_env_files: mat_summary.env_files,
            updated_at_ms: now_ms,
        };
        Ok((definition, assignment))
    }

    /// Update an existing Timer with durable compare-and-swap on
    /// `expected_revision`.
    pub async fn update(
        &self,
        payload: &TimerUpdatePayload,
    ) -> std::result::Result<(TimerDefinition, TimerAssignment), TimerServiceError> {
        let name = validate_timer_name(&payload.name)
            .map_err(|e| TimerServiceError::new(e.kind, e.message))?;
        let description = validate_timer_description(payload.description.as_deref())
            .map_err(|e| TimerServiceError::new(e.kind, e.message))?;
        validate_timer_schedule(&payload.schedule)
            .map_err(|e| TimerServiceError::new(e.kind, e.message))?;
        validate_executor_binding(&payload.executor)
            .map_err(|e| TimerServiceError::new(e.kind, e.message))?;
        validate_placement_policy(&payload.placement_policy)
            .map_err(|e| TimerServiceError::new(e.kind, e.message))?;
        validate_execution_policy(&payload.execution_policy)
            .map_err(|e| TimerServiceError::new(e.kind, e.message))?;

        // Validate existence, revision, executor (Worker lookup), and placement
        // BEFORE opening the write transaction so SQLite pool reads do not
        // deadlock against an open transaction. The write transaction below
        // re-checks tombstone/revision for strict CAS atomicity.
        let Some(existing_def) = load_definition_conn(self.conn(), &payload.timer_id).await? else {
            return Err(TimerServiceError::new(
                TimerErrorKind::NotFound,
                format!("timer `{}` not found", payload.timer_id),
            ));
        };
        if existing_def.deleted_at_ms.is_some() {
            return Err(TimerServiceError::new(
                TimerErrorKind::Tombstoned,
                format!("timer `{}` has been deleted", payload.timer_id),
            ));
        }
        if existing_def.revision != payload.expected_revision {
            return Err(TimerServiceError::new(
                TimerErrorKind::RevisionConflict,
                format!(
                    "revision_conflict: expected revision {}, current revision is {}",
                    payload.expected_revision, existing_def.revision
                ),
            ));
        }

        let mat_summary = self
            .validate_execution_and_derive_summary(
                &existing_def.owner,
                &payload.executor,
                &payload.placement_policy,
            )
            .await?;
        let new_agent_id = self
            .resolve_placement(&existing_def.owner, &payload.placement_policy)
            .await?;
        if let Some(worker_agent) = mat_summary.resolved_worker_agent_id.as_deref() {
            if worker_agent != new_agent_id {
                return Err(TimerServiceError::new(
                    TimerErrorKind::Invalid,
                    format!(
                        "placement resolved to Agent `{new_agent_id}`, but referenced Worker targets Agent `{worker_agent}`"
                    ),
                ));
            }
        }
        let env_files_json = if mat_summary.env_files.is_empty() {
            None
        } else {
            serde_json::to_string(&mat_summary.env_files).ok()
        };

        let tx = self.conn().begin().await.map_err(|e| {
            TimerServiceError::new(TimerErrorKind::Unavailable, format!("db begin failed: {e}"))
        })?;

        let Some(current_def) = load_definition_tx(&tx, &payload.timer_id).await? else {
            return Err(TimerServiceError::new(
                TimerErrorKind::NotFound,
                format!("timer `{}` not found", payload.timer_id),
            ));
        };
        if current_def.deleted_at_ms.is_some() {
            return Err(TimerServiceError::new(
                TimerErrorKind::Tombstoned,
                format!("timer `{}` has been deleted", payload.timer_id),
            ));
        }
        if current_def.revision != payload.expected_revision {
            return Err(TimerServiceError::new(
                TimerErrorKind::RevisionConflict,
                format!(
                    "revision_conflict: expected revision {}, current revision is {}",
                    payload.expected_revision, current_def.revision
                ),
            ));
        }

        let Some(current_assignment) = load_assignment_tx(&tx, &payload.timer_id).await? else {
            return Err(TimerServiceError::new(
                TimerErrorKind::Unavailable,
                format!("assignment missing for timer `{}`", payload.timer_id),
            ));
        };

        let next_revision = current_def.revision + 1;
        let next_config_revision = if current_def.executor.config != payload.executor.config
            || current_def.executor.executor_type != payload.executor.executor_type
            || current_def.executor.executor_version != payload.executor.executor_version
        {
            current_def.executor.config_revision + 1
        } else {
            current_def.executor.config_revision
        };
        let next_epoch = if current_assignment.agent_id != new_agent_id {
            current_assignment.epoch + 1
        } else {
            current_assignment.epoch
        };

        let now_ms = chrono::Utc::now().timestamp_millis();
        let schedule_json = serde_json::to_string(&payload.schedule)
            .map_err(|e| TimerServiceError::new(TimerErrorKind::Invalid, e.to_string()))?;
        let executor_config_json = serde_json::to_string(&payload.executor.config)
            .map_err(|e| TimerServiceError::new(TimerErrorKind::Invalid, e.to_string()))?;
        let placement_policy_json = serde_json::to_string(&payload.placement_policy)
            .map_err(|e| TimerServiceError::new(TimerErrorKind::Invalid, e.to_string()))?;
        let execution_policy_json = serde_json::to_string(&payload.execution_policy)
            .map_err(|e| TimerServiceError::new(TimerErrorKind::Invalid, e.to_string()))?;

        let res = tx
            .execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "UPDATE timer_definitions SET
                    name = ?, description = ?, schedule_json = ?,
                    executor_type = ?, executor_version = ?, config_revision = ?,
                    executor_config_json = ?, placement_policy_json = ?,
                    execution_policy_json = ?, enabled = ?, revision = ?, updated_at_ms = ?
                 WHERE timer_id = ? AND revision = ? AND deleted_at_ms IS NULL",
                [
                    name.clone().into(),
                    DbValue::String(description.clone()),
                    schedule_json.into(),
                    payload.executor.executor_type.clone().into(),
                    (payload.executor.executor_version as i32).into(),
                    (next_config_revision as i64).into(),
                    executor_config_json.into(),
                    placement_policy_json.into(),
                    execution_policy_json.into(),
                    payload.enabled.into(),
                    (next_revision as i64).into(),
                    now_ms.into(),
                    payload.timer_id.clone().into(),
                    (payload.expected_revision as i64).into(),
                ],
            ))
            .await
            .map_err(|e| {
                TimerServiceError::new(
                    TimerErrorKind::Unavailable,
                    format!("failed to update timer: {e}"),
                )
            })?;
        if res.rows_affected() != 1 {
            return Err(TimerServiceError::new(
                TimerErrorKind::RevisionConflict,
                "revision_conflict: concurrent update modified this Timer",
            ));
        }

        let next_status = if payload.enabled {
            TimerDeploymentStatus::Pending
        } else {
            TimerDeploymentStatus::Disabled
        };
        let applied_reset = if current_assignment.agent_id != new_agent_id {
            DbValue::BigInt(None)
        } else {
            DbValue::BigInt(current_assignment.applied_revision.map(|r| r as i64))
        };

        tx.execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Sqlite,
            "UPDATE timer_assignments SET
                agent_id = ?, epoch = ?, desired_revision = ?,
                applied_revision = ?, deployment_status = ?, updated_at_ms = ?,
                materialized_worker_id = ?, materialized_worker_revision = ?,
                materialized_working_dir = ?, materialized_provider_id = ?,
                materialized_launch_mode = ?, materialized_cleanup_policy = ?,
                materialized_env_files_json = ?
             WHERE timer_id = ?",
            [
                new_agent_id.clone().into(),
                (next_epoch as i64).into(),
                (next_revision as i64).into(),
                applied_reset,
                next_status.as_str().into(),
                now_ms.into(),
                DbValue::String(mat_summary.worker_id.clone()),
                DbValue::BigInt(mat_summary.worker_revision.map(|r| r as i64)),
                DbValue::String(mat_summary.working_dir.clone()),
                DbValue::String(mat_summary.provider_id.clone()),
                DbValue::String(mat_summary.launch_mode.clone()),
                DbValue::String(mat_summary.cleanup_policy.clone()),
                DbValue::String(env_files_json),
                payload.timer_id.clone().into(),
            ],
        ))
        .await
        .map_err(|e| {
            TimerServiceError::new(
                TimerErrorKind::Unavailable,
                format!("failed to update timer assignment: {e}"),
            )
        })?;

        tx.commit().await.map_err(|e| {
            TimerServiceError::new(
                TimerErrorKind::Unavailable,
                format!("db commit failed: {e}"),
            )
        })?;

        let definition = TimerDefinition {
            timer_id: current_def.timer_id,
            owner: current_def.owner,
            name,
            description,
            schedule: payload.schedule.clone(),
            executor: TimerExecutorBinding {
                executor_type: payload.executor.executor_type.clone(),
                executor_version: payload.executor.executor_version,
                config_revision: next_config_revision,
                config: payload.executor.config.clone(),
            },
            placement_policy: payload.placement_policy.clone(),
            execution_policy: payload.execution_policy.clone(),
            enabled: payload.enabled,
            revision: next_revision,
            deleted_at_ms: None,
            created_at_ms: current_def.created_at_ms,
            updated_at_ms: now_ms,
        };
        let assignment = TimerAssignment {
            timer_id: definition.timer_id.clone(),
            agent_id: new_agent_id.clone(),
            epoch: next_epoch,
            desired_revision: next_revision,
            applied_revision: if current_assignment.agent_id != new_agent_id {
                None
            } else {
                current_assignment.applied_revision
            },
            deployment_status: next_status,
            provider_kind: current_assignment.provider_kind,
            next_due_at_ms: current_assignment.next_due_at_ms,
            observed_at_ms: current_assignment.observed_at_ms,
            last_error: None,
            last_run_id: current_assignment.last_run_id,
            last_run_status: current_assignment.last_run_status,
            last_run_at_ms: current_assignment.last_run_at_ms,
            last_run_error: current_assignment.last_run_error,
            materialized_worker_id: mat_summary.worker_id,
            materialized_worker_revision: mat_summary.worker_revision,
            materialized_working_dir: mat_summary.working_dir,
            materialized_provider_id: mat_summary.provider_id,
            materialized_launch_mode: mat_summary.launch_mode,
            materialized_cleanup_policy: mat_summary.cleanup_policy,
            materialized_env_files: mat_summary.env_files,
            updated_at_ms: now_ms,
        };
        Ok((definition, assignment))
    }

    /// Pause or resume a Timer with durable CAS.
    pub async fn set_enabled(
        &self,
        timer_id: &str,
        expected_revision: u64,
        enabled: bool,
    ) -> std::result::Result<(TimerDefinition, TimerAssignment), TimerServiceError> {
        let now_ms = chrono::Utc::now().timestamp_millis();
        let tx = self.conn().begin().await.map_err(|e| {
            TimerServiceError::new(TimerErrorKind::Unavailable, format!("db begin failed: {e}"))
        })?;
        let Some(mut def) = load_definition_tx(&tx, timer_id).await? else {
            return Err(TimerServiceError::new(
                TimerErrorKind::NotFound,
                format!("timer `{timer_id}` not found"),
            ));
        };
        if def.deleted_at_ms.is_some() {
            return Err(TimerServiceError::new(
                TimerErrorKind::Tombstoned,
                format!("timer `{timer_id}` has been deleted"),
            ));
        }
        if def.revision != expected_revision {
            return Err(TimerServiceError::new(
                TimerErrorKind::RevisionConflict,
                format!(
                    "revision_conflict: expected revision {expected_revision}, current revision is {}",
                    def.revision
                ),
            ));
        }
        let Some(mut assignment) = load_assignment_tx(&tx, timer_id).await? else {
            return Err(TimerServiceError::new(
                TimerErrorKind::Unavailable,
                format!("assignment missing for timer `{timer_id}`"),
            ));
        };

        let next_revision = def.revision + 1;
        let res = tx
            .execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "UPDATE timer_definitions SET enabled = ?, revision = ?, updated_at_ms = ?
                 WHERE timer_id = ? AND revision = ? AND deleted_at_ms IS NULL",
                [
                    enabled.into(),
                    (next_revision as i64).into(),
                    now_ms.into(),
                    timer_id.into(),
                    (expected_revision as i64).into(),
                ],
            ))
            .await
            .map_err(|e| {
                TimerServiceError::new(
                    TimerErrorKind::Unavailable,
                    format!("db update failed: {e}"),
                )
            })?;
        if res.rows_affected() != 1 {
            return Err(TimerServiceError::new(
                TimerErrorKind::RevisionConflict,
                "revision_conflict: concurrent update modified this Timer",
            ));
        }

        let next_status = if enabled {
            TimerDeploymentStatus::Pending
        } else {
            TimerDeploymentStatus::Disabled
        };
        tx.execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Sqlite,
            "UPDATE timer_assignments SET desired_revision = ?, deployment_status = ?, updated_at_ms = ?
             WHERE timer_id = ?",
            [
                (next_revision as i64).into(),
                next_status.as_str().into(),
                now_ms.into(),
                timer_id.into(),
            ],
        ))
        .await
        .map_err(|e| {
            TimerServiceError::new(TimerErrorKind::Unavailable, format!("db update failed: {e}"))
        })?;

        tx.commit().await.map_err(|e| {
            TimerServiceError::new(
                TimerErrorKind::Unavailable,
                format!("db commit failed: {e}"),
            )
        })?;

        def.enabled = enabled;
        def.revision = next_revision;
        def.updated_at_ms = now_ms;
        assignment.desired_revision = next_revision;
        assignment.deployment_status = next_status;
        assignment.updated_at_ms = now_ms;
        Ok((def, assignment))
    }

    /// Delete a Timer with durable CAS, producing a tombstone that prevents
    /// resurrection on reconnect reconciliation.
    pub async fn delete(
        &self,
        timer_id: &str,
        expected_revision: u64,
    ) -> std::result::Result<(String, TimerTombstone), TimerServiceError> {
        let now_ms = chrono::Utc::now().timestamp_millis();
        let tx = self.conn().begin().await.map_err(|e| {
            TimerServiceError::new(TimerErrorKind::Unavailable, format!("db begin failed: {e}"))
        })?;
        let Some(def) = load_definition_tx(&tx, timer_id).await? else {
            return Err(TimerServiceError::new(
                TimerErrorKind::NotFound,
                format!("timer `{timer_id}` not found"),
            ));
        };
        if def.deleted_at_ms.is_some() {
            return Err(TimerServiceError::new(
                TimerErrorKind::Tombstoned,
                format!("timer `{timer_id}` is already deleted"),
            ));
        }
        if def.revision != expected_revision {
            return Err(TimerServiceError::new(
                TimerErrorKind::RevisionConflict,
                format!(
                    "revision_conflict: expected revision {expected_revision}, current revision is {}",
                    def.revision
                ),
            ));
        }
        let Some(assignment) = load_assignment_tx(&tx, timer_id).await? else {
            return Err(TimerServiceError::new(
                TimerErrorKind::Unavailable,
                format!("assignment missing for timer `{timer_id}`"),
            ));
        };

        let next_revision = def.revision + 1;
        let next_epoch = assignment.epoch + 1;
        let res = tx
            .execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "UPDATE timer_definitions SET enabled = 0, revision = ?, deleted_at_ms = ?, updated_at_ms = ?
                 WHERE timer_id = ? AND revision = ? AND deleted_at_ms IS NULL",
                [
                    (next_revision as i64).into(),
                    now_ms.into(),
                    now_ms.into(),
                    timer_id.into(),
                    (expected_revision as i64).into(),
                ],
            ))
            .await
            .map_err(|e| {
                TimerServiceError::new(TimerErrorKind::Unavailable, format!("db delete failed: {e}"))
            })?;
        if res.rows_affected() != 1 {
            return Err(TimerServiceError::new(
                TimerErrorKind::RevisionConflict,
                "revision_conflict: concurrent update modified this Timer",
            ));
        }

        tx.execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Sqlite,
            "UPDATE timer_assignments SET epoch = ?, desired_revision = ?, deployment_status = ?, updated_at_ms = ?
             WHERE timer_id = ?",
            [
                (next_epoch as i64).into(),
                (next_revision as i64).into(),
                TimerDeploymentStatus::Tombstoned.as_str().into(),
                now_ms.into(),
                timer_id.into(),
            ],
        ))
        .await
        .map_err(|e| {
            TimerServiceError::new(
                TimerErrorKind::Unavailable,
                format!("db tombstone assignment update failed: {e}"),
            )
        })?;

        tx.commit().await.map_err(|e| {
            TimerServiceError::new(
                TimerErrorKind::Unavailable,
                format!("db commit failed: {e}"),
            )
        })?;

        Ok((
            assignment.agent_id,
            TimerTombstone {
                timer_id: timer_id.to_string(),
                epoch: next_epoch,
                revision: next_revision,
                deleted_at_ms: now_ms,
            },
        ))
    }

    pub async fn get(
        &self,
        timer_id: &str,
    ) -> std::result::Result<Option<(TimerDefinition, Option<TimerAssignment>)>, TimerServiceError>
    {
        let Some(def) = load_definition_conn(self.conn(), timer_id).await? else {
            return Ok(None);
        };
        let mut assignment = load_assignment_conn(self.conn(), timer_id).await?;
        if let Some(a) = assignment.as_mut() {
            self.enrich_assignment_latest_run(a).await;
        }
        Ok(Some((def, assignment)))
    }

    pub async fn list(
        &self,
        project_id: Option<&str>,
        agent_id: Option<&str>,
        include_deleted: bool,
    ) -> std::result::Result<Vec<TimerSummary>, TimerServiceError> {
        let sql = if include_deleted {
            "SELECT * FROM timer_definitions ORDER BY updated_at_ms DESC"
        } else {
            "SELECT * FROM timer_definitions WHERE deleted_at_ms IS NULL ORDER BY updated_at_ms DESC"
        };
        let rows = self
            .conn()
            .query_all_raw(Statement::from_string(DatabaseBackend::Sqlite, sql))
            .await
            .map_err(|e| {
                TimerServiceError::new(TimerErrorKind::Unavailable, format!("list failed: {e}"))
            })?;

        let mut out = Vec::new();
        for row in rows {
            let def = decode_definition(&row)?;
            if let Some(pid) = project_id {
                let owned_by_project =
                    matches!(&def.owner, TimerOwner::Project { project_id: p } if p == pid);
                let placed_in_project = matches!(&def.placement_policy, TimerPlacementPolicy::ProjectLocationAffinity { project_id: p, .. } if p == pid);
                if !owned_by_project && !placed_in_project {
                    continue;
                }
            }
            let mut assignment = load_assignment_conn(self.conn(), &def.timer_id).await?;
            if let Some(aid) = agent_id {
                if assignment.as_ref().map(|a| a.agent_id.as_str()) != Some(aid) {
                    continue;
                }
            }
            if let Some(a) = assignment.as_mut() {
                self.enrich_assignment_latest_run(a).await;
            }
            out.push(TimerSummary {
                timer: def,
                assignment,
            });
        }
        Ok(out)
    }

    pub async fn assignments(
        &self,
        timer_id: Option<&str>,
        agent_id: Option<&str>,
    ) -> std::result::Result<Vec<TimerAssignment>, TimerServiceError> {
        let rows = self
            .conn()
            .query_all_raw(Statement::from_string(
                DatabaseBackend::Sqlite,
                "SELECT * FROM timer_assignments ORDER BY updated_at_ms DESC",
            ))
            .await
            .map_err(|e| {
                TimerServiceError::new(
                    TimerErrorKind::Unavailable,
                    format!("assignments query failed: {e}"),
                )
            })?;
        let mut out = Vec::new();
        for row in rows {
            let mut a = decode_assignment(&row)?;
            if let Some(tid) = timer_id {
                if a.timer_id != tid {
                    continue;
                }
            }
            if let Some(aid) = agent_id {
                if a.agent_id != aid {
                    continue;
                }
            }
            self.enrich_assignment_latest_run(&mut a).await;
            out.push(a);
        }
        Ok(out)
    }

    /// Record Agent-observed state with strict `(epoch, applied_revision)`
    /// fencing and tombstone protection.
    ///
    /// Returns `Ok(true)` if the observation updated the stored row, `Ok(false)`
    /// if ignored as stale/foreign/tombstoned.
    pub async fn record_observed(
        &self,
        agent_id: &str,
        entry: &TimerObservedEntry,
    ) -> std::result::Result<bool, TimerServiceError> {
        let tx = self.conn().begin().await.map_err(|e| {
            TimerServiceError::new(TimerErrorKind::Unavailable, format!("db begin failed: {e}"))
        })?;
        let Some(def) = load_definition_tx(&tx, &entry.timer_id).await? else {
            return Ok(false);
        };
        let Some(assignment) = load_assignment_tx(&tx, &entry.timer_id).await? else {
            return Ok(false);
        };
        if assignment.agent_id != agent_id {
            return Ok(false);
        }
        if entry.epoch < assignment.epoch {
            return Ok(false);
        }
        if entry.epoch == assignment.epoch {
            if let Some(prev_applied) = assignment.applied_revision {
                if entry.applied_revision < prev_applied {
                    return Ok(false);
                }
            }
            if entry.applied_revision > assignment.desired_revision {
                return Ok(false);
            }
        } else {
            // An observation from a future epoch is invalid.
            return Ok(false);
        }
        // Tombstoned Timer can never be marked ready/active again.
        if def.deleted_at_ms.is_some()
            && entry.deployment_status != TimerDeploymentStatus::Tombstoned
        {
            return Ok(false);
        }

        // A stale applied revision must never be projected as Ready.
        let effective_status = if entry.applied_revision < assignment.desired_revision
            && entry.deployment_status == TimerDeploymentStatus::Ready
        {
            TimerDeploymentStatus::Pending
        } else {
            entry.deployment_status
        };

        let now_ms = chrono::Utc::now().timestamp_millis();
        tx.execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Sqlite,
            "UPDATE timer_assignments SET
                applied_revision = ?, deployment_status = ?, provider_kind = ?,
                next_due_at_ms = ?, observed_at_ms = ?, last_error = ?, updated_at_ms = ?
             WHERE timer_id = ? AND agent_id = ? AND epoch = ?",
            [
                (entry.applied_revision as i64).into(),
                effective_status.as_str().into(),
                DbValue::String(entry.provider_kind.clone()),
                DbValue::BigInt(entry.next_due_at_ms),
                entry.observed_at_ms.into(),
                DbValue::String(entry.last_error.clone()),
                now_ms.into(),
                entry.timer_id.clone().into(),
                agent_id.into(),
                (assignment.epoch as i64).into(),
            ],
        ))
        .await
        .map_err(|e| {
            TimerServiceError::new(
                TimerErrorKind::Unavailable,
                format!("record_observed failed: {e}"),
            )
        })?;
        tx.commit().await.map_err(|e| {
            TimerServiceError::new(
                TimerErrorKind::Unavailable,
                format!("db commit failed: {e}"),
            )
        })?;
        Ok(true)
    }

    /// Mark an assignment degraded when delivery fails or the Agent is offline.
    /// Never overwrites a tombstone or marks the assignment Ready.
    pub async fn mark_delivery_failed(
        &self,
        timer_id: &str,
        epoch: u64,
        reason: &str,
    ) -> Result<()> {
        let now_ms = chrono::Utc::now().timestamp_millis();
        self.conn()
            .execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "UPDATE timer_assignments SET
                    deployment_status = CASE WHEN deployment_status = 'tombstoned' THEN 'tombstoned' ELSE 'degraded' END,
                    last_error = ?,
                    updated_at_ms = ?
                 WHERE timer_id = ? AND epoch = ?",
                [reason.into(), now_ms.into(), timer_id.into(), (epoch as i64).into()],
            ))
            .await
            .context("failed to mark timer delivery degraded")?;
        Ok(())
    }

    /// Build an epoch-fenced authorization lease for an assigned Timer (#3809).
    /// Returns the minimal explicit permissions authorized for a Timer's
    /// bound Executor (`worker_execution` v1, `session_submit_execution` v1,
    /// and legacy `session` v1); arbitrary extensions receive none.
    pub fn authorized_permissions_for(def: &TimerDefinition) -> Vec<String> {
        match (
            def.executor.executor_type.as_str(),
            def.executor.executor_version,
        ) {
            (WORKER_EXECUTOR_TYPE, WORKER_EXECUTOR_VERSION) => {
                vec![WORKER_EXECUTOR_PERMISSION.into()]
            }
            (SESSION_SUBMIT_EXECUTOR_TYPE, SESSION_SUBMIT_EXECUTOR_VERSION) => {
                vec![SESSION_SUBMIT_EXECUTOR_PERMISSION.into()]
            }
            (SESSION_EXECUTOR_TYPE, SESSION_EXECUTOR_VERSION) => {
                vec![SESSION_EXECUTOR_PERMISSION.into()]
            }
            _ => Vec::new(),
        }
    }

    /// Re-materialize all non-deleted `follow_latest` `worker_execution` Timers
    /// referencing `worker`, advancing their revision (and `epoch` if the
    /// Worker's target Agent changed). `pinned` Timers are left completely
    /// untouched (#5771).
    ///
    /// Returns `(updated_pairs, skipped_pinned_timer_ids)`.
    pub async fn re_materialize_timers_for_worker(
        &self,
        worker: &WorkerDefinition,
    ) -> std::result::Result<
        (Vec<(TimerDefinition, TimerAssignment)>, Vec<String>),
        TimerServiceError,
    > {
        let target = WorkerLauncher::resolve_target(&self.db, &self.sandbox_policies, worker)
            .await
            .map_err(|e| TimerServiceError::new(map_worker_err(e.kind), e.message))?;
        let effective_env_files: Vec<String> = WorkerLauncher::effective_env_files(&target)
            .into_iter()
            .map(|r| r.name)
            .collect();
        let env_files_json = if effective_env_files.is_empty() {
            None
        } else {
            serde_json::to_string(&effective_env_files).ok()
        };

        let summaries = self.list(None, None, false).await?;
        let mut updated = Vec::new();
        let mut skipped_pinned = Vec::new();
        let now_ms = chrono::Utc::now().timestamp_millis();

        for summary in summaries {
            let def = summary.timer;
            if def.executor.executor_type != WORKER_EXECUTOR_TYPE
                || def.executor.executor_version != WORKER_EXECUTOR_VERSION
            {
                continue;
            }
            let Ok(cfg) = validate_worker_execution_config(&def.executor.config) else {
                continue;
            };
            if cfg.worker_id != worker.worker_id {
                continue;
            }
            if cfg.version_mode == WorkerVersionMode::Pinned {
                skipped_pinned.push(def.timer_id);
                continue;
            }

            let Some(current_assignment) = summary.assignment else {
                continue;
            };
            let cleanup = cfg.cleanup_policy_override.unwrap_or(worker.cleanup_policy);
            let next_revision = def.revision + 1;
            let next_epoch = if current_assignment.agent_id != target.agent_id {
                current_assignment.epoch + 1
            } else {
                current_assignment.epoch
            };
            let next_placement = match &worker.target {
                WorkerTarget::Project {
                    project_id,
                    location_id,
                    checkout_mode,
                    agent_id,
                    path,
                } => TimerPlacementPolicy::ProjectLocationAffinity {
                    project_id: project_id.clone(),
                    location_id: location_id.clone().or_else(|| target.location_id.clone()),
                    checkout_mode: checkout_mode.or(target.checkout_mode),
                    agent_id: agent_id.clone().or_else(|| Some(target.agent_id.clone())),
                    path: path.clone().or_else(|| target.working_dir.clone()),
                },
                WorkerTarget::Direct { agent_id, .. } => TimerPlacementPolicy::Agent {
                    agent_id: agent_id.clone(),
                },
            };
            let placement_json = serde_json::to_string(&next_placement)
                .map_err(|e| TimerServiceError::new(TimerErrorKind::Invalid, e.to_string()))?;
            let next_status = if def.enabled {
                TimerDeploymentStatus::Pending
            } else {
                TimerDeploymentStatus::Disabled
            };
            let applied_reset = if current_assignment.agent_id != target.agent_id {
                DbValue::BigInt(None)
            } else {
                DbValue::BigInt(current_assignment.applied_revision.map(|r| r as i64))
            };

            let tx = self.conn().begin().await.map_err(|e| {
                TimerServiceError::new(TimerErrorKind::Unavailable, format!("db begin failed: {e}"))
            })?;
            let res = tx
                .execute_raw(Statement::from_sql_and_values(
                    DatabaseBackend::Sqlite,
                    "UPDATE timer_definitions SET
                        placement_policy_json = ?, revision = ?, updated_at_ms = ?
                     WHERE timer_id = ? AND revision = ? AND deleted_at_ms IS NULL",
                    [
                        placement_json.into(),
                        (next_revision as i64).into(),
                        now_ms.into(),
                        def.timer_id.clone().into(),
                        (def.revision as i64).into(),
                    ],
                ))
                .await
                .map_err(|e| {
                    TimerServiceError::new(
                        TimerErrorKind::Unavailable,
                        format!("re-materialize timer update failed: {e}"),
                    )
                })?;
            if res.rows_affected() != 1 {
                continue;
            }

            tx.execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "UPDATE timer_assignments SET
                    agent_id = ?, epoch = ?, desired_revision = ?,
                    applied_revision = ?, deployment_status = ?, updated_at_ms = ?,
                    materialized_worker_id = ?, materialized_worker_revision = ?,
                    materialized_working_dir = ?, materialized_provider_id = ?,
                    materialized_launch_mode = ?, materialized_cleanup_policy = ?,
                    materialized_env_files_json = ?
                 WHERE timer_id = ?",
                [
                    target.agent_id.clone().into(),
                    (next_epoch as i64).into(),
                    (next_revision as i64).into(),
                    applied_reset,
                    next_status.as_str().into(),
                    now_ms.into(),
                    DbValue::String(Some(worker.worker_id.clone())),
                    DbValue::BigInt(Some(worker.revision as i64)),
                    DbValue::String(target.working_dir.clone()),
                    DbValue::String(Some(worker.provider_id.as_str().to_string())),
                    DbValue::String(Some(worker.launch_mode.as_str().to_string())),
                    DbValue::String(Some(cleanup.as_str().to_string())),
                    DbValue::String(env_files_json.clone()),
                    def.timer_id.clone().into(),
                ],
            ))
            .await
            .map_err(|e| {
                TimerServiceError::new(
                    TimerErrorKind::Unavailable,
                    format!("re-materialize assignment update failed: {e}"),
                )
            })?;

            tx.commit().await.map_err(|e| {
                TimerServiceError::new(
                    TimerErrorKind::Unavailable,
                    format!("db commit failed: {e}"),
                )
            })?;

            let mut next_def = def;
            next_def.placement_policy = next_placement;
            next_def.revision = next_revision;
            next_def.updated_at_ms = now_ms;

            let mut next_assign = current_assignment;
            if next_assign.agent_id != target.agent_id {
                next_assign.applied_revision = None;
            }
            next_assign.agent_id = target.agent_id.clone();
            next_assign.epoch = next_epoch;
            next_assign.desired_revision = next_revision;
            next_assign.deployment_status = next_status;
            next_assign.materialized_worker_id = Some(worker.worker_id.clone());
            next_assign.materialized_worker_revision = Some(worker.revision);
            next_assign.materialized_working_dir = target.working_dir.clone();
            next_assign.materialized_provider_id = Some(worker.provider_id.as_str().to_string());
            next_assign.materialized_launch_mode = Some(worker.launch_mode.as_str().to_string());
            next_assign.materialized_cleanup_policy = Some(cleanup.as_str().to_string());
            next_assign.materialized_env_files = effective_env_files.clone();
            next_assign.updated_at_ms = now_ms;

            updated.push((next_def, next_assign));
        }

        Ok((updated, skipped_pinned))
    }

    pub fn build_lease(
        definition: &TimerDefinition,
        agent_id: &str,
        epoch: u64,
        authorized_permissions: Vec<String>,
        now_ms: i64,
    ) -> TimerExecutionLease {
        let ttl_ms = match definition.execution_policy.connectivity_mode {
            TimerConnectivityMode::OfflineAllowed { lease_ttl_seconds } => {
                i64::try_from(lease_ttl_seconds.saturating_mul(1000)).unwrap_or(3_600_000)
            }
            TimerConnectivityMode::OnlineRequired => 15 * 60 * 1000,
        };
        TimerExecutionLease {
            timer_id: definition.timer_id.clone(),
            agent_id: agent_id.to_string(),
            epoch,
            desired_revision: definition.revision,
            mode: definition.execution_policy.connectivity_mode.clone(),
            authorized_permissions,
            issued_at_ms: now_ms,
            expires_at_ms: now_ms.saturating_add(ttl_ms),
            revoked: !definition.enabled || definition.deleted_at_ms.is_some(),
        }
    }

    /// Record sanitized Agent-reported Timer runs with strict `agent_id` and
    /// epoch fencing (#3809). Never accepts raw credentials or
    /// `exactly_once_guaranteed=true`.
    pub async fn record_agent_runs(
        &self,
        agent_id: &str,
        runs: &[TimerRunRecord],
    ) -> std::result::Result<Vec<TimerRunRecord>, TimerServiceError> {
        let mut accepted = Vec::new();
        for run in runs.iter().take(TIMER_RUNS_REPORT_MAX_BATCH) {
            if run.agent_id != agent_id {
                continue;
            }
            validate_timer_run_record(run)
                .map_err(|e| TimerServiceError::new(e.kind, e.message))?;
            let Some(assignment) = load_assignment_conn(self.conn(), &run.timer_id).await? else {
                continue;
            };
            if assignment.agent_id != agent_id || run.epoch != assignment.epoch {
                continue;
            }
            let existing = self
                .conn()
                .query_one_raw(Statement::from_sql_and_values(
                    DatabaseBackend::Sqlite,
                    "SELECT updated_at_ms FROM timer_runs WHERE run_id = ?",
                    [run.run_id.clone().into()],
                ))
                .await
                .map_err(|e| {
                    TimerServiceError::new(TimerErrorKind::Unavailable, format!("db read: {e}"))
                })?;
            if let Some(row) = existing {
                let prev_updated: i64 = row.try_get("", "updated_at_ms").unwrap_or(0);
                if run.updated_at_ms < prev_updated {
                    continue;
                }
            }
            self.conn()
                .execute_raw(Statement::from_sql_and_values(
                    DatabaseBackend::Sqlite,
                    "INSERT INTO timer_runs (
                        run_id, timer_id, agent_id, epoch, desired_revision,
                        config_revision, planned_slot_ms, idempotency_key,
                        trigger_source, executor_type, executor_version, status,
                        attempt, created_at_ms, started_at_ms, finished_at_ms,
                        submission_receipt, result_ref, result_summary,
                        error_reason, possible_external_side_effect,
                        exactly_once_guaranteed, local_log_retained,
                        next_due_at_ms, updated_at_ms,
                        session_name, session_instance_id, provider_id,
                        conversation_id, native_turn_ref, event_cursor,
                        business_outcome, cleanup_status, keep_session,
                        attention_reason,
                        worker_id, worker_revision, runtime_instance_id, work_ref
                    ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                    ON CONFLICT(run_id) DO UPDATE SET
                        status = excluded.status,
                        attempt = excluded.attempt,
                        started_at_ms = COALESCE(excluded.started_at_ms, timer_runs.started_at_ms),
                        finished_at_ms = COALESCE(excluded.finished_at_ms, timer_runs.finished_at_ms),
                        submission_receipt = COALESCE(excluded.submission_receipt, timer_runs.submission_receipt),
                        result_ref = COALESCE(excluded.result_ref, timer_runs.result_ref),
                        result_summary = COALESCE(excluded.result_summary, timer_runs.result_summary),
                        error_reason = excluded.error_reason,
                        possible_external_side_effect = excluded.possible_external_side_effect,
                        exactly_once_guaranteed = 0,
                        local_log_retained = excluded.local_log_retained,
                        next_due_at_ms = COALESCE(excluded.next_due_at_ms, timer_runs.next_due_at_ms),
                        updated_at_ms = excluded.updated_at_ms,
                        session_name = COALESCE(excluded.session_name, timer_runs.session_name),
                        session_instance_id = COALESCE(excluded.session_instance_id, timer_runs.session_instance_id),
                        provider_id = COALESCE(excluded.provider_id, timer_runs.provider_id),
                        conversation_id = COALESCE(excluded.conversation_id, timer_runs.conversation_id),
                        native_turn_ref = COALESCE(excluded.native_turn_ref, timer_runs.native_turn_ref),
                        event_cursor = COALESCE(excluded.event_cursor, timer_runs.event_cursor),
                        business_outcome = COALESCE(excluded.business_outcome, timer_runs.business_outcome),
                        cleanup_status = COALESCE(excluded.cleanup_status, timer_runs.cleanup_status),
                        keep_session = COALESCE(excluded.keep_session, timer_runs.keep_session),
                        attention_reason = excluded.attention_reason,
                        worker_id = COALESCE(excluded.worker_id, timer_runs.worker_id),
                        worker_revision = COALESCE(excluded.worker_revision, timer_runs.worker_revision),
                        runtime_instance_id = COALESCE(excluded.runtime_instance_id, timer_runs.runtime_instance_id),
                        work_ref = COALESCE(excluded.work_ref, timer_runs.work_ref)",
                    [
                        run.run_id.clone().into(),
                        run.timer_id.clone().into(),
                        run.agent_id.clone().into(),
                        (run.epoch as i64).into(),
                        (run.desired_revision as i64).into(),
                        (run.config_revision as i64).into(),
                        run.planned_slot_ms.into(),
                        run.idempotency_key.clone().into(),
                        run.trigger_source.as_str().into(),
                        run.executor_type.clone().into(),
                        (run.executor_version as i32).into(),
                        run.status.as_str().into(),
                        (run.attempt as i32).into(),
                        run.created_at_ms.into(),
                        DbValue::BigInt(run.started_at_ms),
                        DbValue::BigInt(run.finished_at_ms),
                        DbValue::String(run.submission_receipt.clone()),
                        DbValue::String(run.result_ref.clone()),
                        DbValue::String(run.result_summary.clone()),
                        DbValue::String(run.error_reason.clone()),
                        run.possible_external_side_effect.into(),
                        run.local_log_retained.into(),
                        DbValue::BigInt(run.next_due_at_ms),
                        run.updated_at_ms.into(),
                        DbValue::String(run.session_name.clone()),
                        DbValue::String(run.session_instance_id.clone()),
                        DbValue::String(run.provider_id.clone()),
                        DbValue::String(run.conversation_id.clone()),
                        DbValue::String(run.native_turn_ref.clone()),
                        DbValue::String(run.event_cursor.clone()),
                        DbValue::String(run.business_outcome.clone()),
                        DbValue::String(run.cleanup_status.map(|c| c.as_str().to_string())),
                        DbValue::Bool(run.keep_session),
                        DbValue::String(run.attention_reason.clone()),
                        DbValue::String(run.worker_id.clone()),
                        DbValue::BigInt(run.worker_revision.map(|r| r as i64)),
                        DbValue::String(run.runtime_instance_id.clone()),
                        DbValue::String(run.work_ref.clone()),
                    ],
                ))
                .await
                .map_err(|e| {
                    TimerServiceError::new(
                        TimerErrorKind::Unavailable,
                        format!("failed to upsert timer run: {e}"),
                    )
                })?;
            accepted.push(run.clone());
        }
        Ok(accepted)
    }

    /// List sanitized run history for one Timer (newest first).
    pub async fn list_runs(
        &self,
        timer_id: &str,
        limit: Option<u32>,
    ) -> std::result::Result<TimerRunsListResponsePayload, TimerServiceError> {
        let cap = limit.unwrap_or(50).clamp(1, TIMER_RUNS_LIST_MAX_LIMIT) as i64;
        let rows = self
            .conn()
            .query_all_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "SELECT * FROM timer_runs WHERE timer_id = ? ORDER BY created_at_ms DESC, updated_at_ms DESC LIMIT ?",
                [timer_id.into(), cap.into()],
            ))
            .await
            .map_err(|e| {
                TimerServiceError::new(
                    TimerErrorKind::Unavailable,
                    format!("timer_runs query failed: {e}"),
                )
            })?;
        let mut runs = Vec::with_capacity(rows.len());
        for row in rows {
            runs.push(decode_run_record(&row)?);
        }
        let next_due_at_ms = load_assignment_conn(self.conn(), timer_id)
            .await?
            .and_then(|a| a.next_due_at_ms);
        let last_outcome = runs.first().map(|r| r.status);
        Ok(TimerRunsListResponsePayload {
            success: true,
            runs,
            last_outcome,
            next_due_at_ms,
            error: None,
        })
    }

    /// Fetch one sanitized durable run record from SQLite (`timer_runs`).
    pub async fn get_run(
        &self,
        timer_id: &str,
        run_id: &str,
    ) -> std::result::Result<Option<TimerRunRecord>, TimerServiceError> {
        let row = self
            .conn()
            .query_one_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "SELECT * FROM timer_runs WHERE timer_id = ? AND run_id = ?",
                [timer_id.into(), run_id.into()],
            ))
            .await
            .map_err(|e| {
                TimerServiceError::new(
                    TimerErrorKind::Unavailable,
                    format!("timer_runs get failed: {e}"),
                )
            })?;
        match row {
            Some(r) => Ok(Some(decode_run_record(&r)?)),
            None => Ok(None),
        }
    }

    async fn enrich_assignment_latest_run(&self, assignment: &mut TimerAssignment) {
        let row = self
            .conn()
            .query_one_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "SELECT run_id, status, updated_at_ms, error_reason FROM timer_runs
                 WHERE timer_id = ? ORDER BY created_at_ms DESC, updated_at_ms DESC LIMIT 1",
                [assignment.timer_id.clone().into()],
            ))
            .await
            .ok()
            .flatten();
        if let Some(r) = row {
            assignment.last_run_id = r.try_get("", "run_id").ok();
            assignment.last_run_status = r
                .try_get::<String>("", "status")
                .ok()
                .map(|s| TimerRunStatus::parse_lossy(&s));
            assignment.last_run_at_ms = r.try_get("", "updated_at_ms").ok();
            assignment.last_run_error = r.try_get("", "error_reason").ok().flatten();
        }
    }

    /// Build the bounded full desired + tombstone reconcile snapshot for one Agent.
    pub async fn build_reconcile_payload(
        &self,
        agent_id: &str,
    ) -> std::result::Result<AgentTimerReconcilePayload, TimerServiceError> {
        let assignments = self.assignments(None, Some(agent_id)).await?;
        let now_ms = chrono::Utc::now().timestamp_millis();
        let mut desired = Vec::new();
        let mut tombstones = Vec::new();
        for assignment in assignments.into_iter().take(TIMER_RECONCILE_MAX_ENTRIES) {
            let Some(def) = load_definition_conn(self.conn(), &assignment.timer_id).await? else {
                continue;
            };
            if let Some(deleted_at_ms) = def.deleted_at_ms {
                tombstones.push(TimerTombstone {
                    timer_id: def.timer_id,
                    epoch: assignment.epoch,
                    revision: def.revision,
                    deleted_at_ms,
                });
            } else {
                let lease = Self::build_lease(
                    &def,
                    &assignment.agent_id,
                    assignment.epoch,
                    Self::authorized_permissions_for(&def),
                    now_ms,
                );
                desired.push(TimerDesiredItem {
                    definition: def,
                    agent_id: assignment.agent_id,
                    epoch: assignment.epoch,
                    lease: Some(lease),
                    materialized: None,
                });
            }
        }
        Ok(AgentTimerReconcilePayload {
            agent_id: agent_id.to_string(),
            desired,
            tombstones,
        })
    }
}

async fn load_definition_conn(
    conn: &DatabaseConnection,
    timer_id: &str,
) -> std::result::Result<Option<TimerDefinition>, TimerServiceError> {
    let row = conn
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Sqlite,
            "SELECT * FROM timer_definitions WHERE timer_id = ?",
            [timer_id.into()],
        ))
        .await
        .map_err(|e| {
            TimerServiceError::new(TimerErrorKind::Unavailable, format!("db read failed: {e}"))
        })?;
    match row {
        Some(r) => Ok(Some(decode_definition(&r)?)),
        None => Ok(None),
    }
}

async fn load_definition_tx(
    tx: &impl ConnectionTrait,
    timer_id: &str,
) -> std::result::Result<Option<TimerDefinition>, TimerServiceError> {
    let row = tx
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Sqlite,
            "SELECT * FROM timer_definitions WHERE timer_id = ?",
            [timer_id.into()],
        ))
        .await
        .map_err(|e| {
            TimerServiceError::new(TimerErrorKind::Unavailable, format!("db read failed: {e}"))
        })?;
    match row {
        Some(r) => Ok(Some(decode_definition(&r)?)),
        None => Ok(None),
    }
}

async fn load_assignment_conn(
    conn: &DatabaseConnection,
    timer_id: &str,
) -> std::result::Result<Option<TimerAssignment>, TimerServiceError> {
    let row = conn
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Sqlite,
            "SELECT * FROM timer_assignments WHERE timer_id = ?",
            [timer_id.into()],
        ))
        .await
        .map_err(|e| {
            TimerServiceError::new(TimerErrorKind::Unavailable, format!("db read failed: {e}"))
        })?;
    match row {
        Some(r) => Ok(Some(decode_assignment(&r)?)),
        None => Ok(None),
    }
}

async fn load_assignment_tx(
    tx: &impl ConnectionTrait,
    timer_id: &str,
) -> std::result::Result<Option<TimerAssignment>, TimerServiceError> {
    let row = tx
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Sqlite,
            "SELECT * FROM timer_assignments WHERE timer_id = ?",
            [timer_id.into()],
        ))
        .await
        .map_err(|e| {
            TimerServiceError::new(TimerErrorKind::Unavailable, format!("db read failed: {e}"))
        })?;
    match row {
        Some(r) => Ok(Some(decode_assignment(&r)?)),
        None => Ok(None),
    }
}

fn decode_definition(row: &QueryResult) -> std::result::Result<TimerDefinition, TimerServiceError> {
    let err = |msg: String| TimerServiceError::new(TimerErrorKind::Unavailable, msg);
    let timer_id: String = row
        .try_get("", "timer_id")
        .map_err(|e| err(e.to_string()))?;
    let owner_kind: String = row
        .try_get("", "owner_kind")
        .map_err(|e| err(e.to_string()))?;
    let owner_id: String = row
        .try_get("", "owner_id")
        .map_err(|e| err(e.to_string()))?;
    let owner = match owner_kind.as_str() {
        "project" => TimerOwner::Project {
            project_id: owner_id,
        },
        _ => TimerOwner::User { owner_id },
    };
    let name: String = row.try_get("", "name").map_err(|e| err(e.to_string()))?;
    let description: Option<String> = row.try_get("", "description").ok().flatten();
    let schedule_json: String = row
        .try_get("", "schedule_json")
        .map_err(|e| err(e.to_string()))?;
    let schedule: TimerSchedule = serde_json::from_str(&schedule_json)
        .map_err(|e| err(format!("corrupt schedule_json: {e}")))?;
    let executor_type: String = row
        .try_get("", "executor_type")
        .map_err(|e| err(e.to_string()))?;
    let executor_version: i32 = row
        .try_get("", "executor_version")
        .map_err(|e| err(e.to_string()))?;
    let config_revision: i64 = row
        .try_get("", "config_revision")
        .map_err(|e| err(e.to_string()))?;
    let executor_config_json: String = row
        .try_get("", "executor_config_json")
        .map_err(|e| err(e.to_string()))?;
    let config: serde_json::Value = serde_json::from_str(&executor_config_json)
        .map_err(|e| err(format!("corrupt executor_config_json: {e}")))?;
    let placement_json: String = row
        .try_get("", "placement_policy_json")
        .map_err(|e| err(e.to_string()))?;
    let placement_policy: TimerPlacementPolicy = serde_json::from_str(&placement_json)
        .map_err(|e| err(format!("corrupt placement_policy_json: {e}")))?;
    let execution_json: String = row
        .try_get("", "execution_policy_json")
        .map_err(|e| err(e.to_string()))?;
    let execution_policy: TimerExecutionPolicy = serde_json::from_str(&execution_json)
        .map_err(|e| err(format!("corrupt execution_policy_json: {e}")))?;
    let enabled: bool = row.try_get("", "enabled").map_err(|e| err(e.to_string()))?;
    let revision: i64 = row
        .try_get("", "revision")
        .map_err(|e| err(e.to_string()))?;
    let deleted_at_ms: Option<i64> = row.try_get("", "deleted_at_ms").ok().flatten();
    let created_at_ms: i64 = row
        .try_get("", "created_at_ms")
        .map_err(|e| err(e.to_string()))?;
    let updated_at_ms: i64 = row
        .try_get("", "updated_at_ms")
        .map_err(|e| err(e.to_string()))?;

    Ok(TimerDefinition {
        timer_id,
        owner,
        name,
        description,
        schedule,
        executor: TimerExecutorBinding {
            executor_type,
            executor_version: u32::try_from(executor_version).unwrap_or(1),
            config_revision: u64::try_from(config_revision).unwrap_or(1),
            config,
        },
        placement_policy,
        execution_policy,
        enabled,
        revision: u64::try_from(revision).unwrap_or(1),
        deleted_at_ms,
        created_at_ms,
        updated_at_ms,
    })
}

fn map_worker_err(kind: WorkerErrorKind) -> TimerErrorKind {
    match kind {
        WorkerErrorKind::Invalid | WorkerErrorKind::ForbiddenField => TimerErrorKind::Invalid,
        WorkerErrorKind::NotFound => TimerErrorKind::NotFound,
        WorkerErrorKind::Duplicate => TimerErrorKind::Duplicate,
        WorkerErrorKind::RevisionConflict => TimerErrorKind::RevisionConflict,
        WorkerErrorKind::Unauthorized => TimerErrorKind::Unauthorized,
        WorkerErrorKind::Unavailable
        | WorkerErrorKind::WorkUnresolvable
        | WorkerErrorKind::SandboxRefused => TimerErrorKind::Unavailable,
    }
}

fn decode_assignment(row: &QueryResult) -> std::result::Result<TimerAssignment, TimerServiceError> {
    let err = |msg: String| TimerServiceError::new(TimerErrorKind::Unavailable, msg);
    let timer_id: String = row
        .try_get("", "timer_id")
        .map_err(|e| err(e.to_string()))?;
    let agent_id: String = row
        .try_get("", "agent_id")
        .map_err(|e| err(e.to_string()))?;
    let epoch: i64 = row.try_get("", "epoch").map_err(|e| err(e.to_string()))?;
    let desired_revision: i64 = row
        .try_get("", "desired_revision")
        .map_err(|e| err(e.to_string()))?;
    let applied_revision: Option<i64> = row.try_get("", "applied_revision").ok().flatten();
    let status_str: String = row
        .try_get("", "deployment_status")
        .map_err(|e| err(e.to_string()))?;
    let provider_kind: Option<String> = row.try_get("", "provider_kind").ok().flatten();
    let next_due_at_ms: Option<i64> = row.try_get("", "next_due_at_ms").ok().flatten();
    let observed_at_ms: Option<i64> = row.try_get("", "observed_at_ms").ok().flatten();
    let last_error: Option<String> = row.try_get("", "last_error").ok().flatten();
    let updated_at_ms: i64 = row
        .try_get("", "updated_at_ms")
        .map_err(|e| err(e.to_string()))?;

    Ok(TimerAssignment {
        timer_id,
        agent_id,
        epoch: u64::try_from(epoch).unwrap_or(1),
        desired_revision: u64::try_from(desired_revision).unwrap_or(1),
        applied_revision: applied_revision.and_then(|v| u64::try_from(v).ok()),
        deployment_status: TimerDeploymentStatus::parse_lossy(&status_str),
        provider_kind,
        next_due_at_ms,
        observed_at_ms,
        last_error,
        last_run_id: None,
        last_run_status: None,
        last_run_at_ms: None,
        last_run_error: None,
        materialized_worker_id: row
            .try_get::<Option<String>>("", "materialized_worker_id")
            .ok()
            .flatten(),
        materialized_worker_revision: row
            .try_get::<Option<i64>>("", "materialized_worker_revision")
            .ok()
            .flatten()
            .and_then(|v| u64::try_from(v).ok()),
        materialized_working_dir: row
            .try_get::<Option<String>>("", "materialized_working_dir")
            .ok()
            .flatten(),
        materialized_provider_id: row
            .try_get::<Option<String>>("", "materialized_provider_id")
            .ok()
            .flatten(),
        materialized_launch_mode: row
            .try_get::<Option<String>>("", "materialized_launch_mode")
            .ok()
            .flatten(),
        materialized_cleanup_policy: row
            .try_get::<Option<String>>("", "materialized_cleanup_policy")
            .ok()
            .flatten(),
        materialized_env_files: row
            .try_get::<Option<String>>("", "materialized_env_files_json")
            .ok()
            .flatten()
            .and_then(|raw| serde_json::from_str::<Vec<String>>(&raw).ok())
            .unwrap_or_default(),
        updated_at_ms,
    })
}

fn decode_run_record(row: &QueryResult) -> std::result::Result<TimerRunRecord, TimerServiceError> {
    let err = |msg: String| TimerServiceError::new(TimerErrorKind::Unavailable, msg);
    let status_str: String = row.try_get("", "status").map_err(|e| err(e.to_string()))?;
    let source_str: String = row
        .try_get("", "trigger_source")
        .map_err(|e| err(e.to_string()))?;
    Ok(TimerRunRecord {
        run_id: row.try_get("", "run_id").map_err(|e| err(e.to_string()))?,
        timer_id: row
            .try_get("", "timer_id")
            .map_err(|e| err(e.to_string()))?,
        agent_id: row
            .try_get("", "agent_id")
            .map_err(|e| err(e.to_string()))?,
        epoch: u64::try_from(row.try_get::<i64>("", "epoch").unwrap_or(1)).unwrap_or(1),
        desired_revision: u64::try_from(row.try_get::<i64>("", "desired_revision").unwrap_or(1))
            .unwrap_or(1),
        config_revision: u64::try_from(row.try_get::<i64>("", "config_revision").unwrap_or(1))
            .unwrap_or(1),
        planned_slot_ms: row.try_get("", "planned_slot_ms").unwrap_or(0),
        idempotency_key: row
            .try_get("", "idempotency_key")
            .map_err(|e| err(e.to_string()))?,
        trigger_source: TimerTriggerSource::parse_lossy(&source_str),
        executor_type: row
            .try_get("", "executor_type")
            .map_err(|e| err(e.to_string()))?,
        executor_version: u32::try_from(row.try_get::<i32>("", "executor_version").unwrap_or(1))
            .unwrap_or(1),
        status: TimerRunStatus::parse_lossy(&status_str),
        attempt: u32::try_from(row.try_get::<i32>("", "attempt").unwrap_or(1)).unwrap_or(1),
        created_at_ms: row.try_get("", "created_at_ms").unwrap_or(0),
        started_at_ms: row.try_get("", "started_at_ms").ok().flatten(),
        finished_at_ms: row.try_get("", "finished_at_ms").ok().flatten(),
        submission_receipt: row.try_get("", "submission_receipt").ok().flatten(),
        result_ref: row.try_get("", "result_ref").ok().flatten(),
        result_summary: row.try_get("", "result_summary").ok().flatten(),
        error_reason: row.try_get("", "error_reason").ok().flatten(),
        possible_external_side_effect: row
            .try_get("", "possible_external_side_effect")
            .unwrap_or(false),
        exactly_once_guaranteed: false,
        local_log_retained: row.try_get("", "local_log_retained").unwrap_or(false),
        next_due_at_ms: row.try_get("", "next_due_at_ms").ok().flatten(),
        updated_at_ms: row.try_get("", "updated_at_ms").unwrap_or(0),
        session_name: row.try_get("", "session_name").ok().flatten(),
        session_instance_id: row.try_get("", "session_instance_id").ok().flatten(),
        provider_id: row.try_get("", "provider_id").ok().flatten(),
        conversation_id: row.try_get("", "conversation_id").ok().flatten(),
        native_turn_ref: row.try_get("", "native_turn_ref").ok().flatten(),
        event_cursor: row.try_get("", "event_cursor").ok().flatten(),
        business_outcome: row.try_get("", "business_outcome").ok().flatten(),
        cleanup_status: row
            .try_get::<Option<String>>("", "cleanup_status")
            .ok()
            .flatten()
            .as_deref()
            .map(nession_protocol::contracts::timer::v1::TimerSessionCleanupStatus::parse_lossy),
        keep_session: row.try_get("", "keep_session").ok().flatten(),
        attention_reason: row.try_get("", "attention_reason").ok().flatten(),
        worker_id: row.try_get("", "worker_id").ok().flatten(),
        worker_revision: row
            .try_get::<Option<i64>>("", "worker_revision")
            .ok()
            .flatten()
            .and_then(|v| u64::try_from(v).ok()),
        runtime_instance_id: row.try_get("", "runtime_instance_id").ok().flatten(),
        work_ref: row.try_get("", "work_ref").ok().flatten(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::ProjectRow;
    use crate::registry::{AgentInfo, AgentStatus, SessionInfo, SessionStatus};
    use nession_protocol::contracts::project::v1::ProjectLocation;
    use serde_json::json;

    async fn setup_service() -> (
        tempfile::TempDir,
        TimerService,
        Arc<Database>,
        Arc<AgentRegistry>,
        Arc<SessionRegistry>,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("server.db");
        let db = Arc::new(Database::new(db_path.to_str().unwrap()).await.unwrap());
        let agents = Arc::new(AgentRegistry::new(60, Arc::clone(&db)));
        let sessions = Arc::new(SessionRegistry::new(Arc::clone(&db)));
        let svc = TimerService::new(Arc::clone(&db), Arc::clone(&agents), Arc::clone(&sessions));
        (dir, svc, db, agents, sessions)
    }

    fn make_agent(
        id: &str,
        protocol_manifest: Option<nession_protocol::ProtocolManifest>,
    ) -> AgentInfo {
        let now = chrono::Utc::now();
        AgentInfo {
            agent_id: id.into(),
            hostname: format!("{id}.local"),
            ip_address: "127.0.0.1".into(),
            port: 8080,
            display_name: Some(id.into()),
            connect_url: None,
            addresses: vec![],
            registered_at: now,
            last_heartbeat: now,
            status: AgentStatus::Online,
            metadata: serde_json::from_value(serde_json::json!({
                "tmux_version": "3.4",
                "os_version": "linux",
                "nession_version": "test"
            }))
            .unwrap(),
            session_count: 0,
            active_sessions: 0,
            protocol_manifest,
            agent_token: None,
            probe_generation: 0,
            offline_generation: 0,
            registry_revision: 1,
            connectivity_generation: 0,
        }
    }

    async fn seed_agent(agents: &AgentRegistry, id: &str) {
        agents.register(make_agent(id, None)).await;
    }

    fn base_create(timer_id: &str, placement: TimerPlacementPolicy) -> TimerCreatePayload {
        TimerCreatePayload {
            timer_id: Some(timer_id.into()),
            owner: TimerOwner::User {
                owner_id: "owner-1".into(),
            },
            name: "Daily check".into(),
            description: Some("progress check".into()),
            schedule: TimerSchedule::Cron {
                expression: "0 9 * * *".into(),
                timezone: "UTC".into(),
            },
            executor: TimerExecutorBinding {
                executor_type: "session".into(),
                executor_version: 1,
                config_revision: 1,
                config: json!({ "mode": "existing_session", "prompt": "status?" }),
            },
            placement_policy: placement,
            execution_policy: TimerExecutionPolicy::default(),
            enabled: true,
        }
    }

    #[tokio::test]
    async fn create_cas_update_pause_resume_and_tombstone_prevent_resurrection() {
        let (_dir, svc, _db, agents, _sessions) = setup_service().await;
        seed_agent(&agents, "agent-a").await;

        let payload = base_create(
            "timer-daily",
            TimerPlacementPolicy::Agent {
                agent_id: "agent-a".into(),
            },
        );
        let (def, assign) = svc.create(&payload).await.unwrap();
        assert_eq!(def.revision, 1);
        assert_eq!(assign.epoch, 1);
        assert_eq!(assign.deployment_status, TimerDeploymentStatus::Pending);

        // Duplicate rejected.
        assert_eq!(
            svc.create(&payload).await.unwrap_err().kind,
            TimerErrorKind::Duplicate
        );

        // Stale CAS update rejected with no mutation.
        let mut update = TimerUpdatePayload {
            timer_id: "timer-daily".into(),
            expected_revision: 99,
            name: "Bad".into(),
            description: None,
            schedule: payload.schedule.clone(),
            executor: payload.executor.clone(),
            placement_policy: payload.placement_policy.clone(),
            execution_policy: payload.execution_policy.clone(),
            enabled: true,
        };
        assert_eq!(
            svc.update(&update).await.unwrap_err().kind,
            TimerErrorKind::RevisionConflict
        );

        update.expected_revision = 1;
        update.name = "Daily check v2".into();
        let (def2, _) = svc.update(&update).await.unwrap();
        assert_eq!(def2.revision, 2);
        assert_eq!(def2.name, "Daily check v2");

        // Pause -> revision 3.
        let (def3, assign3) = svc.set_enabled("timer-daily", 2, false).await.unwrap();
        assert!(!def3.enabled);
        assert_eq!(def3.revision, 3);
        assert_eq!(assign3.deployment_status, TimerDeploymentStatus::Disabled);

        // Delete creates durable tombstone -> revision 4, epoch 2.
        let (_, tomb) = svc.delete("timer-daily", 3).await.unwrap();
        assert_eq!(tomb.revision, 4);
        assert_eq!(tomb.epoch, 2);

        // Recreate with same ID refused as tombstoned.
        assert_eq!(
            svc.create(&payload).await.unwrap_err().kind,
            TimerErrorKind::Tombstoned
        );

        // Stale Ready observation cannot resurrect a tombstone.
        let updated = svc
            .record_observed(
                "agent-a",
                &TimerObservedEntry {
                    timer_id: "timer-daily".into(),
                    epoch: 1,
                    applied_revision: 2,
                    deployment_status: TimerDeploymentStatus::Ready,
                    provider_kind: Some("internal".into()),
                    next_due_at_ms: Some(1000),
                    observed_at_ms: 500,
                    last_error: None,
                    tombstoned: false,
                },
            )
            .await
            .unwrap();
        assert!(!updated);

        let snap = svc.build_reconcile_payload("agent-a").await.unwrap();
        assert!(snap.desired.is_empty());
        assert_eq!(snap.tombstones.len(), 1);
        assert_eq!(snap.tombstones[0].timer_id, "timer-daily");
    }

    #[tokio::test]
    async fn placement_fails_closed_for_multi_location_and_stale_session_instance() {
        let (_dir, svc, db, agents, sessions) = setup_service().await;
        seed_agent(&agents, "agent-a").await;
        seed_agent(&agents, "agent-b").await;

        db.insert_project(&ProjectRow {
            project_id: "project-multi".into(),
            revision: 1,
            name: "Multi".into(),
            description: None,
            source: None,
            locations: vec![
                ProjectLocation::from_legacy("project-multi", "agent-a", "/repo-a", false, 1, 1),
                ProjectLocation::from_legacy("project-multi", "agent-b", "/repo-b", false, 1, 1),
            ],
            session_defaults: None,
            image_digest: None,
            created_at: 1,
            updated_at: 1,
        })
        .await
        .unwrap();

        let owner = TimerOwner::Project {
            project_id: "project-multi".into(),
        };
        // Foreign project target refused.
        let foreign = svc
            .resolve_placement(
                &owner,
                &TimerPlacementPolicy::ProjectLocationAffinity {
                    project_id: "project-other".into(),
                    location_id: None,
                    checkout_mode: None,
                    agent_id: None,
                    path: None,
                },
            )
            .await;
        assert_eq!(foreign.unwrap_err().kind, TimerErrorKind::Unauthorized);

        // Ambiguous without agent_id/path.
        let amb = svc
            .resolve_placement(
                &owner,
                &TimerPlacementPolicy::ProjectLocationAffinity {
                    project_id: "project-multi".into(),
                    location_id: None,
                    checkout_mode: None,
                    agent_id: None,
                    path: None,
                },
            )
            .await;
        assert_eq!(amb.unwrap_err().kind, TimerErrorKind::AmbiguousPlacement);

        // Exact match resolves to agent-b.
        let exact = svc
            .resolve_placement(
                &owner,
                &TimerPlacementPolicy::ProjectLocationAffinity {
                    project_id: "project-multi".into(),
                    location_id: None,
                    checkout_mode: None,
                    agent_id: Some("agent-b".into()),
                    path: Some("/repo-b".into()),
                },
            )
            .await
            .unwrap();
        assert_eq!(exact, "agent-b");

        // Session affinity checks exact instance_id.
        let now = chrono::Utc::now();
        sessions
            .update_session(SessionInfo {
                session_id: "agent-a:work".into(),
                agent_id: "agent-a".into(),
                session_name: "work".into(),
                status: SessionStatus::Active,
                window_count: 1,
                attached_clients: 0,
                foreground_command: None,
                working_dir: None,
                created_at: now,
                last_activity: now,
                instance_id: Some("inst-real".into()),
                server_instance_id: None,
                native_session_id: None,
                parent: None,
                metadata: None,
                activity: None,
                activity_epoch: None,
                activity_generation: 0,
            })
            .await;

        let wrong_inst = svc
            .resolve_placement(
                &owner,
                &TimerPlacementPolicy::SessionAffinity {
                    agent_id: "agent-a".into(),
                    session_name: "work".into(),
                    instance_id: "inst-stale".into(),
                },
            )
            .await;
        assert_eq!(
            wrong_inst.unwrap_err().kind,
            TimerErrorKind::RevisionConflict
        );

        let right_inst = svc
            .resolve_placement(
                &owner,
                &TimerPlacementPolicy::SessionAffinity {
                    agent_id: "agent-a".into(),
                    session_name: "work".into(),
                    instance_id: "inst-real".into(),
                },
            )
            .await
            .unwrap();
        assert_eq!(right_inst, "agent-a");

        // Online Agent whose manifest omits `agent.timer.apply` fails closed.
        let manifest_without_timer =
            nession_protocol::ProtocolManifest::from_descriptors("agent-no-timer", &[]);
        agents
            .register(make_agent("agent-no-timer", Some(manifest_without_timer)))
            .await;
        let missing_cap = svc
            .resolve_placement(
                &TimerOwner::User {
                    owner_id: "owner-1".into(),
                },
                &TimerPlacementPolicy::Agent {
                    agent_id: "agent-no-timer".into(),
                },
            )
            .await;
        assert_eq!(
            missing_cap.unwrap_err().kind,
            TimerErrorKind::CapabilityUnavailable
        );
    }

    #[tokio::test]
    async fn stale_epoch_or_revision_observation_is_rejected() {
        let (_dir, svc, _db, agents, _sessions) = setup_service().await;
        seed_agent(&agents, "agent-a").await;
        seed_agent(&agents, "agent-b").await;

        let payload = base_create(
            "timer-fence",
            TimerPlacementPolicy::Agent {
                agent_id: "agent-a".into(),
            },
        );
        svc.create(&payload).await.unwrap();

        assert!(svc
            .record_observed(
                "agent-a",
                &TimerObservedEntry {
                    timer_id: "timer-fence".into(),
                    epoch: 1,
                    applied_revision: 1,
                    deployment_status: TimerDeploymentStatus::Ready,
                    provider_kind: Some("internal".into()),
                    next_due_at_ms: Some(1234),
                    observed_at_ms: 100,
                    last_error: None,
                    tombstoned: false,
                },
            )
            .await
            .unwrap());

        // Foreign agent rejected.
        assert!(!svc
            .record_observed(
                "agent-b",
                &TimerObservedEntry {
                    timer_id: "timer-fence".into(),
                    epoch: 1,
                    applied_revision: 1,
                    deployment_status: TimerDeploymentStatus::Degraded,
                    provider_kind: None,
                    next_due_at_ms: None,
                    observed_at_ms: 200,
                    last_error: Some("spoofed".into()),
                    tombstoned: false,
                },
            )
            .await
            .unwrap());

        // Reassign to agent-b bumps epoch to 2.
        svc.update(&TimerUpdatePayload {
            timer_id: "timer-fence".into(),
            expected_revision: 1,
            name: "Moved".into(),
            description: None,
            schedule: payload.schedule.clone(),
            executor: payload.executor.clone(),
            placement_policy: TimerPlacementPolicy::Agent {
                agent_id: "agent-b".into(),
            },
            execution_policy: payload.execution_policy.clone(),
            enabled: true,
        })
        .await
        .unwrap();

        // Stale epoch 1 report from agent-a ignored.
        assert!(!svc
            .record_observed(
                "agent-a",
                &TimerObservedEntry {
                    timer_id: "timer-fence".into(),
                    epoch: 1,
                    applied_revision: 1,
                    deployment_status: TimerDeploymentStatus::Ready,
                    provider_kind: None,
                    next_due_at_ms: None,
                    observed_at_ms: 300,
                    last_error: None,
                    tombstoned: false,
                },
            )
            .await
            .unwrap());

        let (_, assign) = svc.get("timer-fence").await.unwrap().unwrap();
        let assign = assign.unwrap();
        assert_eq!(assign.agent_id, "agent-b");
        assert_eq!(assign.epoch, 2);
        assert_eq!(assign.deployment_status, TimerDeploymentStatus::Pending);
    }

    #[tokio::test]
    async fn concurrent_cas_writers_allow_exactly_one_winner() {
        let (_dir, svc, _db, agents, _sessions) = setup_service().await;
        seed_agent(&agents, "agent-a").await;

        let payload = base_create(
            "timer-race",
            TimerPlacementPolicy::Agent {
                agent_id: "agent-a".into(),
            },
        );
        svc.create(&payload).await.unwrap();

        let make_update = |name: &str| TimerUpdatePayload {
            timer_id: "timer-race".into(),
            expected_revision: 1,
            name: name.into(),
            description: None,
            schedule: payload.schedule.clone(),
            executor: payload.executor.clone(),
            placement_policy: payload.placement_policy.clone(),
            execution_policy: payload.execution_policy.clone(),
            enabled: true,
        };

        let u1 = make_update("winner-1");
        let u2 = make_update("winner-2");
        let (r1, r2) = tokio::join!(svc.update(&u1), svc.update(&u2));

        let oks = usize::from(r1.is_ok()) + usize::from(r2.is_ok());
        assert_eq!(oks, 1, "expected exactly one CAS winner");
        let err = r1.err().or_else(|| r2.err()).unwrap();
        assert_eq!(err.kind, TimerErrorKind::RevisionConflict);
    }

    #[tokio::test]
    async fn offline_delivery_failure_marks_degraded_never_ready() {
        let (_dir, svc, _db, agents, _sessions) = setup_service().await;
        seed_agent(&agents, "agent-a").await;

        let payload = base_create(
            "timer-offline",
            TimerPlacementPolicy::Agent {
                agent_id: "agent-a".into(),
            },
        );
        svc.create(&payload).await.unwrap();

        svc.mark_delivery_failed("timer-offline", 1, "agent offline")
            .await
            .unwrap();
        let (_, assign) = svc.get("timer-offline").await.unwrap().unwrap();
        let assign = assign.unwrap();
        assert_eq!(assign.deployment_status, TimerDeploymentStatus::Degraded);
        assert_eq!(assign.last_error.as_deref(), Some("agent offline"));

        // Tombstoned state is never overwritten by a late delivery failure.
        svc.delete("timer-offline", 1).await.unwrap();
        svc.mark_delivery_failed("timer-offline", 2, "late failure")
            .await
            .unwrap();
        let (_, tomb_assign) = svc.get("timer-offline").await.unwrap().unwrap();
        assert_eq!(
            tomb_assign.unwrap().deployment_status,
            TimerDeploymentStatus::Tombstoned
        );
    }

    #[tokio::test]
    async fn stale_applied_revision_observation_never_marks_ready() {
        let (_dir, svc, _db, agents, _sessions) = setup_service().await;
        seed_agent(&agents, "agent-a").await;

        let payload = base_create(
            "timer-stale-ready",
            TimerPlacementPolicy::Agent {
                agent_id: "agent-a".into(),
            },
        );
        svc.create(&payload).await.unwrap();

        // Advance desired_revision to 2 on the same agent and epoch.
        svc.update(&TimerUpdatePayload {
            timer_id: "timer-stale-ready".into(),
            expected_revision: 1,
            name: "Updated".into(),
            description: None,
            schedule: payload.schedule.clone(),
            executor: payload.executor.clone(),
            placement_policy: payload.placement_policy.clone(),
            execution_policy: payload.execution_policy.clone(),
            enabled: true,
        })
        .await
        .unwrap();

        // Late Ready observation for revision 1 must stay Pending, not Ready.
        let recorded = svc
            .record_observed(
                "agent-a",
                &TimerObservedEntry {
                    timer_id: "timer-stale-ready".into(),
                    epoch: 1,
                    applied_revision: 1,
                    deployment_status: TimerDeploymentStatus::Ready,
                    provider_kind: Some("internal".into()),
                    next_due_at_ms: Some(1000),
                    observed_at_ms: 200,
                    last_error: None,
                    tombstoned: false,
                },
            )
            .await
            .unwrap();
        assert!(recorded);
        let (_, assign) = svc.get("timer-stale-ready").await.unwrap().unwrap();
        let assign = assign.unwrap();
        assert_eq!(assign.applied_revision, Some(1));
        assert_eq!(assign.desired_revision, 2);
        assert_eq!(assign.deployment_status, TimerDeploymentStatus::Pending);

        // Matching revision 2 transitions to Ready.
        let recorded_v2 = svc
            .record_observed(
                "agent-a",
                &TimerObservedEntry {
                    timer_id: "timer-stale-ready".into(),
                    epoch: 1,
                    applied_revision: 2,
                    deployment_status: TimerDeploymentStatus::Ready,
                    provider_kind: Some("internal".into()),
                    next_due_at_ms: Some(2000),
                    observed_at_ms: 300,
                    last_error: None,
                    tombstoned: false,
                },
            )
            .await
            .unwrap();
        assert!(recorded_v2);
        let (_, assign_v2) = svc.get("timer-stale-ready").await.unwrap().unwrap();
        assert_eq!(
            assign_v2.unwrap().deployment_status,
            TimerDeploymentStatus::Ready
        );
    }

    #[tokio::test]
    async fn run_history_fencing_sanitization_and_latest_run_enrichment() {
        let (_dir, svc, _db, agents, _sessions) = setup_service().await;
        seed_agent(&agents, "agent-a").await;
        seed_agent(&agents, "agent-b").await;

        let payload = base_create(
            "timer-runs-unit",
            TimerPlacementPolicy::Agent {
                agent_id: "agent-a".into(),
            },
        );
        let (def, _) = svc.create(&payload).await.unwrap();
        assert_eq!(
            TimerService::authorized_permissions_for(&def),
            vec![nession_protocol::contracts::timer::v1::SESSION_EXECUTOR_PERMISSION.to_string()]
        );
        let mut other_def = def.clone();
        other_def.executor.executor_type = "test.ext".into();
        assert!(TimerService::authorized_permissions_for(&other_def).is_empty());
        let mut wrong_ver = def.clone();
        wrong_ver.executor.executor_version = 2;
        assert!(TimerService::authorized_permissions_for(&wrong_ver).is_empty());

        let lease = TimerService::build_lease(&def, "agent-a", 1, vec!["ext.run".into()], 1_000);
        assert!(!lease.revoked);
        assert!(lease.expires_at_ms > lease.issued_at_ms);

        let good_run = TimerRunRecord {
            run_id: "run-u1".into(),
            timer_id: "timer-runs-unit".into(),
            agent_id: "agent-a".into(),
            epoch: 1,
            desired_revision: 1,
            config_revision: 1,
            planned_slot_ms: 5_000,
            idempotency_key: "slot:timer-runs-unit:1:5000".into(),
            trigger_source: TimerTriggerSource::NativeScheduler,
            executor_type: "test.ext".into(),
            executor_version: 1,
            status: TimerRunStatus::Completed,
            attempt: 1,
            created_at_ms: 5_000,
            started_at_ms: Some(5_001),
            finished_at_ms: Some(5_010),
            submission_receipt: Some("rcpt-1".into()),
            result_ref: Some("ref-1".into()),
            result_summary: Some("clean summary".into()),
            error_reason: None,
            possible_external_side_effect: false,
            exactly_once_guaranteed: false,
            local_log_retained: true,
            next_due_at_ms: Some(65_000),
            updated_at_ms: 5_010,
            session_name: Some("sess-1".into()),
            session_instance_id: Some("inst-1".into()),
            provider_id: Some("claude-code".into()),
            conversation_id: Some("conv-1".into()),
            native_turn_ref: Some("turn-1".into()),
            event_cursor: Some("42".into()),
            business_outcome: Some("audit passed".into()),
            cleanup_status: Some(
                nession_protocol::contracts::timer::v1::TimerSessionCleanupStatus::Reclaimed,
            ),
            keep_session: Some(false),
            attention_reason: Some("confirm manually".into()),
            worker_id: None,
            worker_revision: None,
            runtime_instance_id: None,
            work_ref: None,
        };
        // Foreign agent or wrong epoch is ignored.
        let ignored = svc
            .record_agent_runs("agent-b", std::slice::from_ref(&good_run))
            .await
            .unwrap();
        assert!(ignored.is_empty());
        let stale_epoch = TimerRunRecord {
            run_id: "run-u2".into(),
            epoch: 9,
            idempotency_key: "slot:timer-runs-unit:9:5000".into(),
            ..good_run.clone()
        };
        assert!(svc
            .record_agent_runs("agent-a", &[stale_epoch])
            .await
            .unwrap()
            .is_empty());

        // Valid run persists and enriches get/list/assignments.
        let stored = svc.record_agent_runs("agent-a", &[good_run]).await.unwrap();
        assert_eq!(stored.len(), 1);
        let listed = svc.list_runs("timer-runs-unit", Some(10)).await.unwrap();
        assert_eq!(listed.runs.len(), 1);
        assert_eq!(listed.last_outcome, Some(TimerRunStatus::Completed));
        let r = &listed.runs[0];
        assert_eq!(r.session_name.as_deref(), Some("sess-1"));
        assert_eq!(r.session_instance_id.as_deref(), Some("inst-1"));
        assert_eq!(r.provider_id.as_deref(), Some("claude-code"));
        assert_eq!(r.conversation_id.as_deref(), Some("conv-1"));
        assert_eq!(r.native_turn_ref.as_deref(), Some("turn-1"));
        assert_eq!(r.event_cursor.as_deref(), Some("42"));
        assert_eq!(r.business_outcome.as_deref(), Some("audit passed"));
        assert_eq!(
            r.cleanup_status,
            Some(nession_protocol::contracts::timer::v1::TimerSessionCleanupStatus::Reclaimed)
        );
        assert_eq!(r.keep_session, Some(false));
        assert_eq!(r.attention_reason.as_deref(), Some("confirm manually"));
        let (_, assign) = svc.get("timer-runs-unit").await.unwrap().unwrap();
        assert_eq!(assign.unwrap().last_run_id.as_deref(), Some("run-u1"));

        // Rejects claiming exactly_once_guaranteed=true.
        let bad_run = TimerRunRecord {
            run_id: "run-bad".into(),
            idempotency_key: "slot:timer-runs-unit:1:9000".into(),
            exactly_once_guaranteed: true,
            ..stored[0].clone()
        };
        assert!(svc.record_agent_runs("agent-a", &[bad_run]).await.is_err());
    }

    #[tokio::test]
    async fn worker_execution_rematerializes_follow_latest_and_preserves_pinned() {
        use nession_protocol::contracts::worker::v1::{
            WorkerCleanupPolicy, WorkerEnvSelection, WorkerLaunchMode, WorkerPermissionScope,
            WorkerProviderId, WorkerTarget,
        };

        let (_dir, svc, db, agents, sessions) = setup_service().await;
        seed_agent(&agents, "agent-a").await;
        seed_agent(&agents, "agent-b").await;

        let w_v1 = WorkerDefinition {
            worker_id: "worker-nightly-audit".into(),
            name: "Nightly Audit".into(),
            description: "Read-only audit".into(),
            revision: 1,
            target: WorkerTarget::Direct {
                agent_id: "agent-a".into(),
                working_dir: "/srv/repo".into(),
            },
            env_selection: WorkerEnvSelection::Replace {
                env_files: vec!["audit.env".into()],
            },
            sandbox_profile: None,
            permission_scope: WorkerPermissionScope::ReadOnly,
            provider_id: WorkerProviderId::ClaudeCode,
            launch_mode: WorkerLaunchMode::InteractiveTui,
            base_prompt: "Audit repository.".into(),
            cleanup_policy: WorkerCleanupPolicy::ReclaimOnSuccess,
            default_timeout_seconds: 600,
            created_at_ms: 100,
            updated_at_ms: 100,
        };
        db.insert_worker(&w_v1).await.unwrap();

        // Create follow_latest timer referencing worker-nightly-audit.
        let follow_payload = TimerCreatePayload {
            timer_id: Some("timer-follow".into()),
            owner: TimerOwner::User {
                owner_id: "owner-1".into(),
            },
            name: "Follow Latest".into(),
            description: None,
            schedule: TimerSchedule::Interval {
                every_seconds: 300,
                start_at_ms: None,
            },
            executor: TimerExecutorBinding {
                executor_type: WORKER_EXECUTOR_TYPE.into(),
                executor_version: WORKER_EXECUTOR_VERSION,
                config_revision: 1,
                config: json!({
                    "worker_id": "worker-nightly-audit",
                    "version_mode": "follow_latest"
                }),
            },
            placement_policy: TimerPlacementPolicy::Agent {
                agent_id: "agent-a".into(),
            },
            execution_policy: TimerExecutionPolicy::default(),
            enabled: true,
        };
        let (f_def, f_assign) = svc.create(&follow_payload).await.unwrap();
        assert_eq!(f_assign.materialized_worker_revision, Some(1));
        assert_eq!(
            f_assign.materialized_working_dir.as_deref(),
            Some("/srv/repo")
        );
        assert_eq!(f_assign.materialized_env_files, vec!["audit.env"]);
        assert_eq!(
            TimerService::authorized_permissions_for(&f_def),
            vec![WORKER_EXECUTOR_PERMISSION.to_string()]
        );

        // Create pinned timer locked at revision 1.
        let pinned_payload = TimerCreatePayload {
            timer_id: Some("timer-pinned".into()),
            executor: TimerExecutorBinding {
                executor_type: WORKER_EXECUTOR_TYPE.into(),
                executor_version: WORKER_EXECUTOR_VERSION,
                config_revision: 1,
                config: json!({
                    "worker_id": "worker-nightly-audit",
                    "version_mode": "pinned",
                    "pinned_revision": 1
                }),
            },
            ..follow_payload.clone()
        };
        let (_, p_assign) = svc.create(&pinned_payload).await.unwrap();
        assert_eq!(p_assign.materialized_worker_revision, Some(1));

        // Wrong placement agent fails closed.
        let bad_placement = TimerCreatePayload {
            timer_id: Some("timer-bad-agent".into()),
            placement_policy: TimerPlacementPolicy::Agent {
                agent_id: "agent-b".into(),
            },
            ..follow_payload.clone()
        };
        assert_eq!(
            svc.create(&bad_placement).await.unwrap_err().kind,
            TimerErrorKind::Invalid
        );

        // Update Worker to revision 2 moving target to agent-b.
        let mut w_v2 = w_v1.clone();
        w_v2.revision = 2;
        w_v2.target = WorkerTarget::Direct {
            agent_id: "agent-b".into(),
            working_dir: "/srv/repo-v2".into(),
        };
        w_v2.updated_at_ms = 200;
        db.update_worker_cas(&w_v1.worker_id, 1, &w_v2)
            .await
            .unwrap();

        // Pinned revision 1 remains retrievable from worker_revisions!
        assert_eq!(
            db.get_worker_revision(&w_v1.worker_id, 1)
                .await
                .unwrap()
                .unwrap()
                .revision,
            1
        );

        let (updated, skipped) = svc.re_materialize_timers_for_worker(&w_v2).await.unwrap();
        assert_eq!(updated.len(), 1);
        assert_eq!(updated[0].0.timer_id, "timer-follow");
        assert_eq!(updated[0].0.revision, 2);
        assert_eq!(updated[0].1.agent_id, "agent-b");
        assert_eq!(updated[0].1.epoch, 2);
        assert_eq!(updated[0].1.materialized_worker_revision, Some(2));
        assert_eq!(
            updated[0].1.materialized_working_dir.as_deref(),
            Some("/srv/repo-v2")
        );
        assert_eq!(skipped, vec!["timer-pinned".to_string()]);

        // Confirm pinned timer remained at revision 1 on agent-a.
        let (p_def_after, p_assign_after) = svc.get("timer-pinned").await.unwrap().unwrap();
        assert_eq!(p_def_after.revision, 1);
        let p_assign_after = p_assign_after.unwrap();
        assert_eq!(p_assign_after.agent_id, "agent-a");
        assert_eq!(p_assign_after.materialized_worker_revision, Some(1));

        // session_submit_execution enforces SessionAffinity matching target.
        let now = chrono::Utc::now();
        sessions
            .update_session(SessionInfo {
                session_id: "agent-a:review".into(),
                agent_id: "agent-a".into(),
                session_name: "review".into(),
                status: SessionStatus::Active,
                window_count: 1,
                attached_clients: 0,
                foreground_command: None,
                working_dir: None,
                created_at: now,
                last_activity: now,
                instance_id: Some("inst-rev".into()),
                server_instance_id: None,
                native_session_id: None,
                parent: None,
                metadata: None,
                activity: None,
                activity_epoch: None,
                activity_generation: 0,
            })
            .await;

        let submit_bad_placement = TimerCreatePayload {
            timer_id: Some("timer-submit-bad".into()),
            owner: TimerOwner::User {
                owner_id: "owner-1".into(),
            },
            name: "Submit Bad".into(),
            description: None,
            schedule: TimerSchedule::Interval {
                every_seconds: 300,
                start_at_ms: None,
            },
            executor: TimerExecutorBinding {
                executor_type: SESSION_SUBMIT_EXECUTOR_TYPE.into(),
                executor_version: SESSION_SUBMIT_EXECUTOR_VERSION,
                config_revision: 1,
                config: json!({
                    "target_session": "review",
                    "target_instance_id": "inst-rev",
                    "prompt": "Check PR status."
                }),
            },
            placement_policy: TimerPlacementPolicy::Agent {
                agent_id: "agent-a".into(),
            },
            execution_policy: TimerExecutionPolicy::default(),
            enabled: true,
        };
        assert_eq!(
            svc.create(&submit_bad_placement).await.unwrap_err().kind,
            TimerErrorKind::Invalid
        );

        let submit_ok = TimerCreatePayload {
            timer_id: Some("timer-submit-ok".into()),
            placement_policy: TimerPlacementPolicy::SessionAffinity {
                agent_id: "agent-a".into(),
                session_name: "review".into(),
                instance_id: "inst-rev".into(),
            },
            ..submit_bad_placement
        };
        let (s_def, _) = svc.create(&submit_ok).await.unwrap();
        assert_eq!(
            TimerService::authorized_permissions_for(&s_def),
            vec![SESSION_SUBMIT_EXECUTOR_PERMISSION.to_string()]
        );
    }
}
