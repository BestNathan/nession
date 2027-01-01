//! Regression tests for Issue #5862 SC-01: fail-closed AGY real-time
//! bidirectional shared-control capability gate.
//!
//! Covers:
//! - (a) Probing AGY `1.6.7` help output, missing help output, and legacy JSON
//!   payloads lacking `shared_bidirectional_control` reports
//!   `AvailabilityState::Unsupported`.
//! - (b) Requesting shared bidirectional control on AGY `<= 1.6.7` or any
//!   runtime lacking advertised capabilities fails closed with
//!   `Refusal::Unsupported` and zero silent fallback to `managed_pty`,
//!   `native_acp`, or PTY `send-keys` (including hypothetical `2.0.0`).
//! - (c) `managed_pty` remains the default interactive transport and
//!   `native_acp` remains the explicit headless transport in `AgyProvider`.
//! - (d) Single-Turn `cancel` and single-Session `exit` paths never emit or
//!   invoke `agy server stop` across managed PTY, managed ACP, and unowned
//!   manual TUI runtimes.

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use nession_agy::compat::{
    parse_capabilities_from_help, probe_session_runtime, AvailabilityState, CompatibilityReport,
    EnvProvenance, ProbedCapabilities, SessionExecutionContext,
};
use nession_agy::conversations::ParsedConversationList;
use nession_agy::process::ObservedAgyProcess;
use nession_agy::provider::{
    agy_runtime_reference, AgyHandshakeTimeouts, AgyHost, AgyLaunchContext, AgyObservedProcess,
    AgyObservedSession, AgyOwnedPtyIdentity, AgyProvider, AgySpawnedPty, AGY_PROVIDER_ID,
};
use nession_agy::restart_state::AgyManagedRestartRecord;
use nession_agy::shared_control::{
    evaluate_shared_bidirectional_control, SharedControlAdvertisedCapabilities,
    SharedControlCapabilityGate, SharedControlRequirement,
};
use nession_coding_agent::{
    CancelOutcome, CancelTarget, ConversationRef, Discovery, EnterMode, EnterOutcome, EnterTarget,
    ExitOutcome, GuardedRuntime, HistoryScope, Provider, Refusal, RuntimeControlTransport,
    SessionRef, SubmitOutcome,
};
use nession_protocol::contracts::session::v1::{
    SessionInputAction, SessionInputDelivery, SessionInputKey,
};
use tokio::sync::Mutex;

const CAPTURED_1_6_7_ROOT_HELP: &str = r#"Usage of agy:
  --conversation                  Resume a previous conversation by ID
  --output-format                 Output format for print mode (text, json, stream-json) (default text)
  --resume                        Alias for --conversation

Available subcommands:
  acp             Start the Agent Client Protocol (ACP) stdio server
  conversations   Manage saved conversations (list, clean, compact)
  server          Manage the shared background AGY server (start, stop, status)
"#;

const CAPTURED_1_6_7_CONV_LIST_HELP: &str = r#"Usage: agy conversations list [flags]

List saved conversations and disk usage

Flags:
  --limit  Maximum conversations to show (0 for all) (default 20)
"#;

const CAPTURED_1_6_7_ACP_HELP: &str = r#"Usage: agy acp [flags]

Start the Agent Client Protocol (ACP) stdio server

Flags:
  --stdio                           Use stdio JSON-RPC transport (default)
  --process-per-session             Run each session in an isolated ACP worker process
"#;

const CONV_A: &str = "11111111-2222-3333-4444-555555555555";

fn sample_scope() -> HistoryScope {
    HistoryScope {
        agent_id: "agent-1".to_string(),
        provider_id: AGY_PROVIDER_ID.to_string(),
        storage_scope_id: "scope-agy-5862".to_string(),
    }
}

fn sample_report(version: Option<&str>, caps: ProbedCapabilities) -> CompatibilityReport {
    CompatibilityReport {
        availability: AvailabilityState::Available,
        binary_name: Some("agy".to_string()),
        version: version.map(str::to_string),
        effective_os_user: Some("tester".to_string()),
        effective_cwd: Some("/tmp/work".to_string()),
        sandbox_contained: Some(true),
        env_provenance: EnvProvenance::SessionObserved,
        capabilities: caps,
        limitations: Vec::new(),
        safe_error: None,
    }
}

