//! WebSocket client for connecting to the central nession-server.
//!
//! The [`ServerClient`] runs a supervisor task that connects to the central
//! server, registers the agent, and then services the connection. If the
//! connection drops for any reason, the supervisor reconnects with exponential
//! backoff and re-registers — the loop never exits until shutdown is requested.
//!
//! Outgoing messages (heartbeats, session updates) are queued on a bounded,
//! coalescing outbox rather than written to the socket directly — one lane per
//! class, holding at most one frame per resource, and never blocking the
//! publisher. The supervisor drains it onto whatever connection is currently
//! live; while disconnected, queued messages are dropped. This means callers
//! never observe a "broken pipe" — sending always succeeds locally and delivery
//! resumes after reconnect. What `#961` added to that is the bound: a socket
//! that looks connected while its writer is stalled can no longer absorb an
//! unbounded backlog. See [`outbox`].
//!
//! ## The two halves of a live connection (`#961-E`)
//!
//! Servicing a connection is two jobs, and until this stage one `select!` loop
//! did both: reading frames and writing them. That was fine while every frame
//! became a detached task, because nothing the loop did could block for long —
//! and it stops being fine the moment dispatch is *bounded*, because the bound
//! is enforced by not reading, and a loop that stops reading also stops
//! draining the outbox. A heartbeat is an outbox message, so a reader parked on
//! a full lane would have been a heartbeat that stops when a session's queue is
//! full: precisely the regression `#961` says must not happen.
//!
//! So they are two tasks now, with one owner each:
//!
//! * [`ServerClient::run_connection`] owns the socket, and drains the outbox and
//!   the response channel. Nothing it does can be parked by business work.
//! * [`ServerClient::read_loop`] owns the stream and the lanes
//!   (`connection::execution`), and is the only half that may park on a bound.
//!
//! The comments on each say what the split makes true.

use anyhow::{Context, Result};
use futures_util::{SinkExt, StreamExt};
use nession_common::extension::ExtensionUnitPolicy;
use nession_common::SecretString;
use nession_mcp::{McpCatalog, ToolContext};
use nession_protocol::contracts::agent::v1::{
    AgentAddress, AgentAddressUpdatePayload, AgentHeartbeatPayload, AgentMetadata,
    AgentRegisterPayload, AgentStatus, HeartbeatMetadata,
};
use nession_protocol::contracts::directory::v1::{
    effective_directory_limit, AgentDirectoryListPayload, DirectoryErrorKind, DirectoryListResponse,
};
use nession_protocol::contracts::env::v1::{
    AgentSessionEnvBindingReportEntry, AgentSessionEnvBindingReportPayload,
    AgentSessionEnvEffectiveGetResponsePayload, ServerSessionEnvBindingGetPayload,
    ServerSessionEnvBindingSetPayload, ServerSessionEnvEffectiveGetPayload,
};
use nession_protocol::contracts::mcp::v1::{
    McpSkillFetchPayload, McpSkillPackageFile, McpSkillPackagePayload, McpSkillPackageReply,
    McpToolCallPayload, McpToolCallReply, McpToolManifest,
};
use nession_protocol::contracts::session::v1::{
    AgentSessionActivityPayload, AgentSessionUpdatePayload, AgentTerminalResizePayload,
    ServerSessionCreatePayload, ServerSessionImageMountPayload, ServerSessionImageMountsPayload,
    ServerSessionImageUnmountPayload, ServerSessionProcessesPayload,
    ServerSessionSandboxContextPayload, ServerSessionSandboxEnterPayload,
    ServerSessionSandboxFocusPayload, ServerSessionSandboxImagePreparePayload,
    ServerSessionSandboxPreflightPayload, ServerSessionSandboxReturnPayload, SessionCapturePayload,
    SessionImageMountErrorKind, SessionImageMountResponse, SessionImageMountsResponse,
    SessionImageObservationCompleteness, SessionImageUnmountResponse, SessionInputPayload,
    SessionMetadataPatchPayload, SessionMetadataUpdatePayload, SessionRef,
};
use nession_protocol::contracts::workspace::v1::{
    AgentWorkspaceDescriptor, AgentWorkspaceKind, AgentWorkspaceStatus,
    ServerWorkspaceCreatePayload, ServerWorkspaceDeletePayload, ServerWorkspaceListPayload,
};
use nession_protocol::{Message, ProtocolMessage};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_tungstenite::{
    connect_async, connect_async_tls_with_config, tungstenite::protocol::Message as WsMessage,
    Connector, MaybeTlsStream, WebSocketStream,
};
use tracing::{debug, error, info, warn};

use crate::connection::execution::{self, Lanes, ResourceKey, SHUTDOWN_GRACE};
use crate::connection::outbox::{Outbox, OutboxFrames};
use crate::connection::sync_intent::{SyncIntent, SyncToken};
// The lanes' boxed work is the shared type: the lane that carries it knows
// nothing about this connection, which is the point of `nession-runtime`.
use nession_runtime::frame::WsFrame;
use nession_runtime::lane::{AdmitError, Work};
use nession_runtime::lifecycle::{CloseReason, ConnectionLifecycle, WriteTimeouts};
use nession_runtime::outbound::{
    ClassLimits, ClassifiedLimits, FrameClass, Outbound, OutboundReceiver, SubmitOutcome,
};
// The three policies by name, because the `core_routes!` invocation at the
// bottom of this file declares one per unit and the names are the column there.
use crate::connection::execution::ExecutionPolicy::{Inline, Key, Query};
use crate::env::EnvStore;
use crate::extension::ExtensionRegistry;
use crate::protocol::core_routes;
use crate::session::events::{SessionEventDraft, SessionEventOutbox, MAX_OUTBOX_FLUSH_BATCH};
use crate::session::metadata::{
    attach_session_summaries, error_kind_and_detail, SessionMetadataStore,
};
use crate::session::registry::SessionRegistry;
use crate::session::service::SessionService;
use crate::tmux::env::profiles_from_snapshots;
use crate::tmux::manager::{InitialSessionMetadata, SessionBindingInput, SessionManager};
use nession_runtime::lane::KeyedLane;

/// Type alias for the WebSocket stream.
type WsStream = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

/// Type alias for the split sink (write half).
type WsSink = futures_util::stream::SplitSink<WsStream, WsMessage>;

/// Type alias for the split stream (read half).
type WsStreamHalf = futures_util::stream::SplitStream<WsStream>;

/// Maximum delay for exponential backoff (30 seconds).
const MAX_RECONNECT_DELAY: Duration = Duration::from_secs(30);

/// Initial delay for exponential backoff (1 second).
const INITIAL_RECONNECT_DELAY: Duration = Duration::from_secs(1);

/// Total budget for one Server connection attempt (#4072): dial, WS upgrade,
/// registration acceptance and the post-accept Environment Binding report.
///
/// One bound over the whole attempt rather than a deadline per phase: a Server
/// that upgrades but never answers must not hold the supervisor, and a caller
/// waiting on the first-start outcome must still get one. A timeout is a
/// transient failure, so the existing backoff retries it; an explicit refusal
/// remains permanent.
const DEFAULT_CONNECT_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(10);

/// How many command responses may be waiting for the socket at once (#961).
///
/// The queue carries one frame per command the Server sent, and a command is
/// answered by the handler task that received it — so this is really a bound on
/// "answers computed but not yet written". Deep enough that an ordinary
/// request/reply exchange never touches it; shallow enough that a Server which
/// has stopped reading cannot make the agent hold more than this many answers in
/// memory. At the extension contracts' 1 MiB read cap that is 32 MiB of frames
/// rather than the unbounded channel's "as much as the Server can ask for".
const AGENT_RESPONSE_QUEUE_SLOTS: usize = 32;

/// The response queue's byte budget (`#4434`).
///
/// The old queue bounded only the frame *count*, so 32 extension reads at the
/// 1 MiB contract cap were 32 MiB of frames — the count bounded nothing a memory
/// budget cares about. Bytes and frames are both enforced here, by the same
/// classified queue the sockets use, and the response class is separate from
/// control so a pong never waits behind a large answer.
const AGENT_RESPONSE_BYTE_BUDGET: usize = 2 * 1024 * 1024;

/// The central connection's response/control class bounds.
const CENTRAL_CLASS_LIMITS: ClassifiedLimits = ClassifiedLimits {
    control: ClassLimits {
        bytes: 256 * 1024,
        frames: 8,
    },
    response: ClassLimits {
        bytes: AGENT_RESPONSE_BYTE_BUDGET,
        frames: AGENT_RESPONSE_QUEUE_SLOTS,
    },
    // The central connection's business stream rides the coalescing outbox,
    // not this queue; the class exists so the shared type is complete.
    stream: ClassLimits {
        bytes: 256 * 1024,
        frames: 4,
    },
};

/// The writing half's reply lane: one bounded, byte-accounted queue shared by
/// every handler task, drained only by [`ServerClient::run_connection`].
///
/// A reply waits for room until the connection closes; a pong is control and
/// never waits. This is the same mechanism as the sockets' classified queue, so
/// the central connection's process-wide accounting is part of the same total.
#[derive(Clone)]
pub(crate) struct ResponseSender {
    queue: Outbound,
}

impl ResponseSender {
    fn channel() -> (Self, OutboundReceiver) {
        let (queue, rx) = Outbound::new(
            "central responses",
            CENTRAL_CLASS_LIMITS,
            Duration::from_secs(15),
        );
        (Self { queue }, rx)
    }

    /// Queue one command response. Waits for room; never silently drops.
    pub(crate) async fn send(&self, message: WsMessage) -> Result<()> {
        let Some(frame) = WsFrame::from_tungstenite(message) else {
            return Err(anyhow::anyhow!(
                "a raw tungstenite frame cannot be sent as a response"
            ));
        };
        self.queue
            .send_reply(frame)
            .await
            .map_err(|error| anyhow::anyhow!("the response queue is closed: {error}"))
    }

    /// Queue one command response **without waiting** (`#4433`'s explicit
    /// overload outcome).
    ///
    /// The reader answers a refused request through this. It must not park the
    /// reader on the very queue that is already behind: if the response class
    /// has no room, the refusal cannot be delivered and the caller ends the
    /// connection.
    pub(crate) fn try_send(&self, message: WsMessage) -> Result<()> {
        let Some(frame) = WsFrame::from_tungstenite(message) else {
            return Err(anyhow::anyhow!(
                "a raw tungstenite frame cannot be sent as a response"
            ));
        };
        match self.queue.try_submit(FrameClass::Response, frame) {
            SubmitOutcome::Accepted => Ok(()),
            SubmitOutcome::Refused(error) => Err(anyhow::anyhow!(
                "the response queue refused the overload reply: {error}"
            )),
            SubmitOutcome::Closed => Err(anyhow::anyhow!("the response queue is closed")),
        }
    }

    /// Queue one control frame (a pong), without waiting.
    pub(crate) fn send_control(&self, message: WsMessage) -> Result<()> {
        let Some(frame) = WsFrame::from_tungstenite(message) else {
            return Err(anyhow::anyhow!(
                "a raw tungstenite frame cannot be sent as a control frame"
            ));
        };
        self.queue
            .send_control(frame)
            .map_err(|error| anyhow::anyhow!("the control queue is closed: {error}"))
    }

    #[cfg(test)]
    fn test_channel() -> (Self, OutboundReceiver) {
        Self::channel()
    }
}

/// Message type constants for agent-to-server protocol.
pub mod msg_types {
    /// The registration operation, in both directions: the agent sends it, and
    /// the server's acceptance is a *reply* under the same name. One wire per
    /// operation — a reply is told from a request by the envelope's `id`, not
    /// by a `.response` suffix it no longer carries.
    pub const AGENT_REGISTER: &str = "server.agent.register";
    /// Control, not an operation: the agent sends it, the server handles it,
    /// and nothing answers it. It used to be `server.agent.heartbeat` — a
    /// spelling that read as "the server answers this", which stopped being
    /// true the moment the acknowledgement was recognised as a message of its
    /// own rather than a reply. See `docs/architecture/protocol.md` § *Control*.
    pub const CONTROL_HEARTBEAT: &str = "control.heartbeat";
    /// Control, same category as the heartbeat, and declared here because this
    /// module is where the agent's server-connection wires live. The runtime
    /// that answers a ping with a pong is the peer-to-peer one
    /// (`server::websocket`), and both of them — and the server — handle all
    /// three control wires, because control is symmetric.
    pub const CONTROL_PING: &str = "control.ping";
    pub const CONTROL_PONG: &str = "control.pong";
    pub const AGENT_SESSION_UPDATE: &str = "server.agent.session-update";
    /// One-way Activity level for one Session (#3804). A separate unit from the
    /// session update because it must not stamp the Server's recency.
    pub const AGENT_SESSION_ACTIVITY: &str = "server.agent.session-activity";
    /// One-way: the Agent reports every live Session's observed Environment
    /// Binding after registration, so the Server's observed cache can be
    /// rebuilt from the runtime that owns it (#170).
    pub const AGENT_SESSION_ENV_BINDING: &str = "server.agent.session-env-binding";
    pub const AGENT_ADDRESS_UPDATE: &str = "server.agent.address-update";
    /// Durable Session Event publication (`#5581`, `#5658`), acknowledged by
    /// the Server with a `SessionEventPublishReceipt` under the same wire name.
    pub const AGENT_SESSION_EVENT_PUBLISH: &str = "server.session.event.publish";
    /// One-way: the Agent reports observed Timer realization state (#3807).
    pub const AGENT_TIMER_OBSERVED: &str = "server.agent.timer-observed";
    /// One-way: the Agent reports sanitized Timer run history facts (#3809).
    pub const AGENT_TIMER_RUNS: &str = "server.agent.timer-runs";
    /// Server asks the agent for its live tmux session list. Used by the web
    /// UI's force-refresh so the server can rebuild its registry from the
    /// agent's actual state instead of waiting for the next watcher poll.
    pub const SERVER_SESSIONS_LIST: &str = "agent.session.report";
}

// `SessionUpdatePayload` used to be declared here, beside the code that sends
// it. It is [`AgentSessionUpdatePayload`] now, in `contracts/session/v1.rs` —
// a wire type with a private definition is a second answer to a question the
// contract already owns, and nothing keeps the two agreeing. Its doc comment
// carries the full account.

/// Payload for registration response from server.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisterResponsePayload {
    pub status: String,
    pub message: String,
    /// Heartbeat interval the server wants this agent to use, in seconds.
    #[serde(default)]
    pub heartbeat_interval_secs: Option<u64>,
}

/// WebSocket client that connects to the central nession-server.
///
/// The client owns a supervisor task that handles connection, registration,
/// the message loop, and automatic reconnection with exponential backoff.
pub struct ServerClient {
    /// Server URL (e.g., "wss://server.example.com:8443").
    server_url: String,
    /// Total budget for one attempt (see [`DEFAULT_CONNECT_ATTEMPT_TIMEOUT`]).
    connect_attempt_timeout: Duration,
    /// Verifies the Server certificate against a deployment-supplied CA bundle
    /// instead of only the compiled-in public roots. `None` keeps the default.
    tls_connector: Option<Connector>,
    /// Authentication token for the server.
    auth_token: String,
    /// Agent identifier.
    agent_id: String,
    /// Hostname of the machine running the agent.
    hostname: String,
    /// IP address of the agent.
    ip_address: String,
    /// Port where the agent's WebSocket server is listening.
    port: u16,
    /// Public WebSocket URL for clients (e.g. "wss://agent.example.com/ws").
    /// When set, the server returns this to clients on session attach.
    connect_url: Option<String>,
    /// All advertised endpoints (detected NICs + config-declared), finalised
    /// (deduped, priority-ordered, capped). Sent in the register payload.
    addresses: Vec<AgentAddress>,
    /// Human-readable display name for the web UI (from agent config).
    display_name: Option<String>,
    /// Default working directory for new tmux sessions.
    default_working_dir: String,
    /// Registry for dispatching the units the composed providers declare.
    extension_registry: Option<Arc<ExtensionRegistry>>,
    /// The Extension-contributed MCP Tools this Agent advertises (`#3778`).
    /// Sent on every registration; `None` when no Extension contributes one.
    mcp_tool_manifest: Option<McpToolManifest>,
    /// The composed catalog and the context its Tool handlers receive. The
    /// Server relays `agent.mcp.tool.call` here; the Agent validates the named
    /// target and executes through exactly the catalog its own MCP endpoint
    /// serves.
    mcp_catalog: Option<Arc<McpCatalog>>,
    mcp_tool_context: Option<Arc<ToolContext>>,
    /// The Agent's durable inbound token (#3440). Sent to the Server on every
    /// registration so attach can hand it to an authenticated client; never
    /// put in a URL, log or public view.
    agent_token: SecretString,
    /// Agent metadata.
    metadata: AgentMetadata,
    /// Tmux manager for handling session commands.
    tmux: Arc<SessionManager>,
    /// The Agent's one filesystem view (`#4869`). The P2P listener owns the
    /// same [`FileOps`](crate::fs::ops::FileOps) instance through
    /// `AgentServer`; the runtime hands that Arc here so Server-relayed
    /// directory navigation and direct file browsing see one sandbox and one
    /// mutation lock. `None` in direct test constructions makes the unit
    /// answer `unsupported` rather than inventing a filesystem.
    file_ops: Option<Arc<crate::fs::ops::FileOps>>,
    /// Verified server registry for scoped Session commands (#4601). `None`
    /// on a build/test without discovery: a scoped command is then refused
    /// rather than resolved against the primary server.
    #[cfg(unix)]
    discovery: Option<Arc<crate::tmux::discovery::TmuxServerRegistry>>,
    /// Session-owned metadata (#2789). The runtime replaces the locally built
    /// store with the one shared with the P2P listener via
    /// [`Self::with_session_metadata`], so both paths hold one per-instance
    /// lock.
    session_metadata: Arc<SessionMetadataStore>,
    /// Store for agent-local env files under `~/.nession/agent/envs`.
    env_store: EnvStore,
    /// The **process's** mutation lane (#1021).
    ///
    /// Shared with the peer-to-peer listener: both mutate the same tmux
    /// sessions and the same file sandbox, and a lane per path orders each
    /// path and not the two between them.
    mutations: Arc<KeyedLane<ResourceKey>>,
    /// Outbox for the live central-server connection, when connected.
    ///
    /// Set for the lifetime of [`Self::supervise`] so session mutations can
    /// push a snapshot without waiting for [`SessionWatcher`]'s poll interval.
    session_publish: Arc<Mutex<Option<ServerClientHandle>>>,
    /// The post-create preparation hook composed by `runtime.rs` (`#4073`).
    /// Shared with the P2P listener so a direct and a relayed create prepare
    /// identically; `None` in direct constructions (tests).
    session_created: Option<crate::session_created::SharedSessionCreatedHook>,
    /// The same runtime registry and attach service the P2P listener uses
    /// (#4860), so an MCP input relayed by the Server writes through the one
    /// Session writer and ControlLease. `None` in direct constructions that do
    /// not compose a Session runtime; those commands then refuse explicitly.
    sessions: Option<Arc<SessionRegistry>>,
    service: Option<Arc<SessionService>>,
    /// Durable disk-backed Session Event outbox (`#5581`, `#5658`), drained on
    /// connect/notify and retired only after `SessionEventPublishReceipt`.
    event_outbox: Arc<SessionEventOutbox>,
    /// Durable Agent-side Timer desired/tombstone store (#3807).
    timer_store: Arc<crate::timer::AgentTimerStore>,
    /// Single canonical Timer Executor Registry & durable Run Manager (#3809).
    timer_run_manager: Arc<crate::timer::run_manager::TimerRunManager>,
    /// Agent-owned Telemetry Capability controller (#4851).
    telemetry_controller: Arc<crate::telemetry_controller::AgentTelemetryController>,
    /// Agent-owned Memory Runtime P2a host (#5893). Default-quiet when disabled.
    memory_runtime: Arc<crate::memory_runtime::MemoryRuntime>,
    /// Independent non-project, user-level Skills Management domain (#3251).
    skills_manager: Arc<crate::skills::SkillManager>,
    /// Independent non-project, user-level MCP Configuration domain (#3251).
    mcp_config_manager: Arc<crate::mcp_config::McpManager>,
    /// Shared AGY extension for Server-managed accounts, login, and host sync (#5835).
    agy_extension: Option<Arc<nession_agy::agent::AgyAgentExtension>>,
}

/// The Session identity fields carried by an inventory update (#4601).
///
/// Grouped rather than passed as three more positional arguments: the scope is
/// one identity, and a caller cannot accidentally supply a native id without
/// its server.
#[derive(Debug, Clone, Copy, Default)]
pub struct SessionUpdateIdentity<'a> {
    pub instance_id: Option<&'a str>,
    pub server_instance_id: Option<&'a str>,
    pub native_session_id: Option<&'a str>,
    /// The declared parent association of this incarnation (#4729). `None`
    /// means no declared parent (or a legacy Agent that cannot report one).
    pub parent: Option<&'a SessionRef>,
}

/// One Session inventory frame to queue.
///
/// `key` is the outbox coalescing identity: the display name for a legacy
/// Session, the opaque scoped id for a scoped one. Two servers can hold equal
/// display names, and keying both on the name would let one pending frame
/// supersede the other (#4601).
pub struct SessionInventory<'a> {
    pub key: &'a str,
    pub session_name: &'a str,
    pub status: &'a str,
    pub window_count: u32,
    pub attached_clients: u32,
    pub foreground_command: Option<&'a str>,
    pub identity: SessionUpdateIdentity<'a>,
}

/// Build the outbound WebSocket TLS connector for a Server CA bundle.
///
/// Every certificate in the PEM bundle becomes a trust anchor for the Server
/// connection. The bundle replaces the compiled-in public roots for this
/// connection only; the cooperative handoff ingress is a private-CA endpoint,
/// so a public root would not authenticate it and a mixed store would hide a
/// misconfigured bundle.
fn server_tls_connector(path: &str) -> Result<Connector> {
    let file =
        std::fs::File::open(path).with_context(|| format!("open the Server CA bundle {path:?}"))?;
    let mut reader = std::io::BufReader::new(file);
    let mut roots = rustls::RootCertStore::empty();
    let mut count = 0usize;
    for cert in rustls_pemfile::certs(&mut reader) {
        let cert = cert.with_context(|| format!("read the Server CA bundle {path:?}"))?;
        roots
            .add(cert)
            .with_context(|| format!("add a Server CA trust anchor from {path:?}"))?;
        count += 1;
    }
    anyhow::ensure!(
        count > 0,
        "the Server CA bundle {path:?} contains no certificates"
    );
    let client = rustls::ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Connector::Rustls(Arc::new(client)))
}

/// Handle to a running [`ServerClient`] for sending messages and shutdown.
///
/// Messages are queued on a channel and delivered by the supervisor task to
/// the live connection. Sends never fail due to a dropped connection.
#[derive(Clone)]
pub struct ServerClientHandle {
    outbox: Outbox,
    event_outbox: Arc<SessionEventOutbox>,
    shutdown_tx: mpsc::Sender<()>,
    agent_id: String,
    /// Agent version info — included in each heartbeat.
    metadata: AgentMetadata,
    /// Set by the supervisor after a reconnection so that the
    /// SessionWatcher can force a full session re-sync to the server.
    sync_intent: Arc<SyncIntent>,
    /// Set by the supervisor to indicate whether the connection is currently live.
    /// The SessionWatcher checks this to skip sending updates while disconnected.
    connected: Arc<AtomicBool>,
    /// Test-only deterministic publication fault (#2976). A watcher test arms
    /// one matching session name to fail or to mark a new reconnect request
    /// during that publish, so the retry/generation rules are exercised against
    /// the real watcher and outbox rather than a mocked one.
    #[cfg(test)]
    publish_fault: Arc<Mutex<PublishFault>>,
}

impl ServerClientHandle {
    /// The Agent id this connection reports under.
    ///
    /// Read-only: an outbound payload names its Agent from this value rather
    /// than a second copy that could drift from the registered identity.
    pub fn agent_id(&self) -> &str {
        &self.agent_id
    }

    /// Mark that a full session sync is needed (called by supervisor on reconnect).
    pub fn mark_sync_needed(&self) {
        self.sync_intent.mark();
    }

    /// Whether a full session re-sync is required, without clearing the intent.
    ///
    /// The [`SessionWatcher`] observes this before querying tmux and clears the
    /// exact request with [`Self::clear_sync_needed_if`] only after every frame
    /// of the snapshot was accepted by the outbox: an enumeration or publication
    /// failure leaves the Server's view just as unknown as it was, so it must not
    /// consume the intent that says so.
    pub fn is_sync_needed(&self) -> bool {
        self.sync_intent.is_needed()
    }

    /// The full-resync request currently owed, if any.
    pub(crate) fn sync_needed_token(&self) -> Option<SyncToken> {
        self.sync_intent.token()
    }

    /// Clear the observed request only if no newer one arrived since.
    ///
    /// Returns `false` when a reconnect or a refused publish marked a newer
    /// request while the snapshot was being published; that newer request owns
    /// the intent and the watcher must run another full re-sync.
    pub(crate) fn clear_sync_needed_if(&self, token: SyncToken) -> bool {
        self.sync_intent.clear_if_current(token)
    }

    /// Returns `true` when the supervisor has an active connection to the server.
    /// The SessionWatcher uses this to skip sending updates while disconnected.
    ///
    /// This is *not* what bounds the outbox — it cannot be, because a socket can
    /// look connected while its writer is stalled in `send().await`, which is
    /// exactly the case `#961`'s backpressure section is about. The bound is the
    /// outbox's own, per class; this only avoids publishing state nobody will
    /// write. See `connection::outbox`.
    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::SeqCst)
    }

    /// Queue a heartbeat message for delivery to the server.
    ///
    /// Publishes into the heartbeat *lane*, which holds one heartbeat: a second
    /// publish supersedes the first rather than queueing behind it, because a
    /// heartbeat is a liveness level and the Server wants the latest one. See
    /// `connection::outbox` — nothing here waits for room or for the socket.
    pub fn send_heartbeat(
        &self,
        status: AgentStatus,
        session_count: u32,
        active_sessions: u32,
        uptime_seconds: u64,
        load_average: [f64; 3],
    ) -> Result<()> {
        let payload = AgentHeartbeatPayload {
            agent_id: self.agent_id.clone(),
            status,
            session_count,
            active_sessions,
            metadata: HeartbeatMetadata {
                uptime_seconds,
                load_average,
                agent: Some(self.metadata.clone()),
            },
        };
        let msg = new_message(msg_types::CONTROL_HEARTBEAT, payload);
        self.outbox.send_heartbeat(frame(&msg)?)
    }

    /// Queue a session update message for delivery to the server.
    ///
    /// Publishes into the session-state lane under the session's name: one
    /// update per session is pending at a time, and a newer one supersedes the
    /// older — the Server upserts by session id, so an intermediate state that
    /// was never sent is not a fact anybody lost.
    #[allow(clippy::too_many_arguments)] // one wire snapshot: state plus its identity fences
    pub fn send_session_update(
        &self,
        session_name: &str,
        status: &str,
        window_count: u32,
        attached_clients: u32,
        foreground_command: Option<&str>,
        identity: SessionUpdateIdentity<'_>,
    ) -> Result<()> {
        self.send_session_inventory(SessionInventory {
            key: session_name,
            session_name,
            status,
            window_count,
            attached_clients,
            foreground_command,
            identity,
        })
    }

    /// Queue one Session inventory frame under its canonical coalescing key.
    pub fn send_session_inventory(&self, inventory: SessionInventory<'_>) -> Result<()> {
        let payload = AgentSessionUpdatePayload {
            agent_id: self.agent_id.clone(),
            session_name: inventory.session_name.to_string(),
            status: inventory.status.to_string(),
            window_count: inventory.window_count,
            attached_clients: inventory.attached_clients,
            foreground_command: inventory
                .foreground_command
                .map(std::string::ToString::to_string),
            instance_id: inventory
                .identity
                .instance_id
                .map(std::string::ToString::to_string),
            server_instance_id: inventory
                .identity
                .server_instance_id
                .map(std::string::ToString::to_string),
            native_session_id: inventory
                .identity
                .native_session_id
                .map(std::string::ToString::to_string),
            parent: inventory.identity.parent.cloned(),
        };
        let msg = new_message(msg_types::AGENT_SESSION_UPDATE, payload);
        #[cfg(test)]
        if self.take_session_update_fault(inventory.session_name) == Some(true) {
            return Err(anyhow::anyhow!(
                "injected session-update publication failure"
            ));
        }
        self.outbox.send_session_update(inventory.key, frame(&msg)?)
    }

    /// Queue one Session's Activity level (#3804).
    ///
    /// A level, not a history: the Server keeps only the latest accepted value.
    /// One frame per Session is pending at a time, under an Activity-specific
    /// outbox key so it never supersedes the Session inventory frame.
    pub fn send_session_activity(
        &self,
        session_name: &str,
        payload: AgentSessionActivityPayload,
    ) -> Result<()> {
        let msg = new_message(msg_types::AGENT_SESSION_ACTIVITY, payload);
        self.outbox
            .send_session_activity(session_name, frame(&msg)?)
    }

    /// Queue an address-update message for delivery to the server.
    ///
    /// Called by the network watcher when interfaces change. The server
    /// replaces the agent's advertised address list and re-probes
    /// reachability. One address list is pending at a time: the list is a level,
    /// and a re-scan has superseded the previous one by definition.
    pub fn send_address_update(&self, addresses: Vec<AgentAddress>) -> Result<()> {
        let payload = AgentAddressUpdatePayload {
            agent_id: self.agent_id.clone(),
            addresses,
        };
        let msg = new_message(msg_types::AGENT_ADDRESS_UPDATE, payload);
        self.outbox.send_address_update(frame(&msg)?)
    }

    /// Access the durable Session Event outbox shared with the connection writer.
    pub fn event_outbox(&self) -> &Arc<SessionEventOutbox> {
        &self.event_outbox
    }

    /// Persist and enqueue one canonical Session Event for ACK-gated delivery (`#5581`, `#5658`).
    pub fn send_session_event(&self, draft: SessionEventDraft) -> Option<String> {
        self.event_outbox.enqueue(draft)
    }

    /// Queue a terminal resize event for delivery to the central server, which
    /// broadcasts it to relay clients attached to the session.
    ///
    /// `session_id` is the FULL `agent:name` id — the server's
    /// `handle_agent_terminal_resize` looks up relay clients by `payload.session_id`
    /// (not the bare session name). It is also this lane's key, so one size per
    /// session is pending at a time.
    /// The `incarnation`/`generation` pair is the level identity the resize
    /// lane observed this size under; the outbox will not let an older
    /// observation replace a newer pending one (#4499).
    pub fn send_terminal_resize_at(
        &self,
        session_id: &str,
        cols: u16,
        rows: u16,
        incarnation: u64,
        generation: u64,
    ) -> Result<()> {
        let payload = AgentTerminalResizePayload {
            session_id: session_id.to_string(),
            cols,
            rows,
        };
        let msg = new_message("agent.terminal.resize", payload);
        self.outbox
            .send_terminal_resize_at(session_id, incarnation, generation, frame(&msg)?)
    }

    /// Request the client to shut down.
    pub async fn shutdown(&self) -> Result<()> {
        self.shutdown_tx
            .send(())
            .await
            .context("failed to send shutdown signal")
    }
}

/// One armed deterministic publish fault (#2976), consumed by the next matching
/// session-update publish.
///
/// A test can make that publish fail, or make it succeed while marking a new
/// reconnect request — the two interleavings the full-resync ownership rule must
/// survive. Nothing here exists in a production build.
#[cfg(test)]
#[derive(Debug, Default)]
pub(crate) struct PublishFault {
    session: Option<String>,
    remaining: usize,
    fail: bool,
    mark_sync: bool,
}

#[cfg(test)]
impl ServerClientHandle {
    /// Arm one deterministic fault for the next session-update publish whose
    /// session name matches `session` (`None` matches any name).
    ///
    /// `fail` makes the publish return `Err` (the outbox owner refused it);
    /// `mark_sync` marks a new full-resync request before the publish proceeds.
    pub(crate) fn inject_session_update_fault(
        &self,
        session: Option<&str>,
        fail: bool,
        mark_sync: bool,
    ) {
        let mut fault = self
            .publish_fault
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *fault = PublishFault {
            session: session.map(str::to_string),
            remaining: 1,
            fail,
            mark_sync,
        };
    }

    fn take_session_update_fault(&self, session: &str) -> Option<bool> {
        let mut fault = self
            .publish_fault
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if fault.remaining == 0 || fault.session.as_deref().is_some_and(|name| name != session) {
            return None;
        }
        fault.remaining -= 1;
        if fault.mark_sync {
            self.sync_intent.mark();
        }
        Some(fault.fail)
    }

    /// A handle detached from any supervisor, with the frames it publishes into.
    ///
    /// The receiver comes back with the handle because dropping it is what
    /// *closes* the outbox — a test that wants a live publisher has to hold it.
    /// `connected` is the connection-liveness flag the watcher and heartbeat
    /// read; no socket is involved either way.
    pub(crate) fn test_handle(connected: bool) -> (Self, OutboxFrames) {
        Self::test_handle_for_test(connected)
    }
}

impl ServerClientHandle {
    /// Cross-crate test seam (#5777 M5b).
    #[doc(hidden)]
    pub fn test_handle_for_test(connected: bool) -> (Self, OutboxFrames) {
        let sync_intent = Arc::new(SyncIntent::new());
        let (outbox, frames) = Outbox::new(Arc::clone(&sync_intent));
        let event_outbox = SessionEventOutbox::in_memory("test-agent");
        let (shutdown_tx, _shutdown_rx) = mpsc::channel(1);
        (
            Self {
                outbox,
                event_outbox,
                shutdown_tx,
                agent_id: "test-agent".to_string(),
                metadata: AgentMetadata {
                    tmux_version: String::new(),
                    os_version: String::new(),
                    nession_version: String::new(),
                    image_tag: String::new(),
                    architecture: String::new(),
                    os: String::new(),
                    variant: None,
                },
                sync_intent,
                connected: Arc::new(AtomicBool::new(connected)),
                #[cfg(test)]
                publish_fault: Arc::new(Mutex::new(PublishFault::default())),
            },
            frames,
        )
    }
}

/// One protocol message as the frame the outbox carries.
///
/// Serialized at the publish site rather than in the writer, because the
/// frame's *length* is what the lane charges against its byte budget — a lane
/// that queued the payload and serialized later would be bounding an estimate.
fn frame<P: Serialize>(msg: &ProtocolMessage<P>) -> Result<WsMessage> {
    Ok(WsMessage::Text(serde_json::to_string(msg)?))
}

impl ServerClient {
    /// Create a new server client.
    ///
    /// # Arguments
    /// * `server_url` - WebSocket URL of the server (e.g., "wss://server.example.com:8443")
    /// * `auth_token` - Authentication token for the server
    /// * `agent_id` - Unique identifier for this agent
    /// * `hostname` - Hostname of the machine
    /// * `ip_address` - IP address of the agent
    /// * `port` - Port where the agent's WebSocket server is listening
    /// * `connect_url` - Public WebSocket URL for P2P client connections
    /// * `addresses` - Finalised advertised endpoints (detected + declared)
    /// * `metadata` - Agent metadata (tmux version, OS version, etc.)
    /// * `tmux` - Tmux manager for handling session commands
    /// * `default_working_dir` - Default working directory for new tmux sessions
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        server_url: impl Into<String>,
        auth_token: impl Into<String>,
        agent_id: impl Into<String>,
        hostname: impl Into<String>,
        ip_address: impl Into<String>,
        port: u16,
        connect_url: Option<String>,
        addresses: Vec<AgentAddress>,
        display_name: Option<String>,
        metadata: AgentMetadata,
        tmux: Arc<SessionManager>,
        default_working_dir: String,
        extension_registry: Option<Arc<ExtensionRegistry>>,
        agent_token: SecretString,
        mutations: Arc<KeyedLane<ResourceKey>>,
    ) -> Self {
        let env_root = nession_common::paths::agent_envs_dir()
            .unwrap_or_else(|_| std::path::PathBuf::from(".nession/agent/envs"));
        let agent_id_str = agent_id.into();
        let event_outbox = SessionEventOutbox::in_memory(agent_id_str.clone());
        let timer_store = Arc::new(crate::timer::AgentTimerStore::in_memory());
        let timer_run_manager = Arc::new(crate::timer::run_manager::TimerRunManager::in_memory(
            agent_id_str.clone(),
            Arc::clone(&timer_store),
            Arc::new(crate::timer::executor::ExecutorRegistry::empty()),
        ));
        let telemetry_controller = Arc::new(
            crate::telemetry_controller::AgentTelemetryController::default_for_node(
                agent_id_str.clone(),
            ),
        );
        let memory_runtime = Arc::new(crate::memory_runtime::MemoryRuntime::disabled(
            agent_id_str.clone(),
            crate::memory_runtime::MemoryRuntimePaths::from_nession_home_or_fallback(),
        ));
        Self {
            server_url: server_url.into(),
            connect_attempt_timeout: DEFAULT_CONNECT_ATTEMPT_TIMEOUT,
            tls_connector: None,
            auth_token: auth_token.into(),
            agent_id: agent_id_str,
            hostname: hostname.into(),
            ip_address: ip_address.into(),
            port,
            connect_url,
            addresses,
            display_name,
            default_working_dir,
            extension_registry,
            mcp_tool_manifest: None,
            mcp_catalog: None,
            mcp_tool_context: None,
            metadata,
            session_metadata: Arc::new(SessionMetadataStore::new(Arc::clone(&tmux))),
            tmux,
            file_ops: None,
            #[cfg(unix)]
            discovery: None,
            agent_token,
            mutations,
            env_store: EnvStore::new(env_root),
            session_publish: Arc::new(Mutex::new(None)),
            session_created: None,
            sessions: None,
            service: None,
            event_outbox,
            timer_store,
            timer_run_manager,
            telemetry_controller,
            memory_runtime,
            skills_manager: Arc::new(crate::skills::SkillManager::new()),
            mcp_config_manager: Arc::new(crate::mcp_config::McpManager::new()),
            agy_extension: None,
        }
    }

    /// Attach the verified server registry (#4601).
    ///
    /// Composed by `runtime.rs` with the same registry the watcher and the P2P
    /// listener use. Tests leave it unset, which makes a scoped command refuse
    /// instead of falling back to the primary server.
    #[cfg(unix)]
    pub fn with_discovery(
        mut self,
        discovery: Arc<crate::tmux::discovery::TmuxServerRegistry>,
    ) -> Self {
        self.discovery = Some(discovery);
        self
    }

    /// Attach the post-create preparation hook (`#4073`).
    ///
    /// The runtime composes one hook and hands the same value to the P2P
    /// listener, so a Server-relayed create and a direct create cannot diverge.
    pub fn with_session_created_hook(
        mut self,
        hook: crate::session_created::SharedSessionCreatedHook,
    ) -> Self {
        self.session_created = Some(hook);
        self
    }

    /// Attach the Session runtime the P2P listener already owns (`#4860`).
    ///
    /// Composed by `runtime.rs`: a Server-relayed MCP capture or input must use
    /// the same registry and attach policy as a direct peer, not a second
    /// runtime. Without it those commands refuse explicitly instead of opening
    /// a private path to tmux.
    pub fn with_session_runtime(
        mut self,
        sessions: Arc<SessionRegistry>,
        service: Arc<SessionService>,
    ) -> Self {
        self.sessions = Some(sessions);
        self.service = Some(service);
        self
    }

    /// Use the process-wide metadata store instead of the local construction.
    ///
    /// The P2P listener and this central connection must serialize metadata
    /// writes against the same lock; the runtime builds one store and hands it
    /// to both.
    /// Attach the Agent's one filesystem view (`#4869`).
    ///
    /// `runtime.rs` passes the same `Arc<FileOps>` its P2P listener holds, so a
    /// Server-relayed directory read and a direct file-browser read resolve
    /// paths and serialize mutations through one instance.
    pub fn with_file_ops(mut self, file_ops: Arc<crate::fs::ops::FileOps>) -> Self {
        self.file_ops = Some(file_ops);
        self
    }

    pub fn with_session_metadata(mut self, store: Arc<SessionMetadataStore>) -> Self {
        self.session_metadata = store;
        self
    }

    /// Attach a disk-backed durable Session Event outbox (`#5581`, `#5658`).
    pub fn with_event_outbox(mut self, outbox: Arc<SessionEventOutbox>) -> Self {
        self.event_outbox = outbox;
        self
    }

    /// Attach a disk-backed durable Agent Timer store (`#3807`).
    pub fn with_timer_store(mut self, timer_store: Arc<crate::timer::AgentTimerStore>) -> Self {
        self.timer_store = timer_store;
        self
    }

    /// Attach a durable Agent Timer Run Manager (`#3809`).
    pub fn with_timer_run_manager(
        mut self,
        timer_run_manager: Arc<crate::timer::run_manager::TimerRunManager>,
    ) -> Self {
        self.timer_run_manager = timer_run_manager;
        self
    }

    pub fn with_telemetry_controller(
        mut self,
        telemetry_controller: Arc<crate::telemetry_controller::AgentTelemetryController>,
    ) -> Self {
        self.telemetry_controller = telemetry_controller;
        self
    }

    pub fn with_memory_runtime(
        mut self,
        memory_runtime: Arc<crate::memory_runtime::MemoryRuntime>,
    ) -> Self {
        self.memory_runtime = memory_runtime;
        self
    }

    #[cfg(test)]
    pub(crate) async fn test_dispatch_core(
        &self,
        msg_type: &str,
        payload: serde_json::Value,
    ) -> Result<Vec<serde_json::Value>> {
        let (responses, mut rx) = ResponseSender::test_channel();
        let msg = ProtocolMessage::new(
            msg_type,
            uuid::Uuid::new_v4().to_string(),
            chrono::Utc::now().timestamp().unsigned_abs(),
            payload,
        );
        dispatch_core(self, &msg, &responses).await?;
        responses.queue.close();
        drop(responses);
        let mut out = Vec::new();
        while let Ok(frame) = rx.try_recv() {
            let (ws_frame, _charge) = frame.into_write_parts();
            if let WsMessage::Text(text) = ws_frame.into_tungstenite() {
                out.push(serde_json::from_str(&text)?);
            }
        }
        Ok(out)
    }

    pub fn with_agy_extension(
        mut self,
        agy_extension: Arc<nession_agy::agent::AgyAgentExtension>,
    ) -> Self {
        self.agy_extension = Some(agy_extension);
        self
    }

    /// Verify the Server's TLS certificate against `path` (a PEM CA bundle)
    /// instead of only the compiled-in public roots.
    ///
    /// The cooperative handoff Agent ingress presents a private-CA certificate
    /// whose SAN covers the configured `server_url` host; the deployment
    /// supplies that CA here. The bundle replaces the public roots for this
    /// connection only, and an unusable bundle fails closed.
    pub fn with_server_ca(mut self, path: &str) -> Result<Self> {
        self.tls_connector = Some(server_tls_connector(path)?);
        Ok(self)
    }

    /// Override the total connect-attempt budget (#4072). Tests use a short
    /// bound; production keeps [`DEFAULT_CONNECT_ATTEMPT_TIMEOUT`].
    #[cfg(test)]
    pub(crate) fn with_connect_attempt_timeout(mut self, timeout: Duration) -> Self {
        self.connect_attempt_timeout = timeout;
        self
    }

    /// Advertise and serve the Extension-contributed MCP Tools this Agent
    /// composed (`#3778`).
    ///
    /// The manifest is derived from the same catalog the embedded MCP endpoint
    /// serves, so the Agent cannot advertise a Tool it cannot execute. The
    /// catalog and context are also what the Server-relayed
    /// `agent.mcp.tool.call` route executes through.
    pub fn with_mcp_tools(mut self, catalog: Arc<McpCatalog>, context: Arc<ToolContext>) -> Self {
        let manifest = catalog.manifest();
        self.mcp_tool_manifest = (!manifest.tools.is_empty()).then_some(manifest);
        self.mcp_catalog = Some(catalog);
        self.mcp_tool_context = Some(context);
        self
    }

    /// Start the supervisor task and return a handle plus the heartbeat
    /// interval the server requested on first registration.
    ///
    /// The supervisor connects, registers, services the connection, and
    /// reconnects with exponential backoff whenever the link drops — it runs
    /// until [`ServerClientHandle::shutdown`] is called. This call waits for
    /// the first successful connect+register so the returned interval reflects
    /// the server's configured cadence; on the (unlikely) event the supervisor
    /// stops before the first registration it falls back to `None`.
    pub async fn connect_and_run(self) -> Result<(ServerClientHandle, Option<u64>)> {
        let (shutdown_tx, shutdown_rx) = mpsc::channel(1);
        // One-shot-ish channel to learn the heartbeat interval from the first
        // registration. Using a bounded channel of 1 keeps it simple.
        // The first attempt's outcome: the heartbeat interval on acceptance,
        // `Ok(None)` on a transient failure, or the server's reason for
        // refusing. `Err` is terminal and travels to the caller.
        let (interval_tx, mut interval_rx) = mpsc::channel::<Result<Option<u64>, String>>(1);
        let sync_intent = Arc::new(SyncIntent::new());
        let connected = Arc::new(AtomicBool::new(false));

        // The outbox is built here rather than inside the supervisor because the
        // handle is what publishes into it, and the supervisor is what drains it.
        // `sync_intent` is handed to both, and deliberately: it is the one flag
        // that says "the Server's view of this agent may be stale", and the two
        // things that make it true — a reconnection, and a session-state publish
        // refused by a full lane — are the same question about the same view. See
        // `connection::outbox` and `connection::sync_intent`.
        let (outbox, outbox_rx) = Outbox::new(Arc::clone(&sync_intent));

        let handle = ServerClientHandle {
            outbox,
            event_outbox: Arc::clone(&self.event_outbox),
            shutdown_tx,
            agent_id: self.agent_id.clone(),
            metadata: self.metadata.clone(),
            sync_intent: sync_intent.clone(),
            connected: connected.clone(),
            #[cfg(test)]
            publish_fault: Arc::new(Mutex::new(PublishFault::default())),
        };

        // Spawn the supervisor; it owns the reconnect loop and never returns
        // until shutdown.
        let publish_handle = handle.clone();
        tokio::spawn(async move {
            self.supervise(
                outbox_rx,
                shutdown_rx,
                interval_tx,
                sync_intent,
                connected,
                publish_handle,
            )
            .await;
        });

        // Wait (briefly) for the first attempt to report its outcome. A refusal
        // is returned rather than turned into `Ok`: the supervisor runs in a
        // spawned task, so anything it swallows here is invisible to the
        // caller — which is how an agent could report a healthy connection
        // while the server was refusing every message it sent.
        match interval_rx.recv().await {
            Some(Ok(interval)) => Ok((handle, interval)),
            Some(Err(message)) => Err(anyhow::Error::new(RegistrationRejected(message))),
            // The supervisor stopped before reporting, which it does not do
            // except on shutdown. `Ok` matches what this returned before.
            None => Ok((handle, None)),
        }
    }

    /// Supervisor loop: connect → register → service → reconnect, forever.
    async fn supervise(
        self,
        mut outbox_rx: OutboxFrames,
        mut shutdown_rx: mpsc::Receiver<()>,
        interval_tx: mpsc::Sender<Result<Option<u64>, String>>,
        sync_intent: Arc<SyncIntent>,
        connected: Arc<AtomicBool>,
        session_publish_handle: ServerClientHandle,
    ) {
        let mut reconnect_delay = INITIAL_RECONNECT_DELAY;
        let mut reported_interval = false;

        let this = Arc::new(self);
        this.set_session_publish_handle(Some(session_publish_handle));

        loop {
            // Bail out immediately if shutdown was requested between attempts.
            if shutdown_rx.try_recv().is_ok() {
                info!("Server client shutting down before reconnect");
                this.set_session_publish_handle(None);
                return;
            }

            // One bounded, cancellable attempt covers dial, WS upgrade,
            // registration acceptance and the post-accept report (#4072).
            //
            // - A shutdown during any pending phase drops the attempt (and its
            //   socket) immediately instead of waiting for the remote peer.
            // - A timeout is a transient failure and takes the existing backoff
            //   path below, so a silent Server never blocks the first-start
            //   outcome or the supervisor.
            // - An explicit refusal is an `Err` from `connect_once` and is still
            //   distinguished from a timeout by its own error type.
            let attempt = tokio::select! {
                biased;
                _ = shutdown_rx.recv() => {
                    info!("Server client shutting down during connect attempt");
                    this.set_session_publish_handle(None);
                    return;
                }
                result = tokio::time::timeout(
                    this.connect_attempt_timeout,
                    this.connect_once(),
                ) => result,
            };
            let attempt = match attempt {
                Ok(result) => result,
                Err(_) => Err(anyhow::anyhow!(
                    "server connection attempt timed out after {:?}",
                    this.connect_attempt_timeout
                )),
            };

            match attempt {
                Ok((sink, stream, interval)) => {
                    info!("Connected to server successfully");
                    reconnect_delay = INITIAL_RECONNECT_DELAY;
                    connected.store(true, Ordering::SeqCst);

                    // Notify the SessionWatcher that a full re-sync is needed
                    // because the server-side session registry may be stale.
                    // Every reconnect marks a distinct request (#2976).
                    sync_intent.mark();

                    // Report the heartbeat interval from the first connection so
                    // connect_and_run can unblock.
                    if !reported_interval {
                        let _ = interval_tx.try_send(Ok(interval));
                        reported_interval = true;
                    }

                    // Service the live connection until it drops or shutdown.
                    let outcome = this
                        .clone()
                        .run_connection(sink, stream, &mut outbox_rx, &mut shutdown_rx)
                        .await;
                    // Connection dropped — mark as disconnected so the
                    // SessionWatcher pauses sending updates until reconnected.
                    connected.store(false, Ordering::SeqCst);
                    match outcome {
                        ConnectionOutcome::Shutdown => {
                            info!("Server client shut down");
                            this.set_session_publish_handle(None);
                            return;
                        }
                        ConnectionOutcome::Disconnected => {
                            warn!("Disconnected from server; will reconnect");
                        }
                    }
                }
                Err(e) => {
                    // A refusal is permanent, so it must not be retried and it
                    // must not be swallowed. Stop, and hand the reason to
                    // whoever is waiting on the first attempt.
                    if let Some(rejected) = e.downcast_ref::<RegistrationRejected>() {
                        // No `reported_interval = true` here: this returns, so
                        // nothing would read it.
                        if !reported_interval {
                            let _ = interval_tx.try_send(Err(rejected.0.clone()));
                        }
                        warn!("{e}. Not reconnecting — this agent must be upgraded.");
                        this.set_session_publish_handle(None);
                        return;
                    }

                    // Make sure connect_and_run doesn't block forever if the
                    // very first connection fails. `Ok(None)` rather than an
                    // error: a connection failure is transient and the loop
                    // below keeps trying.
                    if !reported_interval {
                        let _ = interval_tx.try_send(Ok(None));
                        reported_interval = true;
                    }
                    warn!(
                        "Failed to connect to server: {:#}. Reconnecting in {:?}",
                        e, reconnect_delay
                    );
                    tokio::select! {
                        _ = tokio::time::sleep(reconnect_delay) => {}
                        _ = shutdown_rx.recv() => {
                            info!("Server client shutting down during backoff");
                            this.set_session_publish_handle(None);
                            return;
                        }
                    }
                    reconnect_delay = std::cmp::min(reconnect_delay * 2, MAX_RECONNECT_DELAY);
                }
            }
        }
    }

    /// Establish one connection and register. Returns the split sink/stream and
    /// the heartbeat interval the server advertised (if any).
    async fn connect_once(&self) -> Result<(WsSink, WsStreamHalf, Option<u64>)> {
        info!("Connecting to server at {}", self.server_url);

        let (ws_stream, _) = match self.tls_connector.clone() {
            Some(connector) => {
                connect_async_tls_with_config(&self.server_url, None, false, Some(connector))
                    .await
                    .context("failed to connect to server")?
            }
            None => connect_async(&self.server_url)
                .await
                .context("failed to connect to server")?,
        };

        let (mut sink, mut stream) = ws_stream.split();

        // Send registration.
        let payload = AgentRegisterPayload {
            agent_id: self.agent_id.clone(),
            hostname: self.hostname.clone(),
            ip_address: self.ip_address.clone(),
            port: self.port,
            auth_token: self.auth_token.clone().into(),
            agent_token: self.agent_token.as_str().into(),
            metadata: self.metadata.clone(),
            display_name: self.display_name.clone(),
            connect_url: self.connect_url.clone(),
            addresses: self.addresses.clone(),
            // Derived from the providers this agent actually composed.
            //
            // `None` when it composed none, and the server now **refuses** that
            // (`#678` is a breaking upgrade): a peer it cannot route for does
            // not connect. A real agent always composes at least one provider —
            // `main.rs` builds a non-empty list — so this maps to `Some` on
            // every path that ships. It stays an `Option` on the wire so an old
            // agent gets a clear rejection rather than a parse error.
            protocol_manifest: self
                .extension_registry
                .as_ref()
                .map(|registry| registry.manifest().clone().with_safe_p2p_preparation()),
            mcp_tool_manifest: self.mcp_tool_manifest.clone(),
        };
        let msg = new_message(msg_types::AGENT_REGISTER, payload);
        let json = serde_json::to_string(&msg)?;
        sink.send(WsMessage::Text(json))
            .await
            .context("failed to send registration message")?;
        info!("Sent registration message for agent {}", self.agent_id);

        // Wait for the registration response so we can learn the heartbeat
        // interval and confirm acceptance before reporting "connected".
        let interval;
        loop {
            match stream.next().await {
                Some(Ok(WsMessage::Text(text))) => {
                    let resp: ProtocolMessage<serde_json::Value> = serde_json::from_str(&text)
                        .context("failed to parse registration response")?;
                    // The acceptance arrives under the wire this agent sent,
                    // which is what makes the name enough here: nothing else
                    // sends `server.agent.register` to an agent.
                    if resp.msg_type == msg_types::AGENT_REGISTER {
                        let payload: RegisterResponsePayload =
                            serde_json::from_value(resp.payload)?;
                        if payload.status == "accepted" {
                            info!(
                                "Agent {} registration accepted: {}",
                                self.agent_id, payload.message
                            );
                            interval = payload.heartbeat_interval_secs;
                            break;
                        } else {
                            return Err(anyhow::Error::new(RegistrationRejected(payload.message)));
                        }
                    }
                    // Ignore any other message arriving before the response.
                }
                Some(Ok(WsMessage::Ping(data))) => {
                    sink.send(WsMessage::Pong(data)).await.ok();
                }
                Some(Ok(_)) => {}
                Some(Err(e)) => {
                    return Err(
                        anyhow::Error::from(e).context("error awaiting registration response")
                    );
                }
                None => anyhow::bail!("connection closed before registration response"),
            }
        }

        // Report the observed Environment Binding state of every live Session
        // (#170). The Server's cache is not authority; the Agent's durable
        // state is, and a reconnect is when the Server may have lost it.
        let binding_states = self.tmux.env().live_binding_states().await;
        if !binding_states.is_empty() {
            let payload = AgentSessionEnvBindingReportPayload {
                agent_id: self.agent_id.clone(),
                sessions: binding_states
                    .into_iter()
                    .map(
                        |(session_name, observed)| AgentSessionEnvBindingReportEntry {
                            session_name,
                            observed,
                        },
                    )
                    .collect(),
            };
            let msg = new_message(msg_types::AGENT_SESSION_ENV_BINDING, payload);
            sink.send(WsMessage::Text(serde_json::to_string(&msg)?))
                .await
                .context("failed to report Session Environment Binding state")?;
        }

        // Report observed Timer realizations after registration (#3807).
        let timer_entries = self.timer_store.observed_snapshot();
        if !timer_entries.is_empty() {
            let payload = nession_protocol::contracts::timer::v1::AgentTimerObservedReportPayload {
                agent_id: self.agent_id.clone(),
                entries: timer_entries,
            };
            let msg = new_message(msg_types::AGENT_TIMER_OBSERVED, payload);
            sink.send(WsMessage::Text(serde_json::to_string(&msg)?))
                .await
                .context("failed to report Timer observed state")?;
        }

        Ok((sink, stream, interval))
    }

    /// Service a live connection until it drops or shutdown.
    ///
    /// This half is the **writer**: it owns the socket, drains the outbox
    /// (heartbeats, session updates) and the response channel onto it, and
    /// watches for shutdown. The reading half — and everything a frame's
    /// dispatch can park on — is [`Self::read_loop`], on a task of its own, for
    /// the reason this module's docs give.
    ///
    /// Returns whether the loop ended due to shutdown or a dropped connection.
    async fn run_connection(
        self: Arc<Self>,
        mut sink: WsSink,
        stream: WsStreamHalf,
        outbox_rx: &mut OutboxFrames,
        shutdown_rx: &mut mpsc::Receiver<()>,
    ) -> ConnectionOutcome {
        // Handler tasks write their responses here; this half drains them onto
        // the socket.
        //
        // Bounded, with the policy of #961's backpressure section: a full queue
        // makes the *handler* wait, never lose its answer. The handler is one
        // of the read half's lane tasks — a bounded number of them, see
        // `connection::execution` — so parking it costs a lane slot rather than
        // a detached task per message, and this loop keeps writing throughout.
        //
        // The producer side is what the old comment here was protecting, and the
        // bound is chosen to keep protecting it: `AGENT_RESPONSE_QUEUE_SLOTS`
        // replies of a few hundred bytes are the ordinary case, and a burst of
        // those never parks anybody. What is *gone* is the case the unbounded
        // channel actually existed for — an agent whose Server stopped reading
        // growing its heap for as long as the Server stayed away.
        // The reply queue is the same classified, byte-accounted mechanism as
        // the sockets' (`#4434`): the old channel bounded only 32 frames, so a
        // Server could make the agent hold 32 MiB of 1 MiB reads. Control (the
        // pong lane) has its own reserved capacity.
        let (responses, mut responses_rx) = ResponseSender::channel();

        // One verdict per connection, shared with the reading half. A write
        // deadline, a socket error or a normal end settles it exactly once.
        let lifecycle = ConnectionLifecycle::new(1);
        let write_timeouts = WriteTimeouts::default();

        // The reading half, and the signal that says how it ended. A channel
        // rather than joining the handle here: the handle is only needed to
        // *stop* a reader that is parked, and a `JoinHandle` polled after it has
        // completed panics.
        let (read_done_tx, mut read_done_rx) = mpsc::channel::<ConnectionOutcome>(1);
        let reader = tokio::spawn(self.clone().read_loop(
            stream,
            responses.clone(),
            read_done_tx,
            Arc::clone(&lifecycle),
        ));

        // Reset in-flight send timestamps so any unacknowledged durable Session
        // Events are replayed immediately on this newly connected socket (#5581).
        self.event_outbox.reset_in_flight_for_reconnect();
        self.timer_run_manager.set_server_connected(true);
        let mut event_retry_ticker = tokio::time::interval(Duration::from_secs(2));
        event_retry_ticker.tick().await;

        let outcome = loop {
            let pending_runs = self.timer_run_manager.pending_reports();
            if !pending_runs.is_empty() {
                let run_ids: Vec<String> = pending_runs.iter().map(|r| r.run_id.clone()).collect();
                let payload = nession_protocol::contracts::timer::v1::AgentTimerRunsReportPayload {
                    agent_id: self.agent_id.clone(),
                    runs: pending_runs,
                };
                let envelope = new_message(msg_types::AGENT_TIMER_RUNS, payload);
                if let Ok(frame_msg) = frame(&envelope) {
                    match tokio::time::timeout(write_timeouts.write, sink.send(frame_msg)).await {
                        Ok(Ok(())) => self.timer_run_manager.ack_reported(&run_ids),
                        Ok(Err(e)) => {
                            warn!("Failed to send Timer run reports to server: {:#}", e);
                            lifecycle.settle(CloseReason::WriteError);
                            reader.abort();
                            let _ = reader.await;
                            self.timer_run_manager.set_server_connected(false);
                            return ConnectionOutcome::Disconnected;
                        }
                        Err(_) => {
                            lifecycle.settle(CloseReason::WriteTimeout);
                            reader.abort();
                            let _ = reader.await;
                            self.timer_run_manager.set_server_connected(false);
                            return ConnectionOutcome::Disconnected;
                        }
                    }
                }
            }

            for event_payload in self.event_outbox.next_ready_batch(MAX_OUTBOX_FLUSH_BATCH) {
                let envelope = new_message("server.session.event.publish", event_payload);
                let Ok(frame_msg) = frame(&envelope) else {
                    continue;
                };
                match tokio::time::timeout(write_timeouts.write, sink.send(frame_msg)).await {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => {
                        warn!("Failed to send Session Event to server: {:#}", e);
                        lifecycle.settle(CloseReason::WriteError);
                        reader.abort();
                        let _ = reader.await;
                        return ConnectionOutcome::Disconnected;
                    }
                    Err(_) => {
                        lifecycle.settle(CloseReason::WriteTimeout);
                        reader.abort();
                        let _ = reader.await;
                        return ConnectionOutcome::Disconnected;
                    }
                }
            }

            let event_notified = self.event_outbox.notified();
            tokio::pin!(event_notified);

            tokio::select! {
                () = &mut event_notified => {}
                _ = event_retry_ticker.tick() => {}
                // Outgoing: drain the outbox (heartbeats, session updates).
                //
                // Each class on it is bounded and coalescing, so this arm is
                // never handed an unbounded backlog however long a `send` above
                // took — and the publish side never waits for room, so a stalled
                // socket parks a *producer* nowhere it can be seen from here.
                // See `connection::outbox`.
                outgoing = outbox_rx.next() => {
                    match outgoing {
                        Some(msg) => {
                            match tokio::time::timeout(write_timeouts.write, sink.send(msg)).await
                            {
                                Ok(Ok(())) => {}
                                Ok(Err(e)) => {
                                    warn!("Failed to send to server: {:#}", e);
                                    lifecycle.settle(CloseReason::WriteError);
                                    break ConnectionOutcome::Disconnected;
                                }
                                Err(_) => {
                                    warn!(
                                        "A write to the server did not complete within {:?}; \
                                         the peer is unhealthy",
                                        write_timeouts.write
                                    );
                                    lifecycle.settle(CloseReason::WriteTimeout);
                                    break ConnectionOutcome::Disconnected;
                                }
                            }
                        }
                        None => {
                            // No publisher is left: the handle was dropped,
                            // treat as shutdown.
                            break ConnectionOutcome::Shutdown;
                        }
                    }
                }
                // Command responses from the reading half's lanes.
                response = responses_rx.recv() => {
                    match response {
                        Some(frame) => {
                            // Every claim is released after the write, not when
                            // the frame was handed over: an in-flight frame
                            // counts against the class and process bounds
                            // (#4434).
                            let (message, charge) = frame.into_write_parts();
                            let written = tokio::time::timeout(
                                write_timeouts.write,
                                sink.send(message.into_tungstenite()),
                            )
                            .await;
                            drop(charge);
                            match written {
                                Ok(Ok(())) => {}
                                Ok(Err(e)) => {
                                    warn!("Failed to send to server: {:#}", e);
                                    lifecycle.settle(CloseReason::WriteError);
                                    break ConnectionOutcome::Disconnected;
                                }
                                Err(_) => {
                                    lifecycle.settle(CloseReason::WriteTimeout);
                                    break ConnectionOutcome::Disconnected;
                                }
                            }
                        }
                        None => {
                            // Unreachable while this loop holds a `responses`
                            // clone; kept as a defensive disconnect.
                            break ConnectionOutcome::Disconnected;
                        }
                    }
                }
                // The reading half ended: its stream closed, or the write
                // deadline settled the connection. Either way it is over.
                done = read_done_rx.recv() => {
                    break done.unwrap_or(ConnectionOutcome::Disconnected);
                }
                // Shutdown: close the socket and stop the supervisor. The close
                // frame is best-effort and bounded; a peer that is not reading
                // must not hold the supervisor open.
                _ = shutdown_rx.recv() => {
                    info!("Shutdown signal received");
                    let _ = tokio::time::timeout(
                        write_timeouts.close,
                        sink.send(WsMessage::Close(None)),
                    )
                    .await;
                    break ConnectionOutcome::Shutdown;
                }
            }
        };

        // Record why this connection ended if no write path already did. The
        // read half can then stop even if it is parked on a frame that will
        // never arrive.
        if !lifecycle.is_settled() {
            lifecycle.settle(match outcome {
                ConnectionOutcome::Shutdown => CloseReason::Shutdown,
                ConnectionOutcome::Disconnected => CloseReason::PeerClosed,
            });
        }
        self.timer_run_manager.set_server_connected(false);

        // Stop the reader, however this ended. It owns the lanes, and a reader
        // parked on a full key's queue would otherwise outlive the connection
        // that owns it — one leaked task per reconnect. Aborting is enough:
        // dropping the lanes drops their work, and `read_loop` is where the
        // lanes get the chance to end their own tasks in an orderly way when
        // the stream ends by itself.
        reader.abort();
        let _ = reader.await;

        // What this connection's outbox ever held, in the same breath as the
        // lanes' summary above and for the same reason (`#961`: "metrics /
        // logging can observe queue saturation"). The lanes say what a Server
        // made this agent *do*; this says what the agent had to *say* and how
        // much of it a slow socket superseded or refused.
        debug!(
            "central connection ended — {}",
            outbox_rx.snapshot().summary()
        );
        outcome
    }

    /// The lane a provider declared for one extension unit (#974).
    ///
    /// Absence of a declaration is the runtime's read-only default, which is
    /// every unit that existed before mutations did. A declared keyed mutation
    /// takes its resource from the request's `session` field — the only thing
    /// the scheduler can read before the provider resolves a repository. Reject missing keys before admission.
    fn extension_policy(
        &self,
        msg: &ProtocolMessage<serde_json::Value>,
    ) -> Option<execution::ExecutionPolicy> {
        match self
            .extension_registry
            .as_ref()
            .and_then(|registry| registry.unit_policy(&msg.msg_type))
        {
            Some(ExtensionUnitPolicy::Query) | None => Some(execution::UNSERVED),
            Some(ExtensionUnitPolicy::SessionMutation) => msg
                .payload
                .get("session")
                .and_then(serde_json::Value::as_str)
                // Git resolves the routed id to the same local name as Core and P2P.
                .map(crate::server::websocket::extract_session_name)
                .filter(|session| !session.trim().is_empty())
                .map(|session| Key(ResourceKey::Session(session))),
        }
    }

    /// Read this connection's frames and dispatch them, until the stream ends.
    ///
    /// The reading half of a live connection. It never writes to the socket —
    /// answers go to `responses`, which `run_connection` drains.
    ///
    /// Admission is non-blocking (`#4433`): a lane at its bound is refused
    /// explicitly and answered `overloaded`, so the reader never parks on a
    /// business permit and heartbeat/control keep moving.
    ///
    /// The split is what keeps the two regressions this stage exists around
    /// from being traded for one another: dispatch is bounded, and the heartbeat
    /// still flows, because the task that sends heartbeats is not this one.
    async fn read_loop(
        self: Arc<Self>,
        mut stream: WsStreamHalf,
        responses: ResponseSender,
        done: mpsc::Sender<ConnectionOutcome>,
        lifecycle: Arc<ConnectionLifecycle>,
    ) {
        // The lanes this connection reads into, and the only thing that admits
        // to them. Dropped with the loop, which is what ends their tasks.
        // The **agent's** lane rather than this connection's (#1021). The
        // peer-to-peer listener's connections mutate the same tmux sessions and
        // the same file sandbox, so a lane per path orders each path and not the
        // two between them: a `kill` over one socket and an `env apply` over the
        // other had no order at all.
        //
        // What stays this connection's is its **bound** on mutations in flight —
        // that is what a bound protects, one connection's ability to make
        // progress — and the lane it queues into is now shared by more than one.
        let identity = nession_runtime::metrics::MetricsIdentity::new(
            nession_runtime::metrics::RuntimeKind::AgentCentral,
            nession_runtime::metrics::PeerKind::Agent,
            if self.server_url.starts_with("wss://") {
                nession_runtime::metrics::TransportKind::Tls
            } else {
                nession_runtime::metrics::TransportKind::Plain
            },
        );
        let mut lanes = Lanes::shared(
            execution::DEFAULT_QUERY_CONCURRENCY,
            Arc::clone(&self.mutations),
            crate::server::execution::DEFAULT_MUTATIONS_IN_FLIGHT,
            execution::LANE_LABEL,
        )
        .with_metrics_identity(identity);

        let outcome = loop {
            // The write half's settlement is a fact this half must act on even
            // while it is parked on a stream that will never produce another
            // frame (#4434). Without the race, a stalled write left the reader,
            // the lanes and the connection task alive until TCP gave up.
            let next = tokio::select! {
                _ = lifecycle.wait_cancelled() => break ConnectionOutcome::Disconnected,
                next = stream.next() => next,
            };
            match next {
                Some(Ok(WsMessage::Text(text))) => {
                    // Decoded here rather than in the task that serves it,
                    // because the unit's execution policy is read from the
                    // envelope and the dispatch decision comes first. A frame
                    // that does not decode is ignored and logged, which is what
                    // it was before: the parse used to happen inside the
                    // per-message task, and its failure was logged there.
                    let msg: ProtocolMessage<serde_json::Value> = match serde_json::from_str(&text)
                    {
                        Ok(msg) => msg,
                        Err(e) => {
                            warn!("Error handling server message: {:#}", e);
                            continue;
                        }
                    };

                    let reply_wire = msg.msg_type.clone();
                    let reply_id = msg.id.clone();
                    // A brokered command carries the Server's own request id.
                    // The refusal for it must be the wire the Server actually
                    // correlates (`server.agent.command-response`), not the
                    // command's own wire, or the Server drops it as unknown and
                    // the browser caller waits out its broker timeout (#4433).
                    let request_id = msg
                        .payload
                        .get("request_id")
                        .and_then(|value| value.as_str())
                        .map(str::to_string);
                    let policy = match core_policy(&msg) {
                        Some(policy) => policy,
                        // Not a unit this connection serves. Control (and
                        // Server receipts for Agent-published messages) are not
                        // requests anybody is waiting on, so apply inline.
                        None if is_control(&msg.msg_type)
                            || msg.msg_type == msg_types::AGENT_SESSION_EVENT_PUBLISH =>
                        {
                            Inline
                        }
                        // Everything else is an extension's own command unit.
                        // Its provider declares whether that is a read or a
                        // mutation (#974); an undeclared unit keeps the
                        // read-only default. See `extension_policy`.
                        None => match self.extension_policy(&msg) {
                            Some(policy) => policy,
                            None => {
                                let refusal = refusal_message(
                                    &reply_wire,
                                    &reply_id,
                                    request_id.as_deref(),
                                    "invalid_request",
                                    "session must be a non-blank string",
                                );
                                if responses.try_send(WsMessage::Text(refusal)).is_err() {
                                    break ConnectionOutcome::Disconnected;
                                }
                                continue;
                            }
                        },
                    };

                    let this = Arc::clone(&self);
                    let tx = responses.clone();
                    let work: Work = Box::pin(async move {
                        if let Err(e) = this.handle_server_message(msg, &tx).await {
                            warn!("Error handling server message: {:#}", e);
                        }
                    });

                    match policy {
                        Inline => work.await,
                        Query => match lanes.try_query(work) {
                            Ok(()) => {}
                            Err(AdmitError::Saturated) => {
                                if responses
                                    .try_send(WsMessage::Text(overload_message(
                                        &reply_wire,
                                        &reply_id,
                                        request_id.as_deref(),
                                    )))
                                    .is_err()
                                {
                                    break ConnectionOutcome::Disconnected;
                                }
                            }
                            Err(AdmitError::Closed) => {
                                break ConnectionOutcome::Disconnected;
                            }
                        },
                        Key(key) => match lanes.try_key(key, work).await {
                            Ok(()) => {}
                            Err(AdmitError::Saturated) => {
                                if responses
                                    .try_send(WsMessage::Text(overload_message(
                                        &reply_wire,
                                        &reply_id,
                                        request_id.as_deref(),
                                    )))
                                    .is_err()
                                {
                                    break ConnectionOutcome::Disconnected;
                                }
                            }
                            Err(AdmitError::Closed) => {
                                break ConnectionOutcome::Disconnected;
                            }
                        },
                    }
                }
                Some(Ok(WsMessage::Ping(data))) => {
                    // The pong is handed to the writing half rather than
                    // written here, because the socket has one owner and this
                    // is not it. It rides the response channel, which in
                    // ordinary operation is empty — a full one means the
                    // Server is not draining, and a pong it is not reading
                    // would not have kept the connection alive either.
                    // Control has its own reserved capacity, so a pong never
                    // waits behind a large response.
                    if responses.send_control(WsMessage::Pong(data)).is_err() {
                        break ConnectionOutcome::Disconnected;
                    }
                }
                Some(Ok(WsMessage::Close(_))) => {
                    info!("Server closed connection");
                    break ConnectionOutcome::Disconnected;
                }
                Some(Ok(_)) => {}
                Some(Err(e)) => {
                    error!("WebSocket error: {:#}", e);
                    break ConnectionOutcome::Disconnected;
                }
                None => {
                    info!("WebSocket stream ended");
                    break ConnectionOutcome::Disconnected;
                }
            }
        };

        // End the lanes' work before saying the connection is over. It belongs
        // to a Server that is gone — or to a connection this agent is closing —
        // and a mutation parked on a resource nobody is waiting for any more
        // must not write to a socket that is closing. Queued work that never
        // started is dropped with the lane.
        lanes.shutdown(SHUTDOWN_GRACE).await;

        // What this connection's bounds ever did, read by something that is not
        // a test — `#961`'s "metrics/logging can observe queue saturation,
        // in-flight count, per-key queue depth". The lane's own saturation
        // events say *when* a bound was reached and which key reached it; this
        // says how far the connection ever got.
        {
            let (queries, keys) = lanes.snapshot().await;
            debug!(
                "central connection closed — lanes: {}",
                nession_runtime::lane::summary(&queries, &keys)
            );
        }

        let _ = done.send(outcome).await;
    }

    /// Handle one message received from the server, writing any response to the
    /// `responses` queue (drained onto the socket by [`Self::run_connection`]).
    ///
    /// Takes the message **decoded**, because its execution policy — which lane
    /// it is dispatched on, and therefore which task calls this at all — is read
    /// from the envelope before the dispatch decision is made. See
    /// [`Self::read_loop`].
    ///
    /// `responses` is bounded, so a send here can wait for room — which is the
    /// intended policy rather than a hazard: this method runs on a lane task,
    /// and waiting costs a lane slot rather than a detached task per message.
    /// See the queue's construction in [`Self::run_connection`].
    async fn handle_server_message(
        &self,
        msg: ProtocolMessage<serde_json::Value>,
        responses: &ResponseSender,
    ) -> Result<()> {
        // Extension dispatch first, decided by the registry rather than by the
        // message type's spelling.
        //
        // This used to read `msg.msg_type.starts_with("extension.")`, which was
        // correct while wires carried an `extension.*` namespace. `#912` deleted
        // that namespace — the wire *is* the protocol id now — and left this
        // gate behind, so every relayed extension call (`git.status`,
        // `claude-code.read`) failed the prefix test, failed `CORE_WIRES`, and
        // was swallowed by the control match below: nothing logged, nothing
        // answered, and the server's `agent_command` timing out ten seconds
        // later.
        //
        // The registry's own `Option` is the gate. `routes` is built from the
        // extension half only (`extension.rs` collision-checks the core half
        // without inserting it), so a core or control wire returns `None` here
        // and falls through exactly as before. Re-testing the spelling as well
        // would be a second copy of a rule the routes already own, and two
        // copies are what let them disagree.
        if let Some(ref ext_registry) = self.extension_registry {
            if let Some(result) = ext_registry
                .dispatch(&msg.msg_type, msg.payload.clone())
                .await
            {
                let payload_value = match result {
                    Ok(value) => value,
                    Err(e) => {
                        warn!("Extension handler error: {:#}", e);
                        serde_json::to_value(nession_protocol::encode_extension_error_result(
                            e.to_string(),
                        ))?
                    }
                };

                let response = nession_protocol::extension_command_response_message(
                    uuid::Uuid::new_v4().to_string(),
                    chrono::Utc::now().timestamp().unsigned_abs(),
                    msg.payload
                        .get("request_id")
                        .and_then(|v| v.as_str())
                        .unwrap_or(""),
                    msg.msg_type,
                    payload_value,
                );
                responses
                    .send(WsMessage::Text(serde_json::to_string(&response)?))
                    .await?;
                return Ok(());
            }
        }
        // One list, not two: `CORE_WIRES` and `dispatch_core` are generated
        // from the same `core_routes!` invocation, so a unit cannot be
        // advertised without a handler or handled without being advertised.
        if CORE_WIRES.contains(&msg.msg_type.as_str()) {
            return dispatch_core(self, &msg, responses).await;
        }
        // Control wires, handled beside the route table rather than in it:
        // `core_routes!` emits a descriptor per arm and control wires are not
        // units — nothing offers one, because a control message is not
        // something a caller asks *this* peer for, it is something every peer
        // must handle.
        //
        // All three arms are here, including the two this runtime has no
        // sender for: control is symmetric, so each runtime handles every
        // control wire whether or not today's senders reach it, and
        // `scripts/protocol-gate.mjs` holds every runtime to that. The arm for
        // `control.pong` used to be this loop's `server.heartbeat.ack` arm —
        // the ack is gone, because control has no acknowledgement, and what
        // arrives here is now a message a peer sent on its own initiative.
        match msg.msg_type.as_str() {
            msg_types::AGENT_REGISTER => {
                // Already handled during connect; log late/duplicate responses.
                debug!("Late registration response ignored");
            }
            msg_types::AGENT_SESSION_EVENT_PUBLISH => {
                // Older Servers without `server.session.event.publish` reply with
                // `contract_not_supported` JSON rather than a publish receipt;
                // pause delivery on this connection without closing WS or blocking terminal IO.
                if msg.payload.get("error").and_then(serde_json::Value::as_str)
                    == Some("contract_not_supported")
                {
                    self.event_outbox.mark_peer_unsupported();
                } else {
                    match serde_json::from_value::<
                        nession_protocol::contracts::session::v1::SessionEventPublishReceipt,
                    >(msg.payload)
                    {
                        Ok(receipt) => {
                            self.event_outbox.acknowledge_receipt(&receipt);
                        }
                        Err(error) => {
                            warn!("Invalid SessionEventPublishReceipt from server: {error}");
                        }
                    }
                }
            }
            msg_types::CONTROL_HEARTBEAT => {
                // An agent does not receive its own heartbeat; the arm is the
                // symmetry above, not a path a sender takes today.
                debug!("control.heartbeat received");
            }
            msg_types::CONTROL_PING => {
                debug!("control.ping received");
            }
            msg_types::CONTROL_PONG => {
                debug!("control.pong received");
            }
            _ => {}
        }

        Ok(())
    }
}

/// The server refused this agent's registration (`#678`).
///
/// Its own type, not an `anyhow` message, because it is a different *kind* of
/// failure from a connection error and the supervisor has to tell them apart:
///
/// - A connection error is **transient** — the server is down, the network
///   blipped — and retrying is exactly right.
/// - A refusal is **permanent**. The server routes only by manifest, this agent
///   has none, and reconnecting will be refused identically. Retrying forever
///   would bury the one line that says why in a stream of reconnect warnings.
///
/// It also has to reach the caller. The supervisor runs in a spawned task, so
/// before this existed a refusal left `connect_and_run` returning `Ok` — an
/// agent that logged "Connected to central server" while every message it sent
/// went nowhere. That is the failure `#678` exists to make impossible, and
/// refusing without saying so would have been a new instance of it.
#[derive(Debug, thiserror::Error)]
#[error("registration rejected by server: {0}")]
pub struct RegistrationRejected(pub String);

/// Why [`ServerClient::run_connection`] returned.
enum ConnectionOutcome {
    /// Shutdown was requested (or the handle was dropped).
    Shutdown,
    /// The connection dropped; the supervisor should reconnect.
    Disconnected,
}

/// Helper function to create a new message with a unique ID and timestamp.
fn new_message<P: Serialize>(msg_type: &str, payload: P) -> ProtocolMessage<P> {
    Message {
        msg_type: msg_type.to_string(),
        id: uuid::Uuid::new_v4().to_string(),
        timestamp: chrono::Utc::now().timestamp().unsigned_abs(),
        payload,
    }
}

/// Extract a string field from a JSON payload, defaulting to empty.
fn str_field(payload: &serde_json::Value, key: &str) -> String {
    payload
        .get(key)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

impl ServerClient {
    fn session_publish_handle(&self) -> Option<ServerClientHandle> {
        self.session_publish
            .lock()
            .ok()
            .and_then(|guard| guard.clone())
    }

    fn set_session_publish_handle(&self, handle: Option<ServerClientHandle>) {
        if let Ok(mut guard) = self.session_publish.lock() {
            *guard = handle;
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use tokio::net::TcpListener;
    use tokio::sync::oneshot;
    use tokio_tungstenite::accept_async;

    /// Start a mock WebSocket server that accepts connections and echoes messages.
    /// Ask the OS for a free port, then release it.
    ///
    /// For tests that must point the client at an address where nothing is
    /// listening. Re-use of the number is a small race against the rest of the
    /// machine, but far better than a hardcoded port that races every
    /// concurrent test run.
    async fn free_port() -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("failed to reserve a port");
        let port = listener.local_addr().expect("local_addr").port();
        drop(listener);
        port
    }

    /// The deployment-supplied CA bundle is what authenticates a private
    /// Server certificate; the compiled-in public roots cannot.
    #[tokio::test]
    async fn the_server_ca_bundle_authenticates_a_private_certificate() {
        use rustls::pki_types::{CertificateDer, PrivateKeyDer};

        let ca_key = rcgen::KeyPair::generate().expect("generate the test CA key");
        let mut ca_params =
            rcgen::CertificateParams::new(Vec::<String>::new()).expect("empty CA SAN list");
        ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let ca = ca_params
            .self_signed(&ca_key)
            .expect("self-sign the test CA");

        let leaf_key = rcgen::KeyPair::generate().expect("generate the test leaf key");
        let mut leaf_params =
            rcgen::CertificateParams::new(vec!["127.0.0.1".to_string()]).expect("valid SAN");
        leaf_params
            .extended_key_usages
            .push(rcgen::ExtendedKeyUsagePurpose::ServerAuth);
        let leaf = leaf_params
            .signed_by(&leaf_key, &ca, &ca_key)
            .expect("sign the test leaf");

        let certs: Vec<CertificateDer<'static>> = vec![leaf.der().clone()];
        let key = PrivateKeyDer::Pkcs8(leaf_key.serialize_der().into());
        let server_config = tokio_rustls::rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(certs, key)
            .expect("build the test TLS server config");

        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind the TLS listener");
        let addr = listener.local_addr().expect("TLS listener addr");
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server_config));
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let acceptor = acceptor.clone();
                tokio::spawn(async move {
                    let Ok(tls) = acceptor.accept(stream).await else {
                        return;
                    };
                    let Ok(ws) = accept_async(tls).await else {
                        return;
                    };
                    // Hold the upgraded connection until the client drops it.
                    let (_sink, mut stream) = ws.split();
                    while stream.next().await.is_some() {}
                });
            }
        });

        let dir = tempfile::tempdir().expect("tempdir");
        let ca_path = dir.path().join("ca.pem");
        std::fs::write(&ca_path, ca.pem()).expect("write the test CA");
        let ca_path = ca_path.to_str().expect("UTF-8 temp path");
        let url = format!("wss://{addr}");

        let connector = server_tls_connector(ca_path).expect("build the CA connector");
        tokio_tungstenite::connect_async_tls_with_config(
            url.as_str(),
            None,
            false,
            Some(connector),
        )
        .await
        .expect("the deployment CA authenticates the private certificate");

        assert!(
            tokio_tungstenite::connect_async_tls_with_config(url.as_str(), None, false, None)
                .await
                .is_err(),
            "the compiled-in public roots must not trust the private CA"
        );
    }

    async fn start_mock_server() -> (
        std::net::SocketAddr,
        tokio::task::JoinHandle<()>,
        mpsc::Receiver<String>,
    ) {
        let (msg_tx, msg_rx) = mpsc::channel(100);
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("failed to bind mock server");
        let addr = listener.local_addr().expect("mock server local_addr");

        let handle = tokio::spawn(async move {
            if let Ok((stream, _)) = listener.accept().await {
                let ws = accept_async(stream).await.expect("failed to accept ws");
                let (mut sink, mut stream) = ws.split();

                // Send a registration response.
                let response = serde_json::json!({
                    "msg_type": "server.agent.register",
                    "id": "test-id",
                    "timestamp": 1234567890,
                    "payload": {
                        "status": "accepted",
                        "message": "Registration successful"
                    }
                });
                let _ = sink.send(WsMessage::Text(response.to_string())).await;

                // Echo messages back and forward them to the receiver.
                while let Some(Ok(msg)) = stream.next().await {
                    if let WsMessage::Text(text) = msg {
                        let _ = msg_tx.send(text.clone()).await;
                        // Echo back.
                        let _ = sink.send(WsMessage::Text(text)).await;
                    }
                }
            }
        });

        (addr, handle, msg_rx)
    }

    #[tokio::test]
    async fn test_connection_and_registration() {
        let (addr, server_handle, mut msg_rx) = start_mock_server().await;
        tokio::time::sleep(Duration::from_millis(100)).await;

        let metadata = AgentMetadata {
            tmux_version: "3.3".to_string(),
            os_version: "Linux".to_string(),
            nession_version: "0.1.0".to_string(),
            image_tag: "test".to_string(),
            architecture: String::new(),
            os: String::new(),
            variant: None,
        };

        let client = ServerClient::new(
            format!("ws://{addr}"),
            "test-token",
            "test-agent-1",
            "test-host",
            "127.0.0.1",
            8080,
            None,   // connect_url
            vec![], // addresses
            None,   // display_name
            metadata,
            Arc::new(SessionManager::new()),
            "/tmp".to_string(),
            None,
            SecretString::new("test-agent-token-000000"),
            crate::execution::mutation_scheduler(),
        );

        let (handle, _interval) = client.connect_and_run().await.expect("connect failed");

        // Wait for registration message.
        let msg = tokio::time::timeout(Duration::from_secs(5), msg_rx.recv())
            .await
            .expect("timeout waiting for registration")
            .expect("no message received");

        let parsed: serde_json::Value = serde_json::from_str(&msg).unwrap();
        assert_eq!(parsed["msg_type"], "server.agent.register");
        assert_eq!(parsed["payload"]["agent_id"], "test-agent-1");
        assert_eq!(parsed["payload"]["hostname"], "test-host");
        assert_eq!(parsed["payload"]["port"], 8080);
        // The durable Agent Token (#3440) is carried on registration, separate
        // from the Server Token that authenticates the central connection.
        assert_eq!(parsed["payload"]["agent_token"], "test-agent-token-000000");
        assert_eq!(parsed["payload"]["auth_token"], "test-token");

        handle.shutdown().await.ok();
        server_handle.abort();
    }

    #[tokio::test]
    async fn test_heartbeat_message_format() {
        let (addr, server_handle, mut msg_rx) = start_mock_server().await;
        tokio::time::sleep(Duration::from_millis(100)).await;

        let metadata = AgentMetadata {
            tmux_version: "3.3".to_string(),
            os_version: "Linux".to_string(),
            nession_version: "0.1.0".to_string(),
            image_tag: "test".to_string(),
            architecture: String::new(),
            os: String::new(),
            variant: None,
        };

        let client = ServerClient::new(
            format!("ws://{addr}"),
            "test-token",
            "test-agent-2",
            "test-host",
            "127.0.0.1",
            8080,
            None,   // connect_url
            vec![], // addresses
            None,   // display_name
            metadata,
            Arc::new(SessionManager::new()),
            "/tmp".to_string(),
            None,
            SecretString::new("test-agent-token-000000"),
            crate::execution::mutation_scheduler(),
        );

        let (handle, _interval) = client.connect_and_run().await.expect("connect failed");

        // Skip registration message.
        let _ = msg_rx.recv().await;

        // Send heartbeat.
        handle
            .send_heartbeat(AgentStatus::Online, 5, 2, 3600, [1.0, 2.0, 3.0])
            .expect("heartbeat failed");

        let msg = tokio::time::timeout(Duration::from_secs(5), msg_rx.recv())
            .await
            .expect("timeout waiting for heartbeat")
            .expect("no message received");

        let parsed: serde_json::Value = serde_json::from_str(&msg).unwrap();
        assert_eq!(parsed["msg_type"], "control.heartbeat");
        assert_eq!(parsed["payload"]["agent_id"], "test-agent-2");
        assert_eq!(parsed["payload"]["status"], "online");
        assert_eq!(parsed["payload"]["session_count"], 5);
        assert_eq!(parsed["payload"]["active_sessions"], 2);
        assert_eq!(parsed["payload"]["metadata"]["uptime_seconds"], 3600);

        handle.shutdown().await.ok();
        server_handle.abort();
    }

    #[tokio::test]
    async fn test_session_update_message_format() {
        let (addr, server_handle, mut msg_rx) = start_mock_server().await;
        tokio::time::sleep(Duration::from_millis(100)).await;

        let metadata = AgentMetadata {
            tmux_version: "3.3".to_string(),
            os_version: "Linux".to_string(),
            nession_version: "0.1.0".to_string(),
            image_tag: "test".to_string(),
            architecture: String::new(),
            os: String::new(),
            variant: None,
        };

        let client = ServerClient::new(
            format!("ws://{addr}"),
            "test-token",
            "test-agent-3",
            "test-host",
            "127.0.0.1",
            8080,
            None,   // connect_url
            vec![], // addresses
            None,   // display_name
            metadata,
            Arc::new(SessionManager::new()),
            "/tmp".to_string(),
            None,
            SecretString::new("test-agent-token-000000"),
            crate::execution::mutation_scheduler(),
        );

        let (handle, _interval) = client.connect_and_run().await.expect("connect failed");

        // Skip registration message.
        let _ = msg_rx.recv().await;

        // Send session update.
        handle
            .send_session_update(
                "test-session",
                "active",
                3,
                1,
                Some("claude"),
                SessionUpdateIdentity {
                    instance_id: Some("instance-1"),
                    ..SessionUpdateIdentity::default()
                },
            )
            .expect("session update failed");

        let msg = tokio::time::timeout(Duration::from_secs(5), msg_rx.recv())
            .await
            .expect("timeout waiting for session update")
            .expect("no message received");

        let parsed: serde_json::Value = serde_json::from_str(&msg).unwrap();
        assert_eq!(parsed["msg_type"], "server.agent.session-update");
        assert_eq!(parsed["payload"]["agent_id"], "test-agent-3");
        assert_eq!(parsed["payload"]["session_name"], "test-session");
        assert_eq!(parsed["payload"]["status"], "active");
        assert_eq!(parsed["payload"]["window_count"], 3);
        assert_eq!(parsed["payload"]["attached_clients"], 1);

        handle.shutdown().await.ok();
        server_handle.abort();
    }

    /// Mock server that advertises a heartbeat interval in its register
    /// response, then (after `accepts` connections) stays idle.
    async fn start_mock_server_with_interval(
        interval_secs: u64,
    ) -> (std::net::SocketAddr, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("failed to bind mock server");
        let addr = listener.local_addr().expect("mock server local_addr");
        let handle = tokio::spawn(async move {
            if let Ok((stream, _)) = listener.accept().await {
                let ws = accept_async(stream).await.expect("failed to accept ws");
                let (mut sink, mut stream) = ws.split();
                let response = serde_json::json!({
                    "msg_type": "server.agent.register",
                    "id": "test-id",
                    "timestamp": 1234567890,
                    "payload": {
                        "status": "accepted",
                        "message": "ok",
                        "heartbeat_interval_secs": interval_secs
                    }
                });
                let _ = sink.send(WsMessage::Text(response.to_string())).await;
                while let Some(Ok(_)) = stream.next().await {}
            }
        });
        (addr, handle)
    }

    #[tokio::test]
    async fn test_register_response_conveys_heartbeat_interval() {
        let (addr, server_handle) = start_mock_server_with_interval(42).await;
        tokio::time::sleep(Duration::from_millis(100)).await;

        let metadata = AgentMetadata {
            tmux_version: "3.3".to_string(),
            os_version: "Linux".to_string(),
            nession_version: "0.1.0".to_string(),
            image_tag: "test".to_string(),
            architecture: String::new(),
            os: String::new(),
            variant: None,
        };
        let client = ServerClient::new(
            format!("ws://{addr}"),
            "test-token",
            "test-agent-iv",
            "test-host",
            "127.0.0.1",
            8080,
            None,   // connect_url
            vec![], // addresses
            None,   // display_name
            metadata,
            Arc::new(SessionManager::new()),
            "/tmp".to_string(),
            None,
            SecretString::new("test-agent-token-000000"),
            crate::execution::mutation_scheduler(),
        );

        let (handle, interval) = client.connect_and_run().await.expect("connect failed");
        assert_eq!(interval, Some(42));

        handle.shutdown().await.ok();
        server_handle.abort();
    }

    /// A `ServerClient` pointed at `server_url`, with no connection started.
    fn test_client(server_url: String, agent_id: &str) -> ServerClient {
        ServerClient::new(
            server_url,
            "test-token",
            agent_id,
            "test-host",
            "127.0.0.1",
            8080,
            None,
            vec![],
            None,
            metadata_for_tests(),
            Arc::new(SessionManager::new()),
            "/tmp".to_string(),
            None,
            SecretString::new("test-agent-token-000000"),
            crate::execution::mutation_scheduler(),
        )
    }

    /// A Server that completes the WS upgrade but never acknowledges
    /// registration must not hold the attempt or the first-start outcome
    /// (#4072 SC-01).
    #[tokio::test]
    async fn connect_attempt_registration_stall_settles_within_deadline() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("local_addr");
        let (accepted_tx, accepted_rx) = oneshot::channel();
        let (release_tx, release_rx) = oneshot::channel();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            let _ws = accept_async(stream).await.expect("ws upgrade");
            let _ = accepted_tx.send(());
            // Hold the upgraded socket open without ever answering.
            let _ = release_rx.await;
        });

        let client = test_client(format!("ws://{addr}"), "stalled-agent")
            .with_connect_attempt_timeout(Duration::from_millis(200));

        let started = std::time::Instant::now();
        let outcome = tokio::time::timeout(Duration::from_secs(3), client.connect_and_run())
            .await
            .expect("connect_and_run must settle instead of hanging");
        let (handle, interval) = outcome.expect("a silent Server is transient, not a refusal");
        let elapsed = started.elapsed();
        assert!(
            elapsed >= Duration::from_millis(200),
            "settled before the documented deadline: {elapsed:?}"
        );
        assert!(
            elapsed < Duration::from_secs(3),
            "settled far past the deadline: {elapsed:?}"
        );
        assert_eq!(interval, None);
        assert!(!handle.is_connected());

        accepted_rx.await.expect("the upgrade must have completed");
        handle.shutdown().await.ok();
        release_tx.send(()).ok();
        let _ = server.await;
    }

    /// A TCP peer that accepts but never answers the HTTP Upgrade exercises
    /// the same total deadline before registration even starts (#4072 SC-01).
    #[tokio::test]
    async fn connect_attempt_upgrade_stall_settles_within_deadline() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("local_addr");
        let (accepted_tx, accepted_rx) = oneshot::channel();
        let (release_tx, release_rx) = oneshot::channel();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            let _ = accepted_tx.send(());
            // Never read or answer the Upgrade request.
            let _ = release_rx.await;
            drop(stream);
        });

        let client = test_client(format!("ws://{addr}"), "no-upgrade-agent")
            .with_connect_attempt_timeout(Duration::from_millis(200));

        let started = std::time::Instant::now();
        let outcome = tokio::time::timeout(Duration::from_secs(3), client.connect_and_run())
            .await
            .expect("connect_and_run must settle instead of hanging");
        let (handle, interval) = outcome.expect("a stalled upgrade is transient");
        let elapsed = started.elapsed();
        assert!(
            elapsed >= Duration::from_millis(200),
            "settled before the documented deadline: {elapsed:?}"
        );
        assert!(
            elapsed < Duration::from_secs(3),
            "settled far past the deadline: {elapsed:?}"
        );
        assert_eq!(interval, None);

        accepted_rx
            .await
            .expect("the TCP connection must have opened");
        handle.shutdown().await.ok();
        release_tx.send(()).ok();
        let _ = server.await;
    }

    /// Shutdown during a pending reconnect registration must cancel that
    /// attempt immediately, not wait for the remote peer or the deadline
    /// (#4072 SC-02).
    #[tokio::test]
    async fn connect_attempt_shutdown_cancels_pending_registration() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("local_addr");
        let accepted = Arc::new(AtomicUsize::new(0));
        let (second_open_tx, second_open_rx) = oneshot::channel();
        let (second_closed_tx, second_closed_rx) = oneshot::channel();

        let count = Arc::clone(&accepted);
        let server = tokio::spawn(async move {
            // First connection: register, then drop it to force a reconnect.
            let (stream, _) = listener.accept().await.expect("accept first");
            count.fetch_add(1, Ordering::SeqCst);
            let ws = accept_async(stream).await.expect("first ws");
            let (mut sink, mut stream) = ws.split();
            let response = serde_json::json!({
                "msg_type": "server.agent.register",
                "id": "test-id",
                "timestamp": 1,
                "payload": { "status": "accepted", "message": "ok" }
            });
            let _ = sink.send(WsMessage::Text(response.to_string())).await;
            let _ = stream.next().await; // the agent's register frame
            drop(sink);
            drop(stream);

            // Second connection: complete the upgrade, then stay silent.
            let (stream, _) = listener.accept().await.expect("accept second");
            count.fetch_add(1, Ordering::SeqCst);
            let mut ws = accept_async(stream).await.expect("second ws");
            let _ = second_open_tx.send(());
            while let Some(Ok(_)) = ws.next().await {}
            let _ = second_closed_tx.send(());
        });

        // A long deadline: only the shutdown can explain a prompt end.
        let client = test_client(format!("ws://{addr}"), "shutdown-agent")
            .with_connect_attempt_timeout(Duration::from_secs(30));
        let (handle, _) = client
            .connect_and_run()
            .await
            .expect("first connect must succeed");

        tokio::time::timeout(Duration::from_secs(5), second_open_rx)
            .await
            .expect("the supervisor should start its reconnect attempt")
            .expect("server task dropped without opening the second socket");

        let started = std::time::Instant::now();
        handle.shutdown().await.expect("shutdown signal");
        tokio::time::timeout(Duration::from_secs(2), second_closed_rx)
            .await
            .expect("shutdown must cancel the pending attempt, not wait for the deadline")
            .expect("the mock server did not observe the cancelled socket closing");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "shutdown took {:?}",
            started.elapsed()
        );

        // A cancelled attempt is not immediately retried.
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(
            accepted.load(Ordering::SeqCst),
            2,
            "a cancelled attempt must not be retried"
        );
        server.abort();
    }

    /// A silent Server is retried; the replacement Server then registers and
    /// normal heartbeat delivery resumes (#4072 SC-03).
    #[tokio::test]
    async fn connect_attempt_silent_server_is_retried_then_registers() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("local_addr");
        let (frame_tx, mut frame_rx) = mpsc::channel::<serde_json::Value>(16);
        let server = tokio::spawn(async move {
            // First connection: complete the upgrade, never answer.
            let (stream, _) = listener.accept().await.expect("accept silent");
            let mut silent = accept_async(stream).await.expect("silent ws");
            while let Some(Ok(_)) = silent.next().await {}

            // Second connection: the replacement Server registers normally.
            let (stream, _) = listener.accept().await.expect("accept responsive");
            let ws = accept_async(stream).await.expect("responsive ws");
            let (mut sink, mut stream) = ws.split();
            while let Some(Ok(message)) = stream.next().await {
                let WsMessage::Text(text) = message else {
                    continue;
                };
                let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&text) else {
                    continue;
                };
                if parsed["msg_type"] == "server.agent.register" {
                    let response = serde_json::json!({
                        "msg_type": "server.agent.register",
                        "id": "test-id",
                        "timestamp": 1,
                        "payload": { "status": "accepted", "message": "ok" }
                    });
                    let _ = sink.send(WsMessage::Text(response.to_string())).await;
                }
                let _ = frame_tx.send(parsed).await;
            }
        });

        let client = test_client(format!("ws://{addr}"), "recovering-agent")
            .with_connect_attempt_timeout(Duration::from_millis(200));
        let started = std::time::Instant::now();
        let (handle, interval) =
            tokio::time::timeout(Duration::from_secs(5), client.connect_and_run())
                .await
                .expect("first-start outcome must settle")
                .expect("a silent Server is transient");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "the first outcome took {:?}",
            started.elapsed()
        );
        assert_eq!(interval, None);

        // The replacement Server receives a fresh registration.
        let registration = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let frame = frame_rx.recv().await.expect("server frame channel closed");
                if frame["msg_type"] == "server.agent.register" {
                    break frame;
                }
            }
        })
        .await
        .expect("the agent must re-register with the responsive Server");
        assert_eq!(registration["payload"]["agent_id"], "recovering-agent");

        // Normal heartbeat delivery resumes on the recovered connection. Its
        // arrival also proves the connection is live: the outbox is drained
        // only by `run_connection`.
        handle
            .send_heartbeat(AgentStatus::Online, 0, 0, 1, [0.0; 3])
            .expect("heartbeat publish");
        let heartbeat = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let frame = frame_rx.recv().await.expect("server frame channel closed");
                if frame["msg_type"] == "control.heartbeat" {
                    break frame;
                }
            }
        })
        .await
        .expect("a heartbeat must reach the recovered Server");
        assert_eq!(heartbeat["payload"]["agent_id"], "recovering-agent");
        assert!(handle.is_connected());

        handle.shutdown().await.ok();
        server.abort();
    }

    /// An explicit registration refusal is the peer's permanent answer: it
    /// reaches the caller and is never retried (#4072 SC-03).
    #[tokio::test]
    async fn connect_attempt_explicit_refusal_stays_permanent() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("local_addr");
        let accepted = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&accepted);
        let server = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                count.fetch_add(1, Ordering::SeqCst);
                let ws = accept_async(stream).await.expect("ws");
                let (mut sink, mut stream) = ws.split();
                let response = serde_json::json!({
                    "msg_type": "server.agent.register",
                    "id": "test-id",
                    "timestamp": 1,
                    "payload": {
                        "status": "rejected",
                        "message": "agent must be upgraded"
                    }
                });
                let _ = sink.send(WsMessage::Text(response.to_string())).await;
                // Keep both halves alive long enough for the agent to read the
                // refusal; continue accepting so a wrongful retry is visible.
                tokio::spawn(async move {
                    let _ = tokio::time::timeout(Duration::from_secs(5), async {
                        while let Some(Ok(_)) = stream.next().await {}
                    })
                    .await;
                    drop(sink);
                });
            }
        });

        let client = test_client(format!("ws://{addr}"), "refused-agent")
            .with_connect_attempt_timeout(Duration::from_secs(5));
        let result = tokio::time::timeout(Duration::from_secs(3), client.connect_and_run())
            .await
            .expect("a refusal must settle promptly");
        let error = match result {
            Ok(_) => panic!("a refusal must reach the caller, not be swallowed"),
            Err(error) => error,
        };
        assert!(
            error.to_string().contains("agent must be upgraded"),
            "unexpected error: {error}"
        );

        // No retry: the refusal is permanent, so the supervisor must have stopped.
        tokio::time::sleep(Duration::from_millis(1_500)).await;
        assert_eq!(
            accepted.load(Ordering::SeqCst),
            1,
            "an explicit refusal must never be retried"
        );
        server.abort();
    }

    #[tokio::test]
    async fn test_supervisor_reconnects_after_drop() {
        // Server that accepts a first connection, registers, then drops it;
        // accepts a second connection and forwards the agent_id of whatever it
        // receives so the test can confirm a re-registration happened.
        let (re_tx, mut re_rx) = mpsc::channel::<String>(4);
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("mock server local_addr");
        let server_handle = tokio::spawn(async move {
            for round in 0..2u32 {
                if let Ok((stream, _)) = listener.accept().await {
                    let ws = accept_async(stream).await.expect("accept ws");
                    let (mut sink, mut stream) = ws.split();
                    let response = serde_json::json!({
                        "msg_type": "server.agent.register",
                        "id": "test-id",
                        "timestamp": 1,
                        "payload": { "status": "accepted", "message": "ok" }
                    });
                    let _ = sink.send(WsMessage::Text(response.to_string())).await;

                    // Read the register message and report it.
                    if let Some(Ok(WsMessage::Text(text))) = stream.next().await {
                        let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
                        if parsed["msg_type"] == "server.agent.register" {
                            let _ = re_tx
                                .send(
                                    parsed["payload"]["agent_id"]
                                        .as_str()
                                        .unwrap_or("")
                                        .to_string(),
                                )
                                .await;
                        }
                    }

                    // On the first round, drop the connection to force a reconnect.
                    if round == 0 {
                        drop(sink);
                        drop(stream);
                    } else {
                        while let Some(Ok(_)) = stream.next().await {}
                    }
                }
            }
        });
        tokio::time::sleep(Duration::from_millis(100)).await;

        let metadata = AgentMetadata {
            tmux_version: "3.3".to_string(),
            os_version: "Linux".to_string(),
            nession_version: "0.1.0".to_string(),
            image_tag: "test".to_string(),
            architecture: String::new(),
            os: String::new(),
            variant: None,
        };
        let client = ServerClient::new(
            format!("ws://{addr}"),
            "test-token",
            "reconnect-agent",
            "test-host",
            "127.0.0.1",
            8080,
            None,   // connect_url
            vec![], // addresses
            None,   // display_name
            metadata,
            Arc::new(SessionManager::new()),
            "/tmp".to_string(),
            None,
            SecretString::new("test-agent-token-000000"),
            crate::execution::mutation_scheduler(),
        );
        let (handle, _interval) = client.connect_and_run().await.expect("connect failed");

        // First registration.
        let first = tokio::time::timeout(Duration::from_secs(5), re_rx.recv())
            .await
            .expect("timeout on first register")
            .expect("no first register");
        assert_eq!(first, "reconnect-agent");

        // After the server drops the connection, the supervisor should
        // reconnect and re-register within the backoff window.
        let second = tokio::time::timeout(Duration::from_secs(5), re_rx.recv())
            .await
            .expect("timeout on re-register (supervisor did not reconnect)")
            .expect("no second register");
        assert_eq!(second, "reconnect-agent");

        handle.shutdown().await.ok();
        server_handle.abort();
    }

    /// Mock server that sends an unsolicited control wire after registration.
    async fn start_mock_server_with_a_control_wire() -> (
        std::net::SocketAddr,
        tokio::task::JoinHandle<()>,
        mpsc::Receiver<String>,
    ) {
        let (_msg_tx, msg_rx) = mpsc::channel(100);
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("failed to bind mock server");
        let addr = listener.local_addr().expect("mock server local_addr");

        let handle = tokio::spawn(async move {
            if let Ok((stream, _)) = listener.accept().await {
                let ws = accept_async(stream).await.expect("failed to accept ws");
                let (mut sink, mut stream) = ws.split();

                // Send registration response.
                let response = serde_json::json!({
                    "msg_type": "server.agent.register",
                    "id": "test-id",
                    "timestamp": 1234567890,
                    "payload": {
                        "status": "accepted",
                        "message": "ok"
                    }
                });
                let _ = sink.send(WsMessage::Text(response.to_string())).await;

                // Skip registration message from client.
                let _ = stream.next().await;

                // Send a control wire, unprompted. This used to be the
                // heartbeat acknowledgement (`server.heartbeat.ack`), which the
                // server sent on every heartbeat; control has no
                // acknowledgement, so what the mock exercises now is the
                // category's other half — a control message arriving at a
                // runtime that has no sender for it, which every runtime has to
                // handle anyway.
                let pong = serde_json::json!({
                    "msg_type": "control.pong",
                    "id": "ctl-1",
                    "timestamp": 1234567893,
                    "payload": {}
                });
                let _ = sink.send(WsMessage::Text(pong.to_string())).await;

                // Keep connection alive.
                while let Some(Ok(_)) = stream.next().await {}
            }
        });

        (addr, handle, msg_rx)
    }

    #[tokio::test]
    async fn a_control_wire_the_agent_sent_nothing_for_is_handled_rather_than_refused() {
        let (addr, server_handle, _msg_rx) = start_mock_server_with_a_control_wire().await;
        tokio::time::sleep(Duration::from_millis(100)).await;

        let metadata = AgentMetadata {
            tmux_version: "3.3".to_string(),
            os_version: "Linux".to_string(),
            nession_version: "0.1.0".to_string(),
            image_tag: "test".to_string(),
            architecture: String::new(),
            os: String::new(),
            variant: None,
        };

        let client = ServerClient::new(
            format!("ws://{addr}"),
            "test-token",
            "test-agent-control",
            "test-host",
            "127.0.0.1",
            8080,
            None,
            vec![], // addresses
            None,   // display_name
            metadata,
            Arc::new(SessionManager::new()),
            "/tmp".to_string(),
            None,
            SecretString::new("test-agent-token-000000"),
            crate::execution::mutation_scheduler(),
        );

        let (handle, _interval) = client.connect_and_run().await.expect("connect failed");

        // Just verify the connection stays alive — the control arm handled the
        // frame, and an unhandled wire would be ignored by the same loop, so
        // what this pins is that the arm exists and does not break the loop.
        tokio::time::sleep(Duration::from_millis(200)).await;

        handle.shutdown().await.ok();
        server_handle.abort();
    }

    /// An extension that declares exactly one wire and answers recognisably.
    struct DeclaredExtension {
        name: &'static str,
        id: &'static str,
        wire: &'static str,
    }

    #[async_trait::async_trait]
    impl nession_common::extension::AgentExtension for DeclaredExtension {
        fn name(&self) -> &'static str {
            self.name
        }

        fn descriptors(
            &self,
        ) -> Result<Vec<nession_protocol::ProtocolDescriptor>, nession_protocol::IdentityError>
        {
            Ok(vec![nession_protocol::ProtocolDescriptor::new(
                self.id,
                "test",
                vec![nession_protocol::ContractDescriptor::new(
                    nession_protocol::ContractVersion::V1,
                    &[self.wire],
                )],
            )?])
        }

        async fn handle_command(
            &self,
            command: &str,
            _payload: serde_json::Value,
        ) -> anyhow::Result<serde_json::Value> {
            Ok(serde_json::json!({ "answered": command }))
        }
    }

    /// Accept one connection, register it, then push `wire` as a command.
    async fn start_mock_server_pushing_a_wire(
        wire: &'static str,
    ) -> (
        std::net::SocketAddr,
        tokio::task::JoinHandle<()>,
        mpsc::Receiver<String>,
    ) {
        let (msg_tx, msg_rx) = mpsc::channel(100);
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("failed to bind mock server");
        let addr = listener.local_addr().expect("mock server local_addr");

        let handle = tokio::spawn(async move {
            if let Ok((stream, _)) = listener.accept().await {
                let ws = accept_async(stream).await.expect("failed to accept ws");
                let (mut sink, mut stream) = ws.split();

                let response = serde_json::json!({
                    "msg_type": "server.agent.register",
                    "id": "test-id",
                    "timestamp": 1234567890,
                    "payload": { "status": "accepted", "message": "ok" }
                });
                let _ = sink.send(WsMessage::Text(response.to_string())).await;

                // Skip the registration message from the client.
                let _ = stream.next().await;

                // The relay's shape, verbatim: `command_broker` puts the
                // caller's `msg_type` on the frame with no wrapper wire.
                let command = serde_json::json!({
                    "msg_type": wire,
                    "id": "cmd-1",
                    "timestamp": 1234567891,
                    "payload": { "request_id": "req-1", "session": "a:work" }
                });
                let _ = sink.send(WsMessage::Text(command.to_string())).await;

                // Forward what the agent sends back, which is how the test
                // observes the answer. Without this the response channel has no
                // writer and every assertion sees an empty list — a test that
                // fails for its own reasons and cannot tell a drop from a bug.
                while let Some(Ok(msg)) = stream.next().await {
                    if let WsMessage::Text(text) = msg {
                        let _ = msg_tx.send(text.clone()).await;
                    }
                }
            }
        });

        (addr, handle, msg_rx)
    }

    /// A `ServerClient` whose registry composes `extensions`, connected to `addr`.
    async fn client_with_extensions(
        addr: std::net::SocketAddr,
        agent_id: &str,
        extensions: Vec<Box<dyn nession_common::extension::AgentExtension>>,
    ) -> crate::connection::server_client::ServerClientHandle {
        let registry = Arc::new(
            ExtensionRegistry::new(agent_id.to_string(), extensions, Vec::new())
                .expect("the test's extensions compose"),
        );
        let client = ServerClient::new(
            format!("ws://{addr}"),
            "test-token",
            agent_id,
            "test-host",
            "127.0.0.1",
            8080,
            None,
            vec![],
            None,
            metadata_for_tests(),
            Arc::new(SessionManager::new()),
            "/tmp".to_string(),
            Some(registry),
            SecretString::new("test-agent-token-000000"),
            crate::execution::mutation_scheduler(),
        );
        client.connect_and_run().await.expect("connect failed").0
    }

    /// The regression this pins (`#912`).
    ///
    /// `d5e75793` deleted the `extension.` namespace from every wire — the wire
    /// *is* the protocol id now — and `handle_server_message` kept gating
    /// extension dispatch on `starts_with("extension.")`. So a relayed
    /// `git.status` failed the prefix test, failed `CORE_WIRES`, and was
    /// swallowed by the control match's `_ => {}`: no log, no reply, and the
    /// server's `agent_command` timing out ten seconds later.
    ///
    /// Nothing caught it because `ExtensionRegistry::dispatch` has exactly one
    /// production caller — inside that gate — while `extension.rs`'s own tests
    /// call `dispatch` *directly* and so never pass through the gate at all.
    #[tokio::test]
    async fn a_relayed_extension_wire_reaches_its_handler() {
        let (addr, server_handle, mut msg_rx) =
            start_mock_server_pushing_a_wire("git.status").await;
        tokio::time::sleep(Duration::from_millis(100)).await;

        let handle = client_with_extensions(
            addr,
            "test-agent-extension-wire",
            vec![Box::new(DeclaredExtension {
                name: "git",
                id: "git.status",
                wire: "git.status",
            })],
        )
        .await;

        let responses = responses_within(&mut msg_rx, Duration::from_secs(2)).await;
        assert_eq!(
            responses.len(),
            1,
            "a relayed `git.status` must be answered by the extension that \
             declared it; got {responses:#?}"
        );
        assert_eq!(responses[0]["payload"]["command"], "git.status");
        assert_eq!(responses[0]["payload"]["result"]["answered"], "git.status");
        assert_eq!(responses[0]["payload"]["request_id"], "req-1");

        handle.shutdown().await.ok();
        server_handle.abort();
    }

    /// The other half, and the reason the fix is a registry lookup rather than
    /// a wider string test: a wire no extension declared must still fall
    /// through. A gate that answered everything would be the same defect
    /// pointing the other way.
    #[tokio::test]
    async fn a_wire_no_extension_declared_is_not_dispatched() {
        let (addr, server_handle, mut msg_rx) =
            start_mock_server_pushing_a_wire("not.a.unit").await;
        tokio::time::sleep(Duration::from_millis(100)).await;

        let handle = client_with_extensions(
            addr,
            "test-agent-unknown-wire",
            vec![Box::new(DeclaredExtension {
                name: "git",
                id: "git.status",
                wire: "git.status",
            })],
        )
        .await;

        let responses = responses_within(&mut msg_rx, Duration::from_secs(1)).await;
        assert!(
            responses.is_empty(),
            "an undeclared wire must not be answered by an extension; got {responses:#?}"
        );

        handle.shutdown().await.ok();
        server_handle.abort();
    }

    /// A provider that declares one read unit and one keyed mutation (#974).
    struct PolicyExtension;

    #[async_trait::async_trait]
    impl nession_common::extension::AgentExtension for PolicyExtension {
        fn name(&self) -> &'static str {
            "demo"
        }

        fn descriptors(
            &self,
        ) -> Result<Vec<nession_protocol::ProtocolDescriptor>, nession_protocol::IdentityError>
        {
            Ok(vec![
                nession_protocol::ProtocolDescriptor::new(
                    "demo.read",
                    "test",
                    vec![nession_protocol::ContractDescriptor::new(
                        nession_protocol::ContractVersion::V1,
                        &["demo.read"],
                    )],
                )?,
                nession_protocol::ProtocolDescriptor::new(
                    "demo.run",
                    "test",
                    vec![nession_protocol::ContractDescriptor::new(
                        nession_protocol::ContractVersion::V1,
                        &["demo.run"],
                    )],
                )?,
            ])
        }

        fn execution_policies(
            &self,
        ) -> Vec<(&'static str, nession_common::extension::ExtensionUnitPolicy)> {
            vec![(
                "demo.run",
                nession_common::extension::ExtensionUnitPolicy::SessionMutation,
            )]
        }

        async fn handle_command(
            &self,
            _command: &str,
            _payload: serde_json::Value,
        ) -> anyhow::Result<serde_json::Value> {
            Ok(serde_json::Value::Null)
        }
    }

    fn client_with_registry(registry: Arc<ExtensionRegistry>) -> ServerClient {
        ServerClient::new(
            "ws://127.0.0.1:1".to_string(),
            "test-token",
            "test-agent-policy",
            "test-host",
            "127.0.0.1",
            8080,
            None,
            vec![],
            None,
            metadata_for_tests(),
            Arc::new(SessionManager::new()),
            "/tmp".to_string(),
            Some(registry),
            SecretString::new("test-agent-token-000000"),
            crate::execution::mutation_scheduler(),
        )
    }

    /// #974: the scheduler reads the provider's declaration instead of
    /// guessing from the wire's spelling.
    #[test]
    fn invalid_mutation_refusal_correlates_without_reporting_overload() {
        let frame = refusal_message(
            "demo.run",
            "frame",
            Some("broker"),
            "invalid_request",
            "missing session",
        );
        let reply: serde_json::Value = serde_json::from_str(&frame).unwrap();
        assert_eq!(reply["msg_type"], "server.agent.command-response");
        let payload = &reply["payload"];
        assert_eq!(payload["request_id"], "broker");
        assert_eq!(payload["success"], false);
        assert_eq!(payload["result"]["error"], "invalid_request");
    }

    #[test]
    fn a_provider_declared_mutation_is_keyed_by_its_session() {
        use crate::connection::execution::ExecutionPolicy;

        let registry = Arc::new(
            ExtensionRegistry::new(
                "test-agent-policy".to_string(),
                vec![Box::new(PolicyExtension)],
                Vec::new(),
            )
            .expect("the policy extension composes"),
        );
        let client = client_with_registry(registry);

        let mutation =
            ProtocolMessage::new("demo.run", "1", 0, serde_json::json!({"session": "a:work"}));
        assert_eq!(
            client.extension_policy(&mutation),
            core_policy(&ProtocolMessage::new(
                "agent.session.kill",
                "4",
                0,
                serde_json::json!({"name":"work"})
            )),
            "a declared mutation must leave the query lane"
        );

        assert_eq!(
            client.extension_policy(&mutation),
            Some(ExecutionPolicy::Key(ResourceKey::Session("work".into())))
        );
        let read = ProtocolMessage::new(
            "demo.read",
            "2",
            0,
            serde_json::json!({"session": "a:work"}),
        );
        assert_eq!(
            client.extension_policy(&read),
            Some(ExecutionPolicy::Query),
            "an undeclared unit keeps the read-only default"
        );

        for payload in [
            serde_json::json!({}),
            serde_json::json!({"session":null}),
            serde_json::json!({"session":42}),
            serde_json::json!({"session":""}),
            serde_json::json!({"session":"  "}),
        ] {
            let malformed = ProtocolMessage::new("demo.run", "3", 0, payload);
            assert_eq!(client.extension_policy(&malformed), None);
        }
    }

    // -----------------------------------------------------------------------
    // Unit tests for pure functions and handle methods
    // -----------------------------------------------------------------------

    #[test]
    fn str_field_extracts_string() {
        let value = serde_json::json!({"request_id": "abc", "name": "test"});
        assert_eq!(str_field(&value, "request_id"), "abc");
        assert_eq!(str_field(&value, "name"), "test");
    }

    #[test]
    fn str_field_missing_returns_empty() {
        let value = serde_json::json!({"other": "val"});
        assert_eq!(str_field(&value, "missing"), "");
    }

    #[test]
    fn str_field_non_string_returns_empty() {
        let value = serde_json::json!({"num": 42});
        assert_eq!(str_field(&value, "num"), "");
    }

    #[test]
    fn new_message_has_correct_type_and_payload() {
        // not-protocol: this test is about the envelope, not about any wire.
        let msg = new_message("test.type", serde_json::json!({"key": "value"}));
        assert_eq!(msg.msg_type, "test.type");
        assert_eq!(msg.payload, serde_json::json!({"key": "value"}));
        // ID should be a valid UUID string
        assert!(!msg.id.is_empty());
        assert!(uuid::Uuid::parse_str(&msg.id).is_ok());
        // Timestamp should be recent
        assert!(msg.timestamp > 0);
    }

    /// A handle with an outbox of its own, and the frames it publishes into.
    ///
    /// The receiver comes back with the handle because dropping it is what
    /// *closes* the outbox — a test that wants a live publisher has to hold it.
    fn handle_with_outbox() -> (ServerClientHandle, OutboxFrames) {
        ServerClientHandle::test_handle(false)
    }

    #[test]
    fn server_client_handle_sync_needed_flag() {
        let (handle, _frames) = handle_with_outbox();

        // Initially not sync needed
        assert!(handle.sync_needed_token().is_none());
        assert!(!handle.is_sync_needed());

        // Mark; a peek observes the intent without consuming it, so a caller
        // that fails before re-deriving the view can leave it pending.
        handle.mark_sync_needed();
        assert!(handle.is_sync_needed());
        let token = handle
            .sync_needed_token()
            .expect("a marked intent has a token");
        assert!(
            handle.is_sync_needed(),
            "peeking must not consume the intent"
        );
        assert!(handle.clear_sync_needed_if(token));
        assert!(
            !handle.clear_sync_needed_if(token),
            "a spent token clears nothing"
        );
        assert!(!handle.is_sync_needed());

        // A newer request during an older attempt survives that attempt's clear.
        handle.mark_sync_needed();
        let older = handle.sync_needed_token().expect("first request");
        handle.mark_sync_needed();
        assert!(
            !handle.clear_sync_needed_if(older),
            "the older attempt must not erase the newer request"
        );
        assert!(handle.is_sync_needed());
        let latest = handle.sync_needed_token().expect("latest request");
        assert!(handle.clear_sync_needed_if(latest));
        assert!(!handle.is_sync_needed());
    }

    #[test]
    fn server_client_handle_connected_flag() {
        let (handle, _frames) = handle_with_outbox();

        assert!(!handle.is_connected());

        handle.connected.store(true, Ordering::SeqCst);
        assert!(handle.is_connected());

        handle.connected.store(false, Ordering::SeqCst);
        assert!(!handle.is_connected());
    }

    #[tokio::test]
    async fn server_client_handle_send_after_drop_fails() {
        let (handle, frames) = handle_with_outbox();

        // Drop the receiver so the outbox has no writer
        drop(frames);

        // Publishing should fail because supervisor is gone.
        // not-protocol: this test is about the outbox, not about any wire.
        let msg = new_message("test", serde_json::json!({}));
        let result = handle.outbox.send_heartbeat(frame(&msg).unwrap());
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn server_client_handle_send_terminal_resize() {
        let (handle, mut frames) = handle_with_outbox();

        handle
            .send_terminal_resize_at("agent-1:sess-1", 120, 40, 1, 1)
            .unwrap();

        // `send_terminal_resize_at` is not `async` any more: it publishes into a
        // lane that never waits for room, so the frame is pending by the time it
        // returns and no await is needed to observe it.
        let msg = frames.try_next().expect("no message in the outbox");
        let WsMessage::Text(text) = msg else {
            panic!("expected WsMessage::Text, got {msg:?}");
        };
        let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed["msg_type"], "agent.terminal.resize");
        assert_eq!(parsed["payload"]["session_id"], "agent-1:sess-1");
        assert_eq!(parsed["payload"]["cols"], 120);
        assert_eq!(parsed["payload"]["rows"], 40);
    }

    /// Mock server that sends env.list command after registration.
    async fn start_mock_server_env_list() -> (
        std::net::SocketAddr,
        tokio::task::JoinHandle<()>,
        mpsc::Receiver<String>,
    ) {
        let (msg_tx, msg_rx) = mpsc::channel(100);
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("failed to bind mock server");
        let addr = listener.local_addr().expect("mock server local_addr");

        let handle = tokio::spawn(async move {
            if let Ok((stream, _)) = listener.accept().await {
                let ws = accept_async(stream).await.expect("failed to accept ws");
                let (mut sink, mut stream) = ws.split();

                let response = serde_json::json!({
                    "msg_type": "server.agent.register",
                    "id": "test-id",
                    "timestamp": 1234567890,
                    "payload": { "status": "accepted", "message": "ok" }
                });
                let _ = sink.send(WsMessage::Text(response.to_string())).await;
                let _ = stream.next().await;

                let cmd = serde_json::json!({
                    "msg_type": "agent.env.list",
                    "id": "cmd-env-list",
                    "timestamp": 1234567891,
                    "payload": { "request_id": "req-env-list-1" }
                });
                let _ = sink.send(WsMessage::Text(cmd.to_string())).await;

                while let Some(Ok(msg)) = stream.next().await {
                    if let WsMessage::Text(text) = msg {
                        let _ = msg_tx.send(text.clone()).await;
                    }
                }
            }
        });

        (addr, handle, msg_rx)
    }

    #[tokio::test]
    async fn test_server_env_list_command() {
        let (addr, server_handle, mut msg_rx) = start_mock_server_env_list().await;
        tokio::time::sleep(Duration::from_millis(100)).await;

        let metadata = AgentMetadata {
            tmux_version: "3.3".to_string(),
            os_version: "Linux".to_string(),
            nession_version: "0.1.0".to_string(),
            image_tag: "test".to_string(),
            architecture: String::new(),
            os: String::new(),
            variant: None,
        };

        let client = ServerClient::new(
            format!("ws://{addr}"),
            "test-token",
            "test-agent-env-list",
            "test-host",
            "127.0.0.1",
            8080,
            None,
            vec![],
            None, // display_name
            metadata,
            Arc::new(SessionManager::new()),
            "/tmp".to_string(),
            None,
            SecretString::new("test-agent-token-000000"),
            crate::execution::mutation_scheduler(),
        );

        let (handle, _interval) = client.connect_and_run().await.expect("connect failed");

        let msg = tokio::time::timeout(Duration::from_secs(5), msg_rx.recv())
            .await
            .expect("timeout waiting for env.list response")
            .expect("no message received");

        let parsed: serde_json::Value = serde_json::from_str(&msg).unwrap();
        assert_eq!(parsed["payload"]["command"], "env.list");
        assert_eq!(parsed["payload"]["success"], true);
        assert!(parsed["payload"]["files"].is_array());

        handle.shutdown().await.ok();
        server_handle.abort();
    }

    /// Mock server that sends sessions.list command after registration.
    async fn start_mock_server_sessions_list() -> (
        std::net::SocketAddr,
        tokio::task::JoinHandle<()>,
        mpsc::Receiver<String>,
    ) {
        let (msg_tx, msg_rx) = mpsc::channel(100);
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("failed to bind mock server");
        let addr = listener.local_addr().expect("mock server local_addr");

        let handle = tokio::spawn(async move {
            if let Ok((stream, _)) = listener.accept().await {
                let ws = accept_async(stream).await.expect("failed to accept ws");
                let (mut sink, mut stream) = ws.split();

                let response = serde_json::json!({
                    "msg_type": "server.agent.register",
                    "id": "test-id",
                    "timestamp": 1234567890,
                    "payload": { "status": "accepted", "message": "ok" }
                });
                let _ = sink.send(WsMessage::Text(response.to_string())).await;
                let _ = stream.next().await;

                let cmd = serde_json::json!({
                    "msg_type": "agent.session.report",
                    "id": "cmd-sessions-list",
                    "timestamp": 1234567891,
                    "payload": { "request_id": "req-sessions-list-1" }
                });
                let _ = sink.send(WsMessage::Text(cmd.to_string())).await;

                while let Some(Ok(msg)) = stream.next().await {
                    if let WsMessage::Text(text) = msg {
                        let _ = msg_tx.send(text.clone()).await;
                    }
                }
            }
        });

        (addr, handle, msg_rx)
    }

    /// Mock server that sends env.query command after registration.
    async fn start_mock_server_env_query() -> (
        std::net::SocketAddr,
        tokio::task::JoinHandle<()>,
        mpsc::Receiver<String>,
    ) {
        let (msg_tx, msg_rx) = mpsc::channel(100);
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("failed to bind mock server");
        let addr = listener.local_addr().expect("mock server local_addr");

        let handle = tokio::spawn(async move {
            if let Ok((stream, _)) = listener.accept().await {
                let ws = accept_async(stream).await.expect("failed to accept ws");
                let (mut sink, mut stream) = ws.split();

                let response = serde_json::json!({
                    "msg_type": "server.agent.register",
                    "id": "test-id",
                    "timestamp": 1234567890,
                    "payload": { "status": "accepted", "message": "ok" }
                });
                let _ = sink.send(WsMessage::Text(response.to_string())).await;
                let _ = stream.next().await;

                let cmd = serde_json::json!({
                    "msg_type": "agent.session.env.binding.get",
                    "id": "cmd-env-binding-get",
                    "timestamp": 1234567891,
                    "payload": { "request_id": "req-env-binding-get-1", "name": "no-such-session" }
                });
                let _ = sink.send(WsMessage::Text(cmd.to_string())).await;

                while let Some(Ok(msg)) = stream.next().await {
                    if let WsMessage::Text(text) = msg {
                        let _ = msg_tx.send(text.clone()).await;
                    }
                }
            }
        });

        (addr, handle, msg_rx)
    }

    #[tokio::test]
    async fn test_server_env_query_command() {
        let (addr, server_handle, mut msg_rx) = start_mock_server_env_query().await;
        tokio::time::sleep(Duration::from_millis(100)).await;

        let metadata = AgentMetadata {
            tmux_version: "3.3".to_string(),
            os_version: "Linux".to_string(),
            nession_version: "0.1.0".to_string(),
            image_tag: "test".to_string(),
            architecture: String::new(),
            os: String::new(),
            variant: None,
        };

        let client = ServerClient::new(
            format!("ws://{addr}"),
            "test-token",
            "test-agent-env-query",
            "test-host",
            "127.0.0.1",
            8080,
            None,
            vec![],
            None, // display_name
            metadata,
            Arc::new(SessionManager::new()),
            "/tmp".to_string(),
            None,
            SecretString::new("test-agent-token-000000"),
            crate::execution::mutation_scheduler(),
        );

        let (handle, _interval) = client.connect_and_run().await.expect("connect failed");

        let parsed = next_command_response(&mut msg_rx, Duration::from_secs(5)).await;
        assert_eq!(parsed["payload"]["command"], "session.env.binding.get");
        assert_eq!(parsed["payload"]["success"], true);
        // No recorded binding for this name, and that is not the same claim as
        // an intentionally empty one.
        assert!(parsed["payload"]["observed"].is_null());

        handle.shutdown().await.ok();
        server_handle.abort();
    }

    #[tokio::test]
    async fn test_supervisor_shutdown_during_backoff() {
        // Connect to a port that doesn't exist — the supervisor will enter backoff.
        // Then shutdown during backoff.
        // Don't start a server — connect will fail immediately
        let port = free_port().await;

        let metadata = AgentMetadata {
            tmux_version: "3.3".to_string(),
            os_version: "Linux".to_string(),
            nession_version: "0.1.0".to_string(),
            image_tag: "test".to_string(),
            architecture: String::new(),
            os: String::new(),
            variant: None,
        };

        let client = ServerClient::new(
            format!("ws://127.0.0.1:{port}"),
            "test-token",
            "test-agent-backoff",
            "test-host",
            "127.0.0.1",
            8080,
            None,
            vec![],
            None, // display_name
            metadata,
            Arc::new(SessionManager::new()),
            "/tmp".to_string(),
            None,
            SecretString::new("test-agent-token-000000"),
            crate::execution::mutation_scheduler(),
        );

        let (handle, interval) = client.connect_and_run().await.expect("connect failed");
        // The first connection fails, so interval should be None
        assert_eq!(interval, None);

        // Shutdown should succeed quickly (during backoff)
        handle.shutdown().await.ok();
    }

    #[test]
    fn register_response_payload_with_interval() {
        let json = serde_json::json!({
            "status": "accepted",
            "message": "ok",
            "heartbeat_interval_secs": 30
        });
        let resp: RegisterResponsePayload = serde_json::from_value(json).unwrap();
        assert_eq!(resp.status, "accepted");
        assert_eq!(resp.heartbeat_interval_secs, Some(30));
    }

    #[test]
    fn register_response_payload_without_interval() {
        let json = serde_json::json!({
            "status": "accepted",
            "message": "ok"
        });
        let resp: RegisterResponsePayload = serde_json::from_value(json).unwrap();
        assert_eq!(resp.heartbeat_interval_secs, None);
    }

    #[test]
    fn session_update_payload_serialization() {
        let payload = AgentSessionUpdatePayload {
            agent_id: "a1".to_string(),
            session_name: "s1".to_string(),
            status: "active".to_string(),
            window_count: 3,
            attached_clients: 1,
            foreground_command: Some("claude".to_string()),
            instance_id: Some("instance-1".to_string()),
            server_instance_id: None,
            native_session_id: None,
            parent: None,
        };
        let json = serde_json::to_value(&payload).unwrap();
        assert_eq!(json["agent_id"], "a1");
        assert_eq!(json["session_name"], "s1");
        assert_eq!(json["status"], "active");
        assert_eq!(json["window_count"], 3);
        assert_eq!(json["attached_clients"], 1);
    }

    /// Write an executable `tmux` shim script that dispatches on `$1`.
    ///
    /// The shim is prefixed with the same `-S <socket>` strip a real tmux does,
    /// because every command nession builds carries that flag (see
    /// `crate::tmux::cmd`). Without the strip, `$1` would be `-S` and a script
    /// matching on subcommands would silently fall through to its catch-all —
    /// the shim would "work" while testing nothing.
    ///
    /// Installed by a child process, like the other fake-tmux fixtures: the path
    /// a test execs must not be one this process has open for writing, because
    /// `fork` copies the descriptor table and an `exec` of a write-opened file
    /// fails with `ETXTBSY` (#1026). See [`install_via_a_child`] for the
    /// measurements.
    ///
    /// [`install_via_a_child`]: crate::test_support::install_via_a_child
    #[cfg(unix)]
    fn write_fake_tmux(dir: &std::path::Path, script: &str) -> String {
        let path = dir.join("tmux");
        crate::test_support::install_via_a_child(
            &path,
            &format!(
                "#!/bin/sh\n\
                 if [ \"$1\" = \"-S\" ]; then shift 2; fi\n\
                 if [ \"$1\" = \"-f\" ]; then shift 2; fi\n\
                 {script}\n"
            ),
        )
        .expect("install the fake tmux");
        path.to_string_lossy().into_owned()
    }

    /// Shared AgentMetadata for the new tests.
    fn metadata_for_tests() -> AgentMetadata {
        AgentMetadata {
            tmux_version: "3.3".to_string(),
            os_version: "Linux".to_string(),
            nession_version: "0.1.0".to_string(),
            image_tag: "test".to_string(),
            architecture: String::new(),
            os: String::new(),
            variant: None,
        }
    }

    /// Mock server that sends `server.session.create` immediately followed by
    /// `server.sessions.list`, then forwards all client responses.
    async fn start_mock_server_create_then_list(
        session_name: String,
    ) -> (
        std::net::SocketAddr,
        tokio::task::JoinHandle<()>,
        mpsc::Receiver<String>,
    ) {
        let (msg_tx, msg_rx) = mpsc::channel(100);
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("failed to bind mock server");
        let addr = listener.local_addr().expect("mock server local_addr");

        let handle = tokio::spawn(async move {
            if let Ok((stream, _)) = listener.accept().await {
                let ws = accept_async(stream).await.expect("failed to accept ws");
                let (mut sink, mut stream) = ws.split();

                let response = serde_json::json!({
                    "msg_type": "server.agent.register",
                    "id": "test-id",
                    "timestamp": 1234567890,
                    "payload": { "status": "accepted", "message": "ok" }
                });
                let _ = sink.send(WsMessage::Text(response.to_string())).await;
                let _ = stream.next().await; // skip registration

                let create_cmd = serde_json::json!({
                    "msg_type": "agent.session.create",
                    "id": "cmd-create",
                    "timestamp": 1234567891,
                    "payload": {
                        "request_id": "req-create",
                        "name": session_name,
                        "width": 100,
                        "height": 30
                    }
                });
                let _ = sink.send(WsMessage::Text(create_cmd.to_string())).await;

                let list_cmd = serde_json::json!({
                    "msg_type": "agent.session.report",
                    "id": "cmd-list",
                    "timestamp": 1234567892,
                    "payload": { "request_id": "req-list" }
                });
                let _ = sink.send(WsMessage::Text(list_cmd.to_string())).await;

                while let Some(Ok(msg)) = stream.next().await {
                    if let WsMessage::Text(text) = msg {
                        let _ = msg_tx.send(text.clone()).await;
                    }
                }
            }
        });

        (addr, handle, msg_rx)
    }

    /// A hung `list-sessions` (30s timeout, 5s actual hang) must not block a
    /// heartbeat from reaching the server.
    #[cfg(unix)]
    #[tokio::test]
    async fn heartbeat_flows_while_tmux_command_hangs() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("list-started");
        let shim = write_fake_tmux(
            dir.path(),
            &format!(
                "case \"$1\" in list-sessions) touch {}; sleep 5;; *) exit 0;; esac",
                marker.display()
            ),
        );

        let tmux = {
            let mut m = SessionManager::new();
            m.with_tmux_bin(shim).with_timeouts(
                Duration::from_secs(30),
                Duration::from_secs(5),
                Duration::from_secs(10),
            );
            Arc::new(m)
        };

        let (addr, server_handle, mut msg_rx) = start_mock_server_sessions_list().await;
        tokio::time::sleep(Duration::from_millis(100)).await;

        let client = ServerClient::new(
            format!("ws://{addr}"),
            "test-token",
            "test-agent-hang",
            "test-host",
            "127.0.0.1",
            8080,
            None,
            vec![],
            None,
            metadata_for_tests(),
            tmux,
            "/tmp".to_string(),
            None,
            SecretString::new("test-agent-token-000000"),
            crate::execution::mutation_scheduler(),
        );
        let (handle, _interval) = client.connect_and_run().await.expect("connect failed");

        // Wait until the agent has actually started the hung list-sessions call.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !marker.exists() && std::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(marker.exists(), "agent never started the hung tmux command");

        // Send a heartbeat while list-sessions is still sleeping.
        handle
            .send_heartbeat(AgentStatus::Online, 1, 0, 0, [0.0, 0.0, 0.0])
            .unwrap();

        // The heartbeat must arrive promptly (well before the 5s hang ends).
        let delivered = tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                let msg = msg_rx.recv().await.expect("server closed");
                let parsed: serde_json::Value = serde_json::from_str(&msg).unwrap();
                if parsed.get("msg_type").and_then(|v| v.as_str()) == Some("control.heartbeat") {
                    return;
                }
            }
        })
        .await;
        assert!(
            delivered.is_ok(),
            "heartbeat was blocked by the hung tmux command"
        );

        handle.shutdown().await.ok();
        server_handle.abort();
    }

    /// `server.sessions.list` must answer ahead of a slow-but-not-timed-out
    /// `server.session.create` that is still in flight, rather than queueing
    /// behind it.
    #[cfg(unix)]
    #[tokio::test]
    async fn sessions_list_responds_while_create_is_slow() {
        let dir = tempfile::tempdir().unwrap();
        // new-session is slow (2s, under the 10s create timeout); list is fast.
        let shim = write_fake_tmux(
            dir.path(),
            "case \"$1\" in new-session) sleep 2;; *) exit 0;; esac",
        );

        let tmux = {
            let mut m = SessionManager::new();
            m.with_tmux_bin(shim).with_timeouts(
                Duration::from_secs(30),
                Duration::from_secs(5),
                Duration::from_secs(10),
            );
            Arc::new(m)
        };

        let (addr, server_handle, mut msg_rx) =
            start_mock_server_create_then_list("slow-create-test".to_string()).await;
        tokio::time::sleep(Duration::from_millis(100)).await;

        let client = ServerClient::new(
            format!("ws://{addr}"),
            "test-token",
            "test-agent-slow-create",
            "test-host",
            "127.0.0.1",
            8080,
            None,
            vec![],
            None,
            metadata_for_tests(),
            tmux,
            "/tmp".to_string(),
            None,
            SecretString::new("test-agent-token-000000"),
            crate::execution::mutation_scheduler(),
        );
        let (handle, _interval) = client.connect_and_run().await.expect("connect failed");

        // Assert ordering, not elapsed time. Were the list queued behind the
        // create, the create's response would necessarily come back first — so
        // "which answered first" proves concurrency on its own. A wall-clock
        // budget would instead race the machine: connect, register and two
        // command round trips all had to land inside it, which is not a
        // property of the code under test.
        let first = tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                let msg = msg_rx.recv().await.expect("server closed");
                let parsed: serde_json::Value = serde_json::from_str(&msg).unwrap();
                let command = parsed
                    .get("payload")
                    .and_then(|p| p.get("command"))
                    .and_then(|v| v.as_str())
                    .unwrap_or_default();
                if command == "sessions.list" || command == "session.create" {
                    return parsed;
                }
            }
        })
        .await
        .expect("neither sessions.list nor session.create ever answered");

        let payload = first.get("payload").expect("response carries a payload");
        assert_eq!(
            payload.get("command").and_then(|v| v.as_str()),
            Some("sessions.list"),
            "sessions.list was queued behind the slow session.create"
        );
        assert_eq!(
            payload.get("request_id").and_then(|v| v.as_str()),
            Some("req-list")
        );
        assert_eq!(
            payload.get("success").and_then(serde_json::Value::as_bool),
            Some(true)
        );

        handle.shutdown().await.ok();
        server_handle.abort();
    }

    // ── The central connection's execution model (#961 stages A and E) ───────
    //
    // Stage A wrote these as **characterization**: they pinned what this path
    // did then — a detached task per server message, no limit and no ordering —
    // and each named the stage expected to change its answer. Stage E changed
    // two of the four, and the pair that flipped is the pair the requirement's
    // success criteria are written against (bounded; ordered per resource key).
    // The other two are guards, and they are guards *because* the model changed:
    // see each one's comment.
    //
    // What they all have in common is the instrument: a `tmux` that parks every
    // invocation until the test says otherwise, so "how many mutations are in
    // flight at once" is a number read off a file rather than an inference from
    // elapsed time.

    /// A `tmux` that logs each mutation it is asked to run and then holds.
    ///
    /// The hold is what makes concurrency observable. With every invocation
    /// parked, the number of lines in the log *is* the number of mutations the
    /// agent has in flight at once, and a serialized implementation cannot
    /// produce the second line while the first is parked — it has nowhere to
    /// hide. An elapsed-time assertion could not tell "these overlapped" from
    /// "these were quick".
    struct BlockingTmux {
        // Kept alive for the whole test: the shim, the log and the release file
        // all live in here.
        _dir: tempfile::TempDir,
        release_path: std::path::PathBuf,
        log: std::path::PathBuf,
        manager: Arc<SessionManager>,
    }

    impl BlockingTmux {
        fn new() -> Self {
            Self::with_timeouts(
                Duration::from_secs(20),
                Duration::from_secs(20),
                Duration::from_secs(20),
            )
        }

        /// The same, with a short `create` timeout — for the test about a
        /// command that gives up while its tmux call is still running.
        fn with_create_timeout(create: Duration) -> Self {
            Self::with_timeouts(Duration::from_secs(20), Duration::from_secs(20), create)
        }

        fn with_timeouts(list: Duration, kill: Duration, create: Duration) -> Self {
            let dir = tempfile::tempdir().expect("tempdir");
            let release_path = dir.path().join("release");
            let log = dir.path().join("tmux-calls");

            // The bound on the wait is the shim's own safety net, not the
            // test's timing: a test that fails its assertion before releasing
            // leaves a parked `sh` behind, and this is what stops it lingering
            // for the rest of the run. 400 × 50 ms is far longer than any of the
            // deadlines below.
            let script = format!(
                r#"case "$1" in
  new-session|kill-session|list-sessions)
    printf '%s\n' "$1" >> {log}
    i=0
    while [ ! -e {release} ] && [ $i -lt 400 ]; do sleep 0.05; i=$((i+1)); done
    ;;
esac"#,
                log = log.display(),
                release = release_path.display(),
            );
            let shim = write_fake_tmux(dir.path(), &script);

            let mut manager = SessionManager::new();
            manager
                .with_tmux_bin(shim)
                .with_timeouts(list, kill, create);

            Self {
                _dir: dir,
                release_path,
                log,
                manager: Arc::new(manager),
            }
        }

        fn tmux(&self) -> Arc<SessionManager> {
            Arc::clone(&self.manager)
        }

        /// How many tmux invocations have started.
        fn started(&self) -> usize {
            std::fs::read_to_string(&self.log)
                .map(|log| log.lines().count())
                .unwrap_or(0)
        }

        /// Wait for `n` invocations to start, and report how many ever did.
        ///
        /// An invocation either starts or never will, so this waits for a fact;
        /// the deadline only bounds how long a serialized implementation is
        /// given to prove that it is one.
        async fn started_within(&self, n: usize, within: Duration) -> usize {
            let deadline = std::time::Instant::now() + within;
            loop {
                let started = self.started();
                if started >= n || std::time::Instant::now() >= deadline {
                    return started;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }

        /// Let every parked invocation finish.
        fn release(&self) {
            std::fs::write(&self.release_path, b"go").expect("write release file");
        }
    }

    /// `agent.session.create` as the server sends it.
    fn create_command(id: &str, request_id: &str, name: &str) -> serde_json::Value {
        serde_json::json!({
            "msg_type": "agent.session.create",
            "id": id,
            "timestamp": 1,
            "payload": { "request_id": request_id, "name": name, "width": 80, "height": 24 },
        })
    }

    /// `agent.session.kill` as the server sends it.
    fn kill_command(id: &str, request_id: &str, name: &str) -> serde_json::Value {
        serde_json::json!({
            "msg_type": "agent.session.kill",
            "id": id,
            "timestamp": 1,
            "payload": { "request_id": request_id, "name": name },
        })
    }

    /// `agent.session.report` — the read-only one, which reaches tmux too.
    fn sessions_list_command(id: &str, request_id: &str) -> serde_json::Value {
        serde_json::json!({
            "msg_type": "agent.session.report",
            "id": id,
            "timestamp": 1,
            "payload": { "request_id": request_id },
        })
    }

    /// A mock server that signs `commands` in one burst, then forwards every
    /// response the agent sends.
    ///
    /// The burst is the point: several commands in flight at once is what a
    /// reader that spawns per message produces and a serialized one cannot.
    /// Nothing waits between them, so the agent's own dispatch is the only
    /// thing deciding how many run at once.
    ///
    /// The returned sender sends further commands later, which is how a test
    /// asks a question *after* the answers above it have been observed rather
    /// than guessing at a delay.
    async fn start_mock_server_sending_commands(
        commands: Vec<serde_json::Value>,
    ) -> MockCommandServer {
        let (msg_tx, msg_rx) = mpsc::channel(100);
        let (command_tx, mut command_rx) = mpsc::channel::<serde_json::Value>(10);
        let keepalive = command_tx.clone();
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("failed to bind mock server");
        let addr = listener.local_addr().expect("mock server local_addr");

        let handle = tokio::spawn(async move {
            // Held so `command_rx.recv()` never resolves to `None`, which would
            // otherwise spin this loop the moment the test's copy is dropped.
            let _keepalive = keepalive;

            if let Ok((stream, _)) = listener.accept().await {
                let ws = accept_async(stream).await.expect("failed to accept ws");
                let (mut sink, mut stream) = ws.split();

                let response = serde_json::json!({
                    "msg_type": "server.agent.register",
                    "id": "test-id",
                    "timestamp": 1234567890,
                    "payload": { "status": "accepted", "message": "ok" }
                });
                let _ = sink.send(WsMessage::Text(response.to_string())).await;
                let _ = stream.next().await; // skip registration

                for command in commands {
                    let _ = sink.send(WsMessage::Text(command.to_string())).await;
                }

                loop {
                    tokio::select! {
                        incoming = stream.next() => match incoming {
                            Some(Ok(WsMessage::Text(text))) => {
                                let _ = msg_tx.send(text).await;
                            }
                            Some(Ok(_)) => {}
                            _ => break,
                        },
                        more = command_rx.recv() => {
                            let Some(command) = more else { continue };
                            if sink.send(WsMessage::Text(command.to_string())).await.is_err() {
                                break;
                            }
                        }
                    }
                }
            }
        });

        (addr, handle, msg_rx, command_tx)
    }

    /// A running [`start_mock_server_sending_commands`]: where the agent should
    /// connect, the handle that keeps the mock alive, the responses it forwards,
    /// and the channel that sends it more commands.
    type MockCommandServer = (
        std::net::SocketAddr,
        tokio::task::JoinHandle<()>,
        mpsc::Receiver<String>,
        mpsc::Sender<serde_json::Value>,
    );

    /// Every command response that arrives within `window`.
    async fn responses_within(
        msg_rx: &mut mpsc::Receiver<String>,
        window: Duration,
    ) -> Vec<serde_json::Value> {
        let mut responses = Vec::new();
        let deadline = std::time::Instant::now() + window;
        loop {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                return responses;
            }
            match tokio::time::timeout(remaining, msg_rx.recv()).await {
                Ok(Some(text)) => {
                    let parsed: serde_json::Value =
                        serde_json::from_str(&text).expect("the agent sends JSON");
                    if parsed.get("msg_type").and_then(|v| v.as_str())
                        == Some("server.agent.command-response")
                    {
                        responses.push(parsed);
                    }
                }
                Ok(None) | Err(_) => return responses,
            }
        }
    }

    /// The next `server.agent.command-response`, skipping any other frame —
    /// the registration-time Environment Binding report is a one-way message on
    /// the same socket.
    async fn next_command_response(
        msg_rx: &mut mpsc::Receiver<String>,
        within: Duration,
    ) -> serde_json::Value {
        let deadline = std::time::Instant::now() + within;
        loop {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            assert!(!remaining.is_zero(), "no command response arrived");
            let Ok(Some(text)) = tokio::time::timeout(remaining, msg_rx.recv()).await else {
                panic!("no command response arrived");
            };
            let parsed: serde_json::Value =
                serde_json::from_str(&text).expect("the agent sends JSON");
            if parsed["payload"]["command"].is_string() {
                return parsed;
            }
        }
    }

    /// Collect `count` command responses, in the order they arrived.
    async fn collect_responses(
        msg_rx: &mut mpsc::Receiver<String>,
        count: usize,
        within: Duration,
    ) -> Vec<serde_json::Value> {
        let mut responses = Vec::new();
        let deadline = std::time::Instant::now() + within;
        while responses.len() < count {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            assert!(
                !remaining.is_zero(),
                "only {} of {count} command responses arrived",
                responses.len()
            );
            let batch = responses_within(msg_rx, remaining.min(Duration::from_millis(200))).await;
            responses.extend(batch);
        }
        responses
    }

    /// Collect command outcomes **and** explicit overload answers in one pass.
    ///
    /// Both travel as `server.agent.command-response` (`#4433`): the refusal
    /// must use the wire the Server correlates, so the test distinguishes them
    /// by the `overloaded` outcome rather than by the envelope name. Collecting
    /// the refusal payloads (not just a count) lets the test assert they carry
    /// the request id the Server keys on.
    async fn collect_outcomes(
        msg_rx: &mut mpsc::Receiver<String>,
        responses_expected: usize,
        overloads_expected: usize,
        within: Duration,
    ) -> (Vec<serde_json::Value>, Vec<serde_json::Value>) {
        let mut responses = Vec::new();
        let mut overloads = Vec::new();
        let deadline = std::time::Instant::now() + within;
        while responses.len() < responses_expected || overloads.len() < overloads_expected {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            assert!(
                !remaining.is_zero(),
                "only {} response(s) and {} overload(s) arrived",
                responses.len(),
                overloads.len()
            );
            if let Ok(Some(text)) =
                tokio::time::timeout(remaining.min(Duration::from_millis(200)), msg_rx.recv()).await
            {
                let parsed: serde_json::Value =
                    serde_json::from_str(&text).expect("the agent sends JSON");
                if parsed.get("msg_type").and_then(|v| v.as_str())
                    == Some("server.agent.command-response")
                {
                    if parsed["payload"]["error"] == "overloaded" {
                        overloads.push(parsed);
                    } else {
                        responses.push(parsed);
                    }
                }
            }
        }
        (responses, overloads)
    }

    /// A `ServerClient` connected to the mock server, using `tmux`.
    async fn connected_client(
        addr: std::net::SocketAddr,
        agent_id: &str,
        tmux: Arc<SessionManager>,
    ) -> crate::connection::server_client::ServerClientHandle {
        let client = ServerClient::new(
            format!("ws://{addr}"),
            "test-token",
            agent_id,
            "test-host",
            "127.0.0.1",
            8080,
            None,
            vec![],
            None,
            metadata_for_tests(),
            tmux,
            "/tmp".to_string(),
            None,
            SecretString::new("test-agent-token-000000"),
            crate::execution::mutation_scheduler(),
        );
        client.connect_and_run().await.expect("connect failed").0
    }

    /// Two mutations for **different** sessions run at the same time.
    ///
    /// Sessions `s1` and `s2` share no state, so this is the concurrency the
    /// requirement keeps: dispatch is bounded and ordered *by resource key*, and
    /// different keys stay parallel under that model.
    ///
    /// **Must not flip.** It is the "不同 resource keys 可以并行" half of the
    /// success criteria; a red here means a keyed scheduler has collapsed
    /// unrelated resources onto one lane. It has not been changed since stage A
    /// wrote it, and that is the point — the keyed lane kept it true.
    #[cfg(unix)]
    #[tokio::test]
    async fn mutations_for_different_sessions_run_at_the_same_time() {
        let tmux = BlockingTmux::new();
        let (addr, server_handle, mut msg_rx, _commands) =
            start_mock_server_sending_commands(vec![
                create_command("cmd-1", "req-1", "s1"),
                create_command("cmd-2", "req-2", "s2"),
            ])
            .await;
        tokio::time::sleep(Duration::from_millis(100)).await;

        let handle = connected_client(addr, "test-agent-different-sessions", tmux.tmux()).await;

        // Both tmux invocations start while neither has finished: the first is
        // parked on a release file the test has not written yet, so a dispatch
        // that waited for it could never produce the second.
        let started = tmux.started_within(2, Duration::from_secs(10)).await;
        assert_eq!(
            started, 2,
            "only {started} of 2 tmux invocations started — the second session's \
             mutation waited for the first"
        );

        tmux.release();
        let responses = collect_responses(&mut msg_rx, 2, Duration::from_secs(15)).await;
        let mut answered: Vec<&str> = responses
            .iter()
            .filter_map(|r| r["payload"]["request_id"].as_str())
            .collect();
        answered.sort_unstable();
        assert_eq!(answered, vec!["req-1", "req-2"]);

        handle.shutdown().await.ok();
        server_handle.abort();
    }

    /// Two mutations for the **same** session run one at a time, in the order
    /// they arrived.
    ///
    /// `create` then `kill` for one session is the ordering the requirement
    /// calls out by name ("create + kill same session | preserve resource
    /// ordering"). Stage A's name for this test was
    /// `mutations_for_one_session_are_not_ordered`, and it was true: both were
    /// detached tasks, so the kill reached tmux while the create was still
    /// running and the session that survived was whichever task won.
    ///
    /// `#961-E` flipped it, and the assertion flipped with it: the same
    /// instrument reads `1` instead of `2`. The witness is the log of tmux
    /// invocations — the first is parked on a release file the test has not
    /// written yet, so a second invocation *cannot* exist while the key lane is
    /// doing its job, and there is nowhere for an overtaking worker to hide.
    ///
    /// The bounded window is the negative half and is safe in that direction:
    /// it can only go red when the second mutation ran while the first was
    /// still running. The positive half that follows it is deterministic — after
    /// the release, the second invocation exists, so the ordering is a delay
    /// rather than a loss.
    #[cfg(unix)]
    #[tokio::test]
    async fn mutations_of_one_session_are_ordered() {
        let tmux = BlockingTmux::new();
        let (addr, server_handle, mut msg_rx, _commands) =
            start_mock_server_sending_commands(vec![
                create_command("cmd-1", "req-1", "s1"),
                kill_command("cmd-2", "req-2", "s1"),
            ])
            .await;
        tokio::time::sleep(Duration::from_millis(100)).await;

        let handle = connected_client(addr, "test-agent-same-session", tmux.tmux()).await;

        // The first mutation is in flight and parked.
        let started = tmux.started_within(1, Duration::from_secs(10)).await;
        assert_eq!(started, 1, "the first mutation never started");

        // The second is written and read — it is in the key's queue, not on the
        // wire — and it must not have reached tmux.
        let started = tmux.started_within(2, Duration::from_millis(500)).await;
        assert_eq!(
            started, 1,
            "the same session's second mutation ran while the first was still \
             running: {started} tmux invocations, and the first has not been \
             released"
        );

        // Releasing the first lets the key's worker take the second.
        tmux.release();
        let started = tmux.started_within(2, Duration::from_secs(10)).await;
        assert_eq!(
            started, 2,
            "the second mutation never ran after the first finished: ordering \
             turned into a loss"
        );

        let responses = collect_responses(&mut msg_rx, 2, Duration::from_secs(15)).await;
        let mut answered: Vec<&str> = responses
            .iter()
            .filter_map(|r| r["payload"]["request_id"].as_str())
            .collect();
        answered.sort_unstable();
        assert_eq!(answered, vec!["req-1", "req-2"]);

        handle.shutdown().await.ok();
        server_handle.abort();
    }

    /// How many commands the central connection runs at once is **bounded**.
    ///
    /// Stage A's name for this test was
    /// `nothing_caps_the_commands_in_flight_on_the_central_connection`, and it
    /// was true: every server message became a detached task, so the number in
    /// flight tracked the number of messages and nothing else. `#961-E` replaced
    /// that with a bounded lane, and this is the assertion it left behind —
    /// `#961`'s "concurrency upper bound test, 证明 task 数不会随消息无限增长".
    ///
    /// `CONCURRENT_COMMANDS` stays at 12, above the bound the stage chose
    /// (`DEFAULT_QUERY_CONCURRENCY`, 8), which is what leaves the bound
    /// observable at all: a message count at or below the bound could not tell a
    /// lane from a `tokio::spawn`. Stage A's own note on this test said exactly
    /// that the number moves only if the bound is above it.
    ///
    /// The three phases are the whole policy: the lane fills (positive), the
    /// commands that exceed it are **refused explicitly** rather than waiting in
    /// the reader (`#4433`), and releasing the lane lets no refused command run
    /// later. The refusal is visible: every excess command gets an `overloaded`
    /// answer, so a bound that silently dropped would show up as a missing reply.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_central_connection_refuses_past_its_bound_and_drains() {
        const CONCURRENT_COMMANDS: usize = 12;
        let bound = crate::connection::execution::DEFAULT_QUERY_CONCURRENCY;

        let tmux = BlockingTmux::new();
        let commands: Vec<serde_json::Value> = (0..CONCURRENT_COMMANDS)
            .map(|n| sessions_list_command(&format!("cmd-{n}"), &format!("req-{n}")))
            .collect();
        let (addr, server_handle, mut msg_rx, _commands) =
            start_mock_server_sending_commands(commands).await;
        tokio::time::sleep(Duration::from_millis(100)).await;

        let handle = connected_client(addr, "test-agent-bounded", tmux.tmux()).await;

        let started = tmux.started_within(bound, Duration::from_secs(15)).await;
        assert_eq!(
            started, bound,
            "the lane did not fill: {started} of {bound} commands ran"
        );

        // The bound is what the reader refuses on: a command that would exceed
        // it is not admitted, and it does not run later when the lane frees.
        let started = tmux
            .started_within(CONCURRENT_COMMANDS, Duration::from_millis(500))
            .await;
        assert_eq!(
            started, bound,
            "{started} of {CONCURRENT_COMMANDS} commands ran at once against a bound \
             of {bound}: dispatch is not bounded by the lane"
        );

        tmux.release();
        let started = tmux
            .started_within(CONCURRENT_COMMANDS, Duration::from_secs(15))
            .await;
        assert_eq!(
            started, bound,
            "{started} of {CONCURRENT_COMMANDS} commands ever ran: a refused request \
             was admitted later instead of being answered `overloaded`"
        );

        let (responses, overloads) = collect_outcomes(
            &mut msg_rx,
            bound,
            CONCURRENT_COMMANDS - bound,
            Duration::from_secs(20),
        )
        .await;
        assert_eq!(
            overloads.len(),
            CONCURRENT_COMMANDS - bound,
            "the refused commands were not all answered explicitly"
        );
        // The Server settles a brokered waiter only on its own response wire,
        // keyed by `payload.request_id`; a refusal on the command's wire would
        // be discarded as unknown and the caller would time out (#4433).
        let mut refused: Vec<&str> = overloads
            .iter()
            .filter_map(|r| r["payload"]["request_id"].as_str())
            .collect();
        refused.sort_unstable();
        let mut expected_refused: Vec<String> = (bound..CONCURRENT_COMMANDS)
            .map(|n| format!("req-{n}"))
            .collect();
        expected_refused.sort_unstable();
        assert_eq!(
            refused,
            expected_refused
                .iter()
                .map(String::as_str)
                .collect::<Vec<&str>>(),
            "a refusal did not carry a brokered request id"
        );
        let mut answered: Vec<&str> = responses
            .iter()
            .filter_map(|r| r["payload"]["request_id"].as_str())
            .collect();
        answered.sort_unstable();
        // Sorted the same way `answered` is, which is lexicographic and not
        // numeric: `req-10` sorts before `req-2`, and comparing a sorted list
        // against an unsorted one would fail on the ordering of the *test's*
        // own generator rather than on anything the agent did.
        let mut expected: Vec<String> = (0..bound).map(|n| format!("req-{n}")).collect();
        expected.sort_unstable();
        assert_eq!(
            answered,
            expected.iter().map(String::as_str).collect::<Vec<&str>>(),
            "a command's answer went missing behind the bound"
        );

        handle.shutdown().await.ok();
        server_handle.abort();
    }

    /// A command that gives up does not answer twice when its tmux call
    /// finally finishes.
    ///
    /// The edge case is "request timeout but handler finishes later". The
    /// manager's own timeout ends the command while the tmux process it
    /// started is still running — `create_session` races the call against
    /// `create_timeout`, and the child outlives the future that dropped it.
    ///
    /// What the agent does with that late completion is nothing at all: the
    /// response is built from the timed-out call, the child's later exit is
    /// seen by nobody, and the connection carries on. One response per request
    /// id, and the next command on the same connection is answered normally.
    ///
    /// **Must not flip.** Keyed executors and cancellation ownership are the
    /// stages most likely to change it, and the requirement's edge-case row is
    /// explicit that a late completion must not corrupt another request.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_timed_out_command_does_not_answer_twice_when_tmux_finishes() {
        // A short create timeout, so the manager gives up while its tmux
        // invocation is still parked on the release file.
        let tmux = BlockingTmux::with_create_timeout(Duration::from_millis(300));
        let (addr, server_handle, mut msg_rx, commands) =
            start_mock_server_sending_commands(vec![create_command("cmd-1", "req-1", "s1")]).await;
        tokio::time::sleep(Duration::from_millis(100)).await;

        let handle = connected_client(addr, "test-agent-timeout", tmux.tmux()).await;

        // Only the manager's own timeout can produce this: the tmux call it
        // started is still running, and nothing but the release file ends it.
        let responses = collect_responses(&mut msg_rx, 1, Duration::from_secs(10)).await;
        assert_eq!(
            responses[0]["payload"]["request_id"],
            serde_json::json!("req-1")
        );
        assert_eq!(
            responses[0]["payload"]["success"],
            serde_json::json!(false),
            "a create that timed out must report failure: {}",
            responses[0]
        );
        assert!(
            responses[0]["payload"]["error"]
                .as_str()
                .unwrap_or_default()
                .contains("timed out"),
            "the failure has to say what happened: {}",
            responses[0]
        );

        // Now let the abandoned tmux call finish. Nothing correlates it any
        // more — its response went out when the timeout fired.
        tmux.release();
        tokio::time::sleep(Duration::from_millis(300)).await;

        // The connection is still good: a request handled after the late
        // completion is answered, with its own id.
        commands
            .send(sessions_list_command("cmd-2", "req-2"))
            .await
            .expect("mock server gone");
        let responses = collect_responses(&mut msg_rx, 1, Duration::from_secs(10)).await;
        assert_eq!(
            responses[0]["payload"]["request_id"],
            serde_json::json!("req-2")
        );
        assert_eq!(responses[0]["payload"]["success"], serde_json::json!(true));

        // And the timed-out command did not answer a second time: another
        // response for it would have arrived here.
        let late = responses_within(&mut msg_rx, Duration::from_millis(500)).await;
        assert!(
            late.is_empty(),
            "the late tmux completion produced another response: {late:?}"
        );

        handle.shutdown().await.ok();
        server_handle.abort();
    }
}

/// Send a typed `ExtensionCommandResponse<T>` reply on `server.agent.command-response`.
async fn send_extension_command_reply<T: Serialize>(
    responses: &ResponseSender,
    request_id: String,
    command: &str,
    result: T,
) -> Result<()> {
    let response = nession_protocol::extension_command_response_message(
        uuid::Uuid::new_v4().to_string(),
        chrono::Utc::now().timestamp().unsigned_abs(),
        request_id,
        command,
        result,
    );
    responses
        .send(WsMessage::Text(serde_json::to_string(&response)?))
        .await
}

// ── The Protocol Units this agent serves ──
//
// The third `=>` of each arm is the **execution policy** (`#961-E`): how the
// connection's reader hands this unit to a lane. The key helpers above are what
// the `Key` policies are written in terms of. What the policies mean is
// `crate::connection::execution`'s to say.
/// The tmux session a payload names, by the name this agent knows it by.
///
/// Every session unit on this connection names its target in a field called
/// `name` — `session.create`, `session.kill`, and both `session.env.*` — so
/// unlike the Server's side there is no second spelling to reconcile and no
/// joined form to agree on. What the helper exists for is the *kind*: the
/// envelope says `agent.session.kill`, and that is not what turns the string
/// into a session key.
/// Key one Timer mutation by its `timer_id` (falling back to the nested
/// `desired.definition.timer_id` or `tombstone.timer_id`) (#3807).
fn timer_by_id(payload: &serde_json::Value) -> ResourceKey {
    let id = payload
        .get("timer_id")
        .and_then(|v| v.as_str())
        .or_else(|| {
            payload
                .get("desired")
                .and_then(|d| d.get("definition"))
                .and_then(|def| def.get("timer_id"))
                .and_then(|v| v.as_str())
        })
        .or_else(|| {
            payload
                .get("tombstone")
                .and_then(|t| t.get("timer_id"))
                .and_then(|v| v.as_str())
        })
        .unwrap_or_default()
        .to_string();
    ResourceKey::Timer(id)
}

fn session_by_name(payload: &serde_json::Value) -> ResourceKey {
    ResourceKey::Session(str_field(payload, "name"))
}

/// The locally stored env file a payload names.
///
/// A separate function from [`session_by_name`] although it reads the same
/// field, because the *field* is not the thing: `agent.env.write` names an env
/// file in `name` and `agent.session.env.apply` names a session in `name`, and
/// one helper that read `name` for both would be right about the spelling and
/// wrong about the resource — the two would share a queue, and a write to an
/// env file would wait behind a mutation of a session that happened to have
/// that name.
/// The session a Sandbox capability payload names.
///
/// Its field is `session_name` (the same spelling process discovery uses), so
/// it cannot share [`session_by_name`] — that reads `name`.
fn sandbox_session_by_name(payload: &serde_json::Value) -> ResourceKey {
    ResourceKey::Session(str_field(payload, "session_name"))
}

fn ai_resource_session_by_id(payload: &serde_json::Value) -> ResourceKey {
    ResourceKey::Session(str_field(payload, "session_id"))
}

async fn reply_skills_json(
    responses: &ResponseSender,
    request_id: String,
    command: &str,
    body: serde_json::Value,
) -> anyhow::Result<()> {
    let mut payload = body;
    if let Some(obj) = payload.as_object_mut() {
        obj.insert("request_id".into(), serde_json::Value::String(request_id));
        obj.insert(
            "command".into(),
            serde_json::Value::String(command.to_string()),
        );
    }
    let response = serde_json::json!({
        "msg_type": "server.agent.command-response",
        "id": uuid::Uuid::new_v4().to_string(),
        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
        "payload": payload,
    });
    responses
        .send(WsMessage::Text(response.to_string()))
        .await?;
    Ok(())
}

async fn reply_mcp_config_json(
    responses: &ResponseSender,
    request_id: String,
    command: &str,
    body: serde_json::Value,
) -> anyhow::Result<()> {
    let mut payload = body;
    if let Some(obj) = payload.as_object_mut() {
        obj.insert("request_id".into(), serde_json::Value::String(request_id));
        obj.insert(
            "command".into(),
            serde_json::Value::String(command.to_string()),
        );
    }
    let response = serde_json::json!({
        "msg_type": "server.agent.command-response",
        "id": uuid::Uuid::new_v4().to_string(),
        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
        "payload": payload,
    });
    responses
        .send(WsMessage::Text(response.to_string()))
        .await?;
    Ok(())
}

/// The managed Workspace a create/delete payload names, as a lane key.
fn workspace_by_name(payload: &serde_json::Value) -> ResourceKey {
    let namespace = payload
        .get("namespace")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("default");
    ResourceKey::Workspace(format!("{namespace}:{}", str_field(payload, "name")))
}

fn workspace_by_id(payload: &serde_json::Value) -> ResourceKey {
    ResourceKey::Workspace(str_field(payload, "workspace_id"))
}

/// Project the manager's observed record into the versioned contract.
fn workspace_descriptor(
    workspace: crate::workspace_manager::AgentWorkspace,
) -> AgentWorkspaceDescriptor {
    AgentWorkspaceDescriptor {
        workspace_id: workspace.workspace_id,
        name: workspace.name,
        namespace: workspace.namespace,
        kind: AgentWorkspaceKind::Managed,
        status: match workspace.status {
            crate::workspace_manager::WorkspaceStatus::Available => AgentWorkspaceStatus::Available,
            crate::workspace_manager::WorkspaceStatus::InUse => AgentWorkspaceStatus::InUse,
            crate::workspace_manager::WorkspaceStatus::Missing => AgentWorkspaceStatus::Missing,
            crate::workspace_manager::WorkspaceStatus::Error => AgentWorkspaceStatus::Error,
        },
        auto_created: workspace.auto_created,
        created_at: workspace.created_at,
        last_used_at: workspace.last_used_at,
        updated_at: workspace.updated_at,
        path: None,
        detail: workspace.detail,
        lower_digests: workspace.lower_digests,
        overlay_storage: workspace.overlay_storage,
        used_bytes: workspace.used_bytes,
        consumers: workspace.consumers,
        mounted: workspace.mounted,
        lease_count: workspace.lease_count,
    }
}

fn env_file_by_name(payload: &serde_json::Value) -> ResourceKey {
    ResourceKey::Env(str_field(payload, "name"))
}

/// Whether a wire is one of the three control messages.
///
/// Control is not an operation (`docs/architecture/protocol.md` § *What is not
/// a Protocol Unit*): nothing offers it, nothing answers it, and every runtime
/// handles it. The route table below cannot carry it — an arm there is a
/// descriptor, and a descriptor is an offer this agent would be making — so the
/// reader reads the category here, beside the constants that name it, rather
/// than adding a column for something that is not a unit.
/// The explicit overload reply for a request refused before admission
/// (`#4433`).
///
/// A brokered command (one carrying the Server's `request_id`) is answered on
/// `server.agent.command-response` — the only shape
/// `server_agent_command_response_v1` correlates — so the pending waiter
/// settles immediately instead of timing out. A direct id-correlated request
/// keeps the reply on its own wire and `id`.
fn overload_message(wire: &str, id: &str, request_id: Option<&str>) -> String {
    refusal_message(
        wire,
        id,
        request_id,
        "overloaded",
        "the connection is at its execution bound; retry after in-flight work completes",
    )
}

fn refusal_message(
    wire: &str,
    id: &str,
    request_id: Option<&str>,
    error: &str,
    message: &str,
) -> String {
    let Some(request_id) = request_id else {
        return serde_json::json!({
            "msg_type": wire,
            "id": id,
            "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
            "payload": {
                "error": error,
                "message": message,
            },
        })
        .to_string();
    };
    serde_json::json!({
        "msg_type": "server.agent.command-response",
        "id": uuid::Uuid::new_v4().to_string(),
        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
        "payload": {
            "request_id": request_id,
            "command": wire,
            // Core broker handlers read `success`/`error` from the payload;
            // extension callers unwrap `result`.
            "success": false,
            "error": error,
            "error_kind": error,
            "message": message,
            "result": {
                "error": error,
                "available": false,
            },
        },
    })
    .to_string()
}

fn is_control(wire: &str) -> bool {
    matches!(
        wire,
        msg_types::CONTROL_HEARTBEAT | msg_types::CONTROL_PING | msg_types::CONTROL_PONG
    )
}

core_routes!(agent, msg, responses;
    "agent.session.list" => "agent.session.list" => 1 => Query => {
                    // The Server's MCP node tools route through here (#565):
                    // `nession_agent_list_sessions` is Agent truth, not the
                    // Server registry, so the Server asks this Agent and
                    // relays the answer. The reply carries the same
                    // `SessionListResponse` shape a direct agent connection
                    // receives.
                    let request_id = str_field(&msg.payload, "request_id");
                    let response = match agent.tmux.list_sessions().await {
                        Ok(mut sessions) => {
                            attach_session_summaries(&agent.session_metadata, &mut sessions).await;
                            serde_json::json!({
                            "msg_type": "server.agent.command-response",
                            "id": uuid::Uuid::new_v4().to_string(),
                            "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                            "payload": {
                                "request_id": request_id,
                                "command": "session.list",
                                "success": true,
                                "sessions": sessions,
                                "stale_agents": [],
                                "error": null,
                            }
                        })
                        },
                        Err(e) => serde_json::json!({
                            "msg_type": "server.agent.command-response",
                            "id": uuid::Uuid::new_v4().to_string(),
                            "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                            "payload": {
                                "request_id": request_id,
                                "command": "session.list",
                                "success": false,
                                "sessions": [],
                                "stale_agents": [],
                                "error": e.to_string(),
                            }
                        }),
                    };
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    "agent.session.create-receipt" => "agent.session.create-receipt" => 1 => Query => {
        use nession_protocol::contracts::session::v1::{validate_session_name, SessionCreateReceiptQuery};
        let request_id = str_field(&msg.payload, "request_id");
        let receipt: anyhow::Result<serde_json::Value> = async {
            let query: SessionCreateReceiptQuery = serde_json::from_value(msg.payload.clone())?;
            validate_session_name(&query.name).map_err(|error| anyhow::anyhow!("{error}"))?;
            let target = agent.tmux.tmux_dep().ops().list_sessions_with_ids_observing().await?
                .into_iter()
                .find(|session| session.name == query.name)
                .ok_or_else(|| anyhow::anyhow!("Session name no longer exists"))?
                .native_id;
            let root = nession_common::paths::agent_sessions_dir()?;
            let agent_id = agent.agent_id.clone();
            let expected_instance = query.instance_id.clone();
            let receipt = tokio::task::spawn_blocking(move || crate::session::create_receipt::read(
                &root, &agent_id, &query.name, &query.command_id, &query.instance_id)).await??;
            anyhow::ensure!(
                agent.tmux.observed_instance_id(&target).await?.as_deref() == Some(expected_instance.as_str()),
                "Session incarnation changed"
            );
            Ok(receipt)
        }.await;
        if let Err(error) = &receipt {
            warn!(%request_id, %error, "Scoped Session create receipt unavailable");
        }
        let response = serde_json::json!({
            "msg_type":"server.agent.command-response","id":uuid::Uuid::new_v4().to_string(),
            "timestamp":chrono::Utc::now().timestamp().unsigned_abs(),
            "payload":{"request_id":request_id,"command":"session.create-receipt",
                "success":receipt.is_ok(),"receipt":receipt.ok()}
        });
        responses.send(WsMessage::Text(response.to_string())).await?;
    }
    "agent.session.create" => "agent.session.create" => 1 => Key(session_by_name(&msg.payload)) => {
                    let payload: ServerSessionCreatePayload =
                        match serde_json::from_value(msg.payload.clone()) {
                            Ok(p) => p,
                            Err(e) => {
                                warn!("Invalid server.session.create payload: {e}");
                                return Ok(());
                            }
                        };
                    let request_id = payload.request_id.clone();
                    let name = payload.name.clone();
                    // Initial metadata is validated before any Session side
                    // effect (#4081), through the one shared contract
                    // validator the update surfaces also use.
                    let initial_metadata = match payload.initial_metadata.as_ref() {
                        Some(metadata) => match metadata.normalized() {
                            Ok(metadata) => Some(metadata),
                            Err(error) => {
                                let response = serde_json::json!({
                                    "msg_type": "server.agent.command-response",
                                    "id": uuid::Uuid::new_v4().to_string(),
                                    "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                                    "payload": {
                                        "request_id": request_id,
                                        "command": "session.create",
                                        "success": false,
                                        "error": format!("invalid: {error}"),
                                        "session_name": null,
                                        "warnings": [],
                                    }
                                });
                                responses.send(WsMessage::Text(response.to_string())).await?;
                                return Ok(());
                            }
                        },
                        None => None,
                    };
                    let initial =
                        initial_metadata
                            .as_ref()
                            .map(|metadata| InitialSessionMetadata {
                                store: agent.session_metadata.as_ref(),
                                metadata,
                            });
                    // #4729: the declared parent is this create's immutable
                    // context. Validate shape and self reference before any
                    // Session side effect; the reference stays opaque and is
                    // never resolved against a name.
                    let declared_parent = match crate::session::parent::validate_declared_parent(
                        payload.parent.as_ref(),
                        &agent.agent_id,
                        &name,
                    ) {
                        Ok(parent) => parent,
                        Err(error) => {
                            let response = serde_json::json!({
                                "msg_type": "server.agent.command-response",
                                "id": uuid::Uuid::new_v4().to_string(),
                                "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                                "payload": {
                                    "request_id": request_id,
                                    "command": "session.create",
                                    "success": false,
                                    "error": format!("invalid: {error}"),
                                    "session_name": null,
                                    "warnings": [],
                                    "parent": null,
                                }
                            });
                            responses.send(WsMessage::Text(response.to_string())).await?;
                            return Ok(());
                        }
                    };
                    // A caller that only knows resolved snapshots still gets
                    // the one binding model: the refs are read from the
                    // snapshots, not invented.
                    let profiles = if payload.binding_profiles.is_empty() {
                        profiles_from_snapshots(&payload.env_snapshots, "create")
                    } else {
                        payload.binding_profiles.clone()
                    };

                    info!(
                        "Server requested session create: name={}, width={}, height={}, env_files={}",
                        name,
                        payload.width,
                        payload.height,
                        payload.env_snapshots.len()
                    );

                    if profiles.len() != payload.env_snapshots.len() {
                        let response = serde_json::json!({
                            "msg_type": "server.agent.command-response",
                            "id": uuid::Uuid::new_v4().to_string(),
                            "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                            "payload": {
                                "request_id": request_id,
                                "command": "session.create",
                                "success": false,
                                "error": "binding profiles and env snapshots must have the same length",
                                "session_name": null,
                                "warnings": [],
                            }
                        });
                        responses.send(WsMessage::Text(response.to_string())).await?;
                        return Ok(());
                    }

                    // The Server states the release-selected width (#2487);
                    // an older Server that omits it gets the product default
                    // rather than the legacy 80-column placeholder. This
                    // path cannot see the Agent's own config, and the Server
                    // is authoritative for new Sessions in a central
                    // deployment.
                    let terminal_cols = payload
                        .terminal_cols
                        .unwrap_or(nession_common::config::DEFAULT_TERMINAL_COLS);
                    // A relayed create may name its starting directory — the
                    // field is on the shared contract and the direct path has
                    // always honoured it. Ignoring it here silently created the
                    // Session in the Agent default instead (#845 acceptance).
                    let initial_working_dir = match payload
                        .working_dir
                        .as_deref()
                        .map(SessionManager::validate_initial_working_dir)
                        .transpose()
                    {
                        Ok(Some(path)) => path,
                        Ok(None) => agent.default_working_dir.clone(),
                        Err(error) => {
                            let response = serde_json::json!({
                                "msg_type": "server.agent.command-response",
                                "id": uuid::Uuid::new_v4().to_string(),
                                "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                                "payload": {
                                    "request_id": request_id,
                                    "command": "session.create",
                                    "success": false,
                                    "error": error.to_string(),
                                    "session_name": null,
                                    "warnings": [],
                                }
                            });
                            responses.send(WsMessage::Text(response.to_string())).await?;
                            return Ok(());
                        }
                    };
                    // Managed EROFS creation (#3062): the Server pinned and
                    // authorized every image, so the Agent prepares its own
                    // cache and composition before any tmux resource exists.
                    // The field was declared on this Server-relayed payload but
                    // this arm used to ignore it, silently creating a Native
                    // Session and letting the Server mark a Managed context
                    // ready (#4761 forwarding-chain review). A missing runtime
                    // or cache refuses the create; there is no Native fallback.
                    // Preparation runs after the non-resource validations above
                    // so a refused request never allocates a workspace.
                    let managed = match payload.managed.as_ref() {
                        Some(images) => {
                            if payload.sandbox.is_some() {
                                let response = serde_json::json!({
                                    "msg_type": "server.agent.command-response",
                                    "id": uuid::Uuid::new_v4().to_string(),
                                    "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                                    "payload": {
                                        "request_id": request_id,
                                        "command": "session.create",
                                        "success": false,
                                        "error": "a Managed create carries its own sandbox composition",
                                        "session_name": null,
                                        "warnings": [],
                                    }
                                });
                                responses.send(WsMessage::Text(response.to_string())).await?;
                                return Ok(());
                            }
                            let Some(runtime) = agent.tmux.sandbox_runtime().cloned() else {
                                let response = serde_json::json!({
                                    "msg_type": "server.agent.command-response",
                                    "id": uuid::Uuid::new_v4().to_string(),
                                    "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                                    "payload": {
                                        "request_id": request_id,
                                        "command": "session.create",
                                        "success": false,
                                        "error": "this Agent has no Sandbox runtime configured; refusing Managed creation",
                                        "session_name": null,
                                        "warnings": [],
                                    }
                                });
                                responses.send(WsMessage::Text(response.to_string())).await?;
                                return Ok(());
                            };
                            let Some(cache) = runtime.erofs_cache() else {
                                let response = serde_json::json!({
                                    "msg_type": "server.agent.command-response",
                                    "id": uuid::Uuid::new_v4().to_string(),
                                    "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                                    "payload": {
                                        "request_id": request_id,
                                        "command": "session.create",
                                        "success": false,
                                        "error": "this Agent has no EROFS cache configured; refusing Managed creation",
                                        "session_name": null,
                                        "warnings": [],
                                    }
                                });
                                responses.send(WsMessage::Text(response.to_string())).await?;
                                return Ok(());
                            };
                            match crate::managed_session::prepare_with_registry(
                                &cache,
                                &images.images,
                                agent.tmux.server_url(),
                                agent.tmux.server_auth_token(),
                                runtime.settings().state_dir.as_path(),
                                &runtime.erofs_registry(),
                                runtime.erofs_server_ca_path().as_deref(),
                                &runtime.source_fetcher(),
                            )
                            .await
                            {
                                Ok(prepared) => Some(prepared),
                                Err(error) => {
                                    let response = serde_json::json!({
                                        "msg_type": "server.agent.command-response",
                                        "id": uuid::Uuid::new_v4().to_string(),
                                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                                        "payload": {
                                            "request_id": request_id,
                                            "command": "session.create",
                                            "success": false,
                                            "error": error.to_string(),
                                            "session_name": null,
                                            "warnings": [],
                                        }
                                    });
                                    responses.send(WsMessage::Text(response.to_string())).await?;
                                    return Ok(());
                                }
                            }
                        }
                        None => None,
                    };
                    let revision = payload
                        .binding_revision
                        .unwrap_or(if profiles.is_empty() { 0 } else { 1 });
                    let outcome = if let Some(prepared) = managed.as_ref() {
                        agent
                            .tmux
                            .create_session_managed(
                                &name,
                                terminal_cols,
                                payload.height,
                                prepared.workspace.to_string_lossy().as_ref(),
                                crate::managed_session::MANAGED_WORKING_DIR,
                                Some(SessionBindingInput {
                                    revision,
                                    profiles: &profiles,
                                    snapshots: &payload.env_snapshots,
                                }),
                                &prepared.policy,
                                initial.as_ref(),
                                declared_parent.as_ref(),
                            )
                            .await
                    } else {
                        agent
                            .tmux
                            .create_session_with_options(
                                &name,
                                terminal_cols,
                                payload.height,
                                &initial_working_dir,
                                Some(SessionBindingInput {
                                    revision,
                                    profiles: &profiles,
                                    snapshots: &payload.env_snapshots,
                                }),
                                payload.sandbox.as_ref(),
                                initial.as_ref(),
                                declared_parent.as_ref(),
                            )
                            .await
                    };
                    let (
                        success,
                        error,
                        session_name,
                        mut warnings,
                        sandbox_report,
                        instance_id,
                        metadata,
                        parent,
                        workspace,
                    ) = match outcome {
                        Ok(outcome) => {
                            if let Some(inst) = outcome.instance_id.as_deref() {
                                let producer = crate::session::events::SessionEventProducer::new(
                                    Arc::clone(&agent.event_outbox),
                                );
                                let now_ms = chrono::Utc::now().timestamp_millis();
                                let created_id = producer.observe_session_created(
                                    &name,
                                    inst,
                                    None,
                                    None,
                                    now_ms,
                                );
                                let _ = producer.emit_session_started(
                                    &name,
                                    inst,
                                    None,
                                    None,
                                    created_id.as_deref(),
                                    now_ms,
                                );
                            }
                            if let Some(publish) = agent.session_publish_handle() {
                                if let Err(e) = crate::sync::session_watcher::publish_session_snapshot(
                                    &publish,
                                    agent.tmux.as_ref(),
                                    &name,
                                )
                                .await
                                {
                                    warn!(
                                        "Could not publish workload hint for new session {name}: {e:#}"
                                    );
                                }
                            }
                            (
                                true,
                                None,
                                Some(name.clone()),
                                outcome.warnings,
                                outcome.sandbox,
                                outcome.instance_id,
                                outcome.metadata,
                                outcome.parent,
                                managed
                                    .as_ref()
                                    .map(|prepared| prepared.workspace.display().to_string()),
                            )
                        }
                        Err(e) => {
                            // A failed managed create leaves no Session; the
                            // prepared workspace is this attempt's and is
                            // removed. Shared cache bytes are untouched.
                            if let Some(prepared) = managed.as_ref() {
                                let _ = std::fs::remove_dir_all(&prepared.workspace);
                            }
                            let attempt_id = uuid::Uuid::new_v4().to_string();
                            let err_text = format!("{e:#}");
                            let producer = crate::session::events::SessionEventProducer::new(
                                Arc::clone(&agent.event_outbox),
                            );
                            let _ = producer.observe_session_creation_failed(
                                &name,
                                &attempt_id,
                                &err_text,
                                chrono::Utc::now().timestamp_millis(),
                            );
                            (
                                false,
                                Some(err_text),
                                None,
                                Vec::new(),
                                None,
                                None,
                                None,
                                None,
                                None,
                            )
                        }
                    };

                    // #4073: creation-time preparation for the Session that now
                    // exists, including Project-created ones whose environment
                    // binding was just applied. Failure is a warning; the
                    // capability's enter-time check re-resolves and refuses
                    // before it would launch into an unverified trust dialog.
                    if success {
                        if let (Some(hook), Some(name)) =
                            (agent.session_created.as_ref(), session_name.as_deref())
                        {
                            if let Some(warning) =
                                hook.session_created(&agent.agent_id, name).await
                            {
                                warnings.push(warning);
                            }
                        }
                    }

                    let acknowledgement = serde_json::json!({
                        "request_id": request_id,
                        "command": "session.create",
                        "success": success,
                        "error": error,
                        "session_name": session_name,
                        "warnings": warnings,
                        "sandbox": sandbox_report,
                        "workspace": workspace,
                        "instance_id": instance_id,
                        "metadata": metadata,
                        "parent": parent,
                    });
                    if success && payload.persist_receipt {
                        let root = nession_common::paths::agent_sessions_dir()?;
                        let agent_id = agent.agent_id.clone();
                        let receipt = acknowledgement.clone();
                        // A lost acknowledgement can be recovered only after this
                        // immutable receipt is durable. Never send success on a failed write.
                        tokio::task::spawn_blocking(move || crate::session::create_receipt::persist(
                            &root, &agent_id, &receipt)).await??;
                    }
                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": acknowledgement,
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    "agent.env.list" => "agent.env.list" => 1 => Query => {
                    let request_id = str_field(&msg.payload, "request_id");
                    let files = agent
                        .env_store
                        .list(&agent.agent_id)
                        .await
                        .unwrap_or_default();
                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": {
                            "request_id": request_id,
                            "command": "env.list",
                            "success": true,
                            "files": files,
                        }
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    "agent.env.get" => "agent.env.get" => 1 => Query => {
                    let request_id = str_field(&msg.payload, "request_id");
                    let name = str_field(&msg.payload, "name");
                    let (success, content, error) = match agent.env_store.read(&name).await {
                        Ok(c) => (true, Some(c), None),
                        Err(e) => (false, None, Some(e.to_string())),
                    };
                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": {
                            "request_id": request_id,
                            "command": "env.get",
                            "success": success,
                            "content": content,
                            "error": error,
                        }
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    "agent.env.write" => "agent.env.write" => 1 => Key(env_file_by_name(&msg.payload)) => {
                    let request_id = str_field(&msg.payload, "request_id");
                    let name = str_field(&msg.payload, "name");
                    let content = str_field(&msg.payload, "content");
                    let overwrite = msg
                        .payload
                        .get("overwrite")
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(false);
                    let (success, exists, error) =
                        match agent.env_store.write(&name, &content, overwrite).await {
                            Ok(true) => (true, false, None),
                            Ok(false) => (false, true, None),
                            Err(e) => (false, false, Some(e.to_string())),
                        };
                    let warnings = nession_common::env_file::parse_env(&content).warnings;
                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": {
                            "request_id": request_id,
                            "command": "env.write",
                            "success": success,
                            "exists": exists,
                            "error": error,
                            "warnings": warnings,
                        }
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    "agent.env.delete" => "agent.env.delete" => 1 => Key(env_file_by_name(&msg.payload)) => {
                    let request_id = str_field(&msg.payload, "request_id");
                    let name = str_field(&msg.payload, "name");
                    let (success, error) = match agent.env_store.delete(&name).await {
                        Ok(()) => (true, None),
                        Err(e) => (false, Some(e.to_string())),
                    };
                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": {
                            "request_id": request_id,
                            "command": "env.delete",
                            "success": success,
                            "error": error,
                        }
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    "agent.timer.apply" => "agent.timer.apply" => 1 => Key(timer_by_id(&msg.payload)) => {
                    let request_id = str_field(&msg.payload, "request_id");
                    let reply = match serde_json::from_value::<
                        nession_protocol::contracts::timer::v1::AgentTimerApplyPayload,
                    >(msg.payload.clone())
                    {
                        Ok(payload) => {
                            let desired_ref = payload.desired.clone();
                            let tomb_id = payload.tombstone.as_ref().map(|t| t.timer_id.clone());
                            let res = agent.timer_store.apply(payload);
                            if res.accepted && !res.stale_ignored {
                                agent.timer_run_manager.sync_desired_and_tombstone(
                                    desired_ref.as_ref(),
                                    tomb_id.as_deref(),
                                );
                            }
                            res
                        }
                        Err(e) => nession_protocol::contracts::timer::v1::AgentTimerApplyResponsePayload {
                            accepted: false,
                            observed: None,
                            stale_ignored: false,
                            error: Some(format!("malformed agent.timer.apply payload: {e}")),
                        },
                    };
                    let mut body = serde_json::to_value(&reply).unwrap_or_default();
                    if let Some(obj) = body.as_object_mut() {
                        obj.insert("request_id".into(), serde_json::Value::String(request_id));
                        obj.insert("command".into(), serde_json::Value::String("timer.apply".into()));
                    }
                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": body,
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    "agent.timer.reconcile" => "agent.timer.reconcile" => 1 => Query => {
                    let request_id = str_field(&msg.payload, "request_id");
                    let reply = match serde_json::from_value::<
                        nession_protocol::contracts::timer::v1::AgentTimerReconcilePayload,
                    >(msg.payload.clone())
                    {
                        Ok(payload) => {
                            let desired_items = payload.desired.clone();
                            let tomb_ids: Vec<String> = payload
                                .tombstones
                                .iter()
                                .map(|t| t.timer_id.clone())
                                .collect();
                            let res = agent.timer_store.reconcile(payload);
                            if res.success {
                                for tid in &tomb_ids {
                                    agent.timer_run_manager.revoke_lease(tid);
                                }
                                for item in &desired_items {
                                    agent.timer_run_manager.sync_desired_and_tombstone(Some(item), None);
                                }
                            }
                            res
                        }
                        Err(e) => nession_protocol::contracts::timer::v1::AgentTimerReconcileResponsePayload {
                            success: false,
                            observed: Vec::new(),
                            error: Some(format!("malformed agent.timer.reconcile payload: {e}")),
                        },
                    };
                    let mut body = serde_json::to_value(&reply).unwrap_or_default();
                    if let Some(obj) = body.as_object_mut() {
                        obj.insert("request_id".into(), serde_json::Value::String(request_id));
                        obj.insert("command".into(), serde_json::Value::String("timer.reconcile".into()));
                    }
                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": body,
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    "agent.timer.status" => "agent.timer.status" => 1 => Query => {
                    let request_id = str_field(&msg.payload, "request_id");
                    let reply = match serde_json::from_value::<
                        nession_protocol::contracts::timer::v1::AgentTimerStatusPayload,
                    >(msg.payload.clone())
                    {
                        Ok(payload) => {
                            let mut st = agent.timer_store.status(payload.timer_id.as_deref());
                            st.executors = agent.timer_run_manager.executors().descriptors();
                            st
                        }
                        Err(e) => nession_protocol::contracts::timer::v1::AgentTimerStatusResponsePayload {
                            success: false,
                            active_provider: None,
                            entries: Vec::new(),
                            error: Some(format!("malformed agent.timer.status payload: {e}")),
                            providers: Vec::new(),
                            executors: Vec::new(),
                        },
                    };
                    let mut body = serde_json::to_value(&reply).unwrap_or_default();
                    if let Some(obj) = body.as_object_mut() {
                        obj.insert("request_id".into(), serde_json::Value::String(request_id));
                        obj.insert("command".into(), serde_json::Value::String("timer.status".into()));
                    }
                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": body,
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    "agent.timer.executors" => "agent.timer.executors" => 1 => Query => {
                    let request_id = str_field(&msg.payload, "request_id");
                    let reply = nession_protocol::contracts::timer::v1::AgentTimerExecutorsResponsePayload {
                        success: true,
                        executors: agent.timer_run_manager.executors().descriptors(),
                        error: None,
                    };
                    let mut body = serde_json::to_value(&reply).unwrap_or_default();
                    if let Some(obj) = body.as_object_mut() {
                        obj.insert("request_id".into(), serde_json::Value::String(request_id));
                        obj.insert("command".into(), serde_json::Value::String("timer.executors".into()));
                    }
                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": body,
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    "agent.timer.run-now" => "agent.timer.run-now" => 1 => Key(timer_by_id(&msg.payload)) => {
                    let request_id = str_field(&msg.payload, "request_id");
                    let reply = match serde_json::from_value::<
                        nession_protocol::contracts::timer::v1::AgentTimerRunNowPayload,
                    >(msg.payload.clone())
                    {
                        Ok(payload) => {
                            let now_ms = chrono::Utc::now().timestamp_millis();
                            agent.timer_run_manager.dispatch_manual(payload, now_ms).await
                        }
                        Err(e) => nession_protocol::contracts::timer::v1::AgentTimerRunNowResponsePayload {
                            accepted: false,
                            run: None,
                            error: Some(format!("malformed agent.timer.run-now payload: {e}")),
                        },
                    };
                    let mut body = serde_json::to_value(&reply).unwrap_or_default();
                    if let Some(obj) = body.as_object_mut() {
                        obj.insert("request_id".into(), serde_json::Value::String(request_id));
                        obj.insert("command".into(), serde_json::Value::String("timer.run-now".into()));
                    }
                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": body,
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    "agent.timer.cancel-run" => "agent.timer.cancel-run" => 1 => Key(timer_by_id(&msg.payload)) => {
                    let request_id = str_field(&msg.payload, "request_id");
                    let reply = match serde_json::from_value::<
                        nession_protocol::contracts::timer::v1::AgentTimerCancelRunPayload,
                    >(msg.payload.clone())
                    {
                        Ok(payload) => {
                            let now_ms = chrono::Utc::now().timestamp_millis();
                            agent
                                .timer_run_manager
                                .cancel_run(&payload.timer_id, &payload.run_id, now_ms)
                                .await
                        }
                        Err(e) => nession_protocol::contracts::timer::v1::AgentTimerCancelRunResponsePayload {
                            accepted: false,
                            run: None,
                            error: Some(format!("malformed agent.timer.cancel-run payload: {e}")),
                        },
                    };
                    let mut body = serde_json::to_value(&reply).unwrap_or_default();
                    if let Some(obj) = body.as_object_mut() {
                        obj.insert("request_id".into(), serde_json::Value::String(request_id));
                        obj.insert("command".into(), serde_json::Value::String("timer.cancel-run".into()));
                    }
                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": body,
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    "agent.timer.keep-session" => "agent.timer.keep-session" => 1 => Key(timer_by_id(&msg.payload)) => {
                    let request_id = str_field(&msg.payload, "request_id");
                    let reply = match serde_json::from_value::<
                        nession_protocol::contracts::timer::v1::AgentTimerKeepSessionPayload,
                    >(msg.payload.clone())
                    {
                        Ok(payload) => {
                            let now_ms = chrono::Utc::now().timestamp_millis();
                            agent
                                .timer_run_manager
                                .keep_session(&payload.timer_id, &payload.run_id, now_ms)
                                .await
                        }
                        Err(e) => nession_protocol::contracts::timer::v1::AgentTimerKeepSessionResponsePayload {
                            accepted: false,
                            run: None,
                            error: Some(format!("malformed agent.timer.keep-session payload: {e}")),
                        },
                    };
                    let mut body = serde_json::to_value(&reply).unwrap_or_default();
                    if let Some(obj) = body.as_object_mut() {
                        obj.insert("request_id".into(), serde_json::Value::String(request_id));
                        obj.insert("command".into(), serde_json::Value::String("timer.keep-session".into()));
                    }
                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": body,
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    "agent.timer.run-timeline" => "agent.timer.run-timeline" => 1 => Query => {
                    let request_id = str_field(&msg.payload, "request_id");
                    let reply = match serde_json::from_value::<
                        nession_protocol::contracts::timer::v1::AgentTimerRunTimelinePayload,
                    >(msg.payload.clone())
                    {
                        Ok(payload) => agent
                            .timer_run_manager
                            .run_timeline(&payload.timer_id, &payload.run_id),
                        Err(e) => nession_protocol::contracts::timer::v1::AgentTimerRunTimelineResponsePayload {
                            available: false,
                            unavailable_reason: None,
                            events: Vec::new(),
                            truncated: false,
                            quiet_terminal_count: None,
                            error: Some(format!("malformed agent.timer.run-timeline payload: {e}")),
                        },
                    };
                    let mut body = serde_json::to_value(&reply).unwrap_or_default();
                    if let Some(obj) = body.as_object_mut() {
                        obj.insert("request_id".into(), serde_json::Value::String(request_id));
                        obj.insert("command".into(), serde_json::Value::String("timer.run-timeline".into()));
                    }
                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": body,
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    "agent.timer.run-log" => "agent.timer.run-log" => 1 => Query => {
                    let request_id = str_field(&msg.payload, "request_id");
                    let reply = match serde_json::from_value::<
                        nession_protocol::contracts::timer::v1::AgentTimerRunLogPayload,
                    >(msg.payload.clone())
                    {
                        Ok(payload) => agent.timer_run_manager.run_log(&payload),
                        Err(e) => nession_protocol::contracts::timer::v1::AgentTimerRunLogResponsePayload {
                            available: false,
                            unavailable_reason: None,
                            chunks: Vec::new(),
                            next_offset: 0,
                            has_more: false,
                            truncated: false,
                            error: Some(format!("malformed agent.timer.run-log payload: {e}")),
                        },
                    };
                    let mut body = serde_json::to_value(&reply).unwrap_or_default();
                    if let Some(obj) = body.as_object_mut() {
                        obj.insert("request_id".into(), serde_json::Value::String(request_id));
                        obj.insert("command".into(), serde_json::Value::String("timer.run-log".into()));
                    }
                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": body,
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    "agent.telemetry.apply" => "agent.telemetry.apply" => 1 => Inline => {
                    let request_id = str_field(&msg.payload, "request_id");
                    let reply = match serde_json::from_value::<
                        nession_protocol::contracts::telemetry::v1::AgentTelemetryApplyPayload,
                    >(msg.payload.clone())
                    {
                        Ok(payload) => agent.telemetry_controller.apply(payload).await,
                        Err(e) => nession_protocol::contracts::telemetry::v1::AgentTelemetryApplyResponsePayload {
                            ok: false,
                            applied_revision: agent.telemetry_controller.telemetry().applied_revision(),
                            plan_generation: agent.telemetry_controller.telemetry().preview().generation,
                            enabled: agent.telemetry_controller.telemetry().is_enabled(),
                            error: Some(format!("malformed agent.telemetry.apply payload: {e}")),
                            error_kind: Some("invalid".to_owned()),
                        },
                    };
                    let mut body = serde_json::to_value(&reply).unwrap_or_default();
                    if let Some(obj) = body.as_object_mut() {
                        obj.insert("request_id".into(), serde_json::Value::String(request_id));
                        obj.insert("command".into(), serde_json::Value::String("telemetry.apply".into()));
                    }
                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": body,
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    "agent.telemetry.snapshot" => "agent.telemetry.snapshot" => 1 => Query => {
                    let request_id = str_field(&msg.payload, "request_id");
                    let reply = agent.telemetry_controller.snapshot();
                    let mut body = serde_json::to_value(&reply).unwrap_or_default();
                    if let Some(obj) = body.as_object_mut() {
                        obj.insert("request_id".into(), serde_json::Value::String(request_id));
                        obj.insert("command".into(), serde_json::Value::String("telemetry.snapshot".into()));
                    }
                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": body,
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    "agent.telemetry.status" => "agent.telemetry.status" => 1 => Query => {
                    let request_id = str_field(&msg.payload, "request_id");
                    let reply = agent.telemetry_controller.status();
                    let mut body = serde_json::to_value(&reply).unwrap_or_default();
                    if let Some(obj) = body.as_object_mut() {
                        obj.insert("request_id".into(), serde_json::Value::String(request_id));
                        obj.insert("command".into(), serde_json::Value::String("telemetry.status".into()));
                    }
                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": body,
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    "agent.memory.status" => "agent.memory.status" => 1 => Query => {
                    let request_id = str_field(&msg.payload, "request_id");
                    let reply = agent.memory_runtime.status();
                    send_extension_command_reply(
                        responses,
                        request_id,
                        nession_protocol::contracts::memory::v1::AGENT_MEMORY_STATUS_WIRE,
                        reply,
                    )
                    .await?;
    }
    "agent.memory.sync" => "agent.memory.sync" => 1 => Key(ResourceKey::Memory) => {
                    let request_id = str_field(&msg.payload, "request_id");
                    match serde_json::from_value::<
                        nession_protocol::contracts::memory::v1::AgentMemorySyncPayload,
                    >(msg.payload.clone())
                    {
                        Ok(payload) => {
                            let reply = agent.memory_runtime.sync(payload).await;
                            send_extension_command_reply(
                                responses,
                                request_id,
                                nession_protocol::contracts::memory::v1::AGENT_MEMORY_SYNC_WIRE,
                                reply,
                            )
                            .await?;
                        }
                        Err(e) => {
                            send_extension_command_reply(
                                responses,
                                request_id,
                                nession_protocol::contracts::memory::v1::AGENT_MEMORY_SYNC_WIRE,
                                nession_protocol::encode_extension_error_result(format!(
                                    "malformed agent.memory.sync payload: {e}"
                                )),
                            )
                            .await?;
                        }
                    }
    }
    "agent.memory.search" => "agent.memory.search" => 1 => Query => {
                    let request_id = str_field(&msg.payload, "request_id");
                    match serde_json::from_value::<
                        nession_protocol::contracts::memory::v1::AgentMemorySearchPayload,
                    >(msg.payload.clone())
                    {
                        Ok(payload) => {
                            let reply = agent.memory_runtime.search(payload).await;
                            send_extension_command_reply(
                                responses,
                                request_id,
                                nession_protocol::contracts::memory::v1::AGENT_MEMORY_SEARCH_WIRE,
                                reply,
                            )
                            .await?;
                        }
                        Err(e) => {
                            send_extension_command_reply(
                                responses,
                                request_id,
                                nession_protocol::contracts::memory::v1::AGENT_MEMORY_SEARCH_WIRE,
                                nession_protocol::encode_extension_error_result(format!(
                                    "malformed agent.memory.search payload: {e}"
                                )),
                            )
                            .await?;
                        }
                    }
    }
    "agent.memory.retrieve" => "agent.memory.retrieve" => 1 => Query => {
                    let request_id = str_field(&msg.payload, "request_id");
                    match serde_json::from_value::<
                        nession_protocol::contracts::memory::v1::AgentMemoryRetrievePayload,
                    >(msg.payload.clone())
                    {
                        Ok(payload) => {
                            let reply = agent.memory_runtime.retrieve(payload).await;
                            send_extension_command_reply(
                                responses,
                                request_id,
                                nession_protocol::contracts::memory::v1::AGENT_MEMORY_RETRIEVE_WIRE,
                                reply,
                            )
                            .await?;
                        }
                        Err(e) => {
                            send_extension_command_reply(
                                responses,
                                request_id,
                                nession_protocol::contracts::memory::v1::AGENT_MEMORY_RETRIEVE_WIRE,
                                nession_protocol::encode_extension_error_result(format!(
                                    "malformed agent.memory.retrieve payload: {e}"
                                )),
                            )
                            .await?;
                        }
                    }
    }
    "agent.memory.record.stage" => "agent.memory.record.stage" => 1 => Key(ResourceKey::Memory) => {
                    let request_id = str_field(&msg.payload, "request_id");
                    match serde_json::from_value::<
                        nession_protocol::contracts::memory::v1::AgentMemoryRecordStagePayload,
                    >(msg.payload.clone())
                    {
                        Ok(payload) => {
                            let reply = agent.memory_runtime.stage_record(payload).await;
                            send_extension_command_reply(
                                responses,
                                request_id,
                                nession_protocol::contracts::memory::v1::AGENT_MEMORY_RECORD_STAGE_WIRE,
                                reply,
                            )
                            .await?;
                        }
                        Err(e) => {
                            send_extension_command_reply(
                                responses,
                                request_id,
                                nession_protocol::contracts::memory::v1::AGENT_MEMORY_RECORD_STAGE_WIRE,
                                nession_protocol::encode_extension_error_result(format!(
                                    "malformed agent.memory.record.stage payload: {e}"
                                )),
                            )
                            .await?;
                        }
                    }
    }
    "agent.memory.record.promote" => "agent.memory.record.promote" => 1 => Key(ResourceKey::Memory) => {
                    let request_id = str_field(&msg.payload, "request_id");
                    match serde_json::from_value::<
                        nession_protocol::contracts::memory::v1::AgentMemoryRecordPromotePayload,
                    >(msg.payload.clone())
                    {
                        Ok(payload) => {
                            let reply = agent.memory_runtime.promote_record(payload).await;
                            send_extension_command_reply(
                                responses,
                                request_id,
                                nession_protocol::contracts::memory::v1::AGENT_MEMORY_RECORD_PROMOTE_WIRE,
                                reply,
                            )
                            .await?;
                        }
                        Err(e) => {
                            send_extension_command_reply(
                                responses,
                                request_id,
                                nession_protocol::contracts::memory::v1::AGENT_MEMORY_RECORD_PROMOTE_WIRE,
                                nession_protocol::encode_extension_error_result(format!(
                                    "malformed agent.memory.record.promote payload: {e}"
                                )),
                            )
                            .await?;
                        }
                    }
    }
    "agent.memory.record.resolve" => "agent.memory.record.resolve" => 1 => Key(ResourceKey::Memory) => {
                    let request_id = str_field(&msg.payload, "request_id");
                    match serde_json::from_value::<
                        nession_protocol::contracts::memory::v1::AgentMemoryRecordResolvePayload,
                    >(msg.payload.clone())
                    {
                        Ok(payload) => {
                            let reply = agent.memory_runtime.resolve_record(payload).await;
                            send_extension_command_reply(
                                responses,
                                request_id,
                                nession_protocol::contracts::memory::v1::AGENT_MEMORY_RECORD_RESOLVE_WIRE,
                                reply,
                            )
                            .await?;
                        }
                        Err(e) => {
                            send_extension_command_reply(
                                responses,
                                request_id,
                                nession_protocol::contracts::memory::v1::AGENT_MEMORY_RECORD_RESOLVE_WIRE,
                                nession_protocol::encode_extension_error_result(format!(
                                    "malformed agent.memory.record.resolve payload: {e}"
                                )),
                            )
                            .await?;
                        }
                    }
    }
    "agent.memory.record.retract" => "agent.memory.record.retract" => 1 => Key(ResourceKey::Memory) => {
                    let request_id = str_field(&msg.payload, "request_id");
                    match serde_json::from_value::<
                        nession_protocol::contracts::memory::v1::AgentMemoryRecordRetractPayload,
                    >(msg.payload.clone())
                    {
                        Ok(payload) => {
                            let reply = agent.memory_runtime.retract_record(payload).await;
                            send_extension_command_reply(
                                responses,
                                request_id,
                                nession_protocol::contracts::memory::v1::AGENT_MEMORY_RECORD_RETRACT_WIRE,
                                reply,
                            )
                            .await?;
                        }
                        Err(e) => {
                            send_extension_command_reply(
                                responses,
                                request_id,
                                nession_protocol::contracts::memory::v1::AGENT_MEMORY_RECORD_RETRACT_WIRE,
                                nession_protocol::encode_extension_error_result(format!(
                                    "malformed agent.memory.record.retract payload: {e}"
                                )),
                            )
                            .await?;
                        }
                    }
    }
    "agent.session.env.binding.set" => "agent.session.env.binding.set" => 1 => Key(session_by_name(&msg.payload)) => {
                    let payload: ServerSessionEnvBindingSetPayload =
                        match serde_json::from_value(msg.payload.clone()) {
                            Ok(p) => p,
                            Err(e) => {
                                warn!("Invalid server.session.env.binding.set payload: {e}");
                                return Ok(());
                            }
                        };
                    // The two lists are one ordered selection seen from two
                    // sides; a length mismatch means the Server and Agent would
                    // disagree about which profile each snapshot belongs to.
                    if payload.profiles.len() != payload.snapshots.len() {
                        let response = serde_json::json!({
                            "msg_type": "server.agent.command-response",
                            "id": uuid::Uuid::new_v4().to_string(),
                            "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                            "payload": {
                                "request_id": payload.request_id,
                                "command": "session.env.binding.set",
                                "success": false,
                                "error": "binding profiles and snapshots must have the same length",
                            }
                        });
                        responses.send(WsMessage::Text(response.to_string())).await?;
                        return Ok(());
                    }
                    let outcome = agent
                        .tmux
                        .env()
                        .apply_binding(
                            &payload.name,
                            payload.revision,
                            &payload.profiles,
                            &payload.snapshots,
                        )
                        .await;
                    let (success, error, warnings, observed) = match outcome {
                        Ok(outcome) => (true, None, outcome.warnings, Some(outcome.observed)),
                        Err(e) => (
                            false,
                            Some(format!("{e:#}")),
                            Vec::new(),
                            agent.tmux.env().observe(&payload.name).await,
                        ),
                    };
                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": {
                            "request_id": payload.request_id,
                            "command": "session.env.binding.set",
                            "success": success,
                            "error": error,
                            "warnings": warnings,
                            "observed": observed,
                        }
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    "agent.session.env.binding.get" => "agent.session.env.binding.get" => 1 => Query => {
                    let payload: ServerSessionEnvBindingGetPayload =
                        match serde_json::from_value(msg.payload.clone()) {
                            Ok(p) => p,
                            Err(e) => {
                                warn!("Invalid server.session.env.binding.get payload: {e}");
                                return Ok(());
                            }
                        };
                    let observed = agent.tmux.env().observe(&payload.name).await;
                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": {
                            "request_id": payload.request_id,
                            "command": "session.env.binding.get",
                            "success": true,
                            "error": null,
                            "observed": observed,
                        }
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    "agent.session.env.effective.get" => "agent.session.env.effective.get" => 1 => Query => {
                    let payload: ServerSessionEnvEffectiveGetPayload =
                        match serde_json::from_value(msg.payload.clone()) {
                            Ok(p) => p,
                            Err(e) => {
                                warn!("Invalid server.session.env.effective.get payload: {e}");
                                return Ok(());
                            }
                        };
                    let effective = agent
                        .tmux
                        .env()
                        .observe_effective(&payload.name, payload.include_values)
                        .await;
                    let response = AgentSessionEnvEffectiveGetResponsePayload {
                        request_id: payload.request_id,
                        effective: Some(effective),
                        error: None,
                    };
                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": {
                            "request_id": response.request_id,
                            "command": "session.env.effective.get",
                            "success": true,
                            "error": null,
                            "effective": response.effective,
                        }
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    "agent.session.kill" => "agent.session.kill" => 1 => Key(session_by_name(&msg.payload)) => {
                    let request_id = msg
                        .payload
                        .get("request_id")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let name = msg
                        .payload
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    // #4302: the optional incarnation precondition the Server
                    // forwards for a guarded (AI/MCP) kill. Absent preserves
                    // the legacy name-addressed command exactly.
                    let expected = msg
                        .payload
                        .get("expected_instance_id")
                        .and_then(|v| v.as_str());

                    info!("Server requested session kill: name={}", name);

                    let kill_producer = crate::session::events::SessionEventProducer::new(
                        Arc::clone(&agent.event_outbox),
                    );
                    let kill_instance_id = expected.map(str::to_string);
                    if let Some(ref inst) = kill_instance_id {
                        let _ = kill_producer.observe_session_terminating(
                            &name,
                            inst,
                            None,
                            None,
                            Some("session_kill_requested"),
                            chrono::Utc::now().timestamp_millis(),
                        );
                    }

                    let (success, error, error_kind) =
                        if matches!(
                            nession_protocol::contracts::session::v1::decode_session_id(&name),
                            Ok(nession_protocol::contracts::session::v1::DecodedSessionId::Scoped(_))
                        ) {
                            // A scoped id names a verified external server and
                            // incarnation (#4601). Resolve and fence it through
                            // the admitted registry; never fall back to the
                            // primary server. A destructive external kill
                            // requires the caller's explicit incarnation
                            // precondition.
                            #[cfg(unix)]
                            {
                                match (agent.discovery.as_ref(), expected) {
                                    (None, _) => (
                                        false,
                                        Some(
                                            "scoped Session commands are unavailable because                                              discovery is disabled"
                                                .to_string(),
                                        ),
                                        Some("unavailable".to_string()),
                                    ),
                                    (Some(_), None) => (
                                        false,
                                        Some(
                                            "an externally discovered Session requires                                              expected_instance_id to guard the kill"
                                                .to_string(),
                                        ),
                                        Some("conflict".to_string()),
                                    ),
                                    (Some(discovery), Some(_)) => {
                                        match crate::tmux::external::kill(
                                            discovery,
                                            &agent.agent_id,
                                            &name,
                                        )
                                        .await
                                        {
                                            Ok(_) => (true, None, None),
                                            Err(e) => {
                                                let (kind, detail) = error_kind_and_detail(&e);
                                                (false, Some(detail), Some(kind.to_string()))
                                            }
                                        }
                                    }
                                }
                            }
                            #[cfg(not(unix))]
                            {
                                (
                                    false,
                                    Some(
                                        "scoped Session commands are unavailable on this platform"
                                            .to_string(),
                                    ),
                                    Some("unavailable".to_string()),
                                )
                            }
                        } else {
                            match agent.tmux.kill_session_guarded(&name, expected).await {
                                Ok(()) => (true, None, None),
                                Err(e) => {
                                    if expected.is_some() {
                                        let (kind, detail) = error_kind_and_detail(&e);
                                        (false, Some(detail), Some(kind.to_string()))
                                    } else {
                                        (false, Some(e.to_string()), None)
                                    }
                                }
                            }
                        };

                    if success {
                        if let Some(ref inst) = kill_instance_id {
                            kill_producer.observe_session_terminated(
                                &name,
                                inst,
                                None,
                                None,
                                chrono::Utc::now().timestamp_millis(),
                            );
                        }
                    }

                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": {
                            "request_id": request_id,
                            "command": "session.kill",
                            "success": success,
                            "error": error,
                            "error_kind": error_kind,
                        }
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    "agent.session.capture" => "agent.session.capture" => 1 => Query => {
                    let request_id = str_field(&msg.payload, "request_id");
                    let parsed = serde_json::from_value::<SessionCapturePayload>(msg.payload.clone());
                    let (success, error, error_kind, capture) = match parsed {
                        Ok(payload) => match crate::session::capture::capture(&agent.tmux, &payload).await {
                            Ok(capture) => (true, None, None, Some(capture)),
                            Err(error) => {
                                let (kind, detail) = error_kind_and_detail(&error);
                                (false, Some(detail), Some(kind.to_string()), None)
                            }
                        },
                        Err(error) => (
                            false,
                            Some(format!("invalid session capture request: {error}")),
                            Some("invalid".to_string()),
                            None,
                        ),
                    };
                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": {
                            "request_id": request_id,
                            "command": "session.capture",
                            "success": success,
                            "error": error,
                            "error_kind": error_kind,
                            "capture": capture,
                        }
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    "agent.session.input" => "agent.session.input" => 1 => Key(session_by_name(&msg.payload)) => {
                    let request_id = str_field(&msg.payload, "request_id");
                    let parsed = serde_json::from_value::<SessionInputPayload>(msg.payload.clone());
                    let (success, error, error_kind, input) = match parsed {
                        Ok(payload) => match (agent.sessions.as_ref(), agent.service.as_ref()) {
                            (Some(sessions), Some(service)) => {
                                match crate::session::scoped_input::send_input(
                                    &agent.tmux,
                                    service,
                                    sessions,
                                    &payload,
                                )
                                .await
                                {
                                    Ok(receipt) => {
                                        // The receipt is the answer, including a refused
                                        // or unproven delivery; its `error` says why.
                                        let error = receipt.error.clone();
                                        let error_kind = receipt.error_kind.clone();
                                        (true, error, error_kind, Some(receipt))
                                    }
                                    Err(error) => {
                                        let (kind, detail) = error_kind_and_detail(&error);
                                        (false, Some(detail), Some(kind.to_string()), None)
                                    }
                                }
                            }
                            _ => (
                                false,
                                Some(
                                    "this Agent was built without the Session runtime needed to \
                                     type into a Session"
                                        .to_string(),
                                ),
                                Some("unavailable".to_string()),
                                None,
                            ),
                        },
                        Err(error) => (
                            false,
                            Some(format!("invalid session input request: {error}")),
                            Some("invalid".to_string()),
                            None,
                        ),
                    };
                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": {
                            "request_id": request_id,
                            "command": "session.input",
                            "success": success,
                            "error": error,
                            "error_kind": error_kind,
                            "input": input,
                        }
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    "agent.session.metadata.get" => "agent.session.metadata.get" => 1 => Key(session_by_name(&msg.payload)) => {
                    let request_id = str_field(&msg.payload, "request_id");
                    let name = str_field(&msg.payload, "name");
                    let (success, error, error_kind, metadata, instance_id) =
                        match agent.session_metadata.read_current(&name).await {
                            Ok(snapshot) => (
                                true,
                                None,
                                None,
                                serde_json::to_value(&snapshot.metadata).ok(),
                                Some(snapshot.instance_id),
                            ),
                            Err(failure) => {
                                let (kind, detail) = error_kind_and_detail(&failure);
                                (false, Some(detail), Some(kind.to_string()), None, None)
                            }
                        };
                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": {
                            "request_id": request_id,
                            "command": "session.metadata.get",
                            "success": success,
                            "error": error,
                            "error_kind": error_kind,
                            "metadata": metadata,
                            "instance_id": instance_id,
                        }
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    "agent.session.metadata.update" => "agent.session.metadata.update" => 1 => Key(session_by_name(&msg.payload)) => {
                    let request_id = str_field(&msg.payload, "request_id");
                    let payload: SessionMetadataUpdatePayload =
                        match serde_json::from_value(msg.payload.clone()) {
                            Ok(payload) => payload,
                            Err(e) => {
                                warn!("Invalid agent.session.metadata.update payload: {e}");
                                return Ok(());
                            }
                        };
                    let (success, error, error_kind, metadata, instance_id) = match agent
                        .session_metadata
                        .update_guarded(
                            &payload.name,
                            payload.expected_instance_id.as_deref(),
                            payload.title.as_deref(),
                            payload.description.as_deref(),
                            &payload.tags,
                            payload.expected_revision,
                        )
                        .await
                    {
                        Ok(snapshot) => (
                            true,
                            None,
                            None,
                            serde_json::to_value(&snapshot.metadata).ok(),
                            Some(snapshot.instance_id),
                        ),
                        Err(failure) => {
                            let (kind, detail) = error_kind_and_detail(&failure);
                            (false, Some(detail), Some(kind.to_string()), None, None)
                        }
                    };
                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": {
                            "request_id": request_id,
                            "command": "session.metadata.update",
                            "success": success,
                            "error": error,
                            "error_kind": error_kind,
                            "metadata": metadata,
                            "instance_id": instance_id,
                        }
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    "agent.session.metadata.patch" => "agent.session.metadata.patch" => 1 => Key(session_by_name(&msg.payload)) => {
                    let request_id = str_field(&msg.payload, "request_id");
                    let payload: SessionMetadataPatchPayload =
                        match serde_json::from_value(msg.payload.clone()) {
                            Ok(payload) => payload,
                            Err(e) => {
                                warn!("Invalid agent.session.metadata.patch payload: {e}");
                                return Ok(());
                            }
                        };
                    let (success, error, error_kind, metadata, instance_id) = match agent
                        .session_metadata
                        .patch(
                            &payload.name,
                            &payload.expected_instance_id,
                            payload.expected_revision,
                            &payload.patch,
                        )
                        .await
                    {
                        Ok(snapshot) => (
                            true,
                            None,
                            None,
                            serde_json::to_value(&snapshot.metadata).ok(),
                            Some(snapshot.instance_id),
                        ),
                        Err(failure) => {
                            let (kind, detail) = error_kind_and_detail(&failure);
                            (false, Some(detail), Some(kind.to_string()), None, None)
                        }
                    };
                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": {
                            "request_id": request_id,
                            "command": "session.metadata.patch",
                            "success": success,
                            "error": error,
                            "error_kind": error_kind,
                            "metadata": metadata,
                            "instance_id": instance_id,
                        }
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    "agent.session.capture-preview" => "agent.session.capture-preview" => 1 => Query => {
                    let request_id = str_field(&msg.payload, "request_id");
                    let session_name = str_field(&msg.payload, "session_name");
                    let lines = u32::try_from(
                        msg.payload
                            .get("lines")
                            .and_then(serde_json::Value::as_u64)
                            .unwrap_or(2000),
                    )
                    .unwrap_or(u32::MAX);

                    info!(
                        "Server requested session capture_preview: session_name={}, lines={}",
                        session_name, lines
                    );

                    let (success, ansi_b64, cols, rows, error) = if lines == 0 {
                        (
                            false,
                            None,
                            None,
                            None,
                            Some("invalid_lines: lines must be > 0".to_string()),
                        )
                    } else if lines > 100_000 {
                        (
                            false,
                            None,
                            None,
                            None,
                            Some("lines_too_large: lines exceeds 100000 ceiling".to_string()),
                        )
                    } else {
                        let capture_tmux = agent.tmux.tmux_dep();
                        match crate::tmux::util::capture_scrollback(&capture_tmux, &session_name, lines)
                            .await
                        {
                            Ok(Some((bytes, c, r))) => {
                                use base64::Engine;
                                let ansi_b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
                                info!(
                                    "capture_preview success: session_name={}, ansi_b64 length={}, cols={}, rows={}",
                                    session_name,
                                    ansi_b64.len(),
                                    c,
                                    r
                                );
                                (true, Some(ansi_b64), Some(c), Some(r), None)
                            }
                            Ok(None) => {
                                info!(
                                    "capture_preview success but empty (no scrollback): session_name={}",
                                    session_name
                                );
                                (true, Some(String::new()), Some(80), Some(24), None)
                            }
                            Err(e) => {
                                warn!(
                                    "capture_preview failed: session_name={}, error={}",
                                    session_name, e
                                );
                                (false, None, None, None, Some(e.to_string()))
                            }
                        }
                    };

                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": {
                            "request_id": request_id,
                            "command": "agent.session.capture-preview",
                            "success": success,
                            "ansi_b64": ansi_b64,
                            "cols": cols,
                            "rows": rows,
                            "error": error,
                        }
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    "agent.session.processes" => "agent.session.processes" => 1 => Query => {
                    // #2514. The Server names one Session; the Agent scopes
                    // the observation to that Session's Panes on its private
                    // tmux server. There is no host-wide process endpoint.
                    let payload: ServerSessionProcessesPayload =
                        match serde_json::from_value(msg.payload.clone()) {
                            Ok(payload) => payload,
                            Err(e) => {
                                warn!("Invalid agent.session.processes payload: {e}");
                                return Ok(());
                            }
                        };
                    let request_id = payload.request_id.clone();
                    info!(
                        "Server requested session process snapshot: session_name={}",
                        payload.session_name
                    );
                    let (success, snapshot, error) =
                        match crate::session::process_discovery::discover_session_processes(
                            &agent.tmux.tmux_dep(),
                            &payload.session_name,
                        )
                        .await
                        {
                            Ok(snapshot) => (true, Some(snapshot), None),
                            Err(e) => {
                                warn!(
                                    "session process snapshot failed for {}: {e:#}",
                                    payload.session_name
                                );
                                (false, None, Some(e.to_string()))
                            }
                        };
                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": {
                            "request_id": request_id,
                            "command": "session.processes",
                            "success": success,
                            "snapshot": snapshot,
                            "error": error,
                        }
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    // ── Sandbox context capability (#3124) ──
    //
    // The capability observes one Session's *active Pane* on this Agent's
    // private tmux server. The Server never names a Pane and never interprets
    // a policy; every answer is this Agent's observation or refusal.
    "agent.session.sandbox.context" => "agent.session.sandbox.context" => 1 => Query => {
                    let payload: ServerSessionSandboxContextPayload =
                        match serde_json::from_value(msg.payload.clone()) {
                            Ok(payload) => payload,
                            Err(e) => {
                                warn!("Invalid agent.session.sandbox.context payload: {e}");
                                let response = serde_json::json!({
                                    "msg_type": "server.agent.command-response",
                                    "id": uuid::Uuid::new_v4().to_string(),
                                    "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                                    "payload": {
                                        "request_id": str_field(&msg.payload, "request_id"),
                                        "command": "session.sandbox.context",
                                        "success": false,
                                        "error": format!("invalid payload: {e}"),
                                    }
                                });
                                responses.send(WsMessage::Text(response.to_string())).await?;
                                return Ok(());
                            }
                        };
                    let request_id = payload.request_id.clone();
                    let (success, context, error) =
                        match agent.tmux.sandbox_context(&payload.session_name).await {
                            Ok(context) => (true, Some(context), None),
                            Err(e) => {
                                warn!(
                                    "Sandbox context failed for {}: {e:#}",
                                    payload.session_name
                                );
                                (false, None, Some(format!("{e:#}")))
                            }
                        };
                    let (cache_statuses, cache_observations) =
                        if payload.cache_digests.is_empty() {
                            (Vec::new(), Vec::new())
                        } else if let Some(cache) = agent
                            .tmux
                            .sandbox_runtime()
                            .and_then(|runtime| runtime.erofs_cache())
                        {
                            let mut statuses = Vec::with_capacity(payload.cache_digests.len());
                            let mut observations =
                                Vec::with_capacity(payload.cache_digests.len());
                            for digest in &payload.cache_digests {
                                let observation =
                                    crate::erofs_cache::observation(&cache, digest).await;
                                statuses.push(
                                    nession_protocol::contracts::image::v1::ImageCacheStatus::from_observation(
                                        &observation,
                                    ),
                                );
                                observations.push(observation);
                            }
                            (statuses, observations)
                        } else {
                            let statuses = payload
                                .cache_digests
                                .iter()
                                .map(|digest| nession_protocol::contracts::image::v1::ImageCacheStatus {
                                    digest: digest.clone(),
                                    state: nession_protocol::contracts::image::v1::ImageCacheState::Unavailable,
                                    detail: Some(
                                        "this Agent has no EROFS cache configured".to_string(),
                                    ),
                                })
                                .collect();
                            let observations = payload
                                .cache_digests
                                .iter()
                                .map(|digest| crate::erofs_cache::unavailable_observation(digest))
                                .collect();
                            (statuses, observations)
                        };
                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": {
                            "request_id": request_id,
                            "command": "session.sandbox.context",
                            "success": success,
                            "context": context,
                            "error": error,
                            "cache_statuses": cache_statuses,
                            "cache_observations": cache_observations,
                        }
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    "agent.session.sandbox.image-prepare" => "agent.session.sandbox.image-prepare" => 1 => Key(sandbox_session_by_name(&msg.payload)) => {
                    let payload: ServerSessionSandboxImagePreparePayload =
                        match serde_json::from_value(msg.payload.clone()) {
                            Ok(payload) => payload,
                            Err(e) => {
                                warn!("Invalid agent.session.sandbox.image-prepare payload: {e}");
                                let response = serde_json::json!({
                                    "msg_type": "server.agent.command-response",
                                    "id": uuid::Uuid::new_v4().to_string(),
                                    "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                                    "payload": {
                                        "request_id": str_field(&msg.payload, "request_id"),
                                        "command": "session.sandbox.image-prepare",
                                        "success": false,
                                        "error": format!("invalid payload: {e}"),
                                        "error_kind": "invalid",
                                    }
                                });
                                responses.send(WsMessage::Text(response.to_string())).await?;
                                return Ok(());
                            }
                        };
                    let request_id = payload.request_id.clone();
                    let (success, error, error_kind, observation, observations) = async {
                        // The Server resolved the Session to this Agent. Prove
                        // the named Session is still one this Agent owns before
                        // touching the cache: a stale name is unavailable, not
                        // an invitation to prepare bytes for a vanished owner.
                        match agent.tmux.list_sessions().await {
                            Ok(sessions)
                                if sessions
                                    .iter()
                                    .any(|session| session.name == payload.session_name) => {}
                            Ok(_) => {
                                return (
                                    false,
                                    Some("the named Session is not on this Agent".to_string()),
                                    Some("unavailable"),
                                    None,
                                    Vec::new(),
                                );
                            }
                            Err(e) => {
                                return (
                                    false,
                                    Some(format!("cannot list this Agent's Sessions: {e:#}")),
                                    Some("unavailable"),
                                    None,
                                    Vec::new(),
                                );
                            }
                        }
                        if payload.grant.digest != payload.digest {
                            return (
                                false,
                                Some(
                                    "the authorized grant does not name the requested image identity"
                                        .to_string(),
                                ),
                                Some("invalid"),
                                None,
                                Vec::new(),
                            );
                        }
                        let Some(cache) = agent
                            .tmux
                            .sandbox_runtime()
                            .and_then(|runtime| runtime.erofs_cache())
                        else {
                            return (
                                false,
                                Some("this Agent has no EROFS cache configured".to_string()),
                                Some("unavailable"),
                                None,
                                Vec::new(),
                            );
                        };
                        let server_origin =
                            crate::erofs_cache::ServerHttpOrigin::from_server_url(&agent.server_url)
                                .ok();
                        let registry = agent
                            .tmux
                            .sandbox_runtime()
                            .map(|r| r.erofs_registry())
                            .unwrap_or_default();
                        let ca_path = agent
                            .tmux
                            .sandbox_runtime()
                            .and_then(|r| r.erofs_server_ca_path());
                        let fetcher = agent
                            .tmux
                            .sandbox_runtime()
                            .map(|r| r.source_fetcher())
                            .unwrap_or_else(|| {
                                std::sync::Arc::new(
                                    nession_erofs::cache::discovery::SourceFetcher::new(),
                                )
                            });
                        let policy = crate::erofs_cache::ErofsFetchPolicy {
                            registry: &registry,
                            server_origin: server_origin.as_ref(),
                            server_auth_token: &agent.auth_token,
                            server_ca_path: ca_path.as_deref(),
                            fetcher: &fetcher,
                        };
                        match crate::erofs_cache::prepare_grant_image_with_policy(
                            &cache,
                            &payload.grant,
                            payload.intent,
                            &policy,
                        )
                        .await
                        {
                            Ok(prepared) => (
                                true,
                                None,
                                None,
                                Some(prepared.observation),
                                prepared.observations,
                            ),
                            Err(e) => (
                                false,
                                Some(format!("{e:#}")),
                                Some("failed"),
                                None,
                                Vec::new(),
                            ),
                        }
                    }
                    .await;
                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": {
                            "request_id": request_id,
                            "command": "session.sandbox.image-prepare",
                            "success": success,
                            "error": error,
                            "error_kind": error_kind,
                            "observation": observation,
                            "observations": observations,
                        }
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    // Explicit-Agent directory navigation (#4869). This is the Server-relayed
    // counterpart of the P2P file browser's `agent.file.list`: one Agent, one
    // immediate directory, directories only, bounded and explicitly truncated.
    // It reuses the process's one `FileOps`; a construction without one refuses
    // instead of opening a second filesystem view.
    "agent.directory.list" => "agent.directory.list" => 1 => Query => {
                    let request_id = msg
                        .payload
                        .get("request_id")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let payload: AgentDirectoryListPayload =
                        match serde_json::from_value(msg.payload.clone()) {
                            Ok(payload) => payload,
                            Err(e) => {
                                warn!("Invalid agent.directory.list payload: {e}");
                                let response = DirectoryListResponse::refused(
                                    DirectoryErrorKind::InvalidRequest,
                                    format!("invalid payload: {e}"),
                                );
                                let mut value = serde_json::to_value(&response)
                                    .unwrap_or_else(|_| serde_json::json!({"success": false}));
                                if let Some(object) = value.as_object_mut() {
                                    object.insert("request_id".to_string(), serde_json::json!(request_id));
                                    object.insert("command".to_string(), serde_json::json!("directory.list"));
                                }
                                let message = serde_json::json!({
                                    "msg_type": "server.agent.command-response",
                                    "id": uuid::Uuid::new_v4().to_string(),
                                    "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                                    "payload": value,
                                });
                                responses.send(WsMessage::Text(message.to_string())).await?;
                                return Ok(());
                            }
                        };
                    let limit = effective_directory_limit(payload.limit);
                    let mut response = match agent.file_ops.as_ref() {
                        Some(file_ops) => match file_ops
                            .list_directories(&payload.path, limit as usize)
                            .await
                        {
                            Ok(listing) => DirectoryListResponse {
                                repository: None,
                                success: true,
                                path: Some(listing.path),
                                entries: listing.entries,
                                truncated: listing.truncated,
                                error: None,
                                error_kind: None,
                            },
                            Err(error) => DirectoryListResponse::refused(
                                crate::fs::ops::directory_error_kind(&error),
                                format!("{error:#}"),
                            ),
                        },
                        None => DirectoryListResponse::refused(
                            DirectoryErrorKind::Unsupported,
                            "this Agent has no filesystem view configured",
                        ),
                    };
                    if payload.observe_repository {
                        if let Some(path) = response.path.as_deref() {
                            use nession_protocol::contracts::directory::v1::DirectoryRepository;
                            let probe = nession_git::GitCmd::new("git", path);
                            match nession_git::context::probe_directories(&probe).await {
                                Ok(repository) => {
                                    response.repository = Some(match repository {
                                        Some(dirs) => DirectoryRepository::Worktree {
                                            root: dirs.resource.worktree.path,
                                            common_dir: dirs.resource.common_git_dir.path,
                                        },
                                        None => DirectoryRepository::Outside,
                                    });
                                }
                                Err(_) => response = DirectoryListResponse::refused(
                                    DirectoryErrorKind::Failed, "Agent could not verify repository identity"),
                            }
                        }
                    }
                    let mut value = serde_json::to_value(&response)
                        .unwrap_or_else(|_| serde_json::json!({"success": false, "error_kind": "failed"}));
                    if let Some(object) = value.as_object_mut() {
                        object.insert("request_id".to_string(), serde_json::json!(request_id));
                        object.insert("command".to_string(), serde_json::json!("directory.list"));
                    }
                    let message = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": value,
                    });
                    responses.send(WsMessage::Text(message.to_string())).await?;
    }
    "agent.session.image.mount" => "agent.session.image.mount" => 1 => Key(sandbox_session_by_name(&msg.payload)) => {
                    let payload: ServerSessionImageMountPayload =
                        match serde_json::from_value(msg.payload.clone()) {
                            Ok(payload) => payload,
                            Err(e) => {
                                warn!("Invalid agent.session.image.mount payload: {e}");
                                let reply = SessionImageMountResponse {
                                    success: false,
                                    mount: None,
                                    pending: None,
                                    operation_id: None,
                                    error: Some(format!("invalid payload: {e}")),
                                    error_kind: Some(SessionImageMountErrorKind::Failed),
                                };
                                let response = serde_json::json!({
                                    "msg_type": "server.agent.command-response",
                                    "id": uuid::Uuid::new_v4().to_string(),
                                    "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                                    "payload": {
                                        "request_id": "",
                                        "command": "session.image.mount",
                                        "success": reply.success,
                                        "mount": reply.mount,
                                        "pending": reply.pending,
                                        "operation_id": reply.operation_id,
                                        "error": reply.error,
                                        "error_kind": reply.error_kind,
                                    }
                                });
                                responses.send(WsMessage::Text(response.to_string())).await?;
                                return Ok(());
                            }
                        };
                    let request_id = payload.request_id.clone();
                    let reply = async {
                        let current_instance = match agent.tmux.session_instance_id(&payload.session_name).await {
                            Ok(inst) => inst,
                            Err(e) => {
                                return SessionImageMountResponse {
                                    success: false,
                                    mount: None,
                                    pending: None,
                                    operation_id: None,
                                    error: Some(format!("session not found: {e:#}")),
                                    error_kind: Some(SessionImageMountErrorKind::NotFound),
                                };
                            }
                        };
                        if current_instance != payload.expected_instance_id {
                            return SessionImageMountResponse {
                                success: false,
                                mount: None,
                                pending: None,
                                operation_id: None,
                                error: Some(format!(
                                    "stale session instance: expected '{}', current '{}'",
                                    payload.expected_instance_id, current_instance
                                )),
                                error_kind: Some(SessionImageMountErrorKind::StaleInstance),
                            };
                        }
                        let Some(image_mounts) = agent.tmux.image_mounts() else {
                            return SessionImageMountResponse {
                                success: false,
                                mount: None,
                                pending: None,
                                operation_id: None,
                                error: Some("Agent Session Image Mount manager is unavailable".to_string()),
                                error_kind: Some(SessionImageMountErrorKind::Unavailable),
                            };
                        };
                        let server_origin =
                            match crate::erofs_cache::ServerHttpOrigin::from_server_url(
                                &agent.server_url,
                            ) {
                                Ok(origin) => origin,
                                Err(e) => {
                                    return SessionImageMountResponse {
                                        success: false,
                                        mount: None,
                                        pending: None,
                                        operation_id: None,
                                        error: Some(format!("{e:#}")),
                                        error_kind: Some(SessionImageMountErrorKind::Failed),
                                    };
                                }
                            };
                        let mut reply = image_mounts
                            .mount_session_binding(crate::session_image_mounts::SessionMountOptions {
                                session_name: payload.session_name.clone(),
                                session_instance_id: current_instance.clone(),
                                request_id: payload.client_request_id.clone(),
                                image_digest: payload.image_digest.clone(),
                                image_ref: payload.image_ref.clone(),
                                resolved_manifest_digest: payload.resolved_manifest_digest.clone(),
                                grant: payload.grant.clone(),
                                alias: payload.alias.clone(),
                                replace: payload.replace,
                                expected_revision: payload.expected_revision,
                                lifecycle: payload
                                    .lifecycle
                                    .unwrap_or(nession_protocol::contracts::session::v1::MountLifecycle::Temporary),
                                activate_env: payload.activate_env,
                                created_via: payload.created_via.clone(),
                                server_origin: Some(server_origin),
                                auth_token: agent.auth_token.clone(),
                            })
                            .await;
                        if reply.success && payload.activate_env {
                            let active_bins = image_mounts.active_session_env_bin_paths(&current_instance);
                            if !active_bins.is_empty() {
                                if let Ok(env_res) = agent
                                    .tmux
                                    .env()
                                    .sync_session_mount_path(&payload.session_name, &active_bins)
                                    .await
                                {
                                    if let Some(ref mut m) = reply.mount {
                                        m.env_activation = Some(env_res);
                                    }
                                }
                            }
                        }
                        reply
                    }
                    .await;
                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": {
                            "request_id": request_id,
                            "command": "session.image.mount",
                            "success": reply.success,
                            "mount": reply.mount,
                            "pending": reply.pending,
                            "operation_id": reply.operation_id,
                            "error": reply.error,
                            "error_kind": reply.error_kind,
                        }
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    "agent.session.image.unmount" => "agent.session.image.unmount" => 1 => Key(sandbox_session_by_name(&msg.payload)) => {
                    let payload: ServerSessionImageUnmountPayload =
                        match serde_json::from_value(msg.payload.clone()) {
                            Ok(payload) => payload,
                            Err(e) => {
                                warn!("Invalid agent.session.image.unmount payload: {e}");
                                let response = serde_json::json!({
                                    "msg_type": "server.agent.command-response",
                                    "id": uuid::Uuid::new_v4().to_string(),
                                    "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                                    "payload": {
                                        "request_id": "",
                                        "command": "session.image.unmount",
                                        "success": false,
                                        "mount_id": "",
                                        "released": false,
                                        "error": format!("invalid payload: {e}"),
                                        "error_kind": SessionImageMountErrorKind::Failed,
                                    }
                                });
                                responses.send(WsMessage::Text(response.to_string())).await?;
                                return Ok(());
                            }
                        };
                    let request_id = payload.request_id.clone();
                    let reply = async {
                        let current_instance = match agent.tmux.session_instance_id(&payload.session_name).await {
                            Ok(inst) => inst,
                            Err(e) => {
                                return SessionImageUnmountResponse {
                                    success: false,
                                    mount_id: payload.mount_id.clone(),
                                    released: false,
                                    physical_unmounted: None,
                                    remaining_consumers: None,
                                    error: Some(format!("session not found: {e:#}")),
                                    error_kind: Some(SessionImageMountErrorKind::NotFound),
                                };
                            }
                        };
                        if current_instance != payload.expected_instance_id {
                            return SessionImageUnmountResponse {
                                success: false,
                                mount_id: payload.mount_id.clone(),
                                released: false,
                                physical_unmounted: None,
                                remaining_consumers: None,
                                error: Some(format!(
                                    "stale session instance: expected '{}', current '{}'",
                                    payload.expected_instance_id, current_instance
                                )),
                                error_kind: Some(SessionImageMountErrorKind::StaleInstance),
                            };
                        }
                        let Some(image_mounts) = agent.tmux.image_mounts() else {
                            return SessionImageUnmountResponse {
                                success: false,
                                mount_id: payload.mount_id.clone(),
                                released: false,
                                physical_unmounted: None,
                                remaining_consumers: None,
                                error: Some("Agent Session Image Mount manager is unavailable".to_string()),
                                error_kind: Some(SessionImageMountErrorKind::Unavailable),
                            };
                        };
                        let had_env_bins = !image_mounts
                            .active_session_env_bin_paths(&current_instance)
                            .is_empty();
                        let reply = image_mounts
                            .unmount_session_binding(
                                &current_instance,
                                &payload.mount_id,
                                payload.client_request_id.as_deref(),
                                payload.expected_revision,
                            )
                            .await;
                        if reply.success && had_env_bins {
                            let remaining_bins =
                                image_mounts.active_session_env_bin_paths(&current_instance);
                            let _ = agent
                                .tmux
                                .env()
                                .sync_session_mount_path(&payload.session_name, &remaining_bins)
                                .await;
                        }
                        reply
                    }
                    .await;
                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": {
                            "request_id": request_id,
                            "command": "session.image.unmount",
                            "success": reply.success,
                            "mount_id": reply.mount_id,
                            "released": reply.released,
                            "physical_unmounted": reply.physical_unmounted,
                            "remaining_consumers": reply.remaining_consumers,
                            "error": reply.error,
                            "error_kind": reply.error_kind,
                        }
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    "agent.session.image.mounts" => "agent.session.image.mounts" => 1 => Query => {
                    let payload: ServerSessionImageMountsPayload =
                        match serde_json::from_value(msg.payload.clone()) {
                            Ok(payload) => payload,
                            Err(e) => {
                                warn!("Invalid agent.session.image.mounts payload: {e}");
                                let response = serde_json::json!({
                                    "msg_type": "server.agent.command-response",
                                    "id": uuid::Uuid::new_v4().to_string(),
                                    "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                                    "payload": {
                                        "request_id": "",
                                        "command": "session.image.mounts",
                                        "success": false,
                                        "observed_at": chrono::Utc::now().timestamp(),
                                        "completeness": SessionImageObservationCompleteness::Unavailable,
                                        "uses": [],
                                        "error": format!("invalid payload: {e}"),
                                        "error_kind": SessionImageMountErrorKind::Failed,
                                    }
                                });
                                responses.send(WsMessage::Text(response.to_string())).await?;
                                return Ok(());
                            }
                        };
                    let request_id = payload.request_id.clone();
                    let reply = async {
                        let current_instance = match agent.tmux.session_instance_id(&payload.session_name).await {
                            Ok(inst) => inst,
                            Err(e) => {
                                return SessionImageMountsResponse {
                                    success: false,
                                    session_instance_id: None,
                                    observed_at: chrono::Utc::now().timestamp(),
                                    completeness: SessionImageObservationCompleteness::Unavailable,
                                    uses: Vec::new(),
                                    error: Some(format!("session not found: {e:#}")),
                                    error_kind: Some(SessionImageMountErrorKind::NotFound),
                                };
                            }
                        };
                        if let Some(ref expected) = payload.expected_instance_id {
                            if &current_instance != expected {
                                return SessionImageMountsResponse {
                                    success: false,
                                    session_instance_id: Some(current_instance.clone()),
                                    observed_at: chrono::Utc::now().timestamp(),
                                    completeness: SessionImageObservationCompleteness::Unavailable,
                                    uses: Vec::new(),
                                    error: Some(format!(
                                        "stale session instance: expected '{expected}', current '{current_instance}'"
                                    )),
                                    error_kind: Some(SessionImageMountErrorKind::StaleInstance),
                                };
                            }
                        }
                        let Some(image_mounts) = agent.tmux.image_mounts() else {
                            return SessionImageMountsResponse {
                                success: false,
                                session_instance_id: Some(current_instance),
                                observed_at: chrono::Utc::now().timestamp(),
                                completeness: SessionImageObservationCompleteness::Unavailable,
                                uses: Vec::new(),
                                error: Some("Agent Session Image Mount manager is unavailable".to_string()),
                                error_kind: Some(SessionImageMountErrorKind::Unavailable),
                            };
                        };
                        image_mounts.observe_session_mounts(
                            &payload.session_name,
                            &current_instance,
                            agent.tmux.sandbox_runtime().map(std::convert::AsRef::as_ref),
                        )
                    }
                    .await;
                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": {
                            "request_id": request_id,
                            "command": "session.image.mounts",
                            "success": reply.success,
                            "session_instance_id": reply.session_instance_id,
                            "observed_at": reply.observed_at,
                            "completeness": reply.completeness,
                            "uses": reply.uses,
                            "error": reply.error,
                            "error_kind": reply.error_kind,
                        }
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    "agent.image.mount" => "agent.image.mount" => 1 => Inline => {
                    let payload: nession_protocol::contracts::image::v1::ServerAgentImageMountPayload =
                        match serde_json::from_value(msg.payload.clone()) {
                            Ok(payload) => payload,
                            Err(e) => {
                                warn!("Invalid agent.image.mount payload: {e}");
                                let response = serde_json::json!({
                                    "msg_type": "server.agent.command-response",
                                    "id": uuid::Uuid::new_v4().to_string(),
                                    "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                                    "payload": {
                                        "request_id": "",
                                        "command": "agent.image.mount",
                                        "success": false,
                                        "error": format!("invalid payload: {e}"),
                                        "error_kind": SessionImageMountErrorKind::Failed,
                                    }
                                });
                                responses.send(WsMessage::Text(response.to_string())).await?;
                                return Ok(());
                            }
                        };
                    let request_id = payload.request_id.clone();
                    let reply = async {
                        let Some(image_mounts) = agent.tmux.image_mounts() else {
                            return nession_protocol::contracts::image::v1::AgentImageMountResponse {
                                success: false,
                                mount: None,
                                pending: None,
                                operation_id: None,
                                error: Some("Agent Image Mount manager is unavailable".to_string()),
                                error_kind: Some(SessionImageMountErrorKind::Unavailable),
                            };
                        };
                        let server_origin =
                            match crate::erofs_cache::ServerHttpOrigin::from_server_url(
                                &agent.server_url,
                            ) {
                                Ok(origin) => origin,
                                Err(e) => {
                                    return nession_protocol::contracts::image::v1::AgentImageMountResponse {
                                        success: false,
                                        mount: None,
                                        pending: None,
                                        operation_id: None,
                                        error: Some(format!("{e:#}")),
                                        error_kind: Some(SessionImageMountErrorKind::Failed),
                                    };
                                }
                            };
                        image_mounts
                            .mount_agent_binding(crate::session_image_mounts::AgentMountOptions {
                                request_id: payload.client_request_id.clone(),
                                image_digest: payload.image_digest.clone(),
                                image_ref: payload.image_ref.clone(),
                                resolved_manifest_digest: payload.resolved_manifest_digest.clone(),
                                grant: payload.grant.clone(),
                                alias: payload.alias.clone(),
                                replace: payload.replace,
                                expected_revision: payload.expected_revision,
                                lifecycle: payload
                                    .lifecycle
                                    .unwrap_or(nession_protocol::contracts::session::v1::MountLifecycle::Durable),
                                created_via: payload.created_via.clone(),
                                server_origin: Some(server_origin),
                                auth_token: agent.auth_token.clone(),
                            })
                            .await
                    }
                    .await;
                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": {
                            "request_id": request_id,
                            "command": "agent.image.mount",
                            "success": reply.success,
                            "mount": reply.mount,
                            "pending": reply.pending,
                            "operation_id": reply.operation_id,
                            "error": reply.error,
                            "error_kind": reply.error_kind,
                        }
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    "agent.image.unmount" => "agent.image.unmount" => 1 => Inline => {
                    let payload: nession_protocol::contracts::image::v1::ServerAgentImageUnmountPayload =
                        match serde_json::from_value(msg.payload.clone()) {
                            Ok(payload) => payload,
                            Err(e) => {
                                warn!("Invalid agent.image.unmount payload: {e}");
                                let response = serde_json::json!({
                                    "msg_type": "server.agent.command-response",
                                    "id": uuid::Uuid::new_v4().to_string(),
                                    "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                                    "payload": {
                                        "request_id": "",
                                        "command": "agent.image.unmount",
                                        "success": false,
                                        "binding_id": "",
                                        "released": false,
                                        "error": format!("invalid payload: {e}"),
                                        "error_kind": SessionImageMountErrorKind::Failed,
                                    }
                                });
                                responses.send(WsMessage::Text(response.to_string())).await?;
                                return Ok(());
                            }
                        };
                    let request_id = payload.request_id.clone();
                    let reply = async {
                        let Some(image_mounts) = agent.tmux.image_mounts() else {
                            return nession_protocol::contracts::image::v1::AgentImageUnmountResponse {
                                success: false,
                                binding_id: payload.binding_id.clone(),
                                released: false,
                                physical_unmounted: None,
                                remaining_consumers: None,
                                operation_id: None,
                                error: Some("Agent Image Mount manager is unavailable".to_string()),
                                error_kind: Some(SessionImageMountErrorKind::Unavailable),
                            };
                        };
                        image_mounts
                            .unmount_agent_binding(
                                &payload.binding_id,
                                payload.client_request_id.as_deref(),
                                payload.expected_revision,
                            )
                            .await
                    }
                    .await;
                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": {
                            "request_id": request_id,
                            "command": "agent.image.unmount",
                            "success": reply.success,
                            "binding_id": reply.binding_id,
                            "released": reply.released,
                            "physical_unmounted": reply.physical_unmounted,
                            "remaining_consumers": reply.remaining_consumers,
                            "operation_id": reply.operation_id,
                            "error": reply.error,
                            "error_kind": reply.error_kind,
                        }
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    "agent.image.mounts" => "agent.image.mounts" => 1 => Query => {
                    let payload: nession_protocol::contracts::image::v1::ServerAgentImageMountsPayload =
                        match serde_json::from_value(msg.payload.clone()) {
                            Ok(payload) => payload,
                            Err(e) => {
                                warn!("Invalid agent.image.mounts payload: {e}");
                                let response = serde_json::json!({
                                    "msg_type": "server.agent.command-response",
                                    "id": uuid::Uuid::new_v4().to_string(),
                                    "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                                    "payload": {
                                        "request_id": "",
                                        "command": "agent.image.mounts",
                                        "success": false,
                                        "agent_id": agent.agent_id,
                                        "observed_at": chrono::Utc::now().timestamp(),
                                        "completeness": SessionImageObservationCompleteness::Unavailable,
                                        "bindings": [],
                                        "physical_mounts": [],
                                        "error": format!("invalid payload: {e}"),
                                        "error_kind": SessionImageMountErrorKind::Failed,
                                    }
                                });
                                responses.send(WsMessage::Text(response.to_string())).await?;
                                return Ok(());
                            }
                        };
                    let request_id = payload.request_id.clone();
                    let reply = match agent.tmux.image_mounts() {
                        Some(image_mounts) => image_mounts.observe_agent_mounts(),
                        None => nession_protocol::contracts::image::v1::AgentImageMountsResponse {
                            success: false,
                            agent_id: agent.agent_id.clone(),
                            observed_at: chrono::Utc::now().timestamp(),
                            completeness: SessionImageObservationCompleteness::Unavailable,
                            bindings: Vec::new(),
                            physical_mounts: Vec::new(),
                            mount_runtime_ready: Some(false),
                            mount_runtime_reason: Some(
                                "Agent Image Mount manager is unavailable".to_string(),
                            ),
                            mount_runtime_missing: None,
                            error: Some("Agent Image Mount manager is unavailable".to_string()),
                            error_kind: Some(SessionImageMountErrorKind::Unavailable),
                        },
                    };
                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": {
                            "request_id": request_id,
                            "command": "agent.image.mounts",
                            "success": reply.success,
                            "agent_id": reply.agent_id,
                            "observed_at": reply.observed_at,
                            "completeness": reply.completeness,
                            "bindings": reply.bindings,
                            "physical_mounts": reply.physical_mounts,
                            "mount_runtime_ready": reply.mount_runtime_ready,
                            "mount_runtime_reason": reply.mount_runtime_reason,
                            "mount_runtime_missing": reply.mount_runtime_missing,
                            "error": reply.error,
                            "error_kind": reply.error_kind,
                        }
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    "agent.image.operation" => "agent.image.operation" => 1 => Query => {
                    let payload: nession_protocol::contracts::image::v1::ServerAgentImageOperationPayload =
                        match serde_json::from_value(msg.payload.clone()) {
                            Ok(payload) => payload,
                            Err(e) => {
                                warn!("Invalid agent.image.operation payload: {e}");
                                let response = serde_json::json!({
                                    "msg_type": "server.agent.command-response",
                                    "id": uuid::Uuid::new_v4().to_string(),
                                    "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                                    "payload": {
                                        "request_id": "",
                                        "command": "agent.image.operation",
                                        "success": false,
                                        "error": format!("invalid payload: {e}"),
                                        "error_kind": SessionImageMountErrorKind::Failed,
                                    }
                                });
                                responses.send(WsMessage::Text(response.to_string())).await?;
                                return Ok(());
                            }
                        };
                    let request_id = payload.request_id.clone();
                    let reply = match agent.tmux.image_mounts() {
                        Some(image_mounts) => image_mounts.get_operation(&payload.operation_id),
                        None => nession_protocol::contracts::image::v1::AgentImageOperationResponse {
                            success: false,
                            operation: None,
                            error: Some("Agent Image Mount manager is unavailable".to_string()),
                            error_kind: Some(SessionImageMountErrorKind::Unavailable),
                        },
                    };
                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": {
                            "request_id": request_id,
                            "command": "agent.image.operation",
                            "success": reply.success,
                            "operation": reply.operation,
                            "error": reply.error,
                            "error_kind": reply.error_kind,
                        }
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    "agent.location.observe" => "agent.location.observe" => 1 => Query => {
                    let payload: nession_protocol::contracts::project::v1::AgentLocationObservePayload =
                        match serde_json::from_value(msg.payload.clone()) {
                            Ok(payload) => payload,
                            Err(e) => {
                                let response = serde_json::json!({
                                    "msg_type": "server.agent.command-response",
                                    "id": uuid::Uuid::new_v4().to_string(),
                                    "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                                    "payload": {
                                        "request_id": "",
                                        "command": "location.observe",
                                        "success": false,
                                        "error": format!("invalid payload: {e}"),
                                    }
                                });
                                responses.send(WsMessage::Text(response.to_string())).await?;
                                return Ok(());
                            }
                        };
                    let request_id = payload.request_id.clone();
                    let observation = crate::location_worktree::observe_location(
                        &payload,
                        agent.tmux.workspaces().map(|v| &**v),
                    )
                    .await;
                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": {
                            "request_id": request_id,
                            "command": "location.observe",
                            "success": true,
                            "observation": observation,
                        }
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    "agent.location.worktree.list" => "agent.location.worktree.list" => 1 => Query => {
                    let payload: nession_protocol::contracts::project::v1::AgentLocationWorktreeListPayload =
                        match serde_json::from_value(msg.payload.clone()) {
                            Ok(payload) => payload,
                            Err(e) => {
                                let response = serde_json::json!({
                                    "msg_type": "server.agent.command-response",
                                    "id": uuid::Uuid::new_v4().to_string(),
                                    "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                                    "payload": {
                                        "request_id": "",
                                        "command": "location.worktree.list",
                                        "success": false,
                                        "error": format!("invalid payload: {e}"),
                                        "worktrees": [],
                                    }
                                });
                                responses.send(WsMessage::Text(response.to_string())).await?;
                                return Ok(());
                            }
                        };
                    let request_id = payload.request_id.clone();
                    let (success, worktrees, error) =
                        match crate::location_worktree::list_worktrees(&payload).await {
                            Ok(worktrees) => (true, worktrees, None),
                            Err(err) => (false, Vec::new(), Some(err)),
                        };
                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": {
                            "request_id": request_id,
                            "command": "location.worktree.list",
                            "success": success,
                            "worktrees": worktrees,
                            "error": error,
                        }
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    "agent.location.worktree.create" => "agent.location.worktree.create" => 1 => Inline => {
                    let payload: nession_protocol::contracts::project::v1::AgentLocationWorktreeCreatePayload =
                        match serde_json::from_value(msg.payload.clone()) {
                            Ok(payload) => payload,
                            Err(e) => {
                                let response = serde_json::json!({
                                    "msg_type": "server.agent.command-response",
                                    "id": uuid::Uuid::new_v4().to_string(),
                                    "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                                    "payload": {
                                        "request_id": "",
                                        "command": "location.worktree.create",
                                        "success": false,
                                        "error": format!("invalid payload: {e}"),
                                    }
                                });
                                responses.send(WsMessage::Text(response.to_string())).await?;
                                return Ok(());
                            }
                        };
                    let request_id = payload.request_id.clone();
                    let payload_json =
                        match crate::location_worktree::create_worktree(&payload).await {
                            Ok(created) => serde_json::json!({
                                "request_id": request_id,
                                "command": "location.worktree.create",
                                "success": true,
                                "worktree": created.worktree,
                                "base_ref": created.base_ref,
                                "base_sha": created.base_sha,
                            }),
                            Err(err) => serde_json::json!({
                                "request_id": request_id,
                                "command": "location.worktree.create",
                                "success": false,
                                "error": err,
                            }),
                        };
                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": payload_json,
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    "agent.location.worktree.remove" => "agent.location.worktree.remove" => 1 => Inline => {
                    let payload: nession_protocol::contracts::project::v1::AgentLocationWorktreeRemovePayload =
                        match serde_json::from_value(msg.payload.clone()) {
                            Ok(payload) => payload,
                            Err(e) => {
                                let response = serde_json::json!({
                                    "msg_type": "server.agent.command-response",
                                    "id": uuid::Uuid::new_v4().to_string(),
                                    "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                                    "payload": {
                                        "request_id": "",
                                        "command": "location.worktree.remove",
                                        "success": false,
                                        "error": format!("invalid payload: {e}"),
                                    }
                                });
                                responses.send(WsMessage::Text(response.to_string())).await?;
                                return Ok(());
                            }
                        };
                    let request_id = payload.request_id.clone();
                    let registry = crate::workspace_trust::WorkspaceTrustRegistry::production();
                    let outcome = crate::location_worktree::remove_worktree(&payload, Some(&registry)).await;
                    let removed = outcome.status
                        == nession_protocol::contracts::project::v1::WorktreeRemovalStatus::Removed;
                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": {
                            "request_id": request_id,
                            "command": "location.worktree.remove",
                            "success": removed,
                            "status": outcome.status,
                            "reason": outcome.reason,
                        }
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    "agent.workspace.list" => "agent.workspace.list" => 1 => Query => {
                    let payload: ServerWorkspaceListPayload =
                        match serde_json::from_value(msg.payload.clone()) {
                            Ok(payload) => payload,
                            Err(e) => {
                                warn!("Invalid agent.workspace.list payload: {e}");
                                let response = serde_json::json!({
                                    "msg_type": "server.agent.command-response",
                                    "id": uuid::Uuid::new_v4().to_string(),
                                    "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                                    "payload": {
                                        "request_id": "",
                                        "command": "workspace.list",
                                        "success": false,
                                        "error": format!("invalid payload: {e}"),
                                        "workspaces": [],
                                    }
                                });
                                responses.send(WsMessage::Text(response.to_string())).await?;
                                return Ok(());
                            }
                        };
                    let request_id = payload.request_id.clone();
                    let (success, workspaces, error) = match agent.tmux.workspaces() {
                        Some(manager) => match manager.list(payload.namespace.as_deref()).await {
                            Ok(workspaces) => (
                                true,
                                workspaces
                                    .into_iter()
                                    .map(workspace_descriptor)
                                    .collect::<Vec<_>>(),
                                None,
                            ),
                            Err(error) => (false, Vec::new(), Some(format!("{error:#}"))),
                        },
                        None => (
                            false,
                            Vec::new(),
                            Some("this Agent has no Workspace registry configured".to_string()),
                        ),
                    };
                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": {
                            "request_id": request_id,
                            "command": "workspace.list",
                            "success": success,
                            "error": error,
                            "workspaces": workspaces,
                        }
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    "agent.workspace.create" => "agent.workspace.create" => 1 => Key(workspace_by_name(&msg.payload)) => {
                    let payload: ServerWorkspaceCreatePayload =
                        match serde_json::from_value(msg.payload.clone()) {
                            Ok(payload) => payload,
                            Err(e) => {
                                warn!("Invalid agent.workspace.create payload: {e}");
                                let response = serde_json::json!({
                                    "msg_type": "server.agent.command-response",
                                    "id": uuid::Uuid::new_v4().to_string(),
                                    "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                                    "payload": {
                                        "request_id": "",
                                        "command": "workspace.create",
                                        "success": false,
                                        "error": format!("invalid payload: {e}"),
                                    }
                                });
                                responses.send(WsMessage::Text(response.to_string())).await?;
                                return Ok(());
                            }
                        };
                    let request_id = payload.request_id.clone();
                    let (success, workspace, error) = match agent.tmux.workspaces() {
                        Some(manager) => match manager
                            .get_or_create(
                                payload.namespace.as_deref(),
                                &payload.name,
                                payload.auto_created,
                            )
                            .await
                        {
                            Ok(workspace) => (true, Some(workspace_descriptor(workspace)), None),
                            Err(error) => (false, None, Some(format!("{error:#}"))),
                        },
                        None => (
                            false,
                            None,
                            Some("this Agent has no Workspace registry configured".to_string()),
                        ),
                    };
                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": {
                            "request_id": request_id,
                            "command": "workspace.create",
                            "success": success,
                            "error": error,
                            "workspace": workspace,
                        }
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    "agent.workspace.delete" => "agent.workspace.delete" => 1 => Key(workspace_by_id(&msg.payload)) => {
                    let payload: ServerWorkspaceDeletePayload =
                        match serde_json::from_value(msg.payload.clone()) {
                            Ok(payload) => payload,
                            Err(e) => {
                                warn!("Invalid agent.workspace.delete payload: {e}");
                                let response = serde_json::json!({
                                    "msg_type": "server.agent.command-response",
                                    "id": uuid::Uuid::new_v4().to_string(),
                                    "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                                    "payload": {
                                        "request_id": "",
                                        "command": "workspace.delete",
                                        "success": false,
                                        "error": format!("invalid payload: {e}"),
                                    }
                                });
                                responses.send(WsMessage::Text(response.to_string())).await?;
                                return Ok(());
                            }
                        };
                    let request_id = payload.request_id.clone();
                    let (success, error) = match agent.tmux.workspaces() {
                        Some(manager) => match manager.delete(&payload.workspace_id).await {
                            Ok(()) => (true, None),
                            Err(error) => (false, Some(format!("{error:#}"))),
                        },
                        None => (
                            false,
                            Some("this Agent has no Workspace registry configured".to_string()),
                        ),
                    };
                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": {
                            "request_id": request_id,
                            "command": "workspace.delete",
                            "success": success,
                            "error": error,
                        }
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    "agent.session.sandbox.preflight" => "agent.session.sandbox.preflight" => 1 => Query => {
                    let payload: ServerSessionSandboxPreflightPayload =
                        match serde_json::from_value(msg.payload.clone()) {
                            Ok(payload) => payload,
                            Err(e) => {
                                warn!("Invalid agent.session.sandbox.preflight payload: {e}");
                                let response = serde_json::json!({
                                    "msg_type": "server.agent.command-response",
                                    "id": uuid::Uuid::new_v4().to_string(),
                                    "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                                    "payload": {
                                        "request_id": str_field(&msg.payload, "request_id"),
                                        "command": "session.sandbox.preflight",
                                        "success": false,
                                        "error": format!("invalid payload: {e}"),
                                    }
                                });
                                responses.send(WsMessage::Text(response.to_string())).await?;
                                return Ok(());
                            }
                        };
                    let request_id = payload.request_id.clone();
                    let result = agent
                        .tmux
                        .sandbox_preflight(
                            crate::tmux::sandbox_context::SandboxPreflightInput {
                                session_name: &payload.session_name,
                                generation: &payload.generation,
                                probe_generation: &payload.probe_generation,
                                draft: &payload.policy,
                                images: &payload.images,
                                project_location: payload.project_location.as_deref(),
                                working_dir: &payload.working_dir,
                            },
                        )
                        .await;
                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": {
                            "request_id": request_id,
                            "command": "session.sandbox.preflight",
                            "success": true,
                            "result": result,
                        }
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    "agent.session.sandbox.enter" => "agent.session.sandbox.enter" => 1 => Key(sandbox_session_by_name(&msg.payload)) => {
                    let payload: ServerSessionSandboxEnterPayload =
                        match serde_json::from_value(msg.payload.clone()) {
                            Ok(payload) => payload,
                            Err(e) => {
                                warn!("Invalid agent.session.sandbox.enter payload: {e}");
                                let response = serde_json::json!({
                                    "msg_type": "server.agent.command-response",
                                    "id": uuid::Uuid::new_v4().to_string(),
                                    "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                                    "payload": {
                                        "request_id": str_field(&msg.payload, "request_id"),
                                        "command": "session.sandbox.enter",
                                        "success": false,
                                        "error": format!("invalid payload: {e}"),
                                    }
                                });
                                responses.send(WsMessage::Text(response.to_string())).await?;
                                return Ok(());
                            }
                        };
                    let request_id = payload.request_id.clone();
                    let result = agent
                        .tmux
                        .sandbox_enter(crate::tmux::sandbox_context::SandboxEnterInput {
                            session_name: &payload.session_name,
                            generation: &payload.generation,
                            probe_generation: &payload.probe_generation,
                            enter_id: &payload.enter_id,
                            draft: &payload.policy,
                            images: &payload.images,
                            project_location: payload.project_location.as_deref(),
                            server_url: &agent.server_url,
                            server_auth_token: &agent.auth_token,
                            working_dir: &payload.working_dir,
                        })
                        .await;
                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": {
                            "request_id": request_id,
                            "command": "session.sandbox.enter",
                            "success": true,
                            "result": result,
                        }
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    "agent.session.sandbox.return-to-native" => "agent.session.sandbox.return-to-native" => 1 => Key(sandbox_session_by_name(&msg.payload)) => {
                    let payload: ServerSessionSandboxReturnPayload =
                        match serde_json::from_value(msg.payload.clone()) {
                            Ok(payload) => payload,
                            Err(e) => {
                                warn!("Invalid agent.session.sandbox.return-to-native payload: {e}");
                                let response = serde_json::json!({
                                    "msg_type": "server.agent.command-response",
                                    "id": uuid::Uuid::new_v4().to_string(),
                                    "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                                    "payload": {
                                        "request_id": str_field(&msg.payload, "request_id"),
                                        "command": "session.sandbox.return-to-native",
                                        "success": false,
                                        "error": format!("invalid payload: {e}"),
                                    }
                                });
                                responses.send(WsMessage::Text(response.to_string())).await?;
                                return Ok(());
                            }
                        };
                    let request_id = payload.request_id.clone();
                    let result = agent
                        .tmux
                        .sandbox_return_to_native(&payload.session_name)
                        .await;
                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": {
                            "request_id": request_id,
                            "command": "session.sandbox.return-to-native",
                            "success": true,
                            "result": result,
                        }
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    "agent.session.sandbox.focus" => "agent.session.sandbox.focus" => 1 => Key(sandbox_session_by_name(&msg.payload)) => {
                    let payload: ServerSessionSandboxFocusPayload =
                        match serde_json::from_value(msg.payload.clone()) {
                            Ok(payload) => payload,
                            Err(e) => {
                                warn!("Invalid agent.session.sandbox.focus payload: {e}");
                                let response = serde_json::json!({
                                    "msg_type": "server.agent.command-response",
                                    "id": uuid::Uuid::new_v4().to_string(),
                                    "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                                    "payload": {
                                        "request_id": str_field(&msg.payload, "request_id"),
                                        "command": "session.sandbox.focus",
                                        "success": false,
                                        "error": format!("invalid payload: {e}"),
                                    }
                                });
                                responses.send(WsMessage::Text(response.to_string())).await?;
                                return Ok(());
                            }
                        };
                    let request_id = payload.request_id.clone();
                    let result = agent
                        .tmux
                        .sandbox_focus(&payload.session_name, &payload.pane_id)
                        .await;
                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": {
                            "request_id": request_id,
                            "command": "session.sandbox.focus",
                            "success": true,
                            "result": result,
                        }
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    "agent.session.report" => "agent.session.report" => 1 => Query => {
                    let request_id = str_field(&msg.payload, "request_id");

                    // An empty list is a legitimate answer ("no sessions here"),
                    // not a failure — `list_sessions` already maps tmux's
                    // "no server running" to an empty Vec. Only report the raw
                    // fields; the server derives status from `attached_clients`
                    // so the rule lives in exactly one place.
                    let (sessions, list_error) = match agent.tmux.list_sessions().await {
                        Ok(mut sessions) => {
                            attach_session_summaries(&agent.session_metadata, &mut sessions).await;
                            (sessions, None)
                        }
                        Err(e) => {
                            warn!("tmux list-sessions failed: {:#}", e);
                            // A listing failure is not "no sessions": reporting
                            // an empty successful set would let the Server
                            // delete live recovery rows and Project bindings.
                            (Vec::new(), Some(e.to_string()))
                        }
                    };

                    debug!(
                        "Server requested session list: returning {} session(s)",
                        sessions.len()
                    );

                    let sessions_json: Vec<serde_json::Value> = sessions
                        .iter()
                        .map(|s| {
                            serde_json::json!({
                                "name": s.name,
                                "created_at": s.created_at,
                                "window_count": s.window_count,
                                "attached_clients": s.attached_clients,
                                "foreground_command": s.foreground_command,
                                "working_dir": s.working_dir,
                                "instance_id": s.instance_id,
                                "metadata": s.metadata,
                            })
                        })
                        .collect();

                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": {
                            "request_id": request_id,
                            "command": "sessions.list",
                            "success": list_error.is_none(),
                            "error": list_error,
                            "sessions": sessions_json,
                        }
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    // One authorized call of an Extension-contributed MCP Tool (#3778). The
    // Server has already authenticated the caller and checked this Agent's
    // advertised manifest; the Agent still proves the named target is itself
    // and executes through exactly the catalog its own MCP endpoint serves.
    //
    // Read-only lane admission for P1: contributed Tools have no per-Tool
    // policy declaration yet. #3779's control Tools add the owner-specific
    // session routing key when they introduce mutation contributions.
    "agent.mcp.tool.call" => "agent.mcp.tool.call" => 1 => Query => {
                    let request_id = str_field(&msg.payload, "request_id");
                    let reply = match (agent.mcp_catalog.as_ref(), agent.mcp_tool_context.as_ref()) {
                        (Some(catalog), Some(context)) => {
                            match serde_json::from_value::<McpToolCallPayload>(msg.payload.clone()) {
                                Ok(call) => crate::mcp_call::execute_contributed_tool(
                                    catalog,
                                    context,
                                    &agent.agent_id,
                                    &call,
                                )
                                .await,
                                Err(error) => McpToolCallReply::failure(
                                    "invalid_argument",
                                    format!("the call does not match its contract: {error}"),
                                ),
                            }
                        }
                        _ => McpToolCallReply::failure(
                            "unavailable",
                            "this Agent has no composed contribution catalog",
                        ),
                    };
                    let mut payload = match serde_json::to_value(&reply) {
                        Ok(payload) => payload,
                        Err(_) => serde_json::json!({
                            "success": false,
                            "error": {
                                "kind": "backend",
                                "message": "the Tool reply could not be serialized",
                            },
                        }),
                    };
                    if let Some(object) = payload.as_object_mut() {
                        object.insert("request_id".to_string(), serde_json::json!(request_id));
                        object.insert("command".to_string(), serde_json::json!("mcp.tool.call"));
                    }
                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": payload,
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    // One exact approved Skill package for a capability this Agent advertises
    // (#4768). The Server requests it only after verifying the announcement; the
    // Agent serves exactly the bytes its own catalog publishes and refuses any
    // other identity, so an announced digest can never be satisfied by a
    // different package.
    "agent.mcp.skill.fetch" => "agent.mcp.skill.fetch" => 1 => Query => {
                    let request_id = str_field(&msg.payload, "request_id");
                    let reply = match agent.mcp_catalog.as_ref() {
                        Some(catalog) => {
                            match serde_json::from_value::<McpSkillFetchPayload>(msg.payload.clone()) {
                                Ok(fetch) if fetch.agent_id == agent.agent_id => {
                                    let snapshot = catalog.snapshot();
                                    match snapshot.skills().package(&fetch.root_name) {
                                        Some(package)
                                            if package.owner_id() == fetch.owner_id
                                                && package.owner_version()
                                                    == fetch.owner_version
                                                && package.content_digest()
                                                    == fetch.content_digest =>
                                        {
                                            if package.byte_size()
                                                > nession_mcp::skills::MAX_TRANSFER_BYTES
                                            {
                                                McpSkillPackageReply::failure(
                                                    "unavailable",
                                                    format!(
                                                        "`{}` is {} bytes, above the {} byte internal transfer bound; it cannot be delivered in one message",
                                                        fetch.root_name,
                                                        package.byte_size(),
                                                        nession_mcp::skills::MAX_TRANSFER_BYTES
                                                    ),
                                                )
                                            } else {
                                                use base64::Engine as _;
                                                let files = package
                                                    .entries()
                                                    .map(|entry| McpSkillPackageFile {
                                                        path: entry.path.clone(),
                                                        content_base64:
                                                            base64::engine::general_purpose::STANDARD
                                                                .encode(entry.bytes.as_ref()),
                                                    })
                                                    .collect();
                                                McpSkillPackageReply::delivered(
                                                    McpSkillPackagePayload {
                                                        owner_id: package.owner_id().to_string(),
                                                        root_name: package.root_name().to_string(),
                                                        owner_version: package
                                                            .owner_version()
                                                            .to_string(),
                                                        content_digest: package.content_digest(),
                                                        files,
                                                    },
                                                )
                                            }
                                        }
                                        Some(_) => McpSkillPackageReply::failure(
                                            "not_found",
                                            format!(
                                                "this Agent does not publish `{}` at the requested identity and digest",
                                                fetch.root_name
                                            ),
                                        ),
                                        None => McpSkillPackageReply::failure(
                                            "not_found",
                                            format!(
                                                "this Agent publishes no product Skill `{}`",
                                                fetch.root_name
                                            ),
                                        ),
                                    }
                                }
                                Ok(fetch) => McpSkillPackageReply::failure(
                                    "invalid_argument",
                                    format!(
                                        "this Agent is '{}', not '{}'",
                                        agent.agent_id, fetch.agent_id
                                    ),
                                ),
                                Err(error) => McpSkillPackageReply::failure(
                                    "invalid_argument",
                                    format!("the fetch does not match its contract: {error}"),
                                ),
                            }
                        }
                        None => McpSkillPackageReply::failure(
                            "unavailable",
                            "this Agent has no composed contribution catalog",
                        ),
                    };
                    // The serialized reply — paths, base64 and envelope — is
                    // what must fit one frame; a reply that would not is a
                    // named refusal, not an oversized message.
                    let reply = nession_mcp::skills::bounded_transfer_reply(reply);
                    let mut payload = match serde_json::to_value(&reply) {
                        Ok(payload) => payload,
                        Err(_) => serde_json::json!({
                            "success": false,
                            "error": {
                                "kind": "backend",
                                "message": "the package reply could not be serialized",
                            },
                        }),
                    };
                    if let Some(object) = payload.as_object_mut() {
                        object.insert(
                            "request_id".to_string(),
                            serde_json::json!(request_id),
                        );
                        object.insert(
                            "command".to_string(),
                            serde_json::json!("mcp.skill.fetch"),
                        );
                    }
                    let response = serde_json::json!({
                        "msg_type": "server.agent.command-response",
                        "id": uuid::Uuid::new_v4().to_string(),
                        "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                        "payload": payload,
                    });
                    responses.send(WsMessage::Text(response.to_string())).await?;
    }
    // ── Non-project, user-level Skills Management (#3251) ──────────────────
    "agent.skills.adapters" => "agent.skills.adapters" => 1 => Query => {
        let request_id = str_field(&msg.payload, "request_id");
        let body = match serde_json::from_value::<nession_protocol::contracts::skills::v1::SkillsContextRequest>(msg.payload.clone()) {
            Ok(req) => match crate::ai_context::context::resolve_authorized_session_context(&agent.agent_id, &agent.tmux, &req.session_id, &req.expected_instance_id).await {
                Ok(ctx) => serde_json::to_value(agent.skills_manager.list_adapters(&ctx)).unwrap_or_default(),
                Err(err) => {
                    let dom = crate::skills::SkillDomainError::from(err);
                    serde_json::to_value(nession_protocol::contracts::skills::v1::SkillsAdaptersResponse {
                        session_id: req.session_id, instance_id: req.expected_instance_id, ok: false,
                        context_key: None, os_user: None, adapters: Vec::new(), error: Some(dom.into_proto()),
                    }).unwrap_or_default()
                }
            },
            Err(e) => serde_json::to_value(nession_protocol::contracts::skills::v1::SkillsAdaptersResponse {
                session_id: str_field(&msg.payload, "session_id"), instance_id: str_field(&msg.payload, "expected_instance_id"), ok: false,
                context_key: None, os_user: None, adapters: Vec::new(),
                error: Some(nession_protocol::contracts::skills::v1::SkillError::new(nession_protocol::contracts::skills::v1::SkillErrorKind::InvalidRequest, e.to_string())),
            }).unwrap_or_default(),
        };
        reply_skills_json(responses, request_id, "skills.adapters", body).await?;
    }
    "agent.skills.list" => "agent.skills.list" => 1 => Query => {
        let request_id = str_field(&msg.payload, "request_id");
        let body = match serde_json::from_value::<nession_protocol::contracts::skills::v1::SkillsContextRequest>(msg.payload.clone()) {
            Ok(req) => match crate::ai_context::context::resolve_authorized_session_context(&agent.agent_id, &agent.tmux, &req.session_id, &req.expected_instance_id).await {
                Ok(ctx) => serde_json::to_value(agent.skills_manager.list_skills(&ctx)).unwrap_or_default(),
                Err(err) => {
                    let dom = crate::skills::SkillDomainError::from(err);
                    serde_json::to_value(nession_protocol::contracts::skills::v1::SkillsListResponse {
                        session_id: req.session_id, instance_id: req.expected_instance_id, ok: false,
                        context_key: None, os_user: None, adapters: Vec::new(), groups: Vec::new(), partial_errors: Vec::new(), error: Some(dom.into_proto()),
                    }).unwrap_or_default()
                }
            },
            Err(e) => serde_json::to_value(nession_protocol::contracts::skills::v1::SkillsListResponse {
                session_id: str_field(&msg.payload, "session_id"), instance_id: str_field(&msg.payload, "expected_instance_id"), ok: false,
                context_key: None, os_user: None, adapters: Vec::new(), groups: Vec::new(), partial_errors: Vec::new(),
                error: Some(nession_protocol::contracts::skills::v1::SkillError::new(nession_protocol::contracts::skills::v1::SkillErrorKind::InvalidRequest, e.to_string())),
            }).unwrap_or_default(),
        };
        reply_skills_json(responses, request_id, "skills.list", body).await?;
    }
    "agent.skills.get" => "agent.skills.get" => 1 => Query => {
        let request_id = str_field(&msg.payload, "request_id");
        let body = match serde_json::from_value::<nession_protocol::contracts::skills::v1::SkillsGetRequest>(msg.payload.clone()) {
            Ok(req) => match crate::ai_context::context::resolve_authorized_session_context(&agent.agent_id, &agent.tmux, &req.session_id, &req.expected_instance_id).await {
                Ok(ctx) => serde_json::to_value(agent.skills_manager.get_skill(&ctx, &req.skill_instance_id)).unwrap_or_default(),
                Err(err) => {
                    let dom = crate::skills::SkillDomainError::from(err);
                    serde_json::to_value(nession_protocol::contracts::skills::v1::SkillsGetResponse {
                        session_id: req.session_id, instance_id: req.expected_instance_id, ok: false, detail: None, error: Some(dom.into_proto()),
                    }).unwrap_or_default()
                }
            },
            Err(e) => serde_json::to_value(nession_protocol::contracts::skills::v1::SkillsGetResponse {
                session_id: str_field(&msg.payload, "session_id"), instance_id: str_field(&msg.payload, "expected_instance_id"), ok: false, detail: None,
                error: Some(nession_protocol::contracts::skills::v1::SkillError::new(nession_protocol::contracts::skills::v1::SkillErrorKind::InvalidRequest, e.to_string())),
            }).unwrap_or_default(),
        };
        reply_skills_json(responses, request_id, "skills.get", body).await?;
    }
    "agent.skills.install" => "agent.skills.install" => 1 => Key(ai_resource_session_by_id(&msg.payload)) => {
        let request_id = str_field(&msg.payload, "request_id");
        let body = match serde_json::from_value::<nession_protocol::contracts::skills::v1::SkillsInstallRequest>(msg.payload.clone()) {
            Ok(req) => match crate::ai_context::context::resolve_authorized_session_context(&agent.agent_id, &agent.tmux, &req.session_id, &req.expected_instance_id).await {
                Ok(ctx) => serde_json::to_value(agent.skills_manager.install_skill(&ctx, req.adapter, req.source).await).unwrap_or_default(),
                Err(err) => {
                    let dom = crate::skills::SkillDomainError::from(err);
                    serde_json::to_value(nession_protocol::contracts::skills::v1::SkillsMutationResponse {
                        session_id: req.session_id, instance_id: req.expected_instance_id, ok: false, detail: None, affected_locations: Vec::new(), message: None, error: Some(dom.into_proto()),
                    }).unwrap_or_default()
                }
            },
            Err(e) => serde_json::to_value(nession_protocol::contracts::skills::v1::SkillsMutationResponse {
                session_id: str_field(&msg.payload, "session_id"), instance_id: str_field(&msg.payload, "expected_instance_id"), ok: false, detail: None, affected_locations: Vec::new(), message: None,
                error: Some(nession_protocol::contracts::skills::v1::SkillError::new(nession_protocol::contracts::skills::v1::SkillErrorKind::InvalidRequest, e.to_string())),
            }).unwrap_or_default(),
        };
        reply_skills_json(responses, request_id, "skills.install", body).await?;
    }
    "agent.skills.update" => "agent.skills.update" => 1 => Key(ai_resource_session_by_id(&msg.payload)) => {
        let request_id = str_field(&msg.payload, "request_id");
        let body = match serde_json::from_value::<nession_protocol::contracts::skills::v1::SkillsUpdateRequest>(msg.payload.clone()) {
            Ok(req) => match crate::ai_context::context::resolve_authorized_session_context(&agent.agent_id, &agent.tmux, &req.session_id, &req.expected_instance_id).await {
                Ok(ctx) => serde_json::to_value(agent.skills_manager.update_skill(&ctx, &req.skill_instance_id, &req.expected_revision, req.skill_md, req.git_commit_sha, req.confirm_external).await).unwrap_or_default(),
                Err(err) => {
                    let dom = crate::skills::SkillDomainError::from(err);
                    serde_json::to_value(nession_protocol::contracts::skills::v1::SkillsMutationResponse {
                        session_id: req.session_id, instance_id: req.expected_instance_id, ok: false, detail: None, affected_locations: Vec::new(), message: None, error: Some(dom.into_proto()),
                    }).unwrap_or_default()
                }
            },
            Err(e) => serde_json::to_value(nession_protocol::contracts::skills::v1::SkillsMutationResponse {
                session_id: str_field(&msg.payload, "session_id"), instance_id: str_field(&msg.payload, "expected_instance_id"), ok: false, detail: None, affected_locations: Vec::new(), message: None,
                error: Some(nession_protocol::contracts::skills::v1::SkillError::new(nession_protocol::contracts::skills::v1::SkillErrorKind::InvalidRequest, e.to_string())),
            }).unwrap_or_default(),
        };
        reply_skills_json(responses, request_id, "skills.update", body).await?;
    }
    "agent.skills.remove" => "agent.skills.remove" => 1 => Key(ai_resource_session_by_id(&msg.payload)) => {
        let request_id = str_field(&msg.payload, "request_id");
        let body = match serde_json::from_value::<nession_protocol::contracts::skills::v1::SkillsRemoveRequest>(msg.payload.clone()) {
            Ok(req) => match crate::ai_context::context::resolve_authorized_session_context(&agent.agent_id, &agent.tmux, &req.session_id, &req.expected_instance_id).await {
                Ok(ctx) => serde_json::to_value(agent.skills_manager.remove_skill(&ctx, &req.skill_instance_id, &req.expected_revision, req.confirm_external)).unwrap_or_default(),
                Err(err) => {
                    let dom = crate::skills::SkillDomainError::from(err);
                    serde_json::to_value(nession_protocol::contracts::skills::v1::SkillsRemoveResponse {
                        session_id: req.session_id, instance_id: req.expected_instance_id, ok: false, removed_link_only: false, message: None, error: Some(dom.into_proto()),
                    }).unwrap_or_default()
                }
            },
            Err(e) => serde_json::to_value(nession_protocol::contracts::skills::v1::SkillsRemoveResponse {
                session_id: str_field(&msg.payload, "session_id"), instance_id: str_field(&msg.payload, "expected_instance_id"), ok: false, removed_link_only: false, message: None,
                error: Some(nession_protocol::contracts::skills::v1::SkillError::new(nession_protocol::contracts::skills::v1::SkillErrorKind::InvalidRequest, e.to_string())),
            }).unwrap_or_default(),
        };
        reply_skills_json(responses, request_id, "skills.remove", body).await?;
    }
    "agent.skills.files-list" => "agent.skills.files-list" => 1 => Query => {
        let request_id = str_field(&msg.payload, "request_id");
        let body = match serde_json::from_value::<nession_protocol::contracts::skills::v1::SkillsFilesListRequest>(msg.payload.clone()) {
            Ok(req) => match crate::ai_context::context::resolve_authorized_session_context(&agent.agent_id, &agent.tmux, &req.session_id, &req.expected_instance_id).await {
                Ok(ctx) => serde_json::to_value(agent.skills_manager.list_skill_files(&ctx, &req.skill_instance_id)).unwrap_or_default(),
                Err(err) => {
                    let dom = crate::skills::SkillDomainError::from(err);
                    serde_json::to_value(nession_protocol::contracts::skills::v1::SkillsFilesListResponse {
                        session_id: req.session_id, instance_id: req.expected_instance_id, ok: false, files: Vec::new(), error: Some(dom.into_proto()),
                    }).unwrap_or_default()
                }
            },
            Err(e) => serde_json::to_value(nession_protocol::contracts::skills::v1::SkillsFilesListResponse {
                session_id: str_field(&msg.payload, "session_id"), instance_id: str_field(&msg.payload, "expected_instance_id"), ok: false, files: Vec::new(),
                error: Some(nession_protocol::contracts::skills::v1::SkillError::new(nession_protocol::contracts::skills::v1::SkillErrorKind::InvalidRequest, e.to_string())),
            }).unwrap_or_default(),
        };
        reply_skills_json(responses, request_id, "skills.files-list", body).await?;
    }
    "agent.skills.file-read" => "agent.skills.file-read" => 1 => Query => {
        let request_id = str_field(&msg.payload, "request_id");
        let body = match serde_json::from_value::<nession_protocol::contracts::skills::v1::SkillsFileReadRequest>(msg.payload.clone()) {
            Ok(req) => match crate::ai_context::context::resolve_authorized_session_context(&agent.agent_id, &agent.tmux, &req.session_id, &req.expected_instance_id).await {
                Ok(ctx) => serde_json::to_value(agent.skills_manager.read_skill_file(&ctx, &req.skill_instance_id, &req.relative_path)).unwrap_or_default(),
                Err(err) => {
                    let dom = crate::skills::SkillDomainError::from(err);
                    serde_json::to_value(nession_protocol::contracts::skills::v1::SkillsFileReadResponse {
                        session_id: req.session_id, instance_id: req.expected_instance_id, ok: false, relative_path: None, content: None, truncated: false, size_bytes: 0, error: Some(dom.into_proto()),
                    }).unwrap_or_default()
                }
            },
            Err(e) => serde_json::to_value(nession_protocol::contracts::skills::v1::SkillsFileReadResponse {
                session_id: str_field(&msg.payload, "session_id"), instance_id: str_field(&msg.payload, "expected_instance_id"), ok: false, relative_path: None, content: None, truncated: false, size_bytes: 0,
                error: Some(nession_protocol::contracts::skills::v1::SkillError::new(nession_protocol::contracts::skills::v1::SkillErrorKind::InvalidRequest, e.to_string())),
            }).unwrap_or_default(),
        };
        reply_skills_json(responses, request_id, "skills.file-read", body).await?;
    }
    "agent.skills.share-preview" => "agent.skills.share-preview" => 1 => Query => {
        let request_id = str_field(&msg.payload, "request_id");
        let body = match serde_json::from_value::<nession_protocol::contracts::skills::v1::SkillsSharePreviewRequest>(msg.payload.clone()) {
            Ok(req) => match crate::ai_context::context::resolve_authorized_session_context(&agent.agent_id, &agent.tmux, &req.session_id, &req.expected_instance_id).await {
                Ok(ctx) => serde_json::to_value(agent.skills_manager.share_preview(&ctx, &req.source_instance_id, req.target_adapter, req.requested_mode)).unwrap_or_default(),
                Err(err) => {
                    let dom = crate::skills::SkillDomainError::from(err);
                    serde_json::to_value(nession_protocol::contracts::skills::v1::SkillsSharePreviewResponse {
                        session_id: req.session_id, instance_id: req.expected_instance_id, ok: false, preview: None, error: Some(dom.into_proto()),
                    }).unwrap_or_default()
                }
            },
            Err(e) => serde_json::to_value(nession_protocol::contracts::skills::v1::SkillsSharePreviewResponse {
                session_id: str_field(&msg.payload, "session_id"), instance_id: str_field(&msg.payload, "expected_instance_id"), ok: false, preview: None,
                error: Some(nession_protocol::contracts::skills::v1::SkillError::new(nession_protocol::contracts::skills::v1::SkillErrorKind::InvalidRequest, e.to_string())),
            }).unwrap_or_default(),
        };
        reply_skills_json(responses, request_id, "skills.share-preview", body).await?;
    }
    "agent.skills.share-apply" => "agent.skills.share-apply" => 1 => Key(ai_resource_session_by_id(&msg.payload)) => {
        let request_id = str_field(&msg.payload, "request_id");
        let body = match serde_json::from_value::<nession_protocol::contracts::skills::v1::SkillsShareApplyRequest>(msg.payload.clone()) {
            Ok(req) => match crate::ai_context::context::resolve_authorized_session_context(&agent.agent_id, &agent.tmux, &req.session_id, &req.expected_instance_id).await {
                Ok(ctx) => serde_json::to_value(agent.skills_manager.share_apply(&ctx, &req.preview_token, &req.idempotency_key)).unwrap_or_default(),
                Err(err) => {
                    let dom = crate::skills::SkillDomainError::from(err);
                    serde_json::to_value(nession_protocol::contracts::skills::v1::SkillsMutationResponse {
                        session_id: req.session_id, instance_id: req.expected_instance_id, ok: false, detail: None, affected_locations: Vec::new(), message: None, error: Some(dom.into_proto()),
                    }).unwrap_or_default()
                }
            },
            Err(e) => serde_json::to_value(nession_protocol::contracts::skills::v1::SkillsMutationResponse {
                session_id: str_field(&msg.payload, "session_id"), instance_id: str_field(&msg.payload, "expected_instance_id"), ok: false, detail: None, affected_locations: Vec::new(), message: None,
                error: Some(nession_protocol::contracts::skills::v1::SkillError::new(nession_protocol::contracts::skills::v1::SkillErrorKind::InvalidRequest, e.to_string())),
            }).unwrap_or_default(),
        };
        reply_skills_json(responses, request_id, "skills.share-apply", body).await?;
    }
    "agent.skills.share-remove" => "agent.skills.share-remove" => 1 => Key(ai_resource_session_by_id(&msg.payload)) => {
        let request_id = str_field(&msg.payload, "request_id");
        let body = match serde_json::from_value::<nession_protocol::contracts::skills::v1::SkillsShareRemoveRequest>(msg.payload.clone()) {
            Ok(req) => match crate::ai_context::context::resolve_authorized_session_context(&agent.agent_id, &agent.tmux, &req.session_id, &req.expected_instance_id).await {
                Ok(ctx) => serde_json::to_value(agent.skills_manager.share_remove(&ctx, &req.skill_instance_id, &req.expected_revision)).unwrap_or_default(),
                Err(err) => {
                    let dom = crate::skills::SkillDomainError::from(err);
                    serde_json::to_value(nession_protocol::contracts::skills::v1::SkillsRemoveResponse {
                        session_id: req.session_id, instance_id: req.expected_instance_id, ok: false, removed_link_only: false, message: None, error: Some(dom.into_proto()),
                    }).unwrap_or_default()
                }
            },
            Err(e) => serde_json::to_value(nession_protocol::contracts::skills::v1::SkillsRemoveResponse {
                session_id: str_field(&msg.payload, "session_id"), instance_id: str_field(&msg.payload, "expected_instance_id"), ok: false, removed_link_only: false, message: None,
                error: Some(nession_protocol::contracts::skills::v1::SkillError::new(nession_protocol::contracts::skills::v1::SkillErrorKind::InvalidRequest, e.to_string())),
            }).unwrap_or_default(),
        };
        reply_skills_json(responses, request_id, "skills.share-remove", body).await?;
    }
    "agent.skills.share-resync" => "agent.skills.share-resync" => 1 => Key(ai_resource_session_by_id(&msg.payload)) => {
        let request_id = str_field(&msg.payload, "request_id");
        let body = match serde_json::from_value::<nession_protocol::contracts::skills::v1::SkillsShareResyncRequest>(msg.payload.clone()) {
            Ok(req) => match crate::ai_context::context::resolve_authorized_session_context(&agent.agent_id, &agent.tmux, &req.session_id, &req.expected_instance_id).await {
                Ok(ctx) => serde_json::to_value(agent.skills_manager.share_resync(&ctx, &req.skill_instance_id, &req.expected_revision)).unwrap_or_default(),
                Err(err) => {
                    let dom = crate::skills::SkillDomainError::from(err);
                    serde_json::to_value(nession_protocol::contracts::skills::v1::SkillsMutationResponse {
                        session_id: req.session_id, instance_id: req.expected_instance_id, ok: false, detail: None, affected_locations: Vec::new(), message: None, error: Some(dom.into_proto()),
                    }).unwrap_or_default()
                }
            },
            Err(e) => serde_json::to_value(nession_protocol::contracts::skills::v1::SkillsMutationResponse {
                session_id: str_field(&msg.payload, "session_id"), instance_id: str_field(&msg.payload, "expected_instance_id"), ok: false, detail: None, affected_locations: Vec::new(), message: None,
                error: Some(nession_protocol::contracts::skills::v1::SkillError::new(nession_protocol::contracts::skills::v1::SkillErrorKind::InvalidRequest, e.to_string())),
            }).unwrap_or_default(),
        };
        reply_skills_json(responses, request_id, "skills.share-resync", body).await?;
    }
    // ── Non-project, user-level MCP Configuration Management (#3251) ───────
    "agent.mcp-config.adapters" => "agent.mcp-config.adapters" => 1 => Query => {
        let request_id = str_field(&msg.payload, "request_id");
        let body = match serde_json::from_value::<nession_protocol::contracts::mcp_config::v1::McpConfigContextRequest>(msg.payload.clone()) {
            Ok(req) => match crate::ai_context::context::resolve_authorized_session_context(&agent.agent_id, &agent.tmux, &req.session_id, &req.expected_instance_id).await {
                Ok(ctx) => serde_json::to_value(agent.mcp_config_manager.list_adapters(&ctx)).unwrap_or_default(),
                Err(err) => {
                    let dom = crate::mcp_config::McpConfigDomainError::from(err);
                    serde_json::to_value(nession_protocol::contracts::mcp_config::v1::McpConfigAdaptersResponse {
                        session_id: req.session_id, instance_id: req.expected_instance_id, ok: false,
                        context_key: None, os_user: None, adapters: Vec::new(), error: Some(dom.into_proto()),
                    }).unwrap_or_default()
                }
            },
            Err(e) => serde_json::to_value(nession_protocol::contracts::mcp_config::v1::McpConfigAdaptersResponse {
                session_id: str_field(&msg.payload, "session_id"), instance_id: str_field(&msg.payload, "expected_instance_id"), ok: false,
                context_key: None, os_user: None, adapters: Vec::new(),
                error: Some(nession_protocol::contracts::mcp_config::v1::McpConfigError::new(nession_protocol::contracts::mcp_config::v1::McpConfigErrorKind::InvalidRequest, e.to_string())),
            }).unwrap_or_default(),
        };
        reply_mcp_config_json(responses, request_id, "mcp-config.adapters", body).await?;
    }
    "agent.mcp-config.list" => "agent.mcp-config.list" => 1 => Query => {
        let request_id = str_field(&msg.payload, "request_id");
        let body = match serde_json::from_value::<nession_protocol::contracts::mcp_config::v1::McpConfigContextRequest>(msg.payload.clone()) {
            Ok(req) => match crate::ai_context::context::resolve_authorized_session_context(&agent.agent_id, &agent.tmux, &req.session_id, &req.expected_instance_id).await {
                Ok(ctx) => serde_json::to_value(agent.mcp_config_manager.list_configs(&ctx)).unwrap_or_default(),
                Err(err) => {
                    let dom = crate::mcp_config::McpConfigDomainError::from(err);
                    serde_json::to_value(nession_protocol::contracts::mcp_config::v1::McpConfigListResponse {
                        session_id: req.session_id, instance_id: req.expected_instance_id, ok: false,
                        context_key: None, os_user: None, adapters: Vec::new(), groups: Vec::new(), partial_errors: Vec::new(), error: Some(dom.into_proto()),
                    }).unwrap_or_default()
                }
            },
            Err(e) => serde_json::to_value(nession_protocol::contracts::mcp_config::v1::McpConfigListResponse {
                session_id: str_field(&msg.payload, "session_id"), instance_id: str_field(&msg.payload, "expected_instance_id"), ok: false,
                context_key: None, os_user: None, adapters: Vec::new(), groups: Vec::new(), partial_errors: Vec::new(),
                error: Some(nession_protocol::contracts::mcp_config::v1::McpConfigError::new(nession_protocol::contracts::mcp_config::v1::McpConfigErrorKind::InvalidRequest, e.to_string())),
            }).unwrap_or_default(),
        };
        reply_mcp_config_json(responses, request_id, "mcp-config.list", body).await?;
    }
    "agent.mcp-config.get" => "agent.mcp-config.get" => 1 => Query => {
        let request_id = str_field(&msg.payload, "request_id");
        let body = match serde_json::from_value::<nession_protocol::contracts::mcp_config::v1::McpConfigGetRequest>(msg.payload.clone()) {
            Ok(req) => match crate::ai_context::context::resolve_authorized_session_context(&agent.agent_id, &agent.tmux, &req.session_id, &req.expected_instance_id).await {
                Ok(ctx) => serde_json::to_value(agent.mcp_config_manager.get_config(&ctx, &req.config_instance_id)).unwrap_or_default(),
                Err(err) => {
                    let dom = crate::mcp_config::McpConfigDomainError::from(err);
                    serde_json::to_value(nession_protocol::contracts::mcp_config::v1::McpConfigGetResponse {
                        session_id: req.session_id, instance_id: req.expected_instance_id, ok: false, detail: None, error: Some(dom.into_proto()),
                    }).unwrap_or_default()
                }
            },
            Err(e) => serde_json::to_value(nession_protocol::contracts::mcp_config::v1::McpConfigGetResponse {
                session_id: str_field(&msg.payload, "session_id"), instance_id: str_field(&msg.payload, "expected_instance_id"), ok: false, detail: None,
                error: Some(nession_protocol::contracts::mcp_config::v1::McpConfigError::new(nession_protocol::contracts::mcp_config::v1::McpConfigErrorKind::InvalidRequest, e.to_string())),
            }).unwrap_or_default(),
        };
        reply_mcp_config_json(responses, request_id, "mcp-config.get", body).await?;
    }
    "agent.mcp-config.create" => "agent.mcp-config.create" => 1 => Key(ai_resource_session_by_id(&msg.payload)) => {
        let request_id = str_field(&msg.payload, "request_id");
        let body = match serde_json::from_value::<nession_protocol::contracts::mcp_config::v1::McpConfigCreateRequest>(msg.payload.clone()) {
            Ok(req) => match crate::ai_context::context::resolve_authorized_session_context(&agent.agent_id, &agent.tmux, &req.session_id, &req.expected_instance_id).await {
                Ok(ctx) => serde_json::to_value(agent.mcp_config_manager.create_config(&ctx, req.adapter, req.definition)).unwrap_or_default(),
                Err(err) => {
                    let dom = crate::mcp_config::McpConfigDomainError::from(err);
                    serde_json::to_value(nession_protocol::contracts::mcp_config::v1::McpConfigMutationResponse {
                        session_id: req.session_id, instance_id: req.expected_instance_id, ok: false, detail: None, message: None, error: Some(dom.into_proto()),
                    }).unwrap_or_default()
                }
            },
            Err(e) => serde_json::to_value(nession_protocol::contracts::mcp_config::v1::McpConfigMutationResponse {
                session_id: str_field(&msg.payload, "session_id"), instance_id: str_field(&msg.payload, "expected_instance_id"), ok: false, detail: None, message: None,
                error: Some(nession_protocol::contracts::mcp_config::v1::McpConfigError::new(nession_protocol::contracts::mcp_config::v1::McpConfigErrorKind::InvalidRequest, e.to_string())),
            }).unwrap_or_default(),
        };
        reply_mcp_config_json(responses, request_id, "mcp-config.create", body).await?;
    }
    "agent.mcp-config.update" => "agent.mcp-config.update" => 1 => Key(ai_resource_session_by_id(&msg.payload)) => {
        let request_id = str_field(&msg.payload, "request_id");
        let body = match serde_json::from_value::<nession_protocol::contracts::mcp_config::v1::McpConfigUpdateRequest>(msg.payload.clone()) {
            Ok(req) => match crate::ai_context::context::resolve_authorized_session_context(&agent.agent_id, &agent.tmux, &req.session_id, &req.expected_instance_id).await {
                Ok(ctx) => serde_json::to_value(agent.mcp_config_manager.update_config(&ctx, &req.config_instance_id, &req.expected_revision, req.definition, req.confirm_external)).unwrap_or_default(),
                Err(err) => {
                    let dom = crate::mcp_config::McpConfigDomainError::from(err);
                    serde_json::to_value(nession_protocol::contracts::mcp_config::v1::McpConfigMutationResponse {
                        session_id: req.session_id, instance_id: req.expected_instance_id, ok: false, detail: None, message: None, error: Some(dom.into_proto()),
                    }).unwrap_or_default()
                }
            },
            Err(e) => serde_json::to_value(nession_protocol::contracts::mcp_config::v1::McpConfigMutationResponse {
                session_id: str_field(&msg.payload, "session_id"), instance_id: str_field(&msg.payload, "expected_instance_id"), ok: false, detail: None, message: None,
                error: Some(nession_protocol::contracts::mcp_config::v1::McpConfigError::new(nession_protocol::contracts::mcp_config::v1::McpConfigErrorKind::InvalidRequest, e.to_string())),
            }).unwrap_or_default(),
        };
        reply_mcp_config_json(responses, request_id, "mcp-config.update", body).await?;
    }
    "agent.mcp-config.remove" => "agent.mcp-config.remove" => 1 => Key(ai_resource_session_by_id(&msg.payload)) => {
        let request_id = str_field(&msg.payload, "request_id");
        let body = match serde_json::from_value::<nession_protocol::contracts::mcp_config::v1::McpConfigRemoveRequest>(msg.payload.clone()) {
            Ok(req) => match crate::ai_context::context::resolve_authorized_session_context(&agent.agent_id, &agent.tmux, &req.session_id, &req.expected_instance_id).await {
                Ok(ctx) => serde_json::to_value(agent.mcp_config_manager.remove_config(&ctx, &req.config_instance_id, &req.expected_revision, req.confirm_external)).unwrap_or_default(),
                Err(err) => {
                    let dom = crate::mcp_config::McpConfigDomainError::from(err);
                    serde_json::to_value(nession_protocol::contracts::mcp_config::v1::McpConfigRemoveResponse {
                        session_id: req.session_id, instance_id: req.expected_instance_id, ok: false, message: None, error: Some(dom.into_proto()),
                    }).unwrap_or_default()
                }
            },
            Err(e) => serde_json::to_value(nession_protocol::contracts::mcp_config::v1::McpConfigRemoveResponse {
                session_id: str_field(&msg.payload, "session_id"), instance_id: str_field(&msg.payload, "expected_instance_id"), ok: false, message: None,
                error: Some(nession_protocol::contracts::mcp_config::v1::McpConfigError::new(nession_protocol::contracts::mcp_config::v1::McpConfigErrorKind::InvalidRequest, e.to_string())),
            }).unwrap_or_default(),
        };
        reply_mcp_config_json(responses, request_id, "mcp-config.remove", body).await?;
    }
    "agent.mcp-config.share-preview" => "agent.mcp-config.share-preview" => 1 => Query => {
        let request_id = str_field(&msg.payload, "request_id");
        let body = match serde_json::from_value::<nession_protocol::contracts::mcp_config::v1::McpConfigSharePreviewRequest>(msg.payload.clone()) {
            Ok(req) => match crate::ai_context::context::resolve_authorized_session_context(&agent.agent_id, &agent.tmux, &req.session_id, &req.expected_instance_id).await {
                Ok(ctx) => serde_json::to_value(agent.mcp_config_manager.share_preview(&ctx, &req.source_instance_id, req.target_adapter, req.target_name)).unwrap_or_default(),
                Err(err) => {
                    let dom = crate::mcp_config::McpConfigDomainError::from(err);
                    serde_json::to_value(nession_protocol::contracts::mcp_config::v1::McpConfigSharePreviewResponse {
                        session_id: req.session_id, instance_id: req.expected_instance_id, ok: false, preview: None, error: Some(dom.into_proto()),
                    }).unwrap_or_default()
                }
            },
            Err(e) => serde_json::to_value(nession_protocol::contracts::mcp_config::v1::McpConfigSharePreviewResponse {
                session_id: str_field(&msg.payload, "session_id"), instance_id: str_field(&msg.payload, "expected_instance_id"), ok: false, preview: None,
                error: Some(nession_protocol::contracts::mcp_config::v1::McpConfigError::new(nession_protocol::contracts::mcp_config::v1::McpConfigErrorKind::InvalidRequest, e.to_string())),
            }).unwrap_or_default(),
        };
        reply_mcp_config_json(responses, request_id, "mcp-config.share-preview", body).await?;
    }
    "agent.mcp-config.share-apply" => "agent.mcp-config.share-apply" => 1 => Key(ai_resource_session_by_id(&msg.payload)) => {
        let request_id = str_field(&msg.payload, "request_id");
        let body = match serde_json::from_value::<nession_protocol::contracts::mcp_config::v1::McpConfigShareApplyRequest>(msg.payload.clone()) {
            Ok(req) => match crate::ai_context::context::resolve_authorized_session_context(&agent.agent_id, &agent.tmux, &req.session_id, &req.expected_instance_id).await {
                Ok(ctx) => serde_json::to_value(agent.mcp_config_manager.share_apply(&ctx, &req.preview_token, &req.idempotency_key, req.explicit_credentials)).unwrap_or_default(),
                Err(err) => {
                    let dom = crate::mcp_config::McpConfigDomainError::from(err);
                    serde_json::to_value(nession_protocol::contracts::mcp_config::v1::McpConfigMutationResponse {
                        session_id: req.session_id, instance_id: req.expected_instance_id, ok: false, detail: None, message: None, error: Some(dom.into_proto()),
                    }).unwrap_or_default()
                }
            },
            Err(e) => serde_json::to_value(nession_protocol::contracts::mcp_config::v1::McpConfigMutationResponse {
                session_id: str_field(&msg.payload, "session_id"), instance_id: str_field(&msg.payload, "expected_instance_id"), ok: false, detail: None, message: None,
                error: Some(nession_protocol::contracts::mcp_config::v1::McpConfigError::new(nession_protocol::contracts::mcp_config::v1::McpConfigErrorKind::InvalidRequest, e.to_string())),
            }).unwrap_or_default(),
        };
        reply_mcp_config_json(responses, request_id, "mcp-config.share-apply", body).await?;
    }
    "agent.mcp-config.share-remove" => "agent.mcp-config.share-remove" => 1 => Key(ai_resource_session_by_id(&msg.payload)) => {
        let request_id = str_field(&msg.payload, "request_id");
        let body = match serde_json::from_value::<nession_protocol::contracts::mcp_config::v1::McpConfigShareRemoveRequest>(msg.payload.clone()) {
            Ok(req) => match crate::ai_context::context::resolve_authorized_session_context(&agent.agent_id, &agent.tmux, &req.session_id, &req.expected_instance_id).await {
                Ok(ctx) => serde_json::to_value(agent.mcp_config_manager.share_remove(&ctx, &req.config_instance_id, &req.expected_revision)).unwrap_or_default(),
                Err(err) => {
                    let dom = crate::mcp_config::McpConfigDomainError::from(err);
                    serde_json::to_value(nession_protocol::contracts::mcp_config::v1::McpConfigRemoveResponse {
                        session_id: req.session_id, instance_id: req.expected_instance_id, ok: false, message: None, error: Some(dom.into_proto()),
                    }).unwrap_or_default()
                }
            },
            Err(e) => serde_json::to_value(nession_protocol::contracts::mcp_config::v1::McpConfigRemoveResponse {
                session_id: str_field(&msg.payload, "session_id"), instance_id: str_field(&msg.payload, "expected_instance_id"), ok: false, message: None,
                error: Some(nession_protocol::contracts::mcp_config::v1::McpConfigError::new(nession_protocol::contracts::mcp_config::v1::McpConfigErrorKind::InvalidRequest, e.to_string())),
            }).unwrap_or_default(),
        };
        reply_mcp_config_json(responses, request_id, "mcp-config.share-remove", body).await?;
    }
    "agent.mcp-config.share-resync" => "agent.mcp-config.share-resync" => 1 => Key(ai_resource_session_by_id(&msg.payload)) => {
        let request_id = str_field(&msg.payload, "request_id");
        let body = match serde_json::from_value::<nession_protocol::contracts::mcp_config::v1::McpConfigShareResyncRequest>(msg.payload.clone()) {
            Ok(req) => match crate::ai_context::context::resolve_authorized_session_context(&agent.agent_id, &agent.tmux, &req.session_id, &req.expected_instance_id).await {
                Ok(ctx) => serde_json::to_value(agent.mcp_config_manager.share_resync(&ctx, &req.config_instance_id, &req.expected_revision)).unwrap_or_default(),
                Err(err) => {
                    let dom = crate::mcp_config::McpConfigDomainError::from(err);
                    serde_json::to_value(nession_protocol::contracts::mcp_config::v1::McpConfigMutationResponse {
                        session_id: req.session_id, instance_id: req.expected_instance_id, ok: false, detail: None, message: None, error: Some(dom.into_proto()),
                    }).unwrap_or_default()
                }
            },
            Err(e) => serde_json::to_value(nession_protocol::contracts::mcp_config::v1::McpConfigMutationResponse {
                session_id: str_field(&msg.payload, "session_id"), instance_id: str_field(&msg.payload, "expected_instance_id"), ok: false, detail: None, message: None,
                error: Some(nession_protocol::contracts::mcp_config::v1::McpConfigError::new(nession_protocol::contracts::mcp_config::v1::McpConfigErrorKind::InvalidRequest, e.to_string())),
            }).unwrap_or_default(),
        };
        reply_mcp_config_json(responses, request_id, "mcp-config.share-resync", body).await?;
    }
    // ── Server-managed AGY multi-account internal routes (#5835) ────────────
    "agent.agy-account.host-status" => "agent.agy-account.host-status" => 1 => Query => {
        let request_id = str_field(&msg.payload, "request_id");
        let reply = match agent.agy_extension.as_ref().and_then(|ext| ext.host_account()) {
            Some(host_mgr) => {
                let obs = host_mgr.observe_host_status(&agent.agent_id).await;
                serde_json::json!({
                    "msg_type": "server.agent.command-response",
                    "id": uuid::Uuid::new_v4().to_string(),
                    "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                    "payload": {
                        "request_id": request_id,
                        "command": "agent.agy-account.host-status",
                        "success": true,
                        "host_status": obs.host_status,
                        "observed_bundle_sha256": obs.observed_bundle_sha256,
                    }
                })
            }
            None => serde_json::json!({
                "msg_type": "server.agent.command-response",
                "id": uuid::Uuid::new_v4().to_string(),
                "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                "payload": {
                    "request_id": request_id,
                    "command": "agent.agy-account.host-status",
                    "success": false,
                    "error": "AGY host account manager is unavailable on this Agent",
                    "error_kind": "unavailable",
                }
            }),
        };
        responses.send(WsMessage::Text(reply.to_string())).await?;
    }
    "agent.agy-account.login-start" => "agent.agy-account.login-start" => 1 => Inline => {
        let request_id = str_field(&msg.payload, "request_id");
        let reply = match (
            serde_json::from_value::<nession_protocol::contracts::agy_account::v1::AgentAgyAccountLoginStartPayload>(msg.payload.clone()),
            agent.agy_extension.as_ref(),
        ) {
            (Ok(req), Some(ext)) => match ext.managed_login().start_login(req.flow_id, req.ttl_secs).await {
                Ok(started) => serde_json::json!({
                    "msg_type": "server.agent.command-response",
                    "id": uuid::Uuid::new_v4().to_string(),
                    "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                    "payload": {
                        "request_id": request_id,
                        "command": "agent.agy-account.login-start",
                        "success": true,
                        "flow_id": started.flow_id,
                        "oauth_url": started.oauth_url,
                        "expires_at": started.expires_at,
                    }
                }),
                Err(err) => serde_json::json!({
                    "msg_type": "server.agent.command-response",
                    "id": uuid::Uuid::new_v4().to_string(),
                    "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                    "payload": {
                        "request_id": request_id,
                        "command": "agent.agy-account.login-start",
                        "success": false,
                        "error": err.message,
                        "error_kind": err.kind,
                    }
                }),
            },
            (Err(e), _) => serde_json::json!({
                "msg_type": "server.agent.command-response",
                "id": uuid::Uuid::new_v4().to_string(),
                "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                "payload": {
                    "request_id": request_id,
                    "command": "agent.agy-account.login-start",
                    "success": false,
                    "error": format!("invalid payload: {e}"),
                    "error_kind": "invalid_request",
                }
            }),
            (_, None) => serde_json::json!({
                "msg_type": "server.agent.command-response",
                "id": uuid::Uuid::new_v4().to_string(),
                "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                "payload": {
                    "request_id": request_id,
                    "command": "agent.agy-account.login-start",
                    "success": false,
                    "error": "AGY extension is unavailable on this Agent",
                    "error_kind": "unavailable",
                }
            }),
        };
        responses.send(WsMessage::Text(reply.to_string())).await?;
    }
    "agent.agy-account.login-complete" => "agent.agy-account.login-complete" => 1 => Inline => {
        let request_id = str_field(&msg.payload, "request_id");
        let reply = match (
            serde_json::from_value::<nession_protocol::contracts::agy_account::v1::AgentAgyAccountLoginCompletePayload>(msg.payload.clone()),
            agent.agy_extension.as_ref(),
        ) {
            (Ok(req), Some(ext)) => match ext.managed_login().complete_login(&req.flow_id, &req.code_or_callback_url).await {
                Ok(done) => serde_json::json!({
                    "msg_type": "server.agent.command-response",
                    "id": uuid::Uuid::new_v4().to_string(),
                    "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                    "payload": {
                        "request_id": request_id,
                        "command": "agent.agy-account.login-complete",
                        "success": true,
                        "display_identity": done.display_identity,
                        "cli_version": done.cli_version,
                        "unified_token_b64": done.unified_token_b64,
                        "unified_session_b64": done.unified_session_b64,
                    }
                }),
                Err(err) => serde_json::json!({
                    "msg_type": "server.agent.command-response",
                    "id": uuid::Uuid::new_v4().to_string(),
                    "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                    "payload": {
                        "request_id": request_id,
                        "command": "agent.agy-account.login-complete",
                        "success": false,
                        "error": err.message,
                        "error_kind": err.kind,
                    }
                }),
            },
            (Err(e), _) => serde_json::json!({
                "msg_type": "server.agent.command-response",
                "id": uuid::Uuid::new_v4().to_string(),
                "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                "payload": {
                    "request_id": request_id,
                    "command": "agent.agy-account.login-complete",
                    "success": false,
                    "error": format!("invalid payload: {e}"),
                    "error_kind": "invalid_request",
                }
            }),
            (_, None) => serde_json::json!({
                "msg_type": "server.agent.command-response",
                "id": uuid::Uuid::new_v4().to_string(),
                "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                "payload": {
                    "request_id": request_id,
                    "command": "agent.agy-account.login-complete",
                    "success": false,
                    "error": "AGY extension is unavailable on this Agent",
                    "error_kind": "unavailable",
                }
            }),
        };
        responses.send(WsMessage::Text(reply.to_string())).await?;
    }
    "agent.agy-account.login-cancel" => "agent.agy-account.login-cancel" => 1 => Inline => {
        let request_id = str_field(&msg.payload, "request_id");
        let reply = match (
            serde_json::from_value::<nession_protocol::contracts::agy_account::v1::AgentAgyAccountLoginCancelPayload>(msg.payload.clone()),
            agent.agy_extension.as_ref(),
        ) {
            (Ok(req), Some(ext)) => {
                let cancelled = ext.managed_login().cancel_login(&req.flow_id).await;
                serde_json::json!({
                    "msg_type": "server.agent.command-response",
                    "id": uuid::Uuid::new_v4().to_string(),
                    "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                    "payload": {
                        "request_id": request_id,
                        "command": "agent.agy-account.login-cancel",
                        "success": true,
                        "cancelled": cancelled,
                    }
                })
            }
            (Err(e), _) => serde_json::json!({
                "msg_type": "server.agent.command-response",
                "id": uuid::Uuid::new_v4().to_string(),
                "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                "payload": {
                    "request_id": request_id,
                    "command": "agent.agy-account.login-cancel",
                    "success": false,
                    "cancelled": false,
                    "error": format!("invalid payload: {e}"),
                    "error_kind": "invalid_request",
                }
            }),
            (_, None) => serde_json::json!({
                "msg_type": "server.agent.command-response",
                "id": uuid::Uuid::new_v4().to_string(),
                "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                "payload": {
                    "request_id": request_id,
                    "command": "agent.agy-account.login-cancel",
                    "success": false,
                    "cancelled": false,
                    "error": "AGY extension is unavailable on this Agent",
                    "error_kind": "unavailable",
                }
            }),
        };
        responses.send(WsMessage::Text(reply.to_string())).await?;
    }
    "agent.agy-account.export-host-bundle" => "agent.agy-account.export-host-bundle" => 1 => Query => {
        let request_id = str_field(&msg.payload, "request_id");
        let reply = match agent.agy_extension.as_ref().and_then(|ext| ext.host_account()) {
            Some(host_mgr) => match host_mgr.export_host_bundle().await {
                Ok(bundle) => serde_json::json!({
                    "msg_type": "server.agent.command-response",
                    "id": uuid::Uuid::new_v4().to_string(),
                    "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                    "payload": {
                        "request_id": request_id,
                        "command": "agent.agy-account.export-host-bundle",
                        "success": true,
                        "display_identity": bundle.display_identity,
                        "cli_version": bundle.cli_version,
                        "unified_token_b64": bundle.unified_token_b64,
                        "unified_session_b64": bundle.unified_session_b64,
                    }
                }),
                Err(err) => serde_json::json!({
                    "msg_type": "server.agent.command-response",
                    "id": uuid::Uuid::new_v4().to_string(),
                    "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                    "payload": {
                        "request_id": request_id,
                        "command": "agent.agy-account.export-host-bundle",
                        "success": false,
                        "error": err.message,
                        "error_kind": err.kind,
                    }
                }),
            },
            None => serde_json::json!({
                "msg_type": "server.agent.command-response",
                "id": uuid::Uuid::new_v4().to_string(),
                "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                "payload": {
                    "request_id": request_id,
                    "command": "agent.agy-account.export-host-bundle",
                    "success": false,
                    "error": "AGY host account manager is unavailable on this Agent",
                    "error_kind": "unavailable",
                }
            }),
        };
        responses.send(WsMessage::Text(reply.to_string())).await?;
    }
    "agent.agy-account.activate" => "agent.agy-account.activate" => 1 => Inline => {
        let request_id = str_field(&msg.payload, "request_id");
        let reply = match (
            serde_json::from_value::<nession_protocol::contracts::agy_account::v1::AgentAgyAccountActivatePayload>(msg.payload.clone()),
            agent.agy_extension.as_ref().and_then(|ext| ext.host_account()),
        ) {
            (Ok(req), Some(host_mgr)) => match host_mgr.activate_host_account(&agent.agent_id, &req).await {
                Ok(out) => serde_json::json!({
                    "msg_type": "server.agent.command-response",
                    "id": uuid::Uuid::new_v4().to_string(),
                    "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                    "payload": {
                        "request_id": request_id,
                        "command": "agent.agy-account.activate",
                        "success": true,
                        "already_active": out.already_active,
                        "restarted_idle_server": out.restarted_idle_server,
                        "host_status": out.host_status,
                    }
                }),
                Err(err) => serde_json::json!({
                    "msg_type": "server.agent.command-response",
                    "id": uuid::Uuid::new_v4().to_string(),
                    "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                    "payload": {
                        "request_id": request_id,
                        "command": "agent.agy-account.activate",
                        "success": false,
                        "conflict": err.conflict,
                        "error": err.message,
                        "error_kind": err.kind,
                    }
                }),
            },
            (Err(e), _) => serde_json::json!({
                "msg_type": "server.agent.command-response",
                "id": uuid::Uuid::new_v4().to_string(),
                "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                "payload": {
                    "request_id": request_id,
                    "command": "agent.agy-account.activate",
                    "success": false,
                    "error": format!("invalid payload: {e}"),
                    "error_kind": "invalid_request",
                }
            }),
            (_, None) => serde_json::json!({
                "msg_type": "server.agent.command-response",
                "id": uuid::Uuid::new_v4().to_string(),
                "timestamp": chrono::Utc::now().timestamp().unsigned_abs(),
                "payload": {
                    "request_id": request_id,
                    "command": "agent.agy-account.activate",
                    "success": false,
                    "error": "AGY host account manager is unavailable on this Agent",
                    "error_kind": "unavailable",
                }
            }),
        };
        responses.send(WsMessage::Text(reply.to_string())).await?;
    }
);

/// A Protocol Unit serving two generations, declared through the real macro.
///
/// ## Why this is a synthetic table and not an arm on the real one
///
/// The macros generate functions with fixed names, so a second invocation in
/// the same module collides with the real `core_descriptors`. A separate module
/// is the only place a two-version arm can exist without the agent actually
/// advertising a protocol nobody implements — which would be a worse test,
/// because it would assert on a manifest a real peer could resolve against.
///
/// ## Why it lives in this file
///
/// `core_routes!` generates a `dispatch_core` taking `&ServerClient`, and
/// `connection::server_client` is a private module — so the invocation only
/// compiles in the file that already has one. That is a real constraint on where
/// a test like this can go, not a preference.
///
/// ## What this proves
///
/// Both halves. The **routing**: two generations of one unit are two descriptors
/// the manifest unions to `[1, 2]`, and the version in the payload selects the
/// arm. And the **dispatch**: `dispatch_core` runs the body the version picked.
///
/// The bodies answer with a distinguishable error rather than doing work, which
/// is what makes "which arm ran" observable without a live connection.
/// `ServerClient::new` does not connect — `connect_and_run` does — so a client
/// can be built here and handed to the dispatcher.
#[cfg(test)]
mod versioned_routing {
    use super::*;

    core_routes!(client, msg, responses;
        "test.thing" => "test.thing" => 1 => Query => {
            let _ = (client, responses, msg);
            return Err(anyhow::anyhow!("ran v1"));
        }
        "test.thing" => "test.thing" => 2 => Inline => {
            let _ = (client, responses, msg);
            return Err(anyhow::anyhow!("ran v2"));
        }
    );

    /// A message on the synthetic unit's one wire.
    fn message(payload: serde_json::Value) -> ProtocolMessage<serde_json::Value> {
        ProtocolMessage {
            msg_type: "test.thing".to_string(),
            id: "test-1".to_string(),
            timestamp: 0,
            payload,
        }
    }

    /// A client that is constructed but not connected, which is all
    /// `dispatch_core` needs — it takes the client, it does not talk to one.
    fn unconnected_client() -> ServerClient {
        ServerClient::new(
            "ws://127.0.0.1:1",
            "test-token",
            "test-agent-versioned-routing",
            "test-host",
            "127.0.0.1",
            8080,
            None,
            vec![],
            None,
            AgentMetadata {
                tmux_version: "3.3".to_string(),
                os_version: "Linux".to_string(),
                nession_version: "0.1.0".to_string(),
                image_tag: "test".to_string(),
                architecture: String::new(),
                os: String::new(),
                variant: None,
            },
            Arc::new(SessionManager::new()),
            "/tmp".to_string(),
            None,
            SecretString::new("test-agent-token-000000"),
            crate::execution::mutation_scheduler(),
        )
    }

    /// Which body ran, as the error it returned.
    async fn ran(payload: serde_json::Value) -> String {
        let client = unconnected_client();
        let (responses, _rx) = ResponseSender::test_channel();
        dispatch_core(&client, &message(payload), &responses)
            .await
            .expect_err("the synthetic bodies answer with an error so the arm is visible")
            .to_string()
    }

    #[test]
    fn two_versions_of_one_unit_are_two_descriptors_the_manifest_unions() {
        let descriptors = core_descriptors().expect("the synthetic table names itself");
        assert_eq!(descriptors.len(), 2, "one descriptor per arm, not per wire");

        // Both carry the unit's one canonical wire — the wire locates the unit,
        // the version selects the generation. A second *wire* here would be the
        // `git.status.v2` spelling `#963` Non-Goal 6 forbids.
        for descriptor in &descriptors {
            assert_eq!(descriptor.id.as_str(), "test.thing");
            assert_eq!(descriptor.contracts.len(), 1);
            assert_eq!(descriptor.contracts[0].wire, vec!["test.thing".to_string()]);
        }

        let manifest = nession_protocol::ProtocolManifest::from_descriptors("test", &descriptors);
        let support = manifest
            .support(&nession_protocol::ProtocolId::new("test.thing").unwrap())
            .expect("the unit is advertised");
        assert_eq!(
            support.versions,
            vec![
                nession_protocol::ContractVersion::V1,
                nession_protocol::ContractVersion::new(2).unwrap()
            ],
            "the union is what makes the older generation reachable"
        );
        assert_eq!(support.wire, vec!["test.thing".to_string()]);
    }

    #[test]
    fn the_wire_set_covers_both_generations() {
        // The message loop asks only membership, so a unit at two versions
        // appearing twice is harmless — and *not* appearing would be the
        // failure, because a message on a wire the set omits never reaches the
        // dispatcher at all.
        assert!(CORE_WIRES.contains(&"test.thing"));
        assert_eq!(
            CORE_WIRES.iter().filter(|w| **w == "test.thing").count(),
            2,
            "one entry per version, which is what matching on the tuple expects"
        );
    }

    #[test]
    fn the_version_in_the_payload_selects_the_arm() {
        // Each generation may declare its own policy, and then each gets the one
        // it declared. An arm for v2 that could not be reached would be the
        // unreachable-pattern failure this scrutinee shape exists to avoid — so
        // asserting the two differ is asserting the arm is live.
        let v1 = core_policy(&message(serde_json::json!({ "contract_version": 1 })));
        let v2 = core_policy(&message(serde_json::json!({ "contract_version": 2 })));

        assert!(matches!(v1, Some(Query)), "got {v1:?}");
        assert!(matches!(v2, Some(Inline)), "got {v2:?}");
    }

    #[tokio::test]
    async fn dispatch_runs_the_body_the_version_picked() {
        // The measurement the policy assertions above are only an argument for:
        // the same `(wire, version)` scrutinee, but the body actually runs.
        assert_eq!(
            ran(serde_json::json!({ "contract_version": 1 })).await,
            "ran v1"
        );
        assert_eq!(
            ran(serde_json::json!({ "contract_version": 2 })).await,
            "ran v2"
        );
    }

    #[tokio::test]
    async fn a_message_that_names_no_version_runs_v1() {
        // The rule the tuple match is built on, and not a new one: a caller
        // naming no version addresses the unit as it was before versions
        // existed. Pinned because if it ever stops holding, every arm silently
        // shifts to whichever version sorts first.
        assert_eq!(
            ran(serde_json::json!({ "session": "a:work" })).await,
            "ran v1"
        );
    }

    #[tokio::test]
    async fn a_version_no_arm_declares_falls_through_rather_than_picking_one() {
        // Not a refusal — `#963` Stage 3 owns that — but it must not silently
        // run an arm either, or a message written for a generation this table
        // has never heard of would be handled as whichever arm matched first.
        let client = unconnected_client();
        let (responses, _rx) = ResponseSender::test_channel();
        let outcome = dispatch_core(
            &client,
            &message(serde_json::json!({ "contract_version": 99 })),
            &responses,
        )
        .await;

        assert!(outcome.is_ok(), "no body ran, and nothing errored");
        assert!(core_policy(&message(serde_json::json!({ "contract_version": 99 }))).is_none());
    }
}
