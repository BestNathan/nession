//! Typed MCP contributions from the same common operation contracts as WebSocket.

use std::sync::Arc;

use nession_mcp::{
    provider::{McpToolProvider, ToolProviderError},
    tool::{ToolHandler, ToolReply},
    ToolError, ToolErrorKind,
};
use nession_protocol::contracts::mcp::v1::{McpToolDescriptor, McpToolRouting};
use nession_protocol::{ProtocolHint, ProtocolHintKind};
use serde_json::{Map, Value};

use crate::{Endpoint, Refusal, RefusalDetail, RefusalDiagnostic};

pub const OWNER: &str = crate::protocol::OWNER;

#[derive(serde::Serialize, schemars::JsonSchema)]
struct ToolOutput<T> {
    /// Typed operation result returned by the Coding Agent owner.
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
                nession_mcp::tool::input_schema_for::<$arguments>($name)
            }

            fn output_schema(&self) -> serde_json::Map<String, serde_json::Value> {
                nession_mcp::tool::schema_for::<super::ToolOutput<$output>>()
            }

            async fn call(
                &self,
                context: &nession_mcp::ToolContext,
                arguments: serde_json::Map<String, serde_json::Value>,
            ) -> Result<serde_json::Value, nession_mcp::ToolError> {
                self.call_reply(context, arguments)
                    .await
                    .map(|reply| reply.structured)
            }

            async fn call_reply(
                &self,
                _: &nession_mcp::ToolContext,
                arguments: serde_json::Map<String, serde_json::Value>,
            ) -> Result<nession_mcp::tool::ToolReply, nession_mcp::ToolError> {
                let (arguments, hints) = super::normalize_mcp_aliases(arguments, $name)?;
                let arguments = nession_mcp::tool::parse_arguments::<$arguments>(arguments)?;
                let result = self
                    .0
                    .$method(arguments)
                    .await
                    .map_err(|r| super::map_refusal_for($name, r))?;
                Ok(
                    nession_mcp::tool::ToolReply::from_value(nession_mcp::tool::reply_value(
                        &super::ToolOutput { result },
                    )?)
                    .with_hints(hints),
                )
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
        input_schema: Value::Object(nession_mcp::tool::input_schema_for::<Arguments>(name)),
        output_schema: Value::Object(nession_mcp::tool::schema_for::<ToolOutput<Output>>()),
        routing: McpToolRouting::Agent,
        deprecation: None,
    }
}

/// Normalize cross-family parameter aliases at the MCP adapter boundary only
/// (`#5819` SC-06).
///
/// * Accepts `session_id` as a compatibility alias for `session` on the 8
///   session-taking `nession_coding_agent_*` tools.
/// * Accepts `expected_turn_ref` as an alias for `expected_native_turn_ref` on
///   `nession_coding_agent_cancel`, and `expected_native_turn_ref` as an alias
///   for `expected_turn_ref` on `nession_coding_agent_permission_respond`.
/// * Refuses conflicting dual values with `invalid_argument` and emits a
///   non-business `ProtocolHint` deprecation notice outside `structuredContent`.
pub fn normalize_mcp_aliases(
    mut arguments: Map<String, Value>,
    tool_name: &str,
) -> Result<(Map<String, Value>, Vec<ProtocolHint>), ToolError> {
    let mut hints = Vec::new();
    let supports_session = matches!(
        tool_name,
        "nession_coding_agent_status"
            | "nession_coding_agent_enter"
            | "nession_coding_agent_submit"
            | "nession_coding_agent_cancel"
            | "nession_coding_agent_exit"
            | "nession_coding_agent_list_conversations"
            | "nession_coding_agent_permissions"
            | "nession_coding_agent_permission_respond"
    );
    if supports_session {
        remap_alias(
            &mut arguments,
            "session_id",
            "session",
            tool_name,
            &mut hints,
        )?;
    }
    if tool_name == "nession_coding_agent_cancel" {
        remap_alias(
            &mut arguments,
            "expected_turn_ref",
            "expected_native_turn_ref",
            tool_name,
            &mut hints,
        )?;
    } else if tool_name == "nession_coding_agent_permission_respond" {
        remap_alias(
            &mut arguments,
            "expected_native_turn_ref",
            "expected_turn_ref",
            tool_name,
            &mut hints,
        )?;
    }
    Ok((arguments, hints))
}

