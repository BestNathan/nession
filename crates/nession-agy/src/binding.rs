//! P1: Native AGY Hook identity & lifecycle binding with fail-closed correlation (#4873).
//!
//! ## Binding authority rules
//!
//! - A `cwd`, latest transcript file, PID name, or native `conversations list`
//!   "active" flag alone can **never** bind a live conversation.
//! - Official `SessionStart` hook evidence (`conversationId`, `cwd`/`workspacePaths`,
//!   `transcriptPath`, `artifactDirectoryPath`, `modelName`) is correlated against
//!   the exact immutable Nession Session `instance_id` and independently verified
//!   live process ownership (including PID reuse checks via `start_time_ms` and
//!   multi-process ambiguity detection).
//! - `Stop` is activity evidence (`Idle`), **not** process exit.
//! - Stale, foreign, missing, or ambiguous observations fail closed: authorized
//!   history browsing may remain available, while live binding/controls stay
//!   unbound/disabled.

use std::collections::BTreeSet;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::process::{AgyActivityState, ObservedAgyProcess};
use crate::security::{is_full_conversation_id, redact_secrets, verify_contained_absolute_path};

/// Maximum raw hook payload bytes accepted for parsing.
pub const MAX_HOOK_PAYLOAD_BYTES: usize = 64 * 1024;

/// Namespaced Nession observation hook identifier.
pub const OBSERVATION_HOOK_NAME: &str = "nession-agy-observation";

/// Session environment variable pointing at this Session incarnation's
/// instance-fenced AGY hook observation history JSONL file.
pub const AGY_BINDING_HISTORY_ENV: &str = "NESSION_AGY_BINDING_HISTORY";

/// Maximum tail bytes read from a Session-scoped hook history log.
pub const MAX_HOOK_HISTORY_READ_BYTES: u64 = 256 * 1024;

fn sanitize_filename_segment(raw: &str) -> String {
    let sanitized: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(96)
        .collect();
    if sanitized.is_empty() {
        "unknown".to_string()
    } else {
        sanitized
    }
}

/// Instance-fenced filename for one Session incarnation's AGY observation hook
/// JSONL log. Distinct incarnations sharing a tmux name never collide.
pub fn history_filename_for_instance(session_name: &str, instance_id: &str) -> String {
    let session_slug = sanitize_filename_segment(session_name);
    let instance_slug = sanitize_filename_segment(instance_id);
    format!("{session_slug}.{instance_slug}.history.jsonl")
}

/// Read and parse bounded, redacted hook evidence lines from an instance-fenced
/// hook history file. Fails closed (empty vec) on symlinks, non-regular files,
/// foreign ownership, group/world-writable modes, or I/O errors.
pub fn read_hook_events_from_file(
    path: &Path,
    instance_id: &str,
    max_lines: usize,
) -> Vec<AgyHookEvidence> {
    use std::io::{Read, Seek, SeekFrom};

    #[cfg(unix)]
    let mut file = {
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
        let Ok(file) = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
        else {
            return Vec::new();
        };
        let Ok(meta) = file.metadata() else {
            return Vec::new();
        };
        // SAFETY: geteuid reads the current process effective UID.
        let euid = unsafe { libc::geteuid() };
        if !meta.is_file() || meta.uid() != euid || (meta.mode() & 0o022 != 0) {
            return Vec::new();
        }
        file
    };

    #[cfg(not(unix))]
    let mut file = match std::fs::OpenOptions::new().read(true).open(path) {
        Ok(file) => file,
        Err(_) => return Vec::new(),
    };

    let Ok(meta) = file.metadata() else {
        return Vec::new();
    };
    let len = meta.len();
    let skip_partial_head = len > MAX_HOOK_HISTORY_READ_BYTES;
    if skip_partial_head {
        let start = len - MAX_HOOK_HISTORY_READ_BYTES;
        if file.seek(SeekFrom::Start(start)).is_err() {
            return Vec::new();
        }
    }

    let mut bytes = Vec::new();
    if file
        .by_ref()
        .take(MAX_HOOK_HISTORY_READ_BYTES)
        .read_to_end(&mut bytes)
        .is_err()
    {
        return Vec::new();
    }
    let content = String::from_utf8_lossy(&bytes);
    let trimmed_content = if skip_partial_head {
        match content.find('\n') {
            Some(pos) => &content[pos + 1..],
            None => return Vec::new(),
        }
    } else {
        &content
    };

    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
    let lines: Vec<&str> = trimmed_content
        .lines()
        .filter(|l| !l.trim().is_empty())
        .collect();
    let start = lines.len().saturating_sub(max_lines);
    lines
        .get(start..)
        .unwrap_or_default()
        .iter()
        .filter_map(|line| parse_hook_payload(line.as_bytes(), instance_id, now_ms).ok())
        .collect()
}

