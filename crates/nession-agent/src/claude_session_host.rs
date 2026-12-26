//! Native Session execution boundary and authorized storage scope resolver for
//! the Claude Code Coding Agent provider (#5693).
//!
//! ## Ownership
//!
//! - Uses the Agent's canonical `discover_session_processes` + `process_start`
//!   owner for real OS process identity (zero synthetic PIDs).
//! - Reuses `nession_claude_code::process::is_claude_cli_process`,
//!   `nession_claude_code::agent_view::probe_agent_view` (`claude agents --json`),
//!   and `TmuxSessionContext` / `claude_binding.rs` hook binding without
//!   duplicating discovery or binding logic.
//! - Seals authorized Claude config directories (`CLAUDE_CONFIG_DIR` or
//!   `$HOME/.claude`) into opaque `HistoryScope` IDs using a private persistent
//!   AES-256-SIV key (`$NESSION_HOME/agent/claude-scope-key`, `0600`, `O_NOFOLLOW`).
//! - Fails closed on unsupported Sandbox contexts (`Inside` / `Unknown`).
//! - Forwards structured native lifecycle and permission events to the Agent's
//!   canonical `#5581` `SessionEventProducer`.

use std::{
    collections::{HashMap, HashSet},
    ffi::OsStr,
    os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};

use aes_siv::{
    aead::{Aead, Payload},
    Aes256SivAead, Nonce,
};
use async_trait::async_trait;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use chrono::Utc;
use nession_claude_code::{
    agent_view::{
        probe_agent_view, AgentSessionKind, AgentViewObservation, ClaudeActivity, ClaudeCliRunner,
        CliFailure, CliOutput,
    },
    process::is_claude_cli_process,
    provider::{
        claude_runtime_reference, ClaudeHost, ClaudeLaunchContext, ClaudeLifecycleEvent,
        ClaudeObservedProcess, ClaudeObservedSession, ClaudeProvider, CLAUDE_PROVIDER_ID,
    },
    restart_state::{delete_record, read_record, write_record, ClaudeManagedRestartRecord},
    session_context::SessionContext,
};
use nession_coding_agent::{
    EnterTarget, HistoryScope, HistoryScopeResolver, HistorySelector, Refusal, RuntimeActivity,
    SessionRef,
};
use nession_protocol::contracts::{
    sandbox::v1::SandboxContextStatus,
    session::v1::{SessionAttentionReason, SessionAttentionSeverity, SessionEventSourceKind},
};
use serde::{Deserialize, Serialize};

use crate::{
    agy_session_host::load_or_create_scope_key,
    claude_session_context::TmuxSessionContext,
    session::{
        activity::ClaudeActivityProvider,
        events::{NativeWorkloadObservation, SessionEventProducer},
        process_discovery::{discover_session_processes, process_start},
    },
    tmux::manager::SessionManager,
};

const SCOPE_NONCE: [u8; 16] = [0; 16];
const MAX_SCOPE_PAYLOAD_BYTES: usize = 8192;
const CLI_PROBE_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SealedClaudeScope {
    config_dir: String,
}

fn uid() -> u32 {
    // SAFETY: geteuid reads the current process effective UID.
    unsafe { libc::geteuid() }
}

fn scope_aad(agent: &str) -> Vec<u8> {
    let mut aad = b"nession claude native storage v1\0".to_vec();
    aad.extend(uid().to_be_bytes());
    aad.extend(agent.as_bytes());
    aad
}

fn resolve_claude_binary(path: &OsStr, cwd: &Path) -> Option<PathBuf> {
    std::env::split_paths(path).find_map(|dir| {
        let candidate = cwd.join(dir).join("claude");
        let candidate = candidate.canonicalize().ok()?;
        let metadata = candidate.metadata().ok()?;
        (metadata.is_file() && metadata.permissions().mode() & 0o111 != 0).then_some(candidate)
    })
}

fn resolve_config_dir_from_env(
    home: Option<PathBuf>,
    config_dir: Option<PathBuf>,
) -> Result<PathBuf, Refusal> {
    let raw = if let Some(dir) = config_dir.filter(|d| !d.as_os_str().is_empty()) {
        if !dir.is_absolute() {
            return Err(Refusal::Forbidden);
        }
        dir
    } else if let Some(h) = home.filter(|d| !d.as_os_str().is_empty()) {
        if !h.is_absolute() {
            return Err(Refusal::Forbidden);
        }
        h.join(".claude")
    } else {
        return Err(Refusal::Unavailable);
    };
    Ok(raw.canonicalize().unwrap_or(raw))
}

