//! One versioned Server Protocol Unit (`server.timer.list` v1).
//! Route identity, version and execution policy are owned by routes.rs.

use super::timer::parse_timer_payload;
use super::{json, reply_json, ConnectionHandler, HandlerAction, ProtocolMessage};
use nession_protocol::contracts::timer::v1::TimerListPayload;

const WIRE: &str = "server.timer.list";

impl ConnectionHandler {
    pub(super) async fn handle_client_timer_list(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(reply_json(
                &msg.id,
                WIRE,
                json!({ "timers": [], "error": "Not authenticated" }),
            ));
        }
        let payload: TimerListPayload = match parse_timer_payload(&msg.id, WIRE, msg.payload) {
            Ok(p) => p,
            Err(_) => {
                return Ok(reply_json(
                    &msg.id,
                    WIRE,
                    json!({ "timers": [], "error": "Malformed timer list payload" }),
                ))
            }
        };
        match self
            .timer_service()
            .list(
                payload.project_id.as_deref(),
                payload.agent_id.as_deref(),
                payload.include_deleted,
            )
            .await
        {
            Ok(timers) => Ok(reply_json(&msg.id, WIRE, json!({ "timers": timers }))),
            Err(e) => Ok(reply_json(
                &msg.id,
                WIRE,
                json!({ "timers": [], "error": e.message }),
            )),
        }
    }
}
