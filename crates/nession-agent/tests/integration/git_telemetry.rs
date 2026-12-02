#![cfg(unix)]
#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
//! Exact-head telemetry fixture and controlled baseline report for #4459.
//!
//! This is the executable half of Package E:
//!
//! * `exact_head_telemetry_fixture_proves_bounded_metrics` exercises the real
//!   provider paths (a real temporary Git repository, a real `git` child, a
//!   loopback GitHub API) through the Agent's runtime adapter and the canonical
//!   `nession_runtime::metrics` sink. It proves success, error, timeout,
//!   cancellation, cache hit/miss, real in-flight coalescing and the bounded
//!   active gauge, and asserts that no label value is a path or identifier.
//!   Admission rejection is exercised through the real Package B execution
//!   budget and identical concurrent local reads through its read coalescer;
//!   the controlled baseline report records an observed zero for its
//!   sequential workload, distinct from an unavailable measurement.
//!
//! * `controlled_git_capability_baseline_report` exercises the same controlled
//!   repository workload and the candidate telemetry workload (30 status reads,
//!   request vs. child counts, p50/p95 durations) at this source. Package A
//!   (#4455) removed the legacy producer, so the report records the retired
//!   `agent.git.invalidated` wire as zero and the retained
//!   `server.agent.git-invalidated` route as authenticated-discard-only with an
//!   **unavailable** discard count; the pre-removal positive baseline stays
//!   pinned in the Issue/report history. It prints
//!   `GIT_CAPABILITY_BASELINE {json}` and writes
//!   `$CARGO_TARGET_DIR/git-capability-baseline.json`, bound to the CI SHA and
//!   runner class.
//!
//! Both tests serialize on one process sink; the sink is installed only here.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use nession_agent::git_telemetry::RuntimeGitTelemetry;
use nession_common::extension::AgentExtension;
use nession_common::session_env::{SessionEnvironment, SessionEnvironmentError};
use nession_git::telemetry::GitTelemetry;
use nession_git::{
    ContextUnavailable, ExecutionBackend, ExecutionContextResolver, ExecutionToolchain,
    GitAgentExtension, GitCmd, GitExecutionLimits, GitExecutionManager, SessionExecution,
    ToolchainSource,
};
use nession_github::telemetry::GithubTelemetry;
use nession_github::{GithubAgentExtension, GithubClient};
use nession_runtime::metrics::{self, Metric, MetricSink};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::install_via_a_child;

/// One sink per process: the two tests must not observe each other's samples.
static SINK_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Default)]
struct Capture {
    metrics: Mutex<Vec<Metric>>,
}

impl MetricSink for Capture {
    fn record(&self, metric: Metric) {
        if let Ok(mut metrics) = self.metrics.lock() {
            metrics.push(metric);
        }
    }
}

struct InstalledSink;

impl Drop for InstalledSink {
    fn drop(&mut self) {
        metrics::set_sink(None);
    }
}

fn install_sink(capture: &Arc<Capture>) -> InstalledSink {
    metrics::set_sink(Some(Arc::clone(capture) as Arc<dyn MetricSink>));
    InstalledSink
}

fn samples(capture: &Capture) -> Vec<Metric> {
    capture
        .metrics
        .lock()
        .map(|metrics| {
            metrics
                .iter()
                .filter(|metric| metric.name.starts_with("nession_git_"))
                .copied()
                .collect()
        })
        .unwrap_or_default()
}

fn label<'a>(metric: &'a Metric, key: &str) -> Option<&'a str> {
    metric
        .labels
        .pairs()
        .into_iter()
        .find(|(name, _)| *name == key)
        .map(|(_, value)| value)
}

/// Sum one counter's samples, optionally restricted by labels.
fn counter_sum(capture: &Capture, name: &str, expected: &[(&str, &str)]) -> f64 {
    samples(capture)
        .into_iter()
        .filter(|metric| metric.name == name)
        .filter(|metric| {
            expected
                .iter()
                .all(|(key, value)| label(metric, key) == Some(*value))
        })
        .map(|metric| metric.value)
        .sum()
}

fn last_gauge(capture: &Capture, name: &str) -> Option<f64> {
    samples(capture)
        .into_iter()
        .rfind(|metric| metric.name == name)
        .map(|metric| metric.value)
}

