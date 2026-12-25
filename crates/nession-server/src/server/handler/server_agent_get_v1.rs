//! One versioned Server Protocol Unit (`server.agent.get`, #5660).
//! Route identity, version and execution policy are owned by routes.rs.

use nession_protocol::contracts::agent::v1::{
    AgentGetPayload, AgentGetReply, AgentGetResponse, AgentLifecycleError, AgentLifecycleErrorCode,
};

use super::{reply_json, ConnectionHandler, HandlerAction, ProtocolMessage};

fn refuse(id: &str, code: AgentLifecycleErrorCode, error: impl Into<String>) -> HandlerAction {
    let payload = AgentGetReply::Refused(AgentLifecycleError {
        success: false,
        code,
        error: error.into(),
        current_revision: None,
        current_connectivity_generation: None,
        blockers: None,
    });
    reply_json(
        id,
        "server.agent.get",
        serde_json::to_value(&payload).unwrap_or_default(),
    )
}

impl ConnectionHandler {
    /// Handle `server.agent.get` — read one Agent record or durable tombstone (#5660).
    pub(super) async fn handle_client_agent_get(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(refuse(
                &msg.id,
                AgentLifecycleErrorCode::NotAuthenticated,
                "Not authenticated",
            ));
        }

        let payload: AgentGetPayload = match serde_json::from_value(msg.payload) {
            Ok(p) => p,
            Err(e) => {
                return Ok(refuse(
                    &msg.id,
                    AgentLifecycleErrorCode::InvalidRequest,
                    format!("Invalid payload: {e}"),
                ));
            }
        };

        let agent_id = payload.agent_id.trim();
        if agent_id.is_empty() {
            return Ok(refuse(
                &msg.id,
                AgentLifecycleErrorCode::InvalidRequest,
                "agent_id is required",
            ));
        }

        let live = self.agent_registry.get(agent_id).await;
        let lifecycle = match self.db.get_agent_lifecycle_state(agent_id).await {
            Ok(row) => row,
            Err(e) => {
                tracing::error!("Failed to read lifecycle state for {}: {:#}", agent_id, e);
                return Ok(refuse(
                    &msg.id,
                    AgentLifecycleErrorCode::CoordinationFailed,
                    "Failed to read Agent lifecycle state",
                ));
            }
        };

        match (live, lifecycle) {
            (Some(agent), Some(state)) => {
                let mut view = crate::server::agent_view::agent_to_view(&agent);
                view.registry_revision = Some(state.registry_revision);
                view.connectivity_generation = Some(state.connectivity_generation);
                let reply = AgentGetReply::Found(Box::new(AgentGetResponse {
                    agent: Some(view),
                    registry_revision: state.registry_revision,
                    connectivity_generation: state.connectivity_generation,
                    tombstone: state.to_tombstone_info(),
                }));
                Ok(reply_json(
                    &msg.id,
                    "server.agent.get",
                    serde_json::to_value(&reply).unwrap_or_default(),
                ))
            }
            (Some(agent), None) => {
                let view = crate::server::agent_view::agent_to_view(&agent);
                let reply = AgentGetReply::Found(Box::new(AgentGetResponse {
                    agent: Some(view),
                    registry_revision: agent.registry_revision,
                    connectivity_generation: agent.connectivity_generation,
                    tombstone: None,
                }));
                Ok(reply_json(
                    &msg.id,
                    "server.agent.get",
                    serde_json::to_value(&reply).unwrap_or_default(),
                ))
            }
            (None, Some(state)) if state.tombstoned => {
                let reply = AgentGetReply::Found(Box::new(AgentGetResponse {
                    agent: None,
                    registry_revision: state.registry_revision,
                    connectivity_generation: state.connectivity_generation,
                    tombstone: state.to_tombstone_info(),
                }));
                Ok(reply_json(
                    &msg.id,
                    "server.agent.get",
                    serde_json::to_value(&reply).unwrap_or_default(),
                ))
            }
            _ => Ok(refuse(
                &msg.id,
                AgentLifecycleErrorCode::NotFound,
                format!("Agent '{agent_id}' not found"),
            )),
        }
    }
}
