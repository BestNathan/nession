//! Unit tests for the platform-independent halves of process discovery.

#[cfg(unix)]
use std::path::Path;
#[cfg(unix)]
use std::time::Instant;

use super::*;
use nession_tmux::PaneSummary;

fn row(
    session_id: &str,
    session_name: &str,
    window_id: &str,
    pane_id: &str,
    pane_pid: Option<u32>,
) -> PaneSummary {
    PaneSummary {
        session_id: session_id.to_string(),
        session_name: session_name.to_string(),
        window_id: window_id.to_string(),
        window_index: 1,
        window_name: "editor".to_string(),
        pane_id: pane_id.to_string(),
        pane_index: 0,
        pane_pid,
        pane_tty: Some("/dev/pts/1".to_string()),
        window_linked: true,
        window_active: false,
        pane_active: true,
        pane_current_command: Some("bash".to_string()),
    }
}

fn facts(ppid: u32) -> ProcessFacts {
    ProcessFacts {
        ppid: Some(ppid),
        pgid: Some(ppid),
        sid: Some(ppid),
        tty: Some(super::ProcessTty::Named("/dev/pts/1".to_string())),
        start_time_ms: Some(1_000),
        rss_bytes: Some(2 * 1024 * 1024),
        threads: Some(4),
    }
}

/// Project one synthetic process whose table facts carry `rss_bytes`.
///
/// Injecting the raw byte count isolates the conversion and state contract
/// from any live OS observation.
fn sampled_process_with_rss(rss_bytes: Option<u64>) -> DiscoveredProcess {
    let table: HashMap<u32, ProcessFacts> = [(
        42,
        ProcessFacts {
            rss_bytes,
            ..facts(1)
        },
    )]
    .into_iter()
    .collect();
    let details = HashMap::from([(42, ProcessDetails::default())]);
    let alive = |cpu_ns| Sample {
        cpu_ns: Some(cpu_ns),
        io_read_bytes: Some(0),
        io_write_bytes: Some(0),
        alive: true,
    };
    let first = HashMap::from([(42, alive(0))]);
    let second = HashMap::from([(42, alive(0))]);

    build_processes(&[42], Some(&table), &details, &first, &second, 61_000)
        .remove(&42)
        .expect("the synthetic process is in the snapshot")
}

#[test]
fn a_linked_window_is_one_pane_with_every_membership() {
    // tmux prints the same Pane once per linking Session. The snapshot must
    // keep both memberships and list the process once.
    let panes = group_panes(
        "alpha",
        vec![
            row("$0", "alpha", "@1", "%1", Some(42)),
            row("$1", "beta", "@1", "%1", Some(42)),
        ],
    )
    .unwrap();
    assert_eq!(panes.len(), 1);
    assert_eq!(panes[0].pane_id, "%1");
    assert_eq!(panes[0].session_ids, vec!["$0", "$1"]);
    assert_eq!(panes[0].session_names, vec!["alpha", "beta"]);
}

#[test]
fn a_pane_outside_the_requested_session_is_not_in_its_snapshot() {
    let panes = group_panes(
        "alpha",
        vec![
            row("$0", "alpha", "@0", "%0", Some(1)),
            row("$1", "beta", "@1", "%1", Some(2)),
        ],
    )
    .unwrap();
    assert_eq!(panes.len(), 1);
    assert_eq!(panes[0].pane_id, "%0");
}

#[test]
fn an_unknown_session_is_an_error_not_an_empty_answer() {
    let error = group_panes("missing", vec![row("$1", "beta", "@1", "%1", Some(2))])
        .expect_err("no Pane belongs to the requested Session");
    assert!(error.to_string().contains("session not found"));
}

#[test]
fn descendants_include_the_root_and_respect_depth() {
    let table: HashMap<u32, ProcessFacts> = [
        (10, facts(1)),
        (11, facts(10)),
        (12, facts(11)),
        (13, facts(12)),
        (99, facts(1)),
    ]
    .into_iter()
    .collect();

    let (pids, truncated) = descendants(10, &table, 16, 32);
    assert_eq!(pids, vec![10, 11, 12, 13]);
    assert!(!truncated);

    let (shallow, truncated) = descendants(10, &table, 16, 1);
    assert_eq!(shallow, vec![10, 11]);
    assert!(truncated, "cutting a child edge is not a complete answer");

    let (capped, truncated) = descendants(10, &table, 2, 32);
    assert_eq!(capped.len(), 2);
    assert!(truncated);
}

