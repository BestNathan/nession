//! Native Session execution boundary and authorized storage scope resolver for
//! the AGY Coding Agent provider (#5416).
//!
//! ## Ownership
//!
//! - Uses the Agent's canonical `ProcessTable` + `process_start` owner for real
//!   OS process identity (no synthetic PID, no `argv`/`environ` dumps).
//! - Seals authorized native AGY storage roots (and optional account alias
//!   bindings) into opaque `HistoryScope` IDs using a private persistent
//!   AES-256-SIV key (`$NESSION_HOME/agent/agy-scope-key`).
//! - Revalidates explicit scopes against account enrollment/revocation and root
//!   containment on every use, including after Agent service recreation.
//! - Fails closed on unsupported Sandbox contexts and unproven account ENV
//!   isolation (never silently falls back to default `$HOME/.gemini/antigravity-cli`).

use std::{
    ffi::OsStr,
    io::{Read, Write},
    os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::Arc,
};

use aes_siv::{
    aead::{Aead, KeyInit, Payload},
    Aes256SivAead, Nonce,
};
use async_trait::async_trait;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use nession_agy::{
    accounts::{AccountState, NATIVE_APP_DATA_DIR_ENV_KEY, NATIVE_GEMINI_DIR_ENV_KEY},
    agent::{AgyAgentExtension, AGY_ACCOUNT_ENV_KEY},
    binding::{parse_hook_payload, AgyHookEvidence},
    conversations::{
        list_conversations_via_cli, ParsedConversationList, CONVERSATION_LIST_CEILING,
    },
    process::{is_agy_command, ObservedAgyProcess},
    provider::{
        agy_runtime_reference, AgyControlMode, AgyHost, AgyLaunchContext, AgyObservedProcess,
        AgyObservedSession, AgyProvider, AgyWindow, AGY_CONTROL_MODE_ENV_KEY, AGY_PROVIDER_ID,
    },
    security::{agy_app_data_root, validate_app_data_root},
};
use nession_coding_agent::{
    EnterTarget, HistoryScope, HistoryScopeResolver, HistorySelector, Provider, Refusal, SessionRef,
};
use nession_protocol::contracts::sandbox::v1::SandboxContextStatus;
use nession_tmux::ops::{NewWindow, PaneSummary};
use rand::{rngs::OsRng, RngCore};
use serde::{Deserialize, Serialize};

use crate::{
    session::process_discovery::{process_start, ProcessTable},
    tmux::manager::SessionManager,
};

const RUNTIME_WINDOW_NAME: &str = "nession-agy-runtime";
const MAX_HOOK_HISTORY_LINES: usize = 128;
const SCOPE_NONCE: [u8; 16] = [0; 16];
const MAX_SCOPE_PAYLOAD_BYTES: usize = 8192;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SealedAgyScope {
    root: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    account_alias: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    account_fingerprint: Option<String>,
}

/// Compose the AGY [`Provider`] and its [`HistoryScopeResolver`], sharing the
/// Agent's single [`AgyAgentExtension`] instance.
pub(crate) fn integration(
    tmux: Arc<SessionManager>,
    agy_extension: Arc<AgyAgentExtension>,
) -> (Arc<dyn Provider>, Arc<dyn HistoryScopeResolver>) {
    let key = nession_common::paths::agent_dir()
        .ok()
        .and_then(|dir| load_or_create_scope_key(&dir.join("agy-scope-key")).ok());
    let host = Arc::new(AgySessionHost::new(tmux, agy_extension, key));
    (Arc::new(AgyProvider::new(host.clone())), host)
}

pub(crate) struct AgySessionHost {
    tmux: Arc<SessionManager>,
    agy_extension: Arc<AgyAgentExtension>,
    scope_key: Option<Aes256SivAead>,
}

fn uid() -> u32 {
    // SAFETY: geteuid reads the current process effective UID.
    unsafe { libc::geteuid() }
}

fn scope_aad(agent: &str) -> Vec<u8> {
    let mut aad = b"nession agy native storage v1\0".to_vec();
    aad.extend(uid().to_be_bytes());
    aad.extend(agent.as_bytes());
    aad
}

fn load_or_create_scope_key(path: &Path) -> std::io::Result<Aes256SivAead> {
    const KEY_SIZE: usize = 64;
    let read_key = || {
        let mut file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file()
            || metadata.len() != KEY_SIZE as u64
            || metadata.uid() != uid()
            || metadata.mode() & 0o077 != 0
        {
            return Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
        }
        let mut key = [0; KEY_SIZE];
        file.read_exact(&mut key)?;
        Ok(Aes256SivAead::new((&key).into()))
    };
    match read_key() {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        result => return result,
    }
    let parent = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    let mut key = [0; KEY_SIZE];
    OsRng.fill_bytes(&mut key);
    file.write_all(&key)?;
    file.as_file().sync_all()?;
    match file.persist_noclobber(path) {
        Ok(_) => Ok(Aes256SivAead::new((&key).into())),
        Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => read_key(),
        Err(error) => Err(error.error),
    }
}

fn resolve_agy_binary(path: &OsStr, cwd: &Path) -> Option<PathBuf> {
    std::env::split_paths(path).find_map(|dir| {
        let candidate = cwd.join(dir).join("agy");
        let candidate = candidate.canonicalize().ok()?;
        let metadata = candidate.metadata().ok()?;
        (metadata.is_file() && metadata.permissions().mode() & 0o111 != 0).then_some(candidate)
    })
}

fn window_of(pane: &PaneSummary) -> Option<AgyWindow> {
    if pane.window_linked {
        return None;
    }
    let pid = pane.pane_pid?;
    Some(AgyWindow {
        id: pane.window_id.clone(),
        pane: pane.pane_id.clone(),
        pid,
        start: process_start(pid)?,
    })
}

fn read_hook_events(path: &Path, instance_id: &str) -> Vec<AgyHookEvidence> {
    let Ok(content) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
    let lines: Vec<&str> = content.lines().filter(|l| !l.trim().is_empty()).collect();
    let start = lines.len().saturating_sub(MAX_HOOK_HISTORY_LINES);
    lines
        .get(start..)
        .unwrap_or_default()
        .iter()
        .filter_map(|line| parse_hook_payload(line.as_bytes(), instance_id, now_ms).ok())
        .collect()
}

fn resolve_effective_root_from_env(
    home: Option<PathBuf>,
    app_data_dir: Option<PathBuf>,
    gemini_dir: Option<PathBuf>,
) -> Result<PathBuf, Refusal> {
    let raw = if let Some(dir) = app_data_dir {
        dir
    } else if let Some(gem) = gemini_dir {
        gem.join("antigravity-cli")
    } else if let Some(h) = home {
        agy_app_data_root(&h)
    } else {
        return Err(Refusal::Unavailable);
    };
    validate_app_data_root(&raw).map_err(|_| Refusal::Forbidden)
}

impl AgySessionHost {
    pub(crate) fn new(
        tmux: Arc<SessionManager>,
        agy_extension: Arc<AgyAgentExtension>,
        scope_key: Option<Aes256SivAead>,
    ) -> Self {
        Self {
            tmux,
            agy_extension,
            scope_key,
        }
    }

    fn verify_user(&self) -> Result<(), Refusal> {
        let socket =
            std::fs::symlink_metadata(self.tmux.socket_path()).map_err(|_| Refusal::Unavailable)?;
        if !socket.file_type().is_socket() || socket.uid() != uid() {
            return Err(Refusal::Forbidden);
        }
        Ok(())
    }

    fn seal_scope(
        &self,
        agent: &str,
        root: &Path,
        account_alias: Option<String>,
        account_fingerprint: Option<String>,
    ) -> Result<HistoryScope, Refusal> {
        let root_str = root.to_str().ok_or(Refusal::Unsupported)?.to_string();
        let payload_bytes = serde_json::to_vec(&SealedAgyScope {
            root: root_str,
            account_alias,
            account_fingerprint,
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
            provider_id: AGY_PROVIDER_ID.to_string(),
            storage_scope_id: URL_SAFE_NO_PAD.encode(sealed),
        })
    }

