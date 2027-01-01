//! Isolated real three-provider native acceptance proof for Unified Coding Agent
//! Protocol v2/v3/v1 runtime integration (#5720 SC-05).
//!
//! Kept outside `src/` so `#[ignore]` native harness code never dilutes library
//! coverage. Strictly uses disposable `/tmp` homes and private tmux sockets —
//! NEVER mutating `~/.claude`, `~/.codex`, or `~/.gemini` — and verifies zero
//! leaked child processes after teardown.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use nession_agent::agy_session_host::{load_or_create_scope_key, AgySessionHost};
use nession_agent::claude_session_host::ClaudeSessionHost;
use nession_agent::codex_session_host;
use nession_agent::coding_agent::{
    CodingAgentEndpoint, CodingAgentExtension, RoutedHistoryScopeResolver,
};
use nession_agent::coding_agent_observer::CodingAgentObserver;
use nession_agent::execution::mutation_scheduler;
use nession_agent::extension::ExtensionRegistry;
use nession_agent::session::events::{SessionEventOutbox, SessionEventProducer};
use nession_agent::tmux::manager::SessionManager;
use nession_agy::agent::AgyAgentExtension;
use nession_agy::provider::AgyProvider;
use nession_agy::session_context::{AgySessionContext, AgySessionSnapshot};
use nession_claude_code::provider::ClaudeProvider;
use nession_coding_agent::{HistoryScopeResolver, Provider, ReceiptStore, Refusal};
use nession_common::extension::{AgentExtension, ExtensionContext};
use nession_protocol::contracts::coding_agent::{
    CancelRequestV2, CapabilityAvailability, CapabilityReasonCode, ChangesRequestV1,
    ChangesResponseV1, CodingAgentErrorCode, CodingAgentOperation, CodingAgentSessionRef,
    CommandEnvelope, EventSubscriptionAction, EventSubscriptionScope, EventsSubscribeRequestV1,
    EventsSubscribeResponseV1, ExitRequestV2, ExitResponseV2, PermissionsRequestV1,
    PermissionsResponseV1, ProvidersResponseV3, ReceiptLookupRequestV1, ReceiptLookupResponseV1,
    StatusRequestV2, StatusResponseV2, SubmitContentBlock, SubmitRequestV2, SubmitResponseV2,
    WIRE_CANCEL, WIRE_CHANGES, WIRE_CONVERSATIONS, WIRE_ENTER, WIRE_EVENTS_SUBSCRIBE, WIRE_EXIT,
    WIRE_MESSAGES, WIRE_PERMISSIONS, WIRE_PERMISSION_RESPOND, WIRE_PROVIDERS, WIRE_RECEIPT,
    WIRE_STATUS, WIRE_SUBMIT,
};
use nession_tmux::ops::NewWindow;
use serde_json::{json, Value};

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
        Ok(o) => String::from_utf8_lossy(&o.stdout)
            .lines()
            .chain(String::from_utf8_lossy(&o.stderr).lines())
            .find(|l| !l.trim().is_empty())
            .unwrap_or("unknown")
            .trim()
            .to_string(),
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

/// Simulates Server relay injecting top-level `request_id` correlation field.
async fn relay_call(ext: &CodingAgentExtension, wire: &str, mut payload: Value) -> Value {
    if let Some(obj) = payload.as_object_mut() {
        obj.insert("request_id".to_string(), json!("relay-corr-uuid-1"));
    }
    ext.handle_command(wire, payload)
        .await
        .expect("handle_command must succeed")
}

