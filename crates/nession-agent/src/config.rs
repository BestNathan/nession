//! Agent configuration.

use nession_common::config::{
    validate_terminal_cols, McpConfig, DEFAULT_TERMINAL_COLS, TERMINAL_COLS_ENV,
};
use nession_common::logging::LoggingConfig;
use nession_protocol::contracts::agent::v1::{AgentAddress, NetworkType};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Environment override for the Agent's durable EROFS cache directory.
///
/// The entrypoint and an operator may set this; an explicit
/// `[erofs] storage_dir` in the TOML always wins (see
/// [`AgentConfig::apply_env_overrides_from`]).
pub const EROFS_STORAGE_DIR_ENV: &str = "NESSION_EROFS_STORAGE_DIR";

/// The resolved cache location plus whether it was explicitly declared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedErofsStorage {
    pub path: PathBuf,
    /// An explicit `[erofs] storage_dir` is a durable-location declaration;
    /// an implicit default is not.
    pub explicit: bool,
}

/// Default `default_registry` value: connected `nession-server` LAN `/v2/`.
pub fn default_oci_registry() -> String {
    "server".to_string()
}

/// Default CDN redirect allowlist for public GHCR blob downloads.
pub fn default_oci_redirect_hosts() -> Vec<String> {
    vec!["pkg-containers.githubusercontent.com".to_string()]
}

/// Agent OCI Registry client configuration (`[erofs.registry]`, #5845).
///
/// Follows the Docker/OCI standard model:
/// - `default_registry` defaults to `"server"` (connected LAN `nession-server` `/v2/`).
///   May be set to any OCI registry host[:port] with an optional repository prefix
///   (e.g. `"ghcr.io"`, `"ghcr.io/bestnathan"`, `"192.168.2.123:2233"`).
/// - Plaintext HTTP is rejected unless the target is loopback or explicitly listed
///   in `insecure_registries`.
/// - `redirect_hosts` bounds cross-authority Blob CDN redirects (defaults to GHCR's
///   `pkg-containers.githubusercontent.com`).
/// - `allowed_registries`, when non-empty, locks down permitted registries/prefixes
///   (empty permits `"server"` + compliant HTTPS public OCI v2 registries + configured
///   `insecure_registries`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErofsRegistryConfig {
    #[serde(default = "default_oci_registry")]
    pub default_registry: String,
    #[serde(default)]
    pub insecure_registries: Vec<String>,
    #[serde(default = "default_oci_redirect_hosts")]
    pub redirect_hosts: Vec<String>,
    #[serde(default)]
    pub allowed_registries: Vec<String>,
}

impl Default for ErofsRegistryConfig {
    fn default() -> Self {
        Self {
            default_registry: default_oci_registry(),
            insecure_registries: Vec::new(),
            redirect_hosts: default_oci_redirect_hosts(),
            allowed_registries: Vec::new(),
        }
    }
}

impl ErofsRegistryConfig {
    /// Validate `[erofs.registry]` entries fail-closed.
    pub fn validate(&self) -> anyhow::Result<()> {
        nession_erofs::registry::DefaultRegistry::parse(&self.default_registry)
            .map_err(|e| anyhow::anyhow!("invalid erofs.registry.default_registry: {e}"))?;
        for entry in &self.insecure_registries {
            nession_erofs::registry::validate_authority_token(entry).map_err(|e| {
                anyhow::anyhow!("invalid erofs.registry.insecure_registries entry {entry:?}: {e}")
            })?;
        }
        for entry in &self.redirect_hosts {
            nession_erofs::registry::validate_authority_token(entry).map_err(|e| {
                anyhow::anyhow!("invalid erofs.registry.redirect_hosts entry {entry:?}: {e}")
            })?;
        }
        for entry in &self.allowed_registries {
            nession_erofs::registry::DefaultRegistry::parse(entry).map_err(|e| {
                anyhow::anyhow!("invalid erofs.registry.allowed_registries entry {entry:?}: {e}")
            })?;
        }
        Ok(())
    }

    /// Whether `authority` (`host[:port]`) is explicitly opted into plaintext HTTP.
    pub fn is_insecure_authority(&self, authority: &str) -> bool {
        nession_erofs::registry::is_loopback_authority(authority)
            || nession_erofs::registry::authority_matches_entries(
                authority,
                &self.insecure_registries,
            )
    }

    /// Whether the connected `nession-server` LAN `/v2/` registry is allowed.
    pub fn is_allowed_server(&self) -> bool {
        self.allowed_registries.is_empty()
            || self
                .allowed_registries
                .iter()
                .any(|entry| entry.trim().eq_ignore_ascii_case("server"))
    }

    /// Whether an external OCI `authority` + `repository` is permitted by `allowed_registries`.
    pub fn is_allowed_oci(&self, authority: &str, repository: &str) -> bool {
        self.allowed_registries.is_empty()
            || self.allowed_registries.iter().any(|rule| {
                nession_erofs::registry::registry_rule_matches(rule, authority, repository)
            })
    }

    /// Intersect grant-advisory redirect hosts with the Agent's own authoritative allowlist.
    /// When `grant_hosts` is non-empty, only hosts present in BOTH lists are allowed;
    /// an unapproved host supplied by a grant is never admitted.
    pub fn effective_redirect_hosts(&self, grant_hosts: &[String]) -> Vec<String> {
        if grant_hosts.is_empty() {
            return self.redirect_hosts.clone();
        }
        grant_hosts
            .iter()
            .filter(|host| {
                nession_erofs::registry::authority_matches_entries(host, &self.redirect_hosts)
            })
            .cloned()
            .collect()
    }
}

/// Agent-local cache for downloaded EROFS images (#3023, #5845).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErofsConfig {
    /// Absolute durable cache directory. When omitted, the Agent uses
    /// `$NESSION_HOME/erofs` or the documented native default.
    #[serde(default)]
    pub storage_dir: Option<String>,
    /// Standard OCI Registry client configuration (`[erofs.registry]`, #5845).
    #[serde(default)]
    pub registry: ErofsRegistryConfig,
}
impl ErofsConfig {
    /// Validate the declared path and registry settings without touching the filesystem.
    pub fn validate(&self) -> anyhow::Result<()> {
        if let Some(raw) = &self.storage_dir {
            let value = raw.trim();
            if value.is_empty() {
                anyhow::bail!("erofs.storage_dir must not be empty");
            }
            if value.chars().any(|c| c.is_ascii_control()) {
                anyhow::bail!("erofs.storage_dir contains control characters");
            }
            let path = Path::new(value);
            if !path.is_absolute() {
                anyhow::bail!("erofs.storage_dir must be absolute");
            }
            if path
                .components()
                .any(|component| matches!(component, std::path::Component::ParentDir))
            {
                anyhow::bail!("erofs.storage_dir must not contain '..'");
            }
        }
        self.registry.validate()?;
        Ok(())
    }
}

/// Default listen address for the agent WebSocket server.
fn default_listen_address() -> String {
    "0.0.0.0:8080".to_string()
}

/// How discovered tmux servers may be admitted to the Session surface
/// (#4601).
///
/// Discovery itself is read-only diagnostics by default. Publishing or
/// attaching Sessions from a discovered server is an explicit administrator
/// opt-in; `None` is the safe default and `Allowlist` names the sockets an
/// operator chose to enroll.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TmuxDiscoveryAdmission {
    /// Discover and report only. Nothing outside the primary is routable.
    #[default]
    None,
    /// Admit explicitly allowlisted socket paths (and only those).
    Allowlist,
}

/// Multi-tmux server discovery policy (#4601).
///
/// The primary creation target (`tmux_socket_path`) is unaffected by
/// `enabled = false`: nession keeps managing its own server. Discovery is the
/// read-only observation of *other* same-UID servers, plus the configured
/// candidate paths an operator names here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TmuxDiscoveryConfig {
    /// Observe same-UID live tmux servers into a local diagnostic inventory.
    ///
    /// This does not publish or attach anything by itself; see `admission`.
    pub enabled: bool,
    /// Additional absolute socket paths to consider as candidates.
    pub extra_socket_paths: Vec<String>,
    /// Additional absolute paths to exclude. Mandatory test-run exclusions are
    /// applied regardless of this list and cannot be removed.
    pub exclude_socket_paths: Vec<String>,
    /// Enumerate the standard same-UID tmux socket directories.
    ///
    /// Default `true`. An isolated acceptance fixture sets `false` so its
    /// discovery view contains only the paths it names; standard directories
    /// are never widened by this switch.
    pub scan_standard_directories: bool,
    /// Whether discovered servers may be admitted beyond diagnostics.
    pub admission: TmuxDiscoveryAdmission,
    /// Socket paths explicitly enrolled for admission under `allowlist`.
    pub allow_socket_paths: Vec<String>,
    /// Interval between discovery passes.
    pub scan_interval_secs: u64,
    /// Interval between per-server inventory reads once a server is admitted.
    pub inventory_interval_secs: u64,
    /// Maximum candidates one pass may consider.
    pub max_candidates: usize,
    /// Maximum concurrent identity probes.
    pub max_concurrent_probes: usize,
    /// Deadline for one candidate's identity probe.
    pub probe_timeout_ms: u64,
    /// Deadline for one discovery pass.
    pub scan_budget_ms: u64,
    /// Global deadline for one admitted-external inventory pass (#4832).
    ///
    /// When omitted, defaults to `scan_budget_ms` so existing configs inherit
    /// a single finite ceiling without a breaking migration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inventory_budget_ms: Option<u64>,
}

impl Default for TmuxDiscoveryConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            extra_socket_paths: Vec::new(),
            exclude_socket_paths: Vec::new(),
            scan_standard_directories: true,
            admission: TmuxDiscoveryAdmission::None,
            allow_socket_paths: Vec::new(),
            scan_interval_secs: 15,
            inventory_interval_secs: 2,
            max_candidates: 128,
            max_concurrent_probes: 4,
            probe_timeout_ms: 2_000,
            scan_budget_ms: 10_000,
            inventory_budget_ms: None,
        }
    }
}

