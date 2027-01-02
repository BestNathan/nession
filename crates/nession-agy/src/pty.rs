//! First-class interactive PTY adapter driver for Antigravity CLI (`agy`) (#5695).
//!
//! Launches managed interactive TUIs with `--no-server` (preventing shared
//! server hook env cross-talk) and inline `--settings` (preserving on-disk
//! `settings.json`). Classifies AGY `1.6.4` TUI screens fail-closed and confirms
//! delivery strictly via canonical `transcript.rs` readback and/or instance-fenced
//! hook `lastUserInput` correlation.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use nession_coding_agent::{
    normalize_pty_prompt_for_readback, CancelOutcome, ConversationRef, DeliveryGuarantee,
    EnterOutcome, ExitOutcome, GuardedRuntime, HistoryScope, InteractivePtyDriver, MessageBlock,
    MessageKind, NativePermissionResponseOutcome, NativePermissionSnapshot, PtyKeyProfile,
    PtyReadbackBaseline, PtyReadbackConfirmation, PtyReadbackVerifier, PtyScreenClassifier,
    PtyScreenState, PtyTransport, RecoveryHint, Refusal, RefusalDiagnostic,
    RuntimeControlTransport, SubmitOutcome,
};
use nession_protocol::contracts::coding_agent::{
    PermissionChoice, PermissionDecisionKind, SafeParameterEntry,
};
use nession_protocol::contracts::session::v1::{
    SessionInputAction, SessionInputDelivery, SessionInputKey,
};
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::binding::{read_hook_events_from_file, AgyHookEventKind};
use crate::history;
use crate::security::{is_full_conversation_id, redact_secrets};

/// Safe inline launch specification for a Nession-managed interactive `agy` TUI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgyPtyLaunchSpec;

impl AgyPtyLaunchSpec {
    /// Build `agy` argv guaranteeing `--no-server` (hook isolation) and inline
    /// `--settings` (`altScreenMode: "never"`) without mutating
    /// `~/.gemini/antigravity-cli/settings.json` and without auto-trusting
    /// arbitrary workspaces or skipping permission approvals.
    pub fn build_args(
        cwd: &Path,
        resume_conversation_id: Option<&str>,
    ) -> Result<Vec<String>, Refusal> {
        let _cwd_str = cwd.to_str().ok_or(Refusal::InvalidArgument)?;
        if !cwd.is_absolute() {
            return Err(Refusal::InvalidArgument);
        }
        let settings = json!({
            "altScreenMode": "never",
        });
        let mut args = vec![
            "--no-server".to_string(),
            "--settings".to_string(),
            settings.to_string(),
        ];
        if let Some(conv_id) = resume_conversation_id {
            if !is_full_conversation_id(conv_id) {
                return Err(Refusal::InvalidArgument);
            }
            args.push("--conversation".to_string());
            args.push(conv_id.to_string());
        }
        Ok(args)
    }
}

/// Fail-closed screen/composer classifier for `agy 1.6.4+` / `1.6.6` interactive TUIs.
///
/// Tracks ANSI SGR styling on the prompt line so muted/dim/bright-black placeholder
/// hints (for example `Auto mode: ...` rendered with SGR `90`, `2`, or `38;5;8`)
/// are distinguished from genuinely typed user text in default foreground styling.
pub struct AgyScreenClassifier;

impl PtyScreenClassifier for AgyScreenClassifier {
    fn classify(&self, captured_pane: &[u8]) -> PtyScreenState {
        let raw = String::from_utf8_lossy(captured_pane);
        let annotated_lines: Vec<AnnotatedLine> = raw
            .split('\n')
            .map(|line| {
                let cells = annotate_ansi_line(line.trim_end_matches('\r'));
                let plain = cells
                    .iter()
                    .map(|c| c.ch)
                    .collect::<String>()
                    .trim()
                    .to_string();
                AnnotatedLine { plain, cells }
            })
            .filter(|l| !l.plain.is_empty())
            .collect();
        if annotated_lines.is_empty() {
            return PtyScreenState::NotRecognized;
        }
        let lines: Vec<&str> = annotated_lines.iter().map(|l| l.plain.as_str()).collect();
        let joined = lines.join("\n");

        // 1. Unauthenticated welcome / sign-in menu (verified in agy 1.6.4 Exp B1).
        if joined.contains("currently not signed in")
            || joined.contains("Select login method:")
            || joined.contains("Sign in to")
        {
            return PtyScreenState::Waiting {
                reason: "startup_authentication".to_string(),
                recovery_hint: RecoveryHint::ResolveStartupPrompt,
            };
        }

        // 2. Workspace trust dialog.
        if (joined.contains("Do you trust")
            || joined.contains("trust this workspace")
            || joined.contains("Trust folder")
            || joined.contains("Trust this directory"))
            && (joined.contains("workspace")
                || joined.contains("directory")
                || joined.contains("folder")
                || joined.contains("Trust"))
        {
            return PtyScreenState::Waiting {
                reason: "startup_trust".to_string(),
                recovery_hint: RecoveryHint::ResolveStartupPrompt,
            };
        }

        // 3. Tool permission confirmation prompt.
        if joined.contains("[1] allow once")
            || (joined.contains("allow once") && joined.contains("deny"))
            || (joined.contains("Allow once") && joined.contains("Deny"))
            || joined.contains("(y/n)")
            || (joined.contains("Approve") && joined.contains("Deny"))
        {
            return PtyScreenState::Waiting {
                reason: "permission_required".to_string(),
                recovery_hint: RecoveryHint::ResolvePermission,
            };
        }

        // 4. Agent View overlay blocks direct single-chat composer input.
        if joined.contains("● server")
            || (joined.contains("Agent View") && joined.contains("Needs you"))
        {
            return PtyScreenState::Waiting {
                reason: "agent_view_overlay".to_string(),
                recovery_hint: RecoveryHint::None,
            };
        }

        // 5. Active busy / working turn indicators (refuse submit before send).
        let lower = joined.to_ascii_lowercase();
        if lower.contains("esc to cancel")
            || lower.contains("thinking...")
            || joined.contains("Thinking…")
            || (lines.iter().rev().take(6).any(|l| l.contains("Working"))
                && !lines
                    .iter()
                    .rev()
                    .take(3)
                    .any(|l| l.starts_with('❯') || l.starts_with('>')))
        {
            return PtyScreenState::Busy;
        }

        // 6. Inspect bottom lines for a clean vs dirty prompt line (`>` or `❯`).
        for line in annotated_lines.iter().rev().take(6) {
            if let Some(rest) = prompt_rest_cells(&line.cells) {
                if rest.is_empty() {
                    return PtyScreenState::Ready;
                }
                let rest_plain: String = rest.iter().map(|c| c.ch).collect();
                if !is_unsent_paste_placeholder(&rest_plain)
                    && (is_hint_styled_run(rest) || is_agy_placeholder(&rest_plain))
                {
                    return PtyScreenState::Ready;
                }
                return PtyScreenState::Dirty {
                    evidence: "unsubmitted_prompt_text".to_string(),
                };
            }
        }

        PtyScreenState::NotRecognized
    }
}

