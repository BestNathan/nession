//! `nession_server_project_location_upsert` — create or update one unified
//! `ProjectLocation` (`existing` or `managed`) with `expected_revision` CAS
//! and create-branch UUID `request_id` idempotency (`#5820`).

use async_trait::async_trait;
use nession_protocol::contracts::project::v1::{
    is_valid_location_id, is_valid_project_id, validate_location_draft, ProjectLocation,
    ProjectLocationCreatePayload, ProjectLocationUpdatePayload, ProjectValidationError,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::error::{ToolError, ToolErrorKind};
use crate::tool::{non_empty, parse_arguments, reply_value, ToolContext, ToolHandler};
use crate::tools::project_schema::{
    classify_and_validate_uuid, connector_safe_schema, map_project_server_error,
    reject_managed_host_path, set_schema_examples, CheckoutPolicyArg, LocationKindArg,
};

/// The Tool definition.
pub struct NessionServerProjectLocationUpsert;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Arguments {
    /// Owning Project identity (`project-<uuid>`, required; discover via `nession_server_project_list` or `nession_server_project_get`).
    project_id: String,
    /// Optimistic-concurrency revision last read from `nession_server_project_get` or a prior mutation reply (required, integer >= 1). Stale values fail with `conflict` / `project_revision_mismatch` and `current_revision`.
    expected_revision: u64,
    /// Existing Location identity (`loc-<uuid>` from `nession_server_project_get`). Omit to create a new Location (requires `request_id`); supply to update an existing Location.
    #[serde(default)]
    location_id: Option<String>,
    /// Caller-generated UUID idempotency key. Required when creating (`location_id` omitted); replaying the same `request_id` with identical payload returns the original Location (`replayed: true`), even after `projects.revision` incremented. Mismatched payload fails with `conflict` / `idempotency_payload_mismatch`.
    #[serde(default)]
    request_id: Option<String>,
    /// Optional human-readable Location label (1..=120 chars, no control chars). Derived from `path` or `workspace_id` when omitted.
    #[serde(default)]
    name: Option<String>,
    /// Whether this Location becomes the Project default (defaults to `false`). Setting `true` atomically clears `is_default` on all sibling Locations.
    #[serde(default)]
    is_default: bool,
    /// Backing resource discriminator (`existing` host directory or `managed` Agent Workspace; never accepts host cache paths on `managed`). Discover `agent_id` via `nession_server_list_agents` and digests via `nession_server_image_list`.
    kind: LocationKindArg,
    /// Optional checkout and Git worktree policy for Sessions launched on this Location.
    #[serde(default)]
    checkout_policy: CheckoutPolicyArg,
}

/// The success reply of `nession_server_project_location_upsert`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectLocationUpsertOutput {
    /// Whether this call created a new Location (`created`) or updated an existing one (`updated`).
    pub operation: String,
    /// Updated monotonic Project `revision` after this mutation (or original committed revision on replay).
    pub revision: u64,
    /// The persisted unified `ProjectLocation` (strictly omits host path for `managed` Locations).
    pub location: ProjectLocation,
    /// Non-fatal advisory warnings (e.g. offline Agent or absent referenced digests).
    #[serde(default)]
    pub warnings: Vec<String>,
    /// `true` when this create call replayed a previously committed result for the same `request_id`.
    #[serde(default)]
    pub replayed: bool,
}