impl TmuxDiscoveryConfig {
    /// Validate every configured value without touching the filesystem.
    ///
    /// Paths are validated as addresses, not probed: a configured extra path
    /// that does not exist yet is a candidate, not a startup error. A path
    /// under a canonical test-run root is refused in `extra_socket_paths` and
    /// `allow_socket_paths` because the mandatory exclusion cannot be
    /// overridden (#4597 / #4601).
    pub fn validate(&self) -> anyhow::Result<()> {
        const MAX_PATHS: usize = 128;
        for (key, paths) in [
            (
                "tmux.discovery.extra_socket_paths",
                &self.extra_socket_paths,
            ),
            (
                "tmux.discovery.exclude_socket_paths",
                &self.exclude_socket_paths,
            ),
            (
                "tmux.discovery.allow_socket_paths",
                &self.allow_socket_paths,
            ),
        ] {
            if paths.len() > MAX_PATHS {
                anyhow::bail!("{key} may hold at most {MAX_PATHS} entries");
            }
            for (index, path) in paths.iter().enumerate() {
                validate_discovery_socket_path(path, &format!("{key}[{index}]"))?;
                if key != "tmux.discovery.exclude_socket_paths"
                    && nession_common::test_runtime::is_reserved_test_path(Path::new(path.trim()))
                {
                    anyhow::bail!(
                        "{key}[{index}] names {}, a canonical test-run path; mandatory test \
                         exclusion cannot be overridden by configuration",
                        path.trim()
                    );
                }
            }
        }
        if self.admission == TmuxDiscoveryAdmission::Allowlist && self.allow_socket_paths.is_empty()
        {
            anyhow::bail!(
                "tmux.discovery.admission = \"allowlist\" requires at least one \
                 tmux.discovery.allow_socket_paths entry"
            );
        }
        if !(1..=3600).contains(&self.scan_interval_secs) {
            anyhow::bail!("tmux.discovery.scan_interval_secs must be between 1 and 3600");
        }
        if !(1..=3600).contains(&self.inventory_interval_secs) {
            anyhow::bail!("tmux.discovery.inventory_interval_secs must be between 1 and 3600");
        }
        if !(1..=1024).contains(&self.max_candidates) {
            anyhow::bail!("tmux.discovery.max_candidates must be between 1 and 1024");
        }
        if !(1..=32).contains(&self.max_concurrent_probes) {
            anyhow::bail!("tmux.discovery.max_concurrent_probes must be between 1 and 32");
        }
        if self.max_concurrent_probes > self.max_candidates {
            anyhow::bail!("tmux.discovery.max_concurrent_probes must not exceed max_candidates");
        }
        if !(50..=30_000).contains(&self.probe_timeout_ms) {
            anyhow::bail!("tmux.discovery.probe_timeout_ms must be between 50 and 30000");
        }
        if !(100..=300_000).contains(&self.scan_budget_ms) {
            anyhow::bail!("tmux.discovery.scan_budget_ms must be between 100 and 300000");
        }
        if self.probe_timeout_ms > self.scan_budget_ms {
            anyhow::bail!("tmux.discovery.probe_timeout_ms must not exceed scan_budget_ms");
        }
        if let Some(inventory_budget_ms) = self.inventory_budget_ms {
            if !(100..=300_000).contains(&inventory_budget_ms) {
                anyhow::bail!("tmux.discovery.inventory_budget_ms must be between 100 and 300000");
            }
            if self.probe_timeout_ms > inventory_budget_ms {
                anyhow::bail!(
                    "tmux.discovery.probe_timeout_ms must not exceed inventory_budget_ms"
                );
            }
        }
        Ok(())
    }
}

/// One configured discovery address: absolute, no traversal, bounded.
fn validate_discovery_socket_path(value: &str, key: &str) -> anyhow::Result<()> {
    let value = value.trim();
    if value.is_empty() {
        anyhow::bail!("{key} must not be empty");
    }
    if value.chars().any(char::is_control) {
        anyhow::bail!("{key} contains control characters");
    }
    let path = Path::new(value);
    if !path.is_absolute() {
        anyhow::bail!("{key} must be an absolute path");
    }
    if path
        .components()
        .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        anyhow::bail!("{key} must not contain '..'");
    }
    nession_common::tmux_socket::check_socket_path_len(path)
        .map_err(|error| anyhow::anyhow!("{key}: {error}"))?;
    Ok(())
}

/// The `[tmux]` configuration table.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TmuxConfig {
    /// Multi-server discovery (#4601). The primary creation target remains
    /// the top-level `tmux_socket_path`.
    pub discovery: TmuxDiscoveryConfig,
}

/// Default heartbeat interval in seconds.
fn default_heartbeat_interval() -> u64 {
    10
}

/// Default session poll interval in seconds.
fn default_session_poll_interval() -> u64 {
    5
}

/// Default memory threshold percentage for rejecting new sessions.
/// When memory usage exceeds this percentage of the container limit,
/// new session creation is refused to prevent container-level OOM.
fn default_memory_threshold_percent() -> u8 {
    90
}

/// Default working directory for new tmux sessions.
/// When not set, defaults to $HOME.
fn default_working_dir() -> String {
    std::env::var("HOME").unwrap_or_else(|_| "/".to_string())
}

/// A config-declared advertised address (tunnel/ingress/custom endpoint).
///
/// These are merged with the addresses the agent auto-detects from its network
/// interfaces. Declared explicitly in the TOML config because tunnels can't be
/// discovered from local interfaces (Non-Goal: tunnel process discovery).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdvertiseAddress {
    /// Complete WebSocket URL, e.g. `wss://agent.example.com/ws`.
    pub url: String,
    /// Optional human-readable label for the UI.
    #[serde(default)]
    pub label: Option<String>,
    /// Network category; defaults to `tunnel` since config-declared addresses
    /// are typically ingress/tunnel endpoints.
    #[serde(default = "default_network_type")]
    pub network_type: NetworkType,
    /// Optional explicit priority (lower connects first). When 0/omitted the
    /// server fills in the network-type default.
    #[serde(default)]
    pub priority: i32,
    /// Owner-approved HTTP(S) probe endpoint for this ingress (#4618). When
    /// omitted the agent derives the default probe URL from `url`'s authority
    /// (same listener, reserved `/probe` path). Set this explicitly when a
    /// reverse proxy prefixes the WS path so the advertised probe URL matches
    /// the route the proxy actually forwards; it is never sent to an arbitrary
    /// host and carries no credential.
    #[serde(default)]
    pub probe_url: Option<String>,
}

fn default_network_type() -> NetworkType {
    NetworkType::Tunnel
}

impl AdvertiseAddress {
    /// Convert to the protocol wire type.
    #[must_use]
    pub fn into_agent_address(self) -> AgentAddress {
        AgentAddress {
            url: self.url,
            label: self.label,
            network_type: self.network_type,
            priority: self.priority,
            probe_url: self.probe_url,
        }
    }
}

/// How the agent attaches to tmux sessions — which is, in effect, **what the
/// browser's terminal is**.
///
/// - `control`: `tmux -C attach`. The pane's own output is parsed into raw ANSI
///   bytes and sent to the client, so xterm renders the stream **the
///   application produced**. A shell never enters the alternate screen and
///   keeps its scrollback; a TUI enters it because it asked; the application's
///   mouse mode arrives unmodified. [#321] needs all three.
/// - `plain`: `tmux attach` under a real PTY, one PTY shared per session. tmux
///   handles resize, redraw and multi-client natively — but its *client* then
///   owns the outer terminal, and it enters the alternate screen and enables
///   mouse reporting unconditionally (measured on 3.6b). So the browser's xterm
///   never has history to scroll, and `mouseTrackingMode` describes tmux rather
///   than the application.
///
/// **`control` is the default, and `plain` is the fallback** — the reverse of
/// what this enum said until #321 S3. That sentence used to read "per-client
/// sessions … preserved for backward compatibility", and both halves were
/// wrong: `control` keeps **one** `tmux -C attach` per session shared by every
/// client (`control.rs`), and it was never a legacy path — it is the one that
/// carries the scrollback prefill.
///
/// The distinction is not cosmetic and does not reduce to preference:
/// [#1096]'s mouse and scroll criteria and [#321]'s scrollback goals are
/// **unreachable under `plain`**, because tmux's client terminal is what stands
/// between the application and xterm. `plain` stays selectable as a fallback
/// and carries the same bootstrap, but it delegates history to tmux.
///
/// [#321]: https://github.com/BestNathan/nession/issues/321
/// [#1096]: https://github.com/BestNathan/nession/issues/1096
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttachMode {
    Plain,
    #[default]
    Control,
}

/// Host-local Sandbox backend configuration (#2681).
///
/// These are operator facts about this host. A Session's policy never chooses
/// an executable, a cgroup root or a state directory; this section does.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SandboxConfig {
    /// Master switch. When false, every explicit Sandbox policy request is
    /// refused; Native Sessions are unaffected.
    #[serde(default = "default_sandbox_enabled")]
    pub enabled: bool,
    /// Bubblewrap executable (searched on PATH when a bare name).
    #[serde(default)]
    pub bubblewrap_path: Option<std::path::PathBuf>,
    /// macOS `sandbox-exec` executable.
    #[serde(default)]
    pub sandbox_exec_path: Option<std::path::PathBuf>,
    /// Optional cgroup v2 execution root, as a **kernel-relative** path
    /// (`/proc/<pid>/cgroup` form), not a `/sys/fs/cgroup` mount path.
    /// Defaults to a `nession` subtree under the Agent's own delegated cgroup.
    #[serde(default)]
    pub cgroup_root: Option<std::path::PathBuf>,
    /// Execution records, profiles and channel sockets. Defaults to
    /// `~/.nession/agent/sandbox`.
    #[serde(default)]
    pub state_dir: Option<std::path::PathBuf>,
    /// Executable that provides the hidden in-sandbox bridge subcommand.
    /// Defaults to this Agent binary.
    #[serde(default)]
    pub bridge_executable: Option<std::path::PathBuf>,
    /// Bound for the launch-verification wait, in seconds.
    #[serde(default)]
    pub launch_timeout_secs: Option<u64>,
}

