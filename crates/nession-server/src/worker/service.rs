//! Server-owned Worker template CRUD & CAS service (#5770).

use std::sync::Arc;

use nession_protocol::contracts::worker::v1::{
    validate_worker_create, validate_worker_id, validate_worker_update, WorkerCreatePayload,
    WorkerDefinition, WorkerErrorKind, WorkerTarget, WorkerUpdatePayload, WORKER_ID_PREFIX,
};

use crate::db::worker::{WorkerDeleteCasOutcome, WorkerUpdateCasOutcome};
use crate::db::Database;

#[derive(Debug, Clone)]
pub struct WorkerServiceError {
    pub kind: WorkerErrorKind,
    pub message: String,
    pub current_revision: Option<u64>,
}

impl WorkerServiceError {
    pub fn new(kind: WorkerErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            current_revision: None,
        }
    }

    pub fn conflict(current_revision: u64, message: impl Into<String>) -> Self {
        Self {
            kind: WorkerErrorKind::RevisionConflict,
            message: message.into(),
            current_revision: Some(current_revision),
        }
    }
}

impl std::fmt::Display for WorkerServiceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for WorkerServiceError {}

#[derive(Clone)]
pub struct WorkerService {
    db: Arc<Database>,
}

impl WorkerService {
    pub fn new(db: Arc<Database>) -> Self {
        Self { db }
    }

    /// Verify a `WorkerTarget::Project` references an existing Project and,
    /// when `location_id`, `agent_id`, or `path` is specified, matches at least
    /// one declared Location.
    async fn validate_project_target(
        &self,
        target: &WorkerTarget,
    ) -> Result<(), WorkerServiceError> {
        let WorkerTarget::Project {
            project_id,
            location_id,
            checkout_mode: _,
            agent_id,
            path,
        } = target
        else {
            return Ok(());
        };
        let project = self
            .db
            .get_project(project_id)
            .await
            .map_err(|e| {
                WorkerServiceError::new(
                    WorkerErrorKind::Unavailable,
                    format!("Failed to load Project `{project_id}`: {e}"),
                )
            })?
            .ok_or_else(|| {
                WorkerServiceError::new(
                    WorkerErrorKind::NotFound,
                    format!("Project `{project_id}` not found"),
                )
            })?;

        if let Some(loc_id) = location_id.as_deref() {
            let matches = project
                .locations
                .iter()
                .any(|loc| loc.location_id == loc_id);
            if !matches {
                return Err(WorkerServiceError::new(
                    WorkerErrorKind::Invalid,
                    format!("Project `{project_id}` has no Location `{loc_id}`"),
                ));
            }
        } else if agent_id.is_some() || path.is_some() {
            let matches = project.locations.iter().any(|loc| {
                agent_id.as_deref().is_none_or(|a| loc.agent_id() == a)
                    && path
                        .as_deref()
                        .is_none_or(|p| loc.existing_path() == Some(p))
            });
            if !matches {
                return Err(WorkerServiceError::new(
                    WorkerErrorKind::Invalid,
                    format!(
                        "Project `{project_id}` has no Existing Location matching the requested agent_id/path"
                    ),
                ));
            }
        }
        Ok(())
    }

    pub async fn create(
        &self,
        payload: &WorkerCreatePayload,
    ) -> Result<WorkerDefinition, WorkerServiceError> {
        validate_worker_create(payload).map_err(|e| WorkerServiceError::new(e.kind, e.message))?;
        self.validate_project_target(&payload.target).await?;

        let worker_id = payload
            .worker_id
            .clone()
            .unwrap_or_else(|| format!("{WORKER_ID_PREFIX}{}", uuid::Uuid::new_v4()));
        if self
            .db
            .get_worker(&worker_id)
            .await
            .map_err(|e| WorkerServiceError::new(WorkerErrorKind::Unavailable, e.to_string()))?
            .is_some()
        {
            return Err(WorkerServiceError::new(
                WorkerErrorKind::Duplicate,
                format!("Worker `{worker_id}` already exists"),
            ));
        }

        let now_ms = chrono::Utc::now().timestamp_millis();
        let def = WorkerDefinition {
            worker_id,
            name: payload.name.trim().to_string(),
            description: payload.description.trim().to_string(),
            revision: 1,
            target: payload.target.clone(),
            env_selection: payload.env_selection.clone(),
            sandbox_profile: payload
                .sandbox_profile
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            permission_scope: payload.permission_scope,
            provider_id: payload.provider_id,
            launch_mode: payload.launch_mode,
            base_prompt: payload.base_prompt.clone(),
            cleanup_policy: payload.cleanup_policy,
            default_timeout_seconds: payload.default_timeout_seconds,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
        };
        self.db
            .insert_worker(&def)
            .await
            .map_err(|e| WorkerServiceError::new(WorkerErrorKind::Unavailable, e.to_string()))?;
        Ok(def)
    }

