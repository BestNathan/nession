//! One versioned Server Protocol Unit.
//! Route identity, version and execution policy are owned by routes.rs.

use super::{
    session_env_effective_reply, ClientSessionEnvEffectiveGetPayload,
    ClientSessionEnvEffectiveResponsePayload, ConnectionHandler, HandlerAction, ProtocolMessage,
};
use nession_protocol::contracts::env::v1::SessionEnvEffectiveObservation;

impl ConnectionHandler {
    /// Handle `server.session.env.effective.get` — the environment the Agent
    /// has actually applied to one Session.
    ///
    /// The request is addressed by the canonical Session identity and is only
    /// answered for a Session the registry still knows. The Agent observes; the
    /// Server relays. `include_values` does not grant anything: the Agent emits
    /// values only for keys its operator explicitly allowlisted.
    pub(super) async fn handle_client_session_env_effective_get(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        let refusal = |session_id: &str, error: &str| {
            session_env_effective_reply(
                &msg.id,
                ClientSessionEnvEffectiveResponsePayload {
                    session_id: session_id.to_string(),
                    success: false,
                    effective: None,
                    error: Some(error.to_string()),
                },
            )
        };
        if !self.authenticated_client {
            return Ok(refusal("", "Not authenticated"));
        }
        let Ok(ClientSessionEnvEffectiveGetPayload {
            session_id,
            include_values,
        }) = serde_json::from_value(msg.payload)
        else {
            return Ok(refusal("", "session_id is required"));
        };
        if session_id.is_empty() {
            return Ok(refusal("", "session_id is required"));
        }
        let (agent_id, session_name) = match Self::session_agent_and_name(&session_id) {
            Ok(parts) => parts,
            Err(error) => return Ok(refusal(&session_id, &error)),
        };
        if self.session_registry.get(&session_id).await.is_none() {
            return Ok(refusal(
                &session_id,
                &format!("Session '{session_id}' not found"),
            ));
        }

        match self
            .agent_command(
                &agent_id,
                "agent.session.env.effective.get",
                serde_json::json!({
                    "name": session_name,
                    "include_values": include_values,
                }),
            )
            .await
        {
            Ok(value) => {
                let effective = value.get("effective").and_then(|effective| {
                    serde_json::from_value::<SessionEnvEffectiveObservation>(effective.clone()).ok()
                });
                match effective {
                    Some(effective) => Ok(session_env_effective_reply(
                        &msg.id,
                        ClientSessionEnvEffectiveResponsePayload {
                            session_id,
                            success: true,
                            effective: Some(effective),
                            error: None,
                        },
                    )),
                    None => Ok(refusal(
                        &session_id,
                        "the Agent did not return an effective environment observation",
                    )),
                }
            }
            Err(error) => Ok(refusal(
                &session_id,
                &format!("the Agent could not report the effective environment: {error}"),
            )),
        }
    }
}
