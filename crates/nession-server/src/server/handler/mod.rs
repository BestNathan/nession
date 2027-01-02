//! Connection-scoped Server dispatch, state and shared mechanisms.

use nession_runtime::frame::WsFrame;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tracing::{debug, info, warn};

use crate::env::EnvService;
use crate::registry::{
    AgentInfo, AgentRegistry, AgentStatus, SessionProjectMembership, SessionRegistry, SessionStatus,
};
use crate::server::client_registry::ClientRegistry;
use crate::server::command_broker::{CommandBroker, ConnectionGeneration};
use crate::server::outbound::WsMessageSender;
use crate::server::web_client_registry::WebClientRegistry;
use nession_common::display_name::validate_display_name;
use nession_common::env_file::parse_env;
use nession_protocol::contracts::agent::v1::{
    AddressStatus, AgentAddressUpdatePayload, AgentListReply, AgentRefusal, AgentRegisterPayload,
    AgentRenameFailure, AgentRenameReply, AgentRenameResponse, WebAgentsListResponse,
};
use nession_protocol::contracts::client::v1::{AuthResponsePayload, ClientAuthPayload};
use nession_protocol::contracts::env::v1::{
    ClientEnvDeletePayload, ClientEnvDeleteResponsePayload, ClientEnvGetPayload,
    ClientEnvGetResponsePayload, ClientEnvListPayload, ClientEnvListResponsePayload,
    ClientEnvWritePayload, ClientEnvWriteResponsePayload, EnvFileRef, EnvSnapshot, EnvSource,
    SessionEnvBindingProfileState, SessionEnvBindingState, SessionEnvObservedState,
    SessionEnvProfile,
};
use nession_protocol::contracts::sandbox::v1::{
    SandboxActionErrorKind, SandboxActionResult, SandboxCapabilityCatalog, SandboxCurrentContext,
    SandboxPreflightResult,
};
use nession_protocol::contracts::session::v1::{
    AgentTerminalResizePayload, ClientRelayBeginPayload, ClientSessionCapturePayload,
    ClientSessionCapturePreviewPayload, ClientSessionCreatePayload,
    ClientSessionCreateResponsePayload, ClientSessionEnvActivePayload,
    ClientSessionEnvApplyPayload, ClientSessionEnvBindingGetPayload,
    ClientSessionEnvBindingReapplyPayload, ClientSessionEnvBindingResponsePayload,
    ClientSessionEnvBindingSetPayload, ClientSessionEnvEffectiveGetPayload,
    ClientSessionEnvEffectiveResponsePayload, ClientSessionEnvQueryPayload,
    ClientSessionEnvResponsePayload, ClientSessionEnvUnsetPayload, ClientSessionInputPayload,
    ClientSessionKillPayload, ClientSessionProcessesPayload, ClientSessionSandboxContextPayload,
    ClientSessionSandboxEnterPayload, ClientSessionSandboxFocusPayload,
    ClientSessionSandboxImagePreparePayload, ClientSessionSandboxPreflightPayload,
    ClientSessionSandboxReturnPayload, ProcessSnapshot, SandboxContextResponse,
    SandboxImagePrepareResponse, ServerSessionListPayload, ServerSessionListReply,
    ServerSessionProcessesReply, SessionEnvActiveResponse, SessionEnvBindingRefusalKind,
    SessionEnvQueryResponse, SessionMetadata, SessionMetadataResponse, SessionProcessesResponse,
    SessionRefusal, WebSessionCaptureResponse, WebSessionInfo, WebSessionInputResponse,
    WebSessionKillResponse, WebSessionMetadataGetPayload, WebSessionMetadataPatchPayload,
    WebSessionMetadataUpdatePayload, WebSessionsListResponse,
};
use nession_protocol::ProtocolMessage;

/// Per-agent deadline for the force-refresh session query. Deliberately much
/// shorter than the general 10s command timeout: a user is watching a spinner,
/// and a slow agent is reported as stale rather than blocking the response.
const SESSION_REFRESH_TIMEOUT: Duration = Duration::from_secs(3);

/// Action returned by the connection handler after processing a message.
pub enum HandlerAction {
    /// Send an optional reply message back to the sender.
    Reply(Option<WsFrame>),
    /// Enter relay mode: forward messages between this client and the agent.
    /// The server tries each URL in order with a fast timeout until one connects.
    Relay {
        /// Candidate agent WebSocket URLs, best-first (Reachable > Unknown > Unreachable).
        agent_ws_urls: Vec<String>,
        /// Session id ("agent_id:session_name") for client registry tracking.
        session_id: String,
        /// Short session name for agent protocol messages (agent.attach, etc.).
        session_name: String,
        /// Correlation ID from the authenticated browser's original Relay begin
        /// envelope; never mint this in the Server or reuse a P2P id (#2089).
        relay_request_id: String,
        /// Unique client id assigned for this relay connection.
        client_id: String,
        /// The target Agent's durable inbound token (#3440). Presented by the
        /// Server as the first `client.auth` frame on every dial it owns; never
        /// placed in a URL.
        agent_token: String,
        /// The stable identity the browser presented on `server.auth`, when it
        /// presented one (#1429).
        ///
        /// The relay presents this to the Agent as the connection's identity,
        /// so the ids the Agent publishes — the controller in
        /// `agent.terminal.control.changed`, the one in the acquire reply —
        /// are ids the browser can recognise as its own. Without it the Agent
        /// knows every relayed browser, and the Server itself, by one shared
        /// `unknown-client`.
        browser_client_id: Option<String>,
        /// Resolved env snapshots to inject via agent.attach to the agent.
        env_snapshots: Vec<EnvSnapshot>,
        /// Terminal columns for the initial tmux resize (from browser viewport).
        cols: u16,
        /// Terminal rows for the initial tmux resize (from browser viewport).
        rows: u16,
        /// Whether `cols`/`rows` are the browser's own measurement, forwarded
        /// verbatim into the `agent.attach` the Server builds. `Some(false)`
        /// tells the agent the browser has not laid a terminal out yet, so the
        /// shared window must keep its size rather than take the placeholder
        /// (#1265). `None` preserves the behaviour of a client that predates
        /// the question.
        size_known: Option<bool>,
        /// The browser's answer to whether the relay should open with a
        /// bootstrap (#321), forwarded verbatim into the `agent.attach` the
        /// Server builds. `None` leaves the agent to decide.
        needs_bootstrap: Option<bool>,
        /// The browser page's subscription identity, forwarded verbatim into
        /// the `agent.attach` the Server builds. Absent is the v1 rule: the
        /// stable client id is the subscription.
        subscription_id: Option<String>,
    },
    /// Close the connection.
    Close,
    /// Close an obsolete Agent control connection that a newer generation has
    /// superseded and that has no remaining in-flight commands (`#5535`).
    CloseSuperseded,
}

pub(super) enum AgentAuthorization {
    Authorized(String),
    Refused,
    Superseded(String),
}

pub struct ConnectionHandler {
    agent_registry: Arc<AgentRegistry>,
    session_registry: Arc<SessionRegistry>,
    command_broker: Arc<CommandBroker>,
    client_registry: Arc<ClientRegistry>,
    web_client_registry: Arc<WebClientRegistry>,
    env_service: Arc<EnvService>,
    /// Server-owned global EROFS image manager (#3022).
    image_manager: Arc<crate::image::ImageManager>,
    /// Database handle for quick-command CRUD (issue #95, part 3).
    db: Arc<crate::db::Database>,
    /// The validated Extension-contribution catalog (`#3778`).
    extension_tools: Option<Arc<crate::server::extension_tools::ExtensionToolCatalog>>,
    /// Operator-owned Sandbox policy catalog (#5559).
    sandbox_policies: Arc<crate::sandbox_policy::SandboxPolicyCatalog>,
    /// Server-managed encrypted AGY multi-account library (#5835).
    pub(crate) agy_accounts: Arc<crate::agy_accounts::AgyAccountService>,
    config: ConnectionHandlerConfig,
    authenticated_client: bool,
    /// Assigned by the embedded MCP adapter at construction, never by a client.
    embedded_mcp: bool,
    registered_agent_id: Option<String>,
    /// Identity of the connection this handler serves, taken from the broker at
    /// construction.
    ///
    /// One handler per accepted WebSocket, so this *is* the connection's
    /// identity: it is what the broker compares when deciding who owns an
    /// agent, which is how a superseded connection is kept from moving state
    /// that belongs to its replacement (#960).
    connection_generation: ConnectionGeneration,
    /// Outgoing message sender for this client connection (set after construction).
    client_sender: Option<WsMessageSender>,
    /// The web-client broadcast forwarder this connection owns.
    ///
    /// Dropping it aborts the forwarder at teardown. Clones deliberately take
    /// `None`: an execution task must not be able to cancel the connection's
    /// subscriber, and only the connection's own handler owns its lifetime
    /// (#4434).
    web_client_subscription: Option<crate::server::web_client_registry::WebClientSubscription>,
    /// Session this client is attached to via relay (for cleanup on disconnect).
    attached_session_id: Option<String>,
    /// Unique client id for this relay attachment (for cleanup on disconnect).
    attached_client_id: Option<String>,
    /// The stable identity this browser presented on `server.auth` (#1429).
    ///
    /// Kept because the relay is the transport that has to *say* who it is
    /// acting for: the Agent knows one connection per relayed browser-session,
    /// and everything it publishes about control names a client id the browser
    /// is expected to compare against its own (`agentControlLease`). A relay
    /// that does not carry this id leaves the Agent naming every browser, and
    /// the Server itself, `unknown-client`.
    browser_client_id: Option<String>,
    /// Whether this authenticated client declared `session.scoped_id.v1` (#4832).
    scoped_session_id_capable: bool,
    /// Agent ID awaiting its post-registration Timer reconcile push (#3807).
    pending_timer_reconcile: Arc<std::sync::Mutex<Option<String>>>,
    /// Shared Telemetry Capability controller (#4851). Lazily initialized with
    /// a safe disabled default when opened in tests that don't inject one.
    telemetry_controller: Option<Arc<crate::telemetry::ServerTelemetryController>>,
    telemetry_fallback: Arc<std::sync::OnceLock<Arc<crate::telemetry::ServerTelemetryController>>>,
}

