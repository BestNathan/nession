//! End-to-end assertions against real temporary repositories (#750 SC1–SC3).
//!
//! The unit tests parse recorded output; these run git for real, which is the
//! only way to know the parser still matches what git emits. The recorded
//! fixtures were taken from a live `--porcelain=v2 --branch -z` run, but git
//! can change, and a parser that has drifted from reality is exactly the kind
//! of thing that reads as covered.
//!
//! ## Fixture setup is not the capability
//!
//! Committing is a mutating subcommand and `GitCmd` refuses it — deliberately,
//! because the capability is read-only. That leaves the tests needing a way to
//! *build* a repository, so setup shells out directly. That is confined to this
//! file and is fixture construction, not an invocation path the product can
//! reach.
//!
//! ## Why the helpers return `Result`
//!
//! `clippy.toml` allows `unwrap`/`expect` in tests, but that exemption applies
//! to `#[test]` functions — not to helpers they call. So the helpers here
//! return `Result` and each test unwraps at the call site, which is the shape
//! CLAUDE.md prescribes rather than an `#[allow]`.

use std::path::Path;
use std::process::Command;

use anyhow::{ensure, Context, Result};
use nession_git::cmd::GitCmd;
use nession_git::protocol::preview::v1::{FilePreviewStateV1, PreviewExpectedV1};
use nession_git::{branches, diff, log, preview, security, status, worktrees};

/// Run a git command for fixture setup. See the module comment.
///
/// Scrubs the same repository-addressing variables `GitCmd` does. One test here
/// deliberately sets `GIT_DIR` to prove the capability ignores it, and cargo
/// runs tests in parallel threads — without this, that test's environment would
/// redirect a *fixture* command in another test and fail it at random. Fixture
/// setup and the capability must not be able to interfere.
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

/// A repository with one commit and `tracked.txt` committed.
fn repo() -> Result<tempfile::TempDir> {
    let dir = tempfile::tempdir().context("tempdir")?;
    git(dir.path(), &["init", "--quiet", "-b", "feature/capsule"])?;
    git(dir.path(), &["config", "user.email", "test@example.com"])?;
    git(dir.path(), &["config", "user.name", "Test"])?;
    std::fs::write(dir.path().join("tracked.txt"), "first\n").context("write tracked.txt")?;
    git(dir.path(), &["add", "tracked.txt"])?;
    git(dir.path(), &["commit", "--quiet", "-m", "initial"])?;
    Ok(dir)
}

fn cmd_for(dir: &tempfile::TempDir) -> GitCmd {
    GitCmd::new("git", dir.path())
}

#[test]
fn status_reports_branch_and_groups_changes() {
    let dir = repo().unwrap();
    std::fs::write(dir.path().join("tracked.txt"), "first\nsecond\n").unwrap();
    std::fs::write(dir.path().join("untracked.txt"), "new\n").unwrap();

    let cmd = cmd_for(&dir);
    let out = tokio::runtime::Runtime::new().unwrap().block_on(async {
        cmd.run(&["status", "--porcelain=v2", "--branch", "-z"], 64 * 1024)
            .await
    });
    let out = out.unwrap();

    let parsed = status::parse(&out.stdout).unwrap();
    assert_eq!(
        parsed.branch.as_deref(),
        Some("feature/capsule"),
        "branch must match the real repository"
    );
    assert!(!parsed.detached);
    assert_eq!(parsed.modified.len(), 1, "one tracked change");
    assert_eq!(parsed.modified[0].path, "tracked.txt");
    assert_eq!(parsed.untracked, vec!["untracked.txt"]);
    assert!(!parsed.is_clean());
}

#[test]
fn a_clean_repository_reports_clean() {
    let dir = repo().unwrap();
    let cmd = cmd_for(&dir);
    let out = tokio::runtime::Runtime::new().unwrap().block_on(async {
        cmd.run(&["status", "--porcelain=v2", "--branch", "-z"], 64 * 1024)
            .await
    });
    let out = out.unwrap();

    let parsed = status::parse(&out.stdout).unwrap();
    assert!(
        parsed.is_clean(),
        "a freshly committed tree is clean; got {parsed:?}"
    );
}

