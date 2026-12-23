//! Bidirectional native terminal runtime and wire helpers (`#4695` Phase 1–5).
//!
//! [`TerminalSession`] composes:
//! - [`RawTerminal`] (RAII termios + alternate screen restoration, no unconditional mouse capture)
//! - [`RawInputReader`] (one lifetime-long raw-byte reader thread, no key reconstruction)
//! - [`BoundedStdoutWriter`] (one dedicated ordered writer thread with bounded queue/timeout)
//! - [`InputFilter`] (SSH-style `~.` detach / `~~` literal / `~c` take-control + `#4872` interactive Ctrl+D)
//! - [`ControlState`] + [`GeometryPolicy`] (Phase 3 ControlLease & fixed-column geometry)
//! - [`StreamConsumer`] + [`PendingInputQueue`] (Phase 4 ordered stream & `#1307` input ACK)
//! - Heartbeat/liveness detection (Phase 5 half-open / EOF detection for bounded reconnect)
//! - Separate OS `SIGWINCH` resize discovery and catchable termination signal cleanup.

use std::collections::VecDeque;
use std::time::Instant;

use anyhow::{bail, Context, Result};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use futures_util::{SinkExt, StreamExt};
use nession_client::{proto_msg, wire};
use nession_protocol::contracts::terminal::v1::{
    TerminalControlAcquireResponse, TerminalControlChangedPayload, TerminalInputAckPayload,
    TerminalInputPayload, TerminalOutputPayload, TerminalReconcileRequiredPayload,
    TerminalResizePayload, TerminalStreamResumeResponse,
};
use nession_protocol::Message;
use serde_json::Value;
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio_tungstenite::{
    tungstenite::protocol::Message as WsMessage, MaybeTlsStream, WebSocketStream,
};
use tracing::{debug, trace, warn};

use crate::terminal::attach::{
    AttachReceipt, ControlRole, P2P_ATTACH_RECEIPT_TIMEOUT, PRE_RECEIPT_MAX_BYTES,
    PRE_RECEIPT_MAX_FRAMES,
};
use crate::terminal::control::{ControlChangeOutcome, ControlState, GeometryPolicy};
use crate::terminal::escape::{InputFilter, LocalEscapeAction};
use crate::terminal::input_queue::{InputAckOutcome, PendingInputQueue};
use crate::terminal::io::{BoundedStdoutWriter, RawInputEvent, RawInputReader};
use crate::terminal::reconnect::ReconnectPolicy;
use crate::terminal::stream::{StreamAction, StreamConsumer};
pub use crate::terminal::tty::RawTerminal;

/// Explicit exit classification for one active transport leg of [`TerminalSession`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExitReason {
    /// User triggered the local detach escape (`~.`).
    UserDetach,
    /// Remote transport closed or lost liveness (eligible for Phase 5 reconnect).
    TransportLost(String),
    /// Stream/checkpoint drift requires a fresh attach/bootstrap.
    ReattachRequired(String),
    /// Process received a catchable termination signal (`SIGINT`, `SIGTERM`, `SIGHUP`).
    Signal(&'static str),
    /// Caller cancelled via the watch channel.
    Cancelled,
    /// Local stdin reached EOF.
    StdinEof,
}

// ---------------------------------------------------------------------------
// Legacy / programmatic key-event helpers (preserved for compatibility & #4872)
// ---------------------------------------------------------------------------

/// Whether this key event is the interactive Ctrl+D shortcut (`#4872`).
pub fn is_interactive_ctrl_d(ev: &KeyEvent) -> bool {
    let ctrl = ev.modifiers.contains(KeyModifiers::CONTROL);
    let alt = ev.modifiers.contains(KeyModifiers::ALT);
    let sup = ev.modifiers.contains(KeyModifiers::SUPER);
    ctrl && !alt && !sup && matches!(ev.code, KeyCode::Char('d') | KeyCode::Char('D'))
}

