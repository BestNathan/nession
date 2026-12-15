//! `nession server start` — start the Server daemon.
//!
//! The background branch forwards the resolved `--config` and `--pid-file` to
//! the detached child, so the child loads the same file and records its
//! identity where `stop`/`status` look (#1016).

use crate::configuration::{self, ConfigSelection, ConfigTarget};
use crate::lifecycle::lock::LifecycleLock;
use crate::lifecycle::{discovery, pid_file, release, startup};
use anyhow::{Context, Result};
use std::path::Path;
use std::process::{Command, Stdio};
use tracing::info;

pub async fn run(
    config: Option<String>,
    foreground: bool,
    pid_file_path: Option<String>,
) -> Result<()> {
    let selection = ConfigSelection::resolve(ConfigTarget::Server, config)?;
    let state = pid_file::StateFiles::from_cli(pid_file_path, pid_file::Component::Server)?;
    let lock = LifecycleLock::for_start(foreground)?;
    run_with(selection, foreground, state, lock).await
}

/// Start with an already-resolved configuration selection and state location,
/// holding the lifecycle lock.
///
/// `restart` uses this entry point so the replacement it validated is the same
/// selection this start loads, and the state file it stopped is the one this
/// start writes.
pub(crate) async fn run_with(
    selection: ConfigSelection,
    foreground: bool,
    state: pid_file::StateFiles,
    lock: LifecycleLock,
) -> Result<()> {
    // Ensure durable component directories exist before file operations. The
    // runtime state directory was already created by `StateFiles::from_cli`
    // for the default location.
    nession_common::paths::ensure_component_dirs().map_err(|error| {
        let note = record_startup(
            "logging",
            &format!("failed to create nession component directories: {error}"),
        );
        anyhow::Error::new(error).context(note)
    })?;

    // Already running, decided by ownership rather than by pid (#1016) — the
    // same question the agent path asks, for the same reason. Both locations
    // are consulted so a live pre-runtime daemon is not duplicated.
    //
    // Start is idempotent by requirement: a live Server is reported and left
    // alone, even when the selected release differs from the running one. Only
    // `restart` replaces a running process.
    if let discovery::Observation::Running(running) =
        discovery::observe(&state, pid_file::Component::Server)?
    {
        anyhow::ensure!(
            running.identity.attempt.is_none() || running.identity.serving,
            "Server PID {} is still starting; retry after it serves",
            running.identity.pid
        );
        println!(
            "Server is already running with PID {} (release {}, state file {}); start is idempotent.",
            running.identity.pid,
            running.identity.release_version.as_deref().unwrap_or("unknown"),
            running.state_path
        );
        return Ok(());
    }
    release::ensure_no_mixed_release(pid_file::Component::Agent, pid_file::Component::Server)?;
    pid_file::Inspection::of(&state).clean_dead();

    let recipe_fingerprint =
        crate::update::transaction::services::config_fingerprint(&selection.path);
    let loaded = configuration::load_server(&selection).map_err(|error| {
        let note = record_startup("config", &format!("{error:#}"));
        error.context(note)
    })?;
    let from_file = loaded.from_file;
    let mut config = loaded.config;
    let environment_override = std::cell::Cell::new(false);
    config.apply_env_overrides_from(|name| {
        let value = std::env::var(name).ok();
        environment_override.set(environment_override.get() || value.is_some());
        value
    })?;
    config.validate()?;
    crate::lifecycle::listener::check(&config.listen_address, None).await?;
    let config_path = selection.path.to_string_lossy().into_owned();
    let origin = configuration::describe_origin(&selection.path, from_file);

    if foreground {
        info!("Starting server in foreground mode");
        println!("Starting nession-server with {origin}");
        println!("Listen address: {}", config.listen_address);
        println!("Database: {}", config.db_path);
        println!("Press Ctrl+C to stop");

        let identity = pid_file::publish_start(
            &state.current,
            pid_file::Component::Server,
            pid_file::ConfigRecord::from_loaded(&selection.path, from_file),
            startup::attempt_id(&lock)?,
        )?;

        // A foreground daemon owns the terminal for its whole lifetime; holding
        // the lifecycle lock would block every later stop/restart/install.
        if !environment_override.get() {
            crate::update::transaction::services::record_recipe(
                &identity,
                &state.current,
                &selection.path,
                recipe_fingerprint,
                &config.listen_address,
                None,
            );
        }
        let readiness = startup::identity_readiness(
            state.current.clone(),
            identity.clone(),
            lock.inherited() && lock.manager_attempt().is_none(),
        );
        drop(lock);
        let result = run_server_foreground(config, readiness).await;

        pid_file::remove_start(&state.current, &identity);

        result?;
    } else {
        info!("Starting server in background mode");
        let exe = std::env::current_exe()?;
        let mut cmd = background_child_command(&exe, &selection, &state.current);

        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            unsafe {
                cmd.pre_exec(|| {
                    libc::setsid();
                    Ok(())
                });
            }
        }

        let marker = startup::ReadyMarker::beside_state_file(&state.current);
        marker.arm(&mut cmd);
        lock.handoff(&mut cmd);

        let mut child = cmd.spawn().context("failed to spawn server process")?;
        // Drain stderr from spawn: the readiness wait must never block on a
        // full pipe, and the retained prefix is the failure sentence.
        let stderr = startup::capture_child_stderr(&mut child);

        match startup::wait_for_ready(&mut child, &marker, startup::STARTUP_TIMEOUT).await {
            startup::Startup::Serving => {
                let identity = marker
                    .startup_identity(&state.current, child.id())
                    .and_then(|identity| {
                        anyhow::ensure!(
                            identity.serving
                                && pid_file::ownership(&state.current)?
                                    == pid_file::Ownership::Alive(identity.clone()),
                            "startup did not establish live readiness"
                        );
                        Ok(identity)
                    });
                let pid = match identity {
                    Ok(identity) => identity.pid,
                    Err(error) => {
                        startup::terminate(&mut child);
                        marker.cleanup(&state.current, child.id());
                        return Err(error);
                    }
                };
                println!("Server started in background with PID {pid}");
                println!("PID file: {}", state.current);
            }
            startup::Startup::Exited(status) => {
                let detail = stderr.finish();
                let note = record_startup(
                    "readiness",
                    &format!("background Server exited before serving ({status}): {detail}"),
                );
                marker.cleanup(&state.current, child.id());
                anyhow::bail!(
                    "Server exited before it was serving ({status}){}\n{note}",
                    if detail.is_empty() {
                        "; check `nession server logs`".to_string()
                    } else {
                        format!(": {detail}")
                    }
                );
            }
            startup::Startup::TimedOut => {
                startup::terminate(&mut child);
                let detail = stderr.finish();
                let note = record_startup(
                    "readiness",
                    &format!(
                        "background Server missed the {}s readiness deadline: {detail}",
                        startup::STARTUP_TIMEOUT.as_secs()
                    ),
                );
                marker.cleanup(&state.current, child.id());
                anyhow::bail!(
                    "Server did not report itself serving within {}s{}\n{note}",
                    startup::STARTUP_TIMEOUT.as_secs(),
                    if detail.is_empty() {
                        "; check `nession server logs`".to_string()
                    } else {
                        format!(": {detail}")
                    }
                );
            }
        }
        drop(lock);
        if from_file {
            println!("Config: {config_path}");
        } else {
            println!("Config: {origin}");
        }
    }

    Ok(())
}