#[test]
fn a_missing_pane_root_is_not_mistaken_for_an_empty_tree() {
    let table: HashMap<u32, ProcessFacts> = [(7, facts(1))].into_iter().collect();
    let panes = resolve_memberships(
        vec![PaneMembership {
            session_ids: vec!["$0".to_string()],
            session_names: vec!["s".to_string()],
            window_id: "@0".to_string(),
            window_index: 0,
            window_name: "w".to_string(),
            pane_id: "%0".to_string(),
            pane_index: 0,
            pane_pid: Some(42),
            pane_tty: None,
            method: ProcessDiscoveryMethod::Unavailable,
            coverage: ProcessCoverage::Unavailable,
            reason_codes: Vec::new(),
            pids: Vec::new(),
            truncated: false,
        }],
        Some(&table),
        #[cfg(target_os = "linux")]
        linux::dedicated_cgroup,
    );
    assert_eq!(panes[0].coverage, ProcessCoverage::Unavailable);
    assert!(panes[0]
        .reason_codes
        .contains(&"pane_process_missing".to_string()));
}

#[cfg(target_os = "linux")]
#[test]
fn snapshot_serializes_cgroup_coverage_and_fallback_from_nested_fixtures() {
    use std::fs;

    const PANE: u32 = u32::MAX - 3;
    const CHILD: u32 = PANE + 1;
    const REPARENTED: u32 = PANE + 2;
    let temp = tempfile::tempdir().unwrap();
    let scope = temp.path().join("tmux-spawn-fixture.scope");
    fs::create_dir(&scope).unwrap();
    fs::write(scope.join("cgroup.procs"), format!("{PANE}\n{CHILD}\n")).unwrap();
    let mut leaf = scope.clone();
    for _ in 0..MAX_DEPTH {
        leaf.push("nested");
        fs::create_dir(&leaf).unwrap();
        fs::write(leaf.join("cgroup.procs"), "").unwrap();
    }

    let table = HashMap::from([
        (PANE, facts(1)),
        (CHILD, facts(PANE)),
        (REPARENTED, facts(1)),
    ]);
    let snapshot = || {
        let panes = group_panes("s", vec![row("$0", "s", "@0", "%0", Some(PANE))]).unwrap();
        let panes = resolve_memberships(panes, Some(&table), |_| {
            Ok(linux::CgroupScope {
                path: "/tmux-spawn-fixture.scope".to_string(),
                dir: scope.clone(),
            })
        });
        let processes = build_processes(
            &panes[0].pids,
            Some(&table),
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
            61_000,
        );
        serde_json::to_value(project_snapshot("s", panes, false, 61_000, &processes)).unwrap()
    };

    let leaf_procs = leaf.join("cgroup.procs");
    fs::write(&leaf_procs, format!("{REPARENTED}\n")).unwrap();
    let complete = snapshot();
    let pane = &complete["panes"][0];
    assert_eq!(pane["method"], "cgroup");
    assert_eq!(pane["coverage"], "complete");
    assert_eq!(pane["processes"][2]["pid"], REPARENTED);
    assert_eq!(complete["truncated"], false);

    fs::write(&leaf_procs, "").unwrap();
    let below_limit = leaf.join("below-limit");
    fs::create_dir(&below_limit).unwrap();
    fs::write(below_limit.join("cgroup.procs"), format!("{REPARENTED}\n")).unwrap();
    let truncated = snapshot();
    let pane = &truncated["panes"][0];
    assert_eq!(pane["method"], "cgroup");
    assert_eq!(pane["coverage"], "partial");
    assert_eq!(
        pane["reason_codes"],
        serde_json::json!(["process_limit_reached"])
    );
    assert_eq!(pane["processes"].as_array().unwrap().len(), 2);
    assert_eq!(truncated["truncated"], true);

    fs::remove_file(leaf_procs).unwrap();
    let fallback = snapshot();
    let pane = &fallback["panes"][0];
    assert_eq!(pane["method"], "process_tree");
    assert_eq!(pane["coverage"], "partial");
    assert_eq!(pane["reason_codes"][0], "cgroup_unreadable");
    assert_eq!(pane["processes"].as_array().unwrap().len(), 2);
    assert_eq!(pane["processes"][1]["pid"], CHILD);
}