/// Convert a `KeyEvent` into raw terminal bytes.
pub fn key_event_to_bytes(ev: &KeyEvent) -> Option<Vec<u8>> {
    let ctrl = ev.modifiers.contains(KeyModifiers::CONTROL);
    let alt = ev.modifiers.contains(KeyModifiers::ALT);

    let mut out = Vec::new();

    match ev.code {
        KeyCode::Char(c) => {
            if ctrl {
                let c_lower = c.to_ascii_lowercase();
                if c_lower.is_ascii_lowercase() {
                    out.push(c_lower as u8 - b'a' + 1);
                } else {
                    let mut buf = [0u8; 4];
                    out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
                }
            } else if alt {
                out.push(0x1b);
                let mut buf = [0u8; 4];
                out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            } else {
                let mut buf = [0u8; 4];
                out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            }
        }
        KeyCode::Enter => out.push(b'\r'),
        KeyCode::Backspace => out.push(0x7f),
        KeyCode::Tab => out.push(b'\t'),
        KeyCode::Esc => out.push(0x1b),
        KeyCode::Up => out.extend_from_slice(b"\x1b[A"),
        KeyCode::Down => out.extend_from_slice(b"\x1b[B"),
        KeyCode::Right => out.extend_from_slice(b"\x1b[C"),
        KeyCode::Left => out.extend_from_slice(b"\x1b[D"),
        KeyCode::Home => out.extend_from_slice(b"\x1b[H"),
        KeyCode::End => out.extend_from_slice(b"\x1b[F"),
        KeyCode::PageUp => out.extend_from_slice(b"\x1b[5~"),
        KeyCode::PageDown => out.extend_from_slice(b"\x1b[6~"),
        KeyCode::Delete => out.extend_from_slice(b"\x1b[3~"),
        KeyCode::Insert => out.extend_from_slice(b"\x1b[2~"),
        KeyCode::F(n) => {
            let seq: &[u8] = match n {
                1 => b"\x1bOP",
                2 => b"\x1bOQ",
                3 => b"\x1bOR",
                4 => b"\x1bOS",
                5 => b"\x1b[15~",
                6 => b"\x1b[17~",
                7 => b"\x1b[18~",
                8 => b"\x1b[19~",
                9 => b"\x1b[20~",
                10 => b"\x1b[21~",
                11 => b"\x1b[23~",
                12 => b"\x1b[24~",
                _ => return None,
            };
            out.extend_from_slice(seq);
        }
        KeyCode::Null => return None,
        _ => return None,
    }

    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

// ---------------------------------------------------------------------------
// Message construction helpers
// ---------------------------------------------------------------------------

/// Build a `terminal.input` message.
pub fn build_terminal_input_message(session_name: &str, data: &[u8]) -> String {
    use base64::Engine;
    let payload = TerminalInputPayload {
        session_name: session_name.to_string(),
        data: base64::engine::general_purpose::STANDARD.encode(data),
        control_generation: None,
        input_epoch: None,
        seq_start: None,
        seq_end: None,
    };
    let msg = proto_msg(wire::AGENT_TERMINAL_INPUT, payload);
    serde_json::to_string(&msg).unwrap_or_else(|_| String::new())
}

/// Build a `terminal.resize` message.
pub fn build_terminal_resize_message(session_name: &str, cols: u16, rows: u16) -> String {
    let payload = TerminalResizePayload {
        session_name: session_name.to_string(),
        cols,
        rows,
        control_generation: None,
        stream_epoch: None,
        stream_seq: None,
    };
    let msg = proto_msg(wire::AGENT_TERMINAL_RESIZE, payload);
    serde_json::to_string(&msg).unwrap_or_else(|_| String::new())
}

/// Try to extract `terminal.output` data from a JSON message.
pub fn extract_terminal_output(msg_text: &str) -> Option<Vec<u8>> {
    use base64::Engine;
    let msg: nession_protocol::Message<TerminalOutputPayload> =
        serde_json::from_str(msg_text).ok()?;
    if msg.msg_type != wire::AGENT_TERMINAL_OUTPUT {
        return None;
    }
    base64::engine::general_purpose::STANDARD
        .decode(&msg.payload.data)
        .ok()
}

// ---------------------------------------------------------------------------
// TerminalTransport & WebSocketTransport
// ---------------------------------------------------------------------------

/// The transport half of a [`TerminalSession`].
#[async_trait::async_trait]
pub trait TerminalTransport: Send + 'static {
    /// Send a text frame to the remote.
    async fn send_text(&mut self, text: String) -> Result<()>;
    /// Send a protocol-level WebSocket ping for half-open liveness detection.
    async fn send_ping(&mut self) -> Result<()> {
        Ok(())
    }
    /// Receive the next text frame, or `None` if the transport closed.
    async fn recv_text(&mut self) -> Result<Option<String>>;
}

/// WebSocket-based terminal transport wrapping a connection to an Agent (P2P
/// or Relay). Preserves ordered pre-receipt frames ahead of live socket reads.
pub struct WebSocketTransport {
    ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
    pending: VecDeque<String>,
    last_activity: Instant,
}

impl WebSocketTransport {
    pub fn new(ws: WebSocketStream<MaybeTlsStream<TcpStream>>) -> Self {
        Self {
            ws,
            pending: VecDeque::new(),
            last_activity: Instant::now(),
        }
    }

    pub fn with_pending(
        ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
        pending: Vec<String>,
    ) -> Self {
        Self {
            ws,
            pending: pending.into(),
            last_activity: Instant::now(),
        }
    }

    pub fn prepend_pending(&mut self, frames: Vec<String>) {
        for frame in frames.into_iter().rev() {
            self.pending.push_front(frame);
        }
    }

    pub fn last_activity(&self) -> Instant {
        self.last_activity
    }
}

#[async_trait::async_trait]
impl TerminalTransport for WebSocketTransport {
    async fn send_text(&mut self, text: String) -> Result<()> {
        self.ws
            .send(WsMessage::Text(text))
            .await
            .context("WebSocket send failed")
    }

    async fn send_ping(&mut self) -> Result<()> {
        self.ws
            .send(WsMessage::Ping(Vec::new()))
            .await
            .context("WebSocket ping failed")
    }

