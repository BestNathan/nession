//! One versioned Server Protocol Unit.
//! Route identity, version and execution policy are owned by routes.rs.

use serde::Serialize;

use super::project::{
    classify_validation_error, collect_project_reference_warnings, normalized_payload_hash,
    parse_optional_request_id, parse_project_payload, project_error_reply_with_details,
    project_from_row, project_success_reply_with_meta, project_unauthenticated_reply,
    project_unavailable_reply, AUTHENTICATED_IDEMPOTENCY_SCOPE,
};
use super::{ConnectionHandler, HandlerAction, ProtocolMessage};
use crate::db::{ProjectCreateDbOutcome, ProjectRow};
use nession_protocol::contracts::project::v1::{
    validate_project_draft, LocationCheckoutPolicy, LocationKind, ProjectCreatePayload,
    ProjectSessionDefaults, ProjectSource, PROJECT_ID_PREFIX,
};

const WIRE: &str = "server.project.create";

#[derive(Serialize)]
struct NormalizedLocationFingerprint<'a> {
    name: &'a str,
    is_default: bool,
    kind: &'a LocationKind,
    checkout_policy: &'a LocationCheckoutPolicy,
}

#[derive(Serialize)]
struct NormalizedCreateFingerprint<'a> {
    name: &'a str,
    description: Option<&'a str>,
    source: Option<&'a ProjectSource>,
    locations: Vec<NormalizedLocationFingerprint<'a>>,
    session_defaults: Option<&'a ProjectSessionDefaults>,
    image_digest: Option<&'a str>,
}

impl ConnectionHandler {
    /// `server.project.create` — persist a new Project declaration.
    ///
    /// A name is the only required field. The Server mints the identity and
    /// `revision: 1`; no Agent, Git source, location or Session may block
    /// persistence (SC-01, SC-02). Optional caller UUID `request_id` enforces
    /// idempotent replay with payload-hash verification (#5820).
    pub(super) async fn handle_client_project_create(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(project_unauthenticated_reply(&msg.id, WIRE));
        }
        let payload: ProjectCreatePayload = match parse_project_payload(&msg.id, WIRE, msg.payload)
        {
            Ok(payload) => payload,
            Err(reply) => return Ok(reply),
        };
        let request_id = match parse_optional_request_id(payload.request_id.as_deref()) {
            Ok(id) => id,
            Err((reason, message)) => {
                return Ok(project_error_reply_with_details(
                    &msg.id,
                    WIRE,
                    "invalid",
                    Some(reason),
                    None,
                    message,
                ));
            }
        };
        let normalized = match validate_project_draft(
            &payload.name,
            payload.description.as_deref(),
            payload.source.as_ref(),
            &payload.locations,
            payload.session_defaults.as_ref(),
            payload.image_digest.as_deref(),
        ) {
            Ok(normalized) => normalized,
            Err(error) => {
                let (kind, reason) = classify_validation_error(&error);
                return Ok(project_error_reply_with_details(
                    &msg.id,
                    WIRE,
                    kind,
                    reason,
                    None,
                    &error.message(),
                ));
            }
        };

        let payload_hash = if request_id.is_some() {
            let fingerprint = NormalizedCreateFingerprint {
                name: &normalized.name,
                description: normalized.description.as_deref(),
                source: normalized.source.as_ref(),
                locations: normalized
                    .locations
                    .iter()
                    .map(|l| NormalizedLocationFingerprint {
                        name: &l.name,
                        is_default: l.is_default,
                        kind: &l.kind,
                        checkout_policy: &l.checkout_policy,
                    })
                    .collect(),
                session_defaults: normalized.session_defaults.as_ref(),
                image_digest: normalized.image_digest.as_deref(),
            };
            match normalized_payload_hash(&fingerprint) {
                Ok(hash) => Some(hash),
                Err(e) => {
                    tracing::error!("Failed to hash project create payload: {e:#}");
                    return Ok(project_unavailable_reply(
                        &msg.id,
                        WIRE,
                        "Project could not be saved",
                    ));
                }
            }
        } else {
            None
        };

        let now = chrono::Utc::now().timestamp();
        let project_id = format!("{PROJECT_ID_PREFIX}{}", uuid::Uuid::new_v4());
        let locations = super::project::materialize_project_locations(
            &project_id,
            normalized.locations,
            u64::try_from(now).unwrap_or(0),
        );
        let row = ProjectRow {
            project_id,
            revision: 1,
            name: normalized.name,
            description: normalized.description,
            source: normalized.source,
            locations,
            session_defaults: normalized.session_defaults,
            image_digest: normalized.image_digest,
            created_at: now,
            updated_at: now,
        };
        let ledger_project = request_id.as_ref().map(|_| project_from_row(&row));
        match self
            .db
            .create_project_idempotent(
                AUTHENTICATED_IDEMPOTENCY_SCOPE,
                request_id.as_deref(),
                payload_hash.as_deref(),
                &row,
                ledger_project.as_ref(),
            )
            .await
        {
            Ok(ProjectCreateDbOutcome::Created(created_row)) => {
                let project = project_from_row(&created_row);
                let warnings = collect_project_reference_warnings(
                    self,
                    &project.locations,
                    project.session_defaults.as_ref(),
                    project.image_digest.as_deref(),
                )
                .await;
                let replayed = request_id.as_ref().map(|_| false);
                Ok(project_success_reply_with_meta(
                    &msg.id, WIRE, &project, &warnings, replayed,
                ))
            }
            Ok(ProjectCreateDbOutcome::Replayed(project)) => {
                let warnings = collect_project_reference_warnings(
                    self,
                    &project.locations,
                    project.session_defaults.as_ref(),
                    project.image_digest.as_deref(),
                )
                .await;
                Ok(project_success_reply_with_meta(
                    &msg.id,
                    WIRE,
                    &project,
                    &warnings,
                    Some(true),
                ))
            }
            Ok(ProjectCreateDbOutcome::IdempotencyMismatch) => {
                Ok(project_error_reply_with_details(
                    &msg.id,
                    WIRE,
                    "conflict",
                    Some("idempotency_payload_mismatch"),
                    None,
                    "This request_id was already used with a different project create payload; generate a new UUID request_id for a distinct request.",
                ))
            }
            Err(e) => {
                tracing::error!("Failed to create project: {e:#}");
                Ok(project_unavailable_reply(
                    &msg.id,
                    WIRE,
                    "Project could not be saved",
                ))
            }
        }
    }
}
