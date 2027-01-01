//! `nession_server_work_create` — create a Nession-owned Native Work (`#5879`).

use async_trait::async_trait;
use nession_protocol::contracts::project::v1::LocationCheckoutMode;
use nession_protocol::contracts::work::v1::{
    validate_native_work_draft_with_location, NativeWork, NativeWorkStatus, WorkCreatePayload,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::error::ToolError;
use crate::tool::{parse_arguments, reply_value, ToolContext, ToolHandler};
use crate::tools::work_schema::{
    connector_safe_work_schema, map_work_server_error, set_schema_examples,
};

/// The Tool definition.
pub struct NessionServerWorkCreate;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Arguments {
    /// Short human-readable Work title (required, 1..=200 chars, no control chars).
    title: String,
    /// Optional Nession-owned Work description (<=16000 chars).
    #[serde(default)]
    description: Option<String>,
    /// Optional initial lifecycle status (`open`, `in_progress`, `done`, or `archived`; defaults to `open`).
    #[serde(default)]
    status: Option<NativeWorkStatus>,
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

/// The success reply of `nession_server_work_create`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkCreateOutput {
    /// The newly created Nession-owned Native Work including its Server-minted `work_id`.
    pub work: NativeWork,
}

#[async_trait]
impl ToolHandler for NessionServerWorkCreate {
    fn name(&self) -> &'static str {
        "nession_server_work_create"
    }

    fn description(&self) -> &'static str {
        "Create a new Nession-owned Native Work (non-destructive). Supply a `title` and optional \
         `description`, `status` (defaults to `open`), `project_id`, `location_id`, and \
         `checkout_mode`. Returns the persisted record with its Server-minted `work-<uuid>` ID. \
         Native Work deletion is Web/CLI-only (`server.work.delete`)."
    }

    fn input_schema(&self) -> Map<String, Value> {
        let mut schema = connector_safe_work_schema::<Arguments>();
        set_schema_examples(
            &mut schema,
            json!([{
                "title": "Investigate reconnect scroll drift",
                "description": "Verify terminal scrollback alignment after temporary disconnects.",
                "status": "open"
            }]),
        );
        schema
    }

    fn output_schema(&self) -> Map<String, Value> {
        connector_safe_work_schema::<WorkCreateOutput>()
    }

    async fn call(
        &self,
        context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        let arguments: Arguments = parse_arguments(arguments)?;
        let status = arguments.status.unwrap_or_default();
        let normalized = validate_native_work_draft_with_location(
            &arguments.title,
            arguments.description.as_deref(),
            status,
            arguments.project_id.as_deref(),
            arguments.location_id.as_deref(),
            arguments.checkout_mode,
        )
        .map_err(|err| ToolError::invalid_argument(err.message()))?;

        let reply = context
            .cluster
            .work_create(WorkCreatePayload {
                title: normalized.title,
                description: normalized.description,
                status: Some(normalized.status),
                project_id: normalized.project_id,
                location_id: normalized.location_id,
                checkout_mode: normalized.checkout_mode,
            })
            .await?;
        if reply.success {
            if let Some(work) = reply.work {
                return reply_value(&WorkCreateOutput { work });
            }
        }
        Err(map_work_server_error(
            reply.error_kind.as_deref(),
            reply.error,
            "the Server returned no created Native Work",
        ))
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
        let input = NessionServerWorkCreate.input_schema();
        let output = NessionServerWorkCreate.output_schema();
        assert_connector_safe_schema("nession_server_work_create", "inputSchema", &input);
        assert_connector_safe_schema("nession_server_work_create", "outputSchema", &output);
        parse_arguments::<Arguments>(arguments(input["examples"][0].clone()))
            .expect("valid example");
    }

    #[tokio::test]
    async fn validates_title_and_creates_work() {
        let recorder = Arc::new(Recording::default());
        let err = NessionServerWorkCreate
            .call(&context(&recorder), arguments(json!({ "title": "   " })))
            .await
            .expect_err("empty title");
        assert_eq!(err.kind, crate::error::ToolErrorKind::InvalidArgument);
        assert!(recorder.calls().is_empty());

        let reply = NessionServerWorkCreate
            .call(
                &context(&recorder),
                arguments(json!({ "title": "Track rollout", "status": "open" })),
            )
            .await
            .expect("reply");
        assert_eq!(reply["work"]["title"], "Track rollout");
        assert!(matches!(
            recorder.calls().as_slice(),
            [Recorded::WorkCreate(_)]
        ));
    }
}
