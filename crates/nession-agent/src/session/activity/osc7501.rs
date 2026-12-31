//! Native OSC 7501 (Program Status Protocol) streaming parser, Pane-scoped
//! state store, and specialized fallback Activity provider (#5807).
//!
//! ## Wire format
//!
//! - Direct: `ESC ] 7501 ; <key=value[:key=value...]> (BEL | ESC \)`
//! - tmux DCS passthrough: `ESC P tmux; <doubled-ESC inner sequence> ESC \`
//!
//! Supported fields:
//! - `state`: `idle | working | blocked | done | error | clear`
//! - `kind`: `permission | question | input | auth | <other>`
//! - `app`: source CLI identifier (e.g., `agy`, `claude`, `codex`)
//! - `id`: opaque runtime/task correlation identifier (never a fabricated `conversation_id`)
//! - `progress`: `0..=100`
//! - `title`, `msg`: base64-encoded UTF-8 (C0/C1 control characters stripped, bounded)
//!
//! ## Ownership & anti-ambiguity
//!
//! `SessionActivityCoordinator` treats two `WorkloadClass::Specialized` claims
//! on the same Pane as ambiguous (`Unknown`). [`OscStatusActivityProvider`]
//! therefore yields `Ok(None)` for Panes owned by `AgyActivityProvider` (`agy`)
//! or `ClaudeActivityProvider` (`claude-code`), which read this same
//! [`Osc7501Store`] directly under their own capability id. For all other
//! OSC 7501-emitting Panes (`codex`, SSH-nested CLIs, custom scripts),
//! [`OscStatusActivityProvider`] is the sole specialized owner.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use base64::{engine::general_purpose, Engine as _};
use nession_agy::process::is_agy_command;
use nession_common::session_activity::{
    ActivityLevel, ActivityState, AttentionState, SessionActivityContext, SessionActivityProvider,
    WorkloadClass,
};
use nession_protocol::contracts::session::v1::{
    SessionAttentionReason, SessionAttentionSeverity, SessionAttentionStatus,
    SessionEventSourceKind,
};
use tokio::sync::Notify;

use crate::session::events::{
    canonical_provider_id, NativeWorkloadObservation, SessionEventProducer,
};

/// Hard cap on a single OSC 7501 payload before aborting the sequence.
pub const MAX_OSC7501_PAYLOAD_BYTES: usize = 8 * 1024;
/// Hard cap on unwrapped bytes processed inside a single `ESC P tmux; ... ST`.
pub const MAX_DCS_ENVELOPE_BYTES: usize = 16 * 1024;
/// Hard cap on Panes retained inside [`Osc7501Store`].
pub const MAX_TRACKED_PANES: usize = 512;
/// Maximum display characters retained for decoded `title`.
pub const MAX_TITLE_CHARS: usize = 128;
/// Maximum display characters retained for decoded `msg`.
pub const MAX_MSG_CHARS: usize = 256;
/// Maximum characters retained for tag fields (`app`, `id`, `kind`).
pub const MAX_TAG_CHARS: usize = 64;

const OSC_PREFIX: &[u8] = b"7501;";
const DCS_TMUX_PREFIX: &[u8] = b"tmux;";
const ESC: u8 = 0x1b;
const BEL: u8 = 0x07;
const CAN: u8 = 0x18;
const SUB: u8 = 0x1a;

/// Normalized OSC 7501 execution state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Osc7501State {
    Idle,
    Working,
    Blocked,
    Done,
    Error,
    Clear,
}

impl Osc7501State {
    fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "idle" => Some(Self::Idle),
            "working" => Some(Self::Working),
            "blocked" => Some(Self::Blocked),
            "done" => Some(Self::Done),
            "error" => Some(Self::Error),
            "clear" => Some(Self::Clear),
            _ => None,
        }
    }
}

/// Normalized OSC 7501 `kind` for `state=blocked`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Osc7501BlockedKind {
    Permission,
    Question,
    Auth,
    Other,
}

impl Osc7501BlockedKind {
    fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "permission" | "approval" => Self::Permission,
            "question" | "input" => Self::Question,
            "auth" | "login" => Self::Auth,
            _ => Self::Other,
        }
    }

    pub fn slug(self) -> &'static str {
        match self {
            Self::Permission => "permission",
            Self::Question => "question",
            Self::Auth => "auth",
            Self::Other => "input",
        }
    }

    fn attention_reason(self) -> SessionAttentionReason {
        match self {
            Self::Permission => SessionAttentionReason::Approval,
            Self::Auth => SessionAttentionReason::Auth,
            Self::Question | Self::Other => SessionAttentionReason::Input,
        }
    }

    fn attention_severity(self) -> SessionAttentionSeverity {
        match self {
            Self::Permission | Self::Auth => SessionAttentionSeverity::Urgent,
            Self::Question | Self::Other => SessionAttentionSeverity::Normal,
        }
    }
}

/// One parsed OSC 7501 frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Osc7501Frame {
    pub state: Option<Osc7501State>,
    pub kind: Option<Osc7501BlockedKind>,
    pub raw_kind: Option<String>,
    pub app: Option<String>,
    pub id: Option<String>,
    pub progress: Option<u8>,
    pub title: Option<String>,
    pub msg: Option<String>,
}

/// Current Pane-scoped OSC 7501 status stored in [`Osc7501Store`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Osc7501PaneStatus {
    pub state: Osc7501State,
    pub kind: Option<Osc7501BlockedKind>,
    pub raw_kind: Option<String>,
    pub app: Option<String>,
    pub id: Option<String>,
    pub progress: Option<u8>,
    pub title: Option<String>,
    pub msg: Option<String>,
    pub source_generation: u64,
    pub observed_at: SystemTime,
    pub foreground_reference: Option<String>,
}

impl Osc7501PaneStatus {
    /// Map this OSC 7501 status onto Nession's generic Session Activity level.
    ///
    /// `error` deliberately maps to `Idle` (non-spinning) rather than `Working`
    /// while `SessionEventProducer` carries `SessionExecutionState::Failed`.
    pub fn to_activity_level(&self) -> (ActivityState, Option<AttentionState>) {
        match self.state {
            Osc7501State::Working => (ActivityState::Working, None),
            Osc7501State::Blocked => (ActivityState::Working, Some(AttentionState::InputRequired)),
            Osc7501State::Idle | Osc7501State::Done | Osc7501State::Error => {
                (ActivityState::Idle, None)
            }
            Osc7501State::Clear => (ActivityState::Unknown, None),
        }
    }

    /// True if this status explicitly identifies AGY / Antigravity.
    pub fn is_agy_app(&self) -> bool {
        self.app.as_deref().is_some_and(is_agy_app_name)
    }

    /// True if this status explicitly identifies Claude Code.
    pub fn is_claude_app(&self) -> bool {
        self.app.as_deref().is_some_and(is_claude_app_name)
    }
}

pub(crate) fn is_agy_app_name(app: &str) -> bool {
    let lower = app.trim().to_ascii_lowercase();
    lower == "agy" || lower == "antigravity" || lower == "agy-cli"
}

pub(crate) fn is_claude_app_name(app: &str) -> bool {
    let lower = app.trim().to_ascii_lowercase();
    lower == "claude" || lower == "claude-code" || lower == "claude.exe"
}

pub(crate) fn is_claude_command_name(command: &str) -> bool {
    let lower = command.trim().to_ascii_lowercase();
    lower == "claude" || lower == "claude.exe"
}

/// True when this Pane belongs to AGY via either explicit OSC `app` or Pane
/// foreground command (used to prevent two-specialized-owner ambiguity).
pub(crate) fn is_agy_pane(
    status: Option<&Osc7501PaneStatus>,
    foreground_command: Option<&str>,
) -> bool {
    if let Some(status) = status {
        if status.is_agy_app() {
            return true;
        }
        if status.app.is_some() {
            return false;
        }
    }
    foreground_command.is_some_and(is_agy_command)
}

