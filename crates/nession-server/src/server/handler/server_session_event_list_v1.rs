//! One versioned Server Protocol Unit.
//! Route identity, version and execution policy are owned by routes.rs.

use super::{reply_json, warn, ConnectionHandler, HandlerAction, ProtocolMessage};
use crate::events::EventAclScope;
use nession_protocol::contracts::session::v1::{
    ClientSessionEventListPayload, ClientSessionEventListResponse, SessionEventErrorCode,
};

const WIRE: &str = "server.session.event.list";

fn reply(id: &str, response: ClientSessionEventListResponse) -> HandlerAction {
    reply_json(
        id,
        WIRE,
        serde_json::to_value(&response).unwrap_or(serde_json::json!({
            "ok": false,
            "store_epoch": "",
            "retention_floor_offset": "0",
            "high_watermark_offset": "0",
            "scanned_through_offset": "0",
            "events": [],
            "open_attention": [],
            "execution_states": [],
            "project_attention_counts": [],
            "error_code": "storage_unavailable",
            "error": "failed to serialize event list response",
        })),
    )
}

impl ConnectionHandler {
    /// Handle `server.session.event.list` — bounded historical query and
    /// consistent open-attention/execution snapshot (#5581, #5658).
    pub(super) async fn handle_client_session_event_list(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            warn!("Unauthenticated client requested {WIRE}");
            return Ok(reply(
                &msg.id,
                ClientSessionEventListResponse {
                    ok: false,
                    store_epoch: String::new(),
                    retention_floor_offset: "0".to_string(),
                    high_watermark_offset: "0".to_string(),
                    scanned_through_offset: "0".to_string(),
                    events: Vec::new(),
                    open_attention: Vec::new(),
                    execution_states: Vec::new(),
                    project_attention_counts: Vec::new(),
                    error_code: Some(SessionEventErrorCode::Unauthorized),
                    error: Some("Not authenticated".to_string()),
                },
            ));
        }

        let payload: ClientSessionEventListPayload = match serde_json::from_value(msg.payload) {
            Ok(parsed) => parsed,
            Err(error) => {
                return Ok(reply(
                    &msg.id,
                    ClientSessionEventListResponse {
                        ok: false,
                        store_epoch: String::new(),
                        retention_floor_offset: "0".to_string(),
                        high_watermark_offset: "0".to_string(),
                        scanned_through_offset: "0".to_string(),
                        events: Vec::new(),
                        open_attention: Vec::new(),
                        execution_states: Vec::new(),
                        project_attention_counts: Vec::new(),
                        error_code: Some(SessionEventErrorCode::InvalidPayload),
                        error: Some(format!("invalid event list query: {error}")),
                    },
                ));
            }
        };

        let principal = self
            .browser_client_id
            .clone()
            .unwrap_or_else(|| "ws-client".to_string());
        let acl = EventAclScope::full(principal);

        match self
            .db
            .events()
            .list_events_and_snapshot(&acl, &payload, &self.agent_registry)
            .await
        {
            Ok(response) => Ok(reply(&msg.id, response)),
            Err(error) => {
                warn!("Failed to read Session events: {error:#}");
                Ok(reply(
                    &msg.id,
                    ClientSessionEventListResponse {
                        ok: false,
                        store_epoch: String::new(),
                        retention_floor_offset: "0".to_string(),
                        high_watermark_offset: "0".to_string(),
                        scanned_through_offset: "0".to_string(),
                        events: Vec::new(),
                        open_attention: Vec::new(),
                        execution_states: Vec::new(),
                        project_attention_counts: Vec::new(),
                        error_code: Some(SessionEventErrorCode::StorageUnavailable),
                        error: Some("event storage unavailable".to_string()),
                    },
                ))
            }
        }
    }
}
