//! Handler for `server.telemetry.snapshot` (v1) (`#4851`).

use serde_json::{json, Value};

use nession_protocol::contracts::telemetry::v1::TelemetrySnapshotPayload;
use nession_protocol::ProtocolMessage;

use super::telemetry::unauth;
use super::{reply_json, ConnectionHandler, HandlerAction};

impl ConnectionHandler {
    pub(super) async fn handle_client_telemetry_snapshot(
        &mut self,
        msg: ProtocolMessage<Value>,
    ) -> anyhow::Result<HandlerAction> {
        const WIRE: &str = "server.telemetry.snapshot";
        if !self.authenticated_client {
            return Ok(unauth(&msg.id, WIRE));
        }
        let payload: TelemetrySnapshotPayload =
            serde_json::from_value(msg.payload).unwrap_or_default();
        let target = payload.agent_id.as_deref().unwrap_or("server");
        if target == "server" || target.is_empty() {
            let snap = self.telemetry_controller().local_snapshot_dto();
            return Ok(reply_json(
                &msg.id,
                WIRE,
                serde_json::to_value(snap).unwrap_or_else(|_| json!({})),
            ));
        }

        // Relay snapshot request to Agent over existing authorized WS connection.
        let req_json = json!({
            "request_id": msg.id,
        });
        let Some(agent) = self.agent_registry.get(target).await else {
            return Ok(reply_json(
                &msg.id,
                WIRE,
                json!({
                    "node_id": target,
                    "quality": "offline",
                    "generation": 0,
                    "age_ms": 0,
                    "truncated": false,
                    "metrics": [],
                    "error": "agent not registered",
                }),
            ));
        };
        if !matches!(agent.status, crate::registry::agent::AgentStatus::Online) {
            return Ok(reply_json(
                &msg.id,
                WIRE,
                json!({
                    "node_id": target,
                    "quality": "offline",
                    "generation": 0,
                    "age_ms": 0,
                    "truncated": false,
                    "metrics": [],
                    "error": "agent is offline",
                }),
            ));
        }
        if let Some(manifest) = agent.protocol_manifest.as_ref() {
            if !manifest.carries("agent.telemetry.snapshot") {
                return Ok(reply_json(
                    &msg.id,
                    WIRE,
                    json!({
                        "node_id": target,
                        "quality": "unsupported",
                        "generation": 0,
                        "age_ms": 0,
                        "truncated": false,
                        "metrics": [],
                        "error": "agent does not advertise agent.telemetry.snapshot",
                    }),
                ));
            }
        }

        match self
            .agent_command(target, "agent.telemetry.snapshot", req_json)
            .await
        {
            Ok(mut body) => {
                if let Some(obj) = body.as_object_mut() {
                    obj.entry("node_id")
                        .or_insert_with(|| Value::String(target.to_owned()));
                }
                Ok(reply_json(&msg.id, WIRE, body))
            }
            Err(err) => Ok(reply_json(
                &msg.id,
                WIRE,
                json!({
                    "node_id": target,
                    "quality": "stale",
                    "generation": 0,
                    "age_ms": 0,
                    "truncated": false,
                    "metrics": [],
                    "error": format!("snapshot relay failed: {err:?}"),
                }),
            )),
        }
    }
}
