//! The CLI's parsing owner: every command, argument and default description.
//!
//! This module declares the **surface** only. Dispatch belongs to
//! [`crate::commands`], configuration resolution to [`crate::configuration`],
//! remote target/credential resolution to [`crate::connection`], and daemon
//! lifecycle primitives to [`crate::lifecycle`]. A new flag is added here and
//! then consumed by exactly one leaf handler, whose file lives under
//! `commands/`.

use clap::{Parser, Subcommand, ValueEnum};

/// Where `agent|server logs` reads from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum LogSourceArg {
    /// The component's rolling runtime log files (default).
    Runtime,
    /// Bounded startup diagnostics captured before/around runtime logging.
    Startup,
    /// The managed OS service capture (Agent only; the Server has none).
    Service,
}

/// The minimum persisted severity a runtime line must have to be shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum LogLevelArg {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}

/// Options shared by `nession agent logs` and `nession server logs`.
///
/// Both leaves expose exactly this set; the leaf handler only chooses the
/// component. Validation (invalid combinations, source-specific filters) is
/// owned by `crate::local_logs::query`, not Clap.
#[derive(clap::Args, Clone, Debug)]
pub struct LogsArgs {
    /// Number of matching lines to show (default: 100; 0 is allowed;
    /// filtering happens before the tail)
    #[arg(short = 'n', long = "tail", value_name = "N")]
    pub tail: Option<usize>,

    /// Print the tail, then keep printing appended lines (Ctrl-C stops only
    /// the reader)
    #[arg(short = 'f', long)]
    pub follow: bool,

    /// Lower bound: a duration such as 30m/1h30m or an RFC3339 timestamp with
    /// a UTC offset
    #[arg(long, value_name = "WHEN")]
    pub since: Option<String>,

    /// Upper bound as an RFC3339 timestamp with a UTC offset; with --follow
    /// the reader stops at this cutoff
    #[arg(long, value_name = "WHEN")]
    pub until: Option<String>,

    /// Minimum persisted severity (runtime source only)
    #[arg(long, value_name = "LEVEL")]
    pub level: Option<LogLevelArg>,

    /// Exact target or module-prefix boundary (runtime source only)
    #[arg(long, value_name = "TARGET")]
    pub target: Option<String>,

    /// Print the resolved source location(s) without reading content
    #[arg(long)]
    pub path: bool,

    /// Which log source to read
    #[arg(long, value_enum, default_value_t = LogSourceArg::Runtime)]
    pub source: LogSourceArg,

    /// Path to the Agent/Server PID file used for instance discovery
    #[arg(long)]
    pub pid_file: Option<String>,
}

/// The complete `nession` command tree.
#[derive(Parser)]
#[command(name = "nession")]
#[command(version = env!("CARGO_PKG_VERSION"))]
#[command(about = "Distributed tmux session management system")]
pub struct Cli {
    #[command(subcommand)]
    pub command: Commands,

    /// Remote Server URL (ws:// or wss://) for `agents`/`sessions`, the
    /// endpoint stored by `profile add`/`profile set`, or the Agent daemon's
    /// outbound Server URL override for `agent start`/`agent restart`.
    /// Overrides --profile, NESSION_PROFILE, NESSION_SERVER_URL, the legacy
    /// NENSION_SERVER_URL alias, the persisted current profile and the
    /// ws://127.0.0.1:8080 default. Combining it with --profile is rejected
    /// as ambiguous.
    ///
    /// Commands that do not consume this flag reject it rather than ignoring
    /// it: `server`, `config`, `update`, agent stop/status/service leaves, and
    /// the profile leaves other than add/set.
    #[arg(long, global = true)]
    pub server_url: Option<String>,

    /// Remote credential for `agents`/`sessions`, or the Agent daemon's
    /// outbound credential override for `agent start`/`agent restart`.
    /// Overrides NESSION_AUTH_TOKEN, the legacy NENSION_AUTH_TOKEN alias, and
    /// the empty default; an explicit value deliberately binds to this
    /// invocation's resolved target (including a selected profile).
    ///
    /// A value passed here is visible in shell history and in process listings
    /// while the command runs. For repeatable remote operation prefer a
    /// profile credential (`nession profile credential set <name>`) or
    /// `NESSION_AUTH_TOKEN`. Remote commands never borrow a daemon credential
    /// (#2267, evolved by #4682); an Agent's configured outbound credential is
    /// a different boundary. Commands that do not consume this flag reject it
    /// (no profile leaf accepts it: credentials are set via prompt/stdin).
    #[arg(long, global = true)]
    pub auth_token: Option<String>,

    /// Select a named client connection profile for `agents`/`sessions`
    /// (#4682). Overrides NESSION_SERVER_URL/NENSION_SERVER_URL and
    /// NESSION_PROFILE; overridden by --server-url (combining the two is
    /// rejected). The profile must exist in the installation's client store;
    /// a missing or invalid one fails closed.
    ///
    /// Commands that do not consume this flag reject it: daemon lifecycle
    /// (`agent start`/`restart` never run profile resolution), local-only
    /// commands, and the profile management leaves (which name their profile
    /// positionally).
    #[arg(long, global = true, value_name = "NAME")]
    pub profile: Option<String>,

    /// Internal: print the shared lifecycle contract and exit.
    ///
    /// The version dispatcher probes this before running a dangerous
    /// lifecycle command on an archived release (#3232 F2). Hidden: it is a
    /// capability handshake, not an operator-facing flag.
    #[arg(long, hide = true, global = true)]
    pub lifecycle_contract: bool,

    /// Internal: print the client-profile consumption contract and exit.
    ///
    /// The version dispatcher probes this before dispatching a remote command
    /// to an archived release, to decide whether the archive may consume the
    /// installation's client context read-only (#4682). Hidden: a capability
    /// handshake, not an operator-facing flag.
    #[arg(long, hide = true, global = true)]
    pub client_profile_contract: bool,
}