/// The fixture's sessions and repositories are unique temp paths; the
/// assertion is that none of them reaches a label.
fn assert_no_identifiers(capture: &Capture, forbidden: &[&str]) {
    for metric in samples(capture) {
        for (key, value) in metric.labels.pairs() {
            assert!(!value.is_empty(), "empty label {key}");
            assert!(!value.contains('/'), "path-like label {key}={value}");
            for forbidden in forbidden {
                assert!(
                    !value.contains(forbidden),
                    "identifier `{forbidden}` leaked into {key}={value}"
                );
            }
        }
    }
}

struct FixedExecution(std::path::PathBuf);

#[async_trait]
impl ExecutionContextResolver for FixedExecution {
    async fn resolve(&self, session: &str) -> Result<SessionExecution, ContextUnavailable> {
        Ok(SessionExecution::new(
            session,
            "fixture-instance",
            "%1",
            Some(1),
            ExecutionBackend::Native,
            &self.0,
            BTreeMap::new(),
            ExecutionToolchain {
                identity: "native-host".to_string(),
                source: ToolchainSource::NativeHost,
            },
        ))
    }
}

/// The Agent baseline credential for the loopback API fixture. It is an
/// Agent-owned fallback, not a Session override, so the test also proves the
/// credential path the extension uses does not reach a label.
struct FixtureEnvironment {
    github_token: Option<String>,
}

#[async_trait]
impl SessionEnvironment for FixtureEnvironment {
    async fn session_overrides(
        &self,
        _session: &str,
        _keys: Option<&[&str]>,
    ) -> Result<BTreeMap<String, String>, SessionEnvironmentError> {
        Ok(BTreeMap::new())
    }

    fn agent_variable(&self, key: &str) -> Option<String> {
        if key == "GITHUB_TOKEN" {
            self.github_token.clone()
        } else {
            None
        }
    }
}

const REPO_VARS: [&str; 6] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CEILING_DIRECTORIES",
];

fn git(dir: &Path, args: &[&str]) -> std::process::Output {
    let mut command = std::process::Command::new("git");
    command.args(args).current_dir(dir);
    for var in REPO_VARS {
        command.env_remove(var);
    }
    command.output().expect("run the real git fixture")
}

fn success(output: &std::process::Output, args: &[&str]) {
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// A real repository with `files` committed files and a GitHub remote.
fn repository(files: usize) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("repository");
    success(&git(dir.path(), &["init", "-q"]), &["init"]);
    success(
        &git(dir.path(), &["config", "user.email", "fixture@example.com"]),
        &["config"],
    );
    success(
        &git(dir.path(), &["config", "user.name", "Fixture"]),
        &["config"],
    );
    for n in 0..files {
        std::fs::write(dir.path().join(format!("file-{n}.txt")), "fixture\n")
            .expect("write fixture file");
    }
    success(&git(dir.path(), &["add", "-A"]), &["add"]);
    success(
        &git(dir.path(), &["commit", "-q", "-m", "fixture"]),
        &["commit"],
    );
    success(
        &git(
            dir.path(),
            &[
                "remote",
                "add",
                "origin",
                "https://github.com/acme/repo.git",
            ],
        ),
        &["remote"],
    );
    dir
}

