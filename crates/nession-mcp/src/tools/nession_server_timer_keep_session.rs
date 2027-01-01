//! `nession_server_timer_keep_session` — pin a Timer-launched Session (`#5884`).

use async_trait::async_trait;
use nession_protocol::contracts::timer::v1::{validate_timer_id, TimerKeepSessionPayload};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::error::ToolError;
use crate::tool::{non_empty, parse_arguments, reply_value, ToolContext, ToolHandler};
use crate::tools::worker_timer_schema::{
    map_timer_error, worker_timer_input_schema, worker_timer_output_schema, TimerRunView,
};

/// The Tool definition.
pub struct NessionServerTimerKeepSession;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Arguments {
    /// Owning Timer identifier (from `nession_server_timer_list`).
    timer_id: String,
    /// Target run identifier whose managed Session should be pinned (from `nession_server_timer_runs`).
    run_id: String,
}

/// The success reply of `nession_server_timer_keep_session`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TimerKeepSessionOutput {
    /// Updated sanitized Timer run record with `keep_session: true` / `detached_keep_session`.
    pub run: TimerRunView,
}

#[async_trait]
impl ToolHandler for NessionServerTimerKeepSession {
    fn name(&self) -> &'static str {
        "nession_server_timer_keep_session"
    }

    fn description(&self) -> &'static str {
        "Atomically pin an active Timer-launched Session to prevent auto-reclaim \
         (`keep_session: true`, non-destructive). Discover `timer_id` and `run_id` via \
         `nession_server_timer_runs`."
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
        worker_timer_output_schema::<TimerKeepSessionOutput>()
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
            .timer_keep_session(TimerKeepSessionPayload {
                timer_id: args.timer_id,
                run_id: args.run_id,
            })
            .await?;
        if reply.success {
            if let Some(run) = reply.run {
                return reply_value(&TimerKeepSessionOutput { run: run.into() });
            }
        }
        Err(map_timer_error(
            reply.error_kind,
            reply.error,
            "the Server failed to pin the Timer Session",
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
            "nession_server_timer_keep_session",
            &NessionServerTimerKeepSession.input_schema(),
            &NessionServerTimerKeepSession.output_schema(),
        );
    }
}
