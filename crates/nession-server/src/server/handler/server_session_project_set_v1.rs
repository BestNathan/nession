//! One versioned Server Protocol Unit.
//! Route identity, version and execution policy are owned by routes.rs.

use super::{reply_json, ConnectionHandler, HandlerAction, ProtocolMessage};
use crate::db::{
    SessionProjectBindingRemoveOutcome, SessionProjectBindingSet, SessionProjectBindingSetOutcome,
};
use nession_protocol::contracts::project::v1::is_valid_project_id;
use nession_protocol::contracts::session::v1::{
    SessionProjectBindingResponse, SessionProjectBindingUpdatePayload,
};

const WIRE: &str = "server.session.project.set";

fn reply(id: &str, response: SessionProjectBindingResponse) -> HandlerAction {
    reply_json(
        id,
        WIRE,
        serde_json::to_value(&response).unwrap_or(serde_json::json!({
            "success": false,
            "error": "project binding response could not be serialized",
            "error_kind": "unavailable",
        })),
    )
}

fn refusal(id: &str, kind: &str, error: &str) -> HandlerAction {
    reply(
        id,
        SessionProjectBindingResponse {
            success: false,
            project_id: None,
            revision: None,
            error: Some(error.to_string()),
            error_kind: Some(kind.to_string()),
        },
    )
}

fn conflict(id: &str, expected_revision: Option<u64>, current_revision: u64) -> HandlerAction {
    reply(
        id,
        SessionProjectBindingResponse {
            success: false,
            project_id: None,
            // The current token an intentional retry can guard with (#4234).
            revision: Some(current_revision),
            error: Some(format!(
                "Project membership changed (expected revision {}, current {current_revision})",
                expected_revision.unwrap_or_default()
            )),
            error_kind: Some("conflict".to_string()),
        },
    )
}

fn incarnation_conflict(id: &str, current_revision: u64) -> HandlerAction {
    reply(
        id,
        SessionProjectBindingResponse {
            success: false,
            project_id: None,
            revision: Some(current_revision),
            error: Some(
                "Session instance changed; reload the membership before saving".to_string(),
            ),
            error_kind: Some("conflict".to_string()),
        },
    )
}

impl ConnectionHandler {
    /// `server.session.project.set` — associate, change or remove one Session's
    /// explicit Project membership (#3082 SC-03).
    ///
    /// This is membership metadata only. It never sends an Agent command and
    /// never touches the Session's cwd, ENV binding, mounts, image or process.
    /// The Session must already exist; the Project must exist when one is named.
    /// `expected_revision` is the last revision the caller observed (0 for an
    /// unassociated Session); the comparison and write share one write-locked
    /// database transaction (#3509), so a concurrent update is a deterministic
    /// conflict rather than a lost update. A removed membership keeps its
    /// generation, so a revision observed before remove/reassociate never
    /// matches the newer association (#3661).
    pub(super) async fn handle_client_session_project_set(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(refusal(&msg.id, "unauthorized", "Not authenticated"));
        }
        let Ok(payload) = serde_json::from_value::<SessionProjectBindingUpdatePayload>(msg.payload)
        else {
            return Ok(refusal(
                &msg.id,
                "invalid",
                "session_id is required and project_id may be null",
            ));
        };
        let Some((agent_id, session_name)) = payload.session_id.split_once(':') else {
            return Ok(refusal(&msg.id, "invalid", "session_id is malformed"));
        };
        if agent_id.is_empty() || session_name.is_empty() {
            return Ok(refusal(&msg.id, "invalid", "session_id is malformed"));
        }

        // The Session must be a real live or recoverable Session. A link to a
        // name that no longer exists would be a ghost association.
        let (created_at, incarnation_id) =
            match self.session_registry.get(&payload.session_id).await {
                Some(session) => (session.created_at.timestamp(), session.instance_id),
                None => match self.db.get_session(&payload.session_id).await {
                    Ok(Some(row)) => (row.created_at, row.instance_id),
                    Ok(None) => {
                        return Ok(refusal(&msg.id, "not_found", "Session not found"));
                    }
                    Err(e) => {
                        tracing::error!(
                            "Failed to read session {} for project binding: {e:#}",
                            payload.session_id
                        );
                        return Ok(refusal(&msg.id, "unavailable", "Session could not be read"));
                    }
                },
            };

