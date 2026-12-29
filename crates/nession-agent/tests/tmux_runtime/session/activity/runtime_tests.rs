//! Relocated from `crates/nession-agent/src/session/activity/mod.rs` (#5777 M5a).

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use crate::test_support::TestSession;
use nession_agent::session::activity::*;
use nession_agent::tmux::manager::SessionManager;
use nession_agent::tmux::pty::PtySession;
use tokio::time::timeout;

struct WorkingProvider;

#[async_trait::async_trait]
impl SessionActivityProvider for WorkingProvider {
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
        Ok(Some(ActivityLevel {
            state: ActivityState::Working,
            attention: None,
            workload_ref: Some("fixture-work".to_string()),
            source_generation: 1,
            observed_at: SystemTime::now(),
        }))
    }
}

struct FailingSpecializedProvider;

#[async_trait::async_trait]
impl SessionActivityProvider for FailingSpecializedProvider {
    fn id(&self) -> &'static str {
        "fixture-specialized"
    }

    fn class(&self) -> WorkloadClass {
        WorkloadClass::Specialized
    }

    async fn probe(
        &self,
        _context: &SessionActivityContext,
    ) -> anyhow::Result<Option<ActivityLevel>> {
        anyhow::bail!("the fixture cannot determine its business state")
    }
}

async fn inventory(manager: &SessionManager) -> anyhow::Result<Vec<SessionActivityContext>> {
    let sessions = manager.list_sessions().await?;
    let panes = manager.list_panes().await?;
    Ok(contexts_from_tmux(&sessions, &panes))
}

#[tokio::test]
async fn a_real_pane_keeps_its_terminal_while_activity_reconciles() -> anyhow::Result<()> {
    let manager = SessionManager::new();
    let session = TestSession::new("activity");
    manager
        .create_session(session.name(), 80, 24, "/tmp", &[])
        .await?;

    let (mut pty, mut output) = PtySession::attach(&manager.tmux_dep(), session.name(), 80, 24)?;

    let activity = SessionActivityCoordinator::new("test-agent", vec![Arc::new(WorkingProvider)])
        .expect("one provider composes");
    let contexts = inventory(&manager).await?;
    let snapshot = activity
        .reconcile(&contexts)
        .await
        .into_iter()
        .find(|snapshot| snapshot.session_name == session.name())
        .expect("the fixture Session is observed");
    assert_eq!(snapshot.state, ActivityState::Working);
    assert_eq!(snapshot.panes.len(), 1);
    assert!(snapshot.panes[0].pane_id.starts_with('%'));

    // Input still reaches the real shell while Activity holds a level.
    pty.write(b"printf 'ACTIVITY-MARK\\n'\n")?;
    let mut seen = Vec::new();
    let echoed = timeout(Duration::from_secs(15), async {
        while let Some(chunk) = output.recv().await {
            seen.extend_from_slice(&chunk);
            if String::from_utf8_lossy(&seen).contains("ACTIVITY-MARK") {
                return true;
            }
        }
        false
    })
    .await
    .expect("the terminal answers before the deadline");
    assert!(echoed, "the real shell echoed the marker");

    pty.resize(100, 30)?;
    assert_eq!(pty.viewport(), (100, 30));

    // A probe that cannot establish ownership must not invent idle or
    // working, and must not be masked by the generic provider.
    let unknown = SessionActivityCoordinator::new(
        "test-agent",
        vec![
            Arc::new(FailingSpecializedProvider),
            Arc::new(WorkingProvider),
        ],
    )
    .expect("distinct capabilities compose");
    let snapshot = unknown.reconcile(&contexts).await;
    let fixture = snapshot
        .iter()
        .find(|snapshot| snapshot.session_name == session.name())
        .expect("the fixture Session is still observed");
    assert_eq!(fixture.state, ActivityState::Unknown);
    assert_eq!(fixture.panes[0].owner, None);

    // Ending the Session retires its Activity with the same verified
    // enumeration: no stale `working` outlives the Pane.
    manager.kill_session(session.name()).await?;
    activity.reconcile(&inventory(&manager).await?).await;
    assert!(
        activity.snapshot(session.name()).is_none(),
        "a Session absent from the verified inventory has no projected activity"
    );
    Ok(())
}
