//! Durable Session Event subscriptions, consumer offsets/leases, and dedup
//! expiry watermark (#5581 SC-03, SC-04, SC-05).

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table(SessionEventStoreMeta::Table)
                    .add_column(
                        ColumnDef::new(SessionEventStoreMeta::DedupPrunedBeforeMs)
                            .big_integer()
                            .not_null()
                            .default(0),
                    )
                    .to_owned(),
            )
            .await?;

        manager
            .create_table(
                Table::create()
                    .table(EventSubscriptions::Table)
                    .col(
                        ColumnDef::new(EventSubscriptions::SubscriptionId)
                            .string()
                            .not_null()
                            .primary_key(),
                    )
                    .col(
                        ColumnDef::new(EventSubscriptions::OwnerPrincipalId)
                            .string()
                            .not_null(),
                    )
                    .col(ColumnDef::new(EventSubscriptions::Name).string().not_null())
                    .col(
                        ColumnDef::new(EventSubscriptions::FilterRevision)
                            .big_integer()
                            .not_null()
                            .default(1),
                    )
                    .col(
                        ColumnDef::new(EventSubscriptions::FilterJson)
                            .text()
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(EventSubscriptions::Enabled)
                            .boolean()
                            .not_null()
                            .default(true),
                    )
                    .col(
                        ColumnDef::new(EventSubscriptions::StartPositionJson)
                            .text()
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(EventSubscriptions::StoreEpoch)
                            .string()
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(EventSubscriptions::CreatedAtMs)
                            .big_integer()
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(EventSubscriptions::UpdatedAtMs)
                            .big_integer()
                            .not_null(),
                    )
                    .to_owned(),
            )
            .await?;

        manager
            .create_index(
                Index::create()
                    .name("idx_event_subscriptions_owner_enabled")
                    .table(EventSubscriptions::Table)
                    .col(EventSubscriptions::OwnerPrincipalId)
                    .col(EventSubscriptions::Enabled)
                    .to_owned(),
            )
            .await?;

        manager
            .create_table(
                Table::create()
                    .table(EventConsumerOffsets::Table)
                    .col(
                        ColumnDef::new(EventConsumerOffsets::SubscriptionId)
                            .string()
                            .not_null()
                            .primary_key(),
                    )
                    .col(
                        ColumnDef::new(EventConsumerOffsets::CommittedOffset)
                            .big_integer()
                            .not_null()
                            .default(0),
                    )
                    .col(
                        ColumnDef::new(EventConsumerOffsets::DeliveredOffset)
                            .big_integer()
                            .not_null()
                            .default(0),
                    )
                    .col(
                        ColumnDef::new(EventConsumerOffsets::LeaseGeneration)
                            .big_integer()
                            .not_null()
                            .default(0),
                    )
                    .col(
                        ColumnDef::new(EventConsumerOffsets::UpdatedAtMs)
                            .big_integer()
                            .not_null(),
                    )
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .drop_table(Table::drop().table(EventConsumerOffsets::Table).to_owned())
            .await?;
        manager
            .drop_table(Table::drop().table(EventSubscriptions::Table).to_owned())
            .await?;
        manager
            .alter_table(
                Table::alter()
                    .table(SessionEventStoreMeta::Table)
                    .drop_column(SessionEventStoreMeta::DedupPrunedBeforeMs)
                    .to_owned(),
            )
            .await
    }
}

#[derive(DeriveIden)]
enum SessionEventStoreMeta {
    Table,
    DedupPrunedBeforeMs,
}

#[derive(DeriveIden)]
enum EventSubscriptions {
    Table,
    SubscriptionId,
    OwnerPrincipalId,
    Name,
    FilterRevision,
    FilterJson,
    Enabled,
    StartPositionJson,
    StoreEpoch,
    CreatedAtMs,
    UpdatedAtMs,
}

#[derive(DeriveIden)]
enum EventConsumerOffsets {
    Table,
    SubscriptionId,
    CommittedOffset,
    DeliveredOffset,
    LeaseGeneration,
    UpdatedAtMs,
}
