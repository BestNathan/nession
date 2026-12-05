//! Version-pinned Codex App Server adapter for the common Coding Agent runtime.

#![cfg(unix)]

mod native;
mod provider;
mod rpc;

pub use native::{native_activity, require_idle, verifies_version};
pub use provider::{CodexProvider, Host, LaunchContext, Window, VERSION};