fn default_sandbox_enabled() -> bool {
    true
}

impl Default for SandboxConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            bubblewrap_path: None,
            sandbox_exec_path: None,
            cgroup_root: None,
            state_dir: None,
            bridge_executable: None,
            launch_timeout_secs: None,
        }
    }
}

/// The Git capability's execution budget (#4456).
///
/// These are per-Agent safety bounds, not product promises: one busy browser
/// must not make the Agent spawn an unbounded number of `git` children, and one
/// slow repository must not pin an operation forever. A read and a mutation
/// each get one absolute deadline that includes queueing and every subprocess.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct GitConfig {
    /// Maximum simultaneous git child processes on this Agent.
    pub max_child_processes: usize,
    /// Maximum simultaneous reads for one resolved execution/worktree.
    pub max_reads_per_worktree: usize,
    /// Maximum admitted Git operations (reads plus mutations) at once.
    pub max_outstanding_operations: usize,
    /// Absolute local-read deadline in milliseconds, queue included.
    pub read_deadline_ms: u64,
    /// Absolute mutation deadline in milliseconds, queue included.
    pub mutation_deadline_ms: u64,
}

impl Default for GitConfig {
    fn default() -> Self {
        Self {
            max_child_processes: 8,
            max_reads_per_worktree: 2,
            max_outstanding_operations: 32,
            read_deadline_ms: 10_000,
            mutation_deadline_ms: 30_000,
        }
    }
}

impl GitConfig {
    /// The runtime limits, with every value checked as a usable bound.
    pub fn execution_limits(&self) -> nession_git::GitExecutionLimits {
        nession_git::GitExecutionLimits {
            max_child_processes: self.max_child_processes,
            max_reads_per_worktree: self.max_reads_per_worktree,
            max_outstanding_operations: self.max_outstanding_operations,
            read_deadline: std::time::Duration::from_millis(self.read_deadline_ms),
            mutation_deadline: std::time::Duration::from_millis(self.mutation_deadline_ms),
        }
        .normalized()
    }

    /// Refuse a configuration that cannot bound anything.
    pub fn validate(&self) -> anyhow::Result<()> {
        if self.max_child_processes == 0
            || self.max_reads_per_worktree == 0
            || self.max_outstanding_operations == 0
        {
            anyhow::bail!(
                "[git] limits must be positive: max_child_processes, max_reads_per_worktree and \
                 max_outstanding_operations cannot be zero"
            );
        }
        if self.read_deadline_ms == 0 || self.mutation_deadline_ms == 0 {
            anyhow::bail!("[git] deadlines must be positive milliseconds");
        }
        Ok(())
    }
}

/// The opt-in Agent-hosted read-only OCI Registry capability (#4090).
///
/// Disabled by default: an Agent never advertises its private local CAS unless
/// `[registry] enabled = true` is set explicitly. Enabling mounts the shared
/// read-only `/v2/` service on the Agent's own ingress; the exposed closure is
/// still limited to authorized tags registered against verified cache objects.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AgentRegistryConfig {
    /// Whether this Agent mounts its read-only `/v2/` Registry endpoint.
    #[serde(default)]
    pub enabled: bool,
}

/// Explicit operator policy for the Agent's zsh user-configuration origin (#4800).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ZshOriginMode {
    /// Resolve automatically: clean host launch, then owner-verified Agent
    /// durable provenance record, then bounded one-time legacy recovery.
    #[default]
    Auto,
    /// Symbolic default home: always resolve against each Session's final
    /// effective target `HOME` instead of pinning a previous Session's home.
    DefaultHome,
    /// Explicit absolute non-managed directory named by `zsh_zdotdir`.
    ExplicitDirectory,
}

/// Session Environment Binding observation and shell baseline policy (#4711, #4800).
///
/// The effective-environment observation is value-free by default. An operator
/// may explicitly allow an exact key name whose observed value is safe to
/// display; the Agent then includes it only when the caller asks for values.
/// There is deliberately no prefix/wildcard or value-shape heuristic: the
/// allowlist is the security boundary, and a key not named here can never be
/// revealed through this path.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SessionEnvConfig {
    /// Exact environment-variable names whose applied values may be displayed.
    #[serde(default)]
    pub value_allowlist: Vec<String>,
    /// Explicit zsh user-configuration origin policy (#4800).
    #[serde(default)]
    pub zsh_origin: ZshOriginMode,
    /// Explicit absolute user zsh configuration directory when
    /// `zsh_origin = "explicit_directory"` (#4800).
    #[serde(default)]
    pub zsh_zdotdir: Option<String>,
}

impl SessionEnvConfig {
    /// Validate the `[session_env]` table before the runtime starts.
    pub fn validate(&self) -> anyhow::Result<()> {
        match self.zsh_origin {
            ZshOriginMode::ExplicitDirectory => {
                let raw = self.zsh_zdotdir.as_deref().map(str::trim).unwrap_or("");
                if raw.is_empty() {
                    anyhow::bail!(
                        "session_env.zsh_zdotdir is required when session_env.zsh_origin = \"explicit_directory\""
                    );
                }
                if raw.chars().any(char::is_control) {
                    anyhow::bail!("session_env.zsh_zdotdir contains control characters");
                }
                let path = Path::new(raw);
                if !path.is_absolute() {
                    anyhow::bail!("session_env.zsh_zdotdir must be an absolute path");
                }
                if path
                    .components()
                    .any(|component| matches!(component, std::path::Component::ParentDir))
                {
                    anyhow::bail!("session_env.zsh_zdotdir must not contain '..'");
                }
            }
            ZshOriginMode::Auto | ZshOriginMode::DefaultHome => {
                if self
                    .zsh_zdotdir
                    .as_deref()
                    .is_some_and(|value| !value.trim().is_empty())
                {
                    anyhow::bail!(
                        "session_env.zsh_zdotdir is only valid when session_env.zsh_origin = \"explicit_directory\""
                    );
                }
            }
        }
        Ok(())
    }
}

