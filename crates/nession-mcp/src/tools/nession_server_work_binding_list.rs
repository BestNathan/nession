//! `nession_server_work_binding_list` — list pure-reference Work–Session bindings (`#5879`).

use async_trait::async_trait;
use nession_protocol::contracts::work::v1::{
    WorkBindingListPayload, WorkRefKind, WorkRelationState, WorkSessionBinding,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::error::ToolError;
use crate::tool::{parse_arguments, reply_value, ToolContext, ToolHandler};
use crate::tools::work_schema::{connector_safe_work_schema, set_schema_examples};

/// The Tool definition.
pub struct NessionServerWorkBindingList;

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Arguments {
    /// Optional Work source kind filter (`native` or `github_issue`). Required when filtering by `work_ref_key`.
    #[serde(default)]
    work_ref_kind: Option<WorkRefKind>,
    /// Optional canonical Work key filter (`work-<uuid>` or `<host>/<owner>/<repo>#<number>`).
    #[serde(default)]
    work_ref_key: Option<String>,
    /// Optional Agent node id filter.
    #[serde(default)]
    agent_id: Option<String>,
    /// Optional Session id filter (`<agent_id>:<session_name>`).
    #[serde(default)]
    session_id: Option<String>,
    /// Optional tmux Session incarnation `instance_id` filter.
    #[serde(default)]
    instance_id: Option<String>,
    /// Optional binding state filter (`queued`, `active`, or `done`).
    #[serde(default)]
    relation_state: Option<WorkRelationState>,
}

/// The success reply of `nession_server_work_binding_list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkBindingListOutput {
    /// Pure-reference Work–Session binding rows matching the filters.
    pub bindings: Vec<WorkSessionBinding>,
}

#[async_trait]
impl ToolHandler for NessionServerWorkBindingList {
    fn name(&self) -> &'static str {
        "nession_server_work_binding_list"
    }

    fn description(&self) -> &'static str {
        "List pure-reference Work–Session bindings filtered by WorkRef (`work_ref_kind` + \
         `work_ref_key`), Session incarnation (`agent_id`, `session_id`, `instance_id`), or \
         `relation_state` (read-only). Historical bindings remain readable after a bound Session \
         exits or disconnects."
    }

    fn input_schema(&self) -> Map<String, Value> {
        let mut schema = connector_safe_work_schema::<Arguments>();
        set_schema_examples(
            &mut schema,
            json!([
                {},
                {
                    "work_ref_kind": "github_issue",
                    "work_ref_key": "github.com/bestnathan/nession#5879"
                }
            ]),
        );
        schema
    }

    fn output_schema(&self) -> Map<String, Value> {
        connector_safe_work_schema::<WorkBindingListOutput>()
    }

    async fn call(
        &self,
        context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        let arguments: Arguments = parse_arguments(arguments)?;
        if arguments.work_ref_key.is_some() && arguments.work_ref_kind.is_none() {
            return Err(ToolError::invalid_argument(
                "work_ref_kind is required when filtering by work_ref_key",
            ));
        }
        let reply = context
            .cluster
            .work_binding_list(WorkBindingListPayload {
                work_ref_kind: arguments.work_ref_kind,
                work_ref_key: arguments.work_ref_key,
                agent_id: arguments.agent_id,
                session_id: arguments.session_id,
                instance_id: arguments.instance_id,
                relation_state: arguments.relation_state,
            })
            .await?;
        if let Some(error) = reply.error {
            return Err(ToolError::unavailable(error));
        }
        reply_value(&WorkBindingListOutput {
            bindings: reply.bindings,
        })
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
        let input = NessionServerWorkBindingList.input_schema();
        let output = NessionServerWorkBindingList.output_schema();
        assert_connector_safe_schema("nession_server_work_binding_list", "inputSchema", &input);
        assert_connector_safe_schema("nession_server_work_binding_list", "outputSchema", &output);
        for ex in input["examples"].as_array().unwrap() {
            parse_arguments::<Arguments>(arguments(ex.clone())).expect("valid example");
        }
    }

    #[tokio::test]
    async fn requires_kind_for_key_and_lists_bindings() {
        let recorder = Arc::new(Recording::default());
        let err = NessionServerWorkBindingList
            .call(
                &context(&recorder),
                arguments(json!({ "work_ref_key": "github.com/org/repo#1" })),
            )
            .await
            .expect_err("missing kind");
        assert_eq!(err.kind, crate::error::ToolErrorKind::InvalidArgument);
        assert!(recorder.calls().is_empty());

        let reply = NessionServerWorkBindingList
            .call(&context(&recorder), arguments(json!({})))
            .await
            .expect("reply");
        assert!(reply["bindings"].is_array());
        assert_eq!(recorder.calls(), vec![Recorded::WorkBindingList]);
    }
}
