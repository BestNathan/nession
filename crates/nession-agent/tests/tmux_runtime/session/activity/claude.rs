//! Relocated from `crates/nession-agent/src/session/activity/claude.rs` (#5777 M5a).

pub mod runtime_tests {
    use crate::test_support::{install_via_a_child, TestSession};
    use nession_agent::claude_control::AgentClaudeControl;
    use nession_agent::session::activity::claude::*;
    use nession_agent::session::activity::contexts_from_tmux;
    use nession_agent::session::activity::{
        ActivityLevel, ActivityState, AttentionState, SessionActivityContext,
        SessionActivityProvider,
    };
    use nession_agent::session::process_discovery;
    use nession_agent::tmux::manager::SessionManager;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::time::{sleep, timeout};

    fn write_script(dir: &Path, version: &str, supports_agents: bool) -> String {
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).expect("fake bin");
        let state = dir.join("state");
        std::fs::create_dir_all(&state).expect("fake state");
        let script = format!(
            r#"#!/bin/sh
STATE="{state}"
case "$1" in
  --version) echo "{version} (Claude Code)"; exit 0 ;;
  agents)
    if [ "{supports_agents}" != "true" ]; then
      echo "error: unknown command 'agents'" >&2
      exit 1
    fi
    pid=$(cat "$STATE/pid" 2>/dev/null || echo 0)
    status=$(cat "$STATE/status" 2>/dev/null || echo unknown)
    if [ "$status" = "waiting" ]; then
      printf '[{{"kind":"interactive","pid":%s,"sessionId":"conversation-1","cwd":"/tmp","status":"waiting","waitingFor":"input needed"}}]\n' "$pid"
    else
      printf '[{{"kind":"interactive","pid":%s,"sessionId":"conversation-1","cwd":"/tmp","status":"%s"}}]\n' "$pid" "$status"
    fi ;;
  *)
    echo $$ > "$STATE/pid"
    while :; do sleep 0.2; done ;;
