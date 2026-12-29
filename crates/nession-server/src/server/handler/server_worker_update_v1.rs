//! One versioned Server Protocol Unit (`server.worker.update` v1).
//! Route identity, version and execution policy are owned by routes.rs.

use nession_protocol::contracts::worker::v1::{
    WorkerMutationResponsePayload, WorkerUpdatePayload, WIRE_SERVER_WORKER_UPDATE,
};

use super::worker::{
    parse_worker_payload, worker_reply, worker_service_error_reply, worker_unauthenticated_reply,
};
use super::{ConnectionHandler, HandlerAction, ProtocolMessage};

impl ConnectionHandler {
    pub(super) async fn handle_client_worker_update(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(worker_unauthenticated_reply(
                &msg.id,
                WIRE_SERVER_WORKER_UPDATE,
            ));
        }
        let payload: WorkerUpdatePayload =
            match parse_worker_payload(&msg.id, WIRE_SERVER_WORKER_UPDATE, msg.payload) {
                Ok(p) => p,
                Err(reply) => return Ok(reply),
            };
        let worker = match self.worker_service().update(&payload).await {
            Ok(w) => w,
            Err(e) => {
                return Ok(worker_service_error_reply(
                    &msg.id,
                    WIRE_SERVER_WORKER_UPDATE,
                    &e,
                ));
            }
        };
        self.web_client_registry.broadcast_workers_changed(
            &worker.worker_id,
            Some(worker.revision),
            false,
        );
        // Automatically re-materialize and push updated snapshots to all
        // `follow_latest` Timers referencing this Worker; `pinned` Timers stay
        // untouched (#5771).
        match self
            .timer_service()
            .re_materialize_timers_for_worker(&worker)
            .await
        {
            Ok((updated_timers, _skipped_pinned)) => {
                for (timer, assignment) in updated_timers {
                    self.web_client_registry.broadcast_timers_changed(
                        &timer.timer_id,
                        Some(&assignment.agent_id),
                        Some(assignment.epoch),
                        Some(timer.revision),
                        Some(assignment.deployment_status.as_str()),
                    );
                    let item = nession_protocol::contracts::timer::v1::TimerDesiredItem {
                        definition: timer.clone(),
                        agent_id: assignment.agent_id.clone(),
                        epoch: assignment.epoch,
                        lease: None,
                        materialized: None,
                    };
                    let _ = self
                        .deliver_timer_apply(
                            &assignment.agent_id,
                            &timer.timer_id,
                            assignment.epoch,
                            Some(item),
                            None,
                        )
                        .await;
                }
            }
            Err(err) => {
                tracing::warn!(
                    worker_id = %worker.worker_id,
                    revision = worker.revision,
                    "Failed to re-materialize follow_latest Timers after Worker update: {err}"
                );
            }
        }
        Ok(worker_reply(
            &msg.id,
            WIRE_SERVER_WORKER_UPDATE,
            &WorkerMutationResponsePayload {
                success: true,
                worker: Some(worker),
                current_revision: None,
                error: None,
                error_kind: None,
            },
        ))
    }
}
