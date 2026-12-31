//! `server.project.location.create` v1 (#5787, #5820).

use serde::Serialize;
use serde_json::json;

use super::project::{
    collect_project_reference_warnings, normalized_payload_hash, parse_optional_request_id,
    AUTHENTICATED_IDEMPOTENCY_SCOPE,
};
use super::project_location::{
    location_error_reply_with_details, location_unauth_reply, parse_location_payload, validate_ids,
};
use super::{reply_json, ConnectionHandler, HandlerAction, ProtocolMessage};
use crate::db::LocationCreateDbOutcome;
use nession_protocol::contracts::project::v1::{
    validate_location_draft, LocationCheckoutPolicy, LocationKind, ProjectLocation,
    ProjectLocationCreatePayload, LOCATION_ID_PREFIX, PROJECT_LOCATION_LIMIT,
};

const WIRE: &str = "server.project.location.create";

#[derive(Serialize)]
struct NormalizedLocationCreateFingerprint<'a> {
    project_id: &'a str,
    expected_revision: Option<u64>,
    name: &'a str,
    is_default: bool,
    kind: &'a LocationKind,
    checkout_policy: &'a LocationCheckoutPolicy,
}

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
        let request_id = match parse_optional_request_id(payload.request_id.as_deref()) {
            Ok(id) => id,
            Err((reason, message)) => {
                return Ok(location_error_reply_with_details(
                    &msg.id,
                    WIRE,
                    "invalid",
                    Some(reason),
                    None,
                    message,
                ));
            }
        };
        let normalized = match validate_location_draft(
            None,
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

        let payload_hash = if request_id.is_some() {
            let fingerprint = NormalizedLocationCreateFingerprint {
                project_id: &payload.project_id,
                expected_revision: payload.expected_revision,
                name: &normalized.name,
                is_default: normalized.is_default,
                kind: &normalized.kind,
                checkout_policy: &normalized.checkout_policy,
            };
            match normalized_payload_hash(&fingerprint) {
                Ok(hash) => Some(hash),
                Err(e) => {
                    tracing::error!("Failed to hash location create payload: {e:#}");
                    return Ok(location_error_reply_with_details(
                        &msg.id,
                        WIRE,
                        "unavailable",
                        None,
                        None,
                        "Project location could not be saved",
                    ));
                }
            }
        } else {
            None
        };

        let now = chrono::Utc::now().timestamp().unsigned_abs();
        let location = ProjectLocation {
            location_id: format!("{LOCATION_ID_PREFIX}{}", uuid::Uuid::new_v4()),
            project_id: payload.project_id.clone(),
            name: normalized.name,
            is_default: normalized.is_default,
            kind: normalized.kind,
            checkout_policy: normalized.checkout_policy,
            created_at: now,
            updated_at: now,
        };
        match self
            .db
            .create_project_location_cas_idempotent(
                AUTHENTICATED_IDEMPOTENCY_SCOPE,
                &payload.project_id,
                payload.expected_revision,
                request_id.as_deref(),
                payload_hash.as_deref(),
                &location,
            )
            .await
        {
            Ok(LocationCreateDbOutcome::Created {
                location,
                revision,
            }) => {
                let warnings =
                    collect_project_reference_warnings(self, std::slice::from_ref(&location), None, None)
                        .await;
                let mut body = serde_json::Map::new();
                body.insert("success".to_string(), json!(true));
                body.insert("location".to_string(), json!(location));
                body.insert("revision".to_string(), json!(revision));
                if !warnings.is_empty() {
                    body.insert("warnings".to_string(), json!(warnings));
                }
                if request_id.is_some() {
                    body.insert("replayed".to_string(), json!(false));
                }
                Ok(reply_json(&msg.id, WIRE, serde_json::Value::Object(body)))
            }
            Ok(LocationCreateDbOutcome::Replayed {
                location,
                revision,
            }) => {
                let warnings =
                    collect_project_reference_warnings(self, std::slice::from_ref(&location), None, None)
                        .await;
                let mut body = serde_json::Map::new();
                body.insert("success".to_string(), json!(true));
                body.insert("location".to_string(), json!(location));
                body.insert("revision".to_string(), json!(revision));
                body.insert("replayed".to_string(), json!(true));
                if !warnings.is_empty() {
                    body.insert("warnings".to_string(), json!(warnings));
                }
                Ok(reply_json(&msg.id, WIRE, serde_json::Value::Object(body)))
            }
            Ok(LocationCreateDbOutcome::IdempotencyMismatch) => {
                Ok(location_error_reply_with_details(
                    &msg.id,
                    WIRE,
                    "conflict",
                    Some("idempotency_payload_mismatch"),
                    None,
                    "This request_id was already used with a different location create payload; generate a new UUID request_id for a distinct request.",
                ))
            }
            Ok(LocationCreateDbOutcome::ProjectNotFound) => Ok(location_error_reply_with_details(
                &msg.id,
                WIRE,
                "not_found",
                None,
                None,
                "Project not found",
            )),
            Ok(LocationCreateDbOutcome::RevisionMismatch { current_revision }) => {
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
            Ok(LocationCreateDbOutcome::TooManyLocations) => Ok(location_error_reply_with_details(
                &msg.id,
                WIRE,
                "invalid",
                None,
                None,
                &format!("at most {PROJECT_LOCATION_LIMIT} locations are allowed"),
            )),
            Ok(LocationCreateDbOutcome::DuplicateLocation) => Ok(location_error_reply_with_details(
                &msg.id,
                WIRE,
                "conflict",
                Some("duplicate_location"),
                None,
                "A matching location already exists on this Project",
            )),
            Err(e) => {
                tracing::error!("Failed to insert project location: {e:#}");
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