#[derive(Default)]
struct GateFakeHostState {
    root: PathBuf,
    cwd: PathBuf,
    binary: Option<PathBuf>,
    session_instance_id: String,
    screen_bytes: Vec<u8>,
    processes: Vec<AgyObservedProcess>,
    writes: Vec<Vec<SessionInputAction>>,
    spawned_args: Vec<Vec<String>>,
    closed_windows: Vec<String>,
    launch_context_calls: usize,
    spawn_pty_calls: usize,
    restart_records: HashMap<(String, String), AgyManagedRestartRecord>,
    last_pid: u32,
}

struct GateFakeHost {
    state: Mutex<GateFakeHostState>,
}

impl GateFakeHost {
    fn new(root: PathBuf, cwd: PathBuf, binary: Option<PathBuf>) -> Self {
        Self {
            state: Mutex::new(GateFakeHostState {
                root,
                cwd,
                binary,
                session_instance_id: "inst-5862".to_string(),
                screen_bytes: b"> \n".to_vec(),
                last_pid: 9100,
                ..Default::default()
            }),
        }
    }
}

#[async_trait]
impl AgyHost for GateFakeHost {
    async fn discover(&self, _session: &SessionRef) -> Result<AgyObservedSession, Refusal> {
        let st = self.state.lock().await;
        Ok(AgyObservedSession {
            session_instance_id: st.session_instance_id.clone(),
            inventory_complete: true,
            processes: st.processes.clone(),
            hook_events: Vec::new(),
            authorized_app_data_root: Some(st.root.clone()),
            scope: Some(sample_scope()),
            shared_server_pid: None,
            hook_env_present: true,
            plugin_installed: true,
            process_descendants: Default::default(),
        })
    }

