use std::io;
use std::path::{Path, PathBuf};

/// Environment variable that overrides the nession home directory.
/// When set, durable paths (server dir, agent dir, DB, identity, Session
/// metadata, etc.) are resolved relative to this directory instead of
/// `$HOME/.nession`.
pub const NESSION_HOME_ENV: &str = "NESSION_HOME";

/// Environment variable that overrides the Nession runtime directory.
///
/// The value is the directory itself — not a parent to append `nession` to —
/// and it must be an absolute path. It never resolves relative to
/// [`NESSION_HOME_ENV`]: process-lifecycle state must not follow durable
/// project data, an installed binary version, or archived configuration.
pub const NESSION_RUNTIME_DIR_ENV: &str = "NESSION_RUNTIME_DIR";

/// The Nession-owned directory inside the OS runtime root.
pub const RUNTIME_DIR_NAME: &str = "nession";
pub const INSTALLATION_RUNTIME_DIR_NAME: &str = "runtime";

/// Subdirectory under a component's `logs/` holding bounded startup records.
pub const STARTUP_LOGS_DIR_NAME: &str = "startup";

/// Subdirectory under a component's `logs/` holding managed-service captures.
pub const SERVICE_LOGS_DIR_NAME: &str = "service";

/// Root directory for durable nession data.
///
/// Resolution order:
/// 1. `$NESSION_HOME` env var — if set, use it directly
/// 2. `$HOME/.nession` — standard XDG-style default
///
/// This governs durable state only. Ephemeral process state (PID files and
/// readiness markers) is resolved by [`runtime_dir`] instead.
pub fn nession_home() -> io::Result<PathBuf> {
    let home = resolve_nession_home()?;
    crate::test_runtime::ensure_owned_path("durable Nession home", &home)?;
    Ok(home)
}

fn resolve_nession_home() -> io::Result<PathBuf> {
    if let Ok(home) = std::env::var(NESSION_HOME_ENV) {
        if !home.is_empty() {
            return Ok(PathBuf::from(home));
        }
    }
    dirs::home_dir().map(|h| h.join(".nession")).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "could not determine home directory (set NESSION_HOME or ensure HOME is set)",
        )
    })
}

/// The durable installation root shared by Current and archived commands.
pub const INSTALLATION_HOME_ENV: &str = "NESSION_INSTALLATION_HOME";

pub fn installation_home() -> io::Result<PathBuf> {
    let home = std::path::absolute(nession_home()?)?;
    let executable = std::env::current_exe().and_then(std::fs::canonicalize)?;
    let executable_archive = executable
        .parent()
        .filter(|parent| parent.ends_with("bin"))
        .and_then(Path::parent)
        .filter(|parent| {
            parent
                .parent()
                .is_some_and(|ancestor| ancestor.ends_with("versions"))
        });
    let home_archive = home.parent().filter(|parent| parent.ends_with("versions"));
    if let Some(anchor) = home_archive.and_then(Path::parent) {
        let dispatched = std::env::var_os(INSTALLATION_HOME_ENV)
            .is_some_and(|value| Path::new(&value) == anchor);
        if dispatched
            && std::fs::canonicalize(home.join("bin/nession")).is_ok_and(|path| path == executable)
        {
            crate::test_runtime::ensure_owned_path("Nession installation home", anchor)?;
            return Ok(anchor.into());
        }
    } else if executable_archive.is_none() {
        return Ok(home);
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidInput,
        "archived lifecycle context is unproven; select the version from the Current CLI",
    ))
}

/// Server component directory: ~/.nession/server
pub fn server_dir() -> io::Result<PathBuf> {
    nession_home().map(|h| h.join("server"))
}

/// Agent component directory: ~/.nession/agent
pub fn agent_dir() -> io::Result<PathBuf> {
    nession_home().map(|h| h.join("agent"))
}

/// Agent-side extension durable data root: `$NESSION_HOME/agent/plugins` (#5238).
pub fn agent_plugins_dir() -> io::Result<PathBuf> {
    agent_dir().map(|d| agent_plugins_dir_under(&d))
}

/// Agent-side extension durable data root under an explicit Agent directory (#5238).
pub fn agent_plugins_dir_under(agent_dir: &Path) -> PathBuf {
    agent_dir.join("plugins")
}

/// Server-side extension durable data root: `$NESSION_HOME/server/plugins` (#5238).
pub fn server_plugins_dir() -> io::Result<PathBuf> {
    server_dir().map(|d| server_plugins_dir_under(&d))
}

/// Server-side extension durable data root under an explicit Server directory (#5238).
pub fn server_plugins_dir_under(server_dir: &Path) -> PathBuf {
    server_dir.join("plugins")
}

/// Validate a canonical embedded extension identity for durable directory
/// allocation (#5238).
///
/// Only lowercase ASCII slugs (`^[a-z0-9][a-z0-9._-]*$`, max 64 chars, no
/// `..` traversal) are permitted so case-insensitive filesystems (macOS APFS)
/// cannot fold two identities onto one directory and no path traversal or
/// separator can escape the plugins root.
pub fn validate_extension_identity(identity: &str) -> io::Result<()> {
    if identity.is_empty() || identity.len() > 64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("extension identity {identity:?} must be 1..=64 ASCII characters"),
        ));
    }
    if identity == "." || identity == ".." || identity.contains("..") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("extension identity {identity:?} must not contain path traversal"),
        ));
    }
    let mut bytes = identity.bytes();
    let Some(first) = bytes.next() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "extension identity must not be empty",
        ));
    };
    let valid_first = first.is_ascii_lowercase() || first.is_ascii_digit();
    let valid_rest = bytes.all(|b| {
        b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'_' || b == b'-'
    });
    if !valid_first || !valid_rest {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "extension identity {identity:?} must be a lowercase slug matching ^[a-z0-9][a-z0-9._-]*$"
            ),
        ));
    }
    Ok(())
}

/// Create and verify a private (`0700`) durable data root for one extension
/// under `plugins_root` (`$NESSION_HOME/{agent,server}/plugins/<identity>/`)
/// (#5238).
///
/// Refuses relative roots, symlinks, symlink escapes, foreign owners, and
/// unavailable/unwritable durable roots without falling back to `cwd` or
/// ephemeral storage.
pub fn ensure_extension_data_dir(plugins_root: &Path, identity: &str) -> io::Result<PathBuf> {
    validate_extension_identity(identity)?;
    if !plugins_root.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "extension plugins root must be an absolute path, got {}",
                plugins_root.display()
            ),
        ));
    }

    ensure_private_owned_dir(plugins_root, "extension plugins root")?;
    let canonical_root = std::fs::canonicalize(plugins_root)?;

    let ext_dir = plugins_root.join(identity);
    ensure_private_owned_dir(&ext_dir, "extension data directory")?;
    let canonical_ext = std::fs::canonicalize(&ext_dir)?;

    if canonical_ext.parent() != Some(canonical_root.as_path()) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "extension data directory {} escapes plugins root {}",
                ext_dir.display(),
                plugins_root.display()
            ),
        ));
    }

    Ok(ext_dir)
}

