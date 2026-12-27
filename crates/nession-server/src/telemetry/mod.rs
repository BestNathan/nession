//! Server-owned Telemetry Capability controller (`#4851`):
//! - Owns the process `Telemetry` handle (dynamic hot-swap capable)
//! - Owns the dedicated SQLite `TelemetryStore` (`<db_dir>/telemetry.db`)
//! - Stores write-only destination credentials (never returned or logged)
//! - Enforces protected OTLP HTTP/protobuf `/v1/logs`, `/v1/metrics`, `/v1/traces`
//! - Reconciles desired config revisions to online Agents and marks offline Agents `pending`

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use nession_telemetry::{
    builtin_classes, ingest_otlp_logs, ingest_otlp_metrics, policy_change_impact,
    test_otlp_destination, validate_delete_destination, validate_delete_policy, validate_document,
    AuthMaterial, AuthenticatedSender, CompiledPlan, DeploymentEnvironment, DestinationId,
    DestinationProbeResult, DestinationSpecKind, IngestMode, IngestPolicy, NodeSyncRecord,
    OtlpDestinationSpec, PolicyId, ResourceConfig, RoutePlanPreview, ScopeSpec, SecretString,
    ServiceRole, SnapshotQuality, Telemetry, TelemetryBuilder, TelemetryClass, TelemetryConfig,
    TelemetryConfigDocument, TelemetryError, TelemetryStore,
};
use serde_json::{json, Value};

use nession_protocol::contracts::telemetry::v1::{
    TelemetryClassInfo, TelemetryDestinationSummary, TelemetryNodeSyncInfo, TelemetryRetentionInfo,
    TelemetrySecretUpdate, TelemetrySnapshotResponsePayload, TelemetryStatusResponsePayload,
};

/// Server-owned telemetry control and data-plane coordinator.
pub struct ServerTelemetryController {
    telemetry: Telemetry,
    store: TelemetryStore,
    scopes: Vec<ScopeSpec>,
    ingest_policy: RwLock<IngestPolicy>,
    self_endpoints: RwLock<Vec<String>>,
    ingest_tokens: RwLock<Vec<String>>,
    ws_sink: std::sync::Mutex<Option<nession_runtime::telemetry_sink::TelemetrySinkGuard>>,
}

impl ServerTelemetryController {
    /// Open using an existing process-owned [`Telemetry`] handle and a dedicated
    /// SQLite store beside `db_path`.
    pub fn open(
        telemetry: Telemetry,
        db_path: &str,
        scopes: Vec<ScopeSpec>,
        ingest_tokens: Vec<String>,
    ) -> anyhow::Result<Self> {
        let store = open_telemetry_store_beside(db_path)?;
        Ok(Self {
            telemetry,
            store,
            scopes,
            ingest_policy: RwLock::new(IngestPolicy::default()),
            self_endpoints: RwLock::new(Vec::new()),
            ingest_tokens: RwLock::new(ingest_tokens),
            ws_sink: std::sync::Mutex::new(None),
        })
    }

    /// Construct a default disabled controller (e.g., for unit/integration tests
    /// that open `WebSocketServer::new` directly).
    pub fn open_default(db_path: &str) -> anyhow::Result<Self> {
        let scopes = vec![nession_runtime::telemetry_sink::ws_runtime_scope_spec()];
        let telemetry = TelemetryBuilder::new(
            ResourceConfig::new(
                ServiceRole::Server,
                env!("CARGO_PKG_VERSION"),
                DeploymentEnvironment::Development,
            ),
            TelemetryConfig::disabled(),
        )
        .with_scopes(scopes.clone())
        .build()?;
        Self::open(telemetry, db_path, scopes, Vec::new())
    }

    pub fn telemetry(&self) -> &Telemetry {
        &self.telemetry
    }

    pub fn store(&self) -> &TelemetryStore {
        &self.store
    }

