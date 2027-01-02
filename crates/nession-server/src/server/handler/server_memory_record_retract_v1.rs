//! One versioned Server Protocol Unit (`server.memory.record.retract` v1).
//! Route identity, version and execution policy are owned by routes.rs.

use nession_protocol::contracts::memory::v1::{
    AgentMemoryRecordRetractPayload, ServerMemoryRecordRetractPayload,
    ServerMemoryRecordRetractResponsePayload, SERVER_MEMORY_RECORD_RETRACT_WIRE,
};

use super::memory::{
    map_agent_memory_error, map_agent_rpc_error, memory_reply, memory_unauth_reply,
    parse_memory_payload, MEMORY_AGENT_RPC_TIMEOUT,
};
use super::{ConnectionHandler, HandlerAction, ProtocolMessage};
use crate::server::agent_rpc::AgentMemoryRecordRetractSpec;

impl ConnectionHandler {
    pub(super) async fn handle_client_memory_record_retract(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(memory_unauth_reply(
                &msg.id,
                SERVER_MEMORY_RECORD_RETRACT_WIRE,
            ));
        }
        let payload: ServerMemoryRecordRetractPayload =
            match parse_memory_payload(&msg.id, SERVER_MEMORY_RECORD_RETRACT_WIRE, msg.payload) {
                Ok(p) => p,
                Err(reply) => return Ok(reply),
            };
        let agent_id = payload.agent_id.trim().to_string();
        if payload.memory_id.trim().is_empty()
            || payload.reason.trim().is_empty()
            || payload.retracted_by.trim().is_empty()
        {
            return Ok(memory_reply(
                &msg.id,
                SERVER_MEMORY_RECORD_RETRACT_WIRE,
                &ServerMemoryRecordRetractResponsePayload {
                    success: false,
                    agent_id,
                    memory_id: None,
                    status: None,
                    retracted_at: None,
                    retracted_by: None,
                    reason: None,
                    fts_removed: false,
                    error_kind: Some("invalid_argument".into()),
                    error: Some("memory_id, reason, and retracted_by must not be empty".into()),
                },
            ));
        }
        if let Err((kind, message)) = self
            .ensure_project_memory_enabled(payload.project_id.as_deref())
            .await
        {
            return Ok(memory_reply(
                &msg.id,
                SERVER_MEMORY_RECORD_RETRACT_WIRE,
                &ServerMemoryRecordRetractResponsePayload {
                    success: false,
                    agent_id,
                    memory_id: None,
                    status: None,
                    retracted_at: None,
                    retracted_by: None,
                    reason: None,
                    fts_removed: false,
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
                    SERVER_MEMORY_RECORD_RETRACT_WIRE,
                    &ServerMemoryRecordRetractResponsePayload {
                        success: false,
                        agent_id,
                        memory_id: None,
                        status: None,
                        retracted_at: None,
                        retracted_by: None,
                        reason: None,
                        fts_removed: false,
                        error_kind: Some(kind.into()),
                        error: Some(message),
                    },
                ));
            }
        };
        let Some(target) = targets.first() else {
            return Ok(memory_reply(
                &msg.id,
                SERVER_MEMORY_RECORD_RETRACT_WIRE,
                &ServerMemoryRecordRetractResponsePayload {
                    success: false,
                    agent_id,
                    memory_id: None,
                    status: None,
                    retracted_at: None,
                    retracted_by: None,
                    reason: None,
                    fts_removed: false,
                    error_kind: Some("unavailable".into()),
                    error: Some("agent unavailable".into()),
                },
            ));
        };
        if !target.online {
            return Ok(memory_reply(
                &msg.id,
                SERVER_MEMORY_RECORD_RETRACT_WIRE,
                &ServerMemoryRecordRetractResponsePayload {
                    success: false,
                    agent_id,
                    memory_id: None,
                    status: None,
                    retracted_at: None,
                    retracted_by: None,
                    reason: None,
                    fts_removed: false,
                    error_kind: Some("unavailable".into()),
                    error: Some("agent offline".into()),
                },
            ));
        }
        let req = AgentMemoryRecordRetractPayload {
            memory_id: payload.memory_id,
            reason: payload.reason,
            retracted_by: payload.retracted_by,
            purge_scheduled_at: payload.purge_scheduled_at,
            scrub_body: payload.scrub_body,
        };
        match self
            .call_agent_typed::<AgentMemoryRecordRetractSpec>(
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
                        || ("backend".to_string(), "retract failed".to_string()),
                        map_agent_memory_error,
                    );
                    (Some(k), Some(m))
                };
                Ok(memory_reply(
                    &msg.id,
                    SERVER_MEMORY_RECORD_RETRACT_WIRE,
                    &ServerMemoryRecordRetractResponsePayload {
                        success: resp.ok,
                        agent_id,
                        memory_id: resp.memory_id,
                        status: resp.status,
                        retracted_at: resp.retracted_at,
                        retracted_by: resp.retracted_by,
                        reason: resp.reason,
                        fts_removed: resp.fts_removed,
                        error_kind,
                        error,
                    },
                ))
            }
            Err(err) => {
                let (kind, message) = map_agent_rpc_error(&err);
                Ok(memory_reply(
                    &msg.id,
                    SERVER_MEMORY_RECORD_RETRACT_WIRE,
                    &ServerMemoryRecordRetractResponsePayload {
                        success: false,
                        agent_id,
                        memory_id: None,
                        status: None,
                        retracted_at: None,
                        retracted_by: None,
                        reason: None,
                        fts_removed: false,
                        error_kind: Some(kind.into()),
                        error: Some(message),
                    },
                ))
            }
        }
    }
}