/// A clone is a **snapshot of one connection's identity at one moment** — what
/// a query-lane task is handed (`server::execution`).
///
/// The shared services are `Arc`s and clone as themselves, so a clone reads and
/// writes the same registries, broker and env store as the connection it came
/// from. The connection-local facts (`authenticated_client`,
/// `registered_agent_id`, the relay attachment) are values, and a clone gets
/// them as they were when it was taken — which is exactly the semantics a query
/// needs, since a query is read *after* the ordered lane applied everything
/// before it and must not see an identity change that arrives later.
///
/// Written out rather than derived because of the second half of that sentence:
/// a change a *clone* makes to those facts is invisible to the connection, so a
/// unit declared `Query` that mutates them loses the change. See
/// `ExecutionPolicy::Query` — a query answers, and it does nothing else.
impl Clone for ConnectionHandler {
    fn clone(&self) -> Self {
        Self {
            agent_registry: Arc::clone(&self.agent_registry),
            session_registry: Arc::clone(&self.session_registry),
            command_broker: Arc::clone(&self.command_broker),
            client_registry: Arc::clone(&self.client_registry),
            web_client_registry: Arc::clone(&self.web_client_registry),
            env_service: Arc::clone(&self.env_service),
            image_manager: Arc::clone(&self.image_manager),
            db: Arc::clone(&self.db),
            extension_tools: self.extension_tools.clone(),
            sandbox_policies: Arc::clone(&self.sandbox_policies),
            agy_accounts: Arc::clone(&self.agy_accounts),
            config: ConnectionHandlerConfig {
                server_auth: self.config.server_auth.clone(),
                heartbeat_interval_secs: self.config.heartbeat_interval_secs,
                terminal_cols: self.config.terminal_cols,
                terminal_web_font_size: self.config.terminal_web_font_size,
                mcp_enabled: self.config.mcp_enabled,
                mcp_path: self.config.mcp_path.clone(),
            },
            authenticated_client: self.authenticated_client,
            embedded_mcp: self.embedded_mcp,
            registered_agent_id: self.registered_agent_id.clone(),
            connection_generation: self.connection_generation,
            client_sender: self.client_sender.clone(),
            web_client_subscription: None,
            attached_session_id: self.attached_session_id.clone(),
            attached_client_id: self.attached_client_id.clone(),
            browser_client_id: self.browser_client_id.clone(),
            scoped_session_id_capable: self.scoped_session_id_capable,
            pending_timer_reconcile: Arc::new(std::sync::Mutex::new(None)),
            telemetry_controller: self.telemetry_controller.clone(),
            telemetry_fallback: Arc::clone(&self.telemetry_fallback),
        }
    }
}

/// Immutable per-connection configuration.
pub struct ConnectionHandlerConfig {
    /// The canonical constant-time verifier for this host's inbound Server
    /// Token (`#4066`). A disabled verifier is the documented no-auth mode; a
    /// configured token never goes through plain string equality.
    pub server_auth: nession_protocol::TokenVerifier,
    pub heartbeat_interval_secs: u64,
    /// The release-selected fixed column count (#2487).
    pub terminal_cols: u16,
    /// The Web maximum CSS font size, mirrored for introspection (#2487).
    pub terminal_web_font_size: f64,
    /// Whether this Server mounted its embedded MCP endpoint (#3600).
    pub mcp_enabled: bool,
    /// The path that endpoint is mounted at (#3600).
    pub mcp_path: String,
}

/// Shared dependencies for a connection handler.
pub struct ConnectionHandlerDeps {
    pub agent_registry: Arc<AgentRegistry>,
    pub session_registry: Arc<SessionRegistry>,
    pub command_broker: Arc<CommandBroker>,
    pub client_registry: Arc<ClientRegistry>,
    pub web_client_registry: Arc<WebClientRegistry>,
    pub env_service: Arc<EnvService>,
    /// Server-owned global EROFS image manager (#3022).
    pub image_manager: Arc<crate::image::ImageManager>,
    pub db: Arc<crate::db::Database>,
    /// The Server's validated Extension-contributed MCP Tool catalog
    /// (`#3778`). Registration installs each Agent's advertised manifest here,
    /// and the route handlers read the same catalog. `None` only in tests that
    /// do not exercise contribution routing.
    pub extension_tools: Option<Arc<crate::server::extension_tools::ExtensionToolCatalog>>,
    /// Operator-owned Sandbox policy catalog (#5559).
    pub sandbox_policies: Arc<crate::sandbox_policy::SandboxPolicyCatalog>,
    /// Server-managed encrypted AGY multi-account library (#5835).
    pub agy_accounts: Arc<crate::agy_accounts::AgyAccountService>,
}

/// Why the canonical Session binding mutation refused.
///
/// A conflict is deliberately distinct from an ordinary refusal: it proves the
/// caller lost a revision race *before* any durable write and before the Agent
/// was asked to change anything, so it is safe to retry after re-reading.
enum BindingMutationError {
    /// A version-aware caller's `expected_revision` was stale.
    RevisionConflict {
        expected: u64,
        /// The winner's revision, when it could be re-read.
        current: Option<u64>,
    },
    /// Any other refusal, reported as the Server has always reported it.
    Refused(String),
}

impl BindingMutationError {
    fn message(&self) -> String {
        match self {
            Self::RevisionConflict { expected, current } => match current {
                Some(current) => format!(
                    "revision_conflict: expected revision {expected}, but the Session binding is now at revision {current}; call get and retry with the current revision"
                ),
                None => format!(
                    "revision_conflict: expected revision {expected}, but the Session binding changed and its current revision could not be read"
                ),
            },
            Self::Refused(message) => message.clone(),
        }
    }

    fn refusal(&self) -> Option<SessionEnvBindingRefusalKind> {
        match self {
            Self::RevisionConflict { .. } => Some(SessionEnvBindingRefusalKind::RevisionConflict),
            Self::Refused(_) => None,
        }
    }
}

impl ConnectionHandler {
    pub fn new(deps: ConnectionHandlerDeps, config: ConnectionHandlerConfig) -> Self {
        // Take this connection's identity from the broker, which is the only
        // thing that ever compares it.
        let connection_generation = deps.command_broker.new_connection_generation();
        Self {
            agent_registry: deps.agent_registry,
            session_registry: deps.session_registry,
            command_broker: deps.command_broker,
            client_registry: deps.client_registry,
            web_client_registry: deps.web_client_registry,
            env_service: deps.env_service,
            image_manager: deps.image_manager,
            db: deps.db,
            extension_tools: deps.extension_tools,
            sandbox_policies: deps.sandbox_policies,
            agy_accounts: deps.agy_accounts,
            config,
            authenticated_client: false,
            embedded_mcp: false,
            registered_agent_id: None,
            connection_generation,
            client_sender: None,
            web_client_subscription: None,
            attached_session_id: None,
            attached_client_id: None,
            browser_client_id: None,
            scoped_session_id_capable: false,
            pending_timer_reconcile: Arc::new(std::sync::Mutex::new(None)),
            telemetry_controller: None,
            telemetry_fallback: Arc::new(std::sync::OnceLock::new()),
        }
    }

    pub(crate) fn with_telemetry_controller(
        mut self,
        ctrl: Arc<crate::telemetry::ServerTelemetryController>,
    ) -> Self {
        self.telemetry_controller = Some(ctrl);
        self
    }

    pub(crate) fn telemetry_controller(&self) -> &Arc<crate::telemetry::ServerTelemetryController> {
        if let Some(ctrl) = &self.telemetry_controller {
            return ctrl;
        }
        self.telemetry_fallback.get_or_init(|| {
            let scopes = vec![nession_runtime::telemetry_sink::ws_runtime_scope_spec()];
            let telemetry = nession_telemetry::TelemetryBuilder::new(
                nession_telemetry::ResourceConfig::new(
                    nession_telemetry::ServiceRole::Server,
                    env!("CARGO_PKG_VERSION"),
                    nession_telemetry::DeploymentEnvironment::Test,
                ),
                nession_telemetry::TelemetryConfig::disabled(),
            )
            .with_scopes(scopes.clone())
            .build()
            .unwrap_or_else(|e| panic!("default disabled telemetry handle: {e}"));
            Arc::new(
                crate::telemetry::ServerTelemetryController::open(
                    telemetry,
                    ":memory:",
                    scopes,
                    Vec::new(),
                )
                .unwrap_or_else(|e| panic!("default in-memory telemetry store: {e}")),
            )
        })
    }

    /// A detached handler whose client has already been authenticated by the
    /// host (`#565`).
    ///
    /// The Server-hosted MCP endpoint verifies its bearer token at the HTTP
    /// boundary and then dispatches through this handler, so the business
    /// units see the same `authenticated_client` precondition a Web client
    /// meets. It is **not** a bypass of any handler's own checks: those still
    /// run, and they still decide.
    pub(crate) fn new_authenticated(
        deps: ConnectionHandlerDeps,
        config: ConnectionHandlerConfig,
    ) -> Self {
        let mut handler = Self::new(deps, config);
        handler.authenticated_client = true;
        handler.embedded_mcp = true;
        handler
    }

    pub(crate) fn is_embedded_mcp(&self) -> bool {
        self.embedded_mcp
    }

    pub fn registered_agent_id(&self) -> Option<&String> {
        self.registered_agent_id.as_ref()
    }

    /// Consume any post-registration Timer reconcile target (#3807).
    pub(crate) fn take_pending_timer_reconcile(&self) -> Option<String> {
        self.pending_timer_reconcile
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
    }

    /// Whether this connection has proven a credential.
    ///
    /// Either half of the Server's one authentication transition: a client
    /// `server.auth`, or an Agent registration (which authenticates with the
    /// Server Token before it binds the agent identity). `server/websocket.rs`
    /// uses this to end the upgraded socket's absolute pending-auth deadline
    /// and to return its pending-auth budget (#3439 W2); it does not replace
    /// any handler's own per-unit checks.
    pub fn is_authenticated(&self) -> bool {
        self.authenticated_client || self.registered_agent_id.is_some()
    }

    /// Identity of the connection this handler serves.
    ///
    /// `server/websocket.rs` hands it back to the broker with every agent
    /// message it claims, and with the release on disconnect — so the claim
    /// that ends a reconnect can only ever be released by the connection that
    /// made it.
    pub fn connection_generation(&self) -> ConnectionGeneration {
        self.connection_generation
    }

