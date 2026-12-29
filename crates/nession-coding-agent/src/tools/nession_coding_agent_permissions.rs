use nession_mcp::{
    tool::{parse_arguments, reply_value, schema_for, ToolHandler},
    ToolContext, ToolError,
};
use nession_protocol::contracts::coding_agent::{
    CodingAgentConversationRef, CodingAgentSessionRef, PermissionsRequestV1, PermissionsResponseV1,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::sync::Arc;

use crate::{normalize_session_target, Endpoint};

const NAME: &str = "nession_coding_agent_permissions";
const DESCRIPTION: &str = "Query canonical pending (and optionally resolved) Coding Agent permission requests for a Session (<session_name> or <agent_id>:<session_name> matching agent_id). Returns safe redacted parameter previews, exact provider choice IDs, revisions, outcomes, and read_only_fallback indicators without mutating any runtime.";

#[derive(Debug, Clone, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PermissionsToolArguments {
    pub agent_id: String,
    pub session: String,
    #[serde(default)]
    pub expected_session_instance_id: Option<String>,
    #[serde(default)]
    pub provider_id: Option<String>,
    #[serde(default)]
    pub runtime_generation: Option<u64>,
    #[serde(default)]
    pub conversation_ref: Option<CodingAgentConversationRef>,
    #[serde(default)]
    pub include_resolved: Option<bool>,
}

#[derive(Serialize, schemars::JsonSchema)]
struct ToolOutput {
    result: PermissionsResponseV1,
}

pub(super) struct Tool(pub Arc<dyn Endpoint>);

pub(super) fn descriptor() -> nession_protocol::contracts::mcp::v1::McpToolDescriptor {
    super::descriptor::<PermissionsToolArguments, PermissionsResponseV1>(NAME, DESCRIPTION)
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
        schema_for::<PermissionsToolArguments>()
    }

    fn output_schema(&self) -> Map<String, Value> {
        schema_for::<ToolOutput>()
    }

    async fn call(
        &self,
        _: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        let args = parse_arguments::<PermissionsToolArguments>(arguments)?;
        let session =
            normalize_session_target(&args.agent_id, &args.session).map_err(super::map_refusal)?;
        let req = PermissionsRequestV1 {
            contract_version: 1,
            agent_id: args.agent_id.clone(),
            session_ref: CodingAgentSessionRef {
                agent_id: args.agent_id,
                session,
                session_instance_id: args.expected_session_instance_id,
            },
            provider_id: args.provider_id,
            runtime_generation: args.runtime_generation,
            conversation_ref: args.conversation_ref,
            include_resolved: args.include_resolved.unwrap_or(false),
        };
        let result = self
            .0
            .permissions_v1(req)
            .await
            .map_err(super::map_refusal)?;
        reply_value(&ToolOutput { result })
    }
}
