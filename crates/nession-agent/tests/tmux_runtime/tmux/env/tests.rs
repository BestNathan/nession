use crate::test_support::TestSession;
use nession_agent::tmux::manager::{SessionBindingInput, SessionManager};
use nession_agent::tmux::ops::TmuxDep;
use std::collections::BTreeMap;
fn snapshot(name: &str, vars: &[(&str, &str)]) -> EnvSnapshot {
    EnvSnapshot {
        name: name.to_string(),
        source: EnvSource::Server,
        agent_id: None,
        vars: vars
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        warnings: Vec::new(),
    }
}
fn profile_ref(name: &str) -> SessionEnvProfile {
    SessionEnvProfile {
        profile: EnvFileRef {
            name: name.to_string(),
            source: EnvSource::Server,
            agent_id: None,
        },
        phase: "attach".to_string(),
        content_hash: None,
    }
}
/// A manager whose inherited zsh selection is stated explicitly.
///
/// This is the canonical producer's input. Production reads it from the
/// Agent process environment; a parallel test must not mutate that
/// environment, or an unrelated test's shell resolution changes.
fn zsh_manager(state_dir: &Path, zdotdir: Option<&str>, user_zdotdir: Option<&str>) -> EnvManager {
    EnvManager::new(state_dir.to_path_buf()).with_inherited_shell_environment(
        InheritedShellEnvironment {
            zdotdir: zdotdir.map(str::to_string),
            user_zdotdir: user_zdotdir.map(str::to_string),
        },
    )
}
fn path_string(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}
async fn installed_adapter(mgr: &EnvManager, session: &str) -> PathBuf {
    let adapter = mgr.install_shell_adapter(session, Some("/bin/zsh")).await;
    assert!(adapter.supported, "{:?}", adapter.reason);
    mgr.session_dir(session).join("shell").join("zsh")
}
#[cfg(unix)]
fn zsh_binary() -> Option<&'static str> {
    ["/bin/zsh", "/usr/bin/zsh"]
        .into_iter()
        .find(|path| Path::new(path).exists())
}
/// The pre-fix generated `.zshenv`: it trusted the inherited user marker
/// and would source another Session's adapter recursively. Used to build a
/// realistic legacy repair fixture.
#[cfg(unix)]
const OLD_ZSH_ZSHENV: &str = r#"# Nession Session-local zsh adapter (#170 Phase B).
__nession_session_zdotdir="${ZDOTDIR:-$HOME}"
__nession_user_zdotdir="${NESSION_RUNTIME_USER_ZDOTDIR:-$HOME}"
if [ -r "${__nession_user_zdotdir}/.zshenv" ]; then
  . "${__nession_user_zdotdir}/.zshenv"
