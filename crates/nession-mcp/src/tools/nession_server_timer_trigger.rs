//! `nession_server_timer_trigger` — manually trigger one Timer run (`#5884`).

use async_trait::async_trait;
use nession_protocol::contracts::timer::v1::{validate_timer_id, TimerTriggerNowPayload};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::error::ToolError;
use crate::tool::{non_empty, parse_arguments, reply_value, ToolContext, ToolHandler};
use crate::tools::worker_timer_schema::{
    map_timer_error, validate_idempotency_key, worker_timer_input_schema,
    worker_timer_output_schema, TimerRunView,
};

/// The Tool definition.
pub struct NessionServerTimerTrigger;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Arguments {
    /// Target Timer identifier (from `nession_server_timer_list` or `nession_server_timer_get`).
    timer_id: String,
    /// Optional idempotency key preventing duplicate manual runs (1..=192 chars). Minted automatically when omitted.
    #[serde(default)]
    idempotency_key: Option<String>,
}

/// The success reply of `nession_server_timer_trigger`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TimerTriggerOutput {
    /// Durable sanitized record for the triggered Timer run (includes `run_id`).
    pub run: TimerRunView,
}

#[async_trait]
impl ToolHandler for NessionServerTimerTrigger {
    fn name(&self) -> &'static str {
        "nession_server_timer_trigger"
    }

    fn description(&self) -> &'static str {
        "Manually trigger one run of a Server-owned Timer on its assigned Agent via \
         `server.timer.trigger`. Pass an explicit `idempotency_key` to make retries safe. Returns \
         the sanitized run record including `run_id`, which can be inspected with \
         `nession_server_timer_runs`, `nession_server_timer_run_timeline`, and \
         `nession_server_timer_run_log`."
    }

    fn input_schema(&self) -> Map<String, Value> {
        worker_timer_input_schema::<Arguments>(
            self.name(),
            json!([
                {
                    "timer_id": "timer-daily-review",
                    "idempotency_key": "manual-trigger-1"
                }
            ]),
        )
    }

    fn output_schema(&self) -> Map<String, Value> {
        worker_timer_output_schema::<TimerTriggerOutput>()
    }

    async fn call(
        &self,
        context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        let args: Arguments = parse_arguments(arguments)?;
        non_empty(&args.timer_id, "timer_id")?;
        validate_timer_id(&args.timer_id).map_err(|e| ToolError::invalid_argument(e.message))?;
        let idempotency_key = match args.idempotency_key.as_deref() {
            Some(key) => validate_idempotency_key(key, "idempotency_key")?,
            None => format!("mcp-trigger-{}", uuid::Uuid::new_v4().simple()),
        };
        let reply = context
            .cluster
            .timer_trigger(TimerTriggerNowPayload {
                timer_id: args.timer_id,
                idempotency_key,
            })
            .await?;
        if reply.success {
            if let Some(run) = reply.run {
                return reply_value(&TimerTriggerOutput { run: run.into() });
            }
        }
        Err(map_timer_error(
            reply.error_kind,
            reply.error,
            "the Server refused the Timer trigger",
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
            "nession_server_timer_trigger",
            &NessionServerTimerTrigger.input_schema(),
            &NessionServerTimerTrigger.output_schema(),
        );
    }
}
