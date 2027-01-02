use std::sync::Arc;

use async_trait::async_trait;
use chrono::{TimeZone, Utc};
use nession_coding_agent::{
    Activity, CancelOutcome, CancelTarget, CodingAgentService, Completeness, ConversationRef,
    ConversationSummary, Discovery, EnterOutcome, EnterTarget, ExitOutcome, GuardedRuntime,
    HistoryQuery, HistoryScope, HistoryScopeResolver, HistorySelector, HistorySnapshot,
    MessageSnapshot, Provider, ProviderDescriptor, Refusal, SessionRef, SubmitOutcome,
};

struct FixtureScopes;

#[async_trait]
impl HistoryScopeResolver for FixtureScopes {
    async fn resolve(
        &self,
        agent_id: &str,
        provider_id: &str,
        selector: HistorySelector<'_>,
    ) -> Result<HistoryScope, Refusal> {
        match selector {
            HistorySelector::Default | HistorySelector::Explicit("fixture-home") => {}
            HistorySelector::Session(session) if session.session == "work" => {}
            HistorySelector::Session(_) => return Err(Refusal::Conflict),
            HistorySelector::Explicit(_) => return Err(Refusal::Forbidden),
        }
        Ok(HistoryScope {
            agent_id: agent_id.into(),
            ..history_scope(provider_id)
        })
    }
}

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

    async fn status(&self, _: &SessionRef) -> Result<Discovery, Refusal> {
        Err(Refusal::Unsupported)
    }

    async fn enter(&self, target: &EnterTarget) -> Result<EnterOutcome, Refusal> {
        match target.mode {
            nession_coding_agent::EnterMode::New => Err(Refusal::Unavailable),
            nession_coding_agent::EnterMode::Resume { .. } => Err(Refusal::Unsupported),
        }
    }

    async fn submit(&self, _: &GuardedRuntime, _: &str) -> SubmitOutcome {
        SubmitOutcome::RefusedBeforeSend {
            reason: Refusal::Unsupported,
        }
    }

    async fn cancel(&self, _: &CancelTarget) -> Result<CancelOutcome, Refusal> {
        Err(Refusal::Unsupported)
    }

    async fn exit(&self, _: &GuardedRuntime) -> Result<ExitOutcome, Refusal> {
        Err(Refusal::Unsupported)
    }

    async fn messages(&self, _: &ConversationRef) -> Result<MessageSnapshot, Refusal> {
        Err(Refusal::Unsupported)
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
    let service = CodingAgentService::new(
        "owner",
        [first.clone() as Arc<dyn Provider>, other],
        Arc::new(FixtureScopes),
    )
    .unwrap();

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

    use nession_coding_agent::{EnterMode, MutationAuthority};
    let session = SessionRef {
        agent_id: "owner".into(),
        session: "work".into(),
    };
    let authority = MutationAuthority {
        caller: "operator",
        session: &session,
        instance: "one",
    };
    let mut enter = EnterTarget {
        session: session.clone(),
        expected_session_instance_id: "one".into(),
        provider_id: "first".into(),
        mode: EnterMode::Resume {
            conversation_ref: conversation("a", None).conversation_ref,
        },
        control_transport: None,
    };
    assert_eq!(
        service.enter(&authority, &enter, "resume").await,
        Err(Refusal::Unsupported)
    );
    enter.mode = EnterMode::New;
    assert_eq!(
        service.enter(&authority, &enter, "new").await,
        Err(Refusal::Unavailable)
    );
    assert_eq!(
        service.status(&session, Some("missing")).await,
        Err(Refusal::NotFound)
    );
    assert_eq!(service.status(&session, None).await.unwrap().len(), 2);
    let listed = service.providers("owner").unwrap();
    assert_eq!(
        listed
            .iter()
            .map(|p| p.provider_id.as_str())
            .collect::<Vec<_>>(),
        ["first", "other"]
    );

    for selector in [
        HistorySelector::Default,
        HistorySelector::Session(&session),
        HistorySelector::Explicit("fixture-home"),
    ] {
        assert_eq!(
            service
                .resolve_history_scope("owner", "first", selector)
                .await
                .unwrap(),
            history_scope("first"),
        );
    }
    let ambiguous = SessionRef {
        session: "ambiguous".into(),
        ..session.clone()
    };
    assert_eq!(
        service
            .resolve_history_scope("owner", "first", HistorySelector::Session(&ambiguous))
            .await,
        Err(Refusal::Conflict),
    );
    assert_eq!(
        service
            .resolve_history_scope(
                "owner",
                "first",
                HistorySelector::Explicit("/untrusted/home")
            )
            .await,
        Err(Refusal::Forbidden),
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
        CodingAgentService::new("owner", [fixture(), fixture()], Arc::new(FixtureScopes)),
        Err(Refusal::Conflict),
    ));
}

struct RuntimeProvider {
    observable: std::sync::atomic::AtomicBool,
    ambiguous: bool,
    observation: nession_coding_agent::RuntimeObservation,
    submits: std::sync::atomic::AtomicUsize,
}

