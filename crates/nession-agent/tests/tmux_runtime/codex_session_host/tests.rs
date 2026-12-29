use nession_agent::agy_session_host::load_or_create_scope_key;
use nession_agent::codex_session_host::*;
use nession_agent::session::process_discovery::process_start;
use nession_agent::tmux::cmd::TmuxCmd;
use nession_codex::runtime_state;
use nession_codex::{CodexProvider, CodexRuntimeRecord, Host, Window};
use nession_coding_agent::SessionRef;
use nession_tmux::ops::NewWindow;

struct KillServer(TmuxCmd);
impl Drop for KillServer {
    fn drop(&mut self) {
        let _ = self.0.std().arg("kill-server").output();
    }
}

use nession_agent::tmux::manager::SessionManager;
use std::path::PathBuf;
use std::sync::Arc;

#[tokio::test]
async fn codex_persisted_runtime_verification_and_stale_socket_cleanup() {
    let tmp = tempfile::Builder::new()
        .prefix("nession-codex-persist-")
        .tempdir_in("/tmp")
        .unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let home = base.join("home");
    let codex_home = base.join("codex");
    let runtimes_dir = base.join("runtimes");
    for d in [&home, &codex_home, &runtimes_dir] {
        std::fs::create_dir_all(d).unwrap();
    }

    let cmd = TmuxCmd::new("tmux", base.join("t.sock"));
    let _cleanup = KillServer(cmd.clone());
    let mut tmux = SessionManager::new();
    tmux.with_tmux_cmd_for_test(cmd);
    let tmux = Arc::new(tmux);
    let session = SessionRef {
        agent_id: "agent-persist".into(),
        session: "codex-persist".into(),
    };
    tmux.create_session(
        &session.session,
        100,
        30,
        base.to_str().unwrap(),
        &[
            ("HOME".into(), home.display().to_string()),
            ("CODEX_HOME".into(), codex_home.display().to_string()),
        ],
    )
    .await
    .unwrap();
    let instance = tmux.session_instance_id(&session.session).await.unwrap();
    let scope_key = load_or_create_scope_key(&base.join("scope-key")).unwrap();
    let host = Arc::new(
        CodexSessionHost::new(tmux.clone(), Some(scope_key))
            .with_runtimes_dir(runtimes_dir.clone()),
    );
    let (native_id, _, panes) = host.native_session(&session).await.unwrap();
    let anchor = window_of(&panes[0]).unwrap();
    let scope = host.scope_for(&session.agent_id, &codex_home).unwrap();
    let sock = runtime_state::socket_path_in(&runtimes_dir, &session.session, &instance).unwrap();
    let _listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
    runtime_state::tighten_socket_permissions(&runtimes_dir, &sock).unwrap();

    // Launch a harmless live tmux window to stand in for the App Server window.
    let launched = tmux
        .tmux_dep()
        .ops()
        .new_window(&NewWindow {
            session_name: native_id.clone(),
            name: "stub-server".into(),
            working_dir: base.display().to_string(),
            env: vec![],
            command: vec!["sleep".into(), "60".into()],
        })
        .await
        .unwrap();
    let server = Window {
        id: launched.window_id,
        pane: launched.pane_id,
        pid: launched.pane_pid.unwrap(),
        start: process_start(launched.pane_pid.unwrap()).unwrap(),
    };
    tmux.tmux_dep()
        .ops()
        .set_option(&native_id, RUNTIME_OPTION, &window_marker(&server))
        .await
        .unwrap();

    let mut rec = CodexRuntimeRecord {
        schema_version: runtime_state::SCHEMA_VERSION,
        session: session.clone(),
        session_instance_id: instance.clone(),
        native_session_id: native_id.clone(),
        anchor,
        cwd: base.display().to_string(),
        binary: PathBuf::from("/usr/bin/codex"),
        scope,
        socket_path: sock.clone(),
        server: server.clone(),
        tui: None,
        thread_id: Some("thread-1".into()),
        claimed: false,
        recorded_at_ms: 1,
    };
    runtime_state::write_record(&runtimes_dir, &rec).unwrap();

    // Valid live record verifies true.
    assert!(host.verify_persisted_runtime(&rec).await.unwrap());

    // Wrong start time fails closed.
    let mut bad_start = rec.clone();
    bad_start.server.start.1 += 1;
    assert!(!host.verify_persisted_runtime(&bad_start).await.unwrap());

    // Wrong marker fails closed.
    tmux.tmux_dep()
        .ops()
        .set_option(&native_id, RUNTIME_OPTION, "released")
        .await
        .unwrap();
    assert!(!host.verify_persisted_runtime(&rec).await.unwrap());

    // Restore marker, kill window, verify false and cleanup removes record + dead socket.
    tmux.tmux_dep()
        .ops()
        .set_option(&native_id, RUNTIME_OPTION, &window_marker(&server))
        .await
        .unwrap();
    drop(_listener);
    tmux.tmux_dep().ops().kill_window(&server.id).await.unwrap();
    rec.server = server;
    runtime_state::write_record(&runtimes_dir, &rec).unwrap();
    let provider = CodexProvider::new(host);
    assert_eq!(provider.cleanup_stale_runtimes().await, 1);
    assert!(!sock.exists());
    assert!(runtime_state::list_records_in(&runtimes_dir).is_empty());

    let _ = tmux.kill_session(&session.session).await;
}
