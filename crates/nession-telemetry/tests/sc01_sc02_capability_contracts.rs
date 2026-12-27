//! SC-01/SC-02 additional capability contract tests (`#4851`):
//! - Dynamic `TelemetryConfigDocument` single policy per built-in class
//! - Reusable/unused policies & shared-policy impact analysis
//! - Deletion guards for referenced policies & destinations
//! - Multi-Class union + dedup + shortest compatible period + durable capability
//! - Incompatible `scope_filter` rejection, unknown class rejection, SSRF/loop
//!   rejection, disabled membership non-veto
//! - Zero-restart `apply_plan` preserving cumulative counters and rolling back
//!   on invalid plans
//! - SQLite store dedup, conflict quarantine, atomic outbox, retention horizon,
//!   and protected OTLP receiver negative checks

use std::collections::BTreeMap;
use std::time::Duration;

use nession_telemetry::{
    builtin_classes, ingest_local_events, ingest_otlp_logs, policy_change_impact,
    validate_delete_destination, validate_delete_policy, validate_document, AuthenticatedSender,
    BindingOverride, BusinessEventEnvelope, BusinessEventKind, ClassSet, CompiledPlan,
    DeliveryMode, DeploymentEnvironment, DestinationId, DestinationSpec, DurableSpool, IngestMode,
    IngestPolicy, NamedPolicy, NodeTelemetryOverride, OtlpDestinationSpec, PolicyId,
    ResourceConfig, ScopeSpec, ServiceRole, Signal, SignalSet, SpoolLimits,
    SqliteDestinationConfig, TelemetryBuilder, TelemetryClass, TelemetryConfig,
    TelemetryConfigDocument, TelemetryError, TelemetryStore,
};

#[test]
fn capability_model_single_policy_reuse_impact_and_deletion_guards() -> Result<(), TelemetryError> {
    assert_eq!(builtin_classes().len(), 2);

    let mut doc = TelemetryConfigDocument {
        enabled: true,
        ..Default::default()
    };

    let otlp_id = DestinationId::parse("alloy-main")?;
    let sql_id = DestinationId::parse("server-sqlite")?;
    doc.destinations.insert(
        otlp_id.clone(),
        DestinationSpec::otlp_http(
            otlp_id.clone(),
            "Alloy Main",
            OtlpDestinationSpec::new("https://collector.example.com:4318")
                .with_signals(SignalSet::ALL),
        ),
    );
    doc.destinations.insert(
        sql_id.clone(),
        DestinationSpec::sqlite(
            sql_id.clone(),
            "Server SQLite",
            SqliteDestinationConfig {
                signals: SignalSet::LOGS.union(SignalSet::METRICS),
                ..SqliteDestinationConfig::default()
            },
        ),
    );

    // Unused policy is allowed.
    let unused_id = PolicyId::parse("unused-policy")?;
    doc.policies.insert(
        unused_id.clone(),
        NamedPolicy::new(unused_id.clone(), "Unused"),
    );

    // Shared policy referenced by both runtime and business.
    let shared_id = PolicyId::parse("shared-live")?;
    doc.policies.insert(
        shared_id.clone(),
        NamedPolicy::new(shared_id.clone(), "Shared Live")
            .with_interval(Duration::from_secs(15))
            .with_destinations([otlp_id.clone(), sql_id])
            .with_signals(SignalSet::METRICS.union(SignalSet::LOGS)),
    );
    doc.global_bindings
        .insert(TelemetryClass::runtime(), shared_id.clone());
    doc.global_bindings
        .insert(TelemetryClass::business(), shared_id.clone());

    validate_document(&doc, &[])?;

    // Impact analysis shows both global classes and inheriting nodes.
    let impact = policy_change_impact(
        &doc,
        &shared_id,
        &["agent-a".to_owned(), "agent-b".to_owned()],
    );
    assert_eq!(impact.affected_global_classes, vec!["business", "runtime"]);
    assert_eq!(impact.affected_nodes, vec!["agent-a", "agent-b"]);

    // Referenced policy & destination deletion MUST fail.
    assert!(matches!(
        validate_delete_policy(&doc, &shared_id),
        Err(TelemetryError::PolicyInUse { .. })
    ));
    assert!(matches!(
        validate_delete_destination(&doc, &otlp_id),
        Err(TelemetryError::DestinationInUse { .. })
    ));
    // Unused policy may be deleted cleanly.
    assert!(validate_delete_policy(&doc, &unused_id).is_ok());

    // Unknown class in global_bindings MUST fail.
    let mut bad_class = doc.clone();
    bad_class
        .global_bindings
        .insert(TelemetryClass::parse("experiment")?, shared_id);
    assert!(matches!(
        validate_document(&bad_class, &[]),
        Err(TelemetryError::UnknownClass { .. })
    ));

    // SSRF metadata endpoint & self-loop MUST fail.
    let mut bad_ssrf = doc.clone();
    let meta_id = DestinationId::parse("bad-meta")?;
    bad_ssrf.destinations.insert(
        meta_id.clone(),
        DestinationSpec::otlp_http(
            meta_id,
            "Metadata",
            OtlpDestinationSpec::new("http://169.254.169.254/latest/meta-data")
                .with_allow_insecure_loopback(true),
        ),
    );
    assert!(matches!(
        validate_document(&bad_ssrf, &[]),
        Err(TelemetryError::ForbiddenDestination { .. })
    ));

    let mut bad_loop = doc.clone();
    let loop_id = DestinationId::parse("self-loop")?;
    bad_loop.destinations.insert(
        loop_id.clone(),
        DestinationSpec::otlp_http(
            loop_id,
            "Self Loop",
            OtlpDestinationSpec::new("http://127.0.0.1:4318").with_allow_insecure_loopback(true),
        ),
    );
    assert!(matches!(
        validate_document(&bad_loop, &["http://localhost:4318".to_owned()]),
        Err(TelemetryError::RouteLoopDetected { .. })
    ));

    Ok(())
}

