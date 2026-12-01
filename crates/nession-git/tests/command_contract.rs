//! Package D command-contract fixtures (#4458 SC-04).
//!
//! The unit tests in `cmd.rs` prove the closed read set and unsafe-option
//! refusals without spawning. These run real repositories to prove the two
//! halves that matter operationally:
//!
//! - repository configuration that would execute a program on a read
//!   (`diff.external`, a textconv driver, `core.fsmonitor`) does **not** run;
//! - the typed, authorized commit still runs real hooks and keeps the #3462
//!   timeout/lifecycle contract (the latter is covered by `cmd.rs`'s own tests,
//!   which this change does not weaken).

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

use anyhow::{ensure, Context, Result};
use nession_git::cmd::GitCmd;
use nession_git::{
    diff, snapshot, ExecutionBackend, ExecutionToolchain, SessionExecution, ToolchainSource,
};

fn runtime() -> Result<tokio::runtime::Runtime> {
    tokio::runtime::Runtime::new().context("tokio runtime")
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
    std::fs::write(dir.path().join("tracked.txt"), "first\n")?;
    git(dir.path(), &["add", "tracked.txt"])?;
    git(dir.path(), &["commit", "--quiet", "-m", "initial"])?;
    Ok(dir)
}

/// Install an executable through a child (`cp`) so a concurrent fork cannot
/// inherit a write descriptor and hit `ETXTBSY` (#3504).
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

/// A script that records that it ran, then fails if Git actually invoked it.
#[cfg(unix)]
fn tripwire(root: &Path, name: &str, marker: &Path) -> Result<std::path::PathBuf> {
    let script = root.join(name);
    install_script(
        &script,
        &format!("#!/bin/sh\ntouch '{}'\nexit 1\n", marker.display()),
    )?;
    Ok(script)
}

