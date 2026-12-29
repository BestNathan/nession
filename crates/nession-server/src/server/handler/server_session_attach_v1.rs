//! One versioned Server Protocol Unit.
//! Route identity, version and execution policy are owned by routes.rs.

use super::{
    current_timestamp, info, json, warn, AgentStatus, ConnectionHandler, EnvSnapshot,
    HandlerAction, ProtocolMessage, WsFrame,
};

impl ConnectionHandler {
    /// Handle `server.session.attach` - returns P2P agent address or enters relay mode.
    ///
    /// In P2P mode, the response includes the agent's IP:port so the client can
    /// connect directly. In relay mode, the server opens a WebSocket to the agent
    /// and bidirectionally forwards terminal I/O.
    pub(super) async fn handle_client_session_attach(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(HandlerAction::Reply(Some(WsFrame::Text(
                json!({
                    "msg_type": "server.session.attach",
                    "id": msg.id,
                    "timestamp": current_timestamp(),
                    "payload": {
                        "status": "error",
                        "message": "Not authenticated"
                    }
                })
                .to_string(),
            ))));
        }

        let session_id = msg
            .payload
            .get("session_id")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let preferred_mode = msg
            .payload
            .get("preferred_mode")
            .and_then(|v| v.as_str())
            .unwrap_or("p2p");

        // Validate the id shape through the one codec before any lookup: a
        // bare name is not an id, and a malformed scoped id must not be looked
        // up as if it were a name (#4601).
        let decoded = match nession_protocol::contracts::session::v1::decode_session_id(session_id)
        {
            Ok(decoded) => decoded,
            Err(error) => {
                return Ok(HandlerAction::Reply(Some(WsFrame::Text(
                    json!({
                        "msg_type": "server.session.attach",
                        "id": msg.id,
                        "timestamp": current_timestamp(),
                        "payload": {
                            "status": "error",
                            "message": format!(
                                "Invalid session_id format. Expected 'agent_id:session_name': {error}"
                            )
                        }
                    })
                    .to_string(),
                ))));
            }
        };
        let requested_scoped = matches!(
            decoded,
            nession_protocol::contracts::session::v1::DecodedSessionId::Scoped(_)
        );
        if requested_scoped && !self.scoped_session_id_capable {
            return Ok(HandlerAction::Reply(Some(WsFrame::Text(
                json!({
                    "msg_type": "server.session.attach",
                    "id": msg.id,
                    "timestamp": current_timestamp(),
                    "payload": {
                        "status": "error",
                        "error_kind": nession_protocol::contracts::session::v1::SCOPED_SESSION_CAPABILITY_REQUIRED_CODE,
                        "message": nession_protocol::contracts::session::v1::scoped_session_capability_refusal_message(session_id)
                    }
                })
                .to_string(),
            ))));
        }

        // Resolve the registry row first: the id is opaque for a scoped
        // Session (#4601), so the Agent and the route identity come from the
        // admitted row, never from splitting the string. A legacy id keeps the
        // `agent_id:session_name` alias and the bare tmux name as its route.
        let Some(session) = self.session_registry.get(session_id).await else {
            return Ok(HandlerAction::Reply(Some(WsFrame::Text(
                json!({
                    "msg_type": "server.session.attach",
                    "id": msg.id,
                    "timestamp": current_timestamp(),
                    "payload": {
                        "status": "error",
                        "message": format!("Session '{}' not found", session_id)
                    }
                })
                .to_string(),
            ))));
        };
        if session.server_instance_id.is_some() && !self.scoped_session_id_capable {
            return Ok(HandlerAction::Reply(Some(WsFrame::Text(
                json!({
                    "msg_type": "server.session.attach",
                    "id": msg.id,
                    "timestamp": current_timestamp(),
                    "payload": {
                        "status": "error",
                        "error_kind": nession_protocol::contracts::session::v1::SCOPED_SESSION_CAPABILITY_REQUIRED_CODE,
                        "message": nession_protocol::contracts::session::v1::scoped_session_capability_refusal_message(session_id)
                    }
                })
                .to_string(),
            ))));
        }
        let agent_id = session.agent_id.clone();
        let (session_name, agent_route) = if session.server_instance_id.is_some() {
            // The Agent resolves the opaque id to the verified server/native
            // incarnation. The display name is not routable.
            (session.session_name.clone(), session_id.to_string())
        } else {
            let name = session.session_name.clone();
            (name.clone(), name)
        };

        // Look up the agent
        let agent = self.agent_registry.get(&agent_id).await;
        let agent = match agent {
            Some(a) if a.status == AgentStatus::Online => a,
            Some(_) => {
                return Ok(HandlerAction::Reply(Some(WsFrame::Text(
                    json!({
                        "msg_type": "server.session.attach",
                        "id": msg.id,
                        "timestamp": current_timestamp(),
                        "payload": {
                            "status": "error",
                            "message": format!("Agent '{}' is offline", agent_id)
                        }
                    })
                    .to_string(),
                ))));
            }
            None => {
                return Ok(HandlerAction::Reply(Some(WsFrame::Text(
                    json!({
                        "msg_type": "server.session.attach",
                        "id": msg.id,
                        "timestamp": current_timestamp(),
                        "payload": {
                            "status": "error",
                            "message": format!("Agent '{}' not found or offline", agent_id)
                        }
                    })
                    .to_string(),
                ))));
            }
        };

        // Legacy single endpoint for old clients: prefer a tunnel, then any
        // reachable address, then the first. Falls back to the constructed
        // URL when the agent advertised no addresses at all.
        let agent_ws_url = crate::registry::legacy_agent_address(&agent.addresses)
            .or_else(|| agent.connect_url.clone())
            .unwrap_or_else(|| format!("ws://{}:{}/ws", agent.ip_address, agent.port));
        let agent_address = agent_ws_url.clone();

