//! Typed MCP Tool contributions for Agent-owned Chrome runtime and automation (#5309, #5883).
//!
//! All 25 tools are registered unconditionally for the lifetime of
//! `ChromeManager` so the MCP catalog never churns when Chrome goes online or
//! offline (SC-05). `nession_chrome_screenshot` emits a native MCP image
//! content block and strips `image_b64` from `structuredContent`.

use std::sync::Arc;

use nession_mcp::{
    provider::{McpToolProvider, ToolProviderError},
    tool::ToolHandler,
    ToolError, ToolErrorKind,
};
use nession_protocol::contracts::mcp::v1::{McpToolDescriptor, McpToolRouting};
use serde_json::Value;

use crate::agent::ChromeExtension;
use crate::manager::{ChromeManager, Fault};
use crate::model::ChromeOutcomeCode;

pub const OWNER: &str = crate::protocol::OWNER;
pub const RETIRED_TOOL_NAMES: &[&str] = &["nession_chrome_auth_request"];

macro_rules! chrome_tool {
    ($name:literal, $description:literal, $wire:path, $request:ty, $response:ty) => {
        pub(super) struct Tool(pub std::sync::Arc<crate::manager::ChromeManager>);

        pub(super) fn descriptor() -> nession_protocol::contracts::mcp::v1::McpToolDescriptor {
            super::descriptor::<$request, $response>($name, $description)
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
                super::mcp_input_schema::<$request>($name)
            }

            fn output_schema(&self) -> serde_json::Map<String, serde_json::Value> {
                nession_mcp::tool::schema_for::<$response>()
            }

            async fn call(
                &self,
                _: &nession_mcp::ToolContext,
                arguments: serde_json::Map<String, serde_json::Value>,
            ) -> Result<serde_json::Value, nession_mcp::ToolError> {
                super::require_agent_id(&arguments)?;
                let request = nession_mcp::tool::parse_arguments::<$request>(arguments)?;
                let payload = serde_json::to_value(request).map_err(|err| {
                    nession_mcp::ToolError::invalid_argument(format!(
                        "invalid Chrome request payload: {err}"
                    ))
                })?;
                let extension = crate::agent::ChromeExtension(std::sync::Arc::clone(&self.0));
                let value = nession_common::extension::AgentExtension::handle_command(
                    &extension, $wire, payload,
                )
                .await
                .map_err(|err| {
                    nession_mcp::ToolError::with_reason(
                        nession_mcp::ToolErrorKind::Backend,
                        "chrome_tool_error",
                        err.to_string(),
                    )
                })?;
                let parsed: $response = serde_json::from_value(value).map_err(|err| {
                    nession_mcp::ToolError::with_reason(
                        nession_mcp::ToolErrorKind::Backend,
                        "chrome_invalid_response",
                        err.to_string(),
                    )
                })?;
                nession_mcp::tool::reply_value(&parsed)
            }
        }
    };
}

mod nession_chrome_auth_status;
mod nession_chrome_back;
mod nession_chrome_click;
mod nession_chrome_create;
mod nession_chrome_delete;
mod nession_chrome_disconnect;
mod nession_chrome_forward;
mod nession_chrome_lease_acquire;
mod nession_chrome_lease_release;
mod nession_chrome_list;
mod nession_chrome_navigate;
mod nession_chrome_press;
mod nession_chrome_reload;
mod nession_chrome_screenshot;
mod nession_chrome_scroll;
mod nession_chrome_select_option;
mod nession_chrome_snapshot;
mod nession_chrome_start;
mod nession_chrome_status;
mod nession_chrome_stop;
mod nession_chrome_tab_activate;
mod nession_chrome_tab_close;
mod nession_chrome_tab_open;
mod nession_chrome_tabs;
mod nession_chrome_type;

/// MCP tool provider backed by the Agent's `ChromeManager`.
pub struct ChromeTools(pub Arc<ChromeManager>);

