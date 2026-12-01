//! Barrier-controlled runtime proof for the Git execution budget (#4456).
//!
//! Each test drives the real `GitAgentExtension` entry point against a fake
//! `git` executable that records every invocation and blocks on a release file
//! the test creates. That makes child-process concurrency, queue time and
//! cancellation observable without relying on timing luck:
//!
//! - a burst of identical reads executes once;
//! - different contexts never share an answer;
//! - the per-worktree, global-child and outstanding-operation bounds hold;
//! - one absolute deadline covers queueing and subprocess time;
//! - timeout and cancellation settle every permit and child;
//! - overload is an explicit `busy` answer rather than unbounded queueing.

#![cfg(unix)]
#![allow(clippy::expect_used, clippy::indexing_slicing)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use nession_common::extension::AgentExtension;
use nession_common::session_env::{SessionEnvironment, SessionEnvironmentError};
use nession_git::{GitAgentExtension, GitExecutionLimits, GitExecutionManager, WorkdirResolver};
use serde_json::{json, Value};
use tokio::task::JoinHandle;

const BARRIER_TIMEOUT: Duration = Duration::from_secs(10);
const SETTLE: Duration = Duration::from_millis(400);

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

/// The fake git: logs its pid and argv, then blocks on the release file for
/// the modes a read actually waits on.
const FAKE_GIT: &str = r#"#!/bin/sh
printf 'pid=%s %s\n' "$$" "$*" >> "$NESS_TEST_LOG"
mode=""
for arg in "$@"; do
  case "$arg" in
    --version|rev-parse|log|branch|for-each-ref|remote) mode="$arg"; break;;
  esac
done
case "$mode" in
  --version) printf 'git version 9.9.9\n'; exit 0;;
  branch) printf '\n'; exit 0;;
  for-each-ref) exit 0;;
  remote) exit 0;;
  rev-parse|log)
    while [ ! -f "$NESS_TEST_RELEASE" ]; do sleep 0.01; done
    if [ "$mode" = "rev-parse" ]; then printf '%s\n' "$NESS_TEST_ROOT"; fi
    exit 0;;
esac
exit 0
"#;

struct Harness {
    _instrumentation: tempfile::TempDir,
    bin: PathBuf,
    log: PathBuf,
    release: PathBuf,
    workdirs: BTreeMap<String, PathBuf>,
    roots: BTreeMap<String, String>,
}

impl Harness {
    fn new(workdirs: &[&str]) -> Self {
        let instrumentation = tempfile::tempdir().expect("instrumentation tempdir");
        let bin = instrumentation.path().join("git-fake");
        install_script(&bin, FAKE_GIT);
        let log = instrumentation.path().join("invocations.log");
        let release = instrumentation.path().join("release");
        let mut dirs = BTreeMap::new();
        let mut roots = BTreeMap::new();
        for (index, session) in workdirs.iter().enumerate() {
            let workdir = instrumentation.path().join(format!("work-{index}"));
            std::fs::create_dir_all(&workdir).expect("workdir");
            dirs.insert((*session).to_string(), workdir);
            roots.insert((*session).to_string(), format!("/fixture/{session}"));
        }
        Self {
            _instrumentation: instrumentation,
            bin,
            log,
            release,
            workdirs: dirs,
            roots,
        }
    }

    fn release(&self) {
        std::fs::write(&self.release, b"go").expect("release file");
    }

    fn environment(&self, session: &str) -> BTreeMap<String, String> {
        let mut overrides = BTreeMap::new();
        overrides.insert(
            "NESS_TEST_LOG".to_string(),
            self.log.to_string_lossy().to_string(),
        );
        overrides.insert(
            "NESS_TEST_RELEASE".to_string(),
            self.release.to_string_lossy().to_string(),
        );
        overrides.insert("NESS_TEST_ROOT".to_string(), self.roots[session].clone());
        overrides
    }

    fn invocations(&self) -> Vec<String> {
        std::fs::read_to_string(&self.log)
            .map(|text| text.lines().map(str::to_string).collect())
            .unwrap_or_default()
    }

    fn count(&self, mode: &str) -> usize {
        self.invocations()
            .iter()
            .filter(|line| line.split_whitespace().any(|token| token == mode))
            .count()
    }

    fn pids_for(&self, mode: &str) -> Vec<u32> {
        self.invocations()
            .iter()
            .filter(|line| line.split_whitespace().any(|token| token == mode))
            .filter_map(|line| {
                line.strip_prefix("pid=")?
                    .split_whitespace()
                    .next()?
                    .parse()
                    .ok()
            })
            .collect()
    }

    fn extension(&self, limits: GitExecutionLimits) -> Arc<GitAgentExtension> {
        GitAgentExtension::with_execution(
            self.bin.to_string_lossy(),
            Arc::new(MapResolver {
                workdirs: self.workdirs.clone(),
            }),
            Arc::new(MapEnvironment {
                harness: self.environment_table(),
            }),
            GitExecutionManager::new(limits),
        )
        .into()
    }

