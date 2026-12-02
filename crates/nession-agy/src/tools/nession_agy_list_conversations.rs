//! `nession_agy_list_conversations` — list native AGY conversations visible in
//! one Nession Session's execution context (#4873 P2 / SC-06).

use std::sync::Arc;

use async_trait::async_trait;
use nession_common::extension::AgentExtension;
use nession_mcp::tool::{parse_arguments, reply_value, schema_for};
use nession_mcp::{ToolContext, ToolError, ToolHandler};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::agent::AgyAgentExtension;
use crate::protocol::conversations::v1::{
    AgyConversationsRequestV1, AgyConversationsResponseV1, WIRE,
};

/// Exact MCP Tool name.
pub const NAME: &str = "nession_agy_list_conversations";

/// Typed input arguments.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgyListConversationsToolInput {
    /// Owning Agent identifier.
    pub agent_id: String,
    /// Target Session named `agent_id:session_name`.
    pub session_id: String,
    /// Optional bounded page limit (clamped to server ceiling).
    #[serde(default)]
    pub limit: Option<u32>,
}

/// Typed output reply.
#[derive(Debug, Serialize, JsonSchema)]
pub struct AgyListConversationsToolOutput {
    pub agent_id: String,
    pub session_id: String,
    pub conversations: AgyConversationsResponseV1,
}

/// Handler for `nession_agy_list_conversations`.
pub struct NessionAgyListConversations {
    local_agent_id: String,
    extension: Arc<AgyAgentExtension>,
}

impl NessionAgyListConversations {
    pub fn new(local_agent_id: impl Into<String>, extension: Arc<AgyAgentExtension>) -> Self {
        Self {
            local_agent_id: local_agent_id.into(),
            extension,
        }
    }
}

#[async_trait]
impl ToolHandler for NessionAgyListConversations {
    fn name(&self) -> &str {
        NAME
    }

    fn description(&self) -> &str {
        "List native Antigravity CLI (agy) conversations visible in one Nession \
         Session's execution context, together with index completeness and \
         authoritative Hook binding state. Read-only; never launches ACP or \
         reads credentials."
    }

    fn input_schema(&self) -> Map<String, Value> {
        schema_for::<AgyListConversationsToolInput>()
    }

    fn output_schema(&self) -> Map<String, Value> {
        schema_for::<AgyListConversationsToolOutput>()
    }

    async fn call(
        &self,
        _context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        let input = parse_arguments::<AgyListConversationsToolInput>(arguments)?;
        let target =
            super::validate_target(&self.local_agent_id, &input.agent_id, &input.session_id)?;

        let req_val = serde_json::to_value(AgyConversationsRequestV1 {
            session_id: target.session_id.clone(),
            limit: input.limit,
        })
        .map_err(|e| {
            ToolError::backend(format!("serialize agy.conversations request failed: {e}"))
        })?;

        let raw_reply = self
            .extension
            .handle_command(WIRE, req_val)
            .await
            .map_err(|e| ToolError::backend(format!("agy.conversations execution failed: {e}")))?;

        let conversations: AgyConversationsResponseV1 =
            serde_json::from_value(raw_reply).map_err(|e| {
                ToolError::backend(format!("decode agy.conversations reply failed: {e}"))
            })?;

        reply_value(&AgyListConversationsToolOutput {
            agent_id: target.agent_id,
            session_id: target.session_id,
            conversations,
        })
    }
}
