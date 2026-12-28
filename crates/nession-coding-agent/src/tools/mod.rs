//! Typed MCP contributions from the same common operation contracts as WebSocket.

use std::sync::Arc;

use nession_mcp::{
    provider::{McpToolProvider, ToolProviderError},
    tool::ToolHandler,
    ToolError, ToolErrorKind,
};
use nession_protocol::contracts::mcp::v1::{McpToolDescriptor, McpToolRouting};
use serde_json::Value;

use crate::{Endpoint, Refusal};

pub const OWNER: &str = crate::protocol::OWNER;

#[derive(serde::Serialize, schemars::JsonSchema)]
struct ToolOutput<T> {
    result: T,
}

macro_rules! tool {
    ($name:literal, $description:literal, $method:ident, $arguments:ty, $output:ty) => {
        pub(super) struct Tool(pub std::sync::Arc<dyn crate::Endpoint>);

        pub(super) fn descriptor() -> nession_protocol::contracts::mcp::v1::McpToolDescriptor {
            super::descriptor::<$arguments, $output>($name, $description)
        }

        #[async_trait::async_trait]
        impl nession_mcp::tool::ToolHandler for Tool {
            fn name(&self) -> &str {
                $name
            }
            fn description(&self) -> &str {
                $description
            }

            fn input_schema(&self) -> serde_json::Map<String, serde_json::Value> {
                nession_mcp::tool::schema_for::<$arguments>()
            }

            fn output_schema(&self) -> serde_json::Map<String, serde_json::Value> {
                nession_mcp::tool::schema_for::<super::ToolOutput<$output>>()
            }

            async fn call(
                &self,
                _: &nession_mcp::ToolContext,
                arguments: serde_json::Map<String, serde_json::Value>,
            ) -> Result<serde_json::Value, nession_mcp::ToolError> {
                let arguments = nession_mcp::tool::parse_arguments::<$arguments>(arguments)?;
                let result = self
                    .0
                    .$method(arguments)
                    .await
                    .map_err(super::map_refusal)?;
                nession_mcp::tool::reply_value(&super::ToolOutput { result })
            }
        }
    };
}

mod nession_coding_agent_cancel;
mod nession_coding_agent_enter;
mod nession_coding_agent_exit;
mod nession_coding_agent_get_conversation;
mod nession_coding_agent_list_conversations;
mod nession_coding_agent_list_providers;
mod nession_coding_agent_permission_respond;
mod nession_coding_agent_permissions;
mod nession_coding_agent_status;
mod nession_coding_agent_submit;

pub struct CodingAgentTools(pub Arc<dyn Endpoint>);

impl McpToolProvider for CodingAgentTools {
    fn provider_name(&self) -> &str {
        OWNER
    }

    fn skill(
        &self,
    ) -> Result<
        Option<nession_mcp::skills::McpSkillContribution>,
        nession_mcp::skills::SkillPackageError,
    > {
        Ok(Some(crate::skill_assets::coding_agent_contribution()))
    }

    fn tools(&self) -> Result<Vec<Arc<dyn ToolHandler>>, ToolProviderError> {
        Ok(vec![
            Arc::new(nession_coding_agent_list_providers::Tool(Arc::clone(
                &self.0,
            ))),
            Arc::new(nession_coding_agent_status::Tool(Arc::clone(&self.0))),
            Arc::new(nession_coding_agent_enter::Tool(Arc::clone(&self.0))),
            Arc::new(nession_coding_agent_submit::Tool(Arc::clone(&self.0))),
            Arc::new(nession_coding_agent_cancel::Tool(Arc::clone(&self.0))),
            Arc::new(nession_coding_agent_exit::Tool(Arc::clone(&self.0))),
            Arc::new(nession_coding_agent_list_conversations::Tool(Arc::clone(
                &self.0,
            ))),
            Arc::new(nession_coding_agent_get_conversation::Tool(Arc::clone(
                &self.0,
            ))),
            Arc::new(nession_coding_agent_permissions::Tool(Arc::clone(&self.0))),
            Arc::new(nession_coding_agent_permission_respond::Tool(Arc::clone(
                &self.0,
            ))),
        ])
    }
}

pub fn published_descriptors() -> Vec<McpToolDescriptor> {
    vec![
        nession_coding_agent_list_providers::descriptor(),
        nession_coding_agent_status::descriptor(),
        nession_coding_agent_enter::descriptor(),
        nession_coding_agent_submit::descriptor(),
        nession_coding_agent_cancel::descriptor(),
        nession_coding_agent_exit::descriptor(),
        nession_coding_agent_list_conversations::descriptor(),
        nession_coding_agent_get_conversation::descriptor(),
        nession_coding_agent_permissions::descriptor(),
        nession_coding_agent_permission_respond::descriptor(),
    ]
}

fn descriptor<Arguments: schemars::JsonSchema, Output: schemars::JsonSchema>(
    name: &str,
    description: &str,
) -> McpToolDescriptor {
    McpToolDescriptor {
        name: name.into(),
        description: description.into(),
        provider: OWNER.into(),
        input_schema: Value::Object(nession_mcp::tool::schema_for::<Arguments>()),
        output_schema: Value::Object(nession_mcp::tool::schema_for::<ToolOutput<Output>>()),
        routing: McpToolRouting::Agent,
        deprecation: None,
    }
}

fn map_refusal(refusal: Refusal) -> ToolError {
    let kind = match refusal {
        Refusal::InvalidArgument => ToolErrorKind::InvalidArgument,
        Refusal::NotFound => ToolErrorKind::NotFound,
        Refusal::Unavailable => ToolErrorKind::Unavailable,
        Refusal::Conflict | Refusal::StaleCursor => ToolErrorKind::Conflict,
        Refusal::Unsupported => ToolErrorKind::Unsupported,
        Refusal::Forbidden | Refusal::BackendError => ToolErrorKind::Backend,
    };
    ToolError::with_reason(kind, refusal.code(), refusal.to_string())
}
