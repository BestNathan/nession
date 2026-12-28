//! Handler for `server.telemetry.config.get` (v1) (`#4851`).

use serde_json::{json, Value};

use nession_protocol::ProtocolMessage;
use nession_telemetry::TelemetryConfigDocument;

use super::telemetry::unauth;
use super::{reply_json, ConnectionHandler, HandlerAction};

impl ConnectionHandler {
    pub(super) async fn handle_client_telemetry_config_get(
        &mut self,
        msg: ProtocolMessage<Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(unauth(&msg.id, "server.telemetry.config.get"));
        }
        let ctrl = self.telemetry_controller();
        match ctrl.load_config_doc() {
            Ok(doc) => Ok(reply_json(
                &msg.id,
                "server.telemetry.config.get",
                json!({
                    "revision": doc.revision,
                    "document": doc,
                    "classes": ctrl.classes_dto(),
                }),
            )),
            Err(err) => Ok(reply_json(
                &msg.id,
                "server.telemetry.config.get",
                json!({
                    "revision": 0,
                    "document": TelemetryConfigDocument::default(),
                    "classes": ctrl.classes_dto(),
                    "error": err.to_string(),
                }),
            )),
        }
    }
}