#[test]
fn the_process_budget_marks_the_pane_that_was_cut() {
    let mut panes = vec![
        PaneMembership {
            session_ids: vec![],
            session_names: vec![],
            window_id: "@0".to_string(),
            window_index: 0,
            window_name: "w".to_string(),
            pane_id: "%0".to_string(),
            pane_index: 0,
            pane_pid: Some(1),
            pane_tty: None,
            method: ProcessDiscoveryMethod::ProcessTree,
            coverage: ProcessCoverage::Partial,
            reason_codes: vec![],
            pids: vec![1; MAX_PROCESSES],
            truncated: false,
        },
        PaneMembership {
            session_ids: vec![],
            session_names: vec![],
            window_id: "@1".to_string(),
            window_index: 1,
            window_name: "w".to_string(),
            pane_id: "%1".to_string(),
            pane_index: 1,
            pane_pid: Some(2),
            pane_tty: None,
            method: ProcessDiscoveryMethod::ProcessTree,
            coverage: ProcessCoverage::Partial,
            reason_codes: vec![],
            pids: vec![2],
            truncated: false,
        },
    ];
    apply_process_budget(&mut panes);
    assert_eq!(panes[0].pids.len(), MAX_PROCESSES);
    assert!(panes[1].pids.is_empty());
    assert!(panes[1].truncated);
    assert!(panes[1]
        .reason_codes
        .contains(&"process_limit_reached".to_string()));
}

#[test]
fn sampled_metrics_keep_their_units_and_missing_ones_keep_their_reason() {
    let table: HashMap<u32, ProcessFacts> = [(42, facts(1))].into_iter().collect();
    let mut details = HashMap::new();
    details.insert(
        42,
        ProcessDetails {
            executable: Some("/usr/bin/tool".to_string()),
            argv: Some(vec![
                "tool".to_string(),
                "--token".to_string(),
                "secret".to_string(),
            ]),
            io_denied: false,
        },
    );
    let first = HashMap::from([(
        42,
        Sample {
            cpu_ns: Some(0),
            io_read_bytes: Some(0),
            io_write_bytes: Some(0),
            alive: true,
        },
    )]);
    let second = HashMap::from([(
        42,
        Sample {
            // 300 ms of CPU over a 150 ms wall-clock window is 200% of one
            // logical CPU, and that is a valid answer.
            cpu_ns: Some(300_000_000),
            io_read_bytes: Some(153_600),
            io_write_bytes: Some(0),
            alive: true,
        },
    )]);

    let processes = build_processes(&[42], Some(&table), &details, &first, &second, 61_000);
    let process = &processes[&42];

    assert_eq!(process.command, "tool --token [REDACTED]");
    assert!(process.redacted);
    assert_eq!(process.command_state, ProcessMetricState::Sampled);
    assert_eq!(process.cpu_percent.state, ProcessMetricState::Sampled);
    assert!((process.cpu_percent.value.unwrap() - 200.0).abs() < 0.001);
    assert!((process.rss_mib.value.unwrap() - 2.0).abs() < 0.001);
    assert_eq!(process.threads.value, Some(4.0));
    assert_eq!(process.elapsed_ms.value, Some(60_000.0));
    // 153600 bytes over 0.15 s = 1000 KiB/s.
    assert!((process.io_read_kib_per_s.value.unwrap() - 1000.0).abs() < 0.001);
    assert_eq!(process.io_write_kib_per_s.value, Some(0.0));
}

/// #4797: zero resident bytes is an honest sample, not a missing one.
///
/// A forked Darwin child reports `pti_resident_size == 0` until its new image
/// is accounted, while `KERN_PROCARGS2` may already expose the new argv. The
/// wire contract says "sampled zero", never "we could not read it".
#[test]
fn a_zero_resident_size_is_a_sampled_value_not_unavailable() {
    let process = sampled_process_with_rss(Some(0));
    assert_eq!(process.rss_mib.state, ProcessMetricState::Sampled);
    assert_eq!(process.rss_mib.value, Some(0.0));
    assert_eq!(process.rss_mib.reason, None);
}

/// #4797: an unreadable resident size stays explicitly unavailable.
#[test]
fn an_unreadable_resident_size_is_unavailable_with_its_reason() {
    let process = sampled_process_with_rss(None);
    assert_eq!(process.rss_mib.state, ProcessMetricState::Unsupported);
    assert_eq!(process.rss_mib.value, None);
    assert_eq!(process.rss_mib.reason.as_deref(), Some("no_rss_available"));
}

/// #4797: raw resident bytes convert to binary MiB, including fractions.
#[test]
fn resident_size_converts_raw_bytes_to_binary_mib() {
    // 3.5 MiB exactly; a decimal-MB conversion or truncation would not say 3.5.
    let process = sampled_process_with_rss(Some(3_670_016));
    assert_eq!(process.rss_mib.state, ProcessMetricState::Sampled);
    assert_eq!(process.rss_mib.value, Some(3.5));
}