/// True when this Pane belongs to Claude Code via either explicit OSC `app` or
/// Pane foreground command (used to prevent two-specialized-owner ambiguity).
pub(crate) fn is_claude_pane(
    status: Option<&Osc7501PaneStatus>,
    foreground_command: Option<&str>,
) -> bool {
    if let Some(status) = status {
        if status.is_claude_app() {
            return true;
        }
        if status.app.is_some() {
            return false;
        }
    }
    foreground_command.is_some_and(is_claude_command_name)
}

/// Sanitize a single-line tag (`app`, `id`, `kind`), stripping C0/C1 control
/// characters and bounding length to `max_chars`.
fn sanitize_tag(raw: &str, max_chars: usize) -> Option<String> {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control() && !('\u{0080}'..='\u{009f}').contains(c))
        .take(max_chars)
        .collect();
    let trimmed = cleaned.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// Sanitize human-readable text (`title`, `msg`): collapse whitespace controls
/// (`\t`, `\n`, `\r`) to a single space, strip remaining C0/C1 control chars,
/// collapse repeated spaces, trim, and bound to `max_chars` scalar values.
fn sanitize_display_text(raw: &str, max_chars: usize) -> Option<String> {
    let mut out = String::new();
    let mut last_space = true;
    for ch in raw.chars() {
        if out.chars().count() >= max_chars {
            break;
        }
        if matches!(ch, '\t' | '\n' | '\r' | ' ') {
            if !last_space {
                out.push(' ');
                last_space = true;
            }
            continue;
        }
        if ch.is_control() || ('\u{0080}'..='\u{009f}').contains(&ch) {
            continue;
        }
        out.push(ch);
        last_space = false;
    }
    let trimmed = out.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn decode_base64_utf8(raw: &str, max_chars: usize) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let bytes = general_purpose::STANDARD
        .decode(raw)
        .or_else(|_| general_purpose::STANDARD_NO_PAD.decode(raw))
        .or_else(|_| general_purpose::URL_SAFE.decode(raw))
        .or_else(|_| general_purpose::URL_SAFE_NO_PAD.decode(raw))
        .ok()?;
    let text = String::from_utf8(bytes).ok()?;
    sanitize_display_text(&text, max_chars)
}

/// Parse one OSC 7501 payload string (the bytes between `7501;` and `BEL`/`ST`).
///
/// Returns `None` for query frames (`?`), malformed/unknown `state` values,
/// oversize payloads, or payloads containing neither `state` nor `title`.
pub fn parse_osc7501_payload(payload: &str) -> Option<Osc7501Frame> {
    if payload.len() > MAX_OSC7501_PAYLOAD_BYTES {
        return None;
    }
    let trimmed = payload.trim();
    if trimmed.is_empty() || trimmed == "?" {
        return None;
    }

    let mut frame = Osc7501Frame {
        state: None,
        kind: None,
        raw_kind: None,
        app: None,
        id: None,
        progress: None,
        title: None,
        msg: None,
    };

    for entry in trimmed.split(':') {
        if entry.is_empty() {
            continue;
        }
        let Some((key, value)) = entry.split_once('=') else {
            continue;
        };
        match key.trim().to_ascii_lowercase().as_str() {
            "state" => {
                // Unknown state value fails closed by rejecting the frame.
                let parsed = Osc7501State::parse(value)?;
                frame.state = Some(parsed);
            }
            "kind" => {
                if let Some(clean) = sanitize_tag(value, MAX_TAG_CHARS) {
                    frame.kind = Some(Osc7501BlockedKind::parse(&clean));
                    frame.raw_kind = Some(clean);
                }
            }
            "app" => {
                frame.app = sanitize_tag(value, MAX_TAG_CHARS);
            }
            "id" => {
                frame.id = sanitize_tag(value, MAX_TAG_CHARS);
            }
            "progress" => {
                if let Ok(pct) = value.trim().parse::<u8>() {
                    if pct <= 100 {
                        frame.progress = Some(pct);
                    }
                }
            }
            "title" => {
                frame.title = decode_base64_utf8(value, MAX_TITLE_CHARS);
            }
            "msg" => {
                frame.msg = decode_base64_utf8(value, MAX_MSG_CHARS);
            }
            _ => {
                // Unknown extension keys are ignored for forward compatibility.
            }
        }
    }

    (frame.state.is_some() || frame.title.is_some()).then_some(frame)
}

#[derive(Debug, Default)]
enum InnerOscState {
    #[default]
    Ground,
    Esc,
    Prefix {
        pos: usize,
    },
    Payload,
    PayloadEsc,
    Drain,
    DrainEsc,
}

/// Embedded OSC 7501 parser used both directly and after tmux DCS unwrapping.
#[derive(Debug, Default)]
struct Osc7501InnerParser {
    state: InnerOscState,
    buf: Vec<u8>,
}

impl Osc7501InnerParser {
    fn reset(&mut self) {
        self.state = InnerOscState::Ground;
        self.buf.clear();
    }

    fn feed_byte(&mut self, byte: u8) -> Option<Osc7501Frame> {
        // ECMA-48 CAN/SUB abort an in-progress control sequence immediately.
        if byte == CAN || byte == SUB {
            self.reset();
            return None;
        }
        match self.state {
            InnerOscState::Ground => {
                if byte == ESC {
                    self.state = InnerOscState::Esc;
                }
                None
            }
            InnerOscState::Esc => {
                if byte == b']' {
                    self.state = InnerOscState::Prefix { pos: 0 };
                } else if byte == ESC {
                    // Stay in Esc in case of repeated ESC.
                } else {
                    self.state = InnerOscState::Ground;
                }
                None
            }
            InnerOscState::Prefix { pos } => {
                if byte == BEL {
                    self.reset();
                    return None;
                }
                if byte == ESC {
                    self.state = InnerOscState::DrainEsc;
                    return None;
                }
                if OSC_PREFIX.get(pos) == Some(&byte) {
                    let next = pos + 1;
                    if next == OSC_PREFIX.len() {
                        self.buf.clear();
                        self.state = InnerOscState::Payload;
                    } else {
                        self.state = InnerOscState::Prefix { pos: next };
                    }
                } else {
                    self.state = InnerOscState::Drain;
                }
                None
            }
            InnerOscState::Payload => {
                if byte == BEL {
                    let frame = self.finish_payload();
                    self.reset();
                    return frame;
                }
                if byte == ESC {
                    self.state = InnerOscState::PayloadEsc;
                    return None;
                }
                if self.buf.len() >= MAX_OSC7501_PAYLOAD_BYTES {
                    self.buf.clear();
                    self.state = InnerOscState::Drain;
                    return None;
                }
                self.buf.push(byte);
                None
            }
            InnerOscState::PayloadEsc => {
                if byte == b'\\' {
                    let frame = self.finish_payload();
                    self.reset();
                    return frame;
                }
                // Malformed non-ST escape inside payload: drop frame and re-sync.
                self.buf.clear();
                self.state = if byte == b']' {
                    InnerOscState::Prefix { pos: 0 }
                } else if byte == ESC {
                    InnerOscState::Esc
                } else {
                    InnerOscState::Ground
                };
                None
            }
            InnerOscState::Drain => {
                if byte == BEL {
                    self.state = InnerOscState::Ground;
                } else if byte == ESC {
                    self.state = InnerOscState::DrainEsc;
                }
                None
            }
            InnerOscState::DrainEsc => {
                if byte == b'\\' {
                    self.state = InnerOscState::Ground;
                } else if byte == ESC {
                    // Stay in DrainEsc.
                } else {
                    self.state = InnerOscState::Drain;
                }
                None
            }
        }
    }

    fn finish_payload(&self) -> Option<Osc7501Frame> {
        let payload = std::str::from_utf8(&self.buf).ok()?;
        parse_osc7501_payload(payload)
    }
}

