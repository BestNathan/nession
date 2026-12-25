//! One versioned Server Protocol Unit.
//! Route identity, version and execution policy are owned by routes.rs.

use super::{
    current_timestamp, info, json, AgentInfo, AgentRegisterPayload, AgentStatus, ConnectionHandler,
    HandlerAction, ProtocolMessage, WsFrame,
};

impl ConnectionHandler {
    pub(super) async fn handle_agent_register(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        let payload: AgentRegisterPayload = serde_json::from_value(msg.payload)?;
        // The contribution manifest is installed after the registration
        // transition, not as part of it (#3778). Cloned here because the
        // registration consumes other payload fields below.
        let mcp_tool_manifest = payload.mcp_tool_manifest.clone();
        // Diagnostic only (#4825): compatibility is decided per Tool contract,
        // never from this string.
        let software_version = Some(payload.metadata.nession_version.clone());

        // A disabled verifier means no-auth mode: accept any agent. A
        // configured token goes through the same constant-time verifier as
        // every other consumer of the Server Token (#4066 SC-03).
        let auth_ok = !self.config.server_auth.is_enabled()
            || self.config.server_auth.verify(payload.auth_token.as_str());

        if !auth_ok {
            info!("Agent {} rejected: invalid auth token", payload.agent_id);
            return Ok(HandlerAction::Reply(Some(WsFrame::Text(
                json!({
                    "msg_type": "server.agent.register",
                    "id": msg.id,
                    "timestamp": current_timestamp(),
                    "payload": {
                        "status": "rejected",
                        "message": "Invalid auth token"
                    }
                })
                .to_string(),
            ))));
        }

        // Registration is a **state transition, not a rebind**: a connection
        // either has not registered yet or is already somebody. Re-registering
        // is refused rather than applied, because everything downstream keeps
        // one identity per connection — the broker holds the claimed agent, the
        // disconnect path releases exactly this id, and the frames in between
        // are authorized against it. A connection that registered `A` and then
        // `B` would leave the broker claiming `A` from a socket the handler
        // remembers as `B`, and `A` would keep a control channel nobody releases
        // (#960). An agent that wants to come back as somebody else opens a new
        // connection, which is what its own reconnect path does anyway.
        if let Some(bound) = &self.registered_agent_id {
            info!(
                "Agent {} rejected: {} is already registered as '{bound}'",
                payload.agent_id, self.connection_generation
            );
            return Ok(HandlerAction::Reply(Some(WsFrame::Text(
                json!({
                    "msg_type": "server.agent.register",
                    "id": msg.id,
                    "timestamp": current_timestamp(),
                    "payload": {
                        "status": "rejected",
                        "message": format!(
                            "This connection is already registered as agent '{bound}'. \
                             Registration is one-shot per connection; reconnect to \
                             register as a different agent."
                        )
                    }
                })
                .to_string(),
            ))));
        }

        // A manifest is required, not optional (`#678`).
        //
        // This is a **breaking upgrade**, chosen deliberately over supporting
        // manifest-less peers through explicit adapters. An agent that
        // advertises nothing is one this server cannot route for: every relay
        // decision below is made by asking the target's manifest whether it
        // carries a wire type, and a peer that has not spoken cannot answer.
        // Relaying to it unconditionally — what this did before — is guessing,
        // and guessing is the failure the whole design exists to remove.
        //
        // Refusing at registration rather than at the first relay is the
        // difference between an agent that never starts and one that connects,
        // looks healthy, and silently drops every request aimed at it.
        //
        // The field stays `Option` on the wire so this is a *clear rejection*
        // rather than a parse error: an old agent's payload deserializes, and
        // the answer it gets says why.
        let Some(protocol_manifest) = payload.protocol_manifest.clone() else {
            info!("Agent {} rejected: no protocol manifest", payload.agent_id);
            return Ok(HandlerAction::Reply(Some(WsFrame::Text(
                json!({
                    "msg_type": "server.agent.register",
                    "id": msg.id,
                    "timestamp": current_timestamp(),
                    "payload": {
                        "status": "rejected",
                        "message": "This agent advertised no protocol manifest. \
                                    This server routes only by manifest, so a peer \
                                    without one cannot be served — upgrade the agent."
                    }
                })
                .to_string(),
            ))));
        };

        // Registration is where an agent's *current* generation authority is
        // created, so the authority check and the registry/SQLite/session
        // publication below must be one ordered transition per agent — see
        // `CommandBroker::begin_registration`. The guard is held until this
        // handler has finished writing: while an older registration is
        // applying its state, a newer one waits at the gate, and when a newer
        // one has applied first, the older one is refused here — before any
        // write it could make. A check alone would be a TOCTOU: the older
        // frame could pass it, the newer registration complete in full, and
        // the older registration's writes then land on top (#960).
        //
        // This is reachable even though re-registration on one socket is
        // refused above: the older connection in the scenario has not
        // registered yet. Its first frame was merely slow, and by the time it
        // arrives the newer connection owns the agent.
        let Some(_registration) = self
            .command_broker
            .begin_registration(&payload.agent_id, self.connection_generation)
            .await
        else {
            info!(
                "Agent {} rejected: {} is older than the agent's current generation",
                payload.agent_id, self.connection_generation
            );
            // Deliberately says nothing about the newer connection: a stale
            // peer gets the fact that it lost, not the identity of the winner.
            return Ok(HandlerAction::Reply(Some(WsFrame::Text(
                json!({
                    "msg_type": "server.agent.register",
                    "id": msg.id,
                    "timestamp": current_timestamp(),
                    "payload": {
                        "status": "rejected",
                        "message": "This connection has been superseded by a newer \
                                    connection for this agent."
                    }
                })
                .to_string(),
            ))));
        };

        let addresses = crate::registry::build_probed_addresses(
            payload.addresses.clone(),
            &payload.ip_address,
            payload.port,
            payload.connect_url.as_deref(),
        );
        info!(
            "Agent {} advertised {} P2P address(es)",
            payload.agent_id,
            addresses.len()
        );

        // Keep an existing display_name if it was manually set via Web UI
        // (survives agent restart). Otherwise use the agent's config value.
        let prev_agent = self.agent_registry.get(&payload.agent_id).await;
        let was_offline = prev_agent
            .as_ref()
            .is_some_and(|existing| existing.status != AgentStatus::Online);
        let display_name = match prev_agent {
            Some(existing) if existing.display_name.is_some() => {
                info!(
                    "Agent {} keeping existing display_name: {:?}",
                    payload.agent_id, existing.display_name
                );
                existing.display_name
            }
            _ => payload.display_name.clone(),
        };

        // Durable tombstone & connectivity-generation fence (#5660).
        // Under `begin_registration`, a tombstoned Agent is rejected unless
        // an authenticated client explicitly authorized re-enrollment via
        // `server.agent.reenroll`.
        let lifecycle = match self
            .db
            .record_agent_registration_lifecycle(
                &payload.agent_id,
                display_name.as_deref(),
                &payload.hostname,
                &format!("agent:{}", payload.agent_id),
            )
            .await
        {
            Ok(crate::db::agent_lifecycle::AgentRegistrationLifecycleOutcome::Accepted(row)) => row,
            Ok(
                crate::db::agent_lifecycle::AgentRegistrationLifecycleOutcome::RejectedTombstoned {
                    tombstoned_revision,
                    min_connectivity_generation,
                },
            ) => {
                info!(
                    "Agent {} rejected: tombstoned at rev {} (min_gen {}) — explicit re-enrollment required",
                    payload.agent_id, tombstoned_revision, min_connectivity_generation
                );
                return Ok(HandlerAction::Reply(Some(WsFrame::Text(
                    json!({
                        "msg_type": "server.agent.register",
                        "id": msg.id,
                        "timestamp": current_timestamp(),
                        "payload": {
                            "status": "rejected",
                            "code": "agent_removed_requires_reenrollment",
                            "message": format!(
                                "Agent '{}' was removed from the Server registry (rev {}). Explicit authenticated re-enrollment is required before it can register again.",
                                payload.agent_id, tombstoned_revision
                            )
                        }
                    })
                    .to_string(),
                ))));
            }
            Err(e) => {
                tracing::error!(
                    "Failed to record lifecycle state for agent {}: {:#}",
                    payload.agent_id,
                    e
                );
                return Ok(HandlerAction::Reply(Some(WsFrame::Text(
                    json!({
                        "msg_type": "server.agent.register",
                        "id": msg.id,
                        "timestamp": current_timestamp(),
                        "payload": {
                            "status": "rejected",
                            "code": "coordination_failed",
                            "message": "Server could not verify Agent lifecycle state; failing closed."
                        }
                    })
                    .to_string(),
                ))));
            }
        };

        let agent_info = AgentInfo {
            agent_id: payload.agent_id.clone(),
            hostname: payload.hostname,
            ip_address: payload.ip_address,
            port: payload.port,
            display_name,
            connect_url: payload.connect_url.clone(),
            addresses,
            registered_at: chrono::Utc::now(),
            last_heartbeat: chrono::Utc::now(),
            status: AgentStatus::Online,
            metadata: payload.metadata,
            session_count: 0,
            active_sessions: 0,
            // What the agent says it can serve, taken from its own composition.
            // Always present: registration is refused without it, above. The
            // field stays `Option` because the *registry* can still hold an
            // agent that registered before this server was upgraded and has not
            // reconnected since — and for that straggler the relay gate refuses
            // rather than guesses.
            protocol_manifest: Some(protocol_manifest),
            agent_token: (!payload.agent_token.is_empty())
                .then(|| nession_common::SecretString::new(payload.agent_token.as_str())),
            probe_generation: 0,
            offline_generation: 0,
            registry_revision: lifecycle.registry_revision,
            connectivity_generation: lifecycle.connectivity_generation,
        };

        // Install this Agent's Extension-contributed MCP Tool manifest (#3778),
        // fenced by this connection's registration generation (#4825), *before*
        // publishing the Agent in `agent_registry` (#5647) so `server.agent.list`
        // does not advertise the Agent while manifest validation is still in
        // flight ahead of `claim_agent_channel`. A manifest this Server cannot
        // validate does not fail registration: the Agent still serves its
        // Sessions, while its contributed Tools are recorded as unvalidated
        // rather than routed from stale facts.
        if let Some(tools) = self.extension_tools.as_ref() {
            if let Err(error) = tools
                .install_manifest(
                    &payload.agent_id,
                    self.connection_generation,
                    software_version,
                    mcp_tool_manifest,
                )
                .await
            {
                tracing::warn!(
                    agent = %payload.agent_id,
                    "MCP Tool manifest refused; keeping the previous valid catalog: {error}"
                );
            }
        }
        self.agent_registry.register(agent_info).await;
        if was_offline {
            let episode_tag = format!("online-gen-{}", self.connection_generation);
            if let Err(error) = self
                .db
                .events()
                .record_agent_connectivity_for_sessions(
                    &payload.agent_id,
                    nession_protocol::contracts::session::v1::SessionConnectivityState::Online,
                    &episode_tag,
                    &self.session_registry,
                    chrono::Utc::now().timestamp_millis(),
                )
                .await
            {
                tracing::warn!(
                    agent = %payload.agent_id,
                    "Failed to record reconnected connectivity event: {error:#}"
                );
            }
        }
        // Binding *this connection* to the agent: from here on it is the
        // authority for every agent-originated message it carries, whatever
        // those payloads name (`authorized_agent_id`). The other half of
        // registration is the broker claim the websocket loop makes for it —
        // see `server/websocket.rs` on why ownership is keyed on the connection.
        self.registered_agent_id = Some(payload.agent_id.clone());
        if let Ok(mut slot) = self.pending_timer_reconcile.lock() {
            *slot = Some(payload.agent_id.clone());
        }

        // Clear any sessions left over from a previous agent instance.
        // On reconnect the agent's tmux state is fresh — the SessionWatcher
        // starts with empty prev_sessions and can only report currently-
        // existing sessions.  Stale entries from the prior run must be
        // removed here or they linger forever.
        let removed = self
            .session_registry
            .remove_legacy_by_agent(&payload.agent_id)
            .await;
        if !removed.is_empty() {
            info!(
                "Cleared {} stale session(s) for agent {} after re-registration: {:?}",
                removed.len(),
                payload.agent_id,
                removed
            );
            // Tell web clients the list shrank — otherwise their view keeps
            // showing sessions the registry no longer has.
            self.broadcast_sessions().await;
        }

        info!("Agent {} registered successfully", payload.agent_id);

        Ok(HandlerAction::Reply(Some(WsFrame::Text(
            json!({
                "msg_type": "server.agent.register",
                "id": msg.id,
                "timestamp": current_timestamp(),
                "payload": {
                    "status": "accepted",
                    "message": "Registration successful",
                    "heartbeat_interval_secs": self.config.heartbeat_interval_secs
                }
            })
            .to_string(),
        ))))
    }
}
