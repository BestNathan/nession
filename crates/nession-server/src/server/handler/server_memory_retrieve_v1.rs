//! One versioned Server Protocol Unit (`server.memory.retrieve` v1).
//! Route identity, version and execution policy are owned by routes.rs.

use futures_util::stream::{self, StreamExt};
use nession_protocol::contracts::memory::v1::{
    AgentMemoryRetrievePayload, MemoryColdFetchTriggerKind, MemoryRetrievalCoverageDto,
    ServerMemoryAgentCoverageDto, ServerMemoryColdArchivePointerDto, ServerMemoryCuratedRecordDto,
    ServerMemoryHotConversationDto, ServerMemoryRetrievePayload,
    ServerMemoryRetrieveResponsePayload, MEMORY_DEFAULT_HOT_WINDOW_DAYS, MEMORY_MAX_HOT_BYTES,
    MEMORY_MAX_HOT_TOKENS, SERVER_MEMORY_RETRIEVE_WIRE,
};

use super::memory::{
    map_agent_memory_error, map_agent_rpc_error, memory_reply, memory_unauth_reply,
    parse_memory_payload, MEMORY_AGENT_RPC_TIMEOUT, MEMORY_FANOUT_CONCURRENCY,
};
use super::{ConnectionHandler, HandlerAction, ProtocolMessage};
use crate::server::agent_rpc::AgentMemoryRetrieveSpec;

impl ConnectionHandler {
    pub(super) async fn handle_client_memory_retrieve(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(memory_unauth_reply(&msg.id, SERVER_MEMORY_RETRIEVE_WIRE));
        }
        let payload: ServerMemoryRetrievePayload =
            match parse_memory_payload(&msg.id, SERVER_MEMORY_RETRIEVE_WIRE, msg.payload) {
                Ok(p) => p,
                Err(reply) => return Ok(reply),
            };
        if let Err((kind, message)) = self
            .ensure_project_memory_enabled(payload.project_id.as_deref())
            .await
        {
            return Ok(memory_reply(
                &msg.id,
                SERVER_MEMORY_RETRIEVE_WIRE,
                &ServerMemoryRetrieveResponsePayload {
                    success: false,
                    curated_records: Vec::new(),
                    hot_conversations: Vec::new(),
                    cold_archive_omitted: Vec::new(),
                    cold_fetch_results: Vec::new(),
                    coverage: MemoryRetrievalCoverageDto::default(),
                    agents: Vec::new(),
                    complete: false,
                    error_kind: Some(kind.into()),
                    error: Some(message),
                },
            ));
        }

