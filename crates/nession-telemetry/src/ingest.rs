//! Protected standard OTLP HTTP/protobuf receiver pipeline (`#4851`):
//! - `/v1/logs` and `/v1/metrics` (with `/v1/traces` explicitly rejected when disabled)
//! - Bounded payload size and zip-bomb-safe gzip decompression
//! - Sender-to-authenticated-`agent_id` binding (rejects spoofed resource identity)
//! - Loop prevention via `X-Nession-Telemetry-Hop` header
//! - Server-owned ingest policy (`Off`, `StoreOnly`, `ForwardOnly`, `StoreAndForward`)
//! - Atomic commit-before-ACK into `TelemetryStore`

use std::collections::BTreeMap;
use std::io::Read as _;

use flate2::read::GzDecoder;
use opentelemetry_proto::tonic::collector::logs::v1::{
    ExportLogsServiceRequest, ExportLogsServiceResponse,
};
use opentelemetry_proto::tonic::collector::metrics::v1::{
    ExportMetricsServiceRequest, ExportMetricsServiceResponse,
};
use opentelemetry_proto::tonic::common::v1::any_value::Value as ProtoAnyValue;
use opentelemetry_proto::tonic::common::v1::KeyValue as ProtoKeyValue;
use prost::Message as _;
use serde::{Deserialize, Serialize};

use crate::error::TelemetryError;
use crate::store::{BusinessEventEnvelope, BusinessEventKind, IngestCommitSummary, TelemetryStore};

/// Header injected by Server forwarders to detect and reject relay loops.
pub const TELEMETRY_HOP_HEADER: &str = "x-nession-telemetry-hop";

/// Server-owned ingest routing mode (never controlled by sender).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IngestMode {
    #[default]
    Off,
    StoreOnly,
    ForwardOnly,
    StoreAndForward,
}

impl IngestMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::StoreOnly => "store_only",
            Self::ForwardOnly => "forward_only",
            Self::StoreAndForward => "store_and_forward",
        }
    }
}

/// Limits enforced at the protected OTLP HTTP ingress boundary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IngestPolicy {
    pub mode: IngestMode,
    pub max_raw_body_bytes: usize,
    pub max_decompressed_bytes: usize,
    pub max_records_per_batch: usize,
    pub allow_traces: bool,
    pub max_metric_snapshots: usize,
    /// Configured external forwarding sink IDs (only used when mode is
    /// `ForwardOnly` or `StoreAndForward`).
    pub forward_sink_ids: Vec<String>,
}

impl Default for IngestPolicy {
    fn default() -> Self {
        Self {
            mode: IngestMode::StoreOnly,
            max_raw_body_bytes: 2 * 1024 * 1024,
            max_decompressed_bytes: 8 * 1024 * 1024,
            max_records_per_batch: 2_000,
            allow_traces: false,
            max_metric_snapshots: 5_000,
            forward_sink_ids: Vec::new(),
        }
    }
}

/// Authenticated sender identity bound at the HTTP auth layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthenticatedSender {
    pub agent_id: String,
    pub is_local_server: bool,
}

/// Structured HTTP outcome returned by the ingest pipeline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IngestHttpResponse {
    pub status_code: u16,
    pub content_type: &'static str,
    pub body: Vec<u8>,
    pub summary: IngestCommitSummary,
}

/// Validate and decode a bounded, optionally gzip-compressed OTLP body.
pub fn decode_bounded_body(
    raw: &[u8],
    content_encoding: Option<&str>,
    max_raw: usize,
    max_decompressed: usize,
) -> Result<Vec<u8>, TelemetryError> {
    if raw.len() > max_raw {
        return Err(TelemetryError::PayloadTooLarge {
            actual: raw.len(),
            max: max_raw,
        });
    }
    let encoding = content_encoding.unwrap_or("").trim().to_ascii_lowercase();
    if encoding.is_empty() || encoding == "identity" {
        return Ok(raw.to_vec());
    }
    if encoding != "gzip" {
        return Err(TelemetryError::InvalidIngestPayload(format!(
            "unsupported content-encoding '{encoding}'"
        )));
    }
    let decoder = GzDecoder::new(raw);
    let mut limited = decoder.take(u64::try_from(max_decompressed).unwrap_or(u64::MAX) + 1);
    let mut out = Vec::new();
    limited.read_to_end(&mut out).map_err(|err| {
        TelemetryError::InvalidIngestPayload(format!("gzip decode failed: {err}"))
    })?;
    if out.len() > max_decompressed {
        return Err(TelemetryError::PayloadTooLarge {
            actual: out.len(),
            max: max_decompressed,
        });
    }
    Ok(out)
}

