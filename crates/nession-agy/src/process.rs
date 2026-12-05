//! P1: Session-scoped process observation and status separation for `agy` (#4873).
//!
//! Separates capability presence (`installed`, `available`, `relevant`, `active`)
//! from runtime observations (`process_live`, `conversation_bound`, `activity`).
//! Native `conversations list` "active" means opened, not busy; file `mtime`
//! never implies `Busy`.

use serde::{Deserialize, Serialize};

use crate::compat::AvailabilityState;

/// Activity state of a live `agy` process in a Session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgyActivityState {
    Busy,
    Idle,
    Waiting,
    Unknown,
}

/// One observed process inside a Nession Session's process tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
pub struct ObservedAgyProcess {
    pub pid: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ppid: Option<u32>,
    /// OS process start timestamp (milliseconds since epoch) for PID reuse
    /// verification.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_time_ms: Option<u64>,
    pub command_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os_user: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    pub is_foreground: bool,
}

/// Separated capability + runtime status projection (#4873 P1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
pub struct AgyRuntimeSummary {
    /// Whether `agy` is installed in the Session's effective PATH.
    pub installed: AvailabilityState,
    /// Whether `agy` is available for supported read-only P1 operations.
    pub available: AvailabilityState,
    /// Whether AGY is relevant to this Session (live process, bound conversation,
    /// or discovered native history).
    pub relevant: bool,
    /// Whether an `agy` process is actively occupying the Session foreground.
    pub active: bool,
    /// Whether any `agy` process is currently live in this Session instance.
    pub process_live: bool,
    /// Number of live `agy` processes observed in this Session instance.
    pub live_process_count: u32,
    /// Whether an authoritative native Conversation ID is bound to this Session.
    pub conversation_bound: bool,
    /// Observed activity state (`Unknown` when no authoritative activity signal exists).
    pub activity: AgyActivityState,
}

/// Returns true iff `command` names the native `agy` binary (exact basename match).
pub fn is_agy_command(command: &str) -> bool {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return false;
    }
    let basename = trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed);
    basename == "agy" || basename == "agy.exe"
}

/// Filter observed Session processes to live `agy` processes matching the
/// Session's effective OS user (when known).
pub fn filter_session_agy_processes(
    processes: &[ObservedAgyProcess],
    expected_os_user: Option<&str>,
) -> Vec<ObservedAgyProcess> {
    processes
        .iter()
        .filter(|p| is_agy_command(&p.command_name))
        .filter(|p| match (expected_os_user, p.os_user.as_deref()) {
            (Some(expected), Some(actual)) => expected == actual,
            _ => true,
        })
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_exact_agy_binary_only() {
        assert!(is_agy_command("agy"));
        assert!(is_agy_command("/Users/admin/.local/bin/agy"));
        assert!(!is_agy_command("agy-wrapper"));
        assert!(!is_agy_command("shaggy"));
        assert!(!is_agy_command("claude"));
        assert!(!is_agy_command(""));
    }

    #[test]
    fn filters_by_os_user_when_known() {
        let procs = vec![
            ObservedAgyProcess {
                pid: 100,
                ppid: Some(10),
                start_time_ms: Some(1000),
                command_name: "/usr/local/bin/agy".to_string(),
                os_user: Some("alice".to_string()),
                cwd: Some("/work".to_string()),
                is_foreground: true,
            },
            ObservedAgyProcess {
                pid: 101,
                ppid: Some(10),
                start_time_ms: Some(1001),
                command_name: "agy".to_string(),
                os_user: Some("bob".to_string()),
                cwd: Some("/work".to_string()),
                is_foreground: false,
            },
        ];
        let matched = filter_session_agy_processes(&procs, Some("alice"));
        assert_eq!(matched.len(), 1);
        assert_eq!(matched[0].pid, 100);
    }
}
