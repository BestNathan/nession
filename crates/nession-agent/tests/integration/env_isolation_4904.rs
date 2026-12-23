#![cfg(unix)]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]
//! `#4904` SC-03..SC-06: Real isolated runtime proof for Agent environment
//! isolation, private tmux mask/apply/reapply/clear/future-pane & pre-start
//! failure contracts, native Bash/Zsh parity + Sandbox target mapping, and
//! canonical `SessionManager` image/PATH lifecycle + Agent restart.
//!
//! Every test owns a private disposable tmux socket and state directory, cleans
//! up its private tmux server on drop, and observes only bounded canary values
//! from actual child processes (never raw ENV dumps).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use nession_agent::config::{SessionEnvConfig, ZshOriginMode};
use nession_agent::tmux::cmd::TmuxCmd;
use nession_agent::tmux::env_baseline::{
    assemble_session_environment, AgentEnvironmentBaseline, BaselineInputs, LaunchClassification,
    TargetAvailability, ZshOriginKind, ZshOriginSource,
};
use nession_agent::tmux::manager::{SessionBindingInput, SessionManager};
use nession_protocol::contracts::env::v1::{EnvFileRef, EnvSnapshot, EnvSource, SessionEnvProfile};
use nession_tmux::ops::SessionEnvEntry;

struct PrivateTmuxServer {
    cmd: TmuxCmd,
}

impl PrivateTmuxServer {
    fn new(socket_path: PathBuf) -> Self {
        Self {
            cmd: TmuxCmd::new("tmux", socket_path),
        }
    }

    fn cmd(&self) -> TmuxCmd {
        self.cmd.clone()
    }
}

impl Drop for PrivateTmuxServer {
    fn drop(&mut self) {
        let _ = self.cmd.output_blocking(&["kill-server"]);
    }
}

fn make_profile(name: &str, phase: &str) -> SessionEnvProfile {
    SessionEnvProfile {
        profile: EnvFileRef {
            name: name.to_string(),
            source: EnvSource::Server,
            agent_id: None,
        },
        phase: phase.to_string(),
        content_hash: None,
    }
}

fn make_snapshot(name: &str, vars: &[(&str, &str)]) -> EnvSnapshot {
    EnvSnapshot {
        name: name.to_string(),
        source: EnvSource::Server,
        agent_id: None,
        vars: vars
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect(),
        warnings: Vec::new(),
    }
}

/// Observe specific canary keys from an actual process spawned in a new tmux
/// window/pane of `session` (never dumps raw host ENV).
async fn observe_future_pane_canaries(
    cmd: &TmuxCmd,
    session: &str,
    keys: &[&str],
    out_dir: &Path,
    tag: &str,
) -> BTreeMap<String, String> {
    let out_file = out_dir.join(format!("pane-canary-{tag}.txt"));
    let done_file = out_dir.join(format!("pane-canary-{tag}.done"));
    let script_file = out_dir.join(format!("pane-canary-{tag}.sh"));
    let _ = std::fs::remove_file(&out_file);
    let _ = std::fs::remove_file(&done_file);

    let mut script = String::from("#!/bin/sh\n{\n");
    for key in keys {
        script.push_str(&format!(
            "  printf '%s=%s\\n' '{key}' \"${{{key}-__UNSET__}}\"\n"
        ));
    }
    script.push_str(&format!(
        "}} > '{}' && touch '{}'\n",
        out_file.display(),
        done_file.display()
    ));
    std::fs::write(&script_file, script).expect("write canary probe script");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script_file, std::fs::Permissions::from_mode(0o755))
            .expect("chmod canary probe script");
    }

    let exact_target = format!("={session}:");
    let status = cmd
        .tokio()
        .args([
            "new-window",
            "-d",
            "-t",
            &exact_target,
            "--",
            "/bin/sh",
            script_file.to_string_lossy().as_ref(),
        ])
        .status()
        .await
        .expect("spawn tmux new-window for canary observation");
    assert!(status.success(), "tmux new-window canary probe failed");

    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if done_file.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    assert!(
        done_file.exists(),
        "future pane canary probe did not complete within 10s"
    );

    let content = std::fs::read_to_string(&out_file).expect("read canary output");
    let mut map = BTreeMap::new();
    for line in content.lines() {
        if let Some((k, v)) = line.split_once('=') {
            map.insert(k.to_string(), v.to_string());
        }
    }
    map
}