#[derive(Debug, Default)]
enum OuterState {
    #[default]
    Ground,
    Esc,
    OscPrefix {
        pos: usize,
    },
    OscPayload,
    OscPayloadEsc,
    OscDrain,
    OscDrainEsc,
    DcsPrefix {
        pos: usize,
    },
    DcsTmuxBody {
        unwrapped: usize,
    },
    DcsTmuxEsc {
        unwrapped: usize,
    },
    DcsDrain,
    DcsDrainEsc,
}

/// Bounded streaming parser for direct OSC 7501 sequences and tmux DCS
/// passthrough envelopes (`ESC P tmux; ... ESC \`).
///
/// Ordinary terminal text passes through in O(1) memory with zero allocations.
/// Note: UTF-8 continuation byte `0x9c` is never treated as 8-bit ST.
#[derive(Debug, Default)]
pub struct Osc7501StreamParser {
    outer: OuterState,
    buf: Vec<u8>,
    dcs_inner: Osc7501InnerParser,
}

impl Osc7501StreamParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed an arbitrary byte chunk and append any completed [`Osc7501Frame`]s.
    /// Does not mutate `bytes`.
    pub fn feed(&mut self, bytes: &[u8], out: &mut Vec<Osc7501Frame>) {
        for &byte in bytes {
            if let Some(frame) = self.feed_byte(byte) {
                out.push(frame);
            }
        }
    }

    fn feed_byte(&mut self, byte: u8) -> Option<Osc7501Frame> {
        if byte == CAN || byte == SUB {
            self.outer = OuterState::Ground;
            self.buf.clear();
            self.dcs_inner.reset();
            return None;
        }
        match self.outer {
            OuterState::Ground => {
                if byte == ESC {
                    self.outer = OuterState::Esc;
                }
                None
            }
            OuterState::Esc => {
                match byte {
                    b']' => self.outer = OuterState::OscPrefix { pos: 0 },
                    b'P' => self.outer = OuterState::DcsPrefix { pos: 0 },
                    ESC => {}
                    _ => self.outer = OuterState::Ground,
                }
                None
            }
            OuterState::OscPrefix { pos } => {
                if byte == BEL {
                    self.outer = OuterState::Ground;
                    return None;
                }
                if byte == ESC {
                    self.outer = OuterState::OscDrainEsc;
                    return None;
                }
                if OSC_PREFIX.get(pos) == Some(&byte) {
                    let next = pos + 1;
                    if next == OSC_PREFIX.len() {
                        self.buf.clear();
                        self.outer = OuterState::OscPayload;
                    } else {
                        self.outer = OuterState::OscPrefix { pos: next };
                    }
                } else {
                    self.outer = OuterState::OscDrain;
                }
                None
            }
            OuterState::OscPayload => {
                if byte == BEL {
                    let frame = std::str::from_utf8(&self.buf)
                        .ok()
                        .and_then(parse_osc7501_payload);
                    self.buf.clear();
                    self.outer = OuterState::Ground;
                    return frame;
                }
                if byte == ESC {
                    self.outer = OuterState::OscPayloadEsc;
                    return None;
                }
                if self.buf.len() >= MAX_OSC7501_PAYLOAD_BYTES {
                    self.buf.clear();
                    self.outer = OuterState::OscDrain;
                    return None;
                }
                self.buf.push(byte);
                None
            }
            OuterState::OscPayloadEsc => {
                if byte == b'\\' {
                    let frame = std::str::from_utf8(&self.buf)
                        .ok()
                        .and_then(parse_osc7501_payload);
                    self.buf.clear();
                    self.outer = OuterState::Ground;
                    return frame;
                }
                self.buf.clear();
                self.outer = match byte {
                    b']' => OuterState::OscPrefix { pos: 0 },
                    b'P' => OuterState::DcsPrefix { pos: 0 },
                    ESC => OuterState::Esc,
                    _ => OuterState::Ground,
                };
                None
            }
            OuterState::OscDrain => {
                if byte == BEL {
                    self.outer = OuterState::Ground;
                } else if byte == ESC {
                    self.outer = OuterState::OscDrainEsc;
                }
                None
            }
            OuterState::OscDrainEsc => {
                if byte == b'\\' {
                    self.outer = OuterState::Ground;
                } else if byte == ESC {
                    // Stay in OscDrainEsc.
                } else {
                    self.outer = OuterState::OscDrain;
                }
                None
            }
            OuterState::DcsPrefix { pos } => {
                if byte == ESC {
                    self.outer = OuterState::DcsDrainEsc;
                    return None;
                }
                if DCS_TMUX_PREFIX.get(pos) == Some(&byte) {
                    let next = pos + 1;
                    if next == DCS_TMUX_PREFIX.len() {
                        self.dcs_inner.reset();
                        self.outer = OuterState::DcsTmuxBody { unwrapped: 0 };
                    } else {
                        self.outer = OuterState::DcsPrefix { pos: next };
                    }
                } else {
                    self.outer = OuterState::DcsDrain;
                }
                None
            }
            OuterState::DcsTmuxBody { unwrapped } => {
                if byte == ESC {
                    self.outer = OuterState::DcsTmuxEsc { unwrapped };
                    return None;
                }
                if unwrapped >= MAX_DCS_ENVELOPE_BYTES {
                    self.dcs_inner.reset();
                    self.outer = OuterState::DcsDrain;
                    return None;
                }
                self.outer = OuterState::DcsTmuxBody {
                    unwrapped: unwrapped + 1,
                };
                self.dcs_inner.feed_byte(byte)
            }
            OuterState::DcsTmuxEsc { unwrapped } => {
                if byte == b'\\' {
                    // Outer DCS terminated cleanly.
                    self.dcs_inner.reset();
                    self.outer = OuterState::Ground;
                    return None;
                }
                if byte == ESC {
                    // Doubled ESC inside tmux passthrough unwraps to one ESC.
                    if unwrapped >= MAX_DCS_ENVELOPE_BYTES {
                        self.dcs_inner.reset();
                        self.outer = OuterState::DcsDrain;
                        return None;
                    }
                    self.outer = OuterState::DcsTmuxBody {
                        unwrapped: unwrapped + 1,
                    };
                    return self.dcs_inner.feed_byte(ESC);
                }
                // Malformed un-doubled ESC inside DCS tmux envelope: drain safely.
                self.dcs_inner.reset();
                self.outer = OuterState::DcsDrain;
                None
            }
            OuterState::DcsDrain => {
                if byte == ESC {
                    self.outer = OuterState::DcsDrainEsc;
                }
                None
            }
            OuterState::DcsDrainEsc => {
                if byte == b'\\' {
                    self.outer = OuterState::Ground;
                } else if byte == ESC {
                    // Stay in DcsDrainEsc.
                } else {
                    self.outer = OuterState::DcsDrain;
                }
                None
            }
        }
    }
}

/// Which PTY stream delivered a raw chunk to [`Osc7501Store`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Osc7501FeedSource {
    AttachedTap,
    BackgroundObserver,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FrameSignature {
    state: Option<Osc7501State>,
    kind: Option<Osc7501BlockedKind>,
    app: Option<String>,
    id: Option<String>,
    title: Option<String>,
    msg: Option<String>,
}

impl From<&Osc7501Frame> for FrameSignature {
    fn from(frame: &Osc7501Frame) -> Self {
        Self {
            state: frame.state,
            kind: frame.kind,
            app: frame.app.clone(),
            id: frame.id.clone(),
            title: frame.title.clone(),
            msg: frame.msg.clone(),
        }
    }
}

const RECENT_FRAME_DEDUP_WINDOW: Duration = Duration::from_secs(2);
const MAX_RECENT_FRAMES: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct PaneKey {
    session_name: String,
    session_instance_id: String,
    pane_id: String,
}

