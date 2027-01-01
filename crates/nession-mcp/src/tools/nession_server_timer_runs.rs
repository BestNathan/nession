//! `nession_server_timer_runs` — paginated sanitized run history (`#5884`).

use async_trait::async_trait;
use nession_protocol::contracts::timer::v1::{
    validate_timer_id, TimerRunStatus, TimerRunsListPayload, TIMER_RUNS_LIST_MAX_LIMIT,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::error::ToolError;
use crate::tool::{non_empty, parse_arguments, reply_value, ToolContext, ToolHandler};
use crate::tools::worker_timer_schema::{
    worker_timer_input_schema, worker_timer_output_schema, TimerRunView,
};

/// The Tool definition.
pub struct NessionServerTimerRuns;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Arguments {
    /// Target Timer identifier (from `nession_server_timer_list` or `nession_server_timer_get`).
    timer_id: String,
    /// Maximum number of runs to return (1..=200; Server applies default page size when omitted).
    #[serde(default)]
    limit: Option<u32>,
}

/// The success reply of `nession_server_timer_runs`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TimerRunsOutput {
    /// Sanitized durable Timer runs, newest first.
    pub runs: Vec<TimerRunView>,
    /// Status of the most recent run, when any run exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_outcome: Option<TimerRunStatus>,
    /// Next scheduled firing timestamp (Unix epoch ms), when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_due_at_ms: Option<i64>,
}

#[async_trait]
impl ToolHandler for NessionServerTimerRuns {
    fn name(&self) -> &'static str {
        "nession_server_timer_runs"
    }

    fn description(&self) -> &'static str {
        "Read bounded, sanitized durable run history for a Timer (read-only). Discover `timer_id` \
         via `nession_server_timer_list`. Returned `run_id` values feed \
         `nession_server_timer_run_timeline`, `nession_server_timer_run_log`, \
         `nession_server_timer_keep_session`, and `nession_server_timer_cancel_run`."
    }

    fn input_schema(&self) -> Map<String, Value> {
        worker_timer_input_schema::<Arguments>(
            self.name(),
            json!([
                {
                    "timer_id": "timer-daily-review",
                    "limit": 20
                }
            ]),
        )
    }

    fn output_schema(&self) -> Map<String, Value> {
        worker_timer_output_schema::<TimerRunsOutput>()
    }

    async fn call(
        &self,
        context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        let args: Arguments = parse_arguments(arguments)?;
        non_empty(&args.timer_id, "timer_id")?;
        validate_timer_id(&args.timer_id).map_err(|e| ToolError::invalid_argument(e.message))?;
        if let Some(limit) = args.limit {
            if limit == 0 || limit > TIMER_RUNS_LIST_MAX_LIMIT {
                return Err(ToolError::invalid_argument(format!(
                    "`limit` must be in 1..={TIMER_RUNS_LIST_MAX_LIMIT}"
                )));
            }
        }
        let reply = context
            .cluster
            .timer_runs(TimerRunsListPayload {
                timer_id: args.timer_id,
                limit: args.limit,
            })
            .await?;
        if !reply.success {
            return Err(ToolError::backend(reply.error.unwrap_or_else(|| {
                "the Server failed to list Timer runs".to_string()
            })));
        }
        reply_value(&TimerRunsOutput {
            runs: reply.runs.into_iter().map(Into::into).collect(),
            last_outcome: reply.last_outcome,
            next_due_at_ms: reply.next_due_at_ms,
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
            "nession_server_timer_runs",
            &NessionServerTimerRuns.input_schema(),
            &NessionServerTimerRuns.output_schema(),
        );
    }
}
