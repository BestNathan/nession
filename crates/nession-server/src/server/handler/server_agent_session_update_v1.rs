//! One versioned Server Protocol Unit.
//! Route identity, version and execution policy are owned by routes.rs.

use super::{info, warn, ConnectionHandler, HandlerAction, ProtocolMessage};

impl ConnectionHandler {
    /// Handle `server.agent.session-update` — the agent reporting the state of
    /// one of its tmux sessions.
    ///
    /// The agent it belongs to comes from the connection, not from the payload
    /// — see `authorized_agent_id`. A legacy Session's id is
    /// `agent_id:session_name`; a scoped Session's id is the opaque codec id
    /// derived from its verified scope. Either way the connection decides the
    /// namespace, so a connection registered as `A` reporting for `B` cannot
    /// rewrite another agent's session list.
    pub(super) async fn handle_agent_session_update(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        let payload: serde_json::Value = msg.payload;
        let Some(agent_id) = self
            .authorized_agent_id(&payload, "server.agent.session-update")
            .await
        else {
            return Ok(HandlerAction::Reply(None));
        };
        let session_name = payload
            .get("session_name")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let status_str = payload.get("status").and_then(|v| v.as_str()).unwrap_or("");

        if self.agent_registry.get(&agent_id).await.is_none() {
            warn!("Session update from unregistered agent: {}", agent_id);
            return Ok(HandlerAction::Reply(None));
        }

        // A scoped frame names the verified server and native Session id; its
        // canonical id is the name-free opaque identity, never the display
        // name. A primary frame keeps the legacy alias. A half-scope or an
        // invalid combination is refused whole: a partial row is worse than
        // no row, and silently falling back to the name would collide two
        // servers' equal-named Sessions (#4601).
        let server_scope = payload
            .get("server_instance_id")
            .and_then(serde_json::Value::as_str)
            .filter(|scope| !scope.is_empty());
        let native_scope = payload
            .get("native_session_id")
            .and_then(serde_json::Value::as_str)
            .filter(|scope| !scope.is_empty());
        let instance_id = payload
            .get("instance_id")
            .and_then(serde_json::Value::as_str)
            .filter(|id| !id.is_empty());
        let session_id = match (server_scope, native_scope) {
            (None, None) => format!("{agent_id}:{session_name}"),
            (server_scope, native_scope) => {
                if nession_protocol::contracts::session::v1::validate_session_scope(
                    server_scope,
                    native_scope,
                )
                .is_err()
                {
                    warn!(
                        "refusing a half-scoped Session inventory frame for {}:{}",
                        agent_id, session_name
                    );
                    return Ok(HandlerAction::Reply(None));
                }
                let (Some(server_scope), Some(native_scope)) = (server_scope, native_scope) else {
                    return Ok(HandlerAction::Reply(None));
                };
                let Some(instance_id) = instance_id else {
                    warn!(
                        "refusing a scoped Session inventory frame without an incarnation: {}:{}",
                        agent_id, session_name
                    );
                    return Ok(HandlerAction::Reply(None));
                };
                let route = nession_protocol::contracts::session::v1::SessionRoute::scoped(
                    agent_id.clone(),
                    session_name.to_string(),
                    server_scope,
                    native_scope,
                    Some(instance_id.to_string()),
                );
                match nession_protocol::contracts::session::v1::encode_session_id(&route) {
                    Ok(id) => id,
                    Err(error) => {
                        warn!(
                            "refusing an invalid scoped Session inventory frame for {}:{}: {}",
                            agent_id, session_name, error
                        );
                        return Ok(HandlerAction::Reply(None));
                    }
                }
            }
        };

        if status_str == "gone" {
            info!("Session {} removed (agent: {})", session_id, agent_id);
            let prior = self.session_registry.get(&session_id).await;
            let gone_instance = instance_id
                .map(str::to_string)
                .or_else(|| prior.as_ref().and_then(|info| info.instance_id.clone()));
            let effective_name = if session_name.is_empty() {
                prior
                    .as_ref()
                    .map_or_else(String::new, |info| info.session_name.clone())
            } else {
                session_name.to_string()
            };
            self.session_registry.remove(&session_id).await;
            // The Session is gone; its desired binding and observed cache are
            // no longer live claims.
            self.env_service.clear_session_state(&session_id).await;
            if let Some(inst) = gone_instance.as_deref() {
                if let Err(error) = self
                    .db
                    .events()
                    .record_instance_terminated(
                        &agent_id,
                        &session_id,
                        &effective_name,
                        inst,
                        &self.session_registry,
                        chrono::Utc::now().timestamp_millis(),
                    )
                    .await
                {
                    warn!(
                        "Failed to record session.terminated event for {}: {error:#}",
                        session_id
                    );
                }
            }
            self.broadcast_sessions().await;
            return Ok(HandlerAction::Reply(None));
        }

        let status = match status_str {
            "active" => crate::registry::session::SessionStatus::Active,
            "detached" => crate::registry::session::SessionStatus::Detached,
            "recovering" => crate::registry::session::SessionStatus::Recovering,
            "orphaned" => crate::registry::session::SessionStatus::Orphaned,
            "zombie" => crate::registry::session::SessionStatus::Zombie,
            _ => {
                warn!("Unknown session status '{}' for {}", status_str, session_id);
                return Ok(HandlerAction::Reply(None));
            }
        };

        let window_count = u32::try_from(
            payload
                .get("window_count")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0),
        )
        .unwrap_or(0);
        let attached_clients = u32::try_from(
            payload
                .get("attached_clients")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0),
        )
        .unwrap_or(0);

        let foreground_command = payload
            .get("foreground_command")
            .and_then(serde_json::Value::as_str)
            .filter(|command| !command.is_empty())
            .map(std::string::ToString::to_string);
        let working_dir = payload
            .get("working_dir")
            .and_then(serde_json::Value::as_str)
            .filter(|p| !p.is_empty())
            .map(std::string::ToString::to_string);

        let session_info = crate::registry::session::SessionInfo {
            session_id: session_id.clone(),
            agent_id: agent_id.clone(),
            session_name: session_name.to_string(),
            status,
            window_count,
            attached_clients,
            foreground_command,
            working_dir,
            created_at: chrono::Utc::now(),
            last_activity: chrono::Utc::now(),
            instance_id: instance_id.map(std::string::ToString::to_string),
            server_instance_id: server_scope.map(std::string::ToString::to_string),
            native_session_id: native_scope.map(std::string::ToString::to_string),
            // The declared parent association of this incarnation (#4729). An
            // external/scoped frame never carries one; a malformed legacy
            // association is dropped rather than allowed to corrupt the cache,
            // the same-incarnation rule preserves the last valid value, and a
            // replacement inherits nothing.
            parent:
                payload.get("parent").cloned().and_then(|raw| {
                    match serde_json::from_value::<
                        nession_protocol::contracts::session::v1::SessionRef,
                    >(raw)
                    {
                        Ok(parent) => Some(parent),
                        Err(error) => {
                            warn!(
                                "Ignoring malformed parent association for {}: {error}",
                                session_id
                            );
                            None
                        }
                    }
                }),
            // An incremental state report carries no metadata summary; the
            // registry preserves the last one for the same incarnation.
            metadata: None,
            // Inventory does not carry Activity; `update_session` preserves a
            // same-incarnation level from the registry.
            activity: None,
            activity_epoch: None,
            activity_generation: 0,
        };

        info!(
            "Session {} updated (agent: {}, status: {:?}, windows: {}, clients: {})",
            session_name, agent_id, session_info.status, window_count, attached_clients
        );
        self.session_registry.update_session(session_info).await;
        if let Some(curr_inst) = instance_id {
            if let Err(error) = self
                .db
                .events()
                .cancel_replaced_session_instances(
                    &agent_id,
                    &session_id,
                    session_name,
                    curr_inst,
                    &self.session_registry,
                    chrono::Utc::now().timestamp_millis(),
                )
                .await
            {
                warn!(
                    "Failed to cancel replaced session instance attention for {}: {error:#}",
                    session_id
                );
            }
        }
        self.broadcast_sessions().await;

        Ok(HandlerAction::Reply(None))
    }
}
