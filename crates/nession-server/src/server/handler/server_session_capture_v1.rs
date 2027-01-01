//! One versioned Server Protocol Unit.
//! Route identity, version and execution policy are owned by routes.rs.

use super::{
    session_capture_reply, session_relay_error_kind, ClientSessionCapturePayload,
    ConnectionHandler, Duration, HandlerAction, ProtocolMessage, WebSessionCaptureResponse,
};

impl ConnectionHandler {
    /// Handle `server.session.capture` — relay one Session capture to the
    /// Agent that owns it (#4860).
    ///
    /// The Server authorizes the Session target (authenticated client,
    /// registered online Agent) and relays the typed request. The Agent owns
    /// the snapshot, the durable incarnation fence and every Session-level
    /// refusal; the Server validates the Agent's answer into the shared
    /// response type before forwarding it.
    pub(super) async fn handle_client_session_capture(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(session_capture_reply(
                &msg.id,
                WebSessionCaptureResponse {
                    success: false,
                    error: Some("Not authenticated".to_string()),
                    error_kind: Some("unauthorized".to_string()),
                    capture: None,
                },
            ));
        }

        let Ok(ClientSessionCapturePayload {
            session_id,
            expected_instance_id,
            mode,
            history_lines,
        }) = serde_json::from_value::<ClientSessionCapturePayload>(msg.payload)
        else {
            return Ok(session_capture_reply(
                &msg.id,
                WebSessionCaptureResponse {
                    success: false,
                    error: Some(
                        "Invalid capture request. Expected session_id, expected_instance_id and \
                         a valid mode"
                            .to_string(),
                    ),
                    error_kind: Some("invalid".to_string()),
                    capture: None,
                },
            ));
        };

        let (agent_id, session_name) = match self.resolve_session_relay_target(&session_id).await {
            Ok(target) => target,
            Err((kind, message)) => {
                return Ok(session_capture_reply(
                    &msg.id,
                    WebSessionCaptureResponse {
                        success: false,
                        error: Some(message),
                        error_kind: Some(kind),
                        capture: None,
                    },
                ));
            }
        };

        // Capture is a read; the Agent bounds its own tmux reads, so the
        // relay's deadline is only the transport ceiling.
        let response = self
            .call_agent_typed::<crate::server::agent_rpc::AgentSessionCaptureSpec>(
                &agent_id,
                &crate::server::agent_rpc::AgentSessionCaptureRequest {
                    name: session_name,
                    expected_instance_id,
                    mode,
                    history_lines,
                },
                Duration::from_secs(15),
            )
            .await;

        let payload = match response {
            Ok(response) => {
                if !response.success {
                    WebSessionCaptureResponse {
                        success: false,
                        error: response.error,
                        error_kind: response.error_kind,
                        capture: None,
                    }
                } else {
                    // The Agent's snapshot must satisfy its typed contract; an
                    // unreadable one is a backend failure, never a partial
                    // capture presented as success.
                    match response.capture {
                        Some(capture) => WebSessionCaptureResponse {
                            success: true,
                            error: None,
                            error_kind: None,
                            capture: Some(capture),
                        },
                        None => WebSessionCaptureResponse {
                            success: false,
                            error: Some(
                                "Agent answered without a typed capture snapshot".to_string(),
                            ),
                            error_kind: Some("unavailable".to_string()),
                            capture: None,
                        },
                    }
                }
            }
            Err(crate::server::agent_rpc::AgentRpcError::Response(_)) => {
                WebSessionCaptureResponse {
                    success: false,
                    error: Some("Agent answered without a typed capture snapshot".to_string()),
                    error_kind: Some("unavailable".to_string()),
                    capture: None,
                }
            }
            Err(error) => {
                let text = error.to_string();
                WebSessionCaptureResponse {
                    success: false,
                    error_kind: Some(session_relay_error_kind(&text).to_string()),
                    error: Some(text),
                    capture: None,
                }
            }
        };
        Ok(session_capture_reply(&msg.id, payload))
    }
}
