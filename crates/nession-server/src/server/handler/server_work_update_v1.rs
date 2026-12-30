//! One versioned Server Protocol Unit.
//! Route identity, version and execution policy are owned by routes.rs.

use super::work::{
    parse_work_payload, work_error_reply, work_success_reply, work_unauthenticated_reply,
    work_unavailable_reply,
};
use super::{ConnectionHandler, HandlerAction, ProtocolMessage};
use crate::db::NativeWorkRow;
use nession_protocol::contracts::work::v1::{
    is_valid_native_work_id, validate_native_work_draft_with_location, WorkUpdatePayload,
    WorkValidationError,
};

const WIRE: &str = "server.work.update";

impl ConnectionHandler {
    pub(super) async fn handle_client_work_update(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(work_unauthenticated_reply(&msg.id, WIRE));
        }
        let payload: WorkUpdatePayload = match parse_work_payload(&msg.id, WIRE, msg.payload) {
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
        let normalized = match validate_native_work_draft_with_location(
            &payload.title,
            payload.description.as_deref(),
            payload.status,
            payload.project_id.as_deref(),
            payload.location_id.as_deref(),
            payload.checkout_mode,
        ) {
            Ok(normalized) => normalized,
            Err(error) => {
                return Ok(work_error_reply(&msg.id, WIRE, "invalid", &error.message()));
            }
        };
        let row = NativeWorkRow {
            work_id: payload.work_id,
            title: normalized.title,
            description: normalized.description,
            status: normalized.status,
            project_id: normalized.project_id,
            location_id: normalized.location_id,
            checkout_mode: normalized.checkout_mode,
            created_at: 0,
            updated_at: chrono::Utc::now().timestamp(),
        };
        match self.db.update_native_work(&row).await {
            Ok(Some(updated)) => Ok(work_success_reply(&msg.id, WIRE, &updated)),
            Ok(None) => Ok(work_error_reply(
                &msg.id,
                WIRE,
                "not_found",
                "Work not found",
            )),
            Err(e) => {
                tracing::error!("Failed to update native work {}: {e:#}", row.work_id);
                Ok(work_unavailable_reply(
                    &msg.id,
                    WIRE,
                    "Work could not be saved",
                ))
            }
        }
    }
}
