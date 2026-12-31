//! `nession_claude_list_conversations` — the conversations this capability can
//! see (`#3779` P3, resource-first in `#4767`).
//!
//! ## Two explicit views
//!
//! * No Session: the authorized Claude provider conversations. `cwd` is an
//!   optional exact filter, never the access scope. This is the resource view.
//! * A Session: the documented compatibility filter over the existing
//!   Session-resolution owner (strict-cwd candidates plus this Session's own
//!   reported conversations), with its current binding. It is a filtered view,
//!   not the resource access gate.
//!
//! `agent_id` is optional. A named Agent is the only Agent the call may use.
//! Without one, a routing host (or an Agent host connected to its Server)
//! performs the bounded, source-scoped listing declared by
//! [`McpToolRouting::ResourceList`].

use std::sync::Arc;

use async_trait::async_trait;
use nession_mcp::distributed::{self, LocalResourceCall};
use nession_mcp::tool::{non_empty, parse_arguments, reply_value, schema_for};
use nession_mcp::{ToolContext, ToolError, ToolHandler};
use nession_protocol::contracts::mcp::v1::{
    McpResourceListItem, McpResourceReadState, McpSearchCoverage, McpToolRouting,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::conversation_reader::{
    ClaudeConversationReader, ResourceConversationsRequest, ResourceConversationsResponse,
    ResourceReadState,
};
use crate::protocol::conversations::ConversationBindingV1;

/// The exact MCP Tool name.
pub const NAME: &str = "nession_claude_list_conversations";

/// The approved Tool description (`#4825`).
pub const DESCRIPTION: &str = "List the Claude conversations this capability can read, newest \
     first. Without a Session this is the authorized provider resource list; `cwd` is only an \
     optional exact filter. A `session_id` selects the documented Session-filtered compatibility \
     view (including its current binding). `agent_id` is optional: without one the routing host \
     merges a bounded listing across accessible Agents and reports which Agents answered.";

/// The Tool's typed arguments.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClaudeListConversationsInput {
    /// Optional Agent location. When omitted, the routing host merges a
    /// bounded listing across its accessible Agents.
    #[serde(default)]
    agent_id: Option<String>,
    /// The documented Session-filtered compatibility view, named
    /// `agent_id:session_name` (or a bare name during a distributed search).
    #[serde(default)]
    session_id: Option<String>,
    /// An optional exact cwd filter over the transcript's recorded cwd.
    #[serde(default)]
    cwd: Option<String>,
    /// Continue from a previous response's opaque `next_cursor`.
    #[serde(default)]
    cursor: Option<String>,
    /// Requested item count, clamped to 1..=200.
    #[serde(default)]
    limit: Option<u32>,
}

impl ClaudeListConversationsInput {
    fn validate(mut self) -> Result<Self, ToolError> {
        if let Some(agent_id) = self.agent_id.as_deref() {
            non_empty(agent_id, "agent_id")?;
        }
        if let Some(session_id) = self.session_id.as_deref() {
            non_empty(session_id, "session_id")?;
        }
        if let Some(cwd) = self.cwd.as_deref() {
            non_empty(cwd, "cwd")?;
        }
        if let Some(cursor) = self.cursor.as_deref() {
            non_empty(cursor, "cursor")?;
        }
        if let (Some(agent_id), Some(session_id)) =
            (self.agent_id.as_deref(), self.session_id.as_deref())
        {
            if let Some((session_agent, _)) = session_id.split_once(':') {
                if !session_agent.is_empty() && session_agent != agent_id {
                    return Err(ToolError::invalid_argument(format!(
                        "`agent_id` '{agent_id}' conflicts with the Session's Agent \
                         '{session_agent}'"
                    )));
                }
            }
            if !session_id.contains(':') {
                self.session_id = Some(format!("{agent_id}:{session_id}"));
            }
        }
        Ok(self)
    }
}

/// The Tool's typed success reply.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ClaudeListConversationsOutput {
    /// `ready`, `unavailable` or `error`.
    pub state: McpResourceReadState,
    /// The Agent that produced this answer, when one is known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    /// The Session cwd, only for the Session-filtered compatibility view.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// The page, newest first.
    #[serde(default)]
    pub items: Vec<McpResourceListItem>,
    /// The Session's current binding, only for the compatibility view.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub binding: Option<ConversationBindingV1>,
    /// Continue from here for the next page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    /// Whether more conversations exist beyond this page.
    #[serde(default)]
    pub has_more: bool,
    /// The listing revision this cursor was issued at.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    /// Which Agents answered this listing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coverage: Option<McpSearchCoverage>,
    /// A bounded, path-free reason for a non-ready state.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// The pre-#4767 Unit's error field, retained for clients that read it.
    /// It carries the same sentence as `detail` when `state` is `error`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// The `nession_claude_list_conversations` handler.
