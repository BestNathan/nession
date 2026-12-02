//! One versioned Server Protocol Unit.
//! Route identity, version and execution policy are owned by routes.rs.

use super::{
    json, session_input_reply, session_relay_error_kind, ClientSessionInputPayload,
    ConnectionHandler, Duration, HandlerAction, ProtocolMessage, SessionInputResponse,
    WebSessionInputResponse,
};

impl ConnectionHandler {
    /// Handle `server.session.input` — relay one validated input batch to the
    /// Agent that owns the Session writer (#4860).
    ///
    /// The Server authorizes the Session target and relays the typed batch.
    /// The Agent validates the whole batch, establishes the canonical
    /// ControlLease and writes through its Session runtime; a delivered
    /// receipt (including `refused`/`unknown`) is forwarded as the answer.
    pub(super) async fn handle_client_session_input(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(session_input_reply(
                &msg.id,
                WebSessionInputResponse {
                    success: false,
                    error: Some("Not authenticated".to_string()),
                    error_kind: Some("unauthorized".to_string()),
                    input: None,
                },
            ));
        }

        let Ok(ClientSessionInputPayload {
            session_id,
            expected_instance_id,
            actions,
            take_control,
        }) = serde_json::from_value::<ClientSessionInputPayload>(msg.payload)
        else {
            return Ok(session_input_reply(
                &msg.id,
                WebSessionInputResponse {
                    success: false,
                    error: Some(
                        "Invalid input request. Expected session_id, expected_instance_id and a \
                         typed action list"
                            .to_string(),
                    ),
                    error_kind: Some("invalid".to_string()),
                    input: None,
                },
            ));
        };

        let (agent_id, session_name) = match self.resolve_session_relay_target(&session_id).await {
            Ok(target) => target,
            Err((kind, message)) => {
                return Ok(session_input_reply(
                    &msg.id,
                    WebSessionInputResponse {
                        success: false,
                        error: Some(message),
                        error_kind: Some(kind),
                        input: None,
                    },
                ));
            }
        };

        // Input may wait on the Session's keyed lane and a scoped attach; the
        // Agent bounds each write, so the relay's window is wider than a
        // prompt query but finite.
        let response = self
            .agent_command_with_timeout(
                &agent_id,
                "agent.session.input",
                json!({
                    "name": session_name,
                    "expected_instance_id": expected_instance_id,
                    "actions": actions,
                    "take_control": take_control,
                }),
                Duration::from_secs(30),
            )
            .await;

        let payload = match response {
            Ok(response) => {
                let success = response
                    .get("success")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false);
                let error = response
                    .get("error")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string);
                let error_kind = response
                    .get("error_kind")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string);
                if !success {
                    WebSessionInputResponse {
                        success: false,
                        error,
                        error_kind,
                        input: None,
                    }
                } else {
                    match response
                        .get("input")
                        .filter(|value| !value.is_null())
                        .cloned()
                        .map(serde_json::from_value::<SessionInputResponse>)
                    {
                        Some(Ok(receipt)) => WebSessionInputResponse {
                            success: true,
                            // A refused or unproven delivery still carries its
                            // typed receipt and the owner's own explanation.
                            error: receipt.error.clone(),
                            error_kind: receipt.error_kind.clone(),
                            input: Some(receipt),
                        },
                        _ => WebSessionInputResponse {
                            success: false,
                            error: Some("Agent answered without a typed input receipt".to_string()),
                            error_kind: Some("unavailable".to_string()),
                            input: None,
                        },
                    }
                }
            }
            Err(error) => WebSessionInputResponse {
                success: false,
                error_kind: Some(session_relay_error_kind(&error).to_string()),
                error: Some(error),
                input: None,
            },
        };
        Ok(session_input_reply(&msg.id, payload))
    }
}
