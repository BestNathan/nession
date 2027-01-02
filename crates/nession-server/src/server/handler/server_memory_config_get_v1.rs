//! One versioned Server Protocol Unit (`server.memory.config.get` v1).
//! Route identity, version and execution policy are owned by routes.rs.

use nession_protocol::contracts::memory::v1::{
    ServerMemoryConfigGetPayload, ServerMemoryConfigGetResponsePayload, ServerMemoryProjectPolicy,
    SERVER_MEMORY_CONFIG_GET_WIRE,
};

use super::memory::{memory_reply, memory_unauth_reply, parse_memory_payload};
use super::{ConnectionHandler, HandlerAction, ProtocolMessage};

impl ConnectionHandler {
    pub(super) async fn handle_client_memory_config_get(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(memory_unauth_reply(&msg.id, SERVER_MEMORY_CONFIG_GET_WIRE));
        }
        let payload: ServerMemoryConfigGetPayload =
            match parse_memory_payload(&msg.id, SERVER_MEMORY_CONFIG_GET_WIRE, msg.payload) {
                Ok(p) => p,
                Err(reply) => return Ok(reply),
            };
        let project_id = payload.project_id.trim();
        if project_id.is_empty() {
            return Ok(memory_reply(
                &msg.id,
                SERVER_MEMORY_CONFIG_GET_WIRE,
                &ServerMemoryConfigGetResponsePayload {
                    success: false,
                    policy: None,
                    shard_catalog: None,
                    error_kind: Some("invalid_argument".into()),
                    error: Some("project_id must not be empty".into()),
                },
            ));
        }
        match self.db.get_project_memory_policy(project_id).await {
            Ok(Some(stored)) => Ok(memory_reply(
                &msg.id,
                SERVER_MEMORY_CONFIG_GET_WIRE,
                &ServerMemoryConfigGetResponsePayload {
                    success: true,
                    policy: Some(stored.policy),
                    shard_catalog: stored.shard_catalog,
                    error_kind: None,
                    error: None,
                },
            )),
            Ok(None) => Ok(memory_reply(
                &msg.id,
                SERVER_MEMORY_CONFIG_GET_WIRE,
                &ServerMemoryConfigGetResponsePayload {
                    success: true,
                    policy: Some(ServerMemoryProjectPolicy::default_for_project(project_id)),
                    shard_catalog: None,
                    error_kind: None,
                    error: None,
                },
            )),
            Err(err) => Ok(memory_reply(
                &msg.id,
                SERVER_MEMORY_CONFIG_GET_WIRE,
                &ServerMemoryConfigGetResponsePayload {
                    success: false,
                    policy: None,
                    shard_catalog: None,
                    error_kind: Some("internal".into()),
                    error: Some(format!("failed to read memory policy: {err}")),
                },
            )),
        }
    }
}
