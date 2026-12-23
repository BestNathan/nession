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

fn empty_metadata() -> SessionMetadata {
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
    use crate::test_support::TestSession;

    fn tmux_available() -> bool {
        // Through the canonical chokepoint, like every tmux call; `-V` needs
        // no server, so it is harmless on the private socket.
        crate::tmux::cmd::global()
            .std()
            .arg("-V")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }

    async fn store_with_session(
        prefix: &str,
    ) -> (tempfile::TempDir, Arc<SessionManager>, TestSession) {
        let dir = tempfile::tempdir().unwrap();
        let manager = Arc::new(SessionManager::new());
        let session = TestSession::new(prefix);
        manager
            .create_session(session.name(), 80, 24, "/tmp", &[])
            .await
            .expect("tmux creates the fixture Session");
        (dir, manager, session)
    }

    async fn first_instance(manager: &SessionManager, name: &str) -> String {
        manager
            .session_instance_id(name)
            .await
            .expect("the tmux Session has an instance fence")
    }

    #[tokio::test]
    async fn metadata_persists_across_a_store_restart() {
        if !tmux_available() {
            eprintln!("tmux not available, skipping");
            return;
        }
        let (dir, manager, session) = store_with_session("metadata-restart").await;
        let name = session.name().to_string();
        let instance_before = manager
            .session_instance_id(&name)
            .await
            .expect("the tmux Session has an instance fence");
        let store = SessionMetadataStore::with_root(Arc::clone(&manager), dir.path().to_path_buf());

        let saved = store
            .update(
                &name,
                Some(" Release triage "),
                Some("Fix the staging run"),
                &["release".to_string(), "Staging".to_string()],
                0,
            )
            .await
            .expect("first save creates revision 1");
        assert_eq!(saved.revision, 1);
        assert_eq!(saved.title.as_deref(), Some("Release triage"));
        assert!(saved.created_at.is_some());

        // A fresh store is the Agent-restart shape: the tmux Session still
        // owns its instance option, so the same metadata is found.
        let restarted =
            SessionMetadataStore::with_root(Arc::clone(&manager), dir.path().to_path_buf());
        let loaded = restarted.get(&name).await.unwrap();
        assert_eq!(loaded, saved);

        // Saving work context does not rename or recreate the tmux Session:
        // the name and the instance fence are the ones that existed before.
        let listed = manager.list_sessions().await.unwrap();
        assert!(
            listed.iter().any(|session| session.name == name),
            "the tmux Session still exists under its own name"
        );
        assert_eq!(
            manager.session_instance_id(&name).await.unwrap(),
            instance_before
        );
    }

    #[tokio::test]
    async fn legacy_metadata_is_absent_until_the_first_save() {
        if !tmux_available() {
            eprintln!("tmux not available, skipping");
            return;
        }
        let (dir, manager, session) = store_with_session("metadata-legacy").await;
        let name = session.name().to_string();
        let store = SessionMetadataStore::with_root(Arc::clone(&manager), dir.path().to_path_buf());

        let empty = store.get(&name).await.unwrap();
        assert_eq!(empty.revision, 0);
        assert!(empty.title.is_none());
        assert!(empty.tags.is_empty());
        assert!(empty.created_at.is_none());

        let saved = store
            .update(&name, Some("New title"), None, &[], 0)
            .await
            .unwrap();
        assert_eq!(saved.revision, 1);
        assert_eq!(saved.title.as_deref(), Some("New title"));
        assert!(saved.description.is_none());
        assert!(saved.tags.is_empty());
    }

    #[tokio::test]
    async fn stale_revision_is_refused_and_prior_metadata_is_intact() {
        if !tmux_available() {
            eprintln!("tmux not available, skipping");
            return;
        }
        let (dir, manager, session) = store_with_session("metadata-conflict").await;
        let name = session.name().to_string();
        let store = SessionMetadataStore::with_root(Arc::clone(&manager), dir.path().to_path_buf());

        let first = store
            .update(&name, Some("First"), Some("kept"), &["one".to_string()], 0)
            .await
            .unwrap();
        let error = store
            .update(&name, Some("Stale"), None, &[], 0)
            .await
            .unwrap_err();
        assert!(format!("{error}").starts_with("conflict:"), "{error}");
        assert_eq!(store.get(&name).await.unwrap(), first);
    }

    #[tokio::test]
    async fn invalid_values_are_refused_without_writing() {
        if !tmux_available() {
            eprintln!("tmux not available, skipping");
            return;
        }
        let (dir, manager, session) = store_with_session("metadata-invalid").await;
        let name = session.name().to_string();
        let store = SessionMetadataStore::with_root(Arc::clone(&manager), dir.path().to_path_buf());

        let error = store
            .update(&name, Some(&"x".repeat(121)), None, &[], 0)
            .await
            .unwrap_err();
        assert!(format!("{error}").starts_with("invalid:"), "{error}");
        assert_eq!(store.get(&name).await.unwrap().revision, 0);

        let error = store
            .update(
                &name,
                None,
                None,
                &["Same".to_string(), "same".to_string()],
                0,
            )
            .await
            .unwrap_err();
        assert!(format!("{error}").starts_with("invalid:"), "{error}");
        assert_eq!(store.get(&name).await.unwrap().revision, 0);
    }

    #[tokio::test]
    async fn a_recreated_session_of_the_same_name_does_not_inherit_metadata() {
        if !tmux_available() {
            eprintln!("tmux not available, skipping");
            return;
        }
        let (dir, manager, session) = store_with_session("metadata-recreate").await;
        let name = session.name().to_string();
        let old_instance = manager.session_instance_id(&name).await.unwrap();
        let store = SessionMetadataStore::with_root(Arc::clone(&manager), dir.path().to_path_buf());
        store
            .update(&name, Some("Old instance"), None, &[], 0)
            .await
            .unwrap();

        manager.kill_session(&name).await.expect("kill");
        manager
            .create_session(&name, 80, 24, "/tmp", &[])
            .await
            .expect("recreate");

        // The old instance directory is retained (an explicit retention policy:
        // metadata is never deleted behind the user's back), but the new
        // tmux Session has a different instance fence and starts at revision 0.
        assert!(
            dir.path()
                .join(&old_instance)
                .join("metadata.json")
                .exists(),
            "the previous instance's metadata is retained, not deleted"
        );
        let new_instance = manager.session_instance_id(&name).await.unwrap();
        assert_ne!(new_instance, old_instance);
        let recreated = store.get(&name).await.unwrap();
        assert_eq!(recreated.revision, 0);
        assert!(recreated.title.is_none());
    }

    /// #4081: the create-time initializer commits revision 1 for the exact
    /// fresh incarnation, and the normal readback surfaces see it.
    #[tokio::test]
    async fn initial_metadata_is_committed_as_revision_one_for_the_new_incarnation() {
        if !tmux_available() {
            eprintln!("tmux not available, skipping");
            return;
        }
        let (dir, manager, session) = store_with_session("metadata-initial").await;
        let name = session.name().to_string();
        let store = SessionMetadataStore::with_root(Arc::clone(&manager), dir.path().to_path_buf());
        let normalized = validate_session_metadata(
            Some("  OAuth implementation  "),
            Some("  Implement the flow.  "),
            &["backend".to_string(), "oauth".to_string()],
        )
        .expect("valid values");

        let snapshot = store
            .initialize_for_create(&name, &normalized)
            .await
            .expect("initial metadata commits with the create");
        assert_eq!(snapshot.metadata.revision, 1);
        assert_eq!(
            snapshot.metadata.title.as_deref(),
            Some("OAuth implementation")
        );
        assert_eq!(
            snapshot.metadata.description.as_deref(),
            Some("Implement the flow.")
        );
        assert_eq!(snapshot.metadata.tags, vec!["backend", "oauth"]);
        assert!(snapshot.metadata.created_at.is_some());
        assert_eq!(
            snapshot.instance_id,
            manager.session_instance_id(&name).await.unwrap()
        );

        // The owner's own readback sees exactly the committed record.
        assert_eq!(store.get(&name).await.unwrap(), snapshot.metadata);
        assert_eq!(
            store.read_current(&name).await.unwrap().metadata,
            snapshot.metadata
        );
        // A fresh store over the same tmux Session is the Agent-restart shape:
        // the tmux instance identity still owns the record.
        let restarted =
            SessionMetadataStore::with_root(Arc::clone(&manager), dir.path().to_path_buf());
        assert_eq!(restarted.get(&name).await.unwrap(), snapshot.metadata);
        // The list summary is the same record, not a separate projection.
        let mut sessions = manager.list_sessions().await.unwrap();
        attach_session_summaries(&store, &mut sessions).await;
        let listed = sessions
            .iter()
            .find(|session| session.name == name)
            .expect("the fixture Session is listed");
        assert_eq!(
            listed.metadata.as_ref().expect("summary"),
            &SessionMetadataAvailability::available(snapshot.metadata.summary())
        );
    }

    /// #4081: a same-name recreation gets its own record. The old incarnation
    /// is retained, the new one starts at revision 0, and its own initial
    /// metadata commits against the new identity.
    #[tokio::test]
    async fn initial_metadata_is_fenced_to_the_incarnation_it_was_created_with() {
        if !tmux_available() {
            eprintln!("tmux not available, skipping");
            return;
        }
        let (dir, manager, session) = store_with_session("metadata-initial-recreate").await;
        let name = session.name().to_string();
        let store = SessionMetadataStore::with_root(Arc::clone(&manager), dir.path().to_path_buf());
        let first = validate_session_metadata(Some("First"), None, &[]).unwrap();
        let committed = store
            .initialize_for_create(&name, &first)
            .await
            .expect("first incarnation initializes");

        manager.kill_session(&name).await.expect("kill");
        manager
            .create_session(&name, 80, 24, "/tmp", &[])
            .await
            .expect("recreate");
        assert_ne!(
            manager.session_instance_id(&name).await.unwrap(),
            committed.instance_id
        );
        // The successor starts empty, never inheriting the old record.
        assert_eq!(store.get(&name).await.unwrap().revision, 0);
        // Its own create-time initializer writes its own revision 1.
        let second = validate_session_metadata(Some("Second"), None, &[]).unwrap();
        let successor = store
            .initialize_for_create(&name, &second)
            .await
            .expect("successor initializes");
        assert_eq!(successor.metadata.revision, 1);
        assert_eq!(successor.metadata.title.as_deref(), Some("Second"));
        assert!(
            dir.path()
                .join(&committed.instance_id)
                .join("metadata.json")
                .exists(),
            "the previous incarnation's record is retained"
        );
    }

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

    #[tokio::test]
    async fn a_patch_preserves_omitted_fields_and_clears_explicit_nulls() {
        if !tmux_available() {
            eprintln!("tmux not available, skipping");
            return;
        }
        let (dir, manager, session) = store_with_session("metadata-patch").await;
        let name = session.name().to_string();
        let store = SessionMetadataStore::with_root(Arc::clone(&manager), dir.path().to_path_buf());
        store
            .update(
                &name,
                Some("Title"),
                Some("Description"),
                &["one".to_string()],
                0,
            )
            .await
            .unwrap();

        // Only the description changes; title and tags are retained.
        let description_only = SessionMetadataPatch {
            description: Some(Some("Next step".to_string())),
            ..SessionMetadataPatch::default()
        };
        let snapshot = store
            .patch(
                &name,
                &first_instance(&manager, &name).await,
                1,
                &description_only,
            )
            .await
            .unwrap();
        assert_eq!(snapshot.metadata.revision, 2);
        assert_eq!(snapshot.metadata.title.as_deref(), Some("Title"));
        assert_eq!(snapshot.metadata.description.as_deref(), Some("Next step"));
        assert_eq!(snapshot.metadata.tags, vec!["one".to_string()]);

        // Explicit null clears only its own field; `tags: []` clears the list.
        let clear = SessionMetadataPatch {
            title: Some(None),
            tags: Some(Vec::new()),
            ..SessionMetadataPatch::default()
        };
        let snapshot = store
            .patch(&name, &snapshot.instance_id, 2, &clear)
            .await
            .unwrap();
        assert_eq!(snapshot.metadata.revision, 3);
        assert!(snapshot.metadata.title.is_none());
        assert_eq!(snapshot.metadata.description.as_deref(), Some("Next step"));
        assert!(snapshot.metadata.tags.is_empty());

        // The prior revision is a conflict, and the stored value is unchanged.
        let stale = SessionMetadataPatch {
            description: Some(None),
            ..SessionMetadataPatch::default()
        };
        let error = store
            .patch(&name, &snapshot.instance_id, 2, &stale)
            .await
            .unwrap_err();
        assert!(format!("{error}").starts_with("conflict:"), "{error}");
        assert_eq!(store.get(&name).await.unwrap(), snapshot.metadata);
    }

    #[tokio::test]
    async fn an_empty_patch_is_refused_without_writing() {
        if !tmux_available() {
            eprintln!("tmux not available, skipping");
            return;
        }
        let (dir, manager, session) = store_with_session("metadata-empty-patch").await;
        let name = session.name().to_string();
        let store = SessionMetadataStore::with_root(Arc::clone(&manager), dir.path().to_path_buf());
        let instance = first_instance(&manager, &name).await;

        let error = store
            .patch(&name, &instance, 0, &SessionMetadataPatch::default())
            .await
            .unwrap_err();
        assert!(format!("{error}").starts_with("invalid:"), "{error}");
        assert_eq!(store.get(&name).await.unwrap().revision, 0);
    }

    #[tokio::test]
    async fn guarded_writes_refuse_a_successor_instance_and_leave_it_intact() {
        if !tmux_available() {
            eprintln!("tmux not available, skipping");
            return;
        }
        let (dir, manager, session) = store_with_session("metadata-instance-guard").await;
        let name = session.name().to_string();
        let store = SessionMetadataStore::with_root(Arc::clone(&manager), dir.path().to_path_buf());
        store
            .update(&name, Some("Old instance"), None, &[], 0)
            .await
            .unwrap();
        let old_instance = first_instance(&manager, &name).await;

        manager.kill_session(&name).await.expect("kill");
        manager
            .create_session(&name, 80, 24, "/tmp", &[])
            .await
            .expect("recreate");
        let new_instance = first_instance(&manager, &name).await;
        assert_ne!(old_instance, new_instance);

        // A full update carrying the old incarnation is refused before any
        // write, even though the successor is also at revision 0.
        let error = store
            .update_guarded(
                &name,
                Some(&old_instance),
                Some("Stale writer"),
                None,
                &[],
                0,
            )
            .await
            .unwrap_err();
        assert!(format!("{error}").starts_with("conflict:"), "{error}");

        // The partial-update path uses exactly the same fence.
        let patch = SessionMetadataPatch {
            description: Some(Some("Stale patch".to_string())),
            ..SessionMetadataPatch::default()
        };
        let error = store
            .patch(&name, &old_instance, 0, &patch)
            .await
            .unwrap_err();
        assert!(format!("{error}").starts_with("conflict:"), "{error}");

        let successor = store.get(&name).await.unwrap();
        assert_eq!(successor.revision, 0);
        assert!(successor.title.is_none());
        assert!(successor.description.is_none());

        // The same patch at the successor's own identity commits normally.
        let committed = store.patch(&name, &new_instance, 0, &patch).await.unwrap();
        assert_eq!(committed.metadata.revision, 1);
        assert_eq!(
            committed.metadata.description.as_deref(),
            Some("Stale patch")
        );
    }

    #[tokio::test]
    async fn concurrent_patches_at_one_revision_have_one_winner() {
        if !tmux_available() {
            eprintln!("tmux not available, skipping");
            return;
        }
        let (dir, manager, session) = store_with_session("metadata-patch-race").await;
        let name = session.name().to_string();
        let store = Arc::new(SessionMetadataStore::with_root(
            Arc::clone(&manager),
            dir.path().to_path_buf(),
        ));
        store
            .update(&name, Some("Title"), None, &[], 0)
            .await
            .unwrap();
        let instance = first_instance(&manager, &name).await;

        let patches: Vec<SessionMetadataPatch> = (0..8)
            .map(|index| SessionMetadataPatch {
                description: Some(Some(format!("D{index}"))),
                ..SessionMetadataPatch::default()
            })
            .collect();
        let results = futures_util::future::join_all(
            patches
                .iter()
                .map(|patch| store.patch(&name, &instance, 1, patch)),
        )
        .await;
        assert_eq!(
            results.iter().filter(|result| result.is_ok()).count(),
            1,
            "exactly one patch at revision 1 commits"
        );
        let current = store.get(&name).await.unwrap();
        assert_eq!(current.revision, 2);
        assert!(current.title.as_deref() == Some("Title"));
        assert!(
            current
                .description
                .as_deref()
                .is_some_and(|description| description.starts_with('D')),
            "the winner's description is stored: {current:?}"
        );
    }

    #[tokio::test]
    async fn the_list_summary_reads_by_instance_without_initializing_metadata() {
        if !tmux_available() {
            eprintln!("tmux not available, skipping");
            return;
        }
        let (dir, manager, _session) = store_with_session("metadata-summary").await;
        let store = SessionMetadataStore::with_root(Arc::clone(&manager), dir.path().to_path_buf());
        let instance = uuid::Uuid::new_v4().to_string();
        let metadata = SessionMetadata {
            revision: 2,
            title: Some("Release triage".to_string()),
            description: Some("Long description".to_string()),
            tags: vec!["release".to_string()],
            created_at: Some(1),
            updated_at: Some(2),
        };
        std::fs::create_dir_all(dir.path().join(&instance)).unwrap();
        std::fs::write(
            dir.path().join(&instance).join("metadata.json"),
            serde_json::to_vec(&metadata).unwrap(),
        )
        .unwrap();

        let available = store.summary_for_instance(Some(&instance)).await;
        assert_eq!(
            available,
            SessionMetadataAvailability::available(metadata.summary())
        );
        // No identity means confirmed-empty, not unavailable.
        assert_eq!(
            store.summary_for_instance(None).await,
            SessionMetadataAvailability::available(empty_metadata().summary())
        );
        // A reported but unreadable identity is Unavailable; it is never
        // rendered as an empty task.
        assert_eq!(
            store.summary_for_instance(Some("not-a-uuid")).await,
            SessionMetadataAvailability::unavailable()
        );
    }

    #[tokio::test]
    async fn concurrent_first_saves_have_one_winner() {
        if !tmux_available() {
            eprintln!("tmux not available, skipping");
            return;
        }
        let (dir, manager, session) = store_with_session("metadata-race").await;
        let name = session.name().to_string();
        let store = Arc::new(SessionMetadataStore::with_root(
            Arc::clone(&manager),
            dir.path().to_path_buf(),
        ));

        // More than two racers: the first save also initializes the tmux
        // instance id, so this exercises both the name lock (initialization)
        // and the per-instance lock (read-compare-replace).
        let titles: Vec<String> = (0..8).map(|index| format!("T{index}")).collect();
        let results = futures_util::future::join_all(
            titles
                .iter()
                .map(|title| store.update(&name, Some(title.as_str()), None, &[], 0)),
        )
        .await;
        let successes = results.iter().filter(|result| result.is_ok()).count();
        assert_eq!(successes, 1, "exactly one first save wins");
        let current = store.get(&name).await.unwrap();
        assert_eq!(current.revision, 1);
        assert!(
            titles
                .iter()
                .any(|title| current.title.as_deref() == Some(title.as_str())),
            "the winner's title is the persisted one: {current:?}"
        );
    }

    /// SC-02 (#5671): End-to-end Agent proof on a dedicated private tmux socket.
    ///
    /// Reconstructs the live `agy` / `agy-5658` / `nession-main` (active window
    /// named `agy`) collision and proves:
    /// (a) `session_instance_id`, metadata read/patch, `capture_pane`,
    ///     `send_keys`, `resize_window`, and `kill_session_guarded` on `"agy"`
    ///     never resolve `nession-main` or `agy-5658`;
    /// (b) after `"agy"` is killed, Session-named calls against `"agy"` fail
    ///     closed with `not_found` instead of prefix-matching `"agy-5658"`.
    #[tokio::test]
    async fn peer_window_collision_and_prefix_sibling_do_not_hijack_metadata_or_guarded_kill_5671()
    {
        if !tmux_available() {
            eprintln!("tmux not available, skipping");
            return;
        }

        let dir = tempfile::tempdir().unwrap();
        let private_cmd = crate::tmux::cmd::TmuxCmd::new("tmux", dir.path().join("private.sock"));
        struct PrivateServerGuard(crate::tmux::cmd::TmuxCmd);
        impl Drop for PrivateServerGuard {
            fn drop(&mut self) {
                let _ = self.0.output_blocking(&["kill-server"]);
            }
        }
        let _server_guard = PrivateServerGuard(private_cmd.clone());

        let manager = Arc::new(
            SessionManager::new()
                .with_tmux(private_cmd.clone())
                .with_env_state_dir(dir.path().join("env-state")),
        );
        let store =
            SessionMetadataStore::with_root(Arc::clone(&manager), dir.path().join("metadata"));

        for name in ["agy", "agy-5658", "nession-main"] {
            manager
                .create_session(name, 80, 24, "/tmp", &[])
                .await
                .unwrap_or_else(|e| panic!("create {name}: {e:#}"));
        }

        // Rename `nession-main`'s active window to `agy` and interact with it
        // last so tmux's most-recent session has an active window named `agy`.
        let rename_out = private_cmd
            .output(&["rename-window", "-t", "=nession-main:", "agy"])
            .await
            .expect("rename nession-main active window to agy");
        assert!(rename_out.status.success());

        let inst_agy = manager.session_instance_id("agy").await.unwrap();
        let inst_5658 = manager.session_instance_id("agy-5658").await.unwrap();
        let inst_main = manager.session_instance_id("nession-main").await.unwrap();
        assert_ne!(inst_agy, inst_main);
        assert_ne!(inst_agy, inst_5658);
        assert_ne!(inst_5658, inst_main);

        store
            .update(
                "nession-main",
                Some("nession control mode"),
                None,
                &["do-not-delete".to_string(), "main".to_string()],
                0,
            )
            .await
            .expect("seed nession-main metadata");
        store
            .update(
                "agy-5658",
                Some("sibling 5658"),
                None,
                &["sibling".to_string()],
                0,
            )
            .await
            .expect("seed agy-5658 metadata");
        store
            .update("agy", Some("agy initial"), None, &["target".to_string()], 0)
            .await
            .expect("seed agy metadata");

        // (a) Metadata read & patch on `"agy"` stay strictly on `inst_agy`.
        let current_agy = store.read_current("agy").await.expect("read agy metadata");
        assert_eq!(current_agy.instance_id, inst_agy);
        assert_eq!(current_agy.metadata.title.as_deref(), Some("agy initial"));

        let patched = store
            .patch(
                "agy",
                &inst_agy,
                1,
                &SessionMetadataPatch {
                    title: Some(Some("agy patched".to_string())),
                    description: Some(Some("isolated from nession-main".to_string())),
                    tags: None,
                },
            )
            .await
            .expect("patch agy metadata");
        assert_eq!(patched.instance_id, inst_agy);
        assert_eq!(patched.metadata.title.as_deref(), Some("agy patched"));
        assert_eq!(
            store
                .read_current("nession-main")
                .await
                .unwrap()
                .metadata
                .title
                .as_deref(),
            Some("nession control mode"),
            "patching `agy` must never mutate `nession-main`"
        );

        // Guarded kill on `"agy"` with `inst_agy` terminates `agy` cleanly
        // instead of failing with `conflict: expected instance ..., current instance <inst_main>`.
        manager
            .kill_session_guarded("agy", Some(&inst_agy))
            .await
            .expect("kill_session_guarded kills exact `agy` incarnation");

        // (b) After `agy` is gone, Session-named operations against `"agy"` fail
        // closed (`not_found`) without prefix-matching `agy-5658` or `nession-main`.
        let read_gone = store
            .read_current("agy")
            .await
            .expect_err("reading dead `agy` must fail closed");
        assert_eq!(error_kind_and_detail(&read_gone).0, "not_found");

        let patch_gone = store
            .patch(
                "agy",
                &inst_5658,
                1,
                &SessionMetadataPatch {
                    title: Some(Some("hijack".to_string())),
                    ..SessionMetadataPatch::default()
                },
            )
            .await
            .expect_err("patching dead `agy` must not prefix-match `agy-5658`");
        assert_eq!(error_kind_and_detail(&patch_gone).0, "not_found");

        let kill_gone = manager
            .kill_session_guarded("agy", Some(&inst_5658))
            .await
            .expect_err("guarded kill on dead `agy` must not prefix-match `agy-5658`");
        assert_eq!(error_kind_and_detail(&kill_gone).0, "not_found");
        assert!(manager.kill_session("agy").await.is_err());

        let live_names: Vec<String> = manager
            .list_sessions()
            .await
            .unwrap()
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert!(live_names.contains(&"agy-5658".to_string()));
        assert!(live_names.contains(&"nession-main".to_string()));
        assert!(!live_names.contains(&"agy".to_string()));
        assert_eq!(
            store
                .read_current("agy-5658")
                .await
                .unwrap()
                .metadata
                .title
                .as_deref(),
            Some("sibling 5658")
        );
    }
}