/// Process a protected standard OTLP `/v1/logs` HTTP/protobuf request.
pub fn ingest_otlp_logs(
    store: &TelemetryStore,
    policy: &IngestPolicy,
    sender: &AuthenticatedSender,
    raw_body: &[u8],
    content_encoding: Option<&str>,
    hop_header: Option<&str>,
) -> Result<IngestHttpResponse, TelemetryError> {
    if hop_header.is_some_and(|h| !h.trim().is_empty()) {
        return Err(TelemetryError::RouteLoopDetected {
            destination: "server-otlp-ingest".to_owned(),
            reason: "forwarded telemetry batch looped back to Server ingest".to_owned(),
        });
    }

    let decoded = decode_bounded_body(
        raw_body,
        content_encoding,
        policy.max_raw_body_bytes,
        policy.max_decompressed_bytes,
    )?;
    let req = ExportLogsServiceRequest::decode(decoded.as_slice()).map_err(|err| {
        TelemetryError::InvalidIngestPayload(format!("invalid OTLP logs protobuf: {err}"))
    })?;

    let mut events = Vec::new();
    for rl in &req.resource_logs {
        let res_attrs = attrs_to_map(
            rl.resource
                .as_ref()
                .map(|r| r.attributes.as_slice())
                .unwrap_or(&[]),
        );
        verify_sender_identity(sender, &res_attrs)?;
        let agent_id = sender.agent_id.clone();

        for sl in &rl.scope_logs {
            let scope_attrs = attrs_to_map(
                sl.scope
                    .as_ref()
                    .map(|s| s.attributes.as_slice())
                    .unwrap_or(&[]),
            );
            let classes: Vec<String> = scope_attrs
                .get("nession.telemetry.classes")
                .map(|csv| {
                    csv.split(',')
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_else(|| vec!["business".to_owned()]);
            let scope_name = sl
                .scope
                .as_ref()
                .map(|s| s.name.as_str())
                .unwrap_or("nession.unknown");

            for lr in &sl.log_records {
                if events.len() >= policy.max_records_per_batch {
                    return Err(TelemetryError::PayloadTooLarge {
                        actual: events.len() + 1,
                        max: policy.max_records_per_batch,
                    });
                }
                let attrs = attrs_to_map(&lr.attributes);
                let event_time_ms = i64::try_from(lr.time_unix_nano / 1_000_000).unwrap_or(0);
                let observed_time_ms =
                    i64::try_from(lr.observed_time_unix_nano / 1_000_000).unwrap_or(event_time_ms);

                let source_namespace = attrs
                    .get("nession.source.namespace")
                    .cloned()
                    .unwrap_or_else(|| scope_name.to_owned());
                let event_id = attrs
                    .get("nession.event.id")
                    .cloned()
                    .unwrap_or_else(|| format!("{agent_id}:{event_time_ms}:{}", events.len()));
                let schema_version = attrs
                    .get("nession.schema.version")
                    .cloned()
                    .unwrap_or_else(|| "v1".to_owned());

                let kind = parse_event_kind(&attrs, lr.body.as_ref().and_then(proto_val_to_string));

                events.push(BusinessEventEnvelope {
                    source_namespace,
                    event_id,
                    schema_version,
                    event_time_ms,
                    observed_time_ms,
                    agent_id: agent_id.clone(),
                    session_id: attrs.get("nession.session.id").cloned(),
                    instance_id: attrs.get("nession.session.instance_id").cloned(),
                    project_id: attrs.get("nession.project.id").cloned(),
                    repo: attrs.get("nession.repo").cloned(),
                    issue_ref: attrs.get("nession.issue.ref").cloned(),
                    task_id: attrs.get("nession.task.id").cloned(),
                    attempt_id: attrs.get("nession.attempt.id").cloned(),
                    conversation_id: attrs.get("nession.conversation.id").cloned(),
                    class_set: classes.clone(),
                    kind,
                });
            }
        }
    }

    let (store_events, forward_sinks) = build_dispatch(policy, "logs", &decoded);
    let summary = match policy.mode {
        IngestMode::Off => IngestCommitSummary::default(),
        _ => store.commit_ingest_batch(store_events, &events, &forward_sinks)?,
    };

    let resp = ExportLogsServiceResponse {
        partial_success: None,
    };
    Ok(IngestHttpResponse {
        status_code: 200,
        content_type: "application/x-protobuf",
        body: resp.encode_to_vec(),
        summary,
    })
}

/// Process a protected standard OTLP `/v1/metrics` HTTP/protobuf request.
pub fn ingest_otlp_metrics(
    store: &TelemetryStore,
    policy: &IngestPolicy,
    sender: &AuthenticatedSender,
    raw_body: &[u8],
    content_encoding: Option<&str>,
    hop_header: Option<&str>,
) -> Result<IngestHttpResponse, TelemetryError> {
    if hop_header.is_some_and(|h| !h.trim().is_empty()) {
        return Err(TelemetryError::RouteLoopDetected {
            destination: "server-otlp-ingest".to_owned(),
            reason: "forwarded telemetry batch looped back to Server ingest".to_owned(),
        });
    }

    let decoded = decode_bounded_body(
        raw_body,
        content_encoding,
        policy.max_raw_body_bytes,
        policy.max_decompressed_bytes,
    )?;
    let req = ExportMetricsServiceRequest::decode(decoded.as_slice()).map_err(|err| {
        TelemetryError::InvalidIngestPayload(format!("invalid OTLP metrics protobuf: {err}"))
    })?;

    let mut total_metrics = 0u64;
    for rm in &req.resource_metrics {
        let res_attrs = attrs_to_map(
            rm.resource
                .as_ref()
                .map(|r| r.attributes.as_slice())
                .unwrap_or(&[]),
        );
        verify_sender_identity(sender, &res_attrs)?;
        for sm in &rm.scope_metrics {
            total_metrics = total_metrics.saturating_add(sm.metrics.len() as u64);
        }
    }

    let (store_here, forward_sinks) = build_dispatch(policy, "metrics", &decoded);
    let mut summary = IngestCommitSummary::default();

    if store_here && total_metrics > 0 {
        let snapshot_json = serde_json::json!({
            "node_id": sender.agent_id,
            "metric_count": total_metrics,
            "resource_metrics_count": req.resource_metrics.len(),
        })
        .to_string();
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .and_then(|d| i64::try_from(d.as_millis()).ok())
            .unwrap_or(0);
        store.store_metric_snapshot(
            &sender.agent_id,
            now_ms,
            1,
            &snapshot_json,
            policy.max_metric_snapshots,
        )?;
        summary.inserted = total_metrics;
    }

    if !forward_sinks.is_empty() {
        let outbox_summary = store.commit_ingest_batch(false, &[], &forward_sinks)?;
        summary.outbox_enqueued = outbox_summary.outbox_enqueued;
    }

    let resp = ExportMetricsServiceResponse {
        partial_success: None,
    };
    Ok(IngestHttpResponse {
        status_code: 200,
        content_type: "application/x-protobuf",
        body: resp.encode_to_vec(),
        summary,
    })
}

/// Process a local in-process Server business event using the exact same
/// validated ingest and atomic commit pipeline (no loopback HTTP).
pub fn ingest_local_events(
    store: &TelemetryStore,
    policy: &IngestPolicy,
    events: &[BusinessEventEnvelope],
) -> Result<IngestCommitSummary, TelemetryError> {
    if policy.mode == IngestMode::Off {
        return Ok(IngestCommitSummary::default());
    }
    let store_events = matches!(
        policy.mode,
        IngestMode::StoreOnly | IngestMode::StoreAndForward
    );
    let forward_sinks = if matches!(
        policy.mode,
        IngestMode::ForwardOnly | IngestMode::StoreAndForward
    ) {
        let payload = serde_json::to_vec(events)
            .map_err(|err| TelemetryError::Storage(format!("encode local forward batch: {err}")))?;
        policy
            .forward_sink_ids
            .iter()
            .map(|sink| (sink.clone(), "logs".to_owned(), payload.clone()))
            .collect()
    } else {
        Vec::new()
    };
    store.commit_ingest_batch(store_events, events, &forward_sinks)
}

fn build_dispatch(
    policy: &IngestPolicy,
    signal: &str,
    payload: &[u8],
) -> (bool, Vec<(String, String, Vec<u8>)>) {
    let store_here = matches!(
        policy.mode,
        IngestMode::StoreOnly | IngestMode::StoreAndForward
    );
    let forward_sinks = if matches!(
        policy.mode,
        IngestMode::ForwardOnly | IngestMode::StoreAndForward
    ) {
        policy
            .forward_sink_ids
            .iter()
            .map(|sink| (sink.clone(), signal.to_owned(), payload.to_vec()))
            .collect()
    } else {
        Vec::new()
    };
    (store_here, forward_sinks)
}

fn verify_sender_identity(
    sender: &AuthenticatedSender,
    resource_attrs: &BTreeMap<String, String>,
) -> Result<(), TelemetryError> {
    if sender.is_local_server {
        return Ok(());
    }
    for key in ["nession.agent.id", "nession.node.id"] {
        if let Some(claimed) = resource_attrs.get(key) {
            if !claimed.is_empty() && claimed != &sender.agent_id {
                return Err(TelemetryError::ForbiddenSender(format!(
                    "authenticated agent '{}' attempted to spoof {key}='{claimed}'",
                    sender.agent_id
                )));
            }
        }
    }
    Ok(())
}

fn attrs_to_map(attrs: &[ProtoKeyValue]) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for kv in attrs {
        if let Some(val) = kv.value.as_ref().and_then(proto_val_to_string) {
            map.insert(kv.key.clone(), val);
        }
    }
    map
}

fn proto_val_to_string(v: &opentelemetry_proto::tonic::common::v1::AnyValue) -> Option<String> {
    match v.value.as_ref()? {
        ProtoAnyValue::StringValue(s) => Some(s.clone()),
        ProtoAnyValue::IntValue(i) => Some(i.to_string()),
        ProtoAnyValue::DoubleValue(d) => Some(d.to_string()),
        ProtoAnyValue::BoolValue(b) => Some(b.to_string()),
        _ => None,
    }
}

fn parse_event_kind(attrs: &BTreeMap<String, String>, body: Option<String>) -> BusinessEventKind {
    if let Some(provider) = attrs.get("nession.usage.provider") {
        return BusinessEventKind::UsageRecord {
            provider: provider.clone(),
            model: attrs.get("nession.usage.model").cloned(),
            client: attrs.get("nession.usage.client").cloned(),
            input_tokens: attrs
                .get("nession.usage.input_tokens")
                .and_then(|v| v.parse().ok()),
            output_tokens: attrs
                .get("nession.usage.output_tokens")
                .and_then(|v| v.parse().ok()),
            cache_read_tokens: attrs
                .get("nession.usage.cache_read_tokens")
                .and_then(|v| v.parse().ok()),
            cache_write_tokens: attrs
                .get("nession.usage.cache_write_tokens")
                .and_then(|v| v.parse().ok()),
            reasoning_tokens: attrs
                .get("nession.usage.reasoning_tokens")
                .and_then(|v| v.parse().ok()),
            is_subagent: attrs
                .get("nession.usage.is_subagent")
                .is_some_and(|v| v == "true" || v == "1"),
            coverage_status: attrs
                .get("nession.usage.coverage_status")
                .cloned()
                .unwrap_or_else(|| "supported".to_owned()),
        };
    }
    BusinessEventKind::Generic {
        event_name: attrs
            .get("nession.event.name")
            .cloned()
            .unwrap_or_else(|| "business.event".to_owned()),
        payload_json: body.unwrap_or_else(|| "{}".to_owned()),
    }
}