    fn unseal_and_revalidate_scope(&self, scope: &HistoryScope) -> Result<PathBuf, Refusal> {
        if scope.provider_id != AGY_PROVIDER_ID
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
        let parsed: SealedAgyScope =
            serde_json::from_slice(&plaintext).map_err(|_| Refusal::Forbidden)?;
        let root =
            validate_app_data_root(Path::new(&parsed.root)).map_err(|_| Refusal::Forbidden)?;

        // Revalidate account authorization if this scope was account-bound.
        if let Some(alias) = parsed.account_alias.as_deref() {
            let store = self
                .agy_extension
                .account_store()
                .map_err(|_| Refusal::Forbidden)?;
            let active = std::collections::BTreeSet::new();
            let meta = store
                .get_account(alias, &active)
                .map_err(|_| Refusal::Forbidden)?
                .ok_or(Refusal::Forbidden)?;
            if matches!(meta.state, AccountState::Revoked | AccountState::LoggedOut) {
                return Err(Refusal::Forbidden);
            }
            if let Some(expected_fp) = parsed.account_fingerprint.as_deref() {
                if meta.updated_at != expected_fp {
                    return Err(Refusal::Forbidden);
                }
            }
        }

        Ok(root)
    }

    async fn native_session(
        &self,
        session: &SessionRef,
    ) -> Result<(String, String, Vec<PaneSummary>), Refusal> {
        let panes = self
            .tmux
            .list_panes()
            .await
            .map_err(|_| Refusal::Unavailable)?;
        let mut panes: Vec<_> = panes
            .into_iter()
            .filter(|pane| pane.session_name == session.session)
            .collect();
        let native = panes.first().ok_or(Refusal::NotFound)?.session_id.clone();
        self.verify_user()?;
        let instance = self
            .tmux
            .observed_instance_id(&native)
            .await
            .map_err(|_| Refusal::Unavailable)?
            .ok_or(Refusal::Conflict)?;
        if panes
            .iter()
            .any(|pane| pane.session_id != native || pane.window_linked)
            || panes.len() > 64
        {
            return Err(Refusal::Conflict);
        }
        panes.sort_unstable_by(|a, b| a.pane_id.cmp(&b.pane_id));
        Ok((native, instance, panes))
    }

    async fn resolve_session_storage(
        &self,
        native_session_id: &str,
        session_name: &str,
        instance_id: &str,
    ) -> Result<(PathBuf, Option<String>, Option<String>), Refusal> {
        let sandbox = self
            .tmux
            .observed_sandbox_context(session_name)
            .await
            .map_err(|_| Refusal::Unavailable)?;
        if sandbox.status != SandboxContextStatus::Outside || !sandbox.sandbox_panes.is_empty() {
            return Err(Refusal::Unsupported);
        }
        if sandbox.scope.session_instance_id.as_deref() != Some(instance_id) {
            return Err(Refusal::Conflict);
        }

        let ops = self.tmux.tmux_dep().ops();
        let home = ops
            .inherited_environment(native_session_id, "HOME")
            .await
            .map_err(|_| Refusal::Unavailable)?
            .map(PathBuf::from);
        let app_data_dir = ops
            .inherited_environment(native_session_id, NATIVE_APP_DATA_DIR_ENV_KEY)
            .await
            .map_err(|_| Refusal::Unavailable)?
            .filter(|v| !v.trim().is_empty())
            .map(PathBuf::from);
        let gemini_dir = ops
            .inherited_environment(native_session_id, NATIVE_GEMINI_DIR_ENV_KEY)
            .await
            .map_err(|_| Refusal::Unavailable)?
            .filter(|v| !v.trim().is_empty())
            .map(PathBuf::from);
        let selected_account = ops
            .inherited_environment(native_session_id, AGY_ACCOUNT_ENV_KEY)
            .await
            .map_err(|_| Refusal::Unavailable)?
            .filter(|v| !v.trim().is_empty());

        if let Some(alias) = selected_account {
            // Account-scoped storage: must exist, not be revoked, and have an
            // explicit isolated native root distinct from default HOME root.
            let store = self
                .agy_extension
                .account_store()
                .map_err(|_| Refusal::Forbidden)?;
            let active = std::collections::BTreeSet::new();
            let meta = store
                .get_account(&alias, &active)
                .map_err(|_| Refusal::Forbidden)?
                .ok_or(Refusal::Forbidden)?;
            if matches!(meta.state, AccountState::Revoked | AccountState::LoggedOut) {
                return Err(Refusal::Forbidden);
            }
            let explicit_root = match (app_data_dir, gemini_dir) {
                (Some(d), _) => validate_app_data_root(&d).map_err(|_| Refusal::Forbidden)?,
                (None, Some(g)) => validate_app_data_root(&g.join("antigravity-cli"))
                    .map_err(|_| Refusal::Forbidden)?,
                (None, None) => {
                    // Fail closed: never silently fall back to shared default
                    // HOME/.gemini/antigravity-cli when an account is selected!
                    return Err(Refusal::Forbidden);
                }
            };
            if let Some(h) = home.as_ref() {
                let default_root = agy_app_data_root(h);
                if explicit_root == default_root {
                    return Err(Refusal::Forbidden);
                }
            }
            return Ok((explicit_root, Some(alias), Some(meta.updated_at)));
        }

        let root = resolve_effective_root_from_env(home, app_data_dir, gemini_dir)?;
        Ok((root, None, None))
    }

    fn default_root(&self) -> Result<PathBuf, Refusal> {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let app_data_dir = std::env::var_os(NATIVE_APP_DATA_DIR_ENV_KEY)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        let gemini_dir = std::env::var_os(NATIVE_GEMINI_DIR_ENV_KEY)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        resolve_effective_root_from_env(home, app_data_dir, gemini_dir)
    }

    async fn same_session(
        &self,
        context: &AgyLaunchContext,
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
        Ok(instance.as_deref() == Some(context.instance_id.as_str()))
    }

