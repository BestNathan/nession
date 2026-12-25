//! Durable restart metadata for Nession-managed Claude Code `stream-json`
//! runtimes (#5693).
//!
//! Because `claude -p --input-format stream-json --output-format stream-json`
//! is bound to the Agent's stdio pipes, it cannot outlive an Agent restart.
//! Persisting this minimal non-secret record lets a restarted Agent report
//! honest `orphaned_on_restart` / `resume_after_restart` status so callers can
//! cleanly invoke `enter(resume)` instead of seeing `Absent` and silently
//! losing conversation continuity.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use nession_coding_agent::{ConversationRef, SessionRef};
use serde::{Deserialize, Serialize};

const MAX_RECORD_BYTES: u64 = 16 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClaudeManagedRestartRecord {
    pub session: SessionRef,
    pub session_instance_id: String,
    pub runtime_instance_id: String,
    pub conversation_ref: ConversationRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_known_turn_ref: Option<String>,
    pub recorded_at_ms: u64,
}

fn sanitize_segment(raw: &str) -> String {
    let sanitized: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(96)
        .collect();
    if sanitized.is_empty() {
        "unknown".to_string()
    } else {
        sanitized
    }
}

pub fn record_path(dir: &Path, session: &SessionRef, instance_id: &str) -> PathBuf {
    let agent = sanitize_segment(&session.agent_id);
    let sess = sanitize_segment(&session.session);
    let inst = sanitize_segment(instance_id);
    dir.join(format!("{agent}.{sess}.{inst}.json"))
}

/// Atomically persist `record` with owner-only `0600` permissions.
pub fn write_record(dir: &Path, record: &ClaudeManagedRestartRecord) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    let path = record_path(dir, &record.session, &record.session_instance_id);
    let encoded = serde_json::to_vec(record)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    if encoded.len() as u64 > MAX_RECORD_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "restart record exceeds size limit",
        ));
    }

    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tmp.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    tmp.write_all(&encoded)?;
    tmp.as_file().sync_all()?;
    tmp.persist(&path).map_err(|e| e.error)?;
    Ok(path)
}

/// Read and validate one durable restart record. Fails closed (`None`) on
/// missing files, symlinks, foreign owner UID, permissive modes, oversized
/// payloads, or mismatched Session / instance identity.
pub fn read_record(
    dir: &Path,
    session: &SessionRef,
    instance_id: &str,
) -> Option<ClaudeManagedRestartRecord> {
    let path = record_path(dir, session, instance_id);
    #[cfg(unix)]
    let mut file = {
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
        let file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&path)
            .ok()?;
        let meta = file.metadata().ok()?;
        // SAFETY: geteuid reads the current process effective UID.
        let euid = unsafe { libc::geteuid() };
        if !meta.is_file()
            || meta.len() > MAX_RECORD_BYTES
            || meta.uid() != euid
            || (meta.mode() & 0o077 != 0)
        {
            return None;
        }
        file
    };

    #[cfg(not(unix))]
    let mut file = {
        let file = std::fs::OpenOptions::new().read(true).open(&path).ok()?;
        let meta = file.metadata().ok()?;
        if !meta.is_file() || meta.len() > MAX_RECORD_BYTES {
            return None;
        }
        file
    };

    let mut bytes = Vec::new();
    std::io::Read::by_ref(&mut file)
        .take(MAX_RECORD_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_RECORD_BYTES {
        return None;
    }

    let record: ClaudeManagedRestartRecord = serde_json::from_slice(&bytes).ok()?;
    if record.session != *session || record.session_instance_id != instance_id {
        return None;
    }
    Some(record)
}

/// Remove the durable restart record for one Session incarnation (no-op if absent).
pub fn delete_record(dir: &Path, session: &SessionRef, instance_id: &str) {
    let path = record_path(dir, session, instance_id);
    let _ = std::fs::remove_file(path);
}

/// Remove stale restart records belonging to older incarnations of `session`.
pub fn prune_stale_for_session(dir: &Path, session: &SessionRef, current_instance_id: &str) {
    let prefix = format!(
        "{}.{}.",
        sanitize_segment(&session.agent_id),
        sanitize_segment(&session.session)
    );
    let current = record_path(dir, session, current_instance_id);
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path == current {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with(&prefix) && name.ends_with(".json") {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nession_coding_agent::HistoryScope;

    fn sample_record(instance_id: &str) -> ClaudeManagedRestartRecord {
        ClaudeManagedRestartRecord {
            session: SessionRef {
                agent_id: "agent-1".into(),
                session: "claude-work".into(),
            },
            session_instance_id: instance_id.into(),
            runtime_instance_id: "rt-abc".into(),
            conversation_ref: ConversationRef {
                scope: HistoryScope {
                    agent_id: "agent-1".into(),
                    provider_id: "claude".into(),
                    storage_scope_id: "scope-1".into(),
                },
                provider_conversation_id: "11111111-2222-3333-4444-555555555555".into(),
            },
            last_known_turn_ref: Some("turn-7".into()),
            recorded_at_ms: 1234,
        }
    }

    #[test]
    fn round_trips_record_enforces_instance_fence_and_prunes_stale() {
        let dir = tempfile::tempdir().expect("tempdir");
        let old = sample_record("inst-old");
        let new = sample_record("inst-new");
        let old_path = write_record(dir.path(), &old).expect("write old");
        let _new_path = write_record(dir.path(), &new).expect("write new");

        assert_eq!(read_record(dir.path(), &new.session, "inst-new"), Some(new));
        assert_eq!(read_record(dir.path(), &old.session, "inst-missing"), None);

        prune_stale_for_session(dir.path(), &old.session, "inst-new");
        assert!(!old_path.exists());
        assert!(read_record(dir.path(), &old.session, "inst-new").is_some());

        delete_record(dir.path(), &old.session, "inst-new");
        assert_eq!(read_record(dir.path(), &old.session, "inst-new"), None);
    }

    #[cfg(unix)]
    #[test]
    fn rejects_permissive_modes_and_symlinks() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().expect("tempdir");
        let rec = sample_record("inst-sec");
        let path = write_record(dir.path(), &rec).expect("write");

        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).expect("chmod");
        assert_eq!(read_record(dir.path(), &rec.session, "inst-sec"), None);

        let target = dir.path().join("target.json");
        std::fs::rename(&path, &target).expect("rename");
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).expect("chmod");
        std::os::unix::fs::symlink(&target, &path).expect("symlink");
        assert_eq!(read_record(dir.path(), &rec.session, "inst-sec"), None);
    }
}