/// Agent configuration loaded from a TOML file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentConfig {
    /// Unique identifier for this agent.
    ///
    /// Empty means "not explicitly configured": the identity owner reuses the
    /// persisted id at `~/.nession/agent/identity`, or generates and persists
    /// `agent-{uuid}` on first run. A non-empty value is an operator override
    /// and wins over the persisted file (#91, #2973).
    #[serde(default)]
    pub agent_id: String,
    /// Human-readable display name shown in the web UI.
    /// When absent the UI falls back to the machine hostname.
    #[serde(default)]
    pub display_name: Option<String>,
    /// Central server WebSocket URL (e.g., "ws://localhost:8443").
    pub server_url: String,
    /// Authentication token for the central server.
    pub auth_token: String,
    /// This Agent's durable inbound token (#3440).
    ///
    /// Every inbound path verifies it: the Agent P2P listener (as the first
    /// `client.auth` frame) and embedded MCP (as its Bearer token). It is
    /// endpoint-owned — the Server Token never opens this Agent, and this token
    /// never opens the Server.
    ///
    /// **Operator override.** When empty, the Agent provisions a random token
    /// once and persists it beside this config file (`<config>.token`, mode
    /// 0600), reusing it across restarts. Rotation is a restart with a new
    /// value. An unreadable or malformed persisted token is a startup error,
    /// never a reason to generate another.
    ///
    /// `auth_token` remains the *outbound* Server credential; the two are
    /// different secrets and are never interchangeable.
    #[serde(default)]
    pub agent_token: String,
    /// How the agent attaches to tmux sessions.  Default: "plain".
    #[serde(default)]
    pub attach_mode: AttachMode,
    /// Address for the agent WebSocket server to listen on.
    #[serde(default = "default_listen_address")]
    pub listen_address: String,
    /// Path to TLS certificate PEM file (optional).
    #[serde(default)]
    pub tls_cert_path: Option<String>,
    /// Path to TLS private key PEM file (optional).
    #[serde(default)]
    pub tls_key_path: Option<String>,
    /// PEM trust anchors for the Server's outbound TLS certificate.
    ///
    /// Empty means the compiled-in public roots. A deployment whose Server
    /// endpoint presents a private-CA certificate — the cooperative handoff
    /// Agent ingress — sets this to the CA bundle, and the bundle's certificate
    /// must cover the host in `server_url`. When set, only these anchors are
    /// used for the Server connection; a missing or empty bundle fails startup.
    #[serde(default)]
    pub server_ca_path: Option<String>,
    /// Heartbeat interval in seconds.
    #[serde(default = "default_heartbeat_interval")]
    pub heartbeat_interval_secs: u64,
    /// Session poll interval in seconds.
    #[serde(default = "default_session_poll_interval")]
    pub session_poll_interval_secs: u64,
    /// Address advertised to clients for P2P connections (optional, legacy).
    /// If not set, the agent auto-detects its IP. Useful for NAT/VPN setups.
    /// Superseded by `advertise_addresses`; kept for backward compatibility.
    #[serde(default)]
    pub advertise_address: Option<String>,
    /// Public WebSocket URL that clients use to connect to this agent (legacy).
    /// Must be a complete `ws://` or `wss://` URL including protocol and `/ws`
    /// path (e.g. "wss://agent-nession.bestnathan.top/ws").
    /// When set, the server returns this URL verbatim to clients during session
    /// attach instead of constructing one from the agent's IP and port.
    /// Superseded by `advertise_addresses`; kept for backward compatibility.
    #[serde(default)]
    pub connect_url: Option<String>,
    /// Explicitly declared advertised endpoints (tunnels, ingress, custom).
    /// Merged with auto-detected NIC addresses, de-duplicated by URL. Prefer
    /// this over `advertise_address`/`connect_url` for multi-path setups.
    #[serde(default)]
    pub advertise_addresses: Vec<AdvertiseAddress>,
    /// Skip auto-detecting local network interfaces. When true, only
    /// `advertise_addresses` (and legacy fields) are advertised. Useful when
    /// the node's only reachable path is a tunnel and LAN IPs would mislead.
    #[serde(default)]
    pub disable_address_autodetect: bool,

    /// Default working directory for new tmux sessions.
    /// When not set, defaults to $HOME.
    #[serde(default = "default_working_dir")]
    pub default_working_dir: String,

    /// Root directory for file operations via the P2P WebSocket.
    /// When not set, defaults to `default_working_dir`.
    /// File operations are restricted to paths within this directory.
    #[serde(default)]
    pub file_root: Option<String>,

    /// Absolute path of the tmux socket this agent addresses with `tmux -S`.
    ///
    /// When unset, resolution falls to `$NESSION_TMUX_SOCKET` and then to
    /// `<temp dir>/nession-<uid>/tmux.sock`
    /// (see [`nession_common::tmux_socket`]). There is no fallback to tmux's
    /// default socket at any point: nession's sessions never share a server
    /// with the user's own.
    ///
    /// Set this to run two agents on one host, or when the default temp
    /// directory is unsuitable. The `nession` CLI applies the same resolution,
    /// so a value set here must be readable by whatever runs the CLI or it will
    /// list no sessions. Keep the path short — a unix socket path is capped at
    /// 103 bytes.
    #[serde(default)]
    pub tmux_socket_path: Option<String>,

    /// Multi-server discovery and admission policy (#4601).
    #[serde(default)]
    pub tmux: TmuxConfig,

    /// Durable local EROFS image cache (#3023).
    #[serde(default)]
    pub erofs: ErofsConfig,

    /// Logging configuration (optional). When omitted, defaults to
    /// `level = "info"`, `rotation = "daily"`, `retention_days = 7`.
    #[serde(default)]
    pub logging: LoggingConfig,

    /// Memory threshold percentage (0-100) for rejecting new sessions.
    ///
    /// When container memory usage exceeds this percentage of the cgroup limit,
    /// new session creation is refused with a clear error message to prevent
    /// container-level OOM (which kills every session, not just the hungry one).
    ///
    /// Default: 90%. Set to 100 to disable (not recommended).
    /// Only effective when running in a cgroup v2 container with readable metrics.
    #[serde(default = "default_memory_threshold_percent")]
    pub memory_threshold_percent: u8,

    /// The fixed column count for a Session this Agent creates (#2487).
    ///
    /// The Agent owns the tmux pane, so it owns the Session's authoritative
    /// width. This value is the **creation** width for a Session with no pane
    /// yet; an existing Session keeps the width its pane already has, and a
    /// later client resize may change only rows. In a central deployment the
    /// Server states the same release-selected value on create and relay
    /// attach; a direct P2P attach that has not measured falls back to this
    /// Agent value, so the release pipeline sets both from one parameter. In
    /// standalone mode this is the policy, read from `NESSION_TERMINAL_COLS`
    /// when the environment sets it.
    #[serde(default = "default_terminal_cols")]
    pub terminal_cols: u16,

    /// Host-local Sandbox backend configuration (#2681).
    #[serde(default)]
    pub sandbox: SandboxConfig,
    /// MCP access layer (`#565`, `#5647`). Enabled by default (`enabled = true`)
    /// on both native macOS/Linux and OCI: omitting `[mcp]` or omitting
    /// `enabled` under `[mcp]` defaults to `true`, while explicit
    /// `enabled = false` is preserved.
    ///
    /// The inbound token is `agent_token`: the Agent presents it to clients of
    /// its own P2P socket in standalone mode, and MCP reuses the same
    /// configured token source rather than inventing a second user system. It
    /// is **not** added to the P2P credential store for a Server-connected
    /// Agent — the MCP bearer check is independent of P2P authorization.
    #[serde(
        default = "McpConfig::default_enabled",
        deserialize_with = "McpConfig::deserialize_default_enabled"
    )]
    pub mcp: McpConfig,
    /// Opt-in read-only OCI Registry capability (`#4090`). Disabled unless
    /// `[registry] enabled = true`; the private local CAS is never exposed by
    /// default.
    #[serde(default)]
    pub registry: AgentRegistryConfig,
    /// Session Environment observation policy (#4711).
    #[serde(default)]
    pub session_env: SessionEnvConfig,
    /// Git capability execution budget (#4456).
    #[serde(default)]
    pub git: GitConfig,
    /// Optional exact version pin required for managed Codex launches. When
    /// unset (`None`), compatibility is negotiated via App Server JSON-RPC
    /// capability probing (`initialize` + `thread/loaded/list`). The Agent
    /// never installs or updates the CLI; operators provision the CLI.
    #[serde(default, deserialize_with = "deserialize_optional_nonempty_string")]
    pub codex_version: Option<String>,
    /// Agent-owned Chrome runtime. The executable must be explicitly configured.
    #[serde(default)]
    pub chrome: ChromeConfig,
    /// Optional shared OpenTelemetry runtime telemetry (`#4505`).
    /// Disabled by default (`enabled = false`): zero background tasks or egress.
    #[serde(default)]
    pub telemetry: nession_telemetry::TelemetryRuntimeConfig,
    /// Opt-in Memory P0 durable incremental conversation sync (`#5860`).
    /// Disabled by default (`enabled = false`): zero reads, commits, or egress.
    #[serde(default)]
    pub memory: nession_memory::MemorySyncConfig,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChromeConfig {
    pub executable: Option<std::path::PathBuf>,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            // Absent, not generated (#2973). A fresh UUID here looked like an
            // explicit override on every startup and replaced the persisted
            // identity — the instability #91 exists to prevent. The identity
            // owner generates and persists only when no persisted id exists.
            agent_id: String::new(),
            display_name: None,
            server_url: "ws://localhost:8443".to_string(),
            auth_token: String::new(),
            agent_token: String::new(),
            // `AttachMode`'s own default, not a second copy of it: this field
            // spelled `Plain` literally until #321 S3, which is one of the ways
            // a default can be changed in one place and not the other.
            attach_mode: AttachMode::default(),
            listen_address: default_listen_address(),
            tls_cert_path: None,
            tls_key_path: None,
            server_ca_path: None,
            heartbeat_interval_secs: default_heartbeat_interval(),
            session_poll_interval_secs: default_session_poll_interval(),
            advertise_address: None,
            connect_url: None,
            advertise_addresses: Vec::new(),
            disable_address_autodetect: false,
            default_working_dir: default_working_dir(),
            file_root: None,
            tmux_socket_path: None,
            tmux: TmuxConfig::default(),
            erofs: ErofsConfig::default(),
            logging: LoggingConfig::default(),
            memory_threshold_percent: default_memory_threshold_percent(),
            terminal_cols: default_terminal_cols(),
            sandbox: SandboxConfig::default(),
            mcp: McpConfig::default_enabled(),
            registry: AgentRegistryConfig::default(),
            session_env: SessionEnvConfig::default(),
            git: GitConfig::default(),
            codex_version: None,
            chrome: ChromeConfig::default(),
            telemetry: nession_telemetry::TelemetryRuntimeConfig::default(),
            memory: nession_memory::MemorySyncConfig::default(),
        }
    }
}

fn deserialize_optional_nonempty_string<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value: Option<String> = serde::Deserialize::deserialize(deserializer)?;
    Ok(value
        .map(|raw| raw.trim().to_string())
        .filter(|trimmed| !trimmed.is_empty()))
}

fn default_terminal_cols() -> u16 {
    DEFAULT_TERMINAL_COLS
}

impl AgentConfig {
    /// Apply runtime environment overrides (#2487).
    ///
    /// `NESSION_TERMINAL_COLS` has the same name and meaning as the Server's
    /// variable, so one release-level parameter configures both a central
    /// deployment and a standalone Agent. A standalone operator sets it (or
    /// `terminal_cols` in the TOML); the Agent never depends on a
    /// Server-only process environment.
    pub fn apply_env_overrides(&mut self) -> anyhow::Result<()> {
        self.apply_env_overrides_from(|name| std::env::var(name).ok())
    }

    /// The testable half of [`Self::apply_env_overrides`].
    pub fn apply_env_overrides_from(
        &mut self,
        get: impl Fn(&str) -> Option<String>,
    ) -> anyhow::Result<()> {
        if let Some(raw) = get(TERMINAL_COLS_ENV) {
            self.terminal_cols =
                nession_common::config::parse_terminal_cols(&raw).map_err(anyhow::Error::msg)?;
        }
        // An explicit TOML value wins over the environment. The environment is
        // only a default for deployments that do not write the section.
        if self.erofs.storage_dir.is_none() {
            if let Some(raw) = get(EROFS_STORAGE_DIR_ENV) {
                let value = raw.trim();
                if !value.is_empty() {
                    self.erofs.storage_dir = Some(value.to_string());
                }
            }
        }
        self.telemetry
            .apply_env_overrides_with(&get)
            .map_err(|e| anyhow::anyhow!("invalid telemetry environment override: {e}"))?;
        Ok(())
    }