    /// The agent this message may speak for, or `None` if it may not speak for
    /// one.
    ///
    /// Two questions, one answer, because a message that fails either one has no
    /// authority to act on:
    ///
    /// **Identity.** Agent identity is established by connection registration,
    /// and that registration — not the `agent_id` a payload happens to carry —
    /// is the authority for everything the connection says afterwards (#960).
    /// Agent control connections are long-lived and carry the agent's whole
    /// state: heartbeats, session updates, advertised addresses. Reading the id
    /// out of each payload would mean a connection registered as `A` could move
    /// `B`'s state, by bug or by intent, for as long as the id in the payload
    /// said so. A payload that *does* name an agent is checked against the bound
    /// identity, because the two disagreeing means one of them is wrong. A
    /// message that omits the id is not refused: it claims nothing, and the
    /// connection supplies the answer. A connection that never registered has no
    /// authority at all — there is no bound identity to fall back on.
    ///
    /// **Generation.** Identity alone is not enough, because a connection that
    /// registered as `A` is not always still `A`'s. A reconnect registers again
    /// on a brand-new WebSocket and takes the agent over; the old socket, half
    /// closed or not yet reaped, can still deliver what it read — and those
    /// late frames are reports about an agent instance that no longer exists.
    /// Writing them would resurrect the sessions the new registration just
    /// cleared. So the connection must additionally still be the agent's
    /// **current generation**, which the broker records where it records
    /// ownership (`CommandBroker::is_current_generation`): one lifecycle, read
    /// for routing and for state writes both, instead of the two notions of
    /// authority this used to have.
    ///
    /// The refusal is message-level, not connection-level: a wrong id, or a
    /// superseded generation, is a fault in one message, and tearing down a
    /// working control connection over it would hand any peer a way to
    /// disconnect an agent by sending it garbage.
    ///
    /// Not for `server.agent.command-response`, which is deliberately
    /// identity-only: it answers a request the Server itself sent, and a
    /// response from a connection that has since been superseded is still the
    /// answer to that request (see `handle_agent_command_response`, #743).
    pub(super) async fn authorize_agent(&self, payload: &Value, wire: &str) -> AgentAuthorization {
        let Some(bound) = self.registered_agent_id.as_deref() else {
            warn!("{wire} from a connection that has not registered an agent");
            return AgentAuthorization::Refused;
        };
        if let Some(claimed) = payload.get("agent_id").and_then(Value::as_str) {
            if claimed != bound {
                warn!(
                    "{wire} names agent '{claimed}' but this connection is registered as \
                     '{bound}'; refusing"
                );
                return AgentAuthorization::Refused;
            }
        }
        if !self
            .command_broker
            .is_current_generation(bound, self.connection_generation)
            .await
        {
            warn!(
                "{wire} from {} for agent '{bound}', which a newer connection has taken \
                 over; refusing",
                self.connection_generation
            );
            return AgentAuthorization::Superseded(bound.to_string());
        }
        AgentAuthorization::Authorized(bound.to_string())
    }

    async fn authorized_agent_id(&self, payload: &Value, wire: &str) -> Option<String> {
        match self.authorize_agent(payload, wire).await {
            AgentAuthorization::Authorized(agent_id) => Some(agent_id),
            AgentAuthorization::Refused | AgentAuthorization::Superseded(_) => None,
        }
    }

    /// Set the outgoing message sender for this client connection.
    /// Must be called before processing messages that may need to broadcast.
    pub fn set_client_sender(&mut self, sender: WsMessageSender) {
        self.client_sender = Some(sender);
    }

    /// Stop this connection's web-client broadcast forwarder.
    ///
    /// The connection teardown calls this explicitly; the guard's `Drop` is the
    /// backstop. Either way the task is aborted and its sender released, so an
    /// idle disconnected browser leaves no parked forwarder (#4434).
    pub fn stop_web_client_subscription(&mut self) {
        if let Some(subscription) = self.web_client_subscription.take() {
            subscription.stop();
        }
    }

    /// Session this client is attached to via relay (for cleanup on disconnect).
    pub fn attached_session_id(&self) -> Option<&str> {
        self.attached_session_id.as_deref()
    }

    /// Unique client id for this relay attachment (for cleanup on disconnect).
    pub fn attached_client_id(&self) -> Option<&str> {
        self.attached_client_id.as_deref()
    }

    /// One frame, decoded here, as the frame-level entry point.
    ///
    /// The connection's read loop splits the two halves itself: it decodes the
    /// envelope first, because that is where the unit's execution policy is read
    /// from (`server::execution`), and calls [`Self::handle_protocol_message`]
    /// with the result. This method is what is left for the frames the loop does
    /// not classify — a close, a ping, a binary frame — and for the handler
    /// tests, which are about one frame answered.
    pub async fn handle_message(&mut self, msg: WsFrame) -> anyhow::Result<HandlerAction> {
        match msg {
            WsFrame::Text(text) => {
                let protocol_msg: ProtocolMessage<serde_json::Value> = serde_json::from_str(&text)?;
                self.handle_protocol_message(protocol_msg).await
            }
            WsFrame::Close(_) => {
                info!("Client disconnected");
                Ok(HandlerAction::Close)
            }
            _ => Ok(HandlerAction::Reply(None)),
        }
    }

    /// One decoded protocol message, dispatched.
    ///
    /// Visible to the read loop (`server::websocket`), which decodes once so
    /// that the frame's meaning — including which lane it is dispatched on — is
    /// read from the envelope it already has.
    pub(crate) async fn handle_protocol_message(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        // Log all agent-originated messages at info for diagnostics
        if msg.msg_type.starts_with("agent.") {
            info!(
                "Received agent message: type={}, id={}",
                msg.msg_type, msg.id
            );
        }
        // One list, not two: `SERVER_WIRES` and `dispatch_server` come from the
        // same `server_routes!` invocation below, so a unit cannot be
        // advertised in the Server's manifest without a handler, or handled
        // without being advertised. The Server is a provider like any other —
        // it serves `agent.register`, `session.attach`, `env.*` and the rest —
        // and before this it was the one peer whose offer was invisible.
        if SERVER_WIRES.contains(&msg.msg_type.as_str()) {
            return dispatch_server(self, msg).await;
        }

        // Control wires, handled beside the route table rather than in it, and
        // **before the relay path below**. Two reasons, and the second is a
        // bug rather than a matter of taste:
        //
        //   * `server_routes!` emits a descriptor per arm, and a control wire
        //     is not a unit. Nothing offers one — it is not an offer this peer
        //     makes to a caller, it is a message every peer must handle.
        //   * The relay path keys on the payload's `agent_id`, which every
        //     control payload carries because it is sent *about* an agent.
        //     Left to fall through, `control.heartbeat` would be relayed to the
        //     agent that sent it.
        //
        // All three arms are here, including the two the server has no sender
        // for: control is symmetric, so every runtime handles every control
        // wire, and `scripts/protocol-gate.mjs` holds each runtime to that.
        //
        // The wire type is taken out of the message before the match, for the
        // same reason `server_routes!` does it: the heartbeat arm moves `msg`,
        // and a borrow held in the scrutinee would conflict with that.
        let wire = msg.msg_type.clone();
        match wire.as_str() {
            "control.heartbeat" => return self.handle_control_heartbeat(msg).await,
            "control.ping" => {
                // The server has no keepalive that pings a peer; the arm is the
                // symmetry above. A peer that pings anyway is not refused — and
                // is not answered either, because control has no reply
                // mechanism and the server has nothing to state back.
                debug!(
                    "control.ping from a client; the server pings nothing, so it \
                     answers nothing"
                );
                return Ok(HandlerAction::Reply(None));
            }
            "control.pong" => {
                debug!("control.pong received; nothing awaits it");
                return Ok(HandlerAction::Reply(None));
            }
            _ => {}
        }

        // Not one of ours, so it is either a relay or nothing. The Server's
        // entire knowledge of an agent's own protocols — including the ones a
        // plugin provides — is the manifest that agent registered, and this is
        // where it is consulted.
        //
        // It used to be a name test: `starts_with("extension.")`. That carried
        // a category the Server has no business holding. Whether a protocol is
        // a plugin is an agent-side fact; the Server's only legitimate question
        // is "does this target say it can carry this wire?", which is what the
        // manifest answers. The prefix also could not survive `#565`: a
        // standalone capability host has nothing to be an "extension" *of*.
        //
        // Addressed to an agent, so it is a relay — and the relay decides. The
        // gate is "does it name a target", not "does the target support it",
        // deliberately: an agent that registered **no** manifest has to reach
        // `handle_relayed_message` to get the refusal that names the fix
        // ("it predates manifests — upgrade it"). Gating on the manifest here
        // would drop that agent into the no-op below and say nothing.
        if msg
            .payload
            .get("agent_id")
            .and_then(|v| v.as_str())
            .is_some_and(|id| !id.is_empty())
        {
            return self.handle_relayed_message(msg).await;
        }

        // Not a declared unit. Nothing is served here — `server.session.relay.end`
        // reaches this only as a duplicate after the relay function
        // (`relay_bidirectional_via_channel`) has already handled it during
        // active relay, and is a safe no-op.
        warn!("Unknown message type: {}", msg.msg_type);
        Ok(HandlerAction::Reply(None))
    }

    /// Push the current session list to every connected web client.
    ///
    /// Called after any mutation so browsers don't have to poll or wait for a
    /// manual refresh to notice changes.
    async fn broadcast_sessions(&self) {
        let project_memberships = self.session_registry.project_memberships().await;
        let sessions = self.session_registry.list().await;
        let bindings = self.batch_coding_agent_bindings(&sessions).await;
        let provenances = self.batch_worker_provenance(&sessions).await;
        self.web_client_registry
            .broadcast_sessions_changed_with_projections(
                Arc::clone(&self.session_registry),
                &project_memberships,
                &bindings,
                &provenances,
            )
            .await;
    }