        // Enforce <=7d default hot window and bounded non-bulk relay caps at Server boundary.
        let hot_window_days = payload
            .hot_window_days
            .unwrap_or(MEMORY_DEFAULT_HOT_WINDOW_DAYS);
        if !(0..=MEMORY_DEFAULT_HOT_WINDOW_DAYS).contains(&hot_window_days) {
            return Ok(memory_reply(
                &msg.id,
                SERVER_MEMORY_RETRIEVE_WIRE,
                &ServerMemoryRetrieveResponsePayload {
                    success: false,
                    curated_records: Vec::new(),
                    hot_conversations: Vec::new(),
                    cold_archive_omitted: Vec::new(),
                    cold_fetch_results: Vec::new(),
                    coverage: MemoryRetrievalCoverageDto::default(),
                    agents: Vec::new(),
                    complete: false,
                    error_kind: Some("invalid_argument".into()),
                    error: Some(format!(
                        "hot_window_days must be 0..={MEMORY_DEFAULT_HOT_WINDOW_DAYS}; use explicit cold_fetch trigger for >7d archive"
                    )),
                },
            ));
        }
        if let Some(max_bytes) = payload.max_hot_bytes {
            if max_bytes > MEMORY_MAX_HOT_BYTES {
                return Ok(memory_reply(
                    &msg.id,
                    SERVER_MEMORY_RETRIEVE_WIRE,
                    &ServerMemoryRetrieveResponsePayload {
                        success: false,
                        curated_records: Vec::new(),
                        hot_conversations: Vec::new(),
                        cold_archive_omitted: Vec::new(),
                        cold_fetch_results: Vec::new(),
                        coverage: MemoryRetrievalCoverageDto::default(),
                        agents: Vec::new(),
                        complete: false,
                        error_kind: Some("invalid_argument".into()),
                        error: Some(format!(
                            "max_hot_bytes ({max_bytes}) exceeds Server relay bound ({MEMORY_MAX_HOT_BYTES}); Server never relays bulk P0 transcripts"
                        )),
                    },
                ));
            }
        }
        if let Some(max_tokens) = payload.max_hot_tokens {
            if max_tokens > MEMORY_MAX_HOT_TOKENS {
                return Ok(memory_reply(
                    &msg.id,
                    SERVER_MEMORY_RETRIEVE_WIRE,
                    &ServerMemoryRetrieveResponsePayload {
                        success: false,
                        curated_records: Vec::new(),
                        hot_conversations: Vec::new(),
                        cold_archive_omitted: Vec::new(),
                        cold_fetch_results: Vec::new(),
                        coverage: MemoryRetrievalCoverageDto::default(),
                        agents: Vec::new(),
                        complete: false,
                        error_kind: Some("invalid_argument".into()),
                        error: Some(format!(
                            "max_hot_tokens ({max_tokens}) exceeds maximum ({MEMORY_MAX_HOT_TOKENS})"
                        )),
                    },
                ));
            }
        }
        if let Some(ref cf) = payload.cold_fetch {
            let valid_trigger = match cf.trigger.kind {
                MemoryColdFetchTriggerKind::ExplicitRequest => cf
                    .trigger
                    .reason
                    .as_deref()
                    .is_some_and(|r| !r.trim().is_empty()),
                MemoryColdFetchTriggerKind::ProvenanceDrillDown => cf
                    .trigger
                    .memory_id
                    .as_deref()
                    .is_some_and(|m| !m.trim().is_empty()),
            };
            if !valid_trigger {
                return Ok(memory_reply(
                    &msg.id,
                    SERVER_MEMORY_RETRIEVE_WIRE,
                    &ServerMemoryRetrieveResponsePayload {
                        success: false,
                        curated_records: Vec::new(),
                        hot_conversations: Vec::new(),
                        cold_archive_omitted: Vec::new(),
                        cold_fetch_results: Vec::new(),
                        coverage: MemoryRetrievalCoverageDto::default(),
                        agents: Vec::new(),
                        complete: false,
                        error_kind: Some("invalid_argument".into()),
                        error: Some(
                            "cold_fetch requires an explicit reason (explicit_request) or memory_id (provenance_drill_down)".into(),
                        ),
                    },
                ));
            }
        }

        let explicit_single = payload
            .agent_id
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        let targets = match self
            .resolve_memory_target_agents(payload.agent_id.as_deref())
            .await
        {
            Ok(list) => list,
            Err((kind, error)) => {
                return Ok(memory_reply(
                    &msg.id,
                    SERVER_MEMORY_RETRIEVE_WIRE,
                    &ServerMemoryRetrieveResponsePayload {
                        success: false,
                        curated_records: Vec::new(),
                        hot_conversations: Vec::new(),
                        cold_archive_omitted: Vec::new(),
                        cold_fetch_results: Vec::new(),
                        coverage: MemoryRetrievalCoverageDto::default(),
                        agents: Vec::new(),
                        complete: false,
                        error_kind: Some(kind.into()),
                        error: Some(error),
                    },
                ));
            }
        };

        let agent_req = AgentMemoryRetrievePayload {
            query_text: payload.query_text,
            kinds: payload.kinds,
            scopes: payload.scopes,
            project_id: payload.project_id,
            provider_id: payload.provider_id,
            storage_scope_id: payload.storage_scope_id,
            conversation_id: payload.conversation_id,
            hot_window_days: Some(hot_window_days),
            max_hot_bytes: Some(payload.max_hot_bytes.unwrap_or(MEMORY_MAX_HOT_BYTES)),
            max_hot_tokens: Some(payload.max_hot_tokens.unwrap_or(MEMORY_MAX_HOT_TOKENS)),
            max_curated_records: payload.max_curated_records,
            cold_fetch: payload.cold_fetch,
        };

