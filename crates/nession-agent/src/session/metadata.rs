//! Durable, Session-owned work context (#2789).
//!
//! The Agent is the only writer. Metadata is keyed by the tmux Session's
//! `@nession_instance_id` user option, not by its name: an Agent restart keeps
//! the tmux Session (and therefore the option), while killing and recreating a
//! Session of the same name starts without it. That fence is what keeps a new
//! Session from inheriting the previous one's title, description or tags.
//!
//! Writes are atomic (temp + rename) and revision-checked under one
//! per-instance lock, so two clients that read the same revision cannot both
//! succeed. The prior metadata is left intact on every refusal.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use nession_protocol::contracts::session::v1::{
    validate_session_metadata, NormalizedSessionMetadata, SessionInfo, SessionMetadata,
    SessionMetadataAvailability, SessionMetadataPatch,
};
use tokio::sync::Mutex as AsyncMutex;

use crate::tmux::manager::SessionManager;

/// Attach each listed Session's truthful metadata summary (#4007 SC-04).
///
/// The list already carries the durable identity, so the join is a read-only
/// lookup per Session through the one metadata owner. A failed lookup is
/// `unavailable`, never a fabricated empty task, and the list itself still
/// answers with the Agent's runtime truth.
pub async fn attach_session_summaries(store: &SessionMetadataStore, sessions: &mut [SessionInfo]) {
    for session in sessions {
        session.metadata = Some(
            store
                .summary_for_instance(session.instance_id.as_deref())
                .await,
        );
    }
}

/// One Session's metadata together with the durable instance it belongs to.
///
/// The identity travels with the value so a caller can use it as the
/// precondition of its next guarded write (#4007).
#[derive(Debug, Clone)]
pub struct SessionMetadataSnapshot {
    pub instance_id: String,
    pub metadata: SessionMetadata,
}

/// The Agent's metadata store, rooted under its private data directory.
pub struct SessionMetadataStore {
    tmux: Arc<SessionManager>,
    root: PathBuf,
    /// One writer per Session instance. The map itself is only an index; the
    /// inner async lock is what serializes the read-compare-replace.
    locks: Mutex<HashMap<String, Arc<AsyncMutex<()>>>>,
    /// One initializer per Session name. The instance id must be resolved
    /// before the per-instance lock exists, and two callers racing that first
    /// resolution could otherwise create two ids (and two locks) for one tmux
    /// Session.
    name_locks: Mutex<HashMap<String, Arc<AsyncMutex<()>>>>,
}

impl SessionMetadataStore {
    /// The production store: `~/.nession/agent/sessions`.
    ///
    /// Construction never touches the filesystem; a store that is never asked
    /// for metadata creates nothing. The root falls back beside the process
    /// only when the home directory itself is unresolvable, the same fallback
    /// `EnvStore` uses.
    pub fn new(tmux: Arc<SessionManager>) -> Self {
        Self {
            tmux,
            root: nession_common::paths::agent_sessions_dir()
                .unwrap_or_else(|_| PathBuf::from(".nession/agent/sessions")),
            locks: Mutex::new(HashMap::new()),
            name_locks: Mutex::new(HashMap::new()),
        }
    }

    /// A store with an explicit root, for tests and owned fixtures.
    pub fn with_root(tmux: Arc<SessionManager>, root: PathBuf) -> Self {
        Self {
            tmux,
            root,
            locks: Mutex::new(HashMap::new()),
            name_locks: Mutex::new(HashMap::new()),
        }
    }

    /// The last-known metadata of a Session. Absent metadata is revision 0,
    /// not an error: legacy Sessions must render without a migration step.
    pub async fn get(&self, session_name: &str) -> Result<SessionMetadata> {
        self.read_current(session_name)
            .await
            .map(|snapshot| snapshot.metadata)
    }

    /// Read the current incarnation identity and its metadata together (#4007).
    ///
    /// A metadata reader that will mutate next needs both: the revision is
    /// meaningless without the instance it belongs to.
    pub async fn read_current(&self, session_name: &str) -> Result<SessionMetadataSnapshot> {
        let instance_id = self.instance_id(session_name).await?;
        let metadata = self.read_at(&instance_id).await?;
        Ok(SessionMetadataSnapshot {
            instance_id,
            metadata,
        })
    }