    pub(super) async fn batch_coding_agent_bindings(
        &self,
        sessions: &[crate::registry::SessionInfo],
    ) -> std::collections::HashMap<
        String,
        nession_protocol::contracts::session::v1::SessionCodingAgentBindingProjection,
    > {
        let instance_ids: Vec<String> = sessions
            .iter()
            .filter_map(|s| s.instance_id.clone())
            .collect();
        if instance_ids.is_empty() {
            return std::collections::HashMap::new();
        }
        let online_agents: std::collections::HashSet<String> = self
            .agent_registry
            .list()
            .await
            .into_iter()
            .filter(|a| a.status == crate::registry::AgentStatus::Online)
            .map(|a| a.agent_id)
            .collect();
        self.db
            .events()
            .batch_binding_projections(&instance_ids, &online_agents)
            .await
            .unwrap_or_default()
    }

    /// Query online agents for their live tmux sessions and rebuild the
    /// registry from the answers. Scoped to `only_agent` when given.
    ///
    /// Returns the IDs of agents that did not answer. Their registry entries
    /// are deliberately left alone: a transient timeout must not delete
    /// sessions that are still alive in tmux, so the client is told the data
    /// may be stale instead.
    async fn refresh_sessions_from_agents(&self, only_agent: Option<&str>) -> Vec<String> {
        let targets: Vec<String> = self
            .agent_registry
            .list()
            .await
            .into_iter()
            // Offline agents have no live control connection — `send_command`
            // would drop the sender immediately, so skip rather than wait.
            .filter(|a| a.status == AgentStatus::Online)
            .filter(|a| only_agent.is_none_or(|want| a.agent_id == want))
            .map(|a| a.agent_id)
            .collect();

        if targets.is_empty() {
            return Vec::new();
        }

        // Fan out concurrently: this runs while a user waits on a button
        // click, so the cost must be one timeout, not N.
        //
        // The generation is captured **before** the Agent is queried. Any
        // live Session report that commits while the reply is in flight bumps
        // it, and the projection below then refuses to write the older
        // snapshot (#2874).
        let results = futures_util::future::join_all(targets.iter().map(|agent_id| async move {
            let observed_generation = self.session_registry.agent_generation(agent_id);
            let outcome = self
                .agent_command_with_timeout(
                    agent_id,
                    "agent.session.report",
                    json!({}),
                    SESSION_REFRESH_TIMEOUT,
                )
                .await;
            (agent_id.clone(), observed_generation, outcome)
        }))
        .await;

        let mut stale = Vec::new();
        for (agent_id, observed_generation, outcome) in results {
            match outcome {
                Ok(resp)
                    if resp.get("success").and_then(serde_json::Value::as_bool) == Some(false) =>
                {
                    warn!(
                        "sessions.list refresh from agent {} reported failure: {}",
                        agent_id,
                        resp.get("error")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("unknown error")
                    );
                    stale.push(agent_id);
                }
                Ok(resp) => {
                    let incoming = parse_agent_sessions(&agent_id, &resp);
                    let removed = self
                        .session_registry
                        .replace_agent_sessions(&agent_id, incoming, observed_generation)
                        .await;
                    // Sessions that vanished must release their desired
                    // bindings so the files become editable again.
                    for session_id in &removed {
                        self.env_service.clear_session_state(session_id).await;
                    }
                }
                Err(e) => {
                    warn!(
                        "sessions.list refresh from agent {} failed: {}",
                        agent_id, e
                    );
                    stale.push(agent_id);
                }
            }
        }

        stale
    }

    // ========================================================================
    // Environment-variable file management
    // ========================================================================

    /// Send a command to an agent and await its response (10s timeout).
    /// Returns the response payload, or an error string on timeout/disconnect.
    async fn agent_command(
        &self,
        agent_id: &str,
        msg_type: &str,
        payload: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        // not-protocol: this is the pass-through. Every caller of it names a
        // wire literal, and those are the sites the gate reads.
        self.agent_command_with_timeout(agent_id, msg_type, payload, Duration::from_secs(10))
            .await
    }

