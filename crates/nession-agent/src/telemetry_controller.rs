//! Agent-owned Telemetry Capability controller (`#4851`):
//! - Wraps the process-owned `nession_telemetry::Telemetry` handle
//! - Durable local last-good policy persistence (`telemetry-policy.json`)
//! - Bounded local durable spool (`telemetry-spool.db`)
//! - Monotonic `applied_revision` fencing (rejects stale/old revisions)
//! - Atomic validate/build/swap with rollback preserving last good policy
//! - Zero-restart live cumulative snapshot reads

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;

use nession_protocol::contracts::telemetry::v1::{
    AgentTelemetryApplyPayload, AgentTelemetryApplyResponsePayload,
    AgentTelemetryStatusResponsePayload, TelemetryDestinationSummary,
    TelemetrySnapshotResponsePayload,
};
use nession_telemetry::{
    CompiledPlan, DeploymentEnvironment, DurableSpool, ResourceConfig, ScopeSpec, ServiceRole,
    SnapshotQuality, SpoolLimits, Telemetry, TelemetryBuilder, TelemetryConfig,
    TelemetryConfigDocument, TelemetryError,
};
use serde_json::json;

/// Agent-owned controller handling `agent.telemetry.{apply,snapshot,status}`.
#[derive(Clone)]
pub struct AgentTelemetryController {
    node_id: String,
    telemetry: Telemetry,
    scopes: Vec<ScopeSpec>,
    policy_path: Option<PathBuf>,
    spool: Option<DurableSpool>,
    last_good_doc: Arc<Mutex<Option<TelemetryConfigDocument>>>,
    ws_sink: Arc<Mutex<Option<nession_runtime::telemetry_sink::TelemetrySinkGuard>>>,
}

impl AgentTelemetryController {
    /// Construct from an existing process-owned [`Telemetry`] handle and
    /// optional durable persistence paths.
    pub fn new(
        node_id: impl Into<String>,
        telemetry: Telemetry,
        scopes: Vec<ScopeSpec>,
        policy_path: Option<PathBuf>,
        spool_path: Option<PathBuf>,
    ) -> Self {
        let spool = spool_path.and_then(|p| DurableSpool::open(&p, SpoolLimits::default()).ok());
        Self {
            node_id: node_id.into(),
            telemetry,
            scopes,
            policy_path,
            spool,
            last_good_doc: Arc::new(Mutex::new(None)),
            ws_sink: Arc::new(Mutex::new(None)),
        }
    }

    /// Construct an isolated default disabled controller (for tests or standalone use).
    pub fn default_for_node(node_id: impl Into<String>) -> Self {
        let scopes = vec![
            nession_runtime::telemetry_sink::ws_runtime_scope_spec(),
            crate::git_telemetry::git_capability_scope_spec(),
        ];
        let telemetry = TelemetryBuilder::new(
            ResourceConfig::new(
                ServiceRole::Agent,
                env!("CARGO_PKG_VERSION"),
                DeploymentEnvironment::Development,
            ),
            TelemetryConfig::disabled(),
        )
        .with_scopes(scopes.clone())
        .build()
        .unwrap_or_else(|e| panic!("default disabled agent telemetry handle: {e}"));
        Self::new(node_id, telemetry, scopes, None, None)
    }

    pub fn telemetry(&self) -> &Telemetry {
        &self.telemetry
    }

    pub fn spool(&self) -> Option<&DurableSpool> {
        self.spool.as_ref()
    }

