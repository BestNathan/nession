//! One versioned Server Protocol Unit.
//! Route identity, version and execution policy are owned by routes.rs.

use super::{json, reply_json, warn, ConnectionHandler, HandlerAction, ProtocolMessage};
use nession_protocol::contracts::image::v1::{
    ImagePullErrorKind, ImagePullPolicyGetPayload, ImagePullPolicyGetResponsePayload,
};

impl ConnectionHandler {
    /// Handle `server.image.pull.policy.get` — read the Server's redacted,
    /// secret-free effective OCI pull policy (#5790).
    pub(super) async fn handle_client_image_pull_policy_get(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        let id = msg.id.clone();
        let reply = |payload: ImagePullPolicyGetResponsePayload| {
            reply_json(
                &id,
                "server.image.pull.policy.get",
                serde_json::to_value(payload).unwrap_or_else(
                    |_| json!({ "success": false, "error": "serialization error" }),
                ),
            )
        };
        if !self.authenticated_client {
            warn!("Unauthenticated client requested image pull policy");
            return Ok(reply(ImagePullPolicyGetResponsePayload {
                success: false,
                policy: None,
                error: Some("Not authenticated".to_string()),
                error_kind: Some(ImagePullErrorKind::Unauthorized),
            }));
        }
        let raw_payload = if msg.payload.is_null() {
            json!({})
        } else {
            msg.payload
        };
        if serde_json::from_value::<ImagePullPolicyGetPayload>(raw_payload).is_err() {
            return Ok(reply(ImagePullPolicyGetResponsePayload {
                success: false,
                policy: None,
                error: Some("server.image.pull.policy.get takes an empty object".to_string()),
                error_kind: Some(ImagePullErrorKind::InvalidReference),
            }));
        }
        let summary = self.image_manager.pull_manager().policy_summary();
        Ok(reply(ImagePullPolicyGetResponsePayload {
            success: true,
            policy: Some(summary),
            error: None,
            error_kind: None,
        }))
    }
}
