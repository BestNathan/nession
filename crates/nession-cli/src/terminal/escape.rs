//! Raw-byte local escape & interactive Ctrl+D input filter (`#4695` Phase 1).
//!
//! Preserves original terminal bytes in order — including UTF-8, `Ctrl+B`
//! (remote tmux prefix), `Ctrl+C`, application cursor keys, modified keys,
//! mouse reporting, terminal replies, and bracketed paste — while handling
//! exactly two client-owned policies:
//!
//! 1. **SSH-style line-boundary escape (`~`)**:
//!    - After a line boundary (initial state, `\r`, or `\n`), `~.` detaches
//!      locally without forwarding bytes.
//!    - `~~` forwards a single literal `~`.
//!    - `~c` triggers a local take-control action (Phase 3 ControlLease).
//!    - Any other byte after `~` flushes the buffered `~` and that byte in
//!      order.
//!    - Disabled while inside a bracketed paste (`\x1b[200~` … `\x1b[201~`) so
//!      pasted text containing `\n~.` is forwarded verbatim.
//!
//! 2. **Interactive `Ctrl+D` (`#4872`)**:
//!    - Outside bracketed paste, plain interactive `0x04` bytes are consumed
//!      before forwarding so an accidental `Ctrl+D` cannot terminate the remote
//!      shell.
//!    - Inside bracketed paste, `0x04` remains data and is forwarded verbatim.

const PASTE_START: &[u8] = b"\x1b[200~";
const PASTE_END: &[u8] = b"\x1b[201~";

/// Local control action triggered by the documented escape sequence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalEscapeAction {
    /// `~.` at line boundary — graceful local detach.
    Detach,
    /// `~c` at line boundary — explicit local take-control request.
    TakeControl,
}

/// Output of feeding one raw byte chunk into [`InputFilter`].
#[derive(Debug, Default, PartialEq, Eq)]
pub struct FilterOutput {
    /// Bytes approved for forwarding to the remote PTY, in exact order.
    pub forward: Vec<u8>,
    /// Local action triggered (if any). On `Detach`, bytes after `~.` are not
    /// forwarded.
    pub action: Option<LocalEscapeAction>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EscapeState {
    /// Ready to match `~` as a local escape prefix (start of session or after
    /// `\r` / `\n`).
    AtLineStart,
    /// Saw `~` at line start; holding it until the next byte resolves whether
    /// it is `.`, `~`, `c`, or ordinary data.
    PendingTilde,
    /// In the middle of a line; `~` is ordinary data.
    InLine,
}

/// Stateful raw-byte filter for one interactive CLI attach session.
#[derive(Debug)]
pub struct InputFilter {
    escape: EscapeState,
    in_paste: bool,
    /// Partial match buffer for `\x1b[200~` (when not in paste) or `\x1b[201~`
    /// (when in paste). Bytes in `paste_probe` are already forwarded to the
    /// remote terminal immediately — we only track the suffix match so split
    /// chunks never delay or corrupt escape sequences!
    paste_match_len: usize,
    consume_interactive_ctrl_d: bool,
}

impl Default for InputFilter {
    fn default() -> Self {
        Self::new(true)
    }
}

impl InputFilter {
    /// Create a new filter. `consume_interactive_ctrl_d` should be `true` for
    /// interactive TTY attach (`#4872`).
    pub fn new(consume_interactive_ctrl_d: bool) -> Self {
        Self {
            escape: EscapeState::AtLineStart,
            in_paste: false,
            paste_match_len: 0,
            consume_interactive_ctrl_d,
        }
    }

    /// Feed a chunk of raw bytes from the local TTY.
    pub fn feed(&mut self, incoming: &[u8]) -> FilterOutput {
        let mut out = FilterOutput::default();

        for &b in incoming {
            if self.in_paste {
                out.forward.push(b);
                self.advance_paste_marker(b, PASTE_END, false);
                continue;
            }

            // Handle pending `~` from the previous byte/chunk.
            if self.escape == EscapeState::PendingTilde {
                match b {
                    b'.' => {
                        self.escape = EscapeState::AtLineStart;
                        out.action = Some(LocalEscapeAction::Detach);
                        return out;
                    }
                    b'~' => {
                        // Literal `~` (only one `~` forwarded).
                        out.forward.push(b'~');
                        self.escape = EscapeState::InLine;
                        self.paste_match_len = 0;
                        continue;
                    }
                    b'c' => {
                        // Explicit local take-control (`~c`).
                        self.escape = EscapeState::AtLineStart;
                        out.action = Some(LocalEscapeAction::TakeControl);
                        // Continue processing any remaining bytes or return immediately
                        // so the runtime processes the action before subsequent bytes.
                        return out;
                    }
                    0x04 if self.consume_interactive_ctrl_d => {
                        // Flush the buffered `~` as ordinary data and consume
                        // the interactive Ctrl+D.
                        out.forward.push(b'~');
                        self.escape = EscapeState::InLine;
                        self.paste_match_len = 0;
                        continue;
                    }
                    other => {
                        // Mismatch: flush the buffered `~` and then process `other`
                        // normally below.
                        out.forward.push(b'~');
                        self.escape = EscapeState::InLine;
                        self.paste_match_len = 0;
                        self.process_normal_byte(other, &mut out);
                        continue;
                    }
                }
            }

            // Interactive Ctrl+D policy (#4872): consume plain 0x04 outside paste.
            if b == 0x04 && self.consume_interactive_ctrl_d {
                self.paste_match_len = 0;
                continue;
            }

            // At line start, `~` enters PendingTilde (held back until next byte).
            if self.escape == EscapeState::AtLineStart && b == b'~' {
                self.escape = EscapeState::PendingTilde;
                self.paste_match_len = 0;
                continue;
            }

            self.process_normal_byte(b, &mut out);
        }

        out
    }

