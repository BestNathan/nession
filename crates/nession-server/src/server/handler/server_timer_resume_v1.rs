//! One versioned Server Protocol Unit (`server.timer.resume` v1).
//! Route identity, version and execution policy are owned by routes.rs.

use super::timer::{
    parse_timer_payload, timer_error_reply, timer_mutation_ok, timer_unauthenticated_reply,
};
use super::{ConnectionHandler, HandlerAction, ProtocolMessage};
use nession_protocol::contracts::timer::v1::{TimerDesiredItem, TimerResumePayload};

const WIRE: &str = "server.timer.resume";

impl ConnectionHandler {
    pub(super) async fn handle_client_timer_resume(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(timer_unauthenticated_reply(&msg.id, WIRE));
        }
        let payload: TimerResumePayload = match parse_timer_payload(&msg.id, WIRE, msg.payload) {
            Ok(p) => p,
            Err(reply) => return Ok(reply),
        };
        let (timer, assignment) = match self
            .timer_service()
            .set_enabled(&payload.timer_id, payload.expected_revision, true)
            .await
        {
            Ok(pair) => pair,
            Err(e) => return Ok(timer_error_reply(&msg.id, WIRE, e.kind, &e.message)),
        };

        self.web_client_registry.broadcast_timers_changed(
            &timer.timer_id,
            Some(&assignment.agent_id),
            Some(assignment.epoch),
            Some(timer.revision),
            Some(assignment.deployment_status.as_str()),
        );

        let delivered = self
            .deliver_timer_apply(
                &assignment.agent_id,
                &timer.timer_id,
                assignment.epoch,
                Some(TimerDesiredItem {
                    definition: timer.clone(),
                    agent_id: assignment.agent_id.clone(),
                    epoch: assignment.epoch,
                    lease: Some(crate::timer::TimerService::build_lease(
                        &timer,
                        &assignment.agent_id,
                        assignment.epoch,
                        crate::timer::TimerService::authorized_permissions_for(&timer),
                        chrono::Utc::now().timestamp_millis(),
                    )),
                    materialized: None,
                }),
                None,
            )
            .await
            .unwrap_or(assignment);

        Ok(timer_mutation_ok(&msg.id, WIRE, &timer, &delivered))
    }
}
