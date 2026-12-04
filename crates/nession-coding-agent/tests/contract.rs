use std::sync::Arc;

use async_trait::async_trait;
use chrono::{TimeZone, Utc};
use nession_coding_agent::{
    Activity, Availability, CapabilityMode, CodingAgentService, Completeness, ConversationRef,
    ConversationSummary, HistoryQuery, HistoryScope, HistorySnapshot, Operation, Provider,
    ProviderCapability, ProviderDescriptor, Refusal, SessionRef,
};

struct HistoryProvider {
    id: &'static str,
    generation: std::sync::Mutex<&'static str>,
    rows: Vec<ConversationSummary>,
}

#[async_trait]
impl Provider for HistoryProvider {
    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            provider_id: self.id.into(),
            display_name: self.id.into(),
            detected_version: None,
            availability: Availability::Available,
            capabilities: vec![ProviderCapability {
                operation: Operation::Conversations,
                mode: CapabilityMode::Native,
                availability: Availability::Available,
                reason: None,
            }],
        }
    }

    async fn conversations(&self, _: &HistoryScope) -> Result<HistorySnapshot, Refusal> {
        Ok(HistorySnapshot {
            generation: self
                .generation
                .lock()
                .map_err(|_| Refusal::BackendError)?
                .to_string(),
            completeness: Completeness::Partial,
            items: self.rows.clone(),
        })
    }
}

fn history_scope(provider_id: &str) -> HistoryScope {
    HistoryScope {
        agent_id: "owner".into(),
        provider_id: provider_id.into(),
        storage_scope_id: "fixture-home".into(),
    }
}

fn conversation(id: &str, at: Option<i64>) -> ConversationSummary {
    ConversationSummary {
        conversation_ref: ConversationRef {
            scope: history_scope("first"),
            provider_conversation_id: id.into(),
        },
        title: None,
        cwd: Some("/repo".into()),
        created_at: None,
        last_activity_at: at.map(|ts| Utc.timestamp_opt(ts, 0).unwrap()),
        last_message_preview: None,
        activity: Activity::Inactive,
    }
}

#[tokio::test]
async fn routes_by_provider_and_pages_inactive_history_in_stable_reverse_order() {
    let first = Arc::new(HistoryProvider {
        id: "first",
        generation: "one".into(),
        rows: vec![
            conversation("z", None),
            conversation("b", Some(2)),
            conversation("old", Some(1)),
            conversation("a", Some(2)),
        ],
    });
    let other = Arc::new(HistoryProvider {
        id: "other",
        generation: "one".into(),
        rows: vec![],
    });
    let service =
        CodingAgentService::new("owner", [first.clone() as Arc<dyn Provider>, other]).unwrap();

    assert_eq!(
        service
            .status(
                &SessionRef {
                    agent_id: "owner".into(),
                    session: "work".into()
                },
                Some("other")
            )
            .await,
        Err(Refusal::Unsupported),
    );

    let mut query = HistoryQuery {
        scope: history_scope("first"),
        cwd: Some("/repo".into()),
        cursor: None,
        limit: Some(2),
    };
    let page = service.conversations(&query).await.unwrap();
    assert_eq!(page.completeness, Completeness::Partial);
    assert_eq!(page.items[0].conversation_ref.provider_conversation_id, "a");
    assert_eq!(page.items[1].conversation_ref.provider_conversation_id, "b");
    assert_eq!(page.items[0].activity, Activity::Inactive);

    query.cursor = page.next_cursor;
    let page = service.conversations(&query).await.unwrap();
    assert_eq!(
        page.items[0].conversation_ref.provider_conversation_id,
        "old"
    );
    assert_eq!(page.items[1].conversation_ref.provider_conversation_id, "z");
    assert!(page.next_cursor.is_none());

    query.cwd = None;
    assert_eq!(
        service.conversations(&query).await,
        Err(Refusal::StaleCursor)
    );
    query.cwd = Some("/repo".into());
    *first.generation.lock().unwrap() = "two";
    assert_eq!(
        service.conversations(&query).await,
        Err(Refusal::StaleCursor)
    );
    query.scope.agent_id = "foreign".into();
    assert_eq!(service.conversations(&query).await, Err(Refusal::Forbidden));
}

