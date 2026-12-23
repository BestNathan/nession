//! The tmux **semantic** boundary: the one place this crate encodes what a
//! reusable tmux *operation* means.
//!
//! [`TmuxCommand`] owns *process addressing* — which binary, which socket, and the
//! `TMUX`/`TMUX_TMPDIR` stripping that keeps a child process from describing
//! some other server. It says nothing about *grammar*, and that gap is not
//! theoretical. One capability (`set-environment`) was written twice: once in
//! `manager.rs`, correctly, and once in `env.rs`, where the copy invented
//! `set-environment -t <session> -e KEY=VALUE`. `-e` is `new-session`'s flag and
//! a joined `KEY=VALUE` is not a variable name, so tmux refused every call,
//! every variable it was asked for went unset, and every caller reported
//! success (#980).
//!
//! So this module owns the operation and its argument vector. Nothing else does:
//!
//! ```text
//! TmuxCommand                                   = process / socket boundary
//! TmuxOps                                       = tmux semantic boundary
//! SessionManager / EnvManager / attach backends = Nession domain boundary
//! ```
//!
//! ## What it deliberately does not offer
//!
//! There is **no `run(args: &[&str])`**. A generic argv runner would leave the
//! grammar with the caller — `-e` would still be writable, just from one more
//! place — and the point of the boundary is that a caller *cannot express* the
//! wrong shape. The operations below take typed parameters and build a private,
//! fixed-arity argument vector, so there is nowhere for `-e` to come from.
//!
//! ## What it deliberately does not decide
//!
//! Result *policy* belongs to the caller, because it is a property of the call
//! and not of the operation. The same `set-environment` is `Required` when a
//! user asked for those variables and `BestEffort` when it propagates an
//! environment an earlier stage already established to windows that do not
//! exist yet. So
//! every operation here returns its failure and none of them swallows one; a
//! caller choosing `BestEffort` has to say so, and it says it in its own code
//! where a reader can see it.
//!
//! ## What is deliberately not here: control-mode command lines
//!
//! `control.rs` writes `send-keys … -H <hex>` and `resize-window …` to an
//! attached control-mode client's **stdin** rather than spawning anything. That
//! is tmux grammar too, and it is a *different operation* from the argv
//! [`TmuxOps::send_keys`] below — different flag, different payload encoding
//! (raw bytes rather than key names), different transport. It cannot become an
//! operation here as things stand either, because an operation's one guarantee
//! is that it returns the failure it caused, and that transport has no failure
//! to return: nothing is spawned, so there is no exit status, no stderr, and
//! tmux's answer to a bad line arrives asynchronously on the same pipe the
//! output comes back on. One `send_keys` covering both would be one name for
//! two incompatible result semantics. It is also the same shape as
//! `resize-window`, which #991 assigns to its step 8 — so that transport's seam
//! gets designed once both shapes are known, not from the first of them.
//!
//! [`TmuxCommand`]: crate::process::TmuxCommand

use std::collections::HashMap;
use std::time::Duration;

use anyhow::{Context, Result};

use crate::process::TmuxCommand;
use crate::script::{
    encode_env_contract_script, encode_new_session_script, encode_set_environment_script,
    redact_tmux_stderr, validate_env_entry, validate_env_key, validate_tmux_arg,
    EnvTransportLimits, StreamTransportMode,
};

/// The settle delay between a literal text burst and its Enter in
/// [`TmuxOps::send_literal_line`] (#4665).
///
/// Long enough for a full-screen TUI to consume the text burst as its own
/// input event before the Enter arrives; short enough that typing a line stays
/// interactive. The value is a heuristic separation, not a measured protocol
/// constant — the proof that the line was actually submitted is the caller's
/// read-back, never this delay.
pub const PASTE_SETTLE_DELAY: Duration = Duration::from_millis(250);

/// tmux's own words for "this session does not hold that variable".
///
/// `show-environment <name>` exits 1 both when the variable is unset and when
/// the session does not exist — measured on tmux 3.6b, both messages on stderr:
///
/// ```text
/// $ tmux -S <sock> show-environment -t probe NESSION_MISSING
/// unknown variable: NESSION_MISSING                            (exit 1)
/// $ tmux -S <sock> show-environment -t nope NESSION_A
/// no such session: nope                                        (exit 1)
/// ```
///
/// The exit status alone therefore cannot tell "it is not there" from "I could
/// not look", and only this message separates them. Matching on tmux's wording
/// is a cost, paid in the safe direction: a later tmux that rewords it turns the
/// answer into an `Err` — loud — instead of a `None` claiming a variable is
/// unset when nobody managed to ask.
const UNKNOWN_VARIABLE: &str = "unknown variable";

/// Borrow a fixed-arity owned argument array as `&str` slices without
/// allocating a `Vec`.
fn as_strs<const N: usize>(args: &[String; N]) -> [&str; N] {
    args.each_ref().map(String::as_str)
}

/// Whether `value` is a native tmux Session target (`$N`).
pub fn is_native_session_id(value: &str) -> bool {
    value
        .strip_prefix('$')
        .is_some_and(|digits| !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()))
}

/// Whether `value` is a native tmux Window target (`@N`).
pub fn is_native_window_id(value: &str) -> bool {
    value
        .strip_prefix('@')
        .is_some_and(|digits| !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()))
}

/// Whether `value` is a native tmux Pane target (`%N`).
pub fn is_native_pane_id(value: &str) -> bool {
    value
        .strip_prefix('%')
        .is_some_and(|digits| !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()))
}

/// Format an exact `-t` target for `target-session` subcommands
/// (`kill-session`, `set-environment`, `show-environment`, `attach-session`)
/// (#5671).
///
/// - Rejects empty targets and NUL bytes.
/// - Preserves native `$N` Session IDs intact (`=$0` would search for a
///   Session literally named `"$0"` rather than native ID `$0`).
/// - Rejects native `@N` Window and `%N` Pane IDs on `target-session` routes.
/// - Formats named Sessions as `=<session>` so tmux never prefix- or
///   `fnmatch`-matches a sibling Session.
pub fn exact_session_target(session: &str) -> Result<String> {
    if session.is_empty() {
        anyhow::bail!("refusing an empty tmux Session target");
    }
    validate_tmux_arg(session, "session target")?;
    if is_native_session_id(session) {
        return Ok(session.to_string());
    }
    if is_native_window_id(session) || is_native_pane_id(session) {
        anyhow::bail!("refusing window/pane identifier {session:?} as a tmux Session target");
    }
    Ok(format!("={session}"))
}

/// Pure formatting half of [`exact_window_or_pane_target`] for infallible
/// encoders (`ControlCommand::encode`) (#5671).
pub(crate) fn format_window_or_pane_target_unchecked(target: &str) -> String {
    if is_native_session_id(target) || is_native_window_id(target) || is_native_pane_id(target) {
        target.to_string()
    } else {
        format!("={target}:")
    }
}

/// Format an exact `-t` target for `target-window` / `target-pane` subcommands
/// (`show-options`, `set-option`, `display-message`, `resize-window`,
/// `send-keys`, `capture-pane`, `clear-history`) (#5671).
///
/// - Rejects empty targets and NUL bytes.
/// - Preserves native `$N`, `@N`, and `%N` identifiers intact.
/// - Formats named Sessions as `=<session>:` so tmux resolves only the exact
///   Session's active window/pane and never intercepts a peer Session's
///   matching window name or prefix-matches a sibling Session.
pub fn exact_window_or_pane_target(target: &str) -> Result<String> {
    if target.is_empty() {
        anyhow::bail!("refusing an empty tmux target");
    }
    validate_tmux_arg(target, "target")?;
    Ok(format_window_or_pane_target_unchecked(target))
}

/// Format an exact `-t` target for `new-window` (#5671).
///
/// Keeps the trailing `:` on both named Sessions (`=<session>:`) and native
/// `$N` Session IDs (`$N:`) so every tmux 3.x version allocates the next free
/// window index in that Session instead of colliding with the active window.
fn new_window_target(session: &str) -> Result<String> {
    if session.is_empty() {
        anyhow::bail!("refusing an empty tmux Session target for new-window");
    }
    validate_tmux_arg(session, "session target")?;
    if is_native_session_id(session) {
        return Ok(format!("{session}:"));
    }
    if is_native_window_id(session) || is_native_pane_id(session) {
        anyhow::bail!("refusing window/pane identifier {session:?} as a new-window Session target");
    }
    Ok(format!("={session}:"))
}

/// Whether `show-options -v` stderr indicates that the requested option is
/// simply unset on a live Session (`invalid option:` / `unknown option:`), as
/// opposed to a missing/unreadable Session (`no such session` / `can't find
/// session`).
fn is_unknown_option_stderr(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    lower.contains("invalid option") || lower.contains("unknown option")
}

/// The argument vector for one `set-environment`, in the order tmux receives it.
///
/// Both halves of #980 are properties of this array and of nothing else:
///
/// - there is no `-e`. That flag belongs to `new-session`; `set-environment`
///   answers `unknown flag -e` (exit 1, measured on tmux 3.6b).
/// - `name` and `value` are **two entries**. `set-environment` takes
///   `name [value]`, so a joined `KEY=VALUE` is not a variable name at all:
///   tmux answers `variable name contains =` (exit 1, measured).
///
/// Separate entries are also what keeps a value intact: one containing spaces,
/// quotes or `=` arrives as the single argv value the caller passed, and nothing
/// here reconstructs it into `KEY=VALUE`. Measured on tmux 3.6b: a value of `-x`
/// is taken as the value and not as a flag, because the argument parser stops
/// reading flags at the first non-flag argument (`name`).
///
/// The arity is part of the type — a sixth entry cannot be appended without
/// changing this signature.
fn set_environment_args(session: &str, name: &str, value: &str) -> Result<[String; 5]> {
    let target = exact_session_target(session)?;
    Ok([
        "set-environment".to_string(),
        "-t".to_string(),
        target,
        name.to_string(),
        value.to_string(),
    ])
}

/// The argument vector for one `show-environment`.
///
/// `show-environment [-g] [-h] [-s] [-t target-session] name` — one `name`, and
/// `-t` is what binds the answer to the session that was asked about. It is not
/// decoration: measured on tmux 3.6b with two sessions on one socket, a
/// target-less query answered out of a session the caller never named, and
/// reported `unknown variable` for a variable the other one held.
fn show_environment_args(session: &str, name: &str) -> Result<[String; 4]> {
    let target = exact_session_target(session)?;
    Ok([
        "show-environment".to_string(),
        "-t".to_string(),
        target,
        name.to_string(),
    ])
}

/// The argument vector for the whole session environment.
fn show_environment_all_args(session: &str) -> Result<[String; 3]> {
    let target = exact_session_target(session)?;
    Ok(["show-environment".to_string(), "-t".to_string(), target])
}

/// The argument vector for one `set-environment -u`.
///
/// `set-environment [-u] [-t target-session] name [value]` — with `-u` the
/// variable is removed from the session environment instead of set. The arity
/// is part of the type for the same reason as `set_environment_args`: a value
/// entry appended to an unset is a different command.
fn unset_environment_args(session: &str, name: &str) -> Result<[String; 5]> {
    let target = exact_session_target(session)?;
    Ok([
        "set-environment".to_string(),
        "-u".to_string(),
        "-t".to_string(),
        target,
        name.to_string(),
    ])
}

/// The argument vector for one `set-environment -r` (removal marker).
///
/// Unlike `-u` (which deletes the session-table entry and lets tmux's global
/// environment show through again), `-r` marks `name` as removed (`-NAME`) in
/// the session table so future panes/windows do not inherit a stale value from
/// tmux's global environment (#4800). Never mutates global tmux state.
fn remove_environment_args(session: &str, name: &str) -> Result<[String; 5]> {
    let target = exact_session_target(session)?;
    Ok([
        "set-environment".to_string(),
        "-r".to_string(),
        "-t".to_string(),
        target,
        name.to_string(),
    ])
}

/// The argument vector for reading tmux's default shell.
///
/// `show-options -gv default-shell` — global (`-g`), value only (`-v`). The
/// Session adapter must launch the same shell tmux would, not the Agent's
/// guess from its own `SHELL`.
fn default_shell_args() -> [&'static str; 3] {
    ["show-options", "-gv", "default-shell"]
}

/// The value half of the one `NAME=VALUE` line `show-environment` prints.
///
/// `split_once` rather than a split on every `=`: tmux prints the variable name
/// and then whatever the value holds, and a value may contain `=`. tmux
/// constructs the line, so nothing here reconstructs `KEY=VALUE` either.
///
/// `None` when the line holds no `=` at all — tmux answered successfully with
/// something that is not the line it documents.
fn value_from_line(line: &str) -> Option<String> {
    line.split_once('=').map(|(_, value)| value.to_string())
}

/// The format the window-size query asks tmux for.
///
/// Both dimensions in one format, because they are one round trip either way
/// and two queries could answer out of two different moments — a window
/// resized in between would report a width and a height that never coexisted.
/// It is a const so a caller cannot ask for half a size.
const WINDOW_SIZE_FORMAT: &str = "#{window_width} #{window_height}";

/// The argument vector for one window-size query.
///
/// `display-message [-p] [-t target-pane] [format]`. `-p` is what makes tmux
/// print the expansion to stdout instead of writing it into a status line, and
/// `-t` is what binds the answer to the session that was asked about — without
/// it tmux resolves a target of its own choosing (measured on 3.6b: with two
/// sessions on one socket, a target-less query answered out of one the caller
/// never named).
///
/// The arity is part of the type, like [`set_environment_args`]'s: a second
/// format entry cannot be appended without changing this signature.
fn window_size_args(session: &str) -> Result<[String; 5]> {
    let target = exact_window_or_pane_target(session)?;
    Ok([
        "display-message".to_string(),
        "-p".to_string(),
        "-t".to_string(),
        target,
        WINDOW_SIZE_FORMAT.to_string(),
    ])
}

/// Parse the `"<cols> <rows>"` line [`TmuxOps::window_size`] asks for.
///
/// Whitespace-separated rather than a fixed split, because that is what tmux's
/// word is: it prints the two numbers and a newline. Extra trailing fields are
/// ignored, and a missing or unparseable dimension is an error rather than a
/// default — a call site that wants a default has to supply one, which is how
/// `capture_scrollback`'s 80×24 stays visible in `util.rs` beside the call it
/// belongs to.
fn size_from_line(line: &str) -> Result<(u16, u16)> {
    let mut parts = line.split_whitespace();
    let cols = parts
        .next()
        .with_context(|| format!("no width in {line:?}"))?
        .parse::<u16>()
        .with_context(|| format!("width in {line:?} is not a number"))?;
    let rows = parts
        .next()
        .with_context(|| format!("no height in {line:?}"))?
        .parse::<u16>()
        .with_context(|| format!("height in {line:?} is not a number"))?;
    Ok((cols, rows))
}

/// The pane's terminal modes, as tmux reports them (#1096 criterion 13).
///
/// **Why tmux is asked rather than tracked.** The modes belong to the pane's
/// terminal, and tmux is the thing that owns it: it keeps these flags so that
/// *it* can redraw, and it exposes them as format variables. An agent that
/// scanned the output stream for `CSI ? … h` instead would be re-deriving state
/// its own tmux already holds, and would get it wrong exactly where the stream
/// is lossy — a resumed control connection, a chunk boundary inside a sequence,
/// output produced before the agent attached.
///
/// Field order is the `PANE_MODE_FORMAT` order and is not alphabetical: it
/// follows the DEC private modes the escapes below are spelled in, so a reader
/// can hold both in their head at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PaneModeFlags {
    /// `?1` — application cursor keys. The one criterion 13 is named for.
    pub keypad_cursor: bool,
    /// `?1049` — the alternate screen.
    pub alternate: bool,
    /// `?6` — cursor addressing relative to the scroll region.
    pub origin: bool,
    /// `?7` — autowrap. On by default, so its *off* state is the interesting one.
    pub wrap: bool,
    /// `?25` — cursor visible.
    pub cursor_visible: bool,
    /// `?4` — insert mode (IRM). The one flag here that is not a DEC private
    /// mode; it is spelled `CSI 4 h`, not `CSI ? 4 h`.
    pub insert: bool,
    /// `?1000` — report button press and release.
    pub mouse_standard: bool,
    /// `?1002` — report button events, including drags.
    pub mouse_button: bool,
    /// `?1003` — report every pointer move.
    pub mouse_all: bool,
    /// `?1006` — SGR-encoded coordinates, a modifier of whichever of the three
    /// above is on rather than a reporting mode of its own.
    pub mouse_sgr: bool,
    /// `?1005` — UTF-8-encoded coordinates. Deprecated by xterm in favour of
    /// `?1006`, and still requested by applications in the wild.
    pub mouse_utf8: bool,
    /// `ESC =` — application keypad (DECKPAM). Not a CSI private mode at all,
    /// which is why it is last and spelled differently below.
    pub keypad: bool,
}

/// The format string one pane-mode query asks for, field for field in
/// [`PaneModeFlags`]' order.
///
/// A single const so the query and the parse cannot disagree about how many
/// fields there are or what they mean — [`pane_mode_flags_from_line`] checks
/// the count against this string rather than against a number written twice.
const PANE_MODE_FORMAT: &str = concat!(
    "#{keypad_cursor_flag} ",
    "#{alternate_on} ",
    "#{origin_flag} ",
    "#{wrap_flag} ",
    "#{cursor_flag} ",
    "#{insert_flag} ",
    "#{mouse_standard_flag} ",
    "#{mouse_button_flag} ",
    "#{mouse_all_flag} ",
    "#{mouse_sgr_flag} ",
    "#{mouse_utf8_flag} ",
    "#{keypad_flag}",
);

/// How many fields [`PANE_MODE_FORMAT`] expands to.
fn pane_mode_field_count() -> usize {
    PANE_MODE_FORMAT.split_whitespace().count()
}

/// The argument vector for one pane-mode query, shaped like
/// [`window_size_args`] and for the same reasons: `-p` prints instead of
/// writing a status line, `-t` binds the answer to the session that was asked
/// about, and the arity is in the type so a second format cannot be appended.
fn pane_mode_args(session: &str) -> Result<[String; 5]> {
    let target = exact_window_or_pane_target(session)?;
    Ok([
        "display-message".to_string(),
        "-p".to_string(),
        "-t".to_string(),
        target,
        PANE_MODE_FORMAT.to_string(),
    ])
}

/// The pane cursor's position, as tmux reports it (#2464).
///
/// A screen capture restores the pane's *text* and [`PaneModeFlags`] restores
/// the *modes*, but neither carries where the cursor was left. A pane whose
/// application moved to an empty row and paused has a cursor that is not at
/// the end of the last written line, and a client that reconstructs the text
/// without it writes the next live byte at the wrong row/column.
///
/// `cursor_x`/`cursor_y` are zero-based and relative to the top-left of the
/// visible pane. `pane_height` comes with them because the caller has to tell
/// a cursor parked below the last written row (#2464's empty-row case) from a
/// cursor that is simply on the last row: the number of blank rows between the
/// text and the cursor is a function of the pane's height, and the capture it
/// is applied to also carries scrollback above the visible pane and
/// `-J`-joined wrapped lines that a bare row index would count as lines.
///
/// They are read with the same one-line format discipline as the modes: an
/// unknown target prints an empty line and exits 0, so the parse is what tells
/// "no answer" apart from "cursor at 0 0".
const PANE_CURSOR_FORMAT: &str = "#{cursor_x} #{cursor_y} #{pane_height}";

