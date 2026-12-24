//! One versioned Server Protocol Unit (`server.timer.runs` v1).
//! Route identity, version and execution policy are owned by routes.rs.

use super::timer::{parse_timer_payload, timer_reply};
use super::{ConnectionHandler, HandlerAction, ProtocolMessage};
use nession_protocol::contracts::timer::v1::{TimerRunsListPayload, TimerRunsListResponsePayload};

const WIRE: &str = "server.timer.runs";

impl ConnectionHandler {
    pub(super) async fn handle_client_timer_runs(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(timer_reply(
                &msg.id,
                WIRE,
                &TimerRunsListResponsePayload {
                    success: false,
                    runs: Vec::new(),
                    last_outcome: None,
                    next_due_at_ms: None,
                    error: Some("authentication required".into()),
                },
            ));
        }
        let payload: TimerRunsListPayload = match parse_timer_payload(&msg.id, WIRE, msg.payload) {
            Ok(p) => p,
            Err(reply) => return Ok(reply),
        };
        let resp = match self
            .timer_service()
            .list_runs(&payload.timer_id, payload.limit)
            .await
        {
            Ok(r) => r,
            Err(e) => TimerRunsListResponsePayload {
                success: false,
                runs: Vec::new(),
                last_outcome: None,
                next_due_at_ms: None,
                error: Some(e.message),
            },
        };
        Ok(timer_reply(&msg.id, WIRE, &resp))
    }
}
