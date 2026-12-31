//! `server.project.location.update` v1 (#5787, #5820).

use serde_json::json;

use super::project::collect_project_reference_warnings;
use super::project_location::{
    location_error_reply_with_details, location_unauth_reply, parse_location_payload, validate_ids,
};
use super::{reply_json, ConnectionHandler, HandlerAction, ProtocolMessage};
use crate::db::LocationUpdateDbOutcome;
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
                return Ok(location_error_reply_with_details(
                    &msg.id,
                    WIRE,
                    "invalid",
                    None,
                    None,
                    &err.message(),
                ))
            }
        };
        let now = chrono::Utc::now().timestamp().unsigned_abs();
        let location = ProjectLocation {
            location_id: payload.location_id,
            project_id: payload.project_id.clone(),
            name: normalized.name,
            is_default: normalized.is_default,
            kind: normalized.kind,
            checkout_policy: normalized.checkout_policy,
            created_at: 0,
            updated_at: now,
        };
        match self
            .db
            .update_project_location_cas(
                &payload.project_id,
                &location.location_id,
                payload.expected_revision,
                &location,
            )
            .await
        {
            Ok(LocationUpdateDbOutcome::Updated {
                location: updated,
                revision,
            }) => {
                let warnings =
                    collect_project_reference_warnings(self, std::slice::from_ref(&updated), None, None)
                        .await;
                let mut body = serde_json::Map::new();
                body.insert("success".to_string(), json!(true));
                body.insert("location".to_string(), json!(updated));
                body.insert("revision".to_string(), json!(revision));
                if !warnings.is_empty() {
                    body.insert("warnings".to_string(), json!(warnings));
                }
                Ok(reply_json(&msg.id, WIRE, serde_json::Value::Object(body)))
            }
            Ok(LocationUpdateDbOutcome::ProjectNotFound) => Ok(location_error_reply_with_details(
                &msg.id,
                WIRE,
                "not_found",
                None,
                None,
                "Project not found",
            )),
            Ok(LocationUpdateDbOutcome::LocationNotFound) => Ok(location_error_reply_with_details(
                &msg.id,
                WIRE,
                "not_found",
                None,
                None,
                "Project location not found",
            )),
            Ok(LocationUpdateDbOutcome::RevisionMismatch { current_revision }) => {
                Ok(location_error_reply_with_details(
                    &msg.id,
                    WIRE,
                    "conflict",
                    Some("project_revision_mismatch"),
                    Some(current_revision),
                    &format!(
                        "Project revision mismatch (current_revision={current_revision}); refresh via `nession_server_project_get` and retry."
                    ),
                ))
            }
            Ok(LocationUpdateDbOutcome::DuplicateLocation) => Ok(location_error_reply_with_details(
                &msg.id,
                WIRE,
                "conflict",
                Some("duplicate_location"),
                None,
                "A matching location already exists on this Project",
            )),
            Err(e) => {
                tracing::error!("Failed to update location {}: {e:#}", location.location_id);
                Ok(location_error_reply_with_details(
                    &msg.id,
                    WIRE,
                    "unavailable",
                    None,
                    None,
                    "Project location could not be saved",
                ))
            }
        }
    }
}
