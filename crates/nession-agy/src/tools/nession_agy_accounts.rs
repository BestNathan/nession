//! `nession_agy_accounts` — Agent-local bounded non-secret AGY account
//! listing/status, explicit enrollment, reconciliation, and removal (#5239 SC-04).

use std::sync::Arc;

use async_trait::async_trait;
use nession_common::extension::AgentExtension;
use nession_mcp::tool::{non_empty, parse_arguments, reply_value, schema_for};
use nession_mcp::{ToolContext, ToolError, ToolHandler};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::agent::AgyAgentExtension;
use crate::protocol::accounts::v1::{
    AgyAccountsActionV1, AgyAccountsRequestV1, AgyAccountsResponseV1, WIRE,
};

/// Exact MCP Tool name.
pub const NAME: &str = "nession_agy_accounts";

/// Typed input arguments.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgyAccountsToolInput {
    /// Owning Agent identifier. Must match the local Agent serving this Tool.
    pub agent_id: String,
    /// Operation to perform: `list`, `enroll`, `reconcile`, `remove`, `import`, or `associate_alias`.
    pub action: AgyAccountsActionV1,
    /// Non-secret opaque account alias (required for `enroll`, `import`, `associate_alias`, and `remove` when `account_id` is omitted).
    #[serde(default)]
    pub alias: Option<String>,
    /// Optional non-secret display label for `enroll`.
    #[serde(default)]
    pub display_identity: Option<String>,
    /// Optional observed AGY CLI version string for `enroll`.
    #[serde(default)]
    pub observed_cli_version: Option<String>,
    /// Optional stable opaque `account_id` for `import`, `associate_alias`, or `remove`.
    #[serde(default)]
    pub account_id: Option<String>,
    /// Explicit user opt-in consent required for `import` from default native root.
    #[serde(default)]
    pub explicit_import_consent: Option<bool>,
    /// Optional bounded page size for `list` / `reconcile`.
    #[serde(default)]
    pub limit: Option<u32>,
    /// Optional opaque pagination cursor for `list`.
    #[serde(default)]
    pub cursor: Option<String>,
}

/// Typed output reply.
#[derive(Debug, Serialize, JsonSchema)]
pub struct AgyAccountsToolOutput {
    pub agent_id: String,
    pub result: AgyAccountsResponseV1,
}

/// Handler for `nession_agy_accounts`.
pub struct NessionAgyAccounts {
    local_agent_id: String,
    extension: Arc<AgyAgentExtension>,
}

impl NessionAgyAccounts {
    pub fn new(local_agent_id: impl Into<String>, extension: Arc<AgyAgentExtension>) -> Self {
        Self {
            local_agent_id: local_agent_id.into(),
            extension,
        }
    }
}

#[async_trait]
impl ToolHandler for NessionAgyAccounts {
    fn name(&self) -> &str {
        NAME
    }

    fn description(&self) -> &str {
        "List, explicitly enroll, reconcile, or remove local user-owned AGY \
         accounts on this Agent. Returns only bounded non-secret metadata, \
         never raw tokens or credential paths, and refuses removing an account \
         currently selected by an active Session."
    }

    fn input_schema(&self) -> Map<String, Value> {
        schema_for::<AgyAccountsToolInput>()
    }

    fn output_schema(&self) -> Map<String, Value> {
        schema_for::<AgyAccountsToolOutput>()
    }

    async fn call(
        &self,
        _context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        let input = parse_arguments::<AgyAccountsToolInput>(arguments)?;
        non_empty(&input.agent_id, "agent_id")?;
        if input.agent_id != self.local_agent_id {
            return Err(ToolError::invalid_argument(format!(
                "this AGY provider is Agent '{}', not '{}'",
                self.local_agent_id, input.agent_id
            )));
        }

        let req_val = serde_json::to_value(AgyAccountsRequestV1 {
            action: input.action,
            alias: input.alias,
            display_identity: input.display_identity,
            observed_cli_version: input.observed_cli_version,
            account_id: input.account_id,
            explicit_import_consent: input.explicit_import_consent,
            limit: input.limit,
            cursor: input.cursor,
        })
        .map_err(|e| ToolError::backend(format!("serialize agy.accounts request failed: {e}")))?;

        let raw_reply = self
            .extension
            .handle_command(WIRE, req_val)
            .await
            .map_err(|e| ToolError::backend(format!("agy.accounts execution failed: {e}")))?;

        let result: AgyAccountsResponseV1 = serde_json::from_value(raw_reply)
            .map_err(|e| ToolError::backend(format!("decode agy.accounts reply failed: {e}")))?;

        reply_value(&AgyAccountsToolOutput {
            agent_id: input.agent_id,
            result,
        })
    }
}