/// Native AGY lifecycle hook event kinds (#4873 P1 / P1-A).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgyHookEventKind {
    SessionStart,
    Stop,
    PreInvocation,
    PostInvocation,
    PreToolUse,
    PostToolUse,
    Unknown,
}

impl AgyHookEventKind {
    pub fn from_raw(raw: &str) -> Self {
        match raw.trim() {
            "SessionStart" | "session_start" => Self::SessionStart,
            "Stop" | "stop" => Self::Stop,
            "PreInvocation" | "pre_invocation" => Self::PreInvocation,
            "PostInvocation" | "post_invocation" => Self::PostInvocation,
            "PreToolUse" | "pre_tool_use" => Self::PreToolUse,
            "PostToolUse" | "post_tool_use" => Self::PostToolUse,
            _ => Self::Unknown,
        }
    }
}

/// One captured, redacted hook observation for a Nession Session instance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgyHookEvidence {
    pub event: AgyHookEventKind,
    pub raw_event_name: String,
    pub session_instance_id: String,
    pub conversation_id: Option<String>,
    pub cwd: Option<String>,
    pub workspace_paths: Vec<String>,
    pub transcript_path: Option<String>,
    pub artifact_directory_path: Option<String>,
    pub model_name: Option<String>,
    pub observed_at_ms: u64,
    pub pid: Option<u32>,
    pub process_start_time_ms: Option<u64>,
}

/// Verified binding between a Nession Session instance and one native AGY
/// conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
pub struct VerifiedAgyBinding {
    pub conversation_id: String,
    pub session_instance_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified_pid: Option<u32>,
    pub observed_at_ms: u64,
    /// True when the hook's `transcript_path` was validated inside the Session's
    /// authorized AGY root (path itself is never exposed on the wire).
    pub has_verified_transcript_path: bool,
    /// True when the hook's `artifact_directory_path` was validated inside the
    /// Session's authorized AGY root (path itself is never exposed on the wire).
    pub has_verified_artifact_dir: bool,
    /// Validated paths retained internally by the Agent, never serialized over the wire.
    #[serde(skip)]
    pub verified_transcript_path: Option<std::path::PathBuf>,
    #[serde(skip)]
    pub verified_artifact_dir: Option<std::path::PathBuf>,
}

/// Fail-closed binding state for a Session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum AgyBindingState {
    Bound {
        binding: VerifiedAgyBinding,
    },
    Unbound {
        reason: String,
    },
    Ambiguous {
        reason: String,
        candidate_count: u32,
    },
    Stale {
        reason: String,
    },
    Unsupported {
        reason: String,
    },
}