    /// Validate the effective configuration before the runtime starts.
    pub fn validate(&self) -> anyhow::Result<()> {
        validate_terminal_cols(self.terminal_cols).map_err(anyhow::Error::msg)?;
        if let Some(version) = self.codex_version.as_deref() {
            let trimmed = version.trim();
            if !trimmed.is_empty() {
                anyhow::ensure!(
                    trimmed.split('.').count() == 3
                        && trimmed.split('.').all(|part| !part.is_empty()
                            && part.bytes().all(|byte| byte.is_ascii_digit())),
                    "codex_version must be an exact major.minor.patch version"
                );
            }
        }
        self.erofs.validate()?;
        self.tmux.discovery.validate()?;
        self.git.validate()?;
        self.session_env.validate()?;
        self.telemetry
            .validate(
                nession_telemetry::ServiceRole::Agent,
                env!("CARGO_PKG_VERSION"),
                &[],
            )
            .map_err(|e| anyhow::anyhow!("invalid [telemetry] configuration: {e}"))?;
        if let Some(raw) = &self.server_ca_path {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                validate_server_ca(trimmed)?;
            }
        }
        // Advertised endpoints are returned to clients verbatim during attach
        // (#4588). Refuse a non-WebSocket scheme or a hostless/credentialed URL
        // before the runtime starts, so a misconfiguration cannot downgrade the
        // transport a client derives from its own page or leak userinfo.
        if let Some(url) = &self.connect_url {
            validate_advertised_ws_url(url, "connect_url")?;
        }
        for (index, address) in self.advertise_addresses.iter().enumerate() {
            validate_advertised_ws_url(&address.url, &format!("advertise_addresses[{index}].url"))?;
        }
        // Embedded MCP's inbound token is validated against the *resolved*
        // token in `server::mcp::build`: `agent_token` may be empty here
        // because the runtime provisions one before the listener is built.
        Ok(())
    }
    /// Resolve the effective durable cache directory.
    ///
    /// Precedence: explicit `[erofs] storage_dir`, then `$NESSION_HOME/erofs`,
    /// then the documented native default (`/var/lib/nession/erofs` on Linux,
    /// `$HOME/.nession/erofs` elsewhere). There is no `/tmp` or container-layer
    /// fallback.
    pub fn effective_erofs_storage_dir(&self) -> anyhow::Result<ResolvedErofsStorage> {
        self.effective_erofs_storage_dir_from(
            std::env::var(nession_common::paths::NESSION_HOME_ENV)
                .ok()
                .as_deref(),
        )
    }

    /// The testable half of [`Self::effective_erofs_storage_dir`].
    pub fn effective_erofs_storage_dir_from(
        &self,
        nession_home: Option<&str>,
    ) -> anyhow::Result<ResolvedErofsStorage> {
        self.erofs.validate()?;
        if let Some(raw) = &self.erofs.storage_dir {
            return Ok(ResolvedErofsStorage {
                path: PathBuf::from(raw.trim()),
                explicit: true,
            });
        }
        if let Some(home) = nession_home.map(str::trim).filter(|home| !home.is_empty()) {
            let home = PathBuf::from(home);
            if !home.is_absolute() {
                anyhow::bail!("NESSION_HOME must be absolute to resolve the EROFS cache");
            }
            return Ok(ResolvedErofsStorage {
                path: home.join("erofs"),
                explicit: false,
            });
        }
        Ok(ResolvedErofsStorage {
            path: default_erofs_storage_dir()?,
            explicit: false,
        })
    }
}

/// Refuse an unusable outbound Server CA bundle before the runtime starts.
///
/// The cooperative Agent ingress presents a private-CA certificate; a missing,
/// unreadable or certificate-free bundle would otherwise surface only inside
/// the reconnect loop, after readiness was announced.
fn validate_server_ca(path: &str) -> anyhow::Result<()> {
    let path = Path::new(path);
    if !path.is_absolute() {
        anyhow::bail!("server_ca_path must be absolute");
    }
    let file = std::fs::File::open(path)
        .map_err(|error| anyhow::anyhow!("server_ca_path {path:?} is not readable: {error}"))?;
    let mut reader = std::io::BufReader::new(file);
    let mut count = 0usize;
    for cert in rustls_pemfile::certs(&mut reader) {
        cert.map_err(|error| {
            anyhow::anyhow!("server_ca_path {path:?} is not a PEM certificate bundle: {error}")
        })?;
        count += 1;
    }
    if count == 0 {
        anyhow::bail!("server_ca_path {path:?} contains no certificates");
    }
    Ok(())
}

/// Refuse an advertised client endpoint that is not a host-bearing WebSocket
/// URL (#4588).
///
/// `connect_url` and `advertise_addresses[].url` reach the browser verbatim.
/// Only `ws://` / `wss://` with a non-empty host is a valid advertised
/// endpoint: any other scheme (`http`, `https`, `javascript`, `file`, …) would
/// downgrade or bypass the secure transport the client derives from its own
/// page, and userinfo (`user:pass@host`) would leak a credential into every
/// attach reply. The canonical reader fails closed before the listener binds,
/// mirroring the Server's origin-allowlist validation.
fn validate_advertised_ws_url(url: &str, key: &str) -> anyhow::Result<()> {
    let trimmed = url.trim();
    let authority_and_path = trimmed
        .strip_prefix("ws://")
        .or_else(|| trimmed.strip_prefix("wss://"))
        .ok_or_else(|| {
            anyhow::anyhow!("{key} must be a ws:// or wss:// WebSocket URL; got {url:?}")
        })?;
    let authority = authority_and_path
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("");
    if authority.is_empty()
        || authority.contains('@')
        || authority
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
    {
        anyhow::bail!("{key} must name a bare host[:port] without userinfo; got {url:?}");
    }
    // IPv6 literals are bracketed; the host is the bracketed body. Otherwise
    // an optional trailing `:port` is split off and the host must remain.
    let host = if let Some(rest) = authority.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        authority.rsplit_once(':').map_or(authority, |(h, _)| h)
    };
    if host.is_empty() {
        anyhow::bail!("{key} must name a non-empty host; got {url:?}");
    }
    Ok(())
}

