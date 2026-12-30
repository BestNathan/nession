//! Provider-neutral Workspace Trust contract and shared durability helpers (#5787).
//!
//! Each Coding Agent adapter (`nession-claude-code`, `nession-codex`,
//! `nession-agy`) owns how it records and removes workspace trust for a
//! resolved Session working directory. This module owns only:
//! - the [`WorkspaceTrustAdapter`] trait and shared outcome/error types;
//! - authorization checks refusing `$HOME`, any ancestor of `$HOME`, and
//!   worktree base roots (or their ancestors);
//! - advisory `flock` locking + same-directory temp-file atomic rename
//!   (`0600` for new files, preserving existing permissions, never unlinking
//!   the sidecar lock file).

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use async_trait::async_trait;

const LOCK_SUFFIX: &str = ".nession-trust.lock";
static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// Live, host-resolved context passed to every [`WorkspaceTrustAdapter`].
#[derive(Debug, Clone)]
pub struct WorkspaceTrustContext {
    /// Canonical working directory resolved by the owning Agent host.
    /// Never caller-supplied, never `$HOME`, never a worktree base root.
    pub canonical_working_dir: PathBuf,
    /// Session-resolved `$HOME` directory (from `#170` ENV or user home).
    pub home_dir: Option<PathBuf>,
    /// Live `#170` Session environment variables (e.g. `CLAUDE_CONFIG_DIR`,
    /// `CODEX_HOME`, `AGY_CONFIG_DIR`). Never the Agent daemon's env.
    pub env: BTreeMap<String, String>,
    /// Authorized worktree base root (e.g. `~/.nession/worktrees/<location_id>`),
    /// refused as a trust target itself (and its ancestors).
    pub worktree_base_root: Option<PathBuf>,
    /// `true` when `canonical_working_dir` is a linked Git worktree sharing its
    /// main repository's `common_dir`.
    pub is_linked_worktree: bool,
    /// Number of active Sessions still sharing this repository/workspace key.
    pub active_sessions_on_key: usize,
    /// `true` when invoked inside an isolated Sandbox mount namespace for `/workspace`.
    pub sandbox_internal: bool,
}

impl WorkspaceTrustContext {
    /// Look up a non-empty trimmed env variable from the live Session env.
    pub fn env_var(&self, key: &str) -> Option<&str> {
        self.env
            .get(key)
            .map(String::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty())
    }

    /// Resolve `$HOME` from explicit `home_dir` or `env["HOME"]`.
    pub fn resolved_home(&self) -> Option<PathBuf> {
        self.home_dir
            .clone()
            .or_else(|| self.env_var("HOME").map(PathBuf::from))
    }
}

/// Successful result of `trust_workspace`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustOutcome {
    pub provider_id: &'static str,
    pub config_file: PathBuf,
    pub key: String,
    pub changed: bool,
}

/// Successful result of `untrust_workspace`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UntrustOutcome {
    /// Exact entry was removed from the provider config file.
    Removed {
        provider_id: &'static str,
        config_file: PathBuf,
        key: String,
    },
    /// No matching entry existed; config file was left untouched.
    NotPresent {
        provider_id: &'static str,
        config_file: PathBuf,
        key: String,
    },
    /// Entry was intentionally kept because it is shared (e.g. Claude linked
    /// worktree sharing main repository key, or active sibling Sessions remain).
    RetainedSharedKey {
        provider_id: &'static str,
        config_file: PathBuf,
        key: String,
        reason: String,
    },
}

/// Failure modes shared by every [`WorkspaceTrustAdapter`].
///
/// Messages never include file contents, so unrelated credentials or settings
/// cannot leak through logs or tool replies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceTrustError {
    Unavailable(String),
    Invalid(String),
    Unauthorized(String),
    Malformed(String),
    Unreadable(String),
    WriteFailed(String),
}

impl std::fmt::Display for WorkspaceTrustError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable(msg) => write!(f, "workspace trust unavailable: {msg}"),
            Self::Invalid(msg) => write!(f, "workspace trust invalid: {msg}"),
            Self::Unauthorized(msg) => write!(f, "workspace trust refused: {msg}"),
            Self::Malformed(msg) => write!(f, "malformed provider config: {msg}"),
            Self::Unreadable(msg) => write!(f, "unreadable provider config: {msg}"),
            Self::WriteFailed(msg) => write!(f, "workspace trust write failed: {msg}"),
        }
    }
}

