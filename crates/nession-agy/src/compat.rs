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

use nession_coding_agent::{
    ProviderProbeCapabilities, ProviderReadiness, ProviderReadinessState, Refusal, RefusalDetail,
};
use serde::{Deserialize, Serialize};
use tokio::process::Command;

use crate::security::sanitize_error_message;

/// Probe scope value indicating the probe inspected only the Session's tmux inherited environment.
pub const PROBE_SCOPE_SESSION_TMUX: &str = "session_tmux_inherited_env";

/// Probe scope value indicating a Session must be named before probing (never falling back to daemon env).
pub const PROBE_SCOPE_SESSION_REQUIRED: &str = "session_required";

/// Outcome of locating `agy` strictly within a caller-supplied `PATH` string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathLookupOutcome {
    /// Executable `agy` file found.
    Found(PathBuf),
    /// A regular file named `agy` exists in Session `PATH`, but lacks execute permissions.
    PermissionDenied,
    /// No `agy` executable was found anywhere in Session `PATH`.
    NotFound,
}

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

/// Locate the `agy` executable strictly within the provided `PATH` string,
/// distinguishing a missing binary from a non-executable file (`#5899`).
///
/// Never inspects `std::env::var_os("PATH")` — if the Session's `PATH` is
/// unknown, callers must report `AvailabilityState::Unobservable`.
pub fn inspect_agy_in_path(path_env: &str) -> PathLookupOutcome {
    let mut saw_non_exec = false;
    for dir in std::env::split_paths(path_env) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let candidate = dir.join("agy");
        let Ok(meta) = std::fs::metadata(&candidate) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        if is_executable_metadata(&meta) {
            return PathLookupOutcome::Found(candidate);
        }
        saw_non_exec = true;
    }
    if saw_non_exec {
        PathLookupOutcome::PermissionDenied
    } else {
        PathLookupOutcome::NotFound
    }
}

/// Locate the `agy` executable strictly within the provided `PATH` string.
///
/// Never inspects `std::env::var_os("PATH")` — if the Session's `PATH` is
/// unknown, callers must report `AvailabilityState::Unobservable`.
pub fn find_agy_in_path(path_env: &str) -> Option<PathBuf> {
    match inspect_agy_in_path(path_env) {
        PathLookupOutcome::Found(path) => Some(path),
        PathLookupOutcome::PermissionDenied | PathLookupOutcome::NotFound => None,
    }
}