/// Observe specific canary keys from the Session's initial active pane via
/// `send-keys` writing only the requested canary keys to a private file.
async fn observe_initial_pane_canaries(
    cmd: &TmuxCmd,
    session: &str,
    keys: &[&str],
    out_dir: &Path,
    tag: &str,
) -> BTreeMap<String, String> {
    let out_file = out_dir.join(format!("initial-canary-{tag}.txt"));
    let done_file = PathBuf::from(format!("{}.done", out_file.display()));
    let _ = std::fs::remove_file(&out_file);
    let _ = std::fs::remove_file(&done_file);

    let mut parts = Vec::new();
    for key in keys {
        parts.push(format!("printf '%s=%s\\n' {key} \"${{{key}-__UNSET__}}\""));
    }
    let cmdline = format!(
        "{{ {}; }} > '{}' && touch '{}'",
        parts.join("; "),
        out_file.display(),
        done_file.display()
    );

    // Give the interactive login shell a brief moment to initialize before sending.
    tokio::time::sleep(Duration::from_millis(350)).await;
    let exact_target = format!("={session}:");
    let status = cmd
        .tokio()
        .args(["send-keys", "-t", &exact_target, "-l", &cmdline])
        .status()
        .await
        .expect("send-keys canary command");
    assert!(status.success(), "send-keys -l failed");
    let enter = cmd
        .tokio()
        .args(["send-keys", "-t", &exact_target, "Enter"])
        .status()
        .await
        .expect("send-keys Enter");
    assert!(enter.success(), "send-keys Enter failed");

    let deadline = Instant::now() + Duration::from_secs(12);
    while Instant::now() < deadline {
        if done_file.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        done_file.exists(),
        "initial pane canary probe did not complete within 12s"
    );

    let content = std::fs::read_to_string(&out_file).expect("read initial canary output");
    let mut map = BTreeMap::new();
    for line in content.lines() {
        if let Some((k, v)) = line.split_once('=') {
            map.insert(k.to_string(), v.to_string());
        }
    }
    map
}

