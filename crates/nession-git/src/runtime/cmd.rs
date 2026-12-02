//! The single place in this workspace that may spawn a `git` process.
//!
//! Every git invocation nession makes — `status`, `diff`, `rev-parse`,
//! `--version` — is built here, so every one of them carries an explicit
//! `-C <workdir>`, a scrubbed environment and a timeout. That is the whole
//! point, for the same reason `crates/nession-agent/src/tmux/cmd.rs` exists:
//! a call that inherits its repository from the environment is not addressing
//! the repository the user is looking at, and nothing at runtime says so.
//!
//! ## Environment is never trusted
//!
//! `git` resolves which repository it is operating on from the environment
//! before it looks at the working directory. An inherited `GIT_DIR` or
//! `GIT_WORK_TREE` — set by a hook, a `git rebase --exec`, or a shell inside a
//! session — silently redirects every call to a different repository. `-C`
//! decides the repository here, so those variables are stripped from every
//! child, exactly as `TMUX`/`TMUX_TMPDIR` are for tmux.
//!
//! A Session-addressed command also carries that Session's explicit
//! Environment Binding values (#4080). They are applied first, so the scrubs
//! and the fixed prompt/locale policy below still win; a binding cannot
//! redirect the repository or disable the no-prompt rule.
//!
//! ## Read-only is enforced, not assumed
//!
//! The read path ([`GitCmd::run`]) dispatches only the closed set in
//! `READ_ONLY_SUBCOMMANDS`, narrows the two names that also have a write form,
//! and refuses options that write files or run configured programs. This is an
//! allowlist rather than a denylist so a future git command fails closed.
//! `GIT_OPTIONAL_LOCKS=0` additionally stops git from taking the index lock for
//! commands that only refresh it — `git status` would otherwise rewrite
//! `.git/index` as a side effect of being asked to look. `GIT_TERMINAL_PROMPT=0`
//! keeps a credential prompt from hanging the agent forever on a repository
//! with a remote that wants auth.
//!
//! ## The write boundary is narrow, typed and still one place
//!
//! #845 opened exactly three writes: stage, unstage and create-commit. Each has
//! a typed method below that constructs its own argv from already-validated
//! input; none accepts a command or arbitrary arguments. The read guard is not
//! weakened — it is a different [`Access`] on the same constructor, reachable
//! only from those methods. That is the difference between "the denylist was
//! deleted" and "the allowed forms are enumerated".

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::time::Instant;

use crate::execution::{ExecutionBackend, SessionExecution};
use crate::protocol::GitFailure;
use crate::runtime::availability::{AvailabilityKey, GitAvailabilityCache};
use crate::runtime::execution::{GitExecutionError, GitOperation};
use crate::runtime::security::{literal_pathspec, MAX_LINE_BYTES};
use crate::telemetry::{GitCommandClass, GitOutcome, GitTelemetry, NoopTelemetry, SubprocessGuard};

/// Environment variables that describe a repository we are not addressing.
/// Stripped from every child so behaviour never depends on inheritance.
///
/// The config-injection variables are here for a different reason: they can
/// smuggle repository/behaviour configuration into a child that never asked
/// for it. `GIT_CONFIG_COUNT` is the gate for the indexed
/// `GIT_CONFIG_KEY_n`/`GIT_CONFIG_VALUE_n` family, so removing the count
/// neutralizes the whole family without needing to enumerate an unbounded set
/// of names. `GIT_ATTR_SOURCE` can redirect the attributes a read sees.
const INHERITED_REPO_VARS: [&str; 13] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CEILING_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_NAMESPACE",
    "GIT_EXTERNAL_DIFF",
    "GIT_CONFIG_COUNT",
    "GIT_CONFIG_PARAMETERS",
    "GIT_ATTR_SOURCE",
    // Path arguments are made literal individually (`:(literal)`). An
    // inherited literal-pathspec environment would change the pathspec
    // semantics of hooks and filters this child starts.
    "GIT_LITERAL_PATHSPECS",
];

/// Subcommands the read path is allowed to dispatch.
///
/// This list is **closed**: a subcommand that is not named here is refused,
/// so a future git command that writes fails closed instead of passing because
/// nobody remembered to add it to a denylist. Every entry is a question this
/// capability actually asks — see the modules that construct them — and the
/// pair of names that also have a write form are narrowed further by
/// [`READ_ONLY_SUBCOMMAND_FORMS`].
///
/// `branch` is deliberately absent: the branch listing is asked for through
/// `for-each-ref`, which has no write form at all. Choosing the command that
/// cannot write beats teaching this module to tell two spellings apart — and
/// `for-each-ref` is what git documents for exactly this. `symbolic-ref` is
/// present only for the current-branch read (`-q HEAD`), where `for-each-ref`
/// has no answer: an unborn branch has no ref to list, yet its HEAD symref
/// still names the branch.
const READ_ONLY_SUBCOMMANDS: [&str; 15] = [
    "diff",
    "diff-index",
    "diff-tree",
    "for-each-ref",
    "hash-object",
    "log",
    "ls-files",
    "ls-tree",
    "remote",
    "rev-parse",
    "show",
    "status",
    "symbolic-ref",
    "var",
    "worktree",
];

/// Subcommands that have a read form and a write form under the **same name**.
///
/// The first argument is the whole story for `commit` or `push`, but
/// `git worktree add` and `git worktree list` begin with the same word, so a
/// list of subcommand names cannot see the difference. For these, the second
/// argument decides, and only the forms named here are reads: anything else
/// fails closed rather than open.
///
/// `remote` is deliberately *not* here: `git remote -v add origin <url>`
/// dispatches the trailing subcommand even after `-v`, so a prefix check would
/// admit a write. It has an exact-argv admission below, like `symbolic-ref`.
const READ_ONLY_SUBCOMMAND_FORMS: [(&str, &[&str]); 1] = [("worktree", &["list"])];

/// The one admitted `remote` invocation.
///
/// `git remote -v` prints the configured remotes, but
/// `git remote -v add origin <url>` still runs `add` — the `-v` is not a
/// terminator. Only the exact two-token read is admitted; every additional
/// token fails closed.
const REMOTE_READ_FORM: [&str; 2] = ["remote", "-v"];

/// The one admitted `symbolic-ref` invocation.
///
/// `symbolic-ref <name> <ref>` writes the symref and `--delete` removes it, so
/// "the second argument is `-q`" is not enough: `symbolic-ref -q HEAD refs/x`
/// is still a write. The whole argv is fixed instead, and every other shape
/// fails closed.
const SYMBOLIC_REF_READ_FORM: [&str; 3] = ["symbolic-ref", "-q", "HEAD"];

/// Read-path options that write a file, run a repository-configured program,
/// or read outside the repository.
///
/// These are refused before spawn even under an allowed subcommand, because
/// "read-only subcommand" is not the same guarantee as "read-only invocation":
/// `git diff --output=x` writes, `--ext-diff`/`--textconv` execute configuration
/// programs, and `--no-index` reads arbitrary paths. `--path` is refused for
/// `hash-object`, where it selects attributes/filters for stdin content.
const UNSAFE_READ_OPTIONS: [&str; 5] = [
    "--output",
    "--ext-diff",
    "--textconv",
    "--no-index",
    "--path",
];

/// Flags that turn an otherwise read-only subcommand into a write.
///
/// `hash-object` computes an object id from stdin, and `-w` additionally stores
/// the object. This capability needs the first and must never perform the
/// second, so the write spelling fails closed here rather than depending on a
/// caller remembering not to pass it.
const HASH_OBJECT_WRITE_FLAGS: [&str; 2] = ["-w", "--write"];

/// Default wall-clock ceiling for one git invocation. `status` on a large
/// repository is normally fast; this is here so a pathological repository (or a
/// hung filesystem) returns an error instead of pinning an agent task forever.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(20);

/// Bounded allowance to kill and reap a child after the wall-clock deadline.
///
/// The deadline covers spawn, stdin, both output streams and process exit. If
/// it expires, the manager sends a kill and waits at most this long for the
/// direct child to disappear; it never waits on an unbounded cleanup path.
pub const CLEANUP_ALLOWANCE: Duration = Duration::from_secs(2);

/// Output ceiling for the narrowly typed mutation forms. They print status
/// lines, not diffs, so anything larger is reported as truncation rather than
/// held.
const MAX_MUTATION_BYTES: usize = 64 * 1024;

/// Output ceiling for a commit. Hooks are allowed to be chatty; the answer is
/// diagnostics, never repository content.
const MAX_COMMIT_BYTES: usize = 256 * 1024;

/// Whether a child is allowed to write.
///
/// The read-only guard in [`GitCmd::build_with`] is the module's whole reason
/// for existing, so a write is not "the same spawn with a flag": it is a
/// separate path reachable only from the typed methods below, each of which
/// constructs its own argv. No caller can hand this module an arbitrary
/// mutating command (#845 §8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Access {
    ReadOnly,
    Mutation,
}