#[cfg(unix)]
#[test]
fn a_repository_configured_external_diff_never_runs_on_a_read() -> Result<()> {
    let dir = repo()?;
    let root = std::fs::canonicalize(dir.path())?;
    let marker = root.join("external-diff-ran");
    let script = tripwire(&root, "external-diff", &marker)?;
    git(
        &root,
        &[
            "config",
            "diff.external",
            script.to_str().context("script path is UTF-8")?,
        ],
    )?;
    std::fs::write(root.join("tracked.txt"), "changed\n")?;

    let cmd = GitCmd::new("git", &root);
    let result = runtime()?.block_on(async { diff::file_diff(&cmd, "tracked.txt", None).await })?;

    assert!(
        !marker.exists(),
        "a read must not execute repository-configured external diff"
    );
    assert!(
        result.text.contains("+changed"),
        "the built-in diff must still answer: {}",
        result.text
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_repository_configured_textconv_never_runs_on_a_read() -> Result<()> {
    let dir = repo()?;
    let root = std::fs::canonicalize(dir.path())?;
    let marker = root.join("textconv-ran");
    let script = tripwire(&root, "textconv", &marker)?;
    git(
        &root,
        &[
            "config",
            "diff.nession.textconv",
            script.to_str().context("script path is UTF-8")?,
        ],
    )?;
    std::fs::write(root.join(".gitattributes"), "*.txt diff=nession\n")?;
    git(&root, &["add", ".gitattributes"])?;
    git(&root, &["commit", "--quiet", "-m", "attributes"])?;
    std::fs::write(root.join("tracked.txt"), "changed again\n")?;

    let cmd = GitCmd::new("git", &root);
    let _ = runtime()?.block_on(async { diff::file_diff(&cmd, "tracked.txt", None).await })?;

    assert!(
        !marker.exists(),
        "a read must not execute a repository-configured textconv driver"
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_repository_configured_fsmonitor_never_runs_on_status() -> Result<()> {
    let dir = repo()?;
    let root = std::fs::canonicalize(dir.path())?;
    let marker = root.join("fsmonitor-ran");
    let script = tripwire(&root, "fsmonitor", &marker)?;
    git(
        &root,
        &[
            "config",
            "core.fsmonitor",
            script.to_str().context("script path is UTF-8")?,
        ],
    )?;
    std::fs::write(root.join("tracked.txt"), "changed\n")?;

    let cmd = GitCmd::new("git", &root);
    let state = runtime()?.block_on(async { snapshot::read(&cmd, &root).await })?;

    assert!(
        !marker.exists(),
        "asking for status must not execute the repository's fsmonitor program"
    );
    assert!(state
        .status
        .modified
        .iter()
        .any(|file| file.path == "tracked.txt"));
    Ok(())
}

#[cfg(unix)]
#[test]
fn bound_environment_and_config_injection_cannot_enable_execution() -> Result<()> {
    let dir = repo()?;
    let root = std::fs::canonicalize(dir.path())?;
    let marker = root.join("injected-diff-ran");
    let script = tripwire(&root, "injected-diff", &marker)?;
    std::fs::write(root.join("tracked.txt"), "changed\n")?;

    // A Session binding is applied before the module's fixed policy. All three
    // spellings ask for the same execution; none may survive.
    let mut environment = BTreeMap::new();
    environment.insert(
        "GIT_EXTERNAL_DIFF".to_string(),
        script.to_string_lossy().into_owned(),
    );
    environment.insert("GIT_CONFIG_COUNT".to_string(), "1".to_string());
    environment.insert("GIT_CONFIG_KEY_0".to_string(), "diff.external".to_string());
    environment.insert(
        "GIT_CONFIG_VALUE_0".to_string(),
        script.to_string_lossy().into_owned(),
    );
    let execution = SessionExecution::new(
        "agent1:dev",
        "instance-1",
        "%3",
        Some(4242),
        ExecutionBackend::Native,
        &root,
        environment,
        ExecutionToolchain {
            identity: "native-host".to_string(),
            source: ToolchainSource::NativeHost,
        },
    );
    let cmd = GitCmd::bind(execution, "git")
        .map_err(|failure| anyhow::anyhow!("a Native execution must bind: {failure:?}"))?;

    let _ = runtime()?.block_on(async { diff::file_diff(&cmd, "tracked.txt", None).await })?;
    assert!(
        !marker.exists(),
        "external-diff/config injection through the child environment must not execute"
    );
    Ok(())
}

#[test]
fn a_read_api_cannot_dispatch_a_mutating_command_for_real() -> Result<()> {
    let dir = repo()?;
    let root = std::fs::canonicalize(dir.path())?;
    let cmd = GitCmd::new("git", &root);

    let error = runtime()?
        .block_on(async {
            cmd.run(&["update-ref", "refs/heads/evil", "HEAD"], 4096)
                .await
        })
        .expect_err("an unlisted command must be refused before spawn");
    assert!(
        error.to_string().contains("read-only"),
        "the refusal should say why, got: {error}"
    );
    let refs = git_output(&root, &["show-ref", "--verify", "refs/heads/evil"])?;
    assert!(
        !refs.status.success(),
        "the refused command must not have created the ref"
    );
    Ok(())
}

/// A commit hook keeps the normal pathspec semantics it would have without
/// Nession. A global `--literal-pathspecs`/`GIT_LITERAL_PATHSPECS` would leak
/// into the hook and make its `git add -- '*.txt'` match nothing, failing an
/// otherwise valid commit.
#[cfg(unix)]
#[test]
fn an_authorized_commit_keeps_the_hooks_normal_pathspec_semantics() -> Result<()> {
    use nession_git::mutate;

    let dir = repo()?;
    let root = std::fs::canonicalize(dir.path())?;
    let hooks = root.join(".git/hooks");
    std::fs::create_dir_all(&hooks)?;
    install_script(
        &hooks.join("pre-commit"),
        "#!/bin/sh\nset -e\ngit add -- '*.txt'\nexit 0\n",
    )?;
    std::fs::write(root.join("tracked.txt"), "committed\n")?;

    let cmd = GitCmd::new("git", &root);
    let reviewed = runtime()?.block_on(async { snapshot::read(&cmd, &root).await })?;
    runtime()?
        .block_on(async {
            mutate::stage(&cmd, &root, "tracked.txt", &reviewed.snapshot.token).await
        })
        .expect("staging succeeds");
    let staged = runtime()?.block_on(async { snapshot::read(&cmd, &root).await })?;
    let applied = runtime()?
        .block_on(async {
            mutate::create_commit(&cmd, &root, "feat: glob hook", &staged.snapshot.token).await
        })
        .expect("a hook with a glob pathspec must still run normally");

    assert_eq!(
        applied.state.snapshot.head.as_deref(),
        Some(applied.commit.oid.as_str())
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn an_authorized_commit_still_runs_real_hooks() -> Result<()> {
    use nession_git::mutate;

    let dir = repo()?;
    let root = std::fs::canonicalize(dir.path())?;
    let marker = root.join("hook-ran");
    let hooks = root.join(".git/hooks");
    std::fs::create_dir_all(&hooks)?;
    install_script(
        &hooks.join("pre-commit"),
        &format!("#!/bin/sh\ntouch '{}'\nexit 0\n", marker.display()),
    )?;
    std::fs::write(root.join("tracked.txt"), "committed\n")?;

    let cmd = GitCmd::new("git", &root);
    let reviewed = runtime()?.block_on(async { snapshot::read(&cmd, &root).await })?;
    runtime()?
        .block_on(async {
            mutate::stage(&cmd, &root, "tracked.txt", &reviewed.snapshot.token).await
        })
        .expect("staging succeeds");
    let staged = runtime()?.block_on(async { snapshot::read(&cmd, &root).await })?;
    let applied = runtime()?
        .block_on(async {
            mutate::create_commit(&cmd, &root, "feat: hooks", &staged.snapshot.token).await
        })
        .expect("the commit succeeds");

    assert!(
        marker.exists(),
        "a commit is authorized execution: its hooks must still run"
    );
    assert_eq!(
        applied.state.snapshot.head.as_deref(),
        Some(applied.commit.oid.as_str())
    );
    Ok(())
}
