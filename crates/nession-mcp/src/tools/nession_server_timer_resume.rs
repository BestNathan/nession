//! `nession_server_timer_resume` — CAS-guarded Timer resume (`#5884`).

use async_trait::async_trait;
use nession_protocol::contracts::timer::v1::{validate_timer_id, TimerResumePayload};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::error::ToolError;
use crate::tool::{non_empty, parse_arguments, reply_value, ToolContext, ToolHandler};
use crate::tools::worker_timer_schema::{
    map_timer_error, worker_timer_input_schema, worker_timer_output_schema, TimerAssignmentView,
    TimerView,
};

/// The Tool definition.
pub struct NessionServerTimerResume;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Arguments {
    /// Target Timer identifier (from `nession_server_timer_list` or `nession_server_timer_get`).
    timer_id: String,
    /// Optimistic-concurrency revision last read from `nession_server_timer_get` (required, >= 1). Stale values fail with `conflict` / `revision_conflict`.
    expected_revision: u64,
}

/// The success reply of `nession_server_timer_resume`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TimerResumeOutput {
    /// Resumed Timer definition (`enabled: true`) with incremented `revision`.
    pub timer: TimerView,
    /// Updated Agent assignment status, when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignment: Option<TimerAssignmentView>,
}

#[async_trait]
impl ToolHandler for NessionServerTimerResume {
    fn name(&self) -> &'static str {
        "nession_server_timer_resume"
    }

    fn description(&self) -> &'static str {
        "Resume a paused Server-owned Timer using optimistic-concurrency CAS (`enabled: true`). \
         Requires `timer_id` and `expected_revision` read from `nession_server_timer_get`. Stale \
         revisions fail closed with `conflict` / `revision_conflict` without mutating state."
    }

    fn input_schema(&self) -> Map<String, Value> {
        worker_timer_input_schema::<Arguments>(
            self.name(),
            json!([
                {
                    "timer_id": "timer-daily-review",
                    "expected_revision": 2
                }
            ]),
        )
    }

    fn output_schema(&self) -> Map<String, Value> {
        worker_timer_output_schema::<TimerResumeOutput>()
    }

    async fn call(
        &self,
        context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        let args: Arguments = parse_arguments(arguments)?;
        non_empty(&args.timer_id, "timer_id")?;
        validate_timer_id(&args.timer_id).map_err(|e| ToolError::invalid_argument(e.message))?;
        if args.expected_revision < 1 {
            return Err(ToolError::invalid_argument(
                "`expected_revision` must be >= 1; read it from `nession_server_timer_get`",
            ));
        }
        let reply = context
            .cluster
            .timer_resume(TimerResumePayload {
                timer_id: args.timer_id,
                expected_revision: args.expected_revision,
            })
            .await?;
        if reply.success {
            if let Some(timer) = reply.timer {
                return reply_value(&TimerResumeOutput {
                    timer: timer.into(),
                    assignment: reply.assignment.map(Into::into),
                });
            }
        }
        Err(map_timer_error(
            reply.error_kind,
            reply.error,
            "the Server failed to resume the Timer",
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
            "nession_server_timer_resume",
            &NessionServerTimerResume.input_schema(),
            &NessionServerTimerResume.output_schema(),
        );
    }
}
