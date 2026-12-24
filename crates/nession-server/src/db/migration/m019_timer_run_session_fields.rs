//! Nullable session/lifecycle lineage columns for `timer_runs` (#5675).
//!
//! Backward-compatible additive migration: preserves all existing #3809 rows
//! while storing exact Session identity, `#5581` event cursor, independent
//! business outcome, managed cleanup status, `keep_session` flag, and
//! human-blocking attention reason.

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let cols: &[(&str, &str)] = &[
            ("session_name", "TEXT"),
            ("session_instance_id", "TEXT"),
            ("provider_id", "TEXT"),
            ("conversation_id", "TEXT"),
            ("native_turn_ref", "TEXT"),
            ("event_cursor", "TEXT"),
            ("business_outcome", "TEXT"),
            ("cleanup_status", "TEXT"),
            ("keep_session", "BOOLEAN"),
            ("attention_reason", "TEXT"),
        ];
        for (name, sql_type) in cols {
            manager
                .get_connection()
                .execute_unprepared(&format!(
                    "ALTER TABLE timer_runs ADD COLUMN {name} {sql_type} NULL"
                ))
                .await?;
        }
        Ok(())
    }

    async fn down(&self, _manager: &SchemaManager) -> Result<(), DbErr> {
        // SQLite additive nullable columns are left in place on rollback.
        Ok(())
    }
}
