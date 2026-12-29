//! Worker V1 SQLite schema (#5770): reusable `workers` definitions and
//! durable `worker_session_provenance` (no FK cascades; `work_session_bindings`
//! and `native_works` are owned by `m022_work_v1` from `#2541`).

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(
                Table::create()
                    .table(Workers::Table)
                    .if_not_exists()
                    .col(
                        ColumnDef::new(Workers::WorkerId)
                            .string()
                            .not_null()
                            .primary_key(),
                    )
                    .col(ColumnDef::new(Workers::Name).string().not_null())
                    .col(
                        ColumnDef::new(Workers::Description)
                            .text()
                            .not_null()
                            .default(""),
                    )
                    .col(ColumnDef::new(Workers::Revision).big_integer().not_null())
                    .col(ColumnDef::new(Workers::TargetKind).string().not_null())
                    .col(ColumnDef::new(Workers::ProjectId).string().null())
                    .col(ColumnDef::new(Workers::AgentId).string().null())
                    .col(ColumnDef::new(Workers::TargetJson).text().not_null())
                    .col(ColumnDef::new(Workers::EnvSelectionJson).text().not_null())
                    .col(ColumnDef::new(Workers::SandboxProfile).string().null())
                    .col(ColumnDef::new(Workers::PermissionScope).string().not_null())
                    .col(ColumnDef::new(Workers::ProviderId).string().not_null())
                    .col(ColumnDef::new(Workers::LaunchMode).string().not_null())
                    .col(ColumnDef::new(Workers::BasePrompt).text().not_null())
                    .col(ColumnDef::new(Workers::CleanupPolicy).string().not_null())
                    .col(
                        ColumnDef::new(Workers::DefaultTimeoutSeconds)
                            .big_integer()
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(Workers::CreatedAtMs)
                            .big_integer()
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(Workers::UpdatedAtMs)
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
                    .name("idx_workers_project_id")
                    .table(Workers::Table)
                    .col(Workers::ProjectId)
                    .to_owned(),
            )
            .await?;

        manager
            .create_index(
                Index::create()
                    .if_not_exists()
                    .name("idx_workers_agent_id")
                    .table(Workers::Table)
                    .col(Workers::AgentId)
                    .to_owned(),
            )
            .await?;

        // Deliberately NO foreign key cascade on `workers`: deleting a Worker
        // preserves existing Sessions and their durable launch provenance.
        manager
            .create_table(
                Table::create()
                    .table(WorkerSessionProvenance::Table)
                    .if_not_exists()
                    .col(
                        ColumnDef::new(WorkerSessionProvenance::SessionId)
                            .string()
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(WorkerSessionProvenance::InstanceId)
                            .string()
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(WorkerSessionProvenance::Origin)
                            .string()
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(WorkerSessionProvenance::WorkerId)
                            .string()
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(WorkerSessionProvenance::WorkerRevision)
                            .big_integer()
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(WorkerSessionProvenance::WorkRefKind)
                            .string()
                            .null(),
                    )
                    .col(
                        ColumnDef::new(WorkerSessionProvenance::WorkRefKey)
                            .string()
                            .null(),
                    )
                    .col(
                        ColumnDef::new(WorkerSessionProvenance::CreatedAtMs)
                            .big_integer()
                            .not_null(),
                    )
                    .primary_key(
                        Index::create()
                            .col(WorkerSessionProvenance::SessionId)
                            .col(WorkerSessionProvenance::InstanceId),
                    )
                    .to_owned(),
            )
            .await?;

        manager
            .create_index(
                Index::create()
                    .if_not_exists()
                    .name("idx_worker_session_provenance_session")
                    .table(WorkerSessionProvenance::Table)
                    .col(WorkerSessionProvenance::SessionId)
                    .to_owned(),
            )
            .await?;

        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .drop_table(
                Table::drop()
                    .table(WorkerSessionProvenance::Table)
                    .if_exists()
                    .to_owned(),
            )
            .await?;
        manager
            .drop_table(Table::drop().table(Workers::Table).if_exists().to_owned())
            .await?;
        Ok(())
    }
}

#[derive(DeriveIden)]
enum Workers {
    Table,
    WorkerId,
    Name,
    Description,
    Revision,
    TargetKind,
    ProjectId,
    AgentId,
    TargetJson,
    EnvSelectionJson,
    SandboxProfile,
    PermissionScope,
    ProviderId,
    LaunchMode,
    BasePrompt,
    CleanupPolicy,
    DefaultTimeoutSeconds,
    CreatedAtMs,
    UpdatedAtMs,
}

#[derive(DeriveIden)]
enum WorkerSessionProvenance {
    Table,
    SessionId,
    InstanceId,
    Origin,
    WorkerId,
    WorkerRevision,
    WorkRefKind,
    WorkRefKey,
    CreatedAtMs,
}