#[async_trait]
impl ToolHandler for NessionServerProjectLocationUpsert {
    fn name(&self) -> &'static str {
        "nession_server_project_location_upsert"
    }

    fn description(&self) -> &'static str {
        "Create (when `location_id` is omitted) or update (when `location_id` is supplied) one \
         unified Project Location (`existing` host directory or `managed` Agent Workspace) with \
         `expected_revision` CAS from `nession_server_project_get` (non-destructive). Creating \
         requires a caller UUID `request_id` for idempotent retries; updating refuses unknown \
         `location_id` with `not_found`. Setting `is_default: true` atomically clears the flag on \
         all sibling Locations. Duplicate `(agent_id, path)` or `(agent_id, workspace_id)` fails \
         with `conflict` / `duplicate_location`. Managed Locations strictly forbid physical host \
         cache paths (`host_path_forbidden`). Discover `agent_id` via `nession_server_list_agents` \
         and digests via `nession_server_image_list`. Location removal is Web/CLI-only. Example \
         (create): {\"project_id\":\"project-123e4567-e89b-42d3-a456-426614174000\",\"expected_revision\":1,\"request_id\":\"22222222-2222-4222-8222-222222222222\",\"is_default\":true,\"kind\":{\"type\":\"existing\",\"agent_id\":\"agent-1\",\"path\":\"/srv/repo\"}}"
    }

    fn input_schema(&self) -> Map<String, Value> {
        let mut schema = connector_safe_schema::<Arguments>();
        set_schema_examples(
            &mut schema,
            json!([
                {
                    "project_id": "project-123e4567-e89b-42d3-a456-426614174000",
                    "expected_revision": 1,
                    "request_id": "22222222-2222-4222-8222-222222222222",
                    "name": "primary-repo",
                    "is_default": true,
                    "kind": {
                        "type": "existing",
                        "agent_id": "agent-1",
                        "path": "/srv/repo"
                    },
                    "checkout_policy": {
                        "default_mode": "worktree",
                        "root_protection": "forbid_direct",
                        "default_base_ref": "origin/main",
                        "fetch_before_worktree": true
                    }
                },
                {
                    "project_id": "project-123e4567-e89b-42d3-a456-426614174000",
                    "expected_revision": 2,
                    "location_id": "loc-00000000-0000-4000-8000-000000000001",
                    "name": "managed-sandbox",
                    "is_default": false,
                    "kind": {
                        "type": "managed",
                        "agent_id": "agent-1",
                        "workspace_id": "ws_12345678-1234-4234-8234-123456789abc",
                        "lower_digests": [],
                        "toolchains": []
                    }
                }
            ]),
        );
        schema
    }

    fn output_schema(&self) -> Map<String, Value> {
        connector_safe_schema::<ProjectLocationUpsertOutput>()
    }

    async fn call(
        &self,
        context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        reject_managed_host_path(&arguments)?;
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

        let kind: nession_protocol::contracts::project::v1::LocationKind = arguments.kind.into();
        let checkout_policy = arguments.checkout_policy.into();

        if let Some(location_id) = arguments.location_id {
            if !is_valid_location_id(&location_id) {
                return Err(ToolError::with_reason(
                    ToolErrorKind::InvalidArgument,
                    "invalid_location_id",
                    ProjectValidationError::InvalidLocationId.message(),
                ));
            }
            if let Err(err) = validate_location_draft(
                Some(&location_id),
                arguments.name.as_deref(),
                arguments.is_default,
                &kind,
                &checkout_policy,
            ) {
                return Err(ToolError::invalid_argument(err.message()));
            }
            let reply = context
                .cluster
                .project_location_update(ProjectLocationUpdatePayload {
                    project_id: arguments.project_id,
                    location_id,
                    name: arguments.name,
                    is_default: arguments.is_default,
                    kind,
                    checkout_policy,
                    expected_revision: Some(arguments.expected_revision),
                })
                .await?;
            if reply.success {
                if let Some(location) = reply.location {
                    return reply_value(&ProjectLocationUpsertOutput {
                        operation: "updated".to_string(),
                        revision: reply.revision.unwrap_or(arguments.expected_revision + 1),
                        location,
                        warnings: reply.warnings,
                        replayed: false,
                    });
                }
            }
            Err(map_project_server_error(
                reply.error_kind.as_deref(),
                reply.reason.as_deref(),
                reply.current_revision,
                reply.error,
                "the Server returned no updated Project Location",
            ))
        } else {
            let raw_request_id = arguments.request_id.as_deref().ok_or_else(|| {
                ToolError::with_reason(
                    ToolErrorKind::InvalidArgument,
                    "invalid_request_id",
                    "`request_id` (UUID) is required when creating a new Location (`location_id` omitted)",
                )
            })?;
            let request_id = classify_and_validate_uuid(raw_request_id)?;
            if let Err(err) = validate_location_draft(
                None,
                arguments.name.as_deref(),
                arguments.is_default,
                &kind,
                &checkout_policy,
            ) {
                return Err(ToolError::invalid_argument(err.message()));
            }
            let reply = context
                .cluster
                .project_location_create(ProjectLocationCreatePayload {
                    project_id: arguments.project_id,
                    name: arguments.name,
                    is_default: arguments.is_default,
                    kind,
                    checkout_policy,
                    expected_revision: Some(arguments.expected_revision),
                    request_id: Some(request_id),
                })
                .await?;
            if reply.success {
                if let Some(location) = reply.location {
                    return reply_value(&ProjectLocationUpsertOutput {
                        operation: "created".to_string(),
                        revision: reply.revision.unwrap_or(arguments.expected_revision + 1),
                        location,
                        warnings: reply.warnings,
                        replayed: reply.replayed.unwrap_or(false),
                    });
                }
            }
            Err(map_project_server_error(
                reply.error_kind.as_deref(),
                reply.reason.as_deref(),
                reply.current_revision,
                reply.error,
                "the Server returned no created Project Location",
            ))
        }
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
        let input = NessionServerProjectLocationUpsert.input_schema();
        let output = NessionServerProjectLocationUpsert.output_schema();
        assert_connector_safe_schema(
            "nession_server_project_location_upsert",
            "inputSchema",
            &input,
        );
        assert_connector_safe_schema(
            "nession_server_project_location_upsert",
            "outputSchema",
            &output,
        );
        for ex in input["examples"].as_array().expect("examples") {
            parse_arguments::<Arguments>(arguments(ex.clone()))
                .expect("every example must parse cleanly");
        }
    }

    #[tokio::test]
    async fn create_requires_uuid_request_id_and_forbids_managed_host_path() {
        let recorder = Arc::new(Recording::default());
        let err = NessionServerProjectLocationUpsert
            .call(
                &context(&recorder),
                arguments(json!({
                    "project_id": PROJECT_ID,
                    "expected_revision": 1,
                    "kind": { "type": "existing", "agent_id": "agent-1", "path": "/srv/a" }
                })),
            )
            .await
            .expect_err("request_id required on create");
        assert_eq!(err.kind, ToolErrorKind::InvalidArgument);
        assert_eq!(err.reason.as_deref(), Some("invalid_request_id"));

        let err = NessionServerProjectLocationUpsert
            .call(
                &context(&recorder),
                arguments(json!({
                    "project_id": PROJECT_ID,
                    "expected_revision": 1,
                    "request_id": "22222222-2222-4222-8222-222222222222",
                    "kind": {
                        "type": "managed",
                        "agent_id": "agent-1",
                        "workspace_id": "ws_12345678-1234-4234-8234-123456789abc",
                        "cache_path": "/var/lib/cache"
                    }
                })),
            )
            .await
            .expect_err("host cache path refused");
        assert_eq!(err.kind, ToolErrorKind::InvalidArgument);
        assert_eq!(err.reason.as_deref(), Some("host_path_forbidden"));

        let err = NessionServerProjectLocationUpsert
            .call(
                &context(&recorder),
                arguments(json!({
                    "project_id": PROJECT_ID,
                    "expected_revision": 1,
                    "location_id": "bad-loc",
                    "kind": { "type": "existing", "agent_id": "agent-1", "path": "/srv/a" }
                })),
            )
            .await
            .expect_err("invalid location_id refused");
        assert_eq!(err.kind, ToolErrorKind::InvalidArgument);
        assert_eq!(err.reason.as_deref(), Some("invalid_location_id"));
        assert!(recorder.calls().is_empty());
    }
}