    async fn launch_context(&self, target: &EnterTarget) -> Result<AgyLaunchContext, Refusal> {
        let mut st = self.state.lock().await;
        st.launch_context_calls += 1;
        let binary = st.binary.clone().ok_or(Refusal::Unavailable)?;
        Ok(AgyLaunchContext {
            session: target.session.clone(),
            instance_id: st.session_instance_id.clone(),
            native_session_id: "$1".to_string(),
            cwd: st.cwd.clone(),
            binary,
            app_data_root: st.root.clone(),
            scope: sample_scope(),
            env: vec![(
                "PATH".to_string(),
                std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_string()),
            )],
            acp_extra_args: Vec::new(),
        })
    }

    async fn history_root(&self, _scope: &HistoryScope) -> Result<PathBuf, Refusal> {
        Ok(self.state.lock().await.root.clone())
    }

    async fn has_competing_tui(
        &self,
        _target_session: &SessionRef,
        _scope: &HistoryScope,
        _target_conversation_id: Option<&str>,
        _strict_unbound_fence: bool,
    ) -> Result<bool, Refusal> {
        Ok(false)
    }

    async fn spawn_pty_window(
        &self,
        ctx: &AgyLaunchContext,
        args: Vec<String>,
    ) -> Result<AgySpawnedPty, Refusal> {
        let mut st = self.state.lock().await;
        st.spawn_pty_calls += 1;
        st.spawned_args.push(args);
        st.last_pid += 1;
        let pid = st.last_pid;
        let start = (1_700_000_000, 0);
        let owned = AgyOwnedPtyIdentity {
            window_id: "@9".to_string(),
            pane_id: "%9".to_string(),
            pid,
            start,
        };
        let runtime_ref = agy_runtime_reference(&ctx.session, &ctx.instance_id, "pty", pid, start);
        st.processes.push(AgyObservedProcess {
            process: ObservedAgyProcess {
                pid,
                ppid: Some(1),
                start_time_ms: Some(owned.start_time_ms()),
                command_name: "agy".to_string(),
                os_user: Some("tester".to_string()),
                cwd: Some(ctx.cwd.to_string_lossy().to_string()),
                is_foreground: true,
            },
            pane_id: owned.pane_id.clone(),
            window_id: owned.window_id.clone(),
            start,
            runtime_ref: runtime_ref.clone(),
        });
        Ok(AgySpawnedPty {
            owned,
            runtime_ref,
            hook_log_path: None,
        })
    }

    async fn close_owned_pty_window(
        &self,
        _session: &SessionRef,
        _session_instance_id: &str,
        owned: &AgyOwnedPtyIdentity,
    ) -> Result<bool, Refusal> {
        let mut st = self.state.lock().await;
        st.closed_windows.push(owned.window_id.clone());
        st.processes
            .retain(|p| !(p.pane_id == owned.pane_id && p.process.pid == owned.pid));
        Ok(true)
    }

    async fn capture_pty_pane(
        &self,
        _session: &SessionRef,
        _session_instance_id: &str,
        _owned: &AgyOwnedPtyIdentity,
        _lines: u32,
    ) -> Result<Vec<u8>, Refusal> {
        Ok(self.state.lock().await.screen_bytes.clone())
    }

    async fn write_pty_actions(
        &self,
        _target: &GuardedRuntime,
        _owned: &AgyOwnedPtyIdentity,
        actions: Vec<SessionInputAction>,
        _take_control: bool,
    ) -> SessionInputDelivery {
        let mut st = self.state.lock().await;
        st.writes.push(actions.clone());
        if actions
            .iter()
            .any(|a| matches!(a, SessionInputAction::Text { text } if text.trim() == "/exit"))
        {
            st.processes.clear();
        } else if actions.iter().any(|a| {
            matches!(
                a,
                SessionInputAction::Key {
                    key: SessionInputKey::Escape
                }
            )
        }) {
            st.screen_bytes = b"> \n".to_vec();
        }
        SessionInputDelivery::Applied
    }

    async fn pty_shell_retained(&self, _target: &GuardedRuntime, _owned_window_id: &str) -> bool {
        true
    }

    async fn load_restart_record(
        &self,
        session: &SessionRef,
        session_instance_id: &str,
    ) -> Option<AgyManagedRestartRecord> {
        self.state
            .lock()
            .await
            .restart_records
            .get(&(session.session.clone(), session_instance_id.to_string()))
            .cloned()
    }

    async fn save_restart_record(&self, record: &AgyManagedRestartRecord) {
        self.state.lock().await.restart_records.insert(
            (
                record.session.session.clone(),
                record.session_instance_id.clone(),
            ),
            record.clone(),
        );
    }

    async fn clear_restart_record(&self, session: &SessionRef, session_instance_id: &str) {
        self.state
            .lock()
            .await
            .restart_records
            .remove(&(session.session.clone(), session_instance_id.to_string()));
    }

    async fn cli_list_conversations(
        &self,
        _scope: &HistoryScope,
    ) -> Option<ParsedConversationList> {
        None
    }
}

fn fast_timeouts() -> AgyHandshakeTimeouts {
    AgyHandshakeTimeouts {
        enter_inline_wait: Duration::from_secs(5),
        init_timeout: Duration::from_secs(5),
        session_timeout: Duration::from_secs(5),
        total_handshake_timeout: Duration::from_secs(10),
        failure_retention: Duration::from_secs(60),
        pty_boot_wait: Duration::from_millis(500),
        pty_boot_poll_interval: Duration::from_millis(10),
    }
}

fn actions_contain_server_stop(writes: &[Vec<SessionInputAction>]) -> bool {
    writes.iter().flatten().any(|action| match action {
        SessionInputAction::Text { text } => {
            let lower = text.to_ascii_lowercase();
            lower.contains("server stop") || lower.contains("agy server")
        }
        SessionInputAction::Key { .. } => false,
    })
}

