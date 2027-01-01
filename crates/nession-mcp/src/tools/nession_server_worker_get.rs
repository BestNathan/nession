//! `nession_server_worker_get` — read one Worker definition and revision (`#5884`).

use async_trait::async_trait;
use nession_protocol::contracts::worker::v1::{validate_worker_id, WorkerGetPayload};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::error::ToolError;
use crate::tool::{non_empty, parse_arguments, reply_value, ToolContext, ToolHandler};
use crate::tools::worker_timer_schema::{
    map_worker_error, worker_timer_input_schema, worker_timer_output_schema, WorkerView,
};

/// The Tool definition.
pub struct NessionServerWorkerGet;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Arguments {
    /// Target Worker identity (`worker-<uuid>` or validated slug, from `nession_server_worker_list` or `nession_server_worker_create`).
    worker_id: String,
}

/// The success reply of `nession_server_worker_get`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkerGetOutput {
    /// Full reusable Worker definition including current `revision`.
    pub worker: WorkerView,
}

#[async_trait]
impl ToolHandler for NessionServerWorkerGet {
    fn name(&self) -> &'static str {
        "nession_server_worker_get"
    }

    fn description(&self) -> &'static str {
        "Read one Server-owned Worker definition and its current `revision` by `worker_id` \
         (read-only). Discover `worker_id` via `nession_server_worker_list`. Pass the returned \
         `revision` as `expected_revision` to `nession_server_worker_update`. Never expands or \
         returns `#170` ENV secret values."
    }

    fn input_schema(&self) -> Map<String, Value> {
        worker_timer_input_schema::<Arguments>(
            self.name(),
            json!([
                {
                    "worker_id": "worker-123e4567-e89b-42d3-a456-426614174000"
                }
            ]),
        )
    }

    fn output_schema(&self) -> Map<String, Value> {
        worker_timer_output_schema::<WorkerGetOutput>()
    }

    async fn call(
        &self,
        context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        let args: Arguments = parse_arguments(arguments)?;
        non_empty(&args.worker_id, "worker_id")?;
        validate_worker_id(&args.worker_id).map_err(|e| ToolError::invalid_argument(e.message))?;
        let reply = context
            .cluster
            .worker_get(WorkerGetPayload {
                worker_id: args.worker_id,
            })
            .await?;
        if reply.success {
            if let Some(worker) = reply.worker {
                return reply_value(&WorkerGetOutput {
                    worker: worker.into(),
                });
            }
        }
        Err(map_worker_error(
            reply.error_kind,
            None,
            reply.error,
            "the Server returned no Worker",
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
            "nession_server_worker_get",
            &NessionServerWorkerGet.input_schema(),
            &NessionServerWorkerGet.output_schema(),
        );
    }
}
