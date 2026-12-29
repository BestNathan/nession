//! One versioned Server Protocol Unit.
//! Route identity, version and execution policy are owned by routes.rs.

use super::work::parse_work_payload;
use super::{json, reply_json, ConnectionHandler, HandlerAction, ProtocolMessage};
use nession_protocol::contracts::work::v1::{
    is_valid_native_work_id, WorkDeletePayload, WorkValidationError,
};

const WIRE: &str = "server.work.delete";

impl ConnectionHandler {
    pub(super) async fn handle_client_work_delete(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(reply_json(
                &msg.id,
                WIRE,
                json!({
                    "success": false,
                    "deleted_bindings_count": 0,
                    "error": "Not authenticated",
                    "error_kind": "unauthorized"
                }),
            ));
        }
        let payload: WorkDeletePayload = match parse_work_payload(&msg.id, WIRE, msg.payload) {
            Ok(payload) => payload,
            Err(_) => {
                return Ok(reply_json(
                    &msg.id,
                    WIRE,
                    json!({
                        "success": false,
                        "deleted_bindings_count": 0,
                        "error": "Malformed work payload: required fields are missing or have the wrong type",
                        "error_kind": "invalid"
                    }),
                ));
            }
        };
        if !is_valid_native_work_id(&payload.work_id) {
            return Ok(reply_json(
                &msg.id,
                WIRE,
                json!({
                    "success": false,
                    "deleted_bindings_count": 0,
                    "error": WorkValidationError::InvalidWorkId.message(),
                    "error_kind": "invalid"
                }),
            ));
        }
        match self.db.delete_native_work(&payload.work_id).await {
            Ok(Some(deleted_bindings_count)) => Ok(reply_json(
                &msg.id,
                WIRE,
                json!({
                    "success": true,
                    "deleted_bindings_count": deleted_bindings_count
                }),
            )),
            Ok(None) => Ok(reply_json(
                &msg.id,
                WIRE,
                json!({
                    "success": false,
                    "deleted_bindings_count": 0,
                    "error": "Work not found",
                    "error_kind": "not_found"
                }),
            )),
            Err(e) => {
                tracing::error!("Failed to delete native work {}: {e:#}", payload.work_id);
                Ok(reply_json(
                    &msg.id,
                    WIRE,
                    json!({
                        "success": false,
                        "deleted_bindings_count": 0,
                        "error": "Work could not be deleted",
                        "error_kind": "unavailable"
                    }),
                ))
            }
        }
    }
}
