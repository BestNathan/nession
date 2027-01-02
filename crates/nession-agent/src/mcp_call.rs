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
use nession_protocol::contracts::mcp::v1::{
    validate_tool_content_blocks, McpToolCallPayload, McpToolCallReply, McpToolContentBlock,
};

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
    match snapshot
        .call_reply(context, &call.tool, Some(arguments))
        .await
    {
        Ok(reply) => {
            let content: Vec<McpToolContentBlock> = if reply.is_error {
                Vec::new()
            } else {
                reply
                    .content
                    .into_iter()
                    .map(McpToolContentBlock::from)
                    .collect()
            };
            if let Err(problem) = validate_tool_content_blocks(&content) {
                return McpToolCallReply::failure(
                    "backend",
                    format!(
                        "contributed Tool `{}` produced invalid content blocks: {problem}",
                        call.tool
                    ),
                );
            }
            McpToolCallReply::success_with_content(reply.structured, content)
                .with_hints(reply.hints)
        }
        Err(error) => McpToolCallReply::failure_with_error(
            nession_protocol::contracts::mcp::v1::McpToolCallError {
                kind: error.kind.as_str().to_string(),
                reason: error.reason.clone(),
                message: error.message,
                field: error.field,
                condition: error.condition,
                retryable: error.retryable,
                remediation: error.remediation,
            },
        )
        .with_hints(error.hints),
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

    struct ImageTool {
        mode: &'static str,
    }

    #[async_trait]
    impl ToolHandler for ImageTool {
        fn name(&self) -> &'static str {
            "fixture_screenshot"
        }

        fn description(&self) -> &'static str {
            "return screenshot metadata and a native image block"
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
            let input = parse_arguments::<EchoInput>(arguments)?;
            reply_value(&EchoOutput {
                message: input.message,
            })
        }

        async fn call_reply(
            &self,
            _context: &ToolContext,
            arguments: Map<String, Value>,
        ) -> Result<nession_mcp::tool::ToolReply, ToolError> {
            use base64::Engine as _;
            use nession_mcp::tool::{ToolContent, ToolReply};

            let input = parse_arguments::<EchoInput>(arguments)?;
            match self.mode {
                "ok" => {
                    let structured = reply_value(&EchoOutput {
                        message: input.message,
                    })?;
                    let png_b64 =
                        base64::engine::general_purpose::STANDARD.encode(b"\x89PNG\r\n\x1a\nok");
                    Ok(
                        ToolReply::from_value(structured).with_content(ToolContent::Image {
                            data: png_b64,
                            mime_type: "image/png".to_string(),
                        }),
                    )
                }
                "bad_mime" => {
                    let structured = reply_value(&EchoOutput {
                        message: input.message,
                    })?;
                    let b64 = base64::engine::general_purpose::STANDARD.encode(b"<svg/>");
                    Ok(
                        ToolReply::from_value(structured).with_content(ToolContent::Image {
                            data: b64,
                            mime_type: "image/svg+xml".to_string(),
                        }),
                    )
                }
                "refusal_with_image" => {
                    let b64 = base64::engine::general_purpose::STANDARD.encode(b"secret-pixels");
                    Ok(ToolReply {
                        structured: json!({ "status": "error", "error": "tab unauthorized" }),
                        content: vec![ToolContent::Image {
                            data: b64,
                            mime_type: "image/png".to_string(),
                        }],
                        is_error: true,
                        hints: Vec::new(),
                    })
                }
                _ => Err(ToolError::not_found("tab not found")),
            }
        }
    }

    fn image_catalog(mode: &'static str) -> McpCatalog {
        McpCatalog::with_providers(&[Arc::new(FixtureProvider {
            tools: vec![Arc::new(ImageTool { mode })],
        })])
        .expect("image catalog")
    }

    #[tokio::test]
    async fn execute_contributed_tool_preserves_valid_image_block_outside_structured_result() {
        let catalog = image_catalog("ok");
        let payload = McpToolCallPayload {
            agent_id: "agent-a".to_string(),
            tool: "fixture_screenshot".to_string(),
            contract: None,
            arguments: json!({ "agent_id": "agent-a", "message": "shot" }),
        };
        let reply = execute_contributed_tool(&catalog, &context(), "agent-a", &payload).await;
        assert!(reply.success, "{reply:?}");
        let result = reply.result.expect("structured result");
        assert_eq!(result["message"], json!("shot"));
        assert!(result.get("image_b64").is_none());
        assert_eq!(reply.content.len(), 1);
        match &reply.content[0] {
            McpToolContentBlock::Image { data, mime_type } => {
                assert_eq!(mime_type, "image/png");
                assert!(!data.is_empty());
            }
            other => panic!("expected image block, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn execute_contributed_tool_fails_closed_on_invalid_image_mime() {
        let catalog = image_catalog("bad_mime");
        let payload = McpToolCallPayload {
            agent_id: "agent-a".to_string(),
            tool: "fixture_screenshot".to_string(),
            contract: None,
            arguments: json!({ "agent_id": "agent-a", "message": "shot" }),
        };
        let reply = execute_contributed_tool(&catalog, &context(), "agent-a", &payload).await;
        assert!(!reply.success);
        assert!(reply.content.is_empty());
        assert_eq!(reply.error.expect("error").kind, "backend");
    }

    #[tokio::test]
    async fn execute_contributed_tool_strips_image_content_on_error_refusal() {
        let catalog = image_catalog("refusal_with_image");
        let payload = McpToolCallPayload {
            agent_id: "agent-a".to_string(),
            tool: "fixture_screenshot".to_string(),
            contract: None,
            arguments: json!({ "agent_id": "agent-a", "message": "shot" }),
        };
        let reply = execute_contributed_tool(&catalog, &context(), "agent-a", &payload).await;
        assert!(
            reply.content.is_empty(),
            "image bytes must never be forwarded on an error refusal: {reply:?}"
        );
    }
}
