//! Unified Agent mount paths, durable versioned records, cross-process writer
//! fencing, operation idempotency, crash-recovery intent journal, and safe
//! virtual alias / tool bin-path helpers (#4930).
//!
//! Ownership boundaries:
//! - Single path owner decoupled from `sandbox.state_dir`:
//!   - Physical pool:  `<agent_dir>/mounts/physical/<hex>`
//!   - Agent virtual:  `<agent_dir>/mounts/virtual/<alias>`
//!   - Session virtual:`<agent_dir>/sessions/<instance_id>/mounts/<alias>`
//!   - Durable state:  `<agent_dir>/state/mounts/{physical,bindings,operations,journal}`
//! - Agent runtime is the sole write owner, fenced by an OS advisory exclusive
//!   file lock (`flock` on `.writer.lock`) plus `agent_id` and `namespace_id`.
//! - Every state mutation uses versioned JSON, `0o600` temp file + `fsync` +
//!   atomic `rename` + parent directory `fsync`.
//! - Legacy `#4887` receipts under `<sandbox.state_dir>/session-image-mounts/`
//!   are read by a versioned compatibility reader and are never silently
//!   promoted from `Temporary` to `Durable`.

use std::collections::HashMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use nession_protocol::contracts::session::v1::{
    MountLifecycle, MountObservedState, MountOwnerType, SessionImageMountErrorKind,
    SessionImageMountRole, SessionImageMountSource,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Current JSON schema version for durable mount records.
pub const MOUNT_RECORD_SCHEMA_VERSION: u32 = 1;

/// Bounded retention for persisted operation idempotency records.
pub const MAX_OPERATION_RECORDS: usize = 512;

/// Maximum alias length (single safe path segment).
pub const MAX_ALIAS_LEN: usize = 64;

/// Single canonical path resolver for Agent-wide physical mounts, virtual
/// aliases, and durable mount state (#4930).
#[derive(Debug, Clone)]
pub struct AgentMountPaths {
    pub agent_dir: PathBuf,
    pub physical_dir: PathBuf,
    pub agent_virtual_dir: PathBuf,
    pub sessions_dir: PathBuf,
    pub state_root: PathBuf,
    /// Optional legacy `sandbox.state_dir` for in-place adoption & migration
    /// of active `#4887` mounts and receipts.
    pub legacy_sandbox_state_dir: Option<PathBuf>,
}

impl AgentMountPaths {
    /// Canonical layout under `$NESSION_HOME/agent` (decoupled from `sandbox.state_dir`).
    pub fn from_agent_dir(agent_dir: PathBuf, legacy_sandbox_state_dir: Option<PathBuf>) -> Self {
        let physical_dir = nession_common::paths::agent_mounts_physical_dir_under(&agent_dir);
        let agent_virtual_dir = nession_common::paths::agent_mounts_virtual_dir_under(&agent_dir);
        let sessions_dir = nession_common::paths::agent_sessions_dir_under(&agent_dir);
        let state_root = nession_common::paths::agent_mounts_state_dir_under(&agent_dir);
        Self {
            agent_dir,
            physical_dir,
            agent_virtual_dir,
            sessions_dir,
            state_root,
            legacy_sandbox_state_dir,
        }
    }

    /// Compatibility constructor for isolated test directories that supply a
    /// single root directory.
    pub fn from_root(root: PathBuf) -> Self {
        Self::from_agent_dir(root.clone(), Some(root))
    }

    pub fn physical_state_dir(&self) -> PathBuf {
        self.state_root.join("physical")
    }

    pub fn bindings_dir(&self) -> PathBuf {
        self.state_root.join("bindings")
    }

    pub fn operations_dir(&self) -> PathBuf {
        self.state_root.join("operations")
    }

    pub fn journal_dir(&self) -> PathBuf {
        self.state_root.join("journal")
    }

    pub fn writer_lock_path(&self) -> PathBuf {
        self.state_root.join(".writer.lock")
    }

    pub fn binding_path(&self, binding_id: &str) -> PathBuf {
        self.bindings_dir().join(format!("{binding_id}.json"))
    }

    pub fn operation_path(&self, operation_id: &str) -> PathBuf {
        self.operations_dir().join(format!("{operation_id}.json"))
    }

    pub fn journal_path(&self, operation_id: &str) -> PathBuf {
        self.journal_dir().join(format!("{operation_id}.json"))
    }

    /// Per-instance Session virtual mount directory:
    /// `<sessions_dir>/<safe_instance_id>/mounts`.
    pub fn session_virtual_dir(
        &self,
        session_instance_id: &str,
    ) -> std::result::Result<PathBuf, (SessionImageMountErrorKind, String)> {
        let safe = sanitize_instance_segment(session_instance_id)?;
        Ok(self.sessions_dir.join(safe).join("mounts"))
    }

    /// Legacy `#4887` receipts directory under `sandbox.state_dir`, if configured.
    pub fn legacy_receipts_dir(&self) -> Option<PathBuf> {
        self.legacy_sandbox_state_dir
            .as_ref()
            .map(|d| d.join("session-image-mounts"))
    }

    /// Legacy `#4887` physical mount manager root under `sandbox.state_dir`, if configured.
    pub fn legacy_erofs_mounts_root(&self) -> Option<PathBuf> {
        self.legacy_sandbox_state_dir
            .as_ref()
            .map(|d| d.join("erofs-mounts"))
    }
}

/// Compute the current host/mount-namespace fencing identifier.
pub fn current_namespace_id() -> String {
    #[cfg(target_os = "linux")]
    {
        nession_erofs::mount_manager::current_mount_namespace_id()
    }
    #[cfg(not(target_os = "linux"))]
    {
        #[cfg(unix)]
        {
            let uid = unsafe { libc::geteuid() };
            format!("{}:uid:{uid}", std::env::consts::OS)
        }
        #[cfg(not(unix))]
        {
            std::env::consts::OS.to_string()
        }
    }
}

/// Durable binding record persisted under `<state_root>/bindings/<binding_id>.json`.
///
/// Business owner is strictly `Agent` or an exact `Session` instance (`session_instance_id`).
/// `created_via` is optional audit metadata only and never determines lifecycle.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MountBindingRecord {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    pub binding_id: String,
    pub consumer_id: String,
    pub owner_type: MountOwnerType,
    pub agent_id: String,
    pub namespace_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_instance_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_ref: Option<String>,
    pub image_digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_manifest_digest: Option<String>,
    pub mount_digest: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub component_digests: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<String>,
    pub physical_path: String,
    pub access_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias_path: Option<String>,
    pub source: SessionImageMountSource,
    pub role: SessionImageMountRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capability_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capability_pid: Option<u32>,
    pub lifecycle: MountLifecycle,
    pub desired_state: String,
    pub observed_state: MountObservedState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_error: Option<String>,
    pub revision: u64,
    pub request_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_via: Option<String>,
    #[serde(default)]
    pub env_activated: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env_bin_paths: Vec<String>,
    pub created_at: i64,
    pub updated_at: i64,
    /// True when loaded from a legacy `#4887` receipt file; never promoted to
    /// `Durable` automatically.
    #[serde(default)]
    pub legacy_receipt: bool,
}

