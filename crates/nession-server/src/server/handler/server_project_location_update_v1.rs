//! `server.project.location.update` v1 (#5787).

use serde_json::json;

use super::project_location::{
    location_error_reply, location_unauth_reply, parse_location_payload, validate_ids,
};
use super::{reply_json, ConnectionHandler, HandlerAction, ProtocolMessage};
use nession_protocol::contracts::project::v1::{
    validate_location_draft, ProjectLocation, ProjectLocationUpdatePayload,
};

const WIRE: &str = "server.project.location.update";

impl ConnectionHandler {
    pub(super) async fn handle_client_project_location_update(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(location_unauth_reply(&msg.id, WIRE));
        }
        let payload: ProjectLocationUpdatePayload =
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
        let normalized = match validate_location_draft(
            Some(&payload.location_id),
            payload.name.as_deref(),
            payload.is_default,
            &payload.kind,
            &payload.checkout_policy,
        ) {
            Ok(n) => n,
            Err(err) => {
                return Ok(location_error_reply(
                    &msg.id,
                    WIRE,
                    "invalid",
                    &err.message(),
                ))
            }
        };
        let now = chrono::Utc::now().timestamp().unsigned_abs();
        let location = ProjectLocation {
            location_id: payload.location_id,
            project_id: payload.project_id,
            name: normalized.name,
            is_default: normalized.is_default,
            kind: normalized.kind,
            checkout_policy: normalized.checkout_policy,
            created_at: 0,
            updated_at: now,
        };
        match self.db.update_project_location(&location).await {
            Ok(Some(updated)) => Ok(reply_json(
                &msg.id,
                WIRE,
                json!({ "success": true, "location": updated }),
            )),
            Ok(None) => Ok(location_error_reply(
                &msg.id,
                WIRE,
                "not_found",
                "Project location not found",
            )),
            Err(e) => {
                tracing::error!("Failed to update location {}: {e:#}", location.location_id);
                Ok(location_error_reply(
                    &msg.id,
                    WIRE,
                    "unavailable",
                    "Project location could not be saved",
                ))
            }
        }
    }
}