fn is_forwarded_session_env_key(key: &str) -> bool {
    matches!(
        key,
        "PATH"
            | "HOME"
            | "USER"
            | "LOGNAME"
            | "TMPDIR"
            | "TERM"
            | "LANG"
            | "LC_ALL"
            | "CLAUDE_CONFIG_DIR"
            | "NESSION_SESSION_ID"
            | "NESSION_SESSION_INSTANCE_ID"
            | "NESSION_RUNTIME_SESSION_ID"
            | "NESSION_RUNTIME_BINDING_FILE"
            | "NESSION_RUNTIME_BINDING_HISTORY"
    ) || key.starts_with("LC_")
        || key.starts_with("ANTHROPIC_")
        || key.starts_with("CLAUDE_CODE_")
}

/// Compose the Claude Code [`ClaudeProvider`] and its [`HistoryScopeResolver`].
///
/// Shares the Agent's single [`ClaudeActivityProvider`] and `#5581`
/// [`SessionEventProducer`] without duplicating state engines.
pub fn integration(
    tmux: Arc<SessionManager>,
    event_producer: Option<Arc<SessionEventProducer>>,
    claude_activity: Option<Arc<ClaudeActivityProvider>>,
) -> (Arc<ClaudeProvider>, Arc<dyn HistoryScopeResolver>) {
    integration_with_plugin_state(
        tmux,
        event_producer,
        claude_activity,
        Arc::new(std::sync::atomic::AtomicBool::new(true)),
    )
}

pub fn integration_with_plugin_state(
    tmux: Arc<SessionManager>,
    event_producer: Option<Arc<SessionEventProducer>>,
    claude_activity: Option<Arc<ClaudeActivityProvider>>,
    plugin_installed: Arc<std::sync::atomic::AtomicBool>,
) -> (Arc<ClaudeProvider>, Arc<dyn HistoryScopeResolver>) {
    let key = nession_common::paths::agent_dir()
        .ok()
        .and_then(|dir| load_or_create_scope_key(&dir.join("claude-scope-key")).ok());
    let host = Arc::new(
        ClaudeSessionHost::new_with_activity(tmux, key, event_producer, claude_activity)
            .with_plugin_installed(plugin_installed),
    );
    (Arc::new(ClaudeProvider::new(host.clone())), host)
}

pub struct ClaudeSessionHost {
    tmux: Arc<SessionManager>,
    scope_key: Option<Aes256SivAead>,
    runtimes_dir: Option<PathBuf>,
    binding_context: TmuxSessionContext,
    event_producer: Option<Arc<SessionEventProducer>>,
    plugin_installed: Arc<std::sync::atomic::AtomicBool>,
}

impl ClaudeSessionHost {
    pub fn new(
        tmux: Arc<SessionManager>,
        scope_key: Option<Aes256SivAead>,
        event_producer: Option<Arc<SessionEventProducer>>,
    ) -> Self {
        Self::new_with_activity(tmux, scope_key, event_producer, None)
    }

    pub fn new_with_activity(
        tmux: Arc<SessionManager>,
        scope_key: Option<Aes256SivAead>,
        event_producer: Option<Arc<SessionEventProducer>>,
        claude_activity: Option<Arc<ClaudeActivityProvider>>,
    ) -> Self {
        let base_context = TmuxSessionContext::new(Arc::clone(&tmux));
        let binding_context = match claude_activity {
            Some(activity) => base_context.with_claude_activity(activity),
            None => base_context,
        };
        Self {
            tmux,
            scope_key,
            runtimes_dir: nession_common::paths::agent_claude_runtimes_dir().ok(),
            binding_context,
            event_producer,
            plugin_installed: Arc::new(std::sync::atomic::AtomicBool::new(true)),
        }
    }

    pub fn with_plugin_installed(mut self, flag: Arc<std::sync::atomic::AtomicBool>) -> Self {
        self.plugin_installed = flag;
        self
    }

    fn verify_user(&self) -> Result<(), Refusal> {
        let socket =
            std::fs::symlink_metadata(self.tmux.socket_path()).map_err(|_| Refusal::Unavailable)?;
        if !socket.file_type().is_socket() || socket.uid() != uid() {
            return Err(Refusal::Forbidden);
        }
        Ok(())
    }

    fn seal_scope(&self, agent: &str, config_dir: &Path) -> Result<HistoryScope, Refusal> {
        let dir_str = config_dir.to_str().ok_or(Refusal::Unsupported)?.to_string();
        let payload_bytes = serde_json::to_vec(&SealedClaudeScope {
            config_dir: dir_str,
        })
        .map_err(|_| Refusal::BackendError)?;
        if payload_bytes.len() > MAX_SCOPE_PAYLOAD_BYTES {
            return Err(Refusal::Unsupported);
        }
        let sealed = self
            .scope_key
            .as_ref()
            .ok_or(Refusal::Unavailable)?
            .encrypt(
                &Nonce::from(SCOPE_NONCE),
                Payload {
                    msg: &payload_bytes,
                    aad: &scope_aad(agent),
                },
            )
            .map_err(|_| Refusal::BackendError)?;
        Ok(HistoryScope {
            agent_id: agent.to_string(),
            provider_id: CLAUDE_PROVIDER_ID.to_string(),
            storage_scope_id: URL_SAFE_NO_PAD.encode(sealed),
        })
    }

