//! One versioned Server Protocol Unit (`server.worker.list` v1).
//! Route identity, version and execution policy are owned by routes.rs.

use nession_protocol::contracts::worker::v1::{
    WorkerListPayload, WorkerListResponsePayload, WIRE_SERVER_WORKER_LIST,
};

use super::worker::{parse_worker_payload, worker_reply, worker_unauthenticated_reply};
use super::{ConnectionHandler, HandlerAction, ProtocolMessage};

impl ConnectionHandler {
    pub(super) async fn handle_client_worker_list(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(worker_unauthenticated_reply(
                &msg.id,
                WIRE_SERVER_WORKER_LIST,
            ));
        }
        let payload: WorkerListPayload =
            match parse_worker_payload(&msg.id, WIRE_SERVER_WORKER_LIST, msg.payload) {
                Ok(p) => p,
                Err(reply) => return Ok(reply),
            };
        match self
            .worker_service()
            .list(payload.project_id.as_deref(), payload.agent_id.as_deref())
            .await
        {
            Ok(workers) => Ok(worker_reply(
                &msg.id,
                WIRE_SERVER_WORKER_LIST,
                &WorkerListResponsePayload {
                    workers,
                    error: None,
                },
            )),
            Err(e) => Ok(worker_reply(
                &msg.id,
                WIRE_SERVER_WORKER_LIST,
                &WorkerListResponsePayload {
                    workers: Vec::new(),
                    error: Some(e.message),
                },
            )),
        }
    }
}
