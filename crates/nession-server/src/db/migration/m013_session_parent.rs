//! Migration m013 — carry the declared Session parent in the recovery cache
//! (#4729).
//!
//! The Agent owns the association, stored on the child incarnation's tmux
//! Session. This table is the Server's restart-recovery and listing cache, so
//! it mirrors the pair rather than becoming a second relationship store: no
//! reverse index, no cascade, no backfill. Legacy rows stay `NULL`, which the
//! Server renders as "no association reported", never as an inferred link.
//!
//! Both columns are nullable and additively written; rolling back drops only
//! the cached copy and leaves every live Agent-owned association intact.

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table(Sessions::Table)
                    .add_column(ColumnDef::new(Sessions::ParentSessionId).string().null())
                    .to_owned(),
            )
            .await?;
        manager
            .alter_table(
                Table::alter()
                    .table(Sessions::Table)
                    .add_column(
                        ColumnDef::new(Sessions::ParentSessionInstanceId)
                            .string()
                            .null(),
                    )
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table(Sessions::Table)
                    .drop_column(Sessions::ParentSessionId)
                    .to_owned(),
            )
            .await?;
        manager
            .alter_table(
                Table::alter()
                    .table(Sessions::Table)
                    .drop_column(Sessions::ParentSessionInstanceId)
                    .to_owned(),
            )
            .await
    }
}

#[derive(DeriveIden)]
enum Sessions {
    Table,
    ParentSessionId,
    ParentSessionInstanceId,
}
