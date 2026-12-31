//! Managed native `agy login --no-browser` orchestration inside a disposable
//! `0700` temporary `HOME` (#5835).
//!
//! Security invariants:
//! - Never implements a custom OAuth client or extracts first-party client secrets.
//! - Always spawns the official `agy` binary with `HOME=<tmp>` and
//!   `AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1`, stripping conflicting vendor API keys.
//! - Never touches host `$HOME/.gemini/`.
//! - RAII [`TempLoginDirGuard`] deletes the disposable temp directory and all
//!   token files inside it on success, failure, cancel, TTL expiry, or drop.
//! - Never echoes raw authorization codes, callback URLs, or token bytes in logs
//!   or error strings.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use chrono::Utc;
use nession_protocol::contracts::agy_account::v1::{
    ServerAgyAccountErrorKind, AGY_LOGIN_CODE_MAX_LEN, AGY_LOGIN_FLOW_DEFAULT_TTL_SECS,
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::mpsc;

use crate::accounts::{
    current_euid, read_regular_file_no_follow, CONFLICTING_VENDOR_AUTH_KEYS,
    MAX_CREDENTIAL_FILE_BYTES, NATIVE_OAUTH_UNIFIED_SESSION_FILENAME,
    NATIVE_OAUTH_UNIFIED_TOKEN_FILENAME,
};
use crate::agent::{AGY_FORCE_FILE_TOKEN_STORAGE_DEFAULT, AGY_FORCE_FILE_TOKEN_STORAGE_ENV_KEY};
use crate::compat::{find_agy_in_path, parse_version_output};

const OAUTH_URL_PREFIX: &str = "https://accounts.google.com/o/oauth2/";
const OAUTH_URL_WAIT_TIMEOUT: Duration = Duration::from_secs(20);
const LOGIN_COMPLETE_TIMEOUT: Duration = Duration::from_secs(30);
const STATUS_PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// RAII guard guaranteeing removal of the disposable `0700` temp HOME.
pub struct TempLoginDirGuard {
    path: PathBuf,
}

impl TempLoginDirGuard {
    pub fn create() -> Result<Self, ManagedLoginError> {
        let dir = tempfile::Builder::new()
            .prefix("nession-agy-login-")
            .tempdir()
            .map_err(|e| {
                ManagedLoginError::new(
                    ServerAgyAccountErrorKind::LoginFailed,
                    format!("failed to create disposable login HOME: {}", e.kind()),
                )
            })?;
        let path = dir.keep();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o700));
        }
        Ok(Self { path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempLoginDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Safe error returned by managed login orchestration (never carries codes or tokens).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedLoginError {
    pub kind: ServerAgyAccountErrorKind,
    pub message: String,
}

impl ManagedLoginError {
    pub fn new(kind: ServerAgyAccountErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

impl fmt::Display for ManagedLoginError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind.as_code(), self.message)
    }
}

impl std::error::Error for ManagedLoginError {}

/// Successful result of `login-start`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedLoginStartResult {
    pub flow_id: String,
    pub oauth_url: String,
    pub expires_at: String,
}

/// Successful result of `login-complete` with strictly redacted `Debug`.
#[derive(Clone, PartialEq, Eq)]
pub struct ManagedLoginCompleteResult {
    pub display_identity: Option<String>,
    pub cli_version: Option<String>,
    pub unified_token_b64: String,
    pub unified_session_b64: Option<String>,
}

impl fmt::Debug for ManagedLoginCompleteResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ManagedLoginCompleteResult")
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

struct ActiveLoginFlow {
    flow_id: String,
    binary_path: PathBuf,
    temp_home: TempLoginDirGuard,
    child: Child,
    expires_at: Instant,
}

/// Single-flight coordinator for managed `agy login --no-browser` flows on an Agent.
pub struct AgyManagedLoginCoordinator {
    agy_binary_override: Option<PathBuf>,
    active: Arc<Mutex<Option<ActiveLoginFlow>>>,
}

impl Default for AgyManagedLoginCoordinator {
    fn default() -> Self {
        Self::new()
    }
}

impl AgyManagedLoginCoordinator {
    pub fn new() -> Self {
        Self {
            agy_binary_override: None,
            active: Arc::new(Mutex::new(None)),
        }
    }

    pub fn with_binary_override(mut self, binary_path: PathBuf) -> Self {
        self.agy_binary_override = Some(binary_path);
        self
    }

