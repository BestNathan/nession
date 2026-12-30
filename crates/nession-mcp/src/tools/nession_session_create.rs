//! `nession_session_create` admits explicit Project and standalone requests through
//! the Server. The Server validates Project context and owns durable membership.
//! The Agent owns the new Session and reports its incarnation.

use async_trait::async_trait;
use nession_protocol::contracts::env::v1::EnvFileRef;
use nession_protocol::contracts::project::v1::{is_valid_project_id, ProjectValidationError};
use nession_protocol::contracts::session::v1::{
    validate_session_ref, ClientManagedCreate, ClientSessionCreatePayload, EnvSelectionMode,
    ManagedToolchainRequest, SessionCreateContextError, SessionCreateScope, SessionInitialMetadata,
    SessionMetadata, SessionRef,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::{ToolError, ToolErrorKind};
use crate::tool::{non_empty, parse_arguments, reply_value, schema_for, ToolContext, ToolHandler};

/// The Tool definition.
pub struct NessionSessionCreate;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Arguments {
    /// Explicit Nession Project or a reason for independent work.
    scope: SessionCreateScope,
    /// Stable UUID reused for retries of exactly this request.
    attempt_id: String,
    /// The Agent node that will own the new Session.
    agent_id: String,
    /// The new tmux Session name.
    name: String,
    /// Project existing or managed target. Standalone accepts an existing directory.
    target: Option<Target>,
    /// Create-time ENV intent. Absent means `inherit`.
    #[serde(default)]
    environment: Option<Environment>,
    /// Optional initial work context committed with the create (#4761).
    ///
    /// Input only: `revision`, timestamps and the instance identity are
    /// Agent-owned and rejected as unknown fields. The same normalization and
    /// bounds as the metadata update Tools apply.
    #[serde(default)]
    metadata: Option<SessionInitialMetadata>,
    /// Optional caller-declared parent association (#4729).
    ///
    /// A verified Session and instance pair supplies creation-time
    /// context, never authority. The Server validates it on its canonical
    /// route and the Agent that owns the create commits it.
    #[serde(default)]
    parent: Option<SessionRef>,
    /// Optional unified Project Location (`loc-<uuid>`) to bind (#5787).
    #[serde(default)]
    location_id: Option<String>,
    /// Optional checkout intent (`direct | new_worktree | attach_worktree`) (#5787).
    #[serde(default)]
    checkout: Option<nession_protocol::contracts::session::v1::SessionCheckoutIntent>,
}

/// A Project-context create target, discriminated by `kind`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(untagged)]
enum Target {
    /// An Existing Location the Project declares.
    Existing(ExistingTarget),
    /// A Managed EROFS-backed creation using the Project image.
    Managed(ManagedTarget),
}

/// `target.kind = "existing"`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct ExistingTarget {
    /// Literal `existing`.
    #[serde(rename = "kind")]
    _kind: ExistingKind,
    /// Absolute directory on the Agent. In Project scope this must be a declared location.
    working_dir: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
enum ExistingKind {
    Existing,
}

/// `target.kind = "managed"`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct ManagedTarget {
    /// Literal `managed`.
    #[serde(rename = "kind")]
    _kind: ManagedKind,
    /// `sha256:<64 lowercase hex>` Base Runtime image.
    base_digest: String,
    /// Optional read-only toolchain artifacts.
    #[serde(default)]
    toolchains: Vec<ManagedToolchainRequest>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
enum ManagedKind {
    Managed,
}

/// Explicit create-time ENV intent.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Environment {
    /// `inherit` (Project defaults) or `replace` (the explicit list).
    #[serde(default)]
    mode: EnvironmentMode,
    /// Complete ordered ENV selection for `replace`; `[]` binds none.
    /// Must be absent for `inherit`.
    #[serde(default)]
    env_files: Option<Vec<EnvFileRef>>,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
enum EnvironmentMode {
    #[default]
    Inherit,
    Replace,
}

/// The success reply of `nession_session_create`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ProjectSessionCreatedOutput {
    /// Canonical Session identity (`<agent_id>:<session_name>`).
    pub session_id: String,
    /// The created tmux Session name.
    pub name: String,
    /// The Project association the Server confirmed and persisted.
    pub project_id: Option<String>,
    /// Non-fatal warnings produced while materializing the Session.
    #[serde(default)]
    pub warnings: Vec<String>,
    /// The durable tmux instance identity of the created Session (#4761).
    pub instance_id: String,
    /// The initial work context committed with this create (#4761). Present
    /// when the request supplied `metadata`; never synthesized from the
    /// request. An unconfirmed commit is a failure, not an omitted field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<SessionMetadata>,
    /// The parent association committed with this create (#4729). Present only
    /// when the request supplied `parent`, and only after the owning Agent
    /// confirmed it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<SessionRef>,
}