impl MountBindingRecord {
    /// Canonical owner scope key for alias uniqueness and idempotency fencing.
    pub fn owner_scope_key(&self) -> String {
        owner_scope_key(
            self.owner_type,
            &self.agent_id,
            self.session_instance_id.as_deref(),
        )
    }
}

/// Persisted operation idempotency and status record under
/// `<state_root>/operations/<operation_id>.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MountOperationRecord {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    pub operation_id: String,
    pub request_id: String,
    pub owner_scope_key: String,
    pub owner_type: MountOwnerType,
    pub agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_instance_id: Option<String>,
    pub payload_fingerprint: String,
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding_id: Option<String>,
    pub observed_state: MountObservedState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    pub observed_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<SessionImageMountErrorKind>,
}

/// Crash-recovery intent journal written before physical/alias mutation and
/// removed once the operation commits or rolls back cleanly.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MountIntentJournal {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    pub operation_id: String,
    pub binding_id: String,
    pub consumer_id: String,
    pub owner_type: MountOwnerType,
    pub agent_id: String,
    pub namespace_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_instance_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mount_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub physical_path: Option<String>,
    pub stage: String,
    pub created_at: i64,
}

/// Exclusive writer handle proving this Agent runtime is the sole writer for
/// `<state_root>`. Mutations are refused if the handle could not be acquired.
pub struct DurableMountStore {
    paths: AgentMountPaths,
    agent_id: String,
    namespace_id: String,
    /// Held open for the lifetime of the store so the OS advisory lock stays active.
    _writer_lock: Option<std::fs::File>,
    writable: bool,
    durability_error: Option<String>,
}