#[async_trait]
impl Provider for RuntimeProvider {
    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            provider_id: "runtime".into(),
            display_name: "Fixture".into(),
        }
    }

    async fn status(&self, _: &SessionRef) -> Result<nession_coding_agent::Discovery, Refusal> {
        if !self.observable.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(Refusal::Unavailable);
        }
        if self.ambiguous {
            let mut replaced = self.observation.clone();
            replaced.runtime_ref.runtime_instance_id = "another-process".into();
            return Ok(Discovery::Ambiguous {
                observations: vec![self.observation.clone(), replaced],
            });
        }
        Ok(Discovery::Present {
            observation: Box::new(self.observation.clone()),
        })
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

    async fn enter(&self, _: &EnterTarget) -> Result<EnterOutcome, Refusal> {
        Err(Refusal::Unsupported)
    }

    async fn cancel(&self, _: &CancelTarget) -> Result<CancelOutcome, Refusal> {
        Err(Refusal::Unsupported)
    }

    async fn exit(&self, _: &GuardedRuntime) -> Result<ExitOutcome, Refusal> {
        Err(Refusal::Unsupported)
    }

    async fn conversations(&self, _: &HistoryScope) -> Result<HistorySnapshot, Refusal> {
        Err(Refusal::Unsupported)
    }

    async fn messages(&self, _: &ConversationRef) -> Result<MessageSnapshot, Refusal> {
        Err(Refusal::Unsupported)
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
            control_mode: None,
            recovery_hint: None,
            control_transport: None,
            delivery_guarantee: None,
            binding_reason: None,
            last_verified_conversation_ref: None,
        },
        observable: true.into(),
        ambiguous: false,
        submits: 0.into(),
    });
    let service = CodingAgentService::new(
        "owner",
        [fixture.clone() as Arc<dyn Provider>],
        Arc::new(FixtureScopes),
    )
    .unwrap();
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
        .observable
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
        competing_writer: std::sync::atomic::AtomicBool,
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
            use std::sync::atomic::Ordering;
            if !self.clean.load(Ordering::SeqCst) || self.competing_writer.load(Ordering::SeqCst) {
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
            control_mode: None,
            recovery_hint: None,
            control_transport: None,
            delivery_guarantee: None,
            binding_reason: None,
            last_verified_conversation_ref: None,
        },
        clean: false.into(),
        competing_writer: true.into(),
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
    assert_eq!(
        adapter.submit(&target, "competing writer").await,
        SubmitOutcome::RefusedBeforeSend {
            reason: Refusal::Conflict
        },
    );
    assert!(port.writes.lock().unwrap().is_empty());
    port.competing_writer
        .store(false, std::sync::atomic::Ordering::SeqCst);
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
        MessageBlock, MessageKind, MessageQuery, MessageRecord, MessageSnapshot,
    };
    struct Transcript;
    #[async_trait]
    impl Provider for Transcript {
        fn descriptor(&self) -> ProviderDescriptor {
            HistoryProvider {
                id: "first",
                generation: "one".into(),
                rows: vec![],
            }
            .descriptor()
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

        async fn status(&self, _: &SessionRef) -> Result<Discovery, Refusal> {
            Err(Refusal::Unsupported)
        }

        async fn enter(&self, _: &EnterTarget) -> Result<EnterOutcome, Refusal> {
            Err(Refusal::Unsupported)
        }

        async fn submit(&self, _: &GuardedRuntime, _: &str) -> SubmitOutcome {
            SubmitOutcome::RefusedBeforeSend {
                reason: Refusal::Unsupported,
            }
        }

        async fn cancel(&self, _: &CancelTarget) -> Result<CancelOutcome, Refusal> {
            Err(Refusal::Unsupported)
        }

        async fn exit(&self, _: &GuardedRuntime) -> Result<ExitOutcome, Refusal> {
            Err(Refusal::Unsupported)
        }

        async fn conversations(&self, _: &HistoryScope) -> Result<HistorySnapshot, Refusal> {
            Err(Refusal::Unsupported)
        }
    }
    let service = CodingAgentService::new(
        "owner",
        [Arc::new(Transcript) as Arc<dyn Provider>],
        Arc::new(FixtureScopes),
    )
    .unwrap();
    let mut query = MessageQuery {
        conversation_ref: conversation("thread", None).conversation_ref,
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
    query.conversation_ref.provider_conversation_id = "different-native-id".into();
    assert_eq!(service.messages(&query).await, Err(Refusal::BackendError));
    query.conversation_ref.scope.storage_scope_id = "unauthorized".into();
    assert_eq!(service.messages(&query).await, Err(Refusal::Forbidden));
}

#[tokio::test]
async fn enter_refuses_a_foreign_resume_target_before_provider_dispatch() {
    use nession_coding_agent::{EnterMode, EnterOutcome, EnterTarget, MutationAuthority};
    struct Launch(std::sync::atomic::AtomicUsize);
    #[async_trait]
    impl Provider for Launch {
        fn descriptor(&self) -> ProviderDescriptor {
            HistoryProvider {
                id: "first",
                generation: "one".into(),
                rows: vec![],
            }
            .descriptor()
        }

        async fn enter(&self, _: &EnterTarget) -> Result<EnterOutcome, Refusal> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(EnterOutcome::Pending)
        }

        async fn status(&self, _: &SessionRef) -> Result<Discovery, Refusal> {
            Err(Refusal::Unsupported)
        }

        async fn submit(&self, _: &GuardedRuntime, _: &str) -> SubmitOutcome {
            SubmitOutcome::RefusedBeforeSend {
                reason: Refusal::Unsupported,
            }
        }

        async fn cancel(&self, _: &CancelTarget) -> Result<CancelOutcome, Refusal> {
            Err(Refusal::Unsupported)
        }

        async fn exit(&self, _: &GuardedRuntime) -> Result<ExitOutcome, Refusal> {
            Err(Refusal::Unsupported)
        }

        async fn conversations(&self, _: &HistoryScope) -> Result<HistorySnapshot, Refusal> {
            Err(Refusal::Unsupported)
        }

        async fn messages(&self, _: &ConversationRef) -> Result<MessageSnapshot, Refusal> {
            Err(Refusal::Unsupported)
        }
    }
    let launch = Arc::new(Launch(0.into()));
    let service = CodingAgentService::new(
        "owner",
        [launch.clone() as Arc<dyn Provider>],
        Arc::new(FixtureScopes),
    )
    .unwrap();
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
        control_transport: None,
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
    assert_eq!(protocol::descriptors().unwrap().len(), 13);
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

        async fn submit(&self, target: &GuardedRuntime, prompt: &str) -> SubmitOutcome {
            self.runtime.submit(target, prompt).await;
            self.dispatched.notify_one();
            std::future::pending().await
        }

        async fn enter(&self, _: &EnterTarget) -> Result<EnterOutcome, Refusal> {
            Err(Refusal::Unsupported)
        }

        async fn cancel(&self, _: &CancelTarget) -> Result<CancelOutcome, Refusal> {
            Err(Refusal::Unsupported)
        }

        async fn exit(&self, _: &GuardedRuntime) -> Result<ExitOutcome, Refusal> {
            Err(Refusal::Unsupported)
        }

        async fn conversations(&self, _: &HistoryScope) -> Result<HistorySnapshot, Refusal> {
            Err(Refusal::Unsupported)
        }

        async fn messages(&self, _: &ConversationRef) -> Result<MessageSnapshot, Refusal> {
            Err(Refusal::Unsupported)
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
                control_mode: None,
                recovery_hint: None,
                control_transport: None,
                delivery_guarantee: None,
                binding_reason: None,
                last_verified_conversation_ref: None,
            },
            observable: true.into(),
            ambiguous: false,
            submits: 0.into(),
        },
        dispatched: Notify::new(),
    });
    let service = CodingAgentService::new(
        "owner",
        [fixture.clone() as Arc<dyn Provider>],
        Arc::new(FixtureScopes),
    )
    .unwrap();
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
    assert_eq!(owner.tools.len(), 10);
    let guidance = include_str!("../skills/nession-coding-agent/SKILL.md");
    assert!(guidance.contains("Capture → Input → Capture"));
    assert!(guidance.contains("one-submit-key recovery"));
    assert!(guidance.contains("native submit and conversation read-back"));

    for tool in owner.tools {
        assert!(tool.input_schema["properties"]
            .get("contract_version")
            .is_none());
        assert!(tool.input_schema["properties"].get("agent_id").is_some());
    }
}

#[tokio::test]
async fn addressed_runtime_must_be_idle_unambiguous_and_match_its_binding() {
    use nession_coding_agent::{
        Binding, Freshness, MutationAuthority, ObservationSource, ProcessPresence, RuntimeActivity,
        RuntimeObservation, RuntimeRef,
    };
    let session = SessionRef {
        agent_id: "owner".into(),
        session: "work".into(),
    };
    let runtime_ref = RuntimeRef {
        target: session.clone(),
        session_instance_id: "one".into(),
        runtime_instance_id: "process".into(),
        provider_id: "runtime".into(),
    };
    let authority = MutationAuthority {
        caller: "operator",
        session: &session,
        instance: "one",
    };
    let mut exact = conversation("thread", None).conversation_ref;
    exact.scope.provider_id = "runtime".into();
    for (activity, ambiguous, binding) in [
        (RuntimeActivity::Busy, false, Binding::Unbound),
        (RuntimeActivity::Waiting, false, Binding::Unbound),
        (RuntimeActivity::Idle, true, Binding::Unbound),
        (
            RuntimeActivity::Idle,
            false,
            Binding::Verified {
                conversation_ref: exact.clone(),
            },
        ),
    ] {
        let fixture = Arc::new(RuntimeProvider {
            observable: true.into(),
            ambiguous,
            submits: 0.into(),
            observation: RuntimeObservation {
                runtime_ref: runtime_ref.clone(),
                process: ProcessPresence::Running,
                activity,
                waiting_reason: None,
                native_turn_ref: None,
                binding,
                observed_at: Utc::now(),
                source: ObservationSource::TerminalFixture,
                freshness: Freshness::Current,
                control_mode: None,
                recovery_hint: None,
                control_transport: None,
                delivery_guarantee: None,
                binding_reason: None,
                last_verified_conversation_ref: None,
            },
        });
        let service = CodingAgentService::new(
            "owner",
            [fixture.clone() as Arc<dyn Provider>],
            Arc::new(FixtureScopes),
        )
        .unwrap();
        let target = GuardedRuntime {
            runtime_ref: runtime_ref.clone(),
            expected_conversation_ref: None,
        };
        assert_eq!(
            service
                .submit(&authority, &target, "submit", "literal")
                .await,
            Err(Refusal::Conflict)
        );
        assert_eq!(fixture.submits.load(std::sync::atomic::Ordering::SeqCst), 0);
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
        observable: true.into(),
        ambiguous: false,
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
            control_mode: None,
            recovery_hint: None,
            control_transport: None,
            delivery_guarantee: None,
            binding_reason: None,
            last_verified_conversation_ref: None,
        },
    });
    let service = CodingAgentService::new(
        "owner",
        [fixture.clone() as Arc<dyn Provider>],
        Arc::new(FixtureScopes),
    )
    .unwrap();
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

