//! `nession_server_work_get` — read one Nession-owned Native Work (`#5879`).

use async_trait::async_trait;
use nession_protocol::contracts::work::v1::{
    is_valid_native_work_id, NativeWork, WorkGetPayload, WorkValidationError,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::error::ToolError;
use crate::tool::{non_empty, parse_arguments, reply_value, ToolContext, ToolHandler};
use crate::tools::work_schema::{
    connector_safe_work_schema, map_work_server_error, set_schema_examples,
};

/// The Tool definition.
pub struct NessionServerWorkGet;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Arguments {
    /// Server-minted Native Work identity (`work-<uuid>`).
    work_id: String,
}

/// The success reply of `nession_server_work_get`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkGetOutput {
    /// The requested Nession-owned Native Work record, including its full description.
    pub work: NativeWork,
}

#[async_trait]
impl ToolHandler for NessionServerWorkGet {
    fn name(&self) -> &'static str {
        "nession_server_work_get"
    }

    fn description(&self) -> &'static str {
        "Read one Nession-owned Native Work by `work_id` (`work-<uuid>`) including its full \
         description, status, and optional Project/Location metadata (read-only). Used by Coding \
         Agents receiving minimal `native:work-<uuid>` reference prompts to fetch full task details \
         on demand."
    }

    fn input_schema(&self) -> Map<String, Value> {
        let mut schema = connector_safe_work_schema::<Arguments>();
        set_schema_examples(
            &mut schema,
            json!([{ "work_id": "work-11111111-1111-4111-8111-111111111111" }]),
        );
        schema
    }

    fn output_schema(&self) -> Map<String, Value> {
        connector_safe_work_schema::<WorkGetOutput>()
    }

    async fn call(
        &self,
        context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        let arguments: Arguments = parse_arguments(arguments)?;
        non_empty(&arguments.work_id, "work_id")?;
        if !is_valid_native_work_id(&arguments.work_id) {
            return Err(ToolError::invalid_argument(
                WorkValidationError::InvalidWorkId.message(),
            ));
        }
        let reply = context
            .cluster
            .work_get(WorkGetPayload {
                work_id: arguments.work_id,
            })
            .await?;
        if reply.success {
            if let Some(work) = reply.work {
                return reply_value(&WorkGetOutput { work });
            }
        }
        Err(map_work_server_error(
            reply.error_kind.as_deref(),
            reply.error,
            "the Server returned no Native Work",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::project_schema::assert_connector_safe_schema;
    use crate::tools::test_support::{arguments, context, Recorded, Recording};
    use std::sync::Arc;

    const WORK_ID: &str = "work-11111111-1111-4111-8111-111111111111";

    #[test]
    fn schemas_conform_to_connector_safe_contract() {
        let input = NessionServerWorkGet.input_schema();
        let output = NessionServerWorkGet.output_schema();
        assert_connector_safe_schema("nession_server_work_get", "inputSchema", &input);
        assert_connector_safe_schema("nession_server_work_get", "outputSchema", &output);
        parse_arguments::<Arguments>(arguments(input["examples"][0].clone()))
            .expect("valid example");
    }

    #[tokio::test]
    async fn rejects_malformed_id_and_reads_valid_work() {
        let recorder = Arc::new(Recording::default());
        let err = NessionServerWorkGet
            .call(
                &context(&recorder),
                arguments(json!({ "work_id": "bad-id" })),
            )
            .await
            .expect_err("bad id");
        assert_eq!(err.kind, crate::error::ToolErrorKind::InvalidArgument);
        assert!(recorder.calls().is_empty());

        let reply = NessionServerWorkGet
            .call(
                &context(&recorder),
                arguments(json!({ "work_id": WORK_ID })),
            )
            .await
            .expect("reply");
        assert_eq!(reply["work"]["work_id"], WORK_ID);
        assert_eq!(
            recorder.calls(),
            vec![Recorded::WorkGet(WORK_ID.to_string())]
        );
    }
}
