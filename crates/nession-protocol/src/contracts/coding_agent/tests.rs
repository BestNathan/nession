//! Contract, compatibility, and multi-provider conformance tests for the
//! Unified Coding Agent Protocol (#5710 SC-01..SC-05).

use serde_json::Value;

use super::*;
use crate::contracts::fixtures::fixture;
use crate::kernel::{
    resolve, select_version, ContractDescriptor, ContractVersion, ProtocolDescriptor, ProtocolId,
    ProtocolManifest,
};

fn conv_ref(agent: &str, provider: &str, scope: &str, conv: &str) -> CodingAgentConversationRef {
    CodingAgentConversationRef {
        scope: CodingAgentHistoryScope {
            agent_id: agent.to_string(),
            provider_id: provider.to_string(),
            storage_scope_id: scope.to_string(),
        },
        provider_conversation_id: conv.to_string(),
    }
}

fn session_ref(agent: &str, session: &str, inst: &str) -> CodingAgentSessionRef {
    CodingAgentSessionRef {
        agent_id: agent.to_string(),
        session: session.to_string(),
        session_instance_id: Some(inst.to_string()),
    }
}

fn runtime_ref(
    agent: &str,
    session: &str,
    inst: &str,
    rt_id: &str,
    generation: u64,
    provider: &str,
) -> CodingAgentRuntimeRef {
    CodingAgentRuntimeRef {
        session_ref: session_ref(agent, session, inst),
        session_instance_id: inst.to_string(),
        runtime_instance_id: rt_id.to_string(),
        runtime_generation: generation,
        provider_id: provider.to_string(),
    }
}

fn base_coverage(source_completeness: SourceCompleteness) -> ConversationCoverage {
    ConversationCoverage {
        source_completeness,
        limits: ProjectionLimits {
            max_items: MAX_PAGE_ITEMS,
            max_bytes: MAX_PAGE_BYTES,
            filtered_count: 0,
            truncated_blocks: 0,
            unreadable_records: 0,
            omitted_hidden_reasoning: false,
        },
    }
}

fn text_record(id: &str, order: u64, rev: u64, text: &str) -> MessageRecordV3 {
    MessageRecordV3 {
        message_id: id.to_string(),
        id_provenance: IdProvenance::NativeStableUid,
        revision: rev,
        source_order: order,
        created_at_ms: Some(1_766_677_000_000 + order as i64),
        role: MessageRole::Assistant,
        actor: MessageActor::Agent,
        parent_message_id: None,
        subagent_ref: None,
        turn_ref: Some(CodingAgentTurnRef {
            turn_id: format!("turn-{order}"),
            provenance: TurnRefProvenance::Native,
        }),
        native_item_ref: None,
        blocks: vec![MessageBlockV3::Text {
            block_id: format!("blk-{id}"),
            format: TextFormat::Markdown,
            text: text.to_string(),
            bounds: PayloadBounds {
                original_bytes: Some(text.len() as u64),
                retained_bytes: text.len() as u64,
                truncated: false,
                redacted: false,
                availability: PayloadAvailability::Full,
            },
        }],
        retracted: false,
    }
}

fn base_snapshot(provider: &str, epoch: &str, watermark_seq: u64) -> ConversationSnapshotV3 {
    let conv = conv_ref(
        "agent-1",
        provider,
        "default",
        &format!("{provider}-conv-1"),
    );
    ConversationSnapshotV3 {
        conversation: ConversationSummaryV3 {
            conversation_ref: conv,
            title: Some(format!("{provider} fixture")),
            cwd: Some("/workspace".to_string()),
            created_at_ms: Some(1_766_677_000_000),
            last_activity_at_ms: Some(1_766_677_001_000),
            last_message_preview: Some("hello".to_string()),
            coverage: base_coverage(SourceCompleteness::Partial),
            observed_binding: None,
            source_generation: "gen-1".to_string(),
        },
        epoch: epoch.to_string(),
        source_generation: "gen-1".to_string(),
        watermark_seq,
        revision: 1,
        coverage: base_coverage(SourceCompleteness::Partial),
        records: vec![text_record("msg-1", 1, 1, "hello")],
        older_cursor: None,
        newer_cursor: None,
        retained_boundary: RetainedBoundary {
            earliest_source_order: Some(1),
            latest_source_order: Some(1),
            has_older: false,
            has_newer: false,
            retention_capped: false,
        },
        reset_reason: None,
    }
}