    /// Same as [`Self::agent_command`] but with a caller-chosen timeout.
    /// Interactive paths (a user waiting on a click) want a much shorter
    /// deadline than background bookkeeping.
    pub(crate) async fn agent_command_with_timeout(
        &self,
        agent_id: &str,
        msg_type: &str,
        mut payload: serde_json::Value,
        timeout: Duration,
    ) -> Result<serde_json::Value, String> {
        let request_id = uuid::Uuid::new_v4().to_string();
        info!(
            "agent_command_with_timeout: sending {} to agent {} (req: {})",
            msg_type, agent_id, request_id
        );

        if let Some(obj) = payload.as_object_mut() {
            obj.insert("request_id".to_string(), json!(request_id));
        }
        let rx = self
            .command_broker
            .send_command(agent_id, msg_type, &request_id, payload)
            .await;
        info!(
            "agent_command_with_timeout: waiting for response from agent {} (req: {})",
            agent_id, request_id
        );
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(response)) => {
                info!(
                    "agent_command_with_timeout: got response from agent {} (req: {})",
                    agent_id, request_id
                );
                Ok(response)
            }
            Ok(Err(e)) => {
                warn!("agent_command_with_timeout: oneshot receiver error for agent {} (req: {}): {:?}", agent_id, request_id, e);
                Err("Agent disconnected".to_string())
            }
            Err(_) => {
                warn!(
                    "agent_command_with_timeout: timeout waiting for agent {} (req: {})",
                    agent_id, request_id
                );
                // The caller's deadline is the terminal outcome for this
                // request: remove the pending entry so a reply that arrives
                // later is classified as late instead of resolving a request
                // nobody is waiting for (#4434, SC-03).
                self.command_broker
                    .expire_pending(agent_id, &request_id)
                    .await;
                Err("Timeout waiting for agent response".to_string())
            }
        }
    }

    /// Sessions whose *live* desired binding uses the file.
    ///
    /// A binding row can outlive its Session after an Agent crash. The lock and
    /// visibility projections are about Sessions the Server still knows, so the
    /// durable index is filtered through the registry here rather than deleted
    /// eagerly on a reconnect that has not reported its live set yet.
    async fn sessions_using_file(
        &self,
        name: &str,
        source: EnvSource,
        agent_id: Option<&str>,
    ) -> Vec<String> {
        let candidates = self
            .env_service
            .bindings
            .sessions_using(name, source, agent_id)
            .await;
        let mut live = Vec::new();
        for session_id in candidates {
            if self.session_registry.get(&session_id).await.is_some() {
                live.push(session_id);
            }
        }
        live
    }

    /// Split a legacy wire session id into the Agent and the bare tmux name.
    ///
    /// This is the compatibility resolver for name-addressed operations that
    /// have not migrated to the typed route yet (environment bindings,
    /// Sandbox targets, process/file projections). A scoped id is refused
    /// truthfully rather than split or rebound: those operations have no
    /// verified external target on this path (#4601 Slice D owns their
    /// migration).
    fn session_agent_and_name(session_id: &str) -> Result<(String, String), String> {
        use nession_protocol::contracts::session::v1::{decode_session_id, DecodedSessionId};
        match decode_session_id(session_id) {
            Ok(DecodedSessionId::Legacy(route)) => Ok((route.agent_id, route.session_name)),
            Ok(DecodedSessionId::Scoped(_)) => Err(format!(
                "this operation is name-addressed and is not available for a scoped \
                 (externally discovered) Session: {session_id}"
            )),
            Err(error) => Err(format!("Invalid session_id: {error}")),
        }
    }

    /// Replace a Session's whole Environment Binding (#170).
    ///
    /// This is the one mutation. The old `env.apply` / `env.unset` units are
    /// adapters that compose their intent here, so an overlapping or reordered
    /// set is never expressed as independent per-file operations.
    ///
    /// The desired binding is persisted before the Agent is asked to
    /// materialize it: it is user intent, and a restarted Server must not lose
    /// it. A failed materialization therefore leaves a desired revision that
    /// the observed state can disagree with, which is the signal to reapply.
    ///
    /// `expected_revision` makes the replacement a durable compare-and-swap.
    /// `None` is the legacy unconditional replace used by the shipped Web
    /// client's older payloads and by the `apply`/`unset` adapters; version-aware
    /// callers pass the revision they read, and a stale one is refused before
    /// the Agent is touched.
    async fn set_session_binding(
        &self,
        session_id: &str,
        refs: &[EnvFileRef],
        default_phase: &str,
        expected_revision: Option<u64>,
    ) -> Result<(Vec<String>, Option<String>, SessionEnvBindingState), BindingMutationError> {
        let (agent_id, session_name) =
            Self::session_agent_and_name(session_id).map_err(BindingMutationError::Refused)?;
        if self.session_registry.get(session_id).await.is_none() {
            return Err(BindingMutationError::Refused(format!(
                "Session '{session_id}' not found"
            )));
        }

        // The same profile twice in one replacement is one entry; later
        // duplicates do not move its position. This is what makes the adapter
        // for an old `apply` call idempotent.
        let mut unique_refs: Vec<EnvFileRef> = Vec::new();
        for reference in refs {
            if !unique_refs
                .iter()
                .any(|existing| crate::env::binding::same_profile(existing, reference))
            {
                unique_refs.push(reference.clone());
            }
        }

        let existing = self
            .env_service
            .bindings
            .get(session_id)
            .await
            .map_err(|e| {
                BindingMutationError::Refused(format!("could not read the Session binding: {e:#}"))
            })?;
        let current_revision = existing
            .as_ref()
            .map_or(0, |record| record.desired_revision);
        if let Some(expected) = expected_revision {
            if expected != current_revision {
                return Err(BindingMutationError::RevisionConflict {
                    expected,
                    current: Some(current_revision),
                });
            }
        }
        let previous = existing
            .as_ref()
            .map_or(&[][..], |record| record.profiles.as_slice());
        let mut materialized =
            crate::env::binding::materialized_profiles(previous, &unique_refs, default_phase);

        let snapshots = self
            .resolve_snapshots(&agent_id, &unique_refs)
            .await
            .map_err(BindingMutationError::Refused)?;
        if snapshots.len() != materialized.len() {
            return Err(BindingMutationError::Refused(
                "the resolved profile set does not match the requested set".to_string(),
            ));
        }
        let warnings: Vec<String> = snapshots
            .iter()
            .flat_map(|snapshot| snapshot.warnings.clone())
            .collect();
        for (materialized, snapshot) in materialized.iter_mut().zip(&snapshots) {
            materialized.content_hash = Some(crate::env::binding::snapshot_hash(snapshot));
        }

        let revision = current_revision.saturating_add(1);
        let record = crate::env::BindingRecord {
            session_id: session_id.to_string(),
            agent_id: agent_id.clone(),
            desired_revision: revision,
            profiles: materialized,
            updated_at: i64::try_from(current_timestamp()).unwrap_or(0),
        };
        match expected_revision {
            Some(expected) => {
                // The read above is only a fast refusal. This write is the
                // authority: a concurrent Web/MCP writer that advanced the row
                // after our read makes it a no-op, and nothing reaches the
                // Agent.
                let won = self
                    .env_service
                    .bindings
                    .compare_and_swap(&record, expected)
                    .await
                    .map_err(|e| {
                        BindingMutationError::Refused(format!(
                            "could not persist the Session binding: {e:#}"
                        ))
                    })?;
                if !won {
                    let current = match self.env_service.bindings.get(session_id).await {
                        Ok(record) => record.map(|record| record.desired_revision),
                        Err(_) => None,
                    };
                    return Err(BindingMutationError::RevisionConflict { expected, current });
                }
            }
            None => {
                self.env_service.bindings.put(&record).await.map_err(|e| {
                    BindingMutationError::Refused(format!(
                        "could not persist the Session binding: {e:#}"
                    ))
                })?;
            }
        }

        let profiles: Vec<SessionEnvProfile> = record
            .profiles
            .iter()
            .map(|materialized| SessionEnvProfile {
                profile: materialized.profile.clone(),
                phase: materialized.phase.clone(),
                content_hash: materialized.content_hash.clone(),
            })
            .collect();

        let response = self
            .agent_command(
                &agent_id,
                "agent.session.env.binding.set",
                json!({
                    "name": session_name,
                    "revision": revision,
                    "profiles": profiles,
                    "snapshots": snapshots,
                }),
            )
            .await;

        match response {
            Ok(value) => {
                let observed = value.get("observed").and_then(|observed| {
                    serde_json::from_value::<SessionEnvObservedState>(observed.clone()).ok()
                });
                if let Some(ref observed) = observed {
                    self.env_service.observed.set(session_id, observed.clone());
                }
                let error =
                    if value.get("success").and_then(serde_json::Value::as_bool) == Some(true) {
                        None
                    } else {
                        Some(
                            value
                                .get("error")
                                .and_then(serde_json::Value::as_str)
                                .unwrap_or("the Agent could not materialize the binding")
                                .to_string(),
                        )
                    };
                let mut state = self.binding_state(record, observed, error.clone());
                state.error = error.clone();
                Ok((warnings, error, state))
            }
            Err(error) => {
                // The desired revision is persisted; the observed cache may
                // still hold the last state the Agent reported. Returning the
                // desired side is what lets the caller see what to retry.
                let observed = self.env_service.observed.get(session_id);
                let mut state = self.binding_state(record, observed, Some(error.clone()));
                state.error = Some(error.clone());
                Ok((warnings, Some(error), state))
            }
        }
    }

    /// The desired + observed state a client reads.
    async fn session_binding_state(&self, session_id: &str) -> SessionEnvBindingState {
        let (agent_id, session_name) = match Self::session_agent_and_name(session_id) {
            Ok(parts) => parts,
            Err(error) => {
                return SessionEnvBindingState {
                    session_id: session_id.to_string(),
                    desired_revision: 0,
                    desired_profiles: Vec::new(),
                    observed: None,
                    error: Some(error),
                }
            }
        };
        let (record, mut state_error) = match self.env_service.bindings.get(session_id).await {
            Ok(Some(record)) => (record, None),
            Ok(None) => (
                crate::env::BindingRecord::empty(session_id, &agent_id),
                None,
            ),
            Err(e) => (
                crate::env::BindingRecord::empty(session_id, &agent_id),
                Some(format!("could not read the Session binding: {e:#}")),
            ),
        };

        let observed = match self
            .agent_command(
                &agent_id,
                "agent.session.env.binding.get",
                json!({ "name": session_name }),
            )
            .await
        {
            Ok(value) => {
                let observed = value.get("observed").and_then(|observed| {
                    serde_json::from_value::<SessionEnvObservedState>(observed.clone()).ok()
                });
                if let Some(ref observed) = observed {
                    self.env_service.observed.set(session_id, observed.clone());
                }
                observed
            }
            Err(query_error) => {
                // The observed half is the Agent's claim. When it cannot be
                // asked, say so in the state rather than presenting the last
                // cache (or its absence) as a confirmed convergence.
                let suffix =
                    format!("the Agent could not report the observed state: {query_error}");
                state_error = Some(match state_error {
                    Some(existing) => format!("{existing}; {suffix}"),
                    None => suffix,
                });
                self.env_service.observed.get(session_id)
            }
        };

        let mut state = self.binding_state(record, observed, state_error.clone());
        let outdated_error = self
            .refresh_outdated(session_id, &agent_id, &mut state)
            .await;
        if let Some(error) = outdated_error {
            state_error = Some(match state_error {
                Some(existing) => format!("{existing}; {error}"),
                None => error,
            });
        }
        state.error = state_error;
        state
    }

    /// Mark a profile whose current content no longer matches the hash captured
    /// at materialization. A resolution failure is reported, not treated as
    /// "not outdated": the two are different claims.
    async fn refresh_outdated(
        &self,
        session_id: &str,
        agent_id: &str,
        state: &mut SessionEnvBindingState,
    ) -> Option<String> {
        if state.desired_profiles.is_empty() {
            return None;
        }
        let refs: Vec<EnvFileRef> = state
            .desired_profiles
            .iter()
            .map(|profile| profile.profile.clone())
            .collect();
        match self.resolve_snapshots(agent_id, &refs).await {
            Ok(snapshots) => {
                for (profile, snapshot) in state.desired_profiles.iter_mut().zip(&snapshots) {
                    let current = crate::env::binding::snapshot_hash(snapshot);
                    profile.outdated = profile
                        .content_hash
                        .as_deref()
                        .is_some_and(|stored| stored != current);
                }
                None
            }
            Err(error) => {
                tracing::warn!("could not compare Session {session_id}'s profiles: {error}");
                Some(format!("could not compare profile content: {error}"))
            }
        }
    }

    fn binding_state(
        &self,
        record: crate::env::BindingRecord,
        observed: Option<SessionEnvObservedState>,
        error: Option<String>,
    ) -> SessionEnvBindingState {
        SessionEnvBindingState {
            session_id: record.session_id,
            desired_revision: record.desired_revision,
            desired_profiles: record
                .profiles
                .into_iter()
                .map(|materialized| SessionEnvBindingProfileState {
                    profile: materialized.profile,
                    phase: materialized.phase,
                    content_hash: materialized.content_hash,
                    outdated: false,
                })
                .collect(),
            observed,
            error,
        }
    }

    /// Resolve a set of env-file references into snapshots, capturing content at
    /// this moment (snapshot semantics). Server files are read locally; agent
    /// files are fetched from the owning agent. Missing files produce an error.
    async fn resolve_snapshots(
        &self,
        agent_id: &str,
        refs: &[EnvFileRef],
    ) -> Result<Vec<EnvSnapshot>, String> {
        let mut snapshots = Vec::new();
        for r in refs {
            let content = match r.source {
                EnvSource::Server => self.env_service.store.read(&r.name).await.map_err(|_| {
                    format!("Env file not found. It may have been deleted: {}", r.name)
                })?,
                EnvSource::Agent => {
                    // Agent files are read from the file's owning agent (which is
                    // normally the same agent hosting the session).
                    let owner = r.agent_id.as_deref().unwrap_or(agent_id);
                    let resp = self
                        .agent_command(owner, "agent.env.get", json!({ "name": r.name }))
                        .await?;
                    if resp.get("success").and_then(serde_json::Value::as_bool) != Some(true) {
                        return Err(format!(
                            "Env file not found. It may have been deleted: {}",
                            r.name
                        ));
                    }
                    resp.get("content")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string()
                }
            };
            let parsed = parse_env(&content);
            snapshots.push(EnvSnapshot {
                name: r.name.clone(),
                source: r.source,
                agent_id: r.agent_id.clone(),
                vars: parsed.vars,
                warnings: parsed.warnings,
            });
        }
        Ok(snapshots)
    }

    // ── Quick Commands (issue #95, part 3) ───────────────────────────
}

/// Build a `HandlerAction::Reply` with a standard protocol envelope.
/// Extract an IP address from a WebSocket URL like `ws://192.168.1.5:8080/ws`.
/// Returns `None` if the URL has no recognizable host portion (e.g. hostname-based).
fn extract_ip_from_url(url: &str) -> Option<String> {
    // Strip scheme: ws://host:port/path → host:port/path
    let after_scheme = url.split("://").nth(1)?;
    // Strip path: host:port/path → host:port
    let host_port = after_scheme.split('/').next()?;
    // Strip IPv6 brackets: [::1]:port → ::1:port → ::1
    if host_port.starts_with('[') {
        return host_port
            .split(']')
            .next()?
            .strip_prefix('[')
            .map(String::from);
    }
    // Strip port: host:port → host
    host_port.split(':').next().map(String::from)
}

#[cfg(test)]
mod extract_ip_tests {
    use super::*;

    #[test]
    fn extract_ipv4() {
        assert_eq!(
            extract_ip_from_url("ws://192.168.1.5:8080/ws"),
            Some("192.168.1.5".into())
        );
    }

    #[test]
    fn extract_ipv6() {
        assert_eq!(
            extract_ip_from_url("ws://[fd00::1]:8080/ws"),
            Some("fd00::1".into())
        );
    }

    #[test]
    fn extract_hostname_returns_hostname() {
        assert_eq!(
            extract_ip_from_url("wss://agent.example.com/ws"),
            Some("agent.example.com".into())
        );
    }

    #[test]
    fn extract_no_scheme_returns_none() {
        assert_eq!(extract_ip_from_url("not-a-url"), None);
    }

    #[test]
    fn extract_tunnel_url() {
        assert_eq!(
            extract_ip_from_url("wss://tunnel.example.com/ws"),
            Some("tunnel.example.com".into())
        );
    }
}

