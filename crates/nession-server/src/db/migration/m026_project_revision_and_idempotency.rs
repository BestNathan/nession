//! Migration m026 — monotonic `projects.revision` column for optimistic
//! concurrency (CAS) and bounded `project_idempotency_keys` ledger for
//! idempotent Project and Project Location creation (#5820).

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let conn = manager.get_connection();

        conn.execute_unprepared(
            "ALTER TABLE projects ADD COLUMN revision BIGINT NOT NULL DEFAULT 1",
        )
        .await?;

        conn.execute_unprepared(
            "CREATE TABLE IF NOT EXISTS project_idempotency_keys (
                scope TEXT NOT NULL,
                operation TEXT NOT NULL,
                request_id TEXT NOT NULL,
                payload_hash TEXT NOT NULL,
                response_json TEXT NOT NULL,
                created_at BIGINT NOT NULL,
                PRIMARY KEY (scope, operation, request_id)
            )",
        )
        .await?;

        conn.execute_unprepared(
            "CREATE INDEX IF NOT EXISTS idx_project_idempotency_keys_created_at
             ON project_idempotency_keys (created_at)",
        )
        .await?;

        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let conn = manager.get_connection();
        conn.execute_unprepared("DROP TABLE IF EXISTS project_idempotency_keys")
            .await?;
        Ok(())
    }
}
