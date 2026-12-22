#![cfg(unix)]

use nession_codex::{native_activity, require_idle};
use nession_coding_agent::{Refusal, RuntimeActivity};
use serde_json::json;

#[test]
fn refuses_active_waiting_and_unknown_before_sending() {
    let active = json!({"type":"active","activeFlags":[]});
    let waiting = json!({"type":"active","activeFlags":["waitingOnApproval"]});
    assert_eq!(native_activity(&active), RuntimeActivity::Busy);
    assert_eq!(native_activity(&waiting), RuntimeActivity::Waiting);
    assert_eq!(require_idle(&active), Err(Refusal::Conflict));
    assert_eq!(require_idle(&waiting), Err(Refusal::Conflict));
    assert_eq!(
        require_idle(&json!({"type":"notLoaded"})),
        Err(Refusal::Unavailable)
    );
    assert_eq!(
        require_idle(&json!({"type":"newStatus"})),
        Err(Refusal::Unavailable)
    );
    assert_eq!(require_idle(&json!({"type":"idle"})), Ok(()));
}

#[test]
fn runtime_reference_fences_pid_reuse_and_session_recreation() {
    use nession_codex::runtime_reference;
    use nession_coding_agent::SessionRef;

    let target = SessionRef {
        agent_id: "agent".into(),
        session: "session".into(),
    };
    let observed = runtime_reference(&target, "session-instance", "%0", 42, (10, 50));
    assert_eq!(
        observed,
        runtime_reference(&target, "session-instance", "%0", 42, (10, 50))
    );
    assert_ne!(
        observed,
        runtime_reference(&target, "session-instance", "%0", 42, (10, 51))
    );
    assert_ne!(
        observed,
        runtime_reference(&target, "next-instance", "%0", 42, (10, 50))
    );
}

#[tokio::test]
async fn manual_codex_tui_refuses_unsupported_while_mismatched_refuses_conflict() {
    use std::path::PathBuf;
    use std::sync::Arc;

    use async_trait::async_trait;
    use nession_codex::{runtime_reference, CodexProvider, Host, LaunchContext, Window};
    use nession_coding_agent::{
        CancelTarget, CodingAgentService, ConversationRef, EnterTarget, GuardedRuntime,
        HistoryScope, HistoryScopeResolver, HistorySelector, MutationAuthority, Provider,
        RuntimeRef, SessionRef,
    };

    struct ManualCodexHost {
        observed: RuntimeRef,
    }

    #[async_trait]
    impl HistoryScopeResolver for ManualCodexHost {
        async fn resolve(
            &self,
            agent_id: &str,
            provider_id: &str,
            _: HistorySelector<'_>,
        ) -> Result<HistoryScope, Refusal> {
            Ok(HistoryScope {
                agent_id: agent_id.into(),
                provider_id: provider_id.into(),
                storage_scope_id: "codex-home".into(),
            })
        }
    }

    #[async_trait]
    impl Host for ManualCodexHost {
        async fn context(&self, _: &EnterTarget) -> Result<LaunchContext, Refusal> {
            Err(Refusal::Unsupported)
        }
        async fn discover(&self, _: &SessionRef) -> Result<Vec<RuntimeRef>, Refusal> {
            Ok(vec![self.observed.clone()])
        }
        async fn history_root(&self, _: &HistoryScope) -> Result<PathBuf, Refusal> {
            Err(Refusal::Unsupported)
        }
        async fn verify_unowned(&self, _: &ConversationRef) -> Result<(), Refusal> {
            Ok(())
        }
        async fn verify_writer(
            &self,
            _: &LaunchContext,
            _: &Window,
            _: &ConversationRef,
        ) -> Result<(), Refusal> {
            Ok(())
        }
        async fn claim_thread(
            &self,
            _: &LaunchContext,
            _: &Window,
            _: &ConversationRef,
        ) -> Result<(), Refusal> {
            Ok(())
        }
        async fn launch(
            &self,
            _: &LaunchContext,
            _: &str,
            _: Vec<String>,
        ) -> Result<Window, Refusal> {
            Err(Refusal::Unsupported)
        }
        async fn exists(&self, _: &LaunchContext, _: &Window) -> Result<bool, Refusal> {
            Ok(false)
        }
        async fn startup_screen(&self, _: &LaunchContext, _: &Window) -> Result<String, Refusal> {
            Ok(String::new())
        }
        async fn focus(&self, _: &LaunchContext, _: &Window) -> Result<(), Refusal> {
            Ok(())
        }
        async fn close(&self, _: &LaunchContext, _: &Window) -> Result<(), Refusal> {
            Ok(())
        }
    }

    let session = SessionRef {
        agent_id: "agent-1".into(),
        session: "dev".into(),
    };
    let manual_ref = runtime_reference(&session, "inst-1", "%1", 77, (100, 1));
    let host = Arc::new(ManualCodexHost {
        observed: manual_ref.clone(),
    });
    let provider = Arc::new(CodexProvider::new(host.clone()));
    let service =
        CodingAgentService::new("agent-1", [provider as Arc<dyn Provider>], host).unwrap();
    let authority = MutationAuthority {
        caller: "operator",
        session: &session,
        instance: "inst-1",
    };

    let matching = GuardedRuntime {
        runtime_ref: manual_ref.clone(),
        expected_conversation_ref: None,
    };
    assert_eq!(
        service
            .submit(&authority, &matching, "codex-sub", "hi")
            .await,
        Err(Refusal::Unsupported)
    );
    assert_eq!(
        service
            .cancel(
                &authority,
                &CancelTarget {
                    target: matching.clone(),
                    expected_native_turn_ref: None,
                },
                "codex-cancel",
            )
            .await,
        Err(Refusal::Unsupported)
    );
    assert_eq!(
        service.exit(&authority, &matching, "codex-exit").await,
        Err(Refusal::Unsupported)
    );

    let mut mismatched = matching;
    mismatched.runtime_ref.runtime_instance_id = "stale-ref".into();
    assert_eq!(
        service
            .submit(&authority, &mismatched, "codex-stale", "hi")
            .await,
        Err(Refusal::Conflict)
    );
}
