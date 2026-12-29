//! `nession_agent_unmount` — release an Agent-owned or Session-owned mount
//! binding (#4930).
//!
//! Enforces strict owner boundaries: cross-owner or cross-Session release is
//! refused, and Sandbox/Capability protective leases cannot be released here.

use async_trait::async_trait;
use nession_protocol::contracts::image::v1::ClientAgentImageUnmountPayload;
use nession_protocol::contracts::session::v1::{ClientSessionImageUnmountPayload, MountOwnerType};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::ToolError;
use crate::tool::{parse_arguments, reply_value, schema_for, ToolContext, ToolHandler};

pub struct NessionAgentUnmount;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Arguments {
    /// Business owner of the binding to release: "agent" or "session".
    owner_type: MountOwnerType,
    /// Explicit target Agent ID.
    agent_id: String,
    /// Binding ID to release.
    binding_id: String,
    /// Session ID ("agent_id:session_name"), required when owner_type is "session".
    #[serde(default)]
    session_id: Option<String>,
    /// Exact Session incarnation fence, required when owner_type is "session".
    #[serde(default)]
    expected_instance_id: Option<String>,
    /// Optional client idempotency request_id.
    #[serde(default)]
    request_id: Option<String>,
    /// Optional optimistic revision fence.
    #[serde(default)]
    expected_revision: Option<u64>,
}

/// Stabilized MCP output for `nession_agent_unmount` (#4930).
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct AgentUnmountOutput {
    /// Whether the unmount succeeded.
    pub success: bool,
    /// Binding identifier that was targeted.
    pub binding_id: String,
    /// Whether the owner's virtual binding and consumer lease were released.
    pub released: bool,
    /// Whether the underlying physical EROFS mount was strictly unmounted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub physical_unmounted: Option<bool>,
    /// Remaining active consumer count on the physical mount after release.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining_consumers: Option<u32>,
    /// Stable operation identifier for status readback.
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
impl ToolHandler for NessionAgentUnmount {
    fn name(&self) -> &'static str {
        "nession_agent_unmount"
    }

    fn description(&self) -> &'static str {
        "Release a mount binding owned by the named Agent or exact Session incarnation. Revokes \
         the owner's virtual alias first and releases its internal lease; the physical EROFS mount \
         is strictly unmounted only after the last valid binding and protective runtime lease are gone."
    }

    fn input_schema(&self) -> Map<String, Value> {
        schema_for::<Arguments>()
    }

    fn output_schema(&self) -> Map<String, Value> {
        schema_for::<AgentUnmountOutput>()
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
        if args.binding_id.trim().is_empty() {
            return Err(ToolError::invalid_argument("binding_id must be non-empty"));
        }
        match args.owner_type {
            MountOwnerType::Agent => {
                if args.session_id.is_some() || args.expected_instance_id.is_some() {
                    return Err(ToolError::invalid_argument(
                        "owner_type='agent' must not specify session_id or expected_instance_id",
                    ));
                }
                let reply = context
                    .node
                    .agent_image_unmount(ClientAgentImageUnmountPayload {
                        agent_id: agent_id.to_string(),
                        binding_id: args.binding_id,
                        request_id: args.request_id,
                        expected_revision: args.expected_revision,
                    })
                    .await?;
                let out = AgentUnmountOutput {
                    success: reply.success,
                    binding_id: reply.binding_id,
                    released: reply.released,
                    physical_unmounted: reply.physical_unmounted,
                    remaining_consumers: reply.remaining_consumers,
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
                    .session_image_unmount(
                        agent_id,
                        ClientSessionImageUnmountPayload {
                            session_id: session_id.to_string(),
                            expected_instance_id: expected_instance_id.to_string(),
                            mount_id: args.binding_id,
                            request_id: args.request_id,
                            expected_revision: args.expected_revision,
                        },
                    )
                    .await?;
                let out = AgentUnmountOutput {
                    success: reply.success,
                    binding_id: reply.mount_id,
                    released: reply.released,
                    physical_unmounted: reply.physical_unmounted,
                    remaining_consumers: reply.remaining_consumers,
                    operation_id: None,
                    error: reply.error,
                    error_kind: reply.error_kind.map(|k| format!("{k:?}").to_lowercase()),
                };
                reply_value(&out)
            }
        }
    }
}