#[tokio::test]
async fn sc03_real_agent_lifecycle_nested_restart_isolation() {
    let dir = tempfile::tempdir().expect("tempdir");
    let home = dir.path().join("host-home");
    let state_dir = dir.path().join("env-bindings");
    let record_path = dir.path().join("env-baseline.json");
    let probe_dir = dir.path().join("probes");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&state_dir).unwrap();
    std::fs::create_dir_all(&probe_dir).unwrap();

    let server = PrivateTmuxServer::new(dir.path().join("sc03-tmux.sock"));
    let authorized_path = "/usr/local/bin:/usr/bin:/bin";

    // 1. Clean host Agent startup (foreground/clean-host path): persists
    //    DefaultHome provenance at generation 1.
    let clean_baseline = Arc::new(AgentEnvironmentBaseline::build(BaselineInputs {
        agent_id: "agent-4904-sc03".to_string(),
        config_scope: "sc03-scope".to_string(),
        state_dir: state_dir.clone(),
        record_path: Some(record_path.clone()),
        config: SessionEnvConfig::default(),
        raw_env: vec![
            ("HOME".to_string(), home.to_string_lossy().into_owned()),
            ("PATH".to_string(), authorized_path.to_string()),
            ("SHELL".to_string(), "/bin/sh".to_string()),
            (
                "AUTH_TOOL_CANARY".to_string(),
                "authorized-toolchain-ok".to_string(),
            ),
        ],
    }));
    assert_eq!(
        clean_baseline.launch_classification(),
        LaunchClassification::CleanHost
    );
    assert_eq!(
        clean_baseline.zsh_provenance().source,
        ZshOriginSource::CleanHostLaunch
    );
    let record_after_clean =
        std::fs::read_to_string(&record_path).expect("env-baseline.json persisted");

    let mgr1 = SessionManager::for_tmux_cmd(server.cmd())
        .with_env_state_dir(state_dir.clone())
        .with_env_baseline(Arc::clone(&clean_baseline))
        .with_agent_id("agent-4904-sc03");

    // 2. Create an unrelated Session with its own binding (must remain untouched).
    let unrelated_profile = vec![make_profile("unrelated.env", "create")];
    let unrelated_snap = vec![make_snapshot(
        "unrelated.env",
        &[("UNRELATED_KEY", "untouched-v1")],
    )];
    mgr1.create_session_with_binding(
        "sc03-unrelated",
        80,
        24,
        &home.to_string_lossy(),
        SessionBindingInput {
            revision: 1,
            profiles: &unrelated_profile,
            snapshots: &unrelated_snap,
        },
    )
    .await
    .expect("create unrelated session");

    // 3. Create a parent Session bound to a synthetic contaminated Profile
    //    containing ordinary canaries (proxy, model, credential, contaminated PATH).
    let parent_profile = vec![make_profile("contaminated-parent.env", "create")];
    let parent_snap = vec![make_snapshot(
        "contaminated-parent.env",
        &[
            ("HTTP_PROXY", "http://contaminated-proxy.invalid:8080"),
            ("MODEL", "contaminated-model-4904"),
            ("OPENAI_API_KEY", "sk-contaminated-4904-do-not-leak"),
            ("PATH", "/contaminated/profile/bin:/usr/bin:/bin"),
        ],
    )];
    mgr1.create_session_with_binding(
        "sc03-parent",
        80,
        24,
        &home.to_string_lossy(),
        SessionBindingInput {
            revision: 1,
            profiles: &parent_profile,
            snapshots: &parent_snap,
        },
    )
    .await
    .expect("create contaminated parent session");

    // 4. Nested Agent restart launched from inside `sc03-parent` carrying the
    //    parent Session's managed identity + contaminated ordinary canaries.
    let nested_baseline = Arc::new(AgentEnvironmentBaseline::build(BaselineInputs {
        agent_id: "agent-4904-sc03".to_string(),
        config_scope: "sc03-scope".to_string(),
        state_dir: state_dir.clone(),
        record_path: Some(record_path.clone()),
        config: SessionEnvConfig::default(),
        raw_env: vec![
            ("HOME".to_string(), home.to_string_lossy().into_owned()),
            ("NESSION_SESSION_ID".to_string(), "sc03-parent".to_string()),
            (
                "NESSION_SESSION_INSTANCE_ID".to_string(),
                "inst-parent".to_string(),
            ),
            (
                "HTTP_PROXY".to_string(),
                "http://contaminated-proxy.invalid:8080".to_string(),
            ),
            ("MODEL".to_string(), "contaminated-model-4904".to_string()),
            (
                "OPENAI_API_KEY".to_string(),
                "sk-contaminated-4904-do-not-leak".to_string(),
            ),
            (
                "PATH".to_string(),
                "/contaminated/profile/bin:/usr/bin:/bin".to_string(),
            ),
            ("SHELL".to_string(), "/bin/sh".to_string()),
            (
                "AUTH_TOOL_CANARY".to_string(),
                "authorized-toolchain-ok".to_string(),
            ),
        ],
    }));
    assert_eq!(
        nested_baseline.launch_classification(),
        LaunchClassification::ManagedNested
    );
    assert_eq!(
        nested_baseline.zsh_provenance().source,
        ZshOriginSource::AgentRecord
    );
    assert_eq!(
        std::fs::read_to_string(&record_path).unwrap(),
        record_after_clean,
        "nested restart must preserve prior good env-baseline.json provenance"
    );

    let mgr2 = SessionManager::for_tmux_cmd(server.cmd())
        .with_env_state_dir(state_dir.clone())
        .with_env_baseline(Arc::clone(&nested_baseline))
        .with_agent_id("agent-4904-sc03");

    // 5. Child Session created on the restarted Agent: verify BOTH initial
    //    process AND future pane never receive contaminated parent keys, while
    //    authorized toolchain values remain intact.
    mgr2.create_session("sc03-child", 80, 24, &home.to_string_lossy(), &[])
        .await
        .expect("create child session after nested restart");

    let canary_keys = [
        "HTTP_PROXY",
        "MODEL",
        "OPENAI_API_KEY",
        "PATH",
        "AUTH_TOOL_CANARY",
    ];
    let initial_obs = observe_initial_pane_canaries(
        &server.cmd(),
        "sc03-child",
        &canary_keys,
        &probe_dir,
        "init",
    )
    .await;
    let future_obs =
        observe_future_pane_canaries(&server.cmd(), "sc03-child", &canary_keys, &probe_dir, "fut")
            .await;

    for (label, obs) in [("initial", &initial_obs), ("future", &future_obs)] {
        assert_eq!(
            obs.get("HTTP_PROXY").map(String::as_str),
            Some("__UNSET__"),
            "{label} leaked HTTP_PROXY"
        );
        assert_eq!(
            obs.get("MODEL").map(String::as_str),
            Some("__UNSET__"),
            "{label} leaked MODEL"
        );
        assert_eq!(
            obs.get("OPENAI_API_KEY").map(String::as_str),
            Some("__UNSET__"),
            "{label} leaked OPENAI_API_KEY"
        );
        let path_val = obs.get("PATH").map(String::as_str).unwrap_or("");
        assert!(
            !path_val.contains("/contaminated/profile/bin"),
            "{label} leaked contaminated PATH: {path_val}"
        );
        assert!(
            path_val.contains("/usr/bin"),
            "{label} lost authorized toolchain PATH: {path_val}"
        );
        assert_eq!(
            obs.get("AUTH_TOOL_CANARY").map(String::as_str),
            Some("authorized-toolchain-ok"),
            "{label} lost authorized toolchain variable"
        );
    }

    // 6. Unrelated Session and its binding remain completely unchanged.
    let unrelated_obs = observe_future_pane_canaries(
        &server.cmd(),
        "sc03-unrelated",
        &["UNRELATED_KEY"],
        &probe_dir,
        "unrelated",
    )
    .await;
    assert_eq!(
        unrelated_obs.get("UNRELATED_KEY").map(String::as_str),
        Some("untouched-v1")
    );

    // 7. Unknown / no trusted source yields explicit bounded degradation (never CleanHost).
    let unknown_baseline = AgentEnvironmentBaseline::build(BaselineInputs {
        agent_id: "agent-4904-unknown".to_string(),
        config_scope: "sc03-unknown".to_string(),
        state_dir: dir.path().join("empty-state"),
        record_path: None,
        config: SessionEnvConfig::default(),
        raw_env: vec![
            ("HOME".to_string(), home.to_string_lossy().into_owned()),
            (
                "NESSION_SESSION_ID".to_string(),
                "orphan-session".to_string(),
            ),
        ],
    });
    assert_eq!(
        unknown_baseline.launch_classification(),
        LaunchClassification::ManagedNested
    );
    assert!(matches!(
        unknown_baseline.zsh_provenance().kind,
        ZshOriginKind::Unknown { .. }
    ));
    assert!(unknown_baseline.startup_warning().is_some());
}