#[test]
fn sc01_a_help_probe_and_legacy_deserialization_default_fail_closed_unsupported() {
    let caps = parse_capabilities_from_help(
        Some(CAPTURED_1_6_7_ROOT_HELP),
        Some(CAPTURED_1_6_7_CONV_LIST_HELP),
        Some(CAPTURED_1_6_7_ACP_HELP),
    );
    assert_eq!(
        caps.shared_bidirectional_control,
        AvailabilityState::Unsupported
    );
    assert_eq!(caps.conversations_list, AvailabilityState::Available);
    assert_eq!(caps.acp_stdio, AvailabilityState::Available);

    // Missing / partial help outputs remain fail-closed Unsupported.
    let none_caps = parse_capabilities_from_help(None, None, None);
    assert_eq!(
        none_caps.shared_bidirectional_control,
        AvailabilityState::Unsupported
    );
    let partial_caps = parse_capabilities_from_help(Some(CAPTURED_1_6_7_ROOT_HELP), None, None);
    assert_eq!(
        partial_caps.shared_bidirectional_control,
        AvailabilityState::Unsupported
    );

    // Legacy serialized ProbedCapabilities without shared_bidirectional_control
    // must deserialize fail-closed to Unsupported.
    let legacy_caps_json = r#"{
        "conversations_list": "available",
        "conversations_list_limit_zero": "available",
        "acp_stdio": "available",
        "resume_flag": "available",
        "headless_stream_json": "available",
        "hooks_supported": "unobservable"
    }"#;
    let decoded_caps: ProbedCapabilities =
        serde_json::from_str(legacy_caps_json).expect("deserialize legacy ProbedCapabilities");
    assert_eq!(
        decoded_caps.shared_bidirectional_control,
        AvailabilityState::Unsupported
    );

    // Legacy CompatibilityReport payload lacking the new field also fails closed.
    let legacy_report_json = r#"{
        "availability": "available",
        "binary_name": "agy",
        "version": "1.6.7",
        "env_provenance": "session_observed",
        "capabilities": {
            "conversations_list": "available",
            "conversations_list_limit_zero": "available",
            "acp_stdio": "available",
            "resume_flag": "available",
            "headless_stream_json": "available",
            "hooks_supported": "unobservable"
        }
    }"#;
    let decoded_report: CompatibilityReport =
        serde_json::from_str(legacy_report_json).expect("deserialize legacy CompatibilityReport");
    assert_eq!(
        decoded_report.capabilities.shared_bidirectional_control,
        AvailabilityState::Unsupported
    );
}

/// Install fake executables via a child `cp` so this test process never holds a
/// writable descriptor on the executed inode when sibling threads fork/exec
/// (prevents Linux `ETXTBSY`, see `crates/nession-agent/tests/integration/main.rs`).
#[cfg(unix)]
fn write_executable(path: &std::path::Path, body: &str) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let src = path.with_extension("src");
    fs::write(&src, body)?;
    let copy = std::process::Command::new("cp")
        .arg(&src)
        .arg(path)
        .output();
    let _ = fs::remove_file(&src);
    let copy = copy?;
    if !copy.status.success() {
        return Err(std::io::Error::other(format!(
            "failed to install fake executable {}: {}",
            path.display(),
            String::from_utf8_lossy(&copy.stderr)
        )));
    }
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
}

#[cfg(unix)]
#[tokio::test]
async fn sc01_a_probe_session_runtime_reports_1_6_7_shared_control_unsupported() {
    let bin_dir = tempfile::tempdir().expect("create temp bin dir");
    let agy_path = bin_dir.path().join("agy");
    let script = format!(
        r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  printf '1.6.7\n'
  exit 0
fi
if [ "$1" = "--help" ]; then
  printf '%s\n' '{CAPTURED_1_6_7_ROOT_HELP}'
  exit 0
fi
if [ "$1" = "conversations" ] && [ "$2" = "list" ] && [ "$3" = "--help" ]; then
  printf '%s\n' '{CAPTURED_1_6_7_CONV_LIST_HELP}'
  exit 0
fi
if [ "$1" = "acp" ] && [ "$2" = "--help" ]; then
  printf '%s\n' '{CAPTURED_1_6_7_ACP_HELP}'
  exit 0
fi
exit 1
"#
    );
    write_executable(&agy_path, &script).expect("install fake agy binary");

    let ctx = SessionExecutionContext {
        effective_path: Some(bin_dir.path().to_string_lossy().to_string()),
        effective_home: Some(bin_dir.path().to_path_buf()),
        effective_cwd: Some(bin_dir.path().to_path_buf()),
        effective_os_user: Some("tester".to_string()),
        sandbox_contained: Some(true),
        env_provenance: Some(EnvProvenance::SessionObserved),
    };
    let report = probe_session_runtime(&ctx).await;
    assert_eq!(report.availability, AvailabilityState::Available);
    assert_eq!(report.version.as_deref(), Some("1.6.7"));
    assert_eq!(
        report.capabilities.shared_bidirectional_control,
        AvailabilityState::Unsupported
    );
    assert!(
        report
            .limitations
            .iter()
            .any(|l| l.contains("shared control") && l.contains("#2906")),
        "expected limitation mentioning #2906 shared control, got: {:?}",
        report.limitations
    );
}

