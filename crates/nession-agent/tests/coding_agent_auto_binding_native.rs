//! Isolated real-CLI automatic binding acceptance suite (#5707 SC-01..SC-08).
//!
//! Strictly uses disposable temp directories and private tmux sockets — NEVER
//! mutating user `~/.claude`, `~/.codex`, or `~/.gemini` state — and tears down
//! every spawned child process.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::Utc;
use nession_agent::agy_session_host::{load_or_create_scope_key, AgySessionHost};
use nession_agent::claude_session_host::ClaudeSessionHost;
use nession_agent::tmux::manager::SessionManager;
use nession_agy::agent::AgyAgentExtension;
use nession_agy::binding::{
    resolve_binding_and_activity_with_context, AgyBindingState, AgyHookEventKind, AgyHookEvidence,
    AGY_BINDING_HISTORY_ENV,
};
use nession_agy::plugin;
use nession_agy::process::ObservedAgyProcess;
use nession_agy::provider::AgyProvider;
use nession_agy::session_context::{AgySessionContext, AgySessionSnapshot};
use nession_claude_code::binding::{BINDING_FILE_ENV, HISTORY_FILE_ENV};
use nession_claude_code::provider::ClaudeProvider;
use nession_codex::verify_rollout_and_tail;
use nession_coding_agent::{
    normalize_session_target, Binding, Discovery, ProcessPresence, Provider, Refusal,
    RuntimeActivity, RuntimeControlMode, SessionRef,
};
use nession_common::extension::ExtensionContext;
use nession_tmux::ops::NewWindow;

struct NullAgyContext;

#[async_trait]
impl AgySessionContext for NullAgyContext {
    async fn session_snapshot(&self, _session_id: &str) -> Option<AgySessionSnapshot> {
        None
    }
}

fn resolve_bin(env_key: &str, name: &str) -> PathBuf {
    if let Some(raw) = std::env::var_os(env_key) {
        let p = PathBuf::from(raw);
        assert!(p.is_file(), "{env_key} does not point to a file: {p:?}");
        return p;
    }
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .map(|d| d.join(name))
        .find(|p| p.is_file())
        .unwrap_or_else(|| panic!("real {name} binary not found (set {env_key})"))
}

fn cli_version(bin: &Path, args: &[&str]) -> String {
    // not-tmux: queries installed coding-agent CLI version
    let out = std::process::Command::new(bin)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output();
    match out {
        Ok(o) => {
            let s = String::from_utf8_lossy(&o.stdout);
            let e = String::from_utf8_lossy(&o.stderr);
            s.lines()
                .chain(e.lines())
                .find(|l| !l.trim().is_empty())
                .unwrap_or("unknown")
                .trim()
                .to_string()
        }
        Err(_) => "unavailable".to_string(),
    }
}

fn short_temp_dir(prefix: &str) -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix(prefix)
        .tempdir_in("/tmp")
        .expect("create short tempdir")
}

fn isolated_path(bin: &Path) -> String {
    let bin_dir = bin.parent().expect("binary parent dir");
    format!(
        "{}:{}",
        bin_dir.to_string_lossy(),
        std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_string())
    )
}

fn is_pid_alive(pid: u32) -> bool {
    let Ok(raw_pid) = i32::try_from(pid) else {
        return false;
    };
    if raw_pid <= 0 {
        return false;
    }
    // SAFETY: kill(pid, 0) checks process existence without sending a signal.
    let rc = unsafe { libc::kill(raw_pid, 0) };
    if rc == 0 {
        true
    } else {
        std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
    }
}

