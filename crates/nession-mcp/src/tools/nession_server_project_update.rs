//! `nession_server_project_update` — guarded partial metadata patch on an
//! existing Project declaration (`#5820`).
//!
//! Deliberately excludes `locations[]` so metadata edits can never wipe
//! Locations; omitted fields preserve, explicit `null` clears nullable fields,
//! empty patches are refused, and stale `expected_revision` fails closed with
//! `conflict` / `project_revision_mismatch`.

use async_trait::async_trait;
use nession_protocol::contracts::project::v1::{
    is_valid_project_id, Project, ProjectPatch, ProjectUpdatePayload, ProjectValidationError,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::error::{ToolError, ToolErrorKind};
use crate::tool::{non_empty, parse_arguments, reply_value, ToolContext, ToolHandler};
use crate::tools::project_schema::{
    connector_safe_schema, map_project_server_error, set_schema_examples,
    validate_env_profile_filenames, ProjectSourceArg, SessionDefaultsArg,
};

/// The Tool definition.
pub struct NessionServerProjectUpdate;

fn deserialize_patch_field<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Arguments {
    /// Target Project identity (`project-<uuid>`, required; discover via `nession_server_project_list` or `nession_server_project_get`).
    project_id: String,
    /// Optimistic-concurrency revision last read from `nession_server_project_get` or a prior mutation reply (required, integer >= 1). Stale values fail with `conflict` / `project_revision_mismatch` and `current_revision`.
    expected_revision: u64,
    /// Replacement Project name (1..=120 chars, no control chars). Omitted preserves the current name.
    #[serde(default)]
    name: Option<String>,
    /// Optional description patch: omitted preserves, explicit `null` clears, string (<=2000 chars) replaces.
    #[serde(default, deserialize_with = "deserialize_patch_field")]
    description: Option<Option<String>>,
    /// Optional declarative Git source patch: omitted preserves, explicit `null` clears, object replaces. Never clones.
    #[serde(default, deserialize_with = "deserialize_patch_field")]
    source: Option<Option<ProjectSourceArg>>,
    /// Optional create-time Session defaults patch: omitted preserves, explicit `null` clears, object replaces. `env_profile_ids` stores Server ENV filenames only (`*.env` from `nession_server_env_list`).
    #[serde(default, deserialize_with = "deserialize_patch_field")]
    session_defaults: Option<Option<SessionDefaultsArg>>,
    /// Optional immutable EROFS image digest patch (`sha256:<64 lowercase hex>` from `nession_server_image_list`): omitted preserves, explicit `null` clears, digest replaces.
    #[serde(default, deserialize_with = "deserialize_patch_field")]
    image_digest: Option<Option<String>>,
}

/// The success reply of `nession_server_project_update`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectUpdateOutput {
    /// Updated Project declaration with incremented `revision` and preserved `locations[]`.
    pub project: Project,
    /// Non-fatal advisory warnings (e.g. offline Agents or absent referenced ENV/image names).
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[async_trait]
impl ToolHandler for NessionServerProjectUpdate {
    fn name(&self) -> &'static str {
        "nession_server_project_update"
    }

    fn description(&self) -> &'static str {
        "Partially patch metadata of an existing Server-owned Project declaration (non-destructive). \
         Requires `project_id` and `expected_revision` read from `nession_server_project_get`. \
         Deliberately excludes `locations[]` so edits never wipe Locations; use \
         `nession_server_project_location_upsert` to manage Locations. Per field: omitted preserves, \
         explicit `null` clears nullable fields (`description`, `source`, `session_defaults`, \
         `image_digest`), and a value replaces it. Empty patches are refused (`empty_patch`). \
         Stale revisions fail with `conflict` / `project_revision_mismatch` and \
         `current_revision`. Verify with `nession_server_project_get`. Project deletion is \
         Web/CLI-only. Example: {\"project_id\":\"project-123e4567-e89b-42d3-a456-426614174000\",\"expected_revision\":1,\"name\":\"Renamed\",\"description\":null}"
    }

    fn input_schema(&self) -> Map<String, Value> {
        let mut schema = connector_safe_schema::<Arguments>();
        set_schema_examples(
            &mut schema,
            json!([
                {
                    "project_id": "project-123e4567-e89b-42d3-a456-426614174000",
                    "expected_revision": 1,
                    "name": "Renamed Project",
                    "description": null
                }
            ]),
        );
        schema
    }

    fn output_schema(&self) -> Map<String, Value> {
        connector_safe_schema::<ProjectUpdateOutput>()
    }

    async fn call(
        &self,
        context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        let arguments: Arguments = parse_arguments(arguments)?;
        non_empty(&arguments.project_id, "project_id")?;
        if !is_valid_project_id(&arguments.project_id) {
            return Err(ToolError::with_reason(
                ToolErrorKind::InvalidArgument,
                "invalid_project_id",
                ProjectValidationError::InvalidProjectId.message(),
            ));
        }
        if arguments.expected_revision < 1 {
            return Err(ToolError::invalid_argument(
                "`expected_revision` must be >= 1; read it from `nession_server_project_get`",
            ));
        }

        let session_defaults = arguments.session_defaults.map(|opt| opt.map(Into::into));
        if let Some(Some(ref defaults)) = session_defaults {
            validate_env_profile_filenames(Some(defaults))?;
        }
        let patch = ProjectPatch {
            name: arguments.name,
            description: arguments.description,
            source: arguments.source.map(|opt| opt.map(Into::into)),
            session_defaults,
            image_digest: arguments.image_digest,
        };
        if patch.is_empty() {
            return Err(ToolError::with_reason(
                ToolErrorKind::InvalidArgument,
                "empty_patch",
                "Project patch must specify at least one of `name`, `description`, `source`, `session_defaults`, or `image_digest`.",
            ));
        }

        let payload = ProjectUpdatePayload {
            project_id: arguments.project_id,
            name: None,
            description: None,
            source: None,
            locations: None,
            session_defaults: None,
            image_digest: None,
            expected_revision: Some(arguments.expected_revision),
            patch: Some(patch),
        };
        let reply = context.cluster.project_update(payload).await?;
        if reply.success {
            if let Some(project) = reply.project {
                return reply_value(&ProjectUpdateOutput {
                    project,
                    warnings: reply.warnings,
                });
            }
        }
        Err(map_project_server_error(
            reply.error_kind.as_deref(),
            reply.reason.as_deref(),
            reply.current_revision,
            reply.error,
            "the Server returned no updated Project",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::project_schema::assert_connector_safe_schema;
    use crate::tools::test_support::{arguments, context, Recording};
    use std::sync::Arc;

    const PROJECT_ID: &str = "project-123e4567-e89b-42d3-a456-426614174000";

    #[test]
    fn schemas_conform_to_5819_connector_safe_contract() {
        let input = NessionServerProjectUpdate.input_schema();
        let output = NessionServerProjectUpdate.output_schema();
        assert_connector_safe_schema("nession_server_project_update", "inputSchema", &input);
        assert_connector_safe_schema("nession_server_project_update", "outputSchema", &output);
        assert!(
            input["properties"].get("locations").is_none(),
            "locations must be excluded from project_update"
        );
        let example = input["examples"][0].clone();
        parse_arguments::<Arguments>(arguments(example)).expect("example must parse cleanly");
    }

    #[tokio::test]
    async fn rejects_locations_empty_patch_and_invalid_project_id() {
        let recorder = Arc::new(Recording::default());
        let err = NessionServerProjectUpdate
            .call(
                &context(&recorder),
                arguments(json!({
                    "project_id": PROJECT_ID,
                    "expected_revision": 1,
                    "locations": []
                })),
            )
            .await
            .expect_err("locations rejected");
        assert_eq!(err.kind, ToolErrorKind::InvalidArgument);

        let err = NessionServerProjectUpdate
            .call(
                &context(&recorder),
                arguments(json!({
                    "project_id": PROJECT_ID,
                    "expected_revision": 1
                })),
            )
            .await
            .expect_err("empty patch rejected");
        assert_eq!(err.kind, ToolErrorKind::InvalidArgument);
        assert_eq!(err.reason.as_deref(), Some("empty_patch"));

        let err = NessionServerProjectUpdate
            .call(
                &context(&recorder),
                arguments(json!({
                    "project_id": "bad-id",
                    "expected_revision": 1,
                    "name": "x"
                })),
            )
            .await
            .expect_err("invalid project_id rejected");
        assert_eq!(err.kind, ToolErrorKind::InvalidArgument);
        assert_eq!(err.reason.as_deref(), Some("invalid_project_id"));
        assert!(recorder.calls().is_empty());
    }
}
