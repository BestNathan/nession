// Single harness for all nession-cli integration tests.

mod attach_route;
mod attach_session;
mod chrome_release;
mod cli_contract;
mod client_commands;
mod image_commands;
mod install_bridge;
mod logs;
mod profile_bootstrap;
mod profile_commands;
mod profile_credential;
#[cfg(target_os = "macos")]
mod profile_keychain_native;
mod profile_release;
mod profile_resolution;
mod profile_support;
mod session_commands;
mod skills_sync;
mod target_resolution;
mod terminal_convergence;
mod terminal_runtime;
mod update;