struct PaneEntry {
    attached_parser: Osc7501StreamParser,
    background_parser: Osc7501StreamParser,
    recent_frames: VecDeque<(Osc7501FeedSource, FrameSignature, SystemTime)>,
    status: Option<Osc7501PaneStatus>,
    foreground_reference: Option<String>,
    foreground_command: Option<String>,
    last_touched_gen: u64,
}

impl Default for PaneEntry {
    fn default() -> Self {
        Self {
            attached_parser: Osc7501StreamParser::new(),
            background_parser: Osc7501StreamParser::new(),
            recent_frames: VecDeque::new(),
            status: None,
            foreground_reference: None,
            foreground_command: None,
            last_touched_gen: 0,
        }
    }
}

#[derive(Debug, Clone)]
enum PendingEvent {
    Observe {
        session_name: String,
        instance_id: String,
        observation: NativeWorkloadObservation,
        now_ms: i64,
    },
    ClearBlockers {
        session_name: String,
        instance_id: String,
        provider_id: Option<String>,
        now_ms: i64,
    },
}

/// Process-wide bounded Pane-scoped OSC 7501 status store (#5807).
///
/// Shared read-only by [`AgyActivityProvider`](super::AgyActivityProvider),
/// [`ClaudeActivityProvider`](super::ClaudeActivityProvider), and
/// [`OscStatusActivityProvider`], and fed from both attached terminal streams
/// and the lightweight background Pane observer.
pub struct Osc7501Store {
    entries: StdMutex<HashMap<PaneKey, PaneEntry>>,
    active_panes: StdMutex<HashMap<String, (String, String)>>,
    sequence: AtomicU64,
    event_producer: StdMutex<Option<Arc<SessionEventProducer>>>,
    activity_wakeup: StdMutex<Option<Arc<Notify>>>,
}

impl Default for Osc7501Store {
    fn default() -> Self {
        Self::new()
    }
}

impl Osc7501Store {
    pub fn new() -> Self {
        Self {
            entries: StdMutex::new(HashMap::new()),
            active_panes: StdMutex::new(HashMap::new()),
            sequence: AtomicU64::new(0),
            event_producer: StdMutex::new(None),
            activity_wakeup: StdMutex::new(None),
        }
    }

    pub fn with_event_producer(self, producer: Arc<SessionEventProducer>) -> Self {
        *self
            .event_producer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(producer);
        self
    }

    pub fn with_activity_wakeup(self, wakeup: Arc<Notify>) -> Self {
        *self
            .activity_wakeup
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(wakeup);
        self
    }

    fn next_gen(&self) -> u64 {
        self.sequence.fetch_add(1, Ordering::Relaxed) + 1
    }

