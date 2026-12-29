//! One versioned Server Protocol Unit (`server.worker.get` v1).
//! Route identity, version and execution policy are owned by routes.rs.

use nession_protocol::contracts::worker::v1::{
    WorkerErrorKind, WorkerGetPayload, WorkerGetResponsePayload, WIRE_SERVER_WORKER_GET,
};

use super::worker::{
    parse_worker_payload, worker_error_reply, worker_reply, worker_service_error_reply,
    worker_unauthenticated_reply,
};
use super::{ConnectionHandler, HandlerAction, ProtocolMessage};

impl ConnectionHandler {
    pub(super) async fn handle_client_worker_get(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(worker_unauthenticated_reply(
                &msg.id,
                WIRE_SERVER_WORKER_GET,
            ));
        }
        let payload: WorkerGetPayload =
            match parse_worker_payload(&msg.id, WIRE_SERVER_WORKER_GET, msg.payload) {
                Ok(p) => p,
                Err(reply) => return Ok(reply),
            };
        match self.worker_service().get(&payload.worker_id).await {
            Ok(Some(worker)) => Ok(worker_reply(
                &msg.id,
                WIRE_SERVER_WORKER_GET,
                &WorkerGetResponsePayload {
                    success: true,
                    worker: Some(worker),
                    error: None,
                    error_kind: None,
                },
            )),
            Ok(None) => Ok(worker_error_reply(
                &msg.id,
                WIRE_SERVER_WORKER_GET,
                WorkerErrorKind::NotFound,
                &format!("Worker `{}` not found", payload.worker_id),
                None,
            )),
            Err(e) => Ok(worker_service_error_reply(
                &msg.id,
                WIRE_SERVER_WORKER_GET,
                &e,
            )),
        }
    }
}