/// Serialize a `server.env.list` reply.
///
/// `to_value` cannot fail for a struct of these shapes, but the house pattern
/// keeps a fallback rather than an unwrap — and an empty list is still a valid
/// payload, so a caller reads "no files" instead of losing the reply.
/// Serialize a `server.auth` reply.
///
/// The same payload type the Agent's `client.auth` answers with — one handshake
/// at two ends, so one type. This call is the one that has no client id to put
/// in it, which is why the field is optional rather than required.
fn auth_reply(id: &str, payload: AuthResponsePayload) -> HandlerAction {
    reply_json(
        id,
        "server.auth",
        serde_json::to_value(&payload)
            .unwrap_or(json!({ "status": "failed", "message": "serialization failed" })),
    )
}

/// Serialize a `server.session.relay.begin` refusal.
///
/// A refusal and nothing else, because the success path never reaches here: it
/// returns `HandlerAction::Relay` and starts forwarding without answering.
fn relay_begin_reply(id: &str, refusal: SessionRefusal) -> HandlerAction {
    reply_json(
        id,
        "server.session.relay.begin",
        serde_json::to_value(&refusal)
            .unwrap_or(json!({ "status": "error", "message": "serialization failed" })),
    )
}

/// Serialize a `server.agent.rename` reply.
fn agent_rename_reply(id: &str, reply: AgentRenameReply) -> HandlerAction {
    reply_json(
        id,
        "server.agent.rename",
        serde_json::to_value(&reply).unwrap_or(json!({ "success": false })),
    )
}

/// Serialize a `server.agent.list` reply.
fn agent_list_reply(id: &str, reply: AgentListReply) -> HandlerAction {
    reply_json(
        id,
        "server.agent.list",
        serde_json::to_value(&reply).unwrap_or(json!({ "agents": [] })),
    )
}

/// Serialize a `server.session.env.query` reply.
fn session_env_query_reply(id: &str, payload: SessionEnvQueryResponse) -> HandlerAction {
    reply_json(
        id,
        "server.session.env.query",
        serde_json::to_value(&payload).unwrap_or(json!({ "sourced_files": [] })),
    )
}

/// Serialize a `server.session.env.active` reply.
fn session_env_active_reply(id: &str, payload: SessionEnvActiveResponse) -> HandlerAction {
    reply_json(
        id,
        "server.session.env.active",
        serde_json::to_value(&payload).unwrap_or(json!({ "active": [] })),
    )
}

/// Serialize a `server.session.env.binding.*` reply.
fn session_env_binding_reply(
    id: &str,
    msg_type: &str,
    payload: ClientSessionEnvBindingResponsePayload,
) -> HandlerAction {
    reply_json(
        id,
        msg_type,
        serde_json::to_value(&payload).unwrap_or(json!({ "success": false })),
    )
}

/// Serialize a `server.session.env.effective.get` reply.
fn session_env_effective_reply(
    id: &str,
    payload: ClientSessionEnvEffectiveResponsePayload,
) -> HandlerAction {
    reply_json(
        id,
        "server.session.env.effective.get",
        serde_json::to_value(&payload).unwrap_or(json!({ "success": false })),
    )
}

/// Serialize a session env reply — `apply` and `unset` share one response type
/// and differ only in the wire, so the caller names it.
fn session_env_reply(
    id: &str,
    msg_type: &str,
    payload: ClientSessionEnvResponsePayload,
) -> HandlerAction {
    reply_json(
        id,
        msg_type,
        serde_json::to_value(&payload).unwrap_or(json!({ "success": false })),
    )
}

/// Serialize a `server.session.create` reply. Same fallback reasoning as
/// [`env_list_reply`].
fn session_create_reply(id: &str, payload: ClientSessionCreateResponsePayload) -> HandlerAction {
    let disposition = if payload.success {
        "confirmed"
    } else if payload.session_id.is_some() {
        "partial"
    } else {
        "unsuccessful"
    };
    tracing::info!(
        correlation_id = id,
        disposition,
        context_error = ?payload.context_error,
        session_id = payload.session_id.as_deref(),
        instance_id = payload.instance_id.as_deref(),
        project_id = payload.project_id.as_deref(),
        "Session create outcome"
    );
    reply_json(
        id,
        "server.session.create",
        serde_json::to_value(&payload).unwrap_or(json!({ "success": false })),
    )
}

/// Serialize a `server.session.kill` reply. Same fallback reasoning as
/// [`env_list_reply`].
fn session_kill_reply(id: &str, payload: WebSessionKillResponse) -> HandlerAction {
    reply_json(
        id,
        "server.session.kill",
        serde_json::to_value(&payload).unwrap_or(json!({ "success": false })),
    )
}

/// Serialize a `server.session.capture` reply (#4860).
///
/// The Server validated the Agent's snapshot into
/// [`SessionCaptureResponse`] before forwarding it, so this wire belongs to
/// the typed Web contract. The PNG carrier is part of this Protocol wire; the
/// MCP edge alone turns it into a native content block.
fn session_capture_reply(id: &str, payload: WebSessionCaptureResponse) -> HandlerAction {
    reply_json(
        id,
        "server.session.capture",
        serde_json::to_value(&payload).unwrap_or(json!({
            "success": false,
            "error": "capture response could not be serialized",
            "error_kind": "unavailable",
        })),
    )
}

/// Serialize a `server.session.input` reply (#4860).
fn session_input_reply(id: &str, payload: WebSessionInputResponse) -> HandlerAction {
    reply_json(
        id,
        "server.session.input",
        serde_json::to_value(&payload).unwrap_or(json!({
            "success": false,
            "error": "input response could not be serialized",
            "error_kind": "unavailable",
        })),
    )
}

/// The stable kind for an Agent-relay transport failure (#4860).
///
/// The Agent's own refusal kinds are relayed verbatim; only the relay's
/// deadline and disconnect sentences are classified here.
pub(super) fn session_relay_error_kind(error: &str) -> &'static str {
    if error.starts_with("Timeout") {
        "timeout"
    } else {
        "unavailable"
    }
}

/// Serialize a `server.session.list` reply.
///
/// The first unit to use a union: its two branches share no field, so a
/// discriminated shape would have to invent a tag the wire does not carry.
fn session_list_reply(id: &str, reply: ServerSessionListReply) -> HandlerAction {
    reply_json(
        id,
        "server.session.list",
        serde_json::to_value(&reply).unwrap_or(json!({ "sessions": [] })),
    )
}

/// Serialize a `server.env.write` reply. Same fallback reasoning as
/// [`env_list_reply`].
fn env_write_reply(id: &str, payload: ClientEnvWriteResponsePayload) -> HandlerAction {
    reply_json(
        id,
        "server.env.write",
        serde_json::to_value(&payload).unwrap_or(json!({ "success": false })),
    )
}

/// Serialize a `server.env.delete` reply. Same fallback reasoning as
/// [`env_list_reply`].
fn env_del_reply(id: &str, payload: ClientEnvDeleteResponsePayload) -> HandlerAction {
    reply_json(
        id,
        "server.env.delete",
        serde_json::to_value(&payload).unwrap_or(json!({ "success": false })),
    )
}

/// Serialize a `server.env.get` reply. Same fallback reasoning as
/// [`env_list_reply`].
fn env_get_reply(id: &str, payload: ClientEnvGetResponsePayload) -> HandlerAction {
    reply_json(
        id,
        "server.env.get",
        serde_json::to_value(&payload).unwrap_or(json!({ "success": false })),
    )
}

fn env_list_reply(id: &str, payload: ClientEnvListResponsePayload) -> HandlerAction {
    reply_json(
        id,
        "server.env.list",
        serde_json::to_value(&payload).unwrap_or(json!({ "files": [] })),
    )
}

/// The reply for a request the connection refused **before admission**
/// (`#4433`).
///
/// A new, additive `overloaded` outcome on the existing envelope shape,
/// correlated by the request's own wire and `id`. The reader sends it on the
/// reply lane; if that lane is gone the connection is over and the caller
/// stops rather than leaving the request unanswered.
pub(crate) fn overload_reply(wire: &str, id: &str) -> WsFrame {
    WsFrame::Text(
        json!({
            "msg_type": wire,
            "id": id,
            "timestamp": current_timestamp(),
            "payload": {
                "error": "overloaded",
                "message": "the connection is at its execution bound; retry after in-flight work completes",
            },
        })
        .to_string(),
    )
}

fn reply_json(id: &str, msg_type: &str, payload: serde_json::Value) -> HandlerAction {
    HandlerAction::Reply(Some(WsFrame::Text(
        json!({
            "msg_type": msg_type,
            "id": id,
            "timestamp": current_timestamp(),
            "payload": payload,
        })
        .to_string(),
    )))
}

fn current_timestamp() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Serialise a session for the wire. Shared by `server.session.list` and the
/// `server.sessions.changed` broadcast so both always agree on the field set — the
/// web client feeds either straight into the same state setter.
#[cfg(test)]
pub(crate) fn session_to_info(
    s: &crate::registry::SessionInfo,
    project: Option<&SessionProjectMembership>,
) -> WebSessionInfo {
    session_to_info_with_binding(s, project, None)
}

#[cfg(test)]
pub(crate) fn session_to_info_with_binding(
    s: &crate::registry::SessionInfo,
    project: Option<&SessionProjectMembership>,
    coding_agent_binding: Option<
        &nession_protocol::contracts::session::v1::SessionCodingAgentBindingProjection,
    >,
) -> WebSessionInfo {
    session_to_info_with_projections(s, project, coding_agent_binding, None)
}