#[tokio::test]
async fn sc01_b_gate_fails_closed_for_le_1_6_7_and_missing_or_unimplemented_capabilities() {
    let all_true = SharedControlAdvertisedCapabilities {
        authenticated_scoped_live_attach: true,
        single_writer_arbitration: true,
        structured_approval_arbitration: true,
    };
    let none = SharedControlAdvertisedCapabilities::default();

    let dir = tempfile::tempdir().expect("tempdir");
    let host = Arc::new(GateFakeHost::new(
        dir.path().to_path_buf(),
        dir.path().to_path_buf(),
        None,
    ));
    let provider = AgyProvider::with_timeouts(host.clone(), fast_timeouts());

    // 1. All versions <= 1.6.7 (including prerelease) fail closed even if all
    //    flags are spoofed true and ProbedCapabilities claims Available.
    let mut spoofed_caps = ProbedCapabilities::all(AvailabilityState::Available);
    spoofed_caps.shared_bidirectional_control = AvailabilityState::Available;
    for ver in ["1.5.21", "1.6.4", "1.6.7", "v1.6.7", "1.6.7-rc.1"] {
        assert!(
            SharedControlCapabilityGate::is_version_at_or_below_1_6_7(ver),
            "expected {ver} to be classified <= 1.6.7"
        );
        let decision = evaluate_shared_bidirectional_control(&spoofed_caps, Some(ver), &all_true);
        assert_eq!(decision.availability, AvailabilityState::Unsupported);
        assert_eq!(decision.refusal, Some(Refusal::Unsupported));
        assert_eq!(decision.reason, "agy_cli_le_1_6_7_unsupported");
        assert!(!decision.is_supported());
        assert_eq!(
            provider.request_shared_bidirectional_control(
                &sample_report(Some(ver), spoofed_caps.clone()),
                &all_true
            ),
            Err(Refusal::Unsupported)
        );
    }

    // 2. Hypothetical future version (2.0.0 / 9.9.9) without advertised
    //    capabilities MUST still fail closed (version alone is never proof).
    let probed_167 = parse_capabilities_from_help(
        Some(CAPTURED_1_6_7_ROOT_HELP),
        Some(CAPTURED_1_6_7_CONV_LIST_HELP),
        Some(CAPTURED_1_6_7_ACP_HELP),
    );
    for ver in ["2.0.0", "9.9.9"] {
        assert!(!SharedControlCapabilityGate::is_version_at_or_below_1_6_7(
            ver
        ));
        let decision = evaluate_shared_bidirectional_control(&probed_167, Some(ver), &none);
        assert_eq!(decision.availability, AvailabilityState::Unsupported);
        assert_eq!(decision.refusal, Some(Refusal::Unsupported));
        assert_eq!(
            decision.missing_requirements,
            vec![
                SharedControlRequirement::AuthenticatedScopedLiveAttach,
                SharedControlRequirement::SingleWriterArbitration,
                SharedControlRequirement::StructuredApprovalArbitration,
            ]
        );
        assert_eq!(
            provider.request_shared_bidirectional_control(
                &sample_report(Some(ver), probed_167.clone()),
                &none
            ),
            Err(Refusal::Unsupported)
        );
    }

    // 3. Missing each individual required capability reports exact missing item.
    let single_missing_cases = [
        (
            SharedControlAdvertisedCapabilities {
                authenticated_scoped_live_attach: false,
                single_writer_arbitration: true,
                structured_approval_arbitration: true,
            },
            SharedControlRequirement::AuthenticatedScopedLiveAttach,
        ),
        (
            SharedControlAdvertisedCapabilities {
                authenticated_scoped_live_attach: true,
                single_writer_arbitration: false,
                structured_approval_arbitration: true,
            },
            SharedControlRequirement::SingleWriterArbitration,
        ),
        (
            SharedControlAdvertisedCapabilities {
                authenticated_scoped_live_attach: true,
                single_writer_arbitration: true,
                structured_approval_arbitration: false,
            },
            SharedControlRequirement::StructuredApprovalArbitration,
        ),
    ];
    for (advertised, expected_missing) in single_missing_cases {
        let decision =
            evaluate_shared_bidirectional_control(&spoofed_caps, Some("2.0.0"), &advertised);
        assert_eq!(decision.availability, AvailabilityState::Unsupported);
        assert_eq!(decision.refusal, Some(Refusal::Unsupported));
        assert_eq!(decision.missing_requirements, vec![expected_missing]);
        assert_eq!(
            decision.reason,
            "missing_upstream_2906_shared_control_capabilities"
        );
    }

    // 4. Even 2.0.0 with all flags spoofed true fails closed while upstream
    //    #2906 / SC-02 driver is unimplemented.
    let decision = evaluate_shared_bidirectional_control(&spoofed_caps, Some("2.0.0"), &all_true);
    assert_eq!(decision.availability, AvailabilityState::Unsupported);
    assert_eq!(decision.refusal, Some(Refusal::Unsupported));
    assert!(decision.missing_requirements.is_empty());
    assert_eq!(decision.reason, "upstream_2906_protocol_unimplemented");

    // 5. Unsupported explicit transports on AgyProvider::enter fail closed
    //    with zero host calls, zero PTY spawns, and zero PTY writes.
    let session = SessionRef {
        agent_id: "agent-1".to_string(),
        session: "sess-gate".to_string(),
    };
    for transport in [
        RuntimeControlTransport::NativeAppServer,
        RuntimeControlTransport::ObservedPty,
        RuntimeControlTransport::NativeStreamJson,
        RuntimeControlTransport::ObservationOnly,
    ] {
        let target = EnterTarget {
            session: session.clone(),
            expected_session_instance_id: "inst-5862".to_string(),
            provider_id: AGY_PROVIDER_ID.to_string(),
            mode: EnterMode::New,
            control_transport: Some(transport),
        };
        assert_eq!(provider.enter(&target).await, Err(Refusal::Unsupported));
    }
    let st = host.state.lock().await;
    assert_eq!(st.launch_context_calls, 0);
    assert_eq!(st.spawn_pty_calls, 0);
    assert!(st.writes.is_empty());
}

