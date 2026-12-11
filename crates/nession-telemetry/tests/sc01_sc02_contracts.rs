//! SC-01 & SC-02 contract tests:
//! - Multi-scope shared SDK, native Counter/Gauge/Histogram/Log/Span identity
//! - Conflict detection (scope identity, instrument kind/unit, unsupported signal, unknown class)
//! - Disabled / no-config mode requires no backend and emits no traffic
//! - Static Class/Policy/Destination route compilation, deduplication, shortest
//!   compatible period, partial/all disable, memory-only, alias/durable/missing
//!   destination rejection, and credential-free preview/diagnostics.

use std::time::Duration;

use nession_telemetry::{
    class_set, contains_secret_like_material, AuthMaterial, ClassPolicy, ClassSet, DeliveryMode,
    DeploymentEnvironment, DestinationConfig, DestinationId, InstrumentDecl, InstrumentKind,
    InstrumentUnit, KeyValue, MetricTemporality, OtlpHttpConfig, ResourceConfig, ScopeSpec,
    SecretString, ServiceRole, ShutdownDisposition, SignalSet, SnapshotQuality, TelemetryBuilder,
    TelemetryClass, TelemetryConfig, TelemetryError,
};

fn test_resource() -> ResourceConfig {
    ResourceConfig::new(
        ServiceRole::Server,
        "1.4.6-test",
        DeploymentEnvironment::Test,
    )
    .with_instance_id("proc-gen-001")
    .with_node_id("node-alpha")
}

fn ws_scope() -> ScopeSpec {
    ScopeSpec::new(
        "nession.ws.runtime",
        "1.0.0",
        ClassSet::single(TelemetryClass::runtime()),
        SignalSet::ALL,
    )
    .with_instrument(InstrumentDecl::new(
        "ws_connection_attempts",
        InstrumentKind::Counter,
        InstrumentUnit::Count,
        "connection attempts observed by the runtime",
    ))
}

fn git_scope() -> ScopeSpec {
    ScopeSpec::new(
        "nession.git.capability",
        "1.0.0",
        ClassSet::single(TelemetryClass::business()),
        SignalSet::ALL,
    )
    .with_instrument(InstrumentDecl::new(
        "nession_git_requests_total",
        InstrumentKind::Counter,
        InstrumentUnit::Count,
        "Git business requests answered",
    ))
}

fn dest_id(raw: &str) -> DestinationId {
    match DestinationId::parse(raw) {
        Ok(id) => id,
        Err(err) => panic!("valid destination id '{raw}': {err}"),
    }
}

#[tokio::test]
async fn sc01_disabled_mode_requires_no_backend_and_emits_no_traffic() {
    let sdk = TelemetryBuilder::new(test_resource(), TelemetryConfig::disabled())
        .with_scope(ws_scope())
        .with_scope(git_scope())
        .build();
    let sdk = match sdk {
        Ok(s) => s,
        Err(err) => panic!("disabled build should succeed: {err}"),
    };

    assert!(!sdk.plan().enabled);
    assert!(sdk.preview().destinations.is_empty());
    assert!(sdk.preview().local_snapshot_scopes.is_empty());

    // Native handles still work as no-ops without error.
    let meter = match sdk.meter("nession.ws.runtime") {
        Ok(m) => m,
        Err(err) => panic!("meter lookup: {err}"),
    };
    let counter = meter
        .u64_counter("ws_connection_attempts")
        .with_unit("1")
        .build();
    counter.add(1, &[KeyValue::new("outcome", "ok")]);

    let snap = sdk.snapshot();
    assert_eq!(snap.quality, SnapshotQuality::Disabled);
    assert!(snap.metrics.is_empty());

    let status = sdk.status();
    assert!(!status.enabled);
    assert!(!status.local_snapshot.enabled);
    assert!(status.destinations.is_empty());

    let disp1 = sdk.shutdown(Duration::from_secs(1)).await;
    assert_eq!(disp1, ShutdownDisposition::Disabled);
    let disp2 = sdk.shutdown(Duration::from_secs(1)).await;
    assert_eq!(disp2, ShutdownDisposition::AlreadyShutdown);
}

