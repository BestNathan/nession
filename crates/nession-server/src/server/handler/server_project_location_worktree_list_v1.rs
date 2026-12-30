//! `server.project.location.worktree.list` v1 (#5787).

use serde_json::json;

use super::project_location::{
    annotate_worktree_bindings, location_error_reply, location_unauth_reply,
    parse_location_payload, validate_ids, LOCATION_COMMAND_TIMEOUT,
};
use super::{reply_json, ConnectionHandler, HandlerAction, ProtocolMessage};
use nession_protocol::contracts::project::v1::{
    AgentLocationWorktreeListPayload, LocationKind, ObservedWorktree,
    ProjectLocationWorktreeListPayload,
};

const WIRE: &str = "server.project.location.worktree.list";

impl ConnectionHandler {
    pub(super) async fn handle_client_project_location_worktree_list(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(location_unauth_reply(&msg.id, WIRE));
        }
        let payload: ProjectLocationWorktreeListPayload =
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
        let LocationKind::Existing { agent_id, path } = &location.kind else {
            return Ok(reply_json(
                &msg.id,
                WIRE,
                json!({ "success": true, "worktrees": [] }),
            ));
        };
        let req = AgentLocationWorktreeListPayload {
            request_id: uuid::Uuid::new_v4().to_string(),
            location_id: location.location_id.clone(),
            path: path.clone(),
            checkout_policy: location.checkout_policy.clone(),
        };
        match self
            .agent_command_with_timeout(
                agent_id,
                "agent.location.worktree.list",
                serde_json::to_value(&req).unwrap_or(json!({})),
                LOCATION_COMMAND_TIMEOUT,
            )
            .await
        {
            Ok(resp) if resp.get("success").and_then(serde_json::Value::as_bool) == Some(true) => {
                let mut worktrees: Vec<ObservedWorktree> = resp
                    .get("worktrees")
                    .cloned()
                    .and_then(|v| serde_json::from_value(v).ok())
                    .unwrap_or_default();
                annotate_worktree_bindings(self, &location.location_id, &mut worktrees).await;
                Ok(reply_json(
                    &msg.id,
                    WIRE,
                    json!({ "success": true, "worktrees": worktrees }),
                ))
            }
            Ok(resp) => Ok(location_error_reply(
                &msg.id,
                WIRE,
                "invalid",
                resp.get("error")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Failed to list worktrees"),
            )),
            Err(err) => Ok(location_error_reply(&msg.id, WIRE, "unavailable", &err)),
        }
    }
}