    fn unseal_scope(&self, scope: &HistoryScope) -> Result<PathBuf, Refusal> {
        if scope.provider_id != CLAUDE_PROVIDER_ID
            || scope.storage_scope_id.len() > 2 * MAX_SCOPE_PAYLOAD_BYTES
        {
            return Err(Refusal::Forbidden);
        }
        let sealed = URL_SAFE_NO_PAD
            .decode(&scope.storage_scope_id)
            .map_err(|_| Refusal::Forbidden)?;
        let plaintext = self
            .scope_key
            .as_ref()
            .ok_or(Refusal::Unavailable)?
            .decrypt(
                &Nonce::from(SCOPE_NONCE),
                Payload {
                    msg: &sealed,
                    aad: &scope_aad(&scope.agent_id),
                },
            )
            .map_err(|_| Refusal::Forbidden)?;
        let parsed: SealedClaudeScope =
            serde_json::from_slice(&plaintext).map_err(|_| Refusal::Forbidden)?;
        let dir = PathBuf::from(&parsed.config_dir);
        if !dir.is_absolute() {
            return Err(Refusal::Forbidden);
        }
        Ok(dir.canonicalize().unwrap_or(dir))
    }

    async fn resolve_default_config_dir(&self) -> Result<PathBuf, Refusal> {
        let config_dir = std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from);
        if config_dir
            .as_ref()
            .is_some_and(|d| !d.as_os_str().is_empty())
        {
            return resolve_config_dir_from_env(None, config_dir);
        }
        let home = std::env::var_os("HOME").map(PathBuf::from);
        if home.as_ref().is_some_and(|d| !d.as_os_str().is_empty()) {
            return resolve_config_dir_from_env(home, None);
        }
        let dir = nession_claude_code::security::claude_home_dir().ok_or(Refusal::Unavailable)?;
        Ok(dir.canonicalize().unwrap_or(dir))
    }

    async fn resolve_session_config_dir(&self, session_name: &str) -> Result<PathBuf, Refusal> {
        let config_dir = self
            .tmux
            .get_session_env(session_name, "CLAUDE_CONFIG_DIR")
            .await
            .ok()
            .flatten()
            .map(PathBuf::from);
        let home = self
            .tmux
            .get_session_env(session_name, "HOME")
            .await
            .ok()
            .flatten()
            .map(PathBuf::from);
        resolve_config_dir_from_env(home, config_dir)
    }
}

struct SessionAgentViewRunner {
    cwd: PathBuf,
    home: Option<String>,
    config_dir: Option<String>,
    path: Option<String>,
}