/// A git binary bound to the working directory every command will address.
///
/// The `execution` half is the authorization (#4457): a command bound to a
/// Shell Session carries the Agent-resolved execution generation, so a caller
/// can revalidate that the Session/Pane/execution it admitted is still the one
/// the command would address. A command bound to a Sandbox execution is never
/// constructed — [`GitCmd::bind`] refuses it.
#[derive(Clone)]
pub struct GitCmd {
    bin: String,
    workdir: PathBuf,
    timeout: Duration,
    /// Explicit Session Environment Binding values for the Session this
    /// command serves (#4080). Applied on top of the inherited Agent
    /// environment, *before* Nession's own safety variables below.
    environment: std::collections::BTreeMap<String, String>,
    /// The authorized execution this command was bound to, when it came from a
    /// provider request rather than a crate-local fixture.
    execution: Option<SessionExecution>,
    /// Observation hook for the business/child metrics (#4459). The default is
    /// the no-op; the Agent injects its runtime adapter. It never changes the
    /// command, its deadline or its output.
    telemetry: TelemetryHandle,
    /// The absolute operation budget this invocation belongs to (#4456).
    ///
    /// `None` keeps the standalone per-process timeout, which is what direct
    /// `GitCmd` fixtures use. Every Agent-served operation attaches one, so
    /// production subprocess timeouts derive from the operation deadline
    /// instead of resetting per call.
    operation: Option<Arc<GitOperation>>,
    /// Cached `git --version` answer for this command's execution context
    /// (#4456). `None` probes on every call.
    availability: Option<Arc<GitAvailabilityCache>>,
    /// The resolved work-tree root once the readiness probe has it (#4456).
    ///
    /// The per-worktree read bound follows the real work tree, not the raw
    /// Session cwd, so two Sessions inside one repository share the slots.
    worktree_root: Option<PathBuf>,
}

impl std::fmt::Debug for GitCmd {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Environment values can be credentials; the keys are the useful
        // diagnostic. `SessionExecution` redacts its own environment.
        formatter
            .debug_struct("GitCmd")
            .field("bin", &self.bin)
            .field("workdir", &self.workdir)
            .field("timeout", &self.timeout)
            .field(
                "environment_keys",
                &self.environment.keys().collect::<Vec<_>>(),
            )
            .field("execution", &self.execution)
            .field("telemetry", &self.telemetry)
            .finish()
    }
}

/// `Arc<dyn GitTelemetry>` behind a `Debug` that names the seam rather than
/// the (non-Debug) trait object.
#[derive(Clone)]
struct TelemetryHandle(Arc<dyn GitTelemetry>);

impl std::fmt::Debug for TelemetryHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GitTelemetry")
    }
}

impl Default for TelemetryHandle {
    fn default() -> Self {
        Self(Arc::new(NoopTelemetry))
    }
}

/// One completed git invocation.
#[derive(Debug, Clone)]
pub struct GitOutput {
    pub stdout: Vec<u8>,
    /// Bytes the process produced past the caller's cap and which were dropped.
    /// Zero means the output was complete.
    pub truncated_bytes: usize,
}

impl GitOutput {
    pub fn truncated(&self) -> bool {
        self.truncated_bytes > 0
    }

    pub fn stdout_string(&self) -> std::borrow::Cow<'_, str> {
        String::from_utf8_lossy(&self.stdout)
    }
}

impl GitCmd {
    /// Bind a git binary to a working directory. Does not touch the filesystem.
    ///
    /// This is the low-level constructor for crate-local fixtures and for the
    /// watcher's native-only path. A provider serving a Session request must
    /// use [`GitCmd::bind`], which carries the execution authorization.
    pub fn new(bin: impl Into<String>, workdir: impl Into<PathBuf>) -> Self {
        Self {
            bin: bin.into(),
            workdir: workdir.into(),
            timeout: DEFAULT_TIMEOUT,
            environment: std::collections::BTreeMap::new(),
            execution: None,
            telemetry: TelemetryHandle::default(),
            operation: None,
            availability: None,
            worktree_root: None,
        }
    }

    /// Attach the Agent's telemetry adapter (#4459).
    ///
    /// Optional by construction: a caller that does not attach one gets the
    /// no-op, so instrumentation can never become a precondition for running
    /// git.
    pub fn with_telemetry(mut self, telemetry: Arc<dyn GitTelemetry>) -> Self {
        self.telemetry = TelemetryHandle(telemetry);
        self
    }

    /// Bind a command to an Agent-resolved execution (#4457).
    ///
    /// Native is the unchanged host spawn: the working directory is the host
    /// path the resolver observed and the Session's explicit environment
    /// overrides are applied exactly as before.
    ///
    /// A Sandbox execution is refused with a typed unavailable answer. There is
    /// no approved in-Sandbox command executor in this package's slice, and
    /// running host Git against the visible path would read the host's
    /// repository with the host's tools — precisely the fallback this
    /// constructor exists to prevent. The refusal happens before a child is
    /// constructed, so no process can run.
    pub fn bind(execution: SessionExecution, bin: impl Into<String>) -> Result<Self, GitFailure> {
        match execution.backend() {
            ExecutionBackend::Native => {}
            ExecutionBackend::Sandbox(sandbox) => {
                return Err(GitFailure::Unavailable {
                    reason: "sandbox_execution_unsupported".to_string(),
                    message: format!(
                        "Git is not yet executable inside Sandbox execution {}; \
                         the Agent will not fall back to host Git.",
                        sandbox.execution_id
                    ),
                });
            }
        }
        Ok(Self {
            bin: bin.into(),
            workdir: execution.working_dir().to_path_buf(),
            timeout: DEFAULT_TIMEOUT,
            environment: execution.environment().clone(),
            execution: Some(execution),
            telemetry: TelemetryHandle::default(),
            operation: None,
            availability: None,
            worktree_root: None,
        })
    }

    /// The execution this command is authorized to address, when bound.
    pub fn execution(&self) -> Option<&SessionExecution> {
        self.execution.as_ref()
    }

    /// Apply explicit environment overrides to an unbound command, for the
    /// crate's own construction tests.
    ///
    /// A provider must not use this: a bound command's environment is part of
    /// the [`SessionExecution`] its generation covers, and mutating it here
    /// would let the child see a value the authorized context never named.
    /// `GitCmd::bind` is the only production path that carries Session values.
    #[cfg(test)]
    pub(crate) fn with_environment(
        mut self,
        environment: std::collections::BTreeMap<String, String>,
    ) -> Self {
        self.environment = environment;
        self
    }

    pub fn workdir(&self) -> &Path {
        &self.workdir
    }

    /// Bind the same binary, timeout and environment to another working
    /// directory.
    ///
    /// A Session's shell can `cd` at any time, so the directory that resolved
    /// *which repository this is* is not necessarily the directory that should
    /// address its paths. Git reports `status` paths relative to the work-tree
    /// root but resolves `add`/`reset` paths relative to the process cwd, so
    /// operations and preconditions run bound to the resolved root (#4458
    /// SC-01). Rebinding keeps the fixed policy in `build_with` — it is the
    /// same command, pointed at the repository it already named.
    #[must_use]
    pub fn with_workdir(&self, workdir: impl Into<PathBuf>) -> Self {
        Self {
            bin: self.bin.clone(),
            workdir: workdir.into(),
            timeout: self.timeout,
            environment: self.environment.clone(),
            execution: self.execution.clone(),
            telemetry: self.telemetry.clone(),
            operation: self.operation.clone(),
            availability: self.availability.clone(),
            worktree_root: self.worktree_root.clone(),
        }
    }

    /// Attach the operation whose deadline every subprocess of this command
    /// shares (#4456). Each `run` derives the remaining budget from it.
    pub fn with_operation(mut self, operation: Arc<GitOperation>) -> Self {
        self.operation = Some(operation);
        self
    }

    /// Attach the Agent's availability cache (#4456).
    pub fn with_availability(mut self, availability: Arc<GitAvailabilityCache>) -> Self {
        self.availability = Some(availability);
        self
    }

