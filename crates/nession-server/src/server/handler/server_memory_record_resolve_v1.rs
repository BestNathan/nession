//! One versioned Server Protocol Unit (`server.memory.record.resolve` v1).
//! Route identity, version and execution policy are owned by routes.rs.

use nession_protocol::contracts::memory::v1::{
    AgentMemoryRecordResolvePayload, MemoryRecordInputDto,
    ServerMemoryRecordMutationResponsePayload, ServerMemoryRecordResolvePayload,
    SERVER_MEMORY_RECORD_RESOLVE_WIRE,
};

use super::memory::{
    map_agent_memory_error, map_agent_rpc_error, memory_reply, memory_unauth_reply,
    parse_memory_payload, validate_curated_record_preflight, MEMORY_AGENT_RPC_TIMEOUT,
};
use super::{ConnectionHandler, HandlerAction, ProtocolMessage};
use crate::server::agent_rpc::AgentMemoryRecordResolveSpec;

impl ConnectionHandler {
    pub(super) async fn handle_client_memory_record_resolve(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(memory_unauth_reply(
                &msg.id,
                SERVER_MEMORY_RECORD_RESOLVE_WIRE,
            ));
        }
        let payload: ServerMemoryRecordResolvePayload =
            match parse_memory_payload(&msg.id, SERVER_MEMORY_RECORD_RESOLVE_WIRE, msg.payload) {
                Ok(p) => p,
                Err(reply) => return Ok(reply),
            };
        let agent_id = payload.agent_id.trim().to_string();
        let preflight = MemoryRecordInputDto {
            memory_id: payload.new_memory_id.clone(),
            kind: payload.kind,
            scope: payload.scope,
            project_id: payload.project_id.clone(),
            claim_key: payload.claim_key.clone(),
            version: 1,
            title: payload.title.clone(),
            tags: payload.tags.clone(),
            provenance: payload.provenance.clone(),
            body_md: payload.body_md.clone(),
        };
        if let Err((kind, message)) = validate_curated_record_preflight(&preflight, true) {
            return Ok(memory_reply(
                &msg.id,
                SERVER_MEMORY_RECORD_RESOLVE_WIRE,
                &ServerMemoryRecordMutationResponsePayload {
                    success: false,
                    agent_id,
                    outcome: None,
                    record: None,
                    conflicted_ids: Vec::new(),
                    superseded_ids: Vec::new(),
                    conflict_proposal_path: None,
                    fts_rebuilt: false,
                    error_kind: Some(kind.into()),
                    error: Some(message),
                },
            ));
        }
        if let Err((kind, message)) = self
            .ensure_project_memory_enabled(payload.project_id.as_deref())
            .await
        {
            return Ok(memory_reply(
                &msg.id,
                SERVER_MEMORY_RECORD_RESOLVE_WIRE,
                &ServerMemoryRecordMutationResponsePayload {
                    success: false,
                    agent_id,
                    outcome: None,
                    record: None,
                    conflicted_ids: Vec::new(),
                    superseded_ids: Vec::new(),
                    conflict_proposal_path: None,
                    fts_rebuilt: false,
                    error_kind: Some(kind.into()),
                    error: Some(message),
                },
            ));
        }
        let targets = match self.resolve_memory_target_agents(Some(&agent_id)).await {
            Ok(t) => t,
            Err((kind, message)) => {
                return Ok(memory_reply(
                    &msg.id,
                    SERVER_MEMORY_RECORD_RESOLVE_WIRE,
                    &ServerMemoryRecordMutationResponsePayload {
                        success: false,
                        agent_id,
                        outcome: None,
                        record: None,
                        conflicted_ids: Vec::new(),
                        superseded_ids: Vec::new(),
                        conflict_proposal_path: None,
                        fts_rebuilt: false,
                        error_kind: Some(kind.into()),
                        error: Some(message),
                    },
                ));
            }
        };
        let Some(target) = targets.first() else {
            return Ok(memory_reply(
                &msg.id,
                SERVER_MEMORY_RECORD_RESOLVE_WIRE,
                &ServerMemoryRecordMutationResponsePayload {
                    success: false,
                    agent_id,
                    outcome: None,
                    record: None,
                    conflicted_ids: Vec::new(),
                    superseded_ids: Vec::new(),
                    conflict_proposal_path: None,
                    fts_rebuilt: false,
                    error_kind: Some("unavailable".into()),
                    error: Some("agent unavailable".into()),
                },
            ));
        };
        if !target.online {
            return Ok(memory_reply(
                &msg.id,
                SERVER_MEMORY_RECORD_RESOLVE_WIRE,
                &ServerMemoryRecordMutationResponsePayload {
                    success: false,
                    agent_id,
                    outcome: None,
                    record: None,
                    conflicted_ids: Vec::new(),
                    superseded_ids: Vec::new(),
                    conflict_proposal_path: None,
                    fts_rebuilt: false,
                    error_kind: Some("unavailable".into()),
                    error: Some("agent offline".into()),
                },
            ));
        }
        let req = AgentMemoryRecordResolvePayload {
            claim_key: payload.claim_key,
            scope: payload.scope,
            project_id: payload.project_id,
            new_memory_id: payload.new_memory_id,
            kind: payload.kind,
            title: payload.title,
            tags: payload.tags,
            provenance: payload.provenance,
            body_md: payload.body_md,
        };
        match self
            .call_agent_typed::<AgentMemoryRecordResolveSpec>(
                &target.agent_id,
                &req,
                MEMORY_AGENT_RPC_TIMEOUT,
            )
            .await
        {
            Ok(resp) => {
                let (error_kind, error) = if resp.ok {
                    (None, None)
                } else {
                    let (k, m) = resp.error.as_ref().map_or_else(
                        || ("backend".to_string(), "resolve failed".to_string()),
                        map_agent_memory_error,
                    );
                    (Some(k), Some(m))
                };
                Ok(memory_reply(
                    &msg.id,
                    SERVER_MEMORY_RECORD_RESOLVE_WIRE,
                    &ServerMemoryRecordMutationResponsePayload {
                        success: resp.ok,
                        agent_id,
                        outcome: resp.outcome,
                        record: resp.record,
                        conflicted_ids: resp.conflicted_ids,
                        superseded_ids: resp.superseded_ids,
                        conflict_proposal_path: resp.conflict_proposal_path,
                        fts_rebuilt: resp.fts_rebuilt,
                        error_kind,
                        error,
                    },
                ))
            }
            Err(err) => {
                let (kind, message) = map_agent_rpc_error(&err);
                Ok(memory_reply(
                    &msg.id,
                    SERVER_MEMORY_RECORD_RESOLVE_WIRE,
                    &ServerMemoryRecordMutationResponsePayload {
                        success: false,
                        agent_id,
                        outcome: None,
                        record: None,
                        conflicted_ids: Vec::new(),
                        superseded_ids: Vec::new(),
                        conflict_proposal_path: None,
                        fts_rebuilt: false,
                        error_kind: Some(kind.into()),
                        error: Some(message),
                    },
                ))
            }
        }
    }
}
