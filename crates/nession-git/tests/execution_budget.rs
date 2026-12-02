//! Barrier-controlled runtime proof for the Git execution budget (#4456).
//!
//! Each test drives the real `GitAgentExtension` entry point against a fake
//! `git` executable that records every invocation and blocks on a release file
//! the test creates. That makes child-process concurrency, queue time,
//! cancellation and mutation outcomes observable without relying on timing
//! luck:
//!
//! - a burst of identical reads executes once;
//! - different contexts never share an answer;
//! - the per-worktree, global-child and outstanding-operation bounds hold;
//! - one absolute deadline covers queueing and subprocess time;
//! - timeout and cancellation settle every permit and child;
//! - overload is an explicit `busy` answer rather than unbounded queueing;
//! - a deadline before a mutation refuses without spawning, and a command
//!   terminated at the deadline is an unconfirmed attempt that is not replayed.

#![cfg(unix)]
#![allow(clippy::expect_used, clippy::indexing_slicing)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use nession_common::extension::AgentExtension;
use nession_git::{
    ContextUnavailable, ExecutionBackend, ExecutionContextResolver, ExecutionToolchain,
    GitAgentExtension, GitExecutionLimits, GitExecutionManager, SessionExecution, ToolchainSource,
};
use serde_json::{json, Value};
use tokio::task::JoinHandle;

const BARRIER_TIMEOUT: Duration = Duration::from_secs(10);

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

/// The fake git.
///
/// `NESS_TEST_BLOCK` names the invocation modes that block on the release file.
/// Reads block on `rev-parse`/`log`; a mutation test blocks only `add`/`commit`
/// so its readiness and snapshot reads can complete first.
const FAKE_GIT: &str = r#"#!/bin/sh
printf 'pid=%s %s\n' "$$" "$*" >> "$NESS_TEST_LOG"
mode=""
for arg in "$@"; do
  case "$arg" in
    --version|rev-parse|status|diff|log|branch|for-each-ref|remote|add|commit|var) mode="$arg"; break;;
  esac
