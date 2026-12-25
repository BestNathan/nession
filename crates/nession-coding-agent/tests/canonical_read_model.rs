//! Conformance tests for the canonical Coding Agent conversation read model
//! (#5709): pagination, append-vs-rewrite invalidation, long-history
//! boundaries, incremental deltas, redaction, optional #5707 binding boundary,
//! JSON Schema contract, and backward compatibility with v1/v2 consumers.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::{TimeZone, Utc};
use nession_coding_agent::read_model::{
    build_bounded_payload, correlate_tool_blocks, redact_secrets, scoped_block_id,
    scoped_message_id_native, stable_source_generation, truncate_utf8_bytes, ConversationSource,
    ConversationSummary as CanonicalSummary, Coverage, IdentityProvenance, MessageActor,
    MessageBlock as CanonicalBlock, MessageRecord as CanonicalRecord, MessageRole, ObservedBinding,
    PayloadAvailability, PayloadFormat, SessionIncarnationRef, TextFormat, ToolCorrelation,
    ToolOutcome, TurnRef, TurnRefProvenance,
};
use nession_coding_agent::read_pagination::{
    apply_delta, build_watermark, diff_snapshots, empty_live_canonical_snapshot, merge_older_page,
    page_messages, CanonicalHistoryQuery, CanonicalMessageQuery, CanonicalMessageSnapshot,
    CanonicalPageOutcome, DeltaOp, PageDirection, RetentionBoundary, SnapshotResetReason,
    MAX_CURSOR_BYTES, MAX_PAGE_ITEMS,
};
use nession_coding_agent::{
    Activity, CancelOutcome, CancelTarget, CodingAgentService, Completeness, ConversationRef,
    ConversationSummary, Discovery, EnterOutcome, EnterTarget, ExitOutcome, GuardedRuntime,
    HistoryQuery, HistoryScope, HistoryScopeResolver, HistorySelector, HistorySnapshot,
    MessageBlock, MessageKind, MessageQuery, MessageRecord, MessageSnapshot, Provider,
    ProviderDescriptor, Refusal, RuntimeRef, SessionRef, SubmitOutcome,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn test_scope() -> HistoryScope {
    HistoryScope {
        agent_id: "agent-1".into(),
        provider_id: "fixture".into(),
        storage_scope_id: "scope-1".into(),
    }
}

fn test_conv() -> ConversationRef {
    ConversationRef {
        scope: test_scope(),
        provider_conversation_id: "conv-1".into(),
    }
}

fn make_record(
    conv_id: &str,
    idx: u64,
    text: &str,
    role: MessageRole,
    actor: MessageActor,
) -> CanonicalRecord {
    let msg_id = scoped_message_id_native(conv_id, &format!("msg-{idx}"));
    let block_id = scoped_block_id(&msg_id, 0);
    let payload = build_bounded_payload(text, PayloadFormat::Text, 1024, false);
    CanonicalRecord {
        message_id: msg_id,
        identity_provenance: IdentityProvenance::NativeUid,
        revision: 1,
        source_order: idx,
        source_offset: Some(idx * 100),
        created_at: Utc.timestamp_opt(1_700_000_000 + idx as i64, 0).single(),
        role,
        actor,
        parent_ref: None,
        subagent_ref: None,
        is_sidechain: false,
        turn_ref: Some(TurnRef {
            turn_id: format!("turn-{}", idx / 2),
            provenance: TurnRefProvenance::Native,
        }),
        native_item_ref: Some(format!("msg-{idx}")),
        blocks: vec![CanonicalBlock::Text {
            block_id,
            text: payload.content,
            format: TextFormat::Markdown,
            payload: payload.metadata,
        }],
    }
}

fn make_snapshot(
    generation: &str,
    items: Vec<CanonicalRecord>,
    boundary: RetentionBoundary,
) -> CanonicalMessageSnapshot {
    let conv = test_conv();
    let coverage = Coverage {
        source_completeness: if boundary.older_history_truncated || boundary.newer_history_truncated
        {
            Completeness::Partial
        } else {
            Completeness::Complete
        },
        raw_records: items.len() as u64,
        projected_records: items.len() as u64,
        filtered_records: 0,
        unknown_records: 0,
        malformed_records: 0,
        unreadable_records: 0,
        partial_tail: false,
        applied_filters: Vec::new(),
    };
    let source_bytes = items.len() as u64 * 100;
    let watermark = build_watermark(&items, source_bytes);
    let summary = CanonicalSummary {
        conversation_ref: conv,
        source: ConversationSource {
            provider_id: "fixture".into(),
            source_kind: "fixture_jsonl".into(),
            resource_id: Some("res-1".into()),
            source_generation: generation.into(),
        },
        title: Some("Fixture".into()),
        cwd: Some("/workspace".into()),
        created_at: None,
        last_activity_at: None,
        last_message_preview: None,
        activity: Activity::Unknown,
        coverage: coverage.clone(),
        binding: ObservedBinding::Unbound,
    };
    CanonicalMessageSnapshot {
        source_generation: generation.into(),
        conversation: summary,
        items,
        coverage,
        watermark,
        boundary,
    }
}

#[test]
fn append_keeps_cursor_valid_while_rewrite_and_replacement_reset() -> TestResult {
    let gen = stable_source_generation(b"{\"type\":\"session_meta\",\"id\":\"conv-1\"}\n");
    let initial_items: Vec<_> = (0..6)
        .map(|i| {
            make_record(
                "conv-1",
                i,
                &format!("msg {i}"),
                MessageRole::User,
                MessageActor::Human,
            )
        })
        .collect();
    let snap1 = make_snapshot(&gen, initial_items.clone(), RetentionBoundary::default());

    // Page 1 (limit 2, forward)
    let out1 = page_messages(
        &CanonicalMessageQuery {
            conversation_ref: test_conv(),
            cursor: None,
            limit: Some(2),
            direction: PageDirection::Forward,
        },
        snap1.clone(),
    )?;
    let CanonicalPageOutcome::Ready { page: page1 } = out1 else {
        panic!("expected Ready page 1");
    };
    assert_eq!(page1.items.len(), 2);
    assert!(!page1.append_detected);
    let cursor = page1.next_cursor.ok_or("expected next_cursor")?;
    assert!(cursor.len() <= MAX_CURSOR_BYTES);

    // Normal tail append preserves source_generation and cursor validity.
    let mut appended = initial_items.clone();
    appended.push(make_record(
        "conv-1",
        6,
        "msg 6",
        MessageRole::Assistant,
        MessageActor::Agent,
    ));
    let snap2 = make_snapshot(&gen, appended.clone(), RetentionBoundary::default());
    let out2 = page_messages(
        &CanonicalMessageQuery {
            conversation_ref: test_conv(),
            cursor: Some(cursor.clone()),
            limit: Some(2),
            direction: PageDirection::Forward,
        },
        snap2.clone(),
    )?;
    let CanonicalPageOutcome::Ready { page: page2 } = out2 else {
        panic!("expected Ready page 2 across normal append");
    };
    assert!(page2.append_detected);
    assert_eq!(page2.items[0].source_order, 2);
    assert_eq!(page2.items[1].source_order, 3);

    // Same-size in-place rewrite before anchor must trigger SourceCompactedOrRewritten.
    let mut rewritten = appended.clone();
    rewritten[0] = make_record("conv-1", 0, "msg X", MessageRole::User, MessageActor::Human);
    let snap_rewritten = make_snapshot(&gen, rewritten, RetentionBoundary::default());
    let out_rw = page_messages(
        &CanonicalMessageQuery {
            conversation_ref: test_conv(),
            cursor: Some(cursor.clone()),
            limit: Some(2),
            direction: PageDirection::Forward,
        },
        snap_rewritten,
    )?;
    assert!(matches!(
        out_rw,
        CanonicalPageOutcome::ResetRequired {
            reason: SnapshotResetReason::SourceCompactedOrRewritten,
            ..
        }
    ));

    // Source replacement (new generation) triggers SourceReplaced.
    let new_gen = stable_source_generation(b"{\"type\":\"session_meta\",\"id\":\"replaced\"}\n");
    let snap_replaced = make_snapshot(&new_gen, appended, RetentionBoundary::default());
    let out_rep = page_messages(
        &CanonicalMessageQuery {
            conversation_ref: test_conv(),
            cursor: Some(cursor),
            limit: Some(2),
            direction: PageDirection::Forward,
        },
        snap_replaced,
    )?;
    assert!(matches!(
        out_rep,
        CanonicalPageOutcome::ResetRequired {
            reason: SnapshotResetReason::SourceReplaced,
            ..
        }
    ));

    // Malformed / foreign cursor triggers CursorMalformedOrForeign.
    let out_bad = page_messages(
        &CanonicalMessageQuery {
            conversation_ref: test_conv(),
            cursor: Some("not-a-valid-cursor".into()),
            limit: Some(2),
            direction: PageDirection::Forward,
        },
        snap1.clone(),
    )?;
    assert!(matches!(
        out_bad,
        CanonicalPageOutcome::ResetRequired {
            reason: SnapshotResetReason::CursorMalformedOrForeign,
            ..
        }
    ));

    // Delta across append applies cleanly with zero duplicates.
    let delta = diff_snapshots(&snap1, &snap2);
    assert!(delta.reset_required.is_none());
    assert_eq!(delta.ops.len(), 1);
    assert!(matches!(delta.ops[0], DeltaOp::Append { .. }));
    let mut timeline = initial_items;
    apply_delta(&mut timeline, &delta).map_err(|r| format!("unexpected reset {r:?}"))?;
    assert_eq!(timeline.len(), 7);
    // Applying the same delta again must remain duplicate-free.
    apply_delta(&mut timeline, &delta).map_err(|r| format!("unexpected reset {r:?}"))?;
    assert_eq!(timeline.len(), 7);
    Ok(())
}

#[test]
fn backward_prepend_and_long_history_boundary_preserve_anchor_and_never_hide_gap() -> TestResult {
    let gen = stable_source_generation(b"header\n");
    // Simulate a retained window [10..20) with 10 older records omitted.
    let items: Vec<_> = (10..20)
        .map(|i| {
            make_record(
                "conv-1",
                i,
                &format!("m-{i}"),
                MessageRole::User,
                MessageActor::Human,
            )
        })
        .collect();
    let boundary = RetentionBoundary {
        older_history_truncated: true,
        newer_history_truncated: false,
        omitted_older_records: Some(10),
        limit_reason: Some("max_snapshot_items_exceeded".into()),
    };
    let snap = make_snapshot(&gen, items, boundary);

    // Fetch newest tail page (limit 4, backward).
    let tail_out = page_messages(
        &CanonicalMessageQuery {
            conversation_ref: test_conv(),
            cursor: None,
            limit: Some(4),
            direction: PageDirection::Backward,
        },
        snap.clone(),
    )?;
    let CanonicalPageOutcome::Ready { page: tail } = tail_out else {
        panic!("expected Ready tail page");
    };
    assert_eq!(
        tail.items
            .iter()
            .map(|r| r.source_order)
            .collect::<Vec<_>>(),
        vec![16, 17, 18, 19]
    );
    let prev = tail.prev_cursor.ok_or("expected prev_cursor")?;

    // Fetch older page using prev_cursor and prepend.
    let older_out = page_messages(
        &CanonicalMessageQuery {
            conversation_ref: test_conv(),
            cursor: Some(prev),
            limit: Some(6),
            direction: PageDirection::Backward,
        },
        snap.clone(),
    )?;
    let CanonicalPageOutcome::Ready { page: older } = older_out else {
        panic!("expected Ready older page");
    };
    assert_eq!(
        older
            .items
            .iter()
            .map(|r| r.source_order)
            .collect::<Vec<_>>(),
        vec![10, 11, 12, 13, 14, 15]
    );
    // At retained window start: prev_cursor is None AND boundary explicitly marks older truncation.
    assert!(older.prev_cursor.is_none());
    assert!(older.boundary.older_history_truncated);
    assert_eq!(older.boundary.omitted_older_records, Some(10));

    let mut view = tail.items;
    merge_older_page(&mut view, &older.items);
    assert_eq!(view.len(), 10);
    // Re-merging identical page creates zero duplicates.
    merge_older_page(&mut view, &older.items);
    assert_eq!(view.len(), 10);

    // Cursor outside retained window reports CursorOutsideRetainedWindow.
    let full_items: Vec<_> = (0..20)
        .map(|i| {
            make_record(
                "conv-1",
                i,
                &format!("m-{i}"),
                MessageRole::User,
                MessageActor::Human,
            )
        })
        .collect();
    let full_snap = make_snapshot(&gen, full_items, RetentionBoundary::default());
    let old_out = page_messages(
        &CanonicalMessageQuery {
            conversation_ref: test_conv(),
            cursor: None,
            limit: Some(2),
            direction: PageDirection::Forward,
        },
        full_snap,
    )?;
    let CanonicalPageOutcome::Ready { page: old_page } = old_out else {
        panic!("expected Ready old page");
    };
    let evicted_cursor = old_page.next_cursor.ok_or("expected cursor")?;
    let reset_out = page_messages(
        &CanonicalMessageQuery {
            conversation_ref: test_conv(),
            cursor: Some(evicted_cursor),
            limit: Some(2),
            direction: PageDirection::Forward,
        },
        snap,
    )?;
    assert!(matches!(
        reset_out,
        CanonicalPageOutcome::ResetRequired {
            reason: SnapshotResetReason::CursorOutsideRetainedWindow,
            ..
        }
    ));
    Ok(())
}

#[test]
fn redaction_utf8_truncation_tool_correlation_and_schema_roundtrip() -> TestResult {
    let raw = "Authorization: Bearer super_secret_token_123456 and sk-proj-abcdef1234567890 and ghp_1234567890abcdef";
    let (redacted, did_redact) = redact_secrets(raw);
    assert!(did_redact);
    assert!(!redacted.contains("super_secret_token_123456"));
    assert!(!redacted.contains("sk-proj-abcdef1234567890"));
    assert!(!redacted.contains("ghp_1234567890abcdef"));

    // UTF-8 multibyte cut stops on character boundary.
    let cjk = "你好世界测试";
    let (cut, truncated) = truncate_utf8_bytes(cjk, 7);
    assert!(truncated);
    assert_eq!(cut, "你好");

    let bounded = build_bounded_payload(raw, PayloadFormat::Text, 64, false);
    assert!(bounded.metadata.redacted);
    assert!(bounded.metadata.truncated);
    assert_eq!(
        bounded.metadata.availability,
        PayloadAvailability::Truncated
    );

    // Tool correlation never infers ToolOutcome from pairing or absence.
    let mut records = vec![
        CanonicalRecord {
            message_id: "c:1".into(),
            identity_provenance: IdentityProvenance::NativeUid,
            revision: 1,
            source_order: 0,
            source_offset: None,
            created_at: None,
            role: MessageRole::Tool,
            actor: MessageActor::Agent,
            parent_ref: None,
            subagent_ref: None,
            is_sidechain: false,
            turn_ref: None,
            native_item_ref: Some("1".into()),
            blocks: vec![CanonicalBlock::ToolCall {
                block_id: "c:1#b0".into(),
                name: "read_file".into(),
                call_ref: Some("call-paired".into()),
                summary: None,
                input: None,
                correlation: ToolCorrelation::Unknown,
                outcome: ToolOutcome::Unknown,
            }],
        },
        CanonicalRecord {
            message_id: "c:2".into(),
            identity_provenance: IdentityProvenance::NativeUid,
            revision: 1,
            source_order: 1,
            source_offset: None,
            created_at: None,
            role: MessageRole::Tool,
            actor: MessageActor::Agent,
            parent_ref: None,
            subagent_ref: None,
            is_sidechain: false,
            turn_ref: None,
            native_item_ref: Some("2".into()),
            blocks: vec![CanonicalBlock::ToolResult {
                block_id: "c:2#b0".into(),
                call_ref: Some("call-paired".into()),
                tool_name: None,
                output: None,
                outcome: ToolOutcome::Unknown,
                correlation: ToolCorrelation::Unknown,
            }],
        },
        CanonicalRecord {
            message_id: "c:3".into(),
            identity_provenance: IdentityProvenance::NativeUid,
            revision: 1,
            source_order: 2,
            source_offset: None,
            created_at: None,
            role: MessageRole::Tool,
            actor: MessageActor::Agent,
            parent_ref: None,
            subagent_ref: None,
            is_sidechain: false,
            turn_ref: None,
            native_item_ref: Some("3".into()),
            blocks: vec![CanonicalBlock::ToolCall {
                block_id: "c:3#b0".into(),
                name: "bash".into(),
                call_ref: Some("call-missing".into()),
                summary: None,
                input: None,
                correlation: ToolCorrelation::Unknown,
                outcome: ToolOutcome::Unknown,
            }],
        },
        CanonicalRecord {
            message_id: "c:4".into(),
            identity_provenance: IdentityProvenance::NativeUid,
            revision: 1,
            source_order: 3,
            source_offset: None,
            created_at: None,
            role: MessageRole::Tool,
            actor: MessageActor::Agent,
            parent_ref: None,
            subagent_ref: None,
            is_sidechain: false,
            turn_ref: None,
            native_item_ref: Some("4".into()),
            blocks: vec![CanonicalBlock::ToolCall {
                block_id: "c:4#b0".into(),
                name: "mystery".into(),
                call_ref: None,
                summary: None,
                input: None,
                correlation: ToolCorrelation::Unknown,
                outcome: ToolOutcome::Unknown,
            }],
        },
    ];
    correlate_tool_blocks(&mut records);
    assert!(matches!(
        &records[0].blocks[0],
        CanonicalBlock::ToolCall {
            correlation: ToolCorrelation::Paired,
            outcome: ToolOutcome::Unknown,
            ..
        }
    ));
    assert!(matches!(
        &records[1].blocks[0],
        CanonicalBlock::ToolResult { correlation: ToolCorrelation::Paired, tool_name: Some(name), outcome: ToolOutcome::Unknown, .. }
        if name == "read_file"
    ));
    assert!(matches!(
        &records[2].blocks[0],
        CanonicalBlock::ToolCall {
            correlation: ToolCorrelation::Unpaired,
            outcome: ToolOutcome::Unknown,
            ..
        }
    ));
    assert!(matches!(
        &records[3].blocks[0],
        CanonicalBlock::ToolCall {
            correlation: ToolCorrelation::Unknown,
            outcome: ToolOutcome::Unknown,
            ..
        }
    ));

    // Optional #5707 ObservedBinding boundary roundtrips with deny_unknown_fields.
    let verified = ObservedBinding::Verified {
        session: SessionIncarnationRef {
            session: SessionRef {
                agent_id: "agent-1".into(),
                session: "work".into(),
            },
            session_instance_id: "inst-1".into(),
        },
        runtime: Box::new(RuntimeRef {
            target: SessionRef {
                agent_id: "agent-1".into(),
                session: "work".into(),
            },
            session_instance_id: "inst-1".into(),
            runtime_instance_id: "rt-1".into(),
            provider_id: "fixture".into(),
        }),
        runtime_generation: Some("gen-1".into()),
    };
    let json = serde_json::to_string(&verified)?;
    let decoded: ObservedBinding = serde_json::from_str(&json)?;
    assert_eq!(decoded, verified);

    let pending = empty_live_canonical_snapshot(&test_conv(), "fixture", Some("/repo".into()));
    assert!(pending.items.is_empty());
    assert_eq!(pending.coverage.source_completeness, Completeness::Pending);
    assert_eq!(pending.conversation.binding, ObservedBinding::Unbound);

    // Schema generation succeeds for core canonical types.
    let _summary_schema = schemars::schema_for!(CanonicalSummary);
    let _record_schema = schemars::schema_for!(CanonicalRecord);
    let _outcome_schema = schemars::schema_for!(CanonicalPageOutcome);
    let _delta_schema = schemars::schema_for!(nession_coding_agent::read_pagination::MessageDelta);
    Ok(())
}

struct LegacyOnlyProvider;

#[async_trait]
impl Provider for LegacyOnlyProvider {
    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            provider_id: "fixture".into(),
            display_name: "Fixture".into(),
        }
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
    async fn conversations(&self, scope: &HistoryScope) -> Result<HistorySnapshot, Refusal> {
        Ok(HistorySnapshot {
            generation: "legacy-gen".into(),
            completeness: Completeness::Complete,
            items: vec![ConversationSummary {
                conversation_ref: ConversationRef {
                    scope: scope.clone(),
                    provider_conversation_id: "conv-1".into(),
                },
                title: Some("Legacy".into()),
                cwd: Some("/repo".into()),
                created_at: None,
                last_activity_at: None,
                last_message_preview: Some("hello".into()),
                activity: Activity::Inactive,
            }],
        })
    }
    async fn messages(&self, conversation: &ConversationRef) -> Result<MessageSnapshot, Refusal> {
        Ok(MessageSnapshot {
            generation: "legacy-msg-gen".into(),
            conversation: ConversationSummary {
                conversation_ref: conversation.clone(),
                title: Some("Legacy".into()),
                cwd: Some("/repo".into()),
                created_at: None,
                last_activity_at: None,
                last_message_preview: Some("hello".into()),
                activity: Activity::Inactive,
            },
            items: vec![MessageRecord {
                message_id: "m1".into(),
                kind: MessageKind::User,
                created_at: None,
                blocks: vec![MessageBlock::Text {
                    text: "hello".into(),
                }],
                native_turn_ref: None,
                native_item_ref: Some("m1".into()),
            }],
            completeness: Completeness::Complete,
        })
    }
}

