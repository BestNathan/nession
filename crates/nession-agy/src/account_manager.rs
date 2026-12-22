//! Discovery-first AGY Account Manager, identity resolution, idempotent v2
//! store migration, debounced/single-flight reconciliation, tombstones, and
//! Managed ACP fail-closed account binding (#5624).
//!
//! ## Architecture
//!
//! `Discovery -> IdentityResolver -> AgyAccountStore / AgyAccountManager -> AccountInventory / ManagedAcpBinding`
//!
//! ## Security & Privacy Invariants
//!
//! - Discovers only explicitly user-authorized native roots belonging to the
//!   effective OS user (`expected_uid`). Never enumerates other users or
//!   arbitrary filesystem paths.
//! - Enabling file token storage is never consent to copy credentials.
//!   Importing from the default native root requires explicit opt-in consent.
//! - Never trusts user-entered `display_identity`, token fingerprints, or
//!   unverified JWT claims as stable identity.
//! - Never claims live OAuth validity from token file presence alone.
//! - Never exposes secret bytes, token fingerprints, or raw filesystem paths
//!   in summaries, errors, logs, or protocol payloads.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::Utc;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::accounts::{
    atomic_write_private_file, current_euid, detect_vendor_auth_conflict, ensure_private_owned_dir,
    read_regular_file_no_follow, resolve_source_token_files, sha256_hex, validate_account_alias,
    verify_existing_dir_no_follow, AccountAuthKind, AccountState, AccountStoreError,
    AgyAccountStore, AgyAccountSummary, MAX_ACCOUNTS_LIST, MAX_CREDENTIAL_FILE_BYTES,
    MAX_METADATA_FILE_BYTES, NATIVE_OAUTH_UNIFIED_SESSION_FILENAME,
    NATIVE_OAUTH_UNIFIED_TOKEN_FILENAME,
};

/// Default periodic reconciliation interval (60s, configurable/testable).
pub const DEFAULT_RESCAN_INTERVAL: Duration = Duration::from_secs(60);

/// Default watcher event debounce window (500ms, configurable/testable).
pub const DEFAULT_WATCHER_DEBOUNCE: Duration = Duration::from_millis(500);

/// Current durable registry schema version.
pub const ACCOUNT_REGISTRY_SCHEMA_VERSION: u32 = 2;

const REGISTRY_FILENAME: &str = "registry.v2.json";

/// Separated inventory lifecycle state (#5624).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum AccountInventoryState {
    Discovered,
    Enrolled,
    Provisional,
    Removed,
}

/// Separated credential file observation state (#5624).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum CredentialObservation {
    Missing,
    Present,
    Stale,
    Error,
}

/// Separated verified authentication state (#5624).
///
/// Token file presence alone NEVER promotes this to `Verified`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum VerifiedAuthState {
    Unknown,
    Verified,
    LoggedOut,
    Revoked,
}

/// Separated runtime usage state (#5624).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum AccountUsageState {
    InUse,
    Unknown,
}

/// Non-secret provenance category (never exposes raw filesystem paths).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum AccountProvenanceCategory {
    DefaultNativeRoot,
    ManagedRoot,
}

/// Selection capability for Managed ACP runtime binding (#5624).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum AcpSelectionSupport {
    AcpReady,
    RequiresImport,
    IsolationUnsupported,
    Unavailable,
}

/// Independently verified provider identity returned by a supported native
/// status surface or verified provider boundary.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct VerifiedProviderIdentity {
    pub issuer: String,
    pub subject: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_label: Option<String>,
}

impl VerifiedProviderIdentity {
    pub fn canonical_key(&self) -> String {
        format!("{}::{}", self.issuer.trim(), self.subject.trim())
    }
}

/// Result of querying an [`IdentityResolver`] for an authorized native root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdentityResolution {
    Verified(VerifiedProviderIdentity),
    LoggedOut,
    Revoked,
    Unavailable,
}

/// Resolves provider identity for an authorized native root and observed token
/// filename without trusting user-entered labels or unverified JWT claims.
pub trait IdentityResolver: Send + Sync {
    fn resolve(
        &self,
        authorized_root: &Path,
        token_filename: &str,
    ) -> Result<IdentityResolution, AccountStoreError>;
}

/// Default conservative resolver when no native status surface is configured:
/// always returns `Unavailable`, producing provisional records rather than
/// guessing or fabricating verified identity.
#[derive(Debug, Default)]
pub struct UnavailableIdentityResolver;

impl IdentityResolver for UnavailableIdentityResolver {
    fn resolve(
        &self,
        _authorized_root: &Path,
        _token_filename: &str,
    ) -> Result<IdentityResolution, AccountStoreError> {
        Ok(IdentityResolution::Unavailable)
    }
}

/// Explicitly user-authorized native root scoped to the effective OS user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorizedNativeRoot {
    pub provenance: AccountProvenanceCategory,
    pub path: PathBuf,
    pub alias_hint: Option<String>,
}

/// Empirical qualification of whether the target `agy` binary supports
/// version-specific Managed ACP directory isolation flags (`--app-data-dir` /
/// `--gemini-dir`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AcpIsolationQualification {
    Supported {
        version: String,
        app_data_flag: &'static str,
        gemini_dir_flag: Option<&'static str>,
    },
    Unsupported {
        version: Option<String>,
        reason: String,
    },
}

/// Request parameters for [`AgyAccountManager::bind_managed_acp_account`].
#[derive(Debug)]
pub struct ManagedAcpBindRequest<'a> {
    pub selector: &'a str,
    pub effective_env: &'a BTreeMap<String, String>,
    pub user_overlay_keys: &'a [String],
    pub is_sandbox: bool,
    pub sandbox_mount_authorized: bool,
    pub acp_qualification: &'a AcpIsolationQualification,
    pub usage: &'a RuntimeUsageSnapshot,
}

/// Immutable account binding resolved for a Managed ACP runtime (#5624).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedAcpAccountBinding {
    pub account_id: String,
    pub alias: Option<String>,
    pub verified_identity: Option<VerifiedProviderIdentity>,
    pub generation: u64,
    pub native_root: PathBuf,
    pub acp_extra_args: Vec<String>,
}

/// Active runtime usage snapshot used to block in-use/ambiguous removals and
/// recover usage across Agent restarts.
#[derive(Debug, Clone, Default)]
pub struct RuntimeUsageSnapshot {
    pub active_aliases: BTreeSet<String>,
    pub active_account_ids: BTreeSet<String>,
    /// True when authoritative runtime usage could not be completely observed
    /// (fail closed on removal and concurrent writer admission).
    pub usage_ambiguous: bool,
}

/// Paginated, bounded inventory response returned by [`AgyAccountManager`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountInventoryPage {
    pub accounts: Vec<AgyAccountSummary>,
    pub total: usize,
    pub truncated: bool,
    pub next_cursor: Option<String>,
    pub discovered_count: usize,
    pub verified_count: usize,
    pub usable_count: usize,
    pub last_reconciled_at: String,
}