#[test]
fn refuses_duplicate_provider_identity() {
    let fixture = || {
        Arc::new(HistoryProvider {
            id: "duplicate",
            generation: "one".into(),
            rows: vec![],
        }) as Arc<dyn Provider>
    };
    assert!(matches!(
        CodingAgentService::new("owner", [fixture(), fixture()]),
        Err(Refusal::Conflict),
    ));
}

struct RuntimeProvider {
    available: std::sync::atomic::AtomicBool,
    observation: nession_coding_agent::RuntimeObservation,
    submits: std::sync::atomic::AtomicUsize,
}

#[async_trait]
impl Provider for RuntimeProvider {
    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            provider_id: "runtime".into(),
            display_name: "Fixture".into(),
            detected_version: None,
            availability: if self.available.load(std::sync::atomic::Ordering::SeqCst) {
                Availability::Available
            } else {
                Availability::Unavailable
            },
            capabilities: [Operation::Status, Operation::Submit]
                .into_iter()
                .map(|operation| ProviderCapability {
                    operation,
                    mode: CapabilityMode::TerminalEmulated,
                    availability: Availability::Available,
                    reason: None,
                })
                .collect(),
        }
    }

    async fn status(&self, _: &SessionRef) -> Result<nession_coding_agent::Discovery, Refusal> {
        Ok(nession_coding_agent::Discovery::Present {
            observation: Box::new(self.observation.clone()),
        })
    }

    async fn validate_submission(
        &self,
        _: &nession_coding_agent::GuardedRuntime,
    ) -> Result<(), Refusal> {
        Ok(())
    }

    async fn submit(
        &self,
        _: &nession_coding_agent::GuardedRuntime,
        _: &str,
    ) -> nession_coding_agent::SubmitOutcome {
        self.submits
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        nession_coding_agent::SubmitOutcome::InputDispatched
    }
}