#[async_trait]
impl ClaudeCliRunner for SessionAgentViewRunner {
    async fn run(&self, args: &[&str]) -> Result<CliOutput, CliFailure> {
        let mut command = tokio::process::Command::new("claude");
        command
            .args(args)
            .current_dir(&self.cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some(home) = &self.home {
            command.env("HOME", home);
        }
        if let Some(config_dir) = &self.config_dir {
            command.env("CLAUDE_CONFIG_DIR", config_dir);
        }
        if let Some(path) = &self.path {
            command.env("PATH", path);
        }
        match tokio::time::timeout(CLI_PROBE_TIMEOUT, command.output()).await {
            Ok(Ok(output)) => Ok(CliOutput {
                success: output.status.success(),
                stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
                stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            }),
            Ok(Err(error)) if error.kind() == std::io::ErrorKind::NotFound => {
                Err(CliFailure::NotFound)
            }
            Ok(Err(error)) => Err(CliFailure::Failed(error.to_string())),
            Err(_) => Err(CliFailure::Failed(format!(
                "timed out after {}s",
                CLI_PROBE_TIMEOUT.as_secs()
            ))),
        }
    }
}

fn map_agent_view_activity(activity: Option<&ClaudeActivity>) -> (RuntimeActivity, Option<String>) {
    match activity {
        Some(ClaudeActivity::Busy) => (RuntimeActivity::Busy, None),
        Some(ClaudeActivity::Waiting { waiting_for }) => {
            (RuntimeActivity::Waiting, waiting_for.clone())
        }
        Some(ClaudeActivity::Idle) => (RuntimeActivity::Idle, None),
        Some(ClaudeActivity::Unknown(_)) | None => (RuntimeActivity::Unknown, None),
    }
}

#[async_trait]
impl ClaudeHost for ClaudeSessionHost {
    async fn discover(&self, session: &SessionRef) -> Result<ClaudeObservedSession, Refusal> {
        self.verify_user()?;
        let ops = self.tmux.tmux_dep().ops();
        let instance_id = ops
            .list_sessions_observing()
            .await
            .map_err(|_| Refusal::Unavailable)?
            .into_iter()
            .find(|s| s.name == session.session)
            .and_then(|s| s.instance_id)
            .ok_or(Refusal::NotFound)?;

        let authorized_config_dir = self.resolve_session_config_dir(&session.session).await.ok();
        let scope = authorized_config_dir
            .as_deref()
            .and_then(|dir| self.seal_scope(&session.agent_id, dir).ok());

        let snapshot =
            match discover_session_processes(&self.tmux.tmux_dep(), &session.session).await {
                Ok(snapshot) => snapshot,
                Err(_) => {
                    return Ok(ClaudeObservedSession {
                        session_instance_id: instance_id,
                        inventory_complete: false,
                        processes: Vec::new(),
                        authorized_config_dir,
                        scope,
                    });
                }
            };

        let mut candidates = Vec::new();
        let mut member_pids = HashSet::new();
        for pane in &snapshot.panes {
            for proc_entry in &pane.processes {
                member_pids.insert(proc_entry.pid);
                if is_claude_cli_process(&proc_entry.executable, &proc_entry.command) {
                    candidates.push((pane.pane_id.clone(), pane.window_id.clone(), proc_entry.pid));
                }
            }
        }

        if candidates.is_empty() {
            return Ok(ClaudeObservedSession {
                session_instance_id: instance_id,
                inventory_complete: !snapshot.truncated,
                processes: Vec::new(),
                authorized_config_dir,
                scope,
            });
        }

        // Probe `claude agents --json` strictly when a Claude process is present.
        let cwd = self
            .tmux
            .get_session_cwd(&session.session)
            .await
            .ok()
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/"));
        let runner = SessionAgentViewRunner {
            cwd,
            home: self
                .tmux
                .get_session_env(&session.session, "HOME")
                .await
                .ok()
                .flatten(),
            config_dir: self
                .tmux
                .get_session_env(&session.session, "CLAUDE_CONFIG_DIR")
                .await
                .ok()
                .flatten(),
            path: self
                .tmux
                .get_session_env(&session.session, "PATH")
                .await
                .ok()
                .flatten(),
        };
        let mut by_pid: HashMap<u32, (RuntimeActivity, Option<String>, Option<String>)> =
            HashMap::new();
        if let AgentViewObservation::Supported { sessions, .. } = probe_agent_view(&runner).await {
            for item in sessions {
                if item.kind == AgentSessionKind::Interactive {
                    if let Some(pid) = item.pid.filter(|p| member_pids.contains(p)) {
                        let (activity, waiting_reason) =
                            map_agent_view_activity(item.activity.as_ref());
                        by_pid.insert(pid, (activity, waiting_reason, item.session_id));
                    }
                }
            }
        }

        // Fallback binding proof from instance-fenced `claude_binding.rs` hook.
        // Never inherit a `SessionEnd` record onto a newly started live manual process.
        let hook_env_present = self
            .tmux
            .get_session_env(
                &session.session,
                nession_claude_code::binding::SESSION_ID_ENV,
            )
            .await
            .ok()
            .flatten()
            .is_some_and(|v| !v.trim().is_empty())
            && self
                .tmux
                .get_session_env(
                    &session.session,
                    nession_claude_code::binding::BINDING_FILE_ENV,
                )
                .await
                .ok()
                .flatten()
                .is_some_and(|v| !v.trim().is_empty());
        let plugin_installed = self
            .plugin_installed
            .load(std::sync::atomic::Ordering::Acquire);
        let wire_session_id = format!("{}:{}", session.agent_id, session.session);
        let hook_binding = self
            .binding_context
            .session_claude_binding(&wire_session_id)
            .await;

        let single_candidate = candidates.len() == 1;
        let mut processes = Vec::new();
        for (pane_id, window_id, pid) in candidates {
            let Some(start) = process_start(pid) else {
                continue;
            };
            let runtime_ref = claude_runtime_reference(session, &instance_id, &pane_id, pid, start);
            let (mut activity, waiting_reason, mut conversation_id, mut provider_verified) =
                match by_pid.remove(&pid) {
                    Some((act, wait, conv)) => (act, wait, conv, true),
                    None => (RuntimeActivity::Unknown, None, None, false),
                };
            let mut binding_reason = None;
            if conversation_id.is_none() && single_candidate {
                if let Some(ref b) = hook_binding {
                    if b.event != nession_claude_code::binding::HookEvent::SessionEnd {
                        conversation_id = Some(b.claude_session_id.clone());
                        provider_verified = true;
                        if activity == RuntimeActivity::Unknown {
                            activity = match b.event {
                                nession_claude_code::binding::HookEvent::UserPromptSubmit
                                | nession_claude_code::binding::HookEvent::PreToolUse
                                | nession_claude_code::binding::HookEvent::PostToolUse => {
                                    RuntimeActivity::Busy
                                }
                                nession_claude_code::binding::HookEvent::Stop
                                | nession_claude_code::binding::HookEvent::SessionStart => {
                                    RuntimeActivity::Idle
                                }
                                _ => RuntimeActivity::Unknown,
                            };
                        }
                    } else {
                        binding_reason = Some("stale_process_evidence".to_string());
                    }
                }
            }
            if conversation_id.is_none() && binding_reason.is_none() {
                binding_reason = Some(if !single_candidate {
                    "multiple_candidates".to_string()
                } else if !hook_env_present {
                    "missing_hook_env".to_string()
                } else if !plugin_installed {
                    "missing_hook_plugin".to_string()
                } else {
                    "pre_first_turn".to_string()
                });
            }
            processes.push(ClaudeObservedProcess {
                pid,
                pane_id,
                window_id,
                start,
                runtime_ref,
                activity,
                waiting_reason,
                conversation_id,
                provider_verified,
                binding_reason,
            });
        }

        Ok(ClaudeObservedSession {
            session_instance_id: instance_id,
            inventory_complete: !snapshot.truncated,
            processes,
            authorized_config_dir,
            scope,
        })
    }

