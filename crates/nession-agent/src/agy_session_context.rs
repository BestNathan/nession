//! Host-side tmux implementation of [`AgySessionContext`] (#4873 P0/P1).
//!
//! Observes each Nession Session's own immutable `instance_id`, `cwd`, `HOME`,
//! `PATH`, `USER`, foreground command, and optional Session-scoped hook log
//! without ever falling back to the Agent daemon's `PATH` or `HOME`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use nession_agy::agent::AGY_ACCOUNT_ENV_KEY;
use nession_agy::binding::{read_hook_events_from_file, AgyHookEvidence, AGY_BINDING_HISTORY_ENV};
use nession_agy::compat::{EnvProvenance, SessionExecutionContext};
use nession_agy::process::{is_agy_command, ObservedAgyProcess};
use nession_agy::session_context::{
    ActiveAgySessionOccupancy, AgySessionContext, AgySessionSnapshot,
};

use crate::server::websocket::extract_session_name;
use crate::tmux::manager::SessionManager;

/// Maximum hook history lines loaded from a Session-scoped hook log file.
const MAX_HOOK_HISTORY_LINES: usize = 128;

/// Answers `nession-agy` queries from the Agent's own tmux Session state.
pub struct TmuxAgySessionContext {
    tmux: Arc<SessionManager>,
}

impl TmuxAgySessionContext {
    pub fn new(tmux: Arc<SessionManager>) -> Self {
        Self { tmux }
    }

    async fn read_session_var(&self, session: &str, name: &str) -> Option<String> {
        match self.tmux.get_session_env(session, name).await {
            Ok(Some(v)) if !v.trim().is_empty() => Some(v),
            _ => None,
        }
    }

    fn read_hook_events(path: &Path, instance_id: &str) -> Vec<AgyHookEvidence> {
        read_hook_events_from_file(path, instance_id, MAX_HOOK_HISTORY_LINES)
    }

    /// Observe real live `agy` processes in this Session's Panes via the
    /// canonical OS process table (never synthesizes `pid: 0` and never reads
    /// process `argv`/`environ`).
    async fn observe_real_agy_processes(
        &self,
        session_name: &str,
        effective_os_user: Option<&str>,
        cwd: Option<&std::path::Path>,
    ) -> Vec<ObservedAgyProcess> {
        #[cfg(unix)]
        {
            use crate::session::process_discovery::{process_start, ProcessTable};

            let Ok(panes) = self.tmux.list_panes().await else {
                return Vec::new();
            };
            let session_panes: Vec<_> = panes
                .into_iter()
                .filter(|p| p.session_name == session_name && !p.window_linked)
                .collect();
            let os_user = effective_os_user.map(str::to_string);
            let cwd_str = cwd.map(|p| p.to_string_lossy().to_string());

            tokio::task::spawn_blocking(move || {
                let Some(table) = ProcessTable::observe() else {
                    return Vec::new();
                };
                let mut found = Vec::new();
                for pane in session_panes {
                    let Some(pane_pid) = pane.pane_pid else {
                        continue;
                    };
                    let Some(pane_start) = process_start(pane_pid) else {
                        continue;
                    };
                    let Some(executables) = table.pane_executables(pane_pid) else {
                        continue;
                    };
                    if process_start(pane_pid) != Some(pane_start) {
                        continue;
                    }
                    let matched = executables
                        .into_iter()
                        .filter(|proc_exec| proc_exec.matches_command(is_agy_command))
                        .collect();
                    for proc_exec in table.collapse_pane_descendants(matched) {
                        let Some(name) = proc_exec.matched_command_name(is_agy_command) else {
                            continue;
                        };
                        let start_time_ms = Some(
                            proc_exec
                                .start
                                .0
                                .saturating_mul(1_000)
                                .saturating_add(proc_exec.start.1 / 1_000_000),
                        );
                        found.push(ObservedAgyProcess {
                            pid: proc_exec.pid,
                            ppid: proc_exec.ppid.or(Some(pane_pid)),
                            start_time_ms,
                            command_name: name.to_string(),
                            os_user: os_user.clone(),
                            cwd: cwd_str.clone(),
                            is_foreground: pane.pane_active && pane.window_active,
                        });
                    }
                }
                found
            })
            .await
            .unwrap_or_default()
        }
        #[cfg(not(unix))]
        {
            let _ = (session_name, effective_os_user, cwd);
            Vec::new()
        }
    }
}

#[async_trait]
impl AgySessionContext for TmuxAgySessionContext {
    async fn session_snapshot(&self, session_id: &str) -> Option<AgySessionSnapshot> {
        let name = extract_session_name(session_id);
        if name.is_empty() {
            return None;
        }

        let instance_id = self.tmux.session_instance_id(&name).await.ok()?;
        let cwd = self
            .tmux
            .get_session_cwd(&name)
            .await
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);

        let effective_home = self
            .read_session_var(&name, "HOME")
            .await
            .map(PathBuf::from);
        let effective_path = self.read_session_var(&name, "PATH").await;
        let effective_os_user = self.read_session_var(&name, "USER").await;
        let hook_log_path = self
            .read_session_var(&name, AGY_BINDING_HISTORY_ENV)
            .await
            .map(PathBuf::from);

        let env_provenance = if effective_home.is_some() || effective_path.is_some() {
            Some(EnvProvenance::SessionObserved)
        } else {
            Some(EnvProvenance::Unobservable)
        };

        let observed_processes = self
            .observe_real_agy_processes(&name, effective_os_user.as_deref(), cwd.as_deref())
            .await;

        let hook_events = hook_log_path
            .as_ref()
            .map(|p| Self::read_hook_events(p, &instance_id))
            .unwrap_or_default();

        Some(AgySessionSnapshot {
            session_id: name,
            instance_id,
            execution: SessionExecutionContext {
                effective_home,
                effective_path,
                effective_cwd: cwd,
                effective_os_user,
                sandbox_contained: None,
                env_provenance,
            },
            observed_processes,
            hook_events,
        })
    }

    async fn active_selected_agy_accounts(&self) -> BTreeSet<String> {
        let mut active = BTreeSet::new();
        let Ok(sessions) = self.tmux.list_sessions().await else {
            return active;
        };
        for session in sessions {
            if let Some(alias) = self
                .read_session_var(&session.name, AGY_ACCOUNT_ENV_KEY)
                .await
            {
                active.insert(alias);
            }
        }
        active
    }

    async fn active_agy_host_occupancy(&self) -> Vec<ActiveAgySessionOccupancy> {
        let Ok(sessions) = self.tmux.list_sessions().await else {
            return Vec::new();
        };
        let mut out = Vec::with_capacity(sessions.len());
        for session in sessions {
            let instance_id = self
                .tmux
                .session_instance_id(&session.name)
                .await
                .unwrap_or_default();
            let selected_alias = self
                .read_session_var(&session.name, AGY_ACCOUNT_ENV_KEY)
                .await;
            let os_user = self.read_session_var(&session.name, "USER").await;
            let cwd = self
                .tmux
                .get_session_cwd(&session.name)
                .await
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .map(PathBuf::from);
            let live_agy_pids = self
                .observe_real_agy_processes(&session.name, os_user.as_deref(), cwd.as_deref())
                .await
                .into_iter()
                .map(|p| p.pid)
                .collect();
            out.push(ActiveAgySessionOccupancy {
                session_name: session.name,
                session_instance_id: instance_id,
                selected_alias,
                live_agy_pids,
            });
        }
        out
    }
}
