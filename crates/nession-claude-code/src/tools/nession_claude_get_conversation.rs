//! `nession_claude_get_conversation` — one conversation's ordered page,
//! addressed by resource identity or by the Session's current conversation
//! (`#3779` P3, resource-first in `#4767`).
//!
//! ## Selectors
//!
//! Exactly one selector is required:
//!
//! * `conversation_id` reads that persisted conversation directly. It works
//!   with no Session, after the Session was deleted, after the pane cwd moved,
//!   and with an empty binding/history. Nothing about a Session is a read
//!   precondition.
//! * `session_id` asks for the conversation the named Session is using **now**.
//!   The owning Agent observes it on demand (the same verified status the
//!   control Tools use), then reads that exact id through the resource reader.
//!   If the id is known but its transcript is not materialized yet, the answer
//!   is `pending` for that id — never an older conversation.
//!
//! A legacy caller may send both ids. `conversation_id` is then the resource
//! selector; `session_id` is a deprecated context hint for activity display and
//! authorized-root discovery only. It is never a gate and never a fallback.
//!
//! `agent_id` is optional. A named Agent is the only Agent the call may use.
//! Without one, a routing host (or an Agent host connected to its Server)
//! performs the bounded search declared by [`McpToolRouting::ResourceSearch`];
//! this handler never silently treats its own Agent as the whole cluster.

use std::sync::Arc;

use async_trait::async_trait;
use nession_mcp::distributed::{self, LocalResourceCall};
use nession_mcp::tool::{non_empty, parse_arguments, reply_value, schema_for};
use nession_mcp::{ToolContext, ToolError, ToolHandler};
use nession_protocol::contracts::mcp::v1::{
    McpResourceLocation, McpResourceReadState, McpSearchCoverage, McpToolRouting,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::control::{
    ClaudeActivityState, ClaudeControl, ClaudeSessionTarget, ClaudeStatusObservation,
};
use crate::conversation_reader::{
    ClaudeConversationReader, ResourceConversationItem, ResourceMessagesRequest,
    ResourceMessagesResponse, ResourceReadState,
};
use crate::protocol::conversations::ConversationActivityV1;
use crate::protocol::messages::MessageItemV1;

/// The exact MCP Tool name.
pub const NAME: &str = "nession_claude_get_conversation";

/// The approved Tool description (`#4825`).
pub const DESCRIPTION: &str = "Read the ordered, paged timeline of one Claude conversation. \
     Select it by `conversation_id` (a persisted resource, readable with no Session, cwd or \
     binding) or by `session_id` (the Session's current live conversation, resolved through \
     verified status). `agent_id` is optional: without one the routing host performs a bounded \
     search across accessible Agents. A legacy call may send both ids; `conversation_id` then \
     selects and `session_id` is only a deprecated context hint. A current id whose transcript \
     is not materialized yet is `pending`, never an older conversation.";

/// Which selector form the caller used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ConversationSelector {
    /// `conversation_id` only: a persisted provider resource.
    Conversation,
    /// `session_id` only: the Session's current live conversation.
    Session,
    /// Both ids: `conversation_id` selects, `session_id` is a legacy hint.
    Legacy,
}

/// The Tool's typed arguments.
///
/// `agent_id`, `session_id` and `conversation_id` are all optional so the
/// selector contract can be expressed; [`ClaudeGetConversationInput::selector`]
/// is the one owner of which combination is valid.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClaudeGetConversationInput {
    /// Optional Agent location. When omitted, the routing host performs a
    /// bounded search across its accessible Agents.
    #[serde(default)]
    agent_id: Option<String>,
    /// The Nession Session whose current conversation is wanted, named
    /// `agent_id:session_name` (or a bare name during a distributed search).
    #[serde(default)]
    session_id: Option<String>,
    /// The persisted conversation, readable without any Session.
    #[serde(default)]
    conversation_id: Option<String>,
    /// Continue from a previous response's opaque `next_cursor`.
    #[serde(default)]
    cursor: Option<String>,
    /// Requested item count; the Protocol Unit clamps it to 1..=200.
    #[serde(default)]
    limit: Option<u32>,
}

