//! Local user-owned AGY OAuth credential persistence, reconciliation, native
//! directory isolation probing, and pre-start ENV account selection (#5239).
//!
//! ## Ownership and security invariants
//!
//! - Supersedes #4873's credential-persistence prohibition **only** for explicit
//!   user-owned local AGY OAuth files. Native OAuth and token refresh remain
//!   exclusively AGY-owned.
//! - All plugin-owned account data lives strictly under the host-injected
//!   `ExtensionContext.data_dir` (`$NESSION_HOME/agent/plugins/agy/accounts/<alias>/`).
//! - Directories are `0700`, metadata and credential files are `0600`.
//! - Every filesystem read/write validates owner UID, rejects symlinks
//!   (`O_NOFOLLOW` on Unix), verifies canonical root containment, and bounds
//!   file size.
//! - Secret bytes, token fingerprints, and raw filesystem paths never cross
//!   protocol, MCP, or error boundaries.
//! - Account selection via `NESSION_AGY_ACCOUNT` is fail-closed whenever native
//!   directory ENV isolation is not empirically proven for the Session's `agy`
//!   binary. Never rewrites `HOME`, never wraps `agy`, and never overwrites a
//!   shared `$HOME/.gemini/antigravity-cli/` token file.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant, UNIX_EPOCH};

use chrono::Utc;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::compat::{parse_version_output, PROBE_MAX_OUTPUT_BYTES, PROBE_TIMEOUT};

/// Known native Antigravity CLI file-backed OAuth token filename (legacy 1.5.x).
pub const NATIVE_OAUTH_TOKEN_FILENAME: &str = "antigravity-oauth-token";

/// Known native Antigravity CLI unified file-backed OAuth token filename (observed on 1.5.32+).
pub const NATIVE_OAUTH_UNIFIED_TOKEN_FILENAME: &str = "antigravity-oauth-token-unified";

/// Companion zero-byte session marker required by `agy 1.5.32+` alongside
/// [`NATIVE_OAUTH_UNIFIED_TOKEN_FILENAME`] for file-backed OAuth sign-in.
pub const NATIVE_OAUTH_UNIFIED_SESSION_FILENAME: &str = "antigravity-oauth-token-unified-session";

/// Supported native file-backed OAuth token filenames in preference order.
pub const NATIVE_OAUTH_TOKEN_FILENAMES: &[&str] = &[
    NATIVE_OAUTH_UNIFIED_TOKEN_FILENAME,
    NATIVE_OAUTH_TOKEN_FILENAME,
];

/// Candidate native Antigravity CLI app data directory override variable.
///
/// Only emitted by pre-start resolution when empirically proven by
/// [`probe_native_dir_isolation`] for the Session's actual `agy` binary.
pub const NATIVE_APP_DATA_DIR_ENV_KEY: &str = "ANTIGRAVITY_APP_DATA_DIR";

/// Candidate native Antigravity CLI `.gemini` directory override variable.
pub const NATIVE_GEMINI_DIR_ENV_KEY: &str = "ANTIGRAVITY_GEMINI_DIR";

/// Maximum allowed length of an account alias.
pub const MAX_ACCOUNT_ALIAS_LEN: usize = 64;

/// Maximum number of accounts returned in a single bounded list response.
pub const MAX_ACCOUNTS_LIST: usize = 128;

/// Maximum readable size of an opaque native credential file (256 KiB).
pub const MAX_CREDENTIAL_FILE_BYTES: usize = 256 * 1024;

/// Maximum readable size of an account `metadata.json` file (64 KiB).
pub const MAX_METADATA_FILE_BYTES: usize = 64 * 1024;

/// Explicit vendor API/ADC environment variables that conflict with managed
/// OAuth account selection.
pub const CONFLICTING_VENDOR_AUTH_KEYS: &[&str] = &[
    "GOOGLE_APPLICATION_CREDENTIALS",
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
];

static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Safe, redacted error returned by AGY account storage and selection.
///
/// Error messages never contain secret bytes, token hashes, or raw filesystem
/// paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountStoreError {
    InvalidAlias,
    InvalidPath,
    SymlinkDenied,
    OwnerMismatch,
    PermissionDenied,
    NotFound,
    AlreadyExists,
    ConflictingIdentity,
    AccountInUse,
    AccountRevoked,
    TransientOrMalformedCredential,
    ObsoleteCredentialGeneration,
    ConflictingVendorAuthConfig(String),
    IsolationUnsupported(String),
    SandboxUnavailable,
    ImportConsentRequired,
    LiveSwitchDenied,
    HostConflict(String),
    StorageError(String),
}

impl AccountStoreError {
    /// Stable machine-readable error code for protocol/MCP boundaries.
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidAlias => "invalid_agy_account_alias",
            Self::InvalidPath => "invalid_path",
            Self::SymlinkDenied => "symlink_denied",
            Self::OwnerMismatch => "owner_mismatch",
            Self::PermissionDenied => "permission_denied",
            Self::NotFound => "unknown_agy_account",
            Self::AlreadyExists => "agy_account_already_exists",
            Self::ConflictingIdentity => "conflicting_agy_account_identity",
            Self::AccountInUse => "agy_account_in_use",
            Self::AccountRevoked => "agy_account_revoked",
            Self::TransientOrMalformedCredential => "transient_or_malformed_credential",
            Self::ObsoleteCredentialGeneration => "obsolete_credential_generation",
            Self::ConflictingVendorAuthConfig(_) => "conflicting_vendor_auth_config",
            Self::IsolationUnsupported(_) => "agy_account_isolation_unsupported",
            Self::SandboxUnavailable => "sandbox_account_root_unavailable",
            Self::ImportConsentRequired => "agy_import_consent_required",
            Self::LiveSwitchDenied => "agy_live_account_switch_denied",
            Self::HostConflict(_) => "agy_account_host_conflict",
            Self::StorageError(_) => "agy_account_storage_error",
        }
    }
}

