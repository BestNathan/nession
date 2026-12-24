//! One versioned Server Protocol Unit (`server.timer.delete` v1).
//! Route identity, version and execution policy are owned by routes.rs.

use super::timer::{parse_timer_payload, timer_error_reply, timer_unauthenticated_reply};
use super::{json, reply_json, ConnectionHandler, HandlerAction, ProtocolMessage};
use nession_protocol::contracts::timer::v1::{TimerDeletePayload, TimerDeploymentStatus};

const WIRE: &str = "server.timer.delete";

impl ConnectionHandler {
    pub(super) async fn handle_client_timer_delete(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(timer_unauthenticated_reply(&msg.id, WIRE));
        }
        let payload: TimerDeletePayload = match parse_timer_payload(&msg.id, WIRE, msg.payload) {
            Ok(p) => p,
            Err(reply) => return Ok(reply),
        };
        let (agent_id, tombstone) = match self
            .timer_service()
            .delete(&payload.timer_id, payload.expected_revision)
            .await
        {
            Ok(pair) => pair,
            Err(e) => return Ok(timer_error_reply(&msg.id, WIRE, e.kind, &e.message)),
        };

        self.web_client_registry.broadcast_timers_changed(
            &tombstone.timer_id,
            Some(&agent_id),
            Some(tombstone.epoch),
            Some(tombstone.revision),
            Some(TimerDeploymentStatus::Tombstoned.as_str()),
        );

        let _ = self
            .deliver_timer_apply(
                &agent_id,
                &tombstone.timer_id,
                tombstone.epoch,
                None,
                Some(tombstone.clone()),
            )
            .await;

        Ok(reply_json(
            &msg.id,
            WIRE,
            json!({
                "success": true,
                "tombstone": tombstone,
            }),
        ))
    }
}
