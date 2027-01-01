//! `nession_server_timer_cancel_run` — cancel an active Timer run with `run_id` fencing (`#5884`).

use async_trait::async_trait;
use nession_protocol::contracts::timer::v1::{validate_timer_id, TimerCancelRunPayload};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::error::ToolError;
use crate::tool::{non_empty, parse_arguments, reply_value, ToolContext, ToolHandler};
use crate::tools::worker_timer_schema::{
    map_timer_error, worker_timer_input_schema, worker_timer_output_schema, TimerRunView,
};

/// The Tool definition.
pub struct NessionServerTimerCancelRun;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Arguments {
    /// Owning Timer identifier (from `nession_server_timer_list`).
    timer_id: String,
    /// Active run identifier to cancel (from `nession_server_timer_runs` or `nession_server_timer_trigger`).
    run_id: String,
}

/// The success reply of `nession_server_timer_cancel_run`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TimerCancelRunOutput {
    /// Updated sanitized run record reflecting cancellation.
    pub run: TimerRunView,
}

#[async_trait]
impl ToolHandler for NessionServerTimerCancelRun {
    fn name(&self) -> &'static str {
        "nession_server_timer_cancel_run"
    }

    fn description(&self) -> &'static str {
        "Cancel an active Timer run fenced by `timer_id` and `run_id`. Discover `run_id` via \
         `nession_server_timer_runs` or `nession_server_timer_trigger`. Does not delete the Timer \
         definition; use `nession_server_timer_pause` to stop future firings."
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
        worker_timer_output_schema::<TimerCancelRunOutput>()
    }

    async fn call(
        &self,
        context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        let args: Arguments = parse_arguments(arguments)?;
        non_empty(&args.timer_id, "timer_id")?;
        non_empty(&args.run_id, "run_id")?;
        validate_timer_id(&args.timer_id).map_err(|e| ToolError::invalid_argument(e.message))?;
        let reply = context
            .cluster
            .timer_cancel_run(TimerCancelRunPayload {
                timer_id: args.timer_id,
                run_id: args.run_id,
            })
            .await?;
        if reply.success {
            if let Some(run) = reply.run {
                return reply_value(&TimerCancelRunOutput { run: run.into() });
            }
        }
        Err(map_timer_error(
            reply.error_kind,
            reply.error,
            "the Server failed to cancel the Timer run",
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
            "nession_server_timer_cancel_run",
            &NessionServerTimerCancelRun.input_schema(),
            &NessionServerTimerCancelRun.output_schema(),
        );
    }
}
