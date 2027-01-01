//! `nession_server_timer_run_log` — bounded on-demand run execution log (`#5884`).

use async_trait::async_trait;
use nession_protocol::contracts::timer::v1::{
    validate_timer_run_log_payload, TimerRunLogPayload, TimerRunObservabilityUnavailableReason,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::error::ToolError;
use crate::tool::{non_empty, parse_arguments, reply_value, ToolContext, ToolHandler};
use crate::tools::worker_timer_schema::{
    map_timer_error, worker_timer_input_schema, worker_timer_output_schema, TimerRunLogChunkView,
};

/// The Tool definition.
pub struct NessionServerTimerRunLog;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Arguments {
    /// Owning Timer identifier (from `nession_server_timer_list`).
    timer_id: String,
    /// Target run identifier (from `nession_server_timer_runs` or `nession_server_timer_trigger`).
    run_id: String,
    /// Optional byte offset cursor from a prior response's `next_offset`.
    #[serde(default)]
    cursor_offset: Option<u64>,
    /// Optional byte limit for this page (1..=131072).
    #[serde(default)]
    limit_bytes: Option<u32>,
    /// Optional tail line limit (1..=1000).
    #[serde(default)]
    tail_lines: Option<u32>,
}

/// The success reply of `nession_server_timer_run_log`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TimerRunLogOutput {
    /// Whether log chunks were retrieved from the executing Agent.
    pub available: bool,
    /// Structured reason when `available` is `false` (`agent_offline`, `pruned_locally`, `not_found`, or `capability_unavailable`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<TimerRunObservabilityUnavailableReason>,
    /// Bounded, redacted log line chunks from the Agent-local log file.
    pub chunks: Vec<TimerRunLogChunkView>,
    /// Byte offset cursor to pass as `cursor_offset` for the next page.
    pub next_offset: u64,
    /// Whether more bytes exist beyond `next_offset`.
    pub has_more: bool,
    /// Whether the log was truncated at the Agent-local retention bound.
    pub truncated: bool,
    /// Redacted diagnostic detail when `available` is `false` (never returned as an error field).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[async_trait]
impl ToolHandler for NessionServerTimerRunLog {
    fn name(&self) -> &'static str {
        "nession_server_timer_run_log"
    }

    fn description(&self) -> &'static str {
        "Fetch bounded, redacted execution log chunks for one Timer run on demand from its \
         executing Agent (read-only). Supports pagination via `cursor_offset` / `limit_bytes` \
         (1..=131072) or tail reads via `tail_lines` (1..=1000). Discover `timer_id` and `run_id` \
         via `nession_server_timer_runs`. When the Agent is offline or pruned local logs, returns \
         `available: false` with `unavailable_reason`."
    }

    fn input_schema(&self) -> Map<String, Value> {
        worker_timer_input_schema::<Arguments>(
            self.name(),
            json!([
                {
                    "timer_id": "timer-daily-review",
                    "run_id": "run-12345678",
                    "tail_lines": 100
                },
                {
                    "timer_id": "timer-daily-review",
                    "run_id": "run-12345678",
                    "cursor_offset": 0,
                    "limit_bytes": 32768
                }
            ]),
        )
    }

    fn output_schema(&self) -> Map<String, Value> {
        worker_timer_output_schema::<TimerRunLogOutput>()
    }

    async fn call(
        &self,
        context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        let args: Arguments = parse_arguments(arguments)?;
        non_empty(&args.timer_id, "timer_id")?;
        non_empty(&args.run_id, "run_id")?;
        validate_timer_run_log_payload(
            &args.timer_id,
            &args.run_id,
            args.limit_bytes,
            args.tail_lines,
        )
        .map_err(|e| ToolError::invalid_argument(e.message))?;
        let reply = context
            .cluster
            .timer_run_log(TimerRunLogPayload {
                timer_id: args.timer_id,
                run_id: args.run_id,
                cursor_offset: args.cursor_offset,
                limit_bytes: args.limit_bytes,
                tail_lines: args.tail_lines,
            })
            .await?;
        if reply.success {
            return reply_value(&TimerRunLogOutput {
                available: reply.available,
                unavailable_reason: reply.unavailable_reason,
                chunks: reply.chunks.into_iter().map(Into::into).collect(),
                next_offset: reply.next_offset,
                has_more: reply.has_more,
                truncated: reply.truncated,
                // Keep unavailable diagnostic in `detail` so `reply_is_error`
                // does not misclassify an honest degraded read as `isError: true`.
                detail: reply.error,
            });
        }
        Err(map_timer_error(
            reply.error_kind,
            reply.error,
            "the Server failed to fetch the Timer run log",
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
            "nession_server_timer_run_log",
            &NessionServerTimerRunLog.input_schema(),
            &NessionServerTimerRunLog.output_schema(),
        );
    }
}
