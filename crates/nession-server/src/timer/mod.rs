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
    validate_timer_description, validate_timer_id, validate_timer_name, validate_timer_owner,
    validate_timer_schedule, AgentTimerReconcilePayload, TimerAssignment, TimerCreatePayload,
    TimerDefinition, TimerDeploymentStatus, TimerDesiredItem, TimerErrorKind, TimerExecutionPolicy,
    TimerExecutorBinding, TimerObservedEntry, TimerOwner, TimerPlacementPolicy, TimerSchedule,
    TimerSummary, TimerTombstone, TimerUpdatePayload, TIMER_ID_PREFIX, TIMER_RECONCILE_MAX_ENTRIES,
};
use sea_orm::{
    ConnectionTrait, DatabaseBackend, DatabaseConnection, QueryResult, Statement, TransactionTrait,
    Value as DbValue,
};

use crate::db::Database;
use crate::registry::{AgentRegistry, SessionRegistry};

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
        }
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

                let matches: Vec<_> = project
                    .locations
                    .iter()
                    .filter(|loc| match agent_id {
                        Some(a) => loc.agent_id == *a,
                        None => true,
                    })
                    .filter(|loc| match path {
                        Some(p) => loc.path == *p,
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
                    [single] => {
                        if self.agent_exists(&single.agent_id).await? {
                            single.agent_id.clone()
                        } else {
                            return Err(TimerServiceError::new(
                                TimerErrorKind::NotFound,
                                format!(
                                    "Project Location Agent `{}` is not registered",
                                    single.agent_id
                                ),
                            ));
                        }
                    }
                    _ => {
                        return Err(TimerServiceError::new(
                            TimerErrorKind::AmbiguousPlacement,
                            format!(
                                "Project `{project_id}` has {} matching Locations; specify agent_id and path",
                                matches.len()
                            ),
                        ))
                    }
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

        let agent_id = self
            .resolve_placement(&payload.owner, &payload.placement_policy)
            .await?;
        let now_ms = chrono::Utc::now().timestamp_millis();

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
                last_error, updated_at_ms
            ) VALUES (?, ?, ?, ?, NULL, ?, NULL, NULL, NULL, NULL, ?)",
            [
                timer_id.clone().into(),
                agent_id.clone().into(),
                1_i64.into(),
                1_i64.into(),
                initial_status.as_str().into(),
                now_ms.into(),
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

        let new_agent_id = self
            .resolve_placement(&current_def.owner, &payload.placement_policy)
            .await?;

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
                applied_revision = ?, deployment_status = ?, updated_at_ms = ?
             WHERE timer_id = ?",
            [
                new_agent_id.clone().into(),
                (next_epoch as i64).into(),
                (next_revision as i64).into(),
                applied_reset,
                next_status.as_str().into(),
                now_ms.into(),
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
        let assignment = load_assignment_conn(self.conn(), timer_id).await?;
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
            let assignment = load_assignment_conn(self.conn(), &def.timer_id).await?;
            if let Some(aid) = agent_id {
                if assignment.as_ref().map(|a| a.agent_id.as_str()) != Some(aid) {
                    continue;
                }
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
            let a = decode_assignment(&row)?;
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

    /// Build the bounded full desired + tombstone reconcile snapshot for one Agent.
    pub async fn build_reconcile_payload(
        &self,
        agent_id: &str,
    ) -> std::result::Result<AgentTimerReconcilePayload, TimerServiceError> {
        let assignments = self.assignments(None, Some(agent_id)).await?;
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
                desired.push(TimerDesiredItem {
                    definition: def,
                    agent_id: assignment.agent_id,
                    epoch: assignment.epoch,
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
        updated_at_ms,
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
            name: "Multi".into(),
            description: None,
            source: None,
            locations: vec![
                ProjectLocation {
                    agent_id: "agent-a".into(),
                    path: "/repo-a".into(),
                },
                ProjectLocation {
                    agent_id: "agent-b".into(),
                    path: "/repo-b".into(),
                },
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
}
