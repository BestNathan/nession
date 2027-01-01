//! One versioned Server Protocol Unit.
//! Route identity, version and execution policy are owned by routes.rs.

use super::{
    info, json, reply_json, warn, ClientSessionSandboxReturnPayload, ConnectionHandler, Duration,
    HandlerAction, ProtocolMessage, SandboxActionErrorKind, SandboxActionResult,
};

/// A focus switch reads the context and selects a Window/Pane; no host
/// resources are prepared.
const SANDBOX_RETURN_TIMEOUT: Duration = Duration::from_secs(15);

impl ConnectionHandler {
    /// Handle `server.session.sandbox.return-to-native` — focus the preserved
    /// Native Pane of the current Sandbox execution.
    pub(super) async fn handle_client_session_sandbox_return(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        let id = msg.id.clone();
        let refuse = |kind: SandboxActionErrorKind, error: &str| {
            reply_json(
                &id,
                "server.session.sandbox.return-to-native",
                serde_json::to_value(SandboxActionResult {
                    success: false,
                    error_kind: Some(kind),
                    error: Some(error.to_string()),
                    field_errors: None,
                    context: None,
                })
                .unwrap_or_else(|_| json!({ "success": false, "error": "refused" })),
            )
        };
        if !self.authenticated_client {
            warn!("Unauthenticated client requested Return to Native");
            return Ok(refuse(
                SandboxActionErrorKind::Unavailable,
                "Not authenticated",
            ));
        }
        let Ok(payload) = serde_json::from_value::<ClientSessionSandboxReturnPayload>(msg.payload)
        else {
            return Ok(refuse(
                SandboxActionErrorKind::Invalid,
                "session_id is required",
            ));
        };
        if payload.session_id.is_empty() {
            return Ok(refuse(
                SandboxActionErrorKind::Invalid,
                "session_id is required",
            ));
        }
        let (agent_id, session_name) = match self.sandbox_session_target(&payload.session_id).await
        {
            Ok(target) => target,
            Err(error) => {
                return Ok(refuse(SandboxActionErrorKind::Unavailable, &error));
            }
        };

        info!(
            "Return to Native Pane: agent_id={}, session_name={}",
            agent_id, session_name
        );
        match self
            .call_agent_typed::<crate::server::agent_rpc::AgentSandboxReturnToNativeSpec>(
                &agent_id,
                &crate::server::agent_rpc::AgentSandboxReturnToNativeRequest { session_name },
                SANDBOX_RETURN_TIMEOUT,
            )
            .await
        {
            Ok(response) if response.success => match response.result {
                Some(result) => Ok(reply_json(
                    &id,
                    "server.session.sandbox.return-to-native",
                    serde_json::to_value(result)
                        .unwrap_or_else(|_| json!({ "success": false, "error": "refused" })),
                )),
                None => {
                    warn!("Agent returned an unreadable Return to Native result");
                    Ok(refuse(
                        SandboxActionErrorKind::Failed,
                        "Agent returned an unreadable Return to Native result",
                    ))
                }
            },
            Ok(response) => {
                let message = response
                    .error
                    .as_deref()
                    .unwrap_or("Agent could not return to the Native Pane");
                Ok(refuse(SandboxActionErrorKind::Failed, message))
            }
            Err(crate::server::agent_rpc::AgentRpcError::Response(err)) => {
                warn!("Agent returned an unreadable Return to Native result: {err}");
                Ok(refuse(
                    SandboxActionErrorKind::Failed,
                    "Agent returned an unreadable Return to Native result",
                ))
            }
            Err(error) => Ok(refuse(
                SandboxActionErrorKind::Unavailable,
                &error.to_string(),
            )),
        }
    }
}
