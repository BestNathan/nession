//! `nession_server_timer_run_timeline` — on-demand run timeline from executing Agent (`#5884`).

use async_trait::async_trait;
use nession_protocol::contracts::timer::v1::{
    validate_timer_run_timeline_payload, TimerRunObservabilityUnavailableReason,
    TimerRunTimelinePayload,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::error::ToolError;
use crate::tool::{non_empty, parse_arguments, reply_value, ToolContext, ToolHandler};
use crate::tools::worker_timer_schema::{
    map_timer_error, worker_timer_input_schema, worker_timer_output_schema, TimerRunEventView,
};

/// The Tool definition.
pub struct NessionServerTimerRunTimeline;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Arguments {
    /// Owning Timer identifier (from `nession_server_timer_list`).
    timer_id: String,
    /// Target run identifier (from `nession_server_timer_runs` or `nession_server_timer_trigger`).
    run_id: String,
}

/// The success reply of `nession_server_timer_run_timeline`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TimerRunTimelineOutput {
    /// Whether timeline events were retrieved from the executing Agent.
    pub available: bool,
    /// Structured reason when `available` is `false` (`agent_offline`, `pruned_locally`, `not_found`, or `capability_unavailable`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<TimerRunObservabilityUnavailableReason>,
    /// Ordered redacted lifecycle events for the run (max 64).
    pub events: Vec<TimerRunEventView>,
    /// Whether events were truncated at the Agent-local retention bound.
    pub truncated: bool,
    /// Optional count of collapsed quiet terminal events.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quiet_terminal_count: Option<u32>,
    /// Redacted diagnostic detail when `available` is `false` (never returned as an error field).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[async_trait]
impl ToolHandler for NessionServerTimerRunTimeline {
    fn name(&self) -> &'static str {
        "nession_server_timer_run_timeline"
    }

    fn description(&self) -> &'static str {
        "Fetch the ordered, redacted lifecycle timeline for one Timer run on demand from its \
         executing Agent (read-only). Discover `timer_id` and `run_id` via \
         `nession_server_timer_runs` or `nession_server_timer_trigger`. When the executing Agent \
         is offline or pruned the local timeline, returns `available: false` with \
         `unavailable_reason` instead of failing."
    }

    fn input_schema(&self) -> Map<String, Value> {
        worker_timer_input_schema::<Arguments>(
            self.name(),
            json!([
                {
                    "timer_id": "timer-daily-review",
                    "run_id": "run-12345678"
                }
            ]),
        )
    }

    fn output_schema(&self) -> Map<String, Value> {
        worker_timer_output_schema::<TimerRunTimelineOutput>()
    }

    async fn call(
        &self,
        context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        let args: Arguments = parse_arguments(arguments)?;
        non_empty(&args.timer_id, "timer_id")?;
        non_empty(&args.run_id, "run_id")?;
        validate_timer_run_timeline_payload(&args.timer_id, &args.run_id)
            .map_err(|e| ToolError::invalid_argument(e.message))?;
        let reply = context
            .cluster
            .timer_run_timeline(TimerRunTimelinePayload {
                timer_id: args.timer_id,
                run_id: args.run_id,
            })
            .await?;
        if reply.success {
            return reply_value(&TimerRunTimelineOutput {
                available: reply.available,
                unavailable_reason: reply.unavailable_reason,
                events: reply.events.into_iter().map(Into::into).collect(),
                truncated: reply.truncated,
                quiet_terminal_count: reply.quiet_terminal_count,
                // Keep unavailable diagnostic in `detail` so `reply_is_error`
                // does not misclassify an honest degraded read as `isError: true`.
                detail: reply.error,
            });
        }
        Err(map_timer_error(
            reply.error_kind,
            reply.error,
            "the Server failed to fetch the Timer run timeline",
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
            "nession_server_timer_run_timeline",
            &NessionServerTimerRunTimeline.input_schema(),
            &NessionServerTimerRunTimeline.output_schema(),
        );
    }
}
