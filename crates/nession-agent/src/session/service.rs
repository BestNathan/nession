//! The Agent's Session service (#2469 slice 3).
//!
//! One service per Agent process: it owns the tmux-facing policy (which
//! `SessionManager`, which attach mode) and is the only place a terminal
//! backend is constructed. A transport handler asks for a Session's backend;
//! it never names `PtySession` or `ControlModeSession` itself.

use std::sync::{Arc, OnceLock};

use anyhow::Result;
use tokio::sync::{mpsc, watch};

use crate::config::AttachMode;
use crate::tmux::control::{ControlModeSession, OutputStream, PaneOutputTap};
use crate::tmux::manager::SessionManager;
use crate::tmux::pty::PtySession;

/// The one Session service the Agent composes.
pub struct SessionService {
    tmux: Arc<SessionManager>,
    attach_mode: AttachMode,
    pane_output_tap: OnceLock<PaneOutputTap>,
}

impl SessionService {
    pub fn new(tmux: Arc<SessionManager>, attach_mode: AttachMode) -> Self {
        Self {
            tmux,
            attach_mode,
            pane_output_tap: OnceLock::new(),
        }
    }

    /// Attach a read-only per-Pane output tap (e.g., native OSC 7501 parser)
    /// to every primary attachment (#5807).
    pub fn set_pane_output_tap(&self, tap: PaneOutputTap) {
        let _ = self.pane_output_tap.set(tap);
    }

    /// The configured read-only output tap, if any (used by Plain PTY attach).
    pub fn pane_output_tap(&self) -> Option<&PaneOutputTap> {
        self.pane_output_tap.get()
    }

    /// The tmux manager every Session operation runs on.
    pub fn tmux(&self) -> &Arc<SessionManager> {
        &self.tmux
    }

    /// How this Agent attaches to tmux (plain PTY or Control Mode).
    pub fn attach_mode(&self) -> &AttachMode {
        &self.attach_mode
    }

    /// Attach one Session's terminal backend.
    ///
    /// `capture_lines` is the Control Mode bootstrap capture size; the plain
    /// PTY backend takes its history from a separate tmux process and ignores
    /// it.
    pub async fn attach(
        &self,
        session_name: &str,
        width: u16,
        height: u16,
        capture_lines: Option<u32>,
    ) -> Result<AttachedBackend> {
        let tmux = self.tmux.tmux_dep();
        self.attach_on(&tmux, session_name, width, height, capture_lines, false)
            .await
    }

    /// Attach one Session's terminal backend on an explicit endpoint.
    ///
    /// The endpoint is verified by the caller (an admitted external server);
    /// this only selects the backend mode. Nothing here reaches for the
    /// process-wide tmux addressing.
    pub async fn attach_on(
        &self,
        tmux: &crate::tmux::ops::TmuxDep,
        session_name: &str,
        width: u16,
        height: u16,
        capture_lines: Option<u32>,
        observing: bool,
    ) -> Result<AttachedBackend> {
        match self.attach_mode {
            AttachMode::Plain => {
                let (session, output) = if observing {
                    PtySession::attach_observing(tmux, session_name, width, height)?
                } else {
                    PtySession::attach(tmux, session_name, width, height)?
                };
                Ok(AttachedBackend::Plain {
                    session: Box::new(session),
                    output,
                })
            }
            AttachMode::Control => {
                let (session, output, resize, capture) = if observing {
                    ControlModeSession::attach_observing(
                        tmux,
                        session_name,
                        width,
                        height,
                        capture_lines,
                    )
                    .await?
                } else {
                    ControlModeSession::attach_with_tap(
                        tmux,
                        session_name,
                        width,
                        height,
                        capture_lines,
                        self.pane_output_tap.get().cloned(),
                    )
                    .await?
                };
                Ok(AttachedBackend::Control {
                    session: Box::new(session),
                    output,
                    resize,
                    capture,
                })
            }
        }
    }
}

/// One attached backend, in the transport's own terms.
pub enum AttachedBackend {
    /// A plain PTY client with its raw byte receiver.
    Plain {
        session: Box<PtySession>,
        output: mpsc::Receiver<Vec<u8>>,
    },
    /// A Control Mode client with its ordered output, authoritative resize
    /// level and bootstrap capture when one was requested.
    Control {
        session: Box<ControlModeSession>,
        output: OutputStream,
        resize: watch::Receiver<(u16, u16)>,
        capture: Option<Vec<u8>>,
    },
}