impl McpToolProvider for ChromeTools {
    fn provider_name(&self) -> &str {
        OWNER
    }

    fn skill(
        &self,
    ) -> Result<
        Option<nession_mcp::skills::McpSkillContribution>,
        nession_mcp::skills::SkillPackageError,
    > {
        Ok(Some(crate::skill_assets::chrome_contribution()))
    }

    fn tools(&self) -> Result<Vec<Arc<dyn ToolHandler>>, ToolProviderError> {
        let m = &self.0;
        Ok(vec![
            Arc::new(nession_chrome_list::Tool(Arc::clone(m))),
            Arc::new(nession_chrome_status::Tool(Arc::clone(m))),
            Arc::new(nession_chrome_create::Tool(Arc::clone(m))),
            Arc::new(nession_chrome_start::Tool(Arc::clone(m))),
            Arc::new(nession_chrome_stop::Tool(Arc::clone(m))),
            Arc::new(nession_chrome_delete::Tool(Arc::clone(m))),
            Arc::new(nession_chrome_disconnect::Tool(Arc::clone(m))),
            Arc::new(nession_chrome_tabs::Tool(Arc::clone(m))),
            Arc::new(nession_chrome_tab_open::Tool(Arc::clone(m))),
            Arc::new(nession_chrome_tab_close::Tool(Arc::clone(m))),
            Arc::new(nession_chrome_tab_activate::Tool(Arc::clone(m))),
            Arc::new(nession_chrome_navigate::Tool(Arc::clone(m))),
            Arc::new(nession_chrome_reload::Tool(Arc::clone(m))),
            Arc::new(nession_chrome_back::Tool(Arc::clone(m))),
            Arc::new(nession_chrome_forward::Tool(Arc::clone(m))),
            Arc::new(nession_chrome_snapshot::Tool(Arc::clone(m))),
            Arc::new(nession_chrome_screenshot::Tool(Arc::clone(m))),
            Arc::new(nession_chrome_click::Tool(Arc::clone(m))),
            Arc::new(nession_chrome_type::Tool(Arc::clone(m))),
            Arc::new(nession_chrome_press::Tool(Arc::clone(m))),
            Arc::new(nession_chrome_scroll::Tool(Arc::clone(m))),
            Arc::new(nession_chrome_select_option::Tool(Arc::clone(m))),
            Arc::new(nession_chrome_lease_acquire::Tool(Arc::clone(m))),
            Arc::new(nession_chrome_lease_release::Tool(Arc::clone(m))),
            Arc::new(nession_chrome_auth_status::Tool(Arc::clone(m))),
        ])
    }
}

/// Canonical published descriptors for `nession-mcp-schema` and contract tests.
pub fn published_descriptors() -> Vec<McpToolDescriptor> {
    vec![
        nession_chrome_list::descriptor(),
        nession_chrome_status::descriptor(),
        nession_chrome_create::descriptor(),
        nession_chrome_start::descriptor(),
        nession_chrome_stop::descriptor(),
        nession_chrome_delete::descriptor(),
        nession_chrome_disconnect::descriptor(),
        nession_chrome_tabs::descriptor(),
        nession_chrome_tab_open::descriptor(),
        nession_chrome_tab_close::descriptor(),
        nession_chrome_tab_activate::descriptor(),
        nession_chrome_navigate::descriptor(),
        nession_chrome_reload::descriptor(),
        nession_chrome_back::descriptor(),
        nession_chrome_forward::descriptor(),
        nession_chrome_snapshot::descriptor(),
        nession_chrome_screenshot::descriptor(),
        nession_chrome_click::descriptor(),
        nession_chrome_type::descriptor(),
        nession_chrome_press::descriptor(),
        nession_chrome_scroll::descriptor(),
        nession_chrome_select_option::descriptor(),
        nession_chrome_lease_acquire::descriptor(),
        nession_chrome_lease_release::descriptor(),
        nession_chrome_auth_status::descriptor(),
    ]
}