impl DurableMountStore {
    /// Open and verify private directories and exclusive writer lock.
    ///
    /// If `require_writer_lock` is true and another process/instance holds the
    /// lock or the directory is not writable, the store opens in a **read-only
    /// fail-closed** state (`writable = false`) so reads still report truthful
    /// diagnostics while every mutation is explicitly refused.
    pub fn open(
        paths: AgentMountPaths,
        agent_id: String,
        namespace_id: String,
        require_writer_lock: bool,
    ) -> Self {
        let mut durability_error = None;
        for dir in [
            paths.state_root.clone(),
            paths.bindings_dir(),
            paths.operations_dir(),
            paths.journal_dir(),
        ] {
            if let Err(err) = ensure_private_dir(&dir) {
                durability_error = Some(format!(
                    "mount state directory {} is not writable/durable: {err:#}",
                    dir.display()
                ));
                break;
            }
        }

        let writer_lock = if durability_error.is_none() && require_writer_lock {
            match acquire_exclusive_lock(&paths.writer_lock_path()) {
                Ok(file) => Some(file),
                Err(err) => {
                    durability_error = Some(format!("{err:#}"));
                    None
                }
            }
        } else {
            None
        };

        let writable = durability_error.is_none();
        Self {
            paths,
            agent_id,
            namespace_id,
            _writer_lock: writer_lock,
            writable,
            durability_error,
        }
    }

    pub fn paths(&self) -> &AgentMountPaths {
        &self.paths
    }

    pub fn agent_id(&self) -> &str {
        &self.agent_id
    }

    pub fn namespace_id(&self) -> &str {
        &self.namespace_id
    }

    pub fn is_writable(&self) -> bool {
        self.writable
    }

    pub fn require_writable(
        &self,
    ) -> std::result::Result<(), (SessionImageMountErrorKind, String)> {
        if self.writable {
            Ok(())
        } else {
            Err((
                SessionImageMountErrorKind::Unavailable,
                self.durability_error.clone().unwrap_or_else(|| {
                    "mount state store lacks exclusive durability lock; refusing mutation"
                        .to_string()
                }),
            ))
        }
    }

    /// Verify that a persisted binding belongs to this Agent and namespace.
    pub fn verify_owner_fence(
        &self,
        record: &MountBindingRecord,
    ) -> std::result::Result<(), String> {
        if record.agent_id != self.agent_id {
            return Err(format!(
                "foreign agent_id '{}' (expected '{}')",
                record.agent_id, self.agent_id
            ));
        }
        if record.namespace_id != self.namespace_id {
            return Err(format!(
                "foreign namespace_id '{}' (expected '{}')",
                record.namespace_id, self.namespace_id
            ));
        }
        Ok(())
    }

    pub fn write_binding(&self, record: &MountBindingRecord) -> Result<()> {
        self.require_writable()
            .map_err(|(_, msg)| anyhow::anyhow!(msg))?;
        write_json_atomic_durable(&self.paths.binding_path(&record.binding_id), record)
    }

    pub fn remove_binding(&self, binding_id: &str) {
        let _ = std::fs::remove_file(self.paths.binding_path(binding_id));
    }

    /// Load all binding records from `<state_root>/bindings/*.json`.
    /// Returns `(valid_records, corrupted_or_foreign_files)` so callers never
    /// silently delete corrupted or foreign state.
    pub fn load_bindings(&self) -> (Vec<MountBindingRecord>, Vec<(PathBuf, String)>) {
        let mut records = Vec::new();
        let mut diagnostics = Vec::new();
        let Ok(entries) = std::fs::read_dir(self.paths.bindings_dir()) else {
            return (records, diagnostics);
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            match std::fs::read(&path)
                .with_context(|| format!("read binding {}", path.display()))
                .and_then(|b| {
                    serde_json::from_slice::<MountBindingRecord>(&b)
                        .with_context(|| format!("parse binding {}", path.display()))
                }) {
                Ok(rec) => {
                    if let Err(reason) = self.verify_owner_fence(&rec) {
                        diagnostics.push((path, reason));
                    } else {
                        records.push(rec);
                    }
                }
                Err(err) => {
                    diagnostics.push((path, format!("{err:#}")));
                }
            }
        }
        (records, diagnostics)
    }

    pub fn write_operation(&self, op: &MountOperationRecord) -> Result<()> {
        self.require_writable()
            .map_err(|(_, msg)| anyhow::anyhow!(msg))?;
        write_json_atomic_durable(&self.paths.operation_path(&op.operation_id), op)?;
        self.prune_old_operations();
        Ok(())
    }

