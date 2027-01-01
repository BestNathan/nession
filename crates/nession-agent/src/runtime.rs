//! The Agent runtime: one composition, every entrypoint.
//!
//! This is the **only** place the Agent's composition is expressed. The
//! `nession-agent` binary and `nession agent start --foreground` both call
//! [`run`], so a provider or subsystem added here reaches every entrypoint at
//! once.
//!
//! That property is the point of this module (#1014). Before it, `main.rs` and
//! `commands/agent.rs` each composed the Agent themselves, and they had already
//! drifted: the CLI path passed `Vec::new()` for the provider registry and `None`
//! for `connect_url` and `display_name`, so the process started by
//! `nession agent start --foreground` was a different product from
//! `nession-agent <config>` — and `install-service` delegates boot autostart to
//! that same CLI path, so the drift reached the service path too.
//!
//! What belongs here is the *runtime graph*: logging, the tmux socket, the P2P
//! server, the central-server connection, the providers, heartbeat, the session
//! watcher, address advertisement, the network watcher, resize forwarding and
//! shutdown. Callers may resolve a config — flags and environment overrides are
//! theirs to apply — but they do not re-specify the graph.

use anyhow::{Context, Result};
use nession_agy::agent::AgyAgentExtension;
use nession_agy::tools::AgyToolProvider;
use nession_claude_code::agent::ClaudeCodeAgentExtension;
use nession_claude_code::session_context::{McpHostContext, McpHostEndpoint};
use nession_claude_code::tools::ClaudeCodeToolProvider;
use nession_claude_code::workspace_trust::WorkspaceTrust;
use nession_common::extension::AgentExtension;
use nession_common::readiness::Readiness;
use nession_common::session_activity::SessionActivityProvider;
use nession_common::system;
use nession_git::GitAgentExtension;
use nession_github::{GithubAgentExtension, GithubClient};
use nession_mcp::provider::McpToolProvider;
use nession_protocol::contracts::agent::v1::AgentMetadata;
use nession_runtime::telemetry_sink::{
    install_telemetry, ws_runtime_scope_spec, TelemetrySinkGuard,
};
use nession_telemetry::{ServiceRole, ShutdownDisposition, Telemetry};
use std::sync::Arc;
use tracing::{error, info, warn};

/// Process-owned telemetry handle composed once by the Agent runtime (`#4505`).
pub struct AgentTelemetry {
    telemetry: Telemetry,
    _ws_sink: Option<TelemetrySinkGuard>,
    shutdown_deadline: std::time::Duration,
}

impl AgentTelemetry {
    /// Initialize the shared native OpenTelemetry SDK once for the Agent process.
    ///
    /// Registers `nession.ws.runtime` (`runtime`) and `nession.git.capability`
    /// (`business`). When `config.telemetry.enabled == false` (default), zero
    /// readers, background tasks, or network egress are created.
    pub fn init(config: &AgentConfig, agent_id: Option<String>) -> Result<Self> {
        let scopes = vec![
            ws_runtime_scope_spec(),
            crate::git_telemetry::git_capability_scope_spec(),
        ];
        let telemetry = config
            .telemetry
            .build(
                ServiceRole::Agent,
                env!("CARGO_PKG_VERSION"),
                agent_id,
                scopes,
            )
            .context("failed to initialize Agent telemetry SDK")?;
        let ws_sink =
            install_telemetry(&telemetry).context("failed to install Agent WS telemetry sink")?;
        Ok(Self {
            telemetry,
            _ws_sink: ws_sink,
            shutdown_deadline: config.telemetry.shutdown_deadline(),
        })
    }

    pub fn handle(&self) -> &Telemetry {
        &self.telemetry
    }

    pub fn is_enabled(&self) -> bool {
        self.telemetry.is_enabled()
    }

    /// Flush and shut down the telemetry SDK within its configured bounded deadline.
    pub async fn shutdown(self) -> ShutdownDisposition {
        let Self {
            telemetry,
            _ws_sink,
            shutdown_deadline,
        } = self;
        drop(_ws_sink);
        nession_common::logging::shutdown_telemetry(&telemetry, shutdown_deadline).await
    }
}

use crate::claude_control::AgentClaudeControl;
use crate::claude_session_context::TmuxSessionContext;
use crate::config::AgentConfig;
use crate::connection::ServerClient;
use crate::extension::ExtensionRegistry;
use crate::identity;
use crate::netdetect::build_advertised_addresses;
use crate::netwatch;
use crate::protocol::served_descriptors;
use crate::server::AgentServer;
use crate::session::activity::{
    AgyActivityProvider, AgyActivitySource, BackgroundOsc7501Observer, ClaudeActivityProvider,
    NoAgyActivitySource, Osc7501Store, OscStatusActivityProvider, ProviderAgyActivitySource,
    SessionActivityCoordinator, ShellActivityProvider,
};
use crate::session_env::AgentSessionEnvironment;
use crate::sync::heartbeat::HeartbeatLoop;
use crate::sync::session_watcher::SessionWatcher;
use crate::tmux::discovery::{DiscoveryPolicy, TmuxServerRegistry};
use crate::tmux::manager::SessionManager;

