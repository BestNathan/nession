//! nession-server binary — a thin adapter over [`nession_server::runtime`].
//!
//! The Server's composition lives in the runtime, because
//! `nession server start --foreground` starts the same one (#1014). This file
//! decides which config to run and hands it over; nothing about what a Server
//! *is* belongs here.

use anyhow::Context;
use nession_common::config::ServerConfig;
use std::path::Path;
use tracing::info;

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    // Side-effect-free version query (#5647): exits before config-path
    // interpretation, DB creation/migration, listener binding, or runtime startup.
    if is_version_flag(&args) {
        println!("nession-server {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    tokio::runtime::Runtime::new()?.block_on(async_main(args))
}

fn is_version_flag(args: &[String]) -> bool {
    args.len() == 2 && matches!(args.get(1).map(String::as_str), Some("--version" | "-V"))
}

async fn async_main(args: Vec<String>) -> anyhow::Result<()> {
    // `--print-config [path]` answers "what would this process run with?" and
    // exits. It exists because the effective terminal configuration is a
    // deployment fact (#2487 SC-08): the release pipeline writes it through
    // the entrypoint and the environment, and a Case needs to read it back
    // through the same canonical parser and validation the runtime uses,
    // without starting a database or a listener.
    // `--handoff-controller` is the deployment-side half of the cooperative
    // writer handoff (#5169). It runs as the Server container's `postStart`
    // hook, beside the Server process, and exits once the journal and its
    // front door agree. It never takes the writer itself.
    if let Some(index) = args.iter().position(|arg| arg == "--handoff-controller") {
        nession_server::handoff_controller::run_from_args(args.get(index + 1..).unwrap_or(&[]))
            .await?;
        return Ok(());
    }
    // `--preload-erofs` is the independent CLI / K8s Job entrypoint (#5617)
    // that pre-downloads digest-addressed OCI/EROFS images (Toolchains and
    // Base Runtimes) directly into an Agent's persistent PVC ErofsCache
    // without starting a Server, pre-mounting FUSE, or touching MountManager.
    if let Some(index) = args.iter().position(|arg| arg == "--preload-erofs") {
        nession_server::image::preload::run_from_args(args.get(index + 1..).unwrap_or(&[])).await?;
        return Ok(());
    }
    if let Some(index) = args.iter().position(|arg| arg == "--print-config") {
        let config_path = args
            .get(index + 1)
            .map_or_else(|| "config.toml".to_string(), Clone::clone);
        let config = effective_config(&config_path)?;
        println!(
            "{}",
            serde_json::json!({
                "listen_address": config.listen_address,
                "db_path": config.db_path,
                "image_blob_dir": config.image_blob_dir,
                "image_build_dir": config.image_build_dir,
                "image_source_root": config.image_source_root,
                "sandbox_policies_path": config.sandbox_policies_path,
                "image_gc_interval_secs": config.image_gc_interval_secs,
                "image_gc_max_candidates": config.image_gc_max_candidates,
                "terminal_cols": config.terminal_cols,
                "terminal_web_font_size": config.terminal_web_font_size,
                "telemetry": config.telemetry.redacted_summary(),
                "image_pull": config.image_pull.redacted_summary(),
            })
        );
        return Ok(());
    }

    // `--print-image-diagnostics [path]` reports the Server's image registry
    // storage without starting a listener (#3180 SC-05): metadata rows by
    // status, ready blob bytes and unpublished temporary files. It opens the
    // same DB and blob store the runtime would use.
    if let Some(index) = args
        .iter()
        .position(|arg| arg == "--print-image-diagnostics")
    {
        let config_path = args
            .get(index + 1)
            .map_or_else(|| "config.toml".to_string(), Clone::clone);
        let config = effective_config(&config_path)?;
        // A diagnostics read may be the first start against a fresh home. The
        // runtime creates its component directories before opening the DB
        // (#3179); mirror that here so a custom db_path's parent exists.
        if let Some(parent) = Path::new(&config.db_path).parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("failed to create {}", parent.display()))?;
        }
        let db = std::sync::Arc::new(nession_server::db::Database::new(&config.db_path).await?);
        // Diagnostics reads the registry and blob store only; it deliberately
        // takes no build-root ownership so it can run beside a live Server.
        let manager = nession_server::image::ImageManager::unavailable(db, &config.image_blob_dir)?;
        let diagnostics = manager
            .diagnostics()
            .await
            .context("failed to read image storage diagnostics")?;
        println!(
            "{}",
            serde_json::json!({
                "db_path": config.db_path,
                "blob_dir": diagnostics.blob_dir,
                "ready_images": diagnostics.ready_images,
                "failed_images": diagnostics.failed_images,
                "building_images": diagnostics.building_images,
                "blobs": diagnostics.blobs,
                "blob_bytes": diagnostics.blob_bytes,
                "temp_files": diagnostics.temp_files,
                "temp_bytes": diagnostics.temp_bytes,
                "image_gc_interval_secs": config.image_gc_interval_secs,
                "image_gc_max_candidates": config.image_gc_max_candidates,
            })
        );
        return Ok(());
    }

    // A config failure happens before runtime logging exists; keep it readable
    // through the bounded startup capture as well as stderr (#4600).
    let config = load_config().map_err(|error| {
        let note = nession_common::startup_log::record_or_note(
            nession_common::logging::LogComponent::Server,
            "config",
            &format!("{error:#}"),
        );
        error.context(note)
    })?;
    // This binary is always started directly — a daemon parent re-execs the CLI,
    // not this — so there is nobody to announce readiness to.
    nession_server::runtime::run(config, nession_common::readiness::Readiness::Unwatched).await
}

/// Load server configuration.
///
/// The config path is taken from the first argv argument (if present),
/// falling back to `config.toml` in the current directory.
fn load_config() -> anyhow::Result<ServerConfig> {
    let config_path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "config.toml".to_string());
    load_config_from(&config_path)
}

fn load_config_from(config_path: &str) -> anyhow::Result<ServerConfig> {
    if Path::new(config_path).exists() {
        info!("Loading configuration from {config_path}");
        let config_str = std::fs::read_to_string(config_path)
            .with_context(|| format!("failed to read config file: {config_path}"))?;
        let config: ServerConfig = toml::from_str(&config_str)
            .with_context(|| format!("failed to parse config file: {config_path}"))?;
        Ok(config)
    } else {
        // Reaches stdout only when no log destination exists yet; the runtime
        // logs the same fact once logging is up.
        eprintln!("No config found at '{config_path}', using default configuration");
        Ok(ServerConfig {
            listen_address: "127.0.0.1:8080".to_string(),
            ..Default::default()
        })
    }
}

/// The configuration the runtime would actually use: file, then the
/// deployment environment overrides, then startup validation.
fn effective_config(config_path: &str) -> anyhow::Result<ServerConfig> {
    let mut config = load_config_from(config_path)?;
    config.apply_env_overrides()?;
    config.validate()?;
    nession_server::sandbox_policy::SandboxPolicyCatalog::load_from_config(&config)?;
    Ok(config)
}
