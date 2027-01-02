//! Migration m028 — Per-Project opt-in Memory policy & shard catalog metadata (`#5894`).
//!
//! Stores strictly non-secret configuration and `catalog/shards.json` metadata.
//! Raw provider credentials, OAuth tokens, and bulk P0 transcripts are never
//! stored in Server SQLite.

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let conn = manager.get_connection();

        conn.execute_unprepared(
            "CREATE TABLE IF NOT EXISTS project_memory_policies (
                project_id TEXT NOT NULL PRIMARY KEY,
                enabled INTEGER NOT NULL DEFAULT 0,
                revision BIGINT NOT NULL DEFAULT 1,
                target_repo_url TEXT NULL,
                main_branch TEXT NOT NULL DEFAULT 'main',
                staging_branch TEXT NOT NULL DEFAULT 'staging',
                archive_branch TEXT NOT NULL DEFAULT 'archive',
                hot_window_days BIGINT NOT NULL DEFAULT 7,
                batch_interval_secs BIGINT NOT NULL DEFAULT 3600,
                strip_telemetry INTEGER NOT NULL DEFAULT 0,
                strip_encrypted_content INTEGER NOT NULL DEFAULT 0,
                shard_catalog_json TEXT NULL,
                created_at_ms BIGINT NOT NULL,
                updated_at_ms BIGINT NOT NULL
            )",
        )
        .await?;

        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .get_connection()
            .execute_unprepared("DROP TABLE IF EXISTS project_memory_policies")
            .await?;
        Ok(())
    }
}
