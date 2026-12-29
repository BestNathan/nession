#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]
//! Cross-crate initial inventory/Activity admission ordering tests (#4291).
//!
//! Moved from `nession-agent/src/sync/session_watcher.rs` into
//! `nession-workspace-tests` (#5777 M5b) to break the `nession-agent` ->
//! `nession-server` dev-dependency cycle.

use std::path::Path;
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use nession_agent::connection::outbox::OutboxFrames;
use nession_agent::connection::ServerClientHandle;
use nession_agent::session::activity::{
    ActivityLevel, ActivityState, SessionActivityContext, SessionActivityCoordinator,
    SessionActivityProvider, WorkloadClass,
};
use nession_agent::sync::session_watcher::SessionWatcher;
use nession_agent::tmux::cmd::TmuxCmd;
use nession_agent::tmux::manager::SessionManager;
use nession_protocol::contracts::session::v1::SessionActivityView;
use nession_server::registry::{SessionInfo as ServerSessionInfo, SessionRegistry, SessionStatus};
use tokio_tungstenite::tungstenite::Message as WsMessage;

use super::FakeTmux;

const FAKE_TIMEOUT: Duration = Duration::from_secs(5);

const ACTIVITY_LISTING: &str = "\
case \"$1\" in\n\
list-sessions)\n\
  case \"$3\" in\n\
    '#{session_id}|#{session_name}') printf '%s\\n' '$0|dev' ;;\n\
    *) printf '%s\\n' 'dev|inc-1|||1000|1|0|80|24|/tmp|bash' ;;\n\
  esac ;;\n\
list-panes) printf '%s\\n' '$0|@1|1|%1|0|123|/dev/ttys001|0|1|1|bash|w' ;;\n\
esac\n";

struct SwitchableProvider {
    state: Arc<AtomicU8>,
    sequence: AtomicU64,
}

#[async_trait::async_trait]
impl SessionActivityProvider for SwitchableProvider {
    fn id(&self) -> &'static str {
        "fixture-shell"
    }

    fn class(&self) -> WorkloadClass {
        WorkloadClass::GenericShell
    }

    async fn probe(
        &self,
        _context: &SessionActivityContext,
    ) -> anyhow::Result<Option<ActivityLevel>> {
        let state = if self.state.load(Ordering::Relaxed) == 0 {
            ActivityState::Idle
        } else {
            ActivityState::Working
        };
        Ok(Some(ActivityLevel {
            state,
            attention: None,
            workload_ref: Some("fixture".to_string()),
            source_generation: self.sequence.fetch_add(1, Ordering::Relaxed) + 1,
            observed_at: SystemTime::now(),
        }))
    }
}

fn manager_at(dir: &Path) -> SessionManager {
    let mut manager = SessionManager::new();
    manager.with_tmux_cmd_for_test(TmuxCmd::new(
        dir.join("tmux").to_string_lossy().into_owned(),
        dir.join("tmux.sock"),
    ));
    manager.with_timeouts_for_test(FAKE_TIMEOUT, FAKE_TIMEOUT, FAKE_TIMEOUT);
    manager
}

fn working_watcher(dir: &Path) -> (SessionWatcher, ServerClientHandle, OutboxFrames) {
    FakeTmux::new(dir, ACTIVITY_LISTING).expect("install fake tmux");
    let (handle, frames) = ServerClientHandle::test_handle_for_test(true);
    let activity = SessionActivityCoordinator::new(
        "agent-a",
        vec![Arc::new(SwitchableProvider {
            state: Arc::new(AtomicU8::new(1)),
            sequence: AtomicU64::new(0),
        })],
    )
    .expect("one provider composes");
    let watcher =
        SessionWatcher::new(handle.clone(), Arc::new(manager_at(dir)), 5).with_activity(activity);
    (watcher, handle, frames)
}