        let handler = self.clone();
        let results = stream::iter(targets)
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
                            None,
                            Some(("unavailable".to_string(), "agent offline".to_string())),
                        );
                    }
                    match handler
                        .call_agent_typed::<AgentMemoryRetrieveSpec>(
                            &target.agent_id,
                            &req,
                            MEMORY_AGENT_RPC_TIMEOUT,
                        )
                        .await
                    {
                        Ok(resp) if resp.ok => {
                            let count = u64::try_from(
                                resp.curated_records.len() + resp.hot_conversations.len(),
                            )
                            .unwrap_or(u64::MAX);
                            (
                                ServerMemoryAgentCoverageDto {
                                    agent_id: target.agent_id,
                                    state: "retrieved".into(),
                                    result_count: count,
                                    detail: None,
                                },
                                Some(resp),
                                None,
                            )
                        }
                        Ok(resp) => {
                            let (kind, msg) = resp.error.as_ref().map_or_else(
                                || {
                                    (
                                        "backend".to_string(),
                                        "agent memory retrieve failed".to_string(),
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
                                None,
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
                                None,
                                Some((kind.to_string(), msg)),
                            )
                        }
                    }
                }
            })
            .buffer_unordered(MEMORY_FANOUT_CONCURRENCY)
            .collect::<Vec<_>>()
            .await;

        let mut agents = Vec::with_capacity(results.len());
        let mut curated_records = Vec::new();
        let mut hot_conversations = Vec::new();
        let mut cold_archive_omitted = Vec::new();
        let mut cold_fetch_results = Vec::new();
        let mut coverage = MemoryRetrievalCoverageDto::default();
        let mut first_error = None;

        for (cov, maybe_resp, err) in results {
            let agent_id = cov.agent_id.clone();
            agents.push(cov);
            if let Some(resp) = maybe_resp {
                for rec in resp.curated_records {
                    curated_records.push(ServerMemoryCuratedRecordDto {
                        agent_id: agent_id.clone(),
                        memory_id: rec.memory_id,
                        kind: rec.kind,
                        scope: rec.scope,
                        project_id: rec.project_id,
                        claim_key: rec.claim_key,
                        version: rec.version,
                        status: rec.status,
                        title: rec.title,
                        tags: rec.tags,
                        body_md: rec.body_md,
                        updated_at: rec.updated_at,
                        provenance_count: rec.provenance_count,
                    });
                }
                for conv in resp.hot_conversations {
                    hot_conversations.push(ServerMemoryHotConversationDto {
                        agent_id: agent_id.clone(),
                        provider_id: conv.provider_id,
                        storage_scope_id: conv.storage_scope_id,
                        conversation_id: conv.conversation_id,
                        last_activity_at: conv.last_activity_at,
                        bytes_returned: conv.bytes_returned,
                        estimated_tokens: conv.estimated_tokens,
                        lines: conv.lines,
                    });
                }
                for ptr in resp.cold_archive_omitted {
                    cold_archive_omitted.push(ServerMemoryColdArchivePointerDto {
                        agent_id: agent_id.clone(),
                        provider_id: ptr.provider_id,
                        storage_scope_id: ptr.storage_scope_id,
                        conversation_id: ptr.conversation_id,
                        last_activity_at: ptr.last_activity_at,
                        source_generation: ptr.source_generation,
                        year: ptr.year,
                        month: ptr.month,
                        resolved_shard: ptr.resolved_shard,
                    });
                }
                if let Some(cf_res) = resp.cold_fetch_result {
                    cold_fetch_results.push(cf_res);
                }
                coverage.hot_included = coverage
                    .hot_included
                    .saturating_add(resp.coverage.hot_included);
                coverage.hot_budget_truncated = coverage
                    .hot_budget_truncated
                    .saturating_add(resp.coverage.hot_budget_truncated);
                coverage.cold_filtered = coverage
                    .cold_filtered
                    .saturating_add(resp.coverage.cold_filtered);
                coverage.pruned_or_unavailable = coverage
                    .pruned_or_unavailable
                    .saturating_add(resp.coverage.pruned_or_unavailable);
                coverage.absent_or_empty = coverage
                    .absent_or_empty
                    .saturating_add(resp.coverage.absent_or_empty);
                coverage.cold_segments_fetched = coverage
                    .cold_segments_fetched
                    .saturating_add(resp.coverage.cold_segments_fetched);
            }
            if first_error.is_none() {
                first_error = err;
            }
        }
        agents.sort_by(|a, b| a.agent_id.cmp(&b.agent_id));
        let complete = agents.iter().all(|a| a.state == "retrieved");

        if explicit_single {
            if let Some((kind, err_msg)) = first_error {
                return Ok(memory_reply(
                    &msg.id,
                    SERVER_MEMORY_RETRIEVE_WIRE,
                    &ServerMemoryRetrieveResponsePayload {
                        success: false,
                        curated_records: Vec::new(),
                        hot_conversations: Vec::new(),
                        cold_archive_omitted: Vec::new(),
                        cold_fetch_results: Vec::new(),
                        coverage,
                        agents,
                        complete: false,
                        error_kind: Some(kind),
                        error: Some(err_msg),
                    },
                ));
            }
        }

        Ok(memory_reply(
            &msg.id,
            SERVER_MEMORY_RETRIEVE_WIRE,
            &ServerMemoryRetrieveResponsePayload {
                success: true,
                curated_records,
                hot_conversations,
                cold_archive_omitted,
                cold_fetch_results,
                coverage,
                agents,
                complete,
                error_kind: None,
                error: None,
            },
        ))
    }
}
