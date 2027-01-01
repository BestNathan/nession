//! `nession_server_work_update` — update a Nession-owned Native Work (`#5879`).

use async_trait::async_trait;
use nession_protocol::contracts::project::v1::LocationCheckoutMode;
use nession_protocol::contracts::work::v1::{
    is_valid_native_work_id, validate_native_work_draft_with_location, NativeWork,
    NativeWorkStatus, WorkUpdatePayload, WorkValidationError,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::error::ToolError;
use crate::tool::{non_empty, parse_arguments, reply_value, ToolContext, ToolHandler};
use crate::tools::work_schema::{
    connector_safe_work_schema, map_work_server_error, set_schema_examples,
};

/// The Tool definition.
pub struct NessionServerWorkUpdate;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Arguments {
    /// Server-minted Native Work identity (`work-<uuid>`).
    work_id: String,
    /// Updated Work title (1..=200 chars, no control chars).
    title: String,
    /// Optional updated description (<=16000 chars); omit or set `null` to clear.
    #[serde(default)]
    description: Option<String>,
    /// Updated lifecycle status (`open`, `in_progress`, `done`, or `archived`).
    status: NativeWorkStatus,
    /// Optional associated Project identity (`project-<uuid>`).
    #[serde(default)]
    project_id: Option<String>,
    /// Optional stable Project Location anchor (`loc-<uuid>`).
    #[serde(default)]
    location_id: Option<String>,
    /// Optional default checkout mode (`direct` or `worktree`).
    #[serde(default)]
    checkout_mode: Option<LocationCheckoutMode>,
}

/// The success reply of `nession_server_work_update`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkUpdateOutput {
    /// The updated Nession-owned Native Work record.
    pub work: NativeWork,
}

#[async_trait]
impl ToolHandler for NessionServerWorkUpdate {
    fn name(&self) -> &'static str {
        "nession_server_work_update"
    }

    fn description(&self) -> &'static str {
        "Update an existing Nession-owned Native Work's title, description, status, or optional \
         Project/Location metadata (non-destructive). Read current state with \
         `nession_server_work_get` first so omitted optional fields are not unintentionally cleared."
    }

    fn input_schema(&self) -> Map<String, Value> {
        let mut schema = connector_safe_work_schema::<Arguments>();
        set_schema_examples(
            &mut schema,
            json!([{
                "work_id": "work-11111111-1111-4111-8111-111111111111",
                "title": "Investigate reconnect scroll drift",
                "description": "Root cause confirmed; testing fix.",
                "status": "in_progress"
            }]),
        );
        schema
    }

    fn output_schema(&self) -> Map<String, Value> {
        connector_safe_work_schema::<WorkUpdateOutput>()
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
        let normalized = validate_native_work_draft_with_location(
            &arguments.title,
            arguments.description.as_deref(),
            arguments.status,
            arguments.project_id.as_deref(),
            arguments.location_id.as_deref(),
            arguments.checkout_mode,
        )
        .map_err(|err| ToolError::invalid_argument(err.message()))?;

        let reply = context
            .cluster
            .work_update(WorkUpdatePayload {
                work_id: arguments.work_id,
                title: normalized.title,
                description: normalized.description,
                status: normalized.status,
                project_id: normalized.project_id,
                location_id: normalized.location_id,
                checkout_mode: normalized.checkout_mode,
            })
            .await?;
        if reply.success {
            if let Some(work) = reply.work {
                return reply_value(&WorkUpdateOutput { work });
            }
        }
        Err(map_work_server_error(
            reply.error_kind.as_deref(),
            reply.error,
            "the Server returned no updated Native Work",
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
        let input = NessionServerWorkUpdate.input_schema();
        let output = NessionServerWorkUpdate.output_schema();
        assert_connector_safe_schema("nession_server_work_update", "inputSchema", &input);
        assert_connector_safe_schema("nession_server_work_update", "outputSchema", &output);
        parse_arguments::<Arguments>(arguments(input["examples"][0].clone()))
            .expect("valid example");
    }

    #[tokio::test]
    async fn updates_valid_work() {
        let recorder = Arc::new(Recording::default());
        let reply = NessionServerWorkUpdate
            .call(
                &context(&recorder),
                arguments(json!({
                    "work_id": WORK_ID,
                    "title": "Updated",
                    "status": "in_progress"
                })),
            )
            .await
            .expect("reply");
        assert_eq!(reply["work"]["work_id"], WORK_ID);
        assert_eq!(reply["work"]["status"], "in_progress");
        assert!(matches!(
            recorder.calls().as_slice(),
            [Recorded::WorkUpdate(_)]
        ));
    }
}
