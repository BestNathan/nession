//! One versioned Server Protocol Unit.
//! Route identity, version and execution policy are owned by routes.rs.

use super::{reply_json, warn, ConnectionHandler, HandlerAction, ProtocolMessage};
use crate::events::EventAclScope;
use nession_protocol::contracts::session::v1::{
    ClientSessionEventSubscribePayload, ClientSessionEventSubscribeResponse, SessionEventErrorCode,
};

const WIRE: &str = "server.session.event.subscribe";

fn reply(id: &str, response: ClientSessionEventSubscribeResponse) -> HandlerAction {
    reply_json(
        id,
        WIRE,
        serde_json::to_value(&response).unwrap_or(serde_json::json!({
            "ok": false,
            "store_epoch": "",
            "retention_floor_offset": "0",
            "high_watermark_offset": "0",
            "error_code": "storage_unavailable",
            "error": "failed to serialize event subscribe response",
        })),
    )
}

impl ConnectionHandler {
    /// Handle `server.session.event.subscribe` — durable owner-scoped Session
    /// Event subscription management (`create`/`get`/`list`/`delete`/`reset`, #5581).
    pub(super) async fn handle_client_session_event_subscribe(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            warn!("Unauthenticated client requested {WIRE}");
            return Ok(reply(
                &msg.id,
                ClientSessionEventSubscribeResponse {
                    ok: false,
                    subscription: None,
                    subscriptions: Vec::new(),
                    store_epoch: String::new(),
                    retention_floor_offset: "0".to_string(),
                    high_watermark_offset: "0".to_string(),
                    error_code: Some(SessionEventErrorCode::Unauthorized),
                    error: Some("Not authenticated".to_string()),
                },
            ));
        }

        let payload: ClientSessionEventSubscribePayload = match serde_json::from_value(msg.payload)
        {
            Ok(parsed) => parsed,
            Err(error) => {
                return Ok(reply(
                    &msg.id,
                    ClientSessionEventSubscribeResponse {
                        ok: false,
                        subscription: None,
                        subscriptions: Vec::new(),
                        store_epoch: String::new(),
                        retention_floor_offset: "0".to_string(),
                        high_watermark_offset: "0".to_string(),
                        error_code: Some(SessionEventErrorCode::InvalidPayload),
                        error: Some(format!("invalid event subscribe payload: {error}")),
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
            .handle_subscription_action(&acl, payload.action, now_ms)
            .await
        {
            Ok(response) => Ok(reply(&msg.id, response)),
            Err(error) => {
                warn!("Failed to manage Session event subscription: {error:#}");
                Ok(reply(
                    &msg.id,
                    ClientSessionEventSubscribeResponse {
                        ok: false,
                        subscription: None,
                        subscriptions: Vec::new(),
                        store_epoch: String::new(),
                        retention_floor_offset: "0".to_string(),
                        high_watermark_offset: "0".to_string(),
                        error_code: Some(SessionEventErrorCode::StorageUnavailable),
                        error: Some("event storage unavailable".to_string()),
                    },
                ))
            }
        }
    }
}
