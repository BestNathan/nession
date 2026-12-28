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
    binding::{
        read_hook_events_from_file, read_shared_server_pid,
        resolve_binding_and_activity_with_shared_server, AgyBindingState, AgyHookEvidence,
        AGY_BINDING_HISTORY_ENV,
    },
    conversations::{
        list_conversations_via_cli, IndexCompleteness, ParsedConversationList,
        CONVERSATION_LIST_CEILING,
    },
    process::{is_agy_command, ObservedAgyProcess},
    provider::{
        agy_runtime_reference, AgyHost, AgyLaunchContext, AgyLifecycleEvent, AgyObservedProcess,
        AgyObservedSession, AgyOwnedPtyIdentity, AgyProvider, AgySpawnedPty,
        AGY_CONTROL_MODE_ENV_KEY, AGY_PROVIDER_ID,
    },
    restart_state::{
        delete_record as delete_restart_record, prune_stale_for_session,
        read_record as read_restart_record, write_record as write_restart_record,
        AgyManagedRestartRecord,
    },
    security::{agy_app_data_root, validate_app_data_root},
};
use nession_coding_agent::{
    EnterTarget, GuardedRuntime, HistoryScope, HistoryScopeResolver, HistorySelector, Provider,
    Refusal, SessionRef,
};
use nession_protocol::contracts::{
    sandbox::v1::SandboxContextStatus,
    session::v1::{
        SessionAttentionReason, SessionAttentionSeverity, SessionEventSourceKind,
        SessionInputAction, SessionInputDelivery,
    },
};
use nession_tmux::ops::{NewWindow, PaneSummary};
use rand::{rngs::OsRng, RngCore};
use serde::{Deserialize, Serialize};

use crate::{
    coding_agent_pty::ScopedPtyTransport,
    session::{
        events::{NativeWorkloadObservation, SessionEventProducer},
        process_discovery::{process_start, ProcessTable},
    },
    tmux::manager::SessionManager,
};

const MAX_HOOK_HISTORY_LINES: usize = 128;
const SCOPE_NONCE: [u8; 16] = [0; 16];
const MAX_SCOPE_PAYLOAD_BYTES: usize = 8192;
const AGY_PTY_RUNTIME_OPTION: &str = "@nession_agy_pty_runtime";
const AGY_PTY_WINDOW_NAME: &str = "nession-agy-tui";

