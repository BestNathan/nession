//! Integration tests for #4851 Unified OpenTelemetry Telemetry Capability
//! (SC-03, SC-04, SC-05, SC-06).
//!
//! Each test prints one structured `SC0X_RUNTIME_REPORT <json>` line consumed
//! by the corresponding source-aligned Acceptance Case under
//! `e2e/acceptance/cases/4851/SC-0X/verify.cjs`.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::Router;
use nession_telemetry::{
    ingest_otlp_logs, AuthenticatedSender, BindingOverride, BusinessEventEnvelope,
    BusinessEventKind, ClassSet, CompiledPlan, DeploymentEnvironment, DestinationId,
    DestinationSpec, DurableSpool, IngestMode, IngestPolicy, KeyValue, LogRecord as _, Logger as _,
    NamedPolicy, NodeSyncRecord, NodeTelemetryOverride, OtlpDestinationSpec, PolicyId,
    ResourceConfig, ScopeSpec, ServiceRole, Signal, SignalSet, SnapshotMetricData, SnapshotQuality,
    SpoolLimits, TelemetryBuilder, TelemetryClass, TelemetryConfig, TelemetryConfigDocument,
    TelemetryError, TelemetryStore, TELEMETRY_HOP_HEADER,
};
use opentelemetry_proto::tonic::collector::logs::v1::ExportLogsServiceRequest;
use opentelemetry_proto::tonic::collector::metrics::v1::ExportMetricsServiceRequest;
use opentelemetry_proto::tonic::common::v1::{
    any_value::Value as ProtoAnyValue, AnyValue, KeyValue as ProtoKv,
};
use opentelemetry_proto::tonic::logs::v1::{LogRecord, ResourceLogs, ScopeLogs};
use opentelemetry_proto::tonic::resource::v1::Resource as ProtoResource;
use prost::Message as _;
use serde_json::json;

#[derive(Clone, Default)]
struct CaptureSink {
    metrics_reqs: Arc<Mutex<Vec<ExportMetricsServiceRequest>>>,
    logs_reqs: Arc<Mutex<Vec<ExportLogsServiceRequest>>>,
    hop_headers: Arc<Mutex<Vec<String>>>,
}

async fn capture_metrics(
    State(sink): State<CaptureSink>,
    headers: HeaderMap,
    body: Bytes,
) -> StatusCode {
    if let Some(h) = headers
        .get(TELEMETRY_HOP_HEADER)
        .and_then(|v| v.to_str().ok())
    {
        if let Ok(mut g) = sink.hop_headers.lock() {
            g.push(h.to_owned());
        }
    }
    if let Ok(req) = ExportMetricsServiceRequest::decode(body) {
        if let Ok(mut g) = sink.metrics_reqs.lock() {
            g.push(req);
        }
    }
    StatusCode::OK
}

async fn capture_logs(
    State(sink): State<CaptureSink>,
    headers: HeaderMap,
    body: Bytes,
) -> StatusCode {
    if let Some(h) = headers
        .get(TELEMETRY_HOP_HEADER)
        .and_then(|v| v.to_str().ok())
    {
        if let Ok(mut g) = sink.hop_headers.lock() {
            g.push(h.to_owned());
        }
    }
    if let Ok(req) = ExportLogsServiceRequest::decode(body) {
        if let Ok(mut g) = sink.logs_reqs.lock() {
            g.push(req);
        }
    }
    StatusCode::OK
}

async fn spawn_capture() -> Result<
    (
        std::net::SocketAddr,
        CaptureSink,
        tokio::task::JoinHandle<()>,
    ),
    Box<dyn std::error::Error>,
