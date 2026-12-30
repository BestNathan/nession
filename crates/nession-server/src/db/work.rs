//! Work V1 persistence (`native_works` and `work_session_bindings`, #2541).
//!
//! Pure-reference boundary: external GitHub Issue fields are never persisted.
//! Deleting a Native Work cleans up its `native` binding rows inside a
//! transaction without touching any `sessions` rows or external bindings.

use super::Database;
use crate::db::entities::{native_works, work_session_bindings};
use anyhow::{anyhow, Context, Result};
use nession_protocol::contracts::work::v1::{
    NativeWorkStatus, WorkDispatchMeta, WorkRefKind, WorkRelationState,
};
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, QueryOrder,
    TransactionTrait,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeWorkRow {
    pub work_id: String,
    pub title: String,
    pub description: Option<String>,
    pub status: NativeWorkStatus,
    pub project_id: Option<String>,
    pub location_id: Option<String>,
    pub checkout_mode: Option<nession_protocol::contracts::project::v1::LocationCheckoutMode>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkSessionBindingRow {
    pub binding_id: String,
    pub work_ref_kind: WorkRefKind,
    pub work_ref_key: String,
    pub agent_id: String,
    pub session_id: String,
    pub instance_id: String,
    pub relation_state: WorkRelationState,
    pub sort_order: Option<i32>,
    pub dispatch_meta: Option<WorkDispatchMeta>,
    pub bound_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkBindingFilter {
    pub work_ref_kind: Option<WorkRefKind>,
    pub work_ref_key: Option<String>,
    pub agent_id: Option<String>,
    pub session_id: Option<String>,
    pub instance_id: Option<String>,
    pub relation_state: Option<WorkRelationState>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InsertWorkBindingOutcome {
    Inserted,
    Duplicate,
}

fn native_work_row_from_model(model: native_works::Model) -> Result<NativeWorkRow> {
    let status = NativeWorkStatus::parse_str(&model.status)
        .ok_or_else(|| anyhow!("unknown native_works.status value `{}`", model.status))?;
    let checkout_mode = model.checkout_mode.as_deref().and_then(|s| match s {
        "direct" => Some(nession_protocol::contracts::project::v1::LocationCheckoutMode::Direct),
        "worktree" => {
            Some(nession_protocol::contracts::project::v1::LocationCheckoutMode::Worktree)
        }
        _ => None,
    });
    Ok(NativeWorkRow {
        work_id: model.work_id,
        title: model.title,
        description: model.description,
        status,
        project_id: model.project_id,
        location_id: model.location_id,
        checkout_mode,
        created_at: model.created_at,
        updated_at: model.updated_at,
    })
}

fn encode_dispatch_meta(meta: Option<&WorkDispatchMeta>) -> Result<Option<String>> {
    meta.map(serde_json::to_string)
        .transpose()
        .context("failed to encode work dispatch_meta")
}

fn decode_dispatch_meta(raw: Option<String>) -> Result<Option<WorkDispatchMeta>> {
    raw.map(|value| serde_json::from_str(&value))
        .transpose()
        .context("failed to decode work dispatch_meta")
}

fn binding_row_from_model(model: work_session_bindings::Model) -> Result<WorkSessionBindingRow> {
    let work_ref_kind = WorkRefKind::parse_str(&model.work_ref_kind).ok_or_else(|| {
        anyhow!(
            "unknown work_session_bindings.work_ref_kind value `{}`",
            model.work_ref_kind
        )
    })?;
    let relation_state = WorkRelationState::parse_str(&model.relation_state).ok_or_else(|| {
        anyhow!(
            "unknown work_session_bindings.relation_state value `{}`",
            model.relation_state
        )
    })?;
    let dispatch_meta = decode_dispatch_meta(model.dispatch_meta_json)?;
    Ok(WorkSessionBindingRow {
        binding_id: model.binding_id,
        work_ref_kind,
        work_ref_key: model.work_ref_key,
        agent_id: model.agent_id,
        session_id: model.session_id,
        instance_id: model.instance_id,
        relation_state,
        sort_order: model.sort_order,
        dispatch_meta,
        bound_at: model.bound_at,
        updated_at: model.updated_at,
    })
}

fn is_unique_constraint_error(err: &sea_orm::DbErr) -> bool {
    let message = err.to_string();
    message.contains("UNIQUE constraint failed")
        || message.contains("unique constraint")
        || message.contains("SQLITE_CONSTRAINT_UNIQUE")
}

impl Database {
    pub async fn insert_native_work(&self, row: &NativeWorkRow) -> Result<()> {
        let model = native_works::ActiveModel {
            work_id: Set(row.work_id.clone()),
            title: Set(row.title.clone()),
            description: Set(row.description.clone()),
            status: Set(row.status.as_str().to_string()),
            project_id: Set(row.project_id.clone()),
            location_id: Set(row.location_id.clone()),
            checkout_mode: Set(row.checkout_mode.map(|m| match m {
                nession_protocol::contracts::project::v1::LocationCheckoutMode::Direct => {
                    "direct".to_string()
                }
                nession_protocol::contracts::project::v1::LocationCheckoutMode::Worktree => {
                    "worktree".to_string()
                }
            })),
            created_at: Set(row.created_at),
            updated_at: Set(row.updated_at),
        };
        native_works::Entity::insert(model)
            .exec(&self.conn)
            .await
            .context("failed to insert native work")?;
        Ok(())
    }

    pub async fn list_native_works(
        &self,
        status: Option<NativeWorkStatus>,
        project_id: Option<&str>,
    ) -> Result<Vec<NativeWorkRow>> {
        let mut query = native_works::Entity::find();
        if let Some(status) = status {
            query = query.filter(native_works::Column::Status.eq(status.as_str()));
        }
        if let Some(project_id) = project_id {
            query = query.filter(native_works::Column::ProjectId.eq(project_id));
        }
        let rows = query
            .order_by_desc(native_works::Column::UpdatedAt)
            .order_by_asc(native_works::Column::WorkId)
            .all(&self.conn)
            .await
            .context("failed to list native works")?;
        rows.into_iter().map(native_work_row_from_model).collect()
    }

    pub async fn get_native_work(&self, work_id: &str) -> Result<Option<NativeWorkRow>> {
        let row = native_works::Entity::find_by_id(work_id.to_owned())
            .one(&self.conn)
            .await
            .context("failed to read native work")?;
        row.map(native_work_row_from_model).transpose()
    }

    pub async fn update_native_work(&self, row: &NativeWorkRow) -> Result<Option<NativeWorkRow>> {
        let Some(existing) = native_works::Entity::find_by_id(row.work_id.clone())
            .one(&self.conn)
            .await
            .context("failed to load native work for update")?
        else {
            return Ok(None);
        };
        let mut model: native_works::ActiveModel = existing.into();
        model.title = Set(row.title.clone());
        model.description = Set(row.description.clone());
        model.status = Set(row.status.as_str().to_string());
        model.project_id = Set(row.project_id.clone());
        model.location_id = Set(row.location_id.clone());
        model.checkout_mode = Set(row.checkout_mode.map(|m| match m {
            nession_protocol::contracts::project::v1::LocationCheckoutMode::Direct => {
                "direct".to_string()
            }
            nession_protocol::contracts::project::v1::LocationCheckoutMode::Worktree => {
                "worktree".to_string()
            }
        }));
        model.updated_at = Set(row.updated_at);
        let updated = model
            .update(&self.conn)
            .await
            .context("failed to update native work")?;
        Ok(Some(native_work_row_from_model(updated)?))
    }

    /// Delete one Native Work and its `native` bindings atomically.
    ///
    /// Leaves all `sessions` rows and any non-`native` bindings untouched.
    /// Returns `Ok(Some(deleted_bindings_count))`, or `Ok(None)` if not found.
    pub async fn delete_native_work(&self, work_id: &str) -> Result<Option<u32>> {
        let txn = self
            .conn
            .begin()
            .await
            .context("failed to begin native work delete transaction")?;
        let exists = native_works::Entity::find_by_id(work_id.to_owned())
            .one(&txn)
            .await
            .context("failed to check native work existence")?
            .is_some();
        if !exists {
            return Ok(None);
        }
        let deleted_bindings = work_session_bindings::Entity::delete_many()
            .filter(work_session_bindings::Column::WorkRefKind.eq(WorkRefKind::Native.as_str()))
            .filter(work_session_bindings::Column::WorkRefKey.eq(work_id))
            .exec(&txn)
            .await
            .context("failed to delete bindings for native work")?;
        native_works::Entity::delete_by_id(work_id.to_owned())
            .exec(&txn)
            .await
            .context("failed to delete native work row")?;
        txn.commit()
            .await
            .context("failed to commit native work delete transaction")?;
        let count = u32::try_from(deleted_bindings.rows_affected).unwrap_or(u32::MAX);
        Ok(Some(count))
    }

    pub async fn insert_work_session_binding(
        &self,
        row: &WorkSessionBindingRow,
    ) -> Result<InsertWorkBindingOutcome> {
        let model = work_session_bindings::ActiveModel {
            binding_id: Set(row.binding_id.clone()),
            work_ref_kind: Set(row.work_ref_kind.as_str().to_string()),
            work_ref_key: Set(row.work_ref_key.clone()),
            agent_id: Set(row.agent_id.clone()),
            session_id: Set(row.session_id.clone()),
            instance_id: Set(row.instance_id.clone()),
            relation_state: Set(row.relation_state.as_str().to_string()),
            sort_order: Set(row.sort_order),
            dispatch_meta_json: Set(encode_dispatch_meta(row.dispatch_meta.as_ref())?),
            bound_at: Set(row.bound_at),
            updated_at: Set(row.updated_at),
        };
        match work_session_bindings::Entity::insert(model)
            .exec(&self.conn)
            .await
        {
            Ok(_) => Ok(InsertWorkBindingOutcome::Inserted),
            Err(err) if is_unique_constraint_error(&err) => Ok(InsertWorkBindingOutcome::Duplicate),
            Err(err) => Err(err).context("failed to insert work session binding"),
        }
    }

    pub async fn list_work_session_bindings(
        &self,
        filter: &WorkBindingFilter,
    ) -> Result<Vec<WorkSessionBindingRow>> {
        let mut query = work_session_bindings::Entity::find();
        if let Some(kind) = filter.work_ref_kind {
            query = query.filter(work_session_bindings::Column::WorkRefKind.eq(kind.as_str()));
        }
        if let Some(key) = &filter.work_ref_key {
            query = query.filter(work_session_bindings::Column::WorkRefKey.eq(key));
        }
        if let Some(agent_id) = &filter.agent_id {
            query = query.filter(work_session_bindings::Column::AgentId.eq(agent_id));
        }
        if let Some(session_id) = &filter.session_id {
            query = query.filter(work_session_bindings::Column::SessionId.eq(session_id));
        }
        if let Some(instance_id) = &filter.instance_id {
            query = query.filter(work_session_bindings::Column::InstanceId.eq(instance_id));
        }
        if let Some(state) = filter.relation_state {
            query = query.filter(work_session_bindings::Column::RelationState.eq(state.as_str()));
        }
        let rows = query
            .order_by_desc(work_session_bindings::Column::UpdatedAt)
            .order_by_asc(work_session_bindings::Column::BindingId)
            .all(&self.conn)
            .await
            .context("failed to list work session bindings")?;
        let mut parsed: Vec<WorkSessionBindingRow> = rows
            .into_iter()
            .map(binding_row_from_model)
            .collect::<Result<Vec<_>>>()?;
        // Deterministic ordering: explicit sort_order ASC (NULLs last), then updated_at DESC, then binding_id ASC.
        parsed.sort_by(|a, b| match (a.sort_order, b.sort_order) {
            (Some(x), Some(y)) => x
                .cmp(&y)
                .then_with(|| b.updated_at.cmp(&a.updated_at))
                .then_with(|| a.binding_id.cmp(&b.binding_id)),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => b
                .updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.binding_id.cmp(&b.binding_id)),
        });
        Ok(parsed)
    }

    pub async fn get_work_session_binding(
        &self,
        binding_id: &str,
    ) -> Result<Option<WorkSessionBindingRow>> {
        let row = work_session_bindings::Entity::find_by_id(binding_id.to_owned())
            .one(&self.conn)
            .await
            .context("failed to read work session binding")?;
        row.map(binding_row_from_model).transpose()
    }

    pub async fn update_work_session_binding(
        &self,
        binding_id: &str,
        relation_state: WorkRelationState,
        sort_order: Option<i32>,
        dispatch_meta: Option<&WorkDispatchMeta>,
        updated_at: i64,
    ) -> Result<Option<WorkSessionBindingRow>> {
        let Some(existing) = work_session_bindings::Entity::find_by_id(binding_id.to_owned())
            .one(&self.conn)
            .await
            .context("failed to load work session binding for update")?
        else {
            return Ok(None);
        };
        let mut model: work_session_bindings::ActiveModel = existing.into();
        model.relation_state = Set(relation_state.as_str().to_string());
        if let Some(order) = sort_order {
            model.sort_order = Set(Some(order));
        }
        if let Some(meta) = dispatch_meta {
            model.dispatch_meta_json = Set(encode_dispatch_meta(Some(meta))?);
        }
        model.updated_at = Set(updated_at);
        let updated = model
            .update(&self.conn)
            .await
            .context("failed to update work session binding")?;
        Ok(Some(binding_row_from_model(updated)?))
    }

    pub async fn delete_work_session_binding(&self, binding_id: &str) -> Result<bool> {
        let result = work_session_bindings::Entity::delete_by_id(binding_id.to_owned())
            .exec(&self.conn)
            .await
            .context("failed to delete work session binding")?;
        Ok(result.rows_affected > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sea_orm::{ConnectionTrait, Statement};

    async fn table_columns(db: &Database, table: &str) -> Vec<String> {
        let rows = db
            .connection()
            .query_all_raw(Statement::from_string(
                sea_orm::DatabaseBackend::Sqlite,
                format!("PRAGMA table_info({table})"),
            ))
            .await
            .unwrap();
        rows.into_iter()
            .map(|row| row.try_get::<String>("", "name").unwrap())
            .collect()
    }

    #[tokio::test]
    async fn schema_stores_only_pure_reference_tables_with_no_external_issue_fields() {
        let db = Database::new(":memory:").await.unwrap();
        let native_cols = table_columns(&db, "native_works").await;
        assert_eq!(
            native_cols,
            vec![
                "work_id",
                "title",
                "description",
                "status",
                "project_id",
                "created_at",
                "updated_at",
                "location_id",
                "checkout_mode",
            ]
        );
        let binding_cols = table_columns(&db, "work_session_bindings").await;
        assert_eq!(
            binding_cols,
            vec![
                "binding_id",
                "work_ref_kind",
                "work_ref_key",
                "agent_id",
                "session_id",
                "instance_id",
                "relation_state",
                "sort_order",
                "dispatch_meta_json",
                "bound_at",
                "updated_at"
            ]
        );
        for forbidden in [
            "body",
            "labels",
            "author",
            "url",
            "issue_title",
            "issue_state",
        ] {
            assert!(!binding_cols.iter().any(|c| c == forbidden));
        }
    }

    #[tokio::test]
    async fn delete_native_work_clears_its_bindings_preserves_sessions_and_external_bindings() {
        let db = Database::new(":memory:").await.unwrap();
        db.connection()
            .execute_unprepared(
                "INSERT INTO agents (agent_id, hostname, ip_address, port, registered_at, last_heartbeat, status, auth_token_hash, metadata)
                 VALUES ('agent-1', 'host-1', '127.0.0.1', 8080, 1, 1, 'online', 'hash', '{}');
                 INSERT INTO sessions (session_id, agent_id, session_name, status, window_count, attached_clients, created_at, last_activity, instance_id)
                 VALUES ('agent-1:dev', 'agent-1', 'dev', 'active', 1, 0, 1, 1, 'inst-1');",
            )
            .await
            .unwrap();

        let work = NativeWorkRow {
            work_id: "work-12345678-1234-4234-8234-1234567890ab".to_string(),
            title: "Native task".to_string(),
            description: Some("Details".to_string()),
            status: NativeWorkStatus::InProgress,
            project_id: None,
            location_id: None,
            checkout_mode: None,
            created_at: 10,
            updated_at: 10,
        };
        db.insert_native_work(&work).await.unwrap();

        let native_binding = WorkSessionBindingRow {
            binding_id: "wb-11111111-1111-4111-8111-111111111111".to_string(),
            work_ref_kind: WorkRefKind::Native,
            work_ref_key: work.work_id.clone(),
            agent_id: "agent-1".to_string(),
            session_id: "agent-1:dev".to_string(),
            instance_id: "inst-1".to_string(),
            relation_state: WorkRelationState::Active,
            sort_order: Some(1),
            dispatch_meta: None,
            bound_at: 11,
            updated_at: 11,
        };
        let github_binding = WorkSessionBindingRow {
            binding_id: "wb-22222222-2222-4222-8222-222222222222".to_string(),
            work_ref_kind: WorkRefKind::GithubIssue,
            work_ref_key: "github.com/example/nession#2541".to_string(),
            agent_id: "agent-1".to_string(),
            session_id: "agent-1:dev".to_string(),
            instance_id: "inst-1".to_string(),
            relation_state: WorkRelationState::Queued,
            sort_order: Some(2),
            dispatch_meta: Some(WorkDispatchMeta {
                provider_id: "claude-code".to_string(),
                operation_request_id: "req_1".to_string(),
                dispatched_at: 12,
            }),
            bound_at: 12,
            updated_at: 12,
        };
        assert_eq!(
            db.insert_work_session_binding(&native_binding)
                .await
                .unwrap(),
            InsertWorkBindingOutcome::Inserted
        );
        assert_eq!(
            db.insert_work_session_binding(&github_binding)
                .await
                .unwrap(),
            InsertWorkBindingOutcome::Inserted
        );

        let deleted = db.delete_native_work(&work.work_id).await.unwrap();
        assert_eq!(deleted, Some(1));
        assert!(db.get_native_work(&work.work_id).await.unwrap().is_none());
        assert_eq!(db.delete_native_work(&work.work_id).await.unwrap(), None);

        // Session row is untouched.
        let session_count = db
            .connection()
            .query_one_raw(Statement::from_string(
                sea_orm::DatabaseBackend::Sqlite,
                "SELECT COUNT(*) AS cnt FROM sessions WHERE session_id = 'agent-1:dev'",
            ))
            .await
            .unwrap()
            .unwrap()
            .try_get::<i64>("", "cnt")
            .unwrap();
        assert_eq!(session_count, 1);

        // External GitHub binding is untouched.
        let remaining = db
            .list_work_session_bindings(&WorkBindingFilter::default())
            .await
            .unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].binding_id, github_binding.binding_id);
    }

    #[tokio::test]
    async fn mn_bindings_enforce_incarnation_uniqueness_and_survive_session_exit() {
        let db = Database::new(":memory:").await.unwrap();
        let make_binding = |id: &str,
                            key: &str,
                            instance_id: &str,
                            state: WorkRelationState,
                            order: Option<i32>| {
            WorkSessionBindingRow {
                binding_id: id.to_string(),
                work_ref_kind: WorkRefKind::GithubIssue,
                work_ref_key: key.to_string(),
                agent_id: "agent-1".to_string(),
                session_id: "agent-1:dev".to_string(),
                instance_id: instance_id.to_string(),
                relation_state: state,
                sort_order: order,
                dispatch_meta: None,
                bound_at: 20,
                updated_at: 20,
            }
        };

        let first = make_binding(
            "wb-00000000-0000-4000-8000-000000000001",
            "github.com/example/nession#2541",
            "inst-1",
            WorkRelationState::Queued,
            Some(2),
        );
        assert_eq!(
            db.insert_work_session_binding(&first).await.unwrap(),
            InsertWorkBindingOutcome::Inserted
        );
        // Same WorkRef + same incarnation -> Duplicate.
        let dup = make_binding(
            "wb-00000000-0000-4000-8000-000000000002",
            "github.com/example/nession#2541",
            "inst-1",
            WorkRelationState::Active,
            None,
        );
        assert_eq!(
            db.insert_work_session_binding(&dup).await.unwrap(),
            InsertWorkBindingOutcome::Duplicate
        );
        // Same session_id with NEW instance_id -> allowed!
        let recreated = make_binding(
            "wb-00000000-0000-4000-8000-000000000003",
            "github.com/example/nession#2541",
            "inst-2",
            WorkRelationState::Active,
            Some(1),
        );
        assert_eq!(
            db.insert_work_session_binding(&recreated).await.unwrap(),
            InsertWorkBindingOutcome::Inserted
        );

        let for_work = db
            .list_work_session_bindings(&WorkBindingFilter {
                work_ref_kind: Some(WorkRefKind::GithubIssue),
                work_ref_key: Some("github.com/example/nession#2541".to_string()),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(for_work.len(), 2);
        // Ordered by sort_order ASC (1 before 2).
        assert_eq!(for_work[0].instance_id, "inst-2");
        assert_eq!(for_work[1].instance_id, "inst-1");

        // Update relation_state + attach dispatch_meta.
        let meta = WorkDispatchMeta {
            provider_id: "claude-code".to_string(),
            operation_request_id: "req_dispatch_1".to_string(),
            dispatched_at: 30,
        };
        let updated = db
            .update_work_session_binding(
                &first.binding_id,
                WorkRelationState::Active,
                None,
                Some(&meta),
                30,
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(updated.relation_state, WorkRelationState::Active);
        assert_eq!(updated.dispatch_meta, Some(meta));
    }
}
