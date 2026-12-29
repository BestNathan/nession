use nession_agent::tmux::manager::{INSTANCE_ID_ENV, LEGACY_INSTANCE_ID_ENV};

use nession_agent::claude_session_context::*;
use nession_agent::tmux::manager::SessionManager;
use nession_claude_code::session_context::SessionContext as ClaudeSessionContext;
/// Relocated from `src/claude_session_context.rs` (#5777 M5a).
use std::sync::Arc;

// ------------------------------------------------------------------
// The Claude binding lifecycle fence (#2974)
//
// These run a real tmux server, like the metadata suite (#2789): the
// property is the tmux Session instance's, so a fake would be asserting
// the fixture. The Case owns the socket and the state directory.
// ------------------------------------------------------------------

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

struct BindingFixture {
    /// Kept alive for the files written under it. Declared first so it
    /// outlives every read the fixture's context makes.
    root: tempfile::TempDir,
    tmux: Arc<SessionManager>,
    session: crate::test_support::TestSession,
    context: TmuxSessionContext,
}

async fn binding_fixture(prefix: &str) -> BindingFixture {
    let root = tempfile::tempdir().expect("the fixture owns a temporary binding root");
    let tmux = Arc::new(SessionManager::new());
    let session = crate::test_support::TestSession::new(prefix);
    tmux.create_session(session.name(), 80, 24, "/tmp", &[])
        .await
        .expect("the fixture creates its tmux Session");
    let context =
        TmuxSessionContext::with_binding_root(Arc::clone(&tmux), root.path().to_path_buf());
    BindingFixture {
        root,
        tmux,
        session,
        context,
    }
}

/// The instance id the create delivered to the Session's environment.
///
/// Read from the environment rather than `session_instance_id` on purpose:
/// this is what the hook was handed, and the test must not initialize the
/// durable option before the reader under test does.
async fn delivered_instance(tmux: &SessionManager, name: &str) -> String {
    tmux.get_session_env(name, INSTANCE_ID_ENV)
        .await
        .expect("the Session environment is readable")
        .expect("the create delivers an instance id")
}

/// A real hook payload shape: what Claude sends on stdin and the hook
/// copies verbatim.
fn hook_payload(conversation: &str) -> String {
    format!(
        r#"{{"session_id":"{conversation}","transcript_path":"/tmp/{conversation}.jsonl","cwd":"/tmp","hook_event_name":"SessionStart"}}"#
    )
}

#[tokio::test]
async fn a_recreated_session_of_the_same_name_does_not_inherit_the_deleted_sessions_binding() {
    if !tmux_available() {
        eprintln!("tmux not available, skipping");
        return;
    }
    let fixture = binding_fixture("claude-binding-recreate").await;
    let name = fixture.session.name().to_string();

    // A's hook writes the file its environment named.
    let old_instance = delivered_instance(&fixture.tmux, &name).await;
    let old_path =
        nession_agent::claude_binding::file_for_in(fixture.root.path(), &name, &old_instance);
    std::fs::write(&old_path, hook_payload("conversation-a"))
        .expect("the fixture writes A's hook payload");
    let bound = fixture
        .context
        .session_claude_binding(&name)
        .await
        .expect("A's own binding resolves");
    assert_eq!(bound.claude_session_id, "conversation-a");

    // Delete A and recreate the same name: a new tmux Session instance.
    fixture.tmux.kill_session(&name).await.expect("kill A");
    fixture
        .tmux
        .create_session(&name, 80, 24, "/tmp", &[])
        .await
        .expect("recreate B");
    let new_instance = delivered_instance(&fixture.tmux, &name).await;
    assert_ne!(
        new_instance, old_instance,
        "a recreate is a new tmux Session instance"
    );

    assert_eq!(
        fixture.context.session_claude_binding(&name).await,
        None,
        "B must not inherit A's conversation before B's own hook runs"
    );

    // A `SessionEnd` hook from the deleted instance can still be finishing.
    // It writes the path its environment named — A's file.
    std::fs::write(&old_path, hook_payload("conversation-a-late"))
        .expect("the fixture simulates A's delayed hook write");
    assert_eq!(
        fixture.context.session_claude_binding(&name).await,
        None,
        "a late write from the deleted instance must not bind B"
    );

    // B's own hook binds B.
    let new_path =
        nession_agent::claude_binding::file_for_in(fixture.root.path(), &name, &new_instance);
    std::fs::write(&new_path, hook_payload("conversation-b"))
        .expect("the fixture writes B's hook payload");
    let bound = fixture
        .context
        .session_claude_binding(&name)
        .await
        .expect("B's own hook binds B");
    assert_eq!(bound.claude_session_id, "conversation-b");
}