/// Durable tombstone preventing watcher/periodic scans from resurrecting an
/// explicitly removed account without explicit re-enrollment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct AccountTombstone {
    account_id: String,
    provenance: AccountProvenanceCategory,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    verified_identity_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source_scope_hash: Option<String>,
    removed_at: String,
}

/// Durable v2 account record persisted in `<data_dir>/registry.v2.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct AccountRecordV2 {
    account_id: String,
    auth_kind: AccountAuthKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    verified_identity: Option<VerifiedProviderIdentity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    display_label: Option<String>,
    #[serde(default)]
    aliases: Vec<String>,
    provenance: AccountProvenanceCategory,
    inventory_state: AccountInventoryState,
    credential_observation: CredentialObservation,
    verified_auth: VerifiedAuthState,
    credential_generation: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    credential_fingerprint_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    credential_mtime_unix_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    native_token_relpath: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    observed_cli_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source_scope_hash: Option<String>,
    created_at: String,
    updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_observed_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct AccountRegistryV2 {
    schema_version: u32,
    revision: u64,
    #[serde(default)]
    records: Vec<AccountRecordV2>,
    #[serde(default)]
    tombstones: Vec<AccountTombstone>,
    updated_at: String,
}

impl AccountRegistryV2 {
    fn empty() -> Self {
        Self {
            schema_version: ACCOUNT_REGISTRY_SCHEMA_VERSION,
            revision: 0,
            records: Vec::new(),
            tombstones: Vec::new(),
            updated_at: Utc::now().to_rfc3339(),
        }
    }
}

impl AccountRecordV2 {
    fn primary_alias(&self) -> String {
        self.aliases
            .first()
            .cloned()
            .unwrap_or_else(|| self.account_id.clone())
    }

    fn legacy_state(&self) -> AccountState {
        match self.verified_auth {
            VerifiedAuthState::Revoked => AccountState::Revoked,
            VerifiedAuthState::LoggedOut => AccountState::LoggedOut,
            VerifiedAuthState::Verified => AccountState::Authenticated,
            VerifiedAuthState::Unknown => match self.credential_observation {
                CredentialObservation::Missing => AccountState::PendingLogin,
                CredentialObservation::Present
                    if self.provenance == AccountProvenanceCategory::ManagedRoot =>
                {
                    // Legacy v1 compatibility (`authenticated (persisted)`):
                    // `verified_auth` remains `Unknown` and `identity_verified`
                    // remains `false` so v2 consumers never mistake token
                    // presence for live OAuth verification.
                    AccountState::Authenticated
                }
                CredentialObservation::Present
                | CredentialObservation::Stale
                | CredentialObservation::Error => AccountState::Unknown,
            },
        }
    }

    fn acp_selection_support(&self, isolation_supported: bool) -> AcpSelectionSupport {
        if self.inventory_state == AccountInventoryState::Removed
            || self.verified_auth == VerifiedAuthState::Revoked
        {
            return AcpSelectionSupport::Unavailable;
        }
        if self.provenance == AccountProvenanceCategory::DefaultNativeRoot
            && self.inventory_state != AccountInventoryState::Enrolled
        {
            return AcpSelectionSupport::RequiresImport;
        }
        if !isolation_supported {
            return AcpSelectionSupport::IsolationUnsupported;
        }
        if self.credential_observation == CredentialObservation::Present {
            AcpSelectionSupport::AcpReady
        } else {
            AcpSelectionSupport::Unavailable
        }
    }

    fn to_summary(
        &self,
        usage: &RuntimeUsageSnapshot,
        isolation_supported: bool,
    ) -> AgyAccountSummary {
        let in_use = usage.active_account_ids.contains(&self.account_id)
            || self
                .aliases
                .iter()
                .any(|a| usage.active_aliases.contains(a));
        let display_identity = self
            .verified_identity
            .as_ref()
            .and_then(|v| v.display_label.clone())
            .or_else(|| self.display_label.clone());

        AgyAccountSummary {
            alias: self.primary_alias(),
            auth_kind: self.auth_kind,
            state: self.legacy_state(),
            display_identity,
            observed_cli_version: self.observed_cli_version.clone(),
            credential_generation: self.credential_generation,
            in_use,
            updated_at: self.updated_at.clone(),
            account_id: Some(self.account_id.clone()),
            aliases: self.aliases.clone(),
            inventory_state: Some(self.inventory_state),
            credential_observation: Some(self.credential_observation),
            verified_auth: Some(self.verified_auth),
            provenance: Some(self.provenance),
            acp_selection_support: Some(self.acp_selection_support(isolation_supported)),
            identity_verified: Some(self.verified_identity.is_some()),
            last_observed_at: self.last_observed_at.clone(),
        }
    }
}

fn deterministic_account_id(seed: &str) -> String {
    let digest = Sha256::digest(format!("nession-agy-account-v2\0{seed}").as_bytes());
    let mut hex = String::with_capacity(16);
    for byte in digest.iter().take(8) {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    format!("acct_{hex}")
}

fn scope_hash_for_root(provenance: AccountProvenanceCategory, canonical_root: &Path) -> String {
    let tag = match provenance {
        AccountProvenanceCategory::DefaultNativeRoot => "default",
        AccountProvenanceCategory::ManagedRoot => "managed",
    };
    sha256_hex(format!("{tag}\0{}", canonical_root.to_string_lossy()).as_bytes())
}

/// Active writer lease for a managed native root, preventing unsafe concurrent
/// writers from mutating the same account storage root simultaneously.
#[derive(Debug)]
pub struct NativeRootWriterLease {
    account_id: String,
    generation: u64,
    active_writers: Arc<Mutex<BTreeMap<String, u64>>>,
}

impl NativeRootWriterLease {
    pub fn account_id(&self) -> &str {
        &self.account_id
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }
}

impl Drop for NativeRootWriterLease {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.active_writers.lock() {
            guard.remove(&self.account_id);
        }
    }
}

/// Discovery-first AGY Account Manager owning:
/// - authorized root discovery
/// - verified identity resolution & provisional separation
/// - idempotent legacy `#5239` migration
/// - explicit import consent
/// - tombstones & non-resurrection
/// - single-flight reconciliation & Managed ACP fail-closed binding
pub struct AgyAccountManager {
    data_dir: PathBuf,
    expected_uid: u32,
    legacy_store: AgyAccountStore,
    resolver: Arc<dyn IdentityResolver>,
    authorized_default_root: Option<PathBuf>,
    registry_lock: Mutex<()>,
    root_locks: Mutex<BTreeMap<String, Arc<Mutex<()>>>>,
    active_writers: Arc<Mutex<BTreeMap<String, u64>>>,
    last_reconciled_at: Mutex<String>,
}

impl AgyAccountManager {
    /// Construct a manager over the host-injected `data_dir`.
    ///
    /// `authorized_default_root` must only be `Some(...)` when explicitly
    /// authorized for the effective OS user (for example `<effective_home>/.gemini/antigravity-cli`).
    pub fn new(
        data_dir: PathBuf,
        authorized_default_root: Option<PathBuf>,
        resolver: Arc<dyn IdentityResolver>,
    ) -> Result<Self, AccountStoreError> {
        Self::with_expected_uid(data_dir, current_euid(), authorized_default_root, resolver)
    }

