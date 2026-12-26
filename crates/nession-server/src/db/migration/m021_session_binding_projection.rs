//! Additive Coding Agent binding & activity projection columns on
//! `session_execution_projections` (#5707).
//!
//! Stores the single authoritative per-instance Coding Agent binding state
//! (plus `last_verified_*` retained across invalidation within the same
//! Session incarnation) so batch Session/Project lists, SSE snapshots, Web, and
//! App share one source with zero N+1 provider scans.

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

const ADDED_COLUMNS: &[(&str, &str)] = &[
    ("binding_provider_id", "TEXT"),
    ("binding_state", "TEXT"),
    ("binding_conversation_id", "TEXT"),
    ("binding_storage_scope_id", "TEXT"),
    ("last_verified_conversation_id", "TEXT"),
    ("last_verified_storage_scope_id", "TEXT"),
    ("binding_runtime_instance_id", "TEXT"),
    ("binding_activity", "TEXT"),
    ("binding_waiting_reason", "TEXT"),
    ("binding_reason", "TEXT"),
    ("binding_control_mode", "TEXT"),
    ("binding_freshness", "TEXT"),
    ("binding_updated_at_ms", "INTEGER"),
];

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let db = manager.get_connection();
        for (column, sql_type) in ADDED_COLUMNS {
            let stmt = format!(
                "ALTER TABLE session_execution_projections ADD COLUMN {column} {sql_type} NULL"
            );
            db.execute_unprepared(&stmt).await?;
        }
        Ok(())
    }

    async fn down(&self, _manager: &SchemaManager) -> Result<(), DbErr> {
        // SQLite column drops require table rebuild; leave nullable columns intact on rollback.
        Ok(())
    }
}