    /// Read the summary of a reported incarnation without touching tmux
    /// (#4007 SC-04).
    ///
    /// A list already carries each Session's durable identity, so a summary
    /// read only needs that id. No `@nession_instance_id` initialization, no
    /// Session-name lookup and no write: listing must not create metadata.
    /// Failure is a distinct `unavailable`, never a fabricated empty answer.
    pub async fn summary_for_instance(
        &self,
        instance_id: Option<&str>,
    ) -> SessionMetadataAvailability {
        let Some(instance_id) = instance_id else {
            // No identity means metadata was never addressed for this Session:
            // a confirmed revision-0 record, not a failed lookup.
            return SessionMetadataAvailability::available(empty_metadata().summary());
        };
        if !valid_instance_id(instance_id) {
            return SessionMetadataAvailability::unavailable();
        }
        match self.read_at(instance_id).await {
            Ok(metadata) => SessionMetadataAvailability::available(metadata.summary()),
            Err(_) => SessionMetadataAvailability::unavailable(),
        }
    }

    /// Replace the user fields, guarded by the revision the caller read.
    ///
    /// `expected_revision` 0 is the first save on a legacy Session. A stale
    /// revision is `conflict:`; a rejected value is `invalid:`; both leave the
    /// stored metadata unchanged.
    pub async fn update(
        &self,
        session_name: &str,
        title: Option<&str>,
        description: Option<&str>,
        tags: &[String],
        expected_revision: u64,
    ) -> Result<SessionMetadata> {
        self.update_guarded(
            session_name,
            None,
            title,
            description,
            tags,
            expected_revision,
        )
        .await
        .map(|snapshot| snapshot.metadata)
    }

    /// Full replacement with an optional incarnation precondition (#4007).
    ///
    /// A present `expected_instance_id` that differs from the name's current
    /// durable instance is a `conflict:` before anything is written. The
    /// write itself is keyed by the resolved instance, so even a replacement
    /// that happens after resolution can only reach the old instance's file,
    /// never the successor's metadata.
    pub async fn update_guarded(
        &self,
        session_name: &str,
        expected_instance_id: Option<&str>,
        title: Option<&str>,
        description: Option<&str>,
        tags: &[String],
        expected_revision: u64,
    ) -> Result<SessionMetadataSnapshot> {
        let instance = self.instance_id(session_name).await?;
        if let Some(expected) = expected_instance_id {
            require_instance(&instance, expected)?;
        }
        let lock = self.lock_for(&instance);
        let _guard = lock.lock().await;

        let current = self.read_at(&instance).await?;
        if current.revision != expected_revision {
            anyhow::bail!(
                "conflict: expected revision {expected_revision}, current revision {}",
                current.revision
            );
        }

        let normalized = validate_session_metadata(title, description, tags)
            .map_err(|error| anyhow::anyhow!("invalid: {error}"))?;
        let now = unix_now();
        let next = SessionMetadata {
            revision: current.revision.saturating_add(1),
            title: normalized.title,
            description: normalized.description,
            tags: normalized.tags,
            created_at: current.created_at.or(Some(now)),
            updated_at: Some(now),
        };
        self.write_at(&instance, &next).await?;
        Ok(SessionMetadataSnapshot {
            instance_id: instance,
            metadata: next,
        })
    }

    /// Apply a partial update at the owner (#4007).
    ///
    /// The patch is resolved against the same current value the revision and
    /// instance preconditions were checked against, under the per-instance
    /// writer lock. A concurrent writer therefore produces a `conflict`,
    /// never a last-writer-wins merge that drops a field.
    pub async fn patch(
        &self,
        session_name: &str,
        expected_instance_id: &str,
        expected_revision: u64,
        patch: &SessionMetadataPatch,
    ) -> Result<SessionMetadataSnapshot> {
        if patch.is_empty() {
            anyhow::bail!("invalid: patch must change at least one field");
        }
        let instance = self.instance_id(session_name).await?;
        require_instance(&instance, expected_instance_id)?;
        let lock = self.lock_for(&instance);
        let _guard = lock.lock().await;

        let current = self.read_at(&instance).await?;
        if current.revision != expected_revision {
            anyhow::bail!(
                "conflict: expected revision {expected_revision}, current revision {}",
                current.revision
            );
        }

        let (title, description, tags) = patch.apply(&current);
        let normalized = validate_session_metadata(title.as_deref(), description.as_deref(), &tags)
            .map_err(|error| anyhow::anyhow!("invalid: {error}"))?;
        let now = unix_now();
        let next = SessionMetadata {
            revision: current.revision.saturating_add(1),
            title: normalized.title,
            description: normalized.description,
            tags: normalized.tags,
            created_at: current.created_at.or(Some(now)),
            updated_at: Some(now),
        };
        self.write_at(&instance, &next).await?;
        Ok(SessionMetadataSnapshot {
            instance_id: instance,
            metadata: next,
        })
    }

