//! `nession_server_project_create` — create a new Project declaration with
//! UUID `request_id` idempotency (`#5820`).

use async_trait::async_trait;
use nession_protocol::contracts::project::v1::{
    validate_project_draft, Project, ProjectCreatePayload, ProjectLocationDraft,
    ProjectLocationInput,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::error::{ToolError, ToolErrorKind};
use crate::tool::{non_empty, parse_arguments, reply_value, ToolContext, ToolHandler};
use crate::tools::project_schema::{
    classify_and_validate_uuid, connector_safe_schema, map_project_server_error,
    reject_managed_host_path, set_schema_examples, validate_env_profile_filenames,
    CheckoutPolicyArg, LocationKindArg, ProjectSourceArg, SessionDefaultsArg,
};

/// The Tool definition.
pub struct NessionServerProjectCreate;

/// Strict tagged Location draft accepted by `nession_server_project_create`.
#[derive(Debug, Clone, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct LocationDraftArg {
    /// Optional human-readable Location label (1..=120 chars, no control chars). Derived from `path` or `workspace_id` when omitted.
    #[serde(default)]
    name: Option<String>,
    /// Whether this Location is the Project default (defaults to `false`; at most one Location per Project may be `true`).
    #[serde(default)]
    is_default: bool,
    /// Backing resource discriminator (`existing` host directory or `managed` Agent Workspace; never accepts host cache paths on `managed`). Discover `agent_id` via `nession_server_list_agents` and digests via `nession_server_image_list`.
    kind: LocationKindArg,
    /// Optional checkout and Git worktree policy for Sessions launched on this Location.
    #[serde(default)]
    checkout_policy: CheckoutPolicyArg,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Arguments {
    /// Caller-generated UUID idempotency key (required). Replaying the same `request_id` with an identical normalized payload returns the original Project (`replayed: true`); reusing it with a different payload fails with `conflict` / `idempotency_payload_mismatch`.
    request_id: String,
    /// Human-readable Project name (required, 1..=120 Unicode scalar chars, no control chars).
    name: String,
    /// Optional free-text Project description (<=2000 chars, no forbidden control chars).
    #[serde(default)]
    description: Option<String>,
    /// Optional declarative Git source (`repository_url` + `ref`); never clones or modifies a repository.
    #[serde(default)]
    source: Option<ProjectSourceArg>,
    /// Optional initial unified Locations (max 64; at most one `is_default: true`; duplicate `(agent_id, path)` or `(agent_id, workspace_id)` refused). Use `nession_server_list_agents` to discover `agent_id` and `nession_server_image_list` for digests.
    #[serde(default)]
    locations: Vec<LocationDraftArg>,
    /// Optional create-time Session defaults. `env_profile_ids` stores Server ENV filenames only (max 32, each `*.env`; discover via `nession_server_env_list`); never stores or expands secrets.
    #[serde(default)]
    session_defaults: Option<SessionDefaultsArg>,
    /// Optional immutable EROFS image digest (`sha256:<64 lowercase hex>`; discover via `nession_server_image_list`). Link-only; never mutates the image store.
    #[serde(default)]
    image_digest: Option<String>,
}

/// The success reply of `nession_server_project_create`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectCreateOutput {
    /// The persisted Project declaration including Server-minted `project_id` and `revision: 1`.
    pub project: Project,
    /// Non-fatal advisory warnings (e.g. offline Agents or absent referenced ENV/image names).
    #[serde(default)]
    pub warnings: Vec<String>,
    /// `true` when this call replayed a previously committed create for the same `request_id`.
    #[serde(default)]
    pub replayed: bool,
}