#[async_trait]
impl ToolHandler for NessionSessionCreate {
    fn name(&self) -> &'static str {
        "nession_session_create"
    }

    fn description(&self) -> &'static str {
        "Resolve the Nession Project first. Create with scope.kind=project and its project_id, \
         or scope.kind=standalone and an explicit reason for independent work. Reuse the \
         attempt_id for retries. Project creates require an existing or managed target. \
         Confirm Project Session List membership and instance before Coding Agent dispatch. \
         See skill://nession/references/project.md and skill://nession/references/session.md."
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
        if !arguments.get("scope").is_some_and(|scope| {
            serde_json::from_value::<SessionCreateScope>(scope.clone()).is_ok()
        }) {
            return Err(ToolError::with_reason(
                ToolErrorKind::InvalidArgument,
                "PROJECT_CONTEXT_REQUIRED",
                "Supply scope.kind=project with a resolved project_id or scope.kind=standalone with a reason",
            ));
        }
        let arguments: Arguments = parse_arguments(arguments)?;
        let project_id = match &arguments.scope {
            SessionCreateScope::Project { project_id } => Some(project_id.clone()),
            SessionCreateScope::Standalone { .. } => None,
        };
        let attempt_id = uuid::Uuid::parse_str(&arguments.attempt_id)
            .map_err(|_| ToolError::invalid_argument("attempt_id must be a UUID"))?;
        if project_id
            .as_deref()
            .is_some_and(|id| !is_valid_project_id(id))
        {
            return Err(ToolError::with_reason(
                ToolErrorKind::InvalidArgument,
                "PROJECT_CONTEXT_REQUIRED",
                ProjectValidationError::InvalidProjectId.message(),
            ));
        }
        non_empty(&arguments.agent_id, "agent_id")?;
        non_empty(&arguments.name, "name")?;
        // The published schema fixes the shape; the shared contract validator
        // owns the bounds and normalization (#4761). Running it here refuses an
        // invalid request before the Server/Agent is asked to create anything,
        // exactly as the direct-Agent create does (#4081).
        // #4729: the same shape and self-reference validation as the direct
        // create. The Server route verifies a known-accessible parent
        // incarnation; this Tool never resolves a name itself.
        let parent = match arguments.parent.as_ref() {
            Some(parent) => {
                validate_session_ref(parent)
                    .map_err(|error| ToolError::invalid_argument(error.to_string()))?;
                let own = format!("{}:{}", arguments.agent_id, arguments.name);
                if parent.session_id == own || parent.session_id == arguments.name {
                    return Err(ToolError::invalid_argument(
                        "a Session cannot declare itself as its parent",
                    ));
                }
                Some(parent.clone())
            }
            None => None,
        };
        let requested_metadata = match arguments.metadata.as_ref() {
            Some(metadata) => {
                let normalized = metadata
                    .normalized()
                    .map_err(|error| ToolError::invalid_argument(error.to_string()))?;
                Some(SessionInitialMetadata {
                    title: normalized.title,
                    description: normalized.description,
                    tags: normalized.tags,
                })
            }
            None => None,
        };

        let agent_id = arguments.agent_id;
        let name = arguments.name;

        let (working_dir, managed) = match arguments.target {
            Some(Target::Existing(target)) => {
                non_empty(&target.working_dir, "target.working_dir")?;
                (Some(target.working_dir), None)
            }
            Some(Target::Managed(target)) if project_id.is_some() => {
                non_empty(&target.base_digest, "target.base_digest")?;
                for (index, toolchain) in target.toolchains.iter().enumerate() {
                    non_empty(
                        &toolchain.digest,
                        &format!("target.toolchains[{index}].digest"),
                    )?;
                }
                (
                    None,
                    Some(ClientManagedCreate {
                        base_digest: target.base_digest,
                        toolchains: target.toolchains,
                    }),
                )
            }
            None if project_id.is_none() => (None, None),
            None => {
                return Err(ToolError::invalid_argument(
                    "Project scope requires a target",
                ))
            }
            Some(Target::Managed(_)) => {
                return Err(ToolError::invalid_argument(
                    "A managed target requires Project scope",
                ))
            }
        };

        let (env_selection_mode, env_files) = match arguments.environment {
            None if project_id.is_none() => (EnvSelectionMode::Replace, Vec::new()),
            None => (EnvSelectionMode::Inherit, Vec::new()),
            Some(environment) => match environment.mode {
                EnvironmentMode::Inherit => {
                    if environment.env_files.is_some() {
                        return Err(ToolError::invalid_argument(
                            "environment.mode 'inherit' does not accept env_files; use 'replace' with an explicit selection (including [] to bind no environment)",
                        ));
                    }
                    (EnvSelectionMode::Inherit, Vec::new())
                }
                EnvironmentMode::Replace => {
                    let Some(env_files) = environment.env_files else {
                        return Err(ToolError::invalid_argument(
                            "environment.mode 'replace' requires env_files, including [] to bind no environment",
                        ));
                    };
                    (EnvSelectionMode::Replace, env_files)
                }
            },
        };

        let payload = ClientSessionCreatePayload {
            agent_id: agent_id.clone(),
            name: name.clone(),
            working_dir,
            env_files,
            env_selection_mode: Some(env_selection_mode),
            sandbox: None,
            project_id: project_id.clone(),
            scope: Some(arguments.scope),
            attempt_id: Some(attempt_id.to_string()),
            managed,
            initial_metadata: requested_metadata.clone(),
            parent: parent.clone(),
            location_id: arguments.location_id,
            checkout: arguments.checkout,
        };
        tracing::info!(tool = self.name(), %attempt_id, "Submitting scoped Session create to the Server");
        let reply = context.cluster.create_project_session(payload).await?;
        if !reply.success {
            let message = reply
                .error
                .unwrap_or_else(|| "the Server refused the Project Session create".to_string());
            let mut error = match reply.context_error {
                Some(SessionCreateContextError::ProjectContextRequired) => ToolError::with_reason(
                    ToolErrorKind::InvalidArgument,
                    "PROJECT_CONTEXT_REQUIRED",
                    message,
                ),
                Some(SessionCreateContextError::ProjectContextConflict) => ToolError::with_reason(
                    ToolErrorKind::Conflict,
                    "PROJECT_CONTEXT_CONFLICT",
                    message,
                ),
                None => create_refusal(message),
            };
            error.candidate_project_ids = reply.candidate_project_ids;
            return Err(error);
        }
        let expected = format!("{agent_id}:{name}");
        let session_id = reply.session_id.filter(|id| id == &expected).ok_or_else(|| {
            ToolError::backend(format!("The Server did not confirm the requested Session '{expected}'. Read back its identity before dispatching work."))
        })?;
        // A successful Agent create without the committed Project association
        // is a partial outcome, not a successful Project-context create. The
        // Session may exist; the caller must read back instead of creating a
        // duplicate.
        if reply.project_id != project_id {
            return Err(ToolError::backend(format!(
                "Session '{session_id}' was created, but expected Project association could not be confirmed. Read the Project's Sessions before retrying; do not create the Session again."
            )));
        }
        // A requested initial context is part of the create's success
        // boundary, not a best-effort detail. A peer that cannot report the
        // committed record — a legacy Agent, a malformed reply or a different
        // incarnation — is an explicit partial outcome, never an omitted field
        // or a value synthesized from the request (#4761).
        let metadata = match requested_metadata.as_ref() {
            Some(requested) => {
                let Some(committed) = reply.metadata else {
                    return Err(metadata_unconfirmed(&session_id));
                };
                if committed.revision == 0
                    || committed.title != requested.title
                    || committed.description != requested.description
                    || committed.tags != requested.tags
                {
                    return Err(metadata_unconfirmed(&session_id));
                }
                Some(committed)
            }
            // A create that supplied no initial context reports none: the
            // output field states the requested-and-committed record, never an
            // unrelated peer value (#4081 semantics).
            None => None,
        };
        // A requested parent is part of the create's success boundary, like
        // the requested metadata above: an unconfirmed association is an
        // explicit partial outcome, not a success with the field dropped.
        if let Some(requested) = parent.as_ref() {
            if reply.parent.as_ref() != Some(requested) {
                return Err(ToolError::backend(format!(
                    "Session '{session_id}' was created, but the requested parent association could not be confirmed. Read the Project's Sessions before retrying; do not create the Session again."
                )));
            }
        }
        let instance_id = reply.instance_id.filter(|id| !id.is_empty()).ok_or_else(|| ToolError::backend(format!(
            "Session '{session_id}' lacks a confirmed instance. Read the Session before dispatching work."
        )))?;
        reply_value(&ProjectSessionCreatedOutput {
            session_id,
            name,
            project_id,
            warnings: reply.warnings,
            instance_id,
            metadata,
            parent: reply.parent,
        })
    }
}