#[test]
fn diff_shows_the_change_to_a_tracked_file() {
    let dir = repo().unwrap();
    std::fs::write(dir.path().join("tracked.txt"), "first\nsecond\n").unwrap();

    let cmd = cmd_for(&dir);
    let result = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(async { diff::file_diff(&cmd, "tracked.txt", None).await })
        .unwrap();

    assert!(!result.binary);
    assert!(
        result.text.contains("+second"),
        "diff must show the added line, got: {}",
        result.text
    );
    assert!(!result.truncated);
    assert!(!result.is_empty());
}

/// A repository paused in a real two-commit merge conflict.
fn conflicted_repo() -> Result<tempfile::TempDir> {
    let dir = repo()?;
    git(dir.path(), &["checkout", "--quiet", "-b", "other"])?;
    std::fs::write(dir.path().join("tracked.txt"), "other\n").context("write other")?;
    git(dir.path(), &["add", "tracked.txt"])?;
    git(dir.path(), &["commit", "--quiet", "-m", "other"])?;
    git(dir.path(), &["checkout", "--quiet", "feature/capsule"])?;
    std::fs::write(dir.path().join("tracked.txt"), "feature\n").context("write feature")?;
    git(dir.path(), &["add", "tracked.txt"])?;
    git(dir.path(), &["commit", "--quiet", "-m", "feature"])?;

    let output = git_output(dir.path(), &["merge", "other"]).context("fixture merge")?;
    ensure!(!output.status.success(), "the fixture merge must conflict");
    Ok(dir)
}

#[test]
fn an_untracked_text_file_has_a_bounded_preview() {
    let dir = repo().unwrap();
    std::fs::write(dir.path().join("notes.txt"), "first\nsecond\n").unwrap();
    let cmd = cmd_for(&dir);
    let root = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(async { cmd.resolve_root().await })
        .unwrap()
        .unwrap();
    let preview = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(async {
            preview::file_preview(&cmd, &root, "notes.txt", PreviewExpectedV1::Untracked).await
        })
        .unwrap();

    assert_eq!(preview.state, FilePreviewStateV1::Ready);
    assert!(!preview.binary);
    assert_eq!(preview.text, "first\nsecond\n");
    assert_eq!(preview.size, 13);
    assert!(!preview.truncated);
    assert_eq!(preview.truncated_bytes, 0);
}

#[test]
fn a_conflicted_worktree_file_is_previewed_as_its_actual_bytes_once() {
    let dir = conflicted_repo().unwrap();
    let cmd = cmd_for(&dir);
    let root = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(async { cmd.resolve_root().await })
        .unwrap()
        .unwrap();
    let preview = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(async {
            preview::file_preview(&cmd, &root, "tracked.txt", PreviewExpectedV1::Unmerged).await
        })
        .unwrap();

    assert_eq!(preview.state, FilePreviewStateV1::Ready);
    assert!(!preview.binary);
    assert!(
        preview.text.contains("<<<<<<<"),
        "actual conflict bytes: {preview:?}"
    );

    let out = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(async {
            cmd.run(&["status", "--porcelain=v2", "--branch", "-z"], 64 * 1024)
                .await
        })
        .unwrap();
    let parsed = status::parse(&out.stdout).unwrap();
    assert_eq!(parsed.unmerged, vec!["tracked.txt"]);
    assert!(
        parsed.modified.is_empty(),
        "conflict is not also a modified row"
    );
    assert_eq!(parsed.changed_count(), 1);
}

#[test]
fn a_preview_refuses_a_path_that_is_not_the_selected_status_kind() {
    let dir = repo().unwrap();
    std::fs::write(dir.path().join("notes.txt"), "new\n").unwrap();
    git(dir.path(), &["add", "notes.txt"]).unwrap();
    let cmd = cmd_for(&dir);
    let root = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(async { cmd.resolve_root().await })
        .unwrap()
        .unwrap();
    let preview = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(async {
            preview::file_preview(&cmd, &root, "notes.txt", PreviewExpectedV1::Untracked).await
        })
        .unwrap();

    assert_eq!(preview.state, FilePreviewStateV1::Changed);
    assert!(
        preview.text.is_empty(),
        "changed status must not leak stale bytes"
    );
}

#[test]
fn a_preview_refuses_a_missing_path_and_a_traversing_path() {
    let dir = repo().unwrap();
    let cmd = cmd_for(&dir);
    let root = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(async { cmd.resolve_root().await })
        .unwrap()
        .unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();

    let missing = runtime
        .block_on(async {
            preview::file_preview(&cmd, &root, "gone.txt", PreviewExpectedV1::Untracked).await
        })
        .unwrap();
    assert_eq!(missing.state, FilePreviewStateV1::Missing);

    let escape = runtime.block_on(async {
        preview::file_preview(&cmd, &root, "../outside.txt", PreviewExpectedV1::Untracked).await
    });
    assert!(
        escape.is_err(),
        "a traversing path must be refused before reading"
    );
}

