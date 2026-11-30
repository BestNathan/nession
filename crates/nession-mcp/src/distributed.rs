//! Bounded, Agent-coordinated resource search and listing (`#4767`).
//!
//! A contributed Tool whose descriptor declares [`McpToolRouting::ResourceSearch`]
//! or [`McpToolRouting::ResourceList`] may be called without `agent_id`. The
//! routing host then owns discovery and aggregation:
//!
//! * it asks the Server (or the standalone host's Server connection) for the
//!   registry view;
//! * it fans out to an explicitly bounded set of online Agents with a
//!   per-Agent timeout, a global deadline and a concurrency bound;
//! * it merges only the provider-neutral envelope fields defined in
//!   [`nession_protocol::contracts::mcp::v1`] — the semantic reply body is
//!   carried verbatim and never re-interpreted here.
//!
//! The owning Agent remains the sole reader and authorization boundary. A
//! routing host that cannot discover the cluster reports `unavailable`; it
//! never silently treats the local Agent (or an empty registry) as the whole
//! cluster. When one candidate Agent cannot answer, the outcome is incomplete
//! coverage, not an authoritative `not_found`.
//!
//! The explicit-Agent paths never reach this module: a named `agent_id` is
//! routed to exactly that Agent, with no fallback.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use nession_protocol::contracts::mcp::v1::{
    McpResourceListItem, McpResourceLocation, McpResourceReadState, McpSearchCoverage,
};
use serde_json::{Map, Value};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::backend::NodeBackend;
use crate::error::ToolError;
use crate::tool::ToolContext;

/// Most Agents one distributed search or listing visits.
///
/// The registry is unbounded in principle; one MCP request is not. The bound is
/// deliberately below the registry's normal size, and a larger cluster is an
/// explicit refusal rather than a silently truncated search.
pub const MAX_SEARCH_AGENTS: usize = 32;

/// How many Agent calls one fan-out may have in flight.
///
/// Each call is a local control-plane broker round trip, not a model call; eight
/// keeps a 32-Agent search inside a few seconds while bounding the Server's
/// outbound work per client request.
pub const SEARCH_CONCURRENCY: usize = 8;

/// Bound on one Agent's contribution to a fan-out.
///
/// A slow Agent must not consume the endpoint's whole tool deadline; its
/// outcome is one unavailable candidate, and the merged answer says so.
pub const AGENT_SEARCH_TIMEOUT: Duration = Duration::from_secs(5);

/// Bound on the whole fan-out, including queueing behind the concurrency bound.
pub const SEARCH_DEADLINE: Duration = Duration::from_secs(15);

/// The composite listing cursor's schema version.
const LIST_CURSOR_VERSION: u32 = 1;

/// A local Agent callback for an Agent-hosted endpoint.
///
/// An Agent-embedded MCP host executes its own Agent through the owning
/// provider, not through a remote `NodeBackend`; the callback lets the same
/// aggregation code include the local Agent without inventing a local routing
/// backend or a second semantics owner.
#[async_trait]
pub trait LocalResourceCall: Send + Sync {
    /// Execute one Tool for this host's own Agent.
    async fn call(&self, tool: &str, arguments: Map<String, Value>) -> Result<Value, ToolError>;
}

/// One candidate Agent's answer.
struct AgentOutcome {
    agent_id: String,
    reply: Result<Value, ToolError>,
}

/// The provider-neutral fields a search reply must carry.
#[derive(serde::Deserialize)]
struct SearchReplyView {
    state: McpResourceReadState,
}

/// The provider-neutral fields a list reply must carry.
#[derive(serde::Deserialize)]
struct ListReplyView {
    state: McpResourceReadState,
    #[serde(default)]
    items: Vec<McpResourceListItem>,
    #[serde(default)]
    next_cursor: Option<String>,
    #[serde(default)]
    has_more: bool,
    #[serde(default)]
    revision: Option<String>,
    /// The provider's bounded reason (e.g. `listing_changed`).
    #[serde(default)]
    detail: Option<String>,
}

impl ListReplyView {
    fn from_value(value: Value) -> Result<Self, ToolError> {
        serde_json::from_value(value).map_err(|error| {
            ToolError::backend(format!(
                "a resource-list reply does not match the routed contract: {error}"
            ))
        })
    }
}

/// One Agent's pinned position in a distributed listing.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct AgentPageCursor {
    agent_id: String,
    /// The Agent's own opaque page cursor; `None` is its newest page.
    #[serde(default)]
    page_cursor: Option<String>,
    /// The page size this cursor was issued at.
    page_limit: u32,
    /// Items the Agent returned for that page on the last fetch.
    #[serde(default)]
    page_len: usize,
    /// How many of that page's items the caller has already received.
    #[serde(default)]
    consumed: usize,
    /// The Agent's listing revision when this page was issued.
    #[serde(default)]
    revision: Option<String>,
    /// Whether the Agent's current page has a successor.
    #[serde(default)]
    page_has_more: bool,
    /// The Agent's successor page cursor, when it has one.
    #[serde(default)]
    page_next_cursor: Option<String>,
    /// Whether this Agent has no further pages.
    #[serde(default)]
    done: bool,
}

/// The opaque distributed listing cursor.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct ListCursor {
    version: u32,
    /// The query this cursor belongs to (tool + filter + page size).
    query: String,
    agents: Vec<AgentPageCursor>,
}

/// The routing context one call may use.
struct FanoutContext {
    cluster: Arc<dyn crate::backend::ClusterBackend>,
    node: Arc<dyn NodeBackend>,
    local_agent: Option<String>,
    local: Option<Arc<dyn LocalResourceCall>>,
}

impl FanoutContext {
    fn from_tool_context(
        context: &ToolContext,
        local_agent: Option<&str>,
        local: Option<Arc<dyn LocalResourceCall>>,
    ) -> Self {
        Self {
            cluster: Arc::clone(&context.cluster),
            node: Arc::clone(&context.node),
            local_agent: local_agent.map(str::to_owned),
            local,
        }
    }

    /// Execute one Tool on one Agent, using the local callback when it is this
    /// host's own Agent.
    async fn call_on(
        &self,
        agent_id: &str,
        tool: &str,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        if self.local_agent.as_deref() == Some(agent_id) {
            let Some(local) = &self.local else {
                return Err(ToolError::unavailable(
                    "this MCP host has no local executor for its own Agent",
                ));
            };
            return local.call(tool, arguments).await;
        }
        self.node
            .call_extension_tool(agent_id, tool, arguments)
            .await
    }