pub(crate) fn session_to_info_with_projections(
    s: &crate::registry::SessionInfo,
    project: Option<&SessionProjectMembership>,
    coding_agent_binding: Option<
        &nession_protocol::contracts::session::v1::SessionCodingAgentBindingProjection,
    >,
    worker_provenance: Option<&nession_protocol::contracts::worker::v1::SessionWorkerProvenance>,
) -> WebSessionInfo {
    WebSessionInfo {
        session_id: s.session_id.clone(),
        agent_id: s.agent_id.clone(),
        session_name: s.session_name.clone(),
        status: match s.status {
            SessionStatus::Active => "active",
            SessionStatus::Detached => "detached",
            SessionStatus::Recovering => "recovering",
            SessionStatus::Orphaned => "orphaned",
            SessionStatus::Zombie => "zombie",
        }
        .to_string(),
        window_count: s.window_count,
        attached_clients: s.attached_clients,
        foreground_command: s.foreground_command.clone(),
        working_dir: s.working_dir.clone(),
        instance_id: s.instance_id.clone(),
        server_instance_id: s.server_instance_id.clone(),
        native_session_id: s.native_session_id.clone(),
        // The explicit parent association of this incarnation (#4729); absent
        // when none was declared or no current Agent has reported one.
        parent: s.parent.clone(),
        // The Agent's last reported work-context summary (#4007); omitted when
        // no current Agent has reported one.
        metadata: s.metadata.clone(),
        project_id: project.map(|membership| membership.project_id.clone()),
        // `0` is the unassociated token; an associated entry carries the
        // revision the membership CAS accepts (#4234).
        project_revision: Some(project.map_or(0, |membership| membership.revision)),
        // The same shared serializer feeds `server.session.list` and
        // `server.sessions.changed`, so the two always agree on Activity too.
        activity: s.activity.clone(),
        coding_agent_binding: coding_agent_binding.cloned(),
        worker_provenance: worker_provenance.cloned(),
        workspace_binding: project.and_then(|membership| membership.workspace_binding.clone()),
        last_activity: s.last_activity.to_rfc3339(),
    }
}

#[cfg(test)]
pub(crate) fn session_to_json(
    s: &crate::registry::SessionInfo,
    project: Option<&SessionProjectMembership>,
) -> serde_json::Value {
    serde_json::to_value(session_to_info(s, project)).unwrap_or(json!({}))
}

#[allow(dead_code)]
pub(crate) fn session_to_json_with_binding(
    s: &crate::registry::SessionInfo,
    project: Option<&SessionProjectMembership>,
    coding_agent_binding: Option<
        &nession_protocol::contracts::session::v1::SessionCodingAgentBindingProjection,
    >,
) -> serde_json::Value {
    session_to_json_with_projections(s, project, coding_agent_binding, None)
}

pub(crate) fn session_to_json_with_projections(
    s: &crate::registry::SessionInfo,
    project: Option<&SessionProjectMembership>,
    coding_agent_binding: Option<
        &nession_protocol::contracts::session::v1::SessionCodingAgentBindingProjection,
    >,
    worker_provenance: Option<&nession_protocol::contracts::worker::v1::SessionWorkerProvenance>,
) -> serde_json::Value {
    serde_json::to_value(session_to_info_with_projections(
        s,
        project,
        coding_agent_binding,
        worker_provenance,
    ))
    .unwrap_or(json!({}))
}