/// Start the Agent runtime and run it until a shutdown signal arrives.
///
/// `config` is a *resolved* config: the caller decides where it came from.
///
/// Returns `Err` if the runtime could not be brought up — a tmux socket that
/// cannot be prepared, an agent server that will not bind, a provider set that
/// cannot be composed. Reaching the end of the composition is what "started"
/// means.
///
/// `ready` is how a daemon parent is told the child got this far. This return
/// value cannot serve that purpose: `run` does not return until shutdown, so a
/// parent would learn "started" only when it stopped (#1016).
pub async fn run(
    config: AgentConfig,
    config_path: std::path::PathBuf,
    ready: Readiness,
) -> Result<()> {
    // The environment wins over the file for the release-selected terminal
    // width (#2487), and an invalid value fails before any subsystem starts.
    // Both entrypoints reach this function, so the rule has one owner.
    let mut config = config;
    // Failures before the runtime log writer exists have no file destination;
    // the bounded startup capture is where they remain readable (#4600).
    if let Err(error) = config.apply_env_overrides() {
        return Err(startup_failure("validate", error));
    }
    if let Err(error) = config.validate() {
        return Err(startup_failure("validate", error));
    }

    // Hard process-wide outbound ceilings for the peer-to-peer connections
    // (#4504), derived from their class limits over a bounded connection count.
    nession_runtime::outbound::ProcessAccounting::install(
        nession_runtime::outbound::ProcessLimits::for_connections(
            crate::server::outbound::P2P_CLASS_LIMITS,
            64,
        ),
    );

    // 1. Initialize logging (stdout + file)
    let _log_guard = match nession_common::logging::init_logging(
        &config.logging,
        &nession_common::paths::agent_logs_dir()?,
        nession_common::logging::LogComponent::Agent.log_prefix(),
    ) {
        Ok(guard) => guard,
        Err(error) => {
            // The log directory itself is unusable; startup capture lives
            // beside it and may fail for the same reason. Either way the
            // terminal/stderr diagnostic and this sentence survive.
            let note = nession_common::startup_log::record_or_note(
                nession_common::logging::LogComponent::Agent,
                "logging",
                &format!("{error}"),
            );
            return Err(anyhow::Error::new(error).context(note));
        }
    };

    info!("nession-agent {} starting", env!("CARGO_PKG_VERSION"));
    info!("Server URL: {}", config.server_url);
    info!("Listen address: {}", config.listen_address);

    // 2. Bind tmux to nession's own socket, before any tmux command runs.
    // Every later tmux invocation addresses this socket explicitly, so
    // nession's sessions are invisible to `tmux ls` on the default socket and
    // cannot be taken down along with the user's own tmux server. A socket that
    // cannot be prepared is fatal — falling back to the default socket is the
    // behaviour this replaces (#575).
    let tmux_socket = crate::tmux::cmd::configure(config.tmux_socket_path.as_deref())?;
    info!("tmux socket: {}", tmux_socket.display());
    info!(
        "attach a session by hand with: tmux -S {} attach -t <name>",
        tmux_socket.display()
    );

    // 3. Check tmux availability
    match crate::tmux::util::check_tmux_available().await {
        Ok(true) => info!("tmux is available"),
        Ok(false) => warn!("tmux does not appear to be available"),
        Err(e) => warn!("Could not check tmux availability: {}", e),
    }

    // 4. Start Agent WebSocket server
    let tls_option = load_tls(&config)?;
    // Resolve persistent agent identity. A non-empty configured id is an
    // explicit operator override; an absent one reuses the persisted identity,
    // or generates and persists `agent-{uuid}` on first run (#91). The
    // identity owner decides both cases, so this path and `nession agent
    // start` cannot drift (#1014, #2973).
    let identity_path = nession_common::paths::agent_identity_path()?;
    let agent_id = identity::resolve_agent_id(&config.agent_id, &identity_path)?;
    info!("Agent ID: {agent_id}");

    let agent_telemetry = AgentTelemetry::init(&config, Some(agent_id.clone()))?;
    let telemetry_summary = config.telemetry.redacted_summary();
    info!(
        telemetry_enabled = telemetry_summary.enabled,
        telemetry_endpoint = ?telemetry_summary.endpoint,
        telemetry_auth_configured = telemetry_summary.auth_configured,
        "Agent telemetry initialized"
    );

    let file_root = config
        .file_root
        .as_deref()
        .unwrap_or(&config.default_working_dir);

    // Resize forwarding lane: the P2P AgentServer publishes tmux
    // `%window-resize` events here (it starts before the central-server
    // connection exists, so it can't hold the handle directly), and the
    // forwarder spawned below drains them into the central server once a
    // live ServerClientHandle is available.
    //
    // A level, not a queue: each session's *latest* size is what the forwarder
    // is going to send, so the lane keeps one of them per session instead of
    // every intermediate one a busy pane produces (#961-D). See
    // `crate::server::resize`.
    // The durable inbound Agent Token (#3440): operator override, else the
    // token persisted beside this config file, else a generated one. Resolved
    // before the listener exists, so there is no window in which an inbound
    // connection reaches an Agent that has no verifier.
    let agent_token = crate::token::resolve_agent_token(&config_path, &config.agent_token)?;
    let p2p_auth = Arc::new(crate::p2p_auth::P2pAuth::new(agent_token.as_str()));
    // The process's one mutation lane (#1021): the peer-to-peer listener and the
    // central connection both mutate the same tmux sessions and the same file
    // sandbox, so they must queue in the same lane or ordering holds on each path
    // and not between them.
    let mutation_lane = crate::execution::mutation_scheduler();
    info!(
        inbound_auth = if p2p_auth.is_enabled() {
            "agent token"
        } else {
            "disabled (bug)"
        },
        "inbound Agent token resolved"
    );

    let (resize, mut resize_updates) = crate::server::ResizeReporter::new();
    // The Agent's durable EROFS cache (#3062): opened once for Managed
    // creation downloads. Inability to open it is not fatal for ordinary
    // Sessions, but every Managed create is refused rather than falling back.
    let server_ca_path = config
        .server_ca_path
        .as_deref()
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(std::path::Path::new);
    let erofs_cache = match config.effective_erofs_storage_dir() {
        Ok(resolved) => {
            match crate::erofs_cache::open_resolved_with_ca(&resolved, &agent_id, server_ca_path)
                .await
            {
                Ok(cache) => Some(Arc::new(cache)),
                Err(error) => {
                    tracing::warn!(
                        "EROFS cache unavailable; Managed Session creation will be refused: {error:#}"
                    );
                    None
                }
            }
        }
        Err(error) => {
            tracing::warn!(
                "EROFS cache path is unresolved; Managed Session creation will be refused: {error:#}"
            );
            None
        }
    };
    let tmux_for_client = {
        let mut mgr = SessionManager::new()
            .with_server_url(config.server_url.clone())
            .with_server_auth_token(config.auth_token.clone())
            .with_agent_id(agent_id.clone());
        // Binding state has to outlive this process: a tmux Session does, and
        // the Agent must still know a managed key's base value after a
        // restart. The canonical AgentEnvironmentBaseline is ALWAYS built with
        // explicit Agent identity/config regardless of durable dir health
        // (#4904 F05); if durable persistence is unavailable, record_path stays
        // None and Session binding mutations fail closed rather than silently
        // treating a temp dir as durable.
        let (env_state_dir_for_baseline, env_dir_ready) =
            match nession_common::paths::agent_env_bindings_dir() {
                Ok(state_dir) => match std::fs::create_dir_all(&state_dir) {
                    Ok(()) => (state_dir, true),
                    Err(e) => {
                        tracing::warn!(
                            "could not create env binding state dir {}: {e}",
                            state_dir.display()
                        );
                        (state_dir, false)
                    }
                },
                Err(e) => {
                    tracing::warn!("could not resolve env binding state dir: {e:#}");
                    (
                        std::path::PathBuf::from(".nession/agent/env-bindings"),
                        false,
                    )
                }
            };
        let baseline = Arc::new(crate::tmux::env_baseline::AgentEnvironmentBaseline::build(
            crate::tmux::env_baseline::BaselineInputs {
                agent_id: agent_id.clone(),
                config_scope: crate::tmux::env_baseline::agent_config_scope(
                    &config_path,
                    &env_state_dir_for_baseline,
                ),
                state_dir: env_state_dir_for_baseline.clone(),
                record_path: if env_dir_ready {
                    nession_common::paths::agent_env_baseline_path().ok()
                } else {
                    None
                },
                config: config.session_env.clone(),
                raw_env: std::env::vars().collect(),
            },
        ));
        baseline.log_startup_warning();
        if env_dir_ready {
            mgr = mgr.with_env_state_dir(env_state_dir_for_baseline);
        }
        mgr = mgr.with_env_baseline(baseline);
        // The effective-environment observation never reveals a value unless
        // the operator named that exact key here (#4711).
        mgr = mgr.with_env_value_allowlist(config.session_env.value_allowlist.clone());
        mgr.with_memory_threshold(Some(config.memory_threshold_percent));
        // Sandbox host configuration and the execution reaper (#2681), plus
        // ONE shared Agent-owned EROFS MountManager injected into both
        // SandboxRuntime (and its OverlayMountManager) and the unified
        // Agent-wide physical image mount pool / Session virtual mount manager (#4887, #4930).
        let agent_root_dir = nession_common::paths::agent_dir()
            .unwrap_or_else(|_| std::path::PathBuf::from(".nession/agent"));
        let sandbox_state_dir = config
            .sandbox
            .state_dir
            .clone()
            .unwrap_or_else(|| agent_root_dir.join("sandbox"));
        let mount_paths = crate::mount_store::AgentMountPaths::from_agent_dir(
            agent_root_dir,
            Some(sandbox_state_dir),
        );
        #[cfg(target_os = "linux")]
        let shared_mount_manager = {
            let mount_settings = nession_erofs::mount::default_settings();
            crate::erofs_readiness::log_startup_readiness(&mount_settings);
            let image_root = config
                .effective_erofs_storage_dir()
                .ok()
                .and_then(|resolved| {
                    crate::erofs_cache::identity_root(&resolved.path, &agent_id).ok()
                });
            crate::session_image_mounts::open_shared_mount_manager_with_paths(
                &mount_paths,
                &agent_id,
                image_root.as_deref(),
                &mount_settings.erofsfuse,
                &mount_settings.fusermount,
                erofs_cache.clone(),
            )
        };
        #[cfg(not(target_os = "linux"))]
        crate::erofs_readiness::log_startup_readiness();
        #[cfg(target_os = "linux")]
        let sandbox = crate::sandbox_runtime::SandboxRuntime::from_config_with_mount_manager(
            &config,
            &agent_id,
            erofs_cache.clone(),
            shared_mount_manager.clone(),
        );
        #[cfg(not(target_os = "linux"))]
        let sandbox = crate::sandbox_runtime::SandboxRuntime::from_config(
            &config,
            &agent_id,
            erofs_cache.clone(),
        );
        #[cfg(target_os = "linux")]
        let image_mounts = crate::session_image_mounts::SessionImageMountManager::new_with_paths(
            mount_paths,
            agent_id.clone(),
            erofs_cache.clone(),
            shared_mount_manager,
            true,
        );
        #[cfg(not(target_os = "linux"))]
        let image_mounts = crate::session_image_mounts::SessionImageMountManager::new_with_paths(
            mount_paths,
            agent_id.clone(),
            erofs_cache.clone(),
            true,
        );
        image_mounts.configure_erofs_registry(
            config.erofs.registry.clone(),
            config
                .server_ca_path
                .as_deref()
                .map(std::path::PathBuf::from),
            sandbox.source_fetcher(),
        );
        mgr = mgr
            .with_sandbox(Arc::clone(&sandbox))
            .with_image_mounts(Arc::clone(&image_mounts));
        // Agent-owned reusable Workspaces (#3407). The registry lives under
        // the Agent's durable data directory; if that directory is
        // unavailable, the API reports unavailable rather than falling back
        // to an ephemeral location.
        match nession_common::paths::agent_dir() {
            Ok(agent_dir) => {
                // Deletion guards consult the observed Overlay/consumer state,
                // not only a volatile process-local lease count (#3582).
                let use_guard: std::sync::Arc<dyn crate::workspace_manager::WorkspaceUseGuard> =
                    crate::sandbox_runtime::SandboxWorkspaceUse::new(Arc::clone(&sandbox));
                match crate::workspace_manager::WorkspaceManager::open_with_guard(
                    agent_dir.join("workspaces"),
                    Some(use_guard),
                ) {
                    Ok(manager) => {
                        mgr = mgr.with_workspaces(Arc::new(manager));
                    }
                    Err(error) => {
                        tracing::warn!(
                            "Agent Workspace registry unavailable; the inventory API is disabled: {error:#}"
                        );
                    }
                }
            }
            Err(error) => {
                tracing::warn!(
                    "Agent Workspace registry path is unresolved; the inventory API is disabled: {error:#}"
                );
            }
        }
        Arc::new(mgr)
    };

    // Reconcile Session Image Mount receipts BEFORE Sandbox orphan reclamation
    // so live manual/capability consumers are adopted and protected (#4887).
    if let Some(image_mounts) = tmux_for_client.image_mounts() {
        if let Ok(sessions) = tmux_for_client.list_sessions().await {
            let mut live_map = std::collections::HashMap::new();
            for s in sessions {
                if let Ok(inst) = tmux_for_client.session_instance_id(&s.name).await {
                    live_map.insert(s.name, inst);
                }
            }
            let _protected = image_mounts.reconcile_live_sessions(&live_map);
        }
    }

    // Reconcile Sandbox records left by a previous Agent process against the
    // tmux Sessions that actually exist. A failed listing is not "no
    // Sessions"; the pass is skipped and the records stay for the next start.
    if let Some(sandbox) = tmux_for_client.sandbox_runtime() {
        match tmux_for_client.tmux_dep().ops().list_panes().await {
            Ok(panes) => {
                let live: Vec<nession_sandbox::LivePane> = panes
                    .into_iter()
                    .map(|pane| nession_sandbox::LivePane {
                        session_name: pane.session_name,
                        pane_id: pane.pane_id,
                    })
                    .collect();
                if let Err(error) = sandbox.reconcile(&live) {
                    tracing::warn!("Sandbox reconciliation failed: {error:#}");
                }
            }
            Err(error) => tracing::warn!(
                "skipping Sandbox reconciliation because tmux did not answer: {error:#}"
            ),
        }
    }

    // Repair generated zsh adapter artifacts left by a pre-#4605 Agent. The
    // pass is idempotent, touches only recorded zsh Sessions that still exist,
    // and writes nothing for a converged adapter. A tmux that cannot answer
    // skips the pass instead of guessing which Sessions are live.
    let repaired_adapters = tmux_for_client.env().repair_recorded_zsh_adapters().await;
    if repaired_adapters > 0 {
        info!("repaired {repaired_adapters} generated zsh Session adapter(s)");
    }

    // One metadata store for the process: the P2P listener and the central
    // connection are two entrypoints into the same Session-owned state (#2789).
    let session_metadata = Arc::new(crate::session::metadata::SessionMetadataStore::new(
        Arc::clone(&tmux_for_client),
    ));

    // 6b. The read-only server registry (#4601) is shared by the discovery
    // loop and the watcher's per-server inventory. It is constructed only
    // when discovery is enabled; a disabled or invalid policy leaves the
    // watcher primary-only. This registry never starts, heals or mutates a
    // server.
    #[cfg(unix)]
    let discovery_registry = if config.tmux.discovery.enabled {
        match TmuxServerRegistry::new(DiscoveryPolicy::from_config(
            &config.tmux.discovery,
            Some(tmux_socket.clone()),
        )) {
            Ok(registry) => {
                if let Ok(dir) = nession_common::paths::ensure_runtime_dir() {
                    registry.set_snapshot_path(dir.join("tmux-servers.json"));
                }
                Some(Arc::new(registry))
            }
            Err(error) => {
                warn!("tmux server discovery is disabled: {error}");
                None
            }
        }
    } else {
        None
    };

    // #5238 / #5416: allocate extension-owned durable data roots once at Agent
    // composition (`$NESSION_HOME/agent/plugins/<identity>/`) and construct
    // one shared `AgyAgentExtension` instance for `ExtensionRegistry`,
    // `AgyToolProvider`, and the common Coding Agent `AgyProvider` (never
    // duplicate AGY instances).
    let mut ext_data_allocator = nession_common::paths::ExtensionDataRootAllocator::for_agent()
        .context("resolve durable Agent extension plugins root")?;
    let agy_ext_context = ext_data_allocator
        .allocate("agy")
        .context("allocate durable data root for AGY extension")?;
    let agy_extension = Arc::new(AgyAgentExtension::with_extension_context(
        Arc::new(crate::agy_session_context::TmuxAgySessionContext::new(
            Arc::clone(&tmux_for_client),
        )),
        agy_ext_context,
    ));

    // Shared durable Session Event outbox + producer (#5581, #5658) reused by
    // CodingAgentEndpoint, ClaudeSessionHost (binding/execution/attention events),
    // and ServerClient (lifecycle + WS drain).
    let shared_event_outbox = match nession_common::paths::ensure_runtime_dir() {
        Ok(dir) => {
            use sha2::{Digest, Sha256};
            let mut hasher = Sha256::new();
            hasher.update(agent_id.as_bytes());
            let digest = hasher.finalize();
            let mut suffix = String::with_capacity(16);
            for byte in digest.iter().take(8) {
                use std::fmt::Write as _;
                let _ = write!(suffix, "{byte:02x}");
            }
            let outbox_path = dir.join(format!("session-events-outbox-{suffix}.json"));
            crate::session::events::SessionEventOutbox::open_durable(agent_id.clone(), outbox_path)
        }
        Err(error) => {
            warn!("Session Event outbox is running in-memory (runtime dir unavailable): {error}");
            crate::session::events::SessionEventOutbox::in_memory(agent_id.clone())
        }
    };
    let shared_event_producer = Arc::new(crate::session::events::SessionEventProducer::new(
        Arc::clone(&shared_event_outbox),
    ));
    // Shared native OSC 7501 store + immediate watcher wakeup (#5807).
    let activity_wakeup = Arc::new(tokio::sync::Notify::new());
    let osc7501_store = Arc::new(
        Osc7501Store::new()
            .with_event_producer(Arc::clone(&shared_event_producer))
            .with_activity_wakeup(Arc::clone(&activity_wakeup)),
    );
    // One Claude Activity adapter instance (#4664 D6, #5695 SC-06): shared by
    // ClaudeSessionHost, MCP tools, the coordinator, and the Claude session context.
    let claude_activity = Arc::new(ClaudeActivityProvider::new(
        &agent_id,
        Arc::clone(&tmux_for_client),
    ));
    claude_activity.attach_osc7501(Arc::clone(&osc7501_store));
    // One canonical ClaudeCodeAgentExtension read owner shared by legacy
    // `nession_claude_*` MCP read/control routes and `ClaudePtyDriver`'s
    // post-write transcript readback verifier (zero duplicate state engine).
    let claude_context = Arc::new(
        TmuxSessionContext::new(Arc::clone(&tmux_for_client))
            .with_claude_activity(Arc::clone(&claude_activity)),
    );
    let claude_reader = Arc::new(ClaudeCodeAgentExtension::new(Arc::clone(&claude_context)
        as Arc<dyn nession_claude_code::session_context::SessionContext>));
    struct CodingAgentComposition {
        providers: Vec<Arc<dyn nession_coding_agent::Provider>>,
        history_scopes: Arc<dyn nession_coding_agent::HistoryScopeResolver>,
        claude_provider: Option<Arc<nession_claude_code::provider::ClaudeProvider>>,
        agy_provider: Option<Arc<dyn nession_coding_agent::Provider>>,
        agy_host: Option<Arc<crate::agy_session_host::AgySessionHost>>,
    }
    let agy_plugin_ready = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let claude_plugin_ready = Arc::new(std::sync::atomic::AtomicBool::new(false));
    #[cfg(unix)]
    let coding_agent_composition = {
        let (codex_provider, codex_scopes) = crate::codex_session_host::integration(
            Arc::clone(&tmux_for_client),
            config.codex_version.clone(),
            Some(Arc::clone(&shared_event_producer)),
        );
        let cleaned = codex_provider.cleanup_stale_runtimes().await;
        if cleaned > 0 {
            info!("cleaned {cleaned} stale Codex runtime record/socket(s)");
        }
        let (agy_provider, agy_scopes, agy_host_handle) =
            crate::agy_session_host::integration_with_handles(
                Arc::clone(&tmux_for_client),
                Arc::clone(&agy_extension),
                Some(Arc::clone(&shared_event_producer)),
                Arc::clone(&agy_plugin_ready),
            );
        let (claude_provider, claude_scopes) =
            crate::claude_session_host::integration_with_plugin_state(
                Arc::clone(&tmux_for_client),
                Some(Arc::clone(&shared_event_producer)),
                Some(Arc::clone(&claude_activity)),
                Arc::clone(&claude_plugin_ready),
            );
        let routed_scopes = Arc::new(crate::coding_agent::RoutedHistoryScopeResolver::new([
            ("codex".to_string(), codex_scopes),
            (
                nession_agy::provider::AGY_PROVIDER_ID.to_string(),
                agy_scopes,
            ),
            (
                nession_claude_code::provider::CLAUDE_PROVIDER_ID.to_string(),
                claude_scopes,
            ),
        ]));
        let claude_handle = Arc::clone(&claude_provider);
        let agy_provider_handle = Arc::clone(&agy_provider);
        CodingAgentComposition {
            providers: vec![
                codex_provider as Arc<dyn nession_coding_agent::Provider>,
                agy_provider,
                claude_provider as Arc<dyn nession_coding_agent::Provider>,
            ],
            history_scopes: routed_scopes,
            claude_provider: Some(claude_handle),
            agy_provider: Some(agy_provider_handle),
            agy_host: Some(agy_host_handle),
        }
    };
    #[cfg(not(unix))]
    let coding_agent_composition = CodingAgentComposition {
        providers: Vec::new(),
        history_scopes: Arc::new(crate::coding_agent::NoPersistentHistory),
        claude_provider: None,
        agy_provider: None,
        agy_host: None,
    };
    let CodingAgentComposition {
        providers: coding_agent_providers,
        history_scopes,
        claude_provider: claude_provider_handle,
        agy_provider: agy_provider_handle,
        agy_host: agy_host_handle,
    } = coding_agent_composition;
    let agy_activity_source: Arc<dyn AgyActivitySource> = match agy_provider_handle {
        Some(provider) => Arc::new(ProviderAgyActivitySource::new(provider)),
        None => Arc::new(NoAgyActivitySource),
    };
    let agy_activity = Arc::new(AgyActivityProvider::new(
        &agent_id,
        Arc::clone(&tmux_for_client),
        agy_activity_source,
        Arc::clone(&osc7501_store),
    ));
    let coding_agent_receipts = match nession_common::paths::agent_coding_agent_receipts_path() {
        Ok(path) => match nession_coding_agent::ReceiptStore::open_file(&path) {
            Ok(store) => Arc::new(store),
            Err(error) => {
                warn!(
                    path = %path.display(),
                    error = %error,
                    "Coding Agent ReceiptStore is running in-memory (durable open failed)"
                );
                Arc::new(nession_coding_agent::ReceiptStore::in_memory())
            }
        },
        Err(error) => {
            warn!(
                "Coding Agent ReceiptStore is running in-memory (agent dir unavailable): {error}"
            );
            Arc::new(nession_coding_agent::ReceiptStore::in_memory())
        }
    };
    let trust_registry = Arc::new(crate::workspace_trust::WorkspaceTrustRegistry::production());
    let coding_agent = Arc::new(
        crate::coding_agent::CodingAgentEndpoint::new_with_receipt_store(
            &agent_id,
            Arc::clone(&tmux_for_client),
            Arc::clone(&mutation_lane),
            coding_agent_providers,
            history_scopes,
            coding_agent_receipts,
        )?
        .with_event_producer(Arc::clone(&shared_event_producer))
        .with_trust_registry(Arc::clone(&trust_registry)),
    );
    let coding_agent_observer = crate::coding_agent_observer::CodingAgentObserver::new(
        &agent_id,
        Arc::clone(&tmux_for_client),
        Arc::clone(coding_agent.service()),
        Arc::clone(&shared_event_producer),
    );
    coding_agent_observer.attach_osc7501(Arc::clone(&osc7501_store));
    let session_executor_adapter = Arc::new(
        crate::timer::session_executor::LiveSessionRuntimeAdapter::new(
            Arc::clone(&tmux_for_client),
            Arc::clone(&coding_agent),
            Arc::clone(&shared_event_outbox),
        )
        .with_session_metadata(Arc::clone(&session_metadata))
        .with_terminal_cols(config.terminal_cols),
    );
    let mut executor_builder = crate::timer::executor::ExecutorRegistryBuilder::new();
    executor_builder
        .register(Arc::new(
            crate::timer::executors_v2::WorkerExecutionHandler::new(Arc::clone(
                &session_executor_adapter,
            )
                as Arc<dyn crate::timer::session_executor::SessionRuntimeAdapter>),
        ))
        .context("register worker_execution v1 Timer Executor")?;
    executor_builder
        .register(Arc::new(
            crate::timer::executors_v2::SessionSubmitExecutionHandler::new(Arc::clone(
                &session_executor_adapter,
            )
                as Arc<dyn crate::timer::session_executor::SessionRuntimeAdapter>),
        ))
        .context("register session_submit_execution v1 Timer Executor")?;
    executor_builder
        .register(Arc::new(
            crate::timer::session_executor::SessionExecutor::new(session_executor_adapter),
        ))
        .context("register legacy session v1 Timer Executor")?;
    let shared_executors = Arc::new(executor_builder.build());
    let (shared_timer_store, shared_timer_run_manager) =
        match nession_common::paths::ensure_runtime_dir() {
            Ok(dir) => {
                use sha2::{Digest, Sha256};
                let mut hasher = Sha256::new();
                hasher.update(agent_id.as_bytes());
                let digest = hasher.finalize();
                let mut suffix = String::with_capacity(16);
                for byte in digest.iter().take(8) {
                    use std::fmt::Write as _;
                    let _ = write!(suffix, "{byte:02x}");
                }
                let timer_path = dir.join(format!("timers-state-{suffix}.json"));
                let trigger_dir = dir.join(format!("timer-triggers-{suffix}"));
                let journal_path = dir.join(format!("timer-journal-{suffix}.json"));
                let log_dir = dir.join(format!("timer-logs-{suffix}"));
                let dispatcher_bin = std::env::current_exe()
                    .unwrap_or_else(|_| std::path::PathBuf::from("nession-agent"));
                let scheduler = Arc::new(
                    crate::timer::scheduler::SchedulerRegistry::discover_default(
                        agent_id.clone(),
                        trigger_dir.clone(),
                        dispatcher_bin,
                        None,
                    ),
                );
                let store = Arc::new(crate::timer::AgentTimerStore::open_with_scheduler(
                    timer_path, scheduler,
                ));
                let checker = Arc::new(crate::timer::run_manager::LiveSessionInstanceChecker::new(
                    Arc::clone(&tmux_for_client),
                ));
                let mgr = Arc::new(crate::timer::run_manager::TimerRunManager::open(
                    agent_id.clone(),
                    Arc::clone(&store),
                    Arc::clone(&shared_executors),
                    checker,
                    Some(crate::timer::trigger::DurableTriggerQueue::new(trigger_dir)),
                    Some(journal_path),
                    Some(log_dir),
                ));
                let recovered = mgr.recover_after_restart(chrono::Utc::now().timestamp_millis());
                if !recovered.is_empty() {
                    warn!(
                    "Recovered {} interrupted Timer runs after restart (in-flight marked unknown)",
                    recovered.len()
                );
                }
                (store, mgr)
            }
            Err(error) => {
                warn!("Agent Timer store is running in-memory (runtime dir unavailable): {error}");
                let store = Arc::new(crate::timer::AgentTimerStore::in_memory());
                let mgr = Arc::new(crate::timer::run_manager::TimerRunManager::in_memory(
                    agent_id.clone(),
                    Arc::clone(&store),
                    Arc::clone(&shared_executors),
                ));
                (store, mgr)
            }
        };
    {
        let drain_store = Arc::clone(&shared_timer_store);
        let drain_mgr = Arc::clone(&shared_timer_run_manager);
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(std::time::Duration::from_secs(2));
            loop {
                ticker.tick().await;
                let now_ms = chrono::Utc::now().timestamp_millis();
                // 1. Fire internal fallback triggers when active (#5771 SC-07).
                let _ = drain_store.scheduler().fire_internal_due(now_ms);
                // 2. Drain durable trigger queue (and clean up consumed Once plists).
                let _ = drain_mgr.drain_trigger_queue(now_ms).await;
                // 3. Enforce full-lifecycle timeouts, observe active #5581 runs,
                //    and FIFO-dequeue Queue runs (#5771 SC-05, SC-06, SC-07).
                drain_mgr.tick_lifecycle(now_ms).await;
            }
        });
    }

    let mut agent_server = AgentServer::new(
        &config.listen_address,
        &agent_id,
        tls_option,
        config.default_working_dir.clone(),
        file_root,
        config.attach_mode.clone(),
        crate::server::websocket::AgentServerContext {
            resize,
            auth: Arc::clone(&p2p_auth),
            // Built here, once, because this is where the resources its keys
            // name are built — one tmux server, one file sandbox — and handed
            // to *both* mutating paths below (#1021).
            mutations: Arc::clone(&mutation_lane),
            tmux: Arc::clone(&tmux_for_client),
            session_metadata: Arc::clone(&session_metadata),
            terminal_cols: config.terminal_cols,
            // The P2P listener's default pre-authentication budget (#2653):
            // bounded pending handshakes plus a finite deadline, owned by the
            // listener rather than tunable from the config for now.
            handshake_policy: Default::default(),
            // The verified server registry (#4601) is built once and shared
            // by the P2P attach resolver, the watcher and the discovery loop.
            #[cfg(unix)]
            discovery: discovery_registry.clone(),
        },
    )
    .context("failed to create agent server")?
    .with_coding_agent(Arc::clone(&coding_agent));
    // #4073 / #5787: single provider-neutral WorkspaceTrustRegistry shared by
    // the post-create hook (both P2P and Server-relayed creates) and
    // CodingAgentEndpoint's fail-closed enter re-check.
    let session_created: crate::session_created::SharedSessionCreatedHook =
        Arc::new(crate::workspace_trust::WorkspaceTrustSessionHook::new(
            Arc::clone(&tmux_for_client),
            Arc::clone(&trust_registry),
        ));
    agent_server = agent_server.with_session_created_hook(Arc::clone(&session_created));

    #[cfg(unix)]
    let chrome_manager = {
        let chrome_context = ext_data_allocator
            .allocate("chrome")
            .context("allocate durable data root for Chrome extension")?;
        nession_chrome::manager::ChromeManager::open(
            agent_id.clone(),
            chrome_context,
            config.chrome.executable.as_deref(),
        )
        .await
        .map_err(|err| {
            if err.kind() == std::io::ErrorKind::WouldBlock {
                anyhow::Error::new(err).context(
                    "open durable Chrome registry: lock is already held by another nession-agent \
                     process sharing this data root; single-PVC Kubernetes deployments must use \
                     strategy.type=Recreate so the previous pod exits before replacement startup (#5519)",
                )
            } else {
                anyhow::Error::new(err).context("open durable Chrome registry")
            }
        })?
    };
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let chrome_endpoint = {
        use nession_chrome_bridge::endpoint::{socket_path, Endpoint};
        let endpoint = match socket_path() {
            Ok(path) => {
                Endpoint::start(
                    &path,
                    Arc::clone(&chrome_manager),
                    config.display_name.as_deref(),
                )
                .await
            }
            Err(error) => Err(error),
        };
        match endpoint {
            Ok(endpoint) => Some(endpoint),
            Err(_) => {
                warn!("Chrome Native Messaging endpoint unavailable");
                None
            }
        }
    };
    #[cfg(unix)]
    let chrome_reaper = chrome_manager.start_reaper();
    #[cfg(unix)]
    let chrome_extension = Some(Box::new(nession_chrome::agent::ChromeExtension(Arc::clone(
        &chrome_manager,
    ))) as Box<dyn AgentExtension>);
    #[cfg(not(unix))]
    let chrome_extension = None;

    // Mount MCP on the P2P listener when `[mcp] enabled = true` (#565). A
    // fail-closed configuration error stops the start here, before `ready`.
    let mut tool_providers = compose_mcp_tool_providers_with_claude_reader(
        &agent_id,
        Arc::clone(&tmux_for_client),
        Arc::clone(&claude_context),
        Arc::clone(&claude_reader),
        Arc::clone(&agy_extension),
    );
    tool_providers.push(Arc::new(nession_coding_agent::tools::CodingAgentTools(
        coding_agent.clone(),
    )));
    #[cfg(unix)]
    tool_providers.push(Arc::new(nession_chrome::tools::ChromeTools(Arc::clone(
        &chrome_manager,
    ))));
    agent_server
        .mount_mcp(&config, agent_token.as_str(), tool_providers)
        .context("failed to mount the MCP endpoint")?;
    // Mount the opt-in read-only OCI Registry on the P2P listener when
    // `[registry] enabled = true` (#4090). It is backed by the same verified
    // cache the Managed creation path uses and honours the Agent's own inbound
    // token. Without a cache the capability is refused rather than exposing an
    // empty or private CAS; the projection starts empty so nothing is advertised
    // until the preparation path registers an authorized tag.
    if config.registry.enabled {
        match erofs_cache.clone() {
            Some(cache) => {
                let registry =
                    crate::registry::build_read_only_registry(cache, Arc::clone(&p2p_auth))
                        .context("failed to mount the Agent read-only OCI Registry")?;
                agent_server.mount_registry(Arc::new(registry));
            }
            None => {
                tracing::warn!(
                    "Agent Registry enabled but no EROFS cache is available; \
                     the read-only /v2/ endpoint is not mounted"
                );
            }
        }
    }
    // The composed contribution catalog and the context its handlers receive
    // (#3778). The central connection advertises the manifest on registration
    // and executes Server-relayed contributed calls through the same catalog
    // and owner state as the embedded endpoint.
    let mcp_tools = match (agent_server.mcp_catalog(), agent_server.mcp_tool_context()) {
        (Some(catalog), Some(context)) => Some((catalog, context)),
        _ => None,
    };
    // #4860: the central connection reuses the listener's Session runtime, so a
    // Server-relayed MCP capture/input sees the same attachments and
    // ControlLease as a direct peer. `start` consumes the listener, so take the
    // handles before it.
    let (session_registry, session_service) = agent_server.session_runtime();
    let session_registry_for_watcher = Arc::clone(&session_registry);
    // Tap raw per-Pane PTY output from attached Sessions into the shared
    // OSC 7501 store without altering forwarded terminal bytes (#5807).
    {
        let tap_store = Arc::clone(&osc7501_store);
        let tap_tmux = Arc::clone(&tmux_for_client);
        let tap_instances: Arc<std::sync::Mutex<std::collections::HashMap<String, String>>> =
            Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
        let store_for_cb = Arc::clone(&tap_store);
        session_service.set_pane_output_tap(Arc::new(move |session_name, pane_id, bytes| {
            if let Some((inst, _)) = store_for_cb.active_pane_identity(session_name) {
                let _ = store_for_cb.feed_bytes(
                    session_name,
                    &inst,
                    pane_id,
                    bytes,
                    std::time::SystemTime::now(),
                );
                return;
            }
            if let Some(inst) = tap_instances
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(session_name)
                .cloned()
            {
                let _ = store_for_cb.feed_bytes(
                    session_name,
                    &inst,
                    pane_id,
                    bytes,
                    std::time::SystemTime::now(),
                );
                return;
            }
            let tmux = Arc::clone(&tap_tmux);
            let cache = Arc::clone(&tap_instances);
            let store = Arc::clone(&store_for_cb);
            let name = session_name.to_string();
            let pane = pane_id.to_string();
            let chunk = bytes.to_vec();
            tokio::spawn(async move {
                if let Ok(inst) = tmux.session_instance_id(&name).await {
                    {
                        let mut map = cache
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        if map.len() >= 512 && !map.contains_key(&name) {
                            map.clear();
                        }
                        map.insert(name.clone(), inst.clone());
                    }
                    let _ =
                        store.feed_bytes(&name, &inst, &pane, &chunk, std::time::SystemTime::now());
                }
            });
        }));
    }
    let background_osc_observer = Arc::new(BackgroundOsc7501Observer::new(
        Arc::clone(&tmux_for_client),
        Arc::clone(&osc7501_store),
    ));
    session_service.set_background_osc_handoff(
        Arc::clone(&background_osc_observer),
        Arc::clone(&osc7501_store),
    );
    // Wire the first-class opt-in `ClaudePtyDriver` onto the exact same
    // `ClaudeProvider` and canonical `ClaudeCodeAgentExtension` reader (#5695 SC-06).
    // Attaching it never enables silent RPC-to-PTY fallback on `Provider::submit`.
    #[cfg(unix)]
    if let Some(claude_provider) = claude_provider_handle.as_ref() {
        let pty_transport = Arc::new(crate::coding_agent_pty::ScopedPtyTransport::new(
            Arc::clone(&tmux_for_client),
            Arc::clone(&session_service),
            Arc::clone(&session_registry),
            Arc::new(|exe| nession_claude_code::process::is_claude_cli_process(exe, exe)),
        ));
        let readback = Arc::new(
            nession_claude_code::pty::ClaudeTranscriptReadbackVerifier::new(claude_reader),
        );
        match nession_claude_code::pty::ClaudePtyDriver::new(
            pty_transport,
            Some(readback),
            nession_coding_agent::RuntimeControlTransport::ObservedPty,
        ) {
            Ok(driver) => {
                let _ = claude_provider.attach_pty_driver(Arc::new(driver));
            }
            Err(error) => {
                warn!(
                    ?error,
                    "ClaudePtyDriver unavailable; stream-json remains active"
                );
            }
        }
    }
    #[cfg(unix)]
    if let Some(agy_host) = agy_host_handle.as_ref() {
        let pty_transport = Arc::new(crate::coding_agent_pty::ScopedPtyTransport::new(
            Arc::clone(&tmux_for_client),
            Arc::clone(&session_service),
            Arc::clone(&session_registry),
            Arc::new(nession_agy::process::is_agy_command),
        ));
        agy_host.attach_pty_transport(pty_transport);
    }
    #[cfg(not(unix))]
    let _ = (claude_provider_handle, claude_reader, agy_host_handle);
    // #4869: the central connection shares the listener's one filesystem view;
    // `start` consumes the listener, so take the handle first.
    let shared_file_ops = agent_server.file_ops();
    let (server_handle, listen_addr) = agent_server
        .start()
        .await
        .context("failed to start agent server")?;
    info!("Agent WebSocket server started on {}", listen_addr);

    // 5. Connect to central server
    let hostname = system::get_hostname();
    // Use advertise_address (IP) if configured, otherwise auto-detect
    let ip_address = config
        .advertise_address
        .clone()
        .unwrap_or_else(get_ip_address);
    let port = extract_port(&config.listen_address);

    // Assemble the full advertised-address list: auto-detected NICs (unless
    // disabled) + config-declared endpoints, finalised (deduped, ordered,
    // capped). Sent alongside the legacy ip/port/connect_url fields.
    let addresses = build_advertised_addresses(&config, port);
    info!(
        "Advertising {} P2P address(es): {}",
        addresses.len(),
        addresses
            .iter()
            .map(|a| a.url.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    );

    let tmux_version = crate::tmux::util::tmux_version().await;
    let os_version = format!("{} {}", std::env::consts::OS, std::env::consts::ARCH);
    let platform = nession_erofs::oci::descriptor::Platform::for_consumer(
        std::env::consts::OS,
        std::env::consts::ARCH,
        None,
    );

    let metadata = AgentMetadata {
        tmux_version,
        os_version,
        nession_version: env!("CARGO_PKG_VERSION").to_string(),
        image_tag: option_env!("IMAGE_TAG").unwrap_or("dev").to_string(),
        architecture: platform.architecture,
        os: platform.os,
        variant: platform.variant,
    };

    // Before any session can exist, and before the server connection, so a
    // standalone agent installs it too.
    let (claude_ok, claude_detail) = install_claude_integration().await;
    claude_plugin_ready.store(claude_ok, std::sync::atomic::Ordering::Release);
    crate::coding_agent_observer::note_plugin_install_outcome(
        &coding_agent_observer,
        "claude",
        claude_ok,
        &claude_detail,
    );
    let (agy_ok, agy_detail) = install_agy_integration().await;
    agy_plugin_ready.store(agy_ok, std::sync::atomic::Ordering::Release);
    crate::coding_agent_observer::note_plugin_install_outcome(
        &coding_agent_observer,
        "agy",
        agy_ok,
        &agy_detail,
    );
    let coding_agent_observer_handle = coding_agent_observer.start(
        crate::coding_agent_observer::DEFAULT_PERIODIC_RECONCILE_INTERVAL,
        crate::coding_agent_observer::DEFAULT_HOOK_STAT_INTERVAL,
    );
    coding_agent.attach_observer(coding_agent_observer_handle.clone());
    // Run bulk existing-session observation env backfill in the background so
    // readiness and central Server registration never block on 100+ Sessions.
    let tmux_for_obs_upgrade = Arc::clone(&tmux_for_client);
    let observer_for_obs_upgrade = coding_agent_observer_handle.clone();
    tokio::spawn(async move {
        let upgraded_sessions = tmux_for_obs_upgrade
            .ensure_observation_env_for_existing_sessions()
            .await;
        if upgraded_sessions > 0 {
            info!(
                upgraded_sessions,
                "installed missing observation env vars on existing primary Sessions (non-disruptive)"
            );
            observer_for_obs_upgrade.notify_reconcile_all("startup_observation_env_backfill");
        }
    });

    // Compose the Agent's extension registry once for BOTH standalone P2P and
    // Server-connected modes (#5238) and attach it to `SessionManager` so
    // every newly created Session resolves declarative extension ENV defaults
    // through the single #4800 assembler.
    let ext_registry = compose_providers_with_agy(
        &agent_id,
        Arc::clone(&tmux_for_client),
        claude_mcp_host(&config, listen_addr),
        Arc::clone(&claude_activity),
        &config.git,
        Some(coding_agent),
        Arc::clone(&agy_extension),
        Some(agent_telemetry.handle()),
        chrome_extension,
    )?;
    tmux_for_client.attach_extension_registry(Arc::clone(&ext_registry));

    // Compose the Agent-owned Memory Runtime host (#5893). Default-quiet when
    // `config.memory.enabled == false`: zero SQLite opens, zero scans, zero
    // background tasks, and zero egress.
    let memory_runtime = Arc::new(crate::memory_runtime::MemoryRuntime::from_agent_config(
        &config.memory,
        agent_id.clone(),
        crate::memory_runtime::MemoryRuntimePaths::from_nession_home_or_fallback(),
    ));
    let memory_scheduler_shutdown = memory_runtime.start_background_scheduler();

    // Skip server connection if server_url is empty (standalone mode).
    // The supervisor reconnects on its own, so we capture the handle and the
    // server-advertised heartbeat interval (falling back to the local config).
    let (client_handle, heartbeat_interval_secs, activity) = if config.server_url.trim().is_empty()
    {
        info!("No server_url configured — running in standalone mode");
        // Serving: the P2P socket is bound and the tmux socket is pinned.
        ready.announce();
        (None, config.heartbeat_interval_secs, None)
    } else {
        // Activity providers come from the same composition that serves
        // the protocol routes (#3800), so a capability cannot contribute
        // observations without being part of this Agent's provider set.
        let activity = SessionActivityCoordinator::new(
            agent_id.clone(),
            compose_activity_providers(
                &ext_registry,
                claude_activity,
                agy_activity,
                Arc::clone(&osc7501_store),
            ),
        )
        .context("cannot compose this agent's Session Activity providers")?;

        // Serving: the socket is bound and the provider set composed. Announced
        // *before* the central-server connection on purpose — that one is
        // allowed to fail, and a parent that waited for it would report a
        // healthy agent as a failed start.
        ready.announce();

        let server_client = ServerClient::new(
            &config.server_url,
            &config.auth_token,
            &agent_id,
            &hostname,
            &ip_address,
            port,
            config.connect_url.clone(),
            addresses,
            config.display_name.clone(),
            metadata,
            Arc::clone(&tmux_for_client),
            config.default_working_dir.clone(),
            Some(ext_registry),
            agent_token.clone(),
            Arc::clone(&mutation_lane),
        )
        .with_session_metadata(session_metadata)
        .with_session_runtime(session_registry, session_service)
        .with_session_created_hook(session_created)
        // #4869: one filesystem view, shared with the P2P listener, so the
        // Server can relay bounded directory navigation to this Agent.
        .with_file_ops(shared_file_ops)
        .with_event_outbox(shared_event_outbox)
        .with_timer_store(shared_timer_store)
        .with_timer_run_manager(shared_timer_run_manager)
        .with_agy_extension(Arc::clone(&agy_extension))
        .with_telemetry_controller(Arc::new({
            let agent_dir = nession_common::paths::agent_dir().ok();
            crate::telemetry_controller::AgentTelemetryController::new(
                agent_id.clone(),
                agent_telemetry.handle().clone(),
                vec![
                    ws_runtime_scope_spec(),
                    crate::git_telemetry::git_capability_scope_spec(),
                ],
                agent_dir.as_ref().map(|d| d.join("telemetry-policy.json")),
                agent_dir.as_ref().map(|d| d.join("telemetry-spool.db")),
            )
        }))
        .with_memory_runtime(Arc::clone(&memory_runtime));
        // A cooperative handoff ingress presents a private-CA certificate;
        // `AgentConfig::validate` already refused an unusable bundle before
        // readiness, so this only builds the connector the connection uses.
        let server_client = match config
            .server_ca_path
            .as_deref()
            .map(str::trim)
            .filter(|path| !path.is_empty())
        {
            Some(path) => server_client
                .with_server_ca(path)
                .context("load the Agent's Server CA bundle")?,
            None => server_client,
        };
        #[cfg(unix)]
        let server_client = match &discovery_registry {
            Some(registry) => server_client.with_discovery(Arc::clone(registry)),
            None => server_client,
        };
        let server_client = match mcp_tools {
            Some((catalog, context)) => server_client.with_mcp_tools(catalog, context),
            None => server_client,
        };

        // Attempt to connect with a timeout so the agent can still serve
        // local clients even if the central server is unreachable. The
        // supervisor keeps retrying in the background regardless.
        tokio::select! {
            result = server_client.connect_and_run() => {
                match result {
                    Ok((handle, server_interval)) => {
                        let interval = server_interval.unwrap_or(config.heartbeat_interval_secs);
                        info!("Connected to central server (heartbeat interval: {}s)", interval);
                        (Some(handle), interval, Some(activity.clone()))
                    }
                    Err(e) => {
                        error!("Failed to connect to central server: {:#}", e);
                        (None, config.heartbeat_interval_secs, Some(activity.clone()))
                    }
                }
            }
            _ = tokio::time::sleep(std::time::Duration::from_secs(30)) => {
                warn!("Timed out connecting to central server after 30s, continuing without sync");
                (None, config.heartbeat_interval_secs, Some(activity.clone()))
            }
        }
    };

    // Forward tmux resize events from the P2P server to the central server so
    // relay clients (browser → server → agent) receive size updates. Events
    // arriving while disconnected are dropped — the next attach re-syncs the
    // pane size via the initial window-size query the attach path makes.
    //
    // What a consumer that is behind costs now is a superseded intermediate
    // size and not a queue: the lane holds one value per session, so a
    // disconnected or slow central connection can no longer make this the one
    // place in the agent whose memory grows with how long it stayed away.
    if let Some(ref handle) = client_handle {
        let handle = handle.clone();
        tokio::spawn(async move {
            while let Some((session_id, cols, rows, incarnation, generation)) =
                resize_updates.next().await
            {
                if handle.is_connected() {
                    let _ = handle.send_terminal_resize_at(
                        &session_id,
                        cols,
                        rows,
                        incarnation,
                        generation,
                    );
                }
            }
        });
    } else {
        // No central-server connection: drop the consumer. The agent's P2P
        // server keeps publishing, and the lane keeps the latest size per
        // session — bounded by the number of sessions, and overwritten rather
        // than accumulated, so there is nothing here for a reader to rescue.
        drop(resize_updates);
    }

    // 6. Start HeartbeatLoop
    let heartbeat_shutdown = if let Some(ref handle) = client_handle {
        let heartbeat = HeartbeatLoop::new(
            handle.clone(),
            Arc::clone(&tmux_for_client),
            heartbeat_interval_secs,
        );
        let shutdown_handle = heartbeat.shutdown_handle();
        tokio::spawn(async move {
            if let Err(e) = heartbeat.run().await {
                error!("Heartbeat loop error: {:#}", e);
            }
        });
        info!(
            "Heartbeat loop started (interval: {}s)",
            heartbeat_interval_secs
        );
        Some(shutdown_handle)
    } else {
        None
    };

    // 7. Start SessionWatcher
    let watcher_shutdown = if let Some(ref handle) = client_handle {
        let watcher = SessionWatcher::new(
            handle.clone(),
            Arc::clone(&tmux_for_client),
            config.session_poll_interval_secs,
        )
        .with_event_producer(Arc::clone(&shared_event_producer))
        .with_osc7501(Arc::clone(&osc7501_store), Arc::clone(&activity_wakeup))
        .with_background_osc_observer(
            Arc::clone(&background_osc_observer),
            Arc::clone(&session_registry_for_watcher),
        )
        .with_coding_agent_observer(coding_agent_observer_handle.clone());
        let watcher = match activity.clone() {
            Some(activity) => watcher.with_activity(activity),
            None => watcher,
        };
        #[cfg(unix)]
        let watcher = match &discovery_registry {
            Some(registry) => {
                let watcher = watcher.with_discovery(Arc::clone(registry));
                match nession_common::paths::ensure_runtime_dir() {
                    Ok(dir) => {
                        // Key the durable rows by Agent identity: two Agents
                        // sharing a runtime home must not overwrite each
                        // other's published scopes.
                        use sha2::{Digest, Sha256};
                        let mut hasher = Sha256::new();
                        hasher.update(agent_id.as_bytes());
                        let digest = hasher.finalize();
                        let mut suffix = String::with_capacity(16);
                        for byte in digest.iter().take(8) {
                            use std::fmt::Write as _;
                            let _ = write!(suffix, "{byte:02x}");
                        }
                        watcher.with_external_state(
                            dir.join(format!("external-sessions-{suffix}.json")),
                        )
                    }
                    Err(error) => {
                        warn!("external Session state is not durable: {error}");
                        watcher
                    }
                }
            }
            None => watcher,
        };
        let shutdown_handle = watcher.shutdown_handle();
        tokio::spawn(async move {
            if let Err(e) = watcher.run().await {
                error!("Session watcher error: {:#}", e);
            }
        });
        info!(
            "Session watcher started (interval: {}s)",
            config.session_poll_interval_secs
        );
        Some(shutdown_handle)
    } else {
        None
    };

    // 7b. Read-only multi-server discovery (#4601). It never starts, heals,
    // reconfigures or kills a server. The scan feeds the shared registry the
    // watcher publishes from and a 0600 local diagnostic snapshot; the
    // primary endpoint keeps its existing management path regardless.
    #[cfg(unix)]
    let discovery_shutdown = if let Some(registry) = discovery_registry {
        let (shutdown_tx, mut shutdown_rx) = tokio::sync::watch::channel(false);
        tokio::spawn(async move {
            loop {
                let report = registry.scan().await;
                if let Ok(dir) = nession_common::paths::ensure_runtime_dir() {
                    let path = dir.join("tmux-servers.json");
                    let snapshot_registry = Arc::clone(&registry);
                    // The write is small but synchronous; keep it off
                    // the async worker that also serves the scan.
                    match tokio::task::spawn_blocking(move || {
                        snapshot_registry.write_snapshot(&path)
                    })
                    .await
                    {
                        Ok(Ok(())) => {}
                        Ok(Err(error)) => tracing::debug!(
                            "could not publish the tmux discovery snapshot: {error}"
                        ),
                        Err(error) => {
                            tracing::debug!("the tmux discovery snapshot task failed: {error}")
                        }
                    }
                }
                tracing::debug!(
                    candidates = report.summary.candidate_count,
                    probed = report.summary.probed,
                    excluded = report.summary.excluded.len(),
                    complete = report.summary.coverage.is_complete(),
                    "tmux discovery pass"
                );
                let delay = registry.next_scan_delay();
                tokio::select! {
                    _ = tokio::time::sleep(delay) => {}
                    _ = shutdown_rx.changed() => break,
                }
            }
        });
        Some(shutdown_tx)
    } else {
        None
    };

    // 8. Start network change detector (sends address updates on interface changes).
    if let Some(ref handle) = client_handle {
        netwatch::spawn_watcher(handle.clone(), config.clone(), port);
    }

    // 9. Wait for shutdown signal (Ctrl+C or SIGTERM)
    info!("Agent is running. Press Ctrl+C to stop.");
    wait_for_shutdown().await?;
    info!("Shutdown signal received, stopping components...");

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if let Some(endpoint) = chrome_endpoint {
        endpoint.shutdown().await;
    }
    #[cfg(unix)]
    {
        chrome_reaper.abort();
        chrome_manager.shutdown().await;
    }

    // 10. Graceful shutdown of all components
    if let Err(e) = server_handle.shutdown().await {
        error!("Error shutting down agent server: {:#}", e);
    }
    if let Some(ref handle) = heartbeat_shutdown {
        if let Err(e) = handle.shutdown().await {
            error!("Error shutting down heartbeat loop: {:#}", e);
        }
    }
    if let Some(ref handle) = watcher_shutdown {
        if let Err(e) = handle.shutdown().await {
            error!("Error shutting down session watcher: {:#}", e);
        }
    }
    background_osc_observer.shutdown().await;
    #[cfg(unix)]
    if let Some(handle) = discovery_shutdown {
        let _ = handle.send(true);
    }
    if let Some(handle) = memory_scheduler_shutdown {
        handle.shutdown().await;
    }

    let disposition = agent_telemetry.shutdown().await;
    info!(?disposition, "Agent telemetry shut down");

    info!("nession-agent stopped");
    Ok(())
}

