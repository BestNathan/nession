//! Additive schema for Timer multi-execution (`worker_execution` &
//! `session_submit_execution`), non-secret materialized Worker projections on
//! `timer_assignments`, lineage columns on `timer_runs`, and immutable
//! `worker_revisions` snapshots for `pinned` Workers (#5771).

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let conn = manager.get_connection();

        let assignment_cols: &[(&str, &str)] = &[
            ("materialized_worker_id", "TEXT"),
            ("materialized_worker_revision", "BIGINT"),
            ("materialized_working_dir", "TEXT"),
            ("materialized_provider_id", "TEXT"),
            ("materialized_launch_mode", "TEXT"),
            ("materialized_cleanup_policy", "TEXT"),
            ("materialized_env_files_json", "TEXT"),
        ];
        for (name, sql_type) in assignment_cols {
            conn.execute_unprepared(&format!(
                "ALTER TABLE timer_assignments ADD COLUMN {name} {sql_type} NULL"
            ))
            .await?;
        }

        let run_cols: &[(&str, &str)] = &[
            ("worker_id", "TEXT"),
            ("worker_revision", "BIGINT"),
            ("runtime_instance_id", "TEXT"),
            ("work_ref", "TEXT"),
        ];
        for (name, sql_type) in run_cols {
            conn.execute_unprepared(&format!(
                "ALTER TABLE timer_runs ADD COLUMN {name} {sql_type} NULL"
            ))
            .await?;
        }

        // Deliberately NO foreign key cascade on `workers`: deleting a Worker
        // preserves historical revision snapshots referenced by `pinned` Timers.
        conn.execute_unprepared(
            "CREATE TABLE IF NOT EXISTS worker_revisions (
                worker_id TEXT NOT NULL,
                revision BIGINT NOT NULL,
                definition_json TEXT NOT NULL,
                created_at_ms BIGINT NOT NULL,
                PRIMARY KEY (worker_id, revision)
            )",
        )
        .await?;

        Ok(())
    }

    async fn down(&self, _manager: &SchemaManager) -> Result<(), DbErr> {
        // SQLite additive nullable columns and snapshot table are preserved on rollback.
        Ok(())
    }
}
