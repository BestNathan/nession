//! One versioned Server Protocol Unit (`server.memory.status` v1).
//! Route identity, version and execution policy are owned by routes.rs.

use futures_util::stream::{self, StreamExt};
use nession_protocol::contracts::memory::v1::{
    AgentMemoryStatusPayload, ServerMemoryAgentStatusDto, ServerMemoryProjectPolicy,
    ServerMemoryProjectPolicySummary, ServerMemoryStatusPayload, ServerMemoryStatusResponsePayload,
    SERVER_MEMORY_STATUS_WIRE,
};

use super::memory::{
    map_agent_rpc_error, memory_reply, memory_unauth_reply, parse_memory_payload,
    MEMORY_AGENT_RPC_TIMEOUT, MEMORY_FANOUT_CONCURRENCY,
};
use super::{ConnectionHandler, HandlerAction, ProtocolMessage};
use crate::server::agent_rpc::AgentMemoryStatusSpec;

impl ConnectionHandler {
    pub(super) async fn handle_client_memory_status(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(memory_unauth_reply(&msg.id, SERVER_MEMORY_STATUS_WIRE));
        }
        let payload: ServerMemoryStatusPayload =
            match parse_memory_payload(&msg.id, SERVER_MEMORY_STATUS_WIRE, msg.payload) {
                Ok(p) => p,
                Err(reply) => return Ok(reply),
            };

        let (policy, shard_catalog) = if let Some(project_id) = payload
            .project_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            match self.db.get_project_memory_policy(project_id).await {
                Ok(Some(stored)) => (Some(stored.policy), stored.shard_catalog),
                Ok(None) => (
                    Some(ServerMemoryProjectPolicy::default_for_project(project_id)),
                    None,
                ),
                Err(err) => {
                    return Ok(memory_reply(
                        &msg.id,
                        SERVER_MEMORY_STATUS_WIRE,
                        &ServerMemoryStatusResponsePayload {
                            success: false,
                            policy: None,
                            shard_catalog: None,
                            policies: Vec::new(),
                            agents: Vec::new(),
                            error_kind: Some("internal".into()),
                            error: Some(format!("failed to read memory policy: {err}")),
                        },
                    ));
                }
            }
        } else {
            (None, None)
        };

        let policies = match self.db.list_project_memory_policies().await {
            Ok(rows) => rows
                .into_iter()
                .map(|stored| ServerMemoryProjectPolicySummary {
                    project_id: stored.policy.project_id,
                    enabled: stored.policy.enabled,
                    revision: stored.policy.revision,
                    target_repo_url: stored.policy.target_repo_url,
                    active_shard: stored
                        .shard_catalog
                        .as_ref()
                        .map(|c| c.active_shard.clone()),
                    shard_count: stored
                        .shard_catalog
                        .as_ref()
                        .map_or(0, |c| u64::try_from(c.shards.len()).unwrap_or(u64::MAX)),
                    updated_at_ms: stored.policy.updated_at_ms,
                })
                .collect(),
            Err(err) => {
                return Ok(memory_reply(
                    &msg.id,
                    SERVER_MEMORY_STATUS_WIRE,
                    &ServerMemoryStatusResponsePayload {
                        success: false,
                        policy,
                        shard_catalog,
                        policies: Vec::new(),
                        agents: Vec::new(),
                        error_kind: Some("internal".into()),
                        error: Some(format!("failed to list memory policies: {err}")),
                    },
                ));
            }
        };

        let targets = match self
            .resolve_memory_target_agents(payload.agent_id.as_deref())
            .await
        {
            Ok(list) => list,
            Err((kind, error)) => {
                return Ok(memory_reply(
                    &msg.id,
                    SERVER_MEMORY_STATUS_WIRE,
                    &ServerMemoryStatusResponsePayload {
                        success: false,
                        policy,
                        shard_catalog,
                        policies,
                        agents: Vec::new(),
                        error_kind: Some(kind.into()),
                        error: Some(error),
                    },
                ));
            }
        };

        let handler = self.clone();
        let req = AgentMemoryStatusPayload {};
        let mut agents: Vec<ServerMemoryAgentStatusDto> = stream::iter(targets)
            .map(|target| {
                let handler = handler.clone();
                let req = req.clone();
                async move {
                    if !target.online {
                        return ServerMemoryAgentStatusDto {
                            agent_id: target.agent_id,
                            online: false,
                            reachable: false,
                            status: None,
                            error: Some("agent offline".into()),
                        };
                    }
                    match handler
                        .call_agent_typed::<AgentMemoryStatusSpec>(
                            &target.agent_id,
                            &req,
                            MEMORY_AGENT_RPC_TIMEOUT,
                        )
                        .await
                    {
                        Ok(status) => ServerMemoryAgentStatusDto {
                            agent_id: target.agent_id,
                            online: true,
                            reachable: true,
                            status: Some(status),
                            error: None,
                        },
                        Err(err) => {
                            let (_kind, message) = map_agent_rpc_error(&err);
                            ServerMemoryAgentStatusDto {
                                agent_id: target.agent_id,
                                online: true,
                                reachable: false,
                                status: None,
                                error: Some(message),
                            }
                        }
                    }
                }
            })
            .buffer_unordered(MEMORY_FANOUT_CONCURRENCY)
            .collect()
            .await;
        agents.sort_by(|a, b| a.agent_id.cmp(&b.agent_id));

        Ok(memory_reply(
            &msg.id,
            SERVER_MEMORY_STATUS_WIRE,
            &ServerMemoryStatusResponsePayload {
                success: true,
                policy,
                shard_catalog,
                policies,
                agents,
                error_kind: None,
                error: None,
            },
        ))
    }
}