    /// The bounded candidate set, with this host's own Agent included even
    /// before the registry has observed it.
    ///
    /// Offline and degraded Agents are **candidates too**: excluding them
    /// would turn their silence into an authoritative `not_found`. They are
    /// ordered after online Agents, and their failed calls become unavailable
    /// coverage. A different-Agent copy is never silently assumed absent.
    async fn candidates(&self) -> Result<Vec<String>, ToolError> {
        let listed = self.cluster.list_agents().await.map_err(|error| {
            ToolError::unavailable(format!(
                "cluster discovery is unavailable, so a search without `agent_id` cannot name \
                 its Agents: {}",
                error.message
            ))
        })?;
        let mut by_agent: BTreeMap<String, u8> = BTreeMap::new();
        for agent in listed.agents {
            let rank = match agent.status.as_str() {
                "online" => 0,
                "degraded" => 1,
                "offline" => 2,
                _ => 3,
            };
            by_agent
                .entry(agent.agent_id)
                .and_modify(|current| *current = (*current).min(rank))
                .or_insert(rank);
        }
        if let Some(local) = &self.local_agent {
            by_agent.entry(local.clone()).or_insert(0);
        }
        let mut ranked: Vec<(u8, String)> = by_agent
            .into_iter()
            .map(|(agent_id, rank)| (rank, agent_id))
            .collect();
        ranked.sort();
        if ranked.is_empty() {
            return Err(ToolError::unavailable(
                "cluster discovery found no Agent to search",
            ));
        }
        if ranked.len() > MAX_SEARCH_AGENTS {
            return Err(ToolError::unavailable(format!(
                "cluster discovery found {} Agents; one bounded search covers at most {}",
                ranked.len(),
                MAX_SEARCH_AGENTS
            )));
        }
        Ok(ranked.into_iter().map(|(_, agent)| agent).collect())
    }
}

/// Run the fan-out with a concurrency bound, per-Agent timeout and global
/// deadline. Every completed task yields one outcome; a task aborted by the
/// deadline or a panic yields none, and the caller's missing-outcome pass
/// reports that candidate as unavailable instead of dropping it.
async fn fan_out(
    fanout: Arc<FanoutContext>,
    tool: String,
    agents: Vec<String>,
    arguments: Map<String, Value>,
) -> Vec<AgentOutcome> {
    let permits = Arc::new(Semaphore::new(SEARCH_CONCURRENCY));
    let mut tasks = JoinSet::new();
    for agent_id in agents {
        let fanout = Arc::clone(&fanout);
        let permits = Arc::clone(&permits);
        let tool = tool.clone();
        let mut call_arguments = arguments.clone();
        call_arguments.insert("agent_id".to_string(), Value::String(agent_id.clone()));
        prefix_session(&agent_id, &mut call_arguments);
        tasks.spawn(async move {
            let _permit = match permits.acquire_owned().await {
                Ok(permit) => permit,
                Err(_) => {
                    return AgentOutcome {
                        agent_id,
                        reply: Err(ToolError::unavailable(
                            "the search fan-out closed before this Agent was visited",
                        )),
                    }
                }
            };
            let reply = tokio::time::timeout(
                AGENT_SEARCH_TIMEOUT,
                fanout.call_on(&agent_id, &tool, call_arguments),
            )
            .await
            .unwrap_or_else(|_| {
                Err(ToolError::timeout(format!(
                    "Agent '{agent_id}' did not answer within {}s",
                    AGENT_SEARCH_TIMEOUT.as_secs()
                )))
            });
            AgentOutcome { agent_id, reply }
        });
    }

    let mut outcomes = Vec::new();
    let deadline = tokio::time::Instant::now() + SEARCH_DEADLINE;
    while !tasks.is_empty() {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            tasks.abort_all();
            break;
        }
        match tokio::time::timeout(remaining, tasks.join_next()).await {
            Ok(Some(Ok(outcome))) => outcomes.push(outcome),
            Ok(Some(Err(_))) => {
                // A panic or abort in one task is that Agent's missing answer.
                // The candidate that produced no outcome is marked unavailable
                // by the caller's missing-outcome pass; inventing an empty
                // Agent id here would leak into the coverage list.
            }
            Ok(None) => break,
            Err(_) => {
                tasks.abort_all();
                break;
            }
        }
    }
    while let Some(joined) = tasks.join_next().await {
        if let Ok(outcome) = joined {
            outcomes.push(outcome);
        }
    }
    outcomes
}

