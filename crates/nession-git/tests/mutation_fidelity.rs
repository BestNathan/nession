//! Package D real-Git fixtures: pathname fidelity and write preconditions
//! (#4458 SC-01, SC-02).
//!
//! Every assertion runs against a temporary repository built by Git itself.
//! The unit tests in `status.rs`/`snapshot.rs` prove the parsers; these prove
//! that the capability, end to end, targets the exact path a person reviewed
//! and refuses when the reviewed state moved.
//!
//! Fixture setup shells out to `git` directly. That is confined to this file
//! and is repository construction, not an invocation path the product reaches.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{ensure, Context, Result};
use nession_git::cmd::GitCmd;
use nession_git::mutate::{self, MutationFailure};
use nession_git::snapshot::{self, SnapshotState};
use nession_git::status;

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

/// Run a read whose path arguments must be literal (`*`, `?`, `[` are common
/// in the filenames under test).
fn git_literal(dir: &Path, args: &[&str]) -> Result<std::process::Output> {
    let mut full = vec!["--literal-pathspecs"];
    full.extend_from_slice(args);
    git_output(dir, &full)
}

fn repo() -> Result<tempfile::TempDir> {
    let dir = tempfile::tempdir().context("tempdir")?;
    git(dir.path(), &["init", "--quiet", "-b", "main"])?;
    git(dir.path(), &["config", "user.email", "test@example.com"])?;
    git(dir.path(), &["config", "user.name", "Test"])?;
    std::fs::write(dir.path().join("tracked.txt"), "first\n").context("write tracked.txt")?;
    git(dir.path(), &["add", "tracked.txt"])?;
    git(dir.path(), &["commit", "--quiet", "-m", "initial"])?;
    Ok(dir)
}

fn runtime() -> Result<tokio::runtime::Runtime> {
    tokio::runtime::Runtime::new().context("tokio runtime")
}

fn state(cmd: &GitCmd, root: &Path) -> Result<SnapshotState> {
    runtime()?.block_on(async { snapshot::read(cmd, root).await })
}

/// The index entries for one literal path, as `<mode> <oid> <stage>\t<path>`.
fn index_entry(root: &Path, path: &str) -> Result<Option<String>> {
    let out = git_literal(root, &["ls-files", "--stage", "-z", "--", path])?;
    ensure!(out.status.success(), "ls-files failed");
    if out.stdout.is_empty() {
        return Ok(None);
    }
    let text = String::from_utf8(out.stdout).context("index entry is UTF-8")?;
    let records: Vec<&str> = text
        .split('\0')
        .filter(|record| !record.is_empty())
        .collect();
    ensure!(
        records.len() == 1,
        "expected one index entry for {path:?}, got {records:?}"
    );
    Ok(Some(
        records
            .first()
            .context("the index answered with an entry")?
            .to_string(),
    ))
}

// ── SC-01: pathname fidelity ────────────────────────────────────────────

/// Names that a whitespace-splitting parser, a shell, or a pathspec matcher
/// could each turn into a different file.
fn awkward_names() -> Vec<&'static str> {
    vec![
        "a file with spaces.txt",
        "line\nbreak.txt",
        "文档 笔记.md",
        "-leading-dash.txt",
        "star*name?.txt",
        "bracket[0].txt",
        "tab\tname.txt",
        " leading.txt",
        "trailing.txt ",
    ]
}