impl std::error::Error for WorkspaceTrustError {}

/// Single provider-neutral adapter seam for workspace directory trust (#5787).
#[async_trait]
pub trait WorkspaceTrustAdapter: Send + Sync {
    /// Stable provider identifier (`claude-code`, `codex`, `agy`).
    fn provider_id(&self) -> &'static str;

    /// Idempotently record trust for `ctx.canonical_working_dir`.
    async fn trust_workspace(
        &self,
        ctx: &WorkspaceTrustContext,
    ) -> Result<TrustOutcome, WorkspaceTrustError>;

    /// Remove trust for a cleanly removed `nession_managed` worktree, or return
    /// [`UntrustOutcome::RetainedSharedKey`] when the key is shared.
    async fn untrust_workspace(
        &self,
        ctx: &WorkspaceTrustContext,
    ) -> Result<UntrustOutcome, WorkspaceTrustError>;
}

/// Authorize a candidate directory before mutating provider trust config.
///
/// Refuses:
/// - non-absolute paths or paths containing `..`;
/// - when `require_existing_dir` is true, missing paths or non-directories;
/// - `$HOME` or any ancestor of `$HOME` (including `/`);
/// - `worktree_base_root` or any ancestor of `worktree_base_root`.
pub fn authorize_trust_path(
    target: &Path,
    home_dir: Option<&Path>,
    worktree_base_root: Option<&Path>,
    require_existing_dir: bool,
) -> Result<PathBuf, WorkspaceTrustError> {
    if !target.is_absolute() {
        return Err(WorkspaceTrustError::Unauthorized(format!(
            "target `{}` must be an absolute path",
            target.display()
        )));
    }
    if target
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(WorkspaceTrustError::Unauthorized(format!(
            "target `{}` must not contain '..'",
            target.display()
        )));
    }

    let canonical = if require_existing_dir {
        let resolved = fs::canonicalize(target).map_err(|error| {
            WorkspaceTrustError::Unavailable(format!(
                "working directory `{}` cannot be resolved: {error}",
                target.display()
            ))
        })?;
        if !resolved.is_dir() {
            return Err(WorkspaceTrustError::Unavailable(format!(
                "working directory `{}` is not a directory",
                resolved.display()
            )));
        }
        resolved
    } else {
        fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf())
    };

    if canonical.parent().is_none() {
        return Err(WorkspaceTrustError::Unauthorized(
            "filesystem root `/` cannot be trusted".to_string(),
        ));
    }

    if let Some(home) = home_dir {
        let canonical_home = fs::canonicalize(home).unwrap_or_else(|_| home.to_path_buf());
        if canonical_home.starts_with(&canonical) {
            return Err(WorkspaceTrustError::Unauthorized(format!(
                "refusing to trust `{}` because it is `$HOME` or an ancestor of `$HOME`",
                canonical.display()
            )));
        }
    }

    if let Some(base) = worktree_base_root {
        let canonical_base = fs::canonicalize(base).unwrap_or_else(|_| base.to_path_buf());
        if canonical_base.starts_with(&canonical) {
            return Err(WorkspaceTrustError::Unauthorized(format!(
                "refusing to trust `{}` because it is the worktree base root or an ancestor",
                canonical.display()
            )));
        }
    }

    Ok(canonical)
}

/// Follow an existing config file through symlinks so a linked configuration is
/// updated in place rather than replaced by a regular file.
pub fn resolve_config_file(config_file: &Path) -> Result<PathBuf, WorkspaceTrustError> {
    match fs::symlink_metadata(config_file) {
        Ok(_) => fs::canonicalize(config_file).map_err(|error| {
            WorkspaceTrustError::Unreadable(format!(
                "{} cannot be resolved: {error}",
                config_file.display()
            ))
        }),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(config_file.to_path_buf())
        }
        Err(error) => Err(WorkspaceTrustError::Unreadable(format!(
            "{}: {error}",
            config_file.display()
        ))),
    }
}

