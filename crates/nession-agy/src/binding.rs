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

use std::collections::BTreeMap;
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

/// Maximum bytes accepted from a local AGY daemon discovery file (`cli*.json`).
const MAX_DAEMON_FILE_BYTES: u64 = 16 * 1024;

/// Maximum bounded characters preserved for `lastUserInput` on hook evidence.
const MAX_LAST_USER_INPUT_CHARS: usize = 512;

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_conversation_id: Option<String>,
    pub cwd: Option<String>,
    pub workspace_paths: Vec<String>,
    pub transcript_path: Option<String>,
    pub artifact_directory_path: Option<String>,
    pub model_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fully_idle: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_user_input: Option<String>,
    pub observed_at_ms: u64,
    pub pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ppid: Option<u32>,
    pub process_start_time_ms: Option<u64>,
}

impl AgyHookEvidence {
    /// True when the hook belongs to a child subagent conversation rather than
    /// the Session's top-level conversation.
    pub fn is_subagent_event(&self) -> bool {
        matches!(
            (&self.root_conversation_id, &self.conversation_id),
            (Some(root), Some(conv)) if root != conv
        )
    }

    /// Top-level conversation ID (`rootConversationId` preferred, falling back
    /// to `conversationId` when absent).
    pub fn top_level_conversation_id(&self) -> Option<&str> {
        self.root_conversation_id
            .as_deref()
            .or(self.conversation_id.as_deref())
    }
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
    let Some(outer) = value.as_object() else {
        return Err("hook_payload_not_object".to_string());
    };
    let nested = outer.get("payload").and_then(Value::as_object);
    let pick_str = |keys: &[&str]| {
        pick_string(outer, keys).or_else(|| nested.and_then(|n| pick_string(n, keys)))
    };
    let pick_val = |keys: &[&str]| -> Option<&Value> {
        for key in keys {
            if let Some(v) = outer.get(*key) {
                return Some(v);
            }
        }
        if let Some(n) = nested {
            for key in keys {
                if let Some(v) = n.get(*key) {
                    return Some(v);
                }
            }
        }
        None
    };

    let raw_event_name = pick_str(&["event", "hook_event_name", "hookEventName", "type"])
        .unwrap_or_else(|| "unknown".to_string());
    let event = AgyHookEventKind::from_raw(&raw_event_name);

    let session_instance_id = pick_str(&["session_instance_id", "nession_session_instance_id"])
        .unwrap_or_else(|| fallback_instance_id.to_string());

    let conversation_id = pick_str(&[
        "conversationId",
        "conversation_id",
        "session_id",
        "sessionId",
    ])
    .filter(|id| is_full_conversation_id(id));

    let root_conversation_id = pick_str(&["rootConversationId", "root_conversation_id"])
        .filter(|id| is_full_conversation_id(id));

    let cwd =
        pick_str(&["cwd", "workingDirectory", "working_directory"]).map(|s| redact_secrets(&s));

    let workspace_paths = pick_val(&["workspacePaths", "workspace_paths"])
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .take(16)
                .map(redact_secrets)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    let transcript_path = pick_str(&["transcriptPath", "transcript_path"]);
    let artifact_directory_path = pick_str(&["artifactDirectoryPath", "artifact_directory_path"]);
    let model_name = pick_str(&["modelName", "model_name", "model"]).map(|s| redact_secrets(&s));
    let fully_idle = pick_val(&["fullyIdle", "fully_idle"]).and_then(Value::as_bool);
    let last_user_input = pick_str(&["lastUserInput", "last_user_input"]).map(|s| {
        let redacted = redact_secrets(&s);
        redacted
            .chars()
            .take(MAX_LAST_USER_INPUT_CHARS)
            .collect::<String>()
    });

    let stamped_observed_at_ms = pick_val(&["observed_at_ms", "observedAtMs"])
        .and_then(Value::as_u64)
        .unwrap_or(observed_at_ms);

