use async_trait::async_trait;
use nession_agent::coding_agent_pty::ScopedPtyTransport;
use nession_agy::accounts::NATIVE_APP_DATA_DIR_ENV_KEY;
use nession_agy::agent::AgyAgentExtension;
use nession_agy::binding::AGY_BINDING_HISTORY_ENV;
use nession_agy::process::is_agy_command;
use nession_agy::provider::{AgyHost, AgyLaunchContext, AGY_CONTROL_MODE_ENV_KEY};
use nession_agy::provider::{AgyProvider, AGY_PROVIDER_ID};
use nession_agy::restart_state::AgyManagedRestartRecord;
use nession_agy::security::agy_app_data_root;
use nession_agy::session_context::AgySessionContext;
use nession_coding_agent::HistoryScopeResolver;
use nession_coding_agent::{
    EnterTarget, GuardedRuntime, HistoryScope, HistorySelector, Provider, Refusal, SessionRef,
};
use nession_common::extension::ExtensionContext;
use nession_protocol::contracts::session::v1::{SessionInputAction, SessionInputDelivery};
use std::os::unix::fs::PermissionsExt;
struct NullAgyContext;
#[async_trait]
impl AgySessionContext for NullAgyContext {
    async fn session_snapshot(
        &self,
        _session_id: &str,
    ) -> Option<nession_agy::session_context::AgySessionSnapshot> {
        None
    }
}
fn make_host(dir: &Path) -> (AgySessionHost, PathBuf) {
    let key_path = dir.join("agy-scope-key");
    let key = load_or_create_scope_key(&key_path).expect("create scope key");
    let data_dir = dir.join("agy-ext-data");
    std::fs::create_dir_all(&data_dir).expect("create ext data dir");
    let ext_ctx = ExtensionContext::new("agy", data_dir);
    let agy_ext = Arc::new(AgyAgentExtension::with_extension_context(
        Arc::new(NullAgyContext),
        ext_ctx,
    ));
    let tmux = Arc::new(SessionManager::new());
    (AgySessionHost::new(tmux, agy_ext, Some(key)), key_path)
}

use nession_agent::agy_session_host::*;
use nession_agent::tmux::manager::SessionManager;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

#[tokio::test]
async fn live_tmux_session_discovery_window_lifecycle_and_competing_tui_check() {
    let dir = tempfile::tempdir().expect("tempdir");
    let work_dir = dir.path().join("work");
    let bin_dir = dir.path().join("bin");
    let home_dir = dir.path().join("home");
    std::fs::create_dir_all(&work_dir).expect("mkdir work");
    std::fs::create_dir_all(&bin_dir).expect("mkdir bin");
    std::fs::create_dir_all(&home_dir).expect("mkdir home");
    let fake_agy = bin_dir.join("agy");
    std::fs::write(&fake_agy, "#!/bin/sh\nsleep 30\n").expect("write fake agy");
    let mut perms = std::fs::metadata(&fake_agy).expect("meta").permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&fake_agy, perms).expect("chmod");

    let (host, _) = make_host(dir.path());
    let sess_name = format!(
        "agy-host-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() % 1_000_000)
    );
    let path_val = format!(
        "{}:{}",
        bin_dir.to_string_lossy(),
        std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_string())
    );
    host.tmux
        .create_session(
            &sess_name,
            80,
            24,
            &work_dir.to_string_lossy(),
            &[
                ("HOME".to_string(), home_dir.to_string_lossy().to_string()),
                ("PATH".to_string(), path_val),
            ],
        )
        .await
        .expect("create tmux session");

    let session_ref = SessionRef {
        agent_id: "agent-1".to_string(),
        session: sess_name.clone(),
    };

    // 1. Discover on idle shell -> inventory_complete = true, 0 agy processes.
    let obs = host.discover(&session_ref).await.expect("discover");
    assert!(obs.inventory_complete);
    assert!(obs.processes.is_empty());
    let instance_id = obs.session_instance_id.clone();

    // 2. Session HistoryScope resolves and has no competing TUI yet.
    let scope = host
        .resolve(
            "agent-1",
            AGY_PROVIDER_ID,
            HistorySelector::Session(&session_ref),
        )
        .await
        .expect("resolve session scope");
    assert!(!host
        .has_competing_tui(&session_ref, &scope, None, false)
        .await
        .expect("competing check"));

    // 3. launch_context resolves fake agy binary without requiring any control mode env,
    //    and ignores legacy NESSION_AGY_CONTROL_MODE=tui without forwarding it.
    let ctx = host
        .launch_context(&EnterTarget {
            session: session_ref.clone(),
            expected_session_instance_id: instance_id.clone(),
            provider_id: AGY_PROVIDER_ID.to_string(),
            mode: nession_coding_agent::EnterMode::New,
            control_transport: Some(nession_coding_agent::RuntimeControlTransport::NativeAcp),
        })
        .await
        .expect("launch_context");
    assert!(ctx.env.iter().all(|(k, _)| k != AGY_CONTROL_MODE_ENV_KEY));

    host.tmux
        .tmux_dep()
        .ops()
        .set_environment(&sess_name, AGY_CONTROL_MODE_ENV_KEY, "tui")
        .await
        .expect("set legacy tui env");
    let ctx_with_legacy = host
        .launch_context(&EnterTarget {
            session: session_ref.clone(),
            expected_session_instance_id: instance_id,
            provider_id: AGY_PROVIDER_ID.to_string(),
            mode: nession_coding_agent::EnterMode::New,
            control_transport: Some(nession_coding_agent::RuntimeControlTransport::NativeAcp),
        })
        .await
        .expect("launch_context ignores legacy tui env");
    assert!(ctx_with_legacy
        .env
        .iter()
        .all(|(k, _)| k != AGY_CONTROL_MODE_ENV_KEY));

    let _ = host.tmux.kill_session(&sess_name).await;
}

