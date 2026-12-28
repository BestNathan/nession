//! `telemetry` v1 contracts — Unified OpenTelemetry Telemetry Capability
//! control-plane contracts (`#4851`).
//!
//! Server-served units:
//! - `server.telemetry.status`
//! - `server.telemetry.config.get`
//! - `server.telemetry.config.update`
//! - `server.telemetry.preview`
//! - `server.telemetry.test-destination`
//! - `server.telemetry.snapshot`
//! - `server.telemetry.history`
//!
//! Agent-served units (control/reconcile/snapshot over existing WS connection):
//! - `agent.telemetry.apply`
//! - `agent.telemetry.snapshot`
//! - `agent.telemetry.status`
//!
//! Security rule: NO raw credentials, tokens, or secret values ever appear in
//! any response type. Outbound OTLP data plane uses standard HTTP/protobuf, not
//! these management commands.

use serde::{Deserialize, Serialize};
use serde_json::Value;

// ── Common Redacted DTOs ────────────────────────────────────────────────

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetryClassInfo {
    pub id: String,
    pub display_name: String,
    pub description: String,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetryDestinationSummary {
    pub id: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sanitized_endpoint: Option<String>,
    pub queue_depth: u64,
    pub queue_high_water: u64,
    pub exported_batches: u64,
    pub exported_items: u64,
    pub dropped_items: u64,
    pub retry_count: u64,
    pub timeout_count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_failure_class: Option<String>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetryNodeSyncInfo {
    pub node_id: String,
    pub desired_revision: u64,
    pub applied_revision: u64,
    /// `applied` | `pending` | `offline` | `error` | `unsupported`
    pub sync_state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_applied_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_snapshot_at_ms: Option<i64>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetryRetentionInfo {
    pub ledger_count: u64,
    pub quarantine_count: u64,
    pub outbox_pending_count: u64,
    pub metric_snapshot_count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dedup_horizon_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purged_before_ms: Option<i64>,
    pub gap_count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_storage_error: Option<String>,
}

// ── server.telemetry.status ─────────────────────────────────────────────

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetryStatusPayload {}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetryStatusResponsePayload {
    pub enabled: bool,
    pub desired_revision: u64,
    pub applied_revision: u64,
    pub snapshot_quality: String,
    pub history_available: bool,
    pub ingest_mode: String,
    pub classes: Vec<TelemetryClassInfo>,
    pub destinations: Vec<TelemetryDestinationSummary>,
    pub nodes: Vec<TelemetryNodeSyncInfo>,
    pub retention: TelemetryRetentionInfo,
}

// ── server.telemetry.config.get ─────────────────────────────────────────

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetryConfigGetPayload {}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetryConfigGetResponsePayload {
    pub revision: u64,
    /// Credential-free serialized `TelemetryConfigDocument`.
    #[cfg_attr(feature = "codegen", ts(type = "unknown"))]
    pub document: Value,
    pub classes: Vec<TelemetryClassInfo>,
}

// ── server.telemetry.config.update ──────────────────────────────────────

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetrySecretUpdate {
    pub ref_id: String,
    pub scheme: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header_name: Option<String>,
    pub value: String,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetryConfigUpdatePayload {
    pub expected_revision: u64,
    #[cfg_attr(feature = "codegen", ts(type = "unknown"))]
    pub document: Value,
    /// Optional secret writes (write-only; never echoed back).
    #[serde(default)]
    pub secrets: Vec<TelemetrySecretUpdate>,
    /// Optional ingest policy mode update (`off` | `store_only` | `forward_only` | `store_and_forward`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ingest_mode: Option<String>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetryConfigUpdateResponsePayload {
    pub ok: bool,
    pub revision: u64,
    pub applied_revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default)]
    pub nodes: Vec<TelemetryNodeSyncInfo>,
    #[cfg_attr(feature = "codegen", ts(type = "unknown"))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<Value>,
}

// ── server.telemetry.preview ────────────────────────────────────────────

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetryPreviewPayload {
    #[cfg_attr(feature = "codegen", ts(type = "unknown"))]
    pub document: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy_id: Option<String>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetryPreviewResponsePayload {
    pub valid: bool,
    #[serde(default)]
    pub conflicts: Vec<String>,
    #[cfg_attr(feature = "codegen", ts(type = "unknown"))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<Value>,
    #[cfg_attr(feature = "codegen", ts(type = "unknown"))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub impact: Option<Value>,
}

// ── server.telemetry.test-destination ───────────────────────────────────

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetryTestDestinationPayload {
    pub destination_id: String,
    #[cfg_attr(feature = "codegen", ts(type = "unknown"))]
    pub destination: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_ref_id: Option<String>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetryTestDestinationResponsePayload {
    pub ok: bool,
    pub sanitized_endpoint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_code: Option<u16>,
    pub latency_ms: u64,
    pub message: String,
}

// ── server.telemetry.snapshot ───────────────────────────────────────────

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetrySnapshotPayload {
    /// Target node (`None` or `"server"` reads Server snapshot; otherwise relays to Agent).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetrySnapshotResponsePayload {
    pub node_id: String,
    /// `available` | `no_data` | `stale` | `disabled` | `offline` | `unsupported`
    pub quality: String,
    pub generation: u64,
    pub age_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collected_at_ms: Option<i64>,
    pub truncated: bool,
    #[cfg_attr(feature = "codegen", ts(type = "unknown"))]
    pub metrics: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

// ── server.telemetry.history ────────────────────────────────────────────

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetryHistoryPayload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetryHistoryResponsePayload {
    pub history_available: bool,
    #[cfg_attr(feature = "codegen", ts(type = "unknown"))]
    pub events: Value,
    #[cfg_attr(feature = "codegen", ts(type = "unknown"))]
    pub usage_summary: Value,
    pub retention: TelemetryRetentionInfo,
}

// ── agent.telemetry.apply ───────────────────────────────────────────────

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentTelemetryApplyPayload {
    pub revision: u64,
    #[cfg_attr(feature = "codegen", ts(type = "unknown"))]
    pub document: Value,
    #[serde(default)]
    pub self_endpoints: Vec<String>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentTelemetryApplyResponsePayload {
    pub ok: bool,
    pub applied_revision: u64,
    pub plan_generation: u64,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
}

// ── agent.telemetry.snapshot ────────────────────────────────────────────

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentTelemetrySnapshotPayload {}

// ── agent.telemetry.status ──────────────────────────────────────────────

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentTelemetryStatusPayload {}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentTelemetryStatusResponsePayload {
    pub enabled: bool,
    pub applied_revision: u64,
    pub plan_generation: u64,
    pub snapshot_quality: String,
    pub scopes: Vec<String>,
    pub destinations: Vec<TelemetryDestinationSummary>,
}