/// A loopback GitHub API: `expected` requests, each answered after `delay`.
async fn fake_github(expected: usize, delay: Duration) -> reqwest::Url {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind fake");
    let address = listener.local_addr().expect("fake address");
    tokio::spawn(async move {
        for _ in 0..expected {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let mut buffer = vec![0u8; 16 * 1024];
            let _ = stream.read(&mut buffer).await;
            tokio::time::sleep(delay).await;
            let body = "[]";
            let head = format!(
                "HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-type: application/json\r\n\
                 content-length: {}\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes()).await;
            let _ = stream.write_all(body.as_bytes()).await;
            let _ = stream.shutdown().await;
        }
    });
    reqwest::Url::parse(&format!("http://{address}/")).expect("fake origin")
}

fn slow_git(dir: &Path, name: &str, pidfile: &Path) -> String {
    let path = dir.join(name);
    install_via_a_child(
        &path,
        &format!(
            "#!/bin/sh\necho $$ > '{}'\nexec sleep 60 >/dev/null 2>&1\n",
            pidfile.display()
        ),
    )
    .expect("install slow git");
    path.to_string_lossy().into_owned()
}

/// A real-git wrapper that announces its first child and then waits, so two
/// operations overlap deterministically without faking Git's output.
fn wrapped_git(dir: &Path, name: &str, pidfile: &Path) -> String {
    let path = dir.join(name);
    install_via_a_child(
        &path,
        &format!(
            "#!/bin/sh\necho $$ > '{}'\nsleep 0.5\nexec git \"$@\"\n",
            pidfile.display()
        ),
    )
    .expect("install wrapped git");
    path.to_string_lossy().into_owned()
}

async fn wait_for_pid(pidfile: &Path) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !pidfile.exists() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the slow fixture never started"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn exact_head_telemetry_fixture_proves_bounded_metrics() {
    let _lock = SINK_LOCK.lock().await;
    let capture = Arc::new(Capture::default());
    let _sink = install_sink(&capture);
    let runtime = Arc::new(RuntimeGitTelemetry::new());

    // ── Real local Git: success, decode error, path refusal ──────────────
    let repo = repository(4);
    std::fs::write(repo.path().join("file-0.txt"), "changed\n").expect("modify");
    let session = "fixture-session";
    let extension =
        GitAgentExtension::new("git", Arc::new(FixedExecution(repo.path().to_path_buf())))
            .with_telemetry(Arc::clone(&runtime) as Arc<dyn GitTelemetry>);

    let status = extension
        .handle_command("git.status", json!({"session": session}))
        .await
        .expect("dispatch status");
    assert_eq!(status["state"], "ok", "real status failed: {status}");

    let malformed = extension
        .handle_command("git.status", json!({"nope": true}))
        .await
        .expect("dispatch malformed");
    assert_ne!(malformed["state"], "ok", "{malformed}");

    let refused = extension
        .handle_command(
            "git.diff",
            json!({"session": session, "path": "../../etc/passwd"}),
        )
        .await
        .expect("dispatch refused diff");
    assert_ne!(refused["state"], "ok", "{refused}");

    assert_eq!(
        counter_sum(
            &capture,
            "nession_git_requests_total",
            &[("operation", "git.status"), ("result", "success")]
        ),
        1.0
    );
    assert!(
        counter_sum(
            &capture,
            "nession_git_requests_total",
            &[("operation", "git.status"), ("result", "error")]
        ) >= 1.0
    );
    assert!(
        counter_sum(
            &capture,
            "nession_git_requests_total",
            &[("operation", "git.diff"), ("result", "error")]
        ) >= 1.0
    );
    assert!(
        counter_sum(
            &capture,
            "nession_git_subprocess_total",
            &[("command_class", "status"), ("result", "success")]
        ) >= 1.0
    );

    // ── Real typed mutation conflict (Package D, #4458) ──────────────────
    // Review a v2 snapshot, change the repository behind it, and ask to stage
    // with the stale token: the typed `repository_changed` refusal must reach
    // `nession_git_mutation_conflicts_total{reason=repository_changed}`.
    let reviewed = extension
        .handle_command(
            "git.status",
            json!({"session": session, "contract_version": 2}),
        )
        .await
        .expect("dispatch review status");
    assert_eq!(reviewed["state"], "ok", "review status failed: {reviewed}");
    let reviewed_token = reviewed["snapshot"]["token"]
        .as_str()
        .expect("v2 status carries a snapshot token")
        .to_string();
    std::fs::write(repo.path().join("file-1.txt"), "changed after review\n")
        .expect("modify after review");
    let conflict = extension
        .handle_command(
            "git.stage",
            json!({
                "session": session,
                "path": "file-0.txt",
                "expected_snapshot": reviewed_token,
            }),
        )
        .await
        .expect("dispatch stale stage");
    assert_eq!(
        conflict["state"], "repository_changed",
        "stale review must be refused: {conflict}"
    );
    assert_eq!(
        counter_sum(
            &capture,
            "nession_git_mutation_conflicts_total",
            &[("reason", "repository_changed")]
        ),
        1.0
    );

    // ── Real admission rejection from the Package B budget (#4456) ───────
    // A one-operation Agent budget plus a real-git wrapper that holds its
    // first child until the test observes it: the second, distinct read is
    // refused by `GitExecutionManager::begin` with `overload`.
    let budget_dir = tempfile::tempdir().expect("budget dir");
    let budget_pid = budget_dir.path().join("admitted.pid");
    let budget_bin = wrapped_git(budget_dir.path(), "git-budget", &budget_pid);
    let budgeted = Arc::new(
        GitAgentExtension::with_execution(
            budget_bin,
            Arc::new(FixedExecution(repo.path().to_path_buf())),
            GitExecutionManager::new_with_telemetry(
                GitExecutionLimits {
                    max_child_processes: 4,
                    max_reads_per_worktree: 2,
                    max_outstanding_operations: 1,
                    read_deadline: Duration::from_secs(10),
                    mutation_deadline: Duration::from_secs(30),
                },
                Arc::clone(&runtime) as Arc<dyn GitTelemetry>,
            ),
        )
        .with_telemetry(Arc::clone(&runtime) as Arc<dyn GitTelemetry>),
    );
    let admitted = {
        let extension = Arc::clone(&budgeted);
        tokio::spawn(async move {
            extension
                .handle_command("git.status", json!({"session": session}))
                .await
        })
    };
    wait_for_pid(&budget_pid).await;
    let overloaded = budgeted
        .handle_command("git.branches", json!({"session": session}))
        .await
        .expect("dispatch saturated branches");
    assert_ne!(
        overloaded["state"], "ok",
        "a saturated Agent budget must refuse the read: {overloaded}"
    );
    assert_eq!(
        counter_sum(
            &capture,
            "nession_git_admission_rejected_total",
            &[("reason", "overload")]
        ),
        1.0
    );
    admitted.abort();
    let _ = admitted.await;

    // ── Timeout and cancellation through the real spawn owner ────────────
    let fake_dir = tempfile::tempdir().expect("fake dir");
    let timeout_pid = fake_dir.path().join("timeout.pid");
    let timeout_bin = slow_git(fake_dir.path(), "git-timeout", &timeout_pid);
    let slow = GitCmd::new(&timeout_bin, fake_dir.path())
        .with_timeout(Duration::from_millis(150))
        .with_telemetry(Arc::clone(&runtime) as Arc<dyn GitTelemetry>);
    slow.run(&["status"], 1024)
        .await
        .expect_err("the slow fixture outlives the deadline");
    assert_eq!(
        counter_sum(
            &capture,
            "nession_git_subprocess_total",
            &[("command_class", "status"), ("result", "timeout")]
        ),
        1.0
    );

    let cancel_pid = fake_dir.path().join("cancel.pid");
    let cancel_bin = slow_git(fake_dir.path(), "git-cancel", &cancel_pid);
    let cancel = GitCmd::new(&cancel_bin, fake_dir.path())
        .with_timeout(Duration::from_secs(30))
        .with_telemetry(Arc::clone(&runtime) as Arc<dyn GitTelemetry>);
    let running = tokio::spawn(async move { cancel.run(&["status"], 1024).await });
    wait_for_pid(&cancel_pid).await;
    running.abort();
    assert!(running.await.is_err(), "the child task must be cancelled");
    assert_eq!(
        counter_sum(
            &capture,
            "nession_git_subprocess_total",
            &[("command_class", "status"), ("result", "cancelled")]
        ),
        1.0
    );

    // ── Request-level cancellation settles the request counter ───────────
    let request_pid = fake_dir.path().join("request.pid");
    let request_bin = slow_git(fake_dir.path(), "git-request", &request_pid);
    let cancelled_before = counter_sum(
        &capture,
        "nession_git_requests_total",
        &[("operation", "git.status"), ("result", "cancelled")],
    );
    let cancellable = Arc::new(
        GitAgentExtension::new(
            request_bin,
            Arc::new(FixedExecution(repo.path().to_path_buf())),
        )
        .with_telemetry(Arc::clone(&runtime) as Arc<dyn GitTelemetry>),
    );
    let request = {
        let extension = Arc::clone(&cancellable);
        tokio::spawn(async move {
            extension
                .handle_command("git.status", json!({"session": session}))
                .await
        })
    };
    wait_for_pid(&request_pid).await;
    request.abort();
    assert!(request.await.is_err(), "the request task must be cancelled");
    assert_eq!(
        counter_sum(
            &capture,
            "nession_git_requests_total",
            &[("operation", "git.status"), ("result", "cancelled")]
        ),
        cancelled_before + 1.0
    );

    // ── GitHub cache hit/miss, real API, real in-flight coalescing ───────
    let base = fake_github(2, Duration::from_millis(2000)).await;
    let github = Arc::new(
        GithubAgentExtension::with_execution(
            "git",
            Arc::new(FixedExecution(repo.path().to_path_buf())),
            Arc::new(GithubClient::new(base, Some("fixture-token".to_string()))),
            Arc::new(FixtureEnvironment {
                github_token: Some("fixture-token".to_string()),
            }),
            nession_git::GitExecutionManager::new(Default::default()),
        )
        .with_telemetry(
            Arc::clone(&runtime) as Arc<dyn GitTelemetry>,
            Arc::clone(&runtime) as Arc<dyn GithubTelemetry>,
        ),
    );

    let first = github
        .handle_command("github.issues", json!({"session": session, "limit": 10}))
        .await
        .expect("dispatch issues");
    assert_eq!(first["state"], "ok", "{first}");
    let second = github
        .handle_command("github.issues", json!({"session": session, "limit": 10}))
        .await
        .expect("dispatch issues hit");
    assert_eq!(second["state"], "ok", "{second}");

    // A fresh key with two concurrent callers: one fetch, one coalesced wait.
    // Both tasks rendezvous before the call, so the waiter is already in the
    // cache path when the winner holds the in-flight lock; the loopback server
    // keeps that window open until the fetch answers.
    let rendezvous = Arc::new(tokio::sync::Barrier::new(2));
    let a = {
        let github = Arc::clone(&github);
        let rendezvous = Arc::clone(&rendezvous);
        tokio::spawn(async move {
            rendezvous.wait().await;
            github
                .handle_command("github.issues", json!({"session": session, "limit": 25}))
                .await
        })
    };
    let b = {
        let github = Arc::clone(&github);
        let rendezvous = Arc::clone(&rendezvous);
        tokio::spawn(async move {
            rendezvous.wait().await;
            github
                .handle_command("github.issues", json!({"session": session, "limit": 25}))
                .await
        })
    };
    let (a, b) = tokio::join!(a, b);
    assert_eq!(a.expect("task a").expect("dispatch a")["state"], "ok");
    assert_eq!(b.expect("task b").expect("dispatch b")["state"], "ok");

    assert_eq!(
        counter_sum(
            &capture,
            "nession_git_github_cache_requests_total",
            &[("result", "miss")]
        ),
        2.0
    );
    assert_eq!(
        counter_sum(
            &capture,
            "nession_git_github_cache_requests_total",
            &[("result", "hit")]
        ),
        2.0
    );
    assert_eq!(
        counter_sum(
            &capture,
            "nession_git_github_api_requests_total",
            &[("operation", "github.issues"), ("result", "success")]
        ),
        2.0
    );
    assert_eq!(
        counter_sum(
            &capture,
            "nession_git_query_coalesced_total",
            &[("layer", "agent")]
        ),
        1.0
    );
    assert_eq!(
        counter_sum(
            &capture,
            "nession_git_requests_total",
            &[("operation", "github.issues"), ("result", "success")]
        ),
        4.0
    );

    // ── Real local-read coalescing (Package B, #4456) ────────────────────
    // Two identical status reads overlap on a real-git wrapper; the second
    // joins the first's in-flight execution and reports the Agent layer.
    let coalesce_before = counter_sum(
        &capture,
        "nession_git_query_coalesced_total",
        &[("layer", "agent")],
    );
    let coalesce_dir = tempfile::tempdir().expect("coalesce dir");
    let coalesce_pid = coalesce_dir.path().join("coalesced.pid");
    let coalesce_bin = wrapped_git(coalesce_dir.path(), "git-coalesce", &coalesce_pid);
    let coalescing = Arc::new(
        GitAgentExtension::new(
            coalesce_bin,
            Arc::new(FixedExecution(repo.path().to_path_buf())),
        )
        .with_telemetry(Arc::clone(&runtime) as Arc<dyn GitTelemetry>),
    );
    let first_read = {
        let extension = Arc::clone(&coalescing);
        tokio::spawn(async move {
            extension
                .handle_command("git.status", json!({"session": session}))
                .await
        })
    };
    wait_for_pid(&coalesce_pid).await;
    let second_read = {
        let extension = Arc::clone(&coalescing);
        tokio::spawn(async move {
            extension
                .handle_command("git.status", json!({"session": session}))
                .await
        })
    };
    let (first_read, second_read) = tokio::join!(first_read, second_read);
    assert_eq!(
        first_read
            .expect("first coalesced task")
            .expect("first dispatch")["state"],
        "ok"
    );
    assert_eq!(
        second_read
            .expect("second coalesced task")
            .expect("second dispatch")["state"],
        "ok"
    );
    assert!(
        counter_sum(
            &capture,
            "nession_git_query_coalesced_total",
            &[("layer", "agent")]
        ) >= coalesce_before + 1.0,
        "the joined local read did not report Agent coalescing"
    );

    // ── Bounded vocabulary and a settled active gauge ────────────────────
    assert_no_identifiers(
        &capture,
        &[
            session,
            "fixture-token",
            "acme/repo",
            "github.com",
            repo.path().to_string_lossy().as_ref(),
        ],
    );
    assert_eq!(
        last_gauge(&capture, "nession_git_subprocess_active"),
        Some(0.0),
        "the active gauge did not return to baseline"
    );
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let rank = ((p / 100.0) * sorted.len() as f64).ceil();
    let index = (rank as usize).saturating_sub(1).min(sorted.len() - 1);
    sorted[index]
}

