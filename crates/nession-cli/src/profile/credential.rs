//! The independent client credential store (#4682).
//!
//! Secrets never live in the profile TOML, in argv for the credential
//! commands, in output, logs, errors, backups or diagnostic receipts. This
//! module is the one owner of client credential bytes:
//!
//! - **OS credential store preferred.** macOS Keychain, Windows Credential
//!   Manager and Linux Secret Service through `keyring`. A credential is
//!   stored under service [`KEYRING_SERVICE`] and **account = the profile's
//!   own name**. Availability is probed through the reserved read-only
//!   `__nession_availability_probe__` account, which is never a write target
//!   and cannot be a profile name (#4791).
//! - **Verified writes.** A store operation addresses only the profile account
//!   and reads it back before publishing profile metadata. Failures restore the
//!   previous credential state; a backend switch removes the old profile-owned
//!   record only after the new one is verified and published.
//! - **Private file fallback.** `client-credentials/<name>.toml` (0600) in a
//!   0700 directory, used when no OS store is available — or when the operator
//!   selects it with `NESSION_CREDENTIAL_STORE=file`.
//! - **No silent downgrade.** The backend that holds a credential is recorded
//!   in the profile metadata ([`super::CredentialBackendKind`]). Reading a
//!   credential whose recorded backend is now unavailable is a hard error,
//!   never a quiet read of a different store. A recorded or explicitly
//!   selected keychain that refuses access is surfaced. For `auto`,
//!   `keyring`'s `NoStorageAccess` state (some absent or locked session
//!   stores) takes the documented file fallback and prints a note; other
//!   backend failures are surfaced.
//!
//! Every record binds the secret to the profile's canonical endpoint; a
//! mismatch at resolution time refuses the connection.

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;

use super::store::{StoreLocation, StoreWriter};
use super::{canonical_endpoint, CredentialBackendKind, CredentialState};

/// The OS credential store service name for client profile credentials.
pub const KEYRING_SERVICE: &str = "nession-cli";

/// Operator override of the credential backend selection.
pub const CREDENTIAL_STORE_ENV: &str = "NESSION_CREDENTIAL_STORE";

/// A credential bound to one profile and its canonical endpoint.
///
/// `Debug` is redacted: this value must never reach a log or error sentence.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CredentialRecord {
    pub endpoint: String,
    pub token: String,
}

impl std::fmt::Debug for CredentialRecord {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CredentialRecord")
            .field("endpoint", &self.endpoint)
            .field("token", &"<redacted>")
            .finish()
    }
}

impl CredentialRecord {
    pub fn new(endpoint: &str, token: &str) -> Self {
        Self {
            endpoint: canonical_endpoint(endpoint),
            token: token.to_string(),
        }
    }

    /// Whether this credential is bound to `endpoint` (canonically).
    pub fn matches_endpoint(&self, endpoint: &str) -> bool {
        self.endpoint == canonical_endpoint(endpoint)
    }
}

/// Which backend a credential operation should use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendChoice {
    /// OS store when available, private file otherwise.
    Auto,
    File,
    Keychain,
}

impl BackendChoice {
    /// Read [`CREDENTIAL_STORE_ENV`]; an unknown value is refused, not guessed.
    pub fn from_env() -> Result<Self> {
        match std::env::var(CREDENTIAL_STORE_ENV) {
            Ok(value) => match value.trim().to_ascii_lowercase().as_str() {
                "" | "auto" => Ok(Self::Auto),
                "file" => Ok(Self::File),
                "keychain" | "os" => Ok(Self::Keychain),
                other => bail!(
                    "invalid {CREDENTIAL_STORE_ENV} value {other:?}; expected auto, file or keychain"
                ),
            },
            Err(std::env::VarError::NotPresent) => Ok(Self::Auto),
            Err(error) => Err(error).context(format!("invalid {CREDENTIAL_STORE_ENV}")),
        }
    }
}

/// Read the credential a profile references, from its recorded backend.
///
/// An unavailable recorded backend is a hard error (no silent downgrade); an
/// absent entry is `None` (the reference is stale and resolution refuses).
pub async fn get_bound(
    loc: &StoreLocation,
    profile: &str,
    kind: CredentialBackendKind,
) -> Result<Option<CredentialRecord>> {
    get_bound_with(loc, profile, kind, &SystemKeychain).await
}

async fn get_bound_with(
    loc: &StoreLocation,
    profile: &str,
    kind: CredentialBackendKind,
    keychain: &dyn KeychainStore,
) -> Result<Option<CredentialRecord>> {
    profile_account(profile)?;
    read_record(loc, profile, kind, keychain).await
}

/// Store a new credential for an existing profile.
///
/// The backend is selected by capability only; every operation addresses the
/// profile's own account. The write is read back and compared before the
/// profile metadata is published. A failure restores the previous credential
/// state and reports an explicit error; a backend switch removes the old
/// owned record only after the new one is verified and published.
pub async fn set_for_profile(
    loc: &StoreLocation,
    profile: &str,
    token: &str,
    choice: BackendChoice,
) -> Result<CredentialSetOutcome> {
    set_for_profile_with(loc, profile, token, choice, &SystemKeychain).await
}

/// The outcome of one verified credential store operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialSetOutcome {
    pub kind: CredentialBackendKind,
    /// The profile already referenced a credential before this operation.
    pub rotated: bool,
    /// The canonical endpoint the record was actually bound to under the
    /// store lock (which may differ from a pre-prompt inspection).
    pub endpoint: String,
}