impl std::fmt::Display for AccountStoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidAlias => write!(
                f,
                "invalid_agy_account_alias: alias must match ^[a-z0-9][a-z0-9_-]{{0,63}}$"
            ),
            Self::InvalidPath => write!(f, "invalid_path: path must be absolute and contained"),
            Self::SymlinkDenied => write!(f, "symlink_denied: symlink or escape rejected"),
            Self::OwnerMismatch => {
                write!(f, "owner_mismatch: filesystem entry is not owned by current user")
            }
            Self::PermissionDenied => write!(f, "permission_denied: unsafe directory or file mode"),
            Self::NotFound => write!(
                f,
                "unknown_agy_account: account alias is not enrolled; enroll explicitly before selecting"
            ),
            Self::AlreadyExists => write!(f, "agy_account_already_exists"),
            Self::ConflictingIdentity => write!(
                f,
                "conflicting_agy_account_identity: existing account identity does not match"
            ),
            Self::AccountInUse => write!(
                f,
                "agy_account_in_use: cannot remove an account currently selected by an active Session"
            ),
            Self::AccountRevoked => {
                write!(f, "agy_account_revoked: selected account is revoked")
            }
            Self::TransientOrMalformedCredential => write!(
                f,
                "transient_or_malformed_credential: credential file is empty, partial, or exceeds size limit"
            ),
            Self::ObsoleteCredentialGeneration => write!(
                f,
                "obsolete_credential_generation: refusing to overwrite newer persisted credential with older source"
            ),
            Self::ConflictingVendorAuthConfig(detail) => {
                write!(f, "conflicting_vendor_auth_config: {detail}")
            }
            Self::IsolationUnsupported(detail) => {
                write!(f, "agy_account_isolation_unsupported: {detail}")
            }
            Self::SandboxUnavailable => write!(
                f,
                "sandbox_account_root_unavailable: plugin account root is not mapped into sandbox"
            ),
            Self::ImportConsentRequired => write!(
                f,
                "agy_import_consent_required: explicit opt-in consent is required before importing native credentials"
            ),
            Self::LiveSwitchDenied => write!(
                f,
                "agy_live_account_switch_denied: live credential swap is forbidden; restart or re-enter explicitly"
            ),
            Self::HostConflict(detail) => write!(f, "agy_account_host_conflict: {detail}"),
            Self::StorageError(detail) => write!(f, "agy_account_storage_error: {detail}"),
        }
    }
}

impl std::error::Error for AccountStoreError {}

/// Authentication kind recorded in account metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum AccountAuthKind {
    NativeOAuthFile,
}

/// Lifecycle state of a managed local AGY account.
///
/// Unknown, logged-out, or revoked states are never treated as authenticated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum AccountState {
    PendingLogin,
    Authenticated,
    LoggedOut,
    Revoked,
    Unknown,
}

/// Internal persisted metadata (`<data_dir>/accounts/<alias>/metadata.json`).
///
/// Never returned verbatim over protocol or MCP boundaries; convert via
/// [`AccountMetadata::to_summary`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct AccountMetadata {
    alias: String,
    auth_kind: AccountAuthKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    display_identity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    observed_cli_version: Option<String>,
    state: AccountState,
    credential_generation: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    credential_fingerprint_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    credential_mtime_unix_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    native_token_relpath: Option<String>,
    updated_at: String,
}

impl AccountMetadata {
    fn to_summary(&self, in_use: bool) -> AgyAccountSummary {
        AgyAccountSummary {
            alias: self.alias.clone(),
            auth_kind: self.auth_kind,
            state: self.state,
            display_identity: self.display_identity.clone(),
            observed_cli_version: self.observed_cli_version.clone(),
            credential_generation: self.credential_generation,
            in_use,
            updated_at: self.updated_at.clone(),
            account_id: None,
            aliases: vec![self.alias.clone()],
            inventory_state: None,
            credential_observation: None,
            verified_auth: None,
            provenance: None,
            acp_selection_support: None,
            identity_verified: None,
            last_observed_at: None,
        }
    }
}

/// Bounded, non-secret account metadata exposed over authorized AGY capability
/// surfaces (#5239 SC-04, extended compatibly in #5624).
///
/// Deliberately excludes raw token bytes, token hashes, and raw filesystem paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
pub struct AgyAccountSummary {
    pub alias: String,
    pub auth_kind: AccountAuthKind,
    pub state: AccountState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_identity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_cli_version: Option<String>,
    pub credential_generation: u64,
    pub in_use: bool,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inventory_state: Option<crate::account_manager::AccountInventoryState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_observation: Option<crate::account_manager::CredentialObservation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified_auth: Option<crate::account_manager::VerifiedAuthState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance: Option<crate::account_manager::AccountProvenanceCategory>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp_selection_support: Option<crate::account_manager::AcpSelectionSupport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity_verified: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_observed_at: Option<String>,
}

/// Validate a non-secret opaque AGY account alias.
///
/// Must be lowercase ASCII matching `^[a-z0-9][a-z0-9_-]{0,63}$`. Rejects path
/// separators, traversal segments, dots, uppercase, whitespace, and control
/// characters.
pub fn validate_account_alias(alias: &str) -> Result<String, AccountStoreError> {
    if alias.is_empty() || alias.len() > MAX_ACCOUNT_ALIAS_LEN {
        return Err(AccountStoreError::InvalidAlias);
    }
    let bytes = alias.as_bytes();
    let Some(&first) = bytes.first() else {
        return Err(AccountStoreError::InvalidAlias);
    };
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return Err(AccountStoreError::InvalidAlias);
    }
    if !bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-' || *b == b'_')
    {
        return Err(AccountStoreError::InvalidAlias);
    }
    Ok(alias.to_string())
}

