//! Codex App Server adapter for the common Coding Agent runtime.

#![cfg(unix)]

mod history;
mod native;
mod provider;
pub mod pty;
mod rpc;

pub use native::{native_activity, require_idle};
pub use provider::{runtime_reference, CodexProvider, Host, LaunchContext, Window};
