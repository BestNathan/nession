//! `nession_server_work_binding_delete` — unbind a Work–Session binding without killing the Session (`#5879`).

use async_trait::async_trait;
use nession_protocol::contracts::work::v1::{
    is_valid_work_binding_id, WorkBindingDeletePayload, WorkValidationError,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::error::ToolError;
use crate::tool::{non_empty, parse_arguments, reply_value, ToolContext, ToolHandler};
use crate::tools::work_schema::{
    connector_safe_work_schema, map_work_server_error, set_schema_examples,
};

/// The Tool definition.
pub struct NessionServerWorkBindingDelete;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Arguments {
    /// Server-minted Work–Session binding identity (`wb-<uuid>`).
    binding_id: String,
}

/// The success reply of `nession_server_work_binding_delete`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkBindingDeleteOutput {
    /// Whether the binding row was removed. The associated Session is never killed.
    pub success: bool,
    /// The removed binding identifier (`wb-<uuid>`).
    pub binding_id: String,
}

#[async_trait]
impl ToolHandler for NessionServerWorkBindingDelete {
    fn name(&self) -> &'static str {
        "nession_server_work_binding_delete"
    }

    fn description(&self) -> &'static str {
        "Remove (unbind) one Work–Session binding by `binding_id` (`wb-<uuid>`). Unbinding only \
         removes the association row and never kills or modifies the running Session or external \
         GitHub Issue."
    }

    fn input_schema(&self) -> Map<String, Value> {
        let mut schema = connector_safe_work_schema::<Arguments>();
        set_schema_examples(
            &mut schema,
            json!([{ "binding_id": "wb-11111111-1111-4111-8111-111111111111" }]),
        );
        schema
    }

    fn output_schema(&self) -> Map<String, Value> {
        connector_safe_work_schema::<WorkBindingDeleteOutput>()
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
        let binding_id = arguments.binding_id;
        let reply = context
            .cluster
            .work_binding_delete(WorkBindingDeletePayload {
                binding_id: binding_id.clone(),
            })
            .await?;
        if reply.success {
            return reply_value(&WorkBindingDeleteOutput {
                success: true,
                binding_id,
            });
        }
        Err(map_work_server_error(
            reply.error_kind.as_deref(),
            reply.error,
            "the Server refused to delete the Work binding",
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
        let input = NessionServerWorkBindingDelete.input_schema();
        let output = NessionServerWorkBindingDelete.output_schema();
        assert_connector_safe_schema("nession_server_work_binding_delete", "inputSchema", &input);
        assert_connector_safe_schema(
            "nession_server_work_binding_delete",
            "outputSchema",
            &output,
        );
        parse_arguments::<Arguments>(arguments(input["examples"][0].clone()))
            .expect("valid example");
    }

    #[tokio::test]
    async fn deletes_binding_without_touching_session() {
        let recorder = Arc::new(Recording::default());
        let reply = NessionServerWorkBindingDelete
            .call(
                &context(&recorder),
                arguments(json!({ "binding_id": BINDING_ID })),
            )
            .await
            .expect("reply");
        assert_eq!(reply["success"], true);
        assert_eq!(reply["binding_id"], BINDING_ID);
        assert_eq!(
            recorder.calls(),
            vec![Recorded::WorkBindingDelete(BINDING_ID.to_string())]
        );
    }
}
