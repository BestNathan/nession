//! One versioned Server Protocol Unit.
//! Route identity, version and execution policy are owned by routes.rs.

use std::sync::Arc;

use super::{json, reply_json, warn, ConnectionHandler, HandlerAction, ProtocolMessage};
use nession_protocol::contracts::image::v1::{
    ImagePullErrorKind, ImagePullSubmitPayload, ImagePullSubmitResponsePayload,
};

impl ConnectionHandler {
    /// Handle `server.image.pull.submit` — submit an idempotent OCI Pull for a
    /// pinned `resolution_id` with CAS tag expectation (#4887).
    pub(super) async fn handle_client_image_pull_submit(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        let id = msg.id.clone();
        let reply = |payload: ImagePullSubmitResponsePayload| {
            reply_json(
                &id,
                "server.image.pull.submit",
                serde_json::to_value(payload).unwrap_or_else(
                    |_| json!({ "success": false, "error": "serialization error" }),
                ),
            )
        };
        if !self.authenticated_client {
            warn!("Unauthenticated client requested image pull submit");
            return Ok(reply(ImagePullSubmitResponsePayload {
                success: false,
                operation_id: None,
                operation: None,
                current_tag_digest: None,
                error: Some("Not authenticated".to_string()),
                error_kind: Some(ImagePullErrorKind::Unauthorized),
            }));
        }
        let Ok(payload) = serde_json::from_value::<ImagePullSubmitPayload>(msg.payload) else {
            return Ok(reply(ImagePullSubmitResponsePayload {
                success: false,
                operation_id: None,
                operation: None,
                current_tag_digest: None,
                error: Some(
                    "request_id, resolution_id, local_repository, and local_tag are required"
                        .to_string(),
                ),
                error_kind: Some(ImagePullErrorKind::InvalidReference),
            }));
        };
        let pull_mgr = Arc::clone(self.image_manager.pull_manager());
        let response = pull_mgr
            .submit(Arc::clone(&self.image_manager), &payload)
            .await;
        Ok(reply(response))
    }
}