    pub fn with_expected_uid(
        data_dir: PathBuf,
        expected_uid: u32,
        authorized_default_root: Option<PathBuf>,
        resolver: Arc<dyn IdentityResolver>,
    ) -> Result<Self, AccountStoreError> {
        let legacy_store = AgyAccountStore::with_expected_uid(data_dir.clone(), expected_uid)?;
        let manager = Self {
            data_dir,
            expected_uid,
            legacy_store,
            resolver,
            authorized_default_root,
            registry_lock: Mutex::new(()),
            root_locks: Mutex::new(BTreeMap::new()),
            active_writers: Arc::new(Mutex::new(BTreeMap::new())),
            last_reconciled_at: Mutex::new(Utc::now().to_rfc3339()),
        };
        manager.migrate_legacy_if_needed()?;
        Ok(manager)
    }

    pub fn legacy_store(&self) -> &AgyAccountStore {
        &self.legacy_store
    }

    fn root_single_flight_lock(&self, key: &str) -> Arc<Mutex<()>> {
        let Ok(mut guard) = self.root_locks.lock() else {
            return Arc::new(Mutex::new(()));
        };
        guard
            .entry(key.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    fn read_registry_unlocked(&self) -> Result<AccountRegistryV2, AccountStoreError> {
        let reg_path = self.data_dir.join(REGISTRY_FILENAME);
        match fs::symlink_metadata(&reg_path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(AccountRegistryV2::empty());
            }
            Err(e) => {
                return Err(AccountStoreError::StorageError(format!(
                    "registry stat failed: {}",
                    e.kind()
                )));
            }
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(AccountStoreError::SymlinkDenied);
            }
            Ok(_) => {}
        }

        let (bytes, _) = read_regular_file_no_follow(
            &reg_path,
            self.expected_uid,
            MAX_METADATA_FILE_BYTES * 8,
            true,
        )?;
        let reg: AccountRegistryV2 = serde_json::from_slice(&bytes)
            .map_err(|_| AccountStoreError::StorageError("corrupt registry.v2.json".to_string()))?;
        if reg.schema_version != ACCOUNT_REGISTRY_SCHEMA_VERSION {
            return Err(AccountStoreError::StorageError(
                "unsupported registry schema version".to_string(),
            ));
        }
        Ok(reg)
    }

    fn write_registry_unlocked(
        &self,
        reg: &mut AccountRegistryV2,
    ) -> Result<(), AccountStoreError> {
        ensure_private_owned_dir(&self.data_dir, self.expected_uid)?;
        reg.revision = reg.revision.saturating_add(1);
        reg.updated_at = Utc::now().to_rfc3339();
        let bytes = serde_json::to_vec_pretty(reg).map_err(|_| {
            AccountStoreError::StorageError("serialize registry.v2.json failed".to_string())
        })?;
        atomic_write_private_file(&self.data_dir, REGISTRY_FILENAME, &bytes)
    }

    /// Idempotent, non-destructive migration of legacy `#5239`
    /// `<data_dir>/accounts/<alias>/metadata.json` entries into `registry.v2.json`.
    ///
    /// Preserves all old aliases, credential generations, and legacy files.
    /// Does NOT promote user-entered `display_identity` to verified provider
    /// identity.
    pub fn migrate_legacy_if_needed(&self) -> Result<usize, AccountStoreError> {
        let _guard = self
            .registry_lock
            .lock()
            .map_err(|_| AccountStoreError::StorageError("registry lock poisoned".to_string()))?;
        let mut reg = self.read_registry_unlocked()?;
        let legacy_summaries = self.legacy_store.list_accounts(&BTreeSet::new())?;
        let mut migrated = 0usize;

        for summary in legacy_summaries {
            let already_present = reg
                .records
                .iter()
                .any(|r| r.aliases.contains(&summary.alias));
            if already_present {
                continue;
            }
            let account_id = deterministic_account_id(&format!("legacy-alias:{}", summary.alias));
            let native_dir = self
                .data_dir
                .join("accounts")
                .join(&summary.alias)
                .join("native");
            let source_scope_hash = fs::canonicalize(&native_dir)
                .ok()
                .map(|c| scope_hash_for_root(AccountProvenanceCategory::ManagedRoot, &c));

            let (cred_obs, verified_auth) = match summary.state {
                AccountState::Authenticated => {
                    // Legacy `#5239` recorded `Authenticated` from token presence;
                    // under `#5624`, token presence alone is `Present` + `Unknown`
                    // verified auth until an IdentityResolver confirms it.
                    (CredentialObservation::Present, VerifiedAuthState::Unknown)
                }
                AccountState::PendingLogin => {
                    (CredentialObservation::Missing, VerifiedAuthState::Unknown)
                }
                AccountState::LoggedOut => {
                    (CredentialObservation::Missing, VerifiedAuthState::LoggedOut)
                }
                AccountState::Revoked => {
                    (CredentialObservation::Missing, VerifiedAuthState::Revoked)
                }
                AccountState::Unknown => {
                    (CredentialObservation::Missing, VerifiedAuthState::Unknown)
                }
            };

            let inventory_state = if cred_obs == CredentialObservation::Present {
                AccountInventoryState::Provisional
            } else {
                AccountInventoryState::Enrolled
            };

            reg.records.push(AccountRecordV2 {
                account_id,
                auth_kind: summary.auth_kind,
                verified_identity: None,
                display_label: summary.display_identity,
                aliases: vec![summary.alias],
                provenance: AccountProvenanceCategory::ManagedRoot,
                inventory_state,
                credential_observation: cred_obs,
                verified_auth,
                credential_generation: summary.credential_generation,
                credential_fingerprint_sha256: None,
                credential_mtime_unix_ms: None,
                native_token_relpath: None,
                observed_cli_version: summary.observed_cli_version,
                source_scope_hash,
                created_at: summary.updated_at.clone(),
                updated_at: summary.updated_at,
                last_observed_at: None,
            });
            migrated += 1;
        }

        if migrated > 0 || !self.data_dir.join(REGISTRY_FILENAME).exists() {
            self.write_registry_unlocked(&mut reg)?;
        }
        Ok(migrated)
    }

