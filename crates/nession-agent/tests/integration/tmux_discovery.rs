#![allow(clippy::expect_used, clippy::unwrap_used)]

//! Native multi-server discovery evidence (#4601).
//!
//! Every server is a disposable tmux instance created by this test inside its
//! own tempdir, addressed with an explicit private `-S`. The test never uses a
//! standard socket directory, never probes the developer's tmux server and
//! never addresses a path it did not create. The injected fixture namespace is
//! what marks these candidates as this run's own under the #4597 test runtime.

use std::path::PathBuf;
use std::time::Duration;

use nession_agent::config::TmuxDiscoveryAdmission;
use nession_agent::tmux::discovery::{
    Coverage, DiscoveryPolicy, ExclusionReason, ScanReport, ServerClass, ServerState,
    TmuxServerRegistry,
};
use nession_tmux::TmuxCommand;

struct FixtureServer {
    dir: tempfile::TempDir,
    socket: PathBuf,
}

impl FixtureServer {
    fn start(name: &str) -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        Self::start_in(dir, name)
    }

    fn start_in(dir: tempfile::TempDir, name: &str) -> Self {
        let socket = dir.path().join("tmux.sock");
        let output = TmuxCommand::new("tmux", &socket)
            .output_blocking(&["new-session", "-d", "-s", name, "sleep 30"])
            .expect("spawn tmux fixture");
        assert!(
            output.status.success(),
            "fixture failed to start: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        Self { dir, socket }
    }

    fn pid(&self) -> u32 {
        let output = TmuxCommand::new("tmux", &self.socket)
            .output_blocking(&["display-message", "-p", "#{pid}"])
            .expect("tmux query");
        String::from_utf8_lossy(&output.stdout)
            .trim()
            .parse()
            .expect("server pid")
    }
}

impl Drop for FixtureServer {
    fn drop(&mut self) {
        let Ok(output) = TmuxCommand::new("tmux", &self.socket).output_blocking(&[
            "display-message",
            "-p",
            "#{socket_path}",
        ]) else {
            return;
        };
        if String::from_utf8_lossy(&output.stdout).trim() == self.socket.to_string_lossy() {
            let _ = TmuxCommand::new("tmux", &self.socket).output_blocking(&["kill-server"]);
        }
    }
}

