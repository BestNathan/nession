//! Handler for `server.telemetry.preview` (v1) (`#4851`).

use serde_json::{json, Value};

use nession_protocol::contracts::telemetry::v1::TelemetryPreviewPayload;
use nession_protocol::ProtocolMessage;
use nession_telemetry::TelemetryConfigDocument;

use super::telemetry::unauth;
use super::{reply_json, ConnectionHandler, HandlerAction};

impl ConnectionHandler {
    pub(super) async fn handle_client_telemetry_preview(
        &mut self,
        msg: ProtocolMessage<Value>,
    ) -> anyhow::Result<HandlerAction> {
        const WIRE: &str = "server.telemetry.preview";
        if !self.authenticated_client {
            return Ok(unauth(&msg.id, WIRE));
        }
        let payload: TelemetryPreviewPayload = match serde_json::from_value(msg.payload) {
            Ok(p) => p,
            Err(err) => {
                return Ok(reply_json(
                    &msg.id,
                    WIRE,
                    json!({
                        "valid": false,
                        "conflicts": [format!("malformed preview payload: {err}")],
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
                        "valid": false,
                        "conflicts": [format!("invalid telemetry config document: {err}")],
                    }),
                ));
            }
        };
        let known_nodes: Vec<String> = self
            .agent_registry
            .list()
            .await
            .into_iter()
            .map(|a| a.agent_id)
            .collect();
        let (valid, conflicts, preview, impact) = self.telemetry_controller().preview_document(
            &doc,
            payload.node_id.as_deref(),
            payload.policy_id.as_deref(),
            &known_nodes,
        );
        Ok(reply_json(
            &msg.id,
            WIRE,
            json!({
                "valid": valid,
                "conflicts": conflicts,
                "preview": preview,
                "impact": impact,
            }),
        ))
    }
}
