//! One versioned Server Protocol Unit.
//! Route identity, version and execution policy are owned by routes.rs.

use super::work::{
    parse_work_payload, work_error_reply, work_success_reply, work_unauthenticated_reply,
    work_unavailable_reply,
};
use super::{ConnectionHandler, HandlerAction, ProtocolMessage};
use nession_protocol::contracts::work::v1::{
    is_valid_native_work_id, WorkGetPayload, WorkValidationError,
};

const WIRE: &str = "server.work.get";

impl ConnectionHandler {
    pub(super) async fn handle_client_work_get(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(work_unauthenticated_reply(&msg.id, WIRE));
        }
        let payload: WorkGetPayload = match parse_work_payload(&msg.id, WIRE, msg.payload) {
            Ok(payload) => payload,
            Err(reply) => return Ok(reply),
        };
        if !is_valid_native_work_id(&payload.work_id) {
            return Ok(work_error_reply(
                &msg.id,
                WIRE,
                "invalid",
                &WorkValidationError::InvalidWorkId.message(),
            ));
        }
        match self.db.get_native_work(&payload.work_id).await {
            Ok(Some(row)) => Ok(work_success_reply(&msg.id, WIRE, &row)),
            Ok(None) => Ok(work_error_reply(
                &msg.id,
                WIRE,
                "not_found",
                "Work not found",
            )),
            Err(e) => {
                tracing::error!("Failed to get native work {}: {e:#}", payload.work_id);
                Ok(work_unavailable_reply(
                    &msg.id,
                    WIRE,
                    "Work could not be loaded",
                ))
            }
        }
    }
}