/// The top-level command families.
#[derive(Subcommand)]
pub enum Commands {
    /// Agent management commands
    Agent {
        #[command(subcommand)]
        action: AgentAction,
    },
    /// Server management commands
    Server {
        #[command(subcommand)]
        action: ServerAction,
    },
    /// Agents listing and management (connects to central server)
    Agents {
        #[command(subcommand)]
        action: AgentsAction,
    },
    /// Sessions listing and management (connects to central server)
    #[command(visible_alias = "session")]
    Sessions {
        #[command(subcommand)]
        action: SessionsAction,
    },
    /// Image catalog and OCI pull management (connects to central server, #4930)
    Image {
        #[command(subcommand)]
        action: ImageAction,
    },
    /// Manage Chrome's connection to the local Agent
    Chrome {
        #[command(subcommand)]
        action: ChromeAction,
        /// Use the separate development extension identity
        #[arg(long, global = true)]
        development: bool,
        /// Chrome user-data directory for an explicitly selected installation
        #[arg(long, global = true)]
        chrome_data_dir: Option<std::path::PathBuf>,
    },
    /// Manage client connection profiles (persistent remote targets, #4682)
    ///
    /// A profile is an installation-owned client connection context: a named
    /// Server endpoint plus its credential policy. It is not an Agent,
    /// Project, Session or release, and it never copies daemon credentials.
    Profile {
        #[command(subcommand)]
        action: ProfileAction,
    },
    /// Manage agent or server configuration
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// Install a release: older versions are archived, a newer one becomes Current
    Install {
        /// Release version to install (SemVer, optional leading v)
        version: String,

        /// Show the archive/install plan without changing files
        #[arg(long)]
        dry_run: bool,

        /// Skip the confirmation prompt
        #[arg(long)]
        yes: bool,

        /// Refuse Current replacement if a running daemon requires interruption
        #[arg(long)]
        no_restart: bool,

        /// Managed bin directory (also set by NESSION_INSTALL_DIR)
        #[arg(long, value_name = "PATH")]
        dir: Option<std::path::PathBuf>,

        /// Internal: install a bootstrap-verified local tarball without
        /// re-downloading it (#4660). Requires --artifact-sha256; the CLI
        /// independently re-verifies the digest and the release identity.
        #[arg(long, hide = true, value_name = "PATH", requires = "artifact_sha256")]
        local_artifact: Option<String>,

        /// Internal: expected SHA256 of --local-artifact (hex).
        #[arg(long, hide = true, value_name = "HEX", requires = "local_artifact")]
        artifact_sha256: Option<String>,

        #[arg(long, hide = true, requires = "local_artifact")]
        expected_current: Option<String>,

        #[arg(long, hide = true, requires = "local_artifact")]
        bootstrap: bool,

        #[arg(long, hide = true, requires = "bootstrap", value_delimiter = ',')]
        bins: Vec<String>,

        #[command(flatten)]
        policy: TransferPolicyArgs,
    },
    /// Manage local AI client product Skills/Plugins (canonical sync, #5700)
    #[command(visible_alias = "skill")]
    Skills {
        #[command(subcommand)]
        action: SkillsAction,
    },
    /// Inspect installed and running releases
    Version {
        #[command(subcommand)]
        action: VersionAction,
    },
    /// Install the latest release through the versioned archive rule
    Update {
        /// Only check for updates (don't install)
        #[arg(long)]
        check: bool,

        /// Install a specific release (older releases are archived, newer ones
        /// become Current)
        #[arg(long)]
        version: Option<String>,

        /// Simulate the update without changing files
        #[arg(long)]
        dry_run: bool,

        /// Skip confirmation prompt
        #[arg(long)]
        yes: bool,

        /// Refuse Current replacement if a running daemon requires interruption
        #[arg(long)]
        no_restart: bool,

        /// Managed bin directory (also set by NESSION_INSTALL_DIR)
        #[arg(long, value_name = "PATH")]
        dir: Option<std::path::PathBuf>,

        /// Also download install.sh installer script
        #[arg(long)]
        include_installer: bool,

        #[command(flatten)]
        policy: TransferPolicyArgs,
    },
}

/// Explicit, range-validated overrides of the phase-specific upgrade policy
/// (#4592 §8.1). Each flag overrides its `NESSION_UPDATE_*` environment
/// variable, which overrides the bounded default. Shared by `install` and
/// `update` so every entry point resolves one policy.
#[derive(clap::Args, Debug, Clone, Default)]
pub struct TransferPolicyArgs {
    /// DNS/TCP/TLS connection budget in seconds (1-120, default 10)
    #[arg(long, value_name = "SECS")]
    pub connect_timeout_secs: Option<u64>,

    /// Per-request metadata/checksum budget in seconds (1-300, default 30)
    #[arg(long, value_name = "SECS")]
    pub metadata_timeout_secs: Option<u64>,

    /// Asset no-progress budget in seconds (1-600, default 60)
    #[arg(long, value_name = "SECS")]
    pub idle_timeout_secs: Option<u64>,

    /// Total asset transfer budget including retries, seconds (1-7200, default 1800)
    #[arg(long, value_name = "SECS")]
    pub transfer_budget_secs: Option<u64>,

    /// Bounded lifecycle-lock wait in seconds (0-600, default 30)
    #[arg(long, value_name = "SECS")]
    pub lock_wait_secs: Option<u64>,

    /// Retries after the initial attempt (0-10, default 3)
    #[arg(long, value_name = "N")]
    pub retries: Option<u32>,
}

impl TransferPolicyArgs {
    pub fn to_overrides(&self) -> crate::update::policy::PolicyOverrides {
        crate::update::policy::PolicyOverrides {
            connect_timeout_secs: self.connect_timeout_secs,
            metadata_timeout_secs: self.metadata_timeout_secs,
            idle_timeout_secs: self.idle_timeout_secs,
            transfer_budget_secs: self.transfer_budget_secs,
            lock_wait_secs: self.lock_wait_secs,
            retries: self.retries,
        }
    }
}

/// `nession agent …`
#[derive(Subcommand)]
pub enum AgentAction {
    /// Start the agent
    Start {
        /// Path to configuration file (default: ~/.nession/agent-config.toml)
        #[arg(short, long)]
        config: Option<String>,

        /// Run in foreground instead of background
        #[arg(short, long)]
        foreground: bool,

        /// Path to PID file
        #[arg(long)]
        pid_file: Option<String>,

        /// Internal: read the auth token handed off by the parent over stdin.
        ///
        /// The child half of the background-start handoff (#2269), not a
        /// user-facing input method. Hidden so it is not advertised as one.
        #[arg(long, hide = true)]
        auth_token_stdin: bool,
    },
    /// Stop the agent
    Stop {
        /// Path to PID file
        #[arg(long)]
        pid_file: Option<String>,
    },
    /// Restart the agent (stop then start)
    Restart {
        /// Path to configuration file (default: ~/.nession/agent-config.toml)
        #[arg(short, long)]
        config: Option<String>,

        /// Run in foreground instead of background
        #[arg(short, long)]
        foreground: bool,

        /// Path to PID file
        #[arg(long)]
        pid_file: Option<String>,
    },
    /// Show agent status
    Status {
        /// Path to PID file
        #[arg(long)]
        pid_file: Option<String>,
    },
    /// Diagnose Agent MCP configuration, Server manifest registration, and host EROFS/FUSE/cache readiness (read-only)
    Doctor {
        /// Path to PID file
        #[arg(long)]
        pid_file: Option<String>,

        /// Path to configuration file (default: recorded running config or ~/.nession/agent-config.toml)
        #[arg(short, long)]
        config: Option<String>,

        /// Emit machine-readable JSON output
        #[arg(long)]
        json: bool,
    },
    /// Read the Agent's local logs (no Server connection required)
    Logs(LogsArgs),
    /// Install a user-level OS service to start the agent at boot
    InstallService {
        /// Path to configuration file (default: ~/.nession/agent-config.toml)
        #[arg(short, long)]
        config: Option<String>,

        /// Path to PID file (forwarded to the managed service process)
        #[arg(long)]
        pid_file: Option<String>,
    },
    /// Remove the boot autostart service (does not stop a running agent)
    UninstallService,
    /// Mount an EROFS image into an Agent's shared physical mount pool (#4930)
    Mount {
        /// Target Agent ID
        #[arg(long = "agent")]
        agent: String,
        /// Immutable image digest (sha256:...)
        #[arg(long = "image")]
        image: String,
        /// Virtual alias name under the Agent's virtual mount directory
        #[arg(long = "name")]
        name: String,
        /// Explicitly replace an existing alias with a new image version
        #[arg(long)]
        replace: bool,
        /// Optimistic revision fence for replacement
        #[arg(long)]
        expected_revision: Option<u64>,
        /// Create a temporary binding instead of a durable binding
        #[arg(long)]
        temporary: bool,
        /// Explicit idempotency request ID
        #[arg(long)]
        request_id: Option<String>,
        /// Emit machine-readable JSON output
        #[arg(long)]
        json: bool,
    },
    /// List physical mounts and bindings on an Agent (read-only, #4930)
    Mounts {
        /// Target Agent ID
        #[arg(long = "agent")]
        agent: String,
        /// Emit machine-readable JSON output
        #[arg(long)]
        json: bool,
    },
    /// Release an Agent-owned mount binding (#4930)
    Unmount {
        /// Target Agent ID
        #[arg(long = "agent")]
        agent: String,
        /// Binding ID to release
        #[arg(long = "binding")]
        binding: String,
        /// Optimistic revision fence
        #[arg(long)]
        expected_revision: Option<u64>,
        /// Explicit idempotency request ID
        #[arg(long)]
        request_id: Option<String>,
        /// Emit machine-readable JSON output
        #[arg(long)]
        json: bool,
    },
    /// Query status of a persisted Agent mount operation (read-only, #4930)
    MountStatus {
        /// Target Agent ID
        #[arg(long = "agent")]
        agent: String,
        /// Operation ID returned by a mount/unmount call
        #[arg(long = "operation")]
        operation: String,
        /// Emit machine-readable JSON output
        #[arg(long)]
        json: bool,
    },
}

