//! SQLite persistence for Worker V1 definitions, durable Session Worker
//! provenance, and `#2541`-compatible pure-reference Work ↔ Session bindings
//! (#5770).

use std::collections::HashMap;

use anyhow::{Context, Result};
use nession_protocol::contracts::worker::v1::{
    SessionWorkerProvenance, WorkerCleanupPolicy, WorkerDefinition, WorkerEnvSelection,
    WorkerLaunchMode, WorkerPermissionScope, WorkerProviderId, WorkerTarget, WorkerWorkRef,
    WorkerWorkRefKind, WorkerWorkSessionBindingReceipt,
};
use sea_orm::{ConnectionTrait, DatabaseBackend, QueryResult, Statement, Value as DbValue};

use super::Database;

/// Outcome of an atomic compare-and-swap Worker update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkerUpdateCasOutcome {
    Applied(Box<WorkerDefinition>),
    NotFound,
    Conflict { current_revision: u64 },
}

/// Outcome of an atomic compare-and-swap Worker delete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkerDeleteCasOutcome {
    Deleted,
    NotFound,
    Conflict { current_revision: u64 },
}

/// Ephemeral Native Work record read from `#2541`'s `native_works` table when
/// present.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeWorkSnapshot {
    pub work_id: String,
    pub title: String,
    pub description: Option<String>,
    pub status: String,
    pub project_id: Option<String>,
}

fn row_to_worker(row: &QueryResult) -> Result<WorkerDefinition> {
    let worker_id: String = row.try_get("", "worker_id")?;
    let name: String = row.try_get("", "name")?;
    let description: String = row.try_get("", "description")?;
    let revision: i64 = row.try_get("", "revision")?;
    let target_json: String = row.try_get("", "target_json")?;
    let env_selection_json: String = row.try_get("", "env_selection_json")?;
    let sandbox_profile: Option<String> = row.try_get("", "sandbox_profile")?;
    let permission_scope_s: String = row.try_get("", "permission_scope")?;
    let provider_id_s: String = row.try_get("", "provider_id")?;
    let launch_mode_s: String = row.try_get("", "launch_mode")?;
    let base_prompt: String = row.try_get("", "base_prompt")?;
    let cleanup_policy_s: String = row.try_get("", "cleanup_policy")?;
    let default_timeout_seconds: i64 = row.try_get("", "default_timeout_seconds")?;
    let created_at_ms: i64 = row.try_get("", "created_at_ms")?;
    let updated_at_ms: i64 = row.try_get("", "updated_at_ms")?;

    let target: WorkerTarget =
        serde_json::from_str(&target_json).context("invalid target_json in workers row")?;
    let env_selection: WorkerEnvSelection = serde_json::from_str(&env_selection_json)
        .context("invalid env_selection_json in workers row")?;
    let permission_scope = WorkerPermissionScope::parse_str(&permission_scope_s)
        .with_context(|| format!("invalid permission_scope `{permission_scope_s}`"))?;
    let provider_id = WorkerProviderId::parse_str(&provider_id_s)
        .with_context(|| format!("invalid provider_id `{provider_id_s}`"))?;
    let launch_mode = WorkerLaunchMode::parse_str(&launch_mode_s)
        .with_context(|| format!("invalid launch_mode `{launch_mode_s}`"))?;
    let cleanup_policy = WorkerCleanupPolicy::parse_str(&cleanup_policy_s)
        .with_context(|| format!("invalid cleanup_policy `{cleanup_policy_s}`"))?;

    Ok(WorkerDefinition {
        worker_id,
        name,
        description,
        revision: u64::try_from(revision).unwrap_or(1),
        target,
        env_selection,
        sandbox_profile,
        permission_scope,
        provider_id,
        launch_mode,
        base_prompt,
        cleanup_policy,
        default_timeout_seconds: u64::try_from(default_timeout_seconds).unwrap_or(900),
        created_at_ms,
        updated_at_ms,
    })
}

fn row_to_work_binding(row: &QueryResult) -> Result<WorkerWorkSessionBindingReceipt> {
    let binding_id: String = row.try_get("", "binding_id")?;
    let kind_s: String = row.try_get("", "work_ref_kind")?;
    let ref_key: String = row.try_get("", "work_ref_key")?;
    let agent_id: String = row.try_get("", "agent_id")?;
    let session_id: String = row.try_get("", "session_id")?;
    let instance_id: String = row.try_get("", "instance_id")?;
    let relation_state: String = row.try_get("", "relation_state")?;
    let bound_at: i64 = row.try_get("", "bound_at")?;
    let kind = WorkerWorkRefKind::parse_str(&kind_s)
        .with_context(|| format!("invalid work_ref_kind `{kind_s}`"))?;
    Ok(WorkerWorkSessionBindingReceipt {
        binding_id,
        work_ref: WorkerWorkRef { kind, ref_key },
        agent_id,
        session_id,
        instance_id,
        relation_state,
        bound_at: u64::try_from(bound_at).unwrap_or(0),
    })
}

