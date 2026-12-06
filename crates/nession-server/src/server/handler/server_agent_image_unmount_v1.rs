//! One versioned Server Protocol Unit (`server.agent.image.unmount`, #4930).
//! Route identity, version and execution policy are owned by routes.rs.

use super::{
    info, json, reply_json, warn, ConnectionHandler, Duration, HandlerAction, ProtocolMessage,
};
use nession_protocol::contracts::image::v1::{
    AgentImageUnmountResponse, ClientAgentImageUnmountPayload,
};
use nession_protocol::contracts::session::v1::SessionImageMountErrorKind;

const AGENT_IMAGE_UNMOUNT_TIMEOUT: Duration = Duration::from_secs(60);

impl ConnectionHandler {
    /// Handle `server.agent.image.unmount` — release one Agent-owned binding (#4930).
    pub(super) async fn handle_client_agent_image_unmount(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        let id = msg.id.clone();
        let refuse = |binding_id: &str, kind: SessionImageMountErrorKind, error: &str| {
            reply_json(
                &id,
                "server.agent.image.unmount",
                serde_json::to_value(AgentImageUnmountResponse {
                    success: false,
                    binding_id: binding_id.to_string(),
                    released: false,
                    physical_unmounted: None,
                    remaining_consumers: None,
                    operation_id: None,
                    error: Some(error.to_string()),
                    error_kind: Some(kind),
                })
                .unwrap_or_else(|_| json!({ "success": false, "error": "refused" })),
            )
        };
        if !self.authenticated_client {
            warn!("Unauthenticated client requested agent image unmount");
            return Ok(refuse(
                "",
                SessionImageMountErrorKind::Unauthorized,
                "Not authenticated",
            ));
        }
        let Ok(payload) = serde_json::from_value::<ClientAgentImageUnmountPayload>(msg.payload)
        else {
            return Ok(refuse(
                "",
                SessionImageMountErrorKind::Failed,
                "agent_id and binding_id are required",
            ));
        };
        if payload.agent_id.trim().is_empty() || payload.binding_id.trim().is_empty() {
            return Ok(refuse(
                &payload.binding_id,
                SessionImageMountErrorKind::Failed,
                "agent_id and binding_id must be non-empty",
            ));
        }
        if self.agent_registry.get(&payload.agent_id).await.is_none() {
            return Ok(refuse(
                &payload.binding_id,
                SessionImageMountErrorKind::Unavailable,
                &format!("agent '{}' is offline or unknown", payload.agent_id),
            ));
        }
        info!(
            "Agent image unmount: agent_id={}, binding_id={}",
            payload.agent_id, payload.binding_id
        );
        match self
            .agent_command_with_timeout(
                &payload.agent_id,
                "agent.image.unmount",
                json!({
                    "binding_id": payload.binding_id,
                    "client_request_id": payload.request_id,
                    "expected_revision": payload.expected_revision,
                }),
                AGENT_IMAGE_UNMOUNT_TIMEOUT,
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
                let operation_id = response
                    .get("operation_id")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string);
                let error = response
                    .get("error")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string);
                let error_kind = response.get("error_kind").and_then(|v| {
                    serde_json::from_value::<SessionImageMountErrorKind>(v.clone()).ok()
                });
                Ok(reply_json(
                    &id,
                    "server.agent.image.unmount",
                    serde_json::to_value(AgentImageUnmountResponse {
                        success,
                        binding_id: payload.binding_id,
                        released,
                        physical_unmounted,
                        remaining_consumers,
                        operation_id,
                        error,
                        error_kind,
                    })?,
                ))
            }
            Err(error) => Ok(refuse(
                &payload.binding_id,
                SessionImageMountErrorKind::Unavailable,
                &format!("agent image unmount failed: {error:#}"),
            )),
        }
    }
}
