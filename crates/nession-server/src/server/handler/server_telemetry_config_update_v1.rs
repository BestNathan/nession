//! Handler for `server.telemetry.config.update` (v1) (`#4851`).

use serde_json::{json, Value};

use nession_protocol::contracts::telemetry::v1::TelemetryConfigUpdatePayload;
use nession_protocol::ProtocolMessage;
use nession_telemetry::TelemetryConfigDocument;

use super::telemetry::unauth;
use super::{reply_json, ConnectionHandler, HandlerAction};

impl ConnectionHandler {
    pub(super) async fn handle_client_telemetry_config_update(
        &mut self,
        msg: ProtocolMessage<Value>,
    ) -> anyhow::Result<HandlerAction> {
        const WIRE: &str = "server.telemetry.config.update";
        if !self.authenticated_client {
            return Ok(unauth(&msg.id, WIRE));
        }
        let payload: TelemetryConfigUpdatePayload = match serde_json::from_value(msg.payload) {
            Ok(p) => p,
            Err(err) => {
                return Ok(reply_json(
                    &msg.id,
                    WIRE,
                    json!({
                        "ok": false,
                        "revision": 0,
                        "applied_revision": self.telemetry_controller().telemetry().applied_revision(),
                        "error": format!("malformed telemetry config update payload: {err}"),
                        "nodes": [],
                    }),
                ));
            }
        };
        let doc: TelemetryConfigDocument = match serde_json::from_value(payload.document) {
            Ok(d) => d,
            Err(err) => {
                return Ok(reply_json(
                    &msg.id,
                    WIRE,
                    json!({
                        "ok": false,
                        "revision": 0,
                        "applied_revision": self.telemetry_controller().telemetry().applied_revision(),
                        "error": format!("invalid telemetry config document: {err}"),
                        "nodes": [],
                    }),
                ));
            }
        };

        let ctrl = self.telemetry_controller().clone();
        match ctrl
            .apply_config_update(
                payload.expected_revision,
                doc.clone(),
                &payload.secrets,
                payload.ingest_mode.as_deref(),
            )
            .await
        {
            Ok((new_rev, preview)) => {
                let mut persisted_doc = doc;
                persisted_doc.revision = new_rev;
                let agents = self.agent_registry.list().await;
                for agent in agents {
                    self.reconcile_agent_telemetry_with_doc(&agent.agent_id, &persisted_doc)
                        .await;
                }
                Ok(reply_json(
                    &msg.id,
                    WIRE,
                    json!({
                        "ok": true,
                        "revision": new_rev,
                        "applied_revision": ctrl.telemetry().applied_revision(),
                        "nodes": ctrl.nodes_dto(),
                        "preview": preview,
                    }),
                ))
            }
            Err(err) => Ok(reply_json(
                &msg.id,
                WIRE,
                json!({
                    "ok": false,
                    "revision": ctrl.load_config_doc().map(|d| d.revision).unwrap_or(0),
                    "applied_revision": ctrl.telemetry().applied_revision(),
                    "error": err.to_string(),
                    "nodes": ctrl.nodes_dto(),
                }),
            )),
        }
    }
}
