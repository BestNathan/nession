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
    McpAgentCoverage, McpAgentCoverageState, McpResourceListItem, McpResourceLocation,
    McpResourceReadState, McpSearchCoverage, McpToolCapabilityState,
};
use serde_json::{Map, Value};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tracing::{info, warn};

use crate::backend::{McpCapabilitySnapshot, NodeBackend};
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
///
/// Version 2 adds the capability-generation binding and bounded per-Agent
/// retry state (`#4825`). A version-1 cursor is refused; the caller restarts
/// the listing rather than resuming onto facts it cannot verify.
const LIST_CURSOR_VERSION: u32 = 2;

/// How many consecutive times one page may fail at one Agent before the
/// listing terminates with an explicit coverage gap.
///
/// A retryable Agent is never silently turned into a completed page, and the
/// bound keeps an offline Agent from making a listing unending.
const MAX_PAGE_RETRIES: u32 = 3;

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

/// One candidate Agent's pre-dispatch classification.
#[derive(Debug, Clone)]
struct CandidateClass {
    state: McpAgentCoverageState,
    reason: Option<String>,
}

/// The Agent scope one distributed read may use.
struct CandidateSet {
    /// The Server's capability fingerprint this scope was classified from.
    revision: Option<String>,
    /// Every Agent in scope, in deterministic order. This is the pinned scope a
    /// listing cursor is validated against.
    agents: Vec<String>,
    /// Agents that can actually be called now.
    callable: Vec<String>,
    /// Agents whose outcome is already known before dispatch (offline,
    /// unsupported, incompatible, unvalidated). They still count in coverage.
    preclassified: BTreeMap<String, CandidateClass>,
}

/// Build the typed coverage row map and its legacy projection.
fn coverage_rows(rows: impl IntoIterator<Item = (String, CandidateClass)>) -> McpSearchCoverage {
    let mut searched = Vec::new();
    let mut unavailable = Vec::new();
    let mut agents = Vec::new();
    for (agent_id, class) in rows {
        if class.state == McpAgentCoverageState::Searched {
            searched.push(agent_id.clone());
        } else {
            // Legacy clients see every non-answer as unavailable; the typed row
            // keeps unsupported/error distinct (#4825).
            unavailable.push(agent_id.clone());
        }
        agents.push(McpAgentCoverage {
            agent_id,
            state: class.state,
            reason: class.reason,
        });
    }
    searched.sort();
    searched.dedup();
    unavailable.sort();
    unavailable.dedup();
    agents.sort_by(|left, right| left.agent_id.cmp(&right.agent_id));
    let complete = agents
        .iter()
        .all(|agent| agent.state == McpAgentCoverageState::Searched);
    McpSearchCoverage {
        searched_agents: searched,
        unavailable_agents: unavailable,
        complete,
        agents,
    }
}

/// Emit one bounded coverage diagnostic (`#4825`).
///
/// The event carries the Tool, the operation, the truthful completeness flag and
/// one count per typed coverage state. Agent identifiers, resource identifiers
/// and free-form reasons stay out of the fields, so a log-derived metric can
/// group on this event without an unbounded label space; the per-Agent detail
/// remains in the caller's typed `coverage` reply.
fn log_coverage(tool: &str, operation: &'static str, coverage: &McpSearchCoverage) {
    let mut searched = 0usize;
    let mut unsupported = 0usize;
    let mut unavailable = 0usize;
    let mut error = 0usize;
    for agent in &coverage.agents {
        match agent.state {
            McpAgentCoverageState::Searched => searched += 1,
            McpAgentCoverageState::Unsupported => unsupported += 1,
            McpAgentCoverageState::Unavailable => unavailable += 1,
            McpAgentCoverageState::Error => error += 1,
        }
    }
    info!(
        tool = %tool,
        operation,
        complete = coverage.complete,
        searched,
        unsupported,
        unavailable,
        error,
        "distributed MCP resource coverage"
    );
}

/// The route error a pre-#4825 peer produces for an unadvertised Tool.
///
/// The routing host must classify it as an unsupported target, never as a
/// resource absence and never as a silently dropped candidate.
fn unsupported_route(error: &ToolError) -> Option<CandidateClass> {
    match error.kind {
        crate::ToolErrorKind::Unsupported => Some(CandidateClass {
            state: McpAgentCoverageState::Unsupported,
            reason: Some(
                error
                    .reason
                    .clone()
                    .unwrap_or_else(|| "tool_not_advertised".to_string()),
            ),
        }),
        crate::ToolErrorKind::NotFound => Some(CandidateClass {
            state: McpAgentCoverageState::Unsupported,
            reason: Some("tool_not_advertised".to_string()),
        }),
        _ => None,
    }
}

