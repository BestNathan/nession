//! Atomic filesystem, locking, path-safety, revision, and preview-token helpers (`#3251`).
//!
//! Shared low-level utilities used independently by `crate::skills` and
//! `crate::mcp_config`. No domain semantics live here.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;
use uuid::Uuid;

/// Maximum resource identifier length (Skills & MCP server names).
pub const MAX_RESOURCE_NAME_CHARS: usize = 80;
/// Maximum symlink hops traversed during cycle detection.
pub const MAX_SYMLINK_DEPTH: usize = 32;
/// Default preview token lifetime.
pub const PREVIEW_TOKEN_TTL: Duration = Duration::from_secs(5 * 60);
/// Maximum cached preview tokens per domain manager.
pub const MAX_PREVIEW_TOKENS: usize = 256;
/// Maximum cached idempotency receipts per domain manager.
pub const MAX_IDEMPOTENCY_ENTRIES: usize = 512;

/// Validate a resource name (`^[a-zA-Z0-9][a-zA-Z0-9._-]{0,79}$`), rejecting
/// `.`, `..`, path separators, and NUL bytes.
pub fn validate_resource_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > MAX_RESOURCE_NAME_CHARS {
        return Err(format!(
            "Name must be between 1 and {MAX_RESOURCE_NAME_CHARS} ASCII characters"
        ));
    }
    if name == "."
        || name == ".."
        || name.contains('/')
        || name.contains('\\')
        || name.contains('\0')
    {
        return Err("Name contains forbidden path characters".to_string());
    }
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return Err("Name is empty".to_string());
    };
    if !first.is_ascii_alphanumeric() {
        return Err("Name must start with an ASCII letter or digit".to_string());
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')) {
        return Err("Name may contain only ASCII letters, digits, '.', '_', or '-'".to_string());
    }
    Ok(())
}

/// Validate a relative path inside a root directory.
/// Rejects empty paths, leading/trailing escapes, absolute paths, `..`, and NUL.
pub fn validate_relative_path(raw: &str) -> Result<PathBuf, String> {
    if raw.is_empty() {
        return Err("Relative path must not be empty".to_string());
    }
    if raw.contains('\0') || raw.contains('\\') {
        return Err("Relative path contains forbidden characters".to_string());
    }
    let path = Path::new(raw);
    if path.is_absolute() {
        return Err("Absolute paths are not allowed".to_string());
    }
    let mut clean = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(seg) => clean.push(seg),
            Component::CurDir => {}
            Component::ParentDir => {
                return Err("Path traversal ('..') is not allowed".to_string());
            }
            Component::Prefix(_) | Component::RootDir => {
                return Err("Absolute paths are not allowed".to_string());
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err("Relative path resolves to root directory".to_string());
    }
    Ok(clean)
}

/// Verify that `candidate` (already canonicalized) resides inside
/// `canonical_root`.
pub fn ensure_within_root(canonical_root: &Path, candidate: &Path) -> Result<(), String> {
    if candidate.starts_with(canonical_root) {
        Ok(())
    } else {
        Err(format!(
            "Path escapes authorized root {}",
            canonical_root.display()
        ))
    }
}

/// Detect symlink cycles starting at `path` by tracking visited `(dev, ino)`
/// pairs and bounding traversal depth. Returns `Ok(Some(canonical))` for a
/// resolvable non-cyclic path, `Ok(None)` if target does not exist, or `Err`
/// on cycle / depth overflow.
pub fn check_no_symlink_cycle(path: &Path) -> Result<Option<PathBuf>, String> {
    let mut current = path.to_path_buf();
    let mut visited: BTreeSet<(u64, u64)> = BTreeSet::new();

    for _ in 0..MAX_SYMLINK_DEPTH {
        let meta = match fs::symlink_metadata(&current) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => {
                return Err(format!(
                    "Failed to inspect path {}: {err}",
                    current.display()
                ));
            }
        };

        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let key = (meta.dev(), meta.ino());
            if !visited.insert(key) {
                return Err(format!("Symlink cycle detected at {}", current.display()));
            }
        }

        if !meta.file_type().is_symlink() {
            let canonical = fs::canonicalize(&current)
                .map_err(|err| format!("Failed to canonicalize {}: {err}", current.display()))?;
            return Ok(Some(canonical));
        }

        let target = fs::read_link(&current)
            .map_err(|err| format!("Failed to read symlink {}: {err}", current.display()))?;
        current = if target.is_absolute() {
            target
        } else {
            current.parent().map(|p| p.join(&target)).unwrap_or(target)
        };
    }

    Err(format!(
        "Symlink depth exceeded {MAX_SYMLINK_DEPTH} hops at {}",
        path.display()
    ))
}