esac
"#,
            state = state.display(),
            version = version,
        );
        let path = bin.join("claude");
        install_via_a_child(&path, &script).expect("install the fake claude CLI");
        let mut permissions = std::fs::metadata(&path)
            .expect("fake claude metadata")
            .permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&path, permissions).expect("fake claude is executable");
        path.to_string_lossy().into_owned()
    }

    async fn wait_for_claude(manager: &SessionManager, session_name: &str) -> (String, u32) {
        timeout(Duration::from_secs(20), async {
            loop {
                let snapshot = process_discovery::discover_session_processes(
                    &manager.tmux_dep(),
                    session_name,
                )
                .await
                .expect("process discovery answers");
                for pane in &snapshot.panes {
                    for process in &pane.processes {
                        if is_claude_process(process) {
                            return (pane.pane_id.clone(), process.pid);
                        }
                    }
                }
                sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("the fake Claude process appears in the Pane")
    }

    async fn contexts(manager: &SessionManager, session_name: &str) -> Vec<SessionActivityContext> {
        let sessions = manager.list_sessions().await.expect("sessions");
        let panes = manager.list_panes().await.expect("panes");
        contexts_from_tmux(&sessions, &panes)
            .into_iter()
            .filter(|context| context.session_name == session_name)
            .collect()
    }

    async fn probe(
        provider: &ClaudeActivityProvider,
        manager: &SessionManager,
        session_name: &str,
        pane_id: &str,
    ) -> Option<ActivityLevel> {
        let context = contexts(manager, session_name)
            .await
            .into_iter()
            .find(|context| context.pane_id == pane_id)
            .expect("the Pane is observed");
        provider.probe(&context).await.expect("the probe answers")
    }

    async fn wait_for_release(manager: &SessionManager, session_name: &str) {
        timeout(Duration::from_secs(20), async {
            loop {
                let snapshot = process_discovery::discover_session_processes(
                    &manager.tmux_dep(),
                    session_name,
                )
                .await
                .expect("process discovery answers");
                let has_claude = snapshot
                    .panes
                    .iter()
                    .any(|pane| pane.processes.iter().any(is_claude_process));
                if !has_claude {
                    return;
                }
                sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("the fake Claude process exits");
    }

    #[tokio::test]
    async fn a_bound_claude_pane_maps_busy_waiting_idle_and_releases_on_exit() {
        let dir = tempfile::tempdir().expect("tempdir");
        let script = write_script(dir.path(), "2.1.326", true);
        let manager = Arc::new(SessionManager::new());
        let session = TestSession::new("claude-activity");
        let path = format!(
            "{}:{}",
            dir.path().join("bin").display(),
            std::env::var("PATH").unwrap_or_default()
        );
        manager
            .create_session(
                session.name(),
                80,
                24,
                &dir.path().to_string_lossy(),
                &[("PATH".to_string(), path)],
            )
            .await
            .expect("tmux creates the fixture Session");
        manager
            .tmux_dep()
            .ops()
            .send_keys(session.name(), &script)
            .await
            .expect("the Pane runs the fake claude CLI");

        let (pane_id, pid) = wait_for_claude(&manager, session.name()).await;
        let provider = ClaudeActivityProvider::with_control(
            "agent-a",
            Arc::clone(&manager),
            Arc::new(AgentClaudeControl::new(
                "agent-a",
                Arc::clone(&manager),
                Arc::new(nession_claude_code::agent::ClaudeCodeAgentExtension::new(
                    Arc::new(
                        nession_agent::claude_session_context::TmuxSessionContext::new(Arc::clone(
                            &manager,
                        )),
                    ),
                )),
            )),
        );
        let state = dir.path().join("state");

        std::fs::write(state.join("status"), "busy").expect("busy state");
        let level = probe(&provider, &manager, session.name(), &pane_id)
            .await
            .expect("a bound Claude owns the Pane");
        assert_eq!(level.state, ActivityState::Working);
        assert_eq!(level.attention, None);
        assert_eq!(level.workload_ref.as_deref(), Some("conversation-1"));

        std::fs::write(state.join("status"), "idle").expect("idle state");
        sleep(CACHE_TTL + Duration::from_millis(250)).await;
        let level = probe(&provider, &manager, session.name(), &pane_id)
            .await
            .expect("idle is still ownership");
        assert_eq!(level.state, ActivityState::Idle);

        std::fs::write(state.join("status"), "busy").expect("busy again");
        sleep(CACHE_TTL + Duration::from_millis(250)).await;
        assert_eq!(
            probe(&provider, &manager, session.name(), &pane_id)
                .await
                .expect("busy again is ownership")
                .state,
            ActivityState::Working,
            "busy → idle → busy follows the verified status"
        );

        std::fs::write(state.join("status"), "waiting").expect("waiting state");
        sleep(CACHE_TTL + Duration::from_millis(250)).await;
        let level = probe(&provider, &manager, session.name(), &pane_id)
            .await
            .expect("waiting is still ownership");
        assert_eq!(level.state, ActivityState::Working);
        assert_eq!(level.attention, Some(AttentionState::InputRequired));

        std::fs::write(state.join("status"), "idle").expect("idle before split");
        sleep(CACHE_TTL + Duration::from_millis(250)).await;
        let level = probe(&provider, &manager, session.name(), &pane_id)
            .await
            .expect("idle is still ownership");
        assert_eq!(level.state, ActivityState::Idle);

        // A second Pane does not inherit the bound Claude process.
        let exact_target = format!("={}:", session.name());
        manager
            .tmux_dep()
            .cmd()
            .output(&["split-window", "-t", &exact_target, "-d"])
            .await
            .expect("a second Pane exists");
        sleep(Duration::from_millis(300)).await;
        let other_pane = contexts(&manager, session.name())
            .await
            .into_iter()
            .find(|context| context.pane_id != pane_id)
            .expect("the split Pane is observed")
            .pane_id;
        assert!(
            probe(&provider, &manager, session.name(), &other_pane)
                .await
                .is_none(),
            "a Pane that does not contain the Claude PID is not Claude's"
        );

        // A stale PID cannot be bound; a Claude-named foreground is owned as
        // unknown rather than releasing it to Shell working.
        std::fs::write(state.join("pid"), "999999").expect("stale pid");
        sleep(CACHE_TTL + Duration::from_millis(250)).await;
        let level = probe(&provider, &manager, session.name(), &pane_id)
            .await
            .expect("a Claude foreground with an unbound PID is still Claude's");
        assert_eq!(level.state, ActivityState::Unknown);

        // A CLI without the command is unknown, not idle and not Shell
        // working. Its version is not pre-gated: the refusal itself is the
        // answer the adapter must not turn into a state guess.
        std::fs::write(state.join("pid"), pid.to_string()).expect("restore pid");
        write_script(dir.path(), "2.0.0", false);
        sleep(CACHE_TTL + Duration::from_millis(250)).await;
        let level = probe(&provider, &manager, session.name(), &pane_id)
            .await
            .expect("an unsupported CLI is still the Claude workload");
        assert_eq!(level.state, ActivityState::Unknown);

        // The process exits and the shell regains the Pane: release ownership.
        manager
            .tmux_dep()
            .cmd()
            .output(&["send-keys", "-t", &exact_target, "C-c"])
            .await
            .expect("SIGINT reaches the fake CLI");
        wait_for_release(&manager, session.name()).await;
        sleep(CACHE_TTL + Duration::from_millis(250)).await;
        assert!(
            probe(&provider, &manager, session.name(), &pane_id)
                .await
                .is_none(),
            "with no Claude process the Pane is released to the Shell provider"
        );
    }
}