#[tokio::test]
async fn sc01_c_managed_pty_remains_default_and_d_cancel_exit_never_stop_server() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host = Arc::new(GateFakeHost::new(
        dir.path().to_path_buf(),
        dir.path().to_path_buf(),
        Some(PathBuf::from("/usr/bin/true")),
    ));
    let provider = AgyProvider::with_timeouts(host.clone(), fast_timeouts());
    let session = SessionRef {
        agent_id: "agent-1".to_string(),
        session: "sess-pty".to_string(),
    };

    // Default transport (None) selects managed_pty with --no-server.
    let entered = provider
        .enter(&EnterTarget {
            session: session.clone(),
            expected_session_instance_id: "inst-5862".to_string(),
            provider_id: AGY_PROVIDER_ID.to_string(),
            mode: EnterMode::New,
            control_transport: None,
        })
        .await
        .expect("enter managed_pty default");
    let runtime_ref = match entered {
        EnterOutcome::Entered { runtime_ref, .. } => *runtime_ref,
        other => panic!("expected Entered, got {other:?}"),
    };
    {
        let st = host.state.lock().await;
        assert_eq!(st.spawn_pty_calls, 1);
        assert_eq!(
            st.spawned_args[0].first().map(String::as_str),
            Some("--no-server")
        );
    }
    match provider.status(&session).await.expect("status") {
        Discovery::Present { observation } => {
            assert_eq!(
                observation.control_transport,
                Some(RuntimeControlTransport::ManagedPty)
            );
        }
        other => panic!("expected Discovery::Present, got {other:?}"),
    }

    // Single-Turn cancel sends Escape, never `agy server stop`.
    host.state.lock().await.screen_bytes = b"Thinking... Esc to cancel\n".to_vec();
    let guarded = GuardedRuntime {
        runtime_ref,
        expected_conversation_ref: None,
    };
    let cancel_outcome = provider
        .cancel(&CancelTarget {
            target: guarded.clone(),
            expected_native_turn_ref: None,
        })
        .await
        .expect("cancel managed_pty");
    assert_eq!(cancel_outcome, CancelOutcome::Requested);

    // Single-Session exit sends /exit, never `agy server stop`.
    host.state.lock().await.screen_bytes = b"> \n".to_vec();
    let exit_outcome = provider.exit(&guarded).await.expect("exit managed_pty");
    assert_eq!(exit_outcome, ExitOutcome::Exited);

    let st = host.state.lock().await;
    assert!(!st.writes.is_empty());
    assert!(!actions_contain_server_stop(&st.writes));
}