/// Compute lowercase hex SHA-256 of raw bytes.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// Sync a directory fd best-effort after atomic rename.
pub fn sync_dir(dir: &Path) {
    if let Ok(handle) = File::open(dir) {
        let _ = handle.sync_all();
    }
}

/// Ensure a directory exists, creating parents as needed.
pub fn ensure_dir(dir: &Path, mode: Option<u32>) -> Result<(), String> {
    if !dir.exists() {
        fs::create_dir_all(dir)
            .map_err(|err| format!("Failed to create directory {}: {err}", dir.display()))?;
    }
    #[cfg(unix)]
    if let Some(m) = mode {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = fs::symlink_metadata(dir) {
            if !meta.file_type().is_symlink() {
                let mut perms = meta.permissions();
                perms.set_mode(m);
                let _ = fs::set_permissions(dir, perms);
            }
        }
    }
    Ok(())
}

/// Atomically write bytes to `path` using a same-directory temp file, fsync,
/// rename, and parent dir sync.
pub fn write_file_atomic(path: &Path, bytes: &[u8], mode: Option<u32>) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("Path {} has no parent directory", path.display()))?;
    ensure_dir(parent, None)?;
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            return Err(format!(
                "Refusing to overwrite symlink {} with atomic file write",
                path.display()
            ));
        }
    }
    let mut tmp = NamedTempFile::new_in(parent)
        .map_err(|err| format!("Failed to create temp file in {}: {err}", parent.display()))?;
    #[cfg(unix)]
    if let Some(m) = mode {
        use std::os::unix::fs::PermissionsExt;
        let perms = fs::Permissions::from_mode(m);
        tmp.as_file()
            .set_permissions(perms)
            .map_err(|err| format!("Failed to set temp file permissions: {err}"))?;
    }
    tmp.write_all(bytes)
        .map_err(|err| format!("Failed to write temp file: {err}"))?;
    tmp.as_file()
        .sync_all()
        .map_err(|err| format!("Failed to fsync temp file: {err}"))?;
    tmp.persist(path).map_err(|err| {
        format!(
            "Failed to atomically replace {}: {}",
            path.display(),
            err.error
        )
    })?;
    sync_dir(parent);
    Ok(())
}

/// Atomically replace directory `target` with `staged_dir` (same parent
/// filesystem). If renaming `staged_dir` into place fails, any existing
/// `target` moved to backup is restored.
pub fn replace_dir_atomic(target: &Path, staged_dir: &Path) -> Result<(), String> {
    let parent = target
        .parent()
        .ok_or_else(|| format!("Target {} has no parent directory", target.display()))?;
    ensure_dir(parent, None)?;

    let target_exists = fs::symlink_metadata(target).is_ok();
    let backup = if target_exists {
        let name = format!(
            ".nession-backup-{}-{}",
            target
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "dir".to_string()),
            Uuid::new_v4()
        );
        let backup_path = parent.join(name);
        fs::rename(target, &backup_path).map_err(|err| {
            format!(
                "Failed to move existing {} to backup: {err}",
                target.display()
            )
        })?;
        Some(backup_path)
    } else {
        None
    };

    if let Err(err) = fs::rename(staged_dir, target) {
        if let Some(backup_path) = backup {
            let _ = fs::rename(&backup_path, target);
        }
        return Err(format!(
            "Failed to swap staged directory into {}: {err}",
            target.display()
        ));
    }

    if let Some(backup_path) = backup {
        let _ = if fs::symlink_metadata(&backup_path)
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false)
        {
            fs::remove_file(&backup_path)
        } else {
            fs::remove_dir_all(&backup_path)
        };
    }
    sync_dir(parent);
    Ok(())
}

