//! One versioned Server Protocol Unit (`server.worker.run` v1).
//! Route identity, version and execution policy are owned by routes.rs.

use nession_protocol::contracts::worker::v1::{
    WorkerErrorKind, WorkerRunPayload, WIRE_SERVER_WORKER_RUN,
};

use super::worker::{
    parse_worker_payload, worker_error_reply, worker_reply, worker_service_error_reply,
    worker_unauthenticated_reply,
};
use super::{ConnectionHandler, HandlerAction, ProtocolMessage};
use crate::worker::WorkerLauncher;

impl ConnectionHandler {
    pub(super) async fn handle_client_worker_run(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(worker_unauthenticated_reply(
                &msg.id,
                WIRE_SERVER_WORKER_RUN,
            ));
        }
        let payload: WorkerRunPayload =
            match parse_worker_payload(&msg.id, WIRE_SERVER_WORKER_RUN, msg.payload) {
                Ok(p) => p,
                Err(reply) => return Ok(reply),
            };
        let worker = match self.worker_service().get(&payload.worker_id).await {
            Ok(Some(w)) => w,
            Ok(None) => {
                return Ok(worker_error_reply(
                    &msg.id,
                    WIRE_SERVER_WORKER_RUN,
                    WorkerErrorKind::NotFound,
                    &format!("Worker `{}` not found", payload.worker_id),
                    None,
                ));
            }
            Err(e) => {
                return Ok(worker_service_error_reply(
                    &msg.id,
                    WIRE_SERVER_WORKER_RUN,
                    &e,
                ));
            }
        };
        // Box the launch future so `handle_message`/`dispatch_server` does not
        // inline `WorkerLauncher` + `create_with_project_context` onto debug
        // caller stacks.
        let outcome = Box::pin(WorkerLauncher::launch(self, &msg.id, &worker, &payload)).await;
        Ok(worker_reply(
            &msg.id,
            WIRE_SERVER_WORKER_RUN,
            &outcome.response,
        ))
    }
}