    /// Commit the initial metadata of a Session this Agent just created
    /// (#4081).
    ///
    /// This is a **create step**, not an update: it runs inside the create's
    /// post-create phase, after the tmux Session exists and its
    /// `@nession_instance_id` is recorded, and before the create reports
    /// success. The record is keyed by that fresh instance and starts at
    /// revision 1 with `created_at`. A failure is returned to the create,
    /// whose compensation removes the Session and its binding state.
    ///
    /// The value is already normalized by
    /// [`SessionInitialMetadata::normalized`](nession_protocol::contracts::session::v1::SessionInitialMetadata::normalized);
    /// the per-instance writer lock still serializes against any concurrent
    /// metadata writer for the same incarnation.
    pub async fn initialize_for_create(
        &self,
        session_name: &str,
        normalized: &NormalizedSessionMetadata,
    ) -> Result<SessionMetadataSnapshot> {
        let instance = self.instance_id(session_name).await?;
        let lock = self.lock_for(&instance);
        let _guard = lock.lock().await;
        let current = self.read_at(&instance).await?;
        if current.revision != 0 {
            anyhow::bail!(
                "conflict: the newly created incarnation already has metadata at revision {}",
                current.revision
            );
        }
        let now = unix_now();
        let metadata = SessionMetadata {
            revision: 1,
            title: normalized.title.clone(),
            description: normalized.description.clone(),
            tags: normalized.tags.clone(),
            created_at: Some(now),
            updated_at: Some(now),
        };
        self.write_at(&instance, &metadata).await?;
        Ok(SessionMetadataSnapshot {
            instance_id: instance,
            metadata,
        })
    }

    async fn instance_id(&self, session_name: &str) -> Result<String> {
        if session_name.trim().is_empty() {
            anyhow::bail!("not_found: a Session name is required");
        }
        // Serialize first-time initialization: the per-instance lock is keyed
        // by the id we do not have yet. Two concurrent readers of a legacy
        // Session would otherwise race `set-option` and end up using different
        // ids (and different locks).
        let name_lock = self.lock_in(&self.name_locks, session_name);
        let _guard = name_lock.lock().await;
        self.tmux
            .session_instance_id(session_name)
            .await
            .map_err(|error| classify_tmux_error(&format!("{error:#}")))
    }

    fn lock_for(&self, instance: &str) -> Arc<AsyncMutex<()>> {
        self.lock_in(&self.locks, instance)
    }

    fn lock_in(
        &self,
        locks: &Mutex<HashMap<String, Arc<AsyncMutex<()>>>>,
        key: &str,
    ) -> Arc<AsyncMutex<()>> {
        // The index is only a lookup table; a poisoned lock still holds a
        // usable entry, and discarding it would let two writers diverge.
        let mut locks = match locks.lock() {
            Ok(locks) => locks,
            Err(poisoned) => poisoned.into_inner(),
        };
        Arc::clone(
            locks
                .entry(key.to_string())
                .or_insert_with(|| Arc::new(AsyncMutex::new(()))),
        )
    }

    fn directory(&self, instance: &str) -> PathBuf {
        self.root.join(instance)
    }

    fn metadata_path(&self, instance: &str) -> PathBuf {
        self.directory(instance).join("metadata.json")
    }

    async fn read_at(&self, instance: &str) -> Result<SessionMetadata> {
        let path = self.metadata_path(instance);
        match tokio::fs::read(&path).await {
            Ok(bytes) => serde_json::from_slice::<SessionMetadata>(&bytes).with_context(|| {
                format!("unavailable: metadata for instance {instance} is unreadable")
            }),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(empty_metadata()),
            Err(error) => Err(error)
                .with_context(|| format!("unavailable: could not read metadata for {instance}")),
        }
    }