/// A create whose Session exists but whose requested metadata is not the
/// committed record. Readback is the only safe next step: a blind retry would
/// either duplicate work or mutate the wrong incarnation.
fn metadata_unconfirmed(session_id: &str) -> ToolError {
    ToolError::backend(format!(
        "Session '{session_id}' was created, but the requested initial metadata could not be confirmed as its committed work context. Read the Session's metadata and the Project's Sessions before retrying; do not create the Session again."
    ))
}

/// A refusal that may hide a completed Agent create is never presented as a
/// plain failure: the caller is told to read back before retrying.
fn create_refusal(message: String) -> ToolError {
    if message.contains("disconnected") || message.starts_with("Timeout") {
        ToolError::backend(format!(
            "{message}. The create outcome is unknown; read the Project's Sessions before retrying — do not create the Session again blindly."
        ))
    } else {
        ToolError::backend(message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::test_support::{arguments, context, Recorded, Recording};
    use serde_json::json;
    use std::sync::Arc;

    const PROJECT_ID: &str = "project-123e4567-e89b-42d3-a456-426614174000";

    fn existing_arguments() -> Value {
        json!({
            "scope": {"kind":"project","project_id": PROJECT_ID},
            "attempt_id": "11111111-1111-4111-8111-111111111111",
            "agent_id": "agent-1",
            "name": "dev",
            "target": { "kind": "existing", "working_dir": "/srv/project" }
        })
    }

    fn existing_arguments_with_metadata() -> Value {
        let mut arguments = existing_arguments();
        arguments["metadata"] = json!({ "title": "Fix #4760" });
        arguments
    }

    fn created_payload(recorder: &Recording) -> Value {
        recorder
            .calls()
            .into_iter()
            .find_map(|call| match call {
                Recorded::CreateProjectSession(payload) => Some(payload),
                _ => None,
            })
            .expect("the create reached the backend")
    }

    fn metadata_reply(metadata: Value) -> Value {
        json!({
            "success": true,
            "session_id": "agent-1:dev",
            "project_id": PROJECT_ID,
            "warnings": [],
            "instance_id": "instance-4761",
            "metadata": metadata
        })
    }

    fn committed_metadata(title: &str) -> Value {
        json!({
            "revision": 1,
            "title": title,
            "description": "Repair probe routing",
            "tags": ["bug", "probe"],
            "created_at": 1,
            "updated_at": 1
        })
    }

    #[tokio::test]
    async fn an_empty_name_is_refused() {
        let recorder = Arc::new(Recording::default());
        let mut request = existing_arguments();
        request["name"] = json!(" ");
        assert!(NessionSessionCreate
            .call(&context(&recorder), arguments(request))
            .await
            .is_err());
        assert!(recorder.calls().is_empty());
    }

    #[tokio::test]
    async fn an_invalid_working_directory_type_is_refused() {
        let recorder = Arc::new(Recording::default());
        let mut request = existing_arguments();
        request["target"]["working_dir"] = json!(17);
        assert!(NessionSessionCreate
            .call(&context(&recorder), arguments(request))
            .await
            .is_err());
        assert!(recorder.calls().is_empty());
    }

    #[tokio::test]
    async fn standalone_creation_confirms_a_declared_parent() {
        let recorder = Arc::new(Recording::default());
        let mut request = existing_arguments();
        request["scope"] = json!({"kind":"standalone","reason":"independent fixture"});
        request["parent"] = parent_reference();
        let mut reply = parent_create_reply(parent_reference());
        reply["project_id"] = Value::Null;
        recorder.set_create_project_session_reply(reply.clone());
        let created = NessionSessionCreate
            .call(&context(&recorder), arguments(request.clone()))
            .await
            .expect("standalone child");
        assert_eq!(created["parent"], parent_reference());
        assert_eq!(created_payload(&recorder)["parent"], parent_reference());

        reply.as_object_mut().unwrap().remove("parent");
        recorder.set_create_project_session_reply(reply);
        let error = NessionSessionCreate
            .call(&context(&recorder), arguments(request))
            .await
            .expect_err("missing parent");
        assert!(error
            .message
            .contains("parent association could not be confirmed"));
    }

    #[tokio::test]
    async fn standalone_creation_defaults_to_an_empty_env_selection() {
        let recorder = Arc::new(Recording::default());
        let mut request = existing_arguments();
        request["scope"] = json!({"kind":"standalone","reason":"independent fixture"});
        let reply = NessionSessionCreate
            .call(&context(&recorder), arguments(request))
            .await
            .expect("standalone");
        let payload = created_payload(&recorder);
        assert!(reply["project_id"].is_null());
        assert_eq!(payload["env_selection_mode"], "replace");
        assert_eq!(payload["env_files"], json!([]));
    }

    #[tokio::test]
    async fn existing_target_inherits_project_defaults_by_default() {
        let recorder = Arc::new(Recording::default());
        let reply = NessionSessionCreate
            .call(&context(&recorder), arguments(existing_arguments()))
            .await
            .expect("reply");
        assert_eq!(reply["session_id"], "agent-1:dev");
        assert_eq!(reply["name"], "dev");
        assert_eq!(reply["project_id"], PROJECT_ID);

        let payload = created_payload(&recorder);
        assert_eq!(payload["project_id"], PROJECT_ID);
        assert_eq!(payload["working_dir"], "/srv/project");
        assert_eq!(payload["env_selection_mode"], "inherit");
        assert_eq!(payload["env_files"], json!([]));
        assert!(payload.get("managed").is_none());
    }

    #[tokio::test]
    async fn replace_uses_the_explicit_env_selection() {
        let recorder = Arc::new(Recording::default());
        let mut input = existing_arguments();
        input["environment"] = json!({
            "mode": "replace",
            "env_files": [{ "name": "prod.env", "source": "server" }]
        });
        NessionSessionCreate
            .call(&context(&recorder), arguments(input))
            .await
            .expect("reply");
        let payload = created_payload(&recorder);
        assert_eq!(payload["env_selection_mode"], "replace");
        assert_eq!(payload["env_files"][0]["name"], "prod.env");
    }

    #[tokio::test]
    async fn replace_accepts_an_explicit_empty_selection() {
        let recorder = Arc::new(Recording::default());
        let mut input = existing_arguments();
        input["environment"] = json!({ "mode": "replace", "env_files": [] });
        NessionSessionCreate
            .call(&context(&recorder), arguments(input))
            .await
            .expect("reply");
        let payload = created_payload(&recorder);
        assert_eq!(payload["env_selection_mode"], "replace");
        assert_eq!(payload["env_files"], json!([]));
    }

    #[tokio::test]
    async fn replace_without_an_explicit_selection_is_refused() {
        let recorder = Arc::new(Recording::default());
        let mut input = existing_arguments();
        input["environment"] = json!({ "mode": "replace" });
        let error = NessionSessionCreate
            .call(&context(&recorder), arguments(input))
            .await
            .expect_err("missing env_files");
        assert_eq!(error.kind, crate::error::ToolErrorKind::InvalidArgument);
        assert!(error.message.contains("requires env_files"));
        assert!(recorder.calls().is_empty());
    }

    #[tokio::test]
    async fn inherit_with_an_explicit_selection_is_refused() {
        let recorder = Arc::new(Recording::default());
        let mut input = existing_arguments();
        input["environment"] = json!({
            "mode": "inherit",
            "env_files": [{ "name": "prod.env", "source": "server" }]
        });
        let error = NessionSessionCreate
            .call(&context(&recorder), arguments(input))
            .await
            .expect_err("inherit with env_files");
        assert_eq!(error.kind, crate::error::ToolErrorKind::InvalidArgument);
        assert!(recorder.calls().is_empty());
    }

    #[tokio::test]
    async fn initial_metadata_is_normalized_forwarded_and_reported() {
        let recorder = Arc::new(Recording::default());
        recorder.set_create_project_session_reply(metadata_reply(committed_metadata("Fix #4760")));
        let mut input = existing_arguments();
        input["metadata"] = json!({
            "title": "  Fix #4760  ",
            "description": "  Repair probe routing  ",
            "tags": ["bug", " probe ", "BUG"]
        });
        let error = NessionSessionCreate
            .call(&context(&recorder), arguments(input.clone()))
            .await
            .expect_err("case-insensitive duplicate tag");
        assert_eq!(error.kind, crate::error::ToolErrorKind::InvalidArgument);

        // A valid request forwards the canonical normalized values, not the
        // caller's whitespace.
        input["metadata"] = json!({
            "title": "  Fix #4760  ",
            "description": "  Repair probe routing  ",
            "tags": ["bug", " probe "]
        });
        let reply = NessionSessionCreate
            .call(&context(&recorder), arguments(input))
            .await
            .expect("reply");
        let payload = created_payload(&recorder);
        assert_eq!(payload["initial_metadata"]["title"], "Fix #4760");
        assert_eq!(
            payload["initial_metadata"]["description"],
            "Repair probe routing"
        );
        assert_eq!(payload["initial_metadata"]["tags"], json!(["bug", "probe"]));

        assert_eq!(reply["session_id"], "agent-1:dev");
        assert_eq!(reply["project_id"], PROJECT_ID);
        assert_eq!(reply["instance_id"], "instance-4761");
        assert_eq!(reply["metadata"]["revision"], 1);
        assert_eq!(reply["metadata"]["title"], "Fix #4760");
        assert_eq!(reply["metadata"]["tags"], json!(["bug", "probe"]));
    }

    #[tokio::test]
    async fn omitted_metadata_preserves_the_existing_create() {
        let recorder = Arc::new(Recording::default());
        let reply = NessionSessionCreate
            .call(&context(&recorder), arguments(existing_arguments()))
            .await
            .expect("reply");
        let payload = created_payload(&recorder);
        assert!(
            payload.get("initial_metadata").is_none(),
            "an omitted metadata object is absent on the wire: {payload}"
        );
        assert!(
            reply.get("metadata").is_none(),
            "no metadata is fabricated for a request that supplied none: {reply}"
        );
        assert_eq!(reply["instance_id"], "instance-a");

        // Explicit JSON null has the same meaning as omission, matching the
        // direct-Agent create (#4081).
        let recorder = Arc::new(Recording::default());
        let mut input = existing_arguments();
        input["metadata"] = Value::Null;
        let reply = NessionSessionCreate
            .call(&context(&recorder), arguments(input))
            .await
            .expect("null metadata reply");
        let payload = created_payload(&recorder);
        assert!(
            payload.get("initial_metadata").is_none(),
            "an explicit null is absent on the wire: {payload}"
        );
        assert!(reply.get("metadata").is_none(), "{reply}");
    }

    #[tokio::test]
    async fn invalid_initial_metadata_is_refused_before_the_backend() {
        let recorder = Arc::new(Recording::default());
        for metadata in [
            json!({ "title": "x".repeat(121) }),
            json!({ "description": "x".repeat(2001) }),
            json!({ "tags": ["same", "SAME"] }),
            json!({ "tags": ["  "] }),
            json!({ "tags": (0..13).map(|i| format!("tag-{i}")).collect::<Vec<_>>() }),
            json!({ "tags": ["123456789012345678901234567890123"] }),
        ] {
            let mut input = existing_arguments();
            input["metadata"] = metadata;
            let error = NessionSessionCreate
                .call(&context(&recorder), arguments(input))
                .await
                .expect_err("invalid metadata");
            assert_eq!(error.kind, crate::error::ToolErrorKind::InvalidArgument);
        }
        assert!(recorder.calls().is_empty(), "no Session backend call");
    }

    #[tokio::test]
    async fn owner_written_or_unknown_metadata_fields_are_refused() {
        let recorder = Arc::new(Recording::default());
        for metadata in [
            json!({ "revision": 3 }),
            json!({ "instance_id": "instance-a" }),
            json!({ "created_at": 1 }),
            json!({ "updated_at": 1 }),
            json!({ "title": 7 }),
            json!({ "tags": "bug" }),
        ] {
            let mut input = existing_arguments();
            input["metadata"] = metadata;
            let error = NessionSessionCreate
                .call(&context(&recorder), arguments(input))
                .await
                .expect_err("owner-written/unknown metadata field");
            assert_eq!(error.kind, crate::error::ToolErrorKind::InvalidArgument);
        }
        assert!(recorder.calls().is_empty(), "no Session backend call");
    }

    #[tokio::test]
    async fn a_requested_metadata_that_the_peer_does_not_confirm_is_a_partial_outcome() {
        let recorder = Arc::new(Recording::default());
        // The peer answers success but omits the committed record: a legacy
        // Agent or a dropped forwarding field must not look like success.
        recorder.set_create_project_session_reply(json!({
            "success": true,
            "session_id": "agent-1:dev",
            "project_id": PROJECT_ID,
            "warnings": [],
            "instance_id": "instance-4761"
        }));
        let mut input = existing_arguments();
        input["metadata"] = json!({ "title": "Fix #4760" });
        let error = NessionSessionCreate
            .call(&context(&recorder), arguments(input))
            .await
            .expect_err("unconfirmed metadata");
        assert_eq!(error.kind, crate::error::ToolErrorKind::Backend);
        assert!(error.message.contains("could not be confirmed"));
        assert!(error.message.contains("do not create the Session again"));
    }

    #[tokio::test]
    async fn a_different_committed_metadata_is_not_reported_as_the_requested_context() {
        let recorder = Arc::new(Recording::default());
        recorder.set_create_project_session_reply(metadata_reply(committed_metadata("Other work")));
        let mut input = existing_arguments();
        input["metadata"] = json!({
            "title": "Fix #4760",
            "description": "Repair probe routing",
            "tags": ["bug", "probe"]
        });
        let error = NessionSessionCreate
            .call(&context(&recorder), arguments(input))
            .await
            .expect_err("foreign committed metadata");
        assert_eq!(error.kind, crate::error::ToolErrorKind::Backend);
        assert!(error.message.contains("could not be confirmed"));

        // A revision-0 record is not a committed create-time context either.
        recorder.set_create_project_session_reply(metadata_reply(json!({
            "revision": 0,
            "title": "Fix #4760",
            "description": "Repair probe routing",
            "tags": ["bug", "probe"]
        })));
        let mut input = existing_arguments();
        input["metadata"] = json!({
            "title": "Fix #4760",
            "description": "Repair probe routing",
            "tags": ["bug", "probe"]
        });
        let error = NessionSessionCreate
            .call(&context(&recorder), arguments(input))
            .await
            .expect_err("revision-0 metadata");
        assert_eq!(error.kind, crate::error::ToolErrorKind::Backend);
    }

    #[tokio::test]
    async fn managed_target_reuses_the_canonical_managed_contract() {
        let recorder = Arc::new(Recording::default());
        let digest = format!("sha256:{}", "a".repeat(64));
        let input = json!({
            "scope": {"kind":"project","project_id": PROJECT_ID},
            "attempt_id": "11111111-1111-4111-8111-111111111111",
            "agent_id": "agent-1",
            "name": "dev",
            "target": {
                "kind": "managed",
                "base_digest": digest,
                "toolchains": [{ "digest": digest, "target": "/opt/node" }]
            }
        });
        NessionSessionCreate
            .call(&context(&recorder), arguments(input))
            .await
            .expect("reply");
        let payload = created_payload(&recorder);
        assert!(payload.get("working_dir").is_none());
        assert_eq!(payload["managed"]["base_digest"], digest);
        assert_eq!(payload["managed"]["toolchains"][0]["target"], "/opt/node");
    }

    #[tokio::test]
    async fn a_receipt_for_a_different_session_or_missing_instance_is_refused() {
        let recorder = Arc::new(Recording::default());
        for (session_id, instance_id) in
            [("agent-1:other", Some("instance-a")), ("agent-1:dev", None)]
        {
            recorder.set_create_project_session_reply(json!({
                "success":true, "project_id":PROJECT_ID, "session_id":session_id, "instance_id":instance_id
            }));
            let refusal = NessionSessionCreate
                .call(&context(&recorder), arguments(existing_arguments()))
                .await
                .expect_err("incomplete or mismatched receipt");
            assert_eq!(refusal.kind, ToolErrorKind::Backend);
        }
    }

    #[tokio::test]
    async fn an_unconfirmed_project_association_is_not_reported_as_success() {
        let recorder = Arc::new(Recording::default());
        recorder.set_create_project_session_reply(json!({
            "success": true,
            "session_id": "agent-1:dev",
            "project_id": null,
            "warnings": []
        }));
        let error = NessionSessionCreate
            .call(
                &context(&recorder),
                arguments(existing_arguments_with_metadata()),
            )
            .await
            .expect_err("unconfirmed association");
        assert_eq!(error.kind, crate::error::ToolErrorKind::Backend);
        assert!(error.message.contains("could not be confirmed"));
        assert!(error.message.contains("do not create the Session again"));
    }

    #[tokio::test]
    async fn an_ambiguous_create_with_metadata_requires_readback_before_retry() {
        let recorder = Arc::new(Recording::default());
        recorder.set_create_project_session_reply(json!({
            "success": false,
            "error": "Timeout waiting for agent response",
            "warnings": []
        }));
        let mut input = existing_arguments();
        input["metadata"] = json!({ "title": "Fix #4760" });
        let error = NessionSessionCreate
            .call(&context(&recorder), arguments(input))
            .await
            .expect_err("ambiguous create");
        assert_eq!(error.kind, crate::error::ToolErrorKind::Backend);
        assert!(error
            .message
            .contains("read the Project's Sessions before retrying"));
        assert!(error
            .message
            .contains("do not create the Session again blindly"));

        // The same readback boundary covers a disconnect.
        recorder.set_create_project_session_reply(json!({
            "success": false,
            "error": "Agent disconnected",
            "warnings": []
        }));
        let mut input = existing_arguments();
        input["metadata"] = json!({ "title": "Fix #4760" });
        let error = NessionSessionCreate
            .call(&context(&recorder), arguments(input))
            .await
            .expect_err("disconnected create");
        assert_eq!(error.kind, crate::error::ToolErrorKind::Backend);
        assert!(error
            .message
            .contains("read the Project's Sessions before retrying"));
        assert!(error
            .message
            .contains("do not create the Session again blindly"));
    }

    #[tokio::test]
    async fn a_malformed_project_identity_never_reaches_the_backend() {
        let recorder = Arc::new(Recording::default());
        let mut input = existing_arguments();
        input["scope"]["project_id"] = json!("not-a-project");
        let error = NessionSessionCreate
            .call(&context(&recorder), arguments(input))
            .await
            .expect_err("malformed project id");
        assert_eq!(error.kind, crate::error::ToolErrorKind::InvalidArgument);
        assert!(recorder.calls().is_empty());
    }

    #[test]
    fn its_schema_is_closed_and_requires_the_create_identity() {
        let schema = NessionSessionCreate.input_schema();
        assert_eq!(schema["additionalProperties"], false);
        assert_eq!(
            schema["required"],
            json!(["scope", "attempt_id", "agent_id", "name"])
        );
        assert!(schema["properties"]["target"].is_object());
        assert!(
            schema["properties"]["metadata"].is_object(),
            "the optional metadata object is published: {schema:?}"
        );
        let definition = &schema["$defs"]["SessionInitialMetadata"];
        assert_eq!(
            definition["additionalProperties"], false,
            "the initial metadata object is closed: {definition}"
        );
        for field in ["title", "description", "tags"] {
            assert!(
                definition["properties"][field].is_object(),
                "metadata.{field} must be published: {definition}"
            );
        }
    }

    #[test]
    fn the_success_schema_publishes_the_committed_identity_and_context() {
        let schema = NessionSessionCreate.output_schema();
        for field in [
            "session_id",
            "name",
            "project_id",
            "instance_id",
            "metadata",
        ] {
            assert!(
                schema["properties"][field].is_object(),
                "the success reply publishes {field}: {schema:?}"
            );
        }
    }

    #[test]
    fn the_target_schema_is_a_typed_discriminated_input() {
        let schema = NessionSessionCreate.input_schema();
        let rendered = serde_json::to_string(&schema).expect("schema json");
        assert!(rendered.contains("\"existing\""), "{rendered}");
        assert!(rendered.contains("\"managed\""), "{rendered}");
        assert!(rendered.contains("\"kind\""), "{rendered}");
        assert!(
            !rendered.contains("_kind"),
            "the serde rename must reach the emitted schema: {rendered}"
        );
    }

    #[tokio::test]
    async fn metadata_coexists_with_explicit_env_and_a_managed_target() {
        let recorder = Arc::new(Recording::default());
        let digest = format!("sha256:{}", "b".repeat(64));
        recorder
            .set_create_project_session_reply(metadata_reply(committed_metadata("Managed work")));
        let input = json!({
            "scope": {"kind":"project","project_id": PROJECT_ID},
            "attempt_id": "11111111-1111-4111-8111-111111111111",
            "agent_id": "agent-1",
            "name": "dev",
            "target": {
                "kind": "managed",
                "base_digest": digest.clone(),
                "toolchains": [{ "digest": digest.clone(), "target": "/opt/rust" }]
            },
            "environment": {
                "mode": "replace",
                "env_files": [{ "name": "prod.env", "source": "server" }]
            },
            "metadata": {
                "title": "Managed work",
                "description": "Repair probe routing",
                "tags": ["bug", "probe"]
            }
        });
        NessionSessionCreate
            .call(&context(&recorder), arguments(input))
            .await
            .expect("reply");
        let payload = created_payload(&recorder);
        // The three orthogonal create dimensions survive together: ENV intent,
        // the Project Managed contract, and the initial work context.
        assert_eq!(payload["project_id"], PROJECT_ID);
        assert_eq!(payload["env_selection_mode"], "replace");
        assert_eq!(payload["env_files"][0]["name"], "prod.env");
        assert_eq!(payload["managed"]["base_digest"], digest);
        assert_eq!(payload["managed"]["toolchains"][0]["target"], "/opt/rust");
        assert_eq!(payload["initial_metadata"]["title"], "Managed work");
        assert_eq!(payload["initial_metadata"]["tags"], json!(["bug", "probe"]));
    }

    #[tokio::test]
    async fn project_resolution_returns_a_typed_correction_before_calling_the_backend() {
        let recorder = Arc::new(Recording::default());
        let mut missing = existing_arguments();
        missing.as_object_mut().unwrap().remove("scope");
        let mut invalid = existing_arguments();
        invalid["scope"]["project_id"] = json!("external-project");
        for request in [missing, invalid] {
            let error = NessionSessionCreate
                .call(&context(&recorder), arguments(request))
                .await
                .expect_err("the Project ID has not been resolved");
            assert_eq!(error.kind, ToolErrorKind::InvalidArgument);
            assert_eq!(error.reason.as_deref(), Some("PROJECT_CONTEXT_REQUIRED"));
        }
        assert!(recorder.calls().is_empty());
    }

    #[tokio::test]
    async fn an_unexpected_argument_is_refused() {
        let recorder = Arc::new(Recording::default());
        let mut input = existing_arguments();
        input["scope"]["project_id"] = json!(PROJECT_ID);
        input["sandbox"] = json!(true);
        let error = NessionSessionCreate
            .call(&context(&recorder), arguments(input))
            .await
            .expect_err("unexpected argument");
        assert_eq!(error.kind, crate::error::ToolErrorKind::InvalidArgument);
        assert!(recorder.calls().is_empty());
    }

    fn parent_reference() -> Value {
        json!({
            "session_id": "b:parent",
            "instance_id": "11111111-1111-4111-8111-111111111111"
        })
    }

    fn parent_create_reply(parent: Value) -> Value {
        json!({
            "success": true,
            "session_id": "agent-1:dev",
            "project_id": PROJECT_ID,
            "warnings": [],
            "instance_id": "instance-4729",
            "parent": parent
        })
    }

    #[test]
    fn its_schema_accepts_the_same_optional_typed_parent() {
        let schema = NessionSessionCreate.input_schema();
        let parent = &schema["properties"]["parent"];
        assert!(parent["anyOf"].is_array(), "{parent}");
        let definition = &schema["$defs"]["SessionRef"];
        assert_eq!(definition["additionalProperties"], false);
        assert_eq!(definition["required"], json!(["session_id", "instance_id"]));
    }

    #[tokio::test]
    async fn it_forwards_and_confirms_a_declared_parent() {
        let recorder = Arc::new(Recording::default());
        recorder.set_create_project_session_reply(parent_create_reply(parent_reference()));
        let mut request = existing_arguments();
        request["parent"] = parent_reference();
        let reply = NessionSessionCreate
            .call(&context(&recorder), arguments(request))
            .await
            .expect("reply");
        assert_eq!(reply["parent"], parent_reference());

        let payload = created_payload(&recorder);
        assert_eq!(payload["parent"], parent_reference());
        assert_eq!(payload["project_id"], PROJECT_ID);
    }

    #[tokio::test]
    async fn malformed_and_self_parents_are_refused_before_the_backend() {
        let recorder = Arc::new(Recording::default());
        for parent in [
            json!({ "session_id": "b:parent", "instance_id": "not-a-uuid" }),
            json!({ "session_id": "b:parent" }),
            json!({
                "session_id": "agent-1:dev",
                "instance_id": "11111111-1111-4111-8111-111111111111"
            }),
        ] {
            let mut request = existing_arguments();
            request["parent"] = parent;
            let error = NessionSessionCreate
                .call(&context(&recorder), arguments(request))
                .await
                .expect_err("invalid parent");
            assert_eq!(error.kind, crate::error::ToolErrorKind::InvalidArgument);
        }
        assert!(recorder.calls().is_empty(), "no Server backend call");
    }

    #[tokio::test]
    async fn an_unconfirmed_parent_is_a_partial_outcome() {
        let recorder = Arc::new(Recording::default());
        recorder.set_create_project_session_reply(json!({
            "success": true,
            "session_id": "agent-1:dev",
            "project_id": PROJECT_ID,
            "warnings": [],
            "instance_id": "instance-4729"
        }));
        let mut request = existing_arguments();
        request["parent"] = parent_reference();
        let error = NessionSessionCreate
            .call(&context(&recorder), arguments(request))
            .await
            .expect_err("unconfirmed parent");
        assert_eq!(error.kind, crate::error::ToolErrorKind::Backend);
        assert!(
            error
                .message
                .contains("parent association could not be confirmed"),
            "{}",
            error.message
        );
        assert!(
            error.message.contains("do not create the Session again"),
            "{}",
            error.message
        );
    }
}