fn pane_cursor_args(session: &str) -> Result<[String; 5]> {
    let target = exact_window_or_pane_target(session)?;
    Ok([
        "display-message".to_string(),
        "-p".to_string(),
        "-t".to_string(),
        target,
        PANE_CURSOR_FORMAT.to_string(),
    ])
}

/// Parse the cursor line [`TmuxOps::pane_cursor`] asks for.
///
/// Exactly three non-negative integers: a short or padded answer is a tmux this
/// code cannot trust the position from, and guessing one would recreate the
/// drift the query exists to remove.
fn pane_cursor_from_line(line: &str) -> Result<(u16, u16, u16)> {
    let fields: Vec<&str> = line.split_whitespace().collect();
    let [x, y, height] = fields.as_slice() else {
        anyhow::bail!(
            "expected 3 pane cursor fields, got {}: {line:?}",
            fields.len()
        );
    };
    let x = x
        .parse::<u16>()
        .with_context(|| format!("cursor_x in {line:?} is not a number"))?;
    let y = y
        .parse::<u16>()
        .with_context(|| format!("cursor_y in {line:?} is not a number"))?;
    let height = height
        .parse::<u16>()
        .with_context(|| format!("pane_height in {line:?} is not a number"))?;
    Ok((x, y, height))
}

/// One observation of the active pane, read as a single `display-message`
/// answer (#4860).
///
/// [`PaneModeFlags`] and [`TmuxOps::pane_cursor`] answer separate questions and
/// are right for the bootstrap, which can tolerate a nearby boundary between
/// them. A Snapshot capture cannot: it is about to read the pane's grid and
/// describe it with a cursor, and a resize between two queries would describe a
/// screen that never existed. So the capture reads the pane identity, both
/// dimensions, the cursor, the alternate-screen flag and the scrollback size
/// from **one** format expansion.
///
/// `pane_id` is included because the same Session name can be recreated with a
/// new pane; a capture that reads the grid by Session name re-checks this
/// identity against the observation before trusting the bytes.
///
/// `history_size` is the number of scrollback rows tmux currently holds above
/// the visible screen — the bound on what `-S -N` can return.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaneObservation {
    /// `#{pane_id}`, the pane's own identity (`%N`).
    pub pane_id: String,
    /// Visible grid width in cells.
    pub pane_width: u16,
    /// Visible grid height in cells.
    pub pane_height: u16,
    /// Cursor column, zero-based.
    pub cursor_x: u16,
    /// Cursor row, zero-based.
    pub cursor_y: u16,
    /// `?1049` state: the alternate screen is displayed.
    pub alternate_on: bool,
    /// Scrollback rows above the visible screen.
    pub history_size: u32,
}

/// The format string for one pane observation, field for field in
/// [`PaneObservation`]' order. Single const, like [`PANE_MODE_FORMAT`], so the
/// query and the parse cannot disagree about the shape.
const PANE_OBSERVATION_FORMAT: &str = concat!(
    "#{pane_id} ",
    "#{pane_width} ",
    "#{pane_height} ",
    "#{cursor_x} ",
    "#{cursor_y} ",
    "#{alternate_on} ",
    "#{history_size}",
);

/// The argument vector for one pane observation, shaped like
/// [`pane_cursor_args`] and for the same reasons.
fn pane_observation_args(session: &str) -> Result<[String; 5]> {
    let target = exact_window_or_pane_target(session)?;
    Ok([
        "display-message".to_string(),
        "-p".to_string(),
        "-t".to_string(),
        target,
        PANE_OBSERVATION_FORMAT.to_string(),
    ])
}

fn display_message_args(session: &str, format: &str) -> Result<[String; 6]> {
    let target = exact_window_or_pane_target(session)?;
    Ok([
        "display-message".to_string(),
        "-p".to_string(),
        "-t".to_string(),
        target,
        "-F".to_string(),
        format.to_string(),
    ])
}

/// Parse the observation line [`TmuxOps::pane_observation`] asks for.
///
/// Exactly seven fields, and every one checked: tmux expands an unknown format
/// variable to nothing and exits 0 for a target that does not exist, so a short
/// line means "this tmux could not answer". Falling back to a default grid or
/// an "unknown" identity would let the capture describe a screen it never saw.
fn pane_observation_from_line(line: &str) -> Result<PaneObservation> {
    let fields: Vec<&str> = line.split_whitespace().collect();
    let [pane_id, width, height, cursor_x, cursor_y, alternate, history] = fields.as_slice() else {
        anyhow::bail!(
            "expected 7 pane observation fields, got {}: {line:?}",
            fields.len()
        );
    };
    let width = width
        .parse::<u16>()
        .with_context(|| format!("pane_width in {line:?} is not a number"))?;
    let height = height
        .parse::<u16>()
        .with_context(|| format!("pane_height in {line:?} is not a number"))?;
    let cursor_x = cursor_x
        .parse::<u16>()
        .with_context(|| format!("cursor_x in {line:?} is not a number"))?;
    let cursor_y = cursor_y
        .parse::<u16>()
        .with_context(|| format!("cursor_y in {line:?} is not a number"))?;
    let alternate_on = match *alternate {
        "0" => false,
        "1" => true,
        other => anyhow::bail!("alternate_on is neither 0 nor 1: {other:?}"),
    };
    let history_size = history
        .parse::<u32>()
        .with_context(|| format!("history_size in {line:?} is not a number"))?;
    Ok(PaneObservation {
        pane_id: (*pane_id).to_string(),
        pane_width: width,
        pane_height: height,
        cursor_x,
        cursor_y,
        alternate_on,
        history_size,
    })
}

/// Parse the flags line [`TmuxOps::pane_mode_flags`] asks for.
///
/// **Every field is checked, and a wrong count is an error.** tmux expands a
/// format variable it does not know to nothing, and it exits 0 with an empty
/// line for a target that does not exist — so a short line means "this tmux
/// could not answer", not "these modes are off". Reading it as the latter would
/// silently restore nothing, which is the failure this whole op exists to fix.
///
/// `0` and `1` are the only values tmux produces for a flag. Anything else is
/// treated the same way as a missing field: an answer this code does not
/// understand is not one to act on.
fn pane_mode_flags_from_line(line: &str) -> Result<PaneModeFlags> {
    let fields: Vec<&str> = line.split_whitespace().collect();
    if fields.len() != pane_mode_field_count() {
        anyhow::bail!(
            "expected {} pane mode flags, got {}: {line:?}",
            pane_mode_field_count(),
            fields.len()
        );
    }
    // One closure over the fields, so each named field below reads as the
    // position it is — the count check above makes the `None` arm unreachable,
    // and it is an error rather than a default anyway: a flag this code did not
    // receive is not a flag that is off.
    let mut bits = fields.iter().copied();
    let mut next = || -> Result<bool> {
        match bits.next() {
            Some("0") => Ok(false),
            Some("1") => Ok(true),
            Some(other) => Err(anyhow::anyhow!(
                "pane mode flag is neither 0 nor 1: {other:?}"
            )),
            None => Err(anyhow::anyhow!("pane mode flags ended early")),
        }
    };
    Ok(PaneModeFlags {
        keypad_cursor: next()?,
        alternate: next()?,
        origin: next()?,
        wrap: next()?,
        cursor_visible: next()?,
        insert: next()?,
        mouse_standard: next()?,
        mouse_button: next()?,
        mouse_all: next()?,
        mouse_sgr: next()?,
        mouse_utf8: next()?,
        keypad: next()?,
    })
}

/// The argument vector for resizing a session's window:
/// `resize-window -t <session> -x <cols> -y <rows>`.
///
/// The **spawned** form of this operation, and the reason it is an operation
/// rather than a caller-supplied vector: `util.rs` used to expose
/// `run_tmux_command(session, args: &[&str])` for this one call, which is the
/// `run(args)` shape #991 rules out — a caller that supplies the vector can
/// encode a subcommand with the wrong flags, or drop the target, and nothing
/// catches it. Here `-t` is in the vector and both dimensions are in it
/// together, so neither can be forgotten.
///
/// `ControlModeSession::resize` writes the same subcommand to control-mode
/// stdin instead. That is a different transport — no process, no exit status,
/// no stderr to carry — not a second grammar to keep in step; the same split
/// `send_keys` documents.
fn resize_window_args(session: &str, cols: &str, rows: &str) -> Result<[String; 7]> {
    let target = exact_window_or_pane_target(session)?;
    Ok([
        "resize-window".to_string(),
        "-t".to_string(),
        target,
        "-x".to_string(),
        cols.to_string(),
        "-y".to_string(),
        rows.to_string(),
    ])
}

/// The argument vector for one line typed into a session:
/// `send-keys -t <exact-target> <keys> Enter`.
///
/// `keys` is ONE entry, so a line containing spaces arrives as the single
/// argument the caller passed and nothing here splits it into key names. `Enter`
/// is the last of the fixed five, so pressing it cannot be forgotten at a call
/// site and cannot drift out of the grammar.
fn send_keys_args(session: &str, keys: &str) -> Result<[String; 5]> {
    let target = exact_window_or_pane_target(session)?;
    Ok([
        "send-keys".to_string(),
        "-t".to_string(),
        target,
        keys.to_string(),
        "Enter".to_string(),
    ])
}

fn send_literal_text_args(session: &str, text: &str) -> Result<[String; 6]> {
    let target = exact_window_or_pane_target(session)?;
    Ok([
        "send-keys".to_string(),
        "-l".to_string(),
        "-t".to_string(),
        target,
        "--".to_string(),
        text.to_string(),
    ])
}

fn send_literal_enter_args(session: &str) -> Result<[String; 4]> {
    let target = exact_window_or_pane_target(session)?;
    Ok([
        "send-keys".to_string(),
        "-t".to_string(),
        target,
        "Enter".to_string(),
    ])
}

/// The argument vector for capturing a pane's content with its escapes kept:
/// `capture-pane -t <session> -p -S <from> -E - -e -J`.
///
/// Every flag is load-bearing and each was a way to get this wrong:
///
/// - `-e` keeps the ANSI escape sequences. Without it xterm.js is handed plain
///   text and the bootstrap loses every colour and cursor move.
/// - `-S <from>` is where the capture starts, and it is counted **back from the
///   bottom** rather than forward from the top — so the result is the visible
///   screen plus up to that many lines above it, which is what a client
///   attaching to a live session wants. `from` arrives already spelled `-N`.
/// - `-E -` stops at the last line, so a pane that is not full is not padded
///   out to an arbitrary height.
/// - `-J` joins wrapped lines, and it is the difference between a snapshot a
///   client can be *fed* and one it cannot. tmux wraps long lines in its own
///   grid, and a capture is emitted **per grid row** — so without `-J` a
///   107-column line that the pane wrapped at 80 arrives as two lines, and the
///   client has no way to know they were ever one. xterm *does* re-join a row
///   it wrapped itself when the grid later changes (measured: a 107-character
///   line written into an 80-column xterm comes back as one row after a resize
///   to 142, 170 rows into the scrollback), but a break that arrived as data is
///   indistinguishable from a real newline and stays broken forever.
///
///   That is not hypothetical: the pane is created at the default 80×24 when
///   the client has not measured yet, which is the ordinary case on a reload,
///   so every restored history was 80-column fragments inside a 142-column
///   terminal. From the manual, verbatim: *"-J preserves trailing spaces and
///   joins any wrapped lines; -J implies -T."*
///
/// `from` is one entry, so the sign cannot be dropped at a call site and turn
/// "the last N lines" into "from line N" — the mistake this arity prevents.
fn capture_pane_args(session: &str, from: &str) -> Result<[String; 10]> {
    let target = exact_window_or_pane_target(session)?;
    Ok([
        "capture-pane".to_string(),
        "-t".to_string(),
        target,
        "-p".to_string(),
        "-S".to_string(),
        from.to_string(),
        "-E".to_string(),
        "-".to_string(),
        "-e".to_string(),
        "-J".to_string(),
    ])
}

/// The argument vector for capturing a pane's grid **without** joining wrapped
/// rows: `capture-pane -t <exact-target> -p -S <from> -E - -e` (#4860).
///
/// [`capture_pane_args`] adds `-J` because a client being fed a replay wants
/// logical lines. A Snapshot capture is addressed by physical grid row instead:
/// its cursor coordinates count rows, so a joined row would shift every row
/// after it. `-e` and `-S`/`-E -` keep the same meaning as there; this vector
/// is the same grammar with the one incompatible flag removed.
fn capture_pane_styled_args(session: &str, from: &str) -> Result<[String; 9]> {
    let target = exact_window_or_pane_target(session)?;
    Ok([
        "capture-pane".to_string(),
        "-t".to_string(),
        target,
        "-p".to_string(),
        "-S".to_string(),
        from.to_string(),
        "-E".to_string(),
        "-".to_string(),
        "-e".to_string(),
    ])
}

fn kill_session_args(name: &str) -> Result<[String; 3]> {
    if name.is_empty() {
        anyhow::bail!("refusing to kill an empty tmux Session target");
    }
    let target = exact_session_target(name)?;
    Ok(["kill-session".to_string(), "-t".to_string(), target])
}

fn show_option_args(session: &str, name: &str) -> Result<[String; 5]> {
    let target = exact_window_or_pane_target(session)?;
    Ok([
        "show-options".to_string(),
        "-v".to_string(),
        "-t".to_string(),
        target,
        name.to_string(),
    ])
}

fn set_option_args(session: &str, name: &str, value: &str) -> Result<[String; 5]> {
    let target = exact_window_or_pane_target(session)?;
    Ok([
        "set-option".to_string(),
        "-t".to_string(),
        target,
        name.to_string(),
        value.to_string(),
    ])
}

fn clear_history_args(session: &str) -> Result<[String; 3]> {
    let target = exact_window_or_pane_target(session)?;
    Ok(["clear-history".to_string(), "-t".to_string(), target])
}

/// The query that resolves a client's name from the process that owns it.
///
/// `detach-client -t` takes a **client** target, and a session name is not one
/// — measured on tmux 3.6b: `detach-client -t <session>` answers `can't find
/// client: <session>` with exit 1 and detaches nothing, which is why every
/// teardown that named a session had been a no-op since it was written
/// (#1011). tmux does record the pid of the process that attached, and
/// `#{client_pid}` is the `tmux attach` process this backend spawned, so the
/// client we own is the one carrying our child's pid. `-s <session>` would be
/// the wrong repair: it detaches *every* client of the session, including one
/// a user attached by hand.
fn list_clients_args() -> [&'static str; 3] {
    ["list-clients", "-F", "#{client_pid} #{client_name}"]
}

/// Detach one client, by name — see [`list_clients_args`] for why the name and
/// not the session. Fixed arity, so a caller cannot drop the target and detach
/// the current client by accident.
fn detach_client_args(client: &str) -> [&str; 3] {
    ["detach-client", "-t", client]
}

/// The client name on the line whose pid is `pid`, from a
/// [`list_clients_args`] listing. `None` means no client carries that pid.
///
/// Parsing lives here rather than at the call sites so the `-F` format and the
/// reading of it cannot drift apart — a listing read with the wrong shape finds
/// nothing and looks exactly like "the client is already gone".
fn client_name_for_pid_in(listing: &[u8], pid: u32) -> Option<String> {
    String::from_utf8_lossy(listing).lines().find_map(|line| {
        let mut fields = line.split_whitespace();
        let line_pid = fields.next()?.parse::<u32>().ok()?;
        let name = fields.next()?;
        (line_pid == pid).then(|| name.to_string())
    })
}

/// The tmux semantic owner: typed operations over one [`TmuxCommand`].
/// Typed observation of one variable in a tmux session's environment (#4904).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionEnvEntry {
    /// Explicitly set to `String` (including empty string `""`).
    Set(String),
    /// Marked for removal via `set-environment -r` (printed as `-NAME`).
    Removed,
    /// Absent from the session environment table (`unknown variable`).
    Absent,
}

#[derive(Debug, Clone)]
pub struct TmuxOps {
    command: TmuxCommand,
    list_timeout: Duration,
    kill_timeout: Duration,
    create_timeout: Duration,
    transport_limits: EnvTransportLimits,
    transport_mode: StreamTransportMode,
}

/// Default budget for a quick tmux query (`list-sessions`, `display-message`).
pub const DEFAULT_LIST_TIMEOUT: Duration = Duration::from_secs(2);
/// Default budget for `kill-session`.
pub const DEFAULT_KILL_TIMEOUT: Duration = Duration::from_secs(5);
/// Default budget for the multi-stage session create.
pub const DEFAULT_CREATE_TIMEOUT: Duration = Duration::from_secs(10);

/// A typed request to create one detached tmux session.
///
/// The environment is explicit: the caller decides which variables a session
/// inherits. This crate does not copy the parent process environment, because
/// doing so is a product policy, not a tmux operation.
#[derive(Debug, Clone)]
pub struct NewSession {
    pub name: String,
    pub working_dir: String,
    pub width: u16,
    pub height: u16,
    /// Entries in the caller's order. They are offered with `new-session -e`,
    /// typed into the initial shell when `-e` is unsupported, and installed on
    /// the session for future windows.
    pub env: Vec<(String, String)>,
    /// Process to run instead of tmux's default command, as an argv.
    ///
    /// Empty (the default) preserves tmux's own `default-command` / login-shell
    /// behaviour. Used by a Session-local shell adapter that has to install
    /// itself after the user's own startup files without editing them.
    pub command: Vec<String>,
}

/// Explicit pre-start environment and masking contract for
/// [`TmuxOps::new_session_with_contract`] (#4800).
///
/// Keeps `nession-tmux` generic: the caller specifies which keys must be
/// masked against tmux's global environment, which future-pane keys are
/// required, and whether pre-start `-e` delivery is mandatory (no post-start
/// `send-keys export` fallback).
#[derive(Debug, Clone, Default)]
pub struct NewSessionEnvContract {
    /// Variables to mask against tmux's global environment (`set-environment -r`
    /// for future panes, plus pre-start `/usr/bin/env -u` when launching a
    /// command). Never mutates tmux's global environment.
    pub env_remove: Vec<String>,
    /// Keys whose `set-environment -t <session>` replay for future panes is
    /// required before creation may report success.
    pub required_session_env_keys: Vec<String>,
    /// When `true`, `new-session -e` is required: a failure refuses cleanly
    /// before user code and never falls back to post-start `send-keys export`.
    pub require_prestart_env: bool,
}

impl NewSessionEnvContract {
    /// Legacy generic consumer contract: allows `-e` fallback ONLY after
    /// proving no session was created by the first attempt.
    pub fn legacy_compatible() -> Self {
        Self::default()
    }
}

/// How a session was created, for a follow-up step only the fallback needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NewSessionOutcome {
    /// `true` when `new-session -e` was accepted. `false` means the environment
    /// was typed into the initial shell instead.
    pub used_e: bool,
}

/// A typed request to create one detached Window in an existing Session.
///
/// Used by the existing-Session Sandbox Enter (#3124): the Window runs the
/// trusted launcher argv, the caller verifies it, and only then may focus
/// move. The original Pane is never touched.
#[derive(Debug, Clone)]
pub struct NewWindow {
    pub session_name: String,
    /// The Window's display name. Not an identity.
    pub name: String,
    pub working_dir: String,
    /// Entries the new Window's process environment receives.
    pub env: Vec<(String, String)>,
    /// The launcher argv, passed as separate arguments. Empty preserves
    /// tmux's default command for a new Window.
    pub command: Vec<String>,
}

