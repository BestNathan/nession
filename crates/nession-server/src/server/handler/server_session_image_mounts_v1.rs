//! One versioned Server Protocol Unit.
//! Route identity, version and execution policy are owned by routes.rs.

use super::{json, reply_json, warn, ConnectionHandler, Duration, HandlerAction, ProtocolMessage};
use nession_protocol::contracts::session::v1::{
    ClientSessionImageMountsPayload, SessionImageMountErrorKind, SessionImageMountsResponse,
    SessionImageObservationCompleteness, SessionImageUse,
};

const SESSION_IMAGE_MOUNTS_TIMEOUT: Duration = Duration::from_secs(15);

impl ConnectionHandler {
    /// Handle `server.session.image.mounts` — read-only Session-scoped
    /// observation of actual Image usages across manual mounts, Sandbox
    /// executions, and Image-backed capabilities (#4887).
    ///
    /// Never mounts, pulls, or acquires. Offline/unreachable Agent returns
    /// `Unavailable` (never an empty list masquerading as success).
    pub(super) async fn handle_client_session_image_mounts(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        let id = msg.id.clone();
        let now = chrono::Utc::now().timestamp();
        let refuse = |kind: SessionImageMountErrorKind, error: &str| {
            reply_json(
                &id,
                "server.session.image.mounts",
                serde_json::to_value(SessionImageMountsResponse {
                    success: false,
                    session_instance_id: None,
                    observed_at: now,
                    completeness: SessionImageObservationCompleteness::Unavailable,
                    uses: Vec::new(),
                    error: Some(error.to_string()),
                    error_kind: Some(kind),
                })
                .unwrap_or_else(|_| json!({ "success": false, "error": "refused" })),
            )
        };
        if !self.authenticated_client {
            warn!("Unauthenticated client requested session image mounts observation");
            return Ok(refuse(
                SessionImageMountErrorKind::Unauthorized,
                "Not authenticated",
            ));
        }
        let Ok(payload) = serde_json::from_value::<ClientSessionImageMountsPayload>(msg.payload)
        else {
            return Ok(refuse(
                SessionImageMountErrorKind::Failed,
                "session_id is required",
            ));
        };
        if payload.session_id.trim().is_empty() {
            return Ok(refuse(
                SessionImageMountErrorKind::Failed,
                "session_id is required",
            ));
        }
        let (agent_id, session_name) = match self.sandbox_session_target(&payload.session_id).await
        {
            Ok(target) => target,
            Err(error) => {
                return Ok(refuse(SessionImageMountErrorKind::Unavailable, &error));
            }
        };
        match self
            .agent_command_with_timeout(
                &agent_id,
                "agent.session.image.mounts",
                json!({
                    "session_name": session_name,
                    "expected_instance_id": payload.expected_instance_id,
                }),
                SESSION_IMAGE_MOUNTS_TIMEOUT,
            )
            .await
        {
            Ok(response) => {
                let success = response
                    .get("success")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false);
                let session_instance_id = response
                    .get("session_instance_id")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string);
                let observed_at = response
                    .get("observed_at")
                    .and_then(serde_json::Value::as_i64)
                    .unwrap_or(now);
                let completeness = response
                    .get("completeness")
                    .and_then(|v| {
                        serde_json::from_value::<SessionImageObservationCompleteness>(v.clone())
                            .ok()
                    })
                    .unwrap_or(SessionImageObservationCompleteness::Partial);
                let uses = response
                    .get("uses")
                    .and_then(|v| serde_json::from_value::<Vec<SessionImageUse>>(v.clone()).ok())
                    .unwrap_or_default();
                let error = response
                    .get("error")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string);
                let error_kind = response.get("error_kind").and_then(|v| {
                    serde_json::from_value::<SessionImageMountErrorKind>(v.clone()).ok()
                });
                Ok(reply_json(
                    &id,
                    "server.session.image.mounts",
                    serde_json::to_value(SessionImageMountsResponse {
                        success,
                        session_instance_id,
                        observed_at,
                        completeness,
                        uses,
                        error,
                        error_kind,
                    })
                    .unwrap_or_else(
                        |_| json!({ "success": false, "error": "serialization error" }),
                    ),
                ))
            }
            Err(error) => Ok(refuse(
                SessionImageMountErrorKind::Unavailable,
                &format!("Agent did not answer mounts observation: {error}"),
            )),
        }
    }
}
