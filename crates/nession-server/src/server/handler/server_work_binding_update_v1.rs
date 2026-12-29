//! One versioned Server Protocol Unit.
//! Route identity, version and execution policy are owned by routes.rs.

use super::work::{
    parse_work_payload, work_binding_success_reply, work_error_reply, work_unauthenticated_reply,
    work_unavailable_reply,
};
use super::{ConnectionHandler, HandlerAction, ProtocolMessage};
use nession_protocol::contracts::work::v1::{
    is_valid_work_binding_id, validate_dispatch_meta, WorkBindingUpdatePayload, WorkValidationError,
};

const WIRE: &str = "server.work.binding.update";

impl ConnectionHandler {
    pub(super) async fn handle_client_work_binding_update(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(work_unauthenticated_reply(&msg.id, WIRE));
        }
        let payload: WorkBindingUpdatePayload = match parse_work_payload(&msg.id, WIRE, msg.payload)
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
        let dispatch_meta = match payload
            .dispatch_meta
            .as_ref()
            .map(validate_dispatch_meta)
            .transpose()
        {
            Ok(meta) => meta,
            Err(error) => {
                return Ok(work_error_reply(&msg.id, WIRE, "invalid", &error.message()));
            }
        };
        let now = chrono::Utc::now().timestamp();
        match self
            .db
            .update_work_session_binding(
                &payload.binding_id,
                payload.relation_state,
                payload.sort_order,
                dispatch_meta.as_ref(),
                now,
            )
            .await
        {
            Ok(Some(updated)) => Ok(work_binding_success_reply(&msg.id, WIRE, &updated)),
            Ok(None) => Ok(work_error_reply(
                &msg.id,
                WIRE,
                "not_found",
                "Work binding not found",
            )),
            Err(e) => {
                tracing::error!(
                    "Failed to update work session binding {}: {e:#}",
                    payload.binding_id
                );
                Ok(work_unavailable_reply(
                    &msg.id,
                    WIRE,
                    "Work binding could not be updated",
                ))
            }
        }
    }
}