/// The providers this Agent serves, alongside the units it routes itself.
///
/// Extracted from [`run`] so the composition can be asserted without starting an
/// agent — `run` does not return until shutdown. Callers cannot build a different
/// one: `nession-cli` has no provider list at all (#1014). What this guards is
/// the other direction — a provider quietly dropped *here* would reach every
/// entrypoint at once and no caller would disagree, so the composition is the
/// thing that has to be asserted.
///
/// Composition is a boundary, so it is allowed to fail, and this is where the
/// process says so rather than starting with a registry that silently dropped a
/// provider.
#[cfg(test)]
fn compose_providers(
    agent_id: &str,
    tmux: Arc<SessionManager>,
    claude_mcp_host: McpHostContext,
    claude_activity: Arc<ClaudeActivityProvider>,
    git_config: &crate::config::GitConfig,
    coding_agent: Option<Arc<crate::coding_agent::CodingAgentEndpoint>>,
) -> Result<Arc<ExtensionRegistry>> {
    let agy_extension = Arc::new(AgyAgentExtension::new(Arc::new(
        crate::agy_session_context::TmuxAgySessionContext::new(Arc::clone(&tmux)),
    )));
    compose_providers_with_agy(
        agent_id,
        tmux,
        claude_mcp_host,
        claude_activity,
        git_config,
        coding_agent,
        agy_extension,
        None,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn compose_providers_with_agy(
    agent_id: &str,
    tmux: Arc<SessionManager>,
    claude_mcp_host: McpHostContext,
    claude_activity: Arc<ClaudeActivityProvider>,
    git_config: &crate::config::GitConfig,
    coding_agent: Option<Arc<crate::coding_agent::CodingAgentEndpoint>>,
    agy_extension: Arc<AgyAgentExtension>,
    sdk_telemetry: Option<&Telemetry>,
    chrome: Option<Box<dyn AgentExtension>>,
) -> Result<Arc<ExtensionRegistry>> {
    // #750/#1290/#4457. The resolver is what keeps Git and GitHub inside the
    // Session's own authorized execution: the client names a session, never a
    // path. Both providers share the one injected resolver, which is the only
    // thing that can see tmux, the Sandbox runtime and the Environment Binding.
    // #4080. Session-addressed providers resolve values through the Session's
    // Environment Binding (explicit overrides) before the Agent baseline. The
    // Agent owns both halves, so it supplies the one boundary they share; the
    // execution resolver materializes those overrides into its snapshot.
    let session_env: Arc<dyn nession_common::session_env::SessionEnvironment> =
        Arc::new(AgentSessionEnvironment::new(Arc::clone(&tmux)));
    let execution: Arc<dyn nession_git::ExecutionContextResolver> =
        Arc::new(crate::git_execution::TmuxExecutionContextResolver::new(
            Arc::clone(&tmux),
            Arc::clone(&session_env),
        ));
    // #4459/#4505. Providers emit closed-enum events; this Agent maps them onto
    // the shared native OpenTelemetry SDK (`nession.git.capability` scope) when
    // process telemetry is wired, with zero duplicate emission.
    let telemetry = match sdk_telemetry {
        Some(handle) => Arc::new(
            crate::git_telemetry::RuntimeGitTelemetry::with_telemetry(handle)
                .context("failed to initialize Git/GitHub telemetry adapter")?,
        ),
        None => Arc::new(crate::git_telemetry::RuntimeGitTelemetry::new()),
    };
    let git_telemetry: Arc<dyn nession_git::telemetry::GitTelemetry> = telemetry.clone();
    let github_telemetry: Arc<dyn nession_github::telemetry::GithubTelemetry> = telemetry.clone();
    let git_for_github: Arc<dyn nession_git::telemetry::GitTelemetry> = telemetry;
    // #4456. One budget for both Git providers: the local provider and the
    // GitHub hosting context spawn through the same `GitCmd` owner, so they
    // must account against the same Agent-wide process bound. The manager also
    // receives the #4459 adapter so admission decisions are observable.
    let git_execution = nession_git::GitExecutionManager::new_with_telemetry(
        git_config.execution_limits(),
        Arc::clone(&git_for_github),
    );
    let mut extensions: Vec<Box<dyn AgentExtension>> = vec![
        // #1005. The context is what lets this provider resolve a Session's cwd
        // and whether Claude is running in it — the agent owns session
        // lifecycle, so it is the only thing that can answer, and the provider
        // must not depend back on it to ask.
        Box::new(agy_extension),
        Box::new(ClaudeCodeAgentExtension::new(Arc::new(
            TmuxSessionContext::new(Arc::clone(&tmux))
                .with_mcp_host(claude_mcp_host)
                .with_claude_activity(claude_activity),
        ))),
        // #4457. The provider binds every Git command to the Agent-resolved
        // execution; a Sandbox execution is refused rather than downgraded to
        // host Git. #4459 attaches the one capability telemetry adapter, and
        // #4456 composes it with the Agent-wide execution budget.
        Box::new(
            GitAgentExtension::with_execution(
                "git",
                Arc::clone(&execution),
                Arc::clone(&git_execution),
            )
            .with_telemetry(git_telemetry),
        ),
        // #1290. One Git capability, two providers: local Git and the
        // read-only GitHub hosting context. The transport is credential-free
        // at composition; each Session-addressed request selects the
        // credential its Session binding (or the Agent baseline) provides
        // (#4080). An absent credential is an honest unavailable state, not a
        // startup failure. A Sandbox execution is explicitly unavailable
        // rather than using host network (#4457).
        Box::new(
            GithubAgentExtension::with_execution(
                "git",
                execution,
                Arc::new(GithubClient::api_transport()),
                session_env,
                git_execution,
            )
            .with_telemetry(git_for_github, github_telemetry),
        ),
    ];
    extensions.extend(chrome);
    if let Some(endpoint) = coding_agent {
        extensions.push(Box::new(crate::coding_agent::CodingAgentExtension(
            endpoint,
        )));
    }
    // The third argument is the other half of what this runtime serves: the
    // Protocol Units whose handlers are the agent's own methods rather than an
    // extension. They come from the two invocations that dispatch them
    // (`core_routes!` for the server connection, `p2p_routes!` for the agent's
    // own socket), so the manifest cannot advertise a unit neither message loop
    // routes.
    Ok(Arc::new(
        ExtensionRegistry::new(agent_id.to_string(), extensions, served_descriptors()?)
            .context("cannot compose this agent's protocol providers")?,
    ))
}

/// The Session Activity providers this Agent composes (#3800/#3802).
///
/// Capability providers come from the same Extension set that serves the
/// Protocol routes; the generic Shell provider belongs to the Agent itself
/// because it interprets tmux Pane foreground work, not a capability workload.
/// Extracted so the composition can be asserted without starting an Agent —
/// a provider dropped here would disappear from every entrypoint at once.
pub fn compose_activity_providers(
    registry: &ExtensionRegistry,
    claude_activity: Arc<ClaudeActivityProvider>,
    agy_activity: Arc<AgyActivityProvider>,
    osc7501_store: Arc<Osc7501Store>,
) -> Vec<Arc<dyn SessionActivityProvider>> {
    let mut providers = registry.activity_providers();
    // The Claude adapter consumes #3779's source-owned status reader and owns
    // a Pane only when it can bind a verified Claude process to it. The same
    // instance is attached to the Claude session context (#4664 D6), so the
    // read path and the Activity projection share one observation cache.
    providers.push(claude_activity);
    // AGY owns AGY Panes (preferring PTY-native OSC 7501 over fenced Hook
    // attribution without fabricating a conversation_id, #5807).
    providers.push(agy_activity);
    // Generic OSC 7501 owner for non-AGY, non-Claude CLIs (e.g., Codex, SSH).
    providers.push(Arc::new(OscStatusActivityProvider::new(osc7501_store)));
    providers.push(Arc::new(ShellActivityProvider::new()));
    providers
}

/// Every MCP Tool contribution this Agent composes into its shared endpoint
/// (`#3778`).
///
/// An Extension reaches the MCP catalog only by being constructed here and
/// handed to the mount — there is no side-effect registration. The baseline
/// catalog is always present and unchanged. The Claude Code Extension is the
/// first consumer (`#3779`): its Tools execute through this Agent's own tmux
/// Session state, process membership and on-demand CLI observation.
pub fn compose_mcp_tool_providers(
    agent_id: &str,
    tmux: Arc<SessionManager>,
    claude_activity: Arc<ClaudeActivityProvider>,
) -> Vec<Arc<dyn McpToolProvider>> {
    let agy_extension = Arc::new(AgyAgentExtension::new(Arc::new(
        crate::agy_session_context::TmuxAgySessionContext::new(Arc::clone(&tmux)),
    )));
    compose_mcp_tool_providers_with_agy(agent_id, tmux, claude_activity, agy_extension)
}

fn compose_mcp_tool_providers_with_agy(
    agent_id: &str,
    tmux: Arc<SessionManager>,
    claude_activity: Arc<ClaudeActivityProvider>,
    agy_extension: Arc<AgyAgentExtension>,
) -> Vec<Arc<dyn McpToolProvider>> {
    // The read Tools execute this Agent's **existing** conversation/transcript
    // Protocol Units through the same stateless extension the protocol routes
    // use, over the same tmux Session truth (`#3779` P3). There is no second
    // discovery or transcript parser behind the MCP surface.
    let context =
        Arc::new(TmuxSessionContext::new(Arc::clone(&tmux)).with_claude_activity(claude_activity));
    let reader = Arc::new(ClaudeCodeAgentExtension::new(
        Arc::clone(&context) as Arc<dyn nession_claude_code::session_context::SessionContext>
    ));
    compose_mcp_tool_providers_with_claude_reader(agent_id, tmux, context, reader, agy_extension)
}

fn compose_mcp_tool_providers_with_claude_reader(
    agent_id: &str,
    tmux: Arc<SessionManager>,
    context: Arc<TmuxSessionContext>,
    reader: Arc<ClaudeCodeAgentExtension>,
    agy_extension: Arc<AgyAgentExtension>,
) -> Vec<Arc<dyn McpToolProvider>> {
    // #4073: `claude.enter` prepares Claude's own Workspace Trust immediately
    // before launch, resolved from this same live Session view.
    let trust = Arc::new(WorkspaceTrust::new(context));
    // #4665: submit confirms delivery through the same canonical reader the
    // read Tools use — one transcript authority, not a second parser.
    let submit_reader: Arc<dyn nession_claude_code::conversation_reader::ClaudeConversationReader> =
        reader.clone();
    vec![
        Arc::new(ClaudeCodeToolProvider::new(
            agent_id,
            Arc::new(AgentClaudeControl::new(agent_id, tmux, submit_reader)),
            reader,
            trust,
        )),
        Arc::new(AgyToolProvider::new(agent_id, agy_extension)),
    ]
}

/// What this Agent can tell the Claude MCP view about its own hosting (#3600).
///
/// The Agent-embedded endpoint is the P2P listener it actually bound, rendered
/// as an HTTP(S) origin a process on this host can reach. An unspecified bind
/// (`0.0.0.0`/`::`) is loopback for that purpose: the Session runs on this
/// host, and the listener is the same one. The Server endpoint is not invented
/// here — only the configured `server_url` is reported, and the connect
/// preflight derives the MCP origin from it with the Server's own path.
fn claude_mcp_host(config: &AgentConfig, listen_addr: std::net::SocketAddr) -> McpHostContext {
    let server_url = (!config.server_url.trim().is_empty()).then(|| config.server_url.clone());
    let agent = config.mcp.enabled.then(|| {
        let tls = config
            .tls_cert_path
            .as_deref()
            .is_some_and(|path| !path.trim().is_empty())
            && config
                .tls_key_path
                .as_deref()
                .is_some_and(|path| !path.trim().is_empty());
        let scheme = if tls { "https" } else { "http" };
        McpHostEndpoint {
            url: format!(
                "{scheme}://{}:{}{}",
                reachable_loopback_or_ip(listen_addr.ip()),
                listen_addr.port(),
                config.mcp.path
            ),
            path: config.mcp.path.clone(),
        }
    });
    McpHostContext { agent, server_url }
}

fn reachable_loopback_or_ip(ip: std::net::IpAddr) -> String {
    match ip {
        std::net::IpAddr::V4(address) if address.is_unspecified() => "127.0.0.1".to_string(),
        std::net::IpAddr::V4(address) => address.to_string(),
        std::net::IpAddr::V6(address) if address.is_unspecified() => "[::1]".to_string(),
        std::net::IpAddr::V6(address) => format!("[{address}]"),
    }
}

/// Write the Claude Code integration plugin, register it, and prepare the
/// directory its hook reports into (`#1005`).
///
/// **Never fatal, and never returns an error.** `#1005` decision 5: a host
/// without `claude`, or with a version predating the plugin commands, must still
/// be a working Nession agent — the Claude capability reports itself unavailable
/// and nothing else is affected. Every branch below therefore logs and returns.
///
/// The plugin is rewritten on every start rather than when it looks out of date.
/// A directory marketplace loads in place, so rewriting the tree *is* the
/// update; comparing first would add a way to be wrong about whether it is
/// current, in exchange for saving a file write.
async fn install_claude_integration() -> (bool, String) {
    // The hook writes with `cat >`, so this must exist before any session runs
    // one. Created here rather than at session creation, which keeps that path
    // free of filesystem side effects.
    let Ok(bindings) = nession_common::paths::agent_claude_bindings_dir() else {
        return (false, "bindings_dir_unresolved".to_string());
    };
    if let Err(e) = std::fs::create_dir_all(&bindings) {
        warn!(
            dir = %bindings.display(),
            error = %e,
            "claude: the binding directory could not be created; conversations will not bind"
        );
        return (false, format!("bindings_dir_create_failed: {e}"));
    }

    if let Ok(runtimes_dir) = nession_common::paths::agent_claude_runtimes_dir() {
        if let Err(e) = std::fs::create_dir_all(&runtimes_dir) {
            warn!(
                dir = %runtimes_dir.display(),
                error = %e,
                "claude: the runtimes directory could not be created"
            );
        } else {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ =
                    std::fs::set_permissions(&runtimes_dir, std::fs::Permissions::from_mode(0o700));
            }
        }
    }

    let Ok(state_dir) = nession_common::paths::agent_dir() else {
        return (false, "agent_dir_unresolved".to_string());
    };

    let version = nession_claude_code::plugin::version();
    let root = match nession_claude_code::plugin::write_into(&state_dir, version) {
        Ok(root) => root,
        Err(e) => {
            warn!(error = %e, "claude: the integration plugin could not be written");
            return (false, format!("plugin_write_failed: {e}"));
        }
    };

    match nession_claude_code::plugin::reconcile(&root).await {
        nession_claude_code::plugin::Installed::Ready => {
            info!("claude: integration plugin {version} installed");
            (true, format!("version {version}"))
        }
        nession_claude_code::plugin::Installed::Unavailable(reason) => {
            // `info`, not `warn`: this is an answer about the host, not a fault.
            info!("claude: integration unavailable ({reason})");
            (false, reason)
        }
    }
}

/// Non-fatal setup of AGY observation hook directories and plugin (#5691).
async fn install_agy_integration() -> (bool, String) {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    for (label, dir_res) in [
        ("bindings", nession_common::paths::agent_agy_bindings_dir()),
        ("runtimes", nession_common::paths::agent_agy_runtimes_dir()),
    ] {
        let Ok(dir) = dir_res else {
            return (false, format!("{label}_dir_unresolved"));
        };
        if let Err(e) = std::fs::create_dir_all(&dir) {
            warn!(
                dir = %dir.display(),
                error = %e,
                "agy: the {label} directory could not be created"
            );
            return (false, format!("{label}_dir_create_failed: {e}"));
        }
        #[cfg(unix)]
        {
            let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
        }
    }

    if let Ok(runtimes_dir) = nession_common::paths::agent_claude_runtimes_dir() {
        if let Err(e) = std::fs::create_dir_all(&runtimes_dir) {
            warn!(
                dir = %runtimes_dir.display(),
                error = %e,
                "claude: the runtimes directory could not be created"
            );
        } else {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ =
                    std::fs::set_permissions(&runtimes_dir, std::fs::Permissions::from_mode(0o700));
            }
        }
    }

    let Ok(state_dir) = nession_common::paths::agent_dir() else {
        return (false, "agent_dir_unresolved".to_string());
    };

    let version = nession_agy::plugin::version();
    let root = match nession_agy::plugin::write_into(&state_dir, version) {
        Ok(root) => root,
        Err(e) => {
            warn!(error = %e, "agy: the observation plugin could not be written");
            return (false, format!("plugin_write_failed: {e}"));
        }
    };

    match nession_agy::plugin::reconcile(&root).await {
        nession_agy::plugin::Installed::Ready => {
            info!("agy: observation plugin {version} installed");
            (true, format!("version {version}"))
        }
        nession_agy::plugin::Installed::Unavailable(reason) => {
            info!("agy: observation plugin unavailable ({reason})");
            (false, reason)
        }
    }
}