    pub fn load_operations(&self) -> HashMap<String, MountOperationRecord> {
        let mut map = HashMap::new();
        let Ok(entries) = std::fs::read_dir(self.paths.operations_dir()) else {
            return map;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            if let Ok(bytes) = std::fs::read(&path) {
                if let Ok(op) = serde_json::from_slice::<MountOperationRecord>(&bytes) {
                    if op.agent_id == self.agent_id {
                        map.insert(op.operation_id.clone(), op);
                    }
                }
            }
        }
        map
    }

    fn prune_old_operations(&self) {
        let Ok(entries) = std::fs::read_dir(self.paths.operations_dir()) else {
            return;
        };
        let mut ops: Vec<(i64, PathBuf)> = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            if let Ok(bytes) = std::fs::read(&path) {
                if let Ok(op) = serde_json::from_slice::<MountOperationRecord>(&bytes) {
                    ops.push((op.observed_at, path));
                }
            }
        }
        if ops.len() <= MAX_OPERATION_RECORDS {
            return;
        }
        ops.sort_by_key(|(ts, _)| *ts);
        let to_remove = ops.len().saturating_sub(MAX_OPERATION_RECORDS);
        for (_, path) in ops.into_iter().take(to_remove) {
            let _ = std::fs::remove_file(path);
        }
    }

    pub fn write_journal(&self, journal: &MountIntentJournal) -> Result<()> {
        self.require_writable()
            .map_err(|(_, msg)| anyhow::anyhow!(msg))?;
        write_json_atomic_durable(&self.paths.journal_path(&journal.operation_id), journal)
    }

    pub fn remove_journal(&self, operation_id: &str) {
        let _ = std::fs::remove_file(self.paths.journal_path(operation_id));
    }

    pub fn load_journals(&self) -> Vec<MountIntentJournal> {
        let mut journals = Vec::new();
        let Ok(entries) = std::fs::read_dir(self.paths.journal_dir()) else {
            return journals;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            if let Ok(bytes) = std::fs::read(&path) {
                if let Ok(j) = serde_json::from_slice::<MountIntentJournal>(&bytes) {
                    if j.agent_id == self.agent_id && j.namespace_id == self.namespace_id {
                        journals.push(j);
                    }
                }
            }
        }
        journals
    }
}

/// Canonical owner scope key used for idempotency and alias uniqueness.
pub fn owner_scope_key(
    owner_type: MountOwnerType,
    agent_id: &str,
    session_instance_id: Option<&str>,
) -> String {
    match owner_type {
        MountOwnerType::Agent => format!("agent:{agent_id}"),
        MountOwnerType::Session => {
            format!("session:{}", session_instance_id.unwrap_or_default())
        }
    }
}

/// Deterministic SHA-256 fingerprint of a mount/unmount request payload so
/// replaying the same `(owner_scope_key, request_id)` with a different payload
/// is rejected as `Conflict`.
pub fn payload_fingerprint(parts: &[&str]) -> String {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part.as_bytes());
        hasher.update([0u8]);
    }
    format!("sha256:{:x}", hasher.finalize())
}

/// Validate a safe single-segment alias name.
pub fn validate_alias(
    raw: &str,
) -> std::result::Result<String, (SessionImageMountErrorKind, String)> {
    let alias = raw.trim();
    if alias.is_empty() || alias.len() > MAX_ALIAS_LEN {
        return Err((
            SessionImageMountErrorKind::Conflict,
            format!("alias must be 1..={MAX_ALIAS_LEN} characters"),
        ));
    }
    if alias.starts_with('.')
        || alias.contains('/')
        || alias.contains('\\')
        || alias.contains("..")
        || !alias
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
    {
        return Err((
            SessionImageMountErrorKind::Conflict,
            format!("unsafe mount alias '{alias}': only [A-Za-z0-9._-] without leading dot or path separators is allowed"),
        ));
    }
    Ok(alias.to_string())
}

/// Validate a safe single-segment `session_instance_id`.
pub fn sanitize_instance_segment(
    session_instance_id: &str,
) -> std::result::Result<String, (SessionImageMountErrorKind, String)> {
    let trimmed = session_instance_id.trim();
    if trimmed.is_empty()
        || trimmed.len() > 128
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err((
            SessionImageMountErrorKind::StaleInstance,
            "invalid session_instance_id format".to_string(),
        ));
    }
    Ok(trimmed.to_string())
}

