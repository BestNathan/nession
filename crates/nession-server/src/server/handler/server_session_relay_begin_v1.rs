//! One versioned Server Protocol Unit.
//! Route identity, version and execution policy are owned by routes.rs.

use super::{
    info, relay_begin_reply, warn, AddressStatus, AgentStatus, ClientRelayBeginPayload,
    ConnectionHandler, HandlerAction, ProtocolMessage, SessionRefusal,
};

impl ConnectionHandler {
    /// Handle `server.session.relay.begin` — Phase 2 of relay attach.
    ///
    /// Phase 1 (server.session.attach, relay mode) returned the candidate
    /// addresses but did NOT enter relay forwarding.  Now the Terminal is
    /// mounted and subscribed — the browser sends this to actually start
    /// the relay data flow.
    pub(super) async fn handle_client_session_relay_begin(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(relay_begin_reply(
                &msg.id,
                SessionRefusal {
                    status: "error".to_string(),
                    message: "Not authenticated".to_string(),
                    error_kind: None,
                },
            ));
        }

        // A payload that does not parse is treated as an unusable session id
        // rather than as a hard error, which is exactly what the field-by-field
        // read did (`unwrap_or("")`): it falls through to the "Invalid
        // session_id format" refusal below, the same way a missing `session_id`
        // always has. The literals restate the serde defaults so the two cannot
        // disagree.
        let payload: ClientRelayBeginPayload =
            serde_json::from_value(msg.payload).unwrap_or(ClientRelayBeginPayload {
                session_id: String::new(),
                relay_url: None,
                cols: 80,
                rows: 24,
                // Restates the serde default like the two above it: absent is
                // the old meaning, "these columns are the browser's own". The
                // literal is unreachable anyway — an unparseable payload has no
                // `session_id` to split, so it is refused before any attach.
                size_known: None,
                // An unparseable payload has no opinion to forward; the agent's
                // own rule is what a caller that says nothing already gets.
                needs_bootstrap: None,
                subscription_id: None,
                confirm_retirement: None,
            });

        let session_id = payload.session_id.as_str();
        let requested_scoped = matches!(
            nession_protocol::contracts::session::v1::decode_session_id(session_id),
            Ok(nession_protocol::contracts::session::v1::DecodedSessionId::Scoped(_))
        );
        if requested_scoped && !self.scoped_session_id_capable {
            return Ok(relay_begin_reply(
                &msg.id,
                SessionRefusal {
                    status: "error".to_string(),
                    message: nession_protocol::contracts::session::v1::scoped_session_capability_refusal_message(session_id),
                    error_kind: Some(nession_protocol::contracts::session::v1::SCOPED_SESSION_CAPABILITY_REQUIRED_CODE.to_string()),
                },
            ));
        }
        // Resolve the row first (#4601): a scoped id is opaque and its Agent
        // and route identity come from the admitted registry row, not from
        // splitting the string. A legacy id keeps its alias.
        let Some(session) = self.session_registry.get(session_id).await else {
            return Ok(relay_begin_reply(
                &msg.id,
                SessionRefusal {
                    status: "error".to_string(),
                    message: format!("Session not found: {session_id}"),
                    error_kind: None,
                },
            ));
        };
        if session.server_instance_id.is_some() && !self.scoped_session_id_capable {
            return Ok(relay_begin_reply(
                &msg.id,
                SessionRefusal {
                    status: "error".to_string(),
                    message: nession_protocol::contracts::session::v1::scoped_session_capability_refusal_message(session_id),
                    error_kind: Some(nession_protocol::contracts::session::v1::SCOPED_SESSION_CAPABILITY_REQUIRED_CODE.to_string()),
                },
            ));
        }
        let agent_id = session.agent_id.clone();
        let display_name = session.session_name.clone();
        let session_name = if session.server_instance_id.is_some() {
            session_id.to_string()
        } else {
            display_name.clone()
        };

        let agent = self.agent_registry.get(&agent_id).await;
        let agent = match agent {
            Some(a) if a.status == AgentStatus::Online => a,
            _ => {
                return Ok(relay_begin_reply(
                    &msg.id,
                    SessionRefusal {
                        status: "error".to_string(),
                        message: format!("Agent '{agent_id}' is offline"),
                        error_kind: None,
                    },
                ));
            }
        };

        // Manual relay URL override from the browser.
        let manual_relay_url: Option<String> = payload.relay_url.clone();