fn ensure_private_owned_dir(path: &Path, label: &str) -> io::Result<()> {
    // Reject symlinked existing components before creating anything.
    match std::fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("{label} {} is not a real directory", path.display()),
                ));
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            if let Some(parent) = path.parent() {
                if !parent.as_os_str().is_empty() && !parent.exists() {
                    std::fs::create_dir_all(parent)?;
                }
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                let mut builder = std::fs::DirBuilder::new();
                builder.mode(0o700);
                match builder.create(path) {
                    Ok(()) => {}
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(e) => return Err(e),
                }
            }
            #[cfg(not(unix))]
            {
                std::fs::create_dir_all(path)?;
            }
        }
        Err(err) => return Err(err),
    }

    let meta = std::fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{label} {} is not a real directory", path.display()),
        ));
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let euid = unsafe { libc::geteuid() };
        if meta.uid() != euid {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "{label} {} is owned by uid {}, expected {euid}",
                    path.display(),
                    meta.uid()
                ),
            ));
        }
        if meta.permissions().mode() & 0o077 != 0 {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
        }
    }

    Ok(())
}

/// Host-side allocator for per-extension durable data roots (#5238).
///
/// Tracks allocated identities (case-folded) within a single host composition
/// pass so duplicate or case-colliding extension names are rejected
/// deterministically before any extension starts.
#[derive(Debug)]
pub struct ExtensionDataRootAllocator {
    plugins_root: PathBuf,
    allocated_folded: std::collections::BTreeMap<String, String>,
}

impl ExtensionDataRootAllocator {
    /// Create an allocator rooted at `$NESSION_HOME/agent/plugins`.
    pub fn for_agent() -> io::Result<Self> {
        Ok(Self::with_plugins_root(agent_plugins_dir()?))
    }

    /// Create an allocator rooted at `$NESSION_HOME/server/plugins`.
    pub fn for_server() -> io::Result<Self> {
        Ok(Self::with_plugins_root(server_plugins_dir()?))
    }

    /// Create an allocator under an explicit plugins root (e.g. a temp root in
    /// isolated tests or a component's configured state directory).
    pub fn with_plugins_root(plugins_root: PathBuf) -> Self {
        Self {
            plugins_root,
            allocated_folded: std::collections::BTreeMap::new(),
        }
    }

    pub fn plugins_root(&self) -> &Path {
        &self.plugins_root
    }

    /// Allocate and verify the durable data directory for `identity`, returning
    /// the typed [`crate::extension::ExtensionContext`] to inject into the
    /// extension constructor.
    pub fn allocate(&mut self, identity: &str) -> io::Result<crate::extension::ExtensionContext> {
        let folded = identity.to_ascii_lowercase();
        if let Some(existing) = self.allocated_folded.get(&folded) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!(
                    "extension data root identity {identity:?} collides with already-allocated {existing:?}"
                ),
            ));
        }
        let data_dir = ensure_extension_data_dir(&self.plugins_root, identity)?;
        self.allocated_folded.insert(folded, identity.to_string());
        Ok(crate::extension::ExtensionContext::new(identity, data_dir))
    }
}

/// Server database path: ~/.nession/server/server.db
pub fn server_db_path() -> io::Result<PathBuf> {
    nession_home().map(|home| server_db_path_under(&home))
}

/// Server database path under an explicit Nession home.
///
/// The release-archive transaction uses this to recognize a persisted default
/// and rewrite it to the archived release's own home (#3232 F1).
pub fn server_db_path_under(home: &Path) -> PathBuf {
    home.join("server").join("server.db")
}

/// Server image blob store: ~/.nession/server/images/blobs
///
/// The Server owns image identity and bytes (#3022); this default must sit
/// under the same durable root as the database so a Compose/Kubernetes volume
/// carries both across container recreation (#3179).
pub fn server_image_blob_dir() -> io::Result<PathBuf> {
    nession_home().map(|home| server_image_blob_dir_under(&home))
}

/// Server image blob store under an explicit Nession home.
pub fn server_image_blob_dir_under(home: &Path) -> PathBuf {
    home.join("server").join("images").join("blobs")
}

/// Server image build workspace: ~/.nession/server/images/build
pub fn server_image_build_dir() -> io::Result<PathBuf> {
    nession_home().map(|home| server_image_build_dir_under(&home))
}

/// Server image build workspace under an explicit Nession home.
pub fn server_image_build_dir_under(home: &Path) -> PathBuf {
    home.join("server").join("images").join("build")
}

/// The OS runtime directory for Nession process-lifecycle state.
///
/// Resolution order:
/// 1. `$NESSION_RUNTIME_DIR`, which must be absolute, used verbatim;
/// 2. Linux root → `/run/nession`;
/// 3. Linux ordinary user → `$XDG_RUNTIME_DIR/nession`;
/// 4. macOS → the installation home plus `runtime`;
/// 5. otherwise an actionable error — never a durable home directory or a
///    shared world-writable `/tmp`.
///
/// The directory may not exist yet; [`ensure_runtime_dir`] creates it with
/// private permissions and rejects an unsafe location.
pub fn runtime_dir() -> io::Result<PathBuf> {
    let dir = resolve_current_runtime_dir()?.dir;
    crate::test_runtime::ensure_owned_path("Nession runtime directory", &dir)?;
    Ok(dir)
}

/// Resolve and create the private Nession runtime directory.
///
/// The directory is created with owner-only permissions (`0700` on Unix). An
/// existing directory must be a real, current-user-owned directory; symlinks
/// and other owners are rejected rather than trusted with PID or lifecycle
/// artifacts.
pub fn ensure_runtime_dir() -> io::Result<PathBuf> {
    let resolved = resolve_current_runtime_dir()?;
    crate::test_runtime::ensure_owned_path("Nession runtime directory", &resolved.dir)?;
    prepare_runtime_dir(&resolved)?;
    Ok(resolved.dir)
}

/// A private directory for installation-wide lifecycle exclusion, including
/// callers with different explicit PID paths or runtime overrides.
pub fn ensure_installation_runtime_dir() -> io::Result<PathBuf> {
    let anchor = installation_home()?;
    let resolved = ResolvedRuntimeDir {
        dir: anchor.join(INSTALLATION_RUNTIME_DIR_NAME),
        os_base: None,
    };
    crate::test_runtime::ensure_owned_path("installation lifecycle directory", &resolved.dir)?;
    prepare_runtime_dir(&resolved)?;
    Ok(resolved.dir)
}

/// The old macOS default still used by historical lifecycle commands.
/// An explicit runtime override retains the historical lock at that location.
pub fn legacy_runtime_dir(create: bool) -> io::Result<Option<PathBuf>> {
    let context = RuntimeContext::from_process();
    if context.platform != RuntimePlatform::Darwin
        || context
            .override_dir
            .as_deref()
            .is_some_and(|value| !value.trim().is_empty())
    {
        return Ok(None);
    }
    let resolved = resolve_runtime_dir(&context)?;
    crate::test_runtime::ensure_owned_path("legacy Nession runtime directory", &resolved.dir)?;
    if create {
        prepare_runtime_dir(&resolved)?;
    }
    Ok(Some(resolved.dir))
}