impl Database {
    pub async fn insert_worker(&self, def: &WorkerDefinition) -> Result<()> {
        let target_json = serde_json::to_string(&def.target)?;
        let env_selection_json = serde_json::to_string(&def.env_selection)?;
        let project_id = def.target.project_id().map(str::to_string);
        let agent_id = def.target.agent_id().map(str::to_string);

        self.conn
            .execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "INSERT INTO workers (
                    worker_id, name, description, revision, target_kind, project_id, agent_id,
                    target_json, env_selection_json, sandbox_profile, permission_scope,
                    provider_id, launch_mode, base_prompt, cleanup_policy,
                    default_timeout_seconds, created_at_ms, updated_at_ms
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                vec![
                    DbValue::from(def.worker_id.clone()),
                    DbValue::from(def.name.clone()),
                    DbValue::from(def.description.clone()),
                    DbValue::from(i64::try_from(def.revision).unwrap_or(1)),
                    DbValue::from(def.target.kind_str().to_string()),
                    DbValue::from(project_id),
                    DbValue::from(agent_id),
                    DbValue::from(target_json),
                    DbValue::from(env_selection_json),
                    DbValue::from(def.sandbox_profile.clone()),
                    DbValue::from(def.permission_scope.as_str().to_string()),
                    DbValue::from(def.provider_id.as_str().to_string()),
                    DbValue::from(def.launch_mode.as_str().to_string()),
                    DbValue::from(def.base_prompt.clone()),
                    DbValue::from(def.cleanup_policy.as_str().to_string()),
                    DbValue::from(i64::try_from(def.default_timeout_seconds).unwrap_or(900)),
                    DbValue::from(def.created_at_ms),
                    DbValue::from(def.updated_at_ms),
                ],
            ))
            .await
            .context("insert worker")?;
        self.record_worker_revision_snapshot(def).await?;
        Ok(())
    }

    /// Persist an immutable revision snapshot for `pinned` Timers (#5771).
    pub async fn record_worker_revision_snapshot(&self, def: &WorkerDefinition) -> Result<()> {
        let definition_json = serde_json::to_string(def)?;
        self.conn
            .execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "INSERT INTO worker_revisions (worker_id, revision, definition_json, created_at_ms)
                 VALUES (?, ?, ?, ?)
                 ON CONFLICT(worker_id, revision) DO NOTHING",
                vec![
                    DbValue::from(def.worker_id.clone()),
                    DbValue::from(i64::try_from(def.revision).unwrap_or(1)),
                    DbValue::from(definition_json),
                    DbValue::from(def.updated_at_ms),
                ],
            ))
            .await
            .context("insert worker revision snapshot")?;
        Ok(())
    }

    /// Fetch an exact immutable Worker revision snapshot (`pinned` mode, #5771),
    /// falling back to the live `workers` row when the current revision matches
    /// (for Workers created before `m024_timer_multi_execution`).
    pub async fn get_worker_revision(
        &self,
        worker_id: &str,
        revision: u64,
    ) -> Result<Option<WorkerDefinition>> {
        let row = self
            .conn
            .query_one_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "SELECT definition_json FROM worker_revisions
                 WHERE worker_id = ? AND revision = ?",
                vec![
                    DbValue::from(worker_id.to_string()),
                    DbValue::from(i64::try_from(revision).unwrap_or(0)),
                ],
            ))
            .await
            .context("get worker revision snapshot")?;
        if let Some(r) = row {
            let json: String = r.try_get("", "definition_json")?;
            let def: WorkerDefinition = serde_json::from_str(&json)
                .context("corrupt definition_json in worker_revisions")?;
            return Ok(Some(def));
        }
        Ok(self
            .get_worker(worker_id)
            .await?
            .filter(|current| current.revision == revision))
    }

    pub async fn get_worker(&self, worker_id: &str) -> Result<Option<WorkerDefinition>> {
        let row = self
            .conn
            .query_one_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "SELECT worker_id, name, description, revision, target_json, env_selection_json,
                        sandbox_profile, permission_scope, provider_id, launch_mode, base_prompt,
                        cleanup_policy, default_timeout_seconds, created_at_ms, updated_at_ms
                 FROM workers WHERE worker_id = ?",
                vec![DbValue::from(worker_id.to_string())],
            ))
            .await
            .context("get worker")?;
        row.as_ref().map(row_to_worker).transpose()
    }

    pub async fn list_workers(
        &self,
        project_id: Option<&str>,
        agent_id: Option<&str>,
    ) -> Result<Vec<WorkerDefinition>> {
        let mut clauses = Vec::new();
        let mut values = Vec::new();
        if let Some(pid) = project_id {
            clauses.push("project_id = ?");
            values.push(DbValue::from(pid.to_string()));
        }
        if let Some(aid) = agent_id {
            clauses.push("agent_id = ?");
            values.push(DbValue::from(aid.to_string()));
        }
        let sql = if clauses.is_empty() {
            "SELECT worker_id, name, description, revision, target_json, env_selection_json,
                    sandbox_profile, permission_scope, provider_id, launch_mode, base_prompt,
                    cleanup_policy, default_timeout_seconds, created_at_ms, updated_at_ms
             FROM workers ORDER BY updated_at_ms DESC, worker_id ASC"
                .to_string()
        } else {
            format!(
                "SELECT worker_id, name, description, revision, target_json, env_selection_json,
                        sandbox_profile, permission_scope, provider_id, launch_mode, base_prompt,
                        cleanup_policy, default_timeout_seconds, created_at_ms, updated_at_ms
                 FROM workers WHERE {} ORDER BY updated_at_ms DESC, worker_id ASC",
                clauses.join(" AND ")
            )
        };
        let rows = self
            .conn
            .query_all_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                sql,
                values,
            ))
            .await
            .context("list workers")?;
        rows.iter().map(row_to_worker).collect()
    }

    pub async fn update_worker_cas(
        &self,
        worker_id: &str,
        expected_revision: u64,
        next: &WorkerDefinition,
    ) -> Result<WorkerUpdateCasOutcome> {
        let target_json = serde_json::to_string(&next.target)?;
        let env_selection_json = serde_json::to_string(&next.env_selection)?;
        let project_id = next.target.project_id().map(str::to_string);
        let agent_id = next.target.agent_id().map(str::to_string);

        let result = self
            .conn
            .execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "UPDATE workers
                 SET name = ?, description = ?, revision = ?, target_kind = ?, project_id = ?,
                     agent_id = ?, target_json = ?, env_selection_json = ?, sandbox_profile = ?,
                     permission_scope = ?, provider_id = ?, launch_mode = ?, base_prompt = ?,
                     cleanup_policy = ?, default_timeout_seconds = ?, updated_at_ms = ?
                 WHERE worker_id = ? AND revision = ?",
                vec![
                    DbValue::from(next.name.clone()),
                    DbValue::from(next.description.clone()),
                    DbValue::from(i64::try_from(next.revision).unwrap_or(1)),
                    DbValue::from(next.target.kind_str().to_string()),
                    DbValue::from(project_id),
                    DbValue::from(agent_id),
                    DbValue::from(target_json),
                    DbValue::from(env_selection_json),
                    DbValue::from(next.sandbox_profile.clone()),
                    DbValue::from(next.permission_scope.as_str().to_string()),
                    DbValue::from(next.provider_id.as_str().to_string()),
                    DbValue::from(next.launch_mode.as_str().to_string()),
                    DbValue::from(next.base_prompt.clone()),
                    DbValue::from(next.cleanup_policy.as_str().to_string()),
                    DbValue::from(i64::try_from(next.default_timeout_seconds).unwrap_or(900)),
                    DbValue::from(next.updated_at_ms),
                    DbValue::from(worker_id.to_string()),
                    DbValue::from(i64::try_from(expected_revision).unwrap_or(0)),
                ],
            ))
            .await
            .context("update worker cas")?;

        if result.rows_affected() == 1 {
            self.record_worker_revision_snapshot(next).await?;
            return Ok(WorkerUpdateCasOutcome::Applied(Box::new(next.clone())));
        }

        match self.get_worker(worker_id).await? {
            Some(current) => Ok(WorkerUpdateCasOutcome::Conflict {
                current_revision: current.revision,
            }),
            None => Ok(WorkerUpdateCasOutcome::NotFound),
        }
    }

    pub async fn delete_worker_cas(
        &self,
        worker_id: &str,
        expected_revision: u64,
    ) -> Result<WorkerDeleteCasOutcome> {
        // Touches ONLY `workers`: never cascades to Projects, Works, or Sessions.
        let result = self
            .conn
            .execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "DELETE FROM workers WHERE worker_id = ? AND revision = ?",
                vec![
                    DbValue::from(worker_id.to_string()),
                    DbValue::from(i64::try_from(expected_revision).unwrap_or(0)),
                ],
            ))
            .await
            .context("delete worker cas")?;

        if result.rows_affected() == 1 {
            return Ok(WorkerDeleteCasOutcome::Deleted);
        }

        match self.get_worker(worker_id).await? {
            Some(current) => Ok(WorkerDeleteCasOutcome::Conflict {
                current_revision: current.revision,
            }),
            None => Ok(WorkerDeleteCasOutcome::NotFound),
        }
    }

    pub async fn record_worker_session_provenance(
        &self,
        session_id: &str,
        instance_id: &str,
        provenance: &SessionWorkerProvenance,
        created_at_ms: i64,
    ) -> Result<()> {
        let (work_ref_kind, work_ref_key) = match &provenance.work_ref {
            Some(wr) => (Some(wr.kind.as_str().to_string()), Some(wr.ref_key.clone())),
            None => (None, None),
        };
        self.conn
            .execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "INSERT INTO worker_session_provenance (
                    session_id, instance_id, origin, worker_id, worker_revision,
                    work_ref_kind, work_ref_key, created_at_ms
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)
                 ON CONFLICT(session_id, instance_id) DO UPDATE SET
                    origin = excluded.origin,
                    worker_id = excluded.worker_id,
                    worker_revision = excluded.worker_revision,
                    work_ref_kind = excluded.work_ref_kind,
                    work_ref_key = excluded.work_ref_key",
                vec![
                    DbValue::from(session_id.to_string()),
                    DbValue::from(instance_id.to_string()),
                    DbValue::from(provenance.origin.clone()),
                    DbValue::from(provenance.worker_id.clone()),
                    DbValue::from(i64::try_from(provenance.worker_revision).unwrap_or(1)),
                    DbValue::from(work_ref_kind),
                    DbValue::from(work_ref_key),
                    DbValue::from(created_at_ms),
                ],
            ))
            .await
            .context("record worker session provenance")?;
        Ok(())
    }

    pub async fn get_worker_session_provenance_batch(
        &self,
        pairs: &[(String, String)],
    ) -> Result<HashMap<(String, String), SessionWorkerProvenance>> {
        if pairs.is_empty() {
            return Ok(HashMap::new());
        }
        let placeholders = pairs
            .iter()
            .map(|_| "(?, ?)")
            .collect::<Vec<_>>()
            .join(", ");
        let mut values = Vec::with_capacity(pairs.len() * 2);
        for (sid, iid) in pairs {
            values.push(DbValue::from(sid.clone()));
            values.push(DbValue::from(iid.clone()));
        }
        let sql = format!(
            "SELECT session_id, instance_id, origin, worker_id, worker_revision,
                    work_ref_kind, work_ref_key
             FROM worker_session_provenance
             WHERE (session_id, instance_id) IN ({placeholders})"
        );
        let rows = self
            .conn
            .query_all_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                sql,
                values,
            ))
            .await
            .context("get worker session provenance batch")?;

        let mut out = HashMap::with_capacity(rows.len());
        for row in rows {
            let session_id: String = row.try_get("", "session_id")?;
            let instance_id: String = row.try_get("", "instance_id")?;
            let origin: String = row.try_get("", "origin")?;
            let worker_id: String = row.try_get("", "worker_id")?;
            let worker_revision: i64 = row.try_get("", "worker_revision")?;
            let work_ref_kind: Option<String> = row.try_get("", "work_ref_kind")?;
            let work_ref_key: Option<String> = row.try_get("", "work_ref_key")?;
            let work_ref = match (work_ref_kind, work_ref_key) {
                (Some(k), Some(ref_key)) => {
                    WorkerWorkRefKind::parse_str(&k).map(|kind| WorkerWorkRef { kind, ref_key })
                }
                _ => None,
            };
            out.insert(
                (session_id, instance_id),
                SessionWorkerProvenance {
                    origin,
                    worker_id,
                    worker_revision: u64::try_from(worker_revision).unwrap_or(1),
                    work_ref,
                },
            );
        }
        Ok(out)
    }

    pub async fn upsert_work_session_binding(
        &self,
        work_ref: &WorkerWorkRef,
        agent_id: &str,
        session_id: &str,
        instance_id: &str,
        relation_state: &str,
        now_secs: u64,
    ) -> Result<WorkerWorkSessionBindingReceipt> {
        let binding_id = format!("wb-{}", uuid::Uuid::new_v4());
        let now_i64 = i64::try_from(now_secs).unwrap_or(0);
        self.conn
            .execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "INSERT INTO work_session_bindings (
                    binding_id, work_ref_kind, work_ref_key, agent_id, session_id,
                    instance_id, relation_state, sort_order, dispatch_meta_json, bound_at, updated_at
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, NULL, NULL, ?, ?)
                 ON CONFLICT(work_ref_kind, work_ref_key, agent_id, session_id, instance_id)
                 DO UPDATE SET relation_state = excluded.relation_state, updated_at = excluded.updated_at",
                vec![
                    DbValue::from(binding_id),
                    DbValue::from(work_ref.kind.as_str().to_string()),
                    DbValue::from(work_ref.ref_key.clone()),
                    DbValue::from(agent_id.to_string()),
                    DbValue::from(session_id.to_string()),
                    DbValue::from(instance_id.to_string()),
                    DbValue::from(relation_state.to_string()),
                    DbValue::from(now_i64),
                    DbValue::from(now_i64),
                ],
            ))
            .await
            .context("upsert work session binding")?;

        let row = self
            .conn
            .query_one_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "SELECT binding_id, work_ref_kind, work_ref_key, agent_id, session_id,
                        instance_id, relation_state, bound_at
                 FROM work_session_bindings
                 WHERE work_ref_kind = ? AND work_ref_key = ? AND agent_id = ?
                   AND session_id = ? AND instance_id = ?",
                vec![
                    DbValue::from(work_ref.kind.as_str().to_string()),
                    DbValue::from(work_ref.ref_key.clone()),
                    DbValue::from(agent_id.to_string()),
                    DbValue::from(session_id.to_string()),
                    DbValue::from(instance_id.to_string()),
                ],
            ))
            .await
            .context("read back work session binding")?
            .context("work session binding missing after upsert")?;
        row_to_work_binding(&row)
    }

    pub async fn list_work_session_bindings_for_work(
        &self,
        work_ref: &WorkerWorkRef,
    ) -> Result<Vec<WorkerWorkSessionBindingReceipt>> {
        let rows = self
            .conn
            .query_all_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "SELECT binding_id, work_ref_kind, work_ref_key, agent_id, session_id,
                        instance_id, relation_state, bound_at
                 FROM work_session_bindings
                 WHERE work_ref_kind = ? AND work_ref_key = ?
                 ORDER BY bound_at DESC",
                vec![
                    DbValue::from(work_ref.kind.as_str().to_string()),
                    DbValue::from(work_ref.ref_key.clone()),
                ],
            ))
            .await
            .context("list work session bindings for work")?;
        rows.iter().map(row_to_work_binding).collect()
    }

    pub async fn list_work_session_bindings_for_session(
        &self,
        session_id: &str,
        instance_id: &str,
    ) -> Result<Vec<WorkerWorkSessionBindingReceipt>> {
        let rows = self
            .conn
            .query_all_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "SELECT binding_id, work_ref_kind, work_ref_key, agent_id, session_id,
                        instance_id, relation_state, bound_at
                 FROM work_session_bindings
                 WHERE session_id = ? AND instance_id = ?
                 ORDER BY bound_at DESC",
                vec![
                    DbValue::from(session_id.to_string()),
                    DbValue::from(instance_id.to_string()),
                ],
            ))
            .await
            .context("list work session bindings for session")?;
        rows.iter().map(row_to_work_binding).collect()
    }

    /// Read a Native Work from `#2541`'s `native_works` table if that table
    /// exists in the database; otherwise return `Ok(None)`.
    pub async fn get_native_work_if_table_exists(
        &self,
        work_id: &str,
    ) -> Result<Option<NativeWorkSnapshot>> {
        let exists = self
            .conn
            .query_one_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'native_works'",
                vec![],
            ))
            .await
            .context("check native_works table existence")?;
        if exists.is_none() {
            return Ok(None);
        }
        let row = self
            .conn
            .query_one_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "SELECT work_id, title, description, status, project_id
                 FROM native_works WHERE work_id = ?",
                vec![DbValue::from(work_id.to_string())],
            ))
            .await
            .context("query native_works")?;
        let Some(row) = row else {
            return Ok(None);
        };
        Ok(Some(NativeWorkSnapshot {
            work_id: row.try_get("", "work_id")?,
            title: row.try_get("", "title")?,
            description: row.try_get("", "description")?,
            status: row.try_get("", "status")?,
            project_id: row.try_get("", "project_id")?,
        }))
    }
}