/// Typed, unambiguous permission choice bound to an exact PTY key sequence
/// (#5755, #5754 integration surface).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecognizedPtyChoice {
    pub choice: PermissionChoice,
    pub key_sequence: String,
}

/// Recognized structured permission prompt observed on an owned AGY PTY pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecognizedPtyPermissionPrompt {
    pub prompt_fingerprint: String,
    pub action_kind: String,
    pub action_description: String,
    pub parameters: Vec<SafeParameterEntry>,
    pub choices: Vec<RecognizedPtyChoice>,
}

/// Strict classification distinguishing startup prompts, recognized tool
/// permissions, ambiguous prompts (zero remote writes), and non-prompt screens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PtyPermissionClassification {
    None,
    StartupPrompt { reason: String, detail: String },
    Recognized(RecognizedPtyPermissionPrompt),
    Ambiguous { summary: String },
}

fn sha256_hex_16(material: &str) -> String {
    let digest = Sha256::digest(material.as_bytes());
    let mut hex = String::with_capacity(16);
    for byte in digest.iter().take(8) {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

impl AgyScreenClassifier {
    /// Classify a captured AGY PTY pane for permission workflow fencing (#5755).
    ///
    /// - Startup auth / trust prompts stay strictly distinct from tool
    ///   permission prompts (`StartupPrompt`).
    /// - Tool permissions are `Recognized` ONLY when explicit, unambiguous
    ///   key-mapped choices are visible.
    /// - Any partial/unrecognized permission text classifies as `Ambiguous`
    ///   so callers expose terminal handoff only and write ZERO bytes.
    pub fn classify_permission_prompt(
        &self,
        captured_pane: &[u8],
        pane_id: &str,
        runtime_instance_id: &str,
        turn_ref: Option<&str>,
    ) -> PtyPermissionClassification {
        let raw = String::from_utf8_lossy(captured_pane);
        let plain = strip_ansi(&raw);
        let lines: Vec<&str> = plain
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        if lines.is_empty() {
            return PtyPermissionClassification::None;
        }
        let joined = lines.join("\n");
        let lower = joined.to_ascii_lowercase();

        // 1. Startup auth/trust are strictly separate from tool permissions.
        if lower.contains("currently not signed in")
            || lower.contains("select login method:")
            || lower.contains("sign in to")
        {
            return PtyPermissionClassification::StartupPrompt {
                reason: "startup_authentication".to_string(),
                detail: "Account authentication required in Terminal.".to_string(),
            };
        }
        if (lower.contains("do you trust")
            || lower.contains("trust this workspace")
            || lower.contains("trust folder")
            || lower.contains("trust this directory"))
            && (lower.contains("workspace")
                || lower.contains("directory")
                || lower.contains("folder")
                || lower.contains("trust"))
        {
            return PtyPermissionClassification::StartupPrompt {
                reason: "startup_trust".to_string(),
                detail: "Workspace trust must be confirmed explicitly in Terminal.".to_string(),
            };
        }

        // 2. Recognized numbered prompts:
        //    - `[1] allow once  [2] deny`
        //    - `[1] allow once  [2] allow session  [3] deny`
        //    Fail closed as Ambiguous if conflicting deny markers both appear.
        let has_numbered_allow = lower.contains("[1] allow once");
        let has_two_opt_deny = lower.contains("[2] deny");
        let has_three_opt_session = lower.contains("[2] allow session");
        let has_three_opt_deny = lower.contains("[3] deny");
        let has_conflict = has_two_opt_deny && has_three_opt_deny;
        if has_numbered_allow
            && !has_conflict
            && (has_two_opt_deny || (has_three_opt_session && has_three_opt_deny))
        {
            let prompt_lines: Vec<String> = lines
                .iter()
                .rev()
                .take(8)
                .rev()
                .map(|s| redact_secrets(s).chars().take(180).collect())
                .collect();
            let fp_material = format!(
                "{pane_id}\0{runtime_instance_id}\0{}\0{}",
                turn_ref.unwrap_or(""),
                prompt_lines.join("\n")
            );
            let prompt_fingerprint = sha256_hex_16(&fp_material);
            let description = prompt_lines
                .iter()
                .find(|l| {
                    let ll = l.to_ascii_lowercase();
                    !ll.contains("[1] allow once")
                        && !ll.contains("[2] deny")
                        && !ll.contains("[3] deny")
                })
                .cloned()
                .unwrap_or_else(|| "AGY permission prompt in managed Terminal".to_string());
            let choices = if has_three_opt_session && has_three_opt_deny {
                vec![
                    RecognizedPtyChoice {
                        choice: PermissionChoice {
                            choice_id: "allow_once".to_string(),
                            label: "Allow once".to_string(),
                            decision_kind: PermissionDecisionKind::AllowOnce,
                            is_destructive: false,
                        },
                        key_sequence: "1".to_string(),
                    },
                    RecognizedPtyChoice {
                        choice: PermissionChoice {
                            choice_id: "allow_session".to_string(),
                            label: "Allow for session".to_string(),
                            decision_kind: PermissionDecisionKind::AllowSession,
                            is_destructive: false,
                        },
                        key_sequence: "2".to_string(),
                    },
                    RecognizedPtyChoice {
                        choice: PermissionChoice {
                            choice_id: "deny".to_string(),
                            label: "Deny".to_string(),
                            decision_kind: PermissionDecisionKind::Deny,
                            is_destructive: false,
                        },
                        key_sequence: "3".to_string(),
                    },
                ]
            } else {
                vec![
                    RecognizedPtyChoice {
                        choice: PermissionChoice {
                            choice_id: "allow_once".to_string(),
                            label: "Allow once".to_string(),
                            decision_kind: PermissionDecisionKind::AllowOnce,
                            is_destructive: false,
                        },
                        key_sequence: "1".to_string(),
                    },
                    RecognizedPtyChoice {
                        choice: PermissionChoice {
                            choice_id: "deny".to_string(),
                            label: "Deny".to_string(),
                            decision_kind: PermissionDecisionKind::Deny,
                            is_destructive: false,
                        },
                        key_sequence: "2".to_string(),
                    },
                ]
            };
            return PtyPermissionClassification::Recognized(RecognizedPtyPermissionPrompt {
                prompt_fingerprint,
                action_kind: "pty_tool_permission".to_string(),
                action_description: description,
                parameters: Vec::new(),
                choices,
            });
        }

        // 3. Any other permission-like screen fails closed as Ambiguous.
        if (lower.contains("allow once") && lower.contains("deny"))
            || lower.contains("(y/n)")
            || (lower.contains("approve") && lower.contains("deny"))
            || lower.contains("permission required")
        {
            return PtyPermissionClassification::Ambiguous {
                summary: "Unrecognized AGY permission prompt; respond directly in Terminal."
                    .to_string(),
            };
        }

        PtyPermissionClassification::None
    }
}

/// Plain-text legacy placeholder prefixes matched regardless of SGR attributes.
///
/// NOTE: Do NOT add `"Auto mode:"` here — user text starting with `"Auto mode:"`
/// in default foreground styling must remain `Dirty` (fail-closed safety invariant).
fn is_agy_placeholder(text: &str) -> bool {
    text.starts_with("Ask ")
        || text.starts_with("Type a message")
        || text.starts_with("Type / for commands")
        || text.starts_with("Send a message")
}

/// Unsent paste placeholders are dirty regardless of styling.
fn is_unsent_paste_placeholder(text: &str) -> bool {
    text.contains("[Pasted text")
        || text.contains("[Image #")
        || text.contains("[...Truncated text")
}

struct AnnotatedLine {
    plain: String,
    cells: Vec<StyledCell>,
}

/// One printable character of a captured line with the SGR styling it was drawn under.
#[derive(Debug, Clone, Copy)]
struct StyledCell {
    ch: char,
    dim: bool,
    bright_black: bool,
    reverse: bool,
}

impl StyledCell {
    /// Whether this cell uses hint styling (dim or bright-black foreground).
    fn hint_styled(self) -> bool {
        self.dim || self.bright_black
    }
}

/// Subset of ANSI SGR state needed to distinguish placeholder hints from user input.
#[derive(Debug, Clone, Copy, Default)]
struct SgrState {
    dim: bool,
    bright_black: bool,
    reverse: bool,
}

impl SgrState {
    fn apply(&mut self, params: &[u16]) {
        // An empty parameter list is a reset (`ESC[m`).
        let params = if params.is_empty() { &[0] } else { params };
        let mut i = 0;
        while let Some(&param) = params.get(i) {
            match param {
                0 => *self = Self::default(),
                2 => self.dim = true,
                22 => self.dim = false,
                7 => self.reverse = true,
                27 => self.reverse = false,
                39 => self.bright_black = false,
                90 => self.bright_black = true,
                91..=97 | 30..=37 => self.bright_black = false,
                38 if params.get(i + 1) == Some(&5) => {
                    self.bright_black = params.get(i + 2) == Some(&8);
                    i += 2;
                }
                38 if params.get(i + 1) == Some(&2) => {
                    self.bright_black = false;
                    i += 4;
                }
                _ => {}
            }
            i += 1;
        }
    }
}

/// Parse one line into printable cells with per-line SGR state tracking.
/// SGR resets at the start of every line so hint styling cannot leak across lines.
fn annotate_ansi_line(line: &str) -> Vec<StyledCell> {
    let mut cells = Vec::new();
    let mut sgr = SgrState::default();
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\x1b' {
            if ch != '\r' {
                cells.push(StyledCell {
                    ch,
                    dim: sgr.dim,
                    bright_black: sgr.bright_black,
                    reverse: sgr.reverse,
                });
            }
            continue;
        }
        match chars.peek().copied() {
            Some('[') => {
                chars.next();
                let mut params = Vec::new();
                let mut current: Option<u16> = None;
                let mut final_byte = None;
                for next in chars.by_ref() {
                    if next.is_ascii_digit() {
                        current = Some(
                            current
                                .unwrap_or(0)
                                .saturating_mul(10)
                                .saturating_add(next as u16 - '0' as u16),
                        );
                    } else if next == ';' {
                        params.push(current.unwrap_or(0));
                        current = None;
                    } else if ('@'..='~').contains(&next) {
                        final_byte = Some(next);
                        break;
                    }
                }
                if final_byte == Some('m') {
                    params.push(current.unwrap_or(0));
                    sgr.apply(&params);
                }
            }
            Some(']') => {
                chars.next();
                let mut prev = '\0';
                for next in chars.by_ref() {
                    if next == '\x07' || (prev == '\x1b' && next == '\\') {
                        break;
                    }
                    prev = next;
                }
            }
            Some(_) => {
                chars.next();
            }
            None => {}
        }
    }
    cells
}

