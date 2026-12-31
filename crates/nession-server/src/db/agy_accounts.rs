//! SQLite persistence for Server-managed encrypted AGY accounts (#5835).
//!
//! Secret fields (`encrypted_bundle`, `bundle_nonce`, `bundle_sha256`) are
//! strictly redacted in `Debug` output and never exposed to Web/App/MCP callers.

use std::fmt;

use anyhow::{anyhow, Context, Result};
use nession_protocol::contracts::agy_account::v1::ServerAgyAccountStatus;
use sea_orm::{ConnectionTrait, DatabaseBackend, QueryResult, Statement, Value as DbValue};

use super::Database;

/// Persisted row in `agy_accounts` with redacted `Debug` output.
#[derive(Clone, PartialEq, Eq)]
pub struct AgyAccountRow {
    pub account_id: String,
    pub alias: String,
    pub display_identity: Option<String>,
    pub cli_version: Option<String>,
    pub encrypted_bundle: Vec<u8>,
    pub bundle_nonce: Vec<u8>,
    pub bundle_generation: u64,
    pub bundle_sha256: String,
    pub status: ServerAgyAccountStatus,
    pub created_at: i64,
    pub updated_at: i64,
}

impl fmt::Debug for AgyAccountRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AgyAccountRow")
            .field("account_id", &self.account_id)
            .field("alias", &self.alias)
            .field("display_identity", &self.display_identity)
            .field("cli_version", &self.cli_version)
            .field("encrypted_bundle", &"[REDACTED]")
            .field("bundle_nonce", &"[REDACTED]")
            .field("bundle_generation", &self.bundle_generation)
            .field("bundle_sha256", &"[REDACTED]")
            .field("status", &self.status)
            .field("created_at", &self.created_at)
            .field("updated_at", &self.updated_at)
            .finish()
    }
}

/// Error returned when inserting or renaming violates case-insensitive alias uniqueness.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgyAliasConflictError;

impl fmt::Display for AgyAliasConflictError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("agy_account_alias_conflict")
    }
}

impl std::error::Error for AgyAliasConflictError {}

fn is_unique_constraint_err(err: &sea_orm::DbErr) -> bool {
    let msg = err.to_string().to_ascii_lowercase();
    msg.contains("unique constraint") || msg.contains("idx_agy_accounts_alias_nocase")
}

fn row_to_agy_account(row: &QueryResult) -> Result<AgyAccountRow> {
    let status_raw: String = row.try_get("", "status")?;
    let status = ServerAgyAccountStatus::parse(&status_raw)
        .ok_or_else(|| anyhow!("unknown agy_accounts status '{status_raw}'"))?;
    let gen_i64: i64 = row.try_get("", "bundle_generation")?;
    let bundle_generation = u64::try_from(gen_i64)
        .map_err(|_| anyhow!("negative bundle_generation in agy_accounts"))?;
    Ok(AgyAccountRow {
        account_id: row.try_get("", "account_id")?,
        alias: row.try_get("", "alias")?,
        display_identity: row.try_get("", "display_identity")?,
        cli_version: row.try_get("", "cli_version")?,
        encrypted_bundle: row.try_get("", "encrypted_bundle")?,
        bundle_nonce: row.try_get("", "bundle_nonce")?,
        bundle_generation,
        bundle_sha256: row.try_get("", "bundle_sha256")?,
        status,
        created_at: row.try_get("", "created_at")?,
        updated_at: row.try_get("", "updated_at")?,
    })
}

