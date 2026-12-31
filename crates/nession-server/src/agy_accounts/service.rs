//! High-level Server AGY account library service owning SQLite persistence,
//! AES-256-GCM encryption/decryption, login flow tracking, and non-secret
//! summary projection (#5835).

use std::fmt;
use std::sync::Arc;

use chrono::Utc;
use nession_protocol::contracts::agy_account::v1::{
    is_valid_agy_account_alias, ServerAgyAccountErrorKind, ServerAgyAccountStatus,
    ServerAgyAccountSummary,
};
use uuid::Uuid;

use crate::agy_accounts::crypto::{
    decrypt_bundle, encrypt_bundle, AgyMasterKey, OpaqueAgyTokenBundle,
};
use crate::agy_accounts::login_flows::AgyLoginFlowStore;
use crate::db::{AgyAccountRow, AgyAliasConflictError, Database};

#[derive(Clone)]
pub struct AgyAccountServiceError {
    pub kind: ServerAgyAccountErrorKind,
    pub message: String,
}

impl AgyAccountServiceError {
    pub fn new(kind: ServerAgyAccountErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

impl fmt::Debug for AgyAccountServiceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AgyAccountServiceError")
            .field("kind", &self.kind)
            .field("message", &self.message)
            .finish()
    }
}

impl fmt::Display for AgyAccountServiceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind.as_code(), self.message)
    }
}

impl std::error::Error for AgyAccountServiceError {}

pub struct AgyAccountService {
    db: Arc<Database>,
    master_key: Arc<AgyMasterKey>,
    login_flows: Arc<AgyLoginFlowStore>,
}

impl AgyAccountService {
    pub fn new(db: Arc<Database>, master_key: Arc<AgyMasterKey>) -> Self {
        Self {
            db,
            master_key,
            login_flows: Arc::new(AgyLoginFlowStore::new()),
        }
    }

    pub fn with_login_flows(
        db: Arc<Database>,
        master_key: Arc<AgyMasterKey>,
        login_flows: Arc<AgyLoginFlowStore>,
    ) -> Self {
        Self {
            db,
            master_key,
            login_flows,
        }
    }

    pub fn open_default(db: Arc<Database>) -> anyhow::Result<Self> {
        let key = Arc::new(AgyMasterKey::load_or_create_default()?);
        Ok(Self::new(db, key))
    }

    pub fn login_flows(&self) -> &AgyLoginFlowStore {
        &self.login_flows
    }

    pub fn validate_alias(raw: &str) -> Result<String, AgyAccountServiceError> {
        let trimmed = raw.trim();
        if !is_valid_agy_account_alias(trimmed) {
            return Err(AgyAccountServiceError::new(
                ServerAgyAccountErrorKind::InvalidAlias,
                "alias must match ^[a-z0-9][a-z0-9_-]{0,63}$",
            ));
        }
        Ok(trimmed.to_string())
    }

    /// Project a database row into a Web/App/MCP-safe summary with zero secrets.
    pub fn to_summary(
        row: &AgyAccountRow,
        in_use: bool,
        active_agent_ids: Vec<String>,
    ) -> ServerAgyAccountSummary {
        ServerAgyAccountSummary {
            account_id: row.account_id.clone(),
            alias: row.alias.clone(),
            display_identity: row.display_identity.clone(),
            cli_version: row.cli_version.clone(),
            bundle_generation: row.bundle_generation,
            status: row.status,
            created_at: row.created_at,
            updated_at: row.updated_at,
            in_use,
            active_agent_ids,
        }
    }

    pub async fn list_rows(&self) -> Result<Vec<AgyAccountRow>, AgyAccountServiceError> {
        self.db.list_agy_accounts().await.map_err(|e| {
            AgyAccountServiceError::new(
                ServerAgyAccountErrorKind::Internal,
                format!("failed to list AGY accounts: {e}"),
            )
        })
    }

    pub async fn get_by_id(
        &self,
        account_id: &str,
    ) -> Result<Option<AgyAccountRow>, AgyAccountServiceError> {
        self.db
            .get_agy_account_by_id(account_id)
            .await
            .map_err(|e| {
                AgyAccountServiceError::new(
                    ServerAgyAccountErrorKind::Internal,
                    format!("failed to load AGY account: {e}"),
                )
            })
    }

    pub async fn get_by_alias(
        &self,
        alias: &str,
    ) -> Result<Option<AgyAccountRow>, AgyAccountServiceError> {
        self.db.get_agy_account_by_alias(alias).await.map_err(|e| {
            AgyAccountServiceError::new(
                ServerAgyAccountErrorKind::Internal,
                format!("failed to load AGY account by alias: {e}"),
            )
        })
    }

    pub async fn resolve_target(
        &self,
        account_id: Option<&str>,
        alias: Option<&str>,
    ) -> Result<AgyAccountRow, AgyAccountServiceError> {
        let row = if let Some(id) = account_id.map(str::trim).filter(|s| !s.is_empty()) {
            self.get_by_id(id).await?
        } else if let Some(al) = alias.map(str::trim).filter(|s| !s.is_empty()) {
            self.get_by_alias(al).await?
        } else {
            return Err(AgyAccountServiceError::new(
                ServerAgyAccountErrorKind::InvalidRequest,
                "account_id or alias is required",
            ));
        };
        row.ok_or_else(|| {
            AgyAccountServiceError::new(
                ServerAgyAccountErrorKind::NotFound,
                "AGY account not found in Server library",
            )
        })
    }