fn default_erofs_storage_dir() -> anyhow::Result<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        Ok(PathBuf::from("/var/lib/nession/erofs"))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let home = std::env::var("HOME").map_err(|_| {
            anyhow::anyhow!(
                "HOME is not set; configure erofs.storage_dir or NESSION_HOME for the EROFS cache"
            )
        })?;
        Ok(PathBuf::from(home).join(".nession").join("erofs"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_default_listen_address() {
        assert_eq!(default_listen_address(), "0.0.0.0:8080");
    }

    #[test]
    fn server_ca_path_is_optional_and_parsed_when_set() {
        assert!(AgentConfig::default().server_ca_path.is_none());
        let config: AgentConfig = toml::from_str(
            "server_url = \"wss://nession-server-agent-ingress:18081\"\n\
             auth_token = \"token\"\n\
             server_ca_path = \"/etc/nession/handoff-tls/ca.crt\"\n",
        )
        .expect("parse an Agent config with a Server CA");
        assert_eq!(
            config.server_ca_path.as_deref(),
            Some("/etc/nession/handoff-tls/ca.crt")
        );
    }

    #[test]
    fn server_ca_path_must_be_an_absolute_certificate_bundle() {
        let mut config = AgentConfig {
            server_ca_path: Some("relative/ca.pem".to_string()),
            ..Default::default()
        };
        assert!(
            config.validate().is_err(),
            "a relative path must be refused"
        );

        config.server_ca_path = Some("/nonexistent/nession-test/ca.pem".to_string());
        assert!(
            config.validate().is_err(),
            "an unreadable bundle must be refused"
        );

        let dir = tempfile::tempdir().expect("tempdir");
        let empty = dir.path().join("empty.pem");
        std::fs::write(&empty, "not a certificate").expect("write the invalid bundle");
        config.server_ca_path = Some(empty.to_string_lossy().into_owned());
        assert!(
            config.validate().is_err(),
            "a certificate-free bundle must be refused"
        );

        let key = rcgen::KeyPair::generate().expect("generate a test CA key");
        let params =
            rcgen::CertificateParams::new(Vec::<String>::new()).expect("empty CA SAN list");
        let ca = params.self_signed(&key).expect("self-sign the test CA");
        let valid = dir.path().join("ca.pem");
        std::fs::write(&valid, ca.pem()).expect("write the CA bundle");
        config.server_ca_path = Some(valid.to_string_lossy().into_owned());
        config.validate().expect("a CA PEM bundle is accepted");
    }

    /// Embedded MCP still refuses an empty inbound token, but the refusal
    /// happens at mount, against the **resolved** token (#3440).
    ///
    /// `AgentConfig::validate` deliberately leaves `agent_token` alone: the
    /// runtime resolves the durable token first (operator override, else the
    /// persisted value, else a generated one) and only then mounts MCP. So an
    /// empty configured value is no longer a startup error by itself, while a
    /// mount with no token at all is still refused (fail closed).
    #[test]
    fn mcp_enabled_requires_an_inbound_token_at_mount_time() {
        let mut config = AgentConfig::default();
        config.mcp.enabled = true;
        config
            .validate()
            .expect("an empty agent_token is provisioned by the runtime");

        let error = config
            .mcp
            .validate_for_host("", "agent_token")
            .expect_err("mounting MCP without a token must be refused");
        assert!(error.to_string().contains("agent_token"), "{error}");

        config
            .mcp
            .validate_for_host("agent-secret", "agent_token")
            .expect("a resolved token makes MCP startable");
    }

    /// #5647 SC-01: Agent embedded MCP defaults to enabled (`enabled = true`)
    /// for fresh defaults, legacy configs omitting `[mcp]`, and `[mcp]` tables
    /// omitting `enabled`, while preserving explicit `[mcp] enabled = false`.
    #[test]
    fn mcp_defaults_enabled_for_agent_and_preserves_explicit_false() {
        assert!(
            AgentConfig::default().mcp.enabled,
            "AgentConfig::default() must enable embedded MCP by default"
        );

        let legacy_no_mcp: AgentConfig = toml::from_str(
            r#"
server_url = "ws://127.0.0.1:8443"
auth_token = "server-secret"
listen_address = "127.0.0.1:18443"
"#,
        )
        .expect("parse legacy config without [mcp]");
        assert!(
            legacy_no_mcp.mcp.enabled,
            "legacy Agent config without [mcp] must default to enabled = true"
        );
        assert_eq!(legacy_no_mcp.mcp.path, "/mcp");

        let partial_mcp: AgentConfig = toml::from_str(
            r#"
server_url = "ws://127.0.0.1:8443"
auth_token = "server-secret"
[mcp]
path = "/custom-mcp"
"#,
        )
        .expect("parse [mcp] table omitting enabled");
        assert!(
            partial_mcp.mcp.enabled,
            "[mcp] table omitting enabled must default to enabled = true"
        );
        assert_eq!(partial_mcp.mcp.path, "/custom-mcp");

        let explicit_disabled: AgentConfig = toml::from_str(
            r#"
server_url = "ws://127.0.0.1:8443"
auth_token = "server-secret"
[mcp]
enabled = false
"#,
        )
        .expect("parse explicit [mcp] enabled = false");
        assert!(
            !explicit_disabled.mcp.enabled,
            "explicit [mcp] enabled = false must be preserved"
        );
    }

    #[test]
    fn test_default_heartbeat_interval() {
        assert_eq!(default_heartbeat_interval(), 10);
    }

    #[test]
    fn test_default_session_poll_interval() {
        assert_eq!(default_session_poll_interval(), 5);
    }

    #[test]
    fn test_default_working_dir() {
        let dir = default_working_dir();
        // Either HOME or "/"
        assert!(!dir.is_empty());
    }

    #[test]
    fn test_default_network_type() {
        assert_eq!(default_network_type(), NetworkType::Tunnel);
    }

    #[test]
    fn test_agent_config_default() {
        let config = AgentConfig::default();
        // Absent, not generated (#2973). A default config must not masquerade
        // as an operator-supplied identity: the identity owner reuses a
        // persisted id for absent config, and generates one only when there is
        // none. A fresh UUID here overwrote the persisted id on every restart.
        assert!(config.agent_id.is_empty());
        assert_eq!(config.server_url, "ws://localhost:8443");
        assert_eq!(config.listen_address, "0.0.0.0:8080");
        assert_eq!(config.heartbeat_interval_secs, 10);
        assert_eq!(config.session_poll_interval_secs, 5);
        assert!(config.tls_cert_path.is_none());
        assert!(config.tls_key_path.is_none());
        assert!(config.advertise_address.is_none());
        assert!(config.connect_url.is_none());
        assert!(config.advertise_addresses.is_empty());
        assert!(!config.disable_address_autodetect);
        assert!(config.file_root.is_none());
        assert!(config.display_name.is_none());
    }

    #[test]
    fn test_advertise_address_into_agent_address() {
        let advertise = AdvertiseAddress {
            url: "wss://example.com/ws".to_string(),
            label: Some("test".to_string()),
            network_type: NetworkType::Tunnel,
            priority: 5,
            probe_url: Some("https://example.com/probe".to_string()),
        };
        let agent_addr = advertise.into_agent_address();
        assert_eq!(agent_addr.url, "wss://example.com/ws");
        assert_eq!(agent_addr.label, Some("test".to_string()));
        assert_eq!(agent_addr.network_type, NetworkType::Tunnel);
        assert_eq!(agent_addr.priority, 5);
        assert_eq!(
            agent_addr.probe_url.as_deref(),
            Some("https://example.com/probe")
        );
    }

    #[test]
    fn test_advertise_address_defaults() {
        let toml_str = r#"url = "wss://example.com/ws""#;
        let advertise: AdvertiseAddress = toml::from_str(toml_str).unwrap();
        assert_eq!(advertise.url, "wss://example.com/ws");
        assert!(advertise.label.is_none());
        assert_eq!(advertise.network_type, NetworkType::Tunnel);
        assert_eq!(advertise.priority, 0);
    }

    #[test]
    fn tmux_discovery_defaults_are_read_only_and_bounded() {
        let discovery = TmuxDiscoveryConfig::default();
        assert!(
            discovery.enabled,
            "local read-only discovery is on by default"
        );
        assert_eq!(discovery.admission, TmuxDiscoveryAdmission::None);
        assert!(discovery.extra_socket_paths.is_empty());
        assert!(discovery.allow_socket_paths.is_empty());
        assert_eq!(discovery.scan_interval_secs, 15);
        assert_eq!(discovery.inventory_interval_secs, 2);
        assert_eq!(discovery.max_candidates, 128);
        assert_eq!(discovery.max_concurrent_probes, 4);
        assert_eq!(discovery.probe_timeout_ms, 2_000);
        assert_eq!(discovery.scan_budget_ms, 10_000);
        assert_eq!(discovery.inventory_budget_ms, None);
        discovery.validate().expect("defaults must be valid");
    }

    #[test]
    fn tmux_discovery_validates_explicit_inventory_budget() {
        let mut config = AgentConfig::default();
        config.tmux.discovery.probe_timeout_ms = 500;
        config.tmux.discovery.inventory_budget_ms = Some(2_000);
        config
            .validate()
            .expect("explicit inventory_budget_ms >= probe_timeout_ms is valid");

        let mut too_small = AgentConfig::default();
        too_small.tmux.discovery.inventory_budget_ms = Some(50);
        assert!(too_small.validate().is_err());

        let mut too_large = AgentConfig::default();
        too_large.tmux.discovery.inventory_budget_ms = Some(300_001);
        assert!(too_large.validate().is_err());

        let mut below_probe = AgentConfig::default();
        below_probe.tmux.discovery.probe_timeout_ms = 2_000;
        below_probe.tmux.discovery.inventory_budget_ms = Some(1_000);
        assert!(below_probe.validate().is_err());
    }

    #[test]
    fn tmux_discovery_parses_the_documented_toml_shape() {
        let config: AgentConfig = toml::from_str(
            r#"
server_url = "ws://localhost:8443"
auth_token = "t"

[tmux.discovery]
enabled = false
extra_socket_paths = ["/srv/team/tmux.sock"]
exclude_socket_paths = ["/srv/team/old.sock"]
admission = "allowlist"
allow_socket_paths = ["/srv/team/tmux.sock"]
scan_interval_secs = 30
inventory_interval_secs = 3
max_candidates = 32
max_concurrent_probes = 2
probe_timeout_ms = 1500
scan_budget_ms = 8000
"#,
        )
        .expect("documented discovery config must parse");
        let discovery = &config.tmux.discovery;
        assert!(!discovery.enabled);
        assert_eq!(discovery.admission, TmuxDiscoveryAdmission::Allowlist);
        assert_eq!(discovery.extra_socket_paths, vec!["/srv/team/tmux.sock"]);
        assert_eq!(discovery.allow_socket_paths, vec!["/srv/team/tmux.sock"]);
        config.validate().expect("parsed config must validate");
        let rendered = toml::to_string(&config).expect("serialize");
        assert!(rendered.contains("[tmux.discovery]"));
    }

    #[test]
    fn tmux_discovery_rejects_a_configured_test_root() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir
            .path()
            .join("nession-test-runtime.abc123")
            .join("tmux.sock")
            .to_string_lossy()
            .into_owned();
        for key in ["extra_socket_paths", "allow_socket_paths"] {
            let mut config = AgentConfig::default();
            if key == "extra_socket_paths" {
                config.tmux.discovery.extra_socket_paths = vec![path.clone()];
            } else {
                config.tmux.discovery.admission = TmuxDiscoveryAdmission::Allowlist;
                config.tmux.discovery.allow_socket_paths = vec![path.clone()];
            }
            let error = config
                .validate()
                .expect_err("a test-run path must not be configurable");
            assert!(error.to_string().contains("test-run"), "{error}");
        }
        // An exclusion list may name a test root; it only makes it more
        // excluded.
        let mut config = AgentConfig::default();
        config.tmux.discovery.exclude_socket_paths = vec![path];
        config.validate().expect("excluding a test root is valid");
    }

    #[test]
    fn tmux_discovery_rejects_relative_traversal_and_blank_paths() {
        for path in ["relative/tmux.sock", "/tmp/../etc/tmux.sock", "  "] {
            let mut config = AgentConfig::default();
            config.tmux.discovery.extra_socket_paths = vec![path.to_string()];
            assert!(config.validate().is_err(), "{path:?} must be refused");
        }
    }

    #[test]
    fn tmux_discovery_allowlist_needs_an_entry() {
        let mut config = AgentConfig::default();
        config.tmux.discovery.admission = TmuxDiscoveryAdmission::Allowlist;
        let error = config.validate().expect_err("empty allowlist");
        assert!(error.to_string().contains("allow_socket_paths"), "{error}");
    }

    #[test]
    fn tmux_discovery_bounds_are_finite() {
        let mut config = AgentConfig::default();
        config.tmux.discovery.scan_interval_secs = 0;
        assert!(config.validate().is_err());
        let mut config = AgentConfig::default();
        config.tmux.discovery.max_candidates = 0;
        assert!(config.validate().is_err());
        let mut config = AgentConfig::default();
        config.tmux.discovery.max_concurrent_probes = 33;
        assert!(config.validate().is_err());
        let mut config = AgentConfig::default();
        config.tmux.discovery.probe_timeout_ms = 20_000;
        config.tmux.discovery.scan_budget_ms = 10_000;
        assert!(config.validate().is_err());
    }

    #[test]
    fn disabling_discovery_does_not_change_the_primary_socket() {
        let mut config = AgentConfig {
            tmux_socket_path: Some("/tmp/nession-primary/tmux.sock".to_string()),
            ..AgentConfig::default()
        };
        config.tmux.discovery.enabled = false;
        config
            .validate()
            .expect("primary remains valid with discovery off");
        assert_eq!(
            config.tmux_socket_path.as_deref(),
            Some("/tmp/nession-primary/tmux.sock")
        );
    }

    fn config_with_connect_url(url: &str) -> AgentConfig {
        AgentConfig {
            connect_url: Some(url.to_string()),
            ..Default::default()
        }
    }

    #[test]
    fn advertised_endpoints_accept_canonical_wss_and_legacy_lan_ws() {
        // #4588: the canonical single-label WSS hosts and the preserved
        // nhome.local LAN endpoint are both valid advertised WebSocket URLs.
        for url in [
            "wss://agent-nession.bestnathan.top/ws",
            "wss://staging-agent-nession.bestnathan.top/ws",
            "wss://staging-01-agent-nession.bestnathan.top/ws",
            "wss://preprod-agent-nession.bestnathan.top/ws",
            "ws://agent.nession.nhome.local/ws",
            "ws://staging.agent.nession.nhome.local/ws",
            "ws://[::1]:19090/ws",
        ] {
            config_with_connect_url(url)
                .validate()
                .unwrap_or_else(|error| panic!("{url} must validate: {error}"));
        }
    }

    #[test]
    fn advertised_endpoints_reject_non_websocket_schemes() {
        // A non-WebSocket scheme would downgrade or bypass the transport the
        // client derives from its own page; the canonical reader fails closed.
        for url in [
            "http://agent-nession.bestnathan.top/ws",
            "https://agent-nession.bestnathan.top/ws",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "agent-nession.bestnathan.top/ws",
            "",
        ] {
            let error = config_with_connect_url(url)
                .validate()
                .expect_err("non-ws scheme must be refused");
            assert!(error.to_string().contains("connect_url"), "{error}");
        }
    }

    #[test]
    fn advertised_endpoints_reject_hostless_or_credentialed_urls() {
        for url in [
            "ws://",
            "wss:///ws",
            "ws://:8080/ws",
            "wss://user:pass@agent-nession.bestnathan.top/ws",
            "wss://agent nession.bestnathan.top/ws",
        ] {
            assert!(
                config_with_connect_url(url).validate().is_err(),
                "{url} must be refused"
            );
        }
    }

    #[test]
    fn advertise_addresses_validation_names_the_indexed_key() {
        let config = AgentConfig {
            advertise_addresses: vec![
                AdvertiseAddress {
                    url: "wss://staging-agent-nession.bestnathan.top/ws".to_string(),
                    label: None,
                    network_type: NetworkType::Tunnel,
                    priority: 0,
                    probe_url: None,
                },
                AdvertiseAddress {
                    url: "http://staging-agent-nession.bestnathan.top/ws".to_string(),
                    label: None,
                    network_type: NetworkType::Tunnel,
                    priority: 0,
                    probe_url: None,
                },
            ],
            ..Default::default()
        };
        let error = config.validate().expect_err("http advertise URL refused");
        assert!(
            error.to_string().contains("advertise_addresses[1].url"),
            "{error}"
        );
    }

    #[test]
    fn entrypoint_advertise_projection_parses_and_validates() {
        // The exact TOML shape deploy/entrypoint-agent.sh projects from
        // AGENT_ADVERTISE_URLS: one url-only table per comma-separated URL,
        // defaults filled by the canonical reader.
        let toml_str = r#"
agent_id = "test-agent"
server_url = "ws://nession-server-staging:18080"
auth_token = "token123"
connect_url = "ws://staging.agent.nession.nhome.local/ws"

[[advertise_addresses]]
url = "wss://staging-agent-nession.bestnathan.top/ws"

[[advertise_addresses]]
url = "wss://staging-01-agent-nession.bestnathan.top/ws"
"#;
        let config: AgentConfig = toml::from_str(toml_str).unwrap();
        config
            .validate()
            .expect("projected advertise URLs validate");
        assert_eq!(config.advertise_addresses.len(), 2);
        assert_eq!(
            config.advertise_addresses[0].url,
            "wss://staging-agent-nession.bestnathan.top/ws"
        );
        assert_eq!(
            config.advertise_addresses[0].network_type,
            NetworkType::Tunnel
        );
    }

    #[test]
    fn test_agent_config_serde_minimal() {
        let toml_str = r#"
            agent_id = "test-agent"
            server_url = "ws://localhost:9090"
            auth_token = "token123"
        "#;
        let config: AgentConfig = toml::from_str(toml_str).unwrap();
        assert_eq!(config.agent_id, "test-agent");
        assert_eq!(config.server_url, "ws://localhost:9090");
        assert_eq!(config.auth_token, "token123");
        assert_eq!(config.listen_address, "0.0.0.0:8080");
    }

    #[test]
    fn an_omitted_agent_id_is_an_absent_identity_not_a_parse_error() {
        // The stable-identity contract treats an absent `agent_id` as "reuse
        // the persisted identity", so a config that does not mention it must
        // parse. It previously demanded the key and failed without the
        // generated default to fall back on.
        let config: AgentConfig = toml::from_str(
            r#"
            server_url = "ws://localhost:9090"
            auth_token = "token123"
        "#,
        )
        .unwrap();
        assert!(config.agent_id.is_empty());
    }

    #[test]
    fn test_attach_mode_default_is_control() {
        // The default decides what the browser's terminal *is*: under `plain`
        // tmux's client owns the outer terminal and xterm never has history to
        // scroll, so #321's scrollback goals and #1096's mouse criteria are
        // unreachable. Flipping this back would make them unreachable again
        // without any other test noticing.
        let config: AgentConfig = toml::from_str(
            r#"
            agent_id = "test"
            server_url = "ws://localhost:8443"
            auth_token = "tok"
            "#,
        )
        .unwrap();
        assert!(matches!(config.attach_mode, AttachMode::Control));
        // And `plain` is still expressible, because it is still selectable.
        let explicit: AgentConfig = toml::from_str(
            r#"
            agent_id = "test"
            server_url = "ws://localhost:8443"
            auth_token = "tok"
            attach_mode = "plain"
            "#,
        )
        .unwrap();
        assert!(matches!(explicit.attach_mode, AttachMode::Plain));
    }

    #[test]
    fn test_attach_mode_control() {
        let config: AgentConfig = toml::from_str(
            r#"
            agent_id = "test"
            server_url = "ws://localhost:8443"
            auth_token = "tok"
            attach_mode = "control"
            "#,
        )
        .unwrap();
        assert!(matches!(config.attach_mode, AttachMode::Control));
    }

    #[test]
    fn test_display_name_from_config() {
        let config: AgentConfig = toml::from_str(
            r#"
            agent_id = "test"
            server_url = "ws://localhost:8443"
            auth_token = "tok"
            display_name = "🏠 家庭服务器"
            "#,
        )
        .unwrap();
        assert_eq!(config.display_name, Some("🏠 家庭服务器".to_string()));
    }

    #[test]
    fn test_display_name_absent() {
        let config: AgentConfig = toml::from_str(
            r#"
            agent_id = "test"
            server_url = "ws://localhost:8443"
            auth_token = "tok"
            "#,
        )
        .unwrap();
        assert!(config.display_name.is_none());
    }

    #[test]
    fn tmux_socket_path_absent_by_default() {
        // Absent means "resolve it" (env var, then the documented default) —
        // never "use tmux's default socket".
        let config: AgentConfig = toml::from_str(
            r#"
            agent_id = "test"
            server_url = "ws://localhost:8443"
            auth_token = "tok"
            "#,
        )
        .unwrap();
        assert!(config.tmux_socket_path.is_none());
    }

    #[test]
    fn tmux_socket_path_parsed_from_config() {
        let config: AgentConfig = toml::from_str(
            r#"
            agent_id = "test"
            server_url = "ws://localhost:8443"
            auth_token = "tok"
            tmux_socket_path = "/tmp/nession-agent-b/tmux.sock"
            "#,
        )
        .unwrap();
        assert_eq!(
            config.tmux_socket_path.as_deref(),
            Some("/tmp/nession-agent-b/tmux.sock")
        );
    }

    #[test]
    fn tmux_socket_path_round_trips_through_serde() {
        // The agent serialises its config back out (e.g. `nession agent init`),
        // so a value set by the operator has to survive the round trip.
        let config = AgentConfig {
            tmux_socket_path: Some("/tmp/nession-rt/tmux.sock".to_string()),
            ..Default::default()
        };
        let toml_str = toml::to_string(&config).unwrap();
        let parsed: AgentConfig = toml::from_str(&toml_str).unwrap();
        assert_eq!(
            parsed.tmux_socket_path.as_deref(),
            Some("/tmp/nession-rt/tmux.sock")
        );
    }

    // --- Inlined from tests/config_test.rs ---

    #[test]
    fn test_agent_config_defaults_from_integration() {
        let config = AgentConfig::default();
        assert!(config.agent_id.is_empty());
        assert_eq!(config.server_url, "ws://localhost:8443");
        assert_eq!(config.auth_token, "");
        assert_eq!(config.listen_address, "0.0.0.0:8080");
        assert!(config.tls_cert_path.is_none());
        assert!(config.tls_key_path.is_none());
        assert_eq!(config.heartbeat_interval_secs, 10);
        assert_eq!(config.session_poll_interval_secs, 5);
        assert!(config.advertise_address.is_none());
        assert!(config.connect_url.is_none());
    }

    #[test]
    fn test_agent_config_parsing_minimal_from_integration() {
        let toml = r#"
agent_id = "my-agent"
server_url = "wss://server.example.com"
auth_token = "secret123"
"#;
        let config: AgentConfig = toml::from_str(toml).unwrap();
        assert_eq!(config.agent_id, "my-agent");
        assert_eq!(config.server_url, "wss://server.example.com");
        assert_eq!(config.auth_token, "secret123");
        assert_eq!(config.listen_address, "0.0.0.0:8080"); // default
        assert_eq!(config.heartbeat_interval_secs, 10); // default
    }

    #[test]
    fn test_agent_config_parsing_full_from_integration() {
        let toml = r#"
agent_id = "prod-agent"
server_url = "wss://nession.example.com"
auth_token = "prod-token"
listen_address = "0.0.0.0:9090"
tls_cert_path = "/etc/nession/cert.pem"
tls_key_path = "/etc/nession/key.pem"
heartbeat_interval_secs = 15
session_poll_interval_secs = 3
advertise_address = "agent.example.com"
connect_url = "wss://agent.example.com/ws"
"#;
        let config: AgentConfig = toml::from_str(toml).unwrap();
        assert_eq!(config.agent_id, "prod-agent");
        assert_eq!(config.listen_address, "0.0.0.0:9090");
        assert_eq!(
            config.tls_cert_path,
            Some("/etc/nession/cert.pem".to_string())
        );
        assert_eq!(
            config.tls_key_path,
            Some("/etc/nession/key.pem".to_string())
        );
        assert_eq!(config.heartbeat_interval_secs, 15);
        assert_eq!(config.session_poll_interval_secs, 3);
        assert_eq!(
            config.advertise_address,
            Some("agent.example.com".to_string())
        );
        assert_eq!(
            config.connect_url,
            Some("wss://agent.example.com/ws".to_string())
        );
    }

    #[test]
    fn test_agent_config_parsing_optional_fields_none_from_integration() {
        let toml = r#"
agent_id = "agent-1"
server_url = "ws://localhost:8443"
auth_token = ""
"#;
        let config: AgentConfig = toml::from_str(toml).unwrap();
        assert!(config.tls_cert_path.is_none());
        assert!(config.tls_key_path.is_none());
        assert!(config.advertise_address.is_none());
        assert!(config.connect_url.is_none());
    }

    #[test]
    fn terminal_cols_defaults_for_a_config_written_before_2487() {
        let config: AgentConfig = toml::from_str(
            r#"
agent_id = "agent-1"
server_url = "ws://localhost:8443"
auth_token = ""
"#,
        )
        .unwrap();
        assert_eq!(config.terminal_cols, DEFAULT_TERMINAL_COLS);
        config.validate().unwrap();
    }

    #[test]
    fn terminal_cols_reads_from_toml_and_the_environment_wins() {
        let mut config: AgentConfig = toml::from_str(
            r#"
agent_id = "agent-1"
server_url = "ws://localhost:8443"
auth_token = ""
terminal_cols = 80
"#,
        )
        .unwrap();
        assert_eq!(config.terminal_cols, 80);

        config
            .apply_env_overrides_from(|name| (name == TERMINAL_COLS_ENV).then(|| "96".to_string()))
            .unwrap();
        assert_eq!(config.terminal_cols, 96);

        let mut invalid = AgentConfig::default();
        assert!(invalid
            .apply_env_overrides_from(|name| {
                (name == TERMINAL_COLS_ENV).then(|| "not-a-width".to_string())
            })
            .is_err());
        invalid.terminal_cols = 0;
        assert!(invalid.validate().is_err());
    }
}