impl Database {
    pub async fn insert_agy_account(&self, row: &AgyAccountRow) -> Result<()> {
        let gen_i64 =
            i64::try_from(row.bundle_generation).context("bundle_generation exceeds i64::MAX")?;
        let res = self
            .conn
            .execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "INSERT INTO agy_accounts (
                    account_id, alias, display_identity, cli_version,
                    encrypted_bundle, bundle_nonce, bundle_generation, bundle_sha256,
                    status, created_at, updated_at
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                vec![
                    DbValue::from(row.account_id.clone()),
                    DbValue::from(row.alias.clone()),
                    DbValue::from(row.display_identity.clone()),
                    DbValue::from(row.cli_version.clone()),
                    DbValue::from(row.encrypted_bundle.clone()),
                    DbValue::from(row.bundle_nonce.clone()),
                    DbValue::from(gen_i64),
                    DbValue::from(row.bundle_sha256.clone()),
                    DbValue::from(row.status.as_str().to_string()),
                    DbValue::from(row.created_at),
                    DbValue::from(row.updated_at),
                ],
            ))
            .await;
        match res {
            Ok(_) => Ok(()),
            Err(err) if is_unique_constraint_err(&err) => Err(AgyAliasConflictError.into()),
            Err(err) => Err(err).context("insert agy_account"),
        }
    }

    pub async fn get_agy_account_by_id(&self, account_id: &str) -> Result<Option<AgyAccountRow>> {
        let row = self
            .conn
            .query_one_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "SELECT account_id, alias, display_identity, cli_version,
                        encrypted_bundle, bundle_nonce, bundle_generation, bundle_sha256,
                        status, created_at, updated_at
                 FROM agy_accounts
                 WHERE account_id = ?",
                vec![DbValue::from(account_id.to_string())],
            ))
            .await
            .context("query agy_account by id")?;
        row.as_ref().map(row_to_agy_account).transpose()
    }

    pub async fn get_agy_account_by_alias(&self, alias: &str) -> Result<Option<AgyAccountRow>> {
        let row = self
            .conn
            .query_one_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "SELECT account_id, alias, display_identity, cli_version,
                        encrypted_bundle, bundle_nonce, bundle_generation, bundle_sha256,
                        status, created_at, updated_at
                 FROM agy_accounts
                 WHERE LOWER(alias) = LOWER(?)",
                vec![DbValue::from(alias.to_string())],
            ))
            .await
            .context("query agy_account by alias")?;
        row.as_ref().map(row_to_agy_account).transpose()
    }

    pub async fn list_agy_accounts(&self) -> Result<Vec<AgyAccountRow>> {
        let rows = self
            .conn
            .query_all_raw(Statement::from_string(
                DatabaseBackend::Sqlite,
                "SELECT account_id, alias, display_identity, cli_version,
                        encrypted_bundle, bundle_nonce, bundle_generation, bundle_sha256,
                        status, created_at, updated_at
                 FROM agy_accounts
                 ORDER BY LOWER(alias) ASC",
            ))
            .await
            .context("list agy_accounts")?;
        rows.iter().map(row_to_agy_account).collect()
    }

    /// Replace an account's encrypted bundle, setting its exact new generation
    /// (must equal `current + 1`, matching AES-256-GCM AAD) and marking it `active`.
    #[allow(clippy::too_many_arguments)]
    pub async fn update_agy_account_bundle(
        &self,
        account_id: &str,
        expected_generation: u64,
        new_generation: u64,
        display_identity: Option<&str>,
        cli_version: Option<&str>,
        encrypted_bundle: &[u8],
        bundle_nonce: &[u8],
        bundle_sha256: &str,
        updated_at: i64,
    ) -> Result<Option<AgyAccountRow>> {
        let expected_i64 =
            i64::try_from(expected_generation).context("expected_generation exceeds i64::MAX")?;
        let new_i64 = i64::try_from(new_generation).context("new_generation exceeds i64::MAX")?;
        let res = self
            .conn
            .execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "UPDATE agy_accounts
                 SET display_identity = COALESCE(?, display_identity),
                     cli_version = COALESCE(?, cli_version),
                     encrypted_bundle = ?,
                     bundle_nonce = ?,
                     bundle_generation = ?,
                     bundle_sha256 = ?,
                     status = 'active',
                     updated_at = ?
                 WHERE account_id = ? AND bundle_generation = ?",
                vec![
                    DbValue::from(display_identity.map(str::to_string)),
                    DbValue::from(cli_version.map(str::to_string)),
                    DbValue::from(encrypted_bundle.to_vec()),
                    DbValue::from(bundle_nonce.to_vec()),
                    DbValue::from(new_i64),
                    DbValue::from(bundle_sha256.to_string()),
                    DbValue::from(updated_at),
                    DbValue::from(account_id.to_string()),
                    DbValue::from(expected_i64),
                ],
            ))
            .await
            .context("update agy_account bundle")?;
        if res.rows_affected() == 0 {
            return Ok(None);
        }
        self.get_agy_account_by_id(account_id).await
    }

    pub async fn update_agy_account_alias(
        &self,
        account_id: &str,
        new_alias: &str,
        updated_at: i64,
    ) -> Result<Option<AgyAccountRow>> {
        let res = self
            .conn
            .execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "UPDATE agy_accounts
                 SET alias = ?, updated_at = ?
                 WHERE account_id = ?",
                vec![
                    DbValue::from(new_alias.to_string()),
                    DbValue::from(updated_at),
                    DbValue::from(account_id.to_string()),
                ],
            ))
            .await;
        match res {
            Ok(exec) if exec.rows_affected() == 0 => Ok(None),
            Ok(_) => self.get_agy_account_by_id(account_id).await,
            Err(err) if is_unique_constraint_err(&err) => Err(AgyAliasConflictError.into()),
            Err(err) => Err(err).context("update agy_account alias"),
        }
    }

    pub async fn update_agy_account_status(
        &self,
        account_id: &str,
        status: ServerAgyAccountStatus,
        updated_at: i64,
    ) -> Result<bool> {
        let res = self
            .conn
            .execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "UPDATE agy_accounts
                 SET status = ?, updated_at = ?
                 WHERE account_id = ?",
                vec![
                    DbValue::from(status.as_str().to_string()),
                    DbValue::from(updated_at),
                    DbValue::from(account_id.to_string()),
                ],
            ))
            .await
            .context("update agy_account status")?;
        Ok(res.rows_affected() > 0)
    }

    pub async fn delete_agy_account(&self, account_id: &str) -> Result<bool> {
        let res = self
            .conn
            .execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "DELETE FROM agy_accounts WHERE account_id = ?",
                vec![DbValue::from(account_id.to_string())],
            ))
            .await
            .context("delete agy_account")?;
        Ok(res.rows_affected() > 0)
    }
}