fn assert_snake_case_keys(value: &Value, path: &str) {
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                assert!(
                    !k.is_empty()
                        && k.bytes()
                            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'),
                    "non-snake_case key `{k}` at {path}"
                );
                assert_snake_case_keys(v, &format!("{path}.{k}"));
            }
        }
        Value::Array(items) => {
            for (idx, item) in items.iter().enumerate() {
                assert_snake_case_keys(item, &format!("{path}[{idx}]"));
            }
        }
        _ => {}
    }
}

// ── SC-01: Units, versioning, compatibility & fixtures ──────────────────

#[test]
fn sc01_descriptors_validate_and_compose_alongside_legacy_versions() {
    let mut combined = vec![
        ProtocolDescriptor::new(
            WIRE_PROVIDERS,
            "nession-coding-agent",
            vec![
                ContractDescriptor::new(ContractVersion::V1, &[WIRE_PROVIDERS]),
                ContractDescriptor::new(ContractVersion::new(2).unwrap(), &[WIRE_PROVIDERS]),
            ],
        )
        .unwrap(),
        ProtocolDescriptor::new(
            WIRE_STATUS,
            "nession-coding-agent",
            vec![ContractDescriptor::new(ContractVersion::V1, &[WIRE_STATUS])],
        )
        .unwrap(),
        ProtocolDescriptor::new(
            WIRE_MESSAGES,
            "nession-coding-agent",
            vec![
                ContractDescriptor::new(ContractVersion::V1, &[WIRE_MESSAGES]),
                ContractDescriptor::new(ContractVersion::new(2).unwrap(), &[WIRE_MESSAGES]),
            ],
        )
        .unwrap(),
    ];
    combined.extend(descriptors().expect("unified descriptors validate"));

    let mut manifest = ProtocolManifest::from_descriptors("agent-a", &combined);

    let status_id = ProtocolId::new(WIRE_STATUS).unwrap();
    let v1 = ContractVersion::V1;
    let v2 = ContractVersion::new(2).unwrap();
    let v3 = ContractVersion::new(3).unwrap();

    // Legacy consumer speaking only v1 still resolves to v1.
    assert_eq!(resolve(&status_id, &[v1], &manifest).unwrap(), v1);
    // New consumer speaking [v1, v2] resolves to highest common v2.
    assert_eq!(resolve(&status_id, &[v1, v2], &manifest).unwrap(), v2);
    // Providers unit carries [1, 2, 3].
    let providers_id = ProtocolId::new(WIRE_PROVIDERS).unwrap();
    assert_eq!(
        select_version(&[v1, v2], &manifest.protocols[&providers_id].versions),
        Some(v2)
    );
    assert_eq!(
        resolve(&providers_id, &[v1, v2, v3], &manifest).unwrap(),
        v3
    );

    // Changing software_version never alters protocol resolution.
    manifest.software_version = Some("9.9.9-unrelated".to_string());
    assert_eq!(
        resolve(&providers_id, &[v1, v2, v3], &manifest).unwrap(),
        v3
    );
    assert_eq!(resolve(&status_id, &[v1, v2], &manifest).unwrap(), v2);
}

