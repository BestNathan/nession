//! One versioned Server Protocol Unit.
//! Route identity, version and execution policy are owned by routes.rs.

use super::work::{
    parse_work_payload, work_error_reply, work_success_reply, work_unauthenticated_reply,
    work_unavailable_reply,
};
use super::{ConnectionHandler, HandlerAction, ProtocolMessage};
use crate::db::NativeWorkRow;
use nession_protocol::contracts::work::v1::{
    validate_native_work_draft_with_location, WorkCreatePayload, NATIVE_WORK_ID_PREFIX,
};

const WIRE: &str = "server.work.create";

impl ConnectionHandler {
    pub(super) async fn handle_client_work_create(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(work_unauthenticated_reply(&msg.id, WIRE));
        }
        let payload: WorkCreatePayload = match parse_work_payload(&msg.id, WIRE, msg.payload) {
            Ok(payload) => payload,
            Err(reply) => return Ok(reply),
        };
        let normalized = match validate_native_work_draft_with_location(
            &payload.title,
            payload.description.as_deref(),
            payload.status.unwrap_or_default(),
            payload.project_id.as_deref(),
            payload.location_id.as_deref(),
            payload.checkout_mode,
        ) {
            Ok(normalized) => normalized,
            Err(error) => {
                return Ok(work_error_reply(&msg.id, WIRE, "invalid", &error.message()));
            }
        };
        let now = chrono::Utc::now().timestamp();
        let row = NativeWorkRow {
            work_id: format!("{NATIVE_WORK_ID_PREFIX}{}", uuid::Uuid::new_v4()),
            title: normalized.title,
            description: normalized.description,
            status: normalized.status,
            project_id: normalized.project_id,
            location_id: normalized.location_id,
            checkout_mode: normalized.checkout_mode,
            created_at: now,
            updated_at: now,
        };
        if let Err(e) = self.db.insert_native_work(&row).await {
            tracing::error!("Failed to create native work: {e:#}");
            return Ok(work_unavailable_reply(
                &msg.id,
                WIRE,
                "Work could not be saved",
            ));
        }
        Ok(work_success_reply(&msg.id, WIRE, &row))
    }
}