    pub fn set_self_endpoints(&self, endpoints: Vec<String>) {
        if let Ok(mut guard) = self.self_endpoints.write() {
            *guard = endpoints;
        }
    }

    pub fn self_endpoints(&self) -> Vec<String> {
        self.self_endpoints
            .read()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn ingest_policy(&self) -> IngestPolicy {
        self.ingest_policy
            .read()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn set_ingest_mode(&self, mode_str: &str) -> Result<IngestMode, TelemetryError> {
        let mode = match mode_str {
            "off" => IngestMode::Off,
            "store_only" => IngestMode::StoreOnly,
            "forward_only" => IngestMode::ForwardOnly,
            "store_and_forward" => IngestMode::StoreAndForward,
            other => {
                return Err(TelemetryError::InvalidPolicy {
                    class: "ingest".to_owned(),
                    reason: format!("unsupported ingest mode '{other}'"),
                });
            }
        };
        if let Ok(mut guard) = self.ingest_policy.write() {
            guard.mode = mode;
        }
        Ok(mode)
    }

    pub fn verify_ingest_bearer(&self, auth_header: Option<&str>) -> bool {
        let tokens = match self.ingest_tokens.read() {
            Ok(g) => g.clone(),
            Err(_) => return false,
        };
        if tokens.is_empty() {
            return false;
        }
        let Some(raw) = auth_header else {
            return false;
        };
        let presented = raw
            .strip_prefix("Bearer ")
            .or_else(|| raw.strip_prefix("bearer "))
            .unwrap_or("")
            .trim();
        if presented.is_empty() {
            return false;
        }
        tokens.iter().any(|expected| {
            !expected.is_empty() && constant_time_eq(expected.as_bytes(), presented.as_bytes())
        })
    }

    pub fn classes_dto(&self) -> Vec<TelemetryClassInfo> {
        builtin_classes()
            .into_iter()
            .map(|c| TelemetryClassInfo {
                id: c.id,
                display_name: c.display_name,
                description: c.description,
            })
            .collect()
    }

    pub fn retention_dto(&self) -> TelemetryRetentionInfo {
        match self.store.retention_status() {
            Ok(r) => TelemetryRetentionInfo {
                ledger_count: r.ledger_count,
                quarantine_count: r.quarantine_count,
                outbox_pending_count: r.outbox_pending_count,
                metric_snapshot_count: r.metric_snapshot_count,
                dedup_horizon_ms: r.dedup_horizon_ms,
                purged_before_ms: r.purged_before_ms,
                gap_count: r.gap_count,
                last_storage_error: r.last_storage_error,
            },
            Err(err) => TelemetryRetentionInfo {
                ledger_count: 0,
                quarantine_count: 0,
                outbox_pending_count: 0,
                metric_snapshot_count: 0,
                dedup_horizon_ms: None,
                purged_before_ms: None,
                gap_count: 0,
                last_storage_error: Some(err.to_string()),
            },
        }
    }

    pub fn nodes_dto(&self) -> Vec<TelemetryNodeSyncInfo> {
        self.store
            .list_node_sync()
            .unwrap_or_default()
            .into_iter()
            .map(node_sync_to_dto)
            .collect()
    }

    pub fn status_dto(&self) -> TelemetryStatusResponsePayload {
        let status = self.telemetry.status();
        let doc = self.store.load_config().unwrap_or_default();
        let retention = self.retention_dto();
        let destinations = status
            .destinations
            .into_iter()
            .map(|d| TelemetryDestinationSummary {
                id: d.id.to_string(),
                kind: d.kind,
                sanitized_endpoint: d.sanitized_endpoint,
                queue_depth: u64::try_from(d.queue_depth).unwrap_or(0),
                queue_high_water: u64::try_from(d.queue_high_water).unwrap_or(0),
                exported_batches: d.exported_batches,
                exported_items: d.exported_items,
                dropped_items: d.dropped_items,
                retry_count: d.retry_count,
                timeout_count: d.timeout_count,
                last_failure_class: d
                    .last_failure_class
                    .map(|f| format!("{f:?}").to_lowercase()),
            })
            .collect();

        TelemetryStatusResponsePayload {
            enabled: status.enabled,
            desired_revision: doc.revision,
            applied_revision: self.telemetry.applied_revision(),
            snapshot_quality: snapshot_quality_str(status.local_snapshot.quality).to_owned(),
            history_available: true,
            ingest_mode: self.ingest_policy().mode.as_str().to_owned(),
            classes: self.classes_dto(),
            destinations,
            nodes: self.nodes_dto(),
            retention,
        }
    }

    pub fn load_config_doc(&self) -> Result<TelemetryConfigDocument, TelemetryError> {
        self.store.load_config()
    }

    pub async fn apply_config_update(
        &self,
        expected_revision: u64,
        doc: TelemetryConfigDocument,
        secrets: &[TelemetrySecretUpdate],
        ingest_mode: Option<&str>,
    ) -> Result<(u64, RoutePlanPreview), TelemetryError> {
        let self_eps = self.self_endpoints();
        let prev_doc = self.store.load_config()?;

        // Check deletion guards for any removed policy or destination.
        for old_pid in prev_doc.policies.keys() {
            if !doc.policies.contains_key(old_pid) {
                validate_delete_policy(&doc, old_pid)?;
            }
        }
        for old_did in prev_doc.destinations.keys() {
            if !doc.destinations.contains_key(old_did) {
                validate_delete_destination(&doc, old_did)?;
            }
        }

        validate_document(&doc, &self_eps)?;
        let compiled = CompiledPlan::compile_for_node(&doc, "server", &self.scopes, &self_eps)?;
        let preview = compiled.preview.clone();

        if let Some(mode) = ingest_mode {
            let _ = self.set_ingest_mode(mode)?;
        }

        // Persist write-only secrets before swap (never returned in any API).
        for s in secrets {
            if s.ref_id.trim().is_empty() || s.value.trim().is_empty() {
                continue;
            }
            self.store
                .put_secret_ref(&s.ref_id, &s.scheme, s.header_name.as_deref(), &s.value)?;
        }

        let new_rev = self.store.save_config_cas(expected_revision, &doc)?;
        let applied = self.telemetry.apply_plan(new_rev, compiled).await?;
        if applied.enabled && !nession_runtime::metrics::enabled() {
            if let Ok(mut guard) = self.ws_sink.lock() {
                if guard.is_none() {
                    if let Ok(installed) =
                        nession_runtime::telemetry_sink::install_telemetry(&self.telemetry)
                    {
                        *guard = installed;
                    }
                }
            }
        }
        // Keep ingest_policy.forward_sink_ids synchronized with configured OTLP destinations.
        let forward_ids: Vec<String> = doc
            .destinations
            .iter()
            .filter_map(|(id, spec)| match &spec.kind {
                DestinationSpecKind::OtlpHttp(_) => Some(id.to_string()),
                _ => None,
            })
            .collect();
        if let Ok(mut policy) = self.ingest_policy.write() {
            policy.forward_sink_ids = forward_ids;
        }
        let now = now_ms();
        let _ = self.store.upsert_node_sync(&NodeSyncRecord {
            node_id: "server".to_owned(),
            desired_revision: new_rev,
            applied_revision: applied.applied_revision,
            sync_state: "applied".to_owned(),
            last_error: None,
            last_applied_at_ms: Some(now),
            last_snapshot_at_ms: None,
        });
        Ok((new_rev, preview))
    }

    pub fn preview_document(
        &self,
        doc: &TelemetryConfigDocument,
        node_id: Option<&str>,
        policy_id: Option<&str>,
        known_nodes: &[String],
    ) -> (bool, Vec<String>, Option<Value>, Option<Value>) {
        let self_eps = self.self_endpoints();
        let target_node = node_id.unwrap_or("server");
        let impact = policy_id.and_then(|raw| {
            let pid = PolicyId::parse(raw).ok()?;
            serde_json::to_value(policy_change_impact(doc, &pid, known_nodes)).ok()
        });
        match CompiledPlan::compile_for_node(doc, target_node, &self.scopes, &self_eps) {
            Ok(plan) => (
                true,
                Vec::new(),
                serde_json::to_value(&plan.preview).ok(),
                impact,
            ),
            Err(err) => (false, vec![err.to_string()], None, impact),
        }
    }

    pub async fn test_destination(
        &self,
        destination_id: &str,
        spec_val: &Value,
        auth_ref_id: Option<&str>,
    ) -> Result<DestinationProbeResult, TelemetryError> {
        let dest_id = DestinationId::parse(destination_id)?;
        let otlp: OtlpDestinationSpec = serde_json::from_value(spec_val.clone()).map_err(|e| {
            TelemetryError::InvalidDestination {
                id: destination_id.to_owned(),
                reason: format!("invalid destination payload: {e}"),
            }
        })?;
        let auth = match auth_ref_id {
            Some(ref_id) => match self.store.get_secret_ref(ref_id)? {
                Some((scheme, header_name, secret_value)) => {
                    if scheme.eq_ignore_ascii_case("header") {
                        header_name.map(|name| AuthMaterial::Header {
                            name,
                            value: SecretString::new(secret_value),
                        })
                    } else {
                        Some(AuthMaterial::BearerToken(SecretString::new(secret_value)))
                    }
                }
                None => None,
            },
            None => None,
        };
        test_otlp_destination(
            &dest_id,
            &otlp,
            auth,
            &self.self_endpoints(),
            Duration::from_secs(3),
        )
        .await
    }

    pub fn local_snapshot_dto(&self) -> TelemetrySnapshotResponsePayload {
        let snap = self.telemetry.snapshot();
        TelemetrySnapshotResponsePayload {
            node_id: "server".to_owned(),
            quality: snapshot_quality_str(snap.quality).to_owned(),
            generation: snap.generation,
            age_ms: u64::try_from(snap.age.as_millis()).unwrap_or(0),
            collected_at_ms: snap.collected_at.and_then(|t| {
                t.duration_since(UNIX_EPOCH)
                    .ok()
                    .and_then(|d| i64::try_from(d.as_millis()).ok())
            }),
            truncated: snap.truncated,
            metrics: serde_json::to_value(&snap.metrics).unwrap_or_else(|_| json!([])),
            error: None,
        }
    }

    pub fn record_node_sync(&self, rec: &NodeSyncRecord) {
        let _ = self.store.upsert_node_sync(rec);
    }

    pub fn handle_otlp_logs(
        &self,
        sender: &AuthenticatedSender,
        body: &[u8],
        content_encoding: Option<&str>,
        hop_header: Option<&str>,
    ) -> Result<nession_telemetry::IngestHttpResponse, TelemetryError> {
        let policy = self.ingest_policy();
        ingest_otlp_logs(
            &self.store,
            &policy,
            sender,
            body,
            content_encoding,
            hop_header,
        )
    }

    pub fn handle_otlp_metrics(
        &self,
        sender: &AuthenticatedSender,
        body: &[u8],
        content_encoding: Option<&str>,
        hop_header: Option<&str>,
    ) -> Result<nession_telemetry::IngestHttpResponse, TelemetryError> {
        let policy = self.ingest_policy();
        ingest_otlp_metrics(
            &self.store,
            &policy,
            sender,
            body,
            content_encoding,
            hop_header,
        )
    }

    /// Return configured forwarding sink IDs matching the active Server doc.
    pub fn configured_forward_sinks(&self) -> Vec<(String, String)> {
        let Ok(doc) = self.store.load_config() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (id, spec) in doc.destinations {
            if let DestinationSpecKind::OtlpHttp(otlp) = spec.kind {
                out.push((id.to_string(), otlp.endpoint));
            }
        }
        out
    }

    /// Drain pending durable forwarding outbox entries independently per sink.
    /// Returns `(acked_count, nacked_count)`.
    pub async fn drain_forward_outbox_once(&self) -> (u64, u64) {
        let Ok(doc) = self.store.load_config() else {
            return (0, 0);
        };
        let mut acked = 0u64;
        let mut nacked = 0u64;
        for (id, spec) in doc.destinations {
            let DestinationSpecKind::OtlpHttp(otlp) = spec.kind else {
                continue;
            };
            let sink_id = id.to_string();
            let Ok(items) = self.store.lease_outbox(&sink_id, 32) else {
                continue;
            };
            let auth = otlp.auth_ref.as_ref().and_then(|aref| {
                self.store
                    .get_secret_ref(&aref.ref_id)
                    .ok()
                    .flatten()
                    .and_then(|(scheme, header_name, secret_value)| {
                        if scheme.eq_ignore_ascii_case("header") {
                            header_name.map(|name| AuthMaterial::Header {
                                name,
                                value: SecretString::new(secret_value),
                            })
                        } else {
                            Some(AuthMaterial::BearerToken(SecretString::new(secret_value)))
                        }
                    })
            });
            for item in items {
                let signal = match item.signal.as_str() {
                    "metrics" => nession_telemetry::Signal::Metrics,
                    "traces" => nession_telemetry::Signal::Traces,
                    _ => nession_telemetry::Signal::Logs,
                };
                match nession_telemetry::forward_otlp_payload(
                    &id,
                    &otlp,
                    auth.as_ref(),
                    signal,
                    &item.payload,
                    &self.self_endpoints(),
                    Duration::from_secs(3),
                )
                .await
                {
                    Ok(()) => {
                        let _ = self.store.ack_outbox(item.id);
                        acked = acked.saturating_add(1);
                    }
                    Err(err) => {
                        let _ = self.store.nack_outbox(item.id, 500, &err.to_string());
                        nacked = nacked.saturating_add(1);
                    }
                }
            }
        }
        (acked, nacked)
    }

    /// Shared reference helper for checking built-in class IDs.
    pub fn is_valid_class(class: &str) -> bool {
        TelemetryClass::parse(class).is_ok()
    }
}

pub fn shared_default(db_path: &str) -> anyhow::Result<Arc<ServerTelemetryController>> {
    Ok(Arc::new(ServerTelemetryController::open_default(db_path)?))
}

fn open_telemetry_store_beside(db_path: &str) -> anyhow::Result<TelemetryStore> {
    if db_path == ":memory:" || db_path.starts_with("sqlite::memory:") {
        return Ok(TelemetryStore::open_in_memory()?);
    }
    let clean = db_path.strip_prefix("sqlite://").unwrap_or(db_path);
    let path = Path::new(clean);
    let tel_path: PathBuf = match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir.join("telemetry.db"),
        _ => PathBuf::from("telemetry.db"),
    };
    Ok(TelemetryStore::open(&tel_path)?)
}

fn node_sync_to_dto(rec: NodeSyncRecord) -> TelemetryNodeSyncInfo {
    TelemetryNodeSyncInfo {
        node_id: rec.node_id,
        desired_revision: rec.desired_revision,
        applied_revision: rec.applied_revision,
        sync_state: rec.sync_state,
        last_error: rec.last_error,
        last_applied_at_ms: rec.last_applied_at_ms,
        last_snapshot_at_ms: rec.last_snapshot_at_ms,
    }
}

fn snapshot_quality_str(q: SnapshotQuality) -> &'static str {
    match q {
        SnapshotQuality::Available => "available",
        SnapshotQuality::NoData => "no_data",
        SnapshotQuality::Stale => "stale",
        SnapshotQuality::Disabled => "disabled",
        SnapshotQuality::Unsupported => "unsupported",
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}