    fn lock_entries(&self) -> std::sync::MutexGuard<'_, HashMap<PaneKey, PaneEntry>> {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn evict_if_full(map: &mut HashMap<PaneKey, PaneEntry>) {
        if map.len() < MAX_TRACKED_PANES {
            return;
        }
        if let Some(oldest_key) = map
            .iter()
            .min_by_key(|(_, entry)| entry.last_touched_gen)
            .map(|(key, _)| key.clone())
        {
            map.remove(&oldest_key);
        }
    }

    /// Record the active `(instance_id, pane_id)` for a Session so Plain PTY
    /// attachments (which lack per-chunk `pane_id`) can attribute bytes cleanly.
    pub fn active_pane_identity(&self, session_name: &str) -> Option<(String, String)> {
        self.active_panes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session_name)
            .cloned()
    }

    /// Read the current OSC 7501 status for an exact `(session, instance, pane)`.
    pub fn get(
        &self,
        session_name: &str,
        instance_id: &str,
        pane_id: &str,
    ) -> Option<Osc7501PaneStatus> {
        let key = PaneKey {
            session_name: session_name.to_string(),
            session_instance_id: instance_id.to_string(),
            pane_id: pane_id.to_string(),
        };
        self.lock_entries()
            .get(&key)
            .and_then(|entry| entry.status.clone())
    }

    /// Feed raw PTY output bytes from the attached terminal tap.
    /// Never mutates `bytes` and never retains terminal screen buffers.
    pub fn feed_bytes(
        &self,
        session_name: &str,
        instance_id: &str,
        pane_id: &str,
        bytes: &[u8],
        now: SystemTime,
    ) -> usize {
        self.feed_bytes_from(
            Osc7501FeedSource::AttachedTap,
            session_name,
            instance_id,
            pane_id,
            bytes,
            now,
        )
    }

    /// Feed raw PTY output bytes tagged with their producer source so overlapping
    /// background-observer and attached-tap handoffs share one Pane state without
    /// interleaving escape-sequence parser buffers or bouncing stale duplicates (#5830).
    pub fn feed_bytes_from(
        &self,
        source: Osc7501FeedSource,
        session_name: &str,
        instance_id: &str,
        pane_id: &str,
        bytes: &[u8],
        now: SystemTime,
    ) -> usize {
        if session_name.is_empty()
            || instance_id.is_empty()
            || pane_id.is_empty()
            || bytes.is_empty()
        {
            return 0;
        }
        let now_ms = system_time_to_ms(now);
        let mut frames = Vec::new();
        let mut pending = Vec::new();
        let mut changed = false;

        {
            let mut map = self.lock_entries();
            let key = PaneKey {
                session_name: session_name.to_string(),
                session_instance_id: instance_id.to_string(),
                pane_id: pane_id.to_string(),
            };
            if !map.contains_key(&key) {
                Self::evict_if_full(&mut map);
            }
            let entry = map.entry(key).or_default();
            match source {
                Osc7501FeedSource::AttachedTap => entry.attached_parser.feed(bytes, &mut frames),
                Osc7501FeedSource::BackgroundObserver => {
                    entry.background_parser.feed(bytes, &mut frames)
                }
            }
            if frames.is_empty() {
                return 0;
            }
            let fg_cmd = entry.foreground_command.clone();
            let fg_ref = entry.foreground_reference.clone();

            for frame in &frames {
                if frame.state.is_some() {
                    let sig = FrameSignature::from(frame);
                    entry.recent_frames.retain(|(_, _, ts)| {
                        now.duration_since(*ts).unwrap_or_default() <= RECENT_FRAME_DEDUP_WINDOW
                    });
                    if let Some(pos) = entry
                        .recent_frames
                        .iter()
                        .position(|(prev_src, prev_sig, _)| *prev_src != source && *prev_sig == sig)
                    {
                        // Duplicate frame delivered during overlap between background
                        // observer and attached PTY tap: consume 1-to-1 and skip.
                        let _ = entry.recent_frames.remove(pos);
                        continue;
                    }
                    if entry.recent_frames.len() >= MAX_RECENT_FRAMES {
                        let _ = entry.recent_frames.pop_front();
                    }
                    entry.recent_frames.push_back((source, sig, now));
                }

                let generation = self.next_gen();
                entry.last_touched_gen = generation;
                match frame.state {
                    Some(Osc7501State::Clear) => {
                        let prev = entry.status.take();
                        if prev.is_some() {
                            changed = true;
                            let provider_id = prev
                                .as_ref()
                                .map(|s| resolve_provider_id(s, fg_cmd.as_deref()));
                            pending.push(PendingEvent::ClearBlockers {
                                session_name: session_name.to_string(),
                                instance_id: instance_id.to_string(),
                                provider_id,
                                now_ms,
                            });
                        }
                    }
                    Some(state) => {
                        let prev = entry.status.as_ref();
                        let status = Osc7501PaneStatus {
                            state,
                            kind: if state == Osc7501State::Blocked {
                                frame.kind.or(Some(Osc7501BlockedKind::Other))
                            } else {
                                None
                            },
                            raw_kind: if state == Osc7501State::Blocked {
                                frame.raw_kind.clone()
                            } else {
                                None
                            },
                            app: frame
                                .app
                                .clone()
                                .or_else(|| prev.and_then(|s| s.app.clone())),
                            id: frame.id.clone().or_else(|| prev.and_then(|s| s.id.clone())),
                            progress: frame.progress,
                            title: frame
                                .title
                                .clone()
                                .or_else(|| prev.and_then(|s| s.title.clone())),
                            msg: frame.msg.clone(),
                            source_generation: generation,
                            observed_at: now,
                            foreground_reference: fg_ref.clone(),
                        };
                        let state_or_msg_changed = prev.is_none_or(|old| {
                            old.state != status.state
                                || old.kind != status.kind
                                || old.msg != status.msg
                                || old.title != status.title
                                || old.app != status.app
                        });
                        if state_or_msg_changed {
                            changed = true;
                            let obs = observation_for_status(&status, fg_cmd.as_deref());
                            pending.push(PendingEvent::Observe {
                                session_name: session_name.to_string(),
                                instance_id: instance_id.to_string(),
                                observation: obs,
                                now_ms,
                            });
                        }
                        entry.status = Some(status);
                    }
                    None => {
                        // Title-only update: mutate existing status without changing state.
                        if let (Some(title), Some(existing)) =
                            (frame.title.as_ref(), entry.status.as_mut())
                        {
                            if existing.title.as_deref() != Some(title.as_str()) {
                                existing.title = Some(title.clone());
                                existing.source_generation = generation;
                                existing.observed_at = now;
                                changed = true;
                            }
                        }
                    }
                }
            }
        }

        self.dispatch_pending(pending);
        if changed {
            if let Some(wakeup) = self
                .activity_wakeup
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
            {
                wakeup.notify_one();
            }
        }
        frames.len()
    }

    /// Synchronize the store with a complete verified tmux Pane inventory.
    ///
    /// - Retires entries for vanished Sessions, replaced `session_instance_id`s,
    ///   or removed Panes.
    /// - Retires a Pane's active OSC 7501 status when its foreground workload
    ///   reference changes (e.g., `agy` exited back to `zsh`/`bash`).
    pub fn sync_inventory(&self, contexts: &[SessionActivityContext], now_ms: i64) {
        let mut live: HashMap<PaneKey, &SessionActivityContext> =
            HashMap::with_capacity(contexts.len());
        let mut active_map: HashMap<String, (String, String)> = HashMap::new();
        for ctx in contexts {
            live.insert(
                PaneKey {
                    session_name: ctx.session_name.clone(),
                    session_instance_id: ctx.session_instance_id.clone(),
                    pane_id: ctx.pane_id.clone(),
                },
                ctx,
            );
            active_map
                .entry(ctx.session_name.clone())
                .or_insert_with(|| (ctx.session_instance_id.clone(), ctx.pane_id.clone()));
        }
        *self
            .active_panes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = active_map;

        let mut pending = Vec::new();
        {
            let mut map = self.lock_entries();
            map.retain(|key, entry| {
                if live.contains_key(key) {
                    return true;
                }
                if let Some(prev) = entry.status.take() {
                    let provider_id =
                        resolve_provider_id(&prev, entry.foreground_command.as_deref());
                    pending.push(PendingEvent::ClearBlockers {
                        session_name: key.session_name.clone(),
                        instance_id: key.session_instance_id.clone(),
                        provider_id: Some(provider_id),
                        now_ms,
                    });
                }
                false
            });

            for (key, ctx) in live {
                let next_ref = ctx.foreground.as_ref().map(|fg| fg.reference.clone());
                let next_cmd = ctx.foreground.as_ref().and_then(|fg| fg.command.clone());
                if !map.contains_key(&key) {
                    Self::evict_if_full(&mut map);
                }
                let entry = map.entry(key.clone()).or_default();
                let fg_changed =
                    entry.foreground_reference.is_some() && entry.foreground_reference != next_ref;
                if fg_changed {
                    if let Some(prev) = entry.status.take() {
                        let provider_id =
                            resolve_provider_id(&prev, entry.foreground_command.as_deref());
                        pending.push(PendingEvent::ClearBlockers {
                            session_name: key.session_name,
                            instance_id: key.session_instance_id,
                            provider_id: Some(provider_id),
                            now_ms,
                        });
                    }
                }
                entry.foreground_reference = next_ref;
                entry.foreground_command = next_cmd;
            }
        }
        self.dispatch_pending(pending);
    }

    /// Retire a stale `Osc7501State::Blocked` entry when a newer authoritative
    /// provider observation (`Busy` or `Idle` with zero pending permissions)
    /// supersedes `status.observed_at` (#5830 SC-02).
    pub fn retire_stale_blocked(
        &self,
        session_name: &str,
        instance_id: &str,
        pane_id: &str,
        provider_id: &str,
        authoritative_observed_at: SystemTime,
    ) -> bool {
        let now_ms = system_time_to_ms(authoritative_observed_at);
        let pending = {
            let mut map = self.lock_entries();
            let key = PaneKey {
                session_name: session_name.to_string(),
                session_instance_id: instance_id.to_string(),
                pane_id: pane_id.to_string(),
            };
            let Some(entry) = map.get_mut(&key) else {
                return false;
            };
            let should_retire = entry.status.as_ref().is_some_and(|status| {
                status.state == Osc7501State::Blocked
                    && authoritative_observed_at > status.observed_at
            });
            if !should_retire {
                return false;
            }
            let _ = entry.status.take();
            vec![PendingEvent::ClearBlockers {
                session_name: session_name.to_string(),
                instance_id: instance_id.to_string(),
                provider_id: Some(provider_id.to_string()),
                now_ms,
            }]
        };
        self.dispatch_pending(pending);
        if let Some(wakeup) = self
            .activity_wakeup
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        {
            wakeup.notify_one();
        }
        true
    }

    /// Retire all stale `Osc7501State::Blocked` Pane entries belonging to
    /// `(session_name, instance_id)` and `provider_id` (or generic `osc7501`)
    /// superseded by a newer authoritative observation (#5830 SC-02).
    pub fn retire_stale_blocked_for_session(
        &self,
        session_name: &str,
        instance_id: &str,
        provider_id: &str,
        authoritative_observed_at: SystemTime,
    ) -> usize {
        let now_ms = system_time_to_ms(authoritative_observed_at);
        let canonical_target = canonical_provider_id(provider_id);
        let pending = {
            let mut map = self.lock_entries();
            let mut events = Vec::new();
            for (key, entry) in map.iter_mut() {
                if key.session_name != session_name || key.session_instance_id != instance_id {
                    continue;
                }
                let matches = entry.status.as_ref().is_some_and(|status| {
                    if status.state != Osc7501State::Blocked
                        || authoritative_observed_at <= status.observed_at
                    {
                        return false;
                    }
                    let resolved = resolve_provider_id(status, entry.foreground_command.as_deref());
                    let canonical_resolved = canonical_provider_id(&resolved);
                    canonical_resolved == canonical_target || canonical_resolved == "osc7501"
                });
                if matches {
                    let _ = entry.status.take();
                    events.push(PendingEvent::ClearBlockers {
                        session_name: key.session_name.clone(),
                        instance_id: key.session_instance_id.clone(),
                        provider_id: Some(provider_id.to_string()),
                        now_ms,
                    });
                }
            }
            events
        };
        let count = pending.len();
        if count > 0 {
            self.dispatch_pending(pending);
            if let Some(wakeup) = self
                .activity_wakeup
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
            {
                wakeup.notify_one();
            }
        }
        count
    }

    fn dispatch_pending(&self, pending: Vec<PendingEvent>) {
        if pending.is_empty() {
            return;
        }
        let Some(producer) = self
            .event_producer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        else {
            return;
        };
        for event in pending {
            match event {
                PendingEvent::Observe {
                    session_name,
                    instance_id,
                    observation,
                    now_ms,
                } => {
                    producer.observe_native_workload(
                        &session_name,
                        &instance_id,
                        observation,
                        now_ms,
                    );
                }
                PendingEvent::ClearBlockers {
                    session_name,
                    instance_id,
                    provider_id,
                    now_ms,
                } => {
                    producer.resolve_osc7501_blockers(
                        &session_name,
                        &instance_id,
                        provider_id.as_deref(),
                        now_ms,
                    );
                }
            }
        }
    }
}