struct AllowScope;

#[async_trait]
impl HistoryScopeResolver for AllowScope {
    async fn resolve(
        &self,
        agent_id: &str,
        provider_id: &str,
        _selector: HistorySelector<'_>,
    ) -> Result<HistoryScope, Refusal> {
        Ok(HistoryScope {
            agent_id: agent_id.into(),
            provider_id: provider_id.into(),
            storage_scope_id: "scope-1".into(),
        })
    }
}

#[tokio::test]
async fn legacy_provider_serves_both_legacy_v1_v2_and_upcast_canonical_service() -> TestResult {
    let service = CodingAgentService::new(
        "agent-1",
        [Arc::new(LegacyOnlyProvider) as Arc<dyn Provider>],
        Arc::new(AllowScope),
    )?;

    // Existing v1/v2 methods stay intact.
    let legacy_hist = service
        .conversations(&HistoryQuery {
            scope: test_scope(),
            cwd: None,
            cursor: None,
            limit: Some(10),
        })
        .await?;
    assert_eq!(legacy_hist.items.len(), 1);
    let legacy_msgs = service
        .messages(&MessageQuery {
            conversation_ref: test_conv(),
            cursor: None,
            limit: Some(10),
        })
        .await?;
    assert_eq!(legacy_msgs.items.len(), 1);

    // New canonical methods work automatically via default upcast.
    let canonical_hist = service
        .canonical_conversations(&CanonicalHistoryQuery {
            scope: test_scope(),
            cwd: None,
            cursor: None,
            limit: Some(10),
        })
        .await?;
    assert_eq!(canonical_hist.items.len(), 1);
    assert_eq!(canonical_hist.items[0].binding, ObservedBinding::Unbound);

    let canonical_msgs = service
        .canonical_messages(&CanonicalMessageQuery {
            conversation_ref: test_conv(),
            cursor: None,
            limit: Some(MAX_PAGE_ITEMS),
            direction: PageDirection::Forward,
        })
        .await?;
    let CanonicalPageOutcome::Ready { page } = canonical_msgs else {
        panic!("expected Ready canonical page");
    };
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].role, MessageRole::User);
    assert_eq!(page.items[0].actor, MessageActor::Human);
    assert!(page
        .coverage
        .applied_filters
        .contains(&nession_coding_agent::read_model::ProjectionFilter::LegacyAdapterUpcast));
    Ok(())
}