#[test]
fn awkward_paths_round_trip_and_stage_the_exact_file() -> Result<()> {
    let dir = repo()?;
    let root = std::fs::canonicalize(dir.path())?;
    let nested = root.join("sub");
    std::fs::create_dir(&nested)?;
    std::fs::write(nested.join("nested.txt"), "root-relative\n")?;

    let names = awkward_names();
    for name in &names {
        std::fs::write(root.join(name), format!("content for {name}\n"))?;
    }

    // Every read/mutation goes through a command bound to a *nested* directory
    // — the Session-cwd shape that used to resolve path arguments wrongly.
    let cmd = GitCmd::new("git", &nested);

    for name in &names {
        let reviewed = state(&cmd, &root)?;
        assert!(
            reviewed.status.untracked.iter().any(|path| path == name),
            "{name:?} must round-trip through status, got {:?}",
            reviewed.status.untracked
        );
        runtime()?
            .block_on(async { mutate::stage(&cmd, &root, name, &reviewed.snapshot.token).await })
            .expect("staging an awkward path succeeds");
        let entry = index_entry(&root, name)?.with_context(|| format!("{name:?} was staged"))?;
        assert!(
            entry.ends_with(&format!("\t{name}")),
            "the exact path must be in the index, got {entry:?}"
        );
        assert_eq!(
            std::fs::read_to_string(root.join(name))?,
            format!("content for {name}\n"),
            "staging must not alter worktree bytes"
        );
    }

    // The nested path itself: a root-level file with the same basename must not
    // be the one that moves.
    std::fs::write(root.join("nested.txt"), "root sibling\n")?;
    std::fs::write(nested.join("nested.txt"), "nested changed\n")?;
    let reviewed = state(&cmd, &root)?;
    assert!(
        reviewed
            .status
            .untracked
            .iter()
            .any(|path| path == "sub/nested.txt"),
        "status must be root-relative even from a nested cwd: {:?}",
        reviewed.status.untracked
    );
    runtime()?
        .block_on(async {
            mutate::stage(&cmd, &root, "sub/nested.txt", &reviewed.snapshot.token).await
        })
        .expect("staging the nested path succeeds");
    assert!(
        index_entry(&root, "sub/nested.txt")?.is_some(),
        "the nested path is staged"
    );
    assert!(
        index_entry(&root, "nested.txt")?.is_none(),
        "the same-named root path must not be staged"
    );
    Ok(())
}

