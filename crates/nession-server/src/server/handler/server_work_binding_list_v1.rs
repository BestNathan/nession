//! One versioned Server Protocol Unit.
//! Route identity, version and execution policy are owned by routes.rs.

use super::work::work_binding_json;
use super::{json, reply_json, ConnectionHandler, HandlerAction, ProtocolMessage};
use crate::db::WorkBindingFilter;
use nession_protocol::contracts::work::v1::{
    canonicalize_work_ref, WorkBindingListPayload, WorkValidationError,
};

const WIRE: &str = "server.work.binding.list";

impl ConnectionHandler {
    pub(super) async fn handle_client_work_binding_list(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(reply_json(
                &msg.id,
                WIRE,
                json!({ "bindings": [], "error": "Not authenticated" }),
            ));
        }
        let payload: WorkBindingListPayload =
            serde_json::from_value(msg.payload).unwrap_or_default();

        let normalized_key = match (payload.work_ref_kind, payload.work_ref_key.as_deref()) {
            (Some(kind), Some(raw_key)) => match canonicalize_work_ref(kind, raw_key) {
                Ok(work_ref) => Some(work_ref.work_ref_key),
                Err(error) => {
                    return Ok(reply_json(
                        &msg.id,
                        WIRE,
                        json!({ "bindings": [], "error": error.message() }),
                    ));
                }
            },
            (None, Some(_)) => {
                return Ok(reply_json(
                    &msg.id,
                    WIRE,
                    json!({
                        "bindings": [],
                        "error": WorkValidationError::MissingWorkRefKindForKey.message()
                    }),
                ));
            }
            _ => None,
        };

        let filter = WorkBindingFilter {
            work_ref_kind: payload.work_ref_kind,
            work_ref_key: normalized_key,
            agent_id: payload.agent_id,
            session_id: payload.session_id,
            instance_id: payload.instance_id,
            relation_state: payload.relation_state,
        };

        let rows = match self.db.list_work_session_bindings(&filter).await {
            Ok(rows) => rows,
            Err(e) => {
                tracing::error!("Failed to list work session bindings: {e:#}");
                return Ok(reply_json(
                    &msg.id,
                    WIRE,
                    json!({ "bindings": [], "error": "Work bindings could not be loaded" }),
                ));
            }
        };
        let bindings: Vec<serde_json::Value> = rows.iter().map(work_binding_json).collect();
        Ok(reply_json(&msg.id, WIRE, json!({ "bindings": bindings })))
    }
}