/// Scan until the registry settles on the expected observation.
///
/// A tmux CLI spawn can exceed one probe deadline under CI load, and the
/// product's answer to a transient probe failure is a truthful `Unavailable`
/// record plus a later re-scan — not a claim of absence. These tests assert
/// that the fixture is *eventually* discovered (and, for exclusion, that the
/// protected path is never in any pass); they must not assume the first pass
/// wins a race against a loaded machine (#4810).
async fn scan_until(
    registry: &TmuxServerRegistry,
    deadline: Duration,
    mut ready: impl FnMut(&TmuxServerRegistry, &ScanReport) -> bool,
) -> ScanReport {
    let started = std::time::Instant::now();
    loop {
        let report = registry.scan().await;
        if ready(registry, &report) || started.elapsed() >= deadline {
            return report;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn policy(primary: Option<PathBuf>, extra: Vec<PathBuf>, namespace: PathBuf) -> DiscoveryPolicy {
    let mut policy =
        DiscoveryPolicy::explicit(primary, extra, TmuxDiscoveryAdmission::None, Vec::new());
    policy.bounds = nession_tmux::discover::DiscoveryBounds {
        max_candidates: 16,
        max_concurrent_probes: 2,
        probe_timeout: Duration::from_secs(2),
        scan_budget: Duration::from_secs(10),
    };
    policy.with_fixture_namespace(namespace)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_isolated_servers_get_distinct_verified_identities() {
    // One fixture namespace holds both disposable servers, so both are this
    // run's own while anything outside remains subject to mandatory exclusion.
    let namespace_dir = tempfile::tempdir().expect("namespace tempdir");
    let first = FixtureServer::start_in(
        tempfile::Builder::new()
            .prefix("first-")
            .tempdir_in(namespace_dir.path())
            .expect("first dir"),
        "discovery-first",
    );
    let second = FixtureServer::start_in(
        tempfile::Builder::new()
            .prefix("second-")
            .tempdir_in(namespace_dir.path())
            .expect("second dir"),
        "discovery-second",
    );
    let namespace = namespace_dir.path().canonicalize().expect("canonical");

    let registry = TmuxServerRegistry::new(policy(
        Some(first.socket.clone()),
        vec![second.socket.clone()],
        namespace.clone(),
    ))
    .expect("registry");

    let report = scan_until(&registry, Duration::from_secs(15), |records, report| {
        report.summary.coverage == Coverage::Complete
            && report.summary.excluded.is_empty()
            && records.records().len() == 2
            && records
                .records()
                .iter()
                .any(|record| record.state == ServerState::Available)
    })
    .await;
    assert_eq!(report.summary.coverage, Coverage::Complete);
    assert_eq!(report.summary.excluded.len(), 0);
    assert_eq!(registry.records().len(), 2);

    let records = registry.records();
    let primary = records
        .iter()
        .find(|record| record.class == ServerClass::ConfiguredPrimary)
        .expect("the configured primary is classified as primary");
    assert_eq!(primary.state, ServerState::Available);
    assert_eq!(primary.pid, first.pid());
    assert_eq!(primary.class, ServerClass::ConfiguredPrimary);

    let external = records
        .iter()
        .find(|record| record.class == ServerClass::DiscoveredExternal)
        .expect("the additional server is external");
    assert_eq!(external.state, ServerState::Verified);
    assert_eq!(external.pid, second.pid());
    assert_ne!(primary.instance_id, external.instance_id);
    assert!(primary.instance_id.as_str().starts_with("srv_"));
    assert!(external.instance_id.as_str().starts_with("srv_"));
    assert!(external.preferred_socket.ends_with("tmux.sock"));

    // The pass did not create a server configuration, a socket directory or
    // any other file beside the fixtures.
    for server in [&first, &second] {
        let entries: Vec<_> = std::fs::read_dir(server.dir.path())
            .expect("read_dir")
            .map(|entry| entry.expect("entry").file_name())
            .collect();
        assert_eq!(
            entries.len(),
            1,
            "only the fixture socket may exist: {entries:?}"
        );
        assert_eq!(entries[0], "tmux.sock");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn identities_are_stable_across_scans_and_replacement_is_a_new_instance() {
    let first = FixtureServer::start("discovery-stable");
    let namespace = first.dir.path().canonicalize().expect("canonical");
    let registry = TmuxServerRegistry::new(policy(
        Some(first.socket.clone()),
        Vec::new(),
        namespace.clone(),
    ))
    .expect("registry");

    scan_until(&registry, Duration::from_secs(15), |records, _| {
        records.records().len() == 1 && records.records()[0].state == ServerState::Available
    })
    .await;
    let before = registry.records();
    assert_eq!(before.len(), 1);
    let first_id = before[0].instance_id.clone();
    scan_until(&registry, Duration::from_secs(15), |records, _| {
        records.records().len() == 1 && records.records()[0].state == ServerState::Available
    })
    .await;
    let after = registry.records();
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].instance_id, first_id, "a live server keeps its id");

    // Replace the server process on the same socket path. The new process must
    // not inherit the old instance id.
    let old_pid = after[0].pid;
    let _ = TmuxCommand::new("tmux", &first.socket).output_blocking(&["kill-server"]);
    // Wait for the old process to disappear so the fixture can start a new
    // one; a replaced server must get a new instance identity.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while nession_tmux::discover::process_identity(old_pid).is_some()
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(20));
    }
    let output = TmuxCommand::new("tmux", &first.socket)
        .output_blocking(&["new-session", "-d", "-s", "discovery-stable", "sleep 30"])
        .expect("restart fixture");
    assert!(output.status.success());

    scan_until(&registry, Duration::from_secs(15), |records, _| {
        let known = records.records();
        known
            .iter()
            .any(|record| record.state == ServerState::Available)
            && known
                .iter()
                .any(|record| record.state == ServerState::Retired)
    })
    .await;
    let replaced = registry.records();
    let available = replaced
        .iter()
        .find(|record| record.state == ServerState::Available)
        .expect("the replacement server is available");
    assert_ne!(available.instance_id, first_id);
    let retired = replaced
        .iter()
        .find(|record| record.state == ServerState::Retired)
        .expect("the replaced instance is retired");
    assert_eq!(retired.instance_id, first_id);
    assert_eq!(registry.metrics().retired_servers, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reserved_test_root_outside_the_fixture_namespace_is_excluded_before_probing() {
    let first = FixtureServer::start("discovery-exclusion");
    let namespace = first.dir.path().canonicalize().expect("canonical");
    let reserved_dir = tempfile::tempdir().expect("reserved-name tempdir");
    let reserved = reserved_dir
        .path()
        .join(format!(
            "nession-test-runtime.leaked-{}",
            std::process::id()
        ))
        .join("tmux.sock");

    let registry = TmuxServerRegistry::new(policy(
        Some(first.socket.clone()),
        vec![reserved.clone()],
        namespace,
    ))
    .expect("registry");
    let report = scan_until(&registry, Duration::from_secs(15), |records, report| {
        report.summary.excluded.len() == 1
            && records.records().len() == 1
            && records.records()[0].state == ServerState::Available
    })
    .await;
    assert_eq!(report.summary.excluded.len(), 1);
    assert_eq!(report.summary.excluded[0].reason, ExclusionReason::TestRun);
    assert_eq!(report.summary.excluded[0].path, reserved);
    assert_eq!(registry.records().len(), 1);
    assert_eq!(registry.records()[0].class, ServerClass::ConfiguredPrimary);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_excluded_real_test_server_canary_is_never_probed_or_changed() {
    use std::os::unix::fs::MetadataExt;

    let fixture = FixtureServer::start("discovery-canary-host");
    let namespace = fixture.dir.path().canonicalize().expect("canonical");
    // A real disposable tmux server under a canonical reserved run-root name,
    // outside the fixture namespace. It is the protected canary: the scan must
    // not probe it, and its PID/socket/session must stay byte-identical.
    let canary_dir = tempfile::Builder::new()
        .prefix("nession-test-runtime.canary-")
        .tempdir_in(namespace.parent().expect("run root"))
        .expect("canary dir");
    let canary = FixtureServer::start_in(canary_dir, "canary-session");
    let canary_pid = canary.pid();
    let before = std::fs::symlink_metadata(&canary.socket).expect("canary socket metadata");
    let canary_sessions = TmuxCommand::new("tmux", &canary.socket)
        .output_blocking(&[
            "list-sessions",
            "-F",
            "#{session_name}:#{session_id}:#{pane_pid}",
        ])
        .expect("canary list");
    assert!(canary_sessions.status.success());

    let registry = TmuxServerRegistry::new(policy(
        Some(fixture.socket.clone()),
        vec![canary.socket.clone()],
        namespace,
    ))
    .expect("registry");
    let report = scan_until(&registry, Duration::from_secs(15), |records, _| {
        records.records().len() == 1 && records.records()[0].state == ServerState::Available
    })
    .await;

    assert!(report.summary.excluded.iter().any(|excluded| {
        excluded.reason == ExclusionReason::TestRun
            && excluded.path == canary.socket.canonicalize().expect("canary canonical")
    }));
    assert!(
        !report
            .results
            .iter()
            .any(|result| result.candidate.path == canary.socket.canonicalize().expect("canonical")),
        "an excluded canary is never probed"
    );
    assert_eq!(registry.records().len(), 1);

    // The canary is untouched: same process, same socket inode, same Sessions.
    assert!(nession_tmux::discover::process_state(canary_pid)
        .process_identity()
        .is_some());
    let after = std::fs::symlink_metadata(&canary.socket).expect("canary socket metadata");
    assert_eq!(before.ino(), after.ino(), "the canary socket inode changed");
    assert_eq!(before.len(), after.len(), "the canary socket size changed");
    let after_sessions = TmuxCommand::new("tmux", &canary.socket)
        .output_blocking(&[
            "list-sessions",
            "-F",
            "#{session_name}:#{session_id}:#{pane_pid}",
        ])
        .expect("canary list");
    assert_eq!(canary_sessions.stdout, after_sessions.stdout);
}
