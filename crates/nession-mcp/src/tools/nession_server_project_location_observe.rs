//! `nession_server_project_location_observe` — read-only live Agent
//! observation for one unified `ProjectLocation` (`#5820`).

use async_trait::async_trait;
use nession_protocol::contracts::project::v1::{
    is_valid_location_id, is_valid_project_id, ProjectLocationObservation,
    ProjectLocationObservePayload, ProjectValidationError,
};
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::error::{ToolError, ToolErrorKind};
use crate::tool::{non_empty, parse_arguments, reply_value, ToolContext, ToolHandler};
use crate::tools::project_schema::{
    connector_safe_schema, map_project_server_error, set_schema_examples,
};

/// The Tool definition.
pub struct NessionServerProjectLocationObserve;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Arguments {
    /// Owning Project identity (`project-<uuid>`, required; discover via `nession_server_project_list` or `nession_server_project_get`).
    project_id: String,
    /// Target Location identity (`loc-<uuid>`, required; discover via `nession_server_project_get`).
    location_id: String,
}

#[async_trait]
impl ToolHandler for NessionServerProjectLocationObserve {
    fn name(&self) -> &'static str {
        "nession_server_project_location_observe"
    }

    fn description(&self) -> &'static str {
        "Observe live state for one unified Project Location from its owning Agent (read-only). \
         Returns `availability` (`verified`, `missing`, `not_a_directory`, `agent_offline`, or \
         `permission_denied`), Git topology + discovered worktrees with `bound_session_ids[]` for \
         `existing` Locations, or Managed telemetry (strictly omitting any physical host cache \
         path) for `managed` Locations. When the owning Agent is offline, returns \
         `availability: \"agent_offline\"` instead of failing. Discover `project_id` and \
         `location_id` via `nession_server_project_get`. Example: \
         {\"project_id\":\"project-123e4567-e89b-42d3-a456-426614174000\",\"location_id\":\"loc-00000000-0000-4000-8000-000000000001\"}"
    }

    fn input_schema(&self) -> Map<String, Value> {
        let mut schema = connector_safe_schema::<Arguments>();
        set_schema_examples(
            &mut schema,
            json!([
                {
                    "project_id": "project-123e4567-e89b-42d3-a456-426614174000",
                    "location_id": "loc-00000000-0000-4000-8000-000000000001"
                }
            ]),
        );
        schema
    }

    fn output_schema(&self) -> Map<String, Value> {
        connector_safe_schema::<ProjectLocationObservation>()
    }

    async fn call(
        &self,
        context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        let arguments: Arguments = parse_arguments(arguments)?;
        non_empty(&arguments.project_id, "project_id")?;
        non_empty(&arguments.location_id, "location_id")?;
        if !is_valid_project_id(&arguments.project_id) {
            return Err(ToolError::with_reason(
                ToolErrorKind::InvalidArgument,
                "invalid_project_id",
                ProjectValidationError::InvalidProjectId.message(),
            ));
        }
        if !is_valid_location_id(&arguments.location_id) {
            return Err(ToolError::with_reason(
                ToolErrorKind::InvalidArgument,
                "invalid_location_id",
                ProjectValidationError::InvalidLocationId.message(),
            ));
        }
        let reply = context
            .cluster
            .project_location_observe(ProjectLocationObservePayload {
                project_id: arguments.project_id,
                location_id: arguments.location_id,
            })
            .await?;
        if reply.success {
            if let Some(observation) = reply.observation {
                return reply_value(&observation);
            }
        }
        Err(map_project_server_error(
            reply.error_kind.as_deref(),
            reply.reason.as_deref(),
            None,
            reply.error,
            "the Server returned no Project Location observation",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::project_schema::assert_connector_safe_schema;
    use crate::tools::test_support::{arguments, context, Recording};
    use std::sync::Arc;

    #[test]
    fn schemas_conform_to_5819_connector_safe_contract() {
        let input = NessionServerProjectLocationObserve.input_schema();
        let output = NessionServerProjectLocationObserve.output_schema();
        assert_connector_safe_schema(
            "nession_server_project_location_observe",
            "inputSchema",
            &input,
        );
        assert_connector_safe_schema(
            "nession_server_project_location_observe",
            "outputSchema",
            &output,
        );
        let example = input["examples"][0].clone();
        parse_arguments::<Arguments>(arguments(example)).expect("example must parse cleanly");
    }

    #[tokio::test]
    async fn malformed_ids_never_reach_backend() {
        let recorder = Arc::new(Recording::default());
        let err = NessionServerProjectLocationObserve
            .call(
                &context(&recorder),
                arguments(json!({
                    "project_id": "invalid",
                    "location_id": "loc-00000000-0000-4000-8000-000000000001"
                })),
            )
            .await
            .expect_err("invalid project_id");
        assert_eq!(err.kind, ToolErrorKind::InvalidArgument);
        assert_eq!(err.reason.as_deref(), Some("invalid_project_id"));

        let err = NessionServerProjectLocationObserve
            .call(
                &context(&recorder),
                arguments(json!({
                    "project_id": "project-123e4567-e89b-42d3-a456-426614174000",
                    "location_id": "invalid"
                })),
            )
            .await
            .expect_err("invalid location_id");
        assert_eq!(err.kind, ToolErrorKind::InvalidArgument);
        assert_eq!(err.reason.as_deref(), Some("invalid_location_id"));
        assert!(recorder.calls().is_empty());
    }
}