    fn owns_window(context: &AgyLaunchContext, panes: &[PaneSummary], window: &AgyWindow) -> bool {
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
impl HistoryScopeResolver for AgySessionHost {
    async fn resolve(
        &self,
        agent_id: &str,
        provider_id: &str,
        selector: HistorySelector<'_>,
    ) -> Result<HistoryScope, Refusal> {
        if provider_id != AGY_PROVIDER_ID {
            return Err(Refusal::Unsupported);
        }
        match selector {
            HistorySelector::Default => {
                let root = self.default_root()?;
                self.seal_scope(agent_id, &root, None, None)
            }
            HistorySelector::Session(session) => {
                if session.agent_id != agent_id {
                    return Err(Refusal::Forbidden);
                }
                let (native, instance, _) = self.native_session(session).await?;
                let (root, alias, fp) = self
                    .resolve_session_storage(&native, &session.session, &instance)
                    .await?;
                self.seal_scope(agent_id, &root, alias, fp)
            }
            HistorySelector::Explicit(scope_id) => {
                let scope = HistoryScope {
                    agent_id: agent_id.to_string(),
                    provider_id: AGY_PROVIDER_ID.to_string(),
                    storage_scope_id: scope_id.to_string(),
                };
                self.unseal_and_revalidate_scope(&scope)?;
                Ok(scope)
            }
        }
    }
}

#[async_trait]
impl AgyHost for AgySessionHost {
    async fn discover(&self, session: &SessionRef) -> Result<AgyObservedSession, Refusal> {
        let (native, instance, panes) = self.native_session(session).await?;
        let ops = self.tmux.tmux_dep().ops();

        let hook_log_path = ops
            .inherited_environment(&native, "NESSION_AGY_BINDING_HISTORY")
            .await
            .ok()
            .flatten()
            .filter(|v| !v.trim().is_empty())
            .map(PathBuf::from);
        let os_user = ops
            .inherited_environment(&native, "USER")
            .await
            .ok()
            .flatten()
            .filter(|v| !v.trim().is_empty());

        let (authorized_app_data_root, scope) = match self
            .resolve_session_storage(&native, &session.session, &instance)
            .await
        {
            Ok((root, alias, fp)) => {
                let scope = self.seal_scope(&session.agent_id, &root, alias, fp).ok();
                (Some(root), scope)
            }
            Err(_) => (None, None),
        };

        let (inventory_complete, processes) = tokio::task::spawn_blocking({
            let session = session.clone();
            let instance = instance.clone();
            let os_user = os_user.clone();
            move || {
                let Some(table) = ProcessTable::observe() else {
                    return (false, Vec::new());
                };
                let mut complete = true;
                let mut found = Vec::new();
                for pane in panes {
                    let Some(window) = window_of(&pane) else {
                        complete = false;
                        continue;
                    };
                    let Some(executables) = table.pane_executables(window.pid) else {
                        complete = false;
                        continue;
                    };
                    if process_start(window.pid) != Some(window.start) {
                        complete = false;
                        continue;
                    }
                    for proc_exec in executables {
                        let Some(name) = proc_exec.path.file_name().and_then(OsStr::to_str) else {
                            continue;
                        };
                        if !is_agy_command(name) {
                            continue;
                        }
                        let runtime_ref = agy_runtime_reference(
                            &session,
                            &instance,
                            &window.pane,
                            proc_exec.pid,
                            proc_exec.start,
                        );
                        let start_time_ms = Some(
                            proc_exec
                                .start
                                .0
                                .saturating_mul(1_000)
                                .saturating_add(proc_exec.start.1 / 1_000_000),
                        );
                        found.push(AgyObservedProcess {
                            process: ObservedAgyProcess {
                                pid: proc_exec.pid,
                                ppid: Some(window.pid),
                                start_time_ms,
                                command_name: name.to_string(),
                                os_user: os_user.clone(),
                                cwd: None,
                                is_foreground: pane.pane_active && pane.window_active,
                            },
                            pane_id: window.pane.clone(),
                            window_id: window.id.clone(),
                            start: proc_exec.start,
                            runtime_ref,
                        });
                    }
                }
                (complete, found)
            }
        })
        .await
        .map_err(|_| Refusal::Unavailable)?;

        // Re-verify Session incarnation after process table inspection.
        let (current_native, current_instance, _) = self.native_session(session).await?;
        if current_native != native || current_instance != instance {
            return Err(Refusal::Conflict);
        }

        let hook_events = hook_log_path
            .as_deref()
            .map(|p| read_hook_events(p, &instance))
            .unwrap_or_default();

        Ok(AgyObservedSession {
            session_instance_id: instance,
            inventory_complete,
            processes,
            hook_events,
            authorized_app_data_root,
            scope,
        })
    }

    async fn launch_context(&self, target: &EnterTarget) -> Result<AgyLaunchContext, Refusal> {
        let sandbox = self
            .tmux
            .observed_sandbox_context(&target.session.session)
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
        let panes = self
            .tmux
            .list_panes()
            .await
            .map_err(|_| Refusal::Unavailable)?;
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
        let cwd_str = self
            .tmux
            .get_pane_cwd(&anchor.pane)
            .await
            .map_err(|_| Refusal::Unavailable)?;
        let cwd = PathBuf::from(&cwd_str);
        if !cwd.is_absolute() {
            return Err(Refusal::Unavailable);
        }
        self.verify_user()?;

        let ops = self.tmux.tmux_dep().ops();
        let control_mode_raw = ops
            .inherited_environment(&pane.session_id, AGY_CONTROL_MODE_ENV_KEY)
            .await
            .map_err(|_| Refusal::Unavailable)?;
        let control_mode = AgyControlMode::parse_env(control_mode_raw.as_deref())?;

        let path = ops
            .inherited_environment(&pane.session_id, "PATH")
            .await
            .map_err(|_| Refusal::Unavailable)?
            .ok_or(Refusal::Unavailable)?;
        let binary = resolve_agy_binary(OsStr::new(&path), &cwd).ok_or(Refusal::Unavailable)?;

        let (app_data_root, alias, fp) = self
            .resolve_session_storage(
                &pane.session_id,
                &target.session.session,
                &target.expected_session_instance_id,
            )
            .await?;
        let scope = self.seal_scope(&target.session.agent_id, &app_data_root, alias, fp)?;

        // Collect bounded, explicit environment for managed ACP launch.
        let mut env = Vec::new();
        for key in [
            "PATH",
            "HOME",
            "USER",
            "TMPDIR",
            "LANG",
            "LC_ALL",
            NATIVE_APP_DATA_DIR_ENV_KEY,
            NATIVE_GEMINI_DIR_ENV_KEY,
            "AGY_CLI_FORCE_FILE_TOKEN_STORAGE",
            "NESSION_SESSION_ID",
            "NESSION_SESSION_INSTANCE_ID",
            "NESSION_AGY_BINDING_HISTORY",
        ] {
            if let Ok(Some(val)) = ops.inherited_environment(&pane.session_id, key).await {
                if !val.is_empty() {
                    env.push((key.to_string(), val));
                }
            }
        }

        // If the authorized app_data_root differs from default `$HOME/.gemini/antigravity-cli`,
        // pass explicit `--gemini-dir` and `--app-data-dir` to `agy acp` so the
        // managed ACP child uses the exact authorized root.
        let mut acp_extra_args = Vec::new();
        if let Some(parent) = app_data_root.parent() {
            if let Some(leaf) = app_data_root.file_name().and_then(OsStr::to_str) {
                let home_default = env
                    .iter()
                    .find(|(k, _)| k == "HOME")
                    .map(|(_, v)| agy_app_data_root(Path::new(v)));
                if home_default.as_deref() != Some(app_data_root.as_path()) {
                    acp_extra_args.push("--gemini-dir".to_string());
                    acp_extra_args.push(parent.to_string_lossy().to_string());
                    acp_extra_args.push("--app-data-dir".to_string());
                    acp_extra_args.push(leaf.to_string());
                }
            }
        }

        let context = AgyLaunchContext {
            session: target.session.clone(),
            instance_id: target.expected_session_instance_id.clone(),
            native_session_id: pane.session_id.clone(),
            cwd,
            binary,
            app_data_root,
            scope,
            control_mode,
            env,
            acp_extra_args,
        };
        if !self.same_session(&context, &panes).await? {
            return Err(Refusal::Conflict);
        }
        Ok(context)
    }

    async fn history_root(&self, scope: &HistoryScope) -> Result<PathBuf, Refusal> {
        self.unseal_and_revalidate_scope(scope)
    }

    async fn launch_tui_window(
        &self,
        context: &AgyLaunchContext,
        args: Vec<String>,
    ) -> Result<AgyWindow, Refusal> {
        let mut command = Vec::with_capacity(args.len() + 1);
        command.push(context.binary.to_string_lossy().to_string());
        command.extend(args);
        let ops = self.tmux.tmux_dep().ops();
        let created = ops
            .new_window(&NewWindow {
                session_name: context.native_session_id.clone(),
                name: RUNTIME_WINDOW_NAME.to_string(),
                working_dir: context.cwd.to_string_lossy().to_string(),
                env: Vec::new(),
                command,
            })
            .await
            .map_err(|_| Refusal::Unavailable)?;
        let panes = self
            .tmux
            .list_panes()
            .await
            .map_err(|_| Refusal::Unavailable)?;
        let pane = panes
            .iter()
            .find(|p| p.window_id == created.window_id && p.session_id == context.native_session_id)
            .ok_or(Refusal::Unavailable)?;
        window_of(pane).ok_or(Refusal::Unavailable)
    }

    async fn window_exists(
        &self,
        context: &AgyLaunchContext,
        window: &AgyWindow,
    ) -> Result<bool, Refusal> {
        let panes = self
            .tmux
            .list_panes()
            .await
            .map_err(|_| Refusal::Unavailable)?;
        if !self.same_session(context, &panes).await? {
            return Ok(false);
        }
        Ok(Self::owns_window(context, &panes, window))
    }

    async fn focus_window(
        &self,
        context: &AgyLaunchContext,
        window: &AgyWindow,
    ) -> Result<(), Refusal> {
        if !self.window_exists(context, window).await? {
            return Err(Refusal::Conflict);
        }
        self.tmux
            .tmux_dep()
            .ops()
            .select_window(&window.id)
            .await
            .map_err(|_| Refusal::Unavailable)
    }

    async fn close_window(
        &self,
        context: &AgyLaunchContext,
        window: &AgyWindow,
    ) -> Result<(), Refusal> {
        let panes = self
            .tmux
            .list_panes()
            .await
            .map_err(|_| Refusal::Unavailable)?;
        if !self.same_session(context, &panes).await? || !Self::owns_window(context, &panes, window)
        {
            return Err(Refusal::Conflict);
        }
        self.tmux
            .tmux_dep()
            .ops()
            .kill_window(&window.id)
            .await
            .map_err(|_| Refusal::Unavailable)
    }

    async fn has_competing_tui_in_scope(&self, scope: &HistoryScope) -> Result<bool, Refusal> {
        let target_root = self.unseal_and_revalidate_scope(scope)?;
        let panes = self
            .tmux
            .list_panes()
            .await
            .map_err(|_| Refusal::Unavailable)?;

        // Collect all live `agy` processes across all Panes on this Agent.
        let agy_sessions: Result<Vec<String>, Refusal> = tokio::task::spawn_blocking(move || {
            let Some(table) = ProcessTable::observe() else {
                // Fail closed when OS process table cannot be verified.
                return Err(Refusal::Unavailable);
            };
            let mut sessions_with_agy = Vec::new();
            for pane in panes {
                let Some(window) = window_of(&pane) else {
                    continue;
                };
                let Some(executables) = table.pane_executables(window.pid) else {
                    // Fail closed if any pane's process tree cannot be inspected.
                    return Err(Refusal::Unavailable);
                };
                let has_agy = executables.iter().any(|p| {
                    p.path
                        .file_name()
                        .and_then(OsStr::to_str)
                        .is_some_and(is_agy_command)
                });
                if has_agy && !sessions_with_agy.contains(&pane.session_id) {
                    sessions_with_agy.push(pane.session_id);
                }
            }
            Ok(sessions_with_agy)
        })
        .await
        .map_err(|_| Refusal::Unavailable)?;

        let sessions_with_agy = match agy_sessions {
            Ok(list) => list,
            Err(_) => return Ok(true), // Fail closed on unobservable process table.
        };

        let ops = self.tmux.tmux_dep().ops();
        for native_sid in sessions_with_agy {
            let home = ops
                .inherited_environment(&native_sid, "HOME")
                .await
                .ok()
                .flatten()
                .map(PathBuf::from);
            let app_data_dir = ops
                .inherited_environment(&native_sid, NATIVE_APP_DATA_DIR_ENV_KEY)
                .await
                .ok()
                .flatten()
                .filter(|v| !v.trim().is_empty())
                .map(PathBuf::from);
            let gemini_dir = ops
                .inherited_environment(&native_sid, NATIVE_GEMINI_DIR_ENV_KEY)
                .await
                .ok()
                .flatten()
                .filter(|v| !v.trim().is_empty())
                .map(PathBuf::from);
            match resolve_effective_root_from_env(home, app_data_dir, gemini_dir) {
                Ok(root) if root == target_root => return Ok(true),
                Err(_) => return Ok(true), // Fail closed if live TUI's root is ambiguous.
                Ok(_) => {}
            }
        }

        Ok(false)
    }

    async fn cli_list_conversations(&self, scope: &HistoryScope) -> Option<ParsedConversationList> {
        let root = self.unseal_and_revalidate_scope(scope).ok()?;
        let path_env = std::env::var_os("PATH")?;
        let binary = resolve_agy_binary(&path_env, Path::new("/"))?;
        // Only invoke `agy conversations list` when `root` matches the default
        // `$HOME/.gemini/antigravity-cli` (since `agy 1.5.32` does not honor
        // `ANTIGRAVITY_APP_DATA_DIR` / `ANTIGRAVITY_GEMINI_DIR` env overrides).
        let home = std::env::var_os("HOME").map(PathBuf::from)?;
        if agy_app_data_root(&home) != root {
            return None;
        }
        let ctx = nession_agy::compat::SessionExecutionContext {
            effective_home: Some(home),
            effective_path: path_env.into_string().ok(),
            effective_cwd: None,
            effective_os_user: std::env::var("USER").ok(),
            sandbox_contained: Some(false),
            env_provenance: Some(nession_agy::compat::EnvProvenance::SessionObserved),
        };
        list_conversations_via_cli(&binary, &ctx, CONVERSATION_LIST_CEILING, true)
            .await
            .ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nession_agy::session_context::AgySessionContext;
    use nession_common::extension::ExtensionContext;

    struct NullAgyContext;

    #[async_trait]
    impl AgySessionContext for NullAgyContext {
        async fn session_snapshot(
            &self,
            _session_id: &str,
        ) -> Option<nession_agy::session_context::AgySessionSnapshot> {
            None
        }
    }

    fn make_host(dir: &Path) -> (AgySessionHost, PathBuf) {
        let key_path = dir.join("agy-scope-key");
        let key = load_or_create_scope_key(&key_path).expect("create scope key");
        let data_dir = dir.join("agy-ext-data");
        std::fs::create_dir_all(&data_dir).expect("create ext data dir");
        let ext_ctx = ExtensionContext::new("agy", data_dir);
        let agy_ext = Arc::new(AgyAgentExtension::with_extension_context(
            Arc::new(NullAgyContext),
            ext_ctx,
        ));
        let tmux = Arc::new(SessionManager::new());
        (AgySessionHost::new(tmux, agy_ext, Some(key)), key_path)
    }

    #[test]
    fn scope_key_creation_reload_and_permission_enforcement() {
        let dir = tempfile::tempdir().expect("tempdir");
        let key_path = dir.path().join("agy-scope-key");
        let _k1 = load_or_create_scope_key(&key_path).expect("create key");
        let _k2 = load_or_create_scope_key(&key_path).expect("reload key");

        // World-readable key must fail closed.
        let mut perms = std::fs::metadata(&key_path).expect("meta").permissions();
        perms.set_mode(0o644);
        std::fs::set_permissions(&key_path, perms).expect("chmod");
        assert!(load_or_create_scope_key(&key_path).is_err());

        // Symlinked key must fail closed.
        let sym_path = dir.path().join("sym-key");
        std::os::unix::fs::symlink(&key_path, &sym_path).expect("symlink");
        assert!(load_or_create_scope_key(&sym_path).is_err());
    }

    #[test]
    fn scope_sealing_survives_restart_and_enforces_account_revocation() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root_a = dir.path().join("root-a");
        std::fs::create_dir_all(&root_a).expect("mkdir root_a");
        let (host1, key_path) = make_host(dir.path());

        // 1. Plain scope seals deterministically and unseals across host recreation.
        let scope_a = host1
            .seal_scope("agent-1", &root_a, None, None)
            .expect("seal scope_a");
        let scope_a_again = host1
            .seal_scope("agent-1", &root_a, None, None)
            .expect("seal scope_a again");
        assert_eq!(scope_a, scope_a_again);

        let key_reloaded = load_or_create_scope_key(&key_path).expect("reload key");
        let host2 = AgySessionHost::new(
            Arc::clone(&host1.tmux),
            Arc::clone(&host1.agy_extension),
            Some(key_reloaded),
        );
        let unsealed = host2
            .unseal_and_revalidate_scope(&scope_a)
            .expect("unseal after restart");
        assert_eq!(
            unsealed,
            std::fs::canonicalize(&root_a).expect("canonical root_a")
        );

        // Wrong agent or wrong provider or tampered token fails closed.
        let mut wrong_agent = scope_a.clone();
        wrong_agent.agent_id = "agent-2".to_string();
        assert_eq!(
            host2.unseal_and_revalidate_scope(&wrong_agent),
            Err(Refusal::Forbidden)
        );
        let mut wrong_provider = scope_a.clone();
        wrong_provider.provider_id = "codex".to_string();
        assert_eq!(
            host2.unseal_and_revalidate_scope(&wrong_provider),
            Err(Refusal::Forbidden)
        );
        let mut tampered = scope_a;
        tampered.storage_scope_id = "not-valid-ciphertext".to_string();
        assert_eq!(
            host2.unseal_and_revalidate_scope(&tampered),
            Err(Refusal::Forbidden)
        );

        // 2. Account-bound scope validates while enrolled and fails closed after removal.
        let store = host1.agy_extension.account_store().expect("account store");
        let enrolled = store
            .enroll_account("work", Some("w@example.com"), None)
            .expect("enroll work");
        let acct_scope = host1
            .seal_scope(
                "agent-1",
                &root_a,
                Some("work".to_string()),
                Some(enrolled.updated_at),
            )
            .expect("seal account scope");
        assert!(host2.unseal_and_revalidate_scope(&acct_scope).is_ok());

        // Remove account -> old explicit scope is immediately rejected.
        let active = std::collections::BTreeSet::new();
        store.remove_account("work", &active).expect("remove work");
        assert_eq!(
            host2.unseal_and_revalidate_scope(&acct_scope),
            Err(Refusal::Forbidden)
        );
    }

    #[test]
    fn resolves_effective_roots_binary_and_hook_events() {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = dir.path().join("home");
        let custom_app = dir.path().join("custom-app");
        let custom_gem = dir.path().join("custom-gem");
        std::fs::create_dir_all(&home).expect("mkdir home");
        std::fs::create_dir_all(&custom_app).expect("mkdir custom_app");
        std::fs::create_dir_all(&custom_gem).expect("mkdir custom_gem");

        // Precedence: app_data_dir > gemini_dir/antigravity-cli > home/.gemini/antigravity-cli.
        assert_eq!(
            resolve_effective_root_from_env(
                Some(home.clone()),
                Some(custom_app.clone()),
                Some(custom_gem.clone()),
            )
            .expect("app_data_dir wins"),
            std::fs::canonicalize(&custom_app).expect("canon app")
        );
        assert_eq!(
            resolve_effective_root_from_env(Some(home.clone()), None, Some(custom_gem.clone()))
                .expect("gemini_dir wins"),
            custom_gem.join("antigravity-cli")
        );
        assert_eq!(
            resolve_effective_root_from_env(Some(home.clone()), None, None).expect("home default"),
            agy_app_data_root(&home)
        );
        assert_eq!(
            resolve_effective_root_from_env(None, None, None),
            Err(Refusal::Unavailable)
        );

        // Executable lookup resolves executable `agy` and ignores non-executable files.
        let bin_dir = dir.path().join("bin");
        std::fs::create_dir_all(&bin_dir).expect("mkdir bin");
        let fake_agy = bin_dir.join("agy");
        std::fs::write(&fake_agy, "#!/bin/sh\n").expect("write fake agy");
        assert!(resolve_agy_binary(bin_dir.as_os_str(), dir.path()).is_none());
        let mut perms = std::fs::metadata(&fake_agy).expect("meta").permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&fake_agy, perms).expect("chmod");
        assert_eq!(
            resolve_agy_binary(bin_dir.as_os_str(), dir.path()),
            Some(std::fs::canonicalize(&fake_agy).expect("canon agy"))
        );

        // Hook event reader parses valid lines and skips malformed lines.
        let hook_file = dir.path().join("hooks.jsonl");
        std::fs::write(
            &hook_file,
            "not-json\n{\"event\":\"SessionStart\",\"conversationId\":\"11111111-2222-3333-4444-555555555555\",\"pid\":42}\n",
        )
        .expect("write hooks");
        let events = read_hook_events(&hook_file, "inst-1");
        assert_eq!(events.len(), 1);
        assert_eq!(
            events[0].conversation_id.as_deref(),
            Some("11111111-2222-3333-4444-555555555555")
        );
        assert!(read_hook_events(&dir.path().join("missing.jsonl"), "inst-1").is_empty());
    }

    #[tokio::test]
    async fn history_scope_resolver_handles_default_explicit_and_foreign_selectors() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (host, _) = make_host(dir.path());

        // Foreign provider rejected.
        assert_eq!(
            host.resolve("agent-1", "codex", HistorySelector::Default)
                .await,
            Err(Refusal::Unsupported)
        );

        // Default selector seals cleanly and round-trips through Explicit.
        let default_scope = host
            .resolve("agent-1", AGY_PROVIDER_ID, HistorySelector::Default)
            .await
            .expect("default scope");
        let explicit = host
            .resolve(
                "agent-1",
                AGY_PROVIDER_ID,
                HistorySelector::Explicit(&default_scope.storage_scope_id),
            )
            .await
            .expect("explicit scope");
        assert_eq!(default_scope, explicit);

        // Foreign agent on Session selector rejected.
        let foreign_session = SessionRef {
            agent_id: "other-agent".to_string(),
            session: "s1".to_string(),
        };
        assert_eq!(
            host.resolve(
                "agent-1",
                AGY_PROVIDER_ID,
                HistorySelector::Session(&foreign_session),
            )
            .await,
            Err(Refusal::Forbidden)
        );
    }

