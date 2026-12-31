//! Migration m027 — Server-managed encrypted AGY multi-account library (#5835).
//!
//! Stores opaque native AGY OAuth token bundles encrypted with AES-256-GCM.
//! Raw token bytes, SHA-256 hashes, nonces, and ciphertexts never leave trusted
//! Server <-> Agent paths.

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let conn = manager.get_connection();

        conn.execute_unprepared(
            "CREATE TABLE IF NOT EXISTS agy_accounts (
                account_id TEXT NOT NULL PRIMARY KEY,
                alias TEXT NOT NULL,
                display_identity TEXT NULL,
                cli_version TEXT NULL,
                encrypted_bundle BLOB NOT NULL,
                bundle_nonce BLOB NOT NULL,
                bundle_generation BIGINT NOT NULL DEFAULT 1,
                bundle_sha256 TEXT NOT NULL,
                status TEXT NOT NULL DEFAULT 'active',
                created_at BIGINT NOT NULL,
                updated_at BIGINT NOT NULL
            )",
        )
        .await?;

        conn.execute_unprepared(
            "CREATE UNIQUE INDEX IF NOT EXISTS idx_agy_accounts_alias_nocase
             ON agy_accounts (LOWER(alias))",
        )
        .await?;

        conn.execute_unprepared(
            "CREATE INDEX IF NOT EXISTS idx_agy_accounts_status
             ON agy_accounts (status)",
        )
        .await?;

        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .get_connection()
            .execute_unprepared("DROP TABLE IF EXISTS agy_accounts")
            .await?;
        Ok(())
    }
}