#[cfg(test)]
mod erofs_tests {
    use super::*;

    #[test]
    fn an_explicit_toml_cache_path_wins_over_the_environment() {
        let mut config = AgentConfig::default();
        config.erofs.storage_dir = Some("/srv/nession/erofs".to_string());
        config
            .apply_env_overrides_from(|name| {
                (name == EROFS_STORAGE_DIR_ENV).then(|| "/env/erofs".to_string())
            })
            .unwrap();
        assert_eq!(
            config.erofs.storage_dir.as_deref(),
            Some("/srv/nession/erofs")
        );
        let resolved = config
            .effective_erofs_storage_dir_from(Some("/data"))
            .unwrap();
        assert_eq!(resolved.path, PathBuf::from("/srv/nession/erofs"));
        assert!(resolved.explicit);
    }

    #[test]
    fn the_environment_fills_an_absent_toml_path_and_home_wins_when_both_are_absent() {
        let mut config = AgentConfig::default();
        config
            .apply_env_overrides_from(|name| {
                (name == EROFS_STORAGE_DIR_ENV).then(|| "/env/erofs".to_string())
            })
            .unwrap();
        assert_eq!(config.erofs.storage_dir.as_deref(), Some("/env/erofs"));

        let config = AgentConfig::default();
        let resolved = config
            .effective_erofs_storage_dir_from(Some("/data"))
            .unwrap();
        assert_eq!(resolved.path, PathBuf::from("/data/erofs"));
        assert!(!resolved.explicit);
    }

