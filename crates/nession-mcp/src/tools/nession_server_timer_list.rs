//! `nession_server_timer_list` — list Server-owned Timers (`#5884`).

use async_trait::async_trait;
use nession_protocol::contracts::timer::v1::{TimerDeploymentStatus, TimerListPayload};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::error::ToolError;
use crate::tool::{non_empty, parse_arguments, reply_value, ToolContext, ToolHandler};
use crate::tools::worker_timer_schema::{
    worker_timer_input_schema, worker_timer_output_schema, TimerOwnerKindArg, TimerSummaryView,
};

/// The Tool definition.
pub struct NessionServerTimerList;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Arguments {
    /// Optional owner kind filter (`project` or `user`).
    #[serde(default)]
    owner_kind: Option<TimerOwnerKindArg>,
    /// Optional owner identifier filter (Project ID when `owner_kind` is `project`, or User owner ID).
    #[serde(default)]
    owner_id: Option<String>,
    /// Optional assigned Agent ID filter (from `nession_server_list_agents`).
    #[serde(default)]
    agent_id: Option<String>,
    /// Optional deployment status filter (`pending`, `ready`, `degraded`, `blocked`, `disabled`, `tombstoned`, or `unknown`).
    #[serde(default)]
    status: Option<TimerDeploymentStatus>,
    /// Whether to include soft-deleted tombstoned Timers (defaults to `false`).
    #[serde(default)]
    include_deleted: bool,
}

/// The success reply of `nession_server_timer_list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TimerListOutput {
    /// Timer definitions and optional Agent assignments matching the requested filters.
    pub timers: Vec<TimerSummaryView>,
}

#[async_trait]
impl ToolHandler for NessionServerTimerList {
    fn name(&self) -> &'static str {
        "nession_server_timer_list"
    }

    fn description(&self) -> &'static str {
        "List Server-owned Timers and their resolved Agent placement summaries (read-only). \
         Optionally filter by `owner_kind` (`project` or `user`), `owner_id`, `agent_id`, \
         `status`, or `include_deleted`. Use `nession_server_timer_get` for one Timer's full \
         definition and current `revision`."
    }

    fn input_schema(&self) -> Map<String, Value> {
        worker_timer_input_schema::<Arguments>(
            self.name(),
            json!([
                {},
                {
                    "owner_kind": "project",
                    "owner_id": "project-123e4567-e89b-42d3-a456-426614174000",
                    "status": "ready"
                }
            ]),
        )
    }

    fn output_schema(&self) -> Map<String, Value> {
        worker_timer_output_schema::<TimerListOutput>()
    }

    async fn call(
        &self,
        context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        let args: Arguments = parse_arguments(arguments)?;
        if let Some(oid) = args.owner_id.as_deref() {
            non_empty(oid, "owner_id")?;
        }
        if let Some(aid) = args.agent_id.as_deref() {
            non_empty(aid, "agent_id")?;
        }
        let project_id = match (args.owner_kind, args.owner_id.clone()) {
            (Some(TimerOwnerKindArg::Project), Some(oid)) => Some(oid),
            _ => None,
        };
        let reply = context
            .cluster
            .timer_list(TimerListPayload {
                project_id,
                agent_id: args.agent_id,
                include_deleted: args.include_deleted,
            })
            .await?;
        if let Some(error) = reply.error {
            return Err(ToolError::backend(error));
        }
        let timers = reply
            .timers
            .into_iter()
            .filter(|summary| {
                if let Some(expected_kind) = args.owner_kind {
                    let expected = match expected_kind {
                        TimerOwnerKindArg::Project => "project",
                        TimerOwnerKindArg::User => "user",
                    };
                    if summary.timer.owner.owner_kind() != expected {
                        return false;
                    }
                }
                if let Some(expected_owner) = args.owner_id.as_deref() {
                    if summary.timer.owner.owner_id() != expected_owner {
                        return false;
                    }
                }
                if let Some(expected_status) = args.status {
                    let matches_status = summary
                        .assignment
                        .as_ref()
                        .is_some_and(|a| a.deployment_status == expected_status);
                    if !matches_status {
                        return false;
                    }
                }
                true
            })
            .map(TimerSummaryView::from)
            .collect();
        reply_value(&TimerListOutput { timers })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::worker_timer_schema::assert_closed_connector_schema;

    #[test]
    fn schemas_are_closed_and_documented() {
        assert_closed_connector_schema(
            "nession_server_timer_list",
            &NessionServerTimerList.input_schema(),
            &NessionServerTimerList.output_schema(),
        );
    }
}
