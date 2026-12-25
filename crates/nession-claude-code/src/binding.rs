//! The exact Nession-session ↔ Claude-session binding (#1005).
//!
//! ## Why a binding exists at all
//!
//! Everything else in this capability can be answered from a working directory:
//! which transcripts exist, what they contain. What a cwd *cannot* answer is
//! **which of them is the one this Session is running right now** — and
//! `#1005`'s first constraint is that an unprovable answer is worse than none.
//! Two Nession sessions in the same directory, each running Claude, are exactly
//! the case that makes a guess wrong (success criterion 1).
//!
//! The proof comes from Claude Code itself. Its hooks receive a JSON object on
//! stdin carrying `session_id`, `transcript_path` and `cwd`, and a plugin can
//! declare a hook that runs on `SessionStart` / `SessionEnd`. So the binding is
//! *reported*, not inferred.
//!
//! ## The hook does not parse anything
//!
//! The agent injects into every session it creates `NESSION_RUNTIME_SESSION_ID`,
//! the path of the file that session's current binding belongs in, and — for
//! sessions created since #4664 — the path of its append-only lifecycle log.
//! The hook's whole body is:
//!
//! ```sh
//! [ -n "$NESSION_RUNTIME_SESSION_ID" ] || exit 0
//! # with a log: tee truncates the current file and appends to the log
//! { tee "$NESSION_RUNTIME_BINDING_FILE"; printf '\n'; } >> "$NESSION_RUNTIME_BINDING_HISTORY"
//! # without one (older sessions): exactly the original behavior
//! cat > "$NESSION_RUNTIME_BINDING_FILE"
//! ```
//!
//! That is deliberate. Parsing Claude's JSON in shell would need `jq` (not
//! guaranteed present) or a hand-rolled extractor (guaranteed wrong eventually);
//! and the hook knows nothing about which Nession session it is in — but the
//! *agent* does, because it injected the variable. So the hook copies bytes and
//! this module does the reading, with one parser instead of two. The log keeps
//! every report the current file truncates away, so a conversation the session
//! ran earlier stays discoverable after its cwd drifted (#4664 D5).
//!
//! The first line is `#1005` decision 6: the plugin is installed at user scope
//! so it is available everywhere, and it must be a **no-op outside a Nession
//! session** — no binding written, nothing observable.

use std::path::{Path, PathBuf};

use serde::Deserialize;

/// The environment variable that marks a session as Nession-managed.
///
/// The hook exits on its absence, which is what makes a user-scope install
/// harmless: Claude Code started from any other terminal runs the same plugin
/// and it does nothing.
pub const SESSION_ID_ENV: &str = "NESSION_RUNTIME_SESSION_ID";

/// The environment variable naming where this session's binding belongs.
///
/// Computed by the agent, not by the hook: the hook would have to know the
/// agent's state directory and how session ids are made safe for a filename,
/// and a second implementation of either is a second thing to get wrong.
pub const BINDING_FILE_ENV: &str = "NESSION_RUNTIME_BINDING_FILE";

/// The environment variable naming this session's append-only lifecycle log
/// (#4664 D5).
///
/// The current-binding file keeps only the latest report; the log keeps every
/// report this session instance's hook wrote, so a conversation the session
/// ran earlier stays discoverable after its cwd drifted or Claude exited.
/// Sessions created before the log existed are not handed this variable, and
/// their hook keeps the truncate-only behavior byte-for-byte.
pub const HISTORY_FILE_ENV: &str = "NESSION_RUNTIME_BINDING_HISTORY";

/// The old names remain read-only hook inputs for Sessions already running
/// when the runtime namespace changed. New Sessions never inject these keys.
pub const LEGACY_SESSION_ID_ENV: &str = "NESSON_SESSION_ID";
pub const LEGACY_BINDING_FILE_ENV: &str = "NESSON_BINDING_FILE";

/// A Claude session a Nession session has been bound to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    /// Claude's own session id.
    pub claude_session_id: String,
    /// Where that conversation's transcript is.
    pub transcript_path: PathBuf,
    /// The cwd Claude reported — kept so a caller can see the binding is for the
    /// directory it is asking about, rather than trusting that it must be.
    pub cwd: String,
    /// The hook that reported it.
    pub event: HookEvent,
}