    /// Bind this command to the resolved work tree, so the per-worktree read
    /// slots follow the repository rather than the raw Session cwd (#4456).
    pub fn with_worktree_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.worktree_root = Some(root.into());
        self
    }

    /// The identity the availability cache keys on: binary, working context
    /// and environment fingerprint. Values are never stored in the cache.
    pub(crate) fn availability_key(&self) -> AvailabilityKey {
        AvailabilityKey::new(&self.bin, &self.workdir, &self.environment)
    }

    /// The raw availability probe, so a caller can tell "git is missing" from
    /// "the probe itself could not run" (#4456).
    pub(crate) async fn probe_available(&self) -> Result<()> {
        self.run_line(&["--version"]).await.map(|_| ())
    }

    /// Whether git runs at all, from the Agent cache when attached.
    pub(crate) async fn ensure_available(&self) -> Result<bool> {
        match &self.availability {
            Some(cache) => cache.ensure_available(self).await,
            None => Ok(self.probe_available().await.is_ok()),
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Build the child process. Private: [`run`](Self::run) is the only way to
    /// start one, so no caller can spawn a git process that skipped the env
    /// scrub, the `-C`, or the timeout.
    /// The read-only constructor, used by the guard tests below.
    ///
    /// Production dispatch goes through [`GitCmd::run_with`]; this exists so a
    /// test can prove the read path refuses a mutating argv without spawning a
    /// process.
    #[cfg(test)]
    fn build(&self, args: &[&str]) -> Result<Command> {
        self.build_with(args, Access::ReadOnly)
    }

    /// The one constructor, parameterised by what the child is allowed to do.
    ///
    /// Every check below is read-only policy: the mutation path is not a
    /// relaxation of it, because nothing outside this module can call
    /// `build_with(_, Access::Mutation)` and the typed methods construct their
    /// own argv.
    fn build_with(&self, args: &[&str], access: Access) -> Result<Command> {
        let subcommand = args.first().copied().unwrap_or_default();
        if access == Access::ReadOnly {
            // `--version` is a question about the tool, not about a repository,
            // and it is the one read that has no subcommand at all.
            if subcommand == "--version" {
                // Allowed below.
            } else if !READ_ONLY_SUBCOMMANDS.contains(&subcommand) {
                // A closed allowlist, not a denylist: a subcommand nobody has
                // taught this module about is not a read by default (#4458
                // SC-04).
                anyhow::bail!(
                    "refusing non-read git subcommand `{subcommand}`: this path is read-only"
                );
            }

            // The other half of the same guarantee. A subcommand whose name is
            // also a write is only a read in the listed forms; `worktree add`
            // reaches here with the first word only, which the check above
            // cannot see.
            if let Some((_, forms)) = READ_ONLY_SUBCOMMAND_FORMS
                .iter()
                .find(|(name, _)| *name == subcommand)
            {
                let form = args.get(1).copied().unwrap_or_default();
                if !forms.contains(&form) {
                    anyhow::bail!(
                        "refusing `git {subcommand} {form}`: `git {subcommand}` is read-only only as {}",
                        forms.join(" or ")
                    );
                }
            }

            // `remote -v <subcommand>` still runs the subcommand, and
            // `symbolic-ref` can write with a trailing ref argument even after
            // `-q`. Their admitted reads are exact argvs, not form prefixes.
            if subcommand == "remote" && args != REMOTE_READ_FORM.as_slice() {
                anyhow::bail!("refusing `git remote {args:?}`: only `git remote -v` is a read");
            }
            if subcommand == "symbolic-ref" && args != SYMBOLIC_REF_READ_FORM.as_slice() {
                anyhow::bail!(
                    "refusing `git symbolic-ref {args:?}`: only `git symbolic-ref -q HEAD` is a read"
                );
            }

            // Options are checked up to `--`; after it every argument is a
            // pathname and a file may legitimately be named `--output`.
            for arg in args.iter().skip(1).take_while(|arg| **arg != "--") {
                for option in UNSAFE_READ_OPTIONS {
                    if *arg == option || arg.starts_with(&format!("{option}=")) {
                        anyhow::bail!(
                            "refusing `git {subcommand} {arg}`: `{option}` writes a file, runs a \
                             configured program, or reads outside the repository"
                        );
                    }
                }
            }

            if subcommand == "hash-object"
                && args.iter().any(|arg| HASH_OBJECT_WRITE_FLAGS.contains(arg))
            {
                anyhow::bail!(
                    "refusing `hash-object` with a write flag: this capability only computes object ids"
                );
            }
        }

        // The binary is a field because a host may point the agent at a
        // non-PATH git, not because the name is dynamic in any interesting
        // sense. Nothing here can hold a tmux path: tmux is spawned only by
        // `crates/nession-agent/src/tmux/cmd.rs`, which this crate deliberately
        // does not depend on (see `agent.rs` for why the agent injects a
        // resolver instead).
        // not-tmux: spawns git; the variable holds a git binary path.
        let mut cmd = Command::new(&self.bin);
        cmd.arg("--no-pager")
            // Reproducible, unquoted paths in `--porcelain` output. Without this
            // git escapes non-ASCII bytes as C-style octal, and every path we
            // parse back out is wrong for any file with a non-ASCII name.
            .arg("-c")
            .arg("core.quotepath=false")
            // `core.fsmonitor` runs a repository-configured program as a side
            // effect of asking `git status` what changed. Disabling it for
            // every child keeps a read from executing configuration; command
            // line `-c` wins over every config file (#4458 SC-04).
            .arg("-c")
            .arg("core.fsmonitor=false")
            .arg("-C")
            .arg(&self.workdir)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        // Explicit Session overrides first, so the rules below still win.
        for (key, value) in &self.environment {
            cmd.env(key, value);
        }
        for var in INHERITED_REPO_VARS {
            cmd.env_remove(var);
        }
        cmd.env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_PAGER", "cat")
            .env("LC_ALL", "C");
        if access == Access::ReadOnly {
            cmd.env("GIT_OPTIONAL_LOCKS", "0");
        } else {
            // Writes participate in Git's real locking. Suppressing optional
            // locks is a read-side convenience and would be the wrong promise
            // for a child that is about to take the index lock on purpose.
            cmd.env_remove("GIT_OPTIONAL_LOCKS");
        }

        Ok(cmd)
    }

    /// Run git and capture at most `cap` bytes of stdout.
    ///
    /// Output past the cap is dropped, never buffered: `git diff` in a large
    /// repository can produce tens of megabytes, and the point of the cap is
    /// that we do not hold them. `truncated_bytes` reports what was dropped so
    /// the caller can say so — a half diff presented as a whole one is worse
    /// than an error (#750 C3).
    pub async fn run(&self, args: &[&str], cap: usize) -> Result<GitOutput> {
        self.run_with(args, cap, Access::ReadOnly, None).await
    }

    /// The one spawn path, shared by reads and the typed mutation forms.
    async fn run_with(
        &self,
        args: &[&str],
        cap: usize,
        access: Access,
        stdin: Option<&[u8]>,
    ) -> Result<GitOutput> {
        let mut cmd = self.build_with(args, access)?;
        if stdin.is_some() {
            cmd.stdin(Stdio::piped());
        }
        // Cancellation drops the future without running the timeout branch.
        // `kill_on_drop` is the mechanism that still terminates and reaps the
        // direct child in that path; the timeout branch below additionally
        // proves the reap within a bounded allowance.
        cmd.kill_on_drop(true);
        let display = format!("git {}", args.join(" "));
        // The class is derived from the same argv the spawn owner validates;
        // nothing after the family is inspected, so no path or message can
        // become a label (#4459).
        let class = GitCommandClass::for_args(args);
        // Taken before the process slot wait and spawn so the reported child
        // duration includes them; the guard itself is created only after a
        // successful spawn (#4459).
        let started = Instant::now();
        // Admission first, so the deadline charges the wait for a process slot
        // to the same operation budget as the child itself (#4456). A read
        // holds a per-worktree slot while it runs; a mutation does not, so its
        // ordering cannot be starved by read concurrency.
        let resource = self.worktree_root.as_deref().unwrap_or(&self.workdir);
        let (deadline, _slot) = match &self.operation {
            Some(operation) => {
                let slot = operation.acquire_child(resource).await?;
                (operation.deadline(), Some(slot))
            }
            None => (started + self.timeout, None),
        };
        if Instant::now() >= deadline {
            return Err(if self.operation.is_some() {
                GitExecutionError::QueueDeadline.into()
            } else {
                anyhow::anyhow!("`{display}` timed out after {:?}", self.timeout)
            });
        }

        let mut child = cmd
            .spawn()
            .with_context(|| format!("failed to spawn `{display}` (is git installed?)"))?;
        let mut telemetry =
            SubprocessGuard::started(self.telemetry.0.clone(), class, started.into());

        // One wall-clock deadline covers stdin, both output streams and process
        // exit. Writing stdin and draining stdout/stderr happen concurrently
        // with the wait, so neither a stalled pipe nor a child that never exits
        // can outlive the configured bound.
        let outcome = tokio::time::timeout_at(deadline, async {
            // Commit messages travel on stdin, never as an argument, so a
            // message that begins with `-` or contains anything argv-hostile is
            // data.
            if let Some(bytes) = stdin {
                let mut sink = child.stdin.take().context("child stdin was not piped")?;
                if let Err(error) = sink.write_all(bytes).await {
                    drop(sink);
                    terminate_and_reap(&mut child).await;
                    return Err(error).with_context(|| format!("writing stdin to `{display}`"));
                }
                drop(sink);
            }

            let mut stdout = child.stdout.take().context("child stdout was not piped")?;
            let mut stderr = child.stderr.take().context("child stderr was not piped")?;

            let read_stdout = async {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 8192];
                let mut dropped = 0usize;
                loop {
                    let n = stdout.read(&mut chunk).await?;
                    if n == 0 {
                        break;
                    }
                    // `read` never reports more than the buffer holds, so `n` is
                    // in range; `get` states that rather than asserting it.
                    // `split_at` then divides the filled prefix from what the
                    // cap discards, so the count of dropped bytes stays exact
                    // even though we never hold them.
                    let Some(bytes) = chunk.get(..n) else {
                        break;
                    };
                    let keep = cap.saturating_sub(buf.len()).min(n);
                    let (head, tail) = bytes.split_at(keep);
                    buf.extend_from_slice(head);
                    dropped += tail.len();
                }
                Ok::<(Vec<u8>, usize), std::io::Error>((buf, dropped))
            };

            let read_stderr = async {
                let mut buf = Vec::new();
                // Diagnostics are for the error message only; bound them too.
                let _ = stderr.read_to_end(&mut buf).await;
                buf.truncate(4096);
                buf
            };

            let (out, stderr_bytes) = tokio::join!(read_stdout, read_stderr);
            let (stdout, dropped) = match out {
                Ok(output) => output,
                Err(error) => {
                    // A failed read must not leave the child running after the
                    // caller receives the error.
                    terminate_and_reap(&mut child).await;
                    return Err(error)
                        .with_context(|| format!("failed reading `{display}` output"));
                }
            };
            let status = child
                .wait()
                .await
                .with_context(|| format!("`{display}` did not exit"))?;

            if !status.success() {
                let stderr_text = String::from_utf8_lossy(&stderr_bytes);
                anyhow::bail!("`{display}` failed ({}): {}", status, stderr_text.trim());
            }

            Ok::<GitOutput, anyhow::Error>(GitOutput {
                stdout,
                truncated_bytes: dropped,
            })
        })
        .await;

        match outcome {
            Ok(result) => {
                match &result {
                    Ok(_) => telemetry.finish(GitOutcome::Success),
                    Err(_) => telemetry.finish(GitOutcome::Error),
                }
                result
            }
            Err(_) => {
                // The future is dropped here, so its borrow of `child` ends.
                // Kill and reap the direct child within the bounded allowance;
                // never touch an unrelated process or a grandchild by guess.
                terminate_and_reap(&mut child).await;
                telemetry.finish(GitOutcome::Timeout);
                if let Some(operation) = &self.operation {
                    operation.record_timeout();
                    // The child was spawned and then terminated at the
                    // operation deadline. A mutation must treat this as an
                    // unknown outcome, never as "nothing changed".
                    Err(GitExecutionError::CommandDeadline {
                        command: display.clone(),
                    }
                    .into())
                } else {
                    Err(anyhow::anyhow!(
                        "`{display}` timed out after {:?}",
                        self.timeout
                    ))
                }
            }
        }
    }

    /// Convenience for commands whose output is a single trimmed line.
    pub async fn run_line(&self, args: &[&str]) -> Result<String> {
        let out = self.run(args, 64 * 1024).await?;
        Ok(out.stdout_string().trim().to_string())
    }

    // ── Typed read forms (#4458 SC-04) ───────────────────────────────────
    //
    // The operations below are the questions the write precondition asks. They
    // construct their own argv here, so the callers in `snapshot`, `context`
    // and `mutate` cannot accidentally spell a variant that writes, enables
    // an external program, or forgets a framing flag.

    /// `git status --porcelain=v2 --branch -z`, optionally expanding untracked
    /// directories to individual files.
    pub async fn status_porcelain_v2(&self, untracked_all: bool, cap: usize) -> Result<GitOutput> {
        let mut args = vec!["status", "--porcelain=v2", "--branch", "-z"];
        if untracked_all {
            args.push("--untracked-files=all");
        }
        self.run(&args, cap).await
    }

    /// The index's changed entries with their blob ids, one per path.
    ///
    /// `--no-renames` keeps this a per-path identity instead of a similarity
    /// guess, and `--raw` carries the index object ids the write precondition
    /// compares.
    pub async fn diff_cached_raw(&self, cap: usize) -> Result<GitOutput> {
        self.run(&["diff", "--cached", "--raw", "-z", "--no-renames"], cap)
            .await
    }

    /// Exact index entries for `paths`, as `mode oid stage<TAB>path` records.
    ///
    /// `--stage` reports the blob identity the index holds, which is what an
    /// unstage review and a commit precondition compare. An empty answer means
    /// none of the paths has an index entry.
    pub async fn ls_files_stage(&self, paths: &[&str], cap: usize) -> Result<GitOutput> {
        let mut args: Vec<String> = vec![
            "ls-files".to_string(),
            "--stage".to_string(),
            "-z".to_string(),
            "--".to_string(),
        ];
        args.extend(paths.iter().map(|path| literal_pathspec(path)));
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        self.run(&refs, cap).await
    }

    /// Native blob ids for worktree paths without applying repository filters.
    ///
    /// `--no-filters` is the safety half: hashing a path normally applies the
    /// repository's clean filter, which can start a configured program. A read
    /// must not execute configuration, so the identity is computed over the
    /// exact bytes on disk. Callers pass one path per line; a pathname that
    /// contains a newline cannot use this form and is hashed individually.
    pub async fn hash_worktree_paths(&self, newline_joined: &str, cap: usize) -> Result<GitOutput> {
        self.run_with(
            &["hash-object", "--no-filters", "--stdin-paths"],
            cap,
            Access::ReadOnly,
            Some(newline_joined.as_bytes()),
        )
        .await
    }

    /// The native blob id of one worktree path, without filters.
    pub async fn hash_worktree_path(&self, path: &str) -> Result<String> {
        let out = self
            .run(&["hash-object", "--no-filters", "--", path], MAX_LINE_BYTES)
            .await?;
        Ok(out.stdout_string().trim().to_string())
    }

    /// The parent object ids of one commit, first parent first.
    ///
    /// Empty for a root commit. A normal commit has exactly one parent, which
    /// the create-commit precondition compares with the reviewed HEAD.
    pub async fn commit_parents(&self, oid: &str) -> Result<Vec<String>> {
        let out = self
            .run(&["show", "-s", "--format=%P", oid], MAX_LINE_BYTES)
            .await?;
        Ok(out
            .stdout_string()
            .split_whitespace()
            .map(std::string::ToString::to_string)
            .collect())
    }

    // ── Narrowly typed mutations (#845 §8) ───────────────────────────────
    //
    // The allowed argv is constructed here, from already-validated paths. No
    // method takes a raw command or arbitrary arguments, so opening the write
    // boundary did not turn this module into an argv passthrough.

    /// Stage each repository-relative path, including its deletion.
    ///
    /// A worktree rename is two paths (the new one and the deleted original)
    /// and one reviewed state; the caller passes both. Each path follows `--`
    /// as `:(literal)`, so a name that looks like a pattern is still one path
    /// and the environment hooks inherit is unchanged.
    pub async fn stage_paths(&self, paths: &[&str]) -> Result<GitOutput> {
        let mut args: Vec<String> = vec!["add".to_string(), "-A".to_string(), "--".to_string()];
        args.extend(paths.iter().map(|path| literal_pathspec(path)));
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        self.run_with(&refs, MAX_MUTATION_BYTES, Access::Mutation, None)
            .await
    }

    /// Restore the index entry of each path without touching worktree bytes.
    ///
    /// With a HEAD, `reset` restores the entries from it. An unborn branch has
    /// nothing to restore from, so the index entry is removed instead — the
    /// same index mutation, expressed for the one state that has no baseline.
    pub async fn unstage_paths(&self, paths: &[&str], has_head: bool) -> Result<GitOutput> {
        let mut args: Vec<String> = if has_head {
            vec!["reset".into(), "-q".into(), "HEAD".into(), "--".into()]
        } else {
            vec!["rm".into(), "--cached".into(), "-q".into(), "--".into()]
        };
        args.extend(paths.iter().map(|path| literal_pathspec(path)));
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        self.run_with(&refs, MAX_MUTATION_BYTES, Access::Mutation, None)
            .await
    }

    /// Create one commit from the current index, honouring hooks and signing.
    ///
    /// `-F -` instead of `-m`: the message is data on stdin, and Git's own
    /// cleanup rules still apply. `--no-verify` is deliberately absent.
    pub async fn commit_staged(&self, message: &str) -> Result<GitOutput> {
        self.run_with(
            &["commit", "-F", "-"],
            MAX_COMMIT_BYTES,
            Access::Mutation,
            Some(message.as_bytes()),
        )
        .await
    }

    /// The author identity Git would use for a commit.
    ///
    /// `git var` answers with the effective value (configuration, environment
    /// and fallback included) rather than this crate guessing from `user.name`.
    pub async fn author_identity(&self) -> Result<String> {
        let raw = self.run_line(&["var", "GIT_AUTHOR_IDENT"]).await?;
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            anyhow::bail!("git returned an empty author identity");
        }
        Ok(trim_ident(trimmed))
    }

    /// Whether `git` runs at all. Distinguishes "no git installed" from "not a
    /// repository", which #750 requires be reported separately.
    pub async fn available(&self) -> bool {
        self.run_line(&["--version"]).await.is_ok()
    }

    /// Whether `workdir` is inside a work tree, and the root of it when it is.
    ///
    /// "Not a repository" is an **answer**, not a failure: outside a work tree
    /// git exits 128 with `fatal: not a git repository ...`. Reporting that as
    /// an error would collapse it into the same bucket as a permission problem
    /// or a missing git, and #750 SC4 requires the four states stay tellable
    /// apart. So that one message becomes `Ok(None)`; anything else propagates.
    ///
    /// The root comes back from the same probe rather than a second one. Every
    /// caller needs it — the Workspace header, and the Terminal Signal's
    /// worktree identity (`capability-emergence.md`) — and asking git twice for
    /// two facts one command already knows is a second chance to fail.
    /// `--show-toplevel` fails on exactly the directories `--is-inside-work-tree`
    /// answers `false` for, so it decides both questions.
    pub async fn resolve_root(&self) -> Result<Option<PathBuf>> {
        match self.run(&["rev-parse", "--show-toplevel"], 4096).await {
            Ok(out) => {
                let root = out.stdout_string().trim().to_string();
                if root.len() > MAX_LINE_BYTES {
                    anyhow::bail!("repository root path is implausibly long");
                }
                Ok(Some(PathBuf::from(root)))
            }
            Err(err) if is_not_a_repository(&err.to_string()) => Ok(None),
            Err(err) => Err(err),
        }
    }
}