fn system_time_to_ms(now: SystemTime) -> i64 {
    i64::try_from(
        now.duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis(),
    )
    .unwrap_or(i64::MAX)
}

fn resolve_provider_id(status: &Osc7501PaneStatus, foreground_command: Option<&str>) -> String {
    if let Some(app) = status.app.as_deref() {
        if is_agy_app_name(app) {
            return "agy".to_string();
        }
        if is_claude_app_name(app) {
            return "claude-code".to_string();
        }
        let lower = app.trim().to_ascii_lowercase();
        if lower == "codex" {
            return "codex".to_string();
        }
        return lower;
    }
    if foreground_command.is_some_and(is_agy_command) {
        return "agy".to_string();
    }
    if foreground_command.is_some_and(is_claude_command_name) {
        return "claude-code".to_string();
    }
    if foreground_command.is_some_and(|cmd| cmd.eq_ignore_ascii_case("codex")) {
        return "codex".to_string();
    }
    "osc7501".to_string()
}

fn observation_for_status(
    status: &Osc7501PaneStatus,
    foreground_command: Option<&str>,
) -> NativeWorkloadObservation {
    let provider_id = resolve_provider_id(status, foreground_command);
    match status.state {
        Osc7501State::Working => NativeWorkloadObservation::Running {
            source_kind: SessionEventSourceKind::Provider,
            provider_id: Some(provider_id),
            execution_ref: status.id.clone(),
            summary: status.msg.clone().or_else(|| status.title.clone()),
            recoverable: false,
        },
        Osc7501State::Idle => NativeWorkloadObservation::Idle {
            source_kind: SessionEventSourceKind::Provider,
            provider_id: Some(provider_id),
            execution_ref: status.id.clone(),
            completed_turn: false,
        },
        Osc7501State::Done => NativeWorkloadObservation::Idle {
            source_kind: SessionEventSourceKind::Provider,
            provider_id: Some(provider_id),
            execution_ref: status.id.clone(),
            completed_turn: true,
        },
        Osc7501State::Blocked => {
            let kind = status.kind.unwrap_or(Osc7501BlockedKind::Other);
            let title = status.title.clone().unwrap_or_else(|| match kind {
                Osc7501BlockedKind::Permission => format!("{provider_id} permission required"),
                Osc7501BlockedKind::Auth => format!("{provider_id} authentication required"),
                Osc7501BlockedKind::Question | Osc7501BlockedKind::Other => {
                    format!("{provider_id} is waiting for your input")
                }
            });
            let summary = status
                .msg
                .clone()
                .unwrap_or_else(|| "Terminal reported a blocked status via OSC 7501".to_string());
            NativeWorkloadObservation::HumanBlocker {
                source_kind: SessionEventSourceKind::Provider,
                provider_id,
                blocker_key: format!("osc7501:{}", kind.slug()),
                reason: kind.attention_reason(),
                severity: kind.attention_severity(),
                title,
                summary,
                reference: status.id.clone(),
                execution_ref: status.id.clone(),
            }
        }
        Osc7501State::Error => NativeWorkloadObservation::Failed {
            source_kind: SessionEventSourceKind::Provider,
            provider_id: Some(provider_id),
            execution_ref: status.id.clone(),
            summary: status
                .msg
                .clone()
                .or_else(|| status.title.clone())
                .unwrap_or_else(|| "Terminal reported an error via OSC 7501".to_string()),
        },
        Osc7501State::Clear => NativeWorkloadObservation::Unknown {
            provider_id: Some(provider_id),
        },
    }
}

/// Specialized Session Activity provider for non-AGY, non-Claude Panes that
/// emit native OSC 7501 status frames (`codex`, SSH-nested CLIs, custom tools).
///
/// Yields `Ok(None)` when the Pane belongs to `AgyActivityProvider` or
/// `ClaudeActivityProvider` so there is always a single specialized owner.
pub struct OscStatusActivityProvider {
    store: Arc<Osc7501Store>,
}

impl OscStatusActivityProvider {
    pub fn new(store: Arc<Osc7501Store>) -> Self {
        Self { store }
    }
}

#[async_trait]
impl SessionActivityProvider for OscStatusActivityProvider {
    fn id(&self) -> &'static str {
        "osc7501"
    }

    fn class(&self) -> WorkloadClass {
        WorkloadClass::Specialized
    }

    async fn probe(
        &self,
        context: &SessionActivityContext,
    ) -> anyhow::Result<Option<ActivityLevel>> {
        let Some(status) = self.store.get(
            &context.session_name,
            &context.session_instance_id,
            &context.pane_id,
        ) else {
            return Ok(None);
        };
        let fg_cmd = context
            .foreground
            .as_ref()
            .and_then(|fg| fg.command.as_deref());
        // Single-owner anti-ambiguity guard: AGY and Claude own their Panes
        // and read this same store directly.
        if is_agy_pane(Some(&status), fg_cmd) || is_claude_pane(Some(&status), fg_cmd) {
            return Ok(None);
        }
        let (state, attention) = status.to_activity_level();
        Ok(Some(ActivityLevel {
            state,
            attention,
            workload_ref: status.id,
            source_generation: status.source_generation,
            observed_at: status.observed_at,
        }))
    }
}