    /// Persist a newly encrypted AGY account bundle in SQLite.
    pub async fn create_account(
        &self,
        alias: &str,
        display_identity: Option<&str>,
        cli_version: Option<&str>,
        bundle: &OpaqueAgyTokenBundle,
    ) -> Result<AgyAccountRow, AgyAccountServiceError> {
        let alias = Self::validate_alias(alias)?;
        let account_id = format!("agy-acct-{}", Uuid::new_v4());
        let bundle_generation = 1u64;
        let (encrypted_bundle, bundle_nonce, bundle_sha256) =
            encrypt_bundle(&self.master_key, &account_id, bundle_generation, bundle).map_err(
                |e| {
                    AgyAccountServiceError::new(
                        ServerAgyAccountErrorKind::InvalidRequest,
                        format!("failed to encrypt native token bundle: {e}"),
                    )
                },
            )?;
        let now = Utc::now().timestamp_millis();
        let row = AgyAccountRow {
            account_id,
            alias,
            display_identity: display_identity.map(str::to_string),
            cli_version: cli_version.map(str::to_string),
            encrypted_bundle,
            bundle_nonce,
            bundle_generation,
            bundle_sha256,
            status: ServerAgyAccountStatus::Active,
            created_at: now,
            updated_at: now,
        };
        self.db.insert_agy_account(&row).await.map_err(|e| {
            if e.downcast_ref::<AgyAliasConflictError>().is_some() {
                AgyAccountServiceError::new(
                    ServerAgyAccountErrorKind::AliasConflict,
                    format!("alias `{}` already exists in Server library", row.alias),
                )
            } else {
                AgyAccountServiceError::new(
                    ServerAgyAccountErrorKind::Internal,
                    format!("failed to store AGY account: {e}"),
                )
            }
        })?;
        Ok(row)
    }

    /// Re-authenticate / replace an existing account's encrypted bundle,
    /// atomically incrementing `bundle_generation` with AAD bound to the new generation.
    pub async fn update_bundle(
        &self,
        account_id: &str,
        display_identity: Option<&str>,
        cli_version: Option<&str>,
        bundle: &OpaqueAgyTokenBundle,
    ) -> Result<AgyAccountRow, AgyAccountServiceError> {
        let existing = self.get_by_id(account_id).await?.ok_or_else(|| {
            AgyAccountServiceError::new(
                ServerAgyAccountErrorKind::NotFound,
                "AGY account not found for re-authentication",
            )
        })?;
        let new_generation = existing.bundle_generation.saturating_add(1);
        let (encrypted_bundle, bundle_nonce, bundle_sha256) =
            encrypt_bundle(&self.master_key, account_id, new_generation, bundle).map_err(|e| {
                AgyAccountServiceError::new(
                    ServerAgyAccountErrorKind::InvalidRequest,
                    format!("failed to encrypt updated native token bundle: {e}"),
                )
            })?;
        let now = Utc::now().timestamp_millis();
        self.db
            .update_agy_account_bundle(
                account_id,
                existing.bundle_generation,
                new_generation,
                display_identity,
                cli_version,
                &encrypted_bundle,
                &bundle_nonce,
                &bundle_sha256,
                now,
            )
            .await
            .map_err(|e| {
                AgyAccountServiceError::new(
                    ServerAgyAccountErrorKind::Internal,
                    format!("failed to update AGY account bundle: {e}"),
                )
            })?
            .ok_or_else(|| {
                AgyAccountServiceError::new(
                    ServerAgyAccountErrorKind::AliasConflict,
                    "concurrent bundle update detected; please retry",
                )
            })
    }

    /// Decrypt an account's opaque bundle for trusted Server -> Agent delivery.
    pub fn decrypt_row(
        &self,
        row: &AgyAccountRow,
    ) -> Result<OpaqueAgyTokenBundle, AgyAccountServiceError> {
        decrypt_bundle(
            &self.master_key,
            &row.account_id,
            row.bundle_generation,
            &row.encrypted_bundle,
            &row.bundle_nonce,
        )
        .map_err(|_| {
            AgyAccountServiceError::new(
                ServerAgyAccountErrorKind::Internal,
                "failed to decrypt AGY account credential bundle",
            )
        })
    }

    pub async fn rename_alias(
        &self,
        account_id: &str,
        new_alias: &str,
    ) -> Result<AgyAccountRow, AgyAccountServiceError> {
        let alias = Self::validate_alias(new_alias)?;
        let now = Utc::now().timestamp_millis();
        self.db
            .update_agy_account_alias(account_id, &alias, now)
            .await
            .map_err(|e| {
                if e.downcast_ref::<AgyAliasConflictError>().is_some() {
                    AgyAccountServiceError::new(
                        ServerAgyAccountErrorKind::AliasConflict,
                        format!("alias `{alias}` is already in use"),
                    )
                } else {
                    AgyAccountServiceError::new(
                        ServerAgyAccountErrorKind::Internal,
                        format!("failed to rename AGY account alias: {e}"),
                    )
                }
            })?
            .ok_or_else(|| {
                AgyAccountServiceError::new(
                    ServerAgyAccountErrorKind::NotFound,
                    "AGY account not found",
                )
            })
    }

    pub async fn set_status(
        &self,
        account_id: &str,
        status: ServerAgyAccountStatus,
    ) -> Result<bool, AgyAccountServiceError> {
        let now = Utc::now().timestamp_millis();
        self.db
            .update_agy_account_status(account_id, status, now)
            .await
            .map_err(|e| {
                AgyAccountServiceError::new(
                    ServerAgyAccountErrorKind::Internal,
                    format!("failed to update AGY account status: {e}"),
                )
            })
    }

    pub async fn delete_account(&self, account_id: &str) -> Result<bool, AgyAccountServiceError> {
        self.db.delete_agy_account(account_id).await.map_err(|e| {
            AgyAccountServiceError::new(
                ServerAgyAccountErrorKind::Internal,
                format!("failed to delete AGY account: {e}"),
            )
        })
    }
}
