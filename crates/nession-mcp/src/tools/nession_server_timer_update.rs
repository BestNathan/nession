//! `nession_server_timer_update` — CAS-guarded Timer definition update (`#5884`).

use async_trait::async_trait;
use nession_protocol::contracts::timer::v1::{
    validate_timer_id, TimerMissedSlotPolicy, TimerMissingTargetPolicy, TimerUpdatePayload,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::error::ToolError;
use crate::tool::{non_empty, parse_arguments, reply_value, ToolContext, ToolHandler};
use crate::tools::worker_timer_schema::{
    build_and_validate_timer_policy, map_timer_error, reject_forbidden_env_owned_fields,
    worker_timer_input_schema, worker_timer_output_schema, TimerAssignmentView,
    TimerConnectivityModeArg, TimerExecutionArg, TimerOverlapPolicyArg, TimerPlacementPolicyArg,
    TimerScheduleArg, TimerView,
};

/// The Tool definition.
pub struct NessionServerTimerUpdate;

fn default_true() -> bool {
    true
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Arguments {
    /// Target Timer identifier (from `nession_server_timer_list` or `nession_server_timer_get`).
    timer_id: String,
    /// Optimistic-concurrency revision last read from `nession_server_timer_get` (required, >= 1). Stale values fail with `conflict` / `revision_conflict`.
    expected_revision: u64,
    /// Replacement Timer name (1..=120 chars, no control chars).
    name: String,
    /// Optional replacement description (<=2000 chars).
    #[serde(default)]
    description: Option<String>,
    /// Replacement portable schedule (`once`, `interval`, or `cron` with IANA `timezone`).
    schedule: TimerScheduleArg,
    /// Replacement closed execution binding (`worker_execution` or `session_submit_execution`). Rejects `model` and `account_ref` fail-closed.
    execution: TimerExecutionArg,
    /// Replacement placement policy (`agent`, `session_affinity`, or `project_location_affinity`).
    placement_policy: TimerPlacementPolicyArg,
    /// Overlap handling policy (`skip`, `queue`, or `bounded_catch_up`; defaults to `skip`).
    #[serde(default)]
    overlap_policy: Option<TimerOverlapPolicyArg>,
    /// Missed-slot policy (`skip`, `run_once`, or `bounded_catch_up`; defaults to `skip`).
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
    /// Whether the Timer remains enabled (defaults to `true`).
    #[serde(default = "default_true")]
    enabled: bool,
}

/// The success reply of `nession_server_timer_update`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TimerUpdateOutput {
    /// Updated Timer definition with incremented `revision`.
    pub timer: TimerView,
    /// Updated resolved Agent assignment and delivery status, when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignment: Option<TimerAssignmentView>,
}

#[async_trait]
impl ToolHandler for NessionServerTimerUpdate {
    fn name(&self) -> &'static str {
        "nession_server_timer_update"
    }

    fn description(&self) -> &'static str {
        "Replace a Server-owned Timer definition using optimistic-concurrency CAS (non-destructive). \
         Requires `timer_id` and `expected_revision` read from `nession_server_timer_get`. Stale \
         revisions fail closed with `conflict` / `revision_conflict` without mutating state. \
         Rejects `model` and `account_ref` fail-closed because `#170` ENV owns them."
    }

    fn input_schema(&self) -> Map<String, Value> {
        worker_timer_input_schema::<Arguments>(
            self.name(),
            json!([
                {
                    "timer_id": "timer-daily-review",
                    "expected_revision": 1,
                    "name": "Daily Triage v2",
                    "schedule": {
                        "kind": "cron",
                        "expression": "30 9 * * 1-5",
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
                    "enabled": true
                }
            ]),
        )
    }

    fn output_schema(&self) -> Map<String, Value> {
        worker_timer_output_schema::<TimerUpdateOutput>()
    }

    async fn call(
        &self,
        context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        reject_forbidden_env_owned_fields(&arguments)?;
        let args: Arguments = parse_arguments(arguments)?;
        non_empty(&args.timer_id, "timer_id")?;
        validate_timer_id(&args.timer_id).map_err(|e| ToolError::invalid_argument(e.message))?;
        if args.expected_revision < 1 {
            return Err(ToolError::invalid_argument(
                "`expected_revision` must be >= 1; read it from `nession_server_timer_get`",
            ));
        }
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
        let payload = TimerUpdatePayload {
            timer_id: args.timer_id,
            expected_revision: args.expected_revision,
            name: spec.name,
            description: spec.description,
            schedule: spec.schedule,
            executor: spec.executor,
            placement_policy: spec.placement_policy,
            execution_policy: spec.execution_policy,
            enabled: args.enabled,
        };
        let reply = context.cluster.timer_update(payload).await?;
        if reply.success {
            if let Some(timer) = reply.timer {
                return reply_value(&TimerUpdateOutput {
                    timer: timer.into(),
                    assignment: reply.assignment.map(Into::into),
                });
            }
        }
        Err(map_timer_error(
            reply.error_kind,
            reply.error,
            "the Server returned no updated Timer",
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
            "nession_server_timer_update",
            &NessionServerTimerUpdate.input_schema(),
            &NessionServerTimerUpdate.output_schema(),
        );
    }

    #[tokio::test]
    async fn rejects_zero_revision_and_forbidden_fields() {
        let recorder = Arc::new(Recording::default());
        let err = NessionServerTimerUpdate
            .call(
                &context(&recorder),
                arguments(json!({
                    "timer_id": "timer-1",
                    "expected_revision": 0,
                    "name": "T",
                    "schedule": { "kind": "interval", "every_seconds": 60 },
                    "execution": {
                        "kind": "worker_execution",
                        "worker_id": "worker-123e4567-e89b-42d3-a456-426614174000"
                    },
                    "placement_policy": { "kind": "agent", "agent_id": "agent-1" }
                })),
            )
            .await
            .expect_err("zero revision rejected");
        assert_eq!(err.kind, ToolErrorKind::InvalidArgument);

        let err = NessionServerTimerUpdate
            .call(
                &context(&recorder),
                arguments(json!({
                    "timer_id": "timer-1",
                    "expected_revision": 1,
                    "name": "T",
                    "schedule": { "kind": "interval", "every_seconds": 60 },
                    "execution": {
                        "kind": "worker_execution",
                        "worker_id": "worker-123e4567-e89b-42d3-a456-426614174000",
                        "model": "gpt-5"
                    },
                    "placement_policy": { "kind": "agent", "agent_id": "agent-1" }
                })),
            )
            .await
            .expect_err("model rejected");
        assert_eq!(err.kind, ToolErrorKind::InvalidArgument);
        assert_eq!(err.reason.as_deref(), Some("forbidden_field"));
    }
}
