//! SQLite persistence for per-Project opt-in Memory policies and shard catalog
//! metadata (`#5894`). Zero raw credentials or bulk transcripts are persisted here.

use anyhow::{Context, Result};
use nession_protocol::contracts::memory::v1::{
    ServerMemoryProjectPolicy, ServerMemoryShardCatalogDto,
};
use sea_orm::{
    ConnectionTrait, DatabaseBackend, QueryResult, SqliteTransactionMode, Statement,
    TransactionOptions, TransactionTrait, Value as DbValue,
};

use super::Database;

/// Persisted policy paired with its optional shard catalog metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredProjectMemoryPolicy {
    pub policy: ServerMemoryProjectPolicy,
    pub shard_catalog: Option<ServerMemoryShardCatalogDto>,
}

/// Outcome of an atomic CAS upsert into `project_memory_policies`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemoryPolicyUpsertOutcome {
    Applied(Box<StoredProjectMemoryPolicy>),
    Conflict { current_revision: u64 },
}

fn row_to_stored(row: &QueryResult) -> Result<StoredProjectMemoryPolicy> {
    let project_id: String = row.try_get("", "project_id")?;
    let enabled: i64 = row.try_get("", "enabled")?;
    let revision: i64 = row.try_get("", "revision")?;
    let target_repo_url: Option<String> = row.try_get("", "target_repo_url")?;
    let main_branch: String = row.try_get("", "main_branch")?;
    let staging_branch: String = row.try_get("", "staging_branch")?;
    let archive_branch: String = row.try_get("", "archive_branch")?;
    let hot_window_days: i64 = row.try_get("", "hot_window_days")?;
    let batch_interval_secs: i64 = row.try_get("", "batch_interval_secs")?;
    let strip_telemetry: i64 = row.try_get("", "strip_telemetry")?;
    let strip_encrypted_content: i64 = row.try_get("", "strip_encrypted_content")?;
    let shard_catalog_json: Option<String> = row.try_get("", "shard_catalog_json")?;
    let created_at_ms: i64 = row.try_get("", "created_at_ms")?;
    let updated_at_ms: i64 = row.try_get("", "updated_at_ms")?;

    let shard_catalog = match shard_catalog_json {
        Some(raw) if !raw.trim().is_empty() => Some(
            serde_json::from_str::<ServerMemoryShardCatalogDto>(&raw)
                .context("invalid shard_catalog_json in project_memory_policies row")?,
        ),
        _ => None,
    };

    Ok(StoredProjectMemoryPolicy {
        policy: ServerMemoryProjectPolicy {
            project_id,
            enabled: enabled != 0,
            revision: u64::try_from(revision).unwrap_or(1),
            target_repo_url,
            main_branch,
            staging_branch,
            archive_branch,
            hot_window_days,
            batch_interval_secs: u64::try_from(batch_interval_secs).unwrap_or(3600),
            strip_telemetry: strip_telemetry != 0,
            strip_encrypted_content: strip_encrypted_content != 0,
            created_at_ms,
            updated_at_ms,
        },
        shard_catalog,
    })
}

impl Database {
    /// Load one Project's persisted Memory policy, or `None` if never configured.
    pub async fn get_project_memory_policy(
        &self,
        project_id: &str,
    ) -> Result<Option<StoredProjectMemoryPolicy>> {
        let stmt = Statement::from_sql_and_values(
            DatabaseBackend::Sqlite,
            "SELECT project_id, enabled, revision, target_repo_url, main_branch, staging_branch,
                    archive_branch, hot_window_days, batch_interval_secs, strip_telemetry,
                    strip_encrypted_content, shard_catalog_json, created_at_ms, updated_at_ms
             FROM project_memory_policies
             WHERE project_id = ?",
            [DbValue::from(project_id.to_string())],
        );
        let row = self.conn.query_one_raw(stmt).await?;
        row.as_ref().map(row_to_stored).transpose()
    }

    /// List every persisted Project Memory policy ordered by `project_id`.
    pub async fn list_project_memory_policies(&self) -> Result<Vec<StoredProjectMemoryPolicy>> {
        let stmt = Statement::from_string(
            DatabaseBackend::Sqlite,
            "SELECT project_id, enabled, revision, target_repo_url, main_branch, staging_branch,
                    archive_branch, hot_window_days, batch_interval_secs, strip_telemetry,
                    strip_encrypted_content, shard_catalog_json, created_at_ms, updated_at_ms
             FROM project_memory_policies
             ORDER BY project_id ASC",
        );
        let rows = self.conn.query_all_raw(stmt).await?;
        rows.iter().map(row_to_stored).collect()
    }