/// Convert an agent's `sessions.list` reply into registry entries.
///
/// The agent reports raw tmux fields only; status is derived here from
/// `attached_clients` using the same rule as the agent's SessionWatcher, so
/// the mapping lives in exactly one place. Malformed or unnamed entries are
/// skipped rather than failing the whole refresh.
fn parse_agent_sessions(
    agent_id: &str,
    resp: &serde_json::Value,
) -> Vec<crate::registry::SessionInfo> {
    let now = chrono::Utc::now();
    resp.get("sessions")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|s| {
                    let name = s.get("name").and_then(|v| v.as_str())?;
                    if name.is_empty() {
                        return None;
                    }
                    // The force-refresh reply enumerates the primary endpoint
                    // only. A scoped row here would come from a source that
                    // never verified the external server, so it is skipped;
                    // the watcher publishes scoped inventory on its own
                    // verified path (#4601), and the registry preserves rows
                    // this primary-only reply does not cover.
                    if s.get("server_instance_id").is_some()
                        || s.get("native_session_id").is_some()
                    {
                        return None;
                    }
                    let attached_clients = u32::try_from(
                        s.get("attached_clients")
                            .and_then(serde_json::Value::as_u64)
                            .unwrap_or(0),
                    )
                    .unwrap_or(0);
                    let window_count = u32::try_from(
                        s.get("window_count")
                            .and_then(serde_json::Value::as_u64)
                            .unwrap_or(0),
                    )
                    .unwrap_or(0);
                    let created_at = s
                        .get("created_at")
                        .and_then(serde_json::Value::as_i64)
                        .and_then(|t| chrono::DateTime::from_timestamp(t, 0))
                        .unwrap_or(now);
                    let foreground_command = s
                        .get("foreground_command")
                        .and_then(serde_json::Value::as_str)
                        .filter(|command| !command.is_empty())
                        .map(std::string::ToString::to_string);
                    Some(crate::registry::SessionInfo {
                        session_id: format!("{agent_id}:{name}"),
                        agent_id: agent_id.to_string(),
                        session_name: name.to_string(),
                        status: if attached_clients > 0 {
                            SessionStatus::Active
                        } else {
                            SessionStatus::Detached
                        },
                        window_count,
                        attached_clients,
                        foreground_command,
                        working_dir: s
                            .get("working_dir")
                            .and_then(serde_json::Value::as_str)
                            .filter(|p| !p.is_empty())
                            .map(std::string::ToString::to_string),
                        created_at,
                        last_activity: now,
                        instance_id: s
                            .get("instance_id")
                            .and_then(serde_json::Value::as_str)
                            .filter(|id| !id.is_empty())
                            .map(std::string::ToString::to_string),
                        // Scoped frames are skipped above.
                        server_instance_id: None,
                        native_session_id: None,
                        parent: s.get("parent").cloned().and_then(|raw| {
                            match serde_json::from_value::<
                                nession_protocol::contracts::session::v1::SessionRef,
                            >(raw)
                            {
                                Ok(parent) => Some(parent),
                                Err(error) => {
                                    tracing::warn!(
                                        "Ignoring malformed parent association from agent {agent_id}: {error}"
                                    );
                                    None
                                }
                            }
                        }),
                        metadata: s
                            .get("metadata")
                            .cloned()
                            .and_then(|raw| {
                                serde_json::from_value::<
                                    nession_protocol::contracts::session::v1::SessionMetadataAvailability,
                                >(raw)
                                .ok()
                            }),
                        // The inventory reply carries no Activity; the
                        // replacement preserves a same-incarnation level.
                        activity: None,
                        activity_epoch: None,
                        activity_generation: 0,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) use routes::{dispatch_server, server_descriptors, unit_policy, SERVER_WIRES};
#[cfg(test)]
use routes::{env_file_key, session_by_id, session_by_parts};

mod agy_account;
mod control;
mod image;
mod memory;
mod project;
mod project_location;
mod relay;
mod routes;
mod server_agent_address_update_v1;
mod server_agent_command_response_v1;
mod server_agent_delete_v1;
mod server_agent_directory_list_v1;
mod server_agent_get_v1;
mod server_agent_git_invalidated_v1;
mod server_agent_image_mount_v1;
mod server_agent_image_mounts_v1;
mod server_agent_image_operation_v1;
mod server_agent_image_unmount_v1;
mod server_agent_list_v1;
mod server_agent_reenroll_v1;
mod server_agent_register_v1;
mod server_agent_remove_preview_v1;
mod server_agent_remove_v1;
mod server_agent_rename_v1;
mod server_agent_session_activity_v1;
mod server_agent_session_env_binding_v1;
mod server_agent_session_update_v1;
mod server_agent_terminal_resize_v1;
mod server_agent_timer_observed_v1;
mod server_agent_timer_runs_v1;
mod server_agy_account_activate_v1;
mod server_agy_account_delete_v1;
mod server_agy_account_list_v1;
mod server_agy_account_login_cancel_v1;
mod server_agy_account_login_complete_v1;
mod server_agy_account_login_start_v1;
mod server_agy_account_sync_from_agent_v1;
mod server_agy_account_update_alias_v1;
mod server_auth_v1;
mod server_commands_add_v1;
mod server_commands_list_v1;
mod server_commands_remove_v1;
mod server_commands_update_v1;
mod server_env_delete_v1;
mod server_env_get_v1;
mod server_env_list_v1;
mod server_env_write_v1;
mod server_image_build_cancel_v1;
mod server_image_build_get_v1;
mod server_image_build_list_v1;
mod server_image_build_retry_v1;
mod server_image_build_submit_v1;
mod server_image_build_v1;
mod server_image_get_v1;
mod server_image_impact_get_v1;
mod server_image_library_get_v1;
mod server_image_library_list_v1;
mod server_image_list_v1;
mod server_image_pull_get_v1;
mod server_image_pull_policy_get_v1;
mod server_image_pull_resolve_v1;
mod server_image_pull_submit_v1;
mod server_image_tag_remove_v1;
mod server_image_tag_set_v1;
mod server_info_v1;
mod server_mcp_config_adapters_v1;
mod server_mcp_config_create_v1;
mod server_mcp_config_get_v1;
mod server_mcp_config_list_v1;
mod server_mcp_config_remove_v1;
mod server_mcp_config_share_apply_v1;
mod server_mcp_config_share_preview_v1;
mod server_mcp_config_share_remove_v1;
mod server_mcp_config_share_resync_v1;
mod server_mcp_config_update_v1;
mod server_mcp_endpoint_v1;
mod server_mcp_skill_get_v1;
mod server_mcp_tool_call_v1;
mod server_mcp_tools_list_v1;
mod server_memory_config_get_v1;
mod server_memory_config_update_v1;
mod server_memory_record_promote_v1;
mod server_memory_record_resolve_v1;
mod server_memory_record_retract_v1;
mod server_memory_record_stage_v1;
mod server_memory_retrieve_v1;
mod server_memory_search_v1;
mod server_memory_status_v1;
mod server_project_create_v1;
mod server_project_delete_v1;
mod server_project_get_v1;
mod server_project_list_v1;
mod server_project_location_create_v1;
mod server_project_location_delete_v1;
mod server_project_location_get_v1;
mod server_project_location_list_v1;
mod server_project_location_observe_v1;
mod server_project_location_update_v1;
mod server_project_location_worktree_create_v1;
mod server_project_location_worktree_list_v1;
mod server_project_location_worktree_remove_v1;
mod server_project_update_v1;
mod server_session_attach_v1;
mod server_session_attention_act_v1;
mod server_session_capture_preview_v1;
mod server_session_capture_v1;
mod server_session_create_v1;
mod server_session_create_v2;
mod server_session_env_active_v1;
mod server_session_env_apply_v1;
mod server_session_env_binding_get_v1;
mod server_session_env_binding_reapply_v1;
mod server_session_env_binding_set_v1;
mod server_session_env_effective_get_v1;
mod server_session_env_query_v1;
mod server_session_env_unset_v1;
mod server_session_event_ack_v1;
mod server_session_event_list_v1;
mod server_session_event_publish_v1;
mod server_session_event_subscribe_v1;
mod server_session_image_mount_v1;
mod server_session_image_mounts_v1;
mod server_session_image_unmount_v1;
mod server_session_input_v1;
mod server_session_kill_v1;
mod server_session_list_v1;
mod server_session_metadata_get_v1;
mod server_session_metadata_patch_v1;
mod server_session_metadata_update_v1;
mod server_session_processes_v1;
mod server_session_project_set_v1;
mod server_session_relay_begin_v1;
mod server_session_sandbox_context_v1;
mod server_session_sandbox_enter_v1;
mod server_session_sandbox_focus_v1;
mod server_session_sandbox_image_prepare_v1;
mod server_session_sandbox_images;
mod server_session_sandbox_preflight_v1;
mod server_session_sandbox_return_to_native_v1;
mod server_session_sandbox_workspace;
mod server_skills_adapters_v1;
mod server_skills_file_read_v1;
mod server_skills_files_list_v1;
mod server_skills_get_v1;
mod server_skills_install_v1;
mod server_skills_list_v1;
mod server_skills_remove_v1;
mod server_skills_share_apply_v1;
mod server_skills_share_preview_v1;
mod server_skills_share_remove_v1;
mod server_skills_share_resync_v1;
mod server_skills_update_v1;
mod server_telemetry_config_get_v1;
mod server_telemetry_config_update_v1;
mod server_telemetry_history_v1;
mod server_telemetry_preview_v1;
mod server_telemetry_snapshot_v1;
mod server_telemetry_status_v1;
mod server_telemetry_test_destination_v1;
mod server_timer_assignments_v1;
mod server_timer_cancel_run_v1;
mod server_timer_create_v1;
mod server_timer_delete_v1;
mod server_timer_get_v1;
mod server_timer_keep_session_v1;
mod server_timer_list_v1;
mod server_timer_pause_v1;
mod server_timer_resume_v1;
mod server_timer_run_log_v1;
mod server_timer_run_timeline_v1;
mod server_timer_runs_v1;
mod server_timer_trigger_v1;
mod server_timer_update_v1;
mod server_work_binding_create_v1;
mod server_work_binding_delete_v1;
mod server_work_binding_list_v1;
mod server_work_binding_update_v1;
mod server_work_create_v1;
mod server_work_delete_v1;
mod server_work_get_v1;
mod server_work_list_v1;
mod server_work_update_v1;
mod server_worker_create_v1;
mod server_worker_delete_v1;
mod server_worker_get_v1;
mod server_worker_list_v1;
mod server_worker_run_v1;
mod server_worker_update_v1;
mod server_workspace_create_v1;
mod server_workspace_delete_v1;
mod server_workspace_list_v1;
mod telemetry;
#[cfg(test)]
mod tests;
mod timer;
mod work;
mod worker;

// ── Session metadata unit adapters (#2789) ─────────────────────────────────
//
// Both metadata units authorize the same way and translate the same Agent
// answer, so the shared steps live here rather than in either unit. They are
// not handlers: routes.rs names exactly one leaf handler per Unit.

impl ConnectionHandler {
    /// Authorize client + verify exact Session incarnation + resolve online
    /// owning Agent for AI Resource Management routes (`#3251`).
    /// Does not expose any Agent picker or cross-Agent fallback.
    pub(super) async fn authorize_ai_session_incarnation(
        &mut self,
        session_id: &str,
        expected_instance_id: &str,
        agent_wire: &str,
    ) -> Result<String, (&'static str, String)> {
        if !self.authenticated_client {
            return Err(("unauthorized", "Not authenticated".to_string()));
        }
        let Some(session) = self.session_registry.get(session_id).await else {
            return Err(("not_found", format!("Session '{session_id}' not found")));
        };
        let expected = expected_instance_id.trim();
        if expected.is_empty() || session.instance_id.as_deref() != Some(expected) {
            return Err((
                "incarnation_mismatch",
                format!(
                    "Session incarnation mismatch for '{session_id}': expected '{expected}', current '{}'",
                    session.instance_id.as_deref().unwrap_or("")
                ),
            ));
        }
        match self.agent_registry.get(&session.agent_id).await {
            Some(agent) if agent.status == AgentStatus::Online => {
                let advertised = agent
                    .protocol_manifest
                    .as_ref()
                    .is_some_and(|manifest| manifest.carries(agent_wire));
                if !advertised {
                    return Err((
                        "unsupported",
                        format!(
                            "Agent '{}' does not advertise protocol unit '{agent_wire}'",
                            session.agent_id
                        ),
                    ));
                }
                Ok(session.agent_id)
            }
            Some(_) => Err((
                "offline",
                format!("Agent '{}' is offline", session.agent_id),
            )),
            None => Err(("offline", format!("Agent '{}' not found", session.agent_id))),
        }
    }

    /// Authorize the client and split `agent:name`, then require a registered
    /// online Agent. The Agent remains the metadata owner.
    /// The authenticated Session target for a Sandbox capability unit
    /// (#3124).
    ///
    /// The registry id is split exactly as every other session unit splits
    /// it; the Session must be registered and its Agent online. The Agent
    /// remains the owner of the active Pane and the policy decision.
    pub(super) async fn sandbox_session_target(
        &mut self,
        session_id: &str,
    ) -> Result<(String, String), String> {
        if !self.authenticated_client {
            return Err("Not authenticated".to_string());
        }
        let Some((agent_id, session_name)) = session_id.split_once(':') else {
            return Err("Invalid session_id format. Expected 'agent_id:session_name'".to_string());
        };
        if agent_id.is_empty() || session_name.is_empty() {
            return Err("Invalid session_id format. Expected 'agent_id:session_name'".to_string());
        }
        if self.session_registry.get(session_id).await.is_none() {
            return Err(format!("Session '{session_id}' not found"));
        }
        match self.agent_registry.get(agent_id).await {
            Some(agent) if agent.status == AgentStatus::Online => {
                Ok((agent_id.to_string(), session_name.to_string()))
            }
            Some(_) => Err(format!("Agent '{agent_id}' is offline")),
            None => Err(format!("Agent '{agent_id}' not found")),
        }
    }

    pub(super) async fn resolve_session_metadata_target(
        &mut self,
        session_id: &str,
    ) -> Result<(String, String), SessionMetadataResponse> {
        if !self.authenticated_client {
            return Err(metadata_refusal("unauthorized", "Not authenticated"));
        }
        let Some((agent_id, session_name)) = session_id.split_once(':') else {
            return Err(metadata_refusal(
                "invalid",
                "Invalid session_id format. Expected 'agent_id:session_name'",
            ));
        };
        if agent_id.is_empty() || session_name.is_empty() {
            return Err(metadata_refusal(
                "invalid",
                "Invalid session_id format. Expected 'agent_id:session_name'",
            ));
        }

        match self.agent_registry.get(agent_id).await {
            Some(agent) if agent.status == AgentStatus::Online => {
                Ok((agent_id.to_string(), session_name.to_string()))
            }
            Some(_) => Err(metadata_refusal(
                "unavailable",
                &format!("Agent '{agent_id}' is offline"),
            )),
            None => Err(metadata_refusal(
                "not_found",
                &format!("Agent '{agent_id}' not found"),
            )),
        }
    }

    /// Authorize and resolve one Session target for the Agent-relay capture
    /// and input units (#4860).
    ///
    /// The Server splits the id it issued, requires a registered online Agent,
    /// and relays the native Session name. The Agent alone enforces the
    /// incarnation precondition, the active-pane identity and every Session
    /// level rule; the Server never substitutes another target.
    pub(super) async fn resolve_session_relay_target(
        &mut self,
        session_id: &str,
    ) -> Result<(String, String), (String, String)> {
        if !self.authenticated_client {
            return Err(("unauthorized".to_string(), "Not authenticated".to_string()));
        }
        let Some((agent_id, session_name)) = session_id.split_once(':') else {
            return Err((
                "invalid".to_string(),
                "Invalid session_id format. Expected 'agent_id:session_name'".to_string(),
            ));
        };
        if agent_id.is_empty() || session_name.is_empty() {
            return Err((
                "invalid".to_string(),
                "Invalid session_id format. Expected 'agent_id:session_name'".to_string(),
            ));
        }

        match self.agent_registry.get(agent_id).await {
            Some(agent) if agent.status == AgentStatus::Online => {
                Ok((agent_id.to_string(), session_name.to_string()))
            }
            Some(_) => Err((
                "unavailable".to_string(),
                format!("Agent '{agent_id}' is offline"),
            )),
            None => Err((
                "not_found".to_string(),
                format!("Agent '{agent_id}' not found"),
            )),
        }
    }
}

pub(super) fn metadata_reply(
    id: &str,
    wire: &str,
    response: SessionMetadataResponse,
) -> HandlerAction {
    reply_json(
        id,
        wire,
        serde_json::to_value(&response).unwrap_or(serde_json::json!({
            "success": false,
            "error": "metadata response could not be serialized",
            "error_kind": "unavailable",
        })),
    )
}

/// Translate the Agent's command payload into the shared response.
pub(super) fn metadata_response(
    response: Result<serde_json::Value, String>,
) -> SessionMetadataResponse {
    let value = match response {
        Ok(value) => value,
        Err(error) => return metadata_refusal("unavailable", &error),
    };
    let success = value
        .get("success")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let metadata = value
        .get("metadata")
        .cloned()
        .and_then(|raw| serde_json::from_value::<SessionMetadata>(raw).ok());
    if success && metadata.is_none() {
        return metadata_refusal("unavailable", "Agent answered without Session metadata");
    }
    SessionMetadataResponse {
        success,
        error: value
            .get("error")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        error_kind: value
            .get("error_kind")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        metadata,
        // The Agent is the identity's authority; the Server relays it with the
        // value so a caller can use it as its next write precondition (#4007).
        instance_id: value
            .get("instance_id")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
    }
}

pub(super) fn metadata_refusal(kind: &str, message: &str) -> SessionMetadataResponse {
    SessionMetadataResponse {
        success: false,
        error: Some(message.to_string()),
        error_kind: Some(kind.to_string()),
        metadata: None,
        instance_id: None,
    }
}
