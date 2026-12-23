//! One versioned Server Protocol Unit.
//! Route identity, version and execution policy are owned by routes.rs.

use super::{reply_json, warn, ConnectionHandler, HandlerAction, ProtocolMessage};
use crate::events::EventAclScope;
use nession_protocol::contracts::session::v1::{
    ClientSessionAttentionActPayload, ClientSessionAttentionActResponse, SessionEventErrorCode,
};

const WIRE: &str = "server.session.attention.act";

fn reply(id: &str, response: ClientSessionAttentionActResponse) -> HandlerAction {
    reply_json(
        id,
        WIRE,
        serde_json::to_value(&response).unwrap_or(serde_json::json!({
            "ok": false,
            "error_code": "storage_unavailable",
            "error": "failed to serialize attention action response",
        })),
    )
}

impl ConnectionHandler {
    /// Handle `server.session.attention.act` — revision- and instance-fenced
    /// attention state transition (#5658 SC-03, SC-06).
    pub(super) async fn handle_client_session_attention_act(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            warn!("Unauthenticated client requested {WIRE}");
            return Ok(reply(
                &msg.id,
                ClientSessionAttentionActResponse {
                    ok: false,
                    request: None,
                    current_revision: None,
                    error_code: Some(SessionEventErrorCode::Unauthorized),
                    error: Some("Not authenticated".to_string()),
                },
            ));
        }

        let mut payload: ClientSessionAttentionActPayload =
            match serde_json::from_value(msg.payload) {
                Ok(parsed) => parsed,
                Err(error) => {
                    return Ok(reply(
                        &msg.id,
                        ClientSessionAttentionActResponse {
                            ok: false,
                            request: None,
                            current_revision: None,
                            error_code: Some(SessionEventErrorCode::InvalidPayload),
                            error: Some(format!("invalid attention action payload: {error}")),
                        },
                    ));
                }
            };

        // Untrusted browser connections cannot claim provider/runtime/workflow
        // source authority over WebSocket (#5658 Domain & SC-06); only embedded
        // trusted orchestration or Agent-published `attention.resolved` events
        // hold source authority.
        if !self.embedded_mcp {
            payload.authority = None;
        }

        let principal = self
            .browser_client_id
            .clone()
            .unwrap_or_else(|| "ws-client".to_string());
        let acl = EventAclScope::full(principal);
        let now_ms = chrono::Utc::now().timestamp_millis();

        match self
            .db
            .events()
            .act_on_attention(
                &acl,
                payload,
                &self.agent_registry,
                &self.session_registry,
                now_ms,
            )
            .await
        {
            Ok(response) => Ok(reply(&msg.id, response)),
            Err(error) => {
                warn!("Failed to execute attention action: {error:#}");
                Ok(reply(
                    &msg.id,
                    ClientSessionAttentionActResponse {
                        ok: false,
                        request: None,
                        current_revision: None,
                        error_code: Some(SessionEventErrorCode::StorageUnavailable),
                        error: Some("event storage unavailable".to_string()),
                    },
                ))
            }
        }
    }
}