fn is_executable_metadata(meta: &std::fs::Metadata) -> bool {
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

/// Return whether a parsed `agy` version string satisfies the minimum supported major version (`>= 1.x`).
///
/// Explicitly accepts `1.5.21`, `1.6.3`, `1.6.4`, `1.6.5`, `1.6.7`, and newer `1.x`/`2.x` builds.
pub fn is_supported_agy_version(version: &str) -> bool {
    let trimmed = version.trim().trim_start_matches('v');
    let Some(major_str) = trimmed.split('.').next() else {
        return false;
    };
    match major_str.parse::<u64>() {
        Ok(major) => major >= 1,
        Err(_) => false,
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
    probe_session_runtime_with_timeout(ctx, PROBE_TIMEOUT).await
}

/// Variant of [`probe_session_runtime`] with an explicit per-command timeout.
///
/// Short-circuits immediately when `--version` times out or fails with an
/// auth/permission error so callers never suffer a 4x timeout wait, and runs
/// the three `--help` probes concurrently once `--version` succeeds.
pub async fn probe_session_runtime_with_timeout(
    ctx: &SessionExecutionContext,
    timeout: Duration,
) -> CompatibilityReport {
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
            vec![
                "session tmux inherited PATH is unobservable; refusing Agent daemon PATH/HOME fallback"
                    .to_string(),
            ],
            None,
        );
    };

    let binary_path = match inspect_agy_in_path(path_env) {
        PathLookupOutcome::Found(path) => path,
        PathLookupOutcome::PermissionDenied => {
            return base_report(
                AvailabilityState::Unsupported,
                ProbedCapabilities::all(AvailabilityState::Unobservable),
                vec![
                    "agy file exists in Session tmux inherited PATH but is not executable"
                        .to_string(),
                ],
                Some("permission_denied: agy binary in Session PATH is not executable".to_string()),
            );
        }
        PathLookupOutcome::NotFound => {
            return base_report(
                AvailabilityState::Absent,
                ProbedCapabilities::all(AvailabilityState::Absent),
                vec![
                    "agy executable not found in Session tmux inherited PATH (note: interactive shell PATH is not used; refusing Agent daemon PATH/HOME fallback)"
                        .to_string(),
                ],
                None,
            );
        }
    };

    let version_out =
        run_bounded_probe_with_timeout(&binary_path, &["--version"], ctx, timeout).await;
    if let Err(ref err) = version_out {
        if err == "probe_timeout" {
            return CompatibilityReport {
                availability: AvailabilityState::Unobservable,
                binary_name: binary_path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string()),
                version: None,
                effective_os_user: ctx.effective_os_user.clone(),
                effective_cwd: ctx
                    .effective_cwd
                    .as_ref()
                    .map(|p| p.to_string_lossy().to_string()),
                sandbox_contained: ctx.sandbox_contained,
                env_provenance,
                capabilities: ProbedCapabilities::all(AvailabilityState::Unobservable),
                limitations: vec!["bounded --version probe timed out".to_string()],
                safe_error: Some("probe_timeout".to_string()),
            };
        }
        let lower = err.to_ascii_lowercase();
        if looks_like_auth_required(&lower)
            || looks_like_auth_failed(&lower)
            || looks_like_permission_denied(&lower)
            || looks_like_workspace_trust_refused(&lower)
        {
            return CompatibilityReport {
                availability: AvailabilityState::Unsupported,
                binary_name: binary_path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string()),
                version: None,
                effective_os_user: ctx.effective_os_user.clone(),
                effective_cwd: ctx
                    .effective_cwd
                    .as_ref()
                    .map(|p| p.to_string_lossy().to_string()),
                sandbox_contained: ctx.sandbox_contained,
                env_provenance,
                capabilities: ProbedCapabilities::all(AvailabilityState::Unobservable),
                limitations: vec!["bounded --version probe was blocked".to_string()],
                safe_error: Some(sanitize_error_message(err)),
            };
        }
    }

    let version = match &version_out {
        Ok(out) => parse_version_output(out),
        Err(_) => None,
    };

    let (root_help_res, conv_list_help_res, acp_help_res) = tokio::join!(
        run_bounded_probe_with_timeout(&binary_path, &["--help"], ctx, timeout),
        run_bounded_probe_with_timeout(
            &binary_path,
            &["conversations", "list", "--help"],
            ctx,
            timeout
        ),
        run_bounded_probe_with_timeout(&binary_path, &["acp", "--help"], ctx, timeout),
    );
    let root_help = root_help_res.ok();
    let conv_list_help = conv_list_help_res.ok();
    let acp_help = acp_help_res.ok();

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
    run_bounded_probe_with_timeout(binary, args, ctx, PROBE_TIMEOUT).await
}

fn is_executable_file_busy(err: &std::io::Error) -> bool {
    if err.kind() == std::io::ErrorKind::ExecutableFileBusy {
        return true;
    }
    #[cfg(unix)]
    if err.raw_os_error() == Some(26) {
        return true;
    }
    false
}

/// Variant of [`run_bounded_probe`] with an explicit timeout.
pub async fn run_bounded_probe_with_timeout(
    binary: &Path,
    args: &[&str],
    ctx: &SessionExecutionContext,
    timeout: Duration,
) -> Result<String, String> {
    let deadline = tokio::time::Instant::now() + timeout;
    let output = {
        let mut attempt = 0u32;
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err("probe_timeout".to_string());
            }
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
            cmd.stdin(std::process::Stdio::null());
            cmd.kill_on_drop(true);

            match tokio::time::timeout(remaining, cmd.output())
                .await
                .map_err(|_| "probe_timeout".to_string())?
            {
                Ok(out) => break out,
                Err(e) if is_executable_file_busy(&e) && attempt < 5 => {
                    attempt += 1;
                    tokio::time::sleep(Duration::from_millis(15)).await;
                }
                Err(e) => return Err(format!("probe_spawn_failed: {e}")),
            }
        }
    };

    if !output.status.success() {
        let cap = output.stderr.len().min(PROBE_MAX_OUTPUT_BYTES);
        let stderr = String::from_utf8_lossy(output.stderr.get(..cap).unwrap_or_default());
        return Err(sanitize_error_message(&stderr));
    }

    let cap = output.stdout.len().min(PROBE_MAX_OUTPUT_BYTES);
    let capped = output.stdout.get(..cap).unwrap_or_default();
    Ok(String::from_utf8_lossy(capped).to_string())
}

fn availability_label(state: AvailabilityState) -> &'static str {
    match state {
        AvailabilityState::Available => "available",
        AvailabilityState::Unsupported => "unsupported",
        AvailabilityState::Unobservable => "unobservable",
        AvailabilityState::Absent => "absent",
    }
}

