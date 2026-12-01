//! Package C: Native execution-context binding, stale-generation refusal and
//! fail-closed Sandbox (#4457).
//!
//! These are the exact-head Native/negative tests behind SC-01. They use real
//! temporary Git repositories and a fake authorized resolver; no tmux, Sandbox
//! host or network is involved.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use nession_common::extension::AgentExtension;
use nession_git::{
    ContextUnavailable, ExecutionBackend, ExecutionContextResolver, ExecutionToolchain,
    GitAgentExtension, SandboxExecution, SessionExecution, ToolchainSource,
};
use serde_json::json;

fn git(dir: &Path, args: &[&str]) -> std::process::Output {
    std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.com")
        .output()
        .expect("run git")
}

fn repository() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    assert!(git(dir.path(), &["init", "-q"]).status.success());
    std::fs::write(dir.path().join("a.txt"), "a").unwrap();
    assert!(git(dir.path(), &["add", "a.txt"]).status.success());
    assert!(git(dir.path(), &["commit", "-q", "-m", "initial"])
        .status
        .success());
    dir
}

fn native(instance: &str, workdir: &Path) -> SessionExecution {
    native_pane(instance, "%3", workdir)
}

fn native_pane(instance: &str, pane: &str, workdir: &Path) -> SessionExecution {
    SessionExecution::new(
        "agent1:dev",
        instance,
        pane,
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

fn sandbox(workdir: &Path) -> SessionExecution {
    SessionExecution::new(
        "agent1:dev",
        "instance-1",
        "%3",
        Some(4242),
        ExecutionBackend::Sandbox(SandboxExecution {
            execution_id: "exec-1".to_string(),
            backend: "bwrap".to_string(),
            policy_digest: "sha256:abc".to_string(),
        }),
        workdir,
        BTreeMap::new(),
        ExecutionToolchain {
            identity: "sandbox:sha256:abc".to_string(),
            source: ToolchainSource::SandboxComposition,
        },
    )
}

/// A resolver that answers with a fixed sequence, repeating the last entry.
/// The real Agent resolver is queried once for admission and once for
/// revalidation, so a two-entry sequence models "the execution changed mid
/// request".
struct SequenceResolver {
    calls: AtomicUsize,
    contexts: Vec<SessionExecution>,
    failure: Option<ContextUnavailable>,
}

impl SequenceResolver {
    fn new(contexts: Vec<SessionExecution>) -> Self {
        Self {
            calls: AtomicUsize::new(0),
            contexts,
            failure: None,
        }
    }

    fn failing(failure: ContextUnavailable) -> Self {
        Self {
            calls: AtomicUsize::new(0),
            contexts: Vec::new(),
            failure: Some(failure),
        }
    }
}

#[async_trait]
impl ExecutionContextResolver for SequenceResolver {
    async fn resolve(&self, _session: &str) -> Result<SessionExecution, ContextUnavailable> {
        if let Some(failure) = &self.failure {
            return Err(failure.clone());
        }
        let index = self
            .calls
            .fetch_add(1, Ordering::SeqCst)
            .min(self.contexts.len().saturating_sub(1));
        self.contexts
            .get(index)
            .cloned()
            .ok_or_else(|| ContextUnavailable::new("test_empty", "no context"))
    }
}

fn extension(resolver: Arc<SequenceResolver>) -> GitAgentExtension {
    GitAgentExtension::new("git", resolver)
}

#[tokio::test]
async fn a_read_whose_execution_changed_before_publishing_is_refused() {
    let dir = repository();
    let resolver = Arc::new(SequenceResolver::new(vec![
        native("instance-1", dir.path()),
        native("instance-2", dir.path()),
    ]));
    let response = extension(resolver)
        .handle_command("git.status", json!({"session": "agent1:dev"}))
        .await
        .unwrap();
    assert_eq!(response["state"], "unavailable", "{response}");
    assert_eq!(
        response["reason"], "execution_context_changed",
        "{response}"
    );
}

#[tokio::test]
async fn a_pane_generation_change_within_one_instance_is_refused() {
    let dir = repository();
    let resolver = Arc::new(SequenceResolver::new(vec![
        native_pane("instance-1", "%3", dir.path()),
        native_pane("instance-1", "%4", dir.path()),
    ]));
    let response = extension(resolver)
        .handle_command("git.status", json!({"session": "agent1:dev"}))
        .await
        .unwrap();
    assert_eq!(response["state"], "unavailable", "{response}");
    assert_eq!(
        response["reason"], "execution_context_changed",
        "{response}"
    );
}

#[tokio::test]
async fn a_resolved_context_refusal_is_reported_not_retried_on_another_backend() {
    let resolver = Arc::new(SequenceResolver::failing(ContextUnavailable::new(
        "session_instance_stale",
        "the Session instance changed",
    )));
    let response = extension(resolver)
        .handle_command("git.root", json!({"session": "agent1:dev"}))
        .await
        .unwrap();
    assert_eq!(response["state"], "unavailable", "{response}");
    assert_eq!(response["reason"], "session_instance_stale", "{response}");
}

#[tokio::test]
async fn a_mutation_revalidates_after_the_lock_and_does_not_apply() {
    let dir = repository();
    std::fs::write(dir.path().join("new.txt"), "new").unwrap();
    let resolver = Arc::new(SequenceResolver::new(vec![
        native("instance-1", dir.path()),
        native("instance-2", dir.path()),
    ]));
    let response = extension(resolver)
        .handle_command(
            "git.stage",
            json!({
                "session": "agent1:dev",
                "path": "new.txt",
                "expected_snapshot": "reviewed"
            }),
        )
        .await
        .unwrap();
    assert_eq!(response["state"], "unavailable", "{response}");
    assert_eq!(
        response["reason"], "execution_context_changed",
        "{response}"
    );
    let status = git(dir.path(), &["status", "--porcelain"]);
    let status = String::from_utf8_lossy(&status.stdout);
    assert!(
        status.contains("?? new.txt") && !status.contains("A  new.txt"),
        "the refused mutation must not stage anything: {status:?}"
    );
}

/// #4458 merge regression: every read unit revalidates the execution before it
/// publishes, not only `git.status`. The sequence models the Pane being
/// recreated while each read's child was running.
#[tokio::test]
async fn every_read_unit_refuses_a_successor_execution_after_the_read() {
    let dir = repository();
    std::fs::write(dir.path().join("new.txt"), "new").unwrap();
    let head = String::from_utf8_lossy(&git(dir.path(), &["rev-parse", "HEAD"]).stdout)
        .trim()
        .to_string();
    let requests = [
        (
            "git.preview",
            json!({"session": "agent1:dev", "path": "new.txt", "expected": "untracked"}),
        ),
        ("git.root", json!({"session": "agent1:dev"})),
        ("git.log", json!({"session": "agent1:dev"})),
        ("git.commit", json!({"session": "agent1:dev", "oid": head})),
        ("git.branches", json!({"session": "agent1:dev"})),
        ("git.worktrees", json!({"session": "agent1:dev"})),
    ];
    for (command, payload) in requests {
        let resolver = Arc::new(SequenceResolver::new(vec![
            native("instance-1", dir.path()),
            native("instance-2", dir.path()),
        ]));
        let response = extension(resolver)
            .handle_command(command, payload)
            .await
            .unwrap();
        assert_eq!(response["state"], "unavailable", "{command}: {response}");
        assert_eq!(
            response["reason"], "execution_context_changed",
            "{command}: {response}"
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn an_unsupported_sandbox_context_never_spawns_host_git() {
    use std::os::unix::fs::PermissionsExt;

    let dir = repository();
    let marker = dir.path().join("git-was-spawned");
    let fake_git = dir.path().join("fake-git");
    std::fs::write(
        &fake_git,
        format!(
            "#!/bin/sh\nprintf invoked > '{}'\nexit 1\n",
            marker.display()
        ),
    )
    .unwrap();
    let mut permissions = std::fs::metadata(&fake_git).unwrap().permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&fake_git, permissions).unwrap();

    let resolver = Arc::new(SequenceResolver::new(vec![sandbox(dir.path())]));
    let extension = GitAgentExtension::new(fake_git.to_string_lossy().to_string(), resolver);
    let response = extension
        .handle_command("git.status", json!({"session": "agent1:dev"}))
        .await
        .unwrap();
    assert_eq!(response["state"], "unavailable", "{response}");
    assert_eq!(
        response["reason"], "sandbox_execution_unsupported",
        "{response}"
    );
    assert!(
        response["message"]
            .as_str()
            .unwrap()
            .contains("will not fall back to host Git"),
        "{response}"
    );
    assert!(
        !marker.exists(),
        "binding a Sandbox context must refuse before constructing a child"
    );
}

#[tokio::test]
async fn the_root_answer_comes_from_the_authorized_execution() {
    let dir = repository();
    let nested = dir.path().join("src/deep");
    std::fs::create_dir_all(&nested).unwrap();
    let resolver = Arc::new(SequenceResolver::new(vec![native("instance-1", &nested)]));
    let response = extension(resolver)
        .handle_command("git.root", json!({"session": "agent1:dev"}))
        .await
        .unwrap();
    assert_eq!(response["state"], "ok", "{response}");
    assert_eq!(
        std::fs::canonicalize(response["root"].as_str().unwrap()).unwrap(),
        std::fs::canonicalize(dir.path()).unwrap()
    );
    let _: PathBuf = nested;
}