/// The command the background branch re-executes itself with.
///
/// Extracted so the flag-forwarding contract is asserted against the vector
/// the parent actually spawns: a dropped `--pid-file` would make the child
/// record a different file than the one this command resolved (#1016). An
/// explicit `--config` is forwarded; an implicit selection is not, because the
/// child must apply the same documented default rule — including its no-file
/// fallback — rather than treating the resolved default as a file that must
/// exist (#2869 SC-01+03).
pub(crate) fn background_child_command(
    exe: &Path,
    selection: &ConfigSelection,
    pid_file: &str,
) -> Command {
    let mut cmd = Command::new(exe);
    let mut args = vec!["server".to_string(), "start".to_string()];
    if selection.explicit {
        args.push("--config".to_string());
        args.push(selection.path.to_string_lossy().into_owned());
    }
    args.extend([
        "--foreground".to_string(),
        "--pid-file".to_string(),
        pid_file.to_string(),
    ]);
    cmd.args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        // Captured until the child either becomes ready or exits: its own
        // failure sentence is more useful than "check the logs" (#2869).
        .stderr(Stdio::piped());
    cmd
}

/// Record one bounded startup diagnostic for this Server home.
fn record_startup(phase: &str, message: &str) -> String {
    nession_common::startup_log::record_or_note(
        nession_common::logging::LogComponent::Server,
        phase,
        message,
    )
}

/// Run the Server runtime in foreground mode (blocks until shutdown).
async fn run_server_foreground(
    config: nession_common::config::ServerConfig,
    readiness: nession_common::readiness::Readiness,
) -> Result<()> {
    // The composition is owned by `nession_server::runtime` (#1014).
    nession_server::runtime::run(config, readiness).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn explicit_selection(path: &str) -> ConfigSelection {
        ConfigSelection {
            path: Path::new(path).to_path_buf(),
            explicit: true,
        }
    }

    fn implicit_selection(path: &str) -> ConfigSelection {
        ConfigSelection {
            path: Path::new(path).to_path_buf(),
            explicit: false,
        }
    }

    fn argv(command: &Command) -> Vec<String> {
        command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn the_background_child_receives_the_resolved_config_and_pid_file() {
        let command = background_child_command(
            Path::new("/bin/true"),
            &explicit_selection("/custom/server.toml"),
            "/custom/server.pid",
        );
        for expected in [
            "server",
            "start",
            "--config",
            "/custom/server.toml",
            "--foreground",
            "--pid-file",
            "/custom/server.pid",
        ] {
            let argv = argv(&command);
            assert!(
                argv.iter().any(|arg| arg == expected),
                "missing {expected}: {argv:?}"
            );
        }
    }

    /// #2869 SC-01+03: the child must not inherit an explicit `--config` that
    /// the user never supplied, or an absent default file would become a
    /// missing explicit file.
    #[test]
    fn an_implicit_selection_is_not_converted_into_an_explicit_flag() {
        let command = background_child_command(
            Path::new("/bin/true"),
            &implicit_selection("/home/me/.nession/server-config.toml"),
            "/custom/server.pid",
        );
        let argv = argv(&command);

        assert!(
            !argv.iter().any(|arg| arg == "--config"),
            "an implicit selection must not gain --config across re-exec: {argv:?}"
        );
        assert!(
            !argv.iter().any(|arg| arg.ends_with("server-config.toml")),
            "the resolved default path must not be forwarded: {argv:?}"
        );
        assert!(
            argv.iter().any(|arg| arg == "--pid-file"),
            "the pid file still identifies the child: {argv:?}"
        );
    }
}