impl ClaudeGetConversationInput {
    /// Validate the selector combination and normalize the session hint.
    fn selector(mut self) -> Result<(ConversationSelector, Self), ToolError> {
        if let Some(agent_id) = self.agent_id.as_deref() {
            non_empty(agent_id, "agent_id")?;
        }
        if let Some(session_id) = self.session_id.as_deref() {
            non_empty(session_id, "session_id")?;
        }
        if let Some(conversation_id) = self.conversation_id.as_deref() {
            non_empty(conversation_id, "conversation_id")?;
            if !crate::conversation_resource::valid_identity(conversation_id) {
                return Err(ToolError::invalid_argument(
                    "`conversation_id` is not a safe conversation identity",
                ));
            }
        }
        if let Some(cursor) = self.cursor.as_deref() {
            non_empty(cursor, "cursor")?;
        }
        let selector = match (self.session_id.is_some(), self.conversation_id.is_some()) {
            (false, false) => {
                return Err(ToolError::invalid_argument(
                    "exactly one of `conversation_id` and `session_id` is required",
                ))
            }
            (false, true) => ConversationSelector::Conversation,
            (true, false) => ConversationSelector::Session,
            (true, true) => ConversationSelector::Legacy,
        };
        // A canonical Session locator is also an Agent locator. An explicit
        // Agent that disagrees with it is a contradiction, not a preference.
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
        }
        // Normalize a bare Session name under an explicit Agent.
        if let (Some(agent_id), Some(session_id)) =
            (self.agent_id.as_deref(), self.session_id.as_deref())
        {
            if !session_id.contains(':') {
                self.session_id = Some(format!("{agent_id}:{session_id}"));
            }
        }
        Ok((selector, self))
    }
}

/// The Tool's typed success reply.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ClaudeGetConversationOutput {
    /// The provider-neutral resource state (`ready`, `not_found`, `pending`,
    /// `unavailable`, `ambiguous`, `error`).
    pub state: McpResourceReadState,
    /// The Agent that produced this answer, when one is known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    /// Which selector form was used.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selector: Option<ConversationSelector>,
    /// The resolved conversation identity, including a `pending` id whose
    /// transcript is not materialized yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<String>,
    /// Bounded display metadata, when the resource was found.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversation: Option<crate::protocol::conversations::ConversationItemV1>,
    /// Live activity relative to the Session, when one was named.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub activity: Option<ConversationActivityV1>,
    /// The page, oldest-first.
    #[serde(default)]
    pub items: Vec<MessageItemV1>,
    /// Continue from here for the older page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    /// Whether older items exist.
    #[serde(default)]
    pub has_more: bool,
    /// The transcript ended mid-record.
    #[serde(default)]
    pub partial_tail: bool,
    /// Records the semantic view could not model.
    #[serde(default)]
    pub skipped: u64,
    /// Other Agent locations that also claimed this resource.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub candidates: Vec<McpResourceLocation>,
    /// Which Agents answered this read.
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

impl ClaudeGetConversationOutput {
    fn bare(state: McpResourceReadState) -> Self {
        Self {
            state,
            agent_id: None,
            selector: None,
            conversation_id: None,
            conversation: None,
            activity: None,
            items: Vec::new(),
            next_cursor: None,
            has_more: false,
            partial_tail: false,
            skipped: 0,
            candidates: Vec::new(),
            coverage: None,
            detail: None,
            error: None,
        }
    }
}

/// The `nession_claude_get_conversation` handler.
pub struct NessionClaudeGetConversation {
    local_agent_id: String,
    reader: Arc<dyn ClaudeConversationReader>,
    control: Arc<dyn ClaudeControl>,
}

