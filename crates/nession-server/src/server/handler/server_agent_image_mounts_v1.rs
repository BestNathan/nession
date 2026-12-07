//! One versioned Server Protocol Unit (`server.agent.image.mounts`, #4930).
//! Route identity, version and execution policy are owned by routes.rs.

use super::{json, reply_json, warn, ConnectionHandler, Duration, HandlerAction, ProtocolMessage};
use nession_protocol::contracts::image::v1::{
    AgentImageBindingView, AgentImageMountsResponse, AgentPhysicalMountView,
    ClientAgentImageMountsPayload,
};
use nession_protocol::contracts::session::v1::{
    SessionImageMountErrorKind, SessionImageObservationCompleteness,
};

const AGENT_IMAGE_MOUNTS_TIMEOUT: Duration = Duration::from_secs(15);

impl ConnectionHandler {
    /// Handle `server.agent.image.mounts` — read-only observation of an Agent's
    /// physical mount pool and bindings (#4930). Offline/missing Agent is never
    /// reported as an empty success list.
    pub(super) async fn handle_client_agent_image_mounts(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        let id = msg.id.clone();
        let refuse = |agent_id: &str, kind: SessionImageMountErrorKind, error: &str| {
            reply_json(
                &id,
                "server.agent.image.mounts",
                serde_json::to_value(AgentImageMountsResponse {
                    success: false,
                    agent_id: agent_id.to_string(),
                    observed_at: chrono::Utc::now().timestamp(),
                    completeness: SessionImageObservationCompleteness::Unavailable,
                    bindings: Vec::new(),
                    physical_mounts: Vec::new(),
                    error: Some(error.to_string()),
                    error_kind: Some(kind),
                })
                .unwrap_or_else(|_| json!({ "success": false, "error": "refused" })),
            )
        };
        if !self.authenticated_client {
            warn!("Unauthenticated client requested agent image mounts");
            return Ok(refuse(
                "",
                SessionImageMountErrorKind::Unauthorized,
                "Not authenticated",
            ));
        }
        let Ok(payload) = serde_json::from_value::<ClientAgentImageMountsPayload>(msg.payload)
        else {
            return Ok(refuse(
                "",
                SessionImageMountErrorKind::Failed,
                "agent_id is required",
            ));
        };
        if payload.agent_id.trim().is_empty() {
            return Ok(refuse(
                "",
                SessionImageMountErrorKind::Failed,
                "agent_id must be non-empty",
            ));
        }
        if self.agent_registry.get(&payload.agent_id).await.is_none() {
            return Ok(refuse(
                &payload.agent_id,
                SessionImageMountErrorKind::Unavailable,
                &format!("agent '{}' is offline or unknown", payload.agent_id),
            ));
        }
        match self
            .agent_command_with_timeout(
                &payload.agent_id,
                "agent.image.mounts",
                json!({}),
                AGENT_IMAGE_MOUNTS_TIMEOUT,
            )
            .await
        {
            Ok(response) => {
                let success = response
                    .get("success")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false);
                let observed_at = response
                    .get("observed_at")
                    .and_then(serde_json::Value::as_i64)
                    .unwrap_or_else(|| chrono::Utc::now().timestamp());
                let completeness = response
                    .get("completeness")
                    .and_then(|v| {
                        serde_json::from_value::<SessionImageObservationCompleteness>(v.clone())
                            .ok()
                    })
                    .unwrap_or(SessionImageObservationCompleteness::Unavailable);
                let bindings = response
                    .get("bindings")
                    .and_then(|v| {
                        serde_json::from_value::<Vec<AgentImageBindingView>>(v.clone()).ok()
                    })
                    .unwrap_or_default();
                let physical_mounts = response
                    .get("physical_mounts")
                    .and_then(|v| {
                        serde_json::from_value::<Vec<AgentPhysicalMountView>>(v.clone()).ok()
                    })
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
                    "server.agent.image.mounts",
                    serde_json::to_value(AgentImageMountsResponse {
                        success,
                        agent_id: payload.agent_id,
                        observed_at,
                        completeness,
                        bindings,
                        physical_mounts,
                        error,
                        error_kind,
                    })?,
                ))
            }
            Err(error) => Ok(refuse(
                &payload.agent_id,
                SessionImageMountErrorKind::Unavailable,
                &format!("agent image mounts query failed: {error:#}"),
            )),
        }
    }
}
