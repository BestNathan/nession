//! Package D concurrency and replay fixtures (#4458 SC-03).
//!
//! These drive the `AgentExtension` boundary directly, because that is where
//! resource locks, request authority and replay identity live. Every fixture
//! is a real repository; a pre-commit hook provides the deterministic hold
//! that makes a race observable instead of timing-dependent.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use anyhow::{ensure, Context, Result};
use async_trait::async_trait;
use nession_common::extension::AgentExtension;
use nession_git::cmd::GitCmd;
use nession_git::{
    context, ContextUnavailable, ExecutionBackend, ExecutionContextResolver, ExecutionToolchain,
    GitAgentExtension, SessionExecution, ToolchainSource,
};
use serde_json::{json, Value};

struct MapResolver(BTreeMap<String, SessionExecution>);

#[async_trait]
impl ExecutionContextResolver for MapResolver {
    async fn resolve(&self, session: &str) -> Result<SessionExecution, ContextUnavailable> {
        self.0.get(session).cloned().ok_or_else(|| {
            ContextUnavailable::new("session_not_found", "No live Session matches this request.")
        })
    }
}

/// Keeps the execution identity but replaces the repository at its path on the
/// second resolution, modelling a checkout rebuilt while the write waited.
struct ReplacingResolver {
    execution: SessionExecution,
    root: PathBuf,
    calls: AtomicUsize,
}

#[async_trait]
impl ExecutionContextResolver for ReplacingResolver {
    async fn resolve(&self, _session: &str) -> Result<SessionExecution, ContextUnavailable> {
        if self.calls.fetch_add(1, Ordering::SeqCst) > 0 {
            replace_repository(&self.root)
                .map_err(|err| ContextUnavailable::new("fixture", err.to_string()))?;
        }
        Ok(self.execution.clone())
    }
}

fn replace_repository(root: &Path) -> Result<()> {
    // Move the old checkout aside instead of deleting its `.git`: Linux
    // filesystems reuse the just-freed inode for the replacement, which would
    // make the physical identity accidentally identical. Keeping the old tree
    // alive guarantees the new worktree/git-dir identity differs.
    let displaced = root.with_extension("replaced");
    std::fs::rename(root, &displaced)?;
    std::fs::create_dir(root)?;
    let out = git_output(root, &["init", "--quiet"])?;
    ensure!(
        out.status.success(),
        "fixture `git init` failed to replace the repo"
    );
    Ok(())
}

/// Answers the first resolution with one directory and every later one with
/// another, modelling a Session whose shell moved while its write waited.
struct SwitchingResolver {
    first: SessionExecution,
    second: SessionExecution,
    calls: AtomicUsize,
}

#[async_trait]
impl ExecutionContextResolver for SwitchingResolver {
    async fn resolve(&self, _session: &str) -> Result<SessionExecution, ContextUnavailable> {
        if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
            Ok(self.first.clone())
        } else {
            Ok(self.second.clone())
        }
    }
}

/// The one authorized execution a fixture Session would resolve to.
fn native(session: &str, instance: &str, workdir: &Path) -> SessionExecution {
    SessionExecution::new(
        session,
        instance,
        "%3",
        Some(4242),
        ExecutionBackend::Native,
        workdir,
        BTreeMap::new(),
        ExecutionToolchain {
            identity: "native-host".to_string(),
            source: ToolchainSource::NativeHost,
        },
    )
}

fn extension(sessions: &[(&str, &Path)]) -> GitAgentExtension {
    let map = sessions
        .iter()
        .map(|(session, path)| {
            (
                (*session).to_string(),
                native(session, &format!("instance-{session}"), path),
            )
        })
        .collect();
    GitAgentExtension::new("git", Arc::new(MapResolver(map)))
}

fn runtime() -> Result<tokio::runtime::Runtime> {
    tokio::runtime::Runtime::new().context("tokio runtime")
}

fn call(ext: &GitAgentExtension, command: &str, payload: Value) -> Result<Value> {
    runtime()?.block_on(async { ext.handle_command(command, payload).await })
}

