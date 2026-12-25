//! One versioned Server Protocol Unit (`server.agent.reenroll`, #5660).
//! Route identity, version and execution policy are owned by routes.rs.

use nession_protocol::contracts::agent::v1::{
    AgentLifecycleError, AgentLifecycleErrorCode, AgentReenrollPayload, AgentReenrollReply,
    AgentReenrollResponse,
};

use super::{info, reply_json, ConnectionHandler, HandlerAction, ProtocolMessage};

fn refuse(id: &str, code: AgentLifecycleErrorCode, error: impl Into<String>) -> HandlerAction {
    let payload = AgentReenrollReply::Refused(AgentLifecycleError {
        success: false,
        code,
        error: error.into(),
        current_revision: None,
        current_connectivity_generation: None,
        blockers: None,
    });
    reply_json(
        id,
        "server.agent.reenroll",
        serde_json::to_value(&payload).unwrap_or_default(),
    )
}

impl ConnectionHandler {
    /// Handle `server.agent.reenroll` — explicitly authorize a tombstoned Agent
    /// to register again on a higher connectivity generation (#5660).
    pub(super) async fn handle_client_agent_reenroll(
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

        let payload: AgentReenrollPayload = match serde_json::from_value(msg.payload) {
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

        let actor = self
            .browser_client_id
            .clone()
            .unwrap_or_else(|| "authenticated_client".to_string());

        match self.db.authorize_agent_reenroll(agent_id, &actor).await {
            Ok(Some(state)) => {
                info!(
                    agent_id = %agent_id,
                    registry_revision = state.registry_revision,
                    min_connectivity_generation = state.min_connectivity_generation,
                    "Explicit re-enrollment authorized for Agent"
                );
                let reply = AgentReenrollReply::Authorized(AgentReenrollResponse {
                    success: true,
                    agent_id: state.agent_id,
                    registry_revision: state.registry_revision,
                    min_connectivity_generation: state.min_connectivity_generation,
                });
                Ok(reply_json(
                    &msg.id,
                    "server.agent.reenroll",
                    serde_json::to_value(&reply).unwrap_or_default(),
                ))
            }
            Ok(None) => Ok(refuse(
                &msg.id,
                AgentLifecycleErrorCode::NotFound,
                format!("No lifecycle record found for Agent '{agent_id}'"),
            )),
            Err(e) => {
                tracing::error!(
                    "Failed to authorize re-enrollment for {}: {:#}",
                    agent_id,
                    e
                );
                Ok(refuse(
                    &msg.id,
                    AgentLifecycleErrorCode::CoordinationFailed,
                    "Failed to authorize Agent re-enrollment",
                ))
            }
        }
    }
}
