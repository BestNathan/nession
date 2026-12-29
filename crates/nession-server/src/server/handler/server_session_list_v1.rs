//! One versioned Server Protocol Unit.
//! Route identity, version and execution policy are owned by routes.rs.

use super::{
    info, session_list_reply, session_to_info_with_projections, warn, ConnectionHandler,
    HandlerAction, ProtocolMessage, ServerSessionListPayload, ServerSessionListReply,
    SessionRefusal, WebSessionInfo, WebSessionsListResponse,
};

impl ConnectionHandler {
    /// Handle `server.session.list` - returns all sessions, optionally filtered by agent_id.
    ///
    /// With `force: true` the server first queries every online agent for its
    /// live tmux state and rebuilds the registry from the answers, so the
    /// client gets strongly-consistent data instead of whatever the last
    /// watcher poll happened to leave behind. Agents that fail to answer keep
    /// their existing entries and are named in `stale_agents`.
    pub(super) async fn handle_client_sessions_list(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        // Typed at the contract boundary. The refusal branch used to be built
        // by hand because no contract described it — eleven handlers reply this
        // shape and none of them declared it.
        if !self.authenticated_client {
            warn!("Unauthenticated client requested sessions list");
            return Ok(session_list_reply(
                &msg.id,
                ServerSessionListReply::Refused(SessionRefusal {
                    status: "error".to_string(),
                    message: "Not authenticated".to_string(),
                    error_kind: None,
                }),
            ));
        }

        let payload: ServerSessionListPayload =
            serde_json::from_value(msg.payload).unwrap_or_default();
        let agent_id = payload.agent_id.as_deref();
        let force = payload.force;

        if payload.observe_live == Some(true) {
            let Some(agent_id) = agent_id.filter(|id| !id.is_empty() && !force) else {
                return Ok(session_list_reply(
                    &msg.id,
                    ServerSessionListReply::Refused(SessionRefusal {
                        status: "invalid_argument".into(),
                        message: "observe_live requires one Agent and force=false".into(),
                        error_kind: None,
                    }),
                ));
            };
            let cached = self.session_registry.list_by_agent(agent_id).await;
            let response = self
                .agent_command_with_timeout(
                    agent_id,
                    "agent.session.report",
                    serde_json::json!({}),
                    super::SESSION_REFRESH_TIMEOUT,
                )
                .await;
            let (sessions, stale_agents) = match response {
                Ok(reply)
                    if reply.get("success").and_then(serde_json::Value::as_bool) != Some(false)
                        && reply
                            .get("sessions")
                            .and_then(serde_json::Value::as_array)
                            .is_some() =>
                {
                    let mut observed = super::parse_agent_sessions(agent_id, &reply);
                    // A primary-only report cannot establish absence on enrolled external servers.
                    observed.extend(
                        cached
                            .into_iter()
                            .filter(|session| session.server_instance_id.is_some()),
                    );
                    (observed, Vec::new())
                }
                _ => (cached, vec![agent_id.to_owned()]),
            };
            let memberships = self
                .session_registry
                .project_memberships_for(&sessions)
                .await;
            let bindings = self.batch_coding_agent_bindings(&sessions).await;
            let provenances = self.batch_worker_provenance(&sessions).await;
            let sessions = sessions
                .iter()
                .filter(|session| {
                    self.scoped_session_id_capable
                        || (session.server_instance_id.is_none()
                            && !nession_protocol::contracts::session::v1::is_scoped_session_id(
                                &session.session_id,
                            ))
                })
                .map(|session| {
                    let binding = session
                        .instance_id
                        .as_deref()
                        .and_then(|id| bindings.get(id));
                    let provenance = session.instance_id.as_deref().and_then(|iid| {
                        provenances.get(&(session.session_id.clone(), iid.to_string()))
                    });
                    session_to_info_with_projections(
                        session,
                        memberships.get(&session.session_id),
                        binding,
                        provenance,
                    )
                })
                .collect();
            return Ok(session_list_reply(
                &msg.id,
                ServerSessionListReply::Listed(WebSessionsListResponse {
                    sessions,
                    stale_agents,
                    observed_live: Some(true),
                }),
            ));
        }

        let stale_agents = if force {
            let stale = self.refresh_sessions_from_agents(agent_id).await;
            // The rebuild may have changed the list for everyone, not just the
            // requester — push it so other open browsers converge too.
            self.broadcast_sessions().await;
            stale
        } else {
            Vec::new()
        };

        let sessions = if let Some(aid) = agent_id {
            self.session_registry.list_by_agent(aid).await
        } else {
            self.session_registry.list().await
        };

        let project_memberships = self
            .session_registry
            .project_memberships_for(&sessions)
            .await;
        let bindings = self.batch_coding_agent_bindings(&sessions).await;
        let provenances = self.batch_worker_provenance(&sessions).await;
        let sessions: Vec<WebSessionInfo> = sessions
            .iter()
            .filter(|session| {
                self.scoped_session_id_capable
                    || (session.server_instance_id.is_none()
                        && !nession_protocol::contracts::session::v1::is_scoped_session_id(
                            &session.session_id,
                        ))
            })
            .map(|session| {
                let binding = session
                    .instance_id
                    .as_deref()
                    .and_then(|id| bindings.get(id));
                let provenance = session.instance_id.as_deref().and_then(|iid| {
                    provenances.get(&(session.session_id.clone(), iid.to_string()))
                });
                session_to_info_with_projections(
                    session,
                    project_memberships.get(&session.session_id),
                    binding,
                    provenance,
                )
            })
            .collect();

        info!(
            "Client requested sessions list (force: {}), returning {} sessions, {} stale agent(s)",
            force,
            sessions.len(),
            stale_agents.len()
        );

        Ok(session_list_reply(
            &msg.id,
            ServerSessionListReply::Listed(WebSessionsListResponse {
                sessions,
                stale_agents,
                observed_live: None,
            }),
        ))
    }
}