#[test]
fn an_untracked_symlink_is_unsupported_not_followed() {
    let dir = repo().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("secret"), "should not be read").unwrap();
    std::os::unix::fs::symlink(outside.path().join("secret"), dir.path().join("link")).unwrap();
    let cmd = cmd_for(&dir);
    let root = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(async { cmd.resolve_root().await })
        .unwrap()
        .unwrap();
    let preview = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(async {
            preview::file_preview(&cmd, &root, "link", PreviewExpectedV1::Untracked).await
        })
        .unwrap();

    assert_eq!(preview.state, FilePreviewStateV1::Unsupported);
    assert!(preview.text.is_empty());
    assert!(preview
        .message
        .unwrap_or_default()
        .contains("symbolic link"));
}

#[test]
fn an_untracked_binary_file_is_classified_without_text() {
    let dir = repo().unwrap();
    std::fs::write(dir.path().join("image.bin"), [0x89, 0, 1, 2]).unwrap();
    let cmd = cmd_for(&dir);
    let root = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(async { cmd.resolve_root().await })
        .unwrap()
        .unwrap();
    let preview = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(async {
            preview::file_preview(&cmd, &root, "image.bin", PreviewExpectedV1::Untracked).await
        })
        .unwrap();

    assert_eq!(preview.state, FilePreviewStateV1::Ready);
    assert!(preview.binary);
    assert!(preview.text.is_empty());
    assert_eq!(preview.size, 4);
}

#[test]
fn diff_of_an_untracked_file_is_empty_rather_than_wrong() {
    let dir = repo().unwrap();
    std::fs::write(dir.path().join("untracked.txt"), "new\n").unwrap();
    let cmd = cmd_for(&dir);

    // `git diff HEAD -- untracked.txt` exits 0 with no output for a path git
    // does not track, which would render as "this file has no changes" —
    // misleading. The view gives untracked entries no expander (#750 SC2), so
    // this documents what the command actually does for anyone who calls it
    // anyway.
    let result = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(async { diff::file_diff(&cmd, "untracked.txt", None).await })
        .unwrap();
    assert!(result.is_empty());
    assert!(!result.binary);
}

#[test]
fn a_path_escaping_the_repository_is_rejected_before_git_runs() {
    let dir = repo().unwrap();
    let cmd = cmd_for(&dir);
    let result = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(async { diff::file_diff(&cmd, "../../etc/passwd", None).await });
    assert!(result.is_err(), "an escaping path must not reach git");
}

#[test]
fn mutating_subcommands_are_refused() {
    let dir = repo().unwrap();
    let cmd = cmd_for(&dir);
    let result = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(async { cmd.run(&["commit", "-m", "nope"], 4096).await });

    assert!(
        result.is_err(),
        "the capability is read-only; `commit` must be refused"
    );
    let message = result.unwrap_err().to_string();
    assert!(
        message.contains("read-only"),
        "the refusal should say why, got: {message}"
    );
}

#[test]
fn a_non_repository_directory_is_distinguishable_from_a_missing_tool() {
    let dir = tempfile::tempdir().unwrap();
    let cmd = cmd_for(&dir);
    let runtime = tokio::runtime::Runtime::new().unwrap();

    assert!(
        runtime.block_on(async { cmd.available().await }),
        "git is installed here"
    );
    assert_eq!(
        runtime
            .block_on(async { cmd.resolve_root().await })
            .unwrap(),
        None,
        "a bare temp directory is not a repository"
    );
}

#[test]
fn the_root_names_the_work_tree_the_status_describes() {
    // The Signal's worktree identity and the Workspace header both read this,
    // and it comes from the same probe that decides "is this a repository" —
    // so a regression here is a regression in both.
    let dir = repo().unwrap();
    let cmd = cmd_for(&dir);
    let root = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(async { cmd.resolve_root().await })
        .unwrap()
        .expect("a real repository resolves to a root");

    // The tempdir may be a symlink on macOS (/var → /private/var), so compare
    // the tail the user would recognise rather than the whole path.
    assert_eq!(
        root.file_name(),
        dir.path().file_name(),
        "root {root:?} should name the fixture repository"
    );
}

