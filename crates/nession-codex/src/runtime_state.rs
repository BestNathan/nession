//! Durable Unix-socket storage and ownership metadata for managed Codex App Server
//! runtimes (#5692).
//!
//! Sockets live under `$NESSION_HOME/agent/runtimes/codex/` (`0700` dir, `0600`
//! socket) with compact deterministic stems (`r-<16hex>`) so macOS `sun_path`
//! stays safely under 104 bytes. Persisting `{session_instance_id, socket_path,
//! pid, process_start, thread_id}` lets a restarted Agent verify OS and tmux
//! ownership and reattach to surviving App Servers instead of dropping them to
//! uncontrollable `observation_only`.

use std::{
    io::{Read, Write},
    os::unix::ffi::OsStrExt,
    os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

use nession_coding_agent::{HistoryScope, SessionRef};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::provider::Window;

pub const SCHEMA_VERSION: u32 = 1;
const MAX_RECORD_BYTES: u64 = 32 * 1024;
const MAX_SOCKET_PATH_BYTES: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodexRuntimeRecord {
    pub schema_version: u32,
    pub session: SessionRef,
    pub session_instance_id: String,
    pub native_session_id: String,
    pub anchor: Window,
    pub cwd: String,
    pub binary: PathBuf,
    pub scope: HistoryScope,
    pub socket_path: PathBuf,
    pub server: Window,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tui: Option<Window>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    pub claimed: bool,
    pub recorded_at_ms: i64,
}

fn euid() -> u32 {
    // SAFETY: geteuid reads the current process effective UID.
    unsafe { libc::geteuid() }
}

/// Compact deterministic filename stem (`r-<16hex>`) derived from the Session
/// name and incarnation, keeping Unix socket paths well below macOS `sun_path`.
pub fn runtime_stem(session_name: &str, session_instance_id: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(session_name.as_bytes());
    hasher.update(b"\0");
    hasher.update(session_instance_id.as_bytes());
    let digest = hasher.finalize();
    let mut stem = String::with_capacity(18);
    stem.push_str("r-");
    for byte in digest.iter().take(8) {
        use std::fmt::Write as _;
        let _ = write!(stem, "{byte:02x}");
    }
    stem
}

pub fn ensure_runtime_dir(dir: &Path) -> std::io::Result<PathBuf> {
    match std::fs::symlink_metadata(dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "codex runtime directory is not a real directory",
                ));
            }
            if meta.uid() != euid() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "codex runtime directory is not owned by the current user",
                ));
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            std::fs::create_dir_all(dir)?;
        }
        Err(err) => return Err(err),
    }
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    let meta = std::fs::symlink_metadata(dir)?;
    if meta.file_type().is_symlink()
        || !meta.is_dir()
        || meta.uid() != euid()
        || (meta.mode() & 0o077 != 0)
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "codex runtime directory failed 0700 ownership check",
        ));
    }
    std::fs::canonicalize(dir)
}

pub fn socket_path_in(
    dir: &Path,
    session_name: &str,
    session_instance_id: &str,
) -> std::io::Result<PathBuf> {
    let canonical = ensure_runtime_dir(dir)?;
    let path = canonical.join(format!(
        "{}.sock",
        runtime_stem(session_name, session_instance_id)
    ));
    if path.as_os_str().as_bytes().len() > MAX_SOCKET_PATH_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!(
                "codex socket path exceeds {MAX_SOCKET_PATH_BYTES} bytes: {}",
                path.display()
            ),
        ));
    }
    Ok(path)
}

pub fn record_path_in(dir: &Path, session_name: &str, session_instance_id: &str) -> PathBuf {
    dir.join(format!(
        "{}.json",
        runtime_stem(session_name, session_instance_id)
    ))
}

fn is_contained_in(canonical_dir: &Path, candidate: &Path) -> bool {
    candidate.parent() == Some(canonical_dir)
}

