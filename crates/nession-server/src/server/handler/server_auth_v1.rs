//! One versioned Server Protocol Unit.
//! Route identity, version and execution policy are owned by routes.rs.

use super::{
    auth_reply, info, AuthResponsePayload, ClientAuthPayload, ConnectionHandler, HandlerAction,
    ProtocolMessage,
};

impl ConnectionHandler {
    pub(super) async fn handle_client_auth(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        // Typed at the contract boundary, and the type is the Agent's
        // `client.auth` payload: a browser sends the same two fields to
        // whichever end it is talking to, so the two ends share one shape.
        //
        // An unreadable payload becomes an empty token rather than an error,
        // which is what the old field-by-field read did (`unwrap_or("")`): it
        // fails authentication except in no-auth mode, and that is the intended
        // behaviour for a malformed handshake.
        let payload: ClientAuthPayload =
            serde_json::from_value(msg.payload).unwrap_or(ClientAuthPayload {
                auth_token: String::new().into(),
                client_id: None,
                capabilities: Vec::new(),
            });

        // A disabled verifier means no-auth mode: accept any client. A
        // configured token is compared by the canonical constant-time
        // verifier, never by string equality (#4066 SC-03).
        let auth_ok = !self.config.server_auth.is_enabled()
            || self.config.server_auth.verify(payload.auth_token.as_str());

        if auth_ok {
            let negotiated =
                nession_protocol::contracts::session::v1::negotiated_client_capabilities(
                    &payload.capabilities,
                );
            let scoped_capable =
                nession_protocol::contracts::session::v1::supports_scoped_session_id(&negotiated);
            self.authenticated_client = true;
            self.scoped_session_id_capable = scoped_capable;
            // The browser's stable identity, kept for the relay to present to
            // the Agent (#1429) — see `browser_client_id`. The Server still
            // assigns no id of its own and reports none: this is the client's,
            // echoed back only by the Agent, and only for the connection the
            // relay opens on its behalf.
            self.browser_client_id = payload.client_id;
            // Subscribe web client for real-time push (server.agents.changed,
            // etc.). The handler owns the subscription; dropping it at
            // teardown aborts the forwarder, so an idle disconnect does not
            // leak a task and a retained queue (#4434). A re-authentication
            // replaces the previous forwarder.
            if let Some(sender) = self.client_sender.clone() {
                self.web_client_subscription = Some(
                    self.web_client_registry
                        .subscribe(sender, self.scoped_session_id_capable),
                );
            }
            info!("Client authenticated successfully");

            Ok(auth_reply(
                &msg.id,
                AuthResponsePayload {
                    status: "success".to_string(),
                    message: "Authentication successful".to_string(),
                    // The Server assigns no client id and never did. The
                    // contract used to require one, which is why the field is
                    // optional now — this branch has nothing honest to put here.
                    client_id: None,
                    capabilities: negotiated,
                },
            ))
        } else {
            info!("Client authentication failed");

            Ok(auth_reply(
                &msg.id,
                AuthResponsePayload {
                    status: "failed".to_string(),
                    message: "Invalid auth token".to_string(),
                    client_id: None,
                    capabilities: Vec::new(),
                },
            ))
        }
    }
}
