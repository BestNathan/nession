//! One versioned Server Protocol Unit.
//! Route identity, version and execution policy are owned by routes.rs.

use super::work::native_work_json;
use super::{json, reply_json, ConnectionHandler, HandlerAction, ProtocolMessage};
use nession_protocol::contracts::work::v1::WorkListPayload;

const WIRE: &str = "server.work.list";

impl ConnectionHandler {
    pub(super) async fn handle_client_work_list(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(reply_json(
                &msg.id,
                WIRE,
                json!({ "works": [], "error": "Not authenticated" }),
            ));
        }
        let payload: WorkListPayload = serde_json::from_value(msg.payload).unwrap_or_default();
        let project_id = payload
            .project_id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let rows = match self.db.list_native_works(payload.status, project_id).await {
            Ok(rows) => rows,
            Err(e) => {
                tracing::error!("Failed to list native works: {e:#}");
                return Ok(reply_json(
                    &msg.id,
                    WIRE,
                    json!({ "works": [], "error": "Works could not be loaded" }),
                ));
            }
        };
        let works: Vec<serde_json::Value> = rows.iter().map(native_work_json).collect();
        Ok(reply_json(&msg.id, WIRE, json!({ "works": works })))
    }
}
