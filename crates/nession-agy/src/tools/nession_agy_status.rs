//! `nession_agy_status` — Session-scoped AGY runtime discovery, compatibility,
//! process observation, and fail-closed binding status (#4873 P2 / SC-06).

use std::sync::Arc;

use async_trait::async_trait;
use nession_common::extension::AgentExtension;
use nession_mcp::tool::{parse_arguments, reply_value, schema_for};
use nession_mcp::{ToolContext, ToolError, ToolHandler};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::agent::AgyAgentExtension;
use crate::protocol::status::v1::{AgyStatusRequestV1, AgyStatusResponseV1, WIRE};

/// Exact MCP Tool name.
pub const NAME: &str = "nession_agy_status";

/// Typed input arguments.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgyStatusToolInput {
    /// Owning Agent identifier.
    pub agent_id: String,
    /// Target Session named `agent_id:session_name`.
    pub session_id: String,
}

/// Typed output reply.
#[derive(Debug, Serialize, JsonSchema)]
pub struct AgyStatusToolOutput {
    pub agent_id: String,
    pub session_id: String,
    pub status: AgyStatusResponseV1,
}

/// Handler for `nession_agy_status`.
pub struct NessionAgyStatus {
    local_agent_id: String,
    extension: Arc<AgyAgentExtension>,
}

impl NessionAgyStatus {
    pub fn new(local_agent_id: impl Into<String>, extension: Arc<AgyAgentExtension>) -> Self {
        Self {
            local_agent_id: local_agent_id.into(),
            extension,
        }
    }
}

#[async_trait]
impl ToolHandler for NessionAgyStatus {
    fn name(&self) -> &str {
        NAME
    }

    fn description(&self) -> &str {
        "Observe one Nession Session's native Antigravity CLI (agy) status: \
         availability, probed CLI capabilities, live process state, activity, \
         and fail-closed Hook binding. Never probes authentication or falls back \
         to Agent daemon PATH/HOME."
    }

    fn input_schema(&self) -> Map<String, Value> {
        schema_for::<AgyStatusToolInput>()
    }

    fn output_schema(&self) -> Map<String, Value> {
        schema_for::<AgyStatusToolOutput>()
    }

    async fn call(
        &self,
        _context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        let input = parse_arguments::<AgyStatusToolInput>(arguments)?;
        let target =
            super::validate_target(&self.local_agent_id, &input.agent_id, &input.session_id)?;

        let req_val = serde_json::to_value(AgyStatusRequestV1 {
            session_id: target.session_id.clone(),
        })
        .map_err(|e| ToolError::backend(format!("serialize agy.status request failed: {e}")))?;

        let raw_reply = self
            .extension
            .handle_command(WIRE, req_val)
            .await
            .map_err(|e| ToolError::backend(format!("agy.status execution failed: {e}")))?;

        let status: AgyStatusResponseV1 = serde_json::from_value(raw_reply)
            .map_err(|e| ToolError::backend(format!("decode agy.status reply failed: {e}")))?;

        reply_value(&AgyStatusToolOutput {
            agent_id: target.agent_id,
            session_id: target.session_id,
            status,
        })
    }
}