/// Extract trimmed cells after a leading `❯` or `>` prompt glyph on a line.
fn prompt_rest_cells(cells: &[StyledCell]) -> Option<&[StyledCell]> {
    let mut start = 0;
    while cells.get(start).is_some_and(|c| c.ch.is_whitespace()) {
        start += 1;
    }
    if !cells.get(start).is_some_and(|c| c.ch == '❯' || c.ch == '>') {
        return None;
    }
    start += 1;
    while cells.get(start).is_some_and(|c| c.ch.is_whitespace()) {
        start += 1;
    }
    let mut end = cells.len();
    while end > start && cells.get(end - 1).is_some_and(|c| c.ch.is_whitespace()) {
        end -= 1;
    }
    cells.get(start..end)
}

/// Return `true` only when every non-whitespace cell in `cells` is hint-styled
/// (dim / bright-black), OR a single reverse-video cursor cell is followed by at
/// least one remaining non-whitespace cell that are all hint-styled.
fn is_hint_styled_run(cells: &[StyledCell]) -> bool {
    let mut iter = cells.iter().copied().filter(|c| !c.ch.is_whitespace());
    let Some(first) = iter.next() else {
        return false;
    };
    if first.hint_styled() {
        return iter.all(StyledCell::hint_styled);
    }
    if first.reverse {
        let mut saw_hint = false;
        for cell in iter {
            if !cell.hint_styled() {
                return false;
            }
            saw_hint = true;
        }
        return saw_hint;
    }
    false
}

/// Strip basic ANSI CSI/OSC escape sequences for deterministic screen matching.
fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            match chars.peek().copied() {
                Some('[') => {
                    chars.next();
                    for next in chars.by_ref() {
                        if ('@'..='~').contains(&next) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    chars.next();
                    let mut prev = '\0';
                    for next in chars.by_ref() {
                        if next == '\x07' || (prev == '\x1b' && next == '\\') {
                            break;
                        }
                        prev = next;
                    }
                }
                _ => {}
            }
            continue;
        }
        out.push(c);
    }
    out
}

/// Canonical transcript + optional hook readback verifier for AGY PTY delivery.
pub struct AgyTranscriptReadbackVerifier {
    app_data_root: PathBuf,
    hook_log_path: Option<PathBuf>,
    scope: Option<HistoryScope>,
    owned_pid: Option<u32>,
    owned_start_ms: Option<u64>,
}

struct LatestUserSnapshot {
    generation: Option<String>,
    ids: HashSet<String>,
    newest: Option<(String, String, Option<String>)>,
}

impl AgyTranscriptReadbackVerifier {
    pub fn new(app_data_root: PathBuf, hook_log_path: Option<PathBuf>) -> Self {
        Self {
            app_data_root,
            hook_log_path,
            scope: None,
            owned_pid: None,
            owned_start_ms: None,
        }
    }

