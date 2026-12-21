//! Reserve each scoped create before dispatch. Only the intent fingerprint and
//! the typed response are retained. Environment snapshots never enter this table.
use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(
                Table::create()
                    .table(SessionCreateAttempts::Table)
                    .col(
                        ColumnDef::new(SessionCreateAttempts::PendingSessionId)
                            .string()
                            .unique_key()
                            .null(),
                    )
                    .col(
                        ColumnDef::new(SessionCreateAttempts::AttemptId)
                            .string()
                            .primary_key()
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(SessionCreateAttempts::IntentHash)
                            .string()
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(SessionCreateAttempts::AgentId)
                            .string()
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(SessionCreateAttempts::CommandId)
                            .string()
                            .unique_key()
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(SessionCreateAttempts::AgentReceipt)
                            .text()
                            .null(),
                    )
                    .col(
                        ColumnDef::new(SessionCreateAttempts::EffectiveHash)
                            .string()
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(SessionCreateAttempts::BindingBaseline)
                            .text()
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(SessionCreateAttempts::BindingsCommitted)
                            .boolean()
                            .not_null(),
                    )
                    .col(ColumnDef::new(SessionCreateAttempts::Outcome).text().null())
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .drop_table(Table::drop().table(SessionCreateAttempts::Table).to_owned())
            .await
    }
}

#[derive(DeriveIden)]
enum SessionCreateAttempts {
    Table,
    AttemptId,
    IntentHash,
    PendingSessionId,
    AgentId,
    CommandId,
    BindingBaseline,
    BindingsCommitted,
    EffectiveHash,
    AgentReceipt,
    Outcome,
}
