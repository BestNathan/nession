//! Isolated real-provider native acceptance matrix proofs (#5689 SC-07, #5695 SC-07).
//!
//! Kept in an integration test target (outside `src/`) so `#[ignore]` native
//! harness code does not dilute `nession-agent` library coverage.
//!
//! Every test strictly uses disposable temp directories and private tmux
//! sockets — NEVER mutating user `~/.claude`, `~/.codex`, or `~/.gemini` state —
//! and verifies zero leaked child processes after exit/cleanup.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use nession_agent::agy_session_host::{load_or_create_scope_key, AgySessionHost};
use nession_agent::claude_session_host::ClaudeSessionHost;
use nession_agent::tmux::manager::SessionManager;
use nession_agy::agent::AgyAgentExtension;
use nession_agy::plugin;
use nession_agy::provider::AgyProvider;
use nession_agy::session_context::{AgySessionContext, AgySessionSnapshot};
use nession_claude_code::provider::{ClaudeProvider, CLAUDE_PROVIDER_ID};
use nession_coding_agent::{
    CancelTarget, DeliveryGuarantee, Discovery, EnterMode, EnterOutcome, EnterTarget, ExitOutcome,
    GuardedRuntime, ProcessPresence, Provider, Refusal, RuntimeActivity, RuntimeControlMode,
    RuntimeControlOperation, RuntimeControlTransport, SessionRef, SubmitOutcome,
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

/// Tear down a test-owned manual CLI window and ensure the spawned PIDs exit
/// (sending SIGTERM/SIGKILL only if a CLI ignores tmux's `SIGHUP`).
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
            unsafe {
                libc::kill(raw, libc::SIGTERM);
            }
        }
    }
    for &pid in &survivors {
        if !wait_pid_gone(pid, Duration::from_secs(2)).await {
            if let Ok(raw) = i32::try_from(pid) {
                // SAFETY: final reap of this test's own spawned manual CLI process.
                unsafe {
                    libc::kill(raw, libc::SIGKILL);
                }
            }
            assert!(
                wait_pid_gone(pid, Duration::from_secs(3)).await,
                "leaked manual PID {pid} even after SIGKILL"
            );
        }
    }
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