#[tokio::test]
async fn agy_stale_control_mode_env_doc_and_manual_descendant_collapse_refusal() {
    use nession_coding_agent::{
        CodingAgentService, Discovery, GuardedRuntime, MutationAuthority, RuntimeControlMode,
    };
    use nession_common::extension::AgentExtension;
    use nession_tmux::ops::NewWindow;

    let dir = tempfile::tempdir().expect("tempdir");
    let work_dir = dir.path().join("work");
    let bin_dir = dir.path().join("bin");
    let home_dir = dir.path().join("home");
    std::fs::create_dir_all(&work_dir).expect("mkdir work");
    std::fs::create_dir_all(&bin_dir).expect("mkdir bin");
    std::fs::create_dir_all(&home_dir).expect("mkdir home");

    // 1. Env contribution no longer advertises deprecated NESSION_AGY_CONTROL_MODE
    //    as defaulting to manual TUI launch.
    let (host, _) = make_host(dir.path());
    let env_contrib = host.agy_extension.session_env_contribution();
    let control_mode_doc = env_contrib
        .user_configs
        .iter()
        .find(|cfg| cfg.key == AGY_CONTROL_MODE_ENV_KEY)
        .expect("AGY_CONTROL_MODE_ENV_KEY entry");
    let desc = control_mode_doc.description.to_ascii_lowercase();
    assert!(
        desc.contains("deprecated") && desc.contains("ignored"),
        "unexpected env description: {}",
        control_mode_doc.description
    );
    assert!(
        !desc.contains("default manual tui"),
        "stale env description remained: {}",
        control_mode_doc.description
    );

    // Compile a minimal native binary named `agy` so macOS proc_pidpath and
    // Linux /proc/<pid>/exe both report exact basename `agy`.
    let src = dir.path().join("agy_stub.c");
    let agy_bin = bin_dir.join("agy");
    let child_ready = dir.path().join("child.ready");
    std::fs::write(
        &src,
        "#include <stdio.h>\n#include <unistd.h>\nint main(int c, char **v) { if (c > 2) { pid_t p = fork(); if (p == 0) { FILE *f = fopen(v[2], \"w\"); if (f) { fprintf(f, \"%d\", getpid()); fclose(f); } sleep(60); return 0; } } sleep(60); return 0; }\n",
    )
    .expect("write agy_stub.c");
    let compiled = std::process::Command::new("cc")
        .arg(&src)
        .arg("-o")
        .arg(&agy_bin)
        .status()
        .expect("run cc");
    assert!(compiled.success(), "compile agy stub binary");

    // Use a dedicated private tmux socket for this test so its live `agy`
    // stubs cannot race sibling tests running on the shared test-run server.
    let tmux_cmd = nession_agent::tmux::cmd::TmuxCmd::new("tmux", dir.path().join("t.sock"));
    struct KillServer(nession_agent::tmux::cmd::TmuxCmd);
    impl Drop for KillServer {
        fn drop(&mut self) {
            let _ = self.0.std().arg("kill-server").output();
        }
    }
    let _kill_server = KillServer(tmux_cmd.clone());
    let mut isolated_tmux = SessionManager::new();
    isolated_tmux.with_tmux_cmd_for_test(tmux_cmd);
    let key = load_or_create_scope_key(&dir.path().join("agy-collapse-scope-key"))
        .expect("create scope key");
    let ext_data = dir.path().join("agy-collapse-ext-data");
    std::fs::create_dir_all(&ext_data).expect("create ext data dir");
    let agy_ext = Arc::new(AgyAgentExtension::with_extension_context(
        Arc::new(NullAgyContext),
        ExtensionContext::new("agy", ext_data),
    ));
    let host = Arc::new(AgySessionHost::new(
        Arc::new(isolated_tmux),
        agy_ext,
        Some(key),
    ));
    let provider = Arc::new(AgyProvider::new(host.clone()));
    let service = CodingAgentService::new(
        "agent-1",
        [provider.clone() as Arc<dyn Provider>],
        host.clone(),
    )
    .expect("build CodingAgentService");

    let sess_name = format!(
        "agy-collapse-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() % 1_000_000)
    );
    host.tmux
        .create_session(
            &sess_name,
            80,
            24,
            &work_dir.to_string_lossy(),
            &[
                ("HOME".to_string(), home_dir.to_string_lossy().to_string()),
                (
                    "PATH".to_string(),
                    format!(
                        "{}:{}",
                        bin_dir.to_string_lossy(),
                        std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_string())
                    ),
                ),
            ],
        )
        .await
        .expect("create tmux session");
    let session_ref = SessionRef {
        agent_id: "agent-1".to_string(),
        session: sess_name.clone(),
    };
    let initial_obs = host.discover(&session_ref).await.expect("initial discover");
    let instance_id = initial_obs.session_instance_id;
    let native_id = host
        .tmux
        .list_panes()
        .await
        .expect("list panes")
        .into_iter()
        .find(|p| p.session_name == sess_name)
        .expect("session pane")
        .session_id;

    // 2. Manual parent `agy` with a forked child `agy` helper collapses to 1,
    //    reports observation_only, and deterministically refuses submit with Unsupported.
    let win1 = host
        .tmux
        .tmux_dep()
        .ops()
        .new_window(&NewWindow {
            session_name: native_id.clone(),
            name: "manual-agy-1".to_string(),
            working_dir: work_dir.to_string_lossy().to_string(),
            env: vec![],
            command: vec![
                agy_bin.to_string_lossy().to_string(),
                "fork".to_string(),
                child_ready.to_string_lossy().to_string(),
            ],
        })
        .await
        .expect("launch manual parent+child agy");

    // Deterministically wait until the forked child `agy` is live on the same tty.
    let mut child_live = false;
    for _ in 0..100 {
        if child_ready.exists() {
            child_live = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(child_live, "forked child agy helper must signal readiness");

    let mut single_obs = None;
    for _ in 0..50 {
        let obs = host.discover(&session_ref).await.expect("discover");
        if obs.processes.len() == 1 {
            let first_pid = obs.processes[0].process.pid;
            if Some(first_pid) == win1.pane_pid {
                single_obs = Some(obs);
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let single_obs = single_obs.expect("parent+child agy must collapse to pane root");
    assert_eq!(single_obs.processes.len(), 1);
    let rt_ref = single_obs.processes[0].runtime_ref.clone();

    match provider.status(&session_ref).await.expect("status") {
        Discovery::Present { observation } => {
            assert_eq!(
                observation.control_mode,
                Some(RuntimeControlMode::ObservationOnly)
            );
            assert_eq!(observation.runtime_ref, rt_ref);
        }
        other => panic!("expected Present observation_only, got {other:?}"),
    }

    let authority = MutationAuthority {
        caller: "operator",
        session: &session_ref,
        instance: &instance_id,
    };
    let target = GuardedRuntime {
        runtime_ref: rt_ref,
        expected_conversation_ref: None,
    };
    assert_eq!(
        service
            .submit(&authority, &target, "op-manual-collapse", "hello")
            .await,
        Err(Refusal::Unsupported),
        "manual TUI with child helper must refuse submit with Unsupported, not Conflict"
    );

    // 3. A second independent sibling `agy` in another window stays Ambiguous -> Conflict.
    let _win2 = host
        .tmux
        .tmux_dep()
        .ops()
        .new_window(&NewWindow {
            session_name: native_id,
            name: "manual-agy-2".to_string(),
            working_dir: work_dir.to_string_lossy().to_string(),
            env: vec![],
            command: vec![agy_bin.to_string_lossy().to_string()],
        })
        .await
        .expect("launch sibling agy");

    let mut saw_ambiguous = false;
    for _ in 0..50 {
        if matches!(
            provider.status(&session_ref).await.expect("status"),
            Discovery::Ambiguous { ref observations } if observations.len() == 2
        ) {
            saw_ambiguous = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        saw_ambiguous,
        "two distinct sibling agy processes must remain Discovery::Ambiguous"
    );
    assert_eq!(
        service
            .submit(&authority, &target, "op-manual-ambiguous", "hello")
            .await,
        Err(Refusal::Conflict),
        "ambiguous sibling agy processes must fail closed with Conflict"
    );

    let _ = host.tmux.kill_session(&sess_name).await;
}

#[tokio::test]
async fn agy_scoped_single_writer_fence_and_restart_metadata() {
    use nession_coding_agent::{
        Binding, CodingAgentService, ConversationRef, Discovery, Freshness, GuardedRuntime,
        MutationAuthority, ProcessPresence, RecoveryHint, RuntimeActivity, RuntimeControlMode,
    };
    use nession_tmux::ops::NewWindow;

    const CONV_A: &str = "11111111-2222-3333-4444-555555555555";
    const CONV_B: &str = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";

    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path().canonicalize().expect("canonical tempdir");
    let work_dir = base.join("work");
    let bin_dir = base.join("bin");
    let home_dir = base.join("home");
    let isolated_app_data = agy_app_data_root(&home_dir);
    let runtimes_dir = base.join("runtimes");
    for d in [
        &work_dir,
        &bin_dir,
        &home_dir,
        &isolated_app_data,
        &runtimes_dir,
    ] {
        std::fs::create_dir_all(d).expect("mkdir");
    }

    let src = dir.path().join("agy_fence_stub.c");
    let agy_bin = bin_dir.join("agy");
    std::fs::write(
        &src,
        "#include <unistd.h>\nint main(void){sleep(60);return 0;}\n",
    )
    .expect("write stub");
    assert!(std::process::Command::new("cc")
        .arg(&src)
        .arg("-o")
        .arg(&agy_bin)
        .status()
        .expect("cc")
        .success());

    let tmux_cmd = nession_agent::tmux::cmd::TmuxCmd::new("tmux", dir.path().join("fence.sock"));
    struct KillServer(nession_agent::tmux::cmd::TmuxCmd);
    impl Drop for KillServer {
        fn drop(&mut self) {
            let _ = self.0.std().arg("kill-server").output();
        }
    }
    let _kill = KillServer(tmux_cmd.clone());
    let mut isolated_tmux = SessionManager::new();
    isolated_tmux.with_tmux_cmd_for_test(tmux_cmd);
    let key = load_or_create_scope_key(&dir.path().join("scope-key")).expect("scope key");
    let ext_data = dir.path().join("ext-data");
    std::fs::create_dir_all(&ext_data).expect("mkdir ext");
    let agy_ext = Arc::new(AgyAgentExtension::with_extension_context(
        Arc::new(NullAgyContext),
        ExtensionContext::new("agy", ext_data),
    ));
    let host = Arc::new(
        AgySessionHost::new(Arc::new(isolated_tmux), agy_ext, Some(key))
            .with_runtimes_dir(runtimes_dir),
    );
    let provider = Arc::new(AgyProvider::new(host.clone()));
    let service = CodingAgentService::new(
        "agent-1",
        [provider.clone() as Arc<dyn Provider>],
        host.clone(),
    )
    .expect("service");

    let shared_path = format!(
        "{}:{}",
        bin_dir.to_string_lossy(),
        std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_string())
    );

    let sess_manual = "agy-fence-manual";
    let sess_target = "agy-fence-target";
    let home_str = home_dir.to_string_lossy().to_string();
    let app_data_str = isolated_app_data.to_string_lossy().to_string();
    for name in [sess_manual, sess_target] {
        let env = vec![
            ("HOME".to_string(), home_str.clone()),
            (
                NATIVE_APP_DATA_DIR_ENV_KEY.to_string(),
                app_data_str.clone(),
            ),
            ("PATH".to_string(), shared_path.clone()),
        ];
        host.tmux
            .create_session(name, 80, 24, &work_dir.to_string_lossy(), &env)
            .await
            .expect("create session");
        let ops = host.tmux.tmux_dep().ops();
        ops.set_environment(name, "HOME", &home_str)
            .await
            .expect("pin isolated HOME in tmux session env");
        ops.set_environment(name, NATIVE_APP_DATA_DIR_ENV_KEY, &app_data_str)
            .await
            .expect("pin isolated ANTIGRAVITY_APP_DATA_DIR in tmux session env");
    }

    let target_ref = SessionRef {
        agent_id: "agent-1".to_string(),
        session: sess_target.to_string(),
    };
    let manual_ref = SessionRef {
        agent_id: "agent-1".to_string(),
        session: sess_manual.to_string(),
    };
    let scope = host
        .resolve(
            "agent-1",
            AGY_PROVIDER_ID,
            HistorySelector::Session(&target_ref),
        )
        .await
        .expect("resolve scope");
    let manual_native = host
        .tmux
        .list_panes()
        .await
        .expect("list panes")
        .into_iter()
        .find(|p| p.session_name == sess_manual)
        .expect("manual pane")
        .session_id;
    let win = host
        .tmux
        .tmux_dep()
        .ops()
        .new_window(&NewWindow {
            session_name: manual_native,
            name: "manual-agy".to_string(),
            working_dir: work_dir.to_string_lossy().to_string(),
            env: vec![],
            command: vec![agy_bin.to_string_lossy().to_string()],
        })
        .await
        .expect("launch manual agy");

    let mut manual_obs = None;
    for _ in 0..50 {
        let obs = host.discover(&manual_ref).await.expect("discover manual");
        if obs.processes.len() == 1 && Some(obs.processes[0].process.pid) == win.pane_pid {
            manual_obs = Some(obs);
            break;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    let manual_obs = manual_obs.expect("manual agy discovered");
    let manual_proc = &manual_obs.processes[0].process;

    // 1. Unbound manual TUI in another Session:
    //    - New conversation (None, false) is allowed (no host-wide deadlock).
    //    - Strict resume (Some(CONV_B), true) fails closed (Conflict).
    assert!(!host
        .has_competing_tui(&target_ref, &scope, None, false)
        .await
        .expect("new allowed with unbound other TUI"));
    assert!(host
        .has_competing_tui(&target_ref, &scope, Some(CONV_B), true)
        .await
        .expect("strict resume blocked by unbound other TUI"));

    // 2. Once manual TUI reports SessionStart for CONV_A via NESSION_AGY_BINDING_HISTORY:
    //    - CONV_A conflicts (same conversation).
    //    - CONV_B is allowed (distinct verified conversation).
    //    - Manual TUI status reports Binding::Verified + Idle + observation_only.
    // Write the hook log to the Session's real reserved NESSION_AGY_BINDING_HISTORY
    // path (caller-supplied values are overridden by RuntimeControls).
    let hook_log_a = host
        .tmux
        .get_session_env(sess_manual, AGY_BINDING_HISTORY_ENV)
        .await
        .expect("read injected AGY_BINDING_HISTORY_ENV")
        .map(PathBuf::from)
        .expect("reserved AGY_BINDING_HISTORY_ENV must be injected");
    if let Some(parent) = hook_log_a.parent() {
        std::fs::create_dir_all(parent).expect("mkdir injected bindings parent");
    }
    let hook_line = serde_json::json!({
        "hookEventName": "SessionStart",
        "session_instance_id": manual_obs.session_instance_id,
        "conversationId": CONV_A,
        "pid": manual_proc.pid,
        "processStartTimeMs": manual_proc.start_time_ms,
    });
    std::fs::write(&hook_log_a, format!("{hook_line}\n")).expect("write hook log");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook_log_a, std::fs::Permissions::from_mode(0o600))
            .expect("chmod hook log");
    }
    assert!(host
        .has_competing_tui(&target_ref, &scope, Some(CONV_A), false)
        .await
        .expect("same conversation blocked"));
    assert!(!host
        .has_competing_tui(&target_ref, &scope, Some(CONV_B), true)
        .await
        .expect("different verified conversation allowed"));
    match provider.status(&manual_ref).await.expect("manual status") {
        Discovery::Present { observation } => {
            assert!(matches!(
                observation.binding,
                Binding::Verified { ref conversation_ref }
                    if conversation_ref.provider_conversation_id == CONV_A
            ));
            assert_eq!(observation.activity, RuntimeActivity::Idle);
            assert_eq!(
                observation.control_mode,
                Some(RuntimeControlMode::ObservationOnly)
            );
        }
        other => panic!("expected Present verified manual TUI, got {other:?}"),
    }

    // 3. Managed ACP restart metadata projects orphaned_on_restart + ResumeAfterRestart
    //    and refuses blind submit via CodingAgentService.
    let target_obs = host.discover(&target_ref).await.expect("target discover");
    assert_eq!(
        target_obs.authorized_app_data_root.as_deref(),
        Some(agy_app_data_root(&home_dir).as_path()),
        "test must stay isolated to disposable home_dir"
    );
    let conv_dir = agy_app_data_root(&home_dir)
        .join("brain")
        .join(CONV_B)
        .join(".system_generated/logs");
    std::fs::create_dir_all(&conv_dir).expect("mkdir conv");
    std::fs::write(conv_dir.join("transcript.jsonl"), "{}\n").expect("write transcript");

    let conv_b = ConversationRef {
        scope: scope.clone(),
        provider_conversation_id: CONV_B.to_string(),
    };
    host.save_restart_record(&AgyManagedRestartRecord {
        session: target_ref.clone(),
        session_instance_id: target_obs.session_instance_id.clone(),
        runtime_instance_id: "rt-orphaned".to_string(),
        transport: nession_agy::restart_state::AgyManagedTransport::NativeAcp,
        conversation_ref: Some(conv_b.clone()),
        scope: Some(scope.clone()),
        window_id: None,
        pane_id: None,
        pid: None,
        process_start: None,
        last_known_turn_ref: Some("turn-42".to_string()),
        recorded_at_ms: 9999,
    })
    .await;

    let restarted_provider = AgyProvider::new(host.clone());
    let orphaned = match restarted_provider
        .status(&target_ref)
        .await
        .expect("orphaned status")
    {
        Discovery::Present { observation } => *observation,
        other => panic!("expected Present orphaned observation, got {other:?}"),
    };
    assert_eq!(orphaned.process, ProcessPresence::NotRunning);
    assert_eq!(orphaned.freshness, Freshness::Stale);
    assert_eq!(
        orphaned.waiting_reason.as_deref(),
        Some("orphaned_on_restart")
    );
    assert_eq!(orphaned.native_turn_ref.as_deref(), Some("turn-42"));
    assert_eq!(
        orphaned.control_mode,
        Some(RuntimeControlMode::ObservationOnly)
    );
    assert_eq!(
        orphaned.recovery_hint,
        Some(RecoveryHint::ResumeAfterRestart)
    );
    assert_eq!(
        orphaned.binding,
        Binding::Verified {
            conversation_ref: conv_b.clone()
        }
    );

    let authority = MutationAuthority {
        caller: "operator",
        session: &target_ref,
        instance: &target_obs.session_instance_id,
    };
    let guarded = GuardedRuntime {
        runtime_ref: orphaned.runtime_ref,
        expected_conversation_ref: Some(conv_b),
    };
    assert_eq!(
        service
            .submit(&authority, &guarded, "op-orphan", "hi")
            .await,
        Err(Refusal::Conflict)
    );

    let _ = host.tmux.kill_session(sess_manual).await;
    let _ = host.tmux.kill_session(sess_target).await;
}

#[tokio::test]
async fn agy_managed_pty_host_lifecycle_markers_capture_write_and_cleanup() {
    use nession_agent::config::AttachMode;
    use nession_agent::session::registry::SessionRegistry;
    use nession_agent::session::service::SessionService;

    let dir = tempfile::tempdir().expect("tempdir");
    let home_dir = dir.path().join("home");
    let work_dir = dir.path().join("work");
    let ext_dir = dir.path().join("ext");
    let hook_log = dir.path().join("hook.jsonl");
    std::fs::create_dir_all(&home_dir).expect("home");
    std::fs::create_dir_all(&work_dir).expect("work");
    std::fs::create_dir_all(&ext_dir).expect("ext");
    std::fs::write(&hook_log, "").expect("hook log");

    let tmux = Arc::new(SessionManager::new());
    let agy_ext = Arc::new(AgyAgentExtension::with_extension_context(
        Arc::new(NullAgyContext),
        ExtensionContext::new("agy", ext_dir),
    ));
    let plugin_ready = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let (_provider, _scopes, host) =
        integration_with_handles(Arc::clone(&tmux), agy_ext, None, plugin_ready);

    let sess = format!(
        "agy-pty-u-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() % 1_000_000)
    );
    let env = vec![
        ("HOME".to_string(), home_dir.to_string_lossy().into_owned()),
        (
            AGY_BINDING_HISTORY_ENV.to_string(),
            hook_log.to_string_lossy().into_owned(),
        ),
    ];
    tmux.create_session(&sess, 80, 24, &work_dir.to_string_lossy(), &env)
        .await
        .expect("create session");
    let session_ref = SessionRef {
        agent_id: "agent-1".to_string(),
        session: sess.clone(),
    };

    let (native_id, instance_id, _) = host
        .native_session(&session_ref)
        .await
        .expect("native session");

    let resolved_hook = host.session_hook_log_path(&session_ref, &instance_id).await;
    assert_eq!(
        resolved_hook,
        nession_agent::agy_binding::history_file_for(&sess, &instance_id)
    );
    assert!(host
        .session_hook_log_path(&session_ref, "wrong-inst")
        .await
        .is_none());

    let base_ctx = AgyLaunchContext {
        session: session_ref.clone(),
        native_session_id: native_id.clone(),
        instance_id: instance_id.clone(),
        binary: PathBuf::from("/bin/sh"),
        cwd: work_dir.clone(),
        env,
        scope: HistoryScope {
            agent_id: "agent-1".to_string(),
            provider_id: AGY_PROVIDER_ID.to_string(),
            storage_scope_id: "scope-test".to_string(),
        },
        app_data_root: home_dir.join(".gemini/antigravity"),
        acp_extra_args: Vec::new(),
    };

    let bad_ctx = AgyLaunchContext {
        instance_id: "wrong-inst".to_string(),
        ..base_ctx.clone()
    };
    assert_eq!(
        host.spawn_pty_window(&bad_ctx, vec!["-c".into(), "sleep 5".into()])
            .await
            .err(),
        Some(Refusal::Conflict)
    );

    let spawned = host
        .spawn_pty_window(
            &base_ctx,
            vec![
                "-c".to_string(),
                "printf 'AGY_PTY_READY\\n'; sleep 30".to_string(),
            ],
        )
        .await
        .expect("spawn pty window");
    assert_eq!(spawned.hook_log_path.as_deref(), Some(hook_log.as_path()));
    let expected_marker = format_pty_owner_marker(&spawned.owned);
    let stored_marker = tmux
        .tmux_dep()
        .ops()
        .show_option(&native_id, AGY_PTY_RUNTIME_OPTION)
        .await
        .expect("show option");
    assert_eq!(stored_marker.as_deref(), Some(expected_marker.as_str()));

    // Duplicate spawn while owned window exists must refuse.
    assert_eq!(
        host.spawn_pty_window(&base_ctx, vec!["-c".into(), "sleep 5".into()])
            .await
            .err(),
        Some(Refusal::Conflict)
    );

    assert_eq!(
        host.verify_pty_owner(&session_ref, &instance_id, &spawned.owned)
            .await,
        Ok(true)
    );
    assert_eq!(
        host.verify_pty_owner(&session_ref, "wrong-inst", &spawned.owned)
            .await,
        Ok(false)
    );
    let mut wrong_owned = spawned.owned.clone();
    wrong_owned.window_id = "@999999".to_string();
    assert_eq!(
        host.verify_pty_owner(&session_ref, &instance_id, &wrong_owned)
            .await,
        Ok(false)
    );

    let guarded = GuardedRuntime {
        runtime_ref: spawned.runtime_ref.clone(),
        expected_conversation_ref: None,
    };

    // Before attaching ScopedPtyTransport: write refuses, shell_retained is false,
    // capture uses direct fallback for verified owner and refuses wrong owner.
    assert_eq!(
        host.write_pty_actions(
            &guarded,
            &spawned.owned,
            vec![SessionInputAction::Text {
                text: "ignored".to_string(),
            }],
            false,
        )
        .await,
        SessionInputDelivery::Refused
    );
    assert!(
        !host
            .pty_shell_retained(&guarded, &spawned.owned.window_id)
            .await
    );
    assert!(host
        .capture_pty_pane(&session_ref, &instance_id, &spawned.owned, 20)
        .await
        .is_ok());
    assert_eq!(
        host.capture_pty_pane(&session_ref, &instance_id, &wrong_owned, 20)
            .await,
        Err(Refusal::Conflict)
    );

    // Attach ScopedPtyTransport and exercise transport-backed paths.
    let service = Arc::new(SessionService::new(
        Arc::clone(&tmux),
        AttachMode::default(),
    ));
    let registry = Arc::new(SessionRegistry::new());
    host.attach_pty_transport(Arc::new(ScopedPtyTransport::new(
        Arc::clone(&tmux),
        service,
        registry,
        Arc::new(is_agy_command),
    )));
    assert!(host
        .capture_pty_pane(&session_ref, &instance_id, &spawned.owned, 20)
        .await
        .is_ok());
    assert_eq!(
        host.write_pty_actions(
            &guarded,
            &wrong_owned,
            vec![SessionInputAction::Text {
                text: "nope".to_string(),
            }],
            false,
        )
        .await,
        SessionInputDelivery::Refused
    );
    let delivery = host
        .write_pty_actions(
            &guarded,
            &spawned.owned,
            vec![SessionInputAction::Text {
                text: "echo hi".to_string(),
            }],
            false,
        )
        .await;
    assert!(matches!(
        delivery,
        SessionInputDelivery::Applied | SessionInputDelivery::Refused
    ));
    assert!(
        host.pty_shell_retained(&guarded, &spawned.owned.window_id)
            .await
    );

    // clear_pty_owner_marker ignores wrong instance, clears matching window.
    host.clear_pty_owner_marker(&session_ref, "wrong-inst", &spawned.owned.window_id)
        .await;
    assert_eq!(
        host.verify_pty_owner(&session_ref, &instance_id, &spawned.owned)
            .await,
        Ok(true)
    );
    host.clear_pty_owner_marker(&session_ref, &instance_id, &spawned.owned.window_id)
        .await;
    assert_eq!(
        host.verify_pty_owner(&session_ref, &instance_id, &spawned.owned)
            .await,
        Ok(false)
    );
    assert_eq!(
        host.close_owned_pty_window(&session_ref, &instance_id, &spawned.owned)
            .await,
        Err(Refusal::Conflict)
    );

    // Restore marker and close owned window while preserving the shell window.
    tmux.tmux_dep()
        .ops()
        .set_option(&native_id, AGY_PTY_RUNTIME_OPTION, &expected_marker)
        .await
        .expect("restore marker");
    assert_eq!(
        host.close_owned_pty_window(&session_ref, &instance_id, &spawned.owned)
            .await,
        Ok(true)
    );
    let surviving = tmux
        .list_panes()
        .await
        .expect("list panes after close")
        .into_iter()
        .filter(|p| p.session_name == sess && !p.window_linked)
        .count();
    assert_eq!(surviving, 1);

    let _ = tmux.kill_session(&sess).await;
}

#[tokio::test]
async fn agy_5899_mcp_boundary_readiness_enter_refusals_and_workspace_trust() {
    use nession_agent::coding_agent::CodingAgentEndpoint;
    use nession_agent::mcp_call::execute_contributed_tool;
    use nession_agent::workspace_trust::WorkspaceTrustRegistry;
    use nession_coding_agent::tools::CodingAgentTools;
    use nession_coding_agent::{
        TrustOutcome, UntrustOutcome, WorkspaceTrustAdapter, WorkspaceTrustContext,
        WorkspaceTrustError,
    };
    use nession_mcp::backend::{ClusterBackend, UnavailableClusterBackend, UnavailableNodeBackend};
    use nession_mcp::{McpCatalog, ToolContext};
    use nession_protocol::contracts::mcp::v1::McpToolCallPayload;
    use serde_json::json;

    let dir = tempfile::tempdir().expect("tempdir");
    let work_dir = dir.path().join("work");
    let external_bin = dir.path().join("external-bin");
    let empty_bin = dir.path().join("empty-bin");
    let home_dir = dir.path().join("home");
    std::fs::create_dir_all(&work_dir).expect("mkdir work");
    std::fs::create_dir_all(&external_bin).expect("mkdir external_bin");
    std::fs::create_dir_all(&empty_bin).expect("mkdir empty_bin");
    std::fs::create_dir_all(&home_dir).expect("mkdir home");

    let fake_agy = external_bin.join("agy");
    std::fs::write(
        &fake_agy,
        r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo "1.6.3"; exit 0; fi
if [ "$1" = "--help" ]; then
  echo "Available subcommands:"
  echo "  acp             Start ACP server"
  echo "  conversations   Manage conversations"
  exit 0
fi
if [ "$1" = "conversations" ] && [ "$2" = "list" ] && [ "$3" = "--help" ]; then
  echo "Usage: agy conversations list [flags]"
  echo "  --limit  Max conversations (0 for all)"
  exit 0
fi
if [ "$1" = "acp" ] && [ "$2" = "--help" ]; then
  echo "Usage: agy acp [flags]"
  echo "  --stdio  Use stdio transport"
  exit 0
fi
exit 1
"#,
    )
    .expect("write fake agy");
    let mut perms = std::fs::metadata(&fake_agy).expect("stat").permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&fake_agy, perms).expect("chmod");

    let key_path = dir.path().join("agy-scope-key");
    let key = load_or_create_scope_key(&key_path).expect("create scope key");
    let data_dir = dir.path().join("agy-ext-data");
    std::fs::create_dir_all(&data_dir).expect("mkdir ext data");
    let ext_ctx = ExtensionContext::new("agy", data_dir);
    let agy_ext = Arc::new(AgyAgentExtension::with_extension_context(
        Arc::new(NullAgyContext),
        ext_ctx,
    ));
    let tmux = Arc::new(SessionManager::new());
    let host = Arc::new(AgySessionHost::new(Arc::clone(&tmux), agy_ext, Some(key)));
    let provider = Arc::new(AgyProvider::new(Arc::clone(&host) as Arc<dyn AgyHost>));
    let endpoint = Arc::new(
        CodingAgentEndpoint::new(
            "agent-1",
            Arc::clone(&tmux),
            nession_agent::execution::mutation_scheduler(),
            vec![provider as Arc<dyn Provider>],
            Arc::clone(&host) as Arc<dyn HistoryScopeResolver>,
        )
        .expect("endpoint"),
    );
    let catalog = McpCatalog::with_providers(&[Arc::new(CodingAgentTools(endpoint.clone()))])
        .expect("mcp catalog");
    let cluster: Arc<dyn ClusterBackend> = Arc::new(UnavailableClusterBackend::new("no server"));
    let mcp_ctx = ToolContext::new(cluster, Arc::new(UnavailableNodeBackend::new("no agent")));

    let sess_name = format!(
        "agy-5899-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() % 1_000_000)
    );
    // Session tmux inherited PATH intentionally excludes `external_bin` (where agy 1.6.3 lives).
    tmux.create_session(
        &sess_name,
        80,
        24,
        &work_dir.to_string_lossy(),
        &[
            ("HOME".to_string(), home_dir.to_string_lossy().to_string()),
            ("PATH".to_string(), empty_bin.to_string_lossy().to_string()),
        ],
    )
    .await
    .expect("create tmux session");
    let instance_id = tmux.session_instance_id(&sess_name).await.expect("inst id");

    // 1. list_providers WITHOUT session -> unobservable / session_required_for_probe.
    let prov_no_sess = execute_contributed_tool(
        &catalog,
        &mcp_ctx,
        "agent-1",
        &McpToolCallPayload {
            agent_id: "agent-1".to_string(),
            tool: "nession_coding_agent_list_providers".to_string(),
            contract: None,
            arguments: json!({ "agent_id": "agent-1" }),
        },
    )
    .await;
    assert!(prov_no_sess.success, "{prov_no_sess:?}");
    let prov_no_sess_val = prov_no_sess.result.expect("result");
    assert_eq!(prov_no_sess_val["result"][0]["provider_id"], "agy");
    assert_eq!(
        prov_no_sess_val["result"][0]["display_name"],
        "Antigravity CLI"
    );
    assert_eq!(
        prov_no_sess_val["result"][0]["readiness"]["state"],
        "unobservable"
    );
    assert_eq!(
        prov_no_sess_val["result"][0]["readiness"]["reason"],
        "session_required_for_probe"
    );

    // 2. list_providers WITH session -> absent / executable_not_found_in_session_path.
    let prov_with_sess = execute_contributed_tool(
        &catalog,
        &mcp_ctx,
        "agent-1",
        &McpToolCallPayload {
            agent_id: "agent-1".to_string(),
            tool: "nession_coding_agent_list_providers".to_string(),
            contract: None,
            arguments: json!({ "agent_id": "agent-1", "session": sess_name }),
        },
    )
    .await;
    assert!(prov_with_sess.success, "{prov_with_sess:?}");
    let prov_with_sess_val = prov_with_sess.result.expect("result");
    assert_eq!(
        prov_with_sess_val["result"][0]["readiness"]["state"],
        "absent"
    );
    assert_eq!(
        prov_with_sess_val["result"][0]["readiness"]["reason"],
        "executable_not_found_in_session_path"
    );
    assert_eq!(
        prov_with_sess_val["result"][0]["readiness"]["retryable"],
        false
    );

    // 3. status while agy absent from tmux PATH -> discovery=absent + readiness=absent.
    let status_absent = execute_contributed_tool(
        &catalog,
        &mcp_ctx,
        "agent-1",
        &McpToolCallPayload {
            agent_id: "agent-1".to_string(),
            tool: "nession_coding_agent_status".to_string(),
            contract: None,
            arguments: json!({ "agent_id": "agent-1", "session": sess_name, "provider_id": "agy" }),
        },
    )
    .await;
    assert!(status_absent.success, "{status_absent:?}");
    let status_absent_val = status_absent.result.expect("result");
    assert_eq!(
        status_absent_val["result"][0]["discovery"]["state"],
        "absent"
    );
    assert_eq!(
        status_absent_val["result"][0]["readiness"]["state"],
        "absent"
    );
    assert_eq!(
        status_absent_val["result"][0]["readiness"]["reason"],
        "executable_not_found_in_session_path"
    );

    // 4. enter (both managed_pty and native_acp) -> structured executable_not_found_in_session_path.
    for (req_id, transport) in [
        ("req-enter-pty-5899", "managed_pty"),
        ("req-enter-acp-5899", "native_acp"),
    ] {
        let enter_err = execute_contributed_tool(
            &catalog,
            &mcp_ctx,
            "agent-1",
            &McpToolCallPayload {
                agent_id: "agent-1".to_string(),
                tool: "nession_coding_agent_enter".to_string(),
                contract: None,
                arguments: json!({
                    "agent_id": "agent-1",
                    "session": sess_name,
                    "expected_session_instance_id": instance_id,
                    "provider_id": "agy",
                    "operation_request_id": req_id,
                    "mode": "new",
                    "control_transport": transport,
                }),
            },
        )
        .await;
        assert!(!enter_err.success, "{transport} must refuse");
        let err = enter_err.error.expect("error");
        assert_eq!(err.kind, "unavailable");
        assert_eq!(
            err.reason.as_deref(),
            Some("executable_not_found_in_session_path")
        );
        assert_eq!(err.retryable, Some(false));
        let rem = err.remediation.expect("remediation");
        assert!(rem.contains("tmux inherited PATH"), "rem: {rem}");
        assert!(rem.contains("interactive shell PATH"), "rem: {rem}");
        assert!(!rem.contains("storage_scope_id"));
    }

    // 5. Update Session tmux inherited PATH to include fake agy 1.6.3 -> status shows discovery=absent, readiness=ready (1.6.3).
    tmux.tmux_dep()
        .ops()
        .set_environment(&sess_name, "PATH", &external_bin.to_string_lossy())
        .await
        .expect("set tmux PATH");
    let status_ready = execute_contributed_tool(
        &catalog,
        &mcp_ctx,
        "agent-1",
        &McpToolCallPayload {
            agent_id: "agent-1".to_string(),
            tool: "nession_coding_agent_status".to_string(),
            contract: None,
            arguments: json!({ "agent_id": "agent-1", "session": sess_name, "provider_id": "agy" }),
        },
    )
    .await;
    assert!(status_ready.success, "{status_ready:?}");
    let status_ready_val = status_ready.result.expect("result");
    assert_eq!(
        status_ready_val["result"][0]["discovery"]["state"],
        "absent"
    );
    assert_eq!(status_ready_val["result"][0]["readiness"]["state"], "ready");
    assert_eq!(
        status_ready_val["result"][0]["readiness"]["version"],
        "1.6.3"
    );
    assert_eq!(
        status_ready_val["result"][0]["readiness"]["capabilities"]["native_acp"],
        "available"
    );

    // 6. Workspace trust refusal returns structured workspace_trust_refused.
    struct DenyTrust;
    #[async_trait]
    impl WorkspaceTrustAdapter for DenyTrust {
        fn provider_id(&self) -> &'static str {
            "agy"
        }
        async fn trust_workspace(
            &self,
            _ctx: &WorkspaceTrustContext,
        ) -> Result<TrustOutcome, WorkspaceTrustError> {
            Err(WorkspaceTrustError::Unauthorized(
                "workspace denied by policy".to_string(),
            ))
        }
        async fn untrust_workspace(
            &self,
            _ctx: &WorkspaceTrustContext,
        ) -> Result<UntrustOutcome, WorkspaceTrustError> {
            Err(WorkspaceTrustError::Unauthorized(
                "workspace denied by policy".to_string(),
            ))
        }
    }
    let mut registry = WorkspaceTrustRegistry::empty();
    registry.register(Arc::new(DenyTrust));
    let trust_provider = Arc::new(AgyProvider::new(Arc::clone(&host) as Arc<dyn AgyHost>));
    let trust_endpoint = Arc::new(
        CodingAgentEndpoint::new(
            "agent-1",
            Arc::clone(&tmux),
            nession_agent::execution::mutation_scheduler(),
            vec![trust_provider as Arc<dyn Provider>],
            Arc::clone(&host) as Arc<dyn HistoryScopeResolver>,
        )
        .expect("trust endpoint")
        .with_trust_registry(Arc::new(registry)),
    );
    let trust_catalog = McpCatalog::with_providers(&[Arc::new(CodingAgentTools(trust_endpoint))])
        .expect("trust catalog");
    let trust_err = execute_contributed_tool(
        &trust_catalog,
        &mcp_ctx,
        "agent-1",
        &McpToolCallPayload {
            agent_id: "agent-1".to_string(),
            tool: "nession_coding_agent_enter".to_string(),
            contract: None,
            arguments: json!({
                "agent_id": "agent-1",
                "session": sess_name,
                "expected_session_instance_id": instance_id,
                "provider_id": "agy",
                "operation_request_id": "req-enter-trust-5899",
                "mode": "new",
                "control_transport": "managed_pty",
            }),
        },
    )
    .await;
    assert!(!trust_err.success);
    let terr = trust_err.error.expect("trust error");
    assert_eq!(terr.reason.as_deref(), Some("workspace_trust_refused"));
    assert_eq!(terr.retryable, Some(false));
    assert!(terr
        .remediation
        .as_deref()
        .unwrap_or_default()
        .contains("trust"));

    let _ = tmux.kill_session(&sess_name).await;
}