        // Build URL list: respect manual override, otherwise auto-select.
        let agent_ws_url = crate::registry::legacy_agent_address(&agent.addresses)
            .or_else(|| agent.connect_url.clone())
            .unwrap_or_else(|| format!("ws://{}:{}/ws", agent.ip_address, agent.port));

        let relay_urls: Vec<String> = if let Some(ref url) = manual_relay_url {
            // A browser preference selects among endpoints this Agent
            // registered; it never introduces one. Refuse before minting or
            // decorating a credential, so a forged target sees neither a
            // dial nor a token (#2652). The refusal and log carry no URL:
            // the candidate is attacker-controlled and may embed a
            // credential-looking query.
            let Some(bound) = crate::registry::agent_bound_relay_url(&agent, &agent_ws_url, url)
            else {
                warn!(
                    "Relay begin refused a URL not registered to agent '{}' (session '{}')",
                    agent_id, session_name
                );
                return Ok(relay_begin_reply(
                    &msg.id,
                    SessionRefusal {
                        status: "error".to_string(),
                        message: format!(
                            "Relay URL is not an address registered for Agent '{agent_id}'"
                        ),
                        error_kind: None,
                    },
                ));
            };
            vec![bound]
        } else {
            let mut urls: Vec<String> = agent
                .addresses
                .iter()
                .filter(|p| p.status == AddressStatus::Reachable)
                .map(|p| p.address.url.clone())
                .chain(
                    agent
                        .addresses
                        .iter()
                        .filter(|p| p.status == AddressStatus::Unknown)
                        .map(|p| p.address.url.clone()),
                )
                .chain(
                    agent
                        .addresses
                        .iter()
                        .filter(|p| p.status == AddressStatus::Unreachable)
                        .map(|p| p.address.url.clone()),
                )
                .collect();
            if urls.is_empty() {
                urls.push(agent_ws_url);
            }
            urls
        };

        info!(
            "Relay begin: {} URL(s) for session '{}'",
            relay_urls.len(),
            session_name
        );

        // The Server dials the Agent itself, so it presents the Agent's own
        // durable token rather than any per-attach grant (#3440). Missing token
        // state is refused here, before a dial, with the same actionable reason
        // the P2P attach gives.
        let Some(agent_token) = agent
            .agent_token
            .as_ref()
            .map(nession_common::SecretString::as_str)
            .filter(|token| !token.is_empty())
        else {
            return Ok(relay_begin_reply(
                &msg.id,
                SessionRefusal {
                    status: "error".to_string(),
                    message: format!(
                        "Agent '{agent_id}' has not synchronized its Agent Token; it must reconnect to this Server before relay can authenticate"
                    ),
                    error_kind: None,
                },
            ));
        };

        let client_id = uuid::Uuid::new_v4().to_string();
        if let Some(ref sender) = self.client_sender {
            self.client_registry
                .register(session_id, &client_id, sender.clone())
                .await;
        }
        self.attached_session_id = Some(session_id.to_string());
        self.attached_client_id = Some(client_id.clone());

        // No separate response — the server enters relay forwarding immediately.
        // terminal.output flows back through this WebSocket.

        // Terminal dimensions from the browser viewport (via ResizeObserver).
        // The 80×24 fallback for a browser that has not measured anything yet
        // lives on the type now, so a caller that omits them and a caller that
        // sends them cannot disagree about the default — and `size_known` is
        // what keeps that fallback from being *acted on* as if the browser had
        // chosen it (#1265).
        //
        // **Columns are the Server's, not the browser's (#2487).** A Session
        // created by this relay is created at the release-selected width, and
        // an existing Session's pane width still wins inside the Agent. Stating
        // the Server's value here is what makes the Server's runtime
        // configuration — not a browser build — the policy for a new Session
        // in a central deployment.
        let cols = self.config.terminal_cols;
        let rows = payload.rows;

        Ok(HandlerAction::Relay {
            agent_ws_urls: relay_urls,
            session_id: session_id.to_string(),
            session_name,
            relay_request_id: msg.id,
            client_id,
            agent_token: agent_token.to_string(),
            browser_client_id: self.browser_client_id.clone(),
            env_snapshots: Vec::new(),
            cols,
            rows,
            size_known: payload.size_known,
            needs_bootstrap: payload.needs_bootstrap,
            subscription_id: payload.subscription_id,
        })
    }
}
