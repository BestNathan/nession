//! Relocated from `crates/nession-agent/src/tmux/manager.rs` (#5777 M5a).

use crate::test_support::TestSession;
use nession_agent::session::metadata::SessionMetadataStore;
use nession_agent::tmux::cmd;
use nession_agent::tmux::manager::*;
use nession_protocol::contracts::session::v1::validate_session_metadata;
use nession_protocol::contracts::session::v1::NormalizedSessionMetadata;
use std::sync::Arc;

fn normalized(title: &str) -> NormalizedSessionMetadata {
    validate_session_metadata(
        Some(title),
        Some("fixture description"),
        &["fixture".to_string()],
    )
    .expect("valid fixture metadata")
}

async fn tmux_available() -> bool {
    cmd::global()
        .tokio()
        .arg("-V")
        .stdout(std::process::Stdio::null())
        .status()
        .await
        .is_ok()
}

fn manager() -> Arc<SessionManager> {
    let state = tempfile::tempdir().unwrap();
    // The binding state must outlive this manager for the test; the temp
    // directory is intentionally leaked for the duration of the process.
    Arc::new(
        SessionManager::new().with_env_state_dir(Box::leak(Box::new(state)).path().to_path_buf()),
    )
}

/// #4081: the create commits the initial work context for its own
/// incarnation and reports it in the outcome.
#[tokio::test]
async fn create_with_initial_metadata_commits_it_before_success() {
    if !tmux_available().await {
        eprintln!("tmux not available, skipping");
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let mgr = manager();
    let store = SessionMetadataStore::with_root(Arc::clone(&mgr), root.path().to_path_buf());
    let session = TestSession::new("metadata-create");
    let name = session.name();
    let metadata = normalized("OAuth implementation");

    let outcome = mgr
        .create_session_with_options(
            name,
            SESSION_WIDTH,
            SESSION_HEIGHT,
            "/tmp",
            None,
            None,
            Some(&InitialSessionMetadata {
                store: &store,
                metadata: &metadata,
            }),
            None,
        )
        .await
        .expect("the create commits its initial metadata");

    let committed = outcome.metadata.expect("committed metadata");
    assert_eq!(committed.revision, 1);
    assert_eq!(committed.title.as_deref(), Some("OAuth implementation"));
    assert_eq!(
        outcome.instance_id.as_deref(),
        Some(store.read_current(name).await.unwrap().instance_id.as_str())
    );
    assert_eq!(store.get(name).await.unwrap(), committed);
    mgr.kill_session(name).await.ok();
}

/// #4081: an omitted metadata object preserves the pre-#4081 create: a
/// confirmed revision-0 record, no committed metadata in the outcome.
#[tokio::test]
async fn create_without_initial_metadata_still_starts_at_revision_zero() {
    if !tmux_available().await {
        eprintln!("tmux not available, skipping");
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let mgr = manager();
    let store = SessionMetadataStore::with_root(Arc::clone(&mgr), root.path().to_path_buf());
    let session = TestSession::new("metadata-create-empty");
    let name = session.name();

    let outcome = mgr
        .create_session_with_options(
            name,
            SESSION_WIDTH,
            SESSION_HEIGHT,
            "/tmp",
            None,
            None,
            None,
            None,
        )
        .await
        .expect("create without metadata");

    assert!(outcome.metadata.is_none());
    assert!(outcome.instance_id.is_some());
    assert_eq!(store.get(name).await.unwrap().revision, 0);
    mgr.kill_session(name).await.ok();
}

/// #4081: a duplicate-name refusal never touches the live Session's
/// metadata, even though the request carried a new metadata object.
#[tokio::test]
async fn a_duplicate_name_refusal_leaves_the_existing_metadata_intact() {
    if !tmux_available().await {
        eprintln!("tmux not available, skipping");
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let mgr = manager();
    let store = SessionMetadataStore::with_root(Arc::clone(&mgr), root.path().to_path_buf());
    let session = TestSession::new("metadata-duplicate");
    let name = session.name();
    let first = normalized("First");
    let committed = mgr
        .create_session_with_options(
            name,
            SESSION_WIDTH,
            SESSION_HEIGHT,
            "/tmp",
            None,
            None,
            Some(&InitialSessionMetadata {
                store: &store,
                metadata: &first,
            }),
            None,
        )
        .await
        .expect("first create")
        .metadata
        .expect("first metadata");

    let second = normalized("Second");
    let error = mgr
        .create_session_with_options(
            name,
            SESSION_WIDTH,
            SESSION_HEIGHT,
            "/tmp",
            None,
            None,
            Some(&InitialSessionMetadata {
                store: &store,
                metadata: &second,
            }),
            None,
        )
        .await
        .expect_err("a duplicate name is refused");
    assert!(format!("{error:#}").contains("already exists"), "{error:#}");
    assert_eq!(store.get(name).await.unwrap(), committed);
    mgr.kill_session(name).await.ok();
}

/// #4081: a metadata-write failure is a create failure. The new Session
/// and the binding state this attempt wrote are removed, and the name is
/// immediately retryable.
#[tokio::test]
async fn a_metadata_failure_removes_the_new_session_and_binding_state() {
    if !tmux_available().await {
        eprintln!("tmux not available, skipping");
        return;
    }
    let mgr = manager();
    let session = TestSession::new("metadata-write-failure");
    let name = session.name().to_string();
    // A store root whose parent is a regular file: every write/read fails
    // with ENOTDIR, deterministically.
    let blocker = tempfile::tempdir().unwrap();
    let not_a_directory = blocker.path().join("blocked");
    std::fs::write(&not_a_directory, b"x").unwrap();
    let broken =
        SessionMetadataStore::with_root(Arc::clone(&mgr), not_a_directory.join("sessions"));
    let metadata = normalized("Will not commit");
    let binding = SessionBindingInput {
        revision: 1,
        profiles: &[],
        snapshots: &[],
    };

    let error = mgr
        .create_session_with_options(
            &name,
            SESSION_WIDTH,
            SESSION_HEIGHT,
            "/tmp",
            Some(binding),
            None,
            Some(&InitialSessionMetadata {
                store: &broken,
                metadata: &metadata,
            }),
            None,
        )
        .await
        .expect_err("a metadata failure fails the create");
    assert!(
        format!("{error:#}").contains("initial metadata"),
        "the failure names the failing create step: {error:#}"
    );
    assert!(
        !mgr.list_sessions()
            .await
            .unwrap()
            .iter()
            .any(|session| session.name == name),
        "the Session created by the failed attempt was removed"
    );
    assert!(
        !mgr.env().state_dir().join(&name).exists(),
        "the binding state this attempt wrote was removed"
    );

    // The name is retryable with a working store.
    let good_root = tempfile::tempdir().unwrap();
    let good = SessionMetadataStore::with_root(Arc::clone(&mgr), good_root.path().to_path_buf());
    let retried = mgr
        .create_session_with_options(
            &name,
            SESSION_WIDTH,
            SESSION_HEIGHT,
            "/tmp",
            None,
            None,
            Some(&InitialSessionMetadata {
                store: &good,
                metadata: &metadata,
            }),
            None,
        )
        .await
        .expect("the retry starts from an absent Session");
    assert_eq!(retried.metadata.expect("committed metadata").revision, 1);
    mgr.kill_session(&name).await.ok();
}