    async fn launch_context(&self, target: &EnterTarget) -> Result<ClaudeLaunchContext, Refusal> {
        self.verify_user()?;
        match self.tmux.sandbox_context(&target.session.session).await {
            Ok(context) if context.status == SandboxContextStatus::Inside => {
                return Err(Refusal::Unsupported);
            }
            Ok(context) if context.status == SandboxContextStatus::Unknown => {
                return Err(Refusal::Unsupported);
            }
            Ok(_) => {}
            Err(_) => return Err(Refusal::Unavailable),
        }

        let ops = self.tmux.tmux_dep().ops();
        let pane = ops
            .list_panes()
            .await
            .map_err(|_| Refusal::Unavailable)?
            .into_iter()
            .find(|p| p.session_name == target.session.session && !p.window_linked)
            .ok_or(Refusal::NotFound)?;

        let instance_id = ops
            .list_sessions_observing()
            .await
            .map_err(|_| Refusal::Unavailable)?
            .into_iter()
            .find(|s| s.name == target.session.session)
            .and_then(|s| s.instance_id)
            .ok_or(Refusal::NotFound)?;
        if instance_id != target.expected_session_instance_id {
            return Err(Refusal::Conflict);
        }

        let cwd = PathBuf::from(
            self.tmux
                .get_session_cwd(&target.session.session)
                .await
                .map_err(|_| Refusal::Unavailable)?,
        );
        let path = ops
            .inherited_environment(&pane.session_id, "PATH")
            .await
            .map_err(|_| Refusal::Unavailable)?
            .ok_or(Refusal::Unavailable)?;
        let binary = resolve_claude_binary(OsStr::new(&path), &cwd).ok_or(Refusal::Unavailable)?;

        let home = ops
            .inherited_environment(&pane.session_id, "HOME")
            .await
            .ok()
            .flatten();
        let config_dir_env = ops
            .inherited_environment(&pane.session_id, "CLAUDE_CONFIG_DIR")
            .await
            .ok()
            .flatten();
        let config_dir = resolve_config_dir_from_env(
            home.as_deref().map(PathBuf::from),
            config_dir_env.as_deref().map(PathBuf::from),
        )?;
        let scope = self.seal_scope(&target.session.agent_id, &config_dir)?;

        let mut env = Vec::new();
        // Forward only explicit safe Session environment keys.
        for key in [
            "PATH",
            "HOME",
            "USER",
            "LOGNAME",
            "TMPDIR",
            "TERM",
            "LANG",
            "LC_ALL",
            "CLAUDE_CONFIG_DIR",
            "ANTHROPIC_API_KEY",
            "ANTHROPIC_BASE_URL",
            "ANTHROPIC_AUTH_TOKEN",
            "CLAUDE_CODE_USE_BEDROCK",
            "CLAUDE_CODE_USE_VERTEX",
            "CLAUDE_CODE_USE_FOUNDRY",
            "NESSION_SESSION_ID",
            "NESSION_SESSION_INSTANCE_ID",
            "NESSION_RUNTIME_SESSION_ID",
            "NESSION_RUNTIME_BINDING_FILE",
            "NESSION_RUNTIME_BINDING_HISTORY",
        ] {
            if !is_forwarded_session_env_key(key) {
                continue;
            }
            if let Ok(Some(value)) = ops.inherited_environment(&pane.session_id, key).await {
                if !value.is_empty() {
                    env.push((key.to_string(), value));
                }
            }
        }

        Ok(ClaudeLaunchContext {
            session: target.session.clone(),
            instance_id,
            cwd,
            binary,
            config_dir,
            scope,
            env,
        })
    }

    async fn history_root(&self, scope: &HistoryScope) -> Result<PathBuf, Refusal> {
        self.unseal_scope(scope)
    }

    async fn load_restart_record(
        &self,
        session: &SessionRef,
        session_instance_id: &str,
    ) -> Option<ClaudeManagedRestartRecord> {
        let dir = self.runtimes_dir.as_deref()?;
        read_record(dir, session, session_instance_id)
    }

