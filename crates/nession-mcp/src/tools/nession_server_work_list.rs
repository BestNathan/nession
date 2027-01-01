//! `nession_server_work_list` — list Nession-owned Native Works (`#5879`).

use async_trait::async_trait;
use nession_protocol::contracts::work::v1::{NativeWork, NativeWorkStatus, WorkListPayload};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::error::ToolError;
use crate::tool::{parse_arguments, reply_value, ToolContext, ToolHandler};
use crate::tools::work_schema::{connector_safe_work_schema, set_schema_examples};

/// The Tool definition.
pub struct NessionServerWorkList;

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Arguments {
    /// Optional Native Work lifecycle status filter (`open`, `in_progress`, `done`, or `archived`).
    #[serde(default)]
    status: Option<NativeWorkStatus>,
    /// Optional Project identity filter (`project-<uuid>`).
    #[serde(default)]
    project_id: Option<String>,
}

/// The success reply of `nession_server_work_list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkListOutput {
    /// Nession-owned Native Works matching the requested filters. External GitHub Issues are never persisted or returned here.
    pub works: Vec<NativeWork>,
}

#[async_trait]
impl ToolHandler for NessionServerWorkList {
    fn name(&self) -> &'static str {
        "nession_server_work_list"
    }

    fn description(&self) -> &'static str {
        "List Nession-owned Native Works from the Server with optional `status` and `project_id` \
         filters (read-only). External GitHub Issue titles, bodies, and states are never persisted \
         in Server DB; use `gh issue list` for GitHub Issues. Use `nession_server_work_get` to \
         inspect one Native Work's full description."
    }

    fn input_schema(&self) -> Map<String, Value> {
        let mut schema = connector_safe_work_schema::<Arguments>();
        set_schema_examples(
            &mut schema,
            json!([
                {},
                { "status": "open" }
            ]),
        );
        schema
    }

    fn output_schema(&self) -> Map<String, Value> {
        connector_safe_work_schema::<WorkListOutput>()
    }

    async fn call(
        &self,
        context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        let arguments: Arguments = parse_arguments(arguments)?;
        let reply = context
            .cluster
            .work_list(WorkListPayload {
                status: arguments.status,
                project_id: arguments.project_id,
            })
            .await?;
        if let Some(error) = reply.error {
            return Err(ToolError::unavailable(error));
        }
        reply_value(&WorkListOutput { works: reply.works })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::project_schema::assert_connector_safe_schema;
    use crate::tools::test_support::{arguments, context, Recorded, Recording};
    use std::sync::Arc;

    #[test]
    fn schemas_conform_to_connector_safe_contract() {
        let input = NessionServerWorkList.input_schema();
        let output = NessionServerWorkList.output_schema();
        assert_connector_safe_schema("nession_server_work_list", "inputSchema", &input);
        assert_connector_safe_schema("nession_server_work_list", "outputSchema", &output);
        for ex in input["examples"].as_array().unwrap() {
            parse_arguments::<Arguments>(arguments(ex.clone())).expect("valid example");
        }
    }

    #[tokio::test]
    async fn lists_native_works_with_filters() {
        let recorder = Arc::new(Recording::default());
        let reply = NessionServerWorkList
            .call(&context(&recorder), arguments(json!({ "status": "open" })))
            .await
            .expect("reply");
        assert!(reply["works"].is_array());
        assert_eq!(
            recorder.calls(),
            vec![Recorded::WorkList(Some(NativeWorkStatus::Open), None)]
        );
    }
}