    fn resolve_agy_binary(&self) -> Result<PathBuf, ManagedLoginError> {
        if let Some(ref bin) = self.agy_binary_override {
            if bin.is_file() {
                return Ok(bin.clone());
            }
            return Err(ManagedLoginError::new(
                ServerAgyAccountErrorKind::AgyNotInstalled,
                "configured agy binary override was not found",
            ));
        }
        let path_env = std::env::var("PATH").unwrap_or_default();
        find_agy_in_path(&path_env).ok_or_else(|| {
            ManagedLoginError::new(
                ServerAgyAccountErrorKind::AgyNotInstalled,
                "agy binary not found in Agent PATH",
            )
        })
    }

    fn prune_expired_locked(slot: &mut Option<ActiveLoginFlow>) {
        if let Some(flow) = slot.as_ref() {
            if Instant::now() >= flow.expires_at {
                if let Some(mut expired) = slot.take() {
                    let _ = expired.child.start_kill();
                    drop(expired.temp_home);
                }
            }
        }
    }

    /// Spawn `HOME=<tmp> AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1 agy login --no-browser`,
    /// extract the native Google OAuth URL from stdout/stderr, and retain the
    /// waiting child until `complete_login`, `cancel_login`, or TTL expiry.
    pub async fn start_login(
        &self,
        flow_id: String,
        ttl_secs: Option<u64>,
    ) -> Result<ManagedLoginStartResult, ManagedLoginError> {
        if flow_id.trim().is_empty() {
            return Err(ManagedLoginError::new(
                ServerAgyAccountErrorKind::InvalidRequest,
                "flow_id is required",
            ));
        }
        let ttl = Duration::from_secs(
            ttl_secs
                .unwrap_or(AGY_LOGIN_FLOW_DEFAULT_TTL_SECS)
                .clamp(5, 600),
        );

        // Single-flight check before creating any temp HOME or child process.
        {
            let mut guard = self.active.lock().map_err(|_| {
                ManagedLoginError::new(ServerAgyAccountErrorKind::Internal, "login lock poisoned")
            })?;
            Self::prune_expired_locked(&mut guard);
            if guard.is_some() {
                return Err(ManagedLoginError::new(
                    ServerAgyAccountErrorKind::LoginInProgress,
                    "another managed AGY login flow is already active on this Agent",
                ));
            }
        }

        let binary_path = self.resolve_agy_binary()?;
        let temp_home = TempLoginDirGuard::create()?;

        let mut cmd = Command::new(&binary_path);
        cmd.args(["login", "--no-browser"])
            .env("HOME", temp_home.path())
            .env(
                AGY_FORCE_FILE_TOKEN_STORAGE_ENV_KEY,
                AGY_FORCE_FILE_TOKEN_STORAGE_DEFAULT,
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        for key in CONFLICTING_VENDOR_AUTH_KEYS {
            cmd.env_remove(key);
        }

        let mut child = cmd.spawn().map_err(|e| {
            ManagedLoginError::new(
                ServerAgyAccountErrorKind::LoginFailed,
                format!("failed to spawn agy login --no-browser: {}", e.kind()),
            )
        })?;

        let (tx, mut rx) = mpsc::channel::<String>(32);
        if let Some(stdout) = child.stdout.take() {
            let tx_out = tx.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(stdout).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if let Some(url) = extract_oauth_url(&line) {
                        let _ = tx_out.send(url).await;
                        break;
                    }
                }
            });
        }
        if let Some(stderr) = child.stderr.take() {
            let tx_err = tx;
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if let Some(url) = extract_oauth_url(&line) {
                        let _ = tx_err.send(url).await;
                        break;
                    }
                }
            });
        } else {
            drop(tx);
        }

        let oauth_url = match tokio::time::timeout(OAUTH_URL_WAIT_TIMEOUT, rx.recv()).await {
            Ok(Some(url)) => url,
            Ok(None) => {
                let _ = child.kill().await;
                return Err(ManagedLoginError::new(
                    ServerAgyAccountErrorKind::LoginFailed,
                    "agy login --no-browser exited before emitting a Google OAuth URL",
                ));
            }
            Err(_) => {
                let _ = child.kill().await;
                return Err(ManagedLoginError::new(
                    ServerAgyAccountErrorKind::LoginFailed,
                    "timed out waiting for agy login --no-browser to emit a Google OAuth URL",
                ));
            }
        };

        let expires_instant = Instant::now() + ttl;
        let expires_at = (Utc::now()
            + chrono::Duration::seconds(i64::try_from(ttl.as_secs()).unwrap_or(300)))
        .to_rfc3339();

        // Store atomically under single-flight guard; drop/kill if another race won.
        let mut stale_child = None;
        {
            let mut guard = self.active.lock().map_err(|_| {
                ManagedLoginError::new(ServerAgyAccountErrorKind::Internal, "login lock poisoned")
            })?;
            Self::prune_expired_locked(&mut guard);
            if guard.is_some() {
                stale_child = Some(child);
            } else {
                *guard = Some(ActiveLoginFlow {
                    flow_id: flow_id.clone(),
                    binary_path,
                    temp_home,
                    child,
                    expires_at: expires_instant,
                });
            }
        }
        if let Some(mut c) = stale_child {
            let _ = c.kill().await;
            return Err(ManagedLoginError::new(
                ServerAgyAccountErrorKind::LoginInProgress,
                "another managed AGY login flow is already active on this Agent",
            ));
        }

        // Guarantee temp HOME cleanup and child termination at TTL expiry even
        // if no subsequent call arrives from the Server or operator.
        let active_ref = Arc::clone(&self.active);
        let watchdog_flow_id = flow_id.clone();
        tokio::spawn(async move {
            tokio::time::sleep(ttl).await;
            let expired = {
                let Ok(mut guard) = active_ref.lock() else {
                    return;
                };
                match guard.take() {
                    Some(f) if f.flow_id == watchdog_flow_id => Some(f),
                    Some(other) => {
                        *guard = Some(other);
                        None
                    }
                    None => None,
                }
            };
            if let Some(mut f) = expired {
                let _ = f.child.kill().await;
                drop(f.temp_home);
            }
        });

        Ok(ManagedLoginStartResult {
            flow_id,
            oauth_url,
            expires_at,
        })
    }

    /// Submit the user-provided authorization code (or callback URL) to the
    /// waiting child's stdin, wait for exit 0, verify identity via
    /// `agy login --status` inside the disposable HOME, read the opaque native
    /// token files, and guarantee temp directory cleanup.
    pub async fn complete_login(
        &self,
        flow_id: &str,
        code_or_callback_url: &str,
    ) -> Result<ManagedLoginCompleteResult, ManagedLoginError> {
        let auth_code = extract_auth_code(code_or_callback_url)?;

        let mut flow = {
            let mut guard = self.active.lock().map_err(|_| {
                ManagedLoginError::new(ServerAgyAccountErrorKind::Internal, "login lock poisoned")
            })?;
            Self::prune_expired_locked(&mut guard);
            match guard.take() {
                Some(f) if f.flow_id == flow_id => f,
                Some(other) => {
                    *guard = Some(other);
                    return Err(ManagedLoginError::new(
                        ServerAgyAccountErrorKind::LoginExpired,
                        "managed AGY login flow not found or expired",
                    ));
                }
                None => {
                    return Err(ManagedLoginError::new(
                        ServerAgyAccountErrorKind::LoginExpired,
                        "managed AGY login flow not found or expired",
                    ));
                }
            }
        };

        // Keep `flow.temp_home` owned in this frame so Drop guarantees cleanup on every exit path.
        let mut stdin = flow.child.stdin.take().ok_or_else(|| {
            ManagedLoginError::new(
                ServerAgyAccountErrorKind::LoginFailed,
                "login child stdin was already closed",
            )
        })?;
        let line = format!("{auth_code}\n");
        let write_res = stdin.write_all(line.as_bytes()).await;
        let flush_res = if write_res.is_ok() {
            stdin.flush().await
        } else {
            Ok(())
        };
        drop(stdin);
        if write_res.is_err() || flush_res.is_err() {
            let _ = flow.child.kill().await;
            return Err(ManagedLoginError::new(
                ServerAgyAccountErrorKind::LoginFailed,
                "failed to deliver authorization code to agy login process",
            ));
        }

        let status = match tokio::time::timeout(LOGIN_COMPLETE_TIMEOUT, flow.child.wait()).await {
            Ok(Ok(s)) => s,
            Ok(Err(e)) => {
                return Err(ManagedLoginError::new(
                    ServerAgyAccountErrorKind::LoginFailed,
                    format!("failed waiting for agy login completion: {}", e.kind()),
                ));
            }
            Err(_) => {
                let _ = flow.child.kill().await;
                return Err(ManagedLoginError::new(
                    ServerAgyAccountErrorKind::LoginFailed,
                    "timed out waiting for agy login --no-browser to exit",
                ));
            }
        };
        if !status.success() {
            return Err(ManagedLoginError::new(
                ServerAgyAccountErrorKind::LoginFailed,
                format!(
                    "agy login --no-browser exited unsuccessfully (code {})",
                    status.code().unwrap_or(-1)
                ),
            ));
        }

        let (signed_in, display_identity) =
            probe_login_status_in_home(&flow.binary_path, flow.temp_home.path()).await?;
        if !signed_in {
            return Err(ManagedLoginError::new(
                ServerAgyAccountErrorKind::LoginFailed,
                "agy login --status did not confirm a signed-in account in the disposable HOME",
            ));
        }
        let cli_version = probe_cli_version(&flow.binary_path, flow.temp_home.path()).await;

        let agy_dir = flow
            .temp_home
            .path()
            .join(".gemini")
            .join("antigravity-cli");
        let uid = current_euid();
        let (unified_bytes, _) = read_regular_file_no_follow(
            &agy_dir.join(NATIVE_OAUTH_UNIFIED_TOKEN_FILENAME),
            uid,
            MAX_CREDENTIAL_FILE_BYTES,
            true,
        )
        .map_err(|e| {
            ManagedLoginError::new(
                ServerAgyAccountErrorKind::LoginFailed,
                format!("failed to read unified native token file: {}", e.code()),
            )
        })?;

        let session_path = agy_dir.join(NATIVE_OAUTH_UNIFIED_SESSION_FILENAME);
        let unified_session_b64 = if session_path.symlink_metadata().is_ok() {
            let (bytes, _) =
                read_regular_file_no_follow(&session_path, uid, MAX_CREDENTIAL_FILE_BYTES, false)
                    .map_err(|e| {
                    ManagedLoginError::new(
                        ServerAgyAccountErrorKind::LoginFailed,
                        format!("failed to read unified session marker file: {}", e.code()),
                    )
                })?;
            Some(BASE64_STANDARD.encode(bytes))
        } else {
            None
        };

        // Explicit drop guarantees temp dir removal before returning.
        drop(flow.temp_home);

        Ok(ManagedLoginCompleteResult {
            display_identity,
            cli_version,
            unified_token_b64: BASE64_STANDARD.encode(unified_bytes),
            unified_session_b64,
        })
    }

    /// Cancel an active login flow, terminate its child process, and wipe its temp HOME.
    pub async fn cancel_login(&self, flow_id: &str) -> bool {
        let taken = {
            let Ok(mut guard) = self.active.lock() else {
                return false;
            };
            Self::prune_expired_locked(&mut guard);
            match guard.take() {
                Some(f) if f.flow_id == flow_id => Some(f),
                Some(other) => {
                    *guard = Some(other);
                    None
                }
                None => None,
            }
        };
        if let Some(mut flow) = taken {
            let _ = flow.child.kill().await;
            drop(flow.temp_home);
            true
        } else {
            false
        }
    }
}