fn git_output(dir: &Path, args: &[&str]) -> Result<std::process::Output> {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(dir).args(args);
    for var in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_CEILING_DIRECTORIES",
    ] {
        cmd.env_remove(var);
    }
    cmd.output()
        .with_context(|| format!("fixture `git {args:?}` failed to start"))
}

fn git(dir: &Path, args: &[&str]) -> Result<()> {
    let out = git_output(dir, args)?;
    ensure!(
        out.status.success(),
        "fixture `git {args:?}` failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(())
}

fn repo() -> Result<tempfile::TempDir> {
    let dir = tempfile::tempdir().context("tempdir")?;
    git(dir.path(), &["init", "--quiet", "-b", "main"])?;
    git(dir.path(), &["config", "user.email", "test@example.com"])?;
    git(dir.path(), &["config", "user.name", "Test"])?;
    std::fs::write(dir.path().join("a.txt"), "first\n")?;
    git(dir.path(), &["add", "a.txt"])?;
    git(dir.path(), &["commit", "--quiet", "-m", "initial"])?;
    Ok(dir)
}

fn head_count(dir: &Path) -> Result<String> {
    let out = git_output(dir, &["rev-list", "--count", "HEAD"])?;
    ensure!(out.status.success(), "rev-list failed");
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn status_v2(ext: &GitAgentExtension, session: &str) -> Result<Value> {
    call(
        ext,
        "git.status",
        json!({"session": session, "contract_version": 2}),
    )
}

fn stage(ext: &GitAgentExtension, session: &str, path: &str, token: &str) -> Result<Value> {
    call(
        ext,
        "git.stage",
        json!({"session": session, "path": path, "expected_snapshot": token}),
    )
}

fn commit(
    ext: &GitAgentExtension,
    session: &str,
    token: &str,
    message: &str,
    request_id: &str,
) -> Result<Value> {
    runtime()?.block_on(async {
        ext.handle_command(
            "git.create-commit",
            json!({
                "session": session,
                "expected_snapshot": token,
                "message": message,
                "request_id": request_id
            }),
        )
        .await
    })
}

fn staged_token(ext: &GitAgentExtension, session: &str, path: &str) -> Result<String> {
    let reviewed = status_v2(ext, session)?;
    let token = reviewed
        .get("snapshot")
        .and_then(|snapshot| snapshot.get("token"))
        .and_then(Value::as_str)
        .with_context(|| format!("status v2 carries a token: {reviewed}"))?
        .to_string();
    let staged = stage(ext, session, path, &token)?;
    ensure!(
        staged.get("state").and_then(Value::as_str) == Some("ok"),
        "staging failed: {staged}"
    );
    Ok(staged
        .get("snapshot")
        .and_then(|snapshot| snapshot.get("token"))
        .and_then(Value::as_str)
        .context("staged answer carries a token")?
        .to_string())
}

#[cfg(unix)]
fn install_hook(dir: &Path, name: &str, body: &str) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let hooks = dir.join(".git/hooks");
    std::fs::create_dir_all(&hooks)?;
    let path = hooks.join(name);
    let staged = path.with_extension("src");
    std::fs::write(&staged, body)?;
    let status = Command::new("cp").arg(&staged).arg(&path).status()?;
    let _ = std::fs::remove_file(&staged);
    ensure!(status.success(), "installing the hook: cp failed");
    let mut permissions = std::fs::metadata(&path)?.permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&path, permissions)?;
    Ok(())
}

