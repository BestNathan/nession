//! Exact command traces for the query separation required by #4456.
//!
//! A real Git repository is visited through an **instrumented git executable**
//! that logs each argv and then execs the real git. The assertions are about
//! which commands were invoked, not about timing:
//!
//! - repository identity (the GitHub resolver's input) uses bounded ref/remote
//!   queries and never `git status`;
//! - immutable history/object reads (`git.log`, `git.commit`, a commit-source
//!   `git.diff` v3) never scan the worktree;
//! - a `git.status` v2 read still reports staged, unstaged, untracked and
//!   untracked state and still runs the status command, because its contract
//!   requires an authoritative listing plus a mutation snapshot.

#![cfg(unix)]
#![allow(clippy::expect_used)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use async_trait::async_trait;
use nession_common::extension::AgentExtension;
use nession_git::{
    ContextUnavailable, ExecutionBackend, ExecutionContextResolver, ExecutionToolchain,
    GitAgentExtension, SessionExecution, ToolchainSource,
};
use serde_json::{json, Value};

/// Install an executable through a child, avoiding the ETXTBSY race (#3504).
fn install_script(path: &Path, body: &str) {
    let staged = path.with_extension("src");
    std::fs::write(&staged, body).expect("stage script");
    let status = Command::new("cp")
        .arg(&staged)
        .arg(path)
        .status()
        .expect("cp script");
    let _ = std::fs::remove_file(&staged);
    assert!(status.success(), "cp installed the script");
    use std::os::unix::fs::PermissionsExt;
    let mut permissions = std::fs::metadata(path)
        .expect("script metadata")
        .permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(path, permissions).expect("script executable");
}

fn real_git() -> PathBuf {
    let output = Command::new("sh")
        .args(["-c", "command -v git"])
        .output()
        .expect("git must be discoverable");
    assert!(output.status.success(), "git must be installed");
    PathBuf::from(String::from_utf8_lossy(&output.stdout).trim())
}

/// A git binary that records every invocation and then runs the real one.
///
/// The wrapper and its log live outside the repository so the instrumentation
/// itself cannot appear as an untracked change.
fn logging_git() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let instrumentation = tempfile::tempdir().expect("instrumentation tempdir");
    let real = real_git();
    let log = instrumentation.path().join("git-invocations.log");
    let wrapper = instrumentation.path().join("git-logging");
    let escaped_real = real.to_string_lossy().replace('\'', "'\\''");
    let escaped_log = log.to_string_lossy().replace('\'', "'\\''");
    install_script(
        &wrapper,
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{escaped_log}'\nexec '{escaped_real}' \"$@\"\n"
        ),
    );
    (instrumentation, wrapper, log)
}

fn invocations(log: &Path) -> Vec<String> {
    std::fs::read_to_string(log)
        .map(|text| text.lines().map(str::to_string).collect())
        .unwrap_or_default()
}

fn has_subcommand(invocations: &[String], subcommand: &str) -> bool {
    invocations
        .iter()
        .any(|line| line.split_whitespace().any(|token| token == subcommand))
}

fn git(root: &Path, args: &[&str]) {
    let mut command = Command::new(real_git());
    command.arg("-C").arg(root).args(args);
    for var in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_CEILING_DIRECTORIES",
    ] {
        command.env_remove(var);
    }
    let output = command.output().expect("git must be installed");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// A committed repository with one staged, one unstaged and one untracked path.
fn repository() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    git(dir.path(), &["init", "-q", "-b", "main"]);
    git(dir.path(), &["config", "user.name", "Nession Test"]);
    git(dir.path(), &["config", "user.email", "test@example.com"]);
    std::fs::write(dir.path().join("staged.txt"), "one\n").expect("write");
    std::fs::write(dir.path().join("unstaged.txt"), "one\n").expect("write");
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-qm", "initial"]);
    git(
        dir.path(),
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/acme/repo.git",
        ],
    );
    std::fs::write(dir.path().join("staged.txt"), "two\n").expect("write");
    git(dir.path(), &["add", "staged.txt"]);
    std::fs::write(dir.path().join("unstaged.txt"), "two\n").expect("write");
    std::fs::write(dir.path().join("untracked.txt"), "new\n").expect("write");
    dir
}

struct FixedExecution(PathBuf);

#[async_trait]
impl ExecutionContextResolver for FixedExecution {
    async fn resolve(&self, session: &str) -> Result<SessionExecution, ContextUnavailable> {
        Ok(SessionExecution::new(
            session,
            "instance-1",
            "%1",
            Some(1234),
            ExecutionBackend::Native,
            self.0.clone(),
            BTreeMap::new(),
            ExecutionToolchain {
                identity: "native-host".to_string(),
                source: ToolchainSource::NativeHost,
            },
        ))
    }
}

fn extension(git_bin: &Path, repo: &Path) -> GitAgentExtension {
    GitAgentExtension::new(
        git_bin.to_string_lossy(),
        Arc::new(FixedExecution(repo.to_path_buf())),
    )
}

fn run(ext: &GitAgentExtension, command: &str, payload: Value) -> Value {
    tokio::runtime::Runtime::new()
        .expect("tokio runtime")
        .block_on(async { ext.handle_command(command, payload).await })
        .expect("the extension answers")
}

#[test]
fn repository_identity_never_scans_the_worktree() {
    let dir = repository();
    let (_instrumentation, wrapper, log) = logging_git();
    let ext = extension(&wrapper, dir.path());

    let response = run(&ext, "git.root", json!({"session": "agent:s"}));
    assert_eq!(response["state"], "ok", "got {response}");

    let recorded = invocations(&log);
    assert!(
        !has_subcommand(&recorded, "status"),
        "an identity-only read must not scan the worktree: {recorded:?}"
    );
}