fi
ZDOTDIR="$__nession_session_zdotdir"
export ZDOTDIR
"#;
#[cfg(unix)]
async fn tmux_available() -> bool {
    nession_agent::tmux::cmd::global()
        .tokio()
        .arg("-V")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .await
        .is_ok_and(|status| status.success())
}
#[cfg(unix)]
async fn create_real_session(
    mgr: &EnvManager,
    name: &str,
    adapter: &ShellAdapter,
    home: &Path,
    shell: &str,
) {
    let mut env = adapter.env.clone();
    env.push(("HOME".to_string(), path_string(home)));
    env.push((
        "PATH".to_string(),
        std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_string()),
    ));
    env.push(("SHELL".to_string(), shell.to_string()));
    let command = if adapter.command.is_empty() {
        vec![shell.to_string(), "-l".to_string(), "-i".to_string()]
    } else {
        adapter.command.clone()
    };
    mgr.tmux()
        .ops()
        .new_session(&nession_tmux::ops::NewSession {
            name: name.to_string(),
            working_dir: "/tmp".to_string(),
            width: 80,
            height: 24,
            env,
            command,
        })
        .await
        .expect("tmux creates the fixture Session");
}
#[cfg(unix)]
async fn wait_for_pane_text(mgr: &EnvManager, session: &str, marker: &str) -> String {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut last_text = String::new();
    loop {
        if let Ok(Some((captured, _, _))) =
            nession_agent::tmux::util::capture_scrollback(mgr.tmux(), session, 400).await
        {
            last_text = String::from_utf8_lossy(&captured).into_owned();
            if last_text.contains(marker) {
                return last_text;
            }
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the pane never showed {marker}: {last_text}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}
#[cfg(unix)]
async fn tmux_environment(mgr: &EnvManager, session: &str) -> BTreeMap<String, String> {
    mgr.tmux()
        .ops()
        .environment(session)
        .await
        .expect("tmux answers the Session environment")
        .into_iter()
        .collect()
}
#[cfg(unix)]
fn tmux_global_environment() -> String {
    let output = nession_agent::tmux::cmd::global()
        .std()
        .args(["show-environment", "-g"])
        .output()
        .expect("tmux answers the global environment");
    String::from_utf8_lossy(&output.stdout).into_owned()
}
#[cfg(unix)]
fn fixture_home(dir: &Path) -> PathBuf {
    let home = dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join(".zshrc"), "export NESSION_USER_VAR=kept\n").unwrap();
    home
}

use nession_agent::tmux::env::*;
use nession_protocol::contracts::env::v1::{EnvFileRef, EnvSnapshot, EnvSource, SessionEnvProfile};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[cfg(unix)]
#[tokio::test]
async fn mcp_token_profile_materializes_in_real_tmux_without_spoofing_identity() {
    if !nession_agent::tmux::cmd::global()
        .std()
        .arg("-V")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
    {
        eprintln!("tmux not available, skipping");
        return;
    }
    let manager = nession_agent::tmux::manager::SessionManager::new();
    let session = crate::test_support::TestSession::new("mcp-token-profile");
    manager
        .create_session(session.name(), 80, 24, "/tmp", &[])
        .await
        .expect("create real tmux Session");
    let instance = manager
        .session_instance_id(session.name())
        .await
        .expect("original instance identity");
    let snapshots = vec![snapshot(
        "mcp.env",
        &[
            ("NESSION_MCP_TOKEN", "fixture-token"),
            ("NESSION_RUNTIME_SESSION_INSTANCE_ID", "forged"),
        ],
    )];
    let profiles = profiles_from_snapshots(&snapshots, "attach");
    let outcome = manager
        .env()
        .apply_binding(session.name(), 1, &profiles, &snapshots)
        .await
        .expect("apply authorized credential profile");

    assert!(
        outcome
            .warnings
            .iter()
            .any(|warning| { warning.contains("NESSION_RUNTIME_SESSION_INSTANCE_ID") }),
        "forged runtime identity must be refused"
    );
    assert_eq!(
        manager
            .get_session_env(session.name(), "NESSION_MCP_TOKEN")
            .await
            .expect("observable tmux environment")
            .as_deref(),
        Some("fixture-token")
    );
    assert_eq!(
        manager
            .session_instance_id(session.name())
            .await
            .expect("identity remains anchored"),
        instance
    );
    manager
        .kill_session(session.name())
        .await
        .expect("cleanup tmux Session");
}

/// A Session created from a contaminated launch environment receives its
/// own adapter as ZDOTDIR, never A's adapter as its user baseline.
#[cfg(unix)]
#[tokio::test]
async fn zsh_session_isolation_creation_from_contaminated_provenance_uses_the_own_adapter() {
    let Some(shell) = zsh_binary() else {
        eprintln!("zsh not available on this host; skipping");
        return;
    };
    if !tmux_available().await {
        eprintln!("tmux not available, skipping");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    let home = fixture_home(dir.path());

    // The Agent was launched from Session A, so it inherited A's adapter.
    let a = zsh_manager(&state, None, None);
    let a_adapter = path_string(&installed_adapter(&a, "Test").await);

    // Session B is composed from that contaminated environment through
    // the canonical producer.
    let b = zsh_manager(&state, Some(&a_adapter), Some(&a_adapter));
    let adapter_b = b.install_shell_adapter("bbc-spec", Some(shell)).await;
    assert!(adapter_b.supported, "{:?}", adapter_b.reason);
    assert!(
        adapter_b.warning.is_some(),
        "the degraded original is reported"
    );

    let session = TestSession::new("4605-create");
    create_real_session(&b, session.name(), &adapter_b, &home, shell).await;

    let env = tmux_environment(&b, session.name()).await;
    let own_adapter = path_string(&b.session_dir("bbc-spec").join("shell").join("zsh"));
    assert_eq!(
        env.get("ZDOTDIR").map(String::as_str),
        Some(own_adapter.as_str()),
        "the Session must select its own generated adapter"
    );
    assert!(
        !env.contains_key(USER_ZDOTDIR_VAR),
        "another Session's adapter must never be materialized as the user baseline"
    );

    b.tmux()
        .ops()
        .send_keys(session.name(), "echo \"B:$NESSION_USER_VAR\"")
        .await
        .expect("the test can ask the shell");
    let text = wait_for_pane_text(&b, session.name(), "B:kept").await;
    assert!(
        !text.contains("recursion") && !text.contains("job table full"),
        "the Session shell recursed: {text}"
    );
    assert!(
        a.session_dir("Test")
            .join("shell")
            .join("zsh")
            .join(ZSH_ADAPTER_MARKER_FILE)
            .is_file(),
        "creating B must not modify A's adapter"
    );
}

/// Repairing a contaminated Session rewrites its generated adapter and
/// owned tmux shell controls, leaves Session A, the global environment,
/// identities and live panes intact, and is idempotent.
#[cfg(unix)]
#[tokio::test]
async fn zsh_session_isolation_repair_preserves_other_sessions_and_is_idempotent() {
    let Some(shell) = zsh_binary() else {
        eprintln!("zsh not available on this host; skipping");
        return;
    };
    if !tmux_available().await {
        eprintln!("tmux not available, skipping");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    let home = fixture_home(dir.path());

    // Session A: a healthy Session whose binding must survive B's repair.
    let a = zsh_manager(&state, None, None);
    let session_a = TestSession::new("4605-a");
    let adapter_a = a.install_shell_adapter(session_a.name(), Some(shell)).await;
    assert!(adapter_a.supported, "{:?}", adapter_a.reason);
    create_real_session(&a, session_a.name(), &adapter_a, &home, shell).await;
    a.tmux()
        .ops()
        .set_option(session_a.name(), "@nession_instance_id", "fixture-a")
        .await
        .unwrap();
    let profiles_a = vec![profile_ref("a.env")];
    let snapshots_a = vec![snapshot("a.env", &[("A_ONLY", "a")])];
    let overlay_a = EnvManager::merge_snapshots(&snapshots_a).unwrap();
    a.record_created_binding(
        session_a.name(),
        5,
        &profiles_a,
        &overlay_a,
        BTreeMap::new(),
        &adapter_a,
    )
    .await
    .unwrap();
    a.apply_binding(session_a.name(), 5, &profiles_a, &snapshots_a)
        .await
        .expect("A's own binding applies");

    // Session B: created from the contaminated launch environment, then
    // damaged the way a pre-fix Agent left it.
    let a_adapter = path_string(&a.session_dir(session_a.name()).join("shell").join("zsh"));
    let b = zsh_manager(&state, Some(&a_adapter), Some(&a_adapter));
    let session_b = TestSession::new("4605-b");
    let adapter_b = b.install_shell_adapter(session_b.name(), Some(shell)).await;
    assert!(adapter_b.supported, "{:?}", adapter_b.reason);
    create_real_session(&b, session_b.name(), &adapter_b, &home, shell).await;
    b.tmux()
        .ops()
        .set_option(session_b.name(), "@nession_instance_id", "fixture-b")
        .await
        .unwrap();
    let profiles_b = vec![profile_ref("b.env")];
    let snapshots_b = vec![snapshot("b.env", &[("B_ONLY", "one")])];
    let overlay_b = EnvManager::merge_snapshots(&snapshots_b).unwrap();
    b.record_created_binding(
        session_b.name(),
        1,
        &profiles_b,
        &overlay_b,
        BTreeMap::new(),
        &adapter_b,
    )
    .await
    .unwrap();
    let b_adapter_dir = b.session_dir(session_b.name()).join("shell").join("zsh");
    std::fs::write(b_adapter_dir.join(".zshenv"), OLD_ZSH_ZSHENV).unwrap();
    std::fs::remove_file(b_adapter_dir.join(ZSH_ADAPTER_MARKER_FILE)).unwrap();
    b.tmux()
        .ops()
        .set_environment(session_b.name(), USER_ZDOTDIR_VAR, &a_adapter)
        .await
        .expect("the contaminated marker is installed");
    // The legacy marker is stale-managed here and must be removed; a
    // normal user credential on the same Session must survive.
    b.tmux()
        .ops()
        .set_environment(session_b.name(), LEGACY_USER_ZDOTDIR_VAR, &a_adapter)
        .await
        .unwrap();
    b.tmux()
        .ops()
        .set_environment(session_b.name(), "NESSION_MCP_TOKEN", "fixture-token")
        .await
        .unwrap();
    // A genuinely custom legacy marker on the other Session is legitimate
    // and must remain part of that Session's preserved environment.
    a.tmux()
        .ops()
        .set_environment(
            session_a.name(),
            LEGACY_USER_ZDOTDIR_VAR,
            "/opt/legacy-custom-zsh",
        )
        .await
        .unwrap();

    // Evidence that must not change.
    let a_dir = a.session_dir(session_a.name()).join("shell").join("zsh");
    let a_env_before = tmux_environment(&a, session_a.name()).await;
    let a_files_before = std::fs::read_to_string(a_dir.join(".zshenv")).unwrap();
    let a_state_before =
        std::fs::read_to_string(a.session_dir(session_a.name()).join(BINDING_STATE_FILE)).unwrap();
    let global_before = tmux_global_environment();
    let our_sessions = [session_a.name(), session_b.name()];
    let panes_before: Vec<_> = b
        .tmux()
        .ops()
        .list_panes()
        .await
        .unwrap()
        .into_iter()
        .filter(|pane| our_sessions.contains(&pane.session_name.as_str()))
        .collect();
    assert_eq!(panes_before.len(), 2, "both fixture Sessions have one pane");

    let snapshots_b2 = vec![snapshot("b.env", &[("B_ONLY", "two")])];
    let outcome = b
        .apply_binding(session_b.name(), 2, &profiles_b, &snapshots_b2)
        .await
        .expect("the repair applies");
    assert!(
        outcome
            .warnings
            .iter()
            .any(|warning| warning.contains("zsh adapter") && warning.contains("repaired")),
        "the repair outcome is reported: {:?}",
        outcome.warnings
    );

    let repaired = std::fs::read_to_string(b_adapter_dir.join(".zshenv")).unwrap();
    assert!(
        repaired.contains("__nession_is_managed_zdotdir"),
        "the legacy generated adapter is rewritten with the guarded template"
    );
    assert!(
        b_adapter_dir.join(ZSH_ADAPTER_MARKER_FILE).is_file(),
        "the repaired adapter carries the managed marker"
    );
    let b_env_after = tmux_environment(&b, session_b.name()).await;
    let b_adapter_string = path_string(&b_adapter_dir);
    assert_eq!(
        b_env_after.get("ZDOTDIR").map(String::as_str),
        Some(b_adapter_string.as_str())
    );
    assert!(
        !b_env_after.contains_key(USER_ZDOTDIR_VAR),
        "a managed marker is removed when no validated original exists"
    );
    assert!(
        !b_env_after.contains_key(LEGACY_USER_ZDOTDIR_VAR),
        "a stale managed legacy marker is repaired"
    );
    assert_eq!(
        b_env_after.get("NESSION_MCP_TOKEN").map(String::as_str),
        Some("fixture-token"),
        "an ordinary Session credential is not a shell control"
    );
    assert_eq!(b_env_after.get("B_ONLY").map(String::as_str), Some("two"));

    // Session A, its binding record, the global environment, identities
    // and every live pane remain exactly as they were.
    assert_eq!(tmux_environment(&a, session_a.name()).await, a_env_before);
    assert_eq!(
        std::fs::read_to_string(a_dir.join(".zshenv")).unwrap(),
        a_files_before
    );
    assert_eq!(
        std::fs::read_to_string(a.session_dir(session_a.name()).join(BINDING_STATE_FILE)).unwrap(),
        a_state_before
    );
    let a_observed = a
        .observe(session_a.name())
        .await
        .expect("A remains observable");
    assert_eq!(a_observed.applied_revision, 5);
    assert!(a_observed
        .profiles
        .iter()
        .any(|profile| profile.name == "a.env"));
    assert_eq!(tmux_global_environment(), global_before);
    assert_eq!(
        b.tmux()
            .ops()
            .show_option(session_a.name(), "@nession_instance_id")
            .await
            .unwrap()
            .as_deref(),
        Some("fixture-a")
    );
    assert_eq!(
        b.tmux()
            .ops()
            .show_option(session_b.name(), "@nession_instance_id")
            .await
            .unwrap()
            .as_deref(),
        Some("fixture-b")
    );
    let panes_after = b.tmux().ops().list_panes().await.unwrap();
    for pane in &panes_before {
        assert!(
            panes_after
                .iter()
                .any(|after| after.pane_id == pane.pane_id
                    && after.session_name == pane.session_name),
            "a live pane was destroyed by the repair: {}",
            pane.pane_id
        );
    }

    // A repeated recovery writes nothing and does not report a repair.
    let snapshots_b3 = vec![snapshot("b.env", &[("B_ONLY", "three")])];
    let outcome = b
        .apply_binding(session_b.name(), 3, &profiles_b, &snapshots_b3)
        .await
        .expect("the repeated apply succeeds");
    assert!(
        !outcome
            .warnings
            .iter()
            .any(|warning| warning.contains("zsh adapter")),
        "a converged adapter must not report another repair: {:?}",
        outcome.warnings
    );

    // Clearing the whole binding still leaves the Session's own shell
    // controls intact and reports no repair.
    let cleared = b
        .apply_binding(session_b.name(), 4, &[], &[])
        .await
        .expect("clearing the binding converges");
    assert!(
        !cleared
            .warnings
            .iter()
            .any(|warning| warning.contains("zsh adapter")),
        "{:?}",
        cleared.warnings
    );
    let b_env_cleared = tmux_environment(&b, session_b.name()).await;
    assert!(!b_env_cleared.contains_key("B_ONLY"));
    assert_eq!(
        b_env_cleared.get("ZDOTDIR").map(String::as_str),
        Some(b_adapter_string.as_str())
    );

    // A new pane picks up the repaired environment and the user's own
    // configuration, without a recursion.
    let window = b
        .tmux()
        .ops()
        .new_window(&nession_tmux::ops::NewWindow {
            session_name: session_b.name().to_string(),
            name: "repaired".to_string(),
            working_dir: "/tmp".to_string(),
            env: Vec::new(),
            command: vec![shell.to_string(), "-l".to_string(), "-i".to_string()],
        })
        .await
        .expect("a new pane starts in the repaired Session");
    b.tmux()
        .ops()
        .select_window(&window.window_id)
        .await
        .unwrap();
    b.tmux()
        .ops()
        .send_keys(session_b.name(), "echo \"NEWPANE:$NESSION_USER_VAR\"")
        .await
        .unwrap();
    let text = wait_for_pane_text(&b, session_b.name(), "NEWPANE:kept").await;
    assert!(
        !text.contains("recursion") && !text.contains("job table full"),
        "the repaired Session's new pane recursed: {text}"
    );
}

/// An Agent restart repairs recorded adapters through the startup pass,
/// without touching healthy Sessions or needing a binding operation.
#[cfg(unix)]
#[tokio::test]
async fn zsh_session_isolation_agent_restart_repairs_recorded_adapters() {
    let Some(shell) = zsh_binary() else {
        eprintln!("zsh not available on this host; skipping");
        return;
    };
    if !tmux_available().await {
        eprintln!("tmux not available, skipping");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    let home = fixture_home(dir.path());

    let a = zsh_manager(&state, None, None);
    let session_a = TestSession::new("4605-restart-a");
    let adapter_a = a.install_shell_adapter(session_a.name(), Some(shell)).await;
    create_real_session(&a, session_a.name(), &adapter_a, &home, shell).await;
    a.record_created_binding(
        session_a.name(),
        1,
        &[],
        &EffectiveOverlay::default(),
        BTreeMap::new(),
        &adapter_a,
    )
    .await
    .unwrap();

    let b = zsh_manager(&state, None, None);
    let session_b = TestSession::new("4605-restart-b");
    let adapter_b = b.install_shell_adapter(session_b.name(), Some(shell)).await;
    create_real_session(&b, session_b.name(), &adapter_b, &home, shell).await;
    b.record_created_binding(
        session_b.name(),
        1,
        &[],
        &EffectiveOverlay::default(),
        BTreeMap::new(),
        &adapter_b,
    )
    .await
    .unwrap();
    let b_adapter_dir = b.session_dir(session_b.name()).join("shell").join("zsh");
    std::fs::write(b_adapter_dir.join(".zshenv"), OLD_ZSH_ZSHENV).unwrap();
    std::fs::remove_file(b_adapter_dir.join(ZSH_ADAPTER_MARKER_FILE)).unwrap();
    let a_adapter = path_string(&a.session_dir(session_a.name()).join("shell").join("zsh"));
    b.tmux()
        .ops()
        .set_environment(session_b.name(), USER_ZDOTDIR_VAR, &a_adapter)
        .await
        .unwrap();
    let a_files_before = std::fs::read_to_string(
        a.session_dir(session_a.name())
            .join("shell")
            .join("zsh")
            .join(".zshenv"),
    )
    .unwrap();

    // A new EnvManager is the Agent restart: it re-reads the durable
    // records and the live tmux Sessions, not this process's earlier
    // in-memory state.
    let restarted = zsh_manager(&state, None, None);
    let repaired = restarted.repair_recorded_zsh_adapters().await;
    assert_eq!(repaired, 1, "only the contaminated Session needed repair");

    let repaired_zshenv = std::fs::read_to_string(b_adapter_dir.join(".zshenv")).unwrap();
    assert!(repaired_zshenv.contains("__nession_is_managed_zdotdir"));
    assert!(b_adapter_dir.join(ZSH_ADAPTER_MARKER_FILE).is_file());
    let env = tmux_environment(&restarted, session_b.name()).await;
    assert_eq!(
        env.get("ZDOTDIR").map(String::as_str),
        Some(path_string(&b_adapter_dir).as_str())
    );
    assert!(!env.contains_key(USER_ZDOTDIR_VAR));
    assert_eq!(
        std::fs::read_to_string(
            a.session_dir(session_a.name())
                .join("shell")
                .join("zsh")
                .join(".zshenv")
        )
        .unwrap(),
        a_files_before,
        "a healthy Session's adapter is not rewritten on restart"
    );

    // Idempotent: another restart has nothing to repair.
    let restarted_again = zsh_manager(&state, None, None);
    assert_eq!(restarted_again.repair_recorded_zsh_adapters().await, 0);
}

/// An untrusted durable record stays explicit: the repair path fails before
/// any tmux mutation and leaves the record as found.
#[cfg(unix)]
#[tokio::test]
async fn zsh_session_isolation_untrusted_record_stays_explicit() {
    let Some(shell) = zsh_binary() else {
        eprintln!("zsh not available on this host; skipping");
        return;
    };
    if !tmux_available().await {
        eprintln!("tmux not available, skipping");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    let home = fixture_home(dir.path());
    let mgr = zsh_manager(&state, None, None);
    let session = TestSession::new("4605-untrusted");
    let adapter = mgr.install_shell_adapter(session.name(), Some(shell)).await;
    create_real_session(&mgr, session.name(), &adapter, &home, shell).await;
    mgr.record_created_binding(
        session.name(),
        1,
        &[],
        &EffectiveOverlay::default(),
        BTreeMap::new(),
        &adapter,
    )
    .await
    .unwrap();
    let state_file = mgr.session_dir(session.name()).join(BINDING_STATE_FILE);
    std::fs::write(&state_file, b"{ damaged").unwrap();
    let env_before = tmux_environment(&mgr, session.name()).await;

    let error = mgr
        .apply_binding(
            session.name(),
            2,
            &[profile_ref("b.env")],
            &[snapshot("b.env", &[("B_ONLY", "x")])],
        )
        .await
        .expect_err("the damaged record fails closed");
    assert!(
        format!("{error:#}").contains("cannot parse"),
        "the error is explicit: {error:#}"
    );
    assert_eq!(
        std::fs::read(&state_file).unwrap(),
        b"{ damaged",
        "the untrusted record is preserved as found"
    );
    assert_eq!(
        tmux_environment(&mgr, session.name()).await,
        env_before,
        "no tmux mutation runs before the record is trusted"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn env_baseline_sc03_lifecycle_clean_nested_parent_deleted_and_restart() {
    use nession_agent::tmux::env_baseline::{
        AgentEnvironmentBaseline, BaselineInputs, ZshOriginKind, ZshOriginSource,
    };

    let dir = tempfile::tempdir().unwrap();
    let state_dir = dir.path().join("env-bindings");
    let record_path = dir.path().join("env-baseline.json");
    std::fs::create_dir_all(&state_dir).unwrap();
    let home_dir = dir.path().join("home");
    std::fs::create_dir_all(&home_dir).unwrap();

    // 1. Clean host Agent startup persists DefaultHome provenance record.
    let baseline1 = Arc::new(AgentEnvironmentBaseline::build(BaselineInputs {
        agent_id: "agent-4800".to_string(),
        config_scope: "test-scope-4800".to_string(),
        state_dir: state_dir.clone(),
        record_path: Some(record_path.clone()),
        config: nession_agent::config::SessionEnvConfig::default(),
        raw_env: vec![
            ("HOME".to_string(), home_dir.to_string_lossy().into_owned()),
            (
                "PATH".to_string(),
                std::env::var("PATH").unwrap_or_default(),
            ),
            ("SHELL".to_string(), "/bin/zsh".to_string()),
        ],
    }));
    assert_eq!(baseline1.zsh_provenance().kind, ZshOriginKind::DefaultHome);
    assert_eq!(
        baseline1.zsh_provenance().source,
        ZshOriginSource::CleanHostLaunch
    );
    assert!(record_path.is_file());

    let mgr1 = SessionManager::new()
        .with_env_state_dir(state_dir.clone())
        .with_env_baseline(baseline1);

    let snap = snapshot("base.env", &[("SC03_KEY", "v1")]);
    let profiles = profiles_from_snapshots(std::slice::from_ref(&snap), "session");
    let session_a = TestSession::new("sc03-parent");
    let session_c = TestSession::new("sc03-unrelated");

    let out_a = mgr1
        .create_session_with_binding(
            session_a.name(),
            80,
            24,
            &home_dir.to_string_lossy(),
            SessionBindingInput {
                revision: 1,
                profiles: &profiles,
                snapshots: std::slice::from_ref(&snap),
            },
        )
        .await
        .expect("create parent session A");
    assert!(
        out_a.warnings.is_empty(),
        "clean default launch must not emit Unknown warning: {:?}",
        out_a.warnings
    );

    // Create unrelated Session C whose state/binding must remain intact.
    mgr1.create_session_with_binding(
        session_c.name(),
        80,
        24,
        &home_dir.to_string_lossy(),
        SessionBindingInput {
            revision: 1,
            profiles: &profiles,
            snapshots: std::slice::from_ref(&snap),
        },
    )
    .await
    .expect("create unrelated session C");

    // 2. Delete parent Session A's state directory completely!
    let parent_zsh = state_dir.join(session_a.name()).join("shell/zsh");
    std::fs::remove_dir_all(state_dir.join(session_a.name())).unwrap();

    // 3. Restart Agent from contaminated nested environment pointing at deleted parent.
    let baseline2 = Arc::new(AgentEnvironmentBaseline::build(BaselineInputs {
        agent_id: "agent-4800".to_string(),
        config_scope: "test-scope-4800".to_string(),
        state_dir: state_dir.clone(),
        record_path: Some(record_path.clone()),
        config: nession_agent::config::SessionEnvConfig::default(),
        raw_env: vec![
            ("HOME".to_string(), home_dir.to_string_lossy().into_owned()),
            (
                "PATH".to_string(),
                std::env::var("PATH").unwrap_or_default(),
            ),
            ("SHELL".to_string(), "/bin/zsh".to_string()),
            (
                "ZDOTDIR".to_string(),
                parent_zsh.to_string_lossy().into_owned(),
            ),
            (
                "NESSION_SESSION_ID".to_string(),
                format!("agent-4800:{}", session_a.name()),
            ),
            ("TMUX_PANE".to_string(), "%999".to_string()),
        ],
    }));
    assert_eq!(baseline2.zsh_provenance().kind, ZshOriginKind::DefaultHome);
    assert_eq!(
        baseline2.zsh_provenance().source,
        ZshOriginSource::AgentRecord
    );
    assert!(baseline2.startup_warning().is_none());

    let mgr2 = SessionManager::new()
        .with_env_state_dir(state_dir.clone())
        .with_env_baseline(baseline2);
    let session_b = TestSession::new("sc03-child");
    let out_b = mgr2
        .create_session_with_binding(
            session_b.name(),
            80,
            24,
            &home_dir.to_string_lossy(),
            SessionBindingInput {
                revision: 1,
                profiles: &profiles,
                snapshots: std::slice::from_ref(&snap),
            },
        )
        .await
        .expect("create child session B after restart");
    assert!(
        out_b.warnings.is_empty(),
        "recovered AgentRecord DefaultHome must not emit spurious Unknown warning: {:?}",
        out_b.warnings
    );

    // Verify Session B's zsh adapter uses its own distinct adapter dir and
    // recovered AgentRecord DefaultHome provenance (even on Linux where
    // tmux's default-shell may be bash).
    let zsh_adapter_b = mgr2
        .env()
        .install_shell_adapter_for_target(session_b.name(), Some("/bin/zsh"), false)
        .await;
    assert!(zsh_adapter_b.warning.is_none());
    assert_eq!(
        zsh_adapter_b.zdotdir_origin_kind,
        Some(ZshOriginKind::DefaultHome)
    );
    assert_eq!(
        zsh_adapter_b.zdotdir_origin_source,
        Some(ZshOriginSource::AgentRecord)
    );
    let zdotdir_b = zsh_adapter_b
        .env
        .iter()
        .find(|(k, _)| k == "ZDOTDIR")
        .map(|(_, v)| v.as_str())
        .expect("zsh adapter ZDOTDIR");
    assert!(zdotdir_b.contains(session_b.name()));
    assert!(!zdotdir_b.contains(session_a.name()));

    if let Some(obs_b) = mgr2.env().observe(session_b.name()).await {
        if obs_b.shell.as_deref() == Some("zsh") {
            let live_zdotdir_b = mgr2
                .tmux_dep()
                .ops()
                .show_environment(session_b.name(), "ZDOTDIR")
                .await
                .unwrap()
                .expect("Session B live ZDOTDIR");
            assert!(live_zdotdir_b.contains(session_b.name()));
            assert!(!live_zdotdir_b.contains(session_a.name()));
        }
    }

    let obs_c = mgr2
        .env()
        .observe(session_c.name())
        .await
        .expect("Session C binding survived Agent restart");
    assert_eq!(obs_c.applied_revision, 1);
}

#[cfg(unix)]
#[tokio::test]
async fn env_baseline_sc04_stale_global_canary_masked_on_initial_and_future_panes() {
    use nession_agent::tmux::env_baseline::{AgentEnvironmentBaseline, BaselineInputs};

    let dir = tempfile::tempdir().unwrap();
    let state_dir = dir.path().join("env-bindings");
    std::fs::create_dir_all(&state_dir).unwrap();
    let home_dir = dir.path().join("home");
    std::fs::create_dir_all(&home_dir).unwrap();

    let baseline = Arc::new(AgentEnvironmentBaseline::build(BaselineInputs {
        agent_id: "agent-4800-sc04".to_string(),
        config_scope: "test-scope-sc04".to_string(),
        state_dir: state_dir.clone(),
        record_path: None,
        config: nession_agent::config::SessionEnvConfig::default(),
        raw_env: vec![
            ("HOME".to_string(), home_dir.to_string_lossy().into_owned()),
            (
                "PATH".to_string(),
                std::env::var("PATH").unwrap_or_default(),
            ),
            ("SHELL".to_string(), "/bin/sh".to_string()),
            (
                "NESSION_MCP_TOKEN".to_string(),
                "ambient-canary-must-not-leak".to_string(),
            ),
        ],
    }));

    let mgr = SessionManager::new()
        .with_env_state_dir(state_dir.clone())
        .with_env_baseline(baseline);

    // Ensure the private tmux server is running by creating a seed session,
    // then inject a stale global canary into tmux's global environment.
    let seed = TestSession::new("sc04-seed");
    mgr.create_session(seed.name(), 80, 24, &home_dir.to_string_lossy(), &[])
        .await
        .expect("seed session");

    let status = mgr
        .tmux_dep()
        .ops()
        .command()
        .output(&[
            "set-environment",
            "-g",
            "NESSION_MCP_TOKEN",
            "stale-global-canary",
        ])
        .await
        .expect("inject global canary");
    assert!(status.status.success());

    // Create Session WITHOUT binding NESSION_MCP_TOKEN: canary must be masked!
    let snap = snapshot("safe.env", &[("SAFE_VAR", "ok")]);
    let profiles = profiles_from_snapshots(std::slice::from_ref(&snap), "session");
    let s_masked = TestSession::new("sc04-masked");
    mgr.create_session_with_binding(
        s_masked.name(),
        80,
        24,
        &home_dir.to_string_lossy(),
        SessionBindingInput {
            revision: 1,
            profiles: &profiles,
            snapshots: &[snap],
        },
    )
    .await
    .expect("create masked session");

    // Verify tmux session table holds removal marker (show_environment -> None).
    let session_token = mgr
        .tmux_dep()
        .ops()
        .show_environment(s_masked.name(), "NESSION_MCP_TOKEN")
        .await
        .expect("show_environment on masked key");
    assert_eq!(
        session_token, None,
        "stale global canary must be masked in session environment"
    );

    // Verify tmux global environment was NOT mutated by Session creation.
    let global_out = mgr
        .tmux_dep()
        .ops()
        .command()
        .output(&["show-environment", "-g", "NESSION_MCP_TOKEN"])
        .await
        .expect("show global canary");
    assert!(
        String::from_utf8_lossy(&global_out.stdout).contains("stale-global-canary"),
        "Session creation must never mutate tmux global state"
    );

    // Verify explicit Profile binding of NESSION_MCP_TOKEN still works!
    let snap_auth = snapshot(
        "mcp.env",
        &[("NESSION_MCP_TOKEN", "authorized-profile-token")],
    );
    let profiles_auth = profiles_from_snapshots(std::slice::from_ref(&snap_auth), "session");
    let s_auth = TestSession::new("sc04-auth");
    mgr.create_session_with_binding(
        s_auth.name(),
        80,
        24,
        &home_dir.to_string_lossy(),
        SessionBindingInput {
            revision: 1,
            profiles: &profiles_auth,
            snapshots: &[snap_auth],
        },
    )
    .await
    .expect("create authorized session");
    let auth_val = mgr
        .tmux_dep()
        .ops()
        .show_environment(s_auth.name(), "NESSION_MCP_TOKEN")
        .await
        .unwrap();
    assert_eq!(auth_val.as_deref(), Some("authorized-profile-token"));

    // Clean up the global canary on the test server.
    let _ = mgr
        .tmux_dep()
        .ops()
        .command()
        .output(&["set-environment", "-g", "-u", "NESSION_MCP_TOKEN"])
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn env_baseline_sc06_image_path_restoration_and_provenance_invariance() {
    use nession_agent::tmux::env_baseline::{
        assemble_session_environment, AgentEnvironmentBaseline, BaselineInputs,
    };

    let dir = tempfile::tempdir().unwrap();
    let state_dir = dir.path().join("env-bindings");
    let record_path = dir.path().join("env-baseline.json");
    std::fs::create_dir_all(&state_dir).unwrap();
    let target_home = dir.path().join("sandbox-home");
    std::fs::create_dir_all(&target_home).unwrap();

    let baseline = Arc::new(AgentEnvironmentBaseline::build(BaselineInputs {
        agent_id: "agent-4800-sc06".to_string(),
        config_scope: "test-scope-sc06".to_string(),
        state_dir: state_dir.clone(),
        record_path: Some(record_path.clone()),
        config: nession_agent::config::SessionEnvConfig::default(),
        raw_env: vec![
            ("HOME".to_string(), "/Users/host-user".to_string()),
            ("PATH".to_string(), "/usr/bin:/bin".to_string()),
        ],
    }));
    let record_before = std::fs::read_to_string(&record_path).unwrap();

    // Compose with synthetic image defaults + path_prepend, then apply & clear profile.
    let image = nession_sandbox::ImageRuntimeEnvironment {
        defaults: vec![
            ("IMAGE_ONLY".to_string(), "from-image".to_string()),
            (
                "HOME".to_string(),
                target_home.to_string_lossy().into_owned(),
            ),
        ],
        path_prepend: vec!["/opt/synth/bin".to_string()],
    };
    let snap1 = snapshot(
        "override.env",
        &[("IMAGE_ONLY", "from-profile"), ("PATH", "/profile/bin")],
    );
    let overlay1 = EnvManager::merge_snapshots(std::slice::from_ref(&snap1)).unwrap();
    let assembled =
        assemble_session_environment(&baseline, &image, &[], &overlay1.vars, &[], &[], &[]);
    assert_eq!(
        assembled.effective_home.as_deref(),
        Some(target_home.to_string_lossy().as_ref())
    );

    let session = TestSession::new("sc06-restore");
    let mut env_mgr = EnvManager::new(state_dir.clone()).with_baseline(baseline);
    env_mgr.with_tmux(TmuxDep::global());
    // Create the backing tmux session with the assembled env.
    env_mgr
        .tmux()
        .ops()
        .new_session(&nession_tmux::ops::NewSession {
            name: session.name().to_string(),
            working_dir: target_home.to_string_lossy().into_owned(),
            width: 80,
            height: 24,
            env: assembled.env,
            command: Vec::new(),
        })
        .await
        .unwrap();

    let adapter = env_mgr
        .install_shell_adapter_for_target(session.name(), Some("/bin/zsh"), true)
        .await;
    let profiles1 = profiles_from_snapshots(&[snap1], "session");
    env_mgr
        .record_created_binding(
            session.name(),
            1,
            &profiles1,
            &overlay1,
            assembled.pre_binding_baseline,
            &adapter,
        )
        .await
        .unwrap();

    // Clear the binding (revision 2, empty profiles) -> must restore image default & composed PATH!
    env_mgr
        .apply_binding(session.name(), 2, &[], &[])
        .await
        .expect("clear binding");
    assert_eq!(
        env_mgr
            .tmux()
            .ops()
            .show_environment(session.name(), "IMAGE_ONLY")
            .await
            .unwrap()
            .as_deref(),
        Some("from-image"),
        "clearing binding must restore pre-binding image default"
    );
    assert_eq!(
        env_mgr
            .tmux()
            .ops()
            .show_environment(session.name(), "PATH")
            .await
            .unwrap()
            .as_deref(),
        Some("/opt/synth/bin:/usr/bin:/bin"),
        "clearing binding must restore pre-binding composed PATH"
    );

    // Agent provenance record must be completely unchanged by profile operations.
    let record_after = std::fs::read_to_string(&record_path).unwrap();
    assert_eq!(record_before, record_after);
}
