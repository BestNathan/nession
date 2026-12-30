//! `server.project.location.delete` v1 (#5787).
//!
//! - `Existing`: removes only the Server DB declaration; NEVER deletes host
//!   bytes or worktrees.
//! - `Managed`: requires zero active bound Sessions AND live Agent observation
//!   proving `status == available && !mounted && lease_count == 0 && consumers.is_empty()`.
//!   Calls `agent.workspace.delete` before deleting the DB row.

use serde_json::json;

use super::project_location::{
    location_error_reply, location_unauth_reply, parse_location_payload, validate_ids,
    LOCATION_COMMAND_TIMEOUT,
};
use super::{reply_json, ConnectionHandler, HandlerAction, ProtocolMessage};
use nession_protocol::contracts::project::v1::{
    AgentLocationObservePayload, LocationKind, ProjectLocationDeletePayload,
    ProjectLocationObservation,
};
use nession_protocol::contracts::workspace::v1::AgentWorkspaceStatus;

const WIRE: &str = "server.project.location.delete";

impl ConnectionHandler {
    pub(super) async fn handle_client_project_location_delete(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(location_unauth_reply(&msg.id, WIRE));
        }
        let payload: ProjectLocationDeletePayload =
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

        if let LocationKind::Managed {
            agent_id,
            workspace_id,
            ..
        } = &location.kind
        {
            // Refuse while any bound Session remains live.
            if let Ok(bindings) = self
                .db
                .list_active_bindings_for_location(&location.location_id)
                .await
            {
                let mut live_count = 0usize;
                for b in bindings {
                    if self.session_registry.get(&b.session_id).await.is_some() {
                        live_count += 1;
                    }
                }
                if live_count > 0 {
                    return Ok(location_error_reply(
                        &msg.id,
                        WIRE,
                        "in_use",
                        &format!(
                            "Managed Location `{}` still has {live_count} active bound Session(s)",
                            location.name
                        ),
                    ));
                }
            }

            // Require live Agent confirmation that status == available and zero leases/mounts.
            let observe_req = AgentLocationObservePayload {
                request_id: uuid::Uuid::new_v4().to_string(),
                location_id: location.location_id.clone(),
                kind: location.kind.clone(),
                checkout_policy: location.checkout_policy.clone(),
            };
            let obs_resp = match self
                .agent_command_with_timeout(
                    agent_id,
                    "agent.location.observe",
                    serde_json::to_value(&observe_req).unwrap_or(json!({})),
                    LOCATION_COMMAND_TIMEOUT,
                )
                .await
            {
                Ok(resp) => resp,
                Err(err) => {
                    return Ok(location_error_reply(
                        &msg.id,
                        WIRE,
                        "unavailable",
                        &format!(
                            "Cannot verify Managed Location is idle (Agent unreachable): {err}"
                        ),
                    ));
                }
            };
            let obs: Option<ProjectLocationObservation> = obs_resp
                .get("observation")
                .cloned()
                .and_then(|v| serde_json::from_value(v).ok());
            if let Some(telemetry) = obs.as_ref().and_then(|o| o.managed.as_ref()) {
                if telemetry.status != AgentWorkspaceStatus::Available
                    || telemetry.mounted
                    || telemetry.lease_count > 0
                    || !telemetry.consumers.is_empty()
                {
                    return Ok(location_error_reply(
                        &msg.id,
                        WIRE,
                        "in_use",
                        &format!(
                            "Managed Location `{}` is not safe to delete (status={:?}, mounted={}, leases={}, consumers={})",
                            location.name,
                            telemetry.status,
                            telemetry.mounted,
                            telemetry.lease_count,
                            telemetry.consumers.len()
                        ),
                    ));
                }
            } else {
                return Ok(location_error_reply(
                    &msg.id,
                    WIRE,
                    "unavailable",
                    "Agent did not return Managed Workspace telemetry to verify safe deletion",
                ));
            }

            match self
                .agent_command_with_timeout(
                    agent_id,
                    "agent.workspace.delete",
                    json!({ "workspace_id": workspace_id }),
                    LOCATION_COMMAND_TIMEOUT,
                )
                .await
            {
                Ok(resp)
                    if resp.get("success").and_then(serde_json::Value::as_bool) == Some(true) => {}
                Ok(resp) => {
                    let msg_err = resp
                        .get("error")
                        .and_then(|v| v.as_str())
                        .unwrap_or("Agent refused Managed Workspace deletion");
                    return Ok(location_error_reply(&msg.id, WIRE, "in_use", msg_err));
                }
                Err(err) => {
                    return Ok(location_error_reply(
                        &msg.id,
                        WIRE,
                        "unavailable",
                        &format!("Agent Managed Workspace delete failed: {err}"),
                    ));
                }
            }
        }

        match self
            .db
            .delete_project_location(&payload.project_id, &payload.location_id)
            .await
        {
            Ok(true) => Ok(reply_json(&msg.id, WIRE, json!({ "success": true }))),
            Ok(false) => Ok(location_error_reply(
                &msg.id,
                WIRE,
                "not_found",
                "Project location not found",
            )),
            Err(e) => {
                tracing::error!("Failed to delete location {}: {e:#}", payload.location_id);
                Ok(location_error_reply(
                    &msg.id,
                    WIRE,
                    "unavailable",
                    "Project location could not be deleted",
                ))
            }
        }
    }
}