/// Two commits sharing one worktree index are ordered: the second re-reads
/// the precondition after the first released the resource, so it observes the
/// moved HEAD and refuses instead of committing a second time.
#[cfg(unix)]
#[test]
fn concurrent_commits_on_one_worktree_produce_exactly_one_commit() -> Result<()> {
    let dir = repo()?;
    // Hold the commit briefly so both requests are in flight together.
    install_hook(dir.path(), "pre-commit", "#!/bin/sh\nsleep 0.2\nexit 0\n")?;
    std::fs::write(dir.path().join("a.txt"), "committed\n")?;
    let ext = extension(&[("agent:s", dir.path())]);
    let token = staged_token(&ext, "agent:s", "a.txt")?;

    let (first, second) = runtime()?.block_on(async {
        tokio::join!(
            ext.handle_command(
                "git.create-commit",
                json!({"session": "agent:s", "expected_snapshot": token, "message": "feat: one", "request_id": "race-1"})
            ),
            ext.handle_command(
                "git.create-commit",
                json!({"session": "agent:s", "expected_snapshot": token, "message": "feat: two", "request_id": "race-2"})
            ),
        )
    });
    let first = first?;
    let second = second?;

    let states = [&first["state"], &second["state"]];
    let ok = states
        .iter()
        .filter(|state| state.as_str() == Some("ok"))
        .count();
    let stale = states
        .iter()
        .filter(|state| state.as_str() == Some("repository_changed"))
        .count();
    assert_eq!(ok, 1, "exactly one race winner: {first} / {second}");
    assert_eq!(
        stale, 1,
        "the loser must observe the moved precondition, not fail blindly: {first} / {second}"
    );
    assert_eq!(
        head_count(dir.path())?,
        "2",
        "one commit was created, not two"
    );
    Ok(())
}

/// Two independent repositories are different resources: neither waits for the
/// other, and both writes succeed.
#[test]
fn distinct_repositories_do_not_collide() -> Result<()> {
    let first = repo()?;
    let second = repo()?;
    std::fs::write(first.path().join("a.txt"), "first repo\n")?;
    std::fs::write(second.path().join("a.txt"), "second repo\n")?;
    let ext = extension(&[("agent:a", first.path()), ("agent:b", second.path())]);

    let first_token = staged_token(&ext, "agent:a", "a.txt")?;
    let second_token = staged_token(&ext, "agent:b", "a.txt")?;

    let (a, b) = runtime()?.block_on(async {
        tokio::join!(
            ext.handle_command(
                "git.create-commit",
                json!({"session": "agent:a", "expected_snapshot": first_token, "message": "feat: a", "request_id": "repo-a"})
            ),
            ext.handle_command(
                "git.create-commit",
                json!({"session": "agent:b", "expected_snapshot": second_token, "message": "feat: b", "request_id": "repo-b"})
            ),
        )
    });
    let a = a?;
    let b = b?;
    assert_eq!(a["state"], "ok", "first repository committed: {a:?}");
    assert_eq!(b["state"], "ok", "second repository committed: {b:?}");
    assert_eq!(head_count(first.path())?, "2");
    assert_eq!(head_count(second.path())?, "2");
    Ok(())
}

/// An execution that still resolves but now names a different physical
/// repository (same path, replaced checkout) is a stale precondition: the
/// write must not be applied against the resource the user did not review.
#[test]
fn a_repository_replaced_while_waiting_is_a_stale_precondition() -> Result<()> {
    let dir = repo()?;
    std::fs::write(dir.path().join("a.txt"), "reviewed\n")?;
    let cmd = GitCmd::new("git", dir.path());
    let reviewed =
        runtime()?.block_on(async { nession_git::snapshot::read(&cmd, dir.path()).await })?;
    let token = reviewed.snapshot.token;

    let ext = GitAgentExtension::new(
        "git",
        Arc::new(ReplacingResolver {
            execution: native("agent:s", "instance-1", dir.path()),
            root: dir.path().to_path_buf(),
            calls: AtomicUsize::new(0),
        }),
    );

    let response = stage(&ext, "agent:s", "a.txt", &token)?;
    assert_eq!(response["state"], "refused", "got {response}");
    assert!(
        response["message"]
            .as_str()
            .unwrap_or_default()
            .contains("repository changed while this write waited"),
        "the refusal must name the stale repository: {response}"
    );
    Ok(())
}