/// Atomically publish (or replace) a virtual alias symlink inside `parent_dir`.
///
/// Refuses symlink escapes on `parent_dir`. When `replace` is true, creates a
/// unique temporary symlink in `parent_dir` and atomically `rename`s it over
/// `<parent_dir>/<alias_name>`, then fsyncs `parent_dir`.
pub fn publish_alias_atomic(
    parent_dir: &Path,
    alias_name: &str,
    physical_target: &Path,
    replace: bool,
) -> std::result::Result<PathBuf, (SessionImageMountErrorKind, String)> {
    ensure_private_dir(parent_dir).map_err(|e| {
        (
            SessionImageMountErrorKind::Failed,
            format!("create virtual mount dir {}: {e:#}", parent_dir.display()),
        )
    })?;
    if std::fs::symlink_metadata(parent_dir)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(true)
    {
        return Err((
            SessionImageMountErrorKind::Unauthorized,
            format!(
                "virtual mount directory {} must not be a symlink",
                parent_dir.display()
            ),
        ));
    }
    let alias_path = parent_dir.join(alias_name);
    if !replace && std::fs::symlink_metadata(&alias_path).is_ok() {
        return Err((
            SessionImageMountErrorKind::Conflict,
            format!("mount alias '{alias_name}' already exists on disk"),
        ));
    }
    #[cfg(unix)]
    {
        if replace {
            let tmp = parent_dir.join(format!(".{alias_name}.tmp.{}", uuid::Uuid::new_v4()));
            std::os::unix::fs::symlink(physical_target, &tmp).map_err(|e| {
                (
                    SessionImageMountErrorKind::Failed,
                    format!("create replacement alias symlink: {e}"),
                )
            })?;
            if let Err(e) = std::fs::rename(&tmp, &alias_path) {
                let _ = std::fs::remove_file(&tmp);
                return Err((
                    SessionImageMountErrorKind::Failed,
                    format!("atomically publish replacement alias '{alias_name}': {e}"),
                ));
            }
        } else {
            std::os::unix::fs::symlink(physical_target, &alias_path).map_err(|e| {
                (
                    SessionImageMountErrorKind::Failed,
                    format!("create mount alias symlink: {e}"),
                )
            })?;
        }
        sync_dir(parent_dir);
    }
    #[cfg(not(unix))]
    {
        let _ = physical_target;
        return Err((
            SessionImageMountErrorKind::Unsupported,
            "virtual mount alias symlinks require a Unix host".to_string(),
        ));
    }
    Ok(alias_path)
}

