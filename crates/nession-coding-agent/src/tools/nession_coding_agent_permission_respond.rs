use nession_mcp::{
    tool::{parse_arguments, reply_value, schema_for, ToolHandler},
    ToolContext, ToolError,
};
use nession_protocol::contracts::coding_agent::{
    CodingAgentConversationRef, CodingAgentOperation, CodingAgentSessionRef, CommandEnvelope,
    PermissionRespondRequestV1, PermissionRespondResponseV1,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::sync::Arc;

use crate::{normalize_session_target, Endpoint};

const NAME: &str = "nession_coding_agent_permission_respond";
const DESCRIPTION: &str = "Submit an explicit operator decision for one canonical pending Coding Agent permission request using the exact Session incarnation, permission_ref, revision, choice_id, and caller-supplied operation_request_id. Refuses stale, unauthorized, read-only fallback, conflicting, or invalid choices with zero raw terminal fallback. Exact same operation_request_id replays the recorded receipt.";

#[derive(Debug, Clone, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PermissionRespondToolArguments {
    pub agent_id: String,
    pub session: String,
    pub expected_session_instance_id: String,
    pub provider_id: String,
    pub permission_ref: String,
    pub choice_id: String,
    pub operation_request_id: String,
    pub expected_revision: u64,
    #[serde(default)]
    pub expected_runtime_generation: Option<u64>,
    #[serde(default)]
    pub expected_conversation_ref: Option<CodingAgentConversationRef>,
    #[serde(default)]
    pub expected_turn_ref: Option<String>,
}

#[derive(Serialize, schemars::JsonSchema)]
struct ToolOutput {
    result: PermissionRespondResponseV1,
}

pub(super) struct Tool(pub Arc<dyn Endpoint>);

pub(super) fn descriptor() -> nession_protocol::contracts::mcp::v1::McpToolDescriptor {
    super::descriptor::<PermissionRespondToolArguments, PermissionRespondResponseV1>(
        NAME,
        DESCRIPTION,
    )
}

#[async_trait::async_trait]
impl ToolHandler for Tool {
    fn name(&self) -> &str {
        NAME
    }

    fn description(&self) -> &str {
        DESCRIPTION
    }

    fn input_schema(&self) -> Map<String, Value> {
        schema_for::<PermissionRespondToolArguments>()
    }

    fn output_schema(&self) -> Map<String, Value> {
        schema_for::<ToolOutput>()
    }

    async fn call(
        &self,
        _: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        let args = parse_arguments::<PermissionRespondToolArguments>(arguments)?;
        let session =
            normalize_session_target(&args.agent_id, &args.session).map_err(super::map_refusal)?;
        let req = PermissionRespondRequestV1 {
            contract_version: 1,
            agent_id: args.agent_id.clone(),
            envelope: CommandEnvelope {
                request_id: args.operation_request_id,
                operation: CodingAgentOperation::PermissionRespond,
                session_ref: CodingAgentSessionRef {
                    agent_id: args.agent_id,
                    session,
                    session_instance_id: Some(args.expected_session_instance_id.clone()),
                },
                expected_session_instance_id: args.expected_session_instance_id,
                provider_id: args.provider_id,
                expected_runtime_generation: args.expected_runtime_generation,
                expected_conversation_ref: args.expected_conversation_ref,
                expected_turn_ref: args.expected_turn_ref,
                expected_permission_ref: Some(args.permission_ref.clone()),
                expected_revision: Some(args.expected_revision),
            },
            permission_ref: args.permission_ref,
            choice_id: args.choice_id,
        };
        let result = self
            .0
            .permission_respond_v1(req)
            .await
            .map_err(super::map_refusal)?;
        reply_value(&ToolOutput { result })
    }
}