fn validate_display_identity(identity: &str) -> Result<String, AccountStoreError> {
    let trimmed = identity.trim();
    if trimmed.is_empty() || trimmed.len() > 128 || trimmed.chars().any(char::is_control) {
        return Err(AccountStoreError::ConflictingIdentity);
    }
    Ok(trimmed.to_string())
}

pub(crate) fn current_euid() -> u32 {
    #[cfg(unix)]
    {
        // SAFETY: geteuid has no preconditions and never fails.
        unsafe { libc::geteuid() }
    }
    #[cfg(not(unix))]
    {
        0
    }
}

pub(crate) fn ensure_private_owned_dir(
    path: &Path,
    expected_uid: u32,
) -> Result<(), AccountStoreError> {
    if !path.is_absolute() {
        return Err(AccountStoreError::InvalidPath);
    }

    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(AccountStoreError::SymlinkDenied);
            }
            if !meta.is_dir() {
                return Err(AccountStoreError::InvalidPath);
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                let mut builder = fs::DirBuilder::new();
                builder.mode(0o700);
                match builder.create(path) {
                    Ok(()) => {}
                    Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(err) => {
                        return Err(AccountStoreError::StorageError(format!(
                            "create_dir failed: {}",
                            err.kind()
                        )));
                    }
                }
            }
            #[cfg(not(unix))]
            {
                fs::create_dir(path).map_err(|err| {
                    AccountStoreError::StorageError(format!("create_dir failed: {}", err.kind()))
                })?;
            }
        }
        Err(e) => {
            return Err(AccountStoreError::StorageError(format!(
                "stat failed: {}",
                e.kind()
            )));
        }
    }

    let meta = fs::symlink_metadata(path).map_err(|e| {
        AccountStoreError::StorageError(format!("post-create stat failed: {}", e.kind()))
    })?;
    if meta.file_type().is_symlink() {
        return Err(AccountStoreError::SymlinkDenied);
    }
    if !meta.is_dir() {
        return Err(AccountStoreError::InvalidPath);
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if meta.uid() != expected_uid {
            return Err(AccountStoreError::OwnerMismatch);
        }
        if meta.permissions().mode() & 0o077 != 0 {
            fs::set_permissions(path, fs::Permissions::from_mode(0o700))
                .map_err(|_| AccountStoreError::PermissionDenied)?;
        }
    }

    Ok(())
}

pub(crate) fn verify_existing_dir_no_follow(
    path: &Path,
    expected_uid: u32,
) -> Result<PathBuf, AccountStoreError> {
    if !path.is_absolute() {
        return Err(AccountStoreError::InvalidPath);
    }
    let meta = fs::symlink_metadata(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            AccountStoreError::NotFound
        } else {
            AccountStoreError::StorageError(format!("dir stat failed: {}", e.kind()))
        }
    })?;
    if meta.file_type().is_symlink() {
        return Err(AccountStoreError::SymlinkDenied);
    }
    if !meta.is_dir() {
        return Err(AccountStoreError::InvalidPath);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.uid() != expected_uid {
            return Err(AccountStoreError::OwnerMismatch);
        }
    }
    fs::canonicalize(path)
        .map_err(|e| AccountStoreError::StorageError(format!("canonicalize failed: {}", e.kind())))
}

/// Open a regular file without following symlinks, verifying owner UID and
/// bounding the number of bytes read.
pub(crate) fn read_regular_file_no_follow(
    path: &Path,
    expected_uid: u32,
    max_bytes: usize,
    reject_empty: bool,
) -> Result<(Vec<u8>, Option<u64>), AccountStoreError> {
    let symlink_meta = fs::symlink_metadata(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            AccountStoreError::NotFound
        } else {
            AccountStoreError::StorageError(format!("file stat failed: {}", e.kind()))
        }
    })?;
    if symlink_meta.file_type().is_symlink() {
        return Err(AccountStoreError::SymlinkDenied);
    }
    if !symlink_meta.is_file() {
        return Err(AccountStoreError::TransientOrMalformedCredential);
    }

    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }

    let file = opts.open(path).map_err(|e| {
        #[cfg(unix)]
        if e.raw_os_error() == Some(libc::ELOOP) {
            return AccountStoreError::SymlinkDenied;
        }
        if e.kind() == std::io::ErrorKind::NotFound {
            AccountStoreError::NotFound
        } else {
            AccountStoreError::StorageError(format!("open failed: {}", e.kind()))
        }
    })?;

    let meta = file
        .metadata()
        .map_err(|e| AccountStoreError::StorageError(format!("fstat failed: {}", e.kind())))?;
    if !meta.is_file() {
        return Err(AccountStoreError::TransientOrMalformedCredential);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.uid() != expected_uid {
            return Err(AccountStoreError::OwnerMismatch);
        }
    }

    let size = meta.len();
    if size > max_bytes as u64 {
        return Err(AccountStoreError::TransientOrMalformedCredential);
    }

    let mut buf = Vec::with_capacity(usize::try_from(size).unwrap_or(0));
    let mut limited = file.take((max_bytes as u64) + 1);
    limited
        .read_to_end(&mut buf)
        .map_err(|e| AccountStoreError::StorageError(format!("read failed: {}", e.kind())))?;

    if buf.len() > max_bytes {
        return Err(AccountStoreError::TransientOrMalformedCredential);
    }
    if reject_empty && buf.is_empty() {
        return Err(AccountStoreError::TransientOrMalformedCredential);
    }

    let mtime_ms = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));

    Ok((buf, mtime_ms))
}