    #[test]
    fn relative_empty_and_parent_cache_paths_are_refused() {
        for value in ["", "relative/erofs", "/data/../etc"] {
            let mut config = AgentConfig::default();
            config.erofs.storage_dir = Some(value.to_string());
            assert!(config.validate().is_err(), "path {value:?} must be refused");
        }
        let mut config = AgentConfig::default();
        config.erofs.storage_dir = Some("/".to_string());
        assert!(config.validate().is_ok());
    }

    #[test]
    fn erofs_registry_defaults_and_validation_work() {
        let cfg = ErofsRegistryConfig::default();
        assert_eq!(cfg.default_registry, "server");
        assert!(cfg.insecure_registries.is_empty());
        assert_eq!(
            cfg.redirect_hosts,
            vec!["pkg-containers.githubusercontent.com".to_string()]
        );
        assert!(cfg.allowed_registries.is_empty());
        assert!(cfg.is_allowed_server());
        assert!(cfg.is_allowed_oci("ghcr.io", "bestnathan/nession-toolchain"));
        assert!(!cfg.is_insecure_authority("192.168.2.123:2233"));
        assert!(cfg.is_insecure_authority("127.0.0.1:5000"));
        cfg.validate().unwrap();

        let parsed: AgentConfig = toml::from_str(
            r#"
            server_url = "ws://127.0.0.1:8080/ws"
            auth_token = "tok"

            [erofs.registry]
            default_registry = "ghcr.io/bestnathan"
            insecure_registries = ["192.168.2.123:2233"]
            redirect_hosts = ["pkg-containers.githubusercontent.com", "cdn.example.com"]
            allowed_registries = ["server", "ghcr.io/bestnathan", "192.168.2.123:2233"]
            "#,
        )
        .unwrap();
        parsed.validate().unwrap();
        assert_eq!(parsed.erofs.registry.default_registry, "ghcr.io/bestnathan");
        assert!(parsed
            .erofs
            .registry
            .is_insecure_authority("192.168.2.123:2233"));
        assert!(parsed.erofs.registry.is_allowed_server());
        assert!(parsed
            .erofs
            .registry
            .is_allowed_oci("ghcr.io", "bestnathan/nession-toolchain"));
        assert!(!parsed
            .erofs
            .registry
            .is_allowed_oci("ghcr.io", "other/repo"));
        assert!(!parsed
            .erofs
            .registry
            .is_allowed_oci("docker.io", "library/jq"));

        // Grant-advisory redirect hosts cannot widen Agent's own allowlist.
        assert_eq!(
            parsed.erofs.registry.effective_redirect_hosts(&[
                "evil.example.com".to_string(),
                "cdn.example.com".to_string(),
            ]),
            vec!["cdn.example.com".to_string()]
        );

        let mut bad = AgentConfig::default();
        bad.erofs.registry.default_registry = "https://ghcr.io".to_string();
        assert!(bad.validate().is_err());
        let mut bad_insecure = AgentConfig::default();
        bad_insecure.erofs.registry.insecure_registries =
            vec!["http://192.168.2.123:2233".to_string()];
        assert!(bad_insecure.validate().is_err());
    }

    #[test]
    fn a_relative_home_is_refused_rather_than_resolved_against_the_cwd() {
        let config = AgentConfig::default();
        assert!(config
            .effective_erofs_storage_dir_from(Some("relative-home"))
            .is_err());
    }

    #[test]
    fn the_git_execution_budget_has_documented_defaults() {
        let limits = AgentConfig::default().git.execution_limits();
        assert_eq!(limits.max_child_processes, 8);
        assert_eq!(limits.max_reads_per_worktree, 2);
        assert_eq!(limits.max_outstanding_operations, 32);
        assert_eq!(limits.read_deadline, std::time::Duration::from_secs(10));
        assert_eq!(limits.mutation_deadline, std::time::Duration::from_secs(30));
    }

    #[test]
    fn the_git_execution_budget_is_configurable_from_toml() {
        let config: AgentConfig = toml::from_str(
            r#"
            server_url = "ws://localhost:8443"
            auth_token = ""

            [git]
            max_child_processes = 3
            max_reads_per_worktree = 1
            max_outstanding_operations = 7
            read_deadline_ms = 1500
            mutation_deadline_ms = 4500
            "#,
        )
        .expect("the [git] section parses");
        let limits = config.git.execution_limits();
        assert_eq!(limits.max_child_processes, 3);
        assert_eq!(limits.max_reads_per_worktree, 1);
        assert_eq!(limits.max_outstanding_operations, 7);
        assert_eq!(limits.read_deadline, std::time::Duration::from_millis(1500));
        assert_eq!(
            limits.mutation_deadline,
            std::time::Duration::from_millis(4500)
        );
        assert!(config.validate().is_ok());
    }

    #[test]
    fn a_zero_git_budget_is_refused_instead_of_disabling_git() {
        let mut config = AgentConfig::default();
        config.git.max_child_processes = 0;
        assert!(config.validate().is_err());
        config.git.max_child_processes = 1;
        config.git.read_deadline_ms = 0;
        assert!(config.validate().is_err());
    }

    #[test]
    fn codex_version_defaults_to_none_and_validates_when_set() {
        let default_cfg = AgentConfig::default();
        assert_eq!(default_cfg.codex_version, None);
        assert!(default_cfg.validate().is_ok());

        let blank_cfg: AgentConfig = toml::from_str(
            r#"
            server_url = "ws://localhost:8443"
            auth_token = ""
            codex_version = "   "
            "#,
        )
        .expect("blank codex_version parses");
        assert_eq!(blank_cfg.codex_version, None);
        assert!(blank_cfg.validate().is_ok());

        let valid_cfg: AgentConfig = toml::from_str(
            r#"
            server_url = "ws://localhost:8443"
            auth_token = ""
            codex_version = "0.179.0"
            "#,
        )
        .expect("valid codex_version parses");
        assert_eq!(valid_cfg.codex_version.as_deref(), Some("0.179.0"));
        assert!(valid_cfg.validate().is_ok());

        for bad in ["0.179", "0.179.0-beta", "abc.def.ghi", "1..3"] {
            let cfg = AgentConfig {
                codex_version: Some(bad.to_string()),
                ..Default::default()
            };
            assert!(cfg.validate().is_err(), "expected invalid: {bad}");
        }
    }

    #[test]
    fn memory_sync_config_defaults_disabled_and_lossless() {
        let default_cfg = AgentConfig::default();
        assert!(!default_cfg.memory.enabled);
        assert!(!default_cfg.memory.strip_telemetry);
        assert!(!default_cfg.memory.strip_encrypted_content);
        assert!(!default_cfg.memory.s3_enabled);
        assert_eq!(default_cfg.memory.segment_max_bytes, 16 * 1024 * 1024);
        assert_eq!(default_cfg.memory.batch_interval_secs, 3600);

        let parsed: AgentConfig = toml::from_str(
            r#"
            server_url = "ws://localhost:8443"
            auth_token = ""
            [memory]
            enabled = true
            agent_id = "agent-test"
            allowlisted_repos = ["BestNathan/nession"]
            "#,
        )
        .expect("memory config parses");
        assert!(parsed.memory.enabled);
        assert_eq!(parsed.memory.agent_id, "agent-test");
        assert_eq!(parsed.memory.allowlisted_repos, vec!["BestNathan/nession"]);
        assert!(!parsed.memory.strip_telemetry);
        assert!(!parsed.memory.strip_encrypted_content);
    }
}