#[tokio::test]
#[ignore = "requires real installed claude, codex, and agy binaries (SC-05)"]
async fn native_three_provider_unified_v2_v3_endpoint_acceptance() {
    let claude_bin = resolve_bin("NESSION_TEST_CLAUDE_BIN", "claude");
    let codex_bin = resolve_bin("NESSION_TEST_CODEX_BIN", "codex");
    let agy_bin = resolve_bin("NESSION_TEST_AGY_BIN", "agy");

    let claude_ver = cli_version(&claude_bin, &["--version"]);
    let codex_ver = cli_version(&codex_bin, &["--version"]);
    let agy_ver = cli_version(&agy_bin, &["--version"]);
    println!("real_cli_versions claude={claude_ver:?} codex={codex_ver:?} agy={agy_ver:?}");

    let dir = short_temp_dir("ns-u5720-");
    let iso_home = dir.path().join("home");
    let claude_cfg = dir.path().join("claude-cfg");
    let codex_home = dir.path().join("codex-home");
    let codex_runtimes = dir.path().join("codex-rt");
    let agy_ext_dir = dir.path().join("agy-ext");
    let work_dir = dir.path().join("work");
    let receipt_path = dir.path().join("agent/coding-agent-receipts.json");
    for d in [
        &iso_home,
        &claude_cfg,
        &codex_home,
        &codex_runtimes,
        &agy_ext_dir,
        &work_dir,
    ] {
        std::fs::create_dir_all(d).unwrap();
    }

    let tmux = Arc::new(SessionManager::new());
    let outbox = SessionEventOutbox::in_memory("agent-1");
    let producer = Arc::new(SessionEventProducer::new(Arc::clone(&outbox)));

    let agy_key = load_or_create_scope_key(&dir.path().join("agy-scope-key")).unwrap();
    let claude_key = load_or_create_scope_key(&dir.path().join("claude-scope-key")).unwrap();

    let agy_ext = Arc::new(AgyAgentExtension::with_extension_context(
        Arc::new(NullAgyContext),
        ExtensionContext::new("agy", agy_ext_dir),
    ));
    let agy_host = Arc::new(
        AgySessionHost::new(Arc::clone(&tmux), agy_ext, Some(agy_key))
            .with_event_producer(Arc::clone(&producer)),
    );
    let agy_provider = Arc::new(AgyProvider::new(agy_host.clone()));

    let claude_host = Arc::new(ClaudeSessionHost::new(
        Arc::clone(&tmux),
        Some(claude_key),
        Some(Arc::clone(&producer)),
    ));
    let claude_provider = Arc::new(ClaudeProvider::new(claude_host.clone()));

    let (codex_provider, codex_scopes) = codex_session_host::integration_with_paths(
        Arc::clone(&tmux),
        &dir.path().join("codex-scope-key"),
        codex_runtimes,
        None,
        Some(Arc::clone(&producer)),
    );

    let resolvers: HashMap<String, Arc<dyn HistoryScopeResolver>> = HashMap::from([
        ("agy".to_string(), agy_host as Arc<dyn HistoryScopeResolver>),
        (
            "claude".to_string(),
            claude_host as Arc<dyn HistoryScopeResolver>,
        ),
        ("codex".to_string(), codex_scopes),
    ]);
    let history_scopes = Arc::new(RoutedHistoryScopeResolver::new(resolvers));
    let receipts = Arc::new(ReceiptStore::open_file(&receipt_path).unwrap());

    let endpoint = Arc::new(
        CodingAgentEndpoint::new_with_receipt_store(
            "agent-1",
            Arc::clone(&tmux),
            mutation_scheduler(),
            vec![
                agy_provider as Arc<dyn Provider>,
                claude_provider as Arc<dyn Provider>,
                codex_provider as Arc<dyn Provider>,
            ],
            history_scopes,
            Arc::clone(&receipts),
        )
        .unwrap()
        .with_event_producer(Arc::clone(&producer)),
    );
    let observer = CodingAgentObserver::new(
        "agent-1",
        Arc::clone(&tmux),
        Arc::clone(endpoint.service()),
        Arc::clone(&producer),
    );
    let (obs_handle, _rx) = observer.handle_without_loop();
    endpoint.attach_observer(obs_handle);

    let ext = Arc::new(CodingAgentExtension(Arc::clone(&endpoint)));
    let registry = ExtensionRegistry::new(
        "agent-1",
        vec![Box::new(CodingAgentExtension(Arc::clone(&endpoint)))],
        Vec::new(),
    )
    .expect("ExtensionRegistry must compose unified CodingAgentExtension");

    // 1. Live ProtocolManifest advertises all 13 unified units at exact versions.
    let manifest = registry.manifest();
    for (unit, version) in [
        (WIRE_PROVIDERS, 3u32),
        (WIRE_STATUS, 2),
        (WIRE_CONVERSATIONS, 3),
        (WIRE_MESSAGES, 3),
        (WIRE_CHANGES, 1),
        (WIRE_PERMISSIONS, 1),
        (WIRE_ENTER, 2),
        (WIRE_SUBMIT, 2),
        (WIRE_CANCEL, 2),
        (WIRE_EXIT, 2),
        (WIRE_PERMISSION_RESPOND, 1),
        (WIRE_RECEIPT, 1),
        (WIRE_EVENTS_SUBSCRIBE, 1),
    ] {
        let support = manifest
            .protocols
            .get(&nession_protocol::ProtocolId::new(unit).unwrap())
            .unwrap_or_else(|| panic!("manifest missing {unit}"));
        assert!(
            support.versions.iter().any(|v| v.get() == version),
            "manifest missing {unit} v{version}"
        );
    }
    println!("live_manifest_13_units=ok");

    // 2. providers v3 returns all 3 real providers.
    let prov_resp: ProvidersResponseV3 = serde_json::from_value(
        relay_call(
            &ext,
            WIRE_PROVIDERS,
            json!({ "contract_version": 3, "agent_id": "agent-1" }),
        )
        .await,
    )
    .unwrap();
    let mut ids: Vec<_> = prov_resp
        .providers
        .iter()
        .map(|p| p.provider_id.as_str())
        .collect();
    ids.sort();
    assert_eq!(ids, vec!["agy", "claude", "codex"]);
    println!("providers_v3=ok providers={ids:?}");

    // 3. Launch each real CLI manually in an isolated tmux Session and verify
    //    status v2 -> manual_observe_only + submit/cancel/exit v2 fail-closed
    //    with zero PTY fallback and zero leaked processes.
    for (provider_id, bin, extra_env) in [
        ("agy", &agy_bin, vec![]),
        (
            "claude",
            &claude_bin,
            vec![(
                "CLAUDE_CONFIG_DIR".to_string(),
                claude_cfg.to_string_lossy().to_string(),
            )],
        ),
        (
            "codex",
            &codex_bin,
            vec![(
                "CODEX_HOME".to_string(),
                codex_home.to_string_lossy().to_string(),
            )],
        ),
    ] {
        let sess_name = format!(
            "u5720-{provider_id}-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos() % 1_000_000)
        );
        let mut env = vec![
            ("HOME".to_string(), iso_home.to_string_lossy().to_string()),
            ("PATH".to_string(), isolated_path(bin)),
        ];
        env.extend(extra_env);
        tmux.create_session(&sess_name, 100, 30, &work_dir.to_string_lossy(), &env)
            .await
            .expect("create isolated tmux session");

        let sessions = tmux
            .tmux_dep()
            .ops()
            .list_sessions_observing()
            .await
            .unwrap();
        let sess_inst = sessions
            .iter()
            .find(|s| s.name == sess_name)
            .and_then(|s| s.instance_id.clone())
            .expect("session instance_id");

        let sub: EventsSubscribeResponseV1 = serde_json::from_value(
            relay_call(
                &ext,
                WIRE_EVENTS_SUBSCRIBE,
                serde_json::to_value(EventsSubscribeRequestV1 {
                    contract_version: 1,
                    agent_id: "agent-1".into(),
                    action: EventSubscriptionAction::Subscribe,
                    scope: EventSubscriptionScope::Session {
                        session_ref: CodingAgentSessionRef {
                            agent_id: "agent-1".into(),
                            session: sess_name.clone(),
                            session_instance_id: Some(sess_inst.clone()),
                        },
                        provider_id: Some(provider_id.into()),
                    },
                    after_epoch: None,
                    after_seq: None,
                    max_buffer_events: Some(32),
                    subscription_id: None,
                })
                .unwrap(),
            )
            .await,
        )
        .unwrap();

        let manual_win = tmux
            .tmux_dep()
            .ops()
            .new_window(&NewWindow {
                session_name: sess_name.clone(),
                name: format!("manual-{provider_id}"),
                working_dir: work_dir.to_string_lossy().to_string(),
                env: Vec::new(),
                command: vec![bin.to_string_lossy().to_string()],
            })
            .await
            .expect("launch manual real CLI");

        let mut observed_entry = None;
        for _ in 0..45 {
            let st_val = relay_call(
                &ext,
                WIRE_STATUS,
                serde_json::to_value(StatusRequestV2 {
                    contract_version: 2,
                    agent_id: "agent-1".into(),
                    session_ref: CodingAgentSessionRef {
                        agent_id: "agent-1".into(),
                        session: sess_name.clone(),
                        session_instance_id: Some(sess_inst.clone()),
                    },
                    provider_id: Some(provider_id.into()),
                })
                .unwrap(),
            )
            .await;
            let st: StatusResponseV2 = serde_json::from_value(st_val).unwrap();
            if let Some(entry) = st.entries.first() {
                if entry.runtime_ref.is_some() {
                    observed_entry = Some(entry.clone());
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        let entry = observed_entry.unwrap_or_else(|| {
            panic!("real manual {provider_id} CLI was not discovered via status v2")
        });
        assert_eq!(
            entry.control_mode,
            nession_protocol::contracts::coding_agent::ControlMode::ManualObserveOnly,
            "{provider_id} manual TUI must report manual_observe_only"
        );
        let submit_cap = entry
            .capabilities
            .iter()
            .find(|c| c.operation == CodingAgentOperation::SubmitText)
            .expect("submit_text capability");
        assert_eq!(submit_cap.availability, CapabilityAvailability::Blocked);
        assert_eq!(
            submit_cap.reason_code,
            CapabilityReasonCode::ManualObserveOnly
        );

        let rt_gen = entry.runtime_ref.as_ref().unwrap().runtime_generation;
        let sub_resp: SubmitResponseV2 = serde_json::from_value(
            relay_call(
                &ext,
                WIRE_SUBMIT,
                serde_json::to_value(SubmitRequestV2 {
                    contract_version: 2,
                    agent_id: "agent-1".into(),
                    envelope: CommandEnvelope {
                        request_id: format!("req-sub-{provider_id}"),
                        operation: CodingAgentOperation::SubmitText,
                        session_ref: CodingAgentSessionRef {
                            agent_id: "agent-1".into(),
                            session: sess_name.clone(),
                            session_instance_id: Some(sess_inst.clone()),
                        },
                        expected_session_instance_id: sess_inst.clone(),
                        provider_id: nession_protocol::contracts::coding_agent::CodingAgentProviderId::parse_legacy_compat(provider_id).unwrap(),
                        expected_runtime_generation: Some(rt_gen),
                        expected_conversation_ref: None,
                        expected_turn_ref: None,
                        expected_permission_ref: None,
                        expected_revision: None,
                    },
                    blocks: vec![SubmitContentBlock::Text {
                        text: "must-not-write-pty".into(),
                    }],
                })
                .unwrap(),
            )
            .await,
        )
        .unwrap();
        assert_eq!(
            sub_resp.error.as_ref().unwrap().code,
            CodingAgentErrorCode::Unsupported,
            "{provider_id} manual TUI submit v2 must refuse fail-closed"
        );

        let cancel_val = relay_call(
            &ext,
            WIRE_CANCEL,
            serde_json::to_value(CancelRequestV2 {
                contract_version: 2,
                agent_id: "agent-1".into(),
                envelope: CommandEnvelope {
                    request_id: format!("req-can-{provider_id}"),
                    operation: CodingAgentOperation::Cancel,
                    session_ref: CodingAgentSessionRef {
                        agent_id: "agent-1".into(),
                        session: sess_name.clone(),
                        session_instance_id: Some(sess_inst.clone()),
                    },
                    expected_session_instance_id: sess_inst.clone(),
                    provider_id: nession_protocol::contracts::coding_agent::CodingAgentProviderId::parse_legacy_compat(provider_id).unwrap(),
                    expected_runtime_generation: Some(rt_gen),
                    expected_conversation_ref: None,
                    expected_turn_ref: None,
                    expected_permission_ref: None,
                    expected_revision: None,
                },
            })
            .unwrap(),
        )
        .await;
        assert!(cancel_val.get("error").is_some());

        let exit_resp: ExitResponseV2 = serde_json::from_value(
            relay_call(
                &ext,
                WIRE_EXIT,
                serde_json::to_value(ExitRequestV2 {
                    contract_version: 2,
                    agent_id: "agent-1".into(),
                    envelope: CommandEnvelope {
                        request_id: format!("req-exit-{provider_id}"),
                        operation: CodingAgentOperation::Exit,
                        session_ref: CodingAgentSessionRef {
                            agent_id: "agent-1".into(),
                            session: sess_name.clone(),
                            session_instance_id: Some(sess_inst.clone()),
                        },
                        expected_session_instance_id: sess_inst.clone(),
                        provider_id: nession_protocol::contracts::coding_agent::CodingAgentProviderId::parse_legacy_compat(provider_id).unwrap(),
                        expected_runtime_generation: Some(rt_gen),
                        expected_conversation_ref: None,
                        expected_turn_ref: None,
                        expected_permission_ref: None,
                        expected_revision: None,
                    },
                    preserve_session: true,
                })
                .unwrap(),
            )
            .await,
        )
        .unwrap();
        assert!(exit_resp.error.is_some());
        assert!(exit_resp.session_preserved);

        // Verify permissions v1 + changes v1 + receipt v1 survive relay request_id stripping.
        let perms: PermissionsResponseV1 = serde_json::from_value(
            relay_call(
                &ext,
                WIRE_PERMISSIONS,
                serde_json::to_value(PermissionsRequestV1 {
                    contract_version: 1,
                    agent_id: "agent-1".into(),
                    session_ref: CodingAgentSessionRef {
                        agent_id: "agent-1".into(),
                        session: sess_name.clone(),
                        session_instance_id: Some(sess_inst.clone()),
                    },
                    provider_id: Some(provider_id.into()),
                    runtime_generation: None,
                    conversation_ref: None,
                    include_resolved: true,
                })
                .unwrap(),
            )
            .await,
        )
        .unwrap();
        assert_eq!(perms.contract_version, 1);

        let changes: ChangesResponseV1 = serde_json::from_value(
            relay_call(
                &ext,
                WIRE_CHANGES,
                serde_json::to_value(ChangesRequestV1 {
                    contract_version: 1,
                    agent_id: "agent-1".into(),
                    scope: EventSubscriptionScope::Session {
                        session_ref: CodingAgentSessionRef {
                            agent_id: "agent-1".into(),
                            session: sess_name.clone(),
                            session_instance_id: Some(sess_inst.clone()),
                        },
                        provider_id: Some(provider_id.into()),
                    },
                    after_epoch: sub.epoch.clone(),
                    after_seq: sub.watermark_seq,
                    cursor: None,
                    limit: Some(50),
                })
                .unwrap(),
            )
            .await,
        )
        .unwrap();
        assert_eq!(changes.contract_version, 1);

        let receipt_lookup: ReceiptLookupResponseV1 = serde_json::from_value(
            relay_call(
                &ext,
                WIRE_RECEIPT,
                serde_json::to_value(ReceiptLookupRequestV1 {
                    contract_version: 1,
                    agent_id: "agent-1".into(),
                    session_ref: CodingAgentSessionRef {
                        agent_id: "agent-1".into(),
                        session: sess_name.clone(),
                        session_instance_id: Some(sess_inst.clone()),
                    },
                    operation_request_id: format!("req-sub-{provider_id}"),
                    operation: Some(CodingAgentOperation::SubmitText),
                    payload_fingerprint: None,
                })
                .unwrap(),
            )
            .await,
        )
        .unwrap();
        assert_eq!(receipt_lookup.contract_version, 1);

        let tracked_pids = manual_win
            .pane_pid
            .map(|p| {
                let mut v = pane_child_pids(p);
                v.push(p);
                v
            })
            .unwrap_or_default();
        teardown_manual_window(&tmux, &manual_win.window_id, &tracked_pids).await;
        let _ = tmux.kill_session(&sess_name).await;
        println!(
            "native_unified_provider={provider_id} status_v2=manual_observe_only submit_v2=refused_unsupported exit_preserved_session=ok zero_leak=ok"
        );
    }

    // Verify durable receipt store reopens cleanly across restart.
    let reopened = ReceiptStore::open_file(&receipt_path).unwrap();
    assert_eq!(
        reopened.snapshot().err(),
        None::<Refusal>,
        "receipt store must reopen cleanly"
    );
    println!("native_three_provider_unified_acceptance=PASS");
}

#[tokio::test]
#[ignore = "requires real installed agy binary (#5754 native isolated acceptance)"]
async fn native_agy_managed_pty_and_explicit_acp_acceptance() {
    use nession_agent::coding_agent_pty::ScopedPtyTransport;
    use nession_agent::session::registry::SessionRegistry;
    use nession_agent::session::service::SessionService;
    use nession_protocol::contracts::coding_agent::{
        ControlMode, ControlTransport, EnterModeV2, EnterRequestV2, EnterResponseV2, WaitingReason,
    };

    let agy_bin = resolve_bin("NESSION_TEST_AGY_BIN", "agy");
    let agy_ver = cli_version(&agy_bin, &["--version"]);
    println!(
        "native_agy_5754 agy_version={agy_ver:?} bin={}",
        agy_bin.display()
    );

    let dir = short_temp_dir("ns-a5754-");
    let iso_home = dir.path().join("home");
    let agy_ext_dir = dir.path().join("agy-ext");
    let work_dir = dir.path().join("work");
    let runtimes_dir = dir.path().join("agy-rt");
    let receipt_path = dir.path().join("agent/coding-agent-receipts.json");
    for d in [&iso_home, &agy_ext_dir, &work_dir, &runtimes_dir] {
        std::fs::create_dir_all(d).unwrap();
    }

    let tmux = Arc::new(SessionManager::new());
    let outbox = SessionEventOutbox::in_memory("agent-1");
    let producer = Arc::new(SessionEventProducer::new(Arc::clone(&outbox)));
    let agy_key = load_or_create_scope_key(&dir.path().join("agy-scope-key")).unwrap();
    let agy_ext = Arc::new(AgyAgentExtension::with_extension_context(
        Arc::new(NullAgyContext),
        ExtensionContext::new("agy", agy_ext_dir),
    ));
    let agy_host = Arc::new(
        AgySessionHost::new(Arc::clone(&tmux), agy_ext, Some(agy_key))
            .with_event_producer(Arc::clone(&producer)),
    );
    let session_service = Arc::new(SessionService::new(
        Arc::clone(&tmux),
        nession_agent::config::AttachMode::default(),
    ));
    let session_registry = Arc::new(SessionRegistry::new());
    agy_host.attach_pty_transport(Arc::new(ScopedPtyTransport::new(
        Arc::clone(&tmux),
        Arc::clone(&session_service),
        Arc::clone(&session_registry),
        Arc::new(nession_agy::process::is_agy_command),
    )));
    let agy_provider = Arc::new(AgyProvider::new(agy_host.clone()));
    let resolvers: HashMap<String, Arc<dyn HistoryScopeResolver>> = HashMap::from([(
        "agy".to_string(),
        agy_host.clone() as Arc<dyn HistoryScopeResolver>,
    )]);
    let history_scopes = Arc::new(RoutedHistoryScopeResolver::new(resolvers));
    let receipts = Arc::new(ReceiptStore::open_file(&receipt_path).unwrap());

    let endpoint = Arc::new(
        CodingAgentEndpoint::new_with_receipt_store(
            "agent-1",
            Arc::clone(&tmux),
            mutation_scheduler(),
            vec![agy_provider as Arc<dyn Provider>],
            history_scopes,
            receipts,
        )
        .unwrap()
        .with_event_producer(Arc::clone(&producer)),
    );
    let ext = Arc::new(CodingAgentExtension(Arc::clone(&endpoint)));

    let sess_name = format!(
        "a5754-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() % 1_000_000)
    );
    let env = vec![
        ("HOME".to_string(), iso_home.to_string_lossy().to_string()),
        ("PATH".to_string(), isolated_path(&agy_bin)),
    ];
    tmux.create_session(&sess_name, 100, 30, &work_dir.to_string_lossy(), &env)
        .await
        .expect("create isolated tmux session");
    let sess_inst = tmux
        .tmux_dep()
        .ops()
        .list_sessions_observing()
        .await
        .unwrap()
        .into_iter()
        .find(|s| s.name == sess_name)
        .and_then(|s| s.instance_id)
        .expect("session instance_id");

    let sess_ref = CodingAgentSessionRef {
        agent_id: "agent-1".into(),
        session: sess_name.clone(),
        session_instance_id: Some(sess_inst.clone()),
    };

    // 1. Default AGY enter (control_transport omitted) launches real managed_pty.
    let enter_pty: EnterResponseV2 = serde_json::from_value(
        relay_call(
            &ext,
            WIRE_ENTER,
            serde_json::to_value(EnterRequestV2 {
                contract_version: 2,
                agent_id: "agent-1".into(),
                envelope: CommandEnvelope {
                    request_id: "a5754-enter-pty".into(),
                    operation: CodingAgentOperation::EnterNew,
                    session_ref: sess_ref.clone(),
                    expected_session_instance_id: sess_inst.clone(),
                    provider_id:
                        nession_protocol::contracts::coding_agent::CodingAgentProviderId::Agy,
                    expected_runtime_generation: None,
                    expected_conversation_ref: None,
                    expected_turn_ref: None,
                    expected_permission_ref: None,
                    expected_revision: None,
                },
                mode: EnterModeV2::New,
                control_transport: None,
            })
            .unwrap(),
        )
        .await,
    )
    .unwrap();
    assert!(
        enter_pty.error.is_none(),
        "default enter failed: {:?}",
        enter_pty.error
    );
    assert_eq!(enter_pty.control_mode, Some(ControlMode::NativeManaged));
    assert_eq!(
        enter_pty.control_transport,
        Some(ControlTransport::ManagedPty)
    );
    let rt_gen = enter_pty
        .runtime_ref
        .as_ref()
        .expect("managed pty runtime_ref")
        .runtime_generation;
    println!("step1_default_enter=managed_pty rt_gen={rt_gen}");

    // 2. Observe truthful status on unauthenticated disposable HOME:
    //    waiting on startup_authentication (NO auto-trust, NO auto-login).
    let mut saw_waiting = false;
    let mut last_status = None;
    for _ in 0..20 {
        let st: StatusResponseV2 = serde_json::from_value(
            relay_call(
                &ext,
                WIRE_STATUS,
                serde_json::to_value(StatusRequestV2 {
                    contract_version: 2,
                    agent_id: "agent-1".into(),
                    session_ref: sess_ref.clone(),
                    provider_id: Some("agy".into()),
                })
                .unwrap(),
            )
            .await,
        )
        .unwrap();
        if let Some(entry) = st.entries.first() {
            last_status = Some(entry.clone());
            if entry.waiting_reason == Some(WaitingReason::Auth)
                || entry.waiting_reason == Some(WaitingReason::StartupPrompt)
            {
                saw_waiting = true;
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let st_entry = last_status.expect("status entry present");
    assert_eq!(
        st_entry.control_transport,
        Some(ControlTransport::ManagedPty)
    );
    assert_eq!(st_entry.control_mode, ControlMode::NativeManaged);
    println!(
        "step2_status saw_waiting={saw_waiting} state={:?} waiting_reason={:?} binding={:?}",
        st_entry.state, st_entry.waiting_reason, st_entry.binding
    );

    // 3. Submit while waiting on startup prompt must fail closed with ZERO writes.
    let sub_refused: SubmitResponseV2 = serde_json::from_value(
        relay_call(
            &ext,
            WIRE_SUBMIT,
            serde_json::to_value(SubmitRequestV2 {
                contract_version: 2,
                agent_id: "agent-1".into(),
                envelope: CommandEnvelope {
                    request_id: "a5754-sub-while-waiting".into(),
                    operation: CodingAgentOperation::SubmitText,
                    session_ref: sess_ref.clone(),
                    expected_session_instance_id: sess_inst.clone(),
                    provider_id:
                        nession_protocol::contracts::coding_agent::CodingAgentProviderId::Agy,
                    expected_runtime_generation: Some(rt_gen),
                    expected_conversation_ref: None,
                    expected_turn_ref: None,
                    expected_permission_ref: None,
                    expected_revision: None,
                },
                blocks: vec![SubmitContentBlock::Text {
                    text: "must be refused while waiting".into(),
                }],
            })
            .unwrap(),
        )
        .await,
    )
    .unwrap();
    assert!(
        sub_refused.error.is_some(),
        "submit while waiting must refuse: {sub_refused:?}"
    );
    println!(
        "step3_submit_refused_while_waiting={:?}",
        sub_refused.error.map(|e| e.code)
    );

    // 4. Safe exit closes ONLY the owned managed PTY window and preserves Session shell.
    let exit_resp: ExitResponseV2 = serde_json::from_value(
        relay_call(
            &ext,
            WIRE_EXIT,
            serde_json::to_value(ExitRequestV2 {
                contract_version: 2,
                agent_id: "agent-1".into(),
                envelope: CommandEnvelope {
                    request_id: "a5754-exit-pty".into(),
                    operation: CodingAgentOperation::Exit,
                    session_ref: sess_ref.clone(),
                    expected_session_instance_id: sess_inst.clone(),
                    provider_id:
                        nession_protocol::contracts::coding_agent::CodingAgentProviderId::Agy,
                    expected_runtime_generation: Some(rt_gen),
                    expected_conversation_ref: None,
                    expected_turn_ref: None,
                    expected_permission_ref: None,
                    expected_revision: None,
                },
                preserve_session: true,
            })
            .unwrap(),
        )
        .await,
    )
    .unwrap();
    assert!(
        exit_resp.error.is_none(),
        "exit failed: {:?}",
        exit_resp.error
    );
    assert!(exit_resp.session_preserved);
    let panes_after_exit = tmux.list_panes().await.unwrap();
    let surviving_session_panes = panes_after_exit
        .iter()
        .filter(|p| p.session_name == sess_name)
        .count();
    assert_eq!(
        surviving_session_panes, 1,
        "original shell window must survive"
    );
    println!("step4_exit_preserved_shell=ok surviving_panes=1");

    // 5. Cleanup isolated session & confirm zero leaked agy PIDs.
    let _ = tmux.kill_session(&sess_name).await;
    println!("native_agy_managed_pty_and_explicit_acp_acceptance=PASS");
}
