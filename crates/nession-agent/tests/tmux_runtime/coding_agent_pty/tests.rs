use nession_agent::config::AttachMode;
use nession_agent::session::registry::SessionRegistry;
use nession_agent::session::service::SessionService;
use nession_coding_agent::{GuardedRuntime, PtyTransport, Refusal, RuntimeRef, SessionRef};
use nession_protocol::contracts::session::v1::{SessionInputAction, SessionInputDelivery};
use nession_tmux::ops::NewWindow;

use nession_agent::coding_agent_pty::*;
use nession_agent::tmux::manager::SessionManager;
use std::sync::Arc;

#[tokio::test]
async fn scoped_pty_transport_exact_pane_capture_write_and_shell_retention() {
    let tmux = Arc::new(SessionManager::new());
    let service = Arc::new(SessionService::new(
        Arc::clone(&tmux),
        AttachMode::default(),
    ));
    let registry = Arc::new(SessionRegistry::new());
    let transport = ScopedPtyTransport::new(
        Arc::clone(&tmux),
        service,
        registry,
        Arc::new(nession_agy::process::is_agy_command),
    );

    let dir = tempfile::tempdir().expect("tempdir");
    let sess = format!(
        "pty-t-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() % 1_000_000)
    );
    tmux.create_session(&sess, 80, 24, &dir.path().to_string_lossy(), &[])
        .await
        .expect("create session");
    let inst = tmux.session_instance_id(&sess).await.expect("instance id");

    assert_eq!(
        transport.verify_instance_by_name(&sess, &inst).await,
        Ok(())
    );
    assert_eq!(
        transport.verify_instance_by_name(&sess, "wrong-inst").await,
        Err(Refusal::Conflict)
    );
    assert_eq!(
        transport
            .verify_instance_by_name("missing-pty-session-5754", &inst)
            .await,
        Err(Refusal::Unavailable)
    );

    let panes = tmux.list_panes().await.expect("list panes");
    let shell_pane = panes
        .iter()
        .find(|p| p.session_name == sess && !p.window_linked)
        .expect("shell pane")
        .clone();

    let target = GuardedRuntime {
        runtime_ref: RuntimeRef {
            target: SessionRef {
                agent_id: "agent-1".to_string(),
                session: sess.clone(),
            },
            session_instance_id: inst.clone(),
            runtime_instance_id: "rt-1".to_string(),
            provider_id: "agy".to_string(),
        },
        expected_conversation_ref: None,
    };
    let wrong_target = GuardedRuntime {
        runtime_ref: RuntimeRef {
            session_instance_id: "wrong-inst".to_string(),
            ..target.runtime_ref.clone()
        },
        expected_conversation_ref: None,
    };

    assert!(transport
        .capture_pane_exact(&sess, &inst, &shell_pane.pane_id, 20)
        .await
        .is_ok());
    assert_eq!(
        transport
            .capture_pane_exact(&sess, "wrong-inst", &shell_pane.pane_id, 20)
            .await,
        Err(Refusal::Conflict)
    );
    assert!(transport.capture_screen(&target, 20).await.is_ok());
    assert_eq!(
        transport.capture_screen(&wrong_target, 20).await,
        Err(Refusal::Conflict)
    );

    assert_eq!(
        transport
            .write_actions_for_pane(
                &wrong_target,
                &shell_pane.pane_id,
                vec![SessionInputAction::Text {
                    text: "nope".to_string(),
                }],
                false,
            )
            .await,
        SessionInputDelivery::Refused
    );
    assert_eq!(
        transport
            .write_actions_for_pane(
                &target,
                "%999999",
                vec![SessionInputAction::Text {
                    text: "nope".to_string(),
                }],
                false,
            )
            .await,
        SessionInputDelivery::Refused
    );
    let active_delivery = transport
        .write_actions_for_pane(
            &target,
            &shell_pane.pane_id,
            vec![SessionInputAction::Text {
                text: "echo ok".to_string(),
            }],
            false,
        )
        .await;
    assert!(matches!(
        active_delivery,
        SessionInputDelivery::Applied | SessionInputDelivery::Refused
    ));

    // Only window excluded -> false; shell-only session -> true.
    assert!(
        !transport
            .shell_retained_without_window(&target, &shell_pane.window_id)
            .await
    );
    assert!(
        !transport
            .shell_retained_without_window(&wrong_target, &shell_pane.window_id)
            .await
    );
    assert!(transport.shell_retained_after_exit(&target).await);
    assert!(!transport.shell_retained_after_exit(&wrong_target).await);

    let second = tmux
        .tmux_dep()
        .ops()
        .new_window(&NewWindow {
            session_name: sess.clone(),
            name: "aux".to_string(),
            working_dir: dir.path().to_string_lossy().into_owned(),
            env: Vec::new(),
            command: vec![
                "/bin/sh".to_string(),
                "-c".to_string(),
                "sleep 30".to_string(),
            ],
        })
        .await
        .expect("second window");
    assert!(
        transport
            .shell_retained_without_window(&target, &second.window_id)
            .await
    );

    let _ = tmux.kill_session(&sess).await;
}