/// Load TLS certificates from the paths specified in the config.
/// Returns `None` if no TLS paths are configured (plain WebSocket).
fn load_tls(
    config: &AgentConfig,
) -> Result<
    Option<(
        Vec<rustls::pki_types::CertificateDer<'static>>,
        rustls::pki_types::PrivateKeyDer<'static>,
    )>,
> {
    match (&config.tls_cert_path, &config.tls_key_path) {
        (Some(cert), Some(key)) => AgentServer::load_tls(Some(cert), Some(key)),
        (None, None) => Ok(None),
        _ => anyhow::bail!("both tls_cert_path and tls_key_path must be set (or both unset)"),
    }
}

/// Wait for a shutdown signal (SIGINT/SIGTERM).
async fn wait_for_shutdown() -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut sigint =
            signal(SignalKind::interrupt()).context("failed to register SIGINT handler")?;
        let mut sigterm =
            signal(SignalKind::terminate()).context("failed to register SIGTERM handler")?;
        tokio::select! {
            _ = sigint.recv() => {
                info!("Received SIGINT");
            }
            _ = sigterm.recv() => {
                info!("Received SIGTERM");
            }
        }
    }

    #[cfg(not(unix))]
    {
        tokio::signal::ctrl_c()
            .await
            .context("failed to listen for ctrl+c")?;
        info!("Received Ctrl+C");
    }
    Ok(())
}

