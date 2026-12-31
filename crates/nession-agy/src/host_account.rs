//! Host-local AGY signed-in account observation, explicit-consent bundle export
//! for `sync_from_agent`, and single-active-account materialization (#5835).
//!
//! Ownership & safety invariants:
//! - Host `$HOME` is NEVER rewritten; `~/.gemini/config/` (MCP) and
//!   `~/.agents/skills/` stay untouched and shared across all accounts.
//! - Only `antigravity-oauth-token-unified` (+ optional `-unified-session`)
//!   under `$HOME/.gemini/antigravity-cli/` are observed, exported, or replaced.
//! - All reads/writes enforce `0700`/`0600`, owner UID, `O_NOFOLLOW`, and
//!   bounded sizes (`<= 256 KiB`).
//! - Switching to a different account fails closed with
//!   `agy_account_host_conflict` whenever any active AGY process/session
//!   (excluding the idle shared `agy server` daemon) occupies the host.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use chrono::Utc;
use nession_protocol::contracts::agy_account::v1::{
    AgentAgyAccountActivatePayload, AgyAccountHostConflict, AgyMaterializationMode,
    HostAgyAccountObservationStatus, HostAgyAccountStatus, ServerAgyAccountErrorKind,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::process::Command;

use crate::accounts::{
    atomic_write_private_file, current_euid, ensure_private_owned_dir, read_regular_file_no_follow,
    AccountStoreError, MAX_CREDENTIAL_FILE_BYTES, NATIVE_OAUTH_UNIFIED_SESSION_FILENAME,
    NATIVE_OAUTH_UNIFIED_TOKEN_FILENAME,
};
use crate::binding::read_shared_server_pid;
use crate::compat::find_agy_in_path;
use crate::managed_login::{probe_cli_version, probe_login_status_in_home};
use crate::process::is_agy_command;
use crate::session_context::AgySessionContext;

/// Persisted record tracking the host Agent's currently materialized Server account.
pub const HOST_ACTIVE_ACCOUNT_FILENAME: &str = "host-active-account.json";

const MAX_ACTIVE_RECORD_BYTES: usize = 16 * 1024;
const SERVER_STOP_TIMEOUT: Duration = Duration::from_secs(5);

/// Durable non-token metadata recording which Server account is materialized on this host.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostActiveAgyAccountRecord {
    pub account_id: String,
    pub alias: String,
    pub bundle_generation: u64,
    pub bundle_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_identity: Option<String>,
    pub activated_at: String,
}

impl fmt::Debug for HostActiveAgyAccountRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostActiveAgyAccountRecord")
            .field("account_id", &self.account_id)
            .field("alias", &self.alias)
            .field("bundle_generation", &self.bundle_generation)
            .field("bundle_sha256", &"[REDACTED]")
            .field("display_identity", &self.display_identity)
            .field("activated_at", &self.activated_at)
            .finish()
    }
}

/// Internal observation result returned to Server (`observed_bundle_sha256` stripped before Web).
#[derive(Clone, PartialEq, Eq)]
pub struct HostAgyObservation {
    pub host_status: HostAgyAccountStatus,
    pub observed_bundle_sha256: Option<String>,
}

impl fmt::Debug for HostAgyObservation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostAgyObservation")
            .field("host_status", &self.host_status)
            .field(
                "observed_bundle_sha256",
                &self.observed_bundle_sha256.as_ref().map(|_| "[REDACTED]"),
            )
            .finish()
    }
}

/// Internal exported bundle from host `$HOME/.gemini/antigravity-cli/`.
#[derive(Clone, PartialEq, Eq)]
pub struct HostExportedBundle {
    pub display_identity: Option<String>,
    pub cli_version: Option<String>,
    pub unified_token_b64: String,
    pub unified_session_b64: Option<String>,
}