#[cfg(unix)]
#[tokio::test]
async fn sc01_c_native_acp_explicit_mode_and_d_cancel_exit_never_invoke_server_stop() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log_path = dir.path().join("agy-invocations.log");
    let script_path = dir.path().join("mock-agy");
    let log_str = log_path.to_string_lossy().to_string();
    let script = format!(
        r#"#!/usr/bin/env python3
import json, sys

LOG_PATH = {log_str:?}
with open(LOG_PATH, "a", encoding="utf-8") as f:
    f.write("ARGV:" + " ".join(sys.argv[1:]) + "\n")

if len(sys.argv) >= 2 and sys.argv[1] == "acp":
    for raw in sys.stdin:
        raw = raw.strip()
        if not raw:
            continue
        msg = json.loads(raw)
        method = msg.get("method")
        mid = msg.get("id")
        params = msg.get("params", {{}})
        with open(LOG_PATH, "a", encoding="utf-8") as f:
            f.write(f"METHOD:{{method}}\n")
        if method == "initialize":
            print(json.dumps({{
                "jsonrpc": "2.0",
                "id": mid,
                "result": {{
                    "protocolVersion": 1,
                    "agentInfo": {{"name": "Mock AGY ACP", "version": "1.6.7"}},
                    "agentCapabilities": {{
                        "loadSession": True,
                        "sessionCapabilities": {{"resume": {{}}, "close": {{}}, "load": {{}}, "list": {{}}}},
                        "promptCapabilities": {{"image": False, "audio": False, "embeddedContext": False}}
                    }}
                }}
            }}), flush=True)
        elif method == "session/new":
            print(json.dumps({{
                "jsonrpc": "2.0",
                "id": mid,
                "result": {{"sessionId": "{CONV_A}"}}
            }}), flush=True)
        elif method == "session/prompt":
            print(json.dumps({{
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {{"sessionId": params.get("sessionId"), "update": {{"text": "working"}}}}
            }}), flush=True)
            for cancel_raw in sys.stdin:
                cmsg = json.loads(cancel_raw.strip())
                cmethod = cmsg.get("method")
                with open(LOG_PATH, "a", encoding="utf-8") as f:
                    f.write(f"METHOD:{{cmethod}}\n")
                if cmethod == "session/cancel":
                    print(json.dumps({{
                        "jsonrpc": "2.0",
                        "id": mid,
                        "result": {{"stopReason": "cancelled"}}
                    }}), flush=True)
                    break
        elif method == "session/close":
            print(json.dumps({{"jsonrpc": "2.0", "id": mid, "result": {{}}}}), flush=True)
"#
    );
    write_executable(&script_path, &script).expect("install mock acp script");

    let host = Arc::new(GateFakeHost::new(
        dir.path().to_path_buf(),
        dir.path().to_path_buf(),
        Some(script_path),
    ));
    let provider = AgyProvider::with_timeouts(host.clone(), fast_timeouts());
    let session = SessionRef {
        agent_id: "agent-1".to_string(),
        session: "sess-acp".to_string(),
    };

    let entered = provider
        .enter(&EnterTarget {
            session: session.clone(),
            expected_session_instance_id: "inst-5862".to_string(),
            provider_id: AGY_PROVIDER_ID.to_string(),
            mode: EnterMode::New,
            control_transport: Some(RuntimeControlTransport::NativeAcp),
        })
        .await
        .expect("enter explicit native_acp");
    let (runtime_ref, conv_ref) = match entered {
        EnterOutcome::Entered {
            runtime_ref,
            conversation_ref: Some(conv_ref),
        } => (*runtime_ref, conv_ref),
        other => panic!("expected Entered with ConversationRef, got {other:?}"),
    };

    match provider.status(&session).await.expect("status") {
        Discovery::Present { observation } => {
            assert_eq!(
                observation.control_transport,
                Some(RuntimeControlTransport::NativeAcp)
            );
        }
        other => panic!("expected Discovery::Present, got {other:?}"),
    }

    let guarded = GuardedRuntime {
        runtime_ref,
        expected_conversation_ref: Some(conv_ref),
    };
    let submit = provider.submit(&guarded, "LONG_TURN").await;
    assert!(
        matches!(submit, SubmitOutcome::Accepted { .. }),
        "expected Accepted submit, got {submit:?}"
    );
    let cancel = provider
        .cancel(&CancelTarget {
            target: guarded.clone(),
            expected_native_turn_ref: None,
        })
        .await
        .expect("cancel native_acp");
    assert!(matches!(
        cancel,
        CancelOutcome::Requested | CancelOutcome::Confirmed
    ));
    let exit = provider.exit(&guarded).await.expect("exit native_acp");
    assert_eq!(exit, ExitOutcome::Exited);

    let log = fs::read_to_string(&log_path).expect("read invocation log");
    assert!(log.contains("ARGV:acp --stdio --process-per-session"));
    assert!(log.contains("METHOD:session/cancel"));
    assert!(log.contains("METHOD:session/close"));
    for line in log.lines().filter(|l| l.starts_with("ARGV:")) {
        assert!(!line.contains("server"), "unexpected server argv: {line}");
        assert!(!line.contains("stop"), "unexpected stop argv: {line}");
    }
    assert!(host.state.lock().await.writes.is_empty());
}

