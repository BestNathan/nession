//! Shared helpers and Agent reconciliation for Server Telemetry Capability
//! handlers (`#4851`).
//!
//! Individual versioned protocol handlers live in sibling
//! `server_telemetry_*_v1.rs` modules per `server-handler-locality`.

use serde_json::json;

use nession_protocol::contracts::telemetry::v1::{
    AgentTelemetryApplyPayload, AgentTelemetryApplyResponsePayload,
};
use nession_telemetry::{NodeSyncRecord, TelemetryConfigDocument};

use super::{reply_json, ConnectionHandler, HandlerAction};
use crate::telemetry::now_ms;

pub(super) fn unauth(id: &str, wire: &str) -> HandlerAction {
    reply_json(
        id,
        wire,
        json!({
            "ok": false,
            "error": "Not authenticated",
            "error_kind": "unauthorized",
        }),
    )
}

impl ConnectionHandler {
    /// Push current desired telemetry configuration to a reconnecting Agent.
    pub(crate) async fn reconcile_agent_telemetry(&self, agent_id: &str) {
        let Ok(doc) = self.telemetry_controller().load_config_doc() else {
            return;
        };
        if doc.revision == 0 {
            return;
        }
        self.reconcile_agent_telemetry_with_doc(agent_id, &doc)
            .await;
    }

    pub(crate) async fn reconcile_agent_telemetry_with_doc(
        &self,
        agent_id: &str,
        doc: &TelemetryConfigDocument,
    ) {
        let ctrl = self.telemetry_controller();
        let Some(agent) = self.agent_registry.get(agent_id).await else {
            return;
        };
        let online = matches!(agent.status, crate::registry::agent::AgentStatus::Online);
        let prev_applied = ctrl
            .store()
            .list_node_sync()
            .unwrap_or_default()
            .into_iter()
            .find(|n| n.node_id == agent_id)
            .map(|n| n.applied_revision)
            .unwrap_or(0);

        if !online {
            ctrl.record_node_sync(&NodeSyncRecord {
                node_id: agent_id.to_owned(),
                desired_revision: doc.revision,
                applied_revision: prev_applied,
                sync_state: "offline".to_owned(),
                last_error: None,
                last_applied_at_ms: None,
                last_snapshot_at_ms: None,
            });
            return;
        }

        if let Some(manifest) = agent.protocol_manifest.as_ref() {
            if !manifest.carries("agent.telemetry.apply") {
                ctrl.record_node_sync(&NodeSyncRecord {
                    node_id: agent_id.to_owned(),
                    desired_revision: doc.revision,
                    applied_revision: prev_applied,
                    sync_state: "unsupported".to_owned(),
                    last_error: Some("agent does not advertise agent.telemetry.apply".to_owned()),
                    last_applied_at_ms: None,
                    last_snapshot_at_ms: None,
                });
                return;
            }
        }

        let apply_payload = AgentTelemetryApplyPayload {
            revision: doc.revision,
            document: serde_json::to_value(doc).unwrap_or_else(|_| json!({})),
            self_endpoints: Vec::new(),
        };
        let req_json = serde_json::to_value(&apply_payload).unwrap_or_else(|_| json!({}));
        match self
            .agent_command(agent_id, "agent.telemetry.apply", req_json)
            .await
        {
            Ok(resp) => {
                let parsed: Result<AgentTelemetryApplyResponsePayload, _> =
                    serde_json::from_value(resp);
                match parsed {
                    Ok(ack) if ack.ok => {
                        ctrl.record_node_sync(&NodeSyncRecord {
                            node_id: agent_id.to_owned(),
                            desired_revision: doc.revision,
                            applied_revision: ack.applied_revision,
                            sync_state: "applied".to_owned(),
                            last_error: None,
                            last_applied_at_ms: Some(now_ms()),
                            last_snapshot_at_ms: None,
                        });
                    }
                    Ok(ack) => {
                        ctrl.record_node_sync(&NodeSyncRecord {
                            node_id: agent_id.to_owned(),
                            desired_revision: doc.revision,
                            applied_revision: ack.applied_revision,
                            sync_state: "error".to_owned(),
                            last_error: ack.error,
                            last_applied_at_ms: None,
                            last_snapshot_at_ms: None,
                        });
                    }
                    Err(err) => {
                        ctrl.record_node_sync(&NodeSyncRecord {
                            node_id: agent_id.to_owned(),
                            desired_revision: doc.revision,
                            applied_revision: prev_applied,
                            sync_state: "error".to_owned(),
                            last_error: Some(format!("malformed apply ack: {err}")),
                            last_applied_at_ms: None,
                            last_snapshot_at_ms: None,
                        });
                    }
                }
            }
            Err(_) => {
                ctrl.record_node_sync(&NodeSyncRecord {
                    node_id: agent_id.to_owned(),
                    desired_revision: doc.revision,
                    applied_revision: prev_applied,
                    sync_state: "pending".to_owned(),
                    last_error: Some("delivery pending (agent unreachable)".to_owned()),
                    last_applied_at_ms: None,
                    last_snapshot_at_ms: None,
                });
            }
        }
    }
}
