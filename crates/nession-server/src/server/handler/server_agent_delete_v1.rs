//! One versioned Server Protocol Unit.
//! Route identity, version and execution policy are owned by routes.rs.
//!
//! Legacy `server.agent.delete` is **fail-closed disabled** (#5660 Decision #1)
//! so no caller can cascade Sessions or bypass blocker checks, revision CAS,
//! connectivity generation fencing, or durable tombstones.

use super::{
    current_timestamp, json, AgentStatus, ConnectionHandler, HandlerAction, ProtocolMessage,
    WsFrame,
};
use crate::registry::agent::AgentDeleteClaim;

impl ConnectionHandler {
    /// Handle legacy `server.agent.delete` — fail-closed refusal (#5660).
    pub(super) async fn handle_client_agent_delete(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(HandlerAction::Reply(Some(WsFrame::Text(
                json!({
                    "msg_type": "server.agent.delete",
                    "id": msg.id,
                    "timestamp": current_timestamp(),
                    "payload": {
                        "success": false,
                        "code": "not_authenticated",
                        "error": "Not authenticated"
                    }
                })
                .to_string(),
            ))));
        }

        let agent_id = msg
            .payload
            .get("agent_id")
            .and_then(|v| v.as_str())
            .unwrap_or("");

        if agent_id.is_empty() {
            return Ok(HandlerAction::Reply(Some(WsFrame::Text(
                json!({
                    "msg_type": "server.agent.delete",
                    "id": msg.id,
                    "timestamp": current_timestamp(),
                    "payload": {
                        "success": false,
                        "code": "invalid_request",
                        "error": "agent_id is required"
                    }
                })
                .to_string(),
            ))));
        }

        let _registration_order = self.command_broker.begin_deletion(agent_id).await;
        let _deletion = match self.agent_registry.begin_agent_deletion(agent_id).await {
            AgentDeleteClaim::Claimed(guard) => guard,
            AgentDeleteClaim::NotFound => {
                return Ok(HandlerAction::Reply(Some(WsFrame::Text(
                    json!({
                        "msg_type": "server.agent.delete",
                        "id": msg.id,
                        "timestamp": current_timestamp(),
                        "payload": {
                            "success": false,
                            "code": "not_found",
                            "error": format!("Agent '{}' not found", agent_id)
                        }
                    })
                    .to_string(),
                ))));
            }
            AgentDeleteClaim::NotOffline(status) => {
                return Ok(HandlerAction::Reply(Some(WsFrame::Text(
                    json!({
                        "msg_type": "server.agent.delete",
                        "id": msg.id,
                        "timestamp": current_timestamp(),
                        "payload": {
                            "success": false,
                            "code": "agent_not_offline",
                            "error": format!(
                                "Agent '{}' is {} — only offline agents can be deleted",
                                agent_id,
                                match status {
                                    AgentStatus::Online => "online",
                                    AgentStatus::Degraded => "degraded",
                                    AgentStatus::Offline => "offline",
                                }
                            )
                        }
                    })
                    .to_string(),
                ))));
            }
        };

        let actor = self
            .browser_client_id
            .as_deref()
            .unwrap_or("authenticated_client");
        if let Err(e) = self
            .db
            .record_agent_lifecycle_audit(
                actor,
                "legacy_delete",
                agent_id,
                "rejected_disabled",
                "legacy server.agent.delete is fail-closed disabled (#5660)",
            )
            .await
        {
            tracing::warn!(
                "Failed to record legacy_delete audit for {}: {:#}",
                agent_id,
                e
            );
        }

        Ok(HandlerAction::Reply(Some(WsFrame::Text(
            json!({
                "msg_type": "server.agent.delete",
                "id": msg.id,
                "timestamp": current_timestamp(),
                "payload": {
                    "success": false,
                    "code": "legacy_delete_disabled",
                    "error": "Legacy server.agent.delete is disabled (no cascade removal). Use server.agent.remove.preview and server.agent.remove with expected_revision, expected_connectivity_generation, and idempotency_key."
                }
            })
            .to_string(),
        ))))
    }
}