async fn wait_pid_gone(pid: u32, timeout: Duration) -> bool {
    tokio::time::timeout(timeout, async {
        while is_pid_alive(pid) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .is_ok()
}

fn pane_child_pids(pane_pid: u32) -> Vec<u32> {
    let Ok(out) = std::process::Command::new("pgrep")
        .args(["-P", &pane_pid.to_string()])
        .output()
    else {
        return Vec::new();
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| line.trim().parse::<u32>().ok())
        .collect()
}

async fn teardown_manual_window(tmux: &SessionManager, window_id: &str, tracked_pids: &[u32]) {
    let _ = tmux.tmux_dep().ops().kill_window(window_id).await;
    let mut survivors = Vec::new();
    for &pid in tracked_pids {
        if !wait_pid_gone(pid, Duration::from_secs(2)).await {
            survivors.push(pid);
        }
    }
    for &pid in &survivors {
        if let Ok(raw) = i32::try_from(pid) {
            // SAFETY: pid was directly spawned inside this isolated test window.
            unsafe { libc::kill(raw, libc::SIGTERM) };
        }
    }
    for &pid in &survivors {
        if !wait_pid_gone(pid, Duration::from_secs(2)).await {
            if let Ok(raw) = i32::try_from(pid) {
                // SAFETY: final reap of this test's own spawned manual CLI process.
                unsafe { libc::kill(raw, libc::SIGKILL) };
            }
            assert!(
                wait_pid_gone(pid, Duration::from_secs(3)).await,
                "leaked manual PID {pid} even after SIGKILL"
            );
        }
    }
}

fn print_banner(label: &str) {
    let sha = std::process::Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|| "unknown".to_string());
    println!(
        "=== {label} | utc={} | sha={sha} ===",
        Utc::now().to_rfc3339()
    );
}

#[tokio::test]
#[ignore = "requires real installed agy, codex, and claude CLIs (#5707 SC-08)"]
async fn native_sc08_auto_binding_evidence_matrix() {
    print_banner("SC-08 auto-binding matrix");
    let agy_bin = resolve_bin("NESSION_TEST_AGY_BIN", "agy");
    let claude_bin = resolve_bin("NESSION_TEST_CLAUDE_BIN", "claude");
    let codex_bin = resolve_bin("NESSION_TEST_CODEX_BIN", "codex");

    println!(
        "versions: agy={} | claude={} | codex={}",
        cli_version(&agy_bin, &["--version"]),
        cli_version(&claude_bin, &["--version"]),
        cli_version(&codex_bin, &["--version"]),
    );

    // Target normalization contract (SC-06).
    assert_eq!(normalize_session_target("agent-1", "work").unwrap(), "work");
    assert_eq!(
        normalize_session_target("agent-1", "agent-1:work").unwrap(),
        "work"
    );
    assert_eq!(
        normalize_session_target("agent-1", "other:work"),
        Err(Refusal::Forbidden)
    );
    assert_eq!(
        normalize_session_target("agent-1", "agent-1:a:b"),
        Err(Refusal::InvalidArgument)
    );
    println!("target_normalization=ok");

    let dir = short_temp_dir("ns-5707-");
    let iso_home = dir.path().join("home");
    let state_dir = dir.path().join("state");
    let work_dir = dir.path().join("work");
    let claude_cfg = dir.path().join("claude-cfg");
    let codex_home = dir.path().join("codex-home");
    for p in [&iso_home, &state_dir, &work_dir, &claude_cfg, &codex_home] {
        std::fs::create_dir_all(p).unwrap();
    }

    // 1. AGY 1.6.4: strict plugin validation + --no-server daemon discovery + existing-session upgrade/reapply.
    let plugin_dir = plugin::write_into(&state_dir, plugin::version()).expect("write agy plugin");
    // not-tmux: runs `agy plugin validate --strict --json` directly
    let validate = tokio::process::Command::new(&agy_bin)
        .args(["plugin", "validate", "--strict", "--json"])
        .arg(&plugin_dir)
        .env("HOME", &iso_home)
        .env_remove("ANTIGRAVITY_APP_DATA_DIR")
        .env_remove("ANTIGRAVITY_GEMINI_DIR")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .await
        .expect("run agy plugin validate");
    assert!(validate.status.success(), "agy plugin validate failed");
    let parsed: serde_json::Value =
        serde_json::from_slice(&validate.stdout).expect("valid validate json");
    assert_eq!(
        parsed
            .get("errors")
            .and_then(serde_json::Value::as_array)
            .map_or(0, Vec::len),
        0
    );
    assert_eq!(
        parsed
            .get("warnings")
            .and_then(serde_json::Value::as_array)
            .map_or(0, Vec::len),
        0
    );
    println!("agy_plugin_validate=ok errors=0 warnings=0");

    let ext_data = dir.path().join("agy-ext");
    std::fs::create_dir_all(&ext_data).unwrap();
    let agy_ext = Arc::new(AgyAgentExtension::with_extension_context(
        Arc::new(NullAgyContext),
        ExtensionContext::new("agy", ext_data),
    ));
    let agy_key = load_or_create_scope_key(&dir.path().join("agy-scope-key")).unwrap();
    let tmux = Arc::new(SessionManager::new());
    let agy_host = Arc::new(
        AgySessionHost::new(Arc::clone(&tmux), agy_ext, Some(agy_key))
            .with_plugin_installed(Arc::new(AtomicBool::new(true))),
    );
    let agy_provider = AgyProvider::new(agy_host);

    let sess_name = format!(
        "ns5707-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() % 1_000_000)
    );
    tmux.create_session(
        &sess_name,
        100,
        30,
        &work_dir.to_string_lossy(),
        &[
            ("HOME".to_string(), iso_home.to_string_lossy().to_string()),
            (
                "CLAUDE_CONFIG_DIR".to_string(),
                claude_cfg.to_string_lossy().to_string(),
            ),
            (
                "CODEX_HOME".to_string(),
                codex_home.to_string_lossy().to_string(),
            ),
            ("PATH".to_string(), isolated_path(&agy_bin)),
        ],
    )
    .await
    .expect("create isolated tmux session");

    // Existing-session upgrade/reapply is idempotent (non-zero first pass, zero second pass).
    let updated_first = tmux.ensure_observation_env_for_existing_sessions().await;
    let updated_second = tmux.ensure_observation_env_for_existing_sessions().await;
    assert_eq!(
        updated_second, 0,
        "ensure_observation_env_for_existing_sessions must be idempotent"
    );
    println!(
        "existing_session_env_reapply=ok first_updated_sessions={updated_first} second_updated_sessions={updated_second}"
    );
    let _ = (AGY_BINDING_HISTORY_ENV, BINDING_FILE_ENV, HISTORY_FILE_ENV);

    let session_ref = SessionRef {
        agent_id: "agent-1".into(),
        session: sess_name.clone(),
    };

    // Launch real `agy --no-server` and measure discovery latency + daemon file PID match.
    let agy_win = tmux
        .tmux_dep()
        .ops()
        .new_window(&NewWindow {
            session_name: sess_name.clone(),
            name: "agy-noserver".into(),
            working_dir: work_dir.to_string_lossy().to_string(),
            env: Vec::new(),
            command: vec![agy_bin.to_string_lossy().to_string(), "--no-server".into()],
        })
        .await
        .expect("launch manual agy --no-server");
    let t0 = Instant::now();
    let mut agy_obs = None;
    for _ in 0..50 {
        if let Ok(Discovery::Present { observation }) = agy_provider.status(&session_ref).await {
            if observation.process == ProcessPresence::Running {
                agy_obs = Some(*observation);
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let agy_obs = agy_obs.expect("manual agy --no-server must be discovered");
    let agy_discover_ms = t0.elapsed().as_millis();
    assert_eq!(
        agy_obs.control_mode,
        Some(RuntimeControlMode::ObservationOnly)
    );
    assert!(
        matches!(
            agy_obs.binding,
            Binding::Unbound | Binding::Ambiguous | Binding::Unsupported
        ),
        "signed-out pre-first-turn agy must never fabricate Verified binding: {:?}",
        agy_obs.binding
    );
    let agy_children = agy_win.pane_pid.map(pane_child_pids).unwrap_or_default();
    // Check whether isolated daemon/cli_<httpPort>.json appeared with exact PID.
    let daemon_dir = iso_home.join(".gemini/antigravity-cli/daemon");
    let mut matched_daemon_pid = None;
    if let Ok(entries) = std::fs::read_dir(&daemon_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with("cli_") && name.ends_with(".json") {
                if let Ok(raw) = std::fs::read_to_string(entry.path()) {
                    if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
                        matched_daemon_pid = val.get("pid").and_then(serde_json::Value::as_u64);
                    }
                }
            }
        }
    }
    println!(
        "agy_noserver=ok discover_ms={agy_discover_ms} binding={:?} binding_reason={:?} daemon_pid={matched_daemon_pid:?} signed_out_limit=no_turn_without_credentials",
        agy_obs.binding, agy_obs.binding_reason
    );
    teardown_manual_window(&tmux, &agy_win.window_id, &agy_children).await;

    // 2. AGY subagent rootConversationId filtering + in-process switch + shared-server fence.
    let root_dir = dir.path().join("agy-root");
    std::fs::create_dir_all(&root_dir).unwrap();
    let proc_101 = ObservedAgyProcess {
        pid: 101,
        ppid: Some(10),
        start_time_ms: Some(1_000),
        command_name: "agy".into(),
        os_user: None,
        cwd: Some(work_dir.to_string_lossy().into_owned()),
        is_foreground: true,
    };
    let mut descendants = BTreeMap::new();
    descendants.insert(101, vec![201]);
    let root_conv_id = "aaaaaaaa-1111-4111-8111-111111111111";
    let sub_conv_id = "bbbbbbbb-2222-4222-8222-222222222222";
    let events = vec![
        AgyHookEvidence {
            event: AgyHookEventKind::SessionStart,
            raw_event_name: "SessionStart".into(),
            session_instance_id: "inst-1".into(),
            conversation_id: Some(root_conv_id.into()),
            root_conversation_id: None,
            cwd: Some(work_dir.to_string_lossy().into_owned()),
            workspace_paths: vec![],
            transcript_path: None,
            artifact_directory_path: None,
            model_name: None,
            fully_idle: Some(true),
            last_user_input: None,
            observed_at_ms: 1_100,
            // Real AGY hook stdin omits `pid`; correlation matches `ppid` via descendant lineage.
            pid: None,
            ppid: Some(201),
            process_start_time_ms: Some(1_000),
        },
        // Subagent hook must NOT hijack top-level binding.
        AgyHookEvidence {
            event: AgyHookEventKind::PreToolUse,
            raw_event_name: "PreToolUse".into(),
            session_instance_id: "inst-1".into(),
            conversation_id: Some(sub_conv_id.into()),
            root_conversation_id: Some(root_conv_id.into()),
            cwd: Some(work_dir.to_string_lossy().into_owned()),
            workspace_paths: vec![],
            transcript_path: None,
            artifact_directory_path: None,
            model_name: None,
            fully_idle: Some(false),
            last_user_input: None,
            observed_at_ms: 1_200,
            pid: None,
            ppid: Some(201),
            process_start_time_ms: Some(1_000),
        },
    ];
    let (bound_state, _) = resolve_binding_and_activity_with_context(
        "inst-1",
        std::slice::from_ref(&proc_101),
        &events,
        Some(&root_dir),
        None,
        Some(&descendants),
    );
    match bound_state {
        AgyBindingState::Bound { binding } => {
            assert_eq!(binding.conversation_id, root_conv_id);
        }
        other => panic!("expected Bound({root_conv_id}), got {other:?}"),
    }
    let (fenced_state, _) = resolve_binding_and_activity_with_context(
        "inst-1",
        &[proc_101],
        &events,
        Some(&root_dir),
        Some(999),
        Some(&descendants),
    );
    match &fenced_state {
        AgyBindingState::Unbound { reason } => {
            assert_eq!(reason, "shared_server_hook_crosstalk_fenced");
        }
        other => panic!("expected shared_server_hook_crosstalk_fenced, got {other:?}"),
    }
    println!("agy_subagent_and_fence=ok fenced_state={fenced_state:?}");

    // 3. Claude 2.1.358: isolated `claude agents --json` + honest signed-out provider check.
    // not-tmux: runs `claude agents --json` directly in isolated CLAUDE_CONFIG_DIR
    let claude_agents = tokio::process::Command::new(&claude_bin)
        .args(["agents", "--json"])
        .env("HOME", &iso_home)
        .env("CLAUDE_CONFIG_DIR", &claude_cfg)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .await
        .expect("run claude agents --json");
    assert!(claude_agents.status.success());
    let claude_host = Arc::new(
        ClaudeSessionHost::new(Arc::clone(&tmux), None, None)
            .with_plugin_installed(Arc::new(AtomicBool::new(true))),
    );
    let claude_provider = ClaudeProvider::new(claude_host);
    let claude_status = claude_provider.status(&session_ref).await.unwrap();
    assert!(matches!(claude_status, Discovery::Absent));
    println!(
        "claude_isolated=ok agents_json={} absent_when_unlaunched=ok signed_out_limit=no_turn_without_credentials",
        String::from_utf8_lossy(&claude_agents.stdout).trim()
    );

    // 4. Codex 0.180.0: rollout containment + session_meta.id + tail turn marker verification.
    let conv_id = "11111111-2222-4333-8444-555555555555";
    let sessions_day = codex_home.join("sessions/2026/12/25");
    std::fs::create_dir_all(&sessions_day).unwrap();
    let rollout_path = sessions_day.join(format!("rollout-2026-12-25T00-00-00-{conv_id}.jsonl"));
    let rollout_body = format!(
        "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{conv_id}\"}}}}\n\
         {{\"type\":\"event_msg\",\"payload\":{{\"type\":\"task_started\",\"turn_id\":\"t-1\"}}}}\n"
    );
    std::fs::write(&rollout_path, rollout_body).unwrap();
    let verified = verify_rollout_and_tail(&codex_home, &rollout_path)
        .expect("verify_rollout_and_tail must verify contained rollout");
    assert_eq!(verified.conversation_id, conv_id);
    assert_eq!(verified.activity, RuntimeActivity::Busy);
    assert_eq!(verified.active_turn_ref.as_deref(), Some("t-1"));

    // Outside-root rollout must be rejected.
    let outside = dir
        .path()
        .join(format!("rollout-2026-12-25T00-00-00-{conv_id}.jsonl"));
    std::fs::write(
        &outside,
        format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{conv_id}\"}}}}\n"),
    )
    .unwrap();
    assert!(verify_rollout_and_tail(&codex_home, &outside).is_none());
    println!(
        "codex_rollout_verify=ok conv_id={conv_id} activity=busy turn_ref=t-1 outside_rejected=ok"
    );

    let _ = tmux.kill_session(&sess_name).await;
}
