//! `nession server stop` — stop the Server daemon by owned PID identity.

use crate::lifecycle::lock::LifecycleLock;
use crate::lifecycle::{pid_file, terminate};
use anyhow::Result;

pub async fn run(pid_file_path: Option<String>) -> Result<()> {
    let state = pid_file::StateFiles::from_cli(pid_file_path, pid_file::Component::Server)?;
    let lock = LifecycleLock::acquire()?;
    lock.require_no_pending_install()?;
    terminate::stop_owned(&lock, &state, pid_file::Component::Server, None).await
}