    async fn recv_text(&mut self) -> Result<Option<String>> {
        if let Some(text) = self.pending.pop_front() {
            self.last_activity = Instant::now();
            return Ok(Some(text));
        }
        loop {
            match self.ws.next().await {
                Some(Ok(WsMessage::Text(text))) => {
                    self.last_activity = Instant::now();
                    return Ok(Some(text));
                }
                Some(Ok(WsMessage::Ping(data))) => {
                    self.last_activity = Instant::now();
                    let _ = self.ws.send(WsMessage::Pong(data)).await;
                }
                Some(Ok(WsMessage::Pong(_))) => {
                    self.last_activity = Instant::now();
                }
                Some(Ok(WsMessage::Close(_))) => return Ok(None),
                Some(Ok(_)) => {}
                Some(Err(e)) => return Err(anyhow::Error::from(e).context("WebSocket recv error")),
                None => return Ok(None),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// TerminalSession
// ---------------------------------------------------------------------------

/// Runtime options for one attached leg of [`TerminalSession`].
pub struct SessionLegConfig {
    pub subscription_id: String,
    pub receipt: AttachReceipt,
    pub local_cols: u16,
    pub local_rows: u16,
    pub is_reconnect: bool,
    pub reconnect_policy: ReconnectPolicy,
}

/// Bidirectional native terminal session.
pub struct TerminalSession<T: TerminalTransport> {
    session_name: String,
    transport: T,
    cancel: watch::Receiver<bool>,
}

impl<T: TerminalTransport> TerminalSession<T> {
    pub fn new(session_name: String, transport: T, cancel: watch::Receiver<bool>) -> Self {
        Self {
            session_name,
            transport,
            cancel,
        }
    }

    /// Run a single standalone interactive session (entering and restoring
    /// [`RawTerminal`] for the duration of the call).
    pub async fn run(mut self) -> Result<ExitReason> {
        let mut raw = RawTerminal::enter()?;
        let (cols, rows) = RawTerminal::size().unwrap_or((80, 24));
        let mut input = RawInputReader::start_stdin().context("start terminal input reader")?;
        let mut stdout =
            BoundedStdoutWriter::start_stdout().context("start bounded stdout writer")?;

        let receipt = AttachReceipt {
            session_name: self.session_name.clone(),
            subscriber_generation: None,
            stream_epoch: None,
            stream_cursor: None,
            control_role: Some(ControlRole::Controller),
            control_generation: None,
            controller_client_id: None,
            controller_subscription_id: None,
            input_epoch: None,
            input_applied_through: None,
            terminal_cols: None,
            terminal_capabilities: Vec::new(),
        };
        let mut input_queue = PendingInputQueue::new(self.session_name.clone(), None, None, None);
        let cfg = SessionLegConfig {
            subscription_id: format!("cli-{}", uuid::Uuid::new_v4()),
            receipt,
            local_cols: cols,
            local_rows: rows,
            is_reconnect: false,
            reconnect_policy: ReconnectPolicy::default(),
        };

        let result = self
            .run_leg(&mut input, &mut stdout, &mut input_queue, cfg)
            .await;

        input.shutdown();
        stdout.shutdown();
        raw.deactivate();

        result
    }

    /// Run one transport leg with caller-owned TTY workers and persistent
    /// [`PendingInputQueue`] (used by the Phase 5 reconnect coordinator and tests).
    pub async fn run_leg(
        &mut self,
        input: &mut RawInputReader,
        stdout: &mut BoundedStdoutWriter,
        input_queue: &mut PendingInputQueue,
        cfg: SessionLegConfig,
    ) -> Result<ExitReason> {
        let mut filter = InputFilter::new(true);
        let mut control = ControlState::from_receipt(cfg.subscription_id, &cfg.receipt);
        let mut geometry =
            GeometryPolicy::new(cfg.receipt.terminal_cols, cfg.local_cols, cfg.local_rows);
        let mut stream = StreamConsumer::from_receipt(&cfg.receipt);
        let mut pending_acquire_id: Option<(String, bool)> = None;
        let mut pending_resume_id: Option<String> = None;
        let mut geometry_paused = false;
        let mut deferred_frames: VecDeque<String> = VecDeque::new();

        #[cfg(unix)]
        let mut sigwinch =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::window_change())
                .context("install SIGWINCH handler")?;
        #[cfg(unix)]
        let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .context("install SIGTERM handler")?;
        #[cfg(unix)]
        let mut sighup = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup())
            .context("install SIGHUP handler")?;
        #[cfg(unix)]
        let mut sigint = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())
            .context("install SIGINT handler")?;

        // Phase 3: Explicit foreground acquire on initial attach (NEVER on passive reconnect).
        // Settle the acquire reply before flushing pre-receipt bootstrap frames and accepting
        // interactive input so live keystrokes immediately after bootstrap are never dropped
        // while `agent.terminal.control.acquire` is still in flight (e.g. over Relay).
        if control.should_acquire_on_attach(cfg.is_reconnect) {
            let req_id = format!("cli-acq-{}", uuid::Uuid::new_v4());
            let frame = ControlState::build_acquire_frame(&self.session_name, &req_id);
            if let Err(err) = self.transport.send_text(frame).await {
                return Ok(ExitReason::TransportLost(format!(
                    "control acquire send failed: {err}"
                )));
            }

            let deadline = tokio::time::Instant::now() + P2P_ATTACH_RECEIPT_TIMEOUT;
            let mut buffered_bytes: usize = 0;
            loop {
                let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                if remaining.is_zero() {
                    warn!(
                        "initial foreground control.acquire for '{}' timed out; continuing as observer",
                        self.session_name
                    );
                    pending_acquire_id = Some((req_id, false));
                    break;
                }

                #[cfg(unix)]
                let next_msg = tokio::select! {
                    biased;
                    changed = self.cancel.changed() => {
                        if changed.is_err() || *self.cancel.borrow() {
                            return Ok(ExitReason::Cancelled);
                        }
                        continue;
                    }
                    _ = sigterm.recv() => return Ok(ExitReason::Signal("SIGTERM")),
                    _ = sighup.recv() => return Ok(ExitReason::Signal("SIGHUP")),
                    _ = sigint.recv() => return Ok(ExitReason::Signal("SIGINT")),
                    res = tokio::time::timeout(remaining, self.transport.recv_text()) => res,
                };

                #[cfg(not(unix))]
                let next_msg = tokio::select! {
                    biased;
                    changed = self.cancel.changed() => {
                        if changed.is_err() || *self.cancel.borrow() {
                            return Ok(ExitReason::Cancelled);
                        }
                        continue;
                    }
                    res = tokio::time::timeout(remaining, self.transport.recv_text()) => res,
                };

                let text = match next_msg {
                    Err(_) => {
                        warn!(
                            "initial foreground control.acquire for '{}' timed out; continuing as observer",
                            self.session_name
                        );
                        pending_acquire_id = Some((req_id, false));
                        break;
                    }
                    Ok(Ok(Some(text))) => text,
                    Ok(Ok(None)) => {
                        return Ok(ExitReason::TransportLost(
                            "remote transport closed".to_string(),
                        ));
                    }
                    Ok(Err(err)) => {
                        return Ok(ExitReason::TransportLost(format!(
                            "transport recv failed: {err}"
                        )));
                    }
                };

                if let Ok(envelope) = serde_json::from_str::<Message<Value>>(&text) {
                    if envelope.id == req_id {
                        match envelope.msg_type.as_str() {
                            "ok" => {
                                if let Ok(resp) = serde_json::from_value::<
                                    TerminalControlAcquireResponse,
                                >(envelope.payload)
                                {
                                    control.apply_acquire_response(&resp);
                                    input_queue.set_control_generation(control.control_generation);
                                }
                            }
                            "error" => {
                                warn!(
                                    "initial foreground control.acquire for '{}' refused: {}",
                                    self.session_name, envelope.payload
                                );
                            }
                            other => {
                                warn!(
                                    "unexpected reply type '{other}' to initial control.acquire for '{}'",
                                    self.session_name
                                );
                            }
                        }
                        break;
                    }
                }

                buffered_bytes += text.len();
                deferred_frames.push_back(text);
                if deferred_frames.len() >= PRE_RECEIPT_MAX_FRAMES
                    || buffered_bytes >= PRE_RECEIPT_MAX_BYTES
                {
                    pending_acquire_id = Some((req_id, false));
                    break;
                }
            }
        }

        // Check initial geometry compatibility and announce rows if Controller & compatible.
        let initial_verdict = geometry.evaluate(control.role);
        if let Some(notice) = initial_verdict.pause_notice() {
            geometry_paused = true;
            let _ = stdout.write(format!("\r\n{notice}\r\n").into_bytes()).await;
        } else if let Some(resize_frame) = geometry.authorized_resize_frame(
            &self.session_name,
            control.role,
            control.control_generation,
        ) {
            let _ = self.transport.send_text(resize_frame).await;
        }

        // Replay frames received while settling initial foreground acquire in exact arrival order.
        while let Some(frame) = deferred_frames.pop_front() {
            if let Some(reason) = self
                .handle_transport_frame(
                    Ok(Some(frame)),
                    &mut control,
                    &mut geometry,
                    &mut geometry_paused,
                    &mut stream,
                    input_queue,
                    &mut pending_acquire_id,
                    &mut pending_resume_id,
                    stdout,
                )
                .await?
            {
                return Ok(reason);
            }
        }

        let mut heartbeat = tokio::time::interval_at(
            tokio::time::Instant::now() + cfg.reconnect_policy.heartbeat_interval,
            cfg.reconnect_policy.heartbeat_interval,
        );
        heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut last_remote_activity = Instant::now();

        loop {
            if *self.cancel.borrow() {
                debug!("terminal session cancelled");
                return Ok(ExitReason::Cancelled);
            }

            #[cfg(unix)]
            {
                tokio::select! {
                    biased;

                    changed = self.cancel.changed() => {
                        if changed.is_err() || *self.cancel.borrow() {
                            return Ok(ExitReason::Cancelled);
                        }
                    }

                    _ = sigterm.recv() => {
                        debug!("SIGTERM received; restoring terminal");
                        return Ok(ExitReason::Signal("SIGTERM"));
                    }

                    _ = sighup.recv() => {
                        debug!("SIGHUP received; restoring terminal");
                        return Ok(ExitReason::Signal("SIGHUP"));
                    }

                    _ = sigint.recv() => {
                        debug!("SIGINT received; restoring terminal");
                        return Ok(ExitReason::Signal("SIGINT"));
                    }

                    _ = heartbeat.tick() => {
                        if last_remote_activity.elapsed() > cfg.reconnect_policy.liveness_timeout {
                            return Ok(ExitReason::TransportLost(format!(
                                "no remote activity for {:?}",
                                cfg.reconnect_policy.liveness_timeout
                            )));
                        }
                        if let Err(err) = self.transport.send_ping().await {
                            return Ok(ExitReason::TransportLost(format!(
                                "heartbeat ping failed: {err}"
                            )));
                        }
                    }

                    _ = sigwinch.recv() => {
                        if let Ok((cols, rows)) = RawTerminal::size() {
                            if cols > 0 && rows > 0 {
                                trace!("SIGWINCH measured local TTY: {cols}x{rows}");
                                geometry.update_local_size(cols, rows);
                                let verdict = geometry.evaluate(control.role);
                                if let Some(notice) = verdict.pause_notice() {
                                    geometry_paused = true;
                                    let _ = stdout.write(format!("\r\n{notice}\r\n").into_bytes()).await;
                                } else {
                                    if geometry_paused {
                                        geometry_paused = false;
                                        let _ = stdout
                                            .write(b"\r\n[nession] Geometry compatible; resuming.\r\n".to_vec())
                                            .await;
                                    }
                                    if let Some(frame) = geometry.authorized_resize_frame(
                                        &self.session_name,
                                        control.role,
                                        control.control_generation,
                                    ) {
                                        if let Err(err) = self.transport.send_text(frame).await {
                                            return Ok(ExitReason::TransportLost(format!(
                                                "terminal.resize send failed: {err}"
                                            )));
                                        }
                                    }
                                }
                            }
                        }
                    }

                    msg = self.transport.recv_text() => {
                        last_remote_activity = Instant::now();
                        if let Some(reason) = self.handle_transport_frame(
                            msg,
                            &mut control,
                            &mut geometry,
                            &mut geometry_paused,
                            &mut stream,
                            input_queue,
                            &mut pending_acquire_id,
                            &mut pending_resume_id,
                            stdout,
                        ).await? {
                            return Ok(reason);
                        }
                    }

                    event = input.recv() => {
                        if let Some(reason) = self.handle_input_event(
                            event,
                            &mut filter,
                            &control,
                            geometry_paused,
                            input_queue,
                            &mut pending_acquire_id,
                            stdout,
                        ).await? {
                            return Ok(reason);
                        }
                    }
                }
            }

            #[cfg(not(unix))]
            {
                tokio::select! {
                    biased;

                    changed = self.cancel.changed() => {
                        if changed.is_err() || *self.cancel.borrow() {
                            return Ok(ExitReason::Cancelled);
                        }
                    }

                    _ = heartbeat.tick() => {
                        if last_remote_activity.elapsed() > cfg.reconnect_policy.liveness_timeout {
                            return Ok(ExitReason::TransportLost(format!(
                                "no remote activity for {:?}",
                                cfg.reconnect_policy.liveness_timeout
                            )));
                        }
                        if let Err(err) = self.transport.send_ping().await {
                            return Ok(ExitReason::TransportLost(format!(
                                "heartbeat ping failed: {err}"
                            )));
                        }
                    }

                    msg = self.transport.recv_text() => {
                        last_remote_activity = Instant::now();
                        if let Some(reason) = self.handle_transport_frame(
                            msg,
                            &mut control,
                            &mut geometry,
                            &mut geometry_paused,
                            &mut stream,
                            input_queue,
                            &mut pending_acquire_id,
                            &mut pending_resume_id,
                            stdout,
                        ).await? {
                            return Ok(reason);
                        }
                    }

                    event = input.recv() => {
                        if let Some(reason) = self.handle_input_event(
                            event,
                            &mut filter,
                            &control,
                            geometry_paused,
                            input_queue,
                            &mut pending_acquire_id,
                            stdout,
                        ).await? {
                            return Ok(reason);
                        }
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn handle_input_event(
        &mut self,
        event: Option<RawInputEvent>,
        filter: &mut InputFilter,
        control: &ControlState,
        geometry_paused: bool,
        input_queue: &mut PendingInputQueue,
        pending_acquire_id: &mut Option<(String, bool)>,
        stdout: &mut BoundedStdoutWriter,
    ) -> Result<Option<ExitReason>> {
        match event {
            None => bail!("terminal input reader stopped unexpectedly"),
            Some(RawInputEvent::Eof) => {
                debug!("local stdin reached EOF");
                Ok(Some(ExitReason::StdinEof))
            }
            Some(RawInputEvent::Error(err)) => Err(err).context("local terminal input read failed"),
            Some(RawInputEvent::Bytes(raw_bytes)) => {
                let filtered = filter.feed(&raw_bytes);
                if !filtered.forward.is_empty() {
                    if !control.is_controller() {
                        // Phase 3: Observer cannot send input; refuse locally.
                        trace!("refused local input while in observer role");
                    } else if geometry_paused {
                        // Phase 3: Refuse fidelity-dependent input while geometry is incompatible.
                        trace!("refused local input while geometry is incompatible");
                    } else {
                        match input_queue.enqueue_frame(&filtered.forward, Instant::now()) {
                            Ok(frame) => {
                                if let Err(err) = self.transport.send_text(frame).await {
                                    return Ok(Some(ExitReason::TransportLost(format!(
                                        "terminal.input send failed: {err}"
                                    ))));
                                }
                            }
                            Err(err) => {
                                warn!("{err}");
                                let _ = stdout
                                    .write(format!("\r\n[nession] {err}\r\n").into_bytes())
                                    .await;
                            }
                        }
                    }
                }

                match filtered.action {
                    Some(LocalEscapeAction::Detach) => {
                        debug!("local detach escape (~.) triggered");
                        Ok(Some(ExitReason::UserDetach))
                    }
                    Some(LocalEscapeAction::TakeControl) => {
                        debug!("local take-control escape (~c) triggered");
                        let req_id = format!("cli-acq-{}", uuid::Uuid::new_v4());
                        let frame = ControlState::build_acquire_frame(&self.session_name, &req_id);
                        if let Err(err) = self.transport.send_text(frame).await {
                            return Ok(Some(ExitReason::TransportLost(format!(
                                "control acquire send failed: {err}"
                            ))));
                        }
                        *pending_acquire_id = Some((req_id, true));
                        Ok(None)
                    }
                    None => Ok(None),
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn handle_transport_frame(
        &mut self,
        msg: Result<Option<String>>,
        control: &mut ControlState,
        geometry: &mut GeometryPolicy,
        geometry_paused: &mut bool,
        stream: &mut StreamConsumer,
        input_queue: &mut PendingInputQueue,
        pending_acquire_id: &mut Option<(String, bool)>,
        pending_resume_id: &mut Option<String>,
        stdout: &mut BoundedStdoutWriter,
    ) -> Result<Option<ExitReason>> {
        let text = match msg {
            Ok(Some(text)) => text,
            Ok(None) => {
                debug!("remote terminal transport closed");
                return Ok(Some(ExitReason::TransportLost(
                    "remote transport closed".to_string(),
                )));
            }
            Err(err) => {
                return Ok(Some(ExitReason::TransportLost(format!(
                    "transport recv failed: {err}"
                ))));
            }
        };

        let Ok(envelope) = serde_json::from_str::<Message<Value>>(&text) else {
            warn!("ignoring malformed JSON frame on terminal socket");
            return Ok(None);
        };

        // Correlated replies to our control.acquire or stream.resume requests.
        if envelope.msg_type == "ok" {
            if pending_acquire_id
                .as_ref()
                .is_some_and(|(id, _)| id == &envelope.id)
            {
                let manual_takeover = pending_acquire_id.take().is_some_and(|(_, manual)| manual);
                if let Ok(resp) =
                    serde_json::from_value::<TerminalControlAcquireResponse>(envelope.payload)
                {
                    let role = control.apply_acquire_response(&resp);
                    input_queue.set_control_generation(control.control_generation);
                    if manual_takeover && role == ControlRole::Controller {
                        let _ = stdout
                            .write(b"\r\n[nession] Control acquired.\r\n".to_vec())
                            .await;
                    }
                    let verdict = geometry.evaluate(role);
                    *geometry_paused = !verdict.is_compatible();
                    if let Some(notice) = verdict.pause_notice() {
                        let _ = stdout.write(format!("\r\n{notice}\r\n").into_bytes()).await;
                    } else if let Some(frame) = geometry.authorized_resize_frame(
                        &self.session_name,
                        role,
                        control.control_generation,
                    ) {
                        let _ = self.transport.send_text(frame).await;
                    }
                }
                return Ok(None);
            }
            if pending_resume_id.as_deref() == Some(envelope.id.as_str()) {
                *pending_resume_id = None;
                if let Ok(resp) =
                    serde_json::from_value::<TerminalStreamResumeResponse>(envelope.payload)
                {
                    let action = stream.on_resume_response(&resp);
                    return self
                        .apply_stream_action(
                            action,
                            control,
                            geometry,
                            geometry_paused,
                            pending_resume_id,
                            stdout,
                        )
                        .await;
                }
                return Ok(None);
            }
            return Ok(None);
        }

        match envelope.msg_type.as_str() {
            wire::AGENT_TERMINAL_OUTPUT => {
                if let Ok(payload) =
                    serde_json::from_value::<TerminalOutputPayload>(envelope.payload)
                {
                    let action = stream.on_output(&payload);
                    return self
                        .apply_stream_action(
                            action,
                            control,
                            geometry,
                            geometry_paused,
                            pending_resume_id,
                            stdout,
                        )
                        .await;
                }
            }
            wire::AGENT_TERMINAL_RESIZE => {
                if let Ok(payload) =
                    serde_json::from_value::<TerminalResizePayload>(envelope.payload)
                {
                    let action = stream.on_resize(&payload);
                    return self
                        .apply_stream_action(
                            action,
                            control,
                            geometry,
                            geometry_paused,
                            pending_resume_id,
                            stdout,
                        )
                        .await;
                }
            }
            wire::AGENT_TERMINAL_CONTROL_CHANGED => {
                if let Ok(payload) =
                    serde_json::from_value::<TerminalControlChangedPayload>(envelope.payload)
                {
                    if payload.session_name == self.session_name {
                        let outcome = control.apply_control_changed(&payload);
                        input_queue.set_control_generation(control.control_generation);
                        if outcome == ControlChangeOutcome::LostControl {
                            let dropped = input_queue.invalidate_on_handoff();
                            if dropped > 0 {
                                warn!(
                                    "control handoff invalidated {dropped} pending input chunk(s)"
                                );
                            }
                        }
                        let verdict = geometry.evaluate(control.role);
                        *geometry_paused = !verdict.is_compatible();
                        if let Some(notice) = verdict.pause_notice() {
                            let _ = stdout.write(format!("\r\n{notice}\r\n").into_bytes()).await;
                        }
                    }
                }
            }
            wire::AGENT_TERMINAL_INPUT_ACK => {
                if let Ok(payload) =
                    serde_json::from_value::<TerminalInputAckPayload>(envelope.payload)
                {
                    if let InputAckOutcome::Uncertain { reason, .. } = input_queue.on_ack(&payload)
                    {
                        warn!("{reason}");
                        let _ = stdout
                            .write(format!("\r\n[nession] {reason}\r\n").into_bytes())
                            .await;
                    }
                }
            }
            wire::AGENT_TERMINAL_RECONCILE_REQUIRED => {
                if let Ok(payload) =
                    serde_json::from_value::<TerminalReconcileRequiredPayload>(envelope.payload)
                {
                    let action = stream.on_reconcile_required(&payload);
                    return self
                        .apply_stream_action(
                            action,
                            control,
                            geometry,
                            geometry_paused,
                            pending_resume_id,
                            stdout,
                        )
                        .await;
                }
            }
            _ => {}
        }

        Ok(None)
    }

    async fn apply_stream_action(
        &mut self,
        action: StreamAction,
        control: &ControlState,
        geometry: &mut GeometryPolicy,
        geometry_paused: &mut bool,
        pending_resume_id: &mut Option<String>,
        stdout: &mut BoundedStdoutWriter,
    ) -> Result<Option<ExitReason>> {
        match action {
            StreamAction::ApplyBootstrap {
                bytes,
                pane_cols,
                pane_rows,
                degraded_notice,
                ..
            } => {
                if let (Some(c), Some(r)) = (pane_cols, pane_rows) {
                    geometry.apply_authoritative_geometry(c, r, None, control.control_generation);
                }
                let verdict = geometry.evaluate(control.role);
                *geometry_paused = !verdict.is_compatible();
                if let Some(notice) = verdict.pause_notice() {
                    let _ = stdout.write(format!("\r\n{notice}\r\n").into_bytes()).await;
                    return Ok(None);
                }
                // Fresh screen replacement before writing bootstrap bytes.
                let mut buf = Vec::with_capacity(bytes.len() + 16);
                buf.extend_from_slice(b"\x1b[2J\x1b[H");
                buf.extend_from_slice(&bytes);
                stdout.write(buf).await?;
                if let Some(notice) = degraded_notice {
                    debug!("{notice}");
                }
                Ok(None)
            }
            StreamAction::WriteLive(bytes) => {
                if !*geometry_paused {
                    stdout.write(bytes).await?;
                }
                Ok(None)
            }
            StreamAction::ApplyResize {
                cols,
                rows,
                control_generation,
            } => {
                geometry.apply_authoritative_geometry(
                    cols,
                    rows,
                    control_generation,
                    control.control_generation,
                );
                let verdict = geometry.evaluate(control.role);
                let was_paused = *geometry_paused;
                *geometry_paused = !verdict.is_compatible();
                if let Some(notice) = verdict.pause_notice() {
                    let _ = stdout.write(format!("\r\n{notice}\r\n").into_bytes()).await;
                } else if was_paused {
                    let _ = stdout
                        .write(b"\r\n[nession] Geometry compatible; resuming.\r\n".to_vec())
                        .await;
                }
                Ok(None)
            }
            StreamAction::ReplayBatch(batch) => {
                for item in batch {
                    match item {
                        StreamAction::WriteLive(bytes) => {
                            if !*geometry_paused {
                                stdout.write(bytes).await?;
                            }
                        }
                        StreamAction::ApplyResize {
                            cols,
                            rows,
                            control_generation,
                        } => {
                            geometry.apply_authoritative_geometry(
                                cols,
                                rows,
                                control_generation,
                                control.control_generation,
                            );
                            let verdict = geometry.evaluate(control.role);
                            *geometry_paused = !verdict.is_compatible();
                        }
                        _ => {}
                    }
                }
                Ok(None)
            }
            StreamAction::RequestResume {
                stream_epoch,
                after_seq,
            } => {
                if pending_resume_id.is_none() {
                    let req_id = format!("cli-res-{}", uuid::Uuid::new_v4());
                    let frame = StreamConsumer::build_resume_frame(
                        &self.session_name,
                        stream_epoch,
                        after_seq,
                        &req_id,
                    );
                    if let Err(err) = self.transport.send_text(frame).await {
                        return Ok(Some(ExitReason::TransportLost(format!(
                            "stream.resume send failed: {err}"
                        ))));
                    }
                    *pending_resume_id = Some(req_id);
                }
                Ok(None)
            }
            StreamAction::ReattachRequired(reason) => {
                Ok(Some(ExitReason::ReattachRequired(reason)))
            }
            StreamAction::Ignore => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    #[test]
    fn key_event_to_bytes_printable_ascii() {
        let ev = KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE);
        assert_eq!(key_event_to_bytes(&ev), Some(vec![b'a']));
    }

    #[test]
    fn key_event_to_bytes_ctrl_c() {
        let ev = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert_eq!(key_event_to_bytes(&ev), Some(vec![0x03]));
    }

    #[test]
    fn key_event_to_bytes_ctrl_d_remains_a_raw_0x04_encoder() {
        let ev = KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL);
        assert_eq!(key_event_to_bytes(&ev), Some(vec![0x04]));
    }

    #[test]
    fn interactive_ctrl_d_is_consumed_including_shift_and_repeat_forms() {
        for code in [KeyCode::Char('d'), KeyCode::Char('D')] {
            assert!(is_interactive_ctrl_d(&KeyEvent::new(
                code,
                KeyModifiers::CONTROL
            )));
            assert!(is_interactive_ctrl_d(&KeyEvent::new(
                code,
                KeyModifiers::CONTROL | KeyModifiers::SHIFT
            )));
        }
    }

    #[test]
    fn build_terminal_input_message_is_valid_json() {
        let msg = build_terminal_input_message("foo", b"hello");
        let v: serde_json::Value = serde_json::from_str(&msg).unwrap();
        assert_eq!(v["msg_type"], "agent.terminal.input");
        assert_eq!(v["payload"]["session_name"], "foo");
        assert_eq!(v["payload"]["data"], "aGVsbG8=");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn initial_foreground_acquire_settles_before_bootstrap_flush_and_live_input() {
        use base64::Engine as _;
        use std::io::Write;
        use std::sync::{Arc, Mutex};
        use std::time::Duration;
        use tokio::sync::mpsc;

        struct ChannelTransport {
            sent: mpsc::UnboundedSender<String>,
            recv: mpsc::UnboundedReceiver<String>,
        }

        #[async_trait::async_trait]
        impl TerminalTransport for ChannelTransport {
            async fn send_text(&mut self, text: String) -> Result<()> {
                self.sent
                    .send(text)
                    .map_err(|_| anyhow::anyhow!("sent channel closed"))
            }
            async fn recv_text(&mut self) -> Result<Option<String>> {
                Ok(self.recv.recv().await)
            }
        }

        struct SharedBufSink(Arc<Mutex<Vec<u8>>>);
        impl Write for SharedBufSink {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let (sent_tx, mut sent_rx) = mpsc::unbounded_channel::<String>();
        let (recv_tx, recv_rx) = mpsc::unbounded_channel::<String>();
        let _keep_recv_open = recv_tx.clone();

        // Pre-queue a bootstrap frame ahead of the delayed `control.acquire` reply
        // (reproducing the exact Relay attach race from #5604 / SC-05).
        let bootstrap = Message::new(
            wire::AGENT_TERMINAL_OUTPUT,
            "boot-1",
            0,
            serde_json::json!({
                "session_name": "work",
                "data": base64::engine::general_purpose::STANDARD.encode(b"SC05_BEFORE_CLI\r\n"),
                "bootstrap": {
                    "requested_lines": 200,
                    "truncated": false,
                    "cut_consistency": "atomic",
                    "fidelity": "full-vt",
                    "stream_epoch": 1,
                    "through_seq": 3,
                    "pane_cols": 80,
                    "pane_rows": 24
                }
            }),
        );
        recv_tx
            .send(serde_json::to_string(&bootstrap).unwrap())
            .unwrap();

        let agent = tokio::spawn(async move {
            // 1. CLI must request foreground control acquire first.
            let acq_raw = sent_rx.recv().await.expect("control.acquire frame");
            let acq: Message<Value> = serde_json::from_str(&acq_raw).unwrap();
            assert_eq!(acq.msg_type, wire::AGENT_TERMINAL_CONTROL_ACQUIRE);

            // Simulate CI / Relay round-trip latency before replying.
            tokio::time::sleep(Duration::from_millis(80)).await;
            let ok = Message::new(
                "ok",
                acq.id,
                0,
                serde_json::json!({
                    "session_name": "work",
                    "generation": 2,
                    "role": "controller",
                    "controller_client_id": "cli",
                    "controller_subscription_id": "sub-cli"
                }),
            );
            recv_tx.send(serde_json::to_string(&ok).unwrap()).unwrap();

            // 2. CLI must forward live input stamped with the newly acquired gen=2.
            loop {
                let raw = sent_rx.recv().await.expect("expected terminal.input");
                let msg: Message<Value> = serde_json::from_str(&raw).unwrap();
                if msg.msg_type == wire::AGENT_TERMINAL_INPUT {
                    assert_eq!(msg.payload["control_generation"], 2);
                    let decoded = base64::engine::general_purpose::STANDARD
                        .decode(msg.payload["data"].as_str().unwrap())
                        .unwrap();
                    assert_eq!(decoded, b"echo SC05_LIVE_OK\r");
                    let live = Message::new(
                        wire::AGENT_TERMINAL_OUTPUT,
                        "live-1",
                        0,
                        serde_json::json!({
                            "session_name": "work",
                            "data": base64::engine::general_purpose::STANDARD.encode(b"SC05_LIVE_OK\r\n"),
                            "stream_epoch": 1,
                            "stream_seq": 4
                        }),
                    );
                    recv_tx.send(serde_json::to_string(&live).unwrap()).unwrap();
                    break;
                }
            }
        });

        let mut fds = [0 as libc::c_int; 2];
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        let (rfd, wfd) = (fds[0], fds[1]);

        let mut input = RawInputReader::start_unix_fd(rfd).unwrap();
        let captured = Arc::new(Mutex::new(Vec::new()));
        let mut stdout = BoundedStdoutWriter::start_with_sink(
            SharedBufSink(Arc::clone(&captured)),
            64,
            1024 * 1024,
            Duration::from_secs(2),
        )
        .unwrap();

        let receipt = AttachReceipt {
            session_name: "work".into(),
            subscriber_generation: Some(2),
            stream_epoch: Some(1),
            stream_cursor: Some(3),
            control_role: Some(ControlRole::Observer),
            control_generation: Some(1),
            controller_client_id: Some("peer-a".into()),
            controller_subscription_id: Some("sub-peer-a".into()),
            input_epoch: Some(1),
            input_applied_through: Some(0),
            terminal_cols: Some(80),
            terminal_capabilities: Vec::new(),
        };
        let mut input_queue = PendingInputQueue::new("work".into(), Some(1), Some(0), Some(1));
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let mut session = TerminalSession::new(
            "work".into(),
            ChannelTransport {
                sent: sent_tx,
                recv: recv_rx,
            },
            cancel_rx,
        );

        let captured_for_driver = Arc::clone(&captured);
        let driver = tokio::spawn(async move {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            while tokio::time::Instant::now() < deadline {
                if String::from_utf8_lossy(&captured_for_driver.lock().unwrap())
                    .contains("SC05_BEFORE_CLI")
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            assert!(
                String::from_utf8_lossy(&captured_for_driver.lock().unwrap())
                    .contains("SC05_BEFORE_CLI"),
                "bootstrap output never arrived"
            );

            // Immediately write live command as soon as bootstrap appears.
            let cmd = b"echo SC05_LIVE_OK\r";
            let n = unsafe { libc::write(wfd, cmd.as_ptr().cast(), cmd.len()) };
            assert_eq!(n.cast_unsigned(), cmd.len());

            while tokio::time::Instant::now() < deadline {
                if String::from_utf8_lossy(&captured_for_driver.lock().unwrap())
                    .contains("SC05_LIVE_OK")
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            assert!(
                String::from_utf8_lossy(&captured_for_driver.lock().unwrap())
                    .contains("SC05_LIVE_OK"),
                "live output never arrived"
            );
            let _ = cancel_tx.send(true);
        });

        let exit = session
            .run_leg(
                &mut input,
                &mut stdout,
                &mut input_queue,
                SessionLegConfig {
                    subscription_id: "sub-cli".into(),
                    receipt,
                    local_cols: 80,
                    local_rows: 24,
                    is_reconnect: false,
                    reconnect_policy: ReconnectPolicy::default(),
                },
            )
            .await
            .unwrap();
        assert_eq!(exit, ExitReason::Cancelled);

        driver.await.unwrap();
        agent.await.unwrap();
        input.shutdown();
        stdout.shutdown();
        unsafe {
            libc::close(rfd);
            libc::close(wfd);
        }
    }
}