    /// Apply a versioned desired config document from Server or local management.
    /// Rejects stale revisions and retains last good policy on any failure.
    pub async fn apply(
        &self,
        payload: AgentTelemetryApplyPayload,
    ) -> AgentTelemetryApplyResponsePayload {
        let current_rev = self.telemetry.applied_revision();
        if current_rev > 0 && payload.revision <= current_rev {
            return AgentTelemetryApplyResponsePayload {
                ok: false,
                applied_revision: current_rev,
                plan_generation: self.telemetry.preview().generation,
                enabled: self.telemetry.is_enabled(),
                error: Some(format!(
                    "stale_revision: incoming {} <= applied {}",
                    payload.revision, current_rev
                )),
                error_kind: Some("stale_revision".to_owned()),
            };
        }

        let doc: TelemetryConfigDocument = match serde_json::from_value(payload.document) {
            Ok(d) => d,
            Err(err) => {
                return AgentTelemetryApplyResponsePayload {
                    ok: false,
                    applied_revision: current_rev,
                    plan_generation: self.telemetry.preview().generation,
                    enabled: self.telemetry.is_enabled(),
                    error: Some(format!("malformed telemetry config document: {err}")),
                    error_kind: Some("invalid".to_owned()),
                };
            }
        };

        let compiled = match CompiledPlan::compile_for_node(
            &doc,
            &self.node_id,
            &self.scopes,
            &payload.self_endpoints,
        ) {
            Ok(p) => p,
            Err(err) => {
                let kind = match err {
                    TelemetryError::ForbiddenDestination { .. } => "forbidden_destination",
                    TelemetryError::RouteLoopDetected { .. } => "route_loop",
                    TelemetryError::UnknownClass { .. } => "unknown_class",
                    TelemetryError::IncompatibleRouteMerge { .. } => "incompatible_route",
                    _ => "validation_failed",
                };
                return AgentTelemetryApplyResponsePayload {
                    ok: false,
                    applied_revision: current_rev,
                    plan_generation: self.telemetry.preview().generation,
                    enabled: self.telemetry.is_enabled(),
                    error: Some(err.to_string()),
                    error_kind: Some(kind.to_owned()),
                };
            }
        };

        match self.telemetry.apply_plan(payload.revision, compiled).await {
            Ok(res) => {
                if res.enabled && !nession_runtime::metrics::enabled() {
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
                if let Ok(mut guard) = self.last_good_doc.lock() {
                    *guard = Some(doc.clone());
                }
                if let Some(path) = &self.policy_path {
                    if let Some(parent) = path.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    if let Ok(bytes) = serde_json::to_vec_pretty(&doc) {
                        let tmp = path.with_extension("json.tmp");
                        if std::fs::write(&tmp, bytes).is_ok() {
                            let _ = std::fs::rename(&tmp, path);
                        }
                    }
                }
                AgentTelemetryApplyResponsePayload {
                    ok: true,
                    applied_revision: res.applied_revision,
                    plan_generation: res.plan_generation,
                    enabled: res.enabled,
                    error: None,
                    error_kind: None,
                }
            }
            Err(err) => AgentTelemetryApplyResponsePayload {
                ok: false,
                applied_revision: self.telemetry.applied_revision(),
                plan_generation: self.telemetry.preview().generation,
                enabled: self.telemetry.is_enabled(),
                error: Some(err.to_string()),
                error_kind: Some("apply_failed".to_owned()),
            },
        }
    }

    pub fn snapshot(&self) -> TelemetrySnapshotResponsePayload {
        let snap = self.telemetry.snapshot();
        TelemetrySnapshotResponsePayload {
            node_id: self.node_id.clone(),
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

    pub fn status(&self) -> AgentTelemetryStatusResponsePayload {
        let st = self.telemetry.status();
        let destinations = st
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
        AgentTelemetryStatusResponsePayload {
            enabled: st.enabled,
            applied_revision: self.telemetry.applied_revision(),
            plan_generation: st.plan_generation,
            snapshot_quality: snapshot_quality_str(st.local_snapshot.quality).to_owned(),
            scopes: self.telemetry.registered_scopes(),
            destinations,
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_doc() -> serde_json::Value {
        json!({
            "revision": 1,
            "enabled": true,
            "policies": {
                "runtime-mem": {
                    "id": "runtime-mem",
                    "name": "Runtime Memory",
                    "revision": 1,
                    "enabled": true,
                    "local_snapshot": true,
                    "interval": { "secs": 30, "nanos": 0 },
                    "delivery": "best_effort",
                    "temporality": "cumulative",
                    "signals": { "metrics": true, "logs": true, "traces": false },
                    "destinations": []
                }
            },
            "destinations": {},
            "global_bindings": {
                "runtime": "runtime-mem",
                "business": "runtime-mem"
            },
            "node_overrides": {}
        })
    }

    #[tokio::test]
    async fn agent_telemetry_controller_apply_snapshot_status_and_fencing() {
        let dir = std::env::temp_dir().join(format!("nession-agent-tel-{}", uuid::Uuid::new_v4()));
        let policy_path = dir.join("telemetry-policy.json");
        let spool_path = dir.join("telemetry-spool.db");
        let scopes = vec![
            nession_runtime::telemetry_sink::ws_runtime_scope_spec(),
            crate::git_telemetry::git_capability_scope_spec(),
        ];
        let telemetry = TelemetryBuilder::new(
            ResourceConfig::new(
                ServiceRole::Agent,
                env!("CARGO_PKG_VERSION"),
                DeploymentEnvironment::Development,
            ),
            TelemetryConfig::disabled(),
        )
        .with_scopes(scopes.clone())
        .build()
        .unwrap();

        let ctrl = AgentTelemetryController::new(
            "agent-test",
            telemetry,
            scopes,
            Some(policy_path.clone()),
            Some(spool_path),
        );
        assert!(ctrl.spool().is_some());
        assert!(!ctrl.status().enabled);
        assert_eq!(ctrl.snapshot().node_id, "agent-test");

        // Malformed doc rejected
        let bad = ctrl
            .apply(AgentTelemetryApplyPayload {
                revision: 1,
                document: json!("bad"),
                self_endpoints: Vec::new(),
            })
            .await;
        assert!(!bad.ok);
        assert_eq!(bad.error_kind.as_deref(), Some("invalid"));

        // Valid rev 1 applied and persisted
        let ok = ctrl
            .apply(AgentTelemetryApplyPayload {
                revision: 1,
                document: valid_doc(),
                self_endpoints: Vec::new(),
            })
            .await;
        assert!(ok.ok);
        assert_eq!(ok.applied_revision, 1);
        assert!(policy_path.exists());
        assert!(ctrl.status().enabled);

        // Stale rev 1 rejected
        let stale = ctrl
            .apply(AgentTelemetryApplyPayload {
                revision: 1,
                document: valid_doc(),
                self_endpoints: Vec::new(),
            })
            .await;
        assert!(!stale.ok);
        assert_eq!(stale.error_kind.as_deref(), Some("stale_revision"));

        // Validation failure (unknown class) retains last good rev 1
        let mut unknown_class = valid_doc();
        unknown_class["global_bindings"]["no-such-class"] = json!("runtime-mem");
        let rejected = ctrl
            .apply(AgentTelemetryApplyPayload {
                revision: 2,
                document: unknown_class,
                self_endpoints: Vec::new(),
            })
            .await;
        assert!(!rejected.ok);
        assert_eq!(rejected.applied_revision, 1);
        assert!(ctrl.telemetry().is_enabled());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn agent_telemetry_controller_default_for_node_is_disabled() {
        let ctrl = AgentTelemetryController::default_for_node("standalone-1");
        assert!(!ctrl.status().enabled);
        assert!(ctrl.spool().is_none());
        assert_eq!(ctrl.snapshot().quality, "disabled");
    }
}