fn drain_frames(frames: &mut OutboxFrames) -> Vec<(String, serde_json::Value)> {
    let mut drained = Vec::new();
    while let Some(frame) = frames.try_next() {
        let WsMessage::Text(text) = frame else {
            continue;
        };
        let parsed: serde_json::Value = serde_json::from_str(&text).expect("frame JSON");
        let msg_type = parsed
            .get("msg_type")
            .and_then(serde_json::Value::as_str)
            .expect("a frame states its message type")
            .to_string();
        let payload = parsed
            .get("payload")
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        drained.push((msg_type, payload));
    }
    drained
}

fn of_kind<'a>(
    drained: &'a [(String, serde_json::Value)],
    msg_type: &str,
) -> Vec<&'a serde_json::Value> {
    drained
        .iter()
        .filter(|(kind, _)| kind == msg_type)
        .map(|(_, payload)| payload)
        .collect()
}

async fn server_registry() -> SessionRegistry {
    let db = Arc::new(
        nession_server::db::Database::new(":memory:")
            .await
            .expect("in-memory Server database"),
    );
    SessionRegistry::new(db)
}

async fn apply_frame(reg: &SessionRegistry, kind: &str, payload: &serde_json::Value) {
    let agent_id = payload["agent_id"].as_str().expect("frame names its agent");
    let session_name = payload["session_name"]
        .as_str()
        .expect("frame names its session");
    let session_id = format!("{agent_id}:{session_name}");
    match kind {
        "server.agent.session-update" => {
            let status = payload["status"]
                .as_str()
                .expect("update states its status");
            if status == "gone" {
                reg.remove(&session_id).await;
                return;
            }
            let status = match status {
                "active" => SessionStatus::Active,
                "detached" => SessionStatus::Detached,
                other => panic!("unexpected inventory status {other}"),
            };
            reg.update_session(ServerSessionInfo {
                session_id,
                agent_id: agent_id.to_string(),
                session_name: session_name.to_string(),
                status,
                window_count: u32::try_from(payload["window_count"].as_u64().unwrap_or(0))
                    .unwrap_or(0),
                attached_clients: u32::try_from(payload["attached_clients"].as_u64().unwrap_or(0))
                    .unwrap_or(0),
                foreground_command: payload["foreground_command"].as_str().map(str::to_string),
                working_dir: None,
                instance_id: payload["instance_id"].as_str().map(str::to_string),
                server_instance_id: None,
                native_session_id: None,
                parent: None,
                metadata: None,
                activity: None,
                activity_epoch: None,
                activity_generation: 0,
                created_at: chrono::Utc::now(),
                last_activity: chrono::Utc::now(),
            })
            .await;
        }
        "server.agent.session-activity" => {
            let view = SessionActivityView {
                state: payload["state"]
                    .as_str()
                    .expect("level states its state")
                    .to_string(),
                attention: payload["attention"].as_str().map(str::to_string),
                capability_id: payload["capability_id"].as_str().map(str::to_string),
                observed_at_ms: payload["observed_at_ms"].as_i64().unwrap_or(0),
            };
            reg.update_activity(
                agent_id,
                session_name,
                nession_server::registry::session::ActivityFence {
                    instance_id: payload["instance_id"]
                        .as_str()
                        .expect("level names its incarnation"),
                    server_instance_id: None,
                },
                payload["epoch"].as_str().expect("level names its epoch"),
                payload["generation"]
                    .as_u64()
                    .expect("level names its generation"),
                view,
            )
            .await;
        }
        other => panic!("unexpected frame kind {other}"),
    }
}

fn activity_first(drained: Vec<(String, serde_json::Value)>) -> Vec<(String, serde_json::Value)> {
    let (mut levels, mut inventory): (Vec<_>, Vec<_>) = drained
        .into_iter()
        .partition(|(kind, _)| kind == "server.agent.session-activity");
    levels.append(&mut inventory);
    levels
}