async fn set_for_profile_with(
    loc: &StoreLocation,
    profile: &str,
    token: &str,
    choice: BackendChoice,
    keychain: &dyn KeychainStore,
) -> Result<CredentialSetOutcome> {
    profile_account(profile)?;
    let writer = StoreWriter::begin(loc)?;
    let file = writer.file().cloned().ok_or_else(|| {
        anyhow::anyhow!(
            "unknown profile {profile:?}: no client connection store at {}",
            loc.config_path().display()
        )
    })?;
    let entry = file.profiles.get(profile).cloned().ok_or_else(|| {
        anyhow::anyhow!(
            "unknown profile {profile:?}; run `nession profile list` to see the stored profiles"
        )
    })?;
    let rotated = entry.credential_ref.is_some();
    let record = CredentialRecord::new(&entry.server_url, token);

    // Capture the previous value so a failed verification or metadata
    // publication can restore it. An unreadable recorded backend is a hard
    // error: replacing bytes we cannot inspect would be an unverifiable
    // ownership boundary.
    let previous = match entry.credential_backend {
        Some(kind) => Some((
            kind,
            read_record(loc, profile, kind, keychain)
                .await
                .with_context(|| {
                    format!(
                        "cannot read the credential profile {profile:?} currently references; \
                         refusing to overwrite it. Restore the recorded {} backend, or clear \
                         the reference with `nession profile credential clear {profile}` and \
                         set a new credential.",
                        kind.label()
                    )
                })?,
        )),
        None => None,
    };

    // Selection errors happen before any write, so the previous state is
    // untouched. Once a write is attempted, a failure may still have mutated
    // bytes; restore the captured previous state instead of leaving an
    // unverified record live in the account.
    let selected = select(choice, keychain).await?;
    let kind = selected.kind();
    if let Err(error) = write_record(loc, profile, &record, &selected, keychain).await {
        let rollback = rollback_credential(loc, profile, kind, previous.as_ref(), keychain).await;
        return Err(store_failure(
            format!(
                "the {} write for profile {profile:?} failed ({error:#}), so nothing was \
                 published.",
                kind.label()
            ),
            rollback,
        ));
    }

    match read_record(loc, profile, kind, keychain).await {
        Ok(Some(stored)) if stored == record => {}
        Ok(_) => {
            let rollback =
                rollback_credential(loc, profile, kind, previous.as_ref(), keychain).await;
            return Err(store_failure(
                format!(
                    "the {} write for profile {profile:?} could not be verified by a read back of\
                     the profile account: the stored record did not match the requested \
                     credential, so nothing was published.",
                    kind.label()
                ),
                rollback,
            ));
        }
        Err(error) => {
            let rollback =
                rollback_credential(loc, profile, kind, previous.as_ref(), keychain).await;
            return Err(store_failure(
                format!(
                    "the {} write for profile {profile:?} could not be verified by a read back of\
                     the profile account ({error:#}), so nothing was published.",
                    kind.label()
                ),
                rollback,
            ));
        }
    }

    let mut updated = file;
    let Some(updated_entry) = updated.profiles.get_mut(profile) else {
        let rollback = rollback_credential(loc, profile, kind, previous.as_ref(), keychain).await;
        return Err(store_failure(
            format!(
                "profile {profile:?} disappeared while its credential was being stored; nothing \
                 was published."
            ),
            rollback,
        ));
    };
    if canonical_endpoint(&updated_entry.server_url) != record.endpoint {
        let rollback = rollback_credential(loc, profile, kind, previous.as_ref(), keychain).await;
        return Err(store_failure(
            format!(
                "the endpoint of profile {profile:?} changed while its credential was being \
                 stored; nothing was published."
            ),
            rollback,
        ));
    }
    updated_entry.credential_ref = Some(profile.to_string());
    updated_entry.credential_backend = Some(kind);
    updated_entry.no_auth = false;

    if let Err(error) = writer.commit(updated) {
        let rollback = rollback_credential(loc, profile, kind, previous.as_ref(), keychain).await;
        return Err(store_failure(
            format!(
                "the credential metadata for profile {profile:?} was not published ({error:#})."
            ),
            rollback,
        ));
    }

    if let Some((old_kind, old_record)) = previous {
        if old_kind != kind && old_record.is_some() {
            delete_bound_with(loc, profile, old_kind, keychain)
                .await
                .with_context(|| {
                    format!(
                        "the new credential for profile {profile:?} was stored, verified and \
                         published, but deleting the previous {} credential failed; it is now \
                         unreferenced. Remove it with that backend's own tooling (OS credential \
                         store service `{KEYRING_SERVICE}`, account = the profile name; or the \
                         private credential file) after restoring access.",
                        old_kind.label()
                    )
                })?;
        }
    }

    Ok(CredentialSetOutcome {
        kind,
        rotated,
        endpoint: record.endpoint.clone(),
    })
}

/// Delete a credential from its recorded backend (owned, unreferenced bytes).
pub async fn delete_bound(
    loc: &StoreLocation,
    profile: &str,
    kind: CredentialBackendKind,
) -> Result<()> {
    delete_bound_with(loc, profile, kind, &SystemKeychain).await
}

async fn delete_bound_with(
    loc: &StoreLocation,
    profile: &str,
    kind: CredentialBackendKind,
    keychain: &dyn KeychainStore,
) -> Result<()> {
    let account = profile_account(profile)?;
    match kind {
        CredentialBackendKind::File => FileBackend::new(loc).delete(account).await,
        CredentialBackendKind::Keychain => keychain.delete(account).await,
    }
}

/// The reserved account used only to probe OS-store availability.
///
/// It can never be a profile name (`validate_profile_name` requires an
/// alphanumeric first character), so the probe identity and profile accounts
/// are disjoint namespaces.
const PROBE_ACCOUNT: &str = "__nession_availability_probe__";

/// The read-only result of probing the OS credential store.
#[derive(Debug, Clone, PartialEq, Eq)]
enum KeychainProbe {
    /// The store is usable and holds no reserved probe entry.
    Available,
    /// The store is usable and a legacy reserved probe entry is present.
    EntryPresent,
    /// No backend exists in this platform/session: the file fallback.
    Absent,
    /// A backend exists but refused access: never a silent downgrade.
    Access(String),
}

/// The OS-store operations the credential owner depends on.
///
/// Real operations address `KEYRING_SERVICE` + account. Tests inject a
/// deterministic store to assert exact account traces, injected failures and
/// rollback behavior without touching a user's OS credential store.
#[async_trait::async_trait]
trait KeychainStore: Send + Sync {
    async fn probe(&self) -> KeychainProbe;
    async fn get(&self, account: &str) -> Result<Option<CredentialRecord>>;
    async fn set(&self, account: &str, record: &CredentialRecord) -> Result<()>;
    async fn delete(&self, account: &str) -> Result<()>;
    /// Delete only the reserved probe account; `true` when it existed.
    async fn delete_probe(&self) -> Result<bool>;
}

/// The real OS credential store.
struct SystemKeychain;

fn profile_account(profile: &str) -> Result<&str> {
    if profile == PROBE_ACCOUNT {
        bail!(
            "the reserved OS credential store probe account {PROBE_ACCOUNT:?} is never a \
             credential target; use the profile's own name"
        );
    }
    Ok(profile)
}

fn keyring_entry(account: &str) -> Result<keyring::Entry> {
    keyring::Entry::new(KEYRING_SERVICE, account)
        .context("failed to address the OS credential store")
}

/// Decode one OS-store record without ever echoing its bytes.
fn decode_os_credential(blob: &str) -> Result<CredentialRecord> {
    serde_json::from_str(blob).map_err(|_| {
        anyhow::anyhow!(
            "the OS credential store entry for this profile is malformed; reconfigure it with \
             `nession profile credential set`"
        )
    })
}

#[async_trait::async_trait]
impl KeychainStore for SystemKeychain {
    /// Probe availability by reading only the reserved account; the probe is
    /// never a write target.
    async fn probe(&self) -> KeychainProbe {
        tokio::task::spawn_blocking(|| {
            let entry = match keyring_entry(PROBE_ACCOUNT) {
                Ok(entry) => entry,
                Err(error) => return KeychainProbe::Access(error.to_string()),
            };
            match entry.get_password() {
                Ok(_) => KeychainProbe::EntryPresent,
                Err(keyring::Error::NoEntry) => KeychainProbe::Available,
                Err(keyring::Error::NoStorageAccess(_)) => KeychainProbe::Absent,
                Err(error) => KeychainProbe::Access(error.to_string()),
            }
        })
        .await
        .unwrap_or_else(|error| KeychainProbe::Access(error.to_string()))
    }

    async fn get(&self, account: &str) -> Result<Option<CredentialRecord>> {
        let entry = keyring_entry(account)?;
        let blob = tokio::task::spawn_blocking(move || entry.get_password())
            .await
            .context("the OS credential store task failed")?;
        match blob {
            Ok(blob) => {
                let record = decode_os_credential(&blob)?;
                Ok(Some(record))
            }
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(keyring::Error::NoStorageAccess(_)) => {
                bail!("the OS credential store is not available in this session")
            }
            Err(error) => bail!("the OS credential store refused access: {error}"),
        }
    }

    async fn set(&self, account: &str, record: &CredentialRecord) -> Result<()> {
        let blob = serde_json::to_string(record).context("failed to encode the credential")?;
        let entry = keyring_entry(account)?;
        tokio::task::spawn_blocking(move || entry.set_password(&blob))
            .await
            .context("the OS credential store task failed")?
            .context("the OS credential store refused to store the credential")?;
        Ok(())
    }

