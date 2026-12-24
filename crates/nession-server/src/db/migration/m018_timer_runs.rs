//! Sanitized durable Timer Run projection table (#3809).
//!
//! Raw execution logs remain strictly local on the assigned Agent. This table
//! stores only bounded, secret-checked [`TimerRunRecord`] facts for history
//! views and lineage queries across reconnects.

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(
                Table::create()
                    .table(TimerRuns::Table)
                    .if_not_exists()
                    .col(
                        ColumnDef::new(TimerRuns::RunId)
                            .string()
                            .not_null()
                            .primary_key(),
                    )
                    .col(ColumnDef::new(TimerRuns::TimerId).string().not_null())
                    .col(ColumnDef::new(TimerRuns::AgentId).string().not_null())
                    .col(ColumnDef::new(TimerRuns::Epoch).big_integer().not_null())
                    .col(
                        ColumnDef::new(TimerRuns::DesiredRevision)
                            .big_integer()
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(TimerRuns::ConfigRevision)
                            .big_integer()
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(TimerRuns::PlannedSlotMs)
                            .big_integer()
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(TimerRuns::IdempotencyKey)
                            .string()
                            .not_null(),
                    )
                    .col(ColumnDef::new(TimerRuns::TriggerSource).string().not_null())
                    .col(ColumnDef::new(TimerRuns::ExecutorType).string().not_null())
                    .col(
                        ColumnDef::new(TimerRuns::ExecutorVersion)
                            .integer()
                            .not_null(),
                    )
                    .col(ColumnDef::new(TimerRuns::Status).string().not_null())
                    .col(ColumnDef::new(TimerRuns::Attempt).integer().not_null())
                    .col(
                        ColumnDef::new(TimerRuns::CreatedAtMs)
                            .big_integer()
                            .not_null(),
                    )
                    .col(ColumnDef::new(TimerRuns::StartedAtMs).big_integer().null())
                    .col(ColumnDef::new(TimerRuns::FinishedAtMs).big_integer().null())
                    .col(ColumnDef::new(TimerRuns::SubmissionReceipt).string().null())
                    .col(ColumnDef::new(TimerRuns::ResultRef).text().null())
                    .col(ColumnDef::new(TimerRuns::ResultSummary).text().null())
                    .col(ColumnDef::new(TimerRuns::ErrorReason).text().null())
                    .col(
                        ColumnDef::new(TimerRuns::PossibleExternalSideEffect)
                            .boolean()
                            .not_null()
                            .default(false),
                    )
                    .col(
                        ColumnDef::new(TimerRuns::ExactlyOnceGuaranteed)
                            .boolean()
                            .not_null()
                            .default(false),
                    )
                    .col(
                        ColumnDef::new(TimerRuns::LocalLogRetained)
                            .boolean()
                            .not_null()
                            .default(false),
                    )
                    .col(ColumnDef::new(TimerRuns::NextDueAtMs).big_integer().null())
                    .col(
                        ColumnDef::new(TimerRuns::UpdatedAtMs)
                            .big_integer()
                            .not_null(),
                    )
                    .to_owned(),
            )
            .await?;

        manager
            .create_index(
                Index::create()
                    .name("idx_timer_runs_idempotency")
                    .table(TimerRuns::Table)
                    .col(TimerRuns::IdempotencyKey)
                    .unique()
                    .to_owned(),
            )
            .await?;

        manager
            .create_index(
                Index::create()
                    .name("idx_timer_runs_timer_created")
                    .table(TimerRuns::Table)
                    .col(TimerRuns::TimerId)
                    .col(TimerRuns::CreatedAtMs)
                    .to_owned(),
            )
            .await?;

        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .drop_table(Table::drop().table(TimerRuns::Table).to_owned())
            .await?;
        Ok(())
    }
}

#[derive(DeriveIden)]
enum TimerRuns {
    Table,
    RunId,
    TimerId,
    AgentId,
    Epoch,
    DesiredRevision,
    ConfigRevision,
    PlannedSlotMs,
    IdempotencyKey,
    TriggerSource,
    ExecutorType,
    ExecutorVersion,
    Status,
    Attempt,
    CreatedAtMs,
    StartedAtMs,
    FinishedAtMs,
    SubmissionReceipt,
    ResultRef,
    ResultSummary,
    ErrorReason,
    PossibleExternalSideEffect,
    ExactlyOnceGuaranteed,
    LocalLogRetained,
    NextDueAtMs,
    UpdatedAtMs,
}
