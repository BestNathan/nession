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
            .output_blocking(&["new-session", "-d", "-s", name, "sleep 300"])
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
        .output_blocking(&["new-session", "-d", "-s", "discovery-stable", "sleep 300"])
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

fn admitted_policy(
    primary: Option<PathBuf>,
    extra: Vec<PathBuf>,
    allow: Vec<PathBuf>,
    namespace: PathBuf,
) -> DiscoveryPolicy {
    let mut policy =
        DiscoveryPolicy::explicit(primary, extra, TmuxDiscoveryAdmission::Allowlist, allow);
    policy.bounds = nession_tmux::discover::DiscoveryBounds {
        max_candidates: 16,
        max_concurrent_probes: 2,
        probe_timeout: Duration::from_secs(2),
        scan_budget: Duration::from_secs(10),
    };
    policy.with_fixture_namespace(namespace)
}

fn tmux_output(socket: &PathBuf, args: &[&str]) -> String {
    let output = TmuxCommand::new("tmux", socket)
        .output_blocking(args)
        .expect("tmux query");
    assert!(
        output.status.success(),
        "tmux {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn admitted_external_sessions_get_stable_name_free_ids_and_a_guarded_kill() {
    use nession_agent::tmux::external;
    use nession_protocol::contracts::session::v1::{decode_session_id, DecodedSessionId};

    let namespace_dir = tempfile::tempdir().expect("namespace");
    let primary = FixtureServer::start_in(
        tempfile::Builder::new()
            .prefix("primary-")
            .tempdir_in(namespace_dir.path())
            .expect("primary dir"),
        "shared-name",
    );
    let external = FixtureServer::start_in(
        tempfile::Builder::new()
            .prefix("external-")
            .tempdir_in(namespace_dir.path())
            .expect("external dir"),
        "shared-name",
    );
    // A keeper Session keeps the external server process alive across the
    // kill/recreate of the Session under test; tmux exits when its last
    // Session is killed, and that would be a new server instance.
    tmux_output(
        &external.socket,
        &["new-session", "-d", "-s", "keeper", "sleep 300"],
    );
    let namespace = namespace_dir.path().canonicalize().expect("canonical");
    let registry = TmuxServerRegistry::new(admitted_policy(
        Some(primary.socket.clone()),
        vec![external.socket.clone()],
        vec![external.socket.clone()],
        namespace,
    ))
    .expect("registry");
    let report = scan_until(&registry, Duration::from_secs(15), |records, report| {
        report.summary.coverage == Coverage::Complete
            && records.admitted_external_servers().len() == 1
    })
    .await;
    assert_eq!(report.summary.coverage, Coverage::Complete);

    let external_record = registry
        .admitted_external_servers()
        .into_iter()
        .find(|record| record.preferred_socket.ends_with("tmux.sock"))
        .expect("the allowlisted external server is admitted");
    let agent_id = "discovery-agent";
    let server_id = external_record.instance_id.as_str().to_string();
    let native_id = tmux_output(
        &external.socket,
        &[
            "display-message",
            "-p",
            "-t",
            "shared-name",
            "#{session_id}",
        ],
    );

    let sessions = external::list(&registry, agent_id, &server_id)
        .await
        .expect("admitted inventory");
    let first = sessions
        .iter()
        .find(|session| session.name == "shared-name")
        .expect("the shared-name Session");
    assert_eq!(first.name, "shared-name");
    assert_eq!(first.native_session_id, native_id);
    assert_eq!(first.server_instance_id, server_id);
    assert!(first.session_id.starts_with("s1_"));
    assert!(
        !first.session_id.contains("shared-name"),
        "the scoped id must not embed the display name"
    );
    let DecodedSessionId::Scoped(identity) =
        decode_session_id(&first.session_id).expect("scoped id decodes")
    else {
        panic!("expected a scoped id");
    };
    assert_eq!(identity.agent_id, agent_id);
    assert_eq!(identity.server_instance_id, server_id);
    assert_eq!(identity.native_session_id, native_id);
    assert_eq!(identity.session_instance_id, first.session_instance_id);

    // The primary server's equal-named Session is a different identity.
    let primary_id = format!("{agent_id}:shared-name");
    assert_ne!(primary_id, first.session_id);

    // A rename keeps native id and identity; only the display name moves.
    tmux_output(
        &external.socket,
        &["rename-session", "-t", &native_id, "renamed"],
    );
    let after_rename = external::list(&registry, agent_id, &server_id)
        .await
        .expect("inventory after rename");
    let renamed = after_rename
        .iter()
        .find(|session| session.name == "renamed")
        .expect("the renamed Session");
    assert_eq!(renamed.session_id, first.session_id);
    assert_eq!(renamed.session_instance_id, first.session_instance_id);

    // A kill/recreate of the same native id is a new incarnation: the old
    // opaque id is refused, never rebound.
    tmux_output(&external.socket, &["kill-session", "-t", &native_id]);
    tmux_output(
        &external.socket,
        &["new-session", "-d", "-s", "shared-name", "sleep 300"],
    );
    let recreated = external::list(&registry, agent_id, &server_id)
        .await
        .expect("inventory after recreate");
    let recreated = recreated
        .iter()
        .find(|session| session.name == "shared-name")
        .expect("the recreated Session");
    assert_ne!(recreated.session_instance_id, first.session_instance_id);
    assert_ne!(recreated.session_id, first.session_id);
    assert!(
        external::resolve(&registry, agent_id, &first.session_id)
            .await
            .is_err(),
        "a stale scoped id must be refused"
    );

    // Resolve and kill only the recreated Session. The server process and the
    // primary server's equal-named Session survive.
    let target = external::resolve(&registry, agent_id, &recreated.session_id)
        .await
        .expect("current scoped id resolves");
    // tmux does not reuse the killed native id, and the incarnation is new.
    assert_eq!(target.native_session_id, recreated.native_session_id);
    assert_ne!(target.session_instance_id, first.session_instance_id);
    external::kill(&registry, agent_id, &recreated.session_id)
        .await
        .expect("guarded kill");
    let after_kill = external::list(&registry, agent_id, &server_id)
        .await
        .expect("the surviving keeper Session is a successful answer");
    assert!(after_kill
        .iter()
        .all(|session| session.name != "shared-name"));
    assert!(after_kill.iter().any(|session| session.name == "keeper"));
    assert!(nession_tmux::discover::process_state(external_record.pid)
        .process_identity()
        .is_some());
    assert_eq!(
        tmux_output(&primary.socket, &["list-sessions", "-F", "#{session_name}"]),
        "shared-name"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unenrolled_external_server_is_never_listable_or_resolvable() {
    use nession_agent::tmux::external;

    let namespace_dir = tempfile::tempdir().expect("namespace");
    let primary = FixtureServer::start_in(
        tempfile::Builder::new()
            .prefix("primary-")
            .tempdir_in(namespace_dir.path())
            .expect("primary dir"),
        "primary-session",
    );
    let external = FixtureServer::start_in(
        tempfile::Builder::new()
            .prefix("external-")
            .tempdir_in(namespace_dir.path())
            .expect("external dir"),
        "external-session",
    );
    let namespace = namespace_dir.path().canonicalize().expect("canonical");
    let registry = TmuxServerRegistry::new(policy(
        Some(primary.socket.clone()),
        vec![external.socket.clone()],
        namespace,
    ))
    .expect("registry");
    scan_until(&registry, Duration::from_secs(15), |records, _| {
        records
            .records()
            .iter()
            .any(|record| record.class == ServerClass::DiscoveredExternal)
            && records
                .records()
                .iter()
                .any(|record| record.state == ServerState::Available)
    })
    .await;

    let external_record = registry
        .records()
        .into_iter()
        .find(|record| record.class == ServerClass::DiscoveredExternal)
        .expect("the external server is observed");
    assert_eq!(external_record.state, ServerState::Verified);
    assert!(registry.admitted_external_servers().is_empty());
    let error = external::list(
        &registry,
        "discovery-agent",
        external_record.instance_id.as_str(),
    )
    .await
    .expect_err("an unenrolled server is not routable");
    assert!(error.to_string().contains("not admitted"), "{error}");
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bounded_external_inventory_respects_global_deadline_and_rotates_past_a_hung_server() {
    use nession_agent::tmux::external;

    struct ResumeGuard(u32);
    impl Drop for ResumeGuard {
        fn drop(&mut self) {
            // SAFETY: resuming a disposable child tmux server started by this test.
            unsafe {
                libc::kill(self.0 as i32, libc::SIGCONT);
            }
        }
    }

    let namespace_dir = tempfile::tempdir().expect("namespace");
    let primary = FixtureServer::start_in(
        tempfile::Builder::new()
            .prefix("primary-")
            .tempdir_in(namespace_dir.path())
            .expect("primary dir"),
        "primary-anchor",
    );
    let mut externals = Vec::new();
    for idx in 0..5 {
        externals.push(FixtureServer::start_in(
            tempfile::Builder::new()
                .prefix(&format!("ext-{idx}-"))
                .tempdir_in(namespace_dir.path())
                .expect("external dir"),
            &format!("ext-session-{idx}"),
        ));
    }
    let sockets: Vec<PathBuf> = externals.iter().map(|s| s.socket.clone()).collect();
    let namespace = namespace_dir.path().canonicalize().expect("canonical");
    let mut policy = admitted_policy(
        Some(primary.socket.clone()),
        sockets.clone(),
        sockets.clone(),
        namespace,
    );
    policy.bounds.probe_timeout = Duration::from_millis(250);
    policy.bounds.scan_budget = Duration::from_millis(4_000);
    policy.inventory_budget = Duration::from_millis(1_200);
    let registry = TmuxServerRegistry::new(policy).expect("registry");
    let snapshot_path = namespace_dir.path().join("tmux-servers.json");
    registry.set_snapshot_path(snapshot_path.clone());

    scan_until(&registry, Duration::from_secs(20), |records, _| {
        records.admitted_external_servers().len() == externals.len()
    })
    .await;
    assert_eq!(registry.admitted_external_servers().len(), externals.len());

    // Pause one admitted external server with SIGSTOP so queries hang until killed on drop.
    let hung_pid = externals[0].pid();
    let _resume = ResumeGuard(hung_pid);
    // SAFETY: pausing our own disposable fixture server PID.
    let rc = unsafe { libc::kill(hung_pid as i32, libc::SIGSTOP) };
    assert_eq!(rc, 0, "failed to pause fixture tmux server");

    let mut cursor = 0usize;
    let mut saw_healthy_ok = std::collections::HashSet::new();
    let mut saw_failure = false;
    let max_allowed = Duration::from_millis(2_500);
    for pass_idx in 0..externals.len() {
        let started = std::time::Instant::now();
        let pass = external::list_all_bounded(&registry, "discovery-agent", &mut cursor).await;
        let elapsed = started.elapsed();
        assert!(
            elapsed <= max_allowed,
            "pass {pass_idx} exceeded bounded ceiling: elapsed={elapsed:?} max={max_allowed:?}"
        );
        assert_eq!(pass.summary.budget_ms, 1_200);
        assert_eq!(pass.summary.admitted_count, externals.len());
        assert_eq!(
            pass.summary.enumerated_ok + pass.summary.failed + pass.summary.skipped,
            externals.len()
        );
        if pass.summary.failed > 0 {
            saw_failure = true;
        }
        for (id, res) in pass.results {
            if res.is_ok() {
                saw_healthy_ok.insert(id);
            }
        }
    }
    assert!(saw_failure, "hung server must be recorded as a failure");
    assert!(
        saw_healthy_ok.len() >= externals.len() - 1,
        "rotation across passes must enumerate all {} healthy servers, saw {}",
        externals.len() - 1,
        saw_healthy_ok.len()
    );

    let snapshot = registry.snapshot();
    let last_inventory = snapshot
        .last_inventory
        .expect("last_inventory recorded in snapshot");
    assert_eq!(last_inventory.budget_ms, 1_200);
    assert!(snapshot.metrics.inventory_passes >= externals.len() as u64);
    assert!(snapshot.metrics.inventory_server_failures >= 1);
    assert!(
        snapshot_path.exists(),
        "snapshot path must be written after inventory pass"
    );

    // Primary remains completely untouched and responsive.
    assert_eq!(
        tmux_output(&primary.socket, &["list-sessions", "-F", "#{session_name}"]),
        "primary-anchor"
    );
}