/// Resolve one resource identity across the bounded Agent set (`#4767`).
///
/// `arguments` is the caller's original Tool argument object. Every fan-out
/// call receives an explicit `agent_id`; the owning Agent therefore never has
/// to infer one. The merger never inspects a semantic body beyond `state`.
pub async fn search(
    context: &ToolContext,
    tool: &str,
    arguments: Map<String, Value>,
    local_agent: Option<&str>,
    local: Option<Arc<dyn LocalResourceCall>>,
) -> Result<Value, ToolError> {
    let fanout = Arc::new(FanoutContext::from_tool_context(
        context,
        local_agent,
        local,
    ));
    let agents = fanout.candidates().await?;
    let outcomes = fan_out(
        Arc::clone(&fanout),
        tool.to_string(),
        agents.clone(),
        arguments.clone(),
    )
    .await;

    let answered: BTreeMap<&str, ()> = outcomes
        .iter()
        .map(|outcome| (outcome.agent_id.as_str(), ()))
        .collect();
    let mut found: Vec<(String, Value)> = Vec::new();
    let mut not_found: Option<Value> = None;
    let mut searched = Vec::new();
    let mut unavailable: Vec<String> = agents
        .iter()
        .filter(|agent_id| !answered.contains_key(agent_id.as_str()))
        .cloned()
        .collect();
    drop(answered);
    for outcome in outcomes {
        match outcome.reply {
            Ok(reply) => match serde_json::from_value::<SearchReplyView>(reply.clone()) {
                Ok(view) => match view.state {
                    McpResourceReadState::Ready
                    | McpResourceReadState::Pending
                    | McpResourceReadState::Ambiguous => {
                        searched.push(outcome.agent_id.clone());
                        found.push((outcome.agent_id, reply));
                    }
                    McpResourceReadState::NotFound => {
                        searched.push(outcome.agent_id.clone());
                        if not_found.is_none() {
                            not_found = Some(reply);
                        }
                    }
                    McpResourceReadState::Unavailable | McpResourceReadState::Error => {
                        unavailable.push(outcome.agent_id);
                    }
                },
                Err(_) => unavailable.push(outcome.agent_id),
            },
            Err(error) => match error.kind {
                // The routing host only calls Agents whose manifest advertises
                // the Tool. A `not_found` at this boundary is "this Agent does
                // not advertise it", not a resource absence; the Tool's own
                // absence answer is a successful `state: not_found`.
                crate::ToolErrorKind::NotFound => {}
                // The owning Tool rejected the arguments. That is the caller's
                // error, not an Agent coverage gap; surface the owner's
                // refusal instead of an "incomplete search" sentence.
                crate::ToolErrorKind::InvalidArgument => return Err(error),
                _ => unavailable.push(outcome.agent_id),
            },
        }
    }

    searched.sort();
    searched.dedup();
    unavailable.sort();
    unavailable.dedup();
    let coverage = McpSearchCoverage::new(searched, unavailable);
    if found.len() > 1 {
        found.sort_by(|left, right| left.0.cmp(&right.0));
        let resource_id = arguments
            .get("conversation_id")
            .or_else(|| arguments.get("session_id"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let candidates: Vec<McpResourceLocation> = found
            .iter()
            .map(|(agent_id, _)| McpResourceLocation::new(agent_id.clone(), resource_id.clone()))
            .collect();
        return Ok(serde_json::json!({
            "state": McpResourceReadState::Ambiguous,
            "candidates": candidates,
            "coverage": coverage,
        }));
    }
    if let Some((_, reply)) = found.pop() {
        return with_coverage(reply, coverage);
    }
    if !coverage.complete {
        return Err(ToolError::unavailable(format!(
            "no online Agent answered with this resource, and {} Agent(s) could not be searched \
             ({}); this is an incomplete search, not a confirmed absence",
            coverage.unavailable_agents.len(),
            coverage.unavailable_agents.join(", ")
        )));
    }
    match not_found {
        Some(reply) => with_coverage(reply, coverage),
        None => Err(ToolError::unavailable(format!(
            "no online Agent advertises the `{tool}` resource read"
        ))),
    }
}

/// Insert the routing coverage into a provider reply object.
fn with_coverage(mut reply: Value, coverage: McpSearchCoverage) -> Result<Value, ToolError> {
    let Some(object) = reply.as_object_mut() else {
        return Err(ToolError::backend(
            "a resource read answered with a non-object reply",
        ));
    };
    object.insert(
        "coverage".to_string(),
        serde_json::to_value(coverage).map_err(|error| {
            ToolError::backend(format!("coverage is not serializable: {error}"))
        })?,
    );
    Ok(reply)
}

/// Merge bounded per-Agent pages into one stable listing (`#4767`).
pub async fn list(
    context: &ToolContext,
    tool: &str,
    arguments: Map<String, Value>,
    local_agent: Option<&str>,
    local: Option<Arc<dyn LocalResourceCall>>,
) -> Result<Value, ToolError> {
    let fanout = Arc::new(FanoutContext::from_tool_context(
        context,
        local_agent,
        local,
    ));
    let limit = arguments
        .get("limit")
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
        .unwrap_or(50)
        .clamp(1, 200);
    let query = query_hash(tool, &arguments, limit);
    let session_filtered = arguments
        .get("session_id")
        .and_then(Value::as_str)
        .is_some_and(|session| !session.trim().is_empty());

    let mut cursor = match arguments.get("cursor").and_then(Value::as_str) {
        Some(raw) => decode_list_cursor(raw, &query)?,
        None => ListCursor {
            version: LIST_CURSOR_VERSION,
            query: query.clone(),
            agents: Vec::new(),
        },
    };
    if cursor.version != LIST_CURSOR_VERSION {
        return Err(ToolError::invalid_argument(
            "the listing cursor was issued by an unsupported contract version",
        ));
    }

    // The cursor pins the Agent scope: a later registry change must not slide
    // items across an already-consumed boundary.
    let agents = if cursor.agents.is_empty() {
        fanout.candidates().await?
    } else {
        cursor
            .agents
            .iter()
            .map(|agent| agent.agent_id.clone())
            .collect()
    };

    let mut by_agent: BTreeMap<String, AgentPageCursor> = cursor
        .agents
        .drain(..)
        .map(|agent| (agent.agent_id.clone(), agent))
        .collect();
    let mut calls = Vec::new();
    let mut called_agents = Vec::new();
    for agent_id in &agents {
        let entry = by_agent
            .entry(agent_id.clone())
            .or_insert_with(|| AgentPageCursor {
                agent_id: agent_id.clone(),
                page_cursor: None,
                page_limit: limit,
                page_len: 0,
                consumed: 0,
                revision: None,
                page_has_more: false,
                page_next_cursor: None,
                done: false,
            });
        if entry.done {
            continue;
        }
        let mut arguments = arguments.clone();
        arguments.remove("cursor");
        arguments.remove("limit");
        arguments.insert("agent_id".to_string(), Value::String(agent_id.clone()));
        arguments.insert("limit".to_string(), Value::from(entry.page_limit));
        prefix_session(agent_id, &mut arguments);
        if let Some(page_cursor) = &entry.page_cursor {
            arguments.insert("cursor".to_string(), Value::String(page_cursor.clone()));
        }
        called_agents.push(agent_id.clone());
        calls.push((agent_id.clone(), arguments));
    }

    let mut outcomes = Vec::new();
    let permits = Arc::new(Semaphore::new(SEARCH_CONCURRENCY));
    let mut tasks = JoinSet::new();
    for (agent_id, arguments) in calls {
        let fanout = Arc::clone(&fanout);
        let permits = Arc::clone(&permits);
        let tool = tool.to_string();
        tasks.spawn(async move {
            let _permit = match permits.acquire_owned().await {
                Ok(permit) => permit,
                Err(_) => {
                    return (
                        agent_id,
                        Err(ToolError::unavailable(
                            "the listing fan-out closed before this Agent was visited",
                        )),
                    )
                }
            };
            let reply = tokio::time::timeout(
                AGENT_SEARCH_TIMEOUT,
                fanout.call_on(&agent_id, &tool, arguments),
            )
            .await
            .unwrap_or_else(|_| {
                Err(ToolError::timeout(format!(
                    "Agent '{agent_id}' did not answer within {}s",
                    AGENT_SEARCH_TIMEOUT.as_secs()
                )))
            });
            (agent_id, reply)
        });
    }
    let deadline = tokio::time::Instant::now() + SEARCH_DEADLINE;
    while !tasks.is_empty() {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            tasks.abort_all();
            break;
        }
        match tokio::time::timeout(remaining, tasks.join_next()).await {
            Ok(Some(Ok(outcome))) => outcomes.push(outcome),
            Ok(Some(Err(_))) => {}
            Ok(None) => break,
            Err(_) => {
                tasks.abort_all();
                break;
            }
        }
    }
    while let Some(joined) = tasks.join_next().await {
        if let Ok(outcome) = joined {
            outcomes.push(outcome);
        }
    }

    let answered: BTreeMap<&str, ()> = outcomes
        .iter()
        .map(|(agent_id, _)| (agent_id.as_str(), ()))
        .collect();
    let mut incomplete_calls = 0usize;
    let mut available: Vec<McpResourceListItem> = Vec::new();
    let mut searched = Vec::new();
    // Agents whose page could not be trusted (or was never answered) stay in
    // the cursor and are retried on the next page; they must not be advanced
    // to `done` by the empty-page normalization below.
    let mut retry_agents = BTreeSet::new();
    let mut unavailable: Vec<String> = called_agents
        .into_iter()
        .filter(|agent_id| {
            let missing = !answered.contains_key(agent_id.as_str());
            if missing {
                incomplete_calls += 1;
                retry_agents.insert(agent_id.clone());
            }
            missing
        })
        .collect();
    drop(answered);
    for (agent_id, reply) in outcomes {
        let Some(entry) = by_agent.get_mut(&agent_id) else {
            continue;
        };
        match reply {
            Ok(reply) => {
                let view = match ListReplyView::from_value(reply) {
                    Ok(view) => view,
                    Err(_) => {
                        retry_agents.insert(agent_id.clone());
                        unavailable.push(agent_id);
                        continue;
                    }
                };
                if view.state == McpResourceReadState::Error {
                    if view.detail.as_deref() == Some("listing_changed") {
                        return Err(ToolError::conflict(format!(
                            "the listing changed on Agent '{agent_id}' between pages; restart the \
                             listing"
                        )));
                    }
                    retry_agents.insert(agent_id.clone());
                    unavailable.push(agent_id);
                    continue;
                }
                if view.state == McpResourceReadState::Unavailable {
                    if session_filtered {
                        // A Session-filtered Agent answered "this Session is
                        // not observable here"; that is a terminal page for
                        // this Agent, not an Agent that failed to answer.
                        // Keep it in the coverage gap but never promise a
                        // continuation that cannot change.
                        retry_agents.remove(&agent_id);
                        entry.done = true;
                        unavailable.push(agent_id);
                    } else {
                        retry_agents.insert(agent_id.clone());
                        unavailable.push(agent_id);
                    }
                    continue;
                }
                if view.has_more && view.next_cursor.is_none() {
                    // A page that claims more but cannot be continued is a
                    // contract violation; never silently treat it as the end.
                    retry_agents.insert(agent_id.clone());
                    unavailable.push(agent_id);
                    continue;
                }
                if entry.revision.is_some() && entry.revision != view.revision {
                    return Err(ToolError::conflict(format!(
                        "the listing changed on Agent '{agent_id}' between pages; restart the \
                         listing"
                    )));
                }
                if entry.revision.is_none() {
                    entry.revision = view.revision;
                }
                let page_len = view.items.len();
                if entry.consumed > page_len {
                    return Err(ToolError::conflict(format!(
                        "Agent '{agent_id}' returned fewer items than this cursor already \
                         consumed; restart the listing"
                    )));
                }
                // Normalize the provider page to the merge order before the
                // positional `consumed` skip. A provider is free to sort its
                // own page differently (the Session view historically did);
                // the cursor must not then skip the wrong row or repeat one.
                let mut page_items = view.items;
                sort_items(&mut page_items);
                entry.page_len = page_len;
                entry.page_has_more = view.has_more;
                entry.page_next_cursor = view.next_cursor;
                searched.push(agent_id.clone());
                for item in page_items.into_iter().skip(entry.consumed) {
                    // The routing Agent is the authority on which Agent
                    // answered; a page cannot relabel its rows as another
                    // Agent's and evade the source-scoped cursor accounting.
                    let mut item = item;
                    item.agent_id = agent_id.clone();
                    available.push(item);
                }
            }
            Err(error) => match error.kind {
                crate::ToolErrorKind::NotFound => {
                    // This Agent does not advertise the listing Tool; it is
                    // outside the capability's authorized scope, not a page.
                }
                crate::ToolErrorKind::InvalidArgument => return Err(error),
                _ => {
                    retry_agents.insert(agent_id.clone());
                    unavailable.push(agent_id);
                }
            },
        }
    }

    sort_items(&mut available);
    let selected: Vec<McpResourceListItem> = available.into_iter().take(limit as usize).collect();
    for item in &selected {
        if let Some(entry) = by_agent.get_mut(&item.agent_id) {
            entry.consumed += 1;
        }
    }
    // Advance a page only once every item on it has been handed to the caller.
    // A partially consumed page keeps its cursor and its offset so the next
    // request resumes without repeating or losing an item.
    for entry in by_agent.values_mut() {
        if retry_agents.contains(&entry.agent_id) {
            continue;
        }
        if !entry.done && entry.consumed >= entry.page_len {
            if entry.page_has_more {
                entry.page_cursor = entry.page_next_cursor.take();
                entry.page_has_more = false;
                entry.consumed = 0;
                entry.page_len = 0;
                if entry.page_cursor.is_none() {
                    entry.done = true;
                }
            } else {
                entry.done = true;
            }
        }
    }
    let has_more = incomplete_calls > 0
        || !retry_agents.is_empty()
        || by_agent.values().any(|entry| {
            !entry.done && (entry.consumed < entry.page_len || entry.page_cursor.is_some())
        });

    searched.sort();
    searched.dedup();
    unavailable.sort();
    unavailable.dedup();
    let coverage = McpSearchCoverage::new(searched, unavailable);
    if coverage.searched_agents.is_empty() && !coverage.complete {
        return Err(ToolError::unavailable(
            "no online Agent answered the resource listing; this is an incomplete listing",
        ));
    }

    cursor.agents = by_agent.into_values().collect();
    let next_cursor =
        if has_more {
            Some(serde_json::to_string(&cursor).map_err(|error| {
                ToolError::backend(format!("cursor is not serializable: {error}"))
            })?)
        } else {
            None
        };
    Ok(serde_json::json!({
        "state": McpResourceReadState::Ready,
        "items": selected,
        "next_cursor": next_cursor,
        "has_more": has_more,
        "coverage": coverage,
    }))
}

fn decode_list_cursor(raw: &str, query: &str) -> Result<ListCursor, ToolError> {
    let cursor: ListCursor = serde_json::from_str(raw).map_err(|_| {
        ToolError::invalid_argument("the listing cursor is not one this host issued")
    })?;
    if cursor.version != LIST_CURSOR_VERSION {
        return Err(ToolError::invalid_argument(
            "the listing cursor was issued by an unsupported contract version",
        ));
    }
    if cursor.query != query {
        return Err(ToolError::invalid_argument(
            "the listing cursor belongs to a different query; restart the listing",
        ));
    }
    // The cursor is caller-supplied opaque state, not a trusted scope. A
    // crafted cursor must not bypass the same Agent/page bounds as a first
    // page, duplicate a target into repeated work, or carry an out-of-range
    // page size/position.
    if cursor.agents.len() > MAX_SEARCH_AGENTS {
        return Err(ToolError::invalid_argument(format!(
            "the listing cursor names {} Agents; one bounded listing covers at most {}",
            cursor.agents.len(),
            MAX_SEARCH_AGENTS
        )));
    }
    let mut pinned = BTreeSet::new();
    for agent in &cursor.agents {
        if agent.agent_id.trim().is_empty() || !pinned.insert(agent.agent_id.clone()) {
            return Err(ToolError::invalid_argument(
                "the listing cursor names an empty or duplicate Agent",
            ));
        }
        if !(1..=200).contains(&agent.page_limit) || agent.consumed > agent.page_len {
            return Err(ToolError::invalid_argument(
                "the listing cursor carries an out-of-range page position",
            ));
        }
    }
    Ok(cursor)
}

/// Spell an unqualified Session name canonically for one candidate Agent.
///
/// A canonical `agent_id:session_name` is already addressed and is never
/// re-prefixed; only a bare name means "the Session of this name on this
/// Agent", which is the distributed-search case.
fn prefix_session(agent_id: &str, arguments: &mut Map<String, Value>) {
    if let Some(session) = arguments.get("session_id").and_then(Value::as_str) {
        if !session.contains(':') {
            arguments.insert(
                "session_id".to_string(),
                Value::String(format!("{agent_id}:{session}")),
            );
        }
    }
}

/// The one stable merge order for a distributed listing.
///
/// Newest first, then the provider resource id, then the owning Agent. Using
/// the same order for a provider page and the global merge is what makes the
/// positional page cursor exact.
fn sort_items(items: &mut [McpResourceListItem]) {
    items.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| a.resource_id.cmp(&b.resource_id))
            .then_with(|| a.agent_id.cmp(&b.agent_id))
    });
}

