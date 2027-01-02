//! Comprehensive unit and WebSocket dispatch tests for the unified v2/v3/v1
//! Coding Agent Protocol runtime integration (#5720).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::Utc;
use nession_protocol::contracts::coding_agent::{
    BindingConfidence, BindingSource, BindingState, CancelRequestV2, CancelResponseV2,
    CapabilityAvailability, CapabilityReasonCode, ChangesRequestV1, ChangesResponseV1,
    CodingAgentConversationRef, CodingAgentErrorCode, CodingAgentEventPayload,
    CodingAgentHistoryScope, CodingAgentOperation, CodingAgentSessionRef, CommandEnvelope,
    ConversationsRequestV3, ConversationsResponseV3, EnterModeV2, EnterRequestV2, EnterResponseV2,
    EventSubscriptionAction, EventSubscriptionScope, EventsSubscribeRequestV1,
    EventsSubscribeResponseV1, ExecutionOutcome, ExitRequestV2, ExitResponseV2, MessagesRequestV3,
    MessagesResponseV3, NativeSubmitStatus, ObservedBinding, PageDirection, PermissionChoice,
    PermissionDecisionKind, PermissionOutcome, PermissionRequest, PermissionRespondRequestV1,
    PermissionRespondResponseV1, PermissionsRequestV1, PermissionsResponseV1, ProvidersRequestV3,
    ProvidersResponseV3, ReceiptLookupRequestV1, ReceiptLookupResponseV1, ResetReason,
    StatusRequestV2, StatusResponseV2, SubmitContentBlock, SubmitRequestV2, SubmitResponseV2,
    TransportAckStatus, WaitingReason, WIRE_CANCEL, WIRE_CHANGES, WIRE_CONVERSATIONS, WIRE_ENTER,
    WIRE_EVENTS_SUBSCRIBE, WIRE_EXIT, WIRE_MESSAGES, WIRE_PERMISSIONS, WIRE_PERMISSION_RESPOND,
    WIRE_PROVIDERS, WIRE_RECEIPT, WIRE_STATUS, WIRE_SUBMIT,
};
use serde_json::{json, Value};

use crate::event_stream::{session_scope, CodingAgentEventStream};
use crate::read_model::{
    build_text_block, ConversationSource, ConversationSummary as RmSummary, Coverage,
    IdentityProvenance, MessageActor, MessageRecord as RmMessage, MessageRole, TextFormat,
    MAX_TEXT_BLOCK_BYTES,
};
use crate::read_pagination::{
    CanonicalHistorySnapshot, CanonicalMessageSnapshot, RetentionBoundary, SnapshotWatermark,
};
use crate::{
    dispatch_websocket, Activity, Binding, CancelOutcome, CancelTarget, CodingAgentService,
    Completeness, ConversationRef, Discovery, Endpoint, EnterOutcome, EnterTarget, ExitOutcome,
    Freshness, GuardedRuntime, HistoryScope, HistoryScopeResolver, HistorySelector,
    HistorySnapshot, MessageSnapshot, MutationAuthority, ObservationSource, ProcessPresence,
    Provider, ProviderDescriptor, ReceiptStore, RecoveryHint, Refusal, RuntimeActivity,
    RuntimeControlMode, RuntimeControlOperation, RuntimeControlTransport, RuntimeObservation,
    RuntimeRef, SessionRef, SubmitOutcome,
};

struct FixedScopeResolver;

#[async_trait]
impl HistoryScopeResolver for FixedScopeResolver {
    async fn resolve(
        &self,
        agent_id: &str,
        provider_id: &str,
        selector: HistorySelector<'_>,
    ) -> Result<HistoryScope, Refusal> {
        let storage_scope_id = match selector {
            HistorySelector::Default | HistorySelector::Session(_) => "default-scope".to_string(),
            HistorySelector::Explicit(id) => id.to_string(),
        };
        Ok(HistoryScope {
            agent_id: agent_id.to_string(),
            provider_id: provider_id.to_string(),
            storage_scope_id,
        })
    }
}

struct StubProviderState {
    discovery: Discovery,
    control_err: Option<Refusal>,
    enter_result: Result<EnterOutcome, Refusal>,
    submit_result: SubmitOutcome,
    cancel_result: Result<CancelOutcome, Refusal>,
    exit_result: Result<ExitOutcome, Refusal>,
    source_generation: String,
    messages: Vec<RmMessage>,
    calls: Vec<String>,
}

struct StubProvider {
    id: &'static str,
    name: &'static str,
    state: Mutex<StubProviderState>,
}

impl StubProvider {
    fn new(id: &'static str, name: &'static str, discovery: Discovery) -> Arc<Self> {
        let conv = ConversationRef {
            scope: HistoryScope {
                agent_id: "agent-a".into(),
                provider_id: id.into(),
                storage_scope_id: "default-scope".into(),
            },
            provider_conversation_id: "conv-1".into(),
        };
        let rt = RuntimeRef {
            target: SessionRef {
                agent_id: "agent-a".into(),
                session: "work".into(),
            },
            session_instance_id: "inst-1".into(),
            runtime_instance_id: "rt-1".into(),
            provider_id: id.into(),
        };
        Arc::new(Self {
            id,
            name,
            state: Mutex::new(StubProviderState {
                discovery,
                control_err: None,
                enter_result: Ok(EnterOutcome::Entered {
                    runtime_ref: Box::new(rt),
                    conversation_ref: Some(conv.clone()),
                }),
                submit_result: SubmitOutcome::Accepted {
                    conversation_ref: conv,
                    native_turn_ref: Some("turn-1".into()),
                },
                cancel_result: Ok(CancelOutcome::Confirmed),
                exit_result: Ok(ExitOutcome::Exited),
                source_generation: "gen-1".into(),
                messages: vec![RmMessage {
                    message_id: "m-1".into(),
                    identity_provenance: IdentityProvenance::NativeUid,
                    revision: 1,
                    source_order: 1,
                    source_offset: None,
                    created_at: Some(Utc::now()),
                    role: MessageRole::User,
                    actor: MessageActor::Human,
                    parent_ref: None,
                    subagent_ref: None,
                    is_sidechain: false,
                    turn_ref: None,
                    native_item_ref: Some("item-1".into()),
                    blocks: vec![build_text_block(
                        "b-1".into(),
                        "hello unified",
                        TextFormat::Markdown,
                        MAX_TEXT_BLOCK_BYTES,
                        false,
                    )],
                }],
                calls: Vec::new(),
            }),
        })
    }

    fn summary(&self, scope: &HistoryScope, gen: &str) -> RmSummary {
        RmSummary {
            conversation_ref: ConversationRef {
                scope: scope.clone(),
                provider_conversation_id: "conv-1".into(),
            },
            source: ConversationSource {
                provider_id: self.id.into(),
                source_kind: "jsonl".into(),
                resource_id: Some("res-1".into()),
                source_generation: gen.into(),
            },
            title: Some("Unified test conv".into()),
            cwd: Some("/tmp/work".into()),
            created_at: Some(Utc::now()),
            last_activity_at: Some(Utc::now()),
            last_message_preview: Some("hello unified".into()),
            activity: Activity::Inactive,
            coverage: Coverage::pending(),
            binding: crate::read_model::ObservedBinding::Unbound,
        }
    }
}