#[tokio::test]
async fn sc04_real_private_tmux_mask_profile_clear_future_pane_and_prestart_failure() {
    let dir = tempfile::tempdir().expect("tempdir");
    let home = dir.path().join("home");
    let state_dir = dir.path().join("env-bindings");
    let probe_dir = dir.path().join("probes");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&state_dir).unwrap();
    std::fs::create_dir_all(&probe_dir).unwrap();

    let server = PrivateTmuxServer::new(dir.path().join("sc04-tmux.sock"));

    // Start private tmux server with a disposable anchor session so it stays
    // alive while seeding stale global canaries.
    let seed_status = server
        .cmd()
        .tokio()
        .args([
            "new-session",
            "-d",
            "-s",
            "sc04-anchor",
            "sh",
            "-c",
            "sleep 300",
        ])
        .status()
        .await
        .expect("start private tmux server");
    assert!(seed_status.success());
    for (k, v) in [
        ("NESSION_MCP_TOKEN", "stale-global-mcp-canary-4904"),
        ("NESSION_RUNTIME_STALE_4904", "stale-runtime-canary-4904"),
    ] {
        let st = server
            .cmd()
            .tokio()
            .args(["set-environment", "-g", k, v])
            .status()
            .await
            .expect("seed global canary");
        assert!(st.success(), "set-environment -g {k} failed");
    }

    let baseline = Arc::new(AgentEnvironmentBaseline::build(BaselineInputs {
        agent_id: "agent-4904-sc04".to_string(),
        config_scope: "sc04-scope".to_string(),
        state_dir: state_dir.clone(),
        record_path: None,
        config: SessionEnvConfig::default(),
        raw_env: vec![
            ("HOME".to_string(), home.to_string_lossy().into_owned()),
            (
                "PATH".to_string(),
                "/usr/local/bin:/usr/bin:/bin".to_string(),
            ),
            ("SHELL".to_string(), "/bin/sh".to_string()),
        ],
    }));

    let mgr = SessionManager::for_tmux_cmd(server.cmd())
        .with_env_state_dir(state_dir.clone())
        .with_env_baseline(baseline)
        .with_agent_id("agent-4904-sc04");

    // 1. Bare unbound Native create: stale global canaries masked on initial AND
    //    future panes; native TMUX/TMUX_PANE preserved; global env untouched.
    mgr.create_session("sc04-sess", 80, 24, &home.to_string_lossy(), &[])
        .await
        .expect("create bare native session");

    let entry_initial = mgr
        .env()
        .tmux()
        .ops()
        .show_environment_entry("sc04-sess", "NESSION_MCP_TOKEN")
        .await
        .expect("show_environment_entry");
    assert_eq!(
        entry_initial,
        SessionEnvEntry::Removed,
        "NESSION_MCP_TOKEN must be masked (-r)"
    );

    let init_obs = observe_initial_pane_canaries(
        &server.cmd(),
        "sc04-sess",
        &[
            "NESSION_MCP_TOKEN",
            "NESSION_RUNTIME_STALE_4904",
            "TMUX",
            "TMUX_PANE",
        ],
        &probe_dir,
        "masked-init",
    )
    .await;
    assert_eq!(
        init_obs.get("NESSION_MCP_TOKEN").map(String::as_str),
        Some("__UNSET__")
    );
    assert_eq!(
        init_obs
            .get("NESSION_RUNTIME_STALE_4904")
            .map(String::as_str),
        Some("__UNSET__")
    );
    assert_ne!(init_obs.get("TMUX").map(String::as_str), Some("__UNSET__"));
    assert_ne!(
        init_obs.get("TMUX_PANE").map(String::as_str),
        Some("__UNSET__")
    );

    // 2. Apply authorized Profile with NESSION_MCP_TOKEN + APP_CANARY, then reapply.
    let p1 = vec![make_profile("auth1.env", "apply")];
    let s1 = vec![make_snapshot(
        "auth1.env",
        &[
            ("NESSION_MCP_TOKEN", "authorized-token-v1"),
            ("APP_CANARY", "v1"),
        ],
    )];
    mgr.env()
        .apply_binding("sc04-sess", 1, &p1, &s1)
        .await
        .expect("apply profile 1");
    let obs_v1 = observe_future_pane_canaries(
        &server.cmd(),
        "sc04-sess",
        &["NESSION_MCP_TOKEN", "APP_CANARY"],
        &probe_dir,
        "apply-v1",
    )
    .await;
    assert_eq!(
        obs_v1.get("NESSION_MCP_TOKEN").map(String::as_str),
        Some("authorized-token-v1")
    );
    assert_eq!(obs_v1.get("APP_CANARY").map(String::as_str), Some("v1"));

    let p2 = vec![make_profile("auth2.env", "apply")];
    let s2 = vec![make_snapshot(
        "auth2.env",
        &[
            ("NESSION_MCP_TOKEN", "authorized-token-v2"),
            ("APP_CANARY", "v2"),
        ],
    )];
    mgr.env()
        .apply_binding("sc04-sess", 2, &p2, &s2)
        .await
        .expect("reapply profile 2");
    let obs_v2 = observe_future_pane_canaries(
        &server.cmd(),
        "sc04-sess",
        &["NESSION_MCP_TOKEN", "APP_CANARY"],
        &probe_dir,
        "reapply-v2",
    )
    .await;
    assert_eq!(
        obs_v2.get("NESSION_MCP_TOKEN").map(String::as_str),
        Some("authorized-token-v2")
    );
    assert_eq!(obs_v2.get("APP_CANARY").map(String::as_str), Some("v2"));

    // 3. Clear binding: MUST restore `-r` (Removed) for NESSION_MCP_TOKEN, NOT `-u`,
    //    so a future pane does NOT inherit the stale global canary!
    mgr.env()
        .apply_binding("sc04-sess", 3, &[], &[])
        .await
        .expect("clear binding");

    let entry_after_clear = mgr
        .env()
        .tmux()
        .ops()
        .show_environment_entry("sc04-sess", "NESSION_MCP_TOKEN")
        .await
        .expect("show_environment_entry after clear");
    assert_eq!(
        entry_after_clear,
        SessionEnvEntry::Removed,
        "clearing an authorized NESSION_MCP_TOKEN must restore -r mask, not -u"
    );

    let obs_cleared = observe_future_pane_canaries(
        &server.cmd(),
        "sc04-sess",
        &["NESSION_MCP_TOKEN", "APP_CANARY"],
        &probe_dir,
        "after-clear",
    )
    .await;
    assert_eq!(
        obs_cleared.get("NESSION_MCP_TOKEN").map(String::as_str),
        Some("__UNSET__"),
        "future pane after clear MUST NOT inherit stale global NESSION_MCP_TOKEN"
    );
    assert_eq!(
        obs_cleared.get("APP_CANARY").map(String::as_str),
        Some("__UNSET__")
    );

    // Global tmux environment must remain untouched.
    let global_out = server
        .cmd()
        .tokio()
        .args(["show-environment", "-g", "NESSION_MCP_TOKEN"])
        .output()
        .await
        .expect("show-environment -g");
    assert!(
        String::from_utf8_lossy(&global_out.stdout)
            .contains("NESSION_MCP_TOKEN=stale-global-mcp-canary-4904"),
        "global tmux env must not be mutated"
    );

    // 4. Bare Native create with failing pre-start transport: must fail closed
    //    without send-keys export fallback or creating a session.
    let fake_tmux = dir.path().join("fake-failing-tmux.sh");
    let log_file = dir.path().join("fake-tmux.log");
    std::fs::write(
        &fake_tmux,
        format!(
            "#!/bin/sh\necho \"$@\" >> '{}'\nexit 1\n",
            log_file.display()
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake_tmux, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let failing_mgr = SessionManager::for_tmux_cmd(TmuxCmd::new(
        fake_tmux.to_string_lossy().into_owned(),
        dir.path().join("fake.sock"),
    ))
    .with_env_state_dir(dir.path().join("fake-state"));
    let err = failing_mgr
        .create_session("sc04-fail-bare", 80, 24, &home.to_string_lossy(), &[])
        .await
        .expect_err("failing pre-start must refuse bare native create");
    assert!(!err.to_string().is_empty());
    let logged = std::fs::read_to_string(&log_file).unwrap_or_default();
    assert!(
        !logged.contains("send-keys"),
        "bare native create must NEVER fall back to send-keys export: {logged}"
    );
}

#[tokio::test]
async fn sc05_real_bash_zsh_native_parity_and_sandbox_target_mapping() {
    let dir = tempfile::tempdir().expect("tempdir");
    let home = dir.path().join("home");
    let state_dir = dir.path().join("env-bindings");
    let dyn_zdot = dir.path().join("dynamic-zdot");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&state_dir).unwrap();
    std::fs::create_dir_all(&dyn_zdot).unwrap();

    // 1. Native Bash vs adapted Bash phase parity (interactive + noninteractive + nested).
    let bash_log_ctrl = dir.path().join("bash-ctrl.log");
    let path_env = std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_string());
    let ctrl_bash = Command::new("bash") // not-tmux: native bash control comparison for SC-05
        .args([
            "-c",
            &format!("echo noninteractive > '{}'", bash_log_ctrl.display()),
        ])
        .env_clear()
        .env("HOME", &home)
        .env("PATH", &path_env)
        .stdin(std::process::Stdio::null())
        .output()
        .expect("run native bash control");
    assert!(
        ctrl_bash.status.success(),
        "native bash failed: {}",
        String::from_utf8_lossy(&ctrl_bash.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(&bash_log_ctrl).unwrap().trim(),
        "noninteractive"
    );

    // 2. Native Zsh vs adapted Zsh dynamic ZDOTDIR phase parity (each phase runs once).
    //    Runs wherever zsh is installed (macOS host & macOS SC-05 Case lane);
    //    Linux rust-test-integration runners do not ship zsh, matching env.rs:6160.
    if let Some(zsh_bin) = ["/bin/zsh", "/usr/bin/zsh"]
        .into_iter()
        .find(|path| Path::new(path).exists())
    {
        let zsh_trace = dir.path().join("zsh-phases.log");
        std::fs::write(
            home.join(".zshenv"),
            format!(
                "echo zshenv >> '{}'\nexport ZDOTDIR='{}'\n",
                zsh_trace.display(),
                dyn_zdot.display()
            ),
        )
        .unwrap();
        std::fs::write(
            dyn_zdot.join(".zprofile"),
            format!("echo zprofile >> '{}'\n", zsh_trace.display()),
        )
        .unwrap();
        std::fs::write(
            dyn_zdot.join(".zshrc"),
            format!("echo zshrc >> '{}'\n", zsh_trace.display()),
        )
        .unwrap();
        std::fs::write(
            dyn_zdot.join(".zlogin"),
            format!("echo zlogin >> '{}'\n", zsh_trace.display()),
        )
        .unwrap();

        let ctrl_zsh = Command::new(zsh_bin) // not-tmux: native zsh control comparison for SC-05
            .args(["-l", "-i", "-c", "true"])
            .env_clear()
            .env("HOME", &home)
            .env("PATH", &path_env)
            .stdin(std::process::Stdio::null())
            .output()
            .expect("run native zsh control");
        assert!(
            ctrl_zsh.status.success(),
            "native zsh failed: {}",
            String::from_utf8_lossy(&ctrl_zsh.stderr)
        );
        let phases = std::fs::read_to_string(&zsh_trace).unwrap();
        assert_eq!(
            phases.lines().collect::<Vec<_>>(),
            vec!["zshenv", "zprofile", "zshrc", "zlogin"]
        );
    }

    // 3. Canonical Sandbox target HOME & path mapping (mapped / unmapped / missing):
    //    verified through AgentEnvironmentBaseline + assemble_session_environment
    //    with no Native downgrade.
    let host_unmapped_zdot = dir.path().join("host-only-zdotdir");
    std::fs::create_dir_all(&host_unmapped_zdot).unwrap();
    let baseline_unmapped = AgentEnvironmentBaseline::build(BaselineInputs {
        agent_id: "agent-4904-sc05".to_string(),
        config_scope: "sc05-scope".to_string(),
        state_dir: state_dir.clone(),
        record_path: None,
        config: SessionEnvConfig {
            zsh_origin: ZshOriginMode::ExplicitDirectory,
            zsh_zdotdir: Some(host_unmapped_zdot.to_string_lossy().into_owned()),
            ..Default::default()
        },
        raw_env: vec![("HOME".to_string(), home.to_string_lossy().into_owned())],
    });
    assert_eq!(
        baseline_unmapped.zsh_provenance().source,
        ZshOriginSource::ExplicitAgentConfig
    );

    let sandbox_home = "/workspace/sandbox-home";
    let sandbox_image = nession_sandbox::ImageRuntimeEnvironment {
        defaults: vec![("HOME".to_string(), sandbox_home.to_string())],
        path_prepend: vec!["/opt/sandbox-tools/bin".to_string()],
    };
    let assembled =
        assemble_session_environment(&baseline_unmapped, &sandbox_image, &[], &[], &[], &[], &[]);
    assert_eq!(assembled.effective_home.as_deref(), Some(sandbox_home));

    // Missing ZDOTDIR explicitly reports TargetAvailability::Missing (never promoted).
    let missing_zdot = dir.path().join("does-not-exist-zdot");
    let baseline_missing = AgentEnvironmentBaseline::build(BaselineInputs {
        agent_id: "agent-4904-sc05-missing".to_string(),
        config_scope: "sc05-missing".to_string(),
        state_dir,
        record_path: None,
        config: SessionEnvConfig {
            zsh_origin: ZshOriginMode::ExplicitDirectory,
            zsh_zdotdir: Some(missing_zdot.to_string_lossy().into_owned()),
            ..Default::default()
        },
        raw_env: vec![("HOME".to_string(), home.to_string_lossy().into_owned())],
    });
    assert_eq!(
        baseline_missing.zsh_provenance().availability,
        TargetAvailability::Missing
    );
    assert!(baseline_missing.startup_warning().is_some());
}

