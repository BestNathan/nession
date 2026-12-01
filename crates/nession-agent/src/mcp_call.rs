//! The one execution path for an Extension-contributed MCP Tool call
//! (`#3778`, canonical contract fencing in `#4825`).
//!
//! Both Agent surfaces have to make exactly the same decisions before a
//! contribution executes: the named Agent must be this one, the Tool must be
//! advertised by this Agent's own composed catalog, the caller's expected
//! contract — when it states one — must be the contract this Agent actually
//! advertises, and only then may the handler run. Keeping that sequence here
//! means the Server-relayed command and the direct P2P route cannot drift into
//! two different admission rules.
//!
//! The contract check is **additive**: an older caller that omits `contract` is
//! served exactly as before, while a new host that names the approved
//! fingerprint gets a typed refusal instead of execution against a target whose
//! contract changed after the routing decision was made. The Server's own
//! manifest comparison remains authoritative for selection; this is the
//! target-side half that closes the check-to-execute race.

use nession_mcp::{McpCatalog, ToolContext};
use nession_protocol::contracts::mcp::v1::{McpToolCallPayload, McpToolCallReply};

/// Execute one contributed Tool call against this Agent's composed catalog.
pub async fn execute_contributed_tool(
    catalog: &McpCatalog,
    context: &ToolContext,
    agent_id: &str,
    call: &McpToolCallPayload,
) -> McpToolCallReply {
    if call.agent_id != agent_id {
        return McpToolCallReply::failure(
            "invalid_argument",
            format!("this Agent is '{agent_id}', not '{}'", call.agent_id),
        );
    }
    let snapshot = catalog.snapshot();
    let Some(advertised) = snapshot
        .contributions()
        .iter()
        .find(|tool| tool.name == call.tool)
    else {
        return McpToolCallReply::failure(
            "not_found",
            format!(
                "this Agent does not advertise contributed Tool `{}`",
                call.tool
            ),
        );
    };
    if let Some(expected) = call.contract.as_deref() {
        let actual = nession_mcp::contract_fingerprint(advertised);
        if actual != expected {
            return McpToolCallReply::failure_with_reason(
                "unsupported",
                Some("tool_contract_incompatible"),
                format!(
                    "this Agent's `{}` contract is `{actual}`, not the expected `{expected}`; \
                     the call was not executed",
                    call.tool
                ),
            );
        }
    }
    let Some(arguments) = call.arguments.as_object().cloned() else {
        return McpToolCallReply::failure("invalid_argument", "`arguments` must be an object");
    };
    match snapshot.call(context, &call.tool, Some(arguments)).await {
        Ok(value) => McpToolCallReply::success(value),
        Err(error) => McpToolCallReply::failure_with_reason(
            error.kind.as_str(),
            error.reason.clone(),
            error.message,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use nession_mcp::provider::{McpToolProvider, ToolProviderError};
    use nession_mcp::tool::{non_empty, parse_arguments, reply_value, schema_for};
    use nession_mcp::{ToolError, ToolHandler};
    use nession_protocol::contracts::mcp::v1::McpToolCallPayload;
    use schemars::JsonSchema;
    use serde::Deserialize;
    use serde_json::{json, Map, Value};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    #[derive(serde::Serialize, JsonSchema)]
    struct EchoOutput {
        /// The message the Tool echoed.
        message: String,
    }

    #[derive(Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    struct EchoInput {
        /// The Agent this call names.
        agent_id: String,
        /// The message to echo.
        message: String,
    }

    struct EchoTool {
        calls: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl ToolHandler for EchoTool {
        fn name(&self) -> &'static str {
            "fixture_echo"
        }

        fn description(&self) -> &'static str {
            "echo one message"
        }

        fn input_schema(&self) -> Map<String, Value> {
            schema_for::<EchoInput>()
        }

        fn output_schema(&self) -> Map<String, Value> {
            schema_for::<EchoOutput>()
        }

        async fn call(
            &self,
            _context: &ToolContext,
            arguments: Map<String, Value>,
        ) -> Result<Value, ToolError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let input = parse_arguments::<EchoInput>(arguments)?;
            non_empty(&input.agent_id, "agent_id")?;
            reply_value(&EchoOutput {
                message: input.message,
            })
        }
    }

    struct FixtureProvider {
        tools: Vec<Arc<dyn ToolHandler>>,
    }

    impl McpToolProvider for FixtureProvider {
        fn provider_name(&self) -> &str {
            "fixture-extension"
        }

        fn tools(&self) -> Result<Vec<Arc<dyn ToolHandler>>, ToolProviderError> {
            Ok(self.tools.clone())
        }
    }

    fn catalog() -> (McpCatalog, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let catalog = McpCatalog::with_providers(&[Arc::new(FixtureProvider {
            tools: vec![Arc::new(EchoTool {
                calls: Arc::clone(&calls),
            })],
        })])
        .expect("catalog");
        (catalog, calls)
    }

    fn context() -> ToolContext {
        use nession_mcp::backend::{
            ClusterBackend, UnavailableClusterBackend, UnavailableNodeBackend,
        };
        let cluster: Arc<dyn ClusterBackend> =
            Arc::new(UnavailableClusterBackend::new("no server"));
        ToolContext::new(cluster, Arc::new(UnavailableNodeBackend::new("no agent")))
    }

    fn call(contract: Option<String>) -> McpToolCallPayload {
        McpToolCallPayload {
            agent_id: "agent-a".to_string(),
            tool: "fixture_echo".to_string(),
            contract,
            arguments: json!({ "agent_id": "agent-a", "message": "hi" }),
        }
    }

    #[tokio::test]
    async fn a_matching_contract_executes_the_tool() {
        let (catalog, calls) = catalog();
        let descriptor = catalog.snapshot().contributions()[0].clone();
        let reply = execute_contributed_tool(
            &catalog,
            &context(),
            "agent-a",
            &call(Some(nession_mcp::contract_fingerprint(&descriptor))),
        )
        .await;
        assert!(reply.success, "{reply:?}");
        assert_eq!(reply.result.expect("result")["message"], json!("hi"));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_missing_contract_keeps_the_older_callers_working() {
        let (catalog, calls) = catalog();
        let reply = execute_contributed_tool(&catalog, &context(), "agent-a", &call(None)).await;
        assert!(reply.success, "{reply:?}");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_changed_contract_is_refused_before_execution() {
        let (catalog, calls) = catalog();
        let reply = execute_contributed_tool(
            &catalog,
            &context(),
            "agent-a",
            &call(Some("sha256:not-this-contract".to_string())),
        )
        .await;
        assert!(!reply.success);
        let error = reply.error.expect("refusal");
        assert_eq!(error.kind, "unsupported");
        assert_eq!(error.reason.as_deref(), Some("tool_contract_incompatible"));
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "a contract refusal must happen before the handler runs"
        );
    }

    #[tokio::test]
    async fn a_call_for_another_agent_is_refused() {
        let (catalog, calls) = catalog();
        let mut payload = call(None);
        payload.agent_id = "agent-b".to_string();
        let reply = execute_contributed_tool(&catalog, &context(), "agent-a", &payload).await;
        assert!(!reply.success);
        assert_eq!(reply.error.expect("refusal").kind, "invalid_argument");
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }
}