    async fn delete(&self, account: &str) -> Result<()> {
        let entry = keyring_entry(account)?;
        let result = tokio::task::spawn_blocking(move || entry.delete_credential())
            .await
            .context("the OS credential store task failed")?;
        match result {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => {
                bail!("the OS credential store refused to delete the credential: {error}")
            }
        }
    }

    async fn delete_probe(&self) -> Result<bool> {
        let entry = keyring_entry(PROBE_ACCOUNT)?;
        let result = tokio::task::spawn_blocking(move || entry.delete_credential())
            .await
            .context("the OS credential store task failed")?;
        match result {
            Ok(()) => Ok(true),
            Err(keyring::Error::NoEntry) => Ok(false),
            Err(error) => {
                bail!("the OS credential store refused to delete the reserved probe entry: {error}")
            }
        }
    }
}

enum SelectedBackend {
    File,
    Keychain,
}

impl SelectedBackend {
    fn kind(&self) -> CredentialBackendKind {
        match self {
            Self::File => CredentialBackendKind::File,
            Self::Keychain => CredentialBackendKind::Keychain,
        }
    }
}

/// Select the backend for a new credential. `Auto` probes the OS store once:
/// an absent backend falls back to the private file; an access failure does
/// not. The selected identity is always the caller's profile account.
async fn select(choice: BackendChoice, keychain: &dyn KeychainStore) -> Result<SelectedBackend> {
    match choice {
        BackendChoice::File => Ok(SelectedBackend::File),
        BackendChoice::Keychain => Ok(SelectedBackend::Keychain),
        BackendChoice::Auto => match keychain.probe().await {
            KeychainProbe::Available | KeychainProbe::EntryPresent => Ok(SelectedBackend::Keychain),
            KeychainProbe::Absent => Ok(SelectedBackend::File),
            KeychainProbe::Access(message) => bail!(
                "the OS credential store refused access ({message}); refusing to silently \
                 downgrade to file storage. Restore access, or set \
                 {CREDENTIAL_STORE_ENV}=file to choose the private file store explicitly."
            ),
        },
    }
}

async fn read_record(
    loc: &StoreLocation,
    profile: &str,
    kind: CredentialBackendKind,
    keychain: &dyn KeychainStore,
) -> Result<Option<CredentialRecord>> {
    match kind {
        CredentialBackendKind::File => FileBackend::new(loc).get(profile).await,
        CredentialBackendKind::Keychain => keychain.get(profile).await.map_err(|error| {
            error.context(format!(
                "the OS credential store holding profile {profile:?} is unavailable or \
                 refused access; refusing to fall back to another store. Restore access, \
                 or reconfigure with `nession profile credential set {profile}`."
            ))
        }),
    }
}

async fn write_record(
    loc: &StoreLocation,
    profile: &str,
    record: &CredentialRecord,
    backend: &SelectedBackend,
    keychain: &dyn KeychainStore,
) -> Result<()> {
    let account = profile_account(profile)?;
    match backend {
        SelectedBackend::File => FileBackend::new(loc).set(account, record).await,
        SelectedBackend::Keychain => keychain.set(account, record).await,
    }
}

async fn set_bound_with(
    loc: &StoreLocation,
    profile: &str,
    record: &CredentialRecord,
    choice: BackendChoice,
    keychain: &dyn KeychainStore,
) -> Result<CredentialBackendKind> {
    let selected = select(choice, keychain).await?;
    write_record(loc, profile, record, &selected, keychain).await?;
    Ok(selected.kind())
}

fn choice_for(kind: CredentialBackendKind) -> BackendChoice {
    match kind {
        CredentialBackendKind::File => BackendChoice::File,
        CredentialBackendKind::Keychain => BackendChoice::Keychain,
    }
}

/// Restore the state that existed before an unsuccessful store operation.
///
/// A previously referenced record is written back to its recorded backend; if
/// the previous reference had no bytes (or none existed), the new bytes are
/// deleted. The new backend's account is removed when it differs from the
/// restored backend.
async fn rollback_credential(
    loc: &StoreLocation,
    profile: &str,
    new_kind: CredentialBackendKind,
    previous: Option<&(CredentialBackendKind, Option<CredentialRecord>)>,
    keychain: &dyn KeychainStore,
) -> Result<()> {
    match previous {
        Some((old_kind, Some(old_record))) => {
            set_bound_with(loc, profile, old_record, choice_for(*old_kind), keychain)
                .await
                .context("restoring the previous credential failed")?;
            if *old_kind != new_kind {
                delete_bound_with(loc, profile, new_kind, keychain)
                    .await
                    .context("removing the unverified new-backend credential failed")?;
            }
            Ok(())
        }
        _ => delete_bound_with(loc, profile, new_kind, keychain)
            .await
            .context("removing the unverified credential failed"),
    }
}

fn store_failure(message: String, rollback: Result<()>) -> anyhow::Error {
    match rollback {
        Ok(()) => anyhow::anyhow!(
            "{message} The previous credential state (or the unset state) was restored; \
             re-run `nession profile credential set` when the cause is resolved."
        ),
        Err(rollback) => rollback.context(format!(
            "{message} Restoring the previous credential state also failed, so the profile may \
             reference a missing or older credential; reconfigure it with `nession profile \
             credential set`."
        )),
    }
}

/// What the explicit legacy-probe cleanup observed and did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyProbeReport {
    /// Whether an OS credential store was reachable for inspection.
    pub available: bool,
    /// Whether the reserved probe entry was present before this call.
    pub present: bool,
    /// Whether this call deleted the reserved probe entry.
    pub deleted: bool,
    /// Profiles whose metadata records a keychain reference; they may need a
    /// token re-entered after an affected installation is repaired.
    pub keychain_profiles: Vec<String>,
}

/// Inspect or delete the reserved legacy probe entry.
///
/// This never reads, migrates, copies or assigns the probe bytes to a profile.
/// With `confirm == false` it is a read-only report. Profile metadata,
/// selection and every other credential account are never touched.
pub async fn cleanup_legacy_probe(loc: &StoreLocation, confirm: bool) -> Result<LegacyProbeReport> {
    cleanup_legacy_probe_with(loc, confirm, &SystemKeychain).await
}

async fn cleanup_legacy_probe_with(
    loc: &StoreLocation,
    confirm: bool,
    keychain: &dyn KeychainStore,
) -> Result<LegacyProbeReport> {
    let file = crate::profile::store::load(loc)?;
    let keychain_profiles = file
        .as_ref()
        .map(|file| {
            file.profiles
                .iter()
                .filter(|(_, entry)| {
                    entry.credential_state()
                        == CredentialState::Bound(CredentialBackendKind::Keychain)
                })
                .map(|(name, _)| name.clone())
                .collect()
        })
        .unwrap_or_default();
    if let Some(file) = &file {
        for (name, entry) in &file.profiles {
            if name == PROBE_ACCOUNT || entry.credential_ref.as_deref() == Some(PROBE_ACCOUNT) {
                bail!(
                    "refusing to clean the reserved probe entry: profile {name:?} claims the \
                     reserved account, which is not a valid ownership state"
                );
            }
        }
    }
    match keychain.probe().await {
        KeychainProbe::Absent => Ok(LegacyProbeReport {
            available: false,
            present: false,
            deleted: false,
            keychain_profiles,
        }),
        KeychainProbe::Access(message) => bail!(
            "the OS credential store refused access ({message}); no probe entry was inspected \
             or deleted. Restore access and re-run."
        ),
        KeychainProbe::Available => Ok(LegacyProbeReport {
            available: true,
            present: false,
            deleted: false,
            keychain_profiles,
        }),
        KeychainProbe::EntryPresent if !confirm => Ok(LegacyProbeReport {
            available: true,
            present: true,
            deleted: false,
            keychain_profiles,
        }),
        KeychainProbe::EntryPresent => {
            let deleted = keychain.delete_probe().await.context(
                "the OS credential store refused to delete the reserved probe entry; profile \
                 metadata and other credentials were not touched",
            )?;
            // A concurrent removal between probe and delete means there is
            // nothing left to delete; do not report it as still present.
            Ok(LegacyProbeReport {
                available: true,
                present: deleted,
                deleted,
                keychain_profiles,
            })
        }
    }
}