done
should_block() {
  case ",$NESS_TEST_BLOCK," in *",$1,"*) return 0;; esac
  return 1
}
wait_release() {
  while [ ! -f "$NESS_TEST_RELEASE" ]; do sleep 0.01; done
}
case "$mode" in
  --version) printf 'git version 9.9.9\n'; exit 0;;
  branch) printf '\n'; exit 0;;
  for-each-ref|remote|diff) exit 0;;
  rev-parse)
    case "$*" in
      *--git-path*) printf '%s\n' "$NESS_TEST_ROOT/.git/index"; exit 0;;
    esac
    if should_block rev-parse; then wait_release; fi
    printf '%s\n' "$NESS_TEST_ROOT"; exit 0;;
  status)
    xy="${NESS_TEST_STATUS_XY:-.M}"
    printf '%s\000' '# branch.head main' '# branch.oid 0123456789012345678901234567890123456789' "1 $xy N... 100644 100644 100644 aaa bbb target.txt"
    exit 0;;
  log)
    if should_block log; then wait_release; fi
    exit 0;;
  add|commit)
    if should_block "$mode"; then wait_release; fi
    exit 0;;
  var) printf 'A U Thor <a@example.com> 1 +0000\n'; exit 0;;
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
    status_xy: String,
    block: String,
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
            status_xy: ".M".to_string(),
            block: "rev-parse,log".to_string(),
        }
    }

    fn with_block(mut self, block: &str) -> Self {
        self.block = block.to_string();
        self
    }

    /// Two Session cwds that resolve to the same repository root.
    fn with_shared_root(mut self) -> Self {
        for root in self.roots.values_mut() {
            *root = "/fixture/shared".to_string();
        }
        self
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
        overrides.insert("NESS_TEST_BLOCK".to_string(), self.block.clone());
        overrides.insert("NESS_TEST_STATUS_XY".to_string(), self.status_xy.clone());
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
        self.extension_with(self.environment_table(), limits)
    }

    fn extension_with(
        &self,
        environments: BTreeMap<String, BTreeMap<String, String>>,
        limits: GitExecutionLimits,
    ) -> Arc<GitAgentExtension> {
        GitAgentExtension::with_execution(
            self.bin.to_string_lossy(),
            Arc::new(MapExecution {
                workdirs: self.workdirs.clone(),
                environments,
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

struct MapExecution {
    workdirs: BTreeMap<String, PathBuf>,
    environments: BTreeMap<String, BTreeMap<String, String>>,
}

#[async_trait]
impl ExecutionContextResolver for MapExecution {
    async fn resolve(&self, session: &str) -> Result<SessionExecution, ContextUnavailable> {
        let Some(workdir) = self.workdirs.get(session) else {
            return Err(ContextUnavailable::new(
                "session_not_found",
                "No live Session matches this request.",
            ));
        };
        Ok(SessionExecution::new(
            session,
            "instance-1",
            "%1",
            Some(1234),
            ExecutionBackend::Native,
            workdir.clone(),
            self.environments.get(session).cloned().unwrap_or_default(),
            ExecutionToolchain {
                identity: "native-host".to_string(),
                source: ToolchainSource::NativeHost,
            },
        ))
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
    // Every duplicate has joined the flight; the assertion no longer depends on
    // a sleep guessing that the burst has arrived.
    wait_until(
        || ext.coalesced_reads() >= 99,
        "all 99 duplicates joined the shared flight",
    )
    .await;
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
    // Once every admitted operation is either running or waiting, the bound
    // is observable: two children are in use and three operations wait.
    wait_until(
        || {
            let stats = ext.execution_stats();
            stats.children_in_use == 2 && stats.waiting_operations >= 3
        },
        "two running children and three waiting operations",
    )
    .await;

    harness.release();
    for task in tasks {
        let response = task.await.expect("task joins").expect("extension answers");
        assert_eq!(response["state"], "ok", "got {response}");
    }
    assert_eq!(harness.count("rev-parse"), 5);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_cwds_in_one_worktree_share_the_read_bound() {
    // The bound follows the resolved work tree, not the raw Session cwd: two
    // Sessions at different paths inside one repository must share the two
    // read slots (#4456 review finding 2).
    let harness = Harness::new(&["s0", "s1"])
        .with_shared_root()
        .with_block("log");
    let ext = harness.extension(GitExecutionLimits {
        max_reads_per_worktree: 2,
        ..limits()
    });

    let mut tasks = vec![
        spawn_read(ext.clone(), "git.log", log_request("s0", 1)),
        spawn_read(ext.clone(), "git.log", log_request("s0", 2)),
        spawn_read(ext.clone(), "git.log", log_request("s1", 3)),
        spawn_read(ext.clone(), "git.log", log_request("s1", 4)),
    ];
    wait_until(|| harness.count("log") >= 2, "two worktree reads start").await;
    wait_until(
        || ext.execution_stats().waiting_operations >= 2,
        "the other two reads wait on the shared worktree",
    )
    .await;
    assert_eq!(
        harness.count("log"),
        2,
        "two cwds inside one worktree must not double the read bound: {:?}",
        harness.invocations()
    );

    harness.release();
    for task in tasks.drain(..) {
        task.await.expect("task joins").expect("extension answers");
    }
    assert_eq!(harness.count("log"), 4);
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
    wait_until(
        || {
            let stats = ext.execution_stats();
            stats.children_in_use == 3 && stats.waiting_operations >= 1
        },
        "three running children and one waiting operation",
    )
    .await;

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

// ── mutation deadline and replay (#4456 review finding 3) ─────────────────

/// A real Git repository behind a wrapper that records argv and blocks on the
/// named subcommands.
///
/// The mutation path's snapshot and precondition reads are themselves Git
/// queries; faking them would test the fake, not the mutation. Only the
/// mutating command is blocked, so readiness, snapshot and identity reads run
/// against real Git and the deadline lands exactly where the test intends.
struct RealHarness {
    _instrumentation: tempfile::TempDir,
    bin: PathBuf,
    log: PathBuf,
    release: PathBuf,
    repo: tempfile::TempDir,
}

impl RealHarness {
    fn new() -> Self {
        let instrumentation = tempfile::tempdir().expect("instrumentation tempdir");
        let log = instrumentation.path().join("invocations.log");
        let release = instrumentation.path().join("release");
        let real = real_git();
        let bin = instrumentation.path().join("git-blocking");
        install_script(
            &bin,
            &format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$NESS_TEST_LOG\"\n\
                 blocked=0\n\
                 for arg in \"$@\"; do\n\
                   case \",$NESS_TEST_BLOCK,\" in\n\
                     *\",$arg,\"*) blocked=1;;\n\
                   esac\n\
                 done\n\
                 if [ \"$blocked\" = 1 ]; then\n\
                   while [ ! -f \"$NESS_TEST_RELEASE\" ]; do sleep 0.01; done\n\
                 fi\n\
                 exec '{real}' \"$@\"\n",
                real = real.to_string_lossy().replace('\'', "'\\''")
            ),
        );
        let repo = tempfile::tempdir().expect("repo tempdir");
        git(repo.path(), &["init", "-q", "-b", "main"]);
        git(repo.path(), &["config", "user.name", "Nession Test"]);
        git(repo.path(), &["config", "user.email", "test@example.com"]);
        std::fs::write(repo.path().join("target.txt"), "one\n").expect("write");
        git(repo.path(), &["add", "target.txt"]);
        git(repo.path(), &["commit", "-qm", "initial"]);
        // The reviewed change: unstaged by default, staged for the commit test.
        std::fs::write(repo.path().join("target.txt"), "two\n").expect("write");
        Self {
            _instrumentation: instrumentation,
            bin,
            log,
            release,
            repo,
        }
    }

    fn with_staged_target(self) -> Self {
        git(self.repo.path(), &["add", "target.txt"]);
        self
    }

    fn environment(&self, block: &str) -> BTreeMap<String, String> {
        BTreeMap::from([
            (
                "NESS_TEST_LOG".to_string(),
                self.log.to_string_lossy().to_string(),
            ),
            (
                "NESS_TEST_RELEASE".to_string(),
                self.release.to_string_lossy().to_string(),
            ),
            ("NESS_TEST_BLOCK".to_string(), block.to_string()),
        ])
    }

    fn release(&self) {
        std::fs::write(&self.release, b"go").expect("release file");
    }

    fn count(&self, mode: &str) -> usize {
        std::fs::read_to_string(&self.log)
            .map(|text| {
                text.lines()
                    .filter(|line| line.split_whitespace().any(|token| token == mode))
                    .count()
            })
            .unwrap_or(0)
    }

    fn extension(&self, block: &str, limits: GitExecutionLimits) -> Arc<GitAgentExtension> {
        GitAgentExtension::with_execution(
            self.bin.to_string_lossy(),
            Arc::new(SingleExecution {
                workdir: self.repo.path().to_path_buf(),
                environment: self.environment(block),
            }),
            GitExecutionManager::new(limits),
        )
        .into()
    }

    /// The reviewed snapshot token, from the same extension that will mutate.
    ///
    /// The token includes the authorized execution (including its environment
    /// fingerprint), so it must be read through the identical context; a
    /// separate fixture context would produce a token the mutation must
    /// legitimately refuse. `git status` never carries a blocked argv, so
    /// taking it cannot consume the test's deadline either.
    async fn token(&self, extension: &GitAgentExtension) -> String {
        let response = extension
            .handle_command(
                "git.status",
                json!({"session": "s0", "contract_version": 2}),
            )
            .await
            .expect("status answers");
        assert_eq!(response["state"], "ok", "got {response}");
        response["snapshot"]["token"]
            .as_str()
            .expect("snapshot token")
            .to_string()
    }
}

struct SingleExecution {
    workdir: PathBuf,
    environment: BTreeMap<String, String>,
}

#[async_trait]
impl ExecutionContextResolver for SingleExecution {
    async fn resolve(&self, session: &str) -> Result<SessionExecution, ContextUnavailable> {
        Ok(SessionExecution::new(
            session,
            "instance-1",
            "%1",
            Some(1234),
            ExecutionBackend::Native,
            self.workdir.clone(),
            self.environment.clone(),
            ExecutionToolchain {
                identity: "native-host".to_string(),
                source: ToolchainSource::NativeHost,
            },
        ))
    }
}

fn real_git() -> PathBuf {
    let output = Command::new("sh")
        .args(["-c", "command -v git"])
        .output()
        .expect("git must be discoverable");
    assert!(output.status.success(), "git must be installed");
    PathBuf::from(String::from_utf8_lossy(&output.stdout).trim())
}

/// Run Git where a non-zero exit is expected — and inherited repository
/// variables must not redirect the command into the caller's checkout.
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

fn stage_request(session: &str, token: &str) -> Value {
    json!({"session": session, "path": "target.txt", "expected_snapshot": token})
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_mutation_overload_is_explicit_and_spawns_nothing() {
    let harness = RealHarness::new();
    let ext = harness.extension(
        "log",
        GitExecutionLimits {
            max_outstanding_operations: 2,
            ..limits()
        },
    );
    let token = harness.token(&ext).await;

    let first = spawn_read(ext.clone(), "git.log", log_request("s0", 1));
    let second = spawn_read(ext.clone(), "git.log", log_request("s0", 2));
    wait_until(|| harness.count("log") >= 2, "both slots are held").await;

    let started = Instant::now();
    let response = ext
        .handle_command("git.stage", stage_request("s0", &token))
        .await
        .expect("extension answers");
    assert_eq!(response["state"], "unavailable", "got {response}");
    assert_eq!(response["reason"], "busy", "got {response}");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "overload answers instead of queueing"
    );
    assert_eq!(
        harness.count("add"),
        0,
        "a refused mutation must not spawn a mutating command"
    );

    harness.release();
    let _ = first.await;
    let _ = second.await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_deadline_before_the_mutating_command_refuses_without_spawning() {
    let harness = RealHarness::new();
    let ext = harness.extension(
        "log",
        GitExecutionLimits {
            max_child_processes: 1,
            mutation_deadline: Duration::from_secs(1),
            ..limits()
        },
    );
    let token = harness.token(&ext).await;

    // One long read holds the only child slot; the mutation's root probe can
    // never run, so the deadline expires before any mutating command.
    let held = spawn_read(ext.clone(), "git.log", log_request("s0", 1));
    wait_until(
        || harness.count("log") >= 1,
        "the read holds the only child slot",
    )
    .await;

    let response = ext
        .handle_command("git.stage", stage_request("s0", &token))
        .await
        .expect("extension answers");
    assert_eq!(response["state"], "unavailable", "got {response}");
    assert_eq!(response["reason"], "timeout", "got {response}");
    assert_eq!(
        harness.count("add"),
        0,
        "a deadline before the command must report a refusal, not an attempt"
    );

    harness.release();
    let _ = held.await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_command_deadline_reports_an_unconfirmed_attempt() {
    let harness = RealHarness::new();
    let ext = harness.extension(
        "add",
        GitExecutionLimits {
            mutation_deadline: Duration::from_secs(1),
            ..limits()
        },
    );
    let token = harness.token(&ext).await;

    let started = Instant::now();
    let response = ext
        .handle_command("git.stage", stage_request("s0", &token))
        .await
        .expect("extension answers");
    let elapsed = started.elapsed();

    assert_eq!(response["state"], "failed", "got {response}");
    let message = response["message"].as_str().unwrap_or_default();
    assert!(
        message.contains("unknown"),
        "the outcome must be reported as unknown: {message}"
    );
    assert!(
        !message.contains("nothing was applied"),
        "a terminated command must not claim nothing changed: {message}"
    );
    assert!(
        response.get("snapshot").is_none(),
        "no post-attempt state can be read after the deadline: {response}"
    );
    assert!(
        elapsed < Duration::from_secs(5),
        "the mutation must stop at its deadline, took {elapsed:?}"
    );
    assert!(
        harness.count("add") >= 1,
        "the mutating command did run before the deadline"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_deadline_terminated_commit_is_not_replayed() {
    let harness = RealHarness::new().with_staged_target();
    let ext = harness.extension(
        "commit",
        GitExecutionLimits {
            mutation_deadline: Duration::from_secs(1),
            ..limits()
        },
    );
    let token = harness.token(&ext).await;
    let request = json!({
        "session": "s0",
        "message": "feat: unconfirmed",
        "expected_snapshot": token,
        "request_id": "commit-1",
    });

    let first = ext
        .handle_command("git.create-commit", request.clone())
        .await
        .expect("extension answers");
    assert_eq!(first["state"], "failed", "got {first}");
    let second = ext
        .handle_command("git.create-commit", request)
        .await
        .expect("extension answers");
    assert_eq!(second["state"], "failed", "got {second}");

    assert_eq!(
        harness.count("commit"),
        2,
        "an unconfirmed attempt must be retried, not replayed from a cache"
    );
}

// ── resolver deadline (#4456 review) ─────────────────────────────────────

/// A resolver that stalls its first answer past any test deadline.
///
/// The mutation is admitted before the resolver runs, so the stall exercises
/// whether admission's absolute deadline actually covers context resolution.
struct StallingExecution {
    workdir: PathBuf,
    environment: BTreeMap<String, String>,
    calls: Arc<std::sync::atomic::AtomicUsize>,
}

#[async_trait]
impl ExecutionContextResolver for StallingExecution {
    async fn resolve(&self, session: &str) -> Result<SessionExecution, ContextUnavailable> {
        if self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
        Ok(SessionExecution::new(
            session,
            "instance-1",
            "%1",
            Some(1234),
            ExecutionBackend::Native,
            self.workdir.clone(),
            self.environment.clone(),
            ExecutionToolchain {
                identity: "native-host".to_string(),
                source: ToolchainSource::NativeHost,
            },
        ))
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stalled_resolver_cannot_outlive_the_mutation_deadline() {
    let harness = RealHarness::new();
    let token_extension = harness.extension("add", limits());
    let token = harness.token(&token_extension).await;

    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let ext: Arc<GitAgentExtension> = GitAgentExtension::with_execution(
        harness.bin.to_string_lossy(),
        Arc::new(StallingExecution {
            workdir: harness.repo.path().to_path_buf(),
            environment: harness.environment("add"),
            calls: Arc::clone(&calls),
        }),
        GitExecutionManager::new(GitExecutionLimits {
            mutation_deadline: Duration::from_secs(1),
            ..limits()
        }),
    )
    .into();

    let started = Instant::now();
    let response = tokio::time::timeout(
        Duration::from_secs(3),
        ext.handle_command("git.stage", stage_request("s0", &token)),
    )
    .await
    .expect("the mutation must answer at its deadline")
    .expect("extension answers");

    assert!(
        started.elapsed() < Duration::from_secs(3),
        "the resolver stall must be bounded by the mutation deadline, took {:?}",
        started.elapsed()
    );
    assert_eq!(response["state"], "unavailable", "got {response}");
    assert_eq!(response["reason"], "timeout", "got {response}");
    assert_eq!(
        harness.count("add"),
        0,
        "no mutating command may run after the resolver deadline"
    );
    wait_until(
        || ext.execution_stats().outstanding_operations == 0,
        "the admitted operation returns its permit",
    )
    .await;
}