    async fn save_restart_record(&self, record: &ClaudeManagedRestartRecord) {
        if let Some(dir) = self.runtimes_dir.as_deref() {
            if let Err(err) = write_record(dir, record) {
                tracing::warn!(
                    session = %record.session.session,
                    error = %err,
                    "claude: failed to persist managed restart metadata"
                );
            } else {
                nession_claude_code::restart_state::prune_stale_for_session(
                    dir,
                    &record.session,
                    &record.session_instance_id,
                );
            }
        }
    }

    async fn clear_restart_record(&self, session: &SessionRef, session_instance_id: &str) {
        if let Some(dir) = self.runtimes_dir.as_deref() {
            delete_record(dir, session, session_instance_id);
        }
    }

    fn on_lifecycle_event(
        &self,
        session: &SessionRef,
        session_instance_id: &str,
        event: ClaudeLifecycleEvent,
    ) {
        let Some(producer) = self.event_producer.as_ref() else {
            return;
        };
        let now_ms = Utc::now().timestamp_millis();
        match event {
            ClaudeLifecycleEvent::BindingEstablished {
                conversation_id,
                reason,
            } => {
                let _ = producer.observe_binding_established(
                    &session.session,
                    session_instance_id,
                    CLAUDE_PROVIDER_ID,
                    Some(&conversation_id),
                    Some(reason),
                    now_ms,
                );
            }
            ClaudeLifecycleEvent::BindingRestored {
                conversation_id,
                reason,
            } => {
                let _ = producer.observe_binding_restored(
                    &session.session,
                    session_instance_id,
                    CLAUDE_PROVIDER_ID,
                    Some(&conversation_id),
                    Some(reason),
                    now_ms,
                );
            }
            ClaudeLifecycleEvent::BindingInvalidated {
                conversation_id,
                reason,
            } => {
                let _ = producer.observe_binding_invalidated(
                    &session.session,
                    session_instance_id,
                    CLAUDE_PROVIDER_ID,
                    conversation_id.as_deref(),
                    Some(reason),
                    now_ms,
                );
            }
            ClaudeLifecycleEvent::ExecutionSubmitted { execution_ref } => {
                let _ = producer.observe_execution_submitted(
                    &session.session,
                    session_instance_id,
                    CLAUDE_PROVIDER_ID,
                    &execution_ref,
                    None,
                    None,
                    now_ms,
                );
            }
            ClaudeLifecycleEvent::ExecutionStarted { execution_ref } => {
                let _ = producer.observe_execution_started(
                    &session.session,
                    session_instance_id,
                    CLAUDE_PROVIDER_ID,
                    &execution_ref,
                    None,
                    None,
                    now_ms,
                );
            }
            ClaudeLifecycleEvent::ExecutionCompleted { execution_ref } => {
                let _ = producer.observe_execution_completed(
                    &session.session,
                    session_instance_id,
                    CLAUDE_PROVIDER_ID,
                    &execution_ref,
                    None,
                    None,
                    now_ms,
                );
            }
            ClaudeLifecycleEvent::ExecutionInterrupted {
                execution_ref,
                reason,
            } => {
                let _ = producer.observe_execution_interrupted(
                    &session.session,
                    session_instance_id,
                    CLAUDE_PROVIDER_ID,
                    &execution_ref,
                    Some(reason),
                    None,
                    None,
                    now_ms,
                );
            }
            ClaudeLifecycleEvent::ExecutionFailed {
                execution_ref,
                summary,
            } => {
                producer.observe_native_workload(
                    &session.session,
                    session_instance_id,
                    NativeWorkloadObservation::Failed {
                        source_kind: SessionEventSourceKind::Provider,
                        provider_id: Some(CLAUDE_PROVIDER_ID.to_string()),
                        execution_ref: Some(execution_ref),
                        summary,
                    },
                    now_ms,
                );
            }
            ClaudeLifecycleEvent::AttentionRequired {
                request_id,
                tool_name,
                summary,
            } => {
                producer.observe_native_workload(
                    &session.session,
                    session_instance_id,
                    NativeWorkloadObservation::HumanBlocker {
                        source_kind: SessionEventSourceKind::Provider,
                        provider_id: CLAUDE_PROVIDER_ID.to_string(),
                        blocker_key: format!("claude:perm:{request_id}"),
                        reason: SessionAttentionReason::Approval,
                        severity: SessionAttentionSeverity::Urgent,
                        title: format!("Claude permission required: {tool_name}"),
                        summary,
                        reference: Some(request_id),
                        execution_ref: None,
                    },
                    now_ms,
                );
            }
            ClaudeLifecycleEvent::AttentionResolved => {
                producer.observe_native_workload(
                    &session.session,
                    session_instance_id,
                    NativeWorkloadObservation::Idle {
                        source_kind: SessionEventSourceKind::Provider,
                        provider_id: Some(CLAUDE_PROVIDER_ID.to_string()),
                        execution_ref: None,
                        completed_turn: false,
                    },
                    now_ms,
                );
            }
        }
    }
}

#[async_trait]
impl HistoryScopeResolver for ClaudeSessionHost {
    async fn resolve(
        &self,
        agent_id: &str,
        provider_id: &str,
        selector: HistorySelector<'_>,
    ) -> Result<HistoryScope, Refusal> {
        if provider_id != CLAUDE_PROVIDER_ID {
            return Err(Refusal::NotFound);
        }
        match selector {
            HistorySelector::Default => {
                let dir = self.resolve_default_config_dir().await?;
                self.seal_scope(agent_id, &dir)
            }
            HistorySelector::Session(session) => {
                self.verify_user()?;
                if session.agent_id != agent_id {
                    return Err(Refusal::Forbidden);
                }
                let dir = self.resolve_session_config_dir(&session.session).await?;
                self.seal_scope(agent_id, &dir)
            }
            HistorySelector::Explicit(scope_id) => {
                let scope = HistoryScope {
                    agent_id: agent_id.to_string(),
                    provider_id: CLAUDE_PROVIDER_ID.to_string(),
                    storage_scope_id: scope_id.to_string(),
                };
                let _ = self.unseal_scope(&scope)?;
                Ok(scope)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scope_seal_and_unseal_round_trips_and_rejects_foreign_agent() {
        let dir = tempfile::tempdir().expect("tempdir");
        let key = load_or_create_scope_key(&dir.path().join("claude-scope-key")).expect("key");
        let tmux = Arc::new(SessionManager::new());
        let host = ClaudeSessionHost::new(tmux, Some(key), None);
        let config_dir = dir.path().join(".claude");
        std::fs::create_dir_all(&config_dir).expect("mkdir");

        let scope = host.seal_scope("agent-1", &config_dir).expect("seal");
        assert_eq!(scope.provider_id, CLAUDE_PROVIDER_ID);
        assert_eq!(
            host.unseal_scope(&scope).expect("unseal"),
            config_dir.canonicalize().expect("canon")
        );

        let mut foreign = scope;
        foreign.agent_id = "agent-other".into();
        assert_eq!(host.unseal_scope(&foreign), Err(Refusal::Forbidden));
    }

    #[test]
    fn resolve_config_dir_rejects_relative_and_prefers_explicit_config_dir() {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = dir.path().join("home");
        let custom = dir.path().join("custom");
        assert_eq!(
            resolve_config_dir_from_env(Some(home.clone()), Some(custom.clone())).unwrap(),
            custom
        );
        assert_eq!(
            resolve_config_dir_from_env(Some(home.clone()), None).unwrap(),
            home.join(".claude")
        );
        assert_eq!(
            resolve_config_dir_from_env(Some(home), Some(PathBuf::from("relative"))),
            Err(Refusal::Forbidden)
        );
    }

    #[test]
    fn lifecycle_events_forward_to_session_event_outbox() {
        use crate::session::events::SessionEventOutbox;
        use nession_protocol::contracts::session::v1::SessionEventType;

        let outbox = SessionEventOutbox::in_memory("agent-1");
        let producer = Arc::new(SessionEventProducer::new(Arc::clone(&outbox)));
        let tmux = Arc::new(SessionManager::new());
        let host = ClaudeSessionHost::new(tmux, None, Some(producer));
        let session = SessionRef {
            agent_id: "agent-1".into(),
            session: "claude-ev".into(),
        };

        host.on_lifecycle_event(
            &session,
            "inst-1",
            ClaudeLifecycleEvent::BindingEstablished {
                conversation_id: "conv-1".into(),
                reason: "enter_new_ready",
            },
        );
        host.on_lifecycle_event(
            &session,
            "inst-1",
            ClaudeLifecycleEvent::BindingRestored {
                conversation_id: "conv-1".into(),
                reason: "enter_resume_ready",
            },
        );
        host.on_lifecycle_event(
            &session,
            "inst-1",
            ClaudeLifecycleEvent::ExecutionSubmitted {
                execution_ref: "turn-0".into(),
            },
        );
        host.on_lifecycle_event(
            &session,
            "inst-1",
            ClaudeLifecycleEvent::ExecutionStarted {
                execution_ref: "turn-0".into(),
            },
        );
        host.on_lifecycle_event(
            &session,
            "inst-1",
            ClaudeLifecycleEvent::ExecutionCompleted {
                execution_ref: "turn-1".into(),
            },
        );
        host.on_lifecycle_event(
            &session,
            "inst-1",
            ClaudeLifecycleEvent::ExecutionInterrupted {
                execution_ref: "turn-2".into(),
                reason: "stream_json_interrupted",
            },
        );
        host.on_lifecycle_event(
            &session,
            "inst-1",
            ClaudeLifecycleEvent::AttentionRequired {
                request_id: "perm-1".into(),
                tool_name: "Bash".into(),
                summary: "Approval required for Bash".into(),
            },
        );
        host.on_lifecycle_event(&session, "inst-1", ClaudeLifecycleEvent::AttentionResolved);
        host.on_lifecycle_event(
            &session,
            "inst-1",
            ClaudeLifecycleEvent::BindingInvalidated {
                conversation_id: Some("conv-1".into()),
                reason: "stream_json_exited",
            },
        );

        let batch = outbox.next_ready_batch(32);
        let types: Vec<SessionEventType> = batch.iter().map(|e| e.event_type).collect();
        assert!(types.contains(&SessionEventType::BindingEstablished));
        assert!(types.contains(&SessionEventType::BindingRestored));
        assert!(types.contains(&SessionEventType::ExecutionSubmitted));
        assert!(types.contains(&SessionEventType::ExecutionStarted));
        assert!(types.contains(&SessionEventType::ExecutionCompleted));
        assert!(types.contains(&SessionEventType::ExecutionInterrupted));
        assert!(types.contains(&SessionEventType::AttentionRequired));
        assert!(types.contains(&SessionEventType::AttentionResolved));
        assert!(types.contains(&SessionEventType::BindingInvalidated));
        assert!(batch
            .iter()
            .all(|e| e.source.provider_id.as_deref() == Some(CLAUDE_PROVIDER_ID)));
    }

    #[tokio::test]
    async fn claude_provider_and_legacy_reader_share_authorized_storage_without_duplication() {
        use nession_coding_agent::{ConversationRef, Provider};

        let dir = tempfile::tempdir().expect("tempdir");
        let config_dir = dir.path().join(".claude");
        let project_dir = config_dir.join("projects").join("-tmp-work");
        std::fs::create_dir_all(&project_dir).expect("mkdir project");
        let conv_id = "11111111-2222-3333-4444-555555555555";
        let transcript = project_dir.join(format!("{conv_id}.jsonl"));
        std::fs::write(
            &transcript,
            concat!(
                r#"{"type":"user","uuid":"u1","timestamp":"2026-12-25T10:00:00Z","cwd":"/tmp/work","sessionId":"11111111-2222-3333-4444-555555555555","message":{"role":"user","content":"hello shared"}}"#,
                "\n",
                r#"{"type":"assistant","uuid":"a1","timestamp":"2026-12-25T10:00:01Z","cwd":"/tmp/work","sessionId":"11111111-2222-3333-4444-555555555555","message":{"role":"assistant","content":[{"type":"text","text":"hi from single owner"}]}}"#,
                "\n"
            ),
        )
        .expect("write transcript");

        let key = load_or_create_scope_key(&dir.path().join("claude-scope-key")).expect("key");
        let tmux = Arc::new(SessionManager::new());
        let host = Arc::new(ClaudeSessionHost::new(Arc::clone(&tmux), Some(key), None));
        let provider = ClaudeProvider::new(host.clone());
        let scope = host.seal_scope("agent-1", &config_dir).expect("seal");

        let common_list = provider.conversations(&scope).await.expect("list");
        assert!(common_list
            .items
            .iter()
            .any(|c| c.conversation_ref.provider_conversation_id == conv_id));
        let common_msgs = provider
            .messages(&ConversationRef {
                scope,
                provider_conversation_id: conv_id.to_string(),
            })
            .await
            .expect("messages");
        assert_eq!(common_msgs.items.len(), 2);

        // Legacy `ClaudeCodeAgentExtension` / `ClaudeConversationReader` reads the
        // exact same canonical transcript via Session-scoped `CLAUDE_CONFIG_DIR`
        // without touching process environment variables.
        struct StaticSessionContext {
            config_dir: String,
        }

        #[async_trait]
        impl SessionContext for StaticSessionContext {
            async fn session_cwd(&self, _session_id: &str) -> Option<String> {
                Some("/tmp/work".to_string())
            }

            async fn session_claude_config(
                &self,
                _session_id: &str,
            ) -> Option<nession_claude_code::session_context::SessionClaudeConfig> {
                Some(nession_claude_code::session_context::SessionClaudeConfig {
                    config_dir: Some(self.config_dir.clone()),
                    ..Default::default()
                })
            }

            async fn session_claude_active(&self, _session_id: &str) -> Option<bool> {
                Some(false)
            }

            async fn session_claude_binding(
                &self,
                _session_id: &str,
            ) -> Option<nession_claude_code::binding::Binding> {
                None
            }
        }

        let reader = nession_claude_code::agent::ClaudeCodeAgentExtension::new(Arc::new(
            StaticSessionContext {
                config_dir: config_dir.to_string_lossy().into_owned(),
            },
        ));
        let legacy_msgs = reader
            .read_resource_messages(
                nession_claude_code::conversation_reader::ResourceMessagesRequest {
                    conversation_id: conv_id.to_string(),
                    session_hint: Some("agent-1:shared".into()),
                    cursor: None,
                    limit: Some(50),
                },
            )
            .await;
        assert_eq!(
            legacy_msgs.state,
            nession_claude_code::conversation_reader::ResourceReadState::Ready
        );
        assert_eq!(legacy_msgs.items.len(), 2);
    }
}
