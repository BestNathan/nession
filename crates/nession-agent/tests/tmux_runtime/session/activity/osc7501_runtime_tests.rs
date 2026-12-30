//! Real-tmux runtime verification of native OSC 7501 ingestion (#5807 SC-03).
//!
//! Runs against an isolated private tmux socket provided by
//! `scripts/tmux-run-socket.sh` / `./gates/run rust-test-integration`.

use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use base64::{engine::general_purpose, Engine as _};
use nession_agent::agy_binding::{AGY_CLI_OSC7501_ENV, AGY_CLI_OSC7501_ON};
use nession_agent::session::activity::{
    contexts_from_tmux, BackgroundOsc7501Observer, Osc7501State, Osc7501Store,
};
use nession_agent::session::events::{SessionEventOutbox, SessionEventProducer};
use nession_agent::tmux::control::ControlModeSession;
use nession_agent::tmux::manager::SessionManager;
use nession_protocol::contracts::session::v1::{
    SessionAttentionReason, SessionEventDetail, SessionEventType,
};
use tokio::time::{sleep, timeout};

use crate::test_support::TestSession;

async fn wait_for_osc_state(
    store: &Osc7501Store,
    session_name: &str,
    instance_id: &str,
    pane_id: &str,
    expected: Option<Osc7501State>,
) {
    timeout(Duration::from_secs(10), async {
        loop {
            let current = store
                .get(session_name, instance_id, pane_id)
                .map(|status| status.state);
            if current == expected {
                return;
            }
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "timed out waiting for OSC 7501 state {expected:?} on {session_name} {pane_id}; last={:?}",
            store.get(session_name, instance_id, pane_id)
        )
    });
}

#[tokio::test]
async fn new_and_upgraded_sessions_receive_agy_osc7501_env_and_passthrough() -> anyhow::Result<()> {
    let manager = SessionManager::new();
    let session = TestSession::new("osc7501-env");
    manager
        .create_session(session.name(), 80, 24, "/tmp", &[])
        .await?;

    // Fresh Session carries AGY_CLI_OSC7501=on.
    assert_eq!(
        manager
            .get_session_env(session.name(), AGY_CLI_OSC7501_ENV)
            .await?,
        Some(AGY_CLI_OSC7501_ON.to_string())
    );

    // Simulate an older pre-#5807 Session missing AGY_CLI_OSC7501, then upgrade.
    let _ = manager
        .tmux_dep()
        .cmd()
        .output(&[
            "set-environment",
            "-t",
            &format!("={}:", session.name()),
            "-u",
            AGY_CLI_OSC7501_ENV,
        ])
        .await?;
    assert_eq!(
        manager
            .get_session_env(session.name(), AGY_CLI_OSC7501_ENV)
            .await?,
        None
    );

    let upgraded = manager.ensure_observation_env_for_existing_sessions().await;
    assert!(upgraded >= 1);
    assert_eq!(
        manager
            .get_session_env(session.name(), AGY_CLI_OSC7501_ENV)
            .await?,
        Some(AGY_CLI_OSC7501_ON.to_string())
    );

    // Verify tmux allow-passthrough is enabled (`all` on 3.4+, `on` on 3.3).
    let version = manager.tmux_dep().cmd().output(&["-V"]).await?.stdout;
    let version_str = String::from_utf8_lossy(&version);
    if version_str.contains("3.4")
        || version_str.contains("3.5")
        || version_str.contains("3.6")
        || version_str.contains("3.7")
    {
        let opt = manager
            .tmux_dep()
            .cmd()
            .output(&["show-options", "-gv", "allow-passthrough"])
            .await?;
        assert!(opt.status.success());
        assert_eq!(String::from_utf8_lossy(&opt.stdout).trim(), "all");
    }

    Ok(())
}

