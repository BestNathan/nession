//! Relocated from `crates/nession-agent/src/session/activity/shell.rs` (#5777 M5a).

pub mod runtime_tests {
    use crate::test_support::TestSession;
    use nession_agent::session::activity::contexts_from_tmux;
    use nession_agent::session::activity::shell::*;
    use nession_agent::session::activity::{
        ActivityState, SessionActivityContext, SessionActivityProvider,
    };
    use nession_agent::tmux::manager::SessionManager;
    use std::time::Duration;
    use tokio::time::{sleep, timeout};

    async fn context_for(
        manager: &SessionManager,
        session_name: &str,
    ) -> Option<SessionActivityContext> {
        let sessions = manager.list_sessions().await.ok()?;
        let panes = manager.list_panes().await.ok()?;
        contexts_from_tmux(&sessions, &panes)
            .into_iter()
            .find(|context| context.session_name == session_name)
    }

    async fn wait_for_state(
        provider: &ShellActivityProvider,
        manager: &SessionManager,
        session_name: &str,
        expected: ActivityState,
    ) -> bool {
        timeout(Duration::from_secs(10), async {
            loop {
                if let Some(context) = context_for(manager, session_name).await {
                    if let Ok(Some(level)) = provider.probe(&context).await {
                        if level.state == expected {
                            return;
                        }
                    }
                }
                sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .is_ok()
    }

    async fn send_key(
        manager: &SessionManager,
        session_name: &str,
        key: &str,
    ) -> anyhow::Result<()> {
        let output = manager
            .tmux_dep()
            .cmd()
            .output(&["send-keys", "-t", &format!("={session_name}:"), key])
            .await?;
        if !output.status.success() {
            anyhow::bail!(
                "tmux send-keys {key} failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(())
    }

    async fn start(manager: &SessionManager, prefix: &str) -> TestSession {
        let session = TestSession::new(prefix);
        manager
            .create_session(session.name(), 80, 24, "/tmp", &[])
            .await
            .expect("tmux creates the fixture Session");
        session
    }

    #[tokio::test]
    async fn a_real_pane_tracks_prompt_foreground_job_and_background_job() {
        let manager = SessionManager::new();
        let session = start(&manager, "shell-activity").await;
        let provider = ShellActivityProvider::new();

        assert!(
            wait_for_state(&provider, &manager, session.name(), ActivityState::Idle).await,
            "an interactive shell at its prompt is idle"
        );

        manager
            .tmux_dep()
            .ops()
            .send_keys(session.name(), "sleep 30")
            .await
            .expect("the shell runs a silent foreground command");
        assert!(
            wait_for_state(&provider, &manager, session.name(), ActivityState::Working).await,
            "a silent foreground command is working"
        );

        send_key(&manager, session.name(), "C-c")
            .await
            .expect("SIGINT reaches the pane");
        assert!(
            wait_for_state(&provider, &manager, session.name(), ActivityState::Idle).await,
            "regaining the prompt is idle"
        );

        manager
            .tmux_dep()
            .ops()
            .send_keys(session.name(), "sleep 30 &")
            .await
            .expect("the shell starts a background job");
        assert!(
            wait_for_state(&provider, &manager, session.name(), ActivityState::Idle).await,
            "a backgrounded job does not hold the foreground shell working"
        );
    }

    #[tokio::test]
    async fn a_silent_interactive_reader_is_working_not_inferred_from_output() {
        let manager = SessionManager::new();
        let session = start(&manager, "shell-cat").await;
        let provider = ShellActivityProvider::new();

        assert!(wait_for_state(&provider, &manager, session.name(), ActivityState::Idle).await);
        manager
            .tmux_dep()
            .ops()
            .send_keys(session.name(), "cat")
            .await
            .expect("cat runs in the foreground");
        assert!(
            wait_for_state(&provider, &manager, session.name(), ActivityState::Working).await,
            "`cat` producing no output is still foreground work"
        );
        send_key(&manager, session.name(), "C-c")
            .await
            .expect("SIGINT reaches cat");
        assert!(wait_for_state(&provider, &manager, session.name(), ActivityState::Idle).await);
    }

    /// An explicitly chosen shell, with the durable instance identity the
    /// coordinator fences on. `None` when the shell is not installed on this
    /// host (the Linux CI image has bash; zsh is covered when present).
    async fn start_shell(
        manager: &SessionManager,
        prefix: &str,
        shell: &str,
    ) -> Option<TestSession> {
        // not-tmux: probes whether the shell binary is installed; tmux is
        // asked to run it only through the canonical TmuxDep below.
        let installed = std::process::Command::new(shell)
            .arg("-c")
            .arg("exit 0")
            .status()
            .is_ok_and(|status| status.success());
        if !installed {
            return None;
        }
        let session = TestSession::new(prefix);
        let ops = manager.tmux_dep().ops();
        ops.new_session(&nession_tmux::ops::NewSession {
            name: session.name().to_string(),
            working_dir: "/tmp".to_string(),
            width: 80,
            height: 24,
            env: Vec::new(),
            command: vec![shell.to_string()],
        })
        .await
        .expect("tmux creates the explicit-shell Session");
        let instance_id = format!("fixture-{prefix}");
        ops.set_option(session.name(), "@nession_instance_id", &instance_id)
            .await
            .expect("the fixture Session carries a durable instance id");
        Some(session)
    }

    #[tokio::test]
    async fn explicit_bash_and_zsh_panes_follow_foreground_work() {
        let manager = SessionManager::new();
        let provider = ShellActivityProvider::new();
        for shell in ["bash", "zsh"] {
            let Some(session) = start_shell(&manager, shell, shell).await else {
                continue;
            };
            assert!(
                wait_for_state(&provider, &manager, session.name(), ActivityState::Idle).await,
                "{shell} at its prompt is idle"
            );
            manager
                .tmux_dep()
                .ops()
                .send_keys(session.name(), "sleep 30")
                .await
                .expect("the shell runs a foreground command");
            assert!(
                wait_for_state(&provider, &manager, session.name(), ActivityState::Working).await,
                "{shell} running a silent foreground command is working"
            );
            send_key(&manager, session.name(), "C-c")
                .await
                .expect("SIGINT reaches the pane");
            assert!(
                wait_for_state(&provider, &manager, session.name(), ActivityState::Idle).await,
                "{shell} regaining its prompt is idle"
            );
        }
    }

    #[tokio::test]
    async fn a_pipeline_and_a_shell_builtin_converge_truthfully() {
        let manager = SessionManager::new();
        let session = start(&manager, "shell-pipeline").await;
        let provider = ShellActivityProvider::new();

        assert!(wait_for_state(&provider, &manager, session.name(), ActivityState::Idle).await);
        manager
            .tmux_dep()
            .ops()
            .send_keys(session.name(), "sleep 30 | cat")
            .await
            .expect("the shell runs a pipeline");
        assert!(
            wait_for_state(&provider, &manager, session.name(), ActivityState::Working).await,
            "a pipeline's foreground group is working"
        );
        send_key(&manager, session.name(), "C-c")
            .await
            .expect("SIGINT reaches the pipeline");
        assert!(wait_for_state(&provider, &manager, session.name(), ActivityState::Idle).await);

        // A builtin runs in the shell's own process group: the provider must
        // not invent a foreground job for it.
        manager
            .tmux_dep()
            .ops()
            .send_keys(session.name(), "read x")
            .await
            .expect("a builtin waits for input");
        let context = context_for(&manager, session.name())
            .await
            .expect("the Session is observed");
        let level = provider.probe(&context).await.expect("probe runs");
        assert!(
            !matches!(level.map(|level| level.state), Some(ActivityState::Working)),
            "a shell builtin is not a foreground job"
        );
        send_key(&manager, session.name(), "C-c")
            .await
            .expect("SIGINT leaves the builtin");
    }
}