    fn environment_table(&self) -> BTreeMap<String, BTreeMap<String, String>> {
        self.workdirs
            .keys()
            .map(|session| (session.clone(), self.environment(session)))
            .collect()
    }
}

struct MapResolver {
    workdirs: BTreeMap<String, PathBuf>,
}

#[async_trait]
impl WorkdirResolver for MapResolver {
    async fn resolve(&self, session: &str) -> Option<PathBuf> {
        self.workdirs.get(session).cloned()
    }
}

struct MapEnvironment {
    harness: BTreeMap<String, BTreeMap<String, String>>,
}

#[async_trait]
impl SessionEnvironment for MapEnvironment {
    async fn session_overrides(
        &self,
        session: &str,
        _keys: Option<&[&str]>,
    ) -> Result<BTreeMap<String, String>, SessionEnvironmentError> {
        Ok(self.harness.get(session).cloned().unwrap_or_default())
    }

    fn agent_variable(&self, _key: &str) -> Option<String> {
        None
    }
}

fn limits() -> GitExecutionLimits {
    GitExecutionLimits {
        max_child_processes: 8,
        max_reads_per_worktree: 2,
        max_outstanding_operations: 32,
        read_deadline: Duration::from_secs(10),
        mutation_deadline: Duration::from_secs(30),
    }
}

fn root_request(session: &str) -> Value {
    json!({"session": session})
}

fn log_request(session: &str, limit: u64) -> Value {
    json!({"session": session, "limit": limit})
}

fn spawn_read(
    ext: Arc<GitAgentExtension>,
    command: &'static str,
    request: Value,
) -> JoinHandle<anyhow::Result<Value>> {
    tokio::spawn(async move { ext.handle_command(command, request).await })
}

