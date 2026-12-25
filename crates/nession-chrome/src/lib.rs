//! Agent-owned Chrome runtime, multi-instance lifecycle, and unified automation (#5307, #5309).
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
//! - Unified typed tab/action/lease/view-stream/event contracts (#5309) cover
//!   both managed CDP and paired extension paths without raw CDP or arbitrary JS.

#[cfg(unix)]
pub mod adapter;
#[cfg(unix)]
pub mod agent;
#[cfg(unix)]
pub mod auth;
#[cfg(unix)]
mod control;
#[cfg(unix)]
pub mod manager;
pub mod model;
#[cfg(unix)]
mod operations;
#[cfg(unix)]
mod probe;
#[cfg(unix)]
mod process;
pub mod protocol;
pub mod skill_assets;
#[cfg(unix)]
mod storage;
#[cfg(unix)]
pub mod tools;