/// Linked worktrees share the ref/object store but have independent indexes:
/// the commit lock is shared (ordering), the index lock is not (no false
/// collision), and both commits can complete.
#[test]
fn linked_worktrees_share_commit_ordering_but_not_index_identity() -> Result<()> {
    let main = repo()?;
    let other = tempfile::tempdir()?;
    let linked = other.path().join("linked");
    let linked_arg = linked.to_str().context("linked path is UTF-8")?;
    git(
        main.path(),
        &["worktree", "add", "--quiet", "-b", "second", linked_arg],
    )?;

    let main_dirs = runtime()?
        .block_on(async { context::probe_directories(&GitCmd::new("git", main.path())).await })?
        .context("the main worktree resolves")?;
    let linked_dirs = runtime()?
        .block_on(async { context::probe_directories(&GitCmd::new("git", &linked)).await })?
        .context("the linked worktree resolves")?;
    assert_eq!(
        main_dirs.resource.common_git_dir, linked_dirs.resource.common_git_dir,
        "commits in linked worktrees share the common dir resource"
    );
    assert_ne!(
        main_dirs.resource.lock_key(),
        linked_dirs.resource.lock_key(),
        "each worktree has its own index resource"
    );
    assert_ne!(main_dirs.resource.index, linked_dirs.resource.index);

    std::fs::write(main.path().join("a.txt"), "main worktree\n")?;
    std::fs::write(linked.join("a.txt"), "linked worktree\n")?;
    let ext = extension(&[("agent:main", main.path()), ("agent:linked", &linked)]);
    let main_token = staged_token(&ext, "agent:main", "a.txt")?;
    let linked_token = staged_token(&ext, "agent:linked", "a.txt")?;

    let (a, b) = runtime()?.block_on(async {
        tokio::join!(
            ext.handle_command(
                "git.create-commit",
                json!({"session": "agent:main", "expected_snapshot": main_token, "message": "feat: main", "request_id": "linked-main"})
            ),
            ext.handle_command(
                "git.create-commit",
                json!({"session": "agent:linked", "expected_snapshot": linked_token, "message": "feat: linked", "request_id": "linked-second"})
            ),
        )
    });
    let a = a?;
    let b = b?;
    assert_eq!(a["state"], "ok", "main worktree committed: {a:?}");
    assert_eq!(b["state"], "ok", "linked worktree committed: {b:?}");
    assert_eq!(head_count(main.path())?, "2");
    assert_eq!(head_count(&linked)?, "2");
    Ok(())
}

/// Reusing a request id for a different message is refused: it is neither a
/// replay of the first answer nor a second commit.
#[test]
fn a_mismatched_request_id_is_refused() -> Result<()> {
    let dir = repo()?;
    std::fs::write(dir.path().join("a.txt"), "first commit\n")?;
    let ext = extension(&[("agent:s", dir.path())]);
    let token = staged_token(&ext, "agent:s", "a.txt")?;
    let first = commit(&ext, "agent:s", &token, "feat: first", "same-id")?;
    assert_eq!(first["state"], "ok", "got {first}");

    // A new reviewed state with a different message under the same id.
    std::fs::write(dir.path().join("b.txt"), "second\n")?;
    let second_token = staged_token(&ext, "agent:s", "b.txt")?;
    let second = commit(&ext, "agent:s", &second_token, "feat: second", "same-id")?;
    assert_eq!(second["state"], "refused", "got {second}");
    assert!(
        second["message"]
            .as_str()
            .unwrap_or_default()
            .contains("different commit request"),
        "the refusal must name the reused identity: {second}"
    );
    assert_eq!(head_count(dir.path())?, "2", "no second commit was created");
    Ok(())
}