pub(crate) fn atomic_write_private_file(
    dir: &Path,
    filename: &str,
    bytes: &[u8],
) -> Result<(), AccountStoreError> {
    let seq = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(".tmp-{}-{seq}", std::process::id());
    let tmp_path = dir.join(&tmp_name);
    let target_path = dir.join(filename);

    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }

    let mut file: File = opts.open(&tmp_path).map_err(|e| {
        AccountStoreError::StorageError(format!("create temp file failed: {}", e.kind()))
    })?;

    if let Err(e) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        let _ = fs::remove_file(&tmp_path);
        return Err(AccountStoreError::StorageError(format!(
            "write/sync temp file failed: {}",
            e.kind()
        )));
    }
    drop(file);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600));
    }

    if let Err(e) = fs::rename(&tmp_path, &target_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(AccountStoreError::StorageError(format!(
            "atomic rename failed: {}",
            e.kind()
        )));
    }

    Ok(())
}

pub(crate) fn resolve_source_token_files(
    authorized_source_root: &Path,
) -> Result<Vec<(&'static str, PathBuf)>, AccountStoreError> {
    let mut found = Vec::new();
    for &filename in NATIVE_OAUTH_TOKEN_FILENAMES {
        let candidate = authorized_source_root.join(filename);
        match fs::symlink_metadata(&candidate) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                return Err(AccountStoreError::StorageError(format!(
                    "source token stat failed: {}",
                    e.kind()
                )));
            }
            Ok(smeta) => {
                if smeta.file_type().is_symlink() {
                    return Err(AccountStoreError::SymlinkDenied);
                }
                found.push((filename, candidate));
            }
        }
    }
    Ok(found)
}