#[tokio::test]
async fn sc01_d_unowned_manual_tui_cancel_and_exit_refuse_without_writes_or_server_stop() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host = Arc::new(GateFakeHost::new(
        dir.path().to_path_buf(),
        dir.path().to_path_buf(),
        None,
    ));
    let session = SessionRef {
        agent_id: "agent-1".to_string(),
        session: "sess-manual".to_string(),
    };
    let manual_ref = agy_runtime_reference(&session, "inst-5862", "manual", 4242, (1_700_000, 0));
    host.state.lock().await.processes.push(AgyObservedProcess {
        process: ObservedAgyProcess {
            pid: 4242,
            ppid: Some(1),
            start_time_ms: Some(1_700_000),
            command_name: "agy".to_string(),
            os_user: Some("tester".to_string()),
            cwd: Some(dir.path().to_string_lossy().to_string()),
            is_foreground: true,
        },
        pane_id: "%1".to_string(),
        window_id: "@1".to_string(),
        start: (1_700_000, 0),
        runtime_ref: manual_ref.clone(),
    });

    let provider = AgyProvider::with_timeouts(host.clone(), fast_timeouts());
    let guarded = GuardedRuntime {
        runtime_ref: manual_ref,
        expected_conversation_ref: Some(ConversationRef {
            scope: sample_scope(),
            provider_conversation_id: CONV_A.to_string(),
        }),
    };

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

    let st = host.state.lock().await;
    assert!(st.writes.is_empty());
    assert!(st.closed_windows.is_empty());
    assert_eq!(st.processes.len(), 1);
}
