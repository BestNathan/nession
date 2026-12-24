//! One versioned Server Protocol Unit (`server.timer.assignments` v1).
//! Route identity, version and execution policy are owned by routes.rs.

use super::timer::parse_timer_payload;
use super::{json, reply_json, ConnectionHandler, HandlerAction, ProtocolMessage};
use nession_protocol::contracts::timer::v1::TimerAssignmentsPayload;

const WIRE: &str = "server.timer.assignments";

impl ConnectionHandler {
    pub(super) async fn handle_client_timer_assignments(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(reply_json(
                &msg.id,
                WIRE,
                json!({ "assignments": [], "error": "Not authenticated" }),
            ));
        }
        let payload: TimerAssignmentsPayload = match parse_timer_payload(&msg.id, WIRE, msg.payload)
        {
            Ok(p) => p,
            Err(_) => {
                return Ok(reply_json(
                    &msg.id,
                    WIRE,
                    json!({ "assignments": [], "error": "Malformed timer assignments payload" }),
                ))
            }
        };

        // When targeting a specific Agent, opportunistically refresh live
        // observed status via `agent.timer.status` before reading back the
        // fenced Server projection.
        if let Some(agent_id) = payload.agent_id.as_deref() {
            self.query_agent_timer_status(agent_id, payload.timer_id.as_deref())
                .await;
        }

        match self
            .timer_service()
            .assignments(payload.timer_id.as_deref(), payload.agent_id.as_deref())
            .await
        {
            Ok(assignments) => Ok(reply_json(
                &msg.id,
                WIRE,
                json!({ "assignments": assignments }),
            )),
            Err(e) => Ok(reply_json(
                &msg.id,
                WIRE,
                json!({ "assignments": [], "error": e.message }),
            )),
        }
    }
}