#[tokio::test]
async fn fences_stale_targets_and_replays_the_original_delivery_without_a_second_write() {
    use nession_coding_agent::{
        Binding, Freshness, GuardedRuntime, MutationAuthority, ObservationSource, ProcessPresence,
        RuntimeActivity, RuntimeObservation, RuntimeRef, SubmitOutcome,
    };
    let session = SessionRef {
        agent_id: "owner".into(),
        session: "work".into(),
    };
    let runtime_ref = RuntimeRef {
        target: session.clone(),
        session_instance_id: "incarnation".into(),
        runtime_instance_id: "running".into(),
        provider_id: "runtime".into(),
    };
    let fixture = Arc::new(RuntimeProvider {
        observation: RuntimeObservation {
            runtime_ref: runtime_ref.clone(),
            process: ProcessPresence::Running,
            activity: RuntimeActivity::Idle,
            waiting_reason: None,
            native_turn_ref: None,
            binding: Binding::Unbound,
            observed_at: Utc::now(),
            source: ObservationSource::TerminalFixture,
            freshness: Freshness::Current,
        },
        available: true.into(),
        submits: 0.into(),
    });
    let service = CodingAgentService::new("owner", [fixture.clone() as Arc<dyn Provider>]).unwrap();
    let authority = MutationAuthority {
        caller: "principal",
        session: &session,
        instance: "incarnation",
    };
    let mut target = GuardedRuntime {
        runtime_ref,
        expected_conversation_ref: None,
    };
    target.runtime_ref.runtime_instance_id = "stale".into();
    assert_eq!(
        service
            .submit(&authority, &target, "attempt", "literal")
            .await,
        Err(Refusal::Conflict)
    );

    target.runtime_ref.runtime_instance_id = "running".into();
    assert_eq!(
        service
            .submit(&authority, &target, "write", "literal")
            .await,
        Ok(SubmitOutcome::InputDispatched)
    );
    fixture
        .available
        .store(false, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(
        service
            .submit(&authority, &target, "write", "literal")
            .await,
        Ok(SubmitOutcome::InputDispatched)
    );
    assert_eq!(
        service
            .submit(&authority, &target, "write", "changed")
            .await,
        Err(Refusal::Conflict)
    );
    assert_eq!(fixture.submits.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[tokio::test]
async fn terminal_emulation_preserves_literal_input_and_refuses_a_dirty_composer() {
    use nession_coding_agent::{
        Binding, Freshness, GuardedRuntime, ObservationSource, ProcessPresence, RuntimeActivity,
        RuntimeObservation, RuntimeRef, SubmitOutcome, TerminalAdapter, TerminalInput,
    };
    use nession_protocol::contracts::session::v1::{
        SessionInputAction, SessionInputDelivery, SessionInputKey,
    };

    struct Port {
        observation: RuntimeObservation,
        clean: std::sync::atomic::AtomicBool,
        writes: std::sync::Mutex<Vec<SessionInputAction>>,
    }
    #[async_trait]
    impl TerminalInput for Port {
        async fn observe(
            &self,
            _: &SessionRef,
        ) -> Result<nession_coding_agent::Discovery, Refusal> {
            Ok(nession_coding_agent::Discovery::Present {
                observation: Box::new(self.observation.clone()),
            })
        }

        async fn write(
            &self,
            _: &GuardedRuntime,
            actions: Vec<SessionInputAction>,
        ) -> SessionInputDelivery {
            if !self.clean.load(std::sync::atomic::Ordering::SeqCst) {
                return SessionInputDelivery::Refused;
            }
            self.writes.lock().unwrap().extend(actions);
            SessionInputDelivery::Applied
        }
    }

    let target = GuardedRuntime {
        runtime_ref: RuntimeRef {
            target: SessionRef {
                agent_id: "owner".into(),
                session: "work".into(),
            },
            session_instance_id: "incarnation".into(),
            runtime_instance_id: "running".into(),
            provider_id: "generic-terminal".into(),
        },
        expected_conversation_ref: None,
    };
    let port = Arc::new(Port {
        observation: RuntimeObservation {
            runtime_ref: target.runtime_ref.clone(),
            process: ProcessPresence::Running,
            activity: RuntimeActivity::Idle,
            waiting_reason: None,
            native_turn_ref: None,
            binding: Binding::Unbound,
            observed_at: Utc::now(),
            source: ObservationSource::TerminalFixture,
            freshness: Freshness::Current,
        },
        clean: false.into(),
        writes: Vec::new().into(),
    });
    let adapter = TerminalAdapter::new(port.clone(), vec![SessionInputKey::Enter]).unwrap();
    assert_eq!(
        adapter.submit(&target, "literal").await,
        SubmitOutcome::RefusedBeforeSend {
            reason: Refusal::Conflict
        }
    );
    assert!(port.writes.lock().unwrap().is_empty());
    port.clean.store(true, std::sync::atomic::Ordering::SeqCst);
    let literal = r#"$(echo unexpanded); 'quotes'"#;
    assert_eq!(
        adapter.submit(&target, literal).await,
        SubmitOutcome::InputDispatched
    );
    assert_eq!(
        *port.writes.lock().unwrap(),
        [
            SessionInputAction::Text {
                text: literal.into()
            },
            SessionInputAction::Key {
                key: SessionInputKey::Enter
            },
        ]
    );
    assert_eq!(
        adapter.submit(&target, "extra\nenter").await,
        SubmitOutcome::RefusedBeforeSend {
            reason: Refusal::InvalidArgument
        }
    );
    assert_eq!(port.writes.lock().unwrap().len(), 2);
    assert!(matches!(
        adapter
            .conversations(&history_scope("generic-terminal"))
            .await,
        Err(Refusal::Unsupported)
    ));
}

#[tokio::test]
async fn message_paging_preserves_native_order_and_partial_completeness() {
    use nession_coding_agent::{
        MessageBlock, MessageKind, MessageQuery, MessageRecord, MessageSnapshot, MessageTarget,
    };
    struct Transcript;
    #[async_trait]
    impl Provider for Transcript {
        fn descriptor(&self) -> ProviderDescriptor {
            let mut descriptor = HistoryProvider {
                id: "first",
                generation: "one".into(),
                rows: vec![],
            }
            .descriptor();
            descriptor.capabilities[0].operation = Operation::Messages;
            descriptor
        }

        async fn messages(&self, _: &ConversationRef) -> Result<MessageSnapshot, Refusal> {
            let item = |id: &str| MessageRecord {
                message_id: id.into(),
                kind: MessageKind::Unknown,
                created_at: None,
                blocks: vec![MessageBlock::Unknown {
                    native_kind: "fixture".into(),
                }],
                native_turn_ref: None,
                native_item_ref: Some(id.into()),
            };
            Ok(MessageSnapshot {
                generation: "one".into(),
                conversation: conversation("thread", None),
                items: vec![item("second-lexically"), item("first-lexically")],
                completeness: Completeness::Partial,
            })
        }
    }
    let service =
        CodingAgentService::new("owner", [Arc::new(Transcript) as Arc<dyn Provider>]).unwrap();
    let mut query = MessageQuery {
        target: MessageTarget::Conversation {
            conversation_ref: conversation("thread", None).conversation_ref,
        },
        cursor: None,
        limit: Some(1),
    };
    let first = service.messages(&query).await.unwrap();
    assert_eq!(first.items[0].message_id, "second-lexically");
    assert_eq!(first.completeness, Completeness::Partial);
    query.cursor = first.next_cursor;
    let second = service.messages(&query).await.unwrap();
    assert_eq!(second.items[0].message_id, "first-lexically");
    assert!(second.next_cursor.is_none());
}

#[tokio::test]
async fn enter_refuses_a_foreign_resume_target_before_provider_dispatch() {
    use nession_coding_agent::{EnterMode, EnterOutcome, EnterTarget, MutationAuthority};
    struct Launch(std::sync::atomic::AtomicUsize);
    #[async_trait]
    impl Provider for Launch {
        fn descriptor(&self) -> ProviderDescriptor {
            let mut descriptor = HistoryProvider {
                id: "first",
                generation: "one".into(),
                rows: vec![],
            }
            .descriptor();
            descriptor.capabilities[0].operation = Operation::Enter;
            descriptor
        }

        async fn enter(&self, _: &EnterTarget) -> Result<EnterOutcome, Refusal> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(EnterOutcome::Pending)
        }
    }
    let launch = Arc::new(Launch(0.into()));
    let service = CodingAgentService::new("owner", [launch.clone() as Arc<dyn Provider>]).unwrap();
    let session = SessionRef {
        agent_id: "owner".into(),
        session: "work".into(),
    };
    let authority = MutationAuthority {
        caller: "principal",
        session: &session,
        instance: "one",
    };
    let mut foreign = conversation("thread", None).conversation_ref;
    foreign.scope.agent_id = "foreign".into();
    let mut target = EnterTarget {
        session: session.clone(),
        expected_session_instance_id: "one".into(),
        provider_id: "first".into(),
        mode: EnterMode::Resume {
            conversation_ref: foreign,
        },
    };
    assert_eq!(
        service.enter(&authority, &target, "resume").await,
        Err(Refusal::Forbidden)
    );
    target.mode = EnterMode::New;
    assert_eq!(
        service.enter(&authority, &target, "new").await,
        Ok(EnterOutcome::Pending)
    );
    assert_eq!(
        service.enter(&authority, &target, "new").await,
        Ok(EnterOutcome::Pending)
    );
    assert_eq!(launch.0.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[test]
fn v1_mutation_wire_uses_the_agent_admission_session_key() {
    use nession_coding_agent::protocol::{self, enter::v1::EnterRequestV1};
    let payload = serde_json::json!({
        "contract_version": 1,
        "agent_id": "owner",
        "session": "work",
        "expected_session_instance_id": "incarnation",
        "provider_id": "first",
        "mode": "new",
        "operation_request_id": "id"
    });
    let request: EnterRequestV1 = serde_json::from_value(payload.clone()).unwrap();
    assert_eq!(serde_json::to_value(request).unwrap(), payload);
    let mut foreign = payload;
    foreign["session_id"] = "duplicate".into();
    assert!(serde_json::from_value::<EnterRequestV1>(foreign).is_err());
    assert_eq!(protocol::descriptors().unwrap().len(), 8);
}

#[tokio::test]
async fn terminal_lifecycle_requires_evidence_of_shell_retention() {
    use nession_coding_agent::{
        CancelOutcome, CancelTarget, Discovery, ExitOutcome, GuardedRuntime, RuntimeRef,
        TerminalAdapter, TerminalControl, TerminalInput,
    };
    use nession_protocol::contracts::session::v1::{
        SessionInputAction, SessionInputDelivery, SessionInputKey,
    };
    use std::sync::atomic::{AtomicBool, Ordering};

    struct Port {
        shell_verified: AtomicBool,
        actions: std::sync::Mutex<Vec<(TerminalControl, Vec<SessionInputAction>)>>,
    }

    #[async_trait]
    impl TerminalInput for Port {
        async fn observe(&self, _: &SessionRef) -> Result<Discovery, Refusal> {
            Ok(Discovery::Unknown)
        }

        async fn write(
            &self,
            _: &GuardedRuntime,
            _: Vec<SessionInputAction>,
        ) -> SessionInputDelivery {
            SessionInputDelivery::Refused
        }

        async fn control(
            &self,
            target: &GuardedRuntime,
            operation: TerminalControl,
            actions: Vec<SessionInputAction>,
        ) -> SessionInputDelivery {
            if target.runtime_ref.runtime_instance_id != "fixture" {
                return SessionInputDelivery::Refused;
            }
            self.actions.lock().unwrap().push((operation, actions));
            SessionInputDelivery::Applied
        }

        async fn shell_retained_after_exit(&self, _: &GuardedRuntime) -> bool {
            self.shell_verified.load(Ordering::SeqCst)
        }
    }

    let port = Arc::new(Port {
        shell_verified: false.into(),
        actions: Vec::new().into(),
    });
    let adapter = TerminalAdapter::new(port.clone(), vec![SessionInputKey::Enter])
        .unwrap()
        .with_control(vec![SessionInputKey::Escape], vec![SessionInputKey::CtrlD])
        .unwrap();
    let mut target = GuardedRuntime {
        runtime_ref: RuntimeRef {
            target: SessionRef {
                agent_id: "owner".into(),
                session: "work".into(),
            },
            session_instance_id: "incarnation".into(),
            runtime_instance_id: "stale".into(),
            provider_id: "generic-terminal".into(),
        },
        expected_conversation_ref: None,
    };
    assert_eq!(adapter.exit(&target).await, Err(Refusal::Conflict));
    assert!(port.actions.lock().unwrap().is_empty());
    target.runtime_ref.runtime_instance_id = "fixture".into();
    assert_eq!(
        adapter
            .cancel(&CancelTarget {
                target: target.clone(),
                expected_native_turn_ref: None
            })
            .await,
        Ok(CancelOutcome::Requested)
    );
    assert_eq!(adapter.exit(&target).await, Ok(ExitOutcome::Pending));
    port.shell_verified.store(true, Ordering::SeqCst);
    assert_eq!(adapter.exit(&target).await, Ok(ExitOutcome::Exited));
}

#[tokio::test]
async fn a_dropped_submit_is_indeterminate_and_the_same_id_never_resends() {
    use nession_coding_agent::{
        Binding, Discovery, Freshness, GuardedRuntime, MutationAuthority, ObservationSource,
        ProcessPresence, RuntimeActivity, RuntimeObservation, RuntimeRef, SubmitOutcome,
    };
    use std::sync::atomic::Ordering;
    use tokio::sync::Notify;

    struct DroppedSubmit {
        runtime: RuntimeProvider,
        dispatched: Notify,
    }

    #[async_trait]
    impl Provider for DroppedSubmit {
        fn descriptor(&self) -> ProviderDescriptor {
            self.runtime.descriptor()
        }

        async fn status(&self, session: &SessionRef) -> Result<Discovery, Refusal> {
            self.runtime.status(session).await
        }

        async fn validate_submission(&self, target: &GuardedRuntime) -> Result<(), Refusal> {
            self.runtime.validate_submission(target).await
        }

        async fn submit(&self, target: &GuardedRuntime, prompt: &str) -> SubmitOutcome {
            self.runtime.submit(target, prompt).await;
            self.dispatched.notify_one();
            std::future::pending().await
        }
    }

    let session = SessionRef {
        agent_id: "owner".into(),
        session: "work".into(),
    };
    let runtime_ref = RuntimeRef {
        target: session.clone(),
        session_instance_id: "incarnation".into(),
        runtime_instance_id: "runtime".into(),
        provider_id: "runtime".into(),
    };
    let target = GuardedRuntime {
        runtime_ref: runtime_ref.clone(),
        expected_conversation_ref: None,
    };
    let fixture = Arc::new(DroppedSubmit {
        runtime: RuntimeProvider {
            observation: RuntimeObservation {
                runtime_ref,
                process: ProcessPresence::Running,
                activity: RuntimeActivity::Idle,
                waiting_reason: None,
                native_turn_ref: None,
                binding: Binding::Unbound,
                observed_at: Utc::now(),
                source: ObservationSource::TerminalFixture,
                freshness: Freshness::Current,
            },
            available: true.into(),
            submits: 0.into(),
        },
        dispatched: Notify::new(),
    });
    let service = CodingAgentService::new("owner", [fixture.clone() as Arc<dyn Provider>]).unwrap();
    let authority = MutationAuthority {
        caller: "principal",
        session: &session,
        instance: "incarnation",
    };
    let notified = fixture.dispatched.notified();
    tokio::select! {
        _ = notified => {},
        result = service.submit(&authority, &target, "one", "literal") => {
            panic!("provider must not reply: {result:?}");
        }
    }
    assert_eq!(
        service.submit(&authority, &target, "one", "literal").await,
        Ok(SubmitOutcome::Indeterminate)
    );
    assert_eq!(fixture.runtime.submits.load(Ordering::SeqCst), 1);
}

#[test]
fn published_mcp_inventory_is_derived_from_the_common_argument_types() {
    let inventory: nession_mcp::OwnerContractsDocument = serde_json::from_str(include_str!(
        "../../nession-mcp/catalog/mcp-owner-contracts.v1.json"
    ))
    .unwrap();
    let owner = inventory
        .owners
        .into_iter()
        .find(|entry| entry.owner_id == nession_coding_agent::tools::OWNER)
        .unwrap();
    assert_eq!(
        owner.tools,
        nession_coding_agent::tools::published_descriptors()
    );
    assert_eq!(owner.tools.len(), 8);
    for tool in owner.tools {
        assert!(tool.input_schema["properties"]
            .get("contract_version")
            .is_none());
        assert!(tool.input_schema["properties"].get("agent_id").is_some());
    }
}

#[tokio::test]
async fn startup_stays_unknown_and_refuses_submission_before_the_first_write() {
    use nession_coding_agent::{
        Binding, Discovery, Freshness, GuardedRuntime, MutationAuthority, ObservationSource,
        ProcessPresence, RuntimeActivity, RuntimeObservation, RuntimeRef,
    };

    let session = SessionRef {
        agent_id: "owner".into(),
        session: "startup".into(),
    };
    let runtime_ref = RuntimeRef {
        target: session.clone(),
        session_instance_id: "instance".into(),
        runtime_instance_id: "starting".into(),
        provider_id: "runtime".into(),
    };
    let fixture = Arc::new(RuntimeProvider {
        available: true.into(),
        submits: 0.into(),
        observation: RuntimeObservation {
            runtime_ref: runtime_ref.clone(),
            process: ProcessPresence::Running,
            activity: RuntimeActivity::Unknown,
            waiting_reason: None,
            native_turn_ref: None,
            binding: Binding::Unbound,
            observed_at: Utc::now(),
            source: ObservationSource::TerminalFixture,
            freshness: Freshness::Current,
        },
    });
    let service = CodingAgentService::new("owner", [fixture.clone() as Arc<dyn Provider>]).unwrap();
    let observations = service.status(&session, Some("runtime")).await.unwrap();
    assert!(observations.iter().any(|(_, discovery)| matches!(
        discovery,
        Discovery::Present { observation } if observation.activity == RuntimeActivity::Unknown
    )));
    let authority = MutationAuthority {
        caller: "principal",
        session: &session,
        instance: "instance",
    };
    let target = GuardedRuntime {
        runtime_ref,
        expected_conversation_ref: None,
    };
    assert_eq!(
        service.submit(&authority, &target, "startup", "test").await,
        Err(Refusal::Conflict)
    );
    assert_eq!(fixture.submits.load(std::sync::atomic::Ordering::SeqCst), 0);
}
