//! Unit tests for the platform-independent halves of process discovery.

#[cfg(unix)]
#[cfg(unix)]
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
        comm: None,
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

#[test]
fn self_update_resilient_executable_normalization_and_fallback() {
    use std::path::PathBuf;

    // Linux ` (deleted)` suffix stripped without touching normal paths.
    assert_eq!(
        normalize_executable_path(PathBuf::from("/home/dev/.local/bin/agy (deleted)")),
        PathBuf::from("/home/dev/.local/bin/agy")
    );
    assert_eq!(
        normalize_executable_path(PathBuf::from("/home/dev/.local/bin/agy")),
        PathBuf::from("/home/dev/.local/bin/agy")
    );
    assert_eq!(
        fallback_command_basename("/Users/admin/.local/bin/agy (deleted)"),
        Some("agy".to_string())
    );
    assert_eq!(fallback_command_basename("   "), None);

    let is_agy = |name: &str| name == "agy" || name == "agy.exe";
    let deleted = PaneExecutable {
        pid: 100,
        ppid: Some(10),
        start: (1, 0),
        path: normalize_executable_path(PathBuf::from("/home/dev/.local/bin/agy (deleted)")),
        comm: None,
    };
    assert!(deleted.matches_command(is_agy));
    assert_eq!(deleted.matched_command_name(is_agy), Some("agy"));

    // Simulated macOS atomic self-update where `proc_pidpath` returned a
    // temporary rename target or failed while `comm` still names `agy`.
    let replaced = PaneExecutable {
        pid: 101,
        ppid: Some(10),
        start: (2, 0),
        path: PathBuf::from("/Users/admin/.local/bin/.agy.old.12345"),
        comm: Some("agy".to_string()),
    };
    assert!(replaced.matches_command(is_agy));
    assert_eq!(replaced.matched_command_name(is_agy), Some("agy"));

    // Non-AGY executables stay strictly rejected.
    for other in ["agy-wrapper", "shaggy", "bash"] {
        let exec = PaneExecutable {
            pid: 102,
            ppid: Some(10),
            start: (3, 0),
            path: PathBuf::from(format!("/usr/local/bin/{other}")),
            comm: Some(other.to_string()),
        };
        assert!(!exec.matches_command(is_agy), "must reject {other}");
    }
}

#[cfg(unix)]
#[test]
fn unlinked_live_agy_binary_remains_discoverable() {
    let dir = tempfile::tempdir().expect("tempdir");
    let bin_path = dir.path().join("agy");
    std::fs::copy("/bin/sleep", &bin_path).expect("copy sleep to temp agy");
    let mut child = std::process::Command::new(&bin_path) // not-tmux: spawns a temp copy of /bin/sleep named agy
        .arg("30")
        .spawn()
        .expect("spawn temp agy");
    let pid = child.id();

    // Remove the on-disk binary while the child is still running (simulating
    // an in-place self-update replacing ~/.local/bin/agy).
    std::fs::remove_file(&bin_path).expect("unlink running binary");

    #[cfg(target_os = "linux")]
    let resolved = linux::executable_path(pid)
        .map(normalize_executable_path)
        .or_else(|| {
            linux::process_comm(pid)
                .and_then(|raw| fallback_command_basename(&raw))
                .map(std::path::PathBuf::from)
        });
    #[cfg(target_os = "macos")]
    let resolved = macos::executable_path(pid)
        .map(std::path::PathBuf::from)
        .map(normalize_executable_path)
        .or_else(|| macos::process_command_fallback(pid).map(std::path::PathBuf::from));
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let resolved: Option<std::path::PathBuf> = None;

    let _ = child.kill();
    let _ = child.wait();

    let resolved_name = resolved
        .as_deref()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str());
    assert_eq!(resolved_name, Some("agy"), "resolved path: {resolved:?}");
}