/// Atomically persist `record` with owner-only `0600` permissions inside `dir`.
pub fn write_record(dir: &Path, record: &CodexRuntimeRecord) -> std::io::Result<PathBuf> {
    let canonical = ensure_runtime_dir(dir)?;
    if !is_contained_in(&canonical, &record.socket_path) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "codex socket path escapes runtime directory",
        ));
    }
    let path = record_path_in(
        &canonical,
        &record.session.session,
        &record.session_instance_id,
    );
    let encoded = serde_json::to_vec(record)
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
    if encoded.len() as u64 > MAX_RECORD_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "codex runtime record exceeds size limit",
        ));
    }

    let mut tmp = tempfile::NamedTempFile::new_in(&canonical)?;
    tmp.as_file()
        .set_permissions(std::fs::Permissions::from_mode(0o600))?;
    tmp.write_all(&encoded)?;
    tmp.as_file().sync_all()?;
    tmp.persist(&path).map_err(|err| err.error)?;
    Ok(path)
}

fn read_record_file(canonical_dir: &Path, path: &Path) -> Option<CodexRuntimeRecord> {
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file()
        || meta.len() > MAX_RECORD_BYTES
        || meta.uid() != euid()
        || (meta.mode() & 0o077 != 0)
    {
        return None;
    }
    let mut bytes = Vec::new();
    std::io::Read::by_ref(&mut file)
        .take(MAX_RECORD_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_RECORD_BYTES {
        return None;
    }
    let record: CodexRuntimeRecord = serde_json::from_slice(&bytes).ok()?;
    if record.schema_version != SCHEMA_VERSION {
        return None;
    }
    let expected_sock = canonical_dir.join(format!(
        "{}.sock",
        runtime_stem(&record.session.session, &record.session_instance_id)
    ));
    if record.socket_path != expected_sock || !is_contained_in(canonical_dir, &record.socket_path) {
        return None;
    }
    Some(record)
}

/// Read and strictly validate one persisted Codex runtime record.
pub fn read_record(
    dir: &Path,
    session: &SessionRef,
    session_instance_id: &str,
) -> Option<CodexRuntimeRecord> {
    let canonical = ensure_runtime_dir(dir).ok()?;
    let path = record_path_in(&canonical, &session.session, session_instance_id);
    let record = read_record_file(&canonical, &path)?;
    if record.session != *session || record.session_instance_id != session_instance_id {
        return None;
    }
    Some(record)
}

/// Resolve a direct Unix socket or a Codex-style single-hop symlink inside
/// `canonical_dir` pointing to an owned Unix socket inside an owned `0700` dir.
///
/// Real `codex app-server --listen unix://<path>` places the actual `0600`
/// socket inside its private `0700` daemon directory and symlinks `<path>` to
/// it. Rejects foreign UIDs, multi-hop symlinks, symlinks to non-sockets, and
/// symlinks into permissive or symlinked directories.
fn resolve_owned_socket(canonical_dir: &Path, socket_path: &Path) -> std::io::Result<PathBuf> {
    if !is_contained_in(canonical_dir, socket_path) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "codex socket escapes runtime directory",
        ));
    }
    let lmeta = std::fs::symlink_metadata(socket_path)?;
    if lmeta.uid() != euid() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "codex socket entry is not owned by the current user",
        ));
    }
    if lmeta.file_type().is_socket() {
        return Ok(socket_path.to_path_buf());
    }
    if !lmeta.file_type().is_symlink() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "codex socket path is neither a Unix socket nor a single-hop symlink",
        ));
    }
    let target = std::fs::read_link(socket_path)?;
    if !target.is_absolute() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "codex socket symlink target must be absolute",
        ));
    }
    let tmeta = std::fs::symlink_metadata(&target)?;
    if tmeta.file_type().is_symlink() || !tmeta.file_type().is_socket() || tmeta.uid() != euid() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "codex socket symlink target is not a direct user-owned Unix socket",
        ));
    }
    let parent = target.parent().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "codex socket symlink target has no parent directory",
        )
    })?;
    let pmeta = std::fs::symlink_metadata(parent)?;
    if pmeta.file_type().is_symlink()
        || !pmeta.is_dir()
        || pmeta.uid() != euid()
        || (pmeta.mode() & 0o077 != 0)
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "codex socket symlink target directory is not an owned 0700 directory",
        ));
    }
    Ok(target)
}

