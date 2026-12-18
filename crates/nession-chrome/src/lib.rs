//! Agent-owned Chrome runtime and multi-instance lifecycle (#5307).
//!
//! Chrome is an Agent-local capability composed through the existing
//! [`nession_common::extension::AgentExtension`] and `ExtensionContext` seams:
//! - Persistent opaque `chrome_id` is Agent-scoped.
//! - Ephemeral `instance_id` identifies the active process/connection generation
//!   and changes whenever an execution binding is replaced.
//! - Managed instances launch validated Chrome/Chromium executables with
//!   explicit private `--user-data-dir` under `$NESSION_HOME/agent/plugins/chrome/`,
//!   browser sandbox enabled (never `--no-sandbox`), and private
//!   `--remote-debugging-pipe` transport (zero public debug ports).
//! - External instances (#5308) are user-owned and never terminated or purged.

#[cfg(unix)]
pub mod agent;
#[cfg(unix)]
pub mod manager;
pub mod model;
#[cfg(unix)]
mod probe;
#[cfg(unix)]
mod process;
pub mod protocol;
#[cfg(unix)]
mod storage;