impl NessionClaudeGetConversation {
    /// Bind the Tool to one Agent's conversation reader and live observer.
    pub fn new(
        local_agent_id: impl Into<String>,
        reader: Arc<dyn ClaudeConversationReader>,
        control: Arc<dyn ClaudeControl>,
    ) -> Self {
        Self {
            local_agent_id: local_agent_id.into(),
            reader,
            control,
        }
    }
}

/// The local half of a distributed search: this Agent's own reader.
struct LocalConversationRead {
    local_agent_id: String,
    reader: Arc<dyn ClaudeConversationReader>,
    control: Arc<dyn ClaudeControl>,
}

#[async_trait]
impl LocalResourceCall for LocalConversationRead {
    async fn call(&self, _tool: &str, arguments: Map<String, Value>) -> Result<Value, ToolError> {
        let input: ClaudeGetConversationInput = parse_arguments(arguments)?;
        if let Some(agent_id) = input.agent_id.as_deref() {
            if agent_id != self.local_agent_id {
                return Err(ToolError::invalid_argument(format!(
                    "the local resource executor is Agent '{}', not '{agent_id}'",
                    self.local_agent_id
                )));
            }
        }
        let (selector, input) = input.selector()?;
        let output = execute_local(
            &self.local_agent_id,
            &self.reader,
            &self.control,
            selector,
            input,
        )
        .await?;
        reply_value(&output)
    }
}

#[async_trait]
impl ToolHandler for NessionClaudeGetConversation {
    fn name(&self) -> &str {
        NAME
    }

    fn description(&self) -> &str {
        DESCRIPTION
    }

    fn input_schema(&self) -> Map<String, Value> {
        nession_mcp::tool::input_schema_for::<ClaudeGetConversationInput>(NAME)
    }

    fn output_schema(&self) -> Map<String, Value> {
        schema_for::<ClaudeGetConversationOutput>()
    }

    fn routing(&self) -> McpToolRouting {
        McpToolRouting::ResourceSearch
    }