fn resolve_current_runtime_dir() -> io::Result<ResolvedRuntimeDir> {
    let context = RuntimeContext::from_process();
    if context.platform == RuntimePlatform::Darwin
        && context
            .override_dir
            .as_deref()
            .is_none_or(|value| value.trim().is_empty())
    {
        return Ok(ResolvedRuntimeDir {
            dir: installation_home()?.join(INSTALLATION_RUNTIME_DIR_NAME),
            os_base: None,
        });
    }
    resolve_runtime_dir(&context)
}

/// Server PID file path: `<runtime_dir>/server.pid`
///
/// PID state is ephemeral process lifecycle state, not durable Server data, so
/// it does not live under [`server_dir`].
pub fn server_pid_path() -> io::Result<PathBuf> {
    runtime_dir().map(|d| d.join("server.pid"))
}

/// Agent PID file path: `<runtime_dir>/agent.pid`
pub fn agent_pid_path() -> io::Result<PathBuf> {
    runtime_dir().map(|d| d.join("agent.pid"))
}

/// Where pre-runtime versions kept the Server PID file: ~/.nession/server/server.pid
///
/// Kept as an explicit migration location. It is never the default for new
/// state; the CLI uses it only to discover a still-live daemon started by an
/// older binary.
pub fn legacy_server_pid_path() -> io::Result<PathBuf> {
    server_dir().map(|d| d.join("server.pid"))
}

/// Where pre-runtime versions kept the Agent PID file: ~/.nession/agent/agent.pid
pub fn legacy_agent_pid_path() -> io::Result<PathBuf> {
    agent_dir().map(|d| d.join("agent.pid"))
}

/// Where Claude Code integrations report their bindings: ~/.nession/agent/claude
///
/// One file per Nession session, written by the hook the agent installs and read
/// by the agent when it is asked which Claude conversation a session is running
/// (`#1005`). Under the agent's directory because it is the agent's state: it
/// describes which sessions *this* agent started, and it is meaningless to any
/// other.
pub fn agent_claude_bindings_dir() -> io::Result<PathBuf> {
    agent_dir().map(|d| d.join("claude"))
}

/// Where AGY observation hooks append instance-fenced lifecycle history:
/// `~/.nession/agent/agy-bindings`.
pub fn agent_agy_bindings_dir() -> io::Result<PathBuf> {
    agent_dir().map(|d| d.join("agy-bindings"))
}

/// Where managed AGY ACP restart metadata records live:
/// `~/.nession/agent/agy-runtimes`.
pub fn agent_agy_runtimes_dir() -> io::Result<PathBuf> {
    agent_dir().map(|d| d.join("agy-runtimes"))
}

/// Durable Coding Agent idempotency receipt store:
/// `~/.nession/agent/coding-agent-receipts.json` (#5692).
pub fn agent_coding_agent_receipts_path() -> io::Result<PathBuf> {
    agent_dir().map(|d| d.join("coding-agent-receipts.json"))
}

/// Durable Codex App Server sockets and ownership metadata:
/// `~/.nession/agent/runtimes/codex` (#5692).
pub fn agent_codex_runtimes_dir() -> io::Result<PathBuf> {
    agent_dir().map(|d| d.join("runtimes").join("codex"))
}

/// Durable Claude Code managed `stream-json` restart metadata records:
/// `~/.nession/agent/runtimes/claude` (#5693).
pub fn agent_claude_runtimes_dir() -> io::Result<PathBuf> {
    agent_dir().map(|d| d.join("runtimes").join("claude"))
}

/// Server env-file directory: ~/.nession/server/envs
pub fn server_envs_dir() -> io::Result<PathBuf> {
    server_dir().map(|d| d.join("envs"))
}

/// Agent env-file directory: ~/.nession/agent/envs
pub fn agent_envs_dir() -> io::Result<PathBuf> {
    agent_dir().map(|d| d.join("envs"))
}

/// Durable Session Environment Binding state: ~/.nession/agent/env-bindings
///
/// One directory per Session holding the Agent's observed binding record, the
/// generated shell overlay, and the revision files. It must outlive an Agent
/// process because the tmux Sessions do; see `docs/architecture/session-env-binding.md`
/// for the secret-copy consequence of the baseline values stored here.
pub fn agent_env_bindings_dir() -> io::Result<PathBuf> {
    agent_dir().map(|d| d.join("env-bindings"))
}

/// Durable Agent-owned shell provenance record: ~/.nession/agent/env-baseline.json (#4800).
///
/// Stores non-secret metadata only (schema version, owner Agent identity,
/// config scope, validated zsh origin kind/source, generation and timestamp).
/// Never stores raw ordinary environment variables or credentials.
pub fn agent_env_baseline_path() -> io::Result<PathBuf> {
    agent_dir().map(|d| d.join("env-baseline.json"))
}

/// Server logs directory: ~/.nession/server/logs
pub fn server_logs_dir() -> io::Result<PathBuf> {
    server_dir().map(|d| d.join("logs"))
}

/// Server logs directory under an explicit Nession home.
pub fn server_logs_dir_under(home: &Path) -> PathBuf {
    home.join("server").join("logs")
}

/// Durable Session metadata: ~/.nession/agent/sessions
///
/// One directory per tmux Session instance, keyed by the opaque
/// `@nession_instance_id` user option (#2789). It must outlive an Agent
/// process because the tmux Sessions do; a kill/recreate starts under a new
/// instance id and cannot inherit the previous instance's directory.
pub fn agent_sessions_dir() -> io::Result<PathBuf> {
    agent_dir().map(|d| agent_sessions_dir_under(&d))
}

/// Durable Session metadata directory under an explicit Agent directory.
pub fn agent_sessions_dir_under(agent_dir: &Path) -> PathBuf {
    agent_dir.join("sessions")
}

/// Agent-wide image mount root: ~/.nession/agent/mounts (#4930).
///
/// Contains the single physical EROFS mount pool (`physical/<hex>`) and
/// Agent-owned virtual aliases (`virtual/<alias>`). Decoupled from
/// `sandbox.state_dir` so mount resources are owned by the Agent rather than
/// Sandbox execution state.
pub fn agent_mounts_dir() -> io::Result<PathBuf> {
    agent_dir().map(|d| agent_mounts_dir_under(&d))
}

/// Agent-wide image mount root under an explicit Agent directory.
pub fn agent_mounts_dir_under(agent_dir: &Path) -> PathBuf {
    agent_dir.join("mounts")
}

/// Single Agent-wide physical EROFS mount pool: ~/.nession/agent/mounts/physical (#4930).
pub fn agent_mounts_physical_dir() -> io::Result<PathBuf> {
    agent_dir().map(|d| agent_mounts_physical_dir_under(&d))
}

/// Single Agent-wide physical EROFS mount pool under an explicit Agent directory.
pub fn agent_mounts_physical_dir_under(agent_dir: &Path) -> PathBuf {
    agent_mounts_dir_under(agent_dir).join("physical")
}

