//! Handler for `server.telemetry.history` (v1) (`#4851`).

use serde_json::{json, Value};

use nession_protocol::contracts::telemetry::v1::TelemetryHistoryPayload;
use nession_protocol::ProtocolMessage;

use super::telemetry::unauth;
use super::{reply_json, ConnectionHandler, HandlerAction};

impl ConnectionHandler {
    pub(super) async fn handle_client_telemetry_history(
        &mut self,
        msg: ProtocolMessage<Value>,
    ) -> anyhow::Result<HandlerAction> {
        const WIRE: &str = "server.telemetry.history";
        if !self.authenticated_client {
            return Ok(unauth(&msg.id, WIRE));
        }
        let payload: TelemetryHistoryPayload =
            serde_json::from_value(msg.payload).unwrap_or_default();
        let limit = payload.limit.unwrap_or(100).clamp(1, 500) as usize;
        let ctrl = self.telemetry_controller();
        let events = ctrl.store().list_events(limit).unwrap_or_default();
        let usage = ctrl.store().query_usage_summary().unwrap_or_default();
        Ok(reply_json(
            &msg.id,
            WIRE,
            json!({
                "history_available": true,
                "events": events,
                "usage_summary": usage,
                "retention": ctrl.retention_dto(),
            }),
        ))
    }
}