#[derive(clap::Args)]
pub struct ChromeReleaseArgs {
    /// Exact compatible Nession release (defaults to this CLI version)
    #[arg(long)]
    pub version: Option<String>,
    /// Offline directory containing the release receipt and archive
    #[arg(long, requires = "metadata_sha256")]
    pub bundle_dir: Option<std::path::PathBuf>,
    /// Independently obtained GitHub Release asset SHA-256 of the metadata
    #[arg(long, requires = "bundle_dir")]
    pub metadata_sha256: Option<String>,
}

/// Chrome Native Messaging installation and local pairing.
#[derive(Subcommand)]
pub enum ChromeAction {
    /// Register an exact extension bundle with Chrome
    Install {
        #[arg(long, conflicts_with_all = ["version", "bundle_dir"])]
        extension_dir: Option<std::path::PathBuf>,
        #[command(flatten)]
        release: ChromeReleaseArgs,
    },
    /// Explicitly activate a verified replacement bundle
    Upgrade {
        #[command(flatten)]
        release: ChromeReleaseArgs,
        /// Skip automatic hot-reload via the local Agent native bridge
        #[arg(long)]
        no_reload: bool,
    },
    /// Restore the previously installed compatible Chrome bundle
    Rollback {
        /// Skip automatic hot-reload via the local Agent native bridge
        #[arg(long)]
        no_reload: bool,
    },
    /// Show the selected registration and local Agent connection
    Status,
    /// Remove the selected Nession registration
    Uninstall,
    /// Approve one local profile pairing and print its one-time code
    Pair,
    /// List Chrome instances on a target Agent
    List {
        #[arg(long)]
        agent: String,
    },
    /// Inspect status of a Chrome instance on a target Agent
    Inspect {
        #[arg(long)]
        agent: String,
        #[arg(long)]
        chrome_id: String,
        #[arg(long)]
        expected_instance_id: Option<String>,
    },
    /// Create a managed Chrome instance on a target Agent
    Create {
        #[arg(long)]
        agent: String,
        #[arg(long)]
        name: String,
        #[arg(long)]
        headless: bool,
    },
    /// Start a managed Chrome instance
    Start {
        #[arg(long)]
        agent: String,
        #[arg(long)]
        chrome_id: String,
    },
    /// Stop a managed Chrome instance
    Stop {
        #[arg(long)]
        agent: String,
        #[arg(long)]
        chrome_id: String,
        #[arg(long)]
        expected_instance_id: Option<String>,
    },
    /// Delete a stopped managed Chrome instance
    Delete {
        #[arg(long)]
        agent: String,
        #[arg(long)]
        chrome_id: String,
        #[arg(long)]
        confirm: bool,
    },
    /// Disconnect a paired external Chrome instance
    Disconnect {
        #[arg(long)]
        agent: String,
        #[arg(long)]
        chrome_id: String,
        #[arg(long)]
        expected_instance_id: Option<String>,
    },
    /// List authorized tabs on a running Chrome instance
    Tabs {
        #[arg(long)]
        agent: String,
        #[arg(long)]
        chrome_id: String,
        #[arg(long)]
        expected_instance_id: String,
    },
    /// Open a new tab in a managed Chrome instance
    TabOpen {
        #[arg(long)]
        agent: String,
        #[arg(long)]
        chrome_id: String,
        #[arg(long)]
        expected_instance_id: String,
        #[arg(long)]
        url: Option<String>,
    },
    /// Close a tab in a managed Chrome instance
    TabClose {
        #[arg(long)]
        agent: String,
        #[arg(long)]
        chrome_id: String,
        #[arg(long)]
        expected_instance_id: String,
        #[arg(long)]
        tab_id: String,
        #[arg(long)]
        lease_id: String,
        #[arg(long, default_value_t = 1)]
        lease_generation: u64,
        #[arg(long)]
        request_id: Option<String>,
    },
    /// Activate an authorized Chrome tab
    TabActivate {
        #[arg(long)]
        agent: String,
        #[arg(long)]
        chrome_id: String,
        #[arg(long)]
        expected_instance_id: String,
        #[arg(long)]
        tab_id: String,
    },
    /// Navigate an authorized Chrome tab to an http/https URL
    Navigate {
        #[arg(long)]
        agent: String,
        #[arg(long)]
        chrome_id: String,
        #[arg(long)]
        expected_instance_id: String,
        #[arg(long)]
        tab_id: String,
        #[arg(long)]
        url: String,
        #[arg(long, default_value_t = 0)]
        document_epoch: u64,
        #[arg(long)]
        lease_id: String,
        #[arg(long, default_value_t = 1)]
        lease_generation: u64,
        #[arg(long)]
        request_id: Option<String>,
    },
    /// Reload an authorized Chrome tab
    Reload {
        #[arg(long)]
        agent: String,
        #[arg(long)]
        chrome_id: String,
        #[arg(long)]
        expected_instance_id: String,
        #[arg(long)]
        tab_id: String,
        #[arg(long)]
        ignore_cache: bool,
        #[arg(long, default_value_t = 0)]
        document_epoch: u64,
        #[arg(long)]
        lease_id: String,
        #[arg(long, default_value_t = 1)]
        lease_generation: u64,
        #[arg(long)]
        request_id: Option<String>,
    },
    /// Navigate backward in tab history
    Back {
        #[arg(long)]
        agent: String,
        #[arg(long)]
        chrome_id: String,
        #[arg(long)]
        expected_instance_id: String,
        #[arg(long)]
        tab_id: String,
        #[arg(long, default_value_t = 0)]
        document_epoch: u64,
        #[arg(long)]
        lease_id: String,
        #[arg(long, default_value_t = 1)]
        lease_generation: u64,
        #[arg(long)]
        request_id: Option<String>,
    },
    /// Navigate forward in tab history
    Forward {
        #[arg(long)]
        agent: String,
        #[arg(long)]
        chrome_id: String,
        #[arg(long)]
        expected_instance_id: String,
        #[arg(long)]
        tab_id: String,
        #[arg(long, default_value_t = 0)]
        document_epoch: u64,
        #[arg(long)]
        lease_id: String,
        #[arg(long, default_value_t = 1)]
        lease_generation: u64,
        #[arg(long)]
        request_id: Option<String>,
    },
    /// Read a structured semantic snapshot of an authorized Chrome tab
    Snapshot {
        #[arg(long)]
        agent: String,
        #[arg(long)]
        chrome_id: String,
        #[arg(long)]
        expected_instance_id: String,
        #[arg(long)]
        tab_id: String,
    },
    /// Capture a bounded PNG screenshot of an authorized Chrome tab
    Screenshot {
        #[arg(long)]
        agent: String,
        #[arg(long)]
        chrome_id: String,
        #[arg(long)]
        expected_instance_id: String,
        #[arg(long)]
        tab_id: String,
        #[arg(long)]
        full_page: bool,
    },
    /// Click an element ref or viewport coordinate in an authorized Chrome tab
    Click {
        #[arg(long)]
        agent: String,
        #[arg(long)]
        chrome_id: String,
        #[arg(long)]
        expected_instance_id: String,
        #[arg(long)]
        tab_id: String,
        #[arg(long)]
        snapshot_id: Option<String>,
        #[arg(long)]
        ref_id: Option<String>,
        #[arg(long)]
        x: Option<f64>,
        #[arg(long)]
        y: Option<f64>,
        #[arg(long, default_value_t = 0)]
        document_epoch: u64,
        #[arg(long)]
        lease_id: String,
        #[arg(long, default_value_t = 1)]
        lease_generation: u64,
        #[arg(long)]
        request_id: Option<String>,
    },
    /// Type text into an authorized Chrome tab
    Type {
        #[arg(long)]
        agent: String,
        #[arg(long)]
        chrome_id: String,
        #[arg(long)]
        expected_instance_id: String,
        #[arg(long)]
        tab_id: String,
        #[arg(long)]
        text: String,
        #[arg(long)]
        snapshot_id: Option<String>,
        #[arg(long)]
        ref_id: Option<String>,
        #[arg(long)]
        submit: bool,
        #[arg(long, default_value_t = 0)]
        document_epoch: u64,
        #[arg(long)]
        lease_id: String,
        #[arg(long, default_value_t = 1)]
        lease_generation: u64,
        #[arg(long)]
        request_id: Option<String>,
    },
    /// Press a key in an authorized Chrome tab
    Press {
        #[arg(long)]
        agent: String,
        #[arg(long)]
        chrome_id: String,
        #[arg(long)]
        expected_instance_id: String,
        #[arg(long)]
        tab_id: String,
        #[arg(long)]
        key: String,
        #[arg(long, default_value_t = 0)]
        document_epoch: u64,
        #[arg(long)]
        lease_id: String,
        #[arg(long, default_value_t = 1)]
        lease_generation: u64,
        #[arg(long)]
        request_id: Option<String>,
    },
    /// Scroll an authorized Chrome tab
    Scroll {
        #[arg(long)]
        agent: String,
        #[arg(long)]
        chrome_id: String,
        #[arg(long)]
        expected_instance_id: String,
        #[arg(long)]
        tab_id: String,
        #[arg(long, default_value_t = 0.0)]
        delta_x: f64,
        #[arg(long, default_value_t = 320.0)]
        delta_y: f64,
        #[arg(long, default_value_t = 0)]
        document_epoch: u64,
        #[arg(long)]
        lease_id: String,
        #[arg(long, default_value_t = 1)]
        lease_generation: u64,
        #[arg(long)]
        request_id: Option<String>,
    },
    /// Acquire or explicitly take over an exclusive interactive control lease
    LeaseAcquire {
        #[arg(long)]
        agent: String,
        #[arg(long)]
        chrome_id: String,
        #[arg(long)]
        expected_instance_id: String,
        #[arg(long)]
        tab_id: String,
        #[arg(long)]
        holder_id: String,
        #[arg(long)]
        takeover: bool,
        #[arg(long)]
        ttl_ms: Option<u64>,
    },
    /// Release an active interactive control lease
    LeaseRelease {
        #[arg(long)]
        agent: String,
        #[arg(long)]
        chrome_id: String,
        #[arg(long)]
        expected_instance_id: String,
        #[arg(long)]
        tab_id: String,
        #[arg(long)]
        lease_id: String,
        #[arg(long, default_value_t = 1)]
        lease_generation: u64,
    },
    /// Subscribe to bounded view frames for an authorized Chrome tab
    ViewSubscribe {
        #[arg(long)]
        agent: String,
        #[arg(long)]
        chrome_id: String,
        #[arg(long)]
        expected_instance_id: String,
        #[arg(long)]
        tab_id: String,
        #[arg(long)]
        max_width: Option<u32>,
        #[arg(long)]
        max_height: Option<u32>,
    },
    /// Unsubscribe from a Chrome view stream
    ViewUnsubscribe {
        #[arg(long)]
        agent: String,
        #[arg(long)]
        chrome_id: String,
        #[arg(long)]
        expected_instance_id: String,
        #[arg(long)]
        tab_id: String,
        #[arg(long)]
        subscription_id: String,
    },
    /// Pull the latest bounded frame for an active view subscription
    ViewFrame {
        #[arg(long)]
        agent: String,
        #[arg(long)]
        chrome_id: String,
        #[arg(long)]
        expected_instance_id: String,
        #[arg(long)]
        tab_id: String,
        #[arg(long)]
        subscription_id: String,
        #[arg(long)]
        after_frame_seq: Option<u64>,
    },
    /// Pull bounded Chrome lifecycle/lease/tab events
    Events {
        #[arg(long)]
        agent: String,
        #[arg(long)]
        chrome_id: String,
        #[arg(long)]
        expected_instance_id: String,
        #[arg(long)]
        after_seq: Option<u64>,
    },
}