pub struct NessionClaudeListConversations {
    local_agent_id: String,
    reader: Arc<dyn ClaudeConversationReader>,
}

impl NessionClaudeListConversations {
    /// Bind the Tool to one Agent's conversation reader.
    pub fn new(
        local_agent_id: impl Into<String>,
        reader: Arc<dyn ClaudeConversationReader>,
    ) -> Self {
        Self {
            local_agent_id: local_agent_id.into(),
            reader,
        }
    }
}

/// The local half of a distributed listing: this Agent's own reader.
struct LocalConversationList {
    local_agent_id: String,
    reader: Arc<dyn ClaudeConversationReader>,
}

#[async_trait]
impl LocalResourceCall for LocalConversationList {
    async fn call(&self, _tool: &str, arguments: Map<String, Value>) -> Result<Value, ToolError> {
        let input: ClaudeListConversationsInput = parse_arguments(arguments)?;
        if let Some(agent_id) = input.agent_id.as_deref() {
            if agent_id != self.local_agent_id {
                return Err(ToolError::invalid_argument(format!(
                    "the local resource executor is Agent '{}', not '{agent_id}'",
                    self.local_agent_id
                )));
            }
        }
        let input = input.validate()?;
        let output = execute_local(&self.local_agent_id, &self.reader, input).await;
        reply_value(&output)
    }
}

#[async_trait]
impl ToolHandler for NessionClaudeListConversations {
    fn name(&self) -> &str {
        NAME
    }

    fn description(&self) -> &str {
        DESCRIPTION
    }

    fn input_schema(&self) -> Map<String, Value> {
        nession_mcp::tool::input_schema_for::<ClaudeListConversationsInput>(NAME)
    }

    fn output_schema(&self) -> Map<String, Value> {
        schema_for::<ClaudeListConversationsOutput>()
    }

    fn routing(&self) -> McpToolRouting {
        McpToolRouting::ResourceList
    }

    async fn call(
        &self,
        context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        let input: ClaudeListConversationsInput = parse_arguments(arguments.clone())?;
        let input = input.validate()?;
        let named_agent = input.agent_id.clone();

        let addressed_agent = named_agent.clone().or_else(|| {
            input
                .session_id
                .as_deref()
                .and_then(|session| session.split_once(':'))
                .map(|(agent_id, _)| agent_id.to_string())
                .filter(|agent_id| !agent_id.is_empty())
        });
        if let Some(agent_id) = addressed_agent.as_deref() {
            if agent_id != self.local_agent_id {
                let mut forwarded = arguments;
                forwarded.insert("agent_id".to_string(), Value::String(agent_id.to_string()));
                if let Some(session) = input.session_id.as_deref() {
                    forwarded.insert(
                        "session_id".to_string(),
                        Value::String(if session.contains(':') {
                            session.to_string()
                        } else {
                            format!("{agent_id}:{session}")
                        }),
                    );
                }
                return context
                    .node
                    .call_extension_tool(agent_id, NAME, forwarded)
                    .await;
            }
        }

        if named_agent.is_none() && addressed_agent.is_none() {
            let local: Arc<dyn LocalResourceCall> = Arc::new(LocalConversationList {
                local_agent_id: self.local_agent_id.clone(),
                reader: Arc::clone(&self.reader),
            });
            return distributed::list(
                context,
                NAME,
                arguments,
                Some(&self.local_agent_id),
                Some(local),
            )
            .await;
        }

        let output = execute_local(&self.local_agent_id, &self.reader, input).await;
        reply_value(&output)
    }
}

async fn execute_local(
    local_agent_id: &str,
    reader: &Arc<dyn ClaudeConversationReader>,
    input: ClaudeListConversationsInput,
) -> ClaudeListConversationsOutput {
    let response = reader
        .resource_conversations(ResourceConversationsRequest {
            session_hint: input.session_id,
            cwd: input.cwd,
            cursor: input.cursor,
            limit: input.limit,
        })
        .await;
    output_from(local_agent_id, response)
}