/// Remove a virtual alias symlink only if it is a symlink pointing to
/// `expected_target`. Never removes a non-symlink or foreign symlink.
pub fn remove_owned_alias(alias_path: &Path, expected_target: &Path) -> Result<()> {
    let meta = match std::fs::symlink_metadata(alias_path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    if !meta.file_type().is_symlink() {
        anyhow::bail!(
            "refusing to remove non-symlink path {}",
            alias_path.display()
        );
    }
    let target = std::fs::read_link(alias_path)?;
    if target != expected_target {
        anyhow::bail!(
            "refusing to remove alias {} pointing to unexpected target {}",
            alias_path.display(),
            target.display()
        );
    }
    std::fs::remove_file(alias_path)?;
    if let Some(parent) = alias_path.parent() {
        sync_dir(parent);
    }
    Ok(())
}

/// Discover verified relative `bin` directories inside a mounted image root
/// and return their Session-visible paths under `access_path` (#4930 §6).
///
/// Rejects any candidate that escapes `mount_root` via symlinks.
pub fn discover_verified_bin_paths(mount_root: &Path, access_path: &Path) -> Vec<String> {
    let Ok(canonical_root) = std::fs::canonicalize(mount_root) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for rel in ["bin", "usr/bin"] {
        let candidate = mount_root.join(rel);
        let Ok(canonical_candidate) = std::fs::canonicalize(&candidate) else {
            continue;
        };
        if !canonical_candidate.starts_with(&canonical_root) {
            continue;
        }
        if canonical_candidate.is_dir() {
            let visible = access_path.join(rel).to_string_lossy().into_owned();
            if !found.contains(&visible) {
                found.push(visible);
            }
        }
    }
    found
}

pub fn now_unix_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn default_schema_version() -> u32 {
    MOUNT_RECORD_SCHEMA_VERSION
}

fn ensure_private_dir(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir).with_context(|| format!("create directory {}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

fn write_json_atomic_durable<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("path {} has no parent directory", path.display()))?;
    ensure_private_dir(parent)?;
    let bytes = serde_json::to_vec_pretty(value)?;
    let tmp = path.with_extension(format!("json.tmp.{}", uuid::Uuid::new_v4()));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts
        .open(&tmp)
        .with_context(|| format!("create temp state file {}", tmp.display()))?;
    file.write_all(&bytes)
        .with_context(|| format!("write temp state file {}", tmp.display()))?;
    file.sync_all()
        .with_context(|| format!("fsync temp state file {}", tmp.display()))?;
    drop(file);
    std::fs::rename(&tmp, path)
        .with_context(|| format!("atomically publish state file {}", path.display()))?;
    sync_dir(parent);
    Ok(())
}

fn sync_dir(dir: &Path) {
    if let Ok(handle) = std::fs::File::open(dir) {
        let _ = handle.sync_all();
    }
}

fn acquire_exclusive_lock(path: &Path) -> Result<std::fs::File> {
    if let Some(parent) = path.parent() {
        ensure_private_dir(parent)?;
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let file = opts
        .open(path)
        .with_context(|| format!("open mount store writer lock {}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc != 0 {
            let err = std::io::Error::last_os_error();
            anyhow::bail!(
                "mount state writer lock {} is already held by another process or instance: {err}",
                path.display()
            );
        }
    }
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_binding(
        binding_id: &str,
        owner_type: MountOwnerType,
        agent_id: &str,
        namespace_id: &str,
        alias: &str,
    ) -> MountBindingRecord {
        MountBindingRecord {
            schema_version: MOUNT_RECORD_SCHEMA_VERSION,
            binding_id: binding_id.to_string(),
            consumer_id: format!("agent:{agent_id}:{binding_id}"),
            owner_type,
            agent_id: agent_id.to_string(),
            namespace_id: namespace_id.to_string(),
            session_name: None,
            session_instance_id: None,
            alias: Some(alias.to_string()),
            image_ref: Some("ghcr.io/nession/agy:1.1".to_string()),
            image_digest: "sha256:1111111111111111111111111111111111111111111111111111111111111111"
                .to_string(),
            resolved_manifest_digest: Some(
                "sha256:2222222222222222222222222222222222222222222222222222222222222222"
                    .to_string(),
            ),
            mount_digest: "sha256:3333333333333333333333333333333333333333333333333333333333333333"
                .to_string(),
            component_digests: vec![],
            generation: Some("gen-1".to_string()),
            physical_path: "/tmp/physical/3333".to_string(),
            access_path: "/tmp/virtual/agy".to_string(),
            alias_path: Some("/tmp/virtual/agy".to_string()),
            source: SessionImageMountSource::Manual,
            role: SessionImageMountRole::Directory,
            capability_id: None,
            capability_pid: None,
            lifecycle: MountLifecycle::Durable,
            desired_state: "mounted".to_string(),
            observed_state: MountObservedState::Ready,
            observed_error: None,
            revision: 1,
            request_id: "req-1".to_string(),
            created_via: Some("cli".to_string()),
            env_activated: false,
            env_bin_paths: vec![],
            created_at: 100,
            updated_at: 100,
            legacy_receipt: false,
        }
    }

    #[test]
    fn exclusive_writer_lock_blocks_second_writer_and_refuses_mutations() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = AgentMountPaths::from_root(tmp.path().to_path_buf());

        let store1 = DurableMountStore::open(
            paths.clone(),
            "agent-a".to_string(),
            "ns-1".to_string(),
            true,
        );
        assert!(store1.is_writable());

        let store2 = DurableMountStore::open(
            paths.clone(),
            "agent-a".to_string(),
            "ns-1".to_string(),
            true,
        );
        assert!(
            !store2.is_writable(),
            "second writer on same state_root must fail closed"
        );
        let err = store2.require_writable().unwrap_err();
        assert_eq!(err.0, SessionImageMountErrorKind::Unavailable);

        drop(store1);
        let store3 =
            DurableMountStore::open(paths, "agent-a".to_string(), "ns-1".to_string(), true);
        assert!(
            store3.is_writable(),
            "dropping first writer releases exclusive lock"
        );
    }

    #[test]
    fn foreign_agent_and_namespace_records_are_fenced_on_load() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = AgentMountPaths::from_root(tmp.path().to_path_buf());

        let writer =
            DurableMountStore::open(paths, "agent-a".to_string(), "ns-1".to_string(), false);
        writer
            .write_binding(&sample_binding(
                "b-own",
                MountOwnerType::Agent,
                "agent-a",
                "ns-1",
                "agy",
            ))
            .unwrap();
        writer
            .write_binding(&sample_binding(
                "b-foreign-agent",
                MountOwnerType::Agent,
                "agent-b",
                "ns-1",
                "agy-b",
            ))
            .unwrap();
        writer
            .write_binding(&sample_binding(
                "b-foreign-ns",
                MountOwnerType::Agent,
                "agent-a",
                "ns-2",
                "agy-ns2",
            ))
            .unwrap();

        let (valid, diagnostics) = writer.load_bindings();
        assert_eq!(valid.len(), 1);
        assert_eq!(valid[0].binding_id, "b-own");
        assert_eq!(diagnostics.len(), 2);
    }

    #[test]
    fn atomic_alias_publish_and_replacement_and_escape_rejection() {
        let tmp = tempfile::tempdir().unwrap();
        let v1 = tmp.path().join("phys-v1");
        let v2 = tmp.path().join("phys-v2");
        std::fs::create_dir_all(&v1).unwrap();
        std::fs::create_dir_all(&v2).unwrap();
        let virtual_dir = tmp.path().join("virtual");

        let p1 = publish_alias_atomic(&virtual_dir, "agy", &v1, false).unwrap();
        assert_eq!(std::fs::read_link(&p1).unwrap(), v1);

        // Non-replace conflict
        let err = publish_alias_atomic(&virtual_dir, "agy", &v2, false).unwrap_err();
        assert_eq!(err.0, SessionImageMountErrorKind::Conflict);

        // Atomic replacement
        let p2 = publish_alias_atomic(&virtual_dir, "agy", &v2, true).unwrap();
        assert_eq!(p1, p2);
        assert_eq!(std::fs::read_link(&p2).unwrap(), v2);

        // Ownership check on removal
        assert!(remove_owned_alias(&p2, &v1).is_err());
        assert!(remove_owned_alias(&p2, &v2).is_ok());
        assert!(!p2.exists());
    }

    #[test]
    fn discover_verified_bin_paths_rejects_symlink_escape() {
        let tmp = tempfile::tempdir().unwrap();
        let outside = tmp.path().join("outside-bin");
        let mount_root = tmp.path().join("mount");
        let access_path = tmp.path().join("access");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::create_dir_all(mount_root.join("usr/bin")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, mount_root.join("bin")).unwrap();

        let bins = discover_verified_bin_paths(&mount_root, &access_path);
        assert_eq!(
            bins,
            vec![access_path.join("usr/bin").to_string_lossy().into_owned()]
        );
        assert!(discover_verified_bin_paths(&tmp.path().join("missing"), &access_path).is_empty());
    }

    #[test]
    fn paths_helpers_validation_operations_journals_and_alias_guards() {
        let tmp = tempfile::tempdir().unwrap();
        let legacy = tmp.path().join("legacy-sandbox");
        let paths = AgentMountPaths::from_agent_dir(tmp.path().to_path_buf(), Some(legacy.clone()));
        assert_eq!(
            paths.physical_state_dir(),
            tmp.path().join("state/mounts/physical")
        );
        assert_eq!(
            paths.legacy_receipts_dir(),
            Some(legacy.join("session-image-mounts"))
        );
        assert_eq!(
            paths.legacy_erofs_mounts_root(),
            Some(legacy.join("erofs-mounts"))
        );
        assert!(paths
            .session_virtual_dir("inst-1")
            .unwrap()
            .ends_with("inst-1/mounts"));
        assert!(paths.session_virtual_dir("../bad").is_err());
        assert!(!current_namespace_id().is_empty());
        assert!(now_unix_seconds() > 0);

        assert_eq!(
            owner_scope_key(MountOwnerType::Agent, "agent-1", None),
            "agent:agent-1"
        );
        assert_eq!(
            owner_scope_key(MountOwnerType::Session, "agent-1", Some("inst-9")),
            "session:inst-9"
        );
        let fp1 = payload_fingerprint(&["a", "b"]);
        let fp2 = payload_fingerprint(&["ab", ""]);
        assert!(fp1.starts_with("sha256:"));
        assert_ne!(fp1, fp2);

        assert_eq!(validate_alias("tool_v1.0-rc").unwrap(), "tool_v1.0-rc");
        for bad in ["", ".hidden", "a/b", "a\\b", "a..b", "bad space"] {
            assert!(validate_alias(bad).is_err(), "alias {bad:?} must fail");
        }
        assert_eq!(sanitize_instance_segment("inst_01-a").unwrap(), "inst_01-a");
        for bad in ["", "a/b", "a..b", "bad.dot", "a b"] {
            assert!(
                sanitize_instance_segment(bad).is_err(),
                "segment {bad:?} must fail"
            );
        }

        let store = DurableMountStore::open(
            AgentMountPaths::from_root(tmp.path().join("store")),
            "agent-1".to_string(),
            "ns-1".to_string(),
            true,
        );
        assert_eq!(store.agent_id(), "agent-1");
        assert_eq!(store.namespace_id(), "ns-1");
        assert!(store.is_writable());

        let binding = sample_binding("b-1", MountOwnerType::Agent, "agent-1", "ns-1", "tool");
        assert_eq!(binding.owner_scope_key(), "agent:agent-1");
        store.write_binding(&binding).unwrap();
        assert_eq!(store.load_bindings().0.len(), 1);
        store.remove_binding("b-1");
        assert!(store.load_bindings().0.is_empty());

        // Operations write, load, foreign-agent filter, and prune past MAX_OPERATION_RECORDS.
        for idx in 0..(MAX_OPERATION_RECORDS + 3) {
            store
                .write_operation(&MountOperationRecord {
                    schema_version: MOUNT_RECORD_SCHEMA_VERSION,
                    operation_id: format!("op-{idx:04}"),
                    request_id: format!("req-{idx:04}"),
                    owner_scope_key: "agent:agent-1".to_string(),
                    owner_type: MountOwnerType::Agent,
                    agent_id: "agent-1".to_string(),
                    session_instance_id: None,
                    payload_fingerprint: fp1.clone(),
                    action: "mount".to_string(),
                    binding_id: Some("b-1".to_string()),
                    observed_state: MountObservedState::Ready,
                    revision: Some(idx as u64),
                    observed_at: 1000 + idx as i64,
                    error: None,
                    error_kind: None,
                })
                .unwrap();
        }
        store
            .write_operation(&MountOperationRecord {
                schema_version: MOUNT_RECORD_SCHEMA_VERSION,
                operation_id: "op-foreign".to_string(),
                request_id: "req-foreign".to_string(),
                owner_scope_key: "agent:other".to_string(),
                owner_type: MountOwnerType::Agent,
                agent_id: "other".to_string(),
                session_instance_id: None,
                payload_fingerprint: fp1,
                action: "mount".to_string(),
                binding_id: None,
                observed_state: MountObservedState::Failed,
                revision: None,
                observed_at: 999_999,
                error: Some("foreign".to_string()),
                error_kind: Some(SessionImageMountErrorKind::Unauthorized),
            })
            .unwrap();
        let ops = store.load_operations();
        assert!(!ops.contains_key("op-foreign"));
        assert!(ops.len() <= MAX_OPERATION_RECORDS);
        assert!(ops.contains_key(&format!("op-{:04}", MAX_OPERATION_RECORDS + 2)));

        // Journals write, load (filtering foreign agent/namespace), and remove.
        let own_journal = MountIntentJournal {
            schema_version: MOUNT_RECORD_SCHEMA_VERSION,
            operation_id: "j-own".to_string(),
            binding_id: "b-1".to_string(),
            consumer_id: "c-1".to_string(),
            owner_type: MountOwnerType::Agent,
            agent_id: "agent-1".to_string(),
            namespace_id: "ns-1".to_string(),
            session_instance_id: None,
            alias: Some("tool".to_string()),
            alias_path: None,
            mount_digest: None,
            generation: None,
            physical_path: None,
            stage: "pending".to_string(),
            created_at: 123,
        };
        let mut foreign_journal = own_journal.clone();
        foreign_journal.operation_id = "j-foreign".to_string();
        foreign_journal.namespace_id = "ns-other".to_string();
        store.write_journal(&own_journal).unwrap();
        store.write_journal(&foreign_journal).unwrap();
        let loaded_journals = store.load_journals();
        assert_eq!(loaded_journals.len(), 1);
        assert_eq!(loaded_journals[0].operation_id, "j-own");
        store.remove_journal("j-own");
        assert!(store.load_journals().is_empty());

        // Non-existent and non-symlink alias removal behavior.
        let missing_alias = tmp.path().join("missing-alias");
        assert!(remove_owned_alias(&missing_alias, Path::new("/tmp/x")).is_ok());
        let plain_file = tmp.path().join("plain-file");
        std::fs::write(&plain_file, "data").unwrap();
        assert!(remove_owned_alias(&plain_file, Path::new("/tmp/x")).is_err());

        // Symlinked parent directory is rejected by publish_alias_atomic.
        #[cfg(unix)]
        {
            let real_dir = tmp.path().join("real-parent");
            std::fs::create_dir_all(&real_dir).unwrap();
            let linked_parent = tmp.path().join("linked-parent");
            std::os::unix::fs::symlink(&real_dir, &linked_parent).unwrap();
            let err = publish_alias_atomic(&linked_parent, "tool", &real_dir, false).unwrap_err();
            assert_eq!(err.0, SessionImageMountErrorKind::Unauthorized);
        }
    }
}
