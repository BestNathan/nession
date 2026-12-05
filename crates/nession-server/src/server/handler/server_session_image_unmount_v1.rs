//! One versioned Server Protocol Unit.
//! Route identity, version and execution policy are owned by routes.rs.

use super::{
    info, json, reply_json, warn, ConnectionHandler, Duration, HandlerAction, ProtocolMessage,
};
use nession_protocol::contracts::session::v1::{
    ClientSessionImageUnmountPayload, SessionImageMountErrorKind, SessionImageUnmountResponse,
};

const SESSION_IMAGE_UNMOUNT_TIMEOUT: Duration = Duration::from_secs(60);

impl ConnectionHandler {
    /// Handle `server.session.image.unmount` — authorize Session access and
    /// forward manual lease release to the owning Agent (#4887).
    pub(super) async fn handle_client_session_image_unmount(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        let id = msg.id.clone();
        let refuse = |mount_id: &str, kind: SessionImageMountErrorKind, error: &str| {
            reply_json(
                &id,
                "server.session.image.unmount",
                serde_json::to_value(SessionImageUnmountResponse {
                    success: false,
                    mount_id: mount_id.to_string(),
                    released: false,
                    physical_unmounted: None,
                    remaining_consumers: None,
                    error: Some(error.to_string()),
                    error_kind: Some(kind),
                })
                .unwrap_or_else(|_| json!({ "success": false, "error": "refused" })),
            )
        };
        if !self.authenticated_client {
            warn!("Unauthenticated client requested session image unmount");
            return Ok(refuse(
                "",
                SessionImageMountErrorKind::Unauthorized,
                "Not authenticated",
            ));
        }
        let Ok(payload) = serde_json::from_value::<ClientSessionImageUnmountPayload>(msg.payload)
        else {
            return Ok(refuse(
                "",
                SessionImageMountErrorKind::Failed,
                "session_id, expected_instance_id, and mount_id are required",
            ));
        };
        if payload.session_id.trim().is_empty()
            || payload.expected_instance_id.trim().is_empty()
            || payload.mount_id.trim().is_empty()
        {
            return Ok(refuse(
                &payload.mount_id,
                SessionImageMountErrorKind::Failed,
                "session_id, expected_instance_id, and mount_id must be non-empty",
            ));
        }
        let (agent_id, session_name) = match self.sandbox_session_target(&payload.session_id).await
        {
            Ok(target) => target,
            Err(error) => {
                return Ok(refuse(
                    &payload.mount_id,
                    SessionImageMountErrorKind::Unavailable,
                    &error,
                ));
            }
        };
        info!(
            "Session image unmount: agent_id={}, session_name={}, mount_id={}",
            agent_id, session_name, payload.mount_id
        );
        match self
            .agent_command_with_timeout(
                &agent_id,
                "agent.session.image.unmount",
                json!({
                    "session_name": session_name,
                    "expected_instance_id": payload.expected_instance_id,
                    "mount_id": payload.mount_id,
                    "client_request_id": payload.request_id,
                    "expected_revision": payload.expected_revision,
                }),
                SESSION_IMAGE_UNMOUNT_TIMEOUT,
            )
            .await
        {
            Ok(response) => {
                let success = response
                    .get("success")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false);
                let released = response
                    .get("released")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false);
                let physical_unmounted = response
                    .get("physical_unmounted")
                    .and_then(serde_json::Value::as_bool);
                let remaining_consumers = response
                    .get("remaining_consumers")
                    .and_then(serde_json::Value::as_u64)
                    .and_then(|v| u32::try_from(v).ok());
                let error = response
                    .get("error")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string);
                let error_kind = response.get("error_kind").and_then(|v| {
                    serde_json::from_value::<SessionImageMountErrorKind>(v.clone()).ok()
                });
                Ok(reply_json(
                    &id,
                    "server.session.image.unmount",
                    serde_json::to_value(SessionImageUnmountResponse {
                        success,
                        mount_id: payload.mount_id,
                        released,
                        physical_unmounted,
                        remaining_consumers,
                        error,
                        error_kind,
                    })
                    .unwrap_or_else(
                        |_| json!({ "success": false, "error": "serialization error" }),
                    ),
                ))
            }
            Err(error) => Ok(refuse(
                &payload.mount_id,
                SessionImageMountErrorKind::Unavailable,
                &format!("Agent did not answer unmount request: {error}"),
            )),
        }
    }
}
