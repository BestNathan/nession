//! One versioned Server Protocol Unit (`server.agent.image.mount`, #4930).
//! Route identity, version and execution policy are owned by routes.rs.

use super::{
    info, json, reply_json, warn, ConnectionHandler, Duration, HandlerAction, ProtocolMessage,
};
use nession_protocol::contracts::image::v1::{
    is_valid_image_digest, AgentImageMountResponse, AgentImageMountResult,
    ClientAgentImageMountPayload,
};
use nession_protocol::contracts::sandbox::v1::{
    SandboxImageMode, SandboxImageRole, SandboxImageSelection,
};
use nession_protocol::contracts::session::v1::SessionImageMountErrorKind;

use super::server_session_sandbox_images::prepare_grant;

const AGENT_IMAGE_MOUNT_TIMEOUT: Duration = Duration::from_secs(300);

impl ConnectionHandler {
    /// Handle `server.agent.image.mount` — authorize and resolve an immutable
    /// Image grant and ask the owning Agent to bind it in its shared physical
    /// mount pool without requiring any Session (#4930).
    pub(super) async fn handle_client_agent_image_mount(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        let id = msg.id.clone();
        let refuse = |kind: SessionImageMountErrorKind, error: &str| {
            reply_json(
                &id,
                "server.agent.image.mount",
                serde_json::to_value(AgentImageMountResponse {
                    success: false,
                    mount: None,
                    pending: None,
                    operation_id: None,
                    error: Some(error.to_string()),
                    error_kind: Some(kind),
                })
                .unwrap_or_else(|_| json!({ "success": false, "error": "refused" })),
            )
        };
        if !self.authenticated_client {
            warn!("Unauthenticated client requested agent image mount");
            return Ok(refuse(
                SessionImageMountErrorKind::Unauthorized,
                "Not authenticated",
            ));
        }
        let Ok(payload) = serde_json::from_value::<ClientAgentImageMountPayload>(msg.payload)
        else {
            return Ok(refuse(
                SessionImageMountErrorKind::Failed,
                "agent_id, request_id, image_digest, and alias are required",
            ));
        };
        if payload.agent_id.trim().is_empty()
            || payload.request_id.trim().is_empty()
            || payload.alias.trim().is_empty()
        {
            return Ok(refuse(
                SessionImageMountErrorKind::Failed,
                "agent_id, request_id, and alias must be non-empty",
            ));
        }
        let raw_digest = payload.image_digest.trim();
        let raw_ref = payload
            .image_ref
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if raw_digest.is_empty() && raw_ref.is_none() {
            return Ok(refuse(
                SessionImageMountErrorKind::Failed,
                "either image_digest (sha256:...) or image_ref (OCI reference) is required",
            ));
        }
        if !raw_digest.is_empty() && !is_valid_image_digest(raw_digest) {
            return Ok(refuse(
                SessionImageMountErrorKind::Failed,
                "image_digest must be a sha256:<64 lowercase hex> digest",
            ));
        }
        if raw_digest.is_empty() {
            if let Some(oci_ref) = raw_ref {
                if let Err(err) = nession_erofs::registry::parse_oci_reference(oci_ref) {
                    return Ok(refuse(
                        SessionImageMountErrorKind::Failed,
                        &format!("invalid image_ref: {err}"),
                    ));
                }
            }
        }
        let Some(agent) = self.agent_registry.get(&payload.agent_id).await else {
            return Ok(refuse(
                SessionImageMountErrorKind::Unavailable,
                &format!("agent '{}' is offline or unknown", payload.agent_id),
            ));
        };
        let (resolved_manifest_digest, grant) = if raw_digest.is_empty() {
            (None, None)
        } else {
            let platform = crate::image::agent_platform(&agent);
            let scope_subject = format!("agent:{}", payload.agent_id);
            let resolution = match self
                .image_manager
                .resolve_sandbox_image(&scope_subject, raw_digest, platform.as_ref())
                .await
            {
                Ok(resolution) => resolution,
                Err(error) => {
                    let kind = match error.kind() {
                        "unavailable" => SessionImageMountErrorKind::Unavailable,
                        "not_found" => SessionImageMountErrorKind::NotFound,
                        _ => SessionImageMountErrorKind::Unauthorized,
                    };
                    return Ok(refuse(
                        kind,
                        &format!(
                            "cannot authorize image {raw_digest} for agent {}: {}",
                            payload.agent_id,
                            error.message()
                        ),
                    ));
                }
            };
            let resolved_manifest_digest = match &resolution {
                crate::image::ImageResolution::Manifest(m) => Some(m.manifest_digest.clone()),
                crate::image::ImageResolution::Legacy(_) => None,
            };
            let selection = SandboxImageSelection {
                role: SandboxImageRole::Base,
                digest: raw_digest.to_string(),
                target: None,
                mode: SandboxImageMode::ReadOnly,
            };
            (
                resolved_manifest_digest,
                Some(prepare_grant(&selection, resolution)),
            )
        };
        info!(
            "Agent image mount: agent_id={}, alias={}, digest={}",
            payload.agent_id, payload.alias, payload.image_digest
        );
        match self
            .agent_command_with_timeout(
                &payload.agent_id,
                "agent.image.mount",
                json!({
                    "client_request_id": payload.request_id,
                    "image_digest": payload.image_digest,
                    "image_ref": payload.image_ref,
                    "resolved_manifest_digest": resolved_manifest_digest,
                    "grant": grant,
                    "alias": payload.alias,
                    "replace": payload.replace,
                    "expected_revision": payload.expected_revision,
                    "lifecycle": payload.lifecycle,
                    "created_via": payload.created_via,
                }),
                AGENT_IMAGE_MOUNT_TIMEOUT,
            )
            .await
        {
            Ok(response) => {
                let success = response
                    .get("success")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false);
                let mount = response
                    .get("mount")
                    .and_then(|v| serde_json::from_value::<AgentImageMountResult>(v.clone()).ok());
                let pending = response.get("pending").and_then(serde_json::Value::as_bool);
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
                    "server.agent.image.mount",
                    serde_json::to_value(AgentImageMountResponse {
                        success,
                        mount,
                        pending,
                        operation_id,
                        error,
                        error_kind,
                    })?,
                ))
            }
            Err(error) => Ok(refuse(
                SessionImageMountErrorKind::Unavailable,
                &format!("agent image mount failed: {error:#}"),
            )),
        }
    }
}