fn resolve_source_token_file(
    authorized_source_root: &Path,
) -> Result<Option<(&'static str, PathBuf)>, AccountStoreError> {
    Ok(resolve_source_token_files(authorized_source_root)?
        .into_iter()
        .next())
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// Plugin-owned store for local user-owned AGY OAuth credentials under
/// `ExtensionContext.data_dir` (`$NESSION_HOME/agent/plugins/agy/`) (#5239).
#[derive(Debug, Clone)]
pub struct AgyAccountStore {
    data_dir: PathBuf,
    expected_uid: u32,
}

impl AgyAccountStore {
    /// Open or initialize the account store under the host-injected `data_dir`.
    pub fn new(data_dir: PathBuf) -> Result<Self, AccountStoreError> {
        Self::with_expected_uid(data_dir, current_euid())
    }

    /// Construct a store with an explicit expected owner UID (used for
    /// deterministic mismatched-owner tests).
    pub fn with_expected_uid(
        data_dir: PathBuf,
        expected_uid: u32,
    ) -> Result<Self, AccountStoreError> {
        ensure_private_owned_dir(&data_dir, expected_uid)?;
        let accounts_root = data_dir.join("accounts");
        ensure_private_owned_dir(&accounts_root, expected_uid)?;
        let canonical_data = fs::canonicalize(&data_dir).map_err(|e| {
            AccountStoreError::StorageError(format!("canonicalize failed: {}", e.kind()))
        })?;
        let canonical_accounts = fs::canonicalize(&accounts_root).map_err(|e| {
            AccountStoreError::StorageError(format!("canonicalize failed: {}", e.kind()))
        })?;
        if canonical_accounts.parent() != Some(canonical_data.as_path()) {
            return Err(AccountStoreError::SymlinkDenied);
        }
        Ok(Self {
            data_dir,
            expected_uid,
        })
    }

    fn accounts_root(&self) -> PathBuf {
        self.data_dir.join("accounts")
    }

    fn verified_accounts_root(&self) -> Result<PathBuf, AccountStoreError> {
        let canonical_data = verify_existing_dir_no_follow(&self.data_dir, self.expected_uid)?;
        let canonical_accounts =
            verify_existing_dir_no_follow(&self.accounts_root(), self.expected_uid)?;
        if canonical_accounts.parent() != Some(canonical_data.as_path()) {
            return Err(AccountStoreError::SymlinkDenied);
        }
        Ok(canonical_accounts)
    }

    fn verified_account_dir(&self, alias: &str) -> Result<PathBuf, AccountStoreError> {
        let alias = validate_account_alias(alias)?;
        let canonical_accounts = self.verified_accounts_root()?;
        let dir = self.accounts_root().join(&alias);
        let canonical_dir = verify_existing_dir_no_follow(&dir, self.expected_uid)?;
        if canonical_dir.parent() != Some(canonical_accounts.as_path()) {
            return Err(AccountStoreError::SymlinkDenied);
        }
        Ok(canonical_dir)
    }

    fn read_metadata(&self, account_dir: &Path) -> Result<AccountMetadata, AccountStoreError> {
        let meta_path = account_dir.join("metadata.json");
        let (bytes, _) = read_regular_file_no_follow(
            &meta_path,
            self.expected_uid,
            MAX_METADATA_FILE_BYTES,
            true,
        )?;
        serde_json::from_slice(&bytes)
            .map_err(|_| AccountStoreError::StorageError("corrupt metadata.json".to_string()))
    }

    fn write_metadata(
        &self,
        account_dir: &Path,
        meta: &AccountMetadata,
    ) -> Result<(), AccountStoreError> {
        let json = serde_json::to_vec_pretty(meta).map_err(|_| {
            AccountStoreError::StorageError("serialize metadata failed".to_string())
        })?;
        atomic_write_private_file(account_dir, "metadata.json", &json)
    }

    /// Explicitly enroll an account alias, creating its private (`0700`) root
    /// and `native/` directory in `PendingLogin` state.
    ///
    /// Idempotent when the alias is already enrolled with a compatible identity;
    /// fails with [`AccountStoreError::ConflictingIdentity`] if an existing
    /// verified `display_identity` disagrees.
    pub fn enroll_account(
        &self,
        alias: &str,
        display_identity: Option<&str>,
        observed_cli_version: Option<&str>,
    ) -> Result<AgyAccountSummary, AccountStoreError> {
        let alias = validate_account_alias(alias)?;
        let clean_identity = match display_identity {
            Some(id) => Some(validate_display_identity(id)?),
            None => None,
        };

        let canonical_accounts = self.verified_accounts_root()?;
        let account_dir = self.accounts_root().join(&alias);
        ensure_private_owned_dir(&account_dir, self.expected_uid)?;
        let canonical_account = fs::canonicalize(&account_dir).map_err(|e| {
            AccountStoreError::StorageError(format!("canonicalize failed: {}", e.kind()))
        })?;
        if canonical_account.parent() != Some(canonical_accounts.as_path()) {
            return Err(AccountStoreError::SymlinkDenied);
        }

        let native_dir = account_dir.join("native");
        ensure_private_owned_dir(&native_dir, self.expected_uid)?;
        let canonical_native = fs::canonicalize(&native_dir).map_err(|e| {
            AccountStoreError::StorageError(format!("canonicalize failed: {}", e.kind()))
        })?;
        if canonical_native.parent() != Some(canonical_account.as_path()) {
            return Err(AccountStoreError::SymlinkDenied);
        }

        let meta_path = account_dir.join("metadata.json");
        if meta_path.exists() || fs::symlink_metadata(&meta_path).is_ok() {
            let mut existing = self.read_metadata(&account_dir)?;
            if existing.alias != alias {
                return Err(AccountStoreError::ConflictingIdentity);
            }
            if let Some(ref new_id) = clean_identity {
                if let Some(ref old_id) = existing.display_identity {
                    if old_id != new_id {
                        return Err(AccountStoreError::ConflictingIdentity);
                    }
                } else {
                    existing.display_identity = Some(new_id.clone());
                }
            }
            if let Some(ver) = observed_cli_version {
                existing.observed_cli_version = Some(ver.to_string());
            }
            existing.updated_at = Utc::now().to_rfc3339();
            self.write_metadata(&account_dir, &existing)?;
            return Ok(existing.to_summary(false));
        }

        let meta = AccountMetadata {
            alias,
            auth_kind: AccountAuthKind::NativeOAuthFile,
            display_identity: clean_identity,
            observed_cli_version: observed_cli_version.map(ToString::to_string),
            state: AccountState::PendingLogin,
            credential_generation: 0,
            credential_fingerprint_sha256: None,
            credential_mtime_unix_ms: None,
            native_token_relpath: None,
            updated_at: Utc::now().to_rfc3339(),
        };
        self.write_metadata(&account_dir, &meta)?;
        Ok(meta.to_summary(false))
    }

    /// Reconcile an enrolled account from an authorized local native auth root
    /// (for example an isolated account `native/` directory or an authorized
    /// Session's native auth directory).
    ///
    /// - Handles initial token creation, atomic replacement, and refresh.
    /// - Preserves stable account alias and identity across token refreshes.
    /// - Transitions missing token on a previously `Authenticated` account to
    ///   `LoggedOut` without deleting the account.
    /// - Rejects symlinks, symlink escapes, mismatched owner UID, empty/partial
    ///   files, oversized files, conflicting identity, and obsolete-generation
    ///   rewrites without exposing secret bytes.
    pub fn reconcile_account_from_native_root(
        &self,
        alias: &str,
        authorized_source_root: &Path,
        expected_display_identity: Option<&str>,
        observed_cli_version: Option<&str>,
    ) -> Result<AgyAccountSummary, AccountStoreError> {
        let alias = validate_account_alias(alias)?;
        let account_dir = self.verified_account_dir(&alias)?;
        let mut meta = self.read_metadata(&account_dir)?;
        if meta.alias != alias {
            return Err(AccountStoreError::ConflictingIdentity);
        }

        if let Some(new_id) = expected_display_identity {
            let clean = validate_display_identity(new_id)?;
            if let Some(ref existing_id) = meta.display_identity {
                if existing_id != &clean {
                    return Err(AccountStoreError::ConflictingIdentity);
                }
            } else {
                meta.display_identity = Some(clean);
            }
        }

        let canonical_source_root =
            verify_existing_dir_no_follow(authorized_source_root, self.expected_uid)?;
        let Some((token_filename, source_token_path)) =
            resolve_source_token_file(authorized_source_root)?
        else {
            // Logout is distinct from explicit account deletion.
            if meta.state == AccountState::Authenticated {
                meta.state = AccountState::LoggedOut;
                meta.updated_at = Utc::now().to_rfc3339();
                self.write_metadata(&account_dir, &meta)?;
            }
            return Ok(meta.to_summary(false));
        };

        let canonical_source_token =
            fs::canonicalize(&source_token_path).map_err(|_| AccountStoreError::SymlinkDenied)?;
        if canonical_source_token.parent() != Some(canonical_source_root.as_path()) {
            return Err(AccountStoreError::SymlinkDenied);
        }

        let (token_bytes, source_mtime_ms) = read_regular_file_no_follow(
            &source_token_path,
            self.expected_uid,
            MAX_CREDENTIAL_FILE_BYTES,
            true,
        )?;

        let fingerprint = sha256_hex(&token_bytes);
        let native_dir = account_dir.join("native");
        ensure_private_owned_dir(&native_dir, self.expected_uid)?;
        let canonical_native = verify_existing_dir_no_follow(&native_dir, self.expected_uid)?;
        if canonical_native.parent() != Some(account_dir.as_path()) {
            return Err(AccountStoreError::SymlinkDenied);
        }

        let changed = meta.credential_fingerprint_sha256.as_deref() != Some(fingerprint.as_str())
            || meta.native_token_relpath.as_deref() != Some(token_filename);
        if changed {
            // Do not allow an older/obsolete token file to overwrite a newer
            // persisted generation.
            if let (Some(prev_ms), Some(src_ms)) = (meta.credential_mtime_unix_ms, source_mtime_ms)
            {
                if meta.credential_generation > 0 && src_ms < prev_ms {
                    return Err(AccountStoreError::ObsoleteCredentialGeneration);
                }
            }

            let target_token_path = native_dir.join(token_filename);
            let same_file = fs::canonicalize(&target_token_path)
                .ok()
                .is_some_and(|p| p == canonical_source_token);

            if !same_file {
                atomic_write_private_file(&native_dir, token_filename, &token_bytes)?;
            } else {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ =
                        fs::set_permissions(&target_token_path, fs::Permissions::from_mode(0o600));
                }
            }
            if token_filename == NATIVE_OAUTH_UNIFIED_TOKEN_FILENAME {
                atomic_write_private_file(&native_dir, NATIVE_OAUTH_UNIFIED_SESSION_FILENAME, b"")?;
            }

            meta.credential_generation = meta.credential_generation.saturating_add(1);
            meta.credential_fingerprint_sha256 = Some(fingerprint);
            meta.credential_mtime_unix_ms = source_mtime_ms;
            meta.native_token_relpath = Some(token_filename.to_string());
        }

        if meta.state != AccountState::Revoked {
            meta.state = AccountState::Authenticated;
        }
        if let Some(ver) = observed_cli_version {
            meta.observed_cli_version = Some(ver.to_string());
        }
        meta.updated_at = Utc::now().to_rfc3339();
        self.write_metadata(&account_dir, &meta)?;
        Ok(meta.to_summary(false))
    }

    /// Startup/resume reconciliation across all enrolled accounts under
    /// `<data_dir>/accounts/` (idempotent).
    pub fn reconcile_all_persisted(
        &self,
        active_aliases: &BTreeSet<String>,
    ) -> Result<Vec<AgyAccountSummary>, AccountStoreError> {
        let canonical_accounts = self.verified_accounts_root()?;
        let entries = fs::read_dir(&canonical_accounts).map_err(|e| {
            AccountStoreError::StorageError(format!("read accounts dir failed: {}", e.kind()))
        })?;

        let mut aliases = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|e| {
                AccountStoreError::StorageError(format!("dir entry failed: {}", e.kind()))
            })?;
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            if validate_account_alias(name_str).is_err() {
                continue;
            }
            aliases.push(name_str.to_string());
        }
        aliases.sort();
        aliases.truncate(MAX_ACCOUNTS_LIST);

        let mut summaries = Vec::with_capacity(aliases.len());
        for alias in aliases {
            let account_dir = self.verified_account_dir(&alias)?;
            let native_dir = account_dir.join("native");
            let mut summary = if native_dir.is_dir() {
                self.reconcile_account_from_native_root(&alias, &native_dir, None, None)?
            } else {
                self.read_metadata(&account_dir)?.to_summary(false)
            };
            summary.in_use = active_aliases.contains(&summary.alias);
            summaries.push(summary);
        }
        Ok(summaries)
    }

    /// List bounded non-secret account summaries.
    pub fn list_accounts(
        &self,
        active_aliases: &BTreeSet<String>,
    ) -> Result<Vec<AgyAccountSummary>, AccountStoreError> {
        let canonical_accounts = self.verified_accounts_root()?;
        let entries = fs::read_dir(&canonical_accounts).map_err(|e| {
            AccountStoreError::StorageError(format!("read accounts dir failed: {}", e.kind()))
        })?;

        let mut aliases = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|e| {
                AccountStoreError::StorageError(format!("dir entry failed: {}", e.kind()))
            })?;
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            if validate_account_alias(name_str).is_err() {
                continue;
            }
            aliases.push(name_str.to_string());
        }
        aliases.sort();
        aliases.truncate(MAX_ACCOUNTS_LIST);

        let mut out = Vec::with_capacity(aliases.len());
        for alias in aliases {
            let dir = self.verified_account_dir(&alias)?;
            let meta = self.read_metadata(&dir)?;
            out.push(meta.to_summary(active_aliases.contains(&alias)));
        }
        Ok(out)
    }

    /// Look up one enrolled account's bounded non-secret summary.
    pub fn get_account(
        &self,
        alias: &str,
        active_aliases: &BTreeSet<String>,
    ) -> Result<Option<AgyAccountSummary>, AccountStoreError> {
        let alias = validate_account_alias(alias)?;
        let dir = match self.verified_account_dir(&alias) {
            Ok(d) => d,
            Err(AccountStoreError::NotFound) => return Ok(None),
            Err(e) => return Err(e),
        };
        let meta = self.read_metadata(&dir)?;
        Ok(Some(meta.to_summary(active_aliases.contains(&alias))))
    }

    /// Return the verified private (`0700`) `native/` directory for an enrolled
    /// non-revoked account.
    pub fn account_native_dir(&self, alias: &str) -> Result<PathBuf, AccountStoreError> {
        let alias = validate_account_alias(alias)?;
        let account_dir = self.verified_account_dir(&alias)?;
        let meta = self.read_metadata(&account_dir)?;
        if meta.state == AccountState::Revoked {
            return Err(AccountStoreError::AccountRevoked);
        }
        let native_dir = account_dir.join("native");
        ensure_private_owned_dir(&native_dir, self.expected_uid)?;
        let canonical_native = verify_existing_dir_no_follow(&native_dir, self.expected_uid)?;
        if canonical_native.parent() != Some(account_dir.as_path()) {
            return Err(AccountStoreError::SymlinkDenied);
        }
        Ok(canonical_native)
    }

    /// Stage an enrolled `Authenticated` account's persisted native OAuth token
    /// into an isolated private (`0700`) runtime directory (`0600` file) with
    /// full owner-UID, no-symlink (`O_NOFOLLOW`), and canonical containment
    /// verification.
    ///
    /// Fails closed if the account is unknown, revoked, logged out, pending
    /// login, or missing a valid persisted token. Never exposes raw token bytes
    /// in return values or errors.
    pub fn stage_verified_token_into_isolated_dir(
        &self,
        alias: &str,
        target_dir: &Path,
    ) -> Result<&'static str, AccountStoreError> {
        let alias = validate_account_alias(alias)?;
        let account_dir = self.verified_account_dir(&alias)?;
        let meta = self.read_metadata(&account_dir)?;
        if meta.state == AccountState::Revoked {
            return Err(AccountStoreError::AccountRevoked);
        }
        if meta.state != AccountState::Authenticated {
            return Err(AccountStoreError::TransientOrMalformedCredential);
        }
        let native_dir = self.account_native_dir(&alias)?;
        let Some((token_filename, source_token_path)) = resolve_source_token_file(&native_dir)?
        else {
            return Err(AccountStoreError::NotFound);
        };
        let canonical_source_token =
            fs::canonicalize(&source_token_path).map_err(|_| AccountStoreError::SymlinkDenied)?;
        if canonical_source_token.parent() != Some(native_dir.as_path()) {
            return Err(AccountStoreError::SymlinkDenied);
        }
        let (token_bytes, _) = read_regular_file_no_follow(
            &source_token_path,
            self.expected_uid,
            MAX_CREDENTIAL_FILE_BYTES,
            true,
        )?;
        ensure_private_owned_dir(target_dir, self.expected_uid)?;
        let canonical_target = verify_existing_dir_no_follow(target_dir, self.expected_uid)?;
        atomic_write_private_file(&canonical_target, token_filename, &token_bytes)?;
        if token_filename == NATIVE_OAUTH_UNIFIED_TOKEN_FILENAME {
            atomic_write_private_file(
                &canonical_target,
                NATIVE_OAUTH_UNIFIED_SESSION_FILENAME,
                b"",
            )?;
        }
        Ok(token_filename)
    }

    /// Explicitly remove an enrolled account.
    ///
    /// Refuses removal if `alias` is currently selected/in-use by an active
    /// Session. Never touches other accounts or shared native `$HOME` files.
    pub fn remove_account(
        &self,
        alias: &str,
        active_aliases: &BTreeSet<String>,
    ) -> Result<(), AccountStoreError> {
        let alias = validate_account_alias(alias)?;
        if active_aliases.contains(&alias) {
            return Err(AccountStoreError::AccountInUse);
        }
        let account_dir = self.verified_account_dir(&alias)?;
        fs::remove_dir_all(&account_dir).map_err(|e| {
            AccountStoreError::StorageError(format!("remove account dir failed: {}", e.kind()))
        })?;
        Ok(())
    }
}

