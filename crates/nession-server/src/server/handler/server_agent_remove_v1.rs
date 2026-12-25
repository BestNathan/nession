//! One versioned Server Protocol Unit (`server.agent.remove`, #5660).
//! Route identity, version and execution policy are owned by routes.rs.

use nession_protocol::contracts::agent::v1::{
    AgentLifecycleError, AgentLifecycleErrorCode, AgentRemovalBlocker, AgentRemovePayload,
    AgentRemoveReply,
};

use super::{info, reply_json, Arc, ConnectionHandler, HandlerAction, ProtocolMessage};
use crate::db::agent_lifecycle::{AgentRemovalLiveContext, AgentRemoveCommitOutcome};
use crate::registry::agent::AgentDeleteClaim;

fn refuse(
    id: &str,
    code: AgentLifecycleErrorCode,
    error: impl Into<String>,
    current_revision: Option<u64>,
    current_connectivity_generation: Option<u64>,
    blockers: Option<Vec<AgentRemovalBlocker>>,
) -> HandlerAction {
    let payload = AgentRemoveReply::Refused(AgentLifecycleError {
        success: false,
        code,
        error: error.into(),
        current_revision,
        current_connectivity_generation,
        blockers,
    });
    reply_json(
        id,
        "server.agent.remove",
        serde_json::to_value(&payload).unwrap_or_default(),
    )
}

impl ConnectionHandler {
    /// Handle `server.agent.remove` — CAS-guarded, non-cascading registry removal
    /// with durable tombstone, idempotency replay, and generation fencing (#5660).
    pub(super) async fn handle_client_agent_remove(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(refuse(
                &msg.id,
                AgentLifecycleErrorCode::NotAuthenticated,
                "Not authenticated",
                None,
                None,
                None,
            ));
        }

        let payload: AgentRemovePayload = match serde_json::from_value(msg.payload) {
            Ok(p) => p,
            Err(e) => {
                return Ok(refuse(
                    &msg.id,
                    AgentLifecycleErrorCode::InvalidRequest,
                    format!("Invalid payload: {e}"),
                    None,
                    None,
                    None,
                ));
            }
        };

        let agent_id = payload.agent_id.trim();
        let idempotency_key = payload.idempotency_key.trim();
        if agent_id.is_empty() || idempotency_key.is_empty() {
            return Ok(refuse(
                &msg.id,
                AgentLifecycleErrorCode::InvalidRequest,
                "agent_id and idempotency_key are required",
                None,
                None,
                None,
            ));
        }

        let actor = self
            .browser_client_id
            .clone()
            .unwrap_or_else(|| "authenticated_client".to_string());

        // Order against registration, heartbeat recovery, and concurrent removals.
        let _registration_order = self.command_broker.begin_deletion(agent_id).await;
        let _deletion = self.agent_registry.begin_agent_deletion(agent_id).await;

        let (observed_status, still_present) = match &_deletion {
            AgentDeleteClaim::Claimed(_) => (Some(crate::registry::AgentStatus::Offline), true),
            AgentDeleteClaim::NotOffline(status) => (Some(status.clone()), true),
            AgentDeleteClaim::NotFound => (None, false),
        };

        let live_sessions = self.session_registry.list_by_agent(agent_id).await;
        let (pending_command_count, _) = self.command_broker.pending_snapshot(agent_id).await;
        let live_ctx = AgentRemovalLiveContext {
            status: observed_status,
            live_session_ids: live_sessions.into_iter().map(|s| s.session_id).collect(),
            pending_command_count,
            redact_restricted: false,
        };

        // Run atomic transaction first so idempotency replay succeeds even after
        // the Agent was removed from memory & SQLite `agents`.
        let commit = self
            .db
            .commit_agent_removal_atomic(
                agent_id,
                payload.expected_revision,
                payload.expected_connectivity_generation,
                idempotency_key,
                &actor,
                &live_ctx,
            )
            .await;

        match commit {
            Ok(AgentRemoveCommitOutcome::Committed(response)) => {
                if !response.replayed && still_present {
                    info!(
                        agent_id = %agent_id,
                        committed_revision = response.committed_revision,
                        fenced_gen = response.fenced_through_generation,
                        "Committed non-cascading Agent registry removal with durable tombstone"
                    );
                    self.command_broker.forget_agent(agent_id).await;
                    self.agent_registry.unregister(agent_id).await;
                    if let Some(tools) = self.extension_tools.as_ref() {
                        if let Err(error) = tools.clear_manifest(agent_id) {
                            tracing::warn!(
                                agent = %agent_id,
                                "could not clear the removed Agent's MCP Tool manifest: {error}"
                            );
                        }
                    }
                    self.web_client_registry
                        .broadcast_agents_changed(Arc::clone(&self.agent_registry))
                        .await;
                }
                let reply = AgentRemoveReply::Removed(response);
                Ok(reply_json(
                    &msg.id,
                    "server.agent.remove",
                    serde_json::to_value(&reply).unwrap_or_default(),
                ))
            }
            Ok(AgentRemoveCommitOutcome::Refused {
                code,
                error,
                current_revision,
                current_connectivity_generation,
                blockers,
            }) => Ok(refuse(
                &msg.id,
                code,
                error,
                current_revision,
                current_connectivity_generation,
                blockers,
            )),
            Err(e) => {
                tracing::error!(
                    "Failed to commit Agent removal for {} (failing closed): {:#}",
                    agent_id,
                    e
                );
                Ok(refuse(
                    &msg.id,
                    AgentLifecycleErrorCode::CoordinationFailed,
                    "Failed to commit Agent removal; no state was changed",
                    None,
                    None,
                    None,
                ))
            }
        }
    }
}