/// Get the local IP address (best-effort).
fn get_ip_address() -> String {
    // Simple approach: try to determine the local IP by connecting to a
    // remote address (doesn't actually send data).
    std::net::UdpSocket::bind("0.0.0.0:0")
        .and_then(|socket| {
            socket.connect("8.8.8.8:80")?;
            socket.local_addr()
        })
        .map(|addr| addr.ip().to_string())
        .unwrap_or_else(|_| "127.0.0.1".to_string())
}

/// Extract the port number from a `host:port` address string.
fn extract_port(addr: &str) -> u16 {
    // Handle both IPv4 (host:port) and IPv6 ([host]:port) formats.
    addr.rsplit(':')
        .next()
        .and_then(|p| p.parse().ok())
        .unwrap_or(0)
}

/// Attach a bounded startup-capture outcome to a pre-logging failure.
///
/// The original error stays the cause; the note says where the durable copy
/// went, or that the same unusable location prevented one.
fn startup_failure(phase: &str, error: anyhow::Error) -> anyhow::Error {
    let note = nession_common::startup_log::record_or_note(
        nession_common::logging::LogComponent::Agent,
        phase,
        &format!("{error:#}"),
    );
    error.context(note)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The provider set is composed, and this is the only place that decides it.
    ///
    /// `nession-cli` used to pass `Vec::new()` where this list is built, so a
    /// session started by `nession agent start --foreground` served **no**
    /// `git.*` unit while `nession-agent <config>` served six — and because
    /// `install-service` delegates to that same path, so did the service. One
    /// composition means one answer, and this asserts the answer is not empty.
    ///
    /// It guards the direction a caller *cannot*: a provider dropped here would
    /// reach every entrypoint at once, and nothing else would notice.
    #[test]
    fn the_runtime_composes_the_agent_providers() {
        let registry = compose_providers(
            "agent-test",
            Arc::new(SessionManager::new()),
            McpHostContext::default(),
            Arc::new(ClaudeActivityProvider::new(
                "agent-test",
                Arc::new(SessionManager::new()),
            )),
            &crate::config::GitConfig::default(),
            None,
        )
        .expect("the runtime's own providers must compose");
        let manifest = registry.manifest();

        for wire in ["git.status", "git.diff", "git.preview"] {
            assert!(
                manifest.carries(wire),
                "the git provider is part of the Agent product; {wire} is missing"
            );
        }
        assert!(
            !manifest.is_empty(),
            "the runtime must advertise at least the units it routes itself"
        );
    }

    /// The Claude and Shell Activity providers are part of the Agent product
    /// (#3801/#3802), and one capability id cannot be composed twice.
    #[test]
    fn the_runtime_composes_the_session_activity_providers() {
        let registry = compose_providers(
            "agent-test",
            Arc::new(SessionManager::new()),
            McpHostContext::default(),
            Arc::new(ClaudeActivityProvider::new(
                "agent-test",
                Arc::new(SessionManager::new()),
            )),
            &crate::config::GitConfig::default(),
            None,
        )
        .expect("the runtime's own providers must compose");
        let osc7501_store = Arc::new(Osc7501Store::new());
        let agy_activity = Arc::new(AgyActivityProvider::new(
            "agent-test",
            Arc::new(SessionManager::new()),
            Arc::new(NoAgyActivitySource),
            Arc::clone(&osc7501_store),
        ));
        let providers = compose_activity_providers(
            &registry,
            Arc::new(ClaudeActivityProvider::new(
                "agent-test",
                Arc::new(SessionManager::new()),
            )),
            agy_activity,
            osc7501_store,
        );
        let ids: Vec<&'static str> = providers.iter().map(|provider| provider.id()).collect();

        for expected in ["claude", "agy", "osc7501", "shell"] {
            assert_eq!(
                ids.iter().filter(|id| **id == expected).count(),
                1,
                "the {expected} provider is part of the Agent product: {ids:?}"
            );
        }
        for id in &ids {
            let id = *id;
            assert_eq!(
                ids.iter().filter(|other| **other == id).count(),
                1,
                "capability id `{id}` must be composed exactly once: {ids:?}"
            );
        }
    }

    /// The Claude control Tools reach the shared MCP catalog only through this
    /// explicit composition (`#3779`).
    #[test]
    fn the_runtime_composes_the_claude_control_tools() {
        let providers = compose_mcp_tool_providers(
            "agent-test",
            Arc::new(SessionManager::new()),
            Arc::new(ClaudeActivityProvider::new(
                "agent-test",
                Arc::new(SessionManager::new()),
            )),
        );
        let names: Vec<String> = providers
            .iter()
            .flat_map(|provider| provider.tools().expect("provider tools"))
            .map(|tool| tool.name().to_string())
            .collect();
        assert_eq!(
            names,
            vec![
                "nession_claude_status",
                "nession_claude_enter",
                "nession_claude_submit",
                "nession_claude_list_conversations",
                "nession_claude_get_conversation",
                "nession_agy_status",
                "nession_agy_accounts",
                "nession_agy_list_conversations",
                "nession_agy_get_conversation",
            ],
            "the exposed MCP surface composes Claude (5 Tools) and AGY (4 Tools including #5239 non-secret accounts); raw transcript access stays internal"
        );
    }
}