/// Agent-owned virtual mount directory: ~/.nession/agent/mounts/virtual (#4930).
pub fn agent_mounts_virtual_dir() -> io::Result<PathBuf> {
    agent_dir().map(|d| agent_mounts_virtual_dir_under(&d))
}

/// Agent-owned virtual mount directory under an explicit Agent directory.
pub fn agent_mounts_virtual_dir_under(agent_dir: &Path) -> PathBuf {
    agent_mounts_dir_under(agent_dir).join("virtual")
}

/// Durable Agent mount state root: ~/.nession/agent/state/mounts (#4930).
///
/// Holds physical sidecars (`physical/`), durable bindings (`bindings/`),
/// bounded operation idempotency records (`operations/`), and crash-recovery
/// intent journals (`journal/`).
pub fn agent_mounts_state_dir() -> io::Result<PathBuf> {
    agent_dir().map(|d| agent_mounts_state_dir_under(&d))
}

/// Durable Agent mount state root under an explicit Agent directory.
pub fn agent_mounts_state_dir_under(agent_dir: &Path) -> PathBuf {
    agent_dir.join("state").join("mounts")
}

/// Agent logs directory: ~/.nession/agent/logs
pub fn agent_logs_dir() -> io::Result<PathBuf> {
    agent_dir().map(|d| d.join("logs"))
}

/// Agent logs directory under an explicit Nession home.
pub fn agent_logs_dir_under(home: &Path) -> PathBuf {
    home.join("agent").join("logs")
}

/// Agent startup diagnostics directory: ~/.nession/agent/logs/startup
///
/// Startup records cover the window before the runtime log writer exists
/// (configuration/validation/first-start failures) and bounded background
/// readiness failures. They are read by `nession agent logs --source startup`.
pub fn agent_startup_logs_dir() -> io::Result<PathBuf> {
    agent_logs_dir().map(|dir| dir.join(STARTUP_LOGS_DIR_NAME))
}

/// Agent startup diagnostics directory under an explicit Nession home.
pub fn agent_startup_logs_dir_under(home: &Path) -> PathBuf {
    agent_logs_dir_under(home).join(STARTUP_LOGS_DIR_NAME)
}

/// Server startup diagnostics directory: ~/.nession/server/logs/startup
pub fn server_startup_logs_dir() -> io::Result<PathBuf> {
    server_logs_dir().map(|dir| dir.join(STARTUP_LOGS_DIR_NAME))
}

/// Server startup diagnostics directory under an explicit Nession home.
pub fn server_startup_logs_dir_under(home: &Path) -> PathBuf {
    server_logs_dir_under(home).join(STARTUP_LOGS_DIR_NAME)
}

/// Agent managed-service capture directory: ~/.nession/agent/logs/service
///
/// The macOS LaunchAgent redirects its stdout/stderr here instead of the
/// historical shared `/tmp` files (#4600). Linux uses the systemd user journal;
/// this directory simply has no files there.
pub fn agent_service_logs_dir() -> io::Result<PathBuf> {
    agent_logs_dir().map(|dir| dir.join(SERVICE_LOGS_DIR_NAME))
}

/// Agent managed-service capture directory under an explicit Nession home.
pub fn agent_service_logs_dir_under(home: &Path) -> PathBuf {
    agent_logs_dir_under(home).join(SERVICE_LOGS_DIR_NAME)
}

/// Server managed-service capture directory. The Server has no native managed
/// service in this CLI; the helper is symmetric with the Agent's.
pub fn server_service_logs_dir() -> io::Result<PathBuf> {
    server_logs_dir().map(|dir| dir.join(SERVICE_LOGS_DIR_NAME))
}

/// Server managed-service capture directory under an explicit Nession home.
pub fn server_service_logs_dir_under(home: &Path) -> PathBuf {
    server_logs_dir_under(home).join(SERVICE_LOGS_DIR_NAME)
}

/// Agent identity file path: ~/.nession/agent/identity
pub fn agent_identity_path() -> io::Result<PathBuf> {
    agent_dir().map(|d| d.join("identity"))
}

/// Agent default config path: ~/.nession/agent-config.toml
pub fn agent_config_path() -> io::Result<PathBuf> {
    nession_home().map(|h| h.join("agent-config.toml"))
}

/// Server default config path: ~/.nession/server-config.toml
pub fn server_config_path() -> io::Result<PathBuf> {
    nession_home().map(|h| h.join("server-config.toml"))
}

/// Installation-owned client connection store file name (#4682).
///
/// The client Profile store belongs to the *installation*, not to one release:
/// upgrades retain it in place and release archives never receive a copy.
pub const CLIENT_CONFIG_FILE: &str = "client-config.toml";

/// Advisory lock serialising client-store mutations (installation-owned).
pub const CLIENT_CONFIG_LOCK_FILE: &str = "client-config.lock";

/// Installation-owned private credential directory name (file fallback).
pub const CLIENT_CREDENTIALS_DIR: &str = "client-credentials";

/// Client connection store path: ~/.nession/client-config.toml
pub fn client_config_path() -> io::Result<PathBuf> {
    nession_home().map(|home| client_config_path_under(&home))
}

/// Client connection store path under an explicit Nession home.
pub fn client_config_path_under(home: &Path) -> PathBuf {
    home.join(CLIENT_CONFIG_FILE)
}

/// Client-store mutation lock path under an explicit Nession home.
pub fn client_config_lock_path_under(home: &Path) -> PathBuf {
    home.join(CLIENT_CONFIG_LOCK_FILE)
}

/// Private credential directory: ~/.nession/client-credentials
pub fn client_credentials_dir() -> io::Result<PathBuf> {
    nession_home().map(|home| client_credentials_dir_under(&home))
}

/// Private credential directory under an explicit Nession home.
pub fn client_credentials_dir_under(home: &Path) -> PathBuf {
    home.join(CLIENT_CREDENTIALS_DIR)
}