    /// Atomically insert or update a Project's Memory policy inside an
    /// `IMMEDIATE` transaction with optional CAS revision enforcement.
    pub async fn upsert_project_memory_policy(
        &self,
        expected_revision: Option<u64>,
        policy: &ServerMemoryProjectPolicy,
        shard_catalog: Option<&ServerMemoryShardCatalogDto>,
    ) -> Result<MemoryPolicyUpsertOutcome> {
        let opts = TransactionOptions {
            isolation_level: None,
            access_mode: None,
            sqlite_transaction_mode: Some(SqliteTransactionMode::Immediate),
        };
        let txn = self.conn.begin_with_options(opts).await?;

        let existing_stmt = Statement::from_sql_and_values(
            DatabaseBackend::Sqlite,
            "SELECT project_id, enabled, revision, target_repo_url, main_branch, staging_branch,
                    archive_branch, hot_window_days, batch_interval_secs, strip_telemetry,
                    strip_encrypted_content, shard_catalog_json, created_at_ms, updated_at_ms
             FROM project_memory_policies
             WHERE project_id = ?",
            [DbValue::from(policy.project_id.clone())],
        );
        let existing = txn
            .query_one_raw(existing_stmt)
            .await?
            .as_ref()
            .map(row_to_stored)
            .transpose()?;

        let current_revision = existing.as_ref().map_or(0, |s| s.policy.revision);
        if let Some(expected) = expected_revision {
            if expected != current_revision {
                txn.rollback().await?;
                return Ok(MemoryPolicyUpsertOutcome::Conflict { current_revision });
            }
        }

        let next_revision = current_revision.saturating_add(1);
        let created_at_ms = existing
            .as_ref()
            .map_or(policy.updated_at_ms, |s| s.policy.created_at_ms);

        let shard_catalog_json = shard_catalog
            .map(serde_json::to_string)
            .transpose()
            .context("serialize shard_catalog_json")?;

        let stored = StoredProjectMemoryPolicy {
            policy: ServerMemoryProjectPolicy {
                project_id: policy.project_id.clone(),
                enabled: policy.enabled,
                revision: next_revision,
                target_repo_url: policy.target_repo_url.clone(),
                main_branch: policy.main_branch.clone(),
                staging_branch: policy.staging_branch.clone(),
                archive_branch: policy.archive_branch.clone(),
                hot_window_days: policy.hot_window_days,
                batch_interval_secs: policy.batch_interval_secs,
                strip_telemetry: policy.strip_telemetry,
                strip_encrypted_content: policy.strip_encrypted_content,
                created_at_ms,
                updated_at_ms: policy.updated_at_ms,
            },
            shard_catalog: shard_catalog.cloned(),
        };

        let write_stmt = if existing.is_none() {
            Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "INSERT INTO project_memory_policies (
                    project_id, enabled, revision, target_repo_url, main_branch, staging_branch,
                    archive_branch, hot_window_days, batch_interval_secs, strip_telemetry,
                    strip_encrypted_content, shard_catalog_json, created_at_ms, updated_at_ms
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                [
                    DbValue::from(stored.policy.project_id.clone()),
                    DbValue::from(i64::from(stored.policy.enabled)),
                    DbValue::from(i64::try_from(stored.policy.revision).unwrap_or(1)),
                    DbValue::from(stored.policy.target_repo_url.clone()),
                    DbValue::from(stored.policy.main_branch.clone()),
                    DbValue::from(stored.policy.staging_branch.clone()),
                    DbValue::from(stored.policy.archive_branch.clone()),
                    DbValue::from(stored.policy.hot_window_days),
                    DbValue::from(i64::try_from(stored.policy.batch_interval_secs).unwrap_or(3600)),
                    DbValue::from(i64::from(stored.policy.strip_telemetry)),
                    DbValue::from(i64::from(stored.policy.strip_encrypted_content)),
                    DbValue::from(shard_catalog_json),
                    DbValue::from(stored.policy.created_at_ms),
                    DbValue::from(stored.policy.updated_at_ms),
                ],
            )
        } else {
            Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "UPDATE project_memory_policies
                 SET enabled = ?,
                     revision = ?,
                     target_repo_url = ?,
                     main_branch = ?,
                     staging_branch = ?,
                     archive_branch = ?,
                     hot_window_days = ?,
                     batch_interval_secs = ?,
                     strip_telemetry = ?,
                     strip_encrypted_content = ?,
                     shard_catalog_json = ?,
                     updated_at_ms = ?
                 WHERE project_id = ?",
                [
                    DbValue::from(i64::from(stored.policy.enabled)),
                    DbValue::from(i64::try_from(stored.policy.revision).unwrap_or(1)),
                    DbValue::from(stored.policy.target_repo_url.clone()),
                    DbValue::from(stored.policy.main_branch.clone()),
                    DbValue::from(stored.policy.staging_branch.clone()),
                    DbValue::from(stored.policy.archive_branch.clone()),
                    DbValue::from(stored.policy.hot_window_days),
                    DbValue::from(i64::try_from(stored.policy.batch_interval_secs).unwrap_or(3600)),
                    DbValue::from(i64::from(stored.policy.strip_telemetry)),
                    DbValue::from(i64::from(stored.policy.strip_encrypted_content)),
                    DbValue::from(shard_catalog_json),
                    DbValue::from(stored.policy.updated_at_ms),
                    DbValue::from(stored.policy.project_id.clone()),
                ],
            )
        };

        txn.execute_raw(write_stmt).await?;
        txn.commit().await?;
        Ok(MemoryPolicyUpsertOutcome::Applied(Box::new(stored)))
    }
}