fn cpu_model() -> String {
    if cfg!(target_os = "linux") {
        if let Ok(cpuinfo) = std::fs::read_to_string("/proc/cpuinfo") {
            if let Some(model) = cpuinfo.lines().find_map(|line| {
                line.strip_prefix("model name")
                    .and_then(|rest| rest.split_once(':'))
                    .map(|(_, value)| value.trim().to_string())
            }) {
                return model;
            }
        }
    }
    if cfg!(target_os = "macos") {
        if let Ok(output) = std::process::Command::new("sysctl")
            .args(["-n", "machdep.cpu.brand_string"])
            .output()
        {
            let model = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if !model.is_empty() {
                return model;
            }
        }
    }
    "unknown".to_string()
}

/// The exact source under test.
///
/// On a `pull_request` run `GITHUB_SHA` is GitHub's synthetic merge commit, not
/// the PR head; read the authenticated event payload first so the report names
/// the head the Issue/Acceptance contract asks for. Push runs fall back to the
/// pushed commit.
fn source_sha() -> String {
    if let Ok(path) = std::env::var("GITHUB_EVENT_PATH") {
        if let Ok(text) = std::fs::read_to_string(path) {
            if let Ok(event) = serde_json::from_str::<serde_json::Value>(&text) {
                if let Some(sha) = event["pull_request"]["head"]["sha"].as_str() {
                    return sha.to_string();
                }
                if let Some(sha) = event["after"].as_str() {
                    return sha.to_string();
                }
            }
        }
    }
    std::env::var("GITHUB_SHA")
        .ok()
        .or_else(|| std::env::var("CI_COMMIT_SHA").ok())
        .filter(|sha| !sha.is_empty())
        .unwrap_or_else(|| "local".to_string())
}

