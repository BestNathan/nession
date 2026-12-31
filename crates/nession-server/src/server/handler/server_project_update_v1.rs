//! One versioned Server Protocol Unit.
//! Route identity, version and execution policy are owned by routes.rs.

use super::project::{
    classify_validation_error, collect_project_reference_warnings, parse_project_payload,
    project_error_reply_with_details, project_from_row, project_success_reply_with_meta,
    project_unauthenticated_reply, project_unavailable_reply,
};
use super::{ConnectionHandler, HandlerAction, ProtocolMessage};
use crate::db::{ProjectUpdateDbOutcome, ProjectUpdatePlan};
use nession_protocol::contracts::project::v1::{
    is_valid_project_id, validate_project_draft, ProjectUpdatePayload, ProjectValidationError,
};

const WIRE: &str = "server.project.update";

impl ConnectionHandler {
    /// `server.project.update` — update one Project's mutable declaration.
    ///
    /// Supports two modes (#5820):
    /// 1. **Partial metadata patch** (`patch` present): preserves omitted fields,
    ///    clears nullable fields on explicit `null`, rejects empty patches,
    ///    NEVER modifies or wipes `locations[]`, and increments `revision`.
    /// 2. **Legacy whole replacement** (`patch` absent): preserves existing
    ///    Web/CLI replacement semantics while incrementing `revision` and
    ///    honoring optional `expected_revision` CAS.
    pub(super) async fn handle_client_project_update(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(project_unauthenticated_reply(&msg.id, WIRE));
        }
        let payload: ProjectUpdatePayload = match parse_project_payload(&msg.id, WIRE, msg.payload)
        {
            Ok(payload) => payload,
            Err(reply) => return Ok(reply),
        };
        if !is_valid_project_id(&payload.project_id) {
            return Ok(project_error_reply_with_details(
                &msg.id,
                WIRE,
                "invalid",
                Some("invalid_project_id"),
                None,
                &ProjectValidationError::InvalidProjectId.message(),
            ));
        }

        let now = chrono::Utc::now().timestamp();
        let outcome = if let Some(patch) = payload.patch {
            if payload.name.is_some()
                || payload.description.is_some()
                || payload.source.is_some()
                || payload.locations.is_some()
                || payload.session_defaults.is_some()
                || payload.image_digest.is_some()
            {
                return Ok(project_error_reply_with_details(
                    &msg.id,
                    WIRE,
                    "invalid",
                    None,
                    None,
                    "Cannot combine `patch` with top-level whole-replace fields; pass metadata fields inside `patch` only.",
                ));
            }
            if patch.is_empty() {
                return Ok(project_error_reply_with_details(
                    &msg.id,
                    WIRE,
                    "invalid",
                    Some("empty_patch"),
                    None,
                    "Project patch must change at least one of name, description, source, session_defaults, or image_digest.",
                ));
            }
            self.db
                .update_project_cas(
                    &payload.project_id,
                    payload.expected_revision,
                    move |current| {
                        let merged_name = patch.name.as_deref().unwrap_or(&current.name);
                        let merged_description = match &patch.description {
                            None => current.description.as_deref(),
                            Some(None) => None,
                            Some(Some(val)) => Some(val.as_str()),
                        };
                        let merged_source = match &patch.source {
                            None => current.source.as_ref(),
                            Some(None) => None,
                            Some(Some(val)) => Some(val),
                        };
                        let merged_defaults = match &patch.session_defaults {
                            None => current.session_defaults.as_ref(),
                            Some(None) => None,
                            Some(Some(val)) => Some(val),
                        };
                        let merged_image_digest = match &patch.image_digest {
                            None => current.image_digest.as_deref(),
                            Some(None) => None,
                            Some(Some(val)) => Some(val.as_str()),
                        };
                        let normalized = validate_project_draft(
                            merged_name,
                            merged_description,
                            merged_source,
                            &[],
                            merged_defaults,
                            merged_image_digest,
                        )
                        .map_err(|err| {
                            let (kind, reason) = classify_validation_error(&err);
                            (kind, reason, err.message())
                        })?;
                        Ok(ProjectUpdatePlan {
                            name: normalized.name,
                            description: normalized.description,
                            source: normalized.source,
                            session_defaults: normalized.session_defaults,
                            image_digest: normalized.image_digest,
                            // Strictly never touch locations[] in patch mode.
                            replace_locations: None,
                            updated_at: now,
                        })
                    },
                )
                .await
        } else {
            let Some(name) = payload.name else {
                return Ok(project_error_reply_with_details(
                    &msg.id,
                    WIRE,
                    "invalid",
                    None,
                    None,
                    "Malformed project payload: required fields are missing or have the wrong type",
                ));
            };
            let locations_input = payload.locations.unwrap_or_default();
            let normalized = match validate_project_draft(
                &name,
                payload.description.as_deref(),
                payload.source.as_ref(),
                &locations_input,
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
            let locations = super::project::materialize_project_locations(
                &payload.project_id,
                normalized.locations,
                u64::try_from(now).unwrap_or(0),
            );
            self.db
                .update_project_cas(
                    &payload.project_id,
                    payload.expected_revision,
                    move |_current| {
                        Ok(ProjectUpdatePlan {
                            name: normalized.name,
                            description: normalized.description,
                            source: normalized.source,
                            session_defaults: normalized.session_defaults,
                            image_digest: normalized.image_digest,
                            replace_locations: Some(locations),
                            updated_at: now,
                        })
                    },
                )
                .await
        };

        match outcome {
            Ok(ProjectUpdateDbOutcome::Updated(updated)) => {
                let project = project_from_row(&updated);
                let warnings = collect_project_reference_warnings(
                    self,
                    &project.locations,
                    project.session_defaults.as_ref(),
                    project.image_digest.as_deref(),
                )
                .await;
                Ok(project_success_reply_with_meta(
                    &msg.id, WIRE, &project, &warnings, None,
                ))
            }
            Ok(ProjectUpdateDbOutcome::NotFound) => Ok(project_error_reply_with_details(
                &msg.id,
                WIRE,
                "not_found",
                None,
                None,
                "Project not found",
            )),
            Ok(ProjectUpdateDbOutcome::RevisionMismatch { current_revision }) => {
                Ok(project_error_reply_with_details(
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
            Ok(ProjectUpdateDbOutcome::Rejected {
                kind,
                reason,
                message,
            }) => Ok(project_error_reply_with_details(
                &msg.id, WIRE, kind, reason, None, &message,
            )),
            Err(e) => {
                tracing::error!("Failed to update project {}: {e:#}", payload.project_id);
                Ok(project_unavailable_reply(
                    &msg.id,
                    WIRE,
                    "Project could not be saved",
                ))
            }
        }
    }
}