impl fmt::Debug for HostExportedBundle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostExportedBundle")
            .field("display_identity", &self.display_identity)
            .field("cli_version", &self.cli_version)
            .field("unified_token_b64", &"[REDACTED]")
            .field(
                "unified_session_b64",
                &self.unified_session_b64.as_ref().map(|_| "[REDACTED]"),
            )
            .finish()
    }
}

/// Outcome of `activate_host_account`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostActivateOutcome {
    pub already_active: bool,
    pub restarted_idle_server: bool,
    pub host_status: HostAgyAccountStatus,
}

/// Structured refusal from `activate_host_account` or `export_host_bundle`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostAccountError {
    pub kind: ServerAgyAccountErrorKind,
    pub message: String,
    pub conflict: Option<AgyAccountHostConflict>,
}

impl HostAccountError {
    pub fn new(kind: ServerAgyAccountErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            conflict: None,
        }
    }

    pub fn conflict(conflict: AgyAccountHostConflict, message: impl Into<String>) -> Self {
        Self {
            kind: ServerAgyAccountErrorKind::AgyAccountHostConflict,
            message: message.into(),
            conflict: Some(conflict),
        }
    }
}

/// Deterministic SHA-256 digest matching Server `crypto::compute_bundle_sha256`.
pub fn compute_bundle_sha256(unified: &[u8], session: Option<&[u8]>) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"nession-agy-bundle-v1\0");
    hasher.update((unified.len() as u64).to_be_bytes());
    hasher.update(unified);
    match session {
        Some(bytes) => {
            hasher.update([1u8]);
            hasher.update((bytes.len() as u64).to_be_bytes());
            hasher.update(bytes);
        }
        None => hasher.update([0u8]),
    }
    let digest = hasher.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Manages the single active native AGY account materialized under host `$HOME`.
pub struct HostAgyAccountManager {
    data_dir: PathBuf,
    host_home: PathBuf,
    agy_binary_override: Option<PathBuf>,
    context: Arc<dyn AgySessionContext>,
}

type HostTokenFiles = (Vec<u8>, Option<Vec<u8>>);

impl HostAgyAccountManager {
    pub fn new(data_dir: PathBuf, host_home: PathBuf, context: Arc<dyn AgySessionContext>) -> Self {
        Self {
            data_dir,
            host_home,
            agy_binary_override: None,
            context,
        }
    }

    pub fn with_binary_override(mut self, binary_path: PathBuf) -> Self {
        self.agy_binary_override = Some(binary_path);
        self
    }

    pub fn host_agy_root(&self) -> PathBuf {
        self.host_home.join(".gemini").join("antigravity-cli")
    }

    fn resolve_agy_binary(&self) -> Option<PathBuf> {
        if let Some(ref bin) = self.agy_binary_override {
            return bin.is_file().then(|| bin.clone());
        }
        let path_env = std::env::var("PATH").unwrap_or_default();
        find_agy_in_path(&path_env)
    }

