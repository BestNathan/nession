//! Agent WebSocket server implementation.
//!
//! Provides a [`AgentServer`] that listens for P2P client connections over
//! WebSocket (with optional TLS) and routes terminal I/O to/from per-client
//! PTY sessions. Also exposes session management operations (list, create,
//! kill) via the [`SessionManager`].
//!
//! # Protocol
//!
//! All messages are JSON-encoded [`Message`] values exchanged as WebSocket
//! text frames. Each message carries a `msg_type` that determines how it is
//! dispatched:
//!
//! | Direction       | `msg_type`       | Purpose                          |
//! |-----------------|------------------|----------------------------------|
//! | client → agent  | `session.list`   | List tmux sessions               |
//! | client → agent  | `session.create` | Create a new tmux session        |
//! | client → agent  | `session.kill`   | Kill a tmux session              |
//! | client → agent  | `agent.attach`  | Attach a PTY to a session        |
//! | client → agent  | `agent.detach`  | Detach and close the PTY         |
//! | client → agent  | `terminal.input` | Send keystrokes to the PTY       |
//! | client → agent  | `terminal.resize`| Resize the PTY                   |
//! | agent → client  | `terminal.output`| PTY stdout data (base64)         |
//! | agent → client  | `error`          | Error response                   |
//! | agent → client  | `ok`             | Success response (with payload)  |

use crate::config::AttachMode;
use crate::fs::ops::FileOps;
use crate::p2p_auth::{AuthContext, P2pAccess, P2pAuth};
use crate::protocol::p2p_routes;
use crate::server::execution::ExecutionPolicy::{Inline, Key, Ordered, Query, Stream};
use crate::server::execution::{
    ExecutionLanes, ResourceKey, DEFAULT_MUTATIONS_IN_FLIGHT, SHUTDOWN_GRACE,
};
use crate::server::issued_credit::SubscriberIssuedFlow;
use crate::session::metadata::{attach_session_summaries, SessionMetadataStore};
use crate::session::registry::{
    ControlAcquireRejected, InputRejected, InvalidStreamIdentity, NotAttached, ResizeRejected,
    SessionRegistry, SubscribeRejected,
};
use crate::session::service::{AttachedBackend, SessionService};
use crate::session::terminal::runtime::{
    release_subscriber_bytes, AtomicOutputPrefix, SubscriberEvent,
};
use crate::session::terminal::state::InputSequence;
// The lanes' boxed work is the shared type, and the constructors take this
// socket's own bounds — see `nession_runtime::lane`.
use crate::server::outbound::{self, OutboundError, P2pOutbound};
use crate::server::resize::ResizeReporter;
use crate::stream::OutboundStreamClass;
use crate::tmux::env::profiles_from_snapshots;
use crate::tmux::manager::{InitialSessionMetadata, SessionBindingInput, SessionManager};
use crate::tmux::session::TmuxSession;
use anyhow::{Context, Result};
use axum::extract::{FromRequestParts, State, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get};
use axum::Router;
use futures_util::StreamExt;
use nession_mcp::McpService;
use nession_protocol::contracts::env::v1::EnvSnapshot;
use nession_protocol::contracts::mcp::v1::{McpToolCallPayload, McpToolCallReply};
use nession_runtime::frame::WsFrame;
use nession_runtime::ingress::{self, AdmissionSlot, AxumWebSocket};
use nession_runtime::lane::{AdmitError, KeyedLane, Work};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot, watch, Mutex, Semaphore};
use tokio::task::JoinSet;
use tracing::{debug, error, info, warn};

// The socket itself belongs to `crate::server::outbound`'s writer, and every
// caller here holds a `P2pOutbound` handle: a bounded queue with a policy per
// lane (`#961-E`). It used to be a bare `Arc<Mutex<SplitSink>>` — see that
// module for what an unbounded socket write turns into, and why the writer task
// is a task rather than a lock.

async fn connection_client_id(client_id: &Arc<Mutex<Option<String>>>) -> String {
    client_id
        .lock()
        .await
        .clone()
        .unwrap_or_else(|| "unknown-client".to_string())
}

/// Forward one subscriber's terminal output to this connection's sink, and —
/// only when this subscriber was detached for not draining it — close the
/// connection.
///
/// The receiver ends for several reasons, and they are not the same event:
///
/// * **the session ended** (the PTY or the control-mode reader closed and the
///   fan-out task went with it). This connection may be serving other sessions,
///   so nothing is closed here: the other attachments are still running, and
///   ending their socket because one session exited would be a bug of its own.
/// * **the peer was replaced** — a newer `agent.attach` of the same client
///   superseded it (`already_attached`), or the client sent `agent.detach`.
///   The client already knows, or has a fresh forwarder of its own; closing
///   here would take that fresh attach's connection down with no reply
///   (#1226, where "the peer is gone" was misread as the next case).
/// * **this subscriber was detached** for having no room ([`SUBSCRIBER_QUEUE_SLOTS`]),
///   which is the one case where the client must be told. What the client is
///   holding is a terminal that has stopped moving with nothing coming to say
///   so. A `Close` is the only thing this path can say it with, and the
///   client's own reconnect is what turns it into a redrawn screen.
///
/// The verdict is not re-derived from the session map: `fan_out_peers` sets
/// `detached_for_not_draining` when it evicts this subscriber, and the flag
/// is the whole of the third case. Any state-based check has to tell "the
/// peer is gone" apart from "a peer with the same client id is back" under
/// one lock, and both of those are true of a replacement.
///
/// It used to be one task per subscriber inline in the attach arms, twice, and
/// the only difference between the two was which names the locals had.
async fn forward_output(
    mut rx: mpsc::Receiver<SubscriberEvent>,
    outbound: P2pOutbound,
    session_name: String,
    detached_for_not_draining: Arc<AtomicBool>,
    queued_bytes: Arc<AtomicUsize>,
    issued_flow: Arc<StdMutex<SubscriberIssuedFlow>>,
    bootstrap_written: Option<oneshot::Receiver<()>>,
) {
    // Response and Stream are separate writer queues, so accepting the
    // bootstrap into Response does not guarantee it beats a live frame.
    if let Some(written) = bootstrap_written {
        if written.await.is_err() {
            return;
        }
    }
    while let Some(event) = rx.recv().await {
        // The one FIFO protects both event types from overtaking a
        // preceding xterm write. Only output uses the byte budget;
        // authoritative resize still consumes a bounded queue slot.
        release_subscriber_bytes(&queued_bytes, event.queued_bytes());
        let (epoch, seq) = match &event {
            SubscriberEvent::Output((_, epoch, seq)) => (*epoch, *seq),
            SubscriberEvent::Resize {
                stream_epoch,
                stream_seq,
                ..
            } => (*stream_epoch, *stream_seq),
        };
        // Issue before offering to the writer; dequeue is not xterm parse.
        let issued = issued_flow
            .lock()
            .map(|mut flow| flow.issue(epoch, seq, event.queued_bytes()).is_ok())
            .unwrap_or(false);
        if !issued {
            outbound.close();
            return;
        }
        let json = match event {
            SubscriberEvent::Output((bytes, stream_epoch, stream_seq)) => {
                use base64::Engine;
                let output = TerminalOutputPayload {
                    session_name: session_name.clone(),
                    data: base64::engine::general_purpose::STANDARD.encode(&bytes),
                    stream_epoch: Some(stream_epoch),
                    stream_seq: Some(stream_seq),
                    bootstrap: None,
                };
                serde_json::to_string(&new_message(msg_types::TERMINAL_OUTPUT, output)).ok()
            }
            SubscriberEvent::Resize {
                cols,
                rows,
                stream_epoch,
                stream_seq,
                control_generation,
            } => terminal_resize_frame(
                &session_name,
                cols,
                rows,
                Some((stream_epoch, stream_seq)),
                control_generation,
            ),
        };
        if let Some(json) = json {
            // Both output and sequenced resize use the non-dropping terminal
            // lane, unlike legacy unsequenced/level resize.
            // Terminal output goes on the terminal lane, which waits for
            // room and gives up at the stall grace. A verdict there is not
            // this forwarder's to act on twice — another session's
            // forwarder may reach it first — so the connection is closed
            // and this task ends with it.
            match outbound
                .send_for_class(OutboundStreamClass::OrderedOutput, WsFrame::Text(json))
                .await
            {
                Ok(()) => {}
                Err(OutboundError::Stalled) => {
                    outbound.close();
                    return;
                }
                Err(_) => return,
            }
        }
    }

    if detached_for_not_draining.load(Ordering::Acquire) {
        info!(
            "session {session_name}: subscriber was detached for not draining its terminal; \
                 closing the connection"
        );
        outbound.close();
        return;
    }
    info!("terminal output for session {session_name} ended");
}

// ---------------------------------------------------------------------------
// Protocol types
// ---------------------------------------------------------------------------

/// Message type constants for the agent protocol.
pub mod msg_types {
    // Client → Agent
    pub const SESSION_LIST: &str = "agent.session.list";
    pub const SESSION_CREATE: &str = "agent.session.create";
    pub const SESSION_KILL: &str = "agent.session.kill";
    pub const SESSION_CAPTURE_PREVIEW: &str = "agent.session.capture-preview";
    /// One active-pane snapshot (#4860).
    pub const SESSION_CAPTURE: &str = "agent.session.capture";
    /// One validated literal input batch (#4860).
    pub const SESSION_INPUT: &str = "agent.session.input";
    pub const SESSION_METADATA_GET: &str = "agent.session.metadata.get";
    pub const SESSION_METADATA_UPDATE: &str = "agent.session.metadata.update";
    pub const SESSION_METADATA_PATCH: &str = "agent.session.metadata.patch";
    /// One Extension-contributed MCP Tool call on the direct P2P surface
    /// (`#3778`).
    pub const MCP_TOOL_CALL: &str = "agent.mcp.tool.call";
    /// Agent-wide physical image mount pool & Session virtual mounts (#4930).
    pub const IMAGE_MOUNT: &str = "agent.image.mount";
    pub const IMAGE_UNMOUNT: &str = "agent.image.unmount";
    pub const IMAGE_MOUNTS: &str = "agent.image.mounts";
    pub const IMAGE_OPERATION: &str = "agent.image.operation";
    pub const SESSION_IMAGE_MOUNT: &str = "agent.session.image.mount";
    pub const SESSION_IMAGE_UNMOUNT: &str = "agent.session.image.unmount";
    pub const SESSION_IMAGE_MOUNTS: &str = "agent.session.image.mounts";
    pub const CLIENT_ATTACH: &str = "agent.attach";
    pub const CLIENT_DETACH: &str = "agent.detach";
    pub const TERMINAL_INPUT: &str = "agent.terminal.input";
    pub const TERMINAL_RESIZE: &str = "agent.terminal.resize";
    pub const TERMINAL_CONTROL_ACQUIRE: &str = "agent.terminal.control.acquire";
    pub const TERMINAL_STREAM_RESUME: &str = "agent.terminal.stream.resume";
    pub const TERMINAL_OUTPUT_APPLIED: &str = "agent.terminal.output.applied";

    // Web UI → Agent (compatibility layer)
    pub const CLIENT_AUTH: &str = "client.auth";
    pub const CLIENT_SESSIONS_LIST: &str = "client.sessions.list";
    pub const CLIENT_SESSION_ATTACH: &str = "client.session.attach";
    pub const CLIENT_SESSION_CREATE: &str = "client.session.create";
    pub const CLIENT_SESSION_KILL: &str = "client.session.kill";

    // File operations
    pub const FILE_LIST: &str = "agent.file.list";
    pub const FILE_READ: &str = "agent.file.read";
    pub const FILE_WRITE: &str = "agent.file.write";
    pub const FILE_DELETE: &str = "agent.file.delete";
    pub const FILE_CREATE_DIR: &str = "agent.file.create-dir";
    pub const FILE_RENAME: &str = "agent.file.rename";
    pub const FILE_CWD: &str = "agent.file.cwd";

    // Control, in both directions. **Not** units, and deliberately not in
    // `p2p_routes!`: a control message is symmetric — any peer may send one,
    // every peer must handle one, and the protocol pairs nothing — which is a
    // different category from an operation (one answerer) or a notification
    // (one emitter). `control.pong` is therefore not this socket's reply to
    // `control.ping`; it is a message of its own, and no router derives a pair
    // from the two. See `docs/architecture/protocol.md` § *Control*.
    pub const CONTROL_PING: &str = "control.ping";
    pub const CONTROL_PONG: &str = "control.pong";
    /// The same wire `connection::server_client::msg_types` declares for the
    /// server connection, declared again here because this module is where
    /// this socket's wires live and that module is private. Declaring a wire
    /// twice is safe in one direction only — `scripts/protocol-gate.mjs`
    /// requires **every** runtime to carry **every** control wire, so a
    /// misspelling here is a wire no other runtime has, reported rather than
    /// silently diverging.
    pub const CONTROL_HEARTBEAT: &str = "control.heartbeat";

    // Agent → Client
    pub const TERMINAL_OUTPUT: &str = "agent.terminal.output";
    pub const TERMINAL_CONTROL_CHANGED: &str = "agent.terminal.control.changed";
    /// How far this session's input has been applied (#1307).
    ///
    /// A **notification**, and the category is load-bearing rather than
    /// decorative — see [`TerminalInputAckPayload`] on why a cursor and not a
    /// per-frame reply. It is declared here, beside the arm that emits it,
    /// because that is where a notification is declared; nothing dispatches it
    /// and no route table has an arm for it, which is what makes it visible to
    /// `just check-protocol` as a notification rather than an operation whose
    /// answerer went missing.
    pub const TERMINAL_INPUT_ACK: &str = "agent.terminal.input.ack";
    /// Browser -> Agent one-way parser-applied progress (#2877).
    ///
    /// A **notification**, not an operation: nothing answers it. Declared
    /// here because this is the file that handles it — a notification's wire
    /// is a `pub const` beside the code that carries it, and the first
    /// segment names the emitter (`client`). A client sends it only after
    /// negotiating [`nession_protocol::contracts::terminal::v1::TERMINAL_PROGRESS_NOTIFICATIONS_V1`];
    /// older clients keep the v1 `agent.terminal.output.applied` operation.
    pub const TERMINAL_OUTPUT_PROGRESS: &str = "client.terminal.output.progress";
    /// Agent -> Web exception-only reconciliation notice (#2877).
    ///
    /// Emitted to exactly one authenticated subscriber, at most once per
    /// unresolved episode, and never answered. See
    /// [`TerminalReconcileRequiredPayload`].
    pub const TERMINAL_RECONCILE_REQUIRED: &str = "agent.terminal.reconcile-required";
    pub const OK: &str = "ok";
    pub const ERROR: &str = "error";
}

/// Protocol message envelope — re-exported, not redefined (#678).
///
/// This module used to declare its own `Message<P>` with the same four fields
/// as `nession-common`'s. Two definitions of a framing contract are two answers
/// to "what is a message", kept in step by nothing; the envelope now has one
/// home in the Protocol Kernel, and this is a re-export so every existing path
/// — including `nession_agent::server::websocket::Message` in the integration
/// tests — keeps resolving.
pub use nession_protocol::Message;

// --- Request payloads (client → agent) ---

// --- Web UI compatibility payloads ---

// --- Response payloads (agent → client) ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OkPayload {
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ErrorPayload {
    pub code: String,
    pub message: String,
}

// --- File operation payloads ---

// --- Client and agent wire shapes, re-exported from the Protocol Kernel (#678) ---
pub use nession_protocol::contracts::agent::v1::{WebAgentInfo, WebAgentsListResponse};
pub use nession_protocol::contracts::client::v1::{AuthResponsePayload, ClientAuthPayload};

// --- Session wire shapes, re-exported from the Protocol Kernel (#678) ---
pub use nession_protocol::contracts::session::v1::{
    ClientAttachPayload, ClientAttachResponse, ClientDetachPayload, ClientDetachResponse,
    SessionCapturePayload, SessionCapturePreviewPayload, SessionCapturePreviewResponse,
    SessionCaptureResponse, SessionCreatePayload, SessionCreateResponse, SessionInfo,
    SessionInputPayload, SessionInputResponse, SessionKillPayload, SessionKillResponse,
    SessionListResponse, SessionMetadata, SessionMetadataGetPayload, SessionMetadataPatchPayload,
    SessionMetadataResponse, SessionMetadataUpdatePayload, WebAttachInfo, WebSessionAttachPayload,
    WebSessionCreatePayload, WebSessionCreateResponse, WebSessionInfo, WebSessionKillPayload,
    WebSessionKillResponse, WebSessionsListResponse,
};

// --- Wire shapes, re-exported from the Protocol Kernel (#678) ---
//
// These used to be declared here, which made the agent's implementation the
// contract: nothing else could name what a `terminal.input` message is, and the
// kernel — whose job is to own exactly that — could not see it. They live in
// `nession-protocol`'s `contracts/` now, and this is a re-export so every
// existing path in this crate keeps resolving.
pub use nession_protocol::contracts::file::v1::{
    FileCreateDirPayload, FileCwdPayload, FileCwdResponse, FileDeletePayload, FileListPayload,
    FileListResponse, FileMutationResponse, FileReadPayload, FileRenamePayload, FileRenameResponse,
    FileWritePayload, FileWriteResponse,
};
pub use nession_protocol::contracts::terminal::v1::{
    TerminalBootstrapPayload, TerminalCheckpointCutConsistency, TerminalCheckpointFidelity,
    TerminalControlAcquirePayload, TerminalControlAcquireResponse, TerminalControlChangedPayload,
    TerminalInputAckPayload, TerminalInputPayload, TerminalOutputAppliedPayload,
    TerminalOutputPayload, TerminalOutputProgressPayload, TerminalReconcileAction,
    TerminalReconcileReason, TerminalReconcileRequiredPayload, TerminalResizePayload,
    TerminalResumeRecovery, TerminalStreamEventPayload, TerminalStreamResumePayload,
    TerminalStreamResumeResponse,
};

// --- Protocol helpers ---

fn now_timestamp() -> u64 {
    chrono::Utc::now().timestamp().unsigned_abs()
}

/// Extract the tmux session name from a legacy web UI session_id.
///
/// The canonical codec (#4601) splits on the first colon only and preserves a
/// name containing colons. A scoped opaque id is **not** a name and is refused
/// (empty), so the legacy handler answers "not found" instead of guessing a
/// target; a scoped id is routed only by the per-server slice. A bare value is
/// the pre-existing tolerance for internal callers that already hold a tmux
/// name, and is returned unchanged.
pub(crate) fn extract_session_name(session_id: &str) -> String {
    if nession_protocol::contracts::session::v1::is_scoped_session_id(session_id) {
        return String::new();
    }
    crate::session::identity::legacy_session_name(session_id)
        .unwrap_or_else(|_| session_id.to_string())
}

/// Resolve a **legacy** wire value to a tmux target name, or refuse a scoped id.
///
/// A bare name that merely begins with the scoped prefix is a legal tmux name
/// (and therefore a legal legacy target); an id that decodes as scoped is not a
/// name at all. Unlike [`extract_session_name`], this never maps a legal name to
/// the empty string, which tmux would interpret as the current Session.
pub(crate) fn legacy_session_target(session_id: &str) -> Option<String> {
    match nession_protocol::contracts::session::v1::decode_session_id(session_id) {
        Ok(nession_protocol::contracts::session::v1::DecodedSessionId::Legacy(route)) => {
            Some(route.session_name)
        }
        Ok(nession_protocol::contracts::session::v1::DecodedSessionId::Scoped(_)) => None,
        Err(_) => Some(session_id.to_string()),
    }
}

/// The wire frame for a `terminal.resize`, carrying the stream position it was
/// recorded at when it has one (#1303).
///
/// `position` is the whole distinction the payload's two stream fields draw: a
/// resize that **consumed a sequence number** is an event in the session's
/// timeline and must reach the client as one, while a resize that only reports
/// a size is a **level** and carries no position — which is byte-for-byte the
/// frame this produced before those fields existed.
fn terminal_resize_frame(
    session_name: &str,
    cols: u16,
    rows: u16,
    position: Option<(u64, u64)>,
    control_generation: Option<u64>,
) -> Option<String> {
    let payload = TerminalResizePayload {
        session_name: session_name.to_string(),
        cols,
        rows,
        control_generation,
        stream_epoch: position.map(|(epoch, _)| epoch),
        stream_seq: position.map(|(_, seq)| seq),
    };
    let msg = new_message(msg_types::TERMINAL_RESIZE, payload);
    serde_json::to_string(&msg).ok()
}

/// Send a single `terminal.resize` message on this connection's outbound path.
/// Returns `true` while the connection is usable, `false` once it is over.
///
/// A resize is a *level*, so it rides the lane that is allowed to drop it
/// ([`outbound::P2pOutbound::try_send_state`]): a client too far behind to take
/// one is too far behind to render the frame it changes, and it restates its own
/// size when its viewport moves or when it re-attaches. `Saturated` is therefore
/// not a failure — the connection is still good — which is why only `Closed`
/// stops the caller.
///
/// **Levels only.** A resize the agent *recorded* consumed a sequence number,
/// and dropping that frame is what opens the hole #1303 is about — so the
/// recorded one goes through [`send_recorded_resize_msg`] instead, which is the
/// same frame on the lane that does not drop.
async fn send_terminal_resize_msg(
    outbound: &P2pOutbound,
    session_name: &str,
    cols: u16,
    rows: u16,
) -> bool {
    let Some(json) = terminal_resize_frame(session_name, cols, rows, None, None) else {
        return true;
    };
    !matches!(
        outbound
            .send_for_class(OutboundStreamClass::LatestState, WsFrame::Text(json))
            .await,
        Err(OutboundError::Closed)
    )
}

/// Send the resize the agent just recorded, so the sequence number it consumed
/// reaches the client that has to account for it (#1303).
///
/// `record_resize` bumps `next_seq`, and the client's cursor is contiguous by
/// construction: every sequence number has to arrive, in order, or the next
/// live frame is held until a resume round trip fills the hole. Not sending one
/// was therefore not a lost frame but a **guaranteed** hole — measured as one
/// per attach, because the client fits its terminal and resizes on the way in,
/// so the hole sat at seq 1 between the attach's seeded cursor and the first
/// output frame.
///
/// The **terminal lane** rather than the level lane, for the reason above: a
/// dropped event is a hole, and [`P2pOutbound::send_terminal`] is the only lane
/// that never silently drops. A stall is not acted on here — the reply this
/// handler writes immediately afterwards is the verdict on a peer that stopped
/// draining, and it is the reader that ends the connection on a failed write
/// (`Routed::serve`).
async fn send_recorded_resize_msg(
    outbound: &P2pOutbound,
    session_name: &str,
    cols: u16,
    rows: u16,
    position: (u64, u64),
    control_generation: Option<u64>,
) {
    let Some(json) =
        terminal_resize_frame(session_name, cols, rows, Some(position), control_generation)
    else {
        return;
    };
    if outbound
        .send_for_class(OutboundStreamClass::OrderedOutput, WsFrame::Text(json))
        .await
        .is_err()
    {
        debug!(
            "session {session_name}: the resize at seq {} did not reach a peer that stopped \
             draining; the reply that follows carries the verdict",
            position.1
        );
    }
}

/// Take `session`'s history from a separate tmux process — the capture for
/// the backends that have no control channel to take it on (#1228).
///
/// The Control arm's capture is exact: taken on the control channel, where
/// tmux's own wire order says what the snapshot covers and the live stream
/// the caller is about to spawn starts after it by construction. Here nothing
/// orders the capture against that stream: a producer racing it can put a
/// line in both, the window #1228 was opened for. The duplication is bounded
/// (attach-to-capture), and the alternative — no bootstrap — is worse, so
/// these arms accept it; the exact barrier belongs to the channel that can
/// have one.
///
/// A failure is logged and flattens to `None`: a client with no history is a
/// client with an empty screen, the state every attach was in before #321.
async fn capture_for_bootstrap(
    tmux: &crate::tmux::ops::TmuxDep,
    session_name: &str,
    lines: u32,
    observing: bool,
) -> Option<Vec<u8>> {
    let captured = if observing {
        tmux.ops().capture_pane_observing(session_name, lines).await
    } else {
        tmux.ops().capture_pane(session_name, lines).await
    };
    match captured {
        Ok(capture) => capture,
        Err(e) => {
            warn!("bootstrap: capture for {session_name} failed: {e:#}");
            None
        }
    }
}

/// Send `session`'s history to one connection, marked as a **bootstrap** (#321).
///
/// Awaited before the caller starts its live forwarder. The subscriber's
/// bounded queue is already active (#2024), so Agent output produced during
/// this asynchronous tmux capture is retained and sent *after* the snapshot.
/// Send order alone proves no cut; `cut` states where the capture came from
/// (#2124). Only the Control arm's control-channel barrier is an exact stream
/// cut — it drops the `%output` its capture covers, so the stream created with
/// the attach starts at 0. The PTY arm's separate-process capture is
/// unverified: a racing producer can put a line in both snapshot and stream.
/// An unverified marker must never seed parser ACKs.
///
/// `capture` is the snapshot, and where it came from is the barrier's other
/// half (#1228): the Control arm's is taken **on the control channel**
/// (`ControlModeSession::attach`), where tmux's own wire order makes "what
/// the snapshot covers" exact; the PTY arms' comes from a separate tmux
/// process (`capture_for_bootstrap`), where a racing producer can put a line
/// in both snapshot and stream.
///
/// **Not recorded in the stream log.** A bootstrap is a snapshot taken *before*
/// the stream, not an event in it. Giving it a `stream_seq` would put it inside
/// `agent.terminal.stream.resume`'s replay window, which is duplication by
/// construction. It carries no epoch or seq for the same reason — see
/// `TerminalOutputPayload::bootstrap`.
///
/// Returns a write receipt for a queued snapshot. If the capture failed,
/// was empty, or was never requested, no frame is sent and the attach
/// proceeds without a receipt.
/// `capture-pane` always projects text/modes, never a full VT checkpoint.
///
/// A capture whose caret could not be restored is **partial**: the text and
/// modes may be complete, but a renderer that cannot place the cursor has not
/// reconstructed the pane's active VT state (#2464).
fn tmux_capture_fidelity(
    truncated: bool,
    modes_complete: bool,
    cursor_verified: bool,
) -> TerminalCheckpointFidelity {
    if truncated || !modes_complete || !cursor_verified {
        TerminalCheckpointFidelity::Partial
    } else {
        TerminalCheckpointFidelity::ScreenOnly
    }
}

/// A stream-log cut is atomic with its live queue *only* when both are
/// selected under the same SessionMap lock. No unproven tmux cut is promoted.
fn atomic_prefix_payload(session_name: &str, prefix: &AtomicOutputPrefix) -> TerminalOutputPayload {
    use base64::Engine;
    TerminalOutputPayload {
        session_name: session_name.to_string(),
        data: base64::engine::general_purpose::STANDARD.encode(&prefix.bytes),
        stream_epoch: None,
        stream_seq: None,
        bootstrap: Some(TerminalBootstrapPayload {
            requested_lines: crate::tmux::HISTORY_LIMIT_LINES,
            truncated: false,
            cut_consistency: Some(TerminalCheckpointCutConsistency::Atomic),
            // This is raw Agent output since stream epoch began, not a
            // verified VT/screen snapshot from tmux's whole lifetime.
            fidelity: Some(TerminalCheckpointFidelity::Partial),
            stream_epoch: Some(prefix.stream_epoch),
            through_seq: Some(prefix.through_seq),
            // A byte replay, not a screen: it names no capture geometry, and
            // the client must not adopt one for it (#2483).
            pane_cols: None,
            pane_rows: None,
        }),
    }
}

async fn send_atomic_output_prefix(
    outbound: &P2pOutbound,
    session_name: &str,
    prefix: &AtomicOutputPrefix,
) -> Result<oneshot::Receiver<()>, OutboundError> {
    let msg = new_message(
        msg_types::TERMINAL_OUTPUT,
        atomic_prefix_payload(session_name, prefix),
    );
    let json = serde_json::to_string(&msg).map_err(|_| OutboundError::Closed)?;
    match outbound.send_attach_response(WsFrame::Text(json)).await {
        Ok(written) => Ok(written),
        Err(OutboundError::Stalled) => {
            warn!("stream cut: client stalled on atomic prefix for {session_name}");
            outbound.close();
            Err(OutboundError::Stalled)
        }
        Err(error) => Err(error),
    }
}

/// Where a bootstrap capture's stream cut came from (#2124).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BootstrapCut {
    /// The **control-channel attach barrier** (`ControlModeSession::attach`).
    ///
    /// The capture is taken on the control channel and `%output` the capture
    /// covers is dropped from the live stream (`TmuxClient`'s ordered
    /// `CaptureStarted`/`Capture` events, consumed by the session's bootstrap),
    /// so the session stream created with this attach records only events after
    /// the snapshot. The cut is therefore exact at stream position 0 — and at
    /// no other position, because the capture is a screen projection, not a
    /// replay of the Agent's event log.
    AtomicEpochStart { stream_epoch: u64 },
    /// A capture taken outside the ordered producer: the separate-process PTY
    /// capture and the already-attached fallback. No stream cut is proven.
    Unverified,
}

/// Build the bootstrap frame for one capture. Pure so the marker's meaning can
/// be tested without a transport: an epoch-start cut names the stream epoch
/// and `throughSeq = 0`, while an unverified capture names neither.
///
/// Fidelity and truncation describe the **screen** and remain independent of
/// the cut: a truncated epoch-start capture still proves that no stream event
/// precedes it, and never becomes a full-VT claim.
///
/// `screen` is the pane's `(cols, rows)`; the capture is a reconstruction of
/// that screen, and the payload states it so a renderer that has not measured
/// the session can adopt it before parsing (#2483). `None` when the size could
/// not be read, and the marker then names no geometry rather than a guess.
fn bootstrap_payload(
    session_name: &str,
    bytes: Vec<u8>,
    truncated: bool,
    fidelity: TerminalCheckpointFidelity,
    cut: BootstrapCut,
    screen: Option<(u16, u16)>,
) -> TerminalOutputPayload {
    use base64::Engine;
    let (cut_consistency, stream_epoch, through_seq) = match cut {
        BootstrapCut::AtomicEpochStart { stream_epoch } => (
            TerminalCheckpointCutConsistency::Atomic,
            Some(stream_epoch),
            Some(0),
        ),
        BootstrapCut::Unverified => (TerminalCheckpointCutConsistency::Unverified, None, None),
    };
    TerminalOutputPayload {
        session_name: session_name.to_string(),
        data: base64::engine::general_purpose::STANDARD.encode(&bytes),
        stream_epoch: None,
        stream_seq: None,
        bootstrap: Some(TerminalBootstrapPayload {
            requested_lines: crate::tmux::HISTORY_LIMIT_LINES,
            truncated,
            cut_consistency: Some(cut_consistency),
            // Even a complete pane capture is text/modes, not full VT.
            fidelity: Some(fidelity),
            stream_epoch,
            through_seq,
            pane_cols: screen.map(|(cols, _)| cols),
            pane_rows: screen.map(|(_, rows)| rows),
        }),
    }
}

async fn send_bootstrap(
    outbound: &P2pOutbound,
    tmux: &crate::tmux::ops::TmuxDep,
    session_name: &str,
    wire_name: &str,
    capture: Option<Vec<u8>>,
    cut: BootstrapCut,
    observing: bool,
) -> Result<Option<oneshot::Receiver<()>>, OutboundError> {
    let Some(mut capture) = capture else {
        return Ok(None);
    };
    // The pane's modes, prepended to the text — see
    // `bootstrap::mode_escapes` for what a capture cannot carry. A query that
    // fails costs the modes and not the history: a client with the session's
    // text and default modes is strictly better off than one with nothing, and
    // that is the same judgement the capture failure above makes.
    let modes_result = if observing {
        tmux.ops().pane_mode_flags_observing(session_name).await
    } else {
        tmux.ops().pane_mode_flags(session_name).await
    };
    let (flags, modes, modes_complete) = match modes_result {
        Ok(flags) => (
            Some(flags),
            crate::server::bootstrap::mode_escapes(&flags),
            true,
        ),
        Err(e) => {
            warn!("bootstrap: pane modes for {session_name} failed: {e:#}");
            (None, Vec::new(), false)
        }
    };
    // #2464: where the pane left its caret. Deliberately a separate query from
    // the capture, so it is emitted only when the projection can carry an
    // absolute position (see `place_cursor` below); a failed query costs the
    // caret, not the text.
    let cursor_result = if observing {
        tmux.ops().pane_cursor_observing(session_name).await
    } else {
        tmux.ops().pane_cursor(session_name).await
    };
    let cursor = match cursor_result {
        Ok(position) => Some(position),
        Err(e) => {
            warn!("bootstrap: pane cursor for {session_name} failed: {e:#}");
            None
        }
    };
    // The screen the capture reconstructs. The snapshot's trailing absolute
    // caret addresses a row on **this** screen, so a client that has not
    // measured the session yet must adopt it before parsing: written at a
    // taller placeholder size, the caret lands above the end of the buffer and
    // a later row-shrink reflow drops every line below it — the snapshot's
    // newest history (#2483). A failed read costs the geometry, not the text;
    // the marker then states none rather than a guess.
    let screen_result = if observing {
        tmux.ops().window_size_observing(session_name).await
    } else {
        tmux.ops().window_size(session_name).await
    };
    let screen = match screen_result {
        Ok(size) => Some(size),
        Err(e) => {
            warn!("bootstrap: pane size for {session_name} failed: {e:#}");
            None
        }
    };
    // The pane's unwritten screen is dropped before anything else, so what
    // follows counts history rather than geometry — `capture-pane` ends at the
    // bottom of the visible pane, and on a shell that has not filled its screen
    // most of what it returns is rows nothing was ever written to. The cursor
    // row is the floor: an application that paused on an empty row owns that
    // row, and trimming it would move the caret up with the text (#2464).
    crate::server::bootstrap::strip_trailing_blank_rows(
        &mut capture,
        cursor.map(|(_, y, pane_height)| (y, pane_height)),
    );
    // The ceiling is applied to the *capture*, before the two translations
    // below. Both of them grow the frame — the escapes by under 100 bytes, the
    // CRs by one per line — and counting either against the ceiling would make
    // it a different number of history bytes depending on which modes happened
    // to be on and how the lines happened to be split.
    let bounded = crate::server::bootstrap::bound(capture);
    let text = crate::server::bootstrap::as_terminal_stream(&bounded.bytes);
    // An absolute cursor placement is only meaningful when every input it
    // depends on is trustworthy: a truncated capture dropped leading rows
    // (the row indices moved with them), origin mode addresses relative to the
    // scroll region rather than the screen, and a missing mode answer means
    // the destination buffer is unknown. In any of those the caret is left
    // alone and the fidelity below says the reconstruction is partial.
    let origin = flags.is_some_and(|flags| flags.origin);
    let place_cursor = cursor.filter(|_| !bounded.truncated && !origin && modes_complete);
    let mut bytes = Vec::with_capacity(modes.len() + text.len() + 24);
    // Modes first, so the application's screen is entered before its text is
    // written into it. This is also the buffer selection a retained renderer
    // needs: the client's own reconnect reset ran on whichever buffer it was
    // showing (#2464).
    bytes.extend_from_slice(&modes);
    // Then clear the now-selected buffer and home: the client's reset ran
    // before the buffer switch, so without this the text would be drawn into
    // whatever the retained renderer had restored.
    bytes.extend_from_slice(crate::server::bootstrap::SCREEN_RESET);
    bytes.extend_from_slice(&text);
    if let Some((x, y, _pane_height)) = place_cursor {
        bytes.extend(crate::server::bootstrap::cursor_escape(x, y));
    }
    let bounded = crate::server::bootstrap::Bounded {
        bytes,
        truncated: bounded.truncated,
    };
    let payload = bootstrap_payload(
        wire_name,
        bounded.bytes,
        bounded.truncated,
        tmux_capture_fidelity(bounded.truncated, modes_complete, place_cursor.is_some()),
        cut,
        screen,
    );
    let msg = new_message(msg_types::TERMINAL_OUTPUT, payload);
    let Ok(json) = serde_json::to_string(&msg) else {
        return Ok(None);
    };
    match outbound.send_attach_response(WsFrame::Text(json)).await {
        Ok(written) => Ok(Some(written)),
        Err(OutboundError::Stalled) => {
            // The honest verdict, and the same one the live-output task takes:
            // a client that cannot drain a one-off snapshot is not going to
            // drain the session behind it.
            warn!("bootstrap: client stalled on the snapshot for {session_name}");
            outbound.close();
            Err(OutboundError::Stalled)
        }
        Err(error) => Err(error),
    }
}

pub fn new_message<P: Serialize>(msg_type: &str, payload: P) -> Message<P> {
    Message {
        msg_type: msg_type.to_string(),
        id: uuid::Uuid::new_v4().to_string(),
        timestamp: now_timestamp(),
        payload,
    }
}

/// Create a response message that echoes the request ID for correlation.
fn make_response<P: Serialize>(request_id: &str, msg_type: &str, payload: P) -> Message<P> {
    Message {
        msg_type: msg_type.to_string(),
        id: request_id.to_string(),
        timestamp: now_timestamp(),
        payload,
    }
}

/// Flatten an `anyhow` error chain into one message.
///
/// `Error::to_string` renders only the outermost context, which hid the actual
/// cause from clients — a failed directory delete reported just the path, not
/// "Directory not empty". Joining the chain keeps the operation context while
/// surfacing the underlying OS error.
fn format_error_chain(error: &anyhow::Error) -> String {
    let mut parts = vec![error.to_string()];
    parts.extend(error.chain().skip(1).map(ToString::to_string));
    parts.join(": ")
}

pub(crate) fn make_error(request_id: &str, code: &str, message: &str) -> Message<ErrorPayload> {
    Message {
        msg_type: msg_types::ERROR.to_string(),
        id: request_id.to_string(),
        timestamp: now_timestamp(),
        payload: ErrorPayload {
            code: code.to_string(),
            message: message.to_string(),
        },
    }
}

fn make_ok(request_id: &str, message: &str) -> Message<OkPayload> {
    Message {
        msg_type: msg_types::OK.to_string(),
        id: request_id.to_string(),
        timestamp: now_timestamp(),
        payload: OkPayload {
            message: message.to_string(),
        },
    }
}

// ---------------------------------------------------------------------------
// Server
// ---------------------------------------------------------------------------

/// How many P2P TCP connections may be in a TLS/WebSocket handshake at once
/// (#2653).
///
/// This is the admission bound **before** authentication. An accepted socket
/// that has not yet presented a credential occupies one slot; the listener
/// closes excess sockets instead of spawning work for them. Once the upgrade
/// callback has authorized the peer the slot is released, so the bound is about
/// incomplete handshakes and never about how many Sessions a node can serve.
///
/// 64: a legitimate client completes TLS and the HTTP upgrade in milliseconds
/// on a LAN, so 64 concurrent upgrades is far beyond what a burst of browser
/// tabs produces. A silent peer can hold a slot for at most
/// [`DEFAULT_P2P_HANDSHAKE_TIMEOUT`], which is what keeps the bound meaningful
/// under a flood of connections that never speak.
pub const DEFAULT_P2P_MAX_PENDING_HANDSHAKES: usize = 64;

/// How many upgraded-but-unauthenticated WebSockets may exist at once.
///
/// The HTTP admission slot ends at the upgrade, so this is the bound that keeps
/// a burst of upgraded sockets from growing a task and a queue per peer before
/// any of them proves the Agent Token (`#3439` W2). An upgrade beyond it is
/// answered `503` without spawning a connection task.
pub const DEFAULT_P2P_MAX_PENDING_AUTH: usize = 64;

/// The absolute deadline for an upgraded socket's first successful
/// `client.auth`.
///
/// The upgrade no longer carries a credential (#3440): authentication is the
/// first protocol frame. The deadline starts at the upgrade and is **not**
/// reset by a Ping, malformed JSON, a refused authentication or a business
/// frame, so a peer cannot keep an unauthenticated socket by feeding it frames
/// (`#3439` W2).
pub const P2P_AUTH_FRAME_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// How long one P2P connection may take to complete TLS and the WebSocket
/// upgrade (#2653).
///
/// Covers a peer that sends nothing at all, a partial TLS record, and a partial
/// HTTP request: the deadline starts after `accept` and ends when the upgrade
/// callback has authenticated a credential, which is exactly the window in
/// which the peer is unauthenticated. Ten seconds is generous for a TLS
/// handshake on a slow link and short enough that idle peers cannot occupy the
/// admission budget indefinitely.
pub const DEFAULT_P2P_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// The frame limits the listener has always enforced. Stated explicitly rather
/// than left to a default: `#3439` moved the transport, not the bounds.
/// A progress-report reconcile notice is exception-only bookkeeping. A
/// subscriber with clogged outbound must not park the physical reader (and
/// every other Session multiplexed on it) waiting for room (#4435).
const RECONCILE_NOTICE_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(500);
const MAX_WS_MESSAGE_BYTES: usize = 64 * 1024 * 1024;
const MAX_WS_FRAME_BYTES: usize = 16 * 1024 * 1024;

/// The Agent's pre-authentication admission policy for its P2P listener
/// (#2653).
///
/// One value rather than two loose parameters: both are enforced by the same
/// accept loop, and a caller that could set the bound without the deadline — or
/// the other way round — could restate "unbounded pending handshakes" as a
/// supported configuration. `runtime.rs` passes the default; tests pass a small
/// bound and a short deadline to observe saturation and recovery.
#[derive(Debug, Clone, Copy)]
pub struct P2pHandshakePolicy {
    /// Maximum number of connections concurrently in TLS/WebSocket handshake.
    ///
    /// Clamped by [`AgentServer::start`] to `1..=Semaphore::MAX_PERMITS`: a
    /// bound of zero would be a listener that admits nobody, and a value above
    /// Tokio's semaphore limit would panic rather than fail the start.
    pub max_pending: usize,
    /// Deadline covering both the TLS handshake and the WebSocket upgrade.
    pub timeout: Duration,
    /// Maximum number of upgraded-but-unauthenticated WebSockets at once.
    ///
    /// A separate budget from [`Self::max_pending`]: the HTTP admission slot is
    /// released when the upgrade is answered, so upgraded sockets that have not
    /// sent `client.auth` yet need their own bound (`#3439` W2). An upgrade
    /// beyond this budget is refused with `503` before a connection task is
    /// started.
    pub max_pending_auth: usize,
    /// The **absolute** deadline for the first successful `client.auth` on an
    /// upgraded socket.
    ///
    /// It starts at upgrade and is not reset by a Ping, malformed JSON, a
    /// refused authentication or any business frame, so a peer cannot keep an
    /// unauthenticated socket by feeding it frames.
    pub auth_timeout: Duration,
}

impl Default for P2pHandshakePolicy {
    fn default() -> Self {
        Self {
            max_pending: DEFAULT_P2P_MAX_PENDING_HANDSHAKES,
            timeout: DEFAULT_P2P_HANDSHAKE_TIMEOUT,
            max_pending_auth: DEFAULT_P2P_MAX_PENDING_AUTH,
            auth_timeout: P2P_AUTH_FRAME_TIMEOUT,
        }
    }
}

/// WebSocket server that accepts P2P client connections and routes
/// terminal I/O to/from per-client PTY sessions.
/// What the runtime composition lends this server, as opposed to what it
/// configures it with.
///
/// Grouped because they travel together and for no other reason: `runtime.rs`
/// builds each of them exactly once and hands the *same* values to the
/// `ServerClient`, because a second instance of either is a second, emptier
/// one — a resize lane nothing reads, a credential store nothing writes grants
/// into. Passing them separately was one parameter past the lint's limit and
/// eight positional arguments at every call site, which is the smell the lint
/// exists to report rather than a rule to get around.
pub struct AgentServerContext {
    /// The lane resize events are published to for the central server (relay).
    pub resize: ResizeReporter,
    /// The Agent Token verifier this listener honours (#3440).
    pub auth: Arc<P2pAuth>,
    /// The **process's** mutation lane (`#1021`).
    ///
    /// Built once by the runtime and handed to the central connection as well
    /// as to this server, so a session mutated over either path queues in one
    /// lane and `same resource → FIFO` is a statement about the session rather
    /// than about which socket carried the frame. That this arrives through the
    /// context rather than being built here is the fix: this object used to mint
    /// its own, which is precisely why the two paths could interleave.
    pub mutations: Arc<KeyedLane<ResourceKey>>,
    /// The Agent's one SessionManager (#2469 slice 3).
    ///
    /// Built by `runtime.rs` with the memory threshold applied and shared by
    /// every entrypoint — this listener, the central connection, the
    /// heartbeat and the session watcher. A second construction site would be
    /// a second, independently configured owner of the same tmux server.
    pub tmux: Arc<SessionManager>,
    /// Session-owned metadata (#2789). One store per Agent process, shared by
    /// the P2P listener and the Server connection, so both paths serialize
    /// writes against the same per-instance lock.
    pub session_metadata: Arc<SessionMetadataStore>,
    /// The fixed column count this Agent creates Sessions at (#2487).
    ///
    /// The Agent owns the tmux pane, so this is the creation-time width for a
    /// Session that does not have one yet. It is the standalone policy; in a
    /// central deployment the Server states the same release-selected value
    /// on create/attach. An existing Session keeps its pane's width regardless
    /// of this value.
    pub terminal_cols: u16,
    /// How many unauthenticated connections may be mid-handshake, and for how
    /// long (#2653). Defaulted here rather than configured: the default is the
    /// policy, and tests are the only callers that need a smaller bound and a
    /// shorter deadline.
    pub handshake_policy: P2pHandshakePolicy,
    /// The verified, read-only server registry (#4601). Present when discovery
    /// is enabled; a scoped attach resolves only through it and fails closed
    /// when it is absent.
    #[cfg(unix)]
    pub discovery: Option<Arc<crate::tmux::discovery::TmuxServerRegistry>>,
}

pub struct AgentServer {
    tmux_manager: Arc<SessionManager>,
    /// Session-owned metadata (#2789).
    session_metadata: Arc<SessionMetadataStore>,
    /// The one Session service every connection asks for a backend.
    service: Arc<SessionService>,
    /// Agent-wide P2P lease, retained terminal history and peer fan-out.
    sessions: Arc<SessionRegistry>,
    file_ops: Arc<FileOps>,
    /// The one mutation lane every peer-to-peer connection of this agent
    /// dispatches into. Built here because the resources its keys name — one
    /// tmux server, one file sandbox — are here. See
    /// `server::execution::mutation_scheduler`.
    mutations: Arc<KeyedLane<ResourceKey>>,
    /// The process's **reserved** Stream execution lane (#4503), separate from
    /// the mutation lane so ordinary work cannot consume Stream capacity.
    streams: Arc<KeyedLane<ResourceKey>>,
    shutdown_tx: mpsc::Sender<()>,
    shutdown_rx: Option<mpsc::Receiver<()>>,
    tls_acceptor: Option<tokio_rustls::TlsAcceptor>,
    listen_address: String,
    agent_id: String,
    /// Default working directory for new tmux sessions created via P2P.
    default_working_dir: String,
    /// The fixed column count this Agent creates Sessions at (#2487).
    terminal_cols: u16,
    /// How the agent attaches to tmux sessions (plain PTY or control mode).
    attach_mode: AttachMode,
    /// The lane tmux resize events are published to for the central server
    /// (relay). Carries the FULL session id (`agent:name`), cols, rows, and
    /// keeps only the latest size per session — see [`crate::server::resize`]
    /// for why a level-valued signal gets a coalescing lane rather than a
    /// queue.
    resize: ResizeReporter,
    /// The endpoint-owned verifier for inbound connections (#3440). Built once
    /// by `runtime.rs` from the durable Agent Token; there is no grant store to
    /// keep in sync.
    auth: Arc<P2pAuth>,
    /// How unauthenticated connections are admitted and how long one may take
    /// to complete its request (#2653). Enforced by [`Self::start`]'s accept
    /// loop and the shared [`nession_runtime::ingress::serve`] deadline; the
    /// same policy is never re-derived per connection.
    handshake_policy: P2pHandshakePolicy,
    /// The MCP endpoint (`#565`) mounted on this listener, when enabled.
    mcp: Option<Arc<McpService>>,
    coding_agent: Option<Arc<crate::coding_agent::CodingAgentEndpoint>>,
    /// The opt-in read-only OCI Registry capability (`#4090`) mounted on this
    /// listener when `[registry] enabled = true`. `None` exposes no `/v2/`
    /// endpoint and advertises nothing of the private local CAS.
    registry: Option<Arc<crate::registry::AgentReadOnlyRegistry>>,
    /// The post-create preparation hook composed by `runtime.rs` (`#4073`).
    /// `None` for a directly constructed server (tests), which must not write
    /// external capability state.
    session_created: Option<crate::session_created::SharedSessionCreatedHook>,
    /// The verified server registry for scoped attach (#4601).
    #[cfg(unix)]
    discovery: Option<Arc<crate::tmux::discovery::TmuxServerRegistry>>,
}

/// Translate a legacy attach-time `env_snapshots` list into the binding model.
///
/// Attach is environment-neutral for every canonical client. This exists only
/// for a client written before #170: it resolves profiles at attach time, so
/// the honest translation is an explicit binding replacement, not a hidden
/// attach-owned layer. New clients send no snapshots and take the no-op path.
async fn apply_legacy_attach_env(
    tmux: &SessionManager,
    session_name: &str,
    snapshots: &[EnvSnapshot],
) -> anyhow::Result<()> {
    if snapshots.is_empty() {
        return Ok(());
    }
    warn!(
        "legacy attach-time env snapshots for session {session_name}; translating to a binding replacement"
    );
    let profiles = profiles_from_snapshots(snapshots, "attach");
    let revision = tmux.env().next_local_revision(session_name).await?;
    tmux.env()
        .apply_binding(session_name, revision, &profiles, snapshots)
        .await
        .map(|_| ())
}

/// One resolved attach target (#4601).
///
/// `key` is the wire/registry identity (a legacy name, or an opaque scoped
/// id); `native_name` is the tmux name every target command must use. The
/// endpoint is either the Agent's primary manager or a freshly verified
/// admitted external server.
struct AttachTarget {
    key: String,
    native_name: String,
    tmux: crate::tmux::ops::TmuxDep,
    external: bool,
}

/// Apply a pre-#170 attach-time snapshot list to the target.
///
/// An externally discovered Session is not Nession-owned state: its
/// environment is never mutated by an attach, so a non-empty snapshot list is
/// refused rather than silently ignored.
async fn apply_attach_env(
    tmux: &SessionManager,
    target: &AttachTarget,
    snapshots: &[EnvSnapshot],
) -> anyhow::Result<()> {
    if target.external {
        if !snapshots.is_empty() {
            anyhow::bail!(
                "environment snapshots are not supported for an externally discovered Session"
            );
        }
        return Ok(());
    }
    apply_legacy_attach_env(tmux, &target.native_name, snapshots).await
}

/// The size an attach should give the session.
///
/// **Width is not the attaching client's.** Since #2487 the column count is a
/// Session invariant: an existing tmux pane keeps the width it has, and a
/// session that does not exist yet is created at the Agent/Server-configured
/// width (or, for a client that measured and is creating the session, the
/// stated width — the relay path replaces it with the Server's value). Only
/// rows follow the active client's usable height.
///
/// A client that has measured its viewport states the height it wants. A
/// client that has **not** — a page that has not laid its terminal out yet —
/// can only send the payload's placeholder, and acting on it resizes the
/// **shared** window to the placeholder height and back: two real size
/// changes, each of which makes an inline-drawing application repaint its
/// screen into the scrollback the user then reads it from (#1265).
///
/// Inheriting the pane's current size makes the attach a no-op for the
/// geometry, so the client's first real measurement is the only resize — and
/// it is the size the client is about to be looking at, rather than one it
/// never measured.
///
/// A read that fails keeps the stated placeholder for height. The session is
/// very often about to be reported missing by the attach itself, and *that* is
/// the error worth surfacing; substituting a size here would only hide which
/// of the two happened.
async fn resolve_attach_size(
    tmux: &crate::tmux::ops::TmuxDep,
    session_name: &str,
    payload: &ClientAttachPayload,
    configured_cols: u16,
    observing: bool,
) -> (u16, u16) {
    let authoritative = payload.size_is_authoritative();
    // The pane read is no longer skippable for a measured client: its width is
    // the Session's authority even when the client measured its own viewport.
    let pane = if observing {
        tmux.ops().window_size_observing(session_name).await.ok()
    } else {
        tmux.ops().window_size(session_name).await.ok()
    };
    choose_attach_size(
        authoritative,
        (payload.width, payload.height),
        pane,
        configured_cols,
    )
}

/// The decision [`resolve_attach_size`] makes, separated from the tmux read so
/// it can be tested without a server — and so the rule is one expression
/// rather than something a reader has to reassemble from two branches.
///
/// `pane` is the session's current size, or `None` when it could not be read.
/// A read that fails keeps the stated height: the session is very often about
/// to be reported missing by the attach itself, and *that* is the error worth
/// surfacing.
///
/// The width rule:
/// - an existing pane's width is authoritative, whatever the client sent;
/// - a missing pane means this attach creates the Session. A measured client's
///   stated width is used (the relay path states the Server's configured
///   width); a client that has not measured cannot have chosen a width, so the
///   configured one is used rather than the payload placeholder.
fn choose_attach_size(
    authoritative: bool,
    stated: (u16, u16),
    pane: Option<(u16, u16)>,
    configured_cols: u16,
) -> (u16, u16) {
    let cols = match pane {
        Some((cols, _)) => cols,
        None if authoritative => stated.0,
        None => configured_cols,
    };
    let rows = if authoritative {
        stated.1
    } else {
        pane.map_or(stated.1, |(_, rows)| rows)
    };
    (cols, rows)
}

/// Handle to a running [`AgentServer`]. Clone and keep around to request
/// a graceful shutdown. When all handles are dropped the server keeps
/// running until the process exits; call [`ServerHandle::shutdown`] to
/// stop it explicitly.
#[derive(Clone)]
pub struct ServerHandle {
    shutdown_tx: mpsc::Sender<()>,
    /// The pre-authentication admission budget (#2653), readable so a test can
    /// prove a slot was released rather than infer it from how fast a later
    /// dial happens. Never taken by the handle itself; the accept loop and the
    /// pending handshake tasks are the only owners.
    handshake_slots: Arc<Semaphore>,
    /// Set when the listener has stopped accepting, settled every upgraded
    /// task and closed the backends (`#3439` W3).
    closed: watch::Receiver<bool>,
}

impl ServerHandle {
    /// Request the server to stop accepting new connections and shut down.
    ///
    /// This is the *request*; it resolves when the listener accepted it. Use
    /// [`Self::wait_closed`] when the caller needs the completion barrier: the
    /// accept loop stopped, every upgraded connection settled, and the
    /// terminal backends are closed.
    pub async fn shutdown(&self) -> Result<()> {
        self.shutdown_tx
            .send(())
            .await
            .context("failed to send shutdown signal")
    }

    /// Wait until the listener has fully settled.
    ///
    /// A distinct barrier rather than a stronger `shutdown`: the signal and the
    /// settle are two facts, and a caller that only wants to request shutdown
    /// should not be forced to wait. Late callers observe a closed listener
    /// immediately.
    pub async fn wait_closed(&self) {
        let mut closed = self.closed.clone();
        let _ = closed.wait_for(|value| *value).await;
    }

    /// How many unauthenticated connections this listener can still admit
    /// (#2653).
    ///
    /// The admission budget itself is internal, but its occupancy is the direct
    /// observation that a refused, failed or timed-out handshake returned its
    /// slot — and, outside tests, a health signal for a listener under a
    /// connection flood. A shut-down listener reports **zero**, not the permits
    /// its aborted handshakes released: full capacity on a dead listener is the
    /// one reading this signal must never give.
    pub fn available_handshake_slots(&self) -> usize {
        if self.handshake_slots.is_closed() {
            0
        } else {
            self.handshake_slots.available_permits()
        }
    }
}

/// The Agent services one authenticated P2P connection runs on.
///
/// Grouped so the ingress closure and the message loop carry one value rather
/// than thirteen positional parameters. Every field is an `Arc` clone or a
/// plain value the runtime built once; a second construction site would be a
/// second owner of the same tmux server, Session map or mutation lane.
#[derive(Clone)]
struct AgentIngress {
    tmux: Arc<SessionManager>,
    service: Arc<SessionService>,
    sessions: Arc<SessionRegistry>,
    file_ops: Arc<FileOps>,
    session_metadata: Arc<SessionMetadataStore>,
    mutations: Arc<KeyedLane<ResourceKey>>,
    /// The process's reserved Stream lane (#4503).
    streams: Arc<KeyedLane<ResourceKey>>,
    default_working_dir: String,
    terminal_cols: u16,
    listen_address: String,
    agent_id: String,
    attach_mode: AttachMode,
    resize: ResizeReporter,
    /// The composed contribution catalog and its Tool context (`#3778`).
    /// `None` when MCP is disabled; the direct P2P contribution route then
    /// refuses with a truthful unavailable answer.
    mcp_catalog: Option<Arc<nession_mcp::McpCatalog>>,
    mcp_tool_context: Option<Arc<nession_mcp::ToolContext>>,
    coding_agent: Option<Arc<crate::coding_agent::CodingAgentEndpoint>>,
    /// Capability preparation after a Session is created (`#4073`). `None`
    /// when the runtime did not compose one (direct test constructions).
    session_created: Option<crate::session_created::SharedSessionCreatedHook>,
    /// The verified server registry for scoped attach (#4601).
    #[cfg(unix)]
    discovery: Option<Arc<crate::tmux::discovery::TmuxServerRegistry>>,
}

/// The connection-lifetime facts one P2P socket is served under.
///
/// Grouped rather than passed one by one so `serve_connection`'s parameter list
/// stays within the workspace's argument bound; none of these is an independent
/// decision at its call site.
struct ConnectionOptions {
    auth_timeout: Duration,
    tls: bool,
    shutdown: watch::Receiver<bool>,
}

/// The process-owned lanes one peer-to-peer connection dispatches into: the
/// shared mutation lane and the reserved Stream lane (#4503).
struct ProcessLanes {
    mutations: Arc<KeyedLane<ResourceKey>>,
    streams: Arc<KeyedLane<ResourceKey>>,
}

/// Router state for one accepted P2P connection.
#[derive(Clone)]
struct P2pHttpState {
    /// This connection's pre-authentication claim (#2653).
    slot: AdmissionSlot,
    addr: SocketAddr,
    ingress: AgentIngress,
    /// This Agent's own inbound token verifier (#3440).
    auth: Arc<P2pAuth>,
    /// The optional MCP endpoint mounted on the same listener (`#565`).
    mcp: Option<Arc<McpService>>,
    /// The opt-in read-only OCI Registry capability (`#4090`), when enabled.
    registry: Option<Arc<crate::registry::AgentReadOnlyRegistry>>,
    /// The pre-authentication deadline for this connection (#2653).
    deadline: Duration,
    /// The listener's budget for upgraded-but-unauthenticated sockets
    /// (`#3439` W2); acquired before an upgrade is answered.
    pending_auth: Arc<Semaphore>,
    /// The absolute deadline for the first successful `client.auth`.
    auth_timeout: Duration,
    /// Whether this listener serves TLS, for the connection's metric identity
    /// (#4437 SC-02).
    tls: bool,
    /// The listener's owner of upgraded WebSocket tasks and their shutdown
    /// signal (`#3439` W3).
    supervisor: Arc<ConnectionSupervisor>,
}

/// Owns the upgraded WebSocket tasks this listener admitted, and the signal
/// that ends them.
///
/// The accept loop tracks only the HTTP connection futures. An answered upgrade
/// hands its socket to an Axum callback that runs outside that set, so without
/// one owner a listener shutdown could close the terminal backends under
/// readers that were still running and return before they settled (`#3439`
/// W3). Every upgraded task is spawned here from the upgrade callback, wakes on
/// the durable shutdown signal, and is drained — with a grace, then aborted —
/// before the listener closes the backends.
struct ConnectionSupervisor {
    /// Durable shutdown signal. Each upgraded connection subscribes before its
    /// first read, so a shutdown that lands before or during a read is not a
    /// lost wake-up.
    shutdown_tx: watch::Sender<bool>,
    /// Set once the listener has stopped accepting, its HTTP futures are gone,
    /// every upgraded task has settled (or been aborted), and the backends have
    /// been closed. `ServerHandle::wait_closed` observes this.
    closed_tx: watch::Sender<bool>,
    tasks: Mutex<JoinSet<()>>,
}

impl ConnectionSupervisor {
    fn new() -> Arc<Self> {
        let (shutdown_tx, _) = watch::channel(false);
        let (closed_tx, _) = watch::channel(false);
        Arc::new(Self {
            shutdown_tx,
            closed_tx,
            tasks: Mutex::new(JoinSet::new()),
        })
    }

    fn subscribe(&self) -> watch::Receiver<bool> {
        self.shutdown_tx.subscribe()
    }

    fn closed_receiver(&self) -> watch::Receiver<bool> {
        self.closed_tx.subscribe()
    }

    /// Register one upgraded connection. While shutdown is in progress the
    /// task is dropped instead of spawned: its socket closes with it, which is
    /// the only answer a peer whose listener is gone can get.
    async fn spawn(&self, task: impl std::future::Future<Output = ()> + Send + 'static) {
        let mut tasks = self.tasks.lock().await;
        if *self.shutdown_tx.borrow() {
            return;
        }
        tasks.spawn(task);
    }

    /// Signal every upgraded connection, then drain them within the shutdown
    /// grace. A straggler is aborted only after the grace, and the set is
    /// joined to completion so the caller can close backends with no reader
    /// left running.
    async fn shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
        let mut tasks = self.tasks.lock().await;
        let drained = tokio::time::timeout(SHUTDOWN_GRACE, async {
            while tasks.join_next().await.is_some() {}
        })
        .await;
        if drained.is_err() {
            warn!(
                "P2P upgraded connections did not settle within {:?}; aborting the remainder",
                SHUTDOWN_GRACE
            );
            tasks.abort_all();
            while tasks.join_next().await.is_some() {}
        }
    }

    fn mark_closed(&self) {
        let _ = self.closed_tx.send(true);
    }
}

/// Marks the listener closed even if its task unwinds, so `wait_closed` is a
/// completion barrier rather than a promise about a channel send.
struct ClosedOnDrop(Arc<ConnectionSupervisor>);

impl Drop for ClosedOnDrop {
    fn drop(&mut self) {
        self.0.mark_closed();
    }
}

/// Build the explicit route table for one accepted P2P socket.
///
/// Axum owns the HTTP grammar and the WebSocket Upgrade. The Agent keeps its
/// one listener: the optional MCP endpoint is a route on it, and every other
/// path is the P2P upgrade — which the Agent has always accepted at the
/// authority root as well as at `/ws`, because a configured `connect_url` may
/// carry any path.
fn p2p_router(state: P2pHttpState) -> Router {
    let mcp_path = state.mcp.as_ref().map(|mcp| mcp.path().to_string());
    // The opt-in read-only `/v2/` Registry router (#4090), when enabled. It is
    // stateless once built and merged below so its requests share the same
    // admission-slot backstop as the P2P upgrade and MCP routes.
    let registry_router = state.registry.as_ref().map(|registry| registry.router());
    let slot = state.slot.clone();
    let mut router = Router::new();
    // The credential-free reachability probe (#4618), reserved ahead of the
    // any-path upgrade fallback. The P2P listener has no Origin allowlist (its
    // WS upgrade admits any Origin), so the probe uses a credential-free
    // wildcard. Config validation refuses an MCP path that claims `/probe`; the
    // guard avoids a duplicate-route panic if that is ever bypassed.
    if !mcp_path
        .as_deref()
        .is_some_and(nession_runtime::probe::is_reserved_probe_path)
    {
        router = router.route(
            nession_runtime::probe::PROBE_PATH,
            get(p2p_probe).options(p2p_probe_preflight),
        );
    }
    if let Some(path) = mcp_path.as_deref() {
        router = router.route(path, any(mcp_http));
    }
    let mut router = router.fallback(p2p_upgrade_or_not_found).with_state(state);
    if let Some(registry_router) = registry_router {
        router = router.merge(registry_router);
    }
    router.layer(axum::middleware::from_fn_with_state(
        slot,
        ingress::release_after_response,
    ))
}

/// The P2P upgrade route, for any path the MCP endpoint did not claim.
///
/// A request that is not an upgrade is an ordinary unmatched request (404);
/// one that is upgrade-shaped but malformed gets Axum's own rejection. The
/// upgrade grants no authority by itself: authentication is the first protocol
/// frame, so an accepted socket that never authenticates holds nothing (#3440).
async fn p2p_upgrade_or_not_found(
    State(state): State<P2pHttpState>,
    request: axum::extract::Request,
) -> Response {
    if !ingress::looks_like_websocket_upgrade(request.method(), request.headers()) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let (mut parts, _body) = request.into_parts();
    let ws = match WebSocketUpgrade::from_request_parts(&mut parts, &state).await {
        Ok(ws) => ws,
        Err(rejection) => return rejection.into_response(),
    };

    // The upgrade itself is not authentication. The socket has no business
    // frame until `client.auth` succeeds; that gate lives on the reader task,
    // where it settles once, in arrival order, before any lane (#3440).
    //
    // The HTTP admission slot ends here, so the upgraded socket takes the
    // *pending-auth* budget instead (#3439 W2). Refusing before the upgrade
    // means a peer beyond the budget costs an HTTP response, not a connection
    // task with queues and a writer.
    let Ok(pending_auth) = Arc::clone(&state.pending_auth).try_acquire_owned() else {
        debug!(
            addr = %state.addr,
            "refusing a P2P upgrade: every pending-authentication slot is occupied"
        );
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    state.slot.release();
    info!("WebSocket upgrade accepted from {}", state.addr);
    let auth = Arc::clone(&state.auth);
    let addr = state.addr;
    let auth_timeout = state.auth_timeout;
    let tls = state.tls;
    let ingress_context = state.ingress;
    let supervisor = Arc::clone(&state.supervisor);
    ws.max_message_size(MAX_WS_MESSAGE_BYTES)
        .max_frame_size(MAX_WS_FRAME_BYTES)
        .on_upgrade(move |socket| async move {
            let shutdown = supervisor.subscribe();
            supervisor
                .spawn(async move {
                    if let Err(e) = AgentServer::serve_connection(
                        AxumWebSocket::new(socket),
                        auth,
                        addr,
                        ingress_context,
                        pending_auth,
                        ConnectionOptions {
                            auth_timeout,
                            tls,
                            shutdown,
                        },
                    )
                    .await
                    {
                        info!("connection error from {}: {:#}", addr, e);
                    }
                })
                .await;
        })
}

/// The reserved reachability probe on the P2P listener (#4618).
///
/// Credential-free, body-free, no pending-auth slot and no business work: a
/// `204` + `Nession-Probe: v1` states only that this HTTP path responded. The
/// P2P upgrade has no Origin allowlist, so the probe answers any Origin with a
/// credential-free wildcard and exposes the marker for cross-origin reads.
async fn p2p_probe(State(state): State<P2pHttpState>, headers: HeaderMap) -> Response {
    state.slot.release();
    nession_runtime::probe::probe_success(&headers, nession_runtime::probe::ProbeOriginPolicy::Any)
}

/// OPTIONS preflight for the P2P probe route (Private Network Access included).
async fn p2p_probe_preflight(State(state): State<P2pHttpState>, headers: HeaderMap) -> Response {
    state.slot.release();
    nession_runtime::probe::probe_preflight(
        &headers,
        nession_runtime::probe::ProbeOriginPolicy::Any,
    )
}

/// The optional MCP endpoint on the P2P listener.
async fn mcp_http(State(state): State<P2pHttpState>, request: axum::extract::Request) -> Response {
    // MCP is not a P2P peer: it has its own bearer check and its own request
    // deadline, and it must not hold the pre-authentication budget for a tool
    // call.
    state.slot.release();
    match state.mcp.as_ref() {
        Some(mcp) => mcp.handle(request).await.into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// Everything one peer-to-peer request needs in order to be answered.
///
/// The arms of the P2P dispatch used to close over thirteen locals of
/// [`Self::handle_request`]. That is *why* the dispatch could not be
/// declared: a declaration emits both the descriptor list and the
/// dispatcher, and a dispatcher that needs thirteen things in scope cannot
/// be a free function — while a generated one taking thirteen parameters
/// trips `clippy::too_many_arguments`, and the fixes for that are an
/// `#[allow]` or a threshold change, neither of which this repository
/// permits. Bundling them makes it one parameter, which is the whole point.
///
/// The payload is deliberately **not** a field. Eighteen arms *consume* it
/// (`serde_json::from_value`), so a borrowed field would put a clone on
/// every one of them; it travels alongside instead, which also keeps the
/// eventual dispatcher at three parameters.
///
/// Borrowed rather than owned: this lives for the length of one request and
/// the caller already holds every one of these.
pub(crate) struct P2pRequest<'a> {
    /// The request id, echoed on the reply.
    id: &'a str,
    tmux: &'a Arc<SessionManager>,
    service: &'a Arc<SessionService>,
    sessions: &'a Arc<SessionRegistry>,
    client_id: &'a Arc<Mutex<Option<String>>>,
    peer_token: &'a Arc<()>,
    outbound: &'a P2pOutbound,
    default_working_dir: &'a str,
    /// The fixed column count this Agent creates Sessions at (#2487). Copied
    /// because it is a plain number, unlike the borrows around it.
    terminal_cols: u16,
    file_ops: &'a Arc<FileOps>,
    session_metadata: &'a Arc<SessionMetadataStore>,
    listen_address: &'a str,
    agent_id: &'a str,
    /// Borrowed rather than held: `AttachMode` is not `Copy`, and taking it by
    /// value would move it out of `handle_request` for every arm that still
    /// names the local directly.
    attach_mode: &'a AttachMode,
    /// The agent's resize lane, which this socket publishes the control
    /// channel's size changes into (`#961-D`; `crate::tmux::control` says which
    /// notification those actually are). See [`crate::server::resize`].
    resize: &'a ResizeReporter,
    /// The composed contribution catalog and its Tool context (`#3778`).
    mcp_catalog: Option<&'a Arc<nession_mcp::McpCatalog>>,
    mcp_tool_context: Option<&'a Arc<nession_mcp::ToolContext>>,
    /// Capability preparation after a Session is created (`#4073`).
    session_created: Option<&'a crate::session_created::SharedSessionCreatedHook>,
    /// The verified server registry for scoped attach (#4601).
    #[cfg(unix)]
    discovery: Option<&'a Arc<crate::tmux::discovery::TmuxServerRegistry>>,
    /// Whether the authenticated peer negotiated `session.scoped_id.v1` (#4832).
    scoped_session_id_capable: bool,
}

impl P2pRequest<'_> {
    /// Resolve the attach identity to a verified target (#4601).
    ///
    /// A scoped id resolves only through the admitted external registry and
    /// fails closed when discovery is absent; it never falls back to a
    /// same-named primary Session. A legacy name keeps the primary endpoint.
    async fn resolve_attach_target(&self, requested: &str) -> Result<AttachTarget, String> {
        // Only a value that decodes as the scoped form is routed as one. A
        // legacy tmux name may legally begin with `s1_`; it must keep
        // resolving as a primary name (#4601, review P2-6).
        if matches!(
            nession_protocol::contracts::session::v1::decode_session_id(requested),
            Ok(nession_protocol::contracts::session::v1::DecodedSessionId::Scoped(_))
        ) {
            if !self.scoped_session_id_capable {
                return Err(
                    nession_protocol::contracts::session::v1::scoped_session_capability_refusal_message(
                        requested,
                    ),
                );
            }
            #[cfg(unix)]
            {
                let Some(discovery) = self.discovery else {
                    return Err(
                        "scoped Session attach is unavailable because discovery is disabled"
                            .to_string(),
                    );
                };
                let target = crate::tmux::external::resolve(discovery, self.agent_id, requested)
                    .await
                    .map_err(|error| format!("{error:#}"))?;
                return Ok(AttachTarget {
                    key: requested.to_string(),
                    // Exact native target: the display name is a label and may be
                    // reused by a replacement between resolution and use.
                    native_name: target.native_session_id,
                    tmux: crate::tmux::ops::TmuxDep::injected(crate::tmux::cmd::TmuxCmd::bare(
                        "tmux",
                        target.socket,
                    )),
                    external: true,
                });
            }
            #[cfg(not(unix))]
            {
                return Err("scoped Session commands are unavailable on this platform".to_string());
            }
        }
        Ok(AttachTarget {
            key: requested.to_string(),
            native_name: requested.to_string(),
            tmux: self.tmux.tmux_dep(),
            external: false,
        })
    }

    /// Re-verify an external attach target after the backend exists.
    ///
    /// The backend's tmux client connects to the socket the resolver verified;
    /// a server replacement between resolution and backend creation would make
    /// that client stream the replacement while the lease still names the old
    /// opaque id. Re-resolving right after creation requires the same verified
    /// server instance, native id and derived incarnation before any subscriber
    /// or byte is bound. A changed target is refused; the backend is dropped.
    async fn verify_attach_target(&self, target: &AttachTarget) -> Result<(), String> {
        if !target.external {
            return Ok(());
        }
        #[cfg(unix)]
        {
            let Some(discovery) = self.discovery else {
                return Err(
                    "scoped Session attach is unavailable because discovery is disabled"
                        .to_string(),
                );
            };
            crate::tmux::external::resolve(discovery, self.agent_id, &target.key)
                .await
                .map(|_| ())
                .map_err(|error| format!("the external Session changed during attach: {error:#}"))
        }
        #[cfg(not(unix))]
        {
            Err("scoped Session commands are unavailable on this platform".to_string())
        }
    }

    /// The error reply, which was a closure over `id` before it was a field.
    ///
    /// A method rather than a field holding a closure: a closure field would
    /// have to be generic over its captures, and every arm calls this the
    /// same way.
    fn err(&self, code: &str, message: &str) -> String {
        serde_json::to_string(&make_error(self.id, code, message)).unwrap_or_default()
    }
}

/// Everything one peer-to-peer connection hands every frame it reads.
///
/// Owned, and shared by `Arc`: the frames themselves now outlive the reader's
/// loop iteration — a query runs on its own task, a mutation waits in a key
/// lane — so what used to be thirteen borrowed locals of the message loop is
/// ten fields plus an `Arc` clone per frame.
///
/// This is as far as `#961`'s `ConnectionContext` split goes here, and the
/// stopping point is deliberate: what a frame needs is one object, and the
/// Server's half of that same split converges across stages that are not this
/// one. The fields are the connection's *resources* — services it borrows for
/// the length of a frame — while the per-connection state that a reply depends
/// on (`sessions`, `client_id`) is still owned here, because both are this
/// connection's and nothing else's.
struct Connection {
    tmux: Arc<SessionManager>,
    service: Arc<SessionService>,
    sessions: Arc<SessionRegistry>,
    client_id: Arc<Mutex<Option<String>>>,
    peer_token: Arc<()>,
    outbound: P2pOutbound,
    default_working_dir: String,
    /// The fixed column count this Agent creates Sessions at (#2487).
    terminal_cols: u16,
    file_ops: Arc<FileOps>,
    /// Session-owned metadata, the same store every connection shares.
    session_metadata: Arc<SessionMetadataStore>,
    listen_address: String,
    agent_id: String,
    attach_mode: AttachMode,
    resize: ResizeReporter,
    addr: SocketAddr,
    /// This Agent's inbound token verifier. Endpoint-owned, shared by every
    /// connection, and never consulted before the authentication frame.
    auth: Arc<P2pAuth>,
    /// What this connection proved, set exactly once by the first successful
    /// `client.auth`. `None` is "the upgrade happened, the peer is not a peer
    /// yet" — every business frame is refused in that state.
    authority: Arc<StdMutex<Option<AuthContext>>>,
    /// The composed contribution catalog and its context (`#3778`).
    mcp_catalog: Option<Arc<nession_mcp::McpCatalog>>,
    mcp_tool_context: Option<Arc<nession_mcp::ToolContext>>,
    coding_agent: Option<Arc<crate::coding_agent::CodingAgentEndpoint>>,
    /// Capability preparation after a Session is created (`#4073`).
    session_created: Option<crate::session_created::SharedSessionCreatedHook>,
    /// The verified server registry for scoped attach (#4601).
    #[cfg(unix)]
    discovery: Option<Arc<crate::tmux::discovery::TmuxServerRegistry>>,
}

impl Connection {
    fn is_authenticated(&self) -> bool {
        self.authority
            .lock()
            .map(|authority| authority.is_some())
            .unwrap_or(false)
    }

    /// Verify `client.auth` and claim the connection's identity.
    ///
    /// Called on the reader task, so it is synchronous by construction. A
    /// repeated authentication is refused rather than allowed to mutate the
    /// identity a live connection already proved.
    fn authenticate(&self, id: &str, payload: &serde_json::Value) -> Result<AuthContext, String> {
        if self.is_authenticated() {
            return Err(serde_json::to_string(&make_error(
                id,
                "already_authenticated",
                "this connection has already authenticated; a new identity requires a new connection",
            ))
            .unwrap_or_default());
        }
        let payload: nession_protocol::contracts::client::v1::ClientAuthPayload =
            serde_json::from_value(payload.clone()).map_err(|error| {
                serde_json::to_string(&make_error(
                    id,
                    "invalid_payload",
                    &format!("invalid client.auth payload: {error}"),
                ))
                .unwrap_or_default()
            })?;
        if !self.auth.verify(payload.auth_token.as_str()) {
            warn!(addr = %self.addr, "refusing a peer-to-peer connection: invalid Agent token");
            // A refusal is still an answer to the handshake. It carries the
            // shared `AuthResponsePayload` (as `server.auth` does) rather than
            // an `error` frame: the Browser's P2P handshake classifies a
            // non-success status as a token rejection, clears the cached value
            // and refetches through the authenticated attach (#3440). A
            // generic error frame would instead read as a transport failure.
            return Err(serde_json::to_string(&make_response(
                id,
                msg_types::OK,
                nession_protocol::contracts::client::v1::AuthResponsePayload {
                    status: "failed".to_string(),
                    message: "authentication failed".to_string(),
                    client_id: None,
                    capabilities: Vec::new(),
                },
            ))
            .unwrap_or_default());
        }
        let client_id = payload
            .client_id
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let capabilities = nession_protocol::contracts::session::v1::negotiated_client_capabilities(
            &payload.capabilities,
        );
        let scoped_session_id_capable =
            nession_protocol::contracts::session::v1::supports_scoped_session_id(&capabilities);
        info!(addr = %self.addr, client = %client_id, "peer-to-peer connection authenticated");
        Ok(AuthContext {
            client_id,
            capabilities,
            scoped_session_id_capable,
        })
    }
}

/// One text frame, parsed as far as routing needs, and the connection it came
/// in on.
struct Frame {
    id: String,
    msg_type: String,
    payload: serde_json::Value,
    connection: Arc<Connection>,
}

/// What a frame is, before any lane sees it.
enum Routed {
    /// Not a control wire: an operation, and it goes to a lane.
    Operation,
    /// A notification with no lane and no reply: handled on the reader task,
    /// beside the route table rather than as an arm of it.
    Notification,
    /// A control wire with nothing to answer.
    Silent,
    /// A control wire with an answer to write.
    Answer(String),
    /// A successful authentication: the reply to write, and the identity the
    /// reader claims before it reads the next frame.
    Authenticated { reply: String, context: AuthContext },
    /// Answer a refused frame and leave the connection unauthenticated (or, for
    /// a repeated authentication, keep the identity it already proved). The
    /// reply is delivered before anything else happens to the socket; a peer
    /// that never authenticates is closed by the authentication deadline.
    Reject(String),
}

impl Frame {
    /// The envelope, or the reply to write for a frame that is not one.
    ///
    /// `msg_type` and `id` are extracted without fully deserialising the
    /// payload, because both are needed even when the payload turns out to be a
    /// type nobody here knows.
    fn parse(text: &str, connection: Arc<Connection>) -> Result<Self, String> {
        let raw: serde_json::Value = match serde_json::from_str(text) {
            Ok(v) => v,
            Err(e) => {
                return Err(serde_json::to_string(&make_error(
                    "unknown",
                    "parse_error",
                    &format!("invalid JSON: {e}"),
                ))
                .unwrap_or_default());
            }
        };

        Ok(Self {
            id: raw
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown")
                .to_string(),
            msg_type: raw
                .get("msg_type")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown")
                .to_string(),
            // The payload field, for deserialisation. Requests that don't need
            // a payload (e.g. session.list) can ignore this.
            payload: raw
                .get("payload")
                .cloned()
                .unwrap_or(serde_json::Value::Null),
            connection,
        })
    }

    /// Control wires are handled ahead of the route table, and that is a
    /// consequence of the category rather than a preference. `p2p_routes!`
    /// emits a *descriptor* per arm and a control wire is not a unit —
    /// nothing advertises it, because it is not an offer this peer makes to
    /// a caller, it is something every peer must handle. Handling them here
    /// is also what keeps `control.ping` out of `dispatch_p2p`'s
    /// unknown-wire error, which is the only answer that table has for a
    /// name it does not carry — and what keeps a ping from queueing behind a
    /// file read (`#961-D`): the reader answers this one itself.
    ///
    /// One arm per wire rather than a `starts_with("control.")` test:
    /// `scripts/protocol-gate.mjs` checks that every runtime has a branch
    /// for every control wire, and a prefix test is not a branch it can
    /// read. `control.pong` is not this socket's reply to `control.ping` —
    /// the two are independent one-way messages and nothing pairs them —
    /// but the id of the ping is carried on the pong, because the envelope
    /// belongs to the sender and no router derives a pairing from it.
    fn route(&self) -> Routed {
        // Authentication is the first question, asked before any lane handoff
        // and before control wires: an unauthenticated socket has no business
        // with this Agent's operations or its liveness protocol. `client.auth`
        // is the one frame allowed in that state, and a second one is refused
        // rather than allowed to rewrite the connection's identity.
        if !self.connection.is_authenticated() {
            if self.msg_type != msg_types::CLIENT_AUTH {
                warn!(
                    addr = %self.connection.addr,
                    wire = %self.msg_type,
                    "closing a peer-to-peer connection used before authentication"
                );
                return Routed::Reject(
                    serde_json::to_string(&make_error(
                        &self.id,
                        "unauthorized",
                        "authenticate with client.auth before any other frame",
                    ))
                    .unwrap_or_default(),
                );
            }
            return match self.connection.authenticate(&self.id, &self.payload) {
                Ok(context) => Routed::Authenticated {
                    reply: serde_json::to_string(&make_response(
                        &self.id,
                        msg_types::OK,
                        nession_protocol::contracts::client::v1::AuthResponsePayload {
                            status: "success".to_string(),
                            message: "ok".to_string(),
                            client_id: Some(context.client_id.clone()),
                            capabilities: context.capabilities.clone(),
                        },
                    ))
                    .unwrap_or_default(),
                    context,
                },
                Err(reply) => Routed::Reject(reply),
            };
        }

        match self.msg_type.as_str() {
            msg_types::CLIENT_AUTH => Routed::Reject(
                serde_json::to_string(&make_error(
                    &self.id,
                    "already_authenticated",
                    "this connection has already authenticated; a new identity requires a new connection",
                ))
                .unwrap_or_default(),
            ),
            msg_types::CONTROL_PING => Routed::Answer(
                serde_json::to_string(&make_response(&self.id, msg_types::CONTROL_PONG, ()))
                    .unwrap_or_default(),
            ),
            msg_types::CONTROL_PONG => {
                debug!("control.pong received");
                Routed::Silent
            }
            // The arm is here because control is symmetric — every runtime
            // handles every control wire, whether or not today's senders reach
            // this one. The agent sends its heartbeat on the *other* socket.
            msg_types::CONTROL_HEARTBEAT => {
                debug!("control.heartbeat received");
                Routed::Silent
            }
            // A one-way progress report (#2877). A refused notification is
            // dropped, never answered; after authentication the Agent's static
            // token carries the whole trusted surface, so the only refusal left
            // is the pre-authentication gate above.
            msg_types::TERMINAL_OUTPUT_PROGRESS => Routed::Notification,
            _ => match p2p_scope(&self.msg_type, &self.payload) {
                Some(P2pAccess::PreAuth) => Routed::Reject(
                    serde_json::to_string(&make_error(
                        &self.id,
                        "forbidden",
                        &format!("not permitted after authentication: {}", self.msg_type),
                    ))
                    .unwrap_or_default(),
                ),
                _ => Routed::Operation,
            },
        }
    }

    /// Answer this frame and write the reply to the connection's sink.
    ///
    /// Returns whether the connection is still usable — `false` is a failed
    /// write, which is the reader's cue to end it. A lane task has no reader to
    /// tell, so it drops the answer; see [`lane_work`].
    async fn serve(self) -> bool {
        let Self {
            id,
            msg_type,
            payload,
            connection,
        } = self;

        if let Some(endpoint) = &connection.coding_agent {
            if nession_coding_agent::protocol::serves(&msg_type) {
                let reply = endpoint
                    .dispatch(&msg_type, payload)
                    .await
                    .and_then(|payload| {
                        serde_json::to_string(&make_response(&id, &msg_type, payload)).ok()
                    });
                return write_frame(&connection, reply).await;
            }
        }

        // Everything an arm needs to read, borrowed once. Before this the arms
        // named the locals directly, which is how the handler grew a closure
        // per arm to reach `id`; the struct is the same borrows with names.
        let scoped_session_id_capable = connection
            .authority
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().map(|auth| auth.scoped_session_id_capable))
            .unwrap_or(false);
        let ctx = P2pRequest {
            id: &id,
            tmux: &connection.tmux,
            service: &connection.service,
            sessions: &connection.sessions,
            client_id: &connection.client_id,
            peer_token: &connection.peer_token,
            outbound: &connection.outbound,
            default_working_dir: &connection.default_working_dir,
            terminal_cols: connection.terminal_cols,
            file_ops: &connection.file_ops,
            session_metadata: &connection.session_metadata,
            listen_address: &connection.listen_address,
            agent_id: &connection.agent_id,
            attach_mode: &connection.attach_mode,
            resize: &connection.resize,
            mcp_catalog: connection.mcp_catalog.as_ref(),
            mcp_tool_context: connection.mcp_tool_context.as_ref(),
            session_created: connection.session_created.as_ref(),
            #[cfg(unix)]
            discovery: connection.discovery.as_ref(),
            scoped_session_id_capable,
        };

        let reply = dispatch_p2p(ctx, &msg_type, payload).await;
        write_frame(&connection, Some(reply)).await
    }

    /// Handle one notification on the reader task.
    ///
    /// A notification has no reply and no lane: an accepted, duplicate, stale
    /// or malformed progress report is bookkeeping and silence. The only
    /// outbound frame this path can produce is an exception-only
    /// `agent.terminal.reconcile-required` addressed to the exact subscriber
    /// that proved the inconsistency (#2877).
    ///
    /// Returns whether the connection is still usable. A notice that cannot
    /// reach a stalled/closed subscriber is a dead binding, which is the same
    /// verdict a terminal fan-out reaches.
    async fn handle_notification(self) -> bool {
        let Self {
            msg_type,
            payload,
            connection,
            ..
        } = self;
        match msg_type.as_str() {
            msg_types::TERMINAL_OUTPUT_PROGRESS => {
                let payload: TerminalOutputProgressPayload = match serde_json::from_value(payload) {
                    Ok(payload) => payload,
                    Err(error) => {
                        // Malformed: fail closed, never grant credit, never
                        // answer. The sender's next report restates the fact.
                        debug!("dropping a malformed terminal progress notification: {error}");
                        return true;
                    }
                };
                let client_id = connection_client_id(&connection.client_id).await;
                match connection.sessions.record_output_progress(
                    &payload.session_name,
                    &client_id,
                    &connection.peer_token,
                    &payload,
                ) {
                    Ok(outcome) => {
                        debug!(
                            session = %payload.session_name,
                            verdict = ?outcome.verdict,
                            "terminal progress recorded without a reply"
                        );
                        // Stream observation hook (#4435): a reconcile event
                        // names its reason and required frontier. It is not a
                        // wire frame; the exception-only notice below is.
                        if let Some(event) = outcome.event {
                            debug!(
                                session = %payload.session_name,
                                event = ?event,
                                "terminal stream event"
                            );
                        }
                        let Some(notice) = outcome.notice else {
                            return true;
                        };
                        // One line per episode, bounded by the episode itself.
                        warn!(
                            session = %notice.payload.session_name,
                            subscriber = notice.payload.subscriber_generation,
                            reason = ?notice.payload.reason,
                            head = notice.payload.head_seq,
                            "terminal progress inconsistency; asking the exact subscriber to reconcile"
                        );
                        let Ok(json) = serde_json::to_string(&new_message(
                            msg_types::TERMINAL_RECONCILE_REQUIRED,
                            notice.payload,
                        )) else {
                            return true;
                        };
                        match tokio::time::timeout(
                            RECONCILE_NOTICE_TIMEOUT,
                            notice.outbound.send_for_class(
                                OutboundStreamClass::FlowControl,
                                WsFrame::Text(json),
                            ),
                        )
                        .await
                        {
                            Ok(Ok(())) => true,
                            // A notice that cannot be delivered inside the
                            // bound is dropped: the next progress report is
                            // the recovery surface, and the reader must keep
                            // dispatching (#4435).
                            _ => false,
                        }
                    }
                    // A frame from a peer this Session does not know, or an
                    // unusable identity, is dropped without a reply.
                    Err(reason) => {
                        debug!(
                            session = %payload.session_name,
                            reason,
                            "dropped a terminal progress notification"
                        );
                        true
                    }
                }
            }
            _ => true,
        }
    }
}

/// The lane's view of a frame: serve it, and drop the answer.
///
/// That answer is "is this connection still usable", and only the reader can
/// act on it — a lane task has no loop to break out of. A failed write is
/// logged where it happens, and the reader finds out on its next read, which is
/// the frame that will not arrive.
fn lane_work(frame: Frame) -> Work {
    Box::pin(async move {
        frame.serve().await;
    })
}

/// Write one frame, and say whether the connection is still usable.
///
/// `None` is a control wire that needs no frame written back; everything else
/// answers, errors included.
///
/// The frame goes on the reply lane, which waits for room and never drops. The
/// only failure it can report is the connection being over — the one failure a
/// caller can act on, and the one that used to be spelled "the socket write
/// returned an error".
async fn write_frame(connection: &Connection, frame: Option<String>) -> bool {
    let Some(text) = frame else { return true };
    match connection.outbound.send_reply(WsFrame::Text(text)).await {
        Ok(()) => true,
        Err(e) => {
            warn!("WebSocket write to {} did not go out: {e}", connection.addr);
            false
        }
    }
}

// ---------------------------------------------------------------------------
// Resource keys (`#961-D`)
// ---------------------------------------------------------------------------
//
// Which resource a mutation is ordered against, read from the request's own
// payload. One function per *field*, not one per wire, because the field is the
// part that varies: four different session wires name their session
// `session_name`, two name it `name`, two carry it inside a `session_id`, and
// the file wires name a path. A single "guess the session out of this JSON"
// helper would have to try all three spellings and be wrong for whichever wire
// used the fourth.
//
// They are read from the payload *before* it is consumed, so each takes it by
// reference — see `p2p_routes!` for why the policy half sees a reference where
// the body sees the value.

/// The session a frame names as `session_name`.
///
/// Missing or not a string is the empty key: a malformed payload has no
/// resource to order against, and one shared key is the honest answer — those
/// frames are about to be answered `parse_error`, and serialising them against
/// each other costs nothing.
fn session_named(payload_value: &serde_json::Value) -> ResourceKey {
    ResourceKey::Session(
        payload_value
            .get("session_name")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
    )
}

/// The terminal scope a frame needs: the session it names as `session_name`.
///
/// The scope column's counterpart to [`session_named`], and deliberately not
/// One successful metadata answer, on either operation.
fn metadata_ok_reply(id: &str, instance_id: String, metadata: SessionMetadata) -> String {
    serde_json::to_string(&make_response(
        id,
        msg_types::OK,
        SessionMetadataResponse::success_for(instance_id, metadata),
    ))
    .unwrap_or_default()
}

/// One failed metadata answer. The store's stable prefixes become the
/// `error_kind` the Web acts on; the prefix itself is not repeated in `error`.
fn metadata_error_reply(id: &str, error: &anyhow::Error) -> String {
    let (kind, detail) = crate::session::metadata::error_kind_and_detail(error);
    serde_json::to_string(&make_response(
        id,
        msg_types::OK,
        SessionMetadataResponse {
            success: false,
            error: Some(detail),
            error_kind: Some(kind.to_string()),
            metadata: None,
            instance_id: None,
        },
    ))
    .unwrap_or_default()
}

/// The session a frame names as `name` — `session.create` and `session.kill`,
/// whose payloads were written around the session rather than around a client.
fn session_by(payload_value: &serde_json::Value) -> ResourceKey {
    ResourceKey::Session(
        payload_value
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
    )
}

/// The session a frame names inside a `session_id`, which carries the
/// `<agent_id>:<name>` form the Web UI speaks.
fn session_by_id(payload_value: &serde_json::Value) -> ResourceKey {
    ResourceKey::Session(
        payload_value
            .get("session_id")
            .and_then(|v| v.as_str())
            .map(extract_session_name)
            .unwrap_or_default(),
    )
}

// The file wires have no key helper, and that is the statement rather than an
// omission: every one of them carries [`ResourceKey::Filesystem`], the sandbox
// as one resource, so there is no field to read. See that variant for why the
// key space is that coarse — a rename touches two paths, a recursive delete
// touches every path under one, and a path is therefore not the whole of what a
// file mutation touches.

// The peer-to-peer surface, declared once (`#678`). Invoked at module scope
// rather than inside `handle_request` so the context type above and the units
// below read together: this is what an agent answers on its own socket, and
// `handle_request` is only the envelope parsing in front of it.
//
// The third `=>` of each arm is the **execution policy** (`#961-D`): how the
// connection's reader hands this unit to a lane. The key helpers above are what
// the `Key` policies are written in terms of.
p2p_routes! { ctx, msg_type, payload_value;
            "agent.session.list" => "agent.session.list" => 1 => P2pAccess::Authenticated => Query => { match ctx.tmux.list_sessions().await {
                Ok(mut sessions_list) => {
                    attach_session_summaries(ctx.session_metadata, &mut sessions_list).await;
                    #[cfg(unix)]
                    if ctx.scoped_session_id_capable {
                        if let Some(discovery) = ctx.discovery {
                            let mut cursor = 0usize;
                            let pass = crate::tmux::external::list_all_bounded(
                                discovery,
                                ctx.agent_id,
                                &mut cursor,
                            )
                            .await;
                            for (_, listed) in pass.results {
                                if let Ok(rows) = listed {
                                    for ext in rows {
                                        sessions_list.push(crate::tmux::manager::SessionInfo {
                                            name: ext.name,
                                            created_at: ext.created_at,
                                            window_count: ext.window_count,
                                            attached_clients: ext.attached_clients,
                                            width: ext.width,
                                            height: ext.height,
                                            foreground_command: ext.foreground_command,
                                            working_dir: ext.working_dir,
                                            instance_id: Some(ext.session_instance_id),
                                            server_instance_id: Some(ext.server_instance_id),
                                            native_session_id: Some(ext.native_session_id),
                                            metadata: None,
                                            parent: None,
                                        });
                                    }
                                }
                            }
                        }
                    }
                    let payload = SessionListResponse {
                        sessions: sessions_list,
                        // The agent answers from its own tmux, so nothing is
                        // stale — this field exists for the Server's fan-out.
                        stale_agents: Vec::new(),
                    };
                    serde_json::to_string(&make_response(ctx.id, msg_types::OK, payload))
                        .unwrap_or_default()
                }
                Err(e) => ctx.err("list_failed", &e.to_string()),
            } }
            "agent.session.create" => "agent.session.create" => 1 => P2pAccess::Authenticated => Key(session_by(payload_value)) => {
                let payload: SessionCreatePayload = match serde_json::from_value(payload_value) {
                    Ok(p) => p,
                    Err(e) => return ctx.err("parse_error", &e.to_string()),
                };
                // Initial metadata is validated before any Session side effect
                // (#4081): the same shared normalization and bounds as the
                // update surfaces, never a second validator.
                let initial_metadata = match payload.initial_metadata.as_ref() {
                    Some(metadata) => match metadata.normalized() {
                        Ok(metadata) => Some(metadata),
                        Err(error) => return ctx.err("invalid_metadata", &error.to_string()),
                    },
                    None => None,
                };
                // #4729: the declared parent is validated at this owner
                // boundary before any Session side effect. The Agent cannot
                // verify a remote parent's incarnation; it preserves the
                // opaque reference as declared and never resolves a name.
                let parent = match crate::session::parent::validate_declared_parent(
                    payload.parent.as_ref(),
                    ctx.agent_id,
                    &payload.name,
                ) {
                    Ok(parent) => parent,
                    Err(error) => return ctx.err("invalid_parent", &error),
                };
                let initial = initial_metadata.as_ref().map(|metadata| InitialSessionMetadata {
                    store: ctx.session_metadata.as_ref(),
                    metadata,
                });
                let working_dir = match payload.working_dir.as_deref() {
                    Some(wd) => match SessionManager::validate_initial_working_dir(wd) {
                        Ok(path) => path,
                        Err(e) => return ctx.err("invalid_working_dir", &e.to_string()),
                    },
                    None => ctx.default_working_dir.to_string(),
                };
                // The creation width is the release-selected column count
                // (#2487), not the caller's payload placeholder: the Server
                // states its configured value on the relayed create, and a
                // direct/standalone caller falls back to this Agent's config.
                let terminal_cols = payload.terminal_cols.unwrap_or(ctx.terminal_cols);
                // A caller that only knows resolved snapshots still gets the
                // same binding model: the refs are read from the snapshots, not
                // invented. `binding_profiles` is the canonical field.
                let profiles = if payload.binding_profiles.is_empty() {
                    profiles_from_snapshots(&payload.env_snapshots, "create")
                } else {
                    payload.binding_profiles.clone()
                };
                if profiles.len() != payload.env_snapshots.len() {
                    return ctx.err(
                        "invalid_binding",
                        "binding profiles and env snapshots must have the same length",
                    );
                }
                let revision = payload
                    .binding_revision
                    .unwrap_or(if profiles.is_empty() { 0 } else { 1 });
                // Managed EROFS creation (#3062): the Server pinned and
                // authorized every image; the Agent prepares its durable cache
                // and the composition before any tmux resource exists. A
                // missing cache/runtime refuses the create with no Native
                // fallback.
                let managed = match payload.managed.as_ref() {
                    Some(images) => {
                        if payload.sandbox.is_some() {
                            return ctx.err(
                                "invalid_managed",
                                "a Managed create carries its own sandbox composition",
                            );
                        }
                        let Some(runtime) = ctx.tmux.sandbox_runtime().cloned() else {
                            return ctx.err(
                                "managed_unavailable",
                                "this Agent has no Sandbox runtime configured; refusing Managed creation",
                            );
                        };
                        let Some(cache) = runtime.erofs_cache() else {
                            return ctx.err(
                                "managed_unavailable",
                                "this Agent has no EROFS cache configured; refusing Managed creation",
                            );
                        };
                        match crate::managed_session::prepare(
                            &cache,
                            &images.images,
                            ctx.tmux.server_url(),
                            ctx.tmux.server_auth_token(),
                            runtime.settings().state_dir.as_path(),
                        )
                        .await
                        {
                            Ok(prepared) => Some(prepared),
                            Err(error) => {
                                return ctx.err("managed_prepare_failed", &error.to_string());
                            }
                        }
                    }
                    None => None,
                };
                let binding = Some(SessionBindingInput {
                    revision,
                    profiles: &profiles,
                    snapshots: &payload.env_snapshots,
                });
                let outcome = if let Some(prepared) = managed.as_ref() {
                    ctx.tmux
                        .create_session_managed(
                            &payload.name,
                            terminal_cols,
                            payload.height,
                            prepared.workspace.to_string_lossy().as_ref(),
                            crate::managed_session::MANAGED_WORKING_DIR,
                            binding,
                            &prepared.policy,
                            initial.as_ref(),
                            parent.as_ref(),
                        )
                        .await
                } else {
                    ctx.tmux
                        .create_session_with_options(
                            &payload.name,
                            terminal_cols,
                            payload.height,
                            &working_dir,
                            binding,
                            payload.sandbox.as_ref(),
                            initial.as_ref(),
                            parent.as_ref(),
                        )
                        .await
                };
                match outcome {
                    Ok(outcome) => {
                        // #4073: the Session and its environment binding now
                        // exist. The capability prepares its own state here and
                        // contributes only a warning on failure; the Session
                        // stays created for every consumer.
                        let mut warnings = outcome.warnings;
                        if let Some(hook) = ctx.session_created {
                            if let Some(warning) =
                                hook.session_created(ctx.agent_id, &payload.name).await
                            {
                                warnings.push(warning);
                            }
                        }
                        let resp = SessionCreateResponse {
                            name: payload.name,
                            warnings,
                            sandbox: outcome.sandbox,
                            workspace: managed
                                .as_ref()
                                .map(|prepared| prepared.workspace.display().to_string()),
                            instance_id: outcome.instance_id,
                            metadata: outcome.metadata,
                            parent: outcome.parent,
                        };
                        serde_json::to_string(&make_response(ctx.id, msg_types::OK, resp))
                            .unwrap_or_default()
                    }
                    Err(e) => {
                        // A failed managed create leaves no Session; the
                        // prepared workspace is this attempt's and is removed.
                        if let Some(prepared) = managed {
                            let _ = std::fs::remove_dir_all(&prepared.workspace);
                        }
                        ctx.err("create_failed", &e.to_string())
                    }
                }
            }
            "agent.session.kill" => "agent.session.kill" => 1 => P2pAccess::Authenticated => Key(session_by(payload_value)) => {
                let payload: SessionKillPayload = match serde_json::from_value(payload_value) {
                    Ok(p) => p,
                    Err(e) => return ctx.err("parse_error", &e.to_string()),
                };
                // A scoped id names an admitted external server/incarnation
                // (#4601/#4832): undeclared consumers receive a typed refusal,
                // and declared consumers must supply the matching incarnation.
                if let Ok(nession_protocol::contracts::session::v1::DecodedSessionId::Scoped(
                    identity,
                )) = nession_protocol::contracts::session::v1::decode_session_id(&payload.name)
                {
                    if !ctx.scoped_session_id_capable {
                        return ctx.err(
                            nession_protocol::contracts::session::v1::SCOPED_SESSION_CAPABILITY_REQUIRED_CODE,
                            &nession_protocol::contracts::session::v1::scoped_session_capability_refusal_message(&payload.name),
                        );
                    }
                    if payload.expected_instance_id.as_deref()
                        != Some(identity.session_instance_id.as_str())
                    {
                        return ctx.err(
                            "conflict",
                            "scoped Session kill requires matching expected_instance_id",
                        );
                    }
                    #[cfg(unix)]
                    let result = match ctx.discovery {
                        None => Err(anyhow::anyhow!(
                            "scoped Session commands are unavailable because discovery is disabled"
                        )),
                        Some(discovery) => {
                            crate::tmux::external::kill(discovery, ctx.agent_id, &payload.name)
                                .await
                                .map(|_| ())
                        }
                    };
                    #[cfg(not(unix))]
                    let result: anyhow::Result<()> = Err(anyhow::anyhow!(
                        "scoped Session commands are unavailable on this platform"
                    ));
                    return match result {
                        Ok(()) => {
                            ctx.sessions
                                .retire_session(
                                    &payload.name,
                                    "the session was killed; create or attach a new one",
                                )
                                .await;
                            let resp = SessionKillResponse { name: payload.name };
                            serde_json::to_string(&make_response(ctx.id, msg_types::OK, resp))
                                .unwrap_or_default()
                        }
                        Err(e) => ctx.err("kill_failed", &format!("{e:#}")),
                    };
                }
                // #4302: the guarded check and the kill run in this one keyed
                // lane work item, serialized against a same-name create, so a
                // stale caller cannot terminate a replacement incarnation.
                match ctx
                    .tmux
                    .kill_session_guarded(&payload.name, payload.expected_instance_id.as_deref())
                    .await
                {
                    Ok(()) => {
                        // The tmux Session is gone; an attachment left behind
                        // would answer the next attach with a dead backend.
                        ctx.sessions
                            .retire_session(
                                &payload.name,
                                "the session was killed; create or attach a new one",
                            )
                            .await;
                        let resp = SessionKillResponse { name: payload.name };
                        serde_json::to_string(&make_response(ctx.id, msg_types::OK, resp))
                            .unwrap_or_default()
                    }
                    Err(e) => {
                        // A guarded refusal carries the Session domain's stable
                        // classification; the legacy name-only kill keeps its
                        // historical error code and sentence.
                        if payload.expected_instance_id.is_some() {
                            let (kind, detail) =
                                crate::session::metadata::error_kind_and_detail(&e);
                            ctx.err(kind, &detail)
                        } else {
                            ctx.err("kill_failed", &e.to_string())
                        }
                    }
                }
            }
            "agent.session.capture" => "agent.session.capture" => 1 => P2pAccess::Authenticated => Query => {
                let payload: SessionCapturePayload =
                    match serde_json::from_value(payload_value) {
                        Ok(p) => p,
                        Err(e) => return ctx.err("parse_error", &e.to_string()),
                    };
                match crate::session::capture::capture(ctx.tmux, &payload).await {
                    Ok(response) => serde_json::to_string(&make_response(
                        ctx.id,
                        msg_types::OK,
                        response,
                    ))
                    .unwrap_or_default(),
                    Err(error) => {
                        let (kind, detail) =
                            crate::session::metadata::error_kind_and_detail(&error);
                        ctx.err(kind, &detail)
                    }
                }
            }
            "agent.session.input" => "agent.session.input" => 1 => P2pAccess::Authenticated => Key(session_by(payload_value)) => {
                let payload: SessionInputPayload =
                    match serde_json::from_value(payload_value) {
                        Ok(p) => p,
                        Err(e) => return ctx.err("parse_error", &e.to_string()),
                    };
                match crate::session::scoped_input::send_input(
                    ctx.tmux,
                    ctx.service,
                    ctx.sessions,
                    &payload,
                )
                .await
                {
                    Ok(receipt) => serde_json::to_string(&make_response(
                        ctx.id,
                        msg_types::OK,
                        receipt,
                    ))
                    .unwrap_or_default(),
                    Err(error) => {
                        let (kind, detail) =
                            crate::session::metadata::error_kind_and_detail(&error);
                        ctx.err(kind, &detail)
                    }
                }
            }
            "agent.session.metadata.get" => "agent.session.metadata.get" => 1 => P2pAccess::Authenticated => Key(session_by(payload_value)) => {
                let payload: SessionMetadataGetPayload =
                    match serde_json::from_value(payload_value) {
                        Ok(p) => p,
                        Err(e) => return ctx.err("parse_error", &e.to_string()),
                    };
                match ctx.session_metadata.read_current(&payload.name).await {
                    Ok(snapshot) => metadata_ok_reply(ctx.id, snapshot.instance_id, snapshot.metadata),
                    Err(error) => metadata_error_reply(ctx.id, &error),
                }
            }
            "agent.session.metadata.update" => "agent.session.metadata.update" => 1 => P2pAccess::Authenticated => Key(session_by(payload_value)) => {
                let payload: SessionMetadataUpdatePayload =
                    match serde_json::from_value(payload_value) {
                        Ok(p) => p,
                        Err(e) => return ctx.err("parse_error", &e.to_string()),
                    };
                match ctx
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
                    Ok(snapshot) => metadata_ok_reply(ctx.id, snapshot.instance_id, snapshot.metadata),
                    Err(error) => metadata_error_reply(ctx.id, &error),
                }
            }
            "agent.session.metadata.patch" => "agent.session.metadata.patch" => 1 => P2pAccess::Authenticated => Key(session_by(payload_value)) => {
                let payload: SessionMetadataPatchPayload =
                    match serde_json::from_value(payload_value) {
                        Ok(p) => p,
                        Err(e) => return ctx.err("parse_error", &e.to_string()),
                    };
                match ctx
                    .session_metadata
                    .patch(
                        &payload.name,
                        &payload.expected_instance_id,
                        payload.expected_revision,
                        &payload.patch,
                    )
                    .await
                {
                    Ok(snapshot) => metadata_ok_reply(ctx.id, snapshot.instance_id, snapshot.metadata),
                    Err(error) => metadata_error_reply(ctx.id, &error),
                }
            }
            "agent.session.capture-preview" => "agent.session.capture-preview" => 1 => P2pAccess::Authenticated => Query => {
                info!(
                    "agent: received session.capture_preview request id={}",
                    ctx.id
                );
                let payload: SessionCapturePreviewPayload =
                    match serde_json::from_value(payload_value) {
                        Ok(p) => p,
                        Err(e) => {
                            warn!("agent: failed to parse SessionCapturePreviewPayload: {}", e);
                            return ctx.err("parse_error", &e.to_string());
                        }
                    };
                info!(
                    "agent: capture_preview session_name={} lines={}",
                    payload.session_name, payload.lines
                );
                if payload.lines == 0 {
                    warn!("agent: capture_preview invalid lines=0");
                    return ctx.err("invalid_lines", "lines must be > 0");
                }
                if payload.lines > 100_000 {
                    warn!("agent: capture_preview lines too large: {}", payload.lines);
                    return ctx.err("lines_too_large", "lines exceeds 100000 ceiling");
                }
                let capture_tmux = ctx.tmux.tmux_dep();
                match crate::tmux::util::capture_scrollback(
                    &capture_tmux,
                    &payload.session_name,
                    payload.lines,
                )
                .await
                {
                    Ok(Some((bytes, cols, rows))) => {
                        use base64::Engine;
                        let ansi_b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
                        info!(
                            "agent: capture_preview success, ansi_b64 length={}, cols={}, rows={}",
                            ansi_b64.len(),
                            cols,
                            rows
                        );
                        let resp = SessionCapturePreviewResponse {
                            ansi_b64,
                            cols: Some(cols),
                            rows: Some(rows),
                        };
                        serde_json::to_string(&make_response(ctx.id, msg_types::OK, resp))
                            .unwrap_or_default()
                    }
                    Ok(None) => {
                        info!("agent: capture_preview success but empty (no scrollback)");
                        let resp = SessionCapturePreviewResponse {
                            ansi_b64: String::new(),
                            cols: Some(80),
                            rows: Some(24),
                        };
                        serde_json::to_string(&make_response(ctx.id, msg_types::OK, resp))
                            .unwrap_or_default()
                    }
                    Err(e) => {
                        warn!("agent: capture_preview failed: {}", e);
                        ctx.err("capture_failed", &e.to_string())
                    }
                }
            }
            "agent.attach" => "agent.attach" => 1 => P2pAccess::Authenticated => Stream(session_named(payload_value)) => {
                let payload: ClientAttachPayload = match serde_json::from_value(payload_value) {
                    Ok(p) => p,
                    Err(e) => return ctx.err("parse_error", &e.to_string()),
                };

                // All P2P sockets of this Agent share a Session-scoped lease,
                // event ring and bounded output fan-out (both tmux backends).
                // A scoped id resolves to a verified external endpoint before
                // any state is touched; a legacy name keeps the primary.
                let target = match ctx.resolve_attach_target(&payload.session_name).await {
                    Ok(target) => target,
                    Err(error) => {
                        let code = if !ctx.scoped_session_id_capable
                            && matches!(
                                nession_protocol::contracts::session::v1::decode_session_id(
                                    &payload.session_name
                                ),
                                Ok(nession_protocol::contracts::session::v1::DecodedSessionId::Scoped(_))
                            )
                        {
                            nession_protocol::contracts::session::v1::SCOPED_SESSION_CAPABILITY_REQUIRED_CODE
                        } else {
                            "attach_refused"
                        };
                        return ctx.err(code, &error);
                    }
                };
                let session_name = target.key.clone();
                let native_name = target.native_name.clone();
                let already_attached = ctx.sessions.is_attached(&session_name);

                if already_attached {
                    // Canonical attaches carry no environment. A pre-#170
                    // client's snapshots are translated into an explicit
                    // binding replacement; they are not an attach-owned layer.
                    if let Err(e) =
                        apply_attach_env(ctx.tmux, &target, &payload.env_snapshots).await
                    {
                        return ctx.err("env_apply_failed", &format!("{e:#}"));
                    }
                    // Session already exists: add a new subscriber. The
                    // subscription and its stream cut are installed atomically
                    // with producer record/fan-out, including the unverified
                    // tmux fallback (#2024).
                    let client_id = connection_client_id(ctx.client_id).await;
                    let wants_bootstrap = payload.needs_bootstrap.unwrap_or(false);
                    let mut subscribed = match ctx.sessions.subscribe(
                        &session_name,
                        &client_id,
                        payload.subscription_id.as_deref(),
                        ctx.peer_token,
                        ctx.outbound.clone(),
                        wants_bootstrap,
                    ) {
                        Ok(subscribed) => subscribed,
                        Err(SubscribeRejected::NotAttached) => {
                            return ctx.err("not_attached", "session ended during attach");
                        }
                        Err(SubscribeRejected::InvalidStreamIdentity) => {
                            return ctx.err(
                                "invalid_stream_identity",
                                "output ACK identity unavailable",
                            );
                        }
                    };
                    let atomic_prefix = subscribed.prefix.take();

                    // Install the subscriber at the cut before capture so live
                    // events can collect without racing onto the socket.
                    let bootstrap = if !wants_bootstrap {
                        Ok(None)
                    } else if let Some(ref prefix) = atomic_prefix {
                        send_atomic_output_prefix(ctx.outbound, &session_name, prefix)
                            .await
                            .map(Some)
                    } else {
                        // External capture is unverified and may overlap the
                        // post-registration queue. Only a ring prefix proves
                        // exact contents at the cut.
                        let capture = capture_for_bootstrap(
                            &target.tmux,
                            &native_name,
                            crate::tmux::HISTORY_LIMIT_LINES,
                            target.external,
                        ).await;
                        send_bootstrap(
                            ctx.outbound, &target.tmux, &native_name, &session_name,
                            capture, BootstrapCut::Unverified, target.external,
                        ).await
                    };
                    let Ok(bootstrap_written) = bootstrap else {
                        return ctx.err(
                            "bootstrap_stalled",
                            "the client stalled while its history was being sent",
                        );
                    };
                    tokio::spawn(forward_output(
                        subscribed.events,
                        ctx.outbound.clone(),
                        session_name.clone(),
                        subscribed.detached_for_not_draining,
                        subscribed.queued_bytes,
                        subscribed.issued_flow,
                        bootstrap_written,
                    ));

                    return serde_json::to_string(&make_response(
                        ctx.id,
                        msg_types::OK,
                        subscribed.response,
                    ))
                    .unwrap_or_default();
                }

                if matches!(ctx.attach_mode, AttachMode::Plain) {
                    // ---- Plain PTY path (session-shared) ----
                    // Canonical attaches carry no environment. A pre-#170
                    // client's snapshots are translated into an explicit
                    // binding replacement before the backend is created.
                    if let Err(e) =
                        apply_attach_env(ctx.tmux, &target, &payload.env_snapshots).await
                    {
                        warn!("legacy attach env could not be materialized for session {session_name}: {e:#}");
                        return ctx.err("env_apply_failed", &format!("{e:#}"));
                    }

                    // Whether this connection is the session's first subscriber
                    // is asked and answered under one lock; the PTY itself is
                    // attached with none held. The gap between the two is not a
                    // race this arm has to close, and that is a property of the
                    // lane rather than of this code: `agent.attach`,
                    // `agent.detach`, `agent.terminal.input` and
                    // `agent.terminal.resize` all carry the session's own
                    // resource key, so no two of them run at once for one
                    // session name.
                    // Session doesn't exist yet: create PtySession + first subscriber.
                    // The backend is handed this manager's tmux addressing rather
                    // than resolving the process-wide one, so a substituted
                    // binary reaches the attach too (#991 step 6).
                    let (width, height) =
                        resolve_attach_size(
                            &target.tmux,
                            &native_name,
                            &payload,
                            ctx.terminal_cols,
                            target.external,
                        )
                        .await;
                    let backend = ctx
                        .service
                        .attach_on(
                            &target.tmux,
                            &native_name,
                            width,
                            height,
                            None,
                            target.external,
                        )
                        .await;
                    if backend.is_ok() {
                        if let Err(error) = ctx.verify_attach_target(&target).await {
                            return ctx.err("attach_refused", &error);
                        }
                    }
                    match backend {
                        Ok(AttachedBackend::Plain {
                            session: pty_session,
                            output: mut output_rx,
                        }) => {
                            let backend: Box<dyn TmuxSession> = pty_session;
                            let client_id = connection_client_id(ctx.client_id).await;
                            let inserted = match ctx.sessions.insert_new(
                                &session_name,
                                backend,
                                width,
                                crate::session::registry::FirstSubscriber {
                                    client_id: &client_id,
                                    subscription_id: payload.subscription_id.as_deref(),
                                    peer_token: ctx.peer_token,
                                    outbound: ctx.outbound.clone(),
                                },
                            ) {
                                Ok(inserted) => inserted,
                                Err(InvalidStreamIdentity) => {
                                    return ctx.err(
                                        "invalid_stream_identity",
                                        "output ACK identity unavailable",
                                    );
                                }
                            };

                            // The session's history, before the live forwarder
                            // exists — the same barrier the Control arm below
                            // uses and `send_bootstrap` documents.
                            //
                            // It matters more here than there. A tmux *client*
                            // paints its own screen and never replays the pane's
                            // scrollback into xterm's, and it enters the
                            // alternate screen on the way in — so under Plain
                            // this snapshot is the only history the browser's
                            // scrollback will ever hold. The client's redraw
                            // comes after it and covers the viewport; what the
                            // snapshot bought is everything above it.
                            //
                            // This is the session's **first** attach, so the
                            // backend was not attached before it and the history
                            // belongs to a client that has none: absent means
                            // yes, the same default the Control arm takes. An
                            // explicit `false` is honoured — a client that says
                            // it already has this does.
                            let bootstrap_tmux = target.tmux.clone();
                            let capture = if payload.needs_bootstrap.unwrap_or(true) {
                                capture_for_bootstrap(
                                    &bootstrap_tmux,
                                    &native_name,
                                    crate::tmux::HISTORY_LIMIT_LINES,
                                    target.external,
                                )
                                .await
                            } else {
                                None
                            };
                            // A separate-process capture proves no stream cut.
                            let Ok(bootstrap_written) = send_bootstrap(
                                ctx.outbound, &bootstrap_tmux, &native_name, &session_name,
                                capture, BootstrapCut::Unverified, target.external,
                            )
                                .await
                            else {
                                return ctx.err(
                                    "bootstrap_stalled",
                                    "the client stalled while its history was being sent",
                                );
                            };

                            let stream_epoch = inserted.stream_epoch;
                            // Spawn forwarding task for the first subscriber.
                            tokio::spawn(forward_output(
                                inserted.events,
                                ctx.outbound.clone(),
                                session_name.clone(),
                                inserted.detached_for_not_draining,
                                inserted.queued_bytes,
                                inserted.issued_flow,
                                bootstrap_written,
                            ));

                            // Spawn ONE broadcast task for this session.
                            // It reads from output_rx and fans out to ALL
                            // subscribers through the registry, which prunes the
                            // ones that are gone — closed because their
                            // connection ended, or full because they stopped
                            // draining. Either way they are not attached in any
                            // useful sense, and the fan-out must not wait for
                            // them; see `SUBSCRIBER_QUEUE_SLOTS`.
                            let registry = Arc::clone(ctx.sessions);
                            let session_name_clone = session_name.clone();
                            tokio::spawn(async move {
                                while let Some(bytes) = output_rx.recv().await {
                                    let Some(recorded) = registry.record_output(
                                        &session_name_clone,
                                        stream_epoch,
                                        &bytes,
                                    ) else {
                                        break; // session removed or replaced
                                    };
                                    if recorded.detached > 0 {
                                        warn!(
                                            "session {session_name_clone}: detached {} \
                                             subscriber(s) that stopped draining their terminal",
                                            recorded.detached
                                        );
                                    }
                                    if !recorded.has_subscriber_queue {
                                        break;
                                    }
                                }
                                // The PTY reader ended: the tmux client this
                                // attachment owns is gone. Retire only the
                                // generation that read the bytes — a newer
                                // attach may already own the name — and tell
                                // its subscribers the output source ended.
                                if registry
                                    .retire_stream(&session_name_clone, stream_epoch)
                                    .await
                                {
                                    warn!(
                                        "terminal session {session_name_clone}: tmux PTY reader \
                                         ended; retiring epoch {stream_epoch}"
                                    );
                                }
                            });

                            serde_json::to_string(&make_response(
                                ctx.id,
                                msg_types::OK,
                                inserted.response,
                            ))
                            .unwrap_or_default()
                        }
                        Ok(AttachedBackend::Control { .. }) => ctx.err(
                            "attach_failed",
                            "the session service returned a Control backend to the Plain path",
                        ),
                        Err(e) => ctx.err("attach_failed", &e.to_string()),
                    }
                } else {
                    // ---- Control mode path ----

                    // Apply a pre-#170 client's snapshots as an explicit
                    // binding replacement before control-mode attach.
                    if let Err(e) =
                        apply_attach_env(ctx.tmux, &target, &payload.env_snapshots).await
                    {
                        warn!(
                            "env set-environment failed for session {}: {e:#}",
                            payload.session_name
                        );
                        return ctx.err("env_apply_failed", &format!("{e:#}"));
                    }

                    // `needs_bootstrap` is answered at the attach itself: the
                    // capture is taken on the control channel as part of it
                    // (#1228), so a client that says `false` must not pay for
                    // a snapshot it will not be sent. This is the session's
                    // *first* attach on this connection, so absent means yes —
                    // the backend was not attached before it, and the history
                    // belongs to a client that has none.
                    let wants_bootstrap = payload.needs_bootstrap.unwrap_or(true);
                    let (width, height) =
                        resolve_attach_size(
                            &target.tmux,
                            &native_name,
                            &payload,
                            ctx.terminal_cols,
                            target.external,
                        )
                        .await;
                    let backend = ctx
                        .service
                        .attach_on(
                            &target.tmux,
                            &native_name,
                            width,
                            height,
                            if wants_bootstrap {
                                Some(crate::tmux::HISTORY_LIMIT_LINES)
                            } else {
                                None
                            },
                            target.external,
                        )
                        .await;
                    if backend.is_ok() {
                        if let Err(error) = ctx.verify_attach_target(&target).await {
                            return ctx.err("attach_refused", &error);
                        }
                    }
                    match backend {
                        Ok(AttachedBackend::Control {
                            session,
                            output: mut output_rx,
                            resize: mut resize_rx,
                            capture,
                        }) => {
                            let backend: Box<dyn TmuxSession> = session;
                            let session_name = payload.session_name.clone();
                            let client_id = connection_client_id(ctx.client_id).await;
                            let inserted = match ctx.sessions.insert_new(
                                &session_name,
                                backend,
                                width,
                                crate::session::registry::FirstSubscriber {
                                    client_id: &client_id,
                                    subscription_id: payload.subscription_id.as_deref(),
                                    peer_token: ctx.peer_token,
                                    outbound: ctx.outbound.clone(),
                                },
                            ) {
                                Ok(inserted) => inserted,
                                Err(InvalidStreamIdentity) => {
                                    return ctx.err(
                                        "invalid_stream_identity",
                                        "output ACK identity unavailable",
                                    );
                                }
                            };
                            // The barrier below makes the attach capture an exact
                            // cut at this epoch's position 0 (#2124).
                            let stream_epoch = inserted.stream_epoch;

                            // The session's history, before the live output
                            // stream is spawned — `send_bootstrap` carries why
                            // that ordering is the send-side barrier, and why
                            // the frame is no longer recorded in the stream
                            // log. The capture itself is the attach's, taken
                            // on the control channel: tmux's own wire order
                            // makes it the other half of the barrier (#1228) —
                            // the output stream about to be spawned starts
                            // exactly where this snapshot ends, so the marker
                            // can name the stream cut at position 0 (#2124).
                            let bootstrap_tmux = target.tmux.clone();
                            let Ok(bootstrap_written) = send_bootstrap(
                                ctx.outbound, &bootstrap_tmux, &native_name, &session_name,
                                capture, BootstrapCut::AtomicEpochStart { stream_epoch },
                                target.external,
                            )
                                .await
                            else {
                                return ctx.err(
                                    "bootstrap_stalled",
                                    "the client stalled while its history was being sent",
                                );
                            };

                            // Control-mode output is a Session stream, never
                            // the possession of the socket that first attached.
                            tokio::spawn(forward_output(
                                inserted.events,
                                ctx.outbound.clone(),
                                session_name.clone(),
                                inserted.detached_for_not_draining,
                                inserted.queued_bytes,
                                inserted.issued_flow,
                                bootstrap_written,
                            ));
                            let session_name_clone = session_name.clone();
                            let registry = Arc::clone(ctx.sessions);
                            tokio::spawn(async move {
                                while let Some(bytes) = output_rx.recv().await {
                                    if registry
                                        .record_output(
                                            &session_name_clone,
                                            stream_epoch,
                                            &bytes,
                                        )
                                        .is_none()
                                    {
                                        break;
                                    }
                                }
                                // The tmux Control Mode reader is the origin of
                                // this epoch's output. Its EOF (including a
                                // malformed record or lost child) must not
                                // leave a healthy-looking, permanently attached
                                // stream whose Agent seq stopped advancing.
                                //
                                // Retire only the generation we read: a newer
                                // re-attach may already own this same name.
                                if registry
                                    .retire_stream(&session_name_clone, stream_epoch)
                                    .await
                                {
                                    warn!(
                                        "terminal session {session_name_clone}: tmux control reader ended; \
                                         retiring epoch {stream_epoch} so the next attach requires a new cut"
                                    );
                                }
                            });

                            // Spawn a second task that forwards the window's
                            // size changes as `terminal.resize`.
                            //
                            // Each resize is ALSO published to the agent's
                            // resize lane so relay clients (browser → server →
                            // agent) receive the same size updates through the
                            // server's `agent.terminal.resize` broadcast. The
                            // upstream message carries the FULL session id
                            // (`agent:name`); the P2P sink message keeps the
                            // bare session name.
                            //
                            // `publish`, not `send`: the upstream half is a
                            // *level* — the session's current size — and the
                            // lane keeps only the latest one per session, so a
                            // central connection that falls behind costs a stale
                            // intermediate size rather than a queue that grows
                            // without bound. See `crate::server::resize`.
                            let sessions_for_resize = Arc::clone(ctx.sessions);
                            let session_name_resize = session_name.clone();
                            let resize_reporter = ctx.resize.clone();
                            let agent_id_resize = ctx.agent_id.to_string();
                            tokio::spawn(async move {
                                // **No initial size announcement.** This arm
                                // used to query the pane's size and send it, so
                                // the attaching client would know what xterm.js
                                // should expect. It cannot know that: the query
                                // answers *now*, and the client is still
                                // measuring. Measured on CI (#1187), verbatim
                                // from a run's WebSocket capture:
                                //
                                //   2072.0  client → server   relay.begin {cols:124, rows:26}
                                //   2090.1  client → agent    resize     {cols:124, rows:26}
                                //   2146.8  agent  → client   resize     {cols:80,  rows:24}
                                //
                                // The backend was created at 80×24 — the
                                // Server's default for a client that had not
                                // measured yet — so that is what the query
                                // returned, and it arrived *after* the client's
                                // own fit. The client applied it (that arm
                                // resizes xterm directly and sends nothing
                                // back), leaving a grid of 80×24 over a pane of
                                // 124×26, for good. Both halves were always true
                                // of the old comment's worry — "an 80×24 that
                                // was never asked for would show as a real
                                // resize" — it just did not follow that
                                // `window_size` returning `Ok` makes the answer
                                // current by the time it is read.
                                //
                                // The attaching client is the one actor that
                                // cannot need this: it is the authority on its
                                // own viewport, and every size it will ever want
                                // it sends itself. A *peer* reflowing the pane
                                // is a different actor, and still arrives
                                // through `resize_rx` below.
                                // `resize_rx` is a level (#2388): it holds the
                                // latest authoritative size, and a consumer
                                // that fell behind reads the final size rather
                                // than replaying stale intermediate ones. The
                                // source forwarder never waits on it.
                                while resize_rx.changed().await.is_ok() {
                                    // Draw the token at *observation* time, before
                                    // the read: a preemption between the read and
                                    // the publish must not let this older size
                                    // replace a newer pending level (#4499).
                                    let generation =
                                        crate::server::resize::next_generation();
                                    let (cols, rows) = *resize_rx.borrow_and_update();
                                    let full_id =
                                        format!("{agent_id_resize}:{session_name_resize}");
                                    resize_reporter.publish(
                                        &full_id,
                                        cols,
                                        rows,
                                        stream_epoch,
                                        generation,
                                    );
                                    let peers = sessions_for_resize
                                        .subscriber_sinks(&session_name_resize, stream_epoch);
                                    if peers.is_empty() {
                                        break;
                                    }
                                    for outbound in peers {
                                        let _ = send_terminal_resize_msg(
                                            &outbound, &session_name_resize, cols, rows,
                                        ).await;
                                    }
                                }
                            });

                            serde_json::to_string(&make_response(
                                ctx.id,
                                msg_types::OK,
                                inserted.response,
                            ))
                            .unwrap_or_default()
                        }
                        Ok(AttachedBackend::Plain { .. }) => ctx.err(
                            "attach_failed",
                            "the session service returned a Plain backend to the Control path",
                        ),
                        Err(e) => ctx.err("attach_failed", &e.to_string()),
                    }
                }
            }
            "agent.detach" => "agent.detach" => 1 => P2pAccess::Authenticated => Stream(session_named(payload_value)) => {
                let payload: ClientDetachPayload = match serde_json::from_value(payload_value) {
                    Ok(p) => p,
                    Err(e) => return ctx.err("parse_error", &e.to_string()),
                };
                // The map's lock is taken to *find and take* the session, and
                // released before the backend is closed: `close` is backend
                // I/O — for control mode it terminates a tmux child — and
                // holding the connection's index of sessions across it is the
                // lock-across-await `#961-D` exists to remove.
                let client_id = connection_client_id(ctx.client_id).await;
                let removed = match ctx
                    .sessions
                    .detach_client(&payload.session_name, &client_id, ctx.peer_token)
                    .await
                {
                    Ok(removed) => removed,
                    Err(NotAttached) => {
                        return ctx.err(
                            "not_attached",
                            &format!("not attached to session: {}", payload.session_name),
                        );
                    }
                };

                if let Some(removed) = removed {
                    if let Err(e) = crate::session::terminal::runtime::close(&removed.backend).await {
                        warn!("Error closing session {}: {:#}", payload.session_name, e);
                    }
                }

                let resp = ClientDetachResponse {
                    session_name: payload.session_name,
                };
                serde_json::to_string(&make_response(ctx.id, msg_types::OK, resp))
                    .unwrap_or_default()
            }
            "agent.terminal.control.acquire" => "agent.terminal.control.acquire" => 1 => P2pAccess::Authenticated => Key(session_named(payload_value)) => {
                let payload: TerminalControlAcquirePayload =
                    match serde_json::from_value(payload_value) {
                        Ok(p) => p,
                        Err(e) => return ctx.err("parse_error", &e.to_string()),
                    };
                let client_id = connection_client_id(ctx.client_id).await;
                match ctx
                    .sessions
                    .acquire_control(&payload.session_name, &client_id, ctx.peer_token)
                    .await
                {
                    Ok(resp) => serde_json::to_string(&make_response(ctx.id, msg_types::OK, resp))
                        .unwrap_or_default(),
                    Err(ControlAcquireRejected::NotAttached) => ctx.err(
                        "not_attached",
                        &format!("not attached to session: {}", payload.session_name),
                    ),
                    Err(ControlAcquireRejected::ClientNotAttached) => ctx.err(
                        "not_attached",
                        &format!("client not attached to session: {}", payload.session_name),
                    ),
                }
            }
            "agent.terminal.stream.resume" => "agent.terminal.stream.resume" => 1 => P2pAccess::Authenticated => Stream(session_named(payload_value)) => {
                let payload: TerminalStreamResumePayload =
                    match serde_json::from_value(payload_value) {
                        Ok(p) => p,
                        Err(e) => return ctx.err("parse_error", &e.to_string()),
                    };
                let Some(resp) = ctx.sessions.resume_response(&payload) else {
                    return ctx.err(
                        "not_attached",
                        &format!("not attached to session: {}", payload.session_name),
                    );
                };
                serde_json::to_string(&make_response(ctx.id, msg_types::OK, resp))
                    .unwrap_or_default()
            }
            "agent.terminal.output.applied" => "agent.terminal.output.applied" => 1 => P2pAccess::Authenticated => Stream(session_named(payload_value)) => {
                let payload: TerminalOutputAppliedPayload = match serde_json::from_value(payload_value) {
                    Ok(p) => p,
                    Err(e) => return ctx.err("parse_error", &e.to_string()),
                };
                let client_id = connection_client_id(ctx.client_id).await;
                match ctx.sessions.record_output_ack(
                    &payload.session_name,
                    &client_id,
                    ctx.peer_token,
                    &payload,
                ) {
                    Ok(_) => serde_json::to_string(&make_ok(ctx.id, "output applied"))
                        .unwrap_or_default(),
                    Err("not_attached") => ctx.err("not_attached", "session not attached"),
                    Err(reason) => ctx.err("output_ack_rejected", reason),
                }
            }
            "agent.terminal.input" => "agent.terminal.input" => 1 => P2pAccess::Authenticated => Stream(session_named(payload_value)) => {
                let payload: TerminalInputPayload = match serde_json::from_value(payload_value) {
                    Ok(p) => p,
                    Err(e) => return ctx.err("parse_error", &e.to_string()),
                };
                let sequence = match InputSequence::of(
                    payload.input_epoch,
                    payload.seq_start,
                    payload.seq_end,
                ) {
                    Ok(sequence) => sequence,
                    Err(reason) => return ctx.err("bad_input_sequence", reason),
                };
                let client_id = connection_client_id(ctx.client_id).await;
                match ctx
                    .sessions
                    .apply_input(
                        &payload.session_name,
                        &client_id,
                        ctx.peer_token,
                        payload.control_generation,
                        sequence,
                        &payload.data,
                    )
                    .await
                {
                    Ok(()) => serde_json::to_string(&make_ok(ctx.id, "ok")).unwrap_or_default(),
                    Err(InputRejected::NotAttached) => ctx.err(
                        "not_attached",
                        &format!("not attached to session: {}", payload.session_name),
                    ),
                    Err(InputRejected::NotController) => ctx.err(
                        "not_controller",
                        "terminal input requires an active controller lease",
                    ),
                    Err(InputRejected::InvalidBase64(error)) => ctx.err("decode_error", &error),
                    // Explicit refusal: the cursor was restated immediately
                    // before this reply, so the sender can resume rather than
                    // replaying blindly.
                    Err(InputRejected::StreamOverflow(overflow)) => {
                        ctx.err("input_overflow", &overflow.to_string())
                    }
                    Err(InputRejected::Write(error)) => ctx.err("write_error", &error.to_string()),
                    Err(InputRejected::StateChanged) => ctx.err(
                        "write_error",
                        "session input state changed under the write",
                    ),
                }
            }
            "agent.terminal.resize" => "agent.terminal.resize" => 1 => P2pAccess::Authenticated => Stream(session_named(payload_value)) => {
                let payload: TerminalResizePayload = match serde_json::from_value(payload_value) {
                    Ok(p) => p,
                    Err(e) => return ctx.err("parse_error", &e.to_string()),
                };
                let client_id = connection_client_id(ctx.client_id).await;
                match ctx
                    .sessions
                    .resize(
                        &payload.session_name,
                        &client_id,
                        ctx.peer_token,
                        payload.control_generation,
                        payload.cols,
                        payload.rows,
                    )
                    .await
                {
                    Ok(recorded) => {
                        // Relay observers do not consume the P2P peer stream.
                        // Broadcast the successfully admitted, current-controller
                        // size through the Agent's central resize reporter as
                        // well, so they do not depend solely on an eventual tmux
                        // %layout-change (which may be interleaved with a
                        // command response or coalesced away). The reporter is
                        // a per-session latest-size level; this is not a second
                        // Agent stream seq.
                        if let Some((epoch, _)) = recorded.position {
                            let full_id = format!("{}:{}", ctx.agent_id, payload.session_name);
                            // The applied size, not the requested one: the
                            // Session keeps its fixed columns (#2487), and a
                            // relay observer must learn what the pane
                            // actually became. The observation token is drawn
                            // after the apply, so it orders against the tmux
                            // observer's token (#4499).
                            let generation = crate::server::resize::next_generation();
                            ctx.resize.publish(
                                &full_id,
                                recorded.cols,
                                recorded.rows,
                                epoch,
                                generation,
                            );
                        }

                        // Compatibility only: an old attachment with no
                        // sequenced forwarder retains the original
                        // single-connection delivery. Never duplicate a resize
                        // already dispatched to subscriber FIFOs, including the
                        // requesting controller.
                        if let (Some(position), false) =
                            (recorded.position, recorded.has_subscriber_queue)
                        {
                            send_recorded_resize_msg(
                                ctx.outbound,
                                &payload.session_name,
                                recorded.cols,
                                recorded.rows,
                                position,
                                Some(recorded.authorized_generation),
                            )
                            .await;
                        }
                        serde_json::to_string(&make_ok(ctx.id, "ok")).unwrap_or_default()
                    }
                    Err(ResizeRejected::NotAttached) => ctx.err(
                        "not_attached",
                        &format!("not attached to session: {}", payload.session_name),
                    ),
                    Err(ResizeRejected::Observer) => ctx.err(
                        "observer_resize",
                        "observers must not resize the live session",
                    ),
                    Err(ResizeRejected::NotController) => ctx.err(
                        "not_controller",
                        "terminal resize requires an active controller lease",
                    ),
                    // The stream was killed/recreated across the backend
                    // resize; the size belonged to the retired resource and is
                    // deliberately not recorded into its successor.
                    Err(ResizeRejected::SessionReplaced) => ctx.err(
                        "session_replaced",
                        "the session was replaced while the resize was applied",
                    ),
                    Err(ResizeRejected::Backend(error)) => {
                        ctx.err("resize_error", &error.to_string())
                    }
                }
            }

            "client.sessions.list" => "client.sessions.list" => 1 => P2pAccess::Authenticated => Query => { match ctx.tmux.list_sessions().await {
                Ok(mut sessions_list) => {
                    attach_session_summaries(ctx.session_metadata, &mut sessions_list).await;
                    let mut sessions: Vec<WebSessionInfo> = sessions_list
                        .into_iter()
                        .map(|s| {
                            let session_id = format!("{}:{}", ctx.agent_id, s.name);
                            WebSessionInfo {
                                session_id,
                                agent_id: ctx.agent_id.to_string(),
                                session_name: s.name,
                                status: if s.attached_clients > 0 {
                                    "active".to_string()
                                } else {
                                    "detached".to_string()
                                },
                                window_count: s.window_count,
                                attached_clients: s.attached_clients,
                                // The agent's own `list_sessions` does not
                                // carry the foreground command; the Server
                                // fills it in from a later query.
                                foreground_command: None,
                                working_dir: None,
                                instance_id: s.instance_id,
                                // Scoped identity is a later per-server
                                // inventory projection (#4601); this direct
                                // legacy view is primary-only.
                                server_instance_id: None,
                                native_session_id: None,
                                // The explicit parent association is Agent-owned
                                // and already part of the durable list answer
                                // (#4729).
                                parent: s.parent,
                                // The Agent owns the metadata summary (#4007);
                                // a direct Agent list answer is the truth here.
                                metadata: s.metadata,
                                coding_agent_binding: None,
                                // Project membership is Server-owned (#3082);
                                // a direct Agent view has no authority for it,
                                // including its revision (#4234).
                                project_id: None,
                                project_revision: None,
                                // Activity is projected by the Server from the
                                // Agent's dedicated level wire (#3804); this
                                // direct view has no coordinator snapshot.
                                activity: None,
                                worker_provenance: None,
                                last_activity: chrono::Utc::now().to_rfc3339(),
                            }
                        })
                        .collect();
                    #[cfg(unix)]
                    if ctx.scoped_session_id_capable {
                        if let Some(discovery) = ctx.discovery {
                            let mut cursor = 0usize;
                            let pass = crate::tmux::external::list_all_bounded(
                                discovery,
                                ctx.agent_id,
                                &mut cursor,
                            )
                            .await;
                            for (_, listed) in pass.results {
                                if let Ok(rows) = listed {
                                    for ext in rows {
                                        sessions.push(WebSessionInfo {
                                            session_id: ext.session_id,
                                            agent_id: ctx.agent_id.to_string(),
                                            session_name: ext.name,
                                            status: if ext.attached_clients > 0 {
                                                "active".to_string()
                                            } else {
                                                "detached".to_string()
                                            },
                                            window_count: ext.window_count,
                                            attached_clients: ext.attached_clients,
                                            foreground_command: ext.foreground_command,
                                            working_dir: ext.working_dir,
                                            instance_id: Some(ext.session_instance_id),
                                            server_instance_id: Some(ext.server_instance_id),
                                            native_session_id: Some(ext.native_session_id),
                                            parent: None,
                                            metadata: None,
                                            coding_agent_binding: None,
                                            project_id: None,
                                            project_revision: None,
                                            activity: None,
                                            worker_provenance: None,
                                            last_activity: chrono::Utc::now().to_rfc3339(),
                                        });
                                    }
                                }
                            }
                        }
                    }
                    let resp = WebSessionsListResponse {
                        sessions,
                        // Nothing to be stale about: this agent answers from
                        // its own tmux.
                        stale_agents: Vec::new(),
                        observed_live: None,
                    };
                    serde_json::to_string(&make_response(ctx.id, msg_types::OK, resp))
                        .unwrap_or_default()
                }
                Err(e) => ctx.err("list_failed", &e.to_string()),
            } }
            "client.session.attach" => "client.session.attach" => 1 => P2pAccess::Authenticated => Inline => {
                let payload: WebSessionAttachPayload = match serde_json::from_value(payload_value) {
                    Ok(p) => p,
                    Err(e) => return ctx.err("parse_error", &e.to_string()),
                };
                // A scoped id is already the Agent-facing identity: the attach
                // that follows resolves it against the admitted registry. A
                // legacy id keeps the bare-name projection.
                let session_name = if matches!(
                    nession_protocol::contracts::session::v1::decode_session_id(
                        &payload.session_id
                    ),
                    Ok(nession_protocol::contracts::session::v1::DecodedSessionId::Scoped(_))
                ) {
                    if !ctx.scoped_session_id_capable {
                        return ctx.err(
                            nession_protocol::contracts::session::v1::SCOPED_SESSION_CAPABILITY_REQUIRED_CODE,
                            &nession_protocol::contracts::session::v1::scoped_session_capability_refusal_message(&payload.session_id),
                        );
                    }
                    payload.session_id.clone()
                } else {
                    legacy_session_target(&payload.session_id).unwrap_or_default()
                };
                let resp = WebAttachInfo {
                    mode: "p2p".to_string(),
                    session_id: payload.session_id,
                    session_name,
                    agent_address: ctx.listen_address.to_string(),
                };
                serde_json::to_string(&make_response(ctx.id, msg_types::OK, resp))
                    .unwrap_or_default()
            }
            "client.session.create" => "client.session.create" => 1 => P2pAccess::Authenticated => Key(session_by(payload_value)) => {
                let payload: WebSessionCreatePayload = match serde_json::from_value(payload_value) {
                    Ok(p) => p,
                    Err(e) => {
                        let resp = WebSessionCreateResponse {
                            success: false,
                            session_id: None,
                            error: Some(e.to_string()),
                            sandbox: None,
                            instance_id: None,
                            metadata: None,
                            parent: None,
                        };
                        return serde_json::to_string(&make_response(ctx.id, msg_types::OK, resp))
                            .unwrap_or_default();
                    }
                };
                // Validate initial metadata before any Session side effect
                // (#4081), through the one shared contract validator.
                let initial_metadata = match payload.initial_metadata.as_ref() {
                    Some(metadata) => match metadata.normalized() {
                        Ok(metadata) => Some(metadata),
                        Err(error) => {
                            let resp = WebSessionCreateResponse {
                                success: false,
                                session_id: None,
                                error: Some(error.to_string()),
                                sandbox: None,
                                instance_id: None,
                                metadata: None,
                                parent: None,
                            };
                            return serde_json::to_string(&make_response(ctx.id, msg_types::OK, resp))
                                .unwrap_or_default();
                        }
                    },
                    None => None,
                };
                let initial = initial_metadata.as_ref().map(|metadata| InitialSessionMetadata {
                    store: ctx.session_metadata.as_ref(),
                    metadata,
                });
                // #4729: same owner-boundary validation as the Agent P2P
                // create; this compatibility route is still a canonical create.
                let parent = match crate::session::parent::validate_declared_parent(
                    payload.parent.as_ref(),
                    ctx.agent_id,
                    &payload.name,
                ) {
                    Ok(parent) => parent,
                    Err(error) => {
                        let resp = WebSessionCreateResponse {
                            success: false,
                            session_id: None,
                            error: Some(error),
                            sandbox: None,
                            instance_id: None,
                            metadata: None,
                            parent: None,
                        };
                        return serde_json::to_string(&make_response(ctx.id, msg_types::OK, resp))
                            .unwrap_or_default();
                    }
                };
                let working_dir = match payload.working_dir.as_deref() {
                    Some(wd) => match SessionManager::validate_initial_working_dir(wd) {
                        Ok(path) => path,
                        Err(e) => {
                            let resp = WebSessionCreateResponse {
                                success: false,
                                session_id: None,
                                error: Some(e.to_string()),
                                sandbox: None,
                                instance_id: None,
                                metadata: None,
                                parent: None,
                            };
                            return serde_json::to_string(&make_response(ctx.id, msg_types::OK, resp))
                                .unwrap_or_default();
                        }
                    },
                    None => ctx.default_working_dir.to_string(),
                };
                // The creation width is the release-selected column count
                // (#2487), not the caller's payload placeholder: the Server
                // states its configured value on the relayed create, and a
                // direct/standalone caller falls back to this Agent's config.
                let terminal_cols = payload.terminal_cols.unwrap_or(ctx.terminal_cols);
                match ctx
                    .tmux
                    .create_session_with_options(
                        &payload.name,
                        terminal_cols,
                        payload.height,
                        &working_dir,
                        None,
                        payload.sandbox.as_ref(),
                        initial.as_ref(),
                        parent.as_ref(),
                    )
                    .await
                {
                    Ok(outcome) => {
                        // #4073: this Agent-local create entrypoint offers the
                        // same preparation point. Its response contract has no
                        // `warnings` member, so a failed preparation is logged
                        // here; `claude.enter` re-resolves and refuses before
                        // launch when it still cannot prepare.
                        if let Some(hook) = ctx.session_created {
                            if let Some(warning) =
                                hook.session_created(ctx.agent_id, &payload.name).await
                            {
                                warn!("{warning}");
                            }
                        }
                        let session_id = format!("{}:{}", ctx.agent_id, payload.name);
                        let resp = WebSessionCreateResponse {
                            success: true,
                            session_id: Some(session_id),
                            error: None,
                            sandbox: outcome.sandbox,
                            instance_id: outcome.instance_id,
                            metadata: outcome.metadata,
                            parent: outcome.parent,
                        };
                        serde_json::to_string(&make_response(ctx.id, msg_types::OK, resp))
                            .unwrap_or_default()
                    }
                    Err(e) => {
                        let resp = WebSessionCreateResponse {
                            success: false,
                            session_id: None,
                            error: Some(e.to_string()),
                            sandbox: None,
                            instance_id: None,
                            metadata: None,
                            parent: None,
                        };
                        serde_json::to_string(&make_response(ctx.id, msg_types::OK, resp))
                            .unwrap_or_default()
                    }
                }
            }
            "client.session.kill" => "client.session.kill" => 1 => P2pAccess::Authenticated => Key(session_by_id(payload_value)) => {
                let payload: WebSessionKillPayload = match serde_json::from_value(payload_value) {
                    Ok(p) => p,
                    Err(e) => {
                        let resp = WebSessionKillResponse {
                            success: false,
                            error: Some(e.to_string()),
                            error_kind: None,
                        };
                        return serde_json::to_string(&make_response(ctx.id, msg_types::OK, resp))
                            .unwrap_or_default();
                    }
                };
                // A scoped id names one verified external server/incarnation
                // (#4601); the id itself is the precondition, and the kill is
                // refused if the incarnation no longer matches. The legacy
                // Web-direct kill stays name-addressed on the primary (#4302).
                if matches!(
                    nession_protocol::contracts::session::v1::decode_session_id(
                        &payload.session_id
                    ),
                    Ok(nession_protocol::contracts::session::v1::DecodedSessionId::Scoped(_))
                ) {
                    if !ctx.scoped_session_id_capable {
                        let resp = WebSessionKillResponse {
                            success: false,
                            error: Some(
                                nession_protocol::contracts::session::v1::scoped_session_capability_refusal_message(
                                    &payload.session_id,
                                ),
                            ),
                            error_kind: Some(
                                nession_protocol::contracts::session::v1::SCOPED_SESSION_CAPABILITY_REQUIRED_CODE
                                    .to_string(),
                            ),
                        };
                        return serde_json::to_string(&make_response(ctx.id, msg_types::OK, resp))
                            .unwrap_or_default();
                    }
                    #[cfg(unix)]
                    let result = match ctx.discovery {
                        None => Err(anyhow::anyhow!(
                            "scoped Session commands are unavailable because discovery is disabled"
                        )),
                        Some(discovery) => {
                            crate::tmux::external::kill(
                                discovery,
                                ctx.agent_id,
                                &payload.session_id,
                            )
                            .await
                            .map(|_| ())
                        }
                    };
                    #[cfg(not(unix))]
                    let result: anyhow::Result<()> = Err(anyhow::anyhow!(
                        "scoped Session commands are unavailable on this platform"
                    ));
                    return match result {
                        Ok(()) => {
                            ctx.sessions
                                .retire_session(
                                    &payload.session_id,
                                    "the session was killed; create or attach a new one",
                                )
                                .await;
                            let resp = WebSessionKillResponse {
                                success: true,
                                error: None,
                                error_kind: None,
                            };
                            serde_json::to_string(&make_response(ctx.id, msg_types::OK, resp))
                                .unwrap_or_default()
                        }
                        Err(e) => {
                            let resp = WebSessionKillResponse {
                                success: false,
                                error: Some(format!("{e:#}")),
                                error_kind: None,
                            };
                            serde_json::to_string(&make_response(ctx.id, msg_types::OK, resp))
                                .unwrap_or_default()
                        }
                    };
                }
                let Some(session_name) = legacy_session_target(&payload.session_id) else {
                    return ctx.err(
                        "invalid_session_id",
                        "a scoped Session id is not a legacy kill target",
                    );
                };
                if session_name.is_empty() {
                    return ctx.err("invalid_session_id", "empty Session target");
                }
                match ctx.tmux.kill_session(&session_name).await {
                    Ok(()) => {
                        ctx.sessions
                            .retire_session(
                                &session_name,
                                "the session was killed; create or attach a new one",
                            )
                            .await;
                        let resp = WebSessionKillResponse {
                            success: true,
                            error: None,
                            error_kind: None,
                        };
                        serde_json::to_string(&make_response(ctx.id, msg_types::OK, resp))
                            .unwrap_or_default()
                    }
                    Err(e) => {
                        let resp = WebSessionKillResponse {
                            success: false,
                            error: Some(e.to_string()),
                            error_kind: None,
                        };
                        serde_json::to_string(&make_response(ctx.id, msg_types::OK, resp))
                            .unwrap_or_default()
                    }
                }
            }

            // --- File operations ---
            "agent.file.list" => "agent.file.list" => 1 => P2pAccess::Authenticated => Query => {
                let payload: FileListPayload = match serde_json::from_value(payload_value) {
                    Ok(p) => p,
                    Err(e) => return ctx.err("parse_error", &e.to_string()),
                };
                match ctx.file_ops.list_dir(&payload.path).await {
                    Ok(entries) => {
                        let resp = FileListResponse { entries };
                        serde_json::to_string(&make_response(ctx.id, msg_types::OK, resp))
                            .unwrap_or_default()
                    }
                    Err(e) => ctx.err("list_failed", &format_error_chain(&e)),
                }
            }
            "agent.file.read" => "agent.file.read" => 1 => P2pAccess::Authenticated => Query => {
                let payload: FileReadPayload = match serde_json::from_value(payload_value) {
                    Ok(p) => p,
                    Err(e) => return ctx.err("parse_error", &e.to_string()),
                };
                match ctx
                    .file_ops
                    .read_file(&payload.path, payload.offset, payload.limit)
                    .await
                {
                    Ok(data) => serde_json::to_string(&make_response(ctx.id, msg_types::OK, data))
                        .unwrap_or_default(),
                    Err(e) => {
                        let msg = e.to_string();
                        if msg.contains("permission_denied") {
                            ctx.err("permission_denied", &msg)
                        } else if msg.contains("is_directory") {
                            ctx.err("is_directory", &msg)
                        } else if msg.contains("file_too_large") {
                            ctx.err("file_too_large", &msg)
                        } else {
                            ctx.err("io_error", &msg)
                        }
                    }
                }
            }
            "agent.file.write" => "agent.file.write" => 1 => P2pAccess::Authenticated => Key(ResourceKey::Filesystem) => {
                let payload: FileWritePayload = match serde_json::from_value(payload_value) {
                    Ok(p) => p,
                    Err(e) => return ctx.err("parse_error", &e.to_string()),
                };
                let path = payload.path.clone();
                match ctx
                    .file_ops
                    .write_file_with_options(
                        &payload.path,
                        &payload.content,
                        payload.expected_revision.as_deref(),
                        payload.create_only,
                    )
                    .await
                {
                    Ok((written, revision)) => {
                        let resp = FileWriteResponse {
                            path,
                            written,
                            revision,
                        };
                        serde_json::to_string(&make_response(ctx.id, msg_types::OK, resp))
                            .unwrap_or_default()
                    }
                    Err(e) => {
                        let msg = e.to_string();
                        let code = if msg.contains("already_exists") {
                            "already_exists"
                        } else if msg.contains("conflict") {
                            "conflict"
                        } else {
                            "write_error"
                        };
                        ctx.err(code, &msg)
                    }
                }
            }
            "agent.file.delete" => "agent.file.delete" => 1 => P2pAccess::Authenticated => Key(ResourceKey::Filesystem) => {
                let payload: FileDeletePayload = match serde_json::from_value(payload_value) {
                    Ok(p) => p,
                    Err(e) => return ctx.err("parse_error", &e.to_string()),
                };
                let path = payload.path.clone();
                match ctx.file_ops.delete(&payload.path, payload.recursive).await {
                    Ok(()) => {
                        let resp = FileMutationResponse {
                            path,
                            success: true,
                        };
                        serde_json::to_string(&make_response(ctx.id, msg_types::OK, resp))
                            .unwrap_or_default()
                    }
                    Err(e) => ctx.err("delete_failed", &format_error_chain(&e)),
                }
            }
            "agent.file.create-dir" => "agent.file.create-dir" => 1 => P2pAccess::Authenticated => Key(ResourceKey::Filesystem) => {
                let payload: FileCreateDirPayload = match serde_json::from_value(payload_value) {
                    Ok(p) => p,
                    Err(e) => return ctx.err("parse_error", &e.to_string()),
                };
                let path = payload.path.clone();
                match ctx
                    .file_ops
                    .create_dir_with_options(&payload.path, payload.create_only)
                    .await
                {
                    Ok(()) => {
                        let resp = FileMutationResponse {
                            path,
                            success: true,
                        };
                        serde_json::to_string(&make_response(ctx.id, msg_types::OK, resp))
                            .unwrap_or_default()
                    }
                    Err(e) => {
                        let msg = e.to_string();
                        let code = if msg.contains("already_exists") {
                            "already_exists"
                        } else {
                            "create_dir_failed"
                        };
                        ctx.err(code, &format_error_chain(&e))
                    }
                }
            }
            "agent.file.rename" => "agent.file.rename" => 1 => P2pAccess::Authenticated => Key(ResourceKey::Filesystem) => {
                let payload: FileRenamePayload = match serde_json::from_value(payload_value) {
                    Ok(p) => p,
                    Err(e) => return ctx.err("parse_error", &e.to_string()),
                };
                let from = payload.from.clone();
                let to = payload.to.clone();
                match ctx
                    .file_ops
                    .rename_with_options(&payload.from, &payload.to, payload.no_replace)
                    .await
                {
                    Ok(()) => {
                        let resp = FileRenameResponse {
                            from,
                            to,
                            success: true,
                        };
                        serde_json::to_string(&make_response(ctx.id, msg_types::OK, resp))
                            .unwrap_or_default()
                    }
                    Err(e) => {
                        let msg = e.to_string();
                        let code = if msg.contains("already_exists") {
                            "already_exists"
                        } else {
                            "rename_failed"
                        };
                        ctx.err(code, &msg)
                    }
                }
            }
            "agent.file.cwd" => "agent.file.cwd" => 1 => P2pAccess::Authenticated => Query => {
                let payload: FileCwdPayload = match serde_json::from_value(payload_value) {
                    Ok(p) => p,
                    Err(e) => return ctx.err("parse_error", &e.to_string()),
                };
                let Some(session_name) = legacy_session_target(&payload.session_id) else {
                    return ctx.err(
                        "not_available",
                        "file scopes are not available for an externally discovered Session",
                    );
                };
                if session_name.is_empty() {
                    return ctx.err("invalid_session_id", "empty Session target");
                }
                match ctx.tmux.get_session_cwd(&session_name).await {
                    Ok(abs_path) => match ctx.file_ops.relative_path(&abs_path) {
                        Ok(rel_path) => {
                            let resp = FileCwdResponse { path: rel_path };
                            serde_json::to_string(&make_response(ctx.id, msg_types::OK, resp))
                                .unwrap_or_default()
                        }
                        Err(e) => ctx.err("cwd_failed", &e.to_string()),
                    },
                    Err(e) => ctx.err("cwd_failed", &e.to_string()),
                }
            }
            // One Extension-contributed MCP Tool call on the direct P2P
            // surface (#3778). Same owner rules as the Server-relayed route:
            // the named Agent must be this one, the Tool must be advertised by
            // this Agent's composed catalog, and an explicitly expected
            // contract must match before the handler runs. Both surfaces share
            // that admission sequence in `crate::mcp_call` (#4825).
            "agent.mcp.tool.call" => "agent.mcp.tool.call" => 1 => P2pAccess::Authenticated => Query => {
                let call: McpToolCallPayload = match serde_json::from_value(payload_value) {
                    Ok(call) => call,
                    Err(e) => return ctx.err("parse_error", &e.to_string()),
                };
                let reply = match (ctx.mcp_catalog, ctx.mcp_tool_context) {
                    (Some(catalog), Some(context)) => {
                        crate::mcp_call::execute_contributed_tool(
                            catalog,
                            context,
                            ctx.agent_id,
                            &call,
                        )
                        .await
                    }
                    _ => McpToolCallReply::failure(
                        "unavailable",
                        "this Agent has no composed contribution catalog",
                    ),
                };
                serde_json::to_string(&make_response(ctx.id, msg_types::OK, reply))
                    .unwrap_or_default()
            }
            // Direct Agent P2P image mount pool & Session virtual mount routes (#4930).
            "agent.image.mount" => "agent.image.mount" => 1 => P2pAccess::Authenticated => Inline => {
                let payload: nession_protocol::contracts::image::v1::ServerAgentImageMountPayload =
                    match serde_json::from_value(payload_value) {
                        Ok(p) => p,
                        Err(e) => return ctx.err("parse_error", &e.to_string()),
                    };
                let reply = match ctx.tmux.image_mounts() {
                    Some(image_mounts) => {
                        image_mounts
                            .mount_agent_binding(crate::session_image_mounts::AgentMountOptions {
                                request_id: payload.client_request_id,
                                image_digest: payload.image_digest,
                                image_ref: payload.image_ref,
                                resolved_manifest_digest: payload.resolved_manifest_digest,
                                grant: payload.grant,
                                alias: payload.alias,
                                replace: payload.replace,
                                expected_revision: payload.expected_revision,
                                lifecycle: payload.lifecycle.unwrap_or(
                                    nession_protocol::contracts::session::v1::MountLifecycle::Durable,
                                ),
                                created_via: payload.created_via,
                                server_url: String::new(),
                                auth_token: String::new(),
                            })
                            .await
                    }
                    None => nession_protocol::contracts::image::v1::AgentImageMountResponse {
                        success: false,
                        mount: None,
                        pending: None,
                        operation_id: None,
                        error: Some("Agent Image Mount manager is unavailable".to_string()),
                        error_kind: Some(
                            nession_protocol::contracts::session::v1::SessionImageMountErrorKind::Unavailable,
                        ),
                    },
                };
                serde_json::to_string(&make_response(ctx.id, msg_types::OK, reply))
                    .unwrap_or_default()
            }
            "agent.image.unmount" => "agent.image.unmount" => 1 => P2pAccess::Authenticated => Inline => {
                let payload: nession_protocol::contracts::image::v1::ServerAgentImageUnmountPayload =
                    match serde_json::from_value(payload_value) {
                        Ok(p) => p,
                        Err(e) => return ctx.err("parse_error", &e.to_string()),
                    };
                let reply = match ctx.tmux.image_mounts() {
                    Some(image_mounts) => {
                        image_mounts
                            .unmount_agent_binding(
                                &payload.binding_id,
                                payload.client_request_id.as_deref(),
                                payload.expected_revision,
                            )
                            .await
                    }
                    None => nession_protocol::contracts::image::v1::AgentImageUnmountResponse {
                        success: false,
                        binding_id: payload.binding_id,
                        released: false,
                        physical_unmounted: None,
                        remaining_consumers: None,
                        operation_id: None,
                        error: Some("Agent Image Mount manager is unavailable".to_string()),
                        error_kind: Some(
                            nession_protocol::contracts::session::v1::SessionImageMountErrorKind::Unavailable,
                        ),
                    },
                };
                serde_json::to_string(&make_response(ctx.id, msg_types::OK, reply))
                    .unwrap_or_default()
            }
            "agent.image.mounts" => "agent.image.mounts" => 1 => P2pAccess::Authenticated => Query => {
                let reply = match ctx.tmux.image_mounts() {
                    Some(image_mounts) => image_mounts.observe_agent_mounts(),
                    None => nession_protocol::contracts::image::v1::AgentImageMountsResponse {
                        success: false,
                        agent_id: ctx.agent_id.to_string(),
                        observed_at: chrono::Utc::now().timestamp(),
                        completeness: nession_protocol::contracts::session::v1::SessionImageObservationCompleteness::Unavailable,
                        bindings: Vec::new(),
                        physical_mounts: Vec::new(),
                        error: Some("Agent Image Mount manager is unavailable".to_string()),
                        error_kind: Some(
                            nession_protocol::contracts::session::v1::SessionImageMountErrorKind::Unavailable,
                        ),
                    },
                };
                serde_json::to_string(&make_response(ctx.id, msg_types::OK, reply))
                    .unwrap_or_default()
            }
            "agent.image.operation" => "agent.image.operation" => 1 => P2pAccess::Authenticated => Query => {
                let payload: nession_protocol::contracts::image::v1::ServerAgentImageOperationPayload =
                    match serde_json::from_value(payload_value) {
                        Ok(p) => p,
                        Err(e) => return ctx.err("parse_error", &e.to_string()),
                    };
                let reply = match ctx.tmux.image_mounts() {
                    Some(image_mounts) => image_mounts.get_operation(&payload.operation_id),
                    None => nession_protocol::contracts::image::v1::AgentImageOperationResponse {
                        success: false,
                        operation: None,
                        error: Some("Agent Image Mount manager is unavailable".to_string()),
                        error_kind: Some(
                            nession_protocol::contracts::session::v1::SessionImageMountErrorKind::Unavailable,
                        ),
                    },
                };
                serde_json::to_string(&make_response(ctx.id, msg_types::OK, reply))
                    .unwrap_or_default()
            }
            "agent.session.image.mount" => "agent.session.image.mount" => 1 => P2pAccess::Authenticated => Key(session_named(payload_value)) => {
                let payload: nession_protocol::contracts::session::v1::ServerSessionImageMountPayload =
                    match serde_json::from_value(payload_value) {
                        Ok(p) => p,
                        Err(e) => return ctx.err("parse_error", &e.to_string()),
                    };
                let reply = async {
                    let current_instance = match ctx.tmux.session_instance_id(&payload.session_name).await {
                        Ok(inst) => inst,
                        Err(e) => {
                            return nession_protocol::contracts::session::v1::SessionImageMountResponse {
                                success: false,
                                mount: None,
                                pending: None,
                                operation_id: None,
                                error: Some(format!("session not found: {e:#}")),
                                error_kind: Some(nession_protocol::contracts::session::v1::SessionImageMountErrorKind::NotFound),
                            };
                        }
                    };
                    if current_instance != payload.expected_instance_id {
                        return nession_protocol::contracts::session::v1::SessionImageMountResponse {
                            success: false,
                            mount: None,
                            pending: None,
                            operation_id: None,
                            error: Some(format!(
                                "stale session instance: expected '{}', current '{}'",
                                payload.expected_instance_id, current_instance
                            )),
                            error_kind: Some(nession_protocol::contracts::session::v1::SessionImageMountErrorKind::StaleInstance),
                        };
                    }
                    let Some(image_mounts) = ctx.tmux.image_mounts() else {
                        return nession_protocol::contracts::session::v1::SessionImageMountResponse {
                            success: false,
                            mount: None,
                            pending: None,
                            operation_id: None,
                            error: Some("Agent Session Image Mount manager is unavailable".to_string()),
                            error_kind: Some(nession_protocol::contracts::session::v1::SessionImageMountErrorKind::Unavailable),
                        };
                    };
                    let mut reply = image_mounts
                        .mount_session_binding(crate::session_image_mounts::SessionMountOptions {
                            session_name: payload.session_name.clone(),
                            session_instance_id: current_instance.clone(),
                            request_id: payload.client_request_id,
                            image_digest: payload.image_digest,
                            image_ref: payload.image_ref,
                            resolved_manifest_digest: payload.resolved_manifest_digest,
                            grant: Some(payload.grant),
                            alias: payload.alias,
                            replace: payload.replace,
                            expected_revision: payload.expected_revision,
                            lifecycle: payload.lifecycle.unwrap_or(
                                nession_protocol::contracts::session::v1::MountLifecycle::Durable,
                            ),
                            activate_env: payload.activate_env,
                            created_via: payload.created_via,
                            server_url: String::new(),
                            auth_token: String::new(),
                        })
                        .await;
                    if reply.success && payload.activate_env {
                        let active_bins = image_mounts.active_session_env_bin_paths(&current_instance);
                        if !active_bins.is_empty() {
                            if let Ok(env_res) = ctx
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
                serde_json::to_string(&make_response(ctx.id, msg_types::OK, reply))
                    .unwrap_or_default()
            }
            "agent.session.image.unmount" => "agent.session.image.unmount" => 1 => P2pAccess::Authenticated => Key(session_named(payload_value)) => {
                let payload: nession_protocol::contracts::session::v1::ServerSessionImageUnmountPayload =
                    match serde_json::from_value(payload_value) {
                        Ok(p) => p,
                        Err(e) => return ctx.err("parse_error", &e.to_string()),
                    };
                let reply = async {
                    let current_instance = match ctx.tmux.session_instance_id(&payload.session_name).await {
                        Ok(inst) => inst,
                        Err(e) => {
                            return nession_protocol::contracts::session::v1::SessionImageUnmountResponse {
                                success: false,
                                mount_id: payload.mount_id,
                                released: false,
                                physical_unmounted: None,
                                remaining_consumers: None,
                                error: Some(format!("session not found: {e:#}")),
                                error_kind: Some(nession_protocol::contracts::session::v1::SessionImageMountErrorKind::NotFound),
                            };
                        }
                    };
                    if current_instance != payload.expected_instance_id {
                        return nession_protocol::contracts::session::v1::SessionImageUnmountResponse {
                            success: false,
                            mount_id: payload.mount_id,
                            released: false,
                            physical_unmounted: None,
                            remaining_consumers: None,
                            error: Some(format!(
                                "stale session instance: expected '{}', current '{}'",
                                payload.expected_instance_id, current_instance
                            )),
                            error_kind: Some(nession_protocol::contracts::session::v1::SessionImageMountErrorKind::StaleInstance),
                        };
                    }
                    let Some(image_mounts) = ctx.tmux.image_mounts() else {
                        return nession_protocol::contracts::session::v1::SessionImageUnmountResponse {
                            success: false,
                            mount_id: payload.mount_id,
                            released: false,
                            physical_unmounted: None,
                            remaining_consumers: None,
                            error: Some("Agent Session Image Mount manager is unavailable".to_string()),
                            error_kind: Some(nession_protocol::contracts::session::v1::SessionImageMountErrorKind::Unavailable),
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
                        let remaining_bins = image_mounts.active_session_env_bin_paths(&current_instance);
                        let _ = ctx
                            .tmux
                            .env()
                            .sync_session_mount_path(&payload.session_name, &remaining_bins)
                            .await;
                    }
                    reply
                }
                .await;
                serde_json::to_string(&make_response(ctx.id, msg_types::OK, reply))
                    .unwrap_or_default()
            }
            "agent.session.image.mounts" => "agent.session.image.mounts" => 1 => P2pAccess::Authenticated => Query => {
                let payload: nession_protocol::contracts::session::v1::ServerSessionImageMountsPayload =
                    match serde_json::from_value(payload_value) {
                        Ok(p) => p,
                        Err(e) => return ctx.err("parse_error", &e.to_string()),
                    };
                let reply = async {
                    let current_instance = match ctx.tmux.session_instance_id(&payload.session_name).await {
                        Ok(inst) => inst,
                        Err(e) => {
                            return nession_protocol::contracts::session::v1::SessionImageMountsResponse {
                                success: false,
                                session_instance_id: None,
                                observed_at: chrono::Utc::now().timestamp(),
                                completeness: nession_protocol::contracts::session::v1::SessionImageObservationCompleteness::Unavailable,
                                uses: Vec::new(),
                                error: Some(format!("session not found: {e:#}")),
                                error_kind: Some(nession_protocol::contracts::session::v1::SessionImageMountErrorKind::NotFound),
                            };
                        }
                    };
                    if let Some(ref expected) = payload.expected_instance_id {
                        if &current_instance != expected {
                            return nession_protocol::contracts::session::v1::SessionImageMountsResponse {
                                success: false,
                                session_instance_id: Some(current_instance.clone()),
                                observed_at: chrono::Utc::now().timestamp(),
                                completeness: nession_protocol::contracts::session::v1::SessionImageObservationCompleteness::Unavailable,
                                uses: Vec::new(),
                                error: Some(format!(
                                    "stale session instance: expected '{expected}', current '{current_instance}'"
                                )),
                                error_kind: Some(nession_protocol::contracts::session::v1::SessionImageMountErrorKind::StaleInstance),
                            };
                        }
                    }
                    let Some(image_mounts) = ctx.tmux.image_mounts() else {
                        return nession_protocol::contracts::session::v1::SessionImageMountsResponse {
                            success: false,
                            session_instance_id: Some(current_instance),
                            observed_at: chrono::Utc::now().timestamp(),
                            completeness: nession_protocol::contracts::session::v1::SessionImageObservationCompleteness::Unavailable,
                            uses: Vec::new(),
                            error: Some("Agent Session Image Mount manager is unavailable".to_string()),
                            error_kind: Some(nession_protocol::contracts::session::v1::SessionImageMountErrorKind::Unavailable),
                        };
                    };
                    image_mounts.observe_session_mounts(
                        &payload.session_name,
                        &current_instance,
                        ctx.tmux.sandbox_runtime().map(std::convert::AsRef::as_ref),
                    )
                }
                .await;
                serde_json::to_string(&make_response(ctx.id, msg_types::OK, reply))
                    .unwrap_or_default()
            }
}

impl AgentServer {
    /// Create a new agent server.
    ///
    /// `listen_address` is a `host:port` string (e.g. `"0.0.0.0:8080"`).
    /// `agent_id` is the unique identifier for this agent.
    /// Pass `None` for `tls` to run without TLS (plain WebSocket).
    /// `default_working_dir` is the working directory for new tmux sessions.
    /// `file_root` is the sandbox root for file operations.
    /// `attach_mode` controls whether to use plain PTY or control-mode tmux attach.
    /// `context` carries the values the runtime builds once and shares; see
    /// [`AgentServerContext`] for why they arrive together.
    pub fn new(
        listen_address: impl Into<String>,
        agent_id: impl Into<String>,
        tls: Option<(
            Vec<rustls::pki_types::CertificateDer<'static>>,
            rustls::pki_types::PrivateKeyDer<'static>,
        )>,
        default_working_dir: String,
        file_root: &str,
        attach_mode: AttachMode,
        context: AgentServerContext,
    ) -> Result<Self> {
        let tls_acceptor = match tls {
            Some((certs, key)) => {
                let config = tokio_rustls::rustls::ServerConfig::builder()
                    .with_no_client_auth()
                    .with_single_cert(certs, key)
                    .context("failed to build TLS config")?;
                Some(tokio_rustls::TlsAcceptor::from(Arc::new(config)))
            }
            None => None,
        };

        let (shutdown_tx, shutdown_rx) = mpsc::channel(1);

        let sandbox = crate::fs::sandbox::PathSandbox::new(file_root)
            .context("failed to create file sandbox")?;
        let file_ops = Arc::new(crate::fs::ops::FileOps::new(sandbox));

        let tmux_manager = Arc::clone(&context.tmux);
        let service = Arc::new(SessionService::new(
            Arc::clone(&tmux_manager),
            attach_mode.clone(),
        ));

        Ok(Self {
            tmux_manager,
            session_metadata: Arc::clone(&context.session_metadata),
            service,
            sessions: Arc::new(SessionRegistry::new()),
            file_ops,
            mutations: context.mutations,
            streams: crate::execution::stream_scheduler(),
            shutdown_tx,
            shutdown_rx: Some(shutdown_rx),
            tls_acceptor,
            listen_address: listen_address.into(),
            agent_id: agent_id.into(),
            default_working_dir,
            terminal_cols: context.terminal_cols,
            attach_mode,
            resize: context.resize,
            auth: context.auth,
            handshake_policy: context.handshake_policy,
            mcp: None,
            coding_agent: None,
            registry: None,
            session_created: None,
            #[cfg(unix)]
            discovery: context.discovery,
        })
    }

    /// The one filesystem view this Agent serves (`#4869`).
    ///
    /// `runtime.rs` shares this exact Arc with the central-server connection, so
    /// relayed directory navigation and the direct file browser resolve paths
    /// through one sandbox rather than two independently constructed ones.
    pub fn file_ops(&self) -> Arc<FileOps> {
        Arc::clone(&self.file_ops)
    }

    /// Attach the post-create preparation hook (`#4073`).
    ///
    /// Composed only by `runtime.rs`: the hook performs capability-owned side
    /// effects, so a test harness must opt in explicitly rather than inherit
    /// them from the production graph.
    pub fn with_session_created_hook(
        mut self,
        hook: crate::session_created::SharedSessionCreatedHook,
    ) -> Self {
        self.session_created = Some(hook);
        self
    }

    pub fn with_coding_agent(
        mut self,
        endpoint: Arc<crate::coding_agent::CodingAgentEndpoint>,
    ) -> Self {
        self.coding_agent = Some(endpoint);
        self
    }

    /// Mount the MCP endpoint on this listener (`#565`).
    ///
    /// Built here, where the Agent's one `SessionManager` and `SessionRegistry`
    /// are in scope, so the node tools reuse those services rather than opening
    /// a second path to tmux. The cluster backend reuses the Server this Agent
    /// reports to, or reports a structured "no Server" error in standalone
    /// mode.
    ///
    /// `tool_providers` is the Agent runtime's explicit Extension composition
    /// (`#3778`). The catalog validates it before this returns; an invalid
    /// contribution fails the mount.
    pub fn mount_mcp(
        &mut self,
        config: &crate::config::AgentConfig,
        agent_token: &str,
        tool_providers: Vec<Arc<dyn nession_mcp::provider::McpToolProvider>>,
    ) -> Result<()> {
        self.mcp = crate::server::mcp::build(
            crate::server::mcp::McpHost {
                config,
                agent_token,
                agent_id: &self.agent_id,
                default_working_dir: &self.default_working_dir,
                terminal_cols: self.terminal_cols,
            },
            crate::server::mcp::SessionRuntime {
                tmux: Arc::clone(&self.tmux_manager),
                sessions: Arc::clone(&self.sessions),
                service: Arc::clone(&self.service),
            },
            Arc::clone(&self.mutations),
            Arc::clone(&self.session_metadata),
            tool_providers,
            self.session_created.clone(),
        )?;
        Ok(())
    }

    /// Mount the opt-in read-only OCI Registry capability (`#4090`).
    ///
    /// Called by `runtime.rs` only when `[registry] enabled = true` and a
    /// verified cache is present. The handle's reachability projection starts
    /// empty; the Image preparation path registers authorized tags against it.
    pub fn mount_registry(&mut self, registry: Arc<crate::registry::AgentReadOnlyRegistry>) {
        self.registry = Some(registry);
    }

    /// The mounted read-only Registry handle, when enabled (`#4090`).
    pub fn registry(&self) -> Option<Arc<crate::registry::AgentReadOnlyRegistry>> {
        self.registry.clone()
    }

    /// The composed MCP catalog this Agent serves, when MCP is enabled
    /// (`#3778`). The runtime advertises its manifest on registration and
    /// executes Server-relayed contribution calls through it.
    pub fn mcp_catalog(&self) -> Option<Arc<nession_mcp::McpCatalog>> {
        self.mcp.as_ref().map(|service| service.catalog())
    }

    /// The Tool context the composed catalog's handlers receive.
    pub fn mcp_tool_context(&self) -> Option<Arc<nession_mcp::ToolContext>> {
        self.mcp.as_ref().map(|service| service.tool_context())
    }

    /// The Session runtime this listener owns (#4860): the same registry and
    /// attach service the P2P listener serves, for the central connection to
    /// reuse instead of constructing a second path to tmux.
    pub fn session_runtime(&self) -> (Arc<SessionRegistry>, Arc<SessionService>) {
        (Arc::clone(&self.sessions), Arc::clone(&self.service))
    }

    /// Start accepting connections. Returns a [`ServerHandle`] that can be
    /// used to trigger a graceful shutdown, together with the bound socket
    /// address (useful when the configured address is port 0).
    /// The server runs as a background tokio task until shutdown is signalled
    /// or the process exits.
    pub async fn start(mut self) -> Result<(ServerHandle, std::net::SocketAddr)> {
        let listener = TcpListener::bind(&self.listen_address)
            .await
            .with_context(|| format!("failed to bind {}", self.listen_address))?;

        let local_addr = listener
            .local_addr()
            .context("failed to get local address after bind")?;

        let shutdown_rx = self
            .shutdown_rx
            .take()
            .ok_or_else(|| anyhow::anyhow!("shutdown_rx taken twice"))?;
        // The pre-authentication budget (#2653). One slot per connection that
        // is still *becoming* a peer; a connection that completes its upgrade
        // gives the slot back and never takes another, so this bounds pending
        // work rather than Sessions.
        let handshake_policy = self.handshake_policy;
        // A zero bound would be a listener that admits nobody and reports no
        // error; raise it to one rather than obey it, as `QueryLane::new` does.
        // The upper clamp keeps an absurd policy from panicking inside
        // `Semaphore::new` instead of returning from `start`.
        let max_pending = handshake_policy
            .max_pending
            .clamp(1, Semaphore::MAX_PERMITS);
        let handshake_slots = Arc::new(Semaphore::new(max_pending));
        // A second, independent budget for upgraded sockets that have not
        // authenticated yet (#3439 W2). The HTTP slot above is returned at the
        // upgrade, so without this bound an unauthenticated peer could hold an
        // upgraded task and its queues for the whole auth deadline.
        let max_pending_auth = handshake_policy
            .max_pending_auth
            .clamp(1, Semaphore::MAX_PERMITS);
        let pending_auth_slots = Arc::new(Semaphore::new(max_pending_auth));
        let supervisor = ConnectionSupervisor::new();
        let handle = ServerHandle {
            shutdown_tx: self.shutdown_tx.clone(),
            handshake_slots: Arc::clone(&handshake_slots),
            closed: supervisor.closed_receiver(),
        };

        let ingress_context = AgentIngress {
            tmux: Arc::clone(&self.tmux_manager),
            service: Arc::clone(&self.service),
            sessions: Arc::clone(&self.sessions),
            file_ops: Arc::clone(&self.file_ops),
            session_metadata: Arc::clone(&self.session_metadata),
            mutations: Arc::clone(&self.mutations),
            streams: Arc::clone(&self.streams),
            default_working_dir: self.default_working_dir.clone(),
            terminal_cols: self.terminal_cols,
            listen_address: self.listen_address.clone(),
            agent_id: self.agent_id.clone(),
            attach_mode: self.attach_mode.clone(),
            resize: self.resize.clone(),
            mcp_catalog: self.mcp.as_ref().map(|mcp| mcp.catalog()),
            mcp_tool_context: self.mcp.as_ref().map(|mcp| mcp.tool_context()),
            coding_agent: self.coding_agent.clone(),
            session_created: self.session_created.clone(),
            #[cfg(unix)]
            discovery: self.discovery.clone(),
        };
        let tls_acceptor = self.tls_acceptor;
        let auth = Arc::clone(&self.auth);
        let mcp = self.mcp.clone();
        let registry = self.registry.clone();
        let handshake_policy = self.handshake_policy;
        // Used by the accept loop itself: the log line and the shutdown path's
        // backend close.
        let listen_address = self.listen_address.clone();
        let sessions = Arc::clone(&self.sessions);

        tokio::spawn(async move {
            // Even a panicking listener task reports closed rather than leaving
            // `wait_closed` waiting forever.
            let _closed = ClosedOnDrop(Arc::clone(&supervisor));
            let shutdown_rx = Mutex::new(shutdown_rx);
            // Only the *pre-authentication* phase is tracked here. A connection
            // task ends as soon as the upgrade has been answered (Axum then
            // runs the authenticated message loop in its own task), so aborting
            // this set at shutdown drops exactly the connections that never
            // became peers — and it already finished ones, whose slots are back.
            let mut connections = JoinSet::new();
            info!("Agent WebSocket server listening on {}", listen_address);

            loop {
                let shutdown_future = async {
                    let mut rx = shutdown_rx.lock().await;
                    rx.recv().await
                };
                tokio::select! {
                    accept_result = listener.accept() => {
                        match accept_result {
                            Ok((stream, addr)) => {
                                // Admission happens here, before any work is
                                // spawned. If the budget is exhausted the socket
                                // is closed and no task, future or buffer is
                                // allocated for it — the peer is indistinguishable
                                // from a listener that is not there, which is the
                                // only answer an unauthenticated caller needs.
                                let Ok(slot) =
                                    Arc::clone(&handshake_slots).try_acquire_owned()
                                else {
                                    // Debug, not info: this line fires once per
                                    // *offered* socket, so under the flood the
                                    // bound exists for it would turn the log
                                    // backend into the next bottleneck. The
                                    // timeout/refusal paths below still log at
                                    // info, which is where an actionable event
                                    // lives.
                                    debug!(
                                        %addr,
                                        pending = max_pending,
                                        "refusing a P2P connection: every handshake slot is occupied"
                                    );
                                    drop(stream);
                                    continue;
                                };
                                let state = P2pHttpState {
                                    slot: AdmissionSlot::new(slot),
                                    addr,
                                    ingress: ingress_context.clone(),
                                    tls: tls_acceptor.is_some(),
                                    auth: Arc::clone(&auth),
                                    mcp: mcp.clone(),
                                    registry: registry.clone(),
                                    deadline: handshake_policy.timeout,
                                    pending_auth: Arc::clone(&pending_auth_slots),
                                    auth_timeout: handshake_policy.auth_timeout,
                                    supervisor: Arc::clone(&supervisor),
                                };
                                let tls = tls_acceptor.clone();
                                connections.spawn(async move {
                                    if let Err(e) = Self::serve_http(stream, tls, state).await {
                                        // Downgraded from warn: random
                                        // non-WebSocket clients (health checks,
                                        // scanners) hitting the P2P port are
                                        // expected noise, not actionable alerts.
                                        info!("connection error from {}: {:#}", addr, e);
                                    }
                                });
                            }
                            Err(e) => {
                                error!("accept error: {:#}", e);
                            }
                        }
                    }
                    // Reap finished connection tasks so a long-lived listener
                    // does not accumulate one completed entry per connection.
                    Some(result) = connections.join_next(), if !connections.is_empty() => {
                        if let Err(e) = result {
                            error!("P2P connection task failed: {}", e);
                        }
                    }
                    _ = shutdown_future => {
                        info!("Agent WebSocket server shutting down");
                        // Abort in-flight connections that have not completed an
                        // upgrade and wait for them to be dropped so their
                        // admission slots are back before shutdown proceeds.
                        // These peers are unauthenticated, so there is no
                        // connection of theirs to preserve; a client that was
                        // mid-handshake simply reconnects.
                        connections.abort_all();
                        // Bounded like every other lane shutdown: an abort takes
                        // effect at the task's next poll, and a task parked in
                        // synchronous work (the credential store's lock, a
                        // blocked log write) must not hold shutdown here
                        // indefinitely.
                        let drained = tokio::time::timeout(SHUTDOWN_GRACE, async {
                            while connections.join_next().await.is_some() {}
                        })
                        .await;
                        if drained.is_err() {
                            warn!(
                                "P2P connections did not stop within {:?}; abandoning them",
                                SHUTDOWN_GRACE
                            );
                        }
                        // No handshake may be admitted past this point, and a
                        // closed budget must not read as spare capacity.
                        handshake_slots.close();
                        // Settle the upgraded connections *before* closing the
                        // backends they read from (#3439 W3): signal them,
                        // let their loops retire their peers and stop their
                        // writers within the shutdown grace, and only then
                        // close the terminal backends. The tmux Sessions
                        // persist; only this process's attached clients end.
                        supervisor.shutdown().await;
                        sessions.shutdown().await;
                        break;
                    }
                }
            }
        });

        Ok((handle, local_addr))
    }

    /// Serve one accepted socket through the Agent's Axum router.
    async fn serve_http(
        stream: tokio::net::TcpStream,
        tls_acceptor: Option<tokio_rustls::TlsAcceptor>,
        state: P2pHttpState,
    ) -> Result<()> {
        let deadline = state.deadline;
        let slot = state.slot.clone();
        let router = p2p_router(state);
        let identity = nession_runtime::metrics::MetricsIdentity::new(
            nession_runtime::metrics::RuntimeKind::AgentP2p,
            nession_runtime::metrics::PeerKind::Browser,
            if tls_acceptor.is_some() {
                nession_runtime::metrics::TransportKind::Tls
            } else {
                nession_runtime::metrics::TransportKind::Plain
            },
        );
        ingress::serve(
            move || ingress::TcpOrTls::accept(stream, tls_acceptor),
            router,
            slot,
            deadline,
            ingress::HTTP_HEADER_READ_TIMEOUT,
            Some(identity),
        )
        .await?;
        Ok(())
    }

    /// Run one authenticated P2P connection's message loop.
    ///
    /// Reached only after the upgrade handler has authorized a credential
    /// (#1013). The connection holds no pre-authentication admission slot
    /// here: that budget is for becoming a peer, not for being one.
    async fn serve_connection(
        ws: AxumWebSocket,
        auth: Arc<P2pAuth>,
        addr: SocketAddr,
        context: AgentIngress,
        pending_auth: tokio::sync::OwnedSemaphorePermit,
        options: ConnectionOptions,
    ) -> Result<()> {
        let ConnectionOptions {
            auth_timeout,
            tls,
            shutdown,
        } = options;
        let (ws_sink, ws_stream) = ws.split();

        // The outbound path: a bounded queue with a policy per lane, and one
        // writer task that owns the socket (`#961-E`). Every lane's task — and
        // the reader — holds a handle to it and says which *class* of message it
        // is sending, because the classes do not share a failure mode; see
        // `server::outbound`.
        let identity = nession_runtime::metrics::MetricsIdentity::new(
            nession_runtime::metrics::RuntimeKind::AgentP2p,
            nession_runtime::metrics::PeerKind::Browser,
            if tls {
                nession_runtime::metrics::TransportKind::Tls
            } else {
                nession_runtime::metrics::TransportKind::Plain
            },
        );
        let (outbound, outbound_rx) = P2pOutbound::new();
        outbound.set_identity(identity);
        let mut writer = tokio::spawn(outbound::run_writer(ws_sink, outbound_rx, outbound.clone()));

        // Both attach modes share the Agent-owned Session map.
        // Per-connection client ID (set during CLIENT_AUTH handshake)
        let client_id: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));

        let AgentIngress {
            tmux,
            service,
            sessions,
            file_ops,
            session_metadata,
            mutations,
            streams,
            default_working_dir,
            terminal_cols,
            listen_address,
            agent_id,
            attach_mode,
            resize,
            mcp_catalog,
            mcp_tool_context,
            coding_agent,
            session_created,
            #[cfg(unix)]
            discovery,
        } = context;

        // Everything a frame of this connection needs, owned once and shared by
        // reference: one `Arc` clone per frame rather than a copy of the ten
        // things a handler reads.
        let connection = Arc::new(Connection {
            tmux,
            service,
            sessions,
            client_id,
            peer_token: Arc::new(()),
            outbound,
            default_working_dir,
            terminal_cols,
            file_ops,
            session_metadata,
            listen_address,
            agent_id,
            attach_mode,
            resize,
            addr,
            auth,
            authority: Arc::new(StdMutex::new(None)),
            mcp_catalog,
            mcp_tool_context,
            coding_agent,
            session_created,
            #[cfg(unix)]
            discovery,
        });

        // The loop owns the connection; keep the outbound handle so the writer
        // can be told to stop after the reader ends.
        let outbound = connection.outbound.clone();
        let result = Self::run_message_loop(
            ws_stream,
            connection,
            ProcessLanes { mutations, streams },
            identity,
            Some(pending_auth),
            auth_timeout,
            shutdown,
        )
        .await;

        // The connection is over, so the writer goes with it — stopping it
        // first lets a frame it already holds reach the socket, and the grace
        // is the ceiling for a peer that stopped reading. Only a writer still
        // parked after the grace is aborted; either way it is joined, so the
        // callers above can treat this connection as settled.
        outbound.close();
        if tokio::time::timeout(SHUTDOWN_GRACE, &mut writer)
            .await
            .is_err()
        {
            writer.abort();
            let _ = writer.await;
        }

        result
    }

    /// The next frame, or `None` when this connection is over.
    ///
    /// Two things end a reader: the peer's stream ending (or failing), and the
    /// outbound path being closed. The second used to be invisible here — the
    /// reader waited on a socket that the writer, parked in a write the peer
    /// was not reading, could not close (#2179). Racing the two is what makes
    /// `close()` a connection verdict rather than a queue flag: returning lets
    /// `serve` abort the writer, and aborting it cancels the parked write and
    /// drops the socket, so the peer sees an end instead of a half-open
    /// connection that delivers nothing and says nothing.
    ///
    /// Generic over the stream so the race can be tested with one that never
    /// yields — the case a live socket cannot be made to produce on demand.
    async fn next_frame_or_closed<S>(
        stream: &mut S,
        outbound: &P2pOutbound,
        shutdown: &mut watch::Receiver<bool>,
    ) -> Option<Result<WsFrame, nession_runtime::ingress::WsTransportError>>
    where
        S: futures_util::Stream<Item = Result<WsFrame, nession_runtime::ingress::WsTransportError>>
            + Unpin,
    {
        tokio::select! {
            _ = outbound.wait_closed() => None,
            // Listener shutdown is the third way a read ends (#3439 W3): the
            // connection's own loop then runs its normal cleanup, so the peer
            // is retired and the writer stopped before the listener closes
            // the backends.
            _ = shutdown.changed() => None,
            frame = stream.next() => frame,
        }
    }

    /// Drain incoming WebSocket frames and dispatch them (`#961-D`).
    ///
    /// The reader's job is now **routing and nothing else**. It parses the
    /// envelope, answers the frames that have to be answered here, and hands
    /// every other frame to a lane — it never awaits a business handler, which
    /// is what makes a parked file read invisible to the rest of the
    /// connection.
    ///
    /// What still runs here runs here for a reason:
    ///
    /// * a **control** wire, because `control.ping` is the peer asking whether
    ///   this connection is alive, and answering it from behind a queue would
    ///   answer a different question;
    /// * an [`ExecutionPolicy::Ordered`] frame, once the lanes have drained —
    ///   see that variant for why the barrier is what keeps an identity
    ///   transition ahead of the operations that depend on it;
    /// * WebSocket's own ping, which belongs to the transport.
    async fn run_message_loop(
        mut ws_stream: futures_util::stream::SplitStream<AxumWebSocket>,
        connection: Arc<Connection>,
        lanes_spec: ProcessLanes,
        identity: nession_runtime::metrics::MetricsIdentity,
        mut pending_auth: Option<tokio::sync::OwnedSemaphorePermit>,
        auth_timeout: Duration,
        mut shutdown: watch::Receiver<bool>,
    ) -> Result<()> {
        // One absolute deadline for the first successful `client.auth`
        // (#3439 W2). It is deliberately not re-armed below: a Ping, malformed
        // JSON, a refused authentication or a business frame must not extend
        // the unauthenticated window.
        let auth_deadline = tokio::time::Instant::now() + auth_timeout;
        let addr = connection.addr;
        // The lanes this connection reads into, and the only thing that admits
        // to them. The query lane is this connection's own — it is admission,
        // and what it protects is this connection's progress — while the key
        // lane is the agent's, shared with every other connection that mutates
        // the same tmux sessions and the same file sandbox. What stays private
        // to this connection is its *bound* on mutations in flight, which is
        // what makes the number of resources one peer can be ahead of a number
        // (see `server::execution`). Both are dropped with the loop, which is
        // what ends this connection's share of them.
        let mut lanes = ExecutionLanes::shared(
            crate::server::execution::DEFAULT_QUERY_CONCURRENCY,
            lanes_spec.mutations,
            DEFAULT_MUTATIONS_IN_FLIGHT,
            crate::server::execution::LANE_LABEL,
        )
        .with_stream_lane(
            lanes_spec.streams,
            crate::execution::DEFAULT_STREAM_IN_FLIGHT,
            crate::execution::STREAM_LANE_LABEL,
        )
        .with_metrics_identity(identity);

        loop {
            // The pending-auth budget is returned the moment this connection
            // proves the token; it is held until then, and on every exit the
            // permit drops with `pending_auth`.
            if connection.is_authenticated() {
                pending_auth.take();
            }
            // Before authentication the connection has one job, and a peer that
            // never sends `client.auth` must not hold a socket indefinitely.
            // The deadline is absolute (see above): each read waits only for
            // what is left of it. Once authenticated this is the ordinary read.
            let next = if connection.is_authenticated() {
                Self::next_frame_or_closed(&mut ws_stream, &connection.outbound, &mut shutdown)
                    .await
            } else {
                match tokio::time::timeout_at(
                    auth_deadline,
                    Self::next_frame_or_closed(&mut ws_stream, &connection.outbound, &mut shutdown),
                )
                .await
                {
                    Ok(next) => next,
                    Err(_) => {
                        warn!(
                            addr = %addr,
                            "closing a peer-to-peer connection that did not authenticate before its absolute deadline"
                        );
                        break;
                    }
                }
            };
            let msg = match next {
                Some(Ok(m)) => m,
                Some(Err(e)) => {
                    warn!("WebSocket read error from {}: {:#}", addr, e);
                    break;
                }
                None => {
                    if connection.outbound.is_closed() {
                        info!("Outbound path closed for {}; ending the connection", addr);
                    }
                    break;
                }
            };

            match msg {
                WsFrame::Text(text) => {
                    let frame = match Frame::parse(&text, Arc::clone(&connection)) {
                        Ok(frame) => frame,
                        Err(reply) => {
                            // A frame that is not JSON has no `id` to echo, so
                            // the error names `unknown` — there is nothing
                            // better to say, and it is what this path said when
                            // it was part of `handle_request`.
                            if !write_frame(&connection, Some(reply)).await {
                                break;
                            }
                            continue;
                        }
                    };

                    match frame.route() {
                        Routed::Answer(reply) => {
                            if !write_frame(&connection, Some(reply)).await {
                                break;
                            }
                        }
                        Routed::Authenticated { reply, context } => {
                            {
                                let mut client_id = connection.client_id.lock().await;
                                *client_id = Some(context.client_id.clone());
                            }
                            if let Ok(mut authority) = connection.authority.lock() {
                                *authority = Some(context);
                            }
                            if !write_frame(&connection, Some(reply)).await {
                                break;
                            }
                        }
                        Routed::Reject(reply) => {
                            // Deliver the refusal, then keep the socket until the
                            // peer authenticates or the deadline closes it. A
                            // refused frame must not cost the peer the reply that
                            // says why, and an unauthenticated connection holds
                            // no authority in the meantime.
                            let _ = write_frame(&connection, Some(reply)).await;
                        }
                        // A control wire with nothing to answer: handled, and
                        // deliberately silent.
                        Routed::Silent => {}
                        Routed::Notification => {
                            if !frame.handle_notification().await {
                                break;
                            }
                        }
                        Routed::Operation => {
                            // The lane is a property of the unit, declared
                            // beside it in `p2p_routes!`. A wire this socket
                            // does not serve has no declaration to read, and
                            // the honest default for a message whose semantics
                            // belong to someone else is the one that does not
                            // reorder it.
                            let policy = p2p_policy(&frame.msg_type, &frame.payload)
                                .unwrap_or_else(|| {
                                    if frame.connection.coding_agent.is_some()
                                        && nession_coding_agent::protocol::serves(&frame.msg_type)
                                    {
                                        // The Endpoint enters the same process-owned Session
                                        // mutation lane as MCP and the central connection.
                                        Query
                                    } else {
                                        Inline
                                    }
                                });
                            match policy {
                                Ordered => {
                                    lanes.drain().await;
                                    if !frame.serve().await {
                                        break;
                                    }
                                }
                                Inline => {
                                    if !frame.serve().await {
                                        break;
                                    }
                                }
                                Query => {
                                    let frame_id = frame.id.clone();
                                    let frame_connection = Arc::clone(&frame.connection);
                                    match lanes.try_query(lane_work(frame)) {
                                        Ok(()) => {}
                                        Err(AdmitError::Saturated) => {
                                            let Ok(reply) = serde_json::to_string(&make_error(
                                                &frame_id,
                                                "overloaded",
                                                "the connection is at its execution bound; retry after in-flight work completes",
                                            )) else {
                                                break;
                                            };
                                            if !write_frame(&frame_connection, Some(reply)).await {
                                                break;
                                            }
                                        }
                                        Err(AdmitError::Closed) => break,
                                    }
                                }
                                Key(key) => {
                                    let frame_id = frame.id.clone();
                                    let frame_connection = Arc::clone(&frame.connection);
                                    match lanes.try_key(key, lane_work(frame)).await {
                                        Ok(()) => {}
                                        Err(AdmitError::Saturated) => {
                                            let Ok(reply) = serde_json::to_string(&make_error(
                                                &frame_id,
                                                "overloaded",
                                                "the connection is at its execution bound; retry after in-flight work completes",
                                            )) else {
                                                break;
                                            };
                                            if !write_frame(&frame_connection, Some(reply)).await {
                                                break;
                                            }
                                        }
                                        Err(AdmitError::Closed) => break,
                                    }
                                }
                                Stream(key) => {
                                    let frame_id = frame.id.clone();
                                    let frame_connection = Arc::clone(&frame.connection);
                                    match lanes.try_stream_key(key, lane_work(frame)).await {
                                        Ok(()) => {}
                                        Err(AdmitError::Saturated) => {
                                            let Ok(reply) = serde_json::to_string(&make_error(
                                                &frame_id,
                                                "overloaded",
                                                "the connection is at its stream execution bound; retry after in-flight stream work completes",
                                            )) else {
                                                break;
                                            };
                                            if !write_frame(&frame_connection, Some(reply)).await {
                                                break;
                                            }
                                        }
                                        Err(AdmitError::Closed) => break,
                                    }
                                }
                            }
                        }
                    }
                }
                WsFrame::Close(_) => {
                    info!("Client {} sent close frame", addr);
                    break;
                }
                WsFrame::Ping(data) => {
                    // A pong rides the state lane, which is allowed to drop it:
                    // the peer's next ping restates the question, and a
                    // connection that cannot take a pong has nothing left for
                    // the pong to keep alive.
                    let _ = connection.outbound.try_send_state(WsFrame::Pong(data));
                }
                // Pong, Binary, and Frame are ignored.
                _ => {}
            }
        }

        // End the lanes before the sessions. Work still running would write to
        // a backend that is about to be closed and to a socket that is closing,
        // and it belongs to a peer that is gone — see
        // `ExecutionLanes::shutdown` for why ending is the policy rather than
        // waiting.
        lanes.shutdown(SHUTDOWN_GRACE).await;

        // What this connection's bounds ever did, read by something that is not
        // a test — `#961`'s "metrics/logging can observe queue saturation,
        // in-flight count, per-key queue depth". The lane's own saturation
        // events say *when* a bound was reached and which key reached it; this
        // says how far the connection ever got.
        {
            let (queries, keys) = lanes.snapshot().await;
            debug!(
                "peer-to-peer connection closed — lanes: {} (the mutation half is the \
                 agent's shared scheduler, which this connection dispatched into); its \
                 own mutation admissions waited {} time(s)",
                nession_runtime::lane::summary(&queries, &keys),
                lanes.admission_waits().await
            );
        }
        debug!(
            "peer-to-peer connection closed — outbound: {:?}",
            connection.outbound.snapshot()
        );

        // Retire only this physical connection's peers, not other browser
        // clients of the same Session. Pointer identity avoids an old socket
        // deleting its successor when both use the same stable client_id.
        let drained = connection
            .sessions
            .retire_connection(&connection.peer_token)
            .await;
        for (name, session) in drained {
            if let Err(e) = crate::session::terminal::runtime::close(&session.backend).await {
                warn!("Error closing session {}: {:#}", name, e);
            }
        }

        // Detach is environment-neutral (#170): the Session's binding is not a
        // property of any client, so there is nothing to clean up here.

        info!("Client {} disconnected", addr);
        Ok(())
    }

    /// Build a TLS acceptor from PEM file paths. Returns `None` if both
    /// paths are `None`. Errors if only one is set or the files cannot be
    /// parsed.
    pub fn load_tls(
        cert_path: Option<&str>,
        key_path: Option<&str>,
    ) -> Result<
        Option<(
            Vec<rustls::pki_types::CertificateDer<'static>>,
            rustls::pki_types::PrivateKeyDer<'static>,
        )>,
    > {
        match (cert_path, key_path) {
            (Some(cert_path), Some(key_path)) => {
                let cert_file =
                    std::fs::File::open(cert_path).context("failed to open TLS cert file")?;
                let key_file =
                    std::fs::File::open(key_path).context("failed to open TLS key file")?;

                let mut cert_reader = std::io::BufReader::new(cert_file);
                let mut key_reader = std::io::BufReader::new(key_file);

                let certs: Vec<rustls::pki_types::CertificateDer<'static>> =
                    rustls_pemfile::certs(&mut cert_reader)
                        .collect::<Result<_, _>>()
                        .context("failed to parse TLS certificates")?;

                let key = rustls::pki_types::PrivateKeyDer::Pkcs8(
                    rustls_pemfile::pkcs8_private_keys(&mut key_reader)
                        .next()
                        .context("no PKCS8 private key found")?
                        .context("failed to parse TLS private key")?,
                );

                Ok(Some((certs, key)))
            }
            (None, None) => Ok(None),
            _ => anyhow::bail!("both cert_path and key_path must be set (or both unset)"),
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {

    /// #4503: the real-time business wires declare the reserved Stream domain
    /// beside the unit; ordinary session mutations stay on the shared lane.
    #[test]
    fn terminal_realtime_wires_declare_the_reserved_stream_policy() {
        let payload = serde_json::json!({ "session_name": "s" });
        for wire in [
            msg_types::TERMINAL_INPUT,
            msg_types::TERMINAL_RESIZE,
            msg_types::TERMINAL_OUTPUT_APPLIED,
            msg_types::CLIENT_ATTACH,
            msg_types::CLIENT_DETACH,
            msg_types::TERMINAL_STREAM_RESUME,
        ] {
            match p2p_policy(wire, &payload) {
                Some(crate::server::execution::ExecutionPolicy::Stream(key)) => {
                    assert_eq!(key, crate::execution::ResourceKey::Session("s".to_string()));
                }
                other => panic!("{wire} did not declare the reserved Stream policy: {other:?}"),
            }
        }
        assert!(matches!(
            p2p_policy("agent.session.create", &serde_json::json!({ "name": "s" })),
            Some(crate::server::execution::ExecutionPolicy::Key(_))
        ));
    }
    use super::*;
    use crate::server::output_ack::{OutputAckBinding, OutputAckVerdict, SubscriberOutputAck};
    use crate::session::terminal::runtime::{
        accept_output_ack, accept_output_progress, atomic_output_prefix,
        build_terminal_resume_response, fan_out, fan_out_peers, fan_out_recorded_resize,
        new_output_ack, subscribe_at_stream_cut, AttachedSession, SessionPeer,
        SUBSCRIBER_QUEUE_BYTES, SUBSCRIBER_QUEUE_SLOTS,
    };
    use crate::session::terminal::state as session_terminal;

    #[test]
    fn output_ack_requires_exact_attached_socket_and_current_subscription() {
        let old_socket = Arc::new(());
        let new_socket = Arc::new(());
        let (outbound, _) = P2pOutbound::new();
        let (tx, _) = mpsc::channel(SUBSCRIBER_QUEUE_SLOTS);
        let mut peers = vec![SessionPeer {
            client_id: "observer".to_string(),
            subscription_id: None,
            peer_token: Arc::clone(&new_socket),
            output_ack: SubscriberOutputAck::new(OutputAckBinding {
                subscriber_generation: 88,
                stream_epoch: 9,
            })
            .unwrap(),
            outbound,
            output_tx: Some(tx),
            issued_flow: Arc::new(StdMutex::new(SubscriberIssuedFlow::new())),
            queued_bytes: Arc::new(AtomicUsize::new(0)),
            detached_for_not_draining: Arc::new(AtomicBool::new(false)),
        }];
        let mut payload = TerminalOutputAppliedPayload {
            session_name: "demo".into(),
            subscriber_generation: 88,
            stream_epoch: 9,
            renderer_generation: 7,
            applied_through: 2,
        };
        assert_eq!(
            accept_output_ack(&mut peers, "observer", &old_socket, &payload, 3),
            Err("not_current_subscriber"),
        );
        assert_eq!(
            accept_output_ack(&mut peers, "other", &new_socket, &payload, 3),
            Err("not_current_subscriber"),
        );
        assert_eq!(peers[0].output_ack.applied_through(), 0);
        payload.subscriber_generation = 87;
        assert_eq!(
            accept_output_ack(&mut peers, "observer", &new_socket, &payload, 3),
            Err("invalid_output_ack"),
        );
        payload.subscriber_generation = 88;
        payload.stream_epoch = 10;
        assert_eq!(
            accept_output_ack(&mut peers, "observer", &new_socket, &payload, 3),
            Err("invalid_output_ack"),
        );
        payload.stream_epoch = 9;
        payload.renderer_generation = 0;
        assert_eq!(
            accept_output_ack(&mut peers, "observer", &new_socket, &payload, 3),
            Err("invalid_renderer_generation"),
        );
        payload.renderer_generation = 7;
        payload.applied_through = 4;
        assert_eq!(
            accept_output_ack(&mut peers, "observer", &new_socket, &payload, 3),
            Err("invalid_output_ack"),
        );
        assert_eq!(peers[0].output_ack.applied_through(), 0);
        payload.applied_through = 2;
        assert_eq!(
            accept_output_ack(&mut peers, "observer", &new_socket, &payload, 3),
            Ok(OutputAckVerdict::Advanced {
                previous: 0,
                applied_through: 2
            }),
        );
        assert_eq!(
            accept_output_ack(&mut peers, "observer", &new_socket, &payload, 3),
            Ok(OutputAckVerdict::Duplicate),
        );
        // A renderer remount must obtain a fresh subscriber generation;
        // its old socket/stream alone is not authority for the new renderer.
        payload.renderer_generation = 8;
        payload.applied_through = 3;
        assert_eq!(
            accept_output_ack(&mut peers, "observer", &new_socket, &payload, 3),
            Err("invalid_output_ack"),
        );
        assert_eq!(peers[0].output_ack.applied_through(), 2);
        payload.renderer_generation = 7;
        payload.applied_through = 1;
        assert_eq!(
            accept_output_ack(&mut peers, "observer", &new_socket, &payload, 3),
            Err("invalid_output_ack"),
        );
        assert_eq!(peers[0].output_ack.applied_through(), 2);

        // First advancing authenticated parser ACK opts into bounded credit
        // at a conservative last-issued cut; it does NOT retro-credit bytes
        // emitted before that ACK. The following output must actually be
        // issued to this subscriber before another ACK can release it.
        {
            let mut issued = peers[0].issued_flow.lock().unwrap();
            issued.issue(9, 1, 8).unwrap();
            issued.issue(9, 2, 0).unwrap();
            issued.issue(9, 3, 4).unwrap();
        }
        payload.applied_through = 3;
        assert_eq!(
            accept_output_ack(&mut peers, "observer", &new_socket, &payload, 5),
            Ok(OutputAckVerdict::Advanced {
                previous: 2,
                applied_through: 3
            })
        );
        {
            let mut issued = peers[0].issued_flow.lock().unwrap();
            assert!(issued.credit_enabled());
            assert_eq!(issued.outstanding_bytes(), 0);
            issued.issue(9, 4, 9).unwrap();
            assert_eq!(issued.outstanding_bytes(), 9);
        }
        payload.applied_through = 5;
        assert_eq!(
            accept_output_ack(&mut peers, "observer", &new_socket, &payload, 5),
            Err("invalid_issued_credit_ack")
        );
        assert_eq!(peers[0].output_ack.applied_through(), 3);
        assert_eq!(peers[0].issued_flow.lock().unwrap().outstanding_bytes(), 9);
        payload.applied_through = 4;
        assert_eq!(
            accept_output_ack(&mut peers, "observer", &new_socket, &payload, 5),
            Ok(OutputAckVerdict::Advanced {
                previous: 3,
                applied_through: 4
            })
        );
        assert_eq!(peers[0].issued_flow.lock().unwrap().outstanding_bytes(), 0);
    }

    fn progress_peer(generation: u64, epoch: u64, base: u64) -> (SessionPeer, Arc<()>) {
        let socket = Arc::new(());
        let (outbound, _) = P2pOutbound::new();
        let (tx, _) = mpsc::channel(SUBSCRIBER_QUEUE_SLOTS);
        (
            SessionPeer {
                client_id: "observer".to_string(),
                subscription_id: None,
                peer_token: Arc::clone(&socket),
                output_ack: SubscriberOutputAck::new(OutputAckBinding {
                    subscriber_generation: generation,
                    stream_epoch: epoch,
                })
                .unwrap(),
                outbound,
                output_tx: Some(tx),
                issued_flow: Arc::new(StdMutex::new(SubscriberIssuedFlow::new_with_base(base))),
                queued_bytes: Arc::new(AtomicUsize::new(0)),
                detached_for_not_draining: Arc::new(AtomicBool::new(false)),
            },
            socket,
        )
    }

    #[test]
    fn progress_is_response_less_and_only_an_actionable_current_inconsistency_opens_one_episode() {
        let (peer, socket) = progress_peer(88, 9, 3);
        let mut peers = vec![peer];
        let payload = |subscriber_generation: u64, stream_epoch: u64, renderer: u64, applied| {
            TerminalOutputProgressPayload {
                session_name: "demo".into(),
                subscriber_generation,
                stream_epoch,
                renderer_generation: renderer,
                applied_through: applied,
            }
        };
        let report = |peers: &mut Vec<SessionPeer>, p: &TerminalOutputProgressPayload| {
            accept_output_progress(peers, "observer", &socket, p, 10, 1)
        };

        // A claim beyond what this subscriber was actually issued is the one
        // actionable inconsistency. It is not committed and it opens exactly
        // one episode; the repeated report is silent.
        let ahead = report(&mut peers, &payload(88, 9, 7, 4)).unwrap();
        assert_eq!(ahead.verdict, OutputAckVerdict::BeyondIssuedHead);
        let notice = ahead
            .notice
            .expect("the first ahead report asks for reconcile");
        assert_eq!(
            notice.payload.reason,
            TerminalReconcileReason::ProgressAheadOfIssued
        );
        assert_eq!(notice.payload.action, TerminalReconcileAction::Resume);
        assert_eq!(notice.payload.subscriber_generation, 88);
        assert_eq!(notice.payload.stream_epoch, 9);
        assert_eq!(notice.payload.head_seq, 10);
        assert_eq!(notice.payload.first_available_seq, Some(1));
        assert_eq!(peers[0].output_ack.applied_through(), 0);
        let repeated = report(&mut peers, &payload(88, 9, 7, 4)).unwrap();
        assert!(
            repeated.notice.is_none(),
            "one notice per unresolved episode"
        );

        // An old subscription generation is ignored, never challenged.
        let stale = report(&mut peers, &payload(87, 9, 7, 4)).unwrap();
        assert_eq!(stale.verdict, OutputAckVerdict::StaleSubscriber);
        assert!(stale.notice.is_none());
        assert_eq!(
            peers[0].output_ack.reconcile_episode(),
            Some(TerminalReconcileReason::ProgressAheadOfIssued),
            "a stale report must not disturb the current episode"
        );

        // Once the events are actually issued, a corrected report advances and
        // clears the episode.
        {
            let mut issued = peers[0].issued_flow.lock().unwrap();
            issued.issue(9, 4, 4).unwrap();
            issued.issue(9, 5, 4).unwrap();
        }
        let corrected = report(&mut peers, &payload(88, 9, 7, 4)).unwrap();
        assert!(matches!(
            corrected.verdict,
            OutputAckVerdict::Advanced { .. }
        ));
        assert!(corrected.notice.is_none());
        assert_eq!(peers[0].output_ack.reconcile_episode(), None);

        // A different epoch for the current subscription requires a fresh
        // binding, and is actionable once.
        let epoch = report(&mut peers, &payload(88, 10, 7, 4)).unwrap();
        assert_eq!(epoch.verdict, OutputAckVerdict::StaleEpoch);
        assert_eq!(
            epoch
                .notice
                .expect("epoch mismatch is actionable")
                .payload
                .reason,
            TerminalReconcileReason::EpochIncompatible
        );
        // Recover the episode by advancing within the binding.
        assert!(matches!(
            report(&mut peers, &payload(88, 9, 7, 5)).unwrap().verdict,
            OutputAckVerdict::Advanced { .. }
        ));
        assert_eq!(peers[0].output_ack.reconcile_episode(), None);

        // A renderer that is not the pinned one needs a fresh binding.
        let renderer = report(&mut peers, &payload(88, 9, 8, 5)).unwrap();
        assert_eq!(renderer.verdict, OutputAckVerdict::StaleRenderer);
        assert_eq!(
            renderer
                .notice
                .expect("renderer mismatch is actionable")
                .payload
                .reason,
            TerminalReconcileReason::RendererReplaced
        );

        // Invalid wire identity fails closed: no credit, no notice, no reply.
        assert_eq!(
            report(&mut peers, &payload(88, 9, 0, 5)).unwrap_err(),
            "invalid_renderer_generation"
        );
        assert_eq!(
            report(&mut peers, &payload(99, 9, 8, 5)).unwrap().verdict,
            OutputAckVerdict::StaleSubscriber
        );
    }

    #[test]
    fn progress_credit_is_per_subscriber_and_one_peer_cannot_contaminate_another() {
        let (a, a_socket) = progress_peer(88, 9, 3);
        let (b, b_socket) = progress_peer(89, 9, 3);
        let mut peers = vec![a, b];
        for peer in &peers {
            peer.issued_flow.lock().unwrap().issue(9, 4, 4).unwrap();
        }
        let payload = |generation: u64, applied| TerminalOutputProgressPayload {
            session_name: "demo".into(),
            subscriber_generation: generation,
            stream_epoch: 9,
            renderer_generation: 7,
            applied_through: applied,
        };

        // B's ahead claim is B's episode. A's cursor and episode are untouched.
        let ahead_b =
            accept_output_progress(&mut peers, "observer", &b_socket, &payload(89, 5), 10, 1)
                .unwrap();
        assert_eq!(ahead_b.verdict, OutputAckVerdict::BeyondIssuedHead);
        assert_eq!(
            ahead_b
                .notice
                .expect("B's claim opens its own episode")
                .payload
                .subscriber_generation,
            89
        );
        assert_eq!(peers[0].output_ack.applied_through(), 0);
        assert_eq!(peers[0].output_ack.reconcile_episode(), None);
        assert_eq!(
            peers[1].output_ack.reconcile_episode(),
            Some(TerminalReconcileReason::ProgressAheadOfIssued)
        );

        // A's valid contiguous prefix advances only A.
        let advanced_a =
            accept_output_progress(&mut peers, "observer", &a_socket, &payload(88, 4), 10, 1)
                .unwrap();
        assert!(matches!(
            advanced_a.verdict,
            OutputAckVerdict::Advanced { .. }
        ));
        assert!(advanced_a.notice.is_none());
        assert_eq!(peers[0].output_ack.applied_through(), 4);
        assert_eq!(peers[1].output_ack.applied_through(), 0);
        assert_eq!(
            peers[1].output_ack.reconcile_episode(),
            Some(TerminalReconcileReason::ProgressAheadOfIssued),
            "A's progress does not resolve B's episode"
        );
    }

    /// #2877 SC-06: measured baseline/candidate under one bounded scripted
    /// workload.
    ///
    /// Candidate: two notification-mode subscribers (one healthy, one slow).
    /// Baseline: the v1 `agent.terminal.output.applied` operation on a third
    /// subscriber, whose accepted reports are exactly the frames the handler
    /// answers `ok`. The burst is 256 ordered 4 KiB events plus one 256 KiB
    /// high-output event; the quiet tail is a duplicate report after the last
    /// event. The slow subscriber opts into credit after its first event and
    /// then never acknowledges, so its outstanding credit peaks while the
    /// healthy one keeps draining. Every count is real ledger state, not a
    /// fake-timer estimate.
    #[test]
    fn sc06_bounded_workload_measures_zero_progress_replies_and_per_subscriber_credit_peaks() {
        const EPOCH: u64 = 41;
        const BURST_EVENTS: u64 = 256;
        const EVENT_BYTES: usize = 4096;
        const HIGH_OUTPUT_BYTES: usize = 256 * 1024;
        const ACK_EVERY: u64 = 16;
        const CREDIT_CAP_BYTES: usize = 2 * 1024 * 1024;

        let (fast, fast_socket) = progress_peer(88, EPOCH, 0);
        let (slow, slow_socket) = progress_peer(89, EPOCH, 0);
        let (v1, v1_socket) = progress_peer(90, EPOCH, 0);
        let mut peers = vec![fast, slow, v1];

        let progress =
            |generation: u64, renderer: u64, applied: u64| TerminalOutputProgressPayload {
                session_name: "sc06".into(),
                subscriber_generation: generation,
                stream_epoch: EPOCH,
                renderer_generation: renderer,
                applied_through: applied,
            };
        let v1_report = |renderer: u64, applied: u64| TerminalOutputAppliedPayload {
            session_name: "sc06".into(),
            subscriber_generation: 90,
            stream_epoch: EPOCH,
            renderer_generation: renderer,
            applied_through: applied,
        };

        let mut fast_peak = 0usize;
        let mut slow_peak = 0usize;
        let mut v1_peak = 0usize;
        let mut progress_reports = 0usize;
        let mut v1_replies = 0usize;
        let mut progress_notices = 0usize;
        let mut missed_events = 0usize;
        let mut cap_violations = 0usize;
        let events = BURST_EVENTS + 1;

        for seq in 1..=events {
            let bytes = if seq == events {
                HIGH_OUTPUT_BYTES
            } else {
                EVENT_BYTES
            };
            for peer in peers.iter() {
                if peer
                    .issued_flow
                    .lock()
                    .unwrap()
                    .issue(EPOCH, seq, bytes)
                    .is_err()
                {
                    cap_violations += 1;
                    missed_events += 1;
                }
            }
            for (index, generation) in [(0usize, 88u64), (1, 89), (2, 90)] {
                let outstanding = peers[index].issued_flow.lock().unwrap().outstanding_bytes();
                match generation {
                    88 => fast_peak = fast_peak.max(outstanding),
                    89 => slow_peak = slow_peak.max(outstanding),
                    _ => v1_peak = v1_peak.max(outstanding),
                }
            }

            // The slow subscriber opts into credit on its first event, then
            // stops acknowledging: its credit is the pressure fixture.
            if seq == 1 {
                let outcome = accept_output_progress(
                    &mut peers,
                    "observer",
                    &slow_socket,
                    &progress(89, 7, 1),
                    events + 1,
                    1,
                )
                .unwrap();
                assert!(matches!(outcome.verdict, OutputAckVerdict::Advanced { .. }));
                assert!(outcome.notice.is_none());
                progress_reports += 1;
            }

            // The healthy notification-mode subscriber and the v1 baseline
            // acknowledge the same prefix cadence.
            if seq % ACK_EVERY == 0 || seq == events {
                let notification = accept_output_progress(
                    &mut peers,
                    "observer",
                    &fast_socket,
                    &progress(88, 8, seq),
                    events + 1,
                    1,
                )
                .unwrap();
                assert!(matches!(
                    notification.verdict,
                    OutputAckVerdict::Advanced { .. }
                ));
                assert!(notification.notice.is_none());
                progress_reports += 1;

                let operation =
                    accept_output_ack(&mut peers, "observer", &v1_socket, &v1_report(9, seq), seq)
                        .unwrap();
                assert!(matches!(operation, OutputAckVerdict::Advanced { .. }));
                v1_replies += 1;
            }
        }

        // Quiet tail: no new event, the same frontier is a duplicate and is
        // silent in the notification mode. The v1 operation would still be
        // answered; that is the frame-count difference the SC reports.
        let quiet = accept_output_progress(
            &mut peers,
            "observer",
            &fast_socket,
            &progress(88, 8, events),
            events + 1,
            1,
        )
        .unwrap();
        assert_eq!(quiet.verdict, OutputAckVerdict::Duplicate);
        assert!(quiet.notice.is_none());

        // The slow subscriber's unacknowledged burst proves an actionable
        // inconsistency: exactly one episode, then silence for the repeat.
        let ahead = accept_output_progress(
            &mut peers,
            "observer",
            &slow_socket,
            &progress(89, 7, events + 1),
            events + 1,
            1,
        )
        .unwrap();
        assert_eq!(ahead.verdict, OutputAckVerdict::BeyondIssuedHead);
        if ahead.notice.is_some() {
            progress_notices += 1;
        }
        let repeated = accept_output_progress(
            &mut peers,
            "observer",
            &slow_socket,
            &progress(89, 7, events + 1),
            events + 1,
            1,
        )
        .unwrap();
        assert!(repeated.notice.is_none(), "one notice per episode");

        assert_eq!(
            missed_events, 0,
            "every scripted event was issued to every subscriber"
        );
        assert_eq!(
            cap_violations, 0,
            "the bounded workload stayed inside the credit window"
        );
        assert!(progress_reports > 0, "the candidate path was exercised");
        assert!(
            v1_replies > 0,
            "the v1 baseline produces answered operations"
        );
        assert_eq!(
            progress_notices, 1,
            "one coalesced reconcile notice for the episode"
        );
        assert!(
            fast_peak > 0 && fast_peak < CREDIT_CAP_BYTES,
            "healthy subscriber credit peak {fast_peak} stays inside the cap"
        );
        assert!(
            slow_peak > fast_peak && slow_peak < CREDIT_CAP_BYTES,
            "slow subscriber credit peak {slow_peak} is larger but bounded"
        );
        assert_eq!(
            peers[0].issued_flow.lock().unwrap().outstanding_bytes(),
            0,
            "the healthy subscriber drained every issued byte"
        );
        assert!(
            peers[1].issued_flow.lock().unwrap().credit_enabled(),
            "the slow subscriber's pressure is measured by a real ledger"
        );

        // The Case parses this line; keep it one line and stable.
        println!(
            "#2877 SC-06 measured: progress_reports={progress_reports} \
             progress_response_frames=0 v1_operation_replies={v1_replies} \
             reconcile_notices={progress_notices} fast_credit_peak_bytes={fast_peak} \
             slow_credit_peak_bytes={slow_peak} v1_credit_peak_bytes={v1_peak} \
             events={events} missed_events={missed_events} \
             cap_violations={cap_violations} quiet_tail_reports=1 \
             quiet_tail_replies=0 teardown=ok"
        );
    }

    #[test]
    fn every_attach_mints_a_new_subscription_generation() {
        let a = new_output_ack(10).unwrap();
        let b = new_output_ack(10).unwrap();
        let next_epoch = new_output_ack(11).unwrap();
        assert_ne!(
            a.binding().subscriber_generation,
            b.binding().subscriber_generation
        );
        assert_ne!(
            b.binding().subscriber_generation,
            next_epoch.binding().subscriber_generation
        );
        assert_eq!(a.binding().stream_epoch, 10);
        assert_eq!(b.binding().stream_epoch, 10);
        assert_eq!(next_epoch.binding().stream_epoch, 11);
        assert_eq!(a.applied_through(), 0);
    }

    #[test]
    fn tmux_capture_never_claims_full_vt_and_degrades_on_mode_or_cursor_loss_or_truncation() {
        assert_eq!(
            tmux_capture_fidelity(false, true, true),
            TerminalCheckpointFidelity::ScreenOnly
        );
        assert_eq!(
            tmux_capture_fidelity(true, true, true),
            TerminalCheckpointFidelity::Partial
        );
        assert_eq!(
            tmux_capture_fidelity(false, false, true),
            TerminalCheckpointFidelity::Partial
        );
        assert_eq!(
            tmux_capture_fidelity(false, true, false),
            TerminalCheckpointFidelity::Partial,
            "text without a verified caret is not the pane's active VT state"
        );
    }

    #[test]
    fn terminal_resume_never_returns_noncontiguous_suffix_after_retention_loss() {
        let mut stream = session_terminal::SessionStreamState::new();
        let epoch = stream.epoch;
        stream.record_output("demo", "one".to_owned());
        let request = |epoch, after_seq| TerminalStreamResumePayload {
            session_name: "demo".to_owned(),
            stream_epoch: epoch,
            after_seq,
        };
        let complete = build_terminal_resume_response(&request(epoch, 0), &stream);
        assert_eq!(complete.recovery, Some(TerminalResumeRecovery::Complete));
        assert_eq!(complete.complete, Some(true));
        assert_eq!(complete.events.len(), 1);
        let at_head = build_terminal_resume_response(&request(epoch, 1), &stream);
        assert_eq!(at_head.recovery, Some(TerminalResumeRecovery::Complete));
        assert!(at_head.events.is_empty());

        // A frame too large for the bounded ring is issued but not replayed.
        // A subsequent small frame is retained; the original API returned
        // that suffix even though the requested prefix could never arrive.
        stream.record_output("demo", "x".repeat(700_000));
        stream.record_output("demo", "new-tail".to_owned());
        let incomplete = build_terminal_resume_response(&request(epoch, 1), &stream);
        assert_eq!(
            incomplete.recovery,
            Some(TerminalResumeRecovery::CheckpointRequired)
        );
        assert_eq!(incomplete.complete, Some(false));
        assert!(
            incomplete.events.is_empty(),
            "never deliver an unsafe suffix"
        );
        assert_eq!(incomplete.first_available_seq, Some(3));
        assert_eq!(
            serde_json::to_value(&incomplete).unwrap()["recovery"],
            "checkpoint-required"
        );

        let future = build_terminal_resume_response(&request(epoch, 20), &stream);
        assert_eq!(
            future.recovery,
            Some(TerminalResumeRecovery::CheckpointRequired)
        );
        assert_eq!(future.complete, Some(false));
        assert!(future.events.is_empty());

        let stale = build_terminal_resume_response(&request(epoch.wrapping_add(1), 0), &stream);
        assert_eq!(stale.recovery, Some(TerminalResumeRecovery::Unavailable));
        assert!(!stale.epoch_match);
        assert!(stale.first_available_seq.is_none());
        assert!(stale.complete.is_none());
        assert!(stale.events.is_empty());
    }

    #[test]
    fn bounded_stream_prefix_is_an_atomic_cut_not_a_full_vt_checkpoint() {
        use base64::Engine;
        let mut stream = session_terminal::SessionStreamState::new();
        let encode =
            |n| base64::engine::general_purpose::STANDARD.encode(format!("GAP-{n:03}\\r\\n"));
        for i in 1..=18 {
            stream.record_output("demo", encode(i));
        }
        let cursor_at_cut = stream.cursor();
        let raw = atomic_output_prefix(&stream).expect("contiguous event history");
        let expected = (1..=18)
            .map(|i| format!("GAP-{i:03}\\r\\n"))
            .collect::<String>();
        assert_eq!(raw.bytes, expected.into_bytes());
        assert_eq!(raw.stream_epoch, stream.epoch);
        assert_eq!(raw.through_seq, cursor_at_cut);
        let payload = atomic_prefix_payload("demo", &raw);
        assert_eq!(
            payload.bootstrap.as_ref().and_then(|b| b.cut_consistency),
            Some(TerminalCheckpointCutConsistency::Atomic)
        );
        assert_eq!(
            payload.bootstrap.as_ref().and_then(|b| b.fidelity),
            Some(TerminalCheckpointFidelity::Partial),
            "a replay from the Agent's start omits earlier tmux/VT state"
        );
        assert_eq!(
            payload.bootstrap.as_ref().and_then(|b| b.stream_epoch),
            Some(stream.epoch)
        );
        assert_eq!(
            payload.bootstrap.as_ref().and_then(|b| b.through_seq),
            Some(cursor_at_cut)
        );
        assert!(payload.stream_seq.is_none());
        assert!(payload.stream_epoch.is_none());
        assert_eq!(cursor_at_cut, 18);
    }

    #[test]
    fn control_attach_barrier_names_an_atomic_epoch_start_cut() {
        let payload = bootstrap_payload(
            "demo",
            b"history".to_vec(),
            false,
            TerminalCheckpointFidelity::ScreenOnly,
            BootstrapCut::AtomicEpochStart { stream_epoch: 42 },
            Some((80, 24)),
        );
        // The bootstrap is not itself a stream event: its position lives only
        // in the marker, while the first live event after it is seq 1.
        assert!(payload.stream_epoch.is_none());
        assert!(payload.stream_seq.is_none());
        let bootstrap = payload.bootstrap.expect("bootstrap marker");
        assert_eq!(
            bootstrap.cut_consistency,
            Some(TerminalCheckpointCutConsistency::Atomic)
        );
        assert_eq!(
            bootstrap.fidelity,
            Some(TerminalCheckpointFidelity::ScreenOnly),
            "a pane capture is a screen projection, never full VT"
        );
        assert_eq!(bootstrap.stream_epoch, Some(42));
        assert_eq!(bootstrap.through_seq, Some(0));
        assert_eq!(
            (bootstrap.pane_cols, bootstrap.pane_rows),
            (Some(80), Some(24)),
            "the capture states the screen its absolute caret addresses (#2483)"
        );
    }

    #[test]
    fn a_truncated_epoch_start_keeps_the_stream_cut_but_not_full_vt() {
        let payload = bootstrap_payload(
            "demo",
            b"tail".to_vec(),
            true,
            TerminalCheckpointFidelity::Partial,
            BootstrapCut::AtomicEpochStart { stream_epoch: 7 },
            Some((120, 16)),
        );
        let bootstrap = payload.bootstrap.expect("bootstrap marker");
        // Truncation describes the screen snapshot. No stream event precedes
        // the cut either way, so the stream position is still exact at 0.
        assert!(bootstrap.truncated);
        assert_eq!(
            bootstrap.cut_consistency,
            Some(TerminalCheckpointCutConsistency::Atomic)
        );
        assert_eq!(
            bootstrap.fidelity,
            Some(TerminalCheckpointFidelity::Partial)
        );
        assert_eq!(bootstrap.stream_epoch, Some(7));
        assert_eq!(bootstrap.through_seq, Some(0));
    }

    #[test]
    fn external_capture_never_names_a_stream_cut() {
        let payload = bootstrap_payload(
            "demo",
            b"history".to_vec(),
            false,
            TerminalCheckpointFidelity::ScreenOnly,
            BootstrapCut::Unverified,
            None,
        );
        let bootstrap = payload.bootstrap.expect("bootstrap marker");
        assert_eq!(
            (bootstrap.pane_cols, bootstrap.pane_rows),
            (None, None),
            "a size that could not be read is named as unknown, never guessed"
        );
        assert_eq!(
            bootstrap.cut_consistency,
            Some(TerminalCheckpointCutConsistency::Unverified)
        );
        assert!(bootstrap.stream_epoch.is_none());
        assert!(bootstrap.through_seq.is_none());
    }

    #[test]
    fn atomic_prefix_fails_closed_for_missing_oversized_and_malformed_ring() {
        use base64::Engine;
        let mut stream = session_terminal::SessionStreamState::new();
        assert!(atomic_output_prefix(&stream).is_none());
        stream.record_output("demo", "%%%".to_string());
        assert!(
            atomic_output_prefix(&stream).is_none(),
            "invalid base64 must not become history"
        );

        let mut oversized = session_terminal::SessionStreamState::new();
        oversized.record_output(
            "demo",
            base64::engine::general_purpose::STANDARD.encode(vec![
                b'x';
                crate::server::bootstrap::BOOTSTRAP_MAX_BYTES
                    + 1
            ]),
        );
        assert!(
            atomic_output_prefix(&oversized).is_none(),
            "never silently truncate an atomic cut"
        );

        let mut evicted = session_terminal::SessionStreamState::new();
        evicted.record_output("demo", "x".repeat(5_000_000));
        evicted.record_output(
            "demo",
            base64::engine::general_purpose::STANDARD.encode(b"new"),
        );
        assert!(
            atomic_output_prefix(&evicted).is_none(),
            "missing seq 1 cannot be proven atomic"
        );
    }

    #[test]
    fn atomic_prefix_and_live_subscriber_queue_have_no_gap_or_duplicate() {
        use base64::Engine;
        let mut stream = session_terminal::SessionStreamState::new();
        let before = base64::engine::general_purpose::STANDARD.encode(b"GAP-001\\r\\n");
        stream.record_output("demo", before);
        // A resize consumes a sequence but cannot be reconstructed as a VT
        // reset; we still recover the full ordered OUTPUT prefix, Partial.
        stream.record_resize("demo", 120, 30, Some(1));
        let prefix = atomic_output_prefix(&stream).expect("prefix complete");
        let cut = stream.cursor();
        assert_eq!(prefix.bytes, b"GAP-001\\r\\n");
        assert_eq!(prefix.through_seq, cut);
        assert_eq!(prefix.stream_epoch, stream.epoch);

        let (tx, mut rx) = mpsc::channel(SUBSCRIBER_QUEUE_SLOTS);
        let (outbound, _) = P2pOutbound::new();
        let mut peers = vec![SessionPeer {
            client_id: "observer".to_owned(),
            subscription_id: None,
            peer_token: Arc::new(()),
            output_ack: test_output_ack(),
            outbound,
            output_tx: Some(tx),
            issued_flow: Arc::new(StdMutex::new(SubscriberIssuedFlow::new())),
            queued_bytes: Arc::new(AtomicUsize::new(0)),
            detached_for_not_draining: Arc::new(AtomicBool::new(false)),
        }];
        let live = b"GAP-002\\r\\n".to_vec();
        let (epoch, seq) = stream.record_output(
            "demo",
            base64::engine::general_purpose::STANDARD.encode(&live),
        );
        assert_eq!(seq, cut + 1);
        assert_eq!(fan_out_peers(&mut peers, (live.clone(), epoch, seq)), 0);
        let queued = rx
            .try_recv()
            .expect("post-cut output is held for forwarder");
        assert_eq!(queued, SubscriberEvent::Output((live, epoch, cut + 1)));
        assert!(rx.try_recv().is_err(), "no duplicated next event");
    }

    /// #2028: two clients share the *same* sequence for PTY bytes and
    /// authoritative resize. No separate direct controller send may race
    /// the FIFO, and no observer can silently skip the resize's ordinal.
    #[test]
    fn authoritative_resize_is_ordered_with_output_for_both_subscribers() {
        use base64::Engine;
        let mut stream = session_terminal::SessionStreamState::new();
        let (controller_tx, mut controller_rx) = mpsc::channel(SUBSCRIBER_QUEUE_SLOTS);
        let (observer_tx, mut observer_rx) = mpsc::channel(SUBSCRIBER_QUEUE_SLOTS);
        let (controller_outbound, _) = P2pOutbound::new();
        let (observer_outbound, _) = P2pOutbound::new();
        let peer = |client_id: &str, outbound: P2pOutbound, tx| SessionPeer {
            client_id: client_id.to_owned(),
            subscription_id: None,
            peer_token: Arc::new(()),
            output_ack: test_output_ack(),
            outbound,
            output_tx: Some(tx),
            issued_flow: Arc::new(StdMutex::new(SubscriberIssuedFlow::new())),
            queued_bytes: Arc::new(AtomicUsize::new(0)),
            detached_for_not_draining: Arc::new(AtomicBool::new(false)),
        };
        let mut peers = vec![
            peer("controller", controller_outbound, controller_tx),
            peer("observer", observer_outbound, observer_tx),
        ];
        let first = b"BEFORE-RESIZE".to_vec();
        let (epoch, seq1) = stream.record_output(
            "demo",
            base64::engine::general_purpose::STANDARD.encode(&first),
        );
        assert_eq!(fan_out_peers(&mut peers, (first.clone(), epoch, seq1)), 0);
        let (resize_epoch, seq2) = stream.record_resize("demo", 132, 40, Some(2));
        assert_eq!(resize_epoch, epoch);
        assert_eq!(seq2, seq1 + 1);
        assert_eq!(
            fan_out_recorded_resize(&mut peers, 132, 40, resize_epoch, seq2, Some(2)),
            0
        );
        let last = b"AFTER-RESIZE".to_vec();
        let (last_epoch, seq3) = stream.record_output(
            "demo",
            base64::engine::general_purpose::STANDARD.encode(&last),
        );
        assert_eq!(seq3, seq2 + 1);
        assert_eq!(
            fan_out_peers(&mut peers, (last.clone(), last_epoch, seq3)),
            0
        );
        let expected = vec![
            SubscriberEvent::Output((first, epoch, seq1)),
            SubscriberEvent::Resize {
                cols: 132,
                rows: 40,
                stream_epoch: epoch,
                stream_seq: seq2,
                control_generation: Some(2),
            },
            SubscriberEvent::Output((last, last_epoch, seq3)),
        ];
        for rx in [&mut controller_rx, &mut observer_rx] {
            assert_eq!(
                (0..3)
                    .map(|_| rx.try_recv().expect("event missing"))
                    .collect::<Vec<_>>(),
                expected,
                "both peers must see the same full ordered stream"
            );
            assert!(rx.try_recv().is_err(), "no duplicate direct resize");
        }
    }

    #[test]
    fn resize_slot_pressure_detaches_only_slow_observer() {
        let (slow_tx, _slow_rx) = mpsc::channel(SUBSCRIBER_QUEUE_SLOTS);
        let (fast_tx, mut fast_rx) = mpsc::channel(SUBSCRIBER_QUEUE_SLOTS);
        let (slow_outbound, _) = P2pOutbound::new();
        let (fast_outbound, _) = P2pOutbound::new();
        let slow_flag = Arc::new(AtomicBool::new(false));
        let fast_flag = Arc::new(AtomicBool::new(false));
        let mut peers = vec![
            SessionPeer {
                client_id: "slow".into(),
                subscription_id: None,
                peer_token: Arc::new(()),
                output_ack: test_output_ack(),
                outbound: slow_outbound,
                output_tx: Some(slow_tx),
                issued_flow: Arc::new(StdMutex::new(SubscriberIssuedFlow::new())),
                queued_bytes: Arc::new(AtomicUsize::new(0)),
                detached_for_not_draining: Arc::clone(&slow_flag),
            },
            SessionPeer {
                client_id: "fast".into(),
                subscription_id: None,
                peer_token: Arc::new(()),
                output_ack: test_output_ack(),
                outbound: fast_outbound,
                output_tx: Some(fast_tx),
                issued_flow: Arc::new(StdMutex::new(SubscriberIssuedFlow::new())),
                queued_bytes: Arc::new(AtomicUsize::new(0)),
                detached_for_not_draining: Arc::clone(&fast_flag),
            },
        ];
        for seq in 1..=SUBSCRIBER_QUEUE_SLOTS {
            assert_eq!(fan_out_peers(&mut peers, (vec![b'x'], 7, seq as u64)), 0);
            assert!(matches!(fast_rx.try_recv(), Ok(SubscriberEvent::Output(_))));
        }
        assert_eq!(
            fan_out_recorded_resize(
                &mut peers,
                90,
                30,
                7,
                SUBSCRIBER_QUEUE_SLOTS as u64 + 1,
                None
            ),
            1,
        );
        assert_eq!(peers.len(), 1);
        assert_eq!(peers[0].client_id, "fast");
        assert!(slow_flag.load(Ordering::Acquire));
        assert!(!fast_flag.load(Ordering::Acquire));
        assert_eq!(
            fast_rx
                .try_recv()
                .expect("healthy subscriber must receive resize"),
            SubscriberEvent::Resize {
                cols: 90,
                rows: 30,
                stream_epoch: 7,
                stream_seq: SUBSCRIBER_QUEUE_SLOTS as u64 + 1,
                control_generation: None,
            }
        );
    }

    /// #2179: a burst is not a stall.
    ///
    /// The failing witness delivered 913 numbered lines and then queued 64
    /// events while the relay leg was briefly behind; the 64-slot bound
    /// detached the subscriber and the stream went silent. The same shape in
    /// the fan-out: a 5 000-line burst of small chunks, none of it read yet,
    /// must stay attached — it is 45 KiB against a 2 MiB budget and 5 000
    /// against 16 384 slots. A subscriber that is merely behind the producer's
    /// burst has not stopped reading.
    #[test]
    fn a_high_rate_burst_of_small_chunks_is_not_a_slow_consumer() {
        let (tx, mut rx) = mpsc::channel(SUBSCRIBER_QUEUE_SLOTS);
        let (outbound, _) = P2pOutbound::new();
        let flag = Arc::new(AtomicBool::new(false));
        let queued = Arc::new(AtomicUsize::new(0));
        let mut peers = vec![SessionPeer {
            client_id: "relay".into(),
            subscription_id: None,
            peer_token: Arc::new(()),
            output_ack: test_output_ack(),
            outbound,
            output_tx: Some(tx),
            issued_flow: Arc::new(StdMutex::new(SubscriberIssuedFlow::new())),
            queued_bytes: Arc::clone(&queued),
            detached_for_not_draining: Arc::clone(&flag),
        }];

        let lines = 5_000_usize;
        for seq in 1..=lines {
            assert_eq!(
                fan_out_peers(
                    &mut peers,
                    (
                        b"HV-5000\n".to_vec(),
                        3,
                        u64::try_from(seq).expect("the line number fits in u64"),
                    ),
                ),
                0,
                "a burst evicted its subscriber at line {seq}"
            );
        }
        assert_eq!(peers.len(), 1);
        assert!(!flag.load(Ordering::Acquire));
        assert_eq!(
            queued.load(Ordering::Acquire),
            lines * b"HV-5000\n".len(),
            "every queued byte is reserved once, and the total stays under the budget"
        );
        for seq in 1..=lines {
            assert!(
                matches!(rx.try_recv(), Ok(SubscriberEvent::Output(_))),
                "line {seq} was not queued"
            );
        }
    }

    /// `SUBSCRIBER_QUEUE_BYTES` is the slow-consumer verdict, and it still
    /// fires with slots to spare: 2 MiB of 1 KiB chunks is far below 16 384
    /// events, so a detached subscriber here was detached for memory, not for
    /// the event count this test's buffer never approaches.
    #[test]
    fn a_subscriber_beyond_the_byte_budget_is_detached_even_with_slots_left() {
        let (tx, _rx) = mpsc::channel(SUBSCRIBER_QUEUE_SLOTS);
        let (outbound, _) = P2pOutbound::new();
        let flag = Arc::new(AtomicBool::new(false));
        let mut peers = vec![SessionPeer {
            client_id: "stalled".into(),
            subscription_id: None,
            peer_token: Arc::new(()),
            output_ack: test_output_ack(),
            outbound,
            output_tx: Some(tx),
            issued_flow: Arc::new(StdMutex::new(SubscriberIssuedFlow::new())),
            queued_bytes: Arc::new(AtomicUsize::new(0)),
            detached_for_not_draining: Arc::clone(&flag),
        }];

        let chunk = vec![b'x'; 1024];
        for seq in 1..=(SUBSCRIBER_QUEUE_BYTES / chunk.len()) {
            assert_eq!(
                fan_out_peers(
                    &mut peers,
                    (
                        chunk.clone(),
                        1,
                        u64::try_from(seq).expect("the chunk number fits in u64"),
                    ),
                ),
                0,
                "the byte budget must admit its full capacity"
            );
        }
        assert_eq!(
            fan_out_peers(&mut peers, (chunk, 1, 2_049)),
            1,
            "one chunk beyond the byte budget detaches the subscriber"
        );
        assert!(peers.is_empty());
        assert!(flag.load(Ordering::Acquire));
    }

    /// #2024: hold the external capture open while a second client joins an
    /// already-attached session with a *missing* event-log prefix. Previously
    /// that subscriber's output_tx was None until capture completed, so
    /// GAP-019 was recorded and sent to other clients but lost for this one.
    #[tokio::test]
    async fn concurrent_unverified_capture_buffers_producer_output_without_a_blackhole() {
        use base64::Engine;
        let shared = Arc::new(std::sync::Mutex::new((
            session_terminal::SessionStreamState::new(),
            Vec::<SessionPeer>::new(),
        )));
        let (tx, mut rx) = mpsc::channel(SUBSCRIBER_QUEUE_SLOTS);
        let (outbound, _) = P2pOutbound::new();
        let queued_bytes = Arc::new(AtomicUsize::new(0));
        let (capture_started_tx, capture_started_rx) = tokio::sync::oneshot::channel();
        let (release_capture_tx, release_capture_rx) = tokio::sync::oneshot::channel();
        let attach_state = Arc::clone(&shared);
        let peer = SessionPeer {
            client_id: "late-observer".to_owned(),
            subscription_id: None,
            peer_token: Arc::new(()),
            output_ack: test_output_ack(),
            outbound,
            output_tx: None,
            issued_flow: Arc::new(StdMutex::new(SubscriberIssuedFlow::new())),
            queued_bytes: Arc::clone(&queued_bytes),
            detached_for_not_draining: Arc::new(AtomicBool::new(false)),
        };

        let attach = tokio::spawn(async move {
            let prefix = {
                let mut state = attach_state.lock().unwrap();
                let (stream, peers) = &mut *state;
                // Force the incomplete-ring fallback without requiring tmux.
                stream.record_output("demo", "invalid-base64%%%".to_owned());
                subscribe_at_stream_cut(peers, stream, peer, &tx, true)
            };
            assert!(prefix.is_none(), "cannot claim an atomic tmux cut");
            capture_started_tx.send(()).unwrap();
            // Deterministic fault injection: async capture has yielded here.
            release_capture_rx.await.unwrap();
            // Production sends its explicitly unverified snapshot at this
            // point, and only THEN spawns the live queue forwarder.
        });
        capture_started_rx.await.expect("subscribed before capture");
        let live = b"GAP-019\r\n".to_vec();
        let expected_position = {
            let mut state = shared.lock().unwrap();
            let (stream, peers) = &mut *state;
            let (epoch, seq) = stream.record_output(
                "demo",
                base64::engine::general_purpose::STANDARD.encode(&live),
            );
            assert_eq!(fan_out_peers(peers, (live.clone(), epoch, seq)), 0);
            (epoch, seq)
        };
        assert_eq!(queued_bytes.load(Ordering::Acquire), live.len());
        release_capture_tx.send(()).unwrap();
        attach.await.expect("async capture completes");
        assert_eq!(
            rx.try_recv()
                .expect("post-subscription output must be retained"),
            SubscriberEvent::Output((live, expected_position.0, expected_position.1))
        );
        assert!(
            rx.try_recv().is_err(),
            "a post-subscription event is queued once"
        );
    }

    fn test_output_ack() -> SubscriberOutputAck {
        SubscriberOutputAck::new(OutputAckBinding {
            subscriber_generation: 1,
            stream_epoch: 9,
        })
        .expect("test ACK binding")
    }

    use crate::fs::ops::FileData;
    use crate::test_support::TestSession;
    use base64::Engine;
    use futures_util::SinkExt;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio_tungstenite::connect_async;
    use tokio_tungstenite::tungstenite::Message as WsMessage;

    /// The halves of a dialed connection, named once: this module has three dial
    /// helpers, and a signature that spells them out runs to twelve lines.
    type WsSink = futures_util::stream::SplitSink<
        tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
        WsMessage,
    >;
    type WsStream = futures_util::stream::SplitStream<
        tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
    >;

    /// The durable Agent Token every test server is configured with and every
    /// dial through [`connect_client`] presents (#3440).
    ///
    /// A fixed value, not a fresh UUID: each test's server owns its verifier, so
    /// a per-test token would be unique in a place where nothing else is shared
    /// — and the alternative is threading a returned token through thirty-odd
    /// call sites, which is a large mechanical diff for no property.
    const TEST_AGENT_TOKEN: &str = "test-agent-token-000000";

    /// A different, equally well-formed token: one Agent's token must not open
    /// another Agent's listener.
    const OTHER_AGENT_TOKEN: &str = "other-agent-token-111111";

    async fn start_test_server_on(_port: u16) -> (SocketAddr, ServerHandle, Arc<P2pAuth>) {
        start_test_server_with(None, P2pHandshakePolicy::default()).await
    }

    async fn start_test_server_with(
        tls: Option<(
            Vec<rustls::pki_types::CertificateDer<'static>>,
            rustls::pki_types::PrivateKeyDer<'static>,
        )>,
        handshake_policy: P2pHandshakePolicy,
    ) -> (SocketAddr, ServerHandle, Arc<P2pAuth>) {
        start_test_server_with_token(tls, handshake_policy, TEST_AGENT_TOKEN).await
    }

    /// Start a test server with an explicit TLS identity, admission policy and
    /// Agent Token (#2653, #3440).
    ///
    /// The policy is the whole point of the pre-authentication tests: a small
    /// `max_pending` makes saturation observable with a handful of sockets, and
    /// a short `timeout` proves the deadline without waiting ten seconds.
    async fn start_test_server_with_token(
        tls: Option<(
            Vec<rustls::pki_types::CertificateDer<'static>>,
            rustls::pki_types::PrivateKeyDer<'static>,
        )>,
        handshake_policy: P2pHandshakePolicy,
        token: &str,
    ) -> (SocketAddr, ServerHandle, Arc<P2pAuth>) {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (resize, _resize_updates) = ResizeReporter::new();
        // Built before `start`, which consumes the server: the verifier is an
        // `Arc` shared with the running listener, so this is the token the
        // listener checks.
        let auth = Arc::new(P2pAuth::new(token));
        let server = AgentServer::new(
            "127.0.0.1:0",
            "test-agent",
            tls,
            "/tmp".to_string(),
            tmp.path().to_string_lossy().as_ref(),
            AttachMode::Plain,
            AgentServerContext {
                resize,
                auth: Arc::clone(&auth),
                mutations: crate::execution::mutation_scheduler(),
                tmux: Arc::new(SessionManager::new()),
                session_metadata: Arc::new(SessionMetadataStore::new(Arc::new(
                    SessionManager::new(),
                ))),
                terminal_cols: nession_common::config::DEFAULT_TERMINAL_COLS,
                handshake_policy,
                #[cfg(unix)]
                discovery: None,
            },
        )
        .expect("server creation should succeed");
        // Leak the TempDir so the sandbox root persists for the server lifetime.
        Box::leak(Box::new(tmp));
        let (handle, addr) = server.start().await.expect("start should succeed");
        (addr, handle, auth)
    }

    /// A fresh test CA and server leaf for the TLS half of the admission tests
    /// (#2653).
    ///
    /// Generated per test rather than committed as PEM material. The SAN is
    /// `127.0.0.1` because that is the address the test dials. A CA plus a leaf
    /// rather than one self-signed certificate: rustls rejects a CA certificate
    /// presented as the endpoint (`CaUsedAsEndEntity`), and a leaf that is its
    /// own anchor would have to be one.
    fn test_tls_identity() -> (
        Vec<rustls::pki_types::CertificateDer<'static>>,
        rustls::pki_types::PrivateKeyDer<'static>,
        rustls::pki_types::CertificateDer<'static>,
    ) {
        let ca_key = rcgen::KeyPair::generate().expect("generate the test CA key");
        let mut ca_params =
            rcgen::CertificateParams::new(Vec::<String>::new()).expect("empty CA SAN list");
        ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        ca_params
            .distinguished_name
            .push(rcgen::DnType::CommonName, "nession P2P handshake test CA");
        let ca = ca_params
            .self_signed(&ca_key)
            .expect("self-sign the test CA");

        let leaf_key = rcgen::KeyPair::generate().expect("generate the server leaf key");
        let mut leaf_params =
            rcgen::CertificateParams::new(vec!["127.0.0.1".to_string()]).expect("valid SAN");
        leaf_params
            .extended_key_usages
            .push(rcgen::ExtendedKeyUsagePurpose::ServerAuth);
        let leaf = leaf_params
            .signed_by(&leaf_key, &ca, &ca_key)
            .expect("sign the server leaf");
        let leaf_der = leaf.der().clone();
        let ca_der = ca.der().clone();
        let key = rustls::pki_types::PrivateKeyDer::Pkcs8(leaf_key.serialize_der().into());
        (vec![leaf_der, ca_der.clone()], key, ca_der)
    }

    /// Dial a TLS test server and authenticate as [`TEST_AGENT_TOKEN`],
    /// trusting the test's own certificate instead of any system root.
    async fn connect_tls_client(
        addr: SocketAddr,
        trusted: rustls::pki_types::CertificateDer<'static>,
    ) -> (WsSink, WsStream) {
        let mut roots = rustls::RootCertStore::empty();
        roots
            .add(trusted)
            .expect("the generated certificate is a usable trust anchor");
        let client = rustls::ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let (ws, _response) = tokio_tungstenite::connect_async_tls_with_config(
            format!("wss://{addr}").as_str(),
            None,
            false,
            Some(tokio_tungstenite::Connector::Rustls(Arc::new(client))),
        )
        .await
        .expect("the TLS upgrade succeeds; authentication follows as a frame");
        let (mut sink, mut stream) = ws.split();
        authenticate_connection(&mut sink, &mut stream, TEST_AGENT_TOKEN, None).await;
        (sink, stream)
    }

    /// Wait until the listener closed `peer`, or report that it is still
    /// waiting on it.
    ///
    /// Closed is the *event* the admission tests wait for; a `false` result
    /// means the read was still pending at `wait`, which is how a saturated
    /// listener's one admitted peer is told apart from the peers it dropped.
    /// Bytes before EOF (a TLS alert, for instance) are discarded: what is
    /// being asserted is that the connection ended.
    async fn await_peer_closed(peer: &mut tokio::net::TcpStream, wait: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + wait;
        let mut buf = [0u8; 64];
        loop {
            match tokio::time::timeout_at(deadline, peer.read(&mut buf)).await {
                Ok(Ok(0)) | Ok(Err(_)) => return true,
                Ok(Ok(_)) => continue,
                Err(_) => return false,
            }
        }
    }

    /// Wait until the listener has an admission slot free, then return it.
    ///
    /// Used instead of reading [`ServerHandle::available_handshake_slots`]
    /// after an awaited event: the client observes its socket closing slightly
    /// before the server task drops the permit, so a direct read would race.
    /// Acquiring is the event-driven form — it resolves only after the task
    /// holding the slot has released it.
    async fn await_free_slot(handle: &ServerHandle) {
        let slot = tokio::time::timeout(
            Duration::from_secs(5),
            Arc::clone(&handle.handshake_slots).acquire_owned(),
        )
        .await
        .expect("the listener must release its handshake slot")
        .expect("the admission semaphore is not closed");
        drop(slot);
    }

    /// Complete the upgrade without authenticating.
    ///
    /// The upgrade is not authentication (#3440): it succeeds for any peer, and
    /// the socket carries nothing until `client.auth` is the first frame. Refusal
    /// tests start here, and so does a test that has to send its own
    /// authentication frame.
    async fn dial_plain(addr: SocketAddr) -> (WsSink, WsStream) {
        let (ws_stream, _response) = connect_async(format!("ws://{addr}"))
            .await
            .expect("the upgrade succeeds");
        ws_stream.split()
    }

    /// Send `client.auth` as the connection's first frame and assert it is
    /// accepted.
    ///
    /// One frame, one answer: the Agent claims the identity before it reads the
    /// next frame, so a caller that reached this line holds an authenticated
    /// socket.
    async fn authenticate_connection(
        sink: &mut WsSink,
        stream: &mut WsStream,
        token: &str,
        client_id: Option<&str>,
    ) {
        let request = new_message(
            msg_types::CLIENT_AUTH,
            ClientAuthPayload {
                auth_token: token.into(),
                client_id: client_id.map(str::to_string),
                capabilities: Vec::new(),
            },
        );
        let response: Message<AuthResponsePayload> = send_and_receive(sink, stream, &request).await;
        assert_eq!(response.msg_type, msg_types::OK);
        assert_eq!(response.payload.status, "success");
        if let Some(client_id) = client_id {
            assert_eq!(response.payload.client_id.as_deref(), Some(client_id));
        }
    }

    /// `#3548` SC-02: the transport-neutral frame vocabulary keeps the
    /// transport's own external semantics at a real socket.
    ///
    /// Ping is answered with the same payload; binary and pong frames are
    /// ignored rather than fatal; a text frame after them still authenticates;
    /// and close is a close. The same helper proves the plain and the TLS
    /// listener, which is what the Case runs.
    async fn assert_transport_frames(
        mut sink: WsSink,
        mut stream: WsStream,
        already_authenticated: bool,
    ) {
        sink.send(WsMessage::Ping(b"probe".to_vec()))
            .await
            .expect("send a ping");
        match tokio::time::timeout(Duration::from_secs(5), stream.next()).await {
            Ok(Some(Ok(WsMessage::Pong(payload)))) => assert_eq!(payload, b"probe"),
            other => panic!("expected the pong for the probe, got {other:?}"),
        }

        sink.send(WsMessage::Binary(vec![0, 1, 2]))
            .await
            .expect("send a binary frame");
        sink.send(WsMessage::Pong(vec![3]))
            .await
            .expect("send a pong frame");

        if !already_authenticated {
            authenticate_connection(&mut sink, &mut stream, TEST_AGENT_TOKEN, Some("frames")).await;
        }
        let ping = new_message(msg_types::CONTROL_PING, serde_json::json!({}));
        let pong: Message<serde_json::Value> =
            send_and_receive(&mut sink, &mut stream, &ping).await;
        assert_eq!(pong.msg_type, msg_types::CONTROL_PONG);

        sink.send(WsMessage::Close(None)).await.expect("send close");
        let closed = tokio::time::timeout(Duration::from_secs(5), async {
            while let Some(frame) = stream.next().await {
                if matches!(frame, Ok(WsMessage::Close(_)) | Err(_)) {
                    return true;
                }
            }
            true
        });
        assert!(
            matches!(closed.await, Ok(true)),
            "close must end the socket"
        );
    }

    #[tokio::test]
    async fn plain_transport_frames_keep_their_semantics() {
        let (addr, handle, _auth) = start_test_server_on(0).await;
        let (sink, stream) = dial_plain(addr).await;
        assert_transport_frames(sink, stream, false).await;
        handle.shutdown().await.ok();
    }

    #[tokio::test]
    async fn tls_transport_frames_keep_their_semantics() {
        let (certs, key, trusted) = test_tls_identity();
        let (addr, handle, _auth) =
            start_test_server_with(Some((certs, key)), P2pHandshakePolicy::default()).await;
        let (sink, stream) = connect_tls_client(addr, trusted).await;
        assert_transport_frames(sink, stream, true).await;
        handle.shutdown().await.ok();
    }

    /// Dial and authenticate as [`TEST_AGENT_TOKEN`].
    ///
    /// A plain URL, then `client.auth`: there is no token in the URL and no
    /// per-session grant. The token is the Agent's whole trusted surface
    /// (#3440), so one dial reaches every wire this module sends.
    async fn connect_client(auth: &P2pAuth, addr: SocketAddr) -> (WsSink, WsStream) {
        assert!(
            auth.verify(TEST_AGENT_TOKEN),
            "the token a test dial presents must be the one its server verifies"
        );
        let (mut sink, mut stream) = dial_plain(addr).await;
        authenticate_connection(&mut sink, &mut stream, TEST_AGENT_TOKEN, None).await;
        (sink, stream)
    }

    /// Dial, present `token` in `client.auth`, and assert the refusal.
    ///
    /// A refusal is an answer to the handshake, on the shared `ok` wire with
    /// `status: "failed"` — the Browser classifies that as a token rejection
    /// and refetches an attach (#3440). The refusal does not close the socket:
    /// the connection stays unauthenticated, holding no authority, until the
    /// authentication deadline ends it.
    async fn assert_authentication_refused(addr: SocketAddr, token: &str) {
        let (mut sink, mut stream) = dial_plain(addr).await;
        let request = new_message(
            msg_types::CLIENT_AUTH,
            ClientAuthPayload {
                auth_token: token.into(),
                client_id: None,
                capabilities: Vec::new(),
            },
        );
        let response: Message<AuthResponsePayload> =
            send_and_receive(&mut sink, &mut stream, &request).await;
        assert_eq!(response.msg_type, msg_types::OK);
        assert_eq!(response.payload.status, "failed");
        assert_eq!(response.payload.message, "authentication failed");
        assert_eq!(response.payload.client_id, None);
        assert!(
            !response.payload.message.contains(token),
            "the refusal must not echo the token: {}",
            response.payload.message
        );

        // The refusal grants no authority: a business frame on the same still
        // open connection is refused too.
        let business: Message<serde_json::Value> = Message {
            msg_type: msg_types::SESSION_LIST.to_string(),
            id: "after-refusal".to_string(),
            timestamp: now_timestamp(),
            payload: serde_json::json!({}),
        };
        let refused: Message<ErrorPayload> =
            send_and_receive(&mut sink, &mut stream, &business).await;
        assert_eq!(refused.msg_type, msg_types::ERROR);
        assert_eq!(refused.payload.code, "unauthorized");
    }

    /// Send a JSON request and receive the matching JSON response.
    /// Skips over unsolicited messages (e.g., terminal.output) that may
    /// arrive from background tasks.
    async fn send_and_receive<S, R>(
        sink: &mut WsSink,
        stream: &mut WsStream,
        request: &Message<S>,
    ) -> Message<R>
    where
        S: Serialize,
        R: for<'de> Deserialize<'de>,
    {
        let json = serde_json::to_string(request).unwrap();
        let request_id = request.id.clone();
        sink.send(WsMessage::Text(json)).await.unwrap();

        loop {
            let msg = stream.next().await.unwrap().unwrap();
            match msg {
                WsMessage::Text(text) => {
                    // Parse as a raw value first to check the ID
                    let raw: serde_json::Value = serde_json::from_str(&text).unwrap();
                    if raw.get("id").and_then(|v| v.as_str()) == Some(&request_id) {
                        return serde_json::from_value(raw).unwrap();
                    }
                    // Skip messages that don't match our request ID
                    // (e.g., terminal.output from background tasks)
                }
                // Skip pings, etc.
                _ => continue,
            }
        }
    }

    #[tokio::test]
    async fn test_server_creation_and_shutdown() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (resize, _resize_updates) = ResizeReporter::new();
        let server = AgentServer::new(
            "127.0.0.1:0",
            "test-agent",
            None,
            "/tmp".to_string(),
            tmp.path().to_string_lossy().as_ref(),
            AttachMode::Plain,
            AgentServerContext {
                resize,
                auth: Arc::new(P2pAuth::new(TEST_AGENT_TOKEN)),
                mutations: crate::execution::mutation_scheduler(),
                tmux: Arc::new(SessionManager::new()),
                session_metadata: Arc::new(SessionMetadataStore::new(Arc::new(
                    SessionManager::new(),
                ))),
                terminal_cols: nession_common::config::DEFAULT_TERMINAL_COLS,
                handshake_policy: Default::default(),
                #[cfg(unix)]
                discovery: None,
            },
        )
        .unwrap();
        let (handle, _addr) = server.start().await.unwrap();

        // Shutdown should complete without error.
        handle.shutdown().await.unwrap();

        // Double shutdown should not panic (the server task just exits).
        // The send will fail because the receiver is gone, but the server
        // itself is already stopped.
        let _ = handle.shutdown().await;
    }

    /// The terminal lane's slow-consumer policy, in full (#961).
    ///
    /// Three subscribers, three outcomes from one fan-out: the one with room
    /// gets the chunk, the one that is full is **detached**, and the one whose
    /// connection is already gone is pruned. The middle case is the policy — it
    /// is what keeps the slowest client from becoming the pace of the session
    /// for every other client and for the PTY reader behind them — and it only
    /// exists because the queues are bounded. With the unbounded senders this
    /// replaced, the middle subscriber was indistinguishable from the first.
    #[tokio::test]
    async fn terminal_output_detaches_a_subscriber_that_stops_draining() {
        let (healthy, mut healthy_rx) = mpsc::channel(SUBSCRIBER_QUEUE_SLOTS);
        let (slow, slow_rx) = mpsc::channel(SUBSCRIBER_QUEUE_SLOTS);
        let (gone, gone_rx) = mpsc::channel(SUBSCRIBER_QUEUE_SLOTS);
        drop(gone_rx);

        // The slow one is filled to its bound, and its receiver is held but
        // never polled — a client that has stopped reading.
        for n in 0..SUBSCRIBER_QUEUE_SLOTS {
            slow.try_send((vec![0u8], 1, n as u64))
                .unwrap_or_else(|_| panic!("the queue must have room for chunk {n}"));
        }

        let mut subscribers = vec![healthy, slow, gone];
        let chunk = (b"output".to_vec(), 1_u64, 1_u64);
        assert_eq!(
            fan_out(&mut subscribers, chunk),
            1,
            "exactly the subscriber with no room is detached"
        );
        assert_eq!(
            subscribers.len(),
            1,
            "the detached subscriber and the closed one are both gone"
        );

        // The one that remains is the healthy one — proved by the chunk it takes
        // rather than by identity, which senders do not carry.
        assert_eq!(
            healthy_rx
                .try_recv()
                .expect("the subscriber with room got the chunk")
                .0,
            b"output".to_vec()
        );
        subscribers[0]
            .try_send((b"more".to_vec(), 1, 2))
            .expect("the remaining subscriber still has room");
        assert_eq!(
            healthy_rx
                .try_recv()
                .expect("the same subscriber got this one")
                .0,
            b"more".to_vec()
        );
        drop(slow_rx);
    }

    /// A subscriber that is keeping up is never touched, however long the
    /// session runs: the bound is a bound on backlog, not on volume.
    #[tokio::test]
    async fn terminal_output_keeps_a_subscriber_that_keeps_up() {
        let (keeping_up, mut rx) = mpsc::channel(SUBSCRIBER_QUEUE_SLOTS);
        let mut subscribers = vec![keeping_up];

        for n in 0..(SUBSCRIBER_QUEUE_SLOTS * 4) {
            assert_eq!(
                fan_out(&mut subscribers, (b"chunk".to_vec(), 1, n as u64)),
                0,
                "detached at chunk {n}"
            );
            assert_eq!(
                rx.try_recv().expect("the subscriber is draining").0,
                b"chunk".to_vec()
            );
        }
        assert_eq!(subscribers.len(), 1);
    }

    /// The detach above is only a policy if a client ever hears about it.
    ///
    /// A detached subscriber's forwarder has exactly one thing left to do:
    /// close the connection, so the client re-attaches and is handed a redrawn
    /// screen. This is that half, driven end to end through the production
    /// path: `fan_out_peers` evicts the saturated subscriber, and the flag it
    /// sets on the way out is what turns the receiver's end into the verdict
    /// (#1226).
    ///
    /// The socket is not real here and does not need to be: what is asserted is
    /// the *verdict*, and `P2pOutbound::close` is where a verdict becomes a
    /// connection ending.
    #[tokio::test]
    async fn byte_pressure_detaches_only_the_slow_terminal_subscriber() {
        let (slow_tx, _slow_rx) = mpsc::channel::<SubscriberEvent>(SUBSCRIBER_QUEUE_SLOTS);
        let (fast_tx, mut fast_rx) = mpsc::channel::<SubscriberEvent>(SUBSCRIBER_QUEUE_SLOTS);
        let slow_bytes = Arc::new(AtomicUsize::new(0));
        let fast_bytes = Arc::new(AtomicUsize::new(0));
        let slow_flag = Arc::new(AtomicBool::new(false));
        let fast_flag = Arc::new(AtomicBool::new(false));
        let (slow_outbound, _) = P2pOutbound::new();
        let (fast_outbound, _) = P2pOutbound::new();
        let mut peers = vec![
            SessionPeer {
                client_id: "slow".to_owned(),
                subscription_id: None,
                peer_token: Arc::new(()),
                output_ack: test_output_ack(),
                outbound: slow_outbound,
                output_tx: Some(slow_tx),
                issued_flow: Arc::new(StdMutex::new(SubscriberIssuedFlow::new())),
                queued_bytes: Arc::clone(&slow_bytes),
                detached_for_not_draining: Arc::clone(&slow_flag),
            },
            SessionPeer {
                client_id: "fast".to_owned(),
                subscription_id: None,
                peer_token: Arc::new(()),
                output_ack: test_output_ack(),
                outbound: fast_outbound,
                output_tx: Some(fast_tx),
                issued_flow: Arc::new(StdMutex::new(SubscriberIssuedFlow::new())),
                queued_bytes: Arc::clone(&fast_bytes),
                detached_for_not_draining: Arc::clone(&fast_flag),
            },
        ];
        let payload_bytes = SUBSCRIBER_QUEUE_BYTES / 2 + 1;
        assert_eq!(
            fan_out_peers(&mut peers, (vec![b'x'; payload_bytes], 1, 1)),
            0
        );
        assert_eq!(slow_bytes.load(Ordering::Acquire), payload_bytes);
        assert_eq!(fast_bytes.load(Ordering::Acquire), payload_bytes);

        // The healthy client's receiver drains; the slow client's does not.
        let SubscriberEvent::Output((delivered, _, _)) = fast_rx.try_recv().expect("healthy frame")
        else {
            panic!("a live chunk must remain output");
        };
        release_subscriber_bytes(&fast_bytes, delivered.len());
        assert_eq!(fast_bytes.load(Ordering::Acquire), 0);

        assert_eq!(
            fan_out_peers(&mut peers, (vec![b'y'; payload_bytes], 1, 2)),
            1
        );
        assert_eq!(peers.len(), 1);
        assert_eq!(peers[0].client_id, "fast");
        assert!(slow_flag.load(Ordering::Acquire));
        assert!(!fast_flag.load(Ordering::Acquire));
        assert_eq!(fast_bytes.load(Ordering::Acquire), payload_bytes);
        let SubscriberEvent::Output((_, epoch, seq)) =
            fast_rx.try_recv().expect("healthy client progresses")
        else {
            panic!("a live chunk must remain output");
        };
        assert_eq!((epoch, seq), (1, 2));
        release_subscriber_bytes(&fast_bytes, payload_bytes);
        assert_eq!(fast_bytes.load(Ordering::Acquire), 0);
    }

    #[tokio::test]
    async fn oversized_frame_eviction_is_bounded_even_below_slot_capacity() {
        let (tx, mut rx) = mpsc::channel::<SubscriberEvent>(SUBSCRIBER_QUEUE_SLOTS);
        let queued_bytes = Arc::new(AtomicUsize::new(0));
        let detached_for_not_draining = Arc::new(AtomicBool::new(false));
        let (outbound, _) = P2pOutbound::new();
        let mut peers = vec![SessionPeer {
            client_id: "big".to_owned(),
            subscription_id: None,
            peer_token: Arc::new(()),
            output_ack: test_output_ack(),
            outbound,
            output_tx: Some(tx),
            issued_flow: Arc::new(StdMutex::new(SubscriberIssuedFlow::new())),
            queued_bytes: Arc::clone(&queued_bytes),
            detached_for_not_draining: Arc::clone(&detached_for_not_draining),
        }];
        let oversized = vec![b'x'; SUBSCRIBER_QUEUE_BYTES + 1];
        assert_eq!(fan_out_peers(&mut peers, (oversized, 9, 10)), 1);
        assert!(peers.is_empty());
        assert_eq!(queued_bytes.load(Ordering::Acquire), 0);
        assert!(detached_for_not_draining.load(Ordering::Acquire));
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn closed_subscriber_refunds_queued_byte_reservation() {
        let (tx, rx) = mpsc::channel::<SubscriberEvent>(SUBSCRIBER_QUEUE_SLOTS);
        drop(rx);
        let queued_bytes = Arc::new(AtomicUsize::new(0));
        let detached_for_not_draining = Arc::new(AtomicBool::new(false));
        let (outbound, _) = P2pOutbound::new();
        let mut peers = vec![SessionPeer {
            client_id: "closed".to_owned(),
            subscription_id: None,
            peer_token: Arc::new(()),
            output_ack: test_output_ack(),
            outbound,
            output_tx: Some(tx),
            issued_flow: Arc::new(StdMutex::new(SubscriberIssuedFlow::new())),
            queued_bytes: Arc::clone(&queued_bytes),
            detached_for_not_draining: Arc::clone(&detached_for_not_draining),
        }];
        assert_eq!(fan_out_peers(&mut peers, (b"hello".to_vec(), 1, 1)), 0);
        assert!(peers.is_empty());
        assert_eq!(queued_bytes.load(Ordering::Acquire), 0);
        assert!(!detached_for_not_draining.load(Ordering::Acquire));
    }

    #[tokio::test]
    async fn a_fresh_forwarder_waits_for_bootstrap_write() {
        for write_succeeds in [true, false] {
            let (outbound, mut writer) = P2pOutbound::new();
            // Leave Response as the last class served. With both classes
            // ready, the scheduler can now take Stream before Response.
            outbound.send_reply(WsFrame::text("auth ok")).await.unwrap();
            assert_eq!(writer.try_recv().unwrap().message, WsFrame::text("auth ok"));

            let receipt = outbound
                .send_attach_response(WsFrame::text("bootstrap"))
                .await
                .unwrap();
            // A reattach on the same socket could already have old output
            // queued. A fresh forwarder must contribute none until the write.
            outbound
                .send_terminal(WsFrame::text("old live"))
                .await
                .unwrap();
            let (tx, rx) = mpsc::channel(1);
            tx.try_send(SubscriberEvent::Output((b"live".to_vec(), 1, 1)))
                .unwrap();
            drop(tx);
            let mut forward = std::pin::pin!(forward_output(
                rx,
                outbound.clone(),
                "s1".to_string(),
                Arc::new(AtomicBool::new(false)),
                Arc::new(AtomicUsize::new(4)),
                Arc::new(StdMutex::new(SubscriberIssuedFlow::new())),
                Some(receipt),
            ));

            assert!(futures_util::poll!(&mut forward).is_pending());
            assert_eq!(outbound.snapshot().stream_frames, 1);
            assert_eq!(
                writer.try_recv().unwrap().message,
                WsFrame::text("old live")
            );
            let (message, charge) = writer.try_recv().unwrap().into_write_parts();
            assert_eq!(message, WsFrame::text("bootstrap"));
            assert!(
                futures_util::poll!(&mut forward).is_pending(),
                "dequeue is not a socket write"
            );

            if write_succeeds {
                charge.mark_written();
            } else {
                drop(charge);
            }
            assert!(futures_util::poll!(&mut forward).is_ready());
            assert_eq!(
                outbound.snapshot().stream_frames,
                usize::from(write_succeeds)
            );
            if write_succeeds {
                let frame = writer.try_recv().unwrap();
                let output: Message<TerminalOutputPayload> =
                    serde_json::from_str(frame.message.to_text().unwrap()).unwrap();
                assert_eq!(output.payload.stream_seq, Some(1));
            }
            assert!(writer.try_recv().is_err());
        }
    }

    #[tokio::test]
    async fn a_detached_subscriber_closes_the_connection() {
        let (outbound, mut outbound_rx) = P2pOutbound::new();
        // The socket writer is not this test's subject, but the forwarder
        // sends through the outbound queue to it. Drain that queue so a
        // 16 384-event subscriber backlog is moved rather than parked in the
        // terminal lane's stall grace — the production writer does the same.
        // (With the old 64-slot policy the queue and the lane had the same
        // depth, so the forwarder reached the receiver's end by coincidence.)
        let drain = tokio::spawn(async move { while outbound_rx.recv().await.is_some() {} });
        let (tx, rx) = mpsc::channel::<SubscriberEvent>(SUBSCRIBER_QUEUE_SLOTS);
        let detached_for_not_draining = Arc::new(AtomicBool::new(false));
        let queued_bytes = Arc::new(AtomicUsize::new(0));
        let (peer_outbound, _) = P2pOutbound::new();
        let mut peers = vec![SessionPeer {
            client_id: "test-client".to_string(),
            subscription_id: None,
            peer_token: Arc::new(()),
            output_ack: test_output_ack(),
            outbound: peer_outbound,
            output_tx: Some(tx.clone()),
            detached_for_not_draining: Arc::clone(&detached_for_not_draining),
            issued_flow: Arc::new(StdMutex::new(SubscriberIssuedFlow::new())),
            queued_bytes: Arc::clone(&queued_bytes),
        }];

        tokio::spawn(forward_output(
            rx,
            outbound.clone(),
            "s1".to_string(),
            detached_for_not_draining,
            queued_bytes,
            Arc::new(StdMutex::new(SubscriberIssuedFlow::new())),
            None,
        ));

        // Saturate the subscriber queue, then let one more chunk evict it —
        // the production trigger, not a re-enactment of it.
        for n in 0..SUBSCRIBER_QUEUE_SLOTS {
            tx.try_send(SubscriberEvent::Output((b"chunk".to_vec(), 1, n as u64)))
                .expect("room before the bound");
        }
        assert_eq!(
            fan_out_peers(&mut peers, (b"one too many".to_vec(), 1, 0)),
            1,
            "the saturated subscriber is detached"
        );
        assert!(peers.is_empty(), "the eviction removes the peer");
        drop(tx);

        let closed = tokio::time::timeout(Duration::from_secs(5), async {
            while !outbound.is_closed() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        assert!(
            closed.is_ok(),
            "a detached subscriber left the connection open: the client keeps a \
             terminal that has stopped moving, with nothing coming to say so"
        );
        drain.abort();
    }

    /// #2179: the reader must not outlive a closed outbound path.
    ///
    /// The production failure was exactly this wait: the forwarder closed the
    /// outbound after the peer would not drain, the writer was parked in a
    /// socket write that peer was not reading, and the reader went on waiting
    /// for a frame that could never arrive. A live socket cannot be made to
    /// hang on demand, so the race is proved with a stream that never yields:
    /// a live outbound leaves the wait pending, and a closed one resolves it
    /// without a frame.
    #[tokio::test]
    async fn a_closed_outbound_ends_the_read_wait() {
        let (outbound, _rx) = P2pOutbound::new();
        let (_shutdown_tx, mut shutdown) = watch::channel(false);
        let mut silent = futures_util::stream::pending::<
            Result<WsFrame, nession_runtime::ingress::WsTransportError>,
        >();
        assert!(
            tokio::time::timeout(
                Duration::from_millis(50),
                AgentServer::next_frame_or_closed(&mut silent, &outbound, &mut shutdown),
            )
            .await
            .is_err(),
            "a live outbound must not end a reader waiting for a frame"
        );

        outbound.close();
        let ended = tokio::time::timeout(
            Duration::from_secs(1),
            AgentServer::next_frame_or_closed(&mut silent, &outbound, &mut shutdown),
        )
        .await
        .expect("a closed outbound must end the read wait");
        assert!(ended.is_none(), "there is no frame to return");
    }

    /// The #1226 half: the receiver also ends when a newer attach of the same
    /// client *replaces* this peer, and that end must be quiet.
    ///
    /// Driven exactly the way the `already_attached` arm drives it: the peer's
    /// sender is dropped with its flag never set. The old verdict — "the
    /// session is still in the map" — closed the connection here, which is
    /// the bug: the replacement attach's own reply then had no socket left to
    /// arrive on.
    #[tokio::test]
    async fn a_superseded_forwarder_leaves_the_connection_open() {
        let (outbound, _rx) = P2pOutbound::new();
        let (tx, rx) = mpsc::channel::<SubscriberEvent>(SUBSCRIBER_QUEUE_SLOTS);

        tokio::spawn(forward_output(
            rx,
            outbound.clone(),
            "s1".to_string(),
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicUsize::new(0)),
            Arc::new(StdMutex::new(SubscriberIssuedFlow::new())),
            None,
        ));

        // `already_attached` drops the old peer's sender without setting the
        // flag — that is the whole of "replaced, not evicted".
        drop(tx);

        // The forwarder gets its chance to misjudge, then the verdict: still
        // open. An absent close can only be waited out.
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(
            !outbound.is_closed(),
            "a replaced peer's forwarder closed the connection: the attach that \
             superseded it has no socket left to answer on (#1226)"
        );
    }

    /// A terminal lane that never gets room ends the connection rather than
    /// parking a forwarder forever.
    ///
    /// This is `#961`'s backpressure requirement for this socket, end to end:
    /// the queue is bounded, the policy at the bound is stated, and the verdict
    /// reaches the connection. What it replaces is a forwarder parked on an
    /// unbounded socket write — where the *upper* policy (`SUBSCRIBER_QUEUE_SLOTS`
    /// detaching this subscriber) could never be delivered, because the
    /// forwarder never got to observe its own receiver closing.
    ///
    /// The stream class is filled to its frame bound — control's reserved
    /// budget is deliberately not involved — so the forwarder's next terminal
    /// frame has no room and the grace is what decides. The grace is shortened
    /// because waiting out a production number is waiting out the calendar; the
    /// bound still has to be reached first, which is what the fill arranges.
    #[tokio::test]
    async fn a_terminal_forwarder_that_cannot_drain_closes_the_connection() {
        let (outbound, _rx) = P2pOutbound::with_terminal_grace(Duration::from_millis(50));
        // Fill the stream class's reserved frame slots. That is what the
        // forwarder below sends on, so its next send is the one that cannot
        // drain — control's budget is separate and deliberately not involved.
        for _ in 0..crate::server::outbound::STREAM_FRAME_SLOTS {
            outbound
                .send_terminal(WsFrame::Text("x".into()))
                .await
                .expect("a stream frame fits the reserved frame slots");
        }

        let (tx, rx) = mpsc::channel::<SubscriberEvent>(SUBSCRIBER_QUEUE_SLOTS);
        tokio::spawn(forward_output(
            rx,
            outbound.clone(),
            "s1".to_string(),
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicUsize::new(0)),
            Arc::new(StdMutex::new(SubscriberIssuedFlow::new())),
            None,
        ));

        tx.send(SubscriberEvent::Output((b"chunk".to_vec(), 1, 1)))
            .await
            .expect("the chunk is sent");
        let closed = tokio::time::timeout(Duration::from_secs(5), async {
            while !outbound.is_closed() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        assert!(
            closed.is_ok(),
            "a terminal frame waited out the grace and the connection stayed open: \
             the forwarder is parked on a queue nobody is draining"
        );
        assert_eq!(
            outbound.snapshot().stalled_terminals,
            1,
            "the verdict was reached, and the counter is where it is visible"
        );
    }

    #[tokio::test]
    async fn test_session_list_request() {
        let (addr, handle, auth) = start_test_server_on(18081).await;
        let (mut sink, mut stream) = connect_client(&auth, addr).await;

        let req = new_message(msg_types::SESSION_LIST, serde_json::json!({}));
        let resp: Message<serde_json::Value> = send_and_receive(&mut sink, &mut stream, &req).await;

        assert_eq!(resp.msg_type, msg_types::OK);
        assert_eq!(resp.id, req.id);
        // The response should contain a `sessions` field (may be empty).
        assert!(resp.payload.get("sessions").is_some());

        handle.shutdown().await.ok();
    }

    #[tokio::test]
    async fn test_session_create_and_kill() {
        let (addr, handle, auth) = start_test_server_on(18082).await;
        let (mut sink, mut stream) = connect_client(&auth, addr).await;

        let session = TestSession::new("srv-create-kill");
        let session_name = session.name().to_string();

        // Pre-clean any session left over from a previous crashed/aborted run
        // so the create below doesn't hit a duplicate-name failure.
        SessionManager::new().kill_session(&session_name).await.ok();

        // Create a session.
        let create_payload = SessionCreatePayload {
            name: session_name.clone(),
            width: 80,
            height: 24,
            working_dir: None,
            env_snapshots: Vec::new(),
            binding_profiles: Vec::new(),
            binding_revision: None,
            terminal_cols: None,
            sandbox: None,
            managed: None,
            initial_metadata: None,
            parent: None,
        };
        let create_req = new_message(msg_types::SESSION_CREATE, create_payload);
        let create_resp: Message<SessionCreateResponse> =
            send_and_receive(&mut sink, &mut stream, &create_req).await;

        assert_eq!(create_resp.msg_type, msg_types::OK);
        assert_eq!(create_resp.payload.name, session_name);

        // Kill the session (legacy name-addressed wire).
        let kill_payload = SessionKillPayload {
            name: session_name.clone(),
            expected_instance_id: None,
        };
        let kill_req = new_message(msg_types::SESSION_KILL, kill_payload);
        let kill_resp: Message<SessionKillResponse> =
            send_and_receive(&mut sink, &mut stream, &kill_req).await;

        assert_eq!(kill_resp.msg_type, msg_types::OK);
        assert_eq!(kill_resp.payload.name, session_name);

        handle.shutdown().await.ok();
    }

    #[tokio::test]
    async fn test_client_attach_detach() {
        let (addr, handle, auth) = start_test_server_on(18083).await;

        // Create a real tmux session first so attach has something to
        // connect to.
        let tmux = SessionManager::new();
        let session = TestSession::new("srv-attach");
        let session_name = session.name().to_string();
        // Pre-clean any session left over from a previous crashed/aborted run
        // so the test is re-entrant (tmux rejects a duplicate session name).
        tmux.kill_session(&session_name).await.ok();
        tmux.create_session(&session_name, 80, 24, "/tmp", &[])
            .await
            .unwrap();

        // The dial comes after the session does: the credential it presents is
        // bound to `session_name`, which is generated per run.
        let (mut sink, mut stream) = connect_client(&auth, addr).await;

        // Attach via WebSocket.
        let attach_payload = ClientAttachPayload {
            session_name: session_name.to_string(),
            width: 80,
            height: 24,
            // Stated, therefore authoritative: these tests mean the size they
            // write, which is what a client predating the field says by saying
            // nothing (#1265).
            size_known: None,
            env_snapshots: Vec::new(),
            needs_bootstrap: None,
            subscription_id: None,
        };
        let attach_req = new_message(msg_types::CLIENT_ATTACH, attach_payload);
        let attach_resp: Message<ClientAttachResponse> =
            send_and_receive(&mut sink, &mut stream, &attach_req).await;

        assert_eq!(attach_resp.msg_type, msg_types::OK);
        assert_eq!(attach_resp.payload.session_name, session_name);

        // Detach.
        let detach_payload = ClientDetachPayload {
            session_name: session_name.to_string(),
        };
        let detach_req = new_message(msg_types::CLIENT_DETACH, detach_payload);
        let detach_resp: Message<ClientDetachResponse> =
            send_and_receive(&mut sink, &mut stream, &detach_req).await;

        assert_eq!(detach_resp.msg_type, msg_types::OK);
        assert_eq!(detach_resp.payload.session_name, session_name);

        // Cleanup the tmux session.
        tmux.kill_session(&session_name).await.ok();
        handle.shutdown().await.ok();
    }

    #[tokio::test]
    async fn test_terminal_io_flow() {
        let (addr, handle, auth) = start_test_server_on(18084).await;

        let tmux = SessionManager::new();
        let session = TestSession::new("srv-io");
        let session_name = session.name().to_string();
        tmux.kill_session(&session_name).await.ok();
        tmux.create_session(&session_name, 80, 24, "/tmp", &[])
            .await
            .unwrap();

        // The dial comes after the session does: the credential it presents is
        // bound to `session_name`, which is generated per run.
        let (mut sink, mut stream) = connect_client(&auth, addr).await;

        // Attach.
        let attach_payload = ClientAttachPayload {
            session_name: session_name.to_string(),
            width: 80,
            height: 24,
            // Stated, therefore authoritative: these tests mean the size they
            // write, which is what a client predating the field says by saying
            // nothing (#1265).
            size_known: None,
            env_snapshots: Vec::new(),
            needs_bootstrap: None,
            subscription_id: None,
        };
        let attach_req = new_message(msg_types::CLIENT_ATTACH, attach_payload);
        let attach_resp: Message<ClientAttachResponse> =
            send_and_receive(&mut sink, &mut stream, &attach_req).await;
        assert_eq!(attach_resp.msg_type, msg_types::OK);

        // Send terminal input immediately — a post-attach sleep breaks macOS PTY
        // writes (EIO) while Linux CI tolerates either timing.
        use base64::Engine;
        let input_data = base64::engine::general_purpose::STANDARD.encode(b"echo hello\n");
        let input_payload = TerminalInputPayload {
            session_name: session_name.to_string(),
            data: input_data,
            control_generation: None,
            input_epoch: None,
            seq_start: None,
            seq_end: None,
        };
        let input_req = new_message(msg_types::TERMINAL_INPUT, input_payload);
        let input_resp: Message<OkPayload> =
            send_and_receive(&mut sink, &mut stream, &input_req).await;
        assert_eq!(input_resp.msg_type, msg_types::OK);

        // Wait for the shell to echo and produce output.
        // Increased from 1s — under LLVM instrumentation the shell startup
        // and command execution are slower.
        tokio::time::sleep(std::time::Duration::from_millis(2000)).await;

        // Read a terminal output message from the stream.
        let mut got_output = false;
        // Increased from 5s — under LLVM instrumentation terminal I/O is slower.
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
        while tokio::time::Instant::now() < deadline {
            match tokio::time::timeout(std::time::Duration::from_secs(2), stream.next()).await {
                Ok(Some(Ok(WsMessage::Text(text)))) => {
                    let msg: Message<serde_json::Value> = serde_json::from_str(&text).unwrap();
                    if msg.msg_type == msg_types::TERMINAL_OUTPUT {
                        let data_b64 = msg.payload.get("data").unwrap().as_str().unwrap();
                        let decoded = base64::engine::general_purpose::STANDARD
                            .decode(data_b64)
                            .unwrap();
                        let output_str = String::from_utf8_lossy(&decoded);
                        if output_str.contains("hello") {
                            got_output = true;
                            break;
                        }
                    }
                }
                Ok(Some(Ok(_))) => continue,
                _ => break,
            }
        }

        // Detach and clean up.
        let detach_payload = ClientDetachPayload {
            session_name: session_name.to_string(),
        };
        let detach_req = new_message(msg_types::CLIENT_DETACH, detach_payload);
        let _ = send_and_receive::<_, serde_json::Value>(&mut sink, &mut stream, &detach_req).await;

        tmux.kill_session(&session_name).await.ok();
        handle.shutdown().await.ok();

        assert!(
            got_output,
            "expected to receive terminal output containing 'hello'"
        );
    }

    #[tokio::test]
    async fn test_unknown_message_type_returns_error() {
        let (addr, handle, auth) = start_test_server_on(18085).await;
        let (mut sink, mut stream) = connect_client(&auth, addr).await;

        let req: Message<serde_json::Value> = Message {
            msg_type: "unknown.type".to_string(),
            id: "test-unknown".to_string(),
            timestamp: now_timestamp(),
            payload: serde_json::json!({}),
        };
        let resp: Message<ErrorPayload> = send_and_receive(&mut sink, &mut stream, &req).await;

        assert_eq!(resp.msg_type, msg_types::ERROR);
        assert_eq!(resp.id, "test-unknown");
        assert_eq!(resp.payload.code, "unknown_message_type");

        handle.shutdown().await.ok();
    }

    #[tokio::test]
    async fn test_capture_preview_lines_zero_rejected() {
        let (addr, handle, auth) = start_test_server_on(0).await;
        let (mut sink, mut stream) = connect_client(&auth, addr).await;

        let payload = SessionCapturePreviewPayload {
            session_name: "any".to_string(),
            lines: 0,
        };
        let req = new_message(msg_types::SESSION_CAPTURE_PREVIEW, payload);
        let resp: Message<ErrorPayload> = send_and_receive(&mut sink, &mut stream, &req).await;

        assert_eq!(resp.msg_type, msg_types::ERROR);
        assert_eq!(resp.payload.code, "invalid_lines");

        handle.shutdown().await.ok();
    }

    #[tokio::test]
    async fn test_capture_preview_lines_too_large_rejected() {
        let (addr, handle, auth) = start_test_server_on(0).await;
        let (mut sink, mut stream) = connect_client(&auth, addr).await;

        let payload = SessionCapturePreviewPayload {
            session_name: "any".to_string(),
            lines: 200_000,
        };
        let req = new_message(msg_types::SESSION_CAPTURE_PREVIEW, payload);
        let resp: Message<ErrorPayload> = send_and_receive(&mut sink, &mut stream, &req).await;

        assert_eq!(resp.msg_type, msg_types::ERROR);
        assert_eq!(resp.payload.code, "lines_too_large");

        handle.shutdown().await.ok();
    }

    #[tokio::test]
    async fn test_capture_preview_unknown_session_returns_error() {
        let (addr, handle, auth) = start_test_server_on(0).await;
        let (mut sink, mut stream) = connect_client(&auth, addr).await;

        let payload = SessionCapturePreviewPayload {
            session_name: "nession-test-does-not-exist-xyz".to_string(),
            lines: 100,
        };
        let req = new_message(msg_types::SESSION_CAPTURE_PREVIEW, payload);
        let resp: Message<ErrorPayload> = send_and_receive(&mut sink, &mut stream, &req).await;

        assert_eq!(resp.msg_type, msg_types::ERROR);
        assert_eq!(resp.payload.code, "capture_failed");

        handle.shutdown().await.ok();
    }

    #[tokio::test]
    async fn test_capture_preview_valid_request_returns_base64() {
        let (addr, handle, auth) = start_test_server_on(0).await;

        let tmux = SessionManager::new();
        let session = TestSession::new("srv-preview");
        let session_name = session.name().to_string();
        tmux.kill_session(&session_name).await.ok();
        tmux.create_session(&session_name, 80, 24, "/tmp", &[])
            .await
            .unwrap();
        crate::tmux::ops::TmuxDep::global()
            .ops()
            .send_keys(&session_name, "echo hello-from-preview")
            .await
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;

        // The dial comes after the session does: the credential it presents is
        // bound to `session_name`, which is generated per run.
        let (mut sink, mut stream) = connect_client(&auth, addr).await;

        let payload = SessionCapturePreviewPayload {
            session_name: session_name.clone(),
            lines: 100,
        };
        let req = new_message(msg_types::SESSION_CAPTURE_PREVIEW, payload);
        let resp: Message<SessionCapturePreviewResponse> =
            send_and_receive(&mut sink, &mut stream, &req).await;

        assert_eq!(resp.msg_type, msg_types::OK);
        assert!(!resp.payload.ansi_b64.is_empty());
        // Decode and check for the marker text.
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(&resp.payload.ansi_b64)
            .expect("valid base64");
        let text = String::from_utf8_lossy(&decoded);
        assert!(
            text.contains("hello-from-preview"),
            "expected decoded output to contain marker, got: {text:?}"
        );

        tmux.kill_session(&session_name).await.ok();
        handle.shutdown().await.ok();
    }

    /// A ping is answered with a pong — and the test says only that, because
    /// the two are independent one-way messages rather than a request and its
    /// reply. Nothing in the protocol pairs them; what `send_and_receive` does
    /// here is wait for *a* frame, and the id it filters on is the envelope's
    /// id echoed by the sender, not a correlation the receiver derives.
    #[tokio::test]
    async fn a_control_ping_is_met_with_a_control_pong() {
        let (addr, handle, auth) = start_test_server_on(18092).await;
        let (mut sink, mut stream) = connect_client(&auth, addr).await;

        let req: Message<serde_json::Value> = Message {
            msg_type: msg_types::CONTROL_PING.to_string(),
            id: "ka-test-123".to_string(),
            timestamp: now_timestamp(),
            payload: serde_json::json!({}),
        };
        let resp: Message<serde_json::Value> = send_and_receive(&mut sink, &mut stream, &req).await;

        assert_eq!(resp.msg_type, msg_types::CONTROL_PONG);
        assert_eq!(resp.id, "ka-test-123");

        handle.shutdown().await.ok();
    }

    /// Every runtime handles every control wire, and the peer-to-peer socket is
    /// one of the three runtimes. The two wires below are the ones this socket
    /// handles without writing anything back — control has no reply mechanism —
    /// and the assertion is that neither is answered *and* neither is refused
    /// as an unknown message, which is what `dispatch_p2p` does with a wire it
    /// does not carry.
    #[tokio::test]
    async fn the_other_control_wires_are_handled_and_answered_with_silence() {
        // The argument is vestigial — `start_test_server_on` ignores it and
        // binds `127.0.0.1:0` — so it is `0` rather than a number that reads
        // like a real port.
        let (addr, handle, auth) = start_test_server_on(0).await;
        let (mut sink, mut stream) = connect_client(&auth, addr).await;

        for wire in [msg_types::CONTROL_PONG, msg_types::CONTROL_HEARTBEAT] {
            let req: Message<serde_json::Value> = Message {
                msg_type: wire.to_string(),
                id: format!("ctl-{wire}"),
                timestamp: now_timestamp(),
                payload: serde_json::json!({}),
            };
            sink.send(WsMessage::Text(serde_json::to_string(&req).unwrap()))
                .await
                .unwrap();

            // Nothing may come back. An unhandled wire would be answered with
            // `unknown_message_type` — which is the arm `dispatch_p2p` has for
            // a name it does not carry — so silence is exactly the evidence
            // wanted, and a follow-up ping would not have supplied it: a
            // refusal carries the *control* frame's id and so would be skipped
            // on the way to the pong.
            let quiet =
                tokio::time::timeout(std::time::Duration::from_millis(250), stream.next()).await;
            assert!(
                quiet.is_err(),
                "`{wire}` was answered, but a control wire has no reply"
            );

            // …and the socket is still usable, so the arm consumed the frame
            // rather than wedging the loop.
            let ping: Message<serde_json::Value> = Message {
                msg_type: msg_types::CONTROL_PING.to_string(),
                id: format!("after-{wire}"),
                timestamp: now_timestamp(),
                payload: serde_json::json!({}),
            };
            let pong: Message<serde_json::Value> =
                send_and_receive(&mut sink, &mut stream, &ping).await;
            assert_eq!(pong.msg_type, msg_types::CONTROL_PONG);
            assert_eq!(pong.id, format!("after-{wire}"));
        }

        handle.shutdown().await.ok();
    }

    #[tokio::test]
    async fn test_invalid_json_returns_error() {
        let (addr, handle, auth) = start_test_server_on(18086).await;
        let (mut sink, mut stream) = connect_client(&auth, addr).await;

        sink.send(WsMessage::Text("not valid json".to_string()))
            .await
            .unwrap();

        let msg = stream.next().await.unwrap().unwrap();
        match msg {
            WsMessage::Text(text) => {
                let resp: Message<ErrorPayload> = serde_json::from_str(&text).unwrap();
                assert_eq!(resp.msg_type, msg_types::ERROR);
                assert_eq!(resp.payload.code, "parse_error");
            }
            other => panic!("expected text frame, got {other:?}"),
        }

        handle.shutdown().await.ok();
    }

    #[tokio::test]
    async fn test_file_list_root() {
        let (addr, handle, auth) = start_test_server_on(18087).await;
        let (mut sink, mut stream) = connect_client(&auth, addr).await;

        let req = new_message(
            msg_types::FILE_LIST,
            FileListPayload {
                path: "".to_string(),
            },
        );
        let resp: Message<serde_json::Value> = send_and_receive(&mut sink, &mut stream, &req).await;
        assert_eq!(resp.msg_type, msg_types::OK);
        assert!(resp.payload.get("entries").is_some());

        handle.shutdown().await.ok();
    }

    #[tokio::test]
    async fn test_file_write_and_read_roundtrip() {
        let (addr, handle, auth) = start_test_server_on(18088).await;
        let (mut sink, mut stream) = connect_client(&auth, addr).await;

        let content = b"nession file test";
        let b64 = base64::engine::general_purpose::STANDARD.encode(content);
        let write_req = new_message(
            msg_types::FILE_WRITE,
            FileWritePayload {
                path: "roundtrip_test.txt".to_string(),
                content: b64,
                expected_revision: None,
                create_only: false,
            },
        );
        let write_resp: Message<FileWriteResponse> =
            send_and_receive(&mut sink, &mut stream, &write_req).await;
        assert_eq!(write_resp.msg_type, msg_types::OK);
        assert!(write_resp.payload.written > 0);

        let read_req = new_message(
            msg_types::FILE_READ,
            FileReadPayload {
                path: "roundtrip_test.txt".to_string(),
                offset: None,
                limit: None,
            },
        );
        let read_resp: Message<FileData> =
            send_and_receive(&mut sink, &mut stream, &read_req).await;
        assert_eq!(read_resp.msg_type, msg_types::OK);
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(&read_resp.payload.content)
            .unwrap();
        assert_eq!(&decoded, content);

        handle.shutdown().await.ok();
    }

    #[tokio::test]
    async fn test_file_list_then_read_roundtrip() {
        let (addr, handle, auth) = start_test_server_on(18091).await;
        let (mut sink, mut stream) = connect_client(&auth, addr).await;

        // 1. Write a file.
        let content = b"roundtrip via list_dir path";
        let b64 = base64::engine::general_purpose::STANDARD.encode(content);
        let write_req = new_message(
            msg_types::FILE_WRITE,
            FileWritePayload {
                path: "rt/from_list.txt".to_string(),
                content: b64,
                expected_revision: None,
                create_only: false,
            },
        );
        let write_resp: Message<FileWriteResponse> =
            send_and_receive(&mut sink, &mut stream, &write_req).await;
        assert_eq!(write_resp.msg_type, msg_types::OK);

        // 2. List the directory to get entry paths.
        let list_req = new_message(
            msg_types::FILE_LIST,
            FileListPayload {
                path: "rt".to_string(),
            },
        );
        let list_resp: Message<serde_json::Value> =
            send_and_receive(&mut sink, &mut stream, &list_req).await;
        assert_eq!(list_resp.msg_type, msg_types::OK);

        let entries = list_resp
            .payload
            .get("entries")
            .and_then(|v| v.as_array())
            .expect("entries should be an array");
        assert_eq!(entries.len(), 1);
        let entry_path = entries[0]
            .get("path")
            .and_then(|v| v.as_str())
            .expect("entry should have a path");
        // Path must be relative, not absolute.
        assert_eq!(entry_path, "rt/from_list.txt");

        // full_path carries the absolute on-disk path for "copy full path".
        let full_path = entries[0]
            .get("full_path")
            .and_then(|v| v.as_str())
            .expect("entry should have a full_path");
        assert!(
            full_path.starts_with('/'),
            "full_path must be absolute: {full_path}"
        );
        assert!(
            full_path.ends_with("/rt/from_list.txt"),
            "full_path must reference the entry: {full_path}"
        );

        // 3. Read the file using the path returned by list_dir.
        let read_req = new_message(
            msg_types::FILE_READ,
            FileReadPayload {
                path: entry_path.to_string(),
                offset: None,
                limit: None,
            },
        );
        let read_resp: Message<FileData> =
            send_and_receive(&mut sink, &mut stream, &read_req).await;
        assert_eq!(read_resp.msg_type, msg_types::OK);
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(&read_resp.payload.content)
            .unwrap();
        assert_eq!(&decoded, content);

        // 4. Delete using the path from list_dir.
        let del_req = new_message(
            msg_types::FILE_DELETE,
            FileDeletePayload {
                path: entry_path.to_string(),
                recursive: false,
            },
        );
        let del_resp: Message<serde_json::Value> =
            send_and_receive(&mut sink, &mut stream, &del_req).await;
        assert_eq!(del_resp.msg_type, msg_types::OK);
        assert!(del_resp
            .payload
            .get("success")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false));

        handle.shutdown().await.ok();
    }

    #[tokio::test]
    async fn test_file_delete() {
        let (addr, handle, auth) = start_test_server_on(18089).await;
        let (mut sink, mut stream) = connect_client(&auth, addr).await;

        let b64 = base64::engine::general_purpose::STANDARD.encode(b"to delete");
        let write_req = new_message(
            msg_types::FILE_WRITE,
            FileWritePayload {
                path: "to_delete.txt".to_string(),
                content: b64,
                expected_revision: None,
                create_only: false,
            },
        );
        let _: Message<FileWriteResponse> =
            send_and_receive(&mut sink, &mut stream, &write_req).await;

        let del_req = new_message(
            msg_types::FILE_DELETE,
            FileDeletePayload {
                path: "to_delete.txt".to_string(),
                recursive: false,
            },
        );
        let del_resp: Message<serde_json::Value> =
            send_and_receive(&mut sink, &mut stream, &del_req).await;
        assert_eq!(del_resp.msg_type, msg_types::OK);
        assert!(del_resp
            .payload
            .get("success")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false));

        let read_req = new_message(
            msg_types::FILE_READ,
            FileReadPayload {
                path: "to_delete.txt".to_string(),
                offset: None,
                limit: None,
            },
        );
        let read_resp: Message<ErrorPayload> =
            send_and_receive(&mut sink, &mut stream, &read_req).await;
        assert_eq!(read_resp.msg_type, msg_types::ERROR);

        handle.shutdown().await.ok();
    }

    #[tokio::test]
    async fn test_file_permission_denied_on_escape() {
        let (addr, handle, auth) = start_test_server_on(18090).await;
        let (mut sink, mut stream) = connect_client(&auth, addr).await;

        let req = new_message(
            msg_types::FILE_READ,
            FileReadPayload {
                path: "../etc/passwd".to_string(),
                offset: None,
                limit: None,
            },
        );
        let resp: Message<ErrorPayload> = send_and_receive(&mut sink, &mut stream, &req).await;
        assert_eq!(resp.msg_type, msg_types::ERROR);
        assert!(resp.payload.code == "permission_denied" || resp.payload.code == "io_error");

        handle.shutdown().await.ok();
    }

    #[tokio::test]
    async fn test_file_create_dir() {
        let (addr, handle, auth) = start_test_server_on(18093).await;
        let (mut sink, mut stream) = connect_client(&auth, addr).await;

        // Create a nested directory
        let create_req = new_message(
            msg_types::FILE_CREATE_DIR,
            FileCreateDirPayload {
                path: "test_dir/sub_dir".to_string(),
                create_only: false,
            },
        );
        let create_resp: Message<serde_json::Value> =
            send_and_receive(&mut sink, &mut stream, &create_req).await;
        assert_eq!(create_resp.msg_type, msg_types::OK);
        assert!(create_resp
            .payload
            .get("success")
            .unwrap()
            .as_bool()
            .unwrap());

        // Verify directory exists by listing it
        let list_req = new_message(
            msg_types::FILE_LIST,
            FileListPayload {
                path: "test_dir/sub_dir".to_string(),
            },
        );
        let list_resp: Message<serde_json::Value> =
            send_and_receive(&mut sink, &mut stream, &list_req).await;
        assert_eq!(list_resp.msg_type, msg_types::OK);

        // Clean up
        let del_req = new_message(
            msg_types::FILE_DELETE,
            FileDeletePayload {
                path: "test_dir/sub_dir".to_string(),
                recursive: true,
            },
        );
        let _ = send_and_receive::<_, serde_json::Value>(&mut sink, &mut stream, &del_req).await;
        let del_req = new_message(
            msg_types::FILE_DELETE,
            FileDeletePayload {
                path: "test_dir".to_string(),
                recursive: true,
            },
        );
        let _ = send_and_receive::<_, serde_json::Value>(&mut sink, &mut stream, &del_req).await;

        handle.shutdown().await.ok();
    }

    #[tokio::test]
    async fn test_file_rename() {
        let (addr, handle, auth) = start_test_server_on(18094).await;
        let (mut sink, mut stream) = connect_client(&auth, addr).await;

        // Write a file
        let content = b"rename test";
        let b64 = base64::engine::general_purpose::STANDARD.encode(content);
        let write_req = new_message(
            msg_types::FILE_WRITE,
            FileWritePayload {
                path: "old_name.txt".to_string(),
                content: b64,
                expected_revision: None,
                create_only: false,
            },
        );
        let _ = send_and_receive::<_, FileWriteResponse>(&mut sink, &mut stream, &write_req).await;

        // Rename the file
        let rename_req = new_message(
            msg_types::FILE_RENAME,
            FileRenamePayload {
                from: "old_name.txt".to_string(),
                to: "new_name.txt".to_string(),
                no_replace: false,
            },
        );
        let rename_resp: Message<serde_json::Value> =
            send_and_receive(&mut sink, &mut stream, &rename_req).await;
        assert_eq!(rename_resp.msg_type, msg_types::OK);
        assert!(rename_resp
            .payload
            .get("success")
            .unwrap()
            .as_bool()
            .unwrap());

        // Read from new location
        let read_req = new_message(
            msg_types::FILE_READ,
            FileReadPayload {
                path: "new_name.txt".to_string(),
                offset: None,
                limit: None,
            },
        );
        let read_resp: Message<FileData> =
            send_and_receive(&mut sink, &mut stream, &read_req).await;
        assert_eq!(read_resp.msg_type, msg_types::OK);
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(&read_resp.payload.content)
            .unwrap();
        assert_eq!(&decoded, content);

        // Clean up
        let del_req = new_message(
            msg_types::FILE_DELETE,
            FileDeletePayload {
                path: "new_name.txt".to_string(),
                recursive: false,
            },
        );
        let _ = send_and_receive::<_, serde_json::Value>(&mut sink, &mut stream, &del_req).await;

        handle.shutdown().await.ok();
    }

    #[tokio::test]
    async fn test_terminal_input_invalid_base64() {
        let (addr, handle, auth) = start_test_server_on(18095).await;

        let tmux = SessionManager::new();
        let session = TestSession::new("srv-invalid-b64");
        let session_name = session.name().to_string();
        tmux.kill_session(&session_name).await.ok();
        tmux.create_session(&session_name, 80, 24, "/tmp", &[])
            .await
            .unwrap();

        // The dial comes after the session does: the credential it presents is
        // bound to `session_name`, which is generated per run.
        let (mut sink, mut stream) = connect_client(&auth, addr).await;

        // Attach first
        let attach_payload = ClientAttachPayload {
            session_name: session_name.to_string(),
            width: 80,
            height: 24,
            // Stated, therefore authoritative: these tests mean the size they
            // write, which is what a client predating the field says by saying
            // nothing (#1265).
            size_known: None,
            env_snapshots: Vec::new(),
            needs_bootstrap: None,
            subscription_id: None,
        };
        let attach_req = new_message(msg_types::CLIENT_ATTACH, attach_payload);
        let _ = send_and_receive::<_, serde_json::Value>(&mut sink, &mut stream, &attach_req).await;

        // Send invalid base64 data
        let input_payload = TerminalInputPayload {
            session_name: session_name.to_string(),
            data: "!!!not-valid-base64!!!".to_string(),
            control_generation: None,
            input_epoch: None,
            seq_start: None,
            seq_end: None,
        };
        let input_req = new_message(msg_types::TERMINAL_INPUT, input_payload);
        let input_resp: Message<ErrorPayload> =
            send_and_receive(&mut sink, &mut stream, &input_req).await;
        assert_eq!(input_resp.msg_type, msg_types::ERROR);
        assert_eq!(input_resp.payload.code, "decode_error");

        // Clean up
        let detach_payload = ClientDetachPayload {
            session_name: session_name.to_string(),
        };
        let detach_req = new_message(msg_types::CLIENT_DETACH, detach_payload);
        let _ = send_and_receive::<_, serde_json::Value>(&mut sink, &mut stream, &detach_req).await;

        tmux.kill_session(&session_name).await.ok();
        handle.shutdown().await.ok();
    }

    #[test]
    fn test_extract_session_name_with_agent_prefix() {
        assert_eq!(extract_session_name("agent1:mysession"), "mysession");
    }

    #[test]
    fn test_extract_session_name_without_prefix_is_tolerated() {
        // Internal callers may already hold a tmux name; the scoped-id refusal
        // is what closes the opaque-id-as-name path.
        assert_eq!(extract_session_name("mysession"), "mysession");
    }

    #[test]
    fn test_extract_session_name_refuses_a_scoped_id() {
        let route = nession_protocol::contracts::session::v1::SessionRoute::scoped(
            "agent-a",
            "work",
            "srv_0123456789abcdef0123456789abcdef",
            "$42",
            Some("0f14a5f7-6f2e-4f4b-9a4c-2d3f6c1b8e90".to_string()),
        );
        let id =
            nession_protocol::contracts::session::v1::encode_session_id(&route).expect("encode");
        assert_eq!(
            extract_session_name(&id),
            "",
            "a scoped id is not a legacy name"
        );
    }

    #[test]
    fn test_extract_session_name_multiple_colons() {
        // Should take everything after the first colon
        assert_eq!(extract_session_name("agent:session:extra"), "session:extra");
    }

    #[test]
    fn test_make_response_echoes_request_id() {
        let resp = make_response(
            "req-123",
            msg_types::OK,
            OkPayload {
                message: "done".into(),
            },
        );
        assert_eq!(resp.msg_type, msg_types::OK);
        assert_eq!(resp.id, "req-123");
        assert_eq!(resp.payload.message, "done");
        assert!(resp.timestamp > 0);
    }

    #[test]
    fn test_make_error() {
        let resp = make_error("req-456", "not_found", "thing missing");
        assert_eq!(resp.msg_type, msg_types::ERROR);
        assert_eq!(resp.id, "req-456");
        assert_eq!(resp.payload.code, "not_found");
        assert_eq!(resp.payload.message, "thing missing");
    }

    #[test]
    fn test_make_ok() {
        let resp = make_ok("req-789", "success!");
        assert_eq!(resp.msg_type, msg_types::OK);
        assert_eq!(resp.id, "req-789");
        assert_eq!(resp.payload.message, "success!");
    }

    #[test]
    fn test_now_timestamp_is_recent() {
        let ts = now_timestamp();
        // Should be after 2024-01-01
        assert!(ts > 1_704_067_200);
    }

    #[test]
    fn test_new_message_structure() {
        // not-protocol: this test is about the envelope, not about any wire.
        let msg = new_message("test.type", serde_json::json!({"key": "value"}));
        assert_eq!(msg.msg_type, "test.type");
        assert!(!msg.id.is_empty());
        assert!(uuid::Uuid::parse_str(&msg.id).is_ok());
    }

    #[test]
    fn test_session_create_payload_defaults() {
        let json = serde_json::json!({"name": "test"});
        let p: SessionCreatePayload = serde_json::from_value(json).unwrap();
        assert_eq!(p.name, "test");
        assert_eq!(p.width, 80);
        assert_eq!(p.height, 24);
    }

    #[test]
    fn test_client_attach_payload_defaults() {
        let json = serde_json::json!({"session_name": "s"});
        let p: ClientAttachPayload = serde_json::from_value(json).unwrap();
        assert_eq!(p.session_name, "s");
        assert_eq!(p.width, 80);
        assert_eq!(p.height, 24);
        assert!(p.env_snapshots.is_empty());
        // The placeholder's columns are still authoritative to a client that
        // says nothing about them: absence is the *old* meaning, and every
        // client written before `size_known` sends exactly this (#1265).
        assert_eq!(p.size_known, None);
        assert!(p.size_is_authoritative());
    }

    /// The one thing a client can say that changes how its size is treated.
    ///
    /// Without this, the field could be inverted (or read as `unwrap_or(false)`)
    /// and every test above would still pass while an unmeasured client went
    /// back to resizing the shared window to 80×24 (#1265).
    #[test]
    fn an_unmeasured_size_is_the_only_one_that_is_not_authoritative() {
        let read = |known: Option<bool>| {
            let mut json = serde_json::json!({"session_name": "s", "width": 120, "height": 40});
            if let Some(known) = known {
                json["size_known"] = serde_json::json!(known);
            }
            let p: ClientAttachPayload = serde_json::from_value(json).unwrap();
            p.size_is_authoritative()
        };
        assert!(read(None), "absent must preserve the old meaning");
        assert!(read(Some(true)));
        assert!(!read(Some(false)));
    }

    /// The decision the two attach arms make (#1265, #2487).
    ///
    /// Width is the Session's: an existing pane's columns win even over a
    /// measured client, and only rows follow the client. `Some(false)` is what
    /// a page that has not laid its Terminal out says, and the pane's height is
    /// what it must get: the alternative is resizing the **shared** window to
    /// the payload's placeholder and back, which repaints an inline-drawing
    /// application into the scrollback the user reads.
    ///
    /// A missing pane means this attach creates the Session. A measured client
    /// states the creation size (the relay path states the Server's configured
    /// width); an unmeasured client cannot have chosen one, so the configured
    /// width is used instead of the payload placeholder.
    #[test]
    fn attach_width_is_the_sessions_and_only_rows_follow_the_client() {
        let stated = (80, 24);
        let configured = 88;
        assert_eq!(
            choose_attach_size(true, stated, Some((101, 31)), configured),
            (101, 24),
            "an existing pane keeps its columns; the measured client owns rows"
        );
        assert_eq!(
            choose_attach_size(false, stated, Some((101, 31)), configured),
            (101, 31),
            "an unmeasured attach kept the placeholder instead of inheriting"
        );
        assert_eq!(
            choose_attach_size(true, stated, None, configured),
            stated,
            "a measured client creating the Session states its width"
        );
        assert_eq!(
            choose_attach_size(false, stated, None, configured),
            (configured, 24),
            "an unmeasured client did not choose a width; the configured one is"
        );
    }

    #[test]
    fn test_client_attach_payload_with_env_snapshots() {
        let json = serde_json::json!({
            "session_name": "s",
            "width": 120,
            "height": 40,
            "env_snapshots": [{
                "name": "test.env",
                "source": "server",
                "vars": [["KEY", "VAL"]],
                "warnings": []
            }]
        });
        let p: ClientAttachPayload = serde_json::from_value(json).unwrap();
        assert_eq!(p.env_snapshots.len(), 1);
        assert_eq!(p.env_snapshots[0].name, "test.env");
        assert_eq!(
            p.env_snapshots[0].vars[0],
            ("KEY".to_string(), "VAL".to_string())
        );
    }

    #[test]
    fn test_web_session_attach_default_mode() {
        let json = serde_json::json!({"session_id": "a:b"});
        let p: WebSessionAttachPayload = serde_json::from_value(json).unwrap();
        assert_eq!(p.preferred_mode, "p2p");
    }

    #[tokio::test]
    async fn test_web_ui_client_auth() {
        let (addr, handle, _auth) = start_test_server_on(18096).await;
        // Raw dial: this test is the handshake itself, so it must send the
        // first frame rather than start from an already-authenticated socket.
        let (mut sink, mut stream) = dial_plain(addr).await;

        let auth_payload = ClientAuthPayload {
            auth_token: TEST_AGENT_TOKEN.into(),
            client_id: Some("my-client-id".to_string()),
            capabilities: Vec::new(),
        };
        let req = new_message(msg_types::CLIENT_AUTH, auth_payload);
        let resp: Message<AuthResponsePayload> =
            send_and_receive(&mut sink, &mut stream, &req).await;

        assert_eq!(resp.msg_type, msg_types::OK);
        assert_eq!(resp.payload.status, "success");
        assert_eq!(resp.payload.client_id.as_deref(), Some("my-client-id"));

        handle.shutdown().await.ok();
    }

    #[tokio::test]
    async fn test_web_ui_client_auth_generates_id() {
        let (addr, handle, _auth) = start_test_server_on(18097).await;
        let (mut sink, mut stream) = dial_plain(addr).await;

        let auth_payload = ClientAuthPayload {
            auth_token: TEST_AGENT_TOKEN.into(),
            client_id: None, // server should generate one
            capabilities: Vec::new(),
        };
        let req = new_message(msg_types::CLIENT_AUTH, auth_payload);
        let resp: Message<AuthResponsePayload> =
            send_and_receive(&mut sink, &mut stream, &req).await;

        assert_eq!(resp.msg_type, msg_types::OK);
        assert_eq!(resp.payload.status, "success");
        // The Agent mints an id when the caller sends none, so the *success*
        // branch always has one to name — it is a valid UUID, not a placeholder.
        // `expect` rather than a weaker assertion: a `None` here would mean the
        // branch that is supposed to mint has stopped, which is the thing this
        // test exists to catch.
        let client_id = resp.payload.client_id.expect("success names a client");
        assert!(uuid::Uuid::parse_str(&client_id).is_ok());

        handle.shutdown().await.ok();
    }

    #[tokio::test]
    async fn test_web_ui_sessions_list() {
        let (addr, handle, auth) = start_test_server_on(18099).await;
        let (mut sink, mut stream) = connect_client(&auth, addr).await;

        let req = new_message(msg_types::CLIENT_SESSIONS_LIST, serde_json::json!({}));
        let resp: Message<WebSessionsListResponse> =
            send_and_receive(&mut sink, &mut stream, &req).await;

        assert_eq!(resp.msg_type, msg_types::OK);
        // May be empty if no tmux sessions exist — just verify field exists
        let _ = resp.payload.sessions.len();

        handle.shutdown().await.ok();
    }

    #[tokio::test]
    async fn test_web_ui_session_attach() {
        let (addr, handle, auth) = start_test_server_on(18100).await;
        let (mut sink, mut stream) = connect_client(&auth, addr).await;

        let payload = WebSessionAttachPayload {
            session_id: "test-agent:my-session".to_string(),
            preferred_mode: "p2p".to_string(),
        };
        let req = new_message(msg_types::CLIENT_SESSION_ATTACH, payload);
        let resp: Message<WebAttachInfo> = send_and_receive(&mut sink, &mut stream, &req).await;

        assert_eq!(resp.msg_type, msg_types::OK);
        assert_eq!(resp.payload.mode, "p2p");
        assert_eq!(resp.payload.session_name, "my-session");
        assert_eq!(resp.payload.session_id, "test-agent:my-session");

        handle.shutdown().await.ok();
    }

    #[tokio::test]
    async fn test_web_ui_session_create_and_kill() {
        let (addr, handle, auth) = start_test_server_on(18101).await;
        let (mut sink, mut stream) = connect_client(&auth, addr).await;

        let session = TestSession::new("web-create-kill");
        let session_name = session.name().to_string();
        let expected_session_id = format!("test-agent:{session_name}");

        // Pre-clean
        SessionManager::new().kill_session(&session_name).await.ok();

        let create_payload = WebSessionCreatePayload {
            agent_id: "test-agent".to_string(),
            name: session_name.clone(),
            width: 100,
            height: 30,
            working_dir: None,
            terminal_cols: None,
            sandbox: None,
            initial_metadata: None,
            parent: None,
        };
        let create_req = new_message(msg_types::CLIENT_SESSION_CREATE, create_payload);
        let create_resp: Message<WebSessionCreateResponse> =
            send_and_receive(&mut sink, &mut stream, &create_req).await;

        assert_eq!(create_resp.msg_type, msg_types::OK);
        assert!(create_resp.payload.success);
        assert_eq!(
            create_resp.payload.session_id,
            Some(expected_session_id.clone())
        );

        // Kill via web UI
        let kill_payload = WebSessionKillPayload {
            session_id: expected_session_id,
        };
        let kill_req = new_message(msg_types::CLIENT_SESSION_KILL, kill_payload);
        let kill_resp: Message<WebSessionKillResponse> =
            send_and_receive(&mut sink, &mut stream, &kill_req).await;

        assert_eq!(kill_resp.msg_type, msg_types::OK);
        assert!(kill_resp.payload.success);

        handle.shutdown().await.ok();
    }

    /// A legal primary Session named like the scoped prefix is not an opaque
    /// id: it stays attachable and killable by its bare name (#4601).
    #[tokio::test]
    async fn test_primary_session_named_like_a_scoped_id_stays_addressable() {
        let (addr, handle, auth) = start_test_server_on(18109).await;
        let (mut sink, mut stream) = connect_client(&auth, addr).await;

        let session_name = format!("s1_lookalike_{}", uuid::Uuid::new_v4().simple());
        let manager = SessionManager::new();
        manager
            .create_session(&session_name, 80, 24, "/tmp", &[])
            .await
            .expect("create the lookalike primary Session");
        assert!(session_name.starts_with("s1_"));
        // Created after the lookalike, so it is tmux's "current" Session: an
        // empty kill target would terminate this one instead.
        let anchor_name = format!("anchor_{}", uuid::Uuid::new_v4().simple());
        manager
            .create_session(&anchor_name, 80, 24, "/tmp", &[])
            .await
            .expect("create the anchor Session");

        let attach = ClientAttachPayload {
            session_name: session_name.clone(),
            width: 80,
            height: 24,
            size_known: None,
            env_snapshots: Vec::new(),
            needs_bootstrap: None,
            subscription_id: None,
        };
        let attach_req = new_message(msg_types::CLIENT_ATTACH, attach);
        let attach_resp: Message<ClientAttachResponse> =
            send_and_receive(&mut sink, &mut stream, &attach_req).await;
        assert_eq!(attach_resp.msg_type, msg_types::OK);
        assert_eq!(attach_resp.payload.session_name, session_name);

        let detach_req = new_message(
            msg_types::CLIENT_DETACH,
            ClientDetachPayload {
                session_name: session_name.clone(),
            },
        );
        let _: Message<serde_json::Value> =
            send_and_receive(&mut sink, &mut stream, &detach_req).await;

        let kill_req = new_message(
            msg_types::CLIENT_SESSION_KILL,
            WebSessionKillPayload {
                session_id: session_name,
            },
        );
        let kill_resp: Message<WebSessionKillResponse> =
            send_and_receive(&mut sink, &mut stream, &kill_req).await;
        assert_eq!(kill_resp.msg_type, msg_types::OK);
        assert!(
            kill_resp.payload.success,
            "a legacy-looking name must not be treated as a malformed scoped id: {:?}",
            kill_resp.payload.error
        );
        assert!(
            manager.get_session_cwd(&anchor_name).await.is_ok(),
            "the kill targeted the named Session, not tmux's current one"
        );

        // A malformed scoped id is not a valid id and must not become an
        // empty target; the anchor survives.
        let malformed = new_message(
            msg_types::CLIENT_SESSION_KILL,
            WebSessionKillPayload {
                session_id: "s1_!!not-base64".to_string(),
            },
        );
        let malformed_resp: Message<WebSessionKillResponse> =
            send_and_receive(&mut sink, &mut stream, &malformed).await;
        assert_eq!(malformed_resp.msg_type, msg_types::OK);
        assert!(!malformed_resp.payload.success);
        assert!(
            manager.get_session_cwd(&anchor_name).await.is_ok(),
            "a malformed scoped id must not kill the current Session"
        );
        manager.kill_session(&anchor_name).await.ok();

        handle.shutdown().await.ok();
    }

    #[tokio::test]
    async fn test_web_ui_session_kill_nonexistent() {
        let (addr, handle, auth) = start_test_server_on(18102).await;
        let (mut sink, mut stream) = connect_client(&auth, addr).await;

        let kill_payload = WebSessionKillPayload {
            session_id: "agent:nonexistent-session-xyz".to_string(),
        };
        let kill_req = new_message(msg_types::CLIENT_SESSION_KILL, kill_payload);
        let kill_resp: Message<WebSessionKillResponse> =
            send_and_receive(&mut sink, &mut stream, &kill_req).await;

        assert_eq!(kill_resp.msg_type, msg_types::OK);
        assert!(!kill_resp.payload.success);
        assert!(kill_resp.payload.error.is_some());

        handle.shutdown().await.ok();
    }

    #[tokio::test]
    async fn test_web_ui_session_create_invalid_payload() {
        let (addr, handle, auth) = start_test_server_on(18103).await;
        let (mut sink, mut stream) = connect_client(&auth, addr).await;

        // Send a completely invalid payload (missing name field)
        let req = new_message(
            msg_types::CLIENT_SESSION_CREATE,
            serde_json::json!({"wrong_field": 123}),
        );
        let resp: Message<WebSessionCreateResponse> =
            send_and_receive(&mut sink, &mut stream, &req).await;

        assert_eq!(resp.msg_type, msg_types::OK);
        assert!(!resp.payload.success);
        assert!(resp.payload.error.is_some());

        handle.shutdown().await.ok();
    }

    #[tokio::test]
    async fn test_client_detach_not_attached() {
        let (addr, handle, auth) = start_test_server_on(18104).await;
        let (mut sink, mut stream) = connect_client(&auth, addr).await;

        let detach_payload = ClientDetachPayload {
            session_name: "never-attached-session".to_string(),
        };
        let req = new_message(msg_types::CLIENT_DETACH, detach_payload);
        let resp: Message<ErrorPayload> = send_and_receive(&mut sink, &mut stream, &req).await;

        assert_eq!(resp.msg_type, msg_types::ERROR);
        assert_eq!(resp.payload.code, "not_attached");

        handle.shutdown().await.ok();
    }

    #[tokio::test]
    async fn test_terminal_input_not_attached() {
        let (addr, handle, auth) = start_test_server_on(18105).await;
        let (mut sink, mut stream) = connect_client(&auth, addr).await;

        use base64::Engine;
        let input_payload = TerminalInputPayload {
            session_name: "no-such-session".to_string(),
            data: base64::engine::general_purpose::STANDARD.encode(b"hello"),
            control_generation: None,
            input_epoch: None,
            seq_start: None,
            seq_end: None,
        };
        let req = new_message(msg_types::TERMINAL_INPUT, input_payload);
        let resp: Message<ErrorPayload> = send_and_receive(&mut sink, &mut stream, &req).await;

        assert_eq!(resp.msg_type, msg_types::ERROR);
        assert_eq!(resp.payload.code, "not_attached");

        handle.shutdown().await.ok();
    }

    #[tokio::test]
    async fn test_terminal_resize_not_attached() {
        let (addr, handle, auth) = start_test_server_on(18106).await;
        let (mut sink, mut stream) = connect_client(&auth, addr).await;

        let resize_payload = TerminalResizePayload {
            session_name: "no-such-session".to_string(),
            cols: 120,
            rows: 40,
            control_generation: None,
            stream_epoch: None,
            stream_seq: None,
        };
        let req = new_message(msg_types::TERMINAL_RESIZE, resize_payload);
        let resp: Message<ErrorPayload> = send_and_receive(&mut sink, &mut stream, &req).await;

        assert_eq!(resp.msg_type, msg_types::ERROR);
        assert_eq!(resp.payload.code, "not_attached");

        handle.shutdown().await.ok();
    }

    /// A resize must not hold this session's backend while its fan-out waits for
    /// room (#1352).
    ///
    /// A `match` scrutinee's temporaries live to the end of the **whole match**,
    /// so writing the resize as the scrutinee —
    /// `match backend.lock().await.resize(..).await { Ok(_) => { ..await.. } }` —
    /// keeps the guard alive across `send_recorded_resize_msg`, and
    /// `send_terminal` waits out the stall grace. A peer that has stopped
    /// draining then parks the session's backend for that whole window, which is
    /// the opposite of what `AttachedSession::backend` documents the lock is for.
    ///
    /// **The assertion is the lock, not the code shape.** The stream class is
    /// filled to its frame bound, so the fan-out's terminal send has no room and
    /// parks; the test then asks for the backend and fails if it does not get
    /// it. Scoping the guard is the only thing that makes it available.
    ///
    /// Two preconditions keep this from passing vacuously: the fan-out must
    /// actually have had to wait (`awaited` rose — a timeout would otherwise be
    /// indistinguishable from a handler that returned early), and the dispatch
    /// must still be running when the lock is asked for.
    #[tokio::test]
    async fn a_stalled_fan_out_does_not_hold_the_session_backend() {
        use crate::tmux::session::TmuxSession;

        /// Only `resize` is reached; the rest exist because the arm holds a
        /// `Box<dyn TmuxSession>`.
        struct Resizing;
        #[async_trait::async_trait]
        impl TmuxSession for Resizing {
            async fn write_input(&mut self, _data: &[u8]) -> anyhow::Result<()> {
                Ok(())
            }
            async fn resize(&mut self, _cols: u16, _rows: u16) -> anyhow::Result<()> {
                Ok(())
            }
            fn viewport(&self) -> (u16, u16) {
                (80, 24)
            }
            fn session_name(&self) -> &str {
                "resize-lock"
            }
            async fn close(&mut self) -> anyhow::Result<()> {
                Ok(())
            }
        }

        const SESSION: &str = "resize-lock";
        let client_id = "test-client".to_string();
        // The caller's physical connection, which the registry identifies by
        // pointer: the resize arm refuses a sender that is not a subscriber.
        let peer_token = Arc::new(());

        let backend: Arc<Mutex<Box<dyn TmuxSession>>> = Arc::new(Mutex::new(Box::new(Resizing)));
        let mut control = session_terminal::SessionControlState::new();
        control.ensure_controller(&client_id, None);
        let (peer_outbound, _peer_outbound_rx) = P2pOutbound::new();
        let peer = SessionPeer {
            client_id: client_id.clone(),
            subscription_id: None,
            peer_token: Arc::clone(&peer_token),
            output_ack: test_output_ack(),
            outbound: peer_outbound,
            // The compatibility path this test pins is the one with no
            // sequenced queue: the frame goes over the connection's outbound.
            output_tx: None,
            issued_flow: Arc::new(StdMutex::new(SubscriberIssuedFlow::new())),
            queued_bytes: Arc::new(AtomicUsize::new(0)),
            detached_for_not_draining: Arc::new(AtomicBool::new(false)),
        };
        let sessions: Arc<SessionRegistry> = Arc::new(SessionRegistry::from_map(
            [(
                SESSION.to_string(),
                AttachedSession {
                    backend: Arc::clone(&backend),
                    terminal_cols: 80,
                    peers: vec![peer],
                    scoped_participants: Vec::new(),
                    control,
                    stream: session_terminal::SessionStreamState::new(),
                    input: session_terminal::SessionInputState::new(),
                },
            )]
            .into_iter()
            .collect(),
        ));

        // The connection's outbound, with nothing draining it. Filling the
        // stream class's frame slots leaves the fan-out's terminal send with no
        // room, so it waits.
        let (outbound, _outbound_rx) = P2pOutbound::new();
        // Fill the stream class's reserved frame slots: the fan-out's terminal
        // send is what this test needs to observe waiting, and control's
        // reserved budget must not be the thing that makes it wait.
        for _ in 0..crate::server::outbound::STREAM_FRAME_SLOTS {
            outbound
                .send_terminal(WsFrame::Text("x".into()))
                .await
                .expect("a stream frame fits the reserved frame slots");
        }

        let tmux = Arc::new(SessionManager::new());
        let session_metadata = Arc::new(SessionMetadataStore::new(Arc::new(SessionManager::new())));
        let file_ops = Arc::new(crate::fs::ops::FileOps::new(
            crate::fs::sandbox::PathSandbox::new("/tmp").expect("a sandbox root"),
        ));
        let (resize, _resize_updates) = ResizeReporter::new();
        let client: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(Some(client_id.clone())));
        let attach_mode = AttachMode::Plain;
        let service = Arc::new(SessionService::new(Arc::clone(&tmux), attach_mode.clone()));
        let probe = outbound.clone();
        let payload = serde_json::json!({
            "session_name": SESSION,
            "cols": 100,
            "rows": 30,
        });

        // Through the real routing table, not a copy of the arm: a helper called
        // directly would leave the arm's own wiring — which is where the guard
        // is taken — unpinned.
        let dispatch = tokio::spawn(async move {
            let ctx = P2pRequest {
                id: "resize-1",
                tmux: &tmux,
                session_metadata: &session_metadata,
                service: &service,
                sessions: &sessions,
                client_id: &client,
                peer_token: &peer_token,
                outbound: &outbound,
                default_working_dir: "/tmp",
                terminal_cols: nession_common::config::DEFAULT_TERMINAL_COLS,
                file_ops: &file_ops,
                listen_address: "127.0.0.1:0",
                agent_id: "test-agent",
                attach_mode: &attach_mode,
                resize: &resize,
                mcp_catalog: None,
                mcp_tool_context: None,
                session_created: None,
                #[cfg(unix)]
                discovery: None,
                scoped_session_id_capable: false,
            };
            dispatch_p2p(ctx, msg_types::TERMINAL_RESIZE, payload).await
        });

        let parked = tokio::time::timeout(Duration::from_secs(5), async {
            while probe.snapshot().awaited == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        assert!(
            parked.is_ok(),
            "the fan-out never had to wait, so nothing was asserted: the \
             connection's outbound still had room for the resize frame"
        );
        assert!(
            !dispatch.is_finished(),
            "the handler returned before the fan-out parked, so nothing was asserted"
        );

        let free = tokio::time::timeout(Duration::from_secs(1), backend.lock()).await;
        dispatch.abort();
        assert!(
            free.is_ok(),
            "the session's backend is unavailable while the fan-out waits for a peer that is \
             not draining: the guard lives to the end of the match it was taken in, so every \
             other operation on this session queues behind the stall grace"
        );
    }

    /// A resize that consumed no sequence number must stay **byte-identical**
    /// to the frame this produced before resizes could carry a position
    /// (#1303).
    ///
    /// Every size the control channel reports is a level, and so is every frame
    /// the Server rebroadcasts to a relay client — `terminal_resize_frame` is
    /// the one place either is built. The
    /// property is not free: emitting `"stream_epoch":null` for them would hand
    /// an older reader a null it has to tolerate, which is exactly what the
    /// payload's `skip_serializing_if` pair exists to prevent — and it is
    /// asserted against the descriptor rather than against a round trip,
    /// because a round trip passes for any self-consistent shape.
    #[test]
    fn a_level_resize_frame_carries_no_position() {
        let json =
            terminal_resize_frame("work", 80, 24, None, None).expect("a resize frame serialises");
        let frame: serde_json::Value = serde_json::from_str(&json).unwrap();
        let payload = frame.get("payload").expect("the frame carries a payload");
        assert!(
            payload.get("stream_epoch").is_none() && payload.get("stream_seq").is_none(),
            "a level resize emitted a stream position: {json}"
        );

        assert!(
            payload.get("control_generation").is_none(),
            "a level resize has no lease generation: {json}"
        );

        let json = terminal_resize_frame("work", 80, 24, Some((7, 9)), Some(4))
            .expect("a resize frame serialises");
        let frame: serde_json::Value = serde_json::from_str(&json).unwrap();
        let payload = frame.get("payload").expect("the frame carries a payload");
        assert_eq!(
            payload
                .get("stream_epoch")
                .and_then(serde_json::Value::as_u64),
            Some(7)
        );
        assert_eq!(
            payload
                .get("stream_seq")
                .and_then(serde_json::Value::as_u64),
            Some(9)
        );
        assert_eq!(
            payload
                .get("control_generation")
                .and_then(serde_json::Value::as_u64),
            Some(4)
        );
    }

    #[tokio::test]
    async fn test_tls_load_both_none() {
        let result = AgentServer::load_tls(None, None);
        assert!(result.is_ok());
        assert!(result.unwrap().is_none());
    }

    #[tokio::test]
    async fn test_tls_load_only_cert_fails() {
        let result = AgentServer::load_tls(Some("/tmp/cert.pem"), None);
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_tls_load_only_key_fails() {
        let result = AgentServer::load_tls(None, Some("/tmp/key.pem"));
        assert!(result.is_err());
    }

    // --- The declared P2P surface (#678) ---

    /// Every wire this agent answers on its own socket, as the constants that
    /// name them.
    ///
    /// The response types in `msg_types` — `ok`, `error`, `terminal.output` —
    /// are deliberately absent: they are what an answer looks like, not
    /// something a peer asks for, and a manifest that offered them would be
    /// claiming a call that does not exist. `control.ping`, `control.pong` and
    /// `client.auth` are absent for a different reason: they are not units at
    /// all, they are handled ahead of the route table, and their behaviour is
    /// checked by `scripts/protocol-gate.mjs` and the authentication tests
    /// rather than by a descriptor.
    const REQUEST_WIRES: &[&str] = &[
        msg_types::SESSION_LIST,
        msg_types::SESSION_CREATE,
        msg_types::SESSION_KILL,
        msg_types::SESSION_CAPTURE_PREVIEW,
        msg_types::SESSION_CAPTURE,
        msg_types::SESSION_INPUT,
        msg_types::SESSION_METADATA_GET,
        msg_types::SESSION_METADATA_UPDATE,
        msg_types::SESSION_METADATA_PATCH,
        msg_types::CLIENT_ATTACH,
        msg_types::CLIENT_DETACH,
        msg_types::TERMINAL_INPUT,
        msg_types::TERMINAL_RESIZE,
        msg_types::TERMINAL_CONTROL_ACQUIRE,
        msg_types::TERMINAL_STREAM_RESUME,
        msg_types::TERMINAL_OUTPUT_APPLIED,
        msg_types::CLIENT_SESSIONS_LIST,
        msg_types::CLIENT_SESSION_ATTACH,
        msg_types::CLIENT_SESSION_CREATE,
        msg_types::CLIENT_SESSION_KILL,
        msg_types::FILE_LIST,
        msg_types::FILE_READ,
        msg_types::FILE_WRITE,
        msg_types::FILE_DELETE,
        msg_types::FILE_CREATE_DIR,
        msg_types::FILE_RENAME,
        msg_types::FILE_CWD,
        // #3778: an Extension-contributed MCP Tool call, on both the direct P2P
        // surface and the Server-relayed control channel.
        msg_types::MCP_TOOL_CALL,
        // #4930: Agent-wide physical image mount pool & Session virtual mounts
        // on both the direct P2P surface and the Server-relayed control channel.
        msg_types::IMAGE_MOUNT,
        msg_types::IMAGE_UNMOUNT,
        msg_types::IMAGE_MOUNTS,
        msg_types::IMAGE_OPERATION,
        msg_types::SESSION_IMAGE_MOUNT,
        msg_types::SESSION_IMAGE_UNMOUNT,
        msg_types::SESSION_IMAGE_MOUNTS,
    ];

    #[test]
    fn every_request_wire_the_agent_speaks_is_declared_as_a_unit() {
        // The invocation derives its descriptors and its arms from one list, so
        // "advertised but unrouted" and "routed but unadvertised" cannot happen
        // *inside* it. What this holds is the seam in front: a constant added
        // here and never routed is a wire the rest of the crate can build a
        // request for and the agent will answer `unknown_message_type`.
        for wire in REQUEST_WIRES {
            assert!(
                P2P_WIRES.contains(wire),
                "`{wire}` has a message-type constant but no route — a client can \
                 build this request and nothing answers it"
            );
        }
    }

    #[test]
    fn every_declared_p2p_wire_is_one_the_agent_names() {
        // The other direction of the same seam, and the one that catches an arm
        // whose wire was written as a literal instead of the constant that is
        // supposed to name it.
        for wire in P2P_WIRES {
            assert!(
                REQUEST_WIRES.contains(wire),
                "`{wire}` is routed but has no message-type constant"
            );
        }
    }

    #[test]
    fn the_declared_units_are_the_ones_the_manifest_will_offer() {
        let descriptors = p2p_descriptors().expect("the p2p units name themselves");
        let ids: Vec<&str> = descriptors.iter().map(|d| d.id.as_str()).collect();

        assert_eq!(descriptors.len(), P2P_WIRES.len());
        assert!(ids.contains(&"agent.session.create"));
        assert!(ids.contains(&"agent.terminal.input"));
        assert!(ids.contains(&"agent.file.read"));

        // `ProtocolId` refuses underscores, so three units are spelled
        // differently from the wire they answer. A provider that passed the
        // wire string through would produce an id the registry rejects — which
        // these three would have done silently had `v1_descriptor` not been the
        // only way to build one.
        assert!(ids.contains(&"agent.session.capture-preview"));
        assert!(ids.contains(&"agent.file.create-dir"));
        assert!(
            !ids.contains(&"agent.session.capture_preview"),
            "the wire spelling is not an id — `ProtocolId` refuses underscores, \
             so the hyphenated form is the only one that can exist"
        );
    }

    // ── Static Agent-token authentication (#3440) ───────────────────────────
    //
    // The upgrade is not authentication and there is no per-attach grant: a
    // socket becomes a peer only when `client.auth` presents this Agent's
    // durable token as the first frame, and from then on it holds the whole
    // trusted surface. These tests pin that gate from both sides — what is
    // refused before the frame, and what one token reaches afterwards.

    /// A business frame before `client.auth` is refused and carries no
    /// authority.
    ///
    /// The upgrade itself succeeds — a WebSocket exists — which is exactly why
    /// the gate sits on the reader task: an accepted socket with no token holds
    /// nothing, and the peer is told so before any frame is dispatched. The
    /// refusal does not close the socket: the same connection can still become
    /// a peer by authenticating, until the authentication deadline.
    #[tokio::test]
    async fn a_business_frame_before_client_auth_is_refused_without_authority() {
        let (addr, handle, _) = start_test_server_on(0).await;
        let (mut sink, mut stream) = dial_plain(addr).await;

        let req: Message<serde_json::Value> = Message {
            msg_type: msg_types::SESSION_LIST.to_string(),
            id: "pre-auth-1".to_string(),
            timestamp: now_timestamp(),
            payload: serde_json::json!({}),
        };
        let refused: Message<ErrorPayload> = send_and_receive(&mut sink, &mut stream, &req).await;
        assert_eq!(refused.msg_type, msg_types::ERROR);
        assert_eq!(refused.payload.code, "unauthorized");

        // Still unauthenticated, and still able to authenticate: refusing the
        // frame cost the peer neither the socket nor its chance to prove itself.
        authenticate_connection(&mut sink, &mut stream, TEST_AGENT_TOKEN, None).await;

        handle.shutdown().await.ok();
    }

    /// A `client.auth` with a token this Agent was not configured with is
    /// refused on the shared `ok` wire with `status: "failed"`, without a hint
    /// about why, and the connection stays unauthenticated.
    ///
    /// A guess, an older design's credential and another Agent's token are
    /// indistinguishable out here: the peer is told only that authentication
    /// failed. The `failed` status is what lets the Browser classify this as a
    /// token rejection rather than a transport fault (#3440).
    #[tokio::test]
    async fn an_unknown_token_is_refused() {
        let (addr, handle, _) = start_test_server_on(0).await;

        assert_authentication_refused(addr, "a-guess").await;

        handle.shutdown().await.ok();
    }

    /// The token the listener was configured with is accepted — the other
    /// direction.
    ///
    /// Without this, both tests above pass for a listener that refuses
    /// everything, which is a different bug with the same green.
    #[tokio::test]
    async fn the_configured_token_is_accepted() {
        let (addr, handle, auth) = start_test_server_on(0).await;

        // `connect_client` presents `TEST_AGENT_TOKEN`, which
        // `start_test_server_on` configured; reaching the next line is the
        // assertion.
        let (mut sink, mut stream) = connect_client(&auth, addr).await;
        let req: Message<serde_json::Value> = Message {
            msg_type: msg_types::CONTROL_PING.to_string(),
            id: "token-ok".to_string(),
            timestamp: now_timestamp(),
            payload: serde_json::json!({}),
        };
        let resp: Message<serde_json::Value> = send_and_receive(&mut sink, &mut stream, &req).await;

        assert_eq!(resp.msg_type, msg_types::CONTROL_PONG);

        handle.shutdown().await.ok();
    }

    /// One authenticated token reaches the whole trusted surface (#3440).
    ///
    /// The per-session scope gate is gone: the explicit 0.x tradeoff is that
    /// whoever holds the Agent Token holds the Agent. Session management and the
    /// file sandbox answer the same connection, which is the replacement for the
    /// narrow-credential refusal this test suite used to assert.
    #[tokio::test]
    async fn one_token_reaches_session_management_and_the_file_sandbox() {
        let (addr, handle, auth) = start_test_server_on(0).await;
        let (mut sink, mut stream) = connect_client(&auth, addr).await;

        let list: Message<serde_json::Value> = Message {
            msg_type: msg_types::SESSION_LIST.to_string(),
            id: "token-1".to_string(),
            timestamp: now_timestamp(),
            payload: serde_json::json!({}),
        };
        let listed: Message<serde_json::Value> =
            send_and_receive(&mut sink, &mut stream, &list).await;
        assert_eq!(listed.msg_type, msg_types::OK);

        let files: Message<serde_json::Value> = Message {
            msg_type: msg_types::FILE_LIST.to_string(),
            id: "token-2".to_string(),
            timestamp: now_timestamp(),
            payload: serde_json::json!({ "path": "." }),
        };
        let listed_files: Message<serde_json::Value> =
            send_and_receive(&mut sink, &mut stream, &files).await;
        assert_eq!(
            listed_files.msg_type,
            msg_types::OK,
            "the static token covers the file sandbox as well: {:?}",
            listed_files.payload
        );

        // And the connection is still usable afterwards.
        let ping: Message<serde_json::Value> = Message {
            msg_type: msg_types::CONTROL_PING.to_string(),
            id: "token-3".to_string(),
            timestamp: now_timestamp(),
            payload: serde_json::json!({}),
        };
        let pong: Message<serde_json::Value> =
            send_and_receive(&mut sink, &mut stream, &ping).await;
        assert_eq!(pong.msg_type, msg_types::CONTROL_PONG);

        handle.shutdown().await.ok();
    }

    /// A second `client.auth` is refused and keeps the identity already proved.
    ///
    /// A connection has one identity for its life; rerunning the handshake could
    /// otherwise rewrite the client id that the lease and output-ACK bindings
    /// already name. The refusal answers the frame and leaves the authenticated
    /// connection usable.
    #[tokio::test]
    async fn a_second_client_auth_is_refused_and_keeps_the_identity() {
        let (addr, handle, auth) = start_test_server_on(0).await;
        let (mut sink, mut stream) = connect_client(&auth, addr).await;

        let req = new_message(
            msg_types::CLIENT_AUTH,
            ClientAuthPayload {
                auth_token: TEST_AGENT_TOKEN.into(),
                client_id: Some("a-new-identity".to_string()),
                capabilities: Vec::new(),
            },
        );
        let refused: Message<ErrorPayload> = send_and_receive(&mut sink, &mut stream, &req).await;
        assert_eq!(refused.msg_type, msg_types::ERROR);
        assert_eq!(refused.payload.code, "already_authenticated");

        // The connection keeps serving under the identity it already proved.
        let ping: Message<serde_json::Value> = Message {
            msg_type: msg_types::CONTROL_PING.to_string(),
            id: "after-second-auth".to_string(),
            timestamp: now_timestamp(),
            payload: serde_json::json!({}),
        };
        let pong: Message<serde_json::Value> =
            send_and_receive(&mut sink, &mut stream, &ping).await;
        assert_eq!(pong.msg_type, msg_types::CONTROL_PONG);

        handle.shutdown().await.ok();
    }

    /// A wire this socket does not carry is reported as unknown, not as an
    /// authentication failure.
    ///
    /// The two answers mean different things: an unknown name must not send a
    /// caller to look at its token when the problem is the wire name.
    #[tokio::test]
    async fn an_unknown_wire_is_reported_as_unknown() {
        let (addr, handle, auth) = start_test_server_on(0).await;
        let (mut sink, mut stream) = connect_client(&auth, addr).await;

        let req: Message<serde_json::Value> = Message {
            msg_type: "agent.nothing.here".to_string(),
            id: "unknown-1".to_string(),
            timestamp: now_timestamp(),
            payload: serde_json::json!({}),
        };
        let resp: Message<ErrorPayload> = send_and_receive(&mut sink, &mut stream, &req).await;

        assert_eq!(resp.payload.code, "unknown_message_type");

        handle.shutdown().await.ok();
    }

    /// One Agent's token is refused by another.
    ///
    /// Both values are well formed and both Agents verify *a* token; what
    /// differs is which one each Agent was configured with. Two servers, two
    /// tokens: B's listener refuses A's token, and A's own still works.
    #[tokio::test]
    async fn one_agents_token_is_refused_by_another() {
        let (addr_a, handle_a, auth_a) =
            start_test_server_with_token(None, P2pHandshakePolicy::default(), TEST_AGENT_TOKEN)
                .await;
        let (addr_b, handle_b, _) =
            start_test_server_with_token(None, P2pHandshakePolicy::default(), OTHER_AGENT_TOKEN)
                .await;

        assert_authentication_refused(addr_b, TEST_AGENT_TOKEN).await;
        // And a's own token still works, so the refusal above is about the
        // token rather than about the server.
        let _ok = connect_client(&auth_a, addr_a).await;

        handle_a.shutdown().await.ok();
        handle_b.shutdown().await.ok();
    }

    // ── Pre-authentication admission and handshake deadline (#2653) ────────
    //
    // The authentication tests above prove *who* may become a peer. These prove
    // that a peer which never gets that far — silent, or halfway through TLS or
    // an HTTP request — occupies a bounded amount of the listener and gives it
    // back. The bound is app-level, before any task is spawned for the peer;
    // the deadline is one clock over both TLS and the WebSocket upgrade.

    /// SC-01: silent peers are admitted only up to the bound.
    ///
    /// One slot, eight silent sockets, and a deadline long enough that the one
    /// admitted peer cannot expire while the assertions run. Exactly one peer
    /// must stay open and the other seven must be closed by the listener
    /// without ever having a task spawned for them; shutdown must then abort
    /// the survivor, return its slot, and close the budget.
    #[tokio::test]
    async fn incomplete_handshakes_are_capped_and_returned_on_shutdown() {
        let policy = P2pHandshakePolicy {
            max_pending: 1,
            timeout: Duration::from_secs(60),
            ..Default::default()
        };
        let (addr, handle, _auth) = start_test_server_with(None, policy).await;

        let mut peers = Vec::new();
        for _ in 0..8 {
            peers.push(
                tokio::net::TcpStream::connect(addr)
                    .await
                    .expect("local TCP connect"),
            );
        }

        let mut still_open = 0;
        for peer in &mut peers {
            if !await_peer_closed(peer, Duration::from_secs(1)).await {
                still_open += 1;
            }
        }

        assert_eq!(
            still_open, 1,
            "one admission slot means exactly one silent peer may stay open"
        );
        assert_eq!(
            handle.available_handshake_slots(),
            0,
            "the admitted handshake is the one holding the slot"
        );

        handle.shutdown().await.expect("shutdown signal is queued");
        // Wait for the listener to process the shutdown. Polling the closed
        // flag is an event, not a sleep: the budget closes only after the
        // aborted handshake has been drained.
        let closed = tokio::time::timeout(Duration::from_secs(5), async {
            while !handle.handshake_slots.is_closed() {
                tokio::task::yield_now().await;
            }
        })
        .await;
        assert!(closed.is_ok(), "shutdown must close the admission budget");
        assert_eq!(
            handle.handshake_slots.available_permits(),
            1,
            "the aborted handshake released its slot before the budget closed"
        );
        assert_eq!(
            handle.available_handshake_slots(),
            0,
            "a shut-down listener reports no spare capacity"
        );
    }

    /// SC-02/SC-03 on the plain path: the WebSocket upgrade has one finite
    /// deadline covering a partial request and a silent peer, and the capacity
    /// it returns admits a real authenticated connection.
    #[tokio::test]
    async fn plain_incomplete_handshakes_time_out_and_capacity_recovers() {
        let policy = P2pHandshakePolicy {
            max_pending: 1,
            // Generous enough that a loaded CI runner can still complete the
            // *valid* recovery dial below inside the same deadline.
            timeout: Duration::from_millis(500),
            ..Default::default()
        };
        let (addr, handle, auth) = start_test_server_with(None, policy).await;

        // Past the TCP accept, short of a complete HTTP upgrade: the credential
        // callback has not run, so this is exactly the pre-auth window.
        let mut partial = tokio::net::TcpStream::connect(addr)
            .await
            .expect("local TCP connect");
        partial
            .write_all(b"GET / HTTP/1.1\r\nHost: test\r\n")
            .await
            .expect("write a partial request");
        assert!(
            await_peer_closed(&mut partial, Duration::from_secs(5)).await,
            "a partial HTTP upgrade must be closed at the handshake deadline"
        );

        // The previous slot must be back before the next dial: otherwise this
        // socket could be refused for lack of capacity, and "closed" would not
        // prove anything about the deadline.
        await_free_slot(&handle).await;

        // And a peer that says nothing at all.
        let mut silent = tokio::net::TcpStream::connect(addr)
            .await
            .expect("local TCP connect");
        assert!(
            await_peer_closed(&mut silent, Duration::from_secs(5)).await,
            "a silent peer must be closed at the handshake deadline"
        );

        await_free_slot(&handle).await;

        // The same listener still serves a connection with a valid token.
        let (mut sink, mut stream) = connect_client(&auth, addr).await;
        // An authenticated connection must not retain the pre-auth slot, however
        // long it lives: the budget is free while this Session is still open.
        await_free_slot(&handle).await;
        let ping: Message<serde_json::Value> = Message {
            msg_type: msg_types::CONTROL_PING.to_string(),
            id: "after-timeout".to_string(),
            timestamp: now_timestamp(),
            payload: serde_json::json!({}),
        };
        let pong: Message<serde_json::Value> =
            send_and_receive(&mut sink, &mut stream, &ping).await;
        assert_eq!(
            pong.msg_type,
            msg_types::CONTROL_PONG,
            "a valid client is served after incomplete handshakes expire"
        );

        // Recovery does not weaken the authentication gate: an upgrade still
        // succeeds, but a client.auth with the wrong token is refused and the
        // connection ends.
        assert_authentication_refused(addr, "not-the-agent-token").await;

        handle.shutdown().await.ok();
    }

    /// SC-02 on the TLS path: a partial ClientHello and a silent peer are both
    /// covered by the same deadline, and the slot they release admits a real
    /// TLS client.
    #[tokio::test]
    async fn tls_incomplete_handshakes_time_out_and_capacity_recovers() {
        let (certs, key, trusted) = test_tls_identity();
        let policy = P2pHandshakePolicy {
            max_pending: 1,
            // Generous enough that a loaded CI runner can still complete the
            // *valid* TLS dial below inside the same deadline.
            timeout: Duration::from_millis(500),
            ..Default::default()
        };
        let (addr, handle, _auth) = start_test_server_with(Some((certs, key)), policy).await;

        // Enough TLS to enter rustls (a handshake record announcing 64 bytes),
        // not enough to finish one.
        let mut partial = tokio::net::TcpStream::connect(addr)
            .await
            .expect("local TCP connect");
        partial
            .write_all(&[0x16, 0x03, 0x01, 0x00, 0x40])
            .await
            .expect("write a partial TLS record header");
        assert!(
            await_peer_closed(&mut partial, Duration::from_secs(5)).await,
            "a partial TLS handshake must be closed at the deadline"
        );

        // Same reason as the plain test: this dial must be admitted, not
        // refused for capacity, or the deadline is not what closes it.
        await_free_slot(&handle).await;

        // And one that sends nothing: rustls is still waiting for a ClientHello.
        let mut silent = tokio::net::TcpStream::connect(addr)
            .await
            .expect("local TCP connect");
        assert!(
            await_peer_closed(&mut silent, Duration::from_secs(5)).await,
            "a silent TLS peer must be closed at the deadline"
        );

        await_free_slot(&handle).await;

        // The slot is usable, and the TLS path still authenticates a credential.
        let (mut sink, mut stream) = connect_tls_client(addr, trusted).await;
        // The authenticated TLS connection must not retain the pre-auth slot.
        await_free_slot(&handle).await;
        let ping: Message<serde_json::Value> = Message {
            msg_type: msg_types::CONTROL_PING.to_string(),
            id: "tls-after-timeout".to_string(),
            timestamp: now_timestamp(),
            payload: serde_json::json!({}),
        };
        let pong: Message<serde_json::Value> =
            send_and_receive(&mut sink, &mut stream, &ping).await;
        assert_eq!(pong.msg_type, msg_types::CONTROL_PONG);

        handle.shutdown().await.ok();
    }

    /// An upgrade releases its admission slot immediately, before any
    /// authentication frame.
    ///
    /// The 60-second deadline is the assertion: with one slot, a socket whose
    /// upgrade completed but which never authenticated must not hold the
    /// pre-authentication budget until the deadline. Becoming a peer is what
    /// the budget is for; being an unauthenticated socket is not.
    #[tokio::test]
    async fn an_upgrade_releases_its_handshake_slot_before_authentication() {
        let policy = P2pHandshakePolicy {
            max_pending: 1,
            timeout: Duration::from_secs(60),
            ..Default::default()
        };
        let (addr, handle, auth) = start_test_server_with(None, policy).await;

        // The upgrade completes and the socket stays unauthenticated.
        let (_sink, _stream) = dial_plain(addr).await;

        // The slot is free without waiting for a `client.auth` or the deadline.
        await_free_slot(&handle).await;

        // And the recovered budget admits a connection that does authenticate.
        let (_sink, _stream) = connect_client(&auth, addr).await;

        handle.shutdown().await.ok();
    }

    /// A policy at both edges still starts and admits.
    ///
    /// Zero would be a listener that admits nobody; it is raised to one rather
    /// than obeyed. An oversized bound is clamped to the semaphore's limit
    /// rather than panicking inside `start`. Both are policy inputs this
    /// listener owns, so neither may turn into a silent or abortive startup.
    #[tokio::test]
    async fn handshake_bound_edges_are_normalized() {
        for max_pending in [0, usize::MAX] {
            let policy = P2pHandshakePolicy {
                max_pending,
                timeout: Duration::from_secs(5),
                ..Default::default()
            };
            let (addr, handle, auth) = start_test_server_with(None, policy).await;

            let (_sink, _stream) = connect_client(&auth, addr).await;

            handle.shutdown().await.ok();
        }
    }

    // ── Upgraded-but-unauthenticated budget and absolute deadline (#3439 W2) ─

    /// A refused authentication and continuous Ping traffic must not extend an
    /// upgraded socket's absolute deadline. The pre-fix loop restarted the
    /// timeout on every pre-auth frame, so this connection could stay forever
    /// by feeding it frames.
    #[tokio::test]
    async fn an_upgraded_socket_closes_at_the_absolute_auth_deadline_despite_frames() {
        let policy = P2pHandshakePolicy {
            auth_timeout: Duration::from_secs(1),
            ..Default::default()
        };
        let (addr, handle, _auth) = start_test_server_with(None, policy).await;
        let (mut sink, mut stream) = dial_plain(addr).await;

        // A refusal is a pre-auth frame; it must not re-arm the deadline.
        let refused = new_message(
            msg_types::CLIENT_AUTH,
            ClientAuthPayload {
                auth_token: OTHER_AGENT_TOKEN.into(),
                client_id: None,
                capabilities: Vec::new(),
            },
        );
        let response: Message<AuthResponsePayload> =
            send_and_receive(&mut sink, &mut stream, &refused).await;
        assert_eq!(response.payload.status, "failed");

        // Keep the peer talking past the deadline: Pings are pre-auth frames
        // too. A concurrent reader observes the closure *while* the peer is
        // still sending, which a per-frame timeout would never allow.
        let closed_while_sending = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let reader_closed = Arc::clone(&closed_while_sending);
        let reader = tokio::spawn(async move {
            while let Some(frame) = stream.next().await {
                if !matches!(frame, Ok(WsMessage::Pong(_))) {
                    reader_closed.store(true, std::sync::atomic::Ordering::SeqCst);
                    return;
                }
            }
            reader_closed.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        let started = tokio::time::Instant::now();
        let mut writer_saw_close = false;
        while started.elapsed() < Duration::from_secs(3) {
            if closed_while_sending.load(std::sync::atomic::Ordering::SeqCst) {
                break;
            }
            if sink.send(WsMessage::Ping(vec![1])).await.is_err() {
                writer_saw_close = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let closed =
            writer_saw_close || closed_while_sending.load(std::sync::atomic::Ordering::SeqCst);
        reader.abort();
        assert!(
            closed,
            "an upgraded socket must close at its absolute auth deadline even while sending frames"
        );
        handle.shutdown().await.ok();
    }

    /// The upgraded-pending-auth budget is separate from the handshake budget:
    /// while one unauthenticated upgrade is alive, the next is refused before a
    /// connection task is created; a successful authentication returns the
    /// slot without waiting for the connection to end.
    #[tokio::test]
    async fn the_pending_auth_budget_refuses_an_upgrade_and_authentication_returns_it() {
        let policy = P2pHandshakePolicy {
            max_pending_auth: 1,
            auth_timeout: Duration::from_secs(30),
            ..Default::default()
        };
        let (addr, handle, _auth) = start_test_server_with(None, policy).await;

        // Hold the only pending-auth slot with an upgraded, unauthenticated
        // connection.
        let (mut sink, mut stream) = dial_plain(addr).await;
        match tokio_tungstenite::connect_async(format!("ws://{addr}")).await {
            Err(tokio_tungstenite::tungstenite::Error::Http(response)) => {
                assert_eq!(
                    response.status(),
                    503,
                    "an upgrade beyond the pending-auth budget is refused before it is answered"
                );
            }
            other => panic!("expected a 503 for an exhausted pending-auth budget, got {other:?}"),
        }

        // Proving the token releases the budget while the connection stays up.
        authenticate_connection(&mut sink, &mut stream, TEST_AGENT_TOKEN, None).await;
        let mut admitted = false;
        for _ in 0..40 {
            match tokio_tungstenite::connect_async(format!("ws://{addr}")).await {
                Ok((ws, _)) => {
                    let (mut admitted_sink, mut admitted_stream) = ws.split();
                    authenticate_connection(
                        &mut admitted_sink,
                        &mut admitted_stream,
                        TEST_AGENT_TOKEN,
                        None,
                    )
                    .await;
                    admitted = true;
                    break;
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(25)).await,
            }
        }
        assert!(
            admitted,
            "a successful authentication must return the pending-auth slot without closing"
        );
        handle.shutdown().await.ok();
    }

    /// #3439 W3: listener shutdown settles upgraded connections before
    /// `wait_closed` returns. Both an authenticated and an upgraded-but-pending
    /// socket observe the close, and the listener reports zero capacity.
    #[tokio::test]
    async fn listener_shutdown_settles_upgraded_connections_before_wait_closed() {
        let (addr, handle, auth) = start_test_server_on(0).await;
        let (_authed_sink, mut authed_stream) = connect_client(&auth, addr).await;
        let (_pending_sink, mut pending_stream) = dial_plain(addr).await;

        handle.shutdown().await.expect("shutdown signal");
        handle.wait_closed().await;

        assert!(
            upgraded_stream_closed_within(&mut authed_stream, Duration::from_secs(2)).await,
            "an authenticated upgraded socket must be settled by listener shutdown"
        );
        assert!(
            upgraded_stream_closed_within(&mut pending_stream, Duration::from_secs(2)).await,
            "a pending-auth upgraded socket must be settled by listener shutdown"
        );
        assert_eq!(
            handle.available_handshake_slots(),
            0,
            "a closed listener reports no admission capacity"
        );
    }

    async fn upgraded_stream_closed_within(stream: &mut WsStream, window: Duration) -> bool {
        tokio::time::timeout(window, async {
            while let Some(frame) = stream.next().await {
                if matches!(frame, Ok(WsMessage::Close(_)) | Err(_)) {
                    return true;
                }
            }
            true
        })
        .await
        .unwrap_or(false)
    }
}