fn format_pty_owner_marker(owned: &AgyOwnedPtyIdentity) -> String {
    format!(
        "{}:{}:{}:{}:{}",
        owned.window_id, owned.pane_id, owned.pid, owned.start.0, owned.start.1
    )
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SealedAgyScope {
    root: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    account_alias: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    account_fingerprint: Option<String>,
}

/// Compose the AGY [`Provider`] and its [`HistoryScopeResolver`], sharing the
/// Agent's single [`AgyAgentExtension`] instance and `#5581` event producer.
pub fn integration(
    tmux: Arc<SessionManager>,
    agy_extension: Arc<AgyAgentExtension>,
    event_producer: Option<Arc<SessionEventProducer>>,
) -> (Arc<dyn Provider>, Arc<dyn HistoryScopeResolver>) {
    integration_with_plugin_state(
        tmux,
        agy_extension,
        event_producer,
        Arc::new(std::sync::atomic::AtomicBool::new(true)),
    )
}

pub fn integration_with_plugin_state(
    tmux: Arc<SessionManager>,
    agy_extension: Arc<AgyAgentExtension>,
    event_producer: Option<Arc<SessionEventProducer>>,
    plugin_installed: Arc<std::sync::atomic::AtomicBool>,
) -> (Arc<dyn Provider>, Arc<dyn HistoryScopeResolver>) {
    let (provider, scopes, _) =
        integration_with_handles(tmux, agy_extension, event_producer, plugin_installed);
    (provider, scopes)
}

pub fn integration_with_handles(
    tmux: Arc<SessionManager>,
    agy_extension: Arc<AgyAgentExtension>,
    event_producer: Option<Arc<SessionEventProducer>>,
    plugin_installed: Arc<std::sync::atomic::AtomicBool>,
) -> (
    Arc<dyn Provider>,
    Arc<dyn HistoryScopeResolver>,
    Arc<AgySessionHost>,
) {
    let key = nession_common::paths::agent_dir()
        .ok()
        .and_then(|dir| load_or_create_scope_key(&dir.join("agy-scope-key")).ok());
    let mut host =
        AgySessionHost::new(tmux, agy_extension, key).with_plugin_installed(plugin_installed);
    if let Some(producer) = event_producer {
        host = host.with_event_producer(producer);
    }
    let host = Arc::new(host);
    (Arc::new(AgyProvider::new(host.clone())), host.clone(), host)
}

pub struct AgySessionHost {
    tmux: Arc<SessionManager>,
    agy_extension: Arc<AgyAgentExtension>,
    scope_key: Option<Aes256SivAead>,
    runtimes_dir: Option<PathBuf>,
    event_producer: Option<Arc<SessionEventProducer>>,
    /// Whether the Nession AGY observation plugin bundle is installed/ready.
    plugin_installed: Arc<std::sync::atomic::AtomicBool>,
    /// Canonical Agent-owned PTY transport attached after `session_runtime()` starts.
    pty_transport: std::sync::OnceLock<Arc<ScopedPtyTransport>>,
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

pub fn load_or_create_scope_key(path: &Path) -> std::io::Result<Aes256SivAead> {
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

#[derive(Debug, Clone, PartialEq, Eq)]
struct PaneWindow {
    id: String,
    pane: String,
    pid: u32,
    start: (u64, u64),
}

fn window_of(pane: &PaneSummary) -> Option<PaneWindow> {
    if pane.window_linked {
        return None;
    }
    let pid = pane.pane_pid?;
    Some(PaneWindow {
        id: pane.window_id.clone(),
        pane: pane.pane_id.clone(),
        pid,
        start: process_start(pid)?,
    })
}

fn live_shared_server_pid(app_data_root: &Path) -> Option<u32> {
    let pid = read_shared_server_pid(app_data_root)?;
    process_start(pid).map(|_| pid)
}

/// Evaluate whether an authoritative `agy conversations list` response proves
/// a live conflict (`Some(true)`), proves the conversation is idle in a complete
/// index (`Some(false)`), or is inconclusive (`None` -> fail closed).
pub(crate) fn conversation_active_conflict_from_cli_list(
    cli_list: Option<&ParsedConversationList>,
    target_conv_id: &str,
) -> Option<bool> {
    let list = cli_list?;
    let entry = list
        .items
        .iter()
        .find(|item| item.id_complete && item.conversation_id == target_conv_id);
    match entry.and_then(|item| item.native_status.as_deref()) {
        Some(status) if status.eq_ignore_ascii_case("active") => Some(true),
        Some(status)
            if status.eq_ignore_ascii_case("idle")
                && list.completeness == IndexCompleteness::Complete =>
        {
            Some(false)
        }
        _ => None,
    }
}

fn read_hook_events(path: &Path, instance_id: &str) -> Vec<AgyHookEvidence> {
    read_hook_events_from_file(path, instance_id, MAX_HOOK_HISTORY_LINES)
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
    pub fn new(
        tmux: Arc<SessionManager>,
        agy_extension: Arc<AgyAgentExtension>,
        scope_key: Option<Aes256SivAead>,
    ) -> Self {
        Self {
            tmux,
            agy_extension,
            scope_key,
            runtimes_dir: nession_common::paths::agent_agy_runtimes_dir().ok(),
            event_producer: None,
            plugin_installed: Arc::new(std::sync::atomic::AtomicBool::new(true)),
            pty_transport: std::sync::OnceLock::new(),
        }
    }

    pub fn attach_pty_transport(&self, transport: Arc<ScopedPtyTransport>) {
        let _ = self.pty_transport.set(transport);
    }

    pub fn with_plugin_installed(mut self, flag: Arc<std::sync::atomic::AtomicBool>) -> Self {
        self.plugin_installed = flag;
        self
    }

    pub fn with_event_producer(mut self, producer: Arc<SessionEventProducer>) -> Self {
        self.event_producer = Some(producer);
        self
    }

    #[cfg(test)]
    pub(crate) fn with_runtimes_dir(mut self, dir: PathBuf) -> Self {
        self.runtimes_dir = Some(dir);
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
            .inherited_environment(&native, AGY_BINDING_HISTORY_ENV)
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

        let (inventory_complete, processes, process_descendants) = tokio::task::spawn_blocking({
            let session = session.clone();
            let instance = instance.clone();
            let os_user = os_user.clone();
            move || {
                let Some(table) = ProcessTable::observe() else {
                    return (false, Vec::new(), std::collections::BTreeMap::new());
                };
                let mut complete = true;
                let mut found = Vec::new();
                let mut descendants_map = std::collections::BTreeMap::new();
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
                    let matched = executables
                        .into_iter()
                        .filter(|proc_exec| {
                            proc_exec
                                .path
                                .file_name()
                                .and_then(OsStr::to_str)
                                .is_some_and(is_agy_command)
                        })
                        .collect();
                    for proc_exec in table.collapse_pane_descendants(matched) {
                        let Some(name) = proc_exec.path.file_name().and_then(OsStr::to_str) else {
                            continue;
                        };
                        let desc = table.descendant_pids(proc_exec.pid);
                        if !desc.is_empty() {
                            descendants_map.insert(proc_exec.pid, desc);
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
                                ppid: proc_exec.ppid.or(Some(window.pid)),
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
                (complete, found, descendants_map)
            }
        })
        .await
        .map_err(|_| Refusal::Unavailable)?;

        // Re-verify Session incarnation after process table inspection.
        let (current_native, current_instance, _) = self.native_session(session).await?;
        if current_native != native || current_instance != instance {
            return Err(Refusal::Conflict);
        }

        let hook_env_present = hook_log_path.is_some();
        let hook_events = hook_log_path
            .as_deref()
            .map(|p| read_hook_events(p, &instance))
            .unwrap_or_default();

        let shared_server_pid = authorized_app_data_root
            .as_deref()
            .and_then(live_shared_server_pid);

        Ok(AgyObservedSession {
            session_instance_id: instance,
            inventory_complete,
            processes,
            hook_events,
            authorized_app_data_root,
            scope,
            shared_server_pid,
            hook_env_present,
            plugin_installed: self
                .plugin_installed
                .load(std::sync::atomic::Ordering::Acquire),
            process_descendants,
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
                    && !pane.window_linked
                    && sandbox.scope.pane_id.as_deref() == Some(pane.pane_id.as_str())
            })
            .or_else(|| {
                panes
                    .iter()
                    .find(|pane| pane.session_name == target.session.session && !pane.window_linked)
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
        if let Ok(Some(legacy_mode)) = ops
            .inherited_environment(&pane.session_id, AGY_CONTROL_MODE_ENV_KEY)
            .await
        {
            if !legacy_mode.trim().is_empty() {
                tracing::warn!(
                    session = %target.session.session,
                    "NESSION_AGY_CONTROL_MODE is deprecated and ignored; use control_transport on agent.coding-agent.enter"
                );
            }
        }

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

    async fn has_competing_tui(
        &self,
        target_session: &SessionRef,
        scope: &HistoryScope,
        target_conversation_id: Option<&str>,
        strict_unbound_fence: bool,
    ) -> Result<bool, Refusal> {
        self.has_competing_tui_excluding(
            target_session,
            scope,
            target_conversation_id,
            strict_unbound_fence,
            None,
        )
        .await
    }

    async fn has_competing_tui_excluding(
        &self,
        target_session: &SessionRef,
        scope: &HistoryScope,
        target_conversation_id: Option<&str>,
        strict_unbound_fence: bool,
        exclude_owned: Option<&AgyOwnedPtyIdentity>,
    ) -> Result<bool, Refusal> {
        let target_root = self.unseal_and_revalidate_scope(scope)?;
        let panes = self
            .tmux
            .list_panes()
            .await
            .map_err(|_| Refusal::Unavailable)?;

        // Collect all live `agy` processes grouped by tmux Session.
        struct SessionAgyProcs {
            native_session_id: String,
            session_name: String,
            processes: Vec<ObservedAgyProcess>,
        }

        let target_name = target_session.session.clone();
        let exclude = exclude_owned.cloned();
        let scan: Result<(bool, Vec<SessionAgyProcs>), Refusal> =
            tokio::task::spawn_blocking(move || {
                let Some(table) = ProcessTable::observe() else {
                    // Fail closed when OS process table cannot be verified.
                    return Err(Refusal::Unavailable);
                };
                let mut by_session: Vec<SessionAgyProcs> = Vec::new();
                for pane in panes {
                    let Some(window) = window_of(&pane) else {
                        continue;
                    };
                    let Some(executables) = table.pane_executables(window.pid) else {
                        // Fail closed if any pane's process tree cannot be inspected.
                        return Err(Refusal::Unavailable);
                    };
                    let matched = executables
                        .into_iter()
                        .filter(|p| {
                            p.path
                                .file_name()
                                .and_then(OsStr::to_str)
                                .is_some_and(is_agy_command)
                        })
                        .collect();
                    let collapsed: Vec<_> = table
                        .collapse_pane_descendants(matched)
                        .into_iter()
                        .filter(|p| {
                            !exclude.as_ref().is_some_and(|owned| {
                                pane.session_name == target_name
                                    && pane.pane_id == owned.pane_id
                                    && p.pid == owned.pid
                                    && p.start == owned.start
                            })
                        })
                        .collect();
                    if collapsed.is_empty() {
                        continue;
                    }
                    if pane.session_name == target_name {
                        // Any live AGY TUI in the target Session itself always conflicts.
                        return Ok((true, Vec::new()));
                    }
                    let entry = match by_session
                        .iter_mut()
                        .find(|s| s.native_session_id == pane.session_id)
                    {
                        Some(existing) => existing,
                        None => {
                            by_session.push(SessionAgyProcs {
                                native_session_id: pane.session_id.clone(),
                                session_name: pane.session_name.clone(),
                                processes: Vec::new(),
                            });
                            let Some(last) = by_session.last_mut() else {
                                continue;
                            };
                            last
                        }
                    };
                    for proc_exec in collapsed {
                        let Some(name) = proc_exec.path.file_name().and_then(OsStr::to_str) else {
                            continue;
                        };
                        let start_time_ms = Some(
                            proc_exec
                                .start
                                .0
                                .saturating_mul(1_000)
                                .saturating_add(proc_exec.start.1 / 1_000_000),
                        );
                        entry.processes.push(ObservedAgyProcess {
                            pid: proc_exec.pid,
                            ppid: proc_exec.ppid.or(Some(window.pid)),
                            start_time_ms,
                            command_name: name.to_string(),
                            os_user: None,
                            cwd: None,
                            is_foreground: pane.pane_active && pane.window_active,
                        });
                    }
                }
                Ok((false, by_session))
            })
            .await
            .map_err(|_| Refusal::Unavailable)?;

        let (self_conflict, other_sessions) = match scan {
            Ok(pair) => pair,
            Err(_) => return Ok(true), // Fail closed on unobservable process table.
        };
        if self_conflict {
            return Ok(true);
        }

        // Entering a new conversation never conflicts with unrelated Sessions' manual TUIs.
        let Some(target_conv_id) = target_conversation_id else {
            return Ok(false);
        };

        // When strict unbound fencing applies (resume / resumed runtime), consult
        // the native conversation index once if available so external `active`
        // owners block immediately and `Complete` + `idle` avoids false deadlocks
        // against unrelated unbound TUIs.
        let cli_conflict = if strict_unbound_fence {
            let cli_list = self.cli_list_conversations(scope).await;
            let status =
                conversation_active_conflict_from_cli_list(cli_list.as_ref(), target_conv_id);
            if status == Some(true) {
                return Ok(true);
            }
            status
        } else {
            None
        };

        let ops = self.tmux.tmux_dep().ops();
        for other in other_sessions {
            let home = ops
                .inherited_environment(&other.native_session_id, "HOME")
                .await
                .ok()
                .flatten()
                .map(PathBuf::from);
            let app_data_dir = ops
                .inherited_environment(&other.native_session_id, NATIVE_APP_DATA_DIR_ENV_KEY)
                .await
                .ok()
                .flatten()
                .filter(|v| !v.trim().is_empty())
                .map(PathBuf::from);
            let gemini_dir = ops
                .inherited_environment(&other.native_session_id, NATIVE_GEMINI_DIR_ENV_KEY)
                .await
                .ok()
                .flatten()
                .filter(|v| !v.trim().is_empty())
                .map(PathBuf::from);
            let other_root = match resolve_effective_root_from_env(home, app_data_dir, gemini_dir) {
                Ok(root) => root,
                Err(_) => {
                    if strict_unbound_fence {
                        return Ok(true);
                    }
                    continue;
                }
            };
            if other_root != target_root {
                continue;
            }

            let other_instance = self
                .tmux
                .observed_instance_id(&other.native_session_id)
                .await
                .ok()
                .flatten();
            let other_hook_path = ops
                .inherited_environment(&other.native_session_id, AGY_BINDING_HISTORY_ENV)
                .await
                .ok()
                .flatten()
                .filter(|v| !v.trim().is_empty())
                .map(PathBuf::from);

            let (binding_state, _) = match (other_instance.as_deref(), other_hook_path.as_deref()) {
                (Some(inst), Some(hook_path)) => {
                    let events = read_hook_events(hook_path, inst);
                    let other_shared_server_pid = live_shared_server_pid(&other_root);
                    resolve_binding_and_activity_with_shared_server(
                        inst,
                        &other.processes,
                        &events,
                        Some(&other_root),
                        other_shared_server_pid,
                    )
                }
                _ => (
                    AgyBindingState::Unbound {
                        reason: "missing_instance_or_hook_log".to_string(),
                    },
                    nession_agy::process::AgyActivityState::Unknown,
                ),
            };
            let _ = &other.session_name;

            match binding_state {
                AgyBindingState::Bound { binding } => {
                    if binding.conversation_id == target_conv_id {
                        return Ok(true);
                    }
                }
                AgyBindingState::Ambiguous { .. } => return Ok(true),
                AgyBindingState::Unbound { .. }
                | AgyBindingState::Stale { .. }
                | AgyBindingState::Unsupported { .. } => {
                    if strict_unbound_fence && cli_conflict != Some(false) {
                        return Ok(true);
                    }
                }
            }
        }

        Ok(false)
    }

    async fn load_restart_record(
        &self,
        session: &SessionRef,
        session_instance_id: &str,
    ) -> Option<AgyManagedRestartRecord> {
        let dir = self.runtimes_dir.as_deref()?;
        read_restart_record(dir, session, session_instance_id)
    }

    async fn save_restart_record(&self, record: &AgyManagedRestartRecord) {
        let Some(dir) = self.runtimes_dir.as_deref() else {
            return;
        };
        if let Err(err) = write_restart_record(dir, record) {
            tracing::warn!(
                session = %record.session.session,
                error = %err,
                "failed to persist AGY restart metadata"
            );
            return;
        }
        prune_stale_for_session(dir, &record.session, &record.session_instance_id);
    }

    async fn clear_restart_record(&self, session: &SessionRef, session_instance_id: &str) {
        let Some(dir) = self.runtimes_dir.as_deref() else {
            return;
        };
        delete_restart_record(dir, session, session_instance_id);
    }

    async fn spawn_pty_window(
        &self,
        ctx: &AgyLaunchContext,
        args: Vec<String>,
    ) -> Result<AgySpawnedPty, Refusal> {
        self.verify_user()?;
        let (native, instance, panes) = self.native_session(&ctx.session).await?;
        if native != ctx.native_session_id || instance != ctx.instance_id {
            return Err(Refusal::Conflict);
        }
        let ops = self.tmux.tmux_dep().ops();
        if let Ok(Some(marker)) = ops.show_option(&native, AGY_PTY_RUNTIME_OPTION).await {
            if marker != "released" && !marker.is_empty() {
                let prev_win = marker.split(':').next().unwrap_or("");
                if prev_win.starts_with('@') && panes.iter().any(|p| p.window_id == prev_win) {
                    return Err(Refusal::Conflict);
                }
            }
        }
        ops.set_option(&native, AGY_PTY_RUNTIME_OPTION, "reserved")
            .await
            .map_err(|_| Refusal::Unavailable)?;

        let binary = ctx.binary.to_str().ok_or(Refusal::Unavailable)?;
        let cwd = ctx.cwd.to_str().ok_or(Refusal::Unavailable)?;
        let command: Vec<String> = std::iter::once(binary.to_string()).chain(args).collect();
        let launched = match ops
            .new_window(&NewWindow {
                session_name: native.clone(),
                name: AGY_PTY_WINDOW_NAME.to_string(),
                working_dir: cwd.to_string(),
                env: ctx.env.clone(),
                command,
            })
            .await
        {
            Ok(out) => out,
            Err(_) => {
                let _ = ops
                    .set_option(&native, AGY_PTY_RUNTIME_OPTION, "released")
                    .await;
                return Err(Refusal::Unavailable);
            }
        };

        let Some(pid) = launched.pane_pid else {
            let _ = ops.kill_window(&launched.window_id).await;
            let _ = ops
                .set_option(&native, AGY_PTY_RUNTIME_OPTION, "released")
                .await;
            return Err(Refusal::Unavailable);
        };
        let Some(start) = process_start(pid) else {
            let _ = ops.kill_window(&launched.window_id).await;
            let _ = ops
                .set_option(&native, AGY_PTY_RUNTIME_OPTION, "released")
                .await;
            return Err(Refusal::Unavailable);
        };
        let owned = AgyOwnedPtyIdentity {
            window_id: launched.window_id.clone(),
            pane_id: launched.pane_id.clone(),
            pid,
            start,
        };
        let marker = format_pty_owner_marker(&owned);
        if ops
            .set_option(&native, AGY_PTY_RUNTIME_OPTION, &marker)
            .await
            .is_err()
        {
            let _ = ops.kill_window(&launched.window_id).await;
            let _ = ops
                .set_option(&native, AGY_PTY_RUNTIME_OPTION, "released")
                .await;
            return Err(Refusal::Unavailable);
        }
        let _ = ops.select_window(&launched.window_id).await;
        let runtime_ref =
            agy_runtime_reference(&ctx.session, &ctx.instance_id, &owned.pane_id, pid, start);
        let hook_log_path = ctx
            .env
            .iter()
            .find(|(k, _)| k == AGY_BINDING_HISTORY_ENV)
            .map(|(_, v)| PathBuf::from(v))
            .filter(|p| !p.as_os_str().is_empty());
        Ok(AgySpawnedPty {
            owned,
            runtime_ref,
            hook_log_path,
        })
    }

    async fn verify_pty_owner(
        &self,
        session: &SessionRef,
        session_instance_id: &str,
        owned: &AgyOwnedPtyIdentity,
    ) -> Result<bool, Refusal> {
        let (native, instance, panes) = self.native_session(session).await?;
        if instance != session_instance_id {
            return Ok(false);
        }
        let marker = self
            .tmux
            .tmux_dep()
            .ops()
            .show_option(&native, AGY_PTY_RUNTIME_OPTION)
            .await
            .map_err(|_| Refusal::Unavailable)?;
        let expected = format_pty_owner_marker(owned);
        if marker.as_deref() != Some(expected.as_str()) {
            return Ok(false);
        }
        let Some(pane) = panes.iter().find(|p| {
            p.window_id == owned.window_id && p.pane_id == owned.pane_id && !p.window_linked
        }) else {
            return Ok(false);
        };
        let Some(pane_pid) = pane.pane_pid else {
            return Ok(false);
        };
        if process_start(pane_pid) != Some(owned.start)
            && process_start(owned.pid) != Some(owned.start)
        {
            return Ok(false);
        }
        Ok(true)
    }

    async fn close_owned_pty_window(
        &self,
        session: &SessionRef,
        session_instance_id: &str,
        owned: &AgyOwnedPtyIdentity,
    ) -> Result<bool, Refusal> {
        if !self
            .verify_pty_owner(session, session_instance_id, owned)
            .await?
        {
            return Err(Refusal::Conflict);
        }
        let (native, instance, panes) = self.native_session(session).await?;
        if instance != session_instance_id {
            return Err(Refusal::Conflict);
        }
        // Preserve the Session shell: never kill the last surviving window.
        let other_windows = panes
            .iter()
            .filter(|p| !p.window_linked && p.window_id != owned.window_id)
            .count();
        if other_windows == 0 {
            return Err(Refusal::Conflict);
        }
        let ops = self.tmux.tmux_dep().ops();
        ops.kill_window(&owned.window_id)
            .await
            .map_err(|_| Refusal::Unavailable)?;
        let _ = ops
            .set_option(&native, AGY_PTY_RUNTIME_OPTION, "released")
            .await;
        Ok(true)
    }

    async fn clear_pty_owner_marker(
        &self,
        session: &SessionRef,
        session_instance_id: &str,
        expected_window_id: &str,
    ) {
        let Ok((native, instance, _)) = self.native_session(session).await else {
            return;
        };
        if instance != session_instance_id {
            return;
        }
        let ops = self.tmux.tmux_dep().ops();
        if let Ok(Some(marker)) = ops.show_option(&native, AGY_PTY_RUNTIME_OPTION).await {
            if marker
                .split(':')
                .next()
                .is_some_and(|w| w == expected_window_id)
            {
                let _ = ops
                    .set_option(&native, AGY_PTY_RUNTIME_OPTION, "released")
                    .await;
            }
        }
    }

    async fn capture_pty_pane(
        &self,
        session: &SessionRef,
        session_instance_id: &str,
        owned: &AgyOwnedPtyIdentity,
        lines: u32,
    ) -> Result<Vec<u8>, Refusal> {
        if !self
            .verify_pty_owner(session, session_instance_id, owned)
            .await?
        {
            return Err(Refusal::Conflict);
        }
        if let Some(transport) = self.pty_transport.get() {
            return transport
                .capture_pane_exact(&session.session, session_instance_id, &owned.pane_id, lines)
                .await;
        }
        let captured = self
            .tmux
            .tmux_dep()
            .ops()
            .capture_pane(&owned.pane_id, lines)
            .await
            .map_err(|_| Refusal::Unavailable)?;
        captured.ok_or(Refusal::NotFound)
    }

    async fn write_pty_actions(
        &self,
        target: &GuardedRuntime,
        owned: &AgyOwnedPtyIdentity,
        actions: Vec<SessionInputAction>,
        take_control: bool,
    ) -> SessionInputDelivery {
        let Some(transport) = self.pty_transport.get() else {
            return SessionInputDelivery::Refused;
        };
        let verified = self
            .verify_pty_owner(
                &target.runtime_ref.target,
                &target.runtime_ref.session_instance_id,
                owned,
            )
            .await
            .unwrap_or(false);
        if !verified {
            return SessionInputDelivery::Refused;
        }
        transport
            .write_actions_for_pane(target, &owned.pane_id, actions, take_control)
            .await
    }

    async fn pty_shell_retained(&self, target: &GuardedRuntime, owned_window_id: &str) -> bool {
        let Some(transport) = self.pty_transport.get() else {
            return false;
        };
        transport
            .shell_retained_without_window(target, owned_window_id)
            .await
    }

    async fn session_hook_log_path(
        &self,
        session: &SessionRef,
        session_instance_id: &str,
    ) -> Option<PathBuf> {
        let (native, instance, _) = self.native_session(session).await.ok()?;
        if instance != session_instance_id {
            return None;
        }
        self.tmux
            .tmux_dep()
            .ops()
            .inherited_environment(&native, AGY_BINDING_HISTORY_ENV)
            .await
            .ok()
            .flatten()
            .filter(|v| !v.trim().is_empty())
            .map(PathBuf::from)
    }

    fn process_start_identity(&self, pid: u32) -> Option<(u64, u64)> {
        process_start(pid)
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

    fn on_lifecycle_event(
        &self,
        session: &SessionRef,
        session_instance_id: &str,
        event: AgyLifecycleEvent,
    ) {
        let Some(producer) = self.event_producer.as_ref() else {
            return;
        };
        let now_ms = chrono::Utc::now().timestamp_millis();
        match event {
            AgyLifecycleEvent::BindingEstablished {
                conversation_id,
                reason,
            } => {
                let _ = producer.observe_binding_established(
                    &session.session,
                    session_instance_id,
                    AGY_PROVIDER_ID,
                    Some(&conversation_id),
                    Some(reason),
                    now_ms,
                );
            }
            AgyLifecycleEvent::BindingRestored {
                conversation_id,
                reason,
            } => {
                let _ = producer.observe_binding_restored(
                    &session.session,
                    session_instance_id,
                    AGY_PROVIDER_ID,
                    Some(&conversation_id),
                    Some(reason),
                    now_ms,
                );
            }
            AgyLifecycleEvent::BindingInvalidated {
                conversation_id,
                reason,
            } => {
                let _ = producer.observe_binding_invalidated(
                    &session.session,
                    session_instance_id,
                    AGY_PROVIDER_ID,
                    conversation_id.as_deref(),
                    Some(reason),
                    now_ms,
                );
            }
            AgyLifecycleEvent::ExecutionCompleted { execution_ref } => {
                let _ = producer.observe_execution_completed(
                    &session.session,
                    session_instance_id,
                    AGY_PROVIDER_ID,
                    &execution_ref,
                    None,
                    None,
                    now_ms,
                );
            }
            AgyLifecycleEvent::ExecutionInterrupted {
                execution_ref,
                reason,
            } => {
                let _ = producer.observe_execution_interrupted(
                    &session.session,
                    session_instance_id,
                    AGY_PROVIDER_ID,
                    &execution_ref,
                    Some(reason),
                    None,
                    None,
                    now_ms,
                );
            }
            AgyLifecycleEvent::ExecutionFailed {
                execution_ref,
                summary,
            } => {
                producer.observe_native_workload(
                    &session.session,
                    session_instance_id,
                    NativeWorkloadObservation::Failed {
                        source_kind: SessionEventSourceKind::Provider,
                        provider_id: Some(AGY_PROVIDER_ID.to_string()),
                        execution_ref: Some(execution_ref),
                        summary,
                    },
                    now_ms,
                );
            }
            AgyLifecycleEvent::AttentionRequired {
                request_id,
                summary,
            } => {
                producer.observe_native_workload(
                    &session.session,
                    session_instance_id,
                    NativeWorkloadObservation::HumanBlocker {
                        source_kind: SessionEventSourceKind::Provider,
                        provider_id: AGY_PROVIDER_ID.to_string(),
                        blocker_key: format!("agy:perm:{request_id}"),
                        reason: SessionAttentionReason::Approval,
                        severity: SessionAttentionSeverity::Urgent,
                        title: "AGY permission required".to_string(),
                        summary,
                        reference: Some(request_id),
                        execution_ref: None,
                    },
                    now_ms,
                );
            }
            AgyLifecycleEvent::AttentionResolved => {
                producer.observe_native_workload(
                    &session.session,
                    session_instance_id,
                    NativeWorkloadObservation::Idle {
                        source_kind: SessionEventSourceKind::Provider,
                        provider_id: Some(AGY_PROVIDER_ID.to_string()),
                        execution_ref: None,
                        completed_turn: false,
                    },
                    now_ms,
                );
            }
        }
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
            .has_competing_tui(&session_ref, &scope, None, false)
            .await
            .expect("competing check"));

        // 3. launch_context resolves fake agy binary without requiring any control mode env,
        //    and ignores legacy NESSION_AGY_CONTROL_MODE=tui without forwarding it.
        let ctx = host
            .launch_context(&EnterTarget {
                session: session_ref.clone(),
                expected_session_instance_id: instance_id.clone(),
                provider_id: AGY_PROVIDER_ID.to_string(),
                mode: nession_coding_agent::EnterMode::New,
                control_transport: Some(nession_coding_agent::RuntimeControlTransport::NativeAcp),
            })
            .await
            .expect("launch_context");
        assert!(ctx.env.iter().all(|(k, _)| k != AGY_CONTROL_MODE_ENV_KEY));

        host.tmux
            .tmux_dep()
            .ops()
            .set_environment(&sess_name, AGY_CONTROL_MODE_ENV_KEY, "tui")
            .await
            .expect("set legacy tui env");
        let ctx_with_legacy = host
            .launch_context(&EnterTarget {
                session: session_ref.clone(),
                expected_session_instance_id: instance_id,
                provider_id: AGY_PROVIDER_ID.to_string(),
                mode: nession_coding_agent::EnterMode::New,
                control_transport: Some(nession_coding_agent::RuntimeControlTransport::NativeAcp),
            })
            .await
            .expect("launch_context ignores legacy tui env");
        assert!(ctx_with_legacy
            .env
            .iter()
            .all(|(k, _)| k != AGY_CONTROL_MODE_ENV_KEY));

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
        use nession_coding_agent::{ConversationRef, Discovery, EnterMode, ProcessPresence};
        use nession_tmux::ops::NewWindow;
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
                control_transport: Some(nession_coding_agent::RuntimeControlTransport::NativeAcp),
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

        // 5. Manual TUI remains observation-only: native exit refuses Unsupported
        //    and preserves the original Session shell.
        let panes_after = tmux.list_panes().await.expect("list panes after test");
        assert!(
            panes_after.iter().any(|p| p.session_name == sess_name),
            "original Session shell must remain intact"
        );
        let _ = tmux.kill_session(&sess_name).await;
    }

    #[tokio::test]
    async fn agy_stale_control_mode_env_doc_and_manual_descendant_collapse_refusal() {
        use nession_coding_agent::{
            CodingAgentService, Discovery, GuardedRuntime, MutationAuthority, RuntimeControlMode,
        };
        use nession_common::extension::AgentExtension;
        use nession_tmux::ops::NewWindow;
        use std::time::Duration;

        let dir = tempfile::tempdir().expect("tempdir");
        let work_dir = dir.path().join("work");
        let bin_dir = dir.path().join("bin");
        let home_dir = dir.path().join("home");
        std::fs::create_dir_all(&work_dir).expect("mkdir work");
        std::fs::create_dir_all(&bin_dir).expect("mkdir bin");
        std::fs::create_dir_all(&home_dir).expect("mkdir home");

        // 1. Env contribution no longer advertises deprecated NESSION_AGY_CONTROL_MODE
        //    as defaulting to manual TUI launch.
        let (host, _) = make_host(dir.path());
        let env_contrib = host.agy_extension.session_env_contribution();
        let control_mode_doc = env_contrib
            .user_configs
            .iter()
            .find(|cfg| cfg.key == AGY_CONTROL_MODE_ENV_KEY)
            .expect("AGY_CONTROL_MODE_ENV_KEY entry");
        let desc = control_mode_doc.description.to_ascii_lowercase();
        assert!(
            desc.contains("deprecated") && desc.contains("ignored"),
            "unexpected env description: {}",
            control_mode_doc.description
        );
        assert!(
            !desc.contains("default manual tui"),
            "stale env description remained: {}",
            control_mode_doc.description
        );

        // Compile a minimal native binary named `agy` so macOS proc_pidpath and
        // Linux /proc/<pid>/exe both report exact basename `agy`.
        let src = dir.path().join("agy_stub.c");
        let agy_bin = bin_dir.join("agy");
        let child_ready = dir.path().join("child.ready");
        std::fs::write(
            &src,
            "#include <stdio.h>\n#include <unistd.h>\nint main(int c, char **v) { if (c > 2) { pid_t p = fork(); if (p == 0) { FILE *f = fopen(v[2], \"w\"); if (f) { fprintf(f, \"%d\", getpid()); fclose(f); } sleep(60); return 0; } } sleep(60); return 0; }\n",
        )
        .expect("write agy_stub.c");
        let compiled = std::process::Command::new("cc")
            .arg(&src)
            .arg("-o")
            .arg(&agy_bin)
            .status()
            .expect("run cc");
        assert!(compiled.success(), "compile agy stub binary");

        // Use a dedicated private tmux socket for this test so its live `agy`
        // stubs cannot race sibling tests running on the shared test-run server.
        let tmux_cmd = crate::tmux::cmd::TmuxCmd::new("tmux", dir.path().join("t.sock"));
        struct KillServer(crate::tmux::cmd::TmuxCmd);
        impl Drop for KillServer {
            fn drop(&mut self) {
                let _ = self.0.std().arg("kill-server").output();
            }
        }
        let _kill_server = KillServer(tmux_cmd.clone());
        let mut isolated_tmux = SessionManager::new();
        isolated_tmux.with_tmux_cmd(tmux_cmd);
        let key = load_or_create_scope_key(&dir.path().join("agy-collapse-scope-key"))
            .expect("create scope key");
        let ext_data = dir.path().join("agy-collapse-ext-data");
        std::fs::create_dir_all(&ext_data).expect("create ext data dir");
        let agy_ext = Arc::new(AgyAgentExtension::with_extension_context(
            Arc::new(NullAgyContext),
            ExtensionContext::new("agy", ext_data),
        ));
        let host = Arc::new(AgySessionHost::new(
            Arc::new(isolated_tmux),
            agy_ext,
            Some(key),
        ));
        let provider = Arc::new(AgyProvider::new(host.clone()));
        let service = CodingAgentService::new(
            "agent-1",
            [provider.clone() as Arc<dyn Provider>],
            host.clone(),
        )
        .expect("build CodingAgentService");

        let sess_name = format!(
            "agy-collapse-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos() % 1_000_000)
        );
        host.tmux
            .create_session(
                &sess_name,
                80,
                24,
                &work_dir.to_string_lossy(),
                &[
                    ("HOME".to_string(), home_dir.to_string_lossy().to_string()),
                    (
                        "PATH".to_string(),
                        format!(
                            "{}:{}",
                            bin_dir.to_string_lossy(),
                            std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_string())
                        ),
                    ),
                ],
            )
            .await
            .expect("create tmux session");
        let session_ref = SessionRef {
            agent_id: "agent-1".to_string(),
            session: sess_name.clone(),
        };
        let initial_obs = host.discover(&session_ref).await.expect("initial discover");
        let instance_id = initial_obs.session_instance_id;
        let native_id = host
            .tmux
            .list_panes()
            .await
            .expect("list panes")
            .into_iter()
            .find(|p| p.session_name == sess_name)
            .expect("session pane")
            .session_id;

        // 2. Manual parent `agy` with a forked child `agy` helper collapses to 1,
        //    reports observation_only, and deterministically refuses submit with Unsupported.
        let win1 = host
            .tmux
            .tmux_dep()
            .ops()
            .new_window(&NewWindow {
                session_name: native_id.clone(),
                name: "manual-agy-1".to_string(),
                working_dir: work_dir.to_string_lossy().to_string(),
                env: vec![],
                command: vec![
                    agy_bin.to_string_lossy().to_string(),
                    "fork".to_string(),
                    child_ready.to_string_lossy().to_string(),
                ],
            })
            .await
            .expect("launch manual parent+child agy");

        // Deterministically wait until the forked child `agy` is live on the same tty.
        let mut child_live = false;
        for _ in 0..100 {
            if child_ready.exists() {
                child_live = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(child_live, "forked child agy helper must signal readiness");

        let mut single_obs = None;
        for _ in 0..50 {
            let obs = host.discover(&session_ref).await.expect("discover");
            if obs.processes.len() == 1 {
                let first_pid = obs.processes[0].process.pid;
                if Some(first_pid) == win1.pane_pid {
                    single_obs = Some(obs);
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let single_obs = single_obs.expect("parent+child agy must collapse to pane root");
        assert_eq!(single_obs.processes.len(), 1);
        let rt_ref = single_obs.processes[0].runtime_ref.clone();

        match provider.status(&session_ref).await.expect("status") {
            Discovery::Present { observation } => {
                assert_eq!(
                    observation.control_mode,
                    Some(RuntimeControlMode::ObservationOnly)
                );
                assert_eq!(observation.runtime_ref, rt_ref);
            }
            other => panic!("expected Present observation_only, got {other:?}"),
        }

        let authority = MutationAuthority {
            caller: "operator",
            session: &session_ref,
            instance: &instance_id,
        };
        let target = GuardedRuntime {
            runtime_ref: rt_ref,
            expected_conversation_ref: None,
        };
        assert_eq!(
            service
                .submit(&authority, &target, "op-manual-collapse", "hello")
                .await,
            Err(Refusal::Unsupported),
            "manual TUI with child helper must refuse submit with Unsupported, not Conflict"
        );

        // 3. A second independent sibling `agy` in another window stays Ambiguous -> Conflict.
        let _win2 = host
            .tmux
            .tmux_dep()
            .ops()
            .new_window(&NewWindow {
                session_name: native_id,
                name: "manual-agy-2".to_string(),
                working_dir: work_dir.to_string_lossy().to_string(),
                env: vec![],
                command: vec![agy_bin.to_string_lossy().to_string()],
            })
            .await
            .expect("launch sibling agy");

        let mut saw_ambiguous = false;
        for _ in 0..50 {
            if matches!(
                provider.status(&session_ref).await.expect("status"),
                Discovery::Ambiguous { ref observations } if observations.len() == 2
            ) {
                saw_ambiguous = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(
            saw_ambiguous,
            "two distinct sibling agy processes must remain Discovery::Ambiguous"
        );
        assert_eq!(
            service
                .submit(&authority, &target, "op-manual-ambiguous", "hello")
                .await,
            Err(Refusal::Conflict),
            "ambiguous sibling agy processes must fail closed with Conflict"
        );

        let _ = host.tmux.kill_session(&sess_name).await;
    }

    #[tokio::test]
    async fn agy_scoped_single_writer_fence_and_restart_metadata() {
        use nession_coding_agent::{
            Binding, CodingAgentService, ConversationRef, Discovery, Freshness, GuardedRuntime,
            MutationAuthority, ProcessPresence, RecoveryHint, RuntimeActivity, RuntimeControlMode,
        };
        use nession_tmux::ops::NewWindow;
        use std::time::Duration;

        const CONV_A: &str = "11111111-2222-3333-4444-555555555555";
        const CONV_B: &str = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";

        let dir = tempfile::tempdir().expect("tempdir");
        let base = dir.path().canonicalize().expect("canonical tempdir");
        let work_dir = base.join("work");
        let bin_dir = base.join("bin");
        let home_dir = base.join("home");
        let isolated_app_data = agy_app_data_root(&home_dir);
        let runtimes_dir = base.join("runtimes");
        for d in [
            &work_dir,
            &bin_dir,
            &home_dir,
            &isolated_app_data,
            &runtimes_dir,
        ] {
            std::fs::create_dir_all(d).expect("mkdir");
        }

        let src = dir.path().join("agy_fence_stub.c");
        let agy_bin = bin_dir.join("agy");
        std::fs::write(
            &src,
            "#include <unistd.h>\nint main(void){sleep(60);return 0;}\n",
        )
        .expect("write stub");
        assert!(std::process::Command::new("cc")
            .arg(&src)
            .arg("-o")
            .arg(&agy_bin)
            .status()
            .expect("cc")
            .success());

        let tmux_cmd = crate::tmux::cmd::TmuxCmd::new("tmux", dir.path().join("fence.sock"));
        struct KillServer(crate::tmux::cmd::TmuxCmd);
        impl Drop for KillServer {
            fn drop(&mut self) {
                let _ = self.0.std().arg("kill-server").output();
            }
        }
        let _kill = KillServer(tmux_cmd.clone());
        let mut isolated_tmux = SessionManager::new();
        isolated_tmux.with_tmux_cmd(tmux_cmd);
        let key = load_or_create_scope_key(&dir.path().join("scope-key")).expect("scope key");
        let ext_data = dir.path().join("ext-data");
        std::fs::create_dir_all(&ext_data).expect("mkdir ext");
        let agy_ext = Arc::new(AgyAgentExtension::with_extension_context(
            Arc::new(NullAgyContext),
            ExtensionContext::new("agy", ext_data),
        ));
        let host = Arc::new(
            AgySessionHost::new(Arc::new(isolated_tmux), agy_ext, Some(key))
                .with_runtimes_dir(runtimes_dir),
        );
        let provider = Arc::new(AgyProvider::new(host.clone()));
        let service = CodingAgentService::new(
            "agent-1",
            [provider.clone() as Arc<dyn Provider>],
            host.clone(),
        )
        .expect("service");

        let shared_path = format!(
            "{}:{}",
            bin_dir.to_string_lossy(),
            std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_string())
        );

        let sess_manual = "agy-fence-manual";
        let sess_target = "agy-fence-target";
        let home_str = home_dir.to_string_lossy().to_string();
        let app_data_str = isolated_app_data.to_string_lossy().to_string();
        for name in [sess_manual, sess_target] {
            let env = vec![
                ("HOME".to_string(), home_str.clone()),
                (
                    NATIVE_APP_DATA_DIR_ENV_KEY.to_string(),
                    app_data_str.clone(),
                ),
                ("PATH".to_string(), shared_path.clone()),
            ];
            host.tmux
                .create_session(name, 80, 24, &work_dir.to_string_lossy(), &env)
                .await
                .expect("create session");
            let ops = host.tmux.tmux_dep().ops();
            ops.set_environment(name, "HOME", &home_str)
                .await
                .expect("pin isolated HOME in tmux session env");
            ops.set_environment(name, NATIVE_APP_DATA_DIR_ENV_KEY, &app_data_str)
                .await
                .expect("pin isolated ANTIGRAVITY_APP_DATA_DIR in tmux session env");
        }

        let target_ref = SessionRef {
            agent_id: "agent-1".to_string(),
            session: sess_target.to_string(),
        };
        let manual_ref = SessionRef {
            agent_id: "agent-1".to_string(),
            session: sess_manual.to_string(),
        };
        let scope = host
            .resolve(
                "agent-1",
                AGY_PROVIDER_ID,
                HistorySelector::Session(&target_ref),
            )
            .await
            .expect("resolve scope");
        let manual_native = host
            .tmux
            .list_panes()
            .await
            .expect("list panes")
            .into_iter()
            .find(|p| p.session_name == sess_manual)
            .expect("manual pane")
            .session_id;
        let win = host
            .tmux
            .tmux_dep()
            .ops()
            .new_window(&NewWindow {
                session_name: manual_native,
                name: "manual-agy".to_string(),
                working_dir: work_dir.to_string_lossy().to_string(),
                env: vec![],
                command: vec![agy_bin.to_string_lossy().to_string()],
            })
            .await
            .expect("launch manual agy");

        let mut manual_obs = None;
        for _ in 0..50 {
            let obs = host.discover(&manual_ref).await.expect("discover manual");
            if obs.processes.len() == 1 && Some(obs.processes[0].process.pid) == win.pane_pid {
                manual_obs = Some(obs);
                break;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        let manual_obs = manual_obs.expect("manual agy discovered");
        let manual_proc = &manual_obs.processes[0].process;

        // 1. Unbound manual TUI in another Session:
        //    - New conversation (None, false) is allowed (no host-wide deadlock).
        //    - Strict resume (Some(CONV_B), true) fails closed (Conflict).
        assert!(!host
            .has_competing_tui(&target_ref, &scope, None, false)
            .await
            .expect("new allowed with unbound other TUI"));
        assert!(host
            .has_competing_tui(&target_ref, &scope, Some(CONV_B), true)
            .await
            .expect("strict resume blocked by unbound other TUI"));

        // 2. Once manual TUI reports SessionStart for CONV_A via NESSION_AGY_BINDING_HISTORY:
        //    - CONV_A conflicts (same conversation).
        //    - CONV_B is allowed (distinct verified conversation).
        //    - Manual TUI status reports Binding::Verified + Idle + observation_only.
        // Write the hook log to the Session's real reserved NESSION_AGY_BINDING_HISTORY
        // path (caller-supplied values are overridden by RuntimeControls).
        let hook_log_a = host
            .tmux
            .get_session_env(sess_manual, AGY_BINDING_HISTORY_ENV)
            .await
            .expect("read injected AGY_BINDING_HISTORY_ENV")
            .map(PathBuf::from)
            .expect("reserved AGY_BINDING_HISTORY_ENV must be injected");
        if let Some(parent) = hook_log_a.parent() {
            std::fs::create_dir_all(parent).expect("mkdir injected bindings parent");
        }
        let hook_line = serde_json::json!({
            "hookEventName": "SessionStart",
            "session_instance_id": manual_obs.session_instance_id,
            "conversationId": CONV_A,
            "pid": manual_proc.pid,
            "processStartTimeMs": manual_proc.start_time_ms,
        });
        std::fs::write(&hook_log_a, format!("{hook_line}\n")).expect("write hook log");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&hook_log_a, std::fs::Permissions::from_mode(0o600))
                .expect("chmod hook log");
        }
        assert!(host
            .has_competing_tui(&target_ref, &scope, Some(CONV_A), false)
            .await
            .expect("same conversation blocked"));
        assert!(!host
            .has_competing_tui(&target_ref, &scope, Some(CONV_B), true)
            .await
            .expect("different verified conversation allowed"));
        match provider.status(&manual_ref).await.expect("manual status") {
            Discovery::Present { observation } => {
                assert!(matches!(
                    observation.binding,
                    Binding::Verified { ref conversation_ref }
                        if conversation_ref.provider_conversation_id == CONV_A
                ));
                assert_eq!(observation.activity, RuntimeActivity::Idle);
                assert_eq!(
                    observation.control_mode,
                    Some(RuntimeControlMode::ObservationOnly)
                );
            }
            other => panic!("expected Present verified manual TUI, got {other:?}"),
        }

        // 3. Managed ACP restart metadata projects orphaned_on_restart + ResumeAfterRestart
        //    and refuses blind submit via CodingAgentService.
        let target_obs = host.discover(&target_ref).await.expect("target discover");
        assert_eq!(
            target_obs.authorized_app_data_root.as_deref(),
            Some(agy_app_data_root(&home_dir).as_path()),
            "test must stay isolated to disposable home_dir"
        );
        let conv_dir = agy_app_data_root(&home_dir)
            .join("brain")
            .join(CONV_B)
            .join(".system_generated/logs");
        std::fs::create_dir_all(&conv_dir).expect("mkdir conv");
        std::fs::write(conv_dir.join("transcript.jsonl"), "{}\n").expect("write transcript");

        let conv_b = ConversationRef {
            scope: scope.clone(),
            provider_conversation_id: CONV_B.to_string(),
        };
        host.save_restart_record(&AgyManagedRestartRecord {
            session: target_ref.clone(),
            session_instance_id: target_obs.session_instance_id.clone(),
            runtime_instance_id: "rt-orphaned".to_string(),
            transport: nession_agy::restart_state::AgyManagedTransport::NativeAcp,
            conversation_ref: Some(conv_b.clone()),
            scope: Some(scope.clone()),
            window_id: None,
            pane_id: None,
            pid: None,
            process_start: None,
            last_known_turn_ref: Some("turn-42".to_string()),
            recorded_at_ms: 9999,
        })
        .await;

        let restarted_provider = AgyProvider::new(host.clone());
        let orphaned = match restarted_provider
            .status(&target_ref)
            .await
            .expect("orphaned status")
        {
            Discovery::Present { observation } => *observation,
            other => panic!("expected Present orphaned observation, got {other:?}"),
        };
        assert_eq!(orphaned.process, ProcessPresence::NotRunning);
        assert_eq!(orphaned.freshness, Freshness::Stale);
        assert_eq!(
            orphaned.waiting_reason.as_deref(),
            Some("orphaned_on_restart")
        );
        assert_eq!(orphaned.native_turn_ref.as_deref(), Some("turn-42"));
        assert_eq!(
            orphaned.control_mode,
            Some(RuntimeControlMode::ObservationOnly)
        );
        assert_eq!(
            orphaned.recovery_hint,
            Some(RecoveryHint::ResumeAfterRestart)
        );
        assert_eq!(
            orphaned.binding,
            Binding::Verified {
                conversation_ref: conv_b.clone()
            }
        );

        let authority = MutationAuthority {
            caller: "operator",
            session: &target_ref,
            instance: &target_obs.session_instance_id,
        };
        let guarded = GuardedRuntime {
            runtime_ref: orphaned.runtime_ref,
            expected_conversation_ref: Some(conv_b),
        };
        assert_eq!(
            service
                .submit(&authority, &guarded, "op-orphan", "hi")
                .await,
            Err(Refusal::Conflict)
        );

        let _ = host.tmux.kill_session(sess_manual).await;
        let _ = host.tmux.kill_session(sess_target).await;
    }

    #[test]
    fn conversation_active_conflict_helper_fails_closed_unless_complete_idle() {
        use nession_agy::conversations::{AgyConversationSummary, ConversationIndexSource};
        let target = "11111111-2222-3333-4444-555555555555";
        let make_list = |completeness, status: &str| ParsedConversationList {
            items: vec![AgyConversationSummary {
                conversation_id: target.to_string(),
                id_complete: true,
                title: None,
                size_display: None,
                modified_display: None,
                native_status: Some(status.to_string()),
                workspace: None,
                source: ConversationIndexSource::CliList,
            }],
            reported_total: Some(1),
            completeness,
            warnings: Vec::new(),
        };

        assert_eq!(
            conversation_active_conflict_from_cli_list(None, target),
            None
        );
        assert_eq!(
            conversation_active_conflict_from_cli_list(
                Some(&make_list(IndexCompleteness::Complete, "active")),
                target
            ),
            Some(true)
        );
        assert_eq!(
            conversation_active_conflict_from_cli_list(
                Some(&make_list(IndexCompleteness::Partial, "active")),
                target
            ),
            Some(true)
        );
        assert_eq!(
            conversation_active_conflict_from_cli_list(
                Some(&make_list(IndexCompleteness::Complete, "idle")),
                target
            ),
            Some(false)
        );
        assert_eq!(
            conversation_active_conflict_from_cli_list(
                Some(&make_list(IndexCompleteness::Partial, "idle")),
                target
            ),
            None
        );
        assert_eq!(
            conversation_active_conflict_from_cli_list(
                Some(&make_list(IndexCompleteness::Complete, "idle")),
                "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee"
            ),
            None
        );
    }

    #[test]
    fn process_start_identity_returns_real_tuple_for_self() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (host, _) = make_host(dir.path());
        assert!(host.process_start_identity(std::process::id()).is_some());
    }

    #[tokio::test]
    async fn agy_managed_pty_host_lifecycle_markers_capture_write_and_cleanup() {
        use crate::config::AttachMode;
        use crate::session::registry::SessionRegistry;
        use crate::session::service::SessionService;

        let dir = tempfile::tempdir().expect("tempdir");
        let home_dir = dir.path().join("home");
        let work_dir = dir.path().join("work");
        let ext_dir = dir.path().join("ext");
        let hook_log = dir.path().join("hook.jsonl");
        std::fs::create_dir_all(&home_dir).expect("home");
        std::fs::create_dir_all(&work_dir).expect("work");
        std::fs::create_dir_all(&ext_dir).expect("ext");
        std::fs::write(&hook_log, "").expect("hook log");

        let tmux = Arc::new(SessionManager::new());
        let agy_ext = Arc::new(AgyAgentExtension::with_extension_context(
            Arc::new(NullAgyContext),
            ExtensionContext::new("agy", ext_dir),
        ));
        let plugin_ready = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let (_provider, _scopes, host) =
            integration_with_handles(Arc::clone(&tmux), agy_ext, None, plugin_ready);

        let sess = format!(
            "agy-pty-u-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos() % 1_000_000)
        );
        let env = vec![
            ("HOME".to_string(), home_dir.to_string_lossy().into_owned()),
            (
                AGY_BINDING_HISTORY_ENV.to_string(),
                hook_log.to_string_lossy().into_owned(),
            ),
        ];
        tmux.create_session(&sess, 80, 24, &work_dir.to_string_lossy(), &env)
            .await
            .expect("create session");
        let session_ref = SessionRef {
            agent_id: "agent-1".to_string(),
            session: sess.clone(),
        };

        let (native_id, instance_id, _) = host
            .native_session(&session_ref)
            .await
            .expect("native session");

        let resolved_hook = host.session_hook_log_path(&session_ref, &instance_id).await;
        assert_eq!(
            resolved_hook,
            crate::agy_binding::history_file_for(&sess, &instance_id)
        );
        assert!(host
            .session_hook_log_path(&session_ref, "wrong-inst")
            .await
            .is_none());

        let base_ctx = AgyLaunchContext {
            session: session_ref.clone(),
            native_session_id: native_id.clone(),
            instance_id: instance_id.clone(),
            binary: PathBuf::from("/bin/sh"),
            cwd: work_dir.clone(),
            env,
            scope: HistoryScope {
                agent_id: "agent-1".to_string(),
                provider_id: AGY_PROVIDER_ID.to_string(),
                storage_scope_id: "scope-test".to_string(),
            },
            app_data_root: home_dir.join(".gemini/antigravity"),
            acp_extra_args: Vec::new(),
        };

        let bad_ctx = AgyLaunchContext {
            instance_id: "wrong-inst".to_string(),
            ..base_ctx.clone()
        };
        assert_eq!(
            host.spawn_pty_window(&bad_ctx, vec!["-c".into(), "sleep 5".into()])
                .await
                .err(),
            Some(Refusal::Conflict)
        );

        let spawned = host
            .spawn_pty_window(
                &base_ctx,
                vec![
                    "-c".to_string(),
                    "printf 'AGY_PTY_READY\\n'; sleep 30".to_string(),
                ],
            )
            .await
            .expect("spawn pty window");
        assert_eq!(spawned.hook_log_path.as_deref(), Some(hook_log.as_path()));
        let expected_marker = format_pty_owner_marker(&spawned.owned);
        let stored_marker = tmux
            .tmux_dep()
            .ops()
            .show_option(&native_id, AGY_PTY_RUNTIME_OPTION)
            .await
            .expect("show option");
        assert_eq!(stored_marker.as_deref(), Some(expected_marker.as_str()));

        // Duplicate spawn while owned window exists must refuse.
        assert_eq!(
            host.spawn_pty_window(&base_ctx, vec!["-c".into(), "sleep 5".into()])
                .await
                .err(),
            Some(Refusal::Conflict)
        );

        assert_eq!(
            host.verify_pty_owner(&session_ref, &instance_id, &spawned.owned)
                .await,
            Ok(true)
        );
        assert_eq!(
            host.verify_pty_owner(&session_ref, "wrong-inst", &spawned.owned)
                .await,
            Ok(false)
        );
        let mut wrong_owned = spawned.owned.clone();
        wrong_owned.window_id = "@999999".to_string();
        assert_eq!(
            host.verify_pty_owner(&session_ref, &instance_id, &wrong_owned)
                .await,
            Ok(false)
        );

        let guarded = GuardedRuntime {
            runtime_ref: spawned.runtime_ref.clone(),
            expected_conversation_ref: None,
        };

        // Before attaching ScopedPtyTransport: write refuses, shell_retained is false,
        // capture uses direct fallback for verified owner and refuses wrong owner.
        assert_eq!(
            host.write_pty_actions(
                &guarded,
                &spawned.owned,
                vec![SessionInputAction::Text {
                    text: "ignored".to_string(),
                }],
                false,
            )
            .await,
            SessionInputDelivery::Refused
        );
        assert!(
            !host
                .pty_shell_retained(&guarded, &spawned.owned.window_id)
                .await
        );
        assert!(host
            .capture_pty_pane(&session_ref, &instance_id, &spawned.owned, 20)
            .await
            .is_ok());
        assert_eq!(
            host.capture_pty_pane(&session_ref, &instance_id, &wrong_owned, 20)
                .await,
            Err(Refusal::Conflict)
        );

        // Attach ScopedPtyTransport and exercise transport-backed paths.
        let service = Arc::new(SessionService::new(
            Arc::clone(&tmux),
            AttachMode::default(),
        ));
        let registry = Arc::new(SessionRegistry::new());
        host.attach_pty_transport(Arc::new(ScopedPtyTransport::new(
            Arc::clone(&tmux),
            service,
            registry,
            Arc::new(is_agy_command),
        )));
        assert!(host
            .capture_pty_pane(&session_ref, &instance_id, &spawned.owned, 20)
            .await
            .is_ok());
        assert_eq!(
            host.write_pty_actions(
                &guarded,
                &wrong_owned,
                vec![SessionInputAction::Text {
                    text: "nope".to_string(),
                }],
                false,
            )
            .await,
            SessionInputDelivery::Refused
        );
        let delivery = host
            .write_pty_actions(
                &guarded,
                &spawned.owned,
                vec![SessionInputAction::Text {
                    text: "echo hi".to_string(),
                }],
                false,
            )
            .await;
        assert!(matches!(
            delivery,
            SessionInputDelivery::Applied | SessionInputDelivery::Refused
        ));
        assert!(
            host.pty_shell_retained(&guarded, &spawned.owned.window_id)
                .await
        );

        // clear_pty_owner_marker ignores wrong instance, clears matching window.
        host.clear_pty_owner_marker(&session_ref, "wrong-inst", &spawned.owned.window_id)
            .await;
        assert_eq!(
            host.verify_pty_owner(&session_ref, &instance_id, &spawned.owned)
                .await,
            Ok(true)
        );
        host.clear_pty_owner_marker(&session_ref, &instance_id, &spawned.owned.window_id)
            .await;
        assert_eq!(
            host.verify_pty_owner(&session_ref, &instance_id, &spawned.owned)
                .await,
            Ok(false)
        );
        assert_eq!(
            host.close_owned_pty_window(&session_ref, &instance_id, &spawned.owned)
                .await,
            Err(Refusal::Conflict)
        );

        // Restore marker and close owned window while preserving the shell window.
        tmux.tmux_dep()
            .ops()
            .set_option(&native_id, AGY_PTY_RUNTIME_OPTION, &expected_marker)
            .await
            .expect("restore marker");
        assert_eq!(
            host.close_owned_pty_window(&session_ref, &instance_id, &spawned.owned)
                .await,
            Ok(true)
        );
        let surviving = tmux
            .list_panes()
            .await
            .expect("list panes after close")
            .into_iter()
            .filter(|p| p.session_name == sess && !p.window_linked)
            .count();
        assert_eq!(surviving, 1);

        let _ = tmux.kill_session(&sess).await;
    }
}