/// The reviewed snapshot is part of the request fingerprint even when the
/// message is identical: a refreshed review is a different intent.
#[test]
fn the_same_id_with_a_different_reviewed_snapshot_is_refused() -> Result<()> {
    let dir = repo()?;
    std::fs::write(dir.path().join("a.txt"), "first commit\n")?;
    let ext = extension(&[("agent:s", dir.path())]);
    let token = staged_token(&ext, "agent:s", "a.txt")?;
    let first = commit(&ext, "agent:s", &token, "feat: same message", "snapshot-id")?;
    assert_eq!(first["state"], "ok", "got {first}");

    std::fs::write(dir.path().join("b.txt"), "second\n")?;
    let second_token = staged_token(&ext, "agent:s", "b.txt")?;
    let second = commit(
        &ext,
        "agent:s",
        &second_token,
        "feat: same message",
        "snapshot-id",
    )?;
    assert_eq!(second["state"], "refused", "got {second}");
    assert_eq!(head_count(dir.path())?, "2");
    Ok(())
}

/// After a restart or eviction the remembered answer is gone. A retry must not
/// create a second commit: it re-reads the repository, sees the moved state and
/// refuses. No durable replay database is introduced.
#[test]
fn a_restart_does_not_replay_a_commit_blindly() -> Result<()> {
    let dir = repo()?;
    std::fs::write(dir.path().join("a.txt"), "committed\n")?;
    let ext = extension(&[("agent:s", dir.path())]);
    let token = staged_token(&ext, "agent:s", "a.txt")?;
    let first = commit(&ext, "agent:s", &token, "feat: once", "restart-id")?;
    assert_eq!(first["state"], "ok", "got {first}");

    // A fresh extension is the restart/eviction state: the replay map is empty.
    let restarted = extension(&[("agent:s", dir.path())]);
    let retry = commit(&restarted, "agent:s", &token, "feat: once", "restart-id")?;
    assert_eq!(
        retry["state"], "repository_changed",
        "a retry after restart must observe the moved state: {retry}"
    );
    assert_eq!(
        head_count(dir.path())?,
        "2",
        "the retry must not create a second commit"
    );
    Ok(())
}

#[test]
fn request_id_bounds_are_enforced_before_any_git_work() -> Result<()> {
    let dir = repo()?;
    let ext = extension(&[("agent:s", dir.path())]);

    let empty = commit(&ext, "agent:s", "whatever", "feat: x", "")?;
    assert_eq!(empty["state"], "refused", "got {empty}");

    let oversized = "x".repeat(257);
    let long = commit(&ext, "agent:s", "whatever", "feat: x", &oversized)?;
    assert_eq!(long["state"], "refused", "got {long}");

    let control = commit(&ext, "agent:s", "whatever", "feat: x", "id\twith\tcontrol")?;
    assert_eq!(control["state"], "refused", "got {control}");
    Ok(())
}

/// A Session whose repository moves while its write waits for the resource is
/// refused after the lock is acquired, not mutated against a stale target.
#[test]
fn a_mutation_revalidates_the_session_context_after_locking() -> Result<()> {
    let first = repo()?;
    let second = repo()?;
    std::fs::write(first.path().join("a.txt"), "reviewed in the first repo\n")?;

    let first_cmd = GitCmd::new("git", first.path());
    let reviewed = runtime()?
        .block_on(async { nession_git::snapshot::read(&first_cmd, first.path()).await })?;
    let token = reviewed.snapshot.token;

    let ext = GitAgentExtension::new(
        "git",
        Arc::new(SwitchingResolver {
            first: native("agent:s", "instance-first", first.path()),
            second: native("agent:s", "instance-second", second.path()),
            calls: AtomicUsize::new(0),
        }),
    );

    let response = stage(&ext, "agent:s", "a.txt", &token)?;
    assert_eq!(response["state"], "unavailable", "got {response}");
    assert_eq!(
        response["reason"], "execution_context_changed",
        "the #4457 execution contract owns the stale-authority answer: {response}"
    );
    let after = runtime()?
        .block_on(async { nession_git::snapshot::read(&first_cmd, first.path()).await })?;
    assert_eq!(
        after.snapshot.token, token,
        "the first repository must be untouched"
    );
    Ok(())
}
