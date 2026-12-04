//! Native Session execution boundary for the Codex provider.

use std::{
    ffi::OsStr,
    os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::Arc,
};

use async_trait::async_trait;
use nession_codex::{verifies_version, CodexProvider, Host, LaunchContext, Window};
use nession_coding_agent::{EnterTarget, Provider, Refusal};
use nession_protocol::contracts::sandbox::v1::SandboxContextStatus;
use nession_tmux::ops::{NewWindow, PaneSummary};

use crate::tmux::manager::SessionManager;

const RUNTIME_OPTION: &str = "@nession_codex_runtime";
const RUNTIME_WINDOW: &str = "nession-codex-runtime";

fn window_marker(window: &Window) -> String {
    format!("{}:{}", window.id, window.pid)
}

pub(crate) async fn provider(tmux: Arc<SessionManager>) -> Arc<dyn Provider> {
    let binary = probe_binary().await;
    Arc::new(CodexProvider::new(
        Arc::new(CodexSessionHost {
            tmux,
            binary: binary.clone(),
        }),
        binary.is_some(),
    ))
}

struct CodexSessionHost {
    tmux: Arc<SessionManager>,
    binary: Option<PathBuf>,
}

fn resolve_codex(path: &OsStr) -> Option<PathBuf> {
    std::env::split_paths(path).find_map(|dir| {
        if !dir.is_absolute() {
            return None;
        }
        let candidate = dir.join("codex").canonicalize().ok()?;
        let metadata = candidate.metadata().ok()?;
        (metadata.is_file() && metadata.permissions().mode() & 0o111 != 0).then_some(candidate)
    })
}

async fn probe_binary() -> Option<PathBuf> {
    let binary = resolve_codex(&std::env::var_os("PATH")?)?;
    verifies_version(&binary).await.then_some(binary)
}

fn window_of(pane: &PaneSummary) -> Option<Window> {
    if pane.window_linked {
        return None;
    }
    Some(Window {
        id: pane.window_id.clone(),
        pane: pane.pane_id.clone(),
        pid: pane.pane_pid?,
    })
}

impl CodexSessionHost {
    async fn panes(&self) -> Result<Vec<PaneSummary>, Refusal> {
        self.tmux
            .list_panes()
            .await
            .map_err(|_| Refusal::Unavailable)
    }

    async fn same_session(
        &self,
        context: &LaunchContext,
        panes: &[PaneSummary],
    ) -> Result<bool, Refusal> {
        if !panes.iter().any(|pane| {
            pane.session_id == context.native_session_id
                && pane.session_name == context.session.session
        }) {
            return Ok(false);
        }
        let instance = self
            .tmux
            .observed_instance_id(&context.native_session_id)
            .await
            .map_err(|_| Refusal::Unavailable)?;
        Ok(instance.as_deref() == Some(context.instance.as_str()))
    }

    fn owns_window(context: &LaunchContext, panes: &[PaneSummary], window: &Window) -> bool {
        let mut members = panes.iter().filter(|pane| pane.window_id == window.id);
        let Some(pane) = members.next() else {
            return false;
        };
        pane.session_id == context.native_session_id
            && window_of(pane).as_ref() == Some(window)
            && members.next().is_none()
    }
}

#[async_trait]
impl Host for CodexSessionHost {
    async fn context(&self, target: &EnterTarget) -> Result<LaunchContext, Refusal> {
        let binary = self.binary.clone().ok_or(Refusal::Unavailable)?;
        if !verifies_version(&binary).await {
            return Err(Refusal::Unavailable);
        }
        let sandbox = self
            .tmux
            .sandbox_context(&target.session.session)
            .await
            .map_err(|_| Refusal::Unavailable)?;
        if sandbox.status != SandboxContextStatus::Outside || !sandbox.sandbox_panes.is_empty() {
            return Err(Refusal::Unsupported);
        }
        if sandbox.scope.session_instance_id.as_deref()
            != Some(&target.expected_session_instance_id)
        {
            return Err(Refusal::Conflict);
        }
        let panes = self.panes().await?;
        let pane = panes
            .iter()
            .find(|pane| {
                pane.session_name == target.session.session
                    && sandbox.scope.pane_id.as_deref() == Some(pane.pane_id.as_str())
                    && pane.window_active
                    && pane.pane_active
            })
            .ok_or(Refusal::Conflict)?;
        let anchor = window_of(pane).ok_or(Refusal::Conflict)?;
        let cwd = self
            .tmux
            .get_pane_cwd(&anchor.pane)
            .await
            .map_err(|_| Refusal::Unavailable)?;
        if !Path::new(&cwd).is_absolute() {
            return Err(Refusal::Unavailable);
        }
        // A native managed tmux server and its new windows run as the socket
        // owner. A foreign user's server cannot be adopted into this provider.
        let socket =
            std::fs::symlink_metadata(self.tmux.socket_path()).map_err(|_| Refusal::Unavailable)?;
        // SAFETY: geteuid reads the current process user and takes no arguments.
        if !socket.file_type().is_socket() || socket.uid() != unsafe { libc::geteuid() } {
            return Err(Refusal::Forbidden);
        }
        let context = LaunchContext {
            session: target.session.clone(),
            instance: target.expected_session_instance_id.clone(),
            native_session_id: pane.session_id.clone(),
            anchor,
            cwd,
            binary,
        };
        if !self.same_session(&context, &panes).await? {
            return Err(Refusal::Conflict);
        }
        Ok(context)
    }