    /// Read `host-active-account.json` if present and safe.
    pub fn read_active_record(&self) -> Option<HostActiveAgyAccountRecord> {
        let path = self.data_dir.join(HOST_ACTIVE_ACCOUNT_FILENAME);
        let (bytes, _) =
            read_regular_file_no_follow(&path, current_euid(), MAX_ACTIVE_RECORD_BYTES, true)
                .ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    fn write_active_record(
        &self,
        record: &HostActiveAgyAccountRecord,
    ) -> Result<(), HostAccountError> {
        let uid = current_euid();
        ensure_private_owned_dir(&self.data_dir, uid).map_err(|e| {
            HostAccountError::new(ServerAgyAccountErrorKind::SecurityViolation, e.to_string())
        })?;
        let bytes = serde_json::to_vec_pretty(record).map_err(|e| {
            HostAccountError::new(
                ServerAgyAccountErrorKind::Internal,
                format!("serialize active record failed: {e}"),
            )
        })?;
        atomic_write_private_file(&self.data_dir, HOST_ACTIVE_ACCOUNT_FILENAME, &bytes).map_err(
            |e| HostAccountError::new(ServerAgyAccountErrorKind::SecurityViolation, e.to_string()),
        )
    }

    fn read_host_token_files(&self) -> Result<Option<HostTokenFiles>, HostAccountError> {
        let root = self.host_agy_root();
        let unified_path = root.join(NATIVE_OAUTH_UNIFIED_TOKEN_FILENAME);
        match unified_path.symlink_metadata() {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => {
                return Err(HostAccountError::new(
                    ServerAgyAccountErrorKind::SecurityViolation,
                    format!("failed to stat host token file: {}", e.kind()),
                ));
            }
        }
        let uid = current_euid();
        let (unified_bytes, _) =
            read_regular_file_no_follow(&unified_path, uid, MAX_CREDENTIAL_FILE_BYTES, true)
                .map_err(map_store_err_to_host_err)?;
        let session_path = root.join(NATIVE_OAUTH_UNIFIED_SESSION_FILENAME);
        let session_bytes = match session_path.symlink_metadata() {
            Ok(_) => {
                let (bytes, _) = read_regular_file_no_follow(
                    &session_path,
                    uid,
                    MAX_CREDENTIAL_FILE_BYTES,
                    false,
                )
                .map_err(map_store_err_to_host_err)?;
                Some(bytes)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => {
                return Err(HostAccountError::new(
                    ServerAgyAccountErrorKind::SecurityViolation,
                    format!("failed to stat host session token file: {}", e.kind()),
                ));
            }
        };
        Ok(Some((unified_bytes, session_bytes)))
    }

    async fn collect_occupancy(&self) -> (Vec<String>, u32, Vec<(String, Option<String>, u32)>) {
        let shared_server_pid = read_shared_server_pid(&self.host_agy_root());
        let rows = self.context.active_agy_host_occupancy().await;
        let mut sessions = Vec::new();
        let mut total_procs = 0u32;
        let mut detail = Vec::new();
        for row in rows {
            let count = u32::try_from(
                row.live_agy_pids
                    .into_iter()
                    .filter(|pid| Some(*pid) != shared_server_pid)
                    .count(),
            )
            .unwrap_or(u32::MAX);
            if count > 0 || row.selected_alias.is_some() {
                if count > 0 {
                    sessions.push(row.session_name.clone());
                    total_procs = total_procs.saturating_add(count);
                }
                detail.push((row.session_name, row.selected_alias, count));
            }
        }
        (sessions, total_procs, detail)
    }

    /// Observe the host Agent's current `$HOME/.gemini/antigravity-cli/` sign-in state.
    pub async fn observe_host_status(&self, agent_id: &str) -> HostAgyObservation {
        let observed_at = Utc::now().to_rfc3339();
        let binary = self.resolve_agy_binary();
        let agy_installed = binary.is_some();
        let cli_version = if let Some(ref bin) = binary {
            probe_cli_version(bin, &self.host_home).await
        } else {
            None
        };
        let (signed_in_by_cli, cli_identity) = if let Some(ref bin) = binary {
            probe_login_status_in_home(bin, &self.host_home)
                .await
                .unwrap_or((false, None))
        } else {
            (false, None)
        };

        let token_files = self.read_host_token_files().ok().flatten();
        let observed_bundle_sha256 = token_files
            .as_ref()
            .map(|(u, s)| compute_bundle_sha256(u, s.as_deref()));

        let active_record = self.read_active_record();
        let (active_agy_sessions, active_agy_process_count, _) = self.collect_occupancy().await;

        let has_local_creds = token_files.is_some() || signed_in_by_cli;
        let status = match (
            has_local_creds,
            active_record.as_ref(),
            observed_bundle_sha256.as_deref(),
        ) {
            (false, _, _) => HostAgyAccountObservationStatus::SignedOut,
            (true, Some(rec), Some(obs_sha)) if obs_sha == rec.bundle_sha256 => {
                HostAgyAccountObservationStatus::Synced
            }
            (true, Some(_), _) => HostAgyAccountObservationStatus::Drifted,
            (true, None, _) => HostAgyAccountObservationStatus::UnsyncedLocal,
        };

        let display_identity = cli_identity.or_else(|| {
            active_record
                .as_ref()
                .and_then(|r| r.display_identity.clone())
        });

        HostAgyObservation {
            host_status: HostAgyAccountStatus {
                agent_id: agent_id.to_string(),
                status,
                agy_installed,
                cli_version,
                display_identity,
                active_account_id: active_record.as_ref().map(|r| r.account_id.clone()),
                active_alias: active_record.as_ref().map(|r| r.alias.clone()),
                active_bundle_generation: active_record.as_ref().map(|r| r.bundle_generation),
                active_agy_sessions,
                active_agy_process_count,
                observed_at,
            },
            observed_bundle_sha256,
        }
    }

    /// Read and export host `$HOME/.gemini/antigravity-cli/` opaque token files
    /// for explicit-consent `sync_from_agent`.
    pub async fn export_host_bundle(&self) -> Result<HostExportedBundle, HostAccountError> {
        let Some((unified_bytes, session_bytes)) = self.read_host_token_files()? else {
            return Err(HostAccountError::new(
                ServerAgyAccountErrorKind::HostNotSignedIn,
                "no native AGY unified OAuth token file found under host ~/.gemini/antigravity-cli/",
            ));
        };

        let (display_identity, cli_version) = if let Some(bin) = self.resolve_agy_binary() {
            let (_, id) = probe_login_status_in_home(&bin, &self.host_home)
                .await
                .unwrap_or((true, None));
            let ver = probe_cli_version(&bin, &self.host_home).await;
            (id, ver)
        } else {
            (None, None)
        };

        Ok(HostExportedBundle {
            display_identity,
            cli_version,
            unified_token_b64: BASE64_STANDARD.encode(unified_bytes),
            unified_session_b64: session_bytes.map(|b| BASE64_STANDARD.encode(b)),
        })
    }

    /// Check whether switching this host to `target_alias` conflicts with any
    /// live AGY process/session currently occupying the host under a different account.
    pub async fn check_host_conflict(&self, target_alias: &str) -> Option<AgyAccountHostConflict> {
        let active_record = self.read_active_record();
        let (_, _, detail) = self.collect_occupancy().await;

        let mut conflicting_sessions = Vec::new();
        let mut conflicting_procs = 0u32;
        let mut occupying_alias = active_record
            .as_ref()
            .map(|r| r.alias.clone())
            .unwrap_or_else(|| "local-unsynced".to_string());
        let mut occupying_account_id = active_record.as_ref().map(|r| r.account_id.clone());

        let record_differs = active_record
            .as_ref()
            .is_some_and(|rec| !rec.alias.eq_ignore_ascii_case(target_alias));
        let unsynced_local_exists =
            active_record.is_none() && self.read_host_token_files().ok().flatten().is_some();

        for (session_name, selected_alias, proc_count) in detail {
            if let Some(sel) = selected_alias {
                if !sel.eq_ignore_ascii_case(target_alias) && proc_count > 0 {
                    occupying_alias = sel;
                    occupying_account_id = None;
                    conflicting_sessions.push(session_name);
                    conflicting_procs = conflicting_procs.saturating_add(proc_count);
                    continue;
                }
            }
            if (record_differs || unsynced_local_exists) && proc_count > 0 {
                conflicting_sessions.push(session_name);
                conflicting_procs = conflicting_procs.saturating_add(proc_count);
            }
        }

        if conflicting_procs > 0 {
            conflicting_sessions.sort();
            conflicting_sessions.dedup();
            Some(AgyAccountHostConflict {
                occupying_account_id,
                occupying_alias,
                occupying_sessions: conflicting_sessions,
                occupying_process_count: conflicting_procs,
            })
        } else {
            None
        }
    }

    /// Materialize a Server-delivered opaque token bundle into host
    /// `$HOME/.gemini/antigravity-cli/` while preserving host `HOME`,
    /// `~/.gemini/config/`, and `~/.agents/skills/`.
    pub async fn activate_host_account(
        &self,
        agent_id: &str,
        req: &AgentAgyAccountActivatePayload,
    ) -> Result<HostActivateOutcome, HostAccountError> {
        if req.mode == AgyMaterializationMode::ContainerBindMount {
            return Err(HostAccountError::new(
                ServerAgyAccountErrorKind::Unavailable,
                "container_bind_mount materialization is not yet enabled on this host Agent",
            ));
        }

        let unified_bytes = BASE64_STANDARD
            .decode(req.unified_token_b64.trim())
            .map_err(|_| {
                HostAccountError::new(
                    ServerAgyAccountErrorKind::InvalidRequest,
                    "invalid base64 in unified token bundle",
                )
            })?;
        if unified_bytes.is_empty() || unified_bytes.len() > MAX_CREDENTIAL_FILE_BYTES {
            return Err(HostAccountError::new(
                ServerAgyAccountErrorKind::InvalidRequest,
                "unified token file is empty or exceeds size limit",
            ));
        }
        let session_bytes = match req.unified_session_b64.as_deref() {
            Some(raw) => {
                let bytes = BASE64_STANDARD.decode(raw.trim()).map_err(|_| {
                    HostAccountError::new(
                        ServerAgyAccountErrorKind::InvalidRequest,
                        "invalid base64 in unified session marker bundle",
                    )
                })?;
                if bytes.len() > MAX_CREDENTIAL_FILE_BYTES {
                    return Err(HostAccountError::new(
                        ServerAgyAccountErrorKind::InvalidRequest,
                        "unified session marker file exceeds size limit",
                    ));
                }
                Some(bytes)
            }
            None => None,
        };
        let target_sha256 = compute_bundle_sha256(&unified_bytes, session_bytes.as_deref());

        if req.record_sync_only {
            self.write_active_record(&HostActiveAgyAccountRecord {
                account_id: req.account_id.clone(),
                alias: req.alias.clone(),
                bundle_generation: req.bundle_generation,
                bundle_sha256: target_sha256,
                display_identity: req.display_identity.clone(),
                activated_at: Utc::now().to_rfc3339(),
            })?;
            let obs = self.observe_host_status(agent_id).await;
            return Ok(HostActivateOutcome {
                already_active: true,
                restarted_idle_server: false,
                host_status: obs.host_status,
            });
        }

        // Idempotent fast-path when matching account/generation/hash is already active on disk.
        if let Some(rec) = self.read_active_record() {
            if rec.account_id == req.account_id
                && rec.alias.eq_ignore_ascii_case(&req.alias)
                && rec.bundle_generation == req.bundle_generation
            {
                if let Ok(Some((disk_u, disk_s))) = self.read_host_token_files() {
                    if compute_bundle_sha256(&disk_u, disk_s.as_deref()) == target_sha256 {
                        let obs = self.observe_host_status(agent_id).await;
                        return Ok(HostActivateOutcome {
                            already_active: true,
                            restarted_idle_server: false,
                            host_status: obs.host_status,
                        });
                    }
                }
            }
        }

        // Fail closed with agy_account_host_conflict when another account has active processes.
        if let Some(conflict) = self.check_host_conflict(&req.alias).await {
            let msg = format!(
                "cannot switch host AGY account to `{}`; occupying account `{}` has {} active AGY process(es) in session(s): {}",
                req.alias,
                conflict.occupying_alias,
                conflict.occupying_process_count,
                conflict.occupying_sessions.join(", ")
            );
            return Err(HostAccountError::conflict(conflict, msg));
        }

        // Atomically materialize token files into $HOME/.gemini/antigravity-cli/
        // without touching ~/.gemini/config/ or ~/.agents/skills/.
        let uid = current_euid();
        let gemini_dir = self.host_home.join(".gemini");
        ensure_private_owned_dir(&gemini_dir, uid).map_err(map_store_err_to_host_err)?;
        let agy_root = gemini_dir.join("antigravity-cli");
        ensure_private_owned_dir(&agy_root, uid).map_err(map_store_err_to_host_err)?;

        atomic_write_private_file(
            &agy_root,
            NATIVE_OAUTH_UNIFIED_TOKEN_FILENAME,
            &unified_bytes,
        )
        .map_err(map_store_err_to_host_err)?;
        match session_bytes.as_deref() {
            Some(bytes) => {
                atomic_write_private_file(&agy_root, NATIVE_OAUTH_UNIFIED_SESSION_FILENAME, bytes)
                    .map_err(map_store_err_to_host_err)?;
            }
            None => {
                let session_path = agy_root.join(NATIVE_OAUTH_UNIFIED_SESSION_FILENAME);
                if session_path.symlink_metadata().is_ok() {
                    let _ = fs::remove_file(&session_path);
                }
            }
        }

        let restarted_idle_server = self.stop_idle_shared_server(&agy_root).await;

        self.write_active_record(&HostActiveAgyAccountRecord {
            account_id: req.account_id.clone(),
            alias: req.alias.clone(),
            bundle_generation: req.bundle_generation,
            bundle_sha256: target_sha256,
            display_identity: req.display_identity.clone(),
            activated_at: Utc::now().to_rfc3339(),
        })?;

        let obs = self.observe_host_status(agent_id).await;
        Ok(HostActivateOutcome {
            already_active: false,
            restarted_idle_server,
            host_status: obs.host_status,
        })
    }

    async fn stop_idle_shared_server(&self, agy_root: &Path) -> bool {
        let Some(pid) = read_shared_server_pid(agy_root) else {
            return false;
        };
        if let Some(bin) = self.resolve_agy_binary() {
            let mut cmd = Command::new(&bin);
            cmd.args(["server", "stop"])
                .env("HOME", &self.host_home)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .kill_on_drop(true);
            if let Ok(Ok(status)) = tokio::time::timeout(SERVER_STOP_TIMEOUT, cmd.status()).await {
                if status.success() {
                    return true;
                }
            }
        }
        #[cfg(unix)]
        {
            if let Ok(pid_i32) = i32::try_from(pid) {
                if pid_i32 > 0 && pid_looks_like_agy(pid).await {
                    // SAFETY: sends SIGTERM only after confirming the PID from this user's
                    // cli-server.json still resolves to an `agy` process.
                    let alive = unsafe { libc::kill(pid_i32, 0) } == 0;
                    if alive {
                        unsafe {
                            let _ = libc::kill(pid_i32, libc::SIGTERM);
                        }
                        return true;
                    }
                }
            }
        }
        false
    }
}

#[cfg(unix)]
async fn pid_looks_like_agy(pid: u32) -> bool {
    let Ok(output) = tokio::time::timeout(
        Duration::from_secs(2),
        Command::new("ps")
            .args(["-p", &pid.to_string(), "-o", "comm="])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output(),
    )
    .await
    else {
        return false;
    };
    let Ok(out) = output else {
        return false;
    };
    if !out.status.success() {
        return false;
    }
    let comm = String::from_utf8_lossy(&out.stdout);
    let trimmed = comm.trim();
    !trimmed.is_empty() && is_agy_command(trimmed)
}

fn map_store_err_to_host_err(err: AccountStoreError) -> HostAccountError {
    let kind = match err {
        AccountStoreError::SymlinkDenied
        | AccountStoreError::OwnerMismatch
        | AccountStoreError::PermissionDenied
        | AccountStoreError::InvalidPath => ServerAgyAccountErrorKind::SecurityViolation,
        AccountStoreError::NotFound => ServerAgyAccountErrorKind::HostNotSignedIn,
        AccountStoreError::TransientOrMalformedCredential => {
            ServerAgyAccountErrorKind::InvalidRequest
        }
        _ => ServerAgyAccountErrorKind::Internal,
    };
    HostAccountError::new(kind, err.to_string())
}