pub(crate) fn looks_like_auth_required(lower: &str) -> bool {
    lower.contains("not signed in")
        || lower.contains("authentication required")
        || lower.contains("auth required")
        || lower.contains("login required")
        || lower.contains("please login")
        || lower.contains("sign in required")
        || lower.contains("run 'agy login'")
        || lower.contains("not authenticated")
        || lower.contains("unauthenticated")
}

pub(crate) fn looks_like_auth_failed(lower: &str) -> bool {
    lower.contains("invalid credentials")
        || lower.contains("token expired")
        || lower.contains("token revoked")
        || lower.contains("unauthorized")
        || lower.contains("authentication failed")
        || lower.contains("auth failed")
        || lower.contains("invalid_grant")
        || lower.contains("refresh token")
        || lower.contains("oauth error")
}

pub(crate) fn looks_like_workspace_trust_refused(lower: &str) -> bool {
    lower.contains("workspace not trusted")
        || lower.contains("untrusted workspace")
        || lower.contains("trust this workspace")
        || lower.contains("workspace trust")
}

pub(crate) fn looks_like_permission_denied(lower: &str) -> bool {
    lower.contains("permission denied")
        || lower.contains("permission_denied")
        || lower.contains("eacces")
        || lower.contains("eperm")
        || lower.contains("access denied")
        || lower.contains("operation not permitted")
}