#[tokio::test]
async fn scoped_pty_transport_bracketed_paste_enforces_fences_and_controls() {
    use nession_protocol::contracts::session::v1::SessionInputKey;

    let tmux = Arc::new(SessionManager::new());
    let service = Arc::new(SessionService::new(
        Arc::clone(&tmux),
        AttachMode::default(),
    ));
    let registry = Arc::new(SessionRegistry::new());
    let transport = ScopedPtyTransport::new(
        Arc::clone(&tmux),
        service,
        registry,
        Arc::new(nession_agy::process::is_agy_command),
    );

    let dir = tempfile::tempdir().expect("tempdir");
    let sess = format!(
        "pty-bp-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() % 1_000_000)
    );
    tmux.create_session(&sess, 80, 24, &dir.path().to_string_lossy(), &[])
        .await
        .expect("create session");
    let inst = tmux.session_instance_id(&sess).await.expect("instance id");
    let panes = tmux.list_panes().await.expect("list panes");
    let shell_pane = panes
        .iter()
        .find(|p| p.session_name == sess && !p.window_linked)
        .expect("shell pane")
        .clone();

    let target = GuardedRuntime {
        runtime_ref: RuntimeRef {
            target: SessionRef {
                agent_id: "agent-1".to_string(),
                session: sess.clone(),
            },
            session_instance_id: inst,
            runtime_instance_id: "rt-bp-1".to_string(),
            provider_id: "agy".to_string(),
        },
        expected_conversation_ref: None,
    };
    let wrong_target = GuardedRuntime {
        runtime_ref: RuntimeRef {
            session_instance_id: "wrong-inst".to_string(),
            ..target.runtime_ref.clone()
        },
        expected_conversation_ref: None,
    };

    assert_eq!(
        transport
            .write_bracketed_paste_and_keys_for_pane(
                &wrong_target,
                &shell_pane.pane_id,
                "line1\nline2".to_string(),
                vec![SessionInputKey::Enter],
                false,
            )
            .await,
        SessionInputDelivery::Refused
    );
    assert_eq!(
        transport
            .write_bracketed_paste_and_keys_for_pane(
                &target,
                "%999999",
                "line1\nline2".to_string(),
                vec![SessionInputKey::Enter],
                false,
            )
            .await,
        SessionInputDelivery::Refused
    );
    assert_eq!(
        transport
            .write_bracketed_paste_and_keys_for_pane(
                &target,
                &shell_pane.pane_id,
                "line1\x1b[201~evil".to_string(),
                vec![SessionInputKey::Enter],
                false,
            )
            .await,
        SessionInputDelivery::Refused
    );

    let delivery = transport
        .write_bracketed_paste_and_keys_for_pane(
            &target,
            &shell_pane.pane_id,
            "printf ok\n\t# line2".to_string(),
            vec![SessionInputKey::Enter],
            false,
        )
        .await;
    assert_eq!(delivery, SessionInputDelivery::Applied);

    let _ = tmux.kill_session(&sess).await;
}