/// `nession image …` (#4930)
#[derive(Subcommand)]
pub enum ImageAction {
    /// List images in the Server catalog
    List {
        /// Emit machine-readable JSON output
        #[arg(long)]
        json: bool,
    },
    /// Inspect an image by manifest digest, layer digest, repository:tag, or legacy alias
    Inspect {
        /// Manifest digest (`sha256:...`), layer digest, `repository:tag`, or legacy alias
        image_ref: String,
        /// Emit machine-readable JSON output
        #[arg(long)]
        json: bool,
    },
    /// Pull an OCI image into the Server catalog
    Pull {
        /// External OCI reference (e.g. ghcr.io/org/repo:tag or @sha256:...)
        oci_ref: String,
        /// Target OCI platform (e.g. linux/amd64)
        #[arg(long)]
        platform: Option<String>,
        /// Optional Server catalog tag to assign
        #[arg(long)]
        tag: Option<String>,
        /// Emit machine-readable JSON output
        #[arg(long)]
        json: bool,
    },
    /// Query the status of a Server OCI pull operation
    PullStatus {
        /// Pull operation ID
        operation_id: String,
        /// Emit machine-readable JSON output
        #[arg(long)]
        json: bool,
    },
    /// Inspect the Server's redacted effective OCI pull policy
    PullPolicy {
        /// Emit machine-readable JSON output
        #[arg(long)]
        json: bool,
    },
}