/// Which lifecycle point produced a binding.
///
/// The distinction decides whether a conversation may be presented as live
/// (`#1005` criterion 4): a binding from `SessionEnd` is a real, usable
/// conversation whose Claude has finished.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookEvent {
    /// Claude started — this conversation is running now.
    SessionStart,
    /// User submitted a prompt — conversation is active/busy.
    UserPromptSubmit,
    /// Tool call started — conversation is busy.
    PreToolUse,
    /// Tool call finished — turn still active.
    PostToolUse,
    /// Turn finished — conversation is idle (not exited).
    Stop,
    /// Claude finished — the conversation is readable and no longer live.
    SessionEnd,
    /// A lifecycle point this version does not model.
    ///
    /// Kept rather than rejected: an unrecognised event is still evidence that
    /// Claude was here, and discarding it would lose the binding over a name
    /// change. It is *not* treated as `SessionStart`, because claiming a
    /// finished conversation is live is the one wrong direction.
    Other,
}

/// The subset of a hook payload this capability needs.
///
/// Everything else Claude sends is ignored, and none of it is required: a
/// payload missing a field this version expects yields `None` rather than a
/// partial binding. Upstream adding or renaming fields must not be able to
/// produce a binding that names the wrong transcript (`#1005` constraint 7).
#[derive(Debug, Deserialize)]
struct HookPayload {
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    transcript_path: Option<String>,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    hook_event_name: Option<String>,
}

/// Read a binding from what a hook wrote.
///
/// `None` for every way this can fail — an absent file, an empty one, a
/// payload missing something essential. The caller's next question is always
/// "then what do we show", and the answer is the candidate list, so there is
/// nothing here for a caller to act on that `None` does not already say.
pub fn read(path: &Path) -> Option<Binding> {
    let raw = std::fs::read_to_string(path).ok()?;
    parse(&raw)
}

/// Parse a hook payload into a binding.
pub fn parse(raw: &str) -> Option<Binding> {
    let payload: HookPayload = serde_json::from_str(raw).ok()?;

    // All three are required, and `?` rather than a default: a binding that
    // named a transcript without knowing which Claude session it belongs to, or
    // without a path, would be a claim this module cannot support.
    let claude_session_id = payload.session_id?;
    let transcript_path = payload.transcript_path?;
    let cwd = payload.cwd?;

    if claude_session_id.trim().is_empty() || transcript_path.trim().is_empty() {
        return None;
    }

    Some(Binding {
        claude_session_id,
        transcript_path: PathBuf::from(transcript_path),
        cwd,
        event: match payload.hook_event_name.as_deref() {
            Some("SessionStart") => HookEvent::SessionStart,
            Some("UserPromptSubmit") => HookEvent::UserPromptSubmit,
            Some("PreToolUse") => HookEvent::PreToolUse,
            Some("PostToolUse") => HookEvent::PostToolUse,
            Some("Stop") => HookEvent::Stop,
            Some("SessionEnd") => HookEvent::SessionEnd,
            // Including absent: not knowing the lifecycle point is not the same
            // as knowing Claude started.
            _ => HookEvent::Other,
        },
    })
}

/// A session name or instance id made safe for a filename.
///
/// Anything outside `[A-Za-z0-9._-]` becomes `_`. `None` when nothing usable is
/// left, so the caller can choose its own fixed stem.
fn safe_stem(value: &str) -> Option<String> {
    let safe: String = value
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    (!safe.is_empty() && !safe.chars().all(|c| c == '.')).then_some(safe)
}

/// The filename a Session's binding lives in, fenced by the tmux Session
/// instance that produced it (`#2974`).
///
/// The instance id is what keeps a deleted Session's conversation from being
/// inherited by a new Session created under the same name: the two instances
/// name different files, so neither a pre-existing file nor a late write from
/// the old instance's hook is visible to the new one. The instance id is a
/// Nession-generated UUID, so it is already filename-safe; `safe_stem` still
/// applies because this function takes an opaque string.
pub fn binding_filename_for_instance(session_id: &str, instance_id: &str) -> String {
    let session = safe_stem(session_id).unwrap_or_else(|| "session".to_string());
    let instance = safe_stem(instance_id).unwrap_or_else(|| "instance".to_string());
    format!("{session}.{instance}.json")
}

/// The name-derived filename used before the instance fence (`#2974`).
///
/// A Session created by an older Agent was handed this path and its hook keeps
/// writing there for the rest of that Session's life, so it is still read for
/// those Sessions. Nothing new is ever written through it: every create now
/// hands its hook [`binding_filename_for_instance`].
pub fn binding_filename(session_id: &str) -> String {
    let mut safe = safe_stem(session_id).unwrap_or_else(|| "session".to_string());
    safe.push_str(".json");
    safe
}

