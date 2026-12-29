use chrono::Utc;
use nession_coding_agent::{
    Binding, ConversationRef, Freshness, HistoryScope, ObservationSource, ProcessPresence,
    RuntimeActivity, RuntimeControlMode, RuntimeObservation, RuntimeRef, SessionRef,
};
fn make_obs(
    session: &str,
    instance_id: &str,
    provider_id: &str,
    conv_id: Option<&str>,
    activity: RuntimeActivity,
    waiting_reason: Option<&str>,
    binding_reason: Option<&str>,
) -> RuntimeObservation {
    let binding = match conv_id {
        Some(id) => Binding::Verified {
            conversation_ref: ConversationRef {
                scope: HistoryScope {
                    agent_id: "agent-1".into(),
                    provider_id: provider_id.into(),
                    storage_scope_id: "scope-1".into(),
                },
                provider_conversation_id: id.into(),
            },
        },
        None => Binding::Unbound,
    };
    RuntimeObservation {
        runtime_ref: RuntimeRef {
            target: SessionRef {
                agent_id: "agent-1".into(),
                session: session.into(),
            },
            session_instance_id: instance_id.into(),
            runtime_instance_id: format!("rt-{instance_id}"),
            provider_id: provider_id.into(),
        },
        process: ProcessPresence::Running,
        activity,
        waiting_reason: waiting_reason.map(str::to_string),
        native_turn_ref: None,
        binding,
        observed_at: Utc::now(),
        source: ObservationSource::Provider,
        freshness: Freshness::Current,
        control_mode: Some(RuntimeControlMode::ObservationOnly),
        recovery_hint: None,
        control_transport: None,
        delivery_guarantee: None,
        binding_reason: binding_reason.map(str::to_string),
        last_verified_conversation_ref: None,
    }
}

use nession_agent::session::events::{SessionEventOutbox, SessionEventProducer};
use nession_coding_agent::CodingAgentService;
struct EmptyScopeResolver;

#[async_trait::async_trait]
impl nession_coding_agent::HistoryScopeResolver for EmptyScopeResolver {
    async fn resolve(
        &self,
        _agent_id: &str,
        _provider_id: &str,
        _selector: nession_coding_agent::HistorySelector<'_>,
    ) -> Result<nession_coding_agent::HistoryScope, nession_coding_agent::Refusal> {
        Err(nession_coding_agent::Refusal::NotFound)
    }
}
struct StubProvider {
    fail: std::sync::atomic::AtomicBool,
}

#[async_trait::async_trait]
impl nession_coding_agent::Provider for StubProvider {
    fn descriptor(&self) -> nession_coding_agent::ProviderDescriptor {
        nession_coding_agent::ProviderDescriptor {
            provider_id: "agy".into(),
            display_name: "AGY Stub".into(),
        }
    }

    async fn status(
        &self,
        session: &nession_coding_agent::SessionRef,
    ) -> Result<nession_coding_agent::Discovery, nession_coding_agent::Refusal> {
        if self.fail.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(nession_coding_agent::Refusal::Unavailable);
        }
        Ok(nession_coding_agent::Discovery::Present {
            observation: Box::new(make_obs(
                &session.session,
                "inst-live",
                "agy",
                Some("conv-stub-1"),
                nession_coding_agent::RuntimeActivity::Busy,
                None,
                None,
            )),
        })
    }

    async fn enter(
        &self,
        _target: &nession_coding_agent::EnterTarget,
    ) -> Result<nession_coding_agent::EnterOutcome, nession_coding_agent::Refusal> {
        Err(nession_coding_agent::Refusal::Unsupported)
    }

    async fn submit(
        &self,
        _target: &nession_coding_agent::GuardedRuntime,
        _prompt: &str,
    ) -> nession_coding_agent::SubmitOutcome {
        nession_coding_agent::SubmitOutcome::RefusedBeforeSend {
            reason: nession_coding_agent::Refusal::Unsupported,
        }
    }

    async fn cancel(
        &self,
        _target: &nession_coding_agent::CancelTarget,
    ) -> Result<nession_coding_agent::CancelOutcome, nession_coding_agent::Refusal> {
        Err(nession_coding_agent::Refusal::Unsupported)
    }

    async fn exit(
        &self,
        _target: &nession_coding_agent::GuardedRuntime,
    ) -> Result<nession_coding_agent::ExitOutcome, nession_coding_agent::Refusal> {
        Err(nession_coding_agent::Refusal::Unsupported)
    }

    async fn conversations(
        &self,
        _scope: &nession_coding_agent::HistoryScope,
    ) -> Result<nession_coding_agent::HistorySnapshot, nession_coding_agent::Refusal> {
        Err(nession_coding_agent::Refusal::Unsupported)
    }

    async fn messages(
        &self,
        _conversation: &nession_coding_agent::ConversationRef,
    ) -> Result<nession_coding_agent::MessageSnapshot, nession_coding_agent::Refusal> {
        Err(nession_coding_agent::Refusal::Unsupported)
    }
}

use nession_agent::coding_agent_observer::*;
use nession_agent::tmux::manager::SessionManager;
use std::sync::Arc;

#[tokio::test]
async fn reconcile_all_and_existing_session_env_reapply_work_on_private_tmux_session() {
    let dir = tempfile::tempdir().expect("tempdir");
    let outbox = SessionEventOutbox::in_memory("agent-1");
    let producer = Arc::new(SessionEventProducer::new(Arc::clone(&outbox)));
    let tmux = Arc::new(SessionManager::new());
    let stub = Arc::new(StubProvider {
        fail: std::sync::atomic::AtomicBool::new(false),
    });
    let service = Arc::new(
        CodingAgentService::new(
            "agent-1",
            vec![stub as Arc<dyn nession_coding_agent::Provider>],
            Arc::new(EmptyScopeResolver),
        )
        .expect("service"),
    );
    let observer = CodingAgentObserver::new("agent-1", Arc::clone(&tmux), service, producer);

    let name = format!(
        "obs-test-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() % 1_000_000)
    );
    tmux.create_session(&name, 80, 24, &dir.path().to_string_lossy(), &[])
        .await
        .expect("create private session");

    let _ = tmux.ensure_observation_env_for_existing_sessions().await;
    assert_eq!(
        tmux.ensure_observation_env_for_existing_sessions().await,
        0,
        "second reapply pass must be idempotent"
    );

    observer.reconcile_all("test-sweep", true).await;
    assert!(observer.metrics().reconcile_runs >= 1);

    let _ = tmux.kill_session(&name).await;
}