/// A stable hash of the query a listing cursor belongs to.
///
/// Every caller-visible filter participates — not only `cwd` — so a cursor
/// issued for one Session/selector/Agent scope cannot be replayed for another.
/// The cursor and the routing-injected Agent are excluded because they are the
/// pagination mechanism itself, not the query.
fn query_hash(tool: &str, arguments: &Map<String, Value>, limit: u32) -> String {
    let mut parts: Vec<(String, String)> = arguments
        .iter()
        .filter(|(key, _)| key.as_str() != "cursor" && key.as_str() != "agent_id")
        .map(|(key, value)| (key.clone(), value.to_string()))
        .collect();
    parts.sort();
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in tool.bytes().chain([0]) {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    for (key, value) in parts {
        for byte in key.bytes().chain([0]).chain(value.bytes()).chain([0]) {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    for byte in limit.to_le_bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{
        ClusterBackend, NodeBackend, UnavailableClusterBackend, UnavailableNodeBackend,
    };
    use crate::tools::nession_agent_create_session::SessionCreatedOutput;
    use crate::tools::nession_agent_list_sessions::SessionListOutput;
    use nession_protocol::contracts::agent::v1::{WebAgentInfo, WebAgentsListResponse};
    use nession_protocol::contracts::env::v1::{
        ClientEnvDeletePayload, ClientEnvDeleteResponsePayload, ClientEnvGetPayload,
        ClientEnvGetResponsePayload, ClientEnvListResponsePayload, ClientEnvWritePayload,
        ClientEnvWriteResponsePayload,
    };
    use nession_protocol::contracts::project::v1::{
        ProjectGetPayload, ProjectGetResponsePayload, ProjectListResponsePayload,
    };
    use nession_protocol::contracts::session::v1::{
        ClientSessionCreatePayload, ClientSessionCreateResponsePayload,
        ClientSessionEnvBindingGetPayload, ClientSessionEnvBindingReapplyPayload,
        ClientSessionEnvBindingResponsePayload, ClientSessionEnvBindingSetPayload,
        SessionKillResponse, SessionMetadataPatchPayload, SessionMetadataResponse,
        WebSessionsListResponse,
    };
    use nession_protocol::contracts::session::v1::{SessionInitialMetadata, SessionRef};

    fn agent(agent_id: &str, status: &str) -> WebAgentInfo {
        WebAgentInfo {
            agent_id: agent_id.to_string(),
            hostname: agent_id.to_string(),
            ip_address: "127.0.0.1".to_string(),
            port: 1,
            status: status.to_string(),
            session_count: 0,
            last_heartbeat: "2026-01-01T00:00:00Z".to_string(),
            display_name: None,
            active_sessions: 0,
            registered_at: "2026-01-01T00:00:00Z".to_string(),
            addresses: Vec::new(),
            protocols: None,
            metadata: nession_protocol::contracts::agent::v1::AgentMetadata {
                tmux_version: String::new(),
                os_version: String::new(),
                nession_version: String::new(),
                image_tag: String::new(),
                architecture: String::new(),
                os: String::new(),
                variant: None,
            },
        }
    }

    struct FixtureCluster(Vec<WebAgentInfo>);

    #[async_trait]
    impl ClusterBackend for FixtureCluster {
        async fn list_agents(&self) -> Result<WebAgentsListResponse, ToolError> {
            Ok(WebAgentsListResponse {
                agents: self.0.clone(),
            })
        }
        async fn list_sessions(
            &self,
            _: Option<&str>,
            _: bool,
        ) -> Result<WebSessionsListResponse, ToolError> {
            Err(ToolError::unavailable("not used"))
        }
        async fn project_list(&self) -> Result<ProjectListResponsePayload, ToolError> {
            Err(ToolError::unavailable("not used"))
        }
        async fn project_get(
            &self,
            _: ProjectGetPayload,
        ) -> Result<ProjectGetResponsePayload, ToolError> {
            Err(ToolError::unavailable("not used"))
        }
        async fn create_project_session(
            &self,
            _: ClientSessionCreatePayload,
        ) -> Result<ClientSessionCreateResponsePayload, ToolError> {
            Err(ToolError::unavailable("not used"))
        }
        async fn env_list(&self) -> Result<ClientEnvListResponsePayload, ToolError> {
            Err(ToolError::unavailable("not used"))
        }
        async fn env_get(
            &self,
            _: ClientEnvGetPayload,
        ) -> Result<ClientEnvGetResponsePayload, ToolError> {
            Err(ToolError::unavailable("not used"))
        }
        async fn env_write(
            &self,
            _: ClientEnvWritePayload,
        ) -> Result<ClientEnvWriteResponsePayload, ToolError> {
            Err(ToolError::unavailable("not used"))
        }
        async fn env_delete(
            &self,
            _: ClientEnvDeletePayload,
        ) -> Result<ClientEnvDeleteResponsePayload, ToolError> {
            Err(ToolError::unavailable("not used"))
        }
        async fn session_env_binding_get(
            &self,
            _: ClientSessionEnvBindingGetPayload,
        ) -> Result<ClientSessionEnvBindingResponsePayload, ToolError> {
            Err(ToolError::unavailable("not used"))
        }
        async fn session_env_binding_set(
            &self,
            _: ClientSessionEnvBindingSetPayload,
        ) -> Result<ClientSessionEnvBindingResponsePayload, ToolError> {
            Err(ToolError::unavailable("not used"))
        }
        async fn session_env_binding_reapply(
            &self,
            _: ClientSessionEnvBindingReapplyPayload,
        ) -> Result<ClientSessionEnvBindingResponsePayload, ToolError> {
            Err(ToolError::unavailable("not used"))
        }
    }

    struct FixtureNode(BTreeMap<String, Result<Value, ToolError>>);

    #[async_trait]
    impl NodeBackend for FixtureNode {
        async fn list_sessions(&self, _: &str) -> Result<SessionListOutput, ToolError> {
            Err(ToolError::unavailable("not used"))
        }
        async fn create_session(
            &self,
            _: &str,
            _: &str,
            _: Option<&str>,
            _: Option<&SessionInitialMetadata>,
            _: Option<&SessionRef>,
        ) -> Result<SessionCreatedOutput, ToolError> {
            Err(ToolError::unavailable("not used"))
        }
        async fn kill_session(
            &self,
            _: &str,
            _: &str,
            _: &str,
        ) -> Result<SessionKillResponse, ToolError> {
            Err(ToolError::unavailable("not used"))
        }
        async fn get_session_metadata(
            &self,
            _: &str,
            _: &str,
        ) -> Result<SessionMetadataResponse, ToolError> {
            Err(ToolError::unavailable("not used"))
        }
        async fn update_session_metadata(
            &self,
            _: &str,
            _: SessionMetadataPatchPayload,
        ) -> Result<SessionMetadataResponse, ToolError> {
            Err(ToolError::unavailable("not used"))
        }
        async fn call_extension_tool(
            &self,
            agent_id: &str,
            _: &str,
            _: Map<String, Value>,
        ) -> Result<Value, ToolError> {
            match self.0.get(agent_id) {
                Some(Ok(value)) => Ok(value.clone()),
                Some(Err(error)) => Err(error.clone()),
                None => Err(ToolError::not_found("not advertised")),
            }
        }
    }

    fn context(
        agents: Vec<WebAgentInfo>,
        replies: BTreeMap<String, Result<Value, ToolError>>,
    ) -> ToolContext {
        ToolContext::new(
            Arc::new(FixtureCluster(agents)),
            Arc::new(FixtureNode(replies)),
        )
    }

    fn arguments(value: Value) -> Map<String, Value> {
        value.as_object().cloned().expect("object")
    }

    #[tokio::test]
    async fn a_unique_match_returns_the_owners_reply_with_complete_coverage() {
        let mut replies = BTreeMap::new();
        replies.insert(
            "agent-a".to_string(),
            Ok(serde_json::json!({"state": "ready", "conversation_id": "c1"})),
        );
        replies.insert(
            "agent-b".to_string(),
            Ok(serde_json::json!({"state": "not_found"})),
        );
        let reply = search(
            &context(
                vec![agent("agent-a", "online"), agent("agent-b", "online")],
                replies,
            ),
            "read",
            arguments(serde_json::json!({"conversation_id": "c1"})),
            None,
            None,
        )
        .await
        .expect("unique match");
        assert_eq!(reply["state"], "ready");
        assert_eq!(reply["coverage"]["complete"], true);
        assert_eq!(
            reply["coverage"]["searched_agents"],
            serde_json::json!(["agent-a", "agent-b"])
        );
    }

    #[tokio::test]
    async fn two_matches_are_an_explicit_ambiguity() {
        let mut replies = BTreeMap::new();
        for agent_id in ["agent-a", "agent-b"] {
            replies.insert(
                agent_id.to_string(),
                Ok(serde_json::json!({"state": "ready"})),
            );
        }
        let reply = search(
            &context(
                vec![agent("agent-a", "online"), agent("agent-b", "online")],
                replies,
            ),
            "read",
            arguments(serde_json::json!({"conversation_id": "c1"})),
            None,
            None,
        )
        .await
        .expect("ambiguity is an answer");
        assert_eq!(reply["state"], "ambiguous");
        assert_eq!(reply["candidates"].as_array().expect("candidates").len(), 2);
        assert_eq!(reply["candidates"][0]["resource_id"], "c1");
    }

    #[tokio::test]
    async fn no_match_with_an_unavailable_agent_is_incomplete_not_not_found() {
        let mut replies = BTreeMap::new();
        replies.insert(
            "agent-a".to_string(),
            Ok(serde_json::json!({"state": "not_found"})),
        );
        replies.insert(
            "agent-b".to_string(),
            Err(ToolError::unavailable("offline")),
        );
        let error = search(
            &context(
                vec![agent("agent-a", "online"), agent("agent-b", "online")],
                replies,
            ),
            "read",
            arguments(serde_json::json!({"conversation_id": "c1"})),
            None,
            None,
        )
        .await
        .expect_err("incomplete");
        assert_eq!(error.kind, crate::ToolErrorKind::Unavailable);
        assert!(error.message.contains("incomplete"), "{}", error.message);
    }

    #[tokio::test]
    async fn an_owner_argument_refusal_is_not_reported_as_incomplete_coverage() {
        let mut replies = BTreeMap::new();
        replies.insert(
            "agent-a".to_string(),
            Err(ToolError::invalid_argument(
                "exactly one selector is required",
            )),
        );
        let error = search(
            &context(vec![agent("agent-a", "online")], replies),
            "read",
            arguments(serde_json::json!({})),
            None,
            None,
        )
        .await
        .expect_err("owner refusal");
        assert_eq!(error.kind, crate::ToolErrorKind::InvalidArgument);
        assert!(error.message.contains("selector"), "{}", error.message);
    }

    #[tokio::test]
    async fn an_offline_agent_makes_a_no_match_search_incomplete() {
        let mut replies = BTreeMap::new();
        replies.insert(
            "agent-a".to_string(),
            Ok(serde_json::json!({"state": "not_found"})),
        );
        replies.insert(
            "agent-b".to_string(),
            Err(ToolError::unavailable("offline")),
        );
        let error = search(
            &context(
                vec![agent("agent-a", "online"), agent("agent-b", "offline")],
                replies,
            ),
            "read",
            arguments(serde_json::json!({"conversation_id": "c1"})),
            None,
            None,
        )
        .await
        .expect_err("an offline Agent is not a confirmed absence");
        assert_eq!(error.kind, crate::ToolErrorKind::Unavailable);
        assert!(error.message.contains("incomplete"), "{}", error.message);
    }

    #[tokio::test]
    async fn a_missing_fanout_outcome_is_partial_coverage_not_a_complete_search() {
        struct PanickingNode;
        #[async_trait]
        impl NodeBackend for PanickingNode {
            async fn list_sessions(&self, _: &str) -> Result<SessionListOutput, ToolError> {
                Err(ToolError::unavailable("not used"))
            }
            async fn create_session(
                &self,
                _: &str,
                _: &str,
                _: Option<&str>,
                _: Option<&SessionInitialMetadata>,
                _: Option<&SessionRef>,
            ) -> Result<SessionCreatedOutput, ToolError> {
                Err(ToolError::unavailable("not used"))
            }
            async fn kill_session(
                &self,
                _: &str,
                _: &str,
                _: &str,
            ) -> Result<SessionKillResponse, ToolError> {
                Err(ToolError::unavailable("not used"))
            }
            async fn get_session_metadata(
                &self,
                _: &str,
                _: &str,
            ) -> Result<SessionMetadataResponse, ToolError> {
                Err(ToolError::unavailable("not used"))
            }
            async fn update_session_metadata(
                &self,
                _: &str,
                _: SessionMetadataPatchPayload,
            ) -> Result<SessionMetadataResponse, ToolError> {
                Err(ToolError::unavailable("not used"))
            }
            async fn call_extension_tool(
                &self,
                agent_id: &str,
                _: &str,
                _: Map<String, Value>,
            ) -> Result<Value, ToolError> {
                if agent_id == "agent-a" {
                    Ok(serde_json::json!({"state": "ready", "conversation_id": "c1"}))
                } else {
                    panic!("injected task failure");
                }
            }
        }
        let context = ToolContext::new(
            Arc::new(FixtureCluster(vec![
                agent("agent-a", "online"),
                agent("agent-b", "online"),
            ])),
            Arc::new(PanickingNode),
        );
        let reply = search(
            &context,
            "read",
            arguments(serde_json::json!({"conversation_id": "c1"})),
            None,
            None,
        )
        .await
        .expect("one match is still an answer");
        assert_eq!(reply["state"], "ready");
        assert_eq!(reply["coverage"]["complete"], false);
        assert_eq!(
            reply["coverage"]["unavailable_agents"],
            serde_json::json!(["agent-b"])
        );
    }

    #[tokio::test]
    async fn cluster_discovery_unavailable_never_becomes_a_local_search() {
        let context = ToolContext::new(
            Arc::new(UnavailableClusterBackend::new("no server")),
            Arc::new(UnavailableNodeBackend::new("no agent")),
        );
        let error = search(
            &context,
            "read",
            arguments(serde_json::json!({"conversation_id": "c1"})),
            None,
            None,
        )
        .await
        .expect_err("no cluster");
        assert_eq!(error.kind, crate::ToolErrorKind::Unavailable);
    }

    #[tokio::test]
    async fn listing_merges_pages_stably_without_duplicates() {
        let mut replies = BTreeMap::new();
        replies.insert(
            "agent-a".to_string(),
            Ok(serde_json::json!({
                "state": "ready",
                "items": [
                    {"agent_id":"agent-a","resource_id":"a1","cwd":"/w","updated_at":"2026-01-01T00:00:03Z"},
                    {"agent_id":"agent-a","resource_id":"a2","cwd":"/w","updated_at":"2026-01-01T00:00:01Z"}
                ],
                "next_cursor": null,
                "has_more": false,
                "revision": "r1"
            })),
        );
        replies.insert(
            "agent-b".to_string(),
            Ok(serde_json::json!({
                "state": "ready",
                "items": [
                    {"agent_id":"agent-b","resource_id":"b1","cwd":"/w","updated_at":"2026-01-01T00:00:02Z"}
                ],
                "next_cursor": null,
                "has_more": false,
                "revision": "r2"
            })),
        );
        let reply = list(
            &context(
                vec![agent("agent-a", "online"), agent("agent-b", "online")],
                replies,
            ),
            "list",
            arguments(serde_json::json!({"limit": 2})),
            None,
            None,
        )
        .await
        .expect("listing");
        assert_eq!(reply["items"].as_array().expect("items").len(), 2);
        assert_eq!(reply["items"][0]["resource_id"], "a1");
        assert_eq!(reply["items"][1]["resource_id"], "b1");
        assert_eq!(reply["has_more"], true);
    }

    #[tokio::test]
    async fn an_unavailable_agent_stays_in_the_cursor_instead_of_becoming_done() {
        let mut replies = BTreeMap::new();
        replies.insert(
            "agent-a".to_string(),
            Ok(serde_json::json!({
                "state": "ready",
                "items": [{"agent_id":"agent-a","resource_id":"a1","cwd":"/w"}],
                "has_more": false,
                "revision": "ra"
            })),
        );
        replies.insert(
            "agent-b".to_string(),
            Ok(serde_json::json!({"state": "unavailable"})),
        );
        let reply = list(
            &context(
                vec![agent("agent-a", "online"), agent("agent-b", "online")],
                replies,
            ),
            "list",
            arguments(serde_json::json!({"limit": 5})),
            None,
            None,
        )
        .await
        .expect("partial listing");
        assert_eq!(reply["coverage"]["complete"], false);
        assert_eq!(reply["has_more"], true, "the unavailable Agent was retired");
        assert!(
            reply["next_cursor"].as_str().is_some(),
            "no continuation retries the unavailable Agent"
        );
    }

    #[tokio::test]
    async fn a_crafted_cursor_cannot_bypass_the_agent_bound() {
        let request_arguments = arguments(serde_json::json!({"limit": 5}));
        let query = query_hash("list", &request_arguments, 5);
        let cursor = ListCursor {
            version: LIST_CURSOR_VERSION,
            query,
            agents: (0..33)
                .map(|index| AgentPageCursor {
                    agent_id: format!("agent-{index}"),
                    page_cursor: None,
                    page_limit: 5,
                    page_len: 0,
                    consumed: 0,
                    revision: None,
                    page_has_more: false,
                    page_next_cursor: None,
                    done: false,
                })
                .collect(),
        };
        let raw = serde_json::to_string(&cursor).expect("cursor");
        let error = list(
            &context(Vec::new(), BTreeMap::new()),
            "list",
            arguments(serde_json::json!({"limit": 5, "cursor": raw})),
            None,
            None,
        )
        .await
        .expect_err("oversized cursor");
        assert_eq!(error.kind, crate::ToolErrorKind::InvalidArgument);
    }

    #[tokio::test]
    async fn a_multi_page_listing_follows_the_cursor_without_duplicates_or_loss() {
        struct PagedNode;
        #[async_trait]
        impl NodeBackend for PagedNode {
            async fn list_sessions(&self, _: &str) -> Result<SessionListOutput, ToolError> {
                Err(ToolError::unavailable("not used"))
            }
            async fn create_session(
                &self,
                _: &str,
                _: &str,
                _: Option<&str>,
                _: Option<&SessionInitialMetadata>,
                _: Option<&SessionRef>,
            ) -> Result<SessionCreatedOutput, ToolError> {
                Err(ToolError::unavailable("not used"))
            }
            async fn kill_session(
                &self,
                _: &str,
                _: &str,
                _: &str,
            ) -> Result<SessionKillResponse, ToolError> {
                Err(ToolError::unavailable("not used"))
            }
            async fn get_session_metadata(
                &self,
                _: &str,
                _: &str,
            ) -> Result<SessionMetadataResponse, ToolError> {
                Err(ToolError::unavailable("not used"))
            }
            async fn update_session_metadata(
                &self,
                _: &str,
                _: SessionMetadataPatchPayload,
            ) -> Result<SessionMetadataResponse, ToolError> {
                Err(ToolError::unavailable("not used"))
            }
            async fn call_extension_tool(
                &self,
                agent_id: &str,
                _: &str,
                arguments: Map<String, Value>,
            ) -> Result<Value, ToolError> {
                let cursor = arguments.get("cursor").and_then(Value::as_str);
                let reply = match (agent_id, cursor) {
                    ("agent-a", None) => serde_json::json!({
                        "state": "ready",
                        "items": [
                            {"agent_id":"agent-a","resource_id":"a2","cwd":"/w"},
                            {"agent_id":"agent-a","resource_id":"a1","cwd":"/w"}
                        ],
                        "has_more": true,
                        "next_cursor": "page-2",
                        "revision": "ra"
                    }),
                    ("agent-a", Some("page-2")) => serde_json::json!({
                        "state": "ready",
                        "items": [{"agent_id":"agent-a","resource_id":"a0","cwd":"/w"}],
                        "has_more": false,
                        "revision": "ra"
                    }),
                    ("agent-b", None) => serde_json::json!({
                        "state": "ready",
                        "items": [{"agent_id":"agent-b","resource_id":"b1","cwd":"/w"}],
                        "has_more": false,
                        "revision": "rb"
                    }),
                    _ => serde_json::json!({"state": "not_found"}),
                };
                Ok(reply)
            }
        }

        let context = ToolContext::new(
            Arc::new(FixtureCluster(vec![
                agent("agent-a", "online"),
                agent("agent-b", "online"),
            ])),
            Arc::new(PagedNode),
        );
        let mut cursor: Option<String> = None;
        let mut all = Vec::new();
        for _ in 0..8 {
            let mut request = serde_json::json!({"limit": 1});
            if let Some(cursor) = &cursor {
                request["cursor"] = Value::String(cursor.clone());
            }
            let page = list(&context, "list", arguments(request), None, None)
                .await
                .expect("page");
            for item in page["items"].as_array().expect("items") {
                all.push(item["resource_id"].as_str().unwrap_or_default().to_string());
            }
            cursor = page["next_cursor"].as_str().map(str::to_string);
            if cursor.is_none() {
                break;
            }
        }
        all.sort();
        assert_eq!(
            all,
            vec!["a0", "a1", "a2", "b1"],
            "the cursor duplicated or lost a row from an unsorted provider page"
        );
    }

    #[tokio::test]
    async fn a_session_filtered_listing_terminates_when_an_agent_lacks_the_session() {
        let mut replies = BTreeMap::new();
        replies.insert(
            "agent-a".to_string(),
            Ok(serde_json::json!({
                "state": "ready",
                "items": [{"agent_id":"agent-a","resource_id":"a1","cwd":"/w"}],
                "has_more": false,
                "revision": "ra"
            })),
        );
        replies.insert(
            "agent-b".to_string(),
            Ok(serde_json::json!({"state": "unavailable"})),
        );
        let reply = list(
            &context(
                vec![agent("agent-a", "online"), agent("agent-b", "online")],
                replies,
            ),
            "list",
            arguments(serde_json::json!({"session_id": "dev", "limit": 5})),
            None,
            None,
        )
        .await
        .expect("terminal partial listing");
        assert_eq!(
            reply["has_more"], false,
            "the Session filter cannot advance"
        );
        assert!(
            reply["next_cursor"].is_null(),
            "a Session-filtered page must terminate: {reply}"
        );
        assert_eq!(reply["coverage"]["complete"], false);
        assert_eq!(reply["items"][0]["resource_id"], "a1");
    }

    #[tokio::test]
    async fn a_provider_listing_change_is_a_conflict_not_an_endless_retry() {
        let mut replies = BTreeMap::new();
        replies.insert(
            "agent-a".to_string(),
            Ok(serde_json::json!({
                "state": "error",
                "detail": "listing_changed"
            })),
        );
        let error = list(
            &context(vec![agent("agent-a", "online")], replies),
            "list",
            arguments(serde_json::json!({"limit": 5})),
            None,
            None,
        )
        .await
        .expect_err("stale provider cursor");
        assert_eq!(error.kind, crate::ToolErrorKind::Conflict);
        assert!(error.message.contains("changed"), "{}", error.message);
    }

    #[tokio::test]
    async fn a_cursor_from_another_query_is_refused() {
        let mut replies = BTreeMap::new();
        replies.insert(
            "agent-a".to_string(),
            Ok(serde_json::json!({
                "state": "ready",
                "items": [{"agent_id":"agent-a","resource_id":"a1","cwd":"/w"}],
                "has_more": true,
                "next_cursor": "2",
                "revision": "r1"
            })),
        );
        let ctx = context(vec![agent("agent-a", "online")], replies);
        let first = list(
            &ctx,
            "list",
            arguments(serde_json::json!({"limit": 1})),
            None,
            None,
        )
        .await
        .expect("first page");
        let cursor = first["next_cursor"].as_str().expect("cursor");
        let error = list(
            &ctx,
            "list",
            arguments(serde_json::json!({"limit": 1, "cwd": "/other", "cursor": cursor})),
            None,
            None,
        )
        .await
        .expect_err("cross-query cursor");
        assert_eq!(error.kind, crate::ToolErrorKind::InvalidArgument);
    }
}