#[tokio::test]
async fn an_agent_restart_preserves_the_binding_of_the_surviving_tmux_instance() {
    if !tmux_available() {
        eprintln!("tmux not available, skipping");
        return;
    }
    let fixture = binding_fixture("claude-binding-restart").await;
    let name = fixture.session.name().to_string();

    let instance = delivered_instance(&fixture.tmux, &name).await;
    let path = nession_agent::claude_binding::file_for_in(fixture.root.path(), &name, &instance);
    std::fs::write(&path, hook_payload("conversation-a"))
        .expect("the fixture writes the hook payload");

    // The Agent restart shape: a fresh manager over the same tmux Session.
    // The binding survives only if the restarted reader derives the same
    // instance-fenced path the create handed the hook.
    let restarted_tmux = Arc::new(SessionManager::new());
    let restarted = TmuxSessionContext::with_binding_root(
        Arc::clone(&restarted_tmux),
        fixture.root.path().to_path_buf(),
    );
    let bound = restarted
        .session_claude_binding(&name)
        .await
        .expect("the surviving tmux instance keeps its valid binding");
    assert_eq!(bound.claude_session_id, "conversation-a");
    assert_eq!(
        restarted_tmux
            .session_instance_id(&name)
            .await
            .expect("the restart can read the instance identity"),
        instance,
        "the restart resolved the same instance identity the create delivered"
    );

    // The negative half of the criterion: delete that instance, recreate
    // the name, and let the deleted instance's hook write late.
    restarted_tmux.kill_session(&name).await.expect("kill");
    restarted_tmux
        .create_session(&name, 80, 24, "/tmp", &[])
        .await
        .expect("recreate the name");
    std::fs::write(&path, hook_payload("conversation-a-late"))
        .expect("the fixture simulates the deleted instance's late write");
    assert_eq!(
        restarted.session_claude_binding(&name).await,
        None,
        "a deleted instance's late write cannot bind a newer same-name Session"
    );
}

#[tokio::test]
async fn surviving_old_fenced_session_keeps_its_claude_binding() {
    if !tmux_available() {
        eprintln!("tmux not available, skipping");
        return;
    }
    let fixture = binding_fixture("claude-binding-old-marker").await;
    let name = fixture.session.name().to_string();
    let instance = delivered_instance(&fixture.tmux, &name).await;
    fixture
        .tmux
        .env()
        .tmux()
        .ops()
        .set_environment(&name, LEGACY_INSTANCE_ID_ENV, &instance)
        .await
        .expect("set old marker");
    fixture
        .tmux
        .env()
        .tmux()
        .ops()
        .unset_environment(&name, INSTANCE_ID_ENV)
        .await
        .expect("remove new marker");

    let file = nession_agent::claude_binding::file_for_in(fixture.root.path(), &name, &instance);
    std::fs::write(&file, hook_payload("legacy-fenced")).expect("old binding");
    let restarted = TmuxSessionContext::with_binding_root(
        Arc::new(SessionManager::new()),
        fixture.root.path().to_path_buf(),
    );
    assert_eq!(
        restarted
            .session_claude_binding(&name)
            .await
            .expect("old Session binding")
            .claude_session_id,
        "legacy-fenced"
    );
}

#[tokio::test]
async fn a_session_created_before_the_fence_still_reads_its_name_derived_binding() {
    if !tmux_available() {
        eprintln!("tmux not available, skipping");
        return;
    }
    let fixture = binding_fixture("claude-binding-legacy").await;
    let name = fixture.session.name().to_string();

    // A Session created by an Agent that predates #2974 was handed the
    // name-derived path and its hook keeps writing there for the rest of
    // its life. Removing the marker models exactly the input the reader
    // sees for such a Session; the upgrade must not lose a valid binding.
    fixture
        .tmux
        .env()
        .tmux()
        .ops()
        .unset_environment(&name, INSTANCE_ID_ENV)
        .await
        .expect("the fixture can model a pre-fence Session");
    let legacy = nession_agent::claude_binding::legacy_file_for_in(fixture.root.path(), &name);
    std::fs::write(&legacy, hook_payload("conversation-legacy"))
        .expect("the fixture writes the pre-fence hook payload");

    let bound = fixture
        .context
        .session_claude_binding(&name)
        .await
        .expect("a Session created before the fence keeps its valid binding");
    assert_eq!(bound.claude_session_id, "conversation-legacy");

    // SC-06: a pre-log Session was never handed a history path; the
    // history answer is "cannot say", not an empty log it never had.
    assert_eq!(
        fixture.context.session_claude_history(&name).await,
        None,
        "a pre-log session has no history file to read"
    );
}

