//! `nession_server_timer_assignments` — read Agent realization diagnostics (`#5884`).

use async_trait::async_trait;
use nession_protocol::contracts::timer::v1::{validate_timer_id, TimerAssignmentsPayload};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::error::ToolError;
use crate::tool::{non_empty, parse_arguments, reply_value, ToolContext, ToolHandler};
use crate::tools::worker_timer_schema::{
    worker_timer_input_schema, worker_timer_output_schema, TimerAssignmentView,
};

/// The Tool definition.
pub struct NessionServerTimerAssignments;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Arguments {
    /// Optional Timer identifier filter (from `nession_server_timer_list`).
    #[serde(default)]
    timer_id: Option<String>,
    /// Optional assigned Agent ID filter (from `nession_server_list_agents`). Passing `agent_id` refreshes live observed state from that Agent when online.
    #[serde(default)]
    agent_id: Option<String>,
}

/// The success reply of `nession_server_timer_assignments`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TimerAssignmentsOutput {
    /// Resolved Agent assignments showing `desired_revision` vs `applied_revision` and scheduler provider diagnostics.
    pub assignments: Vec<TimerAssignmentView>,
}

#[async_trait]
impl ToolHandler for NessionServerTimerAssignments {
    fn name(&self) -> &'static str {
        "nession_server_timer_assignments"
    }

    fn description(&self) -> &'static str {
        "Inspect resolved Agent realization assignments for Timers (read-only): `desired_revision` \
         vs `applied_revision`, `deployment_status`, `provider_kind`, `next_due_at_ms`, and last \
         sanitized errors. Optionally filter by `timer_id` and/or `agent_id`. Never returns `#170` \
         ENV secret values."
    }

    fn input_schema(&self) -> Map<String, Value> {
        worker_timer_input_schema::<Arguments>(
            self.name(),
            json!([
                {},
                {
                    "timer_id": "timer-daily-review",
                    "agent_id": "agent-1"
                }
            ]),
        )
    }

    fn output_schema(&self) -> Map<String, Value> {
        worker_timer_output_schema::<TimerAssignmentsOutput>()
    }

    async fn call(
        &self,
        context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        let args: Arguments = parse_arguments(arguments)?;
        if let Some(tid) = args.timer_id.as_deref() {
            non_empty(tid, "timer_id")?;
            validate_timer_id(tid).map_err(|e| ToolError::invalid_argument(e.message))?;
        }
        if let Some(aid) = args.agent_id.as_deref() {
            non_empty(aid, "agent_id")?;
        }
        let reply = context
            .cluster
            .timer_assignments(TimerAssignmentsPayload {
                timer_id: args.timer_id,
                agent_id: args.agent_id,
            })
            .await?;
        if let Some(error) = reply.error {
            return Err(ToolError::backend(error));
        }
        reply_value(&TimerAssignmentsOutput {
            assignments: reply.assignments.into_iter().map(Into::into).collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::worker_timer_schema::assert_closed_connector_schema;

    #[test]
    fn schemas_are_closed_and_documented() {
        assert_closed_connector_schema(
            "nession_server_timer_assignments",
            &NessionServerTimerAssignments.input_schema(),
            &NessionServerTimerAssignments.output_schema(),
        );
    }
}