/// Create server and agent component directories (including logs) if they
/// don't exist.
pub fn ensure_component_dirs() -> io::Result<()> {
    std::fs::create_dir_all(server_dir()?)?;
    std::fs::create_dir_all(server_logs_dir()?)?;
    std::fs::create_dir_all(agent_dir()?)?;
    std::fs::create_dir_all(agent_logs_dir()?)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Runtime-directory resolution
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RuntimePlatform {
    Linux,
    Darwin,
    Other,
}

/// The inputs `runtime_dir` resolves against.
///
/// Split from the environment reads so every row of the platform contract can
/// be proven deterministically on any host, not only the row the test happens
/// to run on.
#[derive(Debug, Clone)]
struct RuntimeContext {
    override_dir: Option<String>,
    platform: RuntimePlatform,
    /// `$XDG_RUNTIME_DIR` on Linux, the Darwin per-user temporary directory on
    /// macOS. `None` when the OS provides no usable value.
    os_runtime_base: Option<PathBuf>,
    effective_uid: u32,
}

impl RuntimeContext {
    fn from_process() -> Self {
        let platform = if cfg!(target_os = "linux") {
            RuntimePlatform::Linux
        } else if cfg!(target_os = "macos") {
            RuntimePlatform::Darwin
        } else {
            RuntimePlatform::Other
        };
        Self {
            override_dir: std::env::var(NESSION_RUNTIME_DIR_ENV).ok(),
            platform,
            os_runtime_base: os_runtime_base(),
            effective_uid: effective_uid(),
        }
    }
}

#[cfg(target_os = "linux")]
fn os_runtime_base() -> Option<PathBuf> {
    std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

#[cfg(target_os = "macos")]
fn os_runtime_base() -> Option<PathBuf> {
    darwin_user_temp_dir()
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn os_runtime_base() -> Option<PathBuf> {
    None
}

#[cfg(target_os = "macos")]
fn darwin_user_temp_dir() -> Option<PathBuf> {
    if let Some(value) = std::env::var_os("_CS_DARWIN_USER_TEMP_DIR") {
        if !value.is_empty() {
            return Some(PathBuf::from(value));
        }
    }
    // The environment variable is the common case; `confstr` is the
    // authoritative source when launchd did not export it.
    let mut buffer = vec![0u8; 4096];
    // SAFETY: `confstr` writes at most `buffer.len()` bytes into `buffer`.
    let len = unsafe {
        libc::confstr(
            libc::_CS_DARWIN_USER_TEMP_DIR,
            buffer.as_mut_ptr().cast(),
            buffer.len(),
        )
    };
    if len == 0 || len > buffer.len() {
        return None;
    }
    let text = std::str::from_utf8(buffer.get(..len - 1)?).ok()?.trim();
    (!text.is_empty()).then(|| PathBuf::from(text))
}

#[cfg(unix)]
fn effective_uid() -> u32 {
    // SAFETY: `geteuid` has no preconditions and reads process-global state.
    unsafe { libc::geteuid() }
}

#[cfg(not(unix))]
fn effective_uid() -> u32 {
    0
}

/// A resolved runtime directory plus the OS container it came from, when the
/// path was not supplied by `NESSION_RUNTIME_DIR`.
#[derive(Debug, Clone)]
struct ResolvedRuntimeDir {
    dir: PathBuf,
    os_base: Option<PathBuf>,
}

fn resolve_runtime_dir(context: &RuntimeContext) -> io::Result<ResolvedRuntimeDir> {
    if let Some(raw) = context.override_dir.as_deref() {
        let raw = raw.trim();
        if !raw.is_empty() {
            let path = PathBuf::from(raw);
            if !path.is_absolute() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "{NESSION_RUNTIME_DIR_ENV} must be an absolute path, but is '{raw}'; \
                         process state is never resolved relative to the current directory"
                    ),
                ));
            }
            return Ok(ResolvedRuntimeDir {
                dir: path,
                os_base: None,
            });
        }
    }

    match context.platform {
        RuntimePlatform::Linux if context.effective_uid == 0 => Ok(ResolvedRuntimeDir {
            dir: Path::new("/run").join(RUNTIME_DIR_NAME),
            os_base: Some(PathBuf::from("/run")),
        }),
        // An ordinary Linux user without a valid XDG runtime directory has no
        // safe default: falling back to the durable home or a world-writable
        // /tmp would let a reboot-archived or shared location serve as
        // process-ownership evidence.
        RuntimePlatform::Linux => linux_user_runtime_dir(context),
        RuntimePlatform::Darwin => darwin_user_runtime_dir(context),
        RuntimePlatform::Other => Err(unsupported_runtime(format!(
            "this platform has no supported OS runtime directory for Nession process state; \
             set {NESSION_RUNTIME_DIR_ENV} to an absolute, user-owned directory"
        ))),
    }
}

fn linux_user_runtime_dir(context: &RuntimeContext) -> io::Result<ResolvedRuntimeDir> {
    let Some(base) = context.os_runtime_base.as_deref() else {
        return Err(unsupported_runtime(format!(
            "XDG_RUNTIME_DIR is not set; set {NESSION_RUNTIME_DIR_ENV} to an absolute, \
             user-owned directory (for example /run/user/1000/{RUNTIME_DIR_NAME})"
        )));
    };
    runtime_dir_under(base, "XDG_RUNTIME_DIR")
}

fn darwin_user_runtime_dir(context: &RuntimeContext) -> io::Result<ResolvedRuntimeDir> {
    let Some(base) = context.os_runtime_base.as_deref() else {
        return Err(unsupported_runtime(format!(
            "the Darwin per-user temporary directory is unavailable; set \
             {NESSION_RUNTIME_DIR_ENV} to an absolute, user-owned directory"
        )));
    };
    runtime_dir_under(base, "the Darwin per-user temporary directory")
}

fn runtime_dir_under(base: &Path, source: &str) -> io::Result<ResolvedRuntimeDir> {
    if !base.is_absolute() {
        return Err(unsupported_runtime(format!(
            "{source} is not an absolute path ('{}'); set {NESSION_RUNTIME_DIR_ENV} to an \
             absolute, user-owned directory",
            base.display()
        )));
    }
    Ok(ResolvedRuntimeDir {
        dir: base.join(RUNTIME_DIR_NAME),
        os_base: Some(base.to_path_buf()),
    })
}

fn unsupported_runtime(message: String) -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, message)
}

// ---------------------------------------------------------------------------
// Runtime-directory creation and safety
// ---------------------------------------------------------------------------

fn prepare_runtime_dir(resolved: &ResolvedRuntimeDir) -> io::Result<()> {
    #[cfg(unix)]
    {
        // The OS runtime root is the container this user's private directory
        // is created in. If it is owned by someone else or writable by them,
        // the final directory's ownership check below cannot make it safe. An
        // explicit NESSION_RUNTIME_DIR is the operator's own choice; only its
        // final directory is validated.
        if let Some(base) = resolved.os_base.as_deref() {
            validate_runtime_base(base)?;
        }
        use std::os::unix::fs::DirBuilderExt;
        validate_runtime_ancestors(&resolved.dir)?;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&resolved.dir)?;
        make_private(&resolved.dir)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(&resolved.dir)
    }
}

#[cfg(unix)]
fn validate_runtime_ancestors(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    for path in dir.ancestors().skip(1) {
        let meta = match std::fs::metadata(path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        if !meta.is_dir()
            || (meta.uid() != effective_uid() && meta.uid() != 0)
            || (meta.mode() & 0o022 != 0 && meta.mode() & 0o1000 == 0)
        {
            return Err(unsafe_runtime(format!(
                "runtime ancestor {} is not owner-controlled",
                path.display()
            )));
        }
    }
    Ok(())
}

#[cfg(unix)]
fn validate_runtime_base(base: &Path) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;

    let metadata = std::fs::metadata(base).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!(
                "Nession runtime root {} is not usable: {error}; set {NESSION_RUNTIME_DIR_ENV} \
                 to an absolute, user-owned directory",
                base.display()
            ),
        )
    })?;
    if !metadata.is_dir() {
        return Err(unsafe_runtime(format!(
            "Nession runtime root {} is not a directory",
            base.display()
        )));
    }
    if metadata.uid() != effective_uid() {
        return Err(unsafe_runtime(format!(
            "Nession runtime root {} is owned by uid {}, not the current user (uid {})",
            base.display(),
            metadata.uid(),
            effective_uid()
        )));
    }
    if metadata.mode() & 0o022 != 0 {
        return Err(unsafe_runtime(format!(
            "Nession runtime root {} is writable by group or other users; set \
             {NESSION_RUNTIME_DIR_ENV} to a private directory",
            base.display()
        )));
    }
    Ok(())
}

