//! `nession_server_worker_list` — list Server-owned reusable Worker templates (`#5884`).

use async_trait::async_trait;
use nession_protocol::contracts::project::v1::is_valid_project_id;
use nession_protocol::contracts::worker::v1::{WorkerListPayload, WorkerTarget};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::error::ToolError;
use crate::tool::{non_empty, parse_arguments, reply_value, ToolContext, ToolHandler};
use crate::tools::worker_timer_schema::{
    worker_timer_input_schema, worker_timer_output_schema, WorkerTargetKindArg, WorkerView,
};

/// The Tool definition.
pub struct NessionServerWorkerList;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Arguments {
    /// Optional Project ID filter (`project-<uuid>`, from `nession_server_project_list`).
    #[serde(default)]
    project_id: Option<String>,
    /// Optional Agent ID filter (from `nession_server_list_agents`).
    #[serde(default)]
    agent_id: Option<String>,
    /// Optional target-kind filter (`project` or `direct`).
    #[serde(default)]
    target_kind: Option<WorkerTargetKindArg>,
}

/// The success reply of `nession_server_worker_list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkerListOutput {
    /// Reusable Worker definitions matching the requested filters.
    pub workers: Vec<WorkerView>,
}

#[async_trait]
impl ToolHandler for NessionServerWorkerList {
    fn name(&self) -> &'static str {
        "nession_server_worker_list"
    }

    fn description(&self) -> &'static str {
        "List Server-owned reusable Worker templates (read-only). Optionally filter by \
         `project_id` (from `nession_server_project_list`), `agent_id` (from \
         `nession_server_list_agents`), or `target_kind` (`project` or `direct`). Returns each \
         Worker's `worker_id` and current `revision` for follow-up reads, updates, runs, or \
         Timer bindings. Never returns `#170` ENV secret values."
    }

    fn input_schema(&self) -> Map<String, Value> {
        worker_timer_input_schema::<Arguments>(
            self.name(),
            json!([
                {},
                {
                    "project_id": "project-123e4567-e89b-42d3-a456-426614174000",
                    "target_kind": "project"
                }
            ]),
        )
    }

    fn output_schema(&self) -> Map<String, Value> {
        worker_timer_output_schema::<WorkerListOutput>()
    }

    async fn call(
        &self,
        context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        let args: Arguments = parse_arguments(arguments)?;
        if let Some(pid) = args.project_id.as_deref() {
            non_empty(pid, "project_id")?;
            if !is_valid_project_id(pid) {
                return Err(ToolError::invalid_argument(
                    "`project_id` must be a valid `project-<uuid>` identifier",
                ));
            }
        }
        if let Some(aid) = args.agent_id.as_deref() {
            non_empty(aid, "agent_id")?;
        }
        let reply = context
            .cluster
            .worker_list(WorkerListPayload {
                project_id: args.project_id,
                agent_id: args.agent_id,
            })
            .await?;
        if let Some(error) = reply.error {
            return Err(ToolError::backend(error));
        }
        let workers = reply
            .workers
            .into_iter()
            .filter(|w| match args.target_kind {
                None => true,
                Some(WorkerTargetKindArg::Project) => {
                    matches!(w.target, WorkerTarget::Project { .. })
                }
                Some(WorkerTargetKindArg::Direct) => {
                    matches!(w.target, WorkerTarget::Direct { .. })
                }
            })
            .map(WorkerView::from)
            .collect();
        reply_value(&WorkerListOutput { workers })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::worker_timer_schema::assert_closed_connector_schema;

    #[test]
    fn schemas_are_closed_and_documented() {
        assert_closed_connector_schema(
            "nession_server_worker_list",
            &NessionServerWorkerList.input_schema(),
            &NessionServerWorkerList.output_schema(),
        );
    }
}