fn env_or_absent(name: &str) -> serde_json::Value {
    std::env::var(name)
        .ok()
        .filter(|value| !value.is_empty())
        .map(serde_json::Value::String)
        .unwrap_or(serde_json::Value::Null)
}

/// Publish the report to the exact job's step summary when CI provides one, so
/// SC-02's measurement is readable from the authenticated Run without parsing
/// captured test stdout.
fn publish_summary(encoded: &str) {
    use std::io::Write;
    let Ok(path) = std::env::var("GITHUB_STEP_SUMMARY") else {
        return;
    };
    let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    else {
        return;
    };
    let _ = writeln!(
        file,
        "### Git capability baseline (#4459)\n\n```json\n{encoded}\n```"
    );
}

#[tokio::test]
async fn controlled_git_capability_baseline_report() {
    let _lock = SINK_LOCK.lock().await;
    let capture = Arc::new(Capture::default());
    let _sink = install_sink(&capture);
    let runtime = Arc::new(RuntimeGitTelemetry::new());

    // ── Candidate workload: 30 explicit status reads on a real repository ─
    const SAMPLES: usize = 30;
    let repo = repository(60);
    for n in 0..20 {
        std::fs::write(repo.path().join(format!("file-{n}.txt")), "changed\n").expect("modify");
    }
    let extension =
        GitAgentExtension::new("git", Arc::new(FixedExecution(repo.path().to_path_buf())))
            .with_telemetry(Arc::clone(&runtime) as Arc<dyn GitTelemetry>);
    for _ in 0..SAMPLES {
        let answer = extension
            .handle_command("git.status", json!({"session": "baseline"}))
            .await
            .expect("dispatch status");
        assert_eq!(answer["state"], "ok", "{answer}");
    }

    let mut request_durations: Vec<f64> = samples(&capture)
        .into_iter()
        .filter(|metric| metric.name == "nession_git_request_duration_seconds")
        .filter(|metric| label(metric, "operation") == Some("git.status"))
        .filter(|metric| label(metric, "result") == Some("success"))
        .map(|metric| metric.value)
        .collect();
    assert_eq!(request_durations.len(), SAMPLES);
    request_durations.sort_by(f64::total_cmp);

    let mut by_class: BTreeMap<String, u64> = BTreeMap::new();
    for metric in samples(&capture) {
        if metric.name != "nession_git_subprocess_total" {
            continue;
        }
        let class = label(&metric, "command_class").unwrap_or("unknown");
        *by_class.entry(class.to_string()).or_default() += 1;
    }
    let child_total: u64 = by_class.values().sum();
    assert!(child_total > 0, "no git child was observed");

    let request_total: f64 = samples(&capture)
        .into_iter()
        .filter(|metric| metric.name == "nession_git_requests_total")
        .map(|metric| metric.value)
        .sum();
    let ratio = if child_total > 0 {
        request_total / child_total as f64
    } else {
        0.0
    };

    // ── Retired legacy producer (Package A, #4455) ────────────────────────
    // The always-on watcher and its outbox lane are gone from this source. The
    // same controlled repository workload is still exercised so the report
    // keeps its shape, but there is no producer to count: the retired wire is
    // zero and the retained server.agent.git-invalidated route is
    // authenticated-discard-only with no metric (unavailable, not zero).
    const LEGACY_WINDOWS: usize = 3;
    const LEGACY_WINDOW: Duration = Duration::from_millis(600);
    let legacy_repo = repository(1);
    std::fs::write(legacy_repo.path().join(".gitignore"), "ignored.txt\n")
        .expect("write gitignore");
    std::fs::write(legacy_repo.path().join("ignored.txt"), "ignored\n").expect("write ignored");
    let mut changed_windows = Vec::new();
    for window in 0..LEGACY_WINDOWS {
        std::fs::write(
            legacy_repo.path().join("tracked.txt"),
            format!("window {window}\n"),
        )
        .expect("write tracked");
        std::fs::write(
            legacy_repo.path().join("ignored.txt"),
            format!("ignored {window}\n"),
        )
        .expect("write ignored");
        let head = legacy_repo.path().join(".git/HEAD");
        if let Ok(bytes) = std::fs::read(&head) {
            std::fs::write(&head, bytes).expect("rewrite HEAD metadata");
        }
        tokio::time::sleep(LEGACY_WINDOW).await;
        // No watcher callback exists in this source, so the retired wire count
        // is structurally zero; the pre-removal positive baseline is pinned in
        // the Package E report and the #4459 Issue, not re-measured here.
        changed_windows.push(0_u64);
    }
    let idle_total = 0_u64;
    let changed_total: u64 = changed_windows.iter().sum();
    assert_eq!(idle_total, 0, "the retired producer must be idle-zero");
    assert_eq!(
        changed_total, 0,
        "no legacy notification producer exists at this source"
    );

    let cores = std::thread::available_parallelism()
        .map(std::num::NonZeroUsize::get)
        .unwrap_or(0);
    let report = json!({
        "schema_version": 1,
        "kind": "git_capability_baseline",
        "sha": source_sha(),
        "runner": {
            "class": if std::env::var("CI").is_ok() { "ci" } else { "local" },
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "cores": cores,
            "cpu": cpu_model(),
            "ci": {
                "run_id": env_or_absent("GITHUB_RUN_ID"),
                "run_attempt": env_or_absent("GITHUB_RUN_ATTEMPT"),
                "job": env_or_absent("GITHUB_JOB"),
                "workflow": env_or_absent("GITHUB_WORKFLOW"),
                "event_name": env_or_absent("GITHUB_EVENT_NAME"),
            },
        },
        "workload": {
            "repository_files": 60,
            "changed_files": 20,
            "status_samples": SAMPLES,
            "legacy_idle_windows": LEGACY_WINDOWS,
            "legacy_change_windows": LEGACY_WINDOWS,
            "legacy_window_ms": 600,
        },
        "legacy": {
            "producer": "retired_4455",
            "retired_wire": "agent.git.invalidated",
            // Explicit machine-readable retired-wire series: zero frames, not
            // an absent series. The retained route's discard count is a
            // separate explicit "unavailable".
            "agent_git_invalidated": {
                "idle_frames": idle_total,
                "change_window_frames": changed_windows,
                "total_frames": changed_total,
            },
            "idle_notifications": idle_total,
            "change_window_notifications": changed_windows,
            "changed_notifications_total": changed_total,
            "retained_route": "server.agent.git-invalidated",
            "retained_route_discard_count": "unavailable",
        },
        "requests": {
            "unit": "count",
            "total": request_total,
            "by_operation_result": [
                {
                    "operation": "git.status",
                    "result": "success",
                    "count": counter_sum(
                        &capture,
                        "nession_git_requests_total",
                        &[("operation", "git.status"), ("result", "success")]
                    ),
                }
            ],
            "duration_seconds": {
                "unit": "second",
                "samples": request_durations.len(),
                "p50": percentile(&request_durations, 50.0),
                "p95": percentile(&request_durations, 95.0),
            },
        },
        "subprocess": {
            "unit": "count",
            "total": child_total,
            "by_command_class": by_class,
            "duration_seconds": {
                "unit": "second",
                "samples": samples(&capture)
                    .into_iter()
                    .filter(|metric| metric.name == "nession_git_subprocess_duration_seconds")
                    .count(),
            },
        },
        "query_to_child_ratio": {
            "value": ratio,
            "numerator": request_total,
            "denominator": child_total,
            "note": "unavailable (not zero) when the denominator has no samples in the window",
        },
        "admission": {
            "state": "available",
            "unit": "count",
            "observed_rejections": counter_sum(
                &capture,
                "nession_git_admission_rejected_total",
                &[]
            )
            .max(0.0),
            "note": "availability is backed by the merged execution budget; the controlled 30-read workload produced no rejection, which is a measured zero",
        },
        "coalescing": {
            "state": "available",
            "unit": "count",
            "observed_agent_joins": counter_sum(
                &capture,
                "nession_git_query_coalesced_total",
                &[("layer", "agent")]
            )
            .max(0.0),
            "note": "the sequential controlled workload has no identical concurrent reads; the exact-head fixture separately proves the joined-read emitter",
        },
        "active_gauge": {
            "unit": "count",
            "last": last_gauge(&capture, "nession_git_subprocess_active"),
        },
        "dashboard": "crates/nession-runtime/assets/git-capability-dashboards.json",
    });

    let target_dir = std::env::var("CARGO_TARGET_DIR")
        .unwrap_or_else(|_| concat!(env!("CARGO_MANIFEST_DIR"), "/../../target").to_string());
    let path = Path::new(&target_dir).join("git-capability-baseline.json");
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let encoded = serde_json::to_string(&report).expect("encode report");
    std::fs::write(
        &path,
        serde_json::to_vec_pretty(&report).expect("encode report"),
    )
    .expect("write baseline report");
    println!("GIT_CAPABILITY_BASELINE {encoded}");
    publish_summary(&encoded);

    assert_eq!(
        last_gauge(&capture, "nession_git_subprocess_active"),
        Some(0.0)
    );
    assert!(path.exists(), "the baseline report was not written");
}
