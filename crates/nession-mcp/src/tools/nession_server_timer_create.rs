//! `nession_server_timer_create` — create a Server-owned Timer definition (`#5884`).

use async_trait::async_trait;
use nession_protocol::contracts::timer::v1::{
    validate_timer_id, validate_timer_owner, TimerCreatePayload, TimerMissedSlotPolicy,
    TimerMissingTargetPolicy,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::error::ToolError;
use crate::tool::{parse_arguments, reply_value, ToolContext, ToolHandler};
use crate::tools::worker_timer_schema::{
    build_and_validate_timer_policy, map_timer_error, reject_forbidden_env_owned_fields,
    worker_timer_input_schema, worker_timer_output_schema, TimerAssignmentView,
    TimerConnectivityModeArg, TimerExecutionArg, TimerOverlapPolicyArg, TimerOwnerArg,
    TimerPlacementPolicyArg, TimerScheduleArg, TimerView,
};

/// The Tool definition.
pub struct NessionServerTimerCreate;

fn default_true() -> bool {
    true
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Arguments {
    /// Optional explicit Timer ID (lowercase slug matching `^[a-z0-9][a-z0-9._-]{0,63}$`). Server mints `timer-<uuid>` when omitted.
    #[serde(default)]
    timer_id: Option<String>,
    /// Timer owner (`project` with `project_id` or `user` with `owner_id`).
    owner: TimerOwnerArg,
    /// Human-readable Timer name (1..=120 chars, no control chars).
    name: String,
    /// Optional free-text description (<=2000 chars).
    #[serde(default)]
    description: Option<String>,
    /// Portable firing schedule (`once`, `interval`, or `cron` with IANA `timezone`).
    schedule: TimerScheduleArg,
    /// Closed execution binding (`worker_execution` or `session_submit_execution`). Rejects `model` and `account_ref` fail-closed.
    execution: TimerExecutionArg,
    /// Placement policy (`agent`, `session_affinity`, or `project_location_affinity`).
    placement_policy: TimerPlacementPolicyArg,
    /// Overlap handling policy (`skip`, `queue`, or `bounded_catch_up`; defaults to `skip`).
    #[serde(default)]
    overlap_policy: Option<TimerOverlapPolicyArg>,
    /// Missed-slot handling policy (`skip`, `run_once`, or `bounded_catch_up`; defaults to `skip`).
    #[serde(default)]
    missed_slot: Option<TimerMissedSlotPolicy>,
    /// Partition/offline lease mode (`online_required` or `offline_allowed`; defaults to `online_required`).
    #[serde(default)]
    connectivity_mode: Option<TimerConnectivityModeArg>,
    /// Behavior when a pinned target is missing or stale (`block` or `fail`; defaults to `block`).
    #[serde(default)]
    missing_target: Option<TimerMissingTargetPolicy>,
    /// Per-run execution timeout in seconds (5..=86400; defaults to 300).
    #[serde(default)]
    timeout_seconds: Option<u64>,
    /// Maximum automatic retry attempts (0..=10; defaults to 0).
    #[serde(default)]
    max_retries: Option<u32>,
    /// Whether the Timer starts enabled (defaults to `true`).
    #[serde(default = "default_true")]
    enabled: bool,
}

/// The success reply of `nession_server_timer_create`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TimerCreateOutput {
    /// Persisted Timer definition with `revision: 1`.
    pub timer: TimerView,
    /// Initial resolved Agent assignment and delivery status, when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignment: Option<TimerAssignmentView>,
}

#[async_trait]
impl ToolHandler for NessionServerTimerCreate {
    fn name(&self) -> &'static str {
        "nession_server_timer_create"
    }

    fn description(&self) -> &'static str {
        "Create a Server-owned Timer definition (non-destructive). Supports `worker_execution` \
         (discover `worker_id` via `nession_server_worker_list`) and `session_submit_execution` \
         (discover `target_session` and `target_instance_id` via `nession_agent_list_sessions`). \
         Rejects `model` and `account_ref` fail-closed because `#170` ENV owns them. Phase 1 \
         intentionally excludes destructive Timer deletion; stop a Timer safely with \
         `nession_server_timer_pause`."
    }

    fn input_schema(&self) -> Map<String, Value> {
        worker_timer_input_schema::<Arguments>(
            self.name(),
            json!([
                {
                    "owner": {
                        "kind": "project",
                        "project_id": "project-123e4567-e89b-42d3-a456-426614174000"
                    },
                    "name": "Daily Triage",
                    "schedule": {
                        "kind": "cron",
                        "expression": "0 9 * * 1-5",
                        "timezone": "UTC"
                    },
                    "execution": {
                        "kind": "worker_execution",
                        "worker_id": "worker-123e4567-e89b-42d3-a456-426614174000",
                        "version_mode": "follow_latest"
                    },
                    "placement_policy": {
                        "kind": "agent",
                        "agent_id": "agent-1"
                    },
                    "overlap_policy": { "kind": "skip" },
                    "missed_slot": "skip"
                },
                {
                    "owner": {
                        "kind": "user",
                        "owner_id": "owner-1"
                    },
                    "name": "Ping Active Session",
                    "schedule": {
                        "kind": "interval",
                        "every_seconds": 3600
                    },
                    "execution": {
                        "kind": "session_submit_execution",
                        "target_session": "dev",
                        "target_instance_id": "inst-1",
                        "prompt": "Summarize current progress."
                    },
                    "placement_policy": {
                        "kind": "session_affinity",
                        "agent_id": "agent-1",
                        "session_name": "dev",
                        "instance_id": "inst-1"
                    }
                }
            ]),
        )
    }

    fn output_schema(&self) -> Map<String, Value> {
        worker_timer_output_schema::<TimerCreateOutput>()
    }

    async fn call(
        &self,
        context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        reject_forbidden_env_owned_fields(&arguments)?;
        let args: Arguments = parse_arguments(arguments)?;
        if let Some(id) = args.timer_id.as_deref() {
            validate_timer_id(id).map_err(|e| ToolError::invalid_argument(e.message))?;
        }
        let owner = args.owner.into();
        validate_timer_owner(&owner).map_err(|e| ToolError::invalid_argument(e.message))?;
        let spec = build_and_validate_timer_policy(
            &args.name,
            args.description.as_deref(),
            args.schedule,
            args.execution,
            args.placement_policy,
            args.overlap_policy,
            args.missed_slot,
            args.connectivity_mode,
            args.missing_target,
            args.timeout_seconds,
            args.max_retries,
        )?;
        let payload = TimerCreatePayload {
            timer_id: args.timer_id,
            owner,
            name: spec.name,
            description: spec.description,
            schedule: spec.schedule,
            executor: spec.executor,
            placement_policy: spec.placement_policy,
            execution_policy: spec.execution_policy,
            enabled: args.enabled,
        };
        let reply = context.cluster.timer_create(payload).await?;
        if reply.success {
            if let Some(timer) = reply.timer {
                return reply_value(&TimerCreateOutput {
                    timer: timer.into(),
                    assignment: reply.assignment.map(Into::into),
                });
            }
        }
        Err(map_timer_error(
            reply.error_kind,
            reply.error,
            "the Server returned no created Timer",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ToolErrorKind;
    use crate::tools::test_support::{arguments, context, Recording};
    use crate::tools::worker_timer_schema::assert_closed_connector_schema;
    use std::sync::Arc;

    #[test]
    fn schemas_are_closed_and_documented() {
        assert_closed_connector_schema(
            "nession_server_timer_create",
            &NessionServerTimerCreate.input_schema(),
            &NessionServerTimerCreate.output_schema(),
        );
    }

    #[tokio::test]
    async fn rejects_model_and_account_ref_fail_closed() {
        let recorder = Arc::new(Recording::default());
        for field in ["model", "account_ref"] {
            let mut payload = json!({
                "owner": { "kind": "user", "owner_id": "owner-1" },
                "name": "Bad Timer",
                "schedule": { "kind": "interval", "every_seconds": 60 },
                "execution": {
                    "kind": "worker_execution",
                    "worker_id": "worker-123e4567-e89b-42d3-a456-426614174000"
                },
                "placement_policy": { "kind": "agent", "agent_id": "agent-1" }
            });
            payload["execution"][field] = json!("forbidden");
            let err = NessionServerTimerCreate
                .call(&context(&recorder), arguments(payload))
                .await
                .expect_err("must reject forbidden field");
            assert_eq!(err.kind, ToolErrorKind::InvalidArgument);
            assert_eq!(err.reason.as_deref(), Some("forbidden_field"));
        }
    }
}
