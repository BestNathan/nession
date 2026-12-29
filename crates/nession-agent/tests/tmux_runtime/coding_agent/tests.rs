use nession_coding_agent::{
    EnterTarget, GuardedRuntime, HistoryScope, HistoryScopeResolver, HistorySelector, Provider,
    ProviderDescriptor, ReceiptStore, Refusal, RuntimeRef, SessionRef,
};
use nession_common::extension::AgentExtension;
use serde_json::json;
struct StaticScopeResolver(&'static str);

#[async_trait::async_trait]
impl HistoryScopeResolver for StaticScopeResolver {
    async fn resolve(
        &self,
        agent_id: &str,
        provider_id: &str,
        _: HistorySelector<'_>,
    ) -> Result<HistoryScope, Refusal> {
        Ok(HistoryScope {
            agent_id: agent_id.to_string(),
            provider_id: provider_id.to_string(),
            storage_scope_id: format!("scope-{}", self.0),
        })
    }
}

use nession_agent::coding_agent::*;
use nession_agent::tmux::manager::SessionManager;
use std::sync::Arc;

#[tokio::test]
async fn unified_endpoint_v2_v3_roundtrip_on_private_tmux_session() {
    use nession_agent::coding_agent_observer::CodingAgentObserver;
    use nession_agent::session::events::{SessionEventOutbox, SessionEventProducer};
    use nession_coding_agent::{
        Binding, CancelOutcome, CancelTarget, Completeness, ConversationRef, Discovery,
        EnterOutcome, ExitOutcome, Freshness, HistorySnapshot, MessageSnapshot, ObservationSource,
        ProcessPresence, RuntimeActivity, RuntimeControlMode, RuntimeObservation, SubmitOutcome,
    };
    use nession_protocol::contracts::coding_agent::{
        WIRE_CANCEL, WIRE_CHANGES, WIRE_ENTER, WIRE_EXIT, WIRE_MESSAGES, WIRE_PERMISSIONS,
        WIRE_PERMISSION_RESPOND, WIRE_RECEIPT, WIRE_STATUS, WIRE_SUBMIT,
    };

    struct LiveStub {
        session: String,
        inst: String,
        activity: std::sync::Mutex<RuntimeActivity>,
    }
    impl LiveStub {
        fn conv(&self) -> ConversationRef {
            ConversationRef {
                scope: HistoryScope {
                    agent_id: "agent-1".into(),
                    provider_id: "claude".into(),
                    storage_scope_id: "scope-default".into(),
                },
                provider_conversation_id: "conv-live".into(),
            }
        }
        fn rt(&self) -> RuntimeRef {
            RuntimeRef {
                target: SessionRef {
                    agent_id: "agent-1".into(),
                    session: self.session.clone(),
                },
                session_instance_id: self.inst.clone(),
                runtime_instance_id: "rt-live".into(),
                provider_id: "claude".into(),
            }
        }
    }
    #[async_trait::async_trait]
    impl Provider for LiveStub {
        fn descriptor(&self) -> ProviderDescriptor {
            ProviderDescriptor {
                provider_id: "claude".into(),
                display_name: "Claude Code".into(),
            }
        }
        async fn status(&self, _: &SessionRef) -> Result<Discovery, Refusal> {
            let act = *self.activity.lock().unwrap();
            Ok(Discovery::Present {
                observation: Box::new(RuntimeObservation {
                    runtime_ref: self.rt(),
                    process: ProcessPresence::Running,
                    activity: act,
                    waiting_reason: None,
                    native_turn_ref: (act == RuntimeActivity::Busy).then(|| "turn-live".into()),
                    binding: Binding::Verified {
                        conversation_ref: self.conv(),
                    },
                    observed_at: chrono::Utc::now(),
                    source: ObservationSource::Provider,
                    freshness: Freshness::Current,
                    control_mode: Some(RuntimeControlMode::NativeManaged),
                    recovery_hint: None,
                    control_transport: None,
                    delivery_guarantee: None,
                    binding_reason: None,
                    last_verified_conversation_ref: None,
                }),
            })
        }
        async fn enter(&self, _: &EnterTarget) -> Result<EnterOutcome, Refusal> {
            Ok(EnterOutcome::Entered {
                runtime_ref: Box::new(self.rt()),
                conversation_ref: Some(self.conv()),
            })
        }
        async fn submit(&self, _: &GuardedRuntime, _: &str) -> SubmitOutcome {
            SubmitOutcome::Accepted {
                conversation_ref: self.conv(),
                native_turn_ref: Some("turn-live".into()),
            }
        }
        async fn cancel(&self, _: &CancelTarget) -> Result<CancelOutcome, Refusal> {
            Ok(CancelOutcome::Confirmed)
        }
        async fn exit(&self, _: &GuardedRuntime) -> Result<ExitOutcome, Refusal> {
            Ok(ExitOutcome::Exited)
        }
        async fn conversations(&self, _: &HistoryScope) -> Result<HistorySnapshot, Refusal> {
            Ok(HistorySnapshot {
                generation: "g-live".into(),
                completeness: Completeness::Complete,
                items: Vec::new(),
            })
        }
        async fn messages(&self, c: &ConversationRef) -> Result<MessageSnapshot, Refusal> {
            Ok(MessageSnapshot {
                generation: "g-live".into(),
                conversation: nession_coding_agent::ConversationSummary {
                    conversation_ref: c.clone(),
                    title: Some("Live".into()),
                    cwd: None,
                    created_at: None,
                    last_activity_at: None,
                    last_message_preview: Some("hi".into()),
                    activity: nession_coding_agent::Activity::Inactive,
                },
                items: Vec::new(),
                completeness: Completeness::Complete,
            })
        }
    }

    let tmux = Arc::new(SessionManager::new());
    let sess_name = format!(
        "ca-u-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() % 1_000_000)
    );
    let dir = tempfile::tempdir().unwrap();
    tmux.create_session(&sess_name, 80, 24, &dir.path().to_string_lossy(), &[])
        .await
        .expect("create private tmux session");
    let sess_inst = tmux
        .tmux_dep()
        .ops()
        .list_sessions_observing()
        .await
        .unwrap()
        .into_iter()
        .find(|s| s.name == sess_name)
        .and_then(|s| s.instance_id)
        .expect("session instance");

    let stub = Arc::new(LiveStub {
        session: sess_name.clone(),
        inst: sess_inst.clone(),
        activity: std::sync::Mutex::new(RuntimeActivity::Idle),
    });
    let outbox = SessionEventOutbox::in_memory("agent-1");
    let producer = Arc::new(SessionEventProducer::new(outbox));
    let store = Arc::new(ReceiptStore::open_file(dir.path().join("r.json")).unwrap());
    let endpoint = Arc::new(
        CodingAgentEndpoint::new_with_receipt_store(
            "agent-1",
            Arc::clone(&tmux),
            nession_agent::execution::mutation_scheduler(),
            vec![stub.clone() as Arc<dyn Provider>],
            Arc::new(StaticScopeResolver("default")),
            store,
        )
        .unwrap()
        .with_event_producer(Arc::clone(&producer)),
    );
    let observer = CodingAgentObserver::new(
        "agent-1",
        Arc::clone(&tmux),
        Arc::clone(endpoint.service()),
        Arc::clone(&producer),
    );
    let (handle, _rx) = observer.handle_without_loop();
    endpoint.attach_observer(handle);
    let ext = CodingAgentExtension(Arc::clone(&endpoint));

    let st = ext
        .handle_command(
            WIRE_STATUS,
            json!({
                "request_id": "r-1",
                "contract_version": 2,
                "agent_id": "agent-1",
                "session_ref": { "agent_id": "agent-1", "session": sess_name },
                "provider_id": "claude"
            }),
        )
        .await
        .unwrap();
    let rt_gen = st["entries"][0]["runtime_ref"]["runtime_generation"]
        .as_u64()
        .unwrap();
    let conv_wire = json!({
        "scope": {
            "agent_id": "agent-1",
            "provider_id": "claude",
            "storage_scope_id": "scope-default"
        },
        "provider_conversation_id": "conv-live"
    });

    let msg_resp = ext
        .handle_command(
            WIRE_MESSAGES,
            json!({
                "request_id": "r-2",
                "contract_version": 3,
                "agent_id": "agent-1",
                "conversation_ref": conv_wire
            }),
        )
        .await
        .unwrap();
    let epoch = msg_resp["snapshot"]["epoch"].as_str().unwrap();

    let ch_resp = ext
        .handle_command(
            WIRE_CHANGES,
            json!({
                "request_id": "r-3",
                "contract_version": 1,
                "agent_id": "agent-1",
                "scope": {
                    "scope_kind": "conversation",
                    "conversation_ref": conv_wire
                },
                "after_epoch": epoch,
                "after_seq": 0
            }),
        )
        .await
        .unwrap();
    assert_eq!(ch_resp["requires_fresh_snapshot"], false);

    let perms = ext
        .handle_command(
            WIRE_PERMISSIONS,
            json!({
                "request_id": "r-4",
                "contract_version": 1,
                "agent_id": "agent-1",
                "session_ref": { "agent_id": "agent-1", "session": sess_name },
                "include_resolved": true
            }),
        )
        .await
        .unwrap();
    assert_eq!(perms["contract_version"], 1);

    let sub = ext
        .handle_command(
            WIRE_SUBMIT,
            json!({
                "request_id": "r-5",
                "contract_version": 2,
                "agent_id": "agent-1",
                "envelope": {
                    "request_id": "op-sub-live",
                    "operation": "submit_text",
                    "session_ref": { "agent_id": "agent-1", "session": sess_name },
                    "expected_session_instance_id": sess_inst,
                    "provider_id": "claude",
                    "expected_runtime_generation": rt_gen,
                    "expected_conversation_ref": conv_wire
                },
                "blocks": [{ "block_kind": "text", "text": "hello" }]
            }),
        )
        .await
        .unwrap();
    assert!(sub.get("error").is_none());

    let receipt = ext
        .handle_command(
            WIRE_RECEIPT,
            json!({
                "request_id": "r-6",
                "contract_version": 1,
                "agent_id": "agent-1",
                "session_ref": { "agent_id": "agent-1", "session": sess_name },
                "operation_request_id": "op-sub-live"
            }),
        )
        .await
        .unwrap();
    assert_eq!(receipt["found"], true);

    *stub.activity.lock().unwrap() = RuntimeActivity::Busy;
    let can = ext
        .handle_command(
            WIRE_CANCEL,
            json!({
                "request_id": "r-7",
                "contract_version": 2,
                "agent_id": "agent-1",
                "envelope": {
                    "request_id": "op-can-live",
                    "operation": "cancel",
                    "session_ref": { "agent_id": "agent-1", "session": sess_name },
                    "expected_session_instance_id": sess_inst,
                    "provider_id": "claude",
                    "expected_runtime_generation": rt_gen,
                    "expected_conversation_ref": conv_wire,
                    "expected_turn_ref": "turn-live"
                }
            }),
        )
        .await
        .unwrap();
    assert!(can.get("error").is_none());

    let exit = ext
        .handle_command(
            WIRE_EXIT,
            json!({
                "request_id": "r-8",
                "contract_version": 2,
                "agent_id": "agent-1",
                "envelope": {
                    "request_id": "op-exit-live",
                    "operation": "exit",
                    "session_ref": { "agent_id": "agent-1", "session": sess_name },
                    "expected_session_instance_id": sess_inst,
                    "provider_id": "claude",
                    "expected_runtime_generation": rt_gen,
                    "expected_conversation_ref": conv_wire
                },
                "preserve_session": true
            }),
        )
        .await
        .unwrap();
    assert!(exit.get("error").is_none());
    assert_eq!(exit["session_preserved"], true);

    *stub.activity.lock().unwrap() = RuntimeActivity::Idle;
    let ent = ext
        .handle_command(
            WIRE_ENTER,
            json!({
                "request_id": "r-9",
                "contract_version": 2,
                "agent_id": "agent-1",
                "envelope": {
                    "request_id": "op-enter-live",
                    "operation": "enter_new",
                    "session_ref": { "agent_id": "agent-1", "session": sess_name },
                    "expected_session_instance_id": sess_inst,
                    "provider_id": "claude"
                },
                "mode": { "mode": "new" }
            }),
        )
        .await
        .unwrap();
    assert!(ent.get("error").is_none());

    let pr = ext
        .handle_command(
            WIRE_PERMISSION_RESPOND,
            json!({
                "request_id": "r-10",
                "contract_version": 1,
                "agent_id": "agent-1",
                "envelope": {
                    "request_id": "op-perm-live",
                    "operation": "permission_respond",
                    "session_ref": { "agent_id": "agent-1", "session": sess_name },
                    "expected_session_instance_id": sess_inst,
                    "provider_id": "claude"
                },
                "permission_ref": "missing",
                "choice_id": "allow"
            }),
        )
        .await
        .unwrap();
    assert_eq!(pr["error"]["code"], "not_found");

    let _ = tmux.kill_session(&sess_name).await;
}
