//! Durable restart metadata for Nession-managed AGY runtimes (#5691, #5754).
//!
//! Persists minimal non-secret ownership metadata for both `native_acp`
//! (stdio-bound, reports `orphaned_on_restart` until `enter(resume)`) and
//! `managed_pty` (surviving tmux window/pane reattached only when exact
//! marker, PID/start identity, and authorized storage scope still match).

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use nession_coding_agent::{ConversationRef, HistoryScope, SessionRef};
use serde::{Deserialize, Serialize};

const MAX_RECORD_BYTES: u64 = 16 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgyManagedTransport {
    #[default]
    NativeAcp,
    ManagedPty,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgyManagedRestartRecord {
    pub session: SessionRef,
    pub session_instance_id: String,
    pub runtime_instance_id: String,
    #[serde(default)]
    pub transport: AgyManagedTransport,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_ref: Option<ConversationRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<HistoryScope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process_start: Option<(u64, u64)>,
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
pub fn write_record(dir: &Path, record: &AgyManagedRestartRecord) -> std::io::Result<PathBuf> {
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
) -> Option<AgyManagedRestartRecord> {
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

    let record: AgyManagedRestartRecord = serde_json::from_slice(&bytes).ok()?;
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

/// Best-effort prune of stale records for old incarnations of the same Session.
pub fn prune_stale_for_session(dir: &Path, session: &SessionRef, current_instance_id: &str) {
    let prefix = format!(
        "{}.{}.",
        sanitize_segment(&session.agent_id),
        sanitize_segment(&session.session)
    );
    let keep = record_path(dir, session, current_instance_id);
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with(&prefix) && name.ends_with(".json") && path != keep {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nession_coding_agent::HistoryScope;

    fn sample_record(instance_id: &str) -> AgyManagedRestartRecord {
        AgyManagedRestartRecord {
            session: SessionRef {
                agent_id: "agent-1".into(),
                session: "work".into(),
            },
            session_instance_id: instance_id.into(),
            runtime_instance_id: "rt-1".into(),
            transport: AgyManagedTransport::NativeAcp,
            conversation_ref: Some(ConversationRef {
                scope: HistoryScope {
                    agent_id: "agent-1".into(),
                    provider_id: "agy".into(),
                    storage_scope_id: "scope-1".into(),
                },
                provider_conversation_id: "11111111-2222-3333-4444-555555555555".into(),
            }),
            scope: None,
            window_id: None,
            pane_id: None,
            pid: None,
            process_start: None,
            last_known_turn_ref: Some("turn-7".into()),
            recorded_at_ms: 1234,
        }
    }

    #[test]
    fn deserializes_legacy_acp_record_and_round_trips_managed_pty_record() {
        let legacy = serde_json::json!({
            "session": { "agent_id": "agent-1", "session": "work" },
            "session_instance_id": "inst-legacy",
            "runtime_instance_id": "rt-legacy",
            "conversation_ref": {
                "scope": {
                    "agent_id": "agent-1",
                    "provider_id": "agy",
                    "storage_scope_id": "scope-1"
                },
                "provider_conversation_id": "11111111-2222-3333-4444-555555555555"
            },
            "last_known_turn_ref": "turn-1",
            "recorded_at_ms": 42
        });
        let parsed: AgyManagedRestartRecord = serde_json::from_value(legacy).unwrap();
        assert_eq!(parsed.transport, AgyManagedTransport::NativeAcp);
        assert!(parsed.conversation_ref.is_some());

        let dir = tempfile::tempdir().expect("tempdir");
        let pty = AgyManagedRestartRecord {
            session: SessionRef {
                agent_id: "agent-1".into(),
                session: "pty-work".into(),
            },
            session_instance_id: "inst-pty".into(),
            runtime_instance_id: "rt-pty".into(),
            transport: AgyManagedTransport::ManagedPty,
            conversation_ref: None,
            scope: Some(HistoryScope {
                agent_id: "agent-1".into(),
                provider_id: "agy".into(),
                storage_scope_id: "scope-pty".into(),
            }),
            window_id: Some("@7".into()),
            pane_id: Some("%9".into()),
            pid: Some(4242),
            process_start: Some((100, 200)),
            last_known_turn_ref: None,
            recorded_at_ms: 999,
        };
        write_record(dir.path(), &pty).expect("write pty");
        assert_eq!(read_record(dir.path(), &pty.session, "inst-pty"), Some(pty));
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

        // World-readable file rejected.
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).expect("chmod");
        assert_eq!(read_record(dir.path(), &rec.session, "inst-sec"), None);

        // Symlink rejected.
        let target = dir.path().join("target.json");
        std::fs::rename(&path, &target).expect("rename");
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).expect("chmod");
        std::os::unix::fs::symlink(&target, &path).expect("symlink");
        assert_eq!(read_record(dir.path(), &rec.session, "inst-sec"), None);
    }
}
