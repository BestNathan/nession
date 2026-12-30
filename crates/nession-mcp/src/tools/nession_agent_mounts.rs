//! `nession_agent_mounts` — read-only observation of Agent physical mounts,
//! Agent/Session bindings, or persisted mount operation status (#4930).
//!
//! Strictly read-only: never pulls, prepares, or mounts an image.

use async_trait::async_trait;
use nession_protocol::contracts::session::v1::{ClientSessionImageMountsPayload, MountOwnerType};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::ToolError;
use crate::tool::{parse_arguments, reply_value, schema_for, ToolContext, ToolHandler};

pub struct NessionAgentMounts;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Arguments {
    /// Scope to inspect: "agent" or "session".
    owner_type: MountOwnerType,
    /// Explicit target Agent ID.
    agent_id: String,
    /// Session ID ("agent_id:session_name"), required when owner_type is "session".
    #[serde(default)]
    session_id: Option<String>,
    /// Optional Session incarnation fence when owner_type is "session".
    #[serde(default)]
    expected_instance_id: Option<String>,
    /// Optional mount operation_id to read a persisted operation receipt instead of listing mounts.
    #[serde(default)]
    operation_id: Option<String>,
}

/// Typed binding entry returned by `nession_agent_mounts` (#4930).
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ObservedBindingEntry {
    /// Canonical binding identifier.
    pub binding_id: String,
    /// Business owner type ("agent" or "session").
    pub owner_type: String,
    /// Virtual alias name, if assigned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    /// Content digest keying the shared physical mount.
    pub mount_digest: String,
    /// Canonical physical mount path in the Agent pool.
    pub physical_path: String,
    /// Owner-visible access path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_path: Option<String>,
    /// Monotonic binding revision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    /// Whether the underlying physical mount is currently mounted.
    pub mounted: bool,
    /// Derived active consumer count on the shared physical mount.
    pub consumer_count: u32,
    /// Whether this binding can be released via manual unmount.
    pub can_release: bool,
}

/// Typed physical mount entry returned by `nession_agent_mounts` (#4930).
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ObservedPhysicalMountEntry {
    /// Content digest keying the physical EROFS mount.
    pub mount_digest: String,
    /// Canonical physical mountpoint path.
    pub physical_path: String,
    /// Whether kernel mountinfo reports the EROFS mount as active.
    pub mounted: bool,
    /// Current physical mount state label.
    pub state: String,
    /// Derived active consumer count.
    pub consumer_count: u32,
}