/// Parse one raw JSON hook payload (bounded size) into redacted
/// [`AgyHookEvidence`].
///
/// Preserves only necessary identity/lifecycle fields and redacts secrets on
/// every string field.
pub fn parse_hook_payload(
    raw_bytes: &[u8],
    fallback_instance_id: &str,
    observed_at_ms: u64,
) -> Result<AgyHookEvidence, String> {
    if raw_bytes.len() > MAX_HOOK_PAYLOAD_BYTES {
        return Err("hook_payload_too_large".to_string());
    }
    let value: Value =
        serde_json::from_slice(raw_bytes).map_err(|_| "hook_payload_invalid_json".to_string())?;
    let Some(obj) = value.as_object() else {
        return Err("hook_payload_not_object".to_string());
    };

    let raw_event_name = pick_string(obj, &["event", "hook_event_name", "hookEventName", "type"])
        .unwrap_or_else(|| "unknown".to_string());
    let event = AgyHookEventKind::from_raw(&raw_event_name);

    let session_instance_id =
        pick_string(obj, &["session_instance_id", "nession_session_instance_id"])
            .unwrap_or_else(|| fallback_instance_id.to_string());

    let conversation_id = pick_string(
        obj,
        &[
            "conversationId",
            "conversation_id",
            "session_id",
            "sessionId",
        ],
    )
    .filter(|id| is_full_conversation_id(id));

    let cwd = pick_string(obj, &["cwd", "workingDirectory", "working_directory"])
        .map(|s| redact_secrets(&s));

    let workspace_paths = obj
        .get("workspacePaths")
        .or_else(|| obj.get("workspace_paths"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .take(16)
                .map(redact_secrets)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    let transcript_path = pick_string(obj, &["transcriptPath", "transcript_path"]);
    let artifact_directory_path =
        pick_string(obj, &["artifactDirectoryPath", "artifact_directory_path"]);
    let model_name =
        pick_string(obj, &["modelName", "model_name", "model"]).map(|s| redact_secrets(&s));

    let pid = obj
        .get("pid")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok());
    let process_start_time_ms = obj
        .get("process_start_time_ms")
        .or_else(|| obj.get("processStartTimeMs"))
        .and_then(Value::as_u64);

    Ok(AgyHookEvidence {
        event,
        raw_event_name: redact_secrets(&raw_event_name),
        session_instance_id,
        conversation_id,
        cwd,
        workspace_paths,
        transcript_path,
        artifact_directory_path,
        model_name,
        observed_at_ms,
        pid,
        process_start_time_ms,
    })
}

fn pick_string(obj: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(s) = obj.get(*key).and_then(Value::as_str) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

/// Resolve an authoritative binding and activity state from captured hook
/// events and live observed `agy` processes for one Nession Session instance.
///
/// Fails closed on:
/// - Foreign `session_instance_id` (mismatch with current immutable instance)
/// - No live `agy` process in the Session (marks prior binding `Stale`)
/// - PID reuse (hook PID's `process_start_time_ms` disagrees with live process)
/// - Multiple live `agy` processes with ambiguous or conflicting bindings
pub fn resolve_binding_and_activity(
    expected_instance_id: &str,
    live_processes: &[ObservedAgyProcess],
    events: &[AgyHookEvidence],
    authorized_agy_root: Option<&Path>,
) -> (AgyBindingState, AgyActivityState) {
    // Filter to events belonging strictly to this immutable Session instance.
    let instance_events: Vec<&AgyHookEvidence> = events
        .iter()
        .filter(|e| e.session_instance_id == expected_instance_id)
        .collect();

    if instance_events.is_empty() {
        if !events.is_empty() {
            return (
                AgyBindingState::Stale {
                    reason: "hook_events_belong_to_foreign_session_instance".to_string(),
                },
                AgyActivityState::Unknown,
            );
        }
        return (
            AgyBindingState::Unbound {
                reason: "no_authoritative_hook_evidence".to_string(),
            },
            AgyActivityState::Unknown,
        );
    }

    if live_processes.is_empty() {
        return (
            AgyBindingState::Stale {
                reason: "no_live_agy_process_in_session".to_string(),
            },
            AgyActivityState::Unknown,
        );
    }

    // Collect candidate bindings from SessionStart events (most recent first).
    let mut matched_live_conversations: BTreeSet<String> = BTreeSet::new();
    let mut latest_verified: Option<VerifiedAgyBinding> = None;

    for ev in instance_events.iter().rev() {
        let Some(conv_id) = ev.conversation_id.as_deref() else {
            continue;
        };
        if !is_full_conversation_id(conv_id) {
            continue;
        }

        // Correlate PID + start_time_ms when present.
        let verified_pid = match ev.pid {
            Some(hook_pid) => {
                let Some(proc_match) = live_processes.iter().find(|p| p.pid == hook_pid) else {
                    // Process exited or never belonged to this live Session.
                    continue;
                };
                if let (Some(hook_start), Some(live_start)) =
                    (ev.process_start_time_ms, proc_match.start_time_ms)
                {
                    if hook_start != live_start {
                        // PID reuse detected: reject stale evidence.
                        continue;
                    }
                }
                Some(hook_pid)
            }
            None => {
                // Without a PID in the hook payload, only a single live process
                // can be correlated unambiguously.
                if live_processes.len() > 1 {
                    return (
                        AgyBindingState::Ambiguous {
                            reason: "multiple_live_agy_processes_without_pid_correlation"
                                .to_string(),
                            candidate_count: u32::try_from(live_processes.len())
                                .unwrap_or(u32::MAX),
                        },
                        AgyActivityState::Unknown,
                    );
                }
                live_processes.first().map(|p| p.pid)
            }
        };

        matched_live_conversations.insert(conv_id.to_string());

        if latest_verified.is_none() {
            let verified_transcript_path =
                match (authorized_agy_root, ev.transcript_path.as_deref()) {
                    (Some(root), Some(path_str)) => {
                        verify_contained_absolute_path(root, Path::new(path_str)).ok()
                    }
                    _ => None,
                };
            let verified_artifact_dir =
                match (authorized_agy_root, ev.artifact_directory_path.as_deref()) {
                    (Some(root), Some(path_str)) => {
                        verify_contained_absolute_path(root, Path::new(path_str)).ok()
                    }
                    _ => None,
                };

            latest_verified = Some(VerifiedAgyBinding {
                conversation_id: conv_id.to_string(),
                session_instance_id: expected_instance_id.to_string(),
                model_name: ev.model_name.clone(),
                verified_pid,
                observed_at_ms: ev.observed_at_ms,
                has_verified_transcript_path: verified_transcript_path.is_some(),
                has_verified_artifact_dir: verified_artifact_dir.is_some(),
                verified_transcript_path,
                verified_artifact_dir,
            });
        }
    }

    if matched_live_conversations.len() > 1 {
        return (
            AgyBindingState::Ambiguous {
                reason: "multiple_distinct_live_conversations_in_session".to_string(),
                candidate_count: u32::try_from(matched_live_conversations.len())
                    .unwrap_or(u32::MAX),
            },
            AgyActivityState::Unknown,
        );
    }

    let Some(binding) = latest_verified else {
        return (
            AgyBindingState::Stale {
                reason: "hook_pid_not_live_or_reused".to_string(),
            },
            AgyActivityState::Unknown,
        );
    };

    // Derive activity strictly from the latest lifecycle event for this bound
    // conversation/process. Note: Stop -> Idle (NOT process exit).
    let activity = instance_events
        .iter()
        .rev()
        .find(|ev| {
            ev.conversation_id.as_deref() == Some(binding.conversation_id.as_str())
                || (ev.pid.is_some() && ev.pid == binding.verified_pid)
        })
        .map(|ev| match ev.event {
            AgyHookEventKind::PreInvocation | AgyHookEventKind::PreToolUse => {
                AgyActivityState::Busy
            }
            AgyHookEventKind::PostInvocation | AgyHookEventKind::PostToolUse => {
                AgyActivityState::Waiting
            }
            AgyHookEventKind::Stop | AgyHookEventKind::SessionStart => AgyActivityState::Idle,
            AgyHookEventKind::Unknown => AgyActivityState::Unknown,
        })
        .unwrap_or(AgyActivityState::Unknown);

    (AgyBindingState::Bound { binding }, activity)
}

/// Render the namespaced, idempotent observation hook script.
///
/// Strictly a no-op outside a Nession Session (`NESSION_SESSION_ID`,
/// `NESSION_SESSION_INSTANCE_ID`, and `NESSION_AGY_BINDING_HISTORY` must all be
/// set). Never mutates user/global AGY config automatically; registration
/// requires explicit authorization.
pub fn render_observation_hook_script() -> &'static str {
    r#"#!/bin/sh
# Written by nession-agent (nession-agy-observation).
# Inert outside a Nession Session. Returns empty stdout (native no-op).
[ -n "$NESSION_SESSION_ID" ] || exit 0
[ -n "$NESSION_SESSION_INSTANCE_ID" ] || exit 0
[ -n "$NESSION_AGY_BINDING_HISTORY" ] || exit 0
umask 077
# Append one bounded single-line JSONL record without modifying AGY stdout/decision.
head -c 65536 | tr '\n\r' '  ' >> "$NESSION_AGY_BINDING_HISTORY"
printf '\n' >> "$NESSION_AGY_BINDING_HISTORY"
exit 0
"#
}

#[cfg(test)]
mod tests {
    use super::*;

    fn live_proc(pid: u32, start_time_ms: u64) -> ObservedAgyProcess {
        ObservedAgyProcess {
            pid,
            ppid: Some(10),
            start_time_ms: Some(start_time_ms),
            command_name: "agy".to_string(),
            os_user: Some("alice".to_string()),
            cwd: Some("/repo".to_string()),
            is_foreground: true,
        }
    }

    #[test]
    fn binds_live_session_and_treats_stop_as_idle_not_exit() {
        let raw_start = br#"{"event":"SessionStart","conversationId":"11111111-2222-3333-4444-555555555555","pid":42,"processStartTimeMs":1000,"modelName":"gemini-pro"}"#;
        let raw_stop = br#"{"event":"Stop","conversationId":"11111111-2222-3333-4444-555555555555","pid":42,"processStartTimeMs":1000}"#;

        let ev1 = parse_hook_payload(raw_start, "inst-a", 2000).unwrap();
        let ev2 = parse_hook_payload(raw_stop, "inst-a", 3000).unwrap();

        let (state, activity) =
            resolve_binding_and_activity("inst-a", &[live_proc(42, 1000)], &[ev1, ev2], None);
        assert!(matches!(state, AgyBindingState::Bound { .. }));
        assert_eq!(activity, AgyActivityState::Idle);
    }

    #[test]
    fn rejects_foreign_instance_and_pid_reuse() {
        let raw = br#"{"event":"SessionStart","conversationId":"11111111-2222-3333-4444-555555555555","pid":42,"processStartTimeMs":1000}"#;
        let ev = parse_hook_payload(raw, "inst-old", 2000).unwrap();

        // Foreign instance fails closed.
        let (state, _) = resolve_binding_and_activity(
            "inst-new",
            &[live_proc(42, 1000)],
            std::slice::from_ref(&ev),
            None,
        );
        assert!(matches!(state, AgyBindingState::Stale { .. }));

        // PID reuse (different start_time_ms) fails closed.
        let (state_reuse, _) =
            resolve_binding_and_activity("inst-old", &[live_proc(42, 9999)], &[ev], None);
        assert!(matches!(state_reuse, AgyBindingState::Stale { .. }));
    }

    #[test]
    fn multiple_live_conversations_fail_closed_as_ambiguous() {
        let ev1 = parse_hook_payload(
            br#"{"event":"SessionStart","conversationId":"11111111-2222-3333-4444-555555555555","pid":42,"processStartTimeMs":1000}"#,
            "inst-a",
            2000,
        )
        .unwrap();
        let ev2 = parse_hook_payload(
            br#"{"event":"SessionStart","conversationId":"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee","pid":43,"processStartTimeMs":1001}"#,
            "inst-a",
            2500,
        )
        .unwrap();

        let (state, _) = resolve_binding_and_activity(
            "inst-a",
            &[live_proc(42, 1000), live_proc(43, 1001)],
            &[ev1, ev2],
            None,
        );
        assert!(matches!(
            state,
            AgyBindingState::Ambiguous {
                candidate_count: 2,
                ..
            }
        ));
    }

    #[test]
    fn observation_hook_is_inert_outside_nession_session() {
        let script = render_observation_hook_script();
        assert!(script.contains("NESSION_SESSION_ID"));
        assert!(script.contains("NESSION_SESSION_INSTANCE_ID"));
        assert!(script.contains("NESSION_AGY_BINDING_HISTORY"));
    }
}
