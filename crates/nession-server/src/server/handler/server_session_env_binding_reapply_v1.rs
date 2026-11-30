//! One versioned Server Protocol Unit.
//! Route identity, version and execution policy are owned by routes.rs.

use super::{
    session_env_binding_reply, ClientSessionEnvBindingReapplyPayload,
    ClientSessionEnvBindingResponsePayload, ConnectionHandler, HandlerAction, ProtocolMessage,
    SessionEnvBindingRefusalKind,
};

impl ConnectionHandler {
    /// Handle `server.session.env.binding.reapply` — re-resolve the currently
    /// desired profiles and materialize a new revision.
    ///
    /// This is the explicit operation after a profile edit. An ordinary save
    /// does not advance any Session's materialization.
    pub(super) async fn handle_client_session_env_binding_reapply(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        let refusal = |error: &str| {
            session_env_binding_reply(
                &msg.id,
                "server.session.env.binding.reapply",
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
        let Ok(ClientSessionEnvBindingReapplyPayload {
            session_id,
            expected_revision,
        }) = serde_json::from_value(msg.payload)
        else {
            return Ok(refusal("session_id is required"));
        };
        if session_id.is_empty() {
            return Ok(refusal("session_id is required"));
        }

        let record = match self.env_service.bindings.get(&session_id).await {
            Ok(Some(record)) => record,
            Ok(None) => {
                // Reapplying an empty binding is a valid no-op; there is
                // nothing to resolve and no revision to advance. A version-aware
                // caller that read a non-zero revision has still lost a race
                // (the binding was cleared or never existed), so it is told
                // exactly that instead of silently succeeding.
                if let Some(expected) = expected_revision {
                    if expected != 0 {
                        return Ok(session_env_binding_reply(
                            &msg.id,
                            "server.session.env.binding.reapply",
                            ClientSessionEnvBindingResponsePayload {
                                success: false,
                                binding: None,
                                warnings: Vec::new(),
                                error: Some(format!(
                                    "revision_conflict: expected revision {expected}, but the Session binding is now at revision 0; call get and retry with the current revision"
                                )),
                                refusal: Some(SessionEnvBindingRefusalKind::RevisionConflict),
                            },
                        ));
                    }
                }
                let binding = self.session_binding_state(&session_id).await;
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
                return Ok(session_env_binding_reply(
                    &msg.id,
                    "server.session.env.binding.reapply",
                    ClientSessionEnvBindingResponsePayload {
                        success: true,
                        binding: Some(binding),
                        warnings: Vec::new(),
                        error: None,
                        refusal: None,
                    },
                ));
            }
            Err(error) => return Ok(refusal(&format!("could not read the binding: {error:#}"))),
        };

        let refs: Vec<_> = record
            .profiles
            .iter()
            .map(|profile| profile.profile.clone())
            .collect();
        match self
            .set_session_binding(&session_id, &refs, "reapply", expected_revision)
            .await
        {
            Ok((warnings, error, binding)) => {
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
                    "server.session.env.binding.reapply",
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
                "server.session.env.binding.reapply",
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