/// Poll a condition until it is true or the barrier deadline passes.
async fn wait_until(mut condition: impl FnMut() -> bool, description: &str) {
    let deadline = Instant::now() + BARRIER_TIMEOUT;
    while Instant::now() < deadline {
        if condition() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("barrier not reached: {description}");
}

fn process_running(pid: u32) -> bool {
    Command::new("/bin/kill")
        .args(["-0", &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_hundred_identical_reads_execute_once() {
    let harness = Harness::new(&["s0"]);
    let ext = harness.extension(limits());

    let mut tasks = Vec::new();
    for _ in 0..100 {
        tasks.push(spawn_read(ext.clone(), "git.root", root_request("s0")));
    }
    wait_until(|| harness.count("rev-parse") >= 1, "the one shared read").await;
    tokio::time::sleep(SETTLE).await;
    assert_eq!(
        harness.count("rev-parse"),
        1,
        "100 identical reads are one execution: {:?}",
        harness.invocations()
    );
    assert_eq!(
        harness.count("--version"),
        1,
        "one cached availability probe for the shared flight"
    );

    harness.release();
    for task in tasks {
        let response = task.await.expect("task joins").expect("extension answers");
        assert_eq!(response["state"], "ok", "got {response}");
        assert_eq!(response["root"], "/fixture/s0");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn distinct_scopes_never_share_an_answer() {
    let harness = Harness::new(&["s0", "s1"]);
    let ext = harness.extension(limits());

    let first = spawn_read(ext.clone(), "git.root", root_request("s0"));
    let second = spawn_read(ext.clone(), "git.root", root_request("s1"));
    wait_until(|| harness.count("rev-parse") >= 2, "both scopes execute").await;
    harness.release();

    let first = first.await.expect("task joins").expect("extension answers");
    let second = second
        .await
        .expect("task joins")
        .expect("extension answers");
    assert_eq!(first["root"], "/fixture/s0");
    assert_eq!(second["root"], "/fixture/s1");
    assert_eq!(
        harness.count("rev-parse"),
        2,
        "different contexts are different executions"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reads_are_bounded_per_worktree() {
    let harness = Harness::new(&["s0"]);
    let ext = harness.extension(GitExecutionLimits {
        max_reads_per_worktree: 2,
        ..limits()
    });

    let mut tasks = Vec::new();
    for limit in 1..=5 {
        tasks.push(spawn_read(ext.clone(), "git.log", log_request("s0", limit)));
    }
    wait_until(|| harness.count("rev-parse") >= 2, "two reads start").await;
    tokio::time::sleep(SETTLE).await;
    assert_eq!(
        harness.count("rev-parse"),
        2,
        "only two reads per worktree may hold a child: {:?}",
        harness.invocations()
    );

    harness.release();
    for task in tasks {
        let response = task.await.expect("task joins").expect("extension answers");
        assert_eq!(response["state"], "ok", "got {response}");
    }
    assert_eq!(harness.count("rev-parse"), 5);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_global_child_bound_holds_across_worktrees() {
    let harness = Harness::new(&["s0", "s1"]);
    let ext = harness.extension(GitExecutionLimits {
        max_child_processes: 3,
        max_reads_per_worktree: 2,
        ..limits()
    });

    let mut tasks = vec![
        spawn_read(ext.clone(), "git.root", root_request("s0")),
        spawn_read(ext.clone(), "git.root", root_request("s1")),
        spawn_read(ext.clone(), "git.log", log_request("s0", 1)),
        spawn_read(ext.clone(), "git.log", log_request("s1", 1)),
    ];
    wait_until(|| harness.count("rev-parse") >= 3, "three children start").await;
    tokio::time::sleep(SETTLE).await;
    assert_eq!(
        harness.count("rev-parse"),
        3,
        "the Agent-wide child bound binds before the per-worktree one"
    );

    harness.release();
    for task in tasks.drain(..) {
        task.await.expect("task joins").expect("extension answers");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_absolute_deadline_covers_the_subprocess() {
    let harness = Harness::new(&["s0"]);
    let ext = harness.extension(GitExecutionLimits {
        read_deadline: Duration::from_secs(1),
        ..limits()
    });

    let started = Instant::now();
    let response = ext
        .handle_command("git.root", root_request("s0"))
        .await
        .expect("extension answers");
    let elapsed = started.elapsed();

    assert_eq!(response["state"], "unavailable", "got {response}");
    assert_eq!(response["reason"], "timeout", "got {response}");
    assert!(
        elapsed < Duration::from_secs(5),
        "the operation must stop at its deadline, took {elapsed:?}"
    );
    assert!(
        ext.execution_stats().timed_out_operations >= 1,
        "the deadline is accounted: {:?}",
        ext.execution_stats()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn queue_time_is_charged_to_the_same_deadline() {
    let harness = Harness::new(&["s0"]);
    let ext = harness.extension(GitExecutionLimits {
        max_reads_per_worktree: 1,
        read_deadline: Duration::from_secs(2),
        ..limits()
    });

    // The first read holds the worktree's only slot; the second can only wait.
    let first = spawn_read(ext.clone(), "git.log", log_request("s0", 1));
    wait_until(|| harness.count("rev-parse") >= 1, "the blocker starts").await;
    let started = Instant::now();
    let second = ext
        .handle_command("git.log", log_request("s0", 2))
        .await
        .expect("extension answers");
    let elapsed = started.elapsed();

    assert_eq!(second["state"], "unavailable", "got {second}");
    assert_eq!(second["reason"], "timeout", "got {second}");
    assert!(
        elapsed < Duration::from_secs(5),
        "queue wait counts against the deadline, took {elapsed:?}"
    );

    harness.release();
    let _ = first.await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancellation_settles_every_permit_and_child() {
    let harness = Harness::new(&["s0"]);
    let ext = harness.extension(GitExecutionLimits {
        read_deadline: Duration::from_secs(30),
        ..limits()
    });

    let task = spawn_read(ext.clone(), "git.root", root_request("s0"));
    wait_until(
        || !harness.pids_for("rev-parse").is_empty(),
        "the blocking child starts",
    )
    .await;
    let pid = harness.pids_for("rev-parse")[0];
    assert!(process_running(pid), "the fake git is running");

    task.abort();
    let _ = task.await;

    wait_until(
        || !process_running(pid),
        "the dropped future reaps its direct child",
    )
    .await;
    wait_until(
        || ext.execution_stats().children_in_use == 0,
        "child permits return",
    )
    .await;
    wait_until(
        || ext.execution_stats().outstanding_operations == 0,
        "the operation permit returns",
    )
    .await;

    // The budget is usable again: a released read succeeds within the same
    // process and the same one-child limit.
    harness.release();
    let response = ext
        .handle_command("git.log", log_request("s0", 9))
        .await
        .expect("extension answers");
    assert_eq!(response["state"], "ok", "got {response}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn overload_is_an_explicit_busy_answer() {
    let harness = Harness::new(&["s0"]);
    let ext = harness.extension(GitExecutionLimits {
        max_outstanding_operations: 2,
        ..limits()
    });

    let first = spawn_read(ext.clone(), "git.log", log_request("s0", 1));
    let second = spawn_read(ext.clone(), "git.log", log_request("s0", 2));
    wait_until(
        || harness.count("rev-parse") >= 2,
        "both admitted reads start",
    )
    .await;

    let started = Instant::now();
    let third = ext
        .handle_command("git.log", log_request("s0", 3))
        .await
        .expect("extension answers");
    assert_eq!(third["state"], "unavailable", "got {third}");
    assert_eq!(third["reason"], "busy", "got {third}");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "overload answers instead of queueing"
    );
    assert_eq!(ext.execution_stats().overloaded_operations, 1);

    harness.release();
    let _ = first.await;
    let _ = second.await;
}