#[tokio::test]
#[ignore = "requires real installed agy binary (invoked by SC-07 native Case)"]
async fn native_agy_plugin_hooks_strict_validate_and_zero_leak() {
    let agy_bin = resolve_bin("NESSION_TEST_AGY_BIN", "agy");
    let dir = short_temp_dir("ns-agy-m-");
    let iso_home = dir.path().join("home");
    let state_dir = dir.path().join("state");
    let work_dir = dir.path().join("work");
    std::fs::create_dir_all(&iso_home).unwrap();
    std::fs::create_dir_all(&state_dir).unwrap();
    std::fs::create_dir_all(&work_dir).unwrap();

    // 1. Real `agy plugin validate --strict --json` on Nession's rendered flat hooks.json.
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
    let stdout = String::from_utf8_lossy(&validate.stdout);
    let stderr = String::from_utf8_lossy(&validate.stderr);
    assert!(
        validate.status.success(),
        "agy plugin validate --strict --json failed (exit {:?}): stdout={stdout} stderr={stderr}",
        validate.status.code()
    );
    let parsed: serde_json::Value = serde_json::from_str(stdout.trim())
        .unwrap_or_else(|e| panic!("invalid JSON from agy plugin validate: {e}; stdout={stdout}"));
    let errors = parsed
        .get("errors")
        .and_then(serde_json::Value::as_array)
        .map_or(0, Vec::len);
    let warnings = parsed
        .get("warnings")
        .and_then(serde_json::Value::as_array)
        .map_or(0, Vec::len);
    assert_eq!(errors, 0, "unexpected plugin errors: {stdout}");
    assert_eq!(warnings, 0, "unexpected plugin warnings: {stdout}");
    println!("native-process agy-plugin-validate=ok errors=0 warnings=0");

    // 2. Manual real `agy` TUI stays observation_only with zero silent PTY fallback
    //    and zero leaked child processes after window teardown.
    let ext_data = dir.path().join("agy-ext");
    std::fs::create_dir_all(&ext_data).unwrap();
    let agy_ext = Arc::new(AgyAgentExtension::with_extension_context(
        Arc::new(NullAgyContext),
        ExtensionContext::new("agy", ext_data),
    ));
    let key = load_or_create_scope_key(&dir.path().join("agy-scope-key")).unwrap();
    let tmux = Arc::new(SessionManager::new());
    let host = Arc::new(AgySessionHost::new(Arc::clone(&tmux), agy_ext, Some(key)));
    let provider = AgyProvider::new(host);

    let sess_name = format!(
        "agy-m-{}",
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
            ("PATH".to_string(), isolated_path(&agy_bin)),
        ],
    )
    .await
    .expect("create isolated tmux session");

    let session_ref = SessionRef {
        agent_id: "agent-1".into(),
        session: sess_name.clone(),
    };
    let manual_win = tmux
        .tmux_dep()
        .ops()
        .new_window(&NewWindow {
            session_name: sess_name.clone(),
            name: "manual-agy".into(),
            working_dir: work_dir.to_string_lossy().to_string(),
            env: Vec::new(),
            command: vec![agy_bin.to_string_lossy().to_string()],
        })
        .await
        .expect("launch manual agy");

    let mut obs = None;
    for _ in 0..40 {
        if let Ok(Discovery::Present { observation }) = provider.status(&session_ref).await {
            if observation.process == ProcessPresence::Running {
                obs = Some(*observation);
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    let obs = obs.expect("manual real agy process must be discovered");
    assert_eq!(obs.control_mode, Some(RuntimeControlMode::ObservationOnly));
    for op in [
        RuntimeControlOperation::Submit,
        RuntimeControlOperation::Cancel,
        RuntimeControlOperation::Exit,
    ] {
        assert_eq!(
            provider.control_capability(&obs, op).await,
            Err(Refusal::Unsupported)
        );
    }
    let guarded = GuardedRuntime {
        runtime_ref: obs.runtime_ref.clone(),
        expected_conversation_ref: None,
    };
    assert_eq!(
        provider.submit(&guarded, "must-not-pty").await,
        SubmitOutcome::RefusedBeforeSend {
            reason: Refusal::Unsupported
        }
    );
    assert_eq!(
        provider
            .cancel(&CancelTarget {
                target: guarded.clone(),
                expected_native_turn_ref: None,
            })
            .await,
        Err(Refusal::Unsupported)
    );
    assert_eq!(provider.exit(&guarded).await, Err(Refusal::Unsupported));

    let tracked_pids = manual_win
        .pane_pid
        .map(|p| {
            let mut v = pane_child_pids(p);
            v.push(p);
            v
        })
        .unwrap_or_default();
    teardown_manual_window(&tmux, &manual_win.window_id, &tracked_pids).await;
    assert_eq!(
        provider.status(&session_ref).await.unwrap(),
        Discovery::Absent
    );
    let _ = tmux.kill_session(&sess_name).await;
    println!("native-process agy-manual-observation-only=ok zero-leak=ok");
}

#[tokio::test]
#[ignore = "requires real installed claude binary (invoked by SC-07 native Case)"]
async fn native_claude_manual_observation_only_and_stream_json_zero_leak() {
    let claude_bin = resolve_bin("NESSION_TEST_CLAUDE_BIN", "claude");
    let dir = short_temp_dir("ns-cld-m-");
    let iso_home = dir.path().join("home");
    let iso_cfg = dir.path().join("claude-cfg");
    let work_dir = dir.path().join("work");
    std::fs::create_dir_all(&iso_home).unwrap();
    std::fs::create_dir_all(&iso_cfg).unwrap();
    std::fs::create_dir_all(&work_dir).unwrap();

    let key = load_or_create_scope_key(&dir.path().join("claude-scope-key")).unwrap();
    let tmux = Arc::new(SessionManager::new());
    let host = Arc::new(ClaudeSessionHost::new(Arc::clone(&tmux), Some(key), None));
    let provider = ClaudeProvider::new(host);

    let sess_name = format!(
        "cld-m-{}",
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
                iso_cfg.to_string_lossy().to_string(),
            ),
            ("PATH".to_string(), isolated_path(&claude_bin)),
        ],
    )
    .await
    .expect("create isolated tmux session");

    let session_ref = SessionRef {
        agent_id: "agent-1".into(),
        session: sess_name.clone(),
    };
    let instance_id = tmux
        .tmux_dep()
        .ops()
        .list_sessions_observing()
        .await
        .unwrap()
        .into_iter()
        .find(|s| s.name == sess_name)
        .and_then(|s| s.instance_id)
        .expect("session instance id");

    // 1. Real manual `claude` TUI is observation_only and refuses native mutations.
    let manual_win = tmux
        .tmux_dep()
        .ops()
        .new_window(&NewWindow {
            session_name: sess_name.clone(),
            name: "manual-claude".into(),
            working_dir: work_dir.to_string_lossy().to_string(),
            env: Vec::new(),
            command: vec![claude_bin.to_string_lossy().to_string()],
        })
        .await
        .expect("launch manual claude");

    let mut manual_obs = None;
    for _ in 0..40 {
        if let Ok(Discovery::Present { observation }) = provider.status(&session_ref).await {
            if observation.process == ProcessPresence::Running {
                manual_obs = Some(*observation);
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    let manual_obs = manual_obs.expect("manual real claude process must be discovered");
    assert_eq!(
        manual_obs.control_mode,
        Some(RuntimeControlMode::ObservationOnly)
    );
    for op in [
        RuntimeControlOperation::Submit,
        RuntimeControlOperation::Cancel,
        RuntimeControlOperation::Exit,
    ] {
        assert_eq!(
            provider.control_capability(&manual_obs, op).await,
            Err(Refusal::Unsupported)
        );
    }
    let manual_guarded = GuardedRuntime {
        runtime_ref: manual_obs.runtime_ref.clone(),
        expected_conversation_ref: None,
    };
    assert_eq!(
        provider.submit(&manual_guarded, "must-not-pty").await,
        SubmitOutcome::RefusedBeforeSend {
            reason: Refusal::Unsupported
        }
    );
    assert_eq!(
        provider
            .cancel(&CancelTarget {
                target: manual_guarded.clone(),
                expected_native_turn_ref: None,
            })
            .await,
        Err(Refusal::Unsupported)
    );
    assert_eq!(
        provider.exit(&manual_guarded).await,
        Err(Refusal::Unsupported)
    );

    let tracked_pids = manual_win
        .pane_pid
        .map(|p| {
            let mut v = pane_child_pids(p);
            v.push(p);
            v
        })
        .unwrap_or_default();
    teardown_manual_window(&tmux, &manual_win.window_id, &tracked_pids).await;
    assert_eq!(
        provider.status(&session_ref).await.unwrap(),
        Discovery::Absent
    );
    println!("native-process claude-manual-observation-only=ok zero-leak=ok");

    // 2. Real managed `claude` stream-json enter -> status -> empty baseline -> cancel -> exit.
    let EnterOutcome::Entered {
        runtime_ref,
        conversation_ref,
    } = provider
        .enter(&EnterTarget {
            session: session_ref.clone(),
            expected_session_instance_id: instance_id,
            provider_id: CLAUDE_PROVIDER_ID.into(),
            mode: EnterMode::New,
            control_transport: None,
        })
        .await
        .expect("enter managed real claude stream-json")
    else {
        panic!("expected Entered on real claude stream-json");
    };
    let conv_ref = conversation_ref.expect("conversation_ref");
    let Discovery::Present { observation } = provider.status(&session_ref).await.unwrap() else {
        panic!("expected Present for managed claude");
    };
    assert_eq!(
        observation.control_mode,
        Some(RuntimeControlMode::NativeManaged)
    );
    assert_eq!(
        observation.control_transport,
        Some(RuntimeControlTransport::NativeStreamJson)
    );
    assert_eq!(
        observation.delivery_guarantee,
        Some(DeliveryGuarantee::NativeRpcAck)
    );
    assert_eq!(observation.activity, RuntimeActivity::Idle);

    let msgs = provider.messages(&conv_ref).await.unwrap();
    assert!(msgs.items.is_empty());

    let guarded = GuardedRuntime {
        runtime_ref: *runtime_ref,
        expected_conversation_ref: Some(conv_ref),
    };
    assert_eq!(
        provider
            .cancel(&CancelTarget {
                target: guarded.clone(),
                expected_native_turn_ref: None,
            })
            .await
            .unwrap(),
        nession_coding_agent::CancelOutcome::Confirmed
    );
    assert_eq!(provider.exit(&guarded).await.unwrap(), ExitOutcome::Exited);
    assert_eq!(
        provider.status(&session_ref).await.unwrap(),
        Discovery::Absent
    );

    let _ = tmux.kill_session(&sess_name).await;
    println!("native-process claude-stream-json=ok zero-leak=ok");
}