    /// Collect all explicitly authorized native roots for the effective OS user.
    fn collect_authorized_roots(&self) -> Result<Vec<AuthorizedNativeRoot>, AccountStoreError> {
        let mut roots = Vec::new();
        if let Some(ref default_root) = self.authorized_default_root {
            roots.push(AuthorizedNativeRoot {
                provenance: AccountProvenanceCategory::DefaultNativeRoot,
                path: default_root.clone(),
                alias_hint: None,
            });
        }

        let accounts_root = self.data_dir.join("accounts");
        if accounts_root.exists() {
            let canonical_accounts =
                verify_existing_dir_no_follow(&accounts_root, self.expected_uid)?;
            let entries = fs::read_dir(&canonical_accounts).map_err(|e| {
                AccountStoreError::StorageError(format!("read accounts dir failed: {}", e.kind()))
            })?;
            let mut aliases = Vec::new();
            for entry in entries {
                let entry = entry.map_err(|e| {
                    AccountStoreError::StorageError(format!("dir entry failed: {}", e.kind()))
                })?;
                if let Some(name) = entry.file_name().to_str() {
                    if validate_account_alias(name).is_ok() {
                        aliases.push(name.to_string());
                    }
                }
            }
            aliases.sort();
            aliases.truncate(MAX_ACCOUNTS_LIST);
            for alias in aliases {
                let native_dir = accounts_root.join(&alias).join("native");
                if native_dir.exists() {
                    roots.push(AuthorizedNativeRoot {
                        provenance: AccountProvenanceCategory::ManagedRoot,
                        path: native_dir,
                        alias_hint: Some(alias),
                    });
                }
            }
        }
        Ok(roots)
    }

    /// Reconcile a single explicitly authorized root (single-flight per root).
    pub fn reconcile_authorized_root(
        &self,
        root: &AuthorizedNativeRoot,
    ) -> Result<(), AccountStoreError> {
        let lock = self.root_single_flight_lock(&root.path.to_string_lossy());
        let _root_guard = lock
            .lock()
            .map_err(|_| AccountStoreError::StorageError("root lock poisoned".to_string()))?;

        // Validate root directory security (no-follow, owner UID). Missing
        // default root is normal when user hasn't signed in yet.
        let canonical_root = match verify_existing_dir_no_follow(&root.path, self.expected_uid) {
            Ok(c) => c,
            Err(AccountStoreError::NotFound)
                if root.provenance == AccountProvenanceCategory::DefaultNativeRoot =>
            {
                return Ok(());
            }
            Err(e) => return Err(e),
        };

        let scope_hash = scope_hash_for_root(root.provenance, &canonical_root);
        let found_tokens = resolve_source_token_files(&canonical_root)?;

        // If no token file is present, handle logout transition without
        // deleting accounts or inventing credentials.
        if found_tokens.is_empty() {
            let _reg_guard = self.registry_lock.lock().map_err(|_| {
                AccountStoreError::StorageError("registry lock poisoned".to_string())
            })?;
            let mut reg = self.read_registry_unlocked()?;
            let now = Utc::now().to_rfc3339();
            let mut dirty = false;
            for rec in &mut reg.records {
                let matches_root = rec.source_scope_hash.as_deref() == Some(scope_hash.as_str())
                    || root
                        .alias_hint
                        .as_deref()
                        .is_some_and(|a| rec.aliases.iter().any(|x| x == a));
                if matches_root
                    && rec.inventory_state != AccountInventoryState::Removed
                    && rec.credential_observation == CredentialObservation::Present
                {
                    rec.credential_observation = CredentialObservation::Missing;
                    if rec.verified_auth != VerifiedAuthState::Revoked {
                        rec.verified_auth = VerifiedAuthState::LoggedOut;
                    }
                    rec.updated_at = now.clone();
                    rec.last_observed_at = Some(now.clone());
                    dirty = true;
                }
            }
            if dirty {
                self.write_registry_unlocked(&mut reg)?;
            }
            return Ok(());
        }

        // If both unified and legacy token files exist, verify they do not
        // report conflicting verified identities (never guess!).
        let Some(primary) = found_tokens.first() else {
            return Ok(());
        };
        let primary_resolution = self.resolver.resolve(&canonical_root, primary.0)?;
        if let Some(secondary) = found_tokens.get(1) {
            let secondary_resolution = self.resolver.resolve(&canonical_root, secondary.0)?;
            if let (IdentityResolution::Verified(ref id1), IdentityResolution::Verified(ref id2)) =
                (&primary_resolution, &secondary_resolution)
            {
                if id1.canonical_key() != id2.canonical_key() {
                    return Err(AccountStoreError::ConflictingIdentity);
                }
            }
        }

        let canonical_token =
            fs::canonicalize(&primary.1).map_err(|_| AccountStoreError::SymlinkDenied)?;
        if canonical_token.parent() != Some(canonical_root.as_path()) {
            return Err(AccountStoreError::SymlinkDenied);
        }

        // Read opaque token bytes with no-follow, owner UID, and size bounds.
        // On transient/partial write (0 bytes), preserve last-known good
        // generation and mark observation stale rather than corrupting state.
        let (token_bytes, mtime_ms) = match read_regular_file_no_follow(
            &primary.1,
            self.expected_uid,
            MAX_CREDENTIAL_FILE_BYTES,
            true,
        ) {
            Ok(data) => data,
            Err(AccountStoreError::TransientOrMalformedCredential) => {
                let _reg_guard = self.registry_lock.lock().map_err(|_| {
                    AccountStoreError::StorageError("registry lock poisoned".to_string())
                })?;
                let mut reg = self.read_registry_unlocked()?;
                let now = Utc::now().to_rfc3339();
                let mut dirty = false;
                for rec in &mut reg.records {
                    if rec.source_scope_hash.as_deref() == Some(scope_hash.as_str()) {
                        if rec.credential_generation > 0 {
                            rec.credential_observation = CredentialObservation::Stale;
                        } else {
                            rec.credential_observation = CredentialObservation::Error;
                        }
                        rec.last_observed_at = Some(now.clone());
                        dirty = true;
                    }
                }
                if dirty {
                    self.write_registry_unlocked(&mut reg)?;
                }
                return Err(AccountStoreError::TransientOrMalformedCredential);
            }
            Err(e) => return Err(e),
        };

        let fingerprint = sha256_hex(&token_bytes);
        let now = Utc::now().to_rfc3339();

        let _reg_guard = self
            .registry_lock
            .lock()
            .map_err(|_| AccountStoreError::StorageError("registry lock poisoned".to_string()))?;
        let mut reg = self.read_registry_unlocked()?;

        let resolved_identity = match &primary_resolution {
            IdentityResolution::Verified(id) => Some(id.clone()),
            _ => None,
        };
        let resolved_auth = match &primary_resolution {
            IdentityResolution::Verified(_) => VerifiedAuthState::Verified,
            IdentityResolution::LoggedOut => VerifiedAuthState::LoggedOut,
            IdentityResolution::Revoked => VerifiedAuthState::Revoked,
            IdentityResolution::Unavailable => VerifiedAuthState::Unknown,
        };

        // Check tombstones: never resurrect a removed account from discovery/watcher
        // events without explicit re-enrollment.
        let is_tombstoned = reg.tombstones.iter().any(|t| {
            let id_match = resolved_identity.as_ref().is_some_and(|id| {
                t.verified_identity_key.as_deref() == Some(id.canonical_key().as_str())
            });
            let scope_match = t.provenance == root.provenance
                && t.source_scope_hash.as_deref() == Some(scope_hash.as_str());
            id_match || scope_match
        });
        if is_tombstoned {
            return Ok(());
        }

        // Find matching existing record:
        // 1. Deduplicate ONLY by verified `(issuer, subject)` within authorized scope.
        // 2. Otherwise match by exact `(provenance, source_scope_hash)` or alias_hint,
        //    UNLESS that record already holds a DIFFERENT verified identity (identity switch ->
        //    create a distinct record, never overwrite the previous account's credentials!).
        let matched_idx = if let Some(ref verified) = resolved_identity {
            let vkey = verified.canonical_key();
            reg.records
                .iter()
                .position(|r| {
                    r.inventory_state != AccountInventoryState::Removed
                        && r.verified_identity
                            .as_ref()
                            .is_some_and(|v| v.canonical_key() == vkey)
                })
                .or_else(|| {
                    reg.records.iter().position(|r| {
                        r.inventory_state != AccountInventoryState::Removed
                            && r.verified_identity.is_none()
                            && (r.source_scope_hash.as_deref() == Some(scope_hash.as_str())
                                || root
                                    .alias_hint
                                    .as_deref()
                                    .is_some_and(|a| r.aliases.iter().any(|x| x == a)))
                    })
                })
        } else {
            // Identity unknown: NEVER deduplicate across different roots; only match
            // the same unverified/provisional root record.
            reg.records.iter().position(|r| {
                r.inventory_state != AccountInventoryState::Removed
                    && r.verified_identity.is_none()
                    && (r.source_scope_hash.as_deref() == Some(scope_hash.as_str())
                        || root
                            .alias_hint
                            .as_deref()
                            .is_some_and(|a| r.aliases.iter().any(|x| x == a)))
            })
        };

        if let Some(rec) = matched_idx.and_then(|idx| reg.records.get_mut(idx)) {
            let changed = rec.credential_fingerprint_sha256.as_deref()
                != Some(fingerprint.as_str())
                || rec.native_token_relpath.as_deref() != Some(primary.0);

            if changed {
                let same_source_root =
                    rec.source_scope_hash.as_deref() == Some(scope_hash.as_str());
                let is_older = match (rec.credential_mtime_unix_ms, mtime_ms) {
                    (Some(prev_ms), Some(src_ms)) => {
                        rec.credential_generation > 0 && src_ms < prev_ms
                    }
                    _ => false,
                };
                if is_older {
                    if same_source_root {
                        return Err(AccountStoreError::ObsoleteCredentialGeneration);
                    }
                    // Deduplicated secondary root holds an older copy of the
                    // same verified identity: preserve the newer generation.
                } else {
                    rec.credential_generation = rec.credential_generation.saturating_add(1);
                    rec.credential_fingerprint_sha256 = Some(fingerprint);
                    rec.credential_mtime_unix_ms = mtime_ms;
                    rec.native_token_relpath = Some(primary.0.to_string());
                }
            }

            if let Some(ref verified) = resolved_identity {
                rec.verified_identity = Some(verified.clone());
                if verified.display_label.is_some() {
                    rec.display_label = verified.display_label.clone();
                }
                if rec.inventory_state == AccountInventoryState::Provisional {
                    rec.inventory_state = match rec.provenance {
                        AccountProvenanceCategory::ManagedRoot => AccountInventoryState::Enrolled,
                        AccountProvenanceCategory::DefaultNativeRoot => {
                            AccountInventoryState::Discovered
                        }
                    };
                }
            }
            if let Some(ref alias_hint) = root.alias_hint {
                if !rec.aliases.contains(alias_hint) {
                    rec.aliases.push(alias_hint.clone());
                }
            }
            rec.credential_observation = CredentialObservation::Present;
            if rec.verified_auth != VerifiedAuthState::Revoked {
                rec.verified_auth = resolved_auth;
            }
            if rec.source_scope_hash.is_none() {
                rec.source_scope_hash = Some(scope_hash);
            }
            rec.updated_at = now.clone();
            rec.last_observed_at = Some(now);
        } else {
            // New account record (including identity switch on an existing root!).
            let seed = match &resolved_identity {
                Some(id) => format!("verified:{}", id.canonical_key()),
                None => format!("provisional:{scope_hash}"),
            };
            let account_id = deterministic_account_id(&seed);
            let inventory_state = match (&resolved_identity, root.provenance) {
                (None, _) => AccountInventoryState::Provisional,
                (Some(_), AccountProvenanceCategory::DefaultNativeRoot) => {
                    AccountInventoryState::Discovered
                }
                (Some(_), AccountProvenanceCategory::ManagedRoot) => {
                    AccountInventoryState::Enrolled
                }
            };
            let display_label = resolved_identity
                .as_ref()
                .and_then(|v| v.display_label.clone());
            let aliases = root
                .alias_hint
                .clone()
                .filter(|a| !reg.records.iter().any(|r| r.aliases.contains(a)))
                .into_iter()
                .collect();

            reg.records.push(AccountRecordV2 {
                account_id,
                auth_kind: AccountAuthKind::NativeOAuthFile,
                verified_identity: resolved_identity,
                display_label,
                aliases,
                provenance: root.provenance,
                inventory_state,
                credential_observation: CredentialObservation::Present,
                verified_auth: resolved_auth,
                credential_generation: 1,
                credential_fingerprint_sha256: Some(fingerprint),
                credential_mtime_unix_ms: mtime_ms,
                native_token_relpath: Some(primary.0.to_string()),
                observed_cli_version: None,
                source_scope_hash: Some(scope_hash),
                created_at: now.clone(),
                updated_at: now.clone(),
                last_observed_at: Some(now),
            });
        }

        self.write_registry_unlocked(&mut reg)?;
        Ok(())
    }

