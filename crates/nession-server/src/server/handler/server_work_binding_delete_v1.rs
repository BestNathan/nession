//! One versioned Server Protocol Unit.
//! Route identity, version and execution policy are owned by routes.rs.

use super::work::{
    parse_work_payload, work_error_reply, work_unauthenticated_reply, work_unavailable_reply,
};
use super::{json, reply_json, ConnectionHandler, HandlerAction, ProtocolMessage};
use nession_protocol::contracts::work::v1::{
    is_valid_work_binding_id, WorkBindingDeletePayload, WorkValidationError,
};

const WIRE: &str = "server.work.binding.delete";

impl ConnectionHandler {
    pub(super) async fn handle_client_work_binding_delete(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(work_unauthenticated_reply(&msg.id, WIRE));
        }
        let payload: WorkBindingDeletePayload = match parse_work_payload(&msg.id, WIRE, msg.payload)
        {
            Ok(payload) => payload,
            Err(reply) => return Ok(reply),
        };
        if !is_valid_work_binding_id(&payload.binding_id) {
            return Ok(work_error_reply(
                &msg.id,
                WIRE,
                "invalid",
                &WorkValidationError::InvalidBindingId.message(),
            ));
        }
        match self
            .db
            .delete_work_session_binding(&payload.binding_id)
            .await
        {
            Ok(true) => Ok(reply_json(&msg.id, WIRE, json!({ "success": true }))),
            Ok(false) => Ok(work_error_reply(
                &msg.id,
                WIRE,
                "not_found",
                "Work binding not found",
            )),
            Err(e) => {
                tracing::error!(
                    "Failed to delete work session binding {}: {e:#}",
                    payload.binding_id
                );
                Ok(work_unavailable_reply(
                    &msg.id,
                    WIRE,
                    "Work binding could not be deleted",
                ))
            }
        }
    }
}
