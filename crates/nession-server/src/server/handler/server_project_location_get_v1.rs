//! `server.project.location.get` v1 (#5787).

use serde_json::json;

use super::project_location::{
    location_error_reply, location_unauth_reply, parse_location_payload, validate_ids,
};
use super::{reply_json, ConnectionHandler, HandlerAction, ProtocolMessage};
use nession_protocol::contracts::project::v1::ProjectLocationGetPayload;

const WIRE: &str = "server.project.location.get";

impl ConnectionHandler {
    pub(super) async fn handle_client_project_location_get(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(location_unauth_reply(&msg.id, WIRE));
        }
        let payload: ProjectLocationGetPayload =
            match parse_location_payload(&msg.id, WIRE, msg.payload) {
                Ok(p) => p,
                Err(reply) => return Ok(reply),
            };
        if let Err(reply) = validate_ids(
            &msg.id,
            WIRE,
            &payload.project_id,
            Some(&payload.location_id),
        ) {
            return Ok(reply);
        }
        match self
            .db
            .get_project_location(&payload.project_id, &payload.location_id)
            .await
        {
            Ok(Some(location)) => Ok(reply_json(
                &msg.id,
                WIRE,
                json!({ "success": true, "location": location }),
            )),
            Ok(None) => Ok(location_error_reply(
                &msg.id,
                WIRE,
                "not_found",
                "Project location not found",
            )),
            Err(e) => {
                tracing::error!(
                    "Failed to get location {} in {}: {e:#}",
                    payload.location_id,
                    payload.project_id
                );
                Ok(location_error_reply(
                    &msg.id,
                    WIRE,
                    "unavailable",
                    "Project location could not be loaded",
                ))
            }
        }
    }
}