/// The identity tmux reported for a newly created Window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewWindowOutcome {
    /// The Pane tmux created and this caller now owns.
    pub pane_id: String,
    /// The Window that contains it.
    pub window_id: String,
    pub pane_pid: Option<u32>,
}

/// The options followed by the caller's command argv.
fn new_window_command_args(request: &NewWindow) -> Result<Vec<String>> {
    let mut args = new_window_args(request)?;
    args.extend(request.command.iter().cloned());
    Ok(args)
}

/// The `new-window` argv, without environment injection.
fn new_window_args(request: &NewWindow) -> Result<Vec<String>> {
    let target = new_window_target(&request.session_name)?;
    Ok(vec![
        "new-window".to_string(),
        "-d".to_string(),
        "-P".to_string(),
        "-F".to_string(),
        "#{pane_id}|#{window_id}|#{pane_pid}".to_string(),
        "-t".to_string(),
        target,
        "-n".to_string(),
        request.name.clone(),
        "-c".to_string(),
        request.working_dir.clone(),
    ])
}

/// One `list-sessions` row, in tmux's own terms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSummary {
    pub name: String,
    pub created_at: u64,
    pub window_count: u32,
    pub attached_clients: u32,
    pub width: u16,
    pub height: u16,
    pub working_dir: Option<String>,
    pub foreground_command: Option<String>,
    /// The Nession-owned tmux user option that fences this Session's metadata.
    ///
    /// `None` for a Session that predates metadata (or has not been asked yet);
    /// reading it does not create it. It is durable across an Agent restart
    /// because the tmux server owns it, and a kill/recreate gets a new value.
    pub instance_id: Option<String>,
    /// The declared parent address stored on this incarnation (#4729).
    ///
    /// Part of the same durable tmux Session record as `instance_id`: it
    /// survives an Agent restart and a same-name replacement starts without
    /// it. `None` means no declared association.
    pub parent_session_id: Option<String>,
    /// The declared parent incarnation stored on this incarnation (#4729).
    ///
    /// Always read together with [`Self::parent_session_id`]; a half-record is
    /// not a valid reference and consumers must not invent one from the other.
    pub parent_session_instance_id: Option<String>,
}

/// One `list-sessions` row carrying the native tmux Session id.
///
/// The native `$N` is only meaningful on the server that returned it; it is
/// paired with a verified server instance by the caller. Unlike
/// [`SessionSummary`] this row never reads a Nession user option, so it is
/// safe on a server Nession does not own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionIdentitySummary {
    /// tmux's native Session id (`$N`), scoped to its server.
    pub native_id: String,
    pub name: String,
    pub created_at: u64,
    pub window_count: u32,
    pub attached_clients: u32,
    pub width: u16,
    pub height: u16,
    pub working_dir: Option<String>,
    pub foreground_command: Option<String>,
}

/// The `list-sessions -F` format `list_sessions` parses.
///
/// `|` is the delimiter because tmux converts tab characters in format strings
/// to underscores. `pane_current_command` is last and the split is capped, so a
/// `|` inside it stays part of the command instead of shifting the row.
const SESSION_LIST_FORMAT: &str = "#{session_name}|#{@nession_instance_id}|#{@nession_parent_session_id}|#{@nession_parent_session_instance_id}|#{session_created}|#{session_windows}|#{session_attached}|#{window_width}|#{window_height}|#{pane_current_path}|#{pane_current_command}";

/// The `list-sessions -F` format for a server Nession does not own.
///
/// It reads the native Session id instead of Nession's user option: an
/// external server has no Nession metadata and discovery must not create any
/// by asking for it.
const SESSION_IDENTITY_LIST_FORMAT: &str = "#{session_id}|#{session_name}|#{session_created}|#{session_windows}|#{session_attached}|#{window_width}|#{window_height}|#{pane_current_path}|#{pane_current_command}";

/// Whether a failed `list-sessions` just means "there are no sessions".
///
/// tmux words this two ways depending on whether the socket file exists yet,
/// and both are the normal state for an idle server:
/// `no server running on <path>`, or `error connecting to <path> (No such file
/// or directory)`.
fn is_no_sessions_stderr(stderr: &str) -> bool {
    stderr.contains("no server running")
        || (stderr.contains("error connecting to") && stderr.contains("No such file or directory"))
}

/// Parse one [`SESSION_LIST_FORMAT`] row.
fn session_summary_from_line(line: &str) -> Option<SessionSummary> {
    let parts: Vec<&str> = line.splitn(11, '|').collect();
    if parts.len() != 11 {
        return None;
    }
    let instance_id = parts.get(1).copied().unwrap_or_default();
    let parent_session_id = parts.get(2).copied().unwrap_or_default();
    let parent_session_instance_id = parts.get(3).copied().unwrap_or_default();
    let working_dir = parts.get(9).copied().unwrap_or_default();
    let foreground = parts.get(10).copied().unwrap_or_default();
    Some(SessionSummary {
        name: parts.first().copied().unwrap_or_default().to_string(),
        created_at: parts.get(4).and_then(|s| s.parse().ok())?,
        window_count: parts.get(5).and_then(|s| s.parse().ok())?,
        attached_clients: parts.get(6).and_then(|s| s.parse().ok())?,
        width: parts.get(7).and_then(|s| s.parse().ok())?,
        height: parts.get(8).and_then(|s| s.parse().ok())?,
        working_dir: (!working_dir.is_empty()).then(|| working_dir.to_string()),
        foreground_command: (!foreground.is_empty()).then(|| foreground.to_string()),
        instance_id: (!instance_id.is_empty()).then(|| instance_id.to_string()),
        parent_session_id: (!parent_session_id.is_empty()).then(|| parent_session_id.to_string()),
        parent_session_instance_id: (!parent_session_instance_id.is_empty())
            .then(|| parent_session_instance_id.to_string()),
    })
}

/// Parse one [`SESSION_IDENTITY_LIST_FORMAT`] row.
///
/// A row whose native id is not the `$N` form is skipped: it cannot be
/// addressed exactly, and an invented target is worse than a missing row.
fn session_identity_summary_from_line(line: &str) -> Option<SessionIdentitySummary> {
    let parts: Vec<&str> = line.splitn(9, '|').collect();
    if parts.len() != 9 {
        return None;
    }
    let native_id = parts.first().copied().unwrap_or_default();
    if !is_native_session_id(native_id) {
        return None;
    }
    let working_dir = parts.get(7).copied().unwrap_or_default();
    let foreground = parts.get(8).copied().unwrap_or_default();
    Some(SessionIdentitySummary {
        native_id: native_id.to_string(),
        name: parts.get(1).copied().unwrap_or_default().to_string(),
        created_at: parts.get(2).and_then(|s| s.parse().ok())?,
        window_count: parts.get(3).and_then(|s| s.parse().ok())?,
        attached_clients: parts.get(4).and_then(|s| s.parse().ok())?,
        width: parts.get(5).and_then(|s| s.parse().ok())?,
        height: parts.get(6).and_then(|s| s.parse().ok())?,
        working_dir: (!working_dir.is_empty()).then(|| working_dir.to_string()),
        foreground_command: (!foreground.is_empty()).then(|| foreground.to_string()),
    })
}

/// The `new-session` options, without environment injection or the command.
fn new_session_args(request: &NewSession) -> Vec<String> {
    vec![
        "new-session".to_string(),
        "-d".to_string(),
        "-s".to_string(),
        request.name.clone(),
        "-x".to_string(),
        request.width.to_string(),
        "-y".to_string(),
        request.height.to_string(),
        "-c".to_string(),
        request.working_dir.clone(),
    ]
}

/// The options followed by the caller's command argv.
///
/// The command is an argv, not a shell string: nothing re-parses it.
fn new_session_command_args(request: &NewSession) -> Vec<String> {
    let mut args = new_session_args(request);
    args.extend(request.command.iter().cloned());
    args
}

/// Build the initial pane command argv, prefixing `/usr/bin/env -u <key> ...`
/// when `env_remove` is non-empty and an explicit command argv was supplied
/// (#4800).
///
/// This unsets stale tmux global variables in the initial process before user
/// code starts without mutating tmux's global environment and without erasing
/// tmux's own `TMUX` / `TMUX_PANE` assignment.
fn build_masked_launch_command(command: &[String], env_remove: &[String]) -> Vec<String> {
    if command.is_empty() || env_remove.is_empty() {
        return command.to_vec();
    }
    let mut argv = Vec::with_capacity(1 + env_remove.len() * 2 + command.len());
    argv.push("/usr/bin/env".to_string());
    for key in env_remove {
        argv.push("-u".to_string());
        argv.push(key.clone());
    }
    argv.extend(command.iter().cloned());
    argv
}

/// One `list-panes -a` row, in tmux's own terms.
///
/// A **linked Window** appears once per Session that links it, with the same
/// `pane_id` and `pane_pid`. That is tmux's answer, not duplication: the row
/// names one Session→Window membership, and the Pane itself is one resource.
/// A consumer that wants panes must group by `pane_id`; a consumer that wants
/// memberships must keep the rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaneSummary {
    pub session_id: String,
    pub session_name: String,
    pub window_id: String,
    pub window_index: i32,
    pub window_name: String,
    pub pane_id: String,
    pub pane_index: i32,
    /// The Pane's root process, as tmux reports it at query time.
    pub pane_pid: Option<u32>,
    pub pane_tty: Option<String>,
    /// Whether the Window is linked into more than one Session.
    pub window_linked: bool,
    /// Whether this Window is the Session's current Window. Together with
    /// `pane_active` it names the Session's active Pane (#3124).
    pub window_active: bool,
    /// Whether this Pane is active inside its Window.
    pub pane_active: bool,
    /// The Pane's current foreground command (`#{pane_current_command}`).
    ///
    /// Runtime observation, read fresh on every listing: it names what tmux
    /// believes is running in the Pane right now, not the Pane's shell. Absent
    /// when tmux reports an empty command.
    pub pane_current_command: Option<String>,
}

/// The `list-panes -a` format `list_panes` parses.
///
/// `|` is the delimiter because tmux converts tab characters in format strings
/// to underscores. `window_name` is last and the split is capped, so a `|`
/// inside it stays part of the name instead of shifting the row — a Window
/// name is user text and the one field that legitimately contains the
/// delimiter. Session names are resolved by id through [`SESSION_ID_FORMAT`]
/// for the same reason.
const PANE_LIST_FORMAT: &str = "#{session_id}|#{window_id}|#{window_index}|#{pane_id}|#{pane_index}|#{pane_pid}|#{pane_tty}|#{window_linked}|#{window_active}|#{pane_active}|#{pane_current_command}|#{window_name}";

/// The `list-sessions` format that maps a stable Session id to its name.
const SESSION_ID_FORMAT: &str = "#{session_id}|#{session_name}";

/// Parse one [`PANE_LIST_FORMAT`] row.
fn pane_summary_from_line(
    line: &str,
    session_names: &HashMap<String, String>,
) -> Option<PaneSummary> {
    let parts: Vec<&str> = line.splitn(12, '|').collect();
    if parts.len() != 12 {
        return None;
    }
    let session_id = parts.first().copied().unwrap_or_default().to_string();
    let pane_pid = parts.get(5).and_then(|s| s.parse().ok());
    let pane_tty = parts.get(6).copied().unwrap_or_default();
    Some(PaneSummary {
        session_name: session_names
            .get(&session_id)
            .cloned()
            .unwrap_or_else(|| session_id.clone()),
        session_id,
        window_id: parts.get(1).copied().unwrap_or_default().to_string(),
        window_index: parts.get(2).and_then(|s| s.parse().ok())?,
        pane_id: parts.get(3).copied().unwrap_or_default().to_string(),
        pane_index: parts.get(4).and_then(|s| s.parse().ok())?,
        pane_pid,
        pane_tty: (!pane_tty.is_empty()).then(|| pane_tty.to_string()),
        window_linked: parts.get(7).copied() == Some("1"),
        window_active: parts.get(8).copied() == Some("1"),
        pane_active: parts.get(9).copied() == Some("1"),
        pane_current_command: parts
            .get(10)
            .copied()
            .filter(|command| !command.is_empty())
            .map(str::to_string),
        window_name: parts.get(11).copied().unwrap_or_default().to_string(),
    })
}

impl TmuxOps {
    /// Bind the operations to a specific process addressing.
    pub fn new(command: TmuxCommand) -> Self {
        Self {
            command,
            list_timeout: DEFAULT_LIST_TIMEOUT,
            kill_timeout: DEFAULT_KILL_TIMEOUT,
            create_timeout: DEFAULT_CREATE_TIMEOUT,
            transport_limits: EnvTransportLimits::default(),
            transport_mode: StreamTransportMode::Auto,
        }
    }

    /// Override the per-operation budgets.
    pub fn with_timeouts(mut self, list: Duration, kill: Duration, create: Duration) -> Self {
        self.list_timeout = list;
        self.kill_timeout = kill;
        self.create_timeout = create;
        self
    }

    /// Override environment stream/file transport payload limits (#5237).
    pub fn with_transport_limits(mut self, limits: EnvTransportLimits) -> Self {
        self.transport_limits = limits;
        self
    }

    /// Override stream/file transport mode (#5237).
    pub fn with_stream_transport_mode(mut self, mode: StreamTransportMode) -> Self {
        self.transport_mode = mode;
        self
    }

    /// Active environment transport payload limits.
    pub fn transport_limits(&self) -> EnvTransportLimits {
        self.transport_limits
    }

    /// Run one query with or without the stale-socket heal.
    async fn output_args(
        &self,
        args: &[&str],
        observing: bool,
    ) -> std::io::Result<std::process::Output> {
        if observing {
            self.command.output_observing(args).await
        } else {
            self.command.output(args).await
        }
    }

    /// The process addressing these operations run on.
    pub fn command(&self) -> &TmuxCommand {
        &self.command
    }

    /// Set one environment variable on a session's tmux environment:
    /// `tmux set-environment -t <session> <name> <value>`.
    ///
    /// Whether a failure is `Required` or `BestEffort` is the caller's decision
    /// — see the module docs. This returns it either way, carrying tmux's own
    /// stderr, because `variable name contains =` and `no such session: …` are
    /// different problems and a summary that dropped the difference is what made
    /// #980 unreadable even in the logs that had it.
    pub async fn set_environment(&self, session: &str, name: &str, value: &str) -> Result<()> {
        validate_tmux_arg(session, "session name")?;
        validate_env_entry(name, value, &self.transport_limits)?;

        let approx_argv_bytes = session
            .len()
            .saturating_add(name.len())
            .saturating_add(value.len());
        if approx_argv_bytes > self.transport_limits.argv_env_threshold_bytes {
            let script =
                encode_set_environment_script(session, name, value, &self.transport_limits)?;
            let (output, _transport) = tokio::time::timeout(
                self.create_timeout,
                self.command
                    .source_file_script(&script, false, self.transport_mode),
            )
            .await
            .map_err(|_| {
                anyhow::anyhow!(
                    "tmux set-environment stream for {name} on session {session} timed out after {:?}",
                    self.create_timeout
                )
            })??;
            if output.status.success() {
                return Ok(());
            }
            anyhow::bail!(
                "tmux set-environment -t {session} {name} failed: {} ({})",
                output.status,
                redact_tmux_stderr(&String::from_utf8_lossy(&output.stderr))
            );
        }

        let args = set_environment_args(session, name, value)?;
        // `TmuxCommand::output` captures stderr: tmux's message is the only thing
        // that says *why* a mutation failed.
        let output = self
            .command
            .output(&as_strs(&args))
            .await
            .with_context(|| {
                format!("failed to spawn tmux set-environment for {name} on session {session}")
            })?;
        if output.status.success() {
            return Ok(());
        }
        anyhow::bail!(
            "tmux set-environment -t {session} {name} failed: {} ({})",
            output.status,
            redact_tmux_stderr(&String::from_utf8_lossy(&output.stderr))
        )
    }

    /// What tmux holds for `name` in `session`: the value, `Ok(None)` when the
    /// session holds nothing under that name, `Err` when the question could not
    /// be asked at all.
    ///
    /// Read back after a mutation, this is the only thing that distinguishes
    /// "the variable was set" from "nothing was set and everything reported
    /// success" — which is what #980 was, and why `set_environment` alone could
    /// not have caught it.
    ///
    /// Only the trailing newline is stripped from tmux's line: tmux preserves
    /// leading and trailing whitespace inside a value (measured on tmux 3.6b —
    /// `set-environment -t p K 'v '` reads back as `K=v \n`), so a `trim()`
    /// here would answer with a value the caller never wrote.
    /// Typed observation of one variable in a session's tmux environment (#4904).
    ///
    /// Distinguishes an explicitly set value (`Set`), a session-level removal
    /// marker (`Removed`, written by `set-environment -r` and printed as
    /// `-NAME` with exit 0), and an absent session entry (`Absent`, printed as
    /// `unknown variable` with exit 1).
    pub async fn show_environment_entry(
        &self,
        session: &str,
        name: &str,
    ) -> Result<SessionEnvEntry> {
        let args = show_environment_args(session, name)?;
        let output = self
            .command
            .output_observing(&as_strs(&args))
            .await
            .with_context(|| {
                format!("failed to spawn tmux show-environment for {name} on session {session}")
            })?;

        let stderr = String::from_utf8_lossy(&output.stderr);
        if !output.status.success() {
            if stderr.contains(UNKNOWN_VARIABLE) {
                return Ok(SessionEnvEntry::Absent);
            }
            anyhow::bail!(
                "tmux show-environment -t {session} {name} failed: {} ({})",
                output.status,
                stderr.trim()
            );
        }

        let stdout = String::from_utf8_lossy(&output.stdout);
        let line = stdout.trim_end_matches(['\r', '\n']);
        // tmux prints `-NAME` (exit 0) for a variable marked for removal via
        // `set-environment -r`; preserve that distinction from `Absent` (#4904).
        if line.strip_prefix('-') == Some(name) {
            return Ok(SessionEnvEntry::Removed);
        }
        value_from_line(line)
            .map(SessionEnvEntry::Set)
            .with_context(|| {
                format!(
                    "tmux show-environment -t {session} {name} printed no NAME=VALUE line: {line:?}"
                )
            })
    }

    /// Read the environment a new window inherits, including the global
    /// fallback when the Session has neither a value nor a removal marker.
    pub async fn inherited_environment(&self, session: &str, name: &str) -> Result<Option<String>> {
        match self.show_environment_entry(session, name).await? {
            SessionEnvEntry::Set(value) => return Ok(Some(value)),
            SessionEnvEntry::Removed => return Ok(None),
            SessionEnvEntry::Absent => {}
        }
        let output = self
            .command
            .output_observing(&["show-environment", "-g", name])
            .await?;
        if !output.status.success() {
            if String::from_utf8_lossy(&output.stderr).contains(UNKNOWN_VARIABLE) {
                return Ok(None);
            }
            anyhow::bail!("tmux global environment observation failed");
        }
        let value = String::from_utf8(output.stdout)?;
        let value = value.trim_end_matches(['\r', '\n']);
        if value.strip_prefix('-') == Some(name) {
            return Ok(None);
        }
        value
            .strip_prefix(name)
            .and_then(|value| value.strip_prefix('='))
            .map(|value| Some(value.to_owned()))
            .context("invalid tmux global environment response")
    }