#[test]
fn sc01_all_six_byte_pinned_fixtures_decode_and_use_snake_case() {
    let status: StatusResponseV2 = fixture("status-v2-response.json").decode();
    assert_eq!(status.contract_version, 2);
    assert_eq!(status.entries.len(), 1);
    assert_eq!(status.entries[0].state, RuntimeLifecycleState::WaitingInput);
    assert_snake_case_keys(&serde_json::to_value(&status).unwrap(), "status");

    let messages: MessagesResponseV3 = fixture("messages-v3-snapshot.json").decode();
    assert_eq!(messages.contract_version, 3);
    assert_eq!(messages.snapshot.records.len(), 1);
    assert_eq!(messages.snapshot.records[0].blocks.len(), 3);
    assert_snake_case_keys(&serde_json::to_value(&messages).unwrap(), "messages");

    let submit: SubmitRequestV2 = fixture("submit-v2-command.json").decode();
    assert_eq!(submit.contract_version, 2);
    assert_eq!(submit.blocks.len(), 1);
    assert_snake_case_keys(&serde_json::to_value(&submit).unwrap(), "submit");

    let receipt: ReceiptLookupResponseV1 = fixture("receipt-v1-lookup.json").decode();
    assert!(receipt.found);
    assert_eq!(
        receipt.receipt.as_ref().unwrap().execution_outcome,
        ExecutionOutcome::Unknown
    );
    assert_snake_case_keys(&serde_json::to_value(&receipt).unwrap(), "receipt");

    let perm: PermissionRespondRequestV1 = fixture("permission-respond-v1.json").decode();
    assert_eq!(perm.choice_id, "allow_once");
    assert_snake_case_keys(&serde_json::to_value(&perm).unwrap(), "perm");

    let changes: ChangesResponseV1 = fixture("changes-v1-stream.json").decode();
    assert_eq!(changes.events.len(), 1);
    assert_snake_case_keys(&serde_json::to_value(&changes).unwrap(), "changes");
}