/// The private file fallback: one 0600 TOML record per profile in a 0700
/// directory under the installation home.
struct FileBackend {
    dir: PathBuf,
}

impl FileBackend {
    fn new(loc: &StoreLocation) -> Self {
        Self {
            dir: nession_common::paths::client_credentials_dir_under(&loc.home),
        }
    }

    fn path(&self, profile: &str) -> PathBuf {
        self.dir.join(format!("{profile}.toml"))
    }

    fn ensure_private_dir(&self) -> Result<()> {
        if !self.dir.exists() {
            fs::create_dir_all(&self.dir)
                .with_context(|| format!("failed to create {}", self.dir.display()))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&self.dir, fs::Permissions::from_mode(0o700))
                    .with_context(|| format!("failed to restrict {}", self.dir.display()))?;
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&self.dir)
                .with_context(|| format!("failed to stat {}", self.dir.display()))?
                .permissions()
                .mode();
            if mode & 0o777 != 0o700 {
                bail!(
                    "the credential directory {} is not private (mode {:o}); refusing to use \
                     it. Set it to 0700 explicitly.",
                    self.dir.display(),
                    mode & 0o777
                );
            }
        }
        Ok(())
    }

    async fn get(&self, profile: &str) -> Result<Option<CredentialRecord>> {
        let path = self.path(profile);
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(error).with_context(|| {
                    format!("failed to read the credential file {}", path.display())
                });
            }
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path)
                .with_context(|| format!("failed to stat {}", path.display()))?
                .permissions()
                .mode();
            if mode & 0o777 != 0o600 {
                bail!(
                    "the credential file {} is not private (mode {:o}); refusing to read it. \
                     Set it to 0600 explicitly.",
                    path.display(),
                    mode & 0o777
                );
            }
        }
        let record: CredentialRecord = toml::from_str(&text).map_err(|_| {
            anyhow::anyhow!(
                "the credential file {} is malformed; reconfigure it with \
                 `nession profile credential set {profile}`",
                path.display()
            )
        })?;
        Ok(Some(record))
    }

    async fn set(&self, profile: &str, record: &CredentialRecord) -> Result<()> {
        self.ensure_private_dir()?;
        let path = self.path(profile);
        let text = toml::to_string_pretty(record).context("failed to encode the credential")?;
        let temp = path.with_extension("toml.tmp");
        let mut options = OpenOptions::new();
        options.create(true).write(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(&temp)
            .with_context(|| format!("failed to create {}", temp.display()))?;
        file.write_all(text.as_bytes())
            .with_context(|| format!("failed to write {}", temp.display()))?;
        file.sync_all()
            .with_context(|| format!("failed to sync {}", temp.display()))?;
        drop(file);
        fs::rename(&temp, &path)
            .with_context(|| format!("failed to publish {}", path.display()))?;
        Ok(())
    }

    async fn delete(&self, profile: &str) -> Result<()> {
        match fs::remove_file(self.path(profile)) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error).context("failed to delete the credential file"),
        }
    }
}