        // An editor that read incarnation A must not write a same-name
        // replacement B's membership (#4234). The revision alone cannot fence
        // this after a recreation resets the row's generation.
        if let Some(expected_instance) = payload.expected_instance_id.as_deref() {
            if incarnation_id.as_deref() != Some(expected_instance) {
                let current_revision = match self
                    .db
                    .get_session_project_binding(&payload.session_id)
                    .await
                {
                    Ok(binding) => binding.map_or(0, |binding| binding.revision),
                    Err(e) => {
                        tracing::error!(
                            "Failed to read project binding for {}: {e:#}",
                            payload.session_id
                        );
                        return Ok(refusal(
                            &msg.id,
                            "unavailable",
                            "Project membership could not be read",
                        ));
                    }
                };
                return Ok(incarnation_conflict(&msg.id, current_revision));
            }
        }

        if let Some(project_id) = payload.project_id.as_deref() {
            if !is_valid_project_id(project_id) {
                return Ok(refusal(&msg.id, "invalid", "project_id is malformed"));
            }
            match self.db.get_project(project_id).await {
                Ok(Some(_)) => {}
                Ok(None) => {
                    return Ok(refusal(&msg.id, "not_found", "Project not found"));
                }
                Err(e) => {
                    tracing::error!("Failed to read project {project_id} for binding: {e:#}");
                    return Ok(refusal(&msg.id, "unavailable", "Project could not be read"));
                }
            }
        }

        let incarnation_for_events = incarnation_id.clone().unwrap_or_default();
        let now = chrono::Utc::now().timestamp();
        match payload.project_id {
            Some(project_id) => {
                let set = SessionProjectBindingSet {
                    session_id: payload.session_id.clone(),
                    agent_id: agent_id.to_string(),
                    project_id: project_id.clone(),
                    incarnation_id: incarnation_id.unwrap_or_default(),
                    agent_created_at: created_at,
                    updated_at: now,
                };
                match self
                    .db
                    .set_session_project_binding_if_revision(&set, payload.expected_revision)
                    .await
                {
                    Ok(SessionProjectBindingSetOutcome::Applied(binding)) => {
                        if let Err(error) = self
                            .db
                            .events()
                            .sync_instance_project_membership(
                                &payload.session_id,
                                &incarnation_for_events,
                                Some(&binding.project_id),
                            )
                            .await
                        {
                            tracing::warn!(
                                "Failed to sync project binding onto session events for {}: {error:#}",
                                payload.session_id
                            );
                        }
                        self.broadcast_sessions().await;
                        Ok(reply(
                            &msg.id,
                            SessionProjectBindingResponse {
                                success: true,
                                project_id: Some(binding.project_id),
                                revision: Some(binding.revision),
                                error: None,
                                error_kind: None,
                            },
                        ))
                    }
                    Ok(SessionProjectBindingSetOutcome::Conflict { current_revision }) => Ok(
                        conflict(&msg.id, payload.expected_revision, current_revision),
                    ),
                    Err(e) => {
                        tracing::error!(
                            "Failed to set project binding for {}: {e:#}",
                            set.session_id
                        );
                        Ok(refusal(
                            &msg.id,
                            "unavailable",
                            "Project membership could not be saved",
                        ))
                    }
                }
            }
            None => match self
                .db
                .remove_session_project_binding_if_revision(
                    &payload.session_id,
                    payload.expected_revision,
                )
                .await
            {
                Ok(SessionProjectBindingRemoveOutcome::Removed) => {
                    if let Err(error) = self
                        .db
                        .events()
                        .sync_instance_project_membership(
                            &payload.session_id,
                            &incarnation_for_events,
                            None,
                        )
                        .await
                    {
                        tracing::warn!(
                            "Failed to clear project binding on session events for {}: {error:#}",
                            payload.session_id
                        );
                    }
                    self.broadcast_sessions().await;
                    Ok(reply(
                        &msg.id,
                        SessionProjectBindingResponse {
                            success: true,
                            project_id: None,
                            revision: Some(0),
                            error: None,
                            error_kind: None,
                        },
                    ))
                }
                Ok(SessionProjectBindingRemoveOutcome::Conflict { current_revision }) => Ok(
                    conflict(&msg.id, payload.expected_revision, current_revision),
                ),
                Err(e) => {
                    tracing::error!(
                        "Failed to remove project binding for {}: {e:#}",
                        payload.session_id
                    );
                    Ok(refusal(
                        &msg.id,
                        "unavailable",
                        "Project membership could not be removed",
                    ))
                }
            },
        }
    }
}