#[cfg(unix)]
fn make_private(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let metadata = std::fs::symlink_metadata(dir)?;
    if metadata.file_type().is_symlink() {
        return Err(unsafe_runtime(format!(
            "Nession runtime directory {} is a symlink; refusing to place process state there",
            dir.display()
        )));
    }
    if !metadata.is_dir() {
        return Err(unsafe_runtime(format!(
            "Nession runtime directory {} is not a directory",
            dir.display()
        )));
    }
    if metadata.uid() != effective_uid() {
        return Err(unsafe_runtime(format!(
            "Nession runtime directory {} is owned by uid {}, not the current user (uid {})",
            dir.display(),
            metadata.uid(),
            effective_uid()
        )));
    }
    if metadata.mode() & 0o077 != 0 {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    // Re-read: a directory that did not become private is not a location this
    // process may trust with ownership evidence.
    let metadata = std::fs::symlink_metadata(dir)?;
    if metadata.file_type().is_symlink()
        || !metadata.is_dir()
        || metadata.uid() != effective_uid()
        || metadata.mode() & 0o077 != 0
    {
        return Err(unsafe_runtime(format!(
            "Nession runtime directory {} could not be made owner-private (0700)",
            dir.display()
        )));
    }
    Ok(())
}

#[cfg(unix)]
fn unsafe_runtime(message: String) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Serialise tests that touch process-global environment variables — Rust
    /// runs tests in parallel by default, and `set_var`/`remove_var` are
    /// process-global (not thread-safe).
    static ENV_MUTEX: Mutex<()> = Mutex::new(());

    fn lock_env() -> std::sync::MutexGuard<'static, ()> {
        ENV_MUTEX
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Set an environment variable for the duration of a test, restoring the
    /// previous value even if the test panics.
    struct EnvSetting {
        key: &'static str,
        previous: Option<std::ffi::OsString>,
    }

    impl EnvSetting {
        fn set(key: &'static str, value: impl AsRef<std::ffi::OsStr>) -> Self {
            let previous = std::env::var_os(key);
            std::env::set_var(key, value);
            Self { key, previous }
        }
    }

    impl Drop for EnvSetting {
        fn drop(&mut self) {
            match self.previous.take() {
                Some(previous) => std::env::set_var(self.key, previous),
                None => std::env::remove_var(self.key),
            }
        }
    }

    fn context(
        platform: RuntimePlatform,
        effective_uid: u32,
        os_runtime_base: Option<&str>,
    ) -> RuntimeContext {
        RuntimeContext {
            override_dir: None,
            platform,
            os_runtime_base: os_runtime_base.map(PathBuf::from),
            effective_uid,
        }
    }

    #[test]
    fn test_nession_home() {
        let _guard = lock_env();
        let home = nession_home().unwrap();
        assert!(home.to_string_lossy().ends_with(".nession"));
    }

    #[test]
    fn test_nession_home_env_override() {
        let _guard = lock_env();
        let dir = tempfile::tempdir().unwrap();
        let tmp = dir.path().to_path_buf();
        let _setting = EnvSetting::set(NESSION_HOME_ENV, &tmp);
        let home = nession_home().unwrap();
        assert_eq!(home, tmp);
    }

    #[test]
    fn image_paths_follow_the_configured_home() {
        let _guard = lock_env();
        let dir = tempfile::tempdir().unwrap();
        let tmp = dir.path().to_path_buf();
        let _setting = EnvSetting::set(NESSION_HOME_ENV, &tmp);
        assert_eq!(
            server_db_path().unwrap(),
            tmp.join("server").join("server.db")
        );
        assert_eq!(
            server_image_blob_dir().unwrap(),
            tmp.join("server/images/blobs")
        );
        assert_eq!(
            server_image_build_dir().unwrap(),
            tmp.join("server/images/build")
        );
    }

    #[test]
    fn test_server_dir() {
        let _guard = lock_env();
        let dir = server_dir().unwrap();
        assert!(dir.to_string_lossy().ends_with("server"));
    }

    #[test]
    fn test_agent_dir() {
        let _guard = lock_env();
        let dir = agent_dir().unwrap();
        assert!(dir.to_string_lossy().ends_with("agent"));
    }

    #[test]
    fn test_server_db_path() {
        let _guard = lock_env();
        let path = server_db_path().unwrap();
        assert!(path.to_string_lossy().ends_with("server.db"));
    }

    #[test]
    fn test_server_envs_dir() {
        let _guard = lock_env();
        let dir = server_envs_dir().unwrap();
        assert!(dir.to_string_lossy().ends_with("envs"));
    }

    #[test]
    fn test_agent_envs_dir() {
        let _guard = lock_env();
        let dir = agent_envs_dir().unwrap();
        assert!(dir.to_string_lossy().ends_with("envs"));
    }

    #[test]
    fn test_agent_identity_path() {
        let _guard = lock_env();
        let path = agent_identity_path().unwrap();
        assert!(path.to_string_lossy().ends_with("identity"));
        assert!(path.to_string_lossy().contains("agent"));
    }

    #[test]
    fn test_agent_config_path() {
        let _guard = lock_env();
        let path = agent_config_path().unwrap();
        assert!(path.to_string_lossy().ends_with("agent-config.toml"));
    }

    #[test]
    fn test_server_config_path() {
        let _guard = lock_env();
        let path = server_config_path().unwrap();
        assert!(path.to_string_lossy().ends_with("server-config.toml"));
    }

    #[test]
    fn the_runtime_override_is_used_verbatim() {
        let mut context = context(RuntimePlatform::Linux, 1000, Some("/run/user/1000"));
        context.override_dir = Some("/var/tmp/nession-runtime".to_string());

        assert_eq!(
            resolve_runtime_dir(&context).unwrap().dir,
            PathBuf::from("/var/tmp/nession-runtime")
        );
    }

    #[test]
    fn a_relative_runtime_override_is_rejected() {
        let mut context = context(RuntimePlatform::Linux, 1000, Some("/run/user/1000"));
        context.override_dir = Some("relative/nession-runtime".to_string());

        let error = resolve_runtime_dir(&context).expect_err("a relative override is unsafe");
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(
            error.to_string().contains("absolute"),
            "the error must say the override has to be absolute: {error}"
        );
    }

    #[test]
    fn a_linux_user_uses_the_xdg_runtime_directory() {
        let context = context(RuntimePlatform::Linux, 1000, Some("/run/user/1000"));

        assert_eq!(
            resolve_runtime_dir(&context).unwrap().dir,
            PathBuf::from("/run/user/1000/nession")
        );
    }

    #[test]
    fn linux_root_uses_the_system_runtime_directory() {
        let context = context(RuntimePlatform::Linux, 0, None);

        assert_eq!(
            resolve_runtime_dir(&context).unwrap().dir,
            PathBuf::from("/run/nession")
        );
    }

    #[test]
    fn a_linux_user_without_xdg_gets_an_actionable_error() {
        let context = context(RuntimePlatform::Linux, 1000, None);

        let error = resolve_runtime_dir(&context).expect_err("no safe Linux default exists");
        let message = error.to_string();
        assert!(
            message.contains(NESSION_RUNTIME_DIR_ENV),
            "the error must name the override: {message}"
        );
        assert!(
            !message.contains(".nession"),
            "the error must not suggest a durable home fallback: {message}"
        );
    }

    #[test]
    fn a_relative_xdg_runtime_dir_is_rejected() {
        let context = context(RuntimePlatform::Linux, 1000, Some("run/user/1000"));

        let error = resolve_runtime_dir(&context).expect_err("a relative XDG path is unsafe");
        assert!(
            error.to_string().contains("absolute"),
            "the error must say the OS runtime root has to be absolute: {error}"
        );
    }

    #[test]
    fn a_macos_user_uses_the_darwin_user_temporary_directory() {
        let context = context(RuntimePlatform::Darwin, 501, Some("/var/folders/xy/T/"));

        assert_eq!(
            resolve_runtime_dir(&context).unwrap().dir,
            PathBuf::from("/var/folders/xy/T/nession")
        );
    }

    #[test]
    fn a_macos_user_without_a_user_temporary_directory_gets_an_actionable_error() {
        let context = context(RuntimePlatform::Darwin, 501, None);

        let error = resolve_runtime_dir(&context).expect_err("no safe Darwin default exists");
        assert!(
            error.to_string().contains(NESSION_RUNTIME_DIR_ENV),
            "the error must name the override: {error}"
        );
    }

    #[test]
    fn an_unsupported_platform_requires_the_override() {
        let context = context(RuntimePlatform::Other, 1000, None);

        let error = resolve_runtime_dir(&context).expect_err("no platform default exists");
        assert!(
            error.to_string().contains(NESSION_RUNTIME_DIR_ENV),
            "the error must name the override: {error}"
        );
    }

    #[test]
    fn runtime_resolution_does_not_follow_nession_home() {
        let _guard = lock_env();
        let home = tempfile::tempdir().unwrap();
        let runtime = tempfile::tempdir().unwrap();
        let _home = EnvSetting::set(NESSION_HOME_ENV, home.path());
        let _runtime = EnvSetting::set(NESSION_RUNTIME_DIR_ENV, runtime.path());

        let resolved = runtime_dir().unwrap();

        assert_eq!(resolved, runtime.path());
        assert!(
            !resolved.starts_with(home.path()),
            "durable home must not redirect runtime state: {resolved:?}"
        );
    }

    /// The actual Darwin default, not a simulated context row: the per-user
    /// temporary directory must be a real absolute directory the OS provides.
    ///
    /// Resolved through the pure context rather than [`runtime_dir`]: a test
    /// binary may not resolve a production runtime path (#4597), and this test
    /// only observes the OS default, it does not use it.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_real_darwin_runtime_root_is_a_user_temporary_directory() {
        let mut context = RuntimeContext::from_process();
        // The harness sets NESION_RUNTIME_DIR; this test observes the OS
        // default, so ignore the override without mutating process state.
        context.override_dir = None;
        let resolved =
            resolve_runtime_dir(&context).expect("macOS provides a per-user temporary directory");
        let dir = resolved.dir;

        assert!(dir.is_absolute(), "{dir:?}");
        assert!(dir.ends_with(RUNTIME_DIR_NAME), "{dir:?}");
        let base = dir.parent().expect("runtime dir has an OS root");
        assert!(
            std::fs::metadata(base).unwrap().is_dir(),
            "the Darwin user temporary root must exist: {base:?}"
        );
    }

    /// The actual Linux user default when the runner provides XDG_RUNTIME_DIR.
    ///
    /// Pure resolution, not [`runtime_dir`], for the same #4597 reason.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_real_linux_runtime_root_uses_xdg_when_available() {
        if effective_uid() == 0 {
            return; // Root has its own system contract, covered by the pure tests.
        }
        let Ok(xdg) = std::env::var("XDG_RUNTIME_DIR") else {
            return; // The no-XDG error is covered by the pure negative test.
        };
        let mut context = RuntimeContext::from_process();
        context.override_dir = None;
        let resolved = resolve_runtime_dir(&context).unwrap();
        assert_eq!(resolved.dir, PathBuf::from(xdg).join(RUNTIME_DIR_NAME));
    }

    #[test]
    fn pid_paths_are_resolved_in_the_runtime_directory() {
        let _guard = lock_env();
        let runtime = tempfile::tempdir().unwrap();
        let _setting = EnvSetting::set(NESSION_RUNTIME_DIR_ENV, runtime.path());

        assert_eq!(
            server_pid_path().unwrap(),
            runtime.path().join("server.pid")
        );
        assert_eq!(agent_pid_path().unwrap(), runtime.path().join("agent.pid"));
    }

    #[test]
    fn legacy_pid_paths_stay_in_the_durable_component_directories() {
        let _guard = lock_env();
        let home = tempfile::tempdir().unwrap();
        let _setting = EnvSetting::set(NESSION_HOME_ENV, home.path());

        assert_eq!(
            legacy_server_pid_path().unwrap(),
            home.path().join("server").join("server.pid")
        );
        assert_eq!(
            legacy_agent_pid_path().unwrap(),
            home.path().join("agent").join("agent.pid")
        );
    }

    #[test]
    fn log_roots_have_explicit_home_variants() {
        let home = Path::new("/explicit/home");
        assert_eq!(
            agent_logs_dir_under(home),
            Path::new("/explicit/home/agent/logs")
        );
        assert_eq!(
            server_logs_dir_under(home),
            Path::new("/explicit/home/server/logs")
        );
        assert_eq!(
            agent_startup_logs_dir_under(home),
            Path::new("/explicit/home/agent/logs/startup")
        );
        assert_eq!(
            server_startup_logs_dir_under(home),
            Path::new("/explicit/home/server/logs/startup")
        );
        assert_eq!(
            agent_service_logs_dir_under(home),
            Path::new("/explicit/home/agent/logs/service")
        );
        assert_eq!(
            server_service_logs_dir_under(home),
            Path::new("/explicit/home/server/logs/service")
        );
    }

    #[cfg(unix)]
    #[test]
    fn ensure_creates_an_owner_private_runtime_directory() {
        use std::os::unix::fs::MetadataExt;

        let _guard = lock_env();
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("nested").join("nession");
        let _setting = EnvSetting::set(NESSION_RUNTIME_DIR_ENV, &target);

        let created = ensure_runtime_dir().unwrap();

        assert_eq!(created, target);
        let metadata = std::fs::symlink_metadata(&created).unwrap();
        assert_eq!(
            metadata.mode() & 0o777,
            0o700,
            "runtime state must be private"
        );
        assert_eq!(
            metadata.uid(),
            effective_uid(),
            "runtime state must be user-owned"
        );
    }

    #[cfg(unix)]
    #[test]
    fn ensure_tightens_an_existing_runtime_directory() {
        use std::os::unix::fs::PermissionsExt;

        let _guard = lock_env();
        let root = tempfile::tempdir().unwrap();
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        let _setting = EnvSetting::set(NESSION_RUNTIME_DIR_ENV, root.path());

        ensure_runtime_dir().unwrap();

        let mode = std::fs::metadata(root.path()).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            mode, 0o700,
            "an existing runtime directory must be tightened"
        );
    }

    #[cfg(unix)]
    #[test]
    fn ensure_rejects_a_symlinked_runtime_directory() {
        use std::os::unix::fs::PermissionsExt;

        let _guard = lock_env();
        let root = tempfile::tempdir().unwrap();
        let real = root.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let link = root.path().join("nession");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let _setting = EnvSetting::set(NESSION_RUNTIME_DIR_ENV, &link);

        let error = ensure_runtime_dir().expect_err("a symlink can redirect process state");
        assert!(
            error.to_string().contains("symlink"),
            "the error must name the unsafe shape: {error}"
        );
        assert_eq!(
            std::fs::metadata(&real).unwrap().permissions().mode() & 0o777,
            0o755,
            "the symlink target must not be treated as the runtime directory"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_group_writable_runtime_root_is_rejected() {
        use std::os::unix::fs::PermissionsExt;

        let root = tempfile::tempdir().unwrap();
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o777)).unwrap();

        let error = validate_runtime_base(root.path()).expect_err("a shared root can be hijacked");
        assert!(
            error.to_string().contains("writable by group or other"),
            "the error must say why the root is unsafe: {error}"
        );
    }

    // --- Exact-path assertions for durable state (inlined from the old
    // `tests/paths_test.rs` split) ---

    fn expected_home() -> PathBuf {
        dirs::home_dir()
            .expect("home directory should be available")
            .join(".nession")
    }

    #[test]
    fn test_nession_home_exact() {
        let _guard = lock_env();
        assert_eq!(nession_home().unwrap(), expected_home());
    }

    #[test]
    fn test_server_dir_exact() {
        let _guard = lock_env();
        assert_eq!(server_dir().unwrap(), expected_home().join("server"));
    }

    #[test]
    fn test_agent_dir_exact() {
        let _guard = lock_env();
        assert_eq!(agent_dir().unwrap(), expected_home().join("agent"));
    }

    #[test]
    fn test_server_db_path_exact() {
        let _guard = lock_env();
        assert_eq!(
            server_db_path().unwrap(),
            expected_home().join("server").join("server.db")
        );
    }

    #[test]
    fn test_server_pid_path_exact() {
        let _guard = lock_env();
        let runtime = tempfile::tempdir().unwrap();
        let _setting = EnvSetting::set(NESSION_RUNTIME_DIR_ENV, runtime.path());

        assert_eq!(
            server_pid_path().unwrap(),
            runtime.path().join("server.pid")
        );
    }

    #[test]
    fn test_agent_pid_path_exact() {
        let _guard = lock_env();
        let runtime = tempfile::tempdir().unwrap();
        let _setting = EnvSetting::set(NESSION_RUNTIME_DIR_ENV, runtime.path());

        assert_eq!(agent_pid_path().unwrap(), runtime.path().join("agent.pid"));
    }

    #[test]
    fn test_ensure_component_dirs_creates_directories() {
        let _guard = lock_env();
        ensure_component_dirs().expect("ensure_component_dirs should succeed");
        assert!(server_dir().unwrap().exists());
        assert!(agent_dir().unwrap().exists());
    }

    #[test]
    fn extension_data_root_allocator_resolves_persists_and_rejects_collisions() {
        let tmp = tempfile::tempdir().unwrap();
        let plugins_root = tmp.path().join("agent").join("plugins");

        // First startup: allocate `agy` and persist a marker file.
        let data_dir = {
            let mut alloc = ExtensionDataRootAllocator::with_plugins_root(plugins_root.clone());
            let ctx = alloc.allocate("agy").expect("allocate agy root");
            assert_eq!(ctx.identity(), "agy");
            assert_eq!(ctx.data_dir(), plugins_root.join("agy"));
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = std::fs::symlink_metadata(ctx.data_dir())
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777;
                assert_eq!(mode, 0o700);
            }
            std::fs::write(ctx.data_dir().join("state.json"), b"{}").unwrap();

            // Duplicate and case-colliding identities fail deterministically.
            assert!(alloc.allocate("agy").is_err());
            assert!(alloc.allocate("AGY").is_err());
            ctx.data_dir().to_path_buf()
        };

        // Restart: re-allocating `agy` reuses the durable root and preserves files.
        let mut alloc2 = ExtensionDataRootAllocator::with_plugins_root(plugins_root);
        let ctx2 = alloc2.allocate("agy").expect("re-allocate agy on restart");
        assert_eq!(ctx2.data_dir(), data_dir);
        assert!(ctx2.data_dir().join("state.json").exists());
    }

    #[test]
    fn extension_data_root_rejects_traversal_uppercase_relative_and_unavailable_root() {
        let tmp = tempfile::tempdir().unwrap();
        let plugins_root = tmp.path().join("plugins");

        for bad in [
            "",
            ".",
            "..",
            "../escape",
            "a/b",
            "a\\b",
            "Agy",
            "-lead",
            "bad space",
        ] {
            assert!(
                ensure_extension_data_dir(&plugins_root, bad).is_err(),
                "must reject invalid extension identity {bad:?}"
            );
        }

        // Relative plugins root must be refused (no cwd fallback).
        assert!(ensure_extension_data_dir(Path::new("relative/plugins"), "agy").is_err());

        // Unavailable durable root (regular file where directory is required) fails visibly.
        let blocker = tmp.path().join("not-a-dir");
        std::fs::write(&blocker, b"file").unwrap();
        assert!(ensure_extension_data_dir(&blocker, "agy").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn extension_data_root_rejects_symlink_escape() {
        let tmp = tempfile::tempdir().unwrap();
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();

        let plugins_root = tmp.path().join("plugins");
        std::fs::create_dir_all(&plugins_root).unwrap();
        std::os::unix::fs::symlink(&outside, plugins_root.join("agy")).unwrap();

        let err = ensure_extension_data_dir(&plugins_root, "agy")
            .expect_err("symlinked extension dir must be refused");
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn coding_agent_durable_paths_resolve_under_agent_dir() {
        let base = agent_dir().expect("agent_dir");
        assert_eq!(
            agent_coding_agent_receipts_path().expect("receipts path"),
            base.join("coding-agent-receipts.json")
        );
        assert_eq!(
            agent_codex_runtimes_dir().expect("codex runtimes dir"),
            base.join("runtimes").join("codex")
        );
        assert_eq!(
            agent_claude_runtimes_dir().expect("claude runtimes dir"),
            base.join("runtimes").join("claude")
        );
    }
}