    pub fn with_scope(mut self, scope: HistoryScope) -> Self {
        self.scope = Some(scope);
        self
    }

    pub fn with_owned_process(mut self, pid: u32, start_ms: Option<u64>) -> Self {
        self.owned_pid = Some(pid);
        self.owned_start_ms = start_ms;
        self
    }

    fn hook_matches_owner(&self, ev: &crate::binding::AgyHookEvidence) -> bool {
        if let Some(expected_pid) = self.owned_pid {
            if let Some(ev_pid) = ev.pid {
                if ev_pid != expected_pid && ev.ppid != Some(expected_pid) {
                    return false;
                }
                if let (Some(expected_start), Some(ev_start)) =
                    (self.owned_start_ms, ev.process_start_time_ms)
                {
                    if ev_pid == expected_pid && ev_start.abs_diff(expected_start) > 2_000 {
                        return false;
                    }
                }
            }
        }
        true
    }

    fn user_message_ids_and_latest(
        &self,
        target: &GuardedRuntime,
    ) -> Result<LatestUserSnapshot, Refusal> {
        let Some(conv_ref) = target.expected_conversation_ref.as_ref() else {
            return Err(Refusal::Conflict);
        };
        match history::read_messages_in_root(conv_ref, &self.app_data_root) {
            Ok(snap) => {
                let mut ids = HashSet::new();
                let mut newest: Option<(String, String, Option<String>)> = None;
                for item in &snap.items {
                    if item.kind != MessageKind::User {
                        continue;
                    }
                    ids.insert(item.message_id.clone());
                    let text = item
                        .blocks
                        .iter()
                        .filter_map(|b| match b {
                            MessageBlock::Text { text } => Some(text.as_str()),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    newest = Some((item.message_id.clone(), text, item.native_item_ref.clone()));
                }
                Ok(LatestUserSnapshot {
                    generation: Some(snap.generation),
                    ids,
                    newest,
                })
            }
            Err(Refusal::NotFound) => Ok(LatestUserSnapshot {
                generation: None,
                ids: HashSet::new(),
                newest: None,
            }),
            Err(err) => Err(err),
        }
    }
}

#[async_trait]
impl PtyReadbackVerifier for AgyTranscriptReadbackVerifier {
    async fn capture_baseline(
        &self,
        target: &GuardedRuntime,
    ) -> Result<PtyReadbackBaseline, Refusal> {
        let hook_baseline = self.hook_log_path.as_deref().map(|hook_path| {
            let events =
                read_hook_events_from_file(hook_path, &target.runtime_ref.session_instance_id, 64);
            events.len() as u64
        });
        let Some(conv_ref) = target.expected_conversation_ref.clone() else {
            // Fresh unbound managed PTY: require authoritative scope + hook log
            // to correlate the first prompt to a rootConversationId.
            if self.scope.is_none() || self.hook_log_path.is_none() {
                return Err(Refusal::Conflict);
            }
            return Ok(PtyReadbackBaseline {
                conversation_ref: None,
                generation: None,
                known_user_message_ids: HashSet::new(),
                byte_offset: hook_baseline,
            });
        };
        let snap = self.user_message_ids_and_latest(target)?;
        Ok(PtyReadbackBaseline {
            conversation_ref: Some(conv_ref),
            generation: snap.generation,
            known_user_message_ids: snap.ids,
            byte_offset: hook_baseline,
        })
    }

    async fn confirm_submission(
        &self,
        target: &GuardedRuntime,
        baseline: &PtyReadbackBaseline,
        prompt: &str,
    ) -> PtyReadbackConfirmation {
        let skip_events = usize::try_from(baseline.byte_offset.unwrap_or(0)).unwrap_or(usize::MAX);

        let normalized_prompt = normalize_pty_prompt_for_readback(prompt);

        if let Some(conv_ref) = target.expected_conversation_ref.clone() {
            // 1. Check canonical transcript readback (exact newest USER_INPUT beyond baseline).
            if let Ok(LatestUserSnapshot {
                newest: Some((msg_id, text, native_ref)),
                ..
            }) = self.user_message_ids_and_latest(target)
            {
                if !baseline.known_user_message_ids.contains(&msg_id)
                    && normalize_pty_prompt_for_readback(&text) == normalized_prompt
                {
                    return PtyReadbackConfirmation::Confirmed {
                        conversation_ref: conv_ref,
                        native_turn_ref: native_ref,
                    };
                }
            }

            // 2. Also accept a matching post-baseline instance-fenced `PreInvocation`
            //    hook event carrying exact `lastUserInput` and `rootConversationId`.
            if let Some(hook_path) = self.hook_log_path.as_deref() {
                let events = read_hook_events_from_file(
                    hook_path,
                    &target.runtime_ref.session_instance_id,
                    64,
                );
                let slice = events.get(skip_events..).unwrap_or(&[]);
                let matched = slice.iter().rev().any(|ev| {
                    ev.session_instance_id == target.runtime_ref.session_instance_id
                        && !ev.is_subagent_event()
                        && self.hook_matches_owner(ev)
                        && ev.event == AgyHookEventKind::PreInvocation
                        && ev.top_level_conversation_id()
                            == Some(conv_ref.provider_conversation_id.as_str())
                        && ev
                            .last_user_input
                            .as_deref()
                            .map(normalize_pty_prompt_for_readback)
                            .as_deref()
                            == Some(normalized_prompt.as_str())
                });
                if matched {
                    return PtyReadbackConfirmation::Confirmed {
                        conversation_ref: conv_ref,
                        native_turn_ref: None,
                    };
                }
            }

            return PtyReadbackConfirmation::Pending;
        }

        // Unbound fresh managed PTY: confirm strictly via a post-baseline
        // instance-fenced `PreInvocation` hook event with authoritative
        // `rootConversationId` and matching `lastUserInput`.
        let (Some(scope), Some(hook_path)) = (self.scope.as_ref(), self.hook_log_path.as_deref())
        else {
            return PtyReadbackConfirmation::Unconfirmed;
        };
        let events =
            read_hook_events_from_file(hook_path, &target.runtime_ref.session_instance_id, 64);
        let slice = events.get(skip_events..).unwrap_or(&[]);
        let matched = slice.iter().rev().find_map(|ev| {
            if ev.session_instance_id != target.runtime_ref.session_instance_id
                || ev.is_subagent_event()
                || !self.hook_matches_owner(ev)
                || ev.event != AgyHookEventKind::PreInvocation
                || ev
                    .last_user_input
                    .as_deref()
                    .map(normalize_pty_prompt_for_readback)
                    .as_deref()
                    != Some(normalized_prompt.as_str())
            {
                return None;
            }
            let conv_id = ev.top_level_conversation_id()?;
            is_full_conversation_id(conv_id).then(|| ConversationRef {
                scope: scope.clone(),
                provider_conversation_id: conv_id.to_string(),
            })
        });
        match matched {
            Some(conversation_ref) => PtyReadbackConfirmation::Confirmed {
                conversation_ref,
                native_turn_ref: None,
            },
            None => PtyReadbackConfirmation::Pending,
        }
    }

    async fn sleep(&self, duration: Duration) {
        tokio::time::sleep(duration).await;
    }
}

/// First-class interactive PTY adapter driver for AGY (`managed_pty` / `observed_pty`).
pub struct AgyPtyDriver {
    inner: InteractivePtyDriver,
}

impl AgyPtyDriver {
    pub fn new(
        transport: Arc<dyn PtyTransport>,
        readback: Option<Arc<AgyTranscriptReadbackVerifier>>,
        control_transport: RuntimeControlTransport,
    ) -> Result<Self, Refusal> {
        let keys = PtyKeyProfile::slash_exit(
            vec![SessionInputKey::Enter],
            vec![SessionInputKey::Escape],
            "/exit",
        )?;
        let verifier = readback.map(|v| v as Arc<dyn PtyReadbackVerifier>);
        let inner = InteractivePtyDriver::new(
            transport,
            Arc::new(AgyScreenClassifier),
            verifier,
            keys,
            control_transport,
        )?;
        Ok(Self { inner })
    }

    pub fn with_readback_window(mut self, attempts: usize, interval: Duration) -> Self {
        self.inner = self.inner.with_readback_window(attempts, interval);
        self
    }

    pub fn control_transport(&self) -> RuntimeControlTransport {
        self.inner.control_transport()
    }

    pub fn delivery_guarantee(&self) -> DeliveryGuarantee {
        self.inner.delivery_guarantee()
    }

    pub async fn observe_screen(&self, target: &GuardedRuntime) -> Result<PtyScreenState, Refusal> {
        self.inner.observe_screen(target).await
    }

    pub async fn submit_diagnosed(
        &self,
        target: &GuardedRuntime,
        prompt: &str,
        take_control: bool,
    ) -> Result<SubmitOutcome, RefusalDiagnostic> {
        self.inner
            .submit_diagnosed(target, prompt, take_control)
            .await
    }

    pub async fn submit(
        &self,
        target: &GuardedRuntime,
        prompt: &str,
        take_control: bool,
    ) -> SubmitOutcome {
        self.inner.submit(target, prompt, take_control).await
    }

    pub async fn cancel(
        &self,
        target: &GuardedRuntime,
        take_control: bool,
    ) -> Result<CancelOutcome, Refusal> {
        self.inner.cancel(target, take_control).await
    }

    pub async fn exit(
        &self,
        target: &GuardedRuntime,
        take_control: bool,
    ) -> Result<ExitOutcome, Refusal> {
        self.inner.exit(target, take_control).await
    }

    pub async fn switch_conversation(
        &self,
        target: &GuardedRuntime,
        resume_conversation_id: Option<&str>,
        take_control: bool,
    ) -> Result<EnterOutcome, Refusal> {
        let command = match resume_conversation_id {
            Some(id) => {
                if !is_full_conversation_id(id) {
                    return Err(Refusal::InvalidArgument);
                }
                format!("/resume {id}")
            }
            None => "/clear".to_string(),
        };
        self.inner
            .switch_conversation(target, &command, take_control)
            .await
    }

    /// Observe any tool permission prompt on an owned managed AGY PTY pane
    /// as a canonical [`NativePermissionSnapshot`] (#5755, #5754 surface).
    ///
    /// Startup auth/trust prompts return `Ok(None)` so they remain distinct
    /// from tool permission requests.
    pub async fn observe_permission_snapshot(
        &self,
        target: &GuardedRuntime,
        pane_id: &str,
        turn_ref: Option<&str>,
    ) -> Result<Option<NativePermissionSnapshot>, Refusal> {
        let screen = self.inner.capture_screen(target).await?;
        let classifier = AgyScreenClassifier;
        let now_ms = chrono::Utc::now().timestamp_millis();
        match classifier.classify_permission_prompt(
            &screen,
            pane_id,
            &target.runtime_ref.runtime_instance_id,
            turn_ref,
        ) {
            PtyPermissionClassification::None
            | PtyPermissionClassification::StartupPrompt { .. } => Ok(None),
            PtyPermissionClassification::Recognized(prompt) => Ok(Some(NativePermissionSnapshot {
                native_key: format!("pty:{pane_id}:{}", prompt.prompt_fingerprint),
                runtime_instance_id: target.runtime_ref.runtime_instance_id.clone(),
                conversation_ref: target.expected_conversation_ref.clone(),
                turn_ref: turn_ref.map(str::to_string),
                action_kind: prompt.action_kind,
                action_description: prompt.action_description,
                parameters: prompt.parameters,
                choices: prompt.choices.into_iter().map(|c| c.choice).collect(),
                created_at_ms: now_ms,
                expires_at_ms: None,
                read_only_fallback: false,
                native_detail_summary: None,
                has_interactive_terminal: true,
            })),
            PtyPermissionClassification::Ambiguous { summary } => {
                let fp = sha256_hex_16(&format!(
                    "{pane_id}\0{}\0{}\0ambiguous",
                    target.runtime_ref.runtime_instance_id,
                    turn_ref.unwrap_or("")
                ));
                Ok(Some(NativePermissionSnapshot {
                    native_key: format!("pty:{pane_id}:{fp}"),
                    runtime_instance_id: target.runtime_ref.runtime_instance_id.clone(),
                    conversation_ref: target.expected_conversation_ref.clone(),
                    turn_ref: turn_ref.map(str::to_string),
                    action_kind: "native_terminal_prompt".to_string(),
                    action_description: "Permission required in AGY Terminal".to_string(),
                    parameters: Vec::new(),
                    choices: Vec::new(),
                    created_at_ms: now_ms,
                    expires_at_ms: None,
                    read_only_fallback: true,
                    native_detail_summary: Some(summary),
                    has_interactive_terminal: true,
                }))
            }
        }
    }

    /// Re-probe and submit an exact recognized PTY permission choice under the
    /// canonical `ControlLease` transport (`scoped_input`) (#5755, #5754).
    ///
    /// Writes ZERO bytes when the lease is held, the prompt already vanished,
    /// the fingerprint changed, the prompt is ambiguous/startup, or `choice_id`
    /// is not one of the exact recognized options.
    pub async fn respond_permission_under_lease(
        &self,
        target: &GuardedRuntime,
        pane_id: &str,
        expected_prompt_fingerprint: &str,
        choice_id: &str,
        turn_ref: Option<&str>,
    ) -> Result<NativePermissionResponseOutcome, Refusal> {
        let classifier = AgyScreenClassifier;
        let screen = self.inner.capture_screen(target).await?;
        let prompt = match classifier.classify_permission_prompt(
            &screen,
            pane_id,
            &target.runtime_ref.runtime_instance_id,
            turn_ref,
        ) {
            PtyPermissionClassification::None => {
                return Ok(NativePermissionResponseOutcome::AlreadyResolved);
            }
            PtyPermissionClassification::StartupPrompt { .. }
            | PtyPermissionClassification::Ambiguous { .. } => {
                return Err(Refusal::Unsupported);
            }
            PtyPermissionClassification::Recognized(p) => p,
        };
        if prompt.prompt_fingerprint != expected_prompt_fingerprint {
            return Err(Refusal::Conflict);
        }
        let Some(selected) = prompt
            .choices
            .iter()
            .find(|c| c.choice.choice_id == choice_id)
        else {
            return Err(Refusal::InvalidArgument);
        };

        let actions = vec![
            SessionInputAction::Text {
                text: selected.key_sequence.clone(),
            },
            SessionInputAction::Key {
                key: SessionInputKey::Enter,
            },
        ];
        match self.inner.write_actions(target, actions, false).await {
            SessionInputDelivery::Applied => {
                // Bounded readback confirming the exact prompt disappeared.
                for _ in 0..4 {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    let Ok(after) = self.inner.capture_screen(target).await else {
                        return Ok(NativePermissionResponseOutcome::Unknown {
                            detail: "PTY readback failed after sending permission choice"
                                .to_string(),
                        });
                    };
                    match classifier.classify_permission_prompt(
                        &after,
                        pane_id,
                        &target.runtime_ref.runtime_instance_id,
                        turn_ref,
                    ) {
                        PtyPermissionClassification::Recognized(next)
                            if next.prompt_fingerprint == expected_prompt_fingerprint =>
                        {
                            continue;
                        }
                        _ => {
                            return Ok(NativePermissionResponseOutcome::Confirmed {
                                resolved_choice_id: choice_id.to_string(),
                            });
                        }
                    }
                }
                Ok(NativePermissionResponseOutcome::Unknown {
                    detail: "PTY permission prompt still visible after sending choice; reconcile before retrying".to_string(),
                })
            }
            SessionInputDelivery::Refused => Err(Refusal::Conflict),
            SessionInputDelivery::Partial | SessionInputDelivery::Unknown => {
                Ok(NativePermissionResponseOutcome::Unknown {
                    detail: "PTY write outcome indeterminate; reconcile before retrying"
                        .to_string(),
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::Mutex;

    use super::*;
    use nession_coding_agent::{ConversationRef, HistoryScope, RuntimeRef, SessionRef};
    use nession_protocol::contracts::session::v1::{SessionInputAction, SessionInputDelivery};

    #[test]
    fn launch_spec_emits_no_server_inline_settings_and_optional_conversation() {
        let args = AgyPtyLaunchSpec::build_args(Path::new("/repo/app"), None).unwrap();
        assert_eq!(args[0], "--no-server");
        assert_eq!(args[1], "--settings");
        assert!(!args
            .iter()
            .any(|a| a.contains("dangerously-skip-permissions")));
        assert!(!args.iter().any(|a| a == "--mode"));
        let parsed: serde_json::Value = serde_json::from_str(&args[2]).unwrap();
        assert_eq!(parsed["altScreenMode"], "never");
        assert!(parsed.get("trustedWorkspaces").is_none());

        let conv = "11111111-2222-3333-4444-555555555555";
        let resume = AgyPtyLaunchSpec::build_args(Path::new("/repo/app"), Some(conv)).unwrap();
        assert_eq!(&resume[3..], ["--conversation", conv]);
        assert_eq!(
            AgyPtyLaunchSpec::build_args(Path::new("relative"), None),
            Err(Refusal::InvalidArgument)
        );
    }

    #[test]
    fn classifies_agy_1_6_4_startup_permission_overlay_ready_and_dirty_screens() {
        let c = AgyScreenClassifier;
        assert_eq!(
            c.classify(b"Welcome to the Antigravity CLI. You are currently not signed in.\nSelect login method:\n> 1. Continue with Google"),
            PtyScreenState::Waiting {
                reason: "startup_authentication".into(),
                recovery_hint: RecoveryHint::ResolveStartupPrompt,
            }
        );
        assert_eq!(
            c.classify(b"Do you trust this workspace?\nTrust"),
            PtyScreenState::Waiting {
                reason: "startup_trust".into(),
                recovery_hint: RecoveryHint::ResolveStartupPrompt,
            }
        );
        assert_eq!(
            c.classify(b"Trust folder /tmp/work?\nTrust directory"),
            PtyScreenState::Waiting {
                reason: "startup_trust".into(),
                recovery_hint: RecoveryHint::ResolveStartupPrompt,
            }
        );
        assert_eq!(
            c.classify(b"[1] allow once  [2] deny"),
            PtyScreenState::Waiting {
                reason: "permission_required".into(),
                recovery_hint: RecoveryHint::ResolvePermission,
            }
        );
        assert_eq!(
            c.classify(b"Agent View  Needs you  \xe2\x97\x8f server"),
            PtyScreenState::Waiting {
                reason: "agent_view_overlay".into(),
                recovery_hint: RecoveryHint::None,
            }
        );
        assert_eq!(
            c.classify(b"Thinking\xe2\x80\xa6  Esc to cancel"),
            PtyScreenState::Busy
        );
        assert_eq!(c.classify(b"\x1b[32m>\x1b[0m \n"), PtyScreenState::Ready);
        assert_eq!(
            c.classify(b"> unfinished draft"),
            PtyScreenState::Dirty {
                evidence: "unsubmitted_prompt_text".into()
            }
        );
        assert_eq!(c.classify(b"loading..."), PtyScreenState::NotRecognized);
    }

    #[test]
    fn classifies_agy_1_6_6_ansi_hint_placeholders_ready_and_real_drafts_dirty() {
        let c = AgyScreenClassifier;
        let dirty = PtyScreenState::Dirty {
            evidence: "unsubmitted_prompt_text".into(),
        };

        // Clean AGY 1.6.6 ANSI line (standalone and with banner above it).
        assert_eq!(
            c.classify(b"\x1b[94m>\x1b[39m \x1b[90mAuto mode: edits & safe commands auto-approved (shift+tab to cycle)\x1b[39m"),
            PtyScreenState::Ready
        );
        assert_eq!(
            c.classify(b"Introducing Gemini Helium\n\x1b[94m>\x1b[39m \x1b[90mAuto mode: edits & safe commands auto-approved (shift+tab to cycle)\x1b[39m\n"),
            PtyScreenState::Ready
        );

        // Alternative muted hint SGR forms: dim (2), 256-color bright-black (38;5;8),
        // and focused cursor (reverse first cell + hint-styled remainder).
        assert_eq!(
            c.classify(
                b"\x1b[94m>\x1b[39m \x1b[2mAuto mode: edits & safe commands auto-approved\x1b[22m"
            ),
            PtyScreenState::Ready
        );
        assert_eq!(
            c.classify(b"\x1b[94m>\x1b[39m \x1b[38;5;8mAuto mode: edits & safe commands auto-approved\x1b[39m"),
            PtyScreenState::Ready
        );
        assert_eq!(
            c.classify(b"\x1b[94m>\x1b[39m \x1b[7mA\x1b[27m\x1b[90muto mode: edits & safe commands auto-approved\x1b[39m"),
            PtyScreenState::Ready
        );

        // Existing plain-text placeholders stay Ready.
        for placeholder in [
            b"> Ask anything".as_slice(),
            b"> Type a message".as_slice(),
            b"> Type / for commands".as_slice(),
            b"> Send a message".as_slice(),
        ] {
            assert_eq!(c.classify(placeholder), PtyScreenState::Ready);
        }

        // Real draft text and user text starting with "Auto mode:" MUST stay Dirty (SC-02).
        assert_eq!(c.classify(b"\x1b[94m>\x1b[39m draft_text"), dirty);
        assert_eq!(
            c.classify(b"\x1b[94m>\x1b[39m Auto mode: my question"),
            dirty
        );
        assert_eq!(c.classify(b"> Auto mode: my question"), dirty);

        // Mixed user text + hint MUST stay Dirty.
        assert_eq!(
            c.classify(b"\x1b[94m>\x1b[39m draft \x1b[90mAuto mode: hint\x1b[39m"),
            dirty
        );
        assert_eq!(
            c.classify(b"\x1b[94m>\x1b[39m \x1b[90mAuto mode:\x1b[39m extra"),
            dirty
        );

        // Reverse-video user text (full selection, single char, or multi-char + hint) stays Dirty.
        assert_eq!(c.classify(b"\x1b[94m>\x1b[39m \x1b[7mdraft\x1b[27m"), dirty);
        assert_eq!(c.classify(b"\x1b[94m>\x1b[39m \x1b[7mx\x1b[27m"), dirty);
        assert_eq!(
            c.classify(b"\x1b[94m>\x1b[39m \x1b[7mmy\x1b[27m \x1b[90mhint\x1b[39m"),
            dirty
        );

        // Dimmed paste placeholder stays Dirty regardless of styling.
        assert_eq!(
            c.classify(b"\x1b[94m>\x1b[39m \x1b[90m[Pasted text #1 +5 lines]\x1b[39m"),
            dirty
        );

        // SGR state must not leak across lines.
        assert_eq!(c.classify(b"\x1b[90mbanner hint\n> real user draft"), dirty);
    }

    #[tokio::test]
    async fn agy_pty_verifier_confirms_unbound_initial_prompt_only_after_baseline_hook() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("antigravity-cli");
        fs::create_dir_all(&root).unwrap();
        let hook_log = dir.path().join("hooks.jsonl");
        let conv_id = "11111111-2222-3333-4444-555555555555";
        let scope = HistoryScope {
            agent_id: "agent-1".into(),
            provider_id: "agy".into(),
            storage_scope_id: "scope-1".into(),
        };
        let target = GuardedRuntime {
            runtime_ref: RuntimeRef {
                target: SessionRef {
                    agent_id: "agent-1".into(),
                    session: "work".into(),
                },
                session_instance_id: "inst-1".into(),
                runtime_instance_id: "rt-1".into(),
                provider_id: "agy".into(),
            },
            expected_conversation_ref: None,
        };

        // Pre-existing identical prompt before baseline must NOT confirm!
        fs::write(
            &hook_log,
            format!(
                "{{\"event\":\"PreInvocation\",\"session_instance_id\":\"inst-1\",\"rootConversationId\":\"{conv_id}\",\"lastUserInput\":\"hello\",\"pid\":4242,\"process_start_time_ms\":1000}}\n"
            ),
        )
        .unwrap();

        let verifier = AgyTranscriptReadbackVerifier::new(root, Some(hook_log.clone()))
            .with_scope(scope.clone())
            .with_owned_process(4242, Some(1000));
        let baseline = verifier.capture_baseline(&target).await.unwrap();
        assert_eq!(
            verifier
                .confirm_submission(&target, &baseline, "hello")
                .await,
            PtyReadbackConfirmation::Pending
        );

        // Append matching post-baseline event -> confirms authoritative ConversationRef!
        let mut content = fs::read_to_string(&hook_log).unwrap();
        content.push_str(&format!(
            "{{\"event\":\"PreInvocation\",\"session_instance_id\":\"inst-1\",\"rootConversationId\":\"{conv_id}\",\"lastUserInput\":\"hello\",\"pid\":4242,\"process_start_time_ms\":1000}}\n"
        ));
        fs::write(&hook_log, content).unwrap();
        assert_eq!(
            verifier
                .confirm_submission(&target, &baseline, "hello")
                .await,
            PtyReadbackConfirmation::Confirmed {
                conversation_ref: ConversationRef {
                    scope,
                    provider_conversation_id: conv_id.into(),
                },
                native_turn_ref: None,
            }
        );
    }

    #[tokio::test]
    async fn agy_pty_driver_upgrades_submit_on_transcript_readback() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("antigravity-cli");
        let conv_id = "11111111-2222-3333-4444-555555555555";
        let logs = root
            .join("brain")
            .join(conv_id)
            .join(".system_generated/logs");
        fs::create_dir_all(&logs).unwrap();
        let transcript = logs.join("transcript.jsonl");
        fs::write(
            &transcript,
            "{\"step_index\":0,\"source\":\"USER_EXPLICIT\",\"type\":\"USER_INPUT\",\"content\":\"old prompt\"}\n",
        )
        .unwrap();

        struct AppendingTransport {
            transcript: PathBuf,
            wrote: Mutex<bool>,
        }
        #[async_trait]
        impl PtyTransport for AppendingTransport {
            async fn capture_screen(&self, _: &GuardedRuntime, _: u32) -> Result<Vec<u8>, Refusal> {
                Ok(b"> \n".to_vec())
            }
            async fn write_actions(
                &self,
                _: &GuardedRuntime,
                actions: Vec<SessionInputAction>,
                _: bool,
            ) -> SessionInputDelivery {
                *self.wrote.lock().unwrap() = true;
                if let Some(SessionInputAction::Text { text }) = actions.first() {
                    let mut existing = fs::read_to_string(&self.transcript).unwrap();
                    existing.push_str(&format!(
                        "{{\"step_index\":1,\"source\":\"USER_EXPLICIT\",\"type\":\"USER_INPUT\",\"content\":\"{text}\"}}\n"
                    ));
                    fs::write(&self.transcript, existing).unwrap();
                }
                SessionInputDelivery::Applied
            }
            async fn shell_retained_after_exit(&self, _: &GuardedRuntime) -> bool {
                true
            }
        }

        let conv_ref = ConversationRef {
            scope: HistoryScope {
                agent_id: "agent-1".into(),
                provider_id: "agy".into(),
                storage_scope_id: "scope-1".into(),
            },
            provider_conversation_id: conv_id.into(),
        };
        let target = GuardedRuntime {
            runtime_ref: RuntimeRef {
                target: SessionRef {
                    agent_id: "agent-1".into(),
                    session: "work".into(),
                },
                session_instance_id: "inst-1".into(),
                runtime_instance_id: "rt-1".into(),
                provider_id: "agy".into(),
            },
            expected_conversation_ref: Some(conv_ref.clone()),
        };

        let driver = AgyPtyDriver::new(
            Arc::new(AppendingTransport {
                transcript,
                wrote: Mutex::new(false),
            }),
            Some(Arc::new(AgyTranscriptReadbackVerifier::new(root, None))),
            RuntimeControlTransport::ManagedPty,
        )
        .unwrap()
        .with_readback_window(2, Duration::ZERO);

        assert_eq!(
            driver.submit(&target, "new exact prompt", false).await,
            SubmitOutcome::Accepted {
                conversation_ref: conv_ref,
                native_turn_ref: Some("step:1".into()),
            }
        );
    }

    #[test]
    fn classify_permission_prompt_separates_startup_recognized_and_ambiguous() {
        let c = AgyScreenClassifier;
        assert!(matches!(
            c.classify_permission_prompt(
                b"Do you trust this workspace directory?",
                "%1",
                "rt-1",
                Some("turn-1"),
            ),
            PtyPermissionClassification::StartupPrompt { ref reason, .. } if reason == "startup_trust"
        ));
        assert!(matches!(
            c.classify_permission_prompt(
                b"Welcome. You are currently not signed in.\nSelect login method:",
                "%1",
                "rt-1",
                Some("turn-1"),
            ),
            PtyPermissionClassification::StartupPrompt { ref reason, .. } if reason == "startup_authentication"
        ));
        match c.classify_permission_prompt(
            b"Run tool cargo test\n[1] allow once  [2] deny",
            "%1",
            "rt-1",
            Some("turn-1"),
        ) {
            PtyPermissionClassification::Recognized(p) => {
                assert_eq!(p.choices.len(), 2);
                assert_eq!(p.choices[0].choice.choice_id, "allow_once");
                assert_eq!(p.choices[0].key_sequence, "1");
                assert_eq!(p.choices[1].choice.choice_id, "deny");
                assert_eq!(p.choices[1].key_sequence, "2");
            }
            other => panic!("expected Recognized, got {other:?}"),
        }
        assert!(matches!(
            c.classify_permission_prompt(
                b"Run tool\n[1] allow once  [2] deny  [3] deny",
                "%1",
                "rt-1",
                Some("turn-1"),
            ),
            PtyPermissionClassification::Ambiguous { .. }
        ));
        assert!(matches!(
            c.classify_permission_prompt(
                b"Approve this action? (y/n)",
                "%1",
                "rt-1",
                Some("turn-1"),
            ),
            PtyPermissionClassification::Ambiguous { .. }
        ));
    }

    #[tokio::test]
    async fn agy_pty_driver_permission_guard_enforces_fingerprint_lease_and_readback() {
        struct PermTransport {
            screen: Mutex<Vec<u8>>,
            next_delivery: Mutex<SessionInputDelivery>,
            writes: Mutex<Vec<Vec<SessionInputAction>>>,
            clear_on_write: bool,
        }
        #[async_trait]
        impl PtyTransport for PermTransport {
            async fn capture_screen(&self, _: &GuardedRuntime, _: u32) -> Result<Vec<u8>, Refusal> {
                Ok(self.screen.lock().unwrap().clone())
            }
            async fn write_actions(
                &self,
                _: &GuardedRuntime,
                actions: Vec<SessionInputAction>,
                _: bool,
            ) -> SessionInputDelivery {
                self.writes.lock().unwrap().push(actions);
                let del = *self.next_delivery.lock().unwrap();
                if del == SessionInputDelivery::Applied && self.clear_on_write {
                    *self.screen.lock().unwrap() = b"> \n".to_vec();
                }
                del
            }
            async fn shell_retained_after_exit(&self, _: &GuardedRuntime) -> bool {
                true
            }
        }

        let target = GuardedRuntime {
            runtime_ref: RuntimeRef {
                target: SessionRef {
                    agent_id: "agent-1".into(),
                    session: "work".into(),
                },
                session_instance_id: "inst-1".into(),
                runtime_instance_id: "rt-1".into(),
                provider_id: "agy".into(),
            },
            expected_conversation_ref: None,
        };
        let prompt_bytes = b"Run cargo test\n[1] allow once  [2] deny".to_vec();
        let transport = Arc::new(PermTransport {
            screen: Mutex::new(prompt_bytes.clone()),
            next_delivery: Mutex::new(SessionInputDelivery::Refused),
            writes: Mutex::new(Vec::new()),
            clear_on_write: true,
        });
        let driver =
            AgyPtyDriver::new(transport.clone(), None, RuntimeControlTransport::ManagedPty)
                .unwrap();

        let snap = driver
            .observe_permission_snapshot(&target, "%1", Some("turn-1"))
            .await
            .unwrap()
            .expect("recognized snapshot");
        assert!(!snap.read_only_fallback);
        assert!(snap.has_interactive_terminal);
        let fp = snap.native_key.strip_prefix("pty:%1:").unwrap().to_string();

        // Wrong fingerprint -> Conflict, zero writes.
        assert_eq!(
            driver
                .respond_permission_under_lease(
                    &target,
                    "%1",
                    "wrong-fp",
                    "allow_once",
                    Some("turn-1")
                )
                .await,
            Err(Refusal::Conflict)
        );
        assert!(transport.writes.lock().unwrap().is_empty());

        // Held lease -> Conflict (Refused).
        assert_eq!(
            driver
                .respond_permission_under_lease(&target, "%1", &fp, "allow_once", Some("turn-1"))
                .await,
            Err(Refusal::Conflict)
        );

        // Lease free + Applied + prompt cleared -> Confirmed.
        *transport.next_delivery.lock().unwrap() = SessionInputDelivery::Applied;
        assert_eq!(
            driver
                .respond_permission_under_lease(&target, "%1", &fp, "allow_once", Some("turn-1"))
                .await,
            Ok(NativePermissionResponseOutcome::Confirmed {
                resolved_choice_id: "allow_once".into()
            })
        );

        // Already resolved externally in terminal -> AlreadyResolved, zero extra writes.
        let writes_before = transport.writes.lock().unwrap().len();
        assert_eq!(
            driver
                .respond_permission_under_lease(&target, "%1", &fp, "allow_once", Some("turn-1"))
                .await,
            Ok(NativePermissionResponseOutcome::AlreadyResolved)
        );
        assert_eq!(transport.writes.lock().unwrap().len(), writes_before);
    }
}