/// Extract a native `https://accounts.google.com/o/oauth2/...` URL from a stdout/stderr line.
pub fn extract_oauth_url(line: &str) -> Option<String> {
    let start = line.find(OAUTH_URL_PREFIX)?;
    let tail = line.get(start..)?;
    let end = tail
        .find(|c: char| c.is_whitespace() || c == '"' || c == '\'' || c == '>' || c == ')')
        .unwrap_or(tail.len());
    let candidate = tail.get(..end)?.trim();
    if candidate.starts_with(OAUTH_URL_PREFIX) && candidate.len() > OAUTH_URL_PREFIX.len() {
        Some(candidate.to_string())
    } else {
        None
    }
}

/// Accept either a raw authorization code or a full OAuth callback URL
/// (e.g., `https://antigravity.google/oauth-callback?code=...`) and return the
/// decoded code without echoing secrets in error messages.
pub fn extract_auth_code(input: &str) -> Result<String, ManagedLoginError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(ManagedLoginError::new(
            ServerAgyAccountErrorKind::InvalidRequest,
            "authorization code or callback URL is required",
        ));
    }
    if trimmed.len() > AGY_LOGIN_CODE_MAX_LEN {
        return Err(ManagedLoginError::new(
            ServerAgyAccountErrorKind::InvalidRequest,
            "authorization code or callback URL exceeds maximum length",
        ));
    }
    let code = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        let query = trimmed
            .split_once('?')
            .map(|(_, q)| q.split('#').next().unwrap_or(q))
            .ok_or_else(|| {
                ManagedLoginError::new(
                    ServerAgyAccountErrorKind::InvalidRequest,
                    "callback URL is missing query parameters",
                )
            })?;
        let mut found = None;
        for pair in query.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                if k == "code" && !v.is_empty() {
                    found = Some(percent_decode(v)?);
                    break;
                }
            }
        }
        found.ok_or_else(|| {
            ManagedLoginError::new(
                ServerAgyAccountErrorKind::InvalidRequest,
                "callback URL does not contain a code parameter",
            )
        })?
    } else {
        trimmed.to_string()
    };

    if code.is_empty() || code.chars().any(char::is_control) {
        return Err(ManagedLoginError::new(
            ServerAgyAccountErrorKind::InvalidRequest,
            "authorization code contains invalid characters",
        ));
    }
    Ok(code)
}