/// Blocking exclusive advisory file lock (`flock`) with explicit `LOCK_UN` on
/// drop so inherited open file descriptions cannot leave locks pinned.
pub struct AdvisoryFileLock {
    file: File,
}

impl AdvisoryFileLock {
    pub fn acquire(lock_path: &Path) -> Result<Self, String> {
        if let Some(parent) = lock_path.parent() {
            ensure_dir(parent, Some(0o700))?;
        }
        let mut opts = OpenOptions::new();
        opts.read(true).write(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let file = opts
            .open(lock_path)
            .map_err(|err| format!("Failed to open lock file {}: {err}", lock_path.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) };
            if rc != 0 {
                let err = std::io::Error::last_os_error();
                return Err(format!(
                    "Failed to acquire flock {}: {err}",
                    lock_path.display()
                ));
            }
        }
        Ok(Self { file })
    }
}

impl Drop for AdvisoryFileLock {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            unsafe {
                libc::flock(self.file.as_raw_fd(), libc::LOCK_UN);
            }
        }
    }
}

/// Deterministic summary of a directory tree (bounded by file count and bytes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectoryDigest {
    pub revision: String,
    pub file_count: u32,
    pub total_bytes: u64,
}

/// Compute a deterministic SHA-256 revision over all regular files inside `dir`.
/// Rejects symlinks escaping `dir` or symlink cycles.
pub fn compute_directory_digest(
    dir: &Path,
    max_files: usize,
    max_bytes: u64,
) -> Result<DirectoryDigest, String> {
    let canonical_root = check_no_symlink_cycle(dir)?
        .ok_or_else(|| format!("Directory does not exist: {}", dir.display()))?;
    if !canonical_root.is_dir() {
        return Err(format!("Path is not a directory: {}", dir.display()));
    }
    let mut file_hashes: BTreeMap<String, String> = BTreeMap::new();
    let mut total_bytes: u64 = 0;
    walk_digest(
        &canonical_root,
        &canonical_root,
        max_files,
        max_bytes,
        &mut total_bytes,
        &mut file_hashes,
    )?;
    let mut hasher = Sha256::new();
    for (rel, hash) in &file_hashes {
        hasher.update(rel.as_bytes());
        hasher.update(b"\0");
        hasher.update(hash.as_bytes());
        hasher.update(b"\n");
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    let file_count = u32::try_from(file_hashes.len()).unwrap_or(u32::MAX);
    Ok(DirectoryDigest {
        revision: hex,
        file_count,
        total_bytes,
    })
}

fn walk_digest(
    canonical_root: &Path,
    current: &Path,
    max_files: usize,
    max_bytes: u64,
    total_bytes: &mut u64,
    out: &mut BTreeMap<String, String>,
) -> Result<(), String> {
    let mut entries: Vec<_> = fs::read_dir(current)
        .map_err(|err| format!("Failed to read directory {}: {err}", current.display()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|err| format!("Failed to read entry in {}: {err}", current.display()))?;
    entries.sort_by_key(fs::DirEntry::path);

    for entry in entries {
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)
            .map_err(|err| format!("Failed to stat {}: {err}", path.display()))?;
        let rel = path
            .strip_prefix(canonical_root)
            .map_err(|_| format!("Path escaped root: {}", path.display()))?
            .to_string_lossy()
            .replace(std::path::MAIN_SEPARATOR, "/");
        if meta.file_type().is_symlink() {
            let resolved = check_no_symlink_cycle(&path)?
                .ok_or_else(|| format!("Broken internal symlink: {rel}"))?;
            ensure_within_root(canonical_root, &resolved)?;
            let target_str = fs::read_link(&path)
                .map_err(|err| format!("Failed to read symlink {rel}: {err}"))?
                .to_string_lossy()
                .into_owned();
            out.insert(
                rel,
                format!("symlink:{}", sha256_hex(target_str.as_bytes())),
            );
            continue;
        }
        if meta.is_dir() {
            walk_digest(
                canonical_root,
                &path,
                max_files,
                max_bytes,
                total_bytes,
                out,
            )?;
        } else if meta.is_file() {
            if out.len() >= max_files {
                return Err(format!("Directory exceeds max file count ({max_files})"));
            }
            let len = meta.len();
            *total_bytes = total_bytes.saturating_add(len);
            if *total_bytes > max_bytes {
                return Err(format!(
                    "Directory exceeds max total size ({max_bytes} bytes)"
                ));
            }
            let bytes =
                fs::read(&path).map_err(|err| format!("Failed to read file {rel}: {err}"))?;
            out.insert(rel, sha256_hex(&bytes));
        }
    }
    Ok(())
}

/// Recursively copy a directory tree with strict traversal/symlink/size guards.
pub fn copy_dir_bounded(
    source: &Path,
    dest: &Path,
    max_files: usize,
    max_bytes: u64,
) -> Result<(u32, u64), String> {
    let canonical_source = check_no_symlink_cycle(source)?
        .ok_or_else(|| format!("Source directory does not exist: {}", source.display()))?;
    if !canonical_source.is_dir() {
        return Err(format!("Source is not a directory: {}", source.display()));
    }
    ensure_dir(dest, None)?;
    let mut file_count: usize = 0;
    let mut total_bytes: u64 = 0;
    copy_dir_walk(
        &canonical_source,
        &canonical_source,
        dest,
        max_files,
        max_bytes,
        &mut file_count,
        &mut total_bytes,
    )?;
    Ok((u32::try_from(file_count).unwrap_or(u32::MAX), total_bytes))
}

fn copy_dir_walk(
    canonical_root: &Path,
    current_src: &Path,
    current_dst: &Path,
    max_files: usize,
    max_bytes: u64,
    file_count: &mut usize,
    total_bytes: &mut u64,
) -> Result<(), String> {
    let mut entries: Vec<_> = fs::read_dir(current_src)
        .map_err(|err| format!("Failed to read directory {}: {err}", current_src.display()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|err| format!("Failed to read entry in {}: {err}", current_src.display()))?;
    entries.sort_by_key(fs::DirEntry::path);

    for entry in entries {
        let src_path = entry.path();
        let file_name = entry.file_name();
        if file_name == ".git" {
            continue;
        }
        let dst_path = current_dst.join(&file_name);
        let meta = fs::symlink_metadata(&src_path)
            .map_err(|err| format!("Failed to stat {}: {err}", src_path.display()))?;
        if meta.file_type().is_symlink() {
            let resolved = check_no_symlink_cycle(&src_path)?
                .ok_or_else(|| format!("Broken symlink inside source: {}", src_path.display()))?;
            ensure_within_root(canonical_root, &resolved)?;
            return Err(format!(
                "Refusing to copy symlink entry inside Skill directory: {}",
                src_path.display()
            ));
        }
        if meta.is_dir() {
            ensure_dir(&dst_path, None)?;
            copy_dir_walk(
                canonical_root,
                &src_path,
                &dst_path,
                max_files,
                max_bytes,
                file_count,
                total_bytes,
            )?;
        } else if meta.is_file() {
            if *file_count >= max_files {
                return Err(format!("Source exceeds max file count ({max_files})"));
            }
            let len = meta.len();
            *total_bytes = total_bytes.saturating_add(len);
            if *total_bytes > max_bytes {
                return Err(format!("Source exceeds max total size ({max_bytes} bytes)"));
            }
            fs::copy(&src_path, &dst_path).map_err(|err| {
                format!(
                    "Failed to copy {} to {}: {err}",
                    src_path.display(),
                    dst_path.display()
                )
            })?;
            #[cfg(unix)]
            {
                let _ = fs::set_permissions(&dst_path, meta.permissions());
            }
            *file_count += 1;
        }
    }
    Ok(())
}

/// Preview-token lookup error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreviewTokenError {
    Invalid,
    Expired,
    ContextMismatch,
}

struct StoredPreview<T> {
    session_id: String,
    instance_id: String,
    context_key: String,
    created_at: Instant,
    payload: T,
}

/// Bounded, TTL-enforced, incarnation-scoped preview token store with
/// idempotency deduplication. Instantiated separately by `SkillManager` and
/// `McpManager` so tokens can never cross domains.
pub struct ScopedPreviewTokenStore<T, R> {
    ttl: Duration,
    inner: Mutex<PreviewStoreInner<T, R>>,
}

struct PreviewStoreInner<T, R> {
    tokens: HashMap<String, StoredPreview<T>>,
    idempotency: HashMap<String, (String, String, String, Instant, R)>,
}

impl<T: Clone, R: Clone> ScopedPreviewTokenStore<T, R> {
    pub fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            inner: Mutex::new(PreviewStoreInner {
                tokens: HashMap::new(),
                idempotency: HashMap::new(),
            }),
        }
    }

    pub fn issue(
        &self,
        session_id: &str,
        instance_id: &str,
        context_key: &str,
        payload: T,
    ) -> (String, String) {
        let token = format!("pt_{}", Uuid::new_v4().simple());
        let now = Instant::now();
        let expires_at: DateTime<Utc> = Utc::now()
            + chrono::Duration::from_std(self.ttl).unwrap_or_else(|_| chrono::Duration::minutes(5));
        if let Ok(mut guard) = self.inner.lock() {
            guard
                .tokens
                .retain(|_, v| now.duration_since(v.created_at) < self.ttl);
            if guard.tokens.len() >= MAX_PREVIEW_TOKENS {
                if let Some(oldest) = guard
                    .tokens
                    .iter()
                    .min_by_key(|(_, v)| v.created_at)
                    .map(|(k, _)| k.clone())
                {
                    guard.tokens.remove(&oldest);
                }
            }
            guard.tokens.insert(
                token.clone(),
                StoredPreview {
                    session_id: session_id.to_string(),
                    instance_id: instance_id.to_string(),
                    context_key: context_key.to_string(),
                    created_at: now,
                    payload,
                },
            );
        }
        (token, expires_at.to_rfc3339())
    }

    pub fn lookup_idempotency(
        &self,
        key: &str,
        session_id: &str,
        instance_id: &str,
        context_key: &str,
    ) -> Option<R> {
        let guard = self.inner.lock().ok()?;
        let (sid, iid, ck, created_at, receipt) = guard.idempotency.get(key)?;
        if Instant::now().duration_since(*created_at) >= self.ttl {
            return None;
        }
        if sid == session_id && iid == instance_id && ck == context_key {
            Some(receipt.clone())
        } else {
            None
        }
    }

    pub fn record_idempotency(
        &self,
        key: &str,
        session_id: &str,
        instance_id: &str,
        context_key: &str,
        receipt: R,
    ) {
        let now = Instant::now();
        if let Ok(mut guard) = self.inner.lock() {
            guard
                .idempotency
                .retain(|_, (_, _, _, ts, _)| now.duration_since(*ts) < self.ttl);
            if guard.idempotency.len() >= MAX_IDEMPOTENCY_ENTRIES {
                if let Some(oldest) = guard
                    .idempotency
                    .iter()
                    .min_by_key(|(_, (_, _, _, ts, _))| *ts)
                    .map(|(k, _)| k.clone())
                {
                    guard.idempotency.remove(&oldest);
                }
            }
            guard.idempotency.insert(
                key.to_string(),
                (
                    session_id.to_string(),
                    instance_id.to_string(),
                    context_key.to_string(),
                    now,
                    receipt,
                ),
            );
        }
    }

    pub fn validate_and_consume(
        &self,
        token: &str,
        session_id: &str,
        instance_id: &str,
        context_key: &str,
    ) -> Result<T, PreviewTokenError> {
        let mut guard = self.inner.lock().map_err(|_| PreviewTokenError::Invalid)?;
        let Some(entry) = guard.tokens.get(token) else {
            return Err(PreviewTokenError::Invalid);
        };
        if Instant::now().duration_since(entry.created_at) >= self.ttl {
            guard.tokens.remove(token);
            return Err(PreviewTokenError::Expired);
        }
        if entry.session_id != session_id
            || entry.instance_id != instance_id
            || entry.context_key != context_key
        {
            return Err(PreviewTokenError::ContextMismatch);
        }
        guard
            .tokens
            .remove(token)
            .map(|e| e.payload)
            .ok_or(PreviewTokenError::Invalid)
    }

    #[cfg(test)]
    pub fn expire_for_test(&self, token: &str) {
        if let Ok(mut guard) = self.inner.lock() {
            if let Some(entry) = guard.tokens.get_mut(token) {
                entry.created_at = Instant::now()
                    .checked_sub(self.ttl + Duration::from_secs(1))
                    .unwrap_or(entry.created_at);
            }
        }
    }
}
