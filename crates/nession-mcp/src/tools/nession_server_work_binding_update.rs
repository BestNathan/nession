//! `nession_server_work_binding_update` — update a Work–Session binding (`#5879`).

use async_trait::async_trait;
use nession_protocol::contracts::work::v1::{
    is_valid_work_binding_id, WorkBindingUpdatePayload, WorkDispatchMeta, WorkRelationState,
    WorkSessionBinding, WorkValidationError,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::error::ToolError;
use crate::tool::{non_empty, parse_arguments, reply_value, ToolContext, ToolHandler};
use crate::tools::work_schema::{
    connector_safe_work_schema, map_work_server_error, set_schema_examples,
};

/// The Tool definition.
pub struct NessionServerWorkBindingUpdate;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Arguments {
    /// Server-minted Work–Session binding identity (`wb-<uuid>`).
    binding_id: String,
    /// Updated assignment state (`queued`, `active`, or `done`).
    relation_state: WorkRelationState,
    /// Optional explicit display sort order.
    #[serde(default)]
    sort_order: Option<i32>,
    /// Optional Coding Agent dispatch receipt metadata.
    #[serde(default)]
    dispatch_meta: Option<WorkDispatchMeta>,
}

/// The success reply of `nession_server_work_binding_update`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkBindingUpdateOutput {
    /// The updated Work–Session binding record.
    pub binding: WorkSessionBinding,
}

#[async_trait]
impl ToolHandler for NessionServerWorkBindingUpdate {
    fn name(&self) -> &'static str {
        "nession_server_work_binding_update"
    }

    fn description(&self) -> &'static str {
        "Update a Work–Session binding's `relation_state` (`queued`, `active`, or `done`), \
         optional `sort_order`, or `dispatch_meta` (non-destructive). Historical bindings for \
         exited Sessions remain updatable."
    }

    fn input_schema(&self) -> Map<String, Value> {
        let mut schema = connector_safe_work_schema::<Arguments>();
        set_schema_examples(
            &mut schema,
            json!([{
                "binding_id": "wb-11111111-1111-4111-8111-111111111111",
                "relation_state": "done"
            }]),
        );
        schema
    }

    fn output_schema(&self) -> Map<String, Value> {
        connector_safe_work_schema::<WorkBindingUpdateOutput>()
    }

    async fn call(
        &self,
        context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        let arguments: Arguments = parse_arguments(arguments)?;
        non_empty(&arguments.binding_id, "binding_id")?;
        if !is_valid_work_binding_id(&arguments.binding_id) {
            return Err(ToolError::invalid_argument(
                WorkValidationError::InvalidBindingId.message(),
            ));
        }
        let reply = context
            .cluster
            .work_binding_update(WorkBindingUpdatePayload {
                binding_id: arguments.binding_id,
                relation_state: arguments.relation_state,
                sort_order: arguments.sort_order,
                dispatch_meta: arguments.dispatch_meta,
            })
            .await?;
        if reply.success {
            if let Some(binding) = reply.binding {
                return reply_value(&WorkBindingUpdateOutput { binding });
            }
        }
        Err(map_work_server_error(
            reply.error_kind.as_deref(),
            reply.error,
            "the Server returned no updated Work binding",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::project_schema::assert_connector_safe_schema;
    use crate::tools::test_support::{arguments, context, Recorded, Recording};
    use std::sync::Arc;

    const BINDING_ID: &str = "wb-11111111-1111-4111-8111-111111111111";

    #[test]
    fn schemas_conform_to_connector_safe_contract() {
        let input = NessionServerWorkBindingUpdate.input_schema();
        let output = NessionServerWorkBindingUpdate.output_schema();
        assert_connector_safe_schema("nession_server_work_binding_update", "inputSchema", &input);
        assert_connector_safe_schema(
            "nession_server_work_binding_update",
            "outputSchema",
            &output,
        );
        parse_arguments::<Arguments>(arguments(input["examples"][0].clone()))
            .expect("valid example");
    }

    #[tokio::test]
    async fn updates_binding_state() {
        let recorder = Arc::new(Recording::default());
        let reply = NessionServerWorkBindingUpdate
            .call(
                &context(&recorder),
                arguments(json!({ "binding_id": BINDING_ID, "relation_state": "done" })),
            )
            .await
            .expect("reply");
        assert_eq!(reply["binding"]["binding_id"], BINDING_ID);
        assert_eq!(reply["binding"]["relation_state"], "done");
        assert!(matches!(
            recorder.calls().as_slice(),
            [Recorded::WorkBindingUpdate(_)]
        ));
    }
}
