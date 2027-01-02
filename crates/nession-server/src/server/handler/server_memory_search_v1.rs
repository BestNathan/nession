//! One versioned Server Protocol Unit (`server.memory.search` v1).
//! Route identity, version and execution policy are owned by routes.rs.

use futures_util::stream::{self, StreamExt};
use nession_protocol::contracts::memory::v1::{
    AgentMemorySearchPayload, ServerMemoryAgentCoverageDto, ServerMemorySearchHitDto,
    ServerMemorySearchPayload, ServerMemorySearchResponsePayload, SERVER_MEMORY_SEARCH_WIRE,
};

use super::memory::{
    map_agent_memory_error, map_agent_rpc_error, memory_reply, memory_unauth_reply,
    parse_memory_payload, MEMORY_AGENT_RPC_TIMEOUT, MEMORY_FANOUT_CONCURRENCY,
};
use super::{ConnectionHandler, HandlerAction, ProtocolMessage};
use crate::server::agent_rpc::AgentMemorySearchSpec;

impl ConnectionHandler {
    pub(super) async fn handle_client_memory_search(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(memory_unauth_reply(&msg.id, SERVER_MEMORY_SEARCH_WIRE));
        }
        let payload: ServerMemorySearchPayload =
            match parse_memory_payload(&msg.id, SERVER_MEMORY_SEARCH_WIRE, msg.payload) {
                Ok(p) => p,
                Err(reply) => return Ok(reply),
            };
        if let Err((kind, message)) = self
            .ensure_project_memory_enabled(payload.project_id.as_deref())
            .await
        {
            return Ok(memory_reply(
                &msg.id,
                SERVER_MEMORY_SEARCH_WIRE,
                &ServerMemorySearchResponsePayload {
                    success: false,
                    hits: Vec::new(),
                    coverage: Vec::new(),
                    complete: false,
                    error_kind: Some(kind.into()),
                    error: Some(message),
                },
            ));
        }

        let targets = match self
            .resolve_memory_target_agents(payload.agent_id.as_deref())
            .await
        {
            Ok(list) => list,
            Err((kind, error)) => {
                return Ok(memory_reply(
                    &msg.id,
                    SERVER_MEMORY_SEARCH_WIRE,
                    &ServerMemorySearchResponsePayload {
                        success: false,
                        hits: Vec::new(),
                        coverage: Vec::new(),
                        complete: false,
                        error_kind: Some(kind.into()),
                        error: Some(error),
                    },
                ));
            }
        };

        let explicit_single = payload
            .agent_id
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        let limit = payload.limit.unwrap_or(20).clamp(1, 100);
        let agent_req = AgentMemorySearchPayload {
            text: payload.text,
            kinds: payload.kinds,
            scopes: payload.scopes,
            statuses: payload.statuses,
            project_id: payload.project_id,
            updated_after: payload.updated_after,
            updated_before: payload.updated_before,
            limit: Some(limit),
            rebuild_index: payload.rebuild_index,
        };

        type SearchTargetOutcome = (
            ServerMemoryAgentCoverageDto,
            Vec<ServerMemorySearchHitDto>,
            Option<(String, String)>,
        );

        let handler = self.clone();
        let results: Vec<SearchTargetOutcome> = stream::iter(targets)
            .map(|target| {
                let handler = handler.clone();
                let req = agent_req.clone();
                async move {
                    if !target.online {
                        return (
                            ServerMemoryAgentCoverageDto {
                                agent_id: target.agent_id,
                                state: "unavailable".into(),
                                result_count: 0,
                                detail: Some("agent offline".into()),
                            },
                            Vec::new(),
                            Some(("unavailable".to_string(), "agent offline".to_string())),
                        );
                    }
                    match handler
                        .call_agent_typed::<AgentMemorySearchSpec>(
                            &target.agent_id,
                            &req,
                            MEMORY_AGENT_RPC_TIMEOUT,
                        )
                        .await
                    {
                        Ok(resp) if resp.ok => {
                            let agent_id = target.agent_id;
                            let hits: Vec<ServerMemorySearchHitDto> = resp
                                .hits
                                .into_iter()
                                .map(|h| ServerMemorySearchHitDto {
                                    agent_id: agent_id.clone(),
                                    memory_id: h.memory_id,
                                    kind: h.kind,
                                    scope: h.scope,
                                    project_id: h.project_id,
                                    claim_key: h.claim_key,
                                    version: h.version,
                                    status: h.status,
                                    title: h.title,
                                    updated_at: h.updated_at,
                                    score: h.score,
                                    snippet: h.snippet,
                                })
                                .collect();
                            let count = u64::try_from(hits.len()).unwrap_or(u64::MAX);
                            (
                                ServerMemoryAgentCoverageDto {
                                    agent_id,
                                    state: "searched".into(),
                                    result_count: count,
                                    detail: None,
                                },
                                hits,
                                None,
                            )
                        }
                        Ok(resp) => {
                            let (kind, msg) = resp.error.as_ref().map_or_else(
                                || {
                                    (
                                        "backend".to_string(),
                                        "agent memory search failed".to_string(),
                                    )
                                },
                                map_agent_memory_error,
                            );
                            let state = if kind == "memory_disabled" {
                                "disabled"
                            } else {
                                "error"
                            };
                            (
                                ServerMemoryAgentCoverageDto {
                                    agent_id: target.agent_id,
                                    state: state.into(),
                                    result_count: 0,
                                    detail: Some(msg.clone()),
                                },
                                Vec::new(),
                                Some((kind, msg)),
                            )
                        }
                        Err(err) => {
                            let (kind, msg) = map_agent_rpc_error(&err);
                            let state = if kind == "unsupported" {
                                "unsupported"
                            } else if kind == "unavailable" || kind == "timeout" {
                                "unavailable"
                            } else {
                                "error"
                            };
                            (
                                ServerMemoryAgentCoverageDto {
                                    agent_id: target.agent_id,
                                    state: state.into(),
                                    result_count: 0,
                                    detail: Some(msg.clone()),
                                },
                                Vec::new(),
                                Some((kind.to_string(), msg)),
                            )
                        }
                    }
                }
            })
            .buffer_unordered(MEMORY_FANOUT_CONCURRENCY)
            .collect()
            .await;

        let mut coverage = Vec::with_capacity(results.len());
        let mut hits = Vec::new();
        let mut first_error = None;
        for (cov, agent_hits, err) in results {
            coverage.push(cov);
            hits.extend(agent_hits);
            if first_error.is_none() {
                first_error = err;
            }
        }
        coverage.sort_by(|a, b| a.agent_id.cmp(&b.agent_id));
        hits.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.agent_id.cmp(&b.agent_id))
                .then_with(|| a.memory_id.cmp(&b.memory_id))
        });
        hits.truncate(limit as usize);

        let complete = coverage.iter().all(|c| c.state == "searched");
        if explicit_single {
            if let Some((kind, err_msg)) = first_error {
                return Ok(memory_reply(
                    &msg.id,
                    SERVER_MEMORY_SEARCH_WIRE,
                    &ServerMemorySearchResponsePayload {
                        success: false,
                        hits: Vec::new(),
                        coverage,
                        complete: false,
                        error_kind: Some(kind),
                        error: Some(err_msg),
                    },
                ));
            }
        }

        Ok(memory_reply(
            &msg.id,
            SERVER_MEMORY_SEARCH_WIRE,
            &ServerMemorySearchResponsePayload {
                success: true,
                hits,
                coverage,
                complete,
                error_kind: None,
                error: None,
            },
        ))
    }
}