/// #3018 SC-02: the value after a recognized sensitive flag is redacted even
/// when it begins with `-`, and the serialized snapshot carries only the
/// sanitized command.
#[test]
fn a_leading_hyphen_secret_does_not_reach_the_serialized_snapshot() {
    let table: HashMap<u32, ProcessFacts> = [(42, facts(1))].into_iter().collect();
    let details = HashMap::from([(
        42,
        ProcessDetails {
            executable: Some("/usr/bin/tool".to_string()),
            argv: Some(vec![
                "tool".to_string(),
                "--token".to_string(),
                "-secret123".to_string(),
            ]),
            io_denied: false,
        },
    )]);
    let first = HashMap::from([(
        42,
        Sample {
            cpu_ns: Some(0),
            io_read_bytes: Some(0),
            io_write_bytes: Some(0),
            alive: true,
        },
    )]);
    let second = HashMap::from([(
        42,
        Sample {
            cpu_ns: Some(0),
            io_read_bytes: Some(0),
            io_write_bytes: Some(0),
            alive: true,
        },
    )]);

    let processes = build_processes(&[42], Some(&table), &details, &first, &second, 61_000);
    let process = &processes[&42];
    assert_eq!(process.command, "tool --token [REDACTED]");
    assert!(process.redacted);

    let serialized = serde_json::to_string(&processes).expect("snapshot serializes");
    assert!(!serialized.contains("-secret123"), "{serialized}");
    assert!(!serialized.contains("secret123"), "{serialized}");
}

#[test]
fn an_unreadable_command_is_not_an_empty_command() {
    let table: HashMap<u32, ProcessFacts> = [(42, facts(1))].into_iter().collect();
    let first = HashMap::from([(
        42,
        Sample {
            cpu_ns: Some(0),
            io_read_bytes: None,
            io_write_bytes: None,
            alive: true,
        },
    )]);
    let second = HashMap::from([(
        42,
        Sample {
            cpu_ns: Some(0),
            io_read_bytes: None,
            io_write_bytes: None,
            alive: true,
        },
    )]);
    let details = HashMap::from([(
        42,
        ProcessDetails {
            executable: Some("/usr/bin/tool".to_string()),
            argv: None,
            io_denied: true,
        },
    )]);

    let processes = build_processes(&[42], Some(&table), &details, &first, &second, 61_000);
    let process = &processes[&42];
    assert_eq!(process.command, "");
    assert_eq!(process.command_state, ProcessMetricState::Denied);
    assert_eq!(
        process.command_reason.as_deref(),
        Some("command_unreadable")
    );
    assert_eq!(process.io_read_kib_per_s.state, ProcessMetricState::Denied);
    assert_eq!(
        process.io_read_kib_per_s.reason.as_deref(),
        Some("io_permission_denied")
    );
}

#[test]
fn a_fallback_pane_carries_sid_tty_evidence() {
    // A Pane with no dedicated cgroup (a PID outside /proc, or any macOS Pane)
    // falls back to the process tree and states the lower-confidence evidence
    // it used. The PID is synthetic and outside any real process table.
    let root_pid = u32::MAX - 1;
    let table: HashMap<u32, ProcessFacts> = [(root_pid, facts(1))].into_iter().collect();
    let panes = resolve_memberships(
        vec![PaneMembership {
            session_ids: vec!["$0".to_string()],
            session_names: vec!["s".to_string()],
            window_id: "@0".to_string(),
            window_index: 0,
            window_name: "w".to_string(),
            pane_id: "%0".to_string(),
            pane_index: 0,
            pane_pid: Some(root_pid),
            pane_tty: Some("/dev/pts/1".to_string()),
            method: ProcessDiscoveryMethod::Unavailable,
            coverage: ProcessCoverage::Unavailable,
            reason_codes: Vec::new(),
            pids: Vec::new(),
            truncated: false,
        }],
        Some(&table),
        #[cfg(target_os = "linux")]
        linux::dedicated_cgroup,
    );
    assert_eq!(panes[0].method, ProcessDiscoveryMethod::ProcessTree);
    assert_eq!(panes[0].coverage, ProcessCoverage::Partial);
    assert!(panes[0]
        .reason_codes
        .iter()
        .any(|code| code == "sid_tty_association"));
    assert_eq!(panes[0].pids, vec![root_pid]);
}

