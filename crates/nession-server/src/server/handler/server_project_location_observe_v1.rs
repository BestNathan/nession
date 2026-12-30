//! `server.project.location.observe` v1 (#5787).
//!
//! Queries live Agent observation (never cached as truth in Server DB) and
//! merges live `bound_session_ids[]` onto discovered worktrees.

use serde_json::json;

use super::project_location::{
    annotate_worktree_bindings, location_error_reply, location_unauth_reply,
    parse_location_payload, validate_ids, LOCATION_COMMAND_TIMEOUT,
};
use super::{reply_json, AgentStatus, ConnectionHandler, HandlerAction, ProtocolMessage};
use nession_protocol::contracts::project::v1::{
    AgentLocationObservePayload, LocationAvailability, ProjectLocationObservation,
    ProjectLocationObservePayload,
};

const WIRE: &str = "server.project.location.observe";

impl ConnectionHandler {
    pub(super) async fn handle_client_project_location_observe(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(location_unauth_reply(&msg.id, WIRE));
        }
        let payload: ProjectLocationObservePayload =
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
        let Some(location) = self
            .db
            .get_project_location(&payload.project_id, &payload.location_id)
            .await
            .ok()
            .flatten()
        else {
            return Ok(location_error_reply(
                &msg.id,
                WIRE,
                "not_found",
                "Project location not found",
            ));
        };
        let agent_id = location.agent_id().to_owned();
        let online = matches!(
            self.agent_registry.get(&agent_id).await.map(|a| a.status),
            Some(AgentStatus::Online)
        );
        if !online {
            let obs = ProjectLocationObservation {
                location_id: location.location_id,
                availability: LocationAvailability::AgentOffline,
                detail: Some(format!("Agent `{agent_id}` is offline")),
                git: None,
                managed: None,
                observed_at: chrono::Utc::now().timestamp().unsigned_abs(),
            };
            return Ok(reply_json(
                &msg.id,
                WIRE,
                json!({ "success": true, "observation": obs }),
            ));
        }
        let req = AgentLocationObservePayload {
            request_id: uuid::Uuid::new_v4().to_string(),
            location_id: location.location_id.clone(),
            kind: location.kind.clone(),
            checkout_policy: location.checkout_policy.clone(),
        };
        match self
            .agent_command_with_timeout(
                &agent_id,
                "agent.location.observe",
                serde_json::to_value(&req).unwrap_or(json!({})),
                LOCATION_COMMAND_TIMEOUT,
            )
            .await
        {
            Ok(resp) => {
                let mut obs: ProjectLocationObservation = match resp
                    .get("observation")
                    .cloned()
                    .ok_or_else(|| "missing observation".to_string())
                    .and_then(|v| serde_json::from_value(v).map_err(|e| e.to_string()))
                {
                    Ok(obs) => obs,
                    Err(e) => {
                        return Ok(location_error_reply(
                            &msg.id,
                            WIRE,
                            "unavailable",
                            &format!("Agent returned invalid location observation: {e}"),
                        ));
                    }
                };
                // Enforce no host path leakage on Managed telemetry.
                if location.is_managed() {
                    obs.git = None;
                }
                if let Some(git) = obs.git.as_mut() {
                    annotate_worktree_bindings(self, &location.location_id, &mut git.worktrees)
                        .await;
                }
                Ok(reply_json(
                    &msg.id,
                    WIRE,
                    json!({ "success": true, "observation": obs }),
                ))
            }
            Err(err) => Ok(location_error_reply(
                &msg.id,
                WIRE,
                "unavailable",
                &format!("Failed to observe location on Agent `{agent_id}`: {err}"),
            )),
        }
    }
}