    pub async fn show_environment(&self, session: &str, name: &str) -> Result<Option<String>> {
        match self.show_environment_entry(session, name).await? {
            SessionEnvEntry::Set(value) => Ok(Some(value)),
            SessionEnvEntry::Removed | SessionEnvEntry::Absent => Ok(None),
        }
    }

    /// The session's whole tmux environment, as ordered `NAME=VALUE` pairs.
    ///
    /// `-t` binds the answer to the named session. A failed query is an error,
    /// not an empty environment: a caller composing defaults must not mistake
    /// "could not look" for "the session holds nothing".
    pub async fn environment(&self, session: &str) -> Result<Vec<(String, String)>> {
        let args = show_environment_all_args(session)?;
        let output = self
            .command
            .output(&as_strs(&args))
            .await
            .with_context(|| {
                format!("failed to spawn tmux show-environment for session {session}")
            })?;
        if !output.status.success() {
            anyhow::bail!(
                "tmux show-environment -t {session} failed: {} ({})",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let mut environment = Vec::new();
        for line in stdout.lines() {
            let Some((name, value)) = line.split_once('=') else {
                // tmux prints `-NAME` for a variable marked for removal.
                continue;
            };
            if name.is_empty() {
                anyhow::bail!("tmux show-environment -t {session} printed an empty variable name");
            }
            environment.push((name.to_string(), value.to_string()));
        }
        Ok(environment)
    }

    /// Remove one variable from a session's tmux environment:
    /// `tmux set-environment -u -t <session> <name>`.
    ///
    /// Removing a variable that is already absent is successful: tmux treats
    /// the operation as idempotent, which is what a binding removal needs when
    /// a key was never managed or was removed concurrently.
    pub async fn unset_environment(&self, session: &str, name: &str) -> Result<()> {
        let args = unset_environment_args(session, name)?;
        let output = self
            .command
            .output(&as_strs(&args))
            .await
            .with_context(|| {
                format!("failed to spawn tmux set-environment -u for {name} on session {session}")
            })?;
        if output.status.success() {
            return Ok(());
        }
        anyhow::bail!(
            "tmux set-environment -u -t {session} {name} failed: {} ({})",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )
    }

    /// Mark one variable as removed (`-NAME`) in a session's tmux environment:
    /// `tmux set-environment -r -t <session> <name>` (#4800).
    ///
    /// Unlike [`Self::unset_environment`] (`-u`), which deletes the session
    /// entry and lets tmux's global environment show through again, `-r` masks
    /// a global value for future panes/windows in this session without mutating
    /// tmux's global environment.
    pub async fn remove_environment(&self, session: &str, name: &str) -> Result<()> {
        let args = remove_environment_args(session, name)?;
        let output = self
            .command
            .output(&as_strs(&args))
            .await
            .with_context(|| {
                format!("failed to spawn tmux set-environment -r for {name} on session {session}")
            })?;
        if output.status.success() {
            return Ok(());
        }
        anyhow::bail!(
            "tmux set-environment -r -t {session} {name} failed: {} ({})",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )
    }

    /// The default shell tmux would run for a new Session.
    ///
    /// `None` when tmux answers with an empty value (an unset option). The
    /// adapter installs only for a shell it can prove it supports; guessing
    /// from the Agent process's `SHELL` would let a launch that tmux never
    /// intended be called "the Session's shell".
    pub async fn default_shell(&self) -> Result<Option<String>> {
        let output = self
            .command
            .output(&default_shell_args())
            .await
            .context("failed to spawn tmux show-options -gv default-shell")?;
        if !output.status.success() {
            anyhow::bail!(
                "tmux show-options -gv default-shell failed: {} ({})",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        let value = String::from_utf8_lossy(&output.stdout).trim().to_string();
        Ok(if value.is_empty() { None } else { Some(value) })
    }

    /// The current size of `session`'s active window, as tmux reports it:
    /// `tmux display-message -p -t <session> '#{window_width} #{window_height}'`.
    ///
    /// This was written twice before #991 — `util.rs` asked
    /// `-t <session> -p <format>` and fell back to 80×24 per dimension on any
    /// failure, `server/websocket.rs` asked `-p -t <session> <format>` and
    /// errored. Same query, two encodings, two policies. The query and its
    /// parse are here now; each caller keeps the policy it had, at its own call
    /// site (see the module docs).
    ///
    /// **A target that does not exist is not a non-zero exit.** Measured on
    /// tmux 3.6b against a live server: `display-message -p -t nope '<fmt>'`
    /// exits **0** and prints an empty line, because the format expands to
    /// nothing. So the parse is what fails, and this returns `Err` for it —
    /// which is what lets the `BestEffort` caller fall back to its default and
    /// keeps the `Required` caller from reading an empty answer as a size.
    pub async fn window_size(&self, session: &str) -> Result<(u16, u16)> {
        self.window_size_mode(session, false).await
    }

    /// [`window_size`](Self::window_size) without the stale-socket heal.
    ///
    /// A server Nession does not own must not be unlinked because a query
    /// failed; the caller treats the error as unverified, never as absence.
    pub async fn window_size_observing(&self, session: &str) -> Result<(u16, u16)> {
        self.window_size_mode(session, true).await
    }

    async fn window_size_mode(&self, session: &str, observing: bool) -> Result<(u16, u16)> {
        let args = window_size_args(session)?;
        let output = self
            .output_args(&as_strs(&args), observing)
            .await
            .with_context(|| format!("failed to spawn tmux display-message for {session}"))?;
        if !output.status.success() {
            anyhow::bail!(
                "tmux display-message -p -t {session} failed: {} ({})",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let line = stdout.trim_end_matches(['\r', '\n']);
        size_from_line(line).with_context(|| {
            format!("tmux display-message -p -t {session} answered no window size")
        })
    }

    /// The modes `session`'s pane terminal is currently in.
    ///
    /// Read by the bootstrap so a client that rebuilds its terminal learns the
    /// application's *state* and not only its text (#1096 criterion 13): a pane
    /// sitting in application-cursor mode must come back in it, or the next
    /// arrow key is encoded `^[[A` while the application waits for `^[OA`.
    ///
    /// [`TmuxOps::capture_pane`] cannot carry this. Measured against a pane put
    /// into `?1h`: `capture-pane -e` emits SGR attribute escapes and nothing
    /// else — private modes are terminal state, not text attributes, and tmux
    /// reconstructs the capture from the grid.
    ///
    /// Fails rather than guessing, like [`window_size`](Self::window_size) and
    /// for the same measured reason: an unknown target is an empty line and a
    /// zero exit, so the parse is the only place that can tell "no modes are
    /// set" from "tmux did not answer". The bootstrap's caller decides what a
    /// missing answer costs — see `send_bootstrap`.
    pub async fn pane_mode_flags(&self, session: &str) -> Result<PaneModeFlags> {
        self.pane_mode_flags_mode(session, false).await
    }

    /// [`pane_mode_flags`](Self::pane_mode_flags) without the stale-socket heal.
    pub async fn pane_mode_flags_observing(&self, session: &str) -> Result<PaneModeFlags> {
        self.pane_mode_flags_mode(session, true).await
    }

    async fn pane_mode_flags_mode(&self, session: &str, observing: bool) -> Result<PaneModeFlags> {
        let args = pane_mode_args(session)?;
        let output = self
            .output_args(&as_strs(&args), observing)
            .await
            .with_context(|| format!("failed to spawn tmux display-message for {session}"))?;
        if !output.status.success() {
            anyhow::bail!(
                "tmux display-message -p -t {session} failed: {} ({})",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let line = stdout.trim_end_matches(['\r', '\n']);
        pane_mode_flags_from_line(line).with_context(|| {
            format!("tmux display-message -p -t {session} answered no pane mode flags")
        })
    }

    /// The pane cursor's `(x, y)` and the pane height, all from the same
    /// one-line answer; `x`/`y` are zero-based from the top-left of the
    /// visible pane.
    ///
    /// Read by the bootstrap so a reconstructed screen puts the caret where
    /// the application left it (#2464). A pane whose application moved to an
    /// empty row and paused has a cursor that is not at the end of the last
    /// written line; without this the next live byte lands at the wrong
    /// row/column. The height is part of the same answer because the blank
    /// rows between the text and the cursor are `pane_height - 1 - y`, and
    /// reading it separately would allow a resize between the two queries to
    /// describe a screen that never existed.
    ///
    /// **This is a separate query from the capture and the modes.** It is a
    /// best-effort position at a nearby boundary, not proof that the bytes
    /// and the coordinates describe one instant; the caller decides whether
    /// the answer is coherent enough to emit (see `send_bootstrap`).
    pub async fn pane_cursor(&self, session: &str) -> Result<(u16, u16, u16)> {
        self.pane_cursor_mode(session, false).await
    }

    /// [`pane_cursor`](Self::pane_cursor) without the stale-socket heal.
    pub async fn pane_cursor_observing(&self, session: &str) -> Result<(u16, u16, u16)> {
        self.pane_cursor_mode(session, true).await
    }

    async fn pane_cursor_mode(&self, session: &str, observing: bool) -> Result<(u16, u16, u16)> {
        let args = pane_cursor_args(session)?;
        let output = self
            .output_args(&as_strs(&args), observing)
            .await
            .with_context(|| format!("failed to spawn tmux display-message for {session}"))?;
        if !output.status.success() {
            anyhow::bail!(
                "tmux display-message -p -t {session} failed: {} ({})",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let line = stdout.trim_end_matches(['\r', '\n']);
        pane_cursor_from_line(line).with_context(|| {
            format!("tmux display-message -p -t {session} answered no pane cursor")
        })
    }

    /// One coherent observation of a Session's active pane (#4860).
    ///
    /// The capture needs more than the three cursor fields: the pane identity
    /// and both dimensions tell it whether the grid it is about to read is the
    /// same one the metadata describes, and `alternate_on` decides whether the
    /// main-screen scrollback may be mixed into the visible capture. Read as
    /// one `display-message` answer so a resize between two queries cannot
    /// describe a pane that never existed.
    pub async fn pane_observation(&self, session: &str) -> Result<PaneObservation> {
        self.pane_observation_mode(session, false).await
    }

    /// [`pane_observation`](Self::pane_observation) without the stale-socket heal.
    pub async fn pane_observation_observing(&self, session: &str) -> Result<PaneObservation> {
        self.pane_observation_mode(session, true).await
    }

    async fn pane_observation_mode(
        &self,
        session: &str,
        observing: bool,
    ) -> Result<PaneObservation> {
        let args = pane_observation_args(session)?;
        let output = self
            .output_args(&as_strs(&args), observing)
            .await
            .with_context(|| format!("failed to spawn tmux display-message for {session}"))?;
        if !output.status.success() {
            anyhow::bail!(
                "tmux display-message -p -t {session} failed: {} ({})",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let line = stdout.trim_end_matches(['\r', '\n']);
        pane_observation_from_line(line).with_context(|| {
            format!("tmux display-message -p -t {session} answered no pane observation")
        })
    }

    /// Capture the active pane's styled grid without joining wrapped rows.
    ///
    /// `from` is one argv entry exactly as tmux takes it: `-N` includes the
    /// last N scrollback rows above the visible screen, and `0` captures only
    /// the visible screen. The capture keeps `-e` (SGR attributes) and omits
    /// `-J`: `-J` rejoins physical rows, which is right for a terminal replay
    /// but wrong for a row-addressed snapshot. Byte-for-byte, this is the
    /// authoritative grid the caller normalizes and renders.
    pub async fn capture_pane_styled(&self, session: &str, from: &str) -> Result<Vec<u8>> {
        self.capture_pane_styled_mode(session, from, false).await
    }

    /// [`capture_pane_styled`](Self::capture_pane_styled) without the stale-socket heal.
    pub async fn capture_pane_styled_observing(
        &self,
        session: &str,
        from: &str,
    ) -> Result<Vec<u8>> {
        self.capture_pane_styled_mode(session, from, true).await
    }

    async fn capture_pane_styled_mode(
        &self,
        session: &str,
        from: &str,
        observing: bool,
    ) -> Result<Vec<u8>> {
        let args = capture_pane_styled_args(session, from)?;
        let output = self
            .output_args(&as_strs(&args), observing)
            .await
            .with_context(|| format!("failed to spawn tmux capture-pane for {session}"))?;
        if !output.status.success() {
            anyhow::bail!(
                "tmux capture-pane -t {session} -S {from} failed: {} ({})",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(output.stdout)
    }

    /// Resize `session`'s window to `cols` × `rows` — the write counterpart of
    /// [`window_size`](Self::window_size).
    ///
    /// Called by the Agent's Control Mode adapter when it attaches, which has
    /// to set the size **before** the control-mode client exists: at that
    /// moment there is no stdin to write to, so the resize cannot travel the
    /// transport that adapter uses afterwards. Same subcommand, same target,
    /// two routes — the split is the transport, not the grammar.
    pub async fn resize_window(&self, session: &str, cols: u16, rows: u16) -> Result<()> {
        self.resize_window_mode(session, cols, rows, false).await
    }

    /// [`resize_window`](Self::resize_window) without the stale-socket heal.
    ///
    /// Used for an external endpoint: a failed resize is reported, and its
    /// socket is never removed on the way.
    pub async fn resize_window_observing(&self, session: &str, cols: u16, rows: u16) -> Result<()> {
        self.resize_window_mode(session, cols, rows, true).await
    }

    async fn resize_window_mode(
        &self,
        session: &str,
        cols: u16,
        rows: u16,
        observing: bool,
    ) -> Result<()> {
        let cols = cols.to_string();
        let rows = rows.to_string();
        let args = resize_window_args(session, &cols, &rows)?;
        let output = self
            .output_args(&as_strs(&args), observing)
            .await
            .with_context(|| format!("failed to spawn tmux resize-window for session {session}"))?;
        if output.status.success() {
            return Ok(());
        }
        anyhow::bail!(
            "tmux resize-window -t {session} -x {cols} -y {rows} failed: {} ({})",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )
    }

    /// Type one line into `session`'s active pane and press Enter:
    /// `tmux send-keys -t <session> <keys> Enter`.
    ///
    /// The `Enter` is part of the operation, not of the caller's argument,
    /// because every call site wants it: the line is a shell command and a line
    /// that is never submitted is not the operation anyone asked for.
    ///
    /// This is the **argv** form — a subprocess, whose exit status and stderr
    /// are the failure this returns. A control-mode client's `send-keys -H` is a
    /// different operation over a different transport and is deliberately not
    /// this; see the module docs for why it is not unified with it.
    ///
    /// Both halves of what changed when this moved: the argument vector is now
    /// built once, in `send_keys_args`, instead of at the two call sites that
    /// each wrote it; and a failure now carries tmux's own stderr, where the
    /// `util::send_keys` it replaces discarded it (`Stdio::null()`) and
    /// reported only the session name (#991: a required failure retains useful
    /// tmux context). No caller's *class* changed — `EnvManager` still
    /// propagates, `SessionManager`'s legacy stage 2 still ignores.
    pub async fn send_keys(&self, session: &str, keys: &str) -> Result<()> {
        let args = send_keys_args(session, keys)?;
        self.run_send_keys(&as_strs(&args), session).await
    }

    /// Type one **literal** line into `session`'s active pane and press Enter:
    /// `tmux send-keys -l -t <session> -- <text>` followed by
    /// `tmux send-keys -t <session> Enter`.
    ///
    /// [`Self::send_keys`] is the key-name form, where an argument such as
    /// `Up` means the arrow key. A user prompt is content, not a key name, so
    /// it must never be interpreted: `-l` makes tmux send the characters
    /// verbatim, and the separate `Enter` is the only key this operation
    /// presses.
    ///
    /// The two sends are separated by [`PASTE_SETTLE_DELAY`]. A full-screen
    /// TUI reads its input in chunks, and an Enter that arrives in the same
    /// chunk as a large literal burst can be coalesced into the application's
    /// paste handling instead of submitting the line (#4665: the text landed
    /// in the composer, the Enter was lost). The delay lets the application
    /// consume the text before the Enter arrives as its own input event.
    ///
    /// **This is a delivery heuristic, not proof of submission.** A zero exit
    /// status from both sends only proves tmux accepted the keys for the pane
    /// PTY; whether the application consumed them as intended is the caller's
    /// read-back to prove (#4665).
    pub async fn send_literal_line(&self, session: &str, text: &str) -> Result<()> {
        let text_args = send_literal_text_args(session, text)?;
        let enter_args = send_literal_enter_args(session)?;
        self.run_send_keys(&as_strs(&text_args), session).await?;
        tokio::time::sleep(PASTE_SETTLE_DELAY).await;
        self.run_send_keys(&as_strs(&enter_args), session).await
    }

    async fn run_send_keys(&self, args: &[&str], session: &str) -> Result<()> {
        let output = self
            .command
            .output(args)
            .await
            .with_context(|| format!("failed to spawn tmux send-keys for session {session}"))?;
        if output.status.success() {
            return Ok(());
        }
        anyhow::bail!(
            "tmux send-keys -t {session} failed: {} ({})",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )
    }

    /// The last `lines` lines of `session`'s active pane, escapes included, as
    /// raw bytes — or `Ok(None)` when tmux answers successfully with nothing,
    /// which is a session that exists and has no history yet.
    ///
    /// The three-state answer is the operation's, and it is deliberately not
    /// collapsed: "nothing to capture" and "could not capture" are a client
    /// that gets an empty prefill either way, but only one of them is worth a
    /// line in a log.
    ///
    /// **The failure is returned rather than replaced.** This used to be a
    /// free function in `util.rs` that resolved the process-wide tmux instead
    /// of the injected one, so a caller holding a `TmuxDep` for a *different*
    /// tmux would capture from the wrong server — silently, because the
    /// capture still succeeded and still returned bytes (#991's boundary).
    ///
    /// Size is **not** read here. A caller that wants the pane's geometry asks
    /// [`window_size`](Self::window_size) and decides for itself what a failure
    /// to read it means; `util::capture_scrollback` is the one caller that
    /// wants both and it says there why it falls back rather than propagating.
    pub async fn capture_pane(&self, session: &str, lines: u32) -> Result<Option<Vec<u8>>> {
        self.capture_pane_mode(session, lines, false).await
    }

    /// [`capture_pane`](Self::capture_pane) without the stale-socket heal.
    pub async fn capture_pane_observing(
        &self,
        session: &str,
        lines: u32,
    ) -> Result<Option<Vec<u8>>> {
        self.capture_pane_mode(session, lines, true).await
    }

    async fn capture_pane_mode(
        &self,
        session: &str,
        lines: u32,
        observing: bool,
    ) -> Result<Option<Vec<u8>>> {
        let from = format!("-{lines}");
        let args = capture_pane_args(session, &from)?;
        let output = self
            .output_args(&as_strs(&args), observing)
            .await
            .with_context(|| format!("failed to spawn tmux capture-pane for {session}"))?;
        if !output.status.success() {
            anyhow::bail!(
                "tmux capture-pane -t {session} -S {from} failed: {} ({})",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        if output.stdout.is_empty() {
            return Ok(None);
        }
        Ok(Some(output.stdout))
    }

    /// Detach the tmux client owned by `pid` — the one this backend spawned.
    ///
    /// `Ok(true)` means a client carried that pid and was detached.
    /// **`Ok(false)` means no client does, and is not a failure**: the client
    /// is already gone, so there is nothing left to detach. `Err` means the
    /// question could not be asked at all — tmux missing, server unreachable —
    /// and carries tmux's own words.
    ///
    /// The call sites classify all of this `Cleanup`, so the distinction is not
    /// about propagation: `Ok(false)` is the ordinary "already finished" answer
    /// and an `Err` is the one worth a line in a log. Collapsing them into a
    /// bare `let _ =` is what let the previous, session-targeted form stay
    /// invisible for as long as it did (#1011).
    pub async fn detach_client_by_pid(&self, pid: u32) -> Result<bool> {
        let Some(client) = self.client_name_for_pid(pid).await? else {
            return Ok(false);
        };
        let output = self
            .command
            .output(&detach_client_args(&client))
            .await
            .with_context(|| format!("failed to spawn tmux detach-client for {client}"))?;
        if output.status.success() {
            return Ok(true);
        }
        anyhow::bail!(
            "tmux detach-client -t {client} failed: {} ({})",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )
    }

    /// [`detach_client_by_pid`](Self::detach_client_by_pid) for a caller that
    /// cannot await. `Drop` is why this exists.
    ///
    /// The same operation on the blocking [`TmuxCommand::std`] builder, not a
    /// second grammar: both reach `detach_client_args` and
    /// `client_name_for_pid_in`. Only the spawn differs, which is the
    /// `std`/`tokio` duality [`TmuxCommand`] already carries.
    pub fn detach_client_by_pid_blocking(&self, pid: u32) -> Result<bool> {
        let Some(client) = self.client_name_for_pid_blocking(pid)? else {
            return Ok(false);
        };
        let output = self
            .command
            .output_blocking(&detach_client_args(&client))
            .with_context(|| format!("failed to spawn tmux detach-client for {client}"))?;
        if output.status.success() {
            return Ok(true);
        }
        anyhow::bail!(
            "tmux detach-client -t {client} failed: {} ({})",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )
    }

    /// [`detach_client_by_pid`](Self::detach_client_by_pid) without the
    /// stale-socket heal, for a client attached to a foreign server.
    pub async fn detach_client_by_pid_observing(&self, pid: u32) -> Result<bool> {
        let Some(client) = self.client_name_for_pid_observing(pid).await? else {
            return Ok(false);
        };
        let output = self
            .command
            .output_observing(&detach_client_args(&client))
            .await
            .with_context(|| format!("failed to spawn tmux detach-client for {client}"))?;
        if output.status.success() {
            return Ok(true);
        }
        anyhow::bail!(
            "tmux detach-client -t {client} failed: {} ({})",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )
    }

    /// [`detach_client_by_pid_blocking`](Self::detach_client_by_pid_blocking)
    /// without the stale-socket heal.
    pub fn detach_client_by_pid_blocking_observing(&self, pid: u32) -> Result<bool> {
        let Some(client) = self.client_name_for_pid_blocking_observing(pid)? else {
            return Ok(false);
        };
        let output = self
            .command
            .output_blocking_observing(&detach_client_args(&client))
            .with_context(|| format!("failed to spawn tmux detach-client for {client}"))?;
        if output.status.success() {
            return Ok(true);
        }
        anyhow::bail!(
            "tmux detach-client -t {client} failed: {} ({})",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )
    }

    async fn client_name_for_pid_observing(&self, pid: u32) -> Result<Option<String>> {
        let output = self
            .command
            .output_observing(&list_clients_args())
            .await
            .with_context(|| format!("failed to spawn tmux list-clients to resolve pid {pid}"))?;
        if !output.status.success() {
            anyhow::bail!(
                "tmux list-clients failed: {} ({})",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(client_name_for_pid_in(&output.stdout, pid))
    }

    fn client_name_for_pid_blocking_observing(&self, pid: u32) -> Result<Option<String>> {
        let output = self
            .command
            .output_blocking_observing(&list_clients_args())
            .with_context(|| format!("failed to spawn tmux list-clients to resolve pid {pid}"))?;
        if !output.status.success() {
            anyhow::bail!(
                "tmux list-clients failed: {} ({})",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(client_name_for_pid_in(&output.stdout, pid))
    }

    /// The name of the client whose process is `pid`; `None` when no client
    /// carries it.
    async fn client_name_for_pid(&self, pid: u32) -> Result<Option<String>> {
        let output = self
            .command
            .output(&list_clients_args())
            .await
            .with_context(|| format!("failed to spawn tmux list-clients to resolve pid {pid}"))?;
        if !output.status.success() {
            anyhow::bail!(
                "tmux list-clients failed: {} ({})",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(client_name_for_pid_in(&output.stdout, pid))
    }

    /// [`client_name_for_pid`](Self::client_name_for_pid) on the blocking
    /// builder.
    fn client_name_for_pid_blocking(&self, pid: u32) -> Result<Option<String>> {
        let output = self
            .command
            .output_blocking(&list_clients_args())
            .with_context(|| format!("failed to spawn tmux list-clients to resolve pid {pid}"))?;
        if !output.status.success() {
            anyhow::bail!(
                "tmux list-clients failed: {} ({})",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(client_name_for_pid_in(&output.stdout, pid))
    }
    /// Create one detached session.
    ///
    /// Three stages, in the order a tmux that lacks `-e` requires:
    ///
    /// 1. `new-session -e KEY=VALUE …` (tmux ≥ 3.0). The environment reaches the
    ///    shell before its rc files run, which is the only reliable way to set a
    ///    prompt on a shell that overwrites it.
    /// 2. Without `-e`: create the session, then type the equivalent `export`
    ///    line into the initial shell. On that path this line is the only thing
    ///    that delivers the environment to the process that exists; a failure is
    ///    returned rather than swallowed.
    /// 3. `set-environment` on the session for windows that do not exist yet.
    ///    `-e` fills the Session environment on current tmux, but older 3.x
    ///    releases did not guarantee it; the replay is best-effort and keeps
    ///    future panes correct on every supported version.
    pub async fn new_session(&self, request: &NewSession) -> Result<NewSessionOutcome> {
        self.new_session_with_contract(request, &NewSessionEnvContract::legacy_compatible())
            .await
    }

    /// Create one detached session under an explicit pre-start environment and
    /// masking contract (#4800).
    ///
    /// * When `contract.env_remove` is non-empty and `request.command` is
    ///   non-empty, wraps the initial command with `/usr/bin/env -u <key> ...`
    ///   so stale global tmux values are unset before user code starts.
    /// * When `contract.require_prestart_env` is `true`, a `new-session -e`
    ///   failure returns `Err` immediately and never falls back to post-start
    ///   `send-keys export`.
    /// * When `contract.require_prestart_env` is `false`, the legacy fallback
    ///   runs only after proving no session named `request.name` was created by
    ///   the first attempt (never on an ambiguous outcome).
    /// * Required masks (`contract.env_remove`) and required future-pane keys
    ///   (`contract.required_session_env_keys`) are verified via
    ///   `set-environment -r` / `set-environment` and fail explicitly on error.
    pub async fn new_session_with_contract(
        &self,
        request: &NewSession,
        contract: &NewSessionEnvContract,
    ) -> Result<NewSessionOutcome> {
        if contract.env_remove.len() > self.transport_limits.max_env_remove_vars {
            anyhow::bail!(
                "environment removal mask count exceeds limit ({} > {})",
                contract.env_remove.len(),
                self.transport_limits.max_env_remove_vars
            );
        }
        for key in &contract.env_remove {
            validate_env_key(key)?;
        }

        let launch_command = build_masked_launch_command(&request.command, &contract.env_remove);
        // Validate and encode the complete `new-session` command before any
        // mutation so invalid NULs, keys, or over-budget payloads fail closed
        // without creating a Session (#5237).
        let create_script =
            encode_new_session_script(request, &launch_command, &self.transport_limits)?;

        let use_stream = !request.env.is_empty()
            || !contract.env_remove.is_empty()
            || contract.require_prestart_env;

        let output = if use_stream {
            let (output, _transport) = tokio::time::timeout(
                self.create_timeout,
                self.command
                    .source_file_script(&create_script, true, self.transport_mode),
            )
            .await
            .map_err(|_| {
                anyhow::anyhow!(
                    "tmux create-session timed out after {:?}",
                    self.create_timeout
                )
            })??;
            output
        } else {
            let options = new_session_args(request);
            tokio::time::timeout(
                self.create_timeout,
                self.command.output_with(|cmd| {
                    cmd.args(&options).stderr(std::process::Stdio::piped());
                    cmd.args(&launch_command);
                }),
            )
            .await
            .map_err(|_| {
                anyhow::anyhow!(
                    "tmux create-session timed out after {:?}",
                    self.create_timeout
                )
            })??
        };

        if output.status.success() {
            self.apply_session_env_contract(request, contract).await?;
            return Ok(NewSessionOutcome { used_e: true });
        }

        let stage1_err = redact_tmux_stderr(&String::from_utf8_lossy(&output.stderr));
        if contract.require_prestart_env {
            anyhow::bail!(
                "Failed to create session {} with required pre-start environment (`new-session -e`): {} ({})",
                request.name,
                output.status,
                stage1_err
            );
        }

        // Legacy fallback: only retry after proving stage 1 did NOT create a
        // session with this name. An ambiguous check refuses to retry.
        match self.session_exists(&request.name).await {
            Ok(false) => {}
            Ok(true) => {
                anyhow::bail!(
                    "Failed to create session {} (stage1 failed with '{}' and a session with that name now exists; refusing retry)",
                    request.name,
                    stage1_err
                );
            }
            Err(check_err) => {
                anyhow::bail!(
                    "Failed to create session {} (stage1 failed with '{}'; could not prove absence before retry: {check_err:#})",
                    request.name,
                    stage1_err
                );
            }
        }

        let fallback_args = new_session_command_args(request);
        let output2 = tokio::time::timeout(
            self.create_timeout,
            self.command
                .output(&fallback_args.iter().map(String::as_str).collect::<Vec<_>>()),
        )
        .await
        .map_err(|_| {
            anyhow::anyhow!(
                "tmux create-session timed out after {:?}",
                self.create_timeout
            )
        })??;
        if !output2.status.success() {
            let stage2_err = redact_tmux_stderr(&String::from_utf8_lossy(&output2.stderr));
            anyhow::bail!(
                "Failed to create session {}: stage1 stderr: {}; stage2 stderr: {}",
                request.name,
                stage1_err,
                stage2_err
            );
        }

        // A semicolon at the end of an argv item starts a new tmux command.
        // Keep separators inside the shell line so Enter remains a key.
        let init_cmd = request
            .env
            .iter()
            .map(|(key, value)| format!("export {key}='{}'", value.replace('\'', "'\\''")))
            .collect::<Vec<_>>()
            .join("; ");
        if !init_cmd.is_empty() {
            self.send_keys(&request.name, &init_cmd)
                .await
                .with_context(|| {
                    format!(
                        "failed to inject the environment line into session {}",
                        request.name
                    )
                })?;
        }
        self.apply_session_env_contract(request, contract).await?;
        Ok(NewSessionOutcome { used_e: false })
    }

    async fn session_exists(&self, name: &str) -> Result<bool> {
        let sessions = self.list_sessions().await?;
        Ok(sessions.iter().any(|session| session.name == name))
    }

    /// Install required masks (`-r`) and session environment entries for future
    /// panes. Any failure on a key in `contract.env_remove` or
    /// `contract.required_session_env_keys` fails explicitly; non-required keys
    /// remain best-effort with a warning.
    ///
    /// Uses a bounded `source-file` batch for multi-key or oversized payloads
    /// so 1,000+ variable profiles complete in one round-trip with no values in
    /// argv (#5237). If the batch fails, falls back to per-key application so
    /// exact required-vs-best-effort failure attribution is preserved.
    async fn apply_session_env_contract(
        &self,
        request: &NewSession,
        contract: &NewSessionEnvContract,
    ) -> Result<()> {
        let total_ops = contract.env_remove.len().saturating_add(request.env.len());
        if total_ops == 0 {
            return Ok(());
        }

        let has_oversized = request.env.iter().any(|(k, v)| {
            request
                .name
                .len()
                .saturating_add(k.len())
                .saturating_add(v.len())
                > self.transport_limits.argv_env_threshold_bytes
        });

        // Batch via stream/file transport when multiple keys or oversized
        // values are present, and only when the batch can preserve failure
        // attribution (on any batch error we fall through to per-key replay).
        if total_ops > 1 || has_oversized {
            let batch_script = encode_env_contract_script(
                &request.name,
                &contract.env_remove,
                &request.env,
                &self.transport_limits,
            )?;
            let batch_res = tokio::time::timeout(
                self.create_timeout,
                self.command
                    .source_file_script(&batch_script, false, self.transport_mode),
            )
            .await;
            if let Ok(Ok((output, _))) = batch_res {
                if output.status.success() {
                    return Ok(());
                }
            }
        }

        for key in &contract.env_remove {
            if let Err(e) = self.remove_environment(&request.name, key).await {
                if contract.require_prestart_env {
                    return Err(e).with_context(|| {
                        format!(
                            "required mask (`set-environment -r`) for {key} on session {}",
                            request.name
                        )
                    });
                }
                tracing::warn!(
                    "best-effort mask (`set-environment -r`) for {key} on session {} failed: {e:#}",
                    request.name
                );
            }
        }
        for (key, value) in &request.env {
            let is_required = contract
                .required_session_env_keys
                .iter()
                .any(|req| req == key);
            if let Err(e) = self.set_environment(&request.name, key, value).await {
                if is_required {
                    return Err(e).with_context(|| {
                        format!(
                            "required future-pane env propagation for {key} on session {}",
                            request.name
                        )
                    });
                }
                tracing::warn!(
                    "best-effort env propagation to future panes of session {} failed ({key}): {e:#}",
                    request.name
                );
            }
        }
        Ok(())
    }

    /// Create one detached Window in an existing Session.
    ///
    /// `-d` deliberately keeps focus where it was: the caller verifies the
    /// execution barrier first and only then selects the Window, so a failed
    /// launch leaves the original Pane focused and untouched.
    ///
    /// `-e` is a `new-window` flag on tmux ≥ 3.0. When the host tmux refuses
    /// it, the Window is created again without the environment entries: those
    /// variables are diagnostic identity, while the launcher argv carries the
    /// channel and policy, so losing them degrades evidence but not isolation.
    pub async fn new_window(&self, request: &NewWindow) -> Result<NewWindowOutcome> {
        let mut args = new_window_args(request)?;
        for (key, value) in &request.env {
            args.push("-e".to_string());
            args.push(format!("{key}={value}"));
        }
        args.extend(request.command.iter().cloned());
        let first = self.run_create_args(&args).await?;
        let output = if first.status.success() || request.env.is_empty() {
            first
        } else {
            let fallback = new_window_command_args(request)?;
            let retry = self.run_create_args(&fallback).await?;
            if !retry.status.success() {
                anyhow::bail!(
                    "Failed to create window in session {}: {} ({})",
                    request.session_name,
                    retry.status,
                    String::from_utf8_lossy(&retry.stderr).trim()
                );
            }
            retry
        };
        if !output.status.success() {
            anyhow::bail!(
                "Failed to create window in session {}: {} ({})",
                request.session_name,
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let line = stdout.trim();
        let mut parts = line.split('|');
        let pane_id = parts.next().unwrap_or_default().to_string();
        let window_id = parts.next().unwrap_or_default().to_string();
        let pane_pid = parts.next().and_then(|pid| pid.parse().ok());
        if pane_id.is_empty() || window_id.is_empty() {
            anyhow::bail!(
                "tmux created a window in session {} but reported no pane identity: {line:?}",
                request.session_name
            );
        }
        Ok(NewWindowOutcome {
            pane_id,
            window_id,
            pane_pid,
        })
    }

    async fn run_create_args(&self, args: &[String]) -> Result<std::process::Output> {
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        Ok(
            tokio::time::timeout(self.create_timeout, self.command.output(&refs))
                .await
                .map_err(|_| {
                    anyhow::anyhow!(
                        "tmux create-window timed out after {:?}",
                        self.create_timeout
                    )
                })??,
        )
    }

    /// Make one Window (`@N`) the current Window of its Session.
    pub async fn select_window(&self, window_id: &str) -> Result<()> {
        if !is_native_window_id(window_id) {
            anyhow::bail!("refusing a non-native tmux window target");
        }
        self.run_mutating("select-window", window_id).await
    }

    /// Make one Pane (`%N`) the active Pane of its Window.
    pub async fn select_pane(&self, pane_id: &str) -> Result<()> {
        if !is_native_pane_id(pane_id) {
            anyhow::bail!("refusing a non-native tmux pane target");
        }
        self.run_mutating("select-pane", pane_id).await
    }

    /// Remove one Window (`@N`) this caller owns. Used to roll back a failed Enter.
    pub async fn kill_window(&self, window_id: &str) -> Result<()> {
        if !is_native_window_id(window_id) {
            anyhow::bail!("refusing a non-native tmux window target");
        }
        let output = tokio::time::timeout(
            self.kill_timeout,
            self.command.output(&["kill-window", "-t", window_id]),
        )
        .await
        .map_err(|_| anyhow::anyhow!("tmux command timed out after {:?}", self.kill_timeout))??;
        if !output.status.success() {
            anyhow::bail!(
                "Failed to kill window {window_id}: {} ({})",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(())
    }

    async fn run_mutating(&self, operation: &str, target: &str) -> Result<()> {
        let output = tokio::time::timeout(
            self.list_timeout,
            self.command.output(&[operation, "-t", target]),
        )
        .await
        .map_err(|_| anyhow::anyhow!("tmux command timed out after {:?}", self.list_timeout))??;
        if !output.status.success() {
            anyhow::bail!(
                "tmux {operation} -t {target} failed: {} ({})",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(())
    }

    /// List the server's sessions, newest tmux answer first (tmux's order).
    ///
    /// A server that is not running is an empty list, not an error — that is
    /// the normal state of an idle socket. Every **other** failure is an
    /// error: a consumer that cannot tell "the server has no sessions" from
    /// "we could not ask" will treat a transient enumeration failure as proof
    /// that every Session was deleted. The watcher/Server path acts on that
    /// proof destructively (Session registry + desired Environment Binding),
    /// so the distinction must be preserved here, where tmux's own exit
    /// status is still available (`#2804`). This matches
    /// [`Self::list_panes`], which already refuses to claim an empty Pane
    /// snapshot after a real failure.
    pub async fn list_sessions(&self) -> Result<Vec<SessionSummary>> {
        let output = tokio::time::timeout(
            self.list_timeout,
            self.command
                .output(&["list-sessions", "-F", SESSION_LIST_FORMAT]),
        )
        .await
        .map_err(|_| anyhow::anyhow!("tmux command timed out after {:?}", self.list_timeout))??;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let stderr = stderr.trim();
            if is_no_sessions_stderr(stderr) {
                tracing::debug!("tmux list-sessions: {stderr} (no tmux server running)");
                return Ok(Vec::new());
            }
            anyhow::bail!("tmux list-sessions failed ({}): {stderr}", output.status);
        }

        let stdout = String::from_utf8_lossy(&output.stdout);
        Ok(stdout
            .lines()
            .filter_map(session_summary_from_line)
            .collect())
    }

    /// List one server's Sessions **without** the #1225 stale-socket heal.
    ///
    /// Discovery/inventory of a server Nession does not own must never unlink
    /// a candidate socket. Unlike [`Self::list_sessions`], a server that is not
    /// running is an error here rather than an empty list: the caller is
    /// observing a server it believed live and must not read "could not ask"
    /// as "no Sessions".
    pub async fn list_sessions_observing(&self) -> Result<Vec<SessionSummary>> {
        let output = tokio::time::timeout(
            self.list_timeout,
            self.command
                .output_observing(&["list-sessions", "-F", SESSION_LIST_FORMAT]),
        )
        .await
        .map_err(|_| anyhow::anyhow!("tmux command timed out after {:?}", self.list_timeout))??;
        if !output.status.success() {
            anyhow::bail!(
                "tmux list-sessions failed ({}): {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        Ok(stdout
            .lines()
            .filter_map(session_summary_from_line)
            .collect())
    }

    /// List one server's Sessions with their native ids, read-only.
    ///
    /// This is the identity query for a server Nession does not own (#4601):
    /// it never reads or writes Nession user options, never starts a server
    /// and never heals a stale socket. Any failure is an error; only a
    /// successful answer can be evidence of a Session list.
    pub async fn list_sessions_with_ids_observing(&self) -> Result<Vec<SessionIdentitySummary>> {
        let output = tokio::time::timeout(
            self.list_timeout,
            self.command
                .output_observing(&["list-sessions", "-F", SESSION_IDENTITY_LIST_FORMAT]),
        )
        .await
        .map_err(|_| anyhow::anyhow!("tmux command timed out after {:?}", self.list_timeout))??;
        if !output.status.success() {
            anyhow::bail!(
                "tmux list-sessions failed ({}): {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        Ok(stdout
            .lines()
            .filter_map(session_identity_summary_from_line)
            .collect())
    }

    /// Every Pane the server knows, one row per Session→Window membership.
    ///
    /// This is the identity half of process discovery (#2514): stable Session,
    /// Window and Pane ids plus the Pane's root PID and TTY, read fresh on
    /// every call. A linked Window produces one row per Session that links it;
    /// group by `pane_id` to get Pane resources, keep the rows to get
    /// membership. A server with no sessions is an empty list, matching
    /// [`TmuxOps::list_sessions`]; any other failure is returned because a
    /// snapshot that cannot read Pane identity must say so rather than claim
    /// an empty Session.
    pub async fn list_panes(&self) -> Result<Vec<PaneSummary>> {
        let session_names = self.session_names_by_id().await?;
        let output = tokio::time::timeout(
            self.list_timeout,
            self.command
                .output_observing(&["list-panes", "-a", "-F", PANE_LIST_FORMAT]),
        )
        .await
        .map_err(|_| anyhow::anyhow!("tmux command timed out after {:?}", self.list_timeout))??;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let stderr = stderr.trim();
            if is_no_sessions_stderr(stderr) {
                tracing::debug!("tmux list-panes: {stderr} (no tmux server running)");
                return Ok(Vec::new());
            }
            anyhow::bail!("tmux list-panes failed: {stderr}");
        }

        let stdout = String::from_utf8_lossy(&output.stdout);
        Ok(stdout
            .lines()
            .filter_map(|line| pane_summary_from_line(line, &session_names))
            .collect())
    }

    /// Stable Session id → Session name, for [`PaneSummary`]'s display name.
    async fn session_names_by_id(&self) -> Result<HashMap<String, String>> {
        let output = tokio::time::timeout(
            self.list_timeout,
            self.command
                .output_observing(&["list-sessions", "-F", SESSION_ID_FORMAT]),
        )
        .await
        .map_err(|_| anyhow::anyhow!("tmux command timed out after {:?}", self.list_timeout))??;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            if is_no_sessions_stderr(stderr.trim()) {
                return Ok(HashMap::new());
            }
            tracing::warn!(
                "tmux list-sessions for pane identity failed: {}",
                stderr.trim()
            );
            return Ok(HashMap::new());
        }

        let stdout = String::from_utf8_lossy(&output.stdout);
        Ok(stdout
            .lines()
            .filter_map(|line| {
                let (id, name) = line.split_once('|')?;
                (!id.is_empty()).then(|| (id.to_string(), name.to_string()))
            })
            .collect())
    }

    /// `tmux display-message -p -t <exact-target> -F <format>`, trimmed.
    pub async fn display_message(&self, session: &str, format: &str) -> Result<String> {
        let args = display_message_args(session, format)?;
        let output = tokio::time::timeout(self.list_timeout, self.command.output(&as_strs(&args)))
            .await
            .map_err(|_| {
                anyhow::anyhow!("tmux command timed out after {:?}", self.list_timeout)
            })??;
        if !output.status.success() {
            anyhow::bail!(
                "tmux display-message failed for session {}: {}",
                session,
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    }

    /// Kill one session. The error carries tmux's own words and exit status.
    pub async fn kill_session(&self, name: &str) -> Result<()> {
        // tmux treats an empty target as "the current session"; a caller with
        // no exact target must never kill whatever happens to be current.
        let args = kill_session_args(name)?;
        let output = tokio::time::timeout(self.kill_timeout, self.command.output(&as_strs(&args)))
            .await
            .map_err(|_| {
                anyhow::anyhow!("tmux command timed out after {:?}", self.kill_timeout)
            })??;
        if !output.status.success() {
            anyhow::bail!(
                "Failed to kill session {name}: {} ({})",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(())
    }

    /// Kill exactly one Session by its native `$N` id, without the stale-socket
    /// heal.
    ///
    /// The caller owns the admission decision; this only refuses a malformed
    /// id, so a display name can never be reinterpreted as a native target.
    /// The `$N` form is tmux's exact Session id, not a name-prefix match.
    pub async fn kill_session_id_observing(&self, native_id: &str) -> Result<()> {
        if !is_native_session_id(native_id) {
            anyhow::bail!("refusing a non-native tmux session target");
        }
        let output = tokio::time::timeout(
            self.kill_timeout,
            self.command
                .output_observing(&["kill-session", "-t", native_id]),
        )
        .await
        .map_err(|_| anyhow::anyhow!("tmux command timed out after {:?}", self.kill_timeout))??;
        if !output.status.success() {
            anyhow::bail!(
                "Failed to kill session {native_id}: {} ({})",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(())
    }

    /// Read one session-scoped option: `tmux show-options -v -t <exact-target> <name>`.
    ///
    /// `-v` prints only the value. `-q` is deliberately omitted: on tmux 3.6b,
    /// `-q` also passes `CMD_FIND_QUIET` to target lookup and silently exits 0
    /// with empty stdout when the Session does not exist! Inspecting stderr for
    /// `invalid option:` / `unknown option:` turns only an unset option on a
    /// live Session into `Ok(None)`, while a missing or unreadable Session
    /// fails closed with `Err` (`no such session` / `can't find session`).
    pub async fn show_option(&self, session: &str, name: &str) -> Result<Option<String>> {
        let args = show_option_args(session, name)?;
        let output = self.command.output_observing(&as_strs(&args)).await?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            if is_unknown_option_stderr(&stderr) {
                return Ok(None);
            }
            anyhow::bail!(
                "tmux show-options -t {session} {name} failed: {} ({})",
                output.status,
                stderr.trim()
            );
        }
        let value = String::from_utf8_lossy(&output.stdout).trim().to_string();
        Ok((!value.is_empty()).then_some(value))
    }

    /// Observe a user option across Sessions on this socket in one snapshot.
    pub async fn list_session_option(&self, name: &str) -> Result<Vec<(String, String)>> {
        if name.strip_prefix('@').is_none_or(|key| {
            key.is_empty()
                || key
                    .bytes()
                    .any(|byte| !byte.is_ascii_alphanumeric() && byte != b'_')
        }) {
            anyhow::bail!("invalid tmux Session user option");
        }
        let format = format!("#{{session_id}}|#{{{name}}}");
        let output = tokio::time::timeout(
            self.list_timeout,
            self.command
                .output_observing(&["list-sessions", "-F", &format]),
        )
        .await??;
        if !output.status.success() {
            anyhow::bail!("tmux Session option observation failed");
        }
        let contents = String::from_utf8(output.stdout)?;
        Ok(contents
            .lines()
            .filter_map(|line| {
                let (session, value) = line.split_once('|')?;
                (!value.is_empty()).then(|| (session.to_owned(), value.to_owned()))
            })
            .collect())
    }

    /// Set one session-scoped option: `tmux set-option -t <exact-target> <name> <value>`.
    ///
    /// The caller decides whether a failure is required or merely observable;
    /// this returns it either way, carrying tmux's own stderr.
    pub async fn set_option(&self, session: &str, name: &str, value: &str) -> Result<()> {
        let args = set_option_args(session, name, value)?;
        let output = self.command.output(&as_strs(&args)).await?;
        if !output.status.success() {
            anyhow::bail!(
                "tmux set-option -t {session} {name} {value} failed: {} ({})",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(())
    }

    /// The tmux binary's version line (`tmux -V`), or `None` when it exits
    /// non-zero. `-V` opens no socket, but it still runs through the same
    /// explicit addressing as every other operation so an unavailable binary
    /// is the only failure mode.
    pub async fn version(&self) -> std::io::Result<Option<String>> {
        let output = self.command.output(&["-V"]).await?;
        Ok(output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).trim().to_string()))
    }

    /// Clear one session's scrollback, best effort.
    ///
    /// Used after the fallback environment line was typed into the shell: the
    /// line is visible in the pane's history, and hiding it is cosmetic — the
    /// environment was delivered by the statement, so a failed cleanup is
    /// logged rather than reported as the create's result.
    pub async fn clear_history(&self, session: &str) {
        let args = match clear_history_args(session) {
            Ok(args) => args,
            Err(e) => {
                tracing::warn!("clear-history for session {session} refused invalid target: {e}");
                return;
            }
        };
        match self.command.output(&as_strs(&args)).await {
            Ok(out) if out.status.success() => {}
            Ok(out) => tracing::warn!(
                "clear-history for session {session} failed ({}): {}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            ),
            Err(e) => tracing::warn!("clear-history for session {session} failed: {e}"),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn names(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(id, name)| ((*id).to_string(), (*name).to_string()))
            .collect()
    }

    #[test]
    fn pane_rows_keep_membership_for_a_linked_window() {
        // tmux 3.6b prints the linked window once per session with one pane id
        // and one pane pid. Both rows must survive as memberships; a consumer
        // groups by pane_id so the process is not counted twice.
        let session_names = names(&[("$0", "alpha"), ("$1", "beta")]);
        let rows: Vec<PaneSummary> = [
            "$0|@1|1|%1|0|35225|/dev/ttys016|1|1|1|bash|win2",
            "$1|@1|1|%1|0|35225|/dev/ttys016|1|1|1|bash|win2",
        ]
        .into_iter()
        .filter_map(|line| pane_summary_from_line(line, &session_names))
        .collect();

        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|row| row.pane_id == "%1"));
        assert!(rows.iter().all(|row| row.pane_pid == Some(35225)));
        assert!(rows.iter().all(|row| row.window_linked));
        assert_eq!(rows[0].session_name, "alpha");
        assert_eq!(rows[1].session_name, "beta");
        assert!(rows.iter().all(|row| row.window_active));
        assert!(rows.iter().all(|row| row.pane_active));
    }

    #[test]
    fn a_new_window_argv_is_detached_and_reports_identity_before_any_focus() {
        let argv = new_window_args(&NewWindow {
            session_name: "work".to_string(),
            name: "sandbox".to_string(),
            working_dir: "/workspace".to_string(),
            env: Vec::new(),
            command: vec!["/usr/bin/bwrap".to_string(), "--".to_string()],
        })
        .expect("valid named session");
        assert_eq!(argv[0], "new-window");
        assert!(
            argv.contains(&"-d".to_string()),
            "focus must not move before verification: {argv:?}"
        );
        assert!(
            argv.contains(&"=work:".to_string()),
            "the Window is created in the exact named Session: {argv:?}"
        );
        assert!(argv.contains(&"#{pane_id}|#{window_id}|#{pane_pid}".to_string()));
        assert_eq!(argv.last().map(String::as_str), Some("/workspace"));
        // The command argv stays last and unmodified: nothing re-parses it.
        let full = new_window_command_args(&NewWindow {
            session_name: "work".to_string(),
            name: "sandbox".to_string(),
            working_dir: "/workspace".to_string(),
            env: Vec::new(),
            command: vec!["/usr/bin/bwrap".to_string(), "--".to_string()],
        })
        .expect("valid named session");
        assert_eq!(full.last().map(String::as_str), Some("--"));
        let command_at = full
            .iter()
            .position(|argument| argument == "/usr/bin/bwrap")
            .expect("the launcher argv is present");
        assert!(command_at > full.iter().position(|argument| argument == "-c").unwrap());
    }

    #[test]
    fn pane_rows_tolerate_a_delimiter_in_the_window_name() {
        // window_name is last and the split is capped, so a `|` in it stays in
        // the name rather than shifting the fields before it.
        let row = pane_summary_from_line(
            "$0|@0|0|%0|0|123|/dev/ttys001|0|1|1|bash|a|b|c",
            &names(&[("$0", "s")]),
        )
        .expect("a well-formed row");
        assert_eq!(row.window_name, "a|b|c");
        assert_eq!(row.pane_current_command.as_deref(), Some("bash"));
        assert_eq!(row.pane_pid, Some(123));
    }

    #[test]
    fn pane_rows_survive_a_missing_root_pid_and_tty() {
        let row = pane_summary_from_line("$0|@0|0|%0|0|||0|1|1|bash|shell", &names(&[("$0", "s")]))
            .expect("a pane without a live root is still a pane");
        assert_eq!(row.pane_pid, None);
        assert_eq!(row.pane_tty, None);
    }

    #[test]
    fn pane_rows_fall_back_to_the_session_id_when_the_name_query_raced() {
        let row = pane_summary_from_line(
            "$7|@0|0|%0|0|1|/dev/pts/1|0|0|1|bash|shell",
            &HashMap::new(),
        )
        .expect("the pane row is still usable");
        assert_eq!(row.session_id, "$7");
        assert_eq!(row.session_name, "$7");
    }

    #[test]
    fn set_environment_argv_splits_name_from_value() {
        // The two halves of #980 in one assertion: no `-e`, and `name`/`value`
        // as two entries rather than one joined `KEY=VALUE`.
        let argv = set_environment_args("sess", "KEY", "value").unwrap();
        assert_eq!(
            as_strs(&argv),
            ["set-environment", "-t", "=sess", "KEY", "value"]
        );
        assert!(
            !as_strs(&argv).contains(&"-e"),
            "`-e` is new-session's flag; set-environment refuses it: {argv:?}"
        );
        assert_eq!(argv.len(), 5, "arity is part of the grammar: {argv:?}");
        assert_ne!(
            argv[3], "KEY=value",
            "name and value must be two entries, not one joined KEY=VALUE: {argv:?}"
        );
    }

    #[test]
    fn set_environment_argv_keeps_a_value_intact() {
        // A value containing `=`, spaces and quotes is one argv entry. This is
        // what "passed as a separate argv value" means, and the `=` is the sharp
        // case: a joined `KEY=VALUE` would split it here rather than at tmux.
        for value in ["k=v=w", "a b  c", r#"he said "hi""#, "", "v "] {
            let argv = set_environment_args("sess", "KEY", value).unwrap();
            assert_eq!(argv[4], value, "the value must arrive unchanged: {argv:?}");
            assert_eq!(
                argv[3], "KEY",
                "the name must not absorb the value: {argv:?}"
            );
        }
    }

    #[test]
    fn show_environment_argv_names_the_session_and_the_variable() {
        // Without `-t`, tmux resolves a session of its own choosing (measured on
        // 3.6b), so an answer can come from a session the caller never named.
        let argv = show_environment_args("sess", "KEY").unwrap();
        assert_eq!(as_strs(&argv), ["show-environment", "-t", "=sess", "KEY"]);
        assert!(
            as_strs(&argv).contains(&"-t"),
            "the target is what binds the answer to the session asked about: {argv:?}"
        );
        assert_eq!(argv.len(), 4, "arity is part of the grammar: {argv:?}");
    }

    #[test]
    fn unset_environment_argv_carries_the_unset_flag_and_the_session() {
        let argv = unset_environment_args("sess", "KEY").unwrap();
        assert_eq!(
            as_strs(&argv),
            ["set-environment", "-u", "-t", "=sess", "KEY"]
        );
        assert!(
            as_strs(&argv).contains(&"-u"),
            "`-u` is what makes this a removal rather than a set: {argv:?}"
        );
        assert_eq!(argv.len(), 5, "arity is part of the grammar: {argv:?}");
        assert!(
            !as_strs(&argv).contains(&"-e"),
            "`-e` is new-session's flag; set-environment refuses it: {argv:?}"
        );
    }

    #[test]
    fn default_shell_argv_reads_the_global_value() {
        // The adapter launches the shell tmux itself would, so it asks tmux
        // rather than reading the Agent process's SHELL.
        let argv = default_shell_args();
        assert_eq!(argv, ["show-options", "-gv", "default-shell"]);
    }

    #[test]
    fn value_from_line_splits_on_the_first_equals_only() {
        assert_eq!(value_from_line("K=v").as_deref(), Some("v"));
        assert_eq!(value_from_line("K=v=w").as_deref(), Some("v=w"));
        assert_eq!(value_from_line("K=").as_deref(), Some(""));
        assert_eq!(value_from_line("K= v ").as_deref(), Some(" v "));
        // A line with no `=` is not a value; the caller turns this into an error
        // rather than into an empty answer.
        assert_eq!(value_from_line("K"), None);
    }

    #[test]
    fn unknown_variable_is_recognized_as_the_unset_answer() {
        // The two non-zero answers tmux gives, as measured on 3.6b. Only the
        // first means "the session does not hold it"; the second must stay an
        // error, or a mistyped session name would read back as "unset".
        assert!("\nunknown variable: NESSION_MISSING\n".contains(UNKNOWN_VARIABLE));
        assert!(!"\nno such session: nope\n".contains(UNKNOWN_VARIABLE));
        assert!(!"\nno server running on /tmp/x/tmux.sock\n".contains(UNKNOWN_VARIABLE));
    }

    #[test]
    fn new_keeps_the_cmd_it_was_given() {
        // The constructor step 6 will use to hand the owner a substituted
        // `TmuxCmd`; without this the seam would exist but not bind.
        let dir = tempfile::tempdir().expect("tempdir");
        let socket = dir.path().join("probe.sock");
        let ops = TmuxOps::new(TmuxCommand::new("/nonexistent/fake-tmux", socket.clone()));
        assert_eq!(ops.command.socket_path(), socket.as_path());
        assert_eq!(ops.command.bin(), "/nonexistent/fake-tmux");
    }

    // ── the dependency, and the failure arms it makes reachable ──────────────

    #[tokio::test]
    async fn a_missing_binary_is_a_spawn_failure_not_a_silent_answer() {
        // The arm with no exit status to report: the binary does not exist, so
        // no process is ever spawned. It is a different failure from tmux
        // answering non-zero, and the message has to say which — a caller that
        // sees only "set-environment failed" cannot tell a refused flag from a
        // missing tmux.
        //
        // Covered through the owner's own addressing rather than through
        // `cmd::global()`: a test that reached the real binary here would not
        // reach this arm at all.
        let dir = tempfile::tempdir().expect("tempdir");
        let ops = TmuxOps::new(TmuxCommand::new(
            "/nonexistent/fake-tmux",
            dir.path().join("tmux.sock"),
        ));

        let set = format!(
            "{:#}",
            ops.set_environment("sess", "NESSION_TEST_SPAWN", "v")
                .await
                .expect_err("there is no binary to spawn")
        );
        assert!(
            set.contains("failed to spawn tmux set-environment"),
            "the failure must say the process never started: {set}"
        );
        assert!(
            set.contains("NESSION_TEST_SPAWN") && set.contains("sess"),
            "and it must name the variable and the session it was for: {set}"
        );

        let show = format!(
            "{:#}",
            ops.show_environment("sess", "NESSION_TEST_SPAWN")
                .await
                .expect_err("there is no binary to spawn")
        );
        assert!(
            show.contains("failed to spawn tmux show-environment"),
            "the query must fail the same way rather than answer `None`: {show}"
        );
        assert!(
            show.contains("NESSION_TEST_SPAWN") && show.contains("sess"),
            "and it must name the variable and the session it was asked about: {show}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn show_environment_refuses_an_answer_that_is_not_a_value() {
        // tmux exited 0 and printed something that is not the one `NAME=VALUE`
        // line it documents. `Ok(None)` here would say "the session does not
        // hold it", which is the answer a *successful* query gives — and the
        // caller cannot tell the two apart afterwards. The fake is what makes
        // the arm reachable: real tmux does not answer this way.
        let dir = tempfile::tempdir().expect("tempdir");
        let fake = crate::testing::FakeTmux::new(dir.path(), "printf 'not a value\\n'");

        let err = format!(
            "{:#}",
            TmuxOps::new(fake.command())
                .show_environment("sess", "NESSION_TEST_MALFORMED")
                .await
                .expect_err("a line with no `=` is not a value")
        );
        assert!(
            err.contains("printed no NAME=VALUE line"),
            "the failure must say what tmux answered instead: {err}"
        );
        assert!(
            err.contains("NESSION_TEST_MALFORMED") && err.contains("sess"),
            "and it must name the variable and the session it asked about: {err}"
        );
        assert_eq!(
            fake.calls(),
            vec![vec![
                "show-environment",
                "-t",
                "=sess",
                "NESSION_TEST_MALFORMED"
            ]],
            "the query must be the owner's grammar, run against the injected binary"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn environment_reads_every_session_variable_and_skips_removal_markers() {
        let dir = tempfile::tempdir().expect("tempdir");
        let fake =
            crate::testing::FakeTmux::new(dir.path(), "printf 'A=1\\nB=two=2\\n-REMOVED\\n'");
        let environment = TmuxOps::new(fake.command())
            .environment("sess")
            .await
            .expect("a successful query answers every line");
        assert_eq!(
            environment,
            vec![
                ("A".to_string(), "1".to_string()),
                ("B".to_string(), "two=2".to_string()),
            ],
            "a value may contain `=` and a removal marker is not a variable"
        );
        assert_eq!(
            fake.calls(),
            vec![vec!["show-environment", "-t", "=sess"]],
            "the query must be bound to the exact session"
        );
    }

    // ── the window-size query ────────────────────────────────────────────────

    #[test]
    fn capture_pane_argv_joins_wrapped_lines() {
        // The behaviour this pins is in
        // `tests/integration/tmux.rs::capture_pane_returns_a_wrapped_line_whole`;
        // this is the cheap half — the flag is still on the vector. A capture
        // without `-J` emits one line **per grid row**, so a line the pane
        // wrapped at 80 arrives as two and nothing downstream can rejoin them,
        // because to a terminal that break is a real newline.
        let argv = capture_pane_args("sess", "-5000").unwrap();
        assert_eq!(
            as_strs(&argv),
            [
                "capture-pane",
                "-t",
                "=sess:",
                "-p",
                "-S",
                "-5000",
                "-E",
                "-",
                "-e",
                "-J",
            ]
        );
        assert!(
            as_strs(&argv).contains(&"-J"),
            "without -J the capture carries the pane's wrapping, not the \
             session's lines: {argv:?}"
        );
        assert!(
            as_strs(&argv).contains(&"-e"),
            "and it still has to carry the escapes, or every colour is lost"
        );
    }

    #[test]
    fn window_size_argv_prints_the_target_and_both_dimensions() {
        // Each assertion is the one that goes red under a specific edit:
        //   - drop `-p`            → the first (the full vector) fails
        //   - drop `-t`            → the first, and `names the target` below
        //   - swap `-p`/`-t`       → the first (the order is asserted)
        //   - ask only one dimension → `asks for both dimensions` fails
        let argv = window_size_args("sess").unwrap();
        assert_eq!(
            as_strs(&argv),
            [
                "display-message",
                "-p",
                "-t",
                "=sess:",
                "#{window_width} #{window_height}"
            ]
        );
        assert!(
            as_strs(&argv).contains(&"-p"),
            "without -p tmux writes into a status line instead of stdout: {argv:?}"
        );
        assert!(
            as_strs(&argv).contains(&"-t"),
            "without -t tmux resolves a target of its own choosing, so the answer \
             can come from a session nobody asked about: {argv:?}"
        );
        let format = &argv[4];
        assert!(
            format.contains("#{window_width}") && format.contains("#{window_height}"),
            "one query answers both dimensions, or a resize between two queries \
             reports a size that never existed: {format:?}"
        );
        assert_eq!(argv.len(), 5, "arity is part of the grammar: {argv:?}");
    }

    #[test]
    fn pane_mode_args_ask_for_every_flag_in_the_structs_order() {
        let argv = pane_mode_args("sess").unwrap();
        assert_eq!(argv[0], "display-message");
        assert_eq!(
            as_strs(&argv),
            ["display-message", "-p", "-t", "=sess:", PANE_MODE_FORMAT],
            "`-p` and `-t` are load-bearing for the reasons window_size_args gives"
        );
        // The order the parse reads in is the order the format asks in, and
        // inserting a field is the mutation this pins: a new flag added to one
        // side only would shift every field after it.
        for (i, name) in [
            "keypad_cursor_flag",
            "alternate_on",
            "origin_flag",
            "wrap_flag",
            "cursor_flag",
            "insert_flag",
            "mouse_standard_flag",
            "mouse_button_flag",
            "mouse_all_flag",
            "mouse_sgr_flag",
            "mouse_utf8_flag",
            "keypad_flag",
        ]
        .iter()
        .enumerate()
        {
            let field = PANE_MODE_FORMAT.split_whitespace().nth(i);
            assert_eq!(
                field,
                Some(format!("#{{{name}}}").as_str()),
                "field {i} of the format is not {name}: {PANE_MODE_FORMAT:?}"
            );
        }
        assert_eq!(pane_mode_field_count(), 12);
    }

    #[test]
    fn pane_mode_flags_reads_the_line_tmux_prints() {
        let all_on = pane_mode_flags_from_line("1 1 1 1 1 1 1 1 1 1 1 1").unwrap();
        assert_eq!(
            all_on,
            PaneModeFlags {
                keypad_cursor: true,
                alternate: true,
                origin: true,
                wrap: true,
                cursor_visible: true,
                insert: true,
                mouse_standard: true,
                mouse_button: true,
                mouse_all: true,
                mouse_sgr: true,
                mouse_utf8: true,
                keypad: true,
            }
        );
        let all_off = pane_mode_flags_from_line("0 0 0 0 0 0 0 0 0 0 0 0").unwrap();
        assert_eq!(all_off, PaneModeFlags::default());
    }

    #[test]
    fn pane_mode_flags_refuses_a_short_or_unreadable_answer() {
        // The mutation this exists for: reading a short line as "those modes are
        // off". tmux prints an **empty line and exits 0** for a target that does
        // not exist (measured on 3.6b, see `window_size`), so a short answer is
        // tmux failing to answer — and treating it as all-off would restore
        // nothing while looking exactly like a success.
        for line in [
            "",
            "0 0 0",
            "1 1 1 1 1 1 1 1 1 1 1 1 1",
            "0 0 0 0 0 0 0 0 0 0 0",
        ] {
            assert!(
                pane_mode_flags_from_line(line).is_err(),
                "{line:?} is not an answer to a twelve-flag query"
            );
        }
        assert!(
            pane_mode_flags_from_line("0 0 0 0 0 0 0 0 0 0 0 2").is_err(),
            "a flag tmux does not produce is not one to act on"
        );
    }

    #[test]
    fn pane_cursor_args_ask_for_both_zero_based_coordinates() {
        let argv = pane_cursor_args("sess").unwrap();
        assert_eq!(
            as_strs(&argv),
            ["display-message", "-p", "-t", "=sess:", PANE_CURSOR_FORMAT],
            "`-p` and `-t` are load-bearing for the reasons window_size_args gives"
        );
        assert_eq!(
            PANE_CURSOR_FORMAT, "#{cursor_x} #{cursor_y} #{pane_height}",
            "one query, or a cursor moving between two reads reports a position \
             that never existed; the height is what turns the row into a \
             distance from the text"
        );
    }

    #[test]
    fn pane_cursor_reads_the_line_tmux_prints() {
        // Zero-based, whitespace-separated and newline-terminated. 0 0 is a
        // real answer (the home position), which is why the parse cannot use
        // the empty line as "not answered" — that is what the field count and
        // the integer parse are for.
        assert_eq!(pane_cursor_from_line("0 0 24").ok(), Some((0, 0, 24)));
        assert_eq!(pane_cursor_from_line("11 14 60").ok(), Some((11, 14, 60)));
        assert_eq!(
            pane_cursor_from_line(" 11   14  60 \n").ok(),
            Some((11, 14, 60))
        );
    }

    #[test]
    fn pane_cursor_refuses_to_invent_a_position() {
        for line in [
            "",
            "11",
            "11 14",
            "11 14 0 0",
            "x 14 24",
            "11 y 24",
            "11 14 z",
            "-1 14 24",
            "11 -1 24",
            "11 14 -1",
        ] {
            assert!(
                pane_cursor_from_line(line).is_err(),
                "{line:?} is not a cursor + height answer"
            );
        }
    }

    #[test]
    fn pane_observation_asks_for_identity_grid_cursor_and_screen_in_one_line() {
        let argv = pane_observation_args("sess").unwrap();
        assert_eq!(
            as_strs(&argv),
            [
                "display-message",
                "-p",
                "-t",
                "=sess:",
                PANE_OBSERVATION_FORMAT
            ],
            "`-p` and `-t` are load-bearing for the reasons window_size_args gives"
        );
        // One expansion, or a resize between two reads describes a screen that
        // never existed. The order is the parse's order.
        for (i, name) in [
            "pane_id",
            "pane_width",
            "pane_height",
            "cursor_x",
            "cursor_y",
            "alternate_on",
            "history_size",
        ]
        .iter()
        .enumerate()
        {
            assert_eq!(
                PANE_OBSERVATION_FORMAT.split_whitespace().nth(i),
                Some(format!("#{{{name}}}").as_str()),
                "field {i} of the format is not {name}: {PANE_OBSERVATION_FORMAT:?}"
            );
        }
        assert_eq!(argv.len(), 5, "arity is part of the grammar: {argv:?}");
    }

    #[test]
    fn pane_observation_reads_the_line_tmux_prints() {
        let observed = pane_observation_from_line("%3 120 40 7 12 0 250").unwrap();
        assert_eq!(
            observed,
            PaneObservation {
                pane_id: "%3".to_string(),
                pane_width: 120,
                pane_height: 40,
                cursor_x: 7,
                cursor_y: 12,
                alternate_on: false,
                history_size: 250,
            }
        );
        let alternate = pane_observation_from_line(" %9 80 24 0 0 1 0 \n").unwrap();
        assert!(alternate.alternate_on);
        assert_eq!(alternate.history_size, 0);
    }

    #[test]
    fn pane_observation_refuses_to_invent_a_screen() {
        // A short line is tmux failing to answer (empty line, exit 0 for an
        // unknown target), not a pane at 0×0 with no scrollback. Every arm
        // here would otherwise let the capture describe bytes it never read.
        for line in [
            "",
            "%3 120 40 7 12 0",
            "%3 120 40 7 12 0 250 1",
            "%3 120 x 7 12 0 250",
            "%3 120 40 7 12 2 250",
            "%3 120 40 7 12 0 z",
        ] {
            assert!(
                pane_observation_from_line(line).is_err(),
                "{line:?} is not a pane observation"
            );
        }
    }

    #[test]
    fn capture_pane_styled_keeps_physical_rows_and_attributes() {
        let argv = capture_pane_styled_args("sess", "-40").unwrap();
        assert_eq!(
            as_strs(&argv),
            [
                "capture-pane",
                "-t",
                "=sess:",
                "-p",
                "-S",
                "-40",
                "-E",
                "-",
                "-e"
            ]
        );
        assert!(
            as_strs(&argv).contains(&"-e"),
            "without -e the renderer cannot see attributes: {argv:?}"
        );
        assert!(
            as_strs(&argv).contains(&"-S") && as_strs(&argv).contains(&"-40"),
            "the history bound is one entry, so the sign cannot be dropped: {argv:?}"
        );
        // The mutation this pins: reusing the replay capture's `-J`. It joins
        // wrapped rows, and a row-addressed snapshot's cursor coordinates
        // would then point at rows that no longer exist.
        assert!(
            !as_strs(&argv).contains(&"-J"),
            "a Snapshot capture is addressed by physical row: {argv:?}"
        );
        assert_eq!(argv.len(), 9, "arity is part of the grammar: {argv:?}");
    }

    #[test]
    fn size_from_line_reads_the_two_numbers_tmux_prints() {
        // Whitespace-separated, because that is tmux's word: it prints the two
        // numbers and a newline. A `split(' ')` instead would go red on the
        // leading/trailing-space case below.
        assert_eq!(size_from_line("200 60").ok(), Some((200, 60)));
        assert_eq!(
            size_from_line(" 200   60 \n").ok(),
            Some((200, 60)),
            "tmux's output is whitespace-separated and newline-terminated"
        );
        assert_eq!(
            size_from_line("200 60 extra").ok(),
            Some((200, 60)),
            "the size is the first two fields; a third cannot appear in the format"
        );
    }

    #[test]
    fn size_from_line_refuses_to_invent_a_dimension() {
        // The mutation this pins: defaulting a missing or unparseable dimension.
        // `capture_scrollback`'s 80×24 belongs to `capture_scrollback`; an owner
        // that supplied defaults would give the `Required` caller a size it
        // could not tell from a real one.
        for (line, missing) in [
            ("200", "no height"),
            ("", "no width"),
            ("200 x", "height"),
            ("x 60", "width"),
        ] {
            let err = size_from_line(line)
                .expect_err(&format!("{line:?} is not a size"))
                .to_string();
            assert!(
                err.contains(missing),
                "the failure must say what was missing ({missing:?}): {err}"
            );
            assert!(
                err.contains(&format!("{line:?}")),
                "the failure must quote what tmux actually answered: {err}"
            );
        }
    }

    #[test]
    fn send_keys_argv_presses_enter_and_keeps_the_line_whole() {
        // Two edits redden this, and both are the mistakes the inline copies
        // could make: dropping `Enter` (the line is typed but never submitted)
        // and splitting `keys` into key names (a line with spaces becomes
        // several keystrokes).
        let argv = send_keys_args("sess", "export A='b c'").unwrap();
        assert_eq!(
            as_strs(&argv),
            ["send-keys", "-t", "=sess:", "export A='b c'", "Enter"]
        );
        assert_eq!(
            argv.last().map(String::as_str),
            Some("Enter"),
            "the operation is \"type this line AND submit it\": {argv:?}"
        );
        assert_eq!(
            argv[3], "export A='b c'",
            "the line is one argument, not a sequence of key names: {argv:?}"
        );
        assert_eq!(argv.len(), 5, "arity is part of the grammar: {argv:?}");
    }

    #[tokio::test]
    async fn a_socket_with_no_server_fails_with_tmux_own_words() {
        // The non-zero-exit arm, for both operations, without a fake tmux: a
        // real tmux binary and a socket no server has ever bound. tmux answers
        // "error connecting to <path>" on stderr and exits 1.
        //
        // The mutation this pins is the one #980 was: swallowing the status.
        // Returning `Ok` where the status is non-zero reddens the `expect_err`
        // below (run: the send-keys half of the pair fails), and dropping
        // tmux's stderr from the message reddens the first assertion — a
        // `Required` caller that cannot see either is the failure mode #991
        // exists for.
        let dir = tempfile::tempdir().expect("tempdir");
        let socket = dir.path().join("tmux.sock");
        assert!(dir.path().join("tmux.sock").to_string_lossy().len() < 103);
        let ops = TmuxOps::new(TmuxCommand::new("tmux", socket.clone()));
        let socket_text = socket.to_string_lossy().into_owned();

        let errors = [
            ops.window_size("sess").await.expect_err("no server to ask"),
            ops.send_keys("sess", "echo hi")
                .await
                .expect_err("no server to type into"),
        ];
        for err in errors {
            let message = format!("{err:#}");
            assert!(
                message.contains("error connecting to"),
                "the failure must carry tmux's own stderr: {message}"
            );
            assert!(
                message.contains(&socket_text),
                "and it must name the socket tmux could not reach: {message}"
            );
        }
    }

    /// The listing is one line per client and the pid is what identifies ours.
    /// Both halves matter: reading the wrong field finds nothing, and "found
    /// nothing" is indistinguishable from "the client is already gone" — the
    /// two outcomes the operation exists to tell apart.
    #[test]
    fn the_client_with_our_pid_is_the_one_that_is_found() {
        let listing = b"111 client-111\n222 client-222\n333 client-333\n";
        assert_eq!(
            client_name_for_pid_in(listing, 222).as_deref(),
            Some("client-222"),
            "the pid selects the line, not the position in the listing"
        );
    }

    #[test]
    fn a_listing_without_our_pid_finds_nothing() {
        let listing = b"111 client-111\n222 client-222\n";
        assert_eq!(client_name_for_pid_in(listing, 999), None);
    }

    #[test]
    fn an_empty_listing_finds_nothing() {
        // What a server with no clients prints, and what the fake prints when
        // the attach never recorded a pid.
        assert_eq!(client_name_for_pid_in(b"", 1), None);
    }

    #[test]
    fn a_line_that_is_not_a_pid_is_skipped_rather_than_matched() {
        // tmux's own diagnostics can land on stdout; a line whose first field
        // is not a number must not be mistaken for a client.
        let listing = b"not-a-pid client-x\n42 client-42\n";
        assert_eq!(
            client_name_for_pid_in(listing, 42).as_deref(),
            Some("client-42"),
            "the unparsable line is skipped, and the real one after it is found"
        );
    }

    /// A required `resize-window` failure keeps tmux's own words.
    ///
    /// Moved here from `util.rs` when the attach-time resize stopped going
    /// through a caller-supplied argument vector (#991's non-goal): the claim
    /// is about the *operation*, so it belongs with the operation rather than
    /// with a helper that no longer exists.
    ///
    /// Its one caller propagates with `?` — a control-mode attach is abandoned
    /// when its pre-attach resize fails — so the class is `Required`, and
    /// #991's third error criterion is that a required failure carries tmux's
    /// context. Before step 7 the call was `.status()` with
    /// `stderr(Stdio::null())`, so "the session is gone", "tmux refused the
    /// size" and "the binary is broken" all reached the caller as
    /// `exited with status: 1`.
    ///
    /// Reddens on: dropping the stderr pipe (the marker assertion matches
    /// nothing), dropping the status from the message, or dropping the command.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_required_resize_failure_carries_what_tmux_said() {
        let dir = tempfile::tempdir().expect("tempdir");
        let fake = crate::testing::FakeTmux::new(
            dir.path(),
            "case \"$1\" in resize-window) echo 'no such session: nession-fake-sess' >&2; exit 1;; \
             *) exit 0;; esac",
        );
        let ops = TmuxOps::new(fake.command());

        let err = ops
            .resize_window("nession-fake-sess", 80, 24)
            .await
            .expect_err("the injected binary refuses every resize-window");
        let message = format!("{err:#}");
        assert!(
            message.contains("no such session: nession-fake-sess"),
            "the failure must carry tmux's own stderr: {message}"
        );
        assert!(
            message.contains("exit status"),
            "and its exit status: {message}"
        );
        assert!(
            message.contains("resize-window"),
            "and the command it was running: {message}"
        );
        assert_eq!(
            fake.calls(),
            vec![vec![
                "resize-window",
                "-t",
                "=nession-fake-sess:",
                "-x",
                "80",
                "-y",
                "24"
            ]],
            "the target and both dimensions come from the owner's one vector"
        );
    }

    #[tokio::test]
    async fn an_operation_times_out_on_its_budget() {
        // A fake tmux whose one behaviour is to sleep: the timeout is the whole
        // budget, and a 100ms budget against a 30s sleep must fail long before
        // either ends.
        let dir = tempfile::tempdir().expect("tempdir");
        let fake = crate::testing::FakeTmux::new(dir.path(), "sleep 30");
        let ops = TmuxOps::new(fake.command()).with_timeouts(
            Duration::from_millis(100),
            Duration::from_millis(100),
            Duration::from_millis(100),
        );
        let start = std::time::Instant::now();
        let res = ops.list_sessions().await;
        assert!(res.is_err(), "expected timeout error, got {res:?}");
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[tokio::test]
    async fn an_idle_server_is_an_empty_session_list_not_an_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let fake = crate::testing::FakeTmux::new(
            dir.path(),
            "case \"$1\" in list-sessions) \
             echo 'no server running on /tmp/x/tmux.sock' >&2; exit 1;; \
             *) exit 0;; esac",
        );
        let ops = TmuxOps::new(fake.command());
        let sessions = ops
            .list_sessions()
            .await
            .expect("an idle server is an empty list, not a failure");
        assert!(sessions.is_empty());
    }

    #[tokio::test]
    async fn a_failed_list_sessions_is_an_error_not_an_empty_session_list() {
        // #2804: a real non-zero exit ("lost server", permission denied, …)
        // must stay distinguishable from the idle-server empty answer; the
        // watcher treats an observed empty list as proof of deletion.
        let dir = tempfile::tempdir().expect("tempdir");
        let fake = crate::testing::FakeTmux::new(
            dir.path(),
            "case \"$1\" in list-sessions) echo 'lost server' >&2; exit 1;; \
             *) exit 0;; esac",
        );
        let ops = TmuxOps::new(fake.command());
        let err = ops
            .list_sessions()
            .await
            .expect_err("a real enumeration failure must not become an empty session list");
        let message = format!("{err:#}");
        assert!(
            message.contains("lost server"),
            "the failure must carry tmux's own stderr: {message}"
        );
    }

    #[test]
    fn missing_socket_file_counts_as_no_sessions() {
        // The exact wording tmux 3.6b emits for a socket path that does not
        // exist yet — the normal state of a server that has created no session.
        assert!(is_no_sessions_stderr(
            "error connecting to /tmp/nession-501/tmux.sock (No such file or directory)"
        ));
    }

    #[test]
    fn stopped_server_counts_as_no_sessions() {
        assert!(is_no_sessions_stderr(
            "no server running on /tmp/nession-501/tmux.sock"
        ));
    }

    #[test]
    fn real_failures_are_not_treated_as_no_sessions() {
        // A permission problem or an over-long path must still warn — silencing
        // those would hide the failures the socket work is meant to surface.
        assert!(!is_no_sessions_stderr(
            "error connecting to /tmp/nession-501/tmux.sock (Permission denied)"
        ));
        assert!(!is_no_sessions_stderr(
            "error connecting to /tmp/x/tmux.sock (File name too long)"
        ));
        assert!(!is_no_sessions_stderr("lost server"));
    }

    #[test]
    fn parses_a_session_row_including_the_foreground_command() {
        let info = session_summary_from_line("work||||1700000000|2|1|120|40|/repo|claude")
            .expect("row parses");
        assert_eq!(info.name, "work");
        assert_eq!(info.created_at, 1_700_000_000);
        assert_eq!(info.window_count, 2);
        assert_eq!(info.attached_clients, 1);
        assert_eq!(info.width, 120);
        assert_eq!(info.height, 40);
        assert_eq!(info.foreground_command.as_deref(), Some("claude"));
        assert_eq!(info.instance_id, None);
    }

    #[test]
    fn parses_the_owned_instance_id_beside_the_name() {
        let info = session_summary_from_line(
            "work|3f7c0f6e-0d1c-4d5e-9a7b-2c1f0e9d8a6b|||1700000000|1|0|80|24|/repo|claude",
        )
        .expect("row parses");
        assert_eq!(
            info.instance_id.as_deref(),
            Some("3f7c0f6e-0d1c-4d5e-9a7b-2c1f0e9d8a6b")
        );
    }

    #[test]
    fn parses_a_declared_parent_beside_the_instance_identity() {
        let info = session_summary_from_line(
            "child|3f7c0f6e-0d1c-4d5e-9a7b-2c1f0e9d8a6b|agent-a:parent|aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee|1700000000|1|0|80|24|/repo|bash",
        )
        .expect("row parses");
        assert_eq!(info.parent_session_id.as_deref(), Some("agent-a:parent"));
        assert_eq!(
            info.parent_session_instance_id.as_deref(),
            Some("aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee")
        );
    }

    #[test]
    fn keeps_a_pipe_inside_the_foreground_command() {
        // The command is the last field, so a delimiter inside it must survive
        // instead of shifting every row into the "unparseable" branch.
        let info = session_summary_from_line("work||||1700000000|1|0|80|24|/repo|we|ird")
            .expect("row parses");
        assert_eq!(info.foreground_command.as_deref(), Some("we|ird"));
    }

    #[test]
    fn reports_an_absent_foreground_command_as_none() {
        let info =
            session_summary_from_line("work||||1700000000|1|0|80|24|/repo|").expect("row parses");
        assert_eq!(info.foreground_command, None);
    }

    #[test]
    fn rejects_rows_with_too_few_fields() {
        assert!(session_summary_from_line("work||||1700000000|1|0|80|24").is_none());
    }

    #[test]
    fn rejects_rows_with_unparseable_numbers() {
        assert!(session_summary_from_line("work||||not-a-number|1|0|80|24|/repo|claude").is_none());
    }

    #[test]
    fn remove_environment_argv_uses_r_flag_and_session() {
        assert_eq!(
            as_strs(&remove_environment_args("work", "NESSION_MCP_TOKEN").unwrap()),
            ["set-environment", "-r", "-t", "=work", "NESSION_MCP_TOKEN"]
        );
    }

    #[test]
    fn build_masked_launch_command_wraps_with_env_u() {
        let cmd = vec!["/bin/zsh".to_string(), "-l".to_string()];
        let masks = vec!["NESSION_MCP_TOKEN".to_string(), "STALE_VAR".to_string()];
        assert_eq!(
            build_masked_launch_command(&cmd, &masks),
            vec![
                "/usr/bin/env",
                "-u",
                "NESSION_MCP_TOKEN",
                "-u",
                "STALE_VAR",
                "/bin/zsh",
                "-l"
            ]
        );
        // Empty command or empty masks stays unchanged.
        assert!(build_masked_launch_command(&[], &masks).is_empty());
        assert_eq!(build_masked_launch_command(&cmd, &[]), cmd);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn show_environment_treats_removal_marker_as_none() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("fake-tmux");
        std::fs::write(
            &bin,
            "#!/bin/sh\nprintf '%s\\n' '-NESSION_MCP_TOKEN'\nexit 0\n",
        )
        .unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let cmd = TmuxCommand::new(
            bin.to_string_lossy().into_owned(),
            dir.path().join("t.sock"),
        );
        let ops = TmuxOps::new(cmd);
        let value = ops
            .show_environment("work", "NESSION_MCP_TOKEN")
            .await
            .expect("removal marker is a valid absent answer, not a parse error");
        assert_eq!(value, None);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn new_session_with_required_prestart_never_falls_back_to_send_keys() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("invocations.log");
        let bin = dir.path().join("fake-tmux");
        std::fs::write(
            &bin,
            format!(
                "#!/bin/sh\necho \"$@\" >> \"{}\"\necho 'unknown flag -e' >&2\nexit 1\n",
                log.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let cmd = TmuxCommand::new(
            bin.to_string_lossy().into_owned(),
            dir.path().join("t.sock"),
        );
        let ops = TmuxOps::new(cmd);
        let err = ops
            .new_session_with_contract(
                &NewSession {
                    name: "strict-sess".to_string(),
                    working_dir: "/tmp".to_string(),
                    width: 80,
                    height: 24,
                    env: vec![("SECRET".to_string(), "value".to_string())],
                    command: vec!["/bin/sh".to_string()],
                },
                &NewSessionEnvContract {
                    env_remove: vec!["STALE".to_string()],
                    required_session_env_keys: vec!["SECRET".to_string()],
                    require_prestart_env: true,
                },
            )
            .await
            .expect_err("required pre-start failure must return Err");
        assert!(format!("{err:#}").contains("required pre-start environment"));
        let invocations = std::fs::read_to_string(&log).unwrap();
        assert_eq!(
            invocations.lines().count(),
            1,
            "must not retry without -e or call send-keys: {invocations}"
        );
        assert!(!invocations.contains("send-keys"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn new_session_legacy_fallback_refuses_retry_when_session_already_exists() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("invocations.log");
        let bin = dir.path().join("fake-tmux");
        std::fs::write(
            &bin,
            format!(
                "#!/bin/sh\n\
                 echo \"$@\" >> \"{log}\"\n\
                 case \"$*\" in\n\
                   *list-sessions*)\n\
                     printf 'dup-sess||||1700000000|1|0|80|24|/tmp|sh\\n'\n\
                     exit 0 ;;\n\
                   *)\n\
                     echo 'ambiguous failure' >&2\n\
                     exit 1 ;;\n\
                 esac\n",
                log = log.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let cmd = TmuxCommand::new(
            bin.to_string_lossy().into_owned(),
            dir.path().join("t.sock"),
        );
        let ops = TmuxOps::new(cmd);
        let err = ops
            .new_session(&NewSession {
                name: "dup-sess".to_string(),
                working_dir: "/tmp".to_string(),
                width: 80,
                height: 24,
                env: vec![("K".to_string(), "V".to_string())],
                command: Vec::new(),
            })
            .await
            .expect_err("must refuse retry when session exists after stage1");
        assert!(format!("{err:#}").contains("refusing retry"));
        let invocations = std::fs::read_to_string(&log).unwrap();
        assert!(!invocations.contains("send-keys"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn new_session_required_future_pane_key_failure_fails_create() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("fake-tmux");
        std::fs::write(
            &bin,
            "#!/bin/sh\n\
             case \"$*\" in\n\
               *new-session*) exit 0 ;;\n\
               *set-environment*REQUIRED_KEY*) echo 'denied' >&2; exit 1 ;;\n\
               *set-environment*) exit 0 ;;\n\
             esac\n\
             exit 0\n",
        )
        .unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let cmd = TmuxCommand::new(
            bin.to_string_lossy().into_owned(),
            dir.path().join("t.sock"),
        );
        let ops = TmuxOps::new(cmd);
        let err = ops
            .new_session_with_contract(
                &NewSession {
                    name: "req-fail".to_string(),
                    working_dir: "/tmp".to_string(),
                    width: 80,
                    height: 24,
                    env: vec![("REQUIRED_KEY".to_string(), "1".to_string())],
                    command: Vec::new(),
                },
                &NewSessionEnvContract {
                    env_remove: Vec::new(),
                    required_session_env_keys: vec!["REQUIRED_KEY".to_string()],
                    require_prestart_env: true,
                },
            )
            .await
            .expect_err("required future-pane replay failure must return Err");
        assert!(format!("{err:#}").contains("required future-pane env propagation"));
    }

    #[test]
    fn exact_target_helpers_separate_target_session_target_window_and_native_ids() {
        // SC-01 (#5671): `target-session` commands format named Sessions as
        // `=<session>` and keep `$N` intact, while rejecting empty/NUL/@N/%N.
        assert_eq!(exact_session_target("agy").unwrap(), "=agy");
        assert_eq!(exact_session_target("agy-5658").unwrap(), "=agy-5658");
        assert_eq!(exact_session_target("$0").unwrap(), "$0");
        assert_eq!(exact_session_target("$42").unwrap(), "$42");
        assert!(exact_session_target("").is_err());
        assert!(exact_session_target("bad\0name").is_err());
        assert!(exact_session_target("@0").is_err());
        assert!(exact_session_target("%0").is_err());

        assert_eq!(
            as_strs(&set_environment_args("agy", "K", "V").unwrap()),
            ["set-environment", "-t", "=agy", "K", "V"]
        );
        assert_eq!(
            as_strs(&set_environment_args("$0", "K", "V").unwrap()),
            ["set-environment", "-t", "$0", "K", "V"]
        );
        assert_eq!(
            as_strs(&show_environment_args("agy", "K").unwrap()),
            ["show-environment", "-t", "=agy", "K"]
        );
        assert_eq!(
            as_strs(&show_environment_all_args("agy").unwrap()),
            ["show-environment", "-t", "=agy"]
        );
        assert_eq!(
            as_strs(&unset_environment_args("agy", "K").unwrap()),
            ["set-environment", "-u", "-t", "=agy", "K"]
        );
        assert_eq!(
            as_strs(&remove_environment_args("agy", "K").unwrap()),
            ["set-environment", "-r", "-t", "=agy", "K"]
        );
        assert_eq!(
            as_strs(&kill_session_args("agy").unwrap()),
            ["kill-session", "-t", "=agy"]
        );
        assert!(kill_session_args("").is_err());

        // SC-01 (#5671): `target-window` / `target-pane` commands format named
        // Sessions as `=<session>:` and keep `$N`, `@N`, and `%N` intact.
        assert_eq!(exact_window_or_pane_target("agy").unwrap(), "=agy:");
        assert_eq!(exact_window_or_pane_target("$0").unwrap(), "$0");
        assert_eq!(exact_window_or_pane_target("@12").unwrap(), "@12");
        assert_eq!(exact_window_or_pane_target("%7").unwrap(), "%7");
        assert!(exact_window_or_pane_target("").is_err());
        assert!(exact_window_or_pane_target("bad\0name").is_err());

        assert_eq!(
            as_strs(&show_option_args("agy", "@nession_instance_id").unwrap()),
            ["show-options", "-v", "-t", "=agy:", "@nession_instance_id"]
        );
        assert_eq!(
            as_strs(&show_option_args("$0", "@nession_instance_id").unwrap()),
            ["show-options", "-v", "-t", "$0", "@nession_instance_id"]
        );
        assert_eq!(
            as_strs(&set_option_args("agy", "@nession_instance_id", "inst").unwrap()),
            ["set-option", "-t", "=agy:", "@nession_instance_id", "inst"]
        );
        assert_eq!(
            as_strs(&display_message_args("agy", "#{pane_current_path}").unwrap()),
            [
                "display-message",
                "-p",
                "-t",
                "=agy:",
                "-F",
                "#{pane_current_path}"
            ]
        );
        assert_eq!(
            as_strs(&display_message_args("%3", "#{pane_current_path}").unwrap()),
            [
                "display-message",
                "-p",
                "-t",
                "%3",
                "-F",
                "#{pane_current_path}"
            ]
        );
        assert_eq!(
            as_strs(&resize_window_args("agy", "120", "40").unwrap()),
            ["resize-window", "-t", "=agy:", "-x", "120", "-y", "40"]
        );
        assert_eq!(
            as_strs(&send_keys_args("agy", "echo ok").unwrap()),
            ["send-keys", "-t", "=agy:", "echo ok", "Enter"]
        );
        assert_eq!(
            as_strs(&send_literal_text_args("agy", "literal text").unwrap()),
            ["send-keys", "-l", "-t", "=agy:", "--", "literal text"]
        );
        assert_eq!(
            as_strs(&send_literal_enter_args("agy").unwrap()),
            ["send-keys", "-t", "=agy:", "Enter"]
        );
        assert_eq!(
            as_strs(&capture_pane_args("agy", "-50").unwrap()),
            [
                "capture-pane",
                "-t",
                "=agy:",
                "-p",
                "-S",
                "-50",
                "-E",
                "-",
                "-e",
                "-J"
            ]
        );
        assert_eq!(
            as_strs(&capture_pane_args("%2", "0").unwrap()),
            [
                "capture-pane",
                "-t",
                "%2",
                "-p",
                "-S",
                "0",
                "-E",
                "-",
                "-e",
                "-J"
            ]
        );
        assert_eq!(
            as_strs(&clear_history_args("agy").unwrap()),
            ["clear-history", "-t", "=agy:"]
        );

        let native_new_window = new_window_args(&NewWindow {
            session_name: "$0".to_string(),
            name: "runtime".to_string(),
            working_dir: "/tmp".to_string(),
            env: Vec::new(),
            command: Vec::new(),
        })
        .unwrap();
        assert!(
            native_new_window.contains(&"$0:".to_string()),
            "native $N new-window target keeps its trailing colon: {native_new_window:?}"
        );
        assert!(new_window_target("").is_err());
        assert!(new_window_target("@0").is_err());
        assert!(new_window_target("%0").is_err());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn fake_tmux_observes_exact_targets_for_session_and_native_operations() {
        let dir = tempfile::tempdir().expect("tempdir");
        let fake = crate::testing::FakeTmux::new(dir.path(), "exit 0");
        let ops = TmuxOps::new(fake.command());

        assert_eq!(
            ops.show_option("agy", "@nession_instance_id")
                .await
                .unwrap(),
            None
        );
        ops.set_option("agy", "@nession_instance_id", "inst-1")
            .await
            .unwrap();
        ops.display_message("agy", "#{session_name}").await.unwrap();
        ops.display_message("%4", "#{pane_current_path}")
            .await
            .unwrap();
        ops.clear_history("agy").await;
        ops.kill_session("agy").await.unwrap();
        ops.kill_session_id_observing("$9").await.unwrap();
        ops.select_window("@2").await.unwrap();
        ops.select_pane("%4").await.unwrap();
        ops.kill_window("@2").await.unwrap();

        // Native-only operations refuse display names before spawning.
        assert!(ops.kill_session_id_observing("agy").await.is_err());
        assert!(ops.select_window("agy").await.is_err());
        assert!(ops.select_pane("agy").await.is_err());
        assert!(ops.kill_window("agy").await.is_err());

        assert_eq!(
            fake.calls(),
            vec![
                vec!["show-options", "-v", "-t", "=agy:", "@nession_instance_id"],
                vec![
                    "set-option",
                    "-t",
                    "=agy:",
                    "@nession_instance_id",
                    "inst-1"
                ],
                vec![
                    "display-message",
                    "-p",
                    "-t",
                    "=agy:",
                    "-F",
                    "#{session_name}"
                ],
                vec![
                    "display-message",
                    "-p",
                    "-t",
                    "%4",
                    "-F",
                    "#{pane_current_path}"
                ],
                vec!["clear-history", "-t", "=agy:"],
                vec!["kill-session", "-t", "=agy"],
                vec!["kill-session", "-t", "$9"],
                vec!["select-window", "-t", "@2"],
                vec!["select-pane", "-t", "%4"],
                vec!["kill-window", "-t", "@2"],
            ]
        );
    }
}