/// `nession server …`
#[derive(Subcommand)]
pub enum ServerAction {
    /// Start the server
    Start {
        /// Path to configuration file (default: ~/.nession/server-config.toml)
        #[arg(short, long)]
        config: Option<String>,

        /// Run in foreground instead of background
        #[arg(short, long)]
        foreground: bool,

        /// Path to PID file
        #[arg(long)]
        pid_file: Option<String>,
    },
    /// Stop the server
    Stop {
        /// Path to PID file
        #[arg(long)]
        pid_file: Option<String>,
    },
    /// Restart the server (stop then start)
    Restart {
        /// Path to configuration file (default: ~/.nession/server-config.toml)
        #[arg(short, long)]
        config: Option<String>,

        /// Run in foreground instead of background
        #[arg(short, long)]
        foreground: bool,

        /// Path to PID file
        #[arg(long)]
        pid_file: Option<String>,
    },
    /// Show server status
    Status {
        /// Path to PID file
        #[arg(long)]
        pid_file: Option<String>,
    },
    /// Read the Server's local logs (no Server connection required)
    Logs(LogsArgs),
}

/// Which local client discovery target(s) `nession skills` operates on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
pub enum SkillTargetArg {
    /// All supported local client targets (agy, agents, claude).
    #[default]
    All,
    /// Antigravity CLI native plugin root (~/.gemini/config/plugins/nession).
    Agy,
    /// Cross-agent skills root (~/.agents/skills/<skill>).
    Agents,
    /// Claude Code skills-dir plugin root ($CLAUDE_CONFIG_DIR/skills/nession or ~/.claude/skills/nession).
    Claude,
}

impl SkillTargetArg {
    pub fn resolve(self) -> Vec<crate::skills::SkillTarget> {
        match self {
            Self::All => crate::skills::SkillTarget::ALL.to_vec(),
            Self::Agy => vec![crate::skills::SkillTarget::Agy],
            Self::Agents => vec![crate::skills::SkillTarget::Agents],
            Self::Claude => vec![crate::skills::SkillTarget::Claude],
        }
    }
}

/// Common flags shared by all `nession skills` subcommands.
#[derive(clap::Args, Clone, Debug)]
pub struct SkillsTargetArgs {
    /// Target client discovery root(s)
    #[arg(long, value_enum, default_value_t = SkillTargetArg::All)]
    pub target: SkillTargetArg,

    /// Override Antigravity CLI plugins root (default: ~/.gemini/config/plugins)
    #[arg(long, value_name = "PATH")]
    pub agy_root: Option<std::path::PathBuf>,

    /// Override cross-agent skills root (default: ~/.agents/skills)
    #[arg(long, value_name = "PATH")]
    pub agents_root: Option<std::path::PathBuf>,

    /// Override Claude Code skills root (default: $CLAUDE_CONFIG_DIR/skills or ~/.claude/skills)
    #[arg(long, value_name = "PATH")]
    pub claude_root: Option<std::path::PathBuf>,

    /// Emit machine-readable JSON output
    #[arg(long)]
    pub json: bool,
}

impl SkillsTargetArgs {
    pub fn root_overrides(&self) -> crate::skills::RootOverrides {
        crate::skills::RootOverrides {
            agy_root: self.agy_root.clone(),
            agents_root: self.agents_root.clone(),
            claude_root: self.claude_root.clone(),
        }
    }
}

/// `nession skills …`
#[derive(Subcommand)]
pub enum SkillsAction {
    /// Install the canonical product Skills/Plugins into selected client roots
    Install(SkillsTargetArgs),
    /// Synchronize/update managed product Skills/Plugins to match this CLI version
    #[command(visible_alias = "update")]
    Sync(SkillsTargetArgs),
    /// Inspect installed product Skill/Plugin status and drift (read-only)
    Status(SkillsTargetArgs),
    /// Remove only CLI-managed product Skills/Plugins (leaves user files untouched)
    Uninstall(SkillsTargetArgs),
}

/// `nession version …`
#[derive(Subcommand)]
pub enum VersionAction {
    /// List Current, Archived and Running releases
    List,
    /// Inspect an archived release: binaries, state coverage, historical
    /// runtime eligibility and the recovery plan (read-only)
    Inspect {
        /// Release version to inspect (SemVer, optional leading v)
        version: String,
    },
    /// Recover missing configuration/identity from an archived release into
    /// Current; refuses any conflict and never overwrites existing entries
    Recover {
        /// Source release version (SemVer, optional leading v)
        version: String,
    },
}

/// `nession agents …`
#[derive(Subcommand)]
pub enum AgentsAction {
    /// List all agents connected to the server
    List,
}

/// `nession sessions …`
#[derive(Subcommand)]
pub enum SessionsAction {
    /// List all sessions (optionally filtered by agent)
    List {
        /// Filter sessions by agent ID
        #[arg(short = 'a', long)]
        agent_id: Option<String>,
    },
    /// Attach to a session (interactive native terminal; detach with Enter then ~.)
    ///
    /// Forwards raw host TTY bytes directly to the remote Session without
    /// altering remote tmux prefixes (Ctrl+B) or Ctrl+C. Interactive Ctrl+D is
    /// consumed locally (#4872). Local escapes at line start: `~.` detaches,
    /// `~~` sends a literal `~`, and `~c` requests ControlLease takeover.
    Attach {
        /// Session ID in format "agent_id:session_name"
        #[arg(short = 's', long)]
        session_id: String,

        /// Connection mode: auto (default; P2P candidates then relay), p2p, or relay
        #[arg(short = 'm', long)]
        mode: Option<String>,
    },
    /// Create a new tmux session on an agent
    ///
    /// Creation takes no dimensions: every session starts at the Agent's
    /// default size and the first client to attach states the size it ends up
    /// with (#2268).
    Create {
        /// Agent ID to create the session on
        #[arg(short = 'a', long)]
        agent_id: String,

        /// Name for the new session
        #[arg(short = 'n', long)]
        name: String,

        /// JSON file with a versioned SandboxPolicy to bind to the Session.
        ///
        /// The Agent validates and compiles it; an explicitly requested
        /// guarantee this host cannot install refuses the create rather than
        /// falling back to a Native Session.
        #[arg(long)]
        sandbox_policy: Option<std::path::PathBuf>,
    },
    /// Kill a tmux session on an agent
    Kill {
        /// Session ID in format "agent_id:session_name"
        #[arg(short = 's', long)]
        session_id: String,

        /// Skip confirmation prompt
        #[arg(short = 'f', long)]
        force: bool,
    },
    /// Mount an EROFS image into a Session's virtual mount directory (#4930)
    Mount {
        /// Session ID in format "agent_id:session_name"
        #[arg(long = "session")]
        session: String,
        /// Immutable image digest (sha256:...)
        #[arg(long = "image")]
        image: String,
        /// Virtual alias name under the Session's mounts directory
        #[arg(long = "name")]
        name: String,
        /// Explicit expected Session instance ID fence
        #[arg(long)]
        expected_instance_id: Option<String>,
        /// Explicitly replace an existing alias with a new image version
        #[arg(long)]
        replace: bool,
        /// Optimistic revision fence for replacement
        #[arg(long)]
        expected_revision: Option<u64>,
        /// Activate Session-scoped tool PATH ENV for this mount
        #[arg(long)]
        activate_env: bool,
        /// Create a temporary binding instead of a durable binding
        #[arg(long)]
        temporary: bool,
        /// Explicit idempotency request ID
        #[arg(long)]
        request_id: Option<String>,
        /// Emit machine-readable JSON output
        #[arg(long)]
        json: bool,
    },
    /// List active image mounts for a Session (read-only, #4930)
    Mounts {
        /// Session ID in format "agent_id:session_name"
        #[arg(long = "session")]
        session: String,
        /// Explicit expected Session instance ID fence
        #[arg(long)]
        expected_instance_id: Option<String>,
        /// Emit machine-readable JSON output
        #[arg(long)]
        json: bool,
    },
    /// Release a Session-owned mount binding (#4930)
    Unmount {
        /// Session ID in format "agent_id:session_name"
        #[arg(long = "session")]
        session: String,
        /// Binding ID to release
        #[arg(long = "binding")]
        binding: String,
        /// Explicit expected Session instance ID fence
        #[arg(long)]
        expected_instance_id: Option<String>,
        /// Optimistic revision fence
        #[arg(long)]
        expected_revision: Option<u64>,
        /// Explicit idempotency request ID
        #[arg(long)]
        request_id: Option<String>,
        /// Emit machine-readable JSON output
        #[arg(long)]
        json: bool,
    },
}