    #[tokio::test]
    async fn live_tmux_session_discovery_window_lifecycle_and_competing_tui_check() {
        let dir = tempfile::tempdir().expect("tempdir");
        let work_dir = dir.path().join("work");
        let bin_dir = dir.path().join("bin");
        let home_dir = dir.path().join("home");
        std::fs::create_dir_all(&work_dir).expect("mkdir work");
        std::fs::create_dir_all(&bin_dir).expect("mkdir bin");
        std::fs::create_dir_all(&home_dir).expect("mkdir home");
        let fake_agy = bin_dir.join("agy");
        std::fs::write(&fake_agy, "#!/bin/sh\nsleep 30\n").expect("write fake agy");
        let mut perms = std::fs::metadata(&fake_agy).expect("meta").permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&fake_agy, perms).expect("chmod");

        let (host, _) = make_host(dir.path());
        let sess_name = format!(
            "agy-host-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos() % 1_000_000)
        );
        let path_val = format!(
            "{}:{}",
            bin_dir.to_string_lossy(),
            std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_string())
        );
        host.tmux
            .create_session(
                &sess_name,
                80,
                24,
                &work_dir.to_string_lossy(),
                &[
                    ("HOME".to_string(), home_dir.to_string_lossy().to_string()),
                    ("PATH".to_string(), path_val),
                ],
            )
            .await
            .expect("create tmux session");

        let session_ref = SessionRef {
            agent_id: "agent-1".to_string(),
            session: sess_name.clone(),
        };

        // 1. Discover on idle shell -> inventory_complete = true, 0 agy processes.
        let obs = host.discover(&session_ref).await.expect("discover");
        assert!(obs.inventory_complete);
        assert!(obs.processes.is_empty());
        let instance_id = obs.session_instance_id.clone();

        // 2. Session HistoryScope resolves and has no competing TUI yet.
        let scope = host
            .resolve(
                "agent-1",
                AGY_PROVIDER_ID,
                HistorySelector::Session(&session_ref),
            )
            .await
            .expect("resolve session scope");
        assert!(!host
            .has_competing_tui_in_scope(&scope)
            .await
            .expect("competing check"));

        // 3. launch_context resolves default TUI mode and fake agy binary.
        let ctx = host
            .launch_context(&EnterTarget {
                session: session_ref.clone(),
                expected_session_instance_id: instance_id,
                provider_id: AGY_PROVIDER_ID.to_string(),
                mode: nession_coding_agent::EnterMode::New,
            })
            .await
            .expect("launch_context");
        assert_eq!(ctx.control_mode, AgyControlMode::Tui);

        // 4. Launch TUI window, verify exists, focus, and close cleanly.
        let win = host
            .launch_tui_window(&ctx, Vec::new())
            .await
            .expect("launch_tui_window");
        assert!(host.window_exists(&ctx, &win).await.expect("window_exists"));
        host.focus_window(&ctx, &win).await.expect("focus_window");
        host.close_window(&ctx, &win).await.expect("close_window");
        assert!(!host
            .window_exists(&ctx, &win)
            .await
            .expect("window_exists after close"));

        let _ = host.tmux.kill_session(&sess_name).await;
    }

    /// Real native AGY lifecycle test (#5416 SC-05).
    ///
    /// Runs against an actual installed `agy` binary (`NESSION_TEST_AGY_BIN`) in
    /// an isolated disposable `HOME` and private tmux socket (no personal OAuth
    /// credentials). Proves:
    /// 1. Manually launched `agy` is observed via real OS process identity.
    /// 2. Surviving process is re-discovered with identical opaque `runtime_ref`
    ///    after `AgyProvider` / `AgySessionHost` recreation.
    /// 3. Process replacement produces a new `runtime_ref` (fencing).
    /// 4. Native `Enter(new)` (default TUI mode) launches an owned tmux window.
    /// 5. Exact `Enter(resume)` with missing conversation fails closed without
    ///    creating a new conversation.
    /// 6. Safe `Exit` closes only the owned TUI window and preserves the shell.
    #[tokio::test]
    #[ignore = "requires real installed agy binary (invoked by SC-05 native Case)"]
    async fn native_agy_manual_discovery_enter_resume_refusal_and_exit() {
        use nession_coding_agent::{
            ConversationRef, Discovery, EnterMode, EnterOutcome, ExitOutcome, GuardedRuntime,
            ProcessPresence,
        };
        use std::time::Duration;

        let agy_bin = PathBuf::from(
            std::env::var("NESSION_TEST_AGY_BIN").expect("NESSION_TEST_AGY_BIN must be set"),
        );
        assert!(agy_bin.is_file(), "NESSION_TEST_AGY_BIN must exist");
        let bin_dir = agy_bin
            .parent()
            .expect("agy binary parent dir")
            .to_path_buf();

        let dir = tempfile::tempdir().expect("tempdir");
        let work_dir = dir.path().join("work");
        let home_dir = dir.path().join("home");
        std::fs::create_dir_all(&work_dir).expect("mkdir work");
        std::fs::create_dir_all(&home_dir).expect("mkdir home");

        let (host1, key_path) = make_host(dir.path());
        let tmux = Arc::clone(&host1.tmux);
        let agy_ext = Arc::clone(&host1.agy_extension);
        let host1 = Arc::new(host1);
        let provider1 = AgyProvider::new(host1.clone());

        let sess_name = format!(
            "agy-native-sc05-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos() % 1_000_000)
        );
        let path_val = format!(
            "{}:{}",
            bin_dir.to_string_lossy(),
            std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_string())
        );
        tmux.create_session(
            &sess_name,
            100,
            30,
            &work_dir.to_string_lossy(),
            &[
                ("HOME".to_string(), home_dir.to_string_lossy().to_string()),
                ("PATH".to_string(), path_val),
            ],
        )
        .await
        .expect("create isolated tmux session");

        let session_ref = SessionRef {
            agent_id: "agent-1".to_string(),
            session: sess_name.clone(),
        };

        // 1. Manually launch real `agy` in a dedicated window of the Session.
        let manual_win = tmux
            .tmux_dep()
            .ops()
            .new_window(&NewWindow {
                session_name: sess_name.clone(),
                name: "manual-agy".to_string(),
                working_dir: work_dir.to_string_lossy().to_string(),
                env: Vec::new(),
                command: vec![agy_bin.to_string_lossy().to_string()],
            })
            .await
            .expect("launch manual agy window");

        let mut manual_ref = None;
        for _ in 0..40 {
            if let Ok(Discovery::Present { observation }) = provider1.status(&session_ref).await {
                if observation.process == ProcessPresence::Running {
                    manual_ref = Some(observation.runtime_ref);
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        let manual_ref = manual_ref.expect("manual real agy process must be discovered");
        println!(
            "native-process manual-discovered runtime_ref={}",
            manual_ref.runtime_instance_id
        );

        // 2. Service recreation: fresh AgySessionHost + AgyProvider re-discovers identical runtime_ref.
        let key2 = load_or_create_scope_key(&key_path).expect("reload scope key");
        let host2 = Arc::new(AgySessionHost::new(
            Arc::clone(&tmux),
            Arc::clone(&agy_ext),
            Some(key2),
        ));
        let provider2 = AgyProvider::new(host2.clone());
        match provider2
            .status(&session_ref)
            .await
            .expect("status after recreation")
        {
            Discovery::Present { observation } => {
                assert_eq!(
                    observation.runtime_ref, manual_ref,
                    "surviving manual agy must keep identical opaque runtime_ref across service recreation"
                );
            }
            other => panic!("expected Present after recreation, got {other:?}"),
        }

        // 3. Replacement fence: close manual window and launch a fresh manual `agy` -> new runtime_ref.
        tmux.tmux_dep()
            .ops()
            .kill_window(&manual_win.window_id)
            .await
            .expect("kill first manual window");
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(
            provider2.status(&session_ref).await.expect("status absent"),
            Discovery::Absent
        );

        let manual_win2 = tmux
            .tmux_dep()
            .ops()
            .new_window(&NewWindow {
                session_name: sess_name.clone(),
                name: "manual-agy-2".to_string(),
                working_dir: work_dir.to_string_lossy().to_string(),
                env: Vec::new(),
                command: vec![agy_bin.to_string_lossy().to_string()],
            })
            .await
            .expect("launch second manual agy window");
        let mut replaced_ref = None;
        for _ in 0..40 {
            if let Ok(Discovery::Present { observation }) = provider2.status(&session_ref).await {
                if observation.process == ProcessPresence::Running {
                    replaced_ref = Some(observation.runtime_ref);
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        let replaced_ref = replaced_ref.expect("replacement agy must be discovered");
        assert_ne!(
            replaced_ref, manual_ref,
            "replaced agy process must produce a distinct runtime_ref"
        );
        println!(
            "native-process replacement-fenced runtime_ref={}",
            replaced_ref.runtime_instance_id
        );
        tmux.tmux_dep()
            .ops()
            .kill_window(&manual_win2.window_id)
            .await
            .expect("kill second manual window");
        tokio::time::sleep(Duration::from_millis(200)).await;

        // 4. Exact authorized Resume refusal: missing conversation fails closed without creating one.
        let scope = host2
            .resolve(
                "agent-1",
                AGY_PROVIDER_ID,
                HistorySelector::Session(&session_ref),
            )
            .await
            .expect("resolve session scope");
        let instance_id = host2
            .discover(&session_ref)
            .await
            .expect("discover")
            .session_instance_id;
        let resume_err = provider2
            .enter(&EnterTarget {
                session: session_ref.clone(),
                expected_session_instance_id: instance_id.clone(),
                provider_id: AGY_PROVIDER_ID.to_string(),
                mode: EnterMode::Resume {
                    conversation_ref: ConversationRef {
                        scope,
                        provider_conversation_id: "00000000-0000-0000-0000-000000000000"
                            .to_string(),
                    },
                },
            })
            .await
            .expect_err("nonexistent resume must fail closed");
        assert_eq!(resume_err, Refusal::NotFound);
        assert_eq!(
            provider2
                .status(&session_ref)
                .await
                .expect("still absent after refused resume"),
            Discovery::Absent
        );

        // 5. Native Enter(New) in default TUI mode + safe Exit preserving original shell.
        let entered = provider2
            .enter(&EnterTarget {
                session: session_ref.clone(),
                expected_session_instance_id: instance_id,
                provider_id: AGY_PROVIDER_ID.to_string(),
                mode: EnterMode::New,
            })
            .await
            .expect("native Enter(New)");
        let entered_ref = match entered {
            EnterOutcome::Entered { runtime_ref, .. } => *runtime_ref,
            other => panic!("expected Entered, got {other:?}"),
        };
        println!(
            "native-process entered-tui runtime_ref={}",
            entered_ref.runtime_instance_id
        );

        let exit_out = provider2
            .exit(&GuardedRuntime {
                runtime_ref: entered_ref,
                expected_conversation_ref: None,
            })
            .await
            .expect("safe Exit");
        assert_eq!(exit_out, ExitOutcome::Exited);

        // Original Session shell is still alive after Exit!
        let panes_after = tmux.list_panes().await.expect("list panes after exit");
        assert!(
            panes_after.iter().any(|p| p.session_name == sess_name),
            "original Session shell must survive safe Exit"
        );
        let _ = tmux.kill_session(&sess_name).await;
    }

    /// Real native AGY managed ACP task-control test (#5416 SC-06).
    ///
    /// Runs against an actual installed `agy` binary (`NESSION_TEST_AGY_BIN`)
    /// using owner-authorized local auth reuse (`HOME` preserved for native
    /// Keychain auth without reading, copying, or logging raw tokens) while
    /// isolating ALL AGY app data, transcripts, and state under a disposable
    /// `ANTIGRAVITY_GEMINI_DIR` and private `NESSION_TMUX_SOCKET`.
    ///
    /// Proves:
    /// 1. Explicit `NESSION_AGY_CONTROL_MODE=acp` launches managed `agy acp --stdio`
    ///    without silent runtime switching (a default Session remains `Tui`).
    /// 2. Structured `Submit` dispatches over JSON-RPC stdio (no PTY/capture),
    ///    observes turn state transition (`Idle` after completion), and persists
    ///    real assistant output containing the requested token.
    /// 3. `Exit` cleanly closes the owned ACP child and preserves the shell,
    ///    and `messages()` reads the inactive conversation from isolated storage.
    /// 4. Second real conversation exercises native `Cancel` (`session/cancel`)
    ///    and `conversations()` lists both real conversations.
    #[tokio::test]
    #[ignore = "requires real installed agy binary and owner-authorized local auth (SC-06)"]
    async fn native_agy_managed_acp_prompt_cancel_and_history_readback() {
        use nession_coding_agent::{
            Binding, CancelOutcome, CancelTarget, Discovery, EnterMode, EnterOutcome, ExitOutcome,
            GuardedRuntime, MessageBlock, MessageKind, ProcessPresence, RuntimeActivity,
            SubmitOutcome,
        };
        use std::time::Duration;

        let agy_bin = PathBuf::from(
            std::env::var("NESSION_TEST_AGY_BIN").expect("NESSION_TEST_AGY_BIN must be set"),
        );
        assert!(agy_bin.is_file(), "NESSION_TEST_AGY_BIN must exist");
        let bin_dir = agy_bin
            .parent()
            .expect("agy binary parent dir")
            .to_path_buf();
        let user_home = std::env::var("HOME").expect("HOME must be set for local auth reuse");

        let dir = tempfile::tempdir().expect("tempdir");
        let work_dir = dir.path().join("work");
        let iso_gemini = dir.path().join("iso-gemini");
        std::fs::create_dir_all(&work_dir).expect("mkdir work");
        std::fs::create_dir_all(&iso_gemini).expect("mkdir iso-gemini");

        let (host, _) = make_host(dir.path());
        let tmux = Arc::clone(&host.tmux);
        let host = Arc::new(host);
        let provider = AgyProvider::new(host.clone());

        let suffix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() % 1_000_000);
        let acp_sess = format!("agy-native-sc06-acp-{suffix}");
        let tui_sess = format!("agy-native-sc06-tui-{suffix}");
        let path_val = format!(
            "{}:{}",
            bin_dir.to_string_lossy(),
            std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_string())
        );

        // 0. Verify no silent runtime switching: a default Session without
        //    NESSION_AGY_CONTROL_MODE=acp resolves to AgyControlMode::Tui.
        tmux.create_session(
            &tui_sess,
            80,
            24,
            &work_dir.to_string_lossy(),
            &[
                ("HOME".to_string(), user_home.clone()),
                ("PATH".to_string(), path_val.clone()),
                (
                    NATIVE_GEMINI_DIR_ENV_KEY.to_string(),
                    iso_gemini.to_string_lossy().to_string(),
                ),
            ],
        )
        .await
        .expect("create default tui session");
        let tui_ref = SessionRef {
            agent_id: "agent-1".to_string(),
            session: tui_sess.clone(),
        };
        let tui_inst = host
            .discover(&tui_ref)
            .await
            .expect("discover tui session")
            .session_instance_id;
        let tui_ctx = host
            .launch_context(&EnterTarget {
                session: tui_ref,
                expected_session_instance_id: tui_inst,
                provider_id: AGY_PROVIDER_ID.to_string(),
                mode: EnterMode::New,
            })
            .await
            .expect("tui launch_context");
        assert_eq!(tui_ctx.control_mode, AgyControlMode::Tui);
        let _ = tmux.kill_session(&tui_sess).await;

        let iso_gemini_canon = std::fs::canonicalize(&iso_gemini).expect("canonical iso_gemini");
        let iso_app_data = iso_gemini_canon.join("antigravity-cli");

        // 1. Create explicitly selected Managed ACP Session with isolated
        //    ANTIGRAVITY_GEMINI_DIR + ANTIGRAVITY_APP_DATA_DIR (never mutates
        //    user's ~/.gemini/antigravity-cli).
        tmux.create_session(
            &acp_sess,
            100,
            30,
            &work_dir.to_string_lossy(),
            &[
                ("HOME".to_string(), user_home),
                ("PATH".to_string(), path_val),
                (
                    NATIVE_GEMINI_DIR_ENV_KEY.to_string(),
                    iso_gemini_canon.to_string_lossy().to_string(),
                ),
                (
                    NATIVE_APP_DATA_DIR_ENV_KEY.to_string(),
                    iso_app_data.to_string_lossy().to_string(),
                ),
                (AGY_CONTROL_MODE_ENV_KEY.to_string(), "acp".to_string()),
            ],
        )
        .await
        .expect("create isolated acp session");
        tmux.tmux_dep()
            .ops()
            .set_environment(
                &acp_sess,
                NATIVE_GEMINI_DIR_ENV_KEY,
                &iso_gemini_canon.to_string_lossy(),
            )
            .await
            .expect("set session ANTIGRAVITY_GEMINI_DIR");
        tmux.tmux_dep()
            .ops()
            .set_environment(
                &acp_sess,
                NATIVE_APP_DATA_DIR_ENV_KEY,
                &iso_app_data.to_string_lossy(),
            )
            .await
            .expect("set session ANTIGRAVITY_APP_DATA_DIR");
        tmux.tmux_dep()
            .ops()
            .set_environment(&acp_sess, AGY_CONTROL_MODE_ENV_KEY, "acp")
            .await
            .expect("set session NESSION_AGY_CONTROL_MODE");
        // Ensure AGY uses native local OS Keychain auth reuse rather than
        // looking for a file token inside the isolated disposable app_data_root.
        tmux.tmux_dep()
            .ops()
            .set_environment(&acp_sess, "AGY_CLI_FORCE_FILE_TOKEN_STORAGE", "")
            .await
            .expect("clear AGY_CLI_FORCE_FILE_TOKEN_STORAGE");

        let session_ref = SessionRef {
            agent_id: "agent-1".to_string(),
            session: acp_sess.clone(),
        };
        let instance_id = host
            .discover(&session_ref)
            .await
            .expect("discover acp session")
            .session_instance_id;

        // Fail closed before launching ACP if storage root is not strictly
        // inside our disposable iso_gemini directory!
        let pre_scope = host
            .resolve(
                "agent-1",
                AGY_PROVIDER_ID,
                HistorySelector::Session(&session_ref),
            )
            .await
            .expect("resolve isolated scope");
        let pre_root = host
            .history_root(&pre_scope)
            .await
            .expect("unseal isolated root");
        assert!(
            pre_root.starts_with(&iso_gemini_canon),
            "SC-06 storage root must be strictly isolated under {iso_gemini_canon:?}, got {pre_root:?}"
        );

        // 2. Conversation 1: Enter(New) -> structured Submit -> turn completion -> Exit -> inactive readback.
        let entered1 = provider
            .enter(&EnterTarget {
                session: session_ref.clone(),
                expected_session_instance_id: instance_id.clone(),
                provider_id: AGY_PROVIDER_ID.to_string(),
                mode: EnterMode::New,
            })
            .await
            .expect("Enter(New) managed ACP conv1");
        let (rt1, conv1) = match entered1 {
            EnterOutcome::Entered {
                runtime_ref,
                conversation_ref: Some(conv_ref),
            } => (*runtime_ref, conv_ref),
            other => panic!("expected Entered with conversation_ref, got {other:?}"),
        };

        let guarded1 = GuardedRuntime {
            runtime_ref: rt1.clone(),
            expected_conversation_ref: Some(conv1.clone()),
        };

        // Verify live status before submit.
        match provider.status(&session_ref).await.expect("status conv1") {
            Discovery::Present { observation } => {
                assert_eq!(observation.runtime_ref, rt1);
                assert_eq!(observation.process, ProcessPresence::Running);
                assert_eq!(observation.activity, RuntimeActivity::Idle);
                assert_eq!(
                    observation.binding,
                    Binding::Verified {
                        conversation_ref: conv1.clone(),
                    }
                );
            }
            other => panic!("expected Present Idle, got {other:?}"),
        }

        // Structured prompt over ACP stdio (no PTY / terminal capture).
        let sub1 = provider
            .submit(
                &guarded1,
                "Reply with exactly the single token: NESSION_SC06_OK",
            )
            .await;
        assert!(
            matches!(
                sub1,
                SubmitOutcome::Accepted { .. } | SubmitOutcome::InputDispatched
            ),
            "expected Accepted or InputDispatched, got {sub1:?}"
        );

        // Wait for real model turn to complete and transition back to Idle.
        let mut completed = false;
        for _ in 0..180 {
            if let Ok(Discovery::Present { observation }) = provider.status(&session_ref).await {
                if observation.activity == RuntimeActivity::Idle {
                    completed = true;
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        assert!(completed, "conv1 ACP turn must complete and return to Idle");

        // Exit owned ACP runtime cleanly while preserving the Session shell.
        let exit1 = provider.exit(&guarded1).await.expect("exit conv1");
        assert_eq!(exit1, ExitOutcome::Exited);
        assert_eq!(
            provider
                .status(&session_ref)
                .await
                .expect("absent after exit1"),
            Discovery::Absent
        );

        // Inactive conversation readback after exit from isolated storage!
        let msg_snap1 = provider
            .messages(&conv1)
            .await
            .expect("read conv1 messages after exit");
        assert!(
            msg_snap1.items.len() >= 2,
            "expected at least user + assistant messages in conv1, got {}",
            msg_snap1.items.len()
        );
        let saw_assistant_token = msg_snap1.items.iter().any(|m| {
            m.kind == MessageKind::Assistant
                && m.blocks.iter().any(|b| match b {
                    MessageBlock::Text { text } => text.contains("NESSION_SC06_OK"),
                    _ => false,
                })
        });
        assert!(
            saw_assistant_token,
            "conv1 persisted transcript must contain real assistant output token NESSION_SC06_OK"
        );

        // 3. Conversation 2: second real conversation + native Cancel + Exit.
        let entered2 = provider
            .enter(&EnterTarget {
                session: session_ref.clone(),
                expected_session_instance_id: instance_id,
                provider_id: AGY_PROVIDER_ID.to_string(),
                mode: EnterMode::New,
            })
            .await
            .expect("Enter(New) managed ACP conv2");
        let (rt2, conv2) = match entered2 {
            EnterOutcome::Entered {
                runtime_ref,
                conversation_ref: Some(conv_ref),
            } => (*runtime_ref, conv_ref),
            other => panic!("expected Entered conv2, got {other:?}"),
        };
        assert_ne!(
            conv2.provider_conversation_id,
            conv1.provider_conversation_id
        );
        assert_ne!(rt2, rt1);

        let guarded2 = GuardedRuntime {
            runtime_ref: rt2,
            expected_conversation_ref: Some(conv2.clone()),
        };
        let sub2 = provider
            .submit(
                &guarded2,
                "Write a comprehensive 2000-word essay covering every decade of computing history from 1800 to 2026 in ten numbered sections.",
            )
            .await;
        assert!(
            matches!(
                sub2,
                SubmitOutcome::Accepted { .. } | SubmitOutcome::InputDispatched
            ),
            "expected Accepted or InputDispatched for conv2, got {sub2:?}"
        );

        let cancel_outcome = provider
            .cancel(&CancelTarget {
                target: guarded2.clone(),
                expected_native_turn_ref: None,
            })
            .await
            .expect("native cancel on conv2");
        assert!(
            matches!(
                cancel_outcome,
                CancelOutcome::Requested | CancelOutcome::Confirmed
            ),
            "expected Requested or Confirmed cancel outcome, got {cancel_outcome:?}"
        );

        // Wait for cancelled turn to return to Idle before safe Exit.
        let mut conv2_idle = false;
        for _ in 0..80 {
            if let Ok(Discovery::Present { observation }) = provider.status(&session_ref).await {
                if observation.activity == RuntimeActivity::Idle {
                    conv2_idle = true;
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        assert!(conv2_idle, "conv2 must return to Idle after native cancel");

        let exit2 = provider.exit(&guarded2).await.expect("exit conv2");
        assert_eq!(exit2, ExitOutcome::Exited);

        // 4. Verify exactly the two real conversations exist in isolated scope
        //    (zero leakage from user's ~/.gemini/antigravity-cli).
        let history_snap = provider
            .conversations(&conv1.scope)
            .await
            .expect("list isolated conversations");
        let ids: Vec<&str> = history_snap
            .items
            .iter()
            .map(|c| c.conversation_ref.provider_conversation_id.as_str())
            .collect();
        assert_eq!(
            history_snap.items.len(),
            2,
            "isolated scope must contain exactly the 2 test conversations, got {ids:?}"
        );
        assert!(
            ids.contains(&conv1.provider_conversation_id.as_str())
                && ids.contains(&conv2.provider_conversation_id.as_str()),
            "isolated scope must contain both real conversations ({} and {}), got {:?}",
            conv1.provider_conversation_id,
            conv2.provider_conversation_id,
            ids
        );

        println!(
            "native-acp transport=acp-stdio conv1={} conv2={} conv1_messages={} conversations_total={} cancel={:?}",
            conv1.provider_conversation_id,
            conv2.provider_conversation_id,
            msg_snap1.items.len(),
            history_snap.items.len(),
            cancel_outcome
        );

        let _ = tmux.kill_session(&acp_sess).await;
    }
}