/// Classify every candidate Agent against the capability snapshot before any
/// fan-out.
fn classify_candidates(
    listed: &[String],
    offline: &BTreeSet<String>,
    snapshot: Option<&McpCapabilitySnapshot>,
    tool: &str,
) -> CandidateSet {
    let revision = snapshot.and_then(|snapshot| snapshot.revision.clone());
    let mut ids: BTreeSet<String> = listed.iter().cloned().collect();
    if let Some(snapshot) = snapshot {
        ids.extend(snapshot.agents.iter().map(|agent| agent.agent_id.clone()));
    }
    let agents: Vec<String> = ids.into_iter().collect();
    let Some(snapshot) = snapshot else {
        // A pre-#4825 Server has no capability view. Every online Agent is
        // called and its answer (or typed refusal) classifies it; an offline
        // Agent is a retryable gap rather than a doomed call.
        let mut callable = Vec::new();
        let mut preclassified = BTreeMap::new();
        for agent_id in &agents {
            if offline.contains(agent_id) {
                preclassified.insert(
                    agent_id.clone(),
                    CandidateClass {
                        state: McpAgentCoverageState::Unavailable,
                        reason: Some("agent_offline".to_string()),
                    },
                );
            } else {
                callable.push(agent_id.clone());
            }
        }
        return CandidateSet {
            revision,
            agents,
            callable,
            preclassified,
        };
    };
    let mut callable = Vec::new();
    let mut preclassified = BTreeMap::new();
    for agent_id in &agents {
        let Some(capability) = snapshot
            .agents
            .iter()
            .find(|capability| &capability.agent_id == agent_id)
        else {
            preclassified.insert(
                agent_id.clone(),
                CandidateClass {
                    state: McpAgentCoverageState::Unavailable,
                    reason: Some("capability_unknown".to_string()),
                },
            );
            continue;
        };
        if !capability.manifest_valid {
            preclassified.insert(
                agent_id.clone(),
                CandidateClass {
                    state: McpAgentCoverageState::Unavailable,
                    reason: Some("manifest_unvalidated".to_string()),
                },
            );
            continue;
        }
        let Some(row) = capability.tools.iter().find(|row| row.name == tool) else {
            preclassified.insert(
                agent_id.clone(),
                CandidateClass {
                    state: McpAgentCoverageState::Unavailable,
                    reason: Some("capability_unknown".to_string()),
                },
            );
            continue;
        };
        let class = match row.state {
            McpToolCapabilityState::Compatible => {
                if offline.contains(agent_id) {
                    CandidateClass {
                        state: McpAgentCoverageState::Unavailable,
                        reason: Some("agent_offline".to_string()),
                    }
                } else {
                    callable.push(agent_id.clone());
                    continue;
                }
            }
            McpToolCapabilityState::Incompatible => CandidateClass {
                state: McpAgentCoverageState::Unsupported,
                reason: Some("tool_contract_incompatible".to_string()),
            },
            McpToolCapabilityState::NotAdvertised => CandidateClass {
                state: McpAgentCoverageState::Unsupported,
                reason: Some("tool_not_advertised".to_string()),
            },
            McpToolCapabilityState::Retired => CandidateClass {
                state: McpAgentCoverageState::Unsupported,
                reason: Some("tool_retired".to_string()),
            },
            McpToolCapabilityState::Unapproved => CandidateClass {
                state: McpAgentCoverageState::Unsupported,
                reason: Some("tool_not_approved".to_string()),
            },
            McpToolCapabilityState::Invalid => CandidateClass {
                state: McpAgentCoverageState::Unsupported,
                reason: Some("tool_descriptor_invalid".to_string()),
            },
        };
        preclassified.insert(agent_id.clone(), class);
    }
    CandidateSet {
        revision,
        agents,
        callable,
        preclassified,
    }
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
    /// Consecutive transient failures at this Agent. A page is retried while
    /// this stays below [`MAX_PAGE_RETRIES`]; at the bound the listing
    /// terminates with an explicit coverage gap instead of retrying forever.
    #[serde(default)]
    failures: u32,
}

