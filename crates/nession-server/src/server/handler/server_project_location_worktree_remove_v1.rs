//! `server.project.location.worktree.remove` v1 (#5787).
//!
//! Enforces Gate 1 (live active sibling Session refcount == 0) on the Server
//! and delegates Gates 2–4 + `git worktree remove` + `untrust_workspace` to the
//! owning Agent.

use serde_json::json;

use super::project_location::{
    active_worktree_session_count, location_error_reply, location_unauth_reply, normalize_wt_path,
    parse_location_payload, validate_ids, LOCATION_COMMAND_TIMEOUT,
};
use super::{reply_json, ConnectionHandler, HandlerAction, ProtocolMessage};
use nession_protocol::contracts::project::v1::{
    AgentLocationWorktreeListPayload, AgentLocationWorktreeRemovePayload, LocationKind,
    ObservedWorktree, ProjectLocationWorktreeRemovePayload, WorktreeOwnership,
    WorktreeRemovalStatus,
};

const WIRE: &str = "server.project.location.worktree.remove";

impl ConnectionHandler {
    pub(super) async fn handle_client_project_location_worktree_remove(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(location_unauth_reply(&msg.id, WIRE));
        }
        let payload: ProjectLocationWorktreeRemovePayload =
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
            return Ok(location_error_reply(
                &msg.id,
                WIRE,
                "invalid",
                "Git worktrees are supported only on Existing Git locations",
            ));
        };

        let active_siblings = match active_worktree_session_count(
            self,
            &location.location_id,
            &payload.worktree_path,
            None,
        )
        .await
        {
            Ok(c) => c,
            Err(err) => return Ok(location_error_reply(&msg.id, WIRE, "unavailable", &err)),
        };
        if active_siblings > 0 {
            return Ok(reply_json(
                &msg.id,
                WIRE,
                json!({
                    "success": false,
                    "status": WorktreeRemovalStatus::RetainedActiveSibling,
                    "reason": format!("Gate 1 failed: {active_siblings} active Session(s) still bound to this worktree"),
                    "error": format!("Gate 1 failed: {active_siblings} active Session(s) still bound to this worktree"),
                    "error_kind": "in_use",
                }),
            ));
        }

        // Observe worktree ownership from the Agent so non-managed worktrees are never removed.
        let list_req = AgentLocationWorktreeListPayload {
            request_id: uuid::Uuid::new_v4().to_string(),
            location_id: location.location_id.clone(),
            path: path.clone(),
            checkout_policy: location.checkout_policy.clone(),
        };
        let ownership = match self
            .agent_command_with_timeout(
                agent_id,
                "agent.location.worktree.list",
                serde_json::to_value(&list_req).unwrap_or(json!({})),
                LOCATION_COMMAND_TIMEOUT,
            )
            .await
        {
            Ok(resp) if resp.get("success").and_then(serde_json::Value::as_bool) == Some(true) => {
                let target = normalize_wt_path(&payload.worktree_path);
                let wts: Vec<ObservedWorktree> = resp
                    .get("worktrees")
                    .cloned()
                    .and_then(|v| serde_json::from_value(v).ok())
                    .unwrap_or_default();
                wts.into_iter()
                    .find(|w| normalize_wt_path(&w.path) == target)
                    .map(|w| w.ownership)
                    .unwrap_or(WorktreeOwnership::ExternalDiscovered)
            }
            Ok(_) | Err(_) => {
                return Ok(location_error_reply(
                    &msg.id,
                    WIRE,
                    "unavailable",
                    "Could not verify worktree ownership from Agent",
                ));
            }
        };

        let req = AgentLocationWorktreeRemovePayload {
            request_id: uuid::Uuid::new_v4().to_string(),
            location_id: location.location_id.clone(),
            location_path: path.clone(),
            worktree_path: payload.worktree_path,
            ownership,
            checkout_policy: location.checkout_policy.clone(),
            active_sibling_session_count: active_siblings,
            rollback_empty_create: false,
            rollback_branch: None,
            base_sha: None,
        };
        match self
            .agent_command_with_timeout(
                agent_id,
                "agent.location.worktree.remove",
                serde_json::to_value(&req).unwrap_or(json!({})),
                LOCATION_COMMAND_TIMEOUT,
            )
            .await
        {
            Ok(resp) => {
                let ok = resp.get("success").and_then(serde_json::Value::as_bool) == Some(true);
                Ok(reply_json(
                    &msg.id,
                    WIRE,
                    json!({
                        "success": ok,
                        "status": resp.get("status"),
                        "reason": resp.get("reason"),
                        "error": if ok { Value::Null } else { resp.get("reason").cloned().unwrap_or(json!("Worktree removal refused")) },
                    }),
                ))
            }
            Err(err) => Ok(location_error_reply(&msg.id, WIRE, "unavailable", &err)),
        }
    }
}

use serde_json::Value;