/// The filename a Session's lifecycle history lives in, fenced by the same
/// tmux Session instance as its current binding (#2974, #4664 D5).
///
/// A distinct file from the current binding rather than a second format in the
/// same one: the hook truncates the current file with `cat >` exactly as it
/// always has, and appends to this one, so a legacy session's file is never
/// touched by the new behavior.
pub fn history_filename_for_instance(session_id: &str, instance_id: &str) -> String {
    let session = safe_stem(session_id).unwrap_or_else(|| "session".to_string());
    let instance = safe_stem(instance_id).unwrap_or_else(|| "instance".to_string());
    format!("{session}.{instance}.history.jsonl")
}

/// Parse an append-only lifecycle log: one hook payload per line, in append
/// (chronological) order.
///
/// A line that does not parse is skipped, not fatal: the log is appended while
/// it may be read, so a partial trailing write is an ordinary state, and the
/// hook's newline separator leaves blank lines between records. Every record
/// that *is* complete is kept — losing a parseable report over its neighbor's
/// partial write would discard evidence the session actually produced.
pub fn parse_history(raw: &str) -> Vec<Binding> {
    raw.lines().filter_map(parse).collect()
}

/// Read a Session's lifecycle history. Empty for an absent file — the ordinary
/// state for a session whose Claude has not started, or one created before the
/// log existed.
pub fn read_history(path: &Path) -> Vec<Binding> {
    match std::fs::read_to_string(path) {
        Ok(raw) => parse_history(&raw),
        Err(_) => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn payload(session: &str, path: &str, cwd: &str, event: &str) -> String {
        format!(
            r#"{{"session_id":"{session}","transcript_path":"{path}","cwd":"{cwd}","hook_event_name":"{event}","extra":"ignored"}}"#
        )
    }

    #[test]
    fn a_session_start_payload_binds_the_conversation() {
        let binding = parse(&payload(
            "abc",
            "/home/u/.claude/projects/-w/abc.jsonl",
            "/w",
            "SessionStart",
        ))
        .expect("a complete payload binds");
        assert_eq!(binding.claude_session_id, "abc");
        assert_eq!(binding.cwd, "/w");
        assert_eq!(binding.event, HookEvent::SessionStart);
    }

    #[test]
    fn a_session_end_binding_is_kept_and_marked_finished() {
        // The conversation stays readable after Claude exits (#1005 criterion
        // 4), so this must not be discarded — only not called live.
        let binding = parse(&payload("abc", "/t.jsonl", "/w", "SessionEnd")).unwrap();
        assert_eq!(binding.event, HookEvent::SessionEnd);
    }

    #[test]
    fn an_unknown_event_is_kept_but_not_treated_as_live() {
        // Upstream adds a lifecycle point: the binding is still evidence Claude
        // was here, and must not be lost — but `Other` is not `SessionStart`,
        // because claiming a finished conversation is running is the one wrong
        // direction to guess in.
        let binding = parse(&payload("abc", "/t.jsonl", "/w", "SessionResume")).unwrap();
        assert_eq!(binding.event, HookEvent::Other);
    }

    #[test]
    fn a_payload_missing_an_essential_field_binds_nothing() {
        // Each of these would otherwise be a binding naming a conversation the
        // capability cannot actually open.
        for raw in [
            "{}",
            r#"{"transcript_path":"/t.jsonl","cwd":"/w"}"#,
            r#"{"session_id":"a","cwd":"/w"}"#,
            r#"{"session_id":"a","transcript_path":"/t.jsonl"}"#,
            r#"{"session_id":"a","transcript_path":"","cwd":"/w"}"#,
            "not json",
            "",
        ] {
            assert!(parse(raw).is_none(), "bound something from {raw:?}");
        }
    }

    #[test]
    fn extra_upstream_fields_do_not_break_the_binding() {
        // The measured payloads carry far more than these four fields, and will
        // carry more later.
        let binding = parse(
            r#"{"session_id":"a","transcript_path":"/t.jsonl","cwd":"/w",
                "hook_event_name":"SessionStart","permission_mode":"acceptEdits",
                "source":"startup","future_field":{"nested":true}}"#,
        );
        assert!(binding.is_some());
    }

    #[test]
    fn a_binding_filename_is_safe_for_any_session_name() {
        assert_eq!(binding_filename("plain"), "plain.json");
        assert_eq!(binding_filename("agent:one"), "agent_one.json");
        assert_eq!(binding_filename("a/b c"), "a_b_c.json");
        // One `_` per unsafe character, so the mapping stays injective enough
        // to keep two different session names from colliding.
        assert_eq!(binding_filename("///"), "___.json");
        // Nothing usable left at all: a fixed stem, rather than a file called
        // `.json` (a dotfile) or `...json`.
        assert_eq!(binding_filename(""), "session.json");
        assert_eq!(binding_filename(".."), "session.json");
    }

    #[test]
    fn an_instance_fenced_filename_differs_for_every_instance() {
        // #2974: the file is the fence. Two Sessions of one name must not
        // address the same file, or a recreated Session reads the deleted
        // instance's conversation.
        assert_eq!(
            binding_filename_for_instance("plain", "2f0a6c1e-0d43-4a6e-9f7c-3c1d2e4b5a60"),
            "plain.2f0a6c1e-0d43-4a6e-9f7c-3c1d2e4b5a60.json"
        );
        assert_ne!(
            binding_filename_for_instance("s", "instance-a"),
            binding_filename_for_instance("s", "instance-b"),
            "two instances of one name must not share a binding file"
        );
        // The pre-fence path is a distinct file, so a legacy read cannot
        // accidentally serve a fenced instance's binding (or the reverse).
        assert_ne!(
            binding_filename_for_instance("s", "instance-a"),
            binding_filename("s")
        );
    }

    #[test]
    fn unsafe_characters_are_sanitised_in_both_components() {
        assert_eq!(
            binding_filename_for_instance("agent:one", "a/b"),
            "agent_one.a_b.json"
        );
        // A component that sanitises to nothing still leaves one file per
        // session name rather than a shared `.json` dotfile.
        assert_eq!(
            binding_filename_for_instance("", ".."),
            "session.instance.json"
        );
    }

    #[test]
    fn reading_a_file_that_is_not_there_binds_nothing() {
        let dir = tempfile::tempdir().unwrap();
        assert!(read(&dir.path().join("absent.json")).is_none());
    }

    #[test]
    fn a_binding_round_trips_through_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(binding_filename("s1"));
        std::fs::write(&path, payload("abc", "/t.jsonl", "/w", "SessionStart")).unwrap();
        let binding = read(&path).expect("the hook wrote it, so it is readable");
        assert_eq!(binding.claude_session_id, "abc");
    }

    // ---- the lifecycle history (#4664 D5) ----------------------------------

    #[test]
    fn a_history_filename_is_fenced_by_the_instance_like_the_binding() {
        assert_eq!(
            history_filename_for_instance("s", "instance-a"),
            "s.instance-a.history.jsonl"
        );
        assert_ne!(
            history_filename_for_instance("s", "instance-a"),
            history_filename_for_instance("s", "instance-b"),
            "two instances of one name must not share a history"
        );
        assert_ne!(
            history_filename_for_instance("s", "instance-a"),
            binding_filename_for_instance("s", "instance-a"),
            "the log is a distinct file from the current binding"
        );
    }

    #[test]
    fn the_history_keeps_every_complete_report_in_append_order() {
        let raw = format!(
            "{}\n{}\n{}\n",
            payload("first", "/a.jsonl", "/w", "SessionStart"),
            payload("first", "/a.jsonl", "/w", "SessionEnd"),
            payload("second", "/b.jsonl", "/elsewhere", "SessionStart"),
        );
        let history = parse_history(&raw);
        let ids: Vec<&str> = history
            .iter()
            .map(|b| b.claude_session_id.as_str())
            .collect();
        assert_eq!(ids, vec!["first", "first", "second"]);
        assert_eq!(history[1].event, HookEvent::SessionEnd);
        assert_eq!(history[2].cwd, "/elsewhere");
    }

    #[test]
    fn a_partial_trailing_write_and_blank_separators_do_not_lose_reports() {
        // The log is appended while it may be read, and the hook's newline
        // separator leaves blank lines. Both are ordinary, not corruption.
        let raw = format!(
            "{}\n\n{}\n{{\"session_id\":\"partial\",\"transcript_pa",
            payload("first", "/a.jsonl", "/w", "SessionStart"),
            payload("second", "/b.jsonl", "/w", "SessionEnd"),
        );
        let history = parse_history(&raw);
        let ids: Vec<&str> = history
            .iter()
            .map(|b| b.claude_session_id.as_str())
            .collect();
        assert_eq!(ids, vec!["first", "second"]);
    }

    #[test]
    fn a_legacy_single_json_file_reads_as_one_report() {
        // A pre-log binding file is one JSON object, possibly without a
        // trailing newline. Read as a log it is exactly one record — the
        // formats compose rather than compete.
        let raw = payload("abc", "/t.jsonl", "/w", "SessionStart");
        let history = parse_history(&raw);
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].claude_session_id, "abc");
    }

    #[test]
    fn an_absent_history_file_is_empty_not_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert!(read_history(&dir.path().join("absent.history.jsonl")).is_empty());
    }
}