/// Tighten an existing Codex App Server Unix socket (or its verified single-hop
/// Codex daemon socket target) strictly to `0600`.
pub fn tighten_socket_permissions(dir: &Path, socket_path: &Path) -> std::io::Result<()> {
    let canonical = ensure_runtime_dir(dir)?;
    let target = resolve_owned_socket(&canonical, socket_path)?;
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600))
}

/// Verify that `socket_path` is a direct user-owned `0600` Unix socket inside
/// `dir`, or a user-owned single-hop symlink inside `dir` pointing to a real
/// user-owned `0600` Unix socket inside a user-owned `0700` directory.
pub fn verify_socket_file(dir: &Path, socket_path: &Path) -> bool {
    let Ok(canonical) = ensure_runtime_dir(dir) else {
        return false;
    };
    let Ok(target) = resolve_owned_socket(&canonical, socket_path) else {
        return false;
    };
    let Ok(meta) = std::fs::symlink_metadata(&target) else {
        return false;
    };
    !meta.file_type().is_symlink()
        && meta.file_type().is_socket()
        && meta.uid() == euid()
        && (meta.mode() & 0o077 == 0)
}

fn remove_if_expected_type(path: &Path, expect_socket: bool) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() || meta.uid() != euid() {
        return false;
    }
    let type_ok = if expect_socket {
        meta.file_type().is_socket()
    } else {
        meta.is_file()
    };
    if !type_ok {
        return false;
    }
    std::fs::remove_file(path).is_ok()
}

fn is_removable_socket_entry(canonical_dir: &Path, path: &Path) -> bool {
    let Ok(lmeta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if lmeta.uid() != euid() {
        return false;
    }
    if lmeta.file_type().is_socket() {
        return true;
    }
    if !lmeta.file_type().is_symlink() {
        return false;
    }
    let Ok(target) = std::fs::read_link(path) else {
        return false;
    };
    // Dangling symlink (target already removed) is safe to unlink; otherwise
    // require a verified owned socket inside an owned 0700 directory so we
    // never delete a symlink pointing at an unrelated file.
    if std::fs::symlink_metadata(&target).is_err() {
        return target.is_absolute();
    }
    resolve_owned_socket(canonical_dir, path).is_ok()
}

/// Safely remove one runtime's metadata file and Unix socket (or its symlink
/// entry inside `dir`; no-op if absent). Refuses foreign-owned entries and
/// symlinks to non-socket files.
pub fn delete_record_and_socket(dir: &Path, session_name: &str, session_instance_id: &str) {
    let Ok(canonical) = ensure_runtime_dir(dir) else {
        return;
    };
    let stem = runtime_stem(session_name, session_instance_id);
    remove_if_expected_type(&canonical.join(format!("{stem}.json")), false);
    let sock = canonical.join(format!("{stem}.sock"));
    if is_removable_socket_entry(&canonical, &sock) {
        let _ = std::fs::remove_file(&sock);
    }
}

/// List all valid persisted runtime records inside `dir`.
pub fn list_records_in(dir: &Path) -> Vec<CodexRuntimeRecord> {
    let Ok(canonical) = ensure_runtime_dir(dir) else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(&canonical) else {
        return Vec::new();
    };
    let mut records = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        if let Some(record) = read_record_file(&canonical, &path) {
            records.push(record);
        }
    }
    records
}