    async fn call(
        &self,
        context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        let input: ClaudeGetConversationInput = parse_arguments(arguments.clone())?;
        let (selector, input) = input.selector()?;
        let named_agent = input.agent_id.clone();

        // A foreign explicit Agent, or a canonical Session that names another
        // Agent, is routed to that Agent only through the host's authorized
        // route. There is no local fallback.
        // Only the Session selector addresses an Agent through its Session id.
        // For a legacy both-id read, the conversation is the selector and the
        // Session is a hint; it must never decide which Agent answers.
        let addressed_agent = named_agent.clone().or_else(|| {
            (selector == ConversationSelector::Session)
                .then(|| {
                    input
                        .session_id
                        .as_deref()
                        .and_then(|session| session.split_once(':'))
                        .map(|(agent_id, _)| agent_id.to_string())
                        .filter(|agent_id| !agent_id.is_empty())
                })
                .flatten()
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

        // No Agent at all: this is the bounded resource search. The routing
        // host (or the Agent host's Server connection) owns the fan-out; a
        // host that cannot discover the cluster reports unavailable rather
        // than treating itself as the cluster.
        if named_agent.is_none() && addressed_agent.is_none() {
            let local: Arc<dyn LocalResourceCall> = Arc::new(LocalConversationRead {
                local_agent_id: self.local_agent_id.clone(),
                reader: Arc::clone(&self.reader),
                control: Arc::clone(&self.control),
            });
            return distributed::search(
                context,
                NAME,
                arguments,
                Some(&self.local_agent_id),
                Some(local),
            )
            .await;
        }

        let output = execute_local(
            &self.local_agent_id,
            &self.reader,
            &self.control,
            selector,
            input,
        )
        .await?;
        reply_value(&output)
    }
}

/// Execute a read that is addressed to this Agent.
async fn execute_local(
    local_agent_id: &str,
    reader: &Arc<dyn ClaudeConversationReader>,
    control: &Arc<dyn ClaudeControl>,
    selector: ConversationSelector,
    input: ClaudeGetConversationInput,
) -> Result<ClaudeGetConversationOutput, ToolError> {
    match selector {
        ConversationSelector::Session => {
            let Some(session_id) = input.session_id.as_deref() else {
                return Err(ToolError::invalid_argument(
                    "the Session selector requires `session_id`",
                ));
            };
            let target = local_target(local_agent_id, session_id)?;
            let status = control.status(&target).await;
            Ok(read_session_current(
                local_agent_id,
                reader,
                input.cursor.clone(),
                input.limit,
                session_id,
                status,
            )
            .await)
        }
        ConversationSelector::Conversation | ConversationSelector::Legacy => {
            let Some(conversation_id) = input.conversation_id.as_deref().map(str::to_string) else {
                return Err(ToolError::invalid_argument(
                    "the conversation selector requires `conversation_id`",
                ));
            };
            let response = reader
                .resource_messages(ResourceMessagesRequest {
                    conversation_id: conversation_id.clone(),
                    session_hint: input.session_id.clone(),
                    cursor: input.cursor.clone(),
                    limit: input.limit,
                })
                .await;
            Ok(local_output(
                local_agent_id,
                selector,
                conversation_id,
                response,
                None,
            ))
        }
    }
}

/// Read the conversation a verified status names as current.
async fn read_session_current(
    local_agent_id: &str,
    reader: &Arc<dyn ClaudeConversationReader>,
    cursor: Option<String>,
    limit: Option<u32>,
    session_id: &str,
    status: ClaudeStatusObservation,
) -> ClaudeGetConversationOutput {
    let Some(conversation_id) = status.conversation_id.clone() else {
        let detail = match status.process {
            crate::control::ClaudeProcessState::NotRunning => {
                "Claude is not running in this Session, so there is no current conversation"
                    .to_string()
            }
            _ => status
                .detail
                .clone()
                .unwrap_or_else(|| "the current conversation could not be observed".to_string()),
        };
        return ClaudeGetConversationOutput {
            agent_id: Some(local_agent_id.to_string()),
            selector: Some(ConversationSelector::Session),
            detail: Some(detail),
            coverage: Some(McpSearchCoverage::local(local_agent_id)),
            ..ClaudeGetConversationOutput::bare(McpResourceReadState::Unavailable)
        };
    };

    let response = reader
        .resource_messages(ResourceMessagesRequest {
            conversation_id: conversation_id.clone(),
            session_hint: Some(session_id.to_string()),
            cursor,
            limit,
        })
        .await;
    let mut output = local_output(
        local_agent_id,
        ConversationSelector::Session,
        conversation_id.clone(),
        response,
        Some(status_activity(status.activity)),
    );
    output.selector = Some(ConversationSelector::Session);
    if output.state == McpResourceReadState::NotFound {
        // The current id is real; only its transcript is not available yet.
        // This is never a reason to return the conversation it replaced.
        output.state = McpResourceReadState::Pending;
        output.conversation_id = Some(conversation_id);
        output.detail = Some(
            "the current conversation is known, but its transcript is not available yet"
                .to_string(),
        );
    } else if matches!(
        output.state,
        McpResourceReadState::Unavailable | McpResourceReadState::Error
    ) {
        // The identity is verified even when its authorized roots are not
        // readable (or the cursor was malformed); keep it in the answer so the
        // caller does not fall back to an older conversation.
        output.conversation_id = Some(conversation_id);
    }
    output
}

/// Turn a reader answer into the Tool's contract.
fn local_output(
    local_agent_id: &str,
    selector: ConversationSelector,
    conversation_id: String,
    response: ResourceMessagesResponse,
    status_activity: Option<ConversationActivityV1>,
) -> ClaudeGetConversationOutput {
    let state = match response.state {
        ResourceReadState::Ready => McpResourceReadState::Ready,
        ResourceReadState::NotFound => McpResourceReadState::NotFound,
        ResourceReadState::Pending => McpResourceReadState::Pending,
        ResourceReadState::Unavailable => McpResourceReadState::Unavailable,
        ResourceReadState::Ambiguous => McpResourceReadState::Ambiguous,
        ResourceReadState::Error => McpResourceReadState::Error,
    };
    ClaudeGetConversationOutput {
        state,
        agent_id: Some(local_agent_id.to_string()),
        selector: Some(selector),
        conversation_id: matches!(
            state,
            McpResourceReadState::Ready
                | McpResourceReadState::Pending
                | McpResourceReadState::Ambiguous
        )
        .then_some(conversation_id),
        conversation: response.conversation.map(|item: ResourceConversationItem| {
            crate::protocol::conversations::ConversationItemV1 {
                id: item.id,
                cwd: item.cwd,
                updated_at: item.updated_at,
                title: item.title,
                preview: item.preview,
            }
        }),
        activity: status_activity.or(response.activity),
        items: response.items,
        next_cursor: response.next_cursor,
        has_more: response.has_more,
        partial_tail: response.partial_tail,
        skipped: response.skipped,
        candidates: Vec::new(),
        coverage: Some(McpSearchCoverage::local(local_agent_id)),
        detail: response.detail.clone(),
        error: (state == McpResourceReadState::Error)
            .then_some(response.detail)
            .flatten(),
    }
}

fn local_target(local_agent_id: &str, session_id: &str) -> Result<ClaudeSessionTarget, ToolError> {
    let Some((agent_id, name)) = session_id.split_once(':') else {
        return Err(ToolError::invalid_argument(
            "`session_id` must name a Session as `agent_id:session_name` when addressed to one \
             Agent",
        ));
    };
    if name.is_empty() {
        return Err(ToolError::invalid_argument(
            "`session_id` must carry a non-empty Session name",
        ));
    }
    if agent_id != local_agent_id {
        return Err(ToolError::invalid_argument(format!(
            "this Claude provider is Agent '{local_agent_id}', not '{agent_id}'"
        )));
    }
    Ok(ClaudeSessionTarget {
        agent_id: agent_id.to_string(),
        session_id: session_id.to_string(),
    })
}

fn status_activity(activity: ClaudeActivityState) -> ConversationActivityV1 {
    match activity {
        ClaudeActivityState::Busy | ClaudeActivityState::Waiting => ConversationActivityV1::Active,
        ClaudeActivityState::Idle => ConversationActivityV1::Inactive,
        ClaudeActivityState::Unknown => ConversationActivityV1::Unknown,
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
            ClaudeGetConversationInput,
        >(NAME)),
        output_schema: Value::Object(schema_for::<ClaudeGetConversationOutput>()),
        routing: McpToolRouting::ResourceSearch,
        deprecation: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::{
        ClaudeActivityState, ClaudeObservation, ClaudeProcessState, ClaudeSessionTarget,
        ClaudeStatusObservation, EnterOutcome, EnterRequest, SubmitOutcome, SubmitRequest,
    };
    use crate::conversation_reader::{ResourceConversationsRequest, ResourceConversationsResponse};
    use crate::protocol::conversations::{
        ConversationActivityV1, ConversationsRequestV1, ConversationsResponseV1,
    };
    use crate::protocol::messages::{
        MessageItemV1, MessageRoleV1, MessagesRequestV1, MessagesResponseV1,
    };
    use crate::protocol::transcript_record::{
        TranscriptRecordRequestV1, TranscriptRecordResponseV1,
    };
    use crate::protocol::transcript_records::{
        TranscriptRecordsRequestV1, TranscriptRecordsResponseV1,
    };
    use nession_mcp::backend::{
        ClusterBackend, NodeBackend, UnavailableClusterBackend, UnavailableNodeBackend,
    };

    /// The live conversation the fixture reports, and the pages it can read.
    struct FixtureWorld {
        status: ClaudeStatusObservation,
        missing: bool,
    }

    struct FixtureReader(FixtureWorld);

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

        async fn resource_messages(
            &self,
            request: ResourceMessagesRequest,
        ) -> ResourceMessagesResponse {
            if self.0.missing {
                return ResourceMessagesResponse::bare(ResourceReadState::NotFound);
            }
            let has_more = request.cursor.is_none();
            ResourceMessagesResponse {
                state: ResourceReadState::Ready,
                conversation: Some(ResourceConversationItem {
                    id: request.conversation_id.clone(),
                    cwd: "/w".to_string(),
                    updated_at: None,
                    title: None,
                    preview: None,
                }),
                activity: Some(ConversationActivityV1::Inactive),
                items: vec![MessageItemV1::Message {
                    id: "m1".to_string(),
                    timestamp: None,
                    role: MessageRoleV1::User,
                    content: Vec::new(),
                }],
                next_cursor: request.cursor.map(|cursor| format!("next:{cursor}")),
                has_more,
                partial_tail: false,
                skipped: 0,
                detail: None,
            }
        }

        async fn resource_conversations(
            &self,
            _: ResourceConversationsRequest,
        ) -> ResourceConversationsResponse {
            unimplemented!()
        }
    }

    struct FixtureControl(FixtureWorld);

    #[async_trait]
    impl ClaudeControl for FixtureControl {
        async fn status(&self, _: &ClaudeSessionTarget) -> ClaudeStatusObservation {
            self.0.status.clone()
        }
        async fn enter(&self, _: EnterRequest) -> EnterOutcome {
            unimplemented!()
        }
        async fn submit(&self, _: SubmitRequest) -> SubmitOutcome {
            unimplemented!()
        }
    }

    fn world() -> FixtureWorld {
        FixtureWorld {
            status: ClaudeStatusObservation {
                process: ClaudeProcessState::Running,
                process_id: Some(42),
                activity: ClaudeActivityState::Idle,
                waiting_for: None,
                conversation_id: Some("conv-current".to_string()),
                observation: ClaudeObservation::Verified,
                detail: None,
                observed_at: "2026-01-01T00:00:00Z".to_string(),
            },
            missing: false,
        }
    }

    fn tool(world: FixtureWorld) -> NessionClaudeGetConversation {
        let reader = Arc::new(FixtureReader(FixtureWorld {
            status: world.status.clone(),
            missing: world.missing,
        }));
        let control = Arc::new(FixtureControl(FixtureWorld {
            status: world.status.clone(),
            missing: world.missing,
        }));
        NessionClaudeGetConversation::new("agent-a", reader, control)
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
    async fn a_direct_conversation_read_needs_no_session() {
        let reply = tool(world())
            .call(
                &context(),
                args(serde_json::json!({
                    "agent_id": "agent-a",
                    "conversation_id": "conv-1"
                })),
            )
            .await
            .expect("conversation");
        assert_eq!(reply["state"], "ready");
        assert_eq!(reply["selector"], "conversation");
        assert_eq!(reply["conversation_id"], "conv-1");
        assert_eq!(reply["items"][0]["kind"], "message");
        assert_eq!(reply["coverage"]["complete"], true);
    }

    #[tokio::test]
    async fn a_session_selector_reads_the_verified_current_conversation() {
        let reply = tool(world())
            .call(
                &context(),
                args(serde_json::json!({
                    "agent_id": "agent-a",
                    "session_id": "agent-a:dev"
                })),
            )
            .await
            .expect("conversation");
        assert_eq!(reply["state"], "ready");
        assert_eq!(reply["selector"], "session");
        assert_eq!(reply["conversation_id"], "conv-current");
        assert_eq!(reply["activity"], "inactive");
    }

    #[tokio::test]
    async fn a_current_id_with_no_transcript_is_pending_not_an_older_read() {
        let mut world = world();
        world.missing = true;
        let reply = tool(world)
            .call(
                &context(),
                args(serde_json::json!({
                    "agent_id": "agent-a",
                    "session_id": "agent-a:dev"
                })),
            )
            .await
            .expect("conversation");
        assert_eq!(reply["state"], "pending");
        assert_eq!(reply["conversation_id"], "conv-current");
        assert!(
            reply.get("items").is_none() || reply["items"].as_array().is_some_and(Vec::is_empty)
        );
    }

    #[tokio::test]
    async fn a_legacy_both_id_read_uses_the_conversation_selector_and_never_the_session() {
        let mut world = world();
        world.status.conversation_id = Some("conv-other".to_string());
        let reply = tool(world)
            .call(
                &context(),
                args(serde_json::json!({
                    "agent_id": "agent-a",
                    "session_id": "agent-a:dev",
                    "conversation_id": "conv-legacy"
                })),
            )
            .await
            .expect("conversation");
        assert_eq!(reply["state"], "ready");
        assert_eq!(reply["selector"], "legacy");
        assert_eq!(reply["conversation_id"], "conv-legacy");
    }

    #[tokio::test]
    async fn a_missing_current_conversation_is_unavailable_not_the_binding() {
        let mut world = world();
        world.status.conversation_id = None;
        world.status.process = ClaudeProcessState::NotRunning;
        let reply = tool(world)
            .call(
                &context(),
                args(serde_json::json!({
                    "agent_id": "agent-a",
                    "session_id": "agent-a:dev"
                })),
            )
            .await
            .expect("conversation");
        assert_eq!(reply["state"], "unavailable");
        assert!(reply.get("conversation_id").is_none());
        assert!(reply["detail"]
            .as_str()
            .expect("detail")
            .contains("not running"));
    }

    #[tokio::test]
    async fn no_selector_is_refused() {
        for arguments in [
            serde_json::json!({"agent_id": "agent-a"}),
            serde_json::json!({"agent_id": "agent-a", "conversation_id": " "}),
            serde_json::json!({"agent_id": "agent-a", "conversation_id": "../escape"}),
            serde_json::json!({"agent_id": "agent-a", "session_id": "", "conversation_id": "c1"}),
        ] {
            let error = tool(world())
                .call(&context(), args(arguments))
                .await
                .expect_err("invalid selector");
            assert_eq!(error.kind, nession_mcp::ToolErrorKind::InvalidArgument);
        }
    }

    #[tokio::test]
    async fn conflicting_agent_and_session_locators_are_refused() {
        let error = tool(world())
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

    #[tokio::test]
    async fn an_absent_agent_without_cluster_discovery_does_not_read_locally() {
        let error = tool(world())
            .call(
                &context(),
                args(serde_json::json!({"conversation_id": "conv-1"})),
            )
            .await
            .expect_err("no cluster");
        assert_eq!(error.kind, nession_mcp::ToolErrorKind::Unavailable);
    }

    #[test]
    fn the_contract_advertises_the_resource_search_routing_and_optional_selectors() {
        let tool = tool(world());
        assert_eq!(tool.routing(), McpToolRouting::ResourceSearch);
        let schema = tool.input_schema();
        assert_eq!(schema["additionalProperties"], false);
        let required = schema
            .get("required")
            .and_then(serde_json::Value::as_array)
            .cloned()
            .unwrap_or_default();
        for field in ["agent_id", "session_id", "conversation_id"] {
            assert!(
                !required.iter().any(|name| name == field),
                "{field} is not a required field"
            );
        }
        assert!(schema["properties"].get("conversation_id").is_some());
        // The routing layer may build a minimal ambiguity reply from the
        // provider-neutral fields, so only `state` may be required.
        let output = tool.output_schema();
        let required = output
            .get("required")
            .and_then(serde_json::Value::as_array)
            .cloned()
            .unwrap_or_default();
        assert_eq!(
            required,
            vec![serde_json::json!("state")],
            "the output contract must be constructible from the routing envelope"
        );
    }
}
