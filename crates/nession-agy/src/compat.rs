//! P0: Native Antigravity CLI (`agy`) runtime discovery and compatibility probe (#4873).
//!
//! ## Core invariants
//!
//! - Discover `agy` strictly in the **actual Session execution context** (using
//!   the Session's observed `PATH`, `HOME`, `cwd`, effective OS user, and
//!   Sandbox provenance). Never fall back to the Agent daemon's `PATH` or `HOME`.
//! - Distinguish `Absent`, `Unsupported`, `Unobservable`, and `Available`.
//!   Never infer feature support solely from a version string.
//! - Every probe is bounded (timeout + output byte cap) and non-mutating.
//! - Zero authentication logic: never discover credential paths, probe login
//!   state, launch OAuth, read token stores, or invoke model calls.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::process::Command;

use crate::security::sanitize_error_message;

/// Default timeout for bounded non-mutating CLI probes.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Maximum bytes read from a probe's stdout or stderr.
pub const PROBE_MAX_OUTPUT_BYTES: usize = 64 * 1024;

/// Four-way capability / binary availability state (#4873 P0).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AvailabilityState {
    /// Confirmed absent in the Session's effective execution context.
    Absent,
    /// Present, but the probed operation/flag/subcommand is not supported.
    Unsupported,
    /// Could not observe the Session execution context or complete the probe.
    Unobservable,
    /// Confirmed available via bounded, non-mutating probe.
    Available,
}

/// Environment provenance recorded for a Session-scoped discovery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EnvProvenance {
    /// Observed directly from the Session's own tmux/runtime environment.
    SessionObserved,
    /// The Session's environment could not be observed (never falls back to Agent daemon).
    Unobservable,
}

/// Session-scoped execution context passed to discovery and read-only CLI probes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionExecutionContext {
    pub effective_home: Option<PathBuf>,
    pub effective_path: Option<String>,
    pub effective_cwd: Option<PathBuf>,
    pub effective_os_user: Option<String>,
    pub sandbox_contained: Option<bool>,
    pub env_provenance: Option<EnvProvenance>,
}

fn default_unsupported_availability() -> AvailabilityState {
    AvailabilityState::Unsupported
}

/// Probed feature capabilities of a discovered `agy` binary.
///
/// Each field is derived from observed CLI help/probe output, never guessed
/// purely from version numbers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
pub struct ProbedCapabilities {
    pub conversations_list: AvailabilityState,
    pub conversations_list_limit_zero: AvailabilityState,
    pub acp_stdio: AvailabilityState,
    pub resume_flag: AvailabilityState,
    pub headless_stream_json: AvailabilityState,
    pub hooks_supported: AvailabilityState,
    /// Real-time bidirectional shared control (upstream #2906: authenticated
    /// scoped live-attach, single-writer arbitration, and structured approval
    /// arbitration). Defaults fail-closed to `Unsupported` when absent from
    /// legacy serialized reports.
    #[serde(default = "default_unsupported_availability")]
    pub shared_bidirectional_control: AvailabilityState,
}

impl ProbedCapabilities {
    pub fn all(state: AvailabilityState) -> Self {
        Self {
            conversations_list: state,
            conversations_list_limit_zero: state,
            acp_stdio: state,
            resume_flag: state,
            headless_stream_json: state,
            hooks_supported: state,
            shared_bidirectional_control: state,
        }
    }
}

/// Result of a Session-scoped P0 compatibility probe.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
pub struct CompatibilityReport {
    pub availability: AvailabilityState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binary_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_os_user: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox_contained: Option<bool>,
    pub env_provenance: EnvProvenance,
    pub capabilities: ProbedCapabilities,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub limitations: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub safe_error: Option<String>,
}

