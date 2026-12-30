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
                    mount_runtime_ready: None,
                    mount_runtime_reason: None,
                    mount_runtime_missing: None,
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
            Ok(response) => Ok(reply_json(
                &id,
                "server.agent.image.mounts",
                serde_json::to_value(decode_agent_image_mounts_response(
                    payload.agent_id,
                    &response,
                ))?,
            )),
            Err(error) => Ok(refuse(
                &payload.agent_id,
                SessionImageMountErrorKind::Unavailable,
                &format!("agent image mounts query failed: {error:#}"),
            )),
        }
    }
}

fn decode_agent_image_mounts_response(
    agent_id: String,
    response: &serde_json::Value,
) -> AgentImageMountsResponse {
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
        .and_then(|v| serde_json::from_value::<SessionImageObservationCompleteness>(v.clone()).ok())
        .unwrap_or(SessionImageObservationCompleteness::Unavailable);
    let bindings = response
        .get("bindings")
        .and_then(|v| serde_json::from_value::<Vec<AgentImageBindingView>>(v.clone()).ok())
        .unwrap_or_default();
    let physical_mounts = response
        .get("physical_mounts")
        .and_then(|v| serde_json::from_value::<Vec<AgentPhysicalMountView>>(v.clone()).ok())
        .unwrap_or_default();
    let mount_runtime_ready = response
        .get("mount_runtime_ready")
        .and_then(serde_json::Value::as_bool);
    let mount_runtime_reason = response
        .get("mount_runtime_reason")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    let mount_runtime_missing = response
        .get("mount_runtime_missing")
        .and_then(serde_json::Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .filter(|items| !items.is_empty());
    let error = response
        .get("error")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    let error_kind = response
        .get("error_kind")
        .and_then(|v| serde_json::from_value::<SessionImageMountErrorKind>(v.clone()).ok());
    AgentImageMountsResponse {
        success,
        agent_id,
        observed_at,
        completeness,
        bindings,
        physical_mounts,
        mount_runtime_ready,
        mount_runtime_reason,
        mount_runtime_missing,
        error,
        error_kind,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_forwards_mount_runtime_readiness_fields() {
        let raw = json!({
            "success": true,
            "observed_at": 1_760_000_000,
            "completeness": "complete",
            "bindings": [],
            "physical_mounts": [],
            "mount_runtime_ready": false,
            "mount_runtime_reason": "erofsfuse is not executable",
            "mount_runtime_missing": ["erofsfuse", "  "]
        });
        let decoded = decode_agent_image_mounts_response("agent-1".to_string(), &raw);
        assert!(decoded.success);
        assert_eq!(decoded.agent_id, "agent-1");
        assert_eq!(decoded.mount_runtime_ready, Some(false));
        assert_eq!(
            decoded.mount_runtime_reason.as_deref(),
            Some("erofsfuse is not executable")
        );
        assert_eq!(
            decoded.mount_runtime_missing,
            Some(vec!["erofsfuse".to_string()])
        );
    }

    #[test]
    fn decode_keeps_readiness_none_for_older_agents() {
        let raw = json!({
            "success": true,
            "observed_at": 1_760_000_000,
            "completeness": "complete",
            "bindings": [],
            "physical_mounts": []
        });
        let decoded = decode_agent_image_mounts_response("agent-1".to_string(), &raw);
        assert_eq!(decoded.mount_runtime_ready, None);
        assert_eq!(decoded.mount_runtime_reason, None);
        assert_eq!(decoded.mount_runtime_missing, None);
    }
}