    /// Reconcile all explicitly authorized roots (startup scan, periodic
    /// rescan, overflow recovery, or explicit user refresh).
    pub fn reconcile_all(
        &self,
        usage: &RuntimeUsageSnapshot,
        isolation_supported: bool,
    ) -> Result<AccountInventoryPage, AccountStoreError> {
        self.migrate_legacy_if_needed()?;
        let roots = self.collect_authorized_roots()?;
        for root in &roots {
            match self.reconcile_authorized_root(root) {
                Ok(()) => {}
                // Preserve last-known good generation on transient partial writes
                // while continuing to reconcile other independent roots.
                Err(AccountStoreError::TransientOrMalformedCredential) => {}
                Err(e) => return Err(e),
            }
        }
        let now = Utc::now().to_rfc3339();
        if let Ok(mut guard) = self.last_reconciled_at.lock() {
            *guard = now;
        }
        self.list_inventory(usage, isolation_supported, None, None)
    }

    /// Return bounded, paginated non-secret account inventory with separate
    /// discovered / verified / usable counts.
    pub fn list_inventory(
        &self,
        usage: &RuntimeUsageSnapshot,
        isolation_supported: bool,
        limit: Option<usize>,
        cursor: Option<&str>,
    ) -> Result<AccountInventoryPage, AccountStoreError> {
        let _guard = self
            .registry_lock
            .lock()
            .map_err(|_| AccountStoreError::StorageError("registry lock poisoned".to_string()))?;
        let reg = self.read_registry_unlocked()?;

        let mut active_records: Vec<&AccountRecordV2> = reg
            .records
            .iter()
            .filter(|r| r.inventory_state != AccountInventoryState::Removed)
            .collect();
        active_records.sort_by(|a, b| a.account_id.cmp(&b.account_id));

        let total = active_records.len();
        let discovered_count = total;
        let verified_count = active_records
            .iter()
            .filter(|r| r.verified_identity.is_some())
            .count();
        let usable_count = active_records
            .iter()
            .filter(|r| {
                r.inventory_state == AccountInventoryState::Enrolled
                    && r.credential_observation == CredentialObservation::Present
                    && r.verified_auth == VerifiedAuthState::Verified
                    && r.acp_selection_support(isolation_supported) == AcpSelectionSupport::AcpReady
            })
            .count();

        let start_idx = match cursor {
            Some(c) => active_records
                .iter()
                .position(|r| r.account_id.as_str() > c)
                .unwrap_or(total),
            None => 0,
        };
        let page_limit = limit
            .unwrap_or(MAX_ACCOUNTS_LIST)
            .clamp(1, MAX_ACCOUNTS_LIST);
        let end_idx = (start_idx + page_limit).min(total);
        let truncated = end_idx < total;
        let slice = active_records.get(start_idx..end_idx).unwrap_or(&[]);
        let next_cursor = if truncated {
            slice.last().map(|r| r.account_id.clone())
        } else {
            None
        };

        let accounts = slice
            .iter()
            .map(|r| r.to_summary(usage, isolation_supported))
            .collect();

        let last_reconciled_at = self
            .last_reconciled_at
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| reg.updated_at.clone());