fn output_from(
    local_agent_id: &str,
    response: ResourceConversationsResponse,
) -> ClaudeListConversationsOutput {
    let state = match response.state {
        ResourceReadState::Ready => McpResourceReadState::Ready,
        ResourceReadState::NotFound => McpResourceReadState::NotFound,
        ResourceReadState::Pending => McpResourceReadState::Pending,
        ResourceReadState::Unavailable => McpResourceReadState::Unavailable,
        ResourceReadState::Ambiguous => McpResourceReadState::Ambiguous,
        ResourceReadState::Error => McpResourceReadState::Error,
    };
    ClaudeListConversationsOutput {
        state,
        agent_id: Some(local_agent_id.to_string()),
        cwd: response.cwd,
        items: response
            .items
            .into_iter()
            .map(|item| McpResourceListItem {
                agent_id: local_agent_id.to_string(),
                resource_id: item.id,
                cwd: item.cwd,
                updated_at: item.updated_at,
                title: item.title,
                preview: item.preview,
            })
            .collect(),
        binding: response.binding,
        next_cursor: response.next_cursor,
        has_more: response.has_more,
        revision: response.revision,
        coverage: Some(McpSearchCoverage::local(local_agent_id)),
        detail: response.detail.clone(),
        error: (state == McpResourceReadState::Error)
            .then_some(response.detail)
            .flatten(),
    }
}

