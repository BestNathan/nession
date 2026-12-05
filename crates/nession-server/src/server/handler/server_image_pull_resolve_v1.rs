//! One versioned Server Protocol Unit.
//! Route identity, version and execution policy are owned by routes.rs.

use super::{json, reply_json, warn, ConnectionHandler, HandlerAction, ProtocolMessage};
use nession_protocol::contracts::image::v1::{
    ImagePullErrorKind, ImagePullResolvePayload, ImagePullResolveResponsePayload,
};

impl ConnectionHandler {
    /// Handle `server.image.pull.resolve` — resolve and validate remote
    /// OCI/EROFS metadata without downloading the layer blob (#4887).
    pub(super) async fn handle_client_image_pull_resolve(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        let id = msg.id.clone();
        let reply = |payload: ImagePullResolveResponsePayload| {
            reply_json(
                &id,
                "server.image.pull.resolve",
                serde_json::to_value(payload).unwrap_or_else(
                    |_| json!({ "success": false, "error": "serialization error" }),
                ),
            )
        };
        if !self.authenticated_client {
            warn!("Unauthenticated client requested image pull resolve");
            return Ok(reply(ImagePullResolveResponsePayload {
                success: false,
                resolution: None,
                error: Some("Not authenticated".to_string()),
                error_kind: Some(ImagePullErrorKind::Unauthorized),
            }));
        }
        let Ok(payload) = serde_json::from_value::<ImagePullResolvePayload>(msg.payload) else {
            return Ok(reply(ImagePullResolveResponsePayload {
                success: false,
                resolution: None,
                error: Some("reference and platform are required".to_string()),
                error_kind: Some(ImagePullErrorKind::InvalidReference),
            }));
        };
        let response = self
            .image_manager
            .pull_manager()
            .resolve(&self.image_manager, &payload)
            .await;
        Ok(reply(response))
    }
}