/// `nession profile …`
///
/// The exact public grammar (#4682). `add`/`set` consume the global
/// `--server-url` as the endpoint to store; no profile leaf accepts
/// `--auth-token` — credentials are set through `profile credential set`
/// (prompt or `--stdin`), never as argv.
#[derive(Subcommand)]
pub enum ProfileAction {
    /// List stored profiles with masked credential state (offline)
    List,
    /// Show the selected profile and its source (offline)
    Current,
    /// Add a profile; requires --server-url <url>. The first profile added
    /// becomes current; later adds never change the selection.
    Add {
        /// Profile name (letters/digits start, then letters/digits/_/-)
        name: String,

        /// Store this endpoint and send no credential (explicit no-auth)
        #[arg(long)]
        no_auth: bool,
    },
    /// Select a stored profile as current (client selection only)
    Use {
        /// Profile name to select
        name: String,
    },
    /// Show one profile's endpoint and masked credential state (offline)
    Show {
        /// Profile name to inspect
        name: String,
    },
    /// Replace a profile's endpoint and/or no-auth setting. Changing the
    /// endpoint invalidates (deletes) its bound credential unless --no-auth
    /// is given. This is the documented replacement operation; `add` never
    /// overwrites.
    Set {
        /// Profile name to edit
        name: String,

        /// Mark this profile explicitly no-auth (deletes any bound credential)
        #[arg(long)]
        no_auth: bool,
    },
    /// Remove a profile and its owned unreferenced credential. Removing the
    /// current profile requires --force and clears the selection; it never
    /// silently selects another target.
    Remove {
        /// Profile name to remove
        name: String,

        /// Confirm removal of the current profile
        #[arg(short, long)]
        force: bool,
    },
    /// Import an Agent's configured endpoint into a client profile (endpoint
    /// only; daemon credentials are never copied). Selects the profile only
    /// if no current selection exists.
    ImportAgent {
        /// Profile name to create (default: agent)
        #[arg(long)]
        name: Option<String>,

        /// Agent config to import from (default: ~/.nession/agent-config.toml)
        #[arg(long)]
        config: Option<String>,
    },
    /// Test a profile's real connection/authentication (bounded; does not
    /// change the selection). Defaults to the current profile.
    Test {
        /// Profile name to test (default: the current profile)
        name: Option<String>,
    },
    /// Manage the credential bound to a profile (prompt/stdin only)
    Credential {
        #[command(subcommand)]
        action: CredentialAction,
    },
}

/// `nession profile credential …`
#[derive(Subcommand)]
pub enum CredentialAction {
    /// Store a credential read from a masked terminal prompt, or from stdin
    /// with --stdin. The secret never travels as an argument. Re-running
    /// rotates the stored credential.
    Set {
        /// Profile name whose credential to set
        name: String,

        /// Read the credential from one line of stdin instead of a prompt
        #[arg(long)]
        stdin: bool,
    },
    /// Delete the stored credential and return the profile to the unset
    /// state (explicit no-auth is a separate `profile set --no-auth`).
    Clear {
        /// Profile name whose credential to delete
        name: String,
    },
    /// Inspect or delete the reserved legacy availability-probe entry. The
    /// entry is never used as a credential, is never migrated to a profile,
    /// and no profile metadata or other credential account is touched.
    /// Without --yes this only reports; re-enter affected tokens with
    /// `profile credential set <name>` first.
    CleanupLegacyProbe {
        /// Confirm deleting the reserved probe entry (profile credentials are
        /// never deleted)
        #[arg(long)]
        yes: bool,
    },
}

/// `nession config …`
#[derive(Subcommand)]
pub enum ConfigAction {
    /// Manage agent configuration
    Agent {
        #[command(subcommand)]
        action: ConfigSubAction,
    },
    /// Manage server configuration
    Server {
        #[command(subcommand)]
        action: ConfigSubAction,
    },
}

