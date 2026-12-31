//! Deprecated compatibility alias for `nession_server_project_session_create`
//! (`#5677`).
//!
//! Retained for the default 2-release compatibility window (`1.6.0` -> `1.8.0`).
//! Translates its explicit `project_id` into `scope: { kind: "project", project_id }`
//! and delegates **directly** to [`crate::tools::nession_session_create::NessionSessionCreate`]
//! so Project validation, declared locations, ENV resolution, sandbox, metadata/parent
//! confirmation, and Server authorization have **zero bypass** and zero parallel
//! execution path.

use async_trait::async_trait;
use nession_protocol::contracts::env::v1::EnvSource;
use nession_protocol::contracts::session::v1::{
    ManagedToolchainRequest, SessionInitialMetadata, SessionRef,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::error::ToolError;
use crate::tool::{parse_arguments, schema_for, ToolContext, ToolHandler};
use crate::tools::nession_session_create::{NessionSessionCreate, ProjectSessionCreatedOutput};

/// The deprecated compatibility alias handler.
pub struct NessionServerProjectSessionCreate;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Arguments {
    /// Stable Project identity (`project-<uuid>`) from `nession_server_project_list` / `nession_server_project_get`.
    project_id: String,
    /// Target Agent node ID (from `nession_server_list_agents`) that will own the new Session.
    agent_id: String,
    /// New tmux Session name (`^[a-z0-9][a-z0-9._-]*$`, 1..=128 chars).
    name: String,
    /// Project-context creation target (`existing` or `managed`).
    target: Target,
    /// Optional stable RFC 4122 UUID reused for retries of this request. Generated automatically when omitted by legacy callers.
    #[serde(default)]
    attempt_id: Option<String>,
    /// Create-time ENV intent. Absent means `{"mode":"inherit"}`.
    #[serde(default)]
    environment: Option<Environment>,
    /// Optional initial work context committed as revision 1 with the create (#4761).
    #[serde(default)]
    metadata: Option<SessionInitialMetadata>,
    /// Optional caller-declared parent association (`session_id` + `instance_id`) (#4729).
    #[serde(default)]
    parent: Option<SessionRef>,
}

/// A Project-context create target, discriminated by `kind`.
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Target {
    /// An Existing Location declared on the Project.
    Existing {
        /// Directory declared as this Project's `{agent_id, path}` location.
        working_dir: String,
    },
    /// A Managed EROFS-backed creation using an authorized Base Runtime image.
    Managed {
        /// Base Runtime image digest (`sha256:<64 lowercase hex>`) from `nession_server_image_list`.
        base_digest: String,
        /// Optional read-only toolchain artifacts.
        #[serde(default)]
        toolchains: Vec<ManagedToolchainRequest>,
    },
}

/// Strict closed input representation of one ENV profile reference.
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct EnvFileRefInput {
    /// ENV filename including `.env` suffix (from `nession_server_env_list`).
    name: String,
    /// Storage source: `server` or `agent` (requires `agent_id`).
    source: EnvSource,
    /// Owning Agent ID (required when `source="agent"`; omitted when `source="server"`).
    #[serde(default)]
    agent_id: Option<String>,
}

/// Explicit create-time ENV intent.
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Environment {
    /// `inherit` (Project defaults; forbids `env_files`) or `replace` (explicit `env_files` list).
    #[serde(default)]
    mode: EnvironmentMode,
    /// Complete ordered ENV selection for `replace`; `[]` binds none. Must be absent for `inherit`.
    #[serde(default)]
    env_files: Option<Vec<EnvFileRefInput>>,
}

/// Create-time ENV selection strategy.
#[derive(Debug, Default, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
enum EnvironmentMode {
    /// Inherit the Project's ordered default ENV references at create time.
    #[default]
    Inherit,
    /// Replace with the explicit `env_files` array (`[]` binds none).
    Replace,
}

#[async_trait]
impl ToolHandler for NessionServerProjectSessionCreate {
    fn name(&self) -> &'static str {
        "nession_server_project_session_create"
    }

    fn description(&self) -> &'static str {
        "Create a Session through a Project on one explicitly named Agent. Delegates to \
         `nession_session_create` with `scope.kind=project` and enforces all canonical Project, \
         location, ENV, sandbox, and authorization checks."
    }

    fn input_schema(&self) -> Map<String, Value> {
        schema_for::<Arguments>()
    }

    fn output_schema(&self) -> Map<String, Value> {
        schema_for::<ProjectSessionCreatedOutput>()
    }

    async fn call(
        &self,
        context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        let parsed: Arguments = parse_arguments(arguments)?;
        let mut canonical = Map::new();
        canonical.insert(
            "scope".to_string(),
            json!({ "kind": "project", "project_id": parsed.project_id }),
        );
        canonical.insert(
            "attempt_id".to_string(),
            Value::String(
                parsed
                    .attempt_id
                    .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
            ),
        );
        canonical.insert("agent_id".to_string(), Value::String(parsed.agent_id));
        canonical.insert("name".to_string(), Value::String(parsed.name));
        let target_value = serde_json::to_value(parsed.target)
            .map_err(|error| ToolError::invalid_argument(error.to_string()))?;
        canonical.insert("target".to_string(), target_value);
        if let Some(environment) = parsed.environment {
            let env_value = serde_json::to_value(environment)
                .map_err(|error| ToolError::invalid_argument(error.to_string()))?;
            canonical.insert("environment".to_string(), env_value);
        }
        if let Some(metadata) = parsed.metadata {
            let metadata_value = serde_json::to_value(metadata)
                .map_err(|error| ToolError::invalid_argument(error.to_string()))?;
            canonical.insert("metadata".to_string(), metadata_value);
        }
        if let Some(parent) = parsed.parent {
            let parent_value = serde_json::to_value(parent)
                .map_err(|error| ToolError::invalid_argument(error.to_string()))?;
            canonical.insert("parent".to_string(), parent_value);
        }
        NessionSessionCreate.call(context, canonical).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ToolErrorKind;
    use crate::tools::test_support::{arguments, context, Recorded, Recording};
    use std::sync::Arc;

    const PROJECT_ID: &str = "project-123e4567-e89b-42d3-a456-426614174000";

    #[tokio::test]
    async fn deprecated_alias_routes_through_canonical_session_create_with_project_scope() {
        let recorder = Arc::new(Recording::default());
        let reply = NessionServerProjectSessionCreate
            .call(
                &context(&recorder),
                arguments(json!({
                    "project_id": PROJECT_ID,
                    "agent_id": "agent-1",
                    "name": "legacy-work",
                    "target": { "kind": "existing", "working_dir": "/srv/project" }
                })),
            )
            .await
            .expect("alias create succeeds");
        assert_eq!(reply["session_id"], "agent-1:legacy-work");
        assert_eq!(reply["project_id"], PROJECT_ID);
        assert!(reply.get("hints").is_none());

        let payload = recorder
            .calls()
            .into_iter()
            .find_map(|call| match call {
                Recorded::CreateProjectSession(payload) => Some(payload),
                _ => None,
            })
            .expect("delegated to create_project_session");
        assert_eq!(
            payload["scope"],
            json!({ "kind": "project", "project_id": PROJECT_ID })
        );
        assert!(payload["attempt_id"]
            .as_str()
            .is_some_and(|id| !id.is_empty()));
        assert_eq!(payload["project_id"], PROJECT_ID);
        assert_eq!(payload["working_dir"], "/srv/project");
    }

    #[tokio::test]
    async fn deprecated_alias_enforces_project_validation_without_bypass() {
        let recorder = Arc::new(Recording::default());
        let error = NessionServerProjectSessionCreate
            .call(
                &context(&recorder),
                arguments(json!({
                    "project_id": "not-a-valid-project-id",
                    "agent_id": "agent-1",
                    "name": "legacy-work",
                    "target": { "kind": "existing", "working_dir": "/srv/project" }
                })),
            )
            .await
            .expect_err("invalid project_id must be refused");
        assert_eq!(error.kind, ToolErrorKind::InvalidArgument);
        assert_eq!(error.reason.as_deref(), Some("PROJECT_CONTEXT_REQUIRED"));
        assert!(recorder.calls().is_empty());

        let missing_project = NessionServerProjectSessionCreate
            .call(
                &context(&recorder),
                arguments(json!({
                    "agent_id": "agent-1",
                    "name": "legacy-work",
                    "target": { "kind": "existing", "working_dir": "/srv/project" }
                })),
            )
            .await
            .expect_err("missing project_id must be refused");
        assert_eq!(missing_project.kind, ToolErrorKind::InvalidArgument);
        assert!(recorder.calls().is_empty());
    }

    #[test]
    fn deprecated_alias_definition_carries_prefix_and_meta() {
        let def = NessionServerProjectSessionCreate.definition();
        assert!(
            def.description
                .as_deref()
                .is_some_and(|d| d.starts_with("[DEPRECATED since 1.6.0; use `nession_session_create`; scheduled removal in 1.11.0]")),
            "description must carry standard deprecation prefix: {:?}",
            def.description
        );
        let meta = def
            .meta
            .as_ref()
            .and_then(|m| m.0.get("nession/deprecation"))
            .expect("tool._meta must carry nession/deprecation");
        assert_eq!(meta["deprecated"], true);
        assert_eq!(meta["replacement"], "nession_session_create");
        assert_eq!(meta["since"], "1.6.0");
        assert_eq!(meta["removal_version"], "1.11.0");
        let output = def.output_schema.expect("outputSchema");
        assert!(output["properties"].get("hints").is_none());
    }
}
