//! `nession_server_work_binding_create` — bind a WorkRef to a Smart Session incarnation (`#5879`).

use async_trait::async_trait;
use nession_protocol::contracts::work::v1::{
    validate_work_binding_input, WorkBindingCreatePayload, WorkDispatchMeta, WorkRefKind,
    WorkRelationState, WorkSessionBinding,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::error::ToolError;
use crate::tool::{parse_arguments, reply_value, ToolContext, ToolHandler};
use crate::tools::work_schema::{
    connector_safe_work_schema, map_work_server_error, set_schema_examples,
};

/// The Tool definition.
pub struct NessionServerWorkBindingCreate;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Arguments {
    /// Work source kind (`native` or `github_issue`).
    work_ref_kind: WorkRefKind,
    /// Canonical Work key (`work-<uuid>` for `native`, or `<host>/<owner>/<repo>#<number>` for `github_issue`; never a raw URL).
    work_ref_key: String,
    /// Owning Agent node identifier (from `nession_server_list_agents`).
    agent_id: String,
    /// Target Smart Session identifier (`<agent_id>:<session_name>`).
    session_id: String,
    /// Durable tmux incarnation `instance_id` of the Smart Session (from `nession_agent_list_sessions`).
    instance_id: String,
    /// Optional assignment state (`queued`, `active`, or `done`; defaults to `active`).
    #[serde(default)]
    relation_state: Option<WorkRelationState>,
    /// Optional explicit display sort order.
    #[serde(default)]
    sort_order: Option<i32>,
    /// Optional Coding Agent dispatch receipt metadata.
    #[serde(default)]
    dispatch_meta: Option<WorkDispatchMeta>,
}

/// The success reply of `nession_server_work_binding_create`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkBindingCreateOutput {
    /// The newly created pure-reference Work–Session binding.
    pub binding: WorkSessionBinding,
}

#[async_trait]
impl ToolHandler for NessionServerWorkBindingCreate {
    fn name(&self) -> &'static str {
        "nession_server_work_binding_create"
    }

    fn description(&self) -> &'static str {
        "Bind a canonical pure-reference `WorkRef` (`native` or `github_issue`) to an active Smart \
         Session incarnation running a Coding Agent (non-destructive). Bare shell Sessions are \
         refused fail-closed by the Server. External GitHub Issue titles, bodies, and states are \
         never persisted."
    }

    fn input_schema(&self) -> Map<String, Value> {
        let mut schema = connector_safe_work_schema::<Arguments>();
        set_schema_examples(
            &mut schema,
            json!([{
                "work_ref_kind": "github_issue",
                "work_ref_key": "github.com/bestnathan/nession#5879",
                "agent_id": "agent-1",
                "session_id": "agent-1:dev-task",
                "instance_id": "11111111-1111-4111-8111-111111111111",
                "relation_state": "active"
            }]),
        );
        schema
    }

    fn output_schema(&self) -> Map<String, Value> {
        connector_safe_work_schema::<WorkBindingCreateOutput>()
    }

    async fn call(
        &self,
        context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        let arguments: Arguments = parse_arguments(arguments)?;
        let payload = WorkBindingCreatePayload {
            work_ref_kind: arguments.work_ref_kind,
            work_ref_key: arguments.work_ref_key,
            agent_id: arguments.agent_id,
            session_id: arguments.session_id,
            instance_id: arguments.instance_id,
            relation_state: arguments.relation_state,
            sort_order: arguments.sort_order,
            dispatch_meta: arguments.dispatch_meta,
        };
        let normalized = validate_work_binding_input(&payload)
            .map_err(|err| ToolError::invalid_argument(err.message()))?;

        let reply = context
            .cluster
            .work_binding_create(WorkBindingCreatePayload {
                work_ref_kind: normalized.work_ref.work_ref_kind,
                work_ref_key: normalized.work_ref.work_ref_key,
                agent_id: normalized.agent_id,
                session_id: normalized.session_id,
                instance_id: normalized.instance_id,
                relation_state: Some(normalized.relation_state),
                sort_order: normalized.sort_order,
                dispatch_meta: normalized.dispatch_meta,
            })
            .await?;
        if reply.success {
            if let Some(binding) = reply.binding {
                return reply_value(&WorkBindingCreateOutput { binding });
            }
        }
        Err(map_work_server_error(
            reply.error_kind.as_deref(),
            reply.error,
            "the Server returned no created Work binding",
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
        let input = NessionServerWorkBindingCreate.input_schema();
        let output = NessionServerWorkBindingCreate.output_schema();
        assert_connector_safe_schema("nession_server_work_binding_create", "inputSchema", &input);
        assert_connector_safe_schema(
            "nession_server_work_binding_create",
            "outputSchema",
            &output,
        );
        parse_arguments::<Arguments>(arguments(input["examples"][0].clone()))
            .expect("valid example");
    }

    #[tokio::test]
    async fn rejects_raw_url_and_creates_normalized_binding() {
        let recorder = Arc::new(Recording::default());
        let err = NessionServerWorkBindingCreate
            .call(
                &context(&recorder),
                arguments(json!({
                    "work_ref_kind": "github_issue",
                    "work_ref_key": "https://github.com/org/repo/issues/1",
                    "agent_id": "agent-1",
                    "session_id": "agent-1:dev",
                    "instance_id": "inst-1"
                })),
            )
            .await
            .expect_err("raw url refused");
        assert_eq!(err.kind, crate::error::ToolErrorKind::InvalidArgument);
        assert!(recorder.calls().is_empty());

        let reply = NessionServerWorkBindingCreate
            .call(
                &context(&recorder),
                arguments(json!({
                    "work_ref_kind": "github_issue",
                    "work_ref_key": "GitHub.com/Org/Repo#42",
                    "agent_id": "agent-1",
                    "session_id": "agent-1:dev",
                    "instance_id": "inst-1"
                })),
            )
            .await
            .expect("reply");
        assert_eq!(reply["binding"]["work_ref_key"], "github.com/org/repo#42");
        assert!(matches!(
            recorder.calls().as_slice(),
            [Recorded::WorkBindingCreate(_)]
        ));
    }
}
