//! Pinned command-count and latency measurement for #4456 SC-04.
//!
//! The same file is run against the **base** commit (with
//! `NESS_GIT_MEASUREMENT_BASELINE=1`, so candidate-only assertions are
//! skipped) and the **candidate** commit. Both runs use a real temporary
//! repository, an instrumented git executable that logs every invocation, and
//! the same request sequence:
//!
//! - `git.root` — the identity-only path;
//! - `git.status` at contract v2 — the mutation-precondition listing;
//! - `git.log` — immutable history;
//! - `git.diff` at contract v3 with an immutable commit source (the base
//!   commit serves the same request through its legacy v2 handler, which is
//!   exactly the baseline this change replaces).
//!
//! 30 cold samples (a fresh provider per sample) and 30 warm samples (one
//! provider after a warmup) are recorded for a small and a large repository.
//! The printed `MEASURE` lines carry the runner, toolchain, sample count, p50,
//! p95 and per-command counts; CI and the Issue evidence read those lines and
//! make no claim beyond them.

#![cfg(unix)]
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::expect_used,
    clippy::indexing_slicing
)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use nession_common::extension::AgentExtension;
use nession_git::{
    ContextUnavailable, ExecutionBackend, ExecutionContextResolver, ExecutionToolchain,
    GitAgentExtension, SessionExecution, ToolchainSource,
};
use serde_json::{json, Value};

const SAMPLES: usize = 30;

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

fn fixture(file_count: usize) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("fixture tempdir");
    git(dir.path(), &["init", "-q", "-b", "main"]);
    git(dir.path(), &["config", "user.name", "Nession Test"]);
    git(dir.path(), &["config", "user.email", "test@example.com"]);
    for index in 0..file_count {
        std::fs::write(
            dir.path().join(format!("file-{index:04}.txt")),
            format!("line {index}\n"),
        )
        .expect("fixture file");
    }
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-qm", "initial"]);
    // A representative working tree: some changed paths for the snapshot.
    for index in 0..10.min(file_count) {
        std::fs::write(
            dir.path().join(format!("file-{index:04}.txt")),
            format!("changed {index}\n"),
        )
        .expect("changed file");
    }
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

#[derive(Default, Clone, Copy)]
struct Counts {
    version: usize,
    status: usize,
    diff: usize,
    log: usize,
    rev_parse: usize,
    show: usize,
    diff_tree: usize,
}

impl Counts {
    fn add(&mut self, other: Counts) {
        self.version += other.version;
        self.status += other.status;
        self.diff += other.diff;
        self.log += other.log;
        self.rev_parse += other.rev_parse;
        self.show += other.show;
        self.diff_tree += other.diff_tree;
    }
}

fn counts_from_log(path: &Path) -> Counts {
    let mut counts = Counts::default();
    let Ok(text) = std::fs::read_to_string(path) else {
        return counts;
    };
    for line in text.lines() {
        for token in line.split_whitespace() {
            match token {
                "--version" => counts.version += 1,
                "status" => counts.status += 1,
                "diff" => counts.diff += 1,
                "log" => counts.log += 1,
                "rev-parse" => counts.rev_parse += 1,
                "show" => counts.show += 1,
                "diff-tree" => counts.diff_tree += 1,
                _ => {}
            }
        }
    }
    counts
}

fn percentile(sorted: &[Duration], fraction: f64) -> Duration {
    if sorted.is_empty() {
        return Duration::ZERO;
    }
    let index = ((sorted.len() - 1) as f64 * fraction).round() as usize;
    sorted[index.min(sorted.len() - 1)]
}