/// Empirical result of probing whether an `agy` binary supports isolated
/// per-account auth roots via native directory ENV variables without changing
/// `HOME` (#5239 SC-03 / SC-05).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativeIsolationSupport {
    /// Binary empirically proved that bare `agy` honors `env_var` while leaving
    /// `$HOME/.gemini` untouched.
    Supported {
        env_var: &'static str,
        version: Option<String>,
    },
    /// Binary did not prove isolated directory ENV support (e.g. `agy 1.5.28`,
    /// where bare `agy` ignores `ANTIGRAVITY_APP_DATA_DIR` / `ANTIGRAVITY_GEMINI_DIR`
    /// and writes under `$HOME/.gemini/antigravity-cli/`).
    Unsupported {
        version: Option<String>,
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct BinaryFingerprint {
    path: PathBuf,
    len: u64,
    mtime_ms: Option<u64>,
}

/// In-memory cache of empirical [`probe_native_dir_isolation`] results keyed by
/// `(binary_path, file_size, mtime)` so repeated Session creations do not
/// re-spawn probe processes while immediately invalidating on binary updates.
#[derive(Debug, Default)]
pub struct IsolationProbeCache {
    entries: Mutex<BTreeMap<BinaryFingerprint, NativeIsolationSupport>>,
}

impl IsolationProbeCache {
    pub fn probe(&self, binary_path: &Path) -> NativeIsolationSupport {
        let key = binary_fingerprint(binary_path);
        if let Some(ref k) = key {
            if let Ok(guard) = self.entries.lock() {
                if let Some(cached) = guard.get(k) {
                    return cached.clone();
                }
            }
        }
        let result = probe_native_dir_isolation(binary_path);
        if let Some(k) = key {
            if let Ok(mut guard) = self.entries.lock() {
                if guard.len() >= 32 {
                    guard.clear();
                }
                guard.insert(k, result.clone());
            }
        }
        result
    }
}

fn binary_fingerprint(path: &Path) -> Option<BinaryFingerprint> {
    let meta = fs::metadata(path).ok()?;
    let mtime_ms = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
    Some(BinaryFingerprint {
        path: path.to_path_buf(),
        len: meta.len(),
        mtime_ms,
    })
}

/// Empirically probe whether `binary_path` supports isolated per-account auth
/// directories via `ANTIGRAVITY_APP_DATA_DIR` without rewriting `HOME` (#5239).
///
/// Runs strictly in a disposable temporary root (`tempfile::tempdir()`), never
/// touches real `$HOME` or real credentials, never uses credentials, and
/// enforces [`PROBE_TIMEOUT`] and [`PROBE_MAX_OUTPUT_BYTES`].
pub fn probe_native_dir_isolation(binary_path: &Path) -> NativeIsolationSupport {
    let Ok(temp_root) = tempfile::tempdir() else {
        return NativeIsolationSupport::Unsupported {
            version: None,
            reason: "failed to allocate disposable probe directory".to_string(),
        };
    };

    let probe_home = temp_root.path().join("home");
    let probe_app_data = temp_root.path().join("app_data");
    let probe_gemini = temp_root.path().join("gemini");
    if fs::create_dir_all(&probe_home).is_err()
        || fs::create_dir_all(&probe_app_data).is_err()
        || fs::create_dir_all(&probe_gemini).is_err()
    {
        return NativeIsolationSupport::Unsupported {
            version: None,
            reason: "failed to initialize disposable probe directories".to_string(),
        };
    }

    let path_env = binary_path
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();

    let version = run_bounded_sync_probe(
        binary_path,
        &["--version"],
        &probe_home,
        &probe_app_data,
        &probe_gemini,
        &path_env,
    )
    .ok()
    .and_then(|out| parse_version_output(&out));

    let status_out = match run_bounded_sync_probe(
        binary_path,
        &["login", "--status"],
        &probe_home,
        &probe_app_data,
        &probe_gemini,
        &path_env,
    ) {
        Ok(out) => out,
        Err(reason) => {
            return NativeIsolationSupport::Unsupported { version, reason };
        }
    };

    // If the binary wrote anything under disposable $HOME/.gemini, it ignored
    // the directory override ENV variables.
    if probe_home.join(".gemini").exists() {
        return NativeIsolationSupport::Unsupported {
            version,
            reason: "bare agy wrote under $HOME/.gemini despite directory override ENV".to_string(),
        };
    }

    // Proof of isolation requires positive empirical evidence that the binary
    // used `probe_app_data`: either it touched a file/entry inside
    // `probe_app_data` OR its bounded `login --status` output explicitly
    // reported the isolated `probe_app_data` path.
    let app_data_touched = fs::read_dir(&probe_app_data)
        .ok()
        .is_some_and(|mut it| it.next().is_some());
    let canonical_app_data = fs::canonicalize(&probe_app_data).unwrap_or(probe_app_data.clone());
    let reports_isolated_root = status_out.contains(&probe_app_data.to_string_lossy().to_string())
        || status_out.contains(&canonical_app_data.to_string_lossy().to_string());

    if app_data_touched || reports_isolated_root {
        NativeIsolationSupport::Supported {
            env_var: NATIVE_APP_DATA_DIR_ENV_KEY,
            version,
        }
    } else {
        NativeIsolationSupport::Unsupported {
            version,
            reason: "bare agy did not prove ANTIGRAVITY_APP_DATA_DIR isolation in signed-out probe"
                .to_string(),
        }
    }
}

fn run_bounded_sync_probe(
    binary_path: &Path,
    args: &[&str],
    probe_home: &Path,
    probe_app_data: &Path,
    probe_gemini: &Path,
    path_env: &str,
) -> Result<String, String> {
    let mut cmd = Command::new(binary_path);
    cmd.args(args)
        .env_clear()
        .env("HOME", probe_home)
        .env("PATH", path_env)
        .env("AGY_CLI_FORCE_FILE_TOKEN_STORAGE", "1")
        .env(NATIVE_APP_DATA_DIR_ENV_KEY, probe_app_data)
        .env(NATIVE_GEMINI_DIR_ENV_KEY, probe_gemini)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("probe spawn failed: {}", e.kind()))?;

    let deadline = Instant::now() + PROBE_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_status)) => break,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("probe timed out".to_string());
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => {
                let _ = child.kill();
                return Err(format!("probe wait failed: {}", e.kind()));
            }
        }
    }

    let mut combined = Vec::new();
    if let Some(mut stdout) = child.stdout.take() {
        let _ = stdout
            .by_ref()
            .take(PROBE_MAX_OUTPUT_BYTES as u64)
            .read_to_end(&mut combined);
    }
    if combined.len() < PROBE_MAX_OUTPUT_BYTES {
        if let Some(stderr) = child.stderr.take() {
            let remaining = (PROBE_MAX_OUTPUT_BYTES - combined.len()) as u64;
            let _ = stderr.take(remaining).read_to_end(&mut combined);
        }
    }

    Ok(String::from_utf8_lossy(&combined).to_string())
}