    fn process_normal_byte(&mut self, b: u8, out: &mut FilterOutput) {
        out.forward.push(b);
        if b == b'\r' || b == b'\n' {
            self.escape = EscapeState::AtLineStart;
        } else {
            self.escape = EscapeState::InLine;
        }
        self.advance_paste_marker(b, PASTE_START, true);
    }

    fn advance_paste_marker(&mut self, b: u8, marker: &[u8], enter_paste: bool) {
        if marker.get(self.paste_match_len).copied() == Some(b) {
            self.paste_match_len += 1;
            if self.paste_match_len == marker.len() {
                self.in_paste = enter_paste;
                self.paste_match_len = 0;
                if !enter_paste {
                    // Leaving paste returns to InLine (not AtLineStart) unless
                    // the user subsequently presses Enter.
                    self.escape = EscapeState::InLine;
                }
            }
        } else if marker.first().copied() == Some(b) {
            self.paste_match_len = 1;
        } else {
            self.paste_match_len = 0;
        }
    }

    /// Whether a leading `~` is currently held waiting for the next byte.
    #[cfg(test)]
    pub fn has_pending_escape(&self) -> bool {
        self.escape == EscapeState::PendingTilde
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_utf8_ctrl_b_ctrl_c_arrows_mouse_and_replies() {
        let mut filter = InputFilter::new(true);
        let payload = concat!(
            "hello 世界 ",
            "\x02d",           // Ctrl+B then d (remote tmux detach)
            "\x03",            // Ctrl+C
            "\x1bOA",          // application cursor up
            "\x1b[1;5C",       // Ctrl+Right
            "\x1b[<0;12;34M",  // SGR mouse press
            "\x1b[?62;1;2;6c", // DA1 terminal reply
        )
        .as_bytes();
        let out = filter.feed(payload);
        assert_eq!(out.action, None);
        assert_eq!(out.forward, payload);
    }

    #[test]
    fn detach_escape_at_start_and_after_newline_across_splits() {
        // Immediate ~. at session start
        let mut f1 = InputFilter::new(true);
        let a = f1.feed(b"~");
        assert!(a.forward.is_empty());
        assert_eq!(a.action, None);
        assert!(f1.has_pending_escape());
        let b = f1.feed(b".");
        assert!(b.forward.is_empty());
        assert_eq!(b.action, Some(LocalEscapeAction::Detach));

        // After \r split across chunks
        let mut f2 = InputFilter::new(true);
        assert_eq!(f2.feed(b"ls\r").forward, b"ls\r");
        assert!(f2.feed(b"~").forward.is_empty());
        let out = f2.feed(b".trailing");
        assert!(out.forward.is_empty());
        assert_eq!(out.action, Some(LocalEscapeAction::Detach));
    }

    #[test]
    fn tilde_in_middle_of_line_is_not_an_escape() {
        let mut filter = InputFilter::new(true);
        let out = filter.feed(b"cd ~/.config && echo ~.");
        assert_eq!(out.action, None);
        assert_eq!(out.forward, b"cd ~/.config && echo ~.");
    }

    #[test]
    fn literal_double_tilde_and_mismatch_flush_in_order() {
        let mut filter = InputFilter::new(true);
        // ~~ at line start -> single ~
        let out = filter.feed(b"~~/dir\r");
        assert_eq!(out.action, None);
        assert_eq!(out.forward, b"~/dir\r");

        // ~x at line start -> ~x
        let out = filter.feed(b"~x");
        assert_eq!(out.action, None);
        assert_eq!(out.forward, b"~x");

        // ~\r at line start -> ~\r and returns to AtLineStart so next ~. detaches
        let out = filter.feed(b"\r~\r~.");
        assert_eq!(out.forward, b"\r~\r");
        assert_eq!(out.action, Some(LocalEscapeAction::Detach));
    }

    #[test]
    fn take_control_escape_works_at_line_start() {
        let mut filter = InputFilter::new(true);
        let out = filter.feed(b"echo hi\r~c");
        assert_eq!(out.forward, b"echo hi\r");
        assert_eq!(out.action, Some(LocalEscapeAction::TakeControl));
    }

    #[test]
    fn interactive_ctrl_d_consumed_outside_paste_and_preserved_inside_paste() {
        let mut filter = InputFilter::new(true);
        let out = filter.feed(b"\x04\x04echo ok\r");
        assert_eq!(out.action, None);
        assert_eq!(out.forward, b"echo ok\r");

        // Inside bracketed paste (split across chunks), both \n~. and 0x04 are forwarded verbatim!
        let mut paste_out = Vec::new();
        for chunk in [
            &b"\x1b[20"[..],
            &b"0~line1\n~.\x04line2\x1b"[..],
            &b"[201~"[..],
        ] {
            let res = filter.feed(chunk);
            assert_eq!(res.action, None);
            paste_out.extend_from_slice(&res.forward);
        }
        assert_eq!(paste_out, b"\x1b[200~line1\n~.\x04line2\x1b[201~");

        // After paste ends, interactive Ctrl+D is consumed again and \r~. detaches.
        let after = filter.feed(b"\x04\r~.");
        assert_eq!(after.forward, b"\r");
        assert_eq!(after.action, Some(LocalEscapeAction::Detach));
    }
}
