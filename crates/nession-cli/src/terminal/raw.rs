//! Bidirectional native terminal runtime and wire helpers (`#4695` Phase 1–2).
//!
//! [`TerminalSession`] composes:
//! - [`RawTerminal`] (RAII termios + alternate screen restoration, no unconditional mouse capture)
//! - [`RawInputReader`] (one lifetime-long raw-byte reader thread, no key reconstruction)
//! - [`BoundedStdoutWriter`] (one dedicated ordered writer thread with bounded queue/timeout)
//! - [`InputFilter`] (SSH-style `~.` detach / `~~` literal / `~c` take-control + `#4872` interactive Ctrl+D)
//! - Separate OS `SIGWINCH` resize discovery and catchable termination signal cleanup.

use std::collections::VecDeque;

use anyhow::{bail, Context, Result};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use futures_util::{SinkExt, StreamExt};
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio_tungstenite::{
    tungstenite::protocol::Message as WsMessage, MaybeTlsStream, WebSocketStream,
};
use tracing::{debug, trace};

use nession_client::{proto_msg, wire};
use nession_protocol::contracts::terminal::v1::{
    TerminalInputPayload, TerminalOutputPayload, TerminalResizePayload,
};

use crate::terminal::escape::{InputFilter, LocalEscapeAction};
use crate::terminal::io::{BoundedStdoutWriter, RawInputEvent, RawInputReader};
pub use crate::terminal::tty::RawTerminal;

/// Explicit exit classification for [`TerminalSession::run`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExitReason {
    /// User triggered the local detach escape (`~.`).
    UserDetach,
    /// Remote session/transport closed cleanly after attach.
    SessionEnded,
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
///
/// Kept for programmatic callers and unit tests; the interactive attach loop
/// reads raw bytes directly from the host TTY via [`RawInputReader`].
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

/// Build a `terminal.input` message. `data` is raw bytes; we base64-encode
/// them into the payload.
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

/// Try to extract `terminal.output` data from a JSON message. Returns `None`
/// for non-output messages or messages that fail to decode.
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

/// The transport half of a [`TerminalSession`]. Generic so mock transports can
/// drive deterministic tests.
#[async_trait::async_trait]
pub trait TerminalTransport: Send + 'static {
    /// Send a text frame to the remote.
    async fn send_text(&mut self, text: String) -> Result<()>;
    /// Receive the next text frame, or `None` if the transport closed.
    async fn recv_text(&mut self) -> Result<Option<String>>;
}

/// WebSocket-based terminal transport wrapping a connection to an Agent (P2P
/// or Relay). Preserves ordered pre-receipt frames ahead of live socket reads.
pub struct WebSocketTransport {
    ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
    pending: VecDeque<String>,
}

impl WebSocketTransport {
    /// Create a new transport wrapping an existing WebSocket connection.
    pub fn new(ws: WebSocketStream<MaybeTlsStream<TcpStream>>) -> Self {
        Self {
            ws,
            pending: VecDeque::new(),
        }
    }

    /// A transport that replays `pending` before reading the socket.
    pub fn with_pending(
        ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
        pending: Vec<String>,
    ) -> Self {
        Self {
            ws,
            pending: pending.into(),
        }
    }

    /// Prepend ordered pre-receipt frames ahead of any unread frames.
    pub fn prepend_pending(&mut self, frames: Vec<String>) {
        for frame in frames.into_iter().rev() {
            self.pending.push_front(frame);
        }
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

    async fn recv_text(&mut self) -> Result<Option<String>> {
        if let Some(text) = self.pending.pop_front() {
            return Ok(Some(text));
        }
        loop {
            match self.ws.next().await {
                Some(Ok(WsMessage::Text(text))) => return Ok(Some(text)),
                Some(Ok(WsMessage::Ping(data))) => {
                    let _ = self.ws.send(WsMessage::Pong(data)).await;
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

    /// Run the interactive forwarding loop on the real local TTY.
    ///
    /// Enters raw mode (RAII guard constructed before mutation), starts one
    /// raw-byte reader and one bounded stdout writer, and unconditionally stops
    /// both workers *before* restoring the local TTY on return or error.
    pub async fn run(mut self) -> Result<ExitReason> {
        let mut raw = RawTerminal::enter()?;
        let mut input = RawInputReader::start_stdin().context("start terminal input reader")?;
        let mut stdout =
            BoundedStdoutWriter::start_stdout().context("start bounded stdout writer")?;

        let result = self.forward_loop(&mut input, &mut stdout).await;

        // Always stop both workers BEFORE restoring termios and leaving alt screen.
        input.shutdown();
        stdout.shutdown();
        raw.deactivate();

        result
    }

    /// Run the forwarding loop with caller-supplied input reader and stdout writer
    /// (used for deterministic backpressure/fault tests without touching host TTY).
    pub async fn run_with_io(
        &mut self,
        input: &mut RawInputReader,
        stdout: &mut BoundedStdoutWriter,
    ) -> Result<ExitReason> {
        self.forward_loop(input, stdout).await
    }

    async fn forward_loop(
        &mut self,
        input: &mut RawInputReader,
        stdout: &mut BoundedStdoutWriter,
    ) -> Result<ExitReason> {
        let mut filter = InputFilter::new(true);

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

                    _ = sigwinch.recv() => {
                        if let Ok((cols, rows)) = RawTerminal::size() {
                            if cols > 0 && rows > 0 {
                                trace!("SIGWINCH resize: {cols}x{rows}");
                                self.transport
                                    .send_text(build_terminal_resize_message(&self.session_name, cols, rows))
                                    .await
                                    .context("terminal.resize send failed")?;
                            }
                        }
                    }

                    event = input.recv() => {
                        if let Some(reason) = self.handle_input_event(event, &mut filter).await? {
                            return Ok(reason);
                        }
                    }

                    msg = self.transport.recv_text() => {
                        if let Some(reason) = self.handle_transport_frame(msg, stdout).await? {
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

                    event = input.recv() => {
                        if let Some(reason) = self.handle_input_event(event, &mut filter).await? {
                            return Ok(reason);
                        }
                    }

                    msg = self.transport.recv_text() => {
                        if let Some(reason) = self.handle_transport_frame(msg, stdout).await? {
                            return Ok(reason);
                        }
                    }
                }
            }
        }
    }

    async fn handle_input_event(
        &mut self,
        event: Option<RawInputEvent>,
        filter: &mut InputFilter,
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
                    self.transport
                        .send_text(build_terminal_input_message(
                            &self.session_name,
                            &filtered.forward,
                        ))
                        .await
                        .context("terminal.input send failed")?;
                }
                match filtered.action {
                    Some(LocalEscapeAction::Detach) => {
                        debug!("local detach escape (~.) triggered");
                        Ok(Some(ExitReason::UserDetach))
                    }
                    Some(LocalEscapeAction::TakeControl) => {
                        // Phase 3 will send `agent.terminal.control.acquire` here.
                        debug!("local take-control escape (~c) received");
                        Ok(None)
                    }
                    None => Ok(None),
                }
            }
        }
    }

    async fn handle_transport_frame(
        &mut self,
        msg: Result<Option<String>>,
        stdout: &mut BoundedStdoutWriter,
    ) -> Result<Option<ExitReason>> {
        match msg {
            Ok(Some(text)) => {
                if let Some(data) = extract_terminal_output(&text) {
                    stdout.write(data).await?;
                }
                Ok(None)
            }
            Ok(None) => {
                debug!("remote terminal transport closed");
                Ok(Some(ExitReason::SessionEnded))
            }
            Err(err) => Err(err).context("transport recv failed"),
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
}
