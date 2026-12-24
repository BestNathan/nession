//! One versioned Server Protocol Unit (`server.timer.get` v1).
//! Route identity, version and execution policy are owned by routes.rs.

use super::timer::{parse_timer_payload, timer_error_reply, timer_unauthenticated_reply};
use super::{json, reply_json, ConnectionHandler, HandlerAction, ProtocolMessage};
use nession_protocol::contracts::timer::v1::{TimerErrorKind, TimerGetPayload};

const WIRE: &str = "server.timer.get";

impl ConnectionHandler {
    pub(super) async fn handle_client_timer_get(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(timer_unauthenticated_reply(&msg.id, WIRE));
        }
        let payload: TimerGetPayload = match parse_timer_payload(&msg.id, WIRE, msg.payload) {
            Ok(p) => p,
            Err(reply) => return Ok(reply),
        };
        match self.timer_service().get(&payload.timer_id).await {
            Ok(Some((timer, assignment))) => Ok(reply_json(
                &msg.id,
                WIRE,
                json!({
                    "success": true,
                    "timer": timer,
                    "assignment": assignment,
                }),
            )),
            Ok(None) => Ok(timer_error_reply(
                &msg.id,
                WIRE,
                TimerErrorKind::NotFound,
                &format!("timer `{}` not found", payload.timer_id),
            )),
            Err(e) => Ok(timer_error_reply(&msg.id, WIRE, e.kind, &e.message)),
        }
    }
}
