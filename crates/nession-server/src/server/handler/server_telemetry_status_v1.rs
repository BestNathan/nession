//! Handler for `server.telemetry.status` (v1) (`#4851`).

use serde_json::{json, Value};

use nession_protocol::contracts::telemetry::v1::AgentTelemetryStatusResponsePayload;
use nession_protocol::ProtocolMessage;
use nession_telemetry::NodeSyncRecord;

use super::telemetry::unauth;
use super::{reply_json, ConnectionHandler, HandlerAction};

impl ConnectionHandler {
    pub(super) async fn handle_client_telemetry_status(
        &mut self,
        msg: ProtocolMessage<Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(unauth(&msg.id, "server.telemetry.status"));
        }
        let ctrl = self.telemetry_controller().clone();
        let desired_rev = ctrl.load_config_doc().map(|d| d.revision).unwrap_or(0);
        let agents = self.agent_registry.list().await;
        for agent in agents {
            if !matches!(agent.status, crate::registry::agent::AgentStatus::Online) {
                continue;
            }
            if !agent
                .protocol_manifest
                .as_ref()
                .is_some_and(|m| m.carries("agent.telemetry.status"))
            {
                continue;
            }
            if let Ok(resp) = self
                .agent_command(&agent.agent_id, "agent.telemetry.status", json!({}))
                .await
            {
                if let Ok(status) =
                    serde_json::from_value::<AgentTelemetryStatusResponsePayload>(resp)
                {
                    let sync_state = if status.applied_revision >= desired_rev {
                        "applied"
                    } else {
                        "pending"
                    };
                    ctrl.record_node_sync(&NodeSyncRecord {
                        node_id: agent.agent_id,
                        desired_revision: desired_rev,
                        applied_revision: status.applied_revision,
                        sync_state: sync_state.to_owned(),
                        last_error: None,
                        last_applied_at_ms: None,
                        last_snapshot_at_ms: None,
                    });
                }
            }
        }
        let dto = ctrl.status_dto();
        Ok(reply_json(
            &msg.id,
            "server.telemetry.status",
            serde_json::to_value(dto).unwrap_or_else(|_| json!({})),
        ))
    }
}
