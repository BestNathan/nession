//! `nession agent stop` — stop the Agent daemon by owned PID identity.

use crate::lifecycle::lock::LifecycleLock;
use crate::lifecycle::{pid_file, terminate};
use anyhow::Result;

pub async fn run(pid_file_path: Option<String>) -> Result<()> {
    let state = pid_file::StateFiles::from_cli(pid_file_path, pid_file::Component::Agent)?;
    let lock = LifecycleLock::acquire()?;
    lock.require_no_pending_install()?;
    // The manager's `Restart=on-failure`/`KeepAlive` would race a direct stop
    // and could bring the process back beside the CLI (#3232 F5).
    crate::service::guard_agent_lifecycle(crate::service::AgentLifecycleAction::Stop, &state)?;
    terminate::stop_owned(&lock, &state, pid_file::Component::Agent, None).await
}
