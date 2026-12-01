//! Migration m012 — scoped Session identity on the recovery row (#4601).
//!
//! The `sessions` table is the Server's restart-recovery/list cache for
//! Agent-reported Sessions. Two additive nullable columns let the projection
//! carry the verified tmux server instance and the native tmux session id
//! without changing the existing `session_id` primary key. Legacy rows (and
//! primary-only inventory from an older Agent) keep both columns `NULL`; no
//! backfill is attempted because a server instance id is only meaningful with
//! the verified live process evidence that produced it.

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        for column in [Sessions::ServerInstanceId, Sessions::NativeSessionId] {
            manager
                .alter_table(
                    Table::alter()
                        .table(Sessions::Table)
                        .add_column(ColumnDef::new(column).string().null())
                        .to_owned(),
                )
                .await?;
        }
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        for column in [Sessions::ServerInstanceId, Sessions::NativeSessionId] {
            manager
                .alter_table(
                    Table::alter()
                        .table(Sessions::Table)
                        .drop_column(column)
                        .to_owned(),
                )
                .await?;
        }
        Ok(())
    }
}

#[derive(DeriveIden)]
enum Sessions {
    Table,
    ServerInstanceId,
    NativeSessionId,
}
