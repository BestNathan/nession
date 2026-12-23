//! `nession agent status` — report only verified running-process facts.
//!
//! The config line comes from the identity the running process wrote. This
//! command must never read the default config file and present its values as
//! live state: the process may have been started with `--config` or a
//! different `NESSION_HOME`, and a default file is not evidence about it.

use crate::lifecycle::{discovery, pid_file, process};
use anyhow::Result;

pub async fn run(pid_file_path: Option<String>) -> Result<()> {
    let state = pid_file::StateFiles::from_cli(pid_file_path, pid_file::Component::Agent)?;

    // Ownership, like `stop` (#1016). Reporting "running" for a reused pid
    // would send an operator to look at a process that is not theirs. A live
    // pre-runtime daemon is still discoverable through the legacy location.
    let running = match discovery::observe(&state, pid_file::Component::Agent) {
        Ok(discovery::Observation::Running(running)) => running,
        Ok(discovery::Observation::Stopped) => {
            println!("Status: stopped");
            if let Ok(home) = nession_common::paths::nession_home() {
                println!(
                    "Logs: {} (selected home; no live process)",
                    nession_common::logging::LogComponent::Agent
                        .logs_dir_under(&home)
                        .display()
                );
            }
            return Ok(());
        }
        Err(error) => {
            println!("Status: unknown");
            return Err(error);
        }
    };
    let identity = &running.identity;

    let uptime = process::get_process_uptime(identity.pid).map(pid_file::format_duration);

    if identity.attempt.is_some() && !identity.serving {
        println!("Status: starting");
    } else {
        println!("Status: running");
    }
    println!("PID: {}", identity.pid);
    println!(
        "Release: {}",
        identity.release_version.as_deref().unwrap_or("unknown")
    );
    println!("State file: {}", running.state_path);
    if !running.recorded {
        println!("Identity: recovered by native process inspection");
    }
    if let Some(uptime) = uptime {
        println!("Uptime: {uptime}");
    }
    match &identity.config_source {
        pid_file::ConfigRecord::File(path) => {
            println!("Config: {path} (recorded by the running process)")
        }
        pid_file::ConfigRecord::Defaults => {
            println!("Config: built-in defaults (no config file was loaded)")
        }
        pid_file::ConfigRecord::Unknown => {
            println!("Config: unknown (the running process did not record which configuration it loaded)")
        }
    }
    match identity.mcp_enabled {
        Some(true) => {
            let path = identity.mcp_path.as_deref().unwrap_or("/mcp");
            println!("MCP: enabled (path: {path})");
        }
        Some(false) => {
            println!(
                "MCP: disabled (no MCP Tool manifest published; Server-routed contributed tools unavailable)"
            );
        }
        None => {
            println!("MCP: unknown (the running process did not record its MCP state)");
        }
    }
    println!(
        "{}",
        crate::local_logs::resolve::describe_status_logs(
            nession_common::logging::LogComponent::Agent,
            identity,
        )
    );
    println!("Autostart: {}", crate::service::service_status());

    Ok(())
}