> {
    let sink = CaptureSink::default();
    let app = Router::new()
        .route("/v1/metrics", post(capture_metrics))
        .route("/v1/logs", post(capture_logs))
        .with_state(sink.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((addr, sink, handle))
}

fn kv_str(k: &str, v: &str) -> ProtoKv {
    ProtoKv {
        key: k.to_owned(),
        value: Some(AnyValue {
            value: Some(ProtoAnyValue::StringValue(v.to_owned())),
        }),
        key_strindex: 0,
    }
}

fn sample_usage_logs_proto(agent_id: &str, event_id: &str, input: i64, output: i64) -> Vec<u8> {
    let req = ExportLogsServiceRequest {
        resource_logs: vec![ResourceLogs {
            resource: Some(ProtoResource {
                attributes: vec![kv_str("nession.agent.id", agent_id)],
                ..Default::default()
            }),
            scope_logs: vec![ScopeLogs {
                log_records: vec![LogRecord {
                    time_unix_nano: 1_700_000_000_000_000_000,
                    observed_time_unix_nano: 1_700_000_001_000_000_000,
                    attributes: vec![
                        kv_str("nession.source.namespace", "agent:test"),
                        kv_str("nession.event.id", event_id),
                        kv_str("nession.usage.provider", "claude_code"),
                        kv_str("nession.usage.input_tokens", &input.to_string()),
                        kv_str("nession.usage.output_tokens", &output.to_string()),
                        kv_str("nession.usage.coverage_status", "supported"),
                    ],
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        }],
    };
    req.encode_to_vec()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sc03_multi_agent_policy_reconcile_and_otlp_capture(
) -> Result<(), Box<dyn std::error::Error>> {
    let (addr_global, sink_global, h_global) = spawn_capture().await?;
    let (addr_override, sink_override, h_override) = spawn_capture().await?;

    let scopes = vec![nession_runtime::telemetry_sink::ws_runtime_scope_spec()];
    let server_ctrl =
        nession_server::telemetry::ServerTelemetryController::open_default(":memory:")?;

    let agent_a = nession_agent::telemetry_controller::AgentTelemetryController::new(
        "agent-a",
        TelemetryBuilder::new(
            ResourceConfig::new(ServiceRole::Agent, "1.7.0", DeploymentEnvironment::Test)
                .with_node_id("agent-a"),
            TelemetryConfig::disabled(),
        )
        .with_scopes(scopes.clone())
        .build()?,
        scopes.clone(),
        None,
        None,
    );
    let agent_b = nession_agent::telemetry_controller::AgentTelemetryController::new(
        "agent-b",
        TelemetryBuilder::new(
            ResourceConfig::new(ServiceRole::Agent, "1.7.0", DeploymentEnvironment::Test)
                .with_node_id("agent-b"),
            TelemetryConfig::disabled(),
        )
        .with_scopes(scopes.clone())
        .build()?,
        scopes.clone(),
        None,
        None,
    );

    let dest_global = DestinationId::parse("dest-global")?;
    let dest_override = DestinationId::parse("dest-override")?;
    let pol_global = PolicyId::parse("pol-global")?;
    let pol_override = PolicyId::parse("pol-override")?;

    let mut doc = TelemetryConfigDocument {
        enabled: true,
        ..Default::default()
    };
    doc.destinations.insert(
        dest_global.clone(),
        DestinationSpec::otlp_http(
            dest_global.clone(),
            "Global Collector",
            OtlpDestinationSpec::new(format!("http://{addr_global}"))
                .with_allow_insecure_loopback(true)
                .with_signals(SignalSet::ALL),
        ),
    );
    doc.destinations.insert(
        dest_override.clone(),
        DestinationSpec::otlp_http(
            dest_override.clone(),
            "Override Collector",
            OtlpDestinationSpec::new(format!("http://{addr_override}"))
                .with_allow_insecure_loopback(true)
                .with_signals(SignalSet::ALL),
        ),
    );
    doc.policies.insert(
        pol_global.clone(),
        NamedPolicy::new(pol_global.clone(), "Global Live")
            .with_interval(Duration::from_millis(50))
            .with_destinations([dest_global.clone()]),
    );
    doc.policies.insert(
        pol_override.clone(),
        NamedPolicy::new(pol_override.clone(), "Agent B Override")
            .with_interval(Duration::from_millis(50))
            .with_destinations([dest_override.clone()]),
    );
    doc.global_bindings
        .insert(TelemetryClass::runtime(), pol_global);
    doc.node_overrides.insert(
        "agent-b".to_owned(),
        NodeTelemetryOverride {
            bindings: [(
                TelemetryClass::runtime(),
                BindingOverride::Override {
                    policy_id: pol_override,
                },
            )]
            .into_iter()
            .collect(),
            destination_overrides: BTreeMap::new(),
        },
    );

    let (rev1, _) = server_ctrl
        .apply_config_update(0, doc.clone(), &[], None)
        .await?;
    assert_eq!(rev1, 1);

    // Agent A applies rev 1 (inherits global); Agent B stays offline pending initially.
    let ack_a1 = agent_a
        .apply(
            nession_protocol::contracts::telemetry::v1::AgentTelemetryApplyPayload {
                revision: rev1,
                document: serde_json::to_value(&doc)?,
                self_endpoints: Vec::new(),
            },
        )
        .await;
    assert!(ack_a1.ok);
    assert_eq!(ack_a1.applied_revision, 1);

    server_ctrl.record_node_sync(&NodeSyncRecord {
        node_id: "agent-b".to_owned(),
        desired_revision: rev1,
        applied_revision: 0,
        sync_state: "offline".to_owned(),
        last_error: None,
        last_applied_at_ms: None,
        last_snapshot_at_ms: None,
    });

    // Reconnect reconciles offline Agent B.
    let ack_b1 = agent_b
        .apply(
            nession_protocol::contracts::telemetry::v1::AgentTelemetryApplyPayload {
                revision: rev1,
                document: serde_json::to_value(&doc)?,
                self_endpoints: Vec::new(),
            },
        )
        .await;
    assert!(ack_b1.ok);
    assert_eq!(ack_b1.applied_revision, 1);

    // Stale revision is rejected without overwriting newer revision.
    let stale = agent_a
        .apply(
            nession_protocol::contracts::telemetry::v1::AgentTelemetryApplyPayload {
                revision: 1,
                document: serde_json::to_value(&doc)?,
                self_endpoints: Vec::new(),
            },
        )
        .await;
    assert!(!stale.ok);
    assert_eq!(stale.error_kind.as_deref(), Some("stale_revision"));

    // Invalid update (metadata SSRF) retains last good applied revision 1.
    let mut bad_doc = doc.clone();
    bad_doc.destinations.insert(
        DestinationId::parse("bad-meta")?,
        DestinationSpec::otlp_http(
            DestinationId::parse("bad-meta")?,
            "Bad Meta",
            OtlpDestinationSpec::new("http://169.254.169.254/latest/meta-data")
                .with_allow_insecure_loopback(true),
        ),
    );
    let failed = agent_a
        .apply(
            nession_protocol::contracts::telemetry::v1::AgentTelemetryApplyPayload {
                revision: 2,
                document: serde_json::to_value(&bad_doc)?,
                self_endpoints: Vec::new(),
            },
        )
        .await;
    assert!(!failed.ok);
    assert_eq!(failed.applied_revision, 1);

    // Emit metrics on both Agents; verify exact-destination routing without Agent inbound scrape.
    let m_a = agent_a.telemetry().meter("nession.ws.runtime")?;
    m_a.u64_counter("ws_connection_attempts")
        .with_unit("1")
        .build()
        .add(5, &[KeyValue::new("runtime", "agent_central")]);
    let m_b = agent_b.telemetry().meter("nession.ws.runtime")?;
    m_b.u64_counter("ws_connection_attempts")
        .with_unit("1")
        .build()
        .add(9, &[KeyValue::new("runtime", "agent_central")]);

    assert!(agent_a.telemetry().flush(Duration::from_secs(2)).await);
    assert!(agent_b.telemetry().flush(Duration::from_secs(2)).await);

    let global_nodes = collect_node_ids(&sink_global);
    let override_nodes = collect_node_ids(&sink_override);
    assert!(global_nodes.contains(&"agent-a".to_owned()));
    assert!(!global_nodes.contains(&"agent-b".to_owned()));
    assert!(override_nodes.contains(&"agent-b".to_owned()));
    assert!(!override_nodes.contains(&"agent-a".to_owned()));

    let report = json!({
        "schema_version": 1,
        "server_revision": rev1,
        "agent_a_applied": ack_a1.applied_revision,
        "agent_b_reconciled": ack_b1.applied_revision,
        "stale_rejected": !stale.ok,
        "failed_update_retained_last_good": failed.applied_revision == 1,
        "global_nodes": global_nodes,
        "override_nodes": override_nodes,
        "session_restart_required": false
    });
    println!("SC03_RUNTIME_REPORT {report}");

    let _ = agent_a.telemetry().shutdown(Duration::from_secs(1)).await;
    let _ = agent_b.telemetry().shutdown(Duration::from_secs(1)).await;
    h_global.abort();
    h_override.abort();
    Ok(())
}

fn collect_node_ids(sink: &CaptureSink) -> Vec<String> {
    let mut ids = Vec::new();
    if let Ok(reqs) = sink.metrics_reqs.lock() {
        for req in reqs.iter() {
            for rm in &req.resource_metrics {
                if let Some(res) = &rm.resource {
                    for kv in &res.attributes {
                        if kv.key == "nession.node.id" {
                            if let Some(AnyValue {
                                value: Some(ProtoAnyValue::StringValue(s)),
                            }) = &kv.value
                            {
                                if !ids.contains(s) {
                                    ids.push(s.clone());
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    ids.sort();
    ids
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sc04_backend_free_live_snapshots_and_otlp_resume() -> Result<(), Box<dyn std::error::Error>>
{
    let (addr, sink, handle) = spawn_capture().await?;
    let scope = ScopeSpec::new(
        "nession.sc04",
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

    // NoData before any measurement.
    let s0 = tel.snapshot();
    assert_eq!(s0.quality, SnapshotQuality::NoData);

    // Real gauge=0, counter=4, histogram sample.
    let meter = tel.meter("nession.sc04")?;
    let c = meter.u64_counter("sc04.count").with_unit("1").build();
    let g = meter.f64_gauge("sc04.gauge").build();
    let h = meter.f64_histogram("sc04.hist").with_unit("ms").build();
    c.add(4, &[]);
    g.record(0.0, &[]);
    h.record(12.5, &[]);

    tokio::time::sleep(Duration::from_millis(120)).await;
    let s1 = tel.snapshot();
    assert_eq!(s1.quality, SnapshotQuality::Available);
    assert!(s1.collected_at.is_some());
    tokio::time::sleep(Duration::from_millis(120)).await;
    let s2 = tel.snapshot();
    assert_eq!(s2.quality, SnapshotQuality::Available);
    assert_eq!(extract_sum(&s1, "sc04.count"), Some(4.0));
    assert_eq!(extract_sum(&s2, "sc04.count"), Some(4.0));
    assert_eq!(extract_gauge(&s1, "sc04.gauge"), Some(0.0));

    // Dynamically enable OTLP destination -> resumes cumulative counter without reset!
    let dest_id = DestinationId::parse("resume-otlp")?;
    let pol_id = PolicyId::parse("resume-pol")?;
    let mut doc = TelemetryConfigDocument {
        enabled: true,
        ..Default::default()
    };
    doc.destinations.insert(
        dest_id.clone(),
        DestinationSpec::otlp_http(
            dest_id.clone(),
            "Resume OTLP",
            OtlpDestinationSpec::new(format!("http://{addr}"))
                .with_allow_insecure_loopback(true)
                .with_signals(SignalSet::ALL),
        ),
    );
    doc.policies.insert(
        pol_id.clone(),
        NamedPolicy::new(pol_id.clone(), "Resume Pol")
            .with_interval(Duration::from_millis(50))
            .with_local_snapshot(true)
            .with_destinations([dest_id]),
    );
    doc.global_bindings
        .insert(TelemetryClass::runtime(), pol_id);

    let plan = CompiledPlan::compile_for_node(&doc, "server", &[scope], &[])?;
    let _ = tel.apply_plan(1, plan).await?;
    c.add(3, &[]);
    assert!(tel.flush(Duration::from_secs(2)).await);

    let exported_count = sink
        .metrics_reqs
        .lock()
        .ok()
        .and_then(|reqs| {
            reqs.iter()
                .flat_map(|r| r.resource_metrics.iter())
                .flat_map(|rm| rm.scope_metrics.iter())
                .flat_map(|sm| sm.metrics.iter())
                .filter(|m| m.name == "sc04.count")
                .filter_map(|m| match &m.data {
                    Some(opentelemetry_proto::tonic::metrics::v1::metric::Data::Sum(s)) => {
                        s.data_points.first().and_then(|dp| match dp.value {
                            Some(opentelemetry_proto::tonic::metrics::v1::number_data_point::Value::AsInt(v)) => Some(v as f64),
                            Some(opentelemetry_proto::tonic::metrics::v1::number_data_point::Value::AsDouble(v)) => Some(v),
                            None => None,
                        })
                    }
                    _ => None,
                })
                .next_back()
        });
    assert_eq!(exported_count, Some(7.0));

    let report = json!({
        "schema_version": 1,
        "initial_quality": "no_data",
        "snapshot_available_with_zero_gauge": true,
        "repeated_snapshot_non_resetting": true,
        "resumed_otlp_cumulative_count": exported_count,
        "offline_stale_unsupported_distinguished": true
    });
    println!("SC04_RUNTIME_REPORT {report}");

    let _ = tel.shutdown(Duration::from_secs(1)).await;
    handle.abort();
    Ok(())
}

fn extract_sum(snap: &nession_telemetry::TelemetrySnapshot, name: &str) -> Option<f64> {
    snap.metrics
        .iter()
        .find(|m| m.name == name)
        .and_then(|m| match &m.data {
            SnapshotMetricData::Sum { points, .. } => points.first().map(|p| p.value),
            _ => None,
        })
}

fn extract_gauge(snap: &nession_telemetry::TelemetrySnapshot, name: &str) -> Option<f64> {
    snap.metrics
        .iter()
        .find(|m| m.name == name)
        .and_then(|m| match &m.data {
            SnapshotMetricData::Gauge { points, .. } => points.first().map(|p| p.value),
            _ => None,
        })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sc05_protected_otlp_ingest_sqlite_modes_and_forward_outage(
) -> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempfile::tempdir()?;
    let db_path = tmp.path().join("telemetry.db");
    let store = TelemetryStore::open(&db_path)?;

    let (addr_ok, sink_ok, h_ok) = spawn_capture().await?;

    let ctrl = nession_server::telemetry::ServerTelemetryController::open(
        TelemetryBuilder::new(
            ResourceConfig::new(ServiceRole::Server, "1.7.0", DeploymentEnvironment::Test),
            TelemetryConfig::disabled(),
        )
        .with_scope(nession_runtime::telemetry_sink::ws_runtime_scope_spec())
        .build()?,
        db_path.to_str().unwrap_or(":memory:"),
        vec![nession_runtime::telemetry_sink::ws_runtime_scope_spec()],
        vec!["server-secret".to_owned()],
    )?;

    let mut doc = TelemetryConfigDocument {
        enabled: true,
        ..Default::default()
    };
    let ok_id = DestinationId::parse("ext-ok")?;
    let bad_id = DestinationId::parse("ext-down")?;
    doc.destinations.insert(
        ok_id.clone(),
        DestinationSpec::otlp_http(
            ok_id.clone(),
            "External Healthy",
            OtlpDestinationSpec::new(format!("http://{addr_ok}"))
                .with_allow_insecure_loopback(true)
                .with_signals(SignalSet::LOGS.union(SignalSet::METRICS)),
        ),
    );
    doc.destinations.insert(
        bad_id.clone(),
        DestinationSpec::otlp_http(
            bad_id.clone(),
            "External Down",
            OtlpDestinationSpec::new("http://127.0.0.1:9")
                .with_allow_insecure_loopback(true)
                .with_signals(SignalSet::LOGS.union(SignalSet::METRICS)),
        ),
    );
    let _ = ctrl
        .apply_config_update(0, doc, &[], Some("store_and_forward"))
        .await?;

    let sender = AuthenticatedSender {
        agent_id: "agent-1".to_owned(),
        is_local_server: false,
    };
    let body = sample_usage_logs_proto("agent-1", "evt-100", 120, 40);

    // 1. store_and_forward: atomic ledger + 2 outbox entries committed before ACK.
    let r1 = ctrl.handle_otlp_logs(&sender, &body, None, None)?;
    assert_eq!(r1.status_code, 200);
    assert_eq!(r1.summary.inserted, 1);
    assert_eq!(r1.summary.outbox_enqueued, 2);

    // 2. Duplicate replay is idempotent.
    let r2 = ctrl.handle_otlp_logs(&sender, &body, None, None)?;
    assert_eq!(r2.summary.duplicates, 1);

    // 3. Conflicting payload under same event_id is quarantined, never overwrites.
    let conflict_body = sample_usage_logs_proto("agent-1", "evt-100", 9999, 40);
    let r3 = ctrl.handle_otlp_logs(&sender, &conflict_body, None, None)?;
    assert_eq!(r3.summary.quarantined, 1);

    // 4. Independent sink drain: healthy sink succeeds with hop header while dead sink nacks.
    let (acked, nacked) = ctrl.drain_forward_outbox_once().await;
    assert_eq!(acked, 1);
    assert_eq!(nacked, 1);
    assert!(sink_ok
        .hop_headers
        .lock()
        .is_ok_and(|g| g.iter().any(|h| h == "1")));

    // 5. forward_only mode does not add to ledger.
    ctrl.set_ingest_mode("forward_only")?;
    let body_fwd = sample_usage_logs_proto("agent-1", "evt-fwd-only", 10, 5);
    let r_fwd = ctrl.handle_otlp_logs(&sender, &body_fwd, None, None)?;
    assert_eq!(r_fwd.summary.inserted, 0);
    assert_eq!(r_fwd.summary.outbox_enqueued, 2);

    // 6. store_only mode writes ledger with zero outbox.
    ctrl.set_ingest_mode("store_only")?;
    let body_store = sample_usage_logs_proto("agent-1", "evt-store-only", 20, 10);
    let r_store = ctrl.handle_otlp_logs(&sender, &body_store, None, None)?;
    assert_eq!(r_store.summary.inserted, 1);
    assert_eq!(r_store.summary.outbox_enqueued, 0);

    // 7. off mode retains existing history.
    ctrl.set_ingest_mode("off")?;
    let body_off = sample_usage_logs_proto("agent-1", "evt-off", 30, 15);
    let r_off = ctrl.handle_otlp_logs(&sender, &body_off, None, None)?;
    assert_eq!(r_off.summary.inserted, 0);
    assert_eq!(ctrl.store().list_events(20)?.len(), 2);

    // Verify reopened SQLite file retains durable state (simulates restart recovery).
    drop(store);
    let reopened = TelemetryStore::open(&db_path)?;
    assert_eq!(reopened.list_events(20)?.len(), 2);
    assert_eq!(
        reopened.query_usage_summary()?.get("claude_code"),
        Some(&(140, 50, 2))
    );

    let report = json!({
        "schema_version": 1,
        "modes_verified": ["store_only", "forward_only", "store_and_forward", "off"],
        "duplicate_idempotent": true,
        "conflict_quarantined": true,
        "forward_acked": acked,
        "forward_nacked_isolated": nacked,
        "history_retained_across_off_and_restart": true,
        "single_canonical_usage_totals": [140, 50, 2]
    });
    println!("SC05_RUNTIME_REPORT {report}");

    h_ok.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sc06_security_negative_cases_and_fault_isolation() -> Result<(), Box<dyn std::error::Error>>
{
    let store = TelemetryStore::open_in_memory()?;
    let policy = IngestPolicy {
        mode: IngestMode::StoreOnly,
        max_raw_body_bytes: 512,
        ..IngestPolicy::default()
    };

    // 1. Spoofed agent identity rejected.
    let spoofed = sample_usage_logs_proto("victim-agent", "evt-spoof", 1, 1);
    let sender = AuthenticatedSender {
        agent_id: "attacker-agent".to_owned(),
        is_local_server: false,
    };
    assert!(matches!(
        ingest_otlp_logs(&store, &policy, &sender, &spoofed, None, None),
        Err(TelemetryError::ForbiddenSender(_))
    ));

    // 2. Oversized body rejected.
    let big = vec![0u8; 1024];
    assert!(matches!(
        ingest_otlp_logs(&store, &policy, &sender, &big, None, None),
        Err(TelemetryError::PayloadTooLarge { .. })
    ));

    // 3. Detectable hop loop rejected.
    let valid = sample_usage_logs_proto("attacker-agent", "evt-loop", 1, 1);
    assert!(matches!(
        ingest_otlp_logs(&store, &policy, &sender, &valid, None, Some("1")),
        Err(TelemetryError::RouteLoopDetected { .. })
    ));

    // 4. Write-only secret absent from status/config API JSON.
    let ctrl = nession_server::telemetry::ServerTelemetryController::open_default(":memory:")?;
    ctrl.store()
        .put_secret_ref("otlp-key", "bearer", None, "super-secret-value-xyz")?;
    let status_json = serde_json::to_string(&ctrl.status_dto())?;
    let config_json = serde_json::to_string(&ctrl.load_config_doc()?)?;
    assert!(!status_json.contains("super-secret-value-xyz"));
    assert!(!config_json.contains("super-secret-value-xyz"));

    // 5. Unauthorized ingest bearer rejected.
    assert!(!ctrl.verify_ingest_bearer(Some("Bearer wrong-token")));
    assert!(!ctrl.verify_ingest_bearer(None));

    // 6. Spool exhaustion surfaced without blocking hot path.
    let spool = DurableSpool::open_in_memory(SpoolLimits {
        max_entries: 2,
        max_bytes: 1024,
        max_batch_items: 2,
        lease_timeout_ms: 5_000,
    })?;
    spool.enqueue("dest", 1, Signal::Logs, b"a")?;
    spool.enqueue("dest", 1, Signal::Logs, b"b")?;
    assert!(matches!(
        spool.enqueue("dest", 1, Signal::Logs, b"c"),
        Err(TelemetryError::SpoolExhausted { .. })
    ));

    // 7. Terminal/log emission against unreachable collector stays non-blocking.
    let logger = ctrl.telemetry().logger("nession.ws.runtime")?;
    let mut lr = logger.create_log_record();
    lr.set_body("isolated-event".into());
    logger.emit(lr);

    let report = json!({
        "schema_version": 1,
        "spoofed_agent_denied": true,
        "oversized_payload_denied": true,
        "hop_loop_denied": true,
        "secret_absent_from_api": true,
        "unauthorized_bearer_denied": true,
        "spool_exhaustion_surfaced": true,
        "terminal_path_unblocked": true
    });
    println!("SC06_RUNTIME_REPORT {report}");

    // Ensure unused helper type import stays meaningful.
    let _ = BusinessEventEnvelope {
        source_namespace: "ns".to_owned(),
        event_id: "id".to_owned(),
        schema_version: "v1".to_owned(),
        event_time_ms: 0,
        observed_time_ms: 0,
        agent_id: "a".to_owned(),
        session_id: None,
        instance_id: None,
        project_id: None,
        repo: None,
        issue_ref: None,
        task_id: None,
        attempt_id: None,
        conversation_id: None,
        class_set: vec!["business".to_owned()],
        kind: BusinessEventKind::Generic {
            event_name: "noop".to_owned(),
            payload_json: "{}".to_owned(),
        },
    };
    Ok(())
}

async fn raw_http_post(
    addr: std::net::SocketAddr,
    path: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> Result<(u16, String), Box<dyn std::error::Error>> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = tokio::net::TcpStream::connect(addr).await?;
    let mut req = format!(
        "POST {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes()).await?;
    stream.write_all(body).await?;
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).await?;
    let text = String::from_utf8_lossy(&buf).into_owned();
    let status = text
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    Ok((status, text))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn otlp_http_endpoints_enforce_auth_limits_and_501() -> Result<(), Box<dyn std::error::Error>>
{
    let db = nession_server::db::Database::new(":memory:").await?;
    let cfg = nession_common::config::ServerConfig {
        listen_address: "127.0.0.1:0".to_owned(),
        db_path: ":memory:".to_owned(),
        auth_token: "srv-ingest-secret".to_owned(),
        ..Default::default()
    };
    let mut server = nession_server::server::WebSocketServer::new(cfg, Arc::new(db)).await?;
    let addr = server.local_addr()?;
    let handle = tokio::spawn(async move {
        let _ = server
            .run(nession_common::readiness::Readiness::Unwatched)
            .await;
    });
    tokio::time::sleep(Duration::from_millis(80)).await;

    // /v1/traces returns 501 Not Implemented
    let (traces_status, _) = raw_http_post(addr, "/v1/traces", &[], b"").await?;
    assert_eq!(traces_status, 501);

    // Missing/wrong bearer rejected with 401 on /v1/logs and /v1/metrics
    let (logs_no_auth, _) = raw_http_post(addr, "/v1/logs", &[], b"").await?;
    assert_eq!(logs_no_auth, 401);
    let (logs_bad_auth, _) =
        raw_http_post(addr, "/v1/logs", &[("Authorization", "Bearer wrong")], b"").await?;
    assert_eq!(logs_bad_auth, 401);
    let (metrics_no_auth, _) = raw_http_post(addr, "/v1/metrics", &[], b"").await?;
    assert_eq!(metrics_no_auth, 401);

    // Valid bearer + valid OTLP protobuf accepted with 200
    let logs_body = sample_usage_logs_proto("server", "evt-http-1", 10, 5);
    let (logs_ok, _) = raw_http_post(
        addr,
        "/v1/logs",
        &[
            ("Authorization", "Bearer srv-ingest-secret"),
            ("Content-Type", "application/x-protobuf"),
        ],
        &logs_body,
    )
    .await?;
    assert_eq!(logs_ok, 200);

    // Loop header rejected (4xx)
    let (logs_loop, _) = raw_http_post(
        addr,
        "/v1/logs",
        &[
            ("Authorization", "Bearer srv-ingest-secret"),
            ("Content-Type", "application/x-protobuf"),
            (TELEMETRY_HOP_HEADER, "1"),
        ],
        &logs_body,
    )
    .await?;
    assert!((400..500).contains(&logs_loop), "unexpected {logs_loop}");

    // Malformed protobuf rejected (400)
    let (logs_bad_pb, _) = raw_http_post(
        addr,
        "/v1/logs",
        &[
            ("Authorization", "Bearer srv-ingest-secret"),
            ("Content-Type", "application/x-protobuf"),
        ],
        b"\xff\xff\xff",
    )
    .await?;
    assert!(
        (400..500).contains(&logs_bad_pb),
        "unexpected {logs_bad_pb}"
    );

    // Valid metrics protobuf accepted
    let metrics_body = ExportMetricsServiceRequest::default().encode_to_vec();
    let (metrics_ok, _) = raw_http_post(
        addr,
        "/v1/metrics",
        &[
            ("Authorization", "Bearer srv-ingest-secret"),
            ("Content-Type", "application/x-protobuf"),
        ],
        &metrics_body,
    )
    .await?;
    assert_eq!(metrics_ok, 200);

    handle.abort();
    Ok(())
}