        Ok(AccountInventoryPage {
            accounts,
            total,
            truncated,
            next_cursor,
            discovered_count,
            verified_count,
            usable_count,
            last_reconciled_at,
        })
    }

    /// Explicitly enroll an alias (clears any prior tombstone for that alias
    /// because this is an explicit user re-enrollment).
    pub fn enroll_alias(
        &self,
        alias: &str,
        display_label: Option<&str>,
        observed_cli_version: Option<&str>,
        usage: &RuntimeUsageSnapshot,
        isolation_supported: bool,
    ) -> Result<AgyAccountSummary, AccountStoreError> {
        let alias = validate_account_alias(alias)?;
        let legacy_summary =
            self.legacy_store
                .enroll_account(&alias, display_label, observed_cli_version)?;
        let native_dir = self.legacy_store.account_native_dir(&alias)?;
        let scope_hash = scope_hash_for_root(AccountProvenanceCategory::ManagedRoot, &native_dir);

        let _guard = self
            .registry_lock
            .lock()
            .map_err(|_| AccountStoreError::StorageError("registry lock poisoned".to_string()))?;
        let mut reg = self.read_registry_unlocked()?;

        // Explicit re-enrollment clears matching scope tombstones.
        reg.tombstones
            .retain(|t| t.source_scope_hash.as_deref() != Some(scope_hash.as_str()));

        let now = Utc::now().to_rfc3339();
        if let Some(existing) = reg.records.iter_mut().find(|r| r.aliases.contains(&alias)) {
            existing.inventory_state = AccountInventoryState::Enrolled;
            if let Some(ver) = observed_cli_version {
                existing.observed_cli_version = Some(ver.to_string());
            }
            existing.updated_at = now;
            let summary = existing.to_summary(usage, isolation_supported);
            self.write_registry_unlocked(&mut reg)?;
            return Ok(summary);
        }

        let account_id = deterministic_account_id(&format!("legacy-alias:{alias}"));
        let rec = AccountRecordV2 {
            account_id,
            auth_kind: legacy_summary.auth_kind,
            verified_identity: None,
            display_label: legacy_summary.display_identity,
            aliases: vec![alias],
            provenance: AccountProvenanceCategory::ManagedRoot,
            inventory_state: AccountInventoryState::Enrolled,
            credential_observation: CredentialObservation::Missing,
            verified_auth: VerifiedAuthState::Unknown,
            credential_generation: legacy_summary.credential_generation,
            credential_fingerprint_sha256: None,
            credential_mtime_unix_ms: None,
            native_token_relpath: None,
            observed_cli_version: observed_cli_version.map(ToString::to_string),
            source_scope_hash: Some(scope_hash),
            created_at: now.clone(),
            updated_at: now,
            last_observed_at: None,
        };
        let summary = rec.to_summary(usage, isolation_supported);
        reg.records.push(rec);
        self.write_registry_unlocked(&mut reg)?;
        Ok(summary)
    }

    /// Explicitly import a discovered default-native-root account into the
    /// Agent-local managed store.
    ///
    /// Requires `explicit_consent == true`; enabling file token storage alone
    /// is never consent to copy credentials. Never modifies or deletes the
    /// default native credentials.
    pub fn import_discovered_account(
        &self,
        account_id: &str,
        alias: &str,
        explicit_consent: bool,
        usage: &RuntimeUsageSnapshot,
        isolation_supported: bool,
    ) -> Result<AgyAccountSummary, AccountStoreError> {
        if !explicit_consent {
            return Err(AccountStoreError::ImportConsentRequired);
        }
        let alias = validate_account_alias(alias)?;
        let Some(ref default_root) = self.authorized_default_root else {
            return Err(AccountStoreError::NotFound);
        };
        let canonical_default = verify_existing_dir_no_follow(default_root, self.expected_uid)?;
        let tokens = resolve_source_token_files(&canonical_default)?;
        let Some((token_filename, source_token_path)) = tokens.first() else {
            return Err(AccountStoreError::NotFound);
        };

        let (token_bytes, mtime_ms) = read_regular_file_no_follow(
            source_token_path,
            self.expected_uid,
            MAX_CREDENTIAL_FILE_BYTES,
            true,
        )?;
        let fingerprint = sha256_hex(&token_bytes);

        let _guard = self
            .registry_lock
            .lock()
            .map_err(|_| AccountStoreError::StorageError("registry lock poisoned".to_string()))?;
        let mut reg = self.read_registry_unlocked()?;

        let idx = reg
            .records
            .iter()
            .position(|r| {
                r.account_id == account_id && r.inventory_state != AccountInventoryState::Removed
            })
            .ok_or(AccountStoreError::NotFound)?;

        if reg
            .records
            .iter()
            .enumerate()
            .any(|(i, r)| i != idx && r.aliases.contains(&alias))
        {
            return Err(AccountStoreError::AlreadyExists);
        }

        // Provision private 0700 managed root and copy opaque credential (0600)
        // without touching the default native root.
        let _ = self.legacy_store.enroll_account(&alias, None, None)?;
        let managed_native = self.legacy_store.account_native_dir(&alias)?;
        atomic_write_private_file(&managed_native, token_filename, &token_bytes)?;
        if *token_filename == NATIVE_OAUTH_UNIFIED_TOKEN_FILENAME {
            atomic_write_private_file(&managed_native, NATIVE_OAUTH_UNIFIED_SESSION_FILENAME, b"")?;
        }
        let managed_scope_hash =
            scope_hash_for_root(AccountProvenanceCategory::ManagedRoot, &managed_native);

        let now = Utc::now().to_rfc3339();
        let rec = reg
            .records
            .get_mut(idx)
            .ok_or(AccountStoreError::NotFound)?;
        rec.provenance = AccountProvenanceCategory::ManagedRoot;
        rec.inventory_state = AccountInventoryState::Enrolled;
        if !rec.aliases.contains(&alias) {
            rec.aliases.push(alias);
        }
        rec.credential_observation = CredentialObservation::Present;
        rec.credential_generation = rec.credential_generation.saturating_add(1);
        rec.credential_fingerprint_sha256 = Some(fingerprint);
        rec.credential_mtime_unix_ms = mtime_ms;
        rec.native_token_relpath = Some((*token_filename).to_string());
        rec.source_scope_hash = Some(managed_scope_hash);
        rec.updated_at = now.clone();
        rec.last_observed_at = Some(now);

        let summary = rec.to_summary(usage, isolation_supported);
        self.write_registry_unlocked(&mut reg)?;
        Ok(summary)
    }

    /// Associate an additional non-secret alias with an existing account record
    /// while preserving all existing aliases.
    pub fn associate_alias(
        &self,
        account_id: &str,
        alias: &str,
        usage: &RuntimeUsageSnapshot,
        isolation_supported: bool,
    ) -> Result<AgyAccountSummary, AccountStoreError> {
        let alias = validate_account_alias(alias)?;
        let _guard = self
            .registry_lock
            .lock()
            .map_err(|_| AccountStoreError::StorageError("registry lock poisoned".to_string()))?;
        let mut reg = self.read_registry_unlocked()?;

        let idx = reg
            .records
            .iter()
            .position(|r| {
                r.account_id == account_id && r.inventory_state != AccountInventoryState::Removed
            })
            .ok_or(AccountStoreError::NotFound)?;
        if reg
            .records
            .iter()
            .enumerate()
            .any(|(i, r)| i != idx && r.aliases.contains(&alias))
        {
            return Err(AccountStoreError::AlreadyExists);
        }
        let rec = reg
            .records
            .get_mut(idx)
            .ok_or(AccountStoreError::NotFound)?;
        if !rec.aliases.contains(&alias) {
            rec.aliases.push(alias);
            rec.updated_at = Utc::now().to_rfc3339();
        }
        let summary = rec.to_summary(usage, isolation_supported);
        self.write_registry_unlocked(&mut reg)?;
        Ok(summary)
    }

    /// Explicitly remove an account by `account_id` or `alias`.
    ///
    /// - Blocks if the account is actively in use OR if runtime usage is ambiguous.
    /// - Writes a scoped tombstone so watcher/periodic scans never resurrect it.
    /// - Removes only Agent-local managed data; never deletes default native credentials.
    pub fn remove_account(
        &self,
        account_id_or_alias: &str,
        usage: &RuntimeUsageSnapshot,
    ) -> Result<(), AccountStoreError> {
        if usage.usage_ambiguous {
            return Err(AccountStoreError::AccountInUse);
        }

        let _guard = self
            .registry_lock
            .lock()
            .map_err(|_| AccountStoreError::StorageError("registry lock poisoned".to_string()))?;
        let mut reg = self.read_registry_unlocked()?;

        let idx = reg
            .records
            .iter()
            .position(|r| {
                r.inventory_state != AccountInventoryState::Removed
                    && (r.account_id == account_id_or_alias
                        || r.aliases.iter().any(|a| a == account_id_or_alias))
            })
            .ok_or(AccountStoreError::NotFound)?;

        let rec = reg.records.get(idx).ok_or(AccountStoreError::NotFound)?;
        let in_use = usage.active_account_ids.contains(&rec.account_id)
            || rec.aliases.iter().any(|a| usage.active_aliases.contains(a))
            || self
                .active_writers
                .lock()
                .ok()
                .is_some_and(|w| w.contains_key(&rec.account_id));
        if in_use {
            return Err(AccountStoreError::AccountInUse);
        }

        let tombstone = AccountTombstone {
            account_id: rec.account_id.clone(),
            provenance: rec.provenance,
            verified_identity_key: rec
                .verified_identity
                .as_ref()
                .map(VerifiedProviderIdentity::canonical_key),
            source_scope_hash: rec.source_scope_hash.clone(),
            removed_at: Utc::now().to_rfc3339(),
        };
        let aliases_to_clean = rec.aliases.clone();
        let provenance = rec.provenance;

        // Clean up Agent-local managed directories only; NEVER delete default native root.
        if provenance == AccountProvenanceCategory::ManagedRoot {
            for alias in &aliases_to_clean {
                let _ = self
                    .legacy_store
                    .remove_account(alias, &usage.active_aliases);
            }
        }

        if let Some(target) = reg.records.get_mut(idx) {
            target.inventory_state = AccountInventoryState::Removed;
            target.updated_at = Utc::now().to_rfc3339();
        }
        reg.tombstones.push(tombstone);
        self.write_registry_unlocked(&mut reg)?;
        Ok(())
    }

    /// Resolve a `NESSION_AGY_ACCOUNT` selector (`account_id` or `alias`) into
    /// an immutable Managed ACP binding + exclusive writer lease (#5624 SC-04).
    ///
    /// Fails closed when:
    /// - selector is unknown or points to an un-imported default native root
    ///   (no shared-home fallback!)
    /// - vendor auth ENV conflicts exist
    /// - Sandbox lacks an authorized mount contract
    /// - upstream ACP directory isolation is unqualified/unsupported
    /// - runtime usage is ambiguous or another writer already holds this root
    pub fn bind_managed_acp_account(
        &self,
        req: &ManagedAcpBindRequest<'_>,
    ) -> Result<(ManagedAcpAccountBinding, NativeRootWriterLease), AccountStoreError> {
        let trimmed = req.selector.trim();
        if trimmed.is_empty() {
            return Err(AccountStoreError::InvalidAlias);
        }
        detect_vendor_auth_conflict(req.effective_env, req.user_overlay_keys)?;

        if req.is_sandbox && !req.sandbox_mount_authorized {
            return Err(AccountStoreError::SandboxUnavailable);
        }

        if req.usage.usage_ambiguous {
            return Err(AccountStoreError::AccountInUse);
        }

        let (app_data_flag, gemini_dir_flag) = match req.acp_qualification {
            AcpIsolationQualification::Supported {
                app_data_flag,
                gemini_dir_flag,
                ..
            } => (*app_data_flag, *gemini_dir_flag),
            AcpIsolationQualification::Unsupported { version, reason } => {
                let ver = version.as_deref().unwrap_or("unknown");
                return Err(AccountStoreError::IsolationUnsupported(format!(
                    "Managed ACP isolation unqualified for agy {ver}: {reason}"
                )));
            }
        };

        let _guard = self
            .registry_lock
            .lock()
            .map_err(|_| AccountStoreError::StorageError("registry lock poisoned".to_string()))?;
        let reg = self.read_registry_unlocked()?;

        let rec = reg
            .records
            .iter()
            .find(|r| {
                r.inventory_state != AccountInventoryState::Removed
                    && (r.account_id == trimmed || r.aliases.iter().any(|a| a == trimmed))
            })
            .ok_or(AccountStoreError::NotFound)?;

        if rec.verified_auth == VerifiedAuthState::Revoked {
            return Err(AccountStoreError::AccountRevoked);
        }
        if rec.provenance != AccountProvenanceCategory::ManagedRoot
            || rec.inventory_state != AccountInventoryState::Enrolled
        {
            return Err(AccountStoreError::ImportConsentRequired);
        }

        let primary_alias = rec.aliases.first().ok_or(AccountStoreError::NotFound)?;
        let native_root = self.legacy_store.account_native_dir(primary_alias)?;

        // Serialize writers sharing the same native root (fail closed on conflict).
        let mut writers = self
            .active_writers
            .lock()
            .map_err(|_| AccountStoreError::StorageError("writer lock poisoned".to_string()))?;
        if writers.contains_key(&rec.account_id) {
            return Err(AccountStoreError::AccountInUse);
        }
        writers.insert(rec.account_id.clone(), rec.credential_generation);
        drop(writers);

        let mut acp_extra_args = vec![
            app_data_flag.to_string(),
            native_root.to_string_lossy().to_string(),
        ];
        if let Some(gemini_flag) = gemini_dir_flag {
            if let Some(parent) = native_root.parent() {
                acp_extra_args.push(gemini_flag.to_string());
                acp_extra_args.push(parent.to_string_lossy().to_string());
            }
        }

        let binding = ManagedAcpAccountBinding {
            account_id: rec.account_id.clone(),
            alias: Some(primary_alias.clone()),
            verified_identity: rec.verified_identity.clone(),
            generation: rec.credential_generation,
            native_root,
            acp_extra_args,
        };
        let lease = NativeRootWriterLease {
            account_id: rec.account_id.clone(),
            generation: rec.credential_generation,
            active_writers: Arc::clone(&self.active_writers),
        };
        Ok((binding, lease))
    }

    /// Reject live credential swaps on an already-bound Managed ACP runtime:
    /// requires explicit restart/re-enter if either `account_id` or `generation`
    /// differs from the active lease.
    pub fn validate_no_live_swap(
        lease: &NativeRootWriterLease,
        requested_account_id: &str,
        requested_generation: u64,
    ) -> Result<(), AccountStoreError> {
        if lease.account_id != requested_account_id || lease.generation != requested_generation {
            return Err(AccountStoreError::LiveSwitchDenied);
        }
        Ok(())
    }
}