/// Detect explicit vendor auth configuration conflicts in a Session's resolved
/// environment before applying managed `NESSION_AGY_ACCOUNT` selection (#5239).
pub fn detect_vendor_auth_conflict(
    effective_env: &BTreeMap<String, String>,
    user_overlay_keys: &[String],
) -> Result<(), AccountStoreError> {
    if let Some(val) = effective_env.get("AGY_CLI_FORCE_FILE_TOKEN_STORAGE") {
        let lower = val.trim().to_ascii_lowercase();
        if lower.is_empty() || lower == "0" || lower == "false" || lower == "no" || lower == "off" {
            return Err(AccountStoreError::ConflictingVendorAuthConfig(
                "AGY_CLI_FORCE_FILE_TOKEN_STORAGE is disabled while NESSION_AGY_ACCOUNT is selected"
                    .to_string(),
            ));
        }
    }

    for key in CONFLICTING_VENDOR_AUTH_KEYS {
        if effective_env
            .get(*key)
            .is_some_and(|v| !v.trim().is_empty())
        {
            return Err(AccountStoreError::ConflictingVendorAuthConfig(format!(
                "{key} conflicts with managed OAuth account selection"
            )));
        }
    }

    for key in user_overlay_keys {
        if key == NATIVE_APP_DATA_DIR_ENV_KEY || key == NATIVE_GEMINI_DIR_ENV_KEY {
            return Err(AccountStoreError::ConflictingVendorAuthConfig(format!(
                "explicit user override of {key} conflicts with managed NESSION_AGY_ACCOUNT selection"
            )));
        }
    }

    Ok(())
}