/// Canonical mapper from a bounded [`CompatibilityReport`] to the additive
/// provider-neutral [`ProviderReadiness`] surface (`#5899`).
pub fn readiness_from_compatibility_report(report: &CompatibilityReport) -> ProviderReadiness {
    let limitations = report
        .limitations
        .iter()
        .map(|s| sanitize_error_message(s))
        .collect();
    let safe_err_lower = report
        .safe_error
        .as_deref()
        .unwrap_or_default()
        .to_ascii_lowercase();

    match report.availability {
        AvailabilityState::Unobservable => {
            if safe_err_lower.contains("probe_timeout") {
                ProviderReadiness {
                    state: ProviderReadinessState::Error,
                    probe_scope: PROBE_SCOPE_SESSION_TMUX.to_string(),
                    version: None,
                    reason: Some("probe_timeout".to_string()),
                    retryable: Some(true),
                    remediation: Some(
                        "The bounded non-mutating agy --version probe timed out inside the Session tmux inherited environment; verify host load and retry."
                            .to_string(),
                    ),
                    capabilities: None,
                    limitations,
                }
            } else {
                ProviderReadiness {
                    state: ProviderReadinessState::Unobservable,
                    probe_scope: PROBE_SCOPE_SESSION_TMUX.to_string(),
                    version: None,
                    reason: Some("session_env_unobservable".to_string()),
                    retryable: Some(true),
                    remediation: Some(
                        "The Agent could not observe the Session's tmux inherited PATH/HOME (never falls back to Agent daemon PATH/HOME). Confirm the Session is alive and retry."
                            .to_string(),
                    ),
                    capabilities: None,
                    limitations,
                }
            }
        }
        AvailabilityState::Absent => ProviderReadiness {
            state: ProviderReadinessState::Absent,
            probe_scope: PROBE_SCOPE_SESSION_TMUX.to_string(),
            version: None,
            reason: Some("executable_not_found_in_session_path".to_string()),
            retryable: Some(false),
            remediation: Some(
                "The `agy` executable was not found in the Session's tmux inherited PATH (note: tmux inherited PATH differs from interactive shell PATH; Nession never falls back to Agent daemon PATH/HOME). Install `agy` into a directory in the Session's tmux PATH or recreate the Session with that PATH configured."
                    .to_string(),
            ),
            capabilities: Some(ProviderProbeCapabilities {
                managed_pty: Some("absent".to_string()),
                native_acp: Some("absent".to_string()),
                conversations_list: Some("absent".to_string()),
            }),
            limitations,
        },
        AvailabilityState::Unsupported => {
            if safe_err_lower.contains("probe_timeout") {
                ProviderReadiness {
                    state: ProviderReadinessState::Error,
                    probe_scope: PROBE_SCOPE_SESSION_TMUX.to_string(),
                    version: None,
                    reason: Some("probe_timeout".to_string()),
                    retryable: Some(true),
                    remediation: Some(
                        "The bounded non-mutating agy probe timed out inside the Session tmux inherited environment; verify host load and retry."
                            .to_string(),
                    ),
                    capabilities: None,
                    limitations,
                }
            } else if looks_like_auth_required(&safe_err_lower) {
                ProviderReadiness {
                    state: ProviderReadinessState::Blocked,
                    probe_scope: PROBE_SCOPE_SESSION_TMUX.to_string(),
                    version: None,
                    reason: Some("auth_required".to_string()),
                    retryable: Some(false),
                    remediation: Some(
                        "Sign in natively with `agy login` inside the target environment (or activate an account in Nession) before calling enter."
                            .to_string(),
                    ),
                    capabilities: None,
                    limitations,
                }
            } else if looks_like_auth_failed(&safe_err_lower) {
                ProviderReadiness {
                    state: ProviderReadinessState::Blocked,
                    probe_scope: PROBE_SCOPE_SESSION_TMUX.to_string(),
                    version: None,
                    reason: Some("auth_failed".to_string()),
                    retryable: Some(false),
                    remediation: Some(
                        "AGY authentication failed or expired; refresh native sign-in via `agy login` before retrying enter."
                            .to_string(),
                    ),
                    capabilities: None,
                    limitations,
                }
            } else if looks_like_workspace_trust_refused(&safe_err_lower) {
                ProviderReadiness {
                    state: ProviderReadinessState::Blocked,
                    probe_scope: PROBE_SCOPE_SESSION_TMUX.to_string(),
                    version: None,
                    reason: Some("workspace_trust_refused".to_string()),
                    retryable: Some(false),
                    remediation: Some(
                        "Review and explicitly trust the Session working directory for AGY before calling enter."
                            .to_string(),
                    ),
                    capabilities: None,
                    limitations,
                }
            } else if looks_like_permission_denied(&safe_err_lower) {
                ProviderReadiness {
                    state: ProviderReadinessState::Blocked,
                    probe_scope: PROBE_SCOPE_SESSION_TMUX.to_string(),
                    version: None,
                    reason: Some("permission_denied".to_string()),
                    retryable: Some(false),
                    remediation: Some(
                        "Verify execute permissions on `agy` and Session OS user ownership/sandbox permissions."
                            .to_string(),
                    ),
                    capabilities: None,
                    limitations,
                }
            } else {
                ProviderReadiness {
                    state: ProviderReadinessState::Error,
                    probe_scope: PROBE_SCOPE_SESSION_TMUX.to_string(),
                    version: None,
                    reason: Some("version_probe_failed".to_string()),
                    retryable: Some(true),
                    remediation: Some(
                        "The `agy --version` probe failed inside the Session tmux inherited environment; verify the installed `agy` binary works cleanly and retry."
                            .to_string(),
                    ),
                    capabilities: None,
                    limitations,
                }
            }
        }
        AvailabilityState::Available => {
            let caps = ProviderProbeCapabilities {
                managed_pty: Some("available".to_string()),
                native_acp: Some(availability_label(report.capabilities.acp_stdio).to_string()),
                conversations_list: Some(
                    availability_label(report.capabilities.conversations_list).to_string(),
                ),
            };
            match report.version.as_deref() {
                None => ProviderReadiness {
                    state: ProviderReadinessState::Error,
                    probe_scope: PROBE_SCOPE_SESSION_TMUX.to_string(),
                    version: None,
                    reason: Some("version_probe_failed".to_string()),
                    retryable: Some(true),
                    remediation: Some(
                        "The `agy` binary responded without a parseable version string; verify the installed binary and retry."
                            .to_string(),
                    ),
                    capabilities: Some(caps),
                    limitations,
                },
                Some(version) if !is_supported_agy_version(version) => ProviderReadiness {
                    state: ProviderReadinessState::Unsupported,
                    probe_scope: PROBE_SCOPE_SESSION_TMUX.to_string(),
                    version: Some(version.to_string()),
                    reason: Some("version_unsupported".to_string()),
                    retryable: Some(false),
                    remediation: Some(format!(
                        "Detected AGY version `{version}` is unsupported (requires 1.x or newer); upgrade `agy` in the Session's tmux inherited PATH."
                    )),
                    capabilities: Some(caps),
                    limitations,
                },
                Some(version) => {
                    let (reason, retryable, remediation) =
                        if report.capabilities.acp_stdio == AvailabilityState::Unsupported {
                            (
                                Some("acp_subcommand_unsupported".to_string()),
                                Some(false),
                                Some(
                                    "`managed_pty` is ready, but `agy acp --stdio` is unsupported by this CLI build; omit `control_transport` (default `managed_pty`) or upgrade `agy`."
                                        .to_string(),
                                ),
                            )
                        } else {
                            (None, None, None)
                        };
                    ProviderReadiness {
                        state: ProviderReadinessState::Ready,
                        probe_scope: PROBE_SCOPE_SESSION_TMUX.to_string(),
                        version: Some(version.to_string()),
                        reason,
                        retryable,
                        remediation,
                        capabilities: Some(caps),
                        limitations,
                    }
                }
            }
        }
    }
}