/// The approved descriptor, derived from the same constants and schemas the
/// handler publishes (`#4825`).
pub fn descriptor(provider: &str) -> nession_protocol::contracts::mcp::v1::McpToolDescriptor {
    nession_protocol::contracts::mcp::v1::McpToolDescriptor {
        name: NAME.to_string(),
        provider: provider.to_string(),
        description: DESCRIPTION.to_string(),
        input_schema: Value::Object(nession_mcp::tool::input_schema_for::<
            ClaudeListConversationsInput,
        >(NAME)),
        output_schema: Value::Object(schema_for::<ClaudeListConversationsOutput>()),
        routing: McpToolRouting::ResourceList,
        deprecation: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation_reader::{
        ResourceConversationItem, ResourceMessagesRequest, ResourceMessagesResponse,
    };
    use crate::protocol::conversations::{
        ConversationActivityV1, ConversationsRequestV1, ConversationsResponseV1,
    };
    use crate::protocol::messages::{MessagesRequestV1, MessagesResponseV1};
    use crate::protocol::transcript_record::{
        TranscriptRecordRequestV1, TranscriptRecordResponseV1,
    };
    use crate::protocol::transcript_records::{
        TranscriptRecordsRequestV1, TranscriptRecordsResponseV1,
    };
    use nession_mcp::backend::{
        ClusterBackend, NodeBackend, UnavailableClusterBackend, UnavailableNodeBackend,
    };

    struct FixtureReader {
        resource_items: Vec<ResourceConversationItem>,
        session_items: Option<Vec<ResourceConversationItem>>,
        binding: Option<ConversationBindingV1>,
    }

    #[async_trait]
    impl ClaudeConversationReader for FixtureReader {
        async fn conversations(&self, _: ConversationsRequestV1) -> ConversationsResponseV1 {
            unimplemented!()
        }
        async fn messages(&self, _: MessagesRequestV1) -> MessagesResponseV1 {
            unimplemented!()
        }
        async fn transcript_records(
            &self,
            _: TranscriptRecordsRequestV1,
        ) -> TranscriptRecordsResponseV1 {
            unimplemented!()
        }
        async fn transcript_record(
            &self,
            _: TranscriptRecordRequestV1,
        ) -> TranscriptRecordResponseV1 {
            unimplemented!()
        }
        async fn resource_messages(&self, _: ResourceMessagesRequest) -> ResourceMessagesResponse {
            unimplemented!()
        }
        async fn resource_conversations(
            &self,
            request: ResourceConversationsRequest,
        ) -> ResourceConversationsResponse {
            let items = match (request.session_hint.is_some(), &self.session_items) {
                (true, Some(items)) => items.clone(),
                (true, None) => {
                    return ResourceConversationsResponse::bare(ResourceReadState::Unavailable)
                }
                (false, _) => self.resource_items.clone(),
            };
            let filtered: Vec<ResourceConversationItem> = items
                .into_iter()
                .filter(|item| request.cwd.as_deref().is_none_or(|cwd| item.cwd == cwd))
                .collect();
            ResourceConversationsResponse {
                state: ResourceReadState::Ready,
                cwd: request.session_hint.as_ref().map(|_| "/w".to_string()),
                binding: self.binding.clone(),
                items: filtered,
                next_cursor: None,
                has_more: false,
                revision: Some("r1".to_string()),
                detail: None,
            }
        }
    }

    fn item(id: &str, cwd: &str) -> ResourceConversationItem {
        ResourceConversationItem {
            id: id.to_string(),
            cwd: cwd.to_string(),
            updated_at: Some("2026-01-01T00:00:00Z".to_string()),
            title: None,
            preview: None,
        }
    }

    fn tool(reader: FixtureReader) -> NessionClaudeListConversations {
        NessionClaudeListConversations::new("agent-a", Arc::new(reader))
    }

    fn context() -> ToolContext {
        let cluster: Arc<dyn ClusterBackend> =
            Arc::new(UnavailableClusterBackend::new("no server"));
        let node: Arc<dyn NodeBackend> = Arc::new(UnavailableNodeBackend::new("no agent"));
        ToolContext::new(cluster, node)
    }

    fn args(value: Value) -> Map<String, Value> {
        value.as_object().expect("object").clone()
    }

    #[tokio::test]
    async fn the_resource_view_needs_no_session_and_stamps_the_agent() {
        let reply = tool(FixtureReader {
            resource_items: vec![item("c1", "/w"), item("c2", "/other")],
            session_items: None,
            binding: None,
        })
        .call(&context(), args(serde_json::json!({"agent_id": "agent-a"})))
        .await
        .expect("list");
        assert_eq!(reply["state"], "ready");
        assert_eq!(reply["items"][0]["agent_id"], "agent-a");
        assert_eq!(reply["items"][0]["resource_id"], "c1");
    }

    #[tokio::test]
    async fn cwd_is_only_an_optional_filter() {
        let reply = tool(FixtureReader {
            resource_items: vec![item("c1", "/w"), item("c2", "/other")],
            session_items: None,
            binding: None,
        })
        .call(
            &context(),
            args(serde_json::json!({"agent_id": "agent-a", "cwd": "/other"})),
        )
        .await
        .expect("list");
        assert_eq!(reply["items"].as_array().expect("items").len(), 1);
        assert_eq!(reply["items"][0]["resource_id"], "c2");
    }

    #[tokio::test]
    async fn the_session_view_is_a_documented_filtered_view() {
        let reply = tool(FixtureReader {
            resource_items: vec![],
            session_items: Some(vec![item("c1", "/w")]),
            binding: Some(ConversationBindingV1 {
                conversation_id: "c1".to_string(),
                activity: ConversationActivityV1::Active,
            }),
        })
        .call(
            &context(),
            args(serde_json::json!({
                "agent_id": "agent-a",
                "session_id": "agent-a:dev"
            })),
        )
        .await
        .expect("list");
        assert_eq!(reply["state"], "ready");
        assert_eq!(reply["cwd"], "/w");
        assert_eq!(reply["binding"]["conversation_id"], "c1");
    }

    #[tokio::test]
    async fn a_bare_session_name_with_an_agent_is_normalized() {
        let reply = tool(FixtureReader {
            resource_items: vec![],
            session_items: Some(vec![item("c1", "/w")]),
            binding: None,
        })
        .call(
            &context(),
            args(serde_json::json!({"agent_id": "agent-a", "session_id": "dev"})),
        )
        .await
        .expect("list");
        assert_eq!(reply["state"], "ready");
    }

    #[tokio::test]
    async fn no_agent_uses_the_distributed_listing_and_never_the_local_reader() {
        let error = tool(FixtureReader {
            resource_items: vec![item("c1", "/w")],
            session_items: None,
            binding: None,
        })
        .call(&context(), args(serde_json::json!({})))
        .await
        .expect_err("no cluster");
        assert_eq!(error.kind, nession_mcp::ToolErrorKind::Unavailable);
    }

    #[tokio::test]
    async fn conflicting_agent_and_session_locators_are_refused() {
        let error = tool(FixtureReader {
            resource_items: vec![],
            session_items: None,
            binding: None,
        })
        .call(
            &context(),
            args(serde_json::json!({
                "agent_id": "agent-b",
                "session_id": "agent-a:dev"
            })),
        )
        .await
        .expect_err("conflict");
        assert_eq!(error.kind, nession_mcp::ToolErrorKind::InvalidArgument);
    }

    #[test]
    fn the_contract_is_a_resource_list_with_optional_agent_and_session() {
        let tool = tool(FixtureReader {
            resource_items: vec![],
            session_items: None,
            binding: None,
        });
        assert_eq!(tool.routing(), McpToolRouting::ResourceList);
        let schema = tool.input_schema();
        assert_eq!(schema["additionalProperties"], false);
        let required = schema
            .get("required")
            .and_then(serde_json::Value::as_array)
            .cloned()
            .unwrap_or_default();
        for field in ["agent_id", "session_id", "cwd"] {
            assert!(!required.iter().any(|name| name == field), "{field}");
        }
        assert!(schema["properties"].get("cursor").is_some());
        let output = tool.output_schema();
        let required = output
            .get("required")
            .and_then(serde_json::Value::as_array)
            .cloned()
            .unwrap_or_default();
        assert_eq!(
            required,
            vec![serde_json::json!("state")],
            "the distributed list merge must be constructible from the routing envelope"
        );
    }
}