/// Configuration for [`AgyAccountReconciler`].
#[derive(Debug, Clone)]
pub struct ReconcilerConfig {
    pub rescan_interval: Duration,
    pub debounce: Duration,
    pub max_retries: u32,
    pub base_backoff: Duration,
    pub max_backoff: Duration,
}

impl Default for ReconcilerConfig {
    fn default() -> Self {
        Self {
            rescan_interval: DEFAULT_RESCAN_INTERVAL,
            debounce: DEFAULT_WATCHER_DEBOUNCE,
            max_retries: 3,
            base_backoff: Duration::from_millis(200),
            max_backoff: Duration::from_secs(5),
        }
    }
}

/// Bounded, debounced, single-flight watcher + periodic reconciliation
/// coordinator with overflow recovery and bounded retry/backoff (#5624 SC-01).
pub struct AgyAccountReconciler {
    manager: Arc<AgyAccountManager>,
    config: ReconcilerConfig,
    reconcile_count: AtomicU64,
    overflow_count: AtomicU64,
    pending_debounce: AtomicBool,
    last_event_at: Mutex<Option<Instant>>,
}

impl AgyAccountReconciler {
    pub fn new(manager: Arc<AgyAccountManager>, config: ReconcilerConfig) -> Self {
        Self {
            manager,
            config,
            reconcile_count: AtomicU64::new(0),
            overflow_count: AtomicU64::new(0),
            pending_debounce: AtomicBool::new(false),
            last_event_at: Mutex::new(None),
        }
    }