#[async_trait]
impl Provider for StubProvider {
    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            provider_id: self.id.into(),
            display_name: self.name.into(),
        }
    }

    async fn status(&self, _session: &SessionRef) -> Result<Discovery, Refusal> {
        Ok(self.state.lock().unwrap().discovery.clone())
    }

    async fn enter(&self, _target: &EnterTarget) -> Result<EnterOutcome, Refusal> {
        let mut s = self.state.lock().unwrap();
        s.calls.push("enter".into());
        s.enter_result.clone()
    }

    async fn control_capability(
        &self,
        _observation: &RuntimeObservation,
        _operation: RuntimeControlOperation,
    ) -> Result<(), Refusal> {
        match self.state.lock().unwrap().control_err {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    async fn submit(&self, _target: &GuardedRuntime, _prompt: &str) -> SubmitOutcome {
        let mut s = self.state.lock().unwrap();
        s.calls.push("submit".into());
        s.submit_result.clone()
    }

    async fn cancel(&self, _target: &CancelTarget) -> Result<CancelOutcome, Refusal> {
        let mut s = self.state.lock().unwrap();
        s.calls.push("cancel".into());
        s.cancel_result.clone()
    }

    async fn exit(&self, _target: &GuardedRuntime) -> Result<ExitOutcome, Refusal> {
        let mut s = self.state.lock().unwrap();
        s.calls.push("exit".into());
        s.exit_result.clone()
    }

    async fn conversations(&self, _scope: &HistoryScope) -> Result<HistorySnapshot, Refusal> {
        Ok(HistorySnapshot {
            generation: "gen-legacy".into(),
            completeness: Completeness::Complete,
            items: Vec::new(),
        })
    }

    async fn messages(&self, conversation: &ConversationRef) -> Result<MessageSnapshot, Refusal> {
        Ok(MessageSnapshot {
            generation: "gen-legacy".into(),
            conversation: crate::ConversationSummary {
                conversation_ref: conversation.clone(),
                title: None,
                cwd: None,
                created_at: None,
                last_activity_at: None,
                last_message_preview: None,
                activity: Activity::Inactive,
            },
            items: Vec::new(),
            completeness: Completeness::Complete,
        })
    }

    async fn canonical_conversations(
        &self,
        scope: &HistoryScope,
    ) -> Result<CanonicalHistorySnapshot, Refusal> {
        let gen = self.state.lock().unwrap().source_generation.clone();
        Ok(CanonicalHistorySnapshot {
            generation: gen.clone(),
            completeness: Completeness::Complete,
            items: vec![self.summary(scope, &gen)],
            boundary: RetentionBoundary::default(),
        })
    }

    async fn canonical_messages(
        &self,
        conversation: &ConversationRef,
    ) -> Result<CanonicalMessageSnapshot, Refusal> {
        let s = self.state.lock().unwrap();
        let gen = s.source_generation.clone();
        let items = s.messages.clone();
        let count = items.len() as u64;
        drop(s);
        let mut cov = Coverage::pending();
        cov.source_completeness = Completeness::Complete;
        cov.raw_records = count;
        cov.projected_records = count;
        Ok(CanonicalMessageSnapshot {
            source_generation: gen.clone(),
            conversation: self.summary(&conversation.scope, &gen),
            items,
            coverage: cov,
            watermark: SnapshotWatermark {
                retained_count: count,
                retained_start_order: 1,
                retained_end_order: count.max(1),
                source_bytes: 64,
                snapshot_digest: format!("digest-{gen}"),
            },
            boundary: RetentionBoundary::default(),
        })
    }
}

fn present_obs(
    provider_id: &str,
    activity: RuntimeActivity,
    control_mode: RuntimeControlMode,
    waiting_reason: Option<&str>,
    recovery_hint: Option<RecoveryHint>,
) -> Discovery {
    Discovery::Present {
        observation: Box::new(RuntimeObservation {
            runtime_ref: RuntimeRef {
                target: SessionRef {
                    agent_id: "agent-a".into(),
                    session: "work".into(),
                },
                session_instance_id: "inst-1".into(),
                runtime_instance_id: "rt-1".into(),
                provider_id: provider_id.into(),
            },
            process: ProcessPresence::Running,
            activity,
            waiting_reason: waiting_reason.map(str::to_string),
            native_turn_ref: if activity == RuntimeActivity::Busy {
                Some("turn-1".into())
            } else {
                None
            },
            binding: Binding::Verified {
                conversation_ref: ConversationRef {
                    scope: HistoryScope {
                        agent_id: "agent-a".into(),
                        provider_id: provider_id.into(),
                        storage_scope_id: "default-scope".into(),
                    },
                    provider_conversation_id: "conv-1".into(),
                },
            },
            observed_at: Utc::now(),
            source: ObservationSource::Provider,
            freshness: Freshness::Current,
            control_mode: Some(control_mode),
            recovery_hint,
            control_transport: Some(RuntimeControlTransport::NativeStreamJson),
            delivery_guarantee: None,
            binding_reason: None,
            last_verified_conversation_ref: None,
        }),
    }
}

fn wire_conv_ref(provider_id: &str) -> CodingAgentConversationRef {
    CodingAgentConversationRef {
        scope: CodingAgentHistoryScope {
            agent_id: "agent-a".into(),
            provider_id: provider_id.into(),
            storage_scope_id: "default-scope".into(),
        },
        provider_conversation_id: "conv-1".into(),
    }
}

fn make_envelope(
    request_id: &str,
    operation: CodingAgentOperation,
    provider_id: &str,
    runtime_gen: Option<u64>,
    conv: Option<CodingAgentConversationRef>,
    rev: Option<u64>,
) -> CommandEnvelope {
    CommandEnvelope {
        request_id: request_id.into(),
        operation,
        session_ref: CodingAgentSessionRef {
            agent_id: "agent-a".into(),
            session: "work".into(),
            session_instance_id: Some("inst-1".into()),
        },
        expected_session_instance_id: "inst-1".into(),
        provider_id:
            nession_protocol::contracts::coding_agent::CodingAgentProviderId::parse_legacy_compat(
                provider_id,
            )
            .unwrap(),
        expected_runtime_generation: runtime_gen,
        expected_conversation_ref: conv,
        expected_turn_ref: None,
        expected_permission_ref: None,
        expected_revision: rev,
    }
}

struct ServiceEndpoint(Arc<CodingAgentService>);

#[async_trait]
impl Endpoint for ServiceEndpoint {
    async fn providers(
        &self,
        args: crate::protocol::providers::v2::ProvidersArguments,
    ) -> Result<Vec<crate::protocol::providers::v2::ProviderEntry>, Refusal> {
        self.0
            .providers(&args.agent_id)
            .map(|rows| rows.into_iter().map(Into::into).collect())
    }

    async fn status(
        &self,
        args: crate::protocol::status::v1::StatusArguments,
    ) -> Result<Vec<crate::protocol::status::v1::ProviderStatus>, Refusal> {
        let rows = self
            .0
            .status(
                &SessionRef {
                    agent_id: args.agent_id,
                    session: args.session,
                },
                args.provider_id.as_deref(),
            )
            .await?;
        Ok(rows
            .into_iter()
            .map(
                |(provider_id, discovery)| crate::protocol::status::v1::ProviderStatus {
                    provider_id,
                    discovery,
                    readiness: None,
                },
            )
            .collect())
    }

    async fn enter(
        &self,
        _args: crate::protocol::enter::v1::EnterArguments,
    ) -> Result<EnterOutcome, Refusal> {
        Err(Refusal::Unsupported)
    }

    async fn submit(
        &self,
        _args: crate::protocol::submit::v1::SubmitArguments,
    ) -> Result<SubmitOutcome, Refusal> {
        Err(Refusal::Unsupported)
    }

    async fn cancel(
        &self,
        _args: crate::protocol::cancel::v1::CancelArguments,
    ) -> Result<CancelOutcome, Refusal> {
        Err(Refusal::Unsupported)
    }

    async fn exit(
        &self,
        _args: crate::protocol::exit::v1::ExitArguments,
    ) -> Result<ExitOutcome, Refusal> {
        Err(Refusal::Unsupported)
    }

    async fn conversations(
        &self,
        _args: crate::protocol::conversations::v2::ConversationsArguments,
    ) -> Result<crate::HistoryPage, Refusal> {
        Err(Refusal::Unsupported)
    }

    async fn messages(
        &self,
        _args: crate::protocol::messages::v2::MessagesArguments,
    ) -> Result<crate::MessagePage, Refusal> {
        Err(Refusal::Unsupported)
    }

    async fn providers_v3(
        &self,
        request: ProvidersRequestV3,
    ) -> Result<ProvidersResponseV3, Refusal> {
        self.0.providers_v3(&request.agent_id)
    }

    async fn status_v2(&self, request: StatusRequestV2) -> Result<StatusResponseV2, Refusal> {
        let target = SessionRef {
            agent_id: request.agent_id,
            session: request.session_ref.session,
        };
        self.0
            .status_v2(
                &target,
                Some("inst-1"),
                request.provider_id.as_deref(),
                |_, _| {},
            )
            .await
    }

    async fn conversations_v3(
        &self,
        request: ConversationsRequestV3,
    ) -> Result<ConversationsResponseV3, Refusal> {
        let scope = HistoryScope {
            agent_id: request.agent_id.clone(),
            provider_id: request.provider_id.clone(),
            storage_scope_id: "default-scope".into(),
        };
        self.0
            .conversations_v3(&request, scope, &HashMap::new())
            .await
    }

    async fn messages_v3(&self, request: MessagesRequestV3) -> Result<MessagesResponseV3, Refusal> {
        self.0.messages_v3(&request, None).await
    }

    async fn changes_v1(&self, request: ChangesRequestV1) -> Result<ChangesResponseV1, Refusal> {
        self.0.changes_v1(&request)
    }

    async fn permissions_v1(
        &self,
        request: PermissionsRequestV1,
    ) -> Result<PermissionsResponseV1, Refusal> {
        self.0.permissions_v1(&request, Some("inst-1")).await
    }

    async fn enter_v2(&self, request: EnterRequestV2) -> Result<EnterResponseV2, Refusal> {
        let target = SessionRef {
            agent_id: "agent-a".into(),
            session: "work".into(),
        };
        let auth = MutationAuthority {
            caller: "agent-a",
            session: &target,
            instance: "inst-1",
        };
        self.0.enter_v2(&auth, &request).await
    }

    async fn submit_v2(&self, request: SubmitRequestV2) -> Result<SubmitResponseV2, Refusal> {
        let target = SessionRef {
            agent_id: "agent-a".into(),
            session: "work".into(),
        };
        let auth = MutationAuthority {
            caller: "agent-a",
            session: &target,
            instance: "inst-1",
        };
        self.0.submit_v2(&auth, &request).await
    }

    async fn cancel_v2(&self, request: CancelRequestV2) -> Result<CancelResponseV2, Refusal> {
        let target = SessionRef {
            agent_id: "agent-a".into(),
            session: "work".into(),
        };
        let auth = MutationAuthority {
            caller: "agent-a",
            session: &target,
            instance: "inst-1",
        };
        self.0.cancel_v2(&auth, &request).await
    }

    async fn exit_v2(&self, request: ExitRequestV2) -> Result<ExitResponseV2, Refusal> {
        let target = SessionRef {
            agent_id: "agent-a".into(),
            session: "work".into(),
        };
        let auth = MutationAuthority {
            caller: "agent-a",
            session: &target,
            instance: "inst-1",
        };
        self.0.exit_v2(&auth, &request).await
    }

    async fn permission_respond_v1(
        &self,
        request: PermissionRespondRequestV1,
    ) -> Result<PermissionRespondResponseV1, Refusal> {
        let target = SessionRef {
            agent_id: "agent-a".into(),
            session: "work".into(),
        };
        let auth = MutationAuthority {
            caller: "agent-a",
            session: &target,
            instance: "inst-1",
        };
        self.0.permission_respond_v1(&auth, &request).await
    }

    async fn receipt_v1(
        &self,
        request: ReceiptLookupRequestV1,
    ) -> Result<ReceiptLookupResponseV1, Refusal> {
        self.0.receipt_v1("agent-a", &request)
    }

    async fn events_subscribe_v1(
        &self,
        request: EventsSubscribeRequestV1,
    ) -> Result<EventsSubscribeResponseV1, Refusal> {
        self.0.events_subscribe_v1(&request)
    }
}

#[test]
fn protocol_descriptors_advertise_all_13_unified_units_alongside_legacy() {
    let descs = crate::protocol::descriptors().expect("descriptors");
    assert_eq!(descs.len(), 13);
    let has = |id: &str, v: u32| {
        descs
            .iter()
            .find(|d| d.id.as_str() == id)
            .is_some_and(|d| d.contracts.iter().any(|c| c.version.get() == v))
    };
    assert!(has(WIRE_PROVIDERS, 1) && has(WIRE_PROVIDERS, 2) && has(WIRE_PROVIDERS, 3));
    assert!(has(WIRE_STATUS, 1) && has(WIRE_STATUS, 2));
    assert!(has(WIRE_CONVERSATIONS, 1) && has(WIRE_CONVERSATIONS, 2) && has(WIRE_CONVERSATIONS, 3));
    assert!(has(WIRE_MESSAGES, 1) && has(WIRE_MESSAGES, 2) && has(WIRE_MESSAGES, 3));
    assert!(has(WIRE_CHANGES, 1));
    assert!(has(WIRE_PERMISSIONS, 1));
    assert!(has(WIRE_ENTER, 1) && has(WIRE_ENTER, 2));
    assert!(has(WIRE_SUBMIT, 1) && has(WIRE_SUBMIT, 2));
    assert!(has(WIRE_CANCEL, 1) && has(WIRE_CANCEL, 2));
    assert!(has(WIRE_EXIT, 1) && has(WIRE_EXIT, 2));
    assert!(has(WIRE_PERMISSION_RESPOND, 1));
    assert!(has(WIRE_RECEIPT, 1));
    assert!(has(WIRE_EVENTS_SUBSCRIBE, 1));
}

#[test]
fn event_stream_monotonic_cursor_overflow_epoch_reset_and_subscriptions() {
    let stream = CodingAgentEventStream::new();
    let scope = session_scope("agent-a", "work", Some("claude"));
    let (ep1, wm0) = stream.watermark(&scope);
    assert_eq!(wm0, 0);

    for i in 1..=5 {
        let (_, seq) = stream.publish(
            &scope,
            Some(format!("se-{i}")),
            CodingAgentEventPayload::TurnActivity {
                state: nession_protocol::contracts::coding_agent::RuntimeLifecycleState::Working,
                turn_ref: None,
                waiting_reason: None,
                session_event_id: Some(format!("se-{i}")),
            },
        );
        assert_eq!(seq, i);
    }

    let page1 = stream.changes(&scope, &ep1, 0, None, Some(2)).unwrap();
    assert_eq!(page1.events.len(), 2);
    assert!(page1.has_more);
    assert!(!page1.requires_fresh_snapshot);
    let page2 = stream
        .changes(&scope, &ep1, 0, page1.next_cursor.as_deref(), Some(2))
        .unwrap();
    assert_eq!(page2.events.len(), 2);
    assert_eq!(page2.events[0].seq, 3);

    // Wrong epoch requires fresh snapshot.
    let stale = stream.changes(&scope, "ep-old", 0, None, Some(10)).unwrap();
    assert!(stale.requires_fresh_snapshot);
    assert_eq!(stale.reset_reason, Some(ResetReason::EpochChanged));

    // Malformed cursor requires fresh snapshot.
    let bad_cur = stream
        .changes(&scope, &ep1, 0, Some("bad"), Some(10))
        .unwrap();
    assert!(bad_cur.requires_fresh_snapshot);
    assert_eq!(bad_cur.reset_reason, Some(ResetReason::CursorExpired));

    // Subscribe, renew, cross-scope refusal, unsubscribe.
    let sub = stream
        .subscribe(&EventsSubscribeRequestV1 {
            contract_version: 1,
            agent_id: "agent-a".into(),
            action: EventSubscriptionAction::Subscribe,
            scope: scope.clone(),
            after_epoch: Some(ep1.clone()),
            after_seq: Some(3),
            max_buffer_events: Some(64),
            subscription_id: None,
        })
        .unwrap();
    assert_eq!(sub.buffered_events.len(), 2);

    let other_scope = session_scope("agent-a", "other", Some("claude"));
    assert_eq!(
        stream
            .subscribe(&EventsSubscribeRequestV1 {
                contract_version: 1,
                agent_id: "agent-a".into(),
                action: EventSubscriptionAction::Renew,
                scope: other_scope,
                after_epoch: None,
                after_seq: None,
                max_buffer_events: Some(64),
                subscription_id: Some(sub.subscription_id.clone()),
            })
            .unwrap_err(),
        Refusal::Forbidden
    );

    let renewed = stream
        .subscribe(&EventsSubscribeRequestV1 {
            contract_version: 1,
            agent_id: "agent-a".into(),
            action: EventSubscriptionAction::Renew,
            scope: scope.clone(),
            after_epoch: Some(ep1.clone()),
            after_seq: Some(4),
            max_buffer_events: Some(32),
            subscription_id: Some(sub.subscription_id.clone()),
        })
        .unwrap();
    assert_eq!(renewed.buffered_events.len(), 1);

    let unsub = stream
        .subscribe(&EventsSubscribeRequestV1 {
            contract_version: 1,
            agent_id: "agent-a".into(),
            action: EventSubscriptionAction::Unsubscribe,
            scope: scope.clone(),
            after_epoch: None,
            after_seq: None,
            max_buffer_events: None,
            subscription_id: Some(sub.subscription_id),
        })
        .unwrap();
    assert!(!unsub.reset_required);

    // Explicit buffer overflow triggers reset.
    for _ in 0..1030 {
        stream.publish(
            &scope,
            None,
            CodingAgentEventPayload::TurnActivity {
                state: nession_protocol::contracts::coding_agent::RuntimeLifecycleState::Idle,
                turn_ref: None,
                waiting_reason: None,
                session_event_id: None,
            },
        );
    }
    let overflow = stream.changes(&scope, &ep1, 0, None, Some(10)).unwrap();
    assert!(overflow.requires_fresh_snapshot);
    assert_eq!(overflow.reset_reason, Some(ResetReason::BufferOverflow));

    // Explicit reset changes epoch.
    let (ep2, _) = stream.reset_scope(&scope, ResetReason::SourceReplaced);
    assert_ne!(ep1, ep2);
}

#[tokio::test]
async fn dispatch_all_13_unified_units_capabilities_fencing_receipts_and_permissions() {
    let dir = tempfile::tempdir().unwrap();
    let receipt_path = dir.path().join("receipts.json");
    let store = Arc::new(ReceiptStore::open_file(&receipt_path).unwrap());
    let provider = StubProvider::new(
        "claude",
        "Claude Code",
        present_obs(
            "claude",
            RuntimeActivity::Idle,
            RuntimeControlMode::NativeManaged,
            None,
            None,
        ),
    );
    let service = Arc::new(
        CodingAgentService::with_receipt_store(
            "agent-a",
            vec![provider.clone() as Arc<dyn Provider>],
            Arc::new(FixedScopeResolver),
            Arc::clone(&store),
        )
        .unwrap(),
    );
    let ep = ServiceEndpoint(Arc::clone(&service));

    // 1. providers v3 + version mismatch fails closed.
    let prov_val: Value = dispatch_websocket(
        &ep,
        WIRE_PROVIDERS,
        json!({ "contract_version": 3, "agent_id": "agent-a" }),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(prov_val["providers"][0]["provider_id"], "claude");
    assert_eq!(
        dispatch_websocket(
            &ep,
            WIRE_PROVIDERS,
            json!({ "contract_version": 99, "agent_id": "agent-a" }),
        )
        .await
        .unwrap(),
        Err(Refusal::Unsupported)
    );
    assert!(
        dispatch_websocket(&ep, "agent.coding-agent.nonexistent", json!({}))
            .await
            .is_none()
    );

    // 2. status v2 dynamic capabilities (Idle + NativeManaged).
    let status_val = dispatch_websocket(
        &ep,
        WIRE_STATUS,
        serde_json::to_value(StatusRequestV2 {
            contract_version: 2,
            agent_id: "agent-a".into(),
            session_ref: CodingAgentSessionRef {
                agent_id: "agent-a".into(),
                session: "work".into(),
                session_instance_id: Some("inst-1".into()),
            },
            provider_id: Some("claude".into()),
        })
        .unwrap(),
    )
    .await
    .unwrap()
    .unwrap();
    let status_resp: StatusResponseV2 = serde_json::from_value(status_val).unwrap();
    let caps = &status_resp.entries[0].capabilities;
    let find_cap = |op: CodingAgentOperation| caps.iter().find(|c| c.operation == op).unwrap();
    assert_eq!(
        find_cap(CodingAgentOperation::SubmitText).availability,
        CapabilityAvailability::Available
    );
    assert_eq!(
        find_cap(CodingAgentOperation::SubmitImage).availability,
        CapabilityAvailability::Blocked
    );
    assert_eq!(
        find_cap(CodingAgentOperation::Cancel).reason_code,
        CapabilityReasonCode::NoActiveTurn
    );
    let rev = status_resp.entries[0].revision;
    let rt_gen = status_resp.entries[0]
        .runtime_ref
        .as_ref()
        .unwrap()
        .runtime_generation;

    // 3. submit v2: unsupported image block refused fail-closed.
    let img_resp: SubmitResponseV2 = serde_json::from_value(
        dispatch_websocket(
            &ep,
            WIRE_SUBMIT,
            serde_json::to_value(SubmitRequestV2 {
                contract_version: 2,
                agent_id: "agent-a".into(),
                envelope: make_envelope(
                    "req-img",
                    CodingAgentOperation::SubmitImage,
                    "claude",
                    Some(rt_gen),
                    Some(wire_conv_ref("claude")),
                    Some(rev),
                ),
                blocks: vec![SubmitContentBlock::Image {
                    safe_ref: "img://1".into(),
                    mime_type: "image/png".into(),
                    byte_size: Some(12),
                    alt_text: None,
                }],
            })
            .unwrap(),
        )
        .await
        .unwrap()
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        img_resp.error.as_ref().unwrap().code,
        CodingAgentErrorCode::Unsupported
    );

    // 4. submit v2 text succeeds, same ID replays, different payload conflicts.
    let submit_req = SubmitRequestV2 {
        contract_version: 2,
        agent_id: "agent-a".into(),
        envelope: make_envelope(
            "req-sub-1",
            CodingAgentOperation::SubmitText,
            "claude",
            Some(rt_gen),
            Some(wire_conv_ref("claude")),
            Some(rev),
        ),
        blocks: vec![SubmitContentBlock::Text { text: "hi".into() }],
    };
    let s1: SubmitResponseV2 = serde_json::from_value(
        dispatch_websocket(&ep, WIRE_SUBMIT, serde_json::to_value(&submit_req).unwrap())
            .await
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert!(s1.error.is_none());
    assert_eq!(s1.receipt.transport_ack, TransportAckStatus::Admitted);
    assert_eq!(s1.receipt.native_submit, NativeSubmitStatus::Accepted);
    assert!(!s1.receipt.replayed);

    let s_replay: SubmitResponseV2 = serde_json::from_value(
        dispatch_websocket(&ep, WIRE_SUBMIT, serde_json::to_value(&submit_req).unwrap())
            .await
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert!(s_replay.receipt.replayed);

    let mut conflict_req = submit_req.clone();
    conflict_req.blocks = vec![SubmitContentBlock::Text {
        text: "different".into(),
    }];
    let s_conflict: SubmitResponseV2 = serde_json::from_value(
        dispatch_websocket(
            &ep,
            WIRE_SUBMIT,
            serde_json::to_value(&conflict_req).unwrap(),
        )
        .await
        .unwrap()
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        s_conflict.error.as_ref().unwrap().code,
        CodingAgentErrorCode::Conflict
    );

    // 5. receipt v1 lookup survives simulated restart via ReceiptStore::open_file.
    let reopened = Arc::new(ReceiptStore::open_file(&receipt_path).unwrap());
    let restarted_service = Arc::new(
        CodingAgentService::with_receipt_store(
            "agent-a",
            vec![provider.clone() as Arc<dyn Provider>],
            Arc::new(FixedScopeResolver),
            reopened,
        )
        .unwrap(),
    );
    let restarted_ep = ServiceEndpoint(Arc::clone(&restarted_service));
    let lookup_ok: ReceiptLookupResponseV1 = serde_json::from_value(
        dispatch_websocket(
            &restarted_ep,
            WIRE_RECEIPT,
            serde_json::to_value(ReceiptLookupRequestV1 {
                contract_version: 1,
                agent_id: "agent-a".into(),
                session_ref: CodingAgentSessionRef {
                    agent_id: "agent-a".into(),
                    session: "work".into(),
                    session_instance_id: Some("inst-1".into()),
                },
                operation_request_id: "req-sub-1".into(),
                operation: Some(CodingAgentOperation::SubmitText),
                payload_fingerprint: Some(s1.receipt.payload_fingerprint.clone()),
            })
            .unwrap(),
        )
        .await
        .unwrap()
        .unwrap(),
    )
    .unwrap();
    assert!(lookup_ok.found);
    assert_eq!(lookup_ok.fingerprint_matched, Some(true));
    assert!(lookup_ok.error.is_none());

    let lookup_bad: ReceiptLookupResponseV1 = serde_json::from_value(
        dispatch_websocket(
            &restarted_ep,
            WIRE_RECEIPT,
            serde_json::to_value(ReceiptLookupRequestV1 {
                contract_version: 1,
                agent_id: "agent-a".into(),
                session_ref: CodingAgentSessionRef {
                    agent_id: "agent-a".into(),
                    session: "work".into(),
                    session_instance_id: Some("inst-1".into()),
                },
                operation_request_id: "req-sub-1".into(),
                operation: Some(CodingAgentOperation::SubmitText),
                payload_fingerprint: Some("wrong-fp".into()),
            })
            .unwrap(),
        )
        .await
        .unwrap()
        .unwrap(),
    )
    .unwrap();
    assert!(lookup_bad.found);
    assert_eq!(lookup_bad.fingerprint_matched, Some(false));
    assert_eq!(
        lookup_bad.error.as_ref().unwrap().code,
        CodingAgentErrorCode::Conflict
    );

    // 6. conversations v3 + messages v3 + append sync to changes v1.
    let conv_resp: ConversationsResponseV3 = serde_json::from_value(
        dispatch_websocket(
            &ep,
            WIRE_CONVERSATIONS,
            serde_json::to_value(ConversationsRequestV3 {
                contract_version: 3,
                agent_id: "agent-a".into(),
                provider_id: "claude".into(),
                session_ref: None,
                storage_scope_id: Some("default-scope".into()),
                cwd: None,
                cursor: None,
                limit: Some(20),
            })
            .unwrap(),
        )
        .await
        .unwrap()
        .unwrap(),
    )
    .unwrap();
    assert_eq!(conv_resp.items.len(), 1);

    let msg_resp1: MessagesResponseV3 = serde_json::from_value(
        dispatch_websocket(
            &ep,
            WIRE_MESSAGES,
            serde_json::to_value(MessagesRequestV3 {
                contract_version: 3,
                agent_id: "agent-a".into(),
                conversation_ref: wire_conv_ref("claude"),
                cursor: None,
                limit: Some(50),
                direction: Some(PageDirection::Latest),
            })
            .unwrap(),
        )
        .await
        .unwrap()
        .unwrap(),
    )
    .unwrap();
    assert_eq!(msg_resp1.snapshot.records.len(), 1);

    // Append message and verify changes v1 receives RecordUpsert.
    {
        let mut st = provider.state.lock().unwrap();
        st.source_generation = "gen-2".into();
        st.messages.push(RmMessage {
            message_id: "m-2".into(),
            identity_provenance: IdentityProvenance::NativeUid,
            revision: 1,
            source_order: 2,
            source_offset: None,
            created_at: Some(Utc::now()),
            role: MessageRole::Assistant,
            actor: MessageActor::Agent,
            parent_ref: None,
            subagent_ref: None,
            is_sidechain: false,
            turn_ref: None,
            native_item_ref: Some("item-2".into()),
            blocks: vec![build_text_block(
                "b-2".into(),
                "reply",
                TextFormat::Markdown,
                MAX_TEXT_BLOCK_BYTES,
                false,
            )],
        });
    }
    let _msg_resp2: MessagesResponseV3 = serde_json::from_value(
        dispatch_websocket(
            &ep,
            WIRE_MESSAGES,
            serde_json::to_value(MessagesRequestV3 {
                contract_version: 3,
                agent_id: "agent-a".into(),
                conversation_ref: wire_conv_ref("claude"),
                cursor: None,
                limit: Some(50),
                direction: Some(PageDirection::Latest),
            })
            .unwrap(),
        )
        .await
        .unwrap()
        .unwrap(),
    )
    .unwrap();
    let changes: ChangesResponseV1 = serde_json::from_value(
        dispatch_websocket(
            &ep,
            WIRE_CHANGES,
            serde_json::to_value(ChangesRequestV1 {
                contract_version: 1,
                agent_id: "agent-a".into(),
                scope: EventSubscriptionScope::Conversation {
                    conversation_ref: wire_conv_ref("claude"),
                },
                after_epoch: msg_resp1.snapshot.epoch.clone(),
                after_seq: msg_resp1.snapshot.watermark_seq,
                cursor: None,
                limit: Some(20),
            })
            .unwrap(),
        )
        .await
        .unwrap()
        .unwrap(),
    )
    .unwrap();
    assert_eq!(changes.events.len(), 1);
    assert!(matches!(
        changes.events[0].payload,
        CodingAgentEventPayload::RecordUpsert { .. }
    ));

    // 7. exit v2 refuses preserve_session=false, accepts preserve_session=true.
    let bad_exit: ExitResponseV2 = serde_json::from_value(
        dispatch_websocket(
            &ep,
            WIRE_EXIT,
            serde_json::to_value(ExitRequestV2 {
                contract_version: 2,
                agent_id: "agent-a".into(),
                envelope: make_envelope(
                    "req-exit-bad",
                    CodingAgentOperation::Exit,
                    "claude",
                    Some(rt_gen),
                    Some(wire_conv_ref("claude")),
                    Some(rev),
                ),
                preserve_session: false,
            })
            .unwrap(),
        )
        .await
        .unwrap()
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        bad_exit.error.as_ref().unwrap().code,
        CodingAgentErrorCode::InvalidInput
    );

    let ok_exit: ExitResponseV2 = serde_json::from_value(
        dispatch_websocket(
            &ep,
            WIRE_EXIT,
            serde_json::to_value(ExitRequestV2 {
                contract_version: 2,
                agent_id: "agent-a".into(),
                envelope: make_envelope(
                    "req-exit-ok",
                    CodingAgentOperation::Exit,
                    "claude",
                    Some(rt_gen),
                    Some(wire_conv_ref("claude")),
                    Some(rev),
                ),
                preserve_session: true,
            })
            .unwrap(),
        )
        .await
        .unwrap()
        .unwrap(),
    )
    .unwrap();
    assert!(ok_exit.error.is_none());
    assert!(ok_exit.session_preserved);
    assert_eq!(
        ok_exit.receipt.execution_outcome,
        ExecutionOutcome::Succeeded
    );

    // 8. enter v2 & cancel v2 (when Busy).
    provider.state.lock().unwrap().discovery = present_obs(
        "claude",
        RuntimeActivity::Busy,
        RuntimeControlMode::NativeManaged,
        None,
        None,
    );
    let cancel_resp: CancelResponseV2 = serde_json::from_value(
        dispatch_websocket(
            &ep,
            WIRE_CANCEL,
            serde_json::to_value(CancelRequestV2 {
                contract_version: 2,
                agent_id: "agent-a".into(),
                envelope: make_envelope(
                    "req-cancel-1",
                    CodingAgentOperation::Cancel,
                    "claude",
                    Some(rt_gen),
                    Some(wire_conv_ref("claude")),
                    None,
                ),
            })
            .unwrap(),
        )
        .await
        .unwrap()
        .unwrap(),
    )
    .unwrap();
    assert!(cancel_resp.error.is_none());
    assert_eq!(
        cancel_resp.receipt.execution_outcome,
        ExecutionOutcome::Cancelled
    );

    provider.state.lock().unwrap().discovery = Discovery::Absent;
    let enter_resp: EnterResponseV2 = serde_json::from_value(
        dispatch_websocket(
            &ep,
            WIRE_ENTER,
            serde_json::to_value(EnterRequestV2 {
                contract_version: 2,
                agent_id: "agent-a".into(),
                envelope: make_envelope(
                    "req-enter-1",
                    CodingAgentOperation::EnterNew,
                    "claude",
                    None,
                    None,
                    None,
                ),
                mode: EnterModeV2::New,
                control_transport: None,
            })
            .unwrap(),
        )
        .await
        .unwrap()
        .unwrap(),
    )
    .unwrap();
    assert!(enter_resp.error.is_none());
    assert!(enter_resp.runtime_ref.is_some());

    // 9. permissions v1 + permission.respond v1: structured winner/replay/loser + read_only_fallback.
    service
        .register_permission(PermissionRequest {
            permission_ref: "perm-1".into(),
            session_ref: CodingAgentSessionRef {
                agent_id: "agent-a".into(),
                session: "work".into(),
                session_instance_id: Some("inst-1".into()),
            },
            session_instance_id: "inst-1".into(),
            runtime_generation: rt_gen,
            conversation_ref: Some(wire_conv_ref("claude")),
            turn_ref: None,
            provider_id: "claude".into(),
            action_kind: "bash".into(),
            action_description: "Run cargo test".into(),
            parameters: Vec::new(),
            choices: vec![
                PermissionChoice {
                    choice_id: "allow_once".into(),
                    label: "Allow once".into(),
                    decision_kind: PermissionDecisionKind::AllowOnce,
                    is_destructive: false,
                },
                PermissionChoice {
                    choice_id: "deny".into(),
                    label: "Deny".into(),
                    decision_kind: PermissionDecisionKind::Deny,
                    is_destructive: false,
                },
            ],
            revision: 1,
            created_at_ms: 100,
            expires_at_ms: None,
            outcome: PermissionOutcome::Pending,
            resolved_choice_id: None,
            winner_request_id: None,
            read_only_fallback: false,
            native_detail_summary: None,
        })
        .unwrap();

    let perms: PermissionsResponseV1 = serde_json::from_value(
        dispatch_websocket(
            &ep,
            WIRE_PERMISSIONS,
            serde_json::to_value(PermissionsRequestV1 {
                contract_version: 1,
                agent_id: "agent-a".into(),
                session_ref: CodingAgentSessionRef {
                    agent_id: "agent-a".into(),
                    session: "work".into(),
                    session_instance_id: Some("inst-1".into()),
                },
                provider_id: Some("claude".into()),
                runtime_generation: None,
                conversation_ref: None,
                include_resolved: false,
            })
            .unwrap(),
        )
        .await
        .unwrap()
        .unwrap(),
    )
    .unwrap();
    assert_eq!(perms.items.len(), 1);

    let win_req = PermissionRespondRequestV1 {
        contract_version: 1,
        agent_id: "agent-a".into(),
        envelope: make_envelope(
            "perm-win",
            CodingAgentOperation::PermissionRespond,
            "claude",
            Some(rt_gen),
            Some(wire_conv_ref("claude")),
            Some(1),
        ),
        permission_ref: "perm-1".into(),
        choice_id: "allow_once".into(),
    };
    let win: PermissionRespondResponseV1 = serde_json::from_value(
        dispatch_websocket(
            &ep,
            WIRE_PERMISSION_RESPOND,
            serde_json::to_value(&win_req).unwrap(),
        )
        .await
        .unwrap()
        .unwrap(),
    )
    .unwrap();
    assert!(win.error.is_none());
    assert!(!win.already_resolved);

    let replay: PermissionRespondResponseV1 = serde_json::from_value(
        dispatch_websocket(
            &ep,
            WIRE_PERMISSION_RESPOND,
            serde_json::to_value(&win_req).unwrap(),
        )
        .await
        .unwrap()
        .unwrap(),
    )
    .unwrap();
    assert!(replay.error.is_none());
    assert!(replay.already_resolved);

    let mut lose_req = win_req.clone();
    lose_req.envelope.request_id = "perm-lose".into();
    lose_req.choice_id = "deny".into();
    let lose: PermissionRespondResponseV1 = serde_json::from_value(
        dispatch_websocket(
            &ep,
            WIRE_PERMISSION_RESPOND,
            serde_json::to_value(&lose_req).unwrap(),
        )
        .await
        .unwrap()
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        lose.error.as_ref().unwrap().code,
        CodingAgentErrorCode::Conflict
    );

    // Waiting-permission fallback stays read_only_fallback and refuses remote approval.
    provider.state.lock().unwrap().discovery = present_obs(
        "claude",
        RuntimeActivity::Waiting,
        RuntimeControlMode::ObservationOnly,
        Some("permission approval required"),
        Some(RecoveryHint::ResolvePermission),
    );
    let st_wait = ep
        .status_v2(StatusRequestV2 {
            contract_version: 2,
            agent_id: "agent-a".into(),
            session_ref: CodingAgentSessionRef {
                agent_id: "agent-a".into(),
                session: "work".into(),
                session_instance_id: Some("inst-1".into()),
            },
            provider_id: Some("claude".into()),
        })
        .await
        .unwrap();
    assert_eq!(
        st_wait.entries[0].waiting_reason,
        Some(WaitingReason::Permission)
    );
    let fallback_list = ep
        .permissions_v1(PermissionsRequestV1 {
            contract_version: 1,
            agent_id: "agent-a".into(),
            session_ref: CodingAgentSessionRef {
                agent_id: "agent-a".into(),
                session: "work".into(),
                session_instance_id: Some("inst-1".into()),
            },
            provider_id: Some("claude".into()),
            runtime_generation: None,
            conversation_ref: None,
            include_resolved: false,
        })
        .await
        .unwrap();
    let fb = fallback_list
        .items
        .iter()
        .find(|p| p.read_only_fallback)
        .expect("fallback permission materialized");
    let fb_resp = ep
        .permission_respond_v1(PermissionRespondRequestV1 {
            contract_version: 1,
            agent_id: "agent-a".into(),
            envelope: make_envelope(
                "perm-fb",
                CodingAgentOperation::PermissionRespond,
                "claude",
                Some(fb.runtime_generation),
                None,
                Some(1),
            ),
            permission_ref: fb.permission_ref.clone(),
            choice_id: "allow_once".into(),
        })
        .await
        .unwrap();
    assert_eq!(
        fb_resp.error.as_ref().unwrap().code,
        CodingAgentErrorCode::Unsupported
    );

    // Manual observe_only reports SubmitText as Blocked(ManualObserveOnly).
    let submit_cap = st_wait.entries[0]
        .capabilities
        .iter()
        .find(|c| c.operation == CodingAgentOperation::SubmitText)
        .unwrap();
    assert_eq!(submit_cap.availability, CapabilityAvailability::Blocked);
    assert_eq!(
        submit_cap.reason_code,
        CapabilityReasonCode::ManualObserveOnly
    );

    // Events subscribe v1 roundtrip.
    let sub: EventsSubscribeResponseV1 = serde_json::from_value(
        dispatch_websocket(
            &ep,
            WIRE_EVENTS_SUBSCRIBE,
            serde_json::to_value(EventsSubscribeRequestV1 {
                contract_version: 1,
                agent_id: "agent-a".into(),
                action: EventSubscriptionAction::Subscribe,
                scope: session_scope("agent-a", "work", Some("claude")),
                after_epoch: None,
                after_seq: None,
                max_buffer_events: Some(32),
                subscription_id: None,
            })
            .unwrap(),
        )
        .await
        .unwrap()
        .unwrap(),
    )
    .unwrap();
    assert!(sub.subscription_id.starts_with("sub-"));

    // Silence unused imports check cleanly.
    let _ = (
        BindingConfidence::Authoritative,
        BindingSource::ProviderHook,
        BindingState::Unbound { reason: None },
        ObservedBinding {
            session_ref: CodingAgentSessionRef {
                agent_id: "agent-a".into(),
                session: "work".into(),
                session_instance_id: Some("inst-1".into()),
            },
            runtime_ref: None,
            confidence: BindingConfidence::Authoritative,
            source: BindingSource::ProviderHook,
            observed_at_ms: 0,
        },
        EnterModeV2::New,
    );
}

#[tokio::test]
async fn unified_native_permission_lifecycle_cas_replay_unknown_and_supersession() {
    use crate::{DeliveryGuarantee, NativePermissionResponseOutcome, NativePermissionSnapshot};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex as StdMutex;

    struct PermStubProvider {
        obs: StdMutex<Discovery>,
        pending: StdMutex<Vec<NativePermissionSnapshot>>,
        respond_mode: StdMutex<NativePermissionResponseOutcome>,
        respond_calls: AtomicUsize,
    }

    #[async_trait]
    impl Provider for PermStubProvider {
        fn descriptor(&self) -> ProviderDescriptor {
            ProviderDescriptor {
                provider_id: "agy".into(),
                display_name: "Antigravity CLI".into(),
            }
        }
        async fn status(&self, _: &SessionRef) -> Result<Discovery, Refusal> {
            Ok(self.obs.lock().unwrap().clone())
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
        async fn messages(&self, _: &ConversationRef) -> Result<MessageSnapshot, Refusal> {
            Err(Refusal::Unsupported)
        }
        async fn pending_permissions(
            &self,
            _: &SessionRef,
        ) -> Result<Vec<NativePermissionSnapshot>, Refusal> {
            Ok(self.pending.lock().unwrap().clone())
        }
        async fn respond_permission(
            &self,
            _: &GuardedRuntime,
            _native_key: &str,
            choice_id: &str,
        ) -> Result<NativePermissionResponseOutcome, Refusal> {
            self.respond_calls.fetch_add(1, Ordering::SeqCst);
            let mode = self.respond_mode.lock().unwrap().clone();
            if matches!(mode, NativePermissionResponseOutcome::Confirmed { .. }) {
                self.pending.lock().unwrap().clear();
                return Ok(NativePermissionResponseOutcome::Confirmed {
                    resolved_choice_id: choice_id.to_string(),
                });
            }
            Ok(mode)
        }
    }

    let make_obs = |activity: RuntimeActivity, waiting_reason: Option<&str>| Discovery::Present {
        observation: Box::new(RuntimeObservation {
            runtime_ref: RuntimeRef {
                target: SessionRef {
                    agent_id: "agent-a".into(),
                    session: "work".into(),
                },
                session_instance_id: "inst-1".into(),
                runtime_instance_id: "rt-1".into(),
                provider_id: "agy".into(),
            },
            process: ProcessPresence::Running,
            activity,
            waiting_reason: waiting_reason.map(str::to_string),
            native_turn_ref: Some("turn-1".into()),
            binding: Binding::Verified {
                conversation_ref: ConversationRef {
                    scope: HistoryScope {
                        agent_id: "agent-a".into(),
                        provider_id: "agy".into(),
                        storage_scope_id: "scope-1".into(),
                    },
                    provider_conversation_id: "conv-1".into(),
                },
            },
            observed_at: chrono::Utc::now(),
            source: ObservationSource::Provider,
            freshness: Freshness::Current,
            control_mode: Some(RuntimeControlMode::NativeManaged),
            recovery_hint: waiting_reason.map(|_| RecoveryHint::ResolvePermission),
            control_transport: Some(RuntimeControlTransport::NativeAcp),
            delivery_guarantee: Some(DeliveryGuarantee::NativeRpcAck),
            binding_reason: None,
            last_verified_conversation_ref: None,
        }),
    };

    let stub = Arc::new(PermStubProvider {
        obs: StdMutex::new(make_obs(
            RuntimeActivity::Waiting,
            Some("permission_required"),
        )),
        pending: StdMutex::new(Vec::new()),
        respond_mode: StdMutex::new(NativePermissionResponseOutcome::Confirmed {
            resolved_choice_id: "allow_once".into(),
        }),
        respond_calls: AtomicUsize::new(0),
    });
    let receipts = Arc::new(ReceiptStore::in_memory());
    let service = Arc::new(
        CodingAgentService::with_receipt_store(
            "agent-a",
            vec![stub.clone() as Arc<dyn Provider>],
            Arc::new(FixedScopeResolver),
            receipts,
        )
        .unwrap(),
    );
    let session = SessionRef {
        agent_id: "agent-a".into(),
        session: "work".into(),
    };
    let auth = MutationAuthority {
        caller: "operator-1",
        session: &session,
        instance: "inst-1",
    };

    // 1. Headless waiting without structured options -> honest headless fallback.
    let fb_list = service
        .permissions_v1(
            &PermissionsRequestV1 {
                contract_version: 1,
                agent_id: "agent-a".into(),
                session_ref: CodingAgentSessionRef {
                    agent_id: "agent-a".into(),
                    session: "work".into(),
                    session_instance_id: Some("inst-1".into()),
                },
                provider_id: Some("agy".into()),
                runtime_generation: None,
                conversation_ref: None,
                include_resolved: false,
            },
            Some("inst-1"),
        )
        .await
        .unwrap();
    assert_eq!(fb_list.items.len(), 1);
    assert!(fb_list.items[0].read_only_fallback);
    assert_eq!(
        fb_list.items[0].action_kind,
        "headless_permission_unavailable"
    );

    // 2. Structured request supersedes matching fallback; two distinct requests remain distinct.
    *stub.pending.lock().unwrap() = vec![
        NativePermissionSnapshot {
            native_key: "acp:1".into(),
            runtime_instance_id: "rt-1".into(),
            conversation_ref: None,
            turn_ref: Some("turn-1".into()),
            action_kind: "execute".into(),
            action_description: "Run cargo check".into(),
            parameters: Vec::new(),
            choices: vec![
                PermissionChoice {
                    choice_id: "allow_once".into(),
                    label: "Allow once".into(),
                    decision_kind: PermissionDecisionKind::AllowOnce,
                    is_destructive: false,
                },
                PermissionChoice {
                    choice_id: "deny".into(),
                    label: "Deny".into(),
                    decision_kind: PermissionDecisionKind::Deny,
                    is_destructive: false,
                },
            ],
            created_at_ms: 1000,
            expires_at_ms: None,
            read_only_fallback: false,
            native_detail_summary: None,
            has_interactive_terminal: false,
        },
        NativePermissionSnapshot {
            native_key: "acp:2".into(),
            runtime_instance_id: "rt-1".into(),
            conversation_ref: None,
            turn_ref: Some("turn-1".into()),
            action_kind: "write_file".into(),
            action_description: "Edit config".into(),
            parameters: Vec::new(),
            choices: vec![PermissionChoice {
                choice_id: "deny".into(),
                label: "Deny".into(),
                decision_kind: PermissionDecisionKind::Deny,
                is_destructive: false,
            }],
            created_at_ms: 1001,
            expires_at_ms: None,
            read_only_fallback: false,
            native_detail_summary: None,
            has_interactive_terminal: false,
        },
    ];

    let list = service
        .permissions_v1(
            &PermissionsRequestV1 {
                contract_version: 1,
                agent_id: "agent-a".into(),
                session_ref: CodingAgentSessionRef {
                    agent_id: "agent-a".into(),
                    session: "work".into(),
                    session_instance_id: Some("inst-1".into()),
                },
                provider_id: Some("agy".into()),
                runtime_generation: None,
                conversation_ref: None,
                include_resolved: false,
            },
            Some("inst-1"),
        )
        .await
        .unwrap();
    assert_eq!(list.items.len(), 2);
    assert!(list.items.iter().all(|p| !p.read_only_fallback));
    let perm1 = list
        .items
        .iter()
        .find(|p| p.action_kind == "execute")
        .unwrap()
        .clone();
    let perm2 = list
        .items
        .iter()
        .find(|p| p.action_kind == "write_file")
        .unwrap()
        .clone();

    // 3. Invalid choice -> refused with zero provider calls.
    let bad = service
        .permission_respond_v1(
            &auth,
            &PermissionRespondRequestV1 {
                contract_version: 1,
                agent_id: "agent-a".into(),
                envelope: make_envelope(
                    "bad-choice",
                    CodingAgentOperation::PermissionRespond,
                    "agy",
                    Some(perm1.runtime_generation),
                    None,
                    Some(perm1.revision),
                ),
                permission_ref: perm1.permission_ref.clone(),
                choice_id: "invented_always".into(),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        bad.error.as_ref().unwrap().code,
        CodingAgentErrorCode::InvalidInput
    );
    assert_eq!(stub.respond_calls.load(Ordering::SeqCst), 0);

    // 4. Winner responds once -> confirmed; replay returns same receipt with zero second write;
    //    conflicting payload on same request_id refuses; loser with different request_id conflicts.
    let win_req = PermissionRespondRequestV1 {
        contract_version: 1,
        agent_id: "agent-a".into(),
        envelope: make_envelope(
            "win-1",
            CodingAgentOperation::PermissionRespond,
            "agy",
            Some(perm1.runtime_generation),
            None,
            Some(perm1.revision),
        ),
        permission_ref: perm1.permission_ref.clone(),
        choice_id: "allow_once".into(),
    };
    let win = service
        .permission_respond_v1(&auth, &win_req)
        .await
        .unwrap();
    assert!(win.error.is_none());
    assert_eq!(stub.respond_calls.load(Ordering::SeqCst), 1);

    let replay = service
        .permission_respond_v1(&auth, &win_req)
        .await
        .unwrap();
    assert!(replay.receipt.replayed);
    assert!(replay.error.is_none());
    assert_eq!(stub.respond_calls.load(Ordering::SeqCst), 1);

    let mut conflict_fp = win_req.clone();
    conflict_fp.choice_id = "deny".into();
    let bad_fp = service
        .permission_respond_v1(&auth, &conflict_fp)
        .await
        .unwrap();
    assert_eq!(
        bad_fp.error.as_ref().unwrap().code,
        CodingAgentErrorCode::Conflict
    );
    assert_eq!(stub.respond_calls.load(Ordering::SeqCst), 1);

    // 5. Unknown/lost-ACK leaves permission Unknown and blocks retries until reconciled.
    *stub.pending.lock().unwrap() = vec![NativePermissionSnapshot {
        native_key: "acp:2".into(),
        runtime_instance_id: "rt-1".into(),
        conversation_ref: None,
        turn_ref: Some("turn-1".into()),
        action_kind: "write_file".into(),
        action_description: "Edit config".into(),
        parameters: Vec::new(),
        choices: vec![PermissionChoice {
            choice_id: "deny".into(),
            label: "Deny".into(),
            decision_kind: PermissionDecisionKind::Deny,
            is_destructive: false,
        }],
        created_at_ms: 1001,
        expires_at_ms: None,
        read_only_fallback: false,
        native_detail_summary: None,
        has_interactive_terminal: false,
    }];
    *stub.respond_mode.lock().unwrap() = NativePermissionResponseOutcome::Unknown {
        detail: "connection dropped after reply".into(),
    };
    let unk = service
        .permission_respond_v1(
            &auth,
            &PermissionRespondRequestV1 {
                contract_version: 1,
                agent_id: "agent-a".into(),
                envelope: make_envelope(
                    "unk-2",
                    CodingAgentOperation::PermissionRespond,
                    "agy",
                    Some(perm2.runtime_generation),
                    None,
                    Some(perm2.revision),
                ),
                permission_ref: perm2.permission_ref.clone(),
                choice_id: "deny".into(),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        unk.error.as_ref().unwrap().code,
        CodingAgentErrorCode::Indeterminate
    );
    assert_eq!(
        unk.permission.as_ref().unwrap().outcome,
        PermissionOutcome::Unknown
    );
    assert_eq!(unk.receipt.execution_outcome, ExecutionOutcome::Unknown);

    let retry_after_unk = service
        .permission_respond_v1(
            &auth,
            &PermissionRespondRequestV1 {
                contract_version: 1,
                agent_id: "agent-a".into(),
                envelope: make_envelope(
                    "unk-2-retry",
                    CodingAgentOperation::PermissionRespond,
                    "agy",
                    Some(perm2.runtime_generation),
                    None,
                    Some(perm2.revision + 1),
                ),
                permission_ref: perm2.permission_ref.clone(),
                choice_id: "deny".into(),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        retry_after_unk.error.as_ref().unwrap().code,
        CodingAgentErrorCode::Indeterminate
    );
    assert_eq!(stub.respond_calls.load(Ordering::SeqCst), 2);
}

#[test]
fn to_wire_message_record_expands_json_object_tool_parameters_with_redaction_and_bounds() {
    use crate::read_model::{
        build_bounded_payload, IdentityProvenance, MessageActor, MessageBlock, MessageRecord,
        MessageRole, PayloadFormat, ToolCorrelation, ToolOutcome,
    };
    use nession_protocol::contracts::coding_agent::{MessageBlockV3, SafeValueKind};

    let long_cmd = format!("echo {}", "a".repeat(700));
    let json_input = serde_json::json!({
        "CommandLine": long_cmd,
        "Path": "/repo/src/lib.rs",
        "WaitMsBeforeAsync": 5000,
        "BypassSandbox": false,
        "Tags": ["a", "b"],
        "Meta": { "nested": true },
        "api_token": "super-secret-value",
        "Note": "Bearer inline_secret_123456"
    })
    .to_string();

    let record = MessageRecord {
        message_id: "conv:step:4".into(),
        identity_provenance: IdentityProvenance::NativeUid,
        revision: 1,
        source_order: 4,
        source_offset: None,
        created_at: None,
        role: MessageRole::Assistant,
        actor: MessageActor::Agent,
        parent_ref: None,
        subagent_ref: None,
        is_sidechain: false,
        turn_ref: None,
        native_item_ref: Some("step:4".into()),
        blocks: vec![MessageBlock::ToolCall {
            block_id: "b0".into(),
            name: "run_command".into(),
            call_ref: Some("agy:step:4:tc:0".into()),
            summary: None,
            input: Some(build_bounded_payload(
                &json_input,
                PayloadFormat::Json,
                16 * 1024,
                false,
            )),
            correlation: ToolCorrelation::Paired,
            outcome: ToolOutcome::Unknown,
        }],
    };

    let wire = crate::unified::to_wire_message_record(&record);
    let MessageBlockV3::ToolCall { parameters, .. } = &wire.blocks[0] else {
        panic!("expected ToolCall");
    };

    let cmd = parameters.iter().find(|p| p.key == "CommandLine").unwrap();
    assert_eq!(cmd.value_kind, SafeValueKind::Command);
    assert!(cmd.truncated);
    assert!(cmd.value_preview.len() <= 512);

    let path = parameters.iter().find(|p| p.key == "Path").unwrap();
    assert_eq!(path.value_kind, SafeValueKind::Path);
    assert_eq!(path.value_preview, "/repo/src/lib.rs");

    let num = parameters
        .iter()
        .find(|p| p.key == "WaitMsBeforeAsync")
        .unwrap();
    assert_eq!(num.value_kind, SafeValueKind::Number);
    assert_eq!(num.value_preview, "5000");

    let flag = parameters
        .iter()
        .find(|p| p.key == "BypassSandbox")
        .unwrap();
    assert_eq!(flag.value_kind, SafeValueKind::Boolean);
    assert_eq!(flag.value_preview, "false");

    let list = parameters.iter().find(|p| p.key == "Tags").unwrap();
    assert_eq!(list.value_kind, SafeValueKind::List);

    let obj = parameters.iter().find(|p| p.key == "Meta").unwrap();
    assert_eq!(obj.value_kind, SafeValueKind::ObjectSummary);

    let tok = parameters.iter().find(|p| p.key == "api_token").unwrap();
    assert!(tok.redacted);
    assert_eq!(tok.value_kind, SafeValueKind::Redacted);
    assert_eq!(tok.value_preview, "[REDACTED]");

    let note = parameters.iter().find(|p| p.key == "Note").unwrap();
    assert!(note.redacted);
    assert_eq!(note.value_kind, SafeValueKind::Redacted);
    assert!(!note.value_preview.contains("inline_secret_123456"));

    // Fallback: plain non-JSON input stays single `key: "input"`.
    let plain_record = MessageRecord {
        blocks: vec![MessageBlock::ToolCall {
            block_id: "b0".into(),
            name: "custom".into(),
            call_ref: None,
            summary: None,
            input: Some(build_bounded_payload(
                "raw plain input",
                PayloadFormat::Text,
                16 * 1024,
                false,
            )),
            correlation: ToolCorrelation::Unknown,
            outcome: ToolOutcome::Unknown,
        }],
        ..record
    };
    let plain_wire = crate::unified::to_wire_message_record(&plain_record);
    assert_eq!(plain_wire.blocks.len(), 1);
    let MessageBlockV3::ToolCall { parameters, .. } = &plain_wire.blocks[0] else {
        panic!("expected ToolCall");
    };
    assert_eq!(parameters.len(), 1);
    assert_eq!(parameters[0].key, "input");
    assert_eq!(parameters[0].value_kind, SafeValueKind::String);
}

#[tokio::test]
async fn legacy_claude_code_resolves_to_canonical_claude_in_service() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(ReceiptStore::open_file(dir.path().join("r.json")).unwrap());
    let provider = StubProvider::new(
        "claude",
        "Claude Code",
        present_obs(
            "claude",
            RuntimeActivity::Idle,
            RuntimeControlMode::NativeManaged,
            None,
            None,
        ),
    );
    let svc = CodingAgentService::with_receipt_store(
        "agent-a",
        vec![provider as Arc<dyn Provider>],
        Arc::new(FixedScopeResolver),
        store,
    )
    .unwrap();
    let session = SessionRef {
        agent_id: "agent-a".into(),
        session: "work".into(),
    };
    let scope = svc
        .resolve_history_scope("agent-a", "claude-code", HistorySelector::Default)
        .await
        .expect("legacy claude-code scope must resolve to canonical claude");
    assert_eq!(scope.provider_id, "claude");

    let status = svc
        .status(&session, Some("claude-code"))
        .await
        .expect("legacy claude-code status must resolve to canonical claude");
    assert_eq!(status.len(), 1);
    assert_eq!(status[0].0, "claude");

    let env_json = serde_json::json!({
        "request_id": "req-legacy-svc",
        "operation": "enter_new",
        "session_ref": {
            "agent_id": "agent-a",
            "session": "work",
            "session_instance_id": "inst-1"
        },
        "expected_session_instance_id": "inst-1",
        "provider_id": "claude-code"
    });
    let env: CommandEnvelope = serde_json::from_value(env_json).unwrap();
    assert_eq!(
        env.provider_id,
        nession_protocol::contracts::coding_agent::CodingAgentProviderId::Claude
    );
}