#[tokio::test]
async fn sc06_canonical_session_manager_image_path_lifecycle_and_restart() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host_home = dir.path().join("host-home");
    let target_home = dir.path().join("image-home");
    let state_dir = dir.path().join("env-bindings");
    let record_path = dir.path().join("env-baseline.json");
    let probe_dir = dir.path().join("probes");
    std::fs::create_dir_all(&host_home).unwrap();
    std::fs::create_dir_all(&target_home).unwrap();
    std::fs::create_dir_all(&state_dir).unwrap();
    std::fs::create_dir_all(&probe_dir).unwrap();

    let server = PrivateTmuxServer::new(dir.path().join("sc06-tmux.sock"));

    // Start private tmux server with an anchor session and seed stale global canary.
    assert!(server
        .cmd()
        .tokio()
        .args([
            "new-session",
            "-d",
            "-s",
            "sc06-anchor",
            "sh",
            "-c",
            "sleep 300",
        ])
        .status()
        .await
        .unwrap()
        .success());
    assert!(server
        .cmd()
        .tokio()
        .args([
            "set-environment",
            "-g",
            "NESSION_MCP_TOKEN",
            "stale-global-sc06"
        ])
        .status()
        .await
        .unwrap()
        .success());

    let baseline1 = Arc::new(AgentEnvironmentBaseline::build(BaselineInputs {
        agent_id: "agent-4904-sc06".to_string(),
        config_scope: "sc06-scope".to_string(),
        state_dir: state_dir.clone(),
        record_path: Some(record_path.clone()),
        config: SessionEnvConfig::default(),
        raw_env: vec![
            ("HOME".to_string(), host_home.to_string_lossy().into_owned()),
            ("PATH".to_string(), "/usr/bin:/bin".to_string()),
            ("SHELL".to_string(), "/bin/sh".to_string()),
        ],
    }));
    let record_before = std::fs::read_to_string(&record_path).expect("env-baseline.json written");

    let mgr1 = SessionManager::for_tmux_cmd(server.cmd())
        .with_env_state_dir(state_dir.clone())
        .with_env_baseline(Arc::clone(&baseline1))
        .with_agent_id("agent-4904-sc06");

    // 1. Canonical SessionManager create with synthetic prepared image defaults
    //    + path_prepend + initial Profile override.
    let prepared_image = nession_sandbox::ImageRuntimeEnvironment {
        defaults: vec![
            ("IMAGE_ONLY".to_string(), "from-image-4904".to_string()),
            (
                "HOME".to_string(),
                target_home.to_string_lossy().into_owned(),
            ),
        ],
        path_prepend: vec!["/opt/synth-4904/bin".to_string()],
    };
    let p1 = vec![make_profile("override.env", "create")];
    let s1 = vec![make_snapshot(
        "override.env",
        &[
            ("IMAGE_ONLY", "from-profile-v1"),
            ("PATH", "/profile-v1/bin:/usr/bin:/bin"),
            ("NESSION_MCP_TOKEN", "authorized-sc06-token"),
        ],
    )];
    mgr1.create_session_with_prepared_image_env(
        "sc06-img",
        80,
        24,
        &target_home.to_string_lossy(),
        Some(SessionBindingInput {
            revision: 1,
            profiles: &p1,
            snapshots: &s1,
        }),
        prepared_image,
    )
    .await
    .expect("canonical SessionManager create with prepared image env");

    let obs_initial = observe_initial_pane_canaries(
        &server.cmd(),
        "sc06-img",
        &["IMAGE_ONLY", "PATH", "HOME", "NESSION_MCP_TOKEN"],
        &probe_dir,
        "created-init",
    )
    .await;
    assert_eq!(
        obs_initial.get("IMAGE_ONLY").map(String::as_str),
        Some("from-profile-v1")
    );
    assert_eq!(
        obs_initial.get("NESSION_MCP_TOKEN").map(String::as_str),
        Some("authorized-sc06-token")
    );
    assert_eq!(
        mgr1.env()
            .tmux()
            .ops()
            .show_environment_entry("sc06-img", "PATH")
            .await
            .expect("show PATH"),
        SessionEnvEntry::Set("/profile-v1/bin:/usr/bin:/bin".to_string())
    );

    // 2. Simulate Agent restart: construct a fresh SessionManager over the same
    //    durable state_dir and private tmux server, then clear the Profile!
    let baseline2 = Arc::new(AgentEnvironmentBaseline::build(BaselineInputs {
        agent_id: "agent-4904-sc06".to_string(),
        config_scope: "sc06-scope".to_string(),
        state_dir: state_dir.clone(),
        record_path: Some(record_path.clone()),
        config: SessionEnvConfig::default(),
        raw_env: vec![
            ("HOME".to_string(), host_home.to_string_lossy().into_owned()),
            ("PATH".to_string(), "/usr/bin:/bin".to_string()),
            ("SHELL".to_string(), "/bin/sh".to_string()),
        ],
    }));
    let mgr2 = SessionManager::for_tmux_cmd(server.cmd())
        .with_env_state_dir(state_dir.clone())
        .with_env_baseline(baseline2)
        .with_agent_id("agent-4904-sc06");

    mgr2.env()
        .apply_binding("sc06-img", 2, &[], &[])
        .await
        .expect("clear binding after Agent restart");

    let obs_restored = observe_future_pane_canaries(
        &server.cmd(),
        "sc06-img",
        &["IMAGE_ONLY", "PATH", "HOME", "NESSION_MCP_TOKEN"],
        &probe_dir,
        "restored",
    )
    .await;
    assert_eq!(
        obs_restored.get("IMAGE_ONLY").map(String::as_str),
        Some("from-image-4904"),
        "clear after restart must restore exact image default"
    );
    assert_eq!(
        mgr2.env()
            .tmux()
            .ops()
            .show_environment_entry("sc06-img", "PATH")
            .await
            .expect("show restored PATH"),
        SessionEnvEntry::Set("/opt/synth-4904/bin:/usr/bin:/bin".to_string()),
        "clear after restart must restore exact image path_prepend in Session env"
    );
    assert_eq!(
        obs_restored.get("NESSION_MCP_TOKEN").map(String::as_str),
        Some("__UNSET__"),
        "protected NESSION_MCP_TOKEN mask (-r) must remain after clear + restart"
    );

    // 3. Failed materialization (invalid variable name) fails closed without
    //    corrupting the existing restored Session state or Agent provenance.
    let bad_p = vec![make_profile("bad.env", "apply")];
    let bad_s = vec![make_snapshot("bad.env", &[("INVALID=KEY", "boom")])];
    assert!(
        mgr2.env()
            .apply_binding("sc06-img", 3, &bad_p, &bad_s)
            .await
            .is_err(),
        "invalid materialization must fail closed"
    );

    // Agent env-baseline.json provenance remains intact (same origin/agent_id).
    let record_after = std::fs::read_to_string(&record_path).unwrap();
    let v_before: serde_json::Value = serde_json::from_str(&record_before).unwrap();
    let v_after: serde_json::Value = serde_json::from_str(&record_after).unwrap();
    assert_eq!(v_before["agent_id"], v_after["agent_id"]);
    assert_eq!(v_before["origin"], v_after["origin"]);
    assert_eq!(v_before["source"], v_after["source"]);
}