#[tokio::test]
async fn a_recreated_session_does_not_inherit_the_deleted_sessions_history() {
    // SC-05: the lifecycle log is fenced by the same instance as the
    // current binding (#4664 D5) — a recreated same-name Session reads
    // neither the deleted instance's reports nor its late appends.
    if !tmux_available() {
        eprintln!("tmux not available, skipping");
        return;
    }
    let fixture = binding_fixture("claude-history-recreate").await;
    let name = fixture.session.name().to_string();

    let old_instance = delivered_instance(&fixture.tmux, &name).await;
    let old_history = nession_agent::claude_binding::history_file_for_in(
        fixture.root.path(),
        &name,
        &old_instance,
    );
    std::fs::write(
        &old_history,
        format!(
            "{}\n{}\n",
            hook_payload("conversation-a"),
            hook_payload("conversation-a")
        ),
    )
    .expect("the fixture writes A's history");
    let history = fixture
        .context
        .session_claude_history(&name)
        .await
        .expect("A's own history resolves");
    assert_eq!(history.len(), 2);

    fixture.tmux.kill_session(&name).await.expect("kill A");
    fixture
        .tmux
        .create_session(&name, 80, 24, "/tmp", &[])
        .await
        .expect("recreate B");
    let new_instance = delivered_instance(&fixture.tmux, &name).await;
    assert_ne!(new_instance, old_instance);

    assert_eq!(
        fixture.context.session_claude_history(&name).await,
        Some(Vec::new()),
        "B must not inherit A's reports before B's own hook runs"
    );

    // A late append from the deleted instance's hook stays in A's file.
    std::fs::write(
        &old_history,
        format!("{}\n", hook_payload("conversation-a-late")),
    )
    .expect("the fixture simulates A's delayed hook append");
    assert_eq!(
        fixture.context.session_claude_history(&name).await,
        Some(Vec::new()),
        "a late append from the deleted instance must not reach B"
    );

    let new_history = nession_agent::claude_binding::history_file_for_in(
        fixture.root.path(),
        &name,
        &new_instance,
    );
    std::fs::write(
        &new_history,
        format!("{}\n", hook_payload("conversation-b")),
    )
    .expect("the fixture writes B's history");
    let history = fixture
        .context
        .session_claude_history(&name)
        .await
        .expect("B's own history resolves");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].claude_session_id, "conversation-b");
}

#[tokio::test]
async fn a_fenced_session_ignores_a_stale_pre_fence_file() {
    if !tmux_available() {
        eprintln!("tmux not available, skipping");
        return;
    }
    let fixture = binding_fixture("claude-binding-stale-legacy").await;
    let name = fixture.session.name().to_string();

    // A deleted pre-fence Session of this name left its name-derived file
    // behind — kill_session deliberately does not remove binding files.
    // This is the exact state a new same-name Session must not read.
    let legacy = nession_agent::claude_binding::legacy_file_for_in(fixture.root.path(), &name);
    std::fs::write(&legacy, hook_payload("stale-pre-fence"))
        .expect("the fixture leaves a stale pre-fence file");

    assert_eq!(
        fixture.context.session_claude_binding(&name).await,
        None,
        "a fenced Session must not read a pre-fence file, stale or not"
    );

    // Its own hook's file is still the one that binds it.
    let instance = delivered_instance(&fixture.tmux, &name).await;
    let fenced = nession_agent::claude_binding::file_for_in(fixture.root.path(), &name, &instance);
    std::fs::write(&fenced, hook_payload("conversation-current"))
        .expect("the fixture writes the fenced hook payload");
    let bound = fixture
        .context
        .session_claude_binding(&name)
        .await
        .expect("the fenced file binds the Session");
    assert_eq!(bound.claude_session_id, "conversation-current");
}