#[test]
fn a_staged_rename_round_trips_and_unstages_both_halves() -> Result<()> {
    let dir = repo()?;
    let root = std::fs::canonicalize(dir.path())?;
    std::fs::write(root.join("old name.txt"), "rename me\n")?;
    git(&root, &["add", "--", "old name.txt"])?;
    git(&root, &["commit", "--quiet", "-m", "add old"])?;
    git(&root, &["mv", "--", "old name.txt", "new name.txt"])?;

    let cmd = GitCmd::new("git", &root);
    let reviewed = state(&cmd, &root)?;
    let row = reviewed
        .status
        .modified
        .iter()
        .find(|file| file.path == "new name.txt")
        .context("the rename row is listed")?;
    assert_eq!(row.original_path.as_deref(), Some("old name.txt"));
    assert_eq!(row.kind, nession_git::ChangeKind::Renamed);

    runtime()?
        .block_on(async {
            mutate::unstage(&cmd, &root, "new name.txt", &reviewed.snapshot.token).await
        })
        .expect("unstaging the rename succeeds");

    assert_eq!(
        std::fs::read_to_string(root.join("new name.txt"))?,
        "rename me\n",
        "unstage must preserve the worktree bytes"
    );
    let after = state(&cmd, &root)?;
    assert!(
        after
            .status
            .modified
            .iter()
            .all(|file| file.path != "new name.txt" || !file.staged),
        "the rename must no longer be staged: {:?}",
        after.status.modified
    );
    assert!(
        index_entry(&root, "old name.txt")?.is_some(),
        "the rename source entry is restored in the index"
    );
    assert!(
        after
            .status
            .modified
            .iter()
            .all(|file| file.path != "old name.txt" || !file.staged),
        "the source deletion is no longer staged: {:?}",
        after.status.modified
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_non_utf8_path_fails_explicitly_before_any_mutation() -> Result<()> {
    use std::os::unix::ffi::OsStringExt;

    let dir = repo()?;
    let root = std::fs::canonicalize(dir.path())?;

    // macOS filesystems reject non-UTF-8 names at the syscall, but Git's index
    // can still carry one — and that is exactly the case the parser must
    // refuse instead of aliasing to U+FFFD. Add the entry through the index so
    // the fixture works on both Linux and macOS.
    let blob = git_output(&root, &["hash-object", "-w", "tracked.txt"])?;
    ensure!(blob.status.success(), "hash-object failed");
    let oid = String::from_utf8_lossy(&blob.stdout).trim().to_string();
    let mut entry = format!("100644,{oid},").into_bytes();
    entry.extend_from_slice(b"bad\xffname.txt");
    let update = Command::new("git")
        .arg("-C")
        .arg(&root)
        .args(["update-index", "--add", "--cacheinfo"])
        .arg(std::ffi::OsString::from_vec(entry))
        .output()
        .context("update-index with a non-UTF-8 path")?;
    ensure!(
        update.status.success(),
        "the fixture must index the non-UTF-8 path: {}",
        String::from_utf8_lossy(&update.stderr)
    );

    let cmd = GitCmd::new("git", &root);
    let error = state(&cmd, &root).expect_err("a non-UTF-8 path cannot be represented safely");
    assert!(
        error.to_string().contains("not valid UTF-8"),
        "the failure must be explicit, got: {error}"
    );

    // The parser itself refuses too, so no caller can bypass the snapshot.
    let raw = git_literal(&root, &["status", "--porcelain=v2", "--branch", "-z"])?;
    assert!(raw.status.success());
    let parse_error = status::parse(&raw.stdout).expect_err("the parser must refuse the stream");
    assert!(parse_error.to_string().contains("not valid UTF-8"));
    Ok(())
}

#[test]
fn escaping_paths_are_refused_without_touching_the_repository() -> Result<()> {
    let dir = repo()?;
    let root = std::fs::canonicalize(dir.path())?;
    std::fs::write(root.join("tracked.txt"), "changed\n")?;
    let cmd = GitCmd::new("git", &root);
    let reviewed = state(&cmd, &root)?;

    for bad in ["../outside.txt", "/etc/passwd", "sub/../../outside.txt"] {
        let outcome = runtime()?
            .block_on(async { mutate::stage(&cmd, &root, bad, &reviewed.snapshot.token).await });
        match outcome {
            Err(MutationFailure::Refused(message)) => {
                assert!(!message.is_empty(), "a refusal must explain itself");
            }
            other => panic!("expected `{bad}` to be refused, got {other:?}"),
        }
    }

    let after = state(&cmd, &root)?;
    assert_eq!(
        reviewed.snapshot.token, after.snapshot.token,
        "no refused request may change the repository"
    );
    assert!(index_entry(&root, "tracked.txt")?.is_some());
    let staged = git_literal(&root, &["diff", "--cached", "--name-only", "-z"])?;
    assert!(
        staged.stdout.is_empty(),
        "nothing may be staged by a refused path"
    );
    Ok(())
}

// ── SC-02: reviewed state and post-attempt truth ────────────────────────

#[test]
fn a_moved_head_cannot_authorize_staging() -> Result<()> {
    let dir = repo()?;
    let root = std::fs::canonicalize(dir.path())?;
    std::fs::write(root.join("tracked.txt"), "changed\n")?;
    let cmd = GitCmd::new("git", &root);
    let reviewed = state(&cmd, &root)?;

    // A terminal-side commit after review.
    git(&root, &["commit", "--quiet", "-am", "external"])?;

    match runtime()?.block_on(async {
        mutate::stage(&cmd, &root, "tracked.txt", &reviewed.snapshot.token).await
    }) {
        Err(MutationFailure::RepositoryChanged(state)) => {
            assert_ne!(state.snapshot.head, reviewed.snapshot.head);
        }
        other => panic!("expected a stale-review refusal, got {other:?}"),
    }
    let entry = index_entry(&root, "tracked.txt")?.context("tracked.txt is tracked")?;
    let after = state(&cmd, &root)?;
    assert!(
        after
            .status
            .modified
            .iter()
            .all(|file| file.path != "tracked.txt" || !file.staged),
        "the index must be untouched"
    );
    assert!(!entry.is_empty());
    Ok(())
}

#[test]
fn an_external_index_change_cannot_authorize_a_commit() -> Result<()> {
    let dir = repo()?;
    let root = std::fs::canonicalize(dir.path())?;
    let cmd = GitCmd::new("git", &root);

    std::fs::write(root.join("tracked.txt"), "staged\n")?;
    let before_stage = state(&cmd, &root)?;
    runtime()?
        .block_on(async {
            mutate::stage(&cmd, &root, "tracked.txt", &before_stage.snapshot.token).await
        })
        .expect("staging the reviewed file succeeds");
    let reviewed = state(&cmd, &root)?;

    // The user stages something else in the Terminal before confirming.
    std::fs::write(root.join("side.txt"), "side\n")?;
    git(&root, &["add", "side.txt"])?;

    match runtime()?.block_on(async {
        mutate::create_commit(&cmd, &root, "feat: change", &reviewed.snapshot.token).await
    }) {
        Err(MutationFailure::RepositoryChanged(state)) => {
            assert!(state
                .status
                .modified
                .iter()
                .any(|file| file.path == "side.txt"));
        }
        other => panic!("expected a stale-index refusal, got {other:?}"),
    }
    let head = git_output(&root, &["rev-parse", "HEAD"])?;
    let after = state(&cmd, &root)?;
    assert_eq!(
        Some(String::from_utf8_lossy(&head.stdout).trim().to_string()),
        after.snapshot.head,
        "no commit may be created from a stale review"
    );
    Ok(())
}

#[test]
fn a_same_size_edit_with_a_restored_mtime_cannot_authorize_staging() -> Result<()> {
    let dir = repo()?;
    let root = std::fs::canonicalize(dir.path())?;
    let path = root.join("tracked.txt");
    std::fs::write(&path, "one\n")?;
    let cmd = GitCmd::new("git", &root);
    let reviewed = state(&cmd, &root)?;

    let metadata = std::fs::metadata(&path)?;
    let modified = metadata.modified()?;
    let len = metadata.len();
    // Same size, different bytes, original mtime restored.
    std::fs::write(&path, "two\n")?;
    assert_eq!(std::fs::metadata(&path)?.len(), len);
    std::fs::File::options()
        .write(true)
        .open(&path)?
        .set_modified(modified)?;
    assert_eq!(std::fs::metadata(&path)?.modified()?, modified);

    match runtime()?.block_on(async {
        mutate::stage(&cmd, &root, "tracked.txt", &reviewed.snapshot.token).await
    }) {
        Err(MutationFailure::RepositoryChanged(_)) => {}
        other => panic!("metadata-only identity would have accepted this: {other:?}"),
    }
    let after = state(&cmd, &root)?;
    assert!(
        after
            .status
            .modified
            .iter()
            .all(|file| file.path != "tracked.txt" || !file.staged),
        "the index must be untouched"
    );
    Ok(())
}

/// Install an executable through a child process (`cp`), so a concurrent test
/// that forks while the file is being written cannot inherit a write
/// descriptor and fail `exec` with `ETXTBSY` (#3504).
#[cfg(unix)]
fn install_script(path: &Path, body: &str) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let staged = path.with_extension("src");
    std::fs::write(&staged, body)?;
    let status = Command::new("cp").arg(&staged).arg(path).status()?;
    let _ = std::fs::remove_file(&staged);
    ensure!(status.success(), "installing the script: cp failed");
    let mut permissions = std::fs::metadata(path)?.permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(path, permissions)?;
    Ok(())
}

#[cfg(unix)]
fn real_git() -> Result<PathBuf> {
    let out = Command::new("sh")
        .args(["-c", "command -v git"])
        .output()
        .context("resolving git")?;
    ensure!(out.status.success(), "git is installed");
    Ok(PathBuf::from(String::from_utf8(out.stdout)?.trim()))
}

/// A wrapper that changes the target *at the barrier between the check and
/// `git add`, then runs the real command. This is the external Terminal-side
/// edit the capability cannot lock against; the answer must not claim success.
#[cfg(unix)]
#[test]
fn a_worktree_change_at_the_stage_barrier_is_reported_as_unknown() -> Result<()> {
    let dir = repo()?;
    let root = std::fs::canonicalize(dir.path())?;
    std::fs::write(root.join("target.txt"), "reviewed\n")?;

    let wrapper = root.join("git-wrapper");
    let real = real_git()?;
    let target = root.join("target.txt");
    let script = format!(
        "#!/bin/sh\nfor arg in \"$@\"; do\n  if [ \"$arg\" = \"add\" ]; then\n    \
         printf 'changed at the barrier\\n' >> '{}'\n  fi\ndone\nexec '{}' \"$@\"\n",
        target.display(),
        real.display()
    );
    install_script(&wrapper, &script)?;

    let cmd = GitCmd::new(wrapper.to_string_lossy(), &root);
    let reviewed = state(&cmd, &root)?;
    match runtime()?.block_on(async {
        mutate::stage(&cmd, &root, "target.txt", &reviewed.snapshot.token).await
    }) {
        Err(MutationFailure::ExternalChange { message, state }) => {
            assert!(
                message.contains("changed while it was being staged")
                    || message.contains("still reported as unstaged"),
                "the answer must say the outcome is uncertain, got: {message}"
            );
            assert!(state.is_some(), "the actual post-attempt state is returned");
        }
        other => panic!("a concurrent edit must not produce success, got {other:?}"),
    }
    Ok(())
}

/// The commit twin: a hook stages an extra file *during* the commit, so the
/// committed tree is not exactly the reviewed index. The command did run, so
/// the answer is a failure that carries the real post-state, not `ok`.
#[cfg(unix)]
#[test]
fn an_index_change_at_the_commit_barrier_is_reported_as_unknown() -> Result<()> {
    let dir = repo()?;
    let root = std::fs::canonicalize(dir.path())?;
    let hooks = root.join(".git/hooks");
    std::fs::create_dir_all(&hooks)?;
    install_script(
        &hooks.join("pre-commit"),
        "#!/bin/sh\necho side > side.txt\ngit add side.txt\nexit 0\n",
    )?;

    let cmd = GitCmd::new("git", &root);
    std::fs::write(root.join("tracked.txt"), "committed\n")?;
    let before_stage = state(&cmd, &root)?;
    runtime()?
        .block_on(async {
            mutate::stage(&cmd, &root, "tracked.txt", &before_stage.snapshot.token).await
        })
        .expect("staging the reviewed file succeeds");
    let reviewed = state(&cmd, &root)?; // clean index after staging, side.txt not yet present

    match runtime()?.block_on(async {
        mutate::create_commit(&cmd, &root, "feat: barrier", &reviewed.snapshot.token).await
    }) {
        Err(MutationFailure::ExternalChange { message, state }) => {
            assert!(
                message.contains("index changed while it ran"),
                "the answer must say the commit may not match the review, got: {message}"
            );
            let state = state.context("the actual post-attempt state is returned")?;
            let head = state.snapshot.head.context("HEAD moved")?;
            let committed = git_output(&root, &["rev-parse", "HEAD"])?;
            assert_eq!(
                String::from_utf8_lossy(&committed.stdout).trim(),
                head,
                "the returned state names the actual (possibly divergent) commit"
            );
        }
        other => panic!("a barrier index change must not produce success, got {other:?}"),
    }
    Ok(())
}

/// A `2 RM` row is a rename already recorded in the index plus an unstaged
/// modification of the new half. Staging that row must stage the named path
/// only; adding the absent source as an `add` pathspec would fail.
#[test]
fn staging_the_unstaged_half_of_a_staged_rename_succeeds() -> Result<()> {
    let dir = repo()?;
    let root = std::fs::canonicalize(dir.path())?;
    std::fs::write(root.join("old name.txt"), "original\n")?;
    git(&root, &["add", "--", "old name.txt"])?;
    git(&root, &["commit", "--quiet", "-m", "add old"])?;
    git(&root, &["mv", "--", "old name.txt", "new name.txt"])?;
    std::fs::write(root.join("new name.txt"), "modified after rename\n")?;

    let cmd = GitCmd::new("git", &root);
    let reviewed = state(&cmd, &root)?;
    let row = reviewed
        .status
        .modified
        .iter()
        .find(|file| file.path == "new name.txt")
        .context("the rename row is listed")?;
    assert_eq!(row.kind, nession_git::ChangeKind::Renamed);
    assert_eq!(row.original_path.as_deref(), Some("old name.txt"));
    assert!(row.unstaged, "the new half has an unstaged modification");

    let after = runtime()?
        .block_on(async {
            mutate::stage(&cmd, &root, "new name.txt", &reviewed.snapshot.token).await
        })
        .expect("staging the unstaged half of a staged rename must succeed");
    let row = after
        .status
        .modified
        .iter()
        .find(|file| file.path == "new name.txt")
        .context("the rename row is still listed")?;
    assert!(row.staged);
    assert!(!row.unstaged);
    assert!(
        index_entry(&root, "new name.txt")?.is_some(),
        "the new half is in the index"
    );
    assert!(
        index_entry(&root, "old name.txt")?.is_none(),
        "the rename source deletion remains recorded, not resurrected"
    );
    Ok(())
}

/// A staged deletion is a staged state with no stage-0 index entry; unstage
/// must restore the HEAD entry rather than refuse "nothing staged".
#[test]
fn a_staged_deletion_can_be_unstaged() -> Result<()> {
    let dir = repo()?;
    let root = std::fs::canonicalize(dir.path())?;
    std::fs::remove_file(root.join("tracked.txt"))?;
    let cmd = GitCmd::new("git", &root);
    let reviewed = state(&cmd, &root)?;
    let staged = runtime()?
        .block_on(async {
            mutate::stage(&cmd, &root, "tracked.txt", &reviewed.snapshot.token).await
        })
        .expect("a reviewed deletion is stageable");
    assert!(index_entry(&root, "tracked.txt")?.is_none());

    let after = runtime()?
        .block_on(async {
            mutate::unstage(&cmd, &root, "tracked.txt", &staged.snapshot.token).await
        })
        .expect("a staged deletion is unstageable");
    assert!(
        !root.join("tracked.txt").exists(),
        "unstage must not restore the worktree file"
    );
    assert!(
        index_entry(&root, "tracked.txt")?.is_some(),
        "the HEAD entry is restored in the index"
    );
    assert!(
        after
            .status
            .modified
            .iter()
            .all(|file| file.path != "tracked.txt" || !file.staged),
        "the deletion is no longer staged: {:?}",
        after.status.modified
    );
    Ok(())
}

/// Names that differ only in leading/trailing whitespace are different files;
/// the operation must target the exact one the client named.
#[test]
fn a_trailing_whitespace_name_targets_the_exact_file() -> Result<()> {
    let dir = repo()?;
    let root = std::fs::canonicalize(dir.path())?;
    std::fs::write(root.join("notes.md"), "sibling\n")?;
    std::fs::write(root.join("notes.md\n"), "target\n")?;

    let cmd = GitCmd::new("git", &root);
    let reviewed = state(&cmd, &root)?;
    assert!(reviewed
        .status
        .untracked
        .iter()
        .any(|path| path == "notes.md"));
    assert!(reviewed
        .status
        .untracked
        .iter()
        .any(|path| path == "notes.md\n"));

    runtime()?
        .block_on(async {
            mutate::stage(&cmd, &root, "notes.md\n", &reviewed.snapshot.token).await
        })
        .expect("the trailing-newline name is stageable");
    assert!(
        index_entry(&root, "notes.md\n")?.is_some(),
        "the exact trailing-whitespace path is staged"
    );
    assert!(
        index_entry(&root, "notes.md")?.is_none(),
        "the sibling must not be staged"
    );
    assert_eq!(std::fs::read_to_string(root.join("notes.md"))?, "sibling\n");
    Ok(())
}

#[test]
fn a_staged_deletion_is_a_reviewed_state_and_targets_the_exact_path() -> Result<()> {
    let dir = repo()?;
    let root = std::fs::canonicalize(dir.path())?;
    std::fs::remove_file(root.join("tracked.txt"))?;
    let cmd = GitCmd::new("git", &root);
    let reviewed = state(&cmd, &root)?;
    let row = reviewed
        .status
        .modified
        .iter()
        .find(|file| file.path == "tracked.txt")
        .context("the deletion is listed")?;
    assert_eq!(row.kind, nession_git::ChangeKind::Deleted);
    assert!(row.unstaged);

    let after = runtime()?
        .block_on(async {
            mutate::stage(&cmd, &root, "tracked.txt", &reviewed.snapshot.token).await
        })
        .expect("a reviewed deletion is stageable");
    let row = after
        .status
        .modified
        .iter()
        .find(|file| file.path == "tracked.txt")
        .context("the staged deletion is still listed")?;
    assert!(row.staged);
    assert!(!row.unstaged);
    assert!(!root.join("tracked.txt").exists());
    Ok(())
}

/// An external commit between the reviewed HEAD and ours makes the new HEAD a
/// commit on an unreviewed base. The command ran, but the answer must not
/// claim it as this request's success.
#[cfg(unix)]
#[test]
fn an_external_commit_at_the_commit_barrier_is_reported_as_unknown() -> Result<()> {
    let dir = repo()?;
    let root = std::fs::canonicalize(dir.path())?;
    std::fs::write(root.join("tracked.txt"), "committed\n")?;

    let wrapper = root.join("git-wrapper");
    let real = real_git()?;
    // Move the branch ref to a new commit without touching the index: the
    // staged change must still be there when our commit runs. A plain
    // `git commit` in the wrapper would commit our staged change itself and
    // leave nothing for the request under test.
    let script = format!(
        "#!/bin/sh\nfor arg in \"$@\"; do\n  if [ \"$arg\" = \"commit\" ]; then\n    \
         external=$('{real}' -C '{root}' commit-tree 'HEAD^{{tree}}' -p HEAD -m external)\n    \
         '{real}' -C '{root}' update-ref HEAD \"$external\"\n    break\n  fi\ndone\n\
         exec '{real}' \"$@\"\n",
        real = real.display(),
        root = root.display()
    );
    install_script(&wrapper, &script)?;

    let cmd = GitCmd::new(wrapper.to_string_lossy(), &root);
    let before_stage = state(&cmd, &root)?;
    runtime()?
        .block_on(async {
            mutate::stage(&cmd, &root, "tracked.txt", &before_stage.snapshot.token).await
        })
        .expect("staging succeeds");
    let reviewed = state(&cmd, &root)?;
    let reviewed_head = reviewed.snapshot.head.clone();

    match runtime()?.block_on(async {
        mutate::create_commit(&cmd, &root, "feat: ours", &reviewed.snapshot.token).await
    }) {
        Err(MutationFailure::ExternalChange { message, state }) => {
            assert!(
                message.contains("not a single commit on the reviewed HEAD"),
                "the answer must name the unreviewed base, got: {message}"
            );
            let state = state.context("the actual post-attempt state is returned")?;
            assert_ne!(
                state.snapshot.head, reviewed_head,
                "HEAD is not the reviewed base"
            );
        }
        other => {
            panic!("an external commit at the barrier must not produce success, got {other:?}")
        }
    }
    Ok(())
}

/// A MERGE_HEAD written *after* the static marker check (inside the git
/// invocation) makes `git commit` create a merge commit whose first parent is
/// still the reviewed HEAD. The post-check must require exactly one parent.
#[cfg(unix)]
#[test]
fn a_merge_commit_created_at_the_barrier_is_reported_as_unknown() -> Result<()> {
    let dir = repo()?;
    let root = std::fs::canonicalize(dir.path())?;
    std::fs::write(root.join("tracked.txt"), "committed\n")?;

    let real = real_git()?;
    // An unrelated root commit (no parent), not a descendant of HEAD: only
    // that shape makes `git commit` create a true two-parent merge.
    let other = git_output(&root, &["commit-tree", "HEAD^{tree}", "-m", "other"])?;
    ensure!(other.status.success(), "commit-tree failed");
    let other = String::from_utf8_lossy(&other.stdout).trim().to_string();

    let wrapper = root.join("git-wrapper");
    let script = format!(
        "#!/bin/sh\nfor arg in \"$@\"; do\n  if [ \"$arg\" = \"commit\" ]; then\n    \
         printf '%s\\n' '{other}' > '{root}/.git/MERGE_HEAD'\n    break\n  fi\ndone\n\
         exec '{real}' \"$@\"\n",
        other = other,
        root = root.display(),
        real = real.display()
    );
    install_script(&wrapper, &script)?;

    let cmd = GitCmd::new(wrapper.to_string_lossy(), &root);
    let before_stage = state(&cmd, &root)?;
    runtime()?
        .block_on(async {
            mutate::stage(&cmd, &root, "tracked.txt", &before_stage.snapshot.token).await
        })
        .expect("staging succeeds");
    let reviewed = state(&cmd, &root)?;

    match runtime()?.block_on(async {
        mutate::create_commit(
            &cmd,
            &root,
            "feat: merge at barrier",
            &reviewed.snapshot.token,
        )
        .await
    }) {
        Err(MutationFailure::ExternalChange { message, state }) => {
            assert!(
                message.contains("not a single commit on the reviewed HEAD"),
                "the answer must refuse a barrier merge commit, got: {message}"
            );
            let state = state.context("the actual post-attempt state is returned")?;
            let head = state.snapshot.head.context("HEAD moved")?;
            let parents = git_output(&root, &["show", "-s", "--format=%P", &head])?;
            let parents = String::from_utf8_lossy(&parents.stdout);
            assert_eq!(
                parents.split_whitespace().count(),
                2,
                "the fixture really created a merge commit"
            );
        }
        other => panic!("a barrier merge commit must not produce success, got {other:?}"),
    }
    Ok(())
}

/// The capability creates normal commits only; a merge/cherry-pick/revert/
/// rebase state changes what the same argv would create, so refuse it.
#[test]
fn a_commit_refuses_a_merge_in_progress() -> Result<()> {
    let dir = repo()?;
    let root = std::fs::canonicalize(dir.path())?;
    std::fs::write(root.join("tracked.txt"), "committed\n")?;
    let cmd = GitCmd::new("git", &root);
    let before_stage = state(&cmd, &root)?;
    runtime()?
        .block_on(async {
            mutate::stage(&cmd, &root, "tracked.txt", &before_stage.snapshot.token).await
        })
        .expect("staging succeeds");
    let reviewed = state(&cmd, &root)?;
    let head = reviewed
        .snapshot
        .head
        .clone()
        .context("the fixture has a HEAD")?;
    std::fs::write(root.join(".git/MERGE_HEAD"), format!("{head}\n"))?;

    match runtime()?.block_on(async {
        mutate::create_commit(&cmd, &root, "feat: merge", &reviewed.snapshot.token).await
    }) {
        Err(MutationFailure::Refused(message)) => {
            assert!(message.contains("in progress"), "got {message}");
        }
        other => panic!("a merge state must refuse a normal commit, got {other:?}"),
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_path_behind_a_symlinked_directory_is_not_identified_outside_the_repository() -> Result<()> {
    let dir = repo()?;
    let root = std::fs::canonicalize(dir.path())?;
    let outside = tempfile::tempdir()?;
    std::fs::write(outside.path().join("secret.txt"), "outside secret\n")?;
    std::os::unix::fs::symlink(outside.path(), root.join("link"))?;

    let cmd = GitCmd::new("git", &root);
    let scan = runtime()?.block_on(async {
        nession_git::precondition::scan_worktree(&cmd, &root, &["link/secret.txt".to_string()])
            .await
    })?;

    assert!(
        scan.cannot_verify.is_some(),
        "walking a symlinked parent outside the repository must not authorize writes"
    );
    let identity = scan
        .identities
        .get("link/secret.txt")
        .context("the path has an identity")?;
    assert!(!identity.is_supported());
    Ok(())
}
