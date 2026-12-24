//! One versioned Server Protocol Unit (`server.agent.remove.preview`, #5660).
//! Route identity, version and execution policy are owned by routes.rs.

use nession_protocol::contracts::agent::v1::{
    AgentLifecycleError, AgentLifecycleErrorCode, AgentRemovePreviewPayload,
    AgentRemovePreviewReply, AgentRemovePreviewResponse,
};

use super::{reply_json, AgentStatus, ConnectionHandler, HandlerAction, ProtocolMessage};
use crate::db::agent_lifecycle::{default_scope_summary, AgentRemovalLiveContext};

fn refuse(
    id: &str,
    code: AgentLifecycleErrorCode,
    error: impl Into<String>,
    current_revision: Option<u64>,
    current_connectivity_generation: Option<u64>,
) -> HandlerAction {
    let payload = AgentRemovePreviewReply::Refused(AgentLifecycleError {
        success: false,
        code,
        error: error.into(),
        current_revision,
        current_connectivity_generation,
        blockers: None,
    });
    reply_json(
        id,
        "server.agent.remove.preview",
        serde_json::to_value(&payload).unwrap_or_default(),
    )
}

impl ConnectionHandler {
    /// Handle `server.agent.remove.preview` — compute server-owned blockers and
    /// exact CAS identity before registry removal (#5660).
    pub(super) async fn handle_client_agent_remove_preview(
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
            ));
        }

        let payload: AgentRemovePreviewPayload = match serde_json::from_value(msg.payload) {
            Ok(p) => p,
            Err(e) => {
                return Ok(refuse(
                    &msg.id,
                    AgentLifecycleErrorCode::InvalidRequest,
                    format!("Invalid payload: {e}"),
                    None,
                    None,
                ));
            }
        };

        let agent_id = payload.agent_id.trim();
        if agent_id.is_empty() {
            return Ok(refuse(
                &msg.id,
                AgentLifecycleErrorCode::InvalidRequest,
                "agent_id is required",
                None,
                None,
            ));
        }

        let Some(agent) = self.agent_registry.get(agent_id).await else {
            return match self.db.get_agent_lifecycle_state(agent_id).await {
                Ok(Some(state)) if state.tombstoned => Ok(refuse(
                    &msg.id,
                    AgentLifecycleErrorCode::AlreadyRemoved,
                    format!(
                        "Agent '{agent_id}' was already removed at revision {}",
                        state.tombstoned_revision.unwrap_or(state.registry_revision)
                    ),
                    Some(state.registry_revision),
                    Some(state.connectivity_generation),
                )),
                Ok(_) => Ok(refuse(
                    &msg.id,
                    AgentLifecycleErrorCode::NotFound,
                    format!("Agent '{agent_id}' not found"),
                    None,
                    None,
                )),
                Err(e) => {
                    tracing::error!(
                        "Failed to read lifecycle state for preview {}: {:#}",
                        agent_id,
                        e
                    );
                    Ok(refuse(
                        &msg.id,
                        AgentLifecycleErrorCode::CoordinationFailed,
                        "Failed to inspect Agent lifecycle state",
                        None,
                        None,
                    ))
                }
            };
        };

        let lifecycle = match self
            .db
            .ensure_agent_lifecycle_state(
                agent_id,
                agent.display_name.as_deref(),
                Some(&agent.hostname),
            )
            .await
        {
            Ok(row) => row,
            Err(e) => {
                tracing::error!(
                    "Failed to ensure lifecycle state for preview {}: {:#}",
                    agent_id,
                    e
                );
                return Ok(refuse(
                    &msg.id,
                    AgentLifecycleErrorCode::CoordinationFailed,
                    "Failed to inspect Agent lifecycle state",
                    None,
                    None,
                ));
            }
        };

        let live_sessions = self.session_registry.list_by_agent(agent_id).await;
        let (pending_command_count, _) = self.command_broker.pending_snapshot(agent_id).await;
        let live_ctx = AgentRemovalLiveContext {
            status: Some(agent.status.clone()),
            live_session_ids: live_sessions.into_iter().map(|s| s.session_id).collect(),
            pending_command_count,
            redact_restricted: false,
        };

        let blockers = match self
            .db
            .collect_agent_removal_blockers(agent_id, &live_ctx)
            .await
        {
            Ok(b) => b,
            Err(e) => {
                tracing::error!(
                    "Failed to collect removal blockers for {} (failing closed): {:#}",
                    agent_id,
                    e
                );
                return Ok(refuse(
                    &msg.id,
                    AgentLifecycleErrorCode::CoordinationFailed,
                    "Failed to inspect Agent reference blockers; failing closed",
                    Some(lifecycle.registry_revision),
                    Some(lifecycle.connectivity_generation),
                ));
            }
        };

        let status_str = match agent.status {
            AgentStatus::Online => "online",
            AgentStatus::Offline => "offline",
            AgentStatus::Degraded => "degraded",
        };
        let reply = AgentRemovePreviewReply::Preview(Box::new(AgentRemovePreviewResponse {
            agent_id: agent.agent_id,
            display_name: agent.display_name,
            hostname: agent.hostname,
            status: status_str.to_string(),
            registry_revision: lifecycle.registry_revision,
            connectivity_generation: lifecycle.connectivity_generation,
            permitted: blockers.is_empty(),
            blockers,
            historical_records_preserved: true,
            scope_summary: default_scope_summary().to_string(),
        }));

        Ok(reply_json(
            &msg.id,
            "server.agent.remove.preview",
            serde_json::to_value(&reply).unwrap_or_default(),
        ))
    }
}
