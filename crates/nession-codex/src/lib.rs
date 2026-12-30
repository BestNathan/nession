//! Codex App Server adapter for the common Coding Agent runtime.

#![cfg(unix)]

pub mod history;
mod native;
mod provider;
pub mod pty;
mod rpc;
pub mod runtime_state;
pub mod workspace_trust;

pub use history::{verify_rollout_and_tail, VerifiedRolloutObservation};
pub use native::{native_activity, require_idle};
pub use provider::{
    runtime_reference, CodexLifecycleEvent, CodexObservedProcess, CodexProvider, Host,
    LaunchContext, Window,
};
pub use runtime_state::CodexRuntimeRecord;
pub use workspace_trust::{CodexWorkspaceTrustAdapter, CODEX_PROVIDER_ID};