#[test]
fn sc01_conflicting_scope_and_instrument_identity_fail_before_side_effects() {
    // 1. Conflicting scope identity (same name, different version)
    let dup_scope = ScopeSpec::new(
        "nession.ws.runtime",
        "2.0.0",
        ClassSet::single(TelemetryClass::runtime()),
        SignalSet::ALL,
    );
    let err = TelemetryBuilder::new(test_resource(), TelemetryConfig::local_snapshot_only())
        .with_scope(ws_scope())
        .with_scope(dup_scope)
        .build()
        .err();
    assert!(matches!(
        err,
        Some(TelemetryError::ConflictingScopeIdentity { .. })
    ));

    // 2. Conflicting instrument kind/unit within one scope
    let bad_scope = ScopeSpec::new(
        "nession.ws.runtime",
        "1.0.0",
        ClassSet::single(TelemetryClass::runtime()),
        SignalSet::METRICS,
    )
    .with_instrument(InstrumentDecl::new(
        "ws_request_duration",
        InstrumentKind::Histogram,
        InstrumentUnit::Millisecond,
        "duration",
    ))
    .with_instrument(InstrumentDecl::new(
        "ws_request_duration",
        InstrumentKind::Counter,
        InstrumentUnit::Count,
        "conflicting kind",
    ));
    let err = TelemetryBuilder::new(test_resource(), TelemetryConfig::local_snapshot_only())
        .with_scope(bad_scope)
        .build()
        .err();
    assert!(matches!(
        err,
        Some(TelemetryError::ConflictingInstrument { .. })
    ));

    // 3. Unknown class on a scope fails explicitly
    let unknown_class = match TelemetryClass::parse("unregistered") {
        Ok(c) => c,
        Err(err) => panic!("valid class syntax: {err}"),
    };
    let unknown_scope = ScopeSpec::new(
        "nession.unknown.module",
        "1.0.0",
        ClassSet::single(unknown_class),
        SignalSet::METRICS,
    );
    let err = TelemetryBuilder::new(test_resource(), TelemetryConfig::local_snapshot_only())
        .with_scope(unknown_scope)
        .build()
        .err();
    assert!(matches!(err, Some(TelemetryError::UnknownClass { .. })));

    // 4. Unsupported signal on destination fails explicitly
    let metrics_only_dest = dest_id("otlp-metrics-only");
    let config = TelemetryConfig::disabled()
        .with_enabled(true)
        .with_destination(DestinationConfig::otlp_http(
            metrics_only_dest.clone(),
            OtlpHttpConfig::new("https://collector.example.com:4318")
                .with_signals(SignalSet::METRICS),
        ))
        .with_policy(
            TelemetryClass::runtime(),
            ClassPolicy::new("live")
                .with_signals(SignalSet::ALL)
                .with_destinations([metrics_only_dest]),
        );
    let err = TelemetryBuilder::new(test_resource(), config)
        .with_scope(ws_scope())
        .build()
        .err();
    assert!(matches!(
        err,
        Some(TelemetryError::UnsupportedSignal { .. })
    ));
}

