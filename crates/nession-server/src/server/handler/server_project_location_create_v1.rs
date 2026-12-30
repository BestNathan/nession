//! `server.project.location.create` v1 (#5787).

use serde_json::json;

use super::project_location::{
    location_error_reply, location_unauth_reply, parse_location_payload, validate_ids,
};
use super::{reply_json, ConnectionHandler, HandlerAction, ProtocolMessage};
use nession_protocol::contracts::project::v1::{
    validate_location_draft, LocationKind, ProjectLocation, ProjectLocationCreatePayload,
    LOCATION_ID_PREFIX, PROJECT_LOCATION_LIMIT,
};

const WIRE: &str = "server.project.location.create";

impl ConnectionHandler {
    pub(super) async fn handle_client_project_location_create(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(location_unauth_reply(&msg.id, WIRE));
        }
        let payload: ProjectLocationCreatePayload =
            match parse_location_payload(&msg.id, WIRE, msg.payload) {
                Ok(p) => p,
                Err(reply) => return Ok(reply),
            };
        if let Err(reply) = validate_ids(&msg.id, WIRE, &payload.project_id, None) {
            return Ok(reply);
        }
        let normalized = match validate_location_draft(
            None,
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
        if !matches!(self.db.get_project(&payload.project_id).await, Ok(Some(_))) {
            return Ok(location_error_reply(
                &msg.id,
                WIRE,
                "not_found",
                "Project not found",
            ));
        }
        let existing = match self.db.list_project_locations(&payload.project_id).await {
            Ok(list) => list,
            Err(e) => {
                tracing::error!("Failed to list existing locations: {e:#}");
                return Ok(location_error_reply(
                    &msg.id,
                    WIRE,
                    "unavailable",
                    "Project locations could not be loaded",
                ));
            }
        };
        if existing.len() >= PROJECT_LOCATION_LIMIT {
            return Ok(location_error_reply(
                &msg.id,
                WIRE,
                "invalid",
                &format!("at most {PROJECT_LOCATION_LIMIT} locations are allowed"),
            ));
        }
        let dup = existing
            .iter()
            .any(|loc| match (&loc.kind, &normalized.kind) {
                (
                    LocationKind::Existing {
                        agent_id: a1,
                        path: p1,
                    },
                    LocationKind::Existing {
                        agent_id: a2,
                        path: p2,
                    },
                ) => a1 == a2 && p1 == p2,
                (
                    LocationKind::Managed {
                        agent_id: a1,
                        workspace_id: w1,
                        ..
                    },
                    LocationKind::Managed {
                        agent_id: a2,
                        workspace_id: w2,
                        ..
                    },
                ) => a1 == a2 && w1 == w2,
                _ => false,
            });
        if dup {
            return Ok(location_error_reply(
                &msg.id,
                WIRE,
                "invalid",
                "A matching location already exists on this Project",
            ));
        }

        let now = chrono::Utc::now().timestamp().unsigned_abs();
        let location = ProjectLocation {
            location_id: format!("{LOCATION_ID_PREFIX}{}", uuid::Uuid::new_v4()),
            project_id: payload.project_id,
            name: normalized.name,
            is_default: normalized.is_default,
            kind: normalized.kind,
            checkout_policy: normalized.checkout_policy,
            created_at: now,
            updated_at: now,
        };
        if let Err(e) = self.db.insert_project_location(&location).await {
            tracing::error!("Failed to insert project location: {e:#}");
            return Ok(location_error_reply(
                &msg.id,
                WIRE,
                "unavailable",
                "Project location could not be saved",
            ));
        }
        Ok(reply_json(
            &msg.id,
            WIRE,
            json!({ "success": true, "location": location }),
        ))
    }
}
