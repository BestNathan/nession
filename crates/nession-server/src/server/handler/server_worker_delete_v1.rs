//! One versioned Server Protocol Unit (`server.worker.delete` v1).
//! Route identity, version and execution policy are owned by routes.rs.

use nession_protocol::contracts::worker::v1::{
    WorkerDeletePayload, WorkerDeleteResponsePayload, WIRE_SERVER_WORKER_DELETE,
};

use super::worker::{
    parse_worker_payload, worker_reply, worker_service_error_reply, worker_unauthenticated_reply,
};
use super::{ConnectionHandler, HandlerAction, ProtocolMessage};

impl ConnectionHandler {
    pub(super) async fn handle_client_worker_delete(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(worker_unauthenticated_reply(
                &msg.id,
                WIRE_SERVER_WORKER_DELETE,
            ));
        }
        let payload: WorkerDeletePayload =
            match parse_worker_payload(&msg.id, WIRE_SERVER_WORKER_DELETE, msg.payload) {
                Ok(p) => p,
                Err(reply) => return Ok(reply),
            };
        if let Err(e) = self
            .worker_service()
            .delete(&payload.worker_id, payload.expected_revision)
            .await
        {
            return Ok(worker_service_error_reply(
                &msg.id,
                WIRE_SERVER_WORKER_DELETE,
                &e,
            ));
        }
        self.web_client_registry
            .broadcast_workers_changed(&payload.worker_id, None, true);
        Ok(worker_reply(
            &msg.id,
            WIRE_SERVER_WORKER_DELETE,
            &WorkerDeleteResponsePayload {
                success: true,
                worker_id: Some(payload.worker_id),
                current_revision: None,
                error: None,
                error_kind: None,
            },
        ))
    }
}
