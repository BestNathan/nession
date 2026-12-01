//! `github.repository` resolves identity without a worktree scan (#4456).
//!
//! The trace is taken through an instrumented git executable, exactly as the
//! local provider's trace is: the assertion is about which commands ran, not
//! about what an implementation comment claims.

#![cfg(unix)]
#![allow(clippy::expect_used)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use async_trait::async_trait;
use nession_common::extension::AgentExtension;
use nession_common::session_env::{SessionEnvironment, SessionEnvironmentError};
use nession_git::{
    ContextUnavailable, ExecutionBackend, ExecutionContextResolver, ExecutionToolchain,
    GitExecutionManager, SessionExecution, ToolchainSource,
};
use nession_github::agent::GithubAgentExtension;
use nession_github::runtime::client::GithubClient;
use serde_json::json;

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

fn logging_git(instrumentation: &Path) -> (PathBuf, PathBuf) {
    let real = real_git();
    let log = instrumentation.join("git-invocations.log");
    let wrapper = instrumentation.join("git-logging");
    install_script(
        &wrapper,
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexec '{}' \"$@\"\n",
            log.to_string_lossy().replace('\'', "'\\''"),
            real.to_string_lossy().replace('\'', "'\\''")
        ),
    );
    (wrapper, log)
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

struct StaticExecution(PathBuf);

#[async_trait]
impl ExecutionContextResolver for StaticExecution {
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

struct NoEnvironment;

#[async_trait]
impl SessionEnvironment for NoEnvironment {
    async fn session_overrides(
        &self,
        _session: &str,
        _keys: Option<&[&str]>,
    ) -> Result<BTreeMap<String, String>, SessionEnvironmentError> {
        Ok(BTreeMap::new())
    }

    fn agent_variable(&self, _key: &str) -> Option<String> {
        None
    }
}

#[test]
fn github_repository_identity_never_scans_the_worktree() {
    let instrumentation = tempfile::tempdir().expect("instrumentation tempdir");
    let repo = tempfile::tempdir().expect("repo tempdir");
    git(repo.path(), &["init", "-q", "-b", "main"]);
    git(repo.path(), &["config", "user.name", "Nession Test"]);
    git(repo.path(), &["config", "user.email", "test@example.com"]);
    std::fs::write(repo.path().join("a.txt"), "one\n").expect("write");
    git(repo.path(), &["add", "a.txt"]);
    git(repo.path(), &["commit", "-qm", "initial"]);
    git(
        repo.path(),
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/acme/repo.git",
        ],
    );

    let (wrapper, log) = logging_git(instrumentation.path());
    let extension = GithubAgentExtension::with_execution(
        wrapper.to_string_lossy(),
        Arc::new(StaticExecution(repo.path().to_path_buf())),
        Arc::new(GithubClient::new(
            reqwest::Url::parse("http://127.0.0.1:9/").expect("url"),
            None,
        )),
        Arc::new(NoEnvironment),
        GitExecutionManager::new(Default::default()),
    );

    let response = tokio::runtime::Runtime::new()
        .expect("tokio runtime")
        .block_on(async {
            extension
                .handle_command("github.repository", json!({"session": "agent:s"}))
                .await
        })
        .expect("the extension answers");

    assert_eq!(response["state"], "ok", "got {response}");
    assert_eq!(response["resolution"], "resolved");
    assert_eq!(response["repository"]["owner"], "acme");
    assert_eq!(response["repository"]["repo"], "repo");
    assert_eq!(response["branch"], "main");

    let invocations = std::fs::read_to_string(&log).unwrap_or_default();
    assert!(
        !invocations
            .lines()
            .any(|line| { line.split_whitespace().any(|token| token == "status") }),
        "GitHub identity resolution must not run `git status`: {invocations}"
    );
}
