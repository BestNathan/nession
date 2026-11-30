//! One versioned Server Protocol Unit.
//! Route identity, version and execution policy are owned by routes.rs.

use super::{
    session_env_binding_reply, ClientSessionEnvBindingResponsePayload,
    ClientSessionEnvBindingSetPayload, ConnectionHandler, HandlerAction, ProtocolMessage,
};

impl ConnectionHandler {
    /// Handle `server.session.env.binding.set` — replace a Session's whole
    /// Environment Binding.
    ///
    /// The unit is a replacement, not an apply/unset sequence: the caller names
    /// the complete ordered selection and the Server resolves it as one
    /// revision. An empty list clears the binding.
    pub(super) async fn handle_client_session_env_binding_set(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        let refusal = |error: &str| {
            session_env_binding_reply(
                &msg.id,
                "server.session.env.binding.set",
                ClientSessionEnvBindingResponsePayload {
                    success: false,
                    binding: None,
                    warnings: Vec::new(),
                    error: Some(error.to_string()),
                    refusal: None,
                },
            )
        };
        if !self.authenticated_client {
            return Ok(refusal("Not authenticated"));
        }
        let Ok(ClientSessionEnvBindingSetPayload {
            session_id,
            profiles,
            expected_revision,
        }) = serde_json::from_value(msg.payload)
        else {
            return Ok(refusal("session_id is required"));
        };
        if session_id.is_empty() {
            return Ok(refusal("session_id is required"));
        }

        match self
            .set_session_binding(&session_id, &profiles, "attach", expected_revision)
            .await
        {
            Ok((warnings, error, binding)) => {
                // A committed revision (even one whose materialization failed)
                // is convergence worth telling other clients about. The push
                // carries identity, revisions and status only.
                self.web_client_registry.broadcast_session_env_changed(
                    &session_id,
                    Some(binding.desired_revision),
                    binding
                        .observed
                        .as_ref()
                        .map(|observed| observed.applied_revision),
                    binding
                        .observed
                        .as_ref()
                        .map(|observed| observed.status.as_str()),
                );
                Ok(session_env_binding_reply(
                    &msg.id,
                    "server.session.env.binding.set",
                    ClientSessionEnvBindingResponsePayload {
                        success: error.is_none(),
                        binding: Some(binding),
                        warnings,
                        error,
                        refusal: None,
                    },
                ))
            }
            Err(error) => Ok(session_env_binding_reply(
                &msg.id,
                "server.session.env.binding.set",
                ClientSessionEnvBindingResponsePayload {
                    success: false,
                    binding: None,
                    warnings: Vec::new(),
                    error: Some(error.message()),
                    refusal: error.refusal(),
                },
            )),
        }
    }
}
