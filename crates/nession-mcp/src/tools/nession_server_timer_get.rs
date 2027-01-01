//! `nession_server_timer_get` — read one Timer definition, revision, and placement (`#5884`).

use async_trait::async_trait;
use nession_protocol::contracts::timer::v1::{validate_timer_id, TimerGetPayload};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::error::ToolError;
use crate::tool::{non_empty, parse_arguments, reply_value, ToolContext, ToolHandler};
use crate::tools::worker_timer_schema::{
    map_timer_error, worker_timer_input_schema, worker_timer_output_schema, TimerAssignmentView,
    TimerView,
};

/// The Tool definition.
pub struct NessionServerTimerGet;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Arguments {
    /// Target Timer identifier (from `nession_server_timer_list` or `nession_server_timer_create`).
    timer_id: String,
}

/// The success reply of `nession_server_timer_get`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TimerGetOutput {
    /// Server-owned Timer definition including current `revision`.
    pub timer: TimerView,
    /// Resolved Agent assignment and scheduler realization status, when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignment: Option<TimerAssignmentView>,
}

#[async_trait]
impl ToolHandler for NessionServerTimerGet {
    fn name(&self) -> &'static str {
        "nession_server_timer_get"
    }

    fn description(&self) -> &'static str {
        "Read one Server-owned Timer definition, its current `revision`, and its placement \
         assignment status by `timer_id` (read-only). Discover `timer_id` via \
         `nession_server_timer_list`. Pass `revision` as `expected_revision` to \
         `nession_server_timer_update`, `nession_server_timer_pause`, or \
         `nession_server_timer_resume`. Never returns `#170` ENV secret values."
    }

    fn input_schema(&self) -> Map<String, Value> {
        worker_timer_input_schema::<Arguments>(
            self.name(),
            json!([
                {
                    "timer_id": "timer-daily-review"
                }
            ]),
        )
    }

    fn output_schema(&self) -> Map<String, Value> {
        worker_timer_output_schema::<TimerGetOutput>()
    }

    async fn call(
        &self,
        context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        let args: Arguments = parse_arguments(arguments)?;
        non_empty(&args.timer_id, "timer_id")?;
        validate_timer_id(&args.timer_id).map_err(|e| ToolError::invalid_argument(e.message))?;
        let reply = context
            .cluster
            .timer_get(TimerGetPayload {
                timer_id: args.timer_id,
            })
            .await?;
        if reply.success {
            if let Some(timer) = reply.timer {
                return reply_value(&TimerGetOutput {
                    timer: timer.into(),
                    assignment: reply.assignment.map(Into::into),
                });
            }
        }
        Err(map_timer_error(
            reply.error_kind,
            reply.error,
            "the Server returned no Timer",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::worker_timer_schema::assert_closed_connector_schema;

    #[test]
    fn schemas_are_closed_and_documented() {
        assert_closed_connector_schema(
            "nession_server_timer_get",
            &NessionServerTimerGet.input_schema(),
            &NessionServerTimerGet.output_schema(),
        );
    }
}
