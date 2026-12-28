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

    async fn verify_instance_by_name(
        &self,
        session_name: &str,
        expected_instance_id: &str,
    ) -> Result<(), Refusal> {
        let current = self
            .tmux
            .session_instance_id(session_name)
            .await
            .map_err(|_| Refusal::Unavailable)?;
        if current != expected_instance_id {
            return Err(Refusal::Conflict);
        }
        Ok(())
    }

    /// Capture bounded content from one exact tmux `pane_id` after verifying
    /// the owning Session's durable `@nession_instance_id`.
    pub async fn capture_pane_exact(
        &self,
        session_name: &str,
        expected_instance_id: &str,
        pane_id: &str,
        lines: u32,
    ) -> Result<Vec<u8>, Refusal> {
        self.verify_instance_by_name(session_name, expected_instance_id)
            .await?;
        let captured = self
            .tmux
            .tmux_dep()
            .ops()
            .capture_pane(pane_id, lines)
            .await
            .map_err(|_| Refusal::Unavailable)?;
        captured.ok_or(Refusal::NotFound)
    }

    /// Write validated `SessionInputAction`s via `scoped_input::send_input`
    /// under canonical `ControlLease` arbitration, only when `expected_pane_id`
    /// is currently the active pane of the active window in the Session.
    pub async fn write_actions_for_pane(
        &self,
        target: &GuardedRuntime,
        expected_pane_id: &str,
        actions: Vec<SessionInputAction>,
        take_control: bool,
    ) -> SessionInputDelivery {
        if self.verify_instance(target).await.is_err() {
            return SessionInputDelivery::Refused;
        }
        let session_name = &target.runtime_ref.target.session;
        let Ok(panes) = self.tmux.list_panes().await else {
            return SessionInputDelivery::Refused;
        };
        let is_active_owned_pane = panes.iter().any(|pane| {
            pane.session_name == *session_name
                && !pane.window_linked
                && pane.pane_id == expected_pane_id
                && pane.window_active
                && pane.pane_active
        });
        if !is_active_owned_pane {
            return SessionInputDelivery::Refused;
        }
        self.write_actions(target, actions, take_control).await
    }

    /// Verify that at least one surviving shell pane exists outside
    /// `exited_window_id` and no live provider executable remains in any
    /// surviving pane of the Session.
    pub async fn shell_retained_without_window(
        &self,
        target: &GuardedRuntime,
        exited_window_id: &str,
    ) -> bool {
        if self.verify_instance(target).await.is_err() {
            return false;
        }
        let session_name = target.runtime_ref.target.session.clone();
        let Ok(panes) = self.tmux.list_panes().await else {
            return false;
        };
        let surviving_panes: Vec<_> = panes
            .into_iter()
            .filter(|pane| {
                pane.session_name == session_name
                    && !pane.window_linked
                    && pane.window_id != exited_window_id
            })
            .collect();
        if surviving_panes.is_empty() {
            return false;
        }
        let matcher = Arc::clone(&self.is_provider_exe);
        tokio::task::spawn_blocking(move || {
            let Some(table) = ProcessTable::observe() else {
                return false;
            };
            for pane in surviving_panes {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AttachMode;
    use nession_coding_agent::{RuntimeRef, SessionRef};
    use nession_tmux::ops::NewWindow;

    #[tokio::test]
    async fn scoped_pty_transport_exact_pane_capture_write_and_shell_retention() {
        let tmux = Arc::new(SessionManager::new());
        let service = Arc::new(SessionService::new(
            Arc::clone(&tmux),
            AttachMode::default(),
        ));
        let registry = Arc::new(SessionRegistry::new());
        let transport = ScopedPtyTransport::new(
            Arc::clone(&tmux),
            service,
            registry,
            Arc::new(nession_agy::process::is_agy_command),
        );

        let dir = tempfile::tempdir().expect("tempdir");
        let sess = format!(
            "pty-t-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos() % 1_000_000)
        );
        tmux.create_session(&sess, 80, 24, &dir.path().to_string_lossy(), &[])
            .await
            .expect("create session");
        let inst = tmux.session_instance_id(&sess).await.expect("instance id");

        assert_eq!(
            transport.verify_instance_by_name(&sess, &inst).await,
            Ok(())
        );
        assert_eq!(
            transport.verify_instance_by_name(&sess, "wrong-inst").await,
            Err(Refusal::Conflict)
        );
        assert_eq!(
            transport
                .verify_instance_by_name("missing-pty-session-5754", &inst)
                .await,
            Err(Refusal::Unavailable)
        );

        let panes = tmux.list_panes().await.expect("list panes");
        let shell_pane = panes
            .iter()
            .find(|p| p.session_name == sess && !p.window_linked)
            .expect("shell pane")
            .clone();

        let target = GuardedRuntime {
            runtime_ref: RuntimeRef {
                target: SessionRef {
                    agent_id: "agent-1".to_string(),
                    session: sess.clone(),
                },
                session_instance_id: inst.clone(),
                runtime_instance_id: "rt-1".to_string(),
                provider_id: "agy".to_string(),
            },
            expected_conversation_ref: None,
        };
        let wrong_target = GuardedRuntime {
            runtime_ref: RuntimeRef {
                session_instance_id: "wrong-inst".to_string(),
                ..target.runtime_ref.clone()
            },
            expected_conversation_ref: None,
        };

        assert!(transport
            .capture_pane_exact(&sess, &inst, &shell_pane.pane_id, 20)
            .await
            .is_ok());
        assert_eq!(
            transport
                .capture_pane_exact(&sess, "wrong-inst", &shell_pane.pane_id, 20)
                .await,
            Err(Refusal::Conflict)
        );
        assert!(transport.capture_screen(&target, 20).await.is_ok());
        assert_eq!(
            transport.capture_screen(&wrong_target, 20).await,
            Err(Refusal::Conflict)
        );

        assert_eq!(
            transport
                .write_actions_for_pane(
                    &wrong_target,
                    &shell_pane.pane_id,
                    vec![SessionInputAction::Text {
                        text: "nope".to_string(),
                    }],
                    false,
                )
                .await,
            SessionInputDelivery::Refused
        );
        assert_eq!(
            transport
                .write_actions_for_pane(
                    &target,
                    "%999999",
                    vec![SessionInputAction::Text {
                        text: "nope".to_string(),
                    }],
                    false,
                )
                .await,
            SessionInputDelivery::Refused
        );
        let active_delivery = transport
            .write_actions_for_pane(
                &target,
                &shell_pane.pane_id,
                vec![SessionInputAction::Text {
                    text: "echo ok".to_string(),
                }],
                false,
            )
            .await;
        assert!(matches!(
            active_delivery,
            SessionInputDelivery::Applied | SessionInputDelivery::Refused
        ));

        // Only window excluded -> false; shell-only session -> true.
        assert!(
            !transport
                .shell_retained_without_window(&target, &shell_pane.window_id)
                .await
        );
        assert!(
            !transport
                .shell_retained_without_window(&wrong_target, &shell_pane.window_id)
                .await
        );
        assert!(transport.shell_retained_after_exit(&target).await);
        assert!(!transport.shell_retained_after_exit(&wrong_target).await);

        let second = tmux
            .tmux_dep()
            .ops()
            .new_window(&NewWindow {
                session_name: sess.clone(),
                name: "aux".to_string(),
                working_dir: dir.path().to_string_lossy().into_owned(),
                env: Vec::new(),
                command: vec![
                    "/bin/sh".to_string(),
                    "-c".to_string(),
                    "sleep 30".to_string(),
                ],
            })
            .await
            .expect("second window");
        assert!(
            transport
                .shell_retained_without_window(&target, &second.window_id)
                .await
        );

        let _ = tmux.kill_session(&sess).await;
    }
}
