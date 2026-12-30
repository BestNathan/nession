//! `server.project.location.list` v1 (#5787).

use serde_json::json;

use super::project_location::{
    location_error_reply, location_unauth_reply, parse_location_payload, validate_ids,
};
use super::{reply_json, ConnectionHandler, HandlerAction, ProtocolMessage};
use nession_protocol::contracts::project::v1::ProjectLocationListPayload;

const WIRE: &str = "server.project.location.list";

impl ConnectionHandler {
    pub(super) async fn handle_client_project_location_list(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(location_unauth_reply(&msg.id, WIRE));
        }
        let payload: ProjectLocationListPayload =
            match parse_location_payload(&msg.id, WIRE, msg.payload) {
                Ok(p) => p,
                Err(reply) => return Ok(reply),
            };
        if let Err(reply) = validate_ids(&msg.id, WIRE, &payload.project_id, None) {
            return Ok(reply);
        }
        match self.db.list_project_locations(&payload.project_id).await {
            Ok(locations) => Ok(reply_json(
                &msg.id,
                WIRE,
                json!({ "success": true, "locations": locations }),
            )),
            Err(e) => {
                tracing::error!("Failed to list locations for {}: {e:#}", payload.project_id);
                Ok(location_error_reply(
                    &msg.id,
                    WIRE,
                    "unavailable",
                    "Project locations could not be loaded",
                ))
            }
        }
    }
}