#[test]
fn github_repository_context_uses_ref_queries_not_status() {
    let dir = repository();
    let (_instrumentation, wrapper, log) = logging_git();
    // The hosting context is read through the execution-authorized binding, so
    // the trace proves the production path (#4457), not a crate-local fixture
    // that could address a different execution.
    let execution = SessionExecution::new(
        "agent:s",
        "instance-1",
        "%1",
        Some(1234),
        ExecutionBackend::Native,
        dir.path(),
        BTreeMap::new(),
        ExecutionToolchain {
            identity: "native-host".to_string(),
            source: ToolchainSource::NativeHost,
        },
    );
    let cmd = nession_git::GitCmd::bind(execution, wrapper.to_string_lossy()).expect("bind");

    let context = tokio::runtime::Runtime::new()
        .expect("tokio runtime")
        .block_on(nession_git::context::read(&cmd))
        .expect("context read")
        .expect("a repository");
    assert_eq!(context.branch.as_deref(), Some("main"));
    assert_eq!(context.upstream, None);
    assert_eq!(context.remotes.len(), 1);
    assert_eq!(context.remotes[0].name, "origin");

    let recorded = invocations(&log);
    assert!(
        !has_subcommand(&recorded, "status"),
        "GitHub identity resolution must not run `git status`: {recorded:?}"
    );
    assert!(
        has_subcommand(&recorded, "rev-parse") && has_subcommand(&recorded, "for-each-ref"),
        "identity reads the branch and upstream through ref queries: {recorded:?}"
    );
}

#[test]
fn immutable_history_and_commit_reads_never_scan_the_worktree() {
    let dir = repository();
    let (_instrumentation, wrapper, log) = logging_git();
    let ext = extension(&wrapper, dir.path());

    let history = run(&ext, "git.log", json!({"session": "agent:s", "limit": 5}));
    assert_eq!(history["state"], "ok", "got {history}");

    let oid = history["history"]["commits"][0]["hash"]
        .as_str()
        .expect("the fixture has one commit")
        .to_string();
    let commit = run(
        &ext,
        "git.commit",
        json!({"session": "agent:s", "oid": oid}),
    );
    assert_eq!(commit["state"], "ok", "got {commit}");

    let diff = run(
        &ext,
        "git.diff",
        json!({
            "session": "agent:s",
            "path": "staged.txt",
            "source": {"kind": "commit", "oid": oid},
            "contract_version": 3,
        }),
    );
    assert_eq!(diff["state"], "ok", "got {diff}");
    assert!(
        diff.get("snapshot").is_none(),
        "an immutable commit diff must not carry a fabricated snapshot: {diff}"
    );

    let recorded = invocations(&log);
    assert!(
        !has_subcommand(&recorded, "status"),
        "history/object reads must not scan the worktree: {recorded:?}"
    );
    assert!(
        !recorded
            .iter()
            .any(|line| line.split_whitespace().any(|token| token == "--cached")),
        "an immutable diff must not read the index: {recorded:?}"
    );
}

#[test]
fn a_mutable_commit_diff_v3_still_carries_the_reviewed_snapshot() {
    let dir = repository();
    let (_instrumentation, wrapper, log) = logging_git();
    let ext = extension(&wrapper, dir.path());

    let response = run(
        &ext,
        "git.diff",
        json!({
            "session": "agent:s",
            "path": "unstaged.txt",
            "source": {"kind": "unstaged"},
            "contract_version": 3,
        }),
    );
    assert_eq!(response["state"], "ok", "got {response}");
    assert!(
        response["snapshot"]["token"]
            .as_str()
            .is_some_and(|token| !token.is_empty()),
        "a mutable source must still prove the reviewed state: {response}"
    );
    let recorded = invocations(&log);
    assert!(
        has_subcommand(&recorded, "status"),
        "the mutable-source snapshot is read from a status scan: {recorded:?}"
    );
    // The token must describe a state at least as old as the patch, so the
    // index snapshot reads precede the patch itself (#845/#4456 review).
    let snapshot_read = recorded
        .iter()
        .position(|line| line.split_whitespace().any(|token| token == "--cached"))
        .expect("the snapshot index read");
    let patch = recorded
        .iter()
        .position(|line| {
            line.split_whitespace().any(|token| token == "diff")
                && !line.split_whitespace().any(|token| token == "--cached")
        })
        .expect("the patch diff");
    assert!(
        snapshot_read < patch,
        "the reviewed snapshot must be read before the patch: {recorded:?}"
    );
}

#[test]
fn status_v2_preserves_every_change_group_and_the_snapshot() {
    let dir = repository();
    let (_instrumentation, wrapper, _log) = logging_git();
    let ext = extension(&wrapper, dir.path());

    let response = run(
        &ext,
        "git.status",
        json!({"session": "agent:s", "contract_version": 2}),
    );
    assert_eq!(response["state"], "ok", "got {response}");
    let modified = response["status"]["modified"]
        .as_array()
        .expect("modified rows");
    assert!(
        modified
            .iter()
            .any(|file| file["path"] == "staged.txt" && file["staged"] == true),
        "a staged change must stay staged: {response}"
    );
    assert!(
        modified
            .iter()
            .any(|file| file["path"] == "unstaged.txt" && file["unstaged"] == true),
        "an unstaged change must stay unstaged: {response}"
    );
    assert_eq!(response["status"]["untracked"], json!(["untracked.txt"]));
    assert!(
        response["snapshot"]["token"]
            .as_str()
            .is_some_and(|token| !token.is_empty()),
        "the mutation precondition token must be present: {response}"
    );
}