/// Remove orphan `.sock` files inside `dir` that have no matching `.json` record
/// and are not actively listening. Never removes live sockets or symlinks to
/// non-socket files or permissive directories.
pub fn cleanup_orphan_sockets_in(dir: &Path) -> usize {
    let Ok(canonical) = ensure_runtime_dir(dir) else {
        return 0;
    };
    let Ok(entries) = std::fs::read_dir(&canonical) else {
        return 0;
    };
    let mut removed = 0usize;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("sock") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if canonical.join(format!("{stem}.json")).exists() {
            continue;
        }
        if !is_removable_socket_entry(&canonical, &path) {
            continue;
        }
        // Skip sockets that still accept a synchronous Unix connect.
        if std::os::unix::net::UnixStream::connect(&path).is_ok() {
            continue;
        }
        if std::fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_record(dir: &Path, session: &str, instance: &str) -> CodexRuntimeRecord {
        let socket_path = socket_path_in(dir, session, instance).expect("socket path");
        CodexRuntimeRecord {
            schema_version: SCHEMA_VERSION,
            session: SessionRef {
                agent_id: "agent-1".into(),
                session: session.into(),
            },
            session_instance_id: instance.into(),
            native_session_id: "$1".into(),
            anchor: Window {
                id: "@0".into(),
                pane: "%0".into(),
                pid: 100,
                start: (1, 1),
            },
            cwd: "/tmp".into(),
            binary: PathBuf::from("/usr/bin/codex"),
            scope: HistoryScope {
                agent_id: "agent-1".into(),
                provider_id: "codex".into(),
                storage_scope_id: "scope-1".into(),
            },
            socket_path,
            server: Window {
                id: "@1".into(),
                pane: "%1".into(),
                pid: 200,
                start: (2, 2),
            },
            tui: Some(Window {
                id: "@2".into(),
                pane: "%2".into(),
                pid: 300,
                start: (3, 3),
            }),
            thread_id: Some("thread-abc".into()),
            claimed: true,
            recorded_at_ms: 42,
        }
    }

    #[test]
    fn round_trips_record_enforces_0700_0600_and_compact_socket_path() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dir = tmp.path().join("codex-runtimes");
        let rec = sample_record(
            &dir,
            "very-long-session-name-for-path-budget-check",
            "inst-1",
        );
        assert!(rec.socket_path.as_os_str().as_bytes().len() <= MAX_SOCKET_PATH_BYTES);

        let path = write_record(&dir, &rec).expect("write record");
        let dir_meta = std::fs::symlink_metadata(&dir).expect("dir meta");
        let file_meta = std::fs::symlink_metadata(&path).expect("file meta");
        assert_eq!(dir_meta.mode() & 0o777, 0o700);
        assert_eq!(file_meta.mode() & 0o777, 0o600);

        assert_eq!(read_record(&dir, &rec.session, "inst-1"), Some(rec.clone()));
        assert_eq!(read_record(&dir, &rec.session, "inst-other"), None);
        assert_eq!(list_records_in(&dir), vec![rec.clone()]);

        // Bind a real socket, tighten permissions, and verify.
        let listener = std::os::unix::net::UnixListener::bind(&rec.socket_path).expect("bind sock");
        std::fs::set_permissions(&rec.socket_path, std::fs::Permissions::from_mode(0o644))
            .expect("chmod sock");
        assert!(!verify_socket_file(&dir, &rec.socket_path));
        tighten_socket_permissions(&dir, &rec.socket_path).expect("tighten sock");
        assert!(verify_socket_file(&dir, &rec.socket_path));
        drop(listener);

        // Delete removes both metadata and dead socket.
        delete_record_and_socket(&dir, &rec.session.session, &rec.session_instance_id);
        assert!(!path.exists());
        assert!(!rec.socket_path.exists());
    }

    #[test]
    fn rejects_permissive_modes_symlinks_and_cleans_only_dead_orphan_sockets() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dir = tmp.path().join("codex-runtimes");
        let rec = sample_record(&dir, "sec", "inst-1");
        let path = write_record(&dir, &rec).expect("write record");

        // Permissive file rejected.
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).expect("chmod");
        assert_eq!(read_record(&dir, &rec.session, "inst-1"), None);

        // Symlink record rejected.
        let target = tmp.path().join("outside.json");
        std::fs::rename(&path, &target).expect("rename");
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).expect("chmod");
        std::os::unix::fs::symlink(&target, &path).expect("symlink");
        assert_eq!(read_record(&dir, &rec.session, "inst-1"), None);

        // Dead orphan socket is removed; live orphan socket is preserved; live symlinked sock is preserved.
        let canonical = ensure_runtime_dir(&dir).expect("canonical");
        let dead_sock = canonical.join("r-000000000000dead.sock");
        let dead_listener = std::os::unix::net::UnixListener::bind(&dead_sock).expect("bind dead");
        drop(dead_listener);

        let live_sock = canonical.join("r-000000000000beef.sock");
        let _live_listener = std::os::unix::net::UnixListener::bind(&live_sock).expect("bind live");

        let link_sock = canonical.join("r-000000000000cafe.sock");
        std::os::unix::fs::symlink(&live_sock, &link_sock).expect("symlink sock");

        // Codex-style single-hop symlink into an owned 0700 daemon dir with 0600 socket is valid.
        let daemon_dir = tmp.path().join("codex-daemon");
        std::fs::create_dir_all(&daemon_dir).expect("mkdir daemon");
        std::fs::set_permissions(&daemon_dir, std::fs::Permissions::from_mode(0o700))
            .expect("chmod daemon");
        let daemon_sock = daemon_dir.join("daemon.sock");
        let daemon_listener =
            std::os::unix::net::UnixListener::bind(&daemon_sock).expect("bind daemon");
        std::fs::set_permissions(&daemon_sock, std::fs::Permissions::from_mode(0o644))
            .expect("chmod daemon sock");
        let codex_link = canonical.join("r-000000000000c0de.sock");
        std::os::unix::fs::symlink(&daemon_sock, &codex_link).expect("symlink codex");
        assert!(!verify_socket_file(&dir, &codex_link));
        tighten_socket_permissions(&dir, &codex_link).expect("tighten codex link target");
        assert!(verify_socket_file(&dir, &codex_link));
        drop(daemon_listener);

        // Symlink to a non-socket file is rejected and never removed.
        let non_sock_link = canonical.join("r-000000000000bad1.sock");
        std::os::unix::fs::symlink(&target, &non_sock_link).expect("symlink non-socket");
        assert!(!verify_socket_file(&dir, &non_sock_link));

        // Symlink into a permissive 0755 dir is rejected and never removed.
        let open_dir = tmp.path().join("open-dir");
        std::fs::create_dir_all(&open_dir).expect("mkdir open");
        std::fs::set_permissions(&open_dir, std::fs::Permissions::from_mode(0o755))
            .expect("chmod open");
        let open_sock = open_dir.join("open.sock");
        let _open_listener = std::os::unix::net::UnixListener::bind(&open_sock).expect("bind open");
        std::fs::set_permissions(&open_sock, std::fs::Permissions::from_mode(0o600))
            .expect("chmod open sock");
        let open_link = canonical.join("r-000000000000bad2.sock");
        std::os::unix::fs::symlink(&open_sock, &open_link).expect("symlink open");
        assert!(!verify_socket_file(&dir, &open_link));

        // Removes dead_sock and dead codex_link; preserves live_sock, live link_sock, and bad symlinks.
        assert_eq!(cleanup_orphan_sockets_in(&dir), 2);
        assert!(!dead_sock.exists());
        assert!(!codex_link.exists());
        assert!(live_sock.exists());
        assert!(link_sock.exists());
        assert!(std::fs::symlink_metadata(&non_sock_link).is_ok());
        assert!(std::fs::symlink_metadata(&open_link).is_ok());
    }
}
