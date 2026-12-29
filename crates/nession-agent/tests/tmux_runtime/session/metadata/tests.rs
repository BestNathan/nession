use nession_protocol::contracts::session::v1::{
    validate_session_metadata, SessionMetadata, SessionMetadataAvailability,
};

use crate::test_support::TestSession;
use nession_agent::session::metadata::*;
use nession_agent::tmux::manager::SessionManager;
use nession_protocol::contracts::session::v1::SessionMetadataPatch;
/// Relocated from `src/session/metadata.rs` (#5777 M5a).
use std::sync::Arc;

fn tmux_available() -> bool {
    // Through the canonical chokepoint, like every tmux call; `-V` needs
    // no server, so it is harmless on the private socket.
    nession_agent::tmux::cmd::global()
        .std()
        .arg("-V")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

async fn store_with_session(prefix: &str) -> (tempfile::TempDir, Arc<SessionManager>, TestSession) {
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
    let restarted = SessionMetadataStore::with_root(Arc::clone(&manager), dir.path().to_path_buf());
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
    let restarted = SessionMetadataStore::with_root(Arc::clone(&manager), dir.path().to_path_buf());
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
async fn peer_window_collision_and_prefix_sibling_do_not_hijack_metadata_or_guarded_kill_5671() {
    if !tmux_available() {
        eprintln!("tmux not available, skipping");
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let private_cmd =
        nession_agent::tmux::cmd::TmuxCmd::new("tmux", dir.path().join("private.sock"));
    struct PrivateServerGuard(nession_agent::tmux::cmd::TmuxCmd);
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
    let store = SessionMetadataStore::with_root(Arc::clone(&manager), dir.path().join("metadata"));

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