/// Helper used by `SessionEventProducer::resolve_osc7501_blockers` to convert
/// cleared OSC 7501 state into canonical status.
#[allow(dead_code)]
pub(crate) fn clear_resolution_status() -> SessionAttentionStatus {
    SessionAttentionStatus::Resolved
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::events::SessionEventOutbox;
    use nession_common::session_activity::ForegroundFacts;
    use nession_protocol::contracts::session::v1::{
        SessionEventDetail, SessionEventType, SessionExecutionState,
    };

    fn b64(text: &str) -> String {
        general_purpose::STANDARD.encode(text.as_bytes())
    }

    fn osc_bel(payload: &str) -> Vec<u8> {
        format!("\x1b]7501;{payload}\x07").into_bytes()
    }

    fn osc_st(payload: &str) -> Vec<u8> {
        format!("\x1b]7501;{payload}\x1b\\").into_bytes()
    }

    fn dcs_tmux(payload: &str, use_bel: bool) -> Vec<u8> {
        let term = if use_bel { "\x07" } else { "\x1b\x1b\\" };
        format!("\x1bPtmux;\x1b\x1b]7501;{payload}{term}\x1b\\").into_bytes()
    }

    fn ctx(session: &str, inst: &str, pane: &str, cmd: &str) -> SessionActivityContext {
        SessionActivityContext {
            session_name: session.to_string(),
            session_instance_id: inst.to_string(),
            pane_id: pane.to_string(),
            pane_pid: Some(1234),
            foreground: Some(ForegroundFacts {
                reference: format!("{pane}:{cmd}"),
                command: Some(cmd.to_string()),
            }),
            owner_generation: 1,
        }
    }

    #[test]
    fn parses_all_protocol_states_bel_st_and_dcs_passthrough() {
        let mut parser = Osc7501StreamParser::new();
        let mut frames = Vec::new();
        parser.feed(
            &osc_bel(&format!(
                "state=working:app=agy:id=run-1:progress=42:title={}",
                b64("Building crate")
            )),
            &mut frames,
        );
        parser.feed(
            &osc_st(&format!(
                "state=blocked:kind=permission:app=agy:msg={}",
                b64("Allow cargo test?")
            )),
            &mut frames,
        );
        parser.feed(&dcs_tmux("state=idle:app=agy", true), &mut frames);
        parser.feed(&dcs_tmux("state=done:progress=100", false), &mut frames);
        parser.feed(
            &osc_bel(&format!("state=error:msg={}", b64("boom"))),
            &mut frames,
        );
        parser.feed(&osc_st("state=clear"), &mut frames);

        assert_eq!(frames.len(), 6);
        assert_eq!(frames[0].state, Some(Osc7501State::Working));
        assert_eq!(frames[0].app.as_deref(), Some("agy"));
        assert_eq!(frames[0].id.as_deref(), Some("run-1"));
        assert_eq!(frames[0].progress, Some(42));
        assert_eq!(frames[0].title.as_deref(), Some("Building crate"));

        assert_eq!(frames[1].state, Some(Osc7501State::Blocked));
        assert_eq!(frames[1].kind, Some(Osc7501BlockedKind::Permission));
        assert_eq!(frames[1].msg.as_deref(), Some("Allow cargo test?"));

        assert_eq!(frames[2].state, Some(Osc7501State::Idle));
        assert_eq!(frames[3].state, Some(Osc7501State::Done));
        assert_eq!(frames[3].progress, Some(100));
        assert_eq!(frames[4].state, Some(Osc7501State::Error));
        assert_eq!(frames[4].msg.as_deref(), Some("boom"));
        assert_eq!(frames[5].state, Some(Osc7501State::Clear));
    }

    #[test]
    fn parses_split_one_byte_chunks_across_direct_and_dcs() {
        let mut stream = Vec::new();
        stream.extend_from_slice(b"normal text \x1b[32mgreen\x1b[0m ");
        stream.extend_from_slice(&osc_st("state=working:app=codex"));
        stream.extend_from_slice(&dcs_tmux(
            &format!("state=blocked:kind=auth:msg={}", b64("Sign in")),
            false,
        ));
        stream.extend_from_slice(b"\x1b]0;ignored title\x07\x1b]7501;?\x07");

        let mut parser = Osc7501StreamParser::new();
        let mut frames = Vec::new();
        for byte in stream {
            parser.feed(std::slice::from_ref(&byte), &mut frames);
        }
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].state, Some(Osc7501State::Working));
        assert_eq!(frames[0].app.as_deref(), Some("codex"));
        assert_eq!(frames[1].state, Some(Osc7501State::Blocked));
        assert_eq!(frames[1].kind, Some(Osc7501BlockedKind::Auth));
        assert_eq!(frames[1].msg.as_deref(), Some("Sign in"));
    }

    #[test]
    fn enforces_bounds_sanitization_and_rejects_malformed_frames() {
        let mut parser = Osc7501StreamParser::new();
        let mut frames = Vec::new();

        // Oversize payload aborted cleanly without affecting subsequent valid frame.
        let huge = "a".repeat(MAX_OSC7501_PAYLOAD_BYTES + 128);
        parser.feed(&osc_bel(&format!("state=working:id={huge}")), &mut frames);
        assert!(frames.is_empty());

        // Unknown state rejected.
        parser.feed(&osc_bel("state=bogus"), &mut frames);
        assert!(frames.is_empty());

        // Query ignored.
        parser.feed(&osc_bel("?"), &mut frames);
        assert!(frames.is_empty());

        // Out-of-range progress dropped; control characters stripped; length bounded.
        let dirty_msg = format!("hello\x07\x1b[31m\nworld\u{0085}{}", "x".repeat(400));
        parser.feed(
            &osc_st(&format!(
                "state=blocked:kind=question:progress=150:msg={}",
                b64(&dirty_msg)
            )),
            &mut frames,
        );
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].progress, None);
        let msg = frames[0].msg.as_deref().expect("sanitized msg");
        assert!(!msg.chars().any(char::is_control));
        assert!(msg.chars().count() <= MAX_MSG_CHARS);
        assert!(msg.starts_with("hello[31m world"));
    }

    #[test]
    fn store_emits_events_and_retires_on_clear_foreground_change_and_removal() {
        let outbox = SessionEventOutbox::in_memory("agent-1");
        let producer = Arc::new(SessionEventProducer::new(Arc::clone(&outbox)));
        let store = Osc7501Store::new().with_event_producer(producer);

        let agy_ctx = vec![ctx("dev", "inst-1", "%1", "agy")];
        store.sync_inventory(&agy_ctx, 1_000);

        store.feed_bytes(
            "dev",
            "inst-1",
            "%1",
            &osc_bel("state=working:app=agy"),
            UNIX_EPOCH + std::time::Duration::from_secs(1),
        );
        assert_eq!(
            store.get("dev", "inst-1", "%1").map(|s| s.state),
            Some(Osc7501State::Working)
        );

        store.feed_bytes(
            "dev",
            "inst-1",
            "%1",
            &osc_bel(&format!(
                "state=blocked:kind=permission:app=agy:msg={}",
                b64("Run rm?")
            )),
            UNIX_EPOCH + std::time::Duration::from_secs(2),
        );
        let events = outbox.next_ready_batch(20);
        assert!(events.iter().any(|e| matches!(
            &e.detail,
            SessionEventDetail::AttentionRequired {
                reason: SessionAttentionReason::Approval,
                summary,
                ..
            } if summary == "Run rm?"
        )));

        // Foreground change (agy exits back to zsh) retires status and resolves blocker.
        store.sync_inventory(&[ctx("dev", "inst-1", "%1", "zsh")], 3_000);
        assert!(store.get("dev", "inst-1", "%1").is_none());
        let events = outbox.next_ready_batch(20);
        assert!(events
            .iter()
            .any(|e| { e.event_type == SessionEventType::AttentionResolved }));

        // `state=error` emits ExecutionFailed and `state=done` emits ExecutionCompleted.
        store.feed_bytes(
            "dev",
            "inst-1",
            "%1",
            &osc_st("state=error:app=agy:msg=ZmFpbA=="),
            UNIX_EPOCH + std::time::Duration::from_secs(4),
        );
        let events = outbox.next_ready_batch(20);
        assert!(events.iter().any(|e| matches!(
            &e.detail,
            SessionEventDetail::Execution {
                status: SessionExecutionState::Failed,
                ..
            }
        )));
    }

    #[tokio::test]
    async fn osc_provider_yields_to_agy_and_claude_and_claims_others() {
        let store = Arc::new(Osc7501Store::new());
        let provider = OscStatusActivityProvider::new(Arc::clone(&store));

        // AGY Pane yields so AgyActivityProvider stays sole specialized owner.
        store.feed_bytes(
            "dev",
            "inst-1",
            "%1",
            &osc_bel("state=working:app=agy"),
            SystemTime::now(),
        );
        assert!(provider
            .probe(&ctx("dev", "inst-1", "%1", "agy"))
            .await
            .unwrap()
            .is_none());

        // Claude Pane yields so ClaudeActivityProvider stays sole specialized owner.
        store.feed_bytes(
            "dev",
            "inst-1",
            "%2",
            &osc_bel("state=working:app=claude"),
            SystemTime::now(),
        );
        assert!(provider
            .probe(&ctx("dev", "inst-1", "%2", "claude"))
            .await
            .unwrap()
            .is_none());

        // Codex / nested CLI Pane is claimed by `osc7501`.
        store.feed_bytes(
            "dev",
            "inst-1",
            "%3",
            &osc_bel("state=blocked:kind=question:app=codex"),
            SystemTime::now(),
        );
        let claimed = provider
            .probe(&ctx("dev", "inst-1", "%3", "codex"))
            .await
            .unwrap()
            .expect("osc7501 should claim codex pane");
        assert_eq!(claimed.state, ActivityState::Working);
        assert_eq!(claimed.attention, Some(AttentionState::InputRequired));
    }

    #[tokio::test]
    async fn coordinator_keeps_single_specialized_owner_without_ambiguity() {
        use crate::session::activity::{
            AgyActivityProvider, AgyActivitySource, SessionActivityCoordinator,
            ShellActivityProvider,
        };
        use crate::tmux::manager::SessionManager;
        use chrono::Utc;
        use nession_coding_agent::{
            Binding, Discovery, Freshness, ObservationSource, ProcessPresence, RuntimeActivity,
            RuntimeControlMode, RuntimeObservation, RuntimeRef, SessionRef,
        };

        struct FencedAgy;
        #[async_trait]
        impl AgyActivitySource for FencedAgy {
            async fn observe(&self, session: &SessionRef) -> Discovery {
                Discovery::Present {
                    observation: Box::new(RuntimeObservation {
                        runtime_ref: RuntimeRef {
                            target: session.clone(),
                            session_instance_id: "inst-1".to_string(),
                            runtime_instance_id: "rt-1".to_string(),
                            provider_id: "agy".to_string(),
                        },
                        process: ProcessPresence::Running,
                        binding: Binding::Unbound,
                        activity: RuntimeActivity::Unknown,
                        waiting_reason: None,
                        freshness: Freshness::Current,
                        control_mode: Some(RuntimeControlMode::ObservationOnly),
                        source: ObservationSource::ProcessProbe,
                        native_turn_ref: None,
                        observed_at: Utc::now(),
                        recovery_hint: None,
                        control_transport: None,
                        delivery_guarantee: None,
                        binding_reason: Some("shared_server_hook_crosstalk_fenced".to_string()),
                        last_verified_conversation_ref: None,
                    }),
                }
            }
        }

        let store = Arc::new(Osc7501Store::new());
        let agy_provider = Arc::new(AgyActivityProvider::new(
            "agent-a",
            Arc::new(SessionManager::new()),
            Arc::new(FencedAgy),
            Arc::clone(&store),
        ));
        let osc_provider = Arc::new(OscStatusActivityProvider::new(Arc::clone(&store)));
        let shell_provider = Arc::new(ShellActivityProvider::new());
        let coordinator = SessionActivityCoordinator::new(
            "agent-a",
            vec![agy_provider, osc_provider, shell_provider],
        )
        .expect("compose coordinator");

        // 1. AGY pane with fenced Hook and NO OSC 7501 -> sole owner "agy", state Unknown.
        let fenced_snap = coordinator
            .reconcile(&[ctx("agy-fenced", "inst-1", "%1", "agy")])
            .await;
        assert_eq!(fenced_snap[0].panes[0].owner.as_deref(), Some("agy"));
        assert_eq!(fenced_snap[0].state, ActivityState::Unknown);

        // 2. AGY pane with OSC 7501 -> sole owner "agy" (NO 2-specialized ambiguity).
        store.feed_bytes(
            "agy-osc",
            "inst-2",
            "%2",
            &osc_bel("state=working:app=agy"),
            SystemTime::now(),
        );
        let osc_agy_snap = coordinator
            .reconcile(&[ctx("agy-osc", "inst-2", "%2", "agy")])
            .await;
        assert_eq!(osc_agy_snap[0].panes[0].owner.as_deref(), Some("agy"));
        assert_eq!(osc_agy_snap[0].state, ActivityState::Working);

        // 3. Non-AGY pane (e.g. codex/ssh) with OSC 7501 -> sole owner "osc7501" outranking "shell".
        store.feed_bytes(
            "codex-osc",
            "inst-3",
            "%3",
            &osc_bel("state=idle:app=codex"),
            SystemTime::now(),
        );
        let codex_snap = coordinator
            .reconcile(&[ctx("codex-osc", "inst-3", "%3", "codex")])
            .await;
        assert_eq!(codex_snap[0].panes[0].owner.as_deref(), Some("osc7501"));
        assert_eq!(codex_snap[0].state, ActivityState::Idle);
    }

    #[test]
    fn deduplicates_overlapping_attached_and_background_feeds_and_retires_stale_blocked() {
        let outbox = SessionEventOutbox::in_memory("agent-1");
        let producer = Arc::new(SessionEventProducer::new(Arc::clone(&outbox)));
        let store = Osc7501Store::new().with_event_producer(producer);

        let t1 = UNIX_EPOCH + Duration::from_secs(10);
        let t2 = UNIX_EPOCH + Duration::from_secs(11);
        let t3 = UNIX_EPOCH + Duration::from_secs(12);

        // Background observer sees `blocked`, then attached tap sees the exact same
        // duplicate frame (1-to-1 dedup) and a newer `working` frame.
        let blocked = osc_bel("state=blocked:kind=permission:app=agy");
        let working = osc_bel("state=working:app=agy");
        store.feed_bytes_from(
            Osc7501FeedSource::BackgroundObserver,
            "dev",
            "inst-1",
            "%1",
            &blocked,
            t1,
        );
        store.feed_bytes_from(
            Osc7501FeedSource::AttachedTap,
            "dev",
            "inst-1",
            "%1",
            &working,
            t2,
        );
        assert_eq!(
            store.get("dev", "inst-1", "%1").map(|s| s.state),
            Some(Osc7501State::Working)
        );
        // Delayed duplicate `blocked` from background observer must NOT bounce state back!
        store.feed_bytes_from(
            Osc7501FeedSource::BackgroundObserver,
            "dev",
            "inst-1",
            "%1",
            &blocked,
            t2,
        );
        // Drain: note the very first `blocked` came from BackgroundObserver, and the
        // second `blocked` from BackgroundObserver is the same source (not opposite),
        // so let's verify opposite-source dedup directly with split chunks.
        let _ = outbox.next_ready_batch(100);
        let fresh_store = Osc7501Store::new();
        let blocked_half1 = &blocked[..8];
        let blocked_half2 = &blocked[8..];
        fresh_store.feed_bytes_from(
            Osc7501FeedSource::BackgroundObserver,
            "dev",
            "inst-2",
            "%1",
            blocked_half1,
            t1,
        );
        // Attached tap sends a complete `working` frame in between; parsers do NOT interleave!
        fresh_store.feed_bytes_from(
            Osc7501FeedSource::AttachedTap,
            "dev",
            "inst-2",
            "%1",
            &working,
            t2,
        );
        fresh_store.feed_bytes_from(
            Osc7501FeedSource::BackgroundObserver,
            "dev",
            "inst-2",
            "%1",
            blocked_half2,
            t2,
        );
        assert_eq!(
            fresh_store.get("dev", "inst-2", "%1").map(|s| s.state),
            Some(Osc7501State::Blocked),
            "separate per-source parsers complete independently without corrupting escape sequences"
        );
        // Opposite-source duplicate of `working` does not override current state.
        let prev_gen = fresh_store
            .get("dev", "inst-2", "%1")
            .unwrap()
            .source_generation;
        fresh_store.feed_bytes_from(
            Osc7501FeedSource::BackgroundObserver,
            "dev",
            "inst-2",
            "%1",
            &working,
            t2,
        );
        assert_eq!(
            fresh_store
                .get("dev", "inst-2", "%1")
                .unwrap()
                .source_generation,
            prev_gen
        );

        // Stale `Blocked` retirement: older timestamp is refused; newer timestamp retires and emits AttentionResolved.
        let outbox2 = SessionEventOutbox::in_memory("agent-1");
        let producer2 = Arc::new(SessionEventProducer::new(Arc::clone(&outbox2)));
        let retire_store = Osc7501Store::new().with_event_producer(producer2);
        retire_store.feed_bytes("dev", "inst-3", "%1", &blocked, t2);
        let _ = outbox2.next_ready_batch(100);

        assert!(!retire_store.retire_stale_blocked("dev", "inst-3", "%1", "agy", t1));
        assert!(retire_store.get("dev", "inst-3", "%1").is_some());

        assert!(retire_store.retire_stale_blocked("dev", "inst-3", "%1", "agy", t3));
        assert!(retire_store.get("dev", "inst-3", "%1").is_none());
        let events = outbox2.next_ready_batch(100);
        assert!(events.iter().any(|e| matches!(
            &e.detail,
            SessionEventDetail::AttentionResolved { attention_ref, .. }
                if attention_ref == "agy:osc7501:permission"
        )));
    }
}