fn percent_decode(raw: &str) -> Result<String, ManagedLoginError> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes.get(i).copied().unwrap_or(0);
        if b == b'%' {
            let hi = bytes.get(i + 1).copied();
            let lo = bytes.get(i + 2).copied();
            let (Some(h), Some(l)) = (hi, lo) else {
                return Err(ManagedLoginError::new(
                    ServerAgyAccountErrorKind::InvalidRequest,
                    "malformed percent-encoding in callback URL",
                ));
            };
            let hex = [h, l];
            let s = std::str::from_utf8(&hex).map_err(|_| {
                ManagedLoginError::new(
                    ServerAgyAccountErrorKind::InvalidRequest,
                    "malformed percent-encoding in callback URL",
                )
            })?;
            let val = u8::from_str_radix(s, 16).map_err(|_| {
                ManagedLoginError::new(
                    ServerAgyAccountErrorKind::InvalidRequest,
                    "malformed percent-encoding in callback URL",
                )
            })?;
            out.push(val);
            i += 3;
        } else if b == b'+' {
            out.push(b' ');
            i += 1;
        } else {
            out.push(b);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| {
        ManagedLoginError::new(
            ServerAgyAccountErrorKind::InvalidRequest,
            "callback URL code parameter is not valid UTF-8",
        )
    })
}