#[test]
fn repository_discovery_ignores_an_inherited_git_dir() {
    // Run the probe in a child rather than mutating this process's
    // environment: `set_var` is process-global and other tests in this binary
    // run concurrently (#4597 F10). The child is this test binary, filtered to
    // the ignored probe below, with GIT_DIR set in its own environment.
    let elsewhere = tempfile::tempdir().unwrap();
    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "inherited_git_dir_probe_child",
            "--nocapture",
        ])
        .env("GIT_DIR", elsewhere.path())
        .env("NESION_GIT_DIR_PROBE", "1")
        .output()
        .expect("spawn the GIT_DIR probe");
    // The child is a nested libtest process. Inheriting stdout/stderr would
    // print its own `test result:` summary into this target's captured output,
    // which makes the canonical library report contain two summaries for one
    // integration target. Assert on status only; the probe writes no expected
    // output of its own.
    assert!(
        output.status.success(),
        "the inherited-GIT_DIR probe failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Runs only as the child of [`repository_discovery_ignores_an_inherited_git_dir`],
/// which sets `GIT_DIR` in its environment.
#[test]
#[ignore = "spawned with GIT_DIR set by repository_discovery_ignores_an_inherited_git_dir"]
fn inherited_git_dir_probe_child() {
    if std::env::var_os("NESION_GIT_DIR_PROBE").is_none() {
        return;
    }
    let dir = repo().unwrap();
    let cmd = cmd_for(&dir);
    let root = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(async { cmd.resolve_root().await })
        .unwrap();
    assert!(
        root.is_some(),
        "GIT_DIR must not redirect the probe away from the working directory"
    );
}

#[test]
fn validate_then_resolve_agree_on_a_normal_path() {
    let root = Path::new("/repo");
    let relative = security::validate_repo_relative_path("src/lib.rs").unwrap();
    assert_eq!(
        security::resolve_within(root, &relative).unwrap(),
        Path::new("/repo/src/lib.rs")
    );
}

#[test]
fn history_reads_the_real_log() {
    // The unit tests parse strings this file's author wrote. This one runs git,
    // which is the only way to know `--format` still emits what the parser
    // expects — a format string that drifted would leave the parser reading
    // plausible-looking garbage and every synthetic test passing.
    let dir = repo().unwrap();
    std::fs::write(dir.path().join("tracked.txt"), "first\nsecond\n").unwrap();
    git(
        dir.path(),
        &[
            "commit",
            "--quiet",
            "-am",
            "second: a | subject — with punctuation",
        ],
    )
    .unwrap();

    let cmd = cmd_for(&dir);
    let history = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(async { log::history(&cmd, Some(10), None).await })
        .unwrap();

    assert_eq!(history.commits.len(), 2, "the fixture has two commits");
    // Newest first, which is what `git log` gives and what a History view shows.
    assert_eq!(
        history.commits[0].subject, "second: a | subject — with punctuation",
        "a subject must survive whole — separators and all"
    );
    assert_eq!(history.commits[1].subject, "initial");
    assert!(!history.commits[0].author.is_empty());
    assert!(!history.commits[0].date.is_empty());
    assert!(history.commits[0]
        .hash
        .starts_with(&history.commits[0].short_hash));
    assert!(!history.truncated);
}

#[test]
fn history_honours_the_count_it_was_asked_for() {
    let dir = repo().unwrap();
    for n in 0..4 {
        std::fs::write(dir.path().join("tracked.txt"), format!("line {n}\n")).unwrap();
        git(
            dir.path(),
            &["commit", "--quiet", "-am", &format!("commit {n}")],
        )
        .unwrap();
    }

    let cmd = cmd_for(&dir);
    let history = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(async { log::history(&cmd, Some(2), None).await })
        .unwrap();

    assert_eq!(history.limit, 2);
    assert_eq!(history.commits.len(), 2);
    // And it says which count it answered for, so a view can offer "more"
    // against something real rather than guessing.
    assert!(history.commits[0].subject.starts_with("commit 3"));
}

/// A runtime for the async entry points. Returns `Result` rather than
/// unwrapping, because the `unwrap` exemption in `clippy.toml` covers `#[test]`
/// functions and not the helpers they call — see the module comment.
fn runtime() -> Result<tokio::runtime::Runtime> {
    tokio::runtime::Runtime::new().context("tokio runtime")
}

/// A repository with a remote, the current branch pushed and tracking it.
fn repo_with_remote() -> Result<(tempfile::TempDir, tempfile::TempDir)> {
    let dir = repo()?;
    let remote = tempfile::tempdir().context("remote tempdir")?;
    git(remote.path(), &["init", "--quiet", "--bare"])?;
    let url = remote.path().to_str().context("remote path is utf-8")?;
    git(dir.path(), &["remote", "add", "origin", url])?;
    git(
        dir.path(),
        &["push", "--quiet", "-u", "origin", "feature/capsule"],
    )?;
    Ok((dir, remote))
}

#[test]
fn branches_read_the_real_refs() {
    // The unit tests parse a stream this file's author wrote. `for-each-ref`'s
    // format string is the thing most likely to have drifted, and a drifted one
    // leaves the parser reading plausible-looking garbage while every synthetic
    // test passes.
    let (dir, _remote) = repo_with_remote().unwrap();
    git(dir.path(), &["branch", "no-upstream"]).unwrap();

    let cmd = cmd_for(&dir);
    let out = runtime()
        .unwrap()
        .block_on(async { branches::branches(&cmd, Some(10)).await })
        .unwrap();

    let names: Vec<&str> = out.branches.iter().map(|b| b.name.as_str()).collect();
    assert!(names.contains(&"feature/capsule"), "got {names:?}");
    assert!(names.contains(&"no-upstream"), "got {names:?}");
    assert_eq!(out.limit, 10);
    assert!(!out.truncated);

    let current = out
        .branches
        .iter()
        .find(|b| b.current)
        .expect("one branch is HEAD");
    assert_eq!(current.name, "feature/capsule");
    assert_eq!(current.upstream.as_deref(), Some("origin/feature/capsule"));

    let other = out
        .branches
        .iter()
        .find(|b| b.name == "no-upstream")
        .expect("the created branch is listed");
    assert!(!other.current);
    assert_eq!(other.upstream, None);
}

#[test]
fn branches_put_the_current_one_first_even_when_the_count_is_small() {
    // `--sort=-HEAD` is what makes `--count` safe: git emits the branch you are
    // on first, so the bound can never cut it off. Alphabetically, the current
    // branch here sorts third of four — a count of 1 would hide where you are,
    // which is worse than no bound at all.
    let (dir, _remote) = repo_with_remote().unwrap();
    for name in ["aaa", "bbb", "zzz"] {
        git(dir.path(), &["branch", name]).unwrap();
    }

    let cmd = cmd_for(&dir);
    let out = runtime()
        .unwrap()
        .block_on(async { branches::branches(&cmd, Some(1)).await })
        .unwrap();

    assert_eq!(out.branches.len(), 1);
    assert_eq!(out.branches[0].name, "feature/capsule");
    assert!(out.branches[0].current);
    // The answer is full to the limit, which is the state in which the view
    // says the listing was cut.
    assert_eq!(out.limit, 1);
}

#[test]
fn branches_report_the_counts_and_a_deleted_upstream() {
    let (dir, _remote) = repo_with_remote().unwrap();
    git(
        dir.path(),
        &["commit", "--quiet", "--allow-empty", "-m", "one"],
    )
    .unwrap();
    git(
        dir.path(),
        &["commit", "--quiet", "--allow-empty", "-m", "two"],
    )
    .unwrap();

    let cmd = cmd_for(&dir);
    let out = runtime()
        .unwrap()
        .block_on(async { branches::branches(&cmd, Some(10)).await })
        .unwrap();
    let current = out.branches.iter().find(|b| b.current).unwrap();
    assert_eq!(current.ahead, 2, "two commits the upstream does not have");
    assert_eq!(current.behind, 0);
    assert!(!current.upstream_gone);

    // Now delete the upstream ref. git keeps the configured upstream name and
    // reports `[gone]` — the case that is indistinguishable from "in sync" if
    // the track string is read on its own.
    git(
        dir.path(),
        &["push", "--quiet", "origin", "--delete", "feature/capsule"],
    )
    .unwrap();

    let out = runtime()
        .unwrap()
        .block_on(async { branches::branches(&cmd, Some(10)).await })
        .unwrap();
    let current = out.branches.iter().find(|b| b.current).unwrap();
    assert!(current.upstream_gone, "the upstream was deleted");
    assert_eq!(
        current.upstream.as_deref(),
        Some("origin/feature/capsule"),
        "the configured name survives, and naming it is the useful half"
    );
}

#[test]
fn worktrees_list_this_checkout_and_mark_it() {
    let dir = repo().unwrap();
    let cmd = cmd_for(&dir);
    let root = runtime()
        .unwrap()
        .block_on(async { cmd.resolve_root().await })
        .unwrap()
        .expect("a real repository resolves to a root");

    let out = runtime()
        .unwrap()
        .block_on(async { worktrees::worktrees(&cmd, &root).await })
        .unwrap();

    assert_eq!(
        out.worktrees.len(),
        1,
        "a fresh repository has one worktree"
    );
    assert!(out.worktrees[0].current);
    assert_eq!(out.worktrees[0].branch.as_deref(), Some("feature/capsule"));
    assert!(!out.worktrees[0].detached);
    assert!(!out.worktrees[0].bare);
    assert!(!out.truncated);
}

#[test]
fn a_linked_worktree_is_listed_and_exactly_one_is_current() {
    // The comparison that decides `current` runs against two different git
    // answers: `worktree list` prints the path as recorded, `rev-parse
    // --show-toplevel` prints the resolved one. On macOS a tempdir is reached
    // through `/var`, so if those two disagree this is where it shows.
    let dir = repo().unwrap();
    let other = tempfile::tempdir().unwrap();
    let linked = other.path().join("linked");
    let linked_arg = linked.to_str().unwrap();
    git(
        dir.path(),
        &["worktree", "add", "--quiet", "-b", "second", linked_arg],
    )
    .unwrap();

    let cmd = cmd_for(&dir);
    let root = runtime()
        .unwrap()
        .block_on(async { cmd.resolve_root().await })
        .unwrap()
        .expect("a real repository resolves to a root");
    let out = runtime()
        .unwrap()
        .block_on(async { worktrees::worktrees(&cmd, &root).await })
        .unwrap();

    assert_eq!(out.worktrees.len(), 2, "got {:?}", out.worktrees);
    assert_eq!(
        out.worktrees.iter().filter(|w| w.current).count(),
        1,
        "exactly one entry is the place this ran from: {:?}",
        out.worktrees
    );
    assert!(
        out.worktrees
            .iter()
            .any(|w| w.branch.as_deref() == Some("second")),
        "the linked worktree names its own branch: {:?}",
        out.worktrees
    );
}

#[test]
fn the_write_forms_of_a_two_sided_subcommand_are_refused() {
    // `worktree` is not in `MUTATING_SUBCOMMANDS` because `worktree list` is a
    // read; the form is what decides. This runs it for real, since the unit
    // tests call the builder directly and a future edit could route around it.
    let dir = repo().unwrap();
    let cmd = cmd_for(&dir);
    let target = dir.path().join("elsewhere");
    let target = target.to_str().unwrap();

    let result = runtime()
        .unwrap()
        .block_on(async { cmd.run(&["worktree", "add", target], 4096).await });
    assert!(
        result.is_err(),
        "`git worktree add` creates a checkout; it must be refused"
    );
    let message = result.unwrap_err().to_string();
    assert!(
        message.contains("read-only"),
        "the refusal should say why, got: {message}"
    );
    assert!(
        !dir.path().join("elsewhere").exists(),
        "and nothing should have been created"
    );
}

// ── Git-authorized media (#2876) ───────────────────────────────────────────

/// A tiny but real PNG signature + payload; the browser decodes the bytes, not
/// a fixture-specific shape.
fn png_bytes() -> Vec<u8> {
    let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
    bytes.extend_from_slice(
        b"\x00\x00\x00\rIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x06\x00\x00\x00",
    );
    bytes.extend_from_slice(&[0u8; 4]);
    bytes.extend_from_slice(b"IEND\xaeB`\x82");
    bytes
}

#[test]
fn an_untracked_png_returns_complete_media_bytes_and_mime() {
    let dir = repo().unwrap();
    let bytes = png_bytes();
    std::fs::write(dir.path().join("logo.png"), &bytes).unwrap();
    let cmd = cmd_for(&dir);
    let root = std::fs::canonicalize(dir.path()).unwrap();

    let preview = runtime()
        .unwrap()
        .block_on(async {
            preview::file_media(&cmd, &root, "logo.png", PreviewExpectedV1::Untracked).await
        })
        .unwrap();

    assert_eq!(preview.state, FilePreviewStateV1::Ready);
    assert!(preview.binary);
    assert!(preview.text.is_empty());
    let media = preview.media.expect("a ready media answer carries bytes");
    assert_eq!(media.mime_type, "image/png");
    assert!(media.complete);
    use base64::Engine as _;
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(&media.content_base64)
        .unwrap();
    assert_eq!(decoded, bytes);
}

#[test]
fn media_refuses_a_file_larger_than_the_bound() {
    let dir = repo().unwrap();
    let path = dir.path().join("huge.png");
    let mut file = std::fs::File::create(&path).unwrap();
    use std::io::Write as _;
    file.write_all(b"\x89PNG\r\n\x1a\n").unwrap();
    file.set_len(nession_git::preview::MAX_MEDIA_BYTES as u64 + 1)
        .unwrap();
    drop(file);
    let cmd = cmd_for(&dir);
    let root = std::fs::canonicalize(dir.path()).unwrap();

    let preview = runtime()
        .unwrap()
        .block_on(async {
            preview::file_media(&cmd, &root, "huge.png", PreviewExpectedV1::Untracked).await
        })
        .unwrap();

    assert_eq!(preview.state, FilePreviewStateV1::TooLarge);
    assert!(preview.media.is_none(), "no prefix masquerades as a file");
    assert_eq!(
        preview.size,
        nession_git::preview::MAX_MEDIA_BYTES as u64 + 1
    );
    assert!(preview.message.unwrap_or_default().contains("larger than"));
}

#[test]
fn media_refuses_content_that_does_not_match_the_extension() {
    let dir = repo().unwrap();
    std::fs::write(
        dir.path().join("photo.png"),
        b"%PDF-1.4\nnot really a png\n",
    )
    .unwrap();
    let cmd = cmd_for(&dir);
    let root = std::fs::canonicalize(dir.path()).unwrap();

    let preview = runtime()
        .unwrap()
        .block_on(async {
            preview::file_media(&cmd, &root, "photo.png", PreviewExpectedV1::Untracked).await
        })
        .unwrap();

    assert_eq!(preview.state, FilePreviewStateV1::Unsupported);
    assert!(preview.media.is_none());
    assert!(preview
        .message
        .unwrap_or_default()
        .contains("does not match its extension"));
}

#[test]
fn media_refuses_a_non_media_path_even_with_media_bytes() {
    let dir = repo().unwrap();
    std::fs::write(dir.path().join("notes.txt"), png_bytes()).unwrap();
    let cmd = cmd_for(&dir);
    let root = std::fs::canonicalize(dir.path()).unwrap();

    let preview = runtime()
        .unwrap()
        .block_on(async {
            preview::file_media(&cmd, &root, "notes.txt", PreviewExpectedV1::Untracked).await
        })
        .unwrap();

    assert_eq!(preview.state, FilePreviewStateV1::Unsupported);
    assert!(preview
        .message
        .unwrap_or_default()
        .contains("not a supported media file"));
}

#[test]
fn media_refuses_a_path_that_is_not_the_selected_status_kind() {
    let dir = repo().unwrap();
    let cmd = cmd_for(&dir);
    let root = std::fs::canonicalize(dir.path()).unwrap();

    let preview = runtime()
        .unwrap()
        .block_on(async {
            preview::file_media(&cmd, &root, "tracked.txt", PreviewExpectedV1::Untracked).await
        })
        .unwrap();

    assert_eq!(preview.state, FilePreviewStateV1::Changed);
    assert!(preview.media.is_none());
}

#[cfg(unix)]
#[test]
fn media_does_not_follow_an_untracked_symlink() {
    let dir = repo().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let target = outside.path().join("secret.png");
    std::fs::write(&target, png_bytes()).unwrap();
    std::os::unix::fs::symlink(&target, dir.path().join("link.png")).unwrap();
    let cmd = cmd_for(&dir);
    let root = std::fs::canonicalize(dir.path()).unwrap();

    let preview = runtime()
        .unwrap()
        .block_on(async {
            preview::file_media(&cmd, &root, "link.png", PreviewExpectedV1::Untracked).await
        })
        .unwrap();

    assert_eq!(preview.state, FilePreviewStateV1::Unsupported);
    assert!(preview.media.is_none());
    assert!(preview
        .message
        .unwrap_or_default()
        .to_lowercase()
        .contains("symbolic link"));
}