fn millis(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

struct Sample {
    elapsed: Duration,
    counts: Counts,
}

struct Measurement {
    name: &'static str,
    samples: Vec<Sample>,
}

impl Measurement {
    fn totals(&self) -> Counts {
        let mut total = Counts::default();
        for sample in &self.samples {
            total.add(sample.counts);
        }
        total
    }

    fn latencies(&self) -> Vec<Duration> {
        let mut values: Vec<Duration> = self.samples.iter().map(|sample| sample.elapsed).collect();
        values.sort_unstable();
        values
    }
}

const OPERATIONS: [&str; 4] = ["git.root", "git.status", "git.log", "git.diff"];

fn request_for(operation: &str, oid: &str) -> Value {
    match operation {
        "git.root" => json!({"session": "agent:s"}),
        "git.status" => json!({"session": "agent:s", "contract_version": 2}),
        "git.log" => json!({"session": "agent:s", "limit": 10}),
        "git.diff" => json!({
            "session": "agent:s",
            "path": "file-0000.txt",
            "source": {"kind": "commit", "oid": oid},
            "contract_version": 3,
        }),
        other => panic!("unknown measurement operation {other}"),
    }
}

fn run_once(extension: &GitAgentExtension, log: &Path, operation: &str, request: &Value) -> Sample {
    std::fs::write(log, b"").expect("reset command log");
    let started = Instant::now();
    let response = tokio::runtime::Runtime::new()
        .expect("tokio runtime")
        .block_on(async { extension.handle_command(operation, request.clone()).await })
        .expect("the extension answers");
    let elapsed = started.elapsed();
    assert_eq!(response["state"], "ok", "{operation} answered {response}");
    Sample {
        elapsed,
        counts: counts_from_log(log),
    }
}

fn extension(git_bin: &Path, repo: &Path) -> GitAgentExtension {
    GitAgentExtension::new(
        git_bin.to_string_lossy(),
        Arc::new(FixedExecution(repo.to_path_buf())),
    )
}

fn runner() -> String {
    let uname = Command::new("uname")
        .args(["-srm"])
        .output()
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
        .unwrap_or_else(|_| "unknown".to_string());
    let rustc = Command::new("rustc")
        .arg("--version")
        .output()
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
        .unwrap_or_else(|_| "unknown".to_string());
    let git_version = Command::new(real_git())
        .arg("--version")
        .output()
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
        .unwrap_or_else(|_| "unknown".to_string());
    format!("{uname} | {rustc} | {git_version}")
}

#[test]
fn measure_git_read_command_counts_and_latency() {
    let asserting = std::env::var("NESS_GIT_MEASUREMENT_BASELINE").is_err();
    let runner = runner();
    eprintln!("MEASURE runner={runner}");

    for (size_name, file_count) in [("small", 1), ("large", 400)] {
        let instrumentation = tempfile::tempdir().expect("instrumentation tempdir");
        let log = instrumentation.path().join("invocations.log");
        let wrapper = instrumentation.path().join("git-counting");
        let real = real_git();
        install_script(
            &wrapper,
            &format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexec '{}' \"$@\"\n",
                log.to_string_lossy().replace('\'', "'\\''"),
                real.to_string_lossy().replace('\'', "'\\''")
            ),
        );
        let repo = fixture(file_count);
        let oid = String::from_utf8_lossy(
            &Command::new(real_git())
                .arg("-C")
                .arg(repo.path())
                .args(["rev-parse", "HEAD"])
                .output()
                .expect("head")
                .stdout,
        )
        .trim()
        .to_string();

        for operation in OPERATIONS {
            let request = request_for(operation, &oid);

            // Cold: a fresh provider (empty availability cache and coalescer)
            // for every sample.
            let mut cold = Measurement {
                name: operation,
                samples: Vec::new(),
            };
            for _ in 0..SAMPLES {
                let extension = extension(&wrapper, repo.path());
                cold.samples
                    .push(run_once(&extension, &log, operation, &request));
            }

            // Warm: one provider, one warmup, then the same read repeatedly.
            let warm_extension = extension(&wrapper, repo.path());
            let _ = run_once(&warm_extension, &log, operation, &request);
            let mut warm = Measurement {
                name: operation,
                samples: Vec::new(),
            };
            for _ in 0..SAMPLES {
                warm.samples
                    .push(run_once(&warm_extension, &log, operation, &request));
            }

            for (mode, measurement) in [("cold", &cold), ("warm", &warm)] {
                let totals = measurement.totals();
                let latencies = measurement.latencies();
                eprintln!(
                    "MEASURE repo={size_name} op={} mode={mode} samples={} p50_ms={:.3} p95_ms={:.3} version={} status={} diff={} log={} rev_parse={} show={} diff_tree={}",
                    measurement.name,
                    measurement.samples.len(),
                    millis(percentile(&latencies, 0.50)),
                    millis(percentile(&latencies, 0.95)),
                    totals.version,
                    totals.status,
                    totals.diff,
                    totals.log,
                    totals.rev_parse,
                    totals.show,
                    totals.diff_tree,
                );
            }

            if asserting {
                let cold_totals = cold.totals();
                let warm_totals = warm.totals();
                match operation {
                    "git.root" | "git.log" => {
                        // Identity-only and immutable-history reads never scan
                        // the worktree, cold or warm.
                        assert_eq!(cold_totals.status, 0, "{size_name}/{operation}");
                        assert_eq!(warm_totals.status, 0, "{size_name}/{operation}");
                    }
                    "git.status" => {
                        // The contract requires a status scan every read, but
                        // an unchanged execution generation must not repeat
                        // `git --version`.
                        assert!(warm_totals.status >= SAMPLES, "{size_name}/status");
                        assert_eq!(
                            warm_totals.version, 0,
                            "warm status repeated the availability probe for {size_name}"
                        );
                        assert_eq!(cold_totals.version, SAMPLES);
                    }
                    "git.diff" => {
                        // The immutable commit source must not scan the
                        // worktree through the successor contract.
                        assert_eq!(
                            cold_totals.status, 0,
                            "commit diff scanned the worktree for {size_name}"
                        );
                        assert_eq!(
                            warm_totals.status, 0,
                            "commit diff scanned the worktree for {size_name}"
                        );
                    }
                    other => panic!("unmeasured operation {other}"),
                }
            }
        }
    }
}