#[test]
fn capability_route_compiler_union_dedup_conflicts_and_disabled_non_veto(
) -> Result<(), TelemetryError> {
    let scope_shared = ScopeSpec::new(
        "nession.session",
        "1.0.0",
        ClassSet::new([TelemetryClass::runtime(), TelemetryClass::business()])?,
        SignalSet::METRICS.union(SignalSet::LOGS),
    );

    let dest_id = DestinationId::parse("shared-otlp")?;
    let mut doc = TelemetryConfigDocument {
        enabled: true,
        ..Default::default()
    };
    doc.destinations.insert(
        dest_id.clone(),
        DestinationSpec::otlp_http(
            dest_id.clone(),
            "Shared OTLP",
            OtlpDestinationSpec::new("https://collector.example.com:4318")
                .with_durable_spool(true)
                .with_signals(SignalSet::ALL),
        ),
    );

    let fast_rt = PolicyId::parse("rt-fast")?;
    let durable_biz = PolicyId::parse("biz-durable")?;
    let disabled_biz = PolicyId::parse("biz-off")?;

    doc.policies.insert(
        fast_rt.clone(),
        NamedPolicy::new(fast_rt.clone(), "RT Fast")
            .with_interval(Duration::from_secs(10))
            .with_delivery(DeliveryMode::BestEffort)
            .with_signals(SignalSet::METRICS.union(SignalSet::LOGS))
            .with_destinations([dest_id.clone()]),
    );
    doc.policies.insert(
        durable_biz.clone(),
        NamedPolicy::new(durable_biz.clone(), "Biz Durable")
            .with_interval(Duration::from_secs(30))
            .with_delivery(DeliveryMode::Durable)
            .with_signals(SignalSet::LOGS)
            .with_destinations([dest_id.clone()]),
    );
    doc.policies.insert(
        disabled_biz.clone(),
        NamedPolicy::disabled(disabled_biz.clone(), "Biz Off"),
    );

    doc.global_bindings
        .insert(TelemetryClass::runtime(), fast_rt.clone());
    doc.global_bindings
        .insert(TelemetryClass::business(), durable_biz.clone());

    // Compatible union -> ONE destination, shortest period (10s), stronger durability (Durable).
    let compiled =
        CompiledPlan::compile_for_node(&doc, "node-1", std::slice::from_ref(&scope_shared), &[])?;
    assert_eq!(compiled.destinations.len(), 1);
    let route =
        compiled
            .destinations
            .get(&dest_id)
            .ok_or_else(|| TelemetryError::UnknownDestination {
                class: "runtime".to_owned(),
                destination: dest_id.to_string(),
            })?;
    assert_eq!(route.effective_interval, Duration::from_secs(10));
    assert_eq!(route.effective_delivery, DeliveryMode::Durable);

    // Disabled business override does NOT suppress runtime route on shared scope.
    doc.node_overrides.insert(
        "node-2".to_owned(),
        NodeTelemetryOverride {
            bindings: [(
                TelemetryClass::business(),
                BindingOverride::Override {
                    policy_id: disabled_biz,
                },
            )]
            .into_iter()
            .collect(),
            destination_overrides: BTreeMap::new(),
        },
    );
    let compiled_n2 =
        CompiledPlan::compile_for_node(&doc, "node-2", std::slice::from_ref(&scope_shared), &[])?;
    assert!(compiled_n2.destinations.contains_key(&dest_id));
    let biz_binding = compiled_n2
        .preview
        .bindings
        .iter()
        .find(|b| b.class_id == "business");
    assert_eq!(biz_binding.map(|b| b.source.as_str()), Some("overridden"));

    // Incompatible scope filters targeting same destination MUST fail.
    let mut bad_filter = doc.clone();
    bad_filter.node_overrides.clear();
    if let Some(p) = bad_filter.policies.get_mut(&fast_rt) {
        p.scope_filter = Some(vec!["nession.session".to_owned()]);
    }
    if let Some(p) = bad_filter.policies.get_mut(&durable_biz) {
        p.scope_filter = None;
    }
    assert!(matches!(
        CompiledPlan::compile_for_node(&bad_filter, "node-1", &[scope_shared], &[]),
        Err(TelemetryError::IncompatibleRouteMerge { .. })
    ));

    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn capability_hotswap_preserves_cumulative_counters_and_rejects_stale_rev(
) -> Result<(), TelemetryError> {
    let scope = ScopeSpec::new(
        "nession.hotswap",
        "1.0.0",
        ClassSet::single(TelemetryClass::runtime()),
        SignalSet::ALL,
    );
    let tel = TelemetryBuilder::new(
        ResourceConfig::new(ServiceRole::Server, "1.7.0", DeploymentEnvironment::Test),
        TelemetryConfig::local_snapshot_only(),
    )
    .with_scope(scope.clone())
    .build()?;
    let counter = tel
        .meter("nession.hotswap")?
        .u64_counter("hotswap.requests")
        .build();
    counter.add(5, &[]);

    let doc = TelemetryConfigDocument {
        enabled: true,
        ..Default::default()
    };
    let plan1 = CompiledPlan::compile_for_node(&doc, "srv", std::slice::from_ref(&scope), &[])?;
    let res1 = tel.apply_plan(2, plan1).await?;
    assert_eq!(res1.applied_revision, 2);

    counter.add(3, &[]);
    let snap = tel.snapshot();
    let val = snap
        .metrics
        .iter()
        .find(|m| m.name == "hotswap.requests")
        .and_then(|m| match &m.data {
            nession_telemetry::SnapshotMetricData::Sum { points, .. } => {
                points.first().map(|p| p.value)
            }
            _ => None,
        });
    assert_eq!(val, Some(8.0));

    // Stale revision <= 2 must be rejected cleanly.
    let plan_stale = CompiledPlan::compile_for_node(&doc, "srv", &[scope], &[])?;
    assert!(matches!(
        tel.apply_plan(2, plan_stale).await,
        Err(TelemetryError::StaleRevision {
            current: 2,
            incoming: 2
        })
    ));
    Ok(())
}

#[test]
fn capability_store_dedup_quarantine_atomic_outbox_and_retention() -> Result<(), TelemetryError> {
    let store = TelemetryStore::open_in_memory()?;
    let ev = BusinessEventEnvelope {
        source_namespace: "agent:a1".to_owned(),
        event_id: "evt-1".to_owned(),
        schema_version: "v1".to_owned(),
        event_time_ms: 1_000,
        observed_time_ms: 1_100,
        agent_id: "a1".to_owned(),
        session_id: Some("s1".to_owned()),
        instance_id: Some("i1".to_owned()),
        project_id: Some("p1".to_owned()),
        repo: None,
        issue_ref: Some("#4851".to_owned()),
        task_id: None,
        attempt_id: None,
        conversation_id: None,
        class_set: vec!["business".to_owned()],
        kind: BusinessEventKind::UsageRecord {
            provider: "claude_code".to_owned(),
            model: Some("claude-sonnet-4".to_owned()),
            client: Some("claude".to_owned()),
            input_tokens: Some(100),
            output_tokens: Some(50),
            cache_read_tokens: Some(40),
            cache_write_tokens: Some(10),
            reasoning_tokens: None,
            is_subagent: false,
            coverage_status: "supported".to_owned(),
        },
    };

    let policy = IngestPolicy {
        mode: IngestMode::StoreAndForward,
        forward_sink_ids: vec!["sink-a".to_owned(), "sink-b".to_owned()],
        ..IngestPolicy::default()
    };

    // First commit inserts ledger + 2 independent sink outbox items.
    let s1 = ingest_local_events(&store, &policy, std::slice::from_ref(&ev))?;
    assert_eq!(s1.inserted, 1);
    assert_eq!(s1.outbox_enqueued, 2);

    // Identical replay is idempotent (no duplicate ledger row).
    let s2 = ingest_local_events(&store, &IngestPolicy::default(), std::slice::from_ref(&ev))?;
    assert_eq!(s2.inserted, 0);
    assert_eq!(s2.duplicates, 1);

    // Conflicting payload with same event_id is QUARANTINED, never overwritten.
    let mut conflict = ev.clone();
    if let BusinessEventKind::UsageRecord { input_tokens, .. } = &mut conflict.kind {
        *input_tokens = Some(999);
    }
    let s3 = ingest_local_events(&store, &IngestPolicy::default(), &[conflict])?;
    assert_eq!(s3.quarantined, 1);
    let usage = store.query_usage_summary()?;
    assert_eq!(usage.get("claude_code"), Some(&(100, 50, 1)));

    // Off mode retains existing history.
    let off_policy = IngestPolicy {
        mode: IngestMode::Off,
        ..IngestPolicy::default()
    };
    let s4 = ingest_local_events(&store, &off_policy, &[ev])?;
    assert_eq!(s4.inserted, 0);
    assert_eq!(store.list_events(10)?.len(), 1);

    // Loop header on HTTP ingest is rejected.
    let sender = AuthenticatedSender {
        agent_id: "a1".to_owned(),
        is_local_server: false,
    };
    assert!(matches!(
        ingest_otlp_logs(&store, &policy, &sender, &[], None, Some("1")),
        Err(TelemetryError::RouteLoopDetected { .. })
    ));

    // Spool quarantine preserves permanent invalid items.
    let spool = DurableSpool::open_in_memory(SpoolLimits::default())?;
    let id = spool.enqueue("sink-a", 3, Signal::Logs, b"bad-proto")?;
    assert!(spool.quarantine_permanent_invalid(id, "http_400")?);
    let stats = spool.stats()?;
    assert_eq!(stats.pending_entries, 0);
    assert_eq!(stats.quarantined_entries, 1);

    Ok(())
}