    pub fn config(&self) -> &ReconcilerConfig {
        &self.config
    }

    pub fn reconcile_count(&self) -> u64 {
        self.reconcile_count.load(Ordering::Relaxed)
    }

    pub fn overflow_count(&self) -> u64 {
        self.overflow_count.load(Ordering::Relaxed)
    }

    /// Record a raw filesystem watcher notification (debounced).
    pub fn notify_fs_event(&self) {
        self.pending_debounce.store(true, Ordering::Release);
        if let Ok(mut guard) = self.last_event_at.lock() {
            *guard = Some(Instant::now());
        }
    }

    /// Record a watcher queue overflow; forces an immediate full convergence
    /// scan on the next tick or call to [`Self::flush_if_due`].
    pub fn notify_overflow(&self) {
        self.overflow_count.fetch_add(1, Ordering::Relaxed);
        self.pending_debounce.store(true, Ordering::Release);
        if let Ok(mut guard) = self.last_event_at.lock() {
            // Backdate beyond debounce window so overflow recovery runs promptly.
            *guard = Instant::now().checked_sub(self.config.debounce);
        }
    }

    /// Execute debounced reconciliation when the debounce window has elapsed
    /// (or immediately after overflow), with bounded retry/backoff on transient
    /// partial writes.
    pub fn flush_if_due(
        &self,
        usage: &RuntimeUsageSnapshot,
        isolation_supported: bool,
    ) -> Result<Option<AccountInventoryPage>, AccountStoreError> {
        if !self.pending_debounce.load(Ordering::Acquire) {
            return Ok(None);
        }
        let elapsed = self
            .last_event_at
            .lock()
            .ok()
            .and_then(|g| g.map(|t| t.elapsed()))
            .unwrap_or(self.config.debounce);
        if elapsed < self.config.debounce {
            return Ok(None);
        }
        self.pending_debounce.store(false, Ordering::Release);
        let page = self.reconcile_with_backoff(usage, isolation_supported)?;
        Ok(Some(page))
    }

    /// Run a full bounded reconciliation with exponential backoff on transient
    /// errors.
    pub fn reconcile_with_backoff(
        &self,
        usage: &RuntimeUsageSnapshot,
        isolation_supported: bool,
    ) -> Result<AccountInventoryPage, AccountStoreError> {
        let mut backoff = self.config.base_backoff;
        for attempt in 0..=self.config.max_retries {
            match self.manager.reconcile_all(usage, isolation_supported) {
                Ok(page) => {
                    self.reconcile_count.fetch_add(1, Ordering::Relaxed);
                    return Ok(page);
                }
                Err(AccountStoreError::TransientOrMalformedCredential)
                    if attempt < self.config.max_retries =>
                {
                    std::thread::sleep(backoff);
                    backoff = (backoff * 2).min(self.config.max_backoff);
                }
                Err(e) => return Err(e),
            }
        }
        Err(AccountStoreError::TransientOrMalformedCredential)
    }
}
