//! One versioned Server Protocol Unit.
//! Route identity, version and execution policy are owned by routes.rs.

use super::{json, reply_json, warn, ConnectionHandler, HandlerAction, ProtocolMessage};
use nession_protocol::contracts::image::v1::{
    ImagePullErrorKind, ImagePullGetPayload, ImagePullGetResponsePayload,
};

impl ConnectionHandler {
    /// Handle `server.image.pull.get` — read bounded progress/outcome of an
    /// OCI Registry Pull operation (#4887).
    pub(super) async fn handle_client_image_pull_get(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        let id = msg.id.clone();
        let reply = |payload: ImagePullGetResponsePayload| {
            reply_json(
                &id,
                "server.image.pull.get",
                serde_json::to_value(payload).unwrap_or_else(
                    |_| json!({ "success": false, "error": "serialization error" }),
                ),
            )
        };
        if !self.authenticated_client {
            warn!("Unauthenticated client requested image pull status");
            return Ok(reply(ImagePullGetResponsePayload {
                success: false,
                operation: None,
                error: Some("Not authenticated".to_string()),
                error_kind: Some(ImagePullErrorKind::Unauthorized),
            }));
        }
        let Ok(payload) = serde_json::from_value::<ImagePullGetPayload>(msg.payload) else {
            return Ok(reply(ImagePullGetResponsePayload {
                success: false,
                operation: None,
                error: Some("operation_id is required".to_string()),
                error_kind: Some(ImagePullErrorKind::InvalidReference),
            }));
        };
        let response = self.image_manager.pull_manager().get(&payload.operation_id);
        Ok(reply(response))
    }
}
