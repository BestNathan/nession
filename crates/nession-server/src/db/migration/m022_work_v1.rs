//! Migration m022 — Work V1 pure-reference tables (#2541).
//!
//! Stores ONLY:
//! - `native_works` (Nession-owned internal Works)
//! - `work_session_bindings` (M:N incarnation-pinned bindings across all sources)
//!
//! Zero external GitHub Issue business fields (title, body, state, labels,
//! author, URL) are ever persisted in Server DB. There is intentionally NO
//! foreign key `ON DELETE CASCADE` on `sessions` so exited/offline Sessions
//! retain their bindings truthfully.

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(
                Table::create()
                    .table(NativeWorks::Table)
                    .if_not_exists()
                    .col(
                        ColumnDef::new(NativeWorks::WorkId)
                            .string()
                            .not_null()
                            .primary_key(),
                    )
                    .col(ColumnDef::new(NativeWorks::Title).string().not_null())
                    .col(ColumnDef::new(NativeWorks::Description).text().null())
                    .col(
                        ColumnDef::new(NativeWorks::Status)
                            .string()
                            .not_null()
                            .default("open"),
                    )
                    .col(ColumnDef::new(NativeWorks::ProjectId).string().null())
                    .col(
                        ColumnDef::new(NativeWorks::CreatedAt)
                            .big_integer()
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(NativeWorks::UpdatedAt)
                            .big_integer()
                            .not_null(),
                    )
                    .to_owned(),
            )
            .await?;

        manager
            .create_table(
                Table::create()
                    .table(WorkSessionBindings::Table)
                    .if_not_exists()
                    .col(
                        ColumnDef::new(WorkSessionBindings::BindingId)
                            .string()
                            .not_null()
                            .primary_key(),
                    )
                    .col(
                        ColumnDef::new(WorkSessionBindings::WorkRefKind)
                            .string()
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(WorkSessionBindings::WorkRefKey)
                            .string()
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(WorkSessionBindings::AgentId)
                            .string()
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(WorkSessionBindings::SessionId)
                            .string()
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(WorkSessionBindings::InstanceId)
                            .string()
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(WorkSessionBindings::RelationState)
                            .string()
                            .not_null()
                            .default("active"),
                    )
                    .col(
                        ColumnDef::new(WorkSessionBindings::SortOrder)
                            .integer()
                            .null(),
                    )
                    .col(
                        ColumnDef::new(WorkSessionBindings::DispatchMetaJson)
                            .text()
                            .null(),
                    )
                    .col(
                        ColumnDef::new(WorkSessionBindings::BoundAt)
                            .big_integer()
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(WorkSessionBindings::UpdatedAt)
                            .big_integer()
                            .not_null(),
                    )
                    .to_owned(),
            )
            .await?;

        manager
            .create_index(
                Index::create()
                    .if_not_exists()
                    .name("idx_work_session_bindings_unique_incarnation")
                    .table(WorkSessionBindings::Table)
                    .unique()
                    .col(WorkSessionBindings::WorkRefKind)
                    .col(WorkSessionBindings::WorkRefKey)
                    .col(WorkSessionBindings::AgentId)
                    .col(WorkSessionBindings::SessionId)
                    .col(WorkSessionBindings::InstanceId)
                    .to_owned(),
            )
            .await?;

        manager
            .create_index(
                Index::create()
                    .if_not_exists()
                    .name("idx_work_session_bindings_work_ref")
                    .table(WorkSessionBindings::Table)
                    .col(WorkSessionBindings::WorkRefKind)
                    .col(WorkSessionBindings::WorkRefKey)
                    .to_owned(),
            )
            .await?;

        manager
            .create_index(
                Index::create()
                    .if_not_exists()
                    .name("idx_work_session_bindings_session_incarnation")
                    .table(WorkSessionBindings::Table)
                    .col(WorkSessionBindings::AgentId)
                    .col(WorkSessionBindings::SessionId)
                    .col(WorkSessionBindings::InstanceId)
                    .to_owned(),
            )
            .await?;

        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .drop_table(
                Table::drop()
                    .table(WorkSessionBindings::Table)
                    .if_exists()
                    .to_owned(),
            )
            .await?;
        manager
            .drop_table(
                Table::drop()
                    .table(NativeWorks::Table)
                    .if_exists()
                    .to_owned(),
            )
            .await?;
        Ok(())
    }
}

#[derive(Iden)]
pub enum NativeWorks {
    Table,
    WorkId,
    Title,
    Description,
    Status,
    ProjectId,
    CreatedAt,
    UpdatedAt,
}

#[derive(Iden)]
pub enum WorkSessionBindings {
    Table,
    BindingId,
    WorkRefKind,
    WorkRefKey,
    AgentId,
    SessionId,
    InstanceId,
    RelationState,
    SortOrder,
    DispatchMetaJson,
    BoundAt,
    UpdatedAt,
}