#[async_trait]
impl ToolHandler for NessionServerProjectCreate {
    fn name(&self) -> &'static str {
        "nession_server_project_create"
    }

    fn description(&self) -> &'static str {
        "Create a new Server-owned Project declaration (non-destructive). Requires a caller UUID \
         `request_id` for idempotent retries and a `name` (1..=120 chars). Optionally declares \
         `description`, declarative Git `source`, initial unified `locations` (`existing` or \
         `managed`; never accepts physical host cache paths on `managed`), link-only \
         `session_defaults` (ENV filenames from `nession_server_env_list`, never secrets), and \
         `image_digest` (from `nession_server_image_list`). Discover `agent_id` via \
         `nession_server_list_agents`. Offline Agents and absent ENV/image names succeed with \
         non-fatal `warnings`. Verify afterwards with `nession_server_project_get`. Project \
         deletion is Web/CLI-only. Example: {\"request_id\":\"11111111-1111-4111-8111-111111111111\",\"name\":\"demo\",\"locations\":[{\"is_default\":true,\"kind\":{\"type\":\"existing\",\"agent_id\":\"agent-1\",\"path\":\"/srv/demo\"}}]}"
    }

    fn input_schema(&self) -> Map<String, Value> {
        let mut schema = connector_safe_schema::<Arguments>();
        set_schema_examples(
            &mut schema,
            json!([
                {
                    "request_id": "11111111-1111-4111-8111-111111111111",
                    "name": "Nession Workspace",
                    "description": "Primary development declaration",
                    "source": {
                        "repository_url": "https://github.com/BestNathan/nession.git",
                        "ref": "main"
                    },
                    "locations": [
                        {
                            "name": "main-checkout",
                            "is_default": true,
                            "kind": {
                                "type": "existing",
                                "agent_id": "agent-1",
                                "path": "/srv/nession"
                            },
                            "checkout_policy": {
                                "default_mode": "worktree",
                                "root_protection": "warn",
                                "fetch_before_worktree": false
                            }
                        }
                    ],
                    "session_defaults": {
                        "env_profile_ids": ["base.env"]
                    }
                }
            ]),
        );
        schema
    }

    fn output_schema(&self) -> Map<String, Value> {
        connector_safe_schema::<ProjectCreateOutput>()
    }

    async fn call(
        &self,
        context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        reject_managed_host_path(&arguments)?;
        let arguments: Arguments = parse_arguments(arguments)?;
        let request_id = classify_and_validate_uuid(&arguments.request_id)?;
        non_empty(&arguments.name, "name")?;

        let source = arguments.source.map(Into::into);
        let session_defaults = arguments.session_defaults.map(Into::into);
        validate_env_profile_filenames(session_defaults.as_ref())?;

        let locations: Vec<ProjectLocationInput> = arguments
            .locations
            .into_iter()
            .map(|loc| {
                ProjectLocationInput::Unified(ProjectLocationDraft {
                    location_id: None,
                    name: loc.name,
                    is_default: loc.is_default,
                    kind: loc.kind.into(),
                    checkout_policy: loc.checkout_policy.into(),
                })
            })
            .collect();

        if let Err(err) = validate_project_draft(
            &arguments.name,
            arguments.description.as_deref(),
            source.as_ref(),
            &locations,
            session_defaults.as_ref(),
            arguments.image_digest.as_deref(),
        ) {
            let (kind, reason) = match err {
                nession_protocol::contracts::project::v1::ProjectValidationError::DuplicateLocation { .. } => {
                    (ToolErrorKind::Conflict, Some("duplicate_location"))
                }
                _ => (ToolErrorKind::InvalidArgument, None),
            };
            return Err(match reason {
                Some(r) => ToolError::with_reason(kind, r, err.message()),
                None => ToolError::new(kind, err.message()),
            });
        }

        let payload = ProjectCreatePayload {
            name: arguments.name,
            description: arguments.description,
            source,
            locations,
            session_defaults,
            image_digest: arguments.image_digest,
            request_id: Some(request_id),
        };
        let reply = context.cluster.project_create(payload).await?;
        if reply.success {
            if let Some(project) = reply.project {
                return reply_value(&ProjectCreateOutput {
                    project,
                    warnings: reply.warnings,
                    replayed: reply.replayed.unwrap_or(false),
                });
            }
        }
        Err(map_project_server_error(
            reply.error_kind.as_deref(),
            reply.reason.as_deref(),
            None,
            reply.error,
            "the Server returned no Project",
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
        let input = NessionServerProjectCreate.input_schema();
        let output = NessionServerProjectCreate.output_schema();
        assert_connector_safe_schema("nession_server_project_create", "inputSchema", &input);
        assert_connector_safe_schema("nession_server_project_create", "outputSchema", &output);
        let example = input["examples"][0].clone();
        parse_arguments::<Arguments>(arguments(example)).expect("example must parse cleanly");
    }

    #[tokio::test]
    async fn rejects_managed_host_path_and_invalid_env_filename() {
        let recorder = Arc::new(Recording::default());
        let err = NessionServerProjectCreate
            .call(
                &context(&recorder),
                arguments(json!({
                    "request_id": "11111111-1111-4111-8111-111111111111",
                    "name": "Bad Managed",
                    "locations": [{
                        "kind": {
                            "type": "managed",
                            "agent_id": "agent-1",
                            "workspace_id": "ws_12345678-1234-4234-8234-123456789abc",
                            "path": "/var/lib/secret-cache"
                        }
                    }]
                })),
            )
            .await
            .expect_err("host path refused");
        assert_eq!(err.kind, ToolErrorKind::InvalidArgument);
        assert_eq!(err.reason.as_deref(), Some("host_path_forbidden"));

        let err = NessionServerProjectCreate
            .call(
                &context(&recorder),
                arguments(json!({
                    "request_id": "11111111-1111-4111-8111-111111111111",
                    "name": "Bad Env",
                    "session_defaults": { "env_profile_ids": ["../secret.env"] }
                })),
            )
            .await
            .expect_err("bad env filename refused");
        assert_eq!(err.kind, ToolErrorKind::InvalidArgument);
        assert_eq!(err.reason.as_deref(), Some("invalid_env_filename"));
        assert!(recorder.calls().is_empty());
    }
}