#[test]
fn sc01_option_fields_omit_on_serialize_and_default_on_absent() {
    let req = ProvidersRequestV3 {
        contract_version: 3,
        agent_id: "agent-1".to_string(),
    };
    let json = serde_json::to_value(&req).unwrap();
    assert_eq!(json["contract_version"], 3);

    let info = ProviderInfoV3 {
        provider_id: "claude".to_string(),
        display_name: "Claude Code".to_string(),
        description: None,
    };
    let info_json = serde_json::to_value(&info).unwrap();
    assert!(
        info_json.get("description").is_none(),
        "None Option must be omitted on wire"
    );
    let decoded: ProviderInfoV3 =
        serde_json::from_str(r#"{"provider_id":"codex","display_name":"Codex"}"#).unwrap();
    assert_eq!(decoded.description, None);
}

// ── SC-02: Binding, auth, unsupported actions, no PTY fallback ──────────

#[test]
fn sc02_binding_auth_and_unsupported_action_gates_across_providers() {
    for provider in ["claude", "codex", "agy"] {
        let conv = conv_ref("agent-1", provider, "default", &format!("{provider}-c1"));
        let sref = session_ref("agent-1", &format!("{provider}-s"), "inst-1");
        let rt = runtime_ref(
            "agent-1",
            &format!("{provider}-s"),
            "inst-1",
            "rt-1",
            3,
            provider,
        );
        let binding = BindingState::Verified {
            conversation_ref: conv.clone(),
            confidence: BindingConfidence::Authoritative,
            source: BindingSource::ManagedHandshake,
        };
        let target = RuntimeTargetContext {
            agent_id: "agent-1",
            session_ref: &sref,
            session_instance_id: "inst-1",
            runtime_ref: Some(&rt),
            binding: &binding,
            control_mode: ControlMode::NativeManaged,
            revision: 7,
            active_turn_ref: Some("turn-1"),
            authorized: true,
        };
        let env = CommandEnvelope {
            request_id: format!("req-{provider}-1"),
            operation: CodingAgentOperation::SubmitText,
            session_ref: sref.clone(),
            expected_session_instance_id: "inst-1".to_string(),
            provider_id: CodingAgentProviderId::parse_canonical(provider).unwrap(),
            expected_runtime_generation: Some(3),
            expected_conversation_ref: Some(conv.clone()),
            expected_turn_ref: Some("turn-1".to_string()),
            expected_permission_ref: None,
            expected_revision: Some(7),
        };
        let cap_ok = OperationCapability::derive(
            CodingAgentOperation::SubmitText,
            RuntimeReadiness::Ready,
            AuthorizationState::Authorized,
            ProviderAffordance::ObservedSupported,
            3,
            1_766_677_745_000,
            None,
        );
        assert_eq!(cap_ok.availability, CapabilityAvailability::Available);
        assert!(validate_command_envelope(&env, &target, &cap_ok).is_ok());

        // Stale session incarnation rejected fail-closed.
        let mut stale_env = env.clone();
        stale_env.expected_session_instance_id = "inst-old".to_string();
        assert_eq!(
            validate_command_envelope(&stale_env, &target, &cap_ok)
                .unwrap_err()
                .code,
            CodingAgentErrorCode::StaleBinding
        );

        // Stale runtime generation rejected fail-closed.
        let mut stale_gen = env.clone();
        stale_gen.expected_runtime_generation = Some(2);
        assert_eq!(
            validate_command_envelope(&stale_gen, &target, &cap_ok)
                .unwrap_err()
                .code,
            CodingAgentErrorCode::StaleBinding
        );

        // Stale revision rejected with Conflict and expected/actual revisions.
        let mut stale_rev = env.clone();
        stale_rev.expected_revision = Some(6);
        let rev_err = validate_command_envelope(&stale_rev, &target, &cap_ok).unwrap_err();
        assert_eq!(rev_err.code, CodingAgentErrorCode::Conflict);
        assert_eq!(rev_err.expected_revision, Some(6));
        assert_eq!(rev_err.actual_revision, Some(7));

        // Unauthorized actor rejected even when capability appears available.
        let mut unauth = target.clone();
        unauth.authorized = false;
        assert_eq!(
            validate_command_envelope(&env, &unauth, &cap_ok)
                .unwrap_err()
                .code,
            CodingAgentErrorCode::Forbidden
        );

        // Unknown provider affordance never advertised as Available and fails closed.
        let cap_unknown = OperationCapability::derive(
            CodingAgentOperation::SubmitFile,
            RuntimeReadiness::Ready,
            AuthorizationState::Authorized,
            ProviderAffordance::Unknown,
            3,
            1_766_677_745_000,
            None,
        );
        assert_eq!(cap_unknown.availability, CapabilityAvailability::Unknown);
        assert_eq!(
            validate_command_envelope(&env, &target, &cap_unknown)
                .unwrap_err()
                .code,
            CodingAgentErrorCode::Unsupported
        );

        // Unsupported single action does not block supported actions on same provider.
        let cap_unsup_img = OperationCapability::derive(
            CodingAgentOperation::SubmitImage,
            RuntimeReadiness::Ready,
            AuthorizationState::Authorized,
            ProviderAffordance::ObservedUnsupported,
            3,
            1_766_677_745_000,
            Some("image attachments unsupported in this runtime mode".to_string()),
        );
        assert_eq!(cap_unsup_img.availability, CapabilityAvailability::Blocked);
        let mut img_env = env.clone();
        img_env.operation = CodingAgentOperation::SubmitImage;
        assert_eq!(
            validate_command_envelope(&img_env, &target, &cap_unsup_img)
                .unwrap_err()
                .code,
            CodingAgentErrorCode::Unsupported
        );
        assert!(validate_command_envelope(&env, &target, &cap_ok).is_ok());

        // Manual observe-only runtime refuses native write (no silent PTY fallback).
        let mut manual = target.clone();
        manual.control_mode = ControlMode::ManualObserveOnly;
        assert_eq!(
            validate_command_envelope(&env, &manual, &cap_ok)
                .unwrap_err()
                .code,
            CodingAgentErrorCode::Unsupported
        );

        // Exit must preserve the owning Session.
        let bad_exit = ExitRequestV2 {
            contract_version: 2,
            agent_id: "agent-1".to_string(),
            envelope: env,
            preserve_session: false,
        };
        assert_eq!(
            validate_exit_request(&bad_exit).unwrap_err().code,
            CodingAgentErrorCode::InvalidInput
        );
    }
}

// ── SC-03: Idempotency replay, conflict, lost ACK & indeterminate barrier ──

#[test]
fn sc03_duplicate_submit_conflict_lost_ack_and_reconcile_barrier() {
    let mut ledger = ReceiptLedgerContract::new();
    let sref = session_ref("agent-1", "work", "inst-1");
    let env = CommandEnvelope {
        request_id: "req-1".to_string(),
        operation: CodingAgentOperation::SubmitText,
        session_ref: sref.clone(),
        expected_session_instance_id: "inst-1".to_string(),
        provider_id: CodingAgentProviderId::Claude,
        expected_runtime_generation: Some(1),
        expected_conversation_ref: Some(conv_ref("agent-1", "claude", "default", "c-1")),
        expected_turn_ref: None,
        expected_permission_ref: None,
        expected_revision: Some(1),
    };

    // First admission proceeds.
    let first = ledger
        .admit_or_replay("operator-a", &env, "fp-same", 100)
        .unwrap();
    assert!(matches!(first, ReceiptAdmission::ExecuteNew { .. }));

    // Same request_id + same payload replays without executing twice.
    let replay = ledger
        .admit_or_replay("operator-a", &env, "fp-same", 101)
        .unwrap();
    match replay {
        ReceiptAdmission::Replay { receipt } => assert!(receipt.replayed),
        ReceiptAdmission::ExecuteNew { .. } => panic!("duplicate submit must replay"),
    }

    // Same request_id + different payload fails with Conflict.
    let mismatch = ledger
        .admit_or_replay("operator-a", &env, "fp-different", 102)
        .unwrap_err();
    assert_eq!(mismatch.code, CodingAgentErrorCode::Conflict);

    // Lost ACK marks outcome indeterminate and blocks new submissions.
    ledger
        .record_outcome(
            "operator-a",
            &env,
            NativeSubmitStatus::Unknown,
            ExecutionOutcome::Unknown,
            Some(CodingAgentError::new(
                CodingAgentErrorCode::Indeterminate,
                "lost ACK",
                false,
            )),
            105,
        )
        .unwrap();

    let lookup = ledger.lookup(
        "operator-a",
        &sref,
        "req-1",
        Some(CodingAgentOperation::SubmitText),
        Some("fp-same"),
    );
    assert!(lookup.found);
    assert_eq!(lookup.fingerprint_matched, Some(true));
    assert_eq!(
        lookup.receipt.unwrap().execution_outcome,
        ExecutionOutcome::Unknown
    );

    let mut env2 = env.clone();
    env2.request_id = "req-2".to_string();
    let blocked = ledger
        .admit_or_replay("operator-a", &env2, "fp-next", 110)
        .unwrap_err();
    assert_eq!(blocked.code, CodingAgentErrorCode::Indeterminate);
    assert_eq!(blocked.receipt_id.as_deref(), Some("req-1"));

    // After explicit reconciliation, subsequent submissions proceed.
    ledger
        .record_outcome(
            "operator-a",
            &env,
            NativeSubmitStatus::Accepted,
            ExecutionOutcome::Succeeded,
            None,
            120,
        )
        .unwrap();
    assert!(matches!(
        ledger
            .admit_or_replay("operator-a", &env2, "fp-next", 121)
            .unwrap(),
        ReceiptAdmission::ExecuteNew { .. }
    ));
}

// ── SC-04: Snapshot + delta replay, duplicate, gap, epoch & reset ───────

#[test]
fn sc04_stream_reducer_handles_duplicate_gap_epoch_delta_and_reset() {
    for provider in ["claude", "codex", "agy"] {
        let mut reducer =
            ConversationStreamReducer::from_snapshot(base_snapshot(provider, "epoch-1", 1));

        // Duplicate seq ignored.
        assert_eq!(
            reducer.apply_event(CodingAgentEvent {
                epoch: "epoch-1".to_string(),
                seq: 1,
                occurred_at_ms: 10,
                correlation_session_event_id: None,
                payload: CodingAgentEventPayload::RecordUpsert {
                    record: text_record("msg-1", 1, 1, "hello"),
                },
            }),
            EventApplyOutcome::IgnoredDuplicate
        );

        // Stale epoch ignored.
        assert_eq!(
            reducer.apply_event(CodingAgentEvent {
                epoch: "epoch-old".to_string(),
                seq: 2,
                occurred_at_ms: 11,
                correlation_session_event_id: None,
                payload: CodingAgentEventPayload::RecordUpsert {
                    record: text_record("msg-2", 2, 1, "stale"),
                },
            }),
            EventApplyOutcome::IgnoredStaleEpoch
        );

        // Gap detected without silently advancing watermark.
        assert_eq!(
            reducer.apply_event(CodingAgentEvent {
                epoch: "epoch-1".to_string(),
                seq: 4,
                occurred_at_ms: 12,
                correlation_session_event_id: None,
                payload: CodingAgentEventPayload::RecordUpsert {
                    record: text_record("msg-4", 4, 1, "gap"),
                },
            }),
            EventApplyOutcome::GapDetected {
                expected_seq: 2,
                received_seq: 4,
            }
        );
        assert_eq!(reducer.watermark_seq, 1);

        // Exact offset delta applies cleanly.
        assert_eq!(
            reducer.apply_event(CodingAgentEvent {
                epoch: "epoch-1".to_string(),
                seq: 2,
                occurred_at_ms: 13,
                correlation_session_event_id: None,
                payload: CodingAgentEventPayload::ContentDelta {
                    message_id: "msg-1".to_string(),
                    block_id: "blk-msg-1".to_string(),
                    base_revision: 1,
                    new_revision: 2,
                    byte_offset: 5,
                    text_delta: " world".to_string(),
                },
            }),
            EventApplyOutcome::Applied
        );
        match &reducer.records["msg-1"].blocks[0] {
            MessageBlockV3::Text { text, .. } => assert_eq!(text, "hello world"),
            other => panic!("expected text block, got {other:?}"),
        }

        // Bad byte offset fails closed without mutating text.
        assert_eq!(
            reducer.apply_event(CodingAgentEvent {
                epoch: "epoch-1".to_string(),
                seq: 3,
                occurred_at_ms: 14,
                correlation_session_event_id: None,
                payload: CodingAgentEventPayload::ContentDelta {
                    message_id: "msg-1".to_string(),
                    block_id: "blk-msg-1".to_string(),
                    base_revision: 2,
                    new_revision: 3,
                    byte_offset: 99,
                    text_delta: "bad".to_string(),
                },
            }),
            EventApplyOutcome::DeltaMismatch {
                message_id: "msg-1".to_string(),
                block_id: "blk-msg-1".to_string(),
            }
        );

        // Cursor expiry / compaction reset requires fresh snapshot and converges.
        assert_eq!(
            reducer.apply_event(CodingAgentEvent {
                epoch: "epoch-1".to_string(),
                seq: 3,
                occurred_at_ms: 15,
                correlation_session_event_id: Some("evt-reset".to_string()),
                payload: CodingAgentEventPayload::StreamReset {
                    new_epoch: "epoch-2".to_string(),
                    new_watermark_seq: 0,
                    reason: ResetReason::CursorExpired,
                    requires_fresh_snapshot: true,
                },
            }),
            EventApplyOutcome::ResetRequired {
                reason: ResetReason::CursorExpired,
            }
        );
        assert!(reducer.records.is_empty());

        let fresh = ConversationStreamReducer::from_snapshot(base_snapshot(provider, "epoch-2", 5));
        assert_eq!(fresh.epoch, "epoch-2");
        assert_eq!(fresh.watermark_seq, 5);
        assert_eq!(fresh.records.len(), 1);
    }
}

// ── SC-05: Concurrent atomic permission arbitration ─────────────────────

#[test]
fn sc05_permission_arbiter_single_winner_replay_and_rejections() {
    let mut arbiter = PermissionArbiter::new();
    let sref = session_ref("agent-1", "claude-refactor", "inst-1");
    let conv = conv_ref("agent-1", "claude", "default", "claude-7f2");
    arbiter.insert(PermissionRequest {
        permission_ref: "perm-1".to_string(),
        session_ref: sref.clone(),
        session_instance_id: "inst-1".to_string(),
        runtime_generation: 4,
        conversation_ref: Some(conv.clone()),
        turn_ref: Some(CodingAgentTurnRef {
            turn_id: "turn-1".to_string(),
            provenance: TurnRefProvenance::Native,
        }),
        provider_id: "claude".to_string(),
        action_kind: "shell".to_string(),
        action_description: "Run cargo test".to_string(),
        parameters: vec![SafeParameterEntry {
            key: "cmd".to_string(),
            value_preview: "cargo test".to_string(),
            value_kind: SafeValueKind::Command,
            truncated: false,
            redacted: false,
        }],
        choices: vec![
            PermissionChoice {
                choice_id: "allow_once".to_string(),
                label: "Allow once".to_string(),
                decision_kind: PermissionDecisionKind::AllowOnce,
                is_destructive: false,
            },
            PermissionChoice {
                choice_id: "deny".to_string(),
                label: "Deny".to_string(),
                decision_kind: PermissionDecisionKind::Deny,
                is_destructive: false,
            },
        ],
        revision: 1,
        created_at_ms: 1000,
        expires_at_ms: Some(2000),
        outcome: PermissionOutcome::Pending,
        resolved_choice_id: None,
        winner_request_id: None,
        read_only_fallback: false,
        native_detail_summary: None,
    });

    let make_req = |req_id: &str, choice: &str, rev: u64, gen: u64| PermissionRespondRequestV1 {
        contract_version: 1,
        agent_id: "agent-1".to_string(),
        envelope: CommandEnvelope {
            request_id: req_id.to_string(),
            operation: CodingAgentOperation::PermissionRespond,
            session_ref: sref.clone(),
            expected_session_instance_id: "inst-1".to_string(),
            provider_id: CodingAgentProviderId::Claude,
            expected_runtime_generation: Some(gen),
            expected_conversation_ref: Some(conv.clone()),
            expected_turn_ref: None,
            expected_permission_ref: Some("perm-1".to_string()),
            expected_revision: Some(rev),
        },
        permission_ref: "perm-1".to_string(),
        choice_id: choice.to_string(),
    };

    // Unauthorized actor rejected.
    let unauth = arbiter.respond("rogue", false, &make_req("r0", "allow_once", 1, 4), 1100);
    assert_eq!(unauth.error.unwrap().code, CodingAgentErrorCode::Forbidden);

    // Unknown choice rejected.
    let bad_choice = arbiter.respond(
        "user-a",
        true,
        &make_req("r-bad", "approve_all", 1, 4),
        1100,
    );
    assert_eq!(
        bad_choice.error.unwrap().code,
        CodingAgentErrorCode::InvalidInput
    );

    // Stale generation rejected.
    let stale_gen = arbiter.respond(
        "user-a",
        true,
        &make_req("r-stale", "allow_once", 1, 3),
        1100,
    );
    assert_eq!(
        stale_gen.error.unwrap().code,
        CodingAgentErrorCode::StaleBinding
    );

    // First valid decision wins atomically.
    let win = arbiter.respond("user-a", true, &make_req("r-win", "allow_once", 1, 4), 1200);
    assert!(win.error.is_none());
    assert!(!win.already_resolved);
    assert_eq!(
        win.permission
            .as_ref()
            .unwrap()
            .winner_request_id
            .as_deref(),
        Some("r-win")
    );

    // Winner replay returns idempotent readback.
    let replay = arbiter.respond("user-a", true, &make_req("r-win", "allow_once", 1, 4), 1205);
    assert!(replay.error.is_none());
    assert!(replay.already_resolved);
    assert!(replay.receipt.replayed);

    // Competing consumer loses with Conflict and sees the winning decision.
    let lose = arbiter.respond("user-b", true, &make_req("r-lose", "deny", 1, 4), 1210);
    assert!(lose.already_resolved);
    assert_eq!(lose.error.unwrap().code, CodingAgentErrorCode::Conflict);
    assert_eq!(
        lose.permission
            .as_ref()
            .unwrap()
            .resolved_choice_id
            .as_deref(),
        Some("allow_once")
    );

    // Expired permission is rejected fail-closed.
    let mut expired = arbiter.get("perm-1").unwrap().clone();
    expired.permission_ref = "perm-exp".to_string();
    expired.outcome = PermissionOutcome::Pending;
    expired.resolved_choice_id = None;
    expired.winner_request_id = None;
    expired.expires_at_ms = Some(1500);
    arbiter.insert(expired);
    let mut exp_req = make_req("r-exp", "allow_once", 2, 4);
    exp_req.permission_ref = "perm-exp".to_string();
    assert_eq!(
        arbiter
            .respond("user-a", true, &exp_req, 1600)
            .error
            .unwrap()
            .code,
        CodingAgentErrorCode::Expired
    );

    // Read-only fallback permission refuses remote decision.
    let mut ro = arbiter.get("perm-1").unwrap().clone();
    ro.permission_ref = "perm-ro".to_string();
    ro.outcome = PermissionOutcome::Pending;
    ro.resolved_choice_id = None;
    ro.winner_request_id = None;
    ro.expires_at_ms = None;
    ro.read_only_fallback = true;
    arbiter.insert(ro);
    let mut ro_req = make_req("r-ro", "allow_once", 2, 4);
    ro_req.permission_ref = "perm-ro".to_string();
    assert_eq!(
        arbiter
            .respond("user-a", true, &ro_req, 1600)
            .error
            .unwrap()
            .code,
        CodingAgentErrorCode::Unsupported
    );
}

#[test]
fn canonical_provider_id_and_legacy_claude_code_alias_boundary() {
    // Canonical serde round-trip.
    for (id, wire) in [
        (CodingAgentProviderId::Claude, "\"claude\""),
        (CodingAgentProviderId::Codex, "\"codex\""),
        (CodingAgentProviderId::Agy, "\"agy\""),
    ] {
        assert_eq!(serde_json::to_string(&id).unwrap(), wire);
        assert_eq!(
            serde_json::from_str::<CodingAgentProviderId>(wire).unwrap(),
            id
        );
    }

    // Legacy "claude-code" deserializes to Claude and re-serializes canonically as "claude".
    let legacy: CodingAgentProviderId = serde_json::from_str("\"claude-code\"").unwrap();
    assert_eq!(legacy, CodingAgentProviderId::Claude);
    assert_eq!(serde_json::to_string(&legacy).unwrap(), "\"claude\"");

    // CommandEnvelope accepts legacy "claude-code" and emits canonical "claude".
    let env_json = serde_json::json!({
        "request_id": "req-legacy",
        "operation": "enter_new",
        "session_ref": { "agent_id": "agent-1", "session": "work" },
        "expected_session_instance_id": "inst-1",
        "provider_id": "claude-code"
    });
    let env: CommandEnvelope = serde_json::from_value(env_json).unwrap();
    assert_eq!(env.provider_id, CodingAgentProviderId::Claude);
    let reencoded = serde_json::to_value(&env).unwrap();
    assert_eq!(reencoded["provider_id"], "claude");

    // Strict vs legacy-compat vs process-alias parsers.
    assert_eq!(CodingAgentProviderId::parse_canonical("claude-code"), None);
    assert_eq!(
        CodingAgentProviderId::parse_canonical("claude"),
        Some(CodingAgentProviderId::Claude)
    );
    assert_eq!(
        CodingAgentProviderId::parse_legacy_compat(" claude-code "),
        Some(CodingAgentProviderId::Claude)
    );
    assert_eq!(
        CodingAgentProviderId::parse_process_or_alias("claude.exe"),
        Some(CodingAgentProviderId::Claude)
    );
    assert_eq!(
        CodingAgentProviderId::parse_process_or_alias("antigravity"),
        Some(CodingAgentProviderId::Agy)
    );
    assert_eq!(
        CodingAgentProviderId::parse_process_or_alias("agy-cli"),
        Some(CodingAgentProviderId::Agy)
    );
    assert_eq!(
        CodingAgentProviderId::normalize_or_passthrough("claude-code"),
        "claude"
    );
    assert_eq!(
        CodingAgentProviderId::normalize_or_passthrough("osc7501"),
        "osc7501"
    );
    assert_eq!(
        CodingAgentProviderId::normalize_or_passthrough("shell"),
        "shell"
    );
}