fn remap_alias(
    arguments: &mut Map<String, Value>,
    alias_key: &str,
    canonical_key: &str,
    tool_name: &str,
    hints: &mut Vec<ProtocolHint>,
) -> Result<(), ToolError> {
    let Some(alias_val) = arguments.remove(alias_key) else {
        return Ok(());
    };
    if let Some(canonical_val) = arguments.get(canonical_key) {
        if canonical_val != &alias_val {
            return Err(ToolError::with_reason(
                ToolErrorKind::InvalidArgument,
                format!("{canonical_key}_conflicting_alias"),
                format!(
                    "conflicting values supplied for `{canonical_key}` and deprecated alias `{alias_key}` on `{tool_name}`"
                ),
            )
            .with_diagnostic(
                Some(canonical_key.to_string()),
                Some("conflicting_alias".to_string()),
                Some(false),
                Some(format!(
                    "Provide only `{canonical_key}` on `{tool_name}` and omit deprecated alias `{alias_key}`."
                )),
            ));
        }
    } else {
        arguments.insert(canonical_key.to_string(), alias_val);
    }
    hints.push(ProtocolHint {
        kind: ProtocolHintKind::Deprecation,
        code: "deprecated_parameter_alias".to_string(),
        subject: format!("{tool_name}.{alias_key}"),
        replacement: Some(canonical_key.to_string()),
        since: "1.9.0".to_string(),
        removal_version: Some("1.11.0".to_string()),
        action: "use_canonical_parameter".to_string(),
        message: format!(
            "Parameter `{alias_key}` on `{tool_name}` is deprecated since 1.9.0; use `{canonical_key}` instead."
        ),
        security_exception: None,
    });
    Ok(())
}

pub(super) fn map_diagnostic_for(_tool_name: &str, diagnostic: RefusalDiagnostic) -> ToolError {
    let kind = match diagnostic.refusal {
        Refusal::InvalidArgument => ToolErrorKind::InvalidArgument,
        Refusal::NotFound => ToolErrorKind::NotFound,
        Refusal::Unavailable => ToolErrorKind::Unavailable,
        Refusal::Conflict | Refusal::StaleCursor => ToolErrorKind::Conflict,
        Refusal::Unsupported => ToolErrorKind::Unsupported,
        Refusal::Forbidden | Refusal::BackendError => ToolErrorKind::Backend,
    };
    let reason = diagnostic.effective_reason().to_owned();
    ToolError::with_reason(kind, reason, diagnostic.message).with_diagnostic(
        diagnostic.field,
        diagnostic.condition,
        Some(diagnostic.retryable),
        Some(diagnostic.remediation),
    )
}

fn map_refusal_for(tool_name: &str, refusal: Refusal) -> ToolError {
    map_diagnostic_for(
        tool_name,
        RefusalDiagnostic::from_refusal(tool_name, refusal),
    )
}

fn map_refusal_detail_for(tool_name: &str, detail: RefusalDetail) -> ToolError {
    let kind = if matches!(
        detail.reason.as_str(),
        "acp_handshake_timeout" | "boot_timeout" | "probe_timeout"
    ) {
        ToolErrorKind::Timeout
    } else {
        match detail.refusal {
            Refusal::InvalidArgument => ToolErrorKind::InvalidArgument,
            Refusal::NotFound => ToolErrorKind::NotFound,
            Refusal::Unavailable => ToolErrorKind::Unavailable,
            Refusal::Conflict | Refusal::StaleCursor => ToolErrorKind::Conflict,
            Refusal::Unsupported => ToolErrorKind::Unsupported,
            Refusal::Forbidden | Refusal::BackendError => ToolErrorKind::Backend,
        }
    };
    let message = detail.message.unwrap_or_else(|| match detail.refusal {
        Refusal::Conflict => format!(
            "{}. Re-read current preconditions with `nession_coding_agent_status` (or `nession_coding_agent_permissions` for permission requests) before retrying `{tool_name}`.",
            detail.refusal
        ),
        Refusal::StaleCursor => format!(
            "{}. Restart pagination on `{tool_name}` without `cursor`.",
            detail.refusal
        ),
        Refusal::NotFound => format!(
            "{}. Verify target identity via `nession_coding_agent_list_providers`, `nession_coding_agent_status`, or `nession_coding_agent_list_conversations`.",
            detail.refusal
        ),
        other => other.to_string(),
    });
    ToolError::with_reason(kind, detail.reason, message)
        .with_retryable(detail.retryable)
        .with_remediation(detail.remediation)
}

#[allow(dead_code)]
fn _keep_tool_reply(_: &ToolReply) {}
