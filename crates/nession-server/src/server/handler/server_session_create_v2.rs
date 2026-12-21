//! Versioned wire admission for explicit-scope Session creation.

use super::{
    server_session_create_v1::refusal, session_create_reply, ConnectionHandler, HandlerAction,
    ProtocolMessage,
};
use nession_protocol::contracts::session::{
    v1::{SessionCreateContextError, SessionCreateScope},
    v2::ScopedSessionCreate,
};

use serde::Deserialize;

impl ConnectionHandler {
    pub(super) async fn handle_client_scoped_session_create(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(session_create_reply(&msg.id, refusal("Not authenticated")));
        }
        if let Err(error) = ScopedSessionCreate::deserialize(&msg.payload) {
            let invalid_scope = msg
                .payload
                .get("scope")
                .is_none_or(|scope| SessionCreateScope::deserialize(scope).is_err());
            let mut reply = refusal(&format!("Invalid scoped Session create: {error}"));
            if invalid_scope {
                reply.context_error = Some(SessionCreateContextError::ProjectContextRequired);
            }
            tracing::info!(correlation_id = %msg.id, context_error = ?reply.context_error, "Invalid scoped Session create request");
            return Ok(session_create_reply(&msg.id, reply));
        }
        self.create_with_project_context(msg, None).await
    }
}