/// Read a credential from the prompt (TTY, masked) or stdin (`--stdin`).
///
/// The secret never travels as argv. An empty credential is refused: explicit
/// no-auth is a profile setting, not an empty secret.
pub async fn read_secret(profile: &str, stdin: bool) -> Result<String> {
    let raw = if stdin {
        let mut line = String::new();
        std::io::stdin()
            .read_line(&mut line)
            .context("failed to read the credential from stdin")?;
        line
    } else {
        if !std::io::IsTerminal::is_terminal(&std::io::stdin()) {
            bail!(
                "stdin is not a terminal; pass --stdin to pipe the credential for profile \
                 {profile:?} (for example from a password manager)"
            );
        }
        rpassword::prompt_password(format!("Credential for profile {profile:?}: "))
            .context("failed to read the credential from the terminal")?
    };
    let token = raw.trim_end_matches(['\n', '\r']).to_string();
    if token.trim().is_empty() {
        bail!(
            "an empty credential is refused; for a Server without authentication use \
             `nession profile set {profile} --no-auth`"
        );
    }
    Ok(token)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::store;
    use std::collections::BTreeMap;
    use std::path::Path;
    use std::sync::Mutex;

    fn location(dir: &Path) -> StoreLocation {
        StoreLocation {
            home: dir.to_path_buf(),
            read_only: false,
        }
    }

    fn add_profile(loc: &StoreLocation, name: &str, url: &str) {
        store::mutate(loc, |file| {
            file.profiles.insert(
                name.to_string(),
                crate::profile::ProfileEntry {
                    server_url: url.to_string(),
                    credential_ref: None,
                    credential_backend: None,
                    no_auth: false,
                },
            );
            if file.current_profile.is_none() {
                file.current_profile = Some(name.to_string());
            }
            Ok(())
        })
        .unwrap();
    }

    fn bind_keychain(loc: &StoreLocation, name: &str) {
        store::mutate(loc, |file| {
            let entry = file.profiles.get_mut(name).unwrap();
            entry.credential_ref = Some(name.to_string());
            entry.credential_backend = Some(CredentialBackendKind::Keychain);
            entry.no_auth = false;
            Ok(())
        })
        .unwrap();
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum Op {
        Probe,
        Get(String),
        Set(String),
        Delete(String),
        DeleteProbe,
    }

    #[derive(Default)]
    struct FakeState {
        entries: BTreeMap<String, CredentialRecord>,
        probe: Option<KeychainProbe>,
        ops: Vec<Op>,
        corrupt_readback: bool,
        tampered_next_get: bool,
        fail_get_after_set: bool,
        fail_next_get: bool,
        fail_set: bool,
        fail_set_after_insert: bool,
        fail_delete: bool,
        delete_probe_reports_absent: bool,
        on_set: Option<Box<dyn Fn() + Send + Sync>>,
    }

    /// A deterministic, inspectable OS-store stand-in.
    ///
    /// This exercises the real selection/address/verification code with exact
    /// account traces; it is not a claim of native Keychain behavior.
    struct FakeKeychain {
        state: Mutex<FakeState>,
    }

    impl FakeKeychain {
        fn new() -> Self {
            Self {
                state: Mutex::new(FakeState::default()),
            }
        }

        fn with_probe_token(token: &str) -> Self {
            let mut state = FakeState {
                probe: Some(KeychainProbe::EntryPresent),
                ..FakeState::default()
            };
            state.entries.insert(
                PROBE_ACCOUNT.to_string(),
                CredentialRecord::new("ws://legacy/ws", token),
            );
            Self {
                state: Mutex::new(state),
            }
        }

        fn record(&self, account: &str) -> Option<CredentialRecord> {
            self.state.lock().unwrap().entries.get(account).cloned()
        }

        fn ops(&self) -> Vec<Op> {
            self.state.lock().unwrap().ops.clone()
        }

        fn configure(&self, change: impl FnOnce(&mut FakeState)) {
            change(&mut self.state.lock().unwrap());
        }
    }

    #[async_trait::async_trait]
    impl KeychainStore for FakeKeychain {
        async fn probe(&self) -> KeychainProbe {
            let mut state = self.state.lock().unwrap();
            state.ops.push(Op::Probe);
            state.probe.clone().unwrap_or(KeychainProbe::Available)
        }

        async fn get(&self, account: &str) -> Result<Option<CredentialRecord>> {
            let mut state = self.state.lock().unwrap();
            state.ops.push(Op::Get(account.to_string()));
            if state.fail_next_get {
                state.fail_next_get = false;
                bail!("injected OS credential read failure");
            }
            if state.tampered_next_get {
                state.tampered_next_get = false;
                return Ok(Some(CredentialRecord::new(
                    "ws://tampered/ws",
                    "tampered-readback",
                )));
            }
            Ok(state.entries.get(account).cloned())
        }

        async fn set(&self, account: &str, record: &CredentialRecord) -> Result<()> {
            let mut state = self.state.lock().unwrap();
            state.ops.push(Op::Set(account.to_string()));
            if state.fail_set {
                bail!("injected OS credential write failure");
            }
            state.entries.insert(account.to_string(), record.clone());
            if state.fail_set_after_insert {
                bail!("injected OS credential write failure after insert");
            }
            if state.corrupt_readback {
                state.tampered_next_get = true;
            }
            if state.fail_get_after_set {
                state.fail_next_get = true;
            }
            if let Some(hook) = state.on_set.take() {
                hook();
            }
            Ok(())
        }

        async fn delete(&self, account: &str) -> Result<()> {
            let mut state = self.state.lock().unwrap();
            state.ops.push(Op::Delete(account.to_string()));
            if state.fail_delete {
                bail!("injected OS credential delete failure");
            }
            state.entries.remove(account);
            Ok(())
        }

        async fn delete_probe(&self) -> Result<bool> {
            let mut state = self.state.lock().unwrap();
            state.ops.push(Op::DeleteProbe);
            if state.fail_delete {
                bail!("injected OS credential delete failure");
            }
            state.entries.remove(PROBE_ACCOUNT);
            if state.delete_probe_reports_absent {
                state.probe = Some(KeychainProbe::Available);
                return Ok(false);
            }
            let present = state.probe == Some(KeychainProbe::EntryPresent);
            state.probe = Some(KeychainProbe::Available);
            Ok(present)
        }
    }

    fn keychain_account_was_never_written(fake: &FakeKeychain) -> bool {
        fake.ops().iter().all(|op| match op {
            Op::Set(account) | Op::Delete(account) => account != PROBE_ACCOUNT,
            Op::Probe | Op::Get(_) | Op::DeleteProbe => true,
        })
    }

    #[tokio::test]
    async fn explicit_keychain_and_auto_address_the_profile_and_never_write_the_probe() {
        for choice in [BackendChoice::Keychain, BackendChoice::Auto] {
            let dir = tempfile::tempdir().unwrap();
            let loc = location(dir.path());
            let fake = FakeKeychain::with_probe_token("legacy-probe-canary");
            add_profile(&loc, "home", "ws://home/ws");

            let outcome = set_for_profile_with(&loc, "home", "home-canary", choice, &fake)
                .await
                .unwrap();
            assert_eq!(outcome.kind, CredentialBackendKind::Keychain);
            assert!(!outcome.rotated);

            let stored = fake.record("home").expect("profile account written");
            assert_eq!(stored.token, "home-canary");
            assert_eq!(stored.endpoint, canonical_endpoint("ws://home/ws"));
            assert_eq!(
                fake.record(PROBE_ACCOUNT).unwrap().token,
                "legacy-probe-canary",
                "the probe entry is never a credential target"
            );
            assert!(
                keychain_account_was_never_written(&fake),
                "the probe account must never be set or deleted: {:?}",
                fake.ops()
            );
            assert!(
                fake.ops().contains(&Op::Get("home".to_string())),
                "the write must be read back at the profile account: {:?}",
                fake.ops()
            );

            let meta = store::load(&loc).unwrap().unwrap();
            let entry = &meta.profiles["home"];
            assert_eq!(
                entry.credential_backend,
                Some(CredentialBackendKind::Keychain)
            );
            assert_eq!(entry.credential_ref.as_deref(), Some("home"));
        }
    }

    #[tokio::test]
    async fn two_profiles_keep_distinct_canaries_across_rotation_and_clear() {
        let dir = tempfile::tempdir().unwrap();
        let loc = location(dir.path());
        let fake = FakeKeychain::new();
        add_profile(&loc, "home", "ws://shared/ws");
        add_profile(&loc, "work", "ws://shared/ws");

        set_for_profile_with(&loc, "home", "home-canary", BackendChoice::Keychain, &fake)
            .await
            .unwrap();
        set_for_profile_with(&loc, "work", "work-canary", BackendChoice::Keychain, &fake)
            .await
            .unwrap();
        assert_eq!(fake.record("home").unwrap().token, "home-canary");
        assert_eq!(fake.record("work").unwrap().token, "work-canary");

        set_for_profile_with(&loc, "home", "home-rotated", BackendChoice::Keychain, &fake)
            .await
            .unwrap();
        assert_eq!(fake.record("home").unwrap().token, "home-rotated");
        assert_eq!(
            fake.record("work").unwrap().token,
            "work-canary",
            "rotating one profile must not touch another profile's account"
        );

        delete_bound_with(&loc, "home", CredentialBackendKind::Keychain, &fake)
            .await
            .unwrap();
        assert!(fake.record("home").is_none());
        assert_eq!(fake.record("work").unwrap().token, "work-canary");
        assert_eq!(
            fake.record(PROBE_ACCOUNT),
            None,
            "no probe entry is created by profile operations"
        );
    }

    #[tokio::test]
    async fn an_unverified_write_is_rolled_back_and_never_published() {
        let dir = tempfile::tempdir().unwrap();
        let loc = location(dir.path());
        let fake = FakeKeychain::new();
        fake.configure(|state| state.corrupt_readback = true);
        add_profile(&loc, "home", "ws://home/ws");

        let error =
            set_for_profile_with(&loc, "home", "new-canary", BackendChoice::Keychain, &fake)
                .await
                .unwrap_err();
        let text = format!("{error:#}");
        assert!(
            text.contains("read back") || text.contains("verified"),
            "{text}"
        );
        assert!(
            fake.record("home").is_none(),
            "an unverified write must be removed"
        );
        let meta = store::load(&loc).unwrap().unwrap();
        assert_eq!(meta.profiles["home"].credential_backend, None);
        assert_eq!(meta.profiles["home"].credential_ref, None);
    }

    #[tokio::test]
    async fn a_failed_readback_restores_the_previous_credential() {
        let dir = tempfile::tempdir().unwrap();
        let loc = location(dir.path());
        let fake = FakeKeychain::new();
        add_profile(&loc, "home", "ws://home/ws");
        set_for_profile_with(&loc, "home", "old-canary", BackendChoice::Keychain, &fake)
            .await
            .unwrap();
        fake.configure(|state| state.corrupt_readback = true);

        let error =
            set_for_profile_with(&loc, "home", "new-canary", BackendChoice::Keychain, &fake)
                .await
                .unwrap_err();
        assert!(format!("{error:#}").contains("read back"), "{error:#}");
        assert_eq!(
            fake.record("home").unwrap().token,
            "old-canary",
            "the previous valid credential must be restored"
        );
        let meta = store::load(&loc).unwrap().unwrap();
        assert_eq!(
            meta.profiles["home"].credential_backend,
            Some(CredentialBackendKind::Keychain)
        );
    }

    #[tokio::test]
    async fn an_injected_readback_error_restores_the_previous_credential() {
        let dir = tempfile::tempdir().unwrap();
        let loc = location(dir.path());
        let fake = FakeKeychain::new();
        add_profile(&loc, "home", "ws://home/ws");
        set_for_profile_with(&loc, "home", "old-canary", BackendChoice::Keychain, &fake)
            .await
            .unwrap();
        fake.configure(|state| state.fail_get_after_set = true);

        let error =
            set_for_profile_with(&loc, "home", "new-canary", BackendChoice::Keychain, &fake)
                .await
                .unwrap_err();
        assert!(format!("{error:#}").contains("read back"), "{error:#}");
        assert_eq!(fake.record("home").unwrap().token, "old-canary");
    }

    #[tokio::test]
    async fn an_injected_write_failure_publishes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let loc = location(dir.path());
        let fake = FakeKeychain::new();
        fake.configure(|state| state.fail_set = true);
        add_profile(&loc, "home", "ws://home/ws");

        let error =
            set_for_profile_with(&loc, "home", "new-canary", BackendChoice::Keychain, &fake)
                .await
                .unwrap_err();
        assert!(format!("{error:#}").contains("injected OS credential write failure"));
        let meta = store::load(&loc).unwrap().unwrap();
        assert_eq!(meta.profiles["home"].credential_backend, None);
        assert_eq!(meta.profiles["home"].credential_ref, None);
    }

    #[tokio::test]
    async fn an_injected_partial_write_restores_the_previous_credential() {
        let dir = tempfile::tempdir().unwrap();
        let loc = location(dir.path());
        let fake = FakeKeychain::new();
        add_profile(&loc, "home", "ws://home/ws");
        set_for_profile_with(&loc, "home", "old-canary", BackendChoice::Keychain, &fake)
            .await
            .unwrap();
        fake.configure(|state| state.fail_set_after_insert = true);

        let error =
            set_for_profile_with(&loc, "home", "new-canary", BackendChoice::Keychain, &fake)
                .await
                .unwrap_err();
        assert!(
            format!("{error:#}").contains("write") || format!("{error:#}").contains("restor"),
            "{error:#}"
        );
        assert_eq!(
            fake.record("home").unwrap().token,
            "old-canary",
            "a write that mutated bytes before failing must be rolled back"
        );
        let meta = store::load(&loc).unwrap().unwrap();
        assert_eq!(
            meta.profiles["home"].credential_backend,
            Some(CredentialBackendKind::Keychain)
        );
    }

    #[tokio::test]
    async fn a_metadata_commit_failure_restores_the_previous_credential() {
        let dir = tempfile::tempdir().unwrap();
        let loc = location(dir.path());
        let fake = FakeKeychain::new();
        add_profile(&loc, "home", "ws://home/ws");
        set_for_profile_with(&loc, "home", "old-canary", BackendChoice::Keychain, &fake)
            .await
            .unwrap();

        // Make the store's atomic publish path unusable.
        let blocker = loc.config_path().with_extension("toml.tmp");
        std::fs::create_dir(&blocker).unwrap();
        let error =
            set_for_profile_with(&loc, "home", "new-canary", BackendChoice::Keychain, &fake)
                .await
                .unwrap_err();
        let text = format!("{error:#}");
        assert!(
            text.contains("restor") || text.contains("previous"),
            "{text}"
        );
        assert_eq!(
            fake.record("home").unwrap().token,
            "old-canary",
            "the previous credential must survive an unpublished metadata change"
        );
        let meta = store::load(&loc).unwrap().unwrap();
        assert_eq!(
            meta.profiles["home"].credential_backend,
            Some(CredentialBackendKind::Keychain)
        );
        std::fs::remove_dir(&blocker).unwrap();
    }

    #[tokio::test]
    async fn an_endpoint_change_during_the_write_is_not_published() {
        let dir = tempfile::tempdir().unwrap();
        let loc = location(dir.path());
        let fake = FakeKeychain::new();
        add_profile(&loc, "home", "ws://home/ws");
        let store_path = loc.config_path();
        fake.configure(move |state| {
            state.on_set = Some(Box::new(move || {
                let text = std::fs::read_to_string(&store_path).unwrap();
                let edited = text.replace("ws://home/ws", "ws://changed/ws");
                std::fs::write(&store_path, edited).unwrap();
            }));
        });

        let error =
            set_for_profile_with(&loc, "home", "new-canary", BackendChoice::Keychain, &fake)
                .await
                .unwrap_err();
        assert!(format!("{error:#}").contains("changed"), "{error:#}");
        assert!(
            fake.record("home").is_none(),
            "the credential for the old endpoint must not survive"
        );
        let meta = store::load(&loc).unwrap().unwrap();
        assert_eq!(meta.profiles["home"].server_url, "ws://changed/ws");
        assert_eq!(meta.profiles["home"].credential_backend, None);
    }

    #[tokio::test]
    async fn a_backend_switch_cleans_only_the_owned_old_record_after_publish() {
        let dir = tempfile::tempdir().unwrap();
        let loc = location(dir.path());
        let fake = FakeKeychain::new();
        add_profile(&loc, "home", "ws://home/ws");
        add_profile(&loc, "work", "ws://work/ws");
        set_for_profile_with(&loc, "home", "home-file", BackendChoice::File, &fake)
            .await
            .unwrap();
        set_for_profile_with(&loc, "work", "work-file", BackendChoice::File, &fake)
            .await
            .unwrap();
        let home_file =
            nession_common::paths::client_credentials_dir_under(dir.path()).join("home.toml");
        let work_file =
            nession_common::paths::client_credentials_dir_under(dir.path()).join("work.toml");
        assert!(home_file.exists());

        set_for_profile_with(
            &loc,
            "home",
            "home-keychain",
            BackendChoice::Keychain,
            &fake,
        )
        .await
        .unwrap();
        assert_eq!(fake.record("home").unwrap().token, "home-keychain");
        assert!(!home_file.exists(), "the switch deletes the owned old file");
        assert!(work_file.exists(), "another profile is never deleted");

        set_for_profile_with(&loc, "home", "home-file-again", BackendChoice::File, &fake)
            .await
            .unwrap();
        assert!(
            fake.record("home").is_none(),
            "the switch deletes the owned old keychain account"
        );
        assert_eq!(
            fake.record("work"),
            None,
            "the other profile never lived in the keychain"
        );
        let loaded = get_bound_with(&loc, "home", CredentialBackendKind::File, &fake)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(loaded.token, "home-file-again");
        let work = get_bound_with(&loc, "work", CredentialBackendKind::File, &fake)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(work.token, "work-file");
    }

    #[tokio::test]
    async fn a_failed_switch_to_keychain_restores_the_file_and_removes_the_new_record() {
        let dir = tempfile::tempdir().unwrap();
        let loc = location(dir.path());
        let fake = FakeKeychain::new();
        add_profile(&loc, "home", "ws://home/ws");
        set_for_profile_with(&loc, "home", "old-file", BackendChoice::File, &fake)
            .await
            .unwrap();
        fake.configure(|state| state.corrupt_readback = true);

        let error = set_for_profile_with(&loc, "home", "new", BackendChoice::Keychain, &fake)
            .await
            .unwrap_err();
        assert!(format!("{error:#}").contains("read back"), "{error:#}");
        assert!(
            fake.record("home").is_none(),
            "the unverified new-backend record is removed"
        );
        let restored = get_bound_with(&loc, "home", CredentialBackendKind::File, &fake)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(restored.token, "old-file");
        let meta = store::load(&loc).unwrap().unwrap();
        assert_eq!(
            meta.profiles["home"].credential_backend,
            Some(CredentialBackendKind::File)
        );
    }

    #[tokio::test]
    async fn a_failed_switch_to_file_restores_the_keychain_and_removes_the_new_file() {
        let dir = tempfile::tempdir().unwrap();
        let loc = location(dir.path());
        let fake = FakeKeychain::new();
        add_profile(&loc, "home", "ws://home/ws");
        set_for_profile_with(&loc, "home", "old-keychain", BackendChoice::Keychain, &fake)
            .await
            .unwrap();
        let blocker = loc.config_path().with_extension("toml.tmp");
        std::fs::create_dir(&blocker).unwrap();

        let error = set_for_profile_with(&loc, "home", "new", BackendChoice::File, &fake)
            .await
            .unwrap_err();
        std::fs::remove_dir(&blocker).unwrap();
        assert!(format!("{error:#}").contains("not published"), "{error:#}");
        assert_eq!(fake.record("home").unwrap().token, "old-keychain");
        let file =
            nession_common::paths::client_credentials_dir_under(dir.path()).join("home.toml");
        assert!(!file.exists(), "the unverified new file is removed");
        let meta = store::load(&loc).unwrap().unwrap();
        assert_eq!(
            meta.profiles["home"].credential_backend,
            Some(CredentialBackendKind::Keychain)
        );
    }

    #[tokio::test]
    async fn a_failed_old_record_delete_keeps_the_published_new_credential() {
        let dir = tempfile::tempdir().unwrap();
        let loc = location(dir.path());
        let fake = FakeKeychain::new();
        add_profile(&loc, "home", "ws://home/ws");
        set_for_profile_with(&loc, "home", "old-keychain", BackendChoice::Keychain, &fake)
            .await
            .unwrap();
        fake.configure(|state| state.fail_delete = true);

        let error = set_for_profile_with(&loc, "home", "new-file", BackendChoice::File, &fake)
            .await
            .unwrap_err();
        assert!(format!("{error:#}").contains("unreferenced"), "{error:#}");
        let file =
            nession_common::paths::client_credentials_dir_under(dir.path()).join("home.toml");
        let published = get_bound_with(&loc, "home", CredentialBackendKind::File, &fake)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            published.token, "new-file",
            "the verified, published credential is not rolled back by cleanup failure"
        );
        assert_eq!(
            fake.record("home").unwrap().token,
            "old-keychain",
            "the failed old-backend delete leaves the old record in place"
        );
        assert!(file.exists());
        let meta = store::load(&loc).unwrap().unwrap();
        assert_eq!(
            meta.profiles["home"].credential_backend,
            Some(CredentialBackendKind::File)
        );
    }

    #[tokio::test]
    async fn a_probe_removed_before_confirmed_delete_is_not_reported_present() {
        let dir = tempfile::tempdir().unwrap();
        let loc = location(dir.path());
        let fake = FakeKeychain::with_probe_token("legacy-canary");
        add_profile(&loc, "home", "ws://home/ws");
        bind_keychain(&loc, "home");
        fake.configure(|state| state.delete_probe_reports_absent = true);

        let report = cleanup_legacy_probe_with(&loc, true, &fake).await.unwrap();
        assert!(!report.deleted);
        assert!(
            !report.present,
            "a probe already gone at delete time is not reported present"
        );
        assert_eq!(report.keychain_profiles, vec!["home"]);
    }

    #[tokio::test]
    async fn a_legacy_probe_entry_is_never_used_as_a_profile_credential() {
        let dir = tempfile::tempdir().unwrap();
        let loc = location(dir.path());
        let fake = FakeKeychain::with_probe_token("legacy-probe-canary");
        add_profile(&loc, "home", "ws://shared/ws");
        add_profile(&loc, "work", "ws://shared/ws");
        bind_keychain(&loc, "home");
        bind_keychain(&loc, "work");

        assert!(
            get_bound_with(&loc, "home", CredentialBackendKind::Keychain, &fake)
                .await
                .unwrap()
                .is_none(),
            "a probe entry is not profile bytes"
        );
        assert!(
            get_bound_with(&loc, "work", CredentialBackendKind::Keychain, &fake)
                .await
                .unwrap()
                .is_none()
        );

        set_for_profile_with(&loc, "home", "home-canary", BackendChoice::Keychain, &fake)
            .await
            .unwrap();
        assert_eq!(fake.record("home").unwrap().token, "home-canary");
        assert!(
            get_bound_with(&loc, "work", CredentialBackendKind::Keychain, &fake)
                .await
                .unwrap()
                .is_none(),
            "repairing one profile never assigns the shared probe token to another"
        );
        assert_eq!(
            fake.record(PROBE_ACCOUNT).unwrap().token,
            "legacy-probe-canary"
        );
        let meta = store::load(&loc).unwrap().unwrap();
        assert_eq!(meta.current_profile.as_deref(), Some("home"));
        assert_eq!(
            meta.profiles["work"].credential_backend,
            Some(CredentialBackendKind::Keychain)
        );
    }

    #[tokio::test]
    async fn cleanup_legacy_probe_requires_confirmation_and_preserves_profiles() {
        let dir = tempfile::tempdir().unwrap();
        let loc = location(dir.path());
        let fake = FakeKeychain::with_probe_token("legacy-probe-canary");
        add_profile(&loc, "home", "ws://shared/ws");
        add_profile(&loc, "work", "ws://shared/ws");
        bind_keychain(&loc, "home");
        bind_keychain(&loc, "work");
        fake.configure(|state| {
            state.entries.insert(
                "home".to_string(),
                CredentialRecord::new("ws://shared/ws", "home-canary"),
            );
            state.entries.insert(
                "work".to_string(),
                CredentialRecord::new("ws://shared/ws", "work-canary"),
            );
        });
        let store_before = std::fs::read_to_string(loc.config_path()).unwrap();

        let report = cleanup_legacy_probe_with(&loc, false, &fake).await.unwrap();
        assert!(report.present);
        assert!(!report.deleted);
        assert_eq!(report.keychain_profiles, vec!["home", "work"]);
        assert!(
            fake.record(PROBE_ACCOUNT).is_some(),
            "dry run deletes nothing"
        );
        assert_eq!(fake.record("home").unwrap().token, "home-canary");

        let report = cleanup_legacy_probe_with(&loc, true, &fake).await.unwrap();
        assert!(report.deleted);
        assert!(fake.record(PROBE_ACCOUNT).is_none());
        assert_eq!(fake.record("home").unwrap().token, "home-canary");
        assert_eq!(fake.record("work").unwrap().token, "work-canary");
        assert_eq!(
            std::fs::read_to_string(loc.config_path()).unwrap(),
            store_before,
            "cleanup never edits profile metadata"
        );
        assert!(
            keychain_account_was_never_written(&fake),
            "cleanup touches only the reserved probe account: {:?}",
            fake.ops()
        );
    }

    #[tokio::test]
    async fn cleanup_legacy_probe_fails_closed_on_access_denial() {
        let dir = tempfile::tempdir().unwrap();
        let loc = location(dir.path());
        let fake = FakeKeychain::new();
        fake.configure(|state| state.probe = Some(KeychainProbe::Access("denied".to_string())));
        add_profile(&loc, "home", "ws://home/ws");

        let error = cleanup_legacy_probe_with(&loc, true, &fake)
            .await
            .unwrap_err();
        assert!(format!("{error:#}").contains("refused access"), "{error:#}");
        assert!(
            !fake.ops().contains(&Op::DeleteProbe),
            "an access failure never deletes"
        );
    }

    #[tokio::test]
    async fn auto_never_falls_back_on_an_access_failure() {
        let dir = tempfile::tempdir().unwrap();
        let loc = location(dir.path());
        let fake = FakeKeychain::new();
        fake.configure(|state| state.probe = Some(KeychainProbe::Access("denied".to_string())));
        add_profile(&loc, "home", "ws://home/ws");

        let error = set_for_profile_with(&loc, "home", "canary", BackendChoice::Auto, &fake)
            .await
            .unwrap_err();
        assert!(format!("{error:#}").contains("downgrade"), "{error:#}");
        assert!(fake.record("home").is_none());
        let meta = store::load(&loc).unwrap().unwrap();
        assert_eq!(meta.profiles["home"].credential_backend, None);
    }

    #[tokio::test]
    async fn auto_uses_the_file_fallback_only_when_the_os_store_is_absent() {
        let dir = tempfile::tempdir().unwrap();
        let loc = location(dir.path());
        let fake = FakeKeychain::new();
        fake.configure(|state| state.probe = Some(KeychainProbe::Absent));
        add_profile(&loc, "home", "ws://home/ws");

        let outcome = set_for_profile_with(&loc, "home", "canary", BackendChoice::Auto, &fake)
            .await
            .unwrap();
        assert_eq!(outcome.kind, CredentialBackendKind::File);
        assert!(
            !fake.ops().iter().any(|op| matches!(op, Op::Set(_))),
            "the OS store is not written when it is absent"
        );
        let meta = store::load(&loc).unwrap().unwrap();
        assert_eq!(
            meta.profiles["home"].credential_backend,
            Some(CredentialBackendKind::File)
        );
    }

    #[tokio::test]
    async fn the_reserved_probe_account_is_never_a_credential_target() {
        assert!(
            crate::profile::validate_profile_name(PROBE_ACCOUNT).is_err(),
            "the reserved probe account is not a valid profile name"
        );
        let dir = tempfile::tempdir().unwrap();
        let loc = location(dir.path());
        let fake = FakeKeychain::new();
        let record = CredentialRecord::new("ws://home/ws", "canary");

        let error = set_bound_with(&loc, PROBE_ACCOUNT, &record, BackendChoice::Keychain, &fake)
            .await
            .unwrap_err();
        assert!(format!("{error:#}").contains("reserved"), "{error:#}");
        assert!(fake.record(PROBE_ACCOUNT).is_none());
        assert!(!fake.ops().iter().any(|op| matches!(op, Op::Set(_))));
    }

    #[tokio::test]
    async fn the_file_backend_round_trips_and_deletes() {
        let dir = tempfile::tempdir().unwrap();
        let loc = location(dir.path());
        let fake = FakeKeychain::new();
        let record = CredentialRecord::new("wss://Host:443/ws", "canary-secret");
        let kind = set_bound_with(&loc, "home", &record, BackendChoice::File, &fake)
            .await
            .unwrap();
        assert_eq!(kind, CredentialBackendKind::File);
        let loaded = get_bound(&loc, "home", kind).await.unwrap().unwrap();
        assert_eq!(loaded, record);
        assert!(loaded.matches_endpoint("wss://host/ws"));
        assert!(!loaded.matches_endpoint("wss://other/ws"));
        delete_bound(&loc, "home", kind).await.unwrap();
        assert!(get_bound(&loc, "home", kind).await.unwrap().is_none());
        // Deleting an absent credential is a safe no-op at the backend level.
        delete_bound(&loc, "home", kind).await.unwrap();
    }

    #[tokio::test]
    async fn rotation_replaces_the_previous_secret() {
        let dir = tempfile::tempdir().unwrap();
        let loc = location(dir.path());
        let fake = FakeKeychain::new();
        set_bound_with(
            &loc,
            "home",
            &CredentialRecord::new("ws://host/ws", "old-secret"),
            BackendChoice::File,
            &fake,
        )
        .await
        .unwrap();
        set_bound_with(
            &loc,
            "home",
            &CredentialRecord::new("ws://host/ws", "new-secret"),
            BackendChoice::File,
            &fake,
        )
        .await
        .unwrap();
        let loaded = get_bound(&loc, "home", CredentialBackendKind::File)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(loaded.token, "new-secret");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_file_backend_enforces_private_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let loc = location(dir.path());
        let fake = FakeKeychain::new();
        set_bound_with(
            &loc,
            "home",
            &CredentialRecord::new("ws://host/ws", "canary"),
            BackendChoice::File,
            &fake,
        )
        .await
        .unwrap();
        let credentials = nession_common::paths::client_credentials_dir_under(dir.path());
        assert_eq!(
            fs::metadata(&credentials).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let file = credentials.join("home.toml");
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );

        // A world-readable credential file is refused, not consumed.
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
        let error = get_bound(&loc, "home", CredentialBackendKind::File)
            .await
            .unwrap_err();
        assert!(format!("{error:#}").contains("not private"));

        // A world-readable credential directory is refused for writes.
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        fs::set_permissions(&credentials, fs::Permissions::from_mode(0o755)).unwrap();
        let error = set_bound_with(
            &loc,
            "home",
            &CredentialRecord::new("ws://host/ws", "canary"),
            BackendChoice::File,
            &fake,
        )
        .await
        .unwrap_err();
        assert!(format!("{error:#}").contains("not private"));
    }

    #[test]
    fn a_malformed_os_store_record_is_refused_without_echoing_it() {
        let error = decode_os_credential("not-json-canary").unwrap_err();
        let text = format!("{error:#}");
        assert!(text.contains("malformed"), "{text}");
        assert!(!text.contains("not-json-canary"), "{text}");
    }

    #[test]
    fn the_record_debug_is_redacted() {
        let record = CredentialRecord::new("ws://host/ws", "canary-secret");
        let debug = format!("{record:?}");
        assert!(!debug.contains("canary-secret"), "{debug}");
        assert!(debug.contains("<redacted>"));
    }

    #[test]
    fn backend_choice_from_env_parses_only_documented_values() {
        let _guard = crate::test_env::lock_blocking();
        for (value, expected) in [
            ("auto", BackendChoice::Auto),
            ("AUTO", BackendChoice::Auto),
            ("file", BackendChoice::File),
            ("keychain", BackendChoice::Keychain),
            ("os", BackendChoice::Keychain),
        ] {
            let _setting = crate::test_env::EnvSetting::set(CREDENTIAL_STORE_ENV, value);
            assert_eq!(BackendChoice::from_env().unwrap(), expected, "{value}");
        }
        let invalid = crate::test_env::EnvSetting::set(CREDENTIAL_STORE_ENV, "bogus");
        let error = BackendChoice::from_env().unwrap_err();
        assert!(
            format!("{error:#}").contains("expected auto, file or keychain"),
            "{error:#}"
        );
        drop(invalid);
        let _unset = crate::test_env::EnvSetting::unset(CREDENTIAL_STORE_ENV);
        assert_eq!(BackendChoice::from_env().unwrap(), BackendChoice::Auto);
    }
}