#[tokio::test]
async fn sc01_activity_forced_before_inventory_converges_to_the_agents_stable_level() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut watcher, _handle, mut frames) = working_watcher(dir.path());

    watcher
        .poll_and_sync_for_test()
        .await
        .expect("initial poll");
    let drained = drain_frames(&mut frames);
    assert_eq!(of_kind(&drained, "server.agent.session-update").len(), 1);
    let levels = of_kind(&drained, "server.agent.session-activity");
    assert_eq!(levels.len(), 1);
    assert_eq!(levels[0]["state"], "working");
    let published_level = levels[0].clone();

    let reg = server_registry().await;
    for (kind, payload) in activity_first(drained) {
        apply_frame(&reg, &kind, &payload).await;
    }

    let stored = reg
        .get("test-agent:dev")
        .await
        .expect("the row is admitted");
    let level = stored.activity.expect("the level converged at admission");
    assert_eq!(level.state, "working");
    assert_eq!(level.capability_id.as_deref(), Some("fixture-shell"));
    assert_eq!(stored.activity_generation, 1);
    assert_eq!(stored.instance_id.as_deref(), Some("inc-1"));
    let recency = stored.last_activity;

    let mut stale_incarnation = published_level.clone();
    stale_incarnation["instance_id"] = serde_json::json!("inc-2");
    stale_incarnation["generation"] = serde_json::json!(9);
    apply_frame(&reg, "server.agent.session-activity", &stale_incarnation).await;
    let mut stale_generation = published_level.clone();
    stale_generation["state"] = serde_json::json!("idle");
    apply_frame(&reg, "server.agent.session-activity", &stale_generation).await;

    let stored = reg.get("test-agent:dev").await.unwrap();
    assert_eq!(stored.activity.unwrap().state, "working");
    assert_eq!(stored.activity_generation, 1);
    assert_eq!(
        stored.last_activity, recency,
        "activity is not Session interaction recency"
    );
}

#[tokio::test]
async fn sc02_unchanged_activity_is_silent_and_a_reconnect_resync_restores_both_projections() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut watcher, handle, mut frames) = working_watcher(dir.path());

    watcher
        .poll_and_sync_for_test()
        .await
        .expect("initial poll");
    let reg = server_registry().await;
    for (kind, payload) in activity_first(drain_frames(&mut frames)) {
        apply_frame(&reg, &kind, &payload).await;
    }
    assert_eq!(
        reg.get("test-agent:dev")
            .await
            .unwrap()
            .activity
            .unwrap()
            .state,
        "working"
    );

    for _ in 0..3 {
        watcher
            .poll_and_sync_for_test()
            .await
            .expect("unchanged poll");
        assert!(
            drain_frames(&mut frames).is_empty(),
            "an unchanged Session is silent on both keys"
        );
    }

    reg.remove_by_agent("test-agent").await;
    assert!(reg.get("test-agent:dev").await.is_none());
    handle.mark_sync_needed();

    watcher
        .poll_and_sync_for_test()
        .await
        .expect("first resync poll");
    handle.mark_sync_needed();
    watcher
        .poll_and_sync_for_test()
        .await
        .expect("second resync poll");
    assert!(!handle.is_sync_needed());
    let drained = drain_frames(&mut frames);
    assert_eq!(
        of_kind(&drained, "server.agent.session-update").len(),
        1,
        "the inventory coalesced to one frame"
    );
    let levels = of_kind(&drained, "server.agent.session-activity");
    assert_eq!(levels.len(), 1, "the Activity coalesced to one frame");
    assert_eq!(levels[0]["state"], "working");
    assert_eq!(
        levels[0]["generation"], 3,
        "the newest restatement survived the supersession"
    );

    for (kind, payload) in activity_first(drained) {
        apply_frame(&reg, &kind, &payload).await;
    }
    let stored = reg.get("test-agent:dev").await.expect("inventory restored");
    assert_eq!(stored.instance_id.as_deref(), Some("inc-1"));
    assert_eq!(stored.activity.expect("Activity restored").state, "working");
    assert_eq!(stored.activity_generation, 3);

    watcher
        .poll_and_sync_for_test()
        .await
        .expect("settled poll");
    assert!(drain_frames(&mut frames).is_empty());
}