    async fn write_at(&self, instance: &str, metadata: &SessionMetadata) -> Result<()> {
        let directory = self.directory(instance);
        tokio::fs::create_dir_all(&directory)
            .await
            .with_context(|| format!("unavailable: could not create {}", directory.display()))?;
        let path = self.metadata_path(instance);
        let tmp = directory.join(format!(".nession-{}.tmp", uuid::Uuid::new_v4()));
        let bytes =
            serde_json::to_vec_pretty(metadata).context("metadata could not be serialized")?;
        tokio::fs::write(&tmp, &bytes)
            .await
            .with_context(|| format!("unavailable: could not write {}", tmp.display()))?;
        if let Err(error) = tokio::fs::rename(&tmp, &path).await {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(error)
                .with_context(|| format!("unavailable: could not replace {}", path.display()));
        }
        Ok(())
    }
}

#[doc(hidden)]
pub fn empty_metadata() -> SessionMetadata {
    SessionMetadata {
        revision: 0,
        title: None,
        description: None,
        tags: Vec::new(),
        created_at: None,
        updated_at: None,
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// The stable classification and user-facing detail of a store failure.
///
/// The store prefixes its errors so every transport adapter reports the same
/// `error_kind`; the prefix is not repeated in the detail.
pub fn error_kind_and_detail(error: &anyhow::Error) -> (&'static str, String) {
    let message = format!("{error:#}");
    if let Some(rest) = message.strip_prefix("conflict:") {
        ("conflict", rest.trim().to_string())
    } else if let Some(rest) = message.strip_prefix("invalid:") {
        ("invalid", rest.trim().to_string())
    } else if let Some(rest) = message.strip_prefix("not_found:") {
        ("not_found", rest.trim().to_string())
    } else {
        ("unavailable", message.trim().to_string())
    }
}

/// Map tmux's failure into the user-facing classification.
///
/// A missing Session is `not_found`; every other tmux failure is
/// `unavailable`, so a disconnected server is not reported as a deleted
/// Session. Shared with the guarded Session kill (#4302), whose identity read
/// fails the same way and must classify identically at every transport.
pub(crate) fn classify_tmux_error(message: &str) -> anyhow::Error {
    let lower = message.to_lowercase();
    if lower.contains("can't find session")
        || lower.contains("no such session")
        || lower.contains("session not found")
    {
        anyhow::anyhow!("not_found: {message}")
    } else {
        anyhow::anyhow!("unavailable: {message}")
    }
}

/// Classify an already-prefixed Session error or classify a raw tmux failure.
///
/// MCP-facing observation/input paths (#4860) must keep the classifications
/// they already own (`invalid:`, `conflict:`) and add `not_found:` or
/// `unavailable:` to everything else exactly once.
pub(crate) fn classify_session_error(error: anyhow::Error) -> anyhow::Error {
    let message = format!("{error:#}");
    if message.starts_with("invalid:")
        || message.starts_with("conflict:")
        || message.starts_with("not_found:")
        || message.starts_with("unavailable:")
    {
        error
    } else {
        classify_tmux_error(&message)
    }
}

/// Refuse a mutation aimed at a different durable instance than the caller
/// read.
///
/// Classified as `conflict`: the caller's read is stale because the public
/// name now names a successor. The successor's state is never touched. Shared
/// by the metadata writes (#4007) and the guarded Session kill (#4302), so one
/// sentence and one classification own the incarnation precondition.
pub(crate) fn require_instance(current: &str, expected: &str) -> Result<()> {
    if current != expected {
        anyhow::bail!("conflict: expected instance {expected}, current instance {current}");
    }
    Ok(())
}

/// A durable instance id is a UUID, the only shape the store writes.
///
/// A list report's id is joined into a filesystem path, so it is validated
/// before use; anything else is an unreadable identity, not a path.
fn valid_instance_id(instance: &str) -> bool {
    uuid::Uuid::parse_str(instance).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_session_is_not_found_and_a_broken_tmux_is_unavailable() {
        let missing = classify_tmux_error("can't find session: gone");
        assert_eq!(error_kind_and_detail(&missing).0, "not_found");
        let broken = classify_tmux_error("error connecting to /tmp/nession/tmux.sock");
        assert_eq!(error_kind_and_detail(&broken).0, "unavailable");
        let conflict = anyhow::anyhow!("conflict: expected revision 1, current revision 2");
        assert_eq!(error_kind_and_detail(&conflict).0, "conflict");
        let invalid = anyhow::anyhow!("invalid: title is too long");
        assert_eq!(error_kind_and_detail(&invalid).0, "invalid");
    }
}