/// A `config agent|server` operation.
///
/// Every operation accepts `--config`, so `init`, `show` and `set` all name
/// the same file a daemon was (or will be) started with. Without it, they
/// operate on that target's documented default path.
#[derive(Subcommand)]
pub enum ConfigSubAction {
    /// Initialize default configuration file
    ///
    /// A Server file starts in local no-auth mode: it listens on 127.0.0.1:8080
    /// with an empty auth_token. Remote access is an explicit edit of both
    /// listen_address and auth_token; `--force` rewrites the same safe default.
    Init {
        /// Overwrite existing config file if present
        #[arg(short, long)]
        force: bool,

        /// Config file to write (default: the target's default path)
        #[arg(short, long)]
        config: Option<String>,
    },
    /// Show current configuration
    Show {
        /// Config file to read (default: the target's default path)
        #[arg(short, long)]
        config: Option<String>,
    },
    /// Set a configuration value
    Set {
        /// Configuration key to set (dotted keys address nested fields)
        key: String,
        /// New value (use "" or "none" to clear optional fields)
        value: String,
        /// Config file to edit (default: the target's default path)
        #[arg(short, long)]
        config: Option<String>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;
    use std::collections::BTreeMap;

    fn collect_leaf_flags(
        command: &clap::Command,
        path: Vec<String>,
        out: &mut BTreeMap<String, Vec<String>>,
    ) {
        for sub in command.get_subcommands() {
            let name = sub.get_name();
            if name == "help" {
                continue;
            }
            let mut next = path.clone();
            next.push(name.to_string());
            if sub.get_subcommands().next().is_some() {
                collect_leaf_flags(sub, next, out);
            } else {
                let mut flags: Vec<String> = sub
                    .get_arguments()
                    .filter_map(|arg| arg.get_long().map(|long| format!("--{long}")))
                    .filter(|flag| flag != "--help")
                    .collect();
                flags.sort();
                flags.dedup();
                out.insert(next.join(" "), flags);
            }
        }
    }

    /// The complete leaf/flag matrix. A new or renamed flag changes this test;
    /// that is the point — every declared flag must be visible here and
    /// consumed by its leaf handler (SC-03).
    #[test]
    fn the_complete_leaf_command_and_flag_matrix_is_pinned() {
        let mut actual = BTreeMap::new();
        collect_leaf_flags(&Cli::command(), Vec::new(), &mut actual);

        let expected: BTreeMap<String, Vec<String>> = BTreeMap::from([
            (
                "agent start".to_string(),
                strings(&[
                    "--auth-token-stdin",
                    "--config",
                    "--foreground",
                    "--pid-file",
                ]),
            ),
            ("agent stop".to_string(), strings(&["--pid-file"])),
            (
                "agent restart".to_string(),
                strings(&["--config", "--foreground", "--pid-file"]),
            ),
            ("agent status".to_string(), strings(&["--pid-file"])),
            (
                "agent doctor".to_string(),
                strings(&["--config", "--json", "--pid-file"]),
            ),
            (
                "agent logs".to_string(),
                strings(&[
                    "--follow",
                    "--level",
                    "--path",
                    "--pid-file",
                    "--since",
                    "--source",
                    "--tail",
                    "--target",
                    "--until",
                ]),
            ),
            (
                "agent install-service".to_string(),
                strings(&["--config", "--pid-file"]),
            ),
            ("agent uninstall-service".to_string(), strings(&[])),
            (
                "agent mount".to_string(),
                strings(&[
                    "--agent",
                    "--expected-revision",
                    "--image",
                    "--json",
                    "--name",
                    "--replace",
                    "--request-id",
                    "--temporary",
                ]),
            ),
            ("agent mounts".to_string(), strings(&["--agent", "--json"])),
            (
                "agent unmount".to_string(),
                strings(&[
                    "--agent",
                    "--binding",
                    "--expected-revision",
                    "--json",
                    "--request-id",
                ]),
            ),
            (
                "agent mount-status".to_string(),
                strings(&["--agent", "--json", "--operation"]),
            ),
            ("image list".to_string(), strings(&["--json"])),
            ("image inspect".to_string(), strings(&["--json"])),
            (
                "image pull".to_string(),
                strings(&["--json", "--platform", "--tag"]),
            ),
            ("image pull-status".to_string(), strings(&["--json"])),
            ("image pull-policy".to_string(), strings(&["--json"])),
            (
                "server start".to_string(),
                strings(&["--config", "--foreground", "--pid-file"]),
            ),
            ("server stop".to_string(), strings(&["--pid-file"])),
            (
                "server restart".to_string(),
                strings(&["--config", "--foreground", "--pid-file"]),
            ),
            ("server status".to_string(), strings(&["--pid-file"])),
            (
                "server logs".to_string(),
                strings(&[
                    "--follow",
                    "--level",
                    "--path",
                    "--pid-file",
                    "--since",
                    "--source",
                    "--tail",
                    "--target",
                    "--until",
                ]),
            ),
            ("agents list".to_string(), strings(&[])),
            (
                "chrome install".to_string(),
                strings(&[
                    "--bundle-dir",
                    "--extension-dir",
                    "--metadata-sha256",
                    "--version",
                ]),
            ),
            (
                "chrome upgrade".to_string(),
                strings(&[
                    "--bundle-dir",
                    "--metadata-sha256",
                    "--no-reload",
                    "--version",
                ]),
            ),
            ("chrome rollback".to_string(), strings(&["--no-reload"])),
            ("chrome pair".to_string(), strings(&[])),
            ("chrome status".to_string(), strings(&[])),
            ("chrome uninstall".to_string(), strings(&[])),
            ("chrome list".to_string(), strings(&["--agent"])),
            (
                "chrome inspect".to_string(),
                strings(&["--agent", "--chrome-id", "--expected-instance-id"]),
            ),
            (
                "chrome create".to_string(),
                strings(&["--agent", "--headless", "--name"]),
            ),
            (
                "chrome start".to_string(),
                strings(&["--agent", "--chrome-id"]),
            ),
            (
                "chrome stop".to_string(),
                strings(&["--agent", "--chrome-id", "--expected-instance-id"]),
            ),
            (
                "chrome delete".to_string(),
                strings(&["--agent", "--chrome-id", "--confirm"]),
            ),
            (
                "chrome disconnect".to_string(),
                strings(&["--agent", "--chrome-id", "--expected-instance-id"]),
            ),
            (
                "chrome tabs".to_string(),
                strings(&["--agent", "--chrome-id", "--expected-instance-id"]),
            ),
            (
                "chrome tab-open".to_string(),
                strings(&["--agent", "--chrome-id", "--expected-instance-id", "--url"]),
            ),
            (
                "chrome tab-close".to_string(),
                strings(&[
                    "--agent",
                    "--chrome-id",
                    "--expected-instance-id",
                    "--lease-generation",
                    "--lease-id",
                    "--request-id",
                    "--tab-id",
                ]),
            ),
            (
                "chrome tab-activate".to_string(),
                strings(&[
                    "--agent",
                    "--chrome-id",
                    "--expected-instance-id",
                    "--tab-id",
                ]),
            ),
            (
                "chrome navigate".to_string(),
                strings(&[
                    "--agent",
                    "--chrome-id",
                    "--document-epoch",
                    "--expected-instance-id",
                    "--lease-generation",
                    "--lease-id",
                    "--request-id",
                    "--tab-id",
                    "--url",
                ]),
            ),
            (
                "chrome reload".to_string(),
                strings(&[
                    "--agent",
                    "--chrome-id",
                    "--document-epoch",
                    "--expected-instance-id",
                    "--ignore-cache",
                    "--lease-generation",
                    "--lease-id",
                    "--request-id",
                    "--tab-id",
                ]),
            ),
            (
                "chrome back".to_string(),
                strings(&[
                    "--agent",
                    "--chrome-id",
                    "--document-epoch",
                    "--expected-instance-id",
                    "--lease-generation",
                    "--lease-id",
                    "--request-id",
                    "--tab-id",
                ]),
            ),
            (
                "chrome forward".to_string(),
                strings(&[
                    "--agent",
                    "--chrome-id",
                    "--document-epoch",
                    "--expected-instance-id",
                    "--lease-generation",
                    "--lease-id",
                    "--request-id",
                    "--tab-id",
                ]),
            ),
            (
                "chrome snapshot".to_string(),
                strings(&[
                    "--agent",
                    "--chrome-id",
                    "--expected-instance-id",
                    "--tab-id",
                ]),
            ),
            (
                "chrome screenshot".to_string(),
                strings(&[
                    "--agent",
                    "--chrome-id",
                    "--expected-instance-id",
                    "--full-page",
                    "--tab-id",
                ]),
            ),
            (
                "chrome click".to_string(),
                strings(&[
                    "--agent",
                    "--chrome-id",
                    "--document-epoch",
                    "--expected-instance-id",
                    "--lease-generation",
                    "--lease-id",
                    "--ref-id",
                    "--request-id",
                    "--snapshot-id",
                    "--tab-id",
                    "--x",
                    "--y",
                ]),
            ),
            (
                "chrome type".to_string(),
                strings(&[
                    "--agent",
                    "--chrome-id",
                    "--document-epoch",
                    "--expected-instance-id",
                    "--lease-generation",
                    "--lease-id",
                    "--ref-id",
                    "--request-id",
                    "--snapshot-id",
                    "--submit",
                    "--tab-id",
                    "--text",
                ]),
            ),
            (
                "chrome press".to_string(),
                strings(&[
                    "--agent",
                    "--chrome-id",
                    "--document-epoch",
                    "--expected-instance-id",
                    "--key",
                    "--lease-generation",
                    "--lease-id",
                    "--request-id",
                    "--tab-id",
                ]),
            ),
            (
                "chrome scroll".to_string(),
                strings(&[
                    "--agent",
                    "--chrome-id",
                    "--delta-x",
                    "--delta-y",
                    "--document-epoch",
                    "--expected-instance-id",
                    "--lease-generation",
                    "--lease-id",
                    "--request-id",
                    "--tab-id",
                ]),
            ),
            (
                "chrome lease-acquire".to_string(),
                strings(&[
                    "--agent",
                    "--chrome-id",
                    "--expected-instance-id",
                    "--holder-id",
                    "--tab-id",
                    "--takeover",
                    "--ttl-ms",
                ]),
            ),
            (
                "chrome lease-release".to_string(),
                strings(&[
                    "--agent",
                    "--chrome-id",
                    "--expected-instance-id",
                    "--lease-generation",
                    "--lease-id",
                    "--tab-id",
                ]),
            ),
            (
                "chrome view-subscribe".to_string(),
                strings(&[
                    "--agent",
                    "--chrome-id",
                    "--expected-instance-id",
                    "--max-height",
                    "--max-width",
                    "--tab-id",
                ]),
            ),
            (
                "chrome view-unsubscribe".to_string(),
                strings(&[
                    "--agent",
                    "--chrome-id",
                    "--expected-instance-id",
                    "--subscription-id",
                    "--tab-id",
                ]),
            ),
            (
                "chrome view-frame".to_string(),
                strings(&[
                    "--after-frame-seq",
                    "--agent",
                    "--chrome-id",
                    "--expected-instance-id",
                    "--subscription-id",
                    "--tab-id",
                ]),
            ),
            (
                "chrome events".to_string(),
                strings(&[
                    "--after-seq",
                    "--agent",
                    "--chrome-id",
                    "--expected-instance-id",
                ]),
            ),
            ("profile list".to_string(), strings(&[])),
            ("profile current".to_string(), strings(&[])),
            ("profile add".to_string(), strings(&["--no-auth"])),
            ("profile use".to_string(), strings(&[])),
            ("profile show".to_string(), strings(&[])),
            ("profile set".to_string(), strings(&["--no-auth"])),
            ("profile remove".to_string(), strings(&["--force"])),
            (
                "profile import-agent".to_string(),
                strings(&["--config", "--name"]),
            ),
            ("profile test".to_string(), strings(&[])),
            ("profile credential set".to_string(), strings(&["--stdin"])),
            ("profile credential clear".to_string(), strings(&[])),
            (
                "profile credential cleanup-legacy-probe".to_string(),
                strings(&["--yes"]),
            ),
            ("sessions list".to_string(), strings(&["--agent-id"])),
            (
                "sessions attach".to_string(),
                strings(&["--mode", "--session-id"]),
            ),
            (
                "sessions create".to_string(),
                strings(&["--agent-id", "--name", "--sandbox-policy"]),
            ),
            (
                "sessions kill".to_string(),
                strings(&["--force", "--session-id"]),
            ),
            (
                "sessions mount".to_string(),
                strings(&[
                    "--activate-env",
                    "--expected-instance-id",
                    "--expected-revision",
                    "--image",
                    "--json",
                    "--name",
                    "--replace",
                    "--request-id",
                    "--session",
                    "--temporary",
                ]),
            ),
            (
                "sessions mounts".to_string(),
                strings(&["--expected-instance-id", "--json", "--session"]),
            ),
            (
                "sessions unmount".to_string(),
                strings(&[
                    "--binding",
                    "--expected-instance-id",
                    "--expected-revision",
                    "--json",
                    "--request-id",
                    "--session",
                ]),
            ),
            (
                "config agent init".to_string(),
                strings(&["--config", "--force"]),
            ),
            ("config agent show".to_string(), strings(&["--config"])),
            ("config agent set".to_string(), strings(&["--config"])),
            (
                "config server init".to_string(),
                strings(&["--config", "--force"]),
            ),
            ("config server show".to_string(), strings(&["--config"])),
            ("config server set".to_string(), strings(&["--config"])),
            (
                "install".to_string(),
                strings(&[
                    "--artifact-sha256",
                    "--bins",
                    "--bootstrap",
                    "--connect-timeout-secs",
                    "--dir",
                    "--dry-run",
                    "--expected-current",
                    "--idle-timeout-secs",
                    "--local-artifact",
                    "--lock-wait-secs",
                    "--metadata-timeout-secs",
                    "--no-restart",
                    "--retries",
                    "--transfer-budget-secs",
                    "--yes",
                ]),
            ),
            (
                "skills install".to_string(),
                strings(&[
                    "--agents-root",
                    "--agy-root",
                    "--claude-root",
                    "--json",
                    "--target",
                ]),
            ),
            (
                "skills sync".to_string(),
                strings(&[
                    "--agents-root",
                    "--agy-root",
                    "--claude-root",
                    "--json",
                    "--target",
                ]),
            ),
            (
                "skills status".to_string(),
                strings(&[
                    "--agents-root",
                    "--agy-root",
                    "--claude-root",
                    "--json",
                    "--target",
                ]),
            ),
            (
                "skills uninstall".to_string(),
                strings(&[
                    "--agents-root",
                    "--agy-root",
                    "--claude-root",
                    "--json",
                    "--target",
                ]),
            ),
            ("version list".to_string(), strings(&[])),
            ("version inspect".to_string(), strings(&[])),
            ("version recover".to_string(), strings(&[])),
            (
                "update".to_string(),
                strings(&[
                    "--check",
                    "--connect-timeout-secs",
                    "--dir",
                    "--dry-run",
                    "--idle-timeout-secs",
                    "--include-installer",
                    "--lock-wait-secs",
                    "--metadata-timeout-secs",
                    "--no-restart",
                    "--retries",
                    "--transfer-budget-secs",
                    "--version",
                    "--yes",
                ]),
            ),
        ]);

        assert_eq!(actual, expected);
    }

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn the_remote_target_flags_are_global_and_declared_once() {
        let command = Cli::command();
        let flags: Vec<String> = command
            .get_arguments()
            .filter_map(|arg| arg.get_long().map(|long| format!("--{long}")))
            .collect();
        for expected in ["--server-url", "--auth-token", "--profile"] {
            assert!(
                flags.iter().any(|flag| flag == expected),
                "missing global {expected}: {flags:?}"
            );
        }
    }
}