/// Terminate and reap the direct git child within a bounded allowance.
///
/// Only the child this module spawned is signalled. Git hooks are separate
/// processes; this deliberately does not guess a process group or kill
/// something it does not own (#3462).
async fn terminate_and_reap(child: &mut tokio::process::Child) {
    let _ = child.start_kill();
    let _ = tokio::time::timeout(CLEANUP_ALLOWANCE, child.wait()).await;
}

/// The path components of a command line, for logging without shell quoting.
pub fn describe(args: &[impl AsRef<OsStr>]) -> String {
    let parts: Vec<String> = args
        .iter()
        .map(|a| a.as_ref().to_string_lossy().into_owned())
        .collect();
    format!("git {}", parts.join(" "))
}

/// `A U Thor <a@example.com> 1794122676 +0800` -> `A U Thor <a@example.com>`.
///
/// The trailing timestamp and timezone are Git's, not the identity the user
/// needs confirmed before committing.
fn trim_ident(raw: &str) -> String {
    match raw.rfind('>') {
        Some(end) => raw.get(..=end).unwrap_or(raw).to_string(),
        None => raw.to_string(),
    }
}

/// Whether a git failure means "there is no work tree here".
///
/// Git has no exit code for this — it uses 128 for every `fatal:` — so the
/// message is the only signal available. Matching text is fragile in general;
/// here the alternative is worse, because treating all of 128 as "no work
/// tree" would report a permission error as "no repository here" and send the
/// user looking in the wrong place. Both phrases are git's own and stable
/// across the versions this targets: `--show-toplevel` refuses a bare
/// repository with the second one, and a bare repository is deliberately not a
/// supported worktree (#4457).
fn is_not_a_repository(stderr: &str) -> bool {
    stderr.contains("not a git repository") || stderr.contains("must be run in a work tree")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guard(args: &[&str]) -> Result<Command> {
        GitCmd::new("git", "/repo").build(args)
    }

    #[test]
    fn refuses_a_mutating_subcommand_by_name() {
        for args in [
            vec!["commit", "-m", "x"],
            vec!["push"],
            vec!["checkout", "main"],
        ] {
            assert!(guard(&args).is_err(), "expected {args:?} to be refused");
        }
    }

    #[test]
    fn allows_the_read_form_of_a_subcommand_that_can_also_write() {
        // `git worktree list` and `git worktree add` share their first argument,
        // so the name is not enough — this is the check that tells them apart.
        assert!(guard(&["worktree", "list", "--porcelain"]).is_ok());
    }

    #[test]
    fn refuses_the_write_forms_of_that_subcommand() {
        for args in [
            vec!["worktree", "add", "/tmp/wt"],
            vec!["worktree", "remove", "/tmp/wt"],
            vec!["worktree", "prune"],
            vec!["worktree", "lock", "/tmp/wt"],
            // A bare `git worktree` lists, but nothing here asks for that
            // spelling, so an argument this module cannot vouch for fails closed.
            vec!["worktree"],
            vec!["worktree", "--help"],
        ] {
            assert!(guard(&args).is_err(), "expected {args:?} to be refused");
        }
    }

    #[test]
    fn allows_hash_object_to_compute_but_refuses_its_write_form() {
        assert!(guard(&["hash-object", "-t", "tree", "--stdin"]).is_ok());
        for args in [
            vec!["hash-object", "-w", "-t", "tree", "--stdin"],
            vec!["hash-object", "--write", "-t", "tree", "--stdin"],
        ] {
            assert!(guard(&args).is_err(), "expected {args:?} to be refused");
        }
    }

    #[test]
    fn refuses_commands_outside_the_closed_read_set() {
        // A denylist would pass `update-ref` until someone added it. The
        // allowlist refuses every write command this crate has never heard of
        // (#4458 SC-04).
        for args in [
            vec!["update-ref", "refs/heads/x", "HEAD"],
            // `symbolic-ref` is allowed only as its exact quiet HEAD read;
            // its write shapes are refused by the dedicated form test.
            vec!["update-index", "--add", "x"],
            vec!["stash"],
            vec!["tag", "v1"],
            vec!["config", "user.name", "x"],
            vec!["notes", "add", "-m", "x"],
            vec!["gc"],
            vec!["reflog", "expire", "--all"],
            vec!["credential", "fill"],
            vec!["apply", "patch"],
            vec!["fetch"],
        ] {
            let error = guard(&args).expect_err("a non-read command must be refused");
            assert!(
                error.to_string().contains("read-only"),
                "the refusal should say why, got: {error}"
            );
        }
    }

    /// `git remote -v <subcommand>` still dispatches the subcommand, so the
    /// read admission is the exact two-token argv, not a `-v` prefix.
    #[test]
    fn remote_is_read_only_as_the_exact_listing() {
        assert!(guard(&["remote", "-v"]).is_ok());
        for args in [
            vec!["remote", "add", "origin", "https://example.com/r.git"],
            vec!["remote", "set-url", "origin", "https://example.com/x.git"],
            vec!["remote", "remove", "origin"],
            vec!["remote"],
            // The trailing subcommand after `-v` is a real dispatch: without
            // the exact-argv check these would write `.git/config`.
            vec!["remote", "-v", "add", "origin", "https://example.com/r.git"],
            vec![
                "remote",
                "-v",
                "set-url",
                "origin",
                "https://example.com/x.git",
            ],
            vec!["remote", "-v", "remove", "origin"],
            vec!["remote", "-v", "rename", "origin", "upstream"],
            vec!["remote", "-v", "get-url", "origin"],
        ] {
            let error = guard(&args).expect_err("expected a remote write to be refused");
            assert!(
                error.to_string().contains("only `git remote -v` is a read"),
                "the refusal should name the exact read form, got: {error}"
            );
        }
    }

    /// #4456: the unborn-branch identity needs `symbolic-ref`, which is also a
    /// write command. Only the exact quiet HEAD print is admitted, because a
    /// trailing ref argument after `-q` would still write the symref.
    #[test]
    fn symbolic_ref_is_read_only_as_the_exact_quiet_head_print() {
        assert!(guard(&["symbolic-ref", "-q", "HEAD"]).is_ok());
        for args in [
            vec!["symbolic-ref", "HEAD"],
            vec!["symbolic-ref", "HEAD", "refs/heads/other"],
            vec!["symbolic-ref", "-q", "HEAD", "refs/heads/other"],
            vec!["symbolic-ref", "--delete", "HEAD"],
            vec!["symbolic-ref", "-q"],
        ] {
            let error = guard(&args).expect_err("a symref write must be refused");
            assert!(
                error.to_string().contains("symbolic-ref"),
                "the refusal should name the command, got: {error}"
            );
        }
    }

    #[test]
    fn options_that_write_or_execute_are_refused_even_under_a_read_subcommand() {
        for args in [
            vec!["diff", "--output=/tmp/x", "HEAD"],
            vec!["diff", "--ext-diff"],
            vec!["diff", "--textconv", "--", "a.txt"],
            vec!["diff", "--no-index", "/etc/passwd", "/etc/hosts"],
            vec!["log", "--output=/tmp/x"],
            vec!["show", "--ext-diff", "HEAD"],
            vec!["hash-object", "--path=.gitattributes", "--stdin"],
        ] {
            let error = guard(&args).expect_err("unsafe read option must be refused");
            assert!(
                error.to_string().contains("writes a file")
                    || error.to_string().contains("configured program"),
                "the refusal should say why, got: {error}"
            );
        }
        // After `--`, every token is a pathname — a file really may be named
        // `--output=x`, and refusing it would hide a real path.
        assert!(guard(&["diff", "--", "--output=x"]).is_ok());
    }

    #[test]
    fn the_tool_version_is_a_read_with_no_subcommand() {
        assert!(guard(&["--version"]).is_ok());
    }

    #[test]
    fn the_child_carries_the_fsmonitor_policy_without_changing_hook_pathspecs() {
        let command = GitCmd::new("git", "/repo")
            .build(&["status"])
            .expect("status is a read");
        let std_command = command.as_std();
        let argv: Vec<_> = std_command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert!(
            !argv.iter().any(|arg| arg == "--literal-pathspecs"),
            "the literal rule is per argument; a global flag leaks into hooks: {argv:?}"
        );
        assert!(
            argv.windows(2)
                .any(|pair| pair == ["-c", "core.fsmonitor=false"]),
            "fsmonitor can execute repository configuration during a read: {argv:?}"
        );

        let envs: std::collections::HashMap<_, _> = std_command
            .get_envs()
            .map(|(key, value)| (key.to_os_string(), value.map(OsStr::to_os_string)))
            .collect();
        assert_eq!(
            envs.get(OsStr::new("GIT_LITERAL_PATHSPECS")),
            Some(&None),
            "an inherited literal-pathspec environment would change hook semantics"
        );
        assert_eq!(
            envs.get(OsStr::new("GIT_EXTERNAL_DIFF")),
            Some(&None),
            "an inherited external-diff program must not reach a read"
        );
        assert_eq!(
            envs.get(OsStr::new("GIT_CONFIG_COUNT")),
            Some(&None),
            "config injection through the environment must not pass"
        );
    }

    #[test]
    fn the_read_path_still_refuses_the_mutation_subcommands() {
        // Opening the typed write forms must not have opened the read path:
        // `stage_path` constructs its argv inside this module, but a caller
        // reaching `build` with the same words is still refused.
        for args in [
            vec!["add", "-A", "--", "a.txt"],
            vec!["reset", "-q", "HEAD", "--", "a.txt"],
            vec!["rm", "--cached", "a.txt"],
        ] {
            assert!(guard(&args).is_err(), "expected {args:?} to be refused");
        }
    }

    /// #4457: a Sandbox execution has no approved in-Sandbox Git executor, and
    /// constructing a host command from its visible path would silently read
    /// the host repository. Binding refuses before any process exists.
    #[test]
    fn binding_a_sandbox_execution_refuses_instead_of_using_host_git() {
        use crate::execution::{
            ExecutionBackend, ExecutionToolchain, SandboxExecution, SessionExecution,
            ToolchainSource,
        };
        let execution = SessionExecution::new(
            "agent1:dev",
            "instance-1",
            "%3",
            Some(4242),
            ExecutionBackend::Sandbox(SandboxExecution {
                execution_id: "e1".to_string(),
                backend: "bwrap".to_string(),
                policy_digest: "sha256:abc".to_string(),
            }),
            "/workspace",
            std::collections::BTreeMap::new(),
            ExecutionToolchain {
                identity: "sandbox:sha256:abc".to_string(),
                source: ToolchainSource::SandboxComposition,
            },
        );
        let failure = GitCmd::bind(execution, "git").expect_err("Sandbox must refuse");
        match failure {
            GitFailure::Unavailable { reason, message } => {
                assert_eq!(reason, "sandbox_execution_unsupported");
                assert!(message.contains("e1"));
                assert!(message.contains("will not fall back to host Git"));
            }
            other => panic!("expected unavailable, got {other:?}"),
        }
    }

    /// A Native binding carries the execution environment and authority into
    /// the child, exactly as the provider resolved them.
    #[test]
    fn binding_a_native_execution_carries_its_environment_and_generation() {
        use crate::execution::{
            ExecutionBackend, ExecutionToolchain, SessionExecution, ToolchainSource,
        };
        let environment = std::collections::BTreeMap::from([(
            "GIT_AUTHOR_NAME".to_string(),
            "Session Author".to_string(),
        )]);
        let execution = SessionExecution::new(
            "agent1:dev",
            "instance-1",
            "%3",
            Some(4242),
            ExecutionBackend::Native,
            "/repo",
            environment.clone(),
            ExecutionToolchain {
                identity: "native-host".to_string(),
                source: ToolchainSource::NativeHost,
            },
        );
        let generation = execution.generation().to_string();
        let command = GitCmd::bind(execution, "git").expect("Native binds");
        assert_eq!(command.workdir(), Path::new("/repo"));
        assert_eq!(command.execution().unwrap().generation(), generation);
        assert_eq!(command.execution().unwrap().environment(), &environment);
        let built = command
            .build(&["status"])
            .expect("read-only status is allowed")
            .as_std()
            .get_envs()
            .map(|(key, value)| (key.to_os_string(), value.map(OsStr::to_os_string)))
            .collect::<std::collections::HashMap<_, _>>();
        assert_eq!(
            built.get(OsStr::new("GIT_AUTHOR_NAME")),
            Some(&Some(std::ffi::OsString::from("Session Author")))
        );
    }

    #[test]
    fn debug_output_redacts_environment_values() {
        use crate::execution::{
            ExecutionBackend, ExecutionToolchain, SessionExecution, ToolchainSource,
        };
        let execution = SessionExecution::new(
            "agent1:dev",
            "instance-1",
            "%3",
            None,
            ExecutionBackend::Native,
            "/repo",
            std::collections::BTreeMap::from([(
                "GITHUB_TOKEN".to_string(),
                "secret-value".to_string(),
            )]),
            ExecutionToolchain {
                identity: "native-host".to_string(),
                source: ToolchainSource::NativeHost,
            },
        );
        let command = GitCmd::bind(execution, "git").unwrap();
        let debug = format!("{command:?}");
        assert!(debug.contains("GITHUB_TOKEN"));
        assert!(!debug.contains("secret-value"));
    }

    /// #4080: explicit Session values reach the child, but the module's fixed
    /// repository scrubs and prompt/locale policy still win over any binding.
    #[test]
    fn explicit_session_overrides_reach_the_child_and_safety_still_wins() {
        let mut environment = std::collections::BTreeMap::new();
        environment.insert("PATH".to_string(), "/session/bin".to_string());
        environment.insert("GIT_AUTHOR_NAME".to_string(), "Session Author".to_string());
        environment.insert("GIT_DIR".to_string(), "/elsewhere/.git".to_string());
        environment.insert("GIT_TERMINAL_PROMPT".to_string(), "1".to_string());
        let command = GitCmd::new("git", "/repo")
            .with_environment(environment)
            .build(&["status"])
            .expect("read-only status is allowed");

        let envs: std::collections::HashMap<_, _> = command
            .as_std()
            .get_envs()
            .map(|(key, value)| (key.to_os_string(), value.map(OsStr::to_os_string)))
            .collect();
        assert_eq!(
            envs.get(OsStr::new("PATH")),
            Some(&Some(std::ffi::OsString::from("/session/bin"))),
            "an explicitly bound value reaches the child"
        );
        assert_eq!(
            envs.get(OsStr::new("GIT_AUTHOR_NAME")),
            Some(&Some(std::ffi::OsString::from("Session Author")))
        );
        assert_eq!(
            envs.get(OsStr::new("GIT_DIR")),
            Some(&None),
            "the repository scrub must win over a Session value"
        );
        assert_eq!(
            envs.get(OsStr::new("GIT_TERMINAL_PROMPT")),
            Some(&Some(std::ffi::OsString::from("0"))),
            "the no-prompt policy must win over a Session value"
        );
    }

    #[test]
    fn the_identity_reports_the_person_not_the_timestamp() {
        assert_eq!(
            trim_ident("A U Thor <a@example.com> 1794122676 +0800"),
            "A U Thor <a@example.com>"
        );
        assert_eq!(trim_ident("odd"), "odd");
    }

    #[test]
    fn recognises_gits_not_a_repository_message() {
        assert!(is_not_a_repository(
            "`git rev-parse --is-inside-work-tree` failed (exit status: 128): fatal: not a git repository (or any of the parent directories): .git"
        ));
        assert!(is_not_a_repository(
            "`git rev-parse --show-toplevel` failed (exit status: 128): fatal: this operation must be run in a work tree"
        ));
    }

    #[test]
    fn does_not_swallow_other_fatal_errors() {
        // Permission problems and missing tools must stay errors, or #750 SC4's
        // four failure states collapse into one.
        assert!(!is_not_a_repository(
            "`git status` failed (exit status: 128): fatal: detected dubious ownership in repository"
        ));
        assert!(!is_not_a_repository(""));
    }

    // ── wall-clock child lifecycle (#3462) ───────────────────────────────

    /// Install an executable fixture without this process writing the path it
    /// will exec — see [`crate::runtime::testing::install_via_a_child`] for
    /// the measured construction and the rejected `rename` alternative
    /// (#3504).
    #[cfg(target_os = "linux")]
    fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        crate::runtime::testing::install_via_a_child(&path, body).expect("install fake git");
        path
    }

    #[cfg(target_os = "linux")]
    fn process_running(pid: u32) -> bool {
        Path::new(&format!("/proc/{pid}")).exists()
    }

    /// How long a controlled child may take to reach its start barrier.
    ///
    /// This is not the timeout under test: the child is expected to start, and
    /// the bound only keeps a hung fixture from hanging the suite. `llvm-cov`
    /// instrumentation plus a loaded CI host can delay a fork/exec well past
    /// two seconds, so the budget is deliberately generous and asserted by the
    /// test's own deadline instead (#3462).
    #[cfg(target_os = "linux")]
    const CHILD_BARRIER_TIMEOUT: Duration = Duration::from_secs(30);

    #[cfg(target_os = "linux")]
    async fn wait_for_pid(path: &Path) -> u32 {
        let deadline = tokio::time::Instant::now() + CHILD_BARRIER_TIMEOUT;
        while tokio::time::Instant::now() < deadline {
            if let Ok(text) = std::fs::read_to_string(path) {
                if let Ok(pid) = text.trim().parse() {
                    return pid;
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("fake git never wrote {}", path.display());
    }

    /// Wait for a controlled child's PID while the task that owns it is live.
    ///
    /// A barrier that only polls the pidfile cannot tell a slow start from a
    /// spawn failure: a failed `exec` (for example `ETXTBSY` from a
    /// fixture-install race, #3504) never writes the pid, so the barrier used
    /// to burn its whole budget and report "never wrote" instead of the real
    /// error (#3484). The owned task finishing is the authoritative proof that
    /// the pidfile will never appear; surface that outcome immediately.
    #[cfg(target_os = "linux")]
    async fn wait_for_pid_or_task_end(
        path: &Path,
        running: &mut tokio::task::JoinHandle<Result<GitOutput>>,
    ) -> u32 {
        let deadline = tokio::time::Instant::now() + CHILD_BARRIER_TIMEOUT;
        while tokio::time::Instant::now() < deadline {
            if let Ok(text) = std::fs::read_to_string(path) {
                if let Ok(pid) = text.trim().parse() {
                    return pid;
                }
            }
            if running.is_finished() {
                match running.await {
                    Ok(Err(error)) => panic!(
                        "the controlled git child failed before writing {}: {error:#}",
                        path.display()
                    ),
                    Ok(Ok(_)) => panic!(
                        "the git command succeeded without the controlled child writing {}",
                        path.display()
                    ),
                    Err(join_error) => panic!(
                        "the git task ended before its child wrote {}: {join_error}",
                        path.display()
                    ),
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("fake git never wrote {}", path.display());
    }

    #[cfg(target_os = "linux")]
    async fn wait_for_exit(pid: u32) -> bool {
        let deadline = tokio::time::Instant::now() + CHILD_BARRIER_TIMEOUT;
        while tokio::time::Instant::now() < deadline {
            if !process_running(pid) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        false
    }

    /// Wait until `pid` holds `path` open for writing on descriptor 1.
    ///
    /// The holder redirects its stdout to the fixture before `exec`, so the
    /// descriptor crosses the `exec` and stays live until the holder exits —
    /// the kernel state the #3504 race produces when a forked child inherits a
    /// fixture writer's descriptor.
    #[cfg(target_os = "linux")]
    async fn wait_for_write_descriptor(pid: u32, path: &Path) {
        let deadline = tokio::time::Instant::now() + CHILD_BARRIER_TIMEOUT;
        while tokio::time::Instant::now() < deadline {
            if let Ok(target) = std::fs::read_link(format!("/proc/{pid}/fd/1")) {
                if target.as_path() == path {
                    return;
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!(
            "process {pid} never held {} open for writing",
            path.display()
        );
    }

    /// A controlled child that closes both pipes but stays alive must not keep
    /// the call pending past the deadline plus the bounded cleanup allowance.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_silent_child_that_never_exits_is_killed_at_the_deadline() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pidfile = dir.path().join("pid");
        let fake = script(
            dir.path(),
            "git-silent",
            &format!(
                "#!/bin/sh\necho $$ > '{}'\nexec sleep 60 >/dev/null 2>&1\n",
                pidfile.display()
            ),
        );
        let cmd = GitCmd::new(fake.to_string_lossy(), dir.path())
            .with_timeout(Duration::from_millis(500));

        let started = std::time::Instant::now();
        let error = cmd.run(&["status"], 1024).await.unwrap_err();
        let elapsed = started.elapsed();
        assert!(
            error.to_string().contains("timed out"),
            "unexpected error: {error:#}"
        );
        assert!(
            elapsed < Duration::from_millis(500) + CLEANUP_ALLOWANCE + Duration::from_secs(2),
            "deadline plus cleanup allowance was exceeded: {elapsed:?}"
        );

        let pid = wait_for_pid(&pidfile).await;
        assert!(
            wait_for_exit(pid).await,
            "the timed-out direct child {pid} was not reaped"
        );
    }

    /// A child that keeps stdout open without producing bytes is terminated and
    /// reaped; the timeout is an error, not a successful read.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_stalled_output_child_is_killed_and_reaped() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pidfile = dir.path().join("pid");
        let fake = script(
            dir.path(),
            "git-stalled",
            &format!(
                "#!/bin/sh\necho $$ > '{}'\nprintf 'partial'\nexec sleep 60\n",
                pidfile.display()
            ),
        );
        let cmd = GitCmd::new(fake.to_string_lossy(), dir.path())
            .with_timeout(Duration::from_millis(500));

        let error = cmd.run(&["status"], 1024).await.unwrap_err();
        assert!(
            error.to_string().contains("timed out"),
            "unexpected error: {error:#}"
        );
        let pid = wait_for_pid(&pidfile).await;
        assert!(
            wait_for_exit(pid).await,
            "the stalled direct child {pid} was not reaped"
        );
    }

    /// Dropping the caller future must not leave the direct git child alive.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn cancellation_kills_the_git_child() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pidfile = dir.path().join("pid");
        let fake = script(
            dir.path(),
            "git-cancelled",
            &format!(
                "#!/bin/sh\necho $$ > '{}'\nexec sleep 60 >/dev/null 2>&1\n",
                pidfile.display()
            ),
        );
        let cmd =
            GitCmd::new(fake.to_string_lossy(), dir.path()).with_timeout(Duration::from_secs(30));

        // A fixed 300 ms timeout can observe an early spawn/read error under
        // load and incorrectly treat it as cancellation. First prove the
        // controlled child actually started and is still running, then abort
        // the task that owns its process. The barrier watches the owned task
        // too, so a spawn failure is reported as that failure rather than as a
        // generic barrier timeout. The abort drops the caller future,
        // exercising kill_on_drop without relying on scheduler timing.
        let mut running = tokio::spawn(async move { cmd.run(&["status"], 1024).await });
        let pid = wait_for_pid_or_task_end(&pidfile, &mut running).await;
        assert!(
            process_running(pid) && !running.is_finished(),
            "the controlled git child must be alive before cancellation"
        );
        running.abort();
        let cancelled = running.await.expect_err("the task should be cancelled");
        assert!(
            cancelled.is_cancelled(),
            "unexpected task failure: {cancelled}"
        );
        assert!(
            wait_for_exit(pid).await,
            "cancellation left the direct git child {pid} alive"
        );
    }

    /// A child that never starts must be reported as the spawn failure it is,
    /// not as a start-barrier timeout (#3484).
    #[cfg(target_os = "linux")]
    #[tokio::test]
    #[should_panic(expected = "failed before writing")]
    async fn an_unspawnable_child_reports_the_spawn_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pidfile = dir.path().join("pid");
        let missing = dir.path().join("git-missing");
        let cmd = GitCmd::new(missing.to_string_lossy(), dir.path())
            .with_timeout(Duration::from_secs(30));

        let mut running = tokio::spawn(async move { cmd.run(&["status"], 1024).await });
        let _ = wait_for_pid_or_task_end(&pidfile, &mut running).await;
    }

    /// A child that finishes without reaching the barrier is reported as such;
    /// the barrier does not wait out its whole budget (#3484).
    #[cfg(target_os = "linux")]
    #[tokio::test]
    #[should_panic(expected = "succeeded without the controlled child writing")]
    async fn a_child_that_exits_before_the_barrier_is_reported() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pidfile = dir.path().join("pid");
        let fake = script(dir.path(), "git-exits-early", "#!/bin/sh\nexit 0\n");
        let cmd =
            GitCmd::new(fake.to_string_lossy(), dir.path()).with_timeout(Duration::from_secs(30));

        let mut running = tokio::spawn(async move { cmd.run(&["status"], 1024).await });
        let _ = wait_for_pid_or_task_end(&pidfile, &mut running).await;
    }

    /// A child that finishes inside the deadline still returns its exact
    /// stdout, and a non-zero exit keeps its status and diagnostics.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_normal_child_keeps_its_exact_output_and_failure() {
        let dir = tempfile::tempdir().expect("tempdir");
        let good = script(
            dir.path(),
            "git-good",
            "#!/bin/sh\nprintf 'exact-output\\n'\nprintf 'diagnostic\\n' >&2\nexit 0\n",
        );
        let output = GitCmd::new(good.to_string_lossy(), dir.path())
            .with_timeout(Duration::from_secs(5))
            .run(&["status"], 1024)
            .await
            .expect("a fast child must succeed");
        assert_eq!(output.stdout_string(), "exact-output\n");
        assert!(!output.truncated());

        let bad = script(
            dir.path(),
            "git-bad",
            "#!/bin/sh\nprintf 'ignored\\n'\nprintf 'fatal diagnostic\\n' >&2\nexit 7\n",
        );
        let error = GitCmd::new(bad.to_string_lossy(), dir.path())
            .with_timeout(Duration::from_secs(5))
            .run(&["status"], 1024)
            .await
            .unwrap_err();
        let text = format!("{error:#}");
        assert!(text.contains("failed (exit status: 7)"), "{text}");
        assert!(text.contains("fatal diagnostic"), "{text}");
    }

    // ── fixture installation (#3504) ─────────────────────────────────────

    /// A writable descriptor on the executable's inode makes `exec` fail with
    /// `ETXTBSY` until it closes. The old [`script`] wrote the fixture from
    /// this process, so a child forked by a concurrent test while that write
    /// was in flight inherited exactly such a descriptor.
    ///
    /// The holder reproduces that child deterministically: it redirects its
    /// stdout to the fixture before `exec`, so the write descriptor crosses the
    /// `exec` and stays live until the holder exits. `git-held` cannot exec
    /// while it lives, the fixture installed by the corrected helper can, and
    /// the held file executes again once the holder is gone — the live write
    /// descriptor was the only difference.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_live_write_descriptor_is_what_makes_a_fixture_unexecutable() {
        let dir = tempfile::tempdir().expect("tempdir");
        let held = script(dir.path(), "git-held", "#!/bin/sh\nexit 0\n");
        let installed = script(
            dir.path(),
            "git-installed",
            "#!/bin/sh\nprintf 'ok\\n'\nexit 0\n",
        );

        // Installing a fixture must leave no descriptor on the executable in
        // this process, whose table every fork copies.
        for entry in std::fs::read_dir("/proc/self/fd").expect("list descriptors") {
            let target = std::fs::read_link(entry.expect("descriptor entry").path());
            assert_ne!(
                target.ok().as_deref(),
                Some(installed.as_path()),
                "the installed fixture is still open in this process"
            );
        }

        let pidfile = dir.path().join("holder.pid");
        let mut holder = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg("echo $$ > \"$2\"; exec sleep 60 >> \"$1\"")
            .arg("sh")
            .arg(&held)
            .arg(&pidfile)
            .spawn()
            .expect("spawn the write-descriptor holder");
        let pid = wait_for_pid(&pidfile).await;
        wait_for_write_descriptor(pid, &held).await;

        // not-tmux: executes the git fixture; the variable holds a fixture path.
        let busy = std::process::Command::new(&held)
            .arg("status")
            .output()
            .expect_err("executing a write-held fixture must fail");
        assert!(
            busy.to_string().contains("Text file busy"),
            "expected ETXTBSY, got: {busy}"
        );

        // not-tmux: executes the git fixture; the variable holds a fixture path.
        let output = std::process::Command::new(&installed)
            .arg("status")
            .output()
            .expect("a fixture installed via a child must execute");
        assert!(output.status.success());
        assert_eq!(output.stdout, b"ok\n".to_vec());

        holder.kill().expect("stop the write-descriptor holder");
        holder.wait().expect("reap the write-descriptor holder");
        assert!(
            wait_for_exit(pid).await,
            "the write-descriptor holder {pid} must be gone"
        );
        // not-tmux: executes the git fixture; the variable holds a fixture path.
        let released = std::process::Command::new(&held)
            .arg("status")
            .output()
            .expect("the fixture must execute once its write descriptor is gone");
        assert!(released.status.success());
    }

    /// The #3504 race is between fixture installation and children forked by
    /// sibling tests, so repeat both concurrently: every worker installs and
    /// executes four fixtures while the rest of the suite keeps spawning.
    #[cfg(target_os = "linux")]
    #[test]
    fn fixture_installation_survives_repeated_parallel_spawns() {
        let mut workers = Vec::new();
        for worker in 0..4 {
            workers.push(std::thread::spawn(move || {
                for round in 0..4 {
                    let dir = tempfile::tempdir().expect("tempdir");
                    let fixture = script(
                        dir.path(),
                        &format!("git-parallel-{worker}-{round}"),
                        "#!/bin/sh\nprintf 'ok\\n'\nexit 0\n",
                    );
                    // not-tmux: executes the git fixture; the variable holds a
                    // fixture path.
                    let output = std::process::Command::new(&fixture)
                        .arg("status")
                        .output()
                        .expect("a parallel fixture must execute");
                    assert!(output.status.success());
                    assert_eq!(output.stdout, b"ok\n".to_vec());
                }
            }));
        }
        for worker in workers {
            worker.join().expect("a fixture worker must not panic");
        }
    }

    // ── child telemetry (#4459) ──────────────────────────────────────────

    /// Every provider-level child event, with the active count the test can
    /// compare to the gauge the Agent adapter derives from it.
    #[cfg(unix)]
    #[derive(Default)]
    struct CaptureTelemetry {
        events: std::sync::Mutex<Vec<(GitCommandClass, GitOutcome)>>,
        active: std::sync::atomic::AtomicI64,
    }

    #[cfg(unix)]
    impl GitTelemetry for CaptureTelemetry {
        fn subprocess_started(&self, _class: GitCommandClass) {
            self.active
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }

        fn subprocess_finished(
            &self,
            class: GitCommandClass,
            outcome: GitOutcome,
            _duration: Duration,
        ) {
            self.active
                .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            if let Ok(mut events) = self.events.lock() {
                events.push((class, outcome));
            }
        }
    }

    #[cfg(unix)]
    fn telemetry_script(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        crate::runtime::testing::install_via_a_child(&path, body).expect("install fake git");
        path
    }

    #[cfg(unix)]
    fn captured(telemetry: &CaptureTelemetry) -> Vec<(GitCommandClass, GitOutcome)> {
        telemetry
            .events
            .lock()
            .map(|events| events.clone())
            .unwrap_or_default()
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_successful_child_reports_its_command_class_once() {
        let dir = tempfile::tempdir().expect("tempdir");
        let fake = telemetry_script(dir.path(), "git-ok", "#!/bin/sh\nexit 0\n");
        let telemetry = Arc::new(CaptureTelemetry::default());
        let cmd = GitCmd::new(fake.to_string_lossy(), dir.path())
            .with_telemetry(Arc::clone(&telemetry) as Arc<dyn GitTelemetry>);
        cmd.run(&["status", "--porcelain=v2"], 1024)
            .await
            .expect("the fixture exits 0");
        assert_eq!(
            captured(&telemetry),
            vec![(GitCommandClass::Status, GitOutcome::Success)]
        );
        assert_eq!(
            telemetry.active.load(std::sync::atomic::Ordering::SeqCst),
            0
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_nonzero_child_reports_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let fake = telemetry_script(dir.path(), "git-fail", "#!/bin/sh\nexit 1\n");
        let telemetry = Arc::new(CaptureTelemetry::default());
        let cmd = GitCmd::new(fake.to_string_lossy(), dir.path())
            .with_telemetry(Arc::clone(&telemetry) as Arc<dyn GitTelemetry>);
        cmd.run(&["diff", "--stat"], 1024)
            .await
            .expect_err("the fixture exits non-zero");
        assert_eq!(
            captured(&telemetry),
            vec![(GitCommandClass::Diff, GitOutcome::Error)]
        );
        assert_eq!(
            telemetry.active.load(std::sync::atomic::Ordering::SeqCst),
            0
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_child_that_hits_its_deadline_reports_timeout() {
        let dir = tempfile::tempdir().expect("tempdir");
        let fake = telemetry_script(
            dir.path(),
            "git-slow",
            "#!/bin/sh\nexec sleep 60 >/dev/null 2>&1\n",
        );
        let telemetry = Arc::new(CaptureTelemetry::default());
        let cmd = GitCmd::new(fake.to_string_lossy(), dir.path())
            .with_timeout(Duration::from_millis(150))
            .with_telemetry(Arc::clone(&telemetry) as Arc<dyn GitTelemetry>);
        cmd.run(&["status"], 1024)
            .await
            .expect_err("the fixture outlives the deadline");
        assert_eq!(
            captured(&telemetry),
            vec![(GitCommandClass::Status, GitOutcome::Timeout)]
        );
        assert_eq!(
            telemetry.active.load(std::sync::atomic::Ordering::SeqCst),
            0
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_dropped_child_reports_cancelled_and_settles_the_active_count() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pidfile = dir.path().join("child.pid");
        let fake = telemetry_script(
            dir.path(),
            "git-linger",
            &format!(
                "#!/bin/sh\necho $$ > '{}'\nexec sleep 60 >/dev/null 2>&1\n",
                pidfile.display()
            ),
        );
        let telemetry = Arc::new(CaptureTelemetry::default());
        let cmd = GitCmd::new(fake.to_string_lossy(), dir.path())
            .with_timeout(Duration::from_secs(30))
            .with_telemetry(Arc::clone(&telemetry) as Arc<dyn GitTelemetry>);

        let running = tokio::spawn(async move { cmd.run(&["status"], 1024).await });
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while !pidfile.exists() {
            assert!(
                !running.is_finished(),
                "the fixture ended before it started"
            );
            assert!(
                tokio::time::Instant::now() < deadline,
                "the fixture never started"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        running.abort();
        assert!(running.await.is_err(), "the task must be cancelled");

        assert_eq!(
            captured(&telemetry),
            vec![(GitCommandClass::Status, GitOutcome::Cancelled)]
        );
        assert_eq!(
            telemetry.active.load(std::sync::atomic::Ordering::SeqCst),
            0
        );
    }
}
