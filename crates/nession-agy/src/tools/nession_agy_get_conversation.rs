//! `nession_agy_get_conversation` — read paginated semantic messages for one
//! explicitly addressed native AGY conversation (#4873 P2 / SC-06).

use std::sync::Arc;

use async_trait::async_trait;
use nession_common::extension::AgentExtension;
use nession_mcp::tool::{non_empty, parse_arguments, reply_value, schema_for};
use nession_mcp::{ToolContext, ToolError, ToolHandler};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::agent::AgyAgentExtension;
use crate::protocol::messages::v1::{AgyMessagesRequestV1, AgyMessagesResponseV1, WIRE};
use crate::security::is_full_conversation_id;

/// Exact MCP Tool name.
pub const NAME: &str = "nession_agy_get_conversation";

/// Typed input arguments.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgyGetConversationToolInput {
    /// Owning Agent identifier.
    pub agent_id: String,
    /// Target Session named `agent_id:session_name`.
    pub session_id: String,
    /// Full native AGY conversation ID (never a truncated display prefix).
    pub conversation_id: String,
    /// Optional opaque cursor returned by a previous page.
    #[serde(default)]
    pub cursor: Option<String>,
    /// Optional bounded page size.
    #[serde(default)]
    pub limit: Option<u32>,
}

/// Typed output reply.
#[derive(Debug, Serialize, JsonSchema)]
pub struct AgyGetConversationToolOutput {
    pub agent_id: String,
    pub session_id: String,
    pub conversation_id: String,
    pub messages: AgyMessagesResponseV1,
}

/// Handler for `nession_agy_get_conversation`.
pub struct NessionAgyGetConversation {
    local_agent_id: String,
    extension: Arc<AgyAgentExtension>,
}

impl NessionAgyGetConversation {
    pub fn new(local_agent_id: impl Into<String>, extension: Arc<AgyAgentExtension>) -> Self {
        Self {
            local_agent_id: local_agent_id.into(),
            extension,
        }
    }
}

#[async_trait]
impl ToolHandler for NessionAgyGetConversation {
    fn name(&self) -> &str {
        NAME
    }

    fn description(&self) -> &str {
        "Read paginated semantic messages for one explicitly addressed native \
         Antigravity CLI (agy) conversation with source transcript provenance, \
         completeness, and stale-cursor detection. Read-only; never launches \
         ACP or reads credentials."
    }

    fn input_schema(&self) -> Map<String, Value> {
        schema_for::<AgyGetConversationToolInput>()
    }

    fn output_schema(&self) -> Map<String, Value> {
        schema_for::<AgyGetConversationToolOutput>()
    }

    async fn call(
        &self,
        _context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        let input = parse_arguments::<AgyGetConversationToolInput>(arguments)?;
        let target =
            super::validate_target(&self.local_agent_id, &input.agent_id, &input.session_id)?;
        non_empty(&input.conversation_id, "conversation_id")?;
        if !is_full_conversation_id(&input.conversation_id) {
            return Err(ToolError::invalid_argument(
                "`conversation_id` must be a full native AGY conversation identifier",
            ));
        }

        let req_val = serde_json::to_value(AgyMessagesRequestV1 {
            session_id: target.session_id.clone(),
            conversation_id: input.conversation_id.clone(),
            cursor: input.cursor,
            limit: input.limit,
        })
        .map_err(|e| ToolError::backend(format!("serialize agy.messages request failed: {e}")))?;

        let raw_reply = self
            .extension
            .handle_command(WIRE, req_val)
            .await
            .map_err(|e| ToolError::backend(format!("agy.messages execution failed: {e}")))?;

        let messages: AgyMessagesResponseV1 = serde_json::from_value(raw_reply)
            .map_err(|e| ToolError::backend(format!("decode agy.messages reply failed: {e}")))?;

        reply_value(&AgyGetConversationToolOutput {
            agent_id: target.agent_id,
            session_id: target.session_id,
            conversation_id: input.conversation_id,
            messages,
        })
    }
}