#[tokio::test]
async fn observation_only_refuses_unsupported_while_busy_waiting_stale_ambiguous_mismatch_refuse_conflict(
) {
    use nession_coding_agent::{
        Binding, CancelTarget, Discovery, Freshness, GuardedRuntime, MutationAuthority,
        ObservationSource, ProcessPresence, RuntimeActivity, RuntimeControlOperation,
        RuntimeObservation, RuntimeRef,
    };

    struct CapabilityProvider {
        discovery: std::sync::Mutex<Discovery>,
        controllable: std::sync::atomic::AtomicBool,
    }

    #[async_trait]
    impl Provider for CapabilityProvider {
        fn descriptor(&self) -> ProviderDescriptor {
            ProviderDescriptor {
                provider_id: "cap".into(),
                display_name: "Capability Fixture".into(),
            }
        }

        async fn status(&self, _: &SessionRef) -> Result<Discovery, Refusal> {
            Ok(self.discovery.lock().unwrap().clone())
        }

        async fn enter(&self, _: &EnterTarget) -> Result<EnterOutcome, Refusal> {
            Err(Refusal::Unsupported)
        }

        async fn control_capability(
            &self,
            _: &RuntimeObservation,
            _: RuntimeControlOperation,
        ) -> Result<(), Refusal> {
            if self.controllable.load(std::sync::atomic::Ordering::SeqCst) {
                Ok(())
            } else {
                Err(Refusal::Unsupported)
            }
        }

        async fn submit(&self, _: &GuardedRuntime, _: &str) -> SubmitOutcome {
            SubmitOutcome::InputDispatched
        }

        async fn cancel(&self, _: &CancelTarget) -> Result<CancelOutcome, Refusal> {
            Ok(CancelOutcome::Requested)
        }

        async fn exit(&self, _: &GuardedRuntime) -> Result<ExitOutcome, Refusal> {
            Ok(ExitOutcome::Exited)
        }

        async fn conversations(&self, _: &HistoryScope) -> Result<HistorySnapshot, Refusal> {
            Err(Refusal::Unsupported)
        }

        async fn messages(&self, _: &ConversationRef) -> Result<MessageSnapshot, Refusal> {
            Err(Refusal::Unsupported)
        }
    }

    let session = SessionRef {
        agent_id: "owner".into(),
        session: "work".into(),
    };
    let runtime_ref = RuntimeRef {
        target: session.clone(),
        session_instance_id: "inst-1".into(),
        runtime_instance_id: "rt-1".into(),
        provider_id: "cap".into(),
    };
    let authority = MutationAuthority {
        caller: "principal",
        session: &session,
        instance: "inst-1",
    };
    let make_obs = |activity, binding, freshness| RuntimeObservation {
        runtime_ref: runtime_ref.clone(),
        process: ProcessPresence::Running,
        activity,
        waiting_reason: None,
        native_turn_ref: None,
        binding,
        observed_at: Utc::now(),
        source: ObservationSource::ProcessProbe,
        freshness,
        control_mode: None,
        recovery_hint: None,
        control_transport: None,
        delivery_guarantee: None,
        binding_reason: None,
        last_verified_conversation_ref: None,
    };

    let fixture = Arc::new(CapabilityProvider {
        discovery: std::sync::Mutex::new(Discovery::Present {
            observation: Box::new(make_obs(
                RuntimeActivity::Unknown,
                Binding::Unbound,
                Freshness::Current,
            )),
        }),
        controllable: false.into(),
    });
    let service = CodingAgentService::new(
        "owner",
        [fixture.clone() as Arc<dyn Provider>],
        Arc::new(FixtureScopes),
    )
    .unwrap();
    let target = GuardedRuntime {
        runtime_ref: runtime_ref.clone(),
        expected_conversation_ref: None,
    };

    // 1. Observation-only runtime with valid identity/authority -> exact Unsupported
    //    (even when activity is Unknown, before idle check).
    assert_eq!(
        service.submit(&authority, &target, "obs-sub", "hi").await,
        Err(Refusal::Unsupported)
    );
    assert_eq!(
        service
            .cancel(
                &authority,
                &CancelTarget {
                    target: target.clone(),
                    expected_native_turn_ref: Some("turn-1".into()),
                },
                "obs-cancel",
            )
            .await,
        Err(Refusal::Unsupported)
    );
    assert_eq!(
        service.exit(&authority, &target, "obs-exit").await,
        Err(Refusal::Unsupported)
    );

    // 2. Identity / freshness / binding mismatches still refuse Conflict before Unsupported.
    let mut wrong_rt = target.clone();
    wrong_rt.runtime_ref.runtime_instance_id = "wrong-rt".into();
    assert_eq!(
        service
            .submit(&authority, &wrong_rt, "mismatch-rt", "hi")
            .await,
        Err(Refusal::Conflict)
    );
    let mut wrong_inst = target.clone();
    wrong_inst.runtime_ref.session_instance_id = "wrong-inst".into();
    assert_eq!(
        service
            .submit(&authority, &wrong_inst, "mismatch-inst", "hi")
            .await,
        Err(Refusal::Conflict)
    );

    // Stale freshness -> Conflict.
    *fixture.discovery.lock().unwrap() = Discovery::Present {
        observation: Box::new(make_obs(
            RuntimeActivity::Unknown,
            Binding::Unbound,
            Freshness::Stale,
        )),
    };
    assert_eq!(
        service
            .submit(&authority, &target, "stale-fresh", "hi")
            .await,
        Err(Refusal::Conflict)
    );

    // Stale binding -> Conflict.
    *fixture.discovery.lock().unwrap() = Discovery::Present {
        observation: Box::new(make_obs(
            RuntimeActivity::Unknown,
            Binding::Stale,
            Freshness::Current,
        )),
    };
    assert_eq!(
        service
            .submit(&authority, &target, "stale-bind", "hi")
            .await,
        Err(Refusal::Conflict)
    );

    // Ambiguous discovery -> Conflict.
    *fixture.discovery.lock().unwrap() = Discovery::Ambiguous {
        observations: vec![
            make_obs(
                RuntimeActivity::Unknown,
                Binding::Unbound,
                Freshness::Current,
            ),
            make_obs(
                RuntimeActivity::Unknown,
                Binding::Unbound,
                Freshness::Current,
            ),
        ],
    };
    assert_eq!(
        service.submit(&authority, &target, "ambig", "hi").await,
        Err(Refusal::Conflict)
    );

    // 3. Controllable runtime while Busy or Waiting -> exact Conflict.
    fixture
        .controllable
        .store(true, std::sync::atomic::Ordering::SeqCst);
    for (req_id, activity) in [
        ("ctrl-busy", RuntimeActivity::Busy),
        ("ctrl-waiting", RuntimeActivity::Waiting),
    ] {
        *fixture.discovery.lock().unwrap() = Discovery::Present {
            observation: Box::new(make_obs(activity, Binding::Unbound, Freshness::Current)),
        };
        assert_eq!(
            service.submit(&authority, &target, req_id, "hi").await,
            Err(Refusal::Conflict)
        );
    }
}

#[test]
fn runtime_observation_optional_control_mode_and_recovery_hint_serde_compat() {
    use nession_coding_agent::{
        Binding, DeliveryGuarantee, Freshness, ObservationSource, ProcessPresence, RecoveryHint,
        RuntimeActivity, RuntimeControlMode, RuntimeControlTransport, RuntimeObservation,
        RuntimeRef,
    };

    let base = RuntimeObservation {
        runtime_ref: RuntimeRef {
            target: SessionRef {
                agent_id: "owner".into(),
                session: "work".into(),
            },
            session_instance_id: "inst-1".into(),
            runtime_instance_id: "rt-1".into(),
            provider_id: "codex".into(),
        },
        process: ProcessPresence::Running,
        activity: RuntimeActivity::Idle,
        waiting_reason: None,
        native_turn_ref: None,
        binding: Binding::Unbound,
        observed_at: Utc::now(),
        source: ObservationSource::ProcessProbe,
        freshness: Freshness::Current,
        control_mode: None,
        recovery_hint: None,
        control_transport: None,
        delivery_guarantee: None,
        binding_reason: None,
        last_verified_conversation_ref: None,
    };

    let mut value = serde_json::to_value(&base).unwrap();
    let obj = value.as_object_mut().unwrap();
    assert!(!obj.contains_key("control_mode"));
    assert!(!obj.contains_key("recovery_hint"));
    assert!(!obj.contains_key("control_transport"));
    assert!(!obj.contains_key("delivery_guarantee"));

    let legacy_decoded: RuntimeObservation = serde_json::from_value(value).unwrap();
    assert_eq!(legacy_decoded.control_mode, None);
    assert_eq!(legacy_decoded.recovery_hint, None);
    assert_eq!(legacy_decoded.control_transport, None);
    assert_eq!(legacy_decoded.delivery_guarantee, None);

    for (mode, mode_wire) in [
        (RuntimeControlMode::NativeManaged, "native_managed"),
        (RuntimeControlMode::ObservationOnly, "observation_only"),
    ] {
        for (hint, hint_wire) in [
            (RecoveryHint::None, "none"),
            (RecoveryHint::ResumeAfterRestart, "resume_after_restart"),
            (RecoveryHint::ReattachAvailable, "reattach_available"),
            (RecoveryHint::ResolveStartupPrompt, "resolve_startup_prompt"),
            (RecoveryHint::ResolvePermission, "resolve_permission"),
        ] {
            let mut obs = base.clone();
            obs.control_mode = Some(mode);
            obs.recovery_hint = Some(hint);
            let encoded = serde_json::to_value(&obs).unwrap();
            assert_eq!(encoded["control_mode"], mode_wire);
            assert_eq!(encoded["recovery_hint"], hint_wire);
            let round_trip: RuntimeObservation = serde_json::from_value(encoded).unwrap();
            assert_eq!(round_trip.control_mode, Some(mode));
            assert_eq!(round_trip.recovery_hint, Some(hint));
        }
    }

    for (transport, wire) in [
        (RuntimeControlTransport::NativeAcp, "native_acp"),
        (
            RuntimeControlTransport::NativeAppServer,
            "native_app_server",
        ),
        (
            RuntimeControlTransport::NativeStreamJson,
            "native_stream_json",
        ),
        (RuntimeControlTransport::ManagedPty, "managed_pty"),
        (RuntimeControlTransport::ObservedPty, "observed_pty"),
        (RuntimeControlTransport::ObservationOnly, "observation_only"),
    ] {
        for (guarantee, guarantee_wire) in [
            (DeliveryGuarantee::NativeRpcAck, "native_rpc_ack"),
            (
                DeliveryGuarantee::HookAndTranscriptReadback,
                "hook_and_transcript_readback",
            ),
            (DeliveryGuarantee::PtyWriteOnly, "pty_write_only"),
            (DeliveryGuarantee::None, "none"),
        ] {
            let mut obs = base.clone();
            obs.control_transport = Some(transport);
            obs.delivery_guarantee = Some(guarantee);
            let encoded = serde_json::to_value(&obs).unwrap();
            assert_eq!(encoded["control_transport"], wire);
            assert_eq!(encoded["delivery_guarantee"], guarantee_wire);
            let round_trip: RuntimeObservation = serde_json::from_value(encoded).unwrap();
            assert_eq!(round_trip.control_transport, Some(transport));
            assert_eq!(round_trip.delivery_guarantee, Some(guarantee));
        }
    }
}