#[tokio::test]
async fn attached_control_mode_observes_osc7501_without_altering_pty_bytes() -> anyhow::Result<()> {
    let manager = SessionManager::new();
    let session = TestSession::new("osc7501-attached");
    manager
        .create_session(session.name(), 80, 24, "/tmp", &[])
        .await?;

    let instance_id = manager.session_instance_id(session.name()).await?;
    let panes = manager.list_panes().await?;
    let pane = panes
        .iter()
        .find(|p| p.session_name == session.name())
        .expect("pane exists");
    let pane_id = pane.pane_id.clone();

    let outbox = SessionEventOutbox::in_memory("agent-test");
    let producer = Arc::new(SessionEventProducer::new(Arc::clone(&outbox)));
    let store = Arc::new(Osc7501Store::new().with_event_producer(producer));

    let tapped = Arc::new(Mutex::new(Vec::<u8>::new()));
    let tap_store = Arc::clone(&store);
    let tap_inst = instance_id.clone();
    let tap_bytes = Arc::clone(&tapped);
    let (mut control, mut output, _resize, _capture) = ControlModeSession::attach_with_tap(
        &manager.tmux_dep(),
        session.name(),
        80,
        24,
        Some(50),
        Some(Arc::new(move |sess, pid, bytes| {
            tap_bytes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .extend_from_slice(bytes);
            let _ = tap_store.feed_bytes(sess, &tap_inst, pid, bytes, SystemTime::now());
        })),
    )
    .await?;

    let forwarded = Arc::new(Mutex::new(Vec::<u8>::new()));
    let forwarded_clone = Arc::clone(&forwarded);
    let drain = tokio::spawn(async move {
        while let Some(chunk) = output.recv().await {
            forwarded_clone
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .extend_from_slice(&chunk);
        }
    });

    let msg_b64 = general_purpose::STANDARD.encode("Allow test command?");
    control
        .write_input(b"printf 'MARK-1\\033]7501;state=working:app=agy\\007'\n")
        .await?;
    wait_for_osc_state(
        &store,
        session.name(),
        &instance_id,
        &pane_id,
        Some(Osc7501State::Working),
    )
    .await;

    control
        .write_input(
            format!(
                "printf '\\033]7501;state=blocked:kind=permission:app=agy:msg={msg_b64}\\033\\\\'\n"
            )
            .as_bytes(),
        )
        .await?;
    wait_for_osc_state(
        &store,
        session.name(),
        &instance_id,
        &pane_id,
        Some(Osc7501State::Blocked),
    )
    .await;

    let events = outbox.next_ready_batch(50);
    assert!(events.iter().any(|e| matches!(
        &e.detail,
        SessionEventDetail::AttentionRequired {
            reason: SessionAttentionReason::Approval,
            summary,
            ..
        } if summary == "Allow test command?"
    )));

    control
        .write_input(b"printf '\\033]7501;state=idle:app=agy\\007'\n")
        .await?;
    wait_for_osc_state(
        &store,
        session.name(),
        &instance_id,
        &pane_id,
        Some(Osc7501State::Idle),
    )
    .await;

    control
        .write_input(b"printf '\\033]7501;state=clear\\007MARK-END\\n'\n")
        .await?;
    wait_for_osc_state(&store, session.name(), &instance_id, &pane_id, None).await;

    // Wait briefly for MARK-END to be forwarded cleanly.
    timeout(Duration::from_secs(5), async {
        loop {
            let text = String::from_utf8_lossy(
                &forwarded
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            )
            .into_owned();
            if text.contains("MARK-END") {
                return;
            }
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("forwarded stream contains MARK-END");

    let events = outbox.next_ready_batch(50);
    assert!(events
        .iter()
        .any(|e| e.event_type == SessionEventType::AttentionResolved));

    let fwd_text = String::from_utf8_lossy(
        &forwarded
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    )
    .into_owned();
    assert!(fwd_text.contains("MARK-1"));
    assert!(fwd_text.contains("7501;state=working:app=agy"));

    let _ = control.close().await;
    drain.abort();
    Ok(())
}

#[tokio::test]
async fn background_observer_tracks_unattached_pane_and_retires_on_exit() -> anyhow::Result<()> {
    let manager = Arc::new(SessionManager::new());
    let session = TestSession::new("osc7501-bg");
    manager
        .create_session(session.name(), 80, 24, "/tmp", &[])
        .await?;

    let instance_id = manager.session_instance_id(session.name()).await?;
    let sessions = manager.list_sessions().await?;
    let panes = manager.list_panes().await?;
    let pane_id = panes
        .iter()
        .find(|p| p.session_name == session.name())
        .expect("pane exists")
        .pane_id
        .clone();

    let outbox = SessionEventOutbox::in_memory("agent-test");
    let producer = Arc::new(SessionEventProducer::new(Arc::clone(&outbox)));
    let store = Arc::new(Osc7501Store::new().with_event_producer(producer));
    let initial_contexts = contexts_from_tmux(&sessions, &panes);
    store.sync_inventory(&initial_contexts, 1_000);

    let observer = BackgroundOsc7501Observer::new(Arc::clone(&manager), Arc::clone(&store));
    observer.reconcile_sessions(&sessions, |_| false).await;
    assert_eq!(observer.active_client_count(session.name()), 1);

    // Confirm adjusted attached_clients stays 0 for an unattached background Session.
    let after_attach = manager.list_sessions().await?;
    let raw = after_attach
        .iter()
        .find(|s| s.name == session.name())
        .expect("session present");
    assert_eq!(
        raw.attached_clients
            .saturating_sub(observer.active_client_count(session.name())),
        0
    );

    // Emit OSC 7501 directly into the unattached Pane via `send-keys`.
    let target = format!("={}:", session.name());
    manager
        .tmux_dep()
        .cmd()
        .output(&[
            "send-keys",
            "-t",
            &target,
            "printf '\\033]7501;state=working:app=agy\\007'",
            "Enter",
        ])
        .await?;
    wait_for_osc_state(
        &store,
        session.name(),
        &instance_id,
        &pane_id,
        Some(Osc7501State::Working),
    )
    .await;

    manager
        .tmux_dep()
        .cmd()
        .output(&[
            "send-keys",
            "-t",
            &target,
            "printf '\\033]7501;state=blocked:kind=auth:app=agy\\007'",
            "Enter",
        ])
        .await?;
    wait_for_osc_state(
        &store,
        session.name(),
        &instance_id,
        &pane_id,
        Some(Osc7501State::Blocked),
    )
    .await;

    // Simulate foreground workload change (e.g., process exiting back to shell):
    // store retires stale status and resolves open OSC 7501 blocker.
    let mut exited_contexts = initial_contexts.clone();
    if let Some(ctx) = exited_contexts
        .iter_mut()
        .find(|c| c.session_name == session.name() && c.pane_id == pane_id)
    {
        if let Some(fg) = ctx.foreground.as_mut() {
            fg.reference = format!("{pane_id}:exited-to-shell");
            fg.command = Some("sh".to_string());
        }
    }
    store.sync_inventory(&exited_contexts, 2_000);
    assert!(store.get(session.name(), &instance_id, &pane_id).is_none());

    let events = outbox.next_ready_batch(50);
    assert!(events.iter().any(|e| matches!(
        &e.detail,
        SessionEventDetail::AttentionRequired {
            reason: SessionAttentionReason::Auth,
            ..
        }
    )));
    assert!(events
        .iter()
        .any(|e| e.event_type == SessionEventType::AttentionResolved));

    observer.shutdown().await;
    assert_eq!(observer.active_client_count(session.name()), 0);
    Ok(())
}
