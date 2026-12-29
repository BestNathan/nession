//! One versioned Server Protocol Unit (`server.worker.create` v1).
//! Route identity, version and execution policy are owned by routes.rs.

use nession_protocol::contracts::worker::v1::{
    WorkerCreatePayload, WorkerMutationResponsePayload, WIRE_SERVER_WORKER_CREATE,
};

use super::worker::{
    parse_worker_payload, worker_reply, worker_service_error_reply, worker_unauthenticated_reply,
};
use super::{ConnectionHandler, HandlerAction, ProtocolMessage};

impl ConnectionHandler {
    pub(super) async fn handle_client_worker_create(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(worker_unauthenticated_reply(
                &msg.id,
                WIRE_SERVER_WORKER_CREATE,
            ));
        }
        let payload: WorkerCreatePayload =
            match parse_worker_payload(&msg.id, WIRE_SERVER_WORKER_CREATE, msg.payload) {
                Ok(p) => p,
                Err(reply) => return Ok(reply),
            };
        let worker = match self.worker_service().create(&payload).await {
            Ok(w) => w,
            Err(e) => {
                return Ok(worker_service_error_reply(
                    &msg.id,
                    WIRE_SERVER_WORKER_CREATE,
                    &e,
                ));
            }
        };
        self.web_client_registry.broadcast_workers_changed(
            &worker.worker_id,
            Some(worker.revision),
            false,
        );
        Ok(worker_reply(
            &msg.id,
            WIRE_SERVER_WORKER_CREATE,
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