/// The opaque distributed listing cursor.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct ListCursor {
    version: u32,
    /// The query this cursor belongs to (tool + filter + page size).
    query: String,
    /// The Server's capability fingerprint when this page was issued. A later
    /// change invalidates the cursor: target compatibility, not only liveness,
    /// decides which Agents are in scope.
    #[serde(default)]
    capability_revision: Option<String>,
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
    ///
    /// When the host has a capability snapshot, an Agent's per-Tool state is
    /// classified before dispatch: incompatible/unadvertised targets are
    /// `unsupported`, an unvalidated manifest is `unavailable`, and an offline
    /// Agent is `unavailable` without a doomed call. A route-level `not_found`
    /// from a pre-#4825 peer is classified the same way after the call, never
    /// dropped.
    async fn candidates(&self, tool: &str) -> Result<CandidateSet, ToolError> {
        let listed = self.cluster.list_agents().await.map_err(|error| {
            ToolError::unavailable(format!(
                "cluster discovery is unavailable, so a search without `agent_id` cannot name \
                 its Agents: {}",
                error.message
            ))
        })?;
        let snapshot = match self.cluster.mcp_capabilities().await {
            Ok(snapshot) => snapshot,
            Err(error) => {
                warn!(
                    reason = %error.message,
                    "cluster capability evidence is unavailable; classifying by each Agent's answer"
                );
                None
            }
        };
        let mut by_agent: BTreeMap<String, u8> = BTreeMap::new();
        let mut offline = BTreeSet::new();
        for agent in listed.agents {
            let rank = match agent.status.as_str() {
                "online" => 0,
                "degraded" => 1,
                "offline" => {
                    offline.insert(agent.agent_id.clone());
                    2
                }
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
        let listed: Vec<String> = ranked.into_iter().map(|(_, agent)| agent).collect();
        let candidates = classify_candidates(&listed, &offline, snapshot.as_ref(), tool);
        if candidates.agents.len() > MAX_SEARCH_AGENTS {
            return Err(ToolError::unavailable(format!(
                "cluster discovery found {} Agents; one bounded search covers at most {}",
                candidates.agents.len(),
                MAX_SEARCH_AGENTS
            )));
        }
        Ok(candidates)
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
    let candidates = fanout.candidates(tool).await?;
    let outcomes = fan_out(
        Arc::clone(&fanout),
        tool.to_string(),
        candidates.callable.clone(),
        arguments.clone(),
    )
    .await;

    let mut rows: BTreeMap<String, CandidateClass> = candidates.preclassified.clone();
    let mut answered = BTreeSet::new();
    let mut found: Vec<(String, Value)> = Vec::new();
    let mut not_found: Option<Value> = None;
    for outcome in outcomes {
        answered.insert(outcome.agent_id.clone());
        match outcome.reply {
            Ok(reply) => match serde_json::from_value::<SearchReplyView>(reply.clone()) {
                Ok(view) => match view.state {
                    McpResourceReadState::Ready
                    | McpResourceReadState::Pending
                    | McpResourceReadState::Ambiguous => {
                        rows.insert(
                            outcome.agent_id.clone(),
                            CandidateClass {
                                state: McpAgentCoverageState::Searched,
                                reason: None,
                            },
                        );
                        found.push((outcome.agent_id, reply));
                    }
                    McpResourceReadState::NotFound => {
                        rows.insert(
                            outcome.agent_id.clone(),
                            CandidateClass {
                                state: McpAgentCoverageState::Searched,
                                reason: None,
                            },
                        );
                        if not_found.is_none() {
                            not_found = Some(reply);
                        }
                    }
                    McpResourceReadState::Unavailable => {
                        rows.insert(
                            outcome.agent_id,
                            CandidateClass {
                                state: McpAgentCoverageState::Unavailable,
                                reason: Some("owner_unavailable".to_string()),
                            },
                        );
                    }
                    McpResourceReadState::Error => {
                        rows.insert(
                            outcome.agent_id,
                            CandidateClass {
                                state: McpAgentCoverageState::Error,
                                reason: Some("owner_error".to_string()),
                            },
                        );
                    }
                },
                Err(error) => {
                    rows.insert(
                        outcome.agent_id,
                        CandidateClass {
                            state: McpAgentCoverageState::Error,
                            reason: Some(format!("invalid_reply: {error}")),
                        },
                    );
                }
            },
            Err(error) => {
                if let Some(class) = unsupported_route(&error) {
                    rows.insert(outcome.agent_id, class);
                    continue;
                }
                match error.kind {
                    // The owning Tool rejected the caller's arguments. That is
                    // the caller's error, not an Agent coverage gap; surface
                    // the owner's refusal instead of an "incomplete search".
                    crate::ToolErrorKind::InvalidArgument => return Err(error),
                    crate::ToolErrorKind::Timeout => {
                        rows.insert(
                            outcome.agent_id,
                            CandidateClass {
                                state: McpAgentCoverageState::Unavailable,
                                reason: Some("timeout".to_string()),
                            },
                        );
                    }
                    crate::ToolErrorKind::Unavailable => {
                        rows.insert(
                            outcome.agent_id,
                            CandidateClass {
                                state: McpAgentCoverageState::Unavailable,
                                reason: Some(
                                    error.reason.unwrap_or_else(|| "unavailable".to_string()),
                                ),
                            },
                        );
                    }
                    _ => {
                        rows.insert(
                            outcome.agent_id,
                            CandidateClass {
                                state: McpAgentCoverageState::Error,
                                reason: Some(error.reason.unwrap_or_else(|| "error".to_string())),
                            },
                        );
                    }
                }
            }
        }
    }
    // A task aborted or panicked produced no outcome. It is a coverage gap,
    // never a silently absent candidate.
    for agent_id in &candidates.callable {
        if !answered.contains(agent_id) {
            rows.insert(
                agent_id.clone(),
                CandidateClass {
                    state: McpAgentCoverageState::Unavailable,
                    reason: Some("fanout_incomplete".to_string()),
                },
            );
        }
    }

    let coverage = coverage_rows(rows);
    log_coverage(tool, "search", &coverage);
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
    // A complete search where every Agent answered `not_found` is an
    // authoritative absence. Anything else is a truthful, typed incomplete
    // answer that names exactly which Agents did not contribute (#4825) — not
    // a global `not_found` and not an error sentence without coverage.
    if coverage.complete {
        if let Some(reply) = not_found {
            return with_coverage(reply, coverage);
        }
    }
    Ok(serde_json::json!({
        "state": McpResourceReadState::Unavailable,
        "coverage": coverage,
        "detail": format!(
            "no Agent returned the resource; this search is incomplete ({} Agent(s) did not \
             contribute) and is not a confirmed absence",
            coverage
                .agents
                .iter()
                .filter(|agent| agent.state != McpAgentCoverageState::Searched)
                .count()
        ),
    }))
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

/// Merge bounded per-Agent pages into one stable listing (`#4767`, typed
/// coverage and capability-bound cursors in `#4825`).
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

    let resuming = arguments.get("cursor").and_then(Value::as_str).is_some();
    let mut cursor = match arguments.get("cursor").and_then(Value::as_str) {
        Some(raw) => decode_list_cursor(raw, &query)?,
        None => ListCursor {
            version: LIST_CURSOR_VERSION,
            query: query.clone(),
            capability_revision: None,
            agents: Vec::new(),
        },
    };
    if cursor.version != LIST_CURSOR_VERSION {
        return Err(ToolError::invalid_argument(
            "the listing cursor was issued by an unsupported contract version",
        ));
    }

    let candidates = fanout.candidates(tool).await?;
    let scope_agents: Vec<String> = if resuming {
        let pinned: BTreeSet<String> = cursor
            .agents
            .iter()
            .map(|agent| agent.agent_id.clone())
            .collect();
        if let Some(missing) = pinned
            .iter()
            .find(|agent| !candidates.agents.iter().any(|current| current == *agent))
        {
            return Err(ToolError::conflict(format!(
                "Agent '{missing}' left the listing scope since this cursor was issued; restart \
                 the listing"
            )));
        }
        // Capability facts decide which targets are in scope. A change — an
        // upgrade, a reconnect with a changed contract, a newly approved Tool —
        // invalidates the cursor instead of silently resuming on new facts.
        if cursor.capability_revision != candidates.revision {
            return Err(ToolError::conflict(
                "the capability facts changed since this listing cursor was issued; restart the \
                 listing",
            ));
        }
        pinned.into_iter().collect()
    } else {
        cursor.capability_revision = candidates.revision.clone();
        candidates.agents.clone()
    };

    let mut by_agent: BTreeMap<String, AgentPageCursor> = cursor
        .agents
        .drain(..)
        .map(|agent| (agent.agent_id.clone(), agent))
        .collect();
    if !resuming {
        for agent_id in &scope_agents {
            let retryable = candidates
                .preclassified
                .get(agent_id)
                .is_some_and(|class| class.state == McpAgentCoverageState::Unavailable);
            let callable = candidates.callable.iter().any(|agent| agent == agent_id);
            if callable || retryable {
                by_agent.insert(
                    agent_id.clone(),
                    AgentPageCursor {
                        agent_id: agent_id.clone(),
                        page_cursor: None,
                        page_limit: limit,
                        page_len: 0,
                        consumed: 0,
                        revision: None,
                        page_has_more: false,
                        page_next_cursor: None,
                        done: false,
                        failures: 0,
                    },
                );
            }
        }
    }

    // Every pre-dispatch classification is coverage evidence on every page.
    // Unsupported/error rows are terminal for this cursor; an unavailable row
    // (offline, unvalidated manifest) is retried under a bounded count.
    let mut rows: BTreeMap<String, CandidateClass> = BTreeMap::new();
    for agent_id in &scope_agents {
        if let Some(class) = candidates.preclassified.get(agent_id) {
            rows.insert(agent_id.clone(), class.clone());
            if class.state != McpAgentCoverageState::Unavailable {
                if let Some(entry) = by_agent.get_mut(agent_id) {
                    entry.done = true;
                }
            }
        }
    }

    let mut calls = Vec::new();
    let mut retry_agents = BTreeSet::new();
    for agent_id in &scope_agents {
        let Some(entry) = by_agent.get_mut(agent_id) else {
            continue;
        };
        if entry.done {
            continue;
        }
        if !candidates.callable.iter().any(|agent| agent == agent_id) {
            // A retryable pre-dispatch gap: count one bounded attempt per page.
            entry.failures = entry.failures.saturating_add(1);
            if entry.failures >= MAX_PAGE_RETRIES {
                entry.done = true;
            } else {
                retry_agents.insert(agent_id.clone());
            }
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

    let mut answered = BTreeSet::new();
    let mut available: Vec<McpResourceListItem> = Vec::new();
    for (agent_id, reply) in outcomes {
        answered.insert(agent_id.clone());
        let Some(entry) = by_agent.get_mut(&agent_id) else {
            continue;
        };
        match reply {
            Ok(reply) => {
                let view = match ListReplyView::from_value(reply) {
                    Ok(view) => view,
                    Err(error) => {
                        rows.insert(
                            agent_id.clone(),
                            CandidateClass {
                                state: McpAgentCoverageState::Error,
                                reason: Some(format!("invalid_reply: {error}")),
                            },
                        );
                        note_page_failure(entry, &mut retry_agents);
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
                    rows.insert(
                        agent_id.clone(),
                        CandidateClass {
                            state: McpAgentCoverageState::Error,
                            reason: Some("owner_error".to_string()),
                        },
                    );
                    note_page_failure(entry, &mut retry_agents);
                    continue;
                }
                if view.state == McpResourceReadState::Unavailable {
                    if session_filtered {
                        // A Session-filtered Agent answered "this Session is
                        // not observable here"; that is a terminal page for
                        // this Agent, not an Agent that failed to answer.
                        entry.done = true;
                        retry_agents.remove(&agent_id);
                    } else {
                        note_page_failure(entry, &mut retry_agents);
                    }
                    rows.insert(
                        agent_id.clone(),
                        CandidateClass {
                            state: McpAgentCoverageState::Unavailable,
                            reason: Some("owner_unavailable".to_string()),
                        },
                    );
                    continue;
                }
                if view.has_more && view.next_cursor.is_none() {
                    // A page that claims more but cannot be continued is a
                    // contract violation; never silently treat it as the end.
                    rows.insert(
                        agent_id.clone(),
                        CandidateClass {
                            state: McpAgentCoverageState::Error,
                            reason: Some("continuation_missing".to_string()),
                        },
                    );
                    note_page_failure(entry, &mut retry_agents);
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
                entry.failures = 0;
                rows.insert(
                    agent_id.clone(),
                    CandidateClass {
                        state: McpAgentCoverageState::Searched,
                        reason: None,
                    },
                );
                for item in page_items.into_iter().skip(entry.consumed) {
                    // The routing Agent is the authority on which Agent
                    // answered; a page cannot relabel its rows as another
                    // Agent's and evade the source-scoped cursor accounting.
                    let mut item = item;
                    item.agent_id = agent_id.clone();
                    available.push(item);
                }
            }
            Err(error) => {
                if let Some(class) = unsupported_route(&error) {
                    rows.insert(agent_id.clone(), class);
                    entry.done = true;
                    retry_agents.remove(&agent_id);
                    continue;
                }
                match error.kind {
                    crate::ToolErrorKind::InvalidArgument => return Err(error),
                    crate::ToolErrorKind::Timeout => {
                        rows.insert(
                            agent_id.clone(),
                            CandidateClass {
                                state: McpAgentCoverageState::Unavailable,
                                reason: Some("timeout".to_string()),
                            },
                        );
                        note_page_failure(entry, &mut retry_agents);
                    }
                    crate::ToolErrorKind::Unavailable => {
                        rows.insert(
                            agent_id.clone(),
                            CandidateClass {
                                state: McpAgentCoverageState::Unavailable,
                                reason: Some(
                                    error.reason.unwrap_or_else(|| "unavailable".to_string()),
                                ),
                            },
                        );
                        note_page_failure(entry, &mut retry_agents);
                    }
                    _ => {
                        rows.insert(
                            agent_id.clone(),
                            CandidateClass {
                                state: McpAgentCoverageState::Error,
                                reason: Some(error.reason.unwrap_or_else(|| "error".to_string())),
                            },
                        );
                        note_page_failure(entry, &mut retry_agents);
                    }
                }
            }
        }
    }

    // Any callable Agent whose task produced no outcome is a gap, not a
    // completed page.
    for agent_id in &scope_agents {
        let Some(entry) = by_agent.get_mut(agent_id) else {
            continue;
        };
        if entry.done || answered.contains(agent_id) {
            continue;
        }
        if candidates.callable.iter().any(|agent| agent == agent_id) {
            rows.insert(
                agent_id.clone(),
                CandidateClass {
                    state: McpAgentCoverageState::Unavailable,
                    reason: Some("fanout_incomplete".to_string()),
                },
            );
            note_page_failure(entry, &mut retry_agents);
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
    let has_more = by_agent.values().any(|entry| !entry.done);
    for agent_id in &scope_agents {
        rows.entry(agent_id.clone())
            .or_insert_with(|| CandidateClass {
                state: McpAgentCoverageState::Unavailable,
                reason: Some("fanout_incomplete".to_string()),
            });
    }
    let coverage = coverage_rows(rows);
    log_coverage(tool, "list", &coverage);
    let state = if coverage.searched_agents.is_empty() {
        // No Agent contributed a valid page. This is a truthful unavailable
        // listing, never an invented empty `ready` one.
        McpResourceReadState::Unavailable
    } else {
        McpResourceReadState::Ready
    };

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
        "state": state,
        "items": selected,
        "next_cursor": next_cursor,
        "has_more": has_more,
        "coverage": coverage,
    }))
}

/// Count one transient page failure, terminating after the bounded retry.
fn note_page_failure(entry: &mut AgentPageCursor, retry_agents: &mut BTreeSet<String>) {
    entry.failures = entry.failures.saturating_add(1);
    if entry.failures >= MAX_PAGE_RETRIES {
        entry.done = true;
    } else {
        retry_agents.insert(entry.agent_id.clone());
    }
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
        if agent.failures > 100 {
            return Err(ToolError::invalid_argument(
                "the listing cursor carries an out-of-range retry count",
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
/// Newest first, then the owning Agent, then the provider resource id.
///
/// `(agent_id, resource_id)` is the source-qualified identity of a row, so the
/// same id on two Agents never collides or relies on bare-id ordering. Using
/// the same order for a provider page and the global merge is what makes the
/// positional page cursor exact.
fn sort_items(items: &mut [McpResourceListItem]) {
    items.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| a.agent_id.cmp(&b.agent_id))
            .then_with(|| a.resource_id.cmp(&b.resource_id))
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
            registry_revision: None,
            connectivity_generation: None,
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
        assert_eq!(
            reply["coverage"]["unavailable_agents"],
            serde_json::json!([])
        );
        assert_eq!(
            reply["coverage"]["agents"][0]["state"], "searched",
            "each candidate has a typed coverage row: {reply}"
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
        let candidates = reply["candidates"].as_array().expect("candidates");
        assert_eq!(candidates.len(), 2);
        assert_eq!(candidates[0]["agent_id"], "agent-a");
        assert_eq!(candidates[1]["agent_id"], "agent-b");
        assert_eq!(candidates[0]["resource_id"], "c1");
        assert_eq!(candidates[1]["resource_id"], "c1");
        assert_eq!(
            reply["coverage"]["complete"], true,
            "ambiguity is an answer from every candidate, not a gap: {reply}"
        );
        assert_eq!(
            reply["coverage"]["searched_agents"],
            serde_json::json!(["agent-a", "agent-b"])
        );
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
        .expect("an incomplete search is a typed answer");
        assert_eq!(reply["state"], "unavailable");
        assert_eq!(reply["coverage"]["complete"], false);
        assert_eq!(
            reply["coverage"]["agents"][1]["state"], "unavailable",
            "the failed Agent is a typed coverage row, not a dropped candidate: {reply}"
        );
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
        let reply = search(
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
        .expect("an offline Agent is a typed incomplete answer");
        assert_eq!(reply["state"], "unavailable");
        assert_eq!(reply["coverage"]["complete"], false);
        assert_eq!(
            reply["coverage"]["agents"][1]["reason"], "agent_offline",
            "offline is distinguishable from a contract refusal: {reply}"
        );
    }

    #[tokio::test]
    async fn all_not_found_with_full_coverage_is_an_authoritative_absence() {
        let mut replies = BTreeMap::new();
        for agent_id in ["agent-a", "agent-b"] {
            replies.insert(
                agent_id.to_string(),
                Ok(serde_json::json!({"state": "not_found"})),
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
        .expect("authoritative absence");
        assert_eq!(reply["state"], "not_found", "{reply}");
        assert_eq!(reply["coverage"]["complete"], true, "{reply}");
        assert_eq!(
            reply["coverage"]["searched_agents"],
            serde_json::json!(["agent-a", "agent-b"])
        );
        assert_eq!(
            reply["coverage"]["unavailable_agents"],
            serde_json::json!([])
        );
    }

    #[tokio::test]
    async fn an_unsupported_route_is_a_coverage_gap_not_resource_absence() {
        let mut replies = BTreeMap::new();
        replies.insert(
            "agent-a".to_string(),
            Ok(serde_json::json!({"state": "not_found"})),
        );
        replies.insert(
            "agent-b".to_string(),
            Err(ToolError::unsupported(
                "tool_contract_incompatible",
                "this Agent's contract predates the public read",
            )),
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
        .expect("unsupported coverage");
        assert_eq!(reply["state"], "unavailable", "{reply}");
        assert_eq!(reply["coverage"]["complete"], false);
        assert_eq!(
            reply["coverage"]["searched_agents"],
            serde_json::json!(["agent-a"])
        );
        assert_eq!(
            reply["coverage"]["unavailable_agents"],
            serde_json::json!(["agent-b"]),
            "legacy clients see the unsupported target as a coverage gap, never as searched"
        );
        let row = &reply["coverage"]["agents"][1];
        assert_eq!(row["agent_id"], "agent-b");
        assert_eq!(row["state"], "unsupported", "{reply}");
        assert_eq!(row["reason"], "tool_contract_incompatible");
    }

    #[tokio::test]
    async fn a_route_level_not_found_is_unsupported_not_a_missing_resource() {
        let mut replies = BTreeMap::new();
        replies.insert(
            "agent-a".to_string(),
            Ok(serde_json::json!({"state": "not_found"})),
        );
        replies.insert(
            "agent-b".to_string(),
            Err(ToolError::not_found("this route does not exist")),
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
        .expect("route refusal is a typed answer");
        assert_eq!(reply["state"], "unavailable", "{reply}");
        assert_eq!(reply["coverage"]["complete"], false);
        let row = &reply["coverage"]["agents"][1];
        assert_eq!(row["state"], "unsupported", "{reply}");
        assert_eq!(
            row["reason"], "tool_not_advertised",
            "a missing route is never a resource absence: {reply}"
        );
    }

    #[tokio::test]
    async fn all_unsupported_candidates_are_incomplete_not_not_found() {
        let mut replies = BTreeMap::new();
        for agent_id in ["agent-a", "agent-b"] {
            replies.insert(
                agent_id.to_string(),
                Err(ToolError::unsupported(
                    "tool_contract_incompatible",
                    "changed contract",
                )),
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
        .expect("incomplete search");
        assert_eq!(reply["state"], "unavailable", "{reply}");
        assert_eq!(reply["coverage"]["complete"], false);
        assert_eq!(reply["coverage"]["searched_agents"], serde_json::json!([]));
        assert_eq!(
            reply["coverage"]["unavailable_agents"],
            serde_json::json!(["agent-a", "agent-b"])
        );
        assert!(reply["coverage"]["agents"]
            .as_array()
            .expect("agents")
            .iter()
            .all(|row| row["state"] == "unsupported"));
    }

    #[tokio::test]
    async fn a_pending_owner_answer_preserves_its_source_and_coverage() {
        let mut replies = BTreeMap::new();
        replies.insert(
            "agent-a".to_string(),
            Ok(serde_json::json!({
                "state": "pending",
                "conversation_id": "c1",
                "activity": "busy"
            })),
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
        .expect("pending answer");
        assert_eq!(reply["state"], "pending", "{reply}");
        assert_eq!(reply["activity"], "busy");
        assert_eq!(reply["coverage"]["complete"], true);
        assert_eq!(
            reply["coverage"]["searched_agents"],
            serde_json::json!(["agent-a", "agent-b"]),
            "a pending owner answer is still a searched candidate"
        );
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
        assert_eq!(reply["state"], "ready");
        assert_eq!(reply["items"].as_array().expect("items").len(), 2);
        assert_eq!(reply["items"][0]["agent_id"], "agent-a");
        assert_eq!(reply["items"][0]["resource_id"], "a1");
        assert_eq!(reply["items"][1]["agent_id"], "agent-b");
        assert_eq!(reply["items"][1]["resource_id"], "b1");
        assert_eq!(reply["has_more"], true);
        assert_eq!(
            reply["coverage"]["complete"], true,
            "both sources returned a valid page: {reply}"
        );
        assert_eq!(
            reply["coverage"]["searched_agents"],
            serde_json::json!(["agent-a", "agent-b"])
        );
        assert_eq!(
            reply["coverage"]["unavailable_agents"],
            serde_json::json!([])
        );
    }

    #[tokio::test]
    async fn a_fully_searched_empty_listing_is_ready_and_complete() {
        let mut replies = BTreeMap::new();
        for agent_id in ["agent-a", "agent-b"] {
            replies.insert(
                agent_id.to_string(),
                Ok(serde_json::json!({
                    "state": "ready",
                    "items": [],
                    "has_more": false,
                    "next_cursor": null,
                    "revision": "r1"
                })),
            );
        }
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
        .expect("empty listing");
        assert_eq!(reply["state"], "ready", "{reply}");
        assert_eq!(reply["items"], serde_json::json!([]));
        assert_eq!(reply["has_more"], false);
        assert_eq!(reply["coverage"]["complete"], true);
        assert_eq!(
            reply["coverage"]["searched_agents"],
            serde_json::json!(["agent-a", "agent-b"])
        );
    }

    #[tokio::test]
    async fn an_unsupported_list_source_is_a_typed_gap_without_a_cursor() {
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
            Err(ToolError::unsupported(
                "tool_contract_incompatible",
                "this Agent predates the listing contract",
            )),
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
        assert_eq!(reply["state"], "ready", "{reply}");
        assert_eq!(reply["items"][0]["agent_id"], "agent-a");
        assert_eq!(reply["coverage"]["complete"], false);
        assert_eq!(
            reply["coverage"]["searched_agents"],
            serde_json::json!(["agent-a"])
        );
        assert_eq!(
            reply["coverage"]["unavailable_agents"],
            serde_json::json!(["agent-b"])
        );
        let row = &reply["coverage"]["agents"][1];
        assert_eq!(row["state"], "unsupported");
        assert_eq!(row["reason"], "tool_contract_incompatible");
        assert_eq!(
            reply["has_more"], false,
            "a terminal unsupported source must not keep the cursor alive: {reply}"
        );
        assert_eq!(reply["next_cursor"], Value::Null);
    }

    #[tokio::test]
    async fn a_list_with_only_unsupported_sources_is_unavailable_with_coverage() {
        let mut replies = BTreeMap::new();
        for agent_id in ["agent-a", "agent-b"] {
            replies.insert(
                agent_id.to_string(),
                Err(ToolError::unsupported(
                    "tool_contract_incompatible",
                    "changed listing contract",
                )),
            );
        }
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
        .expect("unavailable listing");
        assert_eq!(reply["state"], "unavailable", "{reply}");
        assert_eq!(reply["items"], serde_json::json!([]));
        assert_eq!(reply["coverage"]["complete"], false);
        assert_eq!(reply["coverage"]["searched_agents"], serde_json::json!([]));
        assert_eq!(
            reply["coverage"]["unavailable_agents"],
            serde_json::json!(["agent-a", "agent-b"])
        );
        assert_eq!(reply["has_more"], false);
    }

    #[tokio::test]
    async fn a_route_level_not_found_list_source_is_not_an_empty_inventory() {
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
            Err(ToolError::not_found("this route does not exist")),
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
        .expect("route refusal listing");
        assert_eq!(reply["state"], "ready", "{reply}");
        assert_eq!(reply["coverage"]["complete"], false);
        let row = &reply["coverage"]["agents"][1];
        assert_eq!(row["state"], "unsupported");
        assert_eq!(row["reason"], "tool_not_advertised");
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
        assert_eq!(
            reply["has_more"], true,
            "the unavailable Agent stays retryable instead of becoming a done source"
        );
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
            capability_revision: None,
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
                    failures: 0,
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
