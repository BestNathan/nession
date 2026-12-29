//! The agent-facing data path.
//!
//! Everything here is about a socket to an **agent**, which is a different thing
//! from the Server connection the rest of this crate speaks on. Two facts keep
//! that difference honest, and both are the reason this module is small:
//!
//! * **It is a data path, not a management path.** An agent socket carries the
//!   terminal. Session management goes through the Server (`server.session.*`),
//!   which is what gives it authentication, authorization, target resolution and
//!   routing. A consumer that opens an agent socket to run commands has built a
//!   second control plane that bypasses all four — which is what #1015 removed
//!   from the CLI, and why the direct helpers that remain are in the CLI with a
//!   deletion date on them rather than in here.
//!
//! * **It is the one place a P2P credential will go.** #1013 puts a
//!   server-issued scoped credential on every agent connection. With a single
//!   constructor that is one signature to change and one place it can be
//!   forgotten; a second way in elsewhere in the tree is a way in that does not
//!   carry it.
//!
//! `nession-cli` re-exports nothing from this module's callers' perspective: it
//! calls [`P2pConnection::connect`], immediately takes the socket with
//! [`P2pConnection::into_stream`], and gives it to its own terminal. Terminal I/O
//! stays in the CLI — moving it here is a stated non-goal of #1015.

use nession_protocol::contracts::session::v1::ClientAttachPayload;
use nession_protocol::Message;

use crate::connection::{authenticate_agent_with_capabilities, open_ws, WsStream};
use crate::error::ClientError;
use crate::unit::proto_msg;
use crate::wire;

/// A socket to an agent, for terminal I/O.
///
/// See the module docs for why this exists at all when it wraps one function.
pub struct P2pConnection {
    ws: WsStream,
    negotiated_capabilities: Vec<String>,
}

impl P2pConnection {
    /// Connect to an agent at one of the addresses an attach reply advertised.
    ///
    /// The address comes from the Server, never from [`crate::ClientConnection`]'s
    /// caller reassembling one: the attach reply carries a probe-annotated list
    /// for exactly this, and `agent_address` as the legacy single-endpoint
    /// fallback. Reassembling `ip_address:port` from an agent listing is how the
    /// consumer this replaces ended up unable to reach an agent advertised only
    /// over TLS.
    ///
    /// **`agent_token` is the resolved Agent's durable token (#3440)**, taken
    /// from the attach reply. It is presented as the first protocol frame, not
    /// in the URL: a browser `WebSocket` cannot set a header, and an access log
    /// must never carry a durable secret. A refused token is
    /// [`ClientError::Auth`], not a transport failure.
    pub async fn connect(url: &str, agent_token: &str) -> Result<Self, ClientError> {
        Self::connect_with_capabilities(url, agent_token, Vec::new()).await
    }

    /// Connect to an agent declaring explicit client capabilities (#4832).
    pub async fn connect_with_capabilities(
        url: &str,
        agent_token: &str,
        capabilities: Vec<String>,
    ) -> Result<Self, ClientError> {
        let mut ws = open_ws(url).await?;
        let mut seq = 0;
        let reply = authenticate_agent_with_capabilities(
            &mut ws,
            &mut seq,
            agent_token,
            None,
            capabilities,
        )
        .await?;
        Ok(Self {
            ws,
            negotiated_capabilities: reply.capabilities,
        })
    }

    /// Capabilities negotiated with the Agent during `client.auth` (#4832).
    pub fn negotiated_capabilities(&self) -> &[String] {
        &self.negotiated_capabilities
    }

    /// Whether the Agent negotiated `session.scoped_id.v1` (#4832).
    pub fn supports_scoped_session_id(&self) -> bool {
        nession_protocol::contracts::session::v1::supports_scoped_session_id(
            &self.negotiated_capabilities,
        )
    }

    /// The socket, once the caller has finished with this type's guarantees.
    ///
    /// Named for what it returns rather than `into_inner`, so a reader can see
    /// that the result is a bare socket with nothing attached to it.
    pub fn into_stream(self) -> WsStream {
        self.ws
    }
}

/// Build the `agent.attach` frame.
///
/// Public because attach is sent on **two** transports — a fresh agent socket in
/// P2P mode, and the Server connection in relay mode — and only one of them is a
/// [`P2pConnection`]. Building it in one place is what stops the two from
/// drifting into different attach payloads, which they had: the two call sites
/// this replaces each constructed their own, and only one of them read the
/// session name off the reply.
///
/// The frame is **not awaited**. The contract declares this unit's reply and the
/// agent sends one, but what follows an attach on the socket is terminal
/// traffic: a consumer that read the reply here would then have to hand the same
/// socket to a terminal, and a stream has one reader. The terminal takes it from
/// the caller's next line.
pub fn attach_frame(session_name: &str, cols: u16, rows: u16) -> Message<ClientAttachPayload> {
    attach_frame_with_options(session_name, cols, rows, None, None, None)
}

/// Build an `agent.attach` frame with explicit size, bootstrap, and
/// subscription identity options (`#4695` Phase 2).
///
/// New local terminal consumers (such as the native CLI) have no prior terminal
/// buffer and should pass `size_known = Some(true)` and
/// `needs_bootstrap = Some(true)` so even an already-attached Agent runtime
/// delivers a fresh bootstrap snapshot.
pub fn attach_frame_with_options(
    session_name: &str,
    cols: u16,
    rows: u16,
    size_known: Option<bool>,
    needs_bootstrap: Option<bool>,
    subscription_id: Option<String>,
) -> Message<ClientAttachPayload> {
    proto_msg(
        wire::AGENT_ATTACH,
        ClientAttachPayload {
            session_name: session_name.to_string(),
            width: cols,
            height: rows,
            size_known,
            env_snapshots: Vec::new(),
            needs_bootstrap,
            subscription_id,
        },
    )
}