#[test]
fn sc02_dedupe_shortest_period_and_partial_disable() {
    let mem = dest_id("local-mem");
    let otlp = dest_id("primary-otlp");
    let dual_classes = match class_set([TelemetryClass::runtime(), TelemetryClass::business()]) {
        Ok(cs) => cs,
        Err(err) => panic!("class set: {err}"),
    };
    let dual_scope = ScopeSpec::new("nession.shared.edge", "1.0.0", dual_classes, SignalSet::ALL);

    // Issue example: runtime=live (10s), business=usage (30s), both enable memory
    // and the same OTLP target -> ONE stream to that target at 10s, not two copies.
    let secret = "super-secret-bearer-token-999";
    let config = TelemetryConfig::disabled()
        .with_enabled(true)
        .with_destination(DestinationConfig::memory(mem.clone(), 256))
        .with_destination(DestinationConfig::otlp_http(
            otlp.clone(),
            OtlpHttpConfig::new("https://collector.example.com:4318")
                .with_auth(AuthMaterial::BearerToken(SecretString::new(secret))),
        ))
        .with_policy(
            TelemetryClass::runtime(),
            ClassPolicy::new("live")
                .with_local_snapshot(true)
                .with_interval(Duration::from_secs(10))
                .with_destinations([mem.clone(), otlp.clone()]),
        )
        .with_policy(
            TelemetryClass::business(),
            ClassPolicy::new("usage")
                .with_local_snapshot(true)
                .with_interval(Duration::from_secs(30))
                .with_destinations([mem.clone(), otlp.clone()]),
        );

    let plan = match nession_telemetry::CompiledPlan::compile(
        &config,
        std::slice::from_ref(&dual_scope),
    ) {
        Ok(p) => p,
        Err(err) => panic!("compile plan: {err}"),
    };
    assert_eq!(plan.destinations.len(), 2);
    let compiled_otlp = match plan.destinations.get(&otlp) {
        Some(d) => d,
        None => panic!("expected primary-otlp destination"),
    };
    assert_eq!(compiled_otlp.effective_interval, Duration::from_secs(10));
    assert_eq!(compiled_otlp.allowed_scopes.len(), 1);
    assert!(compiled_otlp.allowed_scopes.contains("nession.shared.edge"));

    // Route preview must never leak credentials.
    let preview_json = match serde_json::to_string(&plan.preview) {
        Ok(j) => j,
        Err(err) => panic!("serialize preview: {err}"),
    };
    assert!(!preview_json.contains(secret));
    assert!(!contains_secret_like_material(&preview_json));

    // Partial disable: disable runtime -> business remains active at 30s!
    let partial_config = config.with_policy(
        TelemetryClass::runtime(),
        ClassPolicy::disabled("live")
            .with_interval(Duration::from_secs(10))
            .with_destinations([mem.clone(), otlp.clone()]),
    );
    let partial_plan = match nession_telemetry::CompiledPlan::compile(
        &partial_config,
        std::slice::from_ref(&dual_scope),
    ) {
        Ok(p) => p,
        Err(err) => panic!("compile partial plan: {err}"),
    };
    let partial_otlp = match partial_plan.destinations.get(&otlp) {
        Some(d) => d,
        None => panic!("expected primary-otlp still active for business"),
    };
    assert_eq!(partial_otlp.effective_interval, Duration::from_secs(30));

    // All-disabled policies -> zero active destinations, zero local snapshots.
    let all_disabled_config = partial_config.with_policy(
        TelemetryClass::business(),
        ClassPolicy::disabled("usage")
            .with_interval(Duration::from_secs(30))
            .with_destinations([mem, otlp]),
    );
    let disabled_plan =
        match nession_telemetry::CompiledPlan::compile(&all_disabled_config, &[dual_scope]) {
            Ok(p) => p,
            Err(err) => panic!("compile all-disabled plan: {err}"),
        };
    assert!(disabled_plan.destinations.is_empty());
    assert!(disabled_plan.local_snapshot_scopes.is_empty());
}

#[test]
fn sc02_independent_destinations_and_memory_only() {
    let d1 = dest_id("otlp-runtime");
    let d2 = dest_id("otlp-business");

    let config = TelemetryConfig::disabled()
        .with_enabled(true)
        .with_destination(DestinationConfig::otlp_http(
            d1.clone(),
            OtlpHttpConfig::new("https://runtime-collector.example.com:4318"),
        ))
        .with_destination(DestinationConfig::otlp_http(
            d2.clone(),
            OtlpHttpConfig::new("https://business-collector.example.com:4318"),
        ))
        .with_policy(
            TelemetryClass::runtime(),
            ClassPolicy::new("live")
                .with_interval(Duration::from_secs(10))
                .with_destinations([d1.clone()]),
        )
        .with_policy(
            TelemetryClass::business(),
            ClassPolicy::new("usage")
                .with_interval(Duration::from_secs(60))
                .with_destinations([d2.clone()]),
        );

    let plan = match nession_telemetry::CompiledPlan::compile(&config, &[ws_scope(), git_scope()]) {
        Ok(p) => p,
        Err(err) => panic!("compile independent plan: {err}"),
    };
    assert_eq!(plan.destinations.len(), 2);
    assert_eq!(
        plan.destinations.get(&d1).map(|d| d.effective_interval),
        Some(Duration::from_secs(10))
    );
    assert_eq!(
        plan.destinations.get(&d2).map(|d| d.effective_interval),
        Some(Duration::from_secs(60))
    );

    // Memory-only config has no OTLP egress.
    let mem_only = TelemetryConfig::local_snapshot_only();
    let mem_plan = match nession_telemetry::CompiledPlan::compile(&mem_only, &[ws_scope()]) {
        Ok(p) => p,
        Err(err) => panic!("memory-only compile: {err}"),
    };
    assert!(!mem_plan.has_otlp_destinations());
    assert!(mem_plan
        .local_snapshot_scopes
        .contains("nession.ws.runtime"));
}

