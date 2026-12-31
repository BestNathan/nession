//! `nession_agent_mount` — mount or explicitly replace an EROFS image binding
//! for an Agent or exact Session incarnation (#4930).
//!
//! MCP is strictly an operational entry point: business owner is always `agent`
//! or `session` (exact `expected_instance_id`). Disconnecting MCP never releases
//! a binding.

use async_trait::async_trait;
use nession_protocol::contracts::image::v1::ClientAgentImageMountPayload;
use nession_protocol::contracts::session::v1::{
    ClientSessionImageMountPayload, MountLifecycle, MountOwnerType,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::ToolError;
use crate::tool::{parse_arguments, reply_value, schema_for, ToolContext, ToolHandler};

pub struct NessionAgentMount;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Arguments {
    /// Business owner of the mount binding: "agent" or "session".
    owner_type: MountOwnerType,
    /// Explicit target Agent ID.
    agent_id: String,
    /// Session ID ("agent_id:session_name"), required when owner_type is "session".
    #[serde(default)]
    session_id: Option<String>,
    /// Exact Session incarnation ID fence, required when owner_type is "session".
    #[serde(default)]
    expected_instance_id: Option<String>,
    /// Immutable image digest (`sha256:<64 hex>`). Optional when supplying a direct OCI `image_ref`.
    #[serde(default)]
    image_digest: Option<String>,
    /// Virtual alias name under the owner's virtual mount directory.
    alias: String,
    /// Client idempotency key (replaying same payload returns same result; different payload conflicts).
    request_id: String,
    /// Explicitly replace an existing alias bound to a different digest.
    #[serde(default)]
    replace: bool,
    /// Optimistic revision fence for replacement.
    #[serde(default)]
    expected_revision: Option<u64>,
    /// Lifecycle policy ("durable" default, or "temporary").
    #[serde(default)]
    lifecycle: Option<MountLifecycle>,
    /// Activate Session-scoped tool PATH ENV (Session owner only).
    #[serde(default)]
    activate_env: bool,
    /// Direct OCI image reference (explicit registry like `ghcr.io/bestnathan/nession-toolchain:jq-1.8.1`
    /// or `192.168.2.123:2233/aaa/jq:1.5.1`, or unqualified ref resolved via Agent `[erofs.registry] default_registry`).
    /// Also used as display metadata when `image_digest` is provided.
    #[serde(default)]
    image_ref: Option<String>,
}

/// Typed mount binding outcome returned by `nession_agent_mount` (#4930).
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct MountedBindingSummary {
    /// Canonical binding identifier.
    pub binding_id: String,
    /// Business owner type ("agent" or "session").
    pub owner_type: String,
    /// Virtual alias name bound in the owner's virtual mount directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    /// Immutable image digest requested by the caller.
    pub image_digest: String,
    /// Content digest keying the shared physical EROFS mount.
    pub mount_digest: String,
    /// Generation fence of the physical mount.
    pub generation: String,
    /// Canonical read-only physical mount path in the Agent pool.
    pub physical_path: String,
    /// Owner-visible virtual access path (symlink to `physical_path`).
    pub access_path: String,
    /// Whether the mount is read-only (always true for EROFS).
    pub read_only: bool,
    /// Monotonic binding revision incremented on explicit replacement.
    pub revision: u64,
    /// Current lifecycle state string.
    pub state: String,
}

/// Stabilized MCP output for `nession_agent_mount` (#4930).
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct AgentMountOutput {
    /// Whether the mount or replacement succeeded.
    pub success: bool,
    /// Mounted binding details when `success` is true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mount: Option<MountedBindingSummary>,
    /// Stable operation identifier for idempotency and status readback.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation_id: Option<String>,
    /// Human-readable error message when `success` is false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Machine-readable error classification when `success` is false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
}

#[async_trait]
impl ToolHandler for NessionAgentMount {
    fn name(&self) -> &'static str {
        "nession_agent_mount"
    }

    fn description(&self) -> &'static str {
        "Mount or explicitly replace an authorized EROFS image in an Agent's shared physical mount \
         pool and bind a virtual alias owned by either the Agent (no Session required) or an exact \
         Session incarnation (requires session_id and expected_instance_id). Accepts a Server \
         catalog image_digest or a direct public OCI image_ref (resolved via explicit registry or \
         Agent [erofs.registry] default_registry). MCP disconnect never releases the binding."
    }

    fn input_schema(&self) -> Map<String, Value> {
        schema_for::<Arguments>()
    }

    fn output_schema(&self) -> Map<String, Value> {
        schema_for::<AgentMountOutput>()
    }

    async fn call(
        &self,
        context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        let args: Arguments = parse_arguments(arguments)?;
        let agent_id = args.agent_id.trim();
        if agent_id.is_empty() {
            return Err(ToolError::invalid_argument("agent_id must be non-empty"));
        }
        if args.request_id.trim().is_empty() {
            return Err(ToolError::invalid_argument("request_id must be non-empty"));
        }
        if args.alias.trim().is_empty() {
            return Err(ToolError::invalid_argument("alias must be non-empty"));
        }
        let image_digest = args.image_digest.unwrap_or_default();
        let has_digest = !image_digest.trim().is_empty();
        let has_ref = args
            .image_ref
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        if !has_digest && !has_ref {
            return Err(ToolError::invalid_argument(
                "provide at least one of 'image_digest' (sha256:...) or 'image_ref' (OCI reference)",
            ));
        }

        match args.owner_type {
            MountOwnerType::Agent => {
                if args.session_id.is_some() || args.expected_instance_id.is_some() {
                    return Err(ToolError::invalid_argument(
                        "owner_type='agent' must not specify session_id or expected_instance_id",
                    ));
                }
                if args.activate_env {
                    return Err(ToolError::invalid_argument(
                        "activate_env is only valid for owner_type='session'",
                    ));
                }
                let reply = context
                    .node
                    .agent_image_mount(ClientAgentImageMountPayload {
                        agent_id: agent_id.to_string(),
                        request_id: args.request_id,
                        image_digest: image_digest.clone(),
                        alias: args.alias,
                        replace: args.replace,
                        expected_revision: args.expected_revision,
                        lifecycle: Some(args.lifecycle.unwrap_or(MountLifecycle::Durable)),
                        created_via: Some("mcp".to_string()),
                        image_ref: args.image_ref,
                    })
                    .await?;
                let out = AgentMountOutput {
                    success: reply.success,
                    mount: reply.mount.map(|m| MountedBindingSummary {
                        binding_id: m.binding_id,
                        owner_type: "agent".to_string(),
                        alias: Some(m.alias),
                        image_digest: m.image_digest,
                        mount_digest: m.mount_digest,
                        generation: m.generation,
                        physical_path: m.physical_path,
                        access_path: m.access_path,
                        read_only: m.read_only,
                        revision: m.revision,
                        state: m.state,
                    }),
                    operation_id: reply.operation_id,
                    error: reply.error,
                    error_kind: reply.error_kind.map(|k| format!("{k:?}").to_lowercase()),
                };
                reply_value(&out)
            }
            MountOwnerType::Session => {
                let session_id = args
                    .session_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        ToolError::invalid_argument(
                            "session_id is required when owner_type='session'",
                        )
                    })?;
                crate::tool::reject_undeclared_scoped_session_id(session_id)?;
                let expected_instance_id = args
                    .expected_instance_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        ToolError::invalid_argument(
                            "expected_instance_id is required when owner_type='session'",
                        )
                    })?;
                let reply = context
                    .node
                    .session_image_mount(
                        agent_id,
                        ClientSessionImageMountPayload {
                            session_id: session_id.to_string(),
                            expected_instance_id: expected_instance_id.to_string(),
                            request_id: args.request_id,
                            image_digest: image_digest.clone(),
                            alias: Some(args.alias),
                            replace: args.replace,
                            expected_revision: args.expected_revision,
                            lifecycle: Some(args.lifecycle.unwrap_or(MountLifecycle::Durable)),
                            activate_env: args.activate_env,
                            created_via: Some("mcp".to_string()),
                            image_ref: args.image_ref,
                        },
                    )
                    .await?;
                let out = AgentMountOutput {
                    success: reply.success,
                    mount: reply.mount.map(|m| MountedBindingSummary {
                        binding_id: m.binding_id.unwrap_or(m.mount_id),
                        owner_type: "session".to_string(),
                        alias: m.alias,
                        image_digest: m.image_digest,
                        mount_digest: m.mount_digest,
                        generation: m.generation,
                        physical_path: m.physical_path,
                        access_path: m.access_path,
                        read_only: m.read_only,
                        revision: m.revision.unwrap_or(1),
                        state: m.state,
                    }),
                    operation_id: reply.operation_id,
                    error: reply.error,
                    error_kind: reply.error_kind.map(|k| format!("{k:?}").to_lowercase()),
                };
                reply_value(&out)
            }
        }
    }
}
