//! Agent-owned [`PtyTransport`] backed strictly by [`scoped_input::send_input`]
//! under canonical `ControlLease` arbitration (#5695).
//!
//! Zero raw `tmux send-keys` path exists here. Screen capture re-verifies the
//! Session's durable `@nession_instance_id`, and `shell_retained_after_exit`
//! confirms via OS process discovery that the shell survived with no live
//! provider executable matching the target predicate.

use std::ffi::OsStr;
use std::sync::Arc;

use async_trait::async_trait;
use nession_coding_agent::{GuardedRuntime, PtyTransport, Refusal};
use nession_protocol::contracts::session::v1::{
    SessionInputAction, SessionInputDelivery, SessionInputPayload,
};

use crate::session::process_discovery::{process_start, ProcessTable};
use crate::session::registry::SessionRegistry;
use crate::session::scoped_input;
use crate::session::service::SessionService;
use crate::tmux::manager::SessionManager;

/// Predicate deciding whether a live pane executable belongs to the provider
/// runtime being exited.
pub type ProviderExeMatcher = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// Canonical Agent-owned PTY transport for first-class `InteractivePtyDriver`
/// implementations inside Provider Adapters.
pub struct ScopedPtyTransport {
    tmux: Arc<SessionManager>,
    service: Arc<SessionService>,
    registry: Arc<SessionRegistry>,
    is_provider_exe: ProviderExeMatcher,
}

impl ScopedPtyTransport {
    pub fn new(
        tmux: Arc<SessionManager>,
        service: Arc<SessionService>,
        registry: Arc<SessionRegistry>,
        is_provider_exe: ProviderExeMatcher,
    ) -> Self {
        Self {
            tmux,
            service,
            registry,
            is_provider_exe,
        }
    }

    async fn verify_instance(&self, target: &GuardedRuntime) -> Result<String, Refusal> {
        let name = &target.runtime_ref.target.session;
        let current = self
            .tmux
            .session_instance_id(name)
            .await
            .map_err(|_| Refusal::Unavailable)?;
        if current != target.runtime_ref.session_instance_id {
            return Err(Refusal::Conflict);
        }
        Ok(current)
    }
}

#[async_trait]
impl PtyTransport for ScopedPtyTransport {
    async fn capture_screen(
        &self,
        target: &GuardedRuntime,
        lines: u32,
    ) -> Result<Vec<u8>, Refusal> {
        self.verify_instance(target).await?;
        let name = &target.runtime_ref.target.session;
        let captured = self
            .tmux
            .tmux_dep()
            .ops()
            .capture_pane(name, lines)
            .await
            .map_err(|_| Refusal::Unavailable)?;
        captured.ok_or(Refusal::NotFound)
    }

    async fn write_actions(
        &self,
        target: &GuardedRuntime,
        actions: Vec<SessionInputAction>,
        take_control: bool,
    ) -> SessionInputDelivery {
        let payload = SessionInputPayload {
            name: target.runtime_ref.target.session.clone(),
            expected_instance_id: target.runtime_ref.session_instance_id.clone(),
            actions,
            take_control,
        };
        match scoped_input::send_input(&self.tmux, &self.service, &self.registry, &payload).await {
            Ok(receipt) => receipt.delivery,
            Err(_) => SessionInputDelivery::Refused,
        }
    }

    async fn shell_retained_after_exit(&self, target: &GuardedRuntime) -> bool {
        if self.verify_instance(target).await.is_err() {
            return false;
        }
        let session_name = target.runtime_ref.target.session.clone();
        let Ok(panes) = self.tmux.list_panes().await else {
            return false;
        };
        let session_panes: Vec<_> = panes
            .into_iter()
            .filter(|pane| pane.session_name == session_name && !pane.window_linked)
            .collect();
        if session_panes.is_empty() {
            return false;
        }
        let matcher = Arc::clone(&self.is_provider_exe);
        tokio::task::spawn_blocking(move || {
            let Some(table) = ProcessTable::observe() else {
                return false;
            };
            for pane in session_panes {
                let Some(pane_pid) = pane.pane_pid else {
                    return false;
                };
                let Some(pane_start) = process_start(pane_pid) else {
                    return false;
                };
                let Some(executables) = table.pane_executables(pane_pid) else {
                    return false;
                };
                if process_start(pane_pid) != Some(pane_start) {
                    return false;
                }
                if executables.iter().any(|proc_exec| {
                    proc_exec
                        .path
                        .file_name()
                        .and_then(OsStr::to_str)
                        .is_some_and(|name| matcher(name))
                }) {
                    return false;
                }
            }
            true
        })
        .await
        .unwrap_or(false)
    }
}