/// Acquire an exclusive advisory `flock` on the sidecar lock file beside
/// `config_file` for the duration of `f`. Never unlinks the lock file.
pub fn with_advisory_flock<T, F>(config_file: &Path, f: F) -> Result<T, WorkspaceTrustError>
where
    F: FnOnce() -> Result<T, WorkspaceTrustError>,
{
    let parent = config_file.parent().ok_or_else(|| {
        WorkspaceTrustError::WriteFailed(format!(
            "config file `{}` has no parent directory",
            config_file.display()
        ))
    })?;
    fs::create_dir_all(parent).map_err(|error| {
        WorkspaceTrustError::WriteFailed(format!(
            "config directory `{}` could not be created: {error}",
            parent.display()
        ))
    })?;

    let mut lock_name = config_file.as_os_str().to_os_string();
    lock_name.push(LOCK_SUFFIX);
    let lock_path = PathBuf::from(lock_name);

    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true);
    set_private_mode(&mut options);
    let lock_file = options.open(&lock_path).map_err(|error| {
        WorkspaceTrustError::WriteFailed(format!(
            "trust lock `{}` could not be opened: {error}",
            lock_path.display()
        ))
    })?;
    let _guard = TrustLockGuard::lock(&lock_file)?;
    f()
}

/// Atomically replace `config_file` using a same-directory temp file + `rename`.
///
/// New files are created with `0600` permissions; existing files preserve their
/// permission bits.
pub fn atomic_write_file(
    config_file: &Path,
    bytes: &[u8],
    existing_permissions: Option<fs::Permissions>,
) -> Result<(), WorkspaceTrustError> {
    let dir = config_file.parent().ok_or_else(|| {
        WorkspaceTrustError::WriteFailed(format!(
            "config file `{}` has no parent directory",
            config_file.display()
        ))
    })?;
    let seq = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let temp = dir.join(format!(".nession-trust-{}-{seq}.tmp", std::process::id()));

    let result = (|| -> io::Result<()> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        set_private_mode(&mut options);
        let mut file = options.open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        if let Some(perms) = existing_permissions {
            fs::set_permissions(&temp, perms)?;
        }
        fs::rename(&temp, config_file)
    })();

    if let Err(error) = result {
        let _ = fs::remove_file(&temp);
        return Err(WorkspaceTrustError::WriteFailed(format!(
            "{}: {error}",
            config_file.display()
        )));
    }

    if let Ok(dir_file) = File::open(dir) {
        let _ = dir_file.sync_all();
    }
    Ok(())
}

fn set_private_mode(options: &mut OpenOptions) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    #[cfg(not(unix))]
    {
        let _ = options;
    }
}

struct TrustLockGuard<'a> {
    file: &'a File,
}

impl<'a> TrustLockGuard<'a> {
    fn lock(file: &'a File) -> Result<Self, WorkspaceTrustError> {
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) };
            if rc != 0 {
                return Err(WorkspaceTrustError::WriteFailed(format!(
                    "flock failed: {}",
                    io::Error::last_os_error()
                )));
            }
        }
        #[cfg(not(unix))]
        {
            let _ = file;
        }
        Ok(Self { file })
    }
}

impl Drop for TrustLockGuard<'_> {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            let _ = unsafe { libc::flock(self.file.as_raw_fd(), libc::LOCK_UN) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authorize_refuses_home_ancestors_root_and_worktree_base() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let worktrees = home.join(".nession/worktrees/loc-1");
        let wt = worktrees.join("feat-a");
        fs::create_dir_all(&wt).unwrap();

        assert!(authorize_trust_path(Path::new("/"), Some(&home), Some(&worktrees), true).is_err());
        assert!(authorize_trust_path(tmp.path(), Some(&home), Some(&worktrees), true).is_err());
        assert!(authorize_trust_path(&home, Some(&home), Some(&worktrees), true).is_err());
        assert!(authorize_trust_path(&worktrees, Some(&home), Some(&worktrees), true).is_err());
        assert!(authorize_trust_path(
            &home.join(".nession/worktrees"),
            Some(&home),
            Some(&worktrees),
            true
        )
        .is_err());
        assert!(authorize_trust_path(&wt, Some(&home), Some(&worktrees), true).is_ok());
        assert!(
            authorize_trust_path(Path::new("relative/path"), Some(&home), None, false).is_err()
        );
        assert!(authorize_trust_path(Path::new("/tmp/../etc"), Some(&home), None, false).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn atomic_write_creates_0600_and_preserves_existing_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("settings.json");

        with_advisory_flock(&file, || atomic_write_file(&file, b"{}\n", None)).unwrap();
        let mode = fs::metadata(&file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);

        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
        let perms = fs::metadata(&file).unwrap().permissions();
        with_advisory_flock(&file, || {
            atomic_write_file(&file, b"{\"a\":1}\n", Some(perms))
        })
        .unwrap();
        let mode_after = fs::metadata(&file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode_after, 0o644);
    }
}