    let pid = outer
        .get("pid")
        .or_else(|| nested.and_then(|n| n.get("pid")))
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok());
    let ppid = pick_val(&["ppid", "parent_pid"])
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok());
    let process_start_time_ms =
        pick_val(&["process_start_time_ms", "processStartTimeMs"]).and_then(Value::as_u64);

    Ok(AgyHookEvidence {
        event,
        raw_event_name: redact_secrets(&raw_event_name),
        session_instance_id,
        conversation_id,
        root_conversation_id,
        cwd,
        workspace_paths,
        transcript_path,
        artifact_directory_path,
        model_name,
        fully_idle,
        last_user_input,
        observed_at_ms: stamped_observed_at_ms,
        pid,
        ppid,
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

fn read_daemon_json_pid(path: &Path) -> Option<u32> {
    use std::io::Read;

    #[cfg(unix)]
    let mut file = {
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
        let file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
            .ok()?;
        let meta = file.metadata().ok()?;
        // SAFETY: geteuid reads the current process effective UID.
        let euid = unsafe { libc::geteuid() };
        if !meta.is_file()
            || meta.uid() != euid
            || (meta.mode() & 0o022 != 0)
            || meta.len() > MAX_DAEMON_FILE_BYTES
        {
            return None;
        }
        file
    };

    #[cfg(not(unix))]
    let mut file = {
        let file = std::fs::OpenOptions::new().read(true).open(path).ok()?;
        let meta = file.metadata().ok()?;
        if !meta.is_file() || meta.len() > MAX_DAEMON_FILE_BYTES {
            return None;
        }
        file
    };

    let mut bytes = Vec::new();
    file.by_ref()
        .take(MAX_DAEMON_FILE_BYTES)
        .read_to_end(&mut bytes)
        .ok()?;
    let value: Value = serde_json::from_slice(&bytes).ok()?;
    value
        .get("pid")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
}

/// Read the PID recorded in `<app_data_root>/daemon/cli-server.json`, if valid.
/// Callers must verify OS liveness via `process_start(pid)` so stale files never
/// trigger false cross-talk fencing.
pub fn read_shared_server_pid(app_data_root: &Path) -> Option<u32> {
    read_daemon_json_pid(&app_data_root.join("daemon/cli-server.json"))
}

/// True when a standalone `daemon/cli_*.json` discovery file (excluding
/// `cli-server.json`) matches `pid`.
pub fn has_standalone_daemon_file_for_pid(app_data_root: &Path, pid: u32) -> bool {
    let daemon_dir = app_data_root.join("daemon");
    let Ok(entries) = std::fs::read_dir(&daemon_dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if name_str == "cli-server.json"
            || !name_str.starts_with("cli_")
            || !name_str.ends_with(".json")
        {
            continue;
        }
        if read_daemon_json_pid(&entry.path()) == Some(pid) {
            return true;
        }
    }
    false
}

/// Resolve an authoritative binding and activity state from captured hook
/// events and live observed `agy` processes for one Nession Session instance.
pub fn resolve_binding_and_activity(
    expected_instance_id: &str,
    live_processes: &[ObservedAgyProcess],
    events: &[AgyHookEvidence],
    authorized_agy_root: Option<&Path>,
) -> (AgyBindingState, AgyActivityState) {
    resolve_binding_and_activity_with_shared_server(
        expected_instance_id,
        live_processes,
        events,
        authorized_agy_root,
        None,
    )
}

/// Same as [`resolve_binding_and_activity`], additionally fencing hooks that
/// may have executed under a live shared `agy server` daemon (where hook env
/// reflects the daemon rather than the attaching tmux Session).
///
/// Fails closed on:
/// - Foreign `session_instance_id` (mismatch with current immutable instance)
/// - No live `agy` process in the Session (marks prior binding `Stale`)
/// - PID reuse (hook PID's `process_start_time_ms` disagrees with live process)
/// - Live shared server cross-talk (hook `pid`/`ppid` matches shared server PID,
///   or pane `agy` process lacks a standalone `daemon/cli_*.json` while a
///   shared server is live)
/// - Multiple live `agy` processes with distinct bindings (`Ambiguous`)
///
/// Subagent events (`conversationId != rootConversationId`) are filtered out of
/// top-level binding and activity transitions. In-process switches (`/resume`,
/// `/switch`, `/clear`, `/fork`) on the same live `(pid, start_time_ms)` bind
/// cleanly to the latest top-level `rootConversationId`.
pub fn resolve_binding_and_activity_with_shared_server(
    expected_instance_id: &str,
    live_processes: &[ObservedAgyProcess],
    events: &[AgyHookEvidence],
    authorized_agy_root: Option<&Path>,
    live_shared_server_pid: Option<u32>,
) -> (AgyBindingState, AgyActivityState) {
    resolve_binding_and_activity_with_context(
        expected_instance_id,
        live_processes,
        events,
        authorized_agy_root,
        live_shared_server_pid,
        None,
    )
}

/// Extended resolver accepting optional per-process descendant PID sets so
/// hooks spawned by a child helper under an isolated `agy --no-server` process
/// still correlate strictly to their owning pane process (never matching a
/// shared `agy server` PID or foreign instance).
pub fn resolve_binding_and_activity_with_context(
    expected_instance_id: &str,
    live_processes: &[ObservedAgyProcess],
    events: &[AgyHookEvidence],
    authorized_agy_root: Option<&Path>,
    live_shared_server_pid: Option<u32>,
    process_descendants: Option<&BTreeMap<u32, Vec<u32>>>,
) -> (AgyBindingState, AgyActivityState) {
    // Filter to events belonging strictly to this immutable Session instance.
    let instance_events: Vec<&AgyHookEvidence> = events
        .iter()
        .filter(|e| e.session_instance_id == expected_instance_id)
        .collect();

    if let Some(server_pid) = live_shared_server_pid {
        let hook_from_shared_server = instance_events
            .iter()
            .any(|e| e.ppid == Some(server_pid) || e.pid == Some(server_pid));
        let unisolated_attached_tui = authorized_agy_root.is_some_and(|root| {
            live_processes.iter().any(|p| {
                if p.pid == server_pid {
                    return false;
                }
                if has_standalone_daemon_file_for_pid(root, p.pid) {
                    return false;
                }
                // Check direct descendants (e.g. embedded language server spawned by --no-server).
                let has_descendant_daemon = process_descendants
                    .and_then(|map| map.get(&p.pid))
                    .is_some_and(|descendants| {
                        descendants.iter().any(|&dpid| {
                            dpid != server_pid && has_standalone_daemon_file_for_pid(root, dpid)
                        })
                    });
                !has_descendant_daemon
            })
        });
        if hook_from_shared_server || unisolated_attached_tui {
            return (
                AgyBindingState::Unbound {
                    reason: "shared_server_hook_crosstalk_fenced".to_string(),
                },
                AgyActivityState::Unknown,
            );
        }
    }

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

    // Track ONLY the latest valid top-level binding per live `(pid, start_time_ms)`
    // so in-process conversation switches (`/resume`, `/switch`, `/clear`, `/fork`)
    // cleanly supersede earlier conversations instead of causing permanent Ambiguous.
    let mut latest_by_pid: BTreeMap<u32, VerifiedAgyBinding> = BTreeMap::new();
    let mut saw_top_level_event = false;

    for ev in instance_events.iter().rev() {
        if ev.is_subagent_event() {
            continue;
        }
        let Some(conv_id) = ev.top_level_conversation_id() else {
            continue;
        };
        if !is_full_conversation_id(conv_id) {
            continue;
        }
        saw_top_level_event = true;

        // Correlate PID + start_time_ms when present; fall back to `ppid` match
        // or single-live-process attribution when `pid` is absent (real AGY hook
        // stdin omits `pid`).
        let verified_pid = match ev.pid {
            Some(hook_pid) => {
                let Some(proc_match) = live_processes.iter().find(|p| p.pid == hook_pid) else {
                    continue;
                };
                if let (Some(hook_start), Some(live_start)) =
                    (ev.process_start_time_ms, proc_match.start_time_ms)
                {
                    if hook_start != live_start {
                        continue;
                    }
                }
                hook_pid
            }
            None => {
                let lineage_match = ev.ppid.and_then(|ppid| {
                    live_processes.iter().find(|p| p.pid == ppid).or_else(|| {
                        let map = process_descendants?;
                        live_processes.iter().find(|p| {
                            map.get(&p.pid)
                                .is_some_and(|descendants| descendants.contains(&ppid))
                        })
                    })
                });
                if let Some(matched) = lineage_match {
                    matched.pid
                } else if live_processes.len() > 1 {
                    return (
                        AgyBindingState::Ambiguous {
                            reason: "multiple_live_agy_processes_without_pid_correlation"
                                .to_string(),
                            candidate_count: u32::try_from(live_processes.len())
                                .unwrap_or(u32::MAX),
                        },
                        AgyActivityState::Unknown,
                    );
                } else if let Some(only) = live_processes.first() {
                    only.pid
                } else {
                    continue;
                }
            }
        };

        if latest_by_pid.contains_key(&verified_pid) {
            // A newer top-level event already bound this live process.
            continue;
        }

        let verified_transcript_path = match (authorized_agy_root, ev.transcript_path.as_deref()) {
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

        latest_by_pid.insert(
            verified_pid,
            VerifiedAgyBinding {
                conversation_id: conv_id.to_string(),
                session_instance_id: expected_instance_id.to_string(),
                model_name: ev.model_name.clone(),
                verified_pid: Some(verified_pid),
                observed_at_ms: ev.observed_at_ms,
                has_verified_transcript_path: verified_transcript_path.is_some(),
                has_verified_artifact_dir: verified_artifact_dir.is_some(),
                verified_transcript_path,
                verified_artifact_dir,
            },
        );
    }

    if latest_by_pid.len() > 1 {
        return (
            AgyBindingState::Ambiguous {
                reason: "multiple_distinct_live_conversations_in_session".to_string(),
                candidate_count: u32::try_from(latest_by_pid.len()).unwrap_or(u32::MAX),
            },
            AgyActivityState::Unknown,
        );
    }

    let Some(binding) = latest_by_pid.into_values().next() else {
        return if saw_top_level_event {
            (
                AgyBindingState::Stale {
                    reason: "hook_pid_not_live_or_reused".to_string(),
                },
                AgyActivityState::Unknown,
            )
        } else {
            (
                AgyBindingState::Unbound {
                    reason: "no_authoritative_hook_evidence".to_string(),
                },
                AgyActivityState::Unknown,
            )
        };
    };

    // Derive activity strictly from the latest non-subagent lifecycle event for
    // this bound conversation/process. Note: PostInvocation/PostToolUse are
    // mid-turn Busy transitions; Stop with fullyIdle=false remains Busy;
    // Stop with fullyIdle=true (or omitted) is Idle (NOT process exit).
    let activity = instance_events
        .iter()
        .rev()
        .filter(|ev| !ev.is_subagent_event())
        .find(|ev| {
            ev.top_level_conversation_id() == Some(binding.conversation_id.as_str())
                || (ev.pid.is_some() && ev.pid == binding.verified_pid)
                || (ev.pid.is_none() && ev.ppid.is_some() && ev.ppid == binding.verified_pid)
        })
        .map(|ev| match ev.event {
            AgyHookEventKind::PreInvocation
            | AgyHookEventKind::PostInvocation
            | AgyHookEventKind::PreToolUse
            | AgyHookEventKind::PostToolUse => AgyActivityState::Busy,
            AgyHookEventKind::Stop => {
                if ev.fully_idle == Some(false) {
                    AgyActivityState::Busy
                } else {
                    AgyActivityState::Idle
                }
            }
            AgyHookEventKind::SessionStart => AgyActivityState::Idle,
            AgyHookEventKind::Unknown => AgyActivityState::Unknown,
        })
        .unwrap_or(AgyActivityState::Unknown);

    (AgyBindingState::Bound { binding }, activity)
}

/// Render the namespaced, idempotent observation hook script.
///
/// Strictly a no-op outside a Nession Session (`NESSION_SESSION_ID`,
/// `NESSION_SESSION_INSTANCE_ID`, and `NESSION_AGY_BINDING_HISTORY` must all be
/// set). Stamps `nession_session_instance_id`, `hook_pid`, `ppid`, and
/// `observed_at_ms` into a single `<= 4 KiB` atomic POSIX `O_APPEND` JSONL line.
pub fn render_observation_hook_script() -> &'static str {
    r#"#!/bin/sh
# Written by nession-agent (nession-agy-observation).
# Inert outside a Nession Session. Returns empty stdout (native no-op).
[ -n "$NESSION_SESSION_ID" ] || exit 0
[ -n "$NESSION_SESSION_INSTANCE_ID" ] || exit 0
[ -n "$NESSION_AGY_BINDING_HISTORY" ] || exit 0
umask 077
inst=$(printf '%s' "$NESSION_SESSION_INSTANCE_ID" | tr -cd 'A-Za-z0-9_-' | cut -c1-96)
[ -n "$inst" ] || exit 0
ppid="${PPID:-0}"
case "$ppid" in ''|*[!0-9]*) ppid=0 ;; esac
ts_ms="$(date +%s)000"
raw=$(head -c 3584 | tr '\n\r' '  ')
# Trim leading and trailing ASCII whitespace.
raw=${raw#"${raw%%[![:space:]]*}"}
raw=${raw%"${raw##*[![:space:]]}"}
case "$raw" in
  "{}")
    printf '{"nession_session_instance_id":"%s","hook_pid":%s,"ppid":%s,"observed_at_ms":%s}\n' "$inst" "$$" "$ppid" "$ts_ms" >> "$NESSION_AGY_BINDING_HISTORY"
    ;;
  "{"*"}")
    rest=${raw#\{}
    printf '{"nession_session_instance_id":"%s","hook_pid":%s,"ppid":%s,"observed_at_ms":%s,%s\n' "$inst" "$$" "$ppid" "$ts_ms" "$rest" >> "$NESSION_AGY_BINDING_HISTORY"
    ;;
  *)
    head -c 61952 > /dev/null 2>&1 || true
    printf '{"nession_session_instance_id":"%s","hook_pid":%s,"ppid":%s,"observed_at_ms":%s,"truncated":true}\n' "$inst" "$$" "$ppid" "$ts_ms" >> "$NESSION_AGY_BINDING_HISTORY"
    ;;
esac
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
        assert!(script.contains("hook_pid"));
        assert!(script.contains("observed_at_ms"));
    }

    #[test]
    fn subagent_events_do_not_poison_binding_or_flip_parent_idle() {
        let root_id = "11111111-2222-3333-4444-555555555555";
        let sub_id = "bbbbbbbb-cccc-dddd-eeee-ffffffffffff";
        let ev_parent_start = parse_hook_payload(
            format!(
                r#"{{"hookEventName":"PreInvocation","conversationId":"{root_id}","rootConversationId":"{root_id}","pid":42,"processStartTimeMs":1000}}"#
            )
            .as_bytes(),
            "inst-a",
            1000,
        )
        .unwrap();
        let ev_sub_start = parse_hook_payload(
            format!(
                r#"{{"hookEventName":"SessionStart","conversationId":"{sub_id}","rootConversationId":"{root_id}","pid":42,"processStartTimeMs":1000}}"#
            )
            .as_bytes(),
            "inst-a",
            1500,
        )
        .unwrap();
        let ev_sub_stop = parse_hook_payload(
            format!(
                r#"{{"hookEventName":"Stop","conversationId":"{sub_id}","rootConversationId":"{root_id}","fullyIdle":true,"pid":42,"processStartTimeMs":1000}}"#
            )
            .as_bytes(),
            "inst-a",
            2000,
        )
        .unwrap();
        assert!(ev_sub_start.is_subagent_event());
        assert!(!ev_parent_start.is_subagent_event());

        let (state, activity) = resolve_binding_and_activity(
            "inst-a",
            &[live_proc(42, 1000)],
            &[ev_parent_start, ev_sub_start, ev_sub_stop],
            None,
        );
        match state {
            AgyBindingState::Bound { binding } => assert_eq!(binding.conversation_id, root_id),
            other => panic!("expected Bound to root conversation, got {other:?}"),
        }
        assert_eq!(activity, AgyActivityState::Busy);
    }

    #[test]
    fn same_pid_in_process_switch_rebinds_to_latest_conversation() {
        let conv_a = "11111111-2222-3333-4444-555555555555";
        let conv_b = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
        let ev_a = parse_hook_payload(
            format!(
                r#"{{"hookEventName":"SessionStart","conversationId":"{conv_a}","rootConversationId":"{conv_a}","pid":42,"processStartTimeMs":1000}}"#
            )
            .as_bytes(),
            "inst-a",
            1000,
        )
        .unwrap();
        let ev_b = parse_hook_payload(
            format!(
                r#"{{"hookEventName":"PreInvocation","conversationId":"{conv_b}","rootConversationId":"{conv_b}","pid":42,"processStartTimeMs":1000}}"#
            )
            .as_bytes(),
            "inst-a",
            2000,
        )
        .unwrap();

        let (state, activity) =
            resolve_binding_and_activity("inst-a", &[live_proc(42, 1000)], &[ev_a, ev_b], None);
        match state {
            AgyBindingState::Bound { binding } => assert_eq!(binding.conversation_id, conv_b),
            other => panic!("expected rebound to conv_b, got {other:?}"),
        }
        assert_eq!(activity, AgyActivityState::Busy);
    }

    #[test]
    fn post_invocation_post_tool_use_and_stop_fully_idle_map_accurately() {
        let conv = "11111111-2222-3333-4444-555555555555";
        for (raw, expected) in [
            (
                format!(
                    r#"{{"hookEventName":"PostInvocation","conversationId":"{conv}","pid":42,"processStartTimeMs":1000}}"#
                ),
                AgyActivityState::Busy,
            ),
            (
                format!(
                    r#"{{"hookEventName":"PostToolUse","conversationId":"{conv}","pid":42,"processStartTimeMs":1000}}"#
                ),
                AgyActivityState::Busy,
            ),
            (
                format!(
                    r#"{{"hookEventName":"Stop","conversationId":"{conv}","fullyIdle":false,"pid":42,"processStartTimeMs":1000}}"#
                ),
                AgyActivityState::Busy,
            ),
            (
                format!(
                    r#"{{"hookEventName":"Stop","conversationId":"{conv}","fullyIdle":true,"pid":42,"processStartTimeMs":1000}}"#
                ),
                AgyActivityState::Idle,
            ),
        ] {
            let ev = parse_hook_payload(raw.as_bytes(), "inst-a", 1000).unwrap();
            let (state, activity) =
                resolve_binding_and_activity("inst-a", &[live_proc(42, 1000)], &[ev], None);
            assert!(matches!(state, AgyBindingState::Bound { .. }));
            assert_eq!(activity, expected, "raw={raw}");
        }
    }

    #[test]
    fn shared_server_hook_crosstalk_fails_closed_to_unbound() {
        let conv = "11111111-2222-3333-4444-555555555555";
        let ev = parse_hook_payload(
            format!(
                r#"{{"hookEventName":"SessionStart","conversationId":"{conv}","ppid":999,"observed_at_ms":1000}}"#
            )
            .as_bytes(),
            "inst-a",
            1000,
        )
        .unwrap();
        let (state, activity) = resolve_binding_and_activity_with_shared_server(
            "inst-a",
            &[live_proc(42, 1000)],
            &[ev],
            None,
            Some(999),
        );
        assert_eq!(
            state,
            AgyBindingState::Unbound {
                reason: "shared_server_hook_crosstalk_fenced".to_string()
            }
        );
        assert_eq!(activity, AgyActivityState::Unknown);
    }

    #[test]
    fn shared_server_and_standalone_daemon_files_are_detected() {
        let dir = tempfile::tempdir().unwrap();
        let daemon = dir.path().join("daemon");
        std::fs::create_dir_all(&daemon).unwrap();
        std::fs::write(daemon.join("cli-server.json"), r#"{"pid":777}"#).unwrap();
        std::fs::write(daemon.join("cli_63582.json"), r#"{"pid":42}"#).unwrap();
        assert_eq!(read_shared_server_pid(dir.path()), Some(777));
        assert!(has_standalone_daemon_file_for_pid(dir.path(), 42));
        assert!(!has_standalone_daemon_file_for_pid(dir.path(), 777));
        assert!(!has_standalone_daemon_file_for_pid(dir.path(), 99));
    }
}