    pub async fn get(
        &self,
        worker_id: &str,
    ) -> Result<Option<WorkerDefinition>, WorkerServiceError> {
        validate_worker_id(worker_id).map_err(|e| WorkerServiceError::new(e.kind, e.message))?;
        self.db
            .get_worker(worker_id)
            .await
            .map_err(|e| WorkerServiceError::new(WorkerErrorKind::Unavailable, e.to_string()))
    }

    pub async fn list(
        &self,
        project_id: Option<&str>,
        agent_id: Option<&str>,
    ) -> Result<Vec<WorkerDefinition>, WorkerServiceError> {
        self.db
            .list_workers(project_id, agent_id)
            .await
            .map_err(|e| WorkerServiceError::new(WorkerErrorKind::Unavailable, e.to_string()))
    }

    pub async fn update(
        &self,
        payload: &WorkerUpdatePayload,
    ) -> Result<WorkerDefinition, WorkerServiceError> {
        validate_worker_update(payload).map_err(|e| WorkerServiceError::new(e.kind, e.message))?;
        self.validate_project_target(&payload.target).await?;

        let existing = self
            .db
            .get_worker(&payload.worker_id)
            .await
            .map_err(|e| WorkerServiceError::new(WorkerErrorKind::Unavailable, e.to_string()))?
            .ok_or_else(|| {
                WorkerServiceError::new(
                    WorkerErrorKind::NotFound,
                    format!("Worker `{}` not found", payload.worker_id),
                )
            })?;

        if existing.revision != payload.expected_revision {
            return Err(WorkerServiceError::conflict(
                existing.revision,
                format!(
                    "Revision conflict for Worker `{}`: expected {}, current {}",
                    payload.worker_id, payload.expected_revision, existing.revision
                ),
            ));
        }

        let next = WorkerDefinition {
            worker_id: existing.worker_id,
            name: payload.name.trim().to_string(),
            description: payload.description.trim().to_string(),
            revision: existing.revision + 1,
            target: payload.target.clone(),
            env_selection: payload.env_selection.clone(),
            sandbox_profile: payload
                .sandbox_profile
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            permission_scope: payload.permission_scope,
            provider_id: payload.provider_id,
            launch_mode: payload.launch_mode,
            base_prompt: payload.base_prompt.clone(),
            cleanup_policy: payload.cleanup_policy,
            default_timeout_seconds: payload.default_timeout_seconds,
            created_at_ms: existing.created_at_ms,
            updated_at_ms: chrono::Utc::now().timestamp_millis(),
        };

        match self
            .db
            .update_worker_cas(&next.worker_id, payload.expected_revision, &next)
            .await
            .map_err(|e| WorkerServiceError::new(WorkerErrorKind::Unavailable, e.to_string()))?
        {
            WorkerUpdateCasOutcome::Applied(def) => Ok(*def),
            WorkerUpdateCasOutcome::NotFound => Err(WorkerServiceError::new(
                WorkerErrorKind::NotFound,
                format!("Worker `{}` not found", next.worker_id),
            )),
            WorkerUpdateCasOutcome::Conflict { current_revision } => {
                Err(WorkerServiceError::conflict(
                    current_revision,
                    format!(
                        "Revision conflict for Worker `{}`: expected {}, current {}",
                        next.worker_id, payload.expected_revision, current_revision
                    ),
                ))
            }
        }
    }

    pub async fn delete(
        &self,
        worker_id: &str,
        expected_revision: u64,
    ) -> Result<(), WorkerServiceError> {
        validate_worker_id(worker_id).map_err(|e| WorkerServiceError::new(e.kind, e.message))?;
        if expected_revision == 0 {
            return Err(WorkerServiceError::new(
                WorkerErrorKind::Invalid,
                "expected_revision must be >= 1",
            ));
        }
        match self
            .db
            .delete_worker_cas(worker_id, expected_revision)
            .await
            .map_err(|e| WorkerServiceError::new(WorkerErrorKind::Unavailable, e.to_string()))?
        {
            WorkerDeleteCasOutcome::Deleted => Ok(()),
            WorkerDeleteCasOutcome::NotFound => Err(WorkerServiceError::new(
                WorkerErrorKind::NotFound,
                format!("Worker `{worker_id}` not found"),
            )),
            WorkerDeleteCasOutcome::Conflict { current_revision } => {
                Err(WorkerServiceError::conflict(
                    current_revision,
                    format!(
                        "Revision conflict for Worker `{worker_id}`: expected {expected_revision}, current {current_revision}"
                    ),
                ))
            }
        }
    }
}