/// Locate the `agy` executable strictly within the provided `PATH` string.
///
/// Never inspects `std::env::var_os("PATH")` — if the Session's `PATH` is
/// unknown, callers must report `AvailabilityState::Unobservable`.
pub fn find_agy_in_path(path_env: &str) -> Option<PathBuf> {
    for dir in std::env::split_paths(path_env) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let candidate = dir.join("agy");
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Parse `agy --version` stdout into a clean version string (e.g. `"1.5.21"`).
pub fn parse_version_output(stdout: &str) -> Option<String> {
    let line = stdout.lines().map(str::trim).find(|l| !l.is_empty())?;
    // Accept both bare semver ("1.5.21") and prefixed forms ("agy 1.5.21" / "agy version 1.5.21").
    let candidate = line.split_whitespace().last()?.trim_start_matches('v');
    if candidate.chars().next().is_some_and(|c| c.is_ascii_digit()) && candidate.contains('.') {
        Some(candidate.to_string())
    } else {
        None
    }
}

/// Parse observed capabilities from captured `agy --help`,
/// `agy conversations list --help`, and `agy acp --help` outputs.
///
/// Pure and deterministic so versioned fixture tests can assert exact
/// compatibility classifications without spawning processes.
pub fn parse_capabilities_from_help(
    root_help: Option<&str>,
    conversations_list_help: Option<&str>,
    acp_help: Option<&str>,
) -> ProbedCapabilities {
    let conversations_list = match root_help {
        Some(text) if has_subcommand(text, "conversations") => match conversations_list_help {
            Some(list_text) if list_text.contains("conversations list") => {
                AvailabilityState::Available
            }
            Some(_) => AvailabilityState::Unsupported,
            None => AvailabilityState::Unobservable,
        },
        Some(_) => AvailabilityState::Unsupported,
        None => AvailabilityState::Unobservable,
    };

    let conversations_list_limit_zero = match conversations_list_help {
        Some(text) if text.contains("--limit") && text.contains("0 for all") => {
            AvailabilityState::Available
        }
        Some(text) if text.contains("--limit") => AvailabilityState::Unsupported,
        Some(_) => AvailabilityState::Unsupported,
        None => AvailabilityState::Unobservable,
    };

    let acp_stdio = match (root_help, acp_help) {
        (Some(root), Some(acp)) if has_subcommand(root, "acp") && acp.contains("--stdio") => {
            AvailabilityState::Available
        }
        (Some(root), _) if !has_subcommand(root, "acp") => AvailabilityState::Unsupported,
        (Some(_), Some(_)) => AvailabilityState::Unsupported,
        _ => AvailabilityState::Unobservable,
    };

    let resume_flag = match root_help {
        Some(text) if text.contains("--conversation") || text.contains("--resume") => {
            AvailabilityState::Available
        }
        Some(_) => AvailabilityState::Unsupported,
        None => AvailabilityState::Unobservable,
    };

    let headless_stream_json = match root_help {
        Some(text) if text.contains("--output-format") && text.contains("stream-json") => {
            AvailabilityState::Available
        }
        Some(_) => AvailabilityState::Unsupported,
        None => AvailabilityState::Unobservable,
    };

    // Native AGY hook delivery cannot be assumed from `--help` alone; it stays
    // Unobservable until verified via captured hook payload or explicit hook probe.
    let hooks_supported = AvailabilityState::Unobservable;

    // Real-time bidirectional shared control (upstream #2906) cannot be inferred
    // from `--help` output or version strings; remain fail-closed Unsupported
    // until all required upstream capabilities are explicitly proven.
    let shared_bidirectional_control = AvailabilityState::Unsupported;

    ProbedCapabilities {
        conversations_list,
        conversations_list_limit_zero,
        acp_stdio,
        resume_flag,
        headless_stream_json,
        hooks_supported,
        shared_bidirectional_control,
    }
}

fn has_subcommand(help_text: &str, name: &str) -> bool {
    help_text.lines().any(|line| {
        let trimmed = line.trim_start();
        trimmed.starts_with(name)
            && trimmed
                .as_bytes()
                .get(name.len())
                .is_some_and(u8::is_ascii_whitespace)
    })
}

/// Probe `agy` in the given Session execution context using bounded,
/// non-mutating commands.
///
/// Missing binary returns `AvailabilityState::Absent` (normal, not an error).
/// Unobservable Session context returns `AvailabilityState::Unobservable`
/// without falling back to the Agent daemon's `PATH` or `HOME`.
pub async fn probe_session_runtime(ctx: &SessionExecutionContext) -> CompatibilityReport {
    let env_provenance = ctx
        .env_provenance
        .clone()
        .unwrap_or(EnvProvenance::Unobservable);

    let base_report = |availability: AvailabilityState,
                       capabilities: ProbedCapabilities,
                       limitations: Vec<String>,
                       safe_error: Option<String>| CompatibilityReport {
        availability,
        binary_name: None,
        version: None,
        effective_os_user: ctx.effective_os_user.clone(),
        effective_cwd: ctx
            .effective_cwd
            .as_ref()
            .map(|p| p.to_string_lossy().to_string()),
        sandbox_contained: ctx.sandbox_contained,
        env_provenance: env_provenance.clone(),
        capabilities,
        limitations,
        safe_error,
    };

    let Some(path_env) = ctx.effective_path.as_deref() else {
        return base_report(
            AvailabilityState::Unobservable,
            ProbedCapabilities::all(AvailabilityState::Unobservable),
            vec!["session PATH is unobservable; refusing Agent daemon PATH fallback".to_string()],
            None,
        );
    };

    let Some(binary_path) = find_agy_in_path(path_env) else {
        return base_report(
            AvailabilityState::Absent,
            ProbedCapabilities::all(AvailabilityState::Absent),
            vec!["agy executable not found in Session PATH".to_string()],
            None,
        );
    };

    let version_out = run_bounded_probe(&binary_path, &["--version"], ctx).await;
    let version = match &version_out {
        Ok(out) => parse_version_output(out),
        Err(_) => None,
    };

    let root_help = run_bounded_probe(&binary_path, &["--help"], ctx).await.ok();
    let conv_list_help = run_bounded_probe(&binary_path, &["conversations", "list", "--help"], ctx)
        .await
        .ok();
    let acp_help = run_bounded_probe(&binary_path, &["acp", "--help"], ctx)
        .await
        .ok();

    let capabilities = parse_capabilities_from_help(
        root_help.as_deref(),
        conv_list_help.as_deref(),
        acp_help.as_deref(),
    );

    let mut limitations = Vec::new();
    if capabilities.hooks_supported == AvailabilityState::Unobservable {
        limitations.push(
            "native hook schema is unverified until captured from a live SessionStart event"
                .to_string(),
        );
    }
    if capabilities.conversations_list != AvailabilityState::Available {
        limitations.push("agy conversations list subcommand not confirmed available".to_string());
    }
    if capabilities.shared_bidirectional_control != AvailabilityState::Available {
        limitations.push(
            "real-time bidirectional shared control is unsupported (awaiting upstream #2906)"
                .to_string(),
        );
    }

    let safe_error = version_out.err().map(|e| sanitize_error_message(&e));
    let availability = if version.is_some() || root_help.is_some() {
        AvailabilityState::Available
    } else if safe_error.is_some() {
        AvailabilityState::Unsupported
    } else {
        AvailabilityState::Unobservable
    };

    CompatibilityReport {
        availability,
        binary_name: binary_path
            .file_name()
            .map(|n| n.to_string_lossy().to_string()),
        version,
        effective_os_user: ctx.effective_os_user.clone(),
        effective_cwd: ctx
            .effective_cwd
            .as_ref()
            .map(|p| p.to_string_lossy().to_string()),
        sandbox_contained: ctx.sandbox_contained,
        env_provenance,
        capabilities,
        limitations,
        safe_error,
    }
}

/// Run a single bounded, non-mutating `agy` command in the Session's effective
/// environment without inheriting Agent daemon `PATH` or `HOME`.
pub async fn run_bounded_probe(
    binary: &Path,
    args: &[&str],
    ctx: &SessionExecutionContext,
) -> Result<String, String> {
    let mut cmd = Command::new(binary); // not-tmux: probes the Session's native agy executable directly
    cmd.args(args);
    cmd.env_clear();
    if let Some(path) = &ctx.effective_path {
        cmd.env("PATH", path);
    }
    if let Some(home) = &ctx.effective_home {
        cmd.env("HOME", home);
    }
    if let Some(user) = &ctx.effective_os_user {
        cmd.env("USER", user);
    }
    if let Some(cwd) = &ctx.effective_cwd {
        if cwd.is_dir() {
            cmd.current_dir(cwd);
        }
    }
    cmd.kill_on_drop(true);

    let output = tokio::time::timeout(PROBE_TIMEOUT, cmd.output())
        .await
        .map_err(|_| "probe_timeout".to_string())?
        .map_err(|e| format!("probe_spawn_failed: {e}"))?;

    if !output.status.success() {
        let cap = output.stderr.len().min(PROBE_MAX_OUTPUT_BYTES);
        let stderr = String::from_utf8_lossy(output.stderr.get(..cap).unwrap_or_default());
        return Err(sanitize_error_message(&stderr));
    }

    let cap = output.stdout.len().min(PROBE_MAX_OUTPUT_BYTES);
    let capped = output.stdout.get(..cap).unwrap_or_default();
    Ok(String::from_utf8_lossy(capped).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAPTURED_1_5_21_ROOT_HELP: &str = r#"Usage of agy:
  --conversation                  Resume a previous conversation by ID
  --output-format                 Output format for print mode (text, json, stream-json) (default text)
  --resume                        Alias for --conversation

Available subcommands:
  acp             Start the Agent Client Protocol (ACP) stdio server
  conversations   Manage saved conversations (list, clean, compact)
  mcp             Manage MCP servers (add, remove, list, enable, disable)
"#;

    const CAPTURED_1_5_21_CONV_LIST_HELP: &str = r#"Usage: agy conversations list [flags]

List saved conversations and disk usage

Flags:
  --limit  Maximum conversations to show (0 for all) (default 20)
  --sort   Sort order: size or age (default size)
"#;

    const CAPTURED_1_5_21_ACP_HELP: &str = r#"Usage: agy acp [flags]

Start the Agent Client Protocol (ACP) stdio server

Flags:
  --stdio                           Use stdio JSON-RPC transport (default)
"#;

    #[test]
    fn parses_version_outputs() {
        assert_eq!(parse_version_output("1.5.21\n"), Some("1.5.21".to_string()));
        assert_eq!(
            parse_version_output("agy v1.5.21\n"),
            Some("1.5.21".to_string())
        );
        assert_eq!(parse_version_output(""), None);
    }

    #[test]
    fn classifies_captured_1_5_21_help_without_version_inference() {
        let caps = parse_capabilities_from_help(
            Some(CAPTURED_1_5_21_ROOT_HELP),
            Some(CAPTURED_1_5_21_CONV_LIST_HELP),
            Some(CAPTURED_1_5_21_ACP_HELP),
        );
        assert_eq!(caps.conversations_list, AvailabilityState::Available);
        assert_eq!(
            caps.conversations_list_limit_zero,
            AvailabilityState::Available
        );
        assert_eq!(caps.acp_stdio, AvailabilityState::Available);
        assert_eq!(caps.resume_flag, AvailabilityState::Available);
        assert_eq!(caps.headless_stream_json, AvailabilityState::Available);
        assert_eq!(caps.hooks_supported, AvailabilityState::Unobservable);
        assert_eq!(
            caps.shared_bidirectional_control,
            AvailabilityState::Unsupported
        );
    }

    #[tokio::test]
    async fn unobservable_session_path_never_falls_back_to_daemon_path() {
        let ctx = SessionExecutionContext::default();
        let report = probe_session_runtime(&ctx).await;
        assert_eq!(report.availability, AvailabilityState::Unobservable);
        assert_eq!(report.env_provenance, EnvProvenance::Unobservable);
        assert!(report.version.is_none());
    }

    #[tokio::test]
    async fn empty_session_path_reports_absent_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = SessionExecutionContext {
            effective_path: Some(dir.path().to_string_lossy().to_string()),
            env_provenance: Some(EnvProvenance::SessionObserved),
            ..Default::default()
        };
        let report = probe_session_runtime(&ctx).await;
        assert_eq!(report.availability, AvailabilityState::Absent);
        assert_eq!(
            report.capabilities.conversations_list,
            AvailabilityState::Absent
        );
    }
}