#[test]
fn a_process_that_exited_during_the_window_is_stale_not_zero() {
    let table: HashMap<u32, ProcessFacts> = [(42, facts(1))].into_iter().collect();
    let first = HashMap::from([(
        42,
        Sample {
            cpu_ns: Some(10),
            io_read_bytes: Some(10),
            io_write_bytes: Some(10),
            alive: true,
        },
    )]);
    let second = HashMap::from([(
        42,
        Sample {
            cpu_ns: None,
            io_read_bytes: None,
            io_write_bytes: None,
            alive: false,
        },
    )]);
    let details = HashMap::from([(42, ProcessDetails::default())]);

    let processes = build_processes(&[42], Some(&table), &details, &first, &second, 61_000);
    let process = &processes[&42];
    assert_eq!(process.cpu_percent.state, ProcessMetricState::Stale);
    assert_eq!(process.cpu_percent.value, None);
}

/// Resident allocation the readiness child touches and wires before publishing
/// its marker. Every page is written, so the allocation is real resident memory;
/// wiring it keeps it resident for the whole observation window.
#[cfg(unix)]
const RESIDENT_PROBE_BYTES: usize = 16 * 1024 * 1024;
/// Page stride for touching the allocation. Apple silicon uses 16 KiB pages;
/// touching every 4 KiB still faults in every page.
#[cfg(unix)]
const RESIDENT_PROBE_PAGE_BYTES: usize = 4096;
/// Bound on the readiness-marker wait; the child only touches memory first.
#[cfg(unix)]
const RESIDENT_PROBE_DEADLINE: Duration = Duration::from_secs(30);

/// Test-owned isolated tmux Session and the readiness child it launched.
///
/// Cleanup is RAII: a failed assertion still kills the Session and signals the
/// exact child this test observed (PID plus sampled start time), never a
/// recycled PID.
#[cfg(unix)]
struct IsolatedTmuxSession<'a> {
    runtime: &'a tokio::runtime::Runtime,
    ops: &'a nession_tmux::TmuxOps,
    name: String,
    child: Option<(u32, i64)>,
}

#[cfg(unix)]
impl<'a> IsolatedTmuxSession<'a> {
    fn new(
        runtime: &'a tokio::runtime::Runtime,
        ops: &'a nession_tmux::TmuxOps,
        name: String,
    ) -> Self {
        Self {
            runtime,
            ops,
            name,
            child: None,
        }
    }

    /// Remember the child identity from an OS observation so Drop can prove it
    /// is still the same process before signalling it.
    fn track_child(&mut self, pid: u32, start_time_ms: i64) {
        self.child = Some((pid, start_time_ms));
    }
}

#[cfg(unix)]
impl Drop for IsolatedTmuxSession<'_> {
    fn drop(&mut self) {
        let _ = self.runtime.block_on(self.ops.kill_session(&self.name));
        let Some((pid, start_time_ms)) = self.child else {
            return;
        };
        let still_the_same_process = platform_table().is_some_and(|table| {
            table
                .get(&pid)
                .is_some_and(|facts| facts.start_time_ms == Some(start_time_ms))
        });
        if still_the_same_process {
            // SAFETY: kill has no pointer arguments, and the identity check
            // above guarantees a recycled PID is never signalled.
            let _ = unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
        }
    }
}

/// POSIX single-quote `value` for the Pane shell's command line.
#[cfg(unix)]
fn shell_quote(value: &Path) -> String {
    format!("'{}'", value.to_string_lossy().replace('\'', "'\\''"))
}

