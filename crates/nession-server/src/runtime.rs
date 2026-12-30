//! The Server runtime: one composition, every entrypoint.
//!
//! The `nession-server` binary and `nession server start --foreground` both call
//! [`run`], so the Server one of them starts is the same Server (#1014). The
//! Agent runtime beside this one has the longer story; the shape and the reason
//! are the same.
//!
//! What belongs here is the runtime graph: logging, the component directories,
//! the database, the WebSocket server. A caller may resolve a config — flags and
//! environment overrides are theirs — but does not re-specify the graph.

use anyhow::Context;
use tracing::{error, info};

use nession_common::config::ServerConfig;
use nession_common::readiness::Readiness;
use nession_runtime::telemetry_sink::{
    install_telemetry, ws_runtime_scope_spec, TelemetrySinkGuard,
};
use nession_telemetry::{ServiceRole, ShutdownDisposition, Telemetry};

use crate::server::WebSocketServer;

/// Process-owned telemetry handle composed once by the Server runtime (`#4505`).
pub struct ServerTelemetry {
    telemetry: Telemetry,
    _ws_sink: Option<TelemetrySinkGuard>,
    shutdown_deadline: std::time::Duration,
}

impl ServerTelemetry {
    /// Initialize the shared native OpenTelemetry SDK once for the Server process.
    ///
    /// When `config.telemetry.enabled == false` (the default), zero readers,
    /// zero background tasks, and zero network egress are created, and the
    /// process-wide WS metric sink stays uninstalled (`metrics::enabled() == false`).
    pub fn init(config: &ServerConfig) -> anyhow::Result<Self> {
        let scopes = vec![ws_runtime_scope_spec()];
        let telemetry = config
            .telemetry
            .build(ServiceRole::Server, env!("CARGO_PKG_VERSION"), None, scopes)
            .context("failed to initialize Server telemetry SDK")?;
        let ws_sink =
            install_telemetry(&telemetry).context("failed to install Server WS telemetry sink")?;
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

/// Start the Server runtime and run it until it stops.
///
/// Returns `Err` if the Server could not be brought up — logs that cannot be
/// initialised, a database that will not open, a listener that will not bind.
///
/// `ready` is how a daemon parent is told the child got this far. This return
/// value cannot serve that purpose: `run` does not return until shutdown, so a
/// parent would learn "started" only when it stopped (#1016). The announcement
/// happens inside [`WebSocketServer::run`], after the last step that can fail.
pub async fn run(config: ServerConfig, ready: Readiness) -> anyhow::Result<()> {
    // The release-selected terminal configuration (#2487): environment wins
    // over the generated config file, and an invalid value fails before
    // logging, the database, or the listener. Both entrypoints reach this
    // function, so validation has one owner.
    let mut config = config;
    // Failures before the runtime log writer exists have no file destination;
    // the bounded startup capture is where they remain readable (#4600).
    if let Err(error) = config.apply_env_overrides() {
        return Err(startup_failure("validate", error));
    }
    if let Err(error) = config.validate() {
        return Err(startup_failure("validate", error));
    }
    if let Err(error) = crate::sandbox_policy::SandboxPolicyCatalog::load_from_config(&config) {
        return Err(startup_failure("validate", error));
    }

    let _log_guard = match nession_common::logging::init_logging(
        &config.logging,
        &nession_common::paths::server_logs_dir()?,
        nession_common::logging::LogComponent::Server.log_prefix(),
    ) {
        Ok(guard) => guard,
        Err(error) => {
            let note = nession_common::startup_log::record_or_note(
                nession_common::logging::LogComponent::Server,
                "logging",
                &format!("{error}"),
            );
            return Err(anyhow::Error::new(error).context(note));
        }
    };

    info!("Starting nession-server");
    info!(
        "Configuration loaded: listen_address={}, db_path={}",
        config.listen_address, config.db_path
    );

    let telemetry = ServerTelemetry::init(&config)?;
    let telemetry_summary = config.telemetry.redacted_summary();
    info!(
        telemetry_enabled = telemetry_summary.enabled,
        telemetry_endpoint = ?telemetry_summary.endpoint,
        telemetry_auth_configured = telemetry_summary.auth_configured,
        "Server telemetry initialized"
    );

    let pull_policy_summary = config.image_pull.redacted_summary();
    info!(
        image_pull_enabled = pull_policy_summary.enabled,
        image_pull_origins = ?pull_policy_summary.origins,
        image_pull_redirect_hosts = ?pull_policy_summary.redirect_hosts,
        image_pull_proxy_configured = pull_policy_summary.proxy_configured,
        image_pull_https_proxy_configured = pull_policy_summary.https_proxy_configured,
        image_pull_no_proxy_configured = pull_policy_summary.no_proxy_configured,
        "Server OCI pull policy initialized"
    );

    // Ensure component directories exist
    nession_common::paths::ensure_component_dirs()
        .context("failed to create nession component directories")?;

    let shutdown = shutdown_signal()?;
    let run_result = if let Some(handoff) = &config.runtime_handoff {
        if let Some(ingress) = &handoff.agent_ingress {
            let ingress =
                crate::agent_ingress::AgentIngress::new(&config, handoff, ingress).await?;
            ingress.run(config, ready, shutdown).await
        } else {
            let mut server =
                WebSocketServer::open_with_telemetry(config, telemetry.handle().clone()).await?;
            info!("Starting WebSocket server");
            server.run_until(ready, shutdown).await
        }
    } else {
        let mut server =
            WebSocketServer::open_with_telemetry(config, telemetry.handle().clone()).await?;
        info!("Starting WebSocket server");
        server.run_until(ready, shutdown).await
    };

    let disposition = telemetry.shutdown().await;
    info!(?disposition, "Server telemetry shut down");

    if let Err(e) = run_result {
        error!("Server error: {}", e);
        return Err(e);
    }

    Ok(())
}

#[cfg(unix)]
fn shutdown_signal() -> anyhow::Result<impl std::future::Future<Output = anyhow::Result<()>>> {
    use tokio::signal::unix::{signal, SignalKind};

    let mut interrupt = signal(SignalKind::interrupt()).context("install Server SIGINT handler")?;
    let mut terminate =
        signal(SignalKind::terminate()).context("install Server SIGTERM handler")?;
    Ok(async move {
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
        }
        Ok(())
    })
}

#[cfg(not(unix))]
fn shutdown_signal() -> anyhow::Result<impl std::future::Future<Output = anyhow::Result<()>>> {
    Ok(async {
        tokio::signal::ctrl_c()
            .await
            .context("wait for Server shutdown")
    })
}

/// Attach a bounded startup-capture outcome to a pre-logging failure.
fn startup_failure(phase: &str, error: anyhow::Error) -> anyhow::Error {
    let note = nession_common::startup_log::record_or_note(
        nession_common::logging::LogComponent::Server,
        phase,
        &format!("{error:#}"),
    );
    error.context(note)
}
