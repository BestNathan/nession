//! One versioned Server Protocol Unit.
//! Route identity, version and execution policy are owned by routes.rs.

use super::{
    info, json, reply_json, warn, ConnectionHandler, Duration, HandlerAction, ProtocolMessage,
};
use nession_protocol::contracts::image::v1::is_valid_image_digest;
use nession_protocol::contracts::sandbox::v1::{
    SandboxImageMode, SandboxImageRole, SandboxImageSelection,
};
use nession_protocol::contracts::session::v1::{
    ClientSessionImageMountPayload, SessionImageMountErrorKind, SessionImageMountResponse,
    SessionImageMountResult,
};

use super::server_session_sandbox_images::prepare_grant;

/// Mounting may first prepare/verify EROFS bytes on the Agent before FUSE mount.
const SESSION_IMAGE_MOUNT_TIMEOUT: Duration = Duration::from_secs(300);

impl ConnectionHandler {
    /// Handle `server.session.image.mount` — authorize Session access, resolve
    /// the immutable Image grant, and ask the owning Agent to temporarily mount
    /// it read-only for the exact Session incarnation (#4887).
    pub(super) async fn handle_client_session_image_mount(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        let id = msg.id.clone();
        let refuse = |kind: SessionImageMountErrorKind, error: &str| {
            reply_json(
                &id,
                "server.session.image.mount",
                serde_json::to_value(SessionImageMountResponse {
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
            warn!("Unauthenticated client requested session image mount");
            return Ok(refuse(
                SessionImageMountErrorKind::Unauthorized,
                "Not authenticated",
            ));
        }
        let Ok(payload) = serde_json::from_value::<ClientSessionImageMountPayload>(msg.payload)
        else {
            return Ok(refuse(
                SessionImageMountErrorKind::Failed,
                "session_id, expected_instance_id, request_id, and image_digest are required",
            ));
        };
        if payload.session_id.trim().is_empty()
            || payload.expected_instance_id.trim().is_empty()
            || payload.request_id.trim().is_empty()
        {
            return Ok(refuse(
                SessionImageMountErrorKind::Failed,
                "session_id, expected_instance_id, and request_id must be non-empty",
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
        let (agent_id, session_name) = match self.sandbox_session_target(&payload.session_id).await
        {
            Ok(target) => target,
            Err(error) => {
                return Ok(refuse(SessionImageMountErrorKind::Unavailable, &error));
            }
        };
        if let Some(known) = self.session_registry.get(&payload.session_id).await {
            if let Some(ref known_inst) = known.instance_id {
                if known_inst != &payload.expected_instance_id {
                    return Ok(refuse(
                        SessionImageMountErrorKind::StaleInstance,
                        &format!(
                            "stale session instance: expected '{}', observed '{}'",
                            payload.expected_instance_id, known_inst
                        ),
                    ));
                }
            }
        }

        let (resolved_manifest_digest, grant) = if raw_digest.is_empty() {
            (None, None)
        } else {
            let platform = self
                .agent_registry
                .get(&agent_id)
                .await
                .and_then(|agent| crate::image::agent_platform(&agent));
            let resolution = match self
                .image_manager
                .resolve_sandbox_image(&payload.session_id, raw_digest, platform.as_ref())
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
                            "cannot authorize image {raw_digest} for this Session: {}",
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
            "Session image mount: agent_id={}, session_name={}, digest={}",
            agent_id, session_name, payload.image_digest
        );
        match self
            .agent_command_with_timeout(
                &agent_id,
                "agent.session.image.mount",
                json!({
                    "session_name": session_name,
                    "expected_instance_id": payload.expected_instance_id,
                    "client_request_id": payload.request_id,
                    "image_digest": payload.image_digest,
                    "resolved_manifest_digest": resolved_manifest_digest,
                    "grant": grant,
                    "alias": payload.alias,
                    "replace": payload.replace,
                    "expected_revision": payload.expected_revision,
                    "lifecycle": payload.lifecycle,
                    "activate_env": payload.activate_env,
                    "created_via": payload.created_via,
                    "image_ref": payload.image_ref,
                }),
                SESSION_IMAGE_MOUNT_TIMEOUT,
            )
            .await
        {
            Ok(response) => {
                let success = response
                    .get("success")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false);
                let mount = response.get("mount").and_then(|v| {
                    serde_json::from_value::<SessionImageMountResult>(v.clone()).ok()
                });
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
                    "server.session.image.mount",
                    serde_json::to_value(SessionImageMountResponse {
                        success,
                        mount,
                        pending,
                        operation_id,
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
                &format!("Agent did not answer mount request: {error}"),
            )),
        }
    }
}
