//! Handler for `server.telemetry.test-destination` (v1) (`#4851`).

use serde_json::{json, Value};

use nession_protocol::contracts::telemetry::v1::TelemetryTestDestinationPayload;
use nession_protocol::ProtocolMessage;

use super::telemetry::unauth;
use super::{reply_json, ConnectionHandler, HandlerAction};

impl ConnectionHandler {
    pub(super) async fn handle_client_telemetry_test_destination(
        &mut self,
        msg: ProtocolMessage<Value>,
    ) -> anyhow::Result<HandlerAction> {
        const WIRE: &str = "server.telemetry.test-destination";
        if !self.authenticated_client {
            return Ok(unauth(&msg.id, WIRE));
        }
        let payload: TelemetryTestDestinationPayload = match serde_json::from_value(msg.payload) {
            Ok(p) => p,
            Err(err) => {
                return Ok(reply_json(
                    &msg.id,
                    WIRE,
                    json!({
                        "ok": false,
                        "sanitized_endpoint": "[INVALID_ENDPOINT]",
                        "latency_ms": 0,
                        "message": format!("malformed probe payload: {err}"),
                    }),
                ));
            }
        };
        match self
            .telemetry_controller()
            .test_destination(
                &payload.destination_id,
                &payload.destination,
                payload.auth_ref_id.as_deref(),
            )
            .await
        {
            Ok(res) => Ok(reply_json(
                &msg.id,
                WIRE,
                serde_json::to_value(res).unwrap_or_else(|_| json!({ "ok": false })),
            )),
            Err(err) => Ok(reply_json(
                &msg.id,
                WIRE,
                json!({
                    "ok": false,
                    "sanitized_endpoint": "[REJECTED]",
                    "latency_ms": 0,
                    "message": err.to_string(),
                }),
            )),
        }
    }
}