#[test]
fn sc02_rejects_missing_ref_alias_conflict_incompatible_temporality_and_durable() {
    // 1. Missing destination reference
    let missing = TelemetryConfig::disabled().with_enabled(true).with_policy(
        TelemetryClass::runtime(),
        ClassPolicy::new("live").with_destinations([dest_id("does-not-exist")]),
    );
    assert!(matches!(
        nession_telemetry::CompiledPlan::compile(&missing, &[ws_scope()]).err(),
        Some(TelemetryError::UnknownDestination { .. })
    ));

    // 2. Ambiguous endpoint alias (`localhost:4318` vs `127.0.0.1:4318`)
    let alias_config = TelemetryConfig::disabled()
        .with_enabled(true)
        .with_destination(DestinationConfig::otlp_http(
            dest_id("dest-a"),
            OtlpHttpConfig::new("http://localhost:4318").with_allow_insecure_loopback(true),
        ))
        .with_destination(DestinationConfig::otlp_http(
            dest_id("dest-b"),
            OtlpHttpConfig::new("http://127.0.0.1:4318").with_allow_insecure_loopback(true),
        ))
        .with_policy(
            TelemetryClass::runtime(),
            ClassPolicy::new("live").with_destinations([dest_id("dest-a")]),
        );
    assert!(matches!(
        nession_telemetry::CompiledPlan::compile(&alias_config, &[ws_scope()]).err(),
        Some(TelemetryError::EndpointAliasConflict { .. })
    ));

    // 3. Unsupported durable delivery mode (never silently downgraded)
    let durable = TelemetryConfig::disabled().with_enabled(true).with_policy(
        TelemetryClass::business(),
        ClassPolicy::new("usage").with_delivery(DeliveryMode::Durable),
    );
    assert!(matches!(
        nession_telemetry::CompiledPlan::compile(&durable, &[git_scope()]).err(),
        Some(TelemetryError::UnsupportedDeliveryMode { .. })
    ));

    // 4. Incompatible Delta temporality rejected explicitly
    let delta = TelemetryConfig::disabled().with_enabled(true).with_policy(
        TelemetryClass::runtime(),
        ClassPolicy::new("live").with_temporality(MetricTemporality::Delta),
    );
    assert!(matches!(
        nession_telemetry::CompiledPlan::compile(&delta, &[ws_scope()]).err(),
        Some(TelemetryError::IncompatibleRouteMerge { .. })
    ));

    // 5. Unspecified bind address loop rejection
    let loop_cfg = TelemetryConfig::disabled()
        .with_enabled(true)
        .with_destination(DestinationConfig::otlp_http(
            dest_id("bad-loop"),
            OtlpHttpConfig::new("https://0.0.0.0:4318"),
        ))
        .with_policy(
            TelemetryClass::runtime(),
            ClassPolicy::new("live").with_destinations([dest_id("bad-loop")]),
        );
    assert!(matches!(
        nession_telemetry::CompiledPlan::compile(&loop_cfg, &[ws_scope()]).err(),
        Some(TelemetryError::RouteLoopDetected { .. })
    ));
}