pub(super) fn mcp_input_schema<Arguments: schemars::JsonSchema>(
    name: &str,
) -> serde_json::Map<String, Value> {
    let mut schema = nession_mcp::tool::schema_for::<Arguments>();
    if let Some(Value::Object(props)) = schema.get_mut("properties") {
        props.insert(
            "agent_id".into(),
            serde_json::json!({
                "type": "string",
                "minLength": 1,
                "description": "Target Agent identifier (from `nession_server_list_agents`) that owns this Chrome instance."
            }),
        );
    }
    let req = schema
        .entry("required".to_owned())
        .or_insert_with(|| Value::Array(Vec::new()));
    if let Value::Array(list) = req {
        if !list.iter().any(|v| v.as_str() == Some("agent_id")) {
            list.push(Value::String("agent_id".into()));
        }
    }
    nession_mcp::contract_metadata::apply_input_contract_enrichment(
        name,
        nession_mcp::schema_normalize::normalize_input_schema(schema),
    )
}

pub(super) fn require_agent_id(
    arguments: &serde_json::Map<String, Value>,
) -> Result<(), ToolError> {
    match arguments.get("agent_id").and_then(Value::as_str) {
        Some(s) if !s.trim().is_empty() => Ok(()),
        _ => Err(ToolError::invalid_argument(
            "missing required non-empty `agent_id`",
        )),
    }
}

fn descriptor<Arguments: schemars::JsonSchema, Output: schemars::JsonSchema>(
    name: &str,
    description: &str,
) -> McpToolDescriptor {
    McpToolDescriptor {
        name: name.into(),
        description: description.into(),
        provider: OWNER.into(),
        input_schema: Value::Object(mcp_input_schema::<Arguments>(name)),
        output_schema: Value::Object(nession_mcp::tool::schema_for::<Output>()),
        routing: McpToolRouting::Agent,
        deprecation: None,
    }
}

pub(super) fn map_fault(fault: Fault) -> ToolError {
    let (kind, reason) = match fault.code {
        ChromeOutcomeCode::InvalidRequest => {
            (ToolErrorKind::InvalidArgument, "chrome_invalid_request")
        }
        ChromeOutcomeCode::NotFound => (ToolErrorKind::NotFound, "chrome_not_found"),
        ChromeOutcomeCode::Offline => (ToolErrorKind::Unavailable, "chrome_offline"),
        ChromeOutcomeCode::Unavailable => (ToolErrorKind::Unavailable, "chrome_unavailable"),
        ChromeOutcomeCode::Conflict => (ToolErrorKind::Conflict, "chrome_conflict"),
        ChromeOutcomeCode::Stale => (ToolErrorKind::Conflict, "chrome_stale"),
        ChromeOutcomeCode::Unsupported => (ToolErrorKind::Unsupported, "chrome_unsupported"),
        ChromeOutcomeCode::PermissionDenied => (ToolErrorKind::Backend, "chrome_permission_denied"),
        ChromeOutcomeCode::QuotaExceeded => (ToolErrorKind::Backend, "chrome_quota_exceeded"),
        ChromeOutcomeCode::ConfirmationRequired => {
            (ToolErrorKind::Backend, "chrome_confirmation_required")
        }
        ChromeOutcomeCode::Ok => (ToolErrorKind::Backend, "chrome_backend_error"),
    };
    let message = match fault.code {
        ChromeOutcomeCode::Conflict | ChromeOutcomeCode::Stale => format!(
            "{} Refresh state with `nession_chrome_status`, `nession_chrome_tabs`, or `nession_chrome_snapshot` (or re-acquire the tab lease) before retrying.",
            fault.message
        ),
        _ => fault.message.to_string(),
    };
    ToolError::with_reason(kind, reason, message)
}

#[allow(dead_code)]
fn _keep_extension_import(_: &ChromeExtension) {}