/// Parse `agy login --status` output into `(signed_in, display_identity)`.
pub fn parse_login_status_identity(
    exit_ok: bool,
    stdout: &str,
    stderr: &str,
) -> (bool, Option<String>) {
    let combined = format!("{stdout}\n{stderr}");
    let lower = combined.to_ascii_lowercase();
    if !exit_ok || lower.contains("not signed in") || lower.contains("logged out") {
        return (false, None);
    }
    for line in combined.lines() {
        let trimmed = line.trim();
        let trimmed_lower = trimmed.to_ascii_lowercase();
        for prefix in ["signed in as ", "logged in as ", "account: ", "email: "] {
            if let Some(idx) = trimmed_lower.find(prefix) {
                if let Some(rest) = trimmed.get(idx + prefix.len()..) {
                    let identity = rest
                        .split_whitespace()
                        .next()
                        .unwrap_or("")
                        .trim_matches(|c: char| c == '"' || c == '\'' || c == ',' || c == ';');
                    if !identity.is_empty() && identity.len() <= 160 {
                        return (true, Some(identity.to_string()));
                    }
                }
            }
        }
        // Fallback: extract an email-shaped token on any line.
        for token in trimmed.split_whitespace() {
            let clean = token.trim_matches(|c: char| {
                c == '(' || c == ')' || c == '<' || c == '>' || c == ',' || c == ';' || c == '"'
            });
            if clean.contains('@')
                && clean.contains('.')
                && !clean.contains('/')
                && clean.len() <= 160
            {
                return (true, Some(clean.to_string()));
            }
        }
    }
    (exit_ok, None)
}

pub(crate) async fn probe_login_status_in_home(
    binary_path: &Path,
    home_dir: &Path,
) -> Result<(bool, Option<String>), ManagedLoginError> {
    let mut cmd = Command::new(binary_path);
    cmd.args(["login", "--status"])
        .env("HOME", home_dir)
        .env(
            AGY_FORCE_FILE_TOKEN_STORAGE_ENV_KEY,
            AGY_FORCE_FILE_TOKEN_STORAGE_DEFAULT,
        )
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for key in CONFLICTING_VENDOR_AUTH_KEYS {
        cmd.env_remove(key);
    }
    let output = tokio::time::timeout(STATUS_PROBE_TIMEOUT, cmd.output())
        .await
        .map_err(|_| {
            ManagedLoginError::new(
                ServerAgyAccountErrorKind::LoginFailed,
                "timed out running agy login --status",
            )
        })?
        .map_err(|e| {
            ManagedLoginError::new(
                ServerAgyAccountErrorKind::LoginFailed,
                format!("failed to run agy login --status: {}", e.kind()),
            )
        })?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    Ok(parse_login_status_identity(
        output.status.success(),
        &stdout,
        &stderr,
    ))
}

pub(crate) async fn probe_cli_version(binary_path: &Path, home_dir: &Path) -> Option<String> {
    let mut cmd = Command::new(binary_path);
    cmd.arg("--version")
        .env("HOME", home_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let output = tokio::time::timeout(STATUS_PROBE_TIMEOUT, cmd.output())
        .await
        .ok()?
        .ok()?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    parse_version_output(&stdout)
}