    async fn launch(
        &self,
        context: &LaunchContext,
        name: &str,
        args: Vec<String>,
    ) -> Result<Window, Refusal> {
        let panes = self.panes().await?;
        if !self.same_session(context, &panes).await?
            || !Self::owns_window(context, &panes, &context.anchor)
        {
            return Err(Refusal::Conflict);
        }
        let ops = self.tmux.tmux_dep().ops();
        if name == RUNTIME_WINDOW {
            let marker = ops
                .show_option(&context.native_session_id, RUNTIME_OPTION)
                .await
                .map_err(|_| Refusal::Unavailable)?;
            if marker.is_some_and(|value| value != "released") {
                return Err(Refusal::Conflict);
            }
            // Stay fenced even if launch times out or an Agent restarts.
            ops.set_option(&context.native_session_id, RUNTIME_OPTION, "reserved")
                .await
                .map_err(|_| Refusal::Unavailable)?;
        }
        let binary = context.binary.to_str().ok_or(Refusal::Unavailable)?;
        let launched = ops
            .new_window(&NewWindow {
                session_name: context.native_session_id.clone(),
                name: name.into(),
                working_dir: context.cwd.clone(),
                env: vec![],
                command: std::iter::once(binary.to_string()).chain(args).collect(),
            })
            .await
            .map_err(|_| Refusal::Unavailable)?;
        let window = Window {
            id: launched.window_id,
            pane: launched.pane_id,
            pid: launched.pane_pid.ok_or(Refusal::Unavailable)?,
        };
        if !self.exists(context, &window).await? {
            return Err(Refusal::Conflict);
        }
        if name == RUNTIME_WINDOW {
            ops.set_option(
                &context.native_session_id,
                RUNTIME_OPTION,
                &window_marker(&window),
            )
            .await
            .map_err(|_| Refusal::Unavailable)?;
        }
        Ok(window)
    }

    async fn exists(&self, context: &LaunchContext, window: &Window) -> Result<bool, Refusal> {
        let panes = self.panes().await?;
        Ok(self.same_session(context, &panes).await?
            && Self::owns_window(context, &panes, &context.anchor)
            && Self::owns_window(context, &panes, window))
    }

    async fn focus(&self, context: &LaunchContext, window: &Window) -> Result<(), Refusal> {
        if !self.exists(context, window).await? {
            return Err(Refusal::Conflict);
        }
        self.tmux
            .tmux_dep()
            .ops()
            .select_window(&window.id)
            .await
            .map_err(|_| Refusal::Unavailable)
    }

    async fn close(&self, context: &LaunchContext, window: &Window) -> Result<(), Refusal> {
        let panes = self.panes().await?;
        if window == &context.anchor
            || !self.same_session(context, &panes).await?
            || !Self::owns_window(context, &panes, &context.anchor)
            || !Self::owns_window(context, &panes, window)
        {
            return Err(Refusal::Conflict);
        }
        let was_focused = panes
            .iter()
            .any(|pane| pane.window_id == window.id && pane.window_active);
        let ops = self.tmux.tmux_dep().ops();
        let marker = window_marker(window);
        let runtime = ops
            .show_option(&context.native_session_id, RUNTIME_OPTION)
            .await
            .map_err(|_| Refusal::Unavailable)?
            .as_deref()
            == Some(marker.as_str());
        ops.kill_window(&window.id)
            .await
            .map_err(|_| Refusal::Unavailable)?;
        let panes = self.panes().await?;
        if !self.same_session(context, &panes).await?
            || !Self::owns_window(context, &panes, &context.anchor)
            || panes.iter().any(|pane| pane.window_id == window.id)
        {
            return Err(Refusal::Conflict);
        }
        if runtime {
            ops.set_option(&context.native_session_id, RUNTIME_OPTION, "released")
                .await
                .map_err(|_| Refusal::Unavailable)?;
        } else if was_focused {
            ops.select_window(&context.anchor.id)
                .await
                .map_err(|_| Refusal::Unavailable)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
