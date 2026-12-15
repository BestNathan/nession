#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
//! #4505 SC-01. Keep this composition test in its own executable because
//! Server integration tests emit into the same process-wide WS metric sink.

use std::time::{Duration, Instant};

use nession_agent::config::AgentConfig;
use nession_agent::git_telemetry::RuntimeGitTelemetry;
use nession_agent::runtime::AgentTelemetry;
use nession_common::config::ServerConfig;
use nession_runtime::metrics::{
    self, Domain, Labels, MetricsIdentity, PeerKind, ResultKind, RuntimeKind, TransportKind,
};
use nession_runtime::telemetry_sink::emit_ws_request_correlated_signal;
use nession_server::runtime::ServerTelemetry;
use nession_telemetry::{
    SecretString, ShutdownDisposition, SnapshotMetricData, SnapshotQuality, TelemetryRuntimeConfig,
};

#[tokio::test]
async fn sc01_server_and_agent_composition_disabled_enabled_redaction_and_unavailable_bounds() {
    // 1. Server disabled by default: zero workers, WS sink NOT installed.
    let server_cfg = ServerConfig {
        listen_address: "127.0.0.1:0".to_string(),
        ..Default::default()
    };
    server_cfg.validate().expect("default server config valid");
    assert!(!server_cfg.telemetry.enabled);

    let disabled_server = ServerTelemetry::init(&server_cfg).expect("server disabled init");
    assert!(!disabled_server.is_enabled());
    assert!(
        !metrics::enabled(),
        "WS metric sink must remain uninstalled when telemetry is disabled"
    );
    assert!(disabled_server.handle().status().destinations.is_empty());
    assert_eq!(
        disabled_server.handle().snapshot().quality,
        SnapshotQuality::Disabled
    );
    assert_eq!(
        disabled_server.shutdown().await,
        ShutdownDisposition::Disabled
    );

    // 2. Agent disabled by default: zero workers, WS sink NOT installed.
    let agent_cfg = AgentConfig::default();
    agent_cfg.validate().expect("default agent config valid");
    assert!(!agent_cfg.telemetry.enabled);

    let disabled_agent =
        AgentTelemetry::init(&agent_cfg, Some("agent-disabled".to_string())).expect("agent init");
    assert!(!disabled_agent.is_enabled());
    assert!(!metrics::enabled());
    assert!(disabled_agent.handle().status().destinations.is_empty());
    assert_eq!(
        disabled_agent.shutdown().await,
        ShutdownDisposition::Disabled
    );

    // 3. Enabled Server composition with redacted auth + unavailable loopback endpoint.
    let closed_listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    let unavailable_addr = closed_listener.local_addr().expect("local addr");
    drop(closed_listener);

    let secret_token = "nession-sc01-secret-bearer-token-99999";
    let enabled_server_cfg = ServerConfig {
        listen_address: "127.0.0.1:0".to_string(),
        telemetry: TelemetryRuntimeConfig {
            enabled: true,
            endpoint: Some(format!("http://{unavailable_addr}")),
            allow_insecure_loopback: true,
            auth_bearer_token: Some(SecretString::new(secret_token)),
            export_interval_ms: Some(150),
            export_timeout_ms: Some(50),
            queue_capacity: Some(8),
            max_batch_count: Some(4),
            max_retries: Some(1),
            retry_initial_backoff_ms: Some(20),
            retry_max_backoff_ms: Some(40),
            max_retry_age_ms: Some(100),
            shutdown_deadline_ms: Some(400),
            ..Default::default()
        },
        ..Default::default()
    };
    enabled_server_cfg
        .validate()
        .expect("enabled server config valid");

    // Redaction check on Debug, Serialize, redacted_summary, and TelemetryStatus.
    let cfg_debug = format!("{:?}", enabled_server_cfg.telemetry);
    assert!(!cfg_debug.contains(secret_token));
    assert!(cfg_debug.contains("[REDACTED]"));
    let summary_json =
        serde_json::to_string(&enabled_server_cfg.telemetry.redacted_summary()).expect("json");
    assert!(!summary_json.contains(secret_token));
    assert!(summary_json.contains("\"auth_configured\":true"));

    let server_tel = ServerTelemetry::init(&enabled_server_cfg).expect("server enabled init");
    assert!(server_tel.is_enabled());
    assert!(
        metrics::enabled(),
        "WS metric sink must be installed when telemetry is enabled"
    );
    let status_json = serde_json::to_string(&server_tel.handle().status()).expect("status json");
    assert!(!status_json.contains(secret_token));

    // Emit metrics through canonical nession_runtime::metrics and verify they appear
    // directly in the shared SDK snapshot (no alternate metric registry).
    let identity =
        MetricsIdentity::new(RuntimeKind::Server, PeerKind::Browser, TransportKind::Plain);
    for _ in 0..32 {
        metrics::counter(
            "ws_connection_attempts",
            Labels::new().identity(identity).domain(Domain::Lifecycle),
        );
        metrics::record(
            "ws_request_duration",
            Labels::new()
                .identity(identity)
                .domain(Domain::Request)
                .result(ResultKind::Completed),
            12.5,
        );
        let _ = emit_ws_request_correlated_signal(
            server_tel.handle(),
            RuntimeKind::Server,
            Domain::Request,
            ResultKind::Completed,
            12.5,
        );
    }

    let snap = server_tel.handle().snapshot();
    assert_eq!(snap.quality, SnapshotQuality::Available);
    let attempts = snap
        .metrics
        .iter()
        .find(|m| m.name == "ws_connection_attempts")
        .expect("ws_connection_attempts present in shared SDK snapshot");
    assert_eq!(attempts.scope, "nession.ws.runtime");
    match &attempts.data {
        SnapshotMetricData::Sum { points, .. } => {
            let total: f64 = points.iter().map(|p| p.value).sum();
            assert!((total - 32.0).abs() < 1e-6, "expected 32, got {total}");
        }
        other => panic!("expected sum counter, got {other:?}"),
    }

    // Queue/retry/shutdown bounds must hold against the unavailable endpoint.
    // The destination runs one bounded channel for logs and one for traces,
    // each capped at `queue_capacity` (8), so combined high-water is bounded
    // by `2 * queue_capacity` (16) even under a 64-item burst.
    let status = server_tel.handle().status();
    assert_eq!(status.destinations.len(), 1);
    assert!(
        status.destinations[0].queue_high_water <= 16,
        "queue_high_water {} exceeded combined channel bound 16",
        status.destinations[0].queue_high_water
    );

    let shutdown_start = Instant::now();
    let disposition = server_tel.shutdown().await;
    assert!(
        shutdown_start.elapsed() < Duration::from_secs(2),
        "shutdown against unavailable endpoint took too long: {:?}",
        shutdown_start.elapsed()
    );
    assert!(
        matches!(
            disposition,
            ShutdownDisposition::Completed | ShutdownDisposition::TimedOut
        ),
        "unexpected disposition: {disposition:?}"
    );
    assert!(
        !metrics::enabled(),
        "WS metric sink must be uninstalled after ServerTelemetry shutdown"
    );

    // 4. Enabled Agent composition: WS + Git/GitHub share the single process SDK.
    let enabled_agent_cfg = AgentConfig {
        telemetry: TelemetryRuntimeConfig {
            enabled: true,
            local_snapshot: true,
            endpoint: None, // Local-snapshot-only mode (no external network egress)
            ..Default::default()
        },
        ..Default::default()
    };
    enabled_agent_cfg
        .validate()
        .expect("enabled agent config valid");

    let agent_tel = AgentTelemetry::init(&enabled_agent_cfg, Some("agent-sc01".to_string()))
        .expect("agent enabled init");
    assert!(agent_tel.is_enabled());
    assert!(metrics::enabled());

    let _git_adapter =
        RuntimeGitTelemetry::with_telemetry(agent_tel.handle()).expect("git adapter init");
    // Verify the single Agent Telemetry handle owns both WS and Git scopes without
    // introducing a second provider or registry.
    let git_meter = agent_tel
        .handle()
        .meter("nession.git.capability")
        .expect("git scope registered on Agent Telemetry");
    git_meter
        .u64_counter("nession_git_requests_total")
        .with_unit("1")
        .build()
        .add(1, &[]);
    metrics::counter(
        "ws_connection_attempts",
        Labels::new()
            .runtime(RuntimeKind::AgentCentral)
            .peer(PeerKind::Agent)
            .transport(TransportKind::Plain),
    );

    let agent_snap = agent_tel.handle().snapshot();
    assert!(agent_snap
        .metrics
        .iter()
        .any(|m| m.name == "ws_connection_attempts" && m.scope == "nession.ws.runtime"));
    assert!(agent_snap
        .metrics
        .iter()
        .any(|m| m.name == "nession_git_requests_total" && m.scope == "nession.git.capability"));

    assert_eq!(agent_tel.shutdown().await, ShutdownDisposition::Completed);
    assert!(!metrics::enabled());
}