async fn run_diag_probe_cmd(
    binary: &Path,
    env: &[(String, String)],
    cwd: &Path,
    args: &[&str],
    timeout: Duration,
) -> Option<(bool, String, String)> {
    let deadline = tokio::time::Instant::now() + timeout;
    let output = {
        let mut attempt = 0u32;
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return None;
            }
            let mut cmd = Command::new(binary); // not-tmux: failure-path diagnostic probe in exact Session env
            cmd.args(args);
            cmd.env_clear();
            cmd.envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())));
            if cwd.is_dir() {
                cmd.current_dir(cwd);
            }
            cmd.stdin(std::process::Stdio::null());
            cmd.kill_on_drop(true);
            match tokio::time::timeout(remaining, cmd.output()).await.ok()? {
                Ok(out) => break out,
                Err(e) if is_executable_file_busy(&e) && attempt < 5 => {
                    attempt += 1;
                    tokio::time::sleep(Duration::from_millis(15)).await;
                }
                Err(_) => return None,
            }
        }
    };
    let out_cap = output.stdout.len().min(PROBE_MAX_OUTPUT_BYTES);
    let err_cap = output.stderr.len().min(PROBE_MAX_OUTPUT_BYTES);
    let stdout =
        String::from_utf8_lossy(output.stdout.get(..out_cap).unwrap_or_default()).to_string();
    let stderr =
        String::from_utf8_lossy(output.stderr.get(..err_cap).unwrap_or_default()).to_string();
    Some((output.status.success(), stdout, stderr))
}

/// Failure-path diagnostic probe invoked ONLY after `enter` fails generically
/// (`acp_handshake_failed` or PTY early exit) to refine the refusal into
/// `version_probe_failed`, `version_unsupported`, or `acp_subcommand_unsupported`.
///
/// Strictly clears the environment and applies ONLY the Session's `env`.
pub async fn probe_failure_diagnostics(
    binary: &Path,
    env: &[(String, String)],
    cwd: &Path,
    check_acp: bool,
    timeout: Duration,
) -> Option<RefusalDetail> {
    let (ver_res, acp_res) = if check_acp {
        tokio::join!(
            run_diag_probe_cmd(binary, env, cwd, &["--version"], timeout),
            run_diag_probe_cmd(binary, env, cwd, &["acp", "--help"], timeout),
        )
    } else {
        (
            run_diag_probe_cmd(binary, env, cwd, &["--version"], timeout).await,
            None,
        )
    };

    if let Some((ok, stdout, stderr)) = ver_res {
        if !ok {
            let clean = sanitize_error_message(&stderr);
            let mut detail = RefusalDetail::new(
                Refusal::Unavailable,
                "version_probe_failed",
                true,
                "The `agy --version` probe failed inside the Session tmux inherited environment; verify the installed `agy` binary works cleanly and retry.",
            );
            if !clean.is_empty() {
                detail = detail.with_message(format!("agy --version failed: {clean}"));
            }
            return Some(detail);
        }
        if let Some(version) = parse_version_output(&stdout) {
            if !is_supported_agy_version(&version) {
                return Some(
                    RefusalDetail::new(
                        Refusal::Unsupported,
                        "version_unsupported",
                        false,
                        format!(
                            "Detected AGY version `{version}` is unsupported (requires 1.x or newer); upgrade `agy` in the Session's tmux inherited PATH."
                        ),
                    )
                    .with_message(format!("unsupported AGY version `{version}`")),
                );
            }
        }
    }

    if let Some((ok, stdout, stderr)) = acp_res {
        if !ok || (!stdout.trim().is_empty() && !stdout.contains("--stdio")) {
            let clean = sanitize_error_message(&stderr);
            let mut detail = RefusalDetail::new(
                Refusal::Unsupported,
                "acp_subcommand_unsupported",
                false,
                "This `agy` build does not support `agy acp --stdio`; omit `control_transport` to use default `managed_pty` or upgrade `agy`.",
            );
            if !clean.is_empty() {
                detail = detail.with_message(format!("agy acp --help failed: {clean}"));
            }
            return Some(detail);
        }
    }

    None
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
