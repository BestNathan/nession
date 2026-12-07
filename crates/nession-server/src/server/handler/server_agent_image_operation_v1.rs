//! One versioned Server Protocol Unit (`server.agent.image.operation`, #4930).
//! Route identity, version and execution policy are owned by routes.rs.

use super::{json, reply_json, warn, ConnectionHandler, Duration, HandlerAction, ProtocolMessage};
use nession_protocol::contracts::image::v1::{
    AgentImageOperationResponse, AgentImageOperationView, ClientAgentImageOperationPayload,
};
use nession_protocol::contracts::session::v1::SessionImageMountErrorKind;

const AGENT_IMAGE_OPERATION_TIMEOUT: Duration = Duration::from_secs(15);

impl ConnectionHandler {
    /// Handle `server.agent.image.operation` — read-only lookup of a persisted
    /// mount/unmount operation receipt (#4930).
    pub(super) async fn handle_client_agent_image_operation(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        let id = msg.id.clone();
        let refuse = |kind: SessionImageMountErrorKind, error: &str| {
            reply_json(
                &id,
                "server.agent.image.operation",
                serde_json::to_value(AgentImageOperationResponse {
                    success: false,
                    operation: None,
                    error: Some(error.to_string()),
                    error_kind: Some(kind),
                })
                .unwrap_or_else(|_| json!({ "success": false, "error": "refused" })),
            )
        };
        if !self.authenticated_client {
            warn!("Unauthenticated client requested agent image operation status");
            return Ok(refuse(
                SessionImageMountErrorKind::Unauthorized,
                "Not authenticated",
            ));
        }
        let Ok(payload) = serde_json::from_value::<ClientAgentImageOperationPayload>(msg.payload)
        else {
            return Ok(refuse(
                SessionImageMountErrorKind::Failed,
                "agent_id and operation_id are required",
            ));
        };
        if payload.agent_id.trim().is_empty() || payload.operation_id.trim().is_empty() {
            return Ok(refuse(
                SessionImageMountErrorKind::Failed,
                "agent_id and operation_id must be non-empty",
            ));
        }
        if self.agent_registry.get(&payload.agent_id).await.is_none() {
            return Ok(refuse(
                SessionImageMountErrorKind::Unavailable,
                &format!("agent '{}' is offline or unknown", payload.agent_id),
            ));
        }
        match self
            .agent_command_with_timeout(
                &payload.agent_id,
                "agent.image.operation",
                json!({ "operation_id": payload.operation_id }),
                AGENT_IMAGE_OPERATION_TIMEOUT,
            )
            .await
        {
            Ok(response) => {
                let success = response
                    .get("success")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false);
                let operation = response.get("operation").and_then(|v| {
                    serde_json::from_value::<AgentImageOperationView>(v.clone()).ok()
                });
                let error = response
                    .get("error")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string);
                let error_kind = response.get("error_kind").and_then(|v| {
                    serde_json::from_value::<SessionImageMountErrorKind>(v.clone()).ok()
                });
                Ok(reply_json(
                    &id,
                    "server.agent.image.operation",
                    serde_json::to_value(AgentImageOperationResponse {
                        success,
                        operation,
                        error,
                        error_kind,
                    })?,
                ))
            }
            Err(error) => Ok(refuse(
                SessionImageMountErrorKind::Unavailable,
                &format!("agent image operation query failed: {error:#}"),
            )),
        }
    }
}