#[tokio::test]
async fn durable_receipt_store_replays_across_restart_and_separates_transient_vs_terminal() {
    use nession_coding_agent::{
        Binding, Discovery, EnterMode, Freshness, GuardedRuntime, MutationAuthority,
        ObservationSource, ProcessPresence, ReceiptClassification, ReceiptStore, RuntimeActivity,
        RuntimeObservation, RuntimeRef, SubmitOutcome,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct ConfigurableProvider {
        obs: RuntimeObservation,
        submit_calls: AtomicUsize,
        next_submit: std::sync::Mutex<SubmitOutcome>,
        next_cancel: std::sync::Mutex<Result<CancelOutcome, Refusal>>,
        next_exit: std::sync::Mutex<Result<ExitOutcome, Refusal>>,
        next_enter: std::sync::Mutex<Result<EnterOutcome, Refusal>>,
    }

    #[async_trait]
    impl Provider for ConfigurableProvider {
        fn descriptor(&self) -> ProviderDescriptor {
            ProviderDescriptor {
                provider_id: "cfg".into(),
                display_name: "Configurable".into(),
            }
        }
        async fn status(&self, _: &SessionRef) -> Result<Discovery, Refusal> {
            Ok(Discovery::Present {
                observation: Box::new(self.obs.clone()),
            })
        }
        async fn enter(&self, _: &EnterTarget) -> Result<EnterOutcome, Refusal> {
            self.next_enter.lock().unwrap().clone()
        }
        async fn submit(&self, _: &GuardedRuntime, _: &str) -> SubmitOutcome {
            self.submit_calls.fetch_add(1, Ordering::SeqCst);
            self.next_submit.lock().unwrap().clone()
        }
        async fn cancel(&self, _: &CancelTarget) -> Result<CancelOutcome, Refusal> {
            self.next_cancel.lock().unwrap().clone()
        }
        async fn exit(&self, _: &GuardedRuntime) -> Result<ExitOutcome, Refusal> {
            self.next_exit.lock().unwrap().clone()
        }
        async fn conversations(&self, _: &HistoryScope) -> Result<HistorySnapshot, Refusal> {
            Ok(HistorySnapshot {
                items: Vec::new(),
                completeness: Completeness::Complete,
                generation: "g1".into(),
            })
        }
        async fn messages(&self, _: &ConversationRef) -> Result<MessageSnapshot, Refusal> {
            Err(Refusal::NotFound)
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let receipts_path = tmp.path().join("coding-agent-receipts.json");
    let session = SessionRef {
        agent_id: "owner".into(),
        session: "work".into(),
    };
    let runtime_ref = RuntimeRef {
        target: session.clone(),
        session_instance_id: "inst-1".into(),
        runtime_instance_id: "rt-1".into(),
        provider_id: "cfg".into(),
    };
    let target = GuardedRuntime {
        runtime_ref: runtime_ref.clone(),
        expected_conversation_ref: None,
    };
    let provider = Arc::new(ConfigurableProvider {
        obs: RuntimeObservation {
            runtime_ref: runtime_ref.clone(),
            process: ProcessPresence::Running,
            activity: RuntimeActivity::Idle,
            waiting_reason: None,
            native_turn_ref: None,
            binding: Binding::Unbound,
            observed_at: Utc::now(),
            source: ObservationSource::Provider,
            freshness: Freshness::Current,
            control_mode: None,
            recovery_hint: None,
            control_transport: None,
            delivery_guarantee: None,
            binding_reason: None,
            last_verified_conversation_ref: None,
        },
        submit_calls: AtomicUsize::new(0),
        next_submit: std::sync::Mutex::new(SubmitOutcome::InputDispatched),
        next_cancel: std::sync::Mutex::new(Ok(CancelOutcome::Requested)),
        next_exit: std::sync::Mutex::new(Ok(ExitOutcome::Exited)),
        next_enter: std::sync::Mutex::new(Ok(EnterOutcome::Entered {
            runtime_ref: Box::new(runtime_ref.clone()),
            conversation_ref: None,
        })),
    });
    let authority = MutationAuthority {
        caller: "operator",
        session: &session,
        instance: "inst-1",
    };

    // Instance 1: enter/submit/cancel/exit commit, transient refusal does not poison,
    // terminal refusal persists.
    {
        let store = Arc::new(ReceiptStore::open_file(&receipts_path).unwrap());
        let service = CodingAgentService::with_receipt_store(
            "owner",
            [provider.clone() as Arc<dyn Provider>],
            Arc::new(FixtureScopes),
            store,
        )
        .unwrap();

        let enter_target = EnterTarget {
            session: session.clone(),
            expected_session_instance_id: "inst-1".into(),
            provider_id: "cfg".into(),
            mode: EnterMode::New,
            control_transport: None,
        };
        assert!(matches!(
            service.enter(&authority, &enter_target, "op-enter").await,
            Ok(EnterOutcome::Entered { .. })
        ));
        assert_eq!(
            service.submit(&authority, &target, "op-sub", "hello").await,
            Ok(SubmitOutcome::InputDispatched)
        );
        assert_eq!(
            service
                .cancel(
                    &authority,
                    &CancelTarget {
                        target: target.clone(),
                        expected_native_turn_ref: None,
                    },
                    "op-cancel",
                )
                .await,
            Ok(CancelOutcome::Requested)
        );
        assert_eq!(
            service.exit(&authority, &target, "op-exit").await,
            Ok(ExitOutcome::Exited)
        );

        // Transient infrastructure failure must not poison op-retry.
        *provider.next_submit.lock().unwrap() = SubmitOutcome::RefusedBeforeSend {
            reason: Refusal::Unavailable,
        };
        assert_eq!(
            service
                .submit(&authority, &target, "op-retry", "again")
                .await,
            Err(Refusal::Unavailable)
        );
        *provider.next_submit.lock().unwrap() = SubmitOutcome::InputDispatched;
        assert_eq!(
            service
                .submit(&authority, &target, "op-retry", "again")
                .await,
            Ok(SubmitOutcome::InputDispatched)
        );

        // Terminal refusal must persist and replay across restart.
        *provider.next_submit.lock().unwrap() = SubmitOutcome::RefusedBeforeSend {
            reason: Refusal::Unsupported,
        };
        assert_eq!(
            service.submit(&authority, &target, "op-term", "bad").await,
            Err(Refusal::Unsupported)
        );
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta = std::fs::symlink_metadata(&receipts_path).unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
    }

    // Instance 2 (simulated Agent restart): replays all committed/terminal outcomes,
    // refuses mismatched digest, never re-dispatches to provider.
    let calls_before_restart = provider.submit_calls.load(Ordering::SeqCst);
    {
        let store = Arc::new(ReceiptStore::open_file(&receipts_path).unwrap());
        let snap = store.snapshot().unwrap();
        assert!(snap.iter().any(|r| r.operation_request_id == "op-term"
            && r.classification == ReceiptClassification::TerminalRefusal));
        let service = CodingAgentService::with_receipt_store(
            "owner",
            [provider.clone() as Arc<dyn Provider>],
            Arc::new(FixtureScopes),
            store,
        )
        .unwrap();

        assert_eq!(
            service.submit(&authority, &target, "op-sub", "hello").await,
            Ok(SubmitOutcome::InputDispatched)
        );
        assert_eq!(
            service
                .submit(&authority, &target, "op-sub", "tampered")
                .await,
            Err(Refusal::Conflict)
        );
        assert_eq!(
            service.submit(&authority, &target, "op-term", "bad").await,
            Err(Refusal::Unsupported)
        );
        assert_eq!(
            service
                .cancel(
                    &authority,
                    &CancelTarget {
                        target: target.clone(),
                        expected_native_turn_ref: None,
                    },
                    "op-cancel",
                )
                .await,
            Ok(CancelOutcome::Requested)
        );
        assert_eq!(
            service.exit(&authority, &target, "op-exit").await,
            Ok(ExitOutcome::Exited)
        );
        assert_eq!(
            provider.submit_calls.load(Ordering::SeqCst),
            calls_before_restart
        );
    }

    // Security: permissive mode and symlink fail closed on open.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&receipts_path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(ReceiptStore::open_file(&receipts_path).is_err());

        let symlink_path = tmp.path().join("link-receipts.json");
        std::fs::set_permissions(&receipts_path, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::os::unix::fs::symlink(&receipts_path, &symlink_path).unwrap();
        assert!(ReceiptStore::open_file(&symlink_path).is_err());
    }
}

#[tokio::test]
async fn indeterminate_receipt_persists_blocks_new_keys_and_unlocks_after_readback() {
    use nession_coding_agent::{
        Binding, Discovery, Freshness, GuardedRuntime, MutationAuthority, ObservationSource,
        ProcessPresence, ReceiptClassification, ReceiptOperation, ReceiptOutcome, ReceiptRecord,
        ReceiptStore, RuntimeActivity, RuntimeObservation, RuntimeRef, SubmitOutcome,
    };
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    struct FlakyProvider {
        obs: RuntimeObservation,
        status_unknown: AtomicBool,
        submits: AtomicUsize,
        return_indeterminate: AtomicBool,
    }

    #[async_trait]
    impl Provider for FlakyProvider {
        fn descriptor(&self) -> ProviderDescriptor {
            ProviderDescriptor {
                provider_id: "flaky".into(),
                display_name: "Flaky".into(),
            }
        }
        async fn status(&self, _: &SessionRef) -> Result<Discovery, Refusal> {
            if self.status_unknown.load(Ordering::SeqCst) {
                Ok(Discovery::Unknown)
            } else {
                Ok(Discovery::Present {
                    observation: Box::new(self.obs.clone()),
                })
            }
        }
        async fn enter(&self, _: &EnterTarget) -> Result<EnterOutcome, Refusal> {
            Err(Refusal::Unsupported)
        }
        async fn submit(&self, _: &GuardedRuntime, _: &str) -> SubmitOutcome {
            self.submits.fetch_add(1, Ordering::SeqCst);
            if self.return_indeterminate.load(Ordering::SeqCst) {
                SubmitOutcome::Indeterminate
            } else {
                SubmitOutcome::InputDispatched
            }
        }
        async fn cancel(&self, _: &CancelTarget) -> Result<CancelOutcome, Refusal> {
            Err(Refusal::Unsupported)
        }
        async fn exit(&self, _: &GuardedRuntime) -> Result<ExitOutcome, Refusal> {
            Err(Refusal::Unsupported)
        }
        async fn conversations(&self, _: &HistoryScope) -> Result<HistorySnapshot, Refusal> {
            Ok(HistorySnapshot {
                items: Vec::new(),
                completeness: Completeness::Complete,
                generation: "g1".into(),
            })
        }
        async fn messages(&self, _: &ConversationRef) -> Result<MessageSnapshot, Refusal> {
            Err(Refusal::NotFound)
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let receipts_path = tmp.path().join("receipts.json");
    let session = SessionRef {
        agent_id: "owner".into(),
        session: "work".into(),
    };
    let runtime_ref = RuntimeRef {
        target: session.clone(),
        session_instance_id: "inst-1".into(),
        runtime_instance_id: "rt-1".into(),
        provider_id: "flaky".into(),
    };
    let target = GuardedRuntime {
        runtime_ref: runtime_ref.clone(),
        expected_conversation_ref: None,
    };
    let provider = Arc::new(FlakyProvider {
        obs: RuntimeObservation {
            runtime_ref,
            process: ProcessPresence::Running,
            activity: RuntimeActivity::Idle,
            waiting_reason: None,
            native_turn_ref: None,
            binding: Binding::Unbound,
            observed_at: Utc::now(),
            source: ObservationSource::Provider,
            freshness: Freshness::Current,
            control_mode: None,
            recovery_hint: None,
            control_transport: None,
            delivery_guarantee: None,
            binding_reason: None,
            last_verified_conversation_ref: None,
        },
        status_unknown: AtomicBool::new(false),
        submits: AtomicUsize::new(0),
        return_indeterminate: AtomicBool::new(true),
    });
    let authority = MutationAuthority {
        caller: "operator",
        session: &session,
        instance: "inst-1",
    };

    // Crash/indeterminate submit on instance 1.
    {
        let store = Arc::new(ReceiptStore::open_file(&receipts_path).unwrap());
        let service = CodingAgentService::with_receipt_store(
            "owner",
            [provider.clone() as Arc<dyn Provider>],
            Arc::new(FixtureScopes),
            store,
        )
        .unwrap();
        assert_eq!(
            service
                .submit(&authority, &target, "op-uncertain", "once")
                .await,
            Ok(SubmitOutcome::Indeterminate)
        );
    }

    // Restarted instance 2:
    // - Same key replays Indeterminate without resending.
    // - New key is refused with Conflict (barrier active) without poisoning op-new.
    // - Discovery::Unknown does NOT clear the barrier.
    // - Non-Unknown status() reconciles and unlocks op-new while op-uncertain still replays Indeterminate.
    provider.return_indeterminate.store(false, Ordering::SeqCst);
    {
        let store = Arc::new(ReceiptStore::open_file(&receipts_path).unwrap());
        let service = CodingAgentService::with_receipt_store(
            "owner",
            [provider.clone() as Arc<dyn Provider>],
            Arc::new(FixtureScopes),
            store,
        )
        .unwrap();

        assert_eq!(
            service
                .submit(&authority, &target, "op-uncertain", "once")
                .await,
            Ok(SubmitOutcome::Indeterminate)
        );
        assert_eq!(
            service.submit(&authority, &target, "op-new", "fresh").await,
            Err(Refusal::Conflict)
        );
        assert_eq!(provider.submits.load(Ordering::SeqCst), 1);

        provider.status_unknown.store(true, Ordering::SeqCst);
        let _ = service.status(&session, Some("flaky")).await.unwrap();
        assert_eq!(
            service.submit(&authority, &target, "op-new", "fresh").await,
            Err(Refusal::Conflict)
        );

        provider.status_unknown.store(false, Ordering::SeqCst);
        let _ = service.status(&session, Some("flaky")).await.unwrap();
        assert_eq!(
            service.submit(&authority, &target, "op-new", "fresh").await,
            Ok(SubmitOutcome::InputDispatched)
        );
        assert_eq!(
            service
                .submit(&authority, &target, "op-uncertain", "once")
                .await,
            Ok(SubmitOutcome::Indeterminate)
        );
        assert_eq!(provider.submits.load(Ordering::SeqCst), 2);
    }

    // Simulated crash while in_flight=true converts to durable unreconciled Indeterminate on load.
    let crash_path = tmp.path().join("crash-receipts.json");
    let crash_envelope = serde_json::json!({
        "schema_version": 1,
        "entries": [ReceiptRecord {
            caller: "operator".into(),
            operation: ReceiptOperation::Submit,
            operation_request_id: "op-crash".into(),
            payload_sha256: "0".repeat(64),
            session: session.clone(),
            session_instance_id: "inst-1".into(),
            provider_id: "flaky".into(),
            classification: ReceiptClassification::Committed,
            outcome: ReceiptOutcome::Submit(Ok(SubmitOutcome::InputDispatched)),
            recorded_at_ms: Utc::now().timestamp_millis(),
            in_flight: true,
            reconciled: true,
            refusal_detail: None,
        }]
    });
    std::fs::write(&crash_path, serde_json::to_vec(&crash_envelope).unwrap()).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&crash_path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let recovered = ReceiptStore::open_file(&crash_path).unwrap();
    let rec = recovered.snapshot().unwrap().pop().unwrap();
    assert!(!rec.in_flight);
    assert!(!rec.reconciled);
    assert_eq!(rec.classification, ReceiptClassification::Indeterminate);
    assert_eq!(
        rec.outcome,
        ReceiptOutcome::Submit(Ok(SubmitOutcome::Indeterminate))
    );
    assert!(recovered.has_unreconciled_indeterminate(&session, "inst-1", "flaky"));
}

#[tokio::test]
async fn in_flight_enter_does_not_trip_indeterminate_barrier_for_distinct_request_id() {
    use nession_coding_agent::{
        Discovery, EnterMode, EnterOutcome, EnterTarget, MutationAuthority, ReceiptStore,
        RuntimeRef,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::Notify;

    struct ConcurrentEnterProvider {
        calls: AtomicUsize,
        first_started: Notify,
        release_first: Notify,
    }

    #[async_trait]
    impl Provider for ConcurrentEnterProvider {
        fn descriptor(&self) -> ProviderDescriptor {
            ProviderDescriptor {
                provider_id: "conc".into(),
                display_name: "Concurrent".into(),
            }
        }
        async fn status(&self, _: &SessionRef) -> Result<Discovery, Refusal> {
            Ok(Discovery::Absent)
        }
        async fn enter(&self, target: &EnterTarget) -> Result<EnterOutcome, Refusal> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                self.first_started.notify_one();
                self.release_first.notified().await;
                Ok(EnterOutcome::Entered {
                    runtime_ref: Box::new(RuntimeRef {
                        target: target.session.clone(),
                        session_instance_id: target.expected_session_instance_id.clone(),
                        runtime_instance_id: "rt-1".into(),
                        provider_id: "conc".into(),
                    }),
                    conversation_ref: None,
                })
            } else {
                Ok(EnterOutcome::Pending)
            }
        }
        async fn submit(&self, _: &GuardedRuntime, _: &str) -> SubmitOutcome {
            SubmitOutcome::RefusedBeforeSend {
                reason: Refusal::Unsupported,
            }
        }
        async fn cancel(&self, _: &CancelTarget) -> Result<CancelOutcome, Refusal> {
            Err(Refusal::Unsupported)
        }
        async fn exit(&self, _: &GuardedRuntime) -> Result<ExitOutcome, Refusal> {
            Err(Refusal::Unsupported)
        }
        async fn conversations(&self, _: &HistoryScope) -> Result<HistorySnapshot, Refusal> {
            Err(Refusal::Unsupported)
        }
        async fn messages(&self, _: &ConversationRef) -> Result<MessageSnapshot, Refusal> {
            Err(Refusal::Unsupported)
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(ReceiptStore::open_file(tmp.path().join("receipts.json")).unwrap());
    let provider = Arc::new(ConcurrentEnterProvider {
        calls: AtomicUsize::new(0),
        first_started: Notify::new(),
        release_first: Notify::new(),
    });
    let service = Arc::new(
        CodingAgentService::with_receipt_store(
            "owner",
            [provider.clone() as Arc<dyn Provider>],
            Arc::new(FixtureScopes),
            store,
        )
        .unwrap(),
    );
    let session = SessionRef {
        agent_id: "owner".into(),
        session: "work".into(),
    };
    let target = EnterTarget {
        session: session.clone(),
        expected_session_instance_id: "inst-1".into(),
        provider_id: "conc".into(),
        mode: EnterMode::New,
        control_transport: None,
    };

    let svc1 = Arc::clone(&service);
    let t1 = target.clone();
    let s1 = session.clone();
    let first = tokio::spawn(async move {
        let auth = MutationAuthority {
            caller: "operator",
            session: &s1,
            instance: "inst-1",
        };
        svc1.enter(&auth, &t1, "op-1").await
    });

    provider.first_started.notified().await;
    let auth = MutationAuthority {
        caller: "operator",
        session: &session,
        instance: "inst-1",
    };
    assert_eq!(
        service.enter(&auth, &target, "op-2").await,
        Ok(EnterOutcome::Pending),
        "concurrent enter with distinct key must reach provider instead of hitting SC-02 barrier"
    );

    provider.release_first.notify_one();
    assert!(matches!(
        first.await.unwrap(),
        Ok(EnterOutcome::Entered { .. })
    ));
    assert_eq!(provider.calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn unreconciled_indeterminate_receipt_survives_ttl_expiry_until_reconciled() {
    use nession_coding_agent::{
        Binding, Discovery, Freshness, GuardedRuntime, MutationAuthority, ObservationSource,
        ProcessPresence, ReceiptStore, ReceiptStoreConfig, RuntimeActivity, RuntimeObservation,
        RuntimeRef, SubmitOutcome,
    };
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::Duration;

    struct SlowReconcileProvider {
        obs: RuntimeObservation,
        submits: AtomicUsize,
        return_indeterminate: AtomicBool,
    }

    #[async_trait]
    impl Provider for SlowReconcileProvider {
        fn descriptor(&self) -> ProviderDescriptor {
            ProviderDescriptor {
                provider_id: "ttl".into(),
                display_name: "TTL".into(),
            }
        }
        async fn status(&self, _: &SessionRef) -> Result<Discovery, Refusal> {
            Ok(Discovery::Present {
                observation: Box::new(self.obs.clone()),
            })
        }
        async fn enter(&self, _: &EnterTarget) -> Result<EnterOutcome, Refusal> {
            Err(Refusal::Unsupported)
        }
        async fn submit(&self, _: &GuardedRuntime, _: &str) -> SubmitOutcome {
            self.submits.fetch_add(1, Ordering::SeqCst);
            if self.return_indeterminate.load(Ordering::SeqCst) {
                SubmitOutcome::Indeterminate
            } else {
                SubmitOutcome::InputDispatched
            }
        }
        async fn cancel(&self, _: &CancelTarget) -> Result<CancelOutcome, Refusal> {
            Err(Refusal::Unsupported)
        }
        async fn exit(&self, _: &GuardedRuntime) -> Result<ExitOutcome, Refusal> {
            Err(Refusal::Unsupported)
        }
        async fn conversations(&self, _: &HistoryScope) -> Result<HistorySnapshot, Refusal> {
            Err(Refusal::Unsupported)
        }
        async fn messages(&self, _: &ConversationRef) -> Result<MessageSnapshot, Refusal> {
            Err(Refusal::Unsupported)
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let receipts_path = tmp.path().join("ttl-receipts.json");
    let config = ReceiptStoreConfig {
        ttl: Duration::from_millis(50),
        max_entries: 64,
    };
    let session = SessionRef {
        agent_id: "owner".into(),
        session: "work".into(),
    };
    let runtime_ref = RuntimeRef {
        target: session.clone(),
        session_instance_id: "inst-1".into(),
        runtime_instance_id: "rt-1".into(),
        provider_id: "ttl".into(),
    };
    let target = GuardedRuntime {
        runtime_ref: runtime_ref.clone(),
        expected_conversation_ref: None,
    };
    let provider = Arc::new(SlowReconcileProvider {
        obs: RuntimeObservation {
            runtime_ref,
            process: ProcessPresence::Running,
            activity: RuntimeActivity::Idle,
            waiting_reason: None,
            native_turn_ref: None,
            binding: Binding::Unbound,
            observed_at: Utc::now(),
            source: ObservationSource::Provider,
            freshness: Freshness::Current,
            control_mode: None,
            recovery_hint: None,
            control_transport: None,
            delivery_guarantee: None,
            binding_reason: None,
            last_verified_conversation_ref: None,
        },
        submits: AtomicUsize::new(0),
        return_indeterminate: AtomicBool::new(true),
    });
    let authority = MutationAuthority {
        caller: "operator",
        session: &session,
        instance: "inst-1",
    };

    // 1. Produce an Indeterminate receipt and wait past TTL.
    {
        let store = Arc::new(ReceiptStore::open_file_with_config(&receipts_path, config).unwrap());
        let service = CodingAgentService::with_receipt_store(
            "owner",
            [provider.clone() as Arc<dyn Provider>],
            Arc::new(FixtureScopes),
            store,
        )
        .unwrap();
        assert_eq!(
            service
                .submit(&authority, &target, "op-old-indet", "once")
                .await,
            Ok(SubmitOutcome::Indeterminate)
        );
        tokio::time::sleep(Duration::from_millis(80)).await;
        // Still blocked in-memory after TTL expiry.
        assert_eq!(
            service.submit(&authority, &target, "op-new", "fresh").await,
            Err(Refusal::Conflict)
        );
        assert_eq!(
            service
                .submit(&authority, &target, "op-old-indet", "once")
                .await,
            Ok(SubmitOutcome::Indeterminate)
        );
        assert_eq!(provider.submits.load(Ordering::SeqCst), 1);
    }

    // 2. Restart past TTL: unreconciled Indeterminate still persists and blocks op-new.
    provider.return_indeterminate.store(false, Ordering::SeqCst);
    {
        let store = Arc::new(ReceiptStore::open_file_with_config(&receipts_path, config).unwrap());
        let service = CodingAgentService::with_receipt_store(
            "owner",
            [provider.clone() as Arc<dyn Provider>],
            Arc::new(FixtureScopes),
            Arc::clone(&store),
        )
        .unwrap();
        assert!(store.has_unreconciled_indeterminate(&session, "inst-1", "ttl"));
        assert_eq!(
            service.submit(&authority, &target, "op-new", "fresh").await,
            Err(Refusal::Conflict)
        );
        assert_eq!(
            service
                .submit(&authority, &target, "op-old-indet", "once")
                .await,
            Ok(SubmitOutcome::Indeterminate)
        );
        assert_eq!(provider.submits.load(Ordering::SeqCst), 1);

        // 3. Explicit non-Unknown status() reconciles and refreshes TTL window.
        let _ = service.status(&session, Some("ttl")).await.unwrap();
        assert!(!store.has_unreconciled_indeterminate(&session, "inst-1", "ttl"));
        assert_eq!(
            service.submit(&authority, &target, "op-new", "fresh").await,
            Ok(SubmitOutcome::InputDispatched)
        );
        assert_eq!(
            service
                .submit(&authority, &target, "op-old-indet", "once")
                .await,
            Ok(SubmitOutcome::Indeterminate)
        );
        assert_eq!(provider.submits.load(Ordering::SeqCst), 2);

        // 4. Once reconciled, waiting past TTL allows pruning the old receipt.
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(!store.has_unreconciled_indeterminate(&session, "inst-1", "ttl"));
        assert!(store
            .snapshot()
            .unwrap()
            .iter()
            .all(|r| r.operation_request_id != "op-old-indet"));
    }
}

#[test]
fn mcp_aliases_emit_deprecation_hints_refuse_conflicts_and_keep_ws_strict() {
    use nession_coding_agent::protocol::enter::v1::EnterRequestV1;
    use nession_coding_agent::tools::normalize_mcp_aliases;
    use nession_protocol::ProtocolHintKind;
    use serde_json::json;

    // 1. `session_id` -> `session` emits structured deprecation ProtocolHint.
    let mut args = serde_json::Map::new();
    args.insert("agent_id".into(), json!("agent-1"));
    args.insert("session_id".into(), json!("dev"));
    let (normalized, hints) =
        normalize_mcp_aliases(args, "nession_coding_agent_status").expect("alias accepted");
    assert_eq!(normalized.get("session"), Some(&json!("dev")));
    assert!(!normalized.contains_key("session_id"));
    assert_eq!(hints.len(), 1);
    assert_eq!(hints[0].kind, ProtocolHintKind::Deprecation);
    assert_eq!(hints[0].code, "deprecated_parameter_alias");
    assert_eq!(hints[0].replacement.as_deref(), Some("session"));
    assert_eq!(hints[0].removal_version.as_deref(), Some("1.11.0"));

    // 2. Conflicting `session_id` and `session` is refused.
    let mut conflict = serde_json::Map::new();
    conflict.insert("agent_id".into(), json!("agent-1"));
    conflict.insert("session".into(), json!("dev"));
    conflict.insert("session_id".into(), json!("other"));
    let err = normalize_mcp_aliases(conflict, "nession_coding_agent_status").unwrap_err();
    assert!(err.message.contains("conflicting values"));

    // 3. `expected_turn_ref` <-> `expected_native_turn_ref` on cancel & permission_respond.
    let mut cancel_args = serde_json::Map::new();
    cancel_args.insert("agent_id".into(), json!("agent-1"));
    cancel_args.insert("session".into(), json!("dev"));
    cancel_args.insert("expected_turn_ref".into(), json!("turn-1"));
    let (cancel_norm, cancel_hints) =
        normalize_mcp_aliases(cancel_args, "nession_coding_agent_cancel").expect("cancel alias");
    assert_eq!(
        cancel_norm.get("expected_native_turn_ref"),
        Some(&json!("turn-1"))
    );
    assert!(!cancel_norm.contains_key("expected_turn_ref"));
    assert_eq!(cancel_hints.len(), 1);
    assert_eq!(
        cancel_hints[0].replacement.as_deref(),
        Some("expected_native_turn_ref")
    );

    let mut perm_args = serde_json::Map::new();
    perm_args.insert("agent_id".into(), json!("agent-1"));
    perm_args.insert("session".into(), json!("dev"));
    perm_args.insert("expected_native_turn_ref".into(), json!("turn-2"));
    let (perm_norm, perm_hints) =
        normalize_mcp_aliases(perm_args, "nession_coding_agent_permission_respond")
            .expect("permission_respond alias");
    assert_eq!(perm_norm.get("expected_turn_ref"), Some(&json!("turn-2")));
    assert!(!perm_norm.contains_key("expected_native_turn_ref"));
    assert_eq!(perm_hints.len(), 1);
    assert_eq!(
        perm_hints[0].replacement.as_deref(),
        Some("expected_turn_ref")
    );

    // 4. WebSocket EnterRequestV1 remains strictly deny_unknown_fields (rejects `session_id`).
    let ws_err = serde_json::from_value::<EnterRequestV1>(json!({
        "contract_version": 1,
        "agent_id": "agent-1",
        "session_id": "dev",
        "expected_session_instance_id": "inst-1",
        "provider_id": "codex",
        "operation_request_id": "op-1",
        "mode": "new"
    }));
    assert!(
        ws_err.is_err(),
        "WebSocket EnterRequestV1 must reject deprecated MCP alias `session_id`"
    );
}

#[tokio::test]
async fn submit_mcp_refusals_emit_field_level_diagnostics_without_leakage() {
    use nession_coding_agent::{
        Binding, Freshness, HistoryPage, MessagePage, ObservationSource, ProcessPresence,
        RuntimeActivity, RuntimeControlTransport, RuntimeObservation, RuntimeRef,
    };
    use nession_mcp::backend::{UnavailableClusterBackend, UnavailableNodeBackend};
    use nession_mcp::provider::McpToolProvider;
    use nession_mcp::ToolContext;
    use serde_json::json;
    use std::sync::atomic::Ordering;

    struct EndpointHarness(Arc<CodingAgentService>);

    #[async_trait]
    impl nession_coding_agent::Endpoint for EndpointHarness {
        async fn providers(
            &self,
            a: nession_coding_agent::protocol::providers::v2::ProvidersArguments,
        ) -> Result<Vec<nession_coding_agent::protocol::providers::v2::ProviderEntry>, Refusal>
        {
            Ok(self
                .0
                .providers(&a.agent_id)?
                .into_iter()
                .map(
                    |d| nession_coding_agent::protocol::providers::v2::ProviderEntry {
                        provider_id: d.provider_id,
                        display_name: d.display_name,
                        readiness: None,
                    },
                )
                .collect())
        }
        async fn status(
            &self,
            _: nession_coding_agent::protocol::status::v1::StatusArguments,
        ) -> Result<Vec<nession_coding_agent::protocol::status::v1::ProviderStatus>, Refusal>
        {
            Err(Refusal::Unsupported)
        }
        async fn enter(
            &self,
            _: nession_coding_agent::protocol::enter::v1::EnterArguments,
        ) -> Result<EnterOutcome, Refusal> {
            Err(Refusal::Unsupported)
        }
        async fn submit(
            &self,
            a: nession_coding_agent::protocol::submit::v1::SubmitArguments,
        ) -> Result<nession_coding_agent::SubmitOutcome, Refusal> {
            self.submit_diagnosed(a).await.map_err(|d| d.refusal)
        }
        async fn submit_diagnosed(
            &self,
            a: nession_coding_agent::protocol::submit::v1::SubmitArguments,
        ) -> Result<nession_coding_agent::SubmitOutcome, nession_coding_agent::RefusalDiagnostic>
        {
            let target = GuardedRuntime {
                runtime_ref: RuntimeRef {
                    target: SessionRef {
                        agent_id: a.agent_id.clone(),
                        session: nession_coding_agent::normalize_session_target_diagnosed(
                            &a.agent_id,
                            &a.session,
                        )?,
                    },
                    session_instance_id: a.expected_session_instance_id.clone(),
                    runtime_instance_id: a.runtime_instance_id,
                    provider_id: a.provider_id,
                },
                expected_conversation_ref: a.expected_conversation_ref,
            };
            let auth = nession_coding_agent::MutationAuthority {
                caller: "owner",
                session: &target.runtime_ref.target,
                instance: "inst-live",
            };
            self.0
                .submit_diagnosed(&auth, &target, &a.operation_request_id, &a.prompt)
                .await
        }
        async fn cancel(
            &self,
            _: nession_coding_agent::protocol::cancel::v1::CancelArguments,
        ) -> Result<CancelOutcome, Refusal> {
            Err(Refusal::Unsupported)
        }
        async fn exit(
            &self,
            _: nession_coding_agent::protocol::exit::v1::ExitArguments,
        ) -> Result<ExitOutcome, Refusal> {
            Err(Refusal::Unsupported)
        }
        async fn conversations(
            &self,
            _: nession_coding_agent::protocol::conversations::v2::ConversationsArguments,
        ) -> Result<HistoryPage, Refusal> {
            Err(Refusal::Unsupported)
        }
        async fn messages(
            &self,
            _: nession_coding_agent::protocol::messages::v2::MessagesArguments,
        ) -> Result<MessagePage, Refusal> {
            Err(Refusal::Unsupported)
        }
        async fn providers_v3(
            &self,
            _: nession_protocol::contracts::coding_agent::ProvidersRequestV3,
        ) -> Result<nession_protocol::contracts::coding_agent::ProvidersResponseV3, Refusal>
        {
            Err(Refusal::Unsupported)
        }
        async fn status_v2(
            &self,
            _: nession_protocol::contracts::coding_agent::StatusRequestV2,
        ) -> Result<nession_protocol::contracts::coding_agent::StatusResponseV2, Refusal> {
            Err(Refusal::Unsupported)
        }
        async fn conversations_v3(
            &self,
            _: nession_protocol::contracts::coding_agent::ConversationsRequestV3,
        ) -> Result<nession_protocol::contracts::coding_agent::ConversationsResponseV3, Refusal>
        {
            Err(Refusal::Unsupported)
        }
        async fn messages_v3(
            &self,
            _: nession_protocol::contracts::coding_agent::MessagesRequestV3,
        ) -> Result<nession_protocol::contracts::coding_agent::MessagesResponseV3, Refusal>
        {
            Err(Refusal::Unsupported)
        }
        async fn changes_v1(
            &self,
            _: nession_protocol::contracts::coding_agent::ChangesRequestV1,
        ) -> Result<nession_protocol::contracts::coding_agent::ChangesResponseV1, Refusal> {
            Err(Refusal::Unsupported)
        }
        async fn permissions_v1(
            &self,
            _: nession_protocol::contracts::coding_agent::PermissionsRequestV1,
        ) -> Result<nession_protocol::contracts::coding_agent::PermissionsResponseV1, Refusal>
        {
            Err(Refusal::Unsupported)
        }
        async fn enter_v2(
            &self,
            _: nession_protocol::contracts::coding_agent::EnterRequestV2,
        ) -> Result<nession_protocol::contracts::coding_agent::EnterResponseV2, Refusal> {
            Err(Refusal::Unsupported)
        }
        async fn submit_v2(
            &self,
            _: nession_protocol::contracts::coding_agent::SubmitRequestV2,
        ) -> Result<nession_protocol::contracts::coding_agent::SubmitResponseV2, Refusal> {
            Err(Refusal::Unsupported)
        }
        async fn cancel_v2(
            &self,
            _: nession_protocol::contracts::coding_agent::CancelRequestV2,
        ) -> Result<nession_protocol::contracts::coding_agent::CancelResponseV2, Refusal> {
            Err(Refusal::Unsupported)
        }
        async fn exit_v2(
            &self,
            _: nession_protocol::contracts::coding_agent::ExitRequestV2,
        ) -> Result<nession_protocol::contracts::coding_agent::ExitResponseV2, Refusal> {
            Err(Refusal::Unsupported)
        }
        async fn permission_respond_v1(
            &self,
            _: nession_protocol::contracts::coding_agent::PermissionRespondRequestV1,
        ) -> Result<nession_protocol::contracts::coding_agent::PermissionRespondResponseV1, Refusal>
        {
            Err(Refusal::Unsupported)
        }
        async fn receipt_v1(
            &self,
            _: nession_protocol::contracts::coding_agent::ReceiptLookupRequestV1,
        ) -> Result<nession_protocol::contracts::coding_agent::ReceiptLookupResponseV1, Refusal>
        {
            Err(Refusal::Unsupported)
        }
        async fn events_subscribe_v1(
            &self,
            _: nession_protocol::contracts::coding_agent::EventsSubscribeRequestV1,
        ) -> Result<nession_protocol::contracts::coding_agent::EventsSubscribeResponseV1, Refusal>
        {
            Err(Refusal::Unsupported)
        }
    }

    let secret_prompt = "SECRET_PROMPT_LEAK_GUARD_5898";
    let secret_scope = "SECRET_SCOPE_LEAK_GUARD_5898";
    let session = SessionRef {
        agent_id: "owner".into(),
        session: "work".into(),
    };
    let runtime_ref = RuntimeRef {
        target: session.clone(),
        session_instance_id: "inst-live".into(),
        runtime_instance_id: "rt-live".into(),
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
            source: ObservationSource::Provider,
            freshness: Freshness::Current,
            control_mode: None,
            recovery_hint: None,
            control_transport: Some(RuntimeControlTransport::ManagedPty),
            delivery_guarantee: None,
            binding_reason: Some("pre_first_turn".into()),
            last_verified_conversation_ref: None,
        },
        observable: true.into(),
        ambiguous: false,
        submits: 0.into(),
    });
    let service = Arc::new(
        CodingAgentService::new(
            "owner",
            [fixture.clone() as Arc<dyn Provider>],
            Arc::new(FixtureScopes),
        )
        .unwrap(),
    );
    let tool = nession_coding_agent::tools::CodingAgentTools(Arc::new(EndpointHarness(service)))
        .tools()
        .unwrap()
        .into_iter()
        .find(|t| t.name() == "nession_coding_agent_submit")
        .unwrap();
    let ctx = ToolContext::new(
        Arc::new(UnavailableClusterBackend::new("unused")),
        Arc::new(UnavailableNodeBackend::new("unused")),
    );
    let base = json!({
        "agent_id": "owner",
        "session": "work",
        "expected_session_instance_id": "inst-live",
        "provider_id": "runtime",
        "runtime_instance_id": "rt-live",
        "operation_request_id": "req-diag-1",
        "prompt": "hello"
    });

    let cases = vec![
        (
            "missing prompt",
            {
                let mut m = base.as_object().unwrap().clone();
                m.remove("prompt");
                m
            },
            "prompt",
            "missing",
            false,
        ),
        (
            "disallowed ESC in prompt",
            {
                let mut m = base.as_object().unwrap().clone();
                m.insert("prompt".into(), json!(format!("{secret_prompt}\x1b[201~")));
                m
            },
            "prompt",
            "disallowed_control_char",
            false,
        ),
        (
            "over-budget prompt",
            {
                let mut m = base.as_object().unwrap().clone();
                m.insert(
                    "prompt".into(),
                    json!(format!("{secret_prompt}\n{}", "a".repeat(17_000))),
                );
                m
            },
            "prompt",
            "exceeds_max_bytes",
            false,
        ),
        (
            "malformed session target",
            {
                let mut m = base.as_object().unwrap().clone();
                m.insert("session".into(), json!("owner:a:b"));
                m
            },
            "session",
            "malformed_session_target",
            false,
        ),
        (
            "session instance mismatch",
            {
                let mut m = base.as_object().unwrap().clone();
                m.insert("expected_session_instance_id".into(), json!("inst-stale"));
                m
            },
            "expected_session_instance_id",
            "session_instance_mismatch",
            true,
        ),
        (
            "runtime instance mismatch",
            {
                let mut m = base.as_object().unwrap().clone();
                m.insert("runtime_instance_id".into(), json!("rt-mismatch"));
                m
            },
            "runtime_instance_id",
            "runtime_instance_mismatch",
            true,
        ),
        (
            "operation_request_id empty",
            {
                let mut m = base.as_object().unwrap().clone();
                m.insert("operation_request_id".into(), json!(""));
                m
            },
            "operation_request_id",
            "empty",
            false,
        ),
        (
            "unbound with non-null expected_conversation_ref",
            {
                let mut m = base.as_object().unwrap().clone();
                m.insert(
                    "expected_conversation_ref".into(),
                    json!({
                        "scope": {
                            "agent_id": "owner",
                            "provider_id": "runtime",
                            "storage_scope_id": secret_scope
                        },
                        "provider_conversation_id": "conv-1"
                    }),
                );
                m
            },
            "expected_conversation_ref",
            "unbound_runtime_requires_null",
            true,
        ),
        (
            "malformed expected_conversation_ref",
            {
                let mut m = base.as_object().unwrap().clone();
                m.insert(
                    "expected_conversation_ref".into(),
                    json!({ "scope": { "agent_id": "owner", "storage_scope_id": secret_scope } }),
                );
                m
            },
            "expected_conversation_ref",
            "malformed",
            false,
        ),
    ];

    for (idx, (label, mut args, expected_field, expected_condition, expected_retryable)) in
        cases.into_iter().enumerate()
    {
        if args
            .get("operation_request_id")
            .and_then(|v| v.as_str())
            .is_some_and(|s| !s.is_empty())
        {
            args.insert(
                "operation_request_id".into(),
                json!(format!("req-diag-case-{idx}")),
            );
        }
        let err = tool.call_reply(&ctx, args).await.expect_err(label);
        assert_eq!(err.field.as_deref(), Some(expected_field), "{label}");
        assert_eq!(
            err.condition.as_deref(),
            Some(expected_condition),
            "{label}"
        );
        assert_eq!(err.retryable, Some(expected_retryable), "{label}");
        assert_ne!(
            err.message.to_ascii_lowercase(),
            "invalid argument",
            "{label}"
        );
        assert!(
            err.remediation.as_deref().is_some_and(|r| !r.is_empty()),
            "{label}"
        );
        assert!(
            !err.message.contains(secret_prompt),
            "prompt leaked in {label}"
        );
        assert!(
            !err.message.contains(secret_scope),
            "scope leaked in {label}"
        );
        let rem = err.remediation.unwrap_or_default();
        assert!(
            !rem.contains(secret_prompt),
            "prompt leaked in remediation {label}"
        );
        assert!(
            !rem.contains(secret_scope),
            "scope leaked in remediation {label}"
        );
    }

    // Reusing the same operation_request_id with a different payload must report
    // field="operation_request_id", condition="idempotency_payload_mismatch".
    let mut mismatch_args = base.as_object().unwrap().clone();
    mismatch_args.insert("operation_request_id".into(), json!("req-diag-case-1"));
    mismatch_args.insert("prompt".into(), json!("different payload"));
    let mismatch_err = tool
        .call_reply(&ctx, mismatch_args)
        .await
        .expect_err("payload mismatch");
    assert_eq!(mismatch_err.field.as_deref(), Some("operation_request_id"));
    assert_eq!(
        mismatch_err.condition.as_deref(),
        Some("idempotency_payload_mismatch")
    );
    assert_eq!(mismatch_err.retryable, Some(false));

    assert_eq!(fixture.submits.load(Ordering::SeqCst), 0);
}
