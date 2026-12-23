//! One versioned Server Protocol Unit.
//! Route identity, version and execution policy are owned by routes.rs.

use super::{reply_json, warn, ConnectionHandler, HandlerAction, ProtocolMessage};
use crate::events::EventAclScope;
use nession_protocol::contracts::session::v1::{
    ClientSessionEventAckPayload, ClientSessionEventAckResponse, SessionEventErrorCode,
};

const WIRE: &str = "server.session.event.ack";

fn reply(id: &str, response: ClientSessionEventAckResponse) -> HandlerAction {
    reply_json(
        id,
        WIRE,
        serde_json::to_value(&response).unwrap_or(serde_json::json!({
            "ok": false,
            "subscription_id": response.subscription_id,
            "idempotent": false,
            "error_code": "storage_unavailable",
            "error": "failed to serialize event ack response",
        })),
    )
}

impl ConnectionHandler {
    /// Handle `server.session.event.ack` — cumulative, lease-fenced durable
    /// consumer acknowledgement (#5581 SC-04).
    pub(super) async fn handle_client_session_event_ack(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            warn!("Unauthenticated client requested {WIRE}");
            return Ok(reply(
                &msg.id,
                ClientSessionEventAckResponse {
                    ok: false,
                    subscription_id: String::new(),
                    committed_offset: None,
                    lease_generation: None,
                    idempotent: false,
                    error_code: Some(SessionEventErrorCode::Unauthorized),
                    error: Some("Not authenticated".to_string()),
                },
            ));
        }

        let payload: ClientSessionEventAckPayload = match serde_json::from_value(msg.payload) {
            Ok(parsed) => parsed,
            Err(error) => {
                return Ok(reply(
                    &msg.id,
                    ClientSessionEventAckResponse {
                        ok: false,
                        subscription_id: String::new(),
                        committed_offset: None,
                        lease_generation: None,
                        idempotent: false,
                        error_code: Some(SessionEventErrorCode::InvalidPayload),
                        error: Some(format!("invalid event ack payload: {error}")),
                    },
                ));
            }
        };

        let principal = self
            .browser_client_id
            .clone()
            .unwrap_or_else(|| "ws-client".to_string());
        let acl = EventAclScope::full(principal);
        let now_ms = chrono::Utc::now().timestamp_millis();

        match self
            .db
            .events()
            .ack_subscription(&acl, payload, now_ms)
            .await
        {
            Ok(response) => Ok(reply(&msg.id, response)),
            Err(error) => {
                warn!("Failed to commit Session event ACK: {error:#}");
                Ok(reply(
                    &msg.id,
                    ClientSessionEventAckResponse {
                        ok: false,
                        subscription_id: String::new(),
                        committed_offset: None,
                        lease_generation: None,
                        idempotent: false,
                        error_code: Some(SessionEventErrorCode::StorageUnavailable),
                        error: Some("event storage unavailable".to_string()),
                    },
                ))
            }
        }
    }
}
