use std::sync::Arc;

use nession_mcp::tool::{ToolHandler, ToolReply};
use nession_mcp::{ToolContext, ToolError};
use nession_protocol::contracts::mcp::v1::McpToolDescriptor;
use serde_json::{Map, Value};

use crate::protocol::enter::v1::EnterArguments;
use crate::{Endpoint, EnterOutcome};

const NAME: &str = "nession_coding_agent_enter";
const DESCRIPTION: &str = "Enter a new or explicitly named Coding Agent conversation in a Session (<session_name> or <agent_id>:<session_name> matching agent_id). For `provider_id = \"agy\"`, omitting `control_transport` defaults to `managed_pty` (fresh `mode=\"new\"` starts `unbound` with `binding_reason: \"pre_first_turn\"` until the first turn binds via hook/transcript readback); pass `control_transport = \"native_acp\"` for explicit headless ACP. On refusal, returns structured error diagnostics (reason, retryable, remediation) without leaking secrets or falling back to Agent daemon PATH/HOME. See skill://nession-coding-agent/SKILL.md and skill://nession-agy/SKILL.md.";

pub(super) struct Tool(pub Arc<dyn Endpoint>);

pub(super) fn descriptor() -> McpToolDescriptor {
    super::descriptor::<EnterArguments, EnterOutcome>(NAME, DESCRIPTION)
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
        nession_mcp::tool::input_schema_for::<EnterArguments>(NAME)
    }

    fn output_schema(&self) -> Map<String, Value> {
        nession_mcp::tool::schema_for::<super::ToolOutput<EnterOutcome>>()
    }

    async fn call(
        &self,
        context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        self.call_reply(context, arguments)
            .await
            .map(|reply| reply.structured)
    }

    async fn call_reply(
        &self,
        _: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<ToolReply, ToolError> {
        let (arguments, hints) = super::normalize_mcp_aliases(arguments, NAME)?;
        let arguments = nession_mcp::tool::parse_arguments::<EnterArguments>(arguments)?;
        let result = self
            .0
            .enter_detailed(arguments)
            .await
            .map_err(|detail| super::map_refusal_detail_for(NAME, detail))?;
        Ok(
            ToolReply::from_value(nession_mcp::tool::reply_value(&super::ToolOutput {
                result,
            })?)
            .with_hints(hints),
        )
    }
}