/// Typed operation receipt returned when `operation_id` is queried (#4930).
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ObservedOperationEntry {
    /// Stable operation identifier.
    pub operation_id: String,
    /// Client idempotency request identifier.
    pub request_id: String,
    /// Action name ("mount", "replace", or "unmount").
    pub action: String,
    /// Observed state label.
    pub observed_state: String,
    /// Associated binding identifier, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding_id: Option<String>,
    /// Error message if the operation failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Stabilized MCP output for `nession_agent_mounts` (#4930).
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct AgentMountsOutput {
    /// Whether the read-only observation succeeded.
    pub success: bool,
    /// Target Agent ID that produced the observation.
    pub agent_id: String,
    /// Unix timestamp (seconds) when the observation was captured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_at: Option<i64>,
    /// Observation completeness ("complete", "partial", or "unavailable").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completeness: Option<String>,
    /// Durable/active mount bindings or Session uses observed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bindings: Option<Vec<ObservedBindingEntry>>,
    /// Physical mounts in the Agent pool (Agent scope).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub physical_mounts: Option<Vec<ObservedPhysicalMountEntry>>,
    /// Whether this Agent host can currently create physical EROFS FUSE mounts (#5789).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mount_runtime_ready: Option<bool>,
    /// Reason explaining why physical EROFS FUSE mounts are unavailable (#5789).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mount_runtime_reason: Option<String>,
    /// Missing or unusable host prerequisites when `mount_runtime_ready` is false (#5789).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mount_runtime_missing: Option<Vec<String>>,
    /// Persisted operation receipt (when `operation_id` was queried).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation: Option<ObservedOperationEntry>,
    /// Human-readable error message when `success` is false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Machine-readable error classification when `success` is false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
}

#[async_trait]
impl ToolHandler for NessionAgentMounts {
    fn name(&self) -> &'static str {
        "nession_agent_mounts"
    }

    fn description(&self) -> &'static str {
        "Read-only observation of an Agent's shared physical EROFS mount pool and bindings, a \
         Session's active image mounts, or a persisted mount operation receipt (when operation_id \
         is supplied). Never pulls or mounts images; offline/missing targets return an explicit error."
    }

    fn input_schema(&self) -> Map<String, Value> {
        schema_for::<Arguments>()
    }

    fn output_schema(&self) -> Map<String, Value> {
        schema_for::<AgentMountsOutput>()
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
        if let Some(op_id) = args
            .operation_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let reply = context.node.agent_image_operation(agent_id, op_id).await?;
            let out = AgentMountsOutput {
                success: reply.success,
                agent_id: agent_id.to_string(),
                observed_at: reply.operation.as_ref().map(|o| o.observed_at),
                completeness: None,
                bindings: None,
                physical_mounts: None,
                mount_runtime_ready: None,
                mount_runtime_reason: None,
                mount_runtime_missing: None,
                operation: reply.operation.map(|o| ObservedOperationEntry {
                    operation_id: o.operation_id,
                    request_id: o.request_id,
                    action: o.action,
                    observed_state: format!("{:?}", o.observed_state).to_lowercase(),
                    binding_id: o.binding_id,
                    error: o.error,
                }),
                error: reply.error,
                error_kind: reply.error_kind.map(|k| format!("{k:?}").to_lowercase()),
            };
            return reply_value(&out);
        }
        match args.owner_type {
            MountOwnerType::Agent => {
                let reply = context.node.agent_image_mounts(agent_id).await?;
                let out = AgentMountsOutput {
                    success: reply.success,
                    agent_id: reply.agent_id,
                    observed_at: Some(reply.observed_at),
                    completeness: Some(format!("{:?}", reply.completeness).to_lowercase()),
                    bindings: Some(
                        reply
                            .bindings
                            .into_iter()
                            .map(|b| ObservedBindingEntry {
                                binding_id: b.binding_id,
                                owner_type: format!("{:?}", b.owner_type).to_lowercase(),
                                alias: b.alias,
                                mount_digest: b.mount_digest,
                                physical_path: b.physical_path,
                                access_path: Some(b.access_path),
                                revision: Some(b.revision),
                                mounted: b.mounted,
                                consumer_count: b.consumer_count,
                                can_release: b.can_release,
                            })
                            .collect(),
                    ),
                    physical_mounts: Some(
                        reply
                            .physical_mounts
                            .into_iter()
                            .map(|p| ObservedPhysicalMountEntry {
                                mount_digest: p.mount_digest,
                                physical_path: p.physical_path,
                                mounted: p.mounted,
                                state: p.state,
                                consumer_count: p.consumer_count,
                            })
                            .collect(),
                    ),
                    mount_runtime_ready: reply.mount_runtime_ready,
                    mount_runtime_reason: reply.mount_runtime_reason,
                    mount_runtime_missing: reply.mount_runtime_missing,
                    operation: None,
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
                let reply = context
                    .node
                    .session_image_mounts(
                        agent_id,
                        ClientSessionImageMountsPayload {
                            session_id: session_id.to_string(),
                            expected_instance_id: args.expected_instance_id,
                        },
                    )
                    .await?;
                let out = AgentMountsOutput {
                    success: reply.success,
                    agent_id: agent_id.to_string(),
                    observed_at: Some(reply.observed_at),
                    completeness: Some(format!("{:?}", reply.completeness).to_lowercase()),
                    bindings: Some(
                        reply
                            .uses
                            .into_iter()
                            .map(|u| ObservedBindingEntry {
                                binding_id: u.binding_id.unwrap_or(u.mount_id),
                                owner_type: "session".to_string(),
                                alias: u.alias,
                                mount_digest: u.mount_digest,
                                physical_path: u.physical_path,
                                access_path: u.access_path,
                                revision: u.revision,
                                mounted: u.mounted,
                                consumer_count: u.consumer_count,
                                can_release: u.can_release,
                            })
                            .collect(),
                    ),
                    physical_mounts: None,
                    mount_runtime_ready: None,
                    mount_runtime_reason: None,
                    mount_runtime_missing: None,
                    operation: None,
                    error: reply.error,
                    error_kind: reply.error_kind.map(|k| format!("{k:?}").to_lowercase()),
                };
                reply_value(&out)
            }
        }
    }
}