/// Block until the readiness child publishes its PID.
///
/// The marker appears only after the child touched its allocation, so this is
/// a readiness barrier, not a fixed delay; the bound covers process startup.
#[cfg(unix)]
fn wait_for_ready_pid(marker: &Path) -> u32 {
    let deadline = Instant::now() + RESIDENT_PROBE_DEADLINE;
    loop {
        if let Ok(text) = std::fs::read_to_string(marker) {
            if let Ok(pid) = text.trim().parse::<u32>() {
                return pid;
            }
        }
        assert!(
            Instant::now() < deadline,
            "the readiness child did not publish {} within {:?}",
            marker.display(),
            RESIDENT_PROBE_DEADLINE
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A real isolated tmux server, through the SDK, on this platform.
///
/// The Pane root is a shell; a readiness child touches and wires a controlled
/// resident allocation, publishes its PID through a marker file and stays
/// alive. The snapshot must report that same PID/start identity as a member
/// with the commanded argv and at least the allocation that an independent OS
/// observation also sees.
///
/// The marker, not command visibility, is the readiness barrier: on Darwin a
/// forked child can report `pti_resident_size == 0` while its new argv is
/// already visible, so waiting for the command alone can sample the transient
/// zero (#4797).
#[cfg(unix)]
#[test]
fn a_real_isolated_session_reports_its_pane_and_descendants() {
    use nession_tmux::{NewSession, TmuxCommand, TmuxOps};

    let dir = tempfile::tempdir().expect("tempdir");
    let socket = dir.path().join("tmux.sock");
    let ops = TmuxOps::new(TmuxCommand::new("tmux", socket));
    let name = format!("process-discovery-{}", std::process::id());
    let ready = dir.path().join("resident-ready");

    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    runtime.block_on(async {
        ops.new_session(&NewSession {
            name: name.clone(),
            working_dir: dir.path().to_string_lossy().into_owned(),
            width: 80,
            height: 24,
            env: Vec::new(),
            command: Vec::new(),
        })
        .await
        .expect("create a real isolated session");
    });
    let mut session = IsolatedTmuxSession::new(&runtime, &ops, name.clone());

    // Launch the readiness child inside the Pane. Re-executing this test binary
    // keeps the allocation and readiness protocol under this test's control.
    let exe = std::env::current_exe().expect("current test executable");
    let command = format!(
        "NESION_RESIDENT_PROBE_READY={} {} --exact session::process_discovery::tests::resident_allocation_probe_child &",
        shell_quote(&ready),
        shell_quote(&exe)
    );
    runtime.block_on(async {
        ops.send_keys(&name, &command)
            .await
            .expect("type the readiness child");
        ops.send_keys(&name, "Enter")
            .await
            .expect("submit the readiness child");
    });

    let pid = wait_for_ready_pid(&ready);
    let table = platform_table().expect("this platform reads a process table");
    let observed = table
        .get(&pid)
        .unwrap_or_else(|| panic!("the readiness child {pid} must be in the process table"));
    let start_time_ms = observed
        .start_time_ms
        .expect("a sampled process has a start time");
    session.track_child(pid, start_time_ms);
    let observed_bytes = observed.rss_bytes.unwrap_or_else(|| {
        panic!(
            "the OS must sample the readiness child's resident size (pid {pid}, start {start_time_ms})"
        )
    });
    assert!(
        observed_bytes >= RESIDENT_PROBE_BYTES as u64,
        "the readiness child touched {RESIDENT_PROBE_BYTES} bytes, so the independent process-table read must observe at least that resident: {observed_bytes}"
    );

    // A second OS interface must sample the same living identity. The wired
    // allocation is resident for both, so both must observe at least it. Their
    // totals may differ: only the wired pages are guaranteed not to be
    // reclaimed, and the two interfaces account for the rest independently.
    #[cfg(target_os = "macos")]
    {
        let independent = super::macos::resident_bytes(pid)
            .expect("proc_pid_rusage V4 samples the same-user readiness child");
        assert!(
            independent >= RESIDENT_PROBE_BYTES as u64,
            "RUSAGE_INFO_V4 must observe the wired allocation too: {independent}"
        );
    }

    let panes = runtime
        .block_on(ops.list_panes())
        .expect("list panes on the real server");
    let result = discover_panes(
        &name,
        panes
            .into_iter()
            .filter(|pane| pane.session_name == name)
            .collect(),
    )
    .expect("the session exists");

    assert_eq!(result.session_name, name);
    assert_eq!(result.panes.len(), 1);
    let pane = &result.panes[0];
    // The method is an environment fact, not a test fixture: a tmux built and
    // running with systemd scopes gives a verified dedicated cgroup, while a
    // plain or containerised tmux falls back to the process tree. Both must
    // report the same Pane and descendants; only the coverage claim differs.
    match pane.method {
        ProcessDiscoveryMethod::Cgroup => {
            assert!(matches!(
                pane.coverage,
                ProcessCoverage::Complete | ProcessCoverage::Partial
            ));
        }
        ProcessDiscoveryMethod::ProcessTree => {
            assert_eq!(pane.coverage, ProcessCoverage::Partial);
            assert!(pane.reason_codes.iter().any(|code| {
                code == "platform_without_dedicated_cgroup" || code == "no_dedicated_cgroup"
            }));
            assert!(pane
                .reason_codes
                .iter()
                .any(|code| code == "sid_tty_association"));
        }
        ProcessDiscoveryMethod::Unavailable => {
            panic!(
                "a live Session's Pane must not be unavailable: {:?}",
                pane.reason_codes
            );
        }
    }
    assert!(pane.pane_pid.is_some());

    let root = result
        .panes
        .iter()
        .flat_map(|pane| pane.processes.iter())
        .find(|process| process.pid == pane.pane_pid.unwrap())
        .expect("the Pane root is in its own membership");
    let child = result
        .panes
        .iter()
        .flat_map(|pane| pane.processes.iter())
        .find(|process| process.pid == pid)
        .unwrap_or_else(|| {
            panic!(
                "the readiness child {pid} (start {start_time_ms}) is a member of the Pane snapshot: {:?}",
                result.panes
            )
        });
    assert_eq!(child.parent_pid, Some(root.pid));
    assert_eq!(
        child.start_time_ms,
        Some(start_time_ms),
        "the snapshot must report the same living process identity"
    );
    assert!(
        child.command.contains("--exact"),
        "the readiness child's command is sampled: {:?}",
        child.command
    );
    assert_eq!(child.command_state, ProcessMetricState::Sampled);
    assert!(!child.redacted);
    assert_eq!(child.rss_mib.state, ProcessMetricState::Sampled);
    assert_eq!(child.rss_mib.reason, None);
    let rss_mib = child.rss_mib.value.expect("a sampled rss has a value");
    let discovered_bytes = rss_mib * 1024.0 * 1024.0;
    assert!(
        discovered_bytes >= RESIDENT_PROBE_BYTES as f64,
        "the snapshot must report at least the wired allocation: discovered {rss_mib} MiB ({discovered_bytes} B) for pid {pid} (start {start_time_ms}), independent table read {observed_bytes} B"
    );
    assert!(
        rss_mib > 0.0,
        "a process holding a wired {RESIDENT_PROBE_BYTES} byte allocation reports positive RSS (pid {pid})"
    );
    assert_eq!(child.elapsed_ms.state, ProcessMetricState::Sampled);
    assert_eq!(child.cpu_percent.state, ProcessMetricState::Sampled);
}

/// Readiness child for [`a_real_isolated_session_reports_its_pane_and_descendants`].
///
/// In a normal suite run `NESION_RESIDENT_PROBE_READY` is absent and this
/// returns immediately. Launched inside the real Pane, it touches a controlled
/// allocation (wiring it on Darwin), publishes its PID, and stays alive for
/// the parent's snapshot.
#[cfg(unix)]
#[test]
fn resident_allocation_probe_child() {
    let Some(marker) = std::env::var_os("NESION_RESIDENT_PROBE_READY") else {
        return;
    };
    // Write every page so the allocation is resident, not a lazily mapped
    // zero range whose pages the kernel could still account as absent.
    let mut touched = vec![0u8; RESIDENT_PROBE_BYTES];
    for page in touched.chunks_mut(RESIDENT_PROBE_PAGE_BYTES) {
        page[0] = 0xA5;
    }
    // On Darwin the kernel may compress or reclaim resident anonymous pages
    // under memory pressure between the parent's independent observations and
    // its snapshot, so an unwired allocation makes the cross-interface checks
    // observe a moving target. Wired pages stay resident for the observation
    // window. Linux does not compress anonymous pages under the CI workload,
    // and its default memlock limit is not ours to assume.
    #[cfg(target_os = "macos")]
    {
        // SAFETY: the pointer and length describe the live allocation for the
        // duration of the call.
        let wired = unsafe { libc::mlock(touched.as_ptr().cast(), touched.len()) };
        assert_eq!(
            wired,
            0,
            "wire the probe allocation: {}",
            std::io::Error::last_os_error()
        );
    }
    std::hint::black_box(&touched);
    // Publish atomically: the parent waits for the final path, so it never
    // reads a partially written PID.
    let staging = std::path::PathBuf::from(&marker).with_extension("staging");
    std::fs::write(&staging, std::process::id().to_string()).expect("stage the readiness marker");
    std::fs::rename(&staging, &marker).expect("publish the readiness marker");
    std::thread::sleep(RESIDENT_PROBE_DEADLINE);
    std::hint::black_box(&touched);
}

/// #3018 SC-02: a real isolated tmux Session whose child carries a
/// leading-hyphen secret value produces a snapshot that never serializes the
/// raw value. The Pane root and the ordinary discovery tree remain present.
#[cfg(unix)]
#[test]
fn a_real_isolated_session_redacts_a_leading_hyphen_secret_in_its_snapshot() {
    use nession_tmux::{NewSession, TmuxCommand, TmuxOps};

    let dir = tempfile::tempdir().expect("tempdir");
    let socket = dir.path().join("tmux.sock");
    let ops = TmuxOps::new(TmuxCommand::new("tmux", socket));
    let name = format!("process-discovery-secret-{}", std::process::id());
    let secret = format!("-e2e-3018-secret-{}", std::process::id());

    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    runtime.block_on(async {
        ops.new_session(&NewSession {
            name: name.clone(),
            working_dir: dir.path().to_string_lossy().into_owned(),
            width: 80,
            height: 24,
            env: Vec::new(),
            command: Vec::new(),
        })
        .await
        .expect("create a real isolated session");
    });
    let _session = IsolatedTmuxSession::new(&runtime, &ops, name.clone());
    runtime.block_on(async {
        ops.send_keys(&name, &format!("sh -c 'sleep 30; :' --token {secret} &"))
            .await
            .expect("type the secret-bearing child");
        ops.send_keys(&name, "Enter")
            .await
            .expect("submit the command");
    });

    let mut snapshot = None;
    for _ in 0..50 {
        let panes = runtime
            .block_on(ops.list_panes())
            .expect("list panes on the real server");
        let candidate = discover_panes(
            &name,
            panes
                .into_iter()
                .filter(|pane| pane.session_name == name)
                .collect(),
        )
        .expect("the session exists");
        let saw_secret_flag = candidate.panes.iter().any(|pane| {
            pane.processes
                .iter()
                .any(|process| process.command.contains("--token"))
        });
        if saw_secret_flag {
            snapshot = Some(candidate);
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }

    let result = snapshot.expect("the secret-bearing child is discovered");

    let serialized = serde_json::to_string(&result).expect("snapshot serializes");
    assert!(
        !serialized.contains(&secret),
        "the raw leading-hyphen secret reached the serialized snapshot: {serialized}"
    );
    let process = result
        .panes
        .iter()
        .flat_map(|pane| pane.processes.iter())
        .find(|process| process.command.contains("--token"))
        .expect("the secret-bearing process is in the snapshot");
    assert!(
        process.command.contains("--token [REDACTED]"),
        "{}",
        process.command
    );
    assert!(process.redacted);
    assert!(!result.panes.is_empty(), "ordinary discovery stays usable");
    assert!(result.panes.iter().any(|pane| !pane.processes.is_empty()));
}

#[test]
fn collapse_pane_descendants_deduplicates_chains_preserves_siblings_and_guards_cycles() {
    let mut map = HashMap::new();
    // Shell (10) -> agy parent (20) -> direct helper (21)
    //                              -> subshell (22) -> indirect helper (23)
    // Shell (10) -> sibling agy (30)
    // Cycle: 40 -> 41 -> 40
    map.insert(10, facts(1));
    map.insert(20, facts(10));
    map.insert(21, facts(20));
    map.insert(22, facts(20));
    map.insert(23, facts(22));
    map.insert(30, facts(10));
    map.insert(40, facts(41));
    map.insert(41, facts(40));
    let table = ProcessTable(map);

    let entry = |pid: u32, ppid: Option<u32>, start: (u64, u64)| PaneExecutable {
        pid,
        ppid,
        start,
        path: std::path::PathBuf::from("/usr/local/bin/agy"),
    };

    // Direct + indirect descendants collapse to root 20; sibling 30 survives.
    let collapsed = table.collapse_pane_descendants(vec![
        entry(23, Some(22), (3, 0)),
        entry(30, Some(10), (2, 0)),
        entry(21, Some(20), (4, 0)),
        entry(20, Some(10), (1, 0)),
    ]);
    let pids: Vec<u32> = collapsed.into_iter().map(|e| e.pid).collect();
    assert_eq!(pids, vec![20, 30]);

    // Unrelated siblings sharing the same non-matched shell stay Ambiguous (>1), sorted by (start, pid).
    let siblings = table.collapse_pane_descendants(vec![
        entry(30, Some(10), (2, 0)),
        entry(20, Some(10), (2, 0)),
    ]);
    let sibling_pids: Vec<u32> = siblings.into_iter().map(|e| e.pid).collect();
    assert_eq!(sibling_pids, vec![20, 30]);

    // Cyclic ppid chains terminate cleanly instead of looping infinitely.
    let cyclic = table.collapse_pane_descendants(vec![entry(40, Some(41), (5, 0))]);
    assert_eq!(cyclic.len(), 1);
    assert_eq!(cyclic[0].pid, 40);
}