        // The durable Agent Token handed off by the authenticated registration
        // (#3440). No mint, no grant, no expiry: the Agent verifies this value
        // for as long as it remains the Agent's current token. An Agent that
        // has not synchronized one (an older binary, or one that has not
        // re-registered since the Server restarted) is refused with a reason a
        // user can act on rather than a credential that can never work.
        let Some(agent_token) = agent
            .agent_token
            .as_ref()
            .map(nession_common::SecretString::as_str)
            .filter(|token| !token.is_empty())
        else {
            return Ok(HandlerAction::Reply(Some(WsFrame::Text(
                json!({
                    "msg_type": "server.session.attach",
                    "id": msg.id,
                    "timestamp": current_timestamp(),
                    "payload": {
                        "status": "error",
                        "message": format!(
                            "Agent '{agent_id}' has not synchronized its Agent Token; it must reconnect to this Server before a direct attach can authenticate"
                        )
                    }
                })
                .to_string(),
            ))));
        };

        // Serialise the full probed-address list for multi-address clients.
        let addresses_json = serde_json::to_value(&agent.addresses).unwrap_or(json!([]));
        let p2p_preparation_safe = agent
            .protocol_manifest
            .as_ref()
            .and_then(|manifest| manifest.p2p_preparation_safe)
            .unwrap_or(false);

        info!(
            "Client requested attach to session {} (mode: {}), agent at {} ({} address(es))",
            session_id,
            preferred_mode,
            agent_ws_url,
            agent.addresses.len()
        );

        if preferred_mode == "relay" {
            // Resolve env snapshots if provided in the attach request.
            let attach_env_snapshots: Vec<EnvSnapshot> = msg
                .payload
                .get("env_snapshots")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();

            if !attach_env_snapshots.is_empty() {
                info!(
                    "Relay attach with {} env snapshot(s) for session {}",
                    attach_env_snapshots.len(),
                    session_name
                );
            }

            // Phase 1 only reports the relay route; the actual candidate set
            // and the manual-selection trust boundary belong to
            // `server.session.relay.begin` (#2652).

            let client_id = uuid::Uuid::new_v4().to_string();
            if let Some(ref sender) = self.client_sender {
                self.client_registry
                    .register(session_id, &client_id, sender.clone())
                    .await;
            } else {
                warn!(
                    "Client attach to session {} in relay mode but no client_sender set",
                    session_id
                );
            }
            self.attached_session_id = Some(session_id.to_string());
            self.attached_client_id = Some(client_id.clone());

            // Send attach response to browser BEFORE entering relay mode,
            // so the browser's requestAttach() resolves instead of timing out.
            if let Some(ref sender) = self.client_sender {
                let response = WsFrame::Text(
                    serde_json::json!({
                        "msg_type": "server.session.attach",
                        "id": msg.id,
                        "timestamp": current_timestamp(),
                        "payload": {
                            "status": "success",
                            "mode": "relay",
                            // Echo the requested session id: the response
                            // identifies which session it describes (the web
                            // client's SessionRuntime gate keys on it).
                            "session_id": session_id,
                            // The Agent-side attach identity: opaque for a
                            // scoped Session, the bare name for a legacy one.
                            "session_name": agent_route,
                            // Server TCP probe results — the browser shows these
                            // so the user can pick a specific relay endpoint.
                            "addresses": addresses_json,
                            "p2p_preparation_safe": p2p_preparation_safe,
                            // The release-selected width this Server states
                            // for a new Session (#2487). The browser renders
                            // this rather than its own build value when they
                            // differ; an existing Session's Agent reply is
                            // authoritative on top of it.
                            "terminal_cols": self.config.terminal_cols,
                            "terminal_web_font_size": self.config.terminal_web_font_size,
                        }
                    })
                    .to_string(),
                );
                // The browser's `requestAttach()` is waiting on this frame, so
                // it goes out on the reply lane: `relay.begin` only arrives once
                // the Terminal is mounted, and until then there is nothing else
                // on this connection to answer it. A queue that is closed means
                // the browser is already gone, which `let _` here and nowhere
                // else.
                let _ = sender.send_reply(response).await;
            }

            // Phase 1 complete — relay info returned to browser.
            // The browser will send server.session.relay.begin when the
            // Terminal is mounted and ready to receive terminal output.
            // This avoids the race between server entering relay mode and
            // the browser subscribing to terminal.output.
            Ok(HandlerAction::Reply(None))
        } else {
            // P2P mode: return the full candidate list (with probe status) plus
            // the legacy single `agent_address` for backward compatibility. The
            // client tests latency across `addresses` and falls back per-address.
            Ok(HandlerAction::Reply(Some(WsFrame::Text(
                json!({
                    "msg_type": "server.session.attach",
                    "id": msg.id,
                    "timestamp": current_timestamp(),
                    "payload": {
                        "status": "success",
                        "mode": "p2p",
                        // Echo the requested session id: the response
                        // identifies which session it describes (the web
                        // client's SessionRuntime gate keys on it).
                        "session_id": session_id,
                        "agent_address": agent_address,
                        "addresses": addresses_json,
                        "agent_token": agent_token,
                        "p2p_preparation_safe": p2p_preparation_safe,
                        // The Agent-side attach identity: opaque for a scoped
                        // Session, the bare name for a legacy one.
                        "session_name": agent_route,
                        "terminal_cols": self.config.terminal_cols,
                        "terminal_web_font_size": self.config.terminal_web_font_size
                    }
                })
                .to_string(),
            ))))
        }
    }
}
